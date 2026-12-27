//! Accès au PDF : rendu, sélection de texte, surlignage enregistré sans risque.
use mupdf::pdf::{
    PdfAnnotation, PdfAnnotationType, PdfDocument, PdfObject, PdfPage, PdfWriteOptions,
};
use mupdf::color::AnnotationColor;
use mupdf::{Colorspace, Matrix, Point, Quad, TextPageFlags};
use std::error::Error;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub type Res<T> = Result<T, Box<dyn Error>>;

/// Refus définitif : réessayer plus tard donnerait le même résultat.
#[derive(Debug)]
pub struct Refused(pub &'static str);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl Error for Refused {}
fn refuse<T>(why: &'static str) -> Res<T> {
    Err(Box::new(Refused(why)))
}

/// Sert à détecter qu'un autre logiciel a modifié le fichier.
#[derive(PartialEq, Clone, Copy)]
struct Stamp {
    ino: u64,
    len: u64,
    modified: SystemTime,
}

fn stamp(path: &Path) -> Res<Stamp> {
    let m = fs::metadata(path)?;
    Ok(Stamp { ino: m.ino(), len: m.len(), modified: m.modified()? })
}

/// Un résultat de recherche : un rectangle par ligne touchée.
pub type Hit = Vec<[f32; 4]>;

pub struct Engine {
    path: PathBuf,
    doc: PdfDocument,
    stamp: Stamp,
}

pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

fn utf8(path: &Path) -> Res<&str> {
    path.to_str().ok_or_else(|| "chemin non UTF-8".into())
}

fn annotation_count(doc: &PdfDocument, page: i32) -> Res<usize> {
    Ok(doc.load_pdf_page(page)?.annotations().count())
}

impl Engine {
    pub fn open(path: &Path) -> Res<Self> {
        // Suivre les liens symboliques : c'est la cible qu'il faudra remplacer.
        let path = fs::canonicalize(path)?;
        remove_orphans(&path);
        let stamp = stamp(&path)?;
        let doc = PdfDocument::open(utf8(&path)?)?;
        if doc.needs_password()? {
            return Err("PDF protégé par mot de passe : non géré par ce prototype".into());
        }
        Ok(Self { path, doc, stamp })
    }

    pub fn page_count(&self) -> Res<usize> {
        Ok(self.doc.page_count()? as usize)
    }

    /// Tailles d'une partie des pages : lire tout un gros PDF d'un coup prend des secondes.
    pub fn page_sizes(&self, from: usize, count: usize) -> Res<Vec<(f32, f32)>> {
        (from..self.page_count()?.min(from + count))
            .map(|i| {
                let b = self.doc.load_page(i as i32)?.bounds()?;
                Ok((b.x1 - b.x0, b.y1 - b.y0))
            })
            .collect()
    }

    /// Table des matières à plat : profondeur, page, titre.
    pub fn outline(&self) -> Res<Vec<(u32, u32, String)>> {
        fn walk(items: &[mupdf::Outline], depth: u32, out: &mut Vec<(u32, u32, String)>) {
            for o in items {
                let page = o.dest.as_ref().map_or(u32::MAX, |d| d.loc.page_number);
                out.push((depth, page, o.title.clone()));
                walk(&o.down, depth + 1, out);
            }
        }
        let mut out = vec![];
        walk(&self.doc.outlines()?, 0, &mut out);
        Ok(out)
    }

    pub fn render(&self, page: i32, scale: f32) -> Res<Bitmap> {
        let pix = self.doc.load_page(page)?.to_pixmap(
            &Matrix::new_scale(scale, scale),
            &Colorspace::device_rgb(),
            false,
            true,
        )?;
        let (w, h) = (pix.width() as usize, pix.height() as usize);
        let stride = pix.stride() as usize;
        let mut rgb = Vec::with_capacity(w * h * 3);
        for row in pix.samples().chunks(stride).take(h) {
            rgb.extend_from_slice(&row[..w * 3]);
        }
        Ok(Bitmap { width: w as u32, height: h as u32, rgb })
    }

    /// Occurrences d'un texte dans une page, sans tenir compte des accents ni des
    /// majuscules. Chaque résultat a un rectangle (x0, y0, x1, y1) par ligne touchée.
    pub fn search(&self, page: i32, needle: &str) -> Res<Vec<Hit>> {
        let needle: Vec<char> = squeeze(needle.chars().flat_map(fold));
        if needle.is_empty() {
            return Ok(vec![]);
        }
        let page = self.doc.load_page(page)?;
        let o = page.bounds()?;
        let text = page.to_text_page(TextPageFlags::empty())?;
        // Texte simplifié de la page, avec la ligne et le rectangle de chaque lettre.
        let mut chars: Vec<(char, usize, [f32; 4])> = vec![];
        let mut line = 0;
        for block in text.blocks() {
            for l in block.lines() {
                line += 1;
                for c in l.chars() {
                    let r = extent(&c.quad());
                    for f in c.char().into_iter().flat_map(fold) {
                        if f != ' ' || chars.last().is_some_and(|p| p.0 != ' ') {
                            chars.push((f, line, r));
                        }
                    }
                }
                match chars.last() {
                    // Mot coupé en fin de ligne : on recolle les deux moitiés.
                    Some(('-', ..)) if chars.len() > 1 && chars[chars.len() - 2].0.is_alphabetic() => {
                        chars.pop();
                    }
                    Some((c, _, r)) if *c != ' ' => chars.push((' ', line, *r)),
                    _ => {}
                }
            }
        }
        let mut hits = vec![];
        let mut i = 0;
        while i + needle.len() <= chars.len() {
            let found = &chars[i..i + needle.len()];
            if !found.iter().map(|c| c.0).eq(needle.iter().copied()) {
                i += 1;
                continue;
            }
            let mut hit: Hit = vec![];
            let mut last = 0;
            for (_, line, [x0, y0, x1, y1]) in found.iter().filter(|c| c.0 != ' ') {
                let r = [x0 - o.x0, y0 - o.y0, x1 - o.x0, y1 - o.y0];
                match hit.last_mut().filter(|_| *line == last) {
                    Some(h) => {
                        *h = [h[0].min(r[0]), h[1].min(r[1]), h[2].max(r[2]), h[3].max(r[3])]
                    }
                    None => hit.push(r),
                }
                last = *line;
            }
            hits.push(hit);
            i += needle.len();
        }
        Ok(hits)
    }

    /// Y a-t-il un surlignage à cet endroit ?
    pub fn has_highlight(&self, page: i32, at: (f32, f32)) -> Res<bool> {
        Ok(find_highlight(&self.doc.load_pdf_page(page)?, at)?.is_some())
    }

    /// Surligne le texte entre deux points (en points PDF depuis le coin haut gauche).
    ///
    /// `id` est inscrit dans l'annotation : rejouer le même surlignage ne fait rien.
    pub fn highlight(
        &mut self,
        id: &str,
        page: i32,
        from: (f32, f32),
        to: (f32, f32),
        rgb: u32,
    ) -> Res<usize> {
        self.check_unchanged()?;
        for a in self.doc.load_pdf_page(page)?.annotations() {
            if let Some(name) = a.object().get_dict("NM")? {
                if name.as_string().is_ok_and(|n| n == id) {
                    return Ok(0);
                }
            }
        }
        let quads = select(&self.doc, page, from, to)?;
        if quads.is_empty() {
            return refuse("aucun texte à cet endroit");
        }
        let dark = is_dark(&self.doc, page, &quads)?;
        let lines = quads.len();
        self.edit(page, 1, |p| {
            let mut a = p.add_highlight_annotation(quads)?;
            let c = |shift: u32| (rgb >> shift & 0xff) as f32 / 255.0;
            a.set_color(AnnotationColor::Rgb { red: c(16), green: c(8), blue: c(0) })?;
            a.object().dict_put("NM", PdfObject::new_string(id)?)?;
            if dark {
                a.set_opacity(0.4)?;
            }
            a.update()?;
            p.update()?;
            if dark {
                lighten(&a.object())?;
            }
            Ok(())
        })?;
        Ok(lines)
    }

    /// Supprime le surlignage situé à cet endroit, y compris ceux faits avec Edge.
    pub fn delete_highlight(&mut self, page: i32, at: (f32, f32)) -> Res<()> {
        self.check_unchanged()?;
        self.edit(page, -1, |p| {
            let Some(a) = find_highlight(p, at)? else {
                return refuse("aucun surlignage à cet endroit");
            };
            Ok(p.delete_annotation(a)?)
        })
    }

    fn check_unchanged(&self) -> Res<()> {
        if stamp(&self.path)? != self.stamp {
            return refuse("le fichier a été modifié par un autre logiciel, changement annulé");
        }
        Ok(())
    }

    /// Modifie une page et enregistre, en vérifiant le nombre d'annotations obtenu.
    ///
    /// Le fichier d'origine n'est jamais modifié sur place : copie temporaire,
    /// ajout incrémental, relecture de contrôle, fsync, puis renommage atomique.
    fn edit(&mut self, page: i32, delta: isize, f: impl FnOnce(&mut PdfPage) -> Res<()>) -> Res<()> {
        backup(&self.path)?;
        let dir = self.path.parent().ok_or("dossier introuvable")?;
        let tmp = tempfile::Builder::new()
            .prefix(&format!("{TMP_PREFIX}{}-", std::process::id()))
            .suffix(".pdf")
            .tempfile_in(dir)?;
        fs::copy(&self.path, tmp.path())?;

        let before = {
            let doc = PdfDocument::open(utf8(tmp.path())?)?;
            if !doc.can_be_saved_incrementally() {
                return refuse("ce PDF ne permet pas l'enregistrement incrémental");
            }
            let before = annotation_count(&doc, page)?;
            let mut p = doc.load_pdf_page(page)?;
            f(&mut p)?;
            let mut opt = PdfWriteOptions::default();
            opt.set_incremental(true);
            doc.save_with_options(utf8(tmp.path())?, opt)?;
            before
        };

        {
            let check = PdfDocument::open(utf8(tmp.path())?)?;
            if check.page_count()? != self.doc.page_count()?
                || Some(annotation_count(&check, page)?) != before.checked_add_signed(delta)
            {
                return Err("contrôle du fichier enregistré échoué, original intact".into());
            }
        }
        File::open(tmp.path())?.sync_all()?;
        if stamp(&self.path)? != self.stamp {
            return Err("le fichier a changé pendant l'enregistrement, original intact".into());
        }
        tmp.persist(&self.path)?;
        File::open(dir)?.sync_all()?;

        self.stamp = stamp(&self.path)?;
        self.doc = PdfDocument::open(utf8(&self.path)?)?;
        Ok(())
    }
}

/// Minuscule sans accent ; vide pour un accent isolé, deux lettres pour une ligature.
fn fold(c: char) -> Vec<char> {
    let simple = |s: &str| s.chars().collect();
    match c {
        '\u{300}'..='\u{36f}' | '\u{ad}' => return vec![],
        '’' | 'ʼ' | '‘' => return vec!['\''],
        '‐' | '‑' => return vec!['-'],
        'ﬀ' => return simple("ff"),
        'ﬁ' => return simple("fi"),
        'ﬂ' => return simple("fl"),
        'ﬃ' => return simple("ffi"),
        'ﬄ' => return simple("ffl"),
        'œ' | 'Œ' => return simple("oe"),
        'æ' | 'Æ' => return simple("ae"),
        _ if c.is_whitespace() => return vec![' '],
        _ => {}
    }
    c.to_lowercase()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        })
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

/// Réduit les suites d'espaces à une seule et enlève celles des bords.
fn squeeze(chars: impl Iterator<Item = char>) -> Vec<char> {
    let mut out: Vec<char> = vec![];
    for c in chars {
        if c != ' ' || out.last().is_some_and(|l| *l != ' ') {
            out.push(c);
        }
    }
    if out.last() == Some(&' ') {
        out.pop();
    }
    out
}

fn extent(q: &Quad) -> [f32; 4] {
    let xs = [q.ul.x, q.ur.x, q.ll.x, q.lr.x];
    let ys = [q.ul.y, q.ur.y, q.ll.y, q.lr.y];
    let lo = |v: &[f32]| v.iter().copied().fold(f32::MAX, f32::min);
    let hi = |v: &[f32]| v.iter().copied().fold(f32::MIN, f32::max);
    [lo(&xs), lo(&ys), hi(&xs), hi(&ys)]
}

/// Le surlignage le plus récent sous ce point.
fn find_highlight(page: &PdfPage, at: (f32, f32)) -> Res<Option<PdfAnnotation>> {
    let o = page.bounds()?;
    let (x, y) = (at.0 + o.x0, at.1 + o.y0);
    let mut found = None;
    for a in page.annotations() {
        if a.r#type()? != PdfAnnotationType::Highlight {
            continue;
        }
        let hit = a.quads()?.iter().any(|q| {
            let [x0, y0, x1, y1] = extent(q);
            x >= x0 && x <= x1 && y >= y0 && y <= y1
        });
        if hit {
            found = Some(a);
        }
    }
    Ok(found)
}

const TMP_PREFIX: &str = ".edgelike-";

/// Supprime les copies temporaires laissées par un de nos processus qui a été tué.
fn remove_orphans(path: &Path) {
    let Some(entries) = path.parent().and_then(|d| fs::read_dir(d).ok()) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.strip_prefix(TMP_PREFIX)?.strip_suffix(".pdf")?.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok());
        if pid.is_some_and(|pid| !Path::new(&format!("/proc/{pid}")).exists()) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Le fond sous le texte est-il sombre ?
fn is_dark(doc: &PdfDocument, page: i32, quads: &[Quad]) -> Res<bool> {
    let pix = doc.load_page(page)?.to_pixmap(
        &Matrix::new_scale(1.0, 1.0),
        &Colorspace::device_gray(),
        false,
        true,
    )?;
    let (ox, oy) = pix.origin();
    let (w, h, stride) = (pix.width() as i32, pix.height() as i32, pix.stride() as usize);
    // Médiane plutôt que moyenne : de grosses lettres blanches fausseraient la moyenne.
    let mut shades = [0u64; 256];
    for q in quads {
        let [x0, y0, x1, y1] = extent(q).map(|v| v as i32);
        for y in (y0 - oy).max(0)..(y1 - oy).min(h) {
            for x in (x0 - ox).max(0)..(x1 - ox).min(w) {
                shades[pix.samples()[y as usize * stride + x as usize] as usize] += 1;
            }
        }
    }
    let total: u64 = shades.iter().sum();
    Ok(shades[..110].iter().sum::<u64>() * 2 > total)
}

/// MuPDF surligne en « Multiply », invisible sur du noir. « Screen » éclaircit le fond.
fn lighten(annot: &PdfObject) -> Res<()> {
    let mut states = annot.try_clone()?;
    for key in ["AP", "N", "Resources", "ExtGState"] {
        states = states.get_dict(key)?.ok_or("apparence du surlignage introuvable")?;
    }
    for i in 0..states.dict_len()? {
        if let Some(mut state) = states.get_dict_val(i as i32)? {
            state.dict_put("BM", PdfObject::new_name("Screen")?)?;
        }
    }
    Ok(())
}

pub fn data_dir() -> Res<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or("HOME non défini")?;
    let dir = base.join("edgelike");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Garde une copie de l'original avant la toute première modification.
fn backup(path: &Path) -> Res<()> {
    let dir = data_dir()?.join("backups");
    fs::create_dir_all(&dir)?;
    let mut h = std::hash::DefaultHasher::new();
    path.hash(&mut h);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let dest = dir.join(format!("{:016x}-{name}", h.finish()));
    if !dest.exists() {
        let tmp = tempfile::NamedTempFile::new_in(&dir)?;
        fs::copy(path, tmp.path())?;
        File::open(tmp.path())?.sync_all()?;
        tmp.persist(&dest)?;
        File::open(&dir)?.sync_all()?;
    }
    Ok(())
}

fn select(doc: &PdfDocument, page: i32, a: (f32, f32), b: (f32, f32)) -> Res<Vec<Quad>> {
    let page = doc.load_page(page)?;
    let o = page.bounds()?;
    let text = page.to_text_page(TextPageFlags::empty())?;
    let lines: Vec<Vec<Quad>> = text
        .blocks()
        .flat_map(|bl| bl.lines().map(|l| l.chars().map(|c| c.quad()).collect()).collect::<Vec<_>>())
        .filter(|l: &Vec<Quad>| !l.is_empty())
        .collect();
    let (Some(p), Some(q)) = (
        nearest(&lines, a.0 + o.x0, a.1 + o.y0),
        nearest(&lines, b.0 + o.x0, b.1 + o.y0),
    ) else {
        return Ok(vec![]);
    };
    let (start, end) = if p <= q { (p, q) } else { (q, p) };
    Ok((start.0..=end.0)
        .map(|l| {
            let first = if l == start.0 { start.1 } else { 0 };
            let last = if l == end.0 { end.1 } else { lines[l].len() - 1 };
            let (f, g) = (&lines[l][first], &lines[l][last]);
            Quad::new(f.ul.clone(), g.ur.clone(), f.ll.clone(), g.lr.clone())
        })
        .collect())
}

/// Caractère le plus proche (ligne, position), à moins de 20 points.
fn nearest(lines: &[Vec<Quad>], x: f32, y: f32) -> Option<(usize, usize)> {
    let dist = |q: &Quad| {
        let ps: [&Point; 4] = [&q.ul, &q.ur, &q.ll, &q.lr];
        let min = |f: fn(&Point) -> f32| ps.iter().map(|p| f(p)).fold(f32::MAX, f32::min);
        let max = |f: fn(&Point) -> f32| ps.iter().map(|p| f(p)).fold(f32::MIN, f32::max);
        let dx = (min(|p| p.x) - x).max(x - max(|p| p.x)).max(0.0);
        let dy = (min(|p| p.y) - y).max(y - max(|p| p.y)).max(0.0);
        dx.hypot(dy)
    };
    lines
        .iter()
        .enumerate()
        .flat_map(|(i, l)| l.iter().enumerate().map(move |(j, q)| ((i, j), q)))
        .map(|(k, q)| (k, dist(q)))
        .filter(|(_, d)| *d < 20.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simple(s: &str) -> String {
        squeeze(s.chars().flat_map(fold)).into_iter().collect()
    }

    #[test]
    fn folds_accents_case_and_ligatures() {
        assert_eq!(simple("MÉMOIRE"), "memoire");
        assert_eq!(simple("me\u{301}moire"), "memoire");
        assert_eq!(simple("  Cœur  de ﬁle "), "coeur de file");
        assert_eq!(simple("l’été"), "l'ete");
    }
}

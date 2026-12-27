//! Accès au PDF : rendu, sélection de texte, surlignage enregistré sans risque.
use crate::lang::{tr, trf};
use mupdf::pdf::{
    PdfAnnotation, PdfAnnotationType, PdfDocument, PdfObject, PdfPage, PdfWriteOptions,
};
use mupdf::color::AnnotationColor;
use crate::mark::{Kind, Mark, P, distance};
use mupdf::{Buffer, Colorspace, DestinationKind, Matrix, Point, Quad, Rect, TextPageFlags};
use std::error::Error;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::Read;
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

impl Stamp {
    /// Forme texte, à garder hors du processus de rendu (qui s'arrête en veille).
    fn key(&self) -> String {
        let t = self.modified.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        format!("{}:{}:{}", self.ino, self.len, t.as_nanos())
    }
}

/// De quoi annuler une modification.
#[derive(Clone, Debug, PartialEq)]
pub struct Undo {
    /// État du fichier juste avant, puis juste après la modification.
    pub before: String,
    pub after: String,
    /// Longueur du fichier juste avant.
    pub len: u64,
}

fn stamp(path: &Path) -> Res<Stamp> {
    let m = fs::metadata(path)?;
    Ok(Stamp { ino: m.ino(), len: m.len(), modified: m.modified()? })
}

/// Un résultat de recherche : un rectangle par ligne touchée.
pub type Hit = Vec<[f32; 4]>;

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub rect: [f32; 4],
    pub page: u32,
    /// Hauteur visée dans la page, en points.
    pub top: f32,
    pub uri: String,
}

pub struct Engine {
    path: PathBuf,
    doc: PdfDocument,
    stamp: Stamp,
    /// Texte de la dernière page sélectionnée.
    text: Option<(i32, Lines)>,
}

pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

fn utf8(path: &Path) -> Res<&str> {
    path.to_str().ok_or_else(|| tr("path is not UTF-8", "chemin non UTF-8").into())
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
            return Err(tr("password-protected PDFs are not supported yet", "PDF protégé par mot de passe : non géré par ce prototype").into());
        }
        Ok(Self { path, doc, stamp, text: None })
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

    /// Texte entre deux points, élargi au mot ou à la ligne si demandé.
    pub fn selection(
        &mut self,
        page: i32,
        a: (f32, f32),
        b: (f32, f32),
        unit: Unit,
    ) -> Res<Option<Selection>> {
        // Relire le texte à chaque mouvement de souris serait trop lent.
        if self.text.as_ref().is_none_or(|t| t.0 != page) {
            self.text = Some((page, read_lines(&self.doc, page)?));
        }
        let lines = &self.text.as_ref().ok_or(tr("no text", "texte absent"))?.1;
        let o = self.doc.load_page(page)?.bounds()?;
        let at = |p: (f32, f32)| (p.0 + o.x0, p.1 + o.y0);
        let Some((start, end)) = span(lines, at(a), at(b), unit) else { return Ok(None) };
        let middle = |p: Place| {
            let [x0, y0, x1, y1] = extent(&lines[p.0][p.1].1);
            ((x0 + x1) / 2.0 - o.x0, (y0 + y1) / 2.0 - o.y0)
        };
        let (from, to) = if unit == Unit::Char { (a, b) } else { (middle(start), middle(end)) };
        let mut text = String::new();
        let mut rects = vec![];
        for l in pieces(lines, (start, end)) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.extend(l.iter().map(|c| c.0));
            let (f, g) = (extent(&l[0].1), extent(&l[l.len() - 1].1));
            rects.push([
                f[0].min(g[0]) - o.x0,
                f[1].min(g[1]) - o.y0,
                f[2].max(g[2]) - o.x0,
                f[3].max(g[3]) - o.y0,
            ]);
        }
        Ok(Some(Selection { text, rects, from, to }))
    }

    /// Liens d'une page. Une adresse vide désigne un lien vers une autre page.
    pub fn links(&self, page: i32) -> Res<Vec<Link>> {
        let p = self.doc.load_page(page)?;
        let o = p.bounds()?;
        Ok(p.links()?
            .map(|l| {
                let b = l.bounds;
                let rect = [b.x0 - o.x0, b.y0 - o.y0, b.x1 - o.x0, b.y1 - o.y0];
                match l.dest {
                    None => Link { rect, page: 0, top: 0.0, uri: l.uri },
                    Some(d) => {
                        let top = match d.kind {
                            DestinationKind::XYZ { top, .. } | DestinationKind::FitH { top } => top,
                            DestinationKind::FitR { top, .. } => Some(top),
                            _ => None,
                        };
                        let top = top.unwrap_or(0.0).max(0.0);
                        Link { rect, page: d.loc.page_number, top, uri: String::new() }
                    }
                }
            })
            .collect())
    }

    /// Annotation à cet endroit : 0 aucune, 1 surlignage, 2 dessin, 3 texte.
    pub fn mark_at(&self, page: i32, at: P) -> Res<u8> {
        let p = self.doc.load_pdf_page(page)?;
        Ok(match touched(&p, &[at], REACH)?.last().map(|a| a.r#type()).transpose()? {
            None => 0,
            Some(PdfAnnotationType::Ink) => 2,
            Some(PdfAnnotationType::FreeText) => 3,
            Some(_) => 1,
        })
    }

    /// Ajoute des annotations à une page, en un seul enregistrement.
    ///
    /// L'identifiant est inscrit dans chacune : rejouer la même ne fait rien.
    pub fn add_marks(&mut self, page: i32, marks: &[Mark]) -> Res<Option<Undo>> {
        self.check_unchanged()?;
        let mut known = vec![];
        for a in self.doc.load_pdf_page(page)?.annotations() {
            known.extend(name(&a)?);
        }
        let marks: Vec<&Mark> = marks.iter().filter(|m| !known.contains(&m.id)).collect();
        if marks.is_empty() {
            return Ok(None);
        }
        // Zone de texte à surligner, et fond sombre ou clair, avant toute modification.
        let mut areas = vec![];
        for m in &marks {
            let quads = match &m.kind {
                Kind::Highlight { from, to } => select(&self.doc, page, *from, *to)?,
                Kind::Ink { points, marker: true, .. } => vec![around(points)],
                _ => vec![],
            };
            if quads.is_empty() && matches!(m.kind, Kind::Highlight { .. }) {
                return refuse(tr("no text here", "aucun texte à cet endroit"));
            }
            let dark = !quads.is_empty() && is_dark(&self.doc, page, &quads)?;
            areas.push((quads, dark));
        }
        let o = self.doc.load_page(page)?.bounds()?;
        self.edit(page, |p| {
            let count = marks.len() as isize;
            for (m, (quads, dark)) in marks.iter().zip(areas) {
                write_mark(p, m, quads, dark, (o.x0, o.y0))?;
            }
            Ok(count)
        })
        .map(Some)
    }

    /// Supprime l'annotation la plus récente à cet endroit, y compris celles d'Edge.
    pub fn delete_at(&mut self, page: i32, at: P) -> Res<Undo> {
        self.check_unchanged()?;
        self.edit(page, |p| {
            let Some(a) = touched(p, &[at], REACH)?.pop() else {
                return refuse(tr("no annotation here", "aucune annotation à cet endroit"));
            };
            p.delete_annotation(a)?;
            Ok(-1)
        })
    }

    /// Supprime une annotation que l'on vient d'ajouter.
    pub fn delete_id(&mut self, page: i32, id: &str) -> Res<Undo> {
        self.check_unchanged()?;
        self.edit(page, |p| {
            for a in p.annotations() {
                if name(&a)?.as_deref() == Some(id) {
                    p.delete_annotation(a)?;
                    return Ok(-1);
                }
            }
            refuse(tr("annotation not found", "annotation introuvable"))
        })
    }

    /// Gomme : supprime tout ce que touche le trajet. `None` : rien touché, fichier intact.
    pub fn erase(&mut self, page: i32, path: &[P], radius: f32) -> Res<Option<Undo>> {
        if touched(&self.doc.load_pdf_page(page)?, path, radius)?.is_empty() {
            return Ok(None);
        }
        self.check_unchanged()?;
        self.edit(page, |p| {
            let hit = touched(p, path, radius)?;
            let count = hit.len() as isize;
            for a in hit {
                p.delete_annotation(a)?;
            }
            Ok(-count)
        })
        .map(Some)
    }

    fn check_unchanged(&self) -> Res<()> {
        if stamp(&self.path)? != self.stamp {
            return refuse(tr("the file was modified by another program, change cancelled", "le fichier a été modifié par un autre logiciel, changement annulé"));
        }
        Ok(())
    }

    /// Modifie une page et enregistre. `f` renvoie le nombre d'annotations ajoutées
    /// (ou retirées, en négatif), vérifié ensuite dans le fichier obtenu.
    ///
    /// Le fichier d'origine n'est jamais modifié sur place : copie temporaire,
    /// ajout incrémental, relecture de contrôle, fsync, puis renommage atomique.
    fn edit(&mut self, page: i32, f: impl FnOnce(&mut PdfPage) -> Res<isize>) -> Res<Undo> {
        backup(&self.path)?;
        let tmp = self.temp_copy()?;

        let (before, delta) = {
            let doc = PdfDocument::open(utf8(tmp.path())?)?;
            if !doc.can_be_saved_incrementally() {
                return refuse(tr("this PDF does not allow incremental saving", "ce PDF ne permet pas l'enregistrement incrémental"));
            }
            let before = annotation_count(&doc, page)?;
            let mut p = doc.load_pdf_page(page)?;
            let delta = f(&mut p)?;
            let mut opt = PdfWriteOptions::default();
            opt.set_incremental(true);
            doc.save_with_options(utf8(tmp.path())?, opt)?;
            (before, delta)
        };

        {
            let check = PdfDocument::open(utf8(tmp.path())?)?;
            if check.page_count()? != self.doc.page_count()?
                || Some(annotation_count(&check, page)?) != before.checked_add_signed(delta)
            {
                return Err(tr("the saved file failed verification, original untouched", "contrôle du fichier enregistré échoué, original intact").into());
            }
        }
        // L'ajout est fait à la fin : le début doit rester l'original, octet pour octet.
        // C'est ce qui permet d'annuler en recoupant le fichier.
        if !starts_with(tmp.path(), &self.path)? {
            return Err(tr("the saved file failed verification, original untouched", "contrôle du fichier enregistré échoué, original intact").into());
        }
        let (before, len) = (self.stamp.key(), self.stamp.len);
        self.replace_with(tmp)?;
        Ok(Undo { before, after: self.stamp.key(), len })
    }

    /// Met la copie vérifiée à la place du fichier.
    fn replace_with(&mut self, tmp: tempfile::NamedTempFile) -> Res<()> {
        File::open(tmp.path())?.sync_all()?;
        if stamp(&self.path)? != self.stamp {
            return Err(tr("the file changed while saving, original untouched", "le fichier a changé pendant l'enregistrement, original intact").into());
        }
        tmp.persist(&self.path)?;
        File::open(self.path.parent().ok_or(tr("folder not found", "dossier introuvable"))?)?.sync_all()?;
        self.stamp = stamp(&self.path)?;
        self.doc = PdfDocument::open(utf8(&self.path)?)?;
        Ok(())
    }

    /// Revient à l'état d'avant une modification. Renvoie le nouvel état du fichier.
    pub fn undo(&mut self, u: &Undo) -> Res<String> {
        self.check_unchanged()?;
        if self.stamp.key() != u.after || u.len == 0 || u.len >= self.stamp.len {
            return refuse(tr("the file was modified by another program, cannot undo", "le fichier a été modifié par un autre logiciel, annulation impossible"));
        }
        let tmp = self.temp_copy()?;
        File::options().write(true).open(tmp.path())?.set_len(u.len)?;
        if PdfDocument::open(utf8(tmp.path())?)?.page_count()? != self.doc.page_count()? {
            return Err(tr("the undone file failed verification, file untouched", "contrôle du fichier annulé échoué, fichier intact").into());
        }
        self.replace_with(tmp)?;
        Ok(self.stamp.key())
    }

    /// Copie dans le même dossier, pour pouvoir la renommer de façon atomique.
    fn temp_copy(&self) -> Res<tempfile::NamedTempFile> {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("{TMP_PREFIX}{}-", std::process::id()))
            .suffix(".pdf")
            .tempfile_in(self.path.parent().ok_or(tr("folder not found", "dossier introuvable"))?)?;
        fs::copy(&self.path, tmp.path())?;
        Ok(tmp)
    }
}

/// Le fichier `long` commence-t-il par tout le contenu de `short` ?
fn starts_with(long: &Path, short: &Path) -> Res<bool> {
    let (mut l, mut s) = (File::open(long)?, File::open(short)?);
    let (mut a, mut b) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    loop {
        let n = s.read(&mut a)?;
        if n == 0 {
            return Ok(true);
        }
        match l.read_exact(&mut b[..n]) {
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            r => r?,
        }
        if a[..n] != b[..n] {
            return Ok(false);
        }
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

/// Texte sans accents ni majuscules, pour comparer.
pub fn simplify(s: &str) -> String {
    squeeze(s.chars().flat_map(fold)).into_iter().collect()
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

/// Tolérance d'un clic, en points.
const REACH: f32 = 3.0;

fn name(a: &PdfAnnotation) -> Res<Option<String>> {
    let Some(n) = a.object().get_dict("NM")? else { return Ok(None) };
    Ok(n.as_string().ok().map(|n| n.to_string()))
}

/// Annotations que touche un trajet, de la plus ancienne à la plus récente.
fn touched(page: &PdfPage, path: &[P], radius: f32) -> Res<Vec<PdfAnnotation>> {
    use PdfAnnotationType::*;
    let o = page.bounds()?;
    let path: Vec<P> = path.iter().map(|p| (p.0 + o.x0, p.1 + o.y0)).collect();
    // Geste rapide : ses points peuvent être de part et d'autre d'un surlignage.
    let inside = |r: [f32; 4]| {
        let corners = [(r[0], r[1]), (r[2], r[1]), (r[2], r[3]), (r[0], r[3])];
        path.iter().any(|p| p.0 >= r[0] && p.0 <= r[2] && p.1 >= r[1] && p.1 <= r[3])
            || (0..4).any(|i| crosses(&path, corners[i], corners[(i + 1) % 4], 0.0))
    };
    let mut found = vec![];
    for a in page.annotations() {
        let hit = match a.r#type()? {
            Highlight | Underline | Squiggly | StrikeOut => a.quads()?.iter().any(|q| inside(extent(q))),
            FreeText => {
                let b = a.bounds()?;
                inside([b.x0, b.y0, b.x1, b.y1])
            }
            Ink => {
                let near = radius + a.border_width()? / 2.0;
                a.ink_list()?.iter().any(|stroke| {
                    let s: Vec<P> = stroke.iter().map(|p| (p.x, p.y)).collect();
                    let first = s.first().map(|p| (*p, *p));
                    let segments = s.windows(2).map(|w| (w[0], w[1])).chain(first);
                    segments.into_iter().any(|(a, b)| crosses(&path, a, b, near))
                })
            }
            _ => false,
        };
        if hit {
            found.push(a);
        }
    }
    Ok(found)
}

/// Le trajet passe-t-il à moins de `near` du segment [a, b] ? Un geste rapide laisse
/// de grands écarts entre ses points : on teste aussi les croisements.
fn crosses(path: &[P], a: P, b: P, near: f32) -> bool {
    let side = |p: P, q: P, r: P| (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0);
    path.iter().any(|p| distance(*p, a, b) <= near)
        || path.windows(2).any(|w| {
            let (p, q) = (w[0], w[1]);
            distance(a, p, q) <= near
                || distance(b, p, q) <= near
                || (side(p, q, a) * side(p, q, b) < 0.0 && side(a, b, p) * side(a, b, q) < 0.0)
        })
}

/// Rectangle autour d'un trait.
fn around(points: &[P]) -> Quad {
    let (lo, hi) = (f32::min, f32::max);
    let first = points.first().copied().unwrap_or_default();
    let r = points.iter().fold([first.0, first.1, first.0, first.1], |r, p| {
        [lo(r[0], p.0), lo(r[1], p.1), hi(r[2], p.0), hi(r[3], p.1)]
    });
    let [x0, y0, x1, y1] = [r[0] - 2.0, r[1] - 2.0, r[2] + 2.0, r[3] + 2.0];
    Quad::new(Point::new(x0, y0), Point::new(x1, y0), Point::new(x0, y1), Point::new(x1, y1))
}

fn write_mark(p: &mut PdfPage, m: &Mark, quads: Vec<Quad>, dark: bool, o: P) -> Res<()> {
    let c = |shift: u32| (m.color >> shift & 0xff) as f32 / 255.0;
    let color = AnnotationColor::Rgb { red: c(16), green: c(8), blue: c(0) };
    let mut blend = None;
    let mut a = match &m.kind {
        Kind::Highlight { .. } => {
            let mut a = p.add_highlight_annotation(quads)?;
            a.set_color(color)?;
            if dark {
                a.set_opacity(0.4)?;
                blend = Some("Screen");
            }
            a
        }
        Kind::Ink { points, width, marker } => {
            let mut a = p.add_ink_annotation([points.iter().map(|q| Point::new(q.0 + o.0, q.1 + o.1))])?;
            a.set_color(color)?;
            a.set_border_width(*width)?;
            if *marker {
                a.set_opacity(if dark { 0.4 } else { 0.6 })?;
                blend = Some(if dark { "Screen" } else { "Multiply" });
            }
            a
        }
        Kind::Text { at, size, font, text } => {
            let (x, y) = (at.0 + o.0, at.1 + o.1);
            let mut a = p.add_free_text_annotation(Rect::new(x, y, x + size.0, y + size.1), text)?;
            a.set_border_width(0.0)?;
            a.set_default_appearance("Helv", *font, Some(color))?;
            a
        }
    };
    a.object().dict_put("NM", PdfObject::new_string(&m.id)?)?;
    a.update()?;
    p.update()?;
    if let Kind::Text { font, .. } = &m.kind {
        raise_top(&a.object(), font * 0.3)?;
    }
    match blend {
        Some(mode) => set_blend(&a.object(), mode),
        None => Ok(()),
    }
}

/// MuPDF cale le cadre d'un texte au ras des capitales : l'accent d'un « É » serait
/// coupé. On agrandit du même montant le cadre et son emplacement dans la page.
fn raise_top(annot: &PdfObject, by: f32) -> Res<()> {
    let mut form = annot.try_clone()?;
    for key in ["AP", "N"] {
        form = form.get_dict(key)?.ok_or(tr("text appearance not found", "apparence du texte introuvable"))?;
    }
    // Page tournée : le haut du texte n'est pas celui du cadre.
    let turned = match form.get_dict("Matrix")? {
        Some(m) => (0..4).any(|i| {
            let v = m.get_array(i).ok().flatten().and_then(|v| v.as_float().ok());
            v.is_some_and(|v| v != if i == 0 || i == 3 { 1.0 } else { 0.0 })
        }),
        None => false,
    };
    if turned {
        return Ok(());
    }
    for (object, key) in [(annot, "Rect"), (&form, "BBox")] {
        let Some(mut r) = object.get_dict(key)? else { continue };
        let top = r.get_array(3)?.ok_or(tr("unreadable text frame", "cadre du texte illisible"))?.as_float()?;
        r.array_put(3, PdfObject::new_real(top + by)?)?;
    }
    // Le dessin se limite aussi lui-même : « x y largeur hauteur re W n » au début.
    let code = form.read_stream()?;
    let Some(end) = code.windows(4).position(|w| w == b" re\n") else { return Ok(()) };
    let start = code[..end].iter().rposition(|c| *c == b' ' || *c == b'\n').map_or(0, |i| i + 1);
    let Some(height) = std::str::from_utf8(&code[start..end]).ok().and_then(|h| h.parse::<f32>().ok())
    else {
        return Ok(());
    };
    let new = [&code[..start], format!("{}", height + by).as_bytes(), &code[end..]].concat();
    // Lettres accentuées codées sur un octet : ce n'est pas du texte UTF-8.
    form.write_stream_buffer(&Buffer::from_bytes(&new)?)?;
    Ok(())
}

const TMP_PREFIX: &str = ".leafstack-";

/// Supprime les copies temporaires laissées par un de nos processus qui a été tué.
fn remove_orphans(path: &Path) {
    let Some(entries) = path.parent().and_then(|d| fs::read_dir(d).ok()) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.strip_prefix(TMP_PREFIX).or(n.strip_prefix(".edgelike-"))?.strip_suffix(".pdf")?.split_once('-'))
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

/// « Multiply » laisse le texte noir lisible, mais ne se voit pas sur un fond noir :
/// là, « Screen » éclaircit le fond.
fn set_blend(annot: &PdfObject, mode: &str) -> Res<()> {
    let mut states = annot.try_clone()?;
    for key in ["AP", "N", "Resources", "ExtGState"] {
        states = states.get_dict(key)?.ok_or(tr("highlight appearance not found", "apparence du surlignage introuvable"))?;
    }
    for i in 0..states.dict_len()? {
        if let Some(mut state) = states.get_dict_val(i as i32)? {
            state.dict_put("BM", PdfObject::new_name(mode)?)?;
        }
    }
    Ok(())
}

/// Ancien nom du programme, pour reprendre ses données.
const OLD_NAME: &str = "edgelike";

/// Au premier lancement sous le nom Leafstack, reprend la session et les sauvegardes
/// d'EDGELIKE, d'un seul renommage. Pas tant qu'il est ouvert : il y écrit encore.
pub fn adopt_old_data() -> Res<()> {
    let base = data_base()?;
    let (old, new) = (base.join(OLD_NAME), base.join("leafstack"));
    if new.exists() || !old.join("session.db").exists() {
        return Ok(());
    }
    let is_old = |exe: PathBuf| {
        let name = exe.file_name().unwrap_or_default().to_string_lossy().into_owned();
        name.trim_end_matches(" (deleted)") == OLD_NAME
    };
    let running = fs::read_dir("/proc")?
        .flatten()
        .any(|p| fs::read_link(p.path().join("exe")).is_ok_and(is_old));
    if running {
        return Err(tr("Close EDGELIKE first, then start Leafstack again: it will bring your tabs over.", "Ferme d'abord EDGELIKE, puis relance Leafstack : il reprendra tes onglets.").into());
    }
    fs::rename(&old, &new)?;
    eprintln!("{}", trf!("EDGELIKE data moved to {}", "Données d'EDGELIKE reprises dans {}", new.display()));
    Ok(())
}

pub fn data_dir() -> Res<PathBuf> {
    let dir = data_base()?.join("leafstack");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn data_base() -> Res<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or(tr("HOME is not set", "HOME non défini"))?;
    Ok(base)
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

/// Lettres d'une page, ligne par ligne.
type Lines = Vec<Vec<(char, Quad)>>;

/// Texte sélectionné, en points PDF depuis le coin haut gauche de la page.
#[derive(Debug, PartialEq)]
pub struct Selection {
    pub text: String,
    /// Un rectangle par ligne.
    pub rects: Hit,
    /// Deux points qui redonnent la même sélection.
    pub from: (f32, f32),
    pub to: (f32, f32),
}

/// Étendue d'une sélection : lettres visées, mots ou lignes entiers.
#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    Char,
    Word,
    Line,
}

fn read_lines(doc: &PdfDocument, page: i32) -> Res<Lines> {
    let text = doc.load_page(page)?.to_text_page(TextPageFlags::empty())?;
    let mut lines = vec![];
    for block in text.blocks() {
        for l in block.lines() {
            let line: Vec<_> = l.chars().map(|c| (c.char().unwrap_or(' '), c.quad())).collect();
            if !line.is_empty() {
                lines.push(line);
            }
        }
    }
    Ok(lines)
}

type Place = (usize, usize);

/// Première et dernière lettre entre deux points de la page.
fn span(lines: &Lines, a: (f32, f32), b: (f32, f32), unit: Unit) -> Option<(Place, Place)> {
    // Le départ doit toucher du texte ; l'arrivée peut finir dans une marge.
    let (p, q) = (nearest(lines, a.0, a.1, 20.0)?, nearest(lines, b.0, b.1, f32::MAX)?);
    let (mut start, mut end) = if p <= q { (p, q) } else { (q, p) };
    let inside = |c: &(char, Quad)| match unit {
        Unit::Char => false,
        Unit::Word => c.0.is_alphanumeric() || c.0 == '_',
        Unit::Line => true,
    };
    while start.1 > 0 && inside(&lines[start.0][start.1]) && inside(&lines[start.0][start.1 - 1]) {
        start.1 -= 1;
    }
    let last = &lines[end.0];
    while end.1 + 1 < last.len() && inside(&last[end.1]) && inside(&last[end.1 + 1]) {
        end.1 += 1;
    }
    Some((start, end))
}

/// Lettres sélectionnées de chaque ligne.
fn pieces(lines: &Lines, (start, end): (Place, Place)) -> impl Iterator<Item = &[(char, Quad)]> {
    (start.0..=end.0).map(move |l| {
        let first = if l == start.0 { start.1 } else { 0 };
        let last = if l == end.0 { end.1 } else { lines[l].len() - 1 };
        &lines[l][first..=last]
    })
}

fn select(doc: &PdfDocument, page: i32, a: (f32, f32), b: (f32, f32)) -> Res<Vec<Quad>> {
    let o = doc.load_page(page)?.bounds()?;
    let lines = read_lines(doc, page)?;
    let at = |p: (f32, f32)| (p.0 + o.x0, p.1 + o.y0);
    let Some(span) = span(&lines, at(a), at(b), Unit::Char) else { return Ok(vec![]) };
    Ok(pieces(&lines, span)
        .map(|l| {
            let (f, g) = (&l[0].1, &l[l.len() - 1].1);
            Quad::new(f.ul.clone(), g.ur.clone(), f.ll.clone(), g.lr.clone())
        })
        .collect())
}

/// Lettre la plus proche (ligne, position), à moins de `limit` points.
fn nearest(lines: &Lines, x: f32, y: f32, limit: f32) -> Option<Place> {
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
        .flat_map(|(i, l)| l.iter().enumerate().map(move |(j, c)| ((i, j), &c.1)))
        .map(|(k, q)| (k, dist(q)))
        .filter(|(_, d)| *d < limit)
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

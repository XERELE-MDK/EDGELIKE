//! Un processus par PDF. Il s'arrête après une période d'inactivité (veille)
//! et redémarre à la demande suivante ; un crash n'atteint pas la fenêtre.
use crate::lang::{tr, trf};
use crate::mark::{Kind, Mark, P, pack_all, unpack_all};
use crate::engine::{Bitmap, Engine, Hit, Link, Refused, Res, Selection, Undo, Unit};
use std::collections::VecDeque;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

fn get_u32(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn get_f32(r: &mut impl Read) -> std::io::Result<f32> {
    get_u32(r).map(f32::from_bits)
}
fn put(w: &mut impl Write, v: u32) -> std::io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

const SIZES_CHUNK: usize = 100;
/// Pause du stylo avant d'enregistrer.
const PAUSE: Duration = Duration::from_millis(700);

/// Boucle du processus enfant. Requête : commande, page, nombres, identifiant. Réponse : statut, longueur, données.
pub fn child_main(path: &Path) -> Res<()> {
    let mut engine = Engine::open(path);
    let mut input = BufReader::new(std::io::stdin());
    let mut out = BufWriter::new(std::io::stdout());
    let mut cmd = [0u8];
    while input.read_exact(&mut cmd).is_ok() {
        let mut args = [0f32; 5];
        let count = match cmd[0] {
            b'R' => 1,
            b'T' => 5,
            b'E' => 1,
            b'P' | b'D' => 2,
            _ => 0,
        };
        let page = get_u32(&mut input)? as i32;
        for a in &mut args[..count] {
            *a = get_f32(&mut input)?;
        }
        let mut id = vec![0; get_u32(&mut input)? as usize];
        input.read_exact(&mut id)?;
        let id = String::from_utf8_lossy(&id);
        let reply: Res<Vec<u8>> = match &mut engine {
            Err(e) => Err(e.to_string().into()),
            Ok(en) => match cmd[0] {
                b'S' => en.page_sizes(page as usize, SIZES_CHUNK).and_then(|s| {
                    let mut v = (en.page_count()? as u32).to_le_bytes().to_vec();
                    v.extend(s.iter().flat_map(|(w, h)| [w.to_le_bytes(), h.to_le_bytes()]).flatten());
                    Ok(v)
                }),
                b'O' => en.outline().map(|o| {
                    let mut v = vec![];
                    for (depth, page, title) in o {
                        v.extend(depth.to_le_bytes());
                        v.extend(page.to_le_bytes());
                        v.extend((title.len() as u32).to_le_bytes());
                        v.extend(title.as_bytes());
                    }
                    v
                }),
                b'F' => en.search(page, &id).map(|hits| {
                    let mut v: Vec<u8> = vec![];
                    for hit in hits {
                        v.extend((hit.len() as u32).to_le_bytes());
                        v.extend(hit.iter().flatten().flat_map(|x| x.to_le_bytes()));
                    }
                    v
                }),
                b'P' => en.mark_at(page, (args[0], args[1])).map(|kind| vec![kind]),
                b'D' => en.delete_at(page, (args[0], args[1])).map(|u| pack_undo(&u)),
                b'R' => en.render(page, args[0]).map(|b| {
                    let mut v = Vec::with_capacity(b.rgb.len() + 8);
                    v.extend(b.width.to_le_bytes());
                    v.extend(b.height.to_le_bytes());
                    v.extend(b.rgb);
                    v
                }),
                b'A' => match unpack_all(page as usize, &id) {
                    Some(marks) => en.add_marks(page, &marks).map(pack_some),
                    None => Err(tr("unreadable annotation", "annotation illisible").into()),
                },
                b'X' => en.delete_id(page, &id).map(|u| pack_undo(&u)),
                b'E' => en.erase(page, &unpack_path(&id), args[0]).map(pack_some),
                b'U' => match unpack_undo(id.as_bytes()) {
                    Some(u) => en.undo(&u).map(String::into_bytes),
                    None => Err(tr("unreadable undo", "annulation illisible").into()),
                },
                b'T' => {
                    let unit = [Unit::Char, Unit::Word, Unit::Line][args[4] as usize % 3];
                    en.selection(page, (args[0], args[1]), (args[2], args[3]), unit)
                        .map(|s| s.map_or(vec![], |s| pack_selection(&s)))
                }
                b'L' => en.links(page).map(|links| pack_links(&links)),
                _ => Err(tr("unknown command", "commande inconnue").into()),
            },
        };
        let (status, data) = match reply {
            Ok(d) => (0, d),
            Err(e) => (if e.is::<Refused>() { 2 } else { 1 }, e.to_string().into_bytes()),
        };
        put(&mut out, status)?;
        put(&mut out, data.len() as u32)?;
        out.write_all(&data)?;
        out.flush()?;
    }
    Ok(())
}

fn pack_some(u: Option<Undo>) -> Vec<u8> {
    u.map_or(vec![], |u| pack_undo(&u))
}

fn pack_path(path: &[P]) -> String {
    path.iter().map(|p| format!("{} {}", p.0, p.1)).collect::<Vec<_>>().join(" ")
}

fn unpack_path(s: &str) -> Vec<P> {
    let n: Vec<f32> = s.split(' ').filter_map(|v| v.parse().ok()).collect();
    n.chunks_exact(2).map(|c| (c[0], c[1])).collect()
}

fn pack_undo(u: &Undo) -> Vec<u8> {
    format!("{} {} {}", u.before, u.after, u.len).into_bytes()
}

fn unpack_undo(data: &[u8]) -> Option<Undo> {
    let mut parts = std::str::from_utf8(data).ok()?.split(' ');
    let (before, after) = (parts.next()?.into(), parts.next()?.into());
    Some(Undo { before, after, len: parts.next()?.parse().ok()? })
}

/// Une modification que l'on peut annuler.
struct Step {
    page: usize,
    undo: Undo,
    /// Annotations ajoutées ensemble : elles s'annulent une par une.
    ids: Vec<String>,
}

/// Retient une modification. Si le fichier a changé entre-temps par un autre
/// logiciel, les anciennes ne sont plus annulables.
fn remember(steps: &mut Vec<Step>, page: usize, ids: Vec<String>, data: &[u8]) {
    let Some(undo) = unpack_undo(data) else { return };
    if steps.last().is_some_and(|last| last.undo.after != undo.before) {
        steps.clear();
    }
    steps.push(Step { page, undo, ids });
}

fn pack_selection(s: &Selection) -> Vec<u8> {
    let mut v = vec![];
    v.extend([s.from.0, s.from.1, s.to.0, s.to.1].iter().flat_map(|x| x.to_le_bytes()));
    v.extend((s.rects.len() as u32).to_le_bytes());
    v.extend(s.rects.iter().flatten().flat_map(|x| x.to_le_bytes()));
    v.extend(s.text.as_bytes());
    v
}

fn unpack_selection(mut r: &[u8]) -> Option<Selection> {
    let mut f = || get_f32(&mut r).ok();
    let (from, to) = ((f()?, f()?), (f()?, f()?));
    let mut rects = vec![[0.0; 4]; get_u32(&mut r).ok()? as usize];
    for v in rects.iter_mut().flatten() {
        *v = get_f32(&mut r).ok()?;
    }
    Some(Selection { text: String::from_utf8_lossy(r).into_owned(), rects, from, to })
}

fn pack_links(links: &[Link]) -> Vec<u8> {
    let mut v = vec![];
    for l in links {
        v.extend(l.rect.iter().flat_map(|x| x.to_le_bytes()));
        v.extend(l.page.to_le_bytes());
        v.extend(l.top.to_le_bytes());
        v.extend((l.uri.len() as u32).to_le_bytes());
        v.extend(l.uri.as_bytes());
    }
    v
}

fn unpack_links(mut r: &[u8]) -> Vec<Link> {
    let mut links = vec![];
    while let Ok(x0) = get_f32(&mut r) {
        let mut f = || get_f32(&mut r).unwrap_or(0.0);
        let rect = [x0, f(), f(), f()];
        let page = get_u32(&mut r).unwrap_or(0);
        let top = get_f32(&mut r).unwrap_or(0.0);
        let len = get_u32(&mut r).unwrap_or(0) as usize;
        let (uri, rest) = r.split_at(len.min(r.len()));
        links.push(Link { rect, page, top, uri: String::from_utf8_lossy(uri).into_owned() });
        r = rest;
    }
    links
}

pub enum Event {
    /// Nombre total de pages, première page décrite, tailles.
    Sizes(usize, usize, Vec<(f32, f32)>),
    Page { page: usize, scale: f32, bitmap: Bitmap },
    /// Table des matières : profondeur, page, titre.
    Outline(Vec<(u32, u32, String)>),
    /// Annotations enregistrées dans le PDF.
    Added(Vec<Mark>),
    Refused(Vec<Mark>, String),
    /// Résultats d'une page ; le premier nombre identifie la recherche.
    Hits(u32, usize, Vec<Hit>),
    SearchDone(u32),
    /// Une annotation se trouve sous le clic droit (type de `Engine::mark_at`).
    MarkAt(usize, P, u8),
    Deleted(usize),
    /// Dernière modification annulée, sur cette page ; annotations retirées.
    Undone(usize, Vec<String>),
    /// Texte sélectionné ; vrai quand la souris est relâchée.
    Selected(usize, Option<Selection>, bool),
    Links(usize, Vec<Link>),
    Failed(String),
    /// Le processus de rendu vient de démarrer (vrai) ou de se mettre en veille (faux).
    Awake(bool),
}

impl Jobs {
    fn is_idle(&self) -> bool {
        self.wanted.is_empty()
            && self.edits.is_empty()
            && self.select.is_none()
            && self.links.is_empty()
            && self.probe.is_none()
            && self.search.is_none()
            && !self.closing
    }

    /// Attente avant d'enregistrer : recopier le PDF à chaque trait d'une écriture à la
    /// main serait lourd. Le journal les protège déjà.
    fn hold(&self) -> Duration {
        let ink = |e: &Edit| matches!(e, Edit::Add(Mark { kind: Kind::Ink { .. }, .. }));
        match self.last_ink {
            Some(t) if !self.closing && self.edits.iter().all(ink) => PAUSE.saturating_sub(t.elapsed()),
            _ => Duration::ZERO,
        }
    }

    /// Prochaine modification, avec les traits suivants de la même page.
    fn next_edit(&mut self) -> Option<Edit> {
        if !self.hold().is_zero() {
            return None;
        }
        let first = self.edits.pop_front()?;
        let Edit::Add(m) = first else { return Some(first) };
        let mut batch = vec![m];
        while let Some(Edit::Add(n)) = self.edits.front() {
            let ink = |m: &Mark| matches!(m.kind, Kind::Ink { .. });
            if n.page != batch[0].page || !ink(n) || !ink(&batch[0]) {
                break;
            }
            if let Some(Edit::Add(n)) = self.edits.pop_front() {
                batch.push(n);
            }
        }
        Some(Edit::Batch(batch))
    }
}

struct Search {
    number: u32,
    needle: String,
    /// Pages restantes, en partant de la page affichée.
    pages: std::vec::IntoIter<usize>,
}

/// Modifications du PDF, faites dans l'ordre demandé.
enum Edit {
    Add(Mark),
    Batch(Vec<Mark>),
    Erase(usize, Vec<P>, f32),
    Delete(usize, (f32, f32)),
    Undo,
}

#[derive(Clone, Copy)]
pub struct Select {
    pub page: usize,
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub unit: Unit,
    /// Souris relâchée.
    pub done: bool,
}

#[derive(Default)]
struct Jobs {
    edits: VecDeque<Edit>,
    last_ink: Option<Instant>,
    /// Seule la dernière position de la souris compte.
    select: Option<Select>,
    links: Vec<usize>,
    /// Pages utiles maintenant ; remplacées à chaque défilement, donc jamais de retard accumulé.
    wanted: Vec<(usize, f32)>,
    probe: Option<(usize, (f32, f32))>,
    search: Option<Search>,
    closing: bool,
}

pub struct Handle {
    jobs: Arc<(Mutex<Jobs>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Proc {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Proc {
    fn start(path: &Path) -> Res<Self> {
        let mut child = Command::new("/proc/self/exe")
            .arg("--worker")
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().ok_or("stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("stdout")?);
        Ok(Self { child, input, output })
    }

    fn call(&mut self, cmd: u8, page: usize, args: &[f32], id: &str) -> Res<Result<Vec<u8>, (u32, String)>> {
        let mut m = vec![cmd];
        m.extend((page as u32).to_le_bytes());
        args.iter().for_each(|a| m.extend(a.to_le_bytes()));
        m.extend((id.len() as u32).to_le_bytes());
        m.extend(id.as_bytes());
        self.input.write_all(&m)?;
        let status = get_u32(&mut self.output)?;
        let len = get_u32(&mut self.output)? as usize;
        let mut data = vec![0; len];
        self.output.read_exact(&mut data)?;
        Ok(if status == 0 { Ok(data) } else { Err((status, String::from_utf8_lossy(&data).into_owned())) })
    }

    /// Fermer l'entrée laisse l'enfant finir proprement.
    fn stop(self) {
        let Self { mut child, input, output } = self;
        drop(input);
        drop(output);
        let _ = child.wait();
    }
}

impl Handle {
    pub fn new(path: PathBuf, idle: Duration, events: async_channel::Sender<Event>) -> Self {
        let jobs = Arc::new((Mutex::new(Jobs::default()), Condvar::new()));
        let shared = jobs.clone();
        let thread = std::thread::spawn(move || run(&path, idle, &shared, &events));
        Self { jobs, thread: Some(thread) }
    }
    pub fn want(&self, pages: Vec<(usize, f32)>) {
        self.jobs.0.lock().unwrap().wanted = pages;
        self.jobs.1.notify_one();
    }
    pub fn add(&self, m: Mark) {
        let mut jobs = self.jobs.0.lock().unwrap();
        if matches!(m.kind, Kind::Ink { .. }) {
            jobs.last_ink = Some(Instant::now());
        }
        jobs.edits.push_back(Edit::Add(m));
        drop(jobs);
        self.jobs.1.notify_one();
    }
    pub fn erase(&self, page: usize, path: Vec<P>, radius: f32) {
        self.jobs.0.lock().unwrap().edits.push_back(Edit::Erase(page, path, radius));
        self.jobs.1.notify_one();
    }
    pub fn probe(&self, page: usize, at: (f32, f32)) {
        self.jobs.0.lock().unwrap().probe = Some((page, at));
        self.jobs.1.notify_one();
    }
    pub fn delete_at(&self, page: usize, at: (f32, f32)) {
        self.jobs.0.lock().unwrap().edits.push_back(Edit::Delete(page, at));
        self.jobs.1.notify_one();
    }
    pub fn undo(&self) {
        self.jobs.0.lock().unwrap().edits.push_back(Edit::Undo);
        self.jobs.1.notify_one();
    }
    pub fn select(&self, s: Select) {
        self.jobs.0.lock().unwrap().select = Some(s);
        self.jobs.1.notify_one();
    }
    pub fn links(&self, page: usize) {
        self.jobs.0.lock().unwrap().links.push(page);
        self.jobs.1.notify_one();
    }
    /// Remplace la recherche en cours ; un texte vide l'arrête.
    pub fn search(&self, number: u32, needle: &str, pages: Vec<usize>) {
        self.jobs.0.lock().unwrap().search = (!needle.is_empty())
            .then(|| Search { number, needle: needle.into(), pages: pages.into_iter() });
        self.jobs.1.notify_one();
    }
    /// Attend la fin des surlignages en attente.
    pub fn close(&mut self) {
        self.jobs.0.lock().unwrap().closing = true;
        self.jobs.1.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

enum Job {
    Sizes(usize),
    Outline,
    Add(Vec<Mark>),
    Erase(usize, Vec<P>, f32),
    Undo(usize, Undo),
    /// Annule une annotation parmi celles ajoutées ensemble.
    Remove(usize, String),
    Select(Select),
    Links(usize),
    Render(usize, f32),
    Probe(usize, (f32, f32)),
    Delete(usize, (f32, f32)),
    Search(u32, usize, String),
}

fn run(
    path: &Path,
    idle: Duration,
    shared: &(Mutex<Jobs>, Condvar),
    events: &async_channel::Sender<Event>,
) {
    let mut proc: Option<Proc> = None;
    let mut next_sizes = Some(0);
    let mut outline_due = false;
    // Gardé ici plutôt que dans l'enfant : il survit à la mise en veille.
    let mut steps: Vec<Step> = vec![];
    loop {
        let job = {
            let mut jobs = shared.0.lock().unwrap();
            loop {
                match jobs.next_edit() {
                    Some(Edit::Add(m)) => break Job::Add(vec![m]),
                    Some(Edit::Batch(m)) => break Job::Add(m),
                    Some(Edit::Erase(page, path, radius)) => break Job::Erase(page, path, radius),
                    Some(Edit::Delete(page, at)) => break Job::Delete(page, at),
                    Some(Edit::Undo) => match steps.last() {
                        Some(s) if s.ids.len() > 1 => {
                            break Job::Remove(s.page, s.ids[s.ids.len() - 1].clone());
                        }
                        Some(s) => break Job::Undo(s.page, s.undo.clone()),
                        None => {
                            let _ = events.send_blocking(Event::Failed(tr("nothing to undo", "rien à annuler").into()));
                            continue;
                        }
                    },
                    None => {}
                }
                if jobs.closing {
                    drop(jobs);
                    if let Some(p) = proc.take() {
                        p.stop();
                    }
                    return;
                }
                if let Some((page, at)) = jobs.probe.take() {
                    break Job::Probe(page, at);
                }
                if let Some(s) = jobs.select.take() {
                    break Job::Select(s);
                }
                if !jobs.wanted.is_empty() {
                    let (p, s) = jobs.wanted.remove(0);
                    break Job::Render(p, s);
                }
                if let Some(page) = jobs.links.pop() {
                    break Job::Links(page);
                }
                if let Some(from) = next_sizes.take() {
                    break Job::Sizes(from);
                }
                if std::mem::take(&mut outline_due) {
                    break Job::Outline;
                }
                if let Some(s) = &mut jobs.search {
                    match s.pages.next() {
                        Some(page) => break Job::Search(s.number, page, s.needle.clone()),
                        None => {
                            let _ = events.send_blocking(Event::SearchDone(s.number));
                            jobs.search = None;
                            continue;
                        }
                    }
                }
                let wait = Some(jobs.hold()).filter(|h| !h.is_zero());
                if proc.is_some() || wait.is_some() {
                    let (guard, timeout) = shared.1.wait_timeout(jobs, wait.unwrap_or(idle)).unwrap();
                    jobs = guard;
                    if wait.is_none() && timeout.timed_out() && jobs.is_idle() {
                        proc.take().unwrap().stop();
                        let _ = events.send_blocking(Event::Awake(false));
                    }
                } else {
                    jobs = shared.1.wait(jobs).unwrap();
                }
            }
        };
        if proc.is_none() {
            match Proc::start(path) {
                Ok(p) => {
                    proc = Some(p);
                    let _ = events.send_blocking(Event::Awake(true));
                }
                Err(e) => {
                    let _ = events.send_blocking(Event::Failed(e.to_string()));
                    continue;
                }
            }
        }
        let p = proc.as_mut().unwrap();
        let reply = match &job {
            Job::Sizes(from) => p.call(b'S', *from, &[], ""),
            Job::Outline => p.call(b'O', 0, &[], ""),
            Job::Render(n, s) => p.call(b'R', *n, &[*s], ""),
            Job::Probe(n, at) => p.call(b'P', *n, &[at.0, at.1], ""),
            Job::Delete(n, at) => p.call(b'D', *n, &[at.0, at.1], ""),
            Job::Undo(n, u) => p.call(b'U', *n, &[], &String::from_utf8_lossy(&pack_undo(u))),
            Job::Links(n) => p.call(b'L', *n, &[], ""),
            Job::Select(s) => {
                let args = [s.from.0, s.from.1, s.to.0, s.to.1, s.unit as u8 as f32];
                p.call(b'T', s.page, &args, "")
            }
            Job::Search(_, n, needle) => p.call(b'F', *n, &[], needle),
            Job::Add(m) => p.call(b'A', m[0].page, &[], &pack_all(m)),
            Job::Remove(n, id) => p.call(b'X', *n, &[], id),
            Job::Erase(n, path, radius) => p.call(b'E', *n, &[*radius], &pack_path(path)),
        };
        let event = match reply {
            Err(e) => {
                if let Some(mut dead) = proc.take() {
                    let _ = dead.child.kill();
                    let _ = dead.child.wait();
                }
                Event::Failed(trf!("the rendering process stopped ({e})", "processus de rendu interrompu ({e})"))
            }
            Ok(Err((status, e))) => match job {
                Job::Add(m) if status == 2 => Event::Refused(m, e),
                _ => Event::Failed(e),
            },
            Ok(Ok(data)) => match job {
                Job::Sizes(from) => {
                    let total = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
                    let sizes: Vec<_> = data[4..]
                        .chunks_exact(8)
                        .map(|c| {
                            let f = |i: usize| f32::from_le_bytes(c[i..i + 4].try_into().unwrap());
                            (f(0), f(4))
                        })
                        .collect();
                    let next = from + sizes.len();
                    outline_due |= from == 0;
                    next_sizes = (next < total && !sizes.is_empty()).then_some(next);
                    Event::Sizes(total, from, sizes)
                }
                Job::Outline => {
                    let mut r = &data[..];
                    let mut items = vec![];
                    while let (Ok(depth), Ok(page), Ok(len)) =
                        (get_u32(&mut r), get_u32(&mut r), get_u32(&mut r))
                    {
                        let (title, rest) = r.split_at(len as usize);
                        items.push((depth, page, String::from_utf8_lossy(title).into_owned()));
                        r = rest;
                    }
                    Event::Outline(items)
                }
                Job::Render(page, scale) => {
                    let n = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
                    let (width, height) = (n(0), n(4));
                    let mut rgb = data;
                    rgb.drain(..8);
                    Event::Page { page, scale, bitmap: Bitmap { width, height, rgb } }
                }
                Job::Add(m) => {
                    remember(&mut steps, m[0].page, m.iter().map(|m| m.id.clone()).collect(), &data);
                    Event::Added(m)
                }
                Job::Delete(page, _) => {
                    remember(&mut steps, page, vec![], &data);
                    Event::Deleted(page)
                }
                // Gomme passée à côté : rien n'a changé.
                Job::Erase(..) if data.is_empty() => continue,
                Job::Erase(page, ..) => {
                    remember(&mut steps, page, vec![], &data);
                    Event::Deleted(page)
                }
                Job::Remove(page, id) => {
                    if let (Some(s), Some(u)) = (steps.last_mut(), unpack_undo(&data)) {
                        s.ids.pop();
                        s.undo.after = u.after;
                    }
                    Event::Undone(page, vec![id])
                }
                Job::Undo(page, _) => {
                    let ids = steps.pop().map_or(vec![], |s| s.ids);
                    // Le fichier est revenu à l'état d'avant, mais avec une nouvelle date.
                    if let Some(s) = steps.last_mut() {
                        s.undo.after = String::from_utf8_lossy(&data).into_owned();
                    }
                    Event::Undone(page, ids)
                }
                Job::Select(s) => Event::Selected(s.page, unpack_selection(&data), s.done),
                Job::Links(page) => Event::Links(page, unpack_links(&data)),
                Job::Probe(page, at) if data.first().is_some_and(|k| *k > 0) => {
                    Event::MarkAt(page, at, data[0])
                }
                Job::Probe(..) => continue,
                Job::Search(number, page, _) => {
                    if data.is_empty() {
                        continue;
                    }
                    let mut r = &data[..];
                    let mut hits = vec![];
                    while let Ok(lines) = get_u32(&mut r) {
                        let mut hit: Hit = vec![[0.0; 4]; lines as usize];
                        for v in hit.iter_mut().flatten() {
                            *v = get_f32(&mut r).unwrap_or(0.0);
                        }
                        hits.push(hit);
                    }
                    Event::Hits(number, page, hits)
                }
            },
        };
        if events.send_blocking(event).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_round_trip() {
        let link = |page, uri: &str| Link { rect: [1.0, 2.0, 3.0, 4.0], page, top: 5.5, uri: uri.into() };
        let sent = [link(3, ""), link(0, "https://exemple.fr/é"), link(7, "")];
        assert_eq!(unpack_links(&pack_links(&sent)), sent);
    }

    #[test]
    fn selection_round_trip() {
        let rects = vec![[1.0, 2.0, 3.0, 4.0]; 2];
        let s = Selection { text: "déjà\nvu".into(), rects, from: (1.0, 2.0), to: (3.0, 4.0) };
        assert_eq!(unpack_selection(&pack_selection(&s)), Some(s));
        assert_eq!(unpack_selection(&[]), None);
    }

    #[test]
    fn outside_change_forgets_older_undos() {
        let u = |before: &str, after: &str| {
            pack_undo(&Undo { before: before.into(), after: after.into(), len: 9 })
        };
        let mut stack = vec![];
        remember(&mut stack, 0, vec![], &u("a", "b"));
        remember(&mut stack, 1, vec![], &u("b", "c"));
        assert_eq!(stack.len(), 2);
        remember(&mut stack, 2, vec![], &u("autre", "d"));
        assert_eq!(stack.iter().map(|s| s.page).collect::<Vec<_>>(), [2]);
        remember(&mut stack, 3, vec![], &[]);
        assert_eq!(stack.len(), 1);
    }
}

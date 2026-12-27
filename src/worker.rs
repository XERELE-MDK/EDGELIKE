//! Un processus par PDF. Il s'arrête après une période d'inactivité (veille)
//! et redémarre à la demande suivante ; un crash n'atteint pas la fenêtre.
use crate::engine::{Bitmap, Engine, Hit, Refused, Res};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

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
            b'H' => 5,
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
                b'P' => en.has_highlight(page, (args[0], args[1])).map(|yes| vec![yes as u8]),
                b'D' => en.delete_highlight(page, (args[0], args[1])).map(|_| vec![]),
                b'R' => en.render(page, args[0]).map(|b| {
                    let mut v = Vec::with_capacity(b.rgb.len() + 8);
                    v.extend(b.width.to_le_bytes());
                    v.extend(b.height.to_le_bytes());
                    v.extend(b.rgb);
                    v
                }),
                b'H' => en.highlight(&id, page, (args[0], args[1]), (args[2], args[3]), args[4] as u32).map(|_| vec![]),
                _ => Err("commande inconnue".into()),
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

pub enum Event {
    /// Nombre total de pages, première page décrite, tailles.
    Sizes(usize, usize, Vec<(f32, f32)>),
    Page { page: usize, scale: f32, bitmap: Bitmap },
    /// Table des matières : profondeur, page, titre.
    Outline(Vec<(u32, u32, String)>),
    Highlighted(Highlight),
    Refused(Highlight, String),
    /// Résultats d'une page ; le premier nombre identifie la recherche.
    Hits(u32, usize, Vec<Hit>),
    SearchDone(u32),
    /// Un surlignage se trouve sous le clic droit.
    HighlightAt(usize, (f32, f32)),
    Deleted(usize),
    Failed(String),
    /// Le processus de rendu vient de démarrer (vrai) ou de se mettre en veille (faux).
    Awake(bool),
}

#[derive(Clone)]
pub struct Highlight {
    pub id: String,
    pub page: usize,
    pub from: (f32, f32),
    pub to: (f32, f32),
    /// 0xRRGGBB, exact dans un f32 (24 bits).
    pub color: u32,
}

impl Jobs {
    fn is_idle(&self) -> bool {
        self.wanted.is_empty()
            && self.highlights.is_empty()
            && self.deletions.is_empty()
            && self.probe.is_none()
            && self.search.is_none()
            && !self.closing
    }
}

struct Search {
    number: u32,
    needle: String,
    /// Pages restantes, en partant de la page affichée.
    pages: std::vec::IntoIter<usize>,
}

#[derive(Default)]
struct Jobs {
    highlights: Vec<Highlight>,
    /// Pages utiles maintenant ; remplacées à chaque défilement, donc jamais de retard accumulé.
    wanted: Vec<(usize, f32)>,
    probe: Option<(usize, (f32, f32))>,
    deletions: Vec<(usize, (f32, f32))>,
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
    pub fn highlight(&self, h: Highlight) {
        self.jobs.0.lock().unwrap().highlights.push(h);
        self.jobs.1.notify_one();
    }
    pub fn probe(&self, page: usize, at: (f32, f32)) {
        self.jobs.0.lock().unwrap().probe = Some((page, at));
        self.jobs.1.notify_one();
    }
    pub fn delete_highlight(&self, page: usize, at: (f32, f32)) {
        self.jobs.0.lock().unwrap().deletions.push((page, at));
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
    Highlight(Highlight),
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
    loop {
        let job = {
            let mut jobs = shared.0.lock().unwrap();
            loop {
                if !jobs.highlights.is_empty() {
                    break Job::Highlight(jobs.highlights.remove(0));
                }
                if !jobs.deletions.is_empty() {
                    let (page, at) = jobs.deletions.remove(0);
                    break Job::Delete(page, at);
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
                if !jobs.wanted.is_empty() {
                    let (p, s) = jobs.wanted.remove(0);
                    break Job::Render(p, s);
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
                if proc.is_some() {
                    let (guard, timeout) = shared.1.wait_timeout(jobs, idle).unwrap();
                    jobs = guard;
                    if timeout.timed_out() && jobs.is_idle() {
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
            Job::Search(_, n, needle) => p.call(b'F', *n, &[], needle),
            Job::Highlight(h) => {
                p.call(b'H', h.page, &[h.from.0, h.from.1, h.to.0, h.to.1, h.color as f32], &h.id)
            }
        };
        let event = match reply {
            Err(e) => {
                if let Some(mut dead) = proc.take() {
                    let _ = dead.child.kill();
                    let _ = dead.child.wait();
                }
                Event::Failed(format!("processus de rendu interrompu ({e})"))
            }
            Ok(Err((status, e))) => match job {
                Job::Highlight(h) if status == 2 => Event::Refused(h, e),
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
                Job::Highlight(h) => Event::Highlighted(h),
                Job::Delete(page, _) => Event::Deleted(page),
                Job::Probe(page, at) if data == [1] => Event::HighlightAt(page, at),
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

//! Session et surlignages en attente, dans SQLite.
//! Un fil dédié écrit : attendre le disque ne bloque jamais la fenêtre.
use crate::colors::Colors;
use crate::engine::{Res, data_dir};
use crate::worker::Highlight;
use rusqlite::{Connection, params};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabState {
    pub path: String,
    pub page: usize,
    /// Position dans la page, en hauteurs de page.
    pub offset: f64,
    /// 0 : ajuster à la largeur.
    pub zoom: f64,
}

#[derive(Clone)]
pub struct Workspace {
    pub id: i64,
    pub name: String,
    pub active: Option<i64>,
}

#[derive(Clone)]
pub struct Group {
    pub id: i64,
    pub workspace: i64,
    pub name: String,
    pub color: usize,
    pub collapsed: bool,
}

#[derive(Clone)]
pub struct TabRow {
    pub id: i64,
    pub workspace: i64,
    pub group: Option<i64>,
    /// Onglet affiché à côté de celui-ci (vue split).
    pub pair: Option<i64>,
    pub state: TabState,
}

#[derive(Clone, Default)]
pub struct Session {
    pub workspaces: Vec<Workspace>,
    pub groups: Vec<Group>,
    pub tabs: Vec<TabRow>,
    pub current: i64,
    /// Barre latérale fixée, au lieu de s'ouvrir au survol.
    pub pinned: bool,
    pub colors: Colors,
}

enum Msg {
    Save(Session),
    Add(String, Highlight),
    Remove(String),
}

pub struct Store {
    tx: Option<Sender<Msg>>,
    thread: Option<JoinHandle<()>>,
}

impl Store {
    pub fn open() -> Res<(Self, Session, Vec<(String, Highlight)>)> {
        let mut db = Connection::open(data_dir()?.join("session.db"))?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // FULL : une transaction validée survit aussi à une coupure de courant.
        db.pragma_update(None, "synchronous", "FULL")?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > 2 {
            return Err("session créée par une version plus récente".into());
        }
        if version == 0 {
            let t = db.transaction()?;
            t.execute_batch(
                "CREATE TABLE workspace(position INTEGER PRIMARY KEY, id INTEGER NOT NULL UNIQUE,
                     name TEXT NOT NULL, active INTEGER, current INTEGER NOT NULL);
                 CREATE TABLE tab_group(position INTEGER PRIMARY KEY, id INTEGER NOT NULL UNIQUE,
                     workspace INTEGER NOT NULL, name TEXT NOT NULL, color INTEGER NOT NULL,
                     collapsed INTEGER NOT NULL);
                 CREATE TABLE tab(position INTEGER PRIMARY KEY, id INTEGER NOT NULL UNIQUE,
                     workspace INTEGER NOT NULL, tab_group INTEGER, pair INTEGER, path TEXT NOT NULL,
                     page INTEGER NOT NULL, offset REAL NOT NULL, zoom REAL NOT NULL);
                 CREATE TABLE setting(key TEXT PRIMARY KEY, value INTEGER NOT NULL);
                 CREATE TABLE pending_highlight(seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE,
                     path TEXT NOT NULL, page INTEGER NOT NULL,
                     x0 REAL NOT NULL, y0 REAL NOT NULL, x1 REAL NOT NULL, y1 REAL NOT NULL);
                 PRAGMA user_version = 1;",
            )?;
            t.commit()?;
        }
        if version < 2 {
            // Couleur du surligneur ; les surlignages en attente gardent le jaune d'origine.
            let t = db.transaction()?;
            t.execute_batch(
                "ALTER TABLE pending_highlight ADD COLUMN color INTEGER NOT NULL DEFAULT 16767283;
                 PRAGMA user_version = 2;",
            )?;
            t.commit()?;
        }
        let session = load(&db)?;
        let pending = db
            .prepare("SELECT path, id, page, x0, y0, x1, y1, color FROM pending_highlight ORDER BY seq")?
            .query_map([], |r| {
                let f = |i| r.get::<_, f64>(i).map(|v| v as f32);
                Ok((
                    r.get(0)?,
                    Highlight {
                        id: r.get(1)?,
                        page: r.get::<_, i64>(2)? as usize,
                        from: (f(3)?, f(4)?),
                        to: (f(5)?, f(6)?),
                        color: r.get(7)?,
                    },
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let (tx, rx) = channel();
        let thread = std::thread::spawn(move || write_loop(db, rx));
        Ok((Self { tx: Some(tx), thread: Some(thread) }, session, pending))
    }

    fn send(&self, m: Msg) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(m);
        }
    }
    pub fn save(&self, s: Session) {
        self.send(Msg::Save(s));
    }
    pub fn add_highlight(&self, path: &str, h: &Highlight) {
        self.send(Msg::Add(path.into(), h.clone()));
    }
    pub fn remove_highlight(&self, id: &str) {
        self.send(Msg::Remove(id.into()));
    }
}

fn load(db: &Connection) -> rusqlite::Result<Session> {
    let mut s = Session {
        pinned: db.query_row("SELECT count(*) FROM setting WHERE key='pinned' AND value=1", [], |r| {
            r.get::<_, i64>(0).map(|n| n > 0)
        })?,
        colors: load_colors(db)?,
        ..Default::default()
    };
    let mut q = db.prepare("SELECT id, name, active, current FROM workspace ORDER BY position")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let id = r.get(0)?;
        if r.get(3)? {
            s.current = id;
        }
        s.workspaces.push(Workspace { id, name: r.get(1)?, active: r.get(2)? });
    }
    let mut q = db.prepare(
        "SELECT id, workspace, name, color, collapsed FROM tab_group ORDER BY position",
    )?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        s.groups.push(Group {
            id: r.get(0)?,
            workspace: r.get(1)?,
            name: r.get(2)?,
            color: r.get::<_, i64>(3)? as usize,
            collapsed: r.get(4)?,
        });
    }
    let mut q = db.prepare(
        "SELECT id, workspace, tab_group, pair, path, page, offset, zoom FROM tab ORDER BY position",
    )?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        s.tabs.push(TabRow {
            id: r.get(0)?,
            workspace: r.get(1)?,
            group: r.get(2)?,
            pair: r.get(3)?,
            state: TabState {
                path: r.get(4)?,
                page: r.get::<_, i64>(5)? as usize,
                offset: r.get(6)?,
                zoom: r.get(7)?,
            },
        });
    }
    Ok(s)
}

fn load_colors(db: &Connection) -> rusqlite::Result<Colors> {
    let mut c = Colors::default();
    let mut q = db.prepare("SELECT key, value FROM setting")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        // Une valeur hors limites (base modifiée à la main) est ignorée.
        let rgb = u32::try_from(r.get::<_, i64>(1)?).ok().filter(|v| *v <= 0xff_ffff);
        match (r.get::<_, String>(0)?.as_str(), rgb) {
            ("background", rgb) => c.background = rgb,
            ("accent", Some(v)) => c.accent = v,
            ("marker", Some(v)) => c.marker = v,
            _ => {}
        }
    }
    Ok(c)
}

impl Drop for Store {
    /// Attend que tout soit sur le disque.
    fn drop(&mut self) {
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn write_loop(mut db: Connection, rx: Receiver<Msg>) {
    for msg in rx {
        if let Err(e) = write(&mut db, msg) {
            eprintln!("session non enregistrée : {e}");
        }
    }
}

fn write(db: &mut Connection, msg: Msg) -> rusqlite::Result<()> {
    match msg {
        Msg::Save(s) => {
            let t = db.transaction()?;
            t.execute_batch("DELETE FROM workspace; DELETE FROM tab_group; DELETE FROM tab;")?;
            for (i, w) in s.workspaces.iter().enumerate() {
                t.execute(
                    "INSERT INTO workspace(position, id, name, active, current)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![i as i64, w.id, w.name, w.active, w.id == s.current],
                )?;
            }
            for (i, g) in s.groups.iter().enumerate() {
                t.execute(
                    "INSERT INTO tab_group(position, id, workspace, name, color, collapsed)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![i as i64, g.id, g.workspace, g.name, g.color as i64, g.collapsed],
                )?;
            }
            for (i, tab) in s.tabs.iter().enumerate() {
                let st = &tab.state;
                t.execute(
                    "INSERT INTO tab(position, id, workspace, tab_group, pair, path, page, offset,
                         zoom) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        i as i64, tab.id, tab.workspace, tab.group, tab.pair,
                        st.path, st.page as i64, st.offset, st.zoom
                    ],
                )?;
            }
            t.execute("INSERT OR REPLACE INTO setting VALUES ('pinned', ?1)", [s.pinned])?;
            let c = s.colors;
            let background = c.background.map_or(-1, i64::from);
            for (key, v) in
                [("background", background), ("accent", c.accent.into()), ("marker", c.marker.into())]
            {
                t.execute("INSERT OR REPLACE INTO setting VALUES (?1, ?2)", params![key, v])?;
            }
            t.commit()
        }
        Msg::Add(path, h) => db
            .execute(
                "INSERT INTO pending_highlight(id, path, page, x0, y0, x1, y1, color)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    h.id, path, h.page as i64,
                    h.from.0 as f64, h.from.1 as f64, h.to.0 as f64, h.to.1 as f64, h.color
                ],
            )
            .map(|_| ()),
        Msg::Remove(id) => {
            db.execute("DELETE FROM pending_highlight WHERE id = ?1", [id]).map(|_| ())
        }
    }
}

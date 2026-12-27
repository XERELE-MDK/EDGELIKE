//! Session et surlignages en attente, dans SQLite.
//! Un fil dédié écrit : attendre le disque ne bloque jamais la fenêtre.
use crate::lang::{tr, trf};
use crate::colors::Colors;
use crate::engine::{Res, adopt_old_data, data_dir};
use crate::mark::{Kind, Mark};
use crate::tools::Tools;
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
    /// Affiché à droite de l'autre.
    pub right: bool,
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
    pub tools: Tools,
    /// Part de la largeur donnée à la moitié gauche, en millièmes ; 0 : jamais réglée.
    pub split: i64,
    /// Largeur de la barre latérale ouverte ; 0 : jamais réglée.
    pub sidebar: i32,
}

enum Msg {
    Save(Session),
    Add(String, Mark),
    Remove(String),
}

pub struct Store {
    tx: Option<Sender<Msg>>,
    thread: Option<JoinHandle<()>>,
}

impl Store {
    pub fn open() -> Res<(Self, Session, Vec<(String, Mark)>)> {
        adopt_old_data()?;
        let mut db = Connection::open(data_dir()?.join("session.db"))?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // FULL : une transaction validée survit aussi à une coupure de courant.
        db.pragma_update(None, "synchronous", "FULL")?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > 4 {
            return Err(tr("this session was created by a newer version", "session créée par une version plus récente").into());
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
        if version < 3 {
            // Côté explicite : deux PDF côte à côte peuvent rester dans des groupes différents.
            let t = db.transaction()?;
            t.execute_batch(
                "ALTER TABLE tab ADD COLUMN side INTEGER NOT NULL DEFAULT 0;
                 UPDATE tab SET side = 1 WHERE EXISTS
                     (SELECT 1 FROM tab b WHERE b.id = tab.pair AND b.position < tab.position);
                 PRAGMA user_version = 3;",
            )?;
            t.commit()?;
        }
        if version < 4 {
            // Un seul journal pour tous les types d'annotation.
            let t = db.transaction()?;
            t.execute_batch(
                "CREATE TABLE pending_mark(seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE,
                     path TEXT NOT NULL, page INTEGER NOT NULL, color INTEGER NOT NULL,
                     data TEXT NOT NULL);
                 INSERT INTO pending_mark(id, path, page, color, data)
                     SELECT id, path, page, color, 'H '||x0||' '||y0||' '||x1||' '||y1
                     FROM pending_highlight ORDER BY seq;
                 DROP TABLE pending_highlight;
                 PRAGMA user_version = 4;",
            )?;
            t.commit()?;
        }
        let session = load(&db)?;
        let mut pending = vec![];
        {
            let mut q = db.prepare("SELECT path, id, page, color, data FROM pending_mark ORDER BY seq")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(1)?;
                match Kind::unpack(&r.get::<_, String>(4)?) {
                    Some(kind) => {
                        let page = r.get::<_, i64>(2)? as usize;
                        pending.push((r.get(0)?, Mark { id, page, color: r.get(3)?, kind }));
                    }
                    None => eprintln!("{}", trf!("unreadable pending annotation: {id}", "annotation en attente illisible : {id}")),
                }
            }
        }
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
    pub fn add_mark(&self, path: &str, m: &Mark) {
        self.send(Msg::Add(path.into(), m.clone()));
    }
    pub fn remove_mark(&self, id: &str) {
        self.send(Msg::Remove(id.into()));
    }
}

fn load(db: &Connection) -> rusqlite::Result<Session> {
    let mut s = Session {
        pinned: db.query_row("SELECT count(*) FROM setting WHERE key='pinned' AND value=1", [], |r| {
            r.get::<_, i64>(0).map(|n| n > 0)
        })?,
        colors: load_colors(db)?,
        tools: load_tools(db)?,
        split: db
            .query_row("SELECT value FROM setting WHERE key='split'", [], |r| r.get(0))
            .unwrap_or(0),
        sidebar: db
            .query_row("SELECT value FROM setting WHERE key='sidebar'", [], |r| r.get(0))
            .unwrap_or(0),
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
        "SELECT id, workspace, tab_group, pair, path, page, offset, zoom, side FROM tab ORDER BY position",
    )?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        s.tabs.push(TabRow {
            id: r.get(0)?,
            workspace: r.get(1)?,
            group: r.get(2)?,
            pair: r.get(3)?,
            right: r.get(8)?,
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

fn load_tools(db: &Connection) -> rusqlite::Result<Tools> {
    let mut t = Tools::default();
    for (key, value) in t.fields() {
        let saved = db.query_row("SELECT value FROM setting WHERE key=?1", [key], |r| r.get::<_, i64>(0));
        if let Some(v) = saved.ok().and_then(|v| u32::try_from(v).ok()) {
            *value = v;
        }
    }
    Ok(t.checked())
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
            ("reader", rgb) => c.reader = rgb,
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
            eprintln!("{}", trf!("session not saved: {e}", "session non enregistrée : {e}"));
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
                         zoom, side) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        i as i64, tab.id, tab.workspace, tab.group, tab.pair,
                        st.path, st.page as i64, st.offset, st.zoom, tab.right
                    ],
                )?;
            }
            t.execute("INSERT OR REPLACE INTO setting VALUES ('pinned', ?1)", [s.pinned])?;
            t.execute("INSERT OR REPLACE INTO setting VALUES ('split', ?1)", [s.split])?;
            t.execute("INSERT OR REPLACE INTO setting VALUES ('sidebar', ?1)", [s.sidebar])?;
            let mut tools = s.tools;
            for (key, v) in tools.fields() {
                t.execute("INSERT OR REPLACE INTO setting VALUES (?1, ?2)", params![key, *v])?;
            }
            let c = s.colors;
            let background = c.background.map_or(-1, i64::from);
            let reader = c.reader.map_or(-1, i64::from);
            for (key, v) in
                [("background", background), ("reader", reader), ("accent", c.accent.into()), ("marker", c.marker.into())]
            {
                t.execute("INSERT OR REPLACE INTO setting VALUES (?1, ?2)", params![key, v])?;
            }
            t.commit()
        }
        Msg::Add(path, m) => db
            .execute(
                "INSERT INTO pending_mark(id, path, page, color, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![m.id, path, m.page as i64, m.color, m.kind.pack()],
            )
            .map(|_| ()),
        Msg::Remove(id) => {
            db.execute("DELETE FROM pending_mark WHERE id = ?1", [id]).map(|_| ())
        }
    }
}

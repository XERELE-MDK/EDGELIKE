//! Fenêtre principale : workspaces, groupes, onglets, vue split et enregistrement.
use crate::colors::{self, Colors};
use crate::session::{Group, Session, Store, TabRow, TabState, Workspace};
use crate::search::SearchBar;
use crate::sidebar::Sidebar;
use crate::toc::Toc;
use crate::view::PageView;
use crate::worker::{Event, Highlight};
use gtk4::{gdk, gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Tab {
    pub id: i64,
    pub workspace: i64,
    pub group: Option<i64>,
    /// Onglet affiché à côté (vue split) ; toujours réciproque, juste avant ou après.
    pub pair: Option<i64>,
    pub name: String,
    pub path: String,
    pub page: gtk4::ScrolledWindow,
    pub view: PageView,
}

pub enum Entry<'a> {
    Tab(&'a Tab),
    Group(&'a Group, Vec<&'a Tab>),
}

#[derive(Default)]
pub struct Model {
    pub workspaces: Vec<Workspace>,
    pub groups: Vec<Group>,
    pub tabs: Vec<Tab>,
    pub current: i64,
    next_id: i64,
}

impl Model {
    pub fn workspace(&self) -> &Workspace {
        self.workspaces.iter().find(|w| w.id == self.current).unwrap_or(&self.workspaces[0])
    }
    fn workspace_mut(&mut self, id: i64) -> &mut Workspace {
        let i = self.workspaces.iter().position(|w| w.id == id).unwrap_or(0);
        &mut self.workspaces[i]
    }
    pub fn tab(&self, id: i64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }
    /// Contenu du workspace courant, dans l'ordre affiché. Un groupe se place
    /// là où se trouve son premier onglet ; les groupes vides sont à la fin.
    pub fn layout(&self) -> Vec<Entry<'_>> {
        let mut out: Vec<Entry> = vec![];
        let mut place: HashMap<i64, usize> = HashMap::new();
        for t in self.tabs.iter().filter(|t| t.workspace == self.current) {
            match t.group.and_then(|g| self.groups.iter().find(|x| x.id == g)) {
                None => out.push(Entry::Tab(t)),
                Some(g) => {
                    let i = *place.entry(g.id).or_insert_with(|| {
                        out.push(Entry::Group(g, vec![]));
                        out.len() - 1
                    });
                    if let Entry::Group(_, tabs) = &mut out[i] {
                        tabs.push(t);
                    }
                }
            }
        }
        let empty = self.groups.iter().filter(|g| g.workspace == self.current);
        out.extend(empty.filter(|g| !place.contains_key(&g.id)).map(|g| Entry::Group(g, vec![])));
        out
    }
    pub fn visible_tabs(&self) -> Vec<&Tab> {
        self.layout()
            .into_iter()
            .flat_map(|e| match e {
                Entry::Tab(t) => vec![t],
                Entry::Group(_, tabs) => tabs,
            })
            .collect()
    }
    /// Onglets affichés : gauche, puis droite en vue split.
    pub fn shown(&self) -> [Option<i64>; 2] {
        let Some(t) = self.workspace().active.and_then(|id| self.tab(id)) else { return [None; 2] };
        let at = |id| self.tabs.iter().position(|t| t.id == id);
        match t.pair {
            Some(p) if at(p) < at(t.id) => [Some(p), Some(t.id)],
            p => [Some(t.id), p],
        }
    }
    fn first_of_pair(&self, id: i64) -> Option<i64> {
        self.tabs.iter().find(|t| t.id == id || t.pair == Some(id)).map(|t| t.id)
    }
    fn unpair(&mut self, id: i64) {
        for t in self.tabs.iter_mut().filter(|t| t.id == id || t.pair == Some(id)) {
            t.pair = None;
        }
    }
    /// Retire un onglet et le remet juste avant ou après un autre.
    fn put(&mut self, id: i64, target: Option<i64>, after: bool) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        let tab = self.tabs.remove(i);
        let at = target.and_then(|b| self.tabs.iter().position(|t| t.id == b));
        self.tabs.insert(at.map_or(self.tabs.len(), |i| i + usize::from(after)), tab);
    }
    fn new_id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }
    /// Répare les références après un déplacement ou une fermeture.
    fn repair(&mut self) {
        let groups: Vec<(i64, i64)> = self.groups.iter().map(|g| (g.id, g.workspace)).collect();
        for t in &mut self.tabs {
            if t.group.is_some_and(|g| !groups.contains(&(g, t.workspace))) {
                t.group = None;
            }
        }
        let info: HashMap<i64, (i64, Option<i64>, Option<i64>)> =
            self.tabs.iter().map(|t| (t.id, (t.workspace, t.group, t.pair))).collect();
        for t in &mut self.tabs {
            // Une paire doit être réciproque et rester dans le même groupe.
            t.pair = t.pair.filter(|p| {
                *p != t.id && info.get(p) == Some(&(t.workspace, t.group, Some(t.id)))
            });
        }
        for w in &mut self.workspaces {
            let valid = |id: &i64| info.get(id).is_some_and(|i| i.0 == w.id);
            if w.active.filter(valid).is_none() {
                w.active = self.tabs.iter().find(|t| t.workspace == w.id).map(|t| t.id);
            }
        }
    }
}

pub struct App {
    pub win: gtk4::ApplicationWindow,
    pub model: RefCell<Model>,
    pub sidebar: Sidebar,
    toc: Toc,
    pub search: SearchBar,
    page_entry: gtk4::Entry,
    page_total: gtk4::Label,
    title: gtk4::Label,
    status: gtk4::Label,
    paned: gtk4::Paned,
    panes: [gtk4::Box; 2],
    store: RefCell<Option<Store>>,
    pending: RefCell<Vec<(String, Highlight)>>,
    timer: RefCell<Option<glib::SourceId>>,
    /// Vrai pendant la restauration et la fermeture : ne rien enregistrer de partiel.
    quiet: Cell<bool>,
    redraw: Cell<bool>,
    pub colors: Cell<Colors>,
    style: gtk4::CssProvider,
    styled: RefCell<String>,
    idle: Duration,
    bench: bool,
    started: Instant,
}

impl App {
    pub fn new(gtk: &gtk4::Application, bench: bool) -> Rc<Self> {
        let idle = std::env::var("EDGELIKE_IDLE").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
        let pane = || gtk4::Box::builder().hexpand(true).vexpand(true).css_classes(["pane"]).build();
        let panes = [pane(), pane()];
        let paned = gtk4::Paned::builder()
            .start_child(&panes[0])
            .end_child(&panes[1])
            .shrink_start_child(false)
            .shrink_end_child(false)
            .vexpand(true)
            .hexpand(true)
            .build();
        let status = gtk4::Label::builder().xalign(0.0).margin_start(12).build();
        status.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        let reading = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let toc = Toc::new();
        let middle = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        middle.append(&toc.root);
        middle.append(&paned);
        let search = SearchBar::new();
        reading.append(&search.root);
        reading.append(&middle);
        reading.append(&status);

        let title = gtk4::Label::builder().ellipsize(gtk4::pango::EllipsizeMode::Middle).build();
        let split = gtk4::Button::builder()
            .icon_name("view-dual-symbolic")
            .tooltip_text("Vue split (Ctrl+D)")
            .build();
        let sidebar = Sidebar::new(&reading);
        let header = gtk4::HeaderBar::builder().title_widget(&title).build();
        header.pack_start(&sidebar.workspace_button);
        header.pack_start(&toc.button);
        let page_entry = gtk4::Entry::builder().width_chars(4).max_width_chars(4).xalign(0.5).build();
        page_entry.set_tooltip_text(Some("Aller à la page"));
        let page_total = gtk4::Label::new(None);
        let icon = |name: &str, tip: &str| {
            gtk4::Button::builder().icon_name(name).tooltip_text(tip).has_frame(false).build()
        };
        let zoom = [
            icon("zoom-out-symbolic", "Réduire (Ctrl -)"),
            icon("zoom-in-symbolic", "Agrandir (Ctrl +)"),
            icon("zoom-fit-best-symbolic", "Ajuster à la largeur (Ctrl 0)"),
        ];
        let palette = gtk4::MenuButton::builder()
            .icon_name("color-select-symbolic")
            .tooltip_text("Couleurs")
            .build();
        header.pack_end(&palette);
        header.pack_end(&split);
        zoom.iter().rev().for_each(|b| header.pack_end(b));
        header.pack_end(&page_total);
        header.pack_end(&page_entry);
        let win = gtk4::ApplicationWindow::builder()
            .application(gtk)
            .title("EDGELIKE")
            .icon_name("dev.edgelike.Lecteur")
            .css_classes(["edgelike"])
            .default_width(1200)
            .default_height(900)
            .titlebar(&header)
            .child(&sidebar.root)
            .build();

        let (mut store, mut saved, mut pending) = (None, Session::default(), vec![]);
        if !bench {
            match Store::open() {
                Ok((s, session, p)) => (store, saved, pending) = (Some(s), session, p),
                Err(e) => {
                    let msg = format!("Attention, session non enregistrée : {e}");
                    eprintln!("{msg}");
                    status.add_css_class("error");
                    status.set_text(&msg);
                }
            }
        }
        if saved.workspaces.is_empty() {
            saved.workspaces.push(Workspace { id: 1, name: "Principal".into(), active: None });
            saved.current = 1;
        }
        let ids = saved.workspaces.iter().map(|w| w.id);
        let ids = ids.chain(saved.groups.iter().map(|g| g.id)).chain(saved.tabs.iter().map(|t| t.id));
        let next_id = ids.max().unwrap_or(1);
        let app = Rc::new(App {
            win,
            model: RefCell::new(Model {
                workspaces: saved.workspaces,
                groups: saved.groups,
                tabs: vec![],
                current: saved.current,
                next_id,
            }),
            sidebar,
            toc,
            search,
            page_entry,
            page_total,
            title,
            status,
            paned,
            panes,
            store: RefCell::new(store),
            pending: RefCell::new(pending),
            timer: RefCell::default(),
            quiet: Cell::new(true),
            redraw: Cell::new(false),
            colors: Cell::new(saved.colors),
            style: colors::provider(),
            styled: RefCell::default(),
            idle: Duration::from_secs(idle),
            bench,
            started: Instant::now(),
        });
        for row in saved.tabs {
            let tab = app.make_tab(row);
            app.model.borrow_mut().tabs.push(tab);
        }
        app.model.borrow_mut().repair();
        app.sidebar.connect(&app, saved.pinned);
        app.toc.connect(&app);
        app.search.connect(&app);
        app.connect(&split);
        colors::connect_menu(&app, &palette);
        for (b, key) in zoom.iter().zip([gdk::Key::minus, gdk::Key::plus, gdk::Key::_0]) {
            let a = Rc::downgrade(&app);
            b.connect_clicked(move |_| {
                a.upgrade().inspect(|a| {
                    a.shortcut(key);
                });
            });
        }
        app.update();
        app.quiet.set(false);
        app
    }

    fn connect(self: &Rc<Self>, split: &gtk4::Button) {
        let a = Rc::downgrade(self);
        split.connect_clicked(move |_| {
            if let Some(a) = a.upgrade() {
                a.toggle_split();
            }
        });
        let a = Rc::downgrade(self);
        self.win.connect_close_request(move |_| {
            if let Some(a) = a.upgrade() {
                a.shutdown();
            }
            glib::Propagation::Proceed
        });
        let a = Rc::downgrade(self);
        self.page_entry.connect_activate(move |e| {
            let Some(t) = a.upgrade().and_then(|a| a.focused()) else { return };
            if let Ok(n) = e.text().trim().parse::<usize>() {
                t.view.go_to(n.clamp(1, t.view.page_count().max(1)) - 1);
            }
            t.view.grab_focus();
        });
        let focus = gtk4::EventControllerFocus::new();
        let (a, e) = (Rc::downgrade(self), self.page_entry.downgrade());
        focus.connect_enter(move |_| {
            // Après le clic, qui placerait sinon le curseur.
            let e = e.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                e.upgrade().inspect(|e| e.select_region(0, -1));
            });
        });
        focus.connect_leave(move |_| {
            let a = a.clone();
            glib::idle_add_local_once(move || {
                a.upgrade().inspect(|a| a.show_position());
            });
        });
        self.page_entry.add_controller(focus);
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let a = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, m| match a.upgrade() {
            Some(a) if m.contains(gdk::ModifierType::CONTROL_MASK) => {
                let back = key == gdk::Key::Tab && m.contains(gdk::ModifierType::SHIFT_MASK);
                a.shortcut(if back { gdk::Key::ISO_Left_Tab } else { key })
            }
            _ => glib::Propagation::Proceed,
        });
        self.win.add_controller(keys);

        for (i, pane) in self.panes.iter().enumerate() {
            let click = gtk4::GestureClick::new();
            click.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let a = Rc::downgrade(self);
            click.connect_pressed(move |_, _, _, _| {
                let Some(a) = a.upgrade() else { return };
                let (shown, active) = {
                    let m = a.model.borrow();
                    (m.shown()[i], m.workspace().active)
                };
                if let Some(id) = shown.filter(|_| shown != active) {
                    a.select(id);
                }
            });
            pane.add_controller(click);
        }
        // Déposer un onglet sur la zone de lecture : moitié droite = vue split.
        let drop = gtk4::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        let a = Rc::downgrade(self);
        drop.connect_drop(move |_, value, x, _| {
            let (Some(a), Some(id)) = (a.upgrade(), dragged(value)) else { return false };
            if x > a.paned.width() as f64 / 2.0 {
                a.show_beside(id);
            } else {
                a.select(id);
            }
            true
        });
        self.paned.add_controller(drop);
    }

    fn shortcut(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        let view = self.focused().map(|t| t.view);
        let zoom = |f: &dyn Fn(&PageView)| {
            view.as_ref().inspect(|v| f(v));
            self.save_in(Duration::from_millis(500));
        };
        match key {
            gdk::Key::o | gdk::Key::t => self.choose_files(None),
            gdk::Key::b => self.sidebar.toggle_pin(self),
            gdk::Key::d => self.toggle_split(),
            gdk::Key::f => {
                view.inspect(|v| self.search.open(v));
            }
            gdk::Key::g => self.search.step(true),
            gdk::Key::m => self.toc.button.set_active(!self.toc.button.is_active()),
            gdk::Key::w => {
                if let Some(t) = self.focused() {
                    self.close_tab(t.id);
                }
            }
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {
                let ids: Vec<i64> = self.model.borrow().visible_tabs().iter().map(|t| t.id).collect();
                let cur = self.focused().and_then(|t| ids.iter().position(|i| *i == t.id));
                if let Some(cur) = cur {
                    let step = if key == gdk::Key::Tab { 1 } else { ids.len() - 1 };
                    self.select(ids[(cur + step) % ids.len()]);
                }
            }
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                zoom(&|v| v.set_zoom(v.zoom() * 1.15))
            }
            gdk::Key::minus | gdk::Key::KP_Subtract => zoom(&|v| v.set_zoom(v.zoom() / 1.15)),
            gdk::Key::_0 | gdk::Key::agrave | gdk::Key::KP_0 => zoom(&|v| v.fit_width()),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    // ---------- Onglets ----------

    pub fn choose_files(self: &Rc<Self>, group: Option<i64>) {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some("PDF"));
        filter.add_mime_type("application/pdf");
        let dialog = gtk4::FileDialog::builder().title("Ouvrir des PDF").default_filter(&filter).build();
        let a = Rc::downgrade(self);
        dialog.open_multiple(Some(&self.win), gio::Cancellable::NONE, move |r| {
            let Some(a) = a.upgrade() else { return };
            match r {
                Ok(files) => files
                    .iter::<gio::File>()
                    .flatten()
                    .filter_map(|f| f.path())
                    .for_each(|p| a.open(&p, group)),
                Err(e) if e.matches(gtk4::DialogError::Dismissed) => {}
                Err(e) => a.status.set_text(&format!("Choix de fichier impossible : {e}")),
            }
        });
    }

    /// Ouvre un PDF, ou affiche son onglet s'il est déjà ouvert (même dans un autre workspace).
    pub fn open(self: &Rc<Self>, path: &Path, group: Option<i64>) {
        let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
        let Some(path) = full.to_str().map(String::from) else {
            self.status.set_text("Chemin non UTF-8 : non géré");
            return;
        };
        let known = self.model.borrow().tabs.iter().find(|t| t.path == path).map(|t| t.id);
        let id = known.unwrap_or_else(|| {
            let (id, workspace) = {
                let mut m = self.model.borrow_mut();
                (m.new_id(), m.current)
            };
            let state = TabState { path, ..Default::default() };
            let tab = self.make_tab(TabRow { id, workspace, group, pair: None, state });
            let mut m = self.model.borrow_mut();
            m.tabs.push(tab);
            if group.is_none() {
                // Comme un navigateur : juste sous l'onglet actif s'il est libre.
                let near = m.workspace().active.and_then(|a| m.tab(a));
                let near = near.filter(|t| t.group.is_none()).map(|t| t.pair.unwrap_or(t.id));
                m.put(id, near, true);
            }
            id
        });
        self.select(id);
    }

    fn make_tab(self: &Rc<Self>, row: TabRow) -> Tab {
        let path = row.state.path.clone();
        let (tx, rx) = async_channel::unbounded();
        let mine = {
            let mut all = self.pending.borrow_mut();
            let (mine, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|(p, _)| *p == path);
            *all = rest;
            mine.into_iter().map(|(_, h)| h).collect()
        };
        let page = gtk4::ScrolledWindow::builder().vexpand(true).hexpand(true).build();
        let view = PageView::new(row.state, mine, self.idle, tx, page.vadjustment(), page.hadjustment());
        view.set_marker(self.colors.get().marker);
        page.set_child(Some(&view));
        // Sinon GTK fait défiler la page tout seul quand la vue reçoit le focus.
        if let Some(v) = page.child().and_downcast::<gtk4::Viewport>() {
            v.set_scroll_to_focus(false);
        }
        let name = Path::new(&path).file_name().unwrap_or_default().to_string_lossy().into_owned();

        let a = Rc::downgrade(self);
        page.vadjustment().connect_value_changed(move |_| {
            if let Some(a) = a.upgrade() {
                a.show_position();
                a.save_in(Duration::from_millis(500));
            }
        });
        // Noté dans SQLite avant d'être appliqué au PDF : rejoué après un crash.
        let (a, p) = (Rc::downgrade(self), path.clone());
        view.on_highlight(move |h| {
            if let Some(a) = a.upgrade() {
                a.with_store(|s| s.add_highlight(&p, h));
            }
        });
        self.listen(row.id, name.clone(), &view, rx);
        Tab { id: row.id, workspace: row.workspace, group: row.group, pair: row.pair, name, path, page, view }
    }

    fn listen(
        self: &Rc<Self>,
        id: i64,
        name: String,
        view: &PageView,
        rx: async_channel::Receiver<Event>,
    ) {
        let (a, v) = (Rc::downgrade(self), view.downgrade());
        glib::spawn_future_local(async move {
            let mut first_page = true;
            while let Ok(event) = rx.recv().await {
                let Some(a) = a.upgrade() else { return };
                if let Event::Highlighted(h) | Event::Refused(h, _) = &event {
                    a.with_store(|s| s.remove_highlight(&h.id));
                }
                let Some(v) = v.upgrade() else { continue };
                let is_page = matches!(event, Event::Page { .. });
                let is_search = matches!(event, Event::Hits(..) | Event::SearchDone(_));
                let is_state = matches!(event, Event::Awake(_));
                let is_info = matches!(event, Event::Sizes(..) | Event::Outline(_));
                if let Some(msg) = v.on_event(event) {
                    let msg = format!("{name} : {msg}");
                    eprintln!("{msg}");
                    a.status.set_text(&msg);
                }
                if is_info && a.focused().is_some_and(|t| t.id == id) {
                    a.show_position();
                    a.toc.show(&v);
                }
                if is_search && a.focused().is_some_and(|t| t.id == id) {
                    a.search.show_count();
                }
                if is_state {
                    a.sidebar.mark_awake(id, v.is_awake());
                }
                if is_page && std::mem::take(&mut first_page) {
                    eprintln!("{name} : première page prête en {:?}", a.started.elapsed());
                    if a.bench {
                        run_bench(&v, v.adjustment());
                    }
                }
            }
        });
    }

    pub fn toc_ref(&self) -> &Toc {
        &self.toc
    }

    pub fn focused(&self) -> Option<Tab> {
        let m = self.model.borrow();
        m.tab(m.workspace().active?).cloned()
    }

    fn show_position(&self) {
        let Some(t) = self.focused() else {
            self.page_entry.set_text("");
            self.page_total.set_text("");
            return;
        };
        if !self.page_entry.has_focus() && self.page_entry.focus_child().is_none() {
            self.page_entry.set_text(&(t.view.position().0 + 1).to_string());
        }
        self.page_total.set_text(&format!("sur {}", t.view.page_count()));
    }

    pub fn select(self: &Rc<Self>, id: i64) {
        {
            let mut m = self.model.borrow_mut();
            let Some(ws) = m.tab(id).map(|t| t.workspace) else { return };
            m.current = ws;
            m.workspace_mut(ws).active = Some(id);
        }
        self.update();
    }

    pub fn close_tab(self: &Rc<Self>, id: i64) {
        let tab = {
            let mut m = self.model.borrow_mut();
            let Some(i) = m.tabs.iter().position(|t| t.id == id) else { return };
            // Ensuite : l'autre moitié du split, sinon le voisin dans l'ordre affiché.
            let ids: Vec<i64> = m.visible_tabs().iter().map(|t| t.id).collect();
            let next = ids.iter().position(|i| *i == id).and_then(|i| {
                ids.get(i + 1).or_else(|| i.checked_sub(1).map(|j| &ids[j])).copied()
            });
            let tab = m.tabs.remove(i);
            let w = m.workspace_mut(tab.workspace);
            if w.active == Some(id) {
                w.active = tab.pair.or(next);
            }
            m.repair();
            tab
        };
        self.update();
        tab.view.close();
    }

    /// Place un onglet dans un groupe (ou hors groupe), avant `before` ou en dernier.
    pub fn move_tab(self: &Rc<Self>, id: i64, group: Option<i64>, before: Option<i64>) {
        if before == Some(id) {
            return;
        }
        {
            let mut m = self.model.borrow_mut();
            let pair = m.tab(id).and_then(|t| t.pair);
            if before.is_some() && before == pair {
                return;
            }
            // Les deux moitiés d'un split se déplacent ensemble.
            let mut moving = vec![Some(id), pair];
            moving.sort_by_key(|x| m.tabs.iter().position(|t| Some(t.id) == *x));
            for id in moving.into_iter().flatten() {
                let last = m.tabs.iter().rfind(|t| group.is_some() && t.group == group && t.id != id);
                let (target, after) = match before {
                    // Ne pas s'intercaler entre les deux moitiés d'un autre split.
                    Some(b) => (m.first_of_pair(b), false),
                    None => (last.map(|t| t.id), true),
                };
                if let Some(t) = m.tabs.iter_mut().find(|t| t.id == id) {
                    t.group = group;
                }
                m.put(id, target, after);
            }
            m.repair();
        }
        self.update();
    }

    // ---------- Vue split ----------

    /// Met un onglet à droite de l'onglet actif.
    pub fn show_beside(self: &Rc<Self>, id: i64) {
        {
            let mut m = self.model.borrow_mut();
            let Some(active) = m.workspace().active else { return };
            let left = if active != id {
                active
            } else {
                // L'onglet actif passe à droite : son voisin prend la gauche.
                let ids: Vec<i64> = m.visible_tabs().iter().map(|t| t.id).collect();
                let Some(i) = ids.iter().position(|x| *x == id) else { return };
                match ids[..i].last().or(ids.get(i + 1)) {
                    Some(other) => *other,
                    None => return,
                }
            };
            m.unpair(left);
            m.unpair(id);
            let group = m.tab(left).and_then(|t| t.group);
            for t in &mut m.tabs {
                if t.id == left {
                    t.pair = Some(id);
                } else if t.id == id {
                    t.pair = Some(left);
                    t.group = group;
                }
            }
            m.put(id, Some(left), true);
            m.repair();
        }
        self.select(id);
    }

    /// Sépare le split actif, ou en crée un avec l'onglet suivant.
    pub fn toggle_split(self: &Rc<Self>) {
        let next = {
            let mut m = self.model.borrow_mut();
            let Some(active) = m.workspace().active else { return };
            if m.tab(active).is_some_and(|t| t.pair.is_some()) {
                m.unpair(active);
                None
            } else {
                let free = |t: &&&Tab| t.pair.is_none() && t.id != active;
                let tabs = m.visible_tabs();
                let i = tabs.iter().position(|t| t.id == active).unwrap_or(0);
                tabs[i..].iter().find(free).or(tabs[..i].iter().rev().find(free)).map(|t| t.id)
            }
        };
        match next {
            Some(id) => self.show_beside(id),
            None => self.update(),
        }
    }

    // ---------- Groupes ----------

    pub fn new_group(self: &Rc<Self>, tab: i64) {
        let id = {
            let mut m = self.model.borrow_mut();
            let (id, workspace) = (m.new_id(), m.current);
            let color = m.groups.len() % colors::GROUPS.len();
            m.groups.push(Group { id, workspace, name: "Groupe".into(), color, collapsed: false });
            let pair = m.tab(tab).and_then(|t| t.pair);
            for t in m.tabs.iter_mut().filter(|t| t.id == tab || Some(t.id) == pair) {
                t.group = Some(id);
            }
            m.repair();
            id
        };
        self.sidebar.edit_next(id);
        self.update();
    }

    pub fn change_group(self: &Rc<Self>, id: i64, f: impl FnOnce(&mut Group)) {
        if let Some(g) = self.model.borrow_mut().groups.iter_mut().find(|g| g.id == id) {
            f(g);
        }
        self.update();
    }

    /// Supprime le groupe, pas ses onglets.
    pub fn dissolve_group(self: &Rc<Self>, id: i64) {
        {
            let mut m = self.model.borrow_mut();
            m.groups.retain(|g| g.id != id);
            m.repair();
        }
        self.update();
    }

    // ---------- Workspaces ----------

    pub fn new_workspace(self: &Rc<Self>, name: &str) {
        {
            let mut m = self.model.borrow_mut();
            let id = m.new_id();
            m.workspaces.push(Workspace { id, name: name.into(), active: None });
            m.current = id;
        }
        self.update();
    }

    pub fn show_workspace(self: &Rc<Self>, id: i64) {
        self.model.borrow_mut().current = id;
        self.update();
    }

    pub fn rename_workspace(self: &Rc<Self>, name: &str) {
        {
            let mut m = self.model.borrow_mut();
            let id = m.current;
            m.workspace_mut(id).name = name.into();
        }
        self.update();
    }

    /// Seul un workspace vide peut être supprimé : aucun onglet perdu par erreur.
    pub fn delete_workspace(self: &Rc<Self>) {
        {
            let mut m = self.model.borrow_mut();
            let id = m.current;
            if m.workspaces.len() < 2 || m.tabs.iter().any(|t| t.workspace == id) {
                return;
            }
            m.workspaces.retain(|w| w.id != id);
            m.groups.retain(|g| g.workspace != id);
            m.current = m.workspaces[0].id;
        }
        self.update();
    }

    pub fn send_to_workspace(self: &Rc<Self>, tab: i64, workspace: i64) {
        {
            let mut m = self.model.borrow_mut();
            let pair = m.tab(tab).and_then(|t| t.pair);
            for t in m.tabs.iter_mut().filter(|t| t.id == tab || Some(t.id) == pair) {
                t.workspace = workspace;
                t.group = None;
            }
            m.repair();
        }
        self.update();
    }

    // ---------- Affichage et enregistrement ----------

    /// Met la fenêtre en accord avec le modèle, puis enregistre.
    pub fn update(self: &Rc<Self>) {
        let (want, title, right) = {
            let m = self.model.borrow();
            let shown = m.shown();
            let page = |id: Option<i64>| id.and_then(|id| m.tab(id)).map(|t| t.page.clone());
            let active = m.workspace().active;
            (shown.map(page), self.focused().map(|t| t.name), active.is_some() && shown[1] == active)
        };
        for (pane, page) in self.panes.iter().zip(&want) {
            let child = pane.first_child();
            if let Some(c) = child.filter(|c| Some(c) != page.as_ref().map(|p| p.upcast_ref())) {
                pane.remove(&c);
            }
        }
        let was_split = self.panes[1].is_visible();
        for (pane, page) in self.panes.iter().zip(&want) {
            if let Some(p) = page.as_ref().filter(|p| p.parent().is_none()) {
                pane.append(p);
            }
        }
        if want[0].is_none() {
            self.panes[0].append(
                &gtk4::Label::builder().label("Ctrl+O pour ouvrir un PDF").hexpand(true).build(),
            );
        }
        let split = want[1].is_some();
        self.panes[1].set_visible(split);
        if split && !was_split {
            let width = self.paned.width();
            self.paned.set_position(if width > 0 { width / 2 } else { self.win.default_width() / 2 });
        }
        for (i, pane) in self.panes.iter().enumerate() {
            if split && right == (i == 1) {
                pane.add_css_class("focused");
            } else {
                pane.remove_css_class("focused");
            }
        }
        self.title.set_text(title.as_deref().unwrap_or("EDGELIKE"));
        self.win.set_title(Some(title.as_deref().unwrap_or("EDGELIKE")));

        self.show_position();
        let view = self.focused().map(|t| t.view);
        self.search.follow(view.as_ref());
        self.toc.show_for(view);

        self.restyle();
        // La barre est reconstruite après l'événement en cours, une seule fois.
        if !self.redraw.replace(true) {
            let a = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(a) = a.upgrade() {
                    a.redraw.set(false);
                    a.sidebar.refresh(&a);
                }
            });
        }
        self.save_in(Duration::ZERO);
    }

    fn restyle(&self) {
        let m = self.model.borrow();
        let css = colors::css(&self.colors.get(), m.groups.iter().map(|g| g.color));
        // Recharger un style oblige GTK à tout recalculer : seulement s'il a changé.
        if *self.styled.borrow() != css {
            self.style.load_from_string(&css);
            self.styled.replace(css);
        }
    }

    pub fn set_colors(self: &Rc<Self>, c: Colors) {
        self.colors.set(c);
        self.model.borrow().tabs.iter().for_each(|t| t.view.set_marker(c.marker));
        self.restyle();
        self.save_in(Duration::ZERO);
    }

    fn with_store(&self, f: impl FnOnce(&Store)) {
        if let Some(s) = self.store.borrow().as_ref() {
            f(s);
        }
    }

    /// Un délai nul remplace l'attente en cours ; sinon elle continue, pour
    /// qu'un défilement sans fin soit quand même enregistré régulièrement.
    pub fn save_in(self: &Rc<Self>, delay: Duration) {
        if self.quiet.get() || (self.timer.borrow().is_some() && !delay.is_zero()) {
            return;
        }
        if let Some(t) = self.timer.take() {
            t.remove();
        }
        let a = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(delay, move || {
            if let Some(a) = a.upgrade() {
                a.timer.take();
                a.save_now();
            }
        });
        self.timer.replace(Some(id));
    }

    fn save_now(&self) {
        let session = {
            let m = self.model.borrow();
            Session {
                workspaces: m.workspaces.clone(),
                groups: m.groups.clone(),
                tabs: m
                    .tabs
                    .iter()
                    .map(|t| TabRow {
                        id: t.id,
                        workspace: t.workspace,
                        group: t.group,
                        pair: t.pair,
                        state: t.view.state(),
                    })
                    .collect(),
                current: m.current,
                pinned: self.sidebar.pinned(),
                colors: self.colors.get(),
            }
        };
        self.with_store(|s| s.save(session));
    }

    fn shutdown(&self) {
        if self.quiet.replace(true) {
            return;
        }
        if let Some(t) = self.timer.take() {
            t.remove();
        }
        self.save_now();
        let tabs = self.model.borrow().tabs.clone();
        tabs.iter().for_each(|t| t.view.close());
        self.store.take();
    }
}

/// Identifiant d'onglet transporté par un glisser-déposer.
pub fn dragged(value: &glib::Value) -> Option<i64> {
    value.get::<String>().ok()?.strip_prefix("edgelike-tab:")?.parse().ok()
}

/// Défile 10 s à 1500 px/s et compte les images en retard et les pages encore blanches.
fn run_bench(view: &PageView, adj: gtk4::Adjustment) {
    let start = Instant::now();
    let state = RefCell::new((start, Vec::<f64>::new(), 0usize));
    view.add_tick_callback(move |v, _| {
        let now = Instant::now();
        let (last, gaps, blank) = &mut *state.borrow_mut();
        gaps.push((now - *last).as_secs_f64() * 1000.0);
        *last = now;
        *blank += usize::from(!v.visible_ready());
        adj.set_value((now - start).as_secs_f64() * 1500.0);
        if start.elapsed() < Duration::from_secs(10) {
            return glib::ControlFlow::Continue;
        }
        gaps.sort_by(f64::total_cmp);
        let n = gaps.len();
        eprintln!(
            "bench : {n} images, médiane {:.1} ms, p99 {:.1} ms, max {:.1} ms, page en attente sur {blank} images",
            gaps[n / 2], gaps[n * 99 / 100], gaps[n - 1]
        );
        glib::ControlFlow::Break
    });
}

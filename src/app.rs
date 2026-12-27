//! Fenêtre principale : workspaces, groupes, onglets, vue split et enregistrement.
use crate::lang::{tr, trf};
use crate::address::Address;
use crate::colors::{self, Colors};
use crate::session::{Group, Session, Store, TabRow, TabState, Workspace};
use crate::search::SearchBar;
use crate::sidebar::Sidebar;
use crate::split::{PaneBar, choose_tab};
use crate::toc::Toc;
use crate::view::PageView;
use crate::mark::Mark;
use crate::tools::{Tool, ToolBar, Tools};
use crate::worker::Event;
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
    /// Onglet affiché à côté (vue split) ; toujours réciproque.
    pub pair: Option<i64>,
    /// Affiché à droite de l'autre.
    pub right: bool,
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
        if t.right { [t.pair, Some(t.id)] } else { [Some(t.id), t.pair] }
    }
    /// L'autre moitié du split, si elle est dans le même groupe : elles partagent alors
    /// une ligne dans la barre et se déplacent ensemble.
    pub fn joined(&self, id: i64) -> Option<i64> {
        let t = self.tab(id)?;
        t.pair.filter(|p| self.tab(*p).is_some_and(|p| p.group == t.group))
    }
    fn first_of_pair(&self, id: i64) -> Option<i64> {
        let other = self.joined(id);
        self.tabs.iter().find(|t| t.id == id || Some(t.id) == other).map(|t| t.id)
    }
    fn unpair(&mut self, id: i64) {
        for t in self.tabs.iter_mut().filter(|t| t.id == id || t.pair == Some(id)) {
            t.pair = None;
            t.right = false;
        }
    }
    /// Met deux onglets côte à côte, chacun restant dans son groupe.
    fn pair_up(&mut self, left: i64, right: i64) {
        self.unpair(left);
        self.unpair(right);
        for t in &mut self.tabs {
            if t.id == left {
                (t.pair, t.right) = (Some(right), false);
            } else if t.id == right {
                (t.pair, t.right) = (Some(left), true);
            }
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
        let info: HashMap<i64, (i64, Option<i64>, bool)> =
            self.tabs.iter().map(|t| (t.id, (t.workspace, t.pair, t.right))).collect();
        for t in &mut self.tabs {
            // Une paire doit être réciproque, dans le même workspace, un de chaque côté.
            t.pair = t.pair.filter(|p| {
                *p != t.id && info.get(p) == Some(&(t.workspace, Some(t.id), !t.right))
            });
            t.right &= t.pair.is_some();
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
    pub tools: ToolBar,
    pub tool: Cell<Tool>,
    pub tool_settings: Cell<Tools>,
    address: Address,
    status: gtk4::Label,
    paned: gtk4::Paned,
    panes: [gtk4::Box; 2],
    /// Emplacement du PDF dans chaque moitié, sous sa barre.
    slots: [gtk4::Box; 2],
    bars: [PaneBar; 2],
    split_button: gtk4::Button,
    /// Part de la moitié gauche, en millièmes.
    ratio: Cell<i64>,
    /// La séparation est placée : ses déplacements viennent de l'utilisateur.
    placed: Cell<bool>,
    drop_hint: gtk4::Box,
    store: RefCell<Option<Store>>,
    pending: RefCell<Vec<(String, Mark)>>,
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
        let idle = std::env::var("LEAFSTACK_IDLE").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
        let bars = [PaneBar::new(), PaneBar::new()];
        let slots = [(); 2].map(|_| {
            gtk4::Box::builder().hexpand(true).vexpand(true).css_classes(["reader"]).build()
        });
        let panes = [0, 1].map(|i| {
            let pane = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .css_classes(["pane"])
                .build();
            pane.append(&bars[i].root);
            pane.append(&slots[i]);
            pane
        });
        let paned = gtk4::Paned::builder()
            .start_child(&panes[0])
            .end_child(&panes[1])
            .shrink_start_child(false)
            .shrink_end_child(false)
            .wide_handle(true)
            .vexpand(true)
            .hexpand(true)
            .build();
        // Message bref posé sur la page, qui s'efface : pas de ligne perdue en bas.
        let status = gtk4::Label::builder()
            .css_classes(["message"])
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Start)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .can_target(false)
            .visible(false)
            .build();
        let turn = Rc::new(Cell::new(0u32));
        status.connect_label_notify(move |s| {
            s.set_visible(!s.text().is_empty());
            turn.set(turn.get().wrapping_add(1));
            let (mine, turn, s) = (turn.get(), turn.clone(), s.downgrade());
            glib::timeout_add_local_once(Duration::from_secs(4), move || {
                // Vidé et pas seulement caché : le même message pourra réapparaître.
                if let Some(s) = s.upgrade().filter(|s| turn.get() == mine && !s.has_css_class("error")) {
                    s.set_text("");
                }
            });
        });
        let reading = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let toc = Toc::new();
        let middle = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        middle.append(&toc.root);
        // Montre où le PDF déposé va s'afficher.
        let drop_hint = gtk4::Box::builder()
            .css_classes(["drop-hint"])
            .can_target(false)
            .visible(false)
            .build();
        let reader = gtk4::Overlay::builder().child(&paned).build();
        reader.add_overlay(&drop_hint);
        reader.add_overlay(&status);
        let tools = ToolBar::new();
        reader.add_overlay(&tools.options);
        middle.append(&reader);
        let search = SearchBar::new();
        reading.append(&search.root);
        reading.append(&middle);

        let address = Address::new();
        let split = gtk4::Button::builder()
            .icon_name("leafstack-split-symbolic")
            .tooltip_text(tr("Split view (Ctrl+D)", "Vue split (Ctrl+D)"))
            .build();
        let sidebar = Sidebar::new(&reading);
        let header = gtk4::HeaderBar::builder().title_widget(&address.root).build();
        // Fenêtres gérées au clavier : les boutons réduire, agrandir et fermer sont inutiles.
        if ["HYPRLAND_INSTANCE_SIGNATURE", "SWAYSOCK", "NIRI_SOCKET"]
            .iter()
            .any(|v| std::env::var_os(v).is_some())
        {
            header.set_decoration_layout(Some("icon:"));
        }
        header.pack_start(&sidebar.workspace_button);
        header.pack_start(&toc.button);
        let page_entry = gtk4::Entry::builder().width_chars(4).max_width_chars(4).xalign(0.5).build();
        page_entry.set_tooltip_text(Some(tr("Go to page", "Aller à la page")));
        let page_total = gtk4::Label::new(None);
        let icon = |name: &str, tip: &str| {
            gtk4::Button::builder().icon_name(name).tooltip_text(tip).has_frame(false).build()
        };
        let zoom = [
            icon("leafstack-minus-symbolic", tr("Zoom out (Ctrl -)", "Réduire (Ctrl -)")),
            icon("leafstack-plus-symbolic", tr("Zoom in (Ctrl +)", "Agrandir (Ctrl +)")),
            icon("leafstack-fit-symbolic", tr("Fit width (Ctrl 0)", "Ajuster à la largeur (Ctrl 0)")),
        ];
        let palette = gtk4::MenuButton::builder()
            .icon_name("leafstack-colors-symbolic")
            .tooltip_text(tr("Colours", "Couleurs"))
            .build();
        header.pack_end(&palette);
        tools.buttons.iter().rev().for_each(|(_, b)| header.pack_end(b));
        header.pack_end(&split);
        zoom.iter().rev().for_each(|b| header.pack_end(b));
        header.pack_end(&page_total);
        header.pack_end(&page_entry);
        let win = gtk4::ApplicationWindow::builder()
            .application(gtk)
            .title("Leafstack")
            .icon_name("dev.leafstack.Leafstack")
            .css_classes(["leafstack"])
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
                    let msg = trf!("Warning, session not saved: {e}", "Attention, session non enregistrée : {e}");
                    eprintln!("{msg}");
                    status.add_css_class("error");
                    status.set_text(&msg);
                }
            }
        }
        if saved.workspaces.is_empty() {
            saved.workspaces.push(Workspace { id: 1, name: tr("Main", "Principal").into(), active: None });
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
            tools,
            tool: Cell::default(),
            tool_settings: Cell::new(saved.tools),
            address,
            status,
            paned,
            panes,
            slots,
            bars,
            split_button: split.clone(),
            ratio: Cell::new(if (100..=900).contains(&saved.split) { saved.split } else { 500 }),
            placed: Cell::new(false),
            drop_hint,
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
        app.sidebar.connect(&app, saved.pinned, saved.sidebar);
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
        self.tools.connect(self);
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
            Some(a) if key == gdk::Key::F11 => {
                a.win.set_fullscreened(!a.win.is_fullscreen());
                glib::Propagation::Stop
            }
            Some(a) if key == gdk::Key::Escape && a.tool.get() != Tool::Select && !a.typing() => {
                a.set_tool(Tool::Select);
                glib::Propagation::Stop
            }
            Some(a) if key == gdk::Key::Escape && a.win.is_fullscreen() && !a.typing() => {
                a.win.unfullscreen();
                glib::Propagation::Stop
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
            self.bars[i].connect(self, i == 1);
        }
        let a = Rc::downgrade(self);
        self.paned.connect_position_notify(move |p| {
            let Some(a) = a.upgrade().filter(|a| a.placed.get() && p.width() > 0) else { return };
            a.ratio.set((p.position() as i64 * 1000 / p.width() as i64).clamp(100, 900));
            a.save_in(Duration::from_millis(500));
        });
        // Double-clic sur la séparation : deux moitiés égales. Événements bruts, car le
        // déplacement de la séparation interrompt les gestes de clic.
        let raw = gtk4::EventControllerLegacy::new();
        raw.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let (a, last) = (Rc::downgrade(self), Cell::new(0u32));
        raw.connect_event(move |_, e| {
            if e.event_type() == gdk::EventType::ButtonRelease {
                if let Some(a) = a.upgrade().filter(|a| a.on_divider(e)) {
                    if e.time().wrapping_sub(last.replace(e.time())) < 450 {
                        let p = a.paned.clone();
                        glib::idle_add_local_once(move || p.set_position(p.width() / 2));
                    }
                }
            }
            glib::Propagation::Proceed
        });
        self.win.add_controller(raw);
        // Déposer un onglet sur la zone de lecture : à gauche ou à droite, ou seul au milieu.
        let drop = gtk4::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        let a = Rc::downgrade(self);
        drop.connect_motion(move |_, x, _| {
            if let Some(a) = a.upgrade() {
                a.show_drop(Some(x));
            }
            gdk::DragAction::MOVE
        });
        let a = Rc::downgrade(self);
        drop.connect_leave(move |_| {
            a.upgrade().inspect(|a| a.show_drop(None));
        });
        let a = Rc::downgrade(self);
        drop.connect_drop(move |_, value, x, _| {
            let Some(a) = a.upgrade() else { return false };
            a.show_drop(None);
            let Some(id) = dragged(value) else { return false };
            match a.drop_side(x) {
                Some(right) => a.place(id, right),
                None => a.select(id),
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
        // Dans un champ de saisie, ces raccourcis concernent le texte tapé.
        if self.writing() {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::c | gdk::Key::z if self.typing() => return glib::Propagation::Proceed,
            gdk::Key::c => {
                if view.as_ref().is_some_and(|v| v.copy()) {
                    self.status.set_text(tr("Text copied", "Texte copié"));
                }
            }
            gdk::Key::z => {
                view.inspect(|v| v.undo());
            }
            gdk::Key::h => self.flip_tool(Tool::Marker),
            gdk::Key::j => self.flip_tool(Tool::Pen),
            gdk::Key::k => self.flip_tool(Tool::Eraser),
            gdk::Key::l => self.flip_tool(Tool::Text),
            gdk::Key::p => self.print(),
            gdk::Key::o | gdk::Key::t => self.choose_files(None),
            gdk::Key::b => self.sidebar.toggle_pin(self),
            gdk::Key::d => self.toggle_split(),
            gdk::Key::e => self.other_side(),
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

    /// Le clavier est dans un champ de saisie.
    fn typing(&self) -> bool {
        let focus = gtk4::prelude::GtkWindowExt::focus(&self.win);
        focus.is_some_and(|w| w.is::<gtk4::Text>()) || self.writing()
    }

    /// Le clavier est dans l'éditeur de texte d'une annotation.
    fn writing(&self) -> bool {
        gtk4::prelude::GtkWindowExt::focus(&self.win).is_some_and(|w| w.is::<gtk4::TextView>())
    }

    pub fn set_tool(self: &Rc<Self>, tool: Tool) {
        self.tool.set(tool);
        self.model.borrow().tabs.iter().for_each(|t| t.view.set_tool(tool));
        self.tools.show(self, tool);
    }

    fn flip_tool(self: &Rc<Self>, tool: Tool) {
        self.set_tool(if self.tool.get() == tool { Tool::Select } else { tool });
    }

    pub fn set_tool_settings(self: &Rc<Self>, t: Tools) {
        self.tool_settings.set(t);
        self.model.borrow().tabs.iter().for_each(|tab| tab.view.set_tools(t));
        self.save_in(Duration::from_millis(500));
    }

    fn print(&self) {
        let Some(t) = self.focused() else { return };
        let status = self.status.clone();
        let file = gio::File::for_path(&t.path);
        gtk4::PrintDialog::builder().title(&t.name).build().print_file(
            Some(&self.win),
            None,
            &file,
            gio::Cancellable::NONE,
            move |r| match r {
                Ok(()) => status.set_text(tr("Sent to the printer", "Envoyé à l'imprimante")),
                Err(e) if e.matches(gtk4::DialogError::Dismissed) => {}
                Err(e) => status.set_text(&trf!("Printing failed: {e}", "Impression impossible : {e}")),
            },
        );
    }

    // ---------- Onglets ----------

    pub fn choose_files(self: &Rc<Self>, group: Option<i64>) {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some("PDF"));
        filter.add_mime_type("application/pdf");
        let dialog = gtk4::FileDialog::builder().title(tr("Open PDFs", "Ouvrir des PDF")).default_filter(&filter).build();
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
                Err(e) => a.status.set_text(&trf!("File selection failed: {e}", "Choix de fichier impossible : {e}")),
            }
        });
    }

    /// Ouvre un PDF, ou affiche son onglet s'il est déjà ouvert (même dans un autre workspace).
    pub fn open(self: &Rc<Self>, path: &Path, group: Option<i64>) {
        let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
        let Some(path) = full.to_str().map(String::from) else {
            self.status.set_text(tr("Path is not UTF-8: not supported", "Chemin non UTF-8 : non géré"));
            return;
        };
        let known = self.model.borrow().tabs.iter().find(|t| t.path == path).map(|t| t.id);
        let id = known.unwrap_or_else(|| {
            let (id, workspace) = {
                let mut m = self.model.borrow_mut();
                (m.new_id(), m.current)
            };
            let state = TabState { path, ..Default::default() };
            let tab = self.make_tab(TabRow { id, workspace, group, pair: None, right: false, state });
            let mut m = self.model.borrow_mut();
            m.tabs.push(tab);
            if group.is_none() {
                // Comme un navigateur : juste sous l'onglet actif s'il est libre.
                let near = m.workspace().active.and_then(|a| m.tab(a));
                let near = near.filter(|t| t.group.is_none()).map(|t| m.joined(t.id).unwrap_or(t.id));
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
        view.set_tool(self.tool.get());
        view.set_tools(self.tool_settings.get());
        let (a, v) = (Rc::downgrade(self), view.downgrade());
        view.on_find(move |text| {
            if let (Some(a), Some(v)) = (a.upgrade(), v.upgrade()) {
                a.search.find(&v, text);
            }
        });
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
        view.on_mark(move |m| {
            if let Some(a) = a.upgrade() {
                a.with_store(|s| s.add_mark(&p, m));
            }
        });
        self.listen(row.id, name.clone(), &view, rx);
        Tab { id: row.id, workspace: row.workspace, group: row.group, pair: row.pair, right: row.right, name, path, page, view }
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
                if let Event::Added(marks) | Event::Refused(marks, _) = &event {
                    a.with_store(|s| marks.iter().for_each(|m| s.remove_mark(&m.id)));
                }
                let Some(v) = v.upgrade() else { continue };
                let is_page = matches!(event, Event::Page { .. });
                let is_search = matches!(event, Event::Hits(..) | Event::SearchDone(_));
                let is_state = matches!(event, Event::Awake(_));
                let is_info = matches!(event, Event::Sizes(..) | Event::Outline(_));
                if let Some(msg) = v.on_event(event) {
                    let msg = trf!("{name}: {msg}", "{name} : {msg}");
                    eprintln!("{msg}");
                    // Le nombre de pages est déjà dans la barre de titre.
                    if !is_info {
                        a.status.set_text(&msg);
                    }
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
                    eprintln!("{}", trf!("{name}: first page ready in {:?}", "{name} : première page prête en {:?}", a.started.elapsed()));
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
        if self.panes[1].is_visible() {
            if let Ok(m) = self.model.try_borrow() {
                for (bar, id) in self.bars.iter().zip(m.shown()) {
                    id.and_then(|id| m.tab(id)).inspect(|t| bar.show_page(t));
                }
            }
        }
        let Some(t) = self.focused() else {
            self.page_entry.set_text("");
            self.page_total.set_text("");
            return;
        };
        if !self.page_entry.has_focus() && self.page_entry.focus_child().is_none() {
            self.page_entry.set_text(&(t.view.position().0 + 1).to_string());
        }
        self.page_total.set_text(&trf!("of {}", "sur {}", t.view.page_count()));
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
            let pair = m.joined(id);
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

    /// Met un onglet à côté de l'onglet actif.
    pub fn show_beside(self: &Rc<Self>, id: i64) {
        let right = {
            let m = self.model.borrow();
            m.shown()[1].is_none() || m.shown()[0] == m.workspace().active
        };
        self.place(id, right);
    }

    /// Affiche un onglet dans une moitié ; l'autre garde son PDF.
    pub fn place(self: &Rc<Self>, id: i64, right: bool) {
        {
            let mut m = self.model.borrow_mut();
            let shown = m.shown();
            let split = shown[1].is_some();
            let mut keep = if split { shown[usize::from(!right)] } else { shown[0] };
            if keep == Some(id) {
                // Déjà affiché de l'autre côté : on échange. Seul à l'écran : avec son voisin.
                keep = if split {
                    shown[usize::from(right)]
                } else {
                    let ids: Vec<i64> = m.visible_tabs().iter().map(|t| t.id).collect();
                    let i = ids.iter().position(|x| *x == id).unwrap_or(0);
                    ids[..i].last().or(ids.get(i + 1)).copied()
                };
            }
            let Some(keep) = keep else { return };
            if keep != id {
                let (l, r) = if right { (keep, id) } else { (id, keep) };
                m.pair_up(l, r);
                m.repair();
            }
        }
        self.select(id);
        // Après la mise en page : un zoom choisi en pleine largeur déborderait.
        let a = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(120), move || {
            let Some(a) = a.upgrade() else { return };
            let views: Vec<PageView> = {
                let m = a.model.borrow();
                m.shown().into_iter().flatten().filter_map(|id| m.tab(id)).map(|t| t.view.clone()).collect()
            };
            views.iter().for_each(|v| v.fit_if_wide());
        });
    }

    /// Quitte la vue split, ou demande quel PDF mettre à droite.
    pub fn toggle_split(self: &Rc<Self>) {
        let shown = self.model.borrow().shown();
        if shown[1].is_some() {
            let right = shown[1] == self.model.borrow().workspace().active;
            self.leave_split(right);
        } else if shown[0].is_some() {
            choose_tab(self, &self.split_button, true);
        }
    }

    /// Ne garde à l'écran que cette moitié ; l'autre PDF reste ouvert dans la barre.
    pub fn leave_split(self: &Rc<Self>, right: bool) {
        let Some(id) = self.model.borrow().shown()[usize::from(right)] else { return };
        self.model.borrow_mut().unpair(id);
        self.select(id);
    }

    pub fn swap_split(self: &Rc<Self>) {
        {
            let mut m = self.model.borrow_mut();
            if let [Some(l), Some(r)] = m.shown() {
                m.pair_up(r, l);
            }
        }
        self.update();
    }

    /// Passe à l'autre moitié du split.
    fn other_side(self: &Rc<Self>) {
        let other = self.focused().and_then(|t| t.pair);
        if let Some(id) = other {
            self.select(id);
            self.focused().inspect(|t| {
                t.view.grab_focus();
            });
        }
    }

    fn on_divider(&self, e: &gdk::Event) -> bool {
        let origin = self.paned.compute_point(&self.win, &gtk4::graphene::Point::new(0.0, 0.0));
        let (Some((x, y)), Some(o)) = (e.position(), origin) else { return false };
        let (dx, dy) = self.win.surface_transform();
        let (x, y) = (x - dx - o.x() as f64, y - dy - o.y() as f64);
        self.panes[1].is_visible()
            && (0.0..self.paned.height() as f64).contains(&y)
            && (-1.0..10.0).contains(&(x - self.paned.position() as f64))
    }

    /// Moitié visée par un dépôt ; `None` : au milieu, le PDF s'ouvre seul.
    fn drop_side(&self, x: f64) -> Option<bool> {
        let w = self.paned.width() as f64;
        if self.panes[1].is_visible() {
            return Some(x > self.paned.position() as f64);
        }
        if x < w * 0.35 { Some(false) } else { (x > w * 0.65).then_some(true) }
    }

    fn show_drop(&self, x: Option<f64>) {
        self.drop_hint.set_visible(x.is_some());
        let Some(x) = x else { return };
        let w = self.paned.width();
        let split = self.panes[1].is_visible();
        let left = if split { self.paned.position() } else { w / 2 };
        let (align, width) = match self.drop_side(x) {
            Some(false) => (gtk4::Align::Start, left),
            Some(true) => (gtk4::Align::End, w - left),
            None => (gtk4::Align::Fill, -1),
        };
        self.drop_hint.set_halign(align);
        self.drop_hint.set_width_request(width);
    }

    /// Place la séparation une fois la largeur connue (pas encore au démarrage).
    fn place_divider(self: &Rc<Self>) {
        self.placed.set(false);
        let a = Rc::downgrade(self);
        self.paned.add_tick_callback(move |p, _| {
            let Some(a) = a.upgrade() else { return glib::ControlFlow::Break };
            if p.width() == 0 || a.panes[1].width() == 0 {
                return glib::ControlFlow::Continue;
            }
            if !a.placed.get() && a.panes[1].is_visible() {
                p.set_position((p.width() as i64 * a.ratio.get() / 1000) as i32);
                a.placed.set(true);
            }
            glib::ControlFlow::Break
        });
    }

    // ---------- Groupes ----------

    pub fn new_group(self: &Rc<Self>, tab: i64) {
        let id = {
            let mut m = self.model.borrow_mut();
            let (id, workspace) = (m.new_id(), m.current);
            let color = m.groups.len() % colors::GROUPS.len();
            m.groups.push(Group { id, workspace, name: tr("Group", "Groupe").into(), color, collapsed: false });
            let pair = m.joined(tab);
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
            let pair = m.joined(tab);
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
        for (slot, page) in self.slots.iter().zip(&want) {
            let child = slot.first_child();
            if let Some(c) = child.filter(|c| Some(c) != page.as_ref().map(|p| p.upcast_ref())) {
                slot.remove(&c);
            }
        }
        let was_split = self.panes[1].is_visible();
        for (slot, page) in self.slots.iter().zip(&want) {
            if let Some(p) = page.as_ref().filter(|p| p.parent().is_none()) {
                slot.append(p);
            }
        }
        if want[0].is_none() {
            self.slots[0].append(
                &gtk4::Label::builder().label(tr("Press Ctrl+O to open a PDF", "Ctrl+O pour ouvrir un PDF")).hexpand(true).build(),
            );
        }
        let split = want[1].is_some();
        self.panes[1].set_visible(split);
        if !split {
            self.placed.set(false);
        } else if !was_split || !self.placed.get() {
            self.place_divider();
        }
        {
            let m = self.model.borrow();
            for (bar, id) in self.bars.iter().zip(m.shown()) {
                bar.show(id.filter(|_| split).and_then(|id| m.tab(id)));
            }
        }
        for (i, pane) in self.panes.iter().enumerate() {
            if split && right == (i == 1) {
                pane.add_css_class("focused");
            } else {
                pane.remove_css_class("focused");
            }
        }
        self.address.show(self.focused().map(|t| t.path).as_deref());
        self.win.set_title(Some(title.as_deref().unwrap_or("Leafstack")));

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
                        right: t.right,
                        state: t.view.state(),
                    })
                    .collect(),
                current: m.current,
                pinned: self.sidebar.pinned(),
                colors: self.colors.get(),
                tools: self.tool_settings.get(),
                split: self.ratio.get(),
                sidebar: self.sidebar.size(),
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
    value.get::<String>().ok()?.strip_prefix("leafstack-tab:")?.parse().ok()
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
        eprintln!("{}", trf!("bench: {n} frames, median {:.1} ms, p99 {:.1} ms, max {:.1} ms, page missing on {blank} frames", "bench : {n} images, médiane {:.1} ms, p99 {:.1} ms, max {:.1} ms, page en attente sur {blank} images",
            gaps[n / 2], gaps[n * 99 / 100], gaps[n - 1]
        ));
        glib::ControlFlow::Break
    });
}

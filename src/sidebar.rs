//! Barre d'onglets verticale : étroite au repos, ouverte par-dessus le PDF au
//! survol, ou fixée à côté avec l'épingle.
use crate::lang::{tr, trf};
use crate::app::{App, Entry, Tab, dragged};
use crate::colors;
use gtk4::{gdk, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Mesures d'Edge : barre de 42 px, onglets carrés de 32, groupes carrés de 24.
const NARROW: i32 = 42;
/// Largeur ouverte au départ, puis limites quand on la règle à la souris.
const WIDE: i32 = 250;
const LIMITS: (i32, i32) = (190, 700);
/// Bord droit sensible, en pixels.
const EDGE: f64 = 7.0;

pub struct Sidebar {
    pub root: gtk4::Overlay,
    pub workspace_button: gtk4::MenuButton,
    bar: gtk4::Box,
    /// Réserve la place de la barre à gauche du PDF.
    spacer: gtk4::Box,
    list: gtk4::Box,
    pin: gtk4::ToggleButton,
    /// Éléments visibles seulement quand la barre est ouverte.
    wide_only: RefCell<Vec<gtk4::Widget>>,
    /// Icône PDF pour un écran normal, puis pour un écran haute densité.
    pdf_icon: [Option<gdk::Texture>; 2],
    rows: RefCell<HashMap<i64, gtk4::Widget>>,
    wide: Cell<bool>,
    menu_open: Cell<bool>,
    dragging: Cell<bool>,
    /// Barre ouverte depuis un moment : les croix sont actives. Avant, la souris qui
    /// arrive sur une icône de la barre étroite fermerait le PDF au lieu de l'ouvrir.
    settled: Cell<bool>,
    /// Numéro de la dernière entrée de la souris dans la barre.
    visit: Cell<u32>,
    /// Largeur choisie pour la barre ouverte.
    size: Cell<i32>,
    edit: Cell<Option<i64>>,
    /// Contenu affiché : inutile de tout reconstruire pour un simple changement d'onglet.
    drawn: RefCell<String>,
    footer: gtk4::Button,
}

/// Rappel qui ne garde pas l'application en vie.
fn with(app: &Rc<App>, f: impl Fn(&Rc<App>) + 'static) -> impl Fn() + 'static {
    let a: Weak<App> = Rc::downgrade(app);
    move || {
        if let Some(a) = a.upgrade() {
            f(&a);
        }
    }
}

fn icon_button(icon: &str, tip: &str, f: impl Fn() + 'static) -> gtk4::Button {
    let b = gtk4::Button::builder().icon_name(icon).tooltip_text(tip).has_frame(false).build();
    b.add_css_class("mini");
    b.set_valign(gtk4::Align::Center);
    b.connect_clicked(move |_| f());
    b
}

fn text_button(text: &str) -> gtk4::Button {
    let label = gtk4::Label::builder().label(text).xalign(0.0).build();
    gtk4::Button::builder().child(&label).has_frame(false).build()
}

impl Sidebar {
    pub fn new(content: &impl IsA<gtk4::Widget>) -> Self {
        load_css();
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        list.add_css_class("sidebar-list");
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            // Défile à la molette et au pavé tactile, sans barre visible.
            .vscrollbar_policy(gtk4::PolicyType::External)
            .vexpand(true)
            .child(&list)
            .build();
        let pin = gtk4::ToggleButton::builder()
            .icon_name("leafstack-pin-symbolic")
            .tooltip_text(tr("Keep the sidebar open (Ctrl+B)", "Garder la barre ouverte (Ctrl+B)"))
            .has_frame(false)
            .halign(gtk4::Align::End)
            .css_classes(["mini"])
            .build();
        let plus = gtk4::Image::from_icon_name("leafstack-plus-symbolic");
        let text = gtk4::Label::builder().label(tr("Open a PDF", "Ouvrir un PDF")).xalign(0.0).hexpand(true).build();
        let key = gtk4::Label::builder().label("Ctrl+T").css_classes(["dim-label"]).build();
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.append(&plus);
        row.append(&text);
        row.append(&key);
        let footer = gtk4::Button::builder().child(&row).has_frame(false).css_classes(["tab"]).build();
        let bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .halign(gtk4::Align::Start)
            .width_request(NARROW)
            .css_classes(["sidebar-tabs"])
            .overflow(gtk4::Overflow::Hidden)
            .build();
        bar.append(&pin);
        bar.append(&scroll);
        bar.append(&footer);
        let spacer = gtk4::Box::builder().width_request(NARROW).build();
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        line.append(&spacer);
        line.append(content);
        let root = gtk4::Overlay::builder().child(&line).build();
        root.add_overlay(&bar);
        Self {
            root,
            workspace_button: gtk4::MenuButton::builder().tooltip_text("Workspaces").build(),
            bar,
            spacer,
            list,
            pin: pin.clone(),
            wide_only: RefCell::new(vec![text.upcast(), key.upcast()]),
            pdf_icon: [include_bytes!("../data/pdf-16.png").as_slice(), include_bytes!("../data/pdf-32.png")]
                .map(|b| gdk::Texture::from_bytes(&glib::Bytes::from_static(b)).ok()),
            rows: RefCell::default(),
            wide: Cell::new(false),
            menu_open: Cell::new(false),
            dragging: Cell::new(false),
            settled: Cell::new(false),
            visit: Cell::new(0),
            size: Cell::new(WIDE),
            edit: Cell::new(None),
            drawn: RefCell::default(),
            footer,
        }
    }

    pub fn connect(&self, app: &Rc<App>, pinned: bool, size: i32) {
        if size > 0 {
            self.size.set(size.clamp(LIMITS.0, LIMITS.1));
        }
        self.pin.set_active(pinned);
        self.set_wide(pinned);
        self.place_content();
        let a = Rc::downgrade(app);
        self.pin.connect_toggled(move |_| {
            if let Some(a) = a.upgrade() {
                a.sidebar.place_content();
                a.sidebar.set_wide(true);
                a.sidebar.close_if_left(&a);
                a.save_in(Duration::ZERO);
            }
        });
        let open = with(app, |a| a.choose_files(None));
        self.footer.connect_clicked(move |_| open());
        let hover = gtk4::EventControllerMotion::new();
        let enter = with(app, |a| {
            a.sidebar.set_wide(true);
            a.sidebar.settle_soon(a);
        });
        hover.connect_enter(move |_, _, _| enter());
        let leave = with(app, |a| a.sidebar.close_if_left(a));
        hover.connect_leave(move |_| leave());
        self.bar.add_controller(hover);
        self.connect_edge(app);
        // Déposer dans le vide sous la liste : sortir du groupe, en dernier.
        self.accept_drop(app, &self.footer, |a, id| a.move_tab(id, None, None));
    }

    /// Largeur ouverte, à enregistrer.
    pub fn size(&self) -> i32 {
        self.size.get()
    }

    /// Le PDF commence après la barre : étroite, ou ouverte si elle est épinglée.
    fn place_content(&self) {
        self.spacer.set_width_request(if self.pinned() { self.size.get() } else { NARROW });
    }

    /// Tirer le bord droit règle la largeur ; un double-clic remet celle de départ.
    fn connect_edge(&self, app: &Rc<App>) {
        let motion = gtk4::EventControllerMotion::new();
        let a = Rc::downgrade(app);
        motion.connect_motion(move |_, x, _| {
            let Some(a) = a.upgrade() else { return };
            let s = &a.sidebar;
            let near = s.wide.get() && x >= s.bar.width() as f64 - EDGE;
            s.bar.set_cursor_from_name(near.then_some("col-resize"));
        });
        self.bar.add_controller(motion);
        let drag = gtk4::GestureDrag::new();
        // Avant les lignes, qui prendraient le geste pour un déplacement d'onglet.
        drag.set_propagation_phase(gtk4::PropagationPhase::Capture);
        // Largeur au début du geste.
        let from = Rc::new(Cell::new(WIDE));
        let (a, start) = (Rc::downgrade(app), from.clone());
        drag.connect_drag_begin(move |g, x, _| {
            let Some(a) = a.upgrade() else { return };
            let s = &a.sidebar;
            if s.wide.get() && x >= s.bar.width() as f64 - EDGE {
                g.set_state(gtk4::EventSequenceState::Claimed);
                s.dragging.set(true);
                start.set(s.size.get());
            } else {
                g.set_state(gtk4::EventSequenceState::Denied);
            }
        });
        let a = Rc::downgrade(app);
        drag.connect_drag_update(move |_, dx, _| {
            let Some(a) = a.upgrade().filter(|a| a.sidebar.dragging.get()) else { return };
            let most = LIMITS.1.min(a.win.width() * 2 / 3).max(LIMITS.0);
            let width = (from.get() + dx.round() as i32).clamp(LIMITS.0, most);
            a.sidebar.size.set(width);
            a.sidebar.bar.set_width_request(width);
        });
        let (a, last) = (Rc::downgrade(app), Cell::new(0u32));
        drag.connect_drag_end(move |g, dx, _| {
            let Some(a) = a.upgrade().filter(|a| a.sidebar.dragging.get()) else { return };
            let s = &a.sidebar;
            s.dragging.set(false);
            let now = g.current_event_time();
            if dx.abs() < 2.0 && now.wrapping_sub(last.replace(now)) < 450 {
                s.size.set(WIDE);
            }
            s.bar.set_width_request(s.size.get());
            // Le PDF ne se recale qu'une fois, à la fin du geste.
            s.place_content();
            s.close_if_left(&a);
            a.save_in(Duration::ZERO);
        });
        self.bar.add_controller(drag);
    }

    pub fn pinned(&self) -> bool {
        self.pin.is_active()
    }

    pub fn toggle_pin(&self, _app: &Rc<App>) {
        self.pin.set_active(!self.pin.is_active());
    }

    fn set_wide(&self, wide: bool) {
        self.wide.set(wide);
        self.bar.set_width_request(if wide { self.size.get() } else { NARROW });
        self.wide_only.borrow().iter().for_each(|w| w.set_visible(wide));
        // Garde sa place : la liste ne doit pas bouger sous la souris.
        self.pin.set_opacity(if wide { 1.0 } else { 0.0 });
        if wide {
            self.bar.add_css_class("wide");
        } else {
            self.bar.remove_css_class("wide");
            self.bar.remove_css_class("settled");
            self.settled.set(false);
        }
    }

    fn settle_soon(&self, app: &Rc<App>) {
        let visit = self.visit.get().wrapping_add(1);
        self.visit.set(visit);
        let ready = with(app, move |a| {
            let s = &a.sidebar;
            if s.wide.get() && s.visit.get() == visit {
                s.settled.set(true);
                s.bar.add_css_class("settled");
            }
        });
        glib::timeout_add_local_once(Duration::from_millis(500), ready);
    }

    /// Referme après un court délai, sauf si la souris est revenue ou qu'un menu est ouvert.
    fn close_if_left(&self, app: &Rc<App>) {
        let close = with(app, |a| {
            let s = &a.sidebar;
            let inside = s.bar.state_flags().contains(gtk4::StateFlags::PRELIGHT);
            if !s.pinned() && !s.menu_open.get() && !s.dragging.get() && !inside {
                s.set_wide(false);
            }
        });
        glib::timeout_add_local_once(Duration::from_millis(250), close);
    }

    pub fn edit_next(&self, group: i64) {
        self.edit.set(Some(group));
    }

    pub fn mark_awake(&self, id: i64, awake: bool) {
        if let Some(row) = self.rows.borrow().get(&id) {
            if awake {
                row.remove_css_class("asleep");
            } else {
                row.add_css_class("asleep");
            }
        }
    }

    /// Met à jour l'onglet actif ; reconstruit la liste seulement si elle a changé.
    pub fn refresh(&self, app: &Rc<App>) {
        self.dragging.set(false);
        let content = {
            let m = app.model.borrow();
            let mut s = format!("{}|", m.current);
            for w in &m.workspaces {
                let count = m.tabs.iter().filter(|t| t.workspace == w.id).count();
                s += &format!("{}:{}:{count}|", w.id, w.name);
            }
            for g in m.groups.iter().filter(|g| g.workspace == m.current) {
                s += &format!("{}:{}:{}:{}|", g.id, g.name, g.color, g.collapsed);
            }
            for t in m.tabs.iter().filter(|t| t.workspace == m.current) {
                s += &format!("{}:{:?}:{:?}:{}|", t.id, t.group, t.pair, t.right);
            }
            s
        };
        if *self.drawn.borrow() != content || self.edit.get().is_some() {
            self.drawn.replace(content);
            self.rebuild(app);
            return;
        }
        let m = app.model.borrow();
        let (active, shown) = (m.workspace().active, m.shown());
        for (id, row) in self.rows.borrow().iter() {
            row.remove_css_class("active");
            row.remove_css_class("shown");
            if Some(*id) == active {
                row.add_css_class("active");
            } else if shown.contains(&Some(*id)) {
                row.add_css_class("shown");
            }
        }
    }

    fn rebuild(&self, app: &Rc<App>) {
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        self.rows.borrow_mut().clear();
        self.wide_only.borrow_mut().truncate(2);
        let mut edit = None;
        let m = app.model.borrow();
        let ws = m.workspace();
        self.workspace_button.set_label(&ws.name);
        self.workspace_button.set_popover(Some(&workspace_menu(app, &m)));
        let shown = m.shown();
        let row_of = |t: &Tab| {
            let row = self.tab_row(app, t);
            if Some(t.id) == ws.active {
                row.add_css_class("active");
            } else if shown.contains(&Some(t.id)) {
                row.add_css_class("shown");
            }
            if !t.view.is_awake() {
                row.add_css_class("asleep");
            }
            self.rows.borrow_mut().insert(t.id, row.clone().upcast());
            row
        };
        // Les deux moitiés d'un split partagent une ligne.
        let add_tab = |parent: &gtk4::Box, t: &Tab| match m.joined(t.id).and_then(|p| m.tab(p)) {
            None => parent.append(&row_of(t)),
            Some(p) if m.tabs.iter().find(|x| x.id == t.id || x.id == p.id).unwrap().id == t.id => {
                let both = gtk4::Box::builder().homogeneous(true).css_classes(["split-row"]).build();
                let (l, r) = if t.right { (p, t) } else { (t, p) };
                both.append(&row_of(l));
                both.append(&row_of(r));
                parent.append(&both);
            }
            Some(_) => {}
        };
        for entry in m.layout() {
            let (g, tabs) = match entry {
                Entry::Tab(t) => {
                    add_tab(&self.list, t);
                    continue;
                }
                Entry::Group(g, tabs) => (g, tabs),
            };
            let id = g.id;
            let name = gtk4::Label::builder().label(&g.name).build();
            name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let arrow = triangle(g.collapsed);
            inner.append(&arrow);
            inner.append(&name);
            let pill = gtk4::Button::builder()
                .child(&inner)
                .has_frame(false)
                .halign(gtk4::Align::Start)
                .valign(gtk4::Align::Center)
                .hexpand(true)
                .tooltip_text(trf!("{} ({})", "{} ({} PDF)", g.name, tabs.len()))
                .css_classes(["pill".to_string(), format!("g{}", g.color)])
                .build();
            let fold = with(app, move |a| a.change_group(id, |g| g.collapsed = !g.collapsed));
            pill.connect_clicked(move |_| fold());
            let head = gtk4::Box::builder().css_classes(["group"]).build();
            head.append(&pill);
            let add = icon_button(
                "leafstack-plus-symbolic",
                tr("Open a PDF in this group", "Ouvrir un PDF dans ce groupe"),
                with(app, move |a| a.choose_files(Some(id))),
            );
            let pen = icon_button("leafstack-edit-symbolic", tr("Group name and colour", "Nom et couleur du groupe"), || {});
            let (a, h) = (Rc::downgrade(app), head.downgrade());
            pen.connect_clicked(move |_| {
                if let (Some(a), Some(h)) = (a.upgrade(), h.upgrade()) {
                    a.sidebar.group_menu(&a, id, &h);
                }
            });
            head.append(&add);
            head.append(&pen);
            self.wide_only.borrow_mut().extend([name.upcast(), add.upcast(), pen.upcast()]);
            self.accept_drop(app, &head, move |a, tab| a.move_tab(tab, Some(id), None));
            self.list.append(&head);
            if self.edit.get() == Some(id) {
                self.edit.set(None);
                edit = Some((id, head.clone()));
            }
            if !g.collapsed {
                let body = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Vertical)
                    .spacing(4)
                    .css_classes(["group-body".to_string(), format!("g{}", g.color)])
                    .build();
                tabs.iter().for_each(|t| add_tab(&body, t));
                self.list.append(&body);
            }
        }
        drop(m);
        self.set_wide(self.wide.get() || self.pinned() || edit.is_some());
        self.close_if_left(app);
        if let Some((id, head)) = edit {
            // Une fois la ligne placée à l'écran.
            glib::timeout_add_local_once(
                Duration::from_millis(60),
                with(app, move |a| a.sidebar.group_menu(a, id, &head)),
            );
        }
    }

    fn tab_row(&self, app: &Rc<App>, t: &Tab) -> gtk4::Box {
        let (id, group) = (t.id, t.group);
        let icon = match &self.pdf_icon[usize::from(self.bar.scale_factor() > 1)] {
            Some(t) => gtk4::Image::from_paintable(Some(t)),
            None => gtk4::Image::from_icon_name("application-pdf"),
        };
        icon.set_pixel_size(16);
        let short = t.name.strip_suffix(".pdf").unwrap_or(&t.name);
        let label = gtk4::Label::builder()
            .label(short)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        // La croix prend la place de l'icône au survol : le nom garde toute la largeur.
        let close = icon_button("leafstack-close-symbolic", tr("Close (Ctrl+W)", "Fermer (Ctrl+W)"), with(app, move |a| {
            if a.sidebar.settled.get() {
                a.close_tab(id);
            } else {
                a.select(id);
            }
        }));
        close.add_css_class("close");
        close.set_halign(gtk4::Align::Center);
        icon.add_css_class("face");
        let face = gtk4::Overlay::builder().child(&icon).valign(gtk4::Align::Center).build();
        face.add_overlay(&close);
        let row = gtk4::Box::builder().spacing(10).css_classes(["tab"]).tooltip_text(&t.path).build();
        row.append(&face);
        row.append(&label);
        self.wide_only.borrow_mut().push(label.upcast());

        let click = gtk4::GestureClick::builder().button(0).build();
        let (a, r) = (Rc::downgrade(app), row.downgrade());
        click.connect_released(move |g, _, x, y| {
            let (Some(a), Some(r)) = (a.upgrade(), r.upgrade()) else { return };
            if !r.contains(x, y) {
                return;
            }
            match g.current_button() {
                gdk::BUTTON_PRIMARY => a.select(id),
                gdk::BUTTON_MIDDLE => a.close_tab(id),
                gdk::BUTTON_SECONDARY => a.sidebar.tab_menu(&a, id, &r),
                _ => {}
            }
        });
        row.add_controller(click);
        let drag = gtk4::DragSource::builder().actions(gdk::DragAction::MOVE).build();
        drag.connect_prepare(move |_, _, _| {
            Some(gdk::ContentProvider::for_value(&format!("leafstack-tab:{id}").to_value()))
        });
        // La barre reste ouverte pendant le glisser, pour viser un groupe.
        let begin = with(app, |a| a.sidebar.dragging.set(true));
        let r = row.downgrade();
        drag.connect_drag_begin(move |d, _| {
            // Sous la souris : la ligne elle-même, pas son identifiant.
            if let Some(r) = r.upgrade() {
                d.set_icon(Some(&gtk4::WidgetPaintable::new(Some(&r))), 12, 12);
            }
            begin();
        });
        let end = with(app, |a| {
            a.sidebar.dragging.set(false);
            a.sidebar.close_if_left(a);
        });
        drag.connect_drag_end(move |_, _, _| end());
        row.add_controller(drag);
        self.accept_drop(app, &row, move |a, moved| a.move_tab(moved, group, Some(id)));
        row
    }

    fn accept_drop(
        &self,
        app: &Rc<App>,
        w: &impl IsA<gtk4::Widget>,
        f: impl Fn(&Rc<App>, i64) + 'static,
    ) {
        let drop = gtk4::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        let a = Rc::downgrade(app);
        drop.connect_drop(move |_, value, _, _| {
            let (Some(a), Some(id)) = (a.upgrade(), dragged(value)) else { return false };
            f(&a, id);
            true
        });
        w.add_controller(drop);
    }

    // ---------- Menus ----------

    /// Menu attaché à la barre (et pas à la ligne, reconstruite à chaque changement).
    fn popup(&self, app: &Rc<App>, at: &impl IsA<gtk4::Widget>, content: &gtk4::Box) -> gtk4::Popover {
        let pop = gtk4::Popover::builder().child(content).position(gtk4::PositionType::Right).build();
        pop.set_parent(&self.bar);
        if let Some(b) = at.compute_bounds(&self.bar) {
            pop.set_pointing_to(Some(&gdk::Rectangle::new(
                b.x() as i32,
                b.y() as i32,
                b.width() as i32,
                b.height() as i32,
            )));
        }
        self.menu_open.set(true);
        let a = Rc::downgrade(app);
        pop.connect_closed(move |p| {
            if let Some(a) = a.upgrade() {
                a.sidebar.menu_open.set(false);
                a.sidebar.close_if_left(&a);
            }
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        pop.popup();
        pop
    }

    fn tab_menu(&self, app: &Rc<App>, id: i64, at: &gtk4::Box) {
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let mut items: Vec<(String, Box<dyn Fn(&Rc<App>)>)> = vec![
            (tr("Open side by side", "Ouvrir à côté (split)").into(), Box::new(move |a| a.show_beside(id))),
            (tr("New group", "Nouveau groupe").into(), Box::new(move |a| a.new_group(id))),
        ];
        {
            let m = app.model.borrow();
            let group = m.tab(id).and_then(|t| t.group);
            for g in m.groups.iter().filter(|g| g.workspace == m.current && Some(g.id) != group) {
                let gid = g.id;
                items.push((
                    trf!("Move to group “{}”", "Vers le groupe « {} »", g.name),
                    Box::new(move |a| a.move_tab(id, Some(gid), None)),
                ));
            }
            if group.is_some() {
                items.push((tr("Remove from group", "Sortir du groupe").into(), Box::new(move |a| a.move_tab(id, None, None))));
            }
            for w in m.workspaces.iter().filter(|w| w.id != m.current) {
                let wid = w.id;
                items.push((
                    trf!("Move to workspace “{}”", "Vers le workspace « {} »", w.name),
                    Box::new(move |a| a.send_to_workspace(id, wid)),
                ));
            }
        }
        items.push((tr("Close", "Fermer").into(), Box::new(move |a| a.close_tab(id))));
        let pop = self.popup(app, at, &content);
        for (text, f) in items {
            let b = text_button(&text);
            let (run, p) = (with(app, f), pop.downgrade());
            b.connect_clicked(move |_| {
                p.upgrade().inspect(|p| p.popdown());
                run();
            });
            content.append(&b);
        }
    }

    fn group_menu(&self, app: &Rc<App>, id: i64, at: &gtk4::Box) {
        let Some((name, color)) =
            app.model.borrow().groups.iter().find(|g| g.id == id).map(|g| (g.name.clone(), g.color))
        else {
            return;
        };
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let entry = gtk4::Entry::builder().text(&name).build();
        content.append(&entry);
        let row = colors::swatches(&app.win, &colors::GROUPS, Some(colors::group_rgb(color)), {
            let (a, c) = (Rc::downgrade(app), content.downgrade());
            move |rgb| {
                let pop = c.upgrade().and_then(|c| c.ancestor(gtk4::Popover::static_type()));
                pop.and_downcast::<gtk4::Popover>().inspect(|p| p.popdown());
                a.upgrade().inspect(|a| a.change_group(id, |g| g.color = colors::custom_group(rgb)));
            }
        });
        content.append(&row);
        let dissolve = text_button(tr("Ungroup (keeps the PDFs)", "Dissoudre le groupe (garde les PDF)"));
        content.append(&dissolve);
        let pop = self.popup(app, at, &content);
        let p = pop.downgrade();
        entry.connect_activate(move |_| {
            p.upgrade().inspect(|p| p.popdown());
        });
        // Le nom est pris à la fermeture : Entrée ou clic ailleurs.
        let (a, e) = (Rc::downgrade(app), entry.clone());
        pop.connect_closed(move |_| {
            let text = e.text().trim().to_string();
            if let Some(a) = a.upgrade().filter(|_| !text.is_empty() && text != name) {
                a.change_group(id, |g| g.name = text);
            }
        });
        let (f, p) = (with(app, move |a| a.dissolve_group(id)), pop.downgrade());
        dissolve.connect_clicked(move |_| {
            p.upgrade().inspect(|p| p.popdown());
            f();
        });
        entry.grab_focus();
    }
}

/// Petite flèche d'un groupe, vers la droite s'il est replié.
fn triangle(collapsed: bool) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::builder()
        .content_width(8)
        .content_height(8)
        .valign(gtk4::Align::Center)
        .build();
    area.set_draw_func(move |w, cr, _, _| {
        let c = w.color();
        cr.set_source_rgb(c.red() as f64, c.green() as f64, c.blue() as f64);
        let points = if collapsed {
            [(2.5, 1.0), (6.0, 4.0), (2.5, 7.0)]
        } else {
            [(1.0, 2.5), (7.0, 2.5), (4.0, 6.0)]
        };
        points.iter().for_each(|(x, y)| cr.line_to(*x, *y));
        cr.close_path();
        cr.set_line_join(gtk4::cairo::LineJoin::Round);
        cr.set_line_width(1.0);
        let _ = cr.fill_preserve();
        let _ = cr.stroke();
    });
    area
}

fn workspace_menu(app: &Rc<App>, m: &crate::app::Model) -> gtk4::Popover {
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let pop = gtk4::Popover::builder().child(&content).build();
    let button = |text: &str, f: Box<dyn Fn(&Rc<App>)>| {
        let b = text_button(text);
        let (run, p) = (with(app, f), pop.downgrade());
        b.connect_clicked(move |_| {
            p.upgrade().inspect(|p| p.popdown());
            run();
        });
        b
    };
    for w in &m.workspaces {
        let id = w.id;
        let count = m.tabs.iter().filter(|t| t.workspace == id).count();
        let mark = if id == m.current { "●" } else { "○" };
        let text = trf!("{mark} {} ({count})", "{mark} {} · {count} PDF", w.name);
        content.append(&button(&text, Box::new(move |a| a.show_workspace(id))));
    }
    content.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let entry = gtk4::Entry::builder().placeholder_text(tr("Name", "Nom")).build();
    content.append(&entry);
    let name = {
        let e = entry.downgrade();
        move || e.upgrade().map(|e| e.text().trim().to_string()).filter(|t| !t.is_empty())
    };
    let n = name.clone();
    content.append(&button(
        tr("Create a workspace with this name", "Créer un workspace avec ce nom"),
        Box::new(move |a| {
            n().inspect(|n| a.new_workspace(n));
        }),
    ));
    content.append(&button(
        tr("Rename the current workspace", "Renommer le workspace actuel"),
        Box::new(move |a| {
            name().inspect(|n| a.rename_workspace(n));
        }),
    ));
    if m.workspaces.len() > 1 && !m.tabs.iter().any(|t| t.workspace == m.current) {
        content.append(&button(tr("Delete this empty workspace", "Supprimer ce workspace vide"), Box::new(|a| a.delete_workspace())));
    }
    pop
}

fn load_css() {
    let css =
        ".sidebar-tabs { background: @theme_bg_color; padding: 4px 5px 4px 0;
             box-shadow: inset -1px 0 alpha(currentColor, .12); }
         .sidebar-tabs.wide { box-shadow: 2px 0 8px alpha(black, .35); }
         .sidebar-list > .tab, .sidebar-list > .split-row, .sidebar-tabs > .tab { margin-left: 5px; }
         .tab { padding: 0 8px; border-radius: 7px; min-height: 32px; min-width: 16px; font-weight: normal; }
         .tab:hover { background: alpha(currentColor, .08); }
         .tab.shown { background: alpha(currentColor, .14); }
         .tab.asleep:not(.active):not(.shown) label { opacity: .75; }
         .tab .close { opacity: 0; margin: -4px; padding: 0; min-width: 24px; min-height: 24px; border-radius: 6px; }
         .settled .tab:hover .close { opacity: 1; }
         .settled .tab:hover .face { opacity: 0; }
         tooltip { background-color: #1c1c1c; color: #f4f4f4; }
         .split-row { background: alpha(currentColor, .05); border-radius: 7px; }
         .sidebar-tabs:not(.wide) .split-row .tab { padding: 0; }
         .toc { background: alpha(currentColor, .05); padding: 6px; }
         .toc button { padding: 3px 6px; min-height: 18px; font-weight: normal; }
         .mini { padding: 2px; min-width: 20px; min-height: 20px; }
         .group { min-height: 32px; margin-left: 9px; }
         .group-body { border-left: 3px solid; padding-left: 2px; }
         .pill { padding: 0 8px; min-height: 24px; min-width: 8px; border-radius: 5px; font-weight: normal; }
         .swatch { min-width: 24px; min-height: 24px; padding: 0; border-radius: 12px; }
         .leafstack headerbar { min-height: 34px; padding: 0 4px; }
         .leafstack headerbar button, .leafstack headerbar entry { min-height: 24px; margin: 0; }
         .leafstack headerbar entry { margin: 4px 0; }
         .leafstack headerbar button { min-width: 20px; padding: 1px 5px; }
         .leafstack headerbar button image { -gtk-icon-size: 20px; }
         .leafstack headerbar .address > button { margin: 3px 8px; padding: 0 10px; min-height: 26px;
             border-radius: 13px; background: alpha(currentColor, .07); font-weight: normal; }
         .leafstack headerbar .address > button:hover { background: alpha(currentColor, .12); }
         .leafstack headerbar box { border-spacing: 2px; }
         .leafstack headerbar > windowhandle > box { padding: 0; min-height: 0; }
         .leafstack headerbar windowcontrols image { min-height: 0; margin: 0; padding: 0 6px; }
         .tool-options { margin: 10px; padding: 4px 8px; border-radius: 9px; background: @theme_bg_color;
             box-shadow: 0 1px 6px alpha(black, .45); }
         .tool-options scale { padding: 0 6px; min-height: 20px; }
         .note { border-radius: 6px; }
         .message { margin: 8px; padding: 4px 10px; border-radius: 6px; background: alpha(#101010, .85); color: #f4f4f4; }
         .pane-bar { padding: 0 6px; border-bottom: 2px solid transparent; }
         .pane-bar button { padding: 1px 6px; min-height: 22px; min-width: 20px; font-weight: normal; }
         .pane:not(.focused) .pane-bar { opacity: .65; }
         .drop-hint { background: alpha(#4a90ff, .3); border: 2px solid #4a90ff; }
         .choice { padding: 5px 8px; }\n";
    let provider = gtk4::CssProvider::new();
    provider.load_from_string(css);
    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

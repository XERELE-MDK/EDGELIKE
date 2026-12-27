//! Barre d'onglets verticale : étroite au repos, ouverte par-dessus le PDF au
//! survol, ou fixée à côté avec l'épingle.
use crate::app::{App, Entry, Tab, dragged};
use crate::colors;
use gtk4::{gdk, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

const NARROW: i32 = 48;
const WIDE: i32 = 250;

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
    rows: RefCell<HashMap<i64, gtk4::Widget>>,
    wide: Cell<bool>,
    menu_open: Cell<bool>,
    dragging: Cell<bool>,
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
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        let pin = gtk4::ToggleButton::builder()
            .icon_name("window-pin-symbolic")
            .tooltip_text("Garder la barre ouverte (Ctrl+B)")
            .has_frame(false)
            .halign(gtk4::Align::End)
            .css_classes(["mini"])
            .build();
        let plus = gtk4::Image::from_icon_name("list-add-symbolic");
        let text = gtk4::Label::builder().label("Ouvrir un PDF").xalign(0.0).hexpand(true).build();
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
            rows: RefCell::default(),
            wide: Cell::new(false),
            menu_open: Cell::new(false),
            dragging: Cell::new(false),
            edit: Cell::new(None),
            drawn: RefCell::default(),
            footer,
        }
    }

    pub fn connect(&self, app: &Rc<App>, pinned: bool) {
        self.pin.set_active(pinned);
        self.set_wide(pinned);
        self.spacer.set_width_request(if pinned { WIDE } else { NARROW });
        let a = Rc::downgrade(app);
        self.pin.connect_toggled(move |p| {
            if let Some(a) = a.upgrade() {
                a.sidebar.spacer.set_width_request(if p.is_active() { WIDE } else { NARROW });
                a.sidebar.set_wide(true);
                a.sidebar.close_if_left(&a);
                a.save_in(Duration::ZERO);
            }
        });
        let open = with(app, |a| a.choose_files(None));
        self.footer.connect_clicked(move |_| open());
        let hover = gtk4::EventControllerMotion::new();
        let enter = with(app, |a| a.sidebar.set_wide(true));
        hover.connect_enter(move |_, _, _| enter());
        let leave = with(app, |a| a.sidebar.close_if_left(a));
        hover.connect_leave(move |_| leave());
        self.bar.add_controller(hover);
        // Déposer dans le vide sous la liste : sortir du groupe, en dernier.
        self.accept_drop(app, &self.footer, |a, id| a.move_tab(id, None, None));
    }

    pub fn pinned(&self) -> bool {
        self.pin.is_active()
    }

    pub fn toggle_pin(&self, _app: &Rc<App>) {
        self.pin.set_active(!self.pin.is_active());
    }

    fn set_wide(&self, wide: bool) {
        self.wide.set(wide);
        self.bar.set_width_request(if wide { WIDE } else { NARROW });
        self.wide_only.borrow().iter().for_each(|w| w.set_visible(wide));
        // Garde sa place : la liste ne doit pas bouger sous la souris.
        self.pin.set_opacity(if wide { 1.0 } else { 0.0 });
        if wide {
            self.bar.add_css_class("wide");
        } else {
            self.bar.remove_css_class("wide");
        }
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
                s += &format!("{}:{:?}:{:?}|", t.id, t.group, t.pair);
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
        let add_tab = |parent: &gtk4::Box, t: &Tab| match t.pair.and_then(|p| m.tab(p)) {
            None => parent.append(&row_of(t)),
            Some(p) if m.tabs.iter().find(|x| x.id == t.id || x.id == p.id).unwrap().id == t.id => {
                let both = gtk4::Box::builder().homogeneous(true).css_classes(["split-row"]).build();
                both.append(&row_of(t));
                both.append(&row_of(p));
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
            let arrow = if g.collapsed { "▸" } else { "▾" };
            let name = gtk4::Label::builder().label(&g.name).build();
            name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            inner.append(&gtk4::Label::new(Some(arrow)));
            inner.append(&name);
            let pill = gtk4::Button::builder()
                .child(&inner)
                .has_frame(false)
                .halign(gtk4::Align::Start)
                .hexpand(true)
                .tooltip_text(format!("{} ({} PDF)", g.name, tabs.len()))
                .css_classes(["pill".to_string(), format!("g{}", g.color)])
                .build();
            let fold = with(app, move |a| a.change_group(id, |g| g.collapsed = !g.collapsed));
            pill.connect_clicked(move |_| fold());
            let head = gtk4::Box::builder().css_classes(["group"]).build();
            head.append(&pill);
            let add = icon_button(
                "list-add-symbolic",
                "Ouvrir un PDF dans ce groupe",
                with(app, move |a| a.choose_files(Some(id))),
            );
            let pen = icon_button("document-edit-symbolic", "Nom et couleur du groupe", || {});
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
                    .spacing(2)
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
        let icon = gtk4::Image::from_icon_name("application-pdf");
        let short = t.name.strip_suffix(".pdf").unwrap_or(&t.name);
        let label = gtk4::Label::builder()
            .label(short)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        let close = icon_button("window-close-symbolic", "Fermer (Ctrl+W)", with(app, move |a| {
            a.close_tab(id)
        }));
        close.add_css_class("close");
        let row = gtk4::Box::builder().spacing(10).css_classes(["tab"]).tooltip_text(&t.path).build();
        row.append(&icon);
        row.append(&label);
        self.wide_only.borrow_mut().push(label.upcast());
        // Pas de croix dans une ligne split : le nom a besoin de la place.
        if t.pair.is_none() {
            row.append(&close);
            self.wide_only.borrow_mut().push(close.upcast());
        }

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
            Some(gdk::ContentProvider::for_value(&format!("edgelike-tab:{id}").to_value()))
        });
        // La barre reste ouverte pendant le glisser, pour viser un groupe.
        let begin = with(app, |a| a.sidebar.dragging.set(true));
        drag.connect_drag_begin(move |_, _| begin());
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
            ("Ouvrir à côté (split)".into(), Box::new(move |a| a.show_beside(id))),
            ("Nouveau groupe".into(), Box::new(move |a| a.new_group(id))),
        ];
        {
            let m = app.model.borrow();
            let group = m.tab(id).and_then(|t| t.group);
            for g in m.groups.iter().filter(|g| g.workspace == m.current && Some(g.id) != group) {
                let gid = g.id;
                items.push((
                    format!("Vers le groupe « {} »", g.name),
                    Box::new(move |a| a.move_tab(id, Some(gid), None)),
                ));
            }
            if group.is_some() {
                items.push(("Sortir du groupe".into(), Box::new(move |a| a.move_tab(id, None, None))));
            }
            for w in m.workspaces.iter().filter(|w| w.id != m.current) {
                let wid = w.id;
                items.push((
                    format!("Vers le workspace « {} »", w.name),
                    Box::new(move |a| a.send_to_workspace(id, wid)),
                ));
            }
        }
        items.push(("Fermer".into(), Box::new(move |a| a.close_tab(id))));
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
        let dissolve = text_button("Dissoudre le groupe (garde les PDF)");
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
        let text = format!("{mark} {} · {count} PDF", w.name);
        content.append(&button(&text, Box::new(move |a| a.show_workspace(id))));
    }
    content.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let entry = gtk4::Entry::builder().placeholder_text("Nom").build();
    content.append(&entry);
    let name = {
        let e = entry.downgrade();
        move || e.upgrade().map(|e| e.text().trim().to_string()).filter(|t| !t.is_empty())
    };
    let n = name.clone();
    content.append(&button(
        "Créer un workspace avec ce nom",
        Box::new(move |a| {
            n().inspect(|n| a.new_workspace(n));
        }),
    ));
    content.append(&button(
        "Renommer le workspace actuel",
        Box::new(move |a| {
            name().inspect(|n| a.rename_workspace(n));
        }),
    ));
    if m.workspaces.len() > 1 && !m.tabs.iter().any(|t| t.workspace == m.current) {
        content.append(&button("Supprimer ce workspace vide", Box::new(|a| a.delete_workspace())));
    }
    pop
}

fn load_css() {
    let css =
        ".sidebar-tabs { background: @theme_bg_color; padding: 4px; }
         .sidebar-tabs.wide { box-shadow: 2px 0 8px alpha(black, .35); }
         .tab { padding: 5px 8px; border-radius: 7px; min-height: 26px; font-weight: normal; }
         .tab:hover { background: alpha(currentColor, .08); }
         .tab.shown { background: alpha(currentColor, .10); }
         .tab.asleep:not(.active):not(.shown) { opacity: .6; }
         .tab .close { opacity: 0; }
         .tab:hover .close, .tab.active .close { opacity: 1; }
         .split-row { background: alpha(currentColor, .05); border-radius: 7px; }
         .split-row .tab { padding: 5px 4px; }
         .toc { background: alpha(currentColor, .05); padding: 6px; }
         .toc button { padding: 3px 6px; min-height: 18px; font-weight: normal; }
         .mini { padding: 2px; min-width: 20px; min-height: 20px; }
         .group { padding: 2px 0; min-height: 28px; }
         .group-body { border-left: 3px solid; margin-left: 3px; padding-left: 4px; }
         .pill { padding: 2px 8px; min-height: 20px; border-radius: 6px; font-weight: normal; }
         .swatch { min-width: 24px; min-height: 24px; padding: 0; border-radius: 12px; }
         .pane { border-top: 2px solid transparent; }\n";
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

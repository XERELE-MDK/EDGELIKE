//! Vue split : barre de chaque moitié et choix du PDF à y mettre.
use crate::lang::tr;
use crate::app::{App, Tab};
use crate::engine::simplify;
use gtk4::{glib, prelude::*};
use std::rc::{Rc, Weak};

/// Petite barre au-dessus d'une moitié, visible seulement en vue split.
pub struct PaneBar {
    pub root: gtk4::Box,
    choose: gtk4::Button,
    name: gtk4::Label,
    page: gtk4::Label,
    swap: gtk4::Button,
    expand: gtk4::Button,
}

impl PaneBar {
    pub fn new() -> Self {
        let name = gtk4::Label::builder().ellipsize(gtk4::pango::EllipsizeMode::Middle).build();
        let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        inner.append(&name);
        inner.append(&gtk4::Image::from_icon_name("leafstack-down-symbolic"));
        let choose = gtk4::Button::builder()
            .child(&inner)
            .has_frame(false)
            .tooltip_text(tr("Show another PDF here", "Mettre un autre PDF ici"))
            .build();
        let space = gtk4::Box::builder().hexpand(true).build();
        let page = gtk4::Label::builder().css_classes(["dim-label"]).build();
        let icon = |name: &str, tip: &str| {
            gtk4::Button::builder().icon_name(name).tooltip_text(tip).has_frame(false).build()
        };
        let swap = icon("leafstack-swap-symbolic", tr("Swap left and right", "Échanger la gauche et la droite"));
        let expand = icon("leafstack-expand-symbolic", tr("Keep only this PDF (leaves split view)", "Garder seulement ce PDF (quitte la vue split)"));
        let root = gtk4::Box::builder().spacing(4).css_classes(["pane-bar"]).visible(false).build();
        root.append(&choose);
        root.append(&space);
        root.append(&page);
        root.append(&swap);
        root.append(&expand);
        Self { root, choose, name, page, swap, expand }
    }

    pub fn connect(&self, app: &Rc<App>, right: bool) {
        let on = |b: &gtk4::Button, f: fn(&Rc<App>, &gtk4::Button, bool)| {
            let a = Rc::downgrade(app);
            b.connect_clicked(move |b| {
                a.upgrade().inspect(|a| f(a, b, right));
            });
        };
        on(&self.choose, |a, b, right| choose_tab(a, b, right));
        on(&self.swap, |a, _, _| a.swap_split());
        on(&self.expand, |a, _, right| a.leave_split(right));
    }

    pub fn show(&self, tab: Option<&Tab>) {
        self.root.set_visible(tab.is_some());
        if let Some(t) = tab {
            self.name.set_text(t.name.strip_suffix(".pdf").unwrap_or(&t.name));
            self.show_page(t);
        }
    }

    pub fn show_page(&self, t: &Tab) {
        self.page.set_text(&format!("{} / {}", t.view.position().0 + 1, t.view.page_count()));
    }
}

/// Liste des PDF du workspace, filtrée en tapant, pour remplir une moitié.
pub fn choose_tab(app: &Rc<App>, at: &impl IsA<gtk4::Widget>, right: bool) {
    let list = gtk4::ListBox::builder().selection_mode(gtk4::SelectionMode::Browse).build();
    let mut ids: Vec<i64> = vec![];
    let mut texts: Vec<String> = vec![];
    {
        let m = app.model.borrow();
        let shown = m.shown();
        let group = m.workspace().active.and_then(|a| m.tab(a)).and_then(|t| t.group);
        let mut tabs: Vec<&Tab> =
            m.visible_tabs().into_iter().filter(|t| !shown.contains(&Some(t.id))).collect();
        // Le même sujet d'abord : c'est le plus souvent ce que l'on veut comparer.
        tabs.sort_by_key(|t| t.group != group);
        for t in tabs {
            let name = t.name.strip_suffix(".pdf").unwrap_or(&t.name);
            let group = m.groups.iter().find(|g| Some(g.id) == t.group).map_or("", |g| &g.name);
            let label = gtk4::Label::builder()
                .label(name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk4::pango::EllipsizeMode::Middle)
                .build();
            let subject = gtk4::Label::builder().label(group).css_classes(["dim-label"]).build();
            subject.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            subject.set_max_width_chars(16);
            let row = gtk4::Box::builder().spacing(12).css_classes(["choice"]).build();
            row.append(&label);
            row.append(&subject);
            list.append(&row);
            ids.push(t.id);
            texts.push(simplify(&format!("{name} {group}")));
        }
    }
    let entry = gtk4::SearchEntry::builder()
        .placeholder_text(if right { tr("PDF to show on the right", "PDF à mettre à droite") } else { tr("PDF to show on the left", "PDF à mettre à gauche") })
        .build();
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(360)
        .child(&list)
        .build();
    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .width_request(420)
        .build();
    content.append(&entry);
    content.append(&scroll);
    let none = gtk4::Label::builder().label(tr("No other PDF here", "Aucun autre PDF ici")).css_classes(["dim-label"]).build();
    list.set_placeholder(Some(&none));

    let filter = entry.clone();
    list.set_filter_func(move |row| {
        let text = texts.get(row.index() as usize).map_or("", |t| t.as_str());
        simplify(&filter.text()).split(' ').all(|word| text.contains(word))
    });
    let pop = gtk4::Popover::builder().child(&content).position(gtk4::PositionType::Bottom).build();
    // S'ouvre vers le centre de la fenêtre, sans être coupé par le bord.
    let win = app.win.width() as f32;
    let middle = at.compute_bounds(&app.win).map_or(0.0, |b| b.x() + b.width() / 2.0);
    pop.set_halign(if middle > win / 2.0 { gtk4::Align::End } else { gtk4::Align::Start });
    pop.set_parent(at);
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    let (a, p): (Weak<App>, _) = (Rc::downgrade(app), pop.downgrade());
    list.connect_row_activated(move |_, row| {
        p.upgrade().inspect(|p| p.popdown());
        if let (Some(a), Some(id)) = (a.upgrade(), ids.get(row.index() as usize)) {
            a.place(*id, right);
        }
    });
    let first = |list: &gtk4::ListBox| {
        (0..).map_while(|i| list.row_at_index(i)).find(|r| r.is_child_visible())
    };
    let l = list.downgrade();
    entry.connect_search_changed(move |_| {
        if let Some(l) = l.upgrade() {
            l.invalidate_filter();
            l.select_row(first(&l).as_ref());
        }
    });
    let l = list.downgrade();
    entry.connect_activate(move |_| {
        if let Some(row) = l.upgrade().and_then(|l| l.selected_row().or_else(|| first(&l))) {
            row.activate();
        }
    });
    pop.popup();
    entry.grab_focus();
}

//! Table des matières du PDF actif, dépliable.
use crate::lang::tr;
use crate::app::App;
use crate::view::PageView;
use gtk4::{glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::Duration;

pub struct Toc {
    pub root: gtk4::Box,
    pub button: gtk4::ToggleButton,
    list: gtk4::Box,
    view: RefCell<Option<glib::WeakRef<PageView>>>,
    items: RefCell<Rc<Vec<(u32, u32, String)>>>,
    open: RefCell<HashSet<usize>>,
    app: RefCell<Weak<App>>,
    due: Cell<bool>,
}

impl Toc {
    pub fn new() -> Self {
        let title = gtk4::Label::builder()
            .label(tr("Table of contents", "Table des matières"))
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let close = gtk4::Button::builder().icon_name("leafstack-close-symbolic").has_frame(false).build();
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        head.append(&title);
        head.append(&close);
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .width_request(270)
            // Sans quoi les lignes extensibles lui donneraient la moitié de l'écran.
            .hexpand(false)
            .css_classes(["toc"])
            .visible(false)
            .build();
        root.append(&head);
        root.append(&scroll);
        let button = gtk4::ToggleButton::builder()
            .icon_name("leafstack-toc-symbolic")
            .tooltip_text(tr("Table of contents (Ctrl+M)", "Table des matières (Ctrl+M)"))
            .has_frame(false)
            .build();
        button.bind_property("active", &root, "visible").sync_create().build();
        let b = button.downgrade();
        close.connect_clicked(move |_| {
            b.upgrade().inspect(|b| b.set_active(false));
        });
        Self {
            root,
            button,
            list,
            view: RefCell::default(),
            items: RefCell::default(),
            open: RefCell::default(),
            app: RefCell::default(),
            due: Cell::new(false),
        }
    }

    pub fn connect(&self, app: &Rc<App>) {
        self.app.replace(Rc::downgrade(app));
        let a = Rc::downgrade(app);
        self.button.connect_toggled(move |_| {
            a.upgrade().inspect(|a| a.toc_ref().rebuild_soon());
        });
    }

    pub fn show_for(&self, view: Option<PageView>) {
        match view {
            Some(v) => self.show(&v),
            None => {
                self.view.replace(None);
                self.set_items(Rc::default());
            }
        }
    }

    pub fn show(&self, view: &PageView) {
        self.view.replace(Some(view.downgrade()));
        self.set_items(view.outline());
    }

    fn set_items(&self, items: Rc<Vec<(u32, u32, String)>>) {
        if !Rc::ptr_eq(&items, &self.items.borrow()) {
            self.items.replace(items);
            self.open.borrow_mut().clear();
            self.rebuild_soon();
        }
    }

    fn rebuild_soon(&self) {
        if self.due.replace(true) {
            return;
        }
        let a = self.app.borrow().clone();
        glib::timeout_add_local_once(Duration::ZERO, move || {
            if let Some(a) = a.upgrade() {
                a.toc_ref().due.set(false);
                a.toc_ref().rebuild();
            }
        });
    }

    /// Ne crée que les lignes dépliées : certains livres ont des milliers d'entrées.
    fn rebuild(&self) {
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        if !self.button.is_active() {
            return;
        }
        let items = self.items.borrow().clone();
        if items.is_empty() {
            let none = gtk4::Label::builder().label(tr("This PDF has no table of contents.", "Ce PDF n'a pas de table des matières.")).wrap(true);
            self.list.append(&none.build());
        }
        let open = self.open.borrow();
        let mut hidden_below = None;
        for (i, (depth, page, title)) in items.iter().enumerate() {
            if hidden_below.is_some_and(|d| *depth > d) {
                continue;
            }
            let parent = items.get(i + 1).is_some_and(|n| n.0 > *depth);
            let unfolded = open.contains(&i);
            hidden_below = (parent && !unfolded).then_some(*depth);

            let row = gtk4::Box::builder().margin_start(*depth as i32 * 14).build();
            let arrow = gtk4::Button::builder()
                .label(if unfolded { "▾" } else { "▸" })
                .has_frame(false)
                .valign(gtk4::Align::Start)
                .build();
            if !parent {
                arrow.set_opacity(0.0);
                arrow.set_sensitive(false);
            }
            let a = self.app.borrow().clone();
            arrow.connect_clicked(move |_| {
                if let Some(a) = a.upgrade() {
                    let toc = a.toc_ref();
                    if !toc.open.borrow_mut().remove(&i) {
                        toc.open.borrow_mut().insert(i);
                    }
                    toc.rebuild_soon();
                }
            });
            let label = gtk4::Label::builder()
                .label(title.trim())
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .build();
            let go = gtk4::Button::builder().child(&label).has_frame(false).hexpand(true).build();
            let (view, page) = (self.view.borrow().clone(), *page);
            go.connect_clicked(move |_| {
                if let Some(v) = view.as_ref().and_then(|v| v.upgrade()) {
                    if page != u32::MAX {
                        v.go_to(page as usize);
                    }
                }
            });
            row.append(&arrow);
            row.append(&go);
            self.list.append(&row);
        }
    }
}

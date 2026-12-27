//! Barre de recherche dans le texte du PDF actif.
use crate::lang::{tr, trf};
use crate::app::App;
use crate::view::PageView;
use gtk4::{gdk, glib, prelude::*};
use std::cell::RefCell;
use std::rc::Rc;

pub struct SearchBar {
    pub root: gtk4::Box,
    entry: gtk4::SearchEntry,
    count: gtk4::Label,
    prev: gtk4::Button,
    next: gtk4::Button,
    close: gtk4::Button,
    view: RefCell<Option<glib::WeakRef<PageView>>>,
}

impl SearchBar {
    pub fn new() -> Self {
        let entry = gtk4::SearchEntry::builder()
            .placeholder_text(tr("Search in this PDF", "Rechercher dans ce PDF"))
            .width_request(280)
            .build();
        let count = gtk4::Label::builder().css_classes(["dim-label"]).width_chars(14).build();
        let icon = |name: &str, tip: &str| {
            gtk4::Button::builder().icon_name(name).tooltip_text(tip).has_frame(false).build()
        };
        let prev = icon("leafstack-up-symbolic", tr("Previous (Shift+Enter)", "Précédent (Maj+Entrée)"));
        let next = icon("leafstack-down-symbolic", tr("Next (Enter)", "Suivant (Entrée)"));
        let close = icon("leafstack-close-symbolic", tr("Close (Esc)", "Fermer (Échap)"));
        let root = gtk4::Box::builder().spacing(6).css_classes(["toc"]).visible(false).build();
        root.append(&entry);
        root.append(&count);
        root.append(&prev);
        root.append(&next);
        root.append(&close);
        Self { root, entry, count, prev, next, close, view: RefCell::default() }
    }

    pub fn connect(&self, app: &Rc<App>) {
        let run = |f: fn(&SearchBar)| {
            let a = Rc::downgrade(app);
            move || {
                if let Some(a) = a.upgrade() {
                    f(&a.search);
                }
            }
        };
        let f = run(|s| {
            if let Some(v) = s.view() {
                v.search(&s.entry.text());
                s.show_count();
            }
        });
        self.entry.connect_search_changed(move |_| f());
        let f = run(|s| s.step(true));
        self.entry.connect_activate(move |_| f());
        let f = run(|s| s.step(true));
        self.next.connect_clicked(move |_| f());
        let f = run(|s| s.step(false));
        self.prev.connect_clicked(move |_| f());
        let f = run(|s| s.hide());
        self.close.connect_clicked(move |_| f());
        let f = run(|s| s.hide());
        self.entry.connect_stop_search(move |_| f());
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let f = run(|s| s.step(false));
        keys.connect_key_pressed(move |_, key, _, m| {
            if key == gdk::Key::Return && m.contains(gdk::ModifierType::SHIFT_MASK) {
                f();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.entry.add_controller(keys);
    }

    fn view(&self) -> Option<PageView> {
        self.view.borrow().as_ref()?.upgrade()
    }

    pub fn open(&self, view: &PageView) {
        self.view.replace(Some(view.downgrade()));
        self.root.set_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        if !self.entry.text().is_empty() {
            view.search(&self.entry.text());
        }
        self.show_count();
    }

    /// Cherche un texte venu de la page.
    pub fn find(&self, view: &PageView, text: &str) {
        self.entry.set_text(text);
        self.open(view);
    }

    pub fn hide(&self) {
        self.root.set_visible(false);
        if let Some(v) = self.view() {
            v.search("");
            v.grab_focus();
        }
        self.view.replace(None);
    }

    /// Ferme la recherche si l'on passe à un autre PDF.
    pub fn follow(&self, view: Option<&PageView>) {
        if self.root.is_visible() && self.view().as_ref() != view {
            self.hide();
        }
    }

    pub fn step(&self, forward: bool) {
        if let Some(v) = self.view() {
            v.search_step(forward);
            self.show_count();
        }
    }

    pub fn show_count(&self) {
        let Some(v) = self.view() else { return };
        let (current, total, done) = v.search_state();
        self.count.set_text(&match (self.entry.text().is_empty(), total, done) {
            (true, ..) => String::new(),
            (_, 0, true) => tr("No results", "Aucun résultat").into(),
            (_, 0, false) => tr("Searching…", "Recherche…").into(),
            (_, n, done) => trf!("{} of {n}{}", "{} sur {n}{}", current + 1, if done { "" } else { "…" }),
        });
    }
}

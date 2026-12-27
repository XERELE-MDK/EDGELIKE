//! Zone de lecture : ne dessine et ne garde en mémoire que les pages proches.
use crate::lang::{tr, trf};
use crate::engine::{Hit, Link, Selection};
use crate::session::TabState;
use crate::mark::{Kind, Mark};
use crate::tools::{Tool, Tools};
use crate::worker::{Event, Handle};
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, graphene, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// Espace entre deux pages. Rien autour : une marge de la couleur du fond
/// épaissirait la barre latérale et la barre de titre à l'œil.
const GAP: f64 = 12.0;

pub(crate) mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PageView {
        pub sizes: RefCell<Vec<(f32, f32)>>,
        /// Haut de chaque page, en pixels.
        pub tops: RefCell<Vec<f64>>,
        pub zoom: Cell<f64>,
        pub textures: RefCell<HashMap<usize, (f32, gdk::Texture)>>,
        pub worker: RefCell<Option<Handle>>,
        pub adj: RefCell<Option<gtk4::Adjustment>>,
        /// Texte sélectionné et sa page.
        pub selection: RefCell<Option<(usize, Selection)>>,
        pub bar: RefCell<Option<gtk4::Popover>>,
        pub multi_click: Cell<bool>,
        /// À ajuster dès que les tailles sont connues, si la page dépasse.
        pub fit_when_ready: Cell<bool>,
        /// Zoom en cours : on étire les images, le rendu net attend la fin du geste.
        pub zooming: RefCell<Option<glib::SourceId>>,
        /// Pincement en cours : zoom et point de l'écran visé au départ.
        pub pinch: Cell<Option<(f64, (f64, f64))>>,
        pub links: RefCell<HashMap<usize, Vec<Link>>>,
        /// Positions quittées par un lien ou un saut de page.
        pub history: RefCell<Vec<(usize, f64)>>,
        pub on_find: RefCell<Option<Box<dyn Fn(&str)>>>,
        /// État enregistré, valable tant que `ready` est faux.
        pub saved: RefCell<TabState>,
        pub ready: Cell<bool>,
        /// Suivre la largeur disponible tant que le zoom n'a pas été choisi à la main.
        pub fit: Cell<bool>,
        pub awake: Cell<bool>,
        pub hits: RefCell<Vec<(usize, Hit)>>,
        pub hit: Cell<usize>,
        pub search_number: Cell<u32>,
        pub search_done: Cell<bool>,
        pub search_from: Cell<usize>,
        pub menu: RefCell<Option<gtk4::Popover>>,
        /// Ouverture impossible : nouvel essai au prochain affichage.
        pub error: RefCell<Option<String>>,
        pub outline: RefCell<Rc<Vec<(u32, u32, String)>>>,
        pub hadj: RefCell<Option<gtk4::Adjustment>>,
        pub idle: Cell<Duration>,
        pub events: RefCell<Option<async_channel::Sender<Event>>>,
        pub pending: RefCell<Vec<Mark>>,
        /// Couleur du surligneur.
        pub marker: Cell<u32>,
        pub on_mark: RefCell<Option<Box<dyn Fn(&Mark)>>>,
        pub tool: Cell<Tool>,
        pub tools: Cell<Tools>,
        /// Trait en cours : page et points.
        pub stroke: RefCell<Option<(usize, Vec<crate::mark::P>)>>,
        /// Surligneur parti d'un endroit sans texte : trait libre.
        pub free: Cell<bool>,
        /// Annotations pas encore dans l'image de la page ; vrai : déjà dans le PDF.
        pub drafts: RefCell<Vec<(Mark, bool)>>,
        /// Souris, pour montrer la gomme.
        pub pointer: Cell<Option<(f64, f64)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PageView {
        const NAME: &'static str = "LeafstackPageView";
        type Type = super::PageView;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for PageView {
        fn dispose(&self) {
            for p in [self.menu.take(), self.bar.take()].into_iter().flatten() {
                p.unparent();
            }
        }
    }

    impl WidgetImpl for PageView {
        fn measure(&self, o: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let sizes = self.sizes.borrow();
            let z = self.zoom.get();
            let n = if o == gtk4::Orientation::Horizontal {
                sizes.iter().map(|s| s.0 as f64 * z).fold(0.0, f64::max)
            } else {
                sizes.iter().map(|s| s.1 as f64 * z + GAP).sum::<f64>()
            };
            (n.ceil() as i32, n.ceil() as i32, -1, -1)
        }

        fn snapshot(&self, snap: &gtk4::Snapshot) {
            let view = self.obj();
            if let Some(e) = self.error.borrow().as_ref() {
                let text = trf!(
                    "Cannot open this PDF\n{}\n{e}\n\nIt will be tried again the next time you open this tab.", "Impossible d'ouvrir ce PDF\n{}\n{e}\n\nNouvel essai au prochain affichage de l'onglet.",
                    self.saved.borrow().path
                );
                let layout = view.create_pango_layout(Some(&text));
                layout.set_width((WidgetExt::width(&*view) - 80).max(100) * gtk4::pango::SCALE);
                layout.set_wrap(gtk4::pango::WrapMode::WordChar);
                snap.translate(&graphene::Point::new(40.0, 40.0));
                snap.append_layout(&layout, &WidgetExt::color(&*view));
                return;
            }
            let textures = self.textures.borrow();
            for i in view.pages_near(0.0) {
                let (x, y, w, h) = view.page_rect(i);
                let r = graphene::Rect::new(x as f32, y as f32, w as f32, h as f32);
                snap.append_color(&gdk::RGBA::WHITE, &r);
                if let Some((_, t)) = textures.get(&i) {
                    snap.append_texture(t, &r);
                }
            }
            view.pages_near(0.0).for_each(|i| view.draw_drafts(snap, i));
            let visible = view.pages_near(0.0);
            let hits = self.hits.borrow();
            let first = hits.partition_point(|h| h.0 < visible.start);
            for (i, (page, lines)) in hits.iter().enumerate().skip(first) {
                if *page >= visible.end {
                    break;
                }
                let (x, y, ..) = view.page_rect(*page);
                let z = self.zoom.get();
                let alpha = if i == self.hit.get() { 0.6 } else { 0.3 };
                for r in lines {
                    let [x0, y0, x1, y1] = r.map(|v| v as f64 * z);
                    let r = graphene::Rect::new(
                        (x + x0) as f32,
                        (y + y0) as f32,
                        (x1 - x0) as f32,
                        (y1 - y0) as f32,
                    );
                    snap.append_color(&gdk::RGBA::new(1.0, 0.5, 0.1, alpha), &r);
                }
            }
            if let Some((page, sel)) = self.selection.borrow().as_ref().filter(|s| visible.contains(&s.0)) {
                let (x, y, ..) = view.page_rect(*page);
                let z = self.zoom.get();
                let color = if self.tool.get() == Tool::Marker { self.marker.get() } else { 0x4a90ff };
                for r in &sel.rects {
                    let [x0, y0, x1, y1] = r.map(|v| v as f64 * z);
                    let r = graphene::Rect::new(
                        (x + x0) as f32,
                        (y + y0) as f32,
                        (x1 - x0) as f32,
                        (y1 - y0) as f32,
                    );
                    snap.append_color(&crate::colors::rgba(color, 0.4), &r);
                }
            }
            if let Some((x, y)) = self.pointer.get().filter(|_| self.tool.get() == Tool::Eraser) {
                let r = crate::draw::ERASER as f32;
                let circle = gtk4::gsk::PathBuilder::new();
                circle.add_circle(&graphene::Point::new(x as f32, y as f32), r);
                let circle = circle.to_path();
                snap.append_fill(&circle, gtk4::gsk::FillRule::Winding, &gdk::RGBA::new(1.0, 1.0, 1.0, 0.5));
                let line = gtk4::gsk::Stroke::new(1.5);
                snap.append_stroke(&circle, &line, &gdk::RGBA::new(0.1, 0.1, 0.1, 0.9));
            }
        }
    }
}

glib::wrapper! {
    pub struct PageView(ObjectSubclass<imp::PageView>) @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl PageView {
    /// Le PDF n'est ouvert que lorsque l'onglet est affiché pour la première fois.
    pub fn new(
        state: TabState,
        pending: Vec<Mark>,
        idle: Duration,
        events: async_channel::Sender<Event>,
        adj: gtk4::Adjustment,
        hadj: gtk4::Adjustment,
    ) -> Self {
        let view: Self = glib::Object::new();
        let s = view.imp();
        s.zoom.set(1.0);
        view.set_focusable(true);
        s.saved.replace(state);
        s.pending.replace(pending);
        s.idle.set(idle);
        s.events.replace(Some(events));
        view.connect_map(|v| v.wake());
        view.connect_unmap(|v| v.doze());
        for changed in ["value-changed", "changed"] {
            let v = view.downgrade();
            adj.connect_local(changed, false, move |_| {
                if let Some(v) = v.upgrade() {
                    v.hide_bar();
                    v.refresh();
                }
                None
            });
        }
        s.adj.replace(Some(adj));
        let v = view.downgrade();
        hadj.connect_page_size_notify(move |_| {
            // Pas pendant l'allocation de GTK : juste après.
            let v = v.clone();
            glib::idle_add_local_once(move || {
                if let Some(v) = v.upgrade() {
                    let s = v.imp();
                    if s.ready.get() && s.fit.get() && v.is_mapped() {
                        v.fit_width();
                    }
                }
            });
        });
        s.hadj.replace(Some(hadj));

        view.connect_input();
        view
    }

    fn wake(&self) {
        let s = self.imp();
        if s.error.take().is_some() {
            // Par exemple un disque externe rebranché depuis.
            if let Some(mut w) = s.worker.take() {
                w.close();
            }
        }
        if s.worker.borrow().is_none() {
            let Some(events) = s.events.borrow().clone() else { return };
            let worker = Handle::new(PathBuf::from(&s.saved.borrow().path), s.idle.get(), events);
            s.pending.borrow().iter().for_each(|m| worker.add(m.clone()));
            s.worker.replace(Some(worker));
        }
        self.refresh();
    }

    /// Onglet caché : plus de rendu, puis libération des images après le délai de veille.
    fn doze(&self) {
        let s = self.imp();
        self.hide_bar();
        if let Some(w) = s.worker.borrow().as_ref() {
            w.want(vec![]);
        }
        let v = self.downgrade();
        glib::timeout_add_local_once(s.idle.get(), move || {
            if let Some(v) = v.upgrade().filter(|v| !v.is_mapped()) {
                v.imp().textures.borrow_mut().clear();
            }
        });
    }

    pub fn state(&self) -> TabState {
        let s = self.imp();
        let mut state = s.saved.borrow().clone();
        if s.ready.get() {
            (state.page, state.offset) = self.position();
            state.zoom = if s.fit.get() { 0.0 } else { s.zoom.get() };
        }
        state
    }

    /// Page en haut de l'écran et position dans cette page, en hauteurs de page.
    pub fn position(&self) -> (usize, f64) {
        let s = self.imp();
        let value = s.adj.borrow().as_ref().map_or(0.0, |a| a.value());
        let tops = s.tops.borrow();
        let page = tops.partition_point(|t| *t <= value + 1.0).saturating_sub(1);
        let Some(top) = tops.get(page) else { return (0, 0.0) };
        // À un pixel près : GTK arrondit la position.
        (page, (value - top).max(0.0) / (s.sizes.borrow()[page].1 as f64 * s.zoom.get()))
    }

    /// Recalcule la position des pages en gardant `at` en haut de l'écran.
    fn layout_at(&self, (page, offset): (usize, f64)) {
        let s = self.imp();
        let zoom = s.zoom.get();
        let mut y = 0.0;
        let tops: Vec<f64> = s
            .sizes
            .borrow()
            .iter()
            .map(|p| {
                let top = y;
                y += p.1 as f64 * zoom + GAP;
                top
            })
            .collect();
        let page = page.min(tops.len().saturating_sub(1));
        let value = tops.get(page).map_or(0.0, |t| t + offset * s.sizes.borrow()[page].1 as f64 * zoom);
        s.tops.replace(tops);
        self.queue_resize();
        let adj = s.adj.borrow().clone();
        if let Some(adj) = adj {
            adj.set_upper(y.max(adj.page_size()));
            adj.set_value(value);
        }
        self.refresh();
    }

    pub(crate) fn page_rect(&self, i: usize) -> (f64, f64, f64, f64) {
        let s = self.imp();
        let (w, h) = s.sizes.borrow()[i];
        let z = s.zoom.get();
        let w = w as f64 * z;
        (((WidgetExt::width(self) as f64 - w) / 2.0).max(0.0).round(), s.tops.borrow()[i], w, h as f64 * z)
    }

    /// Pages visibles, élargies de `margin` hauteurs d'écran.
    fn pages_near(&self, margin: f64) -> std::ops::Range<usize> {
        let s = self.imp();
        let tops = s.tops.borrow();
        let adj = s.adj.borrow();
        let Some(adj) = adj.as_ref() else { return 0..0 };
        let extra = adj.page_size() * margin;
        let start = tops.partition_point(|t| *t <= adj.value() - extra).saturating_sub(1);
        let end = tops.partition_point(|t| *t < adj.value() + adj.page_size() + extra);
        start..end.max(start)
    }

    /// Demande les pages manquantes et libère celles qui sont loin.
    pub fn refresh(&self) {
        let s = self.imp();
        if !self.is_mapped() || s.tops.borrow().is_empty() {
            return;
        }
        let scale = (s.zoom.get() * WidgetExt::scale_factor(self) as f64) as f32;
        let visible = self.pages_near(0.0);
        let near = self.pages_near(0.5);
        let mut tex = s.textures.borrow_mut();
        tex.retain(|i, _| near.contains(i));
        let order = visible.clone().chain(near.filter(|i| !visible.contains(i)));
        let want =
            order.filter(|i| tex.get(i).is_none_or(|t| t.0 != scale)).map(|i| (i, scale)).collect();
        if let Some(w) = s.worker.borrow().as_ref() {
            if s.zooming.borrow().is_none() {
                w.want(want);
            }
        }
        self.queue_draw();
    }

    pub fn set_zoom(&self, zoom: f64) {
        let at = self.position();
        self.imp().fit.set(false);
        self.imp().zoom.set(zoom.clamp(0.2, 5.0));
        self.layout_at(at);
    }

    /// Position à l'écran d'un point de la vue, indépendante du défilement.
    pub fn on_screen(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let p = self.compute_point(&self.parent()?, &graphene::Point::new(x as f32, y as f32))?;
        Some((p.x() as f64, p.y() as f64))
    }

    /// Arrête l'élan d'un défilement au pavé tactile : il continuerait pendant le zoom.
    pub fn stop_glide(&self) {
        let scrolled = self.ancestor(gtk4::ScrolledWindow::static_type());
        if let Some(w) = scrolled.and_downcast::<gtk4::ScrolledWindow>() {
            w.set_kinetic_scrolling(false);
            w.set_kinetic_scrolling(true);
        }
    }

    /// Zoome en gardant immobile ce point de l'écran, sous la souris ou les doigts.
    ///
    /// Plusieurs zooms peuvent arriver avant que GTK ne replace la vue : tout est
    /// calculé depuis les barres de défilement, jamais depuis la taille affichée.
    pub fn zoom_at(&self, zoom: f64, (screen_x, screen_y): (f64, f64)) {
        let s = self.imp();
        let (adj, old) = (self.adjustment(), s.zoom.get());
        let new = zoom.clamp(0.2, 5.0);
        let Some(hadj) = s.hadj.borrow().clone() else { return };
        if s.tops.borrow().is_empty() || new == old {
            return;
        }
        self.hide_bar();
        let y = adj.value() + screen_y;
        let page = s.tops.borrow().partition_point(|t| *t <= y).saturating_sub(1);
        let top = s.tops.borrow()[page];
        let (width, height) = s.sizes.borrow()[page];
        let widest = s.sizes.borrow().iter().map(|p| p.0).fold(0.0, f32::max) as f64;
        let total = |z: f64| (widest * z).ceil().max(hadj.page_size());
        let left = |z: f64| ((total(z) - width as f64 * z) / 2.0).max(0.0);
        // Le point visé, en points PDF.
        let at_x = (hadj.value() + screen_x - left(old)) / old;
        let at_y = (y - top) / old;
        match s.zooming.take() {
            Some(t) => t.remove(),
            None => self.stop_glide(),
        }
        let v = self.downgrade();
        let done = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            if let Some(v) = v.upgrade() {
                v.imp().zooming.take();
                v.refresh();
            }
        });
        s.zooming.replace(Some(done));
        s.fit.set(false);
        s.zoom.set(new);
        self.layout_at((page, (at_y * new - screen_y) / (height as f64 * new)));
        hadj.set_upper(total(new));
        hadj.set_value(left(new) + at_x * new - screen_x);
    }

    /// Revient à « ajuster à la largeur » si la page dépasse, par exemple en vue split.
    pub fn fit_if_wide(&self) {
        let s = self.imp();
        let widest = s.sizes.borrow().iter().map(|p| p.0).fold(0.0, f32::max) as f64;
        let room = s.hadj.borrow().as_ref().map_or(0.0, |h| h.page_size());
        s.fit_when_ready.set(!s.ready.get());
        if s.ready.get() && room > 0.0 && widest * s.zoom.get() > room {
            self.fit_width();
        }
    }

    pub fn go_to(&self, page: usize) {
        self.jump(page, 0.0);
    }

    /// Saute à une position en retenant celle que l'on quitte (Alt+Gauche pour revenir).
    pub fn jump(&self, page: usize, offset: f64) {
        self.imp().history.borrow_mut().push(self.position());
        self.layout_at((page, offset));
    }

    pub fn go_back(&self) -> bool {
        let Some(at) = self.imp().history.borrow_mut().pop() else { return false };
        self.layout_at(at);
        true
    }

    pub fn set_tool(&self, tool: Tool) {
        self.imp().tool.set(tool);
        self.imp().stroke.replace(None);
        self.clear_selection();
    }

    pub fn set_tools(&self, t: Tools) {
        self.imp().tools.set(t);
    }

    pub fn on_find(&self, f: impl Fn(&str) + 'static) {
        self.imp().on_find.replace(Some(Box::new(f)));
    }

    pub fn path(&self) -> String {
        self.imp().saved.borrow().path.clone()
    }

    pub fn page_count(&self) -> usize {
        self.imp().sizes.borrow().len()
    }

    pub fn outline(&self) -> Rc<Vec<(u32, u32, String)>> {
        self.imp().outline.borrow().clone()
    }

    pub fn fit_width(&self) {
        let at = self.position();
        self.imp().fit.set(true);
        self.imp().zoom.set(self.fit_zoom());
        self.layout_at(at);
    }

    fn fit_zoom(&self) -> f64 {
        let s = self.imp();
        let widest = s.sizes.borrow().iter().map(|p| p.0).fold(1.0, f32::max) as f64;
        let width = s.hadj.borrow().as_ref().map_or(0.0, |h| h.page_size());
        ((width - 0.5) / widest).clamp(0.2, 1.6)
    }

    pub fn is_awake(&self) -> bool {
        self.imp().awake.get()
    }

    /// Premier affichage : zoom et position enregistrés, sinon ajustement à la largeur.
    fn restore(&self) {
        let s = self.imp();
        let saved = s.saved.borrow().clone();
        s.fit.set(saved.zoom <= 0.0);
        s.zoom.set(if saved.zoom > 0.0 { saved.zoom.clamp(0.2, 5.0) } else { self.fit_zoom() });
        self.layout_at((saved.page, saved.offset));
        s.ready.set(true);
        if s.fit_when_ready.take() {
            self.fit_if_wide();
        }
        s.pending.borrow_mut().clear();
    }

    pub fn zoom(&self) -> f64 {
        self.imp().zoom.get()
    }

    pub fn on_event(&self, event: Event) -> Option<String> {
        let s = self.imp();
        match event {
            Event::Sizes(total, from, sizes) => {
                let at = self.position();
                {
                    let mut all = s.sizes.borrow_mut();
                    all.truncate(from);
                    all.extend(sizes);
                    // Pages pas encore lues : on suppose la taille de la dernière connue.
                    let guess = all.last().copied().unwrap_or((595.0, 842.0));
                    all.resize(total, guess);
                }
                if s.ready.get() {
                    self.layout_at(at);
                }
                if from == 0 {
                    // La largeur n'est connue qu'une fois la fenêtre affichée.
                    self.add_tick_callback(|v, _| {
                        if WidgetExt::width(v) == 0 {
                            return glib::ControlFlow::Continue;
                        }
                        v.restore();
                        glib::ControlFlow::Break
                    });
                    return Some(format!("{total} pages"));
                }
            }
            Event::Page { page, scale, bitmap } => {
                if !s.links.borrow().contains_key(&page) {
                    // Entrée vide tout de suite : une seule demande par page.
                    s.links.borrow_mut().insert(page, vec![]);
                    if let Some(w) = s.worker.borrow().as_ref() {
                        w.links(page);
                    }
                }
                if self.pages_near(0.5).contains(&page) {
                    let stride = bitmap.width as usize * 3;
                    let t = gdk::MemoryTexture::new(
                        bitmap.width as i32,
                        bitmap.height as i32,
                        gdk::MemoryFormat::R8g8b8,
                        &glib::Bytes::from_owned(bitmap.rgb),
                        stride,
                    );
                    s.textures.borrow_mut().insert(page, (scale, t.upcast()));
                    // L'image contient maintenant ce qui a été enregistré avant elle.
                    s.drafts.borrow_mut().retain(|(m, done)| m.page != page || !done);
                    self.queue_draw();
                }
            }
            Event::Added(marks) => {
                let Some(page) = marks.first().map(|m| m.page) else { return None };
                for (d, done) in s.drafts.borrow_mut().iter_mut() {
                    *done |= marks.iter().any(|m| m.id == d.id);
                }
                self.renew(page);
                if marks.iter().any(|m| matches!(m.kind, Kind::Highlight { .. })) {
                    return Some(trf!("Page {}: highlight saved", "Page {} : surlignage enregistré", page + 1));
                }
            }
            Event::Undone(page, ids) => {
                s.drafts.borrow_mut().retain(|(m, _)| !ids.contains(&m.id));
                self.renew(page);
                return Some(trf!("Page {}: change undone", "Page {} : modification annulée", page + 1));
            }
            Event::Selected(page, found, done) => return self.selected(page, found, done),
            Event::Links(page, links) => {
                s.links.borrow_mut().insert(page, links);
            }
            Event::Outline(items) => {
                s.outline.replace(Rc::new(items));
            }
            Event::Awake(on) => s.awake.set(on),
            Event::Hits(n, page, rects) if n == s.search_number.get() => self.add_hits(page, rects),
            Event::SearchDone(n) if n == s.search_number.get() => s.search_done.set(true),
            Event::Hits(..) | Event::SearchDone(_) => {}
            Event::MarkAt(page, at, kind) => self.mark_menu(page, at, kind),
            Event::Deleted(page) => {
                self.renew(page);
                if s.tool.get() != Tool::Eraser {
                    return Some(trf!("Page {}: annotation removed", "Page {} : annotation supprimée", page + 1));
                }
            }
            Event::Failed(e) if s.sizes.borrow().is_empty() => {
                s.error.replace(Some(e.clone()));
                self.queue_draw();
                return Some(e);
            }
            Event::Refused(marks, e) => {
                s.drafts.borrow_mut().retain(|(d, _)| !marks.iter().any(|m| m.id == d.id));
                self.queue_draw();
                return Some(e);
            }
            Event::Failed(e) => return Some(e),
        }
        None
    }

    /// Page sous un point de l'écran, et position dans cette page en points PDF.
    pub(crate) fn locate(&self, x: f64, y: f64) -> Option<(usize, (f32, f32))> {
        self.pages_near(0.0).find_map(|i| {
            let (px, py, _, h) = self.page_rect(i);
            let z = self.zoom();
            (y >= py && y <= py + h).then(|| (i, (((x - px) / z) as f32, ((y - py) / z) as f32)))
        })
    }

    /// Redemande l'image d'une page modifiée ; l'ancienne reste affichée en attendant.
    fn renew(&self, page: usize) {
        if let Some(t) = self.imp().textures.borrow_mut().get_mut(&page) {
            t.0 = 0.0;
        }
        self.refresh();
    }

    fn mark_menu(&self, page: usize, at: (f32, f32), kind: u8) {
        let what = ["", tr("Remove highlight", "Supprimer le surlignage"), tr("Remove drawing", "Supprimer le dessin"), tr("Remove text", "Supprimer le texte")];
        let text = what[usize::from(kind).min(3)];
        let button = gtk4::Button::builder().label(text).has_frame(false).build();
        let (px, py, ..) = self.page_rect(page);
        let z = self.zoom();
        let pop = self.popover(&button, px + at.0 as f64 * z, py + at.1 as f64 * z);
        let (v, p) = (self.downgrade(), pop.downgrade());
        button.connect_clicked(move |_| {
            p.upgrade().inspect(|p| p.popdown());
            if let Some(v) = v.upgrade() {
                if let Some(w) = v.imp().worker.borrow().as_ref() {
                    w.delete_at(page, at);
                }
            }
        });
        pop.popup();
    }

    /// Menu ou éditeur posé sur la page ; un seul à la fois.
    pub(crate) fn popover(&self, child: &impl IsA<gtk4::Widget>, x: f64, y: f64) -> gtk4::Popover {
        let pop = gtk4::Popover::builder().child(child).build();
        pop.set_parent(self);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        let v = self.downgrade();
        pop.connect_closed(move |_| {
            let v = v.clone();
            glib::idle_add_local_once(move || {
                if let Some(p) = v.upgrade().and_then(|v| v.imp().menu.take()) {
                    p.unparent();
                }
            });
        });
        if let Some(old) = self.imp().menu.replace(Some(pop.clone())) {
            old.unparent();
        }
        pop
    }

    // ---------- Recherche ----------

    /// Lance une recherche depuis la page affichée ; un texte vide efface tout.
    pub fn search(&self, needle: &str) {
        let s = self.imp();
        let needle = needle.trim();
        let number = s.search_number.get() + 1;
        s.search_number.set(number);
        s.hits.borrow_mut().clear();
        s.hit.set(0);
        s.search_done.set(needle.is_empty());
        let (from, total) = (self.position().0, self.page_count());
        s.search_from.set(from);
        if let Some(w) = s.worker.borrow().as_ref() {
            w.search(number, needle, (from..total).chain(0..from.min(total)).collect());
        }
        self.queue_draw();
    }

    /// Résultat courant, total, recherche terminée.
    pub fn search_state(&self) -> (usize, usize, bool) {
        let s = self.imp();
        (s.hit.get(), s.hits.borrow().len(), s.search_done.get())
    }

    pub fn search_step(&self, forward: bool) {
        let s = self.imp();
        let n = s.hits.borrow().len();
        if n > 0 {
            s.hit.set((s.hit.get() + if forward { 1 } else { n - 1 }) % n);
            self.show_hit();
        }
    }

    /// Amène le résultat courant au tiers haut de l'écran, s'il n'est pas déjà visible.
    fn show_hit(&self) {
        let s = self.imp();
        let found = s.hits.borrow().get(s.hit.get()).and_then(|(p, h)| Some((*p, *h.first()?)));
        let Some((page, r)) = found else { return };
        let (adj, z) = (self.adjustment(), s.zoom.get());
        let y = s.tops.borrow()[page] + r[1] as f64 * z;
        let bottom = y + (r[3] - r[1]) as f64 * z;
        if y < adj.value() || bottom > adj.value() + adj.page_size() {
            adj.set_value(y - adj.page_size() / 3.0);
        }
        if let Some(h) = s.hadj.borrow().as_ref() {
            let (px, ..) = self.page_rect(page);
            let x = px + r[0] as f64 * z;
            if x < h.value() || px + r[2] as f64 * z > h.value() + h.page_size() {
                h.set_value(x - h.page_size() / 3.0);
            }
        }
        self.queue_draw();
    }

    fn add_hits(&self, page: usize, rects: Vec<Hit>) {
        let s = self.imp();
        let first = {
            let mut hits = s.hits.borrow_mut();
            let at = hits.partition_point(|h| h.0 < page);
            let n = rects.len();
            let first = hits.is_empty();
            hits.splice(at..at, rects.into_iter().map(|r| (page, r)));
            // Les pages du début arrivent en dernier : garder le même résultat courant.
            if !first && at <= s.hit.get() {
                s.hit.set(s.hit.get() + n);
            }
            first
        };
        if first {
            self.show_hit();
        }
        self.queue_draw();
    }

    pub fn adjustment(&self) -> gtk4::Adjustment {
        self.imp().adj.borrow().clone().unwrap_or_default()
    }

    pub fn visible_ready(&self) -> bool {
        let t = self.imp().textures.borrow();
        self.pages_near(0.0).all(|i| t.contains_key(&i))
    }

    pub fn set_marker(&self, rgb: u32) {
        self.imp().marker.set(rgb);
    }

    pub fn on_mark(&self, f: impl Fn(&Mark) + 'static) {
        self.imp().on_mark.replace(Some(Box::new(f)));
    }

    pub fn close(&self) {
        self.imp().events.take();
        if let Some(mut w) = self.imp().worker.take() {
            w.close();
        }
    }
}

pub fn new_id() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("leafstack-{:x}-{:x}", now.as_nanos(), std::process::id())
}

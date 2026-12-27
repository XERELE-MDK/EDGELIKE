//! Zone de lecture : ne dessine et ne garde en mémoire que les pages proches.
use crate::engine::Hit;
use crate::session::TabState;
use crate::worker::{Event, Handle, Highlight};
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, graphene, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const GAP: f64 = 12.0;

mod imp {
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
        pub drag: Cell<Option<(f64, f64, f64, f64)>>,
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
        pub pending: RefCell<Vec<Highlight>>,
        /// Couleur du surligneur.
        pub marker: Cell<u32>,
        pub on_highlight: RefCell<Option<Box<dyn Fn(&Highlight)>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PageView {
        const NAME: &'static str = "EdgelikePageView";
        type Type = super::PageView;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for PageView {
        fn dispose(&self) {
            if let Some(p) = self.menu.take() {
                p.unparent();
            }
        }
    }

    impl WidgetImpl for PageView {
        fn measure(&self, o: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let sizes = self.sizes.borrow();
            let z = self.zoom.get();
            let n = if o == gtk4::Orientation::Horizontal {
                sizes.iter().map(|s| s.0 as f64 * z).fold(0.0, f64::max) + 2.0 * GAP
            } else {
                GAP + sizes.iter().map(|s| s.1 as f64 * z + GAP).sum::<f64>()
            };
            (n.ceil() as i32, n.ceil() as i32, -1, -1)
        }

        fn snapshot(&self, snap: &gtk4::Snapshot) {
            let view = self.obj();
            if let Some(e) = self.error.borrow().as_ref() {
                let text = format!(
                    "Impossible d'ouvrir ce PDF\n{}\n{e}\n\nNouvel essai au prochain affichage de l'onglet.",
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
            if let Some((x0, y0, x1, y1)) = self.drag.get() {
                let r = graphene::Rect::new(
                    x0.min(x1) as f32,
                    y0.min(y1) as f32,
                    (x1 - x0).abs() as f32,
                    (y1 - y0).abs() as f32,
                );
                snap.append_color(&crate::colors::rgba(self.marker.get(), 0.35), &r);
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
        pending: Vec<Highlight>,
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

        let drag = gtk4::GestureDrag::new();
        let v = view.downgrade();
        drag.connect_drag_update(move |g, dx, dy| {
            if let (Some(v), Some((x, y))) = (v.upgrade(), g.start_point()) {
                v.imp().drag.set(Some((x, y, x + dx, y + dy)));
                v.queue_draw();
            }
        });
        let v = view.downgrade();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(v) = v.upgrade() {
                if let Some(d) = v.imp().drag.take() {
                    v.highlight(d);
                }
                v.queue_draw();
            }
        });
        view.add_controller(drag);
        let right = gtk4::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let v = view.downgrade();
        right.connect_pressed(move |_, _, x, y| {
            if let Some(v) = v.upgrade() {
                if let (Some((page, at)), Some(w)) = (v.locate(x, y), v.imp().worker.borrow().as_ref()) {
                    w.probe(page, at);
                }
            }
        });
        view.add_controller(right);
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
            s.pending.borrow().iter().for_each(|h| worker.highlight(h.clone()));
            s.worker.replace(Some(worker));
        }
        self.refresh();
    }

    /// Onglet caché : plus de rendu, puis libération des images après le délai de veille.
    fn doze(&self) {
        let s = self.imp();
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
        let mut y = GAP;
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

    fn page_rect(&self, i: usize) -> (f64, f64, f64, f64) {
        let s = self.imp();
        let (w, h) = s.sizes.borrow()[i];
        let z = s.zoom.get();
        let w = w as f64 * z;
        (((WidgetExt::width(self) as f64 - w) / 2.0).max(GAP).round(), s.tops.borrow()[i], w, h as f64 * z)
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
            w.want(want);
        }
        self.queue_draw();
    }

    pub fn set_zoom(&self, zoom: f64) {
        let at = self.position();
        self.imp().fit.set(false);
        self.imp().zoom.set(zoom.clamp(0.2, 5.0));
        self.layout_at(at);
    }

    pub fn go_to(&self, page: usize) {
        self.layout_at((page, 0.0));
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
        ((width - 2.0 * GAP - 1.0) / widest).clamp(0.2, 1.6)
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
                    self.queue_draw();
                }
            }
            Event::Highlighted(Highlight { page, .. }) => {
                // Garder l'ancienne image à l'écran, mais la marquer périmée.
                if let Some(t) = s.textures.borrow_mut().get_mut(&page) {
                    t.0 = 0.0;
                }
                self.refresh();
                return Some(format!("Page {} : surlignage enregistré", page + 1));
            }
            Event::Outline(items) => {
                s.outline.replace(Rc::new(items));
            }
            Event::Awake(on) => s.awake.set(on),
            Event::Hits(n, page, rects) if n == s.search_number.get() => self.add_hits(page, rects),
            Event::SearchDone(n) if n == s.search_number.get() => s.search_done.set(true),
            Event::Hits(..) | Event::SearchDone(_) => {}
            Event::HighlightAt(page, at) => self.highlight_menu(page, at),
            Event::Deleted(page) => {
                if let Some(t) = s.textures.borrow_mut().get_mut(&page) {
                    t.0 = 0.0;
                }
                self.refresh();
                return Some(format!("Page {} : surlignage supprimé", page + 1));
            }
            Event::Failed(e) if s.sizes.borrow().is_empty() => {
                s.error.replace(Some(e.clone()));
                self.queue_draw();
                return Some(e);
            }
            Event::Refused(_, e) | Event::Failed(e) => return Some(e),
        }
        None
    }

    fn highlight(&self, (x0, y0, x1, y1): (f64, f64, f64, f64)) {
        if (x1 - x0).hypot(y1 - y0) < 4.0 {
            return;
        }
        let hit = self.locate(x0, y0);
        if let (Some((page, _)), Some(w)) = (hit, self.imp().worker.borrow().as_ref()) {
            let (px, py, _, _) = self.page_rect(page);
            let z = self.zoom();
            let at = |x: f64, y: f64| (((x - px) / z) as f32, ((y - py) / z) as f32);
            let h = Highlight { id: new_id(), page, from: at(x0, y0), to: at(x1, y1), color: self.imp().marker.get() };
            if let Some(f) = self.imp().on_highlight.borrow().as_ref() {
                f(&h);
            }
            w.highlight(h);
        }
    }

    /// Page sous un point de l'écran, et position dans cette page en points PDF.
    fn locate(&self, x: f64, y: f64) -> Option<(usize, (f32, f32))> {
        self.pages_near(0.0).find_map(|i| {
            let (px, py, _, h) = self.page_rect(i);
            let z = self.zoom();
            (y >= py && y <= py + h).then(|| (i, (((x - px) / z) as f32, ((y - py) / z) as f32)))
        })
    }

    fn highlight_menu(&self, page: usize, at: (f32, f32)) {
        let button = gtk4::Button::builder().label("Supprimer le surlignage").has_frame(false).build();
        let pop = gtk4::Popover::builder().child(&button).build();
        pop.set_parent(self);
        let (px, py, ..) = self.page_rect(page);
        let z = self.zoom();
        let (x, y) = (px + at.0 as f64 * z, py + at.1 as f64 * z);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        let (v, p) = (self.downgrade(), pop.downgrade());
        button.connect_clicked(move |_| {
            p.upgrade().inspect(|p| p.popdown());
            if let Some(v) = v.upgrade() {
                if let Some(w) = v.imp().worker.borrow().as_ref() {
                    w.delete_highlight(page, at);
                }
            }
        });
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
        pop.popup();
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

    pub fn on_highlight(&self, f: impl Fn(&Highlight) + 'static) {
        self.imp().on_highlight.replace(Some(Box::new(f)));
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
    format!("edgelike-{:x}-{:x}", now.as_nanos(), std::process::id())
}

//! Dessin à main levée, gomme et texte dans la page.
use crate::lang::tr;
use crate::colors::rgba;
use crate::mark::{Kind, Mark, P, smooth};
use crate::tools::Tool;
use crate::view::{PageView, new_id};
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, graphene, gsk, pango, prelude::*};

/// Rayon de la gomme, en pixels.
pub const ERASER: f64 = 7.0;
const FONT: &str = "Helvetica, Nimbus Sans, Liberation Sans, Arial, sans-serif";

/// Trait arrondi, lissé par le milieu de ses points. `at` : coin de la page à l'écran.
pub fn draw_ink(snap: &gtk4::Snapshot, points: &[P], width: f32, color: &gdk::RGBA, at: P, z: f32) {
    let Some(first) = points.first() else { return };
    let on = |p: &P| (at.0 + p.0 * z, at.1 + p.1 * z);
    let path = gsk::PathBuilder::new();
    let (x, y) = on(first);
    path.move_to(x, y);
    for w in points.windows(2) {
        let (a, b) = (on(&w[0]), on(&w[1]));
        path.quad_to(a.0, a.1, (a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    }
    let (x, y) = on(&points[points.len() - 1]);
    // Un simple point est un trait minuscule, que ses bouts ronds rendent visible.
    path.line_to(x + 0.01, y);
    let stroke = gsk::Stroke::new((width * z).max(0.5));
    stroke.set_line_cap(gsk::LineCap::Round);
    stroke.set_line_join(gsk::LineJoin::Round);
    snap.append_stroke(&path.to_path(), &stroke, color);
}

impl PageView {
    fn text_layout(&self, text: &str, font: f32) -> pango::Layout {
        let layout = self.create_pango_layout(Some(text));
        let mut d = pango::FontDescription::from_string(FONT);
        d.set_absolute_size(font as f64 * pango::SCALE as f64);
        layout.set_font_description(Some(&d));
        layout
    }

    /// Dessine ce qui n'est pas encore dans l'image de la page.
    pub(crate) fn draw_drafts(&self, snap: &gtk4::Snapshot, page: usize) {
        let s = self.imp();
        let (px, py, w, h) = self.page_rect(page);
        let (at, z) = ((px as f32, py as f32), self.zoom() as f32);
        let ink = |points: &[P], width: f32, marker: bool, color: u32| {
            draw_ink(snap, points, width, &rgba(color, if marker { 0.45 } else { 1.0 }), at, z);
        };
        snap.push_clip(&graphene::Rect::new(at.0, at.1, w as f32, h as f32));
        for (m, _) in s.drafts.borrow().iter().filter(|(m, _)| m.page == page) {
            match &m.kind {
                Kind::Ink { points, width, marker } => ink(points, *width, *marker, m.color),
                Kind::Text { at: p, font, text, .. } => {
                    snap.save();
                    snap.translate(&graphene::Point::new(at.0 + p.0 * z, at.1 + p.1 * z));
                    snap.append_layout(&self.text_layout(text, font * z), &rgba(m.color, 1.0));
                    snap.restore();
                }
                Kind::Highlight { .. } => {}
            }
        }
        if let Some((_, points)) = s.stroke.borrow().as_ref().filter(|(p, _)| *p == page) {
            let t = s.tools.get();
            match s.tool.get() {
                Tool::Pen => ink(points, t.pen_width as f32 / 10.0, false, t.pen),
                Tool::Marker if s.free.get() => {
                    ink(points, t.marker_width as f32 / 10.0, true, s.marker.get());
                }
                _ => {}
            }
        }
        snap.pop();
    }

    /// Point de l'écran en points de cette page, sans en sortir.
    fn on_page(&self, page: usize, x: f64, y: f64) -> P {
        let (px, py, w, h) = self.page_rect(page);
        let z = self.zoom();
        (((x - px).clamp(0.0, w) / z) as f32, ((y - py).clamp(0.0, h) / z) as f32)
    }

    pub(crate) fn stroke_begin(&self, x: f64, y: f64) {
        let s = self.imp();
        s.free.set(false);
        let page = self.locate(x, y).map(|(page, _)| page);
        s.stroke.replace(page.map(|page| (page, vec![self.on_page(page, x, y)])));
        self.stroke_to(x, y);
    }

    pub(crate) fn stroke_to(&self, x: f64, y: f64) {
        let s = self.imp();
        let Some(page) = s.stroke.borrow().as_ref().map(|t| t.0) else { return };
        let p = self.on_page(page, x, y);
        let mut last = p;
        if let Some((_, points)) = s.stroke.borrow_mut().as_mut() {
            last = points.last().copied().unwrap_or(p);
            points.push(p);
        }
        if s.tool.get() == Tool::Eraser {
            if let Some(w) = s.worker.borrow().as_ref() {
                w.erase(page, vec![last, p], (ERASER / self.zoom()) as f32);
            }
        }
        self.queue_draw();
    }

    /// Fin du trait : il devient une annotation.
    pub(crate) fn stroke_end(&self, marker: bool) {
        let s = self.imp();
        let Some((page, raw)) = s.stroke.take() else { return };
        let t = s.tools.get();
        let (color, width) =
            if marker { (s.marker.get(), t.marker_width) } else { (t.pen, t.pen_width) };
        let kind = Kind::Ink { points: smooth(&raw), width: width as f32 / 10.0, marker };
        self.add_mark(Mark { id: new_id(), page, color, kind });
    }

    /// Note l'annotation dans le journal, puis l'envoie au PDF.
    pub(crate) fn add_mark(&self, m: Mark) {
        let s = self.imp();
        if let Some(f) = s.on_mark.borrow().as_ref() {
            f(&m);
        }
        if let Some(w) = s.worker.borrow().as_ref() {
            w.add(m.clone());
        }
        s.drafts.borrow_mut().push((m, false));
        self.queue_draw();
    }

    // ---------- Texte ----------

    /// Ouvre l'éditeur là où l'on a cliqué.
    pub(crate) fn write_at(&self, x: f64, y: f64) {
        let Some((page, at)) = self.locate(x, y) else { return };
        let t = self.imp().tools.get();
        let font = t.text_size as f32 / 10.0;
        let entry = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(6)
            .bottom_margin(6)
            .left_margin(8)
            .right_margin(8)
            .css_classes(["note"])
            .build();
        let hint = gtk4::Label::builder()
            .label(tr("Ctrl+Enter to add, Esc to cancel", "Ctrl+Entrée pour ajouter, Échap pour annuler"))
            .css_classes(["dim-label"])
            .hexpand(true)
            .xalign(0.0)
            .build();
        let ok = gtk4::Button::with_label(tr("Add", "Ajouter"));
        let foot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        foot.append(&hint);
        foot.append(&ok);
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        // Taille fixe : une bulle qui grandit pendant la frappe peut être fermée par l'écran.
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .height_request(120)
            .width_request(340)
            .child(&entry)
            .build();
        content.append(&scroll);
        content.append(&foot);
        let pop = self.popover(&content, x, y);
        let cancelled = std::rc::Rc::new(std::cell::Cell::new(false));
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let (p, c) = (pop.downgrade(), cancelled.clone());
        keys.connect_key_pressed(move |_, key, _, m| {
            let enter = key == gdk::Key::Return || key == gdk::Key::KP_Enter;
            c.set(key == gdk::Key::Escape);
            if c.get() || (enter && m.contains(gdk::ModifierType::CONTROL_MASK)) {
                p.upgrade().inspect(|p| p.popdown());
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        entry.add_controller(keys);
        let p = pop.downgrade();
        ok.connect_clicked(move |_| {
            p.upgrade().inspect(|p| p.popdown());
        });
        // Un clic ailleurs valide aussi : rien de ce qui est tapé ne se perd.
        let (v, e) = (self.downgrade(), entry.clone());
        pop.connect_closed(move |_| {
            let b = e.buffer();
            let text = b.text(&b.start_iter(), &b.end_iter(), false);
            if let Some(v) = v.upgrade().filter(|_| !cancelled.get() && !text.trim().is_empty()) {
                v.add_text(page, at, font, t.text, text.trim_end());
            }
        });
        pop.popup();
        entry.grab_focus();
    }

    fn add_text(&self, page: usize, at: P, font: f32, color: u32, text: &str) {
        let (width, height) = self.imp().sizes.borrow()[page];
        // La première ligne se pose à la hauteur du clic, sans sortir de la page.
        let x = at.0.min(width - 2.0 * font).max(0.0);
        let layout = self.text_layout(&text.replace('\t', "    "), font);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_width(((width - x - 6.0).max(font) * pango::SCALE as f32) as i32);
        // Retours à la ligne fixés ici : le PDF se lira pareil dans tous les logiciels.
        let all = layout.text();
        let mut lines: Vec<&str> = vec![];
        for i in 0..layout.line_count() {
            if let Some(l) = layout.line_readonly(i) {
                let from = l.start_index() as usize;
                lines.push(all[from..from + l.length() as usize].trim_end());
            }
        }
        let size = (
            layout.pixel_size().0 as f32 * 1.06 + 6.0,
            lines.len() as f32 * font * LINE + font * 0.4,
        );
        let y = (at.1 - font * 0.6).min(height - size.1).max(0.0);
        let kind = Kind::Text { at: (x, y), size, font, text: lines.join("\n") };
        self.add_mark(Mark { id: new_id(), page, color, kind });
    }
}

/// Interligne des textes écrits par MuPDF, en tailles de police.
const LINE: f32 = 1.2;

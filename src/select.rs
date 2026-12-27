//! Souris et clavier dans la page : sélection de texte, barre d'actions, liens.
use crate::lang::{tr, trf};
use crate::colors::{self, MARKERS};
use crate::engine::{Link, Selection, Unit};
use crate::view::{PageView, new_id};
use crate::mark::{Kind, Mark};
use crate::tools::Tool;
use crate::worker::Select;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, prelude::*};

/// Geste en cours ; en dessous de cette distance, c'est un simple clic.
const CLICK: f64 = 4.0;

impl PageView {
    pub(crate) fn connect_input(&self) {
        let drag = gtk4::GestureDrag::new();
        let v = self.downgrade();
        drag.connect_drag_begin(move |_, x, y| {
            let Some(v) = v.upgrade() else { return };
            if matches!(v.imp().tool.get(), Tool::Marker | Tool::Pen | Tool::Eraser) {
                v.stroke_begin(x, y);
            }
        });
        let v = self.downgrade();
        drag.connect_drag_update(move |g, dx, dy| {
            let (Some(v), Some((x, y))) = (v.upgrade(), g.start_point()) else { return };
            let tool = v.imp().tool.get();
            if matches!(tool, Tool::Marker | Tool::Pen | Tool::Eraser) {
                v.stroke_to(x + dx, y + dy);
            }
            if matches!(tool, Tool::Select | Tool::Marker) && dx.hypot(dy) >= CLICK {
                v.select_between((x, y), (x + dx, y + dy), Unit::Char, false);
            }
        });
        let v = self.downgrade();
        drag.connect_drag_end(move |g, dx, dy| {
            let (Some(v), Some((x, y))) = (v.upgrade(), g.start_point()) else { return };
            let moved = dx.hypot(dy) >= CLICK;
            let multi = v.imp().multi_click.take();
            match v.imp().tool.get() {
                Tool::Pen => v.stroke_end(false),
                Tool::Eraser => {
                    v.imp().stroke.replace(None);
                }
                Tool::Text => v.write_at(x + dx, y + dy),
                Tool::Select | Tool::Marker if moved => {
                    v.select_between((x, y), (x + dx, y + dy), Unit::Char, true);
                }
                tool => {
                    v.imp().stroke.replace(None);
                    if !multi {
                        v.clear_selection();
                        if let Some(l) = v.link_at(x, y).filter(|_| tool == Tool::Select) {
                            v.follow(&l);
                        }
                    }
                }
            }
        });
        self.add_controller(drag);

        let click = gtk4::GestureClick::new();
        let v = self.downgrade();
        click.connect_pressed(move |_, n, x, y| {
            let Some(v) = v.upgrade() else { return };
            v.grab_focus();
            v.hide_bar();
            let text = matches!(v.imp().tool.get(), Tool::Select | Tool::Marker);
            v.imp().multi_click.set(n > 1);
            if n > 1 && text {
                let unit = if n == 2 { Unit::Word } else { Unit::Line };
                v.select_between((x, y), (x, y), unit, true);
            }
        });
        self.add_controller(click);

        let right = gtk4::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let v = self.downgrade();
        right.connect_pressed(move |_, _, x, y| {
            let Some(v) = v.upgrade() else { return };
            if let (Some((page, at)), Some(w)) = (v.locate(x, y), v.imp().worker.borrow().as_ref()) {
                w.probe(page, at);
            }
        });
        self.add_controller(right);

        let motion = gtk4::EventControllerMotion::new();
        let v = self.downgrade();
        motion.connect_motion(move |_, x, y| {
            v.upgrade().inspect(|v| v.show_pointer(x, y));
        });
        let v = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(v) = v.upgrade() {
                v.imp().pointer.set(None);
                v.queue_draw();
            }
        });
        self.add_controller(motion);

        // Position de la souris, que l'événement de molette ne donne pas.
        let at = std::rc::Rc::new(std::cell::Cell::new((0.0, 0.0)));
        let place = at.clone();
        let track = gtk4::EventControllerMotion::new();
        let v = self.downgrade();
        track.connect_motion(move |_, x, y| {
            v.upgrade().and_then(|v| v.on_screen(x, y)).inspect(|p| place.set(*p));
        });
        self.add_controller(track);
        // Avant le défilement de GTK, et sur les deux axes : pendant un zoom, rien ne défile.
        let wheel = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
        wheel.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let v = self.downgrade();
        wheel.connect_scroll(move |c, _, dy| {
            let Some(v) = v.upgrade() else { return glib::Propagation::Proceed };
            if v.imp().pinch.get().is_some() {
                return glib::Propagation::Stop;
            }
            if !c.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            // Une molette compte en crans, un pavé tactile en pixels.
            let step = if c.unit() == gdk::ScrollUnit::Surface { dy * 0.005 } else { dy * 0.1 };
            v.zoom_at(v.zoom() * (-step).exp(), at.get());
            glib::Propagation::Stop
        });
        self.add_controller(wheel);

        // Pincement à deux doigts, sur pavé tactile ou écran tactile.
        let pinch = gtk4::GestureZoom::new();
        pinch.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let v = self.downgrade();
        pinch.connect_begin(move |g, _| {
            let Some(v) = v.upgrade() else { return };
            let center = g.bounding_box_center().and_then(|(x, y)| v.on_screen(x, y));
            // Le point visé reste celui du départ, même si les doigts glissent un peu.
            v.imp().pinch.set(center.map(|c| (v.zoom(), c)));
            v.stop_glide();
        });
        let v = self.downgrade();
        pinch.connect_scale_changed(move |_, scale| {
            let Some(v) = v.upgrade() else { return };
            if let Some((zoom, at)) = v.imp().pinch.get() {
                v.zoom_at(zoom * scale, at);
            }
        });
        let v = self.downgrade();
        pinch.connect_end(move |_, _| {
            v.upgrade().inspect(|v| v.imp().pinch.set(None));
        });
        self.add_controller(pinch);

        let keys = gtk4::EventControllerKey::new();
        let v = self.downgrade();
        keys.connect_key_pressed(move |_, key, _, m| {
            let Some(v) = v.upgrade() else { return glib::Propagation::Proceed };
            if v.key(key, m) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.add_controller(keys);
    }

    fn key(&self, key: gdk::Key, m: gdk::ModifierType) -> bool {
        let adj = self.adjustment();
        let page = adj.page_size() * 0.9;
        let shift = m.contains(gdk::ModifierType::SHIFT_MASK);
        if m.contains(gdk::ModifierType::ALT_MASK) {
            return key == gdk::Key::Left && self.go_back();
        }
        let to = match key {
            gdk::Key::Down => adj.value() + 60.0,
            gdk::Key::Up => adj.value() - 60.0,
            gdk::Key::space if shift => adj.value() - page,
            gdk::Key::space => adj.value() + page,
            gdk::Key::Home => 0.0,
            gdk::Key::End => adj.upper(),
            gdk::Key::Escape if self.imp().selection.borrow().is_some() => {
                self.clear_selection();
                return true;
            }
            _ => return false,
        };
        adj.set_value(to);
        true
    }

    // ---------- Sélection ----------

    fn select_between(&self, a: (f64, f64), b: (f64, f64), unit: Unit, done: bool) {
        let Some((page, from)) = self.locate(a.0, a.1) else { return };
        // L'arrivée est mesurée depuis la même page, même si la souris en est sortie.
        let (px, py, ..) = self.page_rect(page);
        let z = self.zoom();
        let to = (((b.0 - px) / z) as f32, ((b.1 - py) / z) as f32);
        if let Some(w) = self.imp().worker.borrow().as_ref() {
            w.select(Select { page, from, to, unit, done });
        }
    }

    pub(crate) fn selected(&self, page: usize, s: Option<Selection>, done: bool) -> Option<String> {
        let none = s.is_none();
        self.imp().free.set(none);
        self.imp().selection.replace(s.map(|s| (page, s)));
        self.queue_draw();
        if !done {
            return None;
        }
        if none && self.imp().tool.get() == Tool::Marker {
            // Pas de texte ici (scan, schéma) : surligneur libre.
            self.stroke_end(true);
            return None;
        }
        self.imp().stroke.replace(None);
        if none {
            return Some(tr("no text here", "aucun texte à cet endroit").into());
        }
        if self.imp().tool.get() == Tool::Marker {
            self.highlight_selection(self.imp().marker.get());
        } else {
            self.show_bar();
        }
        None
    }

    pub fn clear_selection(&self) {
        self.hide_bar();
        self.imp().selection.replace(None);
        // Un clic rapide peut arriver avant la réponse du dernier glisser.
        self.queue_draw();
    }

    /// Copie le texte sélectionné ; faux s'il n'y en a pas.
    pub fn copy(&self) -> bool {
        let s = self.imp().selection.borrow();
        let Some((_, s)) = s.as_ref() else { return false };
        self.clipboard().set_text(&s.text);
        true
    }

    fn highlight_selection(&self, color: u32) {
        let Some((page, s)) = self.imp().selection.take() else { return };
        self.hide_bar();
        let kind = Kind::Highlight { from: s.from, to: s.to };
        self.add_mark(Mark { id: new_id(), page, color, kind });
        self.queue_draw();
    }

    pub fn undo(&self) {
        if let Some(w) = self.imp().worker.borrow().as_ref() {
            w.undo();
        }
    }

    fn show_bar(&self) {
        let last = {
            let s = self.imp().selection.borrow();
            let Some((page, s)) = s.as_ref() else { return };
            let Some(r) = s.rects.last().copied() else { return };
            (*page, r)
        };
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let copy = gtk4::Button::builder()
            .icon_name("leafstack-copy-symbolic")
            .tooltip_text(tr("Copy (Ctrl+C)", "Copier (Ctrl+C)"))
            .has_frame(false)
            .build();
        let v = self.downgrade();
        copy.connect_clicked(move |_| {
            if let Some(v) = v.upgrade() {
                v.copy();
                v.clear_selection();
            }
        });
        row.append(&copy);
        let find = gtk4::Button::builder()
            .icon_name("leafstack-search-symbolic")
            .tooltip_text(tr("Search in this PDF", "Rechercher dans ce PDF"))
            .has_frame(false)
            .build();
        let v = self.downgrade();
        find.connect_clicked(move |_| {
            let Some(v) = v.upgrade() else { return };
            let text = v.imp().selection.borrow().as_ref().map(|s| s.1.text.replace('\n', " "));
            v.clear_selection();
            if let (Some(t), Some(f)) = (text, v.imp().on_find.borrow().as_ref()) {
                f(&t);
            }
        });
        row.append(&find);
        row.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
        // La couleur choisie dans le menu « Couleurs » vient en premier.
        let mine = self.imp().marker.get();
        for rgb in std::iter::once(mine).chain(MARKERS.into_iter().filter(|c| *c != mine)) {
            let b = colors::swatch(rgb, false);
            b.set_tooltip_text(Some(tr("Highlight", "Surligner")));
            let v = self.downgrade();
            b.connect_clicked(move |_| {
                v.upgrade().inspect(|v| v.highlight_selection(rgb));
            });
            row.append(&b);
        }
        // Sans capture : un clic dans la page ou Ctrl+C doit agir du premier coup.
        let pop = gtk4::Popover::builder()
            .child(&row)
            .autohide(false)
            .position(gtk4::PositionType::Bottom)
            .build();
        pop.set_parent(self);
        let (page, [x0, y0, x1, y1]) = last;
        let (px, py, ..) = self.page_rect(page);
        let z = self.zoom();
        let adj = self.adjustment();
        let bottom = adj.value() + adj.page_size();
        let y = (py + y0 as f64 * z).clamp(adj.value(), bottom);
        let h = ((y1 - y0) as f64 * z).min(bottom - y).max(1.0);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(
            (px + x0 as f64 * z) as i32,
            y as i32,
            ((x1 - x0) as f64 * z) as i32,
            h as i32,
        )));
        self.hide_bar();
        self.imp().bar.replace(Some(pop.clone()));
        pop.popup();
    }

    pub(crate) fn hide_bar(&self) {
        if let Some(p) = self.imp().bar.take() {
            p.popdown();
            // Pas pendant le clic sur un de ses boutons.
            glib::idle_add_local_once(move || p.unparent());
        }
    }

    // ---------- Liens ----------

    fn link_at(&self, x: f64, y: f64) -> Option<Link> {
        let (page, (px, py)) = self.locate(x, y)?;
        let links = self.imp().links.borrow();
        links
            .get(&page)?
            .iter()
            .find(|l| px >= l.rect[0] && px <= l.rect[2] && py >= l.rect[1] && py <= l.rect[3])
            .cloned()
    }

    fn show_pointer(&self, x: f64, y: f64) {
        let tool = self.imp().tool.get();
        self.imp().pointer.set(Some((x, y)));
        if tool == Tool::Eraser {
            self.queue_draw();
        }
        let link = self.link_at(x, y).filter(|_| tool == Tool::Select);
        let name = match (&link, self.locate(x, y)) {
            (_, Some(_)) if tool == Tool::Eraser => "none",
            (_, Some(_)) if tool == Tool::Pen => "crosshair",
            (Some(_), _) => "pointer",
            (None, Some(_)) => "text",
            _ => "default",
        };
        if self.cursor().and_then(|c| c.name()).as_deref() != Some(name) {
            self.set_cursor_from_name(Some(name));
        }
        // Montrer où mène le lien avant de cliquer.
        let tip = link.map(|l| {
            if l.uri.is_empty() { trf!("Go to page {}", "Aller à la page {}", l.page + 1) } else { l.uri }
        });
        if self.tooltip_text().as_deref() != tip.as_deref() {
            self.set_tooltip_text(tip.as_deref());
        }
    }

    fn follow(&self, l: &Link) {
        if l.uri.is_empty() {
            let height = self.imp().sizes.borrow().get(l.page as usize).map_or(1.0, |s| s.1);
            return self.jump(l.page as usize, (l.top / height) as f64);
        }
        // Un PDF ne doit pas pouvoir ouvrir un fichier ou lancer un programme.
        if ["http://", "https://", "mailto:"].iter().any(|p| l.uri.to_lowercase().starts_with(p)) {
            let win = self.root().and_downcast::<gtk4::Window>();
            gtk4::UriLauncher::new(&l.uri).launch(win.as_ref(), gtk4::gio::Cancellable::NONE, |r| {
                if let Err(e) = r {
                    eprintln!("{}", trf!("link not opened: {e}", "lien non ouvert : {e}"));
                }
            });
        }
    }
}

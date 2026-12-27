//! Outils d'annotation : boutons de la barre de titre et petite barre d'options.
use crate::lang::tr;
use crate::app::App;
use crate::colors::{MARKERS, swatches};
use gtk4::{glib, prelude::*};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Tool {
    #[default]
    Select,
    Marker,
    Pen,
    Eraser,
    Text,
}

/// Réglages des outils ; tailles en dixièmes de point.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tools {
    pub pen: u32,
    pub pen_width: u32,
    pub marker_width: u32,
    pub text: u32,
    pub text_size: u32,
}

impl Default for Tools {
    fn default() -> Self {
        Self { pen: INKS[1], pen_width: 20, marker_width: 120, text: INKS[1], text_size: 140 }
    }
}

const INKS: [u32; 6] = [0x1c1c1c, 0xe03131, 0x2f6fe0, 0x2f9e44, 0xf08c00, 0xffffff];
const PEN: (u32, u32) = (5, 120);
const MARKER: (u32, u32) = (40, 400);
const TEXT: (u32, u32) = (70, 480);

impl Tools {
    /// Noms des réglages dans la base de session.
    pub fn fields(&mut self) -> [(&'static str, &mut u32); 5] {
        [
            ("pen", &mut self.pen),
            ("pen_width", &mut self.pen_width),
            ("marker_width", &mut self.marker_width),
            ("text", &mut self.text),
            ("text_size", &mut self.text_size),
        ]
    }

    pub fn checked(self) -> Self {
        Self {
            pen: self.pen & 0xff_ffff,
            text: self.text & 0xff_ffff,
            pen_width: self.pen_width.clamp(PEN.0, PEN.1),
            marker_width: self.marker_width.clamp(MARKER.0, MARKER.1),
            text_size: self.text_size.clamp(TEXT.0, TEXT.1),
        }
    }
}

pub struct ToolBar {
    /// Boutons de la barre de titre.
    pub buttons: [(Tool, gtk4::ToggleButton); 4],
    /// Options de l'outil en main, posées en bas de la page.
    pub options: gtk4::Box,
    /// Vrai pendant que le code change les boutons lui-même.
    busy: Cell<bool>,
}

impl ToolBar {
    pub fn new() -> Self {
        let button = |tool, icon: &str, tip: &str| {
            (tool, gtk4::ToggleButton::builder().icon_name(icon).tooltip_text(tip).build())
        };
        Self {
            buttons: [
                button(Tool::Marker, "leafstack-marker-symbolic", tr("Highlighter (Ctrl+H)", "Surligneur (Ctrl+H)")),
                button(Tool::Pen, "leafstack-pen-symbolic", tr("Pen (Ctrl+J)", "Stylo (Ctrl+J)")),
                button(Tool::Eraser, "leafstack-eraser-symbolic", tr("Eraser (Ctrl+K)", "Gomme (Ctrl+K)")),
                button(Tool::Text, "leafstack-text-symbolic", tr("Text (Ctrl+L)", "Texte (Ctrl+L)")),
            ],
            options: gtk4::Box::builder()
                .spacing(8)
                .css_classes(["tool-options"])
                .halign(gtk4::Align::Center)
                .valign(gtk4::Align::End)
                .visible(false)
                .build(),
            busy: Cell::new(false),
        }
    }

    pub fn connect(&self, app: &Rc<App>) {
        for (tool, b) in &self.buttons {
            let (a, tool) = (Rc::downgrade(app), *tool);
            b.connect_toggled(move |b| {
                if let Some(a) = a.upgrade().filter(|a| !a.tools.busy.get()) {
                    a.set_tool(if b.is_active() { tool } else { Tool::Select });
                }
            });
        }
    }

    pub fn show(&self, app: &Rc<App>, tool: Tool) {
        self.busy.set(true);
        self.buttons.iter().for_each(|(t, b)| b.set_active(*t == tool));
        self.busy.set(false);
        self.fill(app, tool);
    }

    fn fill(&self, app: &Rc<App>, tool: Tool) {
        while let Some(c) = self.options.first_child() {
            self.options.remove(&c);
        }
        self.options.set_visible(tool != Tool::Select);
        let now = app.tool_settings.get();
        let colors = |list: &[u32], current: u32, set: fn(&Rc<App>, u32)| {
            let a = Rc::downgrade(app);
            let row = swatches(&app.win, list, Some(current), move |rgb| {
                let Some(a) = a.upgrade() else { return };
                set(&a, rgb);
                // Après le clic : la rangée contient le bouton cliqué.
                let a = Rc::downgrade(&a);
                glib::idle_add_local_once(move || {
                    a.upgrade().inspect(|a| a.tools.fill(a, a.tool.get()));
                });
            });
            self.options.append(&row);
        };
        let size = |(lo, hi): (u32, u32), now: u32, tip: &str, set: fn(&mut Tools, u32)| {
            let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, lo as f64, hi as f64, 5.0);
            scale.set_width_request(130);
            scale.set_tooltip_text(Some(tip));
            scale.set_value(now as f64);
            let value = gtk4::Label::builder().width_chars(4).css_classes(["dim-label"]).build();
            let show = |v: u32| format!("{}", v as f64 / 10.0);
            value.set_text(&show(now));
            let (a, l) = (Rc::downgrade(app), value.clone());
            scale.connect_value_changed(move |s| {
                let v = s.value().round() as u32;
                l.set_text(&show(v));
                if let Some(a) = a.upgrade() {
                    let mut t = a.tool_settings.get();
                    set(&mut t, v);
                    a.set_tool_settings(t);
                }
            });
            self.options.append(&scale);
            self.options.append(&value);
        };
        let hint = |text: &str| {
            self.options.append(&gtk4::Label::builder().label(text).css_classes(["dim-label"]).build());
        };
        match tool {
            Tool::Select => return,
            Tool::Marker => {
                colors(&MARKERS, app.colors.get().marker, |a, rgb| {
                    let mut c = a.colors.get();
                    c.marker = rgb;
                    a.set_colors(c);
                });
                size(MARKER, now.marker_width, tr("Width outside text", "Épaisseur hors du texte"), |t, v| t.marker_width = v);
            }
            Tool::Pen => {
                colors(&INKS, now.pen, |a, rgb| {
                    a.set_tool_settings(Tools { pen: rgb, ..a.tool_settings.get() });
                });
                size(PEN, now.pen_width, tr("Width", "Épaisseur"), |t, v| t.pen_width = v);
            }
            Tool::Text => {
                colors(&INKS, now.text, |a, rgb| {
                    a.set_tool_settings(Tools { text: rgb, ..a.tool_settings.get() });
                });
                size(TEXT, now.text_size, tr("Text size", "Taille du texte"), |t, v| t.text_size = v);
                hint(tr("Click on the page", "Clique dans la page"));
            }
            Tool::Eraser => hint(tr("Drag over a drawing, a highlight or a note", "Passe sur un dessin, un surlignage ou un texte")),
        }
        let close = gtk4::Button::builder()
            .icon_name("leafstack-close-symbolic")
            .tooltip_text(tr("Put the tool away (Esc)", "Ranger l'outil (Échap)"))
            .has_frame(false)
            .css_classes(["mini"])
            .build();
        let a = Rc::downgrade(app);
        close.connect_clicked(move |_| {
            let a = a.clone();
            glib::idle_add_local_once(move || {
                a.upgrade().inspect(|a| a.set_tool(Tool::Select));
            });
        });
        self.options.append(&close);
    }
}

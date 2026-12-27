//! Couleurs choisies par l'utilisateur : fond, onglet actif, surligneur, groupes.
use crate::lang::tr;
use crate::app::App;
use gtk4::{gdk, gio, glib, prelude::*};
use std::rc::Rc;

/// Couleurs proposées pour un groupe. Au-delà de ces numéros, `CUSTOM | 0xRRGGBB`.
pub const GROUPS: [u32; 11] = [
    0xea5fb0, 0x4fb3b8, 0xc88be0, 0x7aa2f7, 0x6ecf8e, 0xf2b35e, 0xef6f6c, 0xa9b1bd, 0xd6b84c,
    0x4a8fc2, 0xa78bfa,
];
const CUSTOM: usize = 1 << 24;

const BACKGROUNDS: [u32; 6] = [0x1e1f22, 0x12201f, 0x1a1b2e, 0x2a1a24, 0xf4ecd8, 0xfafafa];
const READERS: [u32; 6] = [0x000000, 0x3b3b3b, 0x525659, 0x9a9a9a, 0xe4e4e4, 0xf4ecd8];
const ACCENTS: [u32; 6] = [0xe0504a, 0xea8a3a, 0x3fa66a, 0x2f9aa0, 0x4a7fe0, 0xa066d8];
pub const MARKERS: [u32; 6] = [0xffd933, 0x7be07b, 0x6cc8ff, 0xff8fc7, 0xffa54d, 0xc9a0ff];

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Colors {
    /// `None` : suivre le thème du système.
    pub background: Option<u32>,
    /// Fond derrière les pages ; `None` : comme la fenêtre.
    pub reader: Option<u32>,
    pub accent: u32,
    pub marker: u32,
}

impl Default for Colors {
    fn default() -> Self {
        Self { background: None, reader: None, accent: ACCENTS[0], marker: MARKERS[0] }
    }
}

pub fn group_rgb(color: usize) -> u32 {
    if color >= CUSTOM { (color & 0xff_ffff) as u32 } else { GROUPS[color % GROUPS.len()] }
}

pub fn rgba(rgb: u32, alpha: f32) -> gdk::RGBA {
    let c = |shift: u32| (rgb >> shift & 0xff) as f32 / 255.0;
    gdk::RGBA::new(c(16), c(8), c(0), alpha)
}

fn from_rgba(c: &gdk::RGBA) -> u32 {
    let v = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
    v(c.red()) << 16 | v(c.green()) << 8 | v(c.blue())
}

/// Noir ou blanc, selon ce qui contraste le plus (luminance WCAG).
fn text_on(rgb: u32) -> &'static str {
    let c = |shift: u32| {
        let v = (rgb >> shift & 0xff) as f64 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let light = 0.2126 * c(16) + 0.7152 * c(8) + 0.0722 * c(0);
    if light > 0.179 { "#111111" } else { "#f4f4f4" }
}

/// Feuille de style qui dépend des couleurs choisies et de celles des groupes.
pub fn css(c: &Colors, groups: impl Iterator<Item = usize>) -> String {
    let accent = c.accent;
    let mut css = format!(
        ".tab.active {{ background: alpha(#{accent:06x}, .45); }}
         .pane.focused .pane-bar {{ border-bottom-color: #{accent:06x}; }}\n"
    );
    if let Some(bg) = c.background {
        let fg = text_on(bg);
        css += &format!(
            "window.leafstack, .leafstack headerbar, .leafstack .sidebar-tabs, .leafstack popover > contents,
             .leafstack popover > arrow, .leafstack .tool-options {{ background-color: #{bg:06x}; background-image: none; color: {fg}; }}
             .leafstack entry {{ background-color: alpha({fg}, .1); color: {fg}; }}
             .leafstack button:not(.swatch):not(.pill) {{ color: {fg}; }}\n"
        );
    }
    if let Some(bg) = c.reader {
        let fg = text_on(bg);
        css += &format!(".leafstack .reader {{ background-color: #{bg:06x}; color: {fg}; }}\n");
    }
    let mut all: Vec<usize> = groups.collect();
    all.sort_unstable();
    all.dedup();
    for g in all {
        let rgb = group_rgb(g);
        css += &format!(
            ".leafstack .pill.g{g} {{ background: #{rgb:06x}; color: {}; }}
             .leafstack .group-body.g{g} {{ border-left-color: #{rgb:06x}; }}\n",
            text_on(rgb)
        );
    }
    css
}

/// Style prioritaire, même sur le `gtk.css` de l'utilisateur.
pub fn provider() -> gtk4::CssProvider {
    let p = gtk4::CssProvider::new();
    if let Some(d) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(&d, &p, gtk4::STYLE_PROVIDER_PRIORITY_USER + 1);
    }
    p
}

/// Rangée de pastilles, terminée par « autre couleur ».
pub fn swatches(
    win: &gtk4::ApplicationWindow,
    colors: &[u32],
    current: Option<u32>,
    pick: impl Fn(u32) + 'static,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let pick = Rc::new(pick);
    for &rgb in colors {
        let b = swatch(rgb, current == Some(rgb));
        let f = pick.clone();
        b.connect_clicked(move |_| f(rgb));
        row.append(&b);
    }
    // Une couleur personnelle déjà choisie reste visible dans la rangée.
    if let Some(rgb) = current.filter(|c| !colors.contains(c)) {
        row.append(&swatch(rgb, true));
    }
    let more = gtk4::Button::builder()
        .icon_name("leafstack-plus-symbolic")
        .tooltip_text(tr("Another colour…", "Autre couleur…"))
        .has_frame(false)
        .css_classes(["mini"])
        .build();
    let win = win.downgrade();
    more.connect_clicked(move |b| {
        // Un menu resté ouvert avalerait le premier clic dans la fenêtre de choix.
        let pop = b.ancestor(gtk4::Popover::static_type()).and_downcast::<gtk4::Popover>();
        pop.inspect(|p| p.popdown());
        let dialog = gtk4::ColorDialog::builder().title(tr("Choose a colour", "Choisir une couleur")).with_alpha(false).build();
        let start = rgba(current.unwrap_or(0x808080), 1.0);
        let f = pick.clone();
        dialog.choose_rgba(win.upgrade().as_ref(), Some(&start), gio::Cancellable::NONE, move |r| {
            if let Ok(c) = r {
                f(from_rgba(&c));
            }
        });
    });
    row.append(&more);
    row
}

pub fn swatch(rgb: u32, chosen: bool) -> gtk4::Button {
    let dot = gtk4::DrawingArea::builder().content_width(20).content_height(20).build();
    dot.set_draw_func(move |_, cr, w, h| {
        let (x, y) = (w as f64 / 2.0, h as f64 / 2.0);
        let c = rgba(rgb, 1.0);
        cr.set_source_rgb(c.red() as f64, c.green() as f64, c.blue() as f64);
        cr.arc(x, y, 9.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill_preserve();
        // Contour neutre : une couleur proche du fond reste repérable.
        cr.set_source_rgba(0.55, 0.55, 0.55, 0.8);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
        if chosen {
            // Coche plutôt qu'un simple cadre : visible sur toutes les couleurs.
            let v = if text_on(rgb) == "#111111" { 0.07 } else { 0.96 };
            cr.set_source_rgb(v, v, v);
            cr.set_line_width(2.2);
            cr.move_to(x - 4.0, y + 0.3);
            cr.line_to(x - 1.0, y + 3.3);
            cr.line_to(x + 4.3, y - 3.2);
            let _ = cr.stroke();
        }
    });
    gtk4::Button::builder()
        .child(&dot)
        .has_frame(false)
        .tooltip_text(format!("#{rgb:06x}"))
        .css_classes(["swatch"])
        .build()
}

pub fn custom_group(rgb: u32) -> usize {
    GROUPS.iter().position(|c| *c == rgb).unwrap_or(CUSTOM | rgb as usize)
}

/// Menu « Couleurs » de la barre de titre.
pub fn connect_menu(app: &Rc<App>, button: &gtk4::MenuButton) {
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let pop = gtk4::Popover::builder().child(&content).build();
    let (a, c) = (Rc::downgrade(app), content.downgrade());
    pop.connect_show(move |_| {
        if let (Some(a), Some(c)) = (a.upgrade(), c.upgrade()) {
            fill(&a, &c);
        }
    });
    button.set_popover(Some(&pop));
}

fn fill(app: &Rc<App>, content: &gtk4::Box) {
    while let Some(c) = content.first_child() {
        content.remove(&c);
    }
    let now = app.colors.get();
    let change = |f: fn(&mut Colors, u32)| {
        let (a, c) = (Rc::downgrade(app), content.downgrade());
        move |rgb: u32| {
            let Some(a) = a.upgrade() else { return };
            let mut new = a.colors.get();
            f(&mut new, rgb);
            a.set_colors(new);
            // Après le clic : la rangée contient le bouton cliqué.
            let (a, c) = (Rc::downgrade(&a), c.clone());
            glib::idle_add_local_once(move || {
                if let (Some(a), Some(c)) = (a.upgrade(), c.upgrade()) {
                    fill(&a, &c);
                }
            });
        }
    };
    let title = |t: &str| content.append(&gtk4::Label::builder().label(t).xalign(0.0).build());
    let text = |t: &str| gtk4::Button::builder().label(t).halign(gtk4::Align::Start).build();
    title(tr("Highlighter", "Surligneur"));
    content.append(&swatches(&app.win, &MARKERS, Some(now.marker), change(|c, v| c.marker = v)));
    title(tr("Active tab", "Onglet actif"));
    content.append(&swatches(&app.win, &ACCENTS, Some(now.accent), change(|c, v| c.accent = v)));
    title(tr("Window and bars", "Fenêtre et barres"));
    content.append(&swatches(
        &app.win,
        &BACKGROUNDS,
        now.background,
        change(|c, v| c.background = Some(v)),
    ));
    if now.background.is_some() {
        let b = text(tr("Use the system theme", "Fond du thème du système"));
        let f = change(|c, _| c.background = None);
        b.connect_clicked(move |_| f(0));
        content.append(&b);
    }
    title(tr("Behind the pages", "Fond derrière les PDF"));
    content.append(&swatches(
        &app.win,
        &READERS,
        now.reader,
        change(|c, v| c.reader = Some(v)),
    ));
    if now.reader.is_some() {
        let b = text(tr("Same as the window", "Comme la fenêtre"));
        let f = change(|c, _| c.reader = None);
        b.connect_clicked(move |_| f(0));
        content.append(&b);
    }
    if now != Colors::default() {
        let b = text(tr("Reset everything", "Tout remettre par défaut"));
        let f = change(|c, _| *c = Colors::default());
        b.connect_clicked(move |_| f(0));
        content.append(&b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_colors_round_trip() {
        for rgb in [0x000000, 0x123456, 0xffffff, GROUPS[3]] {
            assert_eq!(group_rgb(custom_group(rgb)), rgb);
            assert_eq!(from_rgba(&rgba(rgb, 1.0)), rgb);
        }
        assert_eq!(custom_group(GROUPS[3]), 3);
        assert_eq!((text_on(0xf4ecd8), text_on(0x12201f)), ("#111111", "#f4f4f4"));
    }
}

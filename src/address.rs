//! Chemin complet du PDF, dans la barre de titre.
use crate::lang::{tr, trf};
use gtk4::{gio, glib, pango, prelude::*};
use std::cell::RefCell;
use std::rc::Rc;

pub struct Address {
    pub root: gtk4::MenuButton,
    label: gtk4::Label,
    path: Rc<RefCell<String>>,
}

impl Address {
    pub fn new() -> Self {
        let label = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::Middle)
            .build();
        let path: Rc<RefCell<String>> = Rc::default();
        let copy = item("leafstack-copy-symbolic", tr("Copy path", "Copier le chemin"));
        let folder = item("leafstack-folder-symbolic", tr("Open folder", "Ouvrir le dossier"));
        let menu = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        menu.append(&copy);
        menu.append(&folder);
        let pop = gtk4::Popover::builder().child(&menu).build();
        let root = gtk4::MenuButton::builder()
            .child(&label)
            .popover(&pop)
            .has_frame(false)
            .hexpand(true)
            .css_classes(["address"])
            .build();
        let (p, m) = (path.clone(), pop.downgrade());
        copy.connect_clicked(move |b| {
            b.clipboard().set_text(&p.borrow());
            m.upgrade().inspect(|m| m.popdown());
        });
        let (p, m) = (path.clone(), pop.downgrade());
        folder.connect_clicked(move |b| {
            m.upgrade().inspect(|m| m.popdown());
            let win = b.root().and_downcast::<gtk4::Window>();
            let file = gio::File::for_path(&*p.borrow());
            gtk4::FileLauncher::new(Some(&file)).open_containing_folder(
                win.as_ref(),
                gio::Cancellable::NONE,
                |r| {
                    if let Err(e) = r {
                        eprintln!("{}", trf!("folder not opened: {e}", "dossier non ouvert : {e}"));
                    }
                },
            );
        });
        Self { root, label, path }
    }

    pub fn show(&self, path: Option<&str>) {
        self.root.set_sensitive(path.is_some());
        let Some(path) = path else {
            self.label.set_text(tr("No PDF open", "Aucun PDF ouvert"));
            self.root.set_tooltip_text(None);
            return;
        };
        // Le dossier en retrait, le nom du fichier bien lisible.
        let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
        let e = glib::markup_escape_text;
        self.label.set_markup(&format!("<span alpha=\"62%\">{}/</span>{}", e(dir), e(name)));
        self.root.set_tooltip_text(Some(path));
        self.path.replace(path.into());
    }
}

fn item(icon: &str, text: &str) -> gtk4::Button {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.append(&gtk4::Image::from_icon_name(icon));
    row.append(&gtk4::Label::new(Some(text)));
    gtk4::Button::builder().child(&row).has_frame(false).build()
}

mod address;
mod app;
mod colors;
mod draw;
mod engine;
mod lang;
mod mark;
mod search;
mod select;
mod session;
mod sidebar;
mod split;
mod toc;
mod tools;
mod view;
mod worker;

use crate::lang::{tr, trf};
use gtk4::{gio, glib, prelude::*};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

fn usage() -> &'static str {
    tr(
        "Usage: leafstack [file.pdf …]\n       leafstack --bench file.pdf\n       \
         leafstack --highlight file.pdf page x0 y0 x1 y1   (PDF points, first page is 1)",
        "Usage : leafstack [fichier.pdf …]\n        leafstack --bench fichier.pdf\n        \
         leafstack --highlight fichier.pdf page x0 y0 x1 y1   (points PDF, page à partir de 1)",
    )
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        // Crée la base de session si besoin (utilisé par tools/import_edge.py).
        ["--init"] => session::Store::open().map(|_| ()),
        ["--worker", f] => worker::child_main(Path::new(f)),
        ["--highlight", f, ref rest @ ..] if rest.len() == 5 => highlight(f, rest),
        ["--bench", f] => return window(vec![f.into()], true),
        ref files if files.iter().all(|f| !f.starts_with("--")) => {
            return window(files.iter().map(PathBuf::from).collect(), false);
        }
        _ => Err(usage().into()),
    };
    match result {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            glib::ExitCode::FAILURE
        }
    }
}

fn highlight(file: &str, a: &[&str]) -> engine::Res<()> {
    let page: i32 = a[0].parse()?;
    let v = a[1..].iter().map(|s| s.parse()).collect::<Result<Vec<f32>, _>>()?;
    let t = Instant::now();
    let kind = mark::Kind::Highlight { from: (v[0], v[1]), to: (v[2], v[3]) };
    let color = colors::Colors::default().marker;
    let m = mark::Mark { id: view::new_id(), page: page as usize - 1, color, kind };
    engine::Engine::open(Path::new(file))?.add_marks(page - 1, &[m])?;
    println!("{}", trf!("Highlighted in {:?}", "Surligné en {:?}", t.elapsed()));
    Ok(())
}

/// Un message, puis rien d'autre : démarrer sans la session ferait croire qu'elle est perdue.
fn explain(message: &str) -> glib::ExitCode {
    eprintln!("{message}");
    let gtk = gtk4::Application::builder()
        .application_id("dev.leafstack.Leafstack")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let text = message.to_string();
    gtk.connect_activate(move |gtk| {
        let hold = gtk.hold();
        let dialog = gtk4::AlertDialog::builder()
            .message(tr("Leafstack cannot start", "Leafstack ne peut pas démarrer"))
            .detail(&text)
            .buttons([tr("OK", "D'accord")])
            .build();
        dialog.choose(gtk4::Window::NONE, gio::Cancellable::NONE, move |_| drop(hold));
    });
    gtk.run_with_args::<&str>(&[]);
    glib::ExitCode::FAILURE
}

fn window(files: Vec<PathBuf>, bench: bool) -> glib::ExitCode {
    if let Err(e) = if bench { Ok(()) } else { engine::adopt_old_data() } {
        return explain(&e.to_string());
    }
    // Une seule instance : un second lancement ouvre un onglet dans la première.
    let flags = if bench {
        gio::ApplicationFlags::NON_UNIQUE | gio::ApplicationFlags::HANDLES_OPEN
    } else {
        gio::ApplicationFlags::HANDLES_OPEN
    };
    let gtk = gtk4::Application::builder().application_id("dev.leafstack.Leafstack").flags(flags).build();
    let slot: Rc<RefCell<Option<Rc<app::App>>>> = Rc::default();
    let s = slot.clone();
    gtk.connect_activate(move |gtk| get_app(&s, gtk, bench).win.present());
    let s = slot.clone();
    gtk.connect_open(move |gtk, files, _| {
        let app = get_app(&s, gtk, bench);
        for path in files.iter().filter_map(|f| f.path()) {
            app.open(&path, None);
        }
        app.win.present();
    });
    let mut args = vec!["leafstack".into()];
    args.extend(files.into_iter().map(PathBuf::into_os_string));
    gtk.run_with_args_os(&args)
}

/// Rend les icônes incluses dans le programme utilisables par leur nom.
fn load_icons() {
    let data = glib::Bytes::from_static(include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource")));
    match gio::Resource::from_data(&data) {
        Ok(r) => gio::resources_register(&r),
        Err(e) => eprintln!("{}", trf!("unreadable icons: {e}", "icônes illisibles : {e}")),
    }
    if let Some(d) = gtk4::gdk::Display::default() {
        gtk4::IconTheme::for_display(&d).add_resource_path("/dev/leafstack/icons");
    }
}

fn get_app(slot: &RefCell<Option<Rc<app::App>>>, gtk: &gtk4::Application, bench: bool) -> Rc<app::App> {
    if let Some(app) = slot.borrow().as_ref() {
        return app.clone();
    }
    load_icons();
    let app = app::App::new(gtk, bench);
    slot.replace(Some(app.clone()));
    app
}

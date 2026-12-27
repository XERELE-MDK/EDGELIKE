mod app;
mod colors;
mod engine;
mod search;
mod session;
mod sidebar;
mod toc;
mod view;
mod worker;

use gtk4::{gio, glib, prelude::*};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

const USAGE: &str = "Usage : edgelike [fichier.pdf …]\n        edgelike --bench fichier.pdf\n        \
    edgelike --highlight fichier.pdf page x0 y0 x1 y1   (points PDF, page à partir de 1)";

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
        _ => Err(USAGE.into()),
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
    let n = engine::Engine::open(Path::new(file))?.highlight(
        &view::new_id(), page - 1, (v[0], v[1]), (v[2], v[3]), colors::Colors::default().marker)?;
    println!("{n} ligne(s) surlignée(s) en {:?}", t.elapsed());
    Ok(())
}

fn window(files: Vec<PathBuf>, bench: bool) -> glib::ExitCode {
    // Une seule instance : un second lancement ouvre un onglet dans la première.
    let flags = if bench {
        gio::ApplicationFlags::NON_UNIQUE | gio::ApplicationFlags::HANDLES_OPEN
    } else {
        gio::ApplicationFlags::HANDLES_OPEN
    };
    let gtk = gtk4::Application::builder().application_id("dev.edgelike.Lecteur").flags(flags).build();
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
    let mut args = vec!["edgelike".into()];
    args.extend(files.into_iter().map(PathBuf::into_os_string));
    gtk.run_with_args_os(&args)
}

fn get_app(slot: &RefCell<Option<Rc<app::App>>>, gtk: &gtk4::Application, bench: bool) -> Rc<app::App> {
    if let Some(app) = slot.borrow().as_ref() {
        return app.clone();
    }
    let app = app::App::new(gtk, bench);
    slot.replace(Some(app.clone()));
    app
}

//! Regroupe les icônes dans le programme : mêmes dessins quel que soit le thème.
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=data/icons");
    let out = format!("{}/icons.gresource", std::env::var("OUT_DIR").expect("OUT_DIR"));
    let status = Command::new("glib-compile-resources")
        .args(["--sourcedir=data/icons", &format!("--target={out}"), "data/icons/icons.gresource.xml"])
        .status()
        .expect("glib-compile-resources introuvable (paquet de développement de GLib)");
    assert!(status.success(), "les icônes n'ont pas pu être regroupées");
}

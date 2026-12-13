//! Headless `COLIBRI_BENCH_*` drills under Xvfb, each printing `bench <name> …` lines and quitting.
//!
//! - `COLIBRI_BENCH_SMOKE=1`: `bench smoke first-frame <ms>`, the time from `main` to the first
//!   frame painted.
//! - `COLIBRI_BENCH_SHOT=<file.png>`: the window as painted once it is laid out, written to
//!   `<file.png>`, then `bench shot <file.png>`. A picture that cannot be written exits 1.

use adw::prelude::*;
use std::cell::Cell;
use std::path::{Path, PathBuf};

pub fn install_bench_hooks(window: &adw::ApplicationWindow) {
    if std::env::var_os("COLIBRI_BENCH_SMOKE").is_some() {
        return after_paint(window, |_| {
            println!("bench smoke first-frame {}", crate::ms());
            true
        });
    }
    if let Some(path) = std::env::var_os("COLIBRI_BENCH_SHOT") {
        let path = PathBuf::from(path);
        after_paint(window, move |window| shot(window, &path));
    }
}

/// Run `drill` after each painted frame until it says it is done, then quit.
fn after_paint(
    window: &adw::ApplicationWindow,
    drill: impl Fn(&adw::ApplicationWindow) -> bool + 'static,
) {
    let Some(clock) = window.frame_clock() else {
        eprintln!("bench: the window has no frame clock");
        std::process::exit(1);
    };
    let (window, done) = (window.downgrade(), Cell::new(false));
    clock.connect_after_paint(move |_| {
        let Some(window) = window.upgrade().filter(|_| !done.get()) else {
            return;
        };
        if drill(&window) {
            done.set(true);
            if let Some(app) = window.application() {
                app.quit();
            }
        }
    });
}

/// Write the window as last painted to `path`, or ask for another frame while there is no
/// picture of it yet.
fn shot(window: &adw::ApplicationWindow, path: &Path) -> bool {
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let (w, h) = (paintable.intrinsic_width(), paintable.intrinsic_height());
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let (Some(node), Some(renderer)) = (snapshot.to_node(), window.renderer()) else {
        window.queue_draw();
        return false;
    };
    if let Err(e) = renderer.render_texture(&node, None).save_to_png(path) {
        eprintln!("bench shot cannot write {}: {e}", path.display());
        std::process::exit(1);
    }
    println!("bench shot {}", path.display());
    true
}

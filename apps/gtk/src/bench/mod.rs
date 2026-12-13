//! Headless `COLIBRI_BENCH_*` drills under Xvfb, each printing `bench <name> …` lines and quitting.
//!
//! A drill launched with a folder on the command line waits for that library's walk to reach the
//! window, which proves its events come through to the main loop.
//!
//! - `COLIBRI_BENCH_SMOKE=1`: `bench smoke first-frame <ms>`, the time from `main` to the first
//!   frame painted, and with a folder `bench smoke walked <ms>` once its walk has landed.
//! - `COLIBRI_BENCH_SHOT=<file.png>`: the window as painted once it is laid out, written to
//!   `<file.png>`, then `bench shot <file.png>`. A picture that cannot be written exits 1.
//! - `COLIBRI_BENCH_PREFS=1`: `bench prefs open <ms>`, from asking for Preferences to the first
//!   frame that shows it, asked once the window has built the dialog on idle.

use crate::window::Window;
use adw::prelude::*;
use colibri_core::Event;
use gtk::glib;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

thread_local! {
    /// Whether the library's walk has reached the window.
    static WALKED: Cell<bool> = const { Cell::new(false) };
}

pub fn install_bench_hooks(window: &Rc<Window>) {
    if std::env::var_os("COLIBRI_BENCH_SMOKE").is_some() {
        let first = Cell::new(true);
        return after_paint(window, move |window| {
            if first.replace(false) {
                println!("bench smoke first-frame {}", crate::ms());
            }
            settled(window)
        });
    }
    if let Some(path) = std::env::var_os("COLIBRI_BENCH_SHOT") {
        let path = PathBuf::from(path);
        return after_paint(window, move |window| {
            settled(window) && shot(&window.window, &path)
        });
    }
    if std::env::var_os("COLIBRI_BENCH_PREFS").is_some() {
        prefs(window);
    }
}

/// What the window hears of its library, as it hears it.
pub fn heard(window: &Window, event: &Event) {
    if *event == Event::Walked && !WALKED.replace(true) {
        if std::env::var_os("COLIBRI_BENCH_SMOKE").is_some() {
            println!("bench smoke walked {}", crate::ms());
        }
        // A drill waiting for the walk looks again after the next frame.
        window.window.queue_draw();
    }
}

/// Whether the window is as the drill wants it: with no library, or with its walk landed.
fn settled(window: &Window) -> bool {
    window.library.borrow().is_none() || WALKED.get()
}

/// Run `drill` after each painted frame until it says it is done, then quit.
fn after_paint(window: &Rc<Window>, drill: impl Fn(&Window) -> bool + 'static) {
    let Some(clock) = window.window.frame_clock() else {
        eprintln!("bench: the window has no frame clock");
        std::process::exit(1);
    };
    let (window, done) = (Rc::downgrade(window), Cell::new(false));
    clock.connect_after_paint(move |_| {
        let Some(window) = window.upgrade().filter(|_| !done.get()) else {
            return;
        };
        if drill(&window) {
            done.set(true);
            if let Some(app) = window.window.application() {
                app.quit();
            }
        }
    });
}

/// Ask for Preferences after the first frame, behind the idle that builds the dialog, so the
/// opening timed is the one a user gets, and quit on the first frame that shows it.
fn prefs(window: &Rc<Window>) {
    let asked: Rc<Cell<Option<Instant>>> = Rc::default();
    let first = Cell::new(true);
    after_paint(window, move |window| {
        if first.replace(false) {
            let (asked, win) = (asked.clone(), window.window.downgrade());
            glib::idle_add_local_once(move || {
                if let Some(win) = win.upgrade() {
                    asked.set(Some(Instant::now()));
                    let _ = WidgetExt::activate_action(&win, "win.preferences", None);
                }
            });
            return false;
        }
        let Some(asked) = asked
            .get()
            .filter(|_| window.window.visible_dialog().is_some())
        else {
            return false;
        };
        println!(
            "bench prefs open {:.1}",
            asked.elapsed().as_secs_f64() * 1000.0
        );
        true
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

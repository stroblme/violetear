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
//! - `COLIBRI_BENCH_GRID=1` with a folder: `bench grid painted <ms> <n>`, from `main` to the first
//!   frame with a thumbnail, or the broken-image sign, in every cell on screen, `n` of them
//!   thumbnails.
//! - `COLIBRI_BENCH_CULL=1` with a folder inside `/tmp`: opens the loupe on the first photo,
//!   presses `3` and `P` there, waits for the sidecar writes and prints
//!   `bench cull <rel> rating=<n> flag=<f>` as the sidecar file reads back. It writes, so it
//!   refuses a library outside `/tmp`.
//! - `COLIBRI_BENCH_IMPORT=<source>` with a folder inside `/tmp`: imports the photos under
//!   `<source>` into it through the Import dialog and prints
//!   `bench import copied=<n> duplicates=<m> ms=<t>`, from opening the dialog to the run's end. A
//!   source whose photos the library holds already copies nothing, so it prints `copied=0` from the
//!   plan. It writes, so it refuses a library outside `/tmp`.
//! - `COLIBRI_BENCH_OPEN_IMPORT=<source>` with a folder: opens the Import dialog on `<source>`
//!   once the walk has landed and leaves it to the pointer, for a screenshot, since a
//!   `GtkFileDialog` does nothing under Xvfb. It prints nothing and does not quit.
//! - `COLIBRI_BENCH_RENAME=1` with a folder inside `/tmp`: renames the grid's first three photos
//!   by `trip-{seq:2}` through the Rename dialog and, once the watcher has brought their new names
//!   into the grid, prints the selection's names as `bench rename renamed <names>`. Then it runs
//!   the toast's Undo and prints `bench rename undone <names>` the same way, and exits 1 unless the
//!   selection followed both. It writes, so it refuses a library outside `/tmp`.

use crate::window::Window;
use adw::prelude::*;
use colibri_core::{Event, Flag, import, rename};
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

thread_local! {
    /// Whether the library's walk has reached the window.
    static WALKED: Cell<bool> = const { Cell::new(false) };
    /// The photos the library has reported changed, by path.
    static HEARD: RefCell<HashSet<String>> = RefCell::default();
    /// What the last import copied, and the duplicates its plan skipped.
    static IMPORTED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    /// The undo of the last rename.
    static UNDO: RefCell<Option<rename::Plan>> = const { RefCell::new(None) };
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
    if std::env::var_os("COLIBRI_BENCH_GRID").is_some() {
        return after_paint(window, |window| {
            let painted = window
                .grid()
                .filter(|_| WALKED.get())
                .and_then(|g| g.painted());
            let Some(n) = painted else {
                return false;
            };
            println!("bench grid painted {} {n}", crate::ms());
            true
        });
    }
    if std::env::var_os("COLIBRI_BENCH_CULL").is_some() {
        cull(window);
    }
    if let Some(source) = std::env::var_os("COLIBRI_BENCH_IMPORT") {
        import(window, PathBuf::from(source));
    }
    if let Some(source) = std::env::var_os("COLIBRI_BENCH_OPEN_IMPORT") {
        let (weak, source) = (Rc::downgrade(window), PathBuf::from(source));
        glib::timeout_add_local(Duration::from_millis(20), move || {
            let Some(window) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if window.library().is_none() || !WALKED.get() {
                return glib::ControlFlow::Continue;
            }
            crate::import::open(&window, Some(source.clone()));
            glib::ControlFlow::Break
        });
    }
    if std::env::var_os("COLIBRI_BENCH_RENAME").is_some() {
        rename(window);
    }
}

/// Exit 1 unless `root` is inside `/tmp`, as a drill that writes into its library does.
fn only_in_tmp(drill: &str, root: &Path) {
    if !root.starts_with("/tmp") {
        eprintln!(
            "bench {drill} writes, so it refuses {}: only a library inside /tmp",
            root.display()
        );
        std::process::exit(1);
    }
}

/// Open the Import dialog on `source` once the walk has landed, run its plan once that lands, and
/// print what the run copied.
fn import(window: &Rc<Window>, source: PathBuf) {
    let mut opened: Option<Instant> = None;
    let mut started = false;
    poll(window, move |window| {
        let Some(root) = (window.library())
            .filter(|_| WALKED.get())
            .map(|l| l.root().to_path_buf())
        else {
            return false;
        };
        only_in_tmp("import", &root);
        let Some(opened) = opened else {
            opened = Some(Instant::now());
            crate::import::open(window, Some(source.clone()));
            return false;
        };
        if !started {
            let Some(dialog) = window.importing.borrow().clone() else {
                return false;
            };
            let Some((copies, duplicates)) = dialog.planned() else {
                return false;
            };
            if copies == 0 {
                if duplicates == 0 {
                    eprintln!("bench import found no photos under {}", source.display());
                    std::process::exit(1);
                }
                IMPORTED.set(Some((0, duplicates)));
            } else {
                dialog.start();
            }
            started = true;
        }
        let Some((copied, duplicates)) = IMPORTED.get() else {
            return false;
        };
        let ms = opened.elapsed().as_millis();
        println!("bench import copied={copied} duplicates={duplicates} ms={ms}");
        true
    });
}

/// Rename the grid's first three photos through the Rename dialog, print the selection's names
/// once the watcher has brought the new ones in, then undo and print them again.
fn rename(window: &Rc<Window>) {
    const TEMPLATE: &str = "trip-{seq:2}";
    let mut step = 0;
    let mut before: Vec<String> = Vec::new();
    poll(window, move |window| {
        let Some(grid) = window
            .grid()
            .filter(|g| WALKED.get() && g.store.n_items() >= 3)
        else {
            return false;
        };
        let Some(root) = window.library().map(|l| l.root().to_path_buf()) else {
            return false;
        };
        only_in_tmp("rename", &root);
        let selected: Vec<String> = grid.selected().iter().map(|i| i.rel()).collect();
        let heard = |rels: &[String]| HEARD.with_borrow(|h| rels.iter().all(|r| h.contains(r)));
        let names = |rels: &[String]| {
            let names: Vec<&str> = rels
                .iter()
                .map(|r| r.rsplit('/').next().unwrap_or(r))
                .collect();
            names.join(",")
        };
        match step {
            0 => {
                grid.select_first(3);
                before = grid.selected().iter().map(|i| i.rel()).collect();
                let _ = WidgetExt::activate_action(&window.window, "win.rename", None);
                step = 1;
            }
            1 => {
                if let Some(dialog) = window.renaming.borrow().clone() {
                    dialog.set_template(TEMPLATE);
                    step = 2;
                }
            }
            2 => {
                if let Some(dialog) = window.renaming.borrow().clone().filter(|d| d.ready()) {
                    HEARD.with_borrow_mut(HashSet::clear);
                    dialog.confirm();
                    step = 3;
                }
            }
            3 => {
                let landed = UNDO.with_borrow(Option::is_some);
                if landed && grid.renaming() == 0 && heard(&selected) {
                    println!("bench rename renamed {}", names(&selected));
                    let trip =
                        |r: &String| r.rsplit('/').next().is_some_and(|n| n.starts_with("trip-"));
                    if selected.len() != 3 || !selected.iter().all(trip) {
                        eprintln!("bench rename: the selection did not follow the renames");
                        std::process::exit(1);
                    }
                    HEARD.with_borrow_mut(HashSet::clear);
                    if let Some(undo) = UNDO.take() {
                        crate::rename::undo(window, undo);
                    }
                    step = 4;
                }
            }
            _ => {
                if selected == before && grid.renaming() == 0 && heard(&before) {
                    println!("bench rename undone {}", names(&selected));
                    return true;
                }
            }
        }
        false
    });
}

/// What the last import did, as the Import dialog reports it.
pub fn imported(report: &import::Report, duplicates: usize) {
    IMPORTED.set(Some((report.copied, duplicates)));
}

/// The undo of the rename just made, as the Rename dialog reports it.
pub fn renamed(undo: rename::Plan) {
    UNDO.replace(Some(undo));
}

/// Open the loupe on the first photo once the walk has landed, press `3` and `P` through its key
/// handling, and print what the sidecar holds once the writer is done.
fn cull(window: &Rc<Window>) {
    let pressed = Cell::new(false);
    after_paint(window, move |window| {
        if !window
            .grid()
            .is_some_and(|g| WALKED.get() && g.store.n_items() > 0)
        {
            return false;
        }
        let Some(root) = window.library().map(|l| l.root().to_path_buf()) else {
            return false;
        };
        if !root.starts_with("/tmp") {
            eprintln!(
                "bench cull writes, so it refuses {}: only a library inside /tmp",
                root.display()
            );
            std::process::exit(1);
        }
        if pressed.replace(true) {
            return false;
        }
        window.open_loupe(0);
        let Some(loupe) = window.loupe.borrow().clone() else {
            return false;
        };
        let rel = loupe.item().map(|item| item.rel()).unwrap_or_default();
        for key in [gdk::Key::_3, gdk::Key::p] {
            loupe.press(key);
        }
        let (writes, app) = (window.writes.clone(), window.window.application());
        glib::spawn_future_local(async move {
            writes.run(|| ()).await;
            let meta = colibri_core::sidecar::read(&root.join(&rel)).unwrap_or_default();
            let flag = match meta.flag {
                Flag::Pick => "pick",
                Flag::Reject => "reject",
                Flag::None => "none",
            };
            println!(
                "bench cull {rel} rating={} flag={flag}",
                meta.rating.unwrap_or(0)
            );
            if let Some(app) = app {
                app.quit();
            }
        });
        false
    });
}

/// What the window hears of its library, as it hears it.
pub fn heard(window: &Window, event: &Event) {
    if let Event::Changed(rel) = event {
        HEARD.with_borrow_mut(|h| h.insert(rel.clone()));
    }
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
fn after_paint(window: &Rc<Window>, drill: impl Fn(&Rc<Window>) -> bool + 'static) {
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

/// Run `drill` every 20 ms until it says it is done, then quit. Unlike [`after_paint`] it runs
/// whether or not a frame is painted, as a drill waiting for the watcher may change nothing on
/// screen.
fn poll(window: &Rc<Window>, mut drill: impl FnMut(&Rc<Window>) -> bool + 'static) {
    let window = Rc::downgrade(window);
    glib::timeout_add_local(Duration::from_millis(20), move || {
        let Some(window) = window.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if !drill(&window) {
            return glib::ControlFlow::Continue;
        }
        if let Some(app) = window.window.application() {
            app.quit();
        }
        glib::ControlFlow::Break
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

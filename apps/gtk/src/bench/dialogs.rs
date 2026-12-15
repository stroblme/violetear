//! The Import and Rename dialogs' drills, `COLIBRI_BENCH_IMPORT`, `COLIBRI_BENCH_IMPORT_CLOSE`,
//! `COLIBRI_BENCH_OPEN_IMPORT` and `COLIBRI_BENCH_RENAME`, which drive each dialog through its own
//! code and poll for what its work and the watcher make of the library.

use super::WALKED;
use crate::window::Window;
use adw::prelude::*;
use colibri_core::{Event, import, rename};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

thread_local! {
    /// The photos the library has reported changed, by path.
    static HEARD: RefCell<HashSet<String>> = RefCell::default();
    /// What the last import copied, and the duplicates its plan skipped.
    static IMPORTED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    /// The undo of the last rename.
    static UNDO: RefCell<Option<rename::Plan>> = const { RefCell::new(None) };
}

/// Whether the library has reported the photo at `rel` changed since the drill started.
pub(super) fn heard_of(rel: &str) -> bool {
    HEARD.with_borrow(|h| h.contains(rel))
}

/// Note the photo a change of the library names.
pub fn heard(event: &Event) {
    if let Event::Changed(rel) = event {
        HEARD.with_borrow_mut(|h| h.insert(rel.clone()));
    }
}

/// Open the Import dialog on `source` once the walk has landed and leave it to the pointer.
pub fn open_import(window: &Rc<Window>, source: PathBuf) {
    let weak = Rc::downgrade(window);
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

/// Exit 1 unless `root` is inside `/tmp`, as a drill that writes into its library does.
pub(super) fn only_in_tmp(drill: &str, root: &Path) {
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
pub fn import(window: &Rc<Window>, source: PathBuf) {
    let mut opened: Option<Instant> = None;
    let mut started = false;
    poll(window, move |window| {
        let Some(root) = super::root_of(window).filter(|_| WALKED.get()) else {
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

/// Start importing `source` through the Import dialog and close the window in the same turn of the
/// main loop, which the run's end cannot come before, and print whether it asked and stayed. Then
/// answer Stop and Close and print, as the window goes, how many temp files the library holds.
pub fn import_close(window: &Rc<Window>, source: PathBuf) {
    let mut opened = false;
    let weak = Rc::downgrade(window);
    glib::timeout_add_local(Duration::from_millis(20), move || {
        let Some(window) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let Some(root) = super::root_of(&window).filter(|_| WALKED.get()) else {
            return glib::ControlFlow::Continue;
        };
        only_in_tmp("import-close", &root);
        if !opened {
            opened = true;
            crate::import::open(&window, Some(source.clone()));
            return glib::ControlFlow::Continue;
        }
        let Some(dialog) = window.importing.borrow().clone() else {
            return glib::ControlFlow::Continue;
        };
        let Some((copies, _)) = dialog.planned() else {
            return glib::ControlFlow::Continue;
        };
        if copies == 0 {
            eprintln!(
                "bench import-close found nothing to copy under {}",
                source.display()
            );
            std::process::exit(1);
        }
        dialog.start();
        window.window.close();
        let alert = (window.window.visible_dialog()).and_downcast::<adw::AlertDialog>();
        let open = window.window.is_visible();
        println!("bench import-close asked={} open={open}", alert.is_some());
        let Some(alert) = alert.filter(|_| open) else {
            std::process::exit(1);
        };
        window.window.connect_close_request(move |_| {
            println!("bench import-close closed temp={}", temps(&root));
            glib::Propagation::Proceed
        });
        // As a click answers, since an `AdwAlertDialog` takes none under Xvfb.
        alert.close();
        alert.emit_by_name::<()>("response", &[&"stop"]);
        glib::ControlFlow::Break
    });
}

/// How many files under `dir` are named as a save's temp file is.
fn temps(dir: &Path) -> usize {
    (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => temps(&entry.path()),
            _ => usize::from(entry.file_name().to_string_lossy().starts_with(".colibri-")),
        })
        .sum()
}

/// Rename the grid's first three photos through the Rename dialog, print the selection's names
/// once the watcher has brought the new ones in, then undo and print them again.
pub fn rename(window: &Rc<Window>) {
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
        let Some(root) = super::root_of(window) else {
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

/// Run `drill` every 20 ms until it says it is done, then quit. Unlike `after_paint` it runs
/// whether or not a frame is painted, as a drill waiting for the watcher may change nothing on
/// screen.
pub(super) fn poll(window: &Rc<Window>, mut drill: impl FnMut(&Rc<Window>) -> bool + 'static) {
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

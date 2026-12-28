//! The Import and Rename dialogs' drills, `VIOLETEAR_BENCH_IMPORT`, `VIOLETEAR_BENCH_IMPORT_CLOSE`,
//! `VIOLETEAR_BENCH_IMPORT_STOP`, `VIOLETEAR_BENCH_OPEN_IMPORT` and `VIOLETEAR_BENCH_RENAME`, which
//! drive each dialog through its own code and poll for what its work and the watcher make of the
//! library.

use super::{WALKED, fail, only_in_tmp, quit};
use crate::item::Item;
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use violetear_core::{Event, Kind, import, rename};

thread_local! {
    /// The photos the library has reported changed, by path.
    static HEARD: RefCell<HashSet<String>> = RefCell::default();
    /// The photos the library has reported removed, by path.
    static GONE: RefCell<HashSet<String>> = RefCell::default();
    /// What the last import copied, and the duplicates its plan skipped.
    static IMPORTED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    /// The undo of the last rename.
    static UNDO: RefCell<Option<rename::Plan>> = const { RefCell::new(None) };
    /// How many photos of a stopped rename the last open put back.
    static PUT_BACK: Cell<Option<usize>> = const { Cell::new(None) };
    /// Whether the Folders pane had the photos selected under their new names as the rename
    /// landed.
    static IN_TREE: Cell<bool> = const { Cell::new(false) };
}

/// What the last import copied and its plan skipped, once.
pub(super) fn take_imported() -> Option<(usize, usize)> {
    IMPORTED.take()
}

/// Whether the library has reported the photo at `rel` changed since the drill started.
pub(super) fn heard_of(rel: &str) -> bool {
    HEARD.with_borrow(|h| h.contains(rel))
}

/// Whether the library has reported the photo at `rel` removed since the drill started.
pub(super) fn heard_gone(rel: &str) -> bool {
    GONE.with_borrow(|g| g.contains(rel))
}

/// Note the photo a change of the library names.
pub fn heard(event: &Event) {
    match event {
        Event::Changed(rel) => {
            HEARD.with_borrow_mut(|h| h.insert(rel.clone()));
        }
        Event::Removed(rel) => {
            GONE.with_borrow_mut(|g| g.insert(rel.clone()));
        }
        Event::PutBack(n) => PUT_BACK.set(Some(*n)),
        _ => {}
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

/// Start importing `source` through the Import dialog and close the window, or the dialog by its
/// Cancel where `window_closes` is unset, in the same turn of the main loop, which the run's
/// end cannot come before, and print what it asked and whether the window stayed. Then answer
/// Stop, and print how many temp files the library holds as the window goes, or once the dialog
/// has closed with the window still open.
pub fn import_close(window: &Rc<Window>, source: PathBuf, window_closes: bool) {
    let (drill, stop) = match window_closes {
        true => ("import-close", "_Stop and Close"),
        false => ("import-stop", "_Stop Import"),
    };
    let (mut opened, mut answered) = (false, false);
    let weak = Rc::downgrade(window);
    glib::timeout_add_local(Duration::from_millis(20), move || {
        let Some(window) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let Some(root) = super::root_of(&window).filter(|_| WALKED.get()) else {
            return glib::ControlFlow::Continue;
        };
        only_in_tmp(drill, &root);
        if answered {
            if window.importing.borrow().is_some() {
                return glib::ControlFlow::Continue;
            }
            let open = window.window.is_visible();
            println!("bench {drill} closed open={open} temp={}", temps(&root));
            if !open {
                fail(drill, "the window closed with the dialog");
            }
            quit(&window.window.downgrade());
            return glib::ControlFlow::Break;
        }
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
                "bench {drill} found nothing to copy under {}",
                source.display()
            );
            std::process::exit(1);
        }
        dialog.start();
        if window_closes {
            window.window.close();
        } else {
            // Whose close attempt is Escape's too.
            dialog.cancel();
        }
        let alert = (window.window.visible_dialog()).and_downcast::<adw::AlertDialog>();
        let asked = alert.as_ref().map(|a| a.response_label("stop"));
        let open = window.window.is_visible();
        let said = asked.as_deref().unwrap_or("nothing");
        println!("bench {drill} asked={said} open={open}");
        let Some(alert) = alert.filter(|_| open && asked.as_deref() == Some(stop)) else {
            std::process::exit(1);
        };
        if window_closes {
            window.window.connect_close_request(move |_| {
                println!("bench import-close closed temp={}", temps(&root));
                glib::Propagation::Proceed
            });
        }
        // As a click answers, since an `AdwAlertDialog` takes none under Xvfb.
        alert.close();
        alert.emit_by_name::<()>("response", &[&"stop"]);
        if window_closes {
            return glib::ControlFlow::Break;
        }
        answered = true;
        glib::ControlFlow::Continue
    });
}

/// How many files under `dir` are named as a save's temp file is.
fn temps(dir: &Path) -> usize {
    (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => temps(&entry.path()),
            _ => usize::from(
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".violetear-"),
            ),
        })
        .sum()
}

/// Rename the grid's first three photos through the Rename dialog, print the selection's names
/// once the watcher has brought the new ones in, then undo and print them again, with the undo held
/// back while the library takes in the photos under neither name and then under their old ones, as
/// it may where a run is slow, through which the grid keeps them. Then rename the loupe's photo
/// while its decode is on its way, print its name once the loupe shows it, and undo that rename
/// first against a file at its old name and then once that file is gone. Then rename
/// compare's and survey's active photos the same way and print each once its view shows it.
/// Last, leave that photo parked by a rename whose process is gone, open the library again and
/// print what the open put back.
pub fn rename(window: &Rc<Window>) {
    const TEMPLATE: &str = "trip-{seq:2}";
    let mut step = 0;
    let mut before: Vec<String> = Vec::new();
    // The loupe's photo's name before its rename.
    let mut old = String::new();
    // Compare's or survey's active photo's name before its rename.
    let mut active = String::new();
    // The grid's photos before the library opens again, which the new grid takes the place of.
    let mut earlier: Option<glib::WeakRef<gtk::GridView>> = None;
    // When the undo was asked for, what holds the writer before it, and the grid's photos and those
    // selected then.
    let mut waited = Instant::now();
    let mut held: Option<std::sync::mpsc::Sender<()>> = None;
    let (mut listed, mut picked): (Vec<Item>, Vec<Item>) = (Vec::new(), Vec::new());
    // Whether the rating asked for during the undo has landed.
    let rated = Rc::new(Cell::new(false));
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
                // Their folders open in the Folders pane, whose rows the rename reaches at once.
                let above = |rel: &String| -> Vec<String> {
                    (rel.match_indices('/').map(|(at, _)| rel[..at].to_string())).collect()
                };
                let open = (before.iter().flat_map(above)).all(|f| window.folders.expand(&f, true));
                if open && before.iter().all(|r| window.folders.row_open(r).is_some()) {
                    let _ = WidgetExt::activate_action(&window.window, "win.rename", None);
                    step = 1;
                }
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
                    let in_tree = IN_TREE.get();
                    println!("bench rename renamed {} tree={in_tree}", names(&selected));
                    if !in_tree {
                        eprintln!("bench rename: the Folders pane waited for the watcher's news");
                        std::process::exit(1);
                    }
                    let trip =
                        |r: &String| r.rsplit('/').next().is_some_and(|n| n.starts_with("trip-"));
                    if selected.len() != 3 || !selected.iter().all(trip) {
                        eprintln!("bench rename: the selection did not follow the renames");
                        std::process::exit(1);
                    }
                    HEARD.with_borrow_mut(HashSet::clear);
                    // The writer is held, so the undo waits on it while the operation bar comes up.
                    let (hold, end) = std::sync::mpsc::channel();
                    drop(window.writes.run(move || end.recv()));
                    held = Some(hold);
                    if let Some(undo) = UNDO.take() {
                        crate::rename::undo(window, undo);
                    }
                    waited = Instant::now();
                    step = 23;
                }
            }
            23 => {
                let bar = window.busy.shown();
                if bar != "off" || waited.elapsed().as_millis() > 800 {
                    println!("bench rename waiting bar={bar}");
                    if bar != "pulse" {
                        eprintln!("bench rename: no operation bar while the undo waited");
                        std::process::exit(1);
                    }
                    // Asked for under the new names while the undo is on its way.
                    let four = crate::cull::Edit::Stars(4);
                    crate::cull::apply(window, &grid.selected(), four, false);
                    let (writes, rated) = (window.writes.clone(), rated.clone());
                    glib::spawn_future_local(async move {
                        writes.run(|| ()).await;
                        rated.set(true);
                    });
                    (listed, picked) = (grid.items().collect(), grid.selected());
                    go(&root, &selected, &parked(&before));
                    step = 24;
                }
            }
            // The grid keeps the photos and the selection while the library knows them by neither
            // name and then by the ones the undo gives them.
            24 | 25 => {
                let answer: HashSet<String> = grid.photos().into_iter().map(|p| p.rel).collect();
                let renamed: Vec<String> = picked.iter().map(Item::rel).collect();
                let (leg, there) = match step {
                    24 => (
                        "halfway",
                        before.iter().chain(&renamed).all(|r| !answer.contains(r)),
                    ),
                    _ => ("early", before.iter().all(|r| answer.contains(r))),
                };
                if there {
                    // Undated photos stand by name, so the new ones may bring them another place.
                    let mut shown: Vec<Item> = grid.items().collect();
                    if step == 25 {
                        shown.sort_by_key(Item::rel);
                        listed.sort_by_key(Item::rel);
                    }
                    let kept = shown == listed && grid.selected() == picked;
                    println!("bench rename {leg} {} kept={kept}", names(&selected));
                    if !kept {
                        eprintln!(
                            "bench rename: a photo left its place or the selection on its way"
                        );
                        std::process::exit(1);
                    }
                    if step == 24 {
                        go(&root, &parked(&before), &before);
                        step = 25;
                    } else {
                        go(&root, &before, &renamed);
                        held.take();
                        step = 4;
                    }
                }
            }
            4 => {
                if selected == before && grid.renaming() == 0 && heard(&before) && rated.get() {
                    let rating = |rel: &String| {
                        let read = violetear_core::sidecar::read(&root.join(rel));
                        read.unwrap_or_default().rating
                    };
                    let rated = before.iter().all(|rel| rating(rel) == Some(4));
                    println!("bench rename undone {} rated={rated}", names(&selected));
                    if !rated {
                        eprintln!("bench rename: a rating asked for during the undo never landed");
                        std::process::exit(1);
                    }
                    let image = (grid.items()).position(|i| i.photo().kind == Kind::Image);
                    let Some(at) = image else {
                        eprintln!("bench rename: the library holds no image");
                        std::process::exit(1);
                    };
                    crate::decodes::DELAY_MS.store(2500, Ordering::Relaxed);
                    window.open_loupe(at as u32);
                    step = 5;
                }
            }
            5 => {
                let item = window.loupe().and_then(|l| l.item());
                if let Some(item) = item.filter(|i| window.current() == [i.clone()]) {
                    old = item.rel();
                    let _ = WidgetExt::activate_action(&window.window, "win.rename", None);
                    step = 6;
                }
            }
            6 => {
                if let Some(dialog) = window.renaming.borrow().clone() {
                    dialog.set_template("{name}-x");
                    step = 7;
                }
            }
            7 => {
                if let Some(dialog) = window.renaming.borrow().clone().filter(|d| d.ready()) {
                    dialog.confirm();
                    step = 8;
                }
            }
            8 => {
                let Some(loupe) = window.loupe() else {
                    return false;
                };
                let landed = UNDO.with_borrow(Option::is_some);
                let viewer = loupe.viewer();
                if landed && !viewer.spinning() && viewer.zoom_now().is_some() {
                    let rel = loupe.item().map(|i| i.rel()).unwrap_or_default();
                    println!("bench rename decoded {}", names(std::slice::from_ref(&rel)));
                    if !rel.contains("-x.") {
                        eprintln!("bench rename: the loupe did not follow the rename");
                        std::process::exit(1);
                    }
                    crate::decodes::DELAY_MS.store(0, Ordering::Relaxed);
                    // A file at the old name refuses the undo, whose step stays to be undone.
                    let _ = std::fs::write(root.join(&old), "x");
                    window.walk_history(true);
                    step = 9;
                }
            }
            9 => {
                if window.history.can() == (true, false) {
                    println!("bench rename refused-undo kept=true");
                    let _ = std::fs::remove_file(root.join(&old));
                    window.walk_history(true);
                    step = 10;
                }
            }
            10 => {
                let item = window.loupe().and_then(|l| l.item());
                if item.is_some_and(|i| i.rel() == old) {
                    println!(
                        "bench rename undone-again {}",
                        names(std::slice::from_ref(&old))
                    );
                    step = 11;
                }
            }
            // Compare's active photo, then survey's, renamed while their decodes are on their
            // way, both among the images but the loupe's, which is parked last.
            11 | 16 => {
                window.grid_with(None);
                let images: Vec<Item> = (grid.items())
                    .filter(|i| i.photo().kind == Kind::Image && i.rel() != old)
                    .take(if step == 11 { 2 } else { 3 })
                    .collect();
                grid.select_items(&images);
                crate::decodes::DELAY_MS.store(2500, Ordering::Relaxed);
                match step {
                    11 => crate::compare::open(window),
                    _ => crate::survey::open(window),
                }
                UNDO.take();
                step += 1;
            }
            12 | 17 => {
                let view = if step == 12 {
                    Front::Compare
                } else {
                    Front::Survey
                };
                if let [item] = &window.current()[..]
                    && window.front() == view
                {
                    active = item.rel();
                    let _ = WidgetExt::activate_action(&window.window, "win.rename", None);
                    step += 1;
                }
            }
            13 | 18 => {
                if let Some(dialog) = window.renaming.borrow().clone() {
                    dialog.set_template("{name}-x");
                    step += 1;
                }
            }
            14 | 19 => {
                if let Some(dialog) = window.renaming.borrow().clone().filter(|d| d.ready()) {
                    dialog.confirm();
                    step += 1;
                }
            }
            15 | 20 => {
                let (view, shown) = match step {
                    15 => {
                        let compare = window.compare.borrow().clone();
                        let compare = compare.filter(|c| c.sides().iter().all(|s| s.0.is_some()));
                        ("compare", compare.and_then(|c| c.active_item()))
                    }
                    _ => {
                        let survey = window.survey.borrow().clone();
                        let survey = survey.filter(|s| s.laid().1 == s.laid().2);
                        ("survey", survey.and_then(|s| s.active_item()))
                    }
                };
                if let Some(rel) = shown
                    .map(|i| i.rel())
                    .filter(|_| UNDO.with_borrow(Option::is_some))
                {
                    println!(
                        "bench rename {view} decoded {}",
                        names(std::slice::from_ref(&rel))
                    );
                    let (stem, ext) = active.rsplit_once('.').unwrap_or((&active, ""));
                    if rel != format!("{stem}-x.{ext}") {
                        eprintln!("bench rename: {view} did not follow the rename");
                        std::process::exit(1);
                    }
                    crate::decodes::DELAY_MS.store(0, Ordering::Relaxed);
                    step += 1;
                }
            }
            21 => {
                // As a run killed after parking the photo leaves it, its journal naming a pid
                // above the kernel's largest, which no process has.
                let from = root.join(&old);
                let parked = from.with_file_name(".violetear-rename-4194304-0-0");
                let etag = (std::fs::rename(&from, &parked).ok())
                    .and_then(|()| violetear_core::fs::Etag::of(&parked).ok());
                let Some(etag) = etag else {
                    eprintln!("bench rename: cannot park {old}");
                    std::process::exit(1);
                };
                let (m, s, i) = (etag.mtime_ns, etag.size, etag.ino);
                let journal = format!("4194304\00\0{m}\0{s}\0{i}\0{old}\0{old}-x");
                let _ = std::fs::write(root.join(".violetear-rename-4194304-0.journal"), journal);
                earlier = Some(grid.view.downgrade());
                window.open(&root);
                step = 22;
            }
            _ => {
                let journal = root.join(".violetear-rename-4194304-0.journal");
                if let Some(n) = PUT_BACK.get().filter(|_| !journal.exists()) {
                    let home = root.join(&old).exists();
                    let freed = earlier.as_ref().is_none_or(|v| v.upgrade().is_none());
                    println!("bench rename put-back photos={n} home={home} freed={freed}");
                    return true;
                }
            }
        }
        false
    });
}

/// The hidden names a rename of `rels` would park them under.
fn parked(rels: &[String]) -> Vec<String> {
    let hidden = |(i, rel): (usize, &String)| {
        let name = format!(".violetear-rename-held-{i}");
        Path::new(rel).with_file_name(name).display().to_string()
    };
    rels.iter().enumerate().map(hidden).collect()
}

/// Rename the files `from` of the library at `root` to `to`, as a run on its way does.
fn go(root: &Path, from: &[String], to: &[String]) {
    for (from, to) in from.iter().zip(to) {
        if let Err(e) = std::fs::rename(root.join(from), root.join(to)) {
            fail("rename", &format!("cannot rename {from}: {e}"));
        }
    }
}

/// What the last import did, as the Import dialog reports it.
pub fn imported(report: &import::Report, duplicates: usize) {
    IMPORTED.set(Some((report.copied, duplicates)));
}

/// The undo of the rename just made, as the Rename dialog reports it, noting whether the Folders
/// pane has the photos selected under their new names already.
pub fn renamed(window: &Window, undo: rename::Plan) {
    let selected = window.grid().map(|g| g.selected()).unwrap_or_default();
    let shown = |rel: String| window.folders.row_open(&rel).is_some();
    IN_TREE.set(!selected.is_empty() && selected.into_iter().map(|i| i.rel()).all(shown));
    UNDO.replace(Some(undo));
}

/// Run `drill` every 20 ms until it says it is done, then quit. Unlike `after_paint` it runs
/// whether or not a frame is painted, as a drill waiting for the watcher may change nothing on
/// screen.
#[track_caller]
pub(super) fn poll(window: &Rc<Window>, mut drill: impl FnMut(&Rc<Window>) -> bool + 'static) {
    super::WAITS.set(Some(std::panic::Location::caller()));
    let window = Rc::downgrade(window);
    glib::timeout_add_local(Duration::from_millis(20), move || {
        let Some(window) = window.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if !drill(&window) {
            return glib::ControlFlow::Continue;
        }
        quit(&window.window.downgrade());
        glib::ControlFlow::Break
    });
}

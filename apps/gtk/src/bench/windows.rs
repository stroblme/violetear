//! The drills of several windows, `COLIBRI_BENCH_WINDOWS`, which open libraries beside the one a
//! launch opened. They write into the recent libraries, so they refuse a library outside `/tmp`.

use super::dialogs::poll;
use super::loupe::xtest;
use super::{fail, ready};
use crate::palette::{self, Mode};
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::Cell;
use std::rc::Rc;

/// `COLIBRI_BENCH_WINDOWS`: New Window twice, which presents one start screen, a folder opened
/// from the window with a library, which the start screen takes, the same folder again, which
/// raises its window, and a third library picked in Open Recent with Shift+Return, which takes the
/// place of the library of the window it was picked in.
pub fn windows(window: &Rc<Window>) {
    let mut step = 0;
    let pressed: Rc<Cell<bool>> = Rc::default();
    let (mut root, mut other, mut third) = Default::default();
    poll(window, move |window| {
        if step == 0 {
            let Some(walked) = ready(window, 1, "windows") else {
                return false;
            };
            root = walked;
        }
        let windows = window.shell.windows();
        let name = |w: &Window| w.library().map(|l| l.name()).unwrap_or_default();
        match step {
            0 => {
                (other, third) = (root.with_file_name("library"), root.with_file_name("third"));
                if let Err(e) = std::fs::create_dir_all(&third) {
                    fail("windows", &format!("cannot make the third library: {e}"));
                }
                let _ = WidgetExt::activate_action(&window.window, "app.new-window", None);
                let _ = WidgetExt::activate_action(&window.window, "app.new-window", None);
            }
            1 => {
                let start = windows.get(1).is_some_and(|w| w.library().is_none());
                println!("bench windows new windows={} start={start}", windows.len());
                if windows.len() != 2 || !start {
                    fail("windows", "New Window never showed one start screen");
                }
                // What Open Folder…'s chooser does with the folder picked.
                window.open(&other);
            }
            2 => {
                let Some(new) = windows.get(1).filter(|w| w.library().is_some()) else {
                    return false;
                };
                println!(
                    "bench windows folder windows={} here={} there={}",
                    windows.len(),
                    name(window),
                    name(new)
                );
                if windows.len() != 2 || !window.is_open(&root.display().to_string()) {
                    fail(
                        "windows",
                        "the folder never opened in the start screen's window",
                    );
                }
                window.open(&other);
            }
            3 => {
                println!("bench windows raised windows={}", windows.len());
                if windows.len() != 2 || !window.is_open(&root.display().to_string()) {
                    fail(
                        "windows",
                        "opening the folder again opened it a second time",
                    );
                }
                window.shell.update(|c| c.touch_library(&third));
                // Over the second window, which X stacks above it at the same place.
                window.window.present();
                let recent = palette::open(window, Mode::Libraries);
                recent.type_query("third");
                let pressed = pressed.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
                    glib::spawn_future_local(async move {
                        xtest("move 550 192; focus; key shift+Return; sleep 0.3").await;
                        pressed.set(true);
                    });
                });
            }
            4 if pressed.get() => {
                if !window.is_open(&third.display().to_string()) {
                    return false;
                }
                println!(
                    "bench windows here windows={} here={}",
                    windows.len(),
                    name(window)
                );
                if windows.len() != 2 {
                    fail(
                        "windows",
                        "Shift+Return opened the library in another window",
                    );
                }
                // A second launch on the library the second window has open.
                spawn_with(&other);
                let pressed = pressed.clone();
                pressed.set(false);
                glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                    pressed.set(true)
                });
            }
            5 if pressed.get() => {
                if windows.len() != 2 {
                    fail(
                        "windows",
                        "a second launch opened a library a window has open",
                    );
                }
                // Then on the first library, which no window has open now.
                spawn_with(&root);
            }
            6 => {
                let Some(new) = windows.get(2) else {
                    return false;
                };
                if !new.is_open(&root.display().to_string()) {
                    return false;
                }
                println!("bench windows launched raised=2 new={}", windows.len());
                return true;
            }
            _ => return false,
        }
        step += 1;
        false
    });
}

/// Launch colibri again on `path`, which hands it to this instance.
fn spawn_with(path: &std::path::Path) {
    let exe = std::env::current_exe().unwrap_or_default();
    if let Err(e) = std::process::Command::new(exe).arg(path).spawn() {
        fail("windows", &format!("cannot launch colibri again: {e}"));
    }
}

/// `COLIBRI_BENCH_SINGLE`, on a launch that named a photo of the generated library's copy: the
/// photo in the loupe of a window with no library, which offers no view of a whole library, steps
/// on to the next photo of its folder and rates it into its sidecar, then a second launch on a
/// photo of another folder, which opens in a window of its own, and one on a photo of the first
/// folder, which the first window shows.
pub fn single(window: &Rc<Window>) {
    let mut step = 0;
    let mut opened = String::new();
    // Where the stepped photo's edit is saved.
    let mut saving: Option<std::path::PathBuf> = None;
    poll(window, move |window| {
        let Some(loupe) = window.loupe().filter(|_| window.loose.get()) else {
            return false;
        };
        let Some(item) = loupe.item() else {
            return false;
        };
        let Some(folder) = super::root_of(window) else {
            return false;
        };
        super::only_in_tmp("single", &folder);
        let windows = window.shell.windows();
        let offered = |action: &str| window.listed(action);
        match step {
            0 => {
                opened = item.rel();
                let grid = window.grid().is_some_and(|g| g.page.parent().is_some());
                println!(
                    "bench single opened={opened} grid={grid} map={} duplicates={} search={} rate={}",
                    offered("win.map"),
                    offered("win.find-duplicates"),
                    offered("win.search"),
                    offered("win.rate"),
                );
                if grid || offered("win.map") || offered("win.find-duplicates") {
                    fail(
                        "single",
                        "the window with no library offers a view of a whole library",
                    );
                }
                loupe.press(gtk::gdk::Key::Right);
                loupe.press(gtk::gdk::Key::_3);
                // Escape has no grid to go back to.
                loupe.press(gtk::gdk::Key::Escape);
            }
            1 => {
                let stepped = item.rel();
                let path = folder.join(&stepped);
                let rated = colibri_core::sidecar::read(&path)
                    .ok()
                    .and_then(|m| m.rating);
                if stepped == opened || rated != Some(3) {
                    return false;
                }
                // Once the Edit pane holds it.
                let Some(edited) = window.edit.item() else {
                    return false;
                };
                println!(
                    "bench single stepped={stepped} rated=3 title={}",
                    window.title.title()
                );
                // Edited, and saved as Save As saves it, into `edited` beside it.
                window.edit.change("exposure", |p| p.exposure = 0.5);
                let params = window.edit.params(&edited.rel());
                let dest = folder.join("edited").join(&stepped);
                let (window, saved) = (window.clone(), dest.clone());
                glib::spawn_future_local(async move {
                    let opts = colibri_core::export::ExportOptions::default();
                    let done = crate::edit::save::save_to(&window, &edited, params, saved, opts);
                    if let Err(e) = done.await {
                        fail("single", &format!("cannot save the edit: {e}"));
                    }
                });
                saving = Some(dest);
            }
            2 => {
                let Some(dest) = saving.as_ref().filter(|d| d.is_file()) else {
                    return false;
                };
                let name = dest.file_name().unwrap_or_default().to_string_lossy();
                println!("bench single saved={name}");
                let other = folder
                    .parent()
                    .and_then(|p| p.parent())
                    .map(|library| library.join("2026/2026-01 Family"));
                let other = other.and_then(|f| first_photo(&f));
                let Some(other) = other else {
                    fail("single", "no photo in the Family folder");
                };
                launch(&other);
            }
            3 => {
                let Some(new) = windows.get(1) else {
                    return false;
                };
                let shown = new.loupe().and_then(|l| l.item()).map(|i| i.rel());
                let Some(shown) = shown.filter(|_| new.loose.get()) else {
                    return false;
                };
                println!(
                    "bench single handed windows={} opened={shown}",
                    windows.len()
                );
                launch(&folder.join(&opened));
            }
            4 => {
                if item.rel() != opened {
                    return false;
                }
                println!(
                    "bench single same-folder windows={} shown={opened}",
                    windows.len()
                );
                if windows.len() != 2 {
                    fail(
                        "single",
                        "a photo of the first window's folder opened another window",
                    );
                }
                return true;
            }
            _ => return false,
        }
        step += 1;
        false
    });
}

/// The first photo by name directly in `folder`.
fn first_photo(folder: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut photos: Vec<std::path::PathBuf> = (std::fs::read_dir(folder).ok()?.flatten())
        .map(|e| e.path())
        .filter(|p| colibri_core::Kind::of(p) == Some(colibri_core::Kind::Image))
        .collect();
    photos.sort();
    photos.into_iter().next()
}

/// Launch colibri again on `path`, which hands it to this instance.
fn launch(path: &std::path::Path) {
    let exe = std::env::current_exe().unwrap_or_default();
    if let Err(e) = std::process::Command::new(exe).arg(path).spawn() {
        fail("single", &format!("cannot launch colibri again: {e}"));
    }
}

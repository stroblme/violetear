//! The drills of several windows, `VIOLETEAR_BENCH_WINDOWS`, which open libraries beside the one a
//! launch opened. They write into the recent libraries, so they refuse a library outside `/tmp`.

use super::dialogs::poll;
use super::loupe::xtest;
use super::{fail, quit, ready, soon};
use crate::item::Item;
use crate::palette::{self, Mode};
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// `VIOLETEAR_BENCH_WINDOWS`: New Window twice, which presents one start screen, a folder opened
/// from the window with a library, which the start screen takes, the same folder again, which
/// raises its window, and a third library picked in Open Recent with Shift+Return, which takes the
/// place of the library of the window it was picked in.
///
/// The folder and the third library are opened over a slow write, which each waits for without
/// holding the main loop.
pub fn windows(window: &Rc<Window>) {
    let slow = |window: &Window, ms| {
        let write = move || std::thread::sleep(Duration::from_millis(ms));
        drop(window.writes.run(write));
    };
    let written = |window: &Window| {
        if !window.writes.is_idle() {
            fail("windows", "a library opened before a write had landed");
        }
    };
    let mut step = 0;
    let pressed: Rc<Cell<bool>> = Rc::default();
    let (mut root, mut other, mut third) = Default::default();
    poll(window, move |window| {
        keep_chrome(window);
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
                slow(window, 600);
                let asked = Instant::now();
                window.open(&other);
                if asked.elapsed() > Duration::from_millis(400) {
                    fail(
                        "windows",
                        "opening a folder held the main loop over a write",
                    );
                }
            }
            2 => {
                let Some(new) = windows.get(1).filter(|w| w.library().is_some()) else {
                    return false;
                };
                written(window);
                if let Some(dir) = shots() {
                    let first = super::shot(&window.window, &dir.join("two-windows-first.png"));
                    if !first || !super::shot(&new.window, &dir.join("two-windows-second.png")) {
                        return false;
                    }
                }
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
                slow(window, 2500);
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
                written(window);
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

/// Launch violetear again on `path`, which hands it to this instance.
fn spawn_with(path: &std::path::Path) {
    let exe = std::env::current_exe().unwrap_or_default();
    if let Err(e) = std::process::Command::new(exe).arg(path).spawn() {
        fail("windows", &format!("cannot launch violetear again: {e}"));
    }
}

/// How far right of the library's window [`across`] places the other.
const BESIDE: f32 = 700.0;

/// `VIOLETEAR_BENCH_ACROSS`, on a library inside `/tmp` in a window beside the start screen: a
/// loupe's tab dragged onto the start screen, which opens its photo and closes the tab, another
/// photo of its folder onto the right edge of the loupe there, which splits it, one with an edit
/// not saved, which stays, and one of another folder, which takes the place of the two. Then
/// compare's tab dragged from there onto the library's bar, which goes back, and the loupe's from
/// beside it, which opens there, and last one handed to the window of another library, which
/// sends it back.
pub fn across(window: &Rc<Window>) {
    let (window, win) = (window.clone(), window.window.downgrade());
    glib::spawn_future_local(async move {
        let root = super::until(&win, || {
            ready(&window, 2, "across").filter(|_| window.panes.width() > 0)
        })
        .await;
        window.shell.update(|c| c.focus_mode = false);
        let _ = WidgetExt::activate_action(&window.window, "app.new-window", None);
        let why = "New Window never showed the start screen";
        let other = soon(&win, 5, "across", why, || {
            let windows = window.shell.windows();
            windows.get(1).filter(|w| w.window.width() > 0).cloned()
        })
        .await;
        xtest(&format!(
            "sleep 0.5; move 300 300; resize 690 760; place {BESIDE} 0; sleep 0.3; \
             move 300 300; resize 690 760; sleep 0.5"
        ))
        .await;
        let photos = |rel: &str| {
            let names = photos_in(&root.join(rel)).into_iter();
            let names =
                names.filter_map(|p| p.strip_prefix(&root).ok()?.to_str().map(String::from));
            names
                .filter(|rel| rel.ends_with(".JPG"))
                .collect::<Vec<_>>()
        };
        let (alps, coast) = (photos("2025/2025-08 Alps"), photos("2026/2026-05 Coast"));
        let ([first, second, edited, ..], [coast, ..]) = (alps.as_slice(), coast.as_slice()) else {
            fail("across", "too few photos in the Alps and Coast folders");
        };
        // Once the Edit pane holds it, which it does as its decode lands.
        let open = async |rel: &str| {
            window.pick_photo(rel, true);
            let why = "the loupe never opened";
            soon(&win, 10, "across", why, || {
                (window.edit.item()?.rel() == rel).then_some(())
            })
            .await;
            glib::timeout_future(Duration::from_millis(600)).await;
        };
        // What both windows come to once a drop has landed: the library's window its loupe's
        // photo, if it has one, the other the photos of its loupes.
        let landed = async |leg: &str, here: Option<&str>, there: &[&str]| {
            let name = |rel: &str| rel.rsplit('/').next().unwrap_or(rel).to_string();
            let names = |window: &Window| -> Vec<String> {
                photos_of(window).iter().map(|rel| name(rel)).collect()
            };
            let wanted: Vec<String> = there.iter().map(|rel| name(rel)).collect();
            let right = || {
                photos_of(&window).first().map(String::as_str) == here && names(&other) == wanted
            };
            let start = Instant::now();
            while !right() && start.elapsed() < Duration::from_secs(5) {
                glib::timeout_future(Duration::from_millis(50)).await;
            }
            println!(
                "bench across {leg} here={} there={} panes={} loose={}",
                names(&window).join(","),
                names(&other).join(","),
                other.splits.borrow().len(),
                other.loose.get()
            );
            if !right() || !other.loose.get() {
                fail(
                    "across",
                    "a loupe's tab dropped into another window never opened its photo there, or one stayed or went that should not have",
                );
            }
        };
        let (mx, my) = (
            other.window.width() as f32 / 2.0,
            other.window.height() as f32 / 2.0,
        );
        let on_other = |x, y| screen(&other, BESIDE, (x, y));
        let own = || {
            let at = last_tab(&window, 0).unwrap_or_else(|| fail("across", "no tab shows"));
            screen(&window, 0.0, at)
        };
        open(first).await;
        xtest(&drag(own(), on_other(mx, my))).await;
        landed("start", None, &[first]).await;
        open(second).await;
        xtest(&drag(own(), on_other(2.0 * mx - 40.0, my))).await;
        landed("edge", None, &[first, second]).await;
        open(edited).await;
        window.edit.change("exposure", |p| p.exposure = 0.5);
        window.edit.end_step();
        xtest(&drag(own(), on_other(mx / 2.0, my))).await;
        landed("edited", Some(edited), &[first, second]).await;
        open(coast).await;
        xtest(&drag(own(), on_other(mx / 2.0, my))).await;
        landed("folder", None, &[coast]).await;
        // Out of the other window's bar, where compare stands beside the loupe, as libadwaita
        // drags no tab that is alone: compare's goes back, and the loupe's lands on the empty end
        // of the bar of the library, which holds its photo.
        open(edited).await;
        let _ = WidgetExt::activate_action(&other.window, "win.compare", None);
        glib::timeout_future(Duration::from_millis(600)).await;
        let bar = window.splits.borrow()[0].bar.compute_bounds(&window.window);
        let end = bar.map(|b| (b.x() + b.width() - 30.0, b.y() + b.height() / 2.0));
        let end = end.unwrap_or_else(|| fail("across", "the library's window shows no bar"));
        // Compare's tab or the loupe's, once both are in the bar, as no window's photos change while
        // compare's is still on its way, and wherever X11 puts it back.
        let from = async |compare: bool| {
            let why = "compare never opened beside the loupe or never went back";
            let tab = || {
                let pages = other.splits.borrow()[0].pages();
                let at = pages
                    .iter()
                    .position(|p| (p.title() == "Compare") == compare)?;
                let tabs = tabs_at(&other, 0).filter(|t| t.len() == 2 && pages.len() == 2)?;
                Some(tabs[at])
            };
            screen(&other, BESIDE, soon(&win, 10, "across", why, tab).await)
        };
        xtest(&drag(from(true).await, screen(&window, 0.0, end))).await;
        landed("compare", Some(edited), &[coast]).await;
        xtest(&drag(from(false).await, screen(&window, 0.0, end))).await;
        landed("back", Some(coast), &[]).await;
        // Into the window of another library, as a drop on its bar hands the tab over.
        window.open(&root.with_file_name("library"));
        let why = "the empty library never opened in a window of its own";
        let third = soon(&win, 10, "across", why, || {
            window
                .shell
                .windows()
                .get(2)
                .filter(|w| w.grid().is_some())
                .cloned()
        })
        .await;
        let page = window.tabs().selected_page();
        page.inspect(|page| window.tabs().transfer_page(page, &third.tabs(), 1));
        landed("library", Some(coast), &[]).await;
        if !photos_of(&third).is_empty() || window.edit.unsaved_count() != 1 {
            fail(
                "across",
                "a library showed a photo it does not hold, or an edit not saved went",
            );
        }
        quit(&win);
    });
}

/// The photos the loupes of `window` show, by their tabs, and nothing for a loupe with none.
fn photos_of(window: &Window) -> Vec<String> {
    let (loupes, panes) = (window.loupes.borrow(), window.splits.borrow());
    let of = |page: &gtk::Widget| {
        let loupe = (loupes.iter()).find(|l| page == l.page.upcast_ref::<gtk::Widget>())?;
        Some(loupe.item().map(|item| item.rel()).unwrap_or_default())
    };
    let pages = panes.iter().flat_map(|p| p.pages());
    pages.filter_map(|p| of(&p.child())).collect()
}

/// `at` on `window`, which stands `right` px right of the screen's edge, on the screen.
fn screen(window: &Window, right: f32, at: (f32, f32)) -> (f32, f32) {
    let (dx, dy) = window.window.surface_transform();
    (at.0 + dx as f32 + right, at.1 + dy as f32)
}

/// `VIOLETEAR_BENCH_START` (or `<file.png>` for a picture of each width, as `<file>.<width>.png`),
/// on a launch with no library: the start page in a window of 360 px, at Large Text too, and of
/// 1100 px with its frame, printed as `bench start width=<px> needs=<px>
/// elsewhere=<beside|wrapped>`, how much it needs and how its buttons of a library elsewhere stand.
/// It exits 1 where the page needs more than the window has or a wide one wraps.
pub fn start(window: &Rc<Window>, shot: Option<std::path::PathBuf>) {
    let (window, win) = (window.clone(), window.window.downgrade());
    glib::spawn_future_local(async move {
        for name in ["Photos", "Archive"] {
            let library = std::path::Path::new("/tmp").join(name);
            window.shell.update(|c| c.touch_library(&library));
        }
        let settings = window.window.settings();
        let dpi = settings.gtk_xft_dpi();
        for (width, large) in [(360, false), (360, true), (1100, false)] {
            settings.set_gtk_xft_dpi(if large { dpi * 5 / 4 } else { dpi });
            xtest(&format!(
                "move 5 5; sleep 0.5; resize {width} 700; sleep 0.8"
            ))
            .await;
            let page = window.column.visible_child().unwrap_or_else(|| {
                fail("start", "the window shows no page");
            });
            let needs = page.measure(gtk::Orientation::Horizontal, -1).0;
            let top = |action: &str| {
                super::sidebar::descendants(&page)
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Button>().ok())
                    .find(|b| b.action_name().as_deref() == Some(action))
                    .and_then(|b| b.compute_bounds(&window.window))
                    .map(|b| b.y())
            };
            let beside = top("win.open-remote") == top("win.nextcloud");
            let stand = if beside { "beside" } else { "wrapped" };
            let is = window.window.width();
            println!("bench start width={is} needs={needs} elsewhere={stand}");
            if let Some(shot) = &shot {
                let large = if large { "-large" } else { "" };
                let path = shot.with_extension(format!("{width}{large}.png"));
                while !super::shot(&window.window, &path) {
                    super::tree::next_frame(&window).await;
                }
            }
            if is > width || needs > is || beside != (width > 360) {
                fail(
                    "start",
                    "the start page does not fit, or wraps in a wide window",
                );
            }
        }
        super::quit(&win);
    });
}

/// Save `item`, the photo at `path` in the loupe of a window with no library, over its original
/// with an edit, which the file then holds, its rating kept and its own news reloading nothing.
async fn overwritten(window: &Rc<Window>, item: &Item, path: &std::path::Path) {
    let reloaded = || crate::loupe::RELOADS.load(std::sync::atomic::Ordering::Relaxed);
    window.edit.change("exposure", |p| p.exposure = 1.0);
    let (was, reloads) = (std::fs::read(path).ok(), reloaded());
    let offered = window.listed("win.overwrite");
    if let Err(e) = crate::edit::save::overwrite_now(window, item).await {
        fail("single", &format!("cannot overwrite the photo: {e}"));
    }
    glib::timeout_future(Duration::from_millis(1500)).await;
    let written = std::fs::read(path).ok() != was;
    let (unsaved, reloads) = (window.edit.unsaved_count(), reloaded() - reloads);
    let rated = violetear_core::sidecar::read(path).ok();
    let rated = rated.and_then(|m| m.rating).unwrap_or_default();
    println!(
        "bench single overwrote={} offered={offered} written={written} unsaved={unsaved} reloads={reloads} rated={rated}",
        item.rel()
    );
    if !offered || !written || unsaved != 0 || reloads != 0 || rated != 3 {
        fail(
            "single",
            "Overwrite did not do its part in a window with no library",
        );
    }
}

/// `VIOLETEAR_BENCH_SINGLE`, on a launch that named a photo of the generated library's copy: the
/// photo in the loupe of a window with no library, which offers no view of a whole library, steps
/// on to the next photo of its folder, rates it into its sidecar and saves an edit of it into a
/// folder and over itself ([`overwritten`]), then a second launch on a photo of another folder,
/// which opens in a window of its own, and one on a photo of the first folder, which the first
/// window shows. A launch on two photos of a third folder and one of a
/// fourth opens a window on the first photo of each, and last a photo another tool adds to the
/// first window's folder lands in its photos and one it writes over the photo in front reloads, and
/// one it removes, shown in two loupes, has both step on. The photo then in front is renamed, named
/// back and moved to the Trash ([`renamed`]).
pub fn single(window: &Rc<Window>) {
    let mut step = 0;
    let mut opened = String::new();
    // The polls the stepped photo has shown for, and where its edit is saved.
    let mut settled = 0;
    let mut saving: Option<std::path::PathBuf> = None;
    // How often the loupe had reloaded before another tool wrote over the photo in front.
    let mut reloads = 0;
    // When another tool removed a photo.
    let mut since = Instant::now();
    // Whether Map's chord, which has no map to show here, was pressed.
    let pressed: Rc<Cell<bool>> = Rc::default();
    let reloaded = || crate::loupe::RELOADS.load(std::sync::atomic::Ordering::Relaxed);
    poll(window, move |window| {
        keep_chrome(window);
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
                let pressed = pressed.clone();
                glib::spawn_future_local(async move {
                    xtest("focus; key ctrl+shift+m").await;
                    pressed.set(true);
                });
            }
            1 => {
                if !pressed.get() {
                    return false;
                }
                if window.window.is_adaptive_preview() {
                    fail(
                        "single",
                        "Ctrl+Shift+M brought up libadwaita's adaptive preview",
                    );
                }
                let stepped = item.rel();
                let path = folder.join(&stepped);
                let rated = violetear_core::sidecar::read(&path)
                    .ok()
                    .and_then(|m| m.rating);
                if stepped == opened || rated != Some(3) {
                    return false;
                }
                // Once the Edit pane holds it, and the picture once the photo shows and the
                // sidebar has turned to Info.
                let Some(edited) = window.edit.item() else {
                    return false;
                };
                settled += u32::from(loupe.zoom().is_some());
                if shots().is_some() && settled < 25 {
                    return false;
                }
                if let Some(dir) = shots()
                    && !super::shot(&window.window, &dir.join("single-file-window.png"))
                {
                    return false;
                }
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
                    let opts = violetear_core::export::ExportOptions::default();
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
                let (window, path) = (window.clone(), folder.join(item.rel()));
                glib::spawn_future_local(async move {
                    overwritten(&window, &item, &path).await;
                    launch(&[&other]);
                });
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
                launch(&[&folder.join(&opened)]);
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
                // Two photos of one folder and one of another, as Files hands over those picked.
                let library = folder.parent().and_then(|p| p.parent());
                let photos = |rel: &str| library.map(|l| photos_in(&l.join(rel)));
                let (lisbon, coast) = (photos("2025/2025-03 Lisbon"), photos("2026/2026-05 Coast"));
                let (Some([first, second, ..]), Some([third, ..])) =
                    (lisbon.as_deref(), coast.as_deref())
                else {
                    fail("single", "too few photos in the Lisbon and Coast folders");
                };
                launch(&[first.as_path(), second.as_path(), third.as_path()]);
            }
            5 => {
                let shown = |w: &Rc<Window>| (w.loupe()?.item()).map(|i| i.rel());
                let opened: Option<Vec<String>> = windows.get(2..).map(|new| {
                    (new.iter().filter(|w| w.loose.get()))
                        .filter_map(shown)
                        .collect()
                });
                let Some(opened) = opened.filter(|o| o.len() == 2 && windows.len() == 4) else {
                    return false;
                };
                println!(
                    "bench single several windows={} opened={}",
                    windows.len(),
                    opened.join(",")
                );
                // Another tool adds a photo to the first window's folder and writes another over
                // the photo in front there, each of a folder of its own, so neither joins a burst
                // of the folder's photos and leaves the grid's store.
                reloads = reloaded();
                let library = folder.parent().and_then(|p| p.parent());
                let first = |rel: &str| library.and_then(|l| first_photo(&l.join(rel)));
                let (Some(family), Some(lisbon)) =
                    (first("2026/2026-01 Family"), first("2025/2025-03 Lisbon"))
                else {
                    fail("single", "no photo in the Family or the Lisbon folder");
                };
                let landed = std::fs::copy(family, folder.join(LANDED));
                if let Err(e) = landed.and_then(|_| std::fs::copy(lisbon, folder.join(item.rel())))
                {
                    fail("single", &format!("cannot write into the folder: {e}"));
                }
            }
            6 => {
                let listed = window
                    .grid()
                    .is_some_and(|g| g.items().any(|i| i.rel() == LANDED));
                if !listed || reloaded() == reloads {
                    return false;
                }
                println!("bench single landed={LANDED} reloaded=true");
                if shots().is_none() {
                    step = 8;
                    return false;
                }
                window.pick_photo(LANDED, true);
                settled = 0;
            }
            // Once the landed photo shows, a picture of it.
            7 => {
                settled += u32::from(item.rel() == LANDED && loupe.zoom().is_some());
                if settled < 25 {
                    return false;
                }
                if let Some(dir) = shots() {
                    super::shot(&window.window, &dir.join("single-file-landed.png"));
                }
            }
            // The photo in front, split into a second loupe, removed by another tool.
            8 => {
                let _ = WidgetExt::activate_action(&window.window, "win.split-right", None);
                opened = item.rel();
                if let Err(e) = std::fs::remove_file(folder.join(&opened)) {
                    fail("single", &format!("cannot remove {opened}: {e}"));
                }
                since = Instant::now();
            }
            9 => {
                let loupes = window.loupes.borrow().clone();
                let shown: Vec<String> = (loupes.iter().filter_map(|l| l.item()))
                    .map(|i| i.rel())
                    .collect();
                let stepped = shown.len() == 2 && !shown.contains(&opened);
                if !stepped && since.elapsed().as_secs() < 10 {
                    return false;
                }
                println!(
                    "bench single removed={opened} shown={} title={}",
                    shown.join(","),
                    window.title.title()
                );
                if !stepped || shown[0] != shown[1] || window.title.title() != shown[1] {
                    fail("single", "a loupe kept a photo another tool removed");
                }
                glib::spawn_future_local(renamed(window.clone(), folder.clone()));
            }
            // Which quits by itself.
            _ => return false,
        }
        step += 1;
        false
    });
}

/// Rename the photo in front of `window`, which has no library, by F2, take that back by the
/// toast's Undo, again and back by the loupe's Redo and Undo, and move the photo to the Trash by
/// Delete, which the next one takes the place of.
/// Neither leaves anything of violetear's own in its `folder`.
async fn renamed(window: Rc<Window>, folder: PathBuf) {
    let win = window.window.downgrade();
    // The keys go to the window under the pointer.
    for other in window
        .shell
        .windows()
        .iter()
        .filter(|w| !Rc::ptr_eq(w, &window))
    {
        other.window.close();
    }
    let alone = || (window.shell.windows().len() == 1).then_some(());
    soon(&win, 10, "single", "the other windows never closed", alone).await;
    let shown = || Some(window.loupe()?.item()?.rel());
    let files = || {
        let listed = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        let mut names: Vec<PathBuf> = listed.map(|entry| entry.path()).collect();
        names.sort();
        names
    };
    let (Some(photo), before) = (shown(), files()) else {
        fail("single", "the loupe shows no photo");
    };
    xtest("move 300 300; focus; key F2").await;
    let why = "F2 opened no Rename dialog in a window with no library";
    let dialog = soon(&win, 10, "single", why, || window.renaming.borrow().clone()).await;
    dialog.set_template("{name}-x");
    let why = "the Rename dialog never planned";
    soon(&win, 10, "single", why, || dialog.ready().then_some(())).await;
    dialog.confirm();
    let why = "the loupe never followed the rename or it offered no Undo";
    let (name, undo) = soon(&win, 10, "single", why, || {
        let toasts = super::sidebar::descendants(window.toasts.widget().upcast_ref());
        let mut buttons = (toasts.iter()).filter_map(|w| w.downcast_ref::<gtk::Button>());
        let undo = buttons.find(|b| b.label().is_some_and(|l| l == "_Undo"))?;
        Some((shown().filter(|name| *name != photo)?, undo.clone()))
    })
    .await;
    undo.emit_clicked();
    let why = "the undo of the rename never came back or left a file behind";
    soon(&win, 10, "single", why, || {
        (shown().as_ref() == Some(&photo) && files() == before).then_some(())
    })
    .await;
    println!("bench single renamed={name} undone={photo}");
    // The loupe's Undo and Redo walk the same steps where the photo has no edit to walk.
    for (chord, named) in [("ctrl+shift+z", &name), ("ctrl+z", &photo)] {
        xtest(&format!("move 300 300; focus; key {chord}")).await;
        let why = format!("{chord} in the loupe never named the photo {named}");
        let walked = || (shown().as_ref() == Some(named)).then_some(());
        soon(&win, 10, "single", &why, walked).await;
    }
    println!("bench single redone={name} undone={photo}");
    let path = folder.join(&photo);
    let gone = [violetear_core::sidecar::path_for(&path), path];
    xtest("move 300 300; focus; key Delete").await;
    let via = super::trash::answer(&window, &gone, None).await;
    let why = "the loupe never stepped on from the photo in the Trash or it left a file behind";
    let next = soon(&win, 10, "single", why, || {
        let left = (before.iter()).filter(|f| !gone.contains(f));
        shown().filter(|name| *name != photo && files().iter().eq(left))
    })
    .await;
    println!("bench single trashed={photo} next={next} via={via}");
    super::quit(&win);
}

/// The photo the single drill has another tool add to the folder of its window with no library.
const LANDED: &str = "IMG_0199.JPG";

/// Where the drills of windows, panes, a single file and the map's fan put their pictures, from
/// `VIOLETEAR_BENCH_SHOTS`, whose windows keep their chrome, as focus mode would fade it under the
/// drill's keys.
pub(super) fn shots() -> Option<std::path::PathBuf> {
    std::env::var_os("VIOLETEAR_BENCH_SHOTS").map(std::path::PathBuf::from)
}

/// Turn focus mode off where the drill takes pictures ([`shots`]).
pub(super) fn keep_chrome(window: &Window) {
    if shots().is_some() && window.shell.config.borrow().focus_mode {
        window.shell.update(|c| c.focus_mode = false);
    }
}

/// Where on `window` the middle of the last tab of its `pane`th pane's bar stands.
fn last_tab(window: &Window, pane: usize) -> Option<(f32, f32)> {
    tabs_at(window, pane)?.pop()
}

/// Where on `window` the middles of the tabs of its `pane`th pane's bar stand. libadwaita's tabs
/// are private widgets, found by their CSS name.
fn tabs_at(window: &Window, pane: usize) -> Option<Vec<(f32, f32)>> {
    let bar = window.splits.borrow().get(pane)?.bar.clone();
    let mut tabs = Vec::new();
    let mut widgets: Vec<gtk::Widget> = vec![bar.upcast()];
    while let Some(widget) = widgets.pop() {
        if widget.css_name() == "tab" && widget.is_drawable() {
            let middle = widget.compute_bounds(&window.window).map(|b| b.center());
            tabs.extend(middle.map(|at| (at.x(), at.y())));
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            widgets.push(widget);
        }
    }
    tabs.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(tabs)
}

/// How long a tab dragged has to land where it is let go, the drag and all.
const DROP: Duration = Duration::from_secs(20);

/// The XTEST steps of a drag from `from` to `to`, out past the drag threshold first and then in
/// ten steps, slow enough for GTK to begin the drag, after accent's drills. The pointer comes from
/// the sidebar, as a bar a drop just landed on begins no drag before the pointer has left it, and
/// moves once more at the end, as a drag begun by the step out of the bar has no target before.
/// Each line waits for the app, as a button let go before it has begun the drag drops nothing.
fn drag((x, y): (f32, f32), (tx, ty): (f32, f32)) -> String {
    let out = x + 30.0;
    let steps: String = (1..=10)
        .map(|i| {
            let f = i as f32 / 10.0;
            format!(
                "move {} {}; sleep 0.03; ",
                out + (tx - out) * f,
                y + (ty - y) * f
            )
        })
        .collect();
    format!(
        "move 150 700; sleep 0.3; move {x} {y}; sleep 0.3; down; sleep 0.1
         move {} {y}; sleep 0.05; move {} {y}; sleep 0.05; move {out} {y}; sleep 0.1
         {steps}sleep 0.2
         move {} {ty}; sleep 0.2
         up; sleep 0.8",
        x + 10.0,
        x + 20.0,
        tx - 2.0
    )
}

/// The first photo by name directly in `folder`.
fn first_photo(folder: &std::path::Path) -> Option<std::path::PathBuf> {
    photos_in(folder).into_iter().next()
}

/// The images in `folder` by name.
fn photos_in(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
    let listed = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut photos: Vec<std::path::PathBuf> = (listed.map(|e| e.path()))
        .filter(|p| violetear_core::Kind::of(p) == Some(violetear_core::Kind::Image))
        .collect();
    photos.sort();
    photos
}

/// Launch violetear again on `paths`, which hands them to this instance.
pub(super) fn launch(paths: &[&std::path::Path]) {
    let exe = std::env::current_exe().unwrap_or_default();
    if let Err(e) = std::process::Command::new(exe).args(paths).spawn() {
        fail("single", &format!("cannot launch violetear again: {e}"));
    }
}

/// `VIOLETEAR_BENCH_PANES`: the loupe split right by `Ctrl+\`, which opens its photo in a second
/// loupe, stepped there with Right and rated with `4`, which the photo of the pane in front takes,
/// then a click into the first pane and `F6` back into the second, the grid moved into the second
/// by `Shift+Alt+Right`, the first pane closed with its tabs, the map moved into a pane below, the
/// loupe's tab dragged onto its middle and back onto the first pane's bar, and moved to a new
/// window.
pub fn panes(window: &Rc<Window>) {
    let mut step = 0;
    let pressed: Rc<Cell<bool>> = Rc::default();
    let press = |steps: String, pressed: &Rc<Cell<bool>>| {
        let pressed = pressed.clone();
        pressed.set(false);
        glib::spawn_future_local(async move {
            xtest(&steps).await;
            pressed.set(true);
        });
    };
    let shots = shots();
    let mut left = String::new();
    let mut dragged = Instant::now();
    poll(window, move |window| {
        keep_chrome(window);
        if step == 0 && ready(window, 2, "panes").is_none() {
            return false;
        }
        let panes = window.splits.borrow().len();
        let loupes = window.loupes.borrow().clone();
        let shown = |i: usize| (loupes.get(i)).and_then(|l| l.item()).map(|i| i.rel());
        let current = || {
            window
                .current()
                .first()
                .map(|i| i.rel())
                .unwrap_or_default()
        };
        // Where on the window the middle of the `i`th pane's bar and of its tabs stand.
        let pane_at = |i: usize| {
            let panes = window.splits.borrow();
            let pane = panes.get(i)?;
            let bar = pane.bar.compute_bounds(&window.window)?;
            let all = pane.widget().compute_bounds(&window.window)?;
            Some((
                (bar.x() + 40.0, bar.y() + bar.height() / 2.0),
                (all.x() + all.width() / 2.0, all.y() + all.height() / 2.0),
            ))
        };
        match step {
            // A JPEG, which the loupe decodes where a video's placeholder would not play.
            0 => {
                let grid = window.grid();
                let jpeg = grid.and_then(|g| g.items().position(|i| i.rel().ends_with(".JPG")));
                window.open_loupe(jpeg.unwrap_or_default() as u32);
            }
            1 => {
                if window.front() != Front::Loupe {
                    return false;
                }
                press(
                    "move 700 400; focus; key ctrl+backslash; sleep 0.3".into(),
                    &pressed,
                );
            }
            // Once the second loupe has the keyboard.
            2 if pressed.get() => {
                let focus = gtk::prelude::GtkWindowExt::focus(&window.window);
                let second = loupes
                    .get(1)
                    .map(|l| l.page.clone().upcast::<gtk::Widget>());
                let held = focus
                    .zip(second)
                    .is_some_and(|(f, s)| f == s || f.is_ancestor(&s));
                if !held {
                    return false;
                }
                press("key Right; sleep 0.3; key 4; sleep 0.3".into(), &pressed);
            }
            3 if pressed.get() => {
                let right = shown(1).unwrap_or_default();
                left = shown(0).unwrap_or_default();
                let root = super::root_of(window).unwrap_or_default();
                let rated = violetear_core::sidecar::read(&root.join(&right)).ok();
                if rated.and_then(|m| m.rating) != Some(4) && left != right {
                    return false;
                }
                if let Some(dir) = &shots
                    && !super::shot(&window.window, &dir.join("split-two-loupes.png"))
                {
                    return false;
                }
                println!(
                    "bench panes split panes={panes} loupes={} left={left} right={right} current={}",
                    loupes.len(),
                    current()
                );
                if panes != 2 || loupes.len() != 2 || left == right || current() != right {
                    fail(
                        "panes",
                        "Ctrl+\\ never split the loupe into a second one beside it",
                    );
                }
                let Some((_, (x, y))) = pane_at(0) else {
                    fail("panes", "the first pane has no place");
                };
                press(format!("move {x} {y}; down; up; sleep 0.4"), &pressed);
            }
            4 if pressed.get() => {
                println!("bench panes front=first current={}", current());
                if current() != left {
                    fail(
                        "panes",
                        "a click into the first pane never brought it to the front",
                    );
                }
                press("key F6; sleep 0.4".into(), &pressed);
            }
            // F6, GtkPaned's own key, took the keyboard into the second pane.
            5 if pressed.get() => {
                println!("bench panes f6 current={}", current());
                if current() == left {
                    fail("panes", "F6 never brought the second pane to the front");
                }
                window.grid_with(None);
                press("key shift+alt+Right; sleep 0.5".into(), &pressed);
            }
            6 if pressed.get() => {
                let second = window.splits.borrow().get(1).cloned();
                let moved = second.is_some_and(|p| {
                    let grid = window
                        .grid()
                        .map(|g| g.page.clone().upcast::<gtk::Widget>());
                    (p.pages().iter()).any(|t| grid.as_ref() == Some(&t.child()))
                });
                println!("bench panes moved grid={moved} panes={panes}");
                if !moved || panes != 2 {
                    fail(
                        "panes",
                        "Shift+Alt+Right never moved the grid into the pane beside",
                    );
                }
                let first = window.splits.borrow().first().cloned();
                if let Some(first) = first {
                    window.set_active(&first);
                }
                let _ = WidgetExt::activate_action(&window.window, "win.close-pane-tabs", None);
            }
            7 => {
                if panes != 1 {
                    return false;
                }
                println!("bench panes closed panes={panes} loupes={}", loupes.len());
                crate::map::open(window);
                let _ = WidgetExt::activate_action(&window.window, "win.move-tab-down", None);
                // Until the new pane is laid out, as its drop sheet takes no drag before.
                press("sleep 0.6".into(), &pressed);
            }
            // The loupe's tab, the last of the first pane's, dragged onto the middle of the
            // second, which holds the map, then back onto the first's bar.
            8 if pressed.get() => {
                let Some((_, (x1, y1))) = pane_at(1).filter(|_| panes == 2) else {
                    return false;
                };
                let Some((x0, y0)) = last_tab(window, 0) else {
                    return false;
                };
                dragged = Instant::now();
                press(drag((x0, y0), (x1, y1)), &pressed);
            }
            9 if pressed.get() => {
                let second = window.splits.borrow().get(1).map_or(0, |p| p.pages().len());
                if second != 2 && dragged.elapsed() < DROP {
                    return false;
                }
                println!("bench panes dragged into=middle panes={panes} second={second}");
                if panes != 2 || second != 2 {
                    fail(
                        "panes",
                        "the loupe's tab dragged onto the second pane's middle never moved there",
                    );
                }
                // Back onto the empty end of the first pane's bar, past its pinned grid, which
                // takes no other tab.
                let bar = window.splits.borrow().first().map(|p| p.bar.clone());
                let end = bar.and_then(|b| b.compute_bounds(&window.window));
                let end = end.map(|b| (b.x() + b.width() - 30.0, b.y() + b.height() / 2.0));
                let (Some((x0, y0)), Some((x1, y1))) = (last_tab(window, 1), end) else {
                    fail("panes", "the panes show no tabs");
                };
                dragged = Instant::now();
                press(drag((x0, y0), (x1, y1)), &pressed);
            }
            10 if pressed.get() => {
                let second = window.splits.borrow().get(1).map_or(0, |p| p.pages().len());
                if second != 1 && dragged.elapsed() < DROP {
                    return false;
                }
                println!("bench panes dragged into=bar panes={panes} second={second}");
                if panes != 2 || second != 1 {
                    fail(
                        "panes",
                        "the loupe's tab dragged onto the first pane's bar never moved there",
                    );
                }
                // Move to New Window on it, which a tab let go outside every window runs too, as
                // a drag let go over Xvfb's bare root window never ends.
                let page = (loupes.iter()).find_map(|l| window.page_of(&l.page));
                if let Some(page) = page {
                    window.bring_page(&page);
                }
                let _ = WidgetExt::activate_action(&window.window, "win.move-to-new-window", None);
                press("sleep 1".into(), &pressed);
            }
            11 if pressed.get() => {
                let windows = window.shell.windows();
                let apart = windows.get(1).is_some_and(|w| w.loose.get());
                println!("bench panes apart windows={} loose={apart}", windows.len());
                if !apart {
                    fail(
                        "panes",
                        "the loupe moved to a new window never opened in one of its own",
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

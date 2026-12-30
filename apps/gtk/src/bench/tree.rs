//! The Folders pane's drill, `VIOLETEAR_BENCH_TREE`, which adds an empty folder and a folder of a
//! few thousand photos to the library, opens the latter in the tree and picks photos through the
//! tree's own code and by clicks on its rows.

use super::{NEVER, WALKED, fail, ms, only_in_tmp, quit, soon, until};
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use violetear_core::Query;

/// The folder of many photos the drill adds, and how many.
const BURST: &str = "Burst";
const COUNT: usize = 3000;
/// The photo its photos are links to, and a photo of another folder it picks.
const SOURCE: &str = "2025/2025-08 Alps/IMG_0105.JPG";
/// A folder with RAW placeholders beside their JPEGs, and its parent, opened for the pictures.
const ALPS: [&str; 2] = ["2025", "2025/2025-08 Alps"];
/// A RAW placeholder its JPEG's stack hides, and a photo of a folder below its own.
const HIDDEN: &str = "2025/2025-08 Alps/IMG_0102.CR3";
const PANORAMA: &str = "2025/2025-08 Alps/Panoramas/IMG_0201.JPG";
/// A closed folder above the Alps one, which the clicks open and close.
const LISBON: &str = "2025/2025-03 Lisbon";
/// The empty folder the drill makes first, which no photo's news tells the tree of.
const EMPTY: &str = "Empty";
/// The seconds a wait lasts at most, as a busy machine may need them.
const LONG: u64 = 60;

/// `VIOLETEAR_BENCH_TREE`: makes the empty `Empty/` and prints `bench tree empty listed` once the
/// tree shows it, then adds `Burst/` with 3000 photos, links to one, waits for the watcher to bring
/// them into the index and the folder into the tree, then opens it and prints `bench tree expanded
/// rows=<n> photos=<m> <ms> longest-stall <ms>`, from opening it to the first frame with its rows,
/// and the longest the main loop went without a turn meanwhile, and fails unless they are in their
/// natural order, `IMG_2.JPG` before `IMG_10.JPG`. Then it opens the loupe on one of its photos
/// through the tree and prints `bench tree followed <rel>` once the tree's selection has followed
/// the loupe a step. With the grid in front on `Burst/` it picks a photo of the Alps folder and
/// prints `bench tree picked <rel> folder=<folder>` once the grid shows that folder with the photo
/// selected, and then `bench tree menu sections=<n>` once the Menu key has opened the photo menu on
/// its row, and `bench tree folder menu folder=<labels> root=<labels>` once the Menu key has opened
/// the Alps folder's menu and the root's. It picks a RAW a closed stack hides and then a photo
/// outside the stack and prints `bench tree stack closed <rel>` once the stack has closed again. By
/// clicks it picks the photo's row picked already and prints `bench tree clicked again <rel>` once
/// the grid has it selected again, opens it in the loupe by a double click, and prints `bench tree
/// clicked folder=<rel>` once a click has opened a folder, one on its arrow closed it and no more,
/// and a double click opened it alone, and then `bench tree clicked root open=true` once a click on
/// the root row has shown the whole library and neither it nor `-`, `/` or Shift+Left has closed
/// the root. A `shot` that is no `1` gets pictures of the tree with the Alps folder open, in light
/// as `<shot>` and in dark as `<shot>.dark.png`.
pub fn tree(window: &Rc<Window>, shot: PathBuf) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let library = until(&win, || {
            let window = weak.upgrade()?;
            window
                .grid()
                .filter(|g| WALKED.get() && g.store.n_items() > 0)?;
            window.library()
        })
        .await;
        let Some(root) = library.local().map(|l| l.root().to_path_buf()) else {
            fail("tree", "the library is no folder here");
        };
        only_in_tmp("tree", &root);
        if let Err(e) = std::fs::create_dir(root.join(EMPTY)) {
            fail("tree", &format!("cannot make {EMPTY}: {e}"));
        }
        soon(&win, LONG, "tree", NEVER, || {
            weak.upgrade()?.folders.expand(EMPTY, false).then_some(())
        })
        .await;
        println!("bench tree empty listed");
        let burst = root.join(BURST);
        if let Err(e) = std::fs::create_dir(&burst) {
            fail("tree", &format!("cannot make {}: {e}", burst.display()));
        }
        for n in 0..COUNT {
            let to = burst.join(format!("IMG_{n}.JPG"));
            if let Err(e) = std::fs::hard_link(root.join(SOURCE), &to) {
                fail("tree", &format!("cannot link {}: {e}", to.display()));
            }
        }
        // The watcher's walk of the new folder, then the tree's refresh after it.
        until(&win, || {
            let photos = library.photos(BURST, &Query::default()).ok()?;
            (photos.len() == COUNT).then_some(())
        })
        .await;
        let Some(window) = weak.upgrade() else {
            fail("tree", "the window went");
        };
        // The longest the main loop went without a turn meanwhile, by a tick every 2 ms.
        let (last, stall) = (
            Rc::new(Cell::new(Instant::now())),
            Rc::new(Cell::new(0.0f64)),
        );
        let ticker = glib::timeout_add_local(Duration::from_millis(2), {
            let (last, stall) = (last.clone(), stall.clone());
            move || {
                let gap = ms(last.replace(Instant::now()));
                stall.set(stall.get().max(gap));
                glib::ControlFlow::Continue
            }
        });
        let start = Instant::now();
        until(&win, || window.folders.expand(BURST, true).then_some(())).await;
        until(&win, || (window.folders.rows().1 >= COUNT).then_some(())).await;
        next_frame(&window).await;
        ticker.remove();
        let (rows, photos) = window.folders.rows();
        println!(
            "bench tree expanded rows={rows} photos={photos} {:.1} longest-stall {:.1}",
            ms(start),
            stall.get()
        );
        let natural: Vec<String> = (0..COUNT).map(|n| format!("{BURST}/IMG_{n}.JPG")).collect();
        if window.folders.names(BURST) != natural {
            fail("tree", "the photos of Burst are not in their natural order");
        }
        // Opened through the tree, as Enter on its row does, and followed a step on.
        let middle = format!("{BURST}/IMG_{}.JPG", COUNT / 2);
        window.pick_photo(&middle, true);
        let Some(loupe) = window.loupe() else {
            fail("tree", "no loupe");
        };
        until(&win, || (loupe.item()?.rel() == middle).then_some(())).await;
        loupe.step(1);
        let next = format!("{BURST}/IMG_{}.JPG", COUNT / 2 + 1);
        soon(&win, LONG, "tree", NEVER, || {
            (window.folders.selected()? == next).then_some(())
        })
        .await;
        println!("bench tree followed {next}");
        // A photo of a folder the grid does not show, picked with the grid in front.
        for folder in ALPS {
            until(&win, || window.folders.expand(folder, true).then_some(())).await;
        }
        window.back_to_grid();
        window.show_folder(BURST);
        soon(&win, LONG, "tree", NEVER, || {
            window.grid()?.settled().then_some(())
        })
        .await;
        window.pick_photo(SOURCE, false);
        soon(&win, LONG, "tree", NEVER, || {
            let grid = window.grid()?;
            let selected = grid.selected();
            let picked = selected.len() == 1 && selected[0].rel() == SOURCE;
            (picked && window.folders.selected()? == SOURCE).then_some(())
        })
        .await;
        let folder = window.grid().map(|g| g.folder()).unwrap_or_default();
        println!("bench tree picked {SOURCE} folder={folder}");
        // The photo menu on the row picked, by the Menu key with the tree holding the keyboard.
        super::loupe::xtest("move 150 400; focus").await;
        window.folders.focus();
        super::loupe::xtest("key Menu").await;
        let none = "the Menu key opened no menu on the photo's row";
        let items = soon(&win, LONG, "tree", none, || window.folders.menu_open()).await;
        println!("bench tree menu sections={items}");
        super::loupe::xtest("key Escape; sleep 0.2").await;
        // A folder's menu and the root's, by the Menu key on their rows, picked as a click picks
        // them.
        let mut menus = Vec::new();
        for (folder, name) in [(ALPS[1], "folder"), ("", "root")] {
            window.pick_folder(folder);
            window.folders.follow(folder);
            window.folders.focus();
            super::loupe::xtest("key Menu").await;
            let none = "the Menu key opened no menu on a folder's row";
            soon(&win, LONG, "tree", none, || window.folders.menu_open()).await;
            let labels = window.folders.menu_labels();
            menus.push(format!("{name}={}", labels.join(",")));
            super::loupe::xtest("key Escape; sleep 0.2").await;
        }
        let said = menus.join(" ");
        println!("bench tree folder menu {said}");
        if said
            != "folder=Open in Terminal,Open in Files,Hide from Grid root=Open in Terminal,Open in Files"
        {
            fail("tree", "a folder's menu offers no Open in Files");
        }
        // A pick of a photo a closed stack hides opens the stack, and the next photo picked
        // outside it closes it.
        window.pick_photo(HIDDEN, false);
        soon(&win, LONG, "tree", NEVER, || {
            (window.grid()?.items()).find(|i| i.rel() == HIDDEN)?;
            Some(())
        })
        .await;
        window.pick_photo(PANORAMA, false);
        soon(&win, LONG, "tree", NEVER, || {
            let grid = window.grid()?;
            let picked = grid.selected().first()?.rel() == PANORAMA;
            (picked && !grid.items().any(|i| i.rel() == HIDDEN)).then_some(())
        })
        .await;
        println!("bench tree stack closed {HIDDEN}");
        // A click on the row picked already picks it again, where the grid selected another.
        window.folders.expand(BURST, false);
        click(&window, SOURCE, false, 1).await;
        let Some(grid) = window.grid() else {
            fail("tree", "no grid");
        };
        let only = |rel: &str| {
            let selected = grid.selected();
            selected.len() == 1 && selected[0].rel() == rel
        };
        soon(&win, LONG, "tree", NEVER, || only(SOURCE).then_some(())).await;
        let Some(other) = grid.items().find(|i| i.rel() != SOURCE) else {
            fail("tree", "the grid holds no other photo");
        };
        grid.select(&other);
        if window.folders.selected().as_deref() != Some(SOURCE) {
            fail(
                "tree",
                "the photo's row lost its selection as the grid selected another",
            );
        }
        click(&window, SOURCE, false, 1).await;
        soon(&win, LONG, "tree", NEVER, || only(SOURCE).then_some(())).await;
        println!("bench tree clicked again {SOURCE}");
        // A double click opens the photo in the loupe.
        click(&window, SOURCE, false, 2).await;
        soon(&win, LONG, "tree", NEVER, || {
            (loupe.item()?.rel() == SOURCE).then_some(())
        })
        .await;
        // A click opens a folder and shows it, one on its arrow closes it and no more, and a
        // double click leaves it as its first click did.
        click(&window, LISBON, false, 1).await;
        soon(&win, LONG, "tree", NEVER, || {
            let shown = window.grid()?.folder() == LISBON;
            (shown && window.folders.row_open(LISBON)?).then_some(())
        })
        .await;
        click(&window, LISBON, true, 1).await;
        soon(&win, LONG, "tree", NEVER, || {
            (window.folders.row_open(LISBON) == Some(false)).then_some(())
        })
        .await;
        click(&window, LISBON, false, 2).await;
        let why = "a double click did not leave the folder open as its first click did";
        soon(&win, LONG, "tree", why, || {
            window.folders.row_open(LISBON)?.then_some(())
        })
        .await;
        println!("bench tree clicked folder={LISBON}");
        window.folders.expand(LISBON, false);
        // A click on the root row shows the whole library and closes nothing, nor does a key
        // that closes a folder.
        click(&window, "", false, 1).await;
        soon(&win, LONG, "tree", NEVER, || {
            window.grid()?.folder().is_empty().then_some(())
        })
        .await;
        if window.folders.row_open(ALPS[1]) != Some(true) {
            fail("tree", "a click on the root row closed the tree");
        }
        window.folders.focus();
        super::loupe::xtest("key Home").await;
        for key in ["minus", "slash", "shift+Left", "ctrl+shift+Left"] {
            super::loupe::xtest(&format!("key {key}; sleep 0.3")).await;
            if window.folders.row_open(ALPS[1]) != Some(true) {
                fail("tree", &format!("{key} on the root row closed the tree"));
            }
        }
        println!("bench tree clicked root open=true");
        if shot != Path::new("1") {
            window.folders.expand(BURST, false);
            // The chrome the loupe's step faded, back as a pointer's motion brings it.
            crate::fade::show(&window);
            glib::timeout_future(Duration::from_millis(400)).await;
            next_frame(&window).await;
            super::shot(&window.window, &shot);
            crate::theme::apply(violetear_core::config::Theme::Dark);
            glib::timeout_future(Duration::from_millis(300)).await;
            next_frame(&window).await;
            super::shot(&window.window, &shot.with_extension("dark.png"));
        }
        quit(&win);
    });
}

/// Press and let go on the row of `rel` in the Folders pane, on its arrow with `arrow`,
/// `presses` times by XTEST, then wait longer than a double click takes.
async fn click(window: &Window, rel: &str, arrow: bool, presses: usize) {
    let Some((x, y)) = window.folders.point(rel, arrow, window.window.upcast_ref()) else {
        fail("tree", &format!("the row of {rel} is not on screen"));
    };
    let (sx, sy) = window.window.surface_transform();
    let press = "down; up; ".repeat(presses);
    // A busy machine may take up the second press of a double click later than GTK's 400 ms after the
    // first. GTK also counts no double click while the time of a click elsewhere still runs, so a
    // single click's is over at once.
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_double_click_time(if presses == 2 { 60_000 } else { 1 });
    }
    super::loupe::xtest(&format!(
        "move {:.0} {:.0}; {press}sleep 0.6",
        x + sx,
        y + sy
    ))
    .await;
}

/// Wait for the window's next frame to be painted.
pub(super) async fn next_frame(window: &Window) {
    let Some(clock) = window.window.frame_clock() else {
        return;
    };
    let (tx, rx) = futures_channel::oneshot::channel::<()>();
    let tx = std::cell::Cell::new(Some(tx));
    let handler = clock.connect_after_paint(move |_| {
        if let Some(tx) = tx.take() {
            let _ = tx.send(());
        }
    });
    window.window.queue_draw();
    let _ = rx.await;
    clock.disconnect(handler);
}

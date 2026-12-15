//! The Folders pane's drill, `COLIBRI_BENCH_TREE`, which adds an empty folder and a folder of a
//! few thousand photos to the library, opens the latter in the tree and picks photos through the
//! tree's own code.

use super::WALKED;
use super::dialogs::only_in_tmp;
use super::loupe::until;
use crate::window::Window;
use adw::prelude::*;
use colibri_core::Query;
use gtk::glib;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The folder of many photos the drill adds, and how many.
const BURST: &str = "Burst";
const COUNT: usize = 3000;
/// The photo its photos are links to, and a photo of another folder it picks.
const SOURCE: &str = "2025/2025-08 Alps/IMG_0105.JPG";
/// A folder with RAW placeholders beside their JPEGs, and its parent, opened for the pictures.
const ALPS: [&str; 2] = ["2025", "2025/2025-08 Alps"];
/// The empty folder the drill makes first, which no photo's news tells the tree of.
const EMPTY: &str = "Empty";

/// Exit 1 saying `why`.
fn fail(why: &str) -> ! {
    eprintln!("bench tree: {why}");
    std::process::exit(1);
}

/// `COLIBRI_BENCH_TREE`: makes the empty `Empty/` and prints `bench tree empty listed` once the
/// tree shows it, then adds `Burst/` with 3000 photos, links to one, waits for the watcher to
/// bring them into the index and the folder into the tree, then opens it and prints `bench tree
/// expanded rows=<n> photos=<m> <ms> longest-stall <ms>`, from opening it to the first frame with
/// its rows, and the longest the main loop went without a turn meanwhile. Then it opens the loupe
/// on one of its photos through the tree and prints `bench tree followed <rel>` once the tree's
/// selection has followed the loupe a step. With the grid in front on `Burst/` it picks a photo
/// of the Alps folder and prints `bench tree picked <rel> folder=<folder>` once the grid shows
/// that folder with the photo selected, and then `bench tree menu sections=<n>` once the Menu
/// key has opened the photo menu on its row. A `shot` that is no `1` gets pictures of the tree
/// with the Alps folder open, in light as `<shot>` and in dark as `<shot>.dark.png`.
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
            fail("the library is no folder here");
        };
        only_in_tmp("tree", &root);
        if let Err(e) = std::fs::create_dir(root.join(EMPTY)) {
            fail(&format!("cannot make {EMPTY}: {e}"));
        }
        soon(&win, || {
            weak.upgrade()?.folders.expand(EMPTY, false).then_some(())
        })
        .await;
        println!("bench tree empty listed");
        let burst = root.join(BURST);
        if let Err(e) = std::fs::create_dir(&burst) {
            fail(&format!("cannot make {}: {e}", burst.display()));
        }
        for n in 0..COUNT {
            let to = burst.join(format!("IMG_{n:05}.JPG"));
            if let Err(e) = std::fs::hard_link(root.join(SOURCE), &to) {
                fail(&format!("cannot link {}: {e}", to.display()));
            }
        }
        // The watcher's walk of the new folder, then the tree's refresh after it.
        until(&win, || {
            let photos = library.photos(BURST, &Query::default()).ok()?;
            (photos.len() == COUNT).then_some(())
        })
        .await;
        let Some(window) = weak.upgrade() else {
            std::process::exit(1);
        };
        // The longest the main loop went without a turn meanwhile, by a tick every 2 ms.
        let (last, stall) = (
            Rc::new(Cell::new(Instant::now())),
            Rc::new(Cell::new(0.0f64)),
        );
        let ticker = glib::timeout_add_local(Duration::from_millis(2), {
            let (last, stall) = (last.clone(), stall.clone());
            move || {
                let gap = last.replace(Instant::now()).elapsed().as_secs_f64() * 1000.0;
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
            start.elapsed().as_secs_f64() * 1000.0,
            stall.get()
        );
        // Opened through the tree, as Enter on its row does, and followed a step on.
        let middle = format!("{BURST}/IMG_{:05}.JPG", COUNT / 2);
        window.pick_photo(&middle, true);
        let Some(loupe) = window.loupe() else {
            fail("no loupe");
        };
        until(&win, || (loupe.item()?.rel() == middle).then_some(())).await;
        loupe.step(1);
        let next = format!("{BURST}/IMG_{:05}.JPG", COUNT / 2 + 1);
        soon(&win, || (window.folders.selected()? == next).then_some(())).await;
        println!("bench tree followed {next}");
        // A photo of a folder the grid does not show, picked with the grid in front.
        for folder in ALPS {
            until(&win, || window.folders.expand(folder, true).then_some(())).await;
        }
        window.back_to_grid();
        window.show_folder(BURST);
        soon(&win, || window.grid()?.settled().then_some(())).await;
        window.pick_photo(SOURCE, false);
        soon(&win, || {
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
        super::loupe::xtest("key Menu; sleep 0.4").await;
        let Some(items) = window.folders.menu_open() else {
            fail("the Menu key opened no menu on the photo's row");
        };
        println!("bench tree menu sections={items}");
        super::loupe::xtest("key Escape; sleep 0.2").await;
        if shot != Path::new("1") {
            window.folders.expand(BURST, false);
            // The chrome the loupe's step faded, back as a pointer's motion brings it.
            crate::fade::show(&window);
            glib::timeout_future(Duration::from_millis(400)).await;
            next_frame(&window).await;
            super::shot(&window.window, &shot);
            crate::theme::apply(colibri_core::config::Theme::Dark);
            glib::timeout_future(Duration::from_millis(300)).await;
            next_frame(&window).await;
            super::shot(&window.window, &shot.with_extension("dark.png"));
        }
        if let Some(app) = win.upgrade().and_then(|w| w.application()) {
            app.quit();
        }
    });
}

/// Wait at most ten seconds for `ready`, then fail.
async fn soon<T>(
    window: &glib::WeakRef<adw::ApplicationWindow>,
    ready: impl Fn() -> Option<T>,
) -> T {
    let start = Instant::now();
    until(window, || {
        if start.elapsed() > Duration::from_secs(10) {
            fail("what it waited for never came");
        }
        ready()
    })
    .await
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

//! The drills of the grid's chrome, `COLIBRI_BENCH_RESIZE` and `COLIBRI_BENCH_SEARCH`, which
//! resize the window and search the grid by real input through `build-aux/xtest.py`.

use super::WALKED;
use super::loupe::{until, xtest};
use super::tree::next_frame;
use crate::grid::Grid;
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// Exit 1 saying `why`.
fn fail(drill: &str, why: &str) -> ! {
    eprintln!("bench {drill}: {why}");
    std::process::exit(1);
}

/// The grid once the walk has landed and the cells on screen are painted.
fn painted(window: &Weak<Window>) -> Option<Rc<Grid>> {
    let grid = window.upgrade()?.grid()?;
    let ready = WALKED.get() && grid.settled() && grid.store.n_items() > 0;
    (ready && grid.painted().is_some()).then_some(grid)
}

/// Wait at most five seconds for `ready`, then fail saying `why`.
async fn soon<T>(
    window: &glib::WeakRef<adw::ApplicationWindow>,
    why: &str,
    ready: impl Fn() -> Option<T>,
) -> T {
    let start = Instant::now();
    until(window, || {
        if start.elapsed() > Duration::from_secs(5) {
            fail("search", why);
        }
        ready()
    })
    .await
}

/// The picture a drill was asked for, none for `1`.
fn asked(shot: PathBuf) -> Option<PathBuf> {
    (shot != Path::new("1")).then_some(shot)
}

/// Write the window to `shot` past the search bar's slide, once the cells on screen are painted.
async fn picture(window: &Rc<Window>, shot: Option<PathBuf>) {
    if let Some(shot) = shot {
        glib::timeout_future(Duration::from_millis(400)).await;
        let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
        until(&win, || painted(&weak)).await;
        next_frame(window).await;
        super::shot(&window.window, &shot);
    }
}

fn quit(window: &glib::WeakRef<adw::ApplicationWindow>) {
    if let Some(app) = window.upgrade().and_then(|w| w.application()) {
        app.quit();
    }
}

/// `COLIBRI_BENCH_RESIZE`: once the grid is painted, narrows the window to 1000 px and widens it
/// to 1400 px as a window manager would, keeping its height, and prints `bench resize
/// width=<w>-><w'> columns before=<n> after=<m> fits=<k>` half a second after each, the columns
/// laid out at either width and how many cells fit the wider one. It exits 1 unless the window
/// grew and the grid took the columns that fit without anything else laying it out again, which
/// it once did only as a photo was selected. A `shot` that is no `1` gets a picture of the window
/// after the resize.
pub fn resize(window: &Rc<Window>, shot: PathBuf) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let grid = until(&win, || painted(&weak)).await;
        // As tall as before, so no row comes into view whose thumbnails, landing, would lay the
        // grid out again anyway, and with the pointer on the sidebar, where no cell lights up.
        let size = || win.upgrade().map_or((0, 0), |w| (w.width(), w.height()));
        let height = size().1;
        xtest(&format!("move 150 600; resize 1000 {height}; sleep 0.5")).await;
        let ((width, _), (before, _)) = (size(), grid.columns());
        xtest(&format!("resize 1400 {height}; sleep 0.5")).await;
        let ((grown, _), (after, fits)) = (size(), grid.columns());
        println!(
            "bench resize width={width}->{grown} columns before={before} after={after} fits={fits}"
        );
        if grown <= width {
            fail("resize", "the window never grew");
        }
        if after as i32 != fits || after <= before {
            fail(
                "resize",
                "the grid never took the columns that fit the wider window",
            );
        }
        if let Some(window) = weak.upgrade() {
            picture(&window, asked(shot)).await;
        }
        quit(&win);
    });
}

/// `COLIBRI_BENCH_SEARCH`: with the grid painted, its search bar hidden and the Stacks toggle
/// shown, types `Ctrl+F` and `dscf` and prints `bench search shown photos=<n> of=<all>` once the
/// grid shows the matches. Enter hands the keyboard to the photos with the search kept, and
/// Escape there hides the bar, `bench search hidden photos=<all>` once every photo shows again.
/// `Ctrl+F` brings the query back and Escape in the bar hides it. With the loupe in front, where
/// `Ctrl+F` does nothing and the toggle is hidden, `Ctrl+Shift+F` brings the grid to the front
/// with the query, `bench search from-loupe query=dscf photos=<n>`. Last a smart album's search
/// shows the hidden bar with its own query, `bench search album query=<q> photos=<n>`. It exits 1
/// where any of it does not hold. A `shot` that is no `1` gets pictures of the window with the
/// bar shown as `<shot>` and hidden as `<shot>.hidden.png`.
pub fn search(window: &Rc<Window>, shot: PathBuf) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    let shot = asked(shot);
    glib::spawn_future_local(async move {
        let grid = until(&win, || painted(&weak)).await;
        let Some(window) = weak.upgrade() else {
            return;
        };
        let all = grid.store.n_items();
        if grid.searching() || !window.stacks.is_visible() {
            fail(
                "search",
                "the grid shows its search bar or hides the Stacks toggle",
            );
        }
        // The photos `query` matches while the bar shows it, or every photo while it is hidden.
        let shows = |query: &str| {
            let n = grid.store.n_items();
            let matched = match query.is_empty() {
                true => n == all,
                false => n > 0 && n < all,
            };
            let searching = grid.searching() == !query.is_empty();
            (searching && grid.search.text() == query && grid.settled() && matched).then_some(n)
        };
        // Whether the keyboard is on the photos, a cell or the view itself.
        let on_photos = || {
            let focus = gtk::prelude::GtkWindowExt::focus(&window.window);
            focus.is_some_and(|f| {
                f.is_ancestor(&grid.view) || f == *grid.view.upcast_ref::<gtk::Widget>()
            })
        };
        // Typed at once, as the bar slides in.
        xtest("move 700 400; focus; key ctrl+f; type dscf").await;
        let found = soon(&win, "Ctrl+F never searched", || shows("dscf")).await;
        println!("bench search shown photos={found} of={all}");
        picture(&window, shot.clone()).await;
        xtest("key Return; sleep 0.2").await;
        if !on_photos() || !grid.searching() {
            fail(
                "search",
                "Enter did not keep the search or hand the photos the keyboard",
            );
        }
        xtest("key Escape").await;
        let hidden = || shows("").filter(|_| on_photos());
        soon(&win, "Escape on the photos never hid the search", hidden).await;
        println!("bench search hidden photos={all}");
        picture(&window, shot.map(|s| s.with_extension("hidden.png"))).await;
        xtest("key ctrl+f").await;
        soon(&win, "Ctrl+F did not bring the query back", || {
            shows("dscf")
        })
        .await;
        xtest("key Escape").await;
        soon(&win, "Escape in the bar never hid it", || shows("")).await;
        window.open_loupe(0);
        xtest("sleep 0.3; key ctrl+f; sleep 0.3").await;
        if window.front() != Front::Loupe || grid.searching() || window.stacks.is_visible() {
            fail(
                "search",
                "Ctrl+F left the loupe or the Stacks toggle shows over it",
            );
        }
        xtest("key ctrl+shift+f").await;
        let front = || window.front() == Front::Grid && window.stacks.is_visible();
        let why = "Ctrl+Shift+F never brought the grid with its search";
        let found = soon(&win, why, || shows("dscf").filter(|_| front())).await;
        println!("bench search from-loupe query=dscf photos={found}");
        xtest("key Escape").await;
        soon(&win, "Escape never hid the search", || shows("")).await;
        let album = "rating:>=4";
        window.shell.update(|c| {
            c.smart_albums.push(colibri_core::config::SmartAlbum {
                name: "Best".to_string(),
                query: album.to_string(),
            })
        });
        window.search_library(album);
        let found = soon(&win, "a smart album never showed its search", || {
            shows(album).filter(|_| window.albums.picked())
        })
        .await;
        // A folder picked after it shows the folder whole.
        let folder = "2025";
        window.pick_folder(folder);
        let whole = |folder: &str| {
            let unsearched = !grid.searching() && grid.search.text().is_empty();
            (grid.folder() == folder && unsearched && grid.settled()).then(|| grid.store.n_items())
        };
        let why = "a folder picked after a smart album kept its search";
        let n = soon(&win, why, || whole(folder)).await;
        println!("bench search album query={album} photos={found} folder={folder} photos={n}");
        // A span picked by its row while the tree has another folder picked, which it picks the
        // root of, keeps its search until a folder is picked after it.
        window.folders.follow("2026");
        window.timeline.pick_first();
        let span = "taken:2025";
        let found = soon(&win, "a span of the timeline never kept its search", || {
            shows(span).filter(|_| window.timeline.picked())
        })
        .await;
        let folder = "2026";
        window.pick_folder(folder);
        let why = "a folder picked after a span of the timeline kept its search";
        let n = soon(&win, why, || whole(folder)).await;
        println!("bench search span query={span} photos={found} folder={folder} photos={n}");
        quit(&win);
    });
}

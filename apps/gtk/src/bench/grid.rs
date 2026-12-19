//! The grid's drills, `COLIBRI_BENCH_GRID`, which jumps it and unselects its photos, and those of
//! its chrome, `COLIBRI_BENCH_RESIZE` and `COLIBRI_BENCH_SEARCH`, which resize the window and
//! search the grid by real input through `build-aux/xtest.py`.

use super::loupe::xtest;
use super::tree::next_frame;
use super::{WALKED, fail, quit, soon, until};
use crate::grid::Grid;
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// The grid once the walk has landed and the cells on screen are painted.
fn painted(window: &Weak<Window>) -> Option<Rc<Grid>> {
    let grid = window.upgrade()?.grid()?;
    let ready = WALKED.get() && grid.settled() && grid.store.n_items() > 0;
    (ready && grid.painted().is_some()).then_some(grid)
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

/// `COLIBRI_BENCH_GRID`: prints `bench grid painted <ms> <n>`, from `main` to the first frame with
/// a thumbnail, or the broken-image sign, in every cell on screen, `n` of them thumbnails. Once
/// the bulk copy's photos are in, each on its own, it jumps to the middle photo, as the loupe
/// hands one back far down the grid, and prints `bench grid jumped on-screen=<n> late=<k>` at the
/// first frame with every cell on screen painted, `k` counting the batches of thumbnails since
/// that went with a cell off screen while one on screen waited. It exits 1 where any did, as the
/// one cell bound first going alone and the rows above the view loading first did. Then it
/// unselects every photo ([`unselect`]) and drops a batch on its way ([`dropped`]).
pub fn grid(window: &Rc<Window>) {
    let (step, from) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
    super::after_paint(window, move |window| {
        let Some(grid) = window.grid().filter(|_| WALKED.get()) else {
            return false;
        };
        let cells = grid.cells();
        let on_screen = || cells.iter().filter(|(shown, _)| *shown);
        match step.get() {
            0 => {
                let Some(n) = grid.painted() else {
                    return false;
                };
                println!("bench grid painted {} {n}", crate::ms());
                if n == 0 {
                    fail("grid", "no cell shows a thumbnail");
                }
                // Every photo on its own, as the bulk copy's, one shot linked 3000 times, are one
                // burst.
                window.stacks.set_active(false);
                step.set(1);
            }
            1 if grid.store.n_items() > 3000 && grid.settled() && grid.painted().is_some() => {
                from.set(grid.late());
                let middle = grid.store.item(grid.store.n_items() / 2);
                if let Some(item) = middle.and_downcast::<crate::item::Item>() {
                    grid.select(&item);
                }
                step.set(2);
            }
            // Until the cells of the middle are bound, none of whose photos has a thumbnail yet.
            2 if on_screen().any(|(_, painted)| !painted) => step.set(3),
            3 if on_screen().all(|(_, painted)| *painted) => {
                let (shown, late) = (on_screen().count(), grid.late() - from.get());
                println!("bench grid jumped on-screen={shown} late={late}");
                if late > 0 {
                    fail("grid", "the cells on screen waited for others' thumbnails");
                }
                step.set(4);
                glib::spawn_future_local(unselect(window.window.downgrade(), grid));
            }
            _ => {}
        }
        false
    });
}

/// The grid drill's last step: `Ctrl+Shift+A` unselects every photo, the grid asks the library
/// again, and `bench grid unselected kept=true` once that answer has landed with none selected.
async fn unselect(win: glib::WeakRef<adw::ApplicationWindow>, grid: Rc<Grid>) {
    xtest("move 700 400; focus; key ctrl+shift+a").await;
    let none = || grid.selected().is_empty().then_some(());
    soon(&win, 5, "grid", "Ctrl+Shift+A left a photo selected", none).await;
    grid.refresh();
    let answered = || grid.settled().then_some(());
    soon(&win, 5, "grid", "the grid never answered", answered).await;
    if none().is_none() {
        fail("grid", "an answer selected a photo again");
    }
    println!("bench grid unselected kept=true");
    dropped(&win, &grid).await;
    quit(&win);
}

/// The grid drill's leg for a batch's cancel: with each thumbnail held back 400 ms before it is
/// made, it jumps to the last photo, whose cells none has painted, and once their batch is on its
/// way on to a quarter of the way down, so the cells let their photos go. It prints `bench grid
/// dropped=<n> back=painted` once jumping back to the last photo painted its cells again, `n`
/// counting the photos batches dropped, and exits 1 where none was dropped or the dropped photos
/// never came back.
async fn dropped(win: &glib::WeakRef<adw::ApplicationWindow>, grid: &Rc<Grid>) {
    use std::sync::atomic::Ordering;
    let jump = |at: u32| {
        if let Some(item) = grid.store.item(at).and_downcast::<crate::item::Item>() {
            grid.select(&item);
        }
    };
    let (last, before) = (grid.store.n_items() - 1, grid.dropping().1);
    crate::decodes::DELAY_MS.store(400, Ordering::Relaxed);
    jump(last);
    let sent = || (grid.dropping().0 > 0).then_some(());
    soon(win, 10, "grid", "the last photos' batch never went", sent).await;
    jump(last / 4);
    let why = "a batch whose cells let their photos go made them all the same";
    soon(win, 10, "grid", why, || {
        (grid.dropping().1 > before).then_some(())
    })
    .await;
    crate::decodes::DELAY_MS.store(0, Ordering::Relaxed);
    jump(last);
    let painted = || {
        let cells = grid.cells();
        let mut shown = cells.iter().filter(|(shown, _)| *shown).peekable();
        (shown.peek().is_some() && shown.all(|(_, painted)| *painted)).then_some(())
    };
    soon(
        win,
        10,
        "grid",
        "the dropped photos never came back",
        painted,
    )
    .await;
    println!(
        "bench grid dropped={} back=painted",
        grid.dropping().1 - before
    );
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
/// with the query, `bench search from-loupe query=dscf photos=<n>`. Then a smart album's search
/// shows the hidden bar with its own query, `bench search album query=<q> photos=<n>`, a click on
/// a year of the timeline opens and picks it, a second closes it and a double click leaves it
/// open, `bench search timeline clicks open=[true, false, true]`, and the year and No Date count
/// fewer with stacks than with every photo on its own, `bench search timeline stacked 2025=<n>
/// none=<m> flat 2025=<n> none=<m>` (pictures at `<shot>.stacked.png` and `<shot>.flat.png`),
/// and fewer stacks again as soon as the burst gap is a year, `bench search timeline gap
/// 2025=<n>-><m>`. Once
/// Escape has hidden it, `Ctrl+F` and BackSpace pressed at once empty it, `bench search backspace
/// photos=<all>`. It exits 1 where any of it does not hold. A `shot` that is no `1` gets pictures
/// of the window with the bar shown as `<shot>` and hidden as `<shot>.hidden.png`.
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
        let found = soon(&win, 5, "search", "Ctrl+F never searched", || shows("dscf")).await;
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
        soon(
            &win,
            5,
            "search",
            "Escape on the photos never hid the search",
            hidden,
        )
        .await;
        println!("bench search hidden photos={all}");
        picture(
            &window,
            shot.clone().map(|s| s.with_extension("hidden.png")),
        )
        .await;
        xtest("key ctrl+f").await;
        soon(
            &win,
            5,
            "search",
            "Ctrl+F did not bring the query back",
            || shows("dscf"),
        )
        .await;
        xtest("key Escape").await;
        soon(&win, 5, "search", "Escape in the bar never hid it", || {
            shows("")
        })
        .await;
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
        let found = soon(&win, 5, "search", why, || shows("dscf").filter(|_| front())).await;
        println!("bench search from-loupe query=dscf photos={found}");
        xtest("key Escape").await;
        soon(&win, 5, "search", "Escape never hid the search", || {
            shows("")
        })
        .await;
        let album = "rating:>=4";
        window.shell.update(|c| {
            c.smart_albums.push(colibri_core::config::SmartAlbum {
                name: "Best".to_string(),
                query: album.to_string(),
            })
        });
        window.search_library(album);
        let found = soon(
            &win,
            5,
            "search",
            "a smart album never showed its search",
            || shows(album).filter(|_| window.albums.picked()),
        )
        .await;
        // A folder picked after it shows the folder whole.
        let folder = "2025";
        window.pick_folder(folder);
        let whole = |folder: &str| {
            let unsearched = !grid.searching() && grid.search.text().is_empty();
            (grid.folder() == folder && unsearched && grid.settled()).then(|| grid.store.n_items())
        };
        let why = "a folder picked after a smart album kept its search";
        let n = soon(&win, 5, "search", why, || whole(folder)).await;
        println!("bench search album query={album} photos={found} folder={folder} photos={n}");
        // A span picked by its row while the tree has another folder picked, which it picks the
        // root of, keeps its search until a folder is picked after it.
        window.folders.follow("2026");
        window.timeline.pick_first();
        let span = "taken:2025";
        let found = soon(
            &win,
            5,
            "search",
            "a span of the timeline never kept its search",
            || shows(span).filter(|_| window.timeline.picked()),
        )
        .await;
        let folder = "2026";
        window.pick_folder(folder);
        let why = "a folder picked after a span of the timeline kept its search";
        let n = soon(&win, 5, "search", why, || whole(folder)).await;
        println!("bench search span query={span} photos={found} folder={folder} photos={n}");
        // A click on a year's row opens and picks it, a second closes it, and a double click
        // leaves it as its first click did.
        window.show_sidebar();
        window.panes.set_visible_child_name("library");
        // Laid out first, as the pane was not shown before.
        glib::timeout_future(Duration::from_millis(400)).await;
        next_frame(&window).await;
        let mut open = Vec::new();
        for presses in [1, 1, 2] {
            let row = soon(
                &win,
                5,
                "search",
                "the timeline shows no row of 2025",
                || window.timeline.row("2025", window.window.upcast_ref()),
            )
            .await;
            let ((x, y), _) = row;
            let (sx, sy) = window.window.surface_transform();
            let press = "down; up; ".repeat(presses);
            xtest(&format!(
                "move {:.0} {:.0}; {press}sleep 0.6",
                x + sx,
                y + sy
            ))
            .await;
            let row = window.timeline.row("2025", window.window.upcast_ref());
            open.push(row.is_some_and(|(_, open)| open));
        }
        println!("bench search timeline clicks open={open:?}");
        if open != [true, false, true] {
            fail(
                "search",
                "a click on a year of the timeline did not open or close it, or a double click did not leave it as its first click did",
            );
        }
        let why = "a click on a year of the timeline never picked it";
        soon(&win, 5, "search", why, || {
            shows(span).filter(|_| window.timeline.picked())
        })
        .await;
        // The timeline counts each stack once while stacks show, and every file without them,
        // a CR3 on its JPEG's day.
        let counts = || ["2025", "none"].map(|key| window.timeline.count(key).unwrap_or(0));
        let stacked = counts();
        picture(
            &window,
            shot.clone().map(|s| s.with_extension("stacked.png")),
        )
        .await;
        window.stacks.set_active(false);
        let why = "the timeline never counted every photo on its own";
        let flat = soon(&win, 5, "search", why, || {
            Some(counts()).filter(|c| *c != stacked)
        })
        .await;
        picture(&window, shot.clone().map(|s| s.with_extension("flat.png"))).await;
        println!(
            "bench search timeline stacked 2025={} none={} flat 2025={} none={}",
            stacked[0], stacked[1], flat[0], flat[1]
        );
        if stacked[0] >= flat[0] {
            fail(
                "search",
                "the timeline counted a stack more than once while stacks show",
            );
        }
        window.stacks.set_active(true);
        let why = "the timeline never counted the stacks again";
        soon(&win, 5, "search", why, || {
            Some(counts()).filter(|c| *c == stacked)
        })
        .await;
        // A burst gap of a year joins each camera's shots, which the timeline counts at once.
        let gap = window.shell.config.borrow().burst_gap_s;
        window.shell.update(|c| c.burst_gap_s = 365.0 * 86_400.0);
        let why = "the timeline never counted the stacks of a longer burst gap";
        let joined = soon(&win, 5, "search", why, || {
            Some(counts()).filter(|c| c[0] < stacked[0])
        })
        .await;
        window.shell.update(|c| c.burst_gap_s = gap);
        soon(&win, 5, "search", why, || {
            Some(counts()).filter(|c| *c == stacked)
        })
        .await;
        println!(
            "bench search timeline gap 2025={}->{}",
            stacked[0], joined[0]
        );
        window.panes.set_visible_child_name("folders");
        // Back to the whole library, which the BackSpace step counts against.
        window.pick_folder("");
        // BackSpace pressed as the bar slides in, with no pause after Ctrl+F, empties the query
        // it brought back all selected.
        xtest("key Escape").await;
        soon(&win, 5, "search", "Escape never hid the search", || {
            shows("")
        })
        .await;
        // Slid shut, so the next Ctrl+F slides it in again.
        glib::timeout_future(Duration::from_millis(800)).await;
        xtest("keydown ctrl; keydown f; keyup f; keyup ctrl; keydown BackSpace; keyup BackSpace")
            .await;
        let emptied = || {
            let n = grid.store.n_items();
            let empty = grid.searching() && grid.search.text().is_empty();
            (empty && grid.settled() && n == all).then_some(n)
        };
        let why = "BackSpace as the bar slid in never reached it";
        let found = soon(&win, 5, "search", why, emptied).await;
        println!("bench search backspace photos={found}");
        quit(&win);
    });
}

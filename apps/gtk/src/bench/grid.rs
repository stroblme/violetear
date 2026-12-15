//! The drill of the grid's layout, `COLIBRI_BENCH_RESIZE`, which resizes the window by real input
//! through `build-aux/xtest.py`.

use super::WALKED;
use super::loupe::{until, xtest};
use super::tree::next_frame;
use crate::grid::Grid;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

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

/// Write the window to `shot` once a frame has painted it, unless `shot` is `1`.
async fn picture(window: &Window, shot: &Path) {
    if shot != Path::new("1") {
        next_frame(window).await;
        super::shot(&window.window, shot);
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
            picture(&window, &shot).await;
        }
        quit(&win);
    });
}

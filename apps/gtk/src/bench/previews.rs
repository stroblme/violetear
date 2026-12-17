//! The drills of what stands in for a file colibri does not decode: `COLIBRI_BENCH_RAW`, a RAW's
//! cell and loupe from its embedded preview.

use super::{fail, quit, ready, soon, until};
use crate::decodes::Shown;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// The generated library's folder of RAW+JPEG pairs, the JPEG the drill writes a DNG of beside
/// it, and the pair whose zero-byte CR3 stays.
const ALPS: &str = "2025/2025-08 Alps";
const JPEG: &str = "IMG_0106.JPG";
const DNG: &str = "IMG_0106.DNG";
const EMPTY: &str = "IMG_0102.CR3";

/// `COLIBRI_BENCH_RAW`: write a DNG of `IMG_0106.JPG` beside it, show the Alps folder with every
/// photo on its own and print `bench raw cell thumbnail=<w>x<h> placeholder=missing` once the
/// DNG's cell shows its preview and the zero-byte CR3's the broken-image sign. Then open the DNG
/// in the loupe and print `bench raw loupe shown=<w>x<h> full=<w>x<h> editable=false`, exiting 1
/// where the loupe shows another size than the preview's or offers it to the editor. A folder in
/// place of `1` takes pictures of the grid and the loupe into it.
pub fn raw(window: &Rc<Window>, shots: PathBuf) {
    let window = window.clone();
    glib::spawn_future_local(async move {
        let win = window.window.downgrade();
        let root = until(&win, || ready(&window, 1, "raw")).await;
        let alps = root.join(ALPS);
        let jpeg = std::fs::read(alps.join(JPEG)).unwrap_or_else(|e| fail("raw", &e.to_string()));
        let taken = (colibri_core::exif::read(&alps.join(JPEG)).ok())
            .and_then(|exif| exif.taken)
            .map(|t| t.format("%Y:%m:%d %H:%M:%S").to_string())
            .unwrap_or_default();
        let dng = colibri_core::testing::dng(&jpeg, 1, &taken);
        std::fs::write(alps.join(DNG), dng).unwrap_or_else(|e| fail("raw", &e.to_string()));
        window.show_folder(ALPS);
        if window.shell.config.borrow().stacks
            && let Some(grid) = window.grid()
        {
            grid.stack_key(gdk::Key::s, gdk::ModifierType::empty());
        }
        let why = "the DNG's cell never showed its preview beside the CR3's broken-image sign";
        let cell = soon(&win, 20, "raw", why, || {
            let grid = window.grid()?;
            let item = |name| grid.items().find(|i| i.rel().ends_with(name));
            let thumbnail = item(DNG)?.thumbnail()?;
            item(EMPTY)?
                .missing()
                .then(|| (thumbnail.width(), thumbnail.height()))
        })
        .await;
        println!(
            "bench raw cell thumbnail={}x{} placeholder=missing",
            cell.0, cell.1
        );
        picture(&window, &shots, "raw-grid.png").await;

        let at = (window.grid()).and_then(|grid| grid.items().position(|i| i.rel().ends_with(DNG)));
        window.open_loupe(at.unwrap_or_else(|| fail("raw", "the grid lost the DNG")) as u32);
        let why = "the DNG never showed in the loupe";
        let (shown, full, editable) = soon(&win, 20, "raw", why, || {
            let loupe = window.loupe()?;
            let Some(Shown::Photo { texture, full, .. }) = loupe.viewer().shown() else {
                return None;
            };
            let shown = (texture.width(), texture.height());
            Some((shown, full, loupe.pixels().is_some()))
        })
        .await;
        println!(
            "bench raw loupe shown={}x{} full={}x{} editable={editable}",
            shown.0, shown.1, full.0, full.1
        );
        if shown != (600, 400) || full != shown || editable {
            fail("raw", "the loupe showed the DNG as other than its preview");
        }
        picture(&window, &shots, "raw-loupe.png").await;
        quit(&win);
    });
}

/// Write the window to `name` in `shots` once the frames since have painted, none for `1`.
async fn picture(window: &Rc<Window>, shots: &Path, name: &str) {
    if shots != Path::new("1") {
        glib::timeout_future(Duration::from_millis(600)).await;
        while !super::shot(&window.window, &shots.join(name)) {
            glib::timeout_future(Duration::from_millis(50)).await;
        }
    }
}

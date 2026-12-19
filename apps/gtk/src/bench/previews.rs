//! The drills of what stands in for a file colibri does not decode: `COLIBRI_BENCH_RAW`, a RAW's
//! cell and loupe from its embedded preview, and `COLIBRI_BENCH_FRAME`, a video's cell from its
//! first frame.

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

/// The generated library's folder of videos, the first of which `make drills` makes a real clip
/// of, while the second stays a zero-byte placeholder.
const FAMILY: &str = "2026/2026-01 Family";
const CLIP: &str = "PXL_20260101_150300000.mp4";
const NO_CLIP: &str = "PXL_20260101_154500000.mp4";

/// `COLIBRI_BENCH_RAW`: write a DNG of `IMG_0106.JPG` beside it, show the Alps folder with every
/// photo on its own and print `bench raw cell thumbnail=<w>x<h> placeholder=missing` once the
/// DNG's cell shows its preview and the zero-byte CR3's the broken-image sign. Then open the DNG
/// in the loupe and print `bench raw loupe shown=<w>x<h> full=<w>x<h> editable=false`, exiting 1
/// where the loupe shows another size than the preview's or develops it before it is edited.
/// Then edit it ([`edit_raw`]). A folder in place of `1` takes pictures of the grid, the loupe and
/// the development into it.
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
        edit_raw(&window, &root, &shots).await;
        quit(&win);
    });
}

/// Bring the Edit pane to the front, which develops the loupe's DNG at half size for it, and
/// print `bench raw developed=<w>x<h> full=<w>x<h> colours=true overwrite=false` once the loupe
/// shows the development at the RAW's whole size, in the colours of the JPEG it recorded, with
/// Overwrite not offered. Then brighten it by an EV, zoom to 100 %, which renders the part in view
/// from the RAW developed whole, and save it through Save As's own save, printing `bench raw
/// brighter=true part=<w>x<h> saved=<w>x<h> camera=<camera> ok` once the file holds the whole
/// photo with the RAW's camera and the photo nothing unsaved.
async fn edit_raw(window: &Rc<Window>, root: &Path, shots: &Path) {
    let win = window.window.downgrade();
    let jpeg = thumb_pixels(&root.join(ALPS).join(JPEG));
    window.edit.present();
    let why = "the Edit pane never took the DNG's development";
    let developed = soon(&win, 30, "raw", why, || {
        let pixels = window.loupe()?.pixels()?;
        let item = window.edit.item().filter(|i| i.rel().ends_with(DNG))?;
        Some((item, pixels.width, pixels.height))
    })
    .await;
    let (item, w, h) = developed;
    let why = "the loupe never showed the DNG's development";
    let (texture, full) = soon(&win, 30, "raw", why, || {
        let loupe = window.loupe()?;
        let Some(Shown::Photo { texture, full, .. }) = loupe.viewer().shown() else {
            return None;
        };
        ((texture.width(), texture.height()) == (w as i32, h as i32)).then_some((texture, full))
    })
    .await;
    let colours = mean(&texture)
        .iter()
        .zip(mean_rgba(&jpeg))
        .all(|(a, b)| (a - b).abs() < 6.0);
    let overwrite = (window.window.lookup_action("overwrite"))
        .and_downcast::<gtk::gio::SimpleAction>()
        .is_some_and(|a| a.is_enabled());
    println!(
        "bench raw developed={w}x{h} full={}x{} colours={colours} overwrite={overwrite}",
        full.0, full.1
    );
    if full != (600, 400) || !colours || overwrite {
        fail(
            "raw",
            "the development was not the RAW's colours at its size, or Overwrite was offered",
        );
    }
    picture(window, shots, "raw-developed.png").await;

    let before = mean(&texture);
    window.edit.slide("exposure", 1.0);
    let why = "the brightened DNG never rendered";
    soon(&win, 30, "raw", why, || {
        let loupe = window.loupe()?;
        let Some(Shown::Photo { texture, .. }) = loupe.viewer().shown() else {
            return None;
        };
        let after = mean(&texture);
        (after.iter().sum::<f64>() > before.iter().sum::<f64>() + 30.0).then_some(())
    })
    .await;
    let loupe = window
        .loupe()
        .unwrap_or_else(|| fail("raw", "the loupe is gone"));
    loupe.set_zoom(Some(1.0));
    let why = "the part at 100 % never rendered from the DNG developed whole";
    let part = soon(&win, 30, "raw", why, || {
        let (w, h, _) = loupe.part_shown()?;
        loupe.part_settled().then_some((w, h))
    })
    .await;
    let params = window.edit.params(&item.rel());
    let folder = root
        .parent()
        .map(|p| p.join("raw-export"))
        .unwrap_or_default();
    let dest = folder.join("IMG_0106.jpg");
    let _ = std::fs::create_dir_all(&folder);
    let opts = colibri_core::export::ExportOptions::default();
    crate::edit::save::save_to(window, &item, params, dest.clone(), opts)
        .await
        .unwrap_or_else(|why| fail("raw", &why));
    let saved = colibri_core::decode::decode(&dest).unwrap_or_else(|e| fail("raw", &e.to_string()));
    let camera = (colibri_core::exif::read(&dest))
        .map(|e| e.camera())
        .unwrap_or_default();
    let size = saved.size;
    println!(
        "bench raw brighter=true part={}x{} saved={}x{} camera={camera} ok",
        part.0, part.1, size.0, size.1
    );
    if size != (600, 400) || camera != "Canon EOS R6" || window.edit.unsaved(&item.rel()) {
        fail(
            "raw",
            "the saved RAW was not the whole photo with its camera, or still reads as unsaved",
        );
    }
}

/// The JPEG at `path` in sRGB as a thumbnail reads it, whole.
fn thumb_pixels(path: &Path) -> image::RgbaImage {
    colibri_core::thumb::pixels(path, u32::MAX)
        .unwrap_or_else(|e| fail("raw", &e.to_string()))
        .0
}

/// The mean red, green and blue of `texture`, read back as RGBA, where a plain download gives
/// the bytes in the order of Cairo's ARGB words.
fn mean(texture: &gdk::Texture) -> [f64; 3] {
    let (w, h) = (texture.width() as u32, texture.height() as u32);
    let mut downloader = gdk::TextureDownloader::new(texture);
    downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = downloader.download_bytes();
    let rgba = (bytes.chunks(stride).take(h as usize))
        .flat_map(|row| &row[..w as usize * 4])
        .copied()
        .collect();
    mean_rgba(&image::RgbaImage::from_raw(w, h, rgba).expect("four bytes a pixel"))
}

fn mean_rgba(image: &image::RgbaImage) -> [f64; 3] {
    let n = f64::from(image.width() * image.height());
    let mut sum = [0.0; 3];
    for px in image.pixels() {
        for c in 0..3 {
            sum[c] += f64::from(px[c]);
        }
    }
    sum.map(|v| v / n)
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

/// `COLIBRI_BENCH_FRAME`: show the Family folder, whose first video `make drills` made a real clip
/// of colour bars, and print `bench frame clip=<w>x<h> bars=true placeholder=missing cached=true`
/// once the clip's cell shows a frame, its leftmost bar unlike its rightmost, that the shared
/// cache holds as its thumbnail, while the zero-byte video keeps the broken-image sign and is
/// noted as failed. A folder in place of `1` takes a picture of the grid into it.
pub fn frame(window: &Rc<Window>, shots: PathBuf) {
    let window = window.clone();
    glib::spawn_future_local(async move {
        let win = window.window.downgrade();
        let root = until(&win, || ready(&window, 1, "frame")).await;
        window.show_folder(FAMILY);
        let item = |name: &str| window.grid()?.items().find(|i| i.rel().ends_with(name));
        let why = "the clip's cell never showed a frame";
        let texture = soon(&win, 20, "frame", why, || item(CLIP)?.thumbnail()).await;
        let thumbnails = colibri_core::paths::thumbnails_dir();
        let why = "the placeholder was never noted as a video no frame could be made of";
        let empty = root.join(FAMILY).join(NO_CLIP);
        soon(&win, 20, "frame", why, || {
            colibri_core::thumb::failed(&thumbnails, &empty).then_some(())
        })
        .await;
        let placeholder = item(NO_CLIP).is_some_and(|i| i.missing() && i.thumbnail().is_none());
        let (w, h) = (texture.width() as usize, texture.height() as usize);
        let mut rgba = vec![0u8; w * h * 4];
        texture.download(&mut rgba, w * 4);
        let at = |x: usize| &rgba[x * 4..x * 4 + 3];
        let bars = (at(w / 14).iter().zip(at(w - w / 14))).any(|(a, b)| a.abs_diff(*b) > 64);
        let edge = crate::grid::thumb_edge(window.window.scale_factor());
        let cached =
            colibri_core::thumb::thumbnail(&thumbnails, &root.join(FAMILY).join(CLIP), edge);
        println!(
            "bench frame clip={w}x{h} bars={bars} placeholder={} cached={}",
            if placeholder { "missing" } else { "shown" },
            cached.is_ok()
        );
        if !bars || !placeholder || cached.is_err() {
            fail(
                "frame",
                "the clip's frame was no frame of it, never reached the cache, or the placeholder showed one",
            );
        }
        picture(&window, &shots, "frame-grid.png").await;
        quit(&win);
    });
}

//! The drills of what stands in for a file violetear does not decode: `VIOLETEAR_BENCH_RAW`, a
//! RAW's cell and loupe from its embedded preview, and `VIOLETEAR_BENCH_FRAME`, a video's cell and
//! its tile in survey from one of its frames.

use super::{fail, quit, ready, soon, until};
use crate::decodes::Shown;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The generated library's folder of RAW+JPEG pairs, the JPEG the drill writes a DNG of beside
/// it, one with a preview and one without, and the pair whose zero-byte CR3 stays.
const ALPS: &str = "2025/2025-08 Alps";
const JPEG: &str = "IMG_0106.JPG";
const DNG: &str = "IMG_0106.DNG";
const BARE: &str = "BARE_0106.DNG";
const EMPTY: &str = "IMG_0102.CR3";

/// The generated library's folder of videos, the first of which `make drills` makes a real clip
/// of, while the second stays a zero-byte placeholder.
const FAMILY: &str = "2026/2026-01 Family";
const CLIP: &str = "PXL_20260101_150300000.mp4";
const NO_CLIP: &str = "PXL_20260101_154500000.mp4";

/// `VIOLETEAR_BENCH_RAW`: write a DNG of `IMG_0106.JPG` beside it, show the Alps folder with every
/// photo on its own and print `bench raw cell thumbnail=<w>x<h> placeholder=missing` once the
/// DNG's cell shows its preview and the zero-byte CR3's the broken-image sign. Zoom the grid in and
/// print `bench raw zoomed thumbnail=<w>x<h>` once the DNG's thumbnail has grown with its cell.
/// Then open the DNG in the loupe and print `bench raw loupe developed=<w>x<h> full=<w>x<h>
/// colours=true` once it shows the development at half size, the RAW's whole size counted, in the
/// colours of the JPEG it recorded one EV up. Then edit it ([`edit_raw`]), and print `bench raw bare cell=true
/// developed=<w>x<h> full=<w>x<h>` once a DNG that holds no preview shows its development in its
/// cell and the loupe. A folder in place of `1` takes pictures of the grid, the loupe and the Edit
/// pane into it.
pub fn raw(window: &Rc<Window>, shots: PathBuf) {
    let window = window.clone();
    glib::spawn_future_local(async move {
        let win = window.window.downgrade();
        let root = until(&win, || ready(&window, 1, "raw")).await;
        let alps = root.join(ALPS);
        let jpeg = std::fs::read(alps.join(JPEG)).unwrap_or_else(|e| fail("raw", &e.to_string()));
        let taken = (violetear_core::exif::read(&alps.join(JPEG)).ok())
            .and_then(|exif| exif.taken)
            .map(|t| t.format("%Y:%m:%d %H:%M:%S").to_string())
            .unwrap_or_default();
        let dng = violetear_core::testing::dng(&jpeg, 1, &taken);
        std::fs::write(alps.join(DNG), dng).unwrap_or_else(|e| fail("raw", &e.to_string()));
        let bare = violetear_core::testing::bare_dng(&jpeg, 1, &taken);
        std::fs::write(alps.join(BARE), bare).unwrap_or_else(|e| fail("raw", &e.to_string()));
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

        let size = window.shell.config.borrow().grid_size;
        window.size_grid(384);
        let why = "the zoomed DNG's cell never showed its preview at the size it draws";
        let zoomed = soon(&win, 20, "raw", why, || {
            let grid = window.grid()?;
            let thumbnail = grid.items().find(|i| i.rel().ends_with(DNG))?.thumbnail()?;
            let size = (thumbnail.width(), thumbnail.height());
            (size.0 > cell.0).then_some(size)
        })
        .await;
        println!("bench raw zoomed thumbnail={}x{}", zoomed.0, zoomed.1);
        window.size_grid(size);

        let at = (window.grid()).and_then(|grid| grid.items().position(|i| i.rel().ends_with(DNG)));
        window.open_loupe(at.unwrap_or_else(|| fail("raw", "the grid lost the DNG")) as u32);
        let why = "the loupe never showed the DNG's development";
        let (texture, full, pixels) = soon(&win, 30, "raw", why, || {
            let loupe = window.loupe()?;
            let pixels = loupe.pixels()?;
            let Some(Shown::Photo { texture, full, .. }) = loupe.viewer().shown() else {
                return None;
            };
            let developed = (texture.width(), texture.height()) == (300, 200);
            developed.then_some((texture, full, pixels))
        })
        .await;
        // The development's linear mean, one EV over the JPEG's.
        let linear = |data: &[f32]| {
            let n = (data.len() / 4) as f64;
            [0, 1, 2].map(|c| {
                data.iter()
                    .skip(c)
                    .step_by(4)
                    .map(|&v| f64::from(v))
                    .sum::<f64>()
                    / n
            })
        };
        let jpeg = violetear_core::decode::decode(&root.join(ALPS).join(JPEG))
            .unwrap_or_else(|e| fail("raw", &e.to_string()));
        let (got, want) = (linear(&pixels.data), linear(&jpeg.pixels.data));
        let colours = got
            .iter()
            .zip(want)
            .all(|(g, w)| (g - 2.0 * w).abs() < 0.02);
        println!(
            "bench raw loupe developed={}x{} full={}x{} colours={colours}",
            texture.width(),
            texture.height(),
            full.0,
            full.1
        );
        if full != (600, 400) || !colours {
            fail(
                "raw",
                "the loupe did not show the development at the RAW's size and colours",
            );
        }
        picture(&window, &shots, "raw-loupe.png").await;
        edit_raw(&window, &root, &shots).await;

        let at = (window.grid()).and_then(|g| g.items().position(|i| i.rel().ends_with(BARE)));
        window.open_loupe(at.unwrap_or_else(|| fail("raw", "the grid lost the bare DNG")) as u32);
        let why = "the DNG that holds no preview never showed its development";
        let (texture, full, cell) = soon(&win, 30, "raw", why, || {
            let loupe = window.loupe()?;
            loupe.pixels()?;
            let cell = loupe.item()?.thumbnail().is_some();
            match loupe.viewer().shown() {
                Some(Shown::Photo { texture, full, .. }) => Some((texture, full, cell)),
                _ => None,
            }
        })
        .await;
        println!(
            "bench raw bare cell={cell} developed={}x{} full={}x{}",
            texture.width(),
            texture.height(),
            full.0,
            full.1
        );
        if !cell || texture.width() != 300 || full != (600, 400) {
            fail(
                "raw",
                "the DNG that holds no preview was not developed in its place",
            );
        }
        quit(&win);
    });
}

/// Bring the Edit pane to the front, which takes the developed DNG, and print `bench raw edit
/// contrast=0.25 unsaved=false overwrite=false` where its adjustments start at a RAW's baseline,
/// which holds nothing unsaved, and Overwrite is not offered. Then brighten it by an EV, zoom to
/// 100 %, which renders the part in view from the RAW developed whole, and save it through Save
/// As's own save, printing `bench raw brighter=true part=<w>x<h> saved=<w>x<h> camera=<camera>`
/// once the file holds the whole photo with the RAW's camera and the photo nothing unsaved. Last,
/// paste its edits onto the JPEG, which takes the EV without the RAW's contrast, and reset the
/// RAW, which goes back to its baseline, printing `bench raw paste exposure=1.00 contrast=0.00
/// reset=0.25 ok`.
async fn edit_raw(window: &Rc<Window>, root: &Path, shots: &Path) {
    let win = window.window.downgrade();
    window.edit.present();
    let why = "the Edit pane never took the DNG's development";
    let item = soon(&win, 30, "raw", why, || {
        window.edit.item().filter(|i| i.rel().ends_with(DNG))
    })
    .await;
    let rel = item.rel();
    let contrast = window.edit.params(&rel).tone.contrast;
    let unsaved = window.edit.unsaved(&rel) || window.edit.is_edited(&rel);
    let overwrite = (window.window.lookup_action("overwrite"))
        .and_downcast::<gtk::gio::SimpleAction>()
        .is_some_and(|a| a.is_enabled());
    println!("bench raw edit contrast={contrast:.2} unsaved={unsaved} overwrite={overwrite}");
    if (contrast - 0.25).abs() > 1e-6 || unsaved || overwrite {
        fail(
            "raw",
            "the RAW did not start at its baseline, or Overwrite was offered",
        );
    }
    picture(window, shots, "raw-developed.png").await;
    let shown = || match window.loupe()?.viewer().shown() {
        Some(Shown::Photo { texture, .. }) => Some(texture),
        _ => None,
    };
    let before = mean(&shown().unwrap_or_else(|| fail("raw", "the loupe shows nothing")));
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
    let opts = violetear_core::export::ExportOptions::default();
    crate::edit::save::save_to(window, &item, params, dest.clone(), opts)
        .await
        .unwrap_or_else(|why| fail("raw", &why));
    let saved =
        violetear_core::decode::decode(&dest).unwrap_or_else(|e| fail("raw", &e.to_string()));
    let camera = (violetear_core::exif::read(&dest))
        .map(|e| e.camera())
        .unwrap_or_default();
    let size = saved.size;
    println!(
        "bench raw brighter=true part={}x{} saved={}x{} camera={camera}",
        part.0, part.1, size.0, size.1
    );
    if size != (600, 400) || camera != "Canon EOS R6" || window.edit.unsaved(&item.rel()) {
        fail(
            "raw",
            "the saved RAW was not the whole photo with its camera, or still reads as unsaved",
        );
    }
    // What differs from the RAW's baseline reaches the JPEG, and Reset All puts the RAW back.
    let jpeg = (window.grid())
        .and_then(|grid| grid.items().find(|i| i.rel().ends_with(JPEG)))
        .unwrap_or_else(|| fail("raw", "the grid lost the JPEG"));
    window.edit.copy(&item);
    window.edit.paste(std::slice::from_ref(&jpeg));
    let pasted = window.edit.params(&jpeg.rel());
    window.edit.reset_all();
    let reset = window.edit.params(&rel).tone.contrast;
    println!(
        "bench raw paste exposure={:.2} contrast={:.2} reset={reset:.2} ok",
        pasted.exposure, pasted.tone.contrast
    );
    let edited = window.edit.is_edited(&rel);
    if pasted.exposure != 1.0 || pasted.tone.contrast != 0.0 || reset != 0.25 || edited {
        fail(
            "raw",
            "a paste carried the RAW's baseline, or Reset All left its baseline",
        );
    }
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

/// `VIOLETEAR_BENCH_FRAME`: show the Family folder, whose first video `make drills` made a real
/// clip of colour bars after a second of black, and print `bench frame clip=<w>x<h> bars=true
/// placeholder=missing cached=true` once the clip's cell shows a frame, its leftmost bar unlike its
/// rightmost, that the shared cache holds as its thumbnail, while the zero-byte video keeps the
/// broken-image sign and is noted as failed. Zoom the grid in and print `bench frame zoomed
/// clip=<w>x<h>` once the clip's cell shows a larger one. Then take its thumbnails out of the
/// cache, survey the clip beside a photo and print `bench frame survey painted=2` once both show.
/// A folder in place of `1` takes pictures of the grid at both sizes into it.
pub fn frame(window: &Rc<Window>, shots: PathBuf) {
    let window = window.clone();
    glib::spawn_future_local(async move {
        let win = window.window.downgrade();
        let root = until(&win, || ready(&window, 1, "frame")).await;
        window.show_folder(FAMILY);
        let item = |name: &str| window.grid()?.items().find(|i| i.rel().ends_with(name));
        let why = "the clip's cell never showed a frame";
        let texture = soon(&win, 20, "frame", why, || item(CLIP)?.thumbnail()).await;
        let thumbnails = violetear_core::paths::thumbnails_dir();
        let why = "the placeholder was never noted as a video no frame could be made of";
        let empty = root.join(FAMILY).join(NO_CLIP);
        soon(&win, 20, "frame", why, || {
            violetear_core::thumb::failed(&thumbnails, &empty).then_some(())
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
            violetear_core::thumb::thumbnail(&thumbnails, &root.join(FAMILY).join(CLIP), edge);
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

        let size = window.shell.config.borrow().grid_size;
        window.size_grid(384);
        let why = "the zoomed clip's cell never showed a frame at the size it draws";
        let zoomed = soon(&win, 20, "frame", why, || {
            let held = item(CLIP)?.thumbnail().map(|t| (t.width(), t.height()));
            held.filter(|held| held.0 > w as i32)
        })
        .await;
        println!("bench frame zoomed clip={}x{}", zoomed.0, zoomed.1);
        picture(&window, &shots, "frame-zoomed.png").await;

        // Cells the clip is smaller than, as on a display of twice the scale, let go of it and show
        // it again.
        let Some((grid, clip)) = window.grid().zip(item(CLIP)) else {
            fail("frame", "the clip left the grid");
        };
        let looked = || crate::grid::frames::LOOKED.load(Ordering::Relaxed);
        let before = looked();
        grid.set_size(600);
        let why = "the clip was never shown at its own size";
        soon(&win, 20, "frame", why, || {
            (looked() > before && clip.thumbnail()?.width() == 640).then_some(())
        })
        .await;
        let (asked, at) = (looked(), grid.items().position(|i| i == clip));
        for _ in 0..3 {
            let at = at.unwrap_or_default() as u32;
            grid.store.remove(at);
            let why = "the clip's cell never let go of it";
            soon(&win, 5, "frame", why, || (!clip.is_shown()).then_some(())).await;
            grid.store.insert(at, &clip);
            let why = "no cell showed the clip again";
            soon(&win, 5, "frame", why, || clip.is_shown().then_some(())).await;
            glib::timeout_future(Duration::from_millis(200)).await;
        }
        println!("bench frame shown=3 looked={}", looked() - asked);
        if looked() > asked {
            fail(
                "frame",
                "a clip smaller than its cell was looked for again as it was shown again",
            );
        }
        window.size_grid(size);
        grid.set_size(size as i32);

        // Both of its sizes, so survey has none to show.
        let clip = root.join(FAMILY).join(CLIP);
        while let Some((png, _)) = violetear_core::thumb::held(&thumbnails, &clip, edge) {
            std::fs::remove_file(png).unwrap_or_else(|e| fail("frame", &e.to_string()));
        }
        let photo = "IMG_0302.JPG";
        let pair: Vec<_> = [CLIP, photo].into_iter().filter_map(item).collect();
        crate::survey::open_on(&window, pair);
        let why = "survey never showed a frame of the clip beside the photo";
        soon(&win, 20, "frame", why, || {
            let (_, painted, tiles) = window.survey.borrow().as_ref()?.laid();
            (painted == 2 && tiles == 2).then_some(())
        })
        .await;
        println!("bench frame survey painted=2");
        quit(&win);
    });
}

//! The reload drill, `VIOLETEAR_BENCH_RELOAD`, which writes over the loupe's photo as another tool
//! would, with its edits not saved and without, and answers the banner that asks first.

use super::edit::open_large;
use super::tree::next_frame;
use super::{fail, quit, ready, soon, until};
use crate::loupe::Loupe;
use crate::window::Window;
use gtk::glib;
use gtk::prelude::*;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use violetear_core::decode::Rgba32F;

/// What the large photo is written over with, a smaller photo of its folder.
const OTHER: &str = "DSCF0402.JPG";

/// `VIOLETEAR_BENCH_RELOAD`, with a library inside `/tmp`: opens the large photo with the Edit pane
/// in front, raises its exposure a stop and writes another photo over its file, then prints
/// `bench reload asked` once the banner is up, with a picture at `shot` unless it is `1`, and
/// `bench reload kept same=true part=false` once Keep Editing kept the old preview, past which a
/// zoom to 100 % renders no part of the new file. It undoes the edit, `bench reload dropped
/// reloaded=true` once that reloaded the photo, edits it again and writes the first photo back,
/// `bench reload reloaded exposure=1.0` once Reload decoded it with the edit over it, and last
/// writes over it unedited, `bench reload unedited reloaded=true banner=false` once it reloaded
/// without asking. It exits 1 otherwise.
pub fn reload(window: &Rc<Window>, shot: Option<PathBuf>) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let (window, _) = until(&win, || {
            let window = weak.upgrade()?;
            let root = ready(&window, 3, "reload")?;
            open_large(&window).then_some((window, root))
        })
        .await;
        let why = "the Edit pane never took the loupe's photo";
        let (loupe, rel) = soon(&win, 10, "reload", why, || {
            let loupe = window.loupe()?;
            let rel = window.edit.item()?.rel();
            loupe.pixels()?;
            Some((loupe, rel))
        })
        .await;
        let path = super::root_of(&window).unwrap_or_default().join(&rel);
        let other = path.with_file_name(OTHER);
        let first = std::fs::read(&path).unwrap_or_else(|e| fail("reload", &e.to_string()));
        let brighter = || {
            window.edit.change("exposure", |p| p.exposure = 1.0);
            window.edit.end_step();
        };
        brighter();

        // Changed with its edit not saved: the banner, and Keep Editing keeps the large photo's
        // old preview, past which a zoom to 100 % renders no part of the new file.
        let old = loupe.pixels();
        write(&path, &std::fs::read(&other).unwrap_or_default());
        let why = "the banner never came";
        soon(&win, 15, "reload", why, || loupe.banner_up().then_some(())).await;
        println!("bench reload asked");
        if let Some(path) = &shot {
            glib::timeout_future(Duration::from_millis(400)).await;
            next_frame(&window).await;
            super::shot(&window.window, path);
        }
        loupe.answer_banner(false);
        loupe.set_zoom(Some(1.0));
        glib::timeout_future(Duration::from_millis(1500)).await;
        let same = !other_pixels(&loupe, &old) && !loupe.banner_up();
        let part = loupe.part_shown().is_some();
        println!("bench reload kept same={same} part={part}");
        if !same || part {
            fail("reload", "Keep Editing did not keep the old preview alone");
        }
        loupe.set_zoom(None);

        // The edit dropped: the photo reloads.
        window.edit.undo();
        let why = "dropping the edit never reloaded the photo";
        soon(&win, 15, "reload", why, || {
            other_pixels(&loupe, &old).then_some(())
        })
        .await;
        println!("bench reload dropped reloaded=true");

        // Changed again under a new edit: Reload decodes the new file with the edit over it.
        brighter();
        let old = loupe.pixels();
        write(&path, &first);
        let why = "the banner never came again";
        soon(&win, 15, "reload", why, || loupe.banner_up().then_some(())).await;
        loupe.answer_banner(true);
        let why = "Reload never decoded the new file with the edit over it";
        soon(&win, 15, "reload", why, || {
            let (asked, shown, _, _) = loupe.renders();
            (other_pixels(&loupe, &old) && shown >= asked).then_some(())
        })
        .await;
        println!(
            "bench reload reloaded exposure={:.1}",
            window.edit.params(&rel).exposure
        );

        // Changed with no edit: it reloads at once, without asking.
        window.edit.undo();
        let old = loupe.pixels();
        write(&path, &std::fs::read(&other).unwrap_or_default());
        let why = "a photo without edits never reloaded";
        soon(&win, 15, "reload", why, || {
            other_pixels(&loupe, &old).then_some(())
        })
        .await;
        println!(
            "bench reload unedited reloaded=true banner={}",
            loupe.banner_up()
        );
        quit(&win);
    });
}

/// Write `bytes` over the file at `path`, as another tool would.
fn write(path: &Path, bytes: &[u8]) {
    if let Err(e) = std::fs::write(path, bytes) {
        fail("reload", &format!("cannot write {}: {e}", path.display()));
    }
}

/// Whether the loupe holds a preview other than `old`, a new decode.
fn other_pixels(loupe: &Loupe, old: &Option<Arc<Rgba32F>>) -> bool {
    match (loupe.pixels(), old) {
        (Some(now), Some(old)) => !Arc::ptr_eq(&now, old),
        _ => false,
    }
}

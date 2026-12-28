//! `VIOLETEAR_BENCH_SPEED`: how long the loupe takes to show a photo of a camera's size, from the
//! key that steps to it to the first frame that shows the photo at all, to the first that shows it
//! without a blur and to the first that shows it sharp.

use super::{fail, ms, quit, ready, soon, until};
use crate::item::Item;
use crate::loupe::Loupe;
use crate::viewer::Viewer;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// An a7C II's JPEG, 7008 × 4672, 33 MP, and a 24 MP one.
const SIDE: (u32, u32) = (7008, 4672);
const SIDE_24: (u32, u32) = (6000, 4000);
/// The preview an a7C II files beside its JPEG.
const PREVIEW: (u32, u32) = (1616, 1080);
/// The time between two steps of the run, shorter than one decode of such a photo.
const CADENCE: Duration = Duration::from_millis(400);
/// The time between two steps of an arrow key held down.
const HELD: Duration = Duration::from_millis(100);

/// When a frame first showed the photo asked for, at all, without a blur and sharp, in
/// milliseconds from the ask.
#[derive(Default)]
struct Seen {
    target: RefCell<Option<Item>>,
    start: Cell<Option<Instant>>,
    first: Cell<Option<f64>>,
    clear: Cell<Option<f64>>,
    sharp: Cell<Option<f64>>,
}

impl Seen {
    /// Time the frames showing `target` from now on.
    fn ask(&self, target: &Item) {
        self.target.replace(Some(target.clone()));
        self.start.set(Some(Instant::now()));
        for seen in [&self.first, &self.clear, &self.sharp] {
            seen.set(None);
        }
    }

    /// Note what the frame just painted shows.
    fn painted(&self, viewer: &Viewer) {
        let (Some(start), Some(target)) = (self.start.get(), self.target.borrow().clone()) else {
            return;
        };
        let on = viewer.item().as_ref() == Some(&target)
            && viewer.page.visible_child_name().as_deref() == Some("photo");
        let picture = viewer.picture();
        let any = on && picture.paintable().is_some();
        let clear = any && !picture.has_css_class("violetear-blurred");
        let sharp = on && viewer.zoom_now().is_some();
        for (seen, now) in [
            (&self.first, any),
            (&self.clear, clear),
            (&self.sharp, sharp),
        ] {
            if now && seen.get().is_none() {
                seen.set(Some(ms(start)));
            }
        }
    }

    fn said(&self) -> String {
        let say = |t: &Cell<Option<f64>>| t.get().map_or("-".to_string(), |t| format!("{t:.0}"));
        let (first, clear, sharp) = (say(&self.first), say(&self.clear), say(&self.sharp));
        format!("first={first} clear={clear} sharp={sharp}")
    }
}

/// `VIOLETEAR_BENCH_SPEED=1`, with a folder inside `/tmp`: writes `Big/` with a 33 MP JPEG and its
/// hard links, shows it in the grid until each has its thumbnail, opens the first in the loupe
/// and prints `bench speed open first=<ms> clear=<ms> sharp=<ms>`, then steps on every 400 ms and
/// prints `bench speed step <n> …` likewise for each step, `-` for a photo stepped past before it
/// was sharp, and `bench speed run shown=<n>/<m> sharp=<k>/<m> blank=<ms>`, how many steps showed
/// their photo and how many sharp before the next, and how long the steps showed nothing in all.
///
/// `24` and `33` say the photo's megapixels and `24p` and `33p` that it embeds a preview, and each
/// runs all of it four times, at 400 and at 100 ms with the grid's thumbnails held, and both again
/// with them in the cache alone, as of photos the grid has not shown, each run followed by a step
/// from rest, `bench speed rest …`. Each run's lines then start `bench speed <held|cached>-<ms>`.
pub fn speed(window: &Rc<Window>, what: String) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let root = until(&win, || ready(&*weak.upgrade()?, 1, "speed")).await;
        let dir = root.join("Big");
        let side = if what.starts_with("24") {
            SIDE_24
        } else {
            SIDE
        };
        let (preview, whole) = (what.ends_with('p'), what != "1");
        let copies = if whole { 12 } else { 6 };
        let written = gtk::gio::spawn_blocking(move || write(&dir, side, preview, copies)).await;
        if !matches!(written, Ok(Ok(()))) {
            fail("speed", "cannot write the photos");
        }
        let Some(window) = weak.upgrade() else {
            return;
        };
        let (Some(grid), Some(loupe)) = (window.grid(), window.loupe()) else {
            fail("speed", "no grid or loupe");
        };
        // Shown until the watcher has listed them all and each cell holds its thumbnail.
        soon(&win, 60, "speed", "the photos never listed", || {
            if grid.folder() != "Big" {
                window.show_folder("Big");
            }
            let items: Vec<Item> = grid.items().collect();
            let ready = items.len() == copies && items.iter().all(|i| i.thumbnail().is_some());
            ready.then_some(())
        })
        .await;
        // And until the analysis pass has measured them, which decodes each whole beside the
        // loupe's own decodes.
        let library = window.library();
        soon(
            &win,
            120,
            "speed",
            "the analysis pass never measured them",
            || {
                let left = library.as_ref().map(|l| l.unanalysed());
                matches!(left, Some(Ok(0))).then_some(())
            },
        )
        .await;
        let items: Vec<Item> = grid.items().collect();
        let viewer = loupe.viewer().clone();
        let seen = Rc::new(Seen::default());
        let Some(clock) = window.window.frame_clock() else {
            fail("speed", "the window has no frame clock");
        };
        let handler = clock.connect_after_paint({
            let (seen, viewer) = (seen.clone(), viewer.clone());
            move |_| seen.painted(&viewer)
        });
        if !whole {
            run(&window, &loupe, &seen, &items, "", CADENCE).await;
        }
        for held in [true, false].into_iter().filter(|_| whole) {
            for cadence in [CADENCE, HELD] {
                window.grid_with(None);
                if !held {
                    items.iter().for_each(Item::forget_thumbnail);
                }
                glib::timeout_future(Duration::from_millis(500)).await;
                let kind = if held { "held" } else { "cached" };
                let leg = format!("{kind}-{} ", cadence.as_millis());
                let steps = if cadence == HELD { 10 } else { 5 };
                run(&window, &loupe, &seen, &items[..=steps], &leg, cadence).await;
                soon(&win, 60, "speed", "the decodes ahead never landed", || {
                    (loupe.decodes().wanted().1 == 0).then_some(())
                })
                .await;
                glib::timeout_future(Duration::from_millis(300)).await;
                seen.ask(&items[steps + 1]);
                loupe.press(gdk::Key::Right);
                soon(&win, 60, "speed", "a step from rest never landed", || {
                    seen.sharp.get()
                })
                .await;
                println!("bench speed {leg}rest {}", seen.said());
            }
        }
        clock.disconnect(handler);
        quit(&win);
    });
}

/// Open the first of `items` in the loupe and step through the rest every `cadence`, each line
/// naming the `leg`.
async fn run(
    window: &Rc<Window>,
    loupe: &Rc<Loupe>,
    seen: &Seen,
    items: &[Item],
    leg: &str,
    cadence: Duration,
) {
    let win = window.window.downgrade();
    seen.ask(&items[0]);
    window.open_loupe(0);
    soon(&win, 60, "speed", "the first photo never landed", || {
        seen.sharp.get()
    })
    .await;
    println!("bench speed {leg}open {}", seen.said());
    let (mut shown, mut sharps, mut blank) = (0, 0, 0.0);
    let steps = items.len() - 1;
    for (n, item) in items.iter().enumerate().skip(1) {
        seen.ask(item);
        loupe.press(gdk::Key::Right);
        let last = n == steps;
        let wait = match last {
            true => Duration::from_secs(60),
            false => cadence,
        };
        let start = Instant::now();
        while seen.sharp.get().is_none() && start.elapsed() < wait {
            glib::timeout_future(Duration::from_millis(5)).await;
        }
        if !last {
            glib::timeout_future(cadence.saturating_sub(start.elapsed())).await;
        }
        let cap = cadence.as_secs_f64() * 1000.0;
        let (first, sharp) = (seen.first.get(), seen.sharp.get());
        blank += first.map_or(cap, |f| f.min(cap));
        shown += usize::from(first.is_some_and(|f| f < cap));
        sharps += usize::from(sharp.is_some_and(|s| s < cap));
        println!("bench speed {leg}step {n} {}", seen.said());
    }
    println!("bench speed {leg}run shown={shown}/{steps} sharp={sharps}/{steps} blank={blank:.0}");
}

/// A noisy JPEG of `side` in `dir` and its hard links, `copies` in all, with a `preview` filed
/// beside it as an a7C II's where asked, as a camera's photo decodes no faster than one with grain
/// in it, written in a hidden folder beside it first, which the walk leaves out, so the watcher
/// never reads one half written.
fn write(dir: &Path, (w, h): (u32, u32), preview: bool, copies: usize) -> std::io::Result<()> {
    let hidden = dir.with_file_name(".Big");
    std::fs::create_dir_all(&hidden)?;
    let rgb = image::RgbImage::from_fn(w, h, |x, y| {
        let n = ((y * w + x).wrapping_mul(2_654_435_761) >> 26) as u8;
        image::Rgb([
            (x / 24) as u8 ^ n,
            (y / 16) as u8 ^ (n >> 1),
            ((x + y) / 40) as u8 ^ n,
        ])
    });
    let encoded = |image: &image::RgbImage| -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        (JpegEncoder::new_with_quality(&mut out, 92).encode_image(image))
            .map_err(std::io::Error::other)?;
        Ok(out)
    };
    let mut jpeg = encoded(&rgb)?;
    if preview {
        let small = image::imageops::resize(&rgb, PREVIEW.0, PREVIEW.1, FilterType::Triangle);
        jpeg = violetear_core::testing::mpf(&jpeg, &[(0x1_0002, &encoded(&small)?)]);
    }
    let first = hidden.join("DSC00001.JPG");
    std::fs::write(&first, jpeg)?;
    for n in 2..=copies {
        std::fs::hard_link(&first, hidden.join(format!("DSC{n:05}.JPG")))?;
    }
    std::fs::rename(hidden, dir)
}

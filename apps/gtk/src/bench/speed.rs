//! `COLIBRI_BENCH_SPEED`: how long the loupe takes to show a photo of a camera's size, from a step
//! to the first frame that shows the photo at all and to the first that shows it sharp.

use super::{fail, ms, quit, ready, soon, until};
use crate::item::Item;
use crate::viewer::Viewer;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// An a7C II's JPEG, 7008 × 4672, 33 MP.
const SIDE: (u32, u32) = (7008, 4672);
/// The photos stepped through, one file and its hard links.
const COPIES: usize = 6;
/// The time between two steps of the run, shorter than one decode of such a photo.
const CADENCE: Duration = Duration::from_millis(400);

/// When a frame first showed the photo asked for, at all and sharp, in milliseconds from the ask.
#[derive(Default)]
struct Seen {
    target: RefCell<Option<Item>>,
    start: Cell<Option<Instant>>,
    first: Cell<Option<f64>>,
    sharp: Cell<Option<f64>>,
}

impl Seen {
    /// Time the frames showing `target` from now on.
    fn ask(&self, target: &Item) {
        self.target.replace(Some(target.clone()));
        self.start.set(Some(Instant::now()));
        self.first.set(None);
        self.sharp.set(None);
    }

    /// Note what the frame just painted shows.
    fn painted(&self, viewer: &Viewer) {
        let (Some(start), Some(target)) = (self.start.get(), self.target.borrow().clone()) else {
            return;
        };
        let on = viewer.item().as_ref() == Some(&target)
            && viewer.page.visible_child_name().as_deref() == Some("photo");
        if on && self.first.get().is_none() && viewer.picture().paintable().is_some() {
            self.first.set(Some(ms(start)));
        }
        if on && self.sharp.get().is_none() && viewer.zoom_now().is_some() {
            self.sharp.set(Some(ms(start)));
        }
    }
}

/// `COLIBRI_BENCH_SPEED`, with a folder inside `/tmp`: writes `Big/` with a 33 MP JPEG and its
/// hard links, shows it in the grid until each has its thumbnail, opens the first in the loupe
/// and prints `bench speed open first=<ms> sharp=<ms>`, then steps on every 400 ms and prints
/// `bench speed step <n> first=<ms> sharp=<ms>` for each step, `-` for a photo stepped past
/// before it was sharp, and `bench speed run shown=<n>/<m> sharp=<k>/<m> blank=<ms>`, how many
/// steps showed their photo and how many sharp before the next, and how long the steps showed
/// nothing in all.
pub fn speed(window: &Rc<Window>) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let root = until(&win, || ready(&*weak.upgrade()?, 1, "speed")).await;
        let dir = root.join("Big");
        let written = gtk::gio::spawn_blocking(move || write(&dir)).await;
        if !matches!(written, Ok(Ok(()))) {
            fail("speed", "cannot write the 33 MP photos");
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
            let ready = items.len() == COPIES && items.iter().all(|i| i.thumbnail().is_some());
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
        seen.ask(&items[0]);
        window.open_loupe(0);
        let sharp = soon(&win, 60, "speed", "the first photo never landed", || {
            seen.sharp.get()
        })
        .await;
        let first = seen.first.get().unwrap_or(sharp);
        println!("bench speed open first={first:.0} sharp={sharp:.0}");
        let (mut shown, mut sharps, mut blank) = (0, 0, 0.0);
        for (n, item) in items.iter().enumerate().skip(1) {
            seen.ask(item);
            loupe.step(1);
            let last = n == items.len() - 1;
            let wait = match last {
                true => Duration::from_secs(60),
                false => CADENCE,
            };
            let start = Instant::now();
            while seen.sharp.get().is_none() && start.elapsed() < wait {
                glib::timeout_future(Duration::from_millis(5)).await;
            }
            if !last {
                glib::timeout_future(CADENCE.saturating_sub(start.elapsed())).await;
            }
            let (first, sharp) = (seen.first.get(), seen.sharp.get());
            let cap = CADENCE.as_secs_f64() * 1000.0;
            blank += first.map_or(cap, |f| f.min(cap));
            shown += usize::from(first.is_some_and(|f| f < cap));
            sharps += usize::from(sharp.is_some_and(|s| s < cap));
            let say = |t: Option<f64>| t.map_or("-".to_string(), |t| format!("{t:.0}"));
            println!(
                "bench speed step {n} first={} sharp={}",
                say(first),
                say(sharp)
            );
        }
        clock.disconnect(handler);
        let steps = items.len() - 1;
        println!("bench speed run shown={shown}/{steps} sharp={sharps}/{steps} blank={blank:.0}");
        quit(&win);
    });
}

/// A noisy 33 MP JPEG in `dir` and its hard links, as a camera's photo decodes no faster than
/// one with grain in it, written in a hidden folder beside it first, which the walk leaves out,
/// so the watcher never reads one half written.
fn write(dir: &Path) -> std::io::Result<()> {
    let hidden = dir.with_file_name(".Big");
    std::fs::create_dir_all(&hidden)?;
    let (w, h) = SIDE;
    let rgb: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let n = (i.wrapping_mul(2_654_435_761) >> 26) as u8;
            [
                (x / 24) as u8 ^ n,
                (y / 16) as u8 ^ (n >> 1),
                ((x + y) / 40) as u8 ^ n,
            ]
        })
        .collect();
    let first = hidden.join("DSC00001.JPG");
    let file = std::io::BufWriter::new(std::fs::File::create(&first)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(file, 92)
        .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
        .map_err(std::io::Error::other)?;
    for n in 2..=COPIES {
        std::fs::hard_link(&first, hidden.join(format!("DSC{n:05}.JPG")))?;
    }
    std::fs::rename(hidden, dir)
}

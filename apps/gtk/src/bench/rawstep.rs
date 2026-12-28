//! `VIOLETEAR_BENCH_RAW_STEP`: how soon the loupe shows each RAW's development as it steps through
//! RAWs of a camera's size at the speed drill's pace, and the CPU that costs.

use super::{fail, ms, quit, ready, soon, until};
use crate::item::Item;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The RAWs stepped through, copies of one file.
const COPIES: usize = 6;
/// The time between two steps, the speed drill's.
const CADENCE: Duration = Duration::from_millis(400);

/// When a frame first showed the RAW asked for and first showed its development, in milliseconds
/// from the ask.
#[derive(Default)]
struct Seen {
    target: RefCell<Option<Item>>,
    start: Cell<Option<Instant>>,
    first: Cell<Option<f64>>,
    developed: Cell<Option<f64>>,
}

impl Seen {
    fn ask(&self, target: &Item) {
        self.target.replace(Some(target.clone()));
        self.start.set(Some(Instant::now()));
        self.first.set(None);
        self.developed.set(None);
    }

    /// Note what the frame just painted shows.
    fn painted(&self, window: &Window) {
        let (Some(start), Some(target)) = (self.start.get(), self.target.borrow().clone()) else {
            return;
        };
        let Some(loupe) = window.loupe() else {
            return;
        };
        let viewer = loupe.viewer();
        let on = viewer.item().as_ref() == Some(&target);
        if on && self.first.get().is_none() && viewer.picture().paintable().is_some() {
            self.first.set(Some(ms(start)));
        }
        if on && self.developed.get().is_none() && loupe.shows_development(&target.rel()) {
            self.developed.set(Some(ms(start)));
        }
    }
}

/// The CPU time the process has used, in seconds, from `/proc/self/stat`.
fn cpu() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let rest = stat.rsplit(')').next().unwrap_or_default();
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let ticks = |i: usize| {
        fields
            .get(i)
            .and_then(|f| f.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    // utime and stime, in the kernel's 100 ticks a second.
    (ticks(11) + ticks(12)) / 100.0
}

/// `VIOLETEAR_BENCH_RAW_STEP=<RAW>`, with a folder inside `/tmp`: copies the RAW into `Raws/` six
/// times, opens the first in the loupe once each has its thumbnail, steps on every 400 ms and
/// prints `bench raw-step step <n> shown=<ms> developed=<ms>` for each step, `-` for one not seen
/// before the next step, and `bench raw-step run developed=<k>/<m> cpu=<s> wall=<s>`, how many
/// steps showed their development within 400 ms and the process's CPU time over the run.
pub fn raw_step(window: &Rc<Window>, raw: PathBuf) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let root = until(&win, || ready(&*weak.upgrade()?, 1, "raw-step")).await;
        let dir = root.join("Raws");
        let written = gtk::gio::spawn_blocking(move || copy(&raw, &dir)).await;
        if !matches!(written, Ok(Ok(()))) {
            fail("raw-step", "cannot copy the RAW");
        }
        let Some(window) = weak.upgrade() else {
            return;
        };
        let Some(grid) = window.grid() else {
            fail("raw-step", "no grid");
        };
        // The copies share one capture time, which would stack them as a burst.
        if window.shell.config.borrow().stacks {
            grid.stack_key(gtk::gdk::Key::s, gtk::gdk::ModifierType::empty());
        }
        let listed = Instant::now();
        until(&win, || {
            if grid.folder() != "Raws" {
                window.show_folder("Raws");
            }
            let items: Vec<Item> = grid.items().collect();
            let thumbnails = items.iter().filter(|i| i.thumbnail().is_some()).count();
            if listed.elapsed() > Duration::from_secs(120) {
                let why = format!("{} RAWs listed, {thumbnails} with thumbnails", items.len());
                fail("raw-step", &why);
            }
            (items.len() == COPIES && thumbnails == COPIES).then_some(())
        })
        .await;
        let items: Vec<Item> = grid.items().collect();
        let seen = Rc::new(Seen::default());
        let Some(clock) = window.window.frame_clock() else {
            fail("raw-step", "the window has no frame clock");
        };
        let handler = clock.connect_after_paint({
            let (seen, window) = (seen.clone(), window.clone());
            move |_| seen.painted(&window)
        });
        seen.ask(&items[0]);
        window.open_loupe(0);
        let why = "the first RAW was never developed";
        let developed = soon(&win, 60, "raw-step", why, || seen.developed.get()).await;
        println!("bench raw-step open developed={developed:.0}");
        let Some(loupe) = window.loupe() else {
            fail("raw-step", "no loupe");
        };
        let (cpu_start, wall) = (cpu(), Instant::now());
        let mut within = 0;
        for (n, item) in items.iter().enumerate().skip(1) {
            seen.ask(item);
            loupe.step(1);
            let last = n == items.len() - 1;
            let wait = if last {
                Duration::from_secs(60)
            } else {
                CADENCE
            };
            let start = Instant::now();
            while seen.developed.get().is_none() && start.elapsed() < wait {
                glib::timeout_future(Duration::from_millis(5)).await;
            }
            if !last {
                glib::timeout_future(CADENCE.saturating_sub(start.elapsed())).await;
            }
            let cap = CADENCE.as_secs_f64() * 1000.0;
            let developed = seen.developed.get();
            within += usize::from(developed.is_some_and(|d| d < cap));
            let say = |t: Option<f64>| t.map_or("-".to_string(), |t| format!("{t:.0}"));
            println!(
                "bench raw-step step {n} shown={} developed={}",
                say(seen.first.get()),
                say(developed)
            );
        }
        clock.disconnect(handler);
        let steps = items.len() - 1;
        let wall = wall.elapsed().as_secs_f64();
        println!(
            "bench raw-step run developed={within}/{steps} cpu={:.1} wall={wall:.1}",
            cpu() - cpu_start
        );
        quit(&win);
    });
}

/// `COPIES` copies of the RAW `raw` in `dir`, written in a hidden folder beside it first, which
/// the walk leaves out, so the watcher never reads one half written.
fn copy(raw: &Path, dir: &Path) -> std::io::Result<()> {
    let hidden = dir.with_file_name(".Raws");
    std::fs::create_dir_all(&hidden)?;
    let ext = raw.extension().and_then(|e| e.to_str()).unwrap_or("ARW");
    for n in 1..=COPIES {
        std::fs::copy(raw, hidden.join(format!("DSC{n:05}.{ext}")))?;
    }
    std::fs::rename(hidden, dir)
}

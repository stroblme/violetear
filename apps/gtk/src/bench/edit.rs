//! The editing drills: the time from a slider's move to the frame that shows it, and a save of
//! an edited photo.

use super::{WALKED, after_paint};
use crate::edit::save;
use crate::window::Window;
use colibri_core::develop::{Curve, Params, geometry};
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

/// The generated photo at a camera's size, whose preview fills the screen.
const LARGE: &str = "DSCF0401.JPG";
/// How many moves each slider makes.
const MOVES: usize = 30;

/// Open the large photo in the loupe once the walk has landed, the Edit pane in front, and
/// answer whether it is open.
fn open_large(window: &Rc<Window>) -> bool {
    let Some(grid) = window
        .grid()
        .filter(|g| WALKED.get() && g.store.n_items() > 0)
    else {
        return false;
    };
    let at = grid.items().position(|item| item.rel().ends_with(LARGE));
    window.open_loupe(at.unwrap_or(0) as u32);
    window.edit.present();
    true
}

/// Say why the export drill failed, and fail.
fn fail(why: &str) -> ! {
    eprintln!("bench export failed: {why}");
    std::process::exit(1);
}

/// What the editing drill is doing.
enum Phase {
    Opening,
    /// Waiting for the first render, the histogram's.
    Rendering,
    /// Move `n` of the slider `which` was made at `at`, asking render `asked`.
    Moving {
        which: usize,
        n: usize,
        at: Instant,
        asked: u64,
    },
    /// A burst of moves in one go, asked as render `asked` with `frames` back before it.
    Burst {
        at: Instant,
        asked: u64,
        frames: u64,
    },
}

/// The sliders moved, each by a move's number: exposure and luminance noise reduction, the
/// slowest stage, through their sliders, and the master curve's middle point as its editor sets
/// it.
const SLIDERS: [&str; 3] = ["exposure", "curve", "luma-nr"];

fn slide(window: &Window, which: usize, n: usize) {
    let v = 0.02 * (n + 1) as f64;
    match SLIDERS[which] {
        "curve" => window.edit.change("curve", |p: &mut Params| {
            p.curves.master = Curve(vec![[0.0, 0.0], [0.5, 0.5 + v as f32], [1.0, 1.0]]);
        }),
        step => window.edit.slide(step, v),
    }
}

/// `COLIBRI_BENCH_EDIT`: each move waits for the frame that shows it, which is the latency a
/// drag feels, then a burst shows that only the newest of many moves is rendered.
pub fn latency(window: &Rc<Window>) {
    let phase = RefCell::new(Phase::Opening);
    let times: RefCell<Vec<(f64, f64)>> = RefCell::default();
    after_paint(window, move |window| {
        let Some(loupe) = window.loupe() else {
            return false;
        };
        let mut phase = phase.borrow_mut();
        match &*phase {
            Phase::Opening => {
                if open_large(window) {
                    *phase = Phase::Rendering;
                }
            }
            Phase::Rendering => {
                let (_, shown, size, ms) = loupe.renders();
                if shown > 0 {
                    println!(
                        "bench edit preview {}x{} first-render {ms:.1}",
                        size.0, size.1
                    );
                    *phase = start(window, &loupe, 0, 0);
                }
            }
            &Phase::Moving {
                which,
                n,
                at,
                asked,
            } => {
                let (_, shown, _, ms) = loupe.renders();
                if shown < asked {
                    return false;
                }
                times
                    .borrow_mut()
                    .push((at.elapsed().as_secs_f64() * 1e3, ms));
                if n + 1 < MOVES {
                    *phase = start(window, &loupe, which, n + 1);
                    return false;
                }
                report(SLIDERS[which], &times.take());
                if which + 1 < SLIDERS.len() {
                    *phase = start(window, &loupe, which + 1, 0);
                    return false;
                }
                let frames = loupe.frames();
                let at = Instant::now();
                for n in 0..MOVES {
                    window.edit.slide("contrast", 0.01 * n as f64);
                }
                let (asked, _, _, _) = loupe.renders();
                *phase = Phase::Burst { at, asked, frames };
            }
            &Phase::Burst { at, asked, frames } => {
                let (_, shown, _, _) = loupe.renders();
                if shown < asked {
                    return false;
                }
                println!(
                    "bench edit burst {MOVES} moves {} renders last-frame {:.1}",
                    loupe.frames() - frames,
                    at.elapsed().as_secs_f64() * 1e3
                );
                return true;
            }
        }
        false
    });
}

/// Make move `n` of slider `which` and wait for its frame.
fn start(window: &Window, loupe: &crate::loupe::Loupe, which: usize, n: usize) -> Phase {
    let at = Instant::now();
    slide(window, which, n);
    let (asked, _, _, _) = loupe.renders();
    Phase::Moving {
        which,
        n,
        at,
        asked,
    }
}

/// Print the median and worst of each move's latency and render time.
fn report(name: &str, times: &[(f64, f64)]) {
    let stats = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        (v[v.len() / 2], v[v.len() - 1])
    };
    let (latency, worst) = stats(times.iter().map(|t| t.0).collect());
    let (render, render_worst) = stats(times.iter().map(|t| t.1).collect());
    println!(
        "bench edit {name} median {latency:.1} worst {worst:.1} render median {render:.1} worst {render_worst:.1} n={}",
        times.len()
    );
}

/// `COLIBRI_BENCH_EXPORT`, with a library inside `/tmp`: edit the large photo, save it beside
/// the library through Save As's own save and then over the original through Overwrite's, and
/// check each file's size is the crop's and the edits went with the overwrite.
pub fn export(window: &Rc<Window>) {
    // Whether the photo is asked for, and whether its edit has begun.
    let (opened, started) = (Cell::new(false), Cell::new(false));
    after_paint(window, move |window| {
        let Some(root) = window.library().map(|l| l.root().to_path_buf()) else {
            return false;
        };
        if !root.starts_with("/tmp") {
            eprintln!(
                "bench export writes, so it refuses {}: only a library inside /tmp",
                root.display()
            );
            std::process::exit(1);
        }
        if !opened.get() {
            opened.set(open_large(window));
            return false;
        }
        // The Edit pane takes the photo once its preview is decoded.
        let Some(item) = window.edit.item().filter(|_| !started.get()) else {
            return false;
        };
        started.set(true);
        window.edit.change("exposure", |p| p.exposure = 0.5);
        window.edit.change("crop", |p| {
            p.geometry.crop = Some(geometry::Crop {
                x: 0.1,
                y: 0.1,
                width: 0.8,
                height: 0.8,
            })
        });
        let params = window.edit.params(&item.rel());
        let folder = root.parent().map(|p| p.join("export")).unwrap_or_default();
        let source = root.join(item.rel());
        let name = source.file_stem().unwrap_or_default().to_string_lossy();
        let dest: PathBuf = folder.join(format!("{name}.jpg"));
        let window = window.clone();
        glib::spawn_future_local(async move {
            let at = Instant::now();
            let _ = std::fs::create_dir_all(&folder);
            let format = colibri_core::export::Format::Jpeg { quality: 90 };
            let saved = save::save_to(&window, &item, params.clone(), dest.clone(), format).await;
            let ms = at.elapsed().as_secs_f64() * 1e3;
            let check = saved.and_then(|()| {
                let src = colibri_core::decode::decode(&source).map_err(|e| e.to_string())?;
                let out = colibri_core::decode::decode(&dest).map_err(|e| e.to_string())?;
                let (w, h) = (src.pixels.width, src.pixels.height);
                let want = geometry::frame_size(w, h, &params.geometry);
                let got = (out.pixels.width, out.pixels.height);
                match (
                    got == want && want != (w, h),
                    window.edit.unsaved(&item.rel()),
                ) {
                    (true, false) => Ok(got),
                    (false, _) => Err(format!("saved {got:?} of {w}x{h}, the crop is {want:?}")),
                    (true, true) => Err("the photo still reads as unsaved".to_string()),
                }
            });
            let (w, h) = check.unwrap_or_else(|why| fail(&why));
            // Then over the original itself, which takes the crop's size and drops the edits.
            let at = Instant::now();
            save::overwrite_now(&window, &item)
                .await
                .unwrap_or_else(|why| fail(&why));
            let over = at.elapsed().as_secs_f64() * 1e3;
            let read = colibri_core::decode::decode(&source).map_err(|e| e.to_string());
            let size = read
                .map(|d| (d.pixels.width, d.pixels.height))
                .unwrap_or_else(|why| fail(&why));
            if size != (w, h) || window.edit.params(&item.rel()) != Params::default() {
                fail(&format!("the original reads {size:?} with its edits kept"));
            }
            println!(
                "bench export {} {w}x{h} {ms:.0} overwrite {over:.0} ok",
                dest.display()
            );
            if let Some(app) = gtk::prelude::GtkWindowExt::application(&window.window) {
                gtk::prelude::ApplicationExt::quit(&app);
            }
        });
        false
    });
}

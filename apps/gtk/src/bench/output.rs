//! The output drills, `COLIBRI_BENCH_VIDEO`, `COLIBRI_BENCH_SLIDESHOW` and `COLIBRI_BENCH_PRINT`,
//! each on a library inside `/tmp` and stepped on a timer, since the video plays and the
//! slideshow paints in a window of its own.

use super::WALKED;
use super::dialogs::only_in_tmp;
use crate::item::Item;
use crate::window::Window;
use colibri_core::Kind;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The generated library's first video, which the drills' setup makes a real clip of, and its
/// second, which stays an empty placeholder.
const CLIP: &str = "PXL_20260101_150300000.mp4";
const EMPTY: &str = "PXL_20260101_154500000.mp4";
/// How long a drill waits for what it asked for.
const PATIENCE: Duration = Duration::from_secs(30);

/// Say why the `drill` failed, and fail.
fn fail(drill: &str, why: &str) -> ! {
    eprintln!("bench {drill} failed: {why}");
    std::process::exit(1);
}

fn quit(window: &Window) {
    if let Some(app) = window.window.application() {
        app.quit();
    }
}

/// Whether the walk has landed with at least `n` photos in the grid, and the library's root then,
/// which must be inside `/tmp`.
fn ready(window: &Window, n: u32, drill: &str) -> Option<PathBuf> {
    let grid = window.grid()?;
    if !WALKED.get() || grid.store.n_items() < n {
        return None;
    }
    let root = window.library()?.root().to_path_buf();
    only_in_tmp(drill, &root);
    Some(root)
}

/// Run `step` every 20 ms until it answers `false`.
fn every_tick(window: &Rc<Window>, step: impl Fn(&Rc<Window>) -> bool + 'static) {
    let weak = Rc::downgrade(window);
    glib::timeout_add_local(Duration::from_millis(20), move || match weak.upgrade() {
        Some(window) if step(&window) => glib::ControlFlow::Continue,
        _ => glib::ControlFlow::Break,
    });
}

/// The grid's position of the photo whose name ends in `name`.
fn position(window: &Window, name: &str) -> Option<u32> {
    let grid = window.grid()?;
    let at = grid.items().position(|item| item.rel().ends_with(name))?;
    Some(at as u32)
}

/// What the video drill is waiting for.
#[derive(Clone, Copy, PartialEq)]
enum Video {
    Walk,
    /// The clip asked for at the instant held.
    Clip(Instant),
    /// The clip prepared after the milliseconds held, now waiting to play a fifth of a second.
    Playing(Instant, f64),
    /// The empty placeholder asked for, waiting for its stream's error.
    Empty(Instant),
}

/// `COLIBRI_BENCH_VIDEO`: open the real clip in the loupe, wait for its stream to be prepared and
/// to play a fifth of a second, pause it with Space, go back to the grid and check the file was
/// let go of, then open the empty placeholder and wait for the error its status page shows. With
/// `hold` it opens the clip and leaves it playing, for a picture.
pub fn video(window: &Rc<Window>, hold: bool) {
    let phase = Cell::new(Video::Walk);
    let said = RefCell::new(String::new());
    every_tick(window, move |window| {
        if ready(window, 1, "video").is_none() {
            return true;
        }
        let Some(loupe) = window.loupe() else {
            return true;
        };
        let (state, error) = (loupe.video_state(), loupe.video_error());
        match phase.get() {
            Video::Walk => {
                let at = position(window, CLIP).unwrap_or_else(|| fail("video", "no clip"));
                window.open_loupe(at);
                phase.set(Video::Clip(Instant::now()));
                return !hold;
            }
            Video::Clip(at) | Video::Playing(at, _) if at.elapsed() > PATIENCE => {
                fail("video", "the clip never played")
            }
            Video::Clip(at) => {
                if let Some(e) = error {
                    fail("video", &format!("the clip's stream failed: {e}"));
                }
                if state.is_some_and(|(prepared, ..)| prepared) {
                    phase.set(Video::Playing(at, at.elapsed().as_secs_f64() * 1e3));
                }
            }
            Video::Playing(at, prepared) => {
                let Some((_, duration, position, playing)) = state else {
                    fail("video", "the clip's stream went");
                };
                if position < 200_000 {
                    return true;
                }
                loupe.press(gdk::Key::space);
                let paused = loupe.video_state().is_some_and(|s| !s.3);
                window.back_to_grid();
                let released = loupe.video_state().is_none();
                said.replace(format!(
                    "bench video {CLIP} prepared {prepared:.0} ms duration {:.2} s playing={playing} \
                     paused={paused} released={released}",
                    duration as f64 / 1e6
                ));
                if !(playing && paused && released) {
                    fail("video", &said.borrow());
                }
                let empty = position_of(window, EMPTY);
                window.open_loupe(empty);
                phase.set(Video::Empty(at));
            }
            Video::Empty(at) => {
                let Some(e) = error else {
                    if at.elapsed() > PATIENCE {
                        let said = said.borrow();
                        fail(
                            "video",
                            &format!("{said}, but the empty placeholder never failed"),
                        );
                    }
                    return true;
                };
                println!("{} placeholder-error=\"{e}\"", said.borrow());
                quit(window);
                return false;
            }
        }
        true
    })
}

fn position_of(window: &Window, name: &str) -> u32 {
    position(window, name).unwrap_or_else(|| fail("video", &format!("no {name}")))
}

/// `COLIBRI_BENCH_SLIDESHOW`: run the slideshow over the grid's first five images every half a
/// second and print each transition's time since the one before and whether its decode was
/// ready by its turn. With `hold` it shows them every six seconds with a slow crossfade and
/// stays, for a picture.
pub fn slideshow(window: &Rc<Window>, hold: bool) {
    let started: Cell<Option<Instant>> = Cell::new(None);
    every_tick(window, move |window| {
        let Some(grid) = window
            .grid()
            .filter(|_| ready(window, 5, "slideshow").is_some())
        else {
            return true;
        };
        let Some(at) = started.get() else {
            grid.select_images(5);
            let seconds = if hold { 6.0 } else { 0.5 };
            window.shell.update(|c| c.slideshow_interval_s = seconds);
            crate::slideshow::start(window);
            started.set(Some(Instant::now()));
            return true;
        };
        let Some(show) = crate::slideshow::showing() else {
            fail("slideshow", "the slideshow never started");
        };
        if hold {
            show.slow_fade();
            return false;
        }
        let shown = show.transitions();
        if shown.len() < 6 {
            if at.elapsed() > PATIENCE {
                fail("slideshow", &format!("{} photos shown", shown.len()));
            }
            return true;
        }
        for (n, pair) in shown[..6].windows(2).enumerate() {
            let ms = (pair[1].0 - pair[0].0).as_secs_f64() * 1e3;
            println!(
                "bench slideshow transition {} {ms:.0} ms ready={}",
                n + 1,
                pair[1].1
            );
        }
        let waited = shown[1..6].iter().filter(|(_, ready)| !ready).count();
        println!("bench slideshow done photos=5 transitions=5 waited={waited}");
        show.window().close();
        quit(window);
        false
    })
}

/// `COLIBRI_BENCH_PRINT=<file.pdf>` (or `1` for `print.pdf` beside the library): print the first
/// upright image with an exposure and a crop made in memory, the first photo turned upright by its
/// EXIF and `DSCF0401.JPG` to the PDF through the print operation, and print each page's turn as
/// `pdfinfo` reads it and the file's size, exiting 1 unless the pages are portrait, portrait and
/// landscape. Without `pdfinfo` it says it is skipped. `dialog` opens the print dialog on them
/// instead and stays, for a picture.
pub fn print(window: &Rc<Window>, to: String) {
    let asked = Cell::new(false);
    every_tick(window, move |window| {
        let Some(root) = ready(window, 3, "print") else {
            return true;
        };
        let Some(grid) = window.grid() else {
            return true;
        };
        let images: Vec<Item> = (grid.items())
            .filter(|item| item.photo().kind == Kind::Image)
            .collect();
        let upright = |item: &&Item| !matches!(item.photo().exif.orientation, 5..=8);
        let (Some(first), Some(turned)) = (
            images.iter().find(upright).cloned(),
            images.iter().find(|i| !upright(i)).cloned(),
        ) else {
            fail("print", "no upright and turned images");
        };
        if !asked.replace(true) {
            window.open_loupe(grid.store.find(&first).unwrap_or(0));
            return true;
        }
        // The Edit pane takes the photo once its preview is decoded.
        if window.edit.item().as_ref() != Some(&first) {
            return true;
        }
        window.edit.change("exposure", |p| p.exposure = 1.0);
        window.edit.change("crop", |p| {
            p.geometry.crop = Some(colibri_core::develop::geometry::Crop {
                x: 0.0,
                y: 0.0,
                width: 0.5,
                height: 1.0,
            })
        });
        // The photo at a camera's size, which prints at the printer's resolution.
        let third = (images.iter())
            .find(|i| i.rel().ends_with("DSCF0401.JPG"))
            .cloned()
            .unwrap_or_else(|| fail("print", "no DSCF0401.JPG"));
        let items = [first.clone(), turned.clone(), third];
        let Some(op) = crate::print::operation(window, &items, Some(false)) else {
            fail("print", "no print operation");
        };
        if to == "dialog" {
            crate::print::run(window, &op, gtk::PrintOperationAction::PrintDialog);
            return false;
        }
        let pdf = match to.as_str() {
            "1" => root.with_file_name("print.pdf"),
            path => PathBuf::from(path),
        };
        only_in_tmp("print", &pdf);
        op.set_export_filename(&pdf);
        let at = Instant::now();
        let quitting = window.clone();
        op.connect_done(move |_, result| {
            let bytes = std::fs::metadata(&pdf).map_or(0, |m| m.len());
            let Some(turns) = page_turns(&pdf) else {
                println!("bench print skipped: pdfinfo, of poppler-utils, reads the PDF's pages");
                return quit(&quitting);
            };
            println!(
                "bench print pages={} turns={} bytes={bytes} ms={:.0} result={result:?}",
                turns.len(),
                turns.join(","),
                at.elapsed().as_secs_f64() * 1e3,
            );
            // The edit's crop leaves the first photo upright, as the EXIF does the second.
            if result != gtk::PrintOperationResult::Apply
                || turns != ["portrait", "portrait", "landscape"]
            {
                fail(
                    "print",
                    "the PDF does not hold the three pages turned to their photos",
                );
            }
            quit(&quitting);
        });
        crate::print::run(window, &op, gtk::PrintOperationAction::Export);
        false
    })
}

/// Each page of the PDF at `path`, `portrait` or `landscape`, as poppler's `pdfinfo` reads them,
/// since cairo packs the page objects into compressed streams, and `None` without `pdfinfo`.
fn page_turns(path: &std::path::Path) -> Option<Vec<&'static str>> {
    let read = std::process::Command::new("pdfinfo")
        .args(["-l", "999"])
        .arg(path)
        .output()
        .ok()?;
    // `Page    1 size: 595.276 x 841.89 pts (A4)`
    let size = |line: &str| {
        let (_, size) = line.strip_prefix("Page ")?.split_once("size:")?;
        let mut sides = size
            .split_whitespace()
            .filter_map(|w| w.parse::<f64>().ok());
        Some((sides.next()?, sides.next()?))
    };
    let turns = (String::from_utf8_lossy(&read.stdout).lines())
        .filter_map(size)
        .map(|(w, h)| if w > h { "landscape" } else { "portrait" })
        .collect();
    Some(turns)
}

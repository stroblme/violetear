//! The editing drills: the time from a slider's move to the frame that shows it with the loupe's
//! tools after, a save of an edited photo, and a batch saved with an export preset.

use super::dialogs::poll;
use super::{WALKED, after_paint, fail, ms, only_in_tmp, quit, shot, soon, until};
use crate::edit::save;
use crate::loupe::{Loupe, Tool};
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Instant;
use violetear_core::develop::{Curve, Params, crop, geometry};
use violetear_core::export::{Corner, ExportPreset, Format, Metadata, Size, Watermark};
use violetear_core::{Gps, Meta};

thread_local! {
    /// What the last batch saved, each file or why not.
    static EXPORTED: RefCell<Option<Vec<Result<PathBuf, String>>>> = const { RefCell::new(None) };
}

/// What a batch just saved, as the batch dialog reports it.
pub fn exported(results: &[violetear_core::Result<PathBuf>]) {
    let results = results.iter().map(|r| r.clone().map_err(|e| e.to_string()));
    EXPORTED.replace(Some(results.collect()));
}

/// What the last batch saved, once.
pub(super) fn take_exported() -> Option<Vec<Result<PathBuf, String>>> {
    EXPORTED.take()
}

/// The generated photo at a camera's size, whose preview fills the screen.
const LARGE: &str = "DSCF0401.JPG";
/// How many moves each slider makes.
const MOVES: usize = 30;

/// Open the large photo in the loupe once the walk has landed, the Edit pane in front, and
/// answer whether it is open.
pub(super) fn open_large(window: &Rc<Window>) -> bool {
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

/// What the editing drill is doing.
enum Phase {
    Opening,
    /// Waiting for the first render, the histogram's, timed from the paint that shows the Edit
    /// pane holding the photo, as it asks for that render.
    Rendering {
        since: Option<Instant>,
    },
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
    /// The turned crop asked as render `asked` at `at`, for its picture.
    Shot {
        asked: u64,
        at: Instant,
    },
    /// The photo renamed while a render of it was on its way.
    Renamed,
    /// Zoomed to 100 % at `at`, waiting for the part in view rendered at full resolution.
    Part {
        at: Instant,
    },
    /// Exposure moved once a frame at 100 % since `at`, `moves` so far, `before` parts shown before
    /// them.
    PartDrag {
        moves: usize,
        before: u32,
        at: Instant,
    },
    /// That drag over, waiting for its last part.
    PartLast {
        moves: usize,
        before: u32,
    },
}

/// How many moves the drag at 100 % makes at least.
const DRAG: usize = 30;

/// What the rename leg adds to the photo's name.
const RENAMED: &str = "-renamed";

/// The sliders moved, each by a move's number: exposure and luminance noise reduction, the
/// slowest stage, through their sliders, and the master curve's middle point as its editor sets
/// it.
const SLIDERS: [&str; 3] = ["exposure", "curve", "detail.luma_nr"];

fn slide(window: &Window, which: usize, n: usize) {
    let v = 0.02 * (n + 1) as f64;
    match SLIDERS[which] {
        "curve" => window.edit.change("curve", |p: &mut Params| {
            p.curves.master = Curve(vec![[0.0, 0.0], [0.5, 0.5 + v as f32], [1.0, 1.0]]);
        }),
        step => window.edit.slide(step, v),
    }
}

/// `VIOLETEAR_BENCH_EDIT`: each move waits for the frame that shows it, which is the latency a
/// drag feels, then a burst shows that only the newest of many moves is rendered, and the loupe's
/// tools are dragged, with a picture of the turned crop at `shot` unless it is `1`. Then the
/// photo is renamed while a render of it is on its way, which prints `bench edit renamed
/// rendered=<n>` once that render shows under its new name, so the edit drill writes into its
/// library. Last it zooms to 100 % and prints `bench edit part <w>x<h> view <w>x<h> render <ms>
/// wall <ms>` once the part in view has rendered at full resolution, with its picture at
/// `<shot>.part.png`, and `bench edit part-drag moves=<m> parts=<n>` once exposure has moved on
/// each of `m` frames, 30 at least and until a part has landed, and the last part has landed too,
/// `n` the parts shown since the first move, two at least.
pub fn latency(window: &Rc<Window>, shot_at: PathBuf) {
    let shot_at = (shot_at != Path::new("1")).then_some(shot_at);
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
                    *phase = Phase::Rendering { since: None };
                }
            }
            &Phase::Rendering { since } => {
                let since = since.or_else(|| window.edit.item().map(|_| Instant::now()));
                let (_, shown, size, ms) = loupe.renders();
                match since.filter(|_| shown > 0) {
                    Some(at) => {
                        println!(
                            "bench edit preview {}x{} first-render {ms:.1} first-wall {:.1}",
                            size.0,
                            size.1,
                            super::ms(at)
                        );
                        *phase = start(window, &loupe, 0, 0);
                    }
                    None => *phase = Phase::Rendering { since },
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
                times.borrow_mut().push((super::ms(at), ms));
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
                    window.edit.slide("tone.contrast", 0.01 * n as f64);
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
                    ms(at)
                );
                tools(window, &loupe);
                let Some(_) = &shot_at else {
                    *phase = rename(window, &loupe);
                    return false;
                };
                let (asked, _, _, _) = loupe.renders();
                let at = Instant::now();
                *phase = Phase::Shot { asked, at };
            }
            &Phase::Shot { asked, at } => {
                // Once the pane's Reverts have faded out.
                let (_, shown, _, _) = loupe.renders();
                if shown < asked || at.elapsed().as_millis() < 1000 {
                    window.window.queue_draw();
                    return false;
                }
                let path = shot_at.as_deref().unwrap_or(Path::new("1"));
                if shot(&window.window, path) {
                    *phase = rename(window, &loupe);
                }
            }
            Phase::Renamed => {
                let (asked, shown, _, _) = loupe.renders();
                let renamed = loupe.item().is_some_and(|i| i.rel().contains(RENAMED));
                if !renamed || shown < asked {
                    window.window.queue_draw();
                    return false;
                }
                println!("bench edit renamed rendered={shown}");
                // The tool put down and the sun's edge in view, where the picture shows detail, while
                // the preview is held back in the crop tool's layout.
                crate::decodes::DELAY_MS.store(1500, Ordering::Relaxed);
                loupe.set_tool(Tool::None);
                loupe
                    .viewer()
                    .set_view((Some(1.0), [Some(0.6), Some(0.12)]));
                *phase = Phase::Part { at: Instant::now() };
            }
            &Phase::Part { at } => {
                let Some((w, h, ms)) = loupe.part_shown() else {
                    window.window.queue_draw();
                    return false;
                };
                crate::decodes::DELAY_MS.store(0, Ordering::Relaxed);
                let picture = shot_at.as_ref().map(|path| path.with_extension("part.png"));
                if picture.is_some_and(|path| !shot(&window.window, &path)) {
                    return false;
                }
                let (vw, vh) = loupe.viewer().room();
                let scale = f64::from(window.window.scale_factor());
                println!(
                    "bench edit part {w}x{h} view {:.0}x{:.0} render {ms:.0} wall {:.0}",
                    vw * scale,
                    vh * scale,
                    super::ms(at)
                );
                // The part in view at 100 %, one of its pixels to one of the screen's, the photo being
                // the larger both ways.
                let fills = |n: i32, room: f64| (f64::from(n) - room * scale).abs() <= 1.0;
                if !fills(w, vw) || !fills(h, vh) {
                    fail("edit", "the part in view at 100 % is not the view's size");
                }
                let before = loupe.parts_shown();
                let at = Instant::now();
                *phase = Phase::PartDrag {
                    moves: 0,
                    before,
                    at,
                };
            }
            &Phase::PartDrag { moves, before, at } => {
                // Clarity's large box first, so each part takes longer than a frame, as a 24 MP
                // photo's would, and only one shown before the next move could ask its own.
                if moves == 0 {
                    window.edit.change("clarity", |p| p.detail.clarity = 0.5);
                    window.edit.end_step();
                }
                window
                    .edit
                    .slide("exposure", 0.02 * (moves % 100 + 1) as f64);
                let moves = moves + 1;
                // The preview may go first and, on a busy machine, outlast the 30 moves, so they go
                // on until a part has landed, the last of them asking for one more.
                let landed = loupe.parts_shown() > before || at.elapsed().as_secs() >= 10;
                *phase = match moves >= DRAG && landed {
                    true => Phase::PartLast { moves, before },
                    false => Phase::PartDrag { moves, before, at },
                };
            }
            &Phase::PartLast { moves, before } => {
                // Each part newer than the one shown lands while the drag goes on, so once the
                // last has landed more than it alone were shown.
                if !loupe.part_settled() {
                    window.window.queue_draw();
                    return false;
                }
                let parts = loupe.parts_shown() - before;
                println!("bench edit part-drag moves={moves} parts={parts}");
                if parts < 2 {
                    fail(
                        "edit",
                        "only the last part showed while a slider moved at 100 %",
                    );
                }
                return true;
            }
        }
        false
    });
}

/// Rename the loupe's photo while a slow render of it, noise reduction's, is on its way, which
/// [`Phase::Renamed`] then waits to see shown under its new name.
fn rename(window: &Rc<Window>, loupe: &Loupe) -> Phase {
    let Some(root) = super::root_of(window) else {
        fail("edit", "no library is open");
    };
    only_in_tmp("edit", &root);
    let rel = loupe.item().map(|item| item.rel()).unwrap_or_default();
    let template = format!("{{name}}{RENAMED}");
    let plan = violetear_core::rename::plan(&root, &[rel], &template)
        .unwrap_or_else(|e| fail("edit", &e.to_string()));
    window.edit.slide("detail.luma_nr", 0.9);
    crate::rename::undo(window, plan);
    Phase::Renamed
}

/// Drag the crop's corner, a red-eye disc and a slider away and back, the crop past the photo's edge
/// too, each within one drag, which is no step and leaves the undone one to redo. It prints `bench
/// edit back steps=0` and exits 1 otherwise.
fn away_and_back(window: &Window, loupe: &Rc<Loupe>) {
    let rel = loupe.item().map(|item| item.rel()).unwrap_or_default();
    loupe.set_tool(Tool::RedEye);
    loupe.drag_tool(Some([0.371, 0.613]), &[]);
    window.edit.slide("exposure", 0.4);
    window.edit.end_step();
    window.edit.undo();
    let was = (window.edit.can(), window.edit.params(&rel));
    let none = |what: &str| {
        let is = (window.edit.can(), window.edit.params(&rel));
        let buttons = (window.undo.is_sensitive(), window.redo.is_sensitive());
        if is != was || buttons != was.0 {
            let why = format!("{what} dragged away and back is a step: {is:?}, {buttons:?}");
            fail("edit", &why);
        }
    };
    let there = [(-37.0, -23.0), (-90.0, 11.0), (0.0, 0.0)];
    let disc = loupe.drag_tool(Some([0.371, 0.613]), &there);
    none("a disc");
    loupe.set_tool(Tool::Crop);
    let crop = loupe.drag_tool(None, &there);
    none("the crop");
    let past = loupe.drag_tool(None, &[(-37.0, -23.0), (60.0, 60.0)]);
    none("the crop past the edge");
    for value in [0.3, 0.0] {
        window.edit.slide("exposure", value);
    }
    window.edit.end_step();
    none("a slider");
    if !disc || !crop || !past || !was.0.1 {
        fail("edit", "a tool never took hold of what it drags");
    }
    println!("bench edit back steps=0");
}

/// Place a heal spot by a drag that moves its source, which one undo takes away, then hold the
/// crop to 3:2, turn it a quarter and drag its corner, which keeps it 2:3, and again after the
/// turn's undo, which keeps it 3:2. It prints `bench edit spot steps=1` and `bench edit crop
/// turned=<aspect> back=<aspect>`, exits 1 otherwise and leaves the crop turned again.
fn tools(window: &Window, loupe: &Rc<Loupe>) {
    let rel = loupe.item().map(|item| item.rel()).unwrap_or_default();
    let params = || window.edit.params(&rel);
    window.edit.reset_all();
    loupe.set_tool(Tool::Heal);
    let dragged = loupe.drag_tool(Some([0.3, 0.5]), &[(0.0, 40.0)]);
    let placed = params().retouch.spots;
    window.edit.undo();
    let moved = placed.first().is_some_and(|s| s.src[1] > s.dst.centre[1]);
    if !dragged || placed.len() != 1 || !moved || !params().retouch.spots.is_empty() {
        fail(
            "edit",
            "placing a spot and dragging its source took more than one undo",
        );
    }
    println!("bench edit spot steps=1");
    away_and_back(window, loupe);

    let Some((w, h)) = loupe.pixels().map(|p| (p.width, p.height)) else {
        fail("edit", "the loupe has no preview");
    };
    let aspect = || {
        let g = params().geometry;
        let (tw, th) = crop::turned((w, h), &g);
        g.crop
            .map_or(0.0, |c| c.width * tw as f32 / (c.height * th as f32))
    };
    let turn = || {
        window
            .edit
            .change("turn", |p| p.geometry = p.geometry.turned(true));
        window.edit.end_step();
    };
    loupe.set_tool(Tool::Crop);
    loupe.set_aspect(Some(1.5));
    turn();
    let dragged = loupe.drag_tool(None, &[(-40.0, -40.0)]);
    let turned = aspect();
    window.edit.undo();
    window.edit.undo();
    let dragged = dragged && loupe.drag_tool(None, &[(-40.0, -40.0)]);
    let back = aspect();
    println!("bench edit crop turned={turned:.3} back={back:.3}");
    if !dragged || (turned - 2.0 / 3.0).abs() > 0.01 || (back - 1.5).abs() > 0.01 {
        fail(
            "edit",
            "a held 3:2 crop did not keep the way round a turn left it",
        );
    }
    turn();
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

/// `VIOLETEAR_BENCH_EXPORT`, with a library inside `/tmp`: edit the large photo, save it beside
/// the library through Save As's own save and then over the original through Overwrite's, and
/// check each file's size is the crop's, the edits went with the overwrite and the index's news of
/// it reloaded nothing.
pub fn export(window: &Rc<Window>) {
    // Whether the photo is asked for, and whether its edit has begun.
    let (opened, started) = (Cell::new(false), Cell::new(false));
    after_paint(window, move |window| {
        let Some(root) = super::root_of(window) else {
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
            let opts = violetear_core::export::ExportOptions::default();
            let saved = save::save_to(&window, &item, params.clone(), dest.clone(), opts).await;
            let ms = ms(at);
            let check = saved.and_then(|()| {
                let src = violetear_core::decode::decode(&source).map_err(|e| e.to_string())?;
                let out = violetear_core::decode::decode(&dest).map_err(|e| e.to_string())?;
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
            let (w, h) = check.unwrap_or_else(|why| fail("export", &why));
            // Then over the original itself, which takes the crop's size and drops the edits, and
            // whose news of the write, once the index has it, reloads nothing.
            let at = Instant::now();
            let reloads = || crate::loupe::RELOADS.load(std::sync::atomic::Ordering::Relaxed);
            let before = reloads();
            save::overwrite_now(&window, &item)
                .await
                .unwrap_or_else(|why| fail("export", &why));
            let over = super::ms(at);
            glib::timeout_future(std::time::Duration::from_millis(1500)).await;
            let reloaded = reloads() - before;
            let read = violetear_core::decode::decode(&source).map_err(|e| e.to_string());
            let size = read
                .map(|d| (d.pixels.width, d.pixels.height))
                .unwrap_or_else(|why| fail("export", &why));
            if size != (w, h) || window.edit.params(&item.rel()) != Params::default() {
                fail(
                    "export",
                    &format!("the original reads {size:?} with its edits kept"),
                );
            }
            println!(
                "bench export {} {w}x{h} {ms:.0} overwrite {over:.0} reloads={reloaded} ok",
                dest.display()
            );
            if reloaded > 0 {
                fail(
                    "export",
                    "the index's news of the overwrite reloaded the photo",
                );
            }
            quit(&window.window.downgrade());
        });
        false
    });
}

/// The export preset the preset export drill saves with.
pub const WEB: &str = "Web 800";

/// Keep the [`WEB`] preset in the config: a JPEG at a long edge of 800 with a watermark and no
/// place.
pub fn keep_web_preset(window: &Window) {
    window.shell.update(|c| {
        c.export_presets.retain(|p| p.name != WEB);
        c.export_presets.push(ExportPreset {
            name: WEB.to_string(),
            format: Format::Jpeg { quality: 85 },
            size: Some(Size::LongEdge { pixels: 800 }),
            template: "{name}-web".to_string(),
            metadata: Metadata::NoGps,
            watermark: Some(Watermark {
                text: "violetear".to_string(),
                corner: Corner::BottomRight,
                ..Watermark::default()
            }),
        })
    });
}

/// `VIOLETEAR_BENCH_PRESET_EXPORT`, with a library inside `/tmp`: give the large photo and the one
/// after it a place in their sidecars, keep an export preset of a JPEG at a long edge of 800 with a
/// watermark and no place, pick it in the batch dialog for the two and save them beside the
/// library, then print each file's size and whether a place went along. With `again`, or a picture
/// to take, as the library opens a second time, save the preset again under its name and under one
/// partly typed, then print the preset the batch dialog starts at and the one it starts at once
/// that preset is deleted.
pub fn preset_export(window: &Rc<Window>) {
    match std::env::var_os("VIOLETEAR_BENCH_PRESET_EXPORT") {
        Some(v) if v == "again" => return preset_remembered(window, None),
        Some(v) if v != "1" => return preset_remembered(window, Some(PathBuf::from(v))),
        _ => {}
    }
    let mut asked = false;
    poll(window, move |window| {
        let Some(root) = super::root_of(window).filter(|_| WALKED.get()) else {
            return false;
        };
        only_in_tmp("preset-export", &root);
        if !asked {
            let Some(grid) = window.grid() else {
                return false;
            };
            let pair: Vec<_> = (grid.items())
                .filter(|i| {
                    ["DSCF0401.JPG", "DSCF0402.JPG"]
                        .iter()
                        .any(|n| i.rel().ends_with(n))
                })
                .collect();
            if pair.len() < 2 {
                return false;
            }
            for item in &pair {
                let gps = Gps {
                    lat: 43.36,
                    lon: -8.41,
                    ele: Some(12.0),
                };
                let meta = Meta {
                    gps: Some(gps),
                    ..item.meta()
                };
                let library = window.library();
                let written = library.map(|l| l.set_meta(&item.rel(), &meta));
                if let Some(Err(e)) = written {
                    fail("export", &e.to_string());
                }
            }
            keep_web_preset(window);
            grid.select_items(&pair);
            let Some((output, button)) = save::batch(window) else {
                fail("export", "the batch dialog did not open");
            };
            output.pick_preset(WEB);
            let folder = root.with_file_name("preset-export");
            let _ = std::fs::create_dir_all(&folder);
            output.folder.replace(folder);
            button.emit_clicked();
            asked = true;
            return false;
        }
        let Some(results) = EXPORTED.take() else {
            return false;
        };
        let mut sizes = Vec::new();
        for result in results {
            let path = result.unwrap_or_else(|why| fail("export", &why));
            let decoded = violetear_core::decode::decode(&path)
                .unwrap_or_else(|e| fail("export", &e.to_string()));
            let exif = violetear_core::exif::read(&path).unwrap_or_default();
            let sidecar = violetear_core::sidecar::read(&path).unwrap_or_default();
            let stripped = exif.gps.is_none() && sidecar.gps.is_none();
            let (w, h) = (decoded.pixels.width, decoded.pixels.height);
            println!(
                "bench preset-export {} {w}x{h} gps={}",
                path.file_name().unwrap_or_default().to_string_lossy(),
                if stripped { "stripped" } else { "kept" }
            );
            if !stripped || w.max(h) > 800 {
                fail(
                    "export",
                    "a file kept its place or outgrew the preset's long edge",
                );
            }
            sizes.push((w, h));
        }
        if sizes.len() != 2 || !sizes.iter().any(|s| s.0.max(s.1) == 800) {
            fail(
                "export",
                &format!("saved {sizes:?}, and the large photo not at 800"),
            );
        }
        println!("bench preset-export ok");
        true
    });
}

/// Print what Save as Preset… offers in the batch dialog of the library opened again, with a
/// picture at `shot` of a name partly typed, as `bench preset-export named=<label>
/// typed=<label> offered=<names>`, its button with the preset's name and with `We` typed and the
/// names offered for that, then the note Save As shows for a photo in Display P3, which the preset
/// saves in sRGB, as `bench preset-export space note="<text>"` ([`space_note`]), then the preset
/// the dialog starts at, and the one it starts at once that preset is deleted, as `bench
/// preset-export remembered=<name> deleted=<name>`. It exits 1 unless they are `_Overwrite`,
/// `_Save`, [`WEB`], [`WEB`] and None.
fn preset_remembered(window: &Rc<Window>, shot: Option<PathBuf>) {
    let (mut asked, mut noting) = (false, false);
    poll(window, move |window| {
        let Some(grid) = window.grid().filter(|_| WALKED.get()) else {
            return false;
        };
        let Some(first) = grid.items().next() else {
            return false;
        };
        grid.select_items(&[first]);
        if !asked {
            asked = true;
            save_again(window, shot.as_deref());
        }
        if !SAVED_AGAIN.get() {
            return false;
        }
        if !std::mem::replace(&mut noting, true) {
            glib::spawn_future_local(space_note(window.clone(), shot.clone()));
        }
        if !SPACE_NOTED.get() {
            return false;
        }
        let starts = |window: &Rc<Window>| {
            let Some((output, button)) = save::batch(window) else {
                fail("preset-export", "the batch dialog did not open");
            };
            let dialog = button.ancestor(adw::Dialog::static_type());
            if let Some(dialog) = dialog.and_downcast::<adw::Dialog>() {
                dialog.force_close();
            }
            output.picked().unwrap_or_else(|| "None".to_string())
        };
        let remembered = starts(window);
        window
            .shell
            .update(|c| c.export_presets.retain(|p| p.name != WEB));
        let said = format!("remembered={remembered} deleted={}", starts(window));
        println!("bench preset-export {said}");
        if said != format!("remembered={WEB} deleted=None") {
            fail(
                "preset-export",
                "the batch dialog did not start at the preset saved with last",
            );
        }
        true
    });
}

/// Open Save as Preset… over the batch dialog, which starts at the preset saved with last, and
/// print its button with that name and with a part of it typed, and the names offered for it.
fn save_again(window: &Rc<Window>, shot: Option<&Path>) {
    let Some((_, button)) = save::batch(window) else {
        fail("preset-export", "the batch dialog did not open");
    };
    let batch = button.ancestor(adw::Dialog::static_type());
    let batch = batch.and_downcast::<adw::Dialog>();
    let all = batch
        .as_ref()
        .map(|d| super::sidebar::descendants(d.upcast_ref()));
    let keep = (all.unwrap_or_default().into_iter())
        .find(|w| w.tooltip_text().as_deref() == Some("Save as Preset…"))
        .and_downcast::<gtk::Button>()
        .unwrap_or_else(|| fail("preset-export", "the batch dialog has no Save as Preset…"));
    keep.emit_clicked();
    let Some(asked) = window
        .window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
    else {
        fail("preset-export", "Save as Preset… asked for no name");
    };
    let entry = (super::sidebar::descendants(asked.upcast_ref()).into_iter())
        .find_map(|w| w.downcast::<gtk::Entry>().ok())
        .unwrap_or_else(|| fail("preset-export", "the name has no entry"));
    let named = asked.response_label("save");
    entry.set_text("We");
    let offered: Vec<String> = super::sidebar::descendants(asked.upcast_ref())
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::ListBoxRow>().ok())
        .filter_map(|row| {
            Some(
                row.child()?
                    .downcast::<gtk::Label>()
                    .ok()?
                    .label()
                    .to_string(),
            )
        })
        .collect();
    let said = format!(
        "named={named} typed={} offered={}",
        asked.response_label("save"),
        offered.join(",")
    );
    println!("bench preset-export {said}");
    if said != format!("named=_Overwrite typed=_Save offered={WEB}") {
        fail(
            "preset-export",
            "Save as Preset… did not say Overwrite for the preset's name or offer it",
        );
    }
    let (window, shot) = (window.clone(), shot.map(Path::to_path_buf));
    glib::spawn_future_local(async move {
        if let Some(path) = shot {
            glib::timeout_future(std::time::Duration::from_millis(500)).await;
            while !super::shot(&window.window, &path) {
                glib::timeout_future(std::time::Duration::from_millis(20)).await;
            }
        }
        asked.force_close();
        if let Some(batch) = batch {
            batch.force_close();
        }
        SAVED_AGAIN.set(true);
    });
}

/// Open Save As, which starts at the preset saved with last, on a photo in Display P3 written
/// beside the grid's first, and print the note it shows under the preset once it knows that space,
/// with pictures of the dialog in the light and the dark theme and in a window 360 px wide at
/// `<shot>.space-{light,dark,narrow}.png`.
async fn space_note(window: Rc<Window>, shot: Option<PathBuf>) {
    let win = window.window.downgrade();
    let failed = |why: &str| -> ! { fail("preset-export", why) };
    let (Some(grid), Some(root)) = (
        window.grid(),
        (window.library()).and_then(|l| Some(l.local()?.root().to_path_buf())),
    ) else {
        failed("the library here has no grid");
    };
    let Some(first) = grid.items().next() else {
        failed("the grid is empty");
    };
    let rel = Path::new(&first.rel()).with_file_name("p3.jpg");
    let rel = rel.to_string_lossy().into_owned();
    let pixels =
        image::RgbImage::from_fn(96, 64, |x, y| image::Rgb([x as u8 * 2, y as u8 * 3, 90]));
    let p3 =
        violetear_core::testing::jpeg_in(&pixels, Some(&violetear_core::testing::display_p3()));
    std::fs::write(root.join(&rel), p3).unwrap_or_else(|e| failed(&e.to_string()));
    let never = "the grid never listed the photo in Display P3";
    let item = soon(&win, 10, "preset-export", never, || {
        grid.items().find(|i| i.rel() == rel)
    })
    .await;
    grid.select_items(&[item]);
    let Some(output) = save::save_as(&window) else {
        failed("Save As did not open");
    };
    let never = "Save As never said that the preset saves in sRGB";
    let note = soon(&win, 10, "preset-export", never, || output.space_note()).await;
    println!("bench preset-export space note={note:?}");
    if let Some(shot) = shot {
        let picture = async |name: &str| {
            glib::timeout_future(std::time::Duration::from_millis(700)).await;
            let path = shot.with_extension(format!("space-{name}.png"));
            until(&win, || super::shot(&window.window, &path).then_some(())).await;
        };
        use violetear_core::config::Theme;
        for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
            crate::theme::apply(theme);
            picture(name).await;
        }
        let (width, height) = (window.window.width(), window.window.height());
        super::loupe::xtest("move 200 5; resize 360 760; sleep 0.5").await;
        picture("narrow").await;
        super::loupe::xtest(&format!("resize {width} {height}; sleep 0.3")).await;
        crate::theme::apply(Theme::default());
    }
    if let Some(dialog) = window.window.visible_dialog() {
        dialog.force_close();
    }
    let _ = std::fs::remove_file(root.join(&rel));
    SPACE_NOTED.set(true);
}

thread_local! {
    /// Whether Save as Preset… of the preset export drill's second launch has closed again.
    static SAVED_AGAIN: Cell<bool> = const { Cell::new(false) };
    /// Whether Save As has shown its note on the colour space and closed again.
    static SPACE_NOTED: Cell<bool> = const { Cell::new(false) };
}

/// `VIOLETEAR_BENCH_BATCH_STOP`, on a library of thousands of photos: save them all through the
/// batch dialog and stop that by its Cancel, then again by Stop in the palette after Enter did
/// nothing and Escape left the dialog, and print whether the operation bar and the palette still
/// offered Stop right after.
pub fn batch_stop(window: &Rc<Window>) {
    let (window, win) = (window.clone(), window.window.downgrade());
    // The photos are links of one, a single stack otherwise.
    window.stacks.set_active(false);
    glib::spawn_future_local(async move {
        let root = until(&win, || super::ready(&window, 1000, "batch-stop")).await;
        for way in ["cancel", "palette"] {
            let Some(grid) = window.grid() else {
                fail("batch-stop", "the window shows no grid");
            };
            grid.select_items(&grid.items().collect::<Vec<_>>());
            let Some((output, save)) = save::batch(&window) else {
                fail("batch-stop", "the batch dialog did not open");
            };
            let folder = root.with_file_name(way);
            let _ = std::fs::create_dir_all(&folder);
            output.folder.replace(folder);
            // The keyboard on the button, as a click leaves it.
            save.grab_focus();
            save.emit_clicked();
            let shown = || window.busy.stop_shown().then_some(());
            soon(&win, 10, "batch-stop", "Stop never showed", shown).await;
            let dialog = save.ancestor(adw::Dialog::static_type());
            let Some(dialog) = dialog.and_downcast::<adw::Dialog>() else {
                fail("batch-stop", "the batch dialog went while it saved");
            };
            if way == "cancel" {
                let cancel = (super::sidebar::descendants(dialog.upcast_ref()).into_iter())
                    .filter_map(|w| w.downcast::<gtk::Button>().ok())
                    .find(|b| b.label().as_deref() == Some("_Cancel"));
                cancel.inspect(|cancel| cancel.emit_clicked());
            } else {
                super::loupe::xtest("move 550 192; focus; key Return; key Escape; sleep 0.5").await;
                if window.window.visible_dialog().is_some() || !window.busy.stop_shown() {
                    let why = "Escape did not leave the batch saving, or Enter stopped it";
                    fail("batch-stop", why);
                }
            }
            // The batch closes a dialog still there as it ends.
            drop((dialog, output, save));
            if way == "palette" {
                let palette = crate::palette::open(&window, crate::palette::Mode::Commands);
                palette.type_query("Stop");
                glib::timeout_future(std::time::Duration::from_millis(400)).await;
                super::loupe::xtest("move 550 192; focus; key Return; sleep 0.2").await;
            }
            let offered = window.busy.stop_shown();
            window.sync_front();
            let listed = window.listed("win.stop");
            let saved = || EXPORTED.take();
            let results = soon(&win, 50, "batch-stop", "the batch never ended", saved).await;
            let stopped = results.iter().any(|r| r.is_err());
            println!("bench batch-stop {way} offered={offered} listed={listed} stopped={stopped}");
            if offered || listed || !stopped {
                fail(
                    "batch-stop",
                    "Stop was offered once asked for or stopped nothing",
                );
            }
            let closed = || window.window.visible_dialog().is_none().then_some(());
            soon(&win, 5, "batch-stop", "a dialog never closed", closed).await;
        }
        quit(&win);
    });
}

/// `VIOLETEAR_BENCH_BUSY`: hold the window's operation bar as a work does once the window has
/// settled, and print what it shows: nothing for a work that ends within
/// [`OPENING`](crate::loading::OPENING), then for a longer one nothing before it, a pulse after
/// it, the fraction it fills to and nothing once it has ended, with a picture of the window at
/// `shot` while it pulses.
pub fn busy(window: &Rc<Window>, shot: Option<PathBuf>) {
    let done: Rc<Cell<bool>> = Rc::default();
    let mut started = false;
    poll(window, move |window| {
        if !started && super::settled(window) {
            started = true;
            let steps = busy_steps(window.clone(), done.clone(), shot.clone());
            glib::MainContext::default().spawn_local_with_priority(glib::Priority::HIGH, steps);
        }
        done.get()
    });
}

/// Halfway to [`OPENING`](crate::loading::OPENING), ahead of the timers of the app, as a busy
/// machine may get to both at once.
fn early() -> impl Future<Output = ()> {
    glib::timeout_future_with_priority(glib::Priority::HIGH, crate::loading::OPENING / 2)
}

async fn busy_steps(window: Rc<Window>, done: Rc<Cell<bool>>, shot: Option<PathBuf>) {
    let wait = |ms| glib::timeout_future(std::time::Duration::from_millis(ms));
    let quick = window.busy.start();
    early().await;
    drop(quick);
    wait(160).await;
    let quick = window.busy.shown();
    let work = window.busy.start();
    early().await;
    let before = window.busy.shown();
    wait(240).await;
    let pulsing = window.busy.shown();
    if let Some(path) = shot {
        while !super::shot(&window.window, &path) {
            wait(20).await;
        }
    }
    work.fill(0.5);
    let filled = window.busy.shown();
    drop(work);
    let after = window.busy.shown();
    let said =
        format!("quick={quick} before={before} pulsing={pulsing} filled={filled} after={after}");
    if said != "quick=off before=off pulsing=pulse filled=0.50 after=off" {
        fail("busy", &said);
    }
    println!("bench busy {said}");
    done.set(true);
}

/// `VIOLETEAR_BENCH_STOP`: once the window has settled, have the analysis pass say it has photos
/// left and hold the operation bar with a work that can be stopped, and print what the status bar
/// shows at its start within [`OPENING`](crate::loading::OPENING) of the pass and after it, before
/// the work's bar comes up and after, whether pressing Stop stopped the work, and what shows once
/// it is pressed and once the pass has ended, with a picture of the window at `shot` while Stop
/// shows. The status bar has to keep its height.
pub fn stop(window: &Rc<Window>, shot: Option<PathBuf>) {
    let done: Rc<Cell<bool>> = Rc::default();
    let mut started = false;
    poll(window, move |window| {
        if !started && super::settled(window) {
            started = true;
            let steps = stop_steps(window.clone(), done.clone(), shot.clone());
            glib::MainContext::default().spawn_local_with_priority(glib::Priority::HIGH, steps);
        }
        done.get()
    });
}

async fn stop_steps(window: Rc<Window>, done: Rc<Cell<bool>>, shot: Option<PathBuf>) {
    let wait = |ms| glib::timeout_future(std::time::Duration::from_millis(ms));
    let start = || match (
        window.status.indexing().is_empty(),
        window.busy.stop_shown(),
    ) {
        (true, false) => "empty",
        (false, false) => "line",
        (true, true) => "stop",
        (false, true) => "both",
    };
    let height = || window.status.widget().height();
    window.analysed(16, 1234, true);
    early().await;
    let (quick, low) = (start(), height());
    wait(240).await;
    let (pass, lined) = (start(), height());
    let work = window.busy.start();
    let stopped: Rc<Cell<bool>> = Rc::default();
    work.stoppable(glib::clone!(
        #[strong]
        stopped,
        move || stopped.set(true)
    ));
    work.fill(0.4);
    early().await;
    let before = start();
    wait(240).await;
    let (offered, stopping) = (start(), height());
    if let Some(path) = shot {
        while !super::shot(&window.window, &path) {
            wait(20).await;
        }
    }
    window.busy.press_stop();
    let after = start();
    drop(work);
    window.analysed(1234, 0, true);
    let said = format!(
        "quick={quick} pass={pass} before={before} offered={offered} stopped={} after={after} ended={}",
        stopped.get(),
        start()
    );
    if said != "quick=empty pass=line before=line offered=stop stopped=true after=line ended=empty"
    {
        fail("stop", &said);
    }
    if low != lined || low != stopping {
        let why = format!("the status bar went from {low} px to {lined} px and {stopping} px");
        fail("stop", &why);
    }
    println!("bench stop {said}");
    done.set(true);
}

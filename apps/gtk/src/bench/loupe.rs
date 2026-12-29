//! The loupe's drills: `VIOLETEAR_BENCH_ZOOM`, which zooms the large photo by Ctrl+scroll with real
//! input through `build-aux/xtest.py` and measures how far the point under the pointer moves, then
//! steps on zoomed, and `VIOLETEAR_BENCH_LOADING`, which times the spinners of decodes held back on
//! purpose.

use super::{NEVER, WALKED, fail, ms, quit, until};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// The generated photo at a camera's size, whose preview fills the screen.
const LARGE: &str = "DSCF0401.JPG";
/// The wheel notches taken in, then out again, at each place.
const NOTCHES: usize = 5;
/// How far the point under the pointer may move in a step, in pixels, for rounding to whole ones.
const SLACK: f64 = 2.0;

/// Run `build-aux/xtest.py` on this display, a line of `steps` at a time, each once the app has
/// caught up with what came before, as GTK runs no key binding on a widget it has not shown yet,
/// back once the app has caught up with the last too.
pub(super) async fn xtest(steps: &str) {
    for steps in steps.lines() {
        caught_up().await;
        send(steps).await;
    }
    caught_up().await;
}

/// Run `build-aux/xtest.py` on this display, back once its last step is done.
async fn send(steps: &str) {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../build-aux/xtest.py");
    let display = std::env::var("DISPLAY").unwrap_or_default();
    let argv = ["python3", script, &display, steps].map(std::ffi::OsStr::new);
    let ran = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
        Ok(run) => run.wait_check_future().await,
        Err(e) => Err(e),
    };
    if let Err(e) = ran {
        eprintln!("bench failed: xtest.py {steps:?}: {e}");
        std::process::exit(1);
    }
}

/// Wait until the app has handled the input sent to it and drawn what it was told to, however far
/// behind a busy machine leaves it.
pub(super) async fn caught_up() {
    if let Some(display) = gtk::gdk::Display::default() {
        display.sync();
    }
    // At a frame's priority, so after all the input, and then below everything else, so first what
    // the input put off to an idle is done and then the frame that asked for, due within 17 ms.
    // An animation that a busy machine draws without a pause lets nothing below it run, so half a
    // second is enough. A key held down leaves this no turn there at all, as GTK draws the frames
    // its repeats ask for ahead of everything else, so it waits five seconds at most.
    let frame = glib::Priority::from(gtk::gdk::PRIORITY_REDRAW as i32);
    let low = glib::Priority::LOW;
    let turn =
        |priority, ms| glib::timeout_future_with_priority(priority, Duration::from_millis(ms));
    let idle = async { (turn(low, 0).await, turn(low, 20).await) };
    let done = async {
        turn(frame, 0).await;
        glib::future_with_timeout_with_priority(frame, Duration::from_millis(500), idle).await
    };
    let _ = glib::future_with_timeout(Duration::from_secs(5), done).await;
}

/// Where the drill zooms: a name, where the pointer stands as fractions of the view, the zoom it
/// starts at (`None` fitted) and its steps, a wheel notch in or out each, or with `pinch` the
/// zooms a pinch would hand on.
struct Leg {
    name: &'static str,
    at: (f64, f64),
    from: Option<f64>,
    pinch: &'static [f64],
}

const LEGS: [Leg; 4] = [
    Leg {
        name: "middle",
        at: (0.5, 0.5),
        from: Some(1.0),
        pinch: &[],
    },
    Leg {
        name: "corner",
        at: (0.12, 0.12),
        from: Some(1.0),
        pinch: &[],
    },
    // Off the middle of a fitted photo, through the zooms where each side starts to fill the view.
    Leg {
        name: "fitted",
        at: (0.3, 0.35),
        from: None,
        pinch: &[],
    },
    Leg {
        name: "pinch",
        at: (0.3, 0.35),
        from: None,
        pinch: &[0.45, 0.6, 0.9, 1.3, 0.9, 0.6, 0.45],
    },
];

/// `VIOLETEAR_BENCH_ZOOM`: the large photo in the loupe, zoomed at each [`Leg`] five wheel notches
/// in and five out with Ctrl held, or through a pinch's zooms, printing after each step how far
/// the point under the pointer before it moved, `bench zoom <leg> zoom=<z> drift=<dx>,<dy>`, a
/// side the photo does not fill being centred, and the worst over the sides it fills as
/// `bench zoom <leg> worst=<px>`. It exits 1 where that passes two pixels. Then it steps on
/// zoomed ([`zoom_kept`]), with a picture at `shot` unless that is `1`.
pub fn zoom(window: &Rc<Window>, shot: PathBuf) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let loupe = until(&win, || {
            let window = weak.upgrade()?;
            let grid = window
                .grid()
                .filter(|g| WALKED.get() && g.store.n_items() > 0)?;
            let at = grid.items().position(|item| item.rel().ends_with(LARGE))?;
            window.open_loupe(at as u32);
            window.loupe()
        })
        .await;
        let viewer = loupe.viewer().clone();
        until(&win, || viewer.zoom_now()).await;
        let mut failed = false;
        for leg in LEGS {
            viewer.set_zoom(leg.from, None);
            glib::timeout_future(Duration::from_millis(300)).await;
            let Some((x, y)) = viewer.spot(leg.at) else {
                fail("zoom", "the photo is not laid out");
            };
            let (sx, sy) = win.upgrade().map_or((0.0, 0.0), |w| w.surface_transform());
            xtest(&format!("move {:.0} {:.0}; sleep 0.3", x + sx, y + sy)).await;
            let under = || {
                viewer.under_pointer().unwrap_or_else(|| {
                    let (pointer, photo) = (viewer.pointer(), viewer.placed());
                    let why = format!("the pointer {pointer:?} is not over the photo {photo:?}");
                    fail("zoom", &format!("{}: {why}", leg.name))
                })
            };
            let steps = match leg.pinch.len() {
                0 => NOTCHES * 2,
                n => n,
            };
            let mut worst: f64 = 0.0;
            for step in 0..steps {
                let [before, _, _] = under();
                match leg.pinch.get(step) {
                    Some(&zoom) => {
                        viewer.set_zoom(Some(zoom), viewer.pointer());
                        glib::timeout_future(Duration::from_millis(300)).await;
                    }
                    None => {
                        let notch = if step < NOTCHES { 1 } else { -1 };
                        xtest(&format!(
                            "keydown ctrl; scroll {notch}; keyup ctrl; sleep 0.3"
                        ))
                        .await;
                    }
                }
                let [after, drawn, view] = under();
                let Some(zoom) = viewer.zoom_now() else {
                    fail("zoom", "the photo went as it was zoomed");
                };
                // Only a side the photo fills can keep its point, as a shorter one is centred.
                let drift = |axis: usize| {
                    let pick = |p: (f64, f64)| [p.0, p.1][axis];
                    (pick(drawn) >= pick(view)).then(|| (pick(after) - pick(before)) * pick(drawn))
                };
                let (dx, dy) = (drift(0), drift(1));
                let said = |d: Option<f64>| d.map_or("centred".to_string(), |d| format!("{d:.1}"));
                println!(
                    "bench zoom {} zoom={zoom:.2} drift={},{}",
                    leg.name,
                    said(dx),
                    said(dy)
                );
                worst = worst.max(dx.unwrap_or(0.0).hypot(dy.unwrap_or(0.0)));
            }
            println!("bench zoom {} worst={worst:.1}", leg.name);
            failed |= worst > SLACK;
        }
        if failed {
            fail("zoom", "the point under the pointer moved");
        }
        if let Some(window) = weak.upgrade() {
            zoom_kept(&window, &shot).await;
        }
        quit(&win);
    });
}

/// The zoom and the centre a step keeps: five photos of the generated size in a row, the first
/// zoomed to 300 % off its middle and stepped from three times at once with each decode held
/// back, so the second and third wait for theirs, and the last stepped from fitted. Prints `bench
/// zoom step zoom=<z> centre=<x>,<y> of <x>,<y>` and `bench zoom step fitted=<bool>`, exiting 1
/// where the step lost either.
async fn zoom_kept(window: &Rc<Window>, shot: &Path) {
    let (Some(grid), Some(loupe)) = (window.grid(), window.loupe()) else {
        fail("zoom", "no grid or loupe");
    };
    let items: Vec<_> = grid.items().collect();
    let small = |at: usize| {
        items.get(at).is_some_and(|i| {
            i.photo().kind == violetear_core::Kind::Image
                && i.rel().ends_with(".JPG")
                && !i.rel().ends_with(LARGE)
        })
    };
    let Some(first) = (0..items.len()).find(|&at| (at..at + 5).all(small)) else {
        fail("zoom", "no five photos of the generated size in a row");
    };
    let viewer = loupe.viewer().clone();
    let win = window.window.downgrade();
    window.open_loupe(first as u32);
    until(&win, || viewer.zoom()).await;
    // The photo after it decoded ahead.
    glib::timeout_future(Duration::from_millis(300)).await;
    viewer.set_zoom(Some(3.0), None);
    viewer.set_centre([Some(0.4), Some(0.55)]);
    let (zoom, [Some(x), Some(y)]) = viewer.view() else {
        fail("zoom", "the photo does not fill its view at 300 %");
    };
    crate::decodes::DELAY_MS.store(300, Ordering::Relaxed);
    for _ in 0..3 {
        loupe.step(1);
    }
    let third = items[first + 3].clone();
    let at = |viewer: &crate::viewer::Viewer| {
        let drawn = viewer.item().as_ref() == Some(&third) && viewer.zoom().is_some();
        drawn.then(|| viewer.view())
    };
    let (kept, [kx, ky]) = until(&win, || at(&viewer)).await;
    crate::decodes::DELAY_MS.store(0, Ordering::Relaxed);
    let (kx, ky) = (kx.unwrap_or(0.5), ky.unwrap_or(0.5));
    let z = kept.unwrap_or_default();
    println!("bench zoom step zoom={z:.2} centre={kx:.2},{ky:.2} of {x:.2},{y:.2}");
    if shot != Path::new("1") {
        // Past the crossfade from the spinner.
        glib::timeout_future(Duration::from_millis(400)).await;
        super::shot(&window.window, shot);
    }
    if kept != zoom || (kx - x).abs() > 0.01 || (ky - y).abs() > 0.01 {
        fail("zoom", "a step lost the zoom or the centre");
    }
    viewer.set_zoom(None, None);
    loupe.step(1);
    let fourth = items[first + 4].clone();
    let fitted = until(&win, || {
        (viewer.item().as_ref() == Some(&fourth))
            .then(|| viewer.zoom())
            .flatten()
    })
    .await;
    println!("bench zoom step fitted={}", fitted.is_none());
    if fitted.is_some() {
        fail("zoom", "a step from a fitted photo zoomed the next");
    }
    // Fitted with Ctrl+0 while the photo stepped to still decodes, which takes it as it lands.
    window.open_loupe(first as u32);
    until(&win, || viewer.zoom()).await;
    viewer.set_zoom(Some(3.0), None);
    crate::decodes::DELAY_MS.store(300, Ordering::Relaxed);
    for _ in 0..3 {
        loupe.step(1);
    }
    loupe.set_zoom(None);
    let landed = until(&win, || {
        (viewer.item().as_ref() == Some(&third))
            .then(|| viewer.zoom())
            .flatten()
    })
    .await;
    crate::decodes::DELAY_MS.store(0, Ordering::Relaxed);
    println!("bench zoom step ctrl0 fitted={}", landed.is_none());
    if landed.is_some() {
        fail(
            "zoom",
            "the kept zoom overrode Ctrl+0 pressed while the photo decoded",
        );
    }
    // A step across a video keeps the zoom for the photo after it: an undated copy of a scan
    // named between the two undated videos lies between them, followed by the scan itself.
    let Some(root) = window
        .library()
        .and_then(|l| Some(l.local()?.root().to_path_buf()))
    else {
        fail("zoom", "no library here");
    };
    super::only_in_tmp("zoom", &root);
    let between = "2026/2026-01 Family/PXL_20260101_150400000.png";
    if std::fs::copy(root.join("Scans/postcard-1.png"), root.join(between)).is_err() {
        fail("zoom", "cannot copy the scan");
    }
    let image = |items: &[crate::item::Item], at: usize| {
        items
            .get(at)
            .is_some_and(|i| i.photo().kind == violetear_core::Kind::Image)
    };
    let (items, video) = until(&win, || {
        let items: Vec<_> = grid.items().collect();
        let video = (1..items.len()).find(|&at| {
            items[at].photo().kind == violetear_core::Kind::Video
                && image(&items, at - 1)
                && image(&items, at + 1)
        })?;
        Some((items, video))
    })
    .await;
    window.open_loupe(video as u32 - 1);
    until(&win, || viewer.zoom()).await;
    viewer.set_zoom(Some(2.0), None);
    loupe.step(1);
    loupe.step(1);
    let after = items[video + 1].clone();
    let kept = until(&win, || {
        (viewer.item().as_ref() == Some(&after))
            .then(|| viewer.zoom())
            .flatten()
    })
    .await;
    println!(
        "bench zoom step video kept={}",
        kept.is_some_and(|z| (z - 2.0).abs() < 1e-6)
    );
    if kept.is_none() {
        fail("zoom", "a step across a video lost the zoom");
    }
}

/// The loupe stepped through up to 30 photos at once, no video among them, each decode held back:
/// the decodes of the photos stepped past that had not started are let go, so the last photo
/// lands about one decode later. Prints `bench loading stepped photos=<n> landed=<ms>
/// dropped=<k>`, exiting 1 where none was let go.
async fn stepped_fast(window: &Rc<Window>) {
    let (Some(grid), Some(loupe)) = (window.grid(), window.loupe()) else {
        fail("loading", "no grid or loupe");
    };
    let items: Vec<_> = grid.items().collect();
    let kinds: Vec<_> = items.iter().map(|i| i.photo().kind).collect();
    // The longest run without a video, which the loupe would play.
    let (mut from, mut start, mut longest) = (0, 0, 0);
    for run in kinds.split(|k| *k == violetear_core::Kind::Video) {
        if run.len() > longest {
            (start, longest) = (from, run.len());
        }
        from += run.len() + 1;
    }
    // Ending on a photo the core decodes, as a raw shows why it cannot be shown.
    let last = (start..start + longest.min(31))
        .rev()
        .find(|&at| kinds[at] == violetear_core::Kind::Image);
    let Some(last) = last.filter(|last| last - start >= 12) else {
        fail("loading", "the library holds no run of a dozen photos");
    };
    let viewer = loupe.viewer().clone();
    let (begun, before) = (
        Instant::now(),
        crate::decodes::DROPPED.load(Ordering::Relaxed),
    );
    window.open_loupe(start as u32);
    for _ in start..last {
        loupe.step(1);
    }
    soon(|| {
        let shown = viewer.item().as_ref() == Some(&items[last]);
        (shown && viewer.zoom().is_some()).then_some(())
    })
    .await;
    let dropped = crate::decodes::DROPPED.load(Ordering::Relaxed) - before;
    println!(
        "bench loading stepped photos={} landed={:.0} dropped={dropped}",
        last - start,
        ms(begun)
    );
    if dropped == 0 {
        fail("loading", "no decode of a photo stepped past was let go");
    }
}

/// An edited photo whose decode and render are each held back 400 ms: blank, then the spinner
/// from 160 ms on until its render lands, with no blank view meanwhile, as the decode lands.
/// Prints `bench loading edited spinner-at=<ms> landed=<ms>`, with a picture at
/// `<shot>.edited.png` between the decode and the render unless `shot` is `1`.
async fn edited(window: &Rc<Window>, shot: &Path) {
    let (Some(grid), Some(loupe)) = (window.grid(), window.loupe()) else {
        fail("loading", "no grid or loupe");
    };
    let viewer = loupe.viewer().clone();
    let items: Vec<_> = grid.items().collect();
    let jpeg = |at: &usize| {
        let rel = items[*at].rel();
        rel.ends_with(".JPG") && !rel.ends_with(LARGE)
    };
    let first = (0..items.len()).find(jpeg);
    let second = first.and_then(|first| (first + 4..items.len()).find(jpeg));
    let (Some(first), Some(second)) = (first, second) else {
        fail("loading", "the library holds too few photos");
    };
    // Both edited, so the render kept is the second's and the first's decode is let go.
    crate::decodes::DELAY_MS.store(0, Ordering::Relaxed);
    for at in [first, second] {
        window.open_loupe(at as u32);
        soon(|| (window.edit.item().as_ref() == Some(&items[at])).then_some(())).await;
        window.edit.change("exposure", |p| p.exposure = 1.0);
        soon(|| viewer.zoom().map(|_| ())).await;
    }
    hold(10_000);
    let start = Instant::now();
    window.open_loupe(first as u32);
    soon(|| viewer.spinning().then_some(())).await;
    let spun = ms(start);
    hold(400);
    let mut pictured = shot == Path::new("1");
    loop {
        let spinning = viewer.spinning();
        if !spinning && viewer.zoom().is_some() {
            break;
        }
        if !spinning {
            fail(
                "loading",
                "an edited photo went blank before its render landed",
            );
        }
        if start.elapsed() > Duration::from_secs(10) {
            fail("loading", NEVER);
        }
        if !pictured && loupe.pixels().is_some() {
            pictured = true;
            glib::timeout_future(Duration::from_millis(60)).await;
            super::shot(&window.window, &shot.with_extension("edited.png"));
        }
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    println!(
        "bench loading edited spinner-at={spun:.0} landed={:.0}",
        ms(start)
    );
    if spun < crate::loading::OPENING.as_secs_f64() * 1000.0 - 1.0 {
        fail("loading", "the spinner came up before its wait was over");
    }
}

/// A photo with its thumbnail, whose decode is held back 400 ms, after `after` and far enough from
/// it that the loupe has not decoded it ahead: its thumbnail blurred in its place from the first
/// frame and no spinner, until the photo lands and its blur fades. Prints `bench loading stand-in
/// shown=<ms> landed=<ms> spinner=false blurred=false`, with pictures at `<shot>.stand-in.png`
/// past 160 ms and, with the fade slowed, `<shot>.fading.png` unless `shot` is `1`, and exits 1
/// where the stand-in did not show or the spinner did.
async fn stand_in(window: &Rc<Window>, images: &[(u32, String)], after: u32, shot: &Path) {
    let (Some(grid), Some(loupe)) = (window.grid(), window.loupe()) else {
        fail("loading", "no grid or loupe");
    };
    let Some(&(at, _)) = (images.iter()).find(|(at, rel)| *at > after + 2 && !rel.ends_with(LARGE))
    else {
        fail("loading", "the library holds too few images");
    };
    let Some(item) = grid.store.item(at).and_downcast::<crate::item::Item>() else {
        fail("loading", "no item");
    };
    // The grid in front until its cell holds the thumbnail, which it may not have made yet.
    window.grid_with(None);
    let thumbnail = soon(|| item.thumbnail()).await;
    // Past the crossfade the photo before landed with.
    glib::timeout_future(Duration::from_millis(
        2 * u64::from(crate::loading::FADE_MS),
    ))
    .await;
    let viewer = loupe.viewer().clone();
    let picture = viewer.picture().clone();
    let slowed = gtk::CssProvider::new();
    if shot != Path::new("1") {
        slowed.load_from_string(".violetear-picture { transition-duration: 3s; }");
        gtk::style_context_add_provider_for_display(
            &picture.display(),
            &slowed,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
    }
    let start = Instant::now();
    window.open_loupe(at);
    let standing = picture.paintable().is_some()
        && viewer.standing().as_ref() == Some(&thumbnail)
        && picture.has_css_class("violetear-blurred")
        && viewer.page.visible_child_name().as_deref() == Some("photo");
    if !standing {
        fail(
            "loading",
            "the photo's thumbnail did not stand in for it blurred",
        );
    }
    let shown = ms(start);
    let (mut spun, mut pictured) = (false, false);
    loop {
        spun |= viewer.spinning();
        // Past the spinner's wait, again after a frame until there is a picture, while the photo
        // still decodes.
        if start.elapsed() > crate::loading::OPENING && !pictured && shot != Path::new("1") {
            pictured = super::shot(&window.window, &shot.with_extension("stand-in.png"));
        }
        if viewer.item().as_ref() == Some(&item) && viewer.zoom_now().is_some() {
            break;
        }
        if start.elapsed() > Duration::from_secs(10) {
            fail("loading", NEVER);
        }
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    let landed = ms(start);
    let blurred = picture.has_css_class("violetear-blurred");
    if shot != Path::new("1") {
        glib::timeout_future(Duration::from_millis(1200)).await;
        super::shot(&window.window, &shot.with_extension("fading.png"));
        gtk::style_context_remove_provider_for_display(&picture.display(), &slowed);
    }
    println!(
        "bench loading stand-in shown={shown:.0} landed={landed:.0} spinner={spun} blurred={blurred}"
    );
    if spun || blurred {
        fail(
            "loading",
            "the stand-in showed the spinner or kept its blur",
        );
    }
}

/// The large photo opened with its decode held back and the window made smaller meanwhile, whose
/// stand-in follows the view, then two photos compared and the candidate stepped on twice at
/// 200 %, and last one stepped to at 400 % as the window is made smaller. Each photo lands in its
/// stand-in's place, printed as `bench loading resized photo=<w>x<h>`, `bench loading compared
/// photo=<w>x<h> zoomed=<w>x<h>` and `bench loading resized-zoomed photo=<w>x<h>`, with that
/// stand-in at `<shot>.resized-zoomed.png` unless `shot` is `1`.
async fn in_place(window: &Rc<Window>, large: &str, shot: &Path) {
    let (Some(grid), Some(loupe), Some(compare)) = (
        window.grid(),
        window.loupe(),
        window.compare.borrow().clone(),
    ) else {
        fail("loading", "no grid, loupe or compare");
    };
    let win = &window.window;
    let Some(item) = grid.items().find(|i| i.rel() == large) else {
        fail("loading", "the grid lost the large photo");
    };
    window.grid_with(Some(&item));
    soon(|| item.thumbnail()).await;
    let viewer = loupe.viewer();
    let size = (win.width(), win.height());
    // A stand-in follows the view before its photo lands, however late a busy machine lays it out.
    let shrink = async || {
        soon(|| stands(viewer)).await;
        let stood = viewer.placed();
        win.set_default_size(size.0 - 200, size.1 - 150);
        soon(|| (viewer.placed() != stood).then_some(())).await;
    };
    hold(10_000);
    loupe.show(&item);
    window.bring_child(&loupe.page);
    shrink().await;
    let (w, h) = lands_in_place(&[viewer]).await;
    win.set_default_size(size.0, size.1);
    println!("bench loading resized photo={w:.0}x{h:.0}");

    // Those the drill took no thumbnail from and edited none of.
    let items: Vec<_> = grid.items().collect();
    let held = |item: &crate::item::Item| {
        item.photo().kind == violetear_core::Kind::Image
            && item.thumbnail().is_some()
            && !window.edit.unsaved(&item.rel())
    };
    let Some(four) = items.windows(4).find(|four| four.iter().all(held)) else {
        fail("loading", "the grid holds no run of four images");
    };
    window.grid_with(Some(&four[0]));
    hold(10_000);
    crate::compare::open(window);
    let (w, h) = lands_in_place(&compare.viewers()).await;
    compare.set_zoom(Some(2.0));
    hold(10_000);
    // To the one after the one decoded ahead.
    for _ in 0..2 {
        compare.press(gtk::gdk::Key::Right, gtk::gdk::ModifierType::empty());
    }
    let (zw, zh) = lands_in_place(&compare.viewers()[1..]).await;
    println!("bench loading compared photo={w:.0}x{h:.0} zoomed={zw:.0}x{zh:.0}");

    // Off the middle, so a stand-in that kept its corner as the view shrinks would stand elsewhere.
    loupe.show(&four[0]);
    window.bring_child(&loupe.page);
    soon(|| viewer.zoom_now()).await;
    glib::timeout_future(Duration::from_millis(100)).await;
    viewer.set_view((Some(4.0), [Some(0.4); 2]));
    glib::timeout_future(Duration::from_millis(100)).await;
    loupe.decodes().clear();
    hold(10_000);
    loupe.step(1);
    shrink().await;
    if shot != Path::new("1") {
        glib::timeout_future(Duration::from_millis(150)).await;
        super::shot(win, &shot.with_extension("resized-zoomed.png"));
    }
    let (w, h) = lands_in_place(&[viewer]).await;
    win.set_default_size(size.0, size.1);
    println!("bench loading resized-zoomed photo={w:.0}x{h:.0}");
}

/// The large photo and a copy of it that holds a preview, as a camera files one, each opened with
/// its decode held back and its thumbnail in the cache alone: the one shows that thumbnail blurred
/// and the other its preview without a blur, and each lands in its place, printed as `bench loading
/// cached|preview shown=<ms> landed=<ms>`, with the window at `<shot>.cached.png` and
/// `<shot>.preview.png` between the two unless `shot` is `1`.
async fn filed(window: &Rc<Window>, large: &str, shot: &Path) {
    const COPY: &str = "PREVIEW.JPG";
    let (Some(root), Some(grid), Some(loupe)) =
        (super::root_of(window), window.grid(), window.loupe())
    else {
        fail("loading", "no library, grid or loupe");
    };
    super::only_in_tmp("loading", &root);
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        let jpeg = std::fs::read(root.join(large))?;
        let preview = shrunk(&root.join(large), 1616)?;
        let copy = violetear_core::testing::mpf(&jpeg, &[(0x1_0002, &preview)]);
        Ok(std::fs::write(root.join(COPY), copy)?)
    };
    write().unwrap_or_else(|e| fail("loading", &format!("cannot write {COPY}: {e}")));
    let viewer = loupe.viewer();
    for (rel, what) in [(large, "cached"), (COPY, "preview")] {
        window.grid_with(None);
        let item = soon(|| grid.items().find(|i| i.rel() == rel)).await;
        window.grid_with(Some(&item));
        soon(|| item.thumbnail()).await;
        item.forget_thumbnail();
        loupe.decodes().clear();
        hold(10_000);
        let start = Instant::now();
        loupe.show(&item);
        window.bring_child(&loupe.page);
        soon(|| {
            let blurred = viewer.picture().has_css_class("violetear-blurred");
            (viewer.standing().is_some() && blurred == (what == "cached")).then_some(())
        })
        .await;
        let shown = ms(start);
        if shot != Path::new("1") {
            glib::timeout_future(Duration::from_millis(
                u64::from(crate::loading::FADE_MS) + 20,
            ))
            .await;
            super::shot(&window.window, &shot.with_extension(format!("{what}.png")));
        }
        lands_in_place(&[viewer]).await;
        println!(
            "bench loading {what} shown={shown:.0} landed={:.0}",
            ms(start)
        );
    }
}

/// The photo at `path` as a JPEG no longer than `edge` either way.
fn shrunk(path: &Path, edge: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let small = violetear_core::thumb::pixels(path, edge)?.rgba;
    let small = image::DynamicImage::ImageRgba8(small).into_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&small)?;
    Ok(jpeg)
}

/// A RAW made of the large photo whose embedded picture is smaller than its view, beside that
/// photo: in compare it lands where its stand-in was, larger than the picture, and in survey the
/// two are drawn at one size, printed as `bench loading small-raw compared=<w>x<h>
/// surveyed=<w>x<h>,<w>x<h>`, with survey at `<shot>.small-raw.png` unless `shot` is `1`.
async fn small_raw(window: &Rc<Window>, large: &str, shot: &Path) {
    const RAW: &str = "SMALL.DNG";
    // The longest side of its picture, just large enough that the RAW is not developed instead.
    const PICTURE: u32 = 528;
    let (Some(root), Some(grid), Some(compare), Some(survey)) = (
        super::root_of(window),
        window.grid(),
        window.compare.borrow().clone(),
        window.survey.borrow().clone(),
    ) else {
        fail("loading", "no library, grid, compare or survey");
    };
    super::only_in_tmp("loading", &root);
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        use violetear_core::testing::{Sensor, dng_showing};
        let large = root.join(large);
        let (photo, picture) = (shrunk(&large, 1500)?, shrunk(&large, PICTURE)?);
        let raw = dng_showing(Sensor::Rggb, &photo, &picture, 1, "2025:01:02 03:04:05");
        Ok(std::fs::write(root.join(RAW), raw)?)
    };
    write().unwrap_or_else(|e| fail("loading", &format!("cannot write {RAW}: {e}")));
    window.grid_with(None);
    let item = |rel: &str| grid.items().find(|i| i.rel() == rel);
    let pair = soon(|| Some(vec![item(RAW)?, item(large)?])).await;
    for item in &pair {
        window.grid_with(Some(item));
        soon(|| item.thumbnail()).await;
    }
    // Room for each of the two to be drawn larger than the picture.
    let size = (window.window.width(), window.window.height());
    window.toggle_sidebar();
    window.window.set_default_size(1400, 900);
    soon(|| (window.window.width() >= 1390).then_some(())).await;
    grid.select_items(&pair);
    hold(10_000);
    crate::compare::open(window);
    let mut views = compare.viewers();
    views.sort_by_key(|v| v.item().is_some_and(|i| i.rel() == RAW));
    let (w, h) = lands_in_place(&views).await;
    crate::survey::open_on(window, pair);
    soon(|| {
        let (_, painted, tiles) = survey.laid();
        (tiles == 2 && painted == tiles).then_some(())
    })
    .await;
    // Laid out with the photos in it.
    glib::timeout_future(Duration::from_millis(100)).await;
    if shot != Path::new("1") {
        super::shot(&window.window, &shot.with_extension("small-raw.png"));
    }
    let drawn = survey.drawn();
    let said: Vec<_> = drawn.iter().map(|(w, h)| format!("{w}x{h}")).collect();
    let said = said.join(",");
    println!("bench loading small-raw compared={w:.0}x{h:.0} surveyed={said}");
    if w <= f64::from(PICTURE) || drawn[0] != drawn[1] || drawn[0].0 <= PICTURE as i32 {
        fail("loading", "a RAW was drawn no larger than its picture");
    }
    window.toggle_sidebar();
    window.window.set_default_size(size.0, size.1);
}

/// Whether `viewer` has a stand-in laid out.
fn stands(viewer: &crate::viewer::Viewer) -> Option<()> {
    let [_, (width, _)] = viewer.standing().and_then(|_| viewer.placed())?;
    (width > 0.0).then_some(())
}

/// Let the photo of each of `viewers`, whose decode is held back, land once its stand-in is laid
/// out, exiting 1 unless each is drawn where its stand-in was last, to half a pixel. Answers the
/// size the last one is drawn at.
async fn lands_in_place(viewers: &[&crate::viewer::Viewer]) -> (f64, f64) {
    soon(|| viewers.iter().try_for_each(|v| stands(v))).await;
    caught_up().await;
    hold(400);
    let stood = std::cell::RefCell::new(vec![None; viewers.len()]);
    soon(|| {
        for (viewer, stood) in viewers.iter().zip(stood.borrow_mut().iter_mut()) {
            if viewer.standing().is_some() {
                *stood = viewer.placed();
            }
        }
        (viewers.iter().all(|v| v.zoom_now().is_some())).then_some(())
    })
    .await;
    // Laid out with the photo in it.
    glib::timeout_future(Duration::from_millis(100)).await;
    let landed: Vec<_> = viewers.iter().map(|v| v.placed()).collect();
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5;
    for (stood, landed) in stood.borrow().iter().zip(&landed) {
        match (stood, landed) {
            (Some([at, size]), Some([a, s])) if near(*at, *a) && near(*size, *s) => {}
            _ => fail(
                "loading",
                &format!("a photo landed at {landed:?} with its stand-in at {stood:?}"),
            ),
        }
    }
    landed[landed.len() - 1].map_or((0.0, 0.0), |[_, size]| size)
}

/// The photos decoded ahead: stepped on and then back in a run of images, the loupe holds the
/// two after the photo shown in the direction of the step and the one behind it, and lets go of
/// the rest. Prints `bench loading ahead on=<offsets> back=<offsets>`, what it holds once its
/// decodes have landed by their places from the photo shown, and exits 1 unless they are
/// `-1,0,1,2` and `-2,-1,0,1`.
async fn ahead(window: &Rc<Window>) {
    let (Some(grid), Some(loupe)) = (window.grid(), window.loupe()) else {
        fail("loading", "no grid or loupe");
    };
    crate::decodes::DELAY_MS.store(0, Ordering::Relaxed);
    let items: Vec<_> = grid.items().collect();
    let image =
        |at: usize| (items.get(at)).is_some_and(|i| i.photo().kind == violetear_core::Kind::Image);
    let Some(first) = (2..items.len()).find(|&at| (at - 2..at + 4).all(image)) else {
        fail("loading", "the library holds no run of six images");
    };
    let viewer = loupe.viewer().clone();
    let decodes = loupe.decodes().clone();
    let mut said = Vec::new();
    window.open_loupe(first as u32);
    for (by, shown) in [(1, first + 1), (-1, first)] {
        soon(|| viewer.zoom_now().map(|_| ())).await;
        loupe.step(by);
        let at = soon(|| {
            let (held, asked) = decodes.wanted();
            let on = viewer.item().as_ref() == Some(&items[shown]) && viewer.zoom_now().is_some();
            (on && asked == 0).then_some(held)
        })
        .await;
        let mut offsets: Vec<i64> = (at.iter())
            .filter_map(|rel| items.iter().position(|i| i.rel() == *rel))
            .map(|i| i as i64 - shown as i64)
            .collect();
        offsets.sort();
        said.push(
            offsets
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    println!("bench loading ahead on={} back={}", said[0], said[1]);
    if said != ["-1,0,1,2", "-2,-1,0,1"] {
        fail(
            "loading",
            "the loupe did not decode ahead in the direction of its step",
        );
    }
}

/// Hold each decode and render back this long, those waiting by now too.
fn hold(ms: u64) {
    crate::decodes::DELAY_MS.store(ms, Ordering::Relaxed);
}

/// How many spinners have come up so far.
fn shown() -> u32 {
    crate::loading::SHOWN.load(Ordering::Relaxed)
}

/// Look every 10 ms until `ready` answers, giving up after ten seconds: finer than `super::soon`,
/// as the loading drill times its spinners by it.
#[track_caller]
fn soon<T>(ready: impl Fn() -> Option<T>) -> impl Future<Output = T> {
    let (start, at) = (Instant::now(), std::panic::Location::caller());
    async move {
        loop {
            if let Some(found) = ready() {
                return found;
            }
            if start.elapsed() > Duration::from_secs(10) {
                fail("loading", &format!("{NEVER} ({at})"));
            }
            glib::timeout_future(Duration::from_millis(10)).await;
        }
    }
}

/// `VIOLETEAR_BENCH_LOADING`: a small photo in the loupe with no spinner, then with each decode
/// held back 400 ms another photo, the large one zoomed past its preview, a run of photos stepped
/// through at once, an edited photo with its render held back too and three photos in survey,
/// each with its spinner, timed from the ask, while the large photo keeps its preview up with no
/// spinner. A `shot` that is no `1` gets the window while the loupe's spinner is up, as
/// `<shot>.sharper.png` while the large photo is decoded whole and as `<shot>.edited.png` while
/// an edit waits for its render.
pub fn loading(window: &Rc<Window>, shot: PathBuf) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        // The grid's thumbnails made first, as one on its way would put back in the cache what the
        // drill takes out of it, and stand in for the slow photo with no spinner.
        let images = until(&win, || {
            let grid = super::grid::painted(&weak)?;
            let images = grid.items().enumerate();
            let images = images.filter(|(_, i)| i.photo().kind == violetear_core::Kind::Image);
            Some(
                images
                    .map(|(at, i)| (at as u32, i.rel()))
                    .collect::<Vec<_>>(),
            )
        })
        .await;
        let (Some(window), Some(&(quick, _))) = (weak.upgrade(), images.first()) else {
            fail("loading", "the library holds no image");
        };
        let Some(loupe) = window.loupe() else {
            fail("loading", "no loupe");
        };
        let viewer = loupe.viewer().clone();
        // Decoded at once: never a spinner.
        let (start, before) = (Instant::now(), shown());
        window.open_loupe(quick);
        soon(|| viewer.zoom_now()).await;
        let landed = ms(start);
        // Past the spinner's wait, so one late to come up would be counted.
        glib::timeout_future(crate::loading::OPENING).await;
        let spun = shown() > before;
        println!("bench loading quick landed={landed:.0} spinner={spun}");
        if spun && landed < crate::loading::OPENING.as_secs_f64() * 1000.0 {
            fail(
                "loading",
                "a decode quicker than the spinner's wait showed it",
            );
        }
        // Until the spinner is up, however late a busy machine shows it.
        hold(10_000);
        // Far enough from the first that the loupe has not decoded it ahead.
        let Some(&(slow, _)) = images
            .iter()
            .find(|(at, rel)| *at > quick + 2 && !rel.ends_with(LARGE))
        else {
            fail("loading", "the library holds too few images");
        };
        // Without its thumbnail, the cache's neither, so it waits blank and then with the spinner.
        let item = |at: u32| {
            window
                .grid()?
                .store
                .item(at)
                .and_downcast::<crate::item::Item>()
        };
        if let (Some(item), Some(root)) = (item(slow), super::root_of(&window)) {
            super::only_in_tmp("loading", &root);
            item.forget_thumbnail();
            let cache = violetear_core::paths::thumbnails_dir();
            while let Some((png, _)) =
                violetear_core::thumb::held(&cache, &root.join(item.rel()), 256)
            {
                std::fs::remove_file(png).unwrap_or_else(|e| fail("loading", &e.to_string()));
            }
        }
        let start = Instant::now();
        window.open_loupe(slow);
        soon(|| viewer.spinning().then_some(())).await;
        let spun = ms(start);
        hold(400);
        if shot != Path::new("1") {
            glib::timeout_future(Duration::from_millis(60)).await;
            super::shot(&window.window, &shot);
        }
        soon(|| (!viewer.spinning() && viewer.zoom_now().is_some()).then_some(())).await;
        println!(
            "bench loading slow spinner-at={spun:.0} landed={:.0}",
            ms(start)
        );
        if spun < crate::loading::OPENING.as_secs_f64() * 1000.0 - 1.0 {
            fail("loading", "the spinner came up before its wait was over");
        }
        stand_in(&window, &images, slow, &shot).await;
        // The large photo past its preview: the preview stays up, with no spinner over it, while
        // it is decoded whole.
        let Some((large, large_rel)) = images.iter().find(|(_, rel)| rel.ends_with(LARGE)) else {
            fail("loading", "the library holds no large photo");
        };
        window.open_loupe(*large);
        soon(|| (!viewer.spinning() && viewer.zoom_now().is_some()).then_some(())).await;
        let preview = viewer
            .picture()
            .paintable()
            .map_or(0, |p| p.intrinsic_width());
        let start = Instant::now();
        viewer.set_zoom(Some(1.0), None);
        if shot != Path::new("1") {
            glib::timeout_future(crate::loading::OPENING).await;
            super::shot(&window.window, &shot.with_extension("sharper.png"));
        }
        let spun = std::cell::Cell::new(false);
        soon(|| {
            spun.set(spun.get() || viewer.spinning());
            let width = viewer
                .picture()
                .paintable()
                .map_or(0, |p| p.intrinsic_width());
            (width > preview).then_some(())
        })
        .await;
        println!(
            "bench loading sharper landed={:.0} spinner={}",
            ms(start),
            spun.get()
        );
        if spun.get() {
            fail("loading", "a zoom past the preview put a spinner over it");
        }
        stepped_fast(&window).await;
        ahead(&window).await;
        edited(&window, &shot).await;
        in_place(&window, large_rel, &shot).await;
        small_raw(&window, large_rel, &shot).await;
        filed(&window, large_rel, &shot).await;
        // Three photos in survey, which decodes its own.
        let (Some(grid), Some(survey)) = (window.grid(), window.survey.borrow().clone()) else {
            fail("loading", "no survey");
        };
        grid.select_images(3);
        let (start, before) = (Instant::now(), shown());
        hold(10_000);
        crate::survey::open(&window);
        soon(|| (shown() > before).then_some(())).await;
        let spun = ms(start);
        hold(400);
        soon(|| {
            let (_, painted, tiles) = survey.laid();
            (painted == tiles).then_some(())
        })
        .await;
        println!(
            "bench loading survey spinner-at={spun:.0} painted={:.0}",
            ms(start)
        );
        quit(&win);
    });
}

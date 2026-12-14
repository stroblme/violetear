//! The loupe's drills: `COLIBRI_BENCH_ZOOM`, which zooms the large photo by Ctrl+scroll with real
//! input through `build-aux/xtest.py` and measures how far the point under the pointer moves.

use super::WALKED;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;
use std::time::Duration;

/// The generated photo at a camera's size, whose preview fills the screen.
const LARGE: &str = "DSCF0401.JPG";
/// The wheel notches taken in, then out again, at each place.
const NOTCHES: usize = 5;
/// How far the point under the pointer may move in a step, in pixels, for rounding to whole ones.
const SLACK: f64 = 2.0;

/// Run `build-aux/xtest.py` on this display, back once its last step is done.
pub(super) async fn xtest(steps: &str) {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../build-aux/xtest.py");
    let display = std::env::var("DISPLAY").unwrap_or_default();
    let argv = ["python3", script, &display, steps].map(std::ffi::OsStr::new);
    match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
        Ok(run) => {
            let _ = run.wait_future().await;
        }
        Err(e) => {
            eprintln!("bench: cannot run xtest.py: {e}");
            std::process::exit(1);
        }
    }
}

/// Wait until `ready` answers, looking every 20 ms.
pub(super) async fn until<T>(
    window: &glib::WeakRef<adw::ApplicationWindow>,
    ready: impl Fn() -> Option<T>,
) -> T {
    loop {
        if window.upgrade().is_none() {
            std::process::exit(1);
        }
        if let Some(found) = ready() {
            return found;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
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

/// `COLIBRI_BENCH_ZOOM`: the large photo in the loupe, zoomed at each [`Leg`] five wheel notches
/// in and five out with Ctrl held, or through a pinch's zooms, printing after each step how far
/// the point under the pointer before it moved, `bench zoom <leg> zoom=<z> drift=<dx>,<dy>`, a
/// side the photo does not fill being centred, and the worst over the sides it fills as
/// `bench zoom <leg> worst=<px>`. It exits 1 where that passes two pixels.
pub fn zoom(window: &Rc<Window>) {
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
        let viewer = loupe.viewer.clone();
        until(&win, || viewer.zoom_now()).await;
        let mut failed = false;
        for leg in LEGS {
            viewer.set_zoom(leg.from, None);
            glib::timeout_future(Duration::from_millis(300)).await;
            let Some((x, y)) = viewer.spot(leg.at) else {
                std::process::exit(1);
            };
            let (sx, sy) = win.upgrade().map_or((0.0, 0.0), |w| w.surface_transform());
            xtest(&format!("move {:.0} {:.0}; sleep 0.3", x + sx, y + sy)).await;
            let steps = match leg.pinch.len() {
                0 => NOTCHES * 2,
                n => n,
            };
            let mut worst: f64 = 0.0;
            for step in 0..steps {
                let Some([before, _, _]) = viewer.under_pointer() else {
                    eprintln!("bench zoom: the pointer is not over the photo");
                    std::process::exit(1);
                };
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
                let (Some(zoom), Some([after, drawn, view])) =
                    (viewer.zoom_now(), viewer.under_pointer())
                else {
                    std::process::exit(1);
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
            eprintln!("bench zoom: the point under the pointer moved");
            std::process::exit(1);
        }
        if let Some(app) = win.upgrade().and_then(|w| w.application()) {
            app.quit();
        }
    });
}

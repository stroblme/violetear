//! The chrome drill, `COLIBRI_BENCH_CHROME`: the sidebar's divider and those between split panes
//! dragged and double-clicked.

use super::loupe::xtest;
use super::{fail, quit, ready, shot, soon, until};
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use colibri_core::config::Theme;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// The sidebar's width as it opens (DESIGN.md, Sidebar).
const DEFAULT: i32 = 280;

type Win = glib::WeakRef<adw::ApplicationWindow>;

/// `COLIBRI_BENCH_CHROME`, on a library inside `/tmp`, with a folder for `shots` pictures of the
/// divider as it is dragged and of each layout's tabs, light and dark.
pub fn chrome(window: &Rc<Window>, shots: Option<PathBuf>) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let window = until(&win, || {
            let window = weak.upgrade()?;
            ready(&window, 2, "chrome")?;
            // Laid out, so the divider has a place.
            (window.panes.width() > 0).then_some(window)
        })
        .await;
        // Focus mode would fade the chrome the pictures are of.
        window.shell.update(|c| c.focus_mode = false);
        let sidebar = (window.panes.ancestor(gtk::Paned::static_type()))
            .and_downcast::<gtk::Paned>()
            .unwrap_or_else(|| fail("chrome", "the window has no sidebar"));
        sidebar_divider(&win, &window, &sidebar, shots.as_ref()).await;
        panes(&win, &window, shots.as_ref()).await;
        quit(&win);
    });
}

/// Drag the sidebar's divider and double-click it, which puts it back at its default width.
async fn sidebar_divider(
    win: &Win,
    window: &Rc<Window>,
    split: &gtk::Paned,
    shots: Option<&PathBuf>,
) {
    let (width, dragging) = drag(window, split, 80.0, shots).await;
    println!("bench chrome dragged width={width} dragging={dragging}");
    if width != DEFAULT + 80 || !dragging {
        fail("chrome", "the sidebar's divider never followed a drag");
    }
    double_click(window, split).await;
    let why = "a double-click on the sidebar's divider never put its default width back";
    soon(win, 5, "chrome", why, || {
        (split.position() == DEFAULT).then_some(())
    })
    .await;
    println!("bench chrome reset width={DEFAULT}");
}

/// Where on the screen the middle of `paned`'s handle stands, past the margin around `window`.
fn handle(window: &Window, paned: &gtk::Paned) -> (f32, f32) {
    let bounds = |w: Option<gtk::Widget>| w?.compute_bounds(&window.window);
    let (Some(first), Some(second)) = (bounds(paned.start_child()), bounds(paned.end_child()))
    else {
        fail("chrome", "a divider has no place");
    };
    let (x, y) = match paned.orientation() {
        gtk::Orientation::Vertical => (
            first.center().x(),
            (first.y() + first.height() + second.y()) / 2.0,
        ),
        _ => (
            (first.x() + first.width() + second.x()) / 2.0,
            first.center().y(),
        ),
    };
    let (dx, dy) = window.window.surface_transform();
    (x + dx as f32, y + dy as f32)
}

/// Drag `paned`'s handle `by` px along its axis and answer where it then stands and whether the
/// handle showed that it was dragged meanwhile, and no longer after.
async fn drag(
    window: &Window,
    paned: &gtk::Paned,
    by: f32,
    shots: Option<&PathBuf>,
) -> (i32, bool) {
    let (x, y) = handle(window, paned);
    let (dx, dy) = match paned.orientation() {
        gtk::Orientation::Vertical => (0.0, by),
        _ => (by, 0.0),
    };
    let steps: String = (1..=10)
        .map(|i| {
            let f = i as f32 / 10.0;
            format!("move {} {}; sleep 0.03; ", x + dx * f, y + dy * f)
        })
        .collect();
    xtest(&format!(
        "move {x} {y}; sleep 0.2; down; sleep 0.1; {steps}sleep 0.2"
    ))
    .await;
    let during = paned.has_css_class("dragging");
    if let Some(dir) = shots.filter(|_| paned.orientation() == gtk::Orientation::Horizontal) {
        pictures(window, dir, "divider-dragged").await;
    }
    xtest("up; sleep 0.3").await;
    (paned.position(), during && !paned.has_css_class("dragging"))
}

async fn double_click(window: &Window, paned: &gtk::Paned) {
    let (x, y) = handle(window, paned);
    // Longer than a double-click after the press before it.
    xtest(&format!(
        "move {x} {y}; sleep 0.6; down; up; sleep 0.05; down; up; sleep 0.3"
    ))
    .await;
}

/// Split the main column into two panes side by side and one of those into two on top of each
/// other, and drag each divider and double-click it.
async fn panes(win: &Win, window: &Rc<Window>, shots: Option<&PathBuf>) {
    let grid = window.grid();
    let jpeg = grid.and_then(|g| g.items().position(|i| i.rel().ends_with(".JPG")));
    window.open_loupe(jpeg.unwrap_or_default() as u32);
    let why = "the loupe never opened";
    soon(win, 10, "chrome", why, || {
        (window.front() == Front::Loupe).then_some(())
    })
    .await;
    // The tab slides into its bar and a new pane is laid out.
    let opened = || glib::timeout_future(Duration::from_millis(600));
    opened().await;
    for (layout, split) in [
        ("one", None),
        ("beside", Some("win.split-right")),
        ("stacked", Some("win.split-down")),
    ] {
        if let Some(action) = split {
            let _ = WidgetExt::activate_action(&window.window, action, None);
            opened().await;
            let last = window.splits.borrow().last().cloned();
            let paned = last.and_then(|p| p.widget().parent().and_downcast::<gtk::Paned>());
            let Some(paned) = paned else {
                fail("chrome", "the loupe never split into a second pane");
            };
            let middle = paned.position();
            let (dragged, dragging) = drag(window, &paned, -60.0, None).await;
            double_click(window, &paned).await;
            let reset = paned.position();
            println!(
                "bench chrome divider={layout} dragged={} dragging={dragging} reset={}",
                dragged - middle,
                reset - middle
            );
            if dragged == middle || !dragging || (reset - middle).abs() > 1 {
                fail(
                    "chrome",
                    "a double-click on the divider between two panes never put it in the middle",
                );
            }
        }
        if let Some(dir) = shots {
            pictures(window, dir, &format!("tabs-{layout}")).await;
        }
    }
}

/// Write `<name>-light.png` and `<name>-dark.png` of the window into `dir`.
async fn pictures(window: &Window, dir: &Path, name: &str) {
    for (theme, scheme) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        crate::theme::apply(theme);
        glib::timeout_future(Duration::from_millis(300)).await;
        let path = dir.join(format!("{name}-{scheme}.png"));
        while !shot(&window.window, &path) {
            super::tree::next_frame(window).await;
        }
    }
}

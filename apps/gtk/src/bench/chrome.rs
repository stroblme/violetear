//! The chrome drill, `VIOLETEAR_BENCH_CHROME`: the sidebar's divider and those between split panes
//! dragged and double-clicked, the sidebar gone from a narrow window and back in a wide one, and
//! the tabs beside the sidebar's first row.

use super::loupe::xtest;
use super::sidebar::descendants;
use super::{fail, quit, ready, shot, soon, until};
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::{glib, graphene};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use violetear_core::config::Theme;

/// The sidebar's width as it opens, and the widths of a window it hides and shows at (DESIGN.md,
/// Sidebar).
const DEFAULT: i32 = 280;
const NARROW: i32 = 759;
const WIDE: i32 = 761;

type Win = glib::WeakRef<adw::ApplicationWindow>;

/// `VIOLETEAR_BENCH_CHROME`, on a library inside `/tmp`, with a folder for `shots` pictures of the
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

/// Drag the sidebar's divider, take the window past the width that hides the sidebar and back,
/// and double-click the divider, whose default width the sidebar then comes back at too.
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
    let kept = collapse(win, window, split).await;
    println!("bench chrome collapse {NARROW}=hidden {WIDE}=shown width={kept}");
    if kept != width {
        fail("chrome", "the sidebar never came back at its dragged width");
    }
    double_click(window, split).await;
    let why = "a double-click on the sidebar's divider never put its default width back";
    soon(win, 5, "chrome", why, || {
        (split.position() == DEFAULT).then_some(())
    })
    .await;
    let kept = collapse(win, window, split).await;
    println!("bench chrome reset width={DEFAULT} kept={kept}");
    if kept != DEFAULT {
        fail("chrome", "the sidebar never kept its default width");
    }
}

/// Take the window to [`NARROW`], which hides the sidebar, to [`WIDE`], which shows it, and back
/// to its width, and answer the sidebar's.
async fn collapse(win: &Win, window: &Window, split: &gtk::Paned) -> i32 {
    let full = window.window.width();
    // The X window holds the margin around the window's own too.
    let margin = (window.window.surface()).map_or(0, |s| s.width() - full);
    let shown = || split.start_child().is_some_and(|s| s.is_visible());
    for (width, up) in [(NARROW, false), (WIDE, true), (full, true)] {
        xtest(&format!(
            "move 500 20; resize {} 760; sleep 0.3",
            width + margin
        ))
        .await;
        let why = match up {
            true => "the sidebar never came back in a window above 760 sp",
            false => "the sidebar never hid in a window below 760 sp",
        };
        soon(win, 5, "chrome", why, || {
            (window.window.width() == width && shown() == up).then_some(())
        })
        .await;
    }
    glib::timeout_future(Duration::from_millis(300)).await;
    split.start_child().map_or(0, |s| s.width())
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
/// other, drag each divider and double-click it, and check with each layout that the tabs at the
/// top stand level with the sidebar's first row.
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
        // The bars at the top, as one below another pane has no row beside it.
        let tops = |root: &gtk::Widget, name| {
            let stand = named(window, root, name).into_iter();
            stand.map(|b| b.y()).reduce(f32::min)
        };
        let split = window.splits.borrow().clone();
        let tabs: Vec<f32> = (split.iter().take(2))
            .filter_map(|pane| tops(pane.bar.upcast_ref(), "tab"))
            .collect();
        let row = tops(window.folders.root.upcast_ref(), "row").unwrap_or_default();
        println!("bench chrome level layout={layout} tabs={tabs:?} row={row}");
        if tabs.len() != split.len().min(2) || tabs.iter().any(|y| *y != row) {
            fail("chrome", "the tabs stand off the sidebar's first row");
        }
    }
}

/// Where on `window` the widgets under `root` with the CSS name `name` stand, as libadwaita's
/// tabs and a list's rows are private widgets.
fn named(window: &Window, root: &gtk::Widget, name: &str) -> Vec<graphene::Rect> {
    (descendants(root).iter())
        .filter(|w| w.css_name() == name && w.is_drawable())
        .filter_map(|w| w.compute_bounds(&window.window))
        .collect()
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

//! The sidebar drill: the sidebar's minimum width over its panes, its width as it opens and
//! dragged to its narrowest, the labels either cuts, and pictures of the Info and Edit panes with
//! two looks on.

use super::dialogs::poll;
use super::{WALKED, fail, shot};
use crate::window::Window;
use adw::prelude::*;
use colibri_core::config::Theme;
use colibri_core::develop;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The photo the panes show, the generated one at a camera's size.
const LARGE: &str = "DSCF0401.JPG";
/// The sidebar's width as it opens and dragged to its narrowest (DESIGN.md, Sidebar).
const WIDTHS: (i32, i32) = (280, 200);

/// Each view looked at, as dark, at the narrowest and the pane in front.
const VIEWS: [(bool, bool, &str); 8] = [
    (false, false, "edit"),
    (false, false, "info"),
    (false, true, "edit"),
    (false, true, "info"),
    (true, false, "edit"),
    (true, false, "info"),
    (true, true, "edit"),
    (true, true, "info"),
];

/// `COLIBRI_BENCH_SIDEBAR`: lays Black & White by its toggle and Warm's values through their
/// sliders with every Edit section open, then prints `bench sidebar looks on=<names>`, `bench
/// sidebar min=<w> <pane>=<w> …`, `bench sidebar autos=<w>x<h>,<w>x<h> look-height=<h>` at the
/// narrowest, `bench sidebar narrowest cut=<labels>` and `bench sidebar width=<w> narrowest=<n>
/// cut=<labels>`. It exits 1 unless both looks show as on, the Auto buttons are of one size and
/// a look's height, the sidebar opens at 280 px and drags down to 200 px, and neither pane cuts a
/// label at 280 px. With a folder for `shots` it pictures each view there.
pub fn sidebar(window: &Rc<Window>, shots: PathBuf) {
    let shots = (shots != Path::new("1")).then_some(shots);
    let (mut step, mut wait, mut tries) = (0, 0, 0);
    let (mut width, mut narrowest) = (0, i32::MAX);
    let (mut cut, mut cut_narrow) = (BTreeSet::new(), BTreeSet::new());
    poll(window, move |window| {
        if wait > 0 {
            wait -= 1;
            return false;
        }
        // Long enough for a transition and a frame after it.
        wait = 20;
        let split = (window.panes.ancestor(gtk::Paned::static_type()))
            .and_downcast::<gtk::Paned>()
            .unwrap_or_else(|| fail("sidebar", "no sidebar"));
        let sidebar = split
            .start_child()
            .unwrap_or_else(|| fail("sidebar", "no sidebar"));
        match step {
            0 => {
                let grid = window
                    .grid()
                    .filter(|g| WALKED.get() && g.store.n_items() > 0);
                let Some(grid) = grid else {
                    wait = 0;
                    return false;
                };
                let at = grid.items().position(|item| item.rel().ends_with(LARGE));
                window.open_loupe(at.unwrap_or(0) as u32);
                window.edit.present();
            }
            1 => {
                if !window.loupe().is_some_and(|l| l.renders().1 > 0) {
                    wait = 0;
                    return false;
                }
                looks(window)[0].emit_clicked();
                window.edit.slide("temperature", 0.2);
                window.edit.slide("vibrance", 0.1);
                for fold in descendants(window.edit.root.upcast_ref()) {
                    if let Some(fold) = fold.downcast_ref::<gtk::Expander>() {
                        fold.set_expanded(true);
                    }
                }
            }
            2 => {
                let on: Vec<&str> = (looks(window).iter().zip(develop::looks()))
                    .filter(|(toggle, _)| toggle.is_active())
                    .map(|(_, look)| look.name)
                    .collect();
                println!("bench sidebar looks on={}", on.join(","));
                if on != ["Black & White", "Warm"] {
                    fail("sidebar", "the looks shown are not the two the photo holds");
                }
                let pages = window.panes.pages();
                let pages = (0..pages.n_items()).filter_map(|i| pages.item(i));
                let pages = pages.filter_map(|p| p.downcast::<adw::ViewStackPage>().ok());
                let mins: Vec<String> = (pages.map(|page| {
                    let min = page.child().measure(gtk::Orientation::Horizontal, -1).0;
                    format!("{}={min}", page.name().unwrap_or_default())
                }))
                .collect();
                let min = sidebar.measure(gtk::Orientation::Horizontal, -1).0;
                println!("bench sidebar min={min} {}", mins.join(" "));
                // As the window opened it, before any drag.
                width = sidebar.width();
                wait = 0;
            }
            n => {
                let Some(&(dark, narrow, pane)) = VIEWS.get((n - 3) / 2) else {
                    println!("bench sidebar narrowest cut={}", listed(&cut_narrow));
                    println!(
                        "bench sidebar width={width} narrowest={narrowest} cut={}",
                        listed(&cut)
                    );
                    if (width, narrowest) != WIDTHS || !cut.is_empty() {
                        fail(
                            "sidebar",
                            "the sidebar is not 280 px as it opens or 200 px at its narrowest, or it cuts a label at 280 px",
                        );
                    }
                    return true;
                };
                if n % 2 == 1 {
                    // Through the app's own theme, which follows the system's otherwise.
                    crate::theme::apply(match dark {
                        true => Theme::Dark,
                        false => Theme::Light,
                    });
                    window.panes.set_visible_child_name(pane);
                    // A drag past the narrowest stops at it.
                    split.set_position(if narrow { 1 } else { WIDTHS.0 });
                    tries = 0;
                } else {
                    // A busy machine's frames come late, so the paned gets five seconds to lay
                    // the sidebar out.
                    wait = 0;
                    let expected = if narrow { WIDTHS.1 } else { WIDTHS.0 };
                    if sidebar.width() != expected && tries < 250 {
                        tries += 1;
                        return false;
                    }
                    let shown = (window.panes.visible_child())
                        .unwrap_or_else(|| fail("sidebar", "no pane"));
                    let labels = descendants(&shown).into_iter();
                    let labels = labels.filter_map(|w| w.downcast::<gtk::Label>().ok());
                    let ellipsized = labels.filter(|l| l.is_mapped() && l.layout().is_ellipsized());
                    let into = if narrow { &mut cut_narrow } else { &mut cut };
                    into.extend(ellipsized.map(|l| format!("{pane}:{}", l.label())));
                    if narrow {
                        narrowest = narrowest.min(sidebar.width());
                    }
                    if narrow && !dark && pane == "edit" {
                        autos(window, &shown);
                    }
                    if let Some(dir) = &shots {
                        let scheme = if dark { "dark" } else { "light" };
                        let at = if narrow { "-narrowest" } else { "" };
                        let path = dir.join(format!("{pane}{at}-{scheme}.png"));
                        if !shot(&window.window, &path) {
                            return false;
                        }
                    }
                }
            }
        }
        step += 1;
        false
    });
}

/// Print the Auto buttons' sizes beside a look's height, as `bench sidebar autos=<w>x<h>,<w>x<h>
/// look-height=<h>`, and exit 1 unless they are of one size and as tall as the look.
fn autos(window: &Window, pane: &gtk::Widget) {
    let autos: Vec<(i32, i32)> = (descendants(pane).iter())
        .filter(|w| (w.tooltip_text()).is_some_and(|t| t.starts_with("Auto ")))
        .map(|w| (w.width(), w.height()))
        .collect();
    let look = looks(window)[0].height();
    let sizes: Vec<String> = autos.iter().map(|(w, h)| format!("{w}x{h}")).collect();
    println!("bench sidebar autos={} look-height={look}", sizes.join(","));
    if autos.len() != 2 || autos[0] != autos[1] || autos[0].1 != look {
        fail(
            "sidebar",
            "the Auto buttons differ in size or from a look's height",
        );
    }
}

/// `labels` comma-separated, or `none`.
fn listed(labels: &BTreeSet<String>) -> String {
    match labels.is_empty() {
        true => "none".to_string(),
        false => Vec::from_iter(labels.iter().cloned()).join(","),
    }
}

/// The looks' toggles in the Edit pane, in `develop::looks()`'s order.
fn looks(window: &Window) -> Vec<gtk::ToggleButton> {
    let toggles = descendants(window.edit.root.upcast_ref()).into_iter();
    let toggles: Vec<gtk::ToggleButton> = toggles.filter_map(|w| w.downcast().ok()).collect();
    let named = |name: &str| {
        let toggle = toggles
            .iter()
            .find(|t| t.tooltip_text().as_deref() == Some(name));
        toggle
            .cloned()
            .unwrap_or_else(|| fail("sidebar", "a look has no toggle"))
    };
    develop::looks()
        .iter()
        .map(|look| named(look.name))
        .collect()
}

/// `root` and every widget under it.
pub(super) fn descendants(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let (mut all, mut todo) = (Vec::new(), vec![root.clone()]);
    while let Some(widget) = todo.pop() {
        todo.extend(std::iter::successors(widget.first_child(), |c| {
            c.next_sibling()
        }));
        all.push(widget);
    }
    all
}

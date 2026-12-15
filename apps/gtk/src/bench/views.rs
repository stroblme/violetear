//! The compare and survey drills, `COLIBRI_BENCH_COMPARE` and `COLIBRI_BENCH_SURVEY`, which select
//! the grid's first images, open the view on them through its own code and step through it a
//! frame at a time, and `COLIBRI_BENCH_MENU`, which opens the photo menu in them by real input.

use super::dialogs::{heard_of, only_in_tmp};
use super::loupe::{until, xtest};
use super::{WALKED, after_paint};
use crate::item::Item;
use crate::window::Window;
use adw::prelude::*;
use colibri_core::sidecar;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Whether the walk has landed with at least `n` photos in the grid, and the library's root then,
/// which must be inside `/tmp` as `drill` writes.
fn ready(window: &Window, n: u32, drill: &str) -> Option<std::path::PathBuf> {
    let grid = window.grid()?;
    if !WALKED.get() || grid.store.n_items() < n {
        return None;
    }
    let root = super::root_of(window)?;
    only_in_tmp(drill, &root);
    Some(root)
}

/// Compare the first two images, zoom the select to 100 % and pan it, check the candidate
/// followed, then rate the candidate and print what its sidecar holds.
pub fn compare(window: &Rc<Window>) {
    let step = Cell::new(0);
    after_paint(window, move |window| {
        let Some(root) = ready(window, 2, "compare") else {
            return false;
        };
        let Some(compare) = window.compare.borrow().clone() else {
            return false;
        };
        let none = gdk::ModifierType::empty();
        match step.get() {
            0 => {
                if let Some(grid) = window.grid() {
                    grid.select_images(2);
                }
                crate::compare::open(window);
            }
            // Both photos up: the select takes the keyboard's culling and zooms to 100 %.
            1 => {
                if compare.sides().iter().any(|(zoom, _)| zoom.is_none()) {
                    window.window.queue_draw();
                    return false;
                }
                compare.press(gdk::Key::Tab, none);
                compare.press(gdk::Key::_1, gdk::ModifierType::CONTROL_MASK);
            }
            // Laid out at 100 %: a drag as far as the select goes.
            2 => compare.pan_select(1000.0, 1000.0),
            3 => {
                let sides = compare.sides();
                let said = sides.map(|(zoom, (x, y))| {
                    format!("scale={:.2} centre={x:.2},{y:.2}", zoom.unwrap_or(0.0))
                });
                println!("bench compare select {} candidate {}", said[0], said[1]);
                let [(zs, cs), (zc, cc)] = sides;
                let near = |a: f64, b: f64| (a - b).abs() < 0.01;
                let followed = zs
                    .zip(zc)
                    .is_some_and(|(a, b)| near(a, 1.0) && near(b, 1.0))
                    && near(cs.0, cc.0)
                    && near(cs.1, cc.1)
                    && !near(cs.0, 0.5);
                if !followed {
                    eprintln!("bench compare: the candidate did not follow the select");
                    std::process::exit(1);
                }
                // Stars the candidate does not hold yet, as a write of what it holds is none.
                compare.press(gdk::Key::Tab, none);
                let Some(candidate) = compare.active_item() else {
                    std::process::exit(1);
                };
                let stars = match candidate.meta().rating {
                    Some(2) => 3,
                    _ => 2,
                };
                compare.press(
                    if stars == 2 {
                        gdk::Key::_2
                    } else {
                        gdk::Key::_3
                    },
                    none,
                );
                let (writes, app, rel) = (
                    window.writes.clone(),
                    window.window.application(),
                    candidate.rel(),
                );
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    let rating = sidecar::read(&root.join(&rel)).unwrap_or_default().rating;
                    println!("bench compare rated {rel} rating={}", rating.unwrap_or(0));
                    if rating != Some(stars) {
                        eprintln!("bench compare: the sidecar holds no {stars} stars");
                        std::process::exit(1);
                    }
                    if let Some(app) = app {
                        app.quit();
                    }
                });
            }
            // Waiting for the sidecar's write.
            _ => return false,
        }
        step.set(step.get() + 1);
        window.window.queue_draw();
        false
    });
}

/// Survey the first six images, print the layout and the time to the first frame with every
/// photo painted, then drop the active one and print how many are left.
pub fn survey(window: &Rc<Window>) {
    let opened: Cell<Option<Instant>> = Cell::new(None);
    let dropped = Cell::new(false);
    after_paint(window, move |window| {
        if ready(window, 6, "survey").is_none() {
            return false;
        }
        let (Some(survey), Some(grid)) = (window.survey.borrow().clone(), window.grid()) else {
            return false;
        };
        let Some(at) = opened.get() else {
            grid.select_images(6);
            opened.set(Some(Instant::now()));
            crate::survey::open(window);
            return false;
        };
        let ((rows, columns, w, h), painted, tiles) = survey.laid();
        if dropped.get() {
            let selected = grid.selected().len();
            println!("bench survey dropped count={tiles} selected={selected}");
            if tiles != 5 || selected != 5 {
                eprintln!("bench survey: the dropped photo stayed");
                std::process::exit(1);
            }
            return true;
        }
        if painted < tiles {
            window.window.queue_draw();
            return false;
        }
        println!(
            "bench survey layout {rows}x{columns} tile={w}x{h} painted {:.1}",
            at.elapsed().as_secs_f64() * 1000.0
        );
        survey.press(gdk::Key::slash);
        dropped.set(true);
        window.window.queue_draw();
        false
    });
}

/// Exit 1 saying `why`.
fn fail(why: &str) -> ! {
    eprintln!("bench menu: {why}");
    std::process::exit(1);
}

/// Wait until `ready` answers, failing after ten seconds.
async fn soon<T>(
    window: &glib::WeakRef<adw::ApplicationWindow>,
    ready: impl Fn() -> Option<T>,
) -> T {
    let start = Instant::now();
    until(window, || {
        if start.elapsed() > Duration::from_secs(10) {
            fail("what it waited for never came");
        }
        ready()
    })
    .await
}

/// How many menus are open in `window`, each a popover menu shown under it.
fn menus(window: &Window) -> usize {
    let mut todo: Vec<gtk::Widget> = vec![window.window.clone().upcast()];
    let mut open = 0;
    while let Some(widget) = todo.pop() {
        open += usize::from(widget.is::<gtk::PopoverMenu>() && widget.is_visible());
        todo.extend(std::iter::successors(widget.first_child(), |c| {
            c.next_sibling()
        }));
    }
    open
}

/// Fail unless one menu is open, on `item` as the current photo.
fn one_menu_on(window: &Window, item: &Item, view: &str) {
    let open = menus(window);
    let current: Vec<String> = window.current().iter().map(Item::rel).collect();
    println!(
        "bench menu {view} menus={open} current={}",
        current.join(",")
    );
    if open != 1 || current != [item.rel()] {
        fail(&format!("{view} opened no menu on {}", item.rel()));
    }
}

/// `COLIBRI_BENCH_MENU`: the photo menu by real input through `build-aux/xtest.py`, as Menu in
/// the grid, a right click on compare's select, which makes it the active side and whose Open
/// shows it in the loupe with compare left open, Shift+F10 in survey, Menu in the duplicates of a
/// photo copied for them and Menu on a map marker, each pressed a second time with the menu open
/// to see it opens no second one.
pub fn menu(window: &Rc<Window>) {
    /// The photo the drill copies, and its copy.
    const SOURCE: &str = "2025/2025-08 Alps/IMG_0105.JPG";
    const COPY: &str = "2025/2025-08 Alps/IMG_0105-copy.JPG";
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let (window, root) = until(&win, || {
            let window = weak.upgrade()?;
            let root = ready(&window, 3, "menu")?;
            Some((window, root))
        })
        .await;
        let (Some(grid), Some(compare), Some(survey), Some(loupe)) = (
            window.grid(),
            window.compare.borrow().clone(),
            window.survey.borrow().clone(),
            window.loupe(),
        ) else {
            fail("no grid, compare, survey or loupe");
        };
        // The grid's photo, by Menu with the photos holding the keyboard.
        grid.select_images(1);
        grid.view.grab_focus();
        xtest("move 700 120; focus; key Menu; sleep 0.4; key Menu; sleep 0.3").await;
        let Some(first) = grid.selected().first().cloned() else {
            fail("the grid selected no photo");
        };
        one_menu_on(&window, &first, "grid");
        xtest("key Escape; sleep 0.3").await;
        // Compare's select, the side not active, by a right click.
        grid.select_images(2);
        crate::compare::open(&window);
        soon(&win, || {
            compare
                .sides()
                .iter()
                .all(|(z, _)| z.is_some())
                .then_some(())
        })
        .await;
        let (side, select) = compare.select_side();
        let Some(select) = select else {
            fail("compare shows no select");
        };
        let Some(bounds) = side.compute_bounds(&window.window) else {
            fail("the select's side is not laid out");
        };
        let (sx, sy) = window.window.surface_transform();
        let (x, y) = (
            f64::from(bounds.x() + bounds.width() / 2.0) + sx,
            f64::from(bounds.y() + bounds.height() / 2.0) + sy,
        );
        xtest(&format!(
            "move {x:.0} {y:.0}; down 3; up 3; sleep 0.4; key Menu; sleep 0.3"
        ))
        .await;
        one_menu_on(&window, &select, "compare");
        // Its Open, the menu's first item, which has the keyboard as it opens.
        xtest("key Return; sleep 0.4").await;
        soon(&win, || {
            let shown = loupe.item().is_some_and(|i| i == select);
            (shown && window.front() == crate::views::Front::Loupe).then_some(())
        })
        .await;
        let kept = compare.page.parent().is_some();
        println!("bench menu opened {} compare-kept={kept}", select.rel());
        if !kept {
            fail("Open closed compare");
        }
        // Survey's active photo, by Shift+F10 with survey holding the keyboard.
        grid.select_images(3);
        crate::survey::open(&window);
        soon(&win, || {
            let front = window.front() == crate::views::Front::Survey;
            (front && survey.page.has_focus()).then_some(())
        })
        .await;
        xtest("key shift+F10; sleep 0.4; key shift+F10; sleep 0.3").await;
        let Some(active) = survey.active_item() else {
            fail("survey has no active photo");
        };
        one_menu_on(&window, &active, "survey");
        xtest("key Escape; sleep 0.3").await;
        // The duplicates' active photo, by Menu with their tab holding the keyboard.
        if let Err(e) = std::fs::copy(root.join(SOURCE), root.join(COPY)) {
            fail(&format!("cannot copy {SOURCE}: {e}"));
        }
        soon(&win, || heard_of(COPY).then_some(())).await;
        let Some(groups) = window.groups.borrow().clone() else {
            fail("no duplicates tab");
        };
        window.find_groups(crate::groups::Find::Duplicates);
        soon(&win, || {
            let listed = groups.listed().is_some_and(|g| !g.is_empty());
            (listed && groups.page.has_focus()).then_some(())
        })
        .await;
        xtest("key Menu; sleep 0.4; key Menu; sleep 0.3").await;
        let Some(active) = groups.active_item() else {
            fail("the duplicates have no active photo");
        };
        one_menu_on(&window, &active, "duplicates");
        xtest("key Escape; sleep 0.3").await;
        // A marker of the map, with none of the grid's photos selected, by Menu on the marker.
        let Some(map) = crate::map::open_with(&window) else {
            fail("no map");
        };
        let marker = soon(&win, || {
            // Once the map has taken the keyboard, which it does on idle as it opens and a main
            // loop busy drawing the world's tiles can put off past its markers' coming.
            let focus = gtk::prelude::GtkWindowExt::focus(&window.window)?;
            focus.is_ancestor(&map.page).then_some(())?;
            let mut todo: Vec<gtk::Widget> = vec![map.page.clone().upcast()];
            while let Some(widget) = todo.pop() {
                if widget.is::<shumate::Marker>() && widget.is_mapped() {
                    return Some(widget);
                }
                todo.extend(std::iter::successors(widget.first_child(), |c| {
                    c.next_sibling()
                }));
            }
            None
        })
        .await;
        grid.select_items(&[]);
        marker.grab_focus();
        xtest("key Menu; sleep 0.4; key Menu; sleep 0.3").await;
        let (open, current) = (menus(&window), window.current().len());
        println!("bench menu map menus={open} current={current}");
        if open != 1 || current == 0 {
            fail("Menu on a marker opened no menu on its photos");
        }
        xtest("key Escape; sleep 0.3").await;
        println!("bench menu done");
        if let Some(app) = window.window.application() {
            app.quit();
        }
    });
}

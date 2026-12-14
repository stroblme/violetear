//! The compare and survey drills, `COLIBRI_BENCH_COMPARE` and `COLIBRI_BENCH_SURVEY`, which select
//! the grid's first images, open the view on them through its own code and step through it a
//! frame at a time.

use super::dialogs::only_in_tmp;
use super::{WALKED, after_paint};
use crate::window::Window;
use adw::prelude::*;
use colibri_core::sidecar;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

/// Whether the walk has landed with at least `n` photos in the grid, and the library's root then,
/// which must be inside `/tmp` as `drill` writes.
fn ready(window: &Window, n: u32, drill: &str) -> Option<std::path::PathBuf> {
    let grid = window.grid()?;
    if !WALKED.get() || grid.store.n_items() < n {
        return None;
    }
    let root = window.library()?.root().to_path_buf();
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

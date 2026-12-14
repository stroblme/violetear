//! The drills of the views over the whole library, `COLIBRI_BENCH_STACKS`, `COLIBRI_BENCH_SIMILAR`
//! and `COLIBRI_BENCH_QUALITY`, which drive the grid's stacks, the similar photos tab and the
//! quality tab through their own code. The last two add photos to the library first, made from
//! its own with the `image` crate, and wait for the analysis pass to measure them.

use super::WALKED;
use super::dialogs::{heard_of, only_in_tmp, poll};
use crate::groups::Find;
use crate::window::Window;
use adw::prelude::*;
use colibri_core::quality::Reason;
use colibri_core::{Flag, sidecar};
use gtk::{gdk, glib};
use std::rc::Rc;

/// The photo the drills make their copies of, a sharp one of the generated library that its EXIF
/// does not turn, as the copies the `image` crate writes keep no orientation.
const SOURCE: &str = "2025/2025-08 Alps/IMG_0105.JPG";

/// The library's root once its walk has landed with photos in the grid, which must be inside
/// `/tmp`, as `drill` writes or rejects.
fn ready(window: &Window, drill: &str) -> Option<std::path::PathBuf> {
    let grid = window.grid()?;
    if !WALKED.get() || grid.store.n_items() == 0 {
        return None;
    }
    let root = window.library()?.root().to_path_buf();
    only_in_tmp(drill, &root);
    Some(root)
}

/// Exit 1 saying `why`.
fn fail(drill: &str, why: &str) -> ! {
    eprintln!("bench {drill}: {why}");
    std::process::exit(1);
}

/// Count the grid's cells with stacks, with the first stack opened and with every photo on its
/// own, and print them.
pub fn stacks(window: &Rc<Window>) {
    let (mut step, mut counts) = (0, Vec::new());
    poll(window, move |window| {
        let (Some(_), Some(grid)) = (ready(window, "stacks"), window.grid()) else {
            return false;
        };
        if step == 0 {
            // Asked once the walk is in, so the answer counted holds every photo.
            grid.refresh();
            step = 1;
            return false;
        }
        if !grid.settled() {
            return false;
        }
        counts.push(grid.store.n_items());
        match step {
            1 => {
                let top = grid.items().find(|i| i.stack() > 1);
                let Some(top) = top else {
                    fail("stacks", "the generated library shows no stack");
                };
                grid.toggle_stacks(&[top]);
            }
            2 => {
                grid.stack_key(gdk::Key::s, gdk::ModifierType::empty());
            }
            _ => {
                let [stacked, opened, flat] = counts[..] else {
                    return false;
                };
                println!("bench stacks stacked={stacked} opened={opened} flat={flat}");
                if !(stacked < opened && opened <= flat) {
                    fail("stacks", "the stacks did not open or fold their photos");
                }
                return true;
            }
        }
        step += 1;
        false
    });
}

/// Add an exact copy of a photo and a smaller copy of another, wait for the analysis pass, and
/// print the similar photos and the duplicates the tab lists.
pub fn similar(window: &Rc<Window>) {
    const COPY: &str = "2025/2025-08 Alps/IMG_0105-copy.JPG";
    const SMALL: &str = "2025/2025-08 Alps/IMG_0105-small.jpg";
    let mut step = 0;
    poll(window, move |window| {
        let Some(root) = ready(window, "similar") else {
            return false;
        };
        match step {
            0 => {
                let made = std::fs::copy(root.join(SOURCE), root.join(COPY))
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        let photo = image::open(root.join(SOURCE)).map_err(|e| e.to_string())?;
                        (photo.thumbnail(300, 300).save(root.join(SMALL)))
                            .map_err(|e| e.to_string())
                    });
                if let Err(e) = made {
                    fail("similar", &format!("cannot copy {SOURCE}: {e}"));
                }
            }
            1 if measured(window, &[COPY, SMALL]) => window.find_groups(Find::Similar),
            2 => {
                let Some(groups) = listed(window) else {
                    return false;
                };
                println!("bench similar groups={}", groups.len());
                for group in &groups {
                    println!("bench similar group {}", group.join(","));
                }
                let together = groups.iter().any(|g| {
                    [SOURCE, COPY, SMALL]
                        .iter()
                        .all(|rel| g.iter().any(|r| r == rel))
                });
                if !together {
                    fail("similar", "the copies are not grouped with their photo");
                }
                window.find_groups(Find::Duplicates);
            }
            3 => {
                let Some(groups) = listed(window) else {
                    return false;
                };
                println!("bench similar duplicates={}", groups.len());
                for group in &groups {
                    println!("bench similar duplicate {}", group.join(","));
                }
                if groups != [[COPY, SOURCE]] && groups != [[SOURCE, COPY]] {
                    fail("similar", "the exact copy is not the one duplicate");
                }
                return true;
            }
            _ => return false,
        }
        step += 1;
        false
    });
}

/// Add a blurred copy of a photo, wait for the analysis pass, print the suspects the quality tab
/// lists, then reject them all and print what the blurred photo's sidecar holds.
pub fn quality(window: &Rc<Window>) {
    const BLURRED: &str = "2025/2025-08 Alps/IMG_0105-blurred.jpg";
    let mut step = 0;
    poll(window, move |window| {
        let Some(root) = ready(window, "quality") else {
            return false;
        };
        let quality = window.quality.borrow().clone();
        match step {
            0 => {
                let made = (image::open(root.join(SOURCE)))
                    .and_then(|photo| photo.blur(3.0).save(root.join(BLURRED)));
                if let Err(e) = made {
                    fail("quality", &format!("cannot blur {SOURCE}: {e}"));
                }
            }
            1 if measured(window, &[BLURRED]) => window.find_suspects(),
            2 => {
                let Some(suspects) = quality.and_then(|q| q.listed()) else {
                    return false;
                };
                let said: Vec<String> = (suspects.iter())
                    .map(|(rel, why)| format!("{rel}:{why:?}"))
                    .collect();
                println!(
                    "bench quality suspects={} {}",
                    suspects.len(),
                    said.join(" ")
                );
                let found = (suspects.iter())
                    .any(|(rel, why)| rel == BLURRED && why.contains(&Reason::Blurred));
                if !found {
                    fail("quality", "the blurred photo is no suspect");
                }
                let Some(quality) = window.quality.borrow().clone() else {
                    return false;
                };
                quality.reject_all();
                let (writes, app) = (window.writes.clone(), window.window.application());
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    let flag = sidecar::read(&root.join(BLURRED)).unwrap_or_default().flag;
                    println!("bench quality rejected {BLURRED} flag={flag:?}");
                    if flag != Flag::Reject {
                        fail("quality", "the rejection never reached the sidecar");
                    }
                    if let Some(app) = app {
                        app.quit();
                    }
                });
            }
            _ => return false,
        }
        step += 1;
        false
    });
}

/// Whether the library has heard of every photo `rels` names and the analysis pass has measured
/// every photo it holds.
fn measured(window: &Window, rels: &[&str]) -> bool {
    rels.iter().all(|rel| heard_of(rel))
        && (window.library()).is_some_and(|l| l.unanalysed().is_ok_and(|left| left == 0))
}

/// The groups the duplicates or similar photos tab lists once its find has landed.
fn listed(window: &Window) -> Option<Vec<Vec<String>>> {
    window.groups.borrow().as_ref()?.listed()
}

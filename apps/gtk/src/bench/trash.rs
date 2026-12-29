//! The delete drill, `VIOLETEAR_BENCH_DELETE`, which deletes a closed stack in the grid and then a
//! photo in the loupe by Delete through `build-aux/xtest.py`, answering each question as a click
//! would, since an `AdwAlertDialog` takes none under Xvfb.

use super::loupe::{caught_up, xtest};
use super::tree::next_frame;
use super::{fail, quit, ready, soon, until};
use crate::item::Item;
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use violetear_core::sidecar;

/// The RAW+JPEG pair deleted as a closed stack, its RAW given a Lightroom sidecar first.
const TOP: &str = "2025/2025-08 Alps/IMG_0102.JPG";
const LIGHTROOM: &str = "2025/2025-08 Alps/IMG_0102.xmp";
/// The photo deleted in the loupe, which has a sidecar.
const SHOWN: &str = "2026/2026-05 Coast/DSCF0405.JPG";
/// A folder the grid turns to, without the photos compare and survey show.
const OTHER: &str = "2026/2026-05 Coast";

const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about=""/></rdf:RDF></x:xmpmeta>"#;

/// `VIOLETEAR_BENCH_DELETE`: selects the closed stack of [`TOP`] alone, presses Delete, answers
/// Move to Trash and, where GIO refuses the scratch directory's trash, Delete Permanently, each
/// question printed as `bench delete asked "<heading>" "<body>"`. It prints `bench delete stack
/// photos=<n> files=<m> next=<rel> via=<trash|delete>` once the stack's photos and sidecars are
/// gone from the library and the grid selects the photo after it, then does the same to
/// [`SHOWN`] in the loupe, edited first, so its question has to name the edits not saved, `bench
/// delete loupe shown=<rel> unsaved=0` once the loupe shows the next photo and no edits are left,
/// to the photo then shown, split into a second loupe, `bench delete split left=<rel>
/// right=<rel>` once both show the photo after it, and to compare's candidate, `bench delete
/// compare candidate=<rel>` once the photo after it is the candidate. Last it deletes a loupe's
/// photo that compare and survey show behind it, brought back as the grid turned to another folder,
/// and prints `bench delete behind candidate=<rel> survey=3` once both let go of it.
/// A `shot` that is no `1` gets pictures of the two questions as `<shot>` and
/// `<shot>.permanent.png`, and of the loupe's as `<shot>.edits.png`. It deletes, so it refuses a
/// library outside `/tmp` and a trash outside the launch's scratch data directory.
pub fn delete(window: &Rc<Window>, shot: Option<PathBuf>) {
    let data = glib::user_data_dir();
    if !data.starts_with("/tmp") {
        fail(
            "delete",
            &format!("the trash would be under {}", data.display()),
        );
    }
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let (window, root) = until(&win, || {
            let window = weak.upgrade()?;
            let root = ready(&window, 3, "delete")?;
            Some((window, root))
        })
        .await;
        let Some(grid) = window.grid() else {
            fail("delete", "no grid");
        };
        if let Err(e) = std::fs::write(root.join(LIGHTROOM), XMP) {
            fail("delete", &format!("cannot write {LIGHTROOM}: {e}"));
        }
        let why = "the grid shows no closed stack of IMG_0102";
        let stack = soon(&win, 10, "delete", why, || {
            grid.closed().into_iter().find(|s| s.top().rel == TOP)
        })
        .await;
        let mut files = vec![root.join(LIGHTROOM)];
        for photo in &stack.photos {
            let path = root.join(&photo.rel);
            files.extend(Some(sidecar::path_for(&path)).filter(|s| s.is_file()));
            files.push(path);
        }
        let (top, next) = neighbour(&window, TOP);
        grid.select_items(std::slice::from_ref(&top));
        grid.view.grab_focus();
        xtest("move 700 300; focus; key Delete").await;
        let via = answer(&window, &files, shot.as_deref()).await;
        let why = "the grid never let go of the stack or selected the photo after it";
        soon(&win, 10, "delete", why, || {
            let listed = grid.items().any(|i| i.rel() == TOP);
            (!listed && grid.settled() && grid.selected() == [next.clone()]).then_some(())
        })
        .await;
        println!(
            "bench delete stack photos={} files={} next={} via={via}",
            stack.photos.len(),
            files.len(),
            next.rel()
        );
        // The loupe's photo, after which it shows the next one.
        let (shown, next) = neighbour(&window, SHOWN);
        let Some(at) = grid.store.find(&shown) else {
            fail("delete", &format!("the grid does not list {SHOWN}"));
        };
        window.open_loupe(at);
        let loupe = soon(
            &win,
            10,
            "delete",
            "the loupe never showed the photo",
            || {
                let loupe = window.loupe().filter(|_| window.front() == Front::Loupe)?;
                let page = loupe.page.has_focus() && loupe.item().as_ref() == Some(&shown);
                page.then_some(loupe)
            },
        )
        .await;
        // Edited and not saved, which the question names and which goes with the photo.
        let why = "the Edit pane never took the loupe's photo";
        soon(&win, 10, "delete", why, || {
            (window.edit.item().as_ref() == Some(&shown)).then_some(())
        })
        .await;
        window.edit.change("exposure", |p| p.exposure = 0.5);
        let path = root.join(SHOWN);
        let files = vec![sidecar::path_for(&path), path];
        xtest("key Delete").await;
        let why = "the question never named the edits not saved";
        soon(&win, 10, "delete", why, || {
            let asked = (window.window.visible_dialog()).and_downcast::<adw::AlertDialog>();
            asked.filter(|d| d.body().contains("unsaved edits"))
        })
        .await;
        let edits = shot.as_ref().map(|s| s.with_extension("edits.png"));
        answer(&window, &files, edits.as_deref()).await;
        let why = "the loupe never showed the photo after the one deleted";
        soon(&win, 10, "delete", why, || {
            (loupe.item().as_ref() == Some(&next)).then_some(())
        })
        .await;
        println!(
            "bench delete loupe shown={} unsaved={}",
            next.rel(),
            window.edit.unsaved_count()
        );
        if window.edit.unsaved_count() != 0 {
            fail("delete", "the photo deleted kept its edits");
        }
        // The photo shown in two loupes, which both step on from it.
        let (shown, next) = neighbour(&window, &next.rel());
        let _ = WidgetExt::activate_action(&window.window, "win.split-right", None);
        let why = "the loupe never split into a second one with the keyboard";
        let second = soon(&win, 10, "delete", why, || {
            let second = window.loupes.borrow().get(1).cloned()?;
            (second.page.has_focus() && second.item().as_ref() == Some(&shown)).then_some(second)
        })
        .await;
        let path = root.join(shown.rel());
        let mut files = vec![path.clone()];
        files.extend(Some(sidecar::path_for(&path)).filter(|s| s.is_file()));
        xtest("key Delete").await;
        answer(&window, &files, None).await;
        let why = "a loupe beside the one in front never stepped on from the photo deleted";
        soon(&win, 10, "delete", why, || {
            let stepped = |l: &Rc<crate::loupe::Loupe>| l.item().as_ref() == Some(&next);
            (stepped(&loupe) && stepped(&second)).then_some(())
        })
        .await;
        println!("bench delete split left={0} right={0}", next.rel());
        window.close_tab(&second.page);
        // Compare's candidate, after which the next photo of the pool is the candidate.
        grid.select_images(3);
        window.grid_with(None);
        let pool = grid.selected();
        crate::compare::open(&window);
        let why = "compare never took the keyboard";
        let compare = soon(&win, 10, "delete", why, || {
            let compare = window.compare.borrow().clone()?;
            (window.front() == Front::Compare && compare.page.has_focus()).then_some(compare)
        })
        .await;
        let ([select, candidate, next], Some(active)) = (&pool[..], compare.active_item()) else {
            fail("delete", "compare has no candidate of three photos");
        };
        if active != *candidate {
            fail("delete", "compare's candidate is not the second photo");
        }
        let path = root.join(candidate.rel());
        let mut files = vec![path.clone()];
        files.extend(Some(sidecar::path_for(&path)).filter(|s| s.is_file()));
        xtest("key Delete").await;
        answer(&window, &files, None).await;
        let why = "compare never stepped its candidate on from the photo deleted";
        soon(&win, 10, "delete", why, || {
            let kept = compare.select_side().1.as_ref() == Some(select);
            (kept && compare.active_item().as_ref() == Some(next)).then_some(())
        })
        .await;
        println!("bench delete compare candidate={}", next.rel());
        let why = "the grid never let go of the candidate deleted";
        soon(&win, 10, "delete", why, || {
            grid.store.find(candidate).is_none().then_some(())
        })
        .await;
        // A loupe's photo that compare and survey show behind it and no cell of the grid does.
        window.grid_with(None);
        grid.select_images(4);
        let pool = grid.selected();
        crate::survey::open(&window);
        window.grid_with(None);
        crate::compare::open(&window);
        let [select, shown, next, last] = &pool[..] else {
            fail("delete", "the grid has no four photos to select");
        };
        // The grid turns to another folder, its answer held back until the loupe's turn on idle to
        // take the keyboard has passed, and the loupe comes back as the answer has just taken the
        // cell with the keyboard away and then a frame later, once another cell has it. Each time
        // it is a new loupe, as libadwaita gives a tab brought back what had the keyboard in it.
        for frame in [false, true] {
            window.show_folder("");
            if let Some(loupe) = window.loupe() {
                window.close_tab(&loupe.page);
            }
            let why = "the grid never listed the loupe's photo";
            let at = soon(&win, 10, "delete", why, || {
                grid.store.find(shown).filter(|_| grid.settled())
            })
            .await;
            window.open_loupe(at);
            let Some(loupe) = window.loupe() else {
                fail("delete", "the photo opened no loupe");
            };
            grid.held.set(true);
            window.show_folder(OTHER);
            caught_up().await;
            let answer = glib::future_with_timeout(Duration::from_secs(10), grid.next_answer());
            grid.held.set(false);
            if answer.await.is_err() || grid.store.find(shown).is_some() {
                fail("delete", "the grid never turned to another folder");
            }
            if frame {
                next_frame(&window).await;
            }
            window.bring_child(&loupe.page);
            let why = "the loupe never took the keyboard again";
            soon(&win, 10, "delete", why, || {
                (loupe.page.has_focus() && loupe.item().as_ref() == Some(shown)).then_some(())
            })
            .await;
        }
        let path = root.join(shown.rel());
        let mut files = vec![path.clone()];
        files.extend(Some(sidecar::path_for(&path)).filter(|s| s.is_file()));
        xtest("key Delete").await;
        answer(&window, &files, None).await;
        let why = "compare or survey behind the loupe kept the photo deleted";
        soon(&win, 10, "delete", why, || {
            let survey = window.survey.borrow().clone()?;
            let dropped = survey.state().0 == [select.clone(), next.clone(), last.clone()];
            (dropped && compare.shown() == [select.clone(), next.clone()]).then_some(())
        })
        .await;
        if window.front() != Front::Loupe {
            fail("delete", "compare or survey took the front from the loupe");
        }
        println!("bench delete behind candidate={} survey=3", next.rel());
        quit(&win);
    });
}

/// The grid's item of `rel` and the one after it.
fn neighbour(window: &Window, rel: &str) -> (Item, Item) {
    let items: Vec<Item> = window
        .grid()
        .into_iter()
        .flat_map(|g| g.items().collect::<Vec<_>>())
        .collect();
    let at = items.iter().position(|i| i.rel() == rel);
    match at.and_then(|at| Some((items[at].clone(), items.get(at + 1)?.clone()))) {
        Some(pair) => pair,
        None => fail("delete", &format!("the grid lists no photo after {rel}")),
    }
}

/// Answer Move to Trash, and Delete Permanently where it follows, as a click would, until every
/// one of `files` is gone, and say which of them took the files. With `shot`, a picture of each
/// question before it is answered.
pub(super) async fn answer(
    window: &Window,
    files: &[PathBuf],
    shot: Option<&Path>,
) -> &'static str {
    let win = window.window.downgrade();
    let mut via = "trash";
    for (response, picture) in [
        ("trash", shot.map(Path::to_path_buf)),
        ("delete", shot.map(|s| s.with_extension("permanent.png"))),
    ] {
        let why = "the question never came or the files never went";
        let dialog = soon(&win, 10, "delete", why, || {
            let gone = files.iter().all(|f| !f.exists());
            let asked = (window.window.visible_dialog()).and_downcast::<adw::AlertDialog>();
            match asked.filter(|d| d.has_response(response)) {
                Some(dialog) => Some(Some(dialog)),
                None => gone.then_some(None),
            }
        })
        .await;
        let Some(dialog) = dialog else {
            break;
        };
        println!(
            "bench delete asked \"{}\" \"{}\"",
            dialog.heading().unwrap_or_default(),
            dialog.body()
        );
        if let Some(picture) = picture {
            glib::timeout_future(Duration::from_millis(500)).await;
            next_frame(window).await;
            super::shot(&window.window, &picture);
        }
        via = response;
        dialog.emit_by_name::<()>("response", &[&response]);
        dialog.close();
    }
    let why = "the files never went";
    soon(&win, 10, "delete", why, || {
        files.iter().all(|f| !f.exists()).then_some(())
    })
    .await;
    via
}

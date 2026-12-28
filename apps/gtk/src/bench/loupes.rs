//! The loupes drill, `VIOLETEAR_BENCH_LOUPES`, which keeps two loupes open, one behind the grid's
//! tab and one in a pane beside it, and has violetear rename the photos they show and another tool
//! save over them and remove them.

use super::dialogs::heard_gone;
use super::{fail, quit, ready, soon, until};
use crate::item::Item;
use crate::loupe::{Loupe, RELOADS};
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The folder whose photos the loupes show, all of them JPEGs, and another the grid turns to.
pub(super) const FOLDER: &str = "2025/2025-03 Lisbon";
pub(super) const OTHER: &str = "2026/2026-05 Coast";
/// A folder the drill makes, of one photo.
const LONE: &str = "Lone";
/// Longer than a loupe waits before it leaves a photo that went, with a slow machine's margin.
pub(super) const PAST: Duration = Duration::from_millis(2500);

type Win = glib::WeakRef<adw::ApplicationWindow>;

/// `VIOLETEAR_BENCH_LOUPES`, with a library inside `/tmp`: opens two loupes, brings the grid to the
/// front of the first one's pane and prints `bench loupes edited both=true histogram-kept=true`
/// once an edit has reached both on one photo and the Edit pane kept its histogram as the one
/// behind rendered another, `bench loupes renamed behind=<name>` once that loupe
/// and its tab follow a rename with the decode kept, `bench loupes saved kept=true` where it
/// stays on a photo another tool saved by a rename over it, which reloads, and on one gone for a
/// moment, `bench loupes removed behind=<name> beside=<name>` once both step on past three photos
/// removed at once, and `bench loupes end beside=<name>` once one steps back from the last photo,
/// on which it stayed as another tool made it a link the library hides, until that link went.
/// A photo removed with edits not saved prints `bench loupes unsaved kept=true then=<name>` once
/// both stayed until its edits were undone. With the grid on another folder a photo saved over
/// and renamed prints `bench loupes unlisted reloads=2 renamed=<name> one-item=true`. With the grid
/// on a folder of one photo both step to it, one by an arrow and one as its photo is removed,
/// `bench loupes elsewhere behind=<name> beside=<name>`, and once it is removed too the grid is in
/// front, `bench loupes lone front=grid`. Opened again, the library lets its first loupes go and
/// prints `bench loupes reopened followers=4`. It exits 1 otherwise.
pub fn loupes(window: &Rc<Window>) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let (window, root) = until(&win, || {
            let window = weak.upgrade()?;
            let root = ready(&window, 3, "loupes")?;
            Some((window, root))
        })
        .await;
        // Each photo in a cell of its own, so the grid lists them one after the other.
        window.stacks.set_active(false);
        let order = listed(&win, &window, FOLDER, 14).await;
        window.open_loupe(1);
        let _ = WidgetExt::activate_action(&window.window, "win.split-right", None);
        // With the keyboard, which comes on idle and makes its loupe the one the Edit pane edits.
        let why = "the loupe never split into a second one with the keyboard";
        let (behind, beside) = soon(&win, 10, "loupes", why, || {
            let loupes = window.loupes.borrow();
            let beside = loupes.get(1).filter(|l| l.page.has_focus())?;
            Some((loupes.first()?.clone(), beside.clone()))
        })
        .await;
        beside.show(&order[2]);
        window.loupe_moved();

        // Both on the photo the Edit pane edits, then the one behind on another.
        window.panes.set_visible_child_name("edit");
        let why = "the Edit pane never took the photo of the loupe in front";
        soon(&win, 10, "loupes", why, || {
            (window.edit.item().as_ref() == Some(&order[2])).then_some(())
        })
        .await;
        behind.show(&order[2]);
        let rendered = async |loupe: &Loupe, past: u64, why: &str| {
            let shown = || (loupe.renders().1 > past).then_some(());
            soon(&win, 10, "loupes", why, shown).await;
        };
        for loupe in [&behind, &beside] {
            rendered(loupe, 0, "a loupe never rendered for the Edit pane").await;
        }
        let past = [&behind, &beside].map(|l| l.renders().0);
        window.edit.change("exposure", |p| p.exposure = 0.5);
        for (loupe, past) in [&behind, &beside].into_iter().zip(past) {
            let why = "an edit never reached a second loupe on its photo";
            rendered(loupe, past, why).await;
        }
        let (counts, past) = (window.edit.counts(), behind.renders().0);
        behind.show(&order[1]);
        rendered(
            &behind,
            past,
            "the loupe behind never rendered its next photo",
        )
        .await;
        let own = counts.is_some() && window.edit.counts() == counts;
        println!("bench loupes edited both=true histogram-kept={own}");
        if !own {
            fail(
                "loupes",
                "the Edit pane drew the histogram of a loupe it does not edit",
            );
        }
        window.edit.undo();
        window.panes.set_visible_child_name("folders");

        window.grid_with(None);
        shows(&win, &window, &behind, &order[1].rel(), "the first loupe").await;

        // Renamed by violetear, as its history undoes a rename.
        let old = order[1].rel();
        let name = format!("{FOLDER}/{}-x.JPG", stem(&order[1]));
        rename(&window, &root, &old);
        let what = "a loupe behind another tab, whose photo was renamed,";
        shows(&win, &window, &behind, &name, what).await;
        println!("bench loupes renamed behind={}", of(&name));

        // Saved by a rename over it, as most editors save, and then gone for a moment.
        let path = root.join(&name);
        let bytes = read(&path);
        let (temp, reloads) = (
            path.with_file_name(".saving"),
            RELOADS.load(Ordering::Relaxed),
        );
        write(&temp, &bytes);
        if let Err(e) = std::fs::rename(&temp, &path) {
            fail("loupes", &e.to_string());
        }
        let why = "a loupe behind another tab never reloaded a photo saved over";
        soon(&win, 10, "loupes", why, || {
            (RELOADS.load(Ordering::Relaxed) > reloads).then_some(())
        })
        .await;
        // The rename's own news looks for the photo too, and is over first.
        let why = "the loupe never stopped looking for the photo renamed";
        soon(&win, 10, "loupes", why, || {
            (heard_gone(&old) && !window.is_leaving(&order[1])).then_some(())
        })
        .await;
        remove(&path);
        let why = "the library never heard of the photo removed";
        soon(&win, 10, "loupes", why, || heard_gone(&name).then_some(())).await;
        let reloads = RELOADS.load(Ordering::Relaxed);
        write(&path, &bytes);
        glib::timeout_future(PAST).await;
        let kept = rel(&behind) == name;
        println!("bench loupes saved kept={kept}");
        if !kept {
            fail("loupes", "a loupe left a photo that was only saved over");
        }
        // Listed again first, as the library tells of no other photo that it is removed.
        let why = "a loupe never reloaded a photo that came back";
        soon(&win, 10, "loupes", why, || {
            (RELOADS.load(Ordering::Relaxed) > reloads).then_some(())
        })
        .await;

        // Removed by another tool, with the photos after them.
        beside.show(&order[3]);
        window.loupe_moved();
        for gone in [&name, &order[2].rel(), &order[3].rel()] {
            remove(&root.join(gone));
        }
        let next = order[4].rel();
        for loupe in [&behind, &beside] {
            let what = "a loupe whose photo another tool removed";
            shows(&win, &window, loupe, &next, what).await;
        }
        println!("bench loupes removed behind={0} beside={0}", of(&next));
        // The last, made a link to the one before it, which the library shows in its place.
        beside.show(&order[13]);
        let (last, path) = (order[13].rel(), root.join(order[13].rel()));
        let link = path.with_file_name(".linking");
        let made = std::os::unix::fs::symlink(root.join(order[12].rel()), &link);
        if let Err(e) = made.and_then(|()| std::fs::rename(&link, &path)) {
            fail("loupes", &format!("cannot make {last} a link: {e}"));
        }
        let why = "the library never hid the last photo as a link";
        soon(&win, 10, "loupes", why, || heard_gone(&last).then_some(())).await;
        let why = "the window never stopped looking for a photo whose file is there";
        soon(&win, 10, "loupes", why, || {
            (!window.is_leaving(&order[13])).then_some(())
        })
        .await;
        if rel(&beside) != last {
            fail("loupes", "a loupe left a photo whose file is a link now");
        }
        remove(&path);
        let what = "a loupe whose photo, the last, went as a link the library hid";
        shows(&win, &window, &beside, &order[12].rel(), what).await;
        println!("bench loupes end beside={}", of(&order[12].rel()));

        // Removed with edits not saved, which are the file's only as they are saved.
        beside.show(&order[4]);
        window.bring_child(&beside.page);
        window.loupe_moved();
        let why = "the Edit pane never took the loupe's photo";
        soon(&win, 10, "loupes", why, || {
            (window.edit.item().as_ref() == Some(&order[4])).then_some(())
        })
        .await;
        window.edit.change("exposure", |p| p.exposure = 0.5);
        window.edit.end_step();
        remove(&root.join(&next));
        soon(&win, 10, "loupes", why, || heard_gone(&next).then_some(())).await;
        glib::timeout_future(PAST).await;
        let kept = rel(&behind) == next && rel(&beside) == next;
        if !kept || window.edit.unsaved_count() != 1 {
            fail("loupes", "a loupe left a photo with edits not saved");
        }
        window.edit.undo();
        for loupe in [&behind, &beside] {
            let what = "a loupe whose photo went, its edits undone,";
            shows(&win, &window, loupe, &order[5].rel(), what).await;
        }
        println!(
            "bench loupes unsaved kept={kept} then={}",
            of(&order[5].rel())
        );

        // Behind the back of the grid, which lists another folder.
        listed(&win, &window, OTHER, 14).await;
        let (old, reloads) = (order[5].rel(), RELOADS.load(Ordering::Relaxed));
        write(&root.join(&old), &read(&root.join(order[6].rel())));
        let why = "a photo the grid does not list never reloaded in both loupes";
        soon(&win, 10, "loupes", why, || {
            (RELOADS.load(Ordering::Relaxed) == reloads + 2).then_some(())
        })
        .await;
        let name = format!("{FOLDER}/{}-x.JPG", stem(&order[5]));
        rename(&window, &root, &old);
        for loupe in [&behind, &beside] {
            let what = "a loupe whose photo the grid does not list";
            shows(&win, &window, loupe, &name, what).await;
        }
        let back = listed(&win, &window, FOLDER, 9).await;
        let one = back.iter().any(|i| beside.item().as_ref() == Some(i));
        println!(
            "bench loupes unlisted reloads=2 renamed={} one-item={one}",
            of(&name)
        );
        if !one {
            fail("loupes", "the grid made a second item of a loupe's photo");
        }

        // The grid turns to a folder of one photo, which one loupe steps to from a photo further
        // along in its own folder and the other as that photo is removed, and which is removed
        // last, so the loupe in front gives way to the grid.
        let far = back[6].clone();
        for loupe in [&behind, &beside] {
            loupe.show(&far);
        }
        window.loupe_moved();
        let lone = root.join(LONE).join("lone.JPG");
        let made = std::fs::create_dir(root.join(LONE));
        if let Err(e) = made.and_then(|()| std::fs::copy(root.join(order[6].rel()), &lone)) {
            fail("loupes", &format!("cannot make {}: {e}", lone.display()));
        }
        listed(&win, &window, LONE, 1).await;
        let name = format!("{LONE}/lone.JPG");
        beside.step(-1);
        let what = "a loupe stepped back by the arrow as the grid listed another folder";
        shows(&win, &window, &beside, &name, what).await;
        remove(&root.join(far.rel()));
        let what = "a loupe whose photo went as the grid listed another folder";
        shows(&win, &window, &behind, &name, what).await;
        println!("bench loupes elsewhere behind=lone.JPG beside=lone.JPG");
        window.open_loupe(0);
        let why = "the loupe never came to the front";
        soon(&win, 10, "loupes", why, || {
            (window.front() == Front::Loupe).then_some(())
        })
        .await;
        remove(&lone);
        let why = "the loupe never gave way to the grid with no photo left";
        soon(&win, 10, "loupes", why, || {
            (window.front() == Front::Grid).then_some(())
        })
        .await;
        println!("bench loupes lone front=grid");

        // Opened again, the library lets go of its first views and of what they heard with, which
        // leaves the Info pane's, the loupe's, compare's and survey's.
        let gone = Rc::downgrade(&behind);
        drop((behind, beside));
        window.open(&root);
        let why = "a loupe of the library's first opening still hears of its photos";
        soon(&win, 10, "loupes", why, || {
            (gone.strong_count() == 0 && crate::item::followers() == 4).then_some(())
        })
        .await;
        println!("bench loupes reopened followers=4");
        quit(&win);
    });
}

/// The photos of `folder`, once the grid shows its `n`.
pub(super) async fn listed(win: &Win, window: &Rc<Window>, folder: &str, n: usize) -> Vec<Item> {
    window.show_folder(folder);
    let why = format!("the grid never listed the {n} photos of {folder}");
    soon(win, 15, "loupes", &why, || {
        let items: Vec<Item> = window.grid()?.items().collect();
        let all = items.len() == n && items.iter().all(|i| i.rel().starts_with(folder));
        all.then_some(items)
    })
    .await
}

/// Wait until `loupe`, `what` in the words of the failure, shows the photo at `rel`, decoded, with
/// its tab named after it.
async fn shows(win: &Win, window: &Window, loupe: &Loupe, rel: &str, what: &str) {
    let title = || Some(window.page_of(&loupe.page)?.title().to_string());
    let shown = || self::rel(loupe) == rel && title().as_deref() == Some(of(rel));
    let start = std::time::Instant::now();
    until(win, || {
        if start.elapsed() > Duration::from_secs(10) {
            let (now, title) = (self::rel(loupe), title().unwrap_or_default());
            let decoded = loupe.pixels().is_some();
            let is = format!("{now}, its tab {title}, decoded={decoded}");
            fail("loupes", &format!("{what} never showed {rel} but {is}"));
        }
        (shown() && loupe.pixels().is_some()).then_some(())
    })
    .await
}

fn rel(loupe: &Loupe) -> String {
    loupe.item().map(|i| i.rel()).unwrap_or_default()
}

/// The name of the photo at `rel`.
pub(super) fn of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn stem(item: &Item) -> String {
    let rel = item.rel();
    of(&rel).trim_end_matches(".JPG").to_string()
}

/// Have violetear add `-x` to the name of the photo at `rel`.
pub(super) fn rename(window: &Rc<Window>, root: &Path, rel: &str) {
    rename_to(window, root, rel, "{name}-x");
}

/// Have violetear name the photo at `rel` by `template`.
pub(super) fn rename_to(window: &Rc<Window>, root: &Path, rel: &str, template: &str) {
    match violetear_core::rename::plan(root, &[rel.to_string()], template) {
        Ok(plan) => crate::rename::undo(window, plan),
        Err(e) => fail("loupes", &format!("cannot plan the rename of {rel}: {e}")),
    }
}

pub(super) fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| fail("loupes", &e.to_string()))
}

pub(super) fn write(path: &PathBuf, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|e| fail("loupes", &e.to_string()));
}

pub(super) fn remove(path: &Path) {
    std::fs::remove_file(path).unwrap_or_else(|e| fail("loupes", &e.to_string()));
}

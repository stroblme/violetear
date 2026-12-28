//! The gone drill, `VIOLETEAR_BENCH_GONE`, which keeps compare and survey open behind the grid's
//! tab and has violetear rename the photos they show and another tool remove them.

use super::dialogs::heard_gone;
use super::loupes::{FOLDER, OTHER, PAST, listed, of, read, remove, rename, rename_to, write};
use super::{fail, quit, ready, soon, until};
use crate::compare::{self, Compare};
use crate::decodes::{Decodes, Shown};
use crate::item::Item;
use crate::loupe::HOLD;
use crate::survey;
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::rc::Rc;
use std::sync::atomic::Ordering;

/// `VIOLETEAR_BENCH_GONE`, with a library inside `/tmp`: opens compare on two photos of a folder
/// and survey on three more and turns the grid in front to another folder. It prints `bench gone
/// changed compare=4 survey=4` once a photo of each that another tool saved over and rated is
/// decoded again and shows its stars, compare at the zoom it had, `bench gone stepped was=<stars>
/// compare=5` once compare steps to a photo rated meanwhile that no view showed, and then `bench
/// gone <leg> compare=<select>,<candidate> survey=<names>`, `renamed` once both follow renames, the photos
/// compare has yet to step to among them, and `removed` once compare stepped past the photos
/// another tool removed and survey dropped its tile. With the grid on their folder a photo gone
/// for a moment stays, `saved`, and so does one with edits not saved, `unsaved`, until they are
/// dropped, `settled`. One renamed and put back stays in a loupe too, `undone`, though the answer
/// that it is gone is from between the two. Last both lose what they show behind a loupe, which
/// stays in front as their tabs close, `bench gone closed front=Loupe`. It exits 1 otherwise.
pub fn gone(window: &Rc<Window>) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let (window, root) = until(&win, || {
            let window = weak.upgrade()?;
            let root = ready(&window, 3, "gone")?;
            Some((window, root))
        })
        .await;
        // Each photo in a cell of its own, so the grid lists them one after the other.
        window.stacks.set_active(false);
        let order = listed(&win, &window, FOLDER, 14).await;
        let (Some(grid), Some(compare)) = (window.grid(), window.compare.borrow().clone()) else {
            fail("gone", "no grid or compare");
        };
        // What compare shows and survey, by their names.
        let shown = || {
            let survey = window.survey.borrow().clone();
            let tiles = survey.map_or_else(Vec::new, |s| s.state().0);
            [names(&compare.shown()), names(&tiles)]
        };
        let show = async |[both, tiles]: [&[&Item]; 2], what: &str| {
            let want = [both, tiles]
                .map(|items| names(&items.iter().map(|i| (*i).clone()).collect::<Vec<_>>()));
            for _ in 0..500 {
                if shown() == want {
                    return println!("bench gone {what} compare={} survey={}", want[0], want[1]);
                }
                glib::timeout_future(std::time::Duration::from_millis(20)).await;
            }
            let why = format!("{what} never showed {want:?} but {:?}", shown());
            fail("gone", &why)
        };
        let open = |select: &Item, tiles: &[Item]| {
            window.grid_with(None);
            survey::open_on(&window, tiles.to_vec());
            window.grid_with(Some(select));
            compare::open(&window);
            window.grid_with(None);
        };

        // Saved over and rated by another tool, behind the back of the grid too.
        let texture = |decodes: &Decodes, item: &Item| match decodes.get(&item.rel()) {
            Some(Shown::Photo { texture, .. }) => Some(texture),
            _ => None,
        };
        survey::open_on(&window, order[12..14].to_vec());
        let Some(survey) = window.survey.borrow().clone() else {
            fail("gone", "no survey");
        };
        let why = "compare or survey never showed its photo";
        let tile = soon(&win, 10, "gone", why, || {
            texture(survey.decodes(), &order[13])
        })
        .await;
        window.grid_with(Some(&order[11]));
        compare::open(&window);
        let side = soon(&win, 10, "gone", why, || {
            texture(compare.decodes(), &order[11])
        })
        .await;
        compare.set_zoom(Some(2.0));
        glib::timeout_future(PAST / 5).await;
        compare.pan(0, 60.0, 40.0);
        let view = compare.sides();
        window.grid_with(None);
        listed(&win, &window, OTHER, 14).await;
        // One of compare's photos that no view shows yet, before the news the others are waited for.
        let mut stepped = order[10].meta();
        stepped.set_rating(5);
        if let Err(e) = violetear_core::sidecar::write(&root.join(order[10].rel()), &stepped) {
            fail("gone", &e.to_string());
        }
        let rated = [&order[11], &order[13]];
        // Each as the other, so the photos before them keep their places in the folder's order.
        let mut files = rated.map(|item| read(&root.join(item.rel())));
        files.reverse();
        for (item, bytes) in rated.into_iter().zip(files) {
            let path = root.join(item.rel());
            let mut meta = item.meta();
            meta.set_rating(4);
            if let Err(e) = violetear_core::sidecar::write(&path, &meta) {
                fail("gone", &e.to_string());
            }
            write(&path, &bytes);
        }
        let why = "compare or survey never reloaded a photo saved over or showed its stars";
        soon(&win, 10, "gone", why, || {
            let reloaded = texture(compare.decodes(), &order[11])? != side
                && texture(survey.decodes(), &order[13])? != tile;
            (reloaded && rated.iter().all(|i| i.meta().rating == Some(4))).then_some(())
        })
        .await;
        window.bring_child(&compare.page);
        let why = "compare lost its zoom as it reloaded";
        soon(&win, 10, "gone", why, || {
            let near = |a: Option<f64>, b: Option<f64>| match a.zip(b) {
                Some((a, b)) => (a - b).abs() < 0.01,
                None => a == b,
            };
            let now = compare.sides();
            (now.iter().zip(&view))
                .all(|((zoom, at), (was, stood))| {
                    near(*zoom, *was) && near(at[0], stood[0]) && near(at[1], stood[1])
                })
                .then_some(())
        })
        .await;
        println!("bench gone changed compare=4 survey=4");
        // No more news comes, so only the step itself can ask for the photo it shows.
        glib::timeout_future(PAST).await;
        let behind = order[10].meta().rating;
        while compare.shown().get(1) != Some(&order[10]) {
            if !compare.press(gtk::gdk::Key::Left, gtk::gdk::ModifierType::empty()) {
                fail("gone", "compare never stepped");
            }
        }
        let why = "a photo compare stepped to kept its old stars";
        soon(&win, 10, "gone", why, || {
            (order[10].meta().rating == Some(5)).then_some(())
        })
        .await;
        println!("bench gone stepped was={behind:?} compare=5");
        window.grid_with(None);
        listed(&win, &window, FOLDER, 14).await;

        // Renamed and removed behind the back of the grid, which lists another folder.
        open(&order[1], &order[5..8]);
        listed(&win, &window, OTHER, 14).await;
        for item in [&order[1], &order[2], &order[4], &order[5]] {
            rename(&window, &root, &item.rel());
        }
        let renamed = |item: &Item| item.rel().contains("-x.");
        let why = "a photo compare or survey shows kept its old name";
        soon(&win, 10, "gone", why, || {
            let all = [&order[1], &order[2], &order[4], &order[5]];
            all.into_iter().all(renamed).then_some(())
        })
        .await;
        show(
            [&[&order[1], &order[2]], &[&order[5], &order[6], &order[7]]],
            "renamed",
        )
        .await;
        // At once, so the index, which has yet to hear of the renames, tells of the old names alone.
        for item in [&order[1], &order[2], &order[6]] {
            remove(&root.join(item.rel()));
        }
        show(
            [&[&order[3], &order[4]], &[&order[5], &order[7]]],
            "removed",
        )
        .await;
        front(&window, Front::Grid);

        // Gone for a moment, the grid having let go of it meanwhile.
        listed(&win, &window, FOLDER, 11).await;
        let bytes = read(&root.join(order[3].rel()));
        remove(&root.join(order[3].rel()));
        let why = "the grid kept a photo that was removed";
        soon(&win, 10, "gone", why, || {
            grid.store.find(&order[3]).is_none().then_some(())
        })
        .await;
        write(&root.join(order[3].rel()), &bytes);
        glib::timeout_future(PAST).await;
        listed(&win, &window, FOLDER, 11).await;
        show([&[&order[3], &order[4]], &[&order[5], &order[7]]], "saved").await;

        // With edits not saved, which no loupe shows any more.
        let Some(at) = grid.store.find(&order[3]) else {
            fail("gone", "the photo saved over is another item");
        };
        window.open_loupe(at);
        let why = "the Edit pane never took the loupe's photo";
        soon(&win, 10, "gone", why, || {
            (window.edit.item().as_ref() == Some(&order[3])).then_some(())
        })
        .await;
        window.edit.change("exposure", |p| p.exposure = 0.5);
        window.edit.end_step();
        if let Some(loupe) = window.loupe() {
            loupe.show(&order[9]);
            window.loupe_moved();
        }
        open(
            &order[3],
            &[order[3].clone(), order[5].clone(), order[7].clone()],
        );
        remove(&root.join(order[3].rel()));
        soon(&win, 10, "gone", why, || {
            heard_gone(&order[3].rel()).then_some(())
        })
        .await;
        glib::timeout_future(PAST).await;
        show(
            [&[&order[3], &order[4]], &[&order[3], &order[5], &order[7]]],
            "unsaved",
        )
        .await;
        if window.edit.unsaved_count() != 1 {
            fail("gone", "a photo that is gone lost its edits not saved");
        }
        window.edit.forget(&order[3]);
        show(
            [&[&order[4], &order[5]], &[&order[5], &order[7]]],
            "settled",
        )
        .await;

        // Renamed and put back while the answer that it is gone is on its way, which the loupe asks
        // about the photo it steps to.
        let (name, was) = (names(&order[12..13]), order[12].rel());
        open(&order[12], &order[12..14]);
        let Some(at) = grid.store.find(&order[11]) else {
            fail("gone", "the grid lost a photo");
        };
        window.open_loupe(at);
        remove(&root.join(order[11].rel()));
        let on = || window.loupe().and_then(|l| l.item()).as_ref() == Some(&order[12]);
        let why = "a loupe never stepped on from a photo that was removed";
        soon(&win, 10, "gone", why, || on().then_some(())).await;
        HOLD.store(1, Ordering::Relaxed);
        rename(&window, &root, &was);
        let why = "nobody asked about the photo a loupe stepped to";
        let held = || (HOLD.load(Ordering::Relaxed) == 2 && renamed(&order[12])).then_some(());
        soon(&win, 10, "gone", why, held).await;
        rename_to(&window, &root, &order[12].rel(), &name);
        let why = "a rename was never undone";
        soon(&win, 10, "gone", why, || {
            (order[12].rel() == was).then_some(())
        })
        .await;
        HOLD.store(0, Ordering::Relaxed);
        glib::timeout_future(PAST).await;
        if !on() {
            fail("gone", "a loupe left a photo renamed and put back");
        }
        let both = [&order[12], &order[13]];
        show([&both, &both], "undone").await;

        // Their last photos, behind a loupe.
        grid.select_items(&order[7..9]);
        window.grid_with(None);
        survey::open(&window);
        window.grid_with(None);
        compare::open(&window);
        let Some(at) = grid.store.find(&order[10]) else {
            fail("gone", "the grid lost a photo");
        };
        window.open_loupe(at);
        front(&window, Front::Loupe);
        for item in &order[7..9] {
            remove(&root.join(item.rel()));
        }
        let why = "compare or survey never closed with no photo left";
        soon(&win, 10, "gone", why, || {
            let survey = window.survey.borrow().clone()?;
            (closed(&compare) && survey.page.parent().is_none()).then_some(())
        })
        .await;
        front(&window, Front::Loupe);
        println!("bench gone closed front=Loupe");
        quit(&win);
    });
}

fn closed(compare: &Compare) -> bool {
    compare.page.parent().is_none()
}

fn front(window: &Window, front: Front) {
    if window.front() != front {
        let why = format!("{:?} took the front from {front:?}", window.front());
        fail("gone", &why);
    }
}

/// The names of `items` without their extensions.
fn names(items: &[Item]) -> String {
    let rels = items.iter().map(Item::rel);
    let names = rels.map(|rel| of(&rel).split('.').next().unwrap_or_default().to_string());
    names.collect::<Vec<_>>().join(",")
}

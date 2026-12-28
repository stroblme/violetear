//! The drills of the views over the whole library, `VIOLETEAR_BENCH_STACKS`,
//! `VIOLETEAR_BENCH_SIMILAR` and `VIOLETEAR_BENCH_QUALITY`, which drive the grid's stacks, the
//! similar photos tab and the quality tab through their own code. The last two add photos to the
//! library first, made from its own with the `image` crate, and wait for the analysis pass to
//! measure them, whose progress in the status bar `VIOLETEAR_BENCH_ANALYSIS` watches.

use super::dialogs::{heard_of, poll};
use super::{fail, ready};
use crate::groups::Find;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use violetear_core::quality::Reason;
use violetear_core::{Flag, sidecar};

/// The photo the drills make their copies of, a sharp one of the generated library that its EXIF
/// does not turn, as the copies the `image` crate writes keep no orientation.
const SOURCE: &str = "2025/2025-08 Alps/IMG_0105.JPG";

/// Wait for the status bar to say how far the analysis pass has got, and then that it got further,
/// print both and quit, with a picture of the window at `shot` meanwhile. The operation bar has to
/// stay off all along.
pub fn analysis(window: &Rc<Window>, shot: Option<PathBuf>) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let measured = || {
            let window = weak.upgrade()?;
            let line = window.status.indexing();
            let counts = line.strip_prefix("Indexing… ")?;
            let (done, total) = counts.split_once('/')?;
            let (done, total) = (done.parse::<u32>().ok()?, total.parse::<u32>().ok()?);
            if window.busy.shown() != "off" {
                fail(
                    "analysis",
                    "the operation bar came up for the analysis pass",
                );
            }
            (0 < done && done < total).then_some(done)
        };
        let why = "the status bar never counted the photos the analysis pass measured";
        let first = super::soon(&win, 30, "analysis", why, measured).await;
        let second = super::soon(&win, 30, "analysis", why, || {
            measured().filter(|done| *done > first)
        })
        .await;
        if let (Some(path), Some(window)) = (&shot, weak.upgrade()) {
            while !super::shot(&window.window, path) {
                glib::timeout_future(std::time::Duration::from_millis(20)).await;
            }
        }
        println!("bench analysis indexing {first}->{second} bar=off");
        super::quit(&win);
    });
}

/// Count the grid's cells with stacks, with the first stack opened and with every photo on its
/// own, and print them with whether the config took the last, after opening and closing a
/// RAW+JPEG pair's stack, which has to keep its partner's item. Then rename a pair's top with its
/// partner and lay the grid out again from the answer before the rename, as a query before the
/// watcher's news does, and rate the top, which has to reach the RAW under its new name.
pub fn stacks(window: &Rc<Window>) {
    let (mut step, mut counts) = (0, Vec::new());
    // The pair's top and partner under their new names, and whether the rating landed.
    let mut renamed = (String::new(), String::new());
    let done = Rc::new(std::cell::Cell::new(false));
    poll(window, move |window| {
        let (Some(root), Some(grid)) = (ready(window, 1, "stacks"), window.grid()) else {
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
                // A partner a closed stack hides keeps its item as the stack opens and closes.
                let pair = grid.items().find_map(|top| {
                    let partners = grid.with_partners(std::slice::from_ref(&top));
                    Some((top, partners.get(1)?.clone()))
                });
                let Some((top, partner)) = pair else {
                    fail("stacks", "the generated library shows no RAW+JPEG pair");
                };
                grid.toggle_stacks(std::slice::from_ref(&top));
                grid.toggle_stacks(std::slice::from_ref(&top));
                if !grid.with_partners(&[top]).contains(&partner) {
                    fail("stacks", "a partner lost its item as its stack closed");
                }
                let top = grid.items().find(|i| i.stack() > 1);
                let Some(top) = top else {
                    fail("stacks", "the generated library shows no stack");
                };
                grid.toggle_stacks(&[top]);
            }
            2 => {
                grid.stack_key(gdk::Key::s, gdk::ModifierType::empty());
            }
            3 => {
                let [stacked, opened, flat] = counts[..] else {
                    return false;
                };
                let saved = !window.shell.config.borrow().stacks;
                println!(
                    "bench stacks stacked={stacked} opened={opened} flat={flat} saved={saved}"
                );
                if !(stacked < opened && opened <= flat) {
                    fail("stacks", "the stacks did not open or fold their photos");
                }
                if !saved {
                    fail("stacks", "every photo on its own never reached the config");
                }
                grid.stack_key(gdk::Key::s, gdk::ModifierType::empty());
            }
            4 => {
                let pair = grid.items().find_map(|top| {
                    let partners = grid.with_partners(std::slice::from_ref(&top));
                    Some((top, partners.get(1)?.clone()))
                });
                let Some((top, partner)) = pair else {
                    fail("stacks", "the generated library shows no RAW+JPEG pair");
                };
                let suffixed = |rel: String| {
                    let path = Path::new(&rel);
                    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                    let ext = path.extension().unwrap_or_default().to_string_lossy();
                    path.with_file_name(format!("{stem}-s.{ext}"))
                        .display()
                        .to_string()
                };
                renamed = (suffixed(top.rel()), suffixed(partner.rel()));
                grid.select(&top);
                let _ = WidgetExt::activate_action(&window.window, "win.rename", None);
            }
            5 => match window.renaming.borrow().clone() {
                Some(dialog) => dialog.set_template("{name}-s"),
                None => return false,
            },
            6 => match window.renaming.borrow().clone().filter(|d| d.ready()) {
                Some(dialog) => dialog.confirm(),
                None => return false,
            },
            7 => {
                if window.renaming.borrow().is_some() {
                    return false;
                }
                let Some(top) = grid.items().find(|i| i.rel() == renamed.0) else {
                    fail("stacks", "the pair's top never took its new name");
                };
                grid.toggle_stacks(std::slice::from_ref(&top));
                grid.toggle_stacks(std::slice::from_ref(&top));
                let kept = (grid.with_partners(std::slice::from_ref(&top)).iter())
                    .any(|p| p.rel() == renamed.1);
                if !kept {
                    fail("stacks", "a renamed pair's top lost its partner");
                }
                crate::cull::apply(window, &[top], crate::cull::Edit::Stars(2), false);
                let (writes, done, raw) =
                    (window.writes.clone(), done.clone(), root.join(&renamed.1));
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    let rating = sidecar::read(&raw).unwrap_or_default().rating;
                    println!("bench stacks renamed partner=true raw={rating:?}");
                    if rating != Some(2) {
                        fail(
                            "stacks",
                            "a cull of a renamed pair's top never reached its RAW",
                        );
                    }
                    done.set(true);
                });
            }
            _ => return done.get(),
        }
        step += 1;
        false
    });
}

/// Add an exact copy of a photo and a smaller copy of another, wait for the analysis pass, and
/// print the similar photos the tab lists while the grid shows another folder. Then show their
/// folder in the grid, which must take the tab's items, rate the group's last photo from the tab,
/// add a second copy, which the tab must list once the pass measured it with that photo still
/// active, open it in the loupe by Enter and print the duplicates.
pub fn similar(window: &Rc<Window>, shot: Option<PathBuf>) {
    const COPY: &str = "2025/2025-08 Alps/IMG_0105-copy.JPG";
    const SMALL: &str = "2025/2025-08 Alps/IMG_0105-small.jpg";
    const LATER: &str = "2025/2025-08 Alps/IMG_0105-later.JPG";
    // More copies than a group's row shows at first.
    const LINKS: usize = 30;
    // A RAW+JPEG pair of the generated library, and a copy of its JPEG.
    const PAIRED: &str = "2025/2025-08 Alps/IMG_0102.JPG";
    const RAW: &str = "2025/2025-08 Alps/IMG_0102.CR3";
    const TWIN: &str = "2025/2025-08 Alps/IMG_0102-twin.JPG";
    let done = Rc::new(std::cell::Cell::new(false));
    let (mut step, mut last, mut waited) = (0, String::new(), 0);
    // The finds the tab asked, and those that held the operation bar.
    let mut looks = (0, 0);
    poll(window, move |window| {
        let Some(root) = ready(window, 1, "similar") else {
            return false;
        };
        let groups = window.groups.borrow().clone();
        let tab = |rel: &str| {
            groups
                .as_ref()?
                .items()
                .into_iter()
                .find(|i| i.rel() == rel)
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
            1 if measured(window, &[COPY, SMALL]) => window.show_folder("2026"),
            // Once the grid lists the other folder alone, so the tab makes items of its own.
            2 if window.grid().is_some_and(|g| g.settled()) => window.find_groups(Find::Similar),
            3 => {
                let Some(groups) = listed(window) else {
                    return false;
                };
                if !pictured(window, shot.as_deref(), &mut waited) {
                    return false;
                }
                println!("bench similar groups={}", groups.len());
                for group in &groups {
                    println!("bench similar group {}", group.join(","));
                }
                if !together(&groups, &[SOURCE, COPY, SMALL]) {
                    fail("similar", "the copies are not grouped with their photo");
                }
                // Not the first, where a tab that lost its active photo would start again.
                last = groups[0].last().cloned().unwrap_or_default();
                window.show_folder("2025/2025-08 Alps");
            }
            4 => {
                let Some(grid) = window.grid().filter(|g| g.settled()) else {
                    return false;
                };
                let shared = grid.reveal(SOURCE).is_some_and(|i| Some(i) == tab(SOURCE));
                println!("bench similar shared={shared}");
                if !shared {
                    fail(
                        "similar",
                        "the grid made an item of its own for a photo of the tab",
                    );
                }
                let Some(groups) = groups else {
                    return false;
                };
                // Back to the tab in front, which the grid took, without asking it again.
                window.bring_child(&groups.page);
                groups.activate(&last);
                groups.press(gdk::Key::_3);
                if let Err(e) = std::fs::copy(root.join(SOURCE), root.join(LATER)) {
                    fail("similar", &format!("cannot copy {SOURCE}: {e}"));
                }
            }
            5 => {
                let Some(groups) = listed(window).filter(|g| together(g, &[SOURCE, LATER])) else {
                    return false;
                };
                let active = window.current().first().map(|i| i.rel());
                let rating = tab(&last).and_then(|i| i.photo().meta.rating);
                println!(
                    "bench similar followed groups={} active={active:?} rating={rating:?}",
                    groups.len()
                );
                if active.as_ref() != Some(&last) || rating != Some(3) {
                    fail(
                        "similar",
                        "the tab's refresh lost the active photo or its rating",
                    );
                }
                if let Some(groups) = window.groups.borrow().clone() {
                    groups.press(gdk::Key::Return);
                }
            }
            6 => {
                let shown = window.loupe().and_then(|l| l.item()).map(|i| i.rel());
                if window.front() != crate::views::Front::Loupe || shown.as_ref() != Some(&last) {
                    return false;
                }
                println!("bench similar opened {last}");
                window.find_groups(Find::Duplicates);
                waited = 0;
            }
            7 => {
                let Some(groups) = listed(window) else {
                    return false;
                };
                let shot = shot.as_ref().map(|s| s.with_extension("duplicates.png"));
                if !pictured(window, shot.as_deref(), &mut waited) {
                    return false;
                }
                println!("bench similar duplicates={}", groups.len());
                for group in &groups {
                    println!("bench similar duplicate {}", group.join(","));
                }
                if groups.len() != 1 || !together(&groups, &[SOURCE, COPY, LATER]) {
                    fail("similar", "the exact copies are not the one duplicate");
                }
                // Compared in place, the active photo with the rest of its group.
                last = window
                    .current()
                    .first()
                    .map(|i| i.rel())
                    .unwrap_or_default();
                if let Some(groups) = window.groups.borrow().clone() {
                    groups.press(gdk::Key::c);
                }
                waited = 0;
            }
            8 => {
                let Some(compare) = window.compare.borrow().clone() else {
                    return false;
                };
                let pool = compare.pool_rels();
                if window.front() != crate::views::Front::Compare || pool.is_empty() {
                    return false;
                }
                let shot = shot.as_ref().map(|s| s.with_extension("compare.png"));
                if !pictured(window, shot.as_deref(), &mut waited) {
                    return false;
                }
                // The tab looks again behind compare where news came meanwhile, and lists nothing
                // until that has landed.
                let Some(group) = listed(window).and_then(|g| g.into_iter().next()) else {
                    return false;
                };
                let select = compare.select_side().1.map(|i| i.rel());
                println!(
                    "bench similar compare pool={} select={select:?}",
                    pool.len()
                );
                if pool != group || select.as_ref() != Some(&last) {
                    let why = format!(
                        "compare did not take the active photo {last} and its group {group:?} but {pool:?}"
                    );
                    fail("similar", &why);
                }
                // Enough more copies that the group's row shows only some of them.
                for i in 0..LINKS {
                    let link = root.join(format!("2025/2025-08 Alps/IMG_0105-link-{i:02}.JPG"));
                    if let Err(e) = std::fs::hard_link(root.join(SOURCE), link) {
                        fail("similar", &format!("cannot link {SOURCE}: {e}"));
                    }
                }
            }
            // Compare follows the group as the tab lists the copies, and Escape goes back to it.
            9 => {
                let Some(compare) = window.compare.borrow().clone() else {
                    return false;
                };
                let n = listed(window).map_or(0, |g| g.first().map_or(0, Vec::len));
                if n < 3 + LINKS || compare.pool_rels().len() != n {
                    return false;
                }
                compare.press(gdk::Key::Escape, gdk::ModifierType::empty());
                let back = window.front();
                println!("bench similar compare followed pool={n} back={back:?}");
                if back != crate::views::Front::Groups {
                    fail(
                        "similar",
                        "Escape in compare did not go back to the duplicates",
                    );
                }
                waited = 0;
            }
            10 => {
                let Some(groups) = window.groups.borrow().clone() else {
                    return false;
                };
                let Some(rels) = listed(window).and_then(|g| g.into_iter().next()) else {
                    return false;
                };
                let n = rels.len();
                if n < 3 + LINKS || groups.shown(0).is_none() {
                    return false;
                }
                let shot = shot.as_ref().map(|s| s.with_extension("more.png"));
                groups.scroll_to_end();
                if !pictured(window, shot.as_deref(), &mut waited) {
                    return false;
                }
                let before = groups.shown(0).unwrap_or_default();
                if !groups.more(0) {
                    fail("similar", "the group's row offers no Show 24 More");
                }
                let after = groups.shown(0).unwrap_or_default();
                // The last photo the row showed at first, then one Show 24 More brought in.
                groups.activate(&rels[before - 1]);
                groups.press(gdk::Key::Right);
                let right = window.current().first().map(|i| i.rel());
                groups.press(gdk::Key::End);
                let end = window.current().first().map(|i| i.rel());
                println!(
                    "bench similar more shown={before}->{after} of={n} right={right:?} end={end:?}"
                );
                if after != n || right.as_ref() != rels.get(before) || end.as_ref() != rels.last() {
                    fail(
                        "similar",
                        "Show 24 More did not show the rest or the arrows did not reach it",
                    );
                }
                // A copy of a JPEG whose CR3 lies beside it, while the grid shows another folder,
                // so no closed stack of the grid's stands for the pair.
                if let Err(e) = std::fs::copy(root.join(PAIRED), root.join(TWIN)) {
                    fail("similar", &format!("cannot copy {PAIRED}: {e}"));
                }
                window.show_folder("2026");
                (looks, waited) = (groups.looks(), 0);
            }
            // Behind the grid the tab leaves the library alone, and lists the copy once in front.
            11 => {
                if !measured(window, &[TWIN]) {
                    return false;
                }
                waited += 1;
                let shown = window
                    .grid()
                    .is_some_and(|g| g.settled() && g.folder() == "2026");
                let Some(groups) = groups.filter(|_| shown && waited > 50) else {
                    return false;
                };
                let behind = groups.looks().0 - looks.0;
                println!("bench similar behind looks={behind}");
                if behind != 0 {
                    fail("similar", "the tab looked again behind the grid");
                }
                window.bring_child(&groups.page);
            }
            // Rated in the tab, it reaches its CR3 while Preferences say so, and not once off.
            12 => {
                let Some(groups) = window.groups.borrow().clone() else {
                    return false;
                };
                if !listed(window).is_some_and(|g| together(&g, &[PAIRED, TWIN])) {
                    return false;
                }
                looks = groups.looks();
                groups.activate(PAIRED);
                groups.press(gdk::Key::_2);
                window.shell.update(|c| c.cull_partners = false);
                groups.press(gdk::Key::_3);
                let (writes, done) = (window.writes.clone(), done.clone());
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    let rating =
                        |rel: &str| sidecar::read(&root.join(rel)).unwrap_or_default().rating;
                    let (jpeg, raw) = (rating(PAIRED), rating(RAW));
                    println!("bench similar partners jpeg={jpeg:?} raw={raw:?}");
                    if (jpeg, raw) != (Some(3), Some(2)) {
                        fail(
                            "similar",
                            "a cull in the tab did not reach the partner as asked",
                        );
                    }
                    done.set(true);
                });
            }
            // Renamed from the tab while the grid shows another folder, the pair's items take
            // their new names at once, and a cull in the tab reaches the RAW under its new one.
            13 => {
                let Some(groups) = window.groups.borrow().clone().filter(|_| done.get()) else {
                    return false;
                };
                // The cull's news has the tab look again, which reads no photo.
                let now = groups.looks();
                if now.0 == looks.0 || listed(window).is_none() {
                    return false;
                }
                println!("bench similar culled bars={}", now.1 - looks.1);
                if now.1 != looks.1 {
                    fail("similar", "the operation bar came up for a cull");
                }
                done.set(false);
                window.shell.update(|c| c.cull_partners = true);
                groups.activate(PAIRED);
                let _ = WidgetExt::activate_action(&window.window, "win.rename", None);
            }
            14 => match window.renaming.borrow().clone() {
                Some(dialog) => dialog.set_template("{name}-r"),
                None => return false,
            },
            15 => match window.renaming.borrow().clone().filter(|d| d.ready()) {
                Some(dialog) => dialog.confirm(),
                None => return false,
            },
            16 => {
                if window.renaming.borrow().is_some() {
                    return false;
                }
                let (jpeg, raw) = (
                    PAIRED.replace(".JPG", "-r.JPG"),
                    RAW.replace(".CR3", "-r.CR3"),
                );
                let named = tab(&jpeg).is_some() && tab(PAIRED).is_none();
                println!("bench similar renamed named={named}");
                if !named {
                    fail(
                        "similar",
                        "the tab's photo outside the grid kept its old name",
                    );
                }
                if let Some(groups) = window.groups.borrow().clone() {
                    groups.press(gdk::Key::_4);
                }
                let (writes, done) = (window.writes.clone(), done.clone());
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    let rating =
                        |rel: &str| sidecar::read(&root.join(rel)).unwrap_or_default().rating;
                    let (jpeg, raw) = (rating(&jpeg), rating(&raw));
                    println!("bench similar renamed jpeg={jpeg:?} raw={raw:?}");
                    if (jpeg, raw) != (Some(4), Some(4)) {
                        fail(
                            "similar",
                            "a cull in the tab after a rename did not reach the partner",
                        );
                    }
                    done.set(true);
                });
            }
            // A title left in its entry in the tab reaches the RAW beside it there, though the grid
            // is in front by the time it is written.
            17 => {
                let Some(groups) = window.groups.borrow().clone().filter(|_| done.get()) else {
                    return false;
                };
                done.set(false);
                groups.activate(&PAIRED.replace(".JPG", "-r.JPG"));
                window.info.type_title("typed");
                window.grid_with(None);
                let (writes, done) = (window.writes.clone(), done.clone());
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    let title =
                        |rel: &str| sidecar::read(&root.join(rel)).unwrap_or_default().title;
                    let jpeg = title(&PAIRED.replace(".JPG", "-r.JPG"));
                    let raw = title(&RAW.replace(".CR3", "-r.CR3"));
                    println!("bench similar typed jpeg={jpeg} raw={raw}");
                    if [jpeg, raw] != ["typed", "typed"] {
                        fail(
                            "similar",
                            "a title typed in the tab did not reach the partner",
                        );
                    }
                    done.set(true);
                });
            }
            18 => return done.get(),
            _ => return false,
        }
        step += 1;
        false
    });
}

/// Whether the window is in `shot`, taken once a second of polls has let the thumbnails land,
/// or no picture is asked.
fn pictured(window: &Window, shot: Option<&Path>, waited: &mut u32) -> bool {
    let Some(shot) = shot else {
        return true;
    };
    *waited += 1;
    *waited > 50 && super::shot(&window.window, shot)
}

/// Whether one of `groups` holds every photo `rels` names.
fn together(groups: &[Vec<String>], rels: &[&str]) -> bool {
    (groups.iter()).any(|g| rels.iter().all(|rel| g.iter().any(|r| r == rel)))
}

/// Add two blurred copies of a photo, wait for the analysis pass, print the suspects the quality
/// tab lists, then reject them all and print what the first blurred photo's sidecar holds and
/// whether the suspects stay selected once the tab has looked again, open the blurred photo in
/// the loupe as Enter does, and rename it there, which the tab has to list under its new name with
/// its reasons.
pub fn quality(window: &Rc<Window>, shot: Option<PathBuf>) {
    const BLURRED: &str = "2025/2025-08 Alps/IMG_0105-blurred.jpg";
    const BLURRED_MORE: &str = "2025/2025-08 Alps/IMG_0105-blurred-more.jpg";
    let (mut step, mut asked, mut waited) = (0, 0, 0);
    let written = Rc::new(std::cell::Cell::new(false));
    poll(window, move |window| {
        let Some(root) = ready(window, 1, "quality") else {
            return false;
        };
        let Some(quality) = window.quality.borrow().clone() else {
            return false;
        };
        match step {
            0 => {
                let made = (image::open(root.join(SOURCE))).and_then(|photo| {
                    photo.blur(3.0).save(root.join(BLURRED))?;
                    photo.blur(5.0).save(root.join(BLURRED_MORE))
                });
                if let Err(e) = made {
                    fail("quality", &format!("cannot blur {SOURCE}: {e}"));
                }
            }
            1 if measured(window, &[BLURRED, BLURRED_MORE]) => window.find_suspects(),
            2 => {
                let Some(suspects) = quality.listed() else {
                    return false;
                };
                if !pictured(window, shot.as_deref(), &mut waited) {
                    return false;
                }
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
                // Compared in place, the selected suspects.
                quality.select_all();
                quality.press(gdk::Key::c);
                waited = 0;
            }
            3 => {
                let Some(compare) = window.compare.borrow().clone() else {
                    return false;
                };
                let mut pool = compare.pool_rels();
                if window.front() != crate::views::Front::Compare || pool.is_empty() {
                    return false;
                }
                let shot = shot.as_ref().map(|s| s.with_extension("compare.png"));
                if !pictured(window, shot.as_deref(), &mut waited) {
                    return false;
                }
                // A scan may still be out.
                let Some(suspects) = quality.listed() else {
                    return false;
                };
                let mut listed: Vec<String> = suspects.into_iter().map(|(rel, _)| rel).collect();
                compare.press(gdk::Key::Escape, gdk::ModifierType::empty());
                let back = window.front();
                println!(
                    "bench quality compare pool={} of={} back={back:?}",
                    pool.len(),
                    listed.len()
                );
                pool.sort();
                listed.sort();
                if pool != listed || back != crate::views::Front::Quality {
                    fail(
                        "quality",
                        "compare did not take the selected suspects or go back to them",
                    );
                }
                quality.reject_all();
                asked = quality.asked();
                let (writes, written) = (window.writes.clone(), written.clone());
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    let flag = sidecar::read(&root.join(BLURRED)).unwrap_or_default().flag;
                    println!("bench quality rejected {BLURRED} flag={flag:?}");
                    if flag != Flag::Reject {
                        fail("quality", "the rejection never reached the sidecar");
                    }
                    written.set(true);
                });
            }
            // The rejection's write comes back as the library's news, which scans again.
            4 => {
                let Some(suspects) = quality.listed().filter(|_| written.get()) else {
                    return false;
                };
                if quality.asked() == asked {
                    return false;
                }
                let selected = quality.selected().len();
                println!(
                    "bench quality kept selected={selected} of={}",
                    suspects.len()
                );
                if selected != suspects.len() {
                    fail("quality", "scanning again lost the selection");
                }
                quality.unselect_all();
                quality.refresh();
            }
            5 => {
                let Some(suspects) = quality.listed() else {
                    return false;
                };
                let kept = quality.selected().is_empty();
                println!("bench quality unselected kept={kept}");
                if !kept {
                    fail(
                        "quality",
                        "scanning again selected a suspect after none was",
                    );
                }
                quality.select_all();
                let at = suspects.iter().position(|(rel, _)| rel == BLURRED);
                quality.activate(at.unwrap_or_default() as u32);
            }
            6 => {
                let shown = window.loupe().and_then(|l| l.item()).map(|i| i.rel());
                if window.front() != crate::views::Front::Loupe || shown.as_deref() != Some(BLURRED)
                {
                    return false;
                }
                println!("bench quality opened {BLURRED}");
                (asked, waited) = (quality.asked(), 0);
                let _ = WidgetExt::activate_action(&window.window, "win.rename", None);
            }
            7 => match window.renaming.borrow().clone() {
                Some(dialog) => dialog.set_template("{name}-r"),
                None => return false,
            },
            8 => match window.renaming.borrow().clone().filter(|d| d.ready()) {
                Some(dialog) => dialog.confirm(),
                None => return false,
            },
            // Behind the loupe the tab leaves the library alone, and scans it once in front.
            9 => {
                let renamed = BLURRED.replace(".jpg", "-r.jpg");
                if window.renaming.borrow().is_some() || !heard_of(&renamed) {
                    return false;
                }
                waited += 1;
                if waited <= 50 {
                    return false;
                }
                let behind = quality.asked() - asked;
                println!("bench quality behind scans={behind}");
                if behind != 0 {
                    fail("quality", "the tab scanned again behind the loupe");
                }
                window.bring_child(&quality.page);
            }
            10 => {
                let renamed = BLURRED.replace(".jpg", "-r.jpg");
                let Some(listed) = quality.listed().filter(|_| quality.asked() > asked) else {
                    return false;
                };
                let why = listed.iter().find(|(rel, _)| *rel == renamed);
                let kept = why.is_some_and(|(_, why)| why.contains(&Reason::Blurred));
                println!("bench quality renamed reasons={kept}");
                if !kept {
                    fail(
                        "quality",
                        "a renamed suspect lost its name or its reasons in the tab",
                    );
                }
                // The grid down to one photo, which compare from the tab does not step through.
                if let Some(grid) = window.grid() {
                    grid.search.set_text("DSCF0401");
                }
            }
            11 => {
                if window.grid().is_none_or(|g| g.store.n_items() != 1) {
                    return false;
                }
                window.bring_child(&quality.page);
                window.sync_front();
                let compare = window.window.lookup_action("compare");
                let offered = compare.is_some_and(|a| a.is_enabled());
                println!("bench quality offered compare={offered} grid=1");
                if !offered {
                    fail("quality", "Compare was not offered by the tab's suspects");
                }
                return true;
            }
            _ => return false,
        }
        step += 1;
        false
    });
}

/// Whether the library has heard of every photo `rels` names and the analysis pass has measured
/// every photo it holds.
pub(super) fn measured(window: &Window, rels: &[&str]) -> bool {
    rels.iter().all(|rel| heard_of(rel))
        && (window.library()).is_some_and(|l| l.unanalysed().is_ok_and(|left| left == 0))
}

/// The groups the duplicates or similar photos tab lists once its find has landed.
fn listed(window: &Window) -> Option<Vec<Vec<String>>> {
    window.groups.borrow().as_ref()?.listed()
}

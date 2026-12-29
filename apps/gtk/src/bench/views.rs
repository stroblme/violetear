//! The compare and survey drills, `VIOLETEAR_BENCH_COMPARE` and `VIOLETEAR_BENCH_SURVEY`, which
//! select the grid's first images, open the view on them through its own code and step through it a
//! frame at a time, and `VIOLETEAR_BENCH_MENU`, which opens the photo menu in them by real input.

use super::dialogs::heard_of;
use super::library::measured;
use super::loupe::xtest;
use super::{NEVER, after_paint, fail, ms, quit, ready, soon, until};
use crate::item::Item;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;
use violetear_core::sidecar;

/// The generated photo turned upright by its EXIF, and a landscape one beside it, each 600 by 400
/// pixels before the turn.
const PORTRAIT: &str = "2025/2025-08 Alps/IMG_0104.JPG";
const LANDSCAPE: &str = "2025/2025-08 Alps/IMG_0105.JPG";

/// Compare the first two images, zoom the select to 100 % and pan it, and check the candidate
/// followed. Then compare [`PORTRAIT`] with [`LANDSCAPE`] at a zoom where the portrait overflows
/// its view upright and the landscape fits it upright, pan the portrait down and the landscape
/// across, and check the portrait stayed down, with a picture of it at `shot` unless that is `1`.
/// Last, rate the candidate and print what its sidecar holds.
pub fn compare(window: &Rc<Window>, shot: PathBuf) {
    let step = Cell::new(0);
    // Which side shows the portrait, and how far down it was panned.
    let upright = Cell::new(0);
    let down = Cell::new(0.5);
    after_paint(window, move |window| {
        let Some(root) = ready(window, 2, "compare") else {
            return false;
        };
        let Some(compare) = window.compare.borrow().clone() else {
            return false;
        };
        let none = gdk::ModifierType::empty();
        let near = |a: f64, b: f64| (a - b).abs() < 0.01;
        let (portrait, landscape) = (upright.get(), 1 - upright.get());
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
                compare.press(gdk::Key::Left, gdk::ModifierType::SHIFT_MASK);
                compare.press(gdk::Key::_1, gdk::ModifierType::CONTROL_MASK);
            }
            // Laid out at 100 %: a drag as far as the select goes.
            2 => compare.pan(0, 1000.0, 1000.0),
            3 => {
                let sides = compare.sides();
                let said = sides.map(|(zoom, [x, y])| {
                    let (x, y) = (x.unwrap_or(0.5), y.unwrap_or(0.5));
                    format!("scale={:.2} centre={x:.2},{y:.2}", zoom.unwrap_or(0.0))
                });
                println!("bench compare select {} candidate {}", said[0], said[1]);
                let [(zs, cs), (zc, cc)] = sides;
                let followed = zs
                    .zip(zc)
                    .is_some_and(|(a, b)| near(a, 1.0) && near(b, 1.0))
                    && cs == cc
                    && cs[0].is_some_and(|x| !near(x, 0.5));
                if !followed {
                    eprintln!("bench compare: the candidate did not follow the select");
                    std::process::exit(1);
                }
                let Some(grid) = window.grid() else {
                    return false;
                };
                // From the grid, as compare in front would compare its own active photo.
                window.grid_with(None);
                let pair: Vec<Item> = [PORTRAIT, LANDSCAPE]
                    .iter()
                    .filter_map(|rel| grid.reveal(rel))
                    .collect();
                if pair.len() != 2 {
                    eprintln!("bench compare: the grid lists no {PORTRAIT} or {LANDSCAPE}");
                    std::process::exit(1);
                }
                grid.select_items(&pair);
                crate::compare::open(window);
            }
            // Both up: a zoom where the portrait overflows its view upright and the landscape
            // only across, each 600 by 400 pixels in the file.
            4 => {
                let shown = compare.sides().iter().all(|(zoom, _)| zoom.is_some());
                let (_, select) = compare.select_side();
                let Some(select) = select.filter(|_| shown) else {
                    window.window.queue_draw();
                    return false;
                };
                upright.set(usize::from(select.rel() != PORTRAIT));
                let (w, h) = compare.room();
                let (low, high) = (w.max(h) / 600.0, h / 400.0);
                if low >= high {
                    eprintln!("bench compare: no zoom suits a view of {w}x{h}");
                    std::process::exit(1);
                }
                compare.set_zoom(Some((low + high) / 2.0));
            }
            // The portrait as far down as it goes.
            5 => {
                let sides = compare.sides();
                let (upright, across) = (sides[portrait].1, sides[landscape].1);
                if upright[1].is_none() || across[0].is_none() || across[1].is_some() {
                    eprintln!("bench compare: the photos do not overflow across each other");
                    std::process::exit(1);
                }
                compare.pan(portrait, 0.0, 1000.0);
            }
            // The landscape as far right as it goes, which fits upright and so must leave the
            // portrait down.
            6 => {
                down.set(compare.sides()[portrait].1[1].unwrap_or(0.5));
                compare.pan(landscape, 1000.0, 0.0);
            }
            7 => {
                let y = compare.sides()[portrait].1[1].unwrap_or(0.5);
                println!("bench compare portrait kept y={y:.2} of {:.2}", down.get());
                if !near(y, down.get()) || near(y, 0.5) {
                    eprintln!("bench compare: a pan across put the portrait back in the middle");
                    std::process::exit(1);
                }
                if shot != Path::new("1") && !super::shot(&window.window, &shot) {
                    return false;
                }
                // Stars the candidate does not hold yet, as a write of what it holds is none.
                let Some(candidate) = compare.active_item() else {
                    fail("compare", "compare has no candidate");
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
                let (writes, win, rel) = (
                    window.writes.clone(),
                    window.window.downgrade(),
                    candidate.rel(),
                );
                let weak = Rc::downgrade(window);
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    let rating = sidecar::read(&root.join(&rel)).unwrap_or_default().rating;
                    println!("bench compare rated {rel} rating={}", rating.unwrap_or(0));
                    if rating != Some(stars) {
                        eprintln!("bench compare: the sidecar holds no {stars} stars");
                        std::process::exit(1);
                    }
                    if let Some(window) = weak.upgrade() {
                        follows(&window, &root).await;
                        zoomed_out(&window, &root).await;
                    }
                    quit(&win);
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

/// Compare opened on one photo of the grid steps through the grid's photos as it lists them again:
/// a photo of the folder removed meanwhile leaves them. Prints `bench compare followed
/// pool=<n>-><m>`, exiting 1 where it stayed.
async fn follows(window: &Rc<Window>, root: &Path) {
    let (Some(grid), Some(compare)) = (window.grid(), window.compare.borrow().clone()) else {
        fail("compare", "no grid or compare");
    };
    let Some(item) = grid.items().find(|i| i.rel() == LANDSCAPE) else {
        fail("compare", "the grid does not list the landscape photo");
    };
    window.grid_with(Some(&item));
    crate::compare::open(window);
    let before = compare.pool_rels();
    let shown: Vec<String> = compare.shown().iter().map(Item::rel).collect();
    let gone = before
        .iter()
        .rev()
        .find(|rel| !shown.contains(rel) && rel.ends_with(".JPG"));
    let Some(gone) = gone.cloned() else {
        fail("compare", "compare steps through no third photo");
    };
    if std::fs::remove_file(root.join(&gone)).is_err() {
        fail("compare", "cannot remove a photo");
    }
    let win = window.window.downgrade();
    let why = "compare kept stepping through a photo the grid no longer listed";
    let after = soon(&win, 10, "compare", why, || {
        let pool = compare.pool_rels();
        (!pool.contains(&gone)).then_some(pool.len())
    })
    .await;
    println!("bench compare followed pool={}->{after}", before.len());
}

/// A photo that fits its view only below a tenth, of one flat colour, beside a small one: zoomed
/// out as far as it goes in compare, the tall one is fitted whole and the small one stands at a
/// tenth in the middle of its view, and the loupe steps the tall one to a tenth and back to its
/// fit. Prints `bench compare zoomed-out tall=<w>x<h> small=<w>x<h>` and `bench compare
/// zoomed-out loupe=<w>x<h> back=<w>x<h>`.
async fn zoomed_out(window: &Rc<Window>, root: &Path) {
    const TALL: &str = "Tall/TALL.JPG";
    let (Some(grid), Some(compare)) = (window.grid(), window.compare.borrow().clone()) else {
        fail("compare", "no grid or compare");
    };
    let flat = image::RgbImage::from_pixel(400, 12_000, image::Rgb([90, 120, 150]));
    let written = std::fs::create_dir_all(root.join("Tall"))
        .map_err(image::ImageError::from)
        .and_then(|()| flat.save(root.join(TALL)));
    written.unwrap_or_else(|e| fail("compare", &format!("cannot write {TALL}: {e}")));
    let win = window.window.downgrade();
    window.grid_with(None);
    let item = |rel: &str| grid.items().find(|i| i.rel() == rel);
    let why = "the grid never listed the tall photo";
    let pair = || Some([item(TALL)?, item(LANDSCAPE)?]);
    let pair = soon(&win, 10, "compare", why, pair).await;
    grid.select_items(&pair);
    crate::compare::open(window);
    let views = pair.each_ref().map(|item| {
        let views = compare.viewers().into_iter();
        let mut views = views.filter(|v| v.item().as_ref() == Some(item));
        views
            .next()
            .unwrap_or_else(|| fail("compare", "compare shows other photos"))
    });
    let why = "compare never showed the tall photo and the small one";
    let shown = || views.iter().all(|v| v.zoom_now().is_some()).then_some(());
    soon(&win, 10, "compare", why, shown).await;
    let none = gdk::ModifierType::empty();
    compare.set_zoom(Some(1.0));
    // From 100 % past a tenth.
    for _ in 0..12 {
        compare.press(gdk::Key::minus, none);
    }
    // Where `view` draws its photo: at `zoom` of its file, whose size is `full`, in the middle
    // where the view is larger.
    let near = |a: f64, b: f64| (a - b).abs() < 1.0;
    let drawn = |view: &crate::viewer::Viewer, full: (f64, f64), zoom: Option<f64>| {
        let ([(x, y), (w, h)], (rw, rh)) = (view.placed()?, view.room());
        let whole = near(h, rh) && near(w, rh * full.0 / full.1);
        let at = |zoom: f64| near(w, full.0 * zoom) && near(h, full.1 * zoom);
        let sized = zoom.map_or(whole, at);
        let middle = near(x + w / 2.0, rw / 2.0) && (h > rh || near(y + h / 2.0, rh / 2.0));
        (view.zoom() == Some(zoom) && w > 0.0 && sized && middle).then(|| format!("{w:.0}x{h:.0}"))
    };
    let (tall, small) = ((400.0, 12_000.0), (600.0, 400.0));
    let why =
        "compare zoomed out does not show the tall photo whole beside the small one at a tenth";
    let both = || {
        Some((
            drawn(views[0], tall, None)?,
            drawn(views[1], small, Some(0.1))?,
        ))
    };
    let (w, h) = soon(&win, 10, "compare", why, both).await;
    println!("bench compare zoomed-out tall={w} small={h}");
    let Some((at, loupe)) = grid.store.find(&pair[0]).zip(window.loupe()) else {
        fail("compare", "no loupe, or the grid lost the tall photo");
    };
    window.open_loupe(at);
    let viewer = loupe.viewer();
    let mut said = Vec::new();
    for (key, zoom, why) in [
        (None, None, "the loupe never showed the tall photo whole"),
        (
            Some(gdk::Key::plus),
            Some(0.1),
            "the loupe never drew the tall photo at a tenth",
        ),
        (
            Some(gdk::Key::minus),
            None,
            "a zoom out in the loupe never fitted the tall photo",
        ),
    ] {
        if let Some(key) = key {
            loupe.press(key);
        }
        said.push(soon(&win, 10, "compare", why, || drawn(viewer, tall, zoom)).await);
    }
    println!(
        "bench compare zoomed-out loupe={} back={}",
        said[1], said[2]
    );
}

/// Survey the first six images, print the layout and the time to the first frame with every
/// photo painted, then drop the active one and print how many are left, then drop three more and
/// print the longest side of the photos decoded before and after, as the tiles grow.
pub fn survey(window: &Rc<Window>) {
    let opened: Cell<Option<Instant>> = Cell::new(None);
    let dropped = Cell::new(false);
    let sized: Cell<Option<u32>> = Cell::new(None);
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
        if let Some(first) = sized.get() {
            // Grown with two tiles left, each decoded again at its larger size.
            let grown = survey.longest();
            if grown <= first {
                window.window.queue_draw();
                return false;
            }
            println!("bench survey sized first={first} grown={grown}");
            return true;
        }
        if dropped.get() {
            let selected = grid.selected().len();
            println!("bench survey dropped count={tiles} selected={selected}");
            if tiles != 5 || selected != 5 {
                eprintln!("bench survey: the dropped photo stayed");
                std::process::exit(1);
            }
            sized.set(Some(survey.longest()));
            for _ in 0..3 {
                survey.press(gdk::Key::slash);
            }
            window.window.queue_draw();
            return false;
        }
        if painted < tiles {
            window.window.queue_draw();
            return false;
        }
        println!(
            "bench survey layout {rows}x{columns} tile={w}x{h} painted {:.1}",
            ms(at)
        );
        survey.press(gdk::Key::slash);
        dropped.set(true);
        window.window.queue_draw();
        false
    });
}

/// What the duplicates and quality views hide, as it acts on the grid's selection.
const OFF_THE_GRID: &[&str] = &["survey", "slideshow", "geotag", "batch"];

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

/// Fail unless one menu is open, on `item` as the current photo, with the `win.` actions
/// `hidden` names hidden from it.
fn one_menu_on(window: &Window, item: &Item, view: &str, hidden: &[&str]) {
    let open = menus(window);
    let current: Vec<String> = window.current().iter().map(Item::rel).collect();
    println!(
        "bench menu {view} menus={open} current={}",
        current.join(",")
    );
    if open != 1 || current != [item.rel()] {
        fail("menu", &format!("{view} opened no menu on {}", item.rel()));
    }
    let shown = (hidden.iter())
        .find(|name| (window.window.lookup_action(name)).is_some_and(|a| a.is_enabled()));
    if let Some(name) = shown {
        fail("menu", &format!("{view}'s menu offers win.{name}"));
    }
}

/// `VIOLETEAR_BENCH_MENU`: the photo menu by real input through `build-aux/xtest.py`, as Menu in
/// the grid and a right click on its card's padding, a right click on compare's select, which makes it the active side and whose Open
/// shows it in the loupe with compare left open, Shift+F10 in survey, Menu in the duplicates of a
/// photo copied for them and Menu on a map marker, each pressed a second time with the menu open
/// to see it opens no second one.
pub fn menu(window: &Rc<Window>) {
    /// The photo the drill copies, and its copy.
    const SOURCE: &str = "2025/2025-08 Alps/IMG_0105.JPG";
    const COPY: &str = "2025/2025-08 Alps/IMG_0105-copy.JPG";
    const BLURRED: &str = "2025/2025-08 Alps/IMG_0105-blurred.jpg";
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
            fail("menu", "no grid, compare, survey or loupe");
        };
        // The grid's photo, by Menu with the photos holding the keyboard.
        grid.select_images(1);
        grid.view.grab_focus();
        xtest("move 700 120; focus; key Menu; sleep 0.4; key Menu; sleep 0.3").await;
        let Some(first) = grid.selected().first().cloned() else {
            fail("menu", "the grid selected no photo");
        };
        one_menu_on(&window, &first, "grid", &[]);
        xtest("key Escape; sleep 0.3").await;
        // The same photo by a right click on its card beside the photo, its padding.
        let card = std::iter::successors(grid.view.first_child(), |c| c.next_sibling())
            .find(|c| c.state_flags().contains(gtk::StateFlags::SELECTED));
        let Some(bounds) = card.and_then(|c| c.compute_bounds(&window.window)) else {
            fail("menu", "the grid shows no selected card");
        };
        let (sx, sy) = window.window.surface_transform();
        xtest(&format!(
            "move {:.0} {:.0}; down 3; up 3; sleep 0.4",
            f64::from(bounds.x()) + 2.0 + sx,
            f64::from(bounds.y() + bounds.height() / 2.0) + sy
        ))
        .await;
        one_menu_on(&window, &first, "grid-card", &[]);
        xtest("key Escape; sleep 0.3").await;
        // Compare's select, the side not active, by a right click.
        grid.select_images(2);
        crate::compare::open(&window);
        soon(&win, 10, "menu", NEVER, || {
            compare
                .sides()
                .iter()
                .all(|(z, _)| z.is_some())
                .then_some(())
        })
        .await;
        let (side, select) = compare.select_side();
        let Some(select) = select else {
            fail("menu", "compare shows no select");
        };
        // Shift+Left and Shift+Right make the left or the right side active, and Tab takes the
        // keyboard on through compare's buttons and out of it, the active side kept.
        soon(&win, 10, "menu", NEVER, || {
            compare.page.has_focus().then_some(())
        })
        .await;
        xtest("key shift+Left; sleep 0.2").await;
        let left = compare.active_item().as_ref() == Some(&select);
        xtest("key shift+Right; sleep 0.2").await;
        let right = compare.active_item().is_some_and(|i| i != select);
        let in_compare = || {
            gtk::prelude::GtkWindowExt::focus(&window.window)
                .is_some_and(|w| w == compare.page || w.is_ancestor(&compare.page))
        };
        let mut tabs = 0;
        while in_compare() && tabs < 8 {
            xtest("key Tab; sleep 0.1").await;
            tabs += 1;
        }
        let kept = compare.active_item().is_some_and(|i| i != select);
        println!("bench menu compare-keys left={left} right={right} tabs-out={tabs} kept={kept}");
        if !(left && right && kept) || in_compare() {
            fail(
                "menu",
                "Shift+Left, Shift+Right or Tab did not do their part in compare",
            );
        }
        let Some(bounds) = side.compute_bounds(&window.window) else {
            fail("menu", "the select's side is not laid out");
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
        one_menu_on(&window, &select, "compare", &["compare", "geotag", "batch"]);
        // Survey takes compare's two photos, where the loupe's one hides it.
        if !(window.window.lookup_action("survey")).is_some_and(|a| a.is_enabled()) {
            fail("menu", "compare's menu hides win.survey");
        }
        // Its Open, the menu's first item, which has the keyboard as it opens.
        xtest("key Return; sleep 0.4").await;
        soon(&win, 10, "menu", NEVER, || {
            let shown = loupe.item().is_some_and(|i| i == select);
            (shown && window.front() == crate::views::Front::Loupe).then_some(())
        })
        .await;
        let kept = compare.page.parent().is_some();
        println!("bench menu opened {} compare-kept={kept}", select.rel());
        if !kept {
            fail("menu", "Open closed compare");
        }
        // The loupe's photo, zoomed past its view, by a right click that must leave it where it
        // was, and by Menu.
        let viewer = loupe.viewer().clone();
        loupe.set_zoom(Some(3.0));
        let view = soon(&win, 10, "menu", NEVER, || {
            let view = viewer.view();
            view.1.iter().all(Option::is_some).then_some(view)
        })
        .await;
        let Some((x, y)) = viewer.spot((0.5, 0.5)) else {
            fail("menu", "the loupe is not laid out");
        };
        let (sx, sy) = window.window.surface_transform();
        xtest(&format!(
            "move {:.0} {:.0}; down 3; up 3; sleep 0.4; key Menu; sleep 0.3",
            x + sx,
            y + sy
        ))
        .await;
        // Survey too, as the loupe shows one photo whatever the grid selects.
        let loupe_hides = &["open-photo", "geotag", "batch", "survey"];
        one_menu_on(&window, &select, "loupe-click", loupe_hides);
        xtest("key Escape; sleep 0.3").await;
        if viewer.view() != view {
            fail("menu", "a right click moved the loupe's photo");
        }
        xtest("key Menu; sleep 0.4; key Menu; sleep 0.3").await;
        one_menu_on(&window, &select, "loupe-key", loupe_hides);
        xtest("key Escape; sleep 0.3").await;
        // Survey's active photo, by Shift+F10 with survey holding the keyboard.
        grid.select_images(3);
        crate::survey::open(&window);
        soon(&win, 10, "menu", NEVER, || {
            let front = window.front() == crate::views::Front::Survey;
            (front && survey.page.has_focus()).then_some(())
        })
        .await;
        xtest("key shift+F10; sleep 0.4; key shift+F10; sleep 0.3").await;
        let Some(active) = survey.active_item() else {
            fail("menu", "survey has no active photo");
        };
        one_menu_on(&window, &active, "survey", &["survey"]);
        xtest("key Escape; sleep 0.3").await;
        // The duplicates' active photo, by Menu with their tab holding the keyboard.
        if let Err(e) = std::fs::copy(root.join(SOURCE), root.join(COPY)) {
            fail("menu", &format!("cannot copy {SOURCE}: {e}"));
        }
        soon(&win, 10, "menu", NEVER, || heard_of(COPY).then_some(())).await;
        let Some(groups) = window.groups.borrow().clone() else {
            fail("menu", "no duplicates tab");
        };
        window.find_groups(crate::groups::Find::Duplicates);
        soon(&win, 10, "menu", NEVER, || {
            let listed = groups.listed().is_some_and(|g| !g.is_empty());
            (listed && groups.page.has_focus()).then_some(())
        })
        .await;
        xtest("key Menu; sleep 0.4; key Menu; sleep 0.3").await;
        let Some(active) = groups.active_item() else {
            fail("menu", "the duplicates have no active photo");
        };
        one_menu_on(&window, &active, "duplicates", OFF_THE_GRID);
        xtest("key Escape; sleep 0.3").await;
        // The quality view's suspect, a blurred copy once the analysis pass has measured it, by
        // Menu with the suspects holding the keyboard.
        let blurred = (image::open(root.join(SOURCE)))
            .and_then(|photo| photo.blur(3.0).save(root.join(BLURRED)));
        if let Err(e) = blurred {
            fail("menu", &format!("cannot blur {SOURCE}: {e}"));
        }
        until(&win, || measured(&window, &[BLURRED]).then_some(())).await;
        let Some(quality) = window.quality.borrow().clone() else {
            fail("menu", "no quality tab");
        };
        window.find_suspects();
        let suspects = soon(&win, 10, "menu", NEVER, || {
            quality.listed().filter(|s| !s.is_empty())
        })
        .await;
        xtest("sleep 0.3; key Menu; sleep 0.4; key Menu; sleep 0.3").await;
        let Some(suspect) = (quality.selected().into_iter()).find(|i| i.rel() == BLURRED) else {
            let listed: Vec<String> = suspects.into_iter().map(|(rel, _)| rel).collect();
            fail(
                "menu",
                &format!("no blurred suspect selected among {}", listed.join(",")),
            );
        };
        one_menu_on(&window, &suspect, "quality", OFF_THE_GRID);
        xtest("key Escape; sleep 0.3").await;
        // A marker of the map, with none of the grid's photos selected, by Menu on the marker.
        let Some(map) = crate::map::open_with(&window) else {
            fail("menu", "no map");
        };
        let marker = soon(&win, 10, "menu", NEVER, || {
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
        // From an idle, which runs after those that give the map the keyboard as it opens.
        let (grabbed, focused) = futures_channel::oneshot::channel();
        let held = marker.clone();
        glib::idle_add_local_once(move || {
            held.grab_focus();
            let _ = grabbed.send(());
        });
        let _ = focused.await;
        xtest("key Menu; sleep 0.4; key Menu; sleep 0.3").await;
        let (open, current) = (menus(&window), window.current().len());
        println!("bench menu map menus={open} current={current}");
        if open != 1 || current == 0 {
            // Where the keyboard went, and whether a layout took the marker away meanwhile.
            let focus = gtk::prelude::GtkWindowExt::focus(&window.window).map(|f| f.type_().name());
            let kept = if marker.parent().is_some() {
                "kept"
            } else {
                "lost"
            };
            let why = format!("Menu on a marker opened no menu, focus {focus:?}, marker {kept}");
            fail("menu", &why);
        }
        xtest("key Escape; sleep 0.3").await;
        println!("bench menu done");
        quit(&win);
    });
}

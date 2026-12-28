//! `VIOLETEAR_BENCH_SURVEY_FOLLOW`: survey following the grid's selection and holding only the
//! photos it shows, with the outline around each photo as it is drawn, its active tile and
//! compare's candidate following a cull with Auto Advance, and compare's Survey taking the photos
//! compare shows.

use super::{fail, quit, ready, soon};
use crate::item::Item;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// The generated photo turned upright by its EXIF, and a landscape one beside it.
const PORTRAIT: &str = "2025/2025-08 Alps/IMG_0104.JPG";
const LANDSCAPE: &str = "2025/2025-08 Alps/IMG_0105.JPG";

/// Survey the first six images and print `bench survey-follow opened tiles=6 held=6 hugged=6`,
/// `hugged` counting the photos whose frame, the outline's, is as large as the photo is drawn.
/// Drop the active one by `/` (`dropped tiles=5 held=5`), select three in the grid while survey
/// is in front (`followed tiles=3 held=3`), and four with the grid in front, bringing survey back
/// (`came-back tiles=4 was=3`), and rates with Auto Advance on ([`advanced`]). Then it compares
/// three photos selected, rates the candidate with Auto Advance on and surveys compare's photos
/// through its Survey (`from-compare advanced=true tiles=2 selected=3`). Last it surveys
/// [`PORTRAIT`] beside [`LANDSCAPE`], selected in the
/// grid, and prints `bench survey-follow pair hugged=2`, with a picture of each survey at `shot`
/// and `<shot>.pair.png` unless that is `1`, moves survey into a pane of its own, selects three
/// in the grid and brings survey back (`apart tiles=3 held=3`). It exits 1 where survey holds a
/// photo it does not show, misses a change of the selection or outlines a photo's slot.
pub fn follow(window: &Rc<Window>, shot: PathBuf) {
    let win = window.window.downgrade();
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        let window = soon(
            &win,
            30,
            "survey-follow",
            "the library never walked",
            || {
                weak.upgrade()
                    .filter(|w| ready(w, 6, "survey-follow").is_some())
            },
        )
        .await;
        let (Some(grid), Some(survey)) = (window.grid(), window.survey.borrow().clone()) else {
            fail("survey-follow", "no grid or survey");
        };
        // Painted, as each photo's frame takes its size once it is laid out with its photo.
        let laid = async |n: usize, what: &str| {
            soon(&win, 10, "survey-follow", what, || {
                let (items, _, held, hugged) = survey.state();
                let (_, painted, tiles) = survey.laid();
                (tiles == n && painted == n && hugged == n).then_some((items, held))
            })
            .await
        };
        let says = |line: &str, tiles: usize, held: usize| {
            println!("bench survey-follow {line}");
            if held != tiles {
                fail("survey-follow", "survey holds a photo it does not show");
            }
        };

        grid.select_images(6);
        crate::survey::open(&window);
        let (_, held) = laid(6, "six photos never painted with their outline").await;
        says(&format!("opened tiles=6 held={held} hugged=6"), 6, held);
        picture(&window, &shot, "png").await;

        survey.press(gtk::gdk::Key::slash);
        let (_, held) = laid(5, "the dropped photo stayed").await;
        says(&format!("dropped tiles=5 held={held}"), 5, held);

        grid.select_images(3);
        let (_, held) = laid(3, "survey in front did not follow the selection").await;
        says(&format!("followed tiles=3 held={held}"), 3, held);

        window.grid_with(None);
        grid.select_images(4);
        let was = survey.state().0.len();
        window.bring_child(&survey.page);
        let (_, held) = laid(4, "survey brought back did not follow the selection").await;
        says(&format!("came-back tiles=4 was={was} held={held}"), 4, held);
        advanced(&window, &survey);

        // Compare of three photos selected, which steps its candidate on after a rating with Auto
        // Advance, and whose Survey takes the two photos it shows.
        window.grid_with(None);
        grid.select_images(3);
        let selected = grid.selected();
        crate::compare::open(&window);
        let Some(compare) = window.compare.borrow().clone() else {
            fail("survey-follow", "no compare");
        };
        window.shell.config.borrow_mut().auto_advance = true;
        compare.press(gtk::gdk::Key::_4, gtk::gdk::ModifierType::empty());
        window.shell.config.borrow_mut().auto_advance = false;
        let shown = compare.shown();
        let advanced = shown == [selected[0].clone(), selected[2].clone()];
        gtk::gio::prelude::ActionGroupExt::activate_action(&window.window, "survey", None);
        let (items, held) = laid(2, "Survey from compare's menu never painted").await;
        println!(
            "bench survey-follow from-compare advanced={advanced} tiles={} selected={} held={held}",
            items.len(),
            grid.selected().len()
        );
        if !advanced || items != shown {
            fail(
                "survey-follow",
                "compare did not step on, or its Survey took other photos than it shows",
            );
        }

        // The pair alone selected in the grid, then survey brought back.
        window.grid_with(None);
        grid.select_images(usize::MAX);
        let pair = [PORTRAIT, LANDSCAPE];
        for item in grid.items().filter(|i| !pair.contains(&i.rel().as_str())) {
            grid.deselect(&item);
        }
        window.bring_child(&survey.page);
        let (items, held) = laid(2, "the portrait and the landscape never painted").await;
        let rels: Vec<String> = items.iter().map(Item::rel).collect();
        if rels.len() != 2 || !pair.iter().all(|p| rels.iter().any(|r| r == p)) {
            fail("survey-follow", "survey does not show the pair selected");
        }
        says(&format!("pair hugged=2 held={held}"), 2, held);
        picture(&window, &shot, "pair.png").await;

        // Survey in a pane of its own, whose tab in front stays the same.
        let _ =
            gtk::prelude::WidgetExt::activate_action(&window.window, "win.move-tab-right", None);
        soon(
            &win,
            10,
            "survey-follow",
            "survey never moved into a pane of its own",
            || (window.splits.borrow().len() == 2).then_some(()),
        )
        .await;
        window.grid_with(None);
        grid.select_images(3);
        window.bring_child(&survey.page);
        let (_, held) = laid(
            3,
            "survey in a pane of its own did not follow the selection",
        )
        .await;
        says(&format!("apart tiles=3 held={held}"), 3, held);
        quit(&win);
    });
}

/// With Auto Advance on, a rating on the first tile moves the active tile to the second, and one
/// on the last leaves it there. Prints `bench survey-follow advanced to=1 rated=3 last=<n>`.
fn advanced(window: &Window, survey: &crate::survey::Survey) {
    window.shell.config.borrow_mut().auto_advance = true;
    let key = |key: gtk::gdk::Key| survey.press(key);
    let (items, n) = (survey.state().0, survey.state().0.len());
    for _ in 0..n {
        key(gtk::gdk::Key::Left);
    }
    key(gtk::gdk::Key::_3);
    let (to, rated) = (survey.state().1, items[0].photo().meta.rating);
    for _ in 0..n {
        key(gtk::gdk::Key::Right);
    }
    key(gtk::gdk::Key::_2);
    let last = survey.state().1;
    window.shell.config.borrow_mut().auto_advance = false;
    println!(
        "bench survey-follow advanced to={to} rated={} last={last}",
        rated.unwrap_or_default()
    );
    if to != 1 || rated != Some(3) || last != n - 1 {
        fail(
            "survey-follow",
            "a rating with Auto Advance did not move to the next tile",
        );
    }
}

/// A picture of the window at `shot` with `extension`, unless `shot` is `1`.
async fn picture(window: &Window, shot: &Path, extension: &str) {
    if shot == Path::new("1") {
        return;
    }
    let shot = shot.with_extension(extension);
    glib::timeout_future(Duration::from_millis(100)).await;
    while !super::shot(&window.window, &shot) {
        glib::timeout_future(Duration::from_millis(50)).await;
    }
}

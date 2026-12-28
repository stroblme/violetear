//! The split view drill, `VIOLETEAR_BENCH_SPLIT`, which turns the split view on by `Y`, drags its
//! divider and taps and holds `\` through `build-aux/xtest.py`, as real keys and a real drag.

use super::edit::open_large;
use super::loupe::xtest;
use super::tree::next_frame;
use super::{fail, quit, soon, until};
use crate::decodes::Shown;
use crate::loupe::Loupe;
use crate::window::Window;
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// `VIOLETEAR_BENCH_SPLIT`: opens the large photo with the Edit pane in front, scrolls over its
/// controls (`sidebar::scroll`) and presses `Y`, then prints `bench split unedited toggle=hidden
/// y=off edited=true` once raising its exposure a stop has shown the header's Before and After,
/// with a picture of the header without it at `<shot>.unedited.png` and with it at
/// `<shot>.edited.png` unless `shot` is `1`, `bench split pair greyed=true` where Undo and Redo
/// stood there greyed before that edit, and presses `Y` again, then prints `bench split on
/// left=<before>-><after> right=<before>-><after> header=<toggle>`, each side's mean level at a
/// quarter and three quarters across, once the left shows the original, darker, and the right the
/// edit as it was. It drags the divider a quarter of the photo to the right, `bench split dragged
/// at=<fraction>`, with a picture at `shot` unless it is `1`, taps `\` twice and holds it, `bench
/// split held frames=<n>`, how many frames the window drew in a second of that, 5 at most, and
/// `bench split backslash tap=on,off hold=on,off`, what each showed during and after, and last clicks the header's Before and
/// After twice and goes back to the grid, `bench split header clicks=off,on grid=hidden`, and
/// opens another photo ([`slow_step`]). It exits 1 otherwise.
pub fn split(window: &Rc<Window>, shot: Option<PathBuf>) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let window = until(&win, || weak.upgrade().filter(open_large)).await;
        let why = "the Edit pane never took the loupe's photo";
        let loupe = soon(&win, 10, "split", why, || {
            let loupe = window.loupe()?;
            (window.edit.item().is_some() && loupe.page.is_mapped()).then_some(loupe)
        })
        .await;
        super::sidebar::scroll(&window).await;
        // Nothing to compare yet: the header shows no Before and After, and `Y` does nothing.
        loupe.page.grab_focus();
        xtest("move 700 400; focus; key y; sleep 0.3").await;
        let toggle = &window.before_after;
        let unedited = format!(
            "toggle={} y={}",
            if toggle.is_visible() {
                "shown"
            } else {
                "hidden"
            },
            if loupe.split_on() { "on" } else { "off" }
        );
        if let Some(path) = &shot {
            next_frame(&window).await;
            super::shot(&window.window, &path.with_extension("unedited.png"));
        }
        let greyed = [&window.undo, &window.redo].map(|b| b.is_visible() && !b.is_sensitive());
        window.edit.change("exposure", |p| p.exposure = 1.0);
        window.edit.end_step();
        let edit = rendered(&win, &loupe).await;
        println!("bench split pair greyed={}", greyed == [true; 2]);
        if greyed != [true; 2] {
            fail(
                "split",
                "Undo and Redo came with the first edit, which moves the header under a drag",
            );
        }
        if let Some(path) = &shot {
            next_frame(&window).await;
            super::shot(&window.window, &path.with_extension("edited.png"));
        }
        println!(
            "bench split unedited {unedited} edited={}",
            toggle.is_visible()
        );
        if unedited != "toggle=hidden y=off" || !toggle.is_visible() {
            fail(
                "split",
                "Before and After showed with nothing to compare, Y turned it on or an edit did not show it",
            );
        }
        xtest("key y").await;
        let why = "Y never turned the split view on";
        soon(&win, 10, "split", why, || loupe.split_on().then_some(())).await;
        let split = rendered(&win, &loupe).await;
        let header = toggle.is_visible() && toggle.is_active();
        println!(
            "bench split on left={:.0}->{:.0} right={:.0}->{:.0} header={header}",
            edit[0], split[0], edit[1], split[1]
        );
        if split[0] > edit[0] - 10.0 || (split[1] - edit[1]).abs() > 2.0 || !header {
            fail(
                "split",
                "the left did not show the original or the right not the edit",
            );
        }
        // The divider dragged a quarter of the photo to the right.
        let why = "the divider never showed";
        let (x, y, width) = soon(&win, 10, "split", why, || loupe.divider_point()).await;
        let to = x + width / 4.0;
        xtest(&format!("drag {x:.0} {y:.0} {to:.0} {y:.0}")).await;
        rendered(&win, &loupe).await;
        let at = loupe.split_at();
        println!("bench split dragged at={at:.2}");
        if (at - 0.75).abs() > 0.03 {
            fail("split", "the divider did not follow the drag");
        }
        if let Some(path) = &shot {
            glib::timeout_future(Duration::from_millis(300)).await;
            next_frame(&window).await;
            super::shot(&window.window, path);
        }
        // A tap of `\` turns the original on and another off, and a hold shows it while held.
        let mut seen = Vec::new();
        for steps in [
            "key backslash",
            "key backslash",
            "keydown backslash; sleep 0.9",
        ] {
            xtest(steps).await;
            seen.push(loupe.before());
        }
        // Held on, its repeats change nothing, so they draw nothing.
        let frames = Rc::new(Cell::new(0));
        let painted = frames.clone();
        let clock = window.window.frame_clock();
        let counts = (clock.as_ref())
            .map(|c| c.connect_after_paint(move |_| painted.set(painted.get() + 1)));
        glib::timeout_future(Duration::from_secs(1)).await;
        if let Some((clock, counts)) = clock.zip(counts) {
            clock.disconnect(counts);
        }
        println!("bench split held frames={}", frames.get());
        if frames.get() > 5 {
            fail(
                "split",
                "the repeats of a held \\ each drew the loupe again",
            );
        }
        xtest("keyup backslash").await;
        glib::timeout_future(Duration::from_millis(100)).await;
        seen.push(loupe.before());
        let said = |on: bool| if on { "on" } else { "off" };
        let said = format!(
            "tap={},{} hold={},{}",
            said(seen[0]),
            said(seen[1]),
            said(seen[2]),
            said(seen[3])
        );
        println!("bench split backslash {said}");
        if said != "tap=on,off hold=on,off" {
            fail("split", &said);
        }
        header_clicks(&window, &loupe).await;
        slow_step(&win, &window).await;
        quit(&win);
    });
}

/// Click the header's Before and After twice, which turns the split view off and on again as it
/// shows, and go back to the grid, which hides it.
async fn header_clicks(window: &Rc<Window>, loupe: &Rc<Loupe>) {
    let toggle = &window.before_after;
    let Some(at) = toggle.compute_bounds(&window.window).map(|b| b.center()) else {
        fail("split", "the header shows no Before and After");
    };
    let mut seen = Vec::new();
    for _ in 0..2 {
        xtest(&format!(
            "move {:.0} {:.0}; down; up; sleep 0.3",
            at.x(),
            at.y()
        ))
        .await;
        let on = loupe.split_on();
        seen.push(match on == toggle.is_active() {
            true => {
                if on {
                    "on"
                } else {
                    "off"
                }
            }
            false => "apart",
        });
    }
    loupe.page.grab_focus();
    xtest("move 700 400; key Escape; sleep 0.3").await;
    let grid = match toggle.is_visible() {
        true => "shown",
        false => "hidden",
    };
    let said = format!("clicks={} grid={grid}", seen.join(","));
    println!("bench split header {said}");
    if said != "clicks=off,on grid=hidden" {
        fail("split", &said);
    }
}

/// The header holds still while a photo opened from the grid is decoded, before the Edit pane
/// takes it: prints `bench split slow pair=shown`.
async fn slow_step(win: &glib::WeakRef<adw::ApplicationWindow>, window: &Rc<Window>) {
    crate::decodes::DELAY_MS.store(500, std::sync::atomic::Ordering::Relaxed);
    let jpeg = (window.grid()).and_then(|g| g.items().position(|i| i.rel().ends_with(".JPG")));
    window.open_loupe(jpeg.unwrap_or_default() as u32);
    if window.edit.item().is_some() {
        fail("split", "the Edit pane had the photo before its decode");
    }
    let mut shown = window.undo.is_visible();
    let why = "the Edit pane never took the photo decoded slowly";
    soon(win, 10, "split", why, || window.edit.item().map(drop)).await;
    shown &= window.undo.is_visible();
    crate::decodes::DELAY_MS.store(0, std::sync::atomic::Ordering::Relaxed);
    println!(
        "bench split slow pair={}",
        if shown { "shown" } else { "hidden" }
    );
    if !shown {
        fail("split", "Undo and Redo went from the header at a slow step");
    }
}

/// Each side's mean level, at a quarter and three quarters across the photo, once the render
/// asked for has landed.
async fn rendered(win: &glib::WeakRef<adw::ApplicationWindow>, loupe: &Loupe) -> [f64; 2] {
    let why = "the render asked for never landed";
    let texture = soon(win, 10, "split", why, || {
        let (asked, shown, _, _) = loupe.renders();
        let Some(Shown::Photo { texture, .. }) = loupe.viewer().shown() else {
            return None;
        };
        (shown >= asked && shown > 0).then_some(texture)
    })
    .await;
    let (w, h) = (texture.width() as usize, texture.height() as usize);
    let mut bytes = vec![0u8; w * h * 4];
    texture.download(&mut bytes, w * 4);
    let mean = |x: usize| {
        let sum: f64 = (0..h)
            .map(|y| {
                bytes[(y * w + x) * 4..][..3]
                    .iter()
                    .map(|&v| f64::from(v))
                    .sum::<f64>()
            })
            .sum();
        sum / (3 * h) as f64
    };
    [mean(w / 4), mean(3 * w / 4)]
}

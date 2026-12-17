//! The Camera tab's drill, `COLIBRI_BENCH_CAMERA`, on the camera crate's fake camera, which
//! reaches the app only through `camera::open_with` and never as a USB device.

use super::{after_paint, fail, ms, quit, ready, shot, soon, until};
use crate::window::Window;
use colibri_camera::Fake;
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

/// The generated photo the fake camera shoots.
const PHOTO: &str = "2025/2025-08 Alps/IMG_0105.JPG";
/// The template the drill names the shots by, which counts them from the first free number.
const TEMPLATE: &str = "tether_{seq:3}";
/// The names the shots take beside the `tether_001.JPG` the drill puts in the folder first: a shot
/// from the tab, one fired on the camera and a RAW+JPEG pair from the tab.
const NAMES: [&[&str]; 3] = [
    &["tether_002.JPG"],
    &["tether_003.JPG"],
    &["tether_004.JPG", "tether_004.ARW"],
];

/// `COLIBRI_BENCH_CAMERA`: connect the fake camera in the Camera tab, shoot from the tab, fire the
/// camera's own shutter and shoot a RAW+JPEG pair, printing where each landed, then wait for the
/// grid to list them and close the tab, which ends the session.
pub fn camera(window: &Rc<Window>, picture: Option<PathBuf>) {
    let started = Cell::new(false);
    after_paint(window, move |window| {
        let Some(root) = ready(window, 1, "camera") else {
            return false;
        };
        if !started.replace(true) {
            glib::spawn_future_local(drill(Rc::downgrade(window), root, picture.clone()));
        }
        false
    });
}

async fn drill(weak: std::rc::Weak<Window>, root: PathBuf, picture: Option<PathBuf>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let win = window.window.downgrade();
    let failed = |why: &str| -> ! { fail("camera", why) };
    let photo = std::fs::read(root.join(PHOTO)).unwrap_or_else(|e| failed(&e.to_string()));
    // The folder holds the template's first number, so the session's first shot takes the next.
    std::fs::write(root.join("tether_001.JPG"), &photo).unwrap_or_else(|e| failed(&e.to_string()));
    window.shell.update(|c| c.import_template = TEMPLATE.into());
    let fake = Fake::new(photo.clone());
    let asked = Instant::now();
    let camera = crate::camera::open_with(&window, Box::new(fake.clone()))
        .unwrap_or_else(|| failed("the library offers no Camera tab"));
    let never = "the fake camera never connected";
    soon(&win, 10, "camera", never, || camera.ready().then_some(())).await;
    println!("bench camera connected {:.0}", ms(asked));
    let landed = |n: usize| {
        let camera = camera.clone();
        move || (camera.paths.borrow().len() >= n).then_some(())
    };
    // As the tab's button and F12 do.
    let shoot = || WidgetExt::activate_action(&window.window, "win.shoot", None);
    shoot().unwrap_or_else(|_| failed("Shoot was not offered"));
    soon(
        &win,
        10,
        "camera",
        "the shot from the tab never landed",
        landed(1),
    )
    .await;
    fake.press();
    let never = "the shot fired on the camera never landed";
    soon(&win, 10, "camera", never, landed(2)).await;
    if let Some(picture) = &picture {
        until(&win, || camera.shown().then_some(())).await;
        until(&win, || shot(&window.window, picture).then_some(())).await;
    }
    fake.raw(true);
    shoot().unwrap_or_else(|_| failed("Shoot was not offered"));
    soon(
        &win,
        10,
        "camera",
        "the RAW+JPEG pair never landed",
        landed(3),
    )
    .await;
    let rel = |path: &PathBuf| {
        path.strip_prefix(&root)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    let names: Vec<Vec<String>> = (camera.paths.borrow().iter())
        .map(|shot| shot.iter().map(rel).collect())
        .collect();
    for (said, names) in ["shot", "fired", "pair"].iter().zip(&names) {
        println!("bench camera {said} {}", names.join(","));
    }
    if names != NAMES.map(|n| n.iter().map(|n| n.to_string()).collect::<Vec<_>>()) {
        failed("the shots took other names");
    }
    let jpegs = NAMES.iter().map(|shot| root.join(shot[0]));
    if !jpegs
        .into_iter()
        .all(|jpeg| std::fs::read(jpeg).is_ok_and(|b| b == photo))
    {
        failed("a shot's file does not hold what the camera sent");
    }
    if fake.early() > 0 {
        failed("a shot was read before the camera counted it");
    }
    // The watcher brings them into the library as any new photo, though the grid stacks them as
    // a burst under `tether_001.JPG`, since the fake camera's shots share their capture time.
    let listed = || {
        let photos = window
            .library()?
            .photos("", &colibri_core::Query::default())
            .ok()?;
        let indexed: Vec<String> = photos.into_iter().map(|p| p.rel).collect();
        (NAMES.iter().flat_map(|shot| shot.iter()))
            .all(|name| indexed.iter().any(|rel| rel == name))
            .then_some(())
    };
    soon(
        &win,
        10,
        "camera",
        "the library never listed the shots",
        listed,
    )
    .await;
    println!("bench camera listed shots={}", NAMES.len());
    // Closing the tab ends the session on its own thread.
    window.tabs.close_page(&window.tabs.page(&camera.page));
    let closed = || {
        let close = [0x03, 0x10];
        (fake.sent().iter())
            .any(|c| c.get(6..8) == Some(&close[..]))
            .then_some(())
    };
    let never = "closing the tab never closed the camera's session";
    soon(&win, 10, "camera", never, closed).await;
    println!("bench camera closed session=closed");
    quit(&win);
}

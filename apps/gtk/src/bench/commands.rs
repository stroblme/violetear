//! The drills of the window's commands, `COLIBRI_BENCH_PALETTE` and `COLIBRI_BENCH_UNDO`, which
//! drive the palette and the window's history through their own code. Both write, so both refuse
//! a library outside `/tmp`.

use super::WALKED;
use super::dialogs::{only_in_tmp, poll};
use super::grid::soon_in;
use super::loupe::xtest;
use crate::palette::{self, Mode, Palette};
use crate::window::Window;
use adw::prelude::*;
use colibri_core::{Query, sidecar};
use gtk::{gdk, glib};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Instant;

/// The library's root once its walk has landed with photos in the grid.
fn ready(window: &Window, drill: &str) -> Option<PathBuf> {
    let grid = window.grid()?;
    if !WALKED.get() || grid.store.n_items() == 0 {
        return None;
    }
    let root = window.library()?.local()?.root().to_path_buf();
    only_in_tmp(drill, &root);
    Some(root)
}

/// Exit 1 saying `why`.
fn fail(drill: &str, why: &str) -> ! {
    eprintln!("bench {drill}: {why}");
    std::process::exit(1);
}

/// The first `n` rows of `palette`, comma-separated.
fn first(palette: &Palette, n: usize) -> String {
    palette
        .rows()
        .0
        .into_iter()
        .take(n)
        .collect::<Vec<_>>()
        .join(",")
}

/// Milliseconds since `since`.
fn ms(since: Instant) -> String {
    format!("{:.1}", since.elapsed().as_secs_f64() * 1000.0)
}

/// Note in `painted` the first frame after which `palette` shows rows, and with `listed` the
/// library's photos among them, from the frame clock of `window`.
fn on_painted(window: &Window, palette: &Rc<Palette>, listed: bool, painted: &Rc<Cell<bool>>) {
    let Some(clock) = window.window.frame_clock() else {
        fail("palette", "the window has no frame clock");
    };
    let (weak, painted) = (Rc::downgrade(palette), painted.clone());
    let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
    let held = handler.clone();
    let id = clock.connect_after_paint(move |clock| {
        let Some(palette) = Weak::upgrade(&weak) else {
            return;
        };
        let (rows, photos) = palette.rows();
        if !rows.is_empty() && (photos || !listed) {
            painted.set(true);
            if let Some(id) = held.take() {
                clock.disconnect(id);
            }
        }
    });
    handler.set(Some(id));
}

/// Open the palette on the commands and time its first rows, run 3 Stars through it on the grid's
/// photo, open it on the photos and time its first rows and the library's photos listed, then
/// open the photo a query finds, printing the rows each query shows.
pub fn palette(window: &Rc<Window>) {
    let (mut step, mut since) = (0, Instant::now());
    let painted: Rc<Cell<bool>> = Rc::default();
    let mut open: Option<Rc<Palette>> = None;
    let mut rated: Option<(String, u8)> = None;
    let done: Rc<Cell<bool>> = Rc::default();
    poll(window, move |window| {
        let Some(root) = ready(window, "palette") else {
            return false;
        };
        match step {
            0 => {
                let library = window
                    .library()
                    .map(|l| l.photos_under("", &Query::default()));
                let photos = library.and_then(Result::ok).map_or(0, |p| p.len());
                println!("bench palette library photos={photos}");
                since = Instant::now();
                let commands = palette::open(window, Mode::Commands);
                on_painted(window, &commands, false, &painted);
                open = Some(commands);
            }
            1 if painted.get() => {
                let Some(commands) = open.as_ref() else {
                    return false;
                };
                let n = commands.rows().0.len();
                println!("bench palette commands first-rows {} rows={n}", ms(since));
                commands.type_query("3 st");
            }
            2 => {
                let Some(commands) = open.as_ref().filter(|p| p.settled()) else {
                    return false;
                };
                println!(
                    "bench palette commands query=\"3 st\" {}",
                    first(commands, 3)
                );
                let Some(item) = window.current().first().cloned() else {
                    fail("palette", "the grid selects no photo");
                };
                rated = Some((item.rel(), 3));
                commands.enter();
            }
            // The dialog runs the command picked once it has closed.
            3 if window.window.visible_dialog().is_none() => {
                let (writes, done) = (window.writes.clone(), done.clone());
                glib::spawn_future_local(async move {
                    writes.run(|| ()).await;
                    done.set(true);
                });
            }
            4 if done.get() => {
                let Some((rel, stars)) = rated.clone() else {
                    return false;
                };
                let rating = sidecar::read(&root.join(&rel)).unwrap_or_default().rating;
                println!(
                    "bench palette ran \"3 Stars\" {rel} rating={}",
                    rating.unwrap_or(0)
                );
                if rating != Some(stars) {
                    fail("palette", "the command picked never reached the sidecar");
                }
                painted.set(false);
                since = Instant::now();
                let photos = palette::open(window, Mode::Photos);
                on_painted(window, &photos, true, &painted);
                open = Some(photos);
            }
            5 if painted.get() => {
                let Some(photos) = open.as_ref() else {
                    return false;
                };
                let n = photos.rows().0.len();
                println!(
                    "bench palette photos listed {} rows={n} first={}",
                    ms(since),
                    first(photos, 3)
                );
                photos.type_query("dscf0401");
            }
            6 => {
                let Some(photos) = open.as_ref().filter(|p| p.settled()) else {
                    return false;
                };
                println!("bench palette photos query=dscf0401 {}", first(photos, 3));
                photos.enter();
            }
            7 => {
                let shown = window.loupe().and_then(|l| l.item()).map(|i| i.rel());
                let Some(rel) = shown.filter(|rel| rel.ends_with("DSCF0401.JPG")) else {
                    return false;
                };
                println!("bench palette opened {rel}");
                return true;
            }
            _ => return false,
        }
        step += 1;
        window.window.queue_draw();
        false
    });
}

/// Rate the grid's photo through its culling key, then undo and redo it through the window's
/// history, printing the sidecar's stars each time, and fail unless they follow and Undo and Redo
/// show as they should. Then the Info pane's steps ([`info`]).
pub fn undo(window: &Rc<Window>) {
    let mut step = 0;
    let mut rated: Option<(String, Option<u8>, u8)> = None;
    let done: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    poll(window, move |window| {
        let Some(root) = ready(window, "undo") else {
            return false;
        };
        let stars = |rel: &str| sidecar::read(&root.join(rel)).unwrap_or_default().rating;
        let wait = |done: &Rc<Cell<bool>>| {
            done.set(false);
            let (writes, done) = (window.writes.clone(), done.clone());
            glib::spawn_future_local(async move {
                writes.run(|| ()).await;
                done.set(true);
            });
        };
        let buttons = || {
            let shown = |b: &gtk::Button| match (b.is_visible(), b.is_sensitive()) {
                (false, _) => "hidden",
                (true, true) => "on",
                (true, false) => "greyed",
            };
            format!("undo={} redo={}", shown(&window.undo), shown(&window.redo))
        };
        match step {
            0 => {
                let Some(item) = window.current().first().cloned() else {
                    fail("undo", "the grid selects no photo");
                };
                let before = item.meta().rating;
                let to = if before == Some(4) { 2 } else { 4 };
                println!("bench undo {} {}", item.rel(), buttons());
                let key = if to == 4 { gdk::Key::_4 } else { gdk::Key::_2 };
                crate::cull::key(
                    window,
                    std::slice::from_ref(&item),
                    key,
                    gdk::ModifierType::empty(),
                );
                rated = Some((item.rel(), before, to));
                wait(&done);
            }
            1..=3 if done.get() => {
                let Some((rel, before, to)) = rated.clone() else {
                    return false;
                };
                let now = stars(&rel);
                let (said, wanted, buttons_wanted) = match step {
                    1 => ("rated", Some(to), "undo=on redo=greyed"),
                    2 => ("undone", before, "undo=greyed redo=on"),
                    _ => ("redone", Some(to), "undo=on redo=greyed"),
                };
                println!(
                    "bench undo {said} {rel} rating={} {}",
                    now.unwrap_or(0),
                    buttons()
                );
                if now != wanted || buttons() != buttons_wanted {
                    fail("undo", &format!("the photo was not {said} as it should be"));
                }
                if step == 3 {
                    glib::spawn_future_local(info(Rc::downgrade(window), root));
                    step = 4;
                    return false;
                }
                let action = if step == 1 { "win.undo" } else { "win.redo" };
                let _ = WidgetExt::activate_action(&window.window, action, None);
                wait(&done);
            }
            _ => return false,
        }
        step += 1;
        false
    });
}

/// The undo drill's last steps, with the Info pane in front on the grid's first two photos: `5`
/// pressed on them shows as their stars, `bench undo info stars=5`, and a sidecar of the second
/// written beside colibri shows as stars they no longer share once the index has its news,
/// `bench undo info mixed=true`. Last Tab from the Tags entry passes the details' values, `bench
/// undo tab focus=<widget>`.
async fn info(window: Weak<Window>, root: PathBuf) {
    let Some((window, grid)) = window.upgrade().and_then(|w| w.grid().map(|g| (w, g))) else {
        return;
    };
    let win = window.window.downgrade();
    grid.select_first(2);
    window.show_sidebar();
    window.panes.set_visible_child_name("info");
    let items = window.current();
    crate::cull::key(&window, &items, gdk::Key::_5, gdk::ModifierType::empty());
    let stars = |n: Option<&str>| (window.info.stars().as_deref() == n).then_some(());
    let why = "the Info pane never showed the stars `5` gave";
    soon_in(&win, "undo", why, || stars(Some("5"))).await;
    println!("bench undo info stars=5");
    window.writes.run(|| ()).await;
    let second = &items[1];
    let meta = colibri_core::Meta {
        rating: Some(1),
        ..second.meta()
    };
    if let Err(e) = sidecar::write(&root.join(second.rel()), &meta) {
        fail("undo", &format!("cannot write the sidecar: {e}"));
    }
    let why = "the Info pane never followed the index's news of a sidecar";
    soon_in(&win, "undo", why, || stars(None)).await;
    println!("bench undo info mixed=true");
    xtest("move 140 600; focus").await;
    window.info.focus_tags();
    xtest("key Tab; sleep 0.2").await;
    let focus = gtk::prelude::GtkWindowExt::focus(&window.window);
    let name = (focus.as_ref()).map_or("none", |f| f.type_().name());
    println!("bench undo tab focus={name}");
    let row = (focus.as_ref()).and_then(|f| f.ancestor(adw::EntryRow::static_type()));
    let tags = row.and_downcast::<adw::EntryRow>();
    if tags.is_some_and(|row| row.title() == "Tags") {
        fail("undo", "Tab never left the Tags entry");
    }
    if focus.is_some_and(|f| f.is::<gtk::Label>()) {
        fail("undo", "Tab from the Tags entry stopped on a details value");
    }
    if let Some(app) = window.window.application() {
        app.quit();
    }
}

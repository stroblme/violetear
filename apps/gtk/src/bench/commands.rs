//! The drills of the window's commands, `VIOLETEAR_BENCH_PALETTE`, `VIOLETEAR_BENCH_UNDO` and
//! `VIOLETEAR_BENCH_RECENT`, which drive the palette and the window's history through their own
//! code. They write, so they refuse a library outside `/tmp`.

use super::dialogs::{heard_of, poll};
use super::loupe::xtest;
use super::sidebar::descendants;
use super::{fail, ms, quit, ready, soon};
use crate::item::Item;
use crate::palette::{self, Mode, Palette};
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Instant;
use violetear_core::{Query, sidecar};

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
        let Some(root) = ready(window, 1, "palette") else {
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
                println!(
                    "bench palette commands first-rows {:.1} rows={n}",
                    ms(since)
                );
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
                    "bench palette photos listed {:.1} rows={n} first={}",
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
                if !window.palette.listed() {
                    fail(
                        "palette",
                        "Go to Photo's list was dropped by its own rating's news",
                    );
                }
                // Rated from the loupe, whose sidecar write's news keeps the list.
                let Some(loupe) = window.loupe() else {
                    return false;
                };
                loupe.press(gdk::Key::_2);
                rated = Some((rel, 2));
                since = Instant::now();
            }
            8 => {
                let Some((rel, _)) = rated.clone() else {
                    return false;
                };
                let query = Query::parse("rating:2");
                let indexed = (window.library())
                    .and_then(|l| l.photos_under("", &query).ok())
                    .is_some_and(|p| p.iter().any(|p| p.rel == rel));
                // Its news reaches the window as the index has it, a burst settling after.
                if !indexed || since.elapsed() < std::time::Duration::from_millis(600) {
                    return false;
                }
                let kept = window.palette.listed();
                let copy = rel.replace("DSCF0401", "DSCF9401");
                if std::fs::copy(root.join(&rel), root.join(&copy)).is_err() {
                    fail("palette", "cannot copy the photo");
                }
                rated = Some((copy, 0));
                println!("bench palette rated kept={kept}");
                if !kept {
                    fail(
                        "palette",
                        "Go to Photo's list was dropped by a sidecar's news",
                    );
                }
            }
            9 => {
                let Some((copy, _)) = rated.clone() else {
                    return false;
                };
                if window.palette.listed() {
                    if heard_of(&copy) {
                        fail(
                            "palette",
                            "the news of a photo added kept Go to Photo's list",
                        );
                    }
                    return false;
                }
                println!("bench palette added dropped=true");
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
        let Some(root) = ready(window, 1, "undo") else {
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
/// written beside violetear shows as stars they no longer share once the index has its news,
/// `bench undo info mixed=true`. A Title, a Caption and a Copyright typed on the first photo are
/// its own once the second is selected, whose texts the entries then show, `bench undo info
/// typed=true`. A Copyright given to a photo with one in its EXIF and emptied again leaves that one
/// shown, `bench undo info copyright=<text>`. Last Tab from the Tags entry passes the details'
/// values, `bench undo tab focus=<widget>`.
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
    soon(&win, 5, "undo", why, || stars(Some("5"))).await;
    println!("bench undo info stars=5");
    window.writes.run(|| ()).await;
    let second = &items[1];
    let meta = violetear_core::Meta {
        rating: Some(1),
        ..second.meta()
    };
    if let Err(e) = sidecar::write(&root.join(second.rel()), &meta) {
        fail("undo", &format!("cannot write the sidecar: {e}"));
    }
    let why = "the Info pane never followed the index's news of a sidecar";
    soon(&win, 5, "undo", why, || stars(None)).await;
    println!("bench undo info mixed=true");
    // Another photo shows its own text also in the entry with the keyboard, what was typed there
    // is the last photo's, and news of the same photo leaves it to its typing.
    let typing = [
        ("Title", items[0].meta().title, gdk::Key::_3, "3"),
        ("Caption", items[0].meta().caption, gdk::Key::_4, "4"),
        ("Copyright", items[0].meta().copyright, gdk::Key::_2, "2"),
    ];
    // Without the keyboard, which `grid.select` would take.
    let pick = |at| {
        grid.view
            .model()
            .is_some_and(|all| all.select_item(at, true))
    };
    xtest("move 140 600; focus").await;
    let entry = |title: &str| {
        let rows = descendants(window.info.root.upcast_ref()).into_iter();
        let mut rows = rows.filter_map(|row| row.downcast::<adw::EntryRow>().ok());
        rows.find(|row| row.title() == title)
            .unwrap_or_else(|| fail("undo", &format!("the Info pane has no {title}")))
    };
    for (title, was, key, rated) in typing {
        let row = entry(title);
        let says = |what: &str, text: &str| {
            let keyboard = row.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
            if !keyboard || row.text() != text {
                let why = format!("{title} says {:?} {what}, keyboard={keyboard}", row.text());
                fail("undo", &why);
            }
        };
        pick(0);
        row.grab_focus();
        xtest("key End; type harbour").await;
        crate::cull::key(&window, &items[..1], key, gdk::ModifierType::empty());
        let why = "the Info pane never showed the stars given as a text was typed";
        soon(&win, 5, "undo", why, || stars(Some(rated))).await;
        let typed = format!("{was}harbour");
        says("while it is typed", &typed);
        let texts = |item: &Item| match title {
            "Title" => item.meta().title,
            "Caption" => item.meta().caption,
            _ => item.meta().copyright,
        };
        let other = texts(&items[1]);
        pick(1);
        says("on the next photo", &other);
        pick(0);
        says("back on the photo", &typed);
        if [texts(&items[0]), texts(&items[1])] != [typed, other] {
            fail("undo", &format!("the {title} typed went to another photo"));
        }
    }
    println!("bench undo info typed=true");
    let own = |item: &Item| item.photo().exif.copyright.clone();
    let Some(at) = grid.items().position(|item| !own(&item).is_empty()) else {
        fail("undo", "no photo has a copyright in its EXIF");
    };
    pick(at as u32);
    let (row, item) = (entry("Copyright"), window.current().remove(0));
    row.grab_focus();
    // An emptied entry shows the photo's own again with the keyboard still in it.
    for (keys, saved, shown) in [
        (
            "key ctrl+a; type mine; key Return",
            "mine",
            "mine".to_string(),
        ),
        ("key ctrl+a; key BackSpace; key Return", "", own(&item)),
        ("key ctrl+a; key BackSpace; key Return", "", own(&item)),
        ("key ctrl+z", "mine", "mine".to_string()),
        ("key ctrl+z", "", own(&item)),
    ] {
        xtest(&format!("{keys}; sleep 0.2")).await;
        window.writes.run(|| ()).await;
        let sidecar = sidecar::read(&root.join(item.rel())).unwrap_or_default();
        if sidecar.copyright != saved || row.text() != shown {
            let why = format!(
                "after {keys} the copyright saved is {:?} and the one shown {:?}",
                sidecar.copyright,
                row.text()
            );
            fail("undo", &why);
        }
    }
    println!("bench undo info copyright={}", own(&item));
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
    quit(&window.window.downgrade());
}

/// Forget a library in Open Recent by Delete, see Delete with text after the caret delete text
/// instead, then pick the launch's empty library there, see it open in a second window while the
/// first keeps the copy, and pick it again in the first to see the second raised and no third
/// opened. Last a third library is clicked with Shift held, which takes the copy's place.
pub fn recent(window: &Rc<Window>) {
    let mut step = 0;
    let (mut other, mut gone) = (String::new(), String::new());
    let (mut root, mut third) = (PathBuf::new(), PathBuf::new());
    let mut open: Option<Rc<Palette>> = None;
    // The palette of the last pick, which lets go of itself once it has run the row.
    let mut picked = Weak::new();
    let pressed: Rc<Cell<bool>> = Rc::default();
    let mut opened = Instant::now();
    // Where the row to click stands and for how many polls.
    let (mut at, mut stood) = (None, 0);
    let shot = (std::env::var("VIOLETEAR_BENCH_RECENT").ok())
        .filter(|v| v.ends_with(".png"))
        .map(PathBuf::from);
    let press = move |steps: String, pressed: &Rc<Cell<bool>>| {
        let pressed = pressed.clone();
        pressed.set(false);
        glib::spawn_future_local(async move {
            xtest(&steps).await;
            pressed.set(true);
        });
    };
    poll(window, move |window| {
        if step == 0 {
            let Some(walked) = ready(window, 1, "recent") else {
                return false;
            };
            root = walked;
        }
        let windows = window.shell.windows();
        let name = |w: &Window| w.library().map(|l| l.name()).unwrap_or_default();
        let recent = || window.shell.config.borrow().recent_libraries.clone();
        let settled = open
            .as_ref()
            .filter(|p| p.settled() && !p.rows().0.is_empty());
        match step {
            0 => {
                let (there, missing) =
                    (root.with_file_name("library"), root.with_file_name("gone"));
                (other, gone) = (there.display().to_string(), missing.display().to_string());
                window.shell.update(|c| {
                    c.touch_library(&missing);
                    c.touch_library(&there);
                    c.touch_library(&root);
                });
                // The libraries but the one open lead: the empty one, then the missing one.
                open = Some(palette::open(window, Mode::Libraries));
                opened = Instant::now();
            }
            // Once libadwaita's spring has opened the dialog, about 400 ms after it is presented.
            1 if opened.elapsed().as_millis() > 600 => {
                if settled.is_none()
                    || shot
                        .as_ref()
                        .is_some_and(|s| !super::shot(&window.window, s))
                {
                    return false;
                }
                // On the dialog's title, as a row under the pointer takes the highlight.
                press(
                    "move 550 192; focus; key Down; key Delete; sleep 0.3".into(),
                    &pressed,
                );
            }
            2 if pressed.get() => {
                let Some(palette) = settled else {
                    return false;
                };
                let forgot = !recent().iter().any(|p| p.display().to_string() == gone);
                println!("bench recent forgot={forgot} rows={}", first(palette, 2));
                if !forgot {
                    fail("recent", "Delete never forgot the highlighted library");
                }
                press("type lib; key Home; key Delete; sleep 0.3".into(), &pressed);
            }
            3 if pressed.get() => {
                let Some(palette) = settled else {
                    return false;
                };
                let kept = recent().iter().any(|p| p.display().to_string() == other);
                println!("bench recent kept={kept} text={}", palette.text());
                if !kept {
                    fail(
                        "recent",
                        "Delete forgot a library with text after the caret",
                    );
                }
                palette.type_query("");
            }
            4 => {
                let Some(palette) = settled.filter(|p| p.text().is_empty()) else {
                    return false;
                };
                palette.enter();
            }
            5 => {
                let Some(new) = windows.get(1).filter(|w| w.is_open(&other)) else {
                    return false;
                };
                println!(
                    "bench recent opened windows={} here={} new={}",
                    windows.len(),
                    name(window),
                    name(new)
                );
                if !window.is_open(&root.display().to_string()) {
                    fail("recent", "the window the pick was made in lost its library");
                }
                let recent = palette::open(window, Mode::Libraries);
                recent.enter();
                picked = Rc::downgrade(&recent);
            }
            6 if picked.upgrade().is_none() => {
                println!("bench recent raised windows={}", windows.len());
                if windows.len() != 2 {
                    fail("recent", "picking it again opened a window");
                }
                third = root.with_file_name("third");
                if let Err(e) = std::fs::create_dir_all(&third) {
                    fail("recent", &format!("cannot make the third library: {e}"));
                }
                window.shell.update(|c| c.touch_library(&third));
                // Over the second window, which X stacks above it at the same place.
                window.window.present();
                let recent = palette::open(window, Mode::Libraries);
                recent.type_query("third");
                open = Some(recent);
                opened = Instant::now();
            }
            // The one row, once it has stood where it is for ten polls, as the dialog's spring
            // moves it until then and a busy machine draws that late.
            7 => {
                let row = settled.and_then(|_| {
                    let dialog = window.window.visible_dialog()?;
                    let all = descendants(dialog.upcast_ref()).into_iter();
                    let row = all.filter(|w| w.css_name() == "row" && w.is_drawable());
                    row.last()?.compute_bounds(&window.window)
                });
                stood = (stood + 1) * i32::from(row.is_some() && row == at);
                at = row;
                let Some(row) = row.filter(|_| stood == 10) else {
                    return false;
                };
                let (dx, dy) = window.window.surface_transform();
                let (x, y) = (row.center().x() as f64 + dx, row.center().y() as f64 + dy);
                press(
                    format!(
                        "move {x:.0} {y:.0}; keydown shift; sleep 0.2; down; up; sleep 0.2; keyup shift"
                    ),
                    &pressed,
                );
                opened = Instant::now();
            }
            8 if pressed.get() => {
                if !window.is_open(&third.display().to_string()) {
                    if opened.elapsed().as_secs() < 10 {
                        return false;
                    }
                    let names: Vec<String> = windows.iter().map(|w| name(w)).collect();
                    let up = window.window.visible_dialog().is_some();
                    let why = format!(
                        "Shift+click never opened the third library here, the windows hold {names:?}, the palette is up: {up}"
                    );
                    fail("recent", &why);
                }
                println!(
                    "bench recent clicked windows={} here={}",
                    windows.len(),
                    name(window)
                );
                if windows.len() != 2 {
                    fail("recent", "Shift+click opened the library in another window");
                }
                return true;
            }
            _ => return false,
        }
        step += 1;
        false
    });
}

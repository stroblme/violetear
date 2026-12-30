//! `VIOLETEAR_BENCH_TAGS`, which adds the tags the Info pane suggests by the pointer and the
//! keyboard, on the stand-in for content search's model, and times them over many photos.

use super::loupe::xtest;
use super::shows::{fill, plain, stand_in};
use super::sidebar::descendants;
use super::{fail, ms, only_in_tmp, quit, ready, shot, soon};
use crate::content::{State, state, switch_off, switch_on};
use crate::item::Item;
use crate::source::Source;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use violetear_core::config::Theme;
use violetear_core::{Library, Meta, Query, sidecar, testing};

/// What three red photos are tagged with, in the order they are suggested for another one.
const OWN: &str = "Abendlicht über dem alten Hafen|Orte/Schleswig-Holstein/Husum|sunset";

/// Run the legs, with pictures into the folder `what` names, or the timing over as many photos as
/// it says.
pub fn tags(window: &Rc<Window>, what: PathBuf) {
    let dav = stand_in("tags");
    let photos = what.to_str().and_then(|n| n.parse().ok()).unwrap_or(0);
    let window = window.clone();
    glib::spawn_future_local(async move {
        match photos {
            0 | 1 => legs(&window, (photos == 0).then_some(what)).await,
            _ => bulk(&window, photos).await,
        }
        drop(dav);
        quit(&window.window.downgrade());
    });
}

async fn legs(window: &Rc<Window>, shots: Option<PathBuf>) {
    let win = window.window.downgrade();
    let wait = |ms| glib::timeout_future(Duration::from_millis(ms));
    let expect = |what: &str, holds: bool| {
        if !holds {
            fail("tags", what);
        }
    };
    let why = "the library never came";
    let root = soon(&win, 20, "tags", why, || ready(window, 0, "tags")).await;
    let write = |name: &str, bytes: Vec<u8>, tags: &str| {
        let meta = Meta {
            tags: tags.split_terminator('|').map(String::from).collect(),
            ..Meta::default()
        };
        let tagged = match tags {
            "" => Ok(()),
            _ => sidecar::write(&root.join(name), &meta).map_err(|e| e.to_string()),
        };
        let written = std::fs::write(root.join(name), bytes).map_err(|e| e.to_string());
        (tagged.and(written))
            .unwrap_or_else(|e| fail("tags", &format!("cannot write {name}: {e}")));
    };
    for (name, rgb, tags) in [
        ("red_1.jpg", [255, 0, 0], OWN),
        ("red_2.jpg", [250, 0, 10], OWN),
        ("red_3.jpg", [245, 10, 0], OWN),
        ("red_4.jpg", [252, 5, 5], ""),
        ("red_5.jpg", [248, 8, 2], ""),
        // Not a green one, which the stand-in takes for a green woodpecker.
        ("blue.jpg", [20, 20, 240], ""),
    ] {
        write(name, plain(rgb), tags);
    }
    // The first photo is a pair, which the grid shows closed.
    let raw = testing::dng(&plain([252, 5, 5]), 1, "2025:05:01 10:00:00");
    write("red_4.dng", raw, "");
    let Some((grid, library)) = window.grid().zip(window.library()) else {
        return;
    };
    let why = "the photos never came";
    let photo = async |name: &str| {
        soon(&win, 20, "tags", why, || {
            grid.items().find(|item| item.rel() == name)
        })
        .await
    };
    let (first, second, blue) = (
        photo("red_4.jpg").await,
        photo("red_5.jpg").await,
        photo("blue.jpg").await,
    );
    let pairs = || (grid.store.n_items() == 6).then_some(());
    soon(&win, 20, "tags", "the pair was never stacked", pairs).await;
    window.show_sidebar();
    window.panes.set_visible_child_name("info");
    let suggested = window.info.suggested.clone();

    // What the pane suggests and says, and what the sidecar and the index have.
    let said = || {
        let Some(item) = window.current().first().cloned() else {
            return String::new();
        };
        let tags = |tags: Vec<String>| tags.join("|");
        let saved = sidecar::read(&root.join(item.rel())).unwrap_or_default();
        let photos = library.photos("", &Query::default()).unwrap_or_default();
        let indexed = photos.into_iter().find(|p| p.rel == item.rel());
        format!(
            "suggested={} entry={} saved={} index={}",
            suggested.settled().map_or("…".to_string(), tags),
            window.info.tags(),
            tags(saved.tags),
            tags(indexed.map(|p| p.meta.tags).unwrap_or_default()),
        )
    };
    // Wait for `shown` suggested, the photo having `has`, and print it as `leg`.
    let shows = async |leg: &str, shown: &str, has: &str| {
        let entry = has.replace('|', ", ");
        let expected = format!("suggested={shown} entry={entry} saved={has} index={has}");
        for _ in 0..500 {
            if said() == expected {
                expect("it left room for nothing", {
                    suggested.root.is_visible() != shown.is_empty()
                });
                return println!("bench tags {leg} {expected}");
            }
            wait(20).await;
        }
        let why = format!("{leg} never showed {expected} but {}", said());
        fail("tags", &why)
    };
    let picture = async |name: &str| {
        let Some(dir) = &shots else {
            return;
        };
        for (theme, scheme) in [
            (Theme::Dark, "dark"),
            (Theme::Solarized, "solarized"),
            (Theme::Light, "light"),
        ] {
            crate::theme::apply(theme);
            wait(700).await;
            while !shot(&window.window, &dir.join(format!("{name}-{scheme}.png"))) {
                wait(20).await;
            }
        }
    };
    let button = |tag: &str| {
        let all = descendants(suggested.root.upcast_ref()).into_iter();
        let mut labels = all.filter_map(|w| w.downcast::<gtk::Label>().ok());
        labels
            .find(|label| label.label() == tag)?
            .ancestor(gtk::Button::static_type())
    };
    // Where `widget` stands once it has stood there for 100 ms, as a row is laid out only frames
    // after it was put together.
    let rest = async |widget: &gtk::Widget| {
        let bounds = || widget.compute_bounds(&window.window);
        let (mut stood, mut since) = (bounds(), Instant::now());
        while since.elapsed().as_millis() < 100 {
            wait(10).await;
            if bounds() != stood {
                (stood, since) = (bounds(), Instant::now());
            }
        }
        stood.unwrap_or_else(|| fail("tags", "a widget is not in the window"))
    };
    // Press the button of `tag` as slowly as a hand may.
    let click = async |tag: &str| {
        let Some(button) = button(tag) else {
            fail("tags", &format!("no button adds {tag}"));
        };
        let at = rest(&button).await.center();
        let at = format!("move {:.0} {:.0}", at.x(), at.y());
        xtest(&format!("{at}; focus; sleep 0.1; down; sleep 0.3; up")).await;
    };
    let focus = || gtk::prelude::GtkWindowExt::focus(&window.window);
    let holds =
        |widget: &gtk::Widget| focus().is_some_and(|f| f == *widget || f.is_ancestor(widget));
    let on = |tag: &str| button(tag).is_some_and(|b| holds(&b));
    let in_entry = || {
        let row = focus().and_then(|f| f.ancestor(adw::EntryRow::static_type()));
        (row.and_downcast::<adw::EntryRow>()).is_some_and(|row| row.title() == "Tags")
    };
    let undo = || window.undo.emit_clicked();

    // They come by themselves as the vectors land, and nothing is written.
    grid.select(&first);
    wait(400).await;
    shows("off", "", "").await;
    switch_on(window);
    shows("came", OWN, "").await;
    let files = std::fs::read_dir(&root).map_or(0, |dir| dir.count());
    expect("suggesting them wrote a file", files == 10);
    picture("own").await;
    // The pass asks once more as it has made the last vector, which may be only now.
    let last = || (suggested.complete.get() && suggested.settled().is_some()).then_some(());
    let never = "the pass never made its last vector";
    soon(&win, 20, "tags", never, last).await;
    // As a burst of the pass's batches ends, 300 ms after its first.
    window.analysed(0, 0, true);
    for _ in 0..30 {
        let asked = suggested.settled().is_none();
        expect("a burst asked again for the tags that are there", !asked);
        wait(20).await;
    }

    let (evening, place) = (
        "Abendlicht über dem alten Hafen",
        "Orte/Schleswig-Holstein/Husum",
    );
    let but_sunset = &format!("{evening}|{place}");
    // Its write waits behind a slow one, before which the index would suggest the tag again. So slow
    // that what a busy machine does meanwhile still ends well before it.
    let slow = || std::thread::sleep(Duration::from_secs(5));
    drop(window.writes.run(slow));
    click("sunset").await;
    let bar = async |said: &str, why: &str| {
        soon(&win, 2, "tags", why, || {
            (window.busy.shown() == said).then_some(())
        })
        .await;
    };
    bar("pulse", "a slow write never showed in the bar").await;
    shows("clicked", but_sunset, "sunset").await;
    bar("off", "the bar stayed after the write").await;
    let raw = sidecar::read(&root.join("red_4.dng")).unwrap_or_default();
    expect("the pair's RAW got no tag", raw.tags == ["sunset"]);
    expect("a click took the keyboard", holds(grid.view.upcast_ref()));
    xtest("key ctrl+z").await;
    shows("undone", OWN, "").await;
    expect("Undo left a step", !window.undo.is_sensitive());

    window.info.focus_tags();
    xtest("type harbour").await;
    expect(
        "the entry never took a key",
        window.info.tags() == "harbour",
    );
    click("sunset").await;
    shows("typed", but_sunset, "harbour|sunset").await;
    expect("the entry lost the keyboard", in_entry());
    undo();
    shows("undone", OWN, "harbour").await;
    undo();
    shows("undone", OWN, "").await;

    // By the keyboard in the entry, its own typing first and then the window's steps.
    xtest("type harbour").await;
    click("sunset").await;
    shows("typed", but_sunset, "harbour|sunset").await;
    xtest("type xy; key ctrl+z; sleep 0.2").await;
    let typed = window.info.tags();
    let why = format!("Ctrl+Z took more than the typing: {typed}");
    expect(&why, typed == "harbour, sunset");
    for (leg, chord, now, tags) in [
        ("undone", "ctrl+z", OWN, "harbour"),
        ("undone", "ctrl+z", OWN, ""),
        ("redone", "ctrl+shift+z", OWN, "harbour"),
        ("redone", "ctrl+shift+z", but_sunset, "harbour|sunset"),
        ("undone", "ctrl+z", OWN, "harbour"),
        ("undone", "ctrl+z", OWN, ""),
    ] {
        xtest(&format!("key {chord}")).await;
        shows(leg, now, tags).await;
        expect("the entry lost the keyboard", in_entry());
    }

    // The library's tags that match what is typed show under the entry, which keeps the keyboard,
    // and one is taken only as it is picked, never by the pointer resting on it.
    let listed = async |steps: &str, tags: &str, entry: &str| {
        xtest(&format!("{steps}; sleep 0.2")).await;
        let (now, said) = (window.info.completion.shown().join("|"), window.info.tags());
        if now != tags || said != entry || !in_entry() {
            let why = format!("after {steps} the entry says {said:?} over the tags {now:?}");
            fail("tags", &why);
        }
        println!("bench tags listed={now} entry={said}");
    };
    // From beside it and pressed at once, as a frame of the window between a move and its press
    // sent the press to the button under the list now and then.
    let over = || match window.info.completion.first() {
        Some((x, y)) => format!("move {} {y:.0}; sleep 0.1; move {x:.0} {y:.0}", x - 9.0),
        None => fail("tags", "no tag is listed"),
    };
    listed("type hus", place, "hus").await;
    listed(&over(), place, "hus").await;
    listed("key Return", "", "hus").await;
    shows("listed", OWN, "hus").await;
    undo();
    shows("undone", OWN, "").await;
    listed("type s", &format!("{place}|sunset"), "s").await;
    let pick = "key Down; key Down; key Up; key Down; key Return";
    listed(pick, "", "sunset, ").await;
    listed("type HUS", place, "sunset, HUS").await;
    listed("key Escape", "", "sunset, HUS").await;
    listed("key BackSpace", place, "sunset, HU").await;
    let took = format!("sunset, {place}, ");
    listed(&format!("{}; down; sleep 0.1; up", over()), "", &took).await;
    listed("key Return", "", &took).await;
    // Which says the photo's tags alone once the keyboard leaves it.
    xtest("key Tab").await;
    shows("listed", evening, &format!("sunset|{place}")).await;
    undo();
    shows("undone", OWN, "").await;
    window.info.focus_tags();

    // Enter comes before what the entry's save asks for is answered.
    xtest("type boat; key Tab; key Return").await;
    let has = &format!("boat|{evening}");
    shows("keys", &format!("{place}|sunset"), has).await;
    expect("Enter never led to the next tag", on(place));
    xtest("key Tab; sleep 0.2").await;
    expect("Tab never led to the last tag", on("sunset"));
    xtest("key Tab; sleep 0.2").await;
    let after = focus().is_some() && !holds(suggested.root.upcast_ref()) && !in_entry();
    expect("Tab never left the tags", after);
    xtest("key shift+Tab; sleep 0.2").await;
    expect("Shift+Tab never came back", on("sunset"));
    xtest("key space").await;
    shows("keys", place, &format!("{has}|sunset")).await;
    expect("the last tag never led back to the entry", in_entry());
    xtest("key Tab; key Return").await;
    shows("added", "", &format!("{has}|sunset|{place}")).await;
    expect("the only tag never led back to the entry", in_entry());
    while window.undo.is_sensitive() {
        undo();
    }
    shows("undone", OWN, "").await;

    // The details stay where they are from a photo to one with as many tags, which never stand
    // under the next one's name.
    let Some(below) = suggested.root.next_sibling() else {
        fail("tags", "no details stand under the tags");
    };
    let stood = rest(&below).await.y();
    let stands = || below.compute_bounds(&window.window).map(|at| at.y());
    let still = || {
        if stands() != Some(stood) {
            let why = format!("the details moved from {stood} to {:?}", stands());
            fail("tags", &why);
        }
    };
    for item in [&second, &first, &second, &first, &second] {
        let since = Instant::now();
        grid.select(item);
        for _ in 0..6 {
            // Its own come after 150 ms, which a busy machine may take for these turns.
            let gone = suggested.shown().is_empty() || since.elapsed().as_millis() >= 150;
            expect("the last photo's tags stayed", gone);
            wait(10).await;
            still();
        }
    }
    let why = "the photo stepped to got no tags";
    soon(&win, 10, "tags", why, || {
        still();
        suggested.settled().filter(|tags| !tags.is_empty())
    })
    .await;
    wait(100).await;
    still();
    println!("bench tags stepped still=true");

    if shots.is_some() {
        let split = window.panes.ancestor(gtk::Paned::static_type());
        let split = split.and_downcast::<gtk::Paned>();
        let split = split.unwrap_or_else(|| fail("tags", "no sidebar"));
        let was = split.position();
        split.set_position(1);
        picture("narrowest").await;
        split.set_position(was);
    }
    let min = (window.panes).measure(gtk::Orientation::Horizontal, -1).0;
    expect("a long tag widened the sidebar", min <= 200);

    grid.select(&blue);
    shows("none", "", "").await;
    picture("none").await;
    grid.select(&first);
    shows("back", OWN, "").await;
    grid.select_first(2);
    expect("several photos got tags", window.current().len() == 2);
    expect("several photos got room", !suggested.root.is_visible());
    wait(400).await;
    expect("several photos got tags", !suggested.root.is_visible());
    println!("bench tags several");
    grid.select(&first);
    shows("back", OWN, "").await;
    switch_off(&window.shell);
    expect("off it left room", !suggested.root.is_visible());
    shows("switched off", "", "").await;

    // A write on its way and a title still in its entry land before the window goes, while the
    // main loop turns.
    drop(window.writes.run(slow));
    crate::cull::key(
        window,
        std::slice::from_ref(&first),
        gdk::Key::_3,
        gdk::ModifierType::empty(),
    );
    window.info.type_title("typed");
    let app = window.window.application();
    let _running = app.as_ref().map(|app| app.hold());
    let since = Instant::now();
    window.window.close();
    wait(300).await;
    expect(
        "closing held the main loop",
        since.elapsed().as_millis() < 4000,
    );
    expect(
        "the window went before a write landed",
        window.window.is_visible(),
    );
    // Not by `soon`, which ends the drill once the window is gone.
    while window.window.is_visible() {
        expect("the window never closed", since.elapsed().as_secs() < 15);
        wait(20).await;
    }
    let saved = sidecar::read(&root.join("red_4.jpg")).unwrap_or_default();
    expect(
        "the window closed without its last write",
        saved.rating == Some(3) && saved.title == "typed",
    );
    println!("bench tags closed rating=3 title=typed");
    println!("bench tags done");
}

/// Print how long after a step in the grid the tags of the photo stepped to are on their buttons,
/// in a library of `photos` photos of which a fifth have three of 300 tags each, right after a
/// write to the index and without one.
async fn bulk(window: &Rc<Window>, photos: usize) {
    let win = window.window.downgrade();
    let root = std::env::temp_dir().join("bulk");
    only_in_tmp("tags", &root);
    let made = root.clone();
    // The first forty are alike and the last ten of them tagged.
    let more = "UPDATE content.vectors SET vector =
            (SELECT vector FROM content.vectors WHERE hash = CAST(printf('%032d', 1) AS BLOB))
         WHERE hash IN (SELECT blake3 FROM photos WHERE id <= 40);
         INSERT INTO tags SELECT id, 'near' FROM photos WHERE id BETWEEN 31 AND 40;
         INSERT INTO tags SELECT id, 'tag ' || ((id / 5 * (n * 2 + 1) + n) % 300)
         FROM photos, (SELECT 0 AS n UNION SELECT 1 UNION SELECT 2) WHERE id % 5 = 0 AND id > 40;";
    let filled = off_thread("bulk", move || fill(&made, photos, more)).await;
    if let Some(Err(e)) = filled {
        fail("tags", &format!("cannot make the photos: {e}"));
    }
    switch_on(window);
    match Library::open(&root) {
        Ok((library, events)) => window.show_source(Source::Local(library), events),
        Err(e) => fail("tags", &e.to_string()),
    }
    let why = "the photos never came";
    soon(&win, 60, "tags", why, || {
        ready(window, photos as u32, "tags").filter(|_| state(window) == State::On)
    })
    .await;
    window.show_sidebar();
    window.panes.set_visible_child_name("info");
    // Long enough for the words' vectors, each of which is a write.
    glib::timeout_future(Duration::from_secs(5)).await;
    let Some(grid) = window.grid() else {
        return;
    };
    let items: Vec<Item> = grid.items().take(12).collect();
    for (nth, item) in items.iter().enumerate().skip(1) {
        let wrote = nth % 2 == 0;
        if wrote {
            crate::cull::key(
                window,
                &items[..1],
                gdk::Key::_3,
                gdk::ModifierType::empty(),
            );
            crate::cull::key(
                window,
                &items[..1],
                gdk::Key::_4,
                gdk::ModifierType::empty(),
            );
            window.writes.run(|| ()).await;
            glib::timeout_future(Duration::from_secs(2)).await;
        }
        let since = Instant::now();
        grid.select(item);
        let shown = loop {
            if suggested(window) {
                break ms(since);
            }
            if since.elapsed().as_secs() > 20 {
                fail("tags", "the photo stepped to got no tags");
            }
            glib::timeout_future(Duration::from_millis(1)).await;
        };
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        println!(
            "bench tags step photos={photos} after={} shown={shown:.0} ms load={}",
            if wrote { "write" } else { "step" },
            load.split(' ').next().unwrap_or_default()
        );
    }
}

/// Whether the newest answer is in and suggests a tag.
fn suggested(window: &Window) -> bool {
    let tags = window.info.suggested.settled();
    tags.is_some_and(|tags| !tags.is_empty())
}

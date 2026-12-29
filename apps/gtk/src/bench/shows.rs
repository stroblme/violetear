//! `VIOLETEAR_BENCH_SHOWS`, which searches by content from the search bar's offer to its results
//! and switches it off again, on the stand-in for the model, and times one over many photos.

use super::loupe::xtest;
use super::{fail, ms, only_in_tmp, quit, ready, shot, soon};
use crate::content::{STAND_IN, State, state, switch_off, switch_on};
use crate::item::Item;
use crate::source::{Detached, Source};
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use violetear_core::config::Theme;
use violetear_core::index::{Index, content_path_in, path_in};
use violetear_core::{Library, Meta, Query, content, paths, sidecar, testing};
use violetear_dav::DavLibrary;
use violetear_dav::test_server::Dav;

const SEARCH: &str = r#"shows:"red""#;
/// A photo at a camera's size, which the pass takes longer to look at than a search to find none.
const LARGE: &str = "2026/2026-05 Coast/DSCF0401.JPG";

/// Have the switch fetch the stand-in for the model from a server that `drill` keeps.
pub(super) fn stand_in(drill: &str) -> Dav {
    let served = std::env::temp_dir().join("release");
    only_in_tmp(drill, &served);
    let made = std::fs::create_dir_all(&served);
    made.unwrap_or_else(|e| fail(drill, &format!("cannot make the server's folder: {e}")));
    testing::content_model(&served);
    let dav = Dav::start(&served, true);
    let files = ["image.onnx", "text.onnx", "tokenizer.json"].map(|name| {
        let bytes = std::fs::read(served.join(name)).unwrap_or_default();
        let hash: &str = Box::leak(dav.release(name, &bytes).into_boxed_str());
        (name, bytes.len() as u64, hash)
    });
    let from = Box::leak(format!("{}/release/", dav.origin).into_boxed_str());
    let _ = STAND_IN.set(content::Release { from, files });
    dav
}

/// Run the legs, with pictures into the folder `what` names, or the timing over as many photos as
/// it says.
pub fn shows(window: &Rc<Window>, what: PathBuf) {
    let dav = stand_in("shows");
    let photos = what.to_str().and_then(|n| n.parse().ok()).unwrap_or(0);
    let window = window.clone();
    glib::spawn_future_local(async move {
        match photos {
            0 | 1 => legs(&window, &dav, (photos == 0).then_some(what)).await,
            _ => bulk(&window, photos).await,
        }
        quit(&window.window.downgrade());
    });
}

/// The name of the photo of `item`.
fn name(item: &Item) -> String {
    let rel = item.rel();
    rel.rsplit('/').next().unwrap_or(&rel).to_string()
}

/// A photo of one colour.
pub(super) fn plain(rgb: [u8; 3]) -> Vec<u8> {
    let mut jpeg = std::io::Cursor::new(Vec::new());
    let photo = image::RgbImage::from_pixel(640, 480, image::Rgb(rgb));
    let written = photo.write_to(&mut jpeg, image::ImageFormat::Jpeg);
    written.unwrap_or_else(|e| fail("shows", &format!("cannot make a photo: {e}")));
    jpeg.into_inner()
}

async fn legs(window: &Rc<Window>, dav: &Dav, shots: Option<PathBuf>) {
    let win = window.window.downgrade();
    let wait = |ms| glib::timeout_future(Duration::from_millis(ms));
    let why = "the library never came";
    let root = soon(&win, 20, "shows", why, || ready(window, 1, "shows")).await;
    let write = |name: &str, bytes: Vec<u8>| {
        let written = std::fs::write(root.join("Colours").join(name), bytes);
        written.unwrap_or_else(|e| fail("shows", &format!("cannot write {name}: {e}")));
    };
    let _ = std::fs::create_dir(root.join("Colours"));
    for (name, rgb) in [
        ("blue.jpg", [20, 20, 240]),
        ("green.jpg", [20, 200, 30]),
        ("red.jpg", [255, 0, 0]),
        ("rose.jpg", [200, 110, 110]),
    ] {
        write(name, plain(rgb));
    }
    // A burst, whose second shot is the reddest.
    for (nth, rgb) in [(1, [150, 100, 90]), (2, [220, 40, 40]), (3, [150, 100, 90])] {
        let taken = format!("2025:05:01 10:00:0{nth}");
        write(
            &format!("shot_{nth}.dng"),
            testing::dng(&plain(rgb), 1, &taken),
        );
    }
    let Some((grid, library)) = window.grid().zip(window.library()) else {
        return;
    };
    // Its measures first, so the pass after them makes vectors alone.
    let why = "the pass never measured the photos";
    soon(&win, 20, "shows", why, || {
        let there = grid.photos().iter().any(|p| p.rel == "Colours/shot_3.dng");
        (there && library.unanalysed().is_ok_and(|left| left == 0)).then_some(())
    })
    .await;
    wait(600).await;
    let batches = window.batches.get();

    let picture_of = async |window: &Window, name: &str| {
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
    let picture = async |name: &str| picture_of(window, name).await;
    // Wait for the empty page to say `title`, with a button or not, and print it as `leg`.
    let empty = async |leg: &str, title: &str, button: bool| {
        let why = format!("{leg} never showed {title} but {:?}", grid.empty());
        let expected = Some((title.to_string(), button));
        soon(&win, 10, "shows", &why, || {
            (grid.empty() == expected).then_some(())
        })
        .await;
        println!("bench shows {leg} title={title:?} button={button}");
    };
    // The photos of `Colours` in the grid's order, each with its stack's count.
    let listed = || {
        let items = grid.items().filter(|i| i.rel().starts_with("Colours/"));
        let names = items.map(|i| match i.stack() {
            0 => name(&i),
            n => format!("{}×{n}", name(&i)),
        });
        names.collect::<Vec<_>>().join(",")
    };
    let order = async |leg: &str, expected: &str| {
        for _ in 0..500 {
            if listed() == expected && grid.closest() {
                return println!("bench shows {leg} {expected}");
            }
            wait(20).await;
        }
        fail(
            "shows",
            &format!("{leg} never listed {expected} but {}", listed()),
        );
    };
    let holds = |widget: &gtk::Widget| {
        let focus = gtk::prelude::GtkWindowExt::focus(&window.window);
        focus.is_some_and(|f| f == *widget || f.is_ancestor(widget))
    };
    let (entry, view) = (grid.search.clone().upcast(), grid.view.clone().upcast());
    let offer: gtk::Widget = grid.offered().clone().upcast();
    let expect = |what: &str, holds: bool| {
        if !holds {
            fail("shows", what);
        }
    };
    // Lead the keyboard from the entry down to the offer, once that is up for the word typed.
    let to_offer = async |word: &str| {
        let why = format!("{word} was never offered");
        let said = || grid.offered().child().and_downcast::<gtk::Label>();
        soon(&win, 5, "shows", &why, || {
            let up = offer.is_mapped() && said()?.label().contains(&format!("“{word}”"));
            up.then_some(())
        })
        .await;
        xtest("key Down").await;
        let why = "Down never reached the offer";
        soon(&win, 5, "shows", why, || holds(&offer).then_some(())).await;
    };

    // Off, nothing is offered, and a search typed all the same says where to turn it on.
    xtest("move 700 400; focus; key ctrl+f; type red; sleep 0.4").await;
    expect("the search was offered while off", !offer.is_mapped());
    grid.search.set_text(SEARCH);
    empty("off", "Search by Content Is Off", true).await;
    expect("a toast said it is off", !window.toasts.up());
    picture("off").await;

    // It says that the model is on its way, and the results come as the pass makes the vectors.
    dav.cut(Some((100, Duration::from_secs(600))));
    switch_on(window);
    empty("downloading", "No Results Yet", false).await;
    picture("downloading").await;
    switch_off(&window.shell);
    dav.cut(None);
    empty("stopped", "Search by Content Is Off", true).await;
    switch_on(window);
    let found = "red.jpg,shot_2.dng×3,rose.jpg";
    order("came", found).await;
    wait(600).await;
    expect(
        "vectors alone had the similar photos and quality views look again",
        window.batches.get() == batches,
    );

    // The offer by the keyboard, there and back, beside a qualifier.
    xtest("key ctrl+f; key BackSpace; sleep 0.4").await;
    expect("a search without words was offered", !offer.is_mapped());
    grid.search.set_text("-rating:5 ");
    grid.search.set_position(-1);
    xtest("type red; sleep 0.6").await;
    picture("offer").await;
    to_offer("red").await;
    xtest("key Up; sleep 0.2").await;
    expect("Up never led back to the entry", holds(&entry));
    grid.search.set_position(-1);
    xtest("key Tab; sleep 0.2").await;
    expect("Tab never reached the offer", holds(&offer));
    xtest("key Return").await;
    order("offer", found).await;
    wait(500).await;
    let text = grid.search.text();
    expect("the qualifier went", text == format!("-rating:5 {SEARCH}"));
    expect("the photos never got the keyboard", holds(&view));
    expect("the offer stayed", !offer.is_mapped());
    let selected = || -> Vec<_> { grid.selected().iter().map(name).collect() };
    expect("the closest was not selected", selected() == ["red.jpg"]);
    picture("results").await;
    if shots.is_some() {
        let (width, height) = window.window.default_size();
        xtest("resize 520 800; sleep 0.5").await;
        picture("narrow-results").await;
        grid.search
            .set_text("a dog running along a beach in the last light of the day");
        picture("narrow-offer").await;
        grid.search.set_text(SEARCH);
        xtest(&format!(
            "move 200 400; resize {width} {height}; sleep 0.5; move 700 400"
        ))
        .await;
        order("wide again", found).await;
        grid.view.grab_focus();
    }

    // The loupe steps through them in the order shown.
    xtest("key Return; sleep 0.5; key Right; sleep 0.3").await;
    let stepped = window.loupe().and_then(|l| l.item()).map(|i| name(&i));
    expect(
        "the loupe left the order",
        stepped.as_deref() == Some("shot_2.dng"),
    );
    xtest("key Escape; sleep 0.3").await;
    expect("the loupe's photo was lost", selected() == ["shot_2.dng"]);

    // A photo landing meanwhile takes its place, and moves neither the selection nor the photos on
    // screen, scrolled far enough down that it lands above them.
    let columns = grid.columns().0.max(1);
    if let Some(far) = grid.items().nth(5 * columns) {
        grid.select(&far);
    }
    wait(400).await;
    let was = selected();
    // How far down the window the selected photo's cell stands.
    let stands = || {
        let cell = gtk::prelude::GtkWindowExt::focus(&window.window)?;
        let at = cell.compute_point(&window.window, &gtk::graphene::Point::zero())?;
        cell.is_ancestor(&grid.view).then(|| at.y().round())
    };
    let (stood, down) = (stands(), grid.view.vadjustment().map(|a| a.value()));
    write("scarlet.jpg", plain([240, 15, 10]));
    let more = "red.jpg,scarlet.jpg,shot_2.dng×3,rose.jpg";
    order("landed", more).await;
    wait(400).await;
    let scrolled = stood.is_some() && down > Some(0.0);
    expect("the grid never scrolled", scrolled && was.len() == 1);
    expect("the selection went", selected() == was);
    expect("the photos moved", stands() == stood);

    // As a smart album, picked after another folder, and off its search again.
    let album = violetear_core::config::SmartAlbum {
        name: "Red".to_string(),
        query: SEARCH.to_string(),
    };
    window.shell.update(|c| c.smart_albums.push(album));
    window.pick_folder("2025");
    grid.drop_search();
    window.search_library(SEARCH);
    let why = "the album was not picked";
    soon(&win, 5, "shows", why, || {
        window.albums.picked().then_some(())
    })
    .await;
    order("album", more).await;

    // A span of the timeline takes its place, and the search made again takes the pick off.
    window.timeline.pick_first();
    let why = "a span of the timeline never took the place of the search";
    soon(&win, 5, "shows", why, || {
        let spans = window.timeline.picked() && grid.search.text().starts_with("taken:");
        (spans && grid.settled() && grid.store.n_items() > 0 && !grid.closest()).then_some(())
    })
    .await;
    grid.search.set_text(SEARCH);
    order("timeline", more).await;
    expect("the span stayed picked", !window.timeline.picked());

    // The map shows the places of what it finds, and Escape on the offer hides the bar.
    let places = |search: &str| library.located("", &Query::parse(search)).map(|l| l.len());
    let expected = places(SEARCH).unwrap_or(0);
    let _ = WidgetExt::activate_action(&window.window, "win.map", None);
    let located = async |why: &str, n: usize| {
        let map = || {
            window
                .map
                .borrow()
                .clone()
                .filter(|m| m.located() == Some(n))
        };
        soon(&win, 10, "shows", why, map).await;
        println!("bench shows map located={n}");
    };
    located("the map showed other places", expected).await;
    expect("no photo found has a place", expected > 0);
    switch_off(&window.shell);
    located("the map kept its places", 0).await;
    switch_on(window);
    located("the map never found them again", expected).await;
    expect("the map raised a toast", !window.toasts.up());
    window.back_to_grid();
    xtest("key ctrl+f; type red").await;
    to_offer("red").await;
    xtest("key Escape").await;
    expect("Escape on the offer never hid the bar", !grid.searching());

    // Nothing found, which leaves the keyboard in the entry, while the pass says it has photos left
    // and once it has none.
    xtest("key ctrl+f; type zebra").await;
    to_offer("zebra").await;
    xtest("key Return").await;
    window.analysed(16, 1234, true);
    empty("waiting", "No Results Yet", false).await;
    expect("no results lost the keyboard", holds(&entry));
    picture("waiting").await;
    window.analysed(0, 0, true);
    empty("nothing", "No Results", false).await;
    picture("nothing").await;

    // Words not typed yet search for nothing.
    let listing = async |search: &str| {
        grid.search.set_text(search);
        let why = format!("{search:?} never listed the photos");
        let landed = || grid.answers(search).then(|| grid.store.n_items());
        soon(&win, 10, "shows", &why, landed).await
    };
    let all = listing("").await;
    for blank in [
        r#"shows:"""#,
        "shows:",
        r#"shows:""#,
        r#"shows:" ""#,
        r#"shows:" "#,
        r#"-shows:" ""#,
    ] {
        let n = listing(blank).await;
        expect(&format!("{blank:?} listed {n} of {all} photos"), n == all);
    }
    println!("bench shows blank photos=all");

    let _ = WidgetExt::activate_action(&window.window, "win.search-content", None);
    wait(400).await;
    let left = (grid.search.text(), grid.search.position(), holds(&entry));
    let why = format!("the command left no room for the words: {left:?}");
    expect(&why, left == (r#"shows:"""#.into(), 7, true));
    xtest("type red").await;
    order("command", more).await;
    // Enter hands the keyboard to the closest.
    xtest("key Return; sleep 0.2; key Right; sleep 0.2").await;
    expect("Enter left the closest", selected() == ["scarlet.jpg"]);

    // A stack opened stays open as a closer shot of it lands, which then heads it.
    let burst = grid.items().find(|i| name(i) == "shot_2.dng");
    grid.toggle_stacks(burst.as_slice());
    let opened = "red.jpg,scarlet.jpg,shot_2.dng×3,shot_1.dng,shot_3.dng,rose.jpg";
    order("opened", opened).await;
    let taken = "2025:05:01 10:00:04";
    write("shot_4.dng", testing::dng(&plain([230, 28, 25]), 1, taken));
    let closer = "red.jpg,scarlet.jpg,shot_4.dng×4,shot_1.dng,shot_2.dng,shot_3.dng,rose.jpg";
    order("closer", closer).await;
    listing("").await;
    word_lands(window, &root).await;

    // A library elsewhere, in a window of its own, offers nothing and says why it finds nothing.
    let served = std::env::temp_dir().join("release/red.jpg");
    let _ = std::fs::write(served, plain([255, 0, 0]));
    let url = dav.url.clone();
    let opened = off_thread("dav", move || DavLibrary::open(&url, "test", "secret")).await;
    let Some(Ok((elsewhere, events))) = opened else {
        fail("shows", "the library elsewhere never opened");
    };
    window.show_source(Source::Dav(Detached::new(elsewhere)), events);
    let why = "the library elsewhere never listed its photo";
    let (there, listing) = soon(&win, 10, "shows", why, || {
        let there = window.shell.windows().get(1).cloned()?;
        let listing = there.grid().filter(|g| g.store.n_items() == 1)?;
        Some((there, listing))
    })
    .await;
    there.find();
    listing.search.set_text("red");
    wait(500).await;
    expect(
        "a library elsewhere offered it",
        !listing.offered().is_mapped(),
    );
    let command = there.window.lookup_action("search-content");
    let enabled = command.is_some_and(|action| action.is_enabled());
    expect("a library elsewhere has the command", !enabled);
    listing.search.set_text(SEARCH);
    let why = "a library elsewhere never said why";
    let expected = Some(("No Search by Content".to_string(), false));
    let said = || (listing.empty() == expected).then_some(());
    soon(&win, 5, "shows", why, said).await;
    expect("a library elsewhere raised a toast", !there.toasts.up());
    println!("bench shows elsewhere title=\"No Search by Content\" button=false");
    picture_of(&there, "elsewhere").await;
    there.window.close();

    // Photos that landed while it was off have no vectors as it goes on, which the page says before
    // the pass has told of its first batch.
    switch_off(&window.shell);
    let large = std::fs::read(root.join(LARGE));
    let large = large.unwrap_or_else(|e| fail("shows", &format!("cannot read {LARGE}: {e}")));
    for nth in 0..12 {
        // Each a file of its own by its last byte, as the store knows a photo by its file's hash.
        write(&format!("large_{nth}.jpg"), [&large[..], &[nth]].concat());
    }
    let why = "the pass never measured the photos that landed";
    soon(&win, 20, "shows", why, || {
        let there = library.photo("Colours/large_11.jpg").ok().flatten();
        let measured = library.unanalysed().is_ok_and(|left| left == 0);
        (there.is_some() && measured).then_some(())
    })
    .await;
    grid.search.set_text(r#"shows:"zebra""#);
    empty("off", "Search by Content Is Off", true).await;
    switch_on(window);
    while grid.empty().is_none_or(|(title, _)| title != "No Results") {
        wait(2).await;
    }
    let left = library.local().and_then(|l| l.unlooked().ok());
    println!("bench shows looked left={left:?}");
    expect(
        "the page said that nothing matches before every photo was looked at",
        left == Some(0),
    );

    // Its store does not attach, which the page says and no toast.
    switch_off(&window.shell);
    wait(500).await;
    let release = std::env::temp_dir().join("release");
    let id = content::Model::open(&release).map(|model| model.id().to_string());
    let store = content_path_in(&paths::cache_dir(), &id.unwrap_or_default());
    only_in_tmp("shows", &store);
    for file in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{file}", store.display()));
    }
    let made = std::fs::create_dir(&store);
    made.unwrap_or_else(|e| fail("shows", &format!("cannot stand in the store's way: {e}")));
    switch_on(window);
    for search in [SEARCH, r#"shows:"zebra""#] {
        grid.search.set_text(search);
        empty("unattached", "No Search by Content", false).await;
    }
    picture("unattached").await;
    let _ = WidgetExt::activate_action(&window.window, "win.map", None);
    located("the map kept its places", 0).await;
    expect("a toast said it as well", !window.toasts.up());
    window.back_to_grid();

    switch_off(&window.shell);
    empty("off again", "Search by Content Is Off", true).await;
    expect("it was not off", state(window) == State::Off);
    let _ = WidgetExt::activate_action(&window.window, "win.search-content", None);
    let why = "the command never opened Preferences";
    soon(&win, 5, "shows", why, || window.window.visible_dialog()).await;
    println!("bench shows preferences");
}

/// Take the word for a green photo from the store, as before the pass has come to it, show such a
/// photo with the tag of three others alone, and print `bench shows word changes=1` once the pass
/// has made the word and the photo's tags have it too, in one go.
async fn word_lands(window: &Rc<Window>, root: &Path) {
    let win = window.window.downgrade();
    let Some((grid, library)) = window.grid().zip(window.library()) else {
        return;
    };
    let put = |nth: u8| -> Result<(), String> {
        let path = root.join(format!("Meadow/{nth}.jpg"));
        let _ = std::fs::create_dir(root.join("Meadow"));
        let meta = Meta {
            tags: vec!["Meadow".to_string()],
            ..Meta::default()
        };
        if nth < 4 {
            sidecar::write(&path, &meta).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, plain([20, 200 + nth, 30])).map_err(|e| e.to_string())
    };
    let written = (1..=4).try_for_each(put);
    written.unwrap_or_else(|e| fail("shows", &format!("cannot write a green photo: {e}")));
    let why = "the pass never looked at the green photos";
    let item = soon(&win, 20, "shows", why, || {
        let item = grid.items().find(|i| i.rel() == "Meadow/4.jpg")?;
        let left = library.local()?.unlooked().ok()?;
        (left == 0).then_some(item)
    })
    .await;
    let taken = || -> Result<content::Model, Box<dyn std::error::Error>> {
        let model = content::Model::open(&std::env::temp_dir().join("release"))?;
        let cache = paths::cache_dir();
        let mut index = Index::open_at(&path_in(&cache, root)?)?;
        index.attach_content(&content_path_in(&cache, model.id()), |_| Ok([0; 768]))?;
        let tx = index.write_tx()?;
        tx.execute(
            "DELETE FROM content.words WHERE word = 'green woodpecker'",
            [],
        )?;
        tx.commit()?;
        Ok(model)
    };
    let model = taken().unwrap_or_else(|e| fail("shows", &format!("cannot take a word: {e}")));
    window.show_sidebar();
    window.panes.set_visible_child_name("info");
    grid.select(&item);
    let suggested = window.info.suggested.clone();
    let why = "the green photo never got the tag of those like it";
    soon(&win, 10, "shows", why, || {
        (suggested.settled()? == ["Meadow"]).then_some(())
    })
    .await;
    // Another model as far as the library knows, so its pass asks what the store lacks.
    let on = |model| library.local().map(|l| l.set_content(model));
    if !matches!(
        (on(None), on(Some(model.into()))),
        (Some(Ok(())), Some(Ok(())))
    ) {
        fail("shows", "content search never went off and on");
    }
    let seen = RefCell::new(vec![suggested.shown()]);
    let note = || {
        let shown = suggested.shown();
        if seen.borrow().last() != Some(&shown) {
            seen.borrow_mut().push(shown);
        }
    };
    let why = "the green photo never got the word that landed while it was shown";
    soon(&win, 10, "shows", why, || {
        note();
        (suggested.shown() == ["Meadow", "green woodpecker"]).then_some(())
    })
    .await;
    let since = Instant::now();
    soon(&win, 10, "shows", why, || {
        note();
        (since.elapsed() > Duration::from_millis(800)).then_some(())
    })
    .await;
    let changes = seen.borrow().len() - 1;
    println!("bench shows word changes={changes}");
    if changes != 1 {
        let seen = seen.borrow();
        fail(
            "shows",
            &format!("the tags changed more than once: {seen:?}"),
        );
    }
}

/// Print how long after its last key a search by content shows the closest of `photos` photos, each
/// with a random vector, of which the words come close to about 7 %, with the load beside it.
async fn bulk(window: &Rc<Window>, photos: usize) {
    let win = window.window.downgrade();
    let root = std::env::temp_dir().join("bulk");
    only_in_tmp("shows", &root);
    let made = root.clone();
    let filled = off_thread("bulk", move || fill(&made, photos, "")).await;
    if let Some(Err(e)) = filled {
        fail("shows", &format!("cannot make the photos: {e}"));
    }
    switch_on(window);
    match Library::open(&root) {
        Ok((library, events)) => window.show_source(Source::Local(library), events),
        Err(e) => fail("shows", &e.to_string()),
    }
    let why = "the photos never came";
    soon(&win, 60, "shows", why, || {
        ready(window, photos as u32, "shows").filter(|_| state(window) == State::On)
    })
    .await;
    let Some(grid) = window.grid() else {
        return;
    };
    let typed = Rc::new(Cell::new(Instant::now()));
    let last = typed.clone();
    (grid.search).connect_changed(move |_| last.set(Instant::now()));
    // The first search loads the words' part, the second has words not asked for yet, and the last
    // finds about as many by their names, which any search of so many photos takes.
    for (leg, words) in [
        ("first", "boat"),
        ("next", "sail"),
        ("again", "boat"),
        ("name", "img 02"),
    ] {
        let by_content = leg != "name";
        let command = if by_content {
            "win.search-content"
        } else {
            "win.find"
        };
        let _ = WidgetExt::activate_action(&window.window, command, None);
        glib::timeout_future(Duration::from_millis(400)).await;
        xtest(&format!("move 700 400; focus; type {words}")).await;
        let search = match by_content {
            true => format!("shows:\"{words}\""),
            false => words.to_string(),
        };
        let why = "the search never landed";
        let shown = soon(&win, 30, "shows", why, || {
            (grid.answers(&search) && grid.painted().is_some()).then(|| ms(typed.get()))
        })
        .await;
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        println!(
            "bench shows {leg} photos={photos} found={} last-key={shown:.0} ms load={}",
            grid.store.n_items(),
            load.split(' ').next().unwrap_or_default()
        );
    }
}

/// Fill `root` with links to one photo, and its index with a hash and a random vector of each and
/// what `more`, some SQL, puts in.
pub(super) fn fill(
    root: &Path,
    photos: usize,
    more: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let one = std::env::temp_dir().join("one.jpg");
    std::fs::write(&one, plain([90, 120, 150]))?;
    for i in 0..photos {
        let folder = root.join(format!("{:03}", i / 500));
        if i % 500 == 0 {
            std::fs::create_dir_all(&folder)?;
        }
        std::fs::hard_link(&one, folder.join(format!("IMG_{i:05}.jpg")))?;
    }
    let cache = paths::cache_dir();
    drop(Library::open_once_at(root, &cache)?);
    let model = std::env::temp_dir().join("release");
    let id = content::Model::open(&model)?.id().to_string();
    let mut index = Index::open_at(&path_in(&cache, root)?)?;
    index.attach_content(&content_path_in(&cache, &id), |_| Ok([0; 768]))?;
    let tx = index.write_tx()?;
    tx.execute(
        "UPDATE photos SET analysed_mtime_ns = mtime_ns,
             blake3 = CAST(printf('%032d', id) AS BLOB)",
        [],
    )?;
    let mut nth = 1_u64;
    for id in 1..=photos as i64 {
        let vector: Vec<u8> = std::iter::repeat_with(|| {
            // Knuth's generator, whose high bits are random enough.
            nth = nth.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (nth >> 56) as u8
        })
        .take(768)
        .collect();
        tx.prepare_cached(
            "INSERT INTO content.vectors(hash, vector)
             VALUES (CAST(printf('%032d', ?1) AS BLOB), ?2)",
        )?
        .execute((id, vector))?;
    }
    tx.execute_batch(more)?;
    tx.commit()?;
    Ok(())
}

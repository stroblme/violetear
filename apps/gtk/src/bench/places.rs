//! The map's and the geotag dialog's drills, `VIOLETEAR_BENCH_MAP` and `VIOLETEAR_BENCH_GEOTAG`, on
//! a copy of the generated library, whose maps draw the bundled world and never reach the network.

use super::dialogs::poll;
use super::{WALKED, fail, only_in_tmp};
use crate::item::Item;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Duration;
use violetear_core::{Gps, Meta};

/// The generated library's folder without places, which the drills place.
pub(super) const FAMILY: &str = "2026/2026-01 Family";
/// Where the drills place it, in Zürich.
const ZURICH: (f64, f64) = (47.3769, 8.5417);
/// The Alps folder's place in the generated library, which the map drill zooms into.
const ALPS: (f64, f64) = (46.5583, 7.9958);
/// Places either side of the antimeridian: two a stone's throw apart on it, which share a
/// cluster whose place lies west of it, and Fiji and Samoa further off.
const SEAM: [(f64, f64); 4] = [
    (-16.8, 179.972),
    (-16.8, -179.998),
    (-17.7, 178.1),
    (-13.8, -171.8),
];

/// The paths a geotag wrote, what its photos held before, for its undo, and how many failed.
type Geotagged = (Vec<String>, Vec<(Item, Meta)>, usize);

thread_local! {
    static GEOTAGGED: RefCell<Option<Geotagged>> = const { RefCell::new(None) };
}

/// What the geotag dialog last wrote, for the drills of a library elsewhere.
pub(super) fn last_geotagged() -> Option<Geotagged> {
    GEOTAGGED.with_borrow(Clone::clone)
}

/// What the geotag dialog just wrote, as it reports it.
pub fn geotagged(written: &[String], before: &[(Item, Meta)], failed: usize) {
    GEOTAGGED.replace(Some((written.to_vec(), before.to_vec(), failed)));
}

/// The photos of the grid once its answer holds only `folder`'s, in its order.
pub(super) fn shown_in(window: &Window, folder: &str) -> Option<Vec<Item>> {
    let grid = window.grid().filter(|_| WALKED.get())?;
    let items: Vec<Item> = grid.items().collect();
    let prefix = format!("{folder}/");
    (!items.is_empty() && items.iter().all(|i| i.rel().starts_with(&prefix))).then_some(items)
}

/// `VIOLETEAR_BENCH_MAP`: place the Family folder's first four photos in Zürich through the core,
/// open the map on the whole library and print its markers fitted to every place once its tiles
/// are asked for, then zoomed into the Alps, where no two markers overlap, then close up over
/// Zürich, where their marker steps off the city's name. Then it moves the four photos across the
/// antimeridian ([`SEAM`]) and shows the Family folder, whose fit frames them the short way with
/// every one shown, and the cluster on the antimeridian shows from either side of it. Last it
/// zooms the whole library's map out by keys and the wheel, which stop where the world fits the
/// view's height and leave the map there, and fans out its largest cluster by a click and by Space, whose markers the
/// arrows walk and which a zoom or Escape folds.
pub fn map(window: &Rc<Window>) {
    let mut step = 0;
    // The fanned marker with the keyboard once Space fanned a cluster out.
    let mut first = None;
    let pressed: Rc<std::cell::Cell<bool>> = Rc::default();
    let press = |steps: String, pressed: &Rc<std::cell::Cell<bool>>| {
        let pressed = pressed.clone();
        pressed.set(false);
        glib::spawn_future_local(async move {
            super::loupe::xtest(&steps).await;
            pressed.set(true);
        });
    };
    // The polls since the fit.
    let mut waited = 0;
    let mut zurich: Vec<String> = Vec::new();
    // The photos shown from west of the antimeridian.
    let mut west = 0;
    poll(window, move |window| {
        super::windows::keep_chrome(window);
        let Some(library) = window.library().filter(|_| WALKED.get()) else {
            return false;
        };
        let Some(library) = library.local() else {
            return false;
        };
        only_in_tmp("map", library.root());
        match step {
            0 => {
                window.show_folder(FAMILY);
                step = 1;
            }
            1 => {
                let Some(items) = shown_in(window, FAMILY) else {
                    return false;
                };
                let plan: Vec<(String, Option<Gps>)> = (items.iter().take(4).enumerate())
                    .map(|(i, item)| {
                        let gps = Gps {
                            lat: ZURICH.0 + 0.001 * i as f64,
                            lon: ZURICH.1,
                            ele: None,
                        };
                        (item.rel(), Some(gps))
                    })
                    .collect();
                zurich = plan.iter().map(|(rel, _)| rel.clone()).collect();
                let (placed, _) = library.geotag(&plan, false);
                println!("bench map geotagged {}", placed.len());
                window.show_folder("");
                press("focus; key ctrl+shift+m".to_string(), &pressed);
                step = 2;
            }
            2 => {
                if window.window.is_adaptive_preview() {
                    fail(
                        "map",
                        "Ctrl+Shift+M brought up libadwaita's adaptive preview",
                    );
                }
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                let (Some(located), (markers, clusters, photos)) = (map.located(), map.counts())
                else {
                    return false;
                };
                if markers == 0 {
                    return false;
                }
                // The fit's own tiles, which libshumate 1.6 leaves unasked without the second
                // look `map::jump` takes. They are asked at the zoom level below the view's, and
                // asked of the bundled source, which answers at once, so `map-loaded` may come
                // before anyone could hear it (libshumate 1.7). Five seconds, polled every 20 ms.
                let asked = crate::map::ASKED.load(std::sync::atomic::Ordering::Relaxed);
                if asked != map.zoom().floor() as i32 {
                    waited += 1;
                    if waited < 250 {
                        return false;
                    }
                    eprintln!(
                        "bench map: the fitted map's tiles were never asked for (last {asked}, zoom {:.2})",
                        map.zoom()
                    );
                    std::process::exit(1);
                }
                println!(
                    "bench map fitted zoom={:.1} markers={markers} clusters={clusters} photos={photos} located={located} tiles=asked",
                    map.zoom()
                );
                if photos != located {
                    eprintln!("bench map: the fit leaves {} photos out", located - photos);
                    std::process::exit(1);
                }
                map.go(ALPS.0, ALPS.1, 13.0);
                let (close, clusters, photos) = map.counts();
                println!("bench map zoom=13 markers={close} clusters={clusters} photos={photos}");
                // The Alps' markers, a few dozen pixels apart, each stepping off those before it.
                let overlaps = map.overlaps();
                println!("bench map apart zoom=13 overlaps={overlaps}");
                if overlaps > 0 {
                    eprintln!("bench map: {overlaps} pairs of the Alps' markers overlap");
                    std::process::exit(1);
                }
                if close <= 1 {
                    eprintln!("bench map: the Alps never parted into clusters");
                    std::process::exit(1);
                }
                // Show on Map's zoom, where Natural Earth's Zürich lies a few dozen pixels from
                // the photos placed there, under their marker until it steps off the name.
                map.go(ZURICH.0, ZURICH.1, crate::map::CLOSE);
                let nudges = map.nudges();
                let moved = nudges.iter().filter(|(x, y)| x.hypot(*y) >= 1.0).count();
                println!("bench map zurich markers={} nudged={moved}", nudges.len());
                if moved == 0 {
                    eprintln!("bench map: the marker over Zürich covers the city's name");
                    std::process::exit(1);
                }
                let plan: Vec<(String, Option<Gps>)> = (zurich.iter().zip(SEAM))
                    .map(|(rel, (lat, lon))| {
                        (
                            rel.clone(),
                            Some(Gps {
                                lat,
                                lon,
                                ele: None,
                            }),
                        )
                    })
                    .collect();
                library.geotag(&plan, true);
                window.show_folder(FAMILY);
                crate::map::open_with(window);
                (step, waited) = (3, 0);
            }
            // The fit across the antimeridian, once its markers are laid out and drawn.
            3 => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                if map.located() != Some(SEAM.len()) {
                    return false;
                }
                let (markers, _, photos) = map.counts();
                let shown = map.shown();
                waited += 1;
                if shown < SEAM.len() && waited < 100 {
                    return false;
                }
                println!(
                    "bench map seam fitted zoom={:.1} markers={markers} photos={photos} shown={shown}",
                    map.zoom()
                );
                if map.zoom() < 5.0 || shown != SEAM.len() {
                    eprintln!(
                        "bench map: the fit across the antimeridian zooms out or leaves photos out"
                    );
                    std::process::exit(1);
                }
                map.go(SEAM[0].0, 179.9, 10.0);
                (step, waited) = (4, 0);
            }
            // The cluster on the antimeridian seen from west of it, then from east of it.
            4 | 5 => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                let shown = map.shown();
                waited += 1;
                if shown < 2 && waited < 100 {
                    return false;
                }
                if step == 4 {
                    west = shown;
                    map.go(SEAM[0].0, -179.9, 10.0);
                    (step, waited) = (5, 0);
                    return false;
                }
                println!("bench map seam joined west={west} east={shown}");
                if (west, shown) != (2, 2) {
                    eprintln!(
                        "bench map: the cluster on the antimeridian shows on one side of it only"
                    );
                    std::process::exit(1);
                }
                window.show_folder("");
                crate::map::open_with(window);
                (step, waited) = (6, 0);
            }
            // The whole library fitted, then zoomed out past the world by keys and the wheel.
            6 => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                if map.located().is_none_or(|located| located <= SEAM.len()) {
                    return false;
                }
                map.go(0.0, 0.0, 0.0);
                press(
                    "move 500 250; focus; key minus; key minus; scroll -6; sleep 0.6".into(),
                    &pressed,
                );
                step = 7;
            }
            7 if pressed.get() => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                let (zoom, floor) = (map.zoom(), map.floor());
                let (lat, lon) = map.centre().unwrap_or_default();
                println!(
                    "bench map floor zoom={zoom:.2} floor={floor:.2} centre={lat:.1},{lon:.1}"
                );
                if zoom < floor - 0.01 || floor <= 0.0 {
                    eprintln!("bench map: the map zoomed out past the world's height");
                    std::process::exit(1);
                }
                if lat.abs().max(lon.abs()) > 0.05 {
                    eprintln!(
                        "bench map: the map moved as the wheel went on at the world's height"
                    );
                    std::process::exit(1);
                }
                let Some(((x, y), _)) = map.cluster_on(window.window.upcast_ref(), 1) else {
                    eprintln!("bench map: no cluster at the world's zoom");
                    std::process::exit(1);
                };
                press(format!("move {x} {y}; down; up; sleep 0.4"), &pressed);
                step = 8;
            }
            // A click fanned the largest cluster out, which Escape folds.
            8 if pressed.get() => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                let Some(((_, _), of)) = map.cluster_on(window.window.upcast_ref(), 0) else {
                    return false;
                };
                let Some((fanned, _)) = map.fanned() else {
                    eprintln!("bench map: a click on a cluster never fanned it out");
                    std::process::exit(1);
                };
                if let Some(dir) = super::windows::shots()
                    && !super::shot(&window.window, &dir.join("fanned-cluster.png"))
                {
                    return false;
                }
                println!("bench map fan clicked markers={fanned} photos={of}");
                if fanned != of.min(16) {
                    eprintln!("bench map: the fan shows {fanned} markers for {of} photos");
                    std::process::exit(1);
                }
                press("key Escape; sleep 0.3".into(), &pressed);
                step = 9;
            }
            // Escape folded it, Space fans it out with the keyboard on its first marker, the
            // arrows walk them and a zoom folds it.
            9 if pressed.get() => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                if map.fanned().is_some() {
                    eprintln!("bench map: Escape never folded the fan");
                    std::process::exit(1);
                }
                map.focus_cluster();
                press("key space".into(), &pressed);
                (step, waited) = (10, 0);
            }
            // Five seconds for the first marker's focus, polled every 20 ms.
            10 if pressed.get() => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                first = map.fanned().and_then(|(_, at)| at);
                waited += 1;
                if first.is_none() && waited < 250 {
                    return false;
                }
                press("key Right; sleep 0.3".into(), &pressed);
                step = 11;
            }
            11 if pressed.get() => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                let right = map.fanned().and_then(|(_, at)| at);
                let at = |at: Option<usize>| at.map_or("none".to_string(), |at| at.to_string());
                println!("bench map fan keys first={} right={}", at(first), at(right));
                if (first, right) != (Some(0), Some(1)) {
                    eprintln!("bench map: Space or the arrows never reached the fan's markers");
                    std::process::exit(1);
                }
                press("key plus; sleep 0.5".into(), &pressed);
                step = 12;
            }
            12 if pressed.get() => {
                let Some(map) = window.map.borrow().clone() else {
                    return false;
                };
                let folded = map.fanned().is_none();
                println!("bench map fan zoomed folded={folded}");
                if !folded {
                    eprintln!("bench map: a zoom never folded the fan");
                    std::process::exit(1);
                }
                return true;
            }
            _ => {}
        }
        false
    });
}

/// `VIOLETEAR_BENCH_GEOTAG`: write a GPX that covers the first half of the Family folder's photos,
/// open the Geotag dialog on that folder with it, scroll over two of its spin buttons, delete the
/// last photo it places and apply its plan, read one photo's place back from its sidecar, then
/// undo and read it again.
pub fn geotag(window: &Rc<Window>) {
    let mut step = 0;
    let mut dialog: Option<Rc<crate::geotag::Geotag>> = None;
    let mut removed: Option<String> = None;
    let scrolled: Rc<RefCell<Option<Vec<Scrolled>>>> = Rc::default();
    poll(window, move |window| {
        let Some(root) = super::root_of(window).filter(|_| WALKED.get()) else {
            return false;
        };
        only_in_tmp("geotag", &root);
        match step {
            0 => {
                window.show_folder(FAMILY);
                step = 1;
            }
            1 => {
                let Some(items) = shown_in(window, FAMILY) else {
                    return false;
                };
                let gpx = root.with_file_name("track.gpx");
                if let Err(e) = std::fs::write(&gpx, track(&items, false)) {
                    eprintln!("bench geotag cannot write {}: {e}", gpx.display());
                    std::process::exit(1);
                }
                let Some(opened) = crate::geotag::open_with(window) else {
                    eprintln!("bench geotag: the dialog did not open");
                    std::process::exit(1);
                };
                opened.load(gpx);
                dialog = Some(opened);
                step = 2;
            }
            2 => {
                let Some((placed, left)) = dialog.as_ref().and_then(|d| d.counts()) else {
                    return false;
                };
                println!("bench geotag matched={placed} unmatched={left}");
                let spins = dialog.as_ref().map(|d| d.spins()).unwrap_or_default();
                let (weak, seen) = (Rc::downgrade(window), scrolled.clone());
                glib::spawn_future_local(async move {
                    if let Some(window) = weak.upgrade() {
                        let scrolled = scroll_over(&window, &spins).await;
                        narrow(&window, &spins[0]).await;
                        seen.replace(Some(scrolled));
                    }
                });
                step = 20;
            }
            // Planned again since the window was narrow.
            20 if dialog.as_ref().is_some_and(|d| d.counts().is_none()) => return false,
            20 => {
                let Some(seen) = scrolled.take() else {
                    return false;
                };
                let said: Vec<String> = (seen.iter())
                    .map(|(over, from, to, top, moved)| {
                        format!("over={over} value={from}->{to} page={top:.0}->{moved:.0}")
                    })
                    .collect();
                println!("bench geotag scroll {}", said.join(" "));
                let passed = |(over, from, to, top, moved): &(bool, f64, f64, f64, f64)| {
                    *over && from == to && moved > top
                };
                if seen.len() != 2 || !seen.iter().all(passed) {
                    eprintln!(
                        "bench geotag: a scroll over a spin button changed it or left the dialog where it was"
                    );
                    std::process::exit(1);
                }
                if !dialog.as_ref().is_some_and(|d| d.draws_line()) {
                    eprintln!("bench geotag: the small map shows no line of the track");
                    std::process::exit(1);
                }
                // A photo gone before the write, which the others go on past.
                let gone = dialog.as_ref().and_then(|d| d.last_placed());
                if let Some(gone) = &gone {
                    let _ = std::fs::remove_file(root.join(gone));
                }
                if let Some(dialog) = dialog.take() {
                    dialog.confirm();
                }
                removed = gone;
                step = 3;
            }
            3 => {
                let Some((written, before, failed)) = GEOTAGGED.with_borrow(Clone::clone) else {
                    return false;
                };
                let Some(rel) = written.first() else {
                    eprintln!("bench geotag wrote nothing");
                    std::process::exit(1);
                };
                let covered = before.iter().all(|(i, _)| written.contains(&i.rel()));
                if failed != 1
                    || removed.as_ref().is_some_and(|r| written.contains(r))
                    || !covered
                    || before.len() != written.len()
                {
                    eprintln!(
                        "bench geotag: the photo deleted ({removed:?}) is among the {} written, or {failed} failed, or Undo covers {} photos",
                        written.len(),
                        before.len()
                    );
                    std::process::exit(1);
                }
                let place = violetear_core::sidecar::read(&root.join(rel))
                    .ok()
                    .and_then(|m| m.gps);
                let Some(place) = place else {
                    eprintln!("bench geotag: {rel}'s sidecar holds no place");
                    std::process::exit(1);
                };
                println!(
                    "bench geotag {rel} lat={:.6} lon={:.6} written={} failed={failed} undo={}",
                    place.lat,
                    place.lon,
                    written.len(),
                    before.len()
                );
                crate::geotag::undo(window, &before);
                step = 4;
            }
            _ => {
                let Some((written, ..)) = GEOTAGGED.with_borrow(Clone::clone) else {
                    return false;
                };
                let rel = &written[0];
                let meta = violetear_core::sidecar::read(&root.join(rel)).unwrap_or_default();
                if meta.gps.is_some() {
                    return false;
                }
                println!("bench geotag undone {rel} place=none");
                return true;
            }
        }
        false
    });
}

/// What a scroll over a spin button did: whether the pointer was over it, its value before and
/// after, and where the dialog's page stood before and after.
type Scrolled = (bool, f64, f64, f64, f64);

/// Scroll a wheel's notch down over each of `spins` in turn through `build-aux/xtest.py`, once
/// the pointer would land on it, as the dialog's opening animation moves it for a moment, or
/// after two and a half seconds.
async fn scroll_over(window: &Window, spins: &[gtk::SpinButton]) -> Vec<Scrolled> {
    let mut seen = Vec::new();
    for spin in spins {
        let Some(page) = spin.ancestor(gtk::ScrolledWindow::static_type()) else {
            continue;
        };
        let Ok(page) = page.downcast::<gtk::ScrolledWindow>() else {
            continue;
        };
        let mut tries = 0;
        let (x, y, over) = loop {
            let bounds = spin.compute_bounds(&window.window);
            let (x, y) = bounds.map_or((0.0, 0.0), |b| (b.center().x(), b.center().y()));
            let picked = (window.window).pick(x.into(), y.into(), gtk::PickFlags::DEFAULT);
            let over = picked
                .is_some_and(|w| w == *spin.upcast_ref::<gtk::Widget>() || w.is_ancestor(spin));
            tries += 1;
            if over || tries == 50 {
                break (x, y, over);
            }
            glib::timeout_future(Duration::from_millis(50)).await;
        };
        let (sx, sy) = window.window.surface_transform();
        let (value, top) = (spin.value(), page.vadjustment().value());
        let at = format!("{:.0} {:.0}", f64::from(x) + sx, f64::from(y) + sy);
        super::loupe::xtest(&format!("move {at}; sleep 0.2; scroll -1; sleep 0.4")).await;
        seen.push((over, value, spin.value(), top, page.vadjustment().value()));
    }
    seen
}

/// Print what the Geotag dialog's page, which holds `spin`, needs of a window of 360 px and what
/// it has there, and fail where that is less.
async fn narrow(window: &Window, spin: &gtk::SpinButton) {
    let (width, height) = (window.window.width(), window.window.height());
    super::loupe::xtest("move 200 5; resize 360 760; sleep 0.8").await;
    let (win, why) = (window.window.downgrade(), "the window never narrowed");
    let narrowed = || (window.window.width() <= 360).then_some(());
    super::soon(&win, 10, "geotag", why, narrowed).await;
    let page = (spin.ancestor(gtk::ScrolledWindow::static_type()))
        .and_downcast::<gtk::ScrolledWindow>()
        .and_then(|page| Some((page.child()?, page.width())));
    let Some((page, has)) = page else {
        super::fail("geotag", "the dialog has no page");
    };
    let needs = page.measure(gtk::Orientation::Horizontal, -1).0;
    println!("bench geotag narrow needs={needs} has={has}");
    if needs > has || has > 360 {
        super::fail("geotag", "the dialog does not fit a window of 360 px");
    }
    super::loupe::xtest(&format!("resize {width} {height}; sleep 0.5")).await;
}

/// A GPX track heading east from Zürich a minute a point, or with `sparse` across the
/// antimeridian from Fiji ten minutes a point, from a point's spacing before the first of `items`
/// was taken to one after the middle one, in the zone the dialog starts on.
pub(super) fn track(items: &[Item], sparse: bool) -> String {
    let ((lat, from), east, every) = match sparse {
        true => ((-16.8, 179.8), 0.05, 10),
        false => (ZURICH, 0.001, 1),
    };
    let taken: Vec<chrono::NaiveDateTime> =
        items.iter().filter_map(|i| i.photo().exif.taken).collect();
    let (first, middle) = (taken[0], taken[taken.len() / 2]);
    let zone = crate::geotag::offset_at(&glib::TimeZone::local(), first).local_minus_utc() / 60;
    let start = first.and_utc() - chrono::Duration::minutes(i64::from(zone) + every);
    let end = middle.and_utc() - chrono::Duration::minutes(i64::from(zone) - every);
    let mut gpx = String::from(
        "<?xml version=\"1.0\"?>\n<gpx version=\"1.1\" creator=\"violetear-bench\" xmlns=\"http://www.topografix.com/GPX/1/1\"><trk><trkseg>\n",
    );
    let mut at = start;
    let mut i = 0;
    while at <= end {
        let lon = from + east * f64::from(i);
        let lon = if lon > 180.0 { lon - 360.0 } else { lon };
        let time = at.format("%Y-%m-%dT%H:%M:%SZ");
        let _ = writeln!(
            gpx,
            "<trkpt lat=\"{lat}\" lon=\"{lon:.4}\"><ele>410</ele><time>{time}</time></trkpt>"
        );
        at += chrono::Duration::minutes(every);
        i += 1;
    }
    gpx.push_str("</trkseg></trk></gpx>\n");
    gpx
}

/// `VIOLETEAR_BENCH_OPEN=<map|seam|info|geotag|geotag-seam|export>`: once the walk has landed, open
/// the Map tab, the Map tab on the Family folder with four photos placed across the antimeridian,
/// the Info pane on a photo placed in Zürich, the Geotag dialog on the Family folder with the
/// drill's track or a sparse one across the antimeridian, or the batch dialog on two photos with
/// an export preset picked, and leave it to the pointer for a screenshot. It prints nothing and
/// does not quit.
pub fn open(window: &Rc<Window>, what: String) {
    let weak = Rc::downgrade(window);
    let mut step = 0;
    glib::timeout_add_local(Duration::from_millis(20), move || {
        let Some(window) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let Some(root) = super::root_of(&window).filter(|_| WALKED.get()) else {
            return glib::ControlFlow::Continue;
        };
        only_in_tmp("open", &root);
        let shown = |folder| shown_in(&window, folder);
        match (what.as_str(), step) {
            ("map", _) => crate::map::open(&window),
            ("export", _) => {
                let Some(grid) = window.grid().filter(|g| g.store.n_items() > 0) else {
                    return glib::ControlFlow::Continue;
                };
                super::edit::keep_web_preset(&window);
                let pair: Vec<Item> = (grid.items())
                    .filter(|i| {
                        i.rel().ends_with("DSCF0401.JPG") || i.rel().ends_with("DSCF0402.JPG")
                    })
                    .collect();
                grid.select_items(&pair);
                if let Some((output, _)) = crate::edit::save::batch(&window) {
                    output.pick_preset(super::edit::WEB);
                }
            }
            (_, 0) => {
                window.show_folder(FAMILY);
                step = 1;
                return glib::ControlFlow::Continue;
            }
            ("seam", _) => {
                let (Some(items), Some(library)) = (shown(FAMILY), window.library()) else {
                    return glib::ControlFlow::Continue;
                };
                let plan: Vec<(String, Option<Gps>)> = (items.iter().zip(SEAM))
                    .map(|(i, (lat, lon))| {
                        (
                            i.rel(),
                            Some(Gps {
                                lat,
                                lon,
                                ele: None,
                            }),
                        )
                    })
                    .collect();
                if let Some(library) = library.local() {
                    library.geotag(&plan, true);
                }
                crate::map::open(&window);
            }
            ("info", _) => {
                let Some(mut items) = shown(FAMILY) else {
                    return glib::ControlFlow::Continue;
                };
                items.retain(|i| i.photo().kind == violetear_core::Kind::Image);
                let gps = Gps {
                    lat: ZURICH.0,
                    lon: ZURICH.1,
                    ele: Some(408.5),
                };
                let meta = Meta {
                    gps: Some(gps),
                    ..items[0].meta()
                };
                crate::cull::write(&window, vec![(items[0].clone(), meta)]);
                if let Some(grid) = window.grid() {
                    grid.select_items(&items[..1]);
                }
                window.show_sidebar();
                window.panes.set_visible_child_name("info");
            }
            (_, _) => {
                let Some(items) = shown(FAMILY) else {
                    return glib::ControlFlow::Continue;
                };
                let gpx = root.with_file_name("track.gpx");
                let _ = std::fs::write(&gpx, track(&items, what == "geotag-seam"));
                if let Some(dialog) = crate::geotag::open_with(&window) {
                    dialog.load(gpx);
                }
            }
        }
        glib::ControlFlow::Break
    });
}

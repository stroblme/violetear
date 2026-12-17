//! `COLIBRI_BENCH_REMOTE`, `COLIBRI_BENCH_DAV` and `COLIBRI_BENCH_DAV_LOADING`: a library
//! elsewhere, opened with no network.
//!
//! The ssh drill serves the library through the `colibri-cli serve` beside the app on a local
//! pipe (`RemoteLibrary::on_pipe`), since neither development machine logs into itself over ssh
//! without a prompt, so only ssh itself is left out. The WebDAV drill serves it through
//! colibri-dav's test server on a local port. Each shows the grid, opens the loupe and rates a
//! photo, reads the sidecar the server wrote back, then saves the photo edited into a folder here
//! with the rating in a sidecar beside it, as Save As does.

use super::dialogs::poll;
use super::{WALKED, only_in_tmp};
use crate::edit::save;
use crate::item::Item;
use crate::source::{Detached, Source};
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_api::{RemoteLibrary, ssh};
use colibri_core::export::ExportOptions;
use colibri_core::{Event, paths};
use colibri_dav::DavLibrary;
use colibri_dav::test_server::Dav;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

thread_local! {
    /// The WebDAV drill's server, which lives as long as the app.
    static SERVER: RefCell<Option<Dav>> = const { RefCell::new(None) };
}

/// Open the library at `root` over a pipe to `colibri-cli serve` and drive it.
pub fn ssh(window: &Rc<Window>, root: PathBuf) {
    only_in_tmp("remote", &root);
    let start = Instant::now();
    let server = (std::env::current_exe().ok()).map(|exe| exe.with_file_name("colibri-cli"));
    let Some(server) = server.filter(|s| s.is_file()) else {
        eprintln!("bench remote needs the colibri-cli beside the app, so run `make cli`");
        std::process::exit(1);
    };
    let Ok(url) = ssh::parse(&format!("ssh://localhost{}", root.display())) else {
        eprintln!("bench remote cannot name {} as an address", root.display());
        std::process::exit(1);
    };
    let (window, served) = (window.clone(), root.clone());
    glib::spawn_future_local(async move {
        let cache = paths::cache_dir().join("remote");
        let opened = off_thread("remote", move || {
            RemoteLibrary::on_pipe(&server, &served, cache)
        });
        let (library, events) = landed("remote", opened.await);
        println!("bench remote opened {} ms", start.elapsed().as_millis());
        let library = Detached::new(library);
        window.show_source(Source::Ssh { library, url }, events);
        drive(&window, "remote", start, root);
    });
}

/// Open the library at `root` through colibri-dav's test server and drive it.
pub fn dav(window: &Rc<Window>, root: PathBuf) {
    only_in_tmp("dav", &root);
    let start = Instant::now();
    let served = Dav::start(&root, true);
    let url = served.url.clone();
    SERVER.set(Some(served));
    let window = window.clone();
    glib::spawn_future_local(async move {
        // The password goes in directly, as no Secret Service answers under the drills' bus.
        let opened = off_thread("dav", move || DavLibrary::open(&url, "test", "secret"));
        let (library, events) = landed("dav", opened.await);
        println!("bench dav opened {} ms", start.elapsed().as_millis());
        window.show_source(Source::Dav(Detached::new(library)), events);
        drive(&window, "dav", start, root);
    });
}

/// Open the library at `root` through colibri-dav's test server, each answer held back 100 ms,
/// and print what the window shows while its photos are on their way and once they have landed,
/// pictured into the folder `COLIBRI_BENCH_DAV_SHOTS` names, if it names one.
pub fn dav_loading(window: &Rc<Window>, root: PathBuf) {
    only_in_tmp("dav-loading", &root);
    let served = Dav::start(&root, true);
    served.slow(Duration::from_millis(100));
    let url = served.url.clone();
    SERVER.set(Some(served));
    let shots = std::env::var_os("COLIBRI_BENCH_DAV_SHOTS").map(PathBuf::from);
    let window = window.clone();
    glib::spawn_future_local(async move {
        let opened = off_thread("dav", move || DavLibrary::open(&url, "test", "secret"));
        let (library, events) = landed("dav-loading", opened.await);
        window.show_source(Source::Dav(Detached::new(library)), events);
        let (mut step, mut said_empty) = (0, false);
        let mut seen: Option<Instant> = None;
        poll(&window, move |window| {
            let Some(grid) = window.grid() else {
                return false;
            };
            let ((places, empty), photos) = (grid.places(), grid.store.n_items());
            let (bar, rows) = (window.busy.shown(), window.folders.waiting());
            said_empty |= empty && !WALKED.get();
            // A picture the renderer could not take yet is taken at the next look.
            let shoot = |name: &str| match &shots {
                Some(dir) => super::shot(&window.window, &dir.join(name)),
                None => true,
            };
            match step {
                0 if places > 0 => {
                    println!("bench dav-loading held places={places} photos={photos} rows={rows}");
                    // A folder of photos opened, whose rows wait for them.
                    for rel in ["2026", "2026/2026-05 Coast"] {
                        window.folders.expand(rel, true);
                    }
                }
                1 if places > 0 && photos > 0 && bar != "off" => {
                    // A while later, as GTK lays the bar's fill out at a frame to come.
                    let seen = *seen.get_or_insert_with(Instant::now);
                    if seen.elapsed() < Duration::from_millis(150) || !shoot("dav-loading.png") {
                        return false;
                    }
                    println!(
                        "bench dav-loading landing photos={photos} places={places} rows={rows} bar={bar}"
                    );
                }
                2 if WALKED.get() && places == 0 && grid.settled() && grid.painted().is_some() => {
                    if !shoot("dav-loaded.png") {
                        return false;
                    }
                    println!(
                        "bench dav-loading landed photos={photos} rows={rows} bar={bar} said-empty={said_empty}"
                    );
                    return true;
                }
                _ => return false,
            }
            step += 1;
            false
        });
    });
}

/// The library a drill opened, or exit 1 with why it did not open.
fn landed<T>(
    drill: &str,
    opened: Option<colibri_api::Result<(T, Receiver<Event>)>>,
) -> (T, Receiver<Event>) {
    match opened {
        Some(Ok(opened)) => opened,
        Some(Err(e)) => {
            eprintln!("bench {drill} cannot open the library: {e}");
            std::process::exit(1);
        }
        None => std::process::exit(1),
    }
}

/// Wait for the grid's thumbnails, say what the library does not offer, open the loupe on the
/// first JPEG, press `3` there and print what its sidecar under `root` holds once written.
fn drive(window: &Rc<Window>, name: &'static str, start: Instant, root: PathBuf) {
    let mut step = 0;
    let mut at = Instant::now();
    poll(window, move |window| match step {
        0 => {
            let grid = window
                .grid()
                .filter(|g| WALKED.get() && g.store.n_items() > 0);
            let Some((grid, painted)) = grid.and_then(|g| Some((g.clone(), g.painted()?))) else {
                return false;
            };
            println!(
                "bench {name} grid {} ms painted={painted}",
                start.elapsed().as_millis()
            );
            let import = window.window.lookup_action("import");
            let offered = import.is_some_and(|a| a.is_enabled());
            println!("bench {name} offered import={offered}");
            // Left to the pointer, for a picture.
            if std::env::var_os("COLIBRI_BENCH_HOLD").is_some() {
                step = 2;
                return false;
            }
            // A JPEG, which the loupe decodes whole, where a video or a raw shows its thumbnail.
            let jpeg = grid.items().position(|i| i.rel().ends_with(".JPG"));
            window.open_loupe(jpeg.unwrap_or(0) as u32);
            at = Instant::now();
            step = 1;
            false
        }
        1 => {
            let Some(loupe) = window.loupe().filter(|l| l.pixels().is_some()) else {
                return false;
            };
            println!("bench {name} loupe {} ms", at.elapsed().as_millis());
            let Some(item) = loupe.item() else {
                return false;
            };
            let rel = item.rel();
            loupe.press(gdk::Key::_3);
            let (window, root, rated) = (window.clone(), root.clone(), Instant::now());
            glib::spawn_future_local(async move {
                window.writes.run(|| ()).await;
                let meta = colibri_core::sidecar::read(&root.join(&rel)).unwrap_or_default();
                println!(
                    "bench {name} rated {rel} rating={} {} ms",
                    meta.rating.unwrap_or(0),
                    rated.elapsed().as_millis()
                );
                save_as(&window, name, &item, &root).await;
                if let Some(app) = window.window.application() {
                    app.quit();
                }
            });
            step = 2;
            false
        }
        _ => false,
    });
}

/// Save `item`, brightened, beside the library at `root` from the copy the editor decoded, as
/// Save As does into a folder here, and fail unless its sidecar carries the rating along.
async fn save_as(window: &Rc<Window>, name: &str, item: &Item, root: &Path) {
    let folder = root.with_file_name("saved");
    let stem = Path::new(&item.rel())
        .file_stem()
        .unwrap_or_default()
        .to_owned();
    let dest = folder.join(stem).with_extension("jpg");
    let _ = std::fs::create_dir_all(&folder);
    window.edit.change("exposure", |p| p.exposure = 0.5);
    let params = window.edit.params(&item.rel());
    let at = Instant::now();
    let opts = ExportOptions::default();
    if let Err(why) = save::save_to(window, item, params, dest.clone(), opts).await {
        eprintln!("bench {name} failed: Save As: {why}");
        std::process::exit(1);
    }
    let rating = colibri_core::sidecar::read(&dest).map(|m| m.rating.unwrap_or(0));
    if !dest.is_file() || !matches!(rating, Ok(3)) {
        eprintln!(
            "bench {name} failed: Save As left {rating:?} beside {}",
            dest.display()
        );
        std::process::exit(1);
    }
    println!(
        "bench {name} saved {} rating=3 {} ms",
        dest.display(),
        at.elapsed().as_millis()
    );
}

/// Serve the library open through the test server and open Add Nextcloud Account… on it, which
/// signs in through its login flow and lists its folders, left to the pointer for a picture.
pub fn nextcloud(window: &Rc<Window>) {
    // It never says it is done, so the window stays.
    let mut asked = false;
    poll(window, move |window| {
        let Some(root) = super::root_of(window).filter(|_| WALKED.get() && !asked) else {
            return false;
        };
        let served = Dav::start(&root, true);
        crate::nextcloud::ask(window, Some(&served.origin), None);
        SERVER.set(Some(served));
        asked = true;
        false
    });
}

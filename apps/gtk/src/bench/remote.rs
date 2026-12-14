//! `COLIBRI_BENCH_REMOTE` and `COLIBRI_BENCH_DAV`: a library elsewhere, opened with no network.
//!
//! The ssh drill serves the library through the `colibri-cli serve` beside the app on a local
//! pipe (`RemoteLibrary::on_pipe`), since neither development machine logs into itself over ssh
//! without a prompt, so only ssh itself is left out. The WebDAV drill serves it through
//! colibri-dav's test server on a local port. Each shows the grid, opens the loupe and rates a
//! photo, then reads the sidecar the server wrote back.

use super::WALKED;
use super::dialogs::{only_in_tmp, poll};
use crate::source::{Detached, Source};
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_api::{RemoteLibrary, ssh};
use colibri_core::{Event, paths};
use colibri_dav::DavLibrary;
use colibri_dav::test_server::Dav;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Instant;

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
/// first photo, press `3` there and print what its sidecar under `root` holds once written.
fn drive(window: &Rc<Window>, name: &'static str, start: Instant, root: PathBuf) {
    let mut step = 0;
    let mut at = Instant::now();
    poll(window, move |window| match step {
        0 => {
            let grid = window
                .grid()
                .filter(|g| WALKED.get() && g.store.n_items() > 0);
            let Some(painted) = grid.and_then(|g| g.painted()) else {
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
            window.open_loupe(0);
            at = Instant::now();
            step = 1;
            false
        }
        1 => {
            let Some(loupe) = window.loupe().filter(|l| l.pixels().is_some()) else {
                return false;
            };
            println!("bench {name} loupe {} ms", at.elapsed().as_millis());
            let rel = loupe.item().map(|item| item.rel()).unwrap_or_default();
            loupe.press(gdk::Key::_3);
            let (writes, app, root, rated) = (
                window.writes.clone(),
                window.window.application(),
                root.clone(),
                Instant::now(),
            );
            glib::spawn_future_local(async move {
                writes.run(|| ()).await;
                let meta = colibri_core::sidecar::read(&root.join(&rel)).unwrap_or_default();
                println!(
                    "bench {name} rated {rel} rating={} {} ms",
                    meta.rating.unwrap_or(0),
                    rated.elapsed().as_millis()
                );
                if let Some(app) = app {
                    app.quit();
                }
            });
            step = 2;
            false
        }
        _ => false,
    });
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

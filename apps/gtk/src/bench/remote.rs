//! `VIOLETEAR_BENCH_REMOTE`, `VIOLETEAR_BENCH_DAV` and their `_LOADING`: a library elsewhere,
//! opened with no network.
//!
//! The ssh drill serves the library through the `violetear-cli serve` beside the app on a local
//! pipe (`RemoteLibrary::on_pipe`), since neither development machine logs into itself over ssh
//! without a prompt, so only ssh itself is left out. The WebDAV drill serves it through
//! violetear-dav's test server on a local port. Each shows the grid, opens the loupe and rates a
//! photo, reads the sidecar the server wrote back, then saves the photo edited into a folder here
//! with the rating in a sidecar beside it, as Save As does.

use super::dialogs::poll;
use super::{WALKED, fail, only_in_tmp, quit, soon};
use crate::edit::save;
use crate::item::Item;
use crate::keyring;
use crate::source::{Detached, Source};
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use violetear_api::{RemoteLibrary, ssh};
use violetear_core::config::NextcloudAccount;
use violetear_core::export::ExportOptions;
use violetear_core::{Event, paths, sidecar};
use violetear_dav::DavLibrary;
use violetear_dav::test_server::{Dav, Request};

thread_local! {
    /// The WebDAV drill's server, which lives as long as the app.
    static SERVER: RefCell<Option<Dav>> = const { RefCell::new(None) };
}

/// Open the library at `root` over a pipe to `violetear-cli serve` and drive it.
pub fn ssh(window: &Rc<Window>, root: PathBuf) {
    only_in_tmp("remote", &root);
    let start = Instant::now();
    let server = (std::env::current_exe().ok()).map(|exe| exe.with_file_name("violetear-cli"));
    let Some(server) = server.filter(|s| s.is_file()) else {
        eprintln!("bench remote needs the violetear-cli beside the app, so run `make cli`");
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

/// Open the library at `root` through violetear-dav's test server and drive it.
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

/// How many photos the ssh loading drill adds to its library, a few of the 256 the host's walk
/// lands at a time, so some have landed while it waits for the last.
const MORE: usize = 1_000;

/// Fill the library at `root` with [`MORE`] photos, hard links of one, and a copy of it, which the
/// host reads last, as the newest. Its walk waits there until the file answered is dropped, since
/// the lease on it (`man 2 fcntl`) holds back whoever opens it, for 45 s at most.
fn fill(root: &Path) -> std::io::Result<File> {
    let photo = root.join("2025/2025-08 Alps/IMG_0105.JPG");
    let (more, last) = (root.join("More"), root.join("More/last.JPG"));
    std::fs::create_dir(&more)?;
    (0..MORE).try_for_each(|i| std::fs::hard_link(&photo, more.join(format!("{i}.JPG"))))?;
    std::fs::copy(&photo, &last)?;
    let last = File::open(&last)?;
    // SAFETY: neither call takes a pointer of ours. The signal tells of the host's open, and unless
    // ignored it ends the app.
    let leased = unsafe {
        libc::signal(libc::SIGIO, libc::SIG_IGN);
        libc::fcntl(last.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK)
    };
    match leased {
        0 => Ok(last),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Open the library at `root` through violetear-dav's test server, each answer held back 100 ms, or
/// on a host whose walk waits at its last photo ([`fill`]), and print what the window shows while
/// its photos are on their way and once they have landed, pictured into the folder
/// `VIOLETEAR_BENCH_LOADING_SHOTS` names, if it names one.
pub fn loading(window: &Rc<Window>, root: PathBuf, dav: bool) {
    let drill = if dav { "dav-loading" } else { "remote-loading" };
    only_in_tmp(drill, &root);
    let mut held = (!dav).then(|| {
        fill(&root).unwrap_or_else(|e| fail(drill, &format!("cannot fill {}: {e}", root.display())))
    });
    let shots = std::env::var_os("VIOLETEAR_BENCH_LOADING_SHOTS").map(PathBuf::from);
    let window = window.clone();
    glib::spawn_future_local(async move {
        let (source, events) = open(drill, &root, dav, Duration::from_millis(100)).await;
        window.show_source(source, events);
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
                    println!("bench {drill} held places={places} photos={photos} rows={rows}");
                    // A folder of photos opened, whose rows wait for them.
                    for rel in ["2026", "2026/2026-05 Coast"] {
                        window.folders.expand(rel, true);
                    }
                }
                1 if places > 0 && photos > 0 && bar != "off" => {
                    // A while later, as GTK lays the bar's fill out at a frame to come.
                    let seen = *seen.get_or_insert_with(Instant::now);
                    if seen.elapsed() < Duration::from_millis(150)
                        || !shoot(&format!("{drill}.png"))
                    {
                        return false;
                    }
                    println!(
                        "bench {drill} landing photos={photos} places={places} rows={rows} bar={bar}"
                    );
                    // The host's walk goes on.
                    held.take();
                }
                2 if WALKED.get() && places == 0 && grid.settled() && grid.painted().is_some() => {
                    if !shoot(&format!("{}ed.png", drill.trim_end_matches("ing"))) {
                        return false;
                    }
                    println!(
                        "bench {drill} landed photos={photos} rows={rows} bar={bar} said-empty={said_empty}"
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

/// The library at `root` for the drill `drill`, served over WebDAV by violetear-dav's test server,
/// each answer held back `slow`, or by `violetear-cli serve` on a pipe.
async fn open(drill: &str, root: &Path, dav: bool, slow: Duration) -> (Source, Receiver<Event>) {
    if dav {
        let served = Dav::start(root, true);
        served.slow(slow);
        let url = served.url.clone();
        SERVER.set(Some(served));
        let opened = off_thread("dav", move || DavLibrary::open(&url, "test", "secret"));
        let (library, events) = landed(drill, opened.await);
        return (Source::Dav(Detached::new(library)), events);
    }
    let exe = std::env::current_exe().ok();
    let server = exe.map(|exe| exe.with_file_name("violetear-cli"));
    let Some(server) = server.filter(|s| s.is_file()) else {
        fail(drill, "it needs the violetear-cli beside the app");
    };
    let Ok(url) = ssh::parse(&format!("ssh://localhost{}", root.display())) else {
        fail(drill, "the library has no address");
    };
    let (cache, served) = (paths::cache_dir().join("remote"), root.to_path_buf());
    let opened = off_thread("remote", move || {
        RemoteLibrary::on_pipe(&server, &served, cache)
    });
    let (library, events) = landed(drill, opened.await);
    let library = Detached::new(library);
    (Source::Ssh { library, url }, events)
}

/// The library a drill opened, or exit 1 with why it did not open.
fn landed<T>(
    drill: &str,
    opened: Option<violetear_api::Result<(T, Receiver<Event>)>>,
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
            if std::env::var_os("VIOLETEAR_BENCH_HOLD").is_some() {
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
                let meta = violetear_core::sidecar::read(&root.join(&rel)).unwrap_or_default();
                println!(
                    "bench {name} rated {rel} rating={} {} ms",
                    meta.rating.unwrap_or(0),
                    rated.elapsed().as_millis()
                );
                save_as(&window, name, &item, &root).await;
                quit(&window.window.downgrade());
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
    let rating = violetear_core::sidecar::read(&dest).map(|m| m.rating.unwrap_or(0));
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

/// `VIOLETEAR_BENCH_CONNECTING`, with a folder and an `ssh` in `PATH` that never answers: types an
/// address into Open Remote Library, connects by Return and closes it by Escape, where a warning of
/// GTK's ends the launch, and prints `bench connecting typed`. Then it picks a library on a host
/// from Open Recent, picks it again from a second window and in the first,
/// and prints `bench connecting windows=1 dialogs=1` where the one connection stayed alone, the
/// second window gone as it holds nothing, then `bench connecting again=1` once the connection
/// cancelled is asked for again. It exits 1 otherwise.
pub fn connecting(window: &Rc<Window>) {
    const ADDRESS: &str = "ssh://nobody@host.invalid/photos";
    let (window, win) = (window.clone(), window.window.downgrade());
    glib::spawn_future_local(async move {
        let why = "the library never opened";
        soon(&win, 10, "connecting", why, || WALKED.get().then_some(())).await;
        let shell = window.shell.clone();
        let dialogs = || -> u32 {
            let windows = shell.windows();
            windows.iter().map(|w| w.window.dialogs().n_items()).sum()
        };
        let pause = || glib::timeout_future(Duration::from_millis(1500));
        // Return leaves the row insensitive with the keyboard in it, for longer than a blink of its
        // cursor, at which GTK warns of an entry that never heard its focus go.
        super::loupe::xtest("move 150 400; focus").await;
        crate::connect::ask(&window, Some("ssh://nobody@host.invalid/typed"), false);
        let row = || {
            GtkWindowExt::focus(&window.window)?
                .is::<gtk::Text>()
                .then_some(())
        };
        soon(
            &win,
            10,
            "connecting",
            "the address never had the keyboard",
            row,
        )
        .await;
        super::loupe::xtest("key Return; sleep 1.5").await;
        if dialogs() != 1 || row().is_some() {
            fail("connecting", "Return never connected to the address typed");
        }
        super::loupe::xtest("key Escape").await;
        let why = "Escape never closed the dialog that connects";
        soon(&win, 10, "connecting", why, || {
            (dialogs() == 0).then_some(())
        })
        .await;
        println!("bench connecting typed");
        let _ = WidgetExt::activate_action(&window.window, "app.new-window", None);
        shell.open_recent(&window, ADDRESS, false);
        pause().await;
        let second = shell.windows().get(1).cloned();
        let Some(second) = second.filter(|_| dialogs() == 1) else {
            fail("connecting", "no second window, or no dialog that connects");
        };
        shell.open_recent(&second, ADDRESS, false);
        shell.open_recent(&window, ADDRESS, false);
        pause().await;
        let (windows, dialogs_now) = (shell.windows().len(), dialogs());
        println!("bench connecting windows={windows} dialogs={dialogs_now}");
        if (windows, dialogs_now) != (1, 1) {
            fail("connecting", "a second pick started a second connection");
        }
        if let Some(dialog) = window.window.visible_dialog() {
            dialog.close();
        }
        let why = "the dialog never closed";
        soon(&win, 10, "connecting", why, || {
            (dialogs() == 0).then_some(())
        })
        .await;
        shell.open_recent(&window, ADDRESS, false);
        pause().await;
        println!("bench connecting again={}", dialogs());
        if dialogs() != 1 {
            fail(
                "connecting",
                "a cancelled connection kept its library from being asked for",
            );
        }
        quit(&win);
    });
}

/// `VIOLETEAR_BENCH_DAV_AGAIN`: picks the library at `root`, served by the test server as an
/// account's whose app password has been revoked, among the recent ones, so it is signed in again
/// and opens, then goes to another library and picks it once more, which the password kept opens
/// with no sign-in. A keyring daemon of the drill's own on the launch's bus keeps the passwords.
pub fn again(window: &Rc<Window>, root: PathBuf) {
    const DRILL: &str = "dav-again";
    only_in_tmp(DRILL, &root);
    let (window, win) = (window.clone(), window.window.downgrade());
    glib::spawn_future_local(async move {
        let scratch = root.parent().unwrap_or(&root);
        if !keyring::scratch(scratch) {
            println!("bench {DRILL} skipped: gnome-keyring-daemon is not installed");
            return quit(&win);
        }
        let served = Dav::start(&root, true);
        let (server, login) = (served.origin.clone(), "test@example.org");
        if let Err(e) = keyring::store(&server, login, "revoked").await {
            fail(DRILL, &format!("the keyring keeps nothing: {e}"));
        }
        let account = NextcloudAccount {
            server: server.clone(),
            login: login.to_string(),
            user: "test".to_string(),
            folders: vec![String::new()],
        };
        window.shell.update(|c| c.nextcloud.push(account));
        let opened = |address: &str| {
            let there = window.library()?.address() == address;
            (there && window.window.visible_dialog().is_none()).then_some(())
        };
        let shown = || (window.grid()?.store.n_items() > 0).then_some(());
        // How often its password was refused and how often a sign-in began.
        let asked = || {
            let requests = served.requests();
            let sign_in = |r: &Request| r.path.starts_with("/index.php/login/v2");
            let before = requests.iter().take_while(|r| !sign_in(r)).count();
            (before, requests.iter().filter(|r| sign_in(r)).count())
        };
        let url = served.url.trim_end_matches('/');
        window.shell.open_recent(&window, url, true);
        let why = "a password refused never had the account signed in again and its library opened";
        soon(&win, 30, DRILL, why, || opened(url).and_then(|()| shown())).await;
        let kept = keyring::lookup(&server, login).await;
        let (refused, sign_ins) = asked();
        println!("bench {DRILL} signed in refused={refused} sign-ins={sign_ins} kept={kept:?}");
        if (refused, sign_ins) != (1, 1) || kept != Ok(Some("secret".to_string())) {
            fail(
                DRILL,
                "it signed in without asking first, or kept another password",
            );
        }
        let other = root.with_file_name("library");
        let other = other.display().to_string();
        window.shell.open_recent(&window, &other, true);
        let why = "another library never opened in its place";
        soon(&win, 30, DRILL, why, || opened(&other)).await;
        let recent = window.shell.config.borrow().recent_libraries.clone();
        let Some(recent) = recent.iter().find(|p| p.as_os_str() == url) else {
            fail(DRILL, "it is not among the recent libraries");
        };
        window
            .shell
            .open_recent(&window, &recent.display().to_string(), true);
        let why = "the password kept never opened it again";
        soon(&win, 30, DRILL, why, || opened(url).and_then(|()| shown())).await;
        println!("bench {DRILL} reopened sign-ins={}", asked().1);
        if asked().1 != 1 {
            fail(DRILL, "it had the account signed in once more");
        }
        quit(&win);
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

/// A write a library elsewhere offers, which a drill of [`LEGS`] makes once its grid is up.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leg {
    Delete,
    Rename,
    Geotag,
    Duplicates,
    Batch,
    Import,
}

/// The drills of writes on a library elsewhere, each the variable naming the library, whether it
/// is served over WebDAV (else through `violetear-cli serve` on a pipe), and the write.
const LEGS: [(&str, bool, Leg); 11] = [
    ("VIOLETEAR_BENCH_REMOTE_DELETE", false, Leg::Delete),
    ("VIOLETEAR_BENCH_DAV_DELETE", true, Leg::Delete),
    ("VIOLETEAR_BENCH_REMOTE_RENAME", false, Leg::Rename),
    ("VIOLETEAR_BENCH_DAV_RENAME", true, Leg::Rename),
    ("VIOLETEAR_BENCH_REMOTE_GEOTAG", false, Leg::Geotag),
    ("VIOLETEAR_BENCH_DAV_GEOTAG", true, Leg::Geotag),
    ("VIOLETEAR_BENCH_REMOTE_DUPLICATES", false, Leg::Duplicates),
    ("VIOLETEAR_BENCH_REMOTE_BATCH", false, Leg::Batch),
    ("VIOLETEAR_BENCH_DAV_BATCH", true, Leg::Batch),
    ("VIOLETEAR_BENCH_REMOTE_IMPORT", false, Leg::Import),
    ("VIOLETEAR_BENCH_DAV_IMPORT", true, Leg::Import),
];

/// The RAW+JPEG pair the delete legs delete as a closed stack.
const PAIR: &str = "2025/2025-08 Alps/IMG_0102.JPG";

/// Run the drill of [`LEGS`] whose variable names a library, opened as [`ssh`] or [`dav`] opens
/// it, then quit.
pub fn legs(window: &Rc<Window>) {
    for (var, dav, leg) in LEGS {
        let Some(root) = std::env::var_os(var).map(PathBuf::from) else {
            continue;
        };
        let drill = (var.trim_start_matches("VIOLETEAR_BENCH_"))
            .to_lowercase()
            .replace('_', "-");
        only_in_tmp(&drill, &root);
        let window = window.clone();
        glib::spawn_future_local(async move {
            let (source, events) = open(&drill, &root, dav, Duration::ZERO).await;
            window.show_source(source, events);
            let win = window.window.downgrade();
            let why = "the grid never showed the library's photos";
            soon(&win, 30, &drill, why, || {
                let grid = window.grid()?;
                (WALKED.get() && grid.store.n_items() > 0 && grid.settled()).then_some(())
            })
            .await;
            match leg {
                Leg::Delete => delete(&window, &drill, &root, dav).await,
                Leg::Rename => rename(&window, &drill, &root).await,
                Leg::Geotag => geotag(&window, &drill, &root).await,
                Leg::Duplicates => duplicates(&window, &drill, &root).await,
                Leg::Batch => batch(&window, &drill, &root).await,
                Leg::Import => import(&window, &drill, &root, dav).await,
            }
            quit(&win);
        });
    }
}

/// Delete the closed stack of [`PAIR`] by Move to Trash…, answering its one question as a click
/// would, since an `AdwAlertDialog` takes none under Xvfb, and print it as `bench <drill> asked
/// "<heading>" "<body>"`, which over WebDAV is the test server's Nextcloud trash and else Delete
/// Permanently?, pictured into `VIOLETEAR_BENCH_ELSEWHERE_SHOT` where it names a file. It
/// prints `bench <drill> deleted photos=<n> files=<m> next=<rel>` once the stack's photos and
/// sidecars are gone from the library and the grid selects the photo after it. On a host, whose
/// news come at once, it then opens that photo in the loupe and removes it as another tool there
/// would, and prints `bench <drill> removed loupe=<rel>` once the loupe has stepped on.
async fn delete(window: &Rc<Window>, drill: &str, root: &Path, dav: bool) {
    let win = window.window.downgrade();
    let Some(grid) = window.grid() else {
        fail(drill, "no grid");
    };
    let why = "the grid shows no closed stack of IMG_0102";
    let stack = soon(&win, 10, drill, why, || {
        grid.closed().into_iter().find(|s| s.top().rel == PAIR)
    })
    .await;
    let mut files = Vec::new();
    for photo in &stack.photos {
        let path = root.join(&photo.rel);
        files.extend(Some(sidecar::path_for(&path)).filter(|s| s.is_file()));
        files.push(path);
    }
    let items: Vec<Item> = grid.items().collect();
    let at = items.iter().position(|i| i.rel() == PAIR);
    let Some((top, next)) = at.and_then(|at| Some((items[at].clone(), items.get(at + 1)?.clone())))
    else {
        fail(drill, "the grid lists no photo after IMG_0102");
    };
    grid.select_items(std::slice::from_ref(&top));
    let trash = window.window.lookup_action("trash");
    if !trash.is_some_and(|a| a.is_enabled()) {
        fail(drill, "Move to Trash… is not offered");
    }
    let _ = WidgetExt::activate_action(&window.window, "win.trash", None);
    let why = "the question never came";
    let dialog = soon(&win, 10, drill, why, || {
        let asked = (window.window.visible_dialog()).and_downcast::<adw::AlertDialog>();
        asked.filter(|d| d.has_response("delete"))
    })
    .await;
    let heading = dialog.heading().unwrap_or_default();
    println!("bench {drill} asked \"{heading}\" \"{}\"", dialog.body());
    // The test server keeps a trash bin as Nextcloud does, where a host has none.
    let wanted = match dav {
        true => "Move 2 Photos to Nextcloud's Trash?",
        false => "Delete Permanently?",
    };
    if heading != wanted {
        fail(drill, &format!("the question is not {wanted}"));
    }
    shot_elsewhere(window).await;
    dialog.emit_by_name::<()>("response", &[&"delete"]);
    dialog.close();
    let why = "the files never went, or the grid never let go of the stack or selected the photo after it";
    soon(&win, 10, drill, why, || {
        let gone = files.iter().all(|f| !f.exists());
        let listed = grid.items().any(|i| i.rel() == PAIR);
        (gone && !listed && grid.settled() && grid.selected() == [next.clone()]).then_some(())
    })
    .await;
    println!(
        "bench {drill} deleted photos={} files={} next={}",
        stack.photos.len(),
        files.len(),
        next.rel()
    );
    if dav {
        return;
    }
    let at = grid.items().position(|i| i == next);
    let Some((at, after)) = at.and_then(|at| Some((at, grid.items().nth(at + 1)?))) else {
        fail(drill, "the grid lists no photo after the next");
    };
    window.open_loupe(at as u32);
    if let Err(e) = std::fs::remove_file(root.join(next.rel())) {
        fail(drill, &format!("cannot remove {}: {e}", next.rel()));
    }
    let why = "the loupe never stepped on from a photo removed on the host";
    soon(&win, 10, drill, why, || {
        (window.loupe()?.item()? == after).then_some(())
    })
    .await;
    println!("bench {drill} removed loupe={}", after.rel());
}

/// Picture the window with the dialog open on it into `VIOLETEAR_BENCH_ELSEWHERE_SHOT`, where it
/// names a file, once the dialog has come up.
async fn shot_elsewhere(window: &Rc<Window>) {
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_ELSEWHERE_SHOT") {
        glib::timeout_future(Duration::from_millis(500)).await;
        super::tree::next_frame(window).await;
        super::shot(&window.window, Path::new(&shot));
    }
}

/// The photo the rename leg renames, and the name `{name}-r` gives it.
const RENAMED: (&str, &str) = (
    "2025/2025-03 Lisbon/DSCF0004.JPG",
    "2025/2025-03 Lisbon/DSCF0004-r.JPG",
);

/// Rename the first photo of [`RENAMED`] by `{name}-r` through the Rename dialog, planned and run
/// on the host or the server, and print `bench <drill> renamed <rel>` once the library there holds
/// it under the new name and the grid's item has taken it, the dialog with its plan pictured into
/// `VIOLETEAR_BENCH_ELSEWHERE_SHOT` where it names a file. Then walk the window's history back and
/// print `bench <drill> undone <rel>` once the library holds it under its name again.
async fn rename(window: &Rc<Window>, drill: &str, root: &Path) {
    let win = window.window.downgrade();
    let Some(grid) = window.grid() else {
        fail(drill, "no grid");
    };
    let (from, to) = RENAMED;
    let Some(item) = grid.items().find(|i| i.rel() == from) else {
        fail(drill, &format!("the grid does not list {from}"));
    };
    grid.select_items(std::slice::from_ref(&item));
    let offered = window.window.lookup_action("rename");
    if !offered.is_some_and(|a| a.is_enabled()) {
        fail(drill, "Rename… is not offered");
    }
    let _ = WidgetExt::activate_action(&window.window, "win.rename", None);
    let why = "the Rename dialog never opened";
    let dialog = soon(&win, 10, drill, why, || window.renaming.borrow().clone()).await;
    dialog.set_template("{name}-r");
    let why = "the plan never came from the host";
    soon(&win, 10, drill, why, || dialog.ready().then_some(())).await;
    shot_elsewhere(window).await;
    dialog.confirm();
    let at = |rel: &str| root.join(rel).exists();
    let why = "the host never held the photo under its new name, or the grid's item never took it";
    soon(&win, 10, drill, why, || {
        (at(to) && !at(from) && item.rel() == to).then_some(())
    })
    .await;
    println!("bench {drill} renamed {to}");
    window.walk_history(true);
    let why = "the window's Undo never gave the photo its name back on the host";
    soon(&win, 10, drill, why, || {
        (at(from) && !at(to) && item.rel() == from).then_some(())
    })
    .await;
    println!("bench {drill} undone {from}");
}

/// Geotag the Family folder's photos from a GPX written beside the library, which covers the first
/// half of them, through the Geotag dialog, written in one call on a host and photo by photo over
/// WebDAV, and print `bench <drill> placed=<n> <rel> lat=<..> lon=<..>` once the first photo's
/// sidecar holds its place. Then run the toast's Undo and print `bench <drill> undone <rel>
/// place=none` once the place is gone from it again.
async fn geotag(window: &Rc<Window>, drill: &str, root: &Path) {
    use super::places::{FAMILY, last_geotagged, shown_in, track};
    let win = window.window.downgrade();
    window.show_folder(FAMILY);
    let why = "the grid never showed the Family folder";
    let items = soon(&win, 10, drill, why, || shown_in(window, FAMILY)).await;
    let gpx = root.with_file_name("track.gpx");
    if let Err(e) = std::fs::write(&gpx, track(&items, false)) {
        fail(drill, &format!("cannot write {}: {e}", gpx.display()));
    }
    let offered = window.window.lookup_action("geotag");
    if !offered.is_some_and(|a| a.is_enabled()) {
        fail(drill, "Geotag from GPX… is not offered");
    }
    let Some(dialog) = crate::geotag::open_with(window) else {
        fail(drill, "the Geotag dialog did not open");
    };
    dialog.load(gpx);
    let why = "the dialog never planned the track";
    let (placed, _) = soon(&win, 10, drill, why, || dialog.counts()).await;
    dialog.confirm();
    let why = "the places were never written";
    let (written, before, failed) = soon(&win, 20, drill, why, last_geotagged).await;
    let Some(rel) = written.first().cloned() else {
        fail(drill, "nothing was written");
    };
    if failed != 0 || written.len() != placed || before.len() != placed {
        fail(
            drill,
            &format!(
                "{} of {placed} were written, {failed} failed",
                written.len()
            ),
        );
    }
    let place = || sidecar::read(&root.join(&rel)).ok().and_then(|m| m.gps);
    let Some(gps) = place() else {
        fail(drill, &format!("{rel}'s sidecar holds no place"));
    };
    println!(
        "bench {drill} placed={placed} {rel} lat={:.6} lon={:.6}",
        gps.lat, gps.lon
    );
    crate::geotag::undo(window, &before);
    let why = "the Undo never took the place back";
    soon(&win, 20, drill, why, || place().is_none().then_some(())).await;
    println!("bench {drill} undone {rel} place=none");
}

/// The photo the duplicates leg copies, and its copy.
const COPIED: (&str, &str) = (
    "2025/2025-08 Alps/IMG_0105.JPG",
    "2025/2025-08 Alps/IMG_0105-copy.JPG",
);

/// Copy the first photo of [`COPIED`] on the host, open Find Duplicates…, whose hashes are read
/// on the host, and print `bench <drill> groups=<n> <paths>` once a group holds the photo and its
/// copy.
async fn duplicates(window: &Rc<Window>, drill: &str, root: &Path) {
    let win = window.window.downgrade();
    let (photo, copy) = COPIED;
    if let Err(e) = std::fs::copy(root.join(photo), root.join(copy)) {
        fail(drill, &format!("cannot copy {photo}: {e}"));
    }
    let offered = window.window.lookup_action("find-duplicates");
    if !offered.is_some_and(|a| a.is_enabled()) {
        fail(drill, "Find Duplicates… is not offered");
    }
    window.find_groups(crate::groups::Find::Duplicates);
    let why = "the duplicates never listed the copy with its photo";
    let (groups, group) = soon(&win, 20, drill, why, || {
        let groups = window.groups.borrow().as_ref()?.listed()?;
        let both = |g: &&Vec<String>| g.iter().any(|r| r == photo) && g.iter().any(|r| r == copy);
        let group = groups.iter().find(both)?.clone();
        Some((groups.len(), group))
    })
    .await;
    println!("bench {drill} groups={groups} {}", group.join(","));
}

/// Save three JPEGs, the first two rated, into a folder here through the
/// batch dialog, the third removed on the host or the server once the dialog is up, and print
/// `bench <drill> saved=2 failed=1 ratings=<r>,<r>` once the two are there with their ratings
/// beside them and the third alone failed, the dialog pictured into
/// `VIOLETEAR_BENCH_ELSEWHERE_SHOT` where it names a file.
async fn batch(window: &Rc<Window>, drill: &str, root: &Path) {
    let win = window.window.downgrade();
    let Some(grid) = window.grid() else {
        fail(drill, "no grid");
    };
    // The grid may still be taking in the photos as they come.
    let why = "the grid lists no two rated JPEGs and one without a rating";
    let (rated, gone) = soon(&win, 20, drill, why, || {
        let jpegs = grid.items().filter(|i| i.rel().ends_with(".JPG"));
        let (rated, plain): (Vec<Item>, Vec<Item>) = jpegs.partition(|i| i.meta().rating.is_some());
        Some((rated.get(..2)?.to_vec(), plain.first()?.clone()))
    })
    .await;
    let picked = [rated, vec![gone.clone()]].concat();
    grid.select_items(&picked);
    let offered = window.window.lookup_action("batch");
    if !offered.is_some_and(|a| a.is_enabled()) {
        fail(drill, "Apply a Preset to the Selection… is not offered");
    }
    let Some((output, button)) = save::batch(window) else {
        fail(drill, "the batch dialog did not open");
    };
    let folder = root.with_file_name("batch");
    output.folder.replace(folder.clone());
    shot_elsewhere(window).await;
    if let Err(e) = std::fs::remove_file(root.join(gone.rel())) {
        fail(drill, &format!("cannot remove {}: {e}", gone.rel()));
    }
    // The grid may sort them another way than they were picked.
    let order: Vec<Item> = grid.selected();
    button.emit_clicked();
    let why = "the batch never ended";
    let results = soon(&win, 30, drill, why, super::edit::take_exported).await;
    let mut ratings = Vec::new();
    for (item, result) in order.iter().zip(&results) {
        match result {
            Ok(saved) if *item != gone => {
                let rating = sidecar::read(saved).ok().and_then(|m| m.rating);
                if rating != item.meta().rating || !saved.starts_with(&folder) {
                    fail(
                        drill,
                        &format!("{} has the rating {rating:?}", saved.display()),
                    );
                }
                ratings.push(rating.unwrap_or(0).to_string());
            }
            Err(_) if *item == gone => {}
            _ => fail(drill, &format!("{} ended as {result:?}", item.rel())),
        }
    }
    let failed = results.len() - ratings.len();
    println!(
        "bench {drill} saved={} failed={failed} ratings={}",
        ratings.len(),
        ratings.join(",")
    );
    // The toast that names the one photo that failed.
    shot_after(window).await;
}

/// Picture the window as a leg left it into `VIOLETEAR_BENCH_ELSEWHERE_AFTER`, where it names a
/// file.
async fn shot_after(window: &Rc<Window>) {
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_ELSEWHERE_AFTER") {
        glib::timeout_future(Duration::from_millis(800)).await;
        super::tree::next_frame(window).await;
        super::shot(&window.window, Path::new(&shot));
    }
}

/// Import a card beside the library, the photos of the Alps folder with their sidecars, through the
/// Import dialog into a new folder there, the dialog with its plan pictured into
/// `VIOLETEAR_BENCH_ELSEWHERE_SHOT` where it names a file, and print `bench <drill> copied=<n>
/// again=0 skipped=<n>` once each file lies there byte for byte, the grid lists the photos and a
/// second import skips them all, the card as it was. Over WebDAV it then imports the card into
/// another folder with the link broken off on the way, pictured into
/// `VIOLETEAR_BENCH_ELSEWHERE_AFTER`, and once more with the link back, and prints `bench
/// dav-import cut arrived=<n> then=<m>` once every photo lies there once under its own name.
async fn import(window: &Rc<Window>, drill: &str, root: &Path, dav: bool) {
    let card = root.with_file_name("card");
    if let Err(e) = copy_files(&root.join("2025/2025-08 Alps"), &card) {
        fail(drill, &format!("cannot fill {}: {e}", card.display()));
    }
    let on_card = files_in(&card);
    let offered = window.window.lookup_action("import");
    if !offered.is_some_and(|a| a.is_enabled()) {
        fail(drill, "Import… is not offered");
    }
    let (first, skipped) = import_into(window, drill, &card, "New", true).await;
    if skipped != 0 || files_in(&root.join("New")) != on_card {
        let there = files_in(&root.join("New")).into_keys().collect::<Vec<_>>();
        fail(
            drill,
            &format!("{first} were copied, and there are {there:?}"),
        );
    }
    let win = window.window.downgrade();
    let why = "the grid never listed the photos imported";
    let photos =
        || (on_card.keys()).filter(|name| violetear_core::Kind::of(name.as_ref()).is_some());
    soon(&win, 40, drill, why, || {
        let heard = photos().all(|name| super::dialogs::heard_of(&format!("New/{name}")));
        let grid = window.grid()?;
        (heard && grid.items().any(|i| i.rel().starts_with("New/"))).then_some(())
    })
    .await;
    let (again, skipped) = import_into(window, drill, &card, "New", false).await;
    println!("bench {drill} copied={first} again={again} skipped={skipped}");
    if (again, skipped) != (0, first) || files_in(&card) != on_card {
        fail(
            drill,
            "a second import copied photos again, or the card changed",
        );
    }
    if !dav {
        return shot_after(window).await;
    }
    let sever = |at| SERVER.with_borrow(|s| s.as_ref().map(|s| s.sever(at)));
    // Far enough for a photo at least to have landed, and well before the last.
    sever(Some((9, false)));
    let (arrived, _) = import_into(window, drill, &card, "Cut", false).await;
    shot_after(window).await;
    // Taken out of the cell first, which the dialog empties as it closes.
    let dialog = window.importing.borrow().clone();
    if let Some(dialog) = dialog {
        dialog.cancel();
    }
    sever(None);
    let (then, skipped) = import_into(window, drill, &card, "Cut", false).await;
    println!("bench {drill} cut arrived={arrived} then={then}");
    if arrived == 0 || then == 0 || skipped < arrived || files_in(&root.join("Cut")) != on_card {
        let there = files_in(&root.join("Cut")).into_keys().collect::<Vec<_>>();
        fail(
            drill,
            &format!("{skipped} were skipped, and there are {there:?}"),
        );
    }
}

/// Import `card` into the folder `folder` of the library through the Import dialog, pictured with
/// its plan where `shoot`, answering what it copied and what its plan skipped. The dialog is left
/// up where a photo failed.
async fn import_into(
    window: &Rc<Window>,
    drill: &str,
    card: &Path,
    folder: &str,
    shoot: bool,
) -> (usize, usize) {
    let win = window.window.downgrade();
    let template = format!("{folder}/{{name}}");
    window.shell.update(|c| c.import_template = template);
    let why = "the last Import dialog never closed";
    soon(&win, 10, drill, why, || {
        window.importing.borrow().is_none().then_some(())
    })
    .await;
    crate::import::open(window, Some(card.to_path_buf()));
    let why = "the import was never planned";
    let dialog = soon(&win, 20, drill, why, || window.importing.borrow().clone()).await;
    let (copies, duplicates) = soon(&win, 20, drill, why, || dialog.planned()).await;
    if shoot {
        shot_elsewhere(window).await;
    }
    if copies == 0 {
        dialog.cancel();
        return (0, duplicates);
    }
    dialog.start();
    let why = "the import never ended";
    soon(&win, 40, drill, why, super::dialogs::take_imported).await
}

/// Copy the files of the folder `from` into the new folder `to`.
fn copy_files(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// The files in `dir`, hidden ones too, by their names, each with its bytes.
fn files_in(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|e| {
            let bytes = std::fs::read(e.path()).unwrap_or_default();
            (e.file_name().to_string_lossy().into_owned(), bytes)
        })
        .collect()
}

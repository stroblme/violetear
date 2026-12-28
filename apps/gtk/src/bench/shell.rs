//! `VIOLETEAR_BENCH_SHELL`, a held shell across three launches on one scratch state, as accent's
//! `ACCENT_BENCH_HOLD` drills it.
//!
//! `open` opens a terminal at the library root, runs `violetear-cli query 'rating:>=4'` in it
//! through the pty, which proves the shell's `PATH` and `VIOLETEAR_LIBRARY`, checks that the
//! photo's path in the answer lights under the pointer and that F10 reaches a program in the shell,
//! opens a link to a photo copied in the moment before, which the index has yet to list, then
//! moves the shell into `2025`, which it reports by OSC 7, prints the times and closes the
//! window. `back` finds the shell attached again behind the grid, shows it, checks its screen and
//! folder came back and closes the window. Between it and `lost` `build-aux/drills.sh` ends the
//! holder, as a reboot would, and `lost` finds the shell started again in `2025`, moves it into
//! `2026`, ends the holder under it, finds a fresh one there, asks before Close Tab ends the
//! `sleep` it runs, answers Close and ends the holder with `fuser -k` on its lock.
//! `hold` runs the query as `open` does and stays, for a picture.
//!
//! `leave`, `quit` and `idle` start without a library, whose shells end with their window, and
//! `shows` and `beside` are two processes on one library. `build-aux/drills.sh` says how they
//! are launched.
//!
//! The holder lives in `$VIOLETEAR_HOLD_DIR`, so the drill refuses one that is not the scratch
//! folder `build-aux/headless.sh` gives, and with it the user's own holder and shells.

use super::{WALKED, ms, only_in_tmp, quit};
use crate::source::{Detached, Source};
use crate::terminal::Term;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use violetear_dav::DavLibrary;
use violetear_dav::test_server::Dav;
use vte4::TerminalExt;

/// What the query prints and the command line typed does not hold: a photo rated 4.
const RATED: &str = "DSCF0002.JPG";

pub fn drill(window: &Rc<Window>, step: String) {
    let Some(lock) = scratch_lock() else {
        eprintln!("bench shell refuses a holder outside build-aux/headless.sh's scratch directory");
        std::process::exit(1);
    };
    let window = window.clone();
    glib::spawn_future_local(async move {
        match step.as_str() {
            "leave" => return leave(&window).await,
            "quit" | "idle" => return ends_with(&window, step == "quit").await,
            _ => {}
        }
        let Some(root) = until(Duration::from_secs(20), || {
            WALKED.get().then(|| super::root_of(&window))?
        })
        .await
        else {
            return fail(&window, "the library's walk never landed");
        };
        only_in_tmp("shell", &root);
        match step.as_str() {
            "back" => back(&window).await,
            "lost" => lost(&window, &lock).await,
            "shows" => shows(&window).await,
            "beside" => beside(&window).await,
            hold => open(&window, hold == "hold").await,
        }
    });
}

/// The holder's lock in `$VIOLETEAR_HOLD_DIR`, or `None` where that is not inside `$HEADLESS_DIR`.
fn scratch_lock() -> Option<PathBuf> {
    let hold = PathBuf::from(std::env::var_os("VIOLETEAR_HOLD_DIR")?);
    hold.starts_with(std::env::var_os("HEADLESS_DIR")?)
        .then(|| hold.join("hold-1.lock"))
}

async fn open(window: &Rc<Window>, hold: bool) {
    let start = Instant::now();
    let _ = WidgetExt::activate_action(&window.window, "win.terminal", None);
    let Some(term) = until(Duration::from_secs(10), || {
        window.terminals().into_iter().find(|t| t.running())
    })
    .await
    else {
        return fail(window, "the terminal never ran violetear-cli attach");
    };
    let opened = ms(start);
    let prompt = until(Duration::from_secs(10), || {
        (!term.text().trim().is_empty()).then_some(())
    });
    if prompt.await.is_none() {
        return fail(window, "the shell never printed a prompt");
    }
    let prompted = ms(start);
    let asked = Instant::now();
    term.view.feed_child(b"violetear-cli query 'rating:>=4'\n");
    let answer = until(Duration::from_secs(30), || {
        term.text().contains(RATED).then_some(())
    });
    if answer.await.is_none() {
        let text = term.text();
        return fail(window, &format!("the query's answer never showed: {text}"));
    }
    let queried = ms(asked);
    if hold {
        return;
    }
    let lit = lights(window, &term, RATED).await;
    let f10 = f10(window, &term).await;
    let linked = linked(window, &term).await;
    println!("bench shell linked opened={linked}");
    if !linked {
        return fail(window, "a link to a photo not listed yet never opened it");
    }
    term.view
        .feed_child(b"cd 2025 && printf '\\033]7;file://%s%s\\033\\\\' \"$HOSTNAME\" \"$PWD\"\n");
    if until(Duration::from_secs(10), || folder(&term))
        .await
        .is_none()
    {
        let (uri, text) = (term.view.current_directory_uri(), term.text());
        return fail(
            window,
            &format!("the shell never reported its folder: {uri:?} {text}"),
        );
    }
    println!(
        "bench shell open {opened:.0} prompt {prompted:.0} query {queried:.0} lit={lit} f10={f10} id={}",
        term.id
    );
    if !lit || f10 != "shell" {
        return fail(
            window,
            "the photo's path never lit or F10 never reached the shell",
        );
    }
    window.window.close();
}

/// Whether `text` on the shell's screen lights once the pointer comes to rest on it and its file
/// has been looked up off the main loop, and stays lit as the pointer moves on it.
async fn lights(window: &Window, term: &Term, text: &str) -> bool {
    let shown = term.text();
    let Some((row, col)) =
        (shown.lines().enumerate()).find_map(|(row, line)| Some((row, line.find(text)?)))
    else {
        return false;
    };
    let (w, h) = (
        term.view.char_width() as f64,
        term.view.char_height() as f64,
    );
    let (x, y) = ((col as f64 + 1.5) * w, (row as f64 + 0.5) * h);
    let at = |x: f64| {
        let p = gtk::graphene::Point::new(x as f32, y as f32);
        let p = term.view.compute_point(&window.window, &p).unwrap_or(p);
        let (sx, sy) = window.window.surface_transform();
        format!("{:.0} {:.0}", f64::from(p.x()) + sx, f64::from(p.y()) + sy)
    };
    super::loupe::xtest(&format!("move {}", at(x))).await;
    let answered = until(Duration::from_secs(10), || term.lit_at(x, y).then_some(()));
    if answered.await.is_none() {
        return false;
    }
    super::loupe::xtest(&format!("move {}", at(x + 2.0))).await;
    term.lit_at(x, y)
}

/// Where F10, the primary menu's key elsewhere, went with `cat -v` in front in the shell:
/// `shell` where `cat` echoed it, `menu` where the primary menu opened.
async fn f10(window: &Window, term: &Term) -> &'static str {
    term.view.feed_child(b"cat -v\n");
    term.view.grab_focus();
    glib::timeout_future(Duration::from_millis(300)).await;
    super::loupe::xtest("move 700 450; focus; key F10; sleep 0.3").await;
    let menu = window.menu.is_active();
    if menu {
        super::loupe::xtest("key Escape; sleep 0.2").await;
    }
    let echoed = until(Duration::from_secs(2), || {
        term.text().contains("^[[21~").then_some(())
    });
    let echoed = echoed.await.is_some();
    term.view.feed_child(b"\x03");
    // Back at the prompt, as what is typed before then goes with `cat`.
    glib::timeout_future(Duration::from_millis(300)).await;
    match (echoed, menu) {
        (true, false) => "shell",
        (_, true) => "menu",
        _ => "nowhere",
    }
}

/// Whether a link to a photo copied in the moment before, which the index has yet to list as the
/// watcher brings it in, opens it in the loupe once listed.
async fn linked(window: &Window, term: &Term) -> bool {
    let Some(root) = window
        .library()
        .and_then(|l| Some(l.local()?.root().to_path_buf()))
    else {
        return false;
    };
    let (from, to) = (
        "2025/2025-08 Alps/IMG_0105.JPG",
        "2025/2025-08 Alps/IMG_9105.JPG",
    );
    if std::fs::copy(root.join(from), root.join(to)).is_err() {
        return false;
    }
    if !term.open_text(&root.join(to).display().to_string()) {
        return false;
    }
    let shown = || {
        window
            .loupe()
            .and_then(|l| l.item())
            .filter(|i| i.rel() == to)
    };
    until(Duration::from_secs(10), || shown().map(|_| ()))
        .await
        .is_some()
}

/// `Some` once the shell's folder, as it last reported it, is the library's `2025`.
fn folder(term: &Term) -> Option<()> {
    let uri = term.view.current_directory_uri()?;
    uri.ends_with("/copy/2025").then_some(())
}

async fn back(window: &Rc<Window>) {
    let start = Instant::now();
    let Some(term) = until(Duration::from_secs(10), || {
        window.terminals().first().cloned()
    })
    .await
    else {
        return fail(window, "no shell was attached again");
    };
    let listed = ms(start);
    // The window before has let go of it, so no terminal holds it until its tab is shown.
    let attached = crate::terminal::held_listing().contains(r#""attached":true"#);
    if attached {
        return fail(window, "the window before never let go of its shell");
    }
    window.bring_page(&term.page);
    let shown = Instant::now();
    let replayed = until(Duration::from_secs(10), || {
        term.text().contains(RATED).then_some(())
    });
    if replayed.await.is_none() {
        return fail(window, "the shell's screen never came back");
    }
    // The folder it reported comes back with the screen, before its next prompt.
    let folder = folder(&term).is_some();
    println!(
        "bench shell back listed {listed:.0} attached=false replayed {:.0} folder={folder} id={}",
        ms(shown),
        term.id
    );
    if !folder {
        return fail(window, "the shell's folder never came back with its screen");
    }
    window.window.close();
}

/// The shell the holder lost, started again in the folder it was last in.
async fn lost(window: &Rc<Window>, lock: &Path) {
    let Some(term) = until(Duration::from_secs(10), || {
        window.terminals().first().cloned()
    })
    .await
    else {
        return fail(window, "the lost shell was not started again");
    };
    window.bring_page(&term.page);
    let prompt = until(Duration::from_secs(10), || {
        (!term.text().trim().is_empty()).then_some(())
    });
    if prompt.await.is_none() {
        return fail(window, "the lost shell never printed a prompt");
    }
    term.view.feed_child(b"pwd\n");
    let folder = until(Duration::from_secs(5), || {
        term.text().contains("/copy/2025\n").then_some(())
    });
    let folder = folder.await.is_some();
    println!("bench shell lost folder={folder}");
    if !folder {
        let text = term.text();
        return fail(
            window,
            &format!("the lost shell did not start in 2025: {text}"),
        );
    }
    // The holder dies under the tab, which asks for a shell again and gets a fresh one.
    term.view.feed_child(
        b"cd ../2026 && printf '\\033]7;file://%s%s\\033\\\\' \"$HOSTNAME\" \"$PWD\"\n",
    );
    let told = until(Duration::from_secs(10), || {
        let uri = term.view.current_directory_uri()?;
        uri.ends_with("/copy/2026").then_some(())
    });
    if told.await.is_none() {
        return fail(window, "the shell never reported 2026");
    }
    let shell = held_pid();
    let _ = std::process::Command::new("fuser")
        .arg("-k")
        .arg(lock)
        .output();
    let fresh = until(Duration::from_secs(10), || {
        held_pid().filter(|pid| Some(pid) != shell.as_ref())
    });
    if fresh.await.is_none() {
        return fail(
            window,
            "the tab got no fresh shell for the one its holder lost",
        );
    }
    term.view.feed_child(b"pwd\n");
    let fresh = until(Duration::from_secs(5), || {
        term.text().contains("/copy/2026\n").then_some(())
    });
    let fresh = fresh.await.is_some();
    println!("bench shell fresh folder={fresh}");
    if !fresh {
        let text = term.text();
        return fail(
            window,
            &format!("the fresh shell did not start in 2026: {text}"),
        );
    }
    end(window, &term, lock).await;
}

/// Close the shell's tab while `sleep` runs in it, which asks first, answer Close, which ends the
/// shell, end the holder by its lock and quit.
async fn end(window: &Rc<Window>, term: &Rc<Term>, lock: &Path) {
    term.view.feed_child(b"sleep 30\n");
    let running = until(Duration::from_secs(10), || {
        let listing = crate::terminal::held_listing();
        listing.contains(r#""running":"sleep 30""#).then_some(())
    });
    if running.await.is_none() {
        return fail(window, "the sleep never ran");
    }
    let _ = WidgetExt::activate_action(&window.window, "win.close-tab", None);
    let alert = question(window).await;
    let kept = window.terminals().len();
    let asked = alert.as_ref().map(|a| a.response_label("close"));
    let said = asked.as_deref().unwrap_or("nothing");
    println!("bench shell asked={said} kept={kept}");
    let Some(alert) = alert.filter(|_| kept == 1) else {
        return fail(window, "Close Tab never asked before ending the sleep");
    };
    answer(&alert, "close");
    // The holder hangs up, and kills what is left after a second.
    glib::timeout_future(Duration::from_millis(1500)).await;
    let held = crate::terminal::held_listing().lines().count();
    let records = violetear_core::paths::state_dir().join("terminals");
    let recorded = std::fs::read_dir(records).map_or(0, |files| files.count());
    let _ = std::process::Command::new("fuser")
        .arg("-k")
        .arg(lock)
        .output();
    println!(
        "bench shell ended held={held} recorded={recorded} tabs={}",
        window.terminals().len()
    );
    quit(&window.window.downgrade());
}

/// The process of the one shell held.
fn held_pid() -> Option<serde_json::Value> {
    let listing = crate::terminal::held_listing();
    let shell: serde_json::Value = serde_json::from_str(listing.lines().next()?).ok()?;
    Some(shell["pid"].clone())
}

/// Open a terminal and run `sleep <seconds>` in it, or leave it at its prompt for `None`.
async fn shell(window: &Window, seconds: Option<u32>) -> Option<Rc<Term>> {
    let before = window.terminals().len();
    let _ = WidgetExt::activate_action(&window.window, "win.terminal", None);
    let term = until(Duration::from_secs(10), || {
        let term = window.terminals().get(before).cloned();
        term.filter(|t| t.running() && !t.text().trim().is_empty())
    })
    .await?;
    if let Some(seconds) = seconds {
        let sleep = format!("sleep {seconds}");
        term.view.feed_child(format!("{sleep}\n").as_bytes());
        until(Duration::from_secs(10), || {
            let program = term.program(&crate::terminal::held_listing())?;
            (program == sleep).then_some(())
        })
        .await?;
    }
    Some(term)
}

/// The question that opens within five seconds.
async fn question(window: &Window) -> Option<adw::AlertDialog> {
    until(Duration::from_secs(5), || {
        (window.window.visible_dialog()).and_downcast::<adw::AlertDialog>()
    })
    .await
}

/// The heading and body of `alert`.
fn said(alert: &adw::AlertDialog) -> String {
    format!("{} {}", alert.heading().unwrap_or_default(), alert.body())
}

/// Answer `alert` as a click does, since an `AdwAlertDialog` takes none under Xvfb.
fn answer(alert: &adw::AlertDialog, response: &str) {
    alert.emit_by_name::<()>("response", &[&response]);
    alert.close();
}

/// What the question that opens now says, answered `response` and come through.
async fn asked(window: &Window, response: &str) -> Option<String> {
    let alert = question(window).await?;
    answer(&alert, response);
    settled(window).await?;
    Some(said(&alert))
}

/// `Some` once no question stands and the answer to the last has come through, so the window may
/// ask again and what it does for the answer is done.
async fn settled(window: &Window) -> Option<()> {
    until(Duration::from_secs(5), || {
        (window.window.visible_dialog().is_none() && !window.asks()).then_some(())
    })
    .await
}

/// Shells of no library with a program in each, kept as Cancel answers the window closing, a
/// library elsewhere landing and one opening, and ended as Close answers. Without `violetear-cli` a
/// library's shell ends with the window too, and Cancel then keeps the edits not saved beside it,
/// as the window closes and as a library elsewhere lands in place of the one open.
async fn leave(window: &Rc<Window>) {
    let root = std::env::var_os("HEADLESS_DIR").map(|dir| PathBuf::from(dir).join("copy"));
    let root = root.unwrap_or_default();
    only_in_tmp("shell", &root);
    if shell(window, Some(30)).await.is_none() {
        return fail(window, "the first sleep never ran");
    }
    window.window.close();
    let closing = asked(window, "cancel").await;
    if shell(window, Some(31)).await.is_none() {
        return fail(window, "the second sleep never ran");
    }
    if !launched(window, &root).await {
        return fail(
            window,
            "a folder a second launch named over a question never opened, or took the question or a shell with it",
        );
    }
    // A library elsewhere that lands while the window asks is let go with a word.
    let served = Dav::start(&root, true);
    let address = served.url.trim_end_matches('/');
    window.window.close();
    let Some(closing_again) = question(window).await else {
        return fail(window, "the window closing again never asked");
    };
    if !land(window, &served).await {
        return fail(window, "the test server never served the library");
    }
    let within = super::sidebar::descendants(window.toasts.widget().upcast_ref());
    let mut labels = (within.iter()).filter_map(|w| w.downcast_ref::<gtk::Label>());
    let told = labels.any(|l| l.label().starts_with("Cannot open "));
    answer(&closing_again, "cancel");
    let through = settled(window).await.is_some();
    let kept = (window.terminals().len(), window.library().is_some());
    println!(
        "bench shell let-go told={told} kept={} library={}",
        kept.0, kept.1
    );
    if !(told && through) || kept != (2, false) {
        return fail(window, "a library that landed over a question went unsaid");
    }
    // One asks as its connection lands, whatever started while it was made.
    land(window, &served).await;
    let landing = asked(window, "cancel").await;
    let kept = (window.terminals().len(), window.library().is_some());
    println!(
        "bench shell landing={landing:?} kept={} library={}",
        kept.0, kept.1
    );
    if landing.as_deref() != Some("Close Terminals? This ends the programs in 2 terminals")
        || kept != (2, false)
    {
        return fail(window, "a library elsewhere landed unasked over a program");
    }
    window.open(&root);
    let opening = asked(window, "cancel").await;
    let kept = (window.terminals().len(), window.library().is_some());
    window.open(&root);
    let again = asked(window, "close").await;
    let walked = until(Duration::from_secs(20), || {
        (WALKED.get() && window.library().is_some()).then_some(())
    });
    let opened = walked.await.is_some();
    println!(
        "bench shell leave closing={closing:?} opening={opening:?} kept={} library={} opened={opened} tabs={}",
        kept.0,
        kept.1,
        window.terminals().len()
    );
    let right = closing.as_deref() == Some("Close Window? This ends sleep 30")
        && opening.as_deref() == Some("Close Terminals? This ends the programs in 2 terminals")
        && again == opening
        && kept == (2, false)
        && opened
        && window.terminals().is_empty();
    if !right {
        return fail(window, "a shell of no library ended unasked or never ended");
    }
    let held =
        std::env::current_exe().is_ok_and(|app| app.with_file_name("violetear-cli").exists());
    if !held {
        let listed = until(Duration::from_secs(10), || {
            let grid = window.grid()?;
            let mut items = grid.items();
            items.position(|item| item.photo().kind == violetear_core::Kind::Image)
        });
        let Some(at) = listed.await else {
            return fail(window, "the grid never listed the library's photos");
        };
        window.open_loupe(at as u32);
        let took = until(Duration::from_secs(10), || window.edit.item().map(|_| ()));
        if took.await.is_none() {
            return fail(window, "the Edit pane never took the loupe's photo");
        }
        window.edit.change("exposure", |p| p.exposure = 0.5);
        window.edit.end_step();
        if shell(window, Some(32)).await.is_none() {
            return fail(window, "the library's own shell never ran its sleep");
        }
        window.window.close();
        let closing = asked(window, "cancel").await;
        let edits = window.edit.unsaved_count();
        println!("bench shell cancelled closing={closing:?} edits={edits}");
        if closing.as_deref() != Some("Close Window? This ends sleep 32") || edits != 1 {
            return fail(window, "a Cancel of the closing window lost an edit");
        }
        let connects = connect_here(window, address);
        land(window, &served).await;
        let landing = asked(window, "cancel").await;
        let kept = (window.edit.unsaved_count(), window.terminals().len());
        let open = window.is_open(&root.display().to_string());
        println!(
            "bench shell in-place connects={connects} landing={landing:?} edits={} kept={} open={open}",
            kept.0, kept.1
        );
        if !connects
            || landing.as_deref() != Some("Close Terminal? This ends sleep 32")
            || kept != (1, 1)
            || !open
        {
            return fail(
                window,
                "a library elsewhere took another's place without asking, or its Cancel lost something",
            );
        }
        return give_up(window, &root).await;
    }
    // With nothing to ask it takes the place at once, and the same one again once it may.
    connect_here(window, address);
    land(window, &served).await;
    let landed = || window.is_open(address) && window.shell.windows().len() == 1;
    let first = landed();
    if shell(window, Some(33)).await.is_none() {
        return fail(
            window,
            "the shell beside a library elsewhere never ran its sleep",
        );
    }
    land(window, &served).await;
    let again = asked(window, "close").await;
    let ended = until(Duration::from_secs(5), || {
        (crate::terminal::held_listing().is_empty()).then_some(())
    });
    let ended = ended.await.is_some() && window.terminals().is_empty();
    println!(
        "bench shell took first={first} again={again:?} ended={ended} open={}",
        landed()
    );
    if !(first && ended && landed())
        || again.as_deref() != Some("Close Terminal? This ends sleep 33")
    {
        return fail(
            window,
            "a library elsewhere never took the place it was given",
        );
    }
    quit(&window.window.downgrade());
}

/// Name the folder `root` to a second launch while `window`, closing, asks about its two shells,
/// and answer whether it opened in a window of its own, closed again here, with the question left
/// standing and both shells kept.
async fn launched(window: &Rc<Window>, root: &Path) -> bool {
    window.window.close();
    let Some(asks) = question(window).await else {
        return false;
    };
    super::windows::launch(&[root]);
    let address = root.display().to_string();
    let open = until(Duration::from_secs(10), || {
        window.shell.window_of(&address).filter(|_| WALKED.get())
    });
    let open = open.await;
    let stands = window.window.visible_dialog().as_ref() == Some(asks.upcast_ref());
    if let Some(open) = &open {
        open.window.close();
    }
    answer(&asks, "cancel");
    let closed = until(Duration::from_secs(5), || {
        (window.shell.windows().len() == 1).then_some(())
    });
    let closed = closed.await.is_some() && settled(window).await.is_some();
    // The walk the last step waits for is that of the folder opened in this window.
    WALKED.set(false);
    let (beside, kept) = (open.is_some(), window.terminals().len());
    println!("bench shell launched beside={beside} stands={stands} kept={kept}");
    beside && stands && closed && kept == 2 && window.library().is_none()
}

/// Ask for the library at `address`, one elsewhere, in place of the one open, as Shift+Return
/// does, and answer whether it connects at once.
fn connect_here(window: &Rc<Window>, address: &str) -> bool {
    let connects = Rc::new(std::cell::Cell::new(false));
    let went = connects.clone();
    window.here.set(true);
    window.leave_for(address, move |_| went.set(true));
    window.here.set(false);
    connects.get()
}

/// Connect to the library `served` and hand it to `window` as a connection that lands does.
async fn land(window: &Rc<Window>, served: &Dav) -> bool {
    let url = served.url.clone();
    let connected = off_thread("dav", move || DavLibrary::open(&url, "test", "secret"));
    let Some(Ok((library, events))) = connected.await else {
        return false;
    };
    window.show_source(Source::Dav(Detached::new(library)), events);
    true
}

/// What a window asks as it closes over a program, an edit not saved and a shot that cannot be
/// saved.
const GIVEN_UP: [&str; 3] = [
    "Close Window? This ends sleep 32",
    "Discard Unsaved Edits? The edits of one photo will be lost",
    "Discard Unsaved Shots? One shot will be lost",
];

/// With a shot of the camera waiting beside the program and the edit, close the window with a
/// Cancel at each question in turn, each close asking about all three again, and then for good.
async fn give_up(window: &Rc<Window>, root: &Path) {
    // A plain file where the shots' folder would be made.
    (window.shell).update(|c| c.import_template = "waited/shot_{seq:3}".into());
    let photo = std::fs::read(root.join("2025/2025-08 Alps/IMG_0105.JPG")).unwrap_or_default();
    let fake = violetear_camera::Fake::new(photo);
    let opened = std::fs::write(root.join("waited"), "")
        .ok()
        .and_then(|()| crate::camera::open_with(window, Box::new(fake.clone())));
    let Some(camera) = opened else {
        return fail(window, "the library offered no Camera tab");
    };
    let ready = until(Duration::from_secs(10), || camera.ready().then_some(()));
    if ready.await.is_none() {
        return fail(window, "the fake camera never connected");
    }
    fake.press();
    let waits = until(Duration::from_secs(10), || {
        let within = super::sidebar::descendants(camera.page.upcast_ref());
        let mut banners = within
            .iter()
            .filter_map(|w| w.downcast_ref::<adw::Banner>());
        banners.any(|b| b.is_revealed()).then_some(())
    });
    if waits.await.is_none() {
        return fail(window, "the shot never waited");
    }
    for cancelled in 0..=GIVEN_UP.len() {
        window.window.close();
        let mut asked: Option<adw::AlertDialog> = None;
        for (nth, question) in GIVEN_UP.iter().enumerate().take(cancelled + 1) {
            let next = until(Duration::from_secs(10), || {
                let alert = (window.window.visible_dialog()).and_downcast::<adw::AlertDialog>()?;
                (Some(&alert) != asked.as_ref()).then_some(alert)
            });
            let Some(alert) = next.await else {
                return fail(window, &format!("the window never asked {question}"));
            };
            if said(&alert) != *question {
                return fail(window, &format!("{} in place of {question}", said(&alert)));
            }
            // The window going ends the app.
            if (cancelled, nth) == (GIVEN_UP.len(), GIVEN_UP.len() - 1) {
                println!("bench shell given-up cancelled=1,2,3 kept=true");
            }
            let yes = if nth == 0 { "close" } else { "discard" };
            answer(&alert, if nth == cancelled { "cancel" } else { yes });
            asked = Some(alert);
        }
        settled(window).await;
    }
    glib::timeout_future(Duration::from_secs(5)).await;
    fail(window, "the window given up never closed");
}

/// The window closed over a shell of no library, asked about while it runs a `program` and not at
/// its prompt. The window going ends the app, so what it asked is printed before the answer.
async fn ends_with(window: &Rc<Window>, program: bool) {
    if shell(window, program.then_some(30)).await.is_none() {
        return fail(window, "the shell never ran");
    }
    window.window.close();
    if let Some(alert) = question(window).await {
        println!("bench shell closing {}", said(&alert));
        answer(&alert, if program { "close" } else { "cancel" });
    }
    // Reached only where it asked at the prompt or never closed.
    glib::timeout_future(Duration::from_secs(5)).await;
    fail(window, "the window never closed");
}

/// The first of two windows on one library, which lists the shell held for it in a tab never shown
/// and shows one of its own while the second is there and keeps both, then lets its own go to a
/// terminal that takes it over, without forgetting it.
async fn shows(window: &Rc<Window>) {
    let held = until(Duration::from_secs(10), || window.terminals().pop());
    if held.await.is_none() {
        return fail(window, "the shell held for the library was never listed");
    }
    let Some(term) = shell(window, Some(30)).await else {
        return fail(window, "the sleep never ran");
    };
    let scratch = PathBuf::from(std::env::var_os("HEADLESS_DIR").unwrap_or_default());
    let _ = std::fs::write(scratch.join("shown"), "");
    let left = until(Duration::from_secs(40), || {
        scratch.join("left").exists().then_some(())
    });
    if left.await.is_none() {
        return fail(window, "the second window never went");
    }
    let kept = !term.text().trim().is_empty() && window.terminals().len() == 2;
    let cli = std::env::current_exe().map(|app| app.with_file_name("violetear-cli"));
    let taken = cli.and_then(|cli| {
        (std::process::Command::new(cli).args(["attach", &term.id]))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
    });
    let gone = until(Duration::from_secs(10), || {
        (window.terminals().len() == 1).then_some(())
    });
    let gone = gone.await.is_some();
    let record = violetear_core::paths::state_dir().join("terminals");
    let recorded = record.join(&term.id).exists();
    // The end of its stdin ends the attach.
    if let Ok(mut taken) = taken {
        drop(taken.stdin.take());
        let _ = taken.wait();
    }
    println!("bench shell shows kept={kept} gone={gone} recorded={recorded}");
    quit(&window.window.downgrade());
}

/// The second window, which leaves the shells the first shows and lists there and starts one of its
/// own.
async fn beside(window: &Rc<Window>) {
    // Longer than the second look at a shell shown elsewhere.
    glib::timeout_future(Duration::from_millis(2500)).await;
    let listed = window.terminals().len();
    if shell(window, None).await.is_none() {
        return fail(window, "the second window got no shell of its own");
    }
    let listing = crate::terminal::held_listing();
    let attached = listing.matches(r#""attached":true"#).count();
    println!("bench shell beside listed={listed} attached={attached}");
    if listed != 0 {
        return fail(window, "the second window listed a shell of the first");
    }
    quit(&window.window.downgrade());
}

/// Look every 5 ms until `ready` gives something or `limit` passes.
async fn until<T>(limit: Duration, ready: impl Fn() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    loop {
        if let Some(found) = ready() {
            return Some(found);
        }
        if start.elapsed() > limit {
            return None;
        }
        glib::timeout_future(Duration::from_millis(5)).await;
    }
}

/// Quit the app, then fail saying `why`.
fn fail(window: &Window, why: &str) {
    quit(&window.window.downgrade());
    super::fail("shell", why);
}

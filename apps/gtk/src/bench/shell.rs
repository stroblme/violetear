//! `COLIBRI_BENCH_SHELL`, a held shell across two launches on one scratch state, as accent's
//! `ACCENT_BENCH_HOLD` drills it.
//!
//! `open` opens a terminal at the library root, runs `colibri-cli query 'rating:>=4'` in it
//! through the pty, which proves the shell's `PATH` and `COLIBRI_LIBRARY`, prints the times and
//! closes the window. `back` finds the shell attached again behind the grid, shows it, checks its
//! screen came back, then closes its tab and ends the holder with `fuser -k` on its lock. `hold`
//! runs the query as `open` does and stays, for a picture.
//!
//! The holder lives in `$TMPDIR/colibri-<uid>`, so the drill refuses a `TMPDIR` that is not the
//! scratch one `build-aux/headless.sh` gives, and with it the user's own holder and shells.

use super::WALKED;
use crate::terminal::Term;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use vte4::TerminalExt;

/// What the query prints and the command line typed does not hold: a photo rated 4.
const RATED: &str = "DSCF0002.JPG";

pub fn drill(window: &Rc<Window>, step: String) {
    let Some(lock) = scratch_lock() else {
        eprintln!("bench shell refuses a TMPDIR outside build-aux/headless.sh's scratch directory");
        std::process::exit(1);
    };
    let window = window.clone();
    glib::spawn_future_local(async move {
        let Some(root) = until(Duration::from_secs(20), || {
            WALKED
                .get()
                .then(|| window.library().map(|l| l.root().to_path_buf()))?
        })
        .await
        else {
            return fail(&window, "the library's walk never landed");
        };
        if !root.starts_with("/tmp") {
            eprintln!(
                "bench shell refuses {}: only a library inside /tmp",
                root.display()
            );
            std::process::exit(1);
        }
        match step.as_str() {
            "back" => back(&window, &lock).await,
            hold => open(&window, hold == "hold").await,
        }
    });
}

/// The holder's lock under the scratch `TMPDIR`, or `None` where `TMPDIR` is not inside
/// `$HEADLESS_DIR`.
fn scratch_lock() -> Option<PathBuf> {
    let scratch = PathBuf::from(std::env::var_os("HEADLESS_DIR")?);
    let tmp = std::env::temp_dir();
    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    tmp.starts_with(&scratch)
        .then(|| tmp.join(format!("colibri-{uid}/hold-1.lock")))
}

async fn open(window: &Rc<Window>, hold: bool) {
    let start = Instant::now();
    let _ = WidgetExt::activate_action(&window.window, "win.terminal", None);
    let Some(term) = until(Duration::from_secs(10), || {
        window.terminals().into_iter().find(|t| t.running())
    })
    .await
    else {
        return fail(window, "the terminal never ran colibri-cli attach");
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
    term.view.feed_child(b"colibri-cli query 'rating:>=4'\n");
    let answer = until(Duration::from_secs(30), || {
        term.text().contains(RATED).then_some(())
    });
    if answer.await.is_none() {
        let text = term.text();
        return fail(window, &format!("the query's answer never showed: {text}"));
    }
    println!(
        "bench shell open {opened:.0} prompt {prompted:.0} query {:.0} id={}",
        ms(asked),
        term.id
    );
    if !hold {
        window.window.close();
    }
}

async fn back(window: &Rc<Window>, lock: &std::path::Path) {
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
    window.tabs.set_selected_page(&term.page);
    let shown = Instant::now();
    let replayed = until(Duration::from_secs(10), || {
        term.text().contains(RATED).then_some(())
    });
    if replayed.await.is_none() {
        return fail(window, "the shell's screen never came back");
    }
    println!(
        "bench shell back listed {listed:.0} attached=false replayed {:.0} id={}",
        ms(shown),
        term.id
    );
    end(window, &term, lock).await;
}

/// Close the shell's tab, which ends it, end the holder by its lock and quit.
async fn end(window: &Rc<Window>, term: &Rc<Term>, lock: &std::path::Path) {
    window.tabs.set_selected_page(&term.page);
    let _ = WidgetExt::activate_action(&window.window, "win.close-tab", None);
    // The holder hangs up, and kills what is left after a second.
    glib::timeout_future(Duration::from_millis(1500)).await;
    let held = crate::terminal::held_listing().lines().count();
    let _ = std::process::Command::new("fuser")
        .arg("-k")
        .arg(lock)
        .output();
    println!("bench shell ended held={held}");
    if let Some(app) = window.window.application() {
        app.quit();
    }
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

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn fail(window: &Window, why: &str) {
    eprintln!("bench shell: {why}");
    if let Some(app) = window.window.application() {
        app.quit();
    }
    std::process::exit(1);
}

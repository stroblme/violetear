//! `VIOLETEAR_BENCH_CONTENT`, which works Search by Content's switch in Preferences with the
//! keyboard while its model comes from violetear-dav's test server, as three small files.

use super::loupe::xtest;
use super::sidebar::descendants;
use super::{fail, only_in_tmp, quit, shot, soon};
use crate::content::STAND_IN;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use violetear_core::config::Theme;
use violetear_core::content;
use violetear_dav::test_server::Dav;

/// How much of the first file comes before the server falls silent, a quarter of all three.
const SENT: usize = 300_000;
/// How long the server then stays silent, longer than the drill runs.
const SILENT: Duration = Duration::from_secs(600);

/// Switch content search on in one of two windows and stop its download, let a wrong file and
/// then the right ones come, switch it off and on again, clear the cache under it and restore the
/// defaults during a download, and quit during another, printing what the window shows at each,
/// with pictures of the group into `shots`.
pub fn content(window: &Rc<Window>, shots: Option<PathBuf>) {
    let served = std::env::temp_dir().join("release");
    only_in_tmp("content", &served);
    if let Err(e) = std::fs::create_dir_all(&served) {
        fail("content", &format!("cannot make the server's folder: {e}"));
    }
    let dav = Dav::start(&served, true);
    let files = [("image.onnx", 1), ("text.onnx", 2), ("tokenizer.json", 3)].map(|(name, byte)| {
        let bytes = vec![byte; SENT * 4 / 3];
        let hash: &str = Box::leak(dav.release(name, &bytes).into_boxed_str());
        (name, bytes.len() as u64, hash)
    });
    let from = Box::leak(format!("{}/release/", dav.origin).into_boxed_str());
    let _ = STAND_IN.set(content::Release { from, files });
    glib::spawn_future_local(steps(window.clone(), dav, shots));
}

async fn steps(window: Rc<Window>, dav: Dav, shots: Option<PathBuf>) {
    let win = window.window.downgrade();
    let wait = |ms| glib::timeout_future(Duration::from_millis(ms));
    let _ = WidgetExt::activate_action(&window.window, "app.new-window", None);
    let other = soon(&win, 10, "content", "no second window", || {
        window.shell.windows().get(1).cloned()
    })
    .await;
    // Over the second window, which X stacks above it at the same place.
    window.window.present();
    xtest("sleep 0.5; move 550 20; focus; key ctrl+comma; sleep 0.5").await;
    let _ = WidgetExt::activate_action(&other.window, "win.preferences", None);
    soon(&win, 10, "content", "Preferences never opened", || {
        (window.window.visible_dialog()).and(other.window.visible_dialog())
    })
    .await;
    let row = |window: &Window| {
        let rows = descendants(window.prefs().dialog().upcast_ref()).into_iter();
        let mut rows = rows.filter_map(|w| w.downcast::<adw::SwitchRow>().ok());
        let row = rows.find(|r| r.title() == "Search by Content");
        row.unwrap_or_else(|| fail("content", "Preferences has no Search by Content"))
    };
    let (here, there) = (row(&window), row(&other));
    here.grab_focus();
    let press = || xtest("focus; key space");
    // What the first window's operation bar, both windows' rows and the config say.
    let said = || {
        let on = |on: bool| if on { "on" } else { "off" };
        format!(
            "bar={} rows={},{} key={}",
            window.busy.shown(),
            on(here.is_active()),
            on(there.is_active()),
            window.shell.config.borrow().content_search,
        )
    };
    // Wait for them to say `expected` and print it as `leg`.
    let shows = async |leg: &str, expected: &str| {
        for _ in 0..500 {
            if said() == expected {
                return println!("bench content {leg} {expected}");
            }
            wait(20).await;
        }
        let why = format!("{leg} never showed {expected} but {}", said());
        fail("content", &why)
    };
    let picture = async |name: &str| {
        let Some(dir) = &shots else {
            return;
        };
        for (theme, scheme) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
            crate::theme::apply(theme);
            wait(600).await;
            while !shot(&window.window, &dir.join(format!("{name}-{scheme}.png"))) {
                wait(20).await;
            }
        }
    };
    // The files there, by name.
    let files = || {
        let there = std::fs::read_dir(content::dir()).into_iter().flatten();
        let names = there.flatten().map(|e| e.file_name());
        let mut names: Vec<_> = names.map(|n| n.to_string_lossy().into_owned()).collect();
        names.sort();
        names.join(",")
    };
    let expect = |what: &str, is: &str, should: &str| {
        if is != should {
            fail("content", &format!("{what} was {is} in place of {should}"));
        }
    };
    let all = "image.onnx,text.onnx,tokenizer.json";

    shows("off", "bar=off rows=off,off key=false").await;
    picture("off").await;

    dav.cut(Some((SENT, SILENT)));
    press().await;
    shows("downloading", "bar=0.25 rows=on,on key=false").await;
    expect("the folder", &files(), "image.onnx.part");
    picture("downloading").await;
    // The bar lies behind Preferences, so Stop is pressed once they are closed.
    xtest("focus; key Escape; sleep 0.5").await;
    picture("bar").await;
    if window.window.visible_dialog().is_some() || !window.busy.stop_shown() {
        fail(
            "content",
            "the operation bar offered no Stop once Preferences were closed",
        );
    }
    window.busy.press_stop();
    shows("stopped", "bar=off rows=off,off key=false").await;
    expect("the folder", &files(), "");
    xtest("focus; key ctrl+comma; sleep 0.5").await;
    here.grab_focus();

    dav.cut(None);
    let right = std::fs::read(std::env::temp_dir().join("release/text.onnx")).unwrap_or_default();
    dav.release("text.onnx", &vec![0; right.len()]);
    press().await;
    let why = "Cannot download the search model: the file that came is not the one expected";
    soon(
        &win,
        10,
        "content",
        "no toast said the file is wrong",
        || {
            let labels = descendants(window.prefs().dialog().upcast_ref()).into_iter();
            let mut labels = labels.filter_map(|w| w.downcast::<gtk::Label>().ok());
            labels.find(|l| l.is_mapped() && l.label() == why)
        },
    )
    .await;
    shows("failed", "bar=off rows=off,off key=false").await;
    expect("the folder", &files(), "image.onnx");
    picture("failed").await;
    if shots.is_some() {
        // The toast's five seconds, so it is in no later picture.
        wait(5500).await;
    }

    dav.release("text.onnx", &right);
    dav.forget();
    press().await;
    shows("on", "bar=off rows=on,on key=true").await;
    expect("the folder", &files(), all);
    // Two of the three files, each through its redirect.
    expect("the requests", &dav.requests().len().to_string(), "4");
    picture("on").await;

    press().await;
    shows("switched off", "bar=off rows=off,off key=false").await;
    expect("the folder", &files(), all);
    dav.forget();
    press().await;
    shows("on again", "bar=off rows=on,on key=true").await;

    // A cache cleared under it.
    let _ = std::fs::remove_file(content::dir().join("image.onnx"));
    window.shell.refresh_prefs();
    shows("cleared", "bar=off rows=off,off key=true").await;
    wait(300).await;
    expect("the requests", &dav.requests().len().to_string(), "0");

    dav.cut(Some((SENT, SILENT)));
    press().await;
    shows("downloading", "bar=0.25 rows=on,on key=false").await;
    let buttons = descendants(window.prefs().dialog().upcast_ref()).into_iter();
    let mut buttons = buttons.filter_map(|w| w.downcast::<adw::ButtonRow>().ok());
    match buttons.find(|b| b.title() == "Restore Defaults") {
        Some(restore) => restore.emit_by_name::<()>("activated", &[]),
        None => fail("content", "Preferences has no Restore Defaults"),
    }
    shows("restored", "bar=off rows=off,off key=false").await;

    // Its half of a file goes with the app, which `make drills` looks for.
    here.grab_focus();
    press().await;
    shows("quitting", "bar=0.25 rows=on,on key=false").await;
    quit(&win);
}

//! violetear's desktop application: GTK4 and libadwaita.
//!
//! [`shell::Shell`] holds the config and answers the command line, [`window::Window`] lays out
//! the shell of a window and holds its library, [`actions`] holds what its menus, its [`palette`]
//! and its keys run, a photo's [`menu`] offers them, [`history`] keeps the culling and metadata
//! writes Undo walks, [`statusbar`] shows the zoom, and [`theme`] puts the colour scheme in
//! force. The library's views are the [`folders`] and
//! [`info`] panes, the Library pane's [`albums`] and [`timeline`], and the [`grid`], [`loupe`],
//! [`compare`], [`survey`], [`groups`] and [`quality`] tabs, which share each photo as an
//! [`item::Item`] (`views.rs`), [`cull`] writes what the keys and the Info pane
//! change, and [`edit`] holds the Edit pane and the session's edits. The loupe and compare show a
//! photo through a [`viewer`], and the three photo views decode through [`decodes`].
//! [`import`] and [`rename`] are the dialogs that bring photos in and name them, previewing their
//! files in a [`moves`] list, and [`slideshow`] and [`print`] show and print the photos.
//! [`terminal`] puts shells beside them, which `violetear-cli` holds across windows.

mod actions;
mod albums;
mod analysis;
mod askpass;
mod badges;
#[cfg(feature = "bench")]
mod bench;
mod camera;
mod compare;
mod complete;
mod connect;
mod content;
mod cull;
mod decodes;
mod edit;
mod events;
mod fade;
mod folders;
mod geotag;
mod grid;
mod groups;
mod history;
mod import;
mod info;
mod item;
mod keyring;
mod loading;
mod loupe;
mod map;
mod menu;
mod moves;
mod nextcloud;
mod opening;
mod palette;
mod paned;
mod panes;
mod place;
mod print;
mod quality;
mod reconnect;
mod rename;
mod settings;
mod shell;
mod sidebar;
mod slideshow;
mod source;
mod standin;
mod start;
mod statusbar;
mod suggest;
mod survey;
mod terminal;
mod theme;
mod tile;
mod timeline;
mod toasts;
mod trash;
mod viewer;
mod views;
mod window;
mod work;
mod zoom;

use adw::prelude::*;
use gtk::{gio, glib};
use shell::Shell;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

const APP_ID: &str = "io.github.stroblme.Violetear";

/// Log startup milestones with `RUST_LOG=violetear=debug violetear` to track window latency
/// without a profiler.
static START: OnceLock<Instant> = OnceLock::new();

fn ms() -> u128 {
    START.get_or_init(Instant::now).elapsed().as_millis()
}

fn main() -> glib::ExitCode {
    // ssh asking for a passphrase, before anything else writes to stdout, which is its answer.
    if let Some(code) = askpass::maybe_run() {
        return code;
    }
    // Here, as `tracing` leaves a disabled event's fields unevaluated.
    START.get_or_init(Instant::now);
    if let Ok(exe) = std::env::current_exe() {
        violetear_api::ssh::set_askpass(exe);
    }
    // Without rawler's, as violetear-cli logs.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("error,rawler=off")),
        )
        .init();
    tracing::debug!(t_ms = ms(), "main");

    let app = adw::Application::builder()
        .application_id(APP_ID)
        // The folder comes from argv, which GApplication would otherwise parse itself.
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let shell = Rc::new(Shell::default());
    app.connect_startup({
        let shell = shell.clone();
        move |app| {
            shell.start();
            shell.install_app_actions(app);
            let shell = shell.clone();
            adw::StyleManager::default().connect_dark_notify(move |_| {
                theme::refresh();
                map::restyle();
                shell.repaint_terminals();
            });
            window::install_css();
            actions::install_app_actions(app);
        }
    });
    // A second launch forwards its command line to this instance, which opens it here.
    app.connect_command_line({
        let shell = shell.clone();
        move |app, command_line| shell.command_line(app, command_line)
    });
    // The last window has gone, so a change made in the second before would otherwise die with
    // the timer that was to write it.
    app.connect_shutdown(move |_| shell.flush());
    let code = app.run();
    drop(app);
    // At once, as libshumate may still draw a map's tile on a thread of its own, which crashes
    // where pixman frees its tables on a plain exit.
    // SAFETY: nothing of ours is left to run, and `println!` writes out each line as it ends.
    unsafe { libc::_exit(code.get().into()) }
}

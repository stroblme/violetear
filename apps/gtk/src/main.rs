//! colibri's desktop application: GTK4 and libadwaita.
//!
//! [`window::build`] lays out the shell, [`actions`] holds what its menu and keys run, and
//! [`theme`] puts the colour scheme in force.

mod actions;
#[cfg(feature = "bench")]
mod bench;
mod sidebar;
mod theme;
mod window;

use adw::prelude::*;
use colibri_core::config::Theme;
use gtk::glib;
use std::sync::OnceLock;
use std::time::Instant;

const APP_ID: &str = "io.github.stroblme.Colibri";

/// Log startup milestones with `RUST_LOG=colibri=debug colibri` to track window latency
/// without a profiler.
static START: OnceLock<Instant> = OnceLock::new();

fn ms() -> u128 {
    START.get_or_init(Instant::now).elapsed().as_millis()
}

fn main() -> glib::ExitCode {
    // Here, as `tracing` leaves a disabled event's fields unevaluated.
    START.get_or_init(Instant::now);
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    tracing::debug!(t_ms = ms(), "main");

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|app| {
        // System until the config picks one.
        theme::apply(Theme::default());
        adw::StyleManager::default().connect_dark_notify(|_| theme::refresh());
        window::install_css();
        actions::install_app_actions(app);
    });
    // A second launch reaches this instance, which raises its window.
    app.connect_activate(|app| match app.active_window() {
        Some(window) => window.present(),
        None => window::build(app),
    });
    app.run()
}

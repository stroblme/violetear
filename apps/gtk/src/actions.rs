//! The action table and what the primary menu, Keyboard Shortcuts and About make of it.

use adw::prelude::*;
use gtk::{gio, glib};

/// Every action's name, label and accelerators, which the menu and Keyboard Shortcuts both read,
/// so they cannot disagree.
pub const ACTIONS: &[(&str, &str, &[&str])] = &[
    ("win.sidebar", "Toggle Sidebar", &["F9"]),
    ("win.preferences", "Preferences", &["<Primary>comma"]),
    // GNOME's chord for it, `Ctrl+?`.
    (
        "win.shortcuts",
        "Keyboard Shortcuts",
        &["<Primary>question"],
    ),
    ("win.about", "About Colibri", &[]),
    ("app.quit", "Quit", &["<Primary>q"]),
];

/// The label [`ACTIONS`] gives `action`, or the name itself for one it does not list.
pub fn label_of(action: &str) -> &str {
    ACTIONS
        .iter()
        .find(|(name, _, _)| *name == action)
        .map_or(action, |(_, label, _)| *label)
}

/// Quit, and every action's accelerators, which the application holds for all its windows.
pub fn install_app_actions(app: &adw::Application) {
    let quit = gio::SimpleAction::new("quit", None);
    quit.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| app.quit()
    ));
    app.add_action(&quit);
    for (action, _, accels) in ACTIONS {
        app.set_accels_for_action(action, accels);
    }
}

/// The `win.` actions of `window`, whose sidebar is shown and hidden by `sidebar`.
pub fn install(window: &adw::ApplicationWindow, sidebar: &gtk::ToggleButton) {
    for (full, _, _) in ACTIONS {
        let Some(name) = full.strip_prefix("win.") else {
            continue;
        };
        let action = gio::SimpleAction::new(name, None);
        // Preferences arrives with the config, and its item stays greyed until then.
        action.set_enabled(name != "preferences");
        action.connect_activate(glib::clone!(
            #[weak]
            window,
            #[weak]
            sidebar,
            move |_, _| match name {
                "sidebar" => sidebar.set_active(!sidebar.is_active()),
                "shortcuts" => shortcuts(&window),
                "about" => about(&window),
                _ => {}
            }
        ));
        window.add_action(&action);
    }
}

/// The primary menu's button. `primary` gives it GNOME's `F10`.
pub fn menu_button() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    let section = gio::Menu::new();
    for action in ["win.preferences", "win.shortcuts", "win.about", "app.quit"] {
        section.append(Some(label_of(action)), Some(action));
    }
    menu.append_section(None, &section);
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Main Menu")
        .menu_model(&menu)
        .primary(true)
        .valign(gtk::Align::Center)
        .build()
}

/// Keyboard Shortcuts: every action that has a chord, as the table binds it.
fn shortcuts(window: &adw::ApplicationWindow) {
    let section = adw::ShortcutsSection::new(None);
    for (_, label, accels) in ACTIONS.iter().filter(|(_, _, a)| !a.is_empty()) {
        section.add(adw::ShortcutsItem::new(label, &accels.join(" ")));
    }
    let dialog = adw::ShortcutsDialog::new();
    dialog.add(section);
    dialog.present(Some(window));
}

fn about(window: &adw::ApplicationWindow) {
    adw::AboutDialog::builder()
        .application_name("Colibri")
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("stroblme")
        .license_type(gtk::License::Gpl30)
        .website("https://github.com/stroblme/colibri")
        .comments("Photo manager and light editor.")
        .build()
        .present(Some(window));
}

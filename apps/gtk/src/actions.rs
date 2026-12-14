//! The action table and what the primary menu, Keyboard Shortcuts and About make of it.

use crate::edit;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;

/// Every action's name, label and accelerators, which the menu and Keyboard Shortcuts both read,
/// so they cannot disagree.
pub const ACTIONS: &[(&str, &str, &[&str])] = &[
    ("win.open-folder", "Open Folder…", &["<Primary>o"]),
    ("win.find", "Search Photos", &["<Primary>f"]),
    ("win.import", "Import…", &["<Primary><Shift>i"]),
    ("win.rename", "Rename…", &["F2"]),
    ("win.undo-edit", "Undo Edit", &["<Primary>z"]),
    ("win.redo-edit", "Redo Edit", &["<Primary><Shift>z"]),
    ("win.copy-edits", "Copy Edits", &["<Primary><Shift>c"]),
    ("win.paste-edits", "Paste Edits", &["<Primary><Shift>v"]),
    ("win.save-as", "Save As…", &["<Primary><Shift>s"]),
    ("win.overwrite", "Overwrite Original…", &[]),
    ("win.batch", "Apply a Preset to the Selection…", &[]),
    // `M` alone in the grid, which a chord here would take from the search entry.
    ("win.map", "Map", &[]),
    ("win.geotag", "Geotag from GPX…", &[]),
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
/// Quit closes each window, so one with edits not saved asks first, and the application ends
/// with its last window.
pub fn install_app_actions(app: &adw::Application) {
    let quit = gio::SimpleAction::new("quit", None);
    quit.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| {
            for window in app.windows() {
                window.close();
            }
        }
    ));
    app.add_action(&quit);
    for (action, _, accels) in ACTIONS {
        app.set_accels_for_action(action, accels);
    }
}

/// The `win.` actions of `window`.
pub fn install(window: &Rc<Window>) {
    for (full, _, _) in ACTIONS {
        let Some(name) = full.strip_prefix("win.") else {
            continue;
        };
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(window);
        action.connect_activate(move |_, _| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match name {
                "open-folder" => window.choose_folder(),
                "find" => window.find(),
                "import" => crate::import::open(&window, None),
                "rename" => crate::rename::open(&window),
                "undo-edit" | "redo-edit" => undo(&window, name == "undo-edit"),
                "copy-edits" => {
                    if let Some(item) = window.current().first() {
                        window.edit.copy(item);
                    }
                }
                "paste-edits" => window.edit.paste(&window.current()),
                "save-as" => edit::save::save_as(&window),
                "overwrite" => edit::save::overwrite(&window),
                "batch" => drop(edit::save::batch(&window)),
                "map" => crate::map::open(&window),
                "geotag" => crate::geotag::open(&window),
                "sidebar" => window.toggle_sidebar(),
                "preferences" => window.prefs().present(&window.window),
                "shortcuts" => shortcuts(&window.window),
                "about" => about(&window.window),
                _ => {}
            }
        });
        window.window.add_action(&action);
    }
}

/// The primary menu's button. `primary` gives it GNOME's `F10`.
pub fn menu_button() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    // By what an item changes: which library the window is on, its photos, then the application.
    let sections: [&[&str]; 5] = [
        &["win.open-folder"],
        &["win.import", "win.rename"],
        &["win.map", "win.geotag"],
        &["win.save-as", "win.overwrite", "win.batch"],
        &["win.preferences", "win.shortcuts", "win.about", "app.quit"],
    ];
    for actions in sections {
        let section = gio::Menu::new();
        for action in actions {
            section.append(Some(label_of(action)), Some(action));
        }
        menu.append_section(None, &section);
    }
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Main Menu")
        .menu_model(&menu)
        .primary(true)
        .valign(gtk::Align::Center)
        .build()
}

/// Undo or redo the loupe's photo's last edit, or a text's own typing while one has the
/// keyboard, since the application's chords come before a widget's own.
fn undo(window: &Window, back: bool) {
    let focus = gtk::prelude::GtkWindowExt::focus(&window.window);
    if let Some(text) = focus.and_downcast::<gtk::Text>() {
        let action = if back { "text.undo" } else { "text.redo" };
        let _ = text.activate_action(action, None);
        return;
    }
    match back {
        true => window.edit.undo(),
        false => window.edit.redo(),
    }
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

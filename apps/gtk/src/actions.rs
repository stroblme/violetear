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
    (
        "win.open-remote",
        "Open Remote Library…",
        &["<Primary><Shift>o"],
    ),
    ("win.nextcloud", "Add Nextcloud Account…", &[]),
    ("win.find", "Search Photos", &["<Primary>f"]),
    ("win.save-search", "Save Search as Smart Album…", &[]),
    ("win.find-duplicates", "Find Duplicates…", &[]),
    ("win.find-similar", "Find Similar Photos…", &[]),
    ("win.find-suspects", "Find Blurred or Badly Exposed…", &[]),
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
    ("win.slideshow", "Slideshow", &["F5"]),
    ("win.print", "Print…", &["<Primary>p"]),
    ("win.terminal", "New Terminal", &["<Primary>j"]),
    ("win.close-tab", "Close Tab", &["<Primary>w"]),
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
    set_accels(app.upcast_ref(), false);
}

thread_local! {
    /// Whether the chords installed are those a focused terminal keeps.
    static IN_TERMINAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Install every action's chords, or only those a terminal keeps while one has the keyboard.
fn set_accels(app: &gtk::Application, in_terminal: bool) {
    IN_TERMINAL.set(in_terminal);
    for (action, _, accels) in ACTIONS {
        let kept: Vec<&str> = (accels.iter().copied())
            .filter(|accel| !in_terminal || kept_in_terminal(action, accel))
            .collect();
        app.set_accels_for_action(action, &kept);
    }
}

/// Take the chords away as a terminal gets the keyboard and give them back as it leaves, since
/// the application's chords come before a widget's own and would take Ctrl+Z, Ctrl+P and the
/// rest from the shell.
pub fn sync_accels(app: &gtk::Application, in_terminal: bool) {
    if IN_TERMINAL.get() != in_terminal {
        set_accels(app, in_terminal);
    }
}

/// Whether a focused terminal keeps `accel` for `action`: New Terminal, Close Tab and the chords
/// with Control and Shift, which a shell does not use, as accent's terminal keeps them.
fn kept_in_terminal(action: &str, accel: &str) -> bool {
    matches!(action, "win.terminal" | "win.close-tab")
        || (accel.contains("<Primary>") && accel.contains("<Shift>"))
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
                "open-remote" => crate::connect::ask(&window, None, false),
                "nextcloud" => crate::nextcloud::ask(&window, None, None),
                "find" => window.find(),
                "save-search" => crate::albums::save(&window),
                "find-duplicates" => window.find_groups(crate::groups::Find::Duplicates),
                "find-similar" => window.find_groups(crate::groups::Find::Similar),
                "find-suspects" => window.find_suspects(),
                "import" => crate::import::open(&window, None),
                "rename" => crate::rename::open(&window),
                "undo-edit" | "redo-edit" => undo(&window, name == "undo-edit"),
                // A focused terminal copies and pastes text with the same chords.
                "copy-edits" => match crate::terminal::focused(&window) {
                    Some(term) => term.copy(),
                    None => {
                        if let Some(item) = window.current().first() {
                            window.edit.copy(item);
                        }
                    }
                },
                "paste-edits" => match crate::terminal::focused(&window) {
                    Some(term) => term.paste(),
                    None => window.edit.paste(&window.current()),
                },
                "save-as" => edit::save::save_as(&window),
                "overwrite" => edit::save::overwrite(&window),
                "batch" => drop(edit::save::batch(&window)),
                "map" => crate::map::open(&window),
                "geotag" => crate::geotag::open(&window),
                "slideshow" => crate::slideshow::start(&window),
                "print" => crate::print::print(&window),
                "terminal" => window.open_terminal(None),
                "close-tab" => {
                    if let Some(page) = window.tabs.selected_page() {
                        window.tabs.close_page(&page);
                    }
                }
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

/// What a library elsewhere may not offer, which [`sync_offered`] turns off and explains.
const MAY_NOT_OFFER: [&str; 8] = [
    "win.import",
    "win.rename",
    "win.find-duplicates",
    "win.find-similar",
    "win.find-suspects",
    "win.geotag",
    "win.overwrite",
    "win.batch",
];

/// Turn off what the library open does not offer, so nothing fails late, and say why on its item
/// of the primary menu. A `GMenu` item holds no tooltip, so it goes on the menu's own button for
/// the item, which GTK shows while the item is insensitive. That button is a `GtkModelButton`,
/// which activates its item without being `GtkActionable`, so it is found by its label. Overwrite
/// Original then follows the photo as well (`Edit::sync_actions`).
pub fn sync_offered(window: &Window) {
    let library = window.library();
    let why = |action: &str| library.as_ref().and_then(|l| l.unoffered(action));
    for action in MAY_NOT_OFFER {
        let name = action.trim_start_matches("win.");
        if let Some(action) = window
            .window
            .lookup_action(name)
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(why(&format!("win.{name}")).is_none());
        }
    }
    let mut widgets: Vec<gtk::Widget> = window
        .menu
        .popover()
        .into_iter()
        .map(Cast::upcast)
        .collect();
    while let Some(widget) = widgets.pop() {
        let text = (widget.type_().name() == "GtkModelButton")
            .then(|| widget.property::<Option<String>>("text"))
            .flatten();
        let action = text.and_then(|text| MAY_NOT_OFFER.into_iter().find(|a| label_of(a) == text));
        if let Some(action) = action {
            widget.set_tooltip_text(why(action));
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            widgets.push(widget);
        }
    }
    window.edit.sync_actions();
}

/// The primary menu's button. `primary` gives it GNOME's `F10`.
pub fn menu_button() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    // By what an item changes: which library the window is on, its photos, the views over the
    // whole library, the places, the edits, what shows or prints the photos, the shell beside
    // them, then the application.
    let sections: [&[&str]; 8] = [
        &["win.open-folder", "win.open-remote", "win.nextcloud"],
        &["win.import", "win.rename"],
        &[
            "win.save-search",
            "win.find-duplicates",
            "win.find-similar",
            "win.find-suspects",
        ],
        &["win.map", "win.geotag"],
        &["win.save-as", "win.overwrite", "win.batch"],
        &["win.slideshow", "win.print"],
        &["win.terminal"],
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

/// A line of Keyboard Shortcuts: an action, its label and chords read from [`ACTIONS`], or a
/// key a view handles itself, which no accelerator may take from a text being typed into.
enum Shortcut {
    Action(&'static str),
    Key(&'static str, &'static str),
}

use Shortcut::{Action, Key};

/// Keyboard Shortcuts' sections, in the groups of DESIGN.md's keyboard table.
const SHORTCUTS: &[(&str, &[Shortcut])] = &[
    (
        "Library",
        &[
            Action("win.open-folder"),
            Action("win.open-remote"),
            Action("win.import"),
            Action("win.rename"),
            Action("win.find"),
        ],
    ),
    (
        "Grid and Loupe",
        &[
            Key("Open Photo in the Loupe", "Return"),
            Key("Next or Previous Photo in the Loupe", "Right Left"),
            Key("Back to the Grid", "Escape"),
            Key("Play or Pause a Video", "space"),
            Key("Show Stacks or Every Photo", "s"),
            Key("Open or Close the Selected Stacks", "<Shift>s"),
            Key("Zoom In, Zoom Out", "plus minus"),
            Key("Fit, 100 %", "<Primary>0 <Primary>1"),
        ],
    ),
    (
        "Map",
        &[
            Key("Map", "m"),
            Key("Select a Cluster’s Photos", "space"),
            Key("Open a Cluster’s Top Photo in the Loupe", "Return"),
            Key("Pan the Map", "Left Right Up Down"),
        ],
    ),
    (
        "Compare and Survey",
        &[
            Key("Compare, Survey", "c n"),
            Key("Next or Previous Candidate", "Right Left"),
            Key("Make the Candidate the Select, Swap Them", "Up Down"),
            Key("Other Side in Compare", "Tab"),
            Key("Link or Unlink Zoom in Compare", "l"),
            Key("Move in Survey", "Left Right Up Down"),
            Key("Drop From Survey", "slash"),
        ],
    ),
    (
        "Culling",
        &[
            Key("Stars", "0...5"),
            Key("Pick, Reject, Unflag", "p x u"),
            Key("Red, Yellow, Green, Blue Label", "6...9"),
            Key("Reject All but the Best of a Group", "b"),
        ],
    ),
    (
        "Editing",
        &[
            Key("Show the Original", "backslash"),
            Key("Edit Pane", "d"),
            Key("Crop, Heal", "r q"),
            Key("Put the Tool Down", "Escape Return"),
            Key(
                "Size the Disc, Remove It",
                "bracketleft bracketright Delete",
            ),
            Action("win.undo-edit"),
            Action("win.redo-edit"),
            Action("win.copy-edits"),
            Action("win.paste-edits"),
            Action("win.save-as"),
        ],
    ),
    (
        "Slideshow and Printing",
        &[
            Action("win.slideshow"),
            Key("Pause the Slideshow", "space"),
            Key("Next or Previous Photo in the Slideshow", "Right Left"),
            Key("End the Slideshow", "Escape"),
            Action("win.print"),
        ],
    ),
    (
        "Terminal",
        &[
            Action("win.terminal"),
            Action("win.close-tab"),
            Key(
                "Copy, Paste in a Terminal",
                "<Primary><Shift>c <Primary><Shift>v",
            ),
            Key(
                "Zoom a Terminal In, Out, Back",
                "<Primary>plus <Primary>minus <Primary>0",
            ),
            Key(
                "Previous or Next Tab",
                "<Primary>Page_Up <Primary>Page_Down",
            ),
            Key("Open in Terminal on a Folder's Row", "Menu <Shift>F10"),
        ],
    ),
    (
        "Application",
        &[
            Action("win.sidebar"),
            Key("Primary Menu", "F10"),
            Action("win.preferences"),
            Action("win.shortcuts"),
            Action("app.quit"),
        ],
    ),
];

/// The chords [`ACTIONS`] gives `action`.
fn accels_of(action: &str) -> &'static [&'static str] {
    (ACTIONS.iter())
        .find(|(name, _, _)| *name == action)
        .map_or(&[], |(_, _, accels)| *accels)
}

/// Keyboard Shortcuts: every chord and key, in [`SHORTCUTS`]' sections.
fn shortcuts(window: &adw::ApplicationWindow) {
    let dialog = adw::ShortcutsDialog::new();
    for (title, lines) in SHORTCUTS {
        let section = adw::ShortcutsSection::new(Some(title));
        for line in *lines {
            let (label, keys) = match line {
                Action(action) => (label_of(action), accels_of(action).join(" ")),
                Key(label, keys) => (*label, keys.to_string()),
            };
            section.add(adw::ShortcutsItem::new(label, &keys));
        }
        dialog.add(section);
    }
    dialog.present(Some(window));
}

fn about(window: &adw::ApplicationWindow) {
    let about = adw::AboutDialog::builder()
        .application_name("Colibri")
        .application_icon(crate::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("stroblme")
        .license_type(gtk::License::Gpl30)
        .website("https://github.com/stroblme/colibri")
        .comments("Photo manager and light editor.")
        .build();
    // OpenStreetMap's attribution, as its licence asks wherever its map shows.
    about.add_legal_section(
        "Map",
        Some("© OpenStreetMap contributors"),
        gtk::License::Custom,
        Some(
            "The map’s data is © <a href=\"https://www.openstreetmap.org/copyright\">OpenStreetMap contributors</a>, available under the Open Database License, and its tiles come from the OpenStreetMap Foundation’s tile servers.",
        ),
    );
    about.present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keyboard Shortcuts lists every action that has a chord.
    #[test]
    fn every_chord_is_in_keyboard_shortcuts() {
        let listed: Vec<&str> = (SHORTCUTS.iter())
            .flat_map(|(_, lines)| lines.iter())
            .filter_map(|line| match line {
                Action(action) => Some(*action),
                Key(..) => None,
            })
            .collect();
        for (action, _, accels) in ACTIONS {
            assert!(accels.is_empty() || listed.contains(action), "{action}");
        }
    }

    /// A focused terminal keeps its own chords and Control+Shift ones, and the shell gets the rest.
    #[test]
    fn a_terminal_keeps_only_its_own_chords() {
        assert!(kept_in_terminal("win.terminal", "<Primary>j"));
        assert!(kept_in_terminal("win.close-tab", "<Primary>w"));
        assert!(kept_in_terminal("win.copy-edits", "<Primary><Shift>c"));
        for (action, accel) in [
            ("win.undo-edit", "<Primary>z"),
            ("win.print", "<Primary>p"),
            ("app.quit", "<Primary>q"),
            ("win.rename", "F2"),
        ] {
            assert!(!kept_in_terminal(action, accel), "{action}");
        }
    }
}

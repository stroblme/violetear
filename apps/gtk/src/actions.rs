//! The action table and what the primary menu, Keyboard Shortcuts and About make of it.

use crate::item::Item;
use crate::panes::Side;
use crate::views::Front;
use crate::window::Window;
use crate::{cull, edit, palette};
use adw::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;
use violetear_core::{Flag, Label, decode};

/// Every action's name, label and accelerators, which the menus, the palette and Keyboard
/// Shortcuts all read, so they cannot disagree. A name with a target, as `win.rate(3)`, is one
/// choice of an action with a parameter.
pub const ACTIONS: &[(&str, &str, &[&str])] = &[
    ("win.open-folder", "Open Folder…", &["<Primary>o"]),
    (
        "win.open-remote",
        "Open Remote Library…",
        &["<Primary><Shift>o"],
    ),
    ("win.nextcloud", "Add Nextcloud Account…", &[]),
    ("win.open-recent", "Open Recent…", &["<Primary>r"]),
    // The start screen in a window of its own, from the palette and the launcher's menu.
    ("app.new-window", "New Window", &[]),
    // A photo in a window with no library, stepping through its folder.
    ("win.open-file", "Open File…", &[]),
    ("win.go-to-photo", "Go to Photo…", &["<Primary>e"]),
    (
        "win.commands",
        "Run a Command…",
        &["<Primary>p", "<Primary><Shift>p"],
    ),
    // `Ctrl+F` over the grid and `Ctrl+Shift+F` from any tab, as accent's Find and Search.
    ("win.find", "Find", &["<Primary>f"]),
    ("win.search", "Search Photos", &["<Primary><Shift>f"]),
    ("win.search-content", "Search by Content", &[]),
    ("win.save-search", "Save Search as Smart Album…", &[]),
    ("win.find-duplicates", "Find Duplicates…", &[]),
    ("win.find-similar", "Find Similar Photos…", &[]),
    ("win.find-suspects", "Find Blurred or Badly Exposed…", &[]),
    ("win.import", "Import…", &["<Primary><Shift>i"]),
    // What a photo's menu offers for the current photos. `C`, `N` and `D` alone in the views and
    // the culling keys, which a chord here would take from a text being typed into.
    ("win.open-photo", "Open", &[]),
    ("win.compare", "Compare", &[]),
    ("win.survey", "Survey", &[]),
    ("win.edit-photo", "Edit", &[]),
    ("win.rate(0)", "No Stars", &[]),
    ("win.rate(1)", "1 Star", &[]),
    ("win.rate(2)", "2 Stars", &[]),
    ("win.rate(3)", "3 Stars", &[]),
    ("win.rate(4)", "4 Stars", &[]),
    ("win.rate(5)", "5 Stars", &[]),
    ("win.flag('pick')", "Pick", &[]),
    ("win.flag('reject')", "Reject", &[]),
    ("win.flag('none')", "Unflag", &[]),
    ("win.label('red')", "Red Label", &[]),
    ("win.label('yellow')", "Yellow Label", &[]),
    ("win.label('green')", "Green Label", &[]),
    ("win.label('blue')", "Blue Label", &[]),
    ("win.rename", "Rename…", &["F2"]),
    ("win.undo", "Undo", &["<Primary>z"]),
    ("win.redo", "Redo", &["<Primary><Shift>z"]),
    ("win.copy-edits", "Copy Edits", &["<Primary><Shift>c"]),
    ("win.paste-edits", "Paste Edits", &["<Primary><Shift>v"]),
    ("win.save-as", "Save As…", &["<Primary><Shift>s"]),
    ("win.overwrite", "Overwrite Original…", &[]),
    ("win.batch", "Apply a Preset to the Selection…", &[]),
    // The operation bar's, while it shows.
    ("win.stop", "Stop", &[]),
    // Accent's chord for its graph, beside `M` alone in the views, which a chord here would take from
    // the search entry.
    ("win.map", "Map", &["<Primary><Shift>m"]),
    ("win.show-on-map", "Show on Map", &[]),
    ("win.geotag", "Geotag from GPX…", &[]),
    // The Camera tab, which the toast of a camera in PC Remote mode opens too, and its shutter on
    // `F12`, Lightroom's key for it, which no text takes.
    ("win.camera", "Camera", &[]),
    // A camera's PC Remote over the network, logged in to from a dialog.
    ("win.camera-wifi", "Connect over Wi-Fi…", &[]),
    ("win.shoot", "Shoot", &["F12"]),
    // The shutter's half press, which focuses, beside Shoot.
    ("win.focus", "Focus", &["<Shift>F12"]),
    ("win.slideshow", "Slideshow", &["F5"]),
    ("win.print", "Print…", &[]),
    ("win.copy-path", "Copy Path", &[]),
    ("win.open-in-terminal", "Open in Terminal", &[]),
    ("win.show-in-files", "Show in Files", &[]),
    // `Delete` alone in the views, which a chord here would take from a text being typed into.
    ("win.trash", "Move to Trash…", &[]),
    // `Ctrl+0` and `Ctrl+1`, which the loupe and compare handle themselves, as a terminal zooms
    // its font with `Ctrl+0`.
    ("win.zoom-fit", "Zoom to Fit", &[]),
    ("win.zoom-actual", "Zoom to 100 %", &[]),
    ("win.terminal", "New Terminal", &["<Primary>j"]),
    ("win.close-tab", "Close Tab", &["<Primary>w"]),
    // accent's splits: Split Right on VS Code's chord, the other three in the tab menu and the
    // palette, and Move Tab Left and Right on `Shift+Alt`, Up and Down unbound (`panes.rs`).
    ("win.split-right", "Split Right", &["<Primary>backslash"]),
    ("win.split-left", "Split Left", &[]),
    ("win.split-up", "Split Up", &[]),
    ("win.split-down", "Split Down", &[]),
    ("win.move-tab-left", "Move Tab Left", &["<Shift><Alt>Left"]),
    (
        "win.move-tab-right",
        "Move Tab Right",
        &["<Shift><Alt>Right"],
    ),
    ("win.move-tab-up", "Move Tab Up", &[]),
    ("win.move-tab-down", "Move Tab Down", &[]),
    ("win.move-to-new-window", "Move to New Window", &[]),
    ("win.close-pane-tabs", "Close Tabs in Pane", &[]),
    ("win.sidebar", "Toggle Sidebar", &["F9"]),
    ("win.preferences", "Preferences", &["<Primary>comma"]),
    // GNOME's chord for it, `Ctrl+?`.
    (
        "win.shortcuts",
        "Keyboard Shortcuts",
        &["<Primary>question"],
    ),
    ("win.about", "About Violetear", &[]),
    ("app.quit", "Quit", &["<Primary>q"]),
];

/// The culling keys, which the photo menu and the palette show beside their commands. Each view hears
/// them itself (`cull::key`), as an accelerator would take one from a text being typed into.
const CULLING_KEYS: &[(&str, &str)] = &[
    ("win.rate(0)", "0"),
    ("win.rate(1)", "1"),
    ("win.rate(2)", "2"),
    ("win.rate(3)", "3"),
    ("win.rate(4)", "4"),
    ("win.rate(5)", "5"),
    ("win.flag('pick')", "p"),
    ("win.flag('reject')", "x"),
    ("win.flag('none')", "u"),
    ("win.label('red')", "6"),
    ("win.label('yellow')", "7"),
    ("win.label('green')", "8"),
    ("win.label('blue')", "9"),
];

/// The actions whose own sync enables them, the Edit pane's for Overwrite Original.
const OWN_SYNC: &[&str] = &["win.overwrite"];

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

/// Whether a focused terminal keeps `accel` for `action`: New Terminal, Close Tab, Move Tab and
/// the chords with Control and Shift, which a shell does not use, as accent's terminal keeps them,
/// while `Ctrl+\` stays the shell's quit.
fn kept_in_terminal(action: &str, accel: &str) -> bool {
    matches!(
        action,
        "win.terminal" | "win.close-tab" | "win.move-tab-left" | "win.move-tab-right"
    ) || (accel.contains("<Primary>") && accel.contains("<Shift>"))
}

/// The `win.` actions of `window`, one for each name of [`ACTIONS`] and one for all the choices
/// of an action with a parameter.
pub fn install(window: &Rc<Window>) {
    for (full, _, _) in ACTIONS {
        let Some(detailed) = full.strip_prefix("win.") else {
            continue;
        };
        let Ok((name, target)) = gio::Action::parse_detailed_name(detailed) else {
            continue;
        };
        if window.window.lookup_action(&name).is_some() {
            continue;
        }
        let action = gio::SimpleAction::new(&name, target.as_ref().map(|t| t.type_()));
        let weak = Rc::downgrade(window);
        let name = name.to_string();
        action.connect_activate(move |_, target| {
            if let Some(window) = weak.upgrade() {
                run(&window, &name, target);
            }
        });
        window.window.add_action(&action);
    }
    // The header's pair walks the view's history even while a text has the keyboard, which a
    // click leaves where it was.
    for (button, back) in [(&window.undo, true), (&window.redo, false)] {
        let weak = Rc::downgrade(window);
        button.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                walk(&window, back);
            }
        });
    }
    // Hide from Grid and Show in Grid on a folder's row name its folder, which they turn the
    // other way.
    let hide = gio::SimpleAction::new("hide-folder", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(window);
    hide.connect_activate(move |_, rel| {
        if let (Some(window), Some(rel)) = (weak.upgrade(), rel.and_then(|v| v.str())) {
            let hidden = window.hidden().iter().any(|h| h == rel);
            window.hide_folder(rel, !hidden);
        }
    });
    window.window.add_action(&hide);
    // Open in Files on a folder's row names its folder.
    let files = gio::SimpleAction::new("files-here", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(window);
    files.connect_activate(move |_, rel| {
        if let (Some(window), Some(rel)) = (weak.upgrade(), rel.and_then(|v| v.str())) {
            window.open_in_files(rel);
        }
    });
    window.window.add_action(&files);
}

/// Run the `win.` action `name`, with `target` for one with a parameter.
fn run(window: &Rc<Window>, name: &str, target: Option<&glib::Variant>) {
    let current = || window.current();
    match name {
        "open-folder" => window.choose_folder(),
        "open-file" => window.choose_file(),
        "open-remote" => crate::connect::ask(window, None, false),
        "nextcloud" => crate::nextcloud::ask(window, None, None),
        "open-recent" => drop(palette::open(window, palette::Mode::Libraries)),
        "go-to-photo" => drop(palette::open(window, palette::Mode::Photos)),
        "commands" => drop(palette::open(window, palette::Mode::Commands)),
        "find" | "search" => window.find(),
        "search-content" => window.find_by_content(),
        "save-search" => crate::albums::save(window),
        "find-duplicates" => window.find_groups(crate::groups::Find::Duplicates),
        "find-similar" => window.find_groups(crate::groups::Find::Similar),
        "find-suspects" => window.find_suspects(),
        "import" => crate::import::open(window, None),
        "open-photo" | "edit-photo" => {
            // The loupe in front shows the current photo already, and opening it again would fit
            // it anew.
            if window.front() != Front::Loupe
                && let Some(item) = current().first()
            {
                window.pick_photo(&item.rel(), true);
            }
            // After the loupe takes the keyboard on idle, so the pane's first control has it, as
            // `D` gives it.
            let weak = Rc::downgrade(window);
            let edit = name == "edit-photo";
            glib::idle_add_local_once(move || {
                if let Some(window) = weak.upgrade().filter(|_| edit) {
                    window.edit.present();
                }
            });
        }
        "compare" => crate::compare::open(window),
        "survey" => crate::survey::open_on(window, window.viewed()),
        "rate" | "flag" | "label" => {
            if let Some(edit) = target.and_then(|t| culling(name, t)) {
                cull::apply(window, &current(), edit, false);
            }
        }
        "rename" => crate::rename::open(window),
        "undo" | "redo" => undo(window, name == "undo"),
        // A focused terminal copies and pastes text with the same chords.
        "copy-edits" => match crate::terminal::focused(window) {
            Some(term) => term.copy(),
            None => {
                if let Some(item) = current().first() {
                    window.edit.copy(item);
                }
            }
        },
        "paste-edits" => match crate::terminal::focused(window) {
            Some(term) => term.paste(),
            None => window.edit.paste(&current()),
        },
        "save-as" => drop(edit::save::save_as(window)),
        "overwrite" => edit::save::overwrite(window),
        "batch" => drop(edit::save::batch(window)),
        "stop" => window.busy.halt(),
        "map" => crate::map::open(window),
        "show-on-map" => {
            if let Some((lat, lon)) = current().iter().find_map(|i| i.photo().exif.gps) {
                crate::map::show_place(window, lat, lon);
            }
        }
        "geotag" => crate::geotag::open(window),
        "camera" => crate::camera::open(window),
        "camera-wifi" => crate::camera::ask_wifi(window),
        "shoot" => crate::camera::shoot(window),
        "focus" => crate::camera::focus(window),
        "slideshow" => crate::slideshow::start(window),
        "print" => crate::print::print(window),
        "copy-path" => window.copy_paths(&current()),
        "open-in-terminal" => {
            if let Some(item) = current().first() {
                let rel = item.rel();
                window.open_terminal(Some(rel.rsplit_once('/').map_or("", |(folder, _)| folder)));
            }
        }
        "show-in-files" => {
            if let Some(item) = current().first() {
                window.show_in_files(item);
            }
        }
        "trash" => crate::trash::ask(window),
        "zoom-fit" => window.zoom_front(None),
        "zoom-actual" => window.zoom_front(Some(1.0)),
        "terminal" => window.open_terminal(None),
        "close-tab" => {
            let tabs = window.tabs();
            if let Some(page) = tabs.selected_page() {
                tabs.close_page(&page);
            }
        }
        "split-right" => window.split_tab(Side::Right),
        "split-left" => window.split_tab(Side::Left),
        "split-up" => window.split_tab(Side::Up),
        "split-down" => window.split_tab(Side::Down),
        "move-tab-left" => window.move_tab(Side::Left),
        "move-tab-right" => window.move_tab(Side::Right),
        "move-tab-up" => window.move_tab(Side::Up),
        "move-tab-down" => window.move_tab(Side::Down),
        "move-to-new-window" => {
            if let Some(page) = window.tab_asked() {
                window.move_apart(&page);
            }
        }
        "close-pane-tabs" => window.close_pane_tabs(),
        "sidebar" => window.toggle_sidebar(),
        "preferences" => window.prefs().present(&window.window),
        "shortcuts" => shortcuts(&window.window),
        "about" => about(&window.window),
        _ => {}
    }
}

/// The culling edit a choice of Rate, Flag or Label names.
fn culling(name: &str, target: &glib::Variant) -> Option<cull::Edit> {
    if name == "rate" {
        return Some(cull::Edit::Stars(u8::try_from(target.get::<i32>()?).ok()?));
    }
    Some(match target.str()? {
        "pick" => cull::Edit::Flag(Flag::Pick),
        "reject" => cull::Edit::Flag(Flag::Reject),
        "none" => cull::Edit::Flag(Flag::None),
        "red" => cull::Edit::Label(Label::Red),
        "yellow" => cull::Edit::Label(Label::Yellow),
        "green" => cull::Edit::Label(Label::Green),
        "blue" => cull::Edit::Label(Label::Blue),
        _ => return None,
    })
}

/// Turn off what the library open does not offer (`Window::sync_front`), so nothing fails late,
/// a photo's menu hiding it and the palette leaving it out, and say why on its item of the
/// primary menu. A `GMenu` item holds no tooltip, so it goes on the menu's own button for
/// the item, which GTK shows while the item is insensitive. That button is a `GtkModelButton`,
/// which activates its item without being `GtkActionable`, so it is found by its label. Overwrite
/// Original then follows the photo as well (`Edit::sync_actions`).
pub fn sync_offered(window: &Window) {
    let library = window.library();
    let why = |action: &str| library.as_ref().and_then(|l| l.unoffered(action));
    window.sync_front();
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
        let action = text.and_then(|text| ACTIONS.iter().find(|(_, label, _)| *label == text));
        if let Some((action, _, _)) = action {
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
    // What the window does whichever photo is in front, after accent's `primary_actions`: which
    // library the window is on, what comes into it, the views over the whole library, the shell
    // beside it, then the application. A photo's commands are its menu's and the palette's.
    let sections: [&[&str]; 5] = [
        &[
            "win.open-folder",
            "win.open-file",
            "win.open-remote",
            "win.nextcloud",
            "win.open-recent",
        ],
        &["win.import", "win.camera"],
        &[
            "win.map",
            "win.find-duplicates",
            "win.find-similar",
            "win.find-suspects",
        ],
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

/// Undo or redo a text's own typing while one has the keyboard, since the application's chords
/// come before a widget's own, else in the view in front ([`walk`]), as where an entry of the Info
/// pane has no typing to undo, since what it says may have been added by a click.
fn undo(window: &Rc<Window>, back: bool) {
    let focus = gtk::prelude::GtkWindowExt::focus(&window.window);
    if let Some(text) = focus.and_downcast::<gtk::Text>() {
        let action = if back { "text.undo" } else { "text.redo" };
        let was = text.text();
        let _ = text.activate_action(action, None);
        if text.text() != was || !text.is_ancestor(&window.info.root) {
            return;
        }
    }
    walk(window, back);
}

/// Undo or redo in the view in front, as the header's pair does: the photo's edits in the loupe,
/// the window's history of culling and metadata writes elsewhere, and nothing in a terminal. A
/// window with no library has no grid to walk that history in, so there it follows the photo's
/// edits in the loupe.
fn walk(window: &Rc<Window>, back: bool) {
    let (undo, redo) = window.edit.can();
    let edits = if back { undo } else { redo };
    match (window.front(), back) {
        (Front::Loupe, _) if window.loose.get() && !edits => window.walk_history(back),
        (Front::Loupe, true) => window.edit.undo(),
        (Front::Loupe, false) => window.edit.redo(),
        (Front::Terminal, _) => {}
        _ => window.walk_history(back),
    }
}

/// What decides which commands apply, read afresh as the view in front or its photos change.
struct Facts {
    /// Whether a library is open, which a window with no library holding a file's folder is not.
    library: bool,
    /// Whether the window holds a file's folder and no library.
    loose: bool,
    /// Whether the library is a folder here, whose photos have paths and shells.
    local: bool,
    front: Front,
    /// The photos the commands act on.
    current: Vec<Item>,
    /// How many photos Survey takes (`Window::viewed`), the grid's selection outside the loupe and
    /// compare, and how many compare steps through (`compare::pool_len`).
    selected: usize,
    shown: usize,
    /// Whether the history of the view in front has a step to undo and one to redo.
    history: (bool, bool),
    /// Whether Copy Edits took something.
    copied: bool,
    /// Whether the Edit pane holds a photo, which Save As saves.
    editing: bool,
    zoom: Zoom,
    /// Whether the Camera tab's session is up, which Shoot needs.
    shooting: bool,
    /// Whether the operation bar offers Stop.
    stoppable: bool,
}

/// What the view in front zooms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Zoom {
    None,
    Photo,
    Map,
}

impl Facts {
    fn of(window: &Window) -> Facts {
        let front = window.front();
        let (edits, writes) = (window.edit.can(), window.history.can());
        let history = match front {
            Front::Loupe if window.loose.get() => (edits.0 || writes.0, edits.1 || writes.1),
            Front::Loupe => edits,
            Front::Terminal | Front::None => (false, false),
            _ => writes,
        };
        let zoom = match front {
            Front::Map => Zoom::Map,
            _ if window.front_zoom().is_some() => Zoom::Photo,
            _ => Zoom::None,
        };
        Facts {
            library: window.library().is_some() && !window.loose.get(),
            loose: window.loose.get(),
            local: window.library().is_some_and(|l| l.local().is_some()),
            front,
            current: window.current(),
            selected: window.viewed().len(),
            shown: crate::compare::pool_len(window),
            history,
            copied: window.edit.copied(),
            editing: window.edit.item().is_some(),
            zoom,
            shooting: (window.camera.borrow().as_ref()).is_some_and(|c| c.ready()),
            stoppable: window.busy.stop_shown(),
        }
    }

    /// Whether the action `name`, with no target, applies.
    fn applies(&self, name: &str) -> bool {
        let images = || (self.current.iter()).filter(|i| decode::decodes(i.rel().as_ref()));
        let any = !self.current.is_empty();
        // What acts on the grid's selection, which the duplicates and quality views do not show,
        // and which a menu of the loupe's or a compare side's photo is not about.
        let grid = !matches!(self.front, Front::Groups | Front::Quality);
        let one = matches!(self.front, Front::Loupe | Front::Compare);
        match name {
            "win.undo" => self.history.0,
            "win.redo" => self.history.1,
            "win.close-tab" => !matches!(self.front, Front::Grid | Front::None),
            "win.split-right"
            | "win.split-left"
            | "win.split-up"
            | "win.split-down"
            | "win.move-tab-left"
            | "win.move-tab-right"
            | "win.move-tab-up"
            | "win.move-tab-down"
            | "win.close-pane-tabs" => self.front != Front::None,
            // A loupe's photo of a library here, which opens in a window with no library.
            "win.move-to-new-window" => self.local && !self.loose,
            // A focused terminal copies and pastes its text with them.
            "win.copy-edits" => self.front == Front::Terminal || images().next().is_some(),
            "win.paste-edits" => {
                self.front == Front::Terminal || (self.copied && images().next().is_some())
            }
            "win.save-as" => self.editing || (self.current.len() == 1 && images().count() == 1),
            "win.print" => images().next().is_some(),
            "win.edit-photo" => self.current.len() == 1 && images().count() == 1,
            // The view in front would only start over.
            "win.compare" => any && self.shown > 1 && self.front != Front::Compare,
            "win.survey" => grid && self.selected > 1 && self.front != Front::Survey,
            "win.open-photo" => any && self.front != Front::Loupe,
            "win.batch" => grid && !one && self.selected > 0,
            "win.stop" => self.stoppable,
            "win.geotag" => grid && !one && self.library,
            "win.slideshow" => grid && self.library,
            "win.show-on-map" => {
                self.library && (self.current.iter()).any(|i| i.photo().exif.gps.is_some())
            }
            // A library elsewhere offers no tethering, as its shots land in a folder here.
            "win.camera" => self.local && self.library,
            "win.camera-wifi" => self.local && self.library,
            "win.shoot" => self.shooting && self.front == Front::Camera,
            "win.focus" => self.shooting && self.front == Front::Camera,
            "win.zoom-fit" => self.zoom != Zoom::None,
            "win.zoom-actual" => self.zoom == Zoom::Photo,
            "win.copy-path" | "win.open-in-terminal" | "win.show-in-files" => self.local && any,
            "win.rename" | "win.trash" | "win.rate" | "win.flag" | "win.label" => any,
            "win.find" => self.library && self.front == Front::Grid,
            "win.go-to-photo"
            | "win.search"
            | "win.search-content"
            | "win.save-search"
            | "win.find-duplicates"
            | "win.find-similar"
            | "win.find-suspects"
            | "win.import"
            | "win.map" => self.library,
            _ => true,
        }
    }
}

/// `action` without the target a choice of an action with a parameter names.
fn base(action: &str) -> &str {
    action.split_once('(').map_or(action, |(name, _)| name)
}

impl Window {
    /// Offer the commands as the view in front and its photos allow, each disabled where it
    /// would do nothing, so a menu hides it, the palette leaves it out and its chord goes on to
    /// the widget with the keyboard, as accent's `sync_applicable` does. Undo and Redo show as a
    /// pair while the view in front has a history, the empty one greyed so neither moves under
    /// the pointer, and with any photo the Edit pane takes in the loupe, its decode on its way
    /// too, so its first edit moves nothing in the header. Before and After shows while a photo is
    /// edited and differs from its baseline, and the status bar shows the view's zoom.
    pub(crate) fn sync_front(&self) {
        let facts = Facts::of(self);
        let library = self.library();
        // What a library elsewhere does not offer yet (`sync_offered`).
        let offered = |name: &str| (library.as_ref()).is_none_or(|l| l.unoffered(name).is_none());
        for (full, _, _) in ACTIONS {
            let name = base(full);
            if OWN_SYNC.contains(&name) {
                continue;
            }
            let action = name
                .strip_prefix("win.")
                .and_then(|n| self.window.lookup_action(n));
            if let Some(action) = action.and_downcast::<gio::SimpleAction>() {
                action.set_enabled(facts.applies(name) && offered(name));
            }
        }
        let (undo, redo) = facts.history;
        let edits = facts.front == Front::Loupe;
        let editable = edits && (facts.current.iter()).any(|i| decode::decodes(i.rel().as_ref()));
        for (button, action, walks) in [
            (&self.undo, "win.undo", undo),
            (&self.redo, "win.redo", redo),
        ] {
            button.set_visible(undo || redo || editable);
            button.set_sensitive(walks);
            let label = label_of(action);
            button.set_tooltip_text(Some(&match edits {
                true => format!("{label} Edit"),
                false => label.to_string(),
            }));
        }
        // Only the grid shows stacks, so the toggle goes with its tab.
        self.stacks.set_visible(facts.front == Front::Grid);
        // The split view is the loupe's whose photo the Edit pane edits.
        let edited =
            (self.loupe()).filter(|_| facts.front == Front::Loupe && self.edit.item().is_some());
        // Shown while the photo differs from its baseline, or while the split view is on to turn
        // off.
        let compares = (edited.as_ref()).is_some_and(|l| l.split_on() || l.differs());
        self.before_after.set_visible(compares);
        self.before_after
            .set_active(edited.is_some_and(|l| l.split_on()));
        let zoom = match facts.zoom {
            Zoom::Photo => self.front_zoom().map(crate::statusbar::zoom_text),
            Zoom::Map => (self.map.borrow().as_ref()).map(|m| format!("Zoom {}", m.zoom().round())),
            Zoom::None => None,
        };
        self.status.set_zoom(zoom.as_deref());
        self.status.set_grid(facts.front == Front::Grid);
    }

    /// Whether the palette lists `action`: the window's own while enabled, the application's
    /// always.
    pub(crate) fn listed(&self, action: &str) -> bool {
        match base(action).strip_prefix("win.") {
            Some(name) => (self.window.lookup_action(name)).is_some_and(|a| a.is_enabled()),
            None => true,
        }
    }

    /// Open the folder `rel` in the file manager, for a library here. The file manager itself is
    /// asked on the session bus (`org.freedesktop.FileManager1`), as the default app for a folder
    /// may be violetear, which offers to open folders as libraries, and that default only where
    /// nothing answers to the name.
    fn open_in_files(self: &Rc<Self>, rel: &str) {
        let Some(root) = (self.library()).and_then(|l| Some(l.local()?.root().to_path_buf()))
        else {
            return;
        };
        let folder = gio::File::for_path(root.join(rel));
        let Some(bus) = (self.window.application()).and_then(|app| app.dbus_connection()) else {
            return self.launch_folder(&folder);
        };
        let weak = Rc::downgrade(self);
        let uris = vec![folder.uri().to_string()];
        bus.call(
            Some("org.freedesktop.FileManager1"),
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1",
            "ShowFolders",
            Some(&(uris, "").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            move |shown| {
                let (Err(e), Some(window)) = (shown, weak.upgrade()) else {
                    return;
                };
                let unowned = e.matches(gio::DBusError::ServiceUnknown)
                    || e.matches(gio::DBusError::NameHasNoOwner);
                match unowned {
                    true => window.launch_folder(&folder),
                    false => {
                        window.toast(&format!("Cannot open the folder in Files: {}", e.message()))
                    }
                }
            },
        );
    }

    /// Open `folder` with the default app for a folder, where no file manager answers on the bus.
    fn launch_folder(self: &Rc<Self>, folder: &gio::File) {
        let weak = Rc::downgrade(self);
        gtk::FileLauncher::new(Some(folder)).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |done| {
                let failed = done
                    .err()
                    .filter(|e| !e.matches(gtk::DialogError::Dismissed));
                if let (Some(e), Some(window)) = (failed, weak.upgrade()) {
                    window.toast(&format!("Cannot open the folder in Files: {}", e.message()));
                }
            },
        );
    }

    /// Show `item` selected in the file manager, for a library here.
    fn show_in_files(self: &Rc<Self>, item: &Item) {
        let Some(root) = (self.library()).and_then(|l| Some(l.local()?.root().to_path_buf()))
        else {
            return;
        };
        let file = gio::File::for_path(root.join(item.rel()));
        let weak = Rc::downgrade(self);
        gtk::FileLauncher::new(Some(&file)).open_containing_folder(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |done| {
                let failed = done
                    .err()
                    .filter(|e| !e.matches(gtk::DialogError::Dismissed));
                if let (Some(e), Some(window)) = (failed, weak.upgrade()) {
                    window.toast(&format!("Cannot show the photo in Files: {}", e.message()));
                }
            },
        );
    }

    /// Put the paths of `items` on the clipboard, one a line, for a library here.
    fn copy_paths(&self, items: &[Item]) {
        let Some(root) = (self.library()).and_then(|l| Some(l.local()?.root().to_path_buf()))
        else {
            return;
        };
        let paths: Vec<String> = (items.iter())
            .map(|i| root.join(i.rel()).display().to_string())
            .collect();
        self.window.clipboard().set_text(&paths.join("\n"));
        self.toast(&match paths.len() {
            1 => "Copied the path".to_string(),
            n => format!("Copied {n} paths"),
        });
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
            Action("win.open-recent"),
            Action("win.import"),
            Action("win.rename"),
            Key("Move to Trash", "Delete"),
            Key("Photo Menu", "Menu <Shift>F10"),
            Action("win.undo"),
            Action("win.redo"),
        ],
    ),
    (
        "Palette and Search",
        &[
            Action("win.commands"),
            Action("win.go-to-photo"),
            Action("win.find"),
            Action("win.search"),
        ],
    ),
    (
        "Grid and Loupe",
        &[
            Key("Open Photo in the Loupe", "Return"),
            Key("Next or Previous Photo in the Loupe", "Right Left"),
            Key("Back to the Grid", "Escape"),
            Key("Play or Pause a Video", "space"),
            Key("Seek a Video 5 Seconds Back or Forward", "comma period"),
            Key("Turn a Video’s Volume Up or Down", "Up Down"),
            Key("Mute or Unmute a Video", "v"),
            Key("Show Stacks or Every Photo", "s"),
            Key("Open or Close the Selected Stacks", "<Shift>s"),
            Key("Zoom In, Zoom Out", "plus minus"),
            Key(
                "Larger or Smaller Thumbnails",
                "<Primary>plus <Primary>minus",
            ),
            Key("Fit, 100 %", "<Primary>0 <Primary>1"),
        ],
    ),
    (
        "Map",
        &[
            Action("win.map"),
            Key("Map From the Grid or Loupe", "m"),
            Key("Select a Photo or Fan a Cluster Out", "space"),
            Key("Open a Photo in the Loupe", "Return"),
            Key("Pan the Map, Walk a Fan’s Markers", "Left Right Up Down"),
            Key("Fold a Fan, Back to the Grid", "Escape"),
        ],
    ),
    (
        "Compare and Survey",
        &[
            Key("Compare, Survey", "c n"),
            Key("Next or Previous Candidate", "Right Left"),
            Key("Make Select, Swap", "Up Down"),
            Key("Left or Right Side in Compare", "<Shift>Left <Shift>Right"),
            Key("Link Zoom in Compare", "l"),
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
            Key("Reject All but the Best", "b"),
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
            Key("Reset a Slider", "Delete"),
            Key("Pick a Curve Point", "Page_Up Page_Down"),
            Key(
                "Move the Curve Point, Remove It",
                "Left Right Up Down Delete",
            ),
            Action("win.copy-edits"),
            Action("win.paste-edits"),
            Action("win.save-as"),
        ],
    ),
    (
        "Slideshow",
        &[
            Action("win.slideshow"),
            Key("Pause", "space"),
            Key("Next or Previous Photo", "Right Left"),
            Key("End", "Escape"),
        ],
    ),
    (
        "Terminal",
        &[
            Action("win.terminal"),
            Action("win.close-tab"),
            Key("Copy, Paste", "<Primary><Shift>c <Primary><Shift>v"),
            Key(
                "Zoom In, Out, Back",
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
        "Tabs and Panes",
        &[
            Action("win.split-right"),
            Action("win.move-tab-left"),
            Action("win.move-tab-right"),
            Key("Next or Previous Pane", "F6 <Shift>F6"),
        ],
    ),
    ("Camera", &[Action("win.shoot"), Action("win.focus")]),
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

/// What a menu and the palette show beside `action`: its first chord, or its culling key, or nothing.
pub(crate) fn shown_key(action: &str) -> &'static str {
    let culling = CULLING_KEYS.iter().find(|(name, _)| *name == action);
    let chord = accels_of(action).first().copied();
    chord.or(culling.map(|(_, key)| *key)).unwrap_or("")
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
        .application_name("Violetear")
        .application_icon(crate::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("stroblme")
        .license_type(gtk::License::Gpl30)
        .website("https://github.com/stroblme/violetear")
        .comments("Photo manager and light editor.")
        .build();
    for (title, copyright, license, text) in LEGAL {
        about.add_legal_section(title, *copyright, *license, *text);
    }
    about.add_legal_section(
        "DejaVu Sans",
        None,
        gtk::License::Custom,
        Some(&glib::markup_escape_text(include_str!(
            "../../../crates/core/fonts/LICENSE"
        ))),
    );
    about.present(Some(window));
}

/// What About credits beside the app: the code ported into it and the data it carries, each with
/// its copyright, its licence and, where GTK knows no such licence, what to say in markup.
type Legal = (
    &'static str,
    Option<&'static str>,
    gtk::License,
    Option<&'static str>,
);
const LEGAL: &[Legal] = &[
    (
        "RCD Demosaicing",
        Some("© Luis Sanz Rodríguez, © 2010–2026 darktable developers"),
        gtk::License::Gpl30,
        None,
    ),
    (
        "rawler",
        Some("© Pedro Côrte-Real, Daniel Vogelbacher and the dnglab contributors"),
        gtk::License::Lgpl21Only,
        None,
    ),
    (
        "libgphoto2",
        Some(
            "© 2001–2005 Mariusz Woloszyn, © 2003–2026 Marcus Meissner, © 2005 Hubert Figuiere, © 2006–2008 Linus Walleij, © 2007 Tero Saarni, © 2009–2024 Axel Waggershauser",
        ),
        gtk::License::Lgpl21,
        None,
    ),
    (
        "alpha2go",
        Some("© 2026 The alpha2go Authors"),
        gtk::License::Apache20,
        None,
    ),
    (
        "LensFun",
        Some("© 2007–2024 Andrew Zabolotny and contributors, © 2026 David Veszelovszki"),
        gtk::License::Lgpl30,
        None,
    ),
    (
        "LensFun Lens Database",
        Some("© the LensFun contributors"),
        gtk::License::Custom,
        Some(
            "Unchanged from <a href=\"https://lensfun.github.io/\">LensFun</a>, under the <a href=\"https://creativecommons.org/licenses/by-sa/3.0/\">Creative Commons Attribution-ShareAlike 3.0 Unported</a> license.",
        ),
    ),
    (
        "SigLIP 2",
        Some("© Google"),
        gtk::License::Custom,
        Some(
            "The model content search downloads, changed from <a href=\"https://huggingface.co/google/siglip2-base-patch32-256\">SigLIP 2</a> to take less room, under the <a href=\"https://www.apache.org/licenses/LICENSE-2.0\">Apache License 2.0</a>.",
        ),
    ),
    (
        "heifer",
        Some("© 2026 heifer contributors"),
        gtk::License::MitX11,
        None,
    ),
    (
        "jxl",
        Some("© the JPEG XL Project Authors"),
        gtk::License::Bsd3,
        None,
    ),
    ("RTen", Some("© Robert Knight"), gtk::License::MitX11, None),
    (
        "tokenizers",
        Some("© Hugging Face"),
        gtk::License::Apache20,
        None,
    ),
    (
        "jpeg-encoder",
        None,
        gtk::License::Custom,
        Some("This software is based in part on the work of the Independent JPEG Group."),
    ),
    // Natural Earth's own credit line, which its public domain data does not ask for.
    (
        "Map",
        None,
        gtk::License::Custom,
        Some(
            "Made with <a href=\"https://www.naturalearthdata.com/\">Natural Earth</a>, whose map data is in the public domain.",
        ),
    ),
];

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

    /// The key shown beside a culling command is the one the views hear for it, and no accelerator.
    #[test]
    fn a_culling_command_shows_the_key_the_views_hear() {
        let commands = (ACTIONS.iter().map(|(action, _, _)| *action))
            .filter(|action| ["win.rate", "win.flag", "win.label"].contains(&base(action)));
        for action in commands {
            let key = gtk::gdk::Key::from_name(shown_key(action)).expect(action);
            let heard = cull::Edit::of(key, gtk::gdk::ModifierType::empty());
            let detailed = action.strip_prefix("win.").unwrap_or(action);
            let (name, target) = gio::Action::parse_detailed_name(detailed).expect(action);
            assert_eq!(heard, target.and_then(|t| culling(&name, &t)), "{action}");
            assert!(heard.is_some() && accels_of(action).is_empty(), "{action}");
        }
    }

    /// What decides the commands in the grid with `current` selected, of a library here with
    /// `local`.
    fn facts(local: bool, current: Vec<Item>) -> Facts {
        Facts {
            library: true,
            loose: false,
            local,
            front: Front::Grid,
            selected: current.len(),
            shown: current.len(),
            current,
            history: (false, false),
            copied: false,
            editing: false,
            zoom: Zoom::None,
            shooting: false,
            stoppable: false,
        }
    }

    /// Show in Files is offered on a photo of a library here, never on one elsewhere.
    #[test]
    fn show_in_files_is_offered_here_only() {
        let photo = || {
            Item::new(violetear_core::Photo {
                rel: "2025/a.jpg".to_string(),
                kind: violetear_core::Kind::Image,
                size: 0,
                mtime_ns: 0,
                exif: Default::default(),
                meta: Default::default(),
            })
        };
        assert!(facts(true, vec![photo()]).applies("win.show-in-files"));
        assert!(!facts(false, vec![photo()]).applies("win.show-in-files"));
        assert!(!facts(true, Vec::new()).applies("win.show-in-files"));
    }

    /// Rename… and Move to Trash… are offered in a window with no library, where Geotag From GPX…,
    /// which takes a whole folder's photos, is not.
    #[test]
    fn a_file_with_no_library_is_renamed_and_trashed() {
        let photo = Item::new(violetear_core::Photo {
            rel: "a.jpg".to_string(),
            kind: violetear_core::Kind::Image,
            size: 0,
            mtime_ns: 0,
            exif: Default::default(),
            meta: Default::default(),
        });
        let facts = Facts {
            library: false,
            loose: true,
            front: Front::Loupe,
            ..facts(true, vec![photo])
        };
        assert!(facts.applies("win.rename") && facts.applies("win.trash"));
        assert!(!facts.applies("win.geotag"));
    }

    /// Move to Trash… is offered on photos of a library here and elsewhere, where Copy Path, which
    /// names a file here, is not.
    #[test]
    fn move_to_trash_is_offered_here_and_elsewhere() {
        let photo = Item::new(violetear_core::Photo {
            rel: "2025/a.jpg".to_string(),
            kind: violetear_core::Kind::Image,
            size: 0,
            mtime_ns: 0,
            exif: Default::default(),
            meta: Default::default(),
        });
        assert!(facts(true, vec![photo.clone()]).applies("win.trash"));
        assert!(facts(false, vec![photo.clone()]).applies("win.trash"));
        assert!(!facts(false, vec![photo]).applies("win.copy-path"));
        assert!(!facts(true, Vec::new()).applies("win.trash"));
    }

    /// The Camera tab is a library's here, not one's elsewhere or a window's with no library.
    #[test]
    fn camera_is_offered_in_a_library_here_only() {
        assert!(facts(true, Vec::new()).applies("win.camera"));
        assert!(!facts(false, Vec::new()).applies("win.camera"));
        let none = Facts {
            library: false,
            ..facts(true, Vec::new())
        };
        assert!(!none.applies("win.camera"));
    }

    /// A focused terminal keeps its own chords and Control+Shift ones, and the shell gets the rest.
    #[test]
    fn a_terminal_keeps_only_its_own_chords() {
        assert!(kept_in_terminal("win.terminal", "<Primary>j"));
        assert!(kept_in_terminal("win.close-tab", "<Primary>w"));
        assert!(kept_in_terminal("win.move-tab-left", "<Shift><Alt>Left"));
        assert!(kept_in_terminal("win.copy-edits", "<Primary><Shift>c"));
        assert!(kept_in_terminal("win.commands", "<Primary><Shift>p"));
        for (action, accel) in [
            ("win.undo", "<Primary>z"),
            ("win.commands", "<Primary>p"),
            ("app.quit", "<Primary>q"),
            ("win.rename", "F2"),
            ("win.split-right", "<Primary>backslash"),
        ] {
            assert!(!kept_in_terminal(action, accel), "{action}");
        }
    }
}

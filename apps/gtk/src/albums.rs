//! Smart albums in the Library pane: the searches saved in the config's `[[smart_album]]` tables,
//! each run over the whole library when picked, its query then in the grid's search entry.
//!
//! An album is saved from the grid's search, renamed and deleted through each row's menu, and
//! every change goes through the shell into `config.toml`, so a hand edit of the file shows here
//! too (`Window::apply_config`).

use crate::window::Window;
use adw::prelude::*;
use colibri_core::config::SmartAlbum;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub struct Albums {
    /// The albums' heading over their list.
    pub root: gtk::Box,
    list: gtk::ListBox,
    /// The albums as the rows show them, in the config's order.
    shown: RefCell<Vec<SmartAlbum>>,
    /// Set while a row is picked to match the search, which must not run it again.
    quiet: Cell<bool>,
    window: RefCell<Weak<Window>>,
}

impl Albums {
    pub fn new() -> Rc<Albums> {
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        list.set_placeholder(Some(
            &gtk::Label::builder()
                .label("Saved searches are listed here")
                .wrap(true)
                .margin_top(6)
                .margin_bottom(6)
                .css_classes(["dimmed", "caption"])
                .build(),
        ));
        let add = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(crate::actions::label_of("win.save-search"))
            .action_name("win.save-search")
            .css_classes(["flat"])
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&heading("Smart Albums", Some(&add)));
        root.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(240)
                .build(),
        );
        let albums = Rc::new(Albums {
            root,
            list,
            shown: RefCell::default(),
            quiet: Cell::new(false),
            window: RefCell::default(),
        });
        // Picking an album runs it, and Enter hands the keyboard to its photos.
        let weak = Rc::downgrade(&albums);
        albums.list.connect_row_selected(move |_, row| {
            if let (Some(albums), Some(row)) = (weak.upgrade(), row) {
                albums.run(row.index(), false);
            }
        });
        let weak = Rc::downgrade(&albums);
        albums.list.connect_row_activated(move |_, row| {
            if let Some(albums) = weak.upgrade() {
                albums.run(row.index(), true);
            }
        });
        albums
    }

    pub fn attach(self: &Rc<Self>, window: &Rc<Window>) {
        self.window.replace(Rc::downgrade(window));
        self.fill(&window.shell.config.borrow().smart_albums);
    }

    /// Show `albums`, rebuilding the rows only where they changed.
    pub fn fill(self: &Rc<Self>, albums: &[SmartAlbum]) {
        if *self.shown.borrow() == albums {
            return;
        }
        self.shown.replace(albums.to_vec());
        self.list.remove_all();
        for album in albums {
            self.list.append(&self.row(&album.name));
        }
        if let Some(text) = self
            .window()
            .and_then(|w| w.grid())
            .map(|g| g.search.text())
        {
            self.sync(&text);
        }
    }

    /// A row for the album `name`: its name and a menu to rename or delete it, which Delete and a
    /// right click reach too.
    fn row(self: &Rc<Self>, name: &str) -> gtk::ListBoxRow {
        let label = gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let menu = gio::Menu::new();
        menu.append(Some("_Rename…"), Some("album.rename"));
        menu.append(Some("_Delete"), Some("album.delete"));
        let button = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Album Menu")
            .menu_model(&menu)
            .css_classes(["flat"])
            .build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&gtk::Image::from_icon_name("folder-saved-search-symbolic"));
        content.append(&label);
        content.append(&button);
        let row = gtk::ListBoxRow::builder().child(&content).build();
        let actions = gio::SimpleActionGroup::new();
        for (action, delete) in [("rename", false), ("delete", true)] {
            let action = gio::SimpleAction::new(action, None);
            let (weak, name) = (self.window.borrow().clone(), name.to_string());
            action.connect_activate(move |_, _| {
                if let Some(window) = weak.upgrade() {
                    match delete {
                        true => delete_album(&window, &name),
                        false => rename(&window, &name),
                    }
                }
            });
            actions.add_action(&action);
        }
        row.insert_action_group("album", Some(&actions));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            row,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| match key {
                gdk::Key::Delete | gdk::Key::KP_Delete => {
                    let _ = row.activate_action("album.delete", None);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        ));
        row.add_controller(keys);
        crate::menu::on_right_click(
            &row,
            glib::clone!(
                #[weak]
                button,
                move |_, _| button.popup()
            ),
        );
        row
    }

    /// Search the whole library with the album at `at`, handing the keyboard to its photos with
    /// `focus`.
    fn run(&self, at: i32, focus: bool) {
        let query = (self.shown.borrow().get(at as usize)).map(|a| a.query.clone());
        let (Some(window), Some(query)) = (self.window(), query) else {
            return;
        };
        if !self.quiet.get() {
            window.search_library(&query);
        }
        if focus {
            window.grid_with(None);
        }
    }

    /// Whether an album is picked, its query being the search.
    pub fn picked(&self) -> bool {
        self.list.selected_row().is_some()
    }

    /// Pick the album whose query the search `text` is, or none.
    pub fn sync(&self, text: &str) {
        let at = (self.shown.borrow().iter()).position(|a| a.query.trim() == text.trim());
        let row = at.and_then(|at| self.list.row_at_index(at as i32));
        if self.list.selected_row() == row {
            return;
        }
        self.quiet.set(true);
        match row {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.list.unselect_all(),
        }
        self.quiet.set(false);
    }

    fn window(&self) -> Option<Rc<Window>> {
        self.window.borrow().upgrade()
    }
}

/// A pane section's heading, with `button` at its end.
pub fn heading(title: &str, button: Option<&gtk::Button>) -> gtk::Box {
    let label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["heading", "dimmed"])
        .build();
    let row = gtk::Box::builder()
        .spacing(6)
        .margin_start(12)
        .margin_end(6)
        .margin_top(6)
        .height_request(34)
        .build();
    row.append(&label);
    if let Some(button) = button {
        row.append(button);
    }
    row
}

/// Ask for a name and save the grid's search as a smart album under it, in place of an album of
/// that name.
pub fn save(window: &Rc<Window>) {
    let Some(grid) = window.grid() else {
        return;
    };
    let query = grid.search.text().trim().to_string();
    if query.is_empty() {
        window.find();
        return window.toast("Type a search to save it as a smart album");
    }
    let taken = (window.shell.config.borrow().smart_albums.iter())
        .map(|a| a.name.clone())
        .collect();
    let (weak, body) = (Rc::downgrade(window), query.clone());
    let dialog = ask_name(
        "Save Search as Smart Album",
        &body,
        "",
        "_Save",
        taken,
        |name| !name.is_empty(),
        move |name| {
            if let Some(window) = weak.upgrade() {
                window
                    .shell
                    .update(|c| saved(&mut c.smart_albums, &name, &query));
                window.toast(&format!("Saved the smart album {name}"));
            }
        },
    );
    dialog.present(Some(&window.window));
}

/// Ask for a new name for the album `name`, refusing one another album holds.
fn rename(window: &Rc<Window>, name: &str) {
    let albums = window.shell.config.borrow().smart_albums.clone();
    let Some(album) = albums.iter().find(|a| a.name == name).cloned() else {
        return;
    };
    let taken: Vec<String> = (albums.iter().map(|a| a.name.clone()))
        .filter(|n| n != name)
        .collect();
    let (weak, from) = (Rc::downgrade(window), name.to_string());
    let dialog = ask_name(
        "Rename Smart Album",
        &album.query,
        name,
        "_Rename",
        Vec::new(),
        move |to| !to.is_empty() && !taken.iter().any(|t| t == to),
        move |to| {
            if let Some(window) = weak.upgrade() {
                window
                    .shell
                    .update(|c| renamed(&mut c.smart_albums, &from, &to));
            }
        },
    );
    // Nothing typed yet, or the name as it is.
    dialog.set_response_enabled("save", false);
    dialog.present(Some(&window.window));
}

/// Delete the album `name`, with Undo in the toast that says so.
fn delete_album(window: &Rc<Window>, name: &str) {
    let albums = window.shell.config.borrow().smart_albums.clone();
    let Some(at) = albums.iter().position(|a| a.name == name) else {
        return;
    };
    let album = albums[at].clone();
    window.shell.update(|c| drop(c.smart_albums.remove(at)));
    let weak = Rc::downgrade(window);
    let toast = crate::toasts::Toast::new(&format!("Deleted the smart album {name}")).button(
        "_Undo",
        move || {
            if let Some(window) = weak.upgrade() {
                let album = album.clone();
                window.shell.update(move |c| {
                    let at = at.min(c.smart_albums.len());
                    c.smart_albums.insert(at, album);
                });
            }
        },
    );
    window.toasts.add(toast);
}

/// An `AdwAlertDialog` titled `heading` over `body` that asks for a name, `text` to start with,
/// and hands it to `done`. Its `label` response, `save`, is enabled while `ok` holds for the name
/// typed, trimmed, as the smart albums, the presets and the export presets ask for one. Where the
/// name saves over one of `taken`, as a preset's does, the response reads Overwrite, and the names
/// taken that hold what is typed are offered under it, to pick by Down and Enter or by a click.
pub fn ask_name(
    heading: &str,
    body: &str,
    text: &str,
    label: &str,
    taken: Vec<String>,
    ok: impl Fn(&str) -> bool + 'static,
    done: impl Fn(String) + 'static,
) -> adw::AlertDialog {
    let entry = gtk::Entry::builder()
        .placeholder_text("Name")
        .text(text)
        .activates_default(true)
        .build();
    let offered = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .visible(false)
        .css_classes(["boxed-list"])
        .build();
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    column.append(&entry);
    column.append(&offered);
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .extra_child(&column)
        .close_response("cancel")
        .default_response("save")
        .build();
    dialog.add_responses(&[("cancel", "_Cancel"), ("save", label)]);
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    let label = label.to_string();
    let typed = glib::clone!(
        #[weak]
        dialog,
        #[weak]
        offered,
        move |text: &str| {
            dialog.set_response_enabled("save", ok(text));
            let over = taken.iter().any(|name| name == text);
            dialog.set_response_label("save", if over { "_Overwrite" } else { &label });
            offered.remove_all();
            for name in offers(&taken, text) {
                let name = gtk::Label::builder()
                    .label(name)
                    .xalign(0.0)
                    .margin_top(9)
                    .margin_bottom(9)
                    .margin_start(12)
                    .margin_end(12)
                    .build();
                offered.append(&name);
            }
            offered.set_visible(offered.row_at_index(0).is_some());
        }
    );
    typed(text.trim());
    entry.connect_changed(move |entry| typed(entry.text().trim()));
    offered.connect_row_activated(glib::clone!(
        #[weak]
        entry,
        move |_, row| {
            if let Some(name) = row.child().and_downcast::<gtk::Label>() {
                entry.set_text(&name.label());
                entry.grab_focus_without_selecting();
                entry.set_position(-1);
            }
        }
    ));
    // Down from the name goes into the names offered, and Up from the first of them back.
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        offered,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| match offered.row_at_index(0) {
            Some(row) if key == gdk::Key::Down && offered.is_visible() => {
                row.grab_focus();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    ));
    entry.add_controller(keys);
    offered.connect_keynav_failed(glib::clone!(
        #[weak]
        entry,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, direction| match direction {
            gtk::DirectionType::Up => {
                entry.grab_focus_without_selecting();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    ));
    dialog.connect_response(None, move |_, response| {
        let name = entry.text().trim().to_string();
        if response == "save" && !name.is_empty() {
            done(name);
        }
    });
    dialog
}

/// The names of `taken` offered as `typed` is typed: up to five that hold it whatever their case,
/// but the one typed whole.
fn offers<'a>(taken: &'a [String], typed: &str) -> impl Iterator<Item = &'a String> {
    let wanted = typed.to_lowercase();
    (taken.iter())
        .filter(move |name| {
            !wanted.is_empty() && name.as_str() != typed && name.to_lowercase().contains(&wanted)
        })
        .take(5)
}

/// `albums` with `query` saved as `name`, in place of the album of that name or after the rest.
fn saved(albums: &mut Vec<SmartAlbum>, name: &str, query: &str) {
    match albums.iter_mut().find(|a| a.name == name) {
        Some(album) => album.query = query.to_string(),
        None => albums.push(SmartAlbum {
            name: name.to_string(),
            query: query.to_string(),
        }),
    }
}

/// `albums` with the album `from` named `to`, unless another holds that name.
fn renamed(albums: &mut [SmartAlbum], from: &str, to: &str) {
    if albums.iter().any(|a| a.name == to) {
        return;
    }
    if let Some(album) = albums.iter_mut().find(|a| a.name == from) {
        album.name = to.to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_taken_that_hold_what_is_typed_are_offered() {
        let taken = ["Web 800", "web large", "Print"].map(String::from);
        let offered = |typed| offers(&taken, typed).cloned().collect::<Vec<_>>();
        assert_eq!(offered("WEB"), ["Web 800", "web large"]);
        assert!(offered("Web 800").is_empty(), "the one typed whole");
        assert!(offered("").is_empty(), "nothing typed");
    }

    #[test]
    fn saving_a_name_again_replaces_its_query_and_a_rename_keeps_names_apart() {
        let mut albums = Vec::new();
        saved(&mut albums, "Picks", "flag:pick");
        saved(&mut albums, "Best", "rating:5");
        saved(&mut albums, "Picks", "flag:pick rating:>=3");
        assert_eq!(albums.len(), 2);
        assert_eq!(albums[0].query, "flag:pick rating:>=3");
        renamed(&mut albums, "Best", "Picks");
        assert_eq!(albums[1].name, "Best", "a name another album holds");
        renamed(&mut albums, "Best", "Five Stars");
        assert_eq!(albums[1].name, "Five Stars");
    }
}

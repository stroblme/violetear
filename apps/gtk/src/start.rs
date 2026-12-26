//! The empty state, after accent's start screen: what the main column shows while no library is
//! open, with Open Folder…, Open Remote Library… and Add Nextcloud Account… over the libraries
//! opened before, folders here and libraries elsewhere by their addresses.

use crate::actions::label_of;
use crate::window::Window;
use adw::prelude::*;
use std::path::{Path, PathBuf};
use std::rc::Weak;

/// Keeps the recent list a readable column instead of the window's full width, about as wide as
/// the two buttons side by side over it.
const COLUMN_WIDTH: i32 = 480;

/// The status page, and the list of recent folders in it, which [`fill`] fills.
pub fn page() -> (adw::StatusPage, gtk::ListBox) {
    // The action, so the button, `Ctrl+O` and the primary menu open the one dialog.
    let open = gtk::Button::builder()
        .label(label_of("win.open-folder"))
        .action_name("win.open-folder")
        .halign(gtk::Align::Center)
        .build();
    // Added, as the builder's `css-classes` would replace the button's own.
    open.add_css_class("pill");
    open.add_css_class("suggested-action");
    let file = gtk::Button::builder()
        .label(label_of("win.open-file"))
        .action_name("win.open-file")
        .build();
    file.add_css_class("pill");
    let here = gtk::Box::builder()
        .spacing(12)
        .halign(gtk::Align::Center)
        .homogeneous(true)
        .build();
    here.append(&open);
    here.append(&file);
    // As wide as each other side by side, and one over the other where the window is too narrow.
    let elsewhere = adw::WrapBox::builder()
        .child_spacing(12)
        .line_spacing(12)
        .align(0.5)
        .build();
    let width = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
    for action in ["win.open-remote", "win.nextcloud"] {
        let button = gtk::Button::builder()
            .label(label_of(action))
            .action_name(action)
            .build();
        button.add_css_class("pill");
        width.add_widget(&button);
        elsewhere.append(&button);
    }
    let buttons = gtk::Box::new(gtk::Orientation::Vertical, 12);
    buttons.append(&here);
    buttons.append(&elsewhere);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let recent = gtk::Box::new(gtk::Orientation::Vertical, 12);
    recent.append(
        &gtk::Label::builder()
            .label("Recent Libraries")
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    recent.append(&list);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 36);
    column.append(&buttons);
    column.append(
        &adw::Clamp::builder()
            .maximum_size(COLUMN_WIDTH)
            .child(&recent)
            .build(),
    );
    let page = adw::StatusPage::builder()
        .icon_name("folder-pictures-symbolic")
        .title("No Library Open")
        .child(&column)
        .build();
    (page, list)
}

/// List `recent` in `list`, newest first, each row opening its library as picked in `window`
/// (`Shell::open_recent`). A folder that is gone shows dimmed until it is removed, and the
/// heading goes with the last row.
pub fn fill(list: &gtk::ListBox, recent: &[PathBuf], window: &Weak<Window>) {
    list.remove_all();
    for path in recent {
        list.append(&row(path, window));
    }
    if let Some(section) = list.ancestor(adw::Clamp::static_type()) {
        section.set_visible(!recent.is_empty());
    }
}

fn row(path: &Path, window: &Weak<Window>) -> adw::ActionRow {
    let address = path.display().to_string();
    // A library elsewhere is never looked for, as that would reach the network to draw a list.
    let elsewhere = crate::shell::elsewhere(&address);
    let found = elsewhere || path.is_dir();
    let row = named_row(
        &crate::source::name_of(&address),
        &crate::source::place_of(&address),
    );
    row.set_activatable(found);
    // Each beside an icon of where it is, so the names line up.
    row.add_prefix(&gtk::Image::from_icon_name(crate::source::icon_of(
        &address,
    )));
    if found {
        let window = window.clone();
        row.connect_activated(move |_| {
            if let Some(window) = window.upgrade() {
                window.shell.open_recent(&window, &address, false);
            }
        });
    } else {
        row.add_css_class("dimmed");
        row.set_tooltip_text(Some("Folder not found"));
    }
    // A cross rather than accent's trash: beside a folder of photos, a bin reads as deleting it.
    let forget = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text("Remove from Recents")
        .valign(gtk::Align::Center)
        .build();
    forget.add_css_class("flat");
    forget.add_css_class("circular");
    let (path, window) = (path.to_path_buf(), window.clone());
    forget.connect_clicked(move |_| {
        if let Some(window) = window.upgrade() {
            window.forget(&path);
        }
    });
    row.add_suffix(&forget);
    row
}

/// A row showing a name or a path as it is, where Pango would read the "&" of "R&D" as markup.
/// A builder announces its texts in an order of its own and a row then still warns, so they are set
/// once it stands.
pub fn named_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().use_markup(false).build();
    row.set_title(title);
    row.set_subtitle(subtitle);
    row
}

/// The path as GNOME writes it: under the home folder, `/home/me/Pictures` becomes `~/Pictures`.
pub fn abbreviate(path: &Path) -> String {
    match path.strip_prefix(gtk::glib::home_dir()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_under_home_is_written_from_the_tilde() {
        let home = gtk::glib::home_dir();
        assert_eq!(abbreviate(&home.join("Pictures/2026")), "~/Pictures/2026");
        assert_eq!(abbreviate(&home), "~");
        assert_eq!(abbreviate(Path::new("/srv/photos")), "/srv/photos");
    }
}

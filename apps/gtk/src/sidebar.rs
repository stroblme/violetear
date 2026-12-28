//! The sidebar's panes, Folders, Library, Info and Edit, and the switcher over them.
//!
//! The Library pane holds the smart albums over the timeline, apart from the folder tree, since a
//! tree that grows with the library would push them out of sight, and both search the whole
//! library where a folder picks a place.

use crate::albums::{self, Albums};
use crate::timeline::Timeline;
use adw::prelude::*;

/// The pane switcher, for the sidebar header's title, and the panes it switches: `folders`, the
/// Library pane of `albums` and `timeline`, `info` and `edit`, each a status page until it has
/// something to show.
pub fn build(
    folders: &impl IsA<gtk::Widget>,
    (albums, timeline): (&Albums, &Timeline),
    info: &impl IsA<gtk::Widget>,
    edit: &impl IsA<gtk::Widget>,
) -> (adw::InlineViewSwitcher, adw::ViewStack) {
    let stack = adw::ViewStack::builder()
        .vexpand(true)
        .enable_transitions(true)
        .build();
    stack.add_titled_with_icon(folders, Some("folders"), "Folders", "folder-symbolic");
    let library = gtk::Box::new(gtk::Orientation::Vertical, 0);
    library.append(&albums.root);
    library.append(&albums::heading("Timeline", None));
    library.append(&timeline.root);
    stack.add_titled_with_icon(
        &library,
        Some("library"),
        "Library",
        "x-office-calendar-symbolic",
    );
    stack.add_titled_with_icon(info, Some("info"), "Info", "dialog-information-symbolic");
    stack.add_titled_with_icon(edit, Some("edit"), "Edit", "document-edit-symbolic");
    // Icons, because labels stop fitting a 200 px sidebar as panes are added. The switcher gives
    // every toggle its page title as a tooltip, so icon-only stays discoverable. Centred, as a
    // toggle stretched to the header's height comes out taller than it is wide.
    let switcher = adw::InlineViewSwitcher::builder()
        .stack(&stack)
        .display_mode(adw::InlineViewSwitcherDisplayMode::Icons)
        .margin_start(6)
        .margin_end(6)
        .valign(gtk::Align::Center)
        .build();
    switcher.add_css_class("flat");
    (switcher, stack)
}

/// Let a scroll over `control`, a slider or a spin button, reach the pane or the page it lies in
/// in place of changing its value, with a wheel and a touchpad alike, by taking off its own scroll
/// controller, as GTK offers no switch (user decisions 2026-12-17 and 2026-12-22).
pub fn pass_scroll(control: &impl IsA<gtk::Widget>) {
    let controllers = control.observe_controllers();
    let scrolls: Vec<gtk::EventController> = (0..controllers.n_items())
        .filter_map(|i| {
            controllers
                .item(i)
                .and_downcast::<gtk::EventControllerScroll>()
        })
        .map(Cast::upcast)
        .collect();
    for scroll in scrolls {
        control.remove_controller(&scroll);
    }
}

/// A row of buttons side by side that wraps onto another line where the sidebar is too narrow
/// for them, each line filled, so a narrow sidebar never cuts a button's text. Their padding is
/// `.violetear-compact`'s (`window.rs`), so they wrap only where they must.
pub fn wrapping_row() -> adw::WrapBox {
    adw::WrapBox::builder()
        .css_classes(["violetear-compact"])
        .child_spacing(6)
        .line_spacing(6)
        .wrap_policy(adw::WrapPolicy::Minimum)
        .justify(adw::JustifyMode::Fill)
        .justify_last_line(true)
        .build()
}

//! The sidebar's panes, Folders, Info and Edit, and the switcher over them.

use adw::prelude::*;

/// The pane switcher, for the sidebar header's title, and the panes it switches: `folders`,
/// `info` and `edit`, each a status page until it has something to show.
pub fn build(
    folders: &impl IsA<gtk::Widget>,
    info: &impl IsA<gtk::Widget>,
    edit: &impl IsA<gtk::Widget>,
) -> (adw::InlineViewSwitcher, adw::ViewStack) {
    let stack = adw::ViewStack::builder()
        .vexpand(true)
        .enable_transitions(true)
        .build();
    stack.add_titled_with_icon(folders, Some("folders"), "Folders", "folder-symbolic");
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

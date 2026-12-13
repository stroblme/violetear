//! The sidebar's panes and the switcher over them.
//!
//! Folders and Info hold a status page each, saying what will be there, until the library and the
//! metadata editor fill them.

use adw::prelude::*;

/// Each pane's name, title, icon and what its status page says.
const PANES: [(&str, &str, &str, &str); 2] = [
    (
        "folders",
        "Folders",
        "folder-symbolic",
        "The library's folders will be listed here",
    ),
    (
        "info",
        "Info",
        "dialog-information-symbolic",
        "The selected photo's details and metadata will show here",
    ),
];

/// The pane switcher, for the sidebar header's title, and the panes it switches.
pub fn build() -> (adw::InlineViewSwitcher, adw::ViewStack) {
    let stack = adw::ViewStack::builder()
        .vexpand(true)
        .enable_transitions(true)
        .build();
    for (name, title, icon, says) in PANES {
        let page = adw::StatusPage::builder()
            .icon_name(icon)
            .title(title)
            .description(says)
            .build();
        // The full size dwarfs a 200–420 px column.
        page.add_css_class("compact");
        stack.add_titled_with_icon(&page, Some(name), title, icon);
    }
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

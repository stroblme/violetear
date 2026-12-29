//! A photo's menu, after accent's file menus: what a right click on a photo, or the Menu key or
//! Shift+F10 on it, offers for that photo, or for the whole selection where the photo is part of
//! it. Its items are the action table's commands on [`Window::current`], each hidden while it
//! does not apply (`Window::sync_front`), and the popover every menu of violetear's opens in.

use crate::actions::{label_of, shown_key};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// The photo menu's sections: what opens or shows the photos, culling, what renames or places
/// them, where they are, what is made of them, and what takes them away.
const SECTIONS: [&[&str]; 5] = [
    &[
        "win.open-photo",
        "win.compare",
        "win.survey",
        "win.edit-photo",
        "win.slideshow",
    ],
    &["win.rename", "win.geotag"],
    &[
        "win.show-on-map",
        "win.show-in-files",
        "win.copy-path",
        "win.open-in-terminal",
    ],
    &["win.save-as", "win.batch", "win.print"],
    &["win.trash"],
];

/// The culling submenus, after the first section, each the keys' own choices.
const CULLING: [(&str, &[&str]); 3] = [
    (
        "Rating",
        &[
            "win.rate(0)",
            "win.rate(1)",
            "win.rate(2)",
            "win.rate(3)",
            "win.rate(4)",
            "win.rate(5)",
        ],
    ),
    (
        "Flag",
        &["win.flag('pick')", "win.flag('reject')", "win.flag('none')"],
    ),
    (
        "Label",
        &[
            "win.label('red')",
            "win.label('yellow')",
            "win.label('green')",
            "win.label('blue')",
        ],
    ),
];

/// An item for `action` with the table's label and key, hidden while the action is disabled.
fn item(action: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label_of(action)), Some(action));
    let key = shown_key(action);
    item.set_attribute_value("accel", (!key.is_empty()).then_some(&key.to_variant()));
    item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    item
}

/// The menu of the current photos.
pub fn photo_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    for (at, actions) in SECTIONS.iter().enumerate() {
        let section = gio::Menu::new();
        for action in *actions {
            section.append_item(&item(action));
        }
        menu.append_section(None, &section);
        if at == 0 {
            let culling = gio::Menu::new();
            for (title, actions) in CULLING {
                let submenu = gio::Menu::new();
                for action in actions {
                    submenu.append_item(&item(action));
                }
                culling.append_submenu(Some(title), &submenu);
            }
            menu.append_section(None, &culling);
        }
    }
    menu
}

/// Show `menu` on `host` pointing at `at`, in `host`'s coordinates, or at the whole of `host`,
/// and answer its popover. `host` is a plain widget, since GTK lays a popover out again only as
/// its parent is allocated, which a list view's or a stack's own allocation never does.
///
/// The keyboard goes back to the widget that had it as the menu closes, before the item's action
/// runs, and the popover is let go of from an idle, as `closed` comes inside the item's own click
/// and its action would be lost with its parent.
pub fn popup(
    host: &impl IsA<gtk::Widget>,
    menu: &gio::Menu,
    at: Option<(f64, f64)>,
) -> gtk::PopoverMenu {
    let popover = gtk::PopoverMenu::from_model(Some(menu));
    popover.set_parent(host);
    popover.set_has_arrow(false);
    let at = at.map(|(x, y)| gdk::Rectangle::new(x as i32, y as i32, 1, 1));
    popover.set_pointing_to(at.as_ref());
    let had = host.root().and_then(|r| r.focus()).map(|w| w.downgrade());
    popover.connect_closed(move |popover| {
        if let Some(had) = had.as_ref().and_then(|w| w.upgrade()) {
            had.grab_focus();
        }
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
    popover
}

/// Call `pressed` with `widget` and the point in it on a right click, which it takes, so it never
/// reaches what lies under `widget`.
pub fn on_right_click(
    widget: &impl IsA<gtk::Widget>,
    pressed: impl Fn(&gtk::Widget, (f64, f64)) + 'static,
) {
    let press = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    press.connect_pressed(move |gesture, _, x, y| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if let Some(widget) = gesture.widget() {
            pressed(&widget, (x, y));
        }
    });
    widget.add_controller(press);
}

/// Where a menu opens: the plain widget it hangs off and the point in it, or the whole of it with
/// `None`, as [`popup`] takes them.
pub type Anchor = (gtk::Widget, Option<(f64, f64)>);

/// Whether `key` with `state` asks for the menu of what has the keyboard: Menu, or Shift+F10.
pub fn asked(key: gdk::Key, state: gdk::ModifierType) -> bool {
    key == gdk::Key::Menu || (key == gdk::Key::F10 && state.contains(gdk::ModifierType::SHIFT_MASK))
}

/// Where the widget with the keyboard sits in `host`, if it is one of `within`, which a menu the
/// keyboard asks for points at.
pub fn focus_in(host: &gtk::Widget, within: &gtk::Widget) -> Option<(f64, f64)> {
    let focus = host.root()?.focus()?;
    if focus != *within && !focus.is_ancestor(within) {
        return None;
    }
    let bounds = focus.compute_bounds(host)?;
    Some((
        f64::from(bounds.x() + bounds.width() / 2.0),
        f64::from(bounds.y() + bounds.height() / 2.0),
    ))
}

/// Where the menu the keyboard asks for opens in `host`: at the widget with the keyboard, while
/// that is `within` or in it.
pub fn anchor_in(host: &impl IsA<gtk::Widget>, within: &impl IsA<gtk::Widget>) -> Option<Anchor> {
    let at = focus_in(host.upcast_ref(), within.upcast_ref())?;
    Some((host.clone().upcast(), Some(at)))
}

/// Where `(x, y)` in `widget` lies in `host`.
pub fn translate(widget: &gtk::Widget, host: &gtk::Widget, (x, y): (f64, f64)) -> (f64, f64) {
    let point = gtk::graphene::Point::new(x as f32, y as f32);
    widget
        .compute_point(host, &point)
        .map_or((x, y), |p| (f64::from(p.x()), f64::from(p.y())))
}

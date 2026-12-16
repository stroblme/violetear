//! A cluster's marker: its top photo's thumbnail in a rounded frame with how many photos it
//! holds, selecting them in the grid on a click or Space and opening the loupe on its top photo on
//! a double-click or Enter.

use super::cluster::Cluster;
use crate::item::Item;
use crate::window::Window;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

/// A marker's edge in pixels.
pub const PIN: i32 = 48;

/// A cluster's marker and what it shows.
pub struct Pin {
    pub marker: shumate::Marker,
    pub frame: gtk::Overlay,
    pub picture: gtk::Picture,
    pub members: Vec<String>,
    pub top: String,
}

impl Pin {
    /// A marker for `cluster`, showing `top`'s `texture` and how many `members` it holds.
    pub fn new(
        cluster: &Cluster,
        members: Vec<String>,
        top: String,
        texture: Option<gdk::Texture>,
        window: &Weak<Window>,
    ) -> Pin {
        // The overlay takes the size of its child alone, so the picture fills the square
        // whatever the thumbnail's shape.
        let square = gtk::Box::builder()
            .width_request(PIN)
            .height_request(PIN)
            .build();
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .build();
        let frame = gtk::Overlay::builder()
            .child(&square)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["colibri-pin"])
            .build();
        frame.add_overlay(&picture);
        let n = members.len();
        if n > 1 {
            let count = gtk::Label::builder()
                .label(n.to_string())
                .halign(gtk::Align::End)
                .valign(gtk::Align::Start)
                .css_classes(["colibri-pin-count"])
                .build();
            frame.add_overlay(&count);
        }
        let tooltip = match n {
            1 => top.rsplit('/').next().unwrap_or(&top).to_string(),
            n => format!("{n} photos"),
        };
        let marker = shumate::Marker::builder()
            .child(&frame)
            .latitude(cluster.lat)
            .longitude(cluster.lon)
            .focusable(true)
            .tooltip_text(tooltip)
            .build();
        picture.set_paintable(texture.as_ref());
        connect(&marker, &members, &top, window);
        Pin {
            marker,
            frame,
            picture,
            members,
            top,
        }
    }
}

/// A click or Space selects the marker's photos in the grid, a double-click or Enter opens the
/// loupe on its top photo, and a right click, Menu or Shift+F10 selects them and opens their menu.
fn connect(marker: &shumate::Marker, members: &[String], top: &str, window: &Weak<Window>) {
    let (weak, rels) = (window.clone(), members.to_vec());
    crate::menu::on_right_click(marker, move |marker, at| {
        if let Some(window) = weak.upgrade() {
            select(&window, &rels, None);
            crate::menu::popup(marker, &crate::menu::photo_menu(), Some(at));
        }
    });
    let click = gtk::GestureClick::new();
    let (weak, rels, first) = (window.clone(), members.to_vec(), top.to_string());
    click.connect_pressed(move |click, n, _, _| {
        click.set_state(gtk::EventSequenceState::Claimed);
        if let Some(window) = weak.upgrade() {
            select(&window, &rels, (n == 2).then_some(first.as_str()));
        }
    });
    marker.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    let (weak, rels, first) = (window.clone(), members.to_vec(), top.to_string());
    keys.connect_key_pressed(move |keys, key, _, state| {
        if crate::menu::asked(key, state)
            && let Some(marker) = keys.widget()
        {
            if let Some(window) = weak.upgrade() {
                select(&window, &rels, None);
            }
            crate::menu::popup(&marker, &crate::menu::photo_menu(), None);
            return glib::Propagation::Stop;
        }
        let open = match key {
            gdk::Key::Return | gdk::Key::KP_Enter => true,
            gdk::Key::space | gdk::Key::KP_Space => false,
            _ => return glib::Propagation::Proceed,
        };
        if let Some(window) = weak.upgrade() {
            select(&window, &rels, open.then_some(first.as_str()));
        }
        glib::Propagation::Stop
    });
    marker.add_controller(keys);
}

/// Select the photos at `rels` alone in the grid, and open the loupe on `open` if it is given.
fn select(window: &Rc<Window>, rels: &[String], open: Option<&str>) {
    let Some(grid) = window.grid() else {
        return;
    };
    let wanted: HashSet<&str> = rels.iter().map(String::as_str).collect();
    let items: Vec<Item> = grid
        .items()
        .filter(|i| wanted.contains(i.photo().rel.as_str()))
        .collect();
    grid.select_items(&items);
    let Some(rel) = open else {
        return;
    };
    let position = |rel: &str| grid.items().position(|i| i.photo().rel == rel);
    // A top that a closed stack hides opens as the first of the photos the grid shows.
    if let Some(at) = position(rel).or_else(|| items.first().and_then(|i| position(&i.rel()))) {
        window.open_loupe(at as u32);
    }
}

/// The markers' CSS: a rounded thumbnail in a white frame, outlined in the accent colour while
/// its photos are selected, with a count in a dark pill.
pub fn css() -> &'static str {
    ".colibri-pin { border-radius: 8px; border: 2px solid white; \
       background-color: var(--view-bg-color); box-shadow: 0 1px 4px alpha(black, 0.45); } \
     .colibri-pin.selected { border-color: var(--accent-bg-color); \
       box-shadow: 0 0 0 2px var(--accent-bg-color), 0 1px 4px alpha(black, 0.45); } \
     map-marker:focus-visible > .colibri-pin { outline: 2px solid var(--accent-color); \
       outline-offset: 2px; } \
     .colibri-pin-count { margin: 2px; padding: 0 5px; border-radius: 99px; \
       background-color: alpha(black, 0.7); color: white; font-size: smaller; \
       font-weight: bold; font-feature-settings: \"tnum\"; }"
}

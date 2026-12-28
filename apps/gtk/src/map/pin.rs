//! A cluster's marker: its top photo's thumbnail in a rounded frame with how many photos it
//! holds. A photo's own marker selects it in the grid on a click or Space and opens the loupe on
//! it on a double-click or Enter, while one of several photos selects them and fans them out on
//! the map (`Map::fan_out`), whose "+N" marker selects those the fan leaves out.
//!
//! A marker stands on the copy of the world nearest the view, which may lie past the
//! antimeridian. libshumate clamps a marker's longitude to ±180 and places it by that alone, so
//! such a marker stands on the antimeridian and its own layout draws its child the rest of the
//! way ([`stand`]).

use crate::item::Item;
use crate::window::Window;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use shumate::prelude::*;
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use violetear_core::cluster::{self, Cluster};

/// A marker's edge in pixels.
pub const PIN: i32 = 48;

/// A cluster's marker and what it shows.
pub struct Pin {
    pub marker: shumate::Marker,
    pub frame: gtk::Overlay,
    pub picture: gtk::Picture,
    pub members: Vec<String>,
    pub top: String,
    /// The world point it stands on, past the world's edges for one past the antimeridian.
    #[cfg(feature = "bench")]
    pub at: std::cell::Cell<(f64, f64)>,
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
            .css_classes(["violetear-pin"])
            .build();
        frame.add_overlay(&picture);
        let n = members.len();
        if n > 1 {
            let count = gtk::Label::builder()
                .label(n.to_string())
                .halign(gtk::Align::End)
                .valign(gtk::Align::Start)
                .css_classes(["violetear-pin-count"])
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
        let fans = (n > 1).then_some(cluster.cell);
        connect(&marker, &members, &top, window, fans);
        Pin {
            marker,
            frame,
            picture,
            members,
            top,
            #[cfg(feature = "bench")]
            at: std::cell::Cell::new(cluster::world(cluster.lat, cluster.lon)),
        }
    }

    /// The "+N" marker of a fan, at `at`, which selects the photos at `rest` the fan leaves out.
    pub fn more(at: &Cluster, rest: Vec<String>, window: &Weak<Window>) -> Pin {
        let square = gtk::Box::builder()
            .width_request(PIN)
            .height_request(PIN)
            .build();
        let frame = gtk::Overlay::builder()
            .child(&square)
            .css_classes(["violetear-pin"])
            .build();
        let label = gtk::Label::builder()
            .label(format!("+{}", rest.len()))
            .css_classes(["title-4"])
            .build();
        frame.add_overlay(&label);
        let marker = shumate::Marker::builder()
            .child(&frame)
            .latitude(at.lat)
            .longitude(at.lon)
            .focusable(true)
            .tooltip_text(format!("{} more photos", rest.len()))
            .build();
        let top = rest.first().cloned().unwrap_or_default();
        connect(&marker, &rest, &top, window, None);
        Pin {
            marker,
            frame,
            picture: gtk::Picture::new(),
            members: rest,
            top,
            #[cfg(feature = "bench")]
            at: std::cell::Cell::new(cluster::world(at.lat, at.lon)),
        }
    }

    /// Stand the marker on the map of `viewport` on the world point `at` ([`stand`]).
    pub fn stand(&self, viewport: &shumate::Viewport, at: (f64, f64)) {
        stand(&self.marker, viewport, at);
        #[cfg(feature = "bench")]
        self.at.set(at);
    }
}

/// Stand `marker` on the map of `viewport` on the world point `(x, y)`, which may lie past the
/// antimeridian, where it stands on the antimeridian and its layout ([`Past`]) draws its child the
/// rest of the way.
pub fn stand(marker: &shumate::Marker, viewport: &shumate::Viewport, (x, y): (f64, f64)) {
    let layout = marker.layout_manager().and_downcast::<Past>();
    let layout = layout.unwrap_or_else(|| {
        let layout: Past = glib::Object::new();
        layout.imp().viewport.set(Some(viewport));
        marker.set_layout_manager(Some(layout.clone()));
        layout
    });
    let edge = x.clamp(0.0, cluster::TILE);
    layout.imp().past.set(x - edge);
    let (lat, lon) = cluster::location(edge, y);
    marker.set_location(lat, lon);
    // The location may stay where the rest past the antimeridian changed.
    marker.queue_allocate();
}

mod imp {
    use gtk::subclass::prelude::*;
    use gtk::{glib, graphene, gsk};
    use shumate::prelude::*;
    use std::cell::Cell;

    /// A marker's layout, which draws its child [`past`](Self::past) world pixels, at the view's
    /// zoom, from where libshumate stands it. The layer lays the marker out again as the view
    /// moves, and the map stands it again as the view zooms.
    #[derive(Default)]
    pub struct Past {
        pub past: Cell<f64>,
        pub viewport: glib::WeakRef<shumate::Viewport>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Past {
        const NAME: &'static str = "VioletearPastLayout";
        type Type = super::Past;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Past {}

    impl LayoutManagerImpl for Past {
        fn measure(
            &self,
            marker: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            (marker.first_child()).map_or((0, 0, -1, -1), |c| c.measure(orientation, for_size))
        }

        fn allocate(&self, marker: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let zoom = self.viewport.upgrade().map_or(0.0, |v| v.zoom_level());
            let dx = (self.past.get() * 2f64.powf(zoom)) as f32;
            let moved = gsk::Transform::new().translate(&graphene::Point::new(dx, 0.0));
            if let Some(child) = marker.first_child() {
                child.allocate(width, height, baseline, Some(moved));
            }
        }
    }
}

glib::wrapper! {
    pub struct Past(ObjectSubclass<imp::Past>) @extends gtk::LayoutManager;
}

/// A click or Space selects the marker's photos in the grid, and fans them out where `fans` names
/// the grid square of a cluster of several, a double-click or Enter opens the loupe on its top
/// photo otherwise, and a right click, Menu or Shift+F10 selects them and opens their menu. The
/// arrows walk a fan's markers.
fn connect(
    marker: &shumate::Marker,
    members: &[String],
    top: &str,
    window: &Weak<Window>,
    fans: Option<(i64, i64)>,
) {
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
            match fans {
                Some(cell) => fan_out(&window, &rels, cell, false),
                None => select(&window, &rels, (n == 2).then_some(first.as_str())),
            }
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
            // At the frame, which the marker's layout may draw past it.
            let frame = marker.first_child().unwrap_or(marker);
            crate::menu::popup(&frame, &crate::menu::photo_menu(), None);
            return glib::Propagation::Stop;
        }
        let Some(window) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let open = match key {
            gdk::Key::Return | gdk::Key::KP_Enter => true,
            gdk::Key::space | gdk::Key::KP_Space => false,
            _ => {
                let walked = (keys.widget().and_downcast::<shumate::Marker>())
                    .zip(window.map.borrow().clone())
                    .is_some_and(|(marker, map)| map.walk_fan(&marker, key));
                return match walked {
                    true => glib::Propagation::Stop,
                    false => glib::Propagation::Proceed,
                };
            }
        };
        match fans {
            Some(cell) => fan_out(&window, &rels, cell, true),
            None => select(&window, &rels, open.then_some(first.as_str())),
        }
        glib::Propagation::Stop
    });
    marker.add_controller(keys);
}

/// Select the photos at `rels` of the cluster in the grid square `cell` and fan them out, the
/// keyboard going to the first of them where `focus`.
fn fan_out(window: &Rc<Window>, rels: &[String], cell: (i64, i64), focus: bool) {
    select(window, rels, None);
    if let Some(map) = window.map.borrow().clone() {
        map.fan_out(cell, focus);
    }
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
    ".violetear-pin { border-radius: 8px; border: 2px solid white; \
       background-color: var(--view-bg-color); box-shadow: 0 1px 4px alpha(black, 0.45); } \
     .violetear-pin.selected { border-color: var(--accent-bg-color); \
       box-shadow: 0 0 0 2px var(--accent-bg-color), 0 1px 4px alpha(black, 0.45); } \
     map-marker:focus-visible > .violetear-pin { outline: 2px solid var(--accent-color); \
       outline-offset: 2px; } \
     .violetear-pin-count { margin: 2px; padding: 0 5px; border-radius: 99px; \
       background-color: alpha(black, 0.7); color: white; font-size: smaller; \
       font-weight: bold; font-feature-settings: \"tnum\"; }"
}

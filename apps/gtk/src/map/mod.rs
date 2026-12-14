//! The Map tab: the photos of the grid's folder and search that have a place
//! (`Library::located`), on an OpenStreetMap map, gathered into clusters that show how many photos
//! each holds and the best one's thumbnail.
//!
//! A click on a cluster selects its photos in the grid and a double-click opens the loupe on its
//! top photo, as Space and Enter do on the one that has the keyboard. The clusters are worked out
//! once for each whole zoom level (`cluster.rs`), and only those on screen or within half a screen
//! of it get a marker, so a large library costs a few dozen widgets. The tiles come from
//! `tiles.rs`.

mod cluster;
mod tiles;

pub use cluster::fit;

use crate::cull;
use crate::item::Item;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_core::{Query, paths, thumb};
use gtk::{gdk, glib};
use shumate::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// A marker's edge in pixels.
const PIN: i32 = 48;
/// The grid square that gathers a cluster, a little larger than a marker so two seldom overlap.
const CELL: f64 = 64.0;
/// The closest zoom a fit or Show on Map goes to, a few streets across.
pub const CLOSE: f64 = 16.0;
/// The thumbnail each marker asks for, the spec's normal size, sharp at twice a marker's edge.
const THUMB: u32 = 128;

thread_local! {
    /// The tile source every map shares, so their fetches share one connection limit.
    static OSM: shumate::MapSource = tiles::osm();
}

/// The OpenStreetMap source, with its fetches and cache.
pub fn osm() -> shumate::MapSource {
    OSM.with(Clone::clone)
}

/// A map with OpenStreetMap's tiles and their attribution, or with none for a drill, whose source
/// then only places things, as no layer asks it for tiles.
pub fn simple_map(tiles: bool) -> shumate::SimpleMap {
    let map = shumate::SimpleMap::new();
    let source = osm();
    match tiles {
        true => map.set_map_source(Some(&source)),
        false => {
            if let Some(inner) = map.map() {
                inner.set_map_source(&source);
            }
        }
    }
    map
}

/// One located photo.
struct Spot {
    rel: String,
    lat: f64,
    lon: f64,
    /// Its stars, which choose the photo a cluster shows.
    rating: u8,
}

/// A cluster's marker and what it shows.
struct Pin {
    marker: shumate::Marker,
    frame: gtk::Overlay,
    picture: gtk::Picture,
    members: Vec<String>,
    top: String,
}

pub struct Map {
    /// The tab's page: the map, or a status page while no photo has a place.
    pub page: gtk::Stack,
    map: shumate::SimpleMap,
    markers: shumate::MarkerLayer,
    spots: RefCell<Vec<Spot>>,
    /// The clusters of [`Map::spots`] at a whole zoom level, `None` until they are worked out.
    clusters: RefCell<Option<(u32, Vec<cluster::Cluster>)>>,
    /// The markers shown, by the grid square of their cluster.
    pins: RefCell<HashMap<(i64, i64), Pin>>,
    /// Each photo's thumbnail once read, `None` while it is on its way or has none.
    textures: RefCell<HashMap<String, Option<gdk::Texture>>>,
    /// The folder and the search the photos were last asked for, which the map fits itself to
    /// whenever they change.
    scope: RefCell<Option<(String, String)>>,
    /// A place Show on Map asked for, which goes before the fit.
    wanted: Cell<Option<(f64, f64)>>,
    /// Counts the queries asked, so only the newest answer lands.
    ticket: Cell<u64>,
    /// Whether a new layout waits on idle, so a drag lays out once a frame.
    due: Cell<bool>,
    /// Whether the photos changed while the tab was hidden.
    stale: Cell<bool>,
    window: Weak<Window>,
}

/// Bring the Map tab to the front, made for the open library at its first opening.
pub fn open(window: &Rc<Window>) {
    open_with(window, true);
}

/// [`open`] with or without tiles, which a drill leaves out so it never reaches the network.
pub(crate) fn open_with(window: &Rc<Window>, tiles: bool) -> Option<Rc<Map>> {
    window.library()?;
    let map = window.map.borrow().clone();
    let map = map.unwrap_or_else(|| {
        let map = Map::new(window, tiles);
        window.map.replace(Some(map.clone()));
        map
    });
    window.bring_up(&map.page, "mark-location-symbolic", "Map");
    let inner = map.map.map();
    glib::idle_add_local_once(move || {
        if let Some(inner) = inner {
            inner.grab_focus();
        }
    });
    map.refresh();
    Some(map)
}

/// Show `lat` and `lon` close up in the Map tab, as the Info pane's Show on Map does.
pub fn show_place(window: &Rc<Window>, lat: f64, lon: f64) {
    // Taken by the answer the opening asked for, which lands after this.
    if let Some(map) = open_with(window, true) {
        map.wanted.set(Some((lat, lon)));
    }
}

impl Map {
    fn new(window: &Rc<Window>, tiles: bool) -> Rc<Map> {
        let map = simple_map(tiles);
        let viewport = map.viewport().expect("a map has a viewport");
        let markers = shumate::MarkerLayer::new_full(&viewport, gtk::SelectionMode::None);
        map.add_overlay_layer(&markers);
        let geotag = gtk::Button::builder()
            .label(crate::actions::label_of("win.geotag"))
            .action_name("win.geotag")
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        let empty = adw::StatusPage::builder()
            .icon_name("mark-location-symbolic")
            .title("No Places")
            .description("Photos in this folder that have a place show here")
            .child(&geotag)
            .build();
        let page = gtk::Stack::new();
        page.add_named(&map, Some("map"));
        page.add_named(&empty, Some("empty"));
        let map = Rc::new(Map {
            page,
            map,
            markers,
            spots: RefCell::default(),
            clusters: RefCell::default(),
            pins: RefCell::default(),
            textures: RefCell::default(),
            scope: RefCell::default(),
            wanted: Cell::new(None),
            ticket: Cell::new(0),
            due: Cell::new(false),
            stale: Cell::new(false),
            window: Rc::downgrade(window),
        });
        map.connect(window, &viewport);
        map
    }

    fn connect(self: &Rc<Self>, window: &Rc<Window>, viewport: &shumate::Viewport) {
        let weak = Rc::downgrade(self);
        let moved = move || {
            if let Some(map) = weak.upgrade() {
                map.relayout_soon();
            }
        };
        let (zoomed, panned) = (moved.clone(), moved.clone());
        viewport.connect_zoom_level_notify(move |_| zoomed());
        viewport.connect_latitude_notify(move |_| panned());
        viewport.connect_longitude_notify(move |_| moved());
        let weak = Rc::downgrade(self);
        self.page.connect_map(move |_| {
            if let Some(map) = weak.upgrade().filter(|m| m.stale.get()) {
                map.refresh();
            }
        });
        if let Some(grid) = window.grid() {
            let weak = Rc::downgrade(self);
            grid.search.connect_search_changed(move |_| {
                if let Some(map) = weak.upgrade() {
                    map.refresh();
                }
            });
            if let Some(selection) = grid.view.model() {
                let weak = Rc::downgrade(self);
                selection.connect_selection_changed(move |_, _, _| {
                    if let Some(map) = weak.upgrade() {
                        map.mark_selected();
                    }
                });
            }
        }
        // Escape goes back to the grid, `+` and `-` zoom and the culling keys act on the grid's
        // selection, which a cluster's click makes. The arrows are the map's own.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(window);
        let map = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let (Some(window), Some(map)) = (weak.upgrade(), map.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            let inner = map.map.map();
            match key {
                gdk::Key::Escape => window.grid_with(None),
                gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                    inner.inspect(shumate::Map::zoom_in);
                }
                gdk::Key::minus | gdk::Key::KP_Subtract => {
                    inner.inspect(shumate::Map::zoom_out);
                }
                _ if cull::key(&window, &window.current(), key, state) => {}
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.page.add_controller(keys);
    }

    /// Ask the library for the located photos of the grid's folder and search on a worker, now
    /// if the tab shows and once it does otherwise.
    pub fn refresh(self: &Rc<Self>) {
        if !self.page.is_mapped() {
            self.stale.set(true);
            return;
        }
        self.stale.set(false);
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let (Some(library), Some(grid)) = (window.library(), window.grid()) else {
            return;
        };
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        let scope = (grid.folder(), grid.search.text().to_string());
        let (folder, search) = scope.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let located = off_thread("located", move || {
                library.located(&folder, &Query::parse(&search))
            })
            .await;
            let Some(map) = weak.upgrade().filter(|m| m.ticket.get() == ticket) else {
                return;
            };
            match located {
                Some(Ok(located)) => map.land(scope, located),
                Some(Err(e)) => {
                    if let Some(window) = map.window.upgrade() {
                        window.toast(&format!("Cannot find the photos’ places: {e}"));
                    }
                }
                None => {}
            }
        });
    }

    /// Show `located`, the photos of `scope` with a place, fitted into view when the scope
    /// changed or close up on a place Show on Map asked for.
    fn land(self: &Rc<Self>, scope: (String, String), located: Vec<(String, f64, f64)>) {
        let ratings: HashMap<String, u8> = (self.window.upgrade())
            .and_then(|w| w.grid())
            .map(|grid| {
                let items = grid.items();
                items
                    .map(|i| (i.rel(), i.photo().meta.rating.unwrap_or(0)))
                    .collect()
            })
            .unwrap_or_default();
        let spots: Vec<Spot> = (located.into_iter())
            .map(|(rel, lat, lon)| Spot {
                rating: ratings.get(&rel).copied().unwrap_or(0),
                rel,
                lat,
                lon,
            })
            .collect();
        self.page.set_visible_child_name(match spots.is_empty() {
            true => "empty",
            false => "map",
        });
        let changed = self.scope.replace(Some(scope.clone())) != Some(scope);
        self.spots.replace(spots);
        self.clusters.take();
        match self.wanted.take() {
            Some((lat, lon)) => self.go_to(lat, lon, CLOSE),
            None if changed => self.fit(),
            None => self.relayout(),
        }
    }

    /// Centre the map on `lat` and `lon` at `zoom` at once.
    fn go_to(&self, lat: f64, lon: f64, zoom: f64) {
        if let (Some(viewport), Some(inner)) = (self.map.viewport(), self.map.map()) {
            inner.stop_go_to();
            viewport.set_zoom_level(zoom);
            inner.center_on(lat, lon);
        }
        self.relayout();
    }

    /// Fit every located photo into view, once the map has a size.
    fn fit(self: &Rc<Self>) {
        let (width, height) = (self.map.width(), self.map.height());
        if width == 0 || height == 0 {
            let weak = Rc::downgrade(self);
            self.map.add_tick_callback(move |_, _| {
                if let Some(map) = weak.upgrade() {
                    map.fit();
                }
                glib::ControlFlow::Break
            });
            return;
        }
        let places: Vec<(f64, f64)> = self.spots.borrow().iter().map(|s| (s.lat, s.lon)).collect();
        // Less a marker each side, so the outermost markers show whole.
        let inner = |size: i32| f64::from((size - 2 * PIN).max(PIN));
        match fit(&places, inner(width), inner(height), CLOSE) {
            Some((lat, lon, zoom)) => self.go_to(lat, lon, zoom),
            None => self.relayout(),
        }
    }

    /// Lay the markers out again on idle, once for a frame's worth of moves.
    fn relayout_soon(self: &Rc<Self>) {
        if self.due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(map) = weak.upgrade() {
                map.due.set(false);
                map.relayout();
            }
        });
    }

    /// Give each cluster on screen or within half a screen of it a marker, keeping those whose
    /// photos did not change, and take away the rest.
    fn relayout(&self) {
        let Some(viewport) = self.map.viewport() else {
            return;
        };
        let zoom = viewport.zoom_level().max(0.0);
        let level = zoom.floor() as u32;
        let spots = self.spots.borrow();
        let mut clusters = self.clusters.borrow_mut();
        if clusters.as_ref().is_none_or(|(at, _)| *at != level) {
            let places: Vec<(f64, f64)> = spots.iter().map(|s| (s.lat, s.lon)).collect();
            *clusters = Some((level, cluster::clusters(&places, level, CELL)));
        }
        let Some((_, clusters)) = clusters.as_ref() else {
            return;
        };
        let scale = 2f64.powf(zoom);
        let (cx, cy) = cluster::world(viewport.latitude(), viewport.longitude());
        let (width, height) = (f64::from(self.map.width()), f64::from(self.map.height()));
        let near = |c: &&cluster::Cluster| {
            let (x, y) = cluster::world(c.lat, c.lon);
            ((x - cx) * scale).abs() <= width && ((y - cy) * scale).abs() <= height
        };
        let mut pins = self.pins.borrow_mut();
        let mut kept = HashMap::new();
        let mut wanted = Vec::new();
        for cluster in clusters.iter().filter(near) {
            let members: Vec<String> = (cluster.members.iter())
                .map(|&i| spots[i].rel.clone())
                .collect();
            // The best rated, the first in capture order among equals.
            let top = (cluster.members.iter())
                .rev()
                .max_by_key(|&&i| spots[i].rating)
                .map(|&i| spots[i].rel.clone())
                .unwrap_or_default();
            let pin = match pins.remove(&cluster.cell) {
                Some(pin) if pin.members == members && pin.top == top => pin,
                old => {
                    if let Some(old) = old {
                        self.markers.remove_marker(&old.marker);
                    }
                    let pin = self.pin(cluster, members, top);
                    self.markers.add_marker(&pin.marker);
                    pin
                }
            };
            if pin.picture.paintable().is_none() {
                wanted.push(pin.top.clone());
            }
            kept.insert(cluster.cell, pin);
        }
        for (_, gone) in pins.drain() {
            self.markers.remove_marker(&gone.marker);
        }
        *pins = kept;
        drop(pins);
        drop(spots);
        self.mark_selected();
        self.read_thumbnails(wanted);
    }

    /// A marker for `cluster`, showing `top` and how many `members` it holds.
    fn pin(&self, cluster: &cluster::Cluster, members: Vec<String>, top: String) -> Pin {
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
        let texture = self.texture_of(&top);
        picture.set_paintable(texture.as_ref());
        self.connect_pin(&marker, &members, &top);
        Pin {
            marker,
            frame,
            picture,
            members,
            top,
        }
    }

    /// A click or Space selects the marker's photos in the grid, and a double-click or Enter
    /// opens the loupe on its top photo.
    fn connect_pin(&self, marker: &shumate::Marker, members: &[String], top: &str) {
        let click = gtk::GestureClick::new();
        let (weak, rels, first) = (self.window.clone(), members.to_vec(), top.to_string());
        click.connect_pressed(move |click, n, _, _| {
            click.set_state(gtk::EventSequenceState::Claimed);
            if let Some(window) = weak.upgrade() {
                select(&window, &rels, (n == 2).then_some(first.as_str()));
            }
        });
        marker.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        let (weak, rels, first) = (self.window.clone(), members.to_vec(), top.to_string());
        keys.connect_key_pressed(move |_, key, _, _| {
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

    /// Outline the markers whose photos are all selected in the grid, of those it shows, since a
    /// closed stack shows its top alone.
    fn mark_selected(&self) {
        let Some(grid) = self.window.upgrade().and_then(|w| w.grid()) else {
            return;
        };
        let selected: HashSet<String> = grid.selected().iter().map(Item::rel).collect();
        let shown: HashSet<String> = match selected.is_empty() {
            true => HashSet::new(),
            false => grid.items().map(|i| i.rel()).collect(),
        };
        for pin in self.pins.borrow().values() {
            let mut members = pin.members.iter().filter(|rel| shown.contains(*rel));
            let first = members.next();
            match first.is_some_and(|rel| selected.contains(rel))
                && members.all(|rel| selected.contains(rel))
            {
                true => pin.frame.add_css_class("selected"),
                false => pin.frame.remove_css_class("selected"),
            }
        }
    }

    /// The thumbnail of the photo at `rel`, the grid's where it holds one.
    fn texture_of(&self, rel: &str) -> Option<gdk::Texture> {
        if let Some(texture) = self.textures.borrow().get(rel) {
            return texture.clone();
        }
        let window = self.window.upgrade()?;
        let item = window.grid()?.items().find(|i| i.rel() == rel)?;
        item.thumbnail()
    }

    /// Read the thumbnails of `rels` not yet asked for on a worker, and show each as it lands.
    fn read_thumbnails(&self, rels: Vec<String>) {
        let mut textures = self.textures.borrow_mut();
        let rels: Vec<String> = (rels.into_iter())
            .filter(|rel| textures.insert(rel.clone(), None).is_none())
            .collect();
        let Some(root) = (self.window.upgrade())
            .and_then(|w| w.library())
            .map(|l| l.root().to_path_buf())
        else {
            return;
        };
        if rels.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = rels.iter().map(|rel| root.join(rel)).collect();
        let (tx, mut rx) = futures_channel::mpsc::unbounded();
        glib::spawn_future_local(off_thread("thumbnail", move || {
            thumb::thumbnails(&paths::thumbnails_dir(), &paths, THUMB, |path, made| {
                let texture = made
                    .ok()
                    .and_then(|png| gdk::Texture::from_filename(png).ok());
                let _ = tx.unbounded_send((path.to_path_buf(), texture));
            });
        }));
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            while let Ok((path, texture)) = rx.recv().await {
                let Some(map) = window.upgrade().and_then(|w| w.map.borrow().clone()) else {
                    return;
                };
                let Some(rel) = rels.iter().find(|rel| root.join(rel) == path) else {
                    continue;
                };
                map.textures
                    .borrow_mut()
                    .insert(rel.clone(), texture.clone());
                for pin in map.pins.borrow().values().filter(|p| p.top == *rel) {
                    pin.picture.set_paintable(texture.as_ref());
                }
            }
        });
    }

    /// Let go of the markers and thumbnails, as the tab closes.
    pub fn clear(&self) {
        self.markers.remove_all();
        self.pins.borrow_mut().clear();
        self.textures.borrow_mut().clear();
        self.spots.borrow_mut().clear();
        self.clusters.take();
        self.scope.take();
    }

    /// How many markers show, how many of them hold more than one photo and how many photos
    /// they hold, at the zoom level shown, for the map drill.
    #[cfg(feature = "bench")]
    pub fn counts(&self) -> (usize, usize, usize) {
        let pins = self.pins.borrow();
        let clusters = pins.values().filter(|p| p.members.len() > 1).count();
        let photos = pins.values().map(|p| p.members.len()).sum();
        (pins.len(), clusters, photos)
    }

    /// How many located photos the map holds, `None` until its first answer lands.
    #[cfg(feature = "bench")]
    pub fn located(&self) -> Option<usize> {
        self.scope.borrow().as_ref()?;
        Some(self.spots.borrow().len())
    }

    /// Centre the map on `lat` and `lon` at `zoom` at once, as the map drill does.
    #[cfg(feature = "bench")]
    pub fn go(&self, lat: f64, lon: f64, zoom: f64) {
        self.go_to(lat, lon, zoom);
    }

    /// The zoom level shown.
    #[cfg(feature = "bench")]
    pub fn zoom(&self) -> f64 {
        self.map.viewport().map_or(0.0, |v| v.zoom_level())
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
        .filter(|i| wanted.contains(i.rel().as_str()))
        .collect();
    grid.select_items(&items);
    if let Some(at) = open.and_then(|rel| grid.items().position(|i| i.rel() == rel)) {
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

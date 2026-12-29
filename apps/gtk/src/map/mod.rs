//! The Map tab: the photos of the grid's folder and search that have a place
//! (`Library::located`), on the bundled world map, gathered into clusters that show how many
//! photos each holds and the best one's thumbnail.
//!
//! A click on a photo's marker selects it in the grid and a double-click opens the loupe on it,
//! as Space and Enter do on the one that has the keyboard, while a cluster of several fans its
//! photos out around its point (`fan.rs`). The clusters are worked out
//! once for each whole zoom level (`violetear_core::cluster`), and only those on screen or within
//! half a screen of it get a marker (`pin.rs`), so a large library costs a few dozen widgets. A
//! marker steps off the cities' names it would cover (`names.rs`), and the world comes from
//! `tiles.rs`.

mod fan;
mod names;
mod pin;
mod tiles;
#[cfg(feature = "bench")]
pub(crate) use tiles::ASKED;

pub use pin::{css, stand};
pub use violetear_core::cluster::{CLOSE, across, fit, world};

use crate::content;
use crate::cull;
use crate::item::Item;
use crate::tile::set_class;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gdk, glib};
use pin::{PIN, Pin};
use shumate::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use violetear_core::Query;
use violetear_core::cluster::{self, CELL};

/// The thumbnail each marker asks for, the spec's normal size, sharp at twice a marker's edge.
const THUMB: u32 = 128;
/// How long a step of `+` or `-` takes, libshumate's own zoom animation.
const STEP_MS: u32 = 200;

thread_local! {
    /// The maps made, which [`restyle`] draws again.
    static MAPS: RefCell<Vec<glib::WeakRef<shumate::SimpleMap>>> = RefCell::default();
}

/// A map of the bundled world in the theme's colours, which [`restyle`] keeps.
pub fn simple_map() -> shumate::SimpleMap {
    let map = shumate::SimpleMap::new();
    map.set_map_source(Some(&tiles::world()));
    MAPS.with_borrow_mut(|maps| {
        maps.retain(|m| m.upgrade().is_some());
        maps.push(map.downgrade());
    });
    map
}

/// Draw every map in the theme in force, after a theme is picked or the system turns light or
/// dark.
pub fn restyle() {
    MAPS.with_borrow_mut(|maps| {
        maps.retain(|m| m.upgrade().is_some());
        for map in maps.iter().filter_map(|m| m.upgrade()) {
            map.set_map_source(Some(&tiles::world()));
        }
    });
}

/// Centre `map` on `lat` and `lon` at `zoom` at once.
pub fn jump(map: &shumate::SimpleMap, lat: f64, lon: f64, zoom: f64) {
    let (Some(viewport), Some(inner)) = (map.viewport(), map.map()) else {
        return;
    };
    inner.stop_go_to();
    viewport.set_zoom_level(zoom);
    inner.center_on(lat, lon);
    // libshumate 1.6 can leave a jump's tiles unasked until the view moves again (fixed in 1.7.1
    // by d9190e7), so the view says it changed once more a moment later.
    let viewport = viewport.downgrade();
    glib::timeout_add_local_once(Duration::from_millis(250), move || {
        if let Some(viewport) = viewport.upgrade() {
            viewport.notify("rotation");
        }
    });
}

/// One located photo.
struct Spot {
    rel: String,
    lat: f64,
    lon: f64,
    /// Its stars, which choose the photo a cluster shows.
    rating: u8,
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
    /// The cluster fanned out, while one is.
    fan: RefCell<Option<fan::Fan>>,
    /// The cities' names, which a marker steps off.
    names: names::Names,
    /// Each photo's thumbnail once read, `None` while it is on its way or has none.
    textures: RefCell<HashMap<String, Option<gdk::Texture>>>,
    /// The folder and the search the photos were last asked for, which the map fits itself to
    /// whenever they change.
    scope: RefCell<Option<(String, String)>>,
    /// A place Show on Map asked for, which goes before the fit.
    wanted: Cell<Option<(f64, f64)>>,
    /// The level a step of `+` or `-` is on its way to, and when it set off.
    aim: Cell<Option<(f64, Instant)>>,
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
    open_with(window);
}

/// [`open`], handing the map back to Show on Map and the drills.
pub(crate) fn open_with(window: &Rc<Window>) -> Option<Rc<Map>> {
    window.library().filter(|_| !window.loose.get())?;
    let map = window.map.borrow().clone();
    let map = map.unwrap_or_else(|| {
        let map = Map::new(window);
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
    if let Some(map) = open_with(window) {
        map.wanted.set(Some((lat, lon)));
    }
}

impl Map {
    fn new(window: &Rc<Window>) -> Rc<Map> {
        let map = simple_map();
        map.set_show_zoom_buttons(false);
        let viewport = map.viewport().expect("a map has a viewport");
        let markers = shumate::MarkerLayer::new_full(&viewport, gtk::SelectionMode::None);
        map.add_overlay_layer(&markers);
        let geotag = gtk::Button::builder()
            .label(crate::actions::label_of("win.geotag"))
            .action_name("win.geotag")
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        // Why it is off for a library elsewhere, which the map is made for and goes with.
        let library = window.library();
        geotag.set_tooltip_text(library.as_ref().and_then(|l| l.unoffered("win.geotag")));
        let empty = adw::StatusPage::builder()
            .icon_name("mark-location-symbolic")
            .title("No Photos With a Place")
            .child(&geotag)
            .build();
        // The area tells of the map's size, which moves the zoom it may go out to.
        let size = gtk::DrawingArea::builder().can_target(false).build();
        let sized = gtk::Overlay::builder().child(&map).build();
        sized.add_overlay(&size);
        let page = gtk::Stack::new();
        page.add_named(&sized, Some("map"));
        page.add_named(&empty, Some("empty"));
        let map = Rc::new(Map {
            page,
            map,
            markers,
            spots: RefCell::default(),
            clusters: RefCell::default(),
            pins: RefCell::default(),
            fan: RefCell::default(),
            names: names::Names::default(),
            textures: RefCell::default(),
            scope: RefCell::default(),
            wanted: Cell::new(None),
            aim: Cell::new(None),
            ticket: Cell::new(0),
            due: Cell::new(false),
            stale: Cell::new(false),
            window: Rc::downgrade(window),
        });
        map.connect(window, &viewport);
        let weak = Rc::downgrade(&map);
        size.connect_resize(move |_, _, _| {
            if let Some(map) = weak.upgrade() {
                map.hold_floor();
            }
        });
        map
    }

    /// The zoom at which the world fills the map's height, which it never zooms out past.
    pub(crate) fn floor(&self) -> f64 {
        cluster::floor(f64::from(self.map.height()))
    }

    /// Zoom in to [`Self::floor`] where a wheel, a pinch or a taller map has gone out past it.
    fn hold_floor(&self) {
        if let Some(viewport) = self
            .map
            .viewport()
            .filter(|v| v.zoom_level() < self.floor())
        {
            viewport.set_zoom_level(self.floor());
        }
    }

    fn connect(self: &Rc<Self>, window: &Rc<Window>, viewport: &shumate::Viewport) {
        let weak = Rc::downgrade(self);
        // A fan folds as the map moves or zooms under it.
        let moved = move || {
            if let Some(map) = weak.upgrade() {
                map.fold(false);
                map.relayout_soon();
            }
        };
        let (zoomed, panned) = (moved.clone(), moved.clone());
        let weak = Rc::downgrade(window);
        let held = Rc::downgrade(self);
        viewport.connect_zoom_level_notify(move |_| {
            if let Some(map) = held.upgrade() {
                map.hold_floor();
            }
            zoomed();
            if let Some(window) = weak.upgrade() {
                window.sync_front();
            }
        });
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
        // A wheel or a touchpad goes out no further than the floor, which libshumate would zoom past
        // about the pointer, so the map would have moved once the floor was held again.
        let out = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        out.set_propagation_phase(gtk::PropagationPhase::Capture);
        let map = Rc::downgrade(self);
        out.connect_scroll(move |_, _, dy| match map.upgrade() {
            Some(map) if dy > 0.0 && map.zoom() <= map.floor() => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        self.map.add_controller(out);
        // Escape folds a fan or goes back to the grid, `+` and `-` zoom and the culling keys act
        // on the grid's selection, which a marker's click makes. The arrows are the map's own,
        // or a fan's.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(window);
        let map = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let (Some(window), Some(map)) = (weak.upgrade(), map.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Escape => {
                    if !map.fold(true) {
                        window.grid_with(None);
                    }
                }
                gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => map.step(false),
                gdk::Key::minus | gdk::Key::KP_Subtract => map.step(true),
                _ if cull::key(&window, &window.current(), key, state) => {}
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.page.add_controller(keys);
    }

    /// Zoom in, or out with `out`, to the next whole level, as a fit and the clusters reckon in
    /// whole levels, where libshumate's own step is a fifth of one. A press while the last step's
    /// animation runs goes on from the level that step is headed to.
    ///
    /// libshumate declares `animation-completed` with a marshaller for an argument it never
    /// passes, so a handler only raises a critical, and a step is taken as running for as long as
    /// its animation takes.
    fn step(&self, out: bool) {
        let (Some(viewport), Some(inner)) = (self.map.viewport(), self.map.map()) else {
            return;
        };
        let from = match self.aim.get() {
            Some((to, set_off)) if set_off.elapsed() < Duration::from_millis(STEP_MS.into()) => to,
            _ => viewport.zoom_level(),
        };
        let min = f64::from(viewport.min_zoom_level()).max(self.floor());
        let to = cluster::stepped(from, out).clamp(min, f64::from(viewport.max_zoom_level()));
        // As libshumate tells of a move at each frame of an animation that goes nowhere.
        if to == from {
            return;
        }
        inner.go_to_full_with_duration(viewport.latitude(), viewport.longitude(), to, STEP_MS);
        self.aim.set(Some((to, Instant::now())));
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
        // The grid's page says why there are none, and the map is asked again once it is on.
        let on = content::state(&window) == content::State::On;
        if !on && content::shows(&Query::parse(&search)) {
            return self.land(scope, Vec::new());
        }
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
        // A scope that had no places yet, as before a geotag, is fitted too.
        let changed = self.scope.replace(Some(scope.clone())) != Some(scope)
            || self.spots.borrow().is_empty();
        self.spots.replace(spots);
        self.clusters.take();
        match self.wanted.take() {
            Some((lat, lon)) => self.go_to(lat, lon, CLOSE),
            None if changed => self.fit(),
            None => self.relayout(),
        }
    }

    /// Centre the map on `lat` and `lon` at `zoom` at once, or at [`Self::floor`] where `zoom`
    /// is further out.
    fn go_to(&self, lat: f64, lon: f64, zoom: f64) {
        jump(&self.map, lat, lon, zoom.max(self.floor()));
        self.relayout();
    }

    /// Fit every located photo into view, once the map has a size.
    pub(crate) fn fit(self: &Rc<Self>) {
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
        let near = |(x, y): (f64, f64)| {
            ((x - cx) * scale).abs() <= width && ((y - cy) * scale).abs() <= height
        };
        let mut pins = self.pins.borrow_mut();
        let mut kept = HashMap::new();
        let mut wanted = Vec::new();
        // Where the markers so far stand, which each next one steps off, in the order of their
        // grid squares, so that order alone settles who steps aside.
        // ponytail: only the markers laid out count, so a chain of them each stepping off the
        // last could reach in from past half a screen and move one on a pan; lay out more if so.
        let mut placed = Vec::new();
        for cluster in clusters.iter() {
            // On the copy of the world nearest the view, as it repeats across the antimeridian.
            let (x, y) = cluster::world(cluster.lat, cluster.lon);
            let place = (cluster::across(x, cx), y);
            if !near(place) {
                continue;
            }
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
                    let texture = self.texture_of(&top);
                    let pin = Pin::new(cluster, members, top, texture, &self.window);
                    self.markers.add_marker(&pin.marker);
                    pin
                }
            };
            // Stepped off the cities' names it would cover, as far as the zoom shows.
            let (dx, dy) = self.names.nudge(&self.map, place, zoom, &placed);
            let at = (place.0 + dx / scale, place.1 + dy / scale);
            placed.push(at);
            pin.stand(&viewport, at);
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
        self.keep_fan();
        self.mark_selected();
        self.read_thumbnails(wanted);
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
        let (pins, fan) = (self.pins.borrow(), self.fan.borrow());
        let fanned = fan.iter().flat_map(|f| f.pins.iter());
        for pin in pins.values().chain(fanned) {
            let mut members = pin.members.iter().filter(|rel| shown.contains(*rel));
            let first = members.next();
            let all = first.is_some_and(|rel| selected.contains(rel))
                && members.all(|rel| selected.contains(rel));
            set_class(&pin.frame, "selected", all);
        }
    }

    /// The thumbnail of the photo at `rel`, the grid's where it holds one.
    fn texture_of(&self, rel: &str) -> Option<gdk::Texture> {
        if let Some(texture) = self.textures.borrow().get(rel) {
            return texture.clone();
        }
        let window = self.window.upgrade()?;
        let item = window.grid()?.items().find(|i| i.photo().rel == rel)?;
        item.thumbnail()
    }

    /// Read the thumbnails of `rels` not yet asked for on a worker, and show each as it lands.
    fn read_thumbnails(&self, rels: Vec<String>) {
        let mut textures = self.textures.borrow_mut();
        let rels: Vec<String> = (rels.into_iter())
            .filter(|rel| textures.insert(rel.clone(), None).is_none())
            .collect();
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some(source) = window.library().filter(|_| !rels.is_empty()) else {
            return;
        };
        let mut rx = crate::grid::thumbs::read(&window, source, rels, THUMB);
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            while let Ok((rel, texture)) = rx.recv().await {
                let Some(map) = window.upgrade().and_then(|w| w.map.borrow().clone()) else {
                    return;
                };
                map.textures
                    .borrow_mut()
                    .insert(rel.clone(), texture.clone());
                let (pins, fan) = (map.pins.borrow(), map.fan.borrow());
                let fanned = fan.iter().flat_map(|f| f.pins.iter());
                for pin in pins.values().chain(fanned).filter(|p| p.top == rel) {
                    pin.picture.set_paintable(texture.as_ref());
                }
            }
        });
    }

    /// Let go of the markers and thumbnails, as the tab closes.
    pub fn clear(&self) {
        self.fan.take();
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

    /// How far each marker shown stands from its cluster's place, in pixels, for the map drill.
    #[cfg(feature = "bench")]
    pub fn nudges(&self) -> Vec<(f64, f64)> {
        let scale = 2f64.powf(self.zoom());
        let (clusters, pins) = (self.clusters.borrow(), self.pins.borrow());
        let Some((_, clusters)) = clusters.as_ref() else {
            return Vec::new();
        };
        (clusters.iter())
            .filter_map(|c| {
                let (mx, my) = pins.get(&c.cell)?.at.get();
                let (px, py) = cluster::world(c.lat, c.lon);
                Some(((mx - cluster::across(px, mx)) * scale, (my - py) * scale))
            })
            .collect()
    }

    /// How many pairs of the markers shown overlap, edges that meet apart, for the map drill.
    #[cfg(feature = "bench")]
    pub fn overlaps(&self) -> usize {
        let (scale, edge) = (2f64.powf(self.zoom()), f64::from(PIN + 4) - 0.5);
        let pins = self.pins.borrow();
        let at: Vec<(f64, f64)> = pins.values().map(|p| p.at.get()).collect();
        let apart = |a: (f64, f64), b: (f64, f64)| {
            ((a.0 - b.0) * scale).abs() >= edge || ((a.1 - b.1) * scale).abs() >= edge
        };
        (0..at.len())
            .flat_map(|i| (i + 1..at.len()).map(move |j| (i, j)))
            .filter(|&(i, j)| !apart(at[i], at[j]))
            .count()
    }

    /// How many photos the markers on screen hold, each drawn within two pixels of the world
    /// point it stands on, past the antimeridian included, for the map drill.
    #[cfg(feature = "bench")]
    pub fn shown(&self) -> usize {
        let Some(viewport) = self.map.viewport() else {
            return 0;
        };
        let scale = 2f64.powf(viewport.zoom_level());
        let (cx, cy) = cluster::world(viewport.latitude(), viewport.longitude());
        let (width, height) = (f64::from(self.map.width()), f64::from(self.map.height()));
        let on = |p: &&Pin| {
            let (x, y) = p.at.get();
            let (sx, sy) = (
                (x - cx) * scale + width / 2.0,
                (y - cy) * scale + height / 2.0,
            );
            let drawn = p.frame.compute_bounds(&self.map).map(|b| b.center());
            p.marker.is_child_visible()
                && (0.0..width).contains(&sx)
                && (0.0..height).contains(&sy)
                && drawn.is_some_and(|c| {
                    (f64::from(c.x()) - sx).abs() < 2.0 && (f64::from(c.y()) - sy).abs() < 2.0
                })
        };
        let pins = self.pins.borrow();
        pins.values().filter(on).map(|p| p.members.len()).sum()
    }

    /// How many markers the fan shows and which of them has the keyboard, `None` while no
    /// cluster is fanned out, for the map drill.
    #[cfg(feature = "bench")]
    pub fn fanned(&self) -> Option<(usize, Option<usize>)> {
        let fan = self.fan.borrow();
        let pins = &fan.as_ref()?.pins;
        Some((pins.len(), pins.iter().position(|p| p.marker.has_focus())))
    }

    /// Where on `window` the marker of a cluster of more than `n` photos stands, the one of most
    /// photos, and how many it holds, for the map drill's click.
    #[cfg(feature = "bench")]
    pub fn cluster_on(&self, window: &gtk::Widget, n: usize) -> Option<((f32, f32), usize)> {
        let pins = self.pins.borrow();
        let pin = pins
            .values()
            .filter(|p| p.members.len() > n)
            .max_by_key(|p| p.members.len())?;
        let middle = pin.frame.compute_bounds(window)?.center();
        Some(((middle.x(), middle.y()), pin.members.len()))
    }

    /// Give the keyboard to the marker of the cluster of most photos, for the map drill.
    #[cfg(feature = "bench")]
    pub fn focus_cluster(&self) {
        let pins = self.pins.borrow();
        if let Some(pin) = pins.values().max_by_key(|p| p.members.len()) {
            pin.marker.grab_focus();
        }
    }

    /// Centre the map on `lat` and `lon` at `zoom` at once, as the map drill does.
    #[cfg(feature = "bench")]
    pub fn go(&self, lat: f64, lon: f64, zoom: f64) {
        self.go_to(lat, lon, zoom);
    }

    /// Where the middle of the map is, for the map drill.
    #[cfg(feature = "bench")]
    pub fn centre(&self) -> Option<(f64, f64)> {
        self.map.viewport().map(|v| (v.latitude(), v.longitude()))
    }

    /// The zoom level shown.
    pub fn zoom(&self) -> f64 {
        self.map.viewport().map_or(0.0, |v| v.zoom_level())
    }
}

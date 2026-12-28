//! A cluster fanned out: its photos' thumbnails spread over the map in a small grid centred on its
//! point, each a marker of its own (`pin.rs`), until the map moves or zooms, Escape is pressed or
//! another cluster fans out (user decision 2026-12-19). A grid reads as a contact sheet and keeps
//! a large cluster compact, where rings would grow wide.

use super::Map;
use super::pin::{PIN, Pin};
use gtk::gdk;
use gtk::prelude::*;
use shumate::prelude::*;
use violetear_core::cluster::{self, Cluster};

/// The markers a fan shows at most, the last a "+N" one where the cluster holds more photos.
const FAN: usize = 16;
/// The room between two fanned markers, beside their frames' two-pixel borders.
const GAP: f64 = 12.0;

pub(super) struct Fan {
    /// The grid square of the cluster fanned out, and its photos.
    pub cell: (i64, i64),
    pub members: Vec<String>,
    /// Its markers in the grid's order, row by row.
    pub pins: Vec<Pin>,
    columns: usize,
}

impl Map {
    /// Fan out the cluster in the grid square `cell`, folding any other first, the keyboard going
    /// to its first marker where `focus`.
    pub fn fan_out(&self, cell: (i64, i64), focus: bool) {
        self.fold(false);
        let (Some(viewport), Some(cluster)) = (self.map.viewport(), self.cluster_in(cell)) else {
            return;
        };
        let spots = self.spots.borrow();
        let members: Vec<String> = (cluster.members.iter())
            .map(|&i| spots[i].rel.clone())
            .collect();
        drop(spots);
        let shown = match members.len() > FAN {
            true => FAN - 1,
            false => members.len(),
        };
        let slots = shown + usize::from(members.len() > shown);
        let scale = 2f64.powf(viewport.zoom_level());
        let (x, y) = cluster::world(cluster.lat, cluster.lon);
        let (cx, _) = cluster::world(viewport.latitude(), viewport.longitude());
        let x = cluster::across(x, cx);
        let mut wanted = Vec::new();
        let mut pins: Vec<Pin> = (members.iter().take(shown))
            .map(|rel| {
                let texture = self.texture_of(rel);
                if texture.is_none() {
                    wanted.push(rel.clone());
                }
                Pin::new(
                    &cluster,
                    vec![rel.clone()],
                    rel.clone(),
                    texture,
                    &self.window,
                )
            })
            .collect();
        if shown < members.len() {
            pins.push(Pin::more(&cluster, members[shown..].to_vec(), &self.window));
        }
        let offsets = cluster::fan(slots, f64::from(PIN + 4) + GAP);
        for (pin, (dx, dy)) in pins.iter().zip(offsets) {
            self.markers.add_marker(&pin.marker);
            pin.stand(&viewport, (x + dx / scale, y + dy / scale));
        }
        if let Some(pin) = self.pins.borrow().get(&cell) {
            pin.marker.set_visible(false);
        }
        let first = pins.first().map(|p| p.marker.clone());
        let columns = (slots as f64).sqrt().ceil().max(1.0) as usize;
        self.fan.replace(Some(Fan {
            cell,
            members,
            pins,
            columns,
        }));
        self.mark_selected();
        self.read_thumbnails(wanted);
        // Once the markers are laid out, as an unmapped one takes no keyboard.
        if let Some(first) = first.filter(|_| focus) {
            gtk::glib::idle_add_local_once(move || {
                first.grab_focus();
            });
        }
    }

    /// Fold the fan back into its cluster's marker, which takes the keyboard where `refocus` and
    /// a fanned marker had it, and answer whether one was fanned out.
    pub(super) fn fold(&self, refocus: bool) -> bool {
        let Some(fan) = self.fan.take() else {
            return false;
        };
        let focused = fan.pins.iter().any(|p| p.marker.has_focus());
        for pin in &fan.pins {
            self.markers.remove_marker(&pin.marker);
        }
        if let Some(pin) = self.pins.borrow().get(&fan.cell) {
            pin.marker.set_visible(true);
            if refocus && focused {
                pin.marker.grab_focus();
            }
        }
        true
    }

    /// Move the keyboard from the fanned marker `from` to the one `key`, an arrow, points to in
    /// the fan's grid, and answer whether `from` is one of the fan's, which keeps the arrow from
    /// panning the map.
    pub fn walk_fan(&self, from: &shumate::Marker, key: gdk::Key) -> bool {
        let fan = self.fan.borrow();
        let Some(fan) = fan.as_ref() else {
            return false;
        };
        let Some(at) = fan.pins.iter().position(|p| p.marker == *from) else {
            return false;
        };
        let to = match key {
            gdk::Key::Left | gdk::Key::KP_Left => at.checked_sub(1),
            gdk::Key::Right | gdk::Key::KP_Right => Some(at + 1),
            gdk::Key::Up | gdk::Key::KP_Up => at.checked_sub(fan.columns),
            gdk::Key::Down | gdk::Key::KP_Down => Some(at + fan.columns),
            _ => return false,
        };
        if let Some(pin) = to.and_then(|to| fan.pins.get(to)) {
            pin.marker.grab_focus();
        }
        true
    }

    /// Keep the fan up over a layout whose cluster in its square still holds its photos, its
    /// marker hidden under the fan, and fold it otherwise.
    pub(super) fn keep_fan(&self) {
        let cell = self
            .fan
            .borrow()
            .as_ref()
            .map(|f| (f.cell, f.members.clone()));
        let Some((cell, members)) = cell else {
            return;
        };
        let kept = match self.pins.borrow().get(&cell) {
            Some(pin) if pin.members == members => {
                pin.marker.set_visible(false);
                true
            }
            _ => false,
        };
        if !kept {
            self.fold(false);
        }
    }

    /// The cluster of the zoom level laid out in the grid square `cell`.
    fn cluster_in(&self, cell: (i64, i64)) -> Option<Cluster> {
        let clusters = self.clusters.borrow();
        let (_, clusters) = clusters.as_ref()?;
        clusters.iter().find(|c| c.cell == cell).cloned()
    }
}

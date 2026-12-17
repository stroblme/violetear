//! The cities' names the bundled world draws, and the least move that takes a marker off each of
//! them and off the markers placed before it, so a marker never hides a city's name.
//!
//! The names come from the world's own tiles (`tiles::cities`), so the map knows every city's
//! point and the zoom its name shows from without asking libshumate, which keeps its labels to
//! itself. A name is the box libshumate keeps clear around it, its ink as wide and its text size
//! as high, with two pixels each side, centred on its point. A marker steps off every name its zoom
//! shows, whether or not libshumate's own collisions hide that name, so a pan never moves it, and
//! off the markers the map placed before it, which `Map::relayout` takes in the order of their
//! grid squares.

use super::tiles::{self, City};
use gtk::pango;
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;

/// Half a marker's edge, its 2-pixel frame included (`pin::css`).
const HALF: f64 = super::PIN as f64 / 2.0 + 2.0;
/// The farthest a marker steps from its place, one marker's edge with its frame, so it can always
/// step off a marker that sits on its place.
const REACH: f64 = 2.0 * HALF;
/// The space libshumate keeps clear each side of a name, its `text-padding`.
const PADDING: f64 = 2.0;
/// Wider than half of any city's name, for the names worth measuring.
const WIDEST: f64 = 160.0;

/// The cities of the tiles read so far, and the widths of their names.
#[derive(Default)]
pub struct Names {
    /// The cities of each tile read, by its column, row and zoom level.
    read: RefCell<HashMap<(i32, i32, u32), Vec<City>>>,
    /// The width of a name in pixels, by the name and the zoom level.
    widths: RefCell<HashMap<(String, u32), f64>>,
}

impl Names {
    /// The move in pixels at `zoom` that takes a marker on the world point `(x, y)` off every
    /// city's name it would cover and off the markers already placed on the world points
    /// `markers`, the names measured as `widget` draws text.
    pub fn nudge(
        &self,
        widget: &impl IsA<gtk::Widget>,
        (x, y): (f64, f64),
        zoom: f64,
        markers: &[(f64, f64)],
    ) -> (f64, f64) {
        let level = zoom.floor();
        let size = tiles::city_size(level);
        let scale = 2f64.powf(zoom);
        let near = HALF + REACH;
        // The tile the marker is on at the level shown, or the deepest past it, and those around
        // it, which hold each name within reach, as a tile is 256 pixels across or more.
        let depth = (level as u32).min(tiles::DEPTH);
        let side = 1 << depth;
        let tile = |v: f64| (v / 256.0 * f64::from(side)).floor() as i32;
        let (tx, ty) = (tile(x), tile(y));
        let around = (tx - 1..=tx + 1).flat_map(|x| (ty - 1..=ty + 1).map(move |y| (x, y)));
        let mut boxes = Vec::new();
        let mut read = self.read.borrow_mut();
        for (cx, cy) in around.filter(|&(_, y)| (0..side).contains(&y)) {
            // A column past the world's edge is one across the antimeridian, a world away.
            let (column, away) = (cx.rem_euclid(side), f64::from(cx.div_euclid(side)) * 256.0);
            let cities = (read.entry((column, cy, depth)))
                .or_insert_with(|| tiles::cities(column, cy, depth));
            for city in cities.iter().filter(|c| c.zoom <= level) {
                let at = ((city.x + away - x) * scale, (city.y - y) * scale);
                if at.0.abs() > near + WIDEST || at.1.abs() > near + size {
                    continue;
                }
                let width = *(self.widths.borrow_mut())
                    .entry((city.name.clone(), level as u32))
                    .or_insert_with(|| width(widget, &city.name, size));
                boxes.push([at.0, at.1, width / 2.0 + PADDING, size / 2.0 + PADDING]);
            }
        }
        let within = |[cx, cy, hx, hy]: &[f64; 4]| cx.abs() < near + hx && cy.abs() < near + hy;
        boxes.retain(within);
        let others: Vec<[f64; 4]> = (markers.iter())
            .map(|&(mx, my)| [(mx - x) * scale, (my - y) * scale, HALF, HALF])
            .filter(within)
            .collect();
        step_off(&boxes, &others)
    }
}

/// The width of `name`'s ink in pixels at `size`, as libshumate lays a label out.
fn width(widget: &impl IsA<gtk::Widget>, name: &str, size: f64) -> f64 {
    let layout = widget.create_pango_layout(Some(name));
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrSize::new_size_absolute(
        (size * f64::from(pango::SCALE)) as i32,
    ));
    layout.set_attributes(Some(&attrs));
    f64::from(layout.pixel_extents().0.width())
}

/// The shortest move of a marker off the boxes of `names` and of the `markers` placed before it.
/// Where no move of at most [`REACH`] clears both it clears the markers alone, as a marker over
/// another hides its photos where one over a name hides a word, then the names alone, and where
/// nothing clears it stays.
fn step_off(names: &[[f64; 4]], markers: &[[f64; 4]]) -> (f64, f64) {
    nudge(HALF, &[names, markers].concat(), REACH)
        .or_else(|| nudge(HALF, markers, REACH))
        .or_else(|| nudge(HALF, names, REACH))
        .unwrap_or((0.0, 0.0))
}

/// The shortest move, at most `reach` across and down, of a marker `half` pixels each side of its
/// middle, which sits on its place, that leaves it clear of each of `boxes`, each a name's or a
/// marker's middle and half its width and height in pixels from that place, `None` where no such
/// move clears them all. Up goes before down and left before right where two moves are as short.
///
/// A move that clears a box at all clears it along an axis, so the shortest lines up a marker's
/// edge with a box's along each axis it moves, and only those lines need trying.
fn nudge(half: f64, boxes: &[[f64; 4]], reach: f64) -> Option<(f64, f64)> {
    let clear = |(x, y): (f64, f64)| {
        (boxes.iter())
            .all(|[cx, cy, hx, hy]| (cx - x).abs() >= half + hx || (cy - y).abs() >= half + hy)
    };
    let lines = |middle: usize, extent: usize| {
        let edges = boxes
            .iter()
            .flat_map(move |b| [b[middle] - half - b[extent], b[middle] + half + b[extent]]);
        std::iter::once(0.0)
            .chain(edges)
            .filter(|v: &f64| v.abs() <= reach)
    };
    let ys: Vec<f64> = lines(1, 3).collect();
    let moves = lines(0, 2).flat_map(|x| ys.iter().map(move |&y| (x, y)));
    (moves.filter(|&m| clear(m))).min_by(|a, b| {
        let key = |(x, y): (f64, f64)| (x * x + y * y, y, x);
        let (a, b) = (key(*a), key(*b));
        (a.0.total_cmp(&b.0))
            .then(a.1.total_cmp(&b.1))
            .then(a.2.total_cmp(&b.2))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A marker 26 pixels each side over Zürich's name, 45 wide and 15 high with its padding
    /// about it.
    #[test]
    fn a_marker_steps_up_off_the_name_under_it() {
        let zurich = [0.0, 0.0, 24.5, 9.5];
        assert_eq!(nudge(26.0, &[zurich], 48.0), Some((0.0, -35.5)));
        assert_eq!(nudge(26.0, &[], 48.0), Some((0.0, 0.0)));
        // A name below and to the side is cleared by the shorter way, up.
        let aside = [30.0, 20.0, 24.5, 9.5];
        assert_eq!(nudge(26.0, &[aside], 48.0), Some((0.0, -15.5)));
    }

    #[test]
    fn a_marker_between_names_finds_the_way_out_or_stays() {
        // Names above and below: the way out is to the side, the shorter one.
        let boxes = [[0.0, -30.0, 20.0, 9.5], [10.0, 30.0, 30.0, 9.5]];
        assert_eq!(nudge(26.0, &boxes, 48.0), Some((-46.0, 0.0)));
        // Hemmed in beyond reach, it stays on its place.
        let wide = [[0.0, 0.0, 60.0, 30.0]];
        assert_eq!(nudge(26.0, &wide, 48.0), None);
        assert_eq!(step_off(&wide, &[]), (0.0, 0.0));
    }

    /// Zürich's name under a marker whose neighbour, placed before it, already stands above it.
    #[test]
    fn a_marker_steps_off_the_markers_placed_before_it_too() {
        let zurich = [0.0, 0.0, 24.5, 9.5];
        assert_eq!(step_off(&[], &[[0.0, 0.0, HALF, HALF]]), (0.0, -52.0));
        assert_eq!(
            step_off(&[zurich], &[[0.0, -40.0, HALF, HALF]]),
            (0.0, 35.5)
        );
        // Where nothing clears the names and the markers both, the markers go first, and where
        // the markers hem it in, the name.
        let everywhere = [0.0, 0.0, 100.0, 100.0];
        assert_eq!(
            step_off(&[everywhere], &[[0.0, 0.0, HALF, HALF]]),
            (0.0, -52.0)
        );
        let hemmed = [[0.0, -40.0, 80.0, 26.0], [0.0, 40.0, 80.0, 26.0]];
        assert_eq!(step_off(&[zurich], &hemmed), (0.0, -35.5));
    }
}

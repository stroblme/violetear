//! The map: the photos gathered into its markers by the desktop's own grid, and the bundled world's
//! shapes and names read out of its vector tiles, for Android to draw.

use violetear_core::{cluster, world};

use crate::Place;

/// Photos close together at one whole zoom level, which one marker shows.
#[derive(Debug, PartialEq, uniffi::Record)]
pub struct Gathered {
    /// The zoom level and the square of its grid, `zoom/across/down`, which no other has.
    pub key: String,
    /// Where its photos are among the places given, in their order.
    pub members: Vec<u32>,
    /// The world point of its middle, 0 to 256 across and down.
    pub x: f64,
    pub y: f64,
}

/// What the map shows, the world point in its middle and the zoom.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct MapView {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

/// `places` gathered as the desktop's map does at the whole level `zoom`.
#[uniffi::export]
pub fn gathered(places: Vec<Place>, zoom: u32) -> Vec<Gathered> {
    (cluster::clusters(&spots(places), zoom, cluster::CELL).into_iter())
        .map(|c| {
            let (x, y) = cluster::world(c.lat, c.lon);
            Gathered {
                key: format!("{zoom}/{}/{}", c.cell.0, c.cell.1),
                members: c.members.into_iter().map(|i| i as u32).collect(),
                x,
                y,
            }
        })
        .collect()
}

/// The view `width` × `height` that shows all of `places`, `None` for none.
#[uniffi::export]
pub fn world_fit(places: Vec<Place>, width: f64, height: f64) -> Option<MapView> {
    let (lat, lon, zoom) = cluster::fit(&spots(places), width, height, cluster::CLOSE)?;
    let (x, y) = cluster::world(lat, lon);
    Some(MapView { x, y, zoom })
}

/// The zoom at which the world fills a view this high, past which none goes out.
#[uniffi::export]
pub fn world_floor(height: f64) -> f64 {
    cluster::floor(height)
}

fn spots(places: Vec<Place>) -> Vec<(f64, f64)> {
    places.iter().map(|p| (p.lat, p.lon)).collect()
}

/// What a tile of the world draws, each kind one line after the other as native `f32`s, how many
/// points it has and then each one's place in the tile's pixels.
#[derive(Default, uniffi::Record)]
pub struct Shapes {
    pub towns: Vec<u8>,
    pub water: Vec<u8>,
    pub rivers: Vec<u8>,
    pub borders: Vec<u8>,
}

/// The shapes of the world's tile at `x`, `y` and `zoom`, `edge` pixels wide, out of the deepest one
/// it lies in where the world holds none so deep.
#[uniffi::export]
pub fn world_shapes(zoom: u32, x: u32, y: u32, edge: u32) -> Shapes {
    let mut shapes = Shapes::default();
    let up = zoom.saturating_sub(world::DEPTH);
    let tile = world::tile((x >> up) as i32, (y >> up) as i32, (zoom - up) as i32);
    let scale = f64::from(edge) * f64::from(1u32 << up);
    let part = |v: u32| f64::from(v % (1 << up)) * f64::from(edge);
    for layer in Layer::all(tile.unwrap_or_default()) {
        let lines = match layer.name {
            b"landuse" => &mut shapes.towns,
            b"water" => &mut shapes.water,
            b"waterway" => &mut shapes.rivers,
            b"boundary" => &mut shapes.borders,
            _ => continue,
        };
        for line in layer.features.iter().flat_map(|f| f.lines()) {
            let at = |v: i32, part: f64| (f64::from(v) / layer.extent * scale - part) as f32;
            let line: Vec<[f32; 2]> = (line.iter())
                .map(|p| [at(p[0], part(x)), at(p[1], part(y))])
                .collect();
            // One wholly beside the tile by more than a line is wide draws nothing in it.
            let past = |i: usize| {
                let beside =
                    |v: f32| (v > edge as f32 * 1.1) as i8 - (v < edge as f32 * -0.1) as i8;
                let first = beside(line[0][i]);
                first != 0 && line.iter().all(|p| beside(p[i]) == first)
            };
            if !past(0) && !past(1) {
                lines.extend((line.len() as f32).to_ne_bytes());
                lines.extend(line.iter().flatten().flat_map(|v| v.to_ne_bytes()));
            }
        }
    }
    shapes
}

/// The name of a country or a city.
#[derive(Debug, PartialEq, uniffi::Record)]
pub struct Name {
    pub text: String,
    pub country: bool,
    /// The zoom it shows from.
    pub zoom: f64,
    /// The lower one shows where two would overlap.
    pub rank: i32,
    /// Its world point.
    pub x: f64,
    pub y: f64,
}

/// All the names of the world, which its deepest tiles hold.
#[uniffi::export]
pub fn world_names() -> Vec<Name> {
    let side = 1 << world::DEPTH;
    let tiles = (0..side).flat_map(|y| (0..side).map(move |x| (x, y)));
    let mut names = Vec::new();
    for (tx, ty) in tiles {
        let tile = world::tile(tx, ty, world::DEPTH as i32).unwrap_or_default();
        for layer in Layer::all(tile).filter(|l| l.name == b"place") {
            for feature in &layer.features {
                let Some(&[x, y]) = feature.lines().first().and_then(|l| l.first()) else {
                    continue;
                };
                // One near an edge is in its neighbour's tile too.
                let within = |v: i32| (0.0..layer.extent).contains(&f64::from(v));
                if !within(x) || !within(y) {
                    continue;
                }
                let at = |t: i32, v: i32| {
                    (f64::from(t) + f64::from(v) / layer.extent) * cluster::TILE / f64::from(side)
                };
                let text = |key| layer.text(feature, key);
                let number = |key| layer.number(feature, key);
                names.push(Name {
                    text: text(b"name").unwrap_or_default().to_string(),
                    country: text(b"class") == Some("country"),
                    zoom: number(b"min_zoom").unwrap_or_default(),
                    rank: number(b"rank").unwrap_or_default() as i32,
                    x: at(tx, x),
                    y: at(ty, y),
                });
            }
        }
    }
    names
}

/// A layer of a Mapbox Vector Tile, as much of the format as `build-aux/world-tiles.py` writes.
struct Layer<'a> {
    name: &'a [u8],
    features: Vec<Feature<'a>>,
    keys: Vec<&'a [u8]>,
    values: Vec<&'a [u8]>,
    /// The tile's width in its own units.
    extent: f64,
}

#[derive(Default)]
struct Feature<'a> {
    /// Pairs of where a key and its value are in their layer.
    tags: &'a [u8],
    geometry: &'a [u8],
}

impl<'a> Layer<'a> {
    fn all(tile: &'a [u8]) -> impl Iterator<Item = Layer<'a>> {
        Fields(tile).map(|(_, _, layer)| {
            let mut read = Layer {
                name: b"",
                features: Vec::new(),
                keys: Vec::new(),
                values: Vec::new(),
                extent: 4096.0,
            };
            for (field, number, bytes) in Fields(layer) {
                match field {
                    1 => read.name = bytes,
                    2 => read.features.push(Feature::of(bytes)),
                    3 => read.keys.push(bytes),
                    4 => read.values.push(bytes),
                    5 => read.extent = number as f64,
                    _ => {}
                }
            }
            read
        })
    }

    /// The value of `feature`'s `key`, its field, which is its type, with what it holds.
    fn tag(&self, feature: &Feature<'a>, key: &[u8]) -> Option<(u64, u64, &'a [u8])> {
        let mut tags = feature.tags;
        while let (Some(k), Some(v)) = (varint(&mut tags), varint(&mut tags)) {
            if self.keys.get(k as usize) == Some(&key) {
                return Fields(self.values.get(v as usize)?).next();
            }
        }
        None
    }

    fn text(&self, feature: &Feature<'a>, key: &[u8]) -> Option<&'a str> {
        std::str::from_utf8(self.tag(feature, key)?.2).ok()
    }

    fn number(&self, feature: &Feature<'a>, key: &[u8]) -> Option<f64> {
        match self.tag(feature, key)? {
            (3, _, bytes) => Some(f64::from_le_bytes(bytes.try_into().ok()?)),
            (4 | 5, number, _) => Some(number as i64 as f64),
            (6, number, _) => Some(zigzag(number) as f64),
            _ => None,
        }
    }
}

impl<'a> Feature<'a> {
    fn of(bytes: &'a [u8]) -> Feature<'a> {
        let mut feature = Feature::default();
        for (field, _, bytes) in Fields(bytes) {
            match field {
                2 => feature.tags = bytes,
                4 => feature.geometry = bytes,
                _ => {}
            }
        }
        feature
    }

    /// Its lines, or the rings of an area, whose last point is not the first again.
    fn lines(&self) -> Vec<Vec<[i32; 2]>> {
        let mut commands = self.geometry;
        let mut lines: Vec<Vec<[i32; 2]>> = Vec::new();
        let mut at = [0, 0];
        while let Some(command) = varint(&mut commands) {
            // 1 starts a line, 2 draws on and 7 closes a ring, which has no points of its own.
            for _ in 0..if command & 7 == 7 { 0 } else { command >> 3 } {
                for v in &mut at {
                    *v += zigzag(varint(&mut commands).unwrap_or_default()) as i32;
                }
                match lines.last_mut().filter(|_| command & 7 == 2) {
                    Some(line) => line.push(at),
                    None => lines.push(vec![at]),
                }
            }
        }
        lines
    }
}

/// The fields of a protobuf message, each with its number and what it holds, a number or bytes.
struct Fields<'a>(&'a [u8]);

impl<'a> Iterator for Fields<'a> {
    type Item = (u64, u64, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let key = varint(&mut self.0)?;
        let (number, length) = match key & 7 {
            0 => (varint(&mut self.0)?, 0),
            1 => (0, 8),
            2 => (0, varint(&mut self.0)? as usize),
            _ => (0, 4),
        };
        let (bytes, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some((key >> 3, number, bytes))
    }
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut number = 0;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        number |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(number);
        }
    }
    None
}

fn zigzag(number: u64) -> i64 {
    (number >> 1) as i64 ^ -((number & 1) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many points of a tile's `lines` lie in it.
    fn inside(lines: &[u8], edge: f32) -> usize {
        let floats: Vec<f32> = (lines.as_chunks().0.iter())
            .map(|b| f32::from_ne_bytes(*b))
            .collect();
        let (mut at, mut inside) = (0, 0);
        while at < floats.len() {
            let points = &floats[at + 1..][..2 * floats[at] as usize];
            at += 1 + points.len();
            let on = |v: &f32| (0.0..edge).contains(v);
            inside += points.chunks(2).filter(|p| p.iter().all(on)).count();
        }
        inside
    }

    #[test]
    fn a_tile_draws_its_part_of_the_world_deeper_than_the_world_goes() {
        let world = world_shapes(0, 0, 0, 512);
        assert!(inside(&world.water, 512.0) > 1000 && inside(&world.borders, 512.0) > 100);
        // Around Lake Zürich at zoom 6, and its quarters, cut from the same tile.
        let deepest = world_shapes(6, 33, 22, 512);
        for lines in [
            &deepest.towns,
            &deepest.water,
            &deepest.rivers,
            &deepest.borders,
        ] {
            assert!(inside(lines, 512.0) > 10);
        }
        let quarters: usize = [(66, 44), (67, 44), (66, 45), (67, 45)]
            .map(|(x, y)| inside(&world_shapes(7, x, y, 256).water, 256.0))
            .iter()
            .sum();
        assert_eq!(quarters, inside(&deepest.water, 512.0));
        assert!(world_shapes(18, 0, 0, 512).towns.is_empty());
    }

    #[test]
    fn the_world_names_each_place_once_where_it_lies() {
        let names = world_names();
        let of = |text: &str| {
            let found: Vec<_> = names.iter().filter(|n| n.text == text).collect();
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            found[0]
        };
        let near = |name: &Name, lat, lon| {
            let (x, y) = cluster::world(lat, lon);
            (name.x - x).abs() < 0.01 && (name.y - y).abs() < 0.01
        };
        let zurich = of("Zürich");
        assert!(!zurich.country && near(zurich, 47.38, 8.55), "{zurich:?}");
        let switzerland = of("Switzerland");
        assert!(switzerland.country && switzerland.zoom < zurich.zoom + 1.0);
        assert!(names.len() > 7000, "{}", names.len());
    }

    /// Fiji's photos either side of the antimeridian are one marker, and the view holds them.
    #[test]
    fn places_are_gathered_and_fitted_as_on_the_desktop() {
        let places = || {
            [(-16.8, 179.99), (47.4, 8.5), (-16.8, -179.99)].map(|(lat, lon)| Place { lat, lon })
        };
        let gathered = gathered(places().into(), 4);
        assert_eq!(gathered.len(), 2);
        let fiji = gathered.iter().find(|g| g.members == [0, 2]).unwrap();
        assert!(fiji.key.starts_with("4/") && !(1.0..255.0).contains(&fiji.x));
        let zurich = places().into_iter().skip(1).take(1).collect();
        let alone = world_fit(zurich, 400.0, 800.0).unwrap();
        assert_eq!((alone.zoom, alone.x), (12.0, cluster::world(47.4, 8.5).0));
    }
}

//! The maps' world: land, water, country borders and the names of countries and cities from
//! Natural Earth, bundled as vector tiles and drawn by libshumate's vector renderer in the theme's
//! colours, so a map never reaches the network.
//!
//! `world.tiles` holds zoom levels 0 to [`DEPTH`], made by `build-aux/world-tiles.py` (`make
//! world`), and a deeper zoom draws the deepest tiles larger, as libshumate overzooms them.

use gtk::glib;
use gtk::glib::subclass::prelude::*;
use gtk::{gdk, gio};
use serde_json::json;
use shumate::prelude::*;
use shumate::subclass::prelude::*;
use std::future::Future;
use std::pin::Pin;

/// The deepest zoom level the bundled tiles hold, `DEPTH` in `build-aux/world-tiles.py`.
const DEPTH: u32 = 6;
/// The tiles zoom by zoom and row by row, after a table of each one's end as a little-endian u32.
static WORLD: &[u8] = include_bytes!("world.tiles");

/// The world in the colours of the theme in force.
pub fn world() -> shumate::MapSource {
    let dark = adw::StyleManager::default().is_dark();
    let renderer = shumate::VectorRenderer::new("colibri-world", &style(dark).to_string())
        .expect("the world's style is one libshumate draws");
    // A raster tile's size, which the clusters and the zoom levels are reckoned in, where the
    // renderer's own is 512.
    renderer.set_tile_size(256);
    let source: World = glib::Object::new();
    source.set_max_zoom_level(DEPTH);
    renderer.set_data_source("world", &source);
    renderer.set_license("Made with Natural Earth");
    renderer.set_license_uri("https://www.naturalearthdata.com/");
    renderer.upcast()
}

/// The style: a flat land and the water a shade darker, thin borders, and the names in the
/// theme's text colour, the countries' in capitals.
fn style(dark: bool) -> serde_json::Value {
    let (text, view) = crate::theme::view_colors(dark);
    let mix = |t: f32| mix(text, view, t);
    // The view's own colour goes to the lighter of the two.
    let (land, water) = match dark {
        true => (mix(0.10), view.to_string()),
        false => (view.to_string(), mix(0.12)),
    };
    // A place's name from the zoom Natural Earth gives it, `min_zoom` in the tiles.
    let names = |class: &str| {
        json!([
            "all",
            ["==", ["get", "class"], class],
            ["<=", ["get", "min_zoom"], ["zoom"]]
        ])
    };
    json!({
        "version": 8,
        "name": "colibri",
        "sources": {"world": {"type": "vector", "tiles": ["colibri:{z}/{x}/{y}"], "maxzoom": DEPTH}},
        "layers": [
            {"id": "land", "type": "background", "paint": {"background-color": land}},
            {"id": "water", "type": "fill", "source": "world", "source-layer": "water",
             "paint": {"fill-color": water}},
            {"id": "borders", "type": "line", "source": "world", "source-layer": "boundary",
             "paint": {"line-color": mix(0.45),
                       "line-width": ["interpolate", ["linear"], ["zoom"], 1, 0.5, 6, 1.2, 12, 2]}},
            {"id": "cities", "type": "symbol", "source": "world", "source-layer": "place",
             "filter": names("city"),
             "layout": {"text-field": ["get", "name"], "symbol-sort-key": ["get", "rank"],
                        "text-size": ["interpolate", ["linear"], ["zoom"], 4, 11, 12, 15]},
             "paint": {"text-color": text}},
            {"id": "countries", "type": "symbol", "source": "world", "source-layer": "place",
             "filter": names("country"),
             "layout": {"text-field": ["get", "name"], "symbol-sort-key": ["get", "rank"],
                        "text-transform": "uppercase", "text-letter-spacing": 0.1,
                        "text-font": ["Bold"],
                        "text-size": ["interpolate", ["linear"], ["zoom"], 2, 10, 6, 14]},
             "paint": {"text-color": mix(0.7)}},
        ],
    })
}

/// `a` laid over `b` at `t`, as `#rrggbb`.
fn mix(a: &str, b: &str, t: f32) -> String {
    let rgba = |hex: &str| gdk::RGBA::parse(hex).unwrap_or(gdk::RGBA::BLACK);
    let (a, b) = (rgba(a), rgba(b));
    let channel = |a: f32, b: f32| ((a * t + b * (1.0 - t)) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(a.red(), b.red()),
        channel(a.green(), b.green()),
        channel(a.blue(), b.blue())
    )
}

/// The bundled tile at `x`, `y` and `zoom`, empty where it holds nothing.
fn tile(x: i32, y: i32, zoom: i32) -> Option<&'static [u8]> {
    let (x, y, zoom) = (
        usize::try_from(x).ok()?,
        usize::try_from(y).ok()?,
        u32::try_from(zoom).ok()?,
    );
    let side = 1usize << zoom.min(DEPTH);
    if zoom > DEPTH || x >= side || y >= side {
        return None;
    }
    // How many tiles the levels above `zoom` hold, 4^0 + … + 4^(zoom-1).
    let above = |zoom: u32| ((1usize << (2 * zoom)) - 1) / 3;
    let i = above(zoom) + y * side + x;
    let table = 4 * above(DEPTH + 1);
    let end = |i: usize| {
        let bytes = WORLD.get(4 * i..4 * i + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
    };
    let start = if i == 0 { 0 } else { end(i - 1)? };
    WORLD.get(table + start..table + end(i)?)
}

/// The zoom level of the last tile asked for, -1 before the first, for the map drill.
#[cfg(feature = "bench")]
pub static ASKED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

fn answer(x: i32, y: i32, zoom: i32) -> Result<glib::Bytes, glib::Error> {
    #[cfg(feature = "bench")]
    ASKED.store(zoom, std::sync::atomic::Ordering::Relaxed);
    tile(x, y, zoom)
        .map(glib::Bytes::from_static)
        .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::NotFound, "no such tile"))
}

glib::wrapper! {
    /// The bundled tiles, as a data source for the vector renderer.
    pub struct World(ObjectSubclass<imp::World>) @extends shumate::DataSource;
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct World;

    #[glib::object_subclass]
    impl ObjectSubclass for World {
        const NAME: &'static str = "ColibriMapWorld";
        type Type = super::World;
        type ParentType = shumate::DataSource;
    }

    impl ObjectImpl for World {}

    impl DataSourceImpl for World {
        /// The tile, answered at once. libshumate's own `start_request` would hear of it from
        /// the bindings' task with no source object, and fail to finish it.
        fn start_request(
            &self,
            x: i32,
            y: i32,
            zoom: i32,
            _: Option<gio::Cancellable>,
        ) -> Option<shumate::DataSourceRequest> {
            let request = shumate::DataSourceRequest::new(x, y, zoom);
            match answer(x, y, zoom) {
                Ok(bytes) => request.emit_data(&bytes, true),
                Err(e) => request.emit_error(&e),
            }
            Some(request)
        }

        fn tile_data_future(
            &self,
            x: i32,
            y: i32,
            zoom: i32,
        ) -> Pin<Box<dyn Future<Output = Result<glib::Bytes, glib::Error>> + 'static>> {
            Box::pin(std::future::ready(answer(x, y, zoom)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table holds one end for each tile of zoom 0 to `DEPTH` and the last ends the file,
    /// which fails if `DEPTH` and the script's part ways.
    #[test]
    fn the_table_covers_every_tile_and_the_tiles_fill_the_file() {
        let count = ((1usize << (2 * (DEPTH + 1))) - 1) / 3;
        let last = u32::from_le_bytes(WORLD[4 * count - 4..4 * count].try_into().unwrap());
        assert_eq!(4 * count + last as usize, WORLD.len());
        let world = tile(0, 0, 0).unwrap();
        assert!(world.len() > 1000, "{}", world.len());
        assert!(tile(0, 0, DEPTH as i32 + 1).is_none());
        assert!(tile(1, 0, 0).is_none() && tile(-1, 0, 3).is_none());
    }
}

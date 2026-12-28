//! The maps' world, the core's bundled tiles (`violetear_core::world`) drawn by libshumate's vector
//! renderer in the theme's colours. A zoom past [`DEPTH`] draws the deepest tiles larger, as
//! libshumate overzooms them.

use gtk::glib;
use gtk::glib::subclass::prelude::*;
use gtk::{gdk, gio};
use serde_json::json;
use shumate::prelude::*;
use shumate::subclass::prelude::*;
use std::future::Future;
use std::pin::Pin;
pub use violetear_core::world::DEPTH;
use violetear_core::world::tile;

/// A city's name's text size in pixels at two zoom levels, and in between as far along.
const CITY_SIZE: [(f64, f64); 2] = [(4.0, 11.0), (12.0, 15.0)];

/// The world in the colours of the theme in force.
pub fn world() -> shumate::MapSource {
    let dark = adw::StyleManager::default().is_dark();
    let renderer = shumate::VectorRenderer::new("violetear-world", &style(dark).to_string())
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

/// The style: a flat land and the water a shade darker, the towns a quiet shade away from the
/// land, rivers as thin lines of the water's colour, thin borders, and the names in the theme's
/// text colour, the countries' in capitals.
fn style(dark: bool) -> serde_json::Value {
    let (text, view) = crate::theme::view_colors(dark);
    let mix = |t: f32| mix(text, view, t);
    // The view's own colour goes to the lighter of the land and the water, and the towns lie a
    // little further from the water than the land does.
    let (land, water, towns) = match dark {
        true => (mix(0.10), view.to_string(), mix(0.16)),
        false => (view.to_string(), mix(0.12), mix(0.05)),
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
        "name": "violetear",
        "sources": {"world": {"type": "vector", "tiles": ["violetear:{z}/{x}/{y}"], "maxzoom": DEPTH}},
        "layers": [
            {"id": "land", "type": "background", "paint": {"background-color": land}},
            {"id": "towns", "type": "fill", "source": "world", "source-layer": "landuse",
             "paint": {"fill-color": towns}},
            {"id": "water", "type": "fill", "source": "world", "source-layer": "water",
             "paint": {"fill-color": water}},
            {"id": "rivers", "type": "line", "source": "world", "source-layer": "waterway",
             "layout": {"line-cap": "round", "line-join": "round"},
             "paint": {"line-color": water,
                       "line-width": ["interpolate", ["linear"], ["zoom"], 4, 0.6, 8, 1.4, 12, 2.2]}},
            {"id": "borders", "type": "line", "source": "world", "source-layer": "boundary",
             "paint": {"line-color": mix(0.45),
                       "line-width": ["interpolate", ["linear"], ["zoom"], 1, 0.5, 6, 1.2, 12, 2]}},
            {"id": "cities", "type": "symbol", "source": "world", "source-layer": "place",
             "filter": names("city"),
             "layout": {"text-field": ["get", "name"], "symbol-sort-key": ["get", "rank"],
                        "text-size": ["interpolate", ["linear"], ["zoom"],
                                      CITY_SIZE[0].0, CITY_SIZE[0].1, CITY_SIZE[1].0, CITY_SIZE[1].1]},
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

/// The text size of a city's name at the whole zoom `level`, which the style gives it.
pub fn city_size(level: f64) -> f64 {
    let [(z0, s0), (z1, s1)] = CITY_SIZE;
    s0 + (s1 - s0) * ((level - z0) / (z1 - z0)).clamp(0.0, 1.0)
}

/// A city the world names.
pub struct City {
    /// Its world point, as `cluster::world` gives one.
    pub x: f64,
    pub y: f64,
    /// The zoom level its name shows from.
    pub zoom: f64,
    pub name: String,
}

/// The cities of the bundled tile at `x`, `y` and `zoom`, read by libshumate's own reader. A
/// place near a tile's edge is in its neighbour's buffer too, and is taken from its own tile.
pub fn cities(x: i32, y: i32, zoom: u32) -> Vec<City> {
    let Some(bytes) = tile(x, y, zoom as i32).filter(|b| !b.is_empty()) else {
        return Vec::new();
    };
    let reader = shumate::VectorReader::new(&glib::Bytes::from_static(bytes));
    let Some(features) = reader.iterate().filter(|i| i.read_layer_by_name("place")) else {
        return Vec::new();
    };
    let extent = f64::from(features.layer_extent());
    let world = |t: i32, p: f64| (f64::from(t) + p / extent) * 256.0 / f64::from(1 << zoom);
    let mut cities = Vec::new();
    while features.next_feature() {
        let tag = |key| features.feature_tag(key);
        let text = |key| tag(key).and_then(|v| v.get::<String>().ok());
        let Some((px, py)) = features.feature_point() else {
            continue;
        };
        if text("class").as_deref() != Some("city")
            || !(0.0..extent).contains(&px)
            || !(0.0..extent).contains(&py)
        {
            continue;
        }
        let (Some(name), Some(shown)) = (text("name"), tag("min_zoom")) else {
            continue;
        };
        cities.push(City {
            x: world(x, px),
            y: world(y, py),
            zoom: shown.get::<f64>().unwrap_or(0.0),
            name,
        });
    }
    cities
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
        const NAME: &'static str = "VioletearMapWorld";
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

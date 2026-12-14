//! The maps' tiles: libshumate's default OpenStreetMap source, fetched with colibri's own user
//! agent and kept in `~/.cache/colibri/tiles` by libshumate's file cache.
//!
//! libshumate's own downloader names itself `libshumate/<version>` whatever
//! `shumate::set_user_agent` says and caches under `~/.cache/shumate`, so the source keeps the
//! default's name, licence and address and fetches through a data source of its own. It copies
//! them, since asking libshumate's registry for its sources makes that cache folder. A tile is
//! used from the cache for a week, the least OpenStreetMap's tile policy asks, then asked for
//! again with its etag, and a cached tile stands in while the network is down.

use gtk::glib;
use gtk::glib::subclass::prelude::*;
use shumate::prelude::*;
use shumate::subclass::prelude::*;
use soup::prelude::*;
use std::cell::OnceCell;
use std::future::Future;
use std::pin::Pin;

/// How many days a cached tile is used before it is asked for again.
const FRESH_DAYS: i64 = 7;
/// The cache's size, libshumate's own default.
const CACHE_BYTES: u32 = 100_000_000;

/// The OpenStreetMap source every map draws its tiles from, as libshumate's
/// `shumate_map_source_registry_populate_defaults` makes its own.
pub fn osm() -> shumate::MapSource {
    let id = shumate::MAP_SOURCE_OSM_MAPNIK.as_str();
    shumate::RasterRenderer::new_full(
        id,
        "OpenStreetMap Mapnik",
        "Map Data ODBL OpenStreetMap Contributors, Map Imagery CC-BY-SA 2.0 OpenStreetMap",
        "http://creativecommons.org/licenses/by-sa/2.0/",
        0,
        18,
        256,
        shumate::MapProjection::Mercator,
        &Tiles::new("https://tile.openstreetmap.org/{z}/{x}/{y}.png", id),
    )
    .upcast()
}

glib::wrapper! {
    /// Tiles from `url`, kept in colibri's cache.
    pub struct Tiles(ObjectSubclass<imp::Tiles>) @extends shumate::DataSource;
}

impl Tiles {
    fn new(url: &str, id: &str) -> Tiles {
        let tiles: Tiles = glib::Object::new();
        let dir = colibri_core::paths::cache_dir().join("tiles");
        let imp = tiles.imp();
        let _ = imp.url.set(url.to_string());
        let _ = imp
            .cache
            .set(shumate::FileCache::new_full(CACHE_BYTES, id, dir.to_str()));
        // Two at a time, as OpenStreetMap's tile policy asks.
        let session = soup::Session::builder()
            .user_agent(format!("colibri/{}", env!("CARGO_PKG_VERSION")))
            .max_conns_per_host(2)
            .build();
        let _ = imp.session.set(session);
        tiles
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Tiles {
        pub url: OnceCell<String>,
        pub cache: OnceCell<shumate::FileCache>,
        pub session: OnceCell<soup::Session>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tiles {
        const NAME: &'static str = "ColibriMapTiles";
        type Type = super::Tiles;
        type ParentType = shumate::DataSource;
    }

    impl ObjectImpl for Tiles {}

    impl DataSourceImpl for Tiles {
        /// The tile at `x`, `y` and `zoom`, handed to the request as it lands. libshumate's own
        /// `start_request` would hear of it from the bindings' task with no source object, and
        /// fail to finish it.
        fn start_request(
            &self,
            x: i32,
            y: i32,
            zoom: i32,
            cancellable: Option<gtk::gio::Cancellable>,
        ) -> Option<shumate::DataSourceRequest> {
            tracing::debug!("TEMP asked {x} {y} {zoom}");
            let request = shumate::DataSourceRequest::new(x, y, zoom);
            let (answer, tile) = (request.clone(), self.tile_data_future(x, y, zoom));
            glib::spawn_future_local(async move {
                if cancellable.is_some_and(|c| c.is_cancelled()) {
                    return answer.emit_error(&failed("the tile is no longer wanted"));
                }
                match tile.await {
                    Ok(bytes) => answer.emit_data(&bytes, true),
                    Err(e) => answer.emit_error(&e),
                }
            });
            Some(request)
        }

        fn tile_data_future(
            &self,
            x: i32,
            y: i32,
            zoom: i32,
        ) -> Pin<Box<dyn Future<Output = Result<glib::Bytes, glib::Error>> + 'static>> {
            let url = (self.url.get().cloned().unwrap_or_default())
                .replace("{x}", &x.to_string())
                .replace("{y}", &y.to_string())
                .replace("{z}", &zoom.to_string());
            let (cache, session) = (self.cache.get().cloned(), self.session.get().cloned());
            Box::pin(async move {
                let (Some(cache), Some(session)) = (cache, session) else {
                    return Err(failed("the tile source is not set up"));
                };
                fetch(&url, &cache, &session, (x, y, zoom)).await
            })
        }
    }
}

/// The tile at `url`, which `cache` holds as `(x, y, zoom)`, from the cache while it is fresh and
/// from the network otherwise.
async fn fetch(
    url: &str,
    cache: &shumate::FileCache,
    session: &soup::Session,
    (x, y, zoom): (i32, i32, i32),
) -> Result<glib::Bytes, glib::Error> {
    let cached = cache.tile_future(x, y, zoom).await.ok();
    let now = glib::DateTime::now_utc().ok();
    if let Some((bytes, _, Some(at))) = &cached
        && now.is_some_and(|now| now.difference(at) < glib::TimeSpan::from_days(FRESH_DAYS))
    {
        return Ok(bytes.clone());
    }
    let message = soup::Message::new("GET", url).map_err(|e| failed(&e.to_string()))?;
    if let (Some(etag), Some(headers)) = (
        cached.as_ref().and_then(|c| c.1.as_deref()),
        message.request_headers(),
    ) {
        headers.append("If-None-Match", etag);
    }
    let got = session
        .send_and_read_future(&message, glib::Priority::DEFAULT)
        .await;
    tracing::debug!(
        "TEMP got {url} {:?} {:?}",
        got.as_ref().map(|b| b.len()),
        message.status()
    );
    match (got, message.status()) {
        (Ok(bytes), soup::Status::Ok) => {
            let etag = message.response_headers().and_then(|h| h.one("ETag"));
            let stored = cache.store_tile_future(x, y, zoom, &bytes, etag.as_deref());
            if let Err(e) = stored.await {
                tracing::debug!("cannot keep the tile {url}: {e}");
            }
            Ok(bytes)
        }
        (Ok(_), soup::Status::NotModified) if let Some((bytes, _, _)) = cached => {
            cache.mark_up_to_date(x, y, zoom);
            Ok(bytes)
        }
        // A stale tile is better than none while the network is down.
        (got, status) => match cached {
            Some((bytes, _, _)) => Ok(bytes),
            None => Err(got
                .err()
                .unwrap_or_else(|| failed(&format!("{url} answered {}", message.status_code())))),
        }
        .inspect_err(|_| tracing::debug!("no tile {url}: {status:?}")),
    }
}

fn failed(why: &str) -> glib::Error {
    glib::Error::new(gtk::gio::IOErrorEnum::Failed, why)
}

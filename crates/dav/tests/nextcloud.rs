//! A generated library on a real Nextcloud, run by hand and timed:
//!
//! ```text
//! COLIBRI_DAV_URL=http://127.0.0.1:8080/remote.php/dav/files/admin/library \
//! COLIBRI_DAV_LOGIN=admin COLIBRI_DAV_PASSWORD=… \
//!     cargo test -p colibri-dav --release --test nextcloud -- --ignored --nocapture
//! ```
//!
//! It writes a rating into a sidecar there and then the one it found, so the library there has
//! to be a generated one.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use colibri_core::{Event, Kind, Meta, Query, exif};
use colibri_dav::DavLibrary;

/// Wait for the walk's end, a slow first walk included.
fn walked(events: &Receiver<Event>) {
    loop {
        match events.recv_timeout(Duration::from_secs(600)) {
            Ok(Event::Walked) => return,
            Ok(Event::WorkerGone(why)) => panic!("{why}"),
            Ok(_) => {}
            Err(e) => panic!("no walk's end: {e}"),
        }
    }
}

#[test]
#[ignore = "needs a Nextcloud named by COLIBRI_DAV_URL, COLIBRI_DAV_LOGIN and COLIBRI_DAV_PASSWORD"]
fn a_generated_library_on_nextcloud() {
    let var = |name| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let url = var("COLIBRI_DAV_URL");
    let (login, password) = (var("COLIBRI_DAV_LOGIN"), var("COLIBRI_DAV_PASSWORD"));
    let open = |cache: &std::path::Path| {
        let started = Instant::now();
        let (library, events) = DavLibrary::open_at(&url, &login, &password, cache).unwrap();
        walked(&events);
        (library, started.elapsed())
    };
    let cache = tempfile::tempdir().unwrap();

    let (library, took) = open(cache.path());
    let photos = library.photos_under("", &Query::default()).unwrap();
    let folders = library.folders().unwrap().len();
    println!(
        "first walk of {} photos in {folders} folders: {took:?}",
        photos.len()
    );
    assert!(
        photos.iter().any(|p| p.exif.make == "Canon"),
        "EXIF read from heads"
    );
    drop(library);
    let (library, took) = open(cache.path());
    println!("reopened, its walk finding the root's etag unmoved: {took:?}");

    // The photo turned by Orientation 6 stands upright in its preview as in a thumbnail here.
    let turned = (photos.iter())
        .find(|p| p.exif.orientation == 6 && p.kind == Kind::Image)
        .unwrap();
    let started = Instant::now();
    let preview = library.thumbnail(&turned.rel, 256).unwrap();
    let took = started.elapsed();
    let shape = exif::read(&preview).unwrap();
    println!(
        "a preview of {}, {}x{}: {took:?}",
        turned.rel, shape.width, shape.height
    );
    assert!(shape.height > shape.width, "upright");
    let started = Instant::now();
    assert_eq!(library.thumbnail(&turned.rel, 256).unwrap(), preview);
    println!("the same preview again: {:?}", started.elapsed());
    let started = Instant::now();
    let (copy, _) = library.read(&turned.rel).unwrap();
    let took = started.elapsed();
    let size = std::fs::metadata(&copy).unwrap().len();
    println!("a copy of it, {size} bytes: {took:?}");

    // A rating, read back by a walk into a cache of its own.
    let started = Instant::now();
    let rated = Meta {
        rating: Some(5),
        ..turned.meta.clone()
    };
    library.set_meta(&turned.rel, &rated).unwrap();
    println!("a rating: {:?}", started.elapsed());
    let fresh = tempfile::tempdir().unwrap();
    let (other, _) = open(fresh.path());
    let found = other.photos_under("", &Query::parse("rating:5")).unwrap();
    assert!(
        found.iter().any(|p| p.rel == turned.rel),
        "rated on the server"
    );
    library.set_meta(&turned.rel, &turned.meta).unwrap();
}

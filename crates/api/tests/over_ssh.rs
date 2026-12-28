//! A remote library over a real ssh connection, run by hand against a host of one's own after
//! `make server`, with a generated library copied to the host, since the test rates a photo in it.
//!
//! ```text
//! VIOLETEAR_REMOTE=ssh://host/tmp/<library> XDG_CACHE_HOME=/tmp/<cache> \
//!     cargo test -p violetear-api --test over_ssh -- --ignored --nocapture
//! ```
//!
//! It prints `bench remote …` lines with how long each step took.

use std::time::{Duration, Instant};

use violetear_api::{RemoteLibrary, ssh};
use violetear_core::{Event, Meta, Query, sidecar};

/// `what` and the milliseconds since `start`, as a bench line.
fn bench(what: &str, start: Instant) {
    println!("bench remote {what} {} ms", start.elapsed().as_millis());
}

#[test]
#[ignore = "needs VIOLETEAR_REMOTE naming a generated library on a host"]
fn a_library_on_a_host_is_opened_queried_rated_and_fetched() {
    let address = std::env::var("VIOLETEAR_REMOTE").expect("VIOLETEAR_REMOTE=ssh://host/path");
    let url = ssh::parse(&address).unwrap();

    let start = Instant::now();
    let (library, events) = RemoteLibrary::connect(&url, &|what, _| eprintln!("{what}")).unwrap();
    bench("connect", start);
    let start = Instant::now();
    let photos = library.photos_under("", &Query::default()).unwrap();
    bench(&format!("first-query photos={}", photos.len()), start);
    // The host's first walk, which reports each row it wrote before it says it is done.
    loop {
        match events.recv_timeout(Duration::from_secs(60)) {
            Ok(Event::Walked) => break,
            Ok(_) => {}
            Err(e) => panic!("the host's walk never ended: {e}"),
        }
    }
    bench("walked", start);
    let start = Instant::now();
    let photos = library.photos_under("", &Query::default()).unwrap();
    bench(&format!("query photos={}", photos.len()), start);

    let rel = "2026/2026-01 Family/IMG_0302.JPG";
    let photo = photos.iter().find(|p| p.rel == rel).unwrap();
    let start = Instant::now();
    let meta = Meta {
        rating: Some(5),
        ..photo.meta.clone()
    };
    library.set_meta(rel, &meta).unwrap();
    bench("set-meta", start);
    // The sidecar as the host now holds it, fetched beside a name of the photo's here.
    let (sidecar_copy, _) = library.read(&format!("{rel}.xmp")).unwrap();
    let here = tempfile::tempdir().unwrap();
    std::fs::copy(&sidecar_copy, here.path().join("photo.jpg.xmp")).unwrap();
    assert_eq!(
        sidecar::read(&here.path().join("photo.jpg"))
            .unwrap()
            .rating,
        Some(5)
    );

    for pass in ["first", "second"] {
        let start = Instant::now();
        let thumb = library.thumbnail(rel, 256).unwrap();
        bench(&format!("thumbnail-{pass}"), start);
        assert!(std::fs::read(thumb).unwrap().starts_with(b"\x89PNG"));
    }
    for pass in ["first", "second"] {
        let start = Instant::now();
        let (copy, etag) = library.read(rel).unwrap();
        bench(&format!("read-{pass} bytes={}", etag.size), start);
        assert_eq!(std::fs::metadata(copy).unwrap().len(), etag.size);
    }
    let start = Instant::now();
    drop(library);
    bench("close", start);
}

//! A library over WebDAV against the test server (`test_server`) on a generated library in a temp
//! dir.

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use colibri_api::Error;
use colibri_core::{Event, Flag, Label, Library, Meta, Query, sidecar};

use crate::DavLibrary;
use crate::test_server::Dav;

/// The generated library in `library`, which has to be inside `/tmp`: a copy of the one `make
/// test` names in `$COLIBRI_TEST_LIBRARY`, else written by the core's `gen-library`.
fn generate(library: &Path) {
    let made = match std::env::var_os("COLIBRI_TEST_LIBRARY") {
        Some(made) => std::process::Command::new("cp")
            .arg("-r")
            .arg(made)
            .arg(library)
            .output(),
        None => std::process::Command::new(env!("CARGO"))
            .args([
                "run",
                "-q",
                "-p",
                "colibri-core",
                "--example",
                "gen-library",
                "--",
            ])
            .arg(library)
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .output(),
    }
    .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
}

/// The next event `wanted` takes, within ten seconds.
fn wait(events: &Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
    let until = Instant::now() + Duration::from_secs(10);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) if wanted(&event) => return event,
            Ok(_) => {}
            Err(e) => panic!("no such event: {e}"),
        }
    }
    panic!("no such event in ten seconds")
}

/// What two libraries should agree on of each photo, the mtime aside, which WebDAV counts in
/// whole seconds.
fn seen(photos: Vec<colibri_core::Photo>) -> Vec<(String, u64, colibri_core::Exif, Meta)> {
    (photos.into_iter())
        .map(|p| (p.rel, p.size, p.exif, p.meta))
        .collect()
}

const HOUR: Duration = Duration::from_secs(3600);

#[test]
fn a_library_is_walked_rated_and_fetched_over_webdav() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let at = |rel: &str| scratch.path().join(rel);
    let root = at("library");
    generate(&root);
    let dav = Dav::start(&root, true);
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &at("cache"), HOUR).unwrap();
    wait(&events, |e| *e == Event::Walked);

    // It reads as the same library opened here does, the EXIF of each photo from its head.
    let (local, local_events) = Library::open_at(&root, &at("local")).unwrap();
    wait(&local_events, |e| *e == Event::Walked);
    assert_eq!(library.folders().unwrap(), local.folders().unwrap());
    let all = Query::default();
    let photos = library.photos_under("", &all).unwrap();
    assert_eq!(
        seen(photos.clone()),
        seen(local.photos_under("", &all).unwrap())
    );
    assert_eq!(
        library.timeline("", &all),
        local.timeline("", &all).map_err(Error::from)
    );
    let large = photos
        .iter()
        .find(|p| p.rel.ends_with("DSCF0401.JPG"))
        .unwrap();
    assert!(large.size > 64 << 10 && large.exif.make == "FUJIFILM");
    let whole_jpegs = (dav.requests().iter())
        .filter(|r| r.method == "GET" && r.path.ends_with(".JPG?"))
        .filter(|r| r.header("range") != Some("bytes=0-65535"))
        .count();
    assert_eq!(whole_jpegs, 0, "every JPEG's EXIF came from its head");

    // A walk of the library as it was costs one request.
    dav.forget();
    assert!(library.walk().unwrap().is_none());
    assert_eq!(dav.requests().len(), 1);

    // A rating goes into the sidecar on the server through If-Match, beside the digiKam label
    // the generator wrote, and the walk after it finds the photo up to date.
    let rel = "2026/2026-01 Family/IMG_0302.JPG";
    let photo = photos.iter().find(|p| p.rel == rel).unwrap();
    let rated = Meta {
        rating: Some(4),
        ..photo.meta.clone()
    };
    dav.forget();
    library.set_meta(rel, &rated).unwrap();
    let put = (dav.requests().into_iter())
        .find(|r| r.method == "PUT")
        .unwrap();
    assert!(
        put.header("if-match")
            .is_some_and(|tag| tag.starts_with('"'))
    );
    let written = sidecar::read(&root.join(rel)).unwrap();
    assert_eq!(
        (written.rating, written.label),
        (Some(4), Some(Label::Yellow))
    );
    let found = library.photos_under("", &Query::parse("rating:4")).unwrap();
    assert!(found.iter().any(|p| p.rel == rel));
    let walked = library.walk().unwrap().unwrap();
    assert!(
        walked.changed.is_empty() && walked.removed.is_empty(),
        "{walked:?}"
    );

    // A change made on the server between the read and the write is refused and kept.
    let xmp = sidecar::path_for(Path::new(rel));
    dav.meddle(xmp.to_str().unwrap());
    let refused = library.set_meta(
        rel,
        &Meta {
            rating: Some(2),
            ..rated.clone()
        },
    );
    assert!(
        matches!(
            refused,
            Err(Error::Core(colibri_core::Error::ChangedOnDisk { .. }))
        ),
        "{refused:?}"
    );
    let kept = std::fs::read_to_string(root.join(&xmp)).unwrap();
    assert!(kept.contains("meddled") && kept.contains(r#"xmp:Rating="4""#));

    // A photo without a sidecar gets a new one through If-None-Match.
    let bare = (photos.iter())
        .find(|p| p.rel.ends_with(".JPG") && !sidecar::path_for(&root.join(&p.rel)).exists())
        .unwrap();
    dav.forget();
    let picked = Meta {
        flag: Flag::Pick,
        ..bare.meta.clone()
    };
    library.set_meta(&bare.rel, &picked).unwrap();
    let put = (dav.requests().into_iter())
        .find(|r| r.method == "PUT")
        .unwrap();
    assert_eq!(put.header("if-none-match"), Some("*"));
    assert_eq!(
        sidecar::read(&root.join(&bare.rel)).unwrap().flag,
        Flag::Pick
    );

    // A JPEG's thumbnail is Nextcloud's preview, a scan's, which it makes none of, is made here
    // from a copy, and a second ask of either or of a copy is a hit.
    let thumb = library.thumbnail(rel, 256).unwrap();
    assert_eq!(
        std::fs::read(&thumb).unwrap(),
        std::fs::read(root.join(rel)).unwrap()
    );
    let scan = "Scans/postcard-1.png";
    let made = library.thumbnail(scan, 256).unwrap();
    let size = image_size(&made);
    assert!(
        size.0 <= 256 && size.1 <= 256 && size.0.max(size.1) == 256,
        "{size:?}"
    );
    let (copy, etag) = library.read(scan).unwrap();
    assert_eq!(
        std::fs::read(&copy).unwrap(),
        std::fs::read(root.join(scan)).unwrap()
    );
    // A copy's name and its etag's inode stay as existing caches know them.
    let (server_etag, _) = library.known(scan).unwrap();
    let key = colibri_api::ssh::hash_of(format!("{scan}\0{server_etag}").as_bytes());
    assert_eq!(copy.file_name().unwrap(), &*format!("{key}.png"));
    let hash = blake3::hash(server_etag.as_bytes());
    assert_eq!(
        etag.ino,
        u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap())
    );
    dav.forget();
    assert_eq!(library.thumbnail(rel, 256).unwrap(), thumb);
    assert_eq!(library.thumbnail(scan, 256).unwrap(), made);
    assert_eq!(library.read(scan).unwrap(), (copy, etag));
    assert!(
        dav.requests()
            .iter()
            .all(|r| r.path.starts_with("/index.php")),
        "only a preview's 404"
    );
    assert!(library.read("../outside.jpg").is_err());
}

/// The width and height of the PNG at `path`, from its header.
fn image_size(path: &Path) -> (u32, u32) {
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    let be = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    (be(16), be(20))
}

/// A photo the server fails to send is left out of a walk that still ends, and read at a later
/// one. A photo added on the server shows at the next poll, which lists only the folders on its
/// way, and one removed goes, while the photos of the folders left alone stay.
#[test]
fn a_poll_picks_up_what_changed_on_the_server_and_lists_only_its_folders() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    generate(&root);
    let dav = Dav::start(&root, true);
    let failing = "2026/2026-05 Coast/DSCF0402.JPG";
    assert!(
        root.join(failing).exists(),
        "the generator writes {failing}"
    );
    dav.fail(Some(failing));
    let poll = Duration::from_millis(100);
    let cache = scratch.path().join("cache");
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, poll).unwrap();
    wait(&events, |e| *e == Event::Walked);
    let count = || library.photos_under("", &Query::default()).unwrap().len();
    let rels = || {
        library
            .photos_under("", &Query::default())
            .unwrap()
            .into_iter()
            .map(|p| p.rel)
    };
    assert!(!rels().any(|rel| rel == failing));
    dav.fail(None);
    wait(&events, |e| *e == Event::Changed(failing.to_string()));
    wait(&events, |e| *e == Event::Walked);
    let before = count();

    dav.forget();
    let added = "2025/2025-08 Alps/IMG_9999.JPG";
    std::fs::copy(
        root.join("2025/2025-08 Alps/IMG_0101.JPG"),
        root.join(added),
    )
    .unwrap();
    wait(&events, |e| *e == Event::Changed(added.to_string()));
    wait(&events, |e| *e == Event::Walked);
    assert_eq!(count(), before + 1);
    // Each folder listed, whichever poll listed it.
    let listed: std::collections::BTreeSet<String> = (dav.requests().into_iter())
        .filter(|r| r.method == "PROPFIND")
        .map(|r| r.path)
        .collect();
    let on_its_way = [
        "/remote.php/dav/files/test/2025/2025-08 Alps/?",
        "/remote.php/dav/files/test/2025/?",
        "/remote.php/dav/files/test/?",
    ];
    assert_eq!(listed.iter().collect::<Vec<_>>(), on_its_way);

    std::fs::remove_file(root.join(added)).unwrap();
    wait(&events, |e| *e == Event::Removed(added.to_string()));
    assert_eq!(count(), before);
}

/// A plain WebDAV server's folders are listed whole at each walk, since their etags need not
/// move with what lies below them, and its thumbnails are made here. A wrong password is refused
/// as the library opens.
#[test]
fn a_plain_server_is_listed_whole_and_thumbnailed_here() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    generate(&root);
    let dav = Dav::start(&root, false);
    let cache = scratch.path().join("cache");
    let refused = DavLibrary::open_with(&dav.url, "test", "wrong", &cache, HOUR);
    assert!(matches!(refused, Err(Error::Login(_))));
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
    wait(&events, |e| *e == Event::Walked);
    let folders = library.folders().unwrap();

    dav.forget();
    let walked = library.walk().unwrap().unwrap();
    assert!(walked.changed.is_empty() && walked.removed.is_empty());
    let listings = dav
        .requests()
        .iter()
        .filter(|r| r.method == "PROPFIND")
        .count();
    assert_eq!(listings, folders.len());

    // A root whose address holds a space is escaped on the wire.
    let alps = "2025/2025-08 Alps";
    let at = format!("{}{alps}", dav.url);
    let (sub, sub_events) =
        DavLibrary::open_with(&at, "test", "secret", &scratch.path().join("sub"), HOUR).unwrap();
    wait(&sub_events, |e| *e == Event::Walked);
    let all = Query::default();
    let under = |l: &DavLibrary, folder| l.photos_under(folder, &all).unwrap().len();
    assert_eq!(under(&sub, ""), under(&library, alps));

    let rel = "2025/2025-08 Alps/IMG_0101.JPG";
    let thumb = library.thumbnail(rel, 128).unwrap();
    assert_eq!(image_size(&thumb).0, 128);
    assert!(
        dav.requests()
            .iter()
            .all(|r| !r.path.starts_with("/index.php"))
    );
}

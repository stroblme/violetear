//! A library over WebDAV against the test server (`test_server`) on a generated library in a temp
//! dir.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

use violetear_api::{Error, to_core};
use violetear_core::import;
use violetear_core::rename::Files as _;
use violetear_core::testing::{camera_jpeg, generate, wait};
use violetear_core::{Coming, Event, Flag, Label, Library, Meta, Query, sidecar};

use crate::DavLibrary;
use crate::http::Server;
use crate::moves::Moves;
use crate::test_server::{Dav, Etags};

/// What two libraries should agree on of each photo, the mtime aside, which WebDAV counts in
/// whole seconds.
fn seen(photos: Vec<violetear_core::Photo>) -> Vec<(String, u64, violetear_core::Exif, Meta)> {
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
    if !generate(&root) {
        return;
    }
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
    let asked = [photos[0].rel.clone(), "2025/gone.JPG".to_string()];
    assert_eq!(library.photos_at(&asked).unwrap(), photos[..1]);
    assert_eq!(
        library.timeline("", &all, None),
        local.timeline("", &all, None).map_err(Error::from)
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
            Err(Error::Core(violetear_core::Error::ChangedOnDisk { .. }))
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

    // A JPEG's thumbnail is Nextcloud's preview, named for the kind the server sent, a scan's,
    // which it makes none of, is made here from a copy, and a second ask of either or of a copy is
    // a hit that asks the server nothing. What the cache holds is told without asking either.
    dav.forget();
    assert_eq!(library.held_thumbnail(rel, 256), None);
    assert_eq!(dav.requests().len(), 0);
    let thumb = library.thumbnail(rel, 256).unwrap();
    assert_eq!(
        std::fs::read(&thumb).unwrap(),
        std::fs::read(root.join(rel)).unwrap()
    );
    assert_eq!(thumb.extension().unwrap(), "jpg");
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
    let key = violetear_api::ssh::hash_of(format!("{scan}\0{server_etag}").as_bytes());
    assert_eq!(copy.file_name().unwrap(), &*format!("{key}.png"));
    let hash = blake3::hash(server_etag.as_bytes());
    assert_eq!(
        etag.ino,
        u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap())
    );
    dav.forget();
    assert_eq!(library.thumbnail(rel, 256).unwrap(), thumb);
    assert_eq!(library.thumbnail(scan, 256).unwrap(), made);
    assert_eq!(library.read(scan).unwrap(), (copy.clone(), etag));
    assert_eq!(library.held_thumbnail(rel, 256), Some(thumb));
    assert_eq!(library.held_thumbnail(scan, 256), Some(made));
    assert_eq!(library.held_file(scan), Some(copy));
    assert_eq!(library.held_file(rel), None);
    assert_eq!(dav.requests().len(), 0);
    assert!(library.read("../outside.jpg").is_err());

    // A preview of a kind violetear does not decode counts as none, asked for once.
    dav.preview_as("image/avif");
    let rel = "2025/2025-08 Alps/IMG_0104.JPG";
    let made = library.thumbnail(rel, 256).unwrap();
    assert_eq!(made.extension().unwrap(), "png");
    dav.forget();
    assert_eq!(library.thumbnail(rel, 256).unwrap(), made);
    assert_eq!(dav.requests().len(), 0);

    // Nextcloud keeps what is deleted in its trash bin, and a RAW goes with its sidecar and the
    // Lightroom sidecar that names it, which the walk the delete asks for finds gone.
    assert!(library.keeps_deleted());
    // A path the index holds no photo at, the root's own among them, sends nothing.
    dav.forget();
    let refused = library
        .delete(&["".to_string(), "../x.jpg".to_string()])
        .unwrap();
    assert!(refused.iter().all(|(_, gone)| gone.is_err()) && refused.len() == 2);
    assert!(dav.requests().iter().all(|r| r.method != "DELETE"));
    let raw = "2025/2025-08 Alps/IMG_0102.CR3";
    let lightroom = "2025/2025-08 Alps/IMG_0102.xmp";
    std::fs::copy(root.join(format!("{raw}.xmp")), root.join(lightroom)).unwrap();
    let done = library.delete(&[raw.to_string()]).unwrap();
    let said: Vec<(&str, bool)> = (done.iter())
        .map(|(rel, gone)| (rel.as_str(), gone.is_ok()))
        .collect();
    let own = format!("{raw}.xmp");
    assert_eq!(said, [(raw, true), (own.as_str(), true), (lightroom, true)]);
    wait(&events, |e| *e == Event::Removed(raw.to_string()));
    assert!(
        library
            .photos_under("", &all)
            .unwrap()
            .iter()
            .all(|p| p.rel != raw)
    );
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
    if !generate(&root) {
        return;
    }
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
    if !generate(&root) {
        return;
    }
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
    assert!(!library.keeps_deleted(), "a plain server deletes for good");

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

/// The photos on a plain server that no row can name, in a folder of such a name too, are counted
/// once as the library opens, before its walk ends, and by no poll after.
#[test]
fn an_open_says_how_many_photos_on_a_server_have_no_utf8_name() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    violetear_core::testing::unnamed(&root);
    std::fs::write(root.join("Scans/a.jpg"), "").unwrap();
    let dav = Dav::start(&root, false);
    let cache = scratch.path().join("cache");
    let poll = Duration::from_millis(1);
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, poll).unwrap();
    let either = |e: &Event| matches!(e, Event::Unnamed(_) | Event::Walked);
    let heard: Vec<Event> = (0..4).map(|_| wait(&events, either)).collect();
    let [unnamed, walks @ ..] = &heard[..] else {
        panic!("nothing heard");
    };
    assert_eq!(*unnamed, Event::Unnamed(3));
    assert!(walks.iter().all(|e| *e == Event::Walked), "{heard:?}");
    assert_eq!(library.folders().unwrap(), ["", "Scans"]);
    assert_eq!(
        seen(library.photos_under("", &Query::default()).unwrap()).len(),
        1
    );
}

/// A server that sends weak etags or none lists and hands out its photos with their sidecars. A
/// read checks what the answer says of itself, and a sidecar is never written over blindly, nor
/// one of a RAW's two written where the other is refused.
#[test]
fn a_server_without_strong_etags_is_read_and_not_written_over() {
    for etags in [Etags::Weak, Etags::None] {
        let scratch = tempfile::tempdir_in("/tmp").unwrap();
        let at = |rel: &str| scratch.path().join(rel);
        let root = at("library");
        if !generate(&root) {
            return;
        }
        let raw = "2025/2025-08 Alps/IMG_0102.CR3";
        let own = root.join(format!("{raw}.xmp"));
        let lightroom = root.join("2025/2025-08 Alps/IMG_0102.xmp");
        std::fs::rename(&own, &lightroom).unwrap();
        let dav = Dav::start(&root, false);
        dav.etags(etags);
        let (library, events) =
            DavLibrary::open_with(&dav.url, "test", "secret", &at("cache"), HOUR).unwrap();
        wait(&events, |e| *e == Event::Walked);
        let (local, local_events) = Library::open_at(&root, &at("local")).unwrap();
        wait(&local_events, |e| *e == Event::Walked);
        let all = Query::default();
        let photos = library.photos_under("", &all).unwrap();
        let here = local.photos_under("", &all).unwrap();
        assert_eq!(seen(photos.clone()), seen(here), "{etags:?}");

        // Opened, and once cached asked for no more.
        let rel = "2026/2026-01 Family/IMG_0302.JPG";
        let (copy, _) = library.read(rel).unwrap();
        let there = std::fs::read(root.join(rel)).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), there);
        dav.forget();
        assert_eq!(library.read(rel).unwrap().0, copy);
        assert_eq!(dav.requests().len(), 0);

        // One that changed since the walk is refused, whether its time or its length alone tells.
        let refused = |rel: &str| {
            let refused = library.read(rel);
            let said = refused
                .as_ref()
                .map_or_else(|e| e.to_string(), |_| String::new());
            assert!(said.contains("changed on the server"), "{refused:?}");
        };
        let change = |rel: &str, bytes: &[u8], later: u64| {
            let was = std::fs::metadata(root.join(rel)).unwrap().modified();
            std::fs::write(root.join(rel), bytes).unwrap();
            let file = std::fs::File::options().write(true).open(root.join(rel));
            let at = was.unwrap() + Duration::from_secs(later);
            file.unwrap().set_modified(at).unwrap();
        };
        let (older, longer) = ("Scans/postcard-1.png", "2025/2025-08 Alps/IMG_0101.JPG");
        change(older, &std::fs::read(root.join(older)).unwrap(), 5);
        refused(older);
        change(longer, &[&there[..], b"more"].concat(), 0);
        refused(longer);

        // A sidecar there is not written over, and the RAW gets none of its own beside it.
        let before = [sidecar::path_for(&root.join(rel)), lightroom.clone()];
        let bytes = || before.clone().map(|path| std::fs::read(path).unwrap());
        let kept = bytes();
        let rated = Meta {
            rating: Some(2),
            ..Meta::default()
        };
        dav.forget();
        for rel in [rel, raw] {
            let refused = library.set_meta(rel, &rated).unwrap_err().to_string();
            assert!(refused.contains("written over safely"), "{refused}");
        }
        assert!(dav.requests().iter().all(|r| r.method != "PUT"));
        assert!(bytes() == kept && !own.exists());
        // Where there is none, a new one is.
        let bare = (photos.iter())
            .find(|p| p.rel.ends_with(".JPG") && !sidecar::path_for(&root.join(&p.rel)).exists())
            .unwrap();
        library.set_meta(&bare.rel, &rated).unwrap();
        let written = sidecar::read(&root.join(&bare.rel)).unwrap();
        assert_eq!(written.rating, Some(2));
        let gone = library.delete(&[raw.to_string()]).unwrap();
        assert!(gone.iter().all(|(_, gone)| gone.is_ok()) && !lightroom.exists());
    }
}

/// A library dropped while a walk reads its photos ends the walk with the requests under way, and
/// the walk of the next one brings in the rest.
#[test]
fn a_dropped_library_ends_its_walk() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    if !generate(&root) {
        return;
    }
    let dav = Dav::start(&root, true);
    let cache = scratch.path().join("cache");
    let open = || DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
    dav.slow(Duration::from_millis(200));
    let (library, events) = open();
    wait(&events, |e| *e == Event::Folders);
    dav.forget();
    drop(library);
    let photos = files(&root)
        .iter()
        .filter(|f| violetear_core::Kind::of(f).is_some())
        .count();
    let asked = dav.requests().len();
    assert!(asked < photos / 2, "{asked} requests for {photos} photos");
    dav.slow(Duration::ZERO);
    assert!(
        !events.iter().any(|e| e == Event::Walked),
        "it never landed"
    );
    let (library, events) = open();
    wait(&events, |e| *e == Event::Walked);
    let all = library.photos_under("", &Query::default()).unwrap();
    assert_eq!(all.len(), photos);
}

/// Every file under `dir`.
fn files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        match entry.file_type().unwrap().is_dir() {
            true => found.extend(files(&entry.path())),
            false => found.push(entry.path()),
        }
    }
    found
}

/// An index from before violetear read when a video was filmed is built anew with the etags it
/// holds, so its files are read again though none of them moved, each in a few parts, a video whose
/// movie box lies behind a megabyte of media among them, while one of this build costs a reopen one
/// request.
#[test]
fn an_older_index_reads_each_file_again_in_a_few_parts() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    std::fs::create_dir_all(root.join("a")).unwrap();
    let write = |name: &str, bytes: &[u8]| std::fs::write(root.join("a").join(name), bytes);
    write("DSC00001.HIF", b"heif").unwrap();
    let cr3 = violetear_core::testing::cr3("2025:08:03 06:43:56");
    write("IMG_1.CR3", &cr3).unwrap();
    // 2025-08-03 06:43:56 UTC, and as much of it behind boxes too many to step over.
    let clip = violetear_core::testing::mp4(3_837_048_236, &[]);
    write("MVI_1.MP4", &clip).unwrap();
    let media = [
        &(70u32 << 10).to_be_bytes()[..],
        b"mdat",
        &[0; (70 << 10) - 8],
    ]
    .concat();
    write("MVI_2.MP4", &[media.repeat(40), clip].concat()).unwrap();
    // 2025-08-03 06:43:56 UTC again, and a camera's own clock.
    let mkv = violetear_core::testing::mkv(775_896_236_000_000_000);
    let avi = violetear_core::testing::avi("Sun Aug  3 08:43:56 2025");
    write("MVI_3.MKV", &[mkv, vec![0; 100 << 10]].concat()).unwrap();
    write("MVI_4.AVI", &[avi, vec![0; 100 << 10]].concat()).unwrap();
    // A TIFF as libtiff writes one, its directory behind its image, and a PNG without EXIF.
    let image = 8u32 + (2 << 20);
    let taken = b"2025:08:03 06:43:56\0";
    let entry = [
        &[0x32, 1, 2, 0][..],
        &20u32.to_le_bytes(),
        &(image + 18).to_le_bytes(),
    ];
    let tiff = [
        &b"II*\0"[..],
        &image.to_le_bytes(),
        &vec![0; 2 << 20],
        b"\x01\0",
        &entry.concat(),
        &[0; 4],
        taken,
    ];
    write("SCAN_1.TIF", &tiff.concat()).unwrap();
    let png = [
        &b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0crc."[..],
        &(100u32 << 10).to_be_bytes(),
        b"IDAT",
        &[0; 100 << 10],
    ];
    write("SCAN_2.PNG", &png.concat()).unwrap();
    let dav = Dav::start(&root, true);
    let cache = scratch.path().join("cache");
    let open = || {
        let (library, events) =
            DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
        wait(&events, |e| *e == Event::Walked);
        library
    };
    let library = open();
    (library.index().connection())
        .execute_batch("UPDATE photos SET taken = NULL; PRAGMA user_version = 7;")
        .unwrap();
    drop(library);
    dav.forget();
    let library = open();
    let photos = library.photos_under("", &Query::default()).unwrap();
    let mut dated: Vec<_> = (photos.iter())
        .map(|p| (p.rel.as_str(), p.exif.taken.is_some()))
        .collect();
    dated.sort();
    assert_eq!(
        dated,
        [
            ("a/DSC00001.HIF", false),
            ("a/IMG_1.CR3", true),
            ("a/MVI_1.MP4", true),
            ("a/MVI_2.MP4", false),
            ("a/MVI_3.MKV", true),
            ("a/MVI_4.AVI", true),
            ("a/SCAN_1.TIF", true),
            ("a/SCAN_2.PNG", false)
        ]
    );
    let requests = dav.requests();
    let read = |name: &str| -> Vec<String> {
        (requests.iter())
            .filter(|r| r.method == "GET" && r.path.contains(name))
            .map(|r| r.header("range").unwrap().to_string())
            .collect()
    };
    assert_eq!(read("IMG_1.CR3"), ["bytes=0-65535"], "its head alone");
    let movie = 24 + (8 + (1 << 20));
    let last = std::fs::metadata(root.join("a/MVI_1.MP4")).unwrap().len() - 1;
    assert_eq!(
        read("MVI_1.MP4"),
        ["bytes=0-65535".to_string(), format!("bytes={movie}-{last}")]
    );
    assert_eq!(read("MVI_2.MP4").len(), crate::walk::PARTS);
    for name in ["MVI_3.MKV", "MVI_4.AVI"] {
        assert_eq!(read(name), ["bytes=0-65535"], "{name} says it at its start");
    }
    let directory = format!("bytes={image}-{}", image + 37);
    assert_eq!(read("SCAN_1.TIF"), ["bytes=0-65535", &directory]);
    assert_eq!(read("SCAN_2.PNG"), ["bytes=0-65535"], "its head tells");
    dav.forget();
    assert!(library.walk().unwrap().is_none());
    assert_eq!(dav.requests().len(), 1);
}

/// A long clip's movie box holds a table of some hundred kilobytes for each of its tracks, and
/// the camera's own box with the local time stands behind them all, while one in fragments holds
/// nothing but media after its movie box, so none of them is asked for. Its tracks may be more than
/// the parts a clip is first read in.
#[test]
fn a_long_clip_states_the_time_it_states_on_the_disk() {
    let boxed = |kind: &[u8], body: &[u8]| {
        [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
    };
    let track = boxed(b"trak", &boxed(b"mdia", &vec![0; 100 << 10]));
    let xml =
        br#"<NonRealTimeMeta><CreationDate value="2025-08-03T12:28:56+05:45"/></NonRealTimeMeta>"#;
    let stated = [
        &[0; 4][..],
        &boxed(b"hdlr", &[0; 25]),
        &boxed(b"xml ", &[&[0; 4], &xml[..]].concat()),
    ];
    let said = |tracks| {
        [
            vec![track.clone(); tracks],
            vec![boxed(b"meta", &stated.concat())],
        ]
        .concat()
    };
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    std::fs::create_dir_all(&root).unwrap();
    for (name, tracks) in [("C0001.MP4", 9), ("C0003.MP4", crate::walk::PARTS)] {
        let clip = violetear_core::testing::mp4(3_837_048_236, &said(tracks));
        std::fs::write(root.join(name), clip).unwrap();
    }
    let fragment = [boxed(b"moof", &[0; 90]), boxed(b"mdat", &[0; 70 << 10])].concat();
    let clip = violetear_core::testing::mp4(3_837_048_236, &[]);
    std::fs::write(root.join("C0002.MP4"), [clip, fragment.repeat(20)].concat()).unwrap();
    let dav = Dav::start(&root, true);
    let cache = scratch.path().join("cache");
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
    wait(&events, |e| *e == Event::Walked);
    let photos = library.photos_under("", &Query::default()).unwrap();
    let here = |name: &str| violetear_core::exif::read(&root.join(name)).unwrap();
    // Nepal's, which no machine that tests this stands in.
    for name in ["C0001.MP4", "C0003.MP4"] {
        assert_eq!(here(name).zone.unwrap().to_string(), "+05:45");
    }
    for photo in photos {
        assert!(photo.exif.taken.is_some());
        assert_eq!(photo.exif, here(&photo.rel));
    }
    let requests = dav.requests();
    let parts = requests.iter().filter(|r| r.path.contains("C0002"));
    assert_eq!(parts.count(), 2, "its head and its movie box");
}

#[test]
fn a_walk_tells_what_it_will_read_before_it_reads_it() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    if !generate(&root) {
        return;
    }
    // Each file a minute older than the one before it by path, against the listings' order.
    let mut paths = files(&root);
    paths.sort();
    let newest = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    for (i, path) in paths.iter().enumerate() {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(newest - Duration::from_secs(60 * i as u64))
            .unwrap();
    }
    let dav = Dav::start(&root, true);
    let server = crate::http::Server::new(&dav.url, "test", "secret").unwrap();
    let mut index =
        violetear_core::index::Index::open_at(&scratch.path().join("index.db")).unwrap();
    index
        .connection()
        .execute_batch(crate::walk::TABLES)
        .unwrap();
    let coming = std::sync::Mutex::new(Coming::default());
    // Each event with how many photos were still to come as it was told.
    let told = std::cell::RefCell::new(Vec::new());
    let tell = |e| {
        told.borrow_mut()
            .push((e, coming.lock().unwrap().photos.len()))
    };
    assert!(crate::walk::walk(&server, &mut index, true, &tell, &coming).unwrap());
    let told = told.into_inner();
    let n = coming.lock().unwrap().listed;
    assert_eq!(
        told[0],
        (Event::Folders, n),
        "every photo is told before a read"
    );
    let changed = |e: &Event| matches!(e, Event::Changed(_));
    assert!(changed(&told[1].0) && told[1].1 == n - crate::walk::BATCH);
    assert_eq!(told.iter().filter(|(e, _)| changed(e)).count(), n);
    assert_eq!(told.last().unwrap().1, 0);
    // Read oldest first, so photos landing in a grid by capture time mostly append.
    let mtimes: Vec<_> = (told.iter())
        .filter_map(|(e, _)| match e {
            Event::Changed(rel) => Some(std::fs::metadata(root.join(rel)).unwrap().modified()),
            _ => None,
        })
        .map(Result::unwrap)
        .collect();
    assert!(mtimes.is_sorted(), "read by mtime, newest last");
}

/// A library of a swap by capture order, whose older photo has a sidecar, and one photo more, for
/// `p{seq}`, and what its folder holds, hidden files too, by name.
fn swapped(root: &Path) -> impl Fn() -> BTreeMap<String, String> {
    std::fs::create_dir(root).unwrap();
    for (name, secs) in [
        ("p2.jpg", 1000),
        ("p2.jpg.xmp", 1000),
        ("p1.jpg", 2000),
        ("c.jpg", 3000),
    ] {
        std::fs::write(root.join(name), name).unwrap();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        (std::fs::File::open(root.join(name)).unwrap())
            .set_modified(at)
            .unwrap();
    }
    let root = root.to_path_buf();
    move || {
        let files = std::fs::read_dir(&root).unwrap().flatten();
        (files.map(|e| e.path()))
            .map(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                (name, std::fs::read_to_string(p).unwrap())
            })
            .collect()
    }
}

/// The plan that makes `moves`.
fn planned(moves: &[(&str, &str)]) -> violetear_core::rename::Plan {
    violetear_core::rename::Plan {
        root: "".into(),
        moves: (moves.iter())
            .map(|(from, to)| violetear_core::rename::Move {
                from: from.to_string(),
                to: to.to_string(),
            })
            .collect(),
        conflicts: Vec::new(),
    }
}

/// A batch rename whose link breaks off at any of its writes, that one carried out or not, loses no
/// file and overwrites none, and the next walk puts every file back or finds the run finished, on a
/// Nextcloud and on a plain server.
#[test]
fn a_rename_cut_short_at_any_write_is_put_back_by_the_next_walk() {
    for nextcloud in [true, false] {
        let scratch = tempfile::tempdir_in("/tmp").unwrap();
        let root = scratch.path().join("library");
        let files = swapped(&root);
        let dav = Dav::start(&root, nextcloud);
        let cache = scratch.path().join("cache");
        let (library, events) =
            DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
        wait(&events, |e| *e == Event::Walked);
        let before = files();
        let rels = ["p1.jpg", "p2.jpg", "c.jpg"].map(String::from);
        let plan = library.rename_plan(&rels, "p{seq}").unwrap();
        assert_eq!(plan.conflicts, []);
        // The journal, the write that asks for the `If`, two parked, two straight on, the two
        // landing and the journal's end.
        let writes = 9;
        for (n, lands) in (1..=writes).flat_map(|n| [(n, false), (n, true)]) {
            dav.sever(Some((n, lands)));
            let ran = library.rename(&plan);
            dav.sever(None);
            library.walk().unwrap();
            let landed = n == writes || (n, lands) == (writes - 1, true);
            assert_eq!(ran.is_ok(), n == writes, "cut at {n}, {lands}: {ran:?}");
            let now = files();
            if !landed {
                assert_eq!(now, before, "cut at {n}, {lands}");
                continue;
            }
            let held = |name: &str| now[name].as_str();
            assert_eq!(now.len(), before.len(), "{now:?}");
            assert_eq!(
                [
                    held("p1.jpg"),
                    held("p1.jpg.xmp"),
                    held("p2.jpg"),
                    held("p3.jpg")
                ],
                ["p2.jpg", "p2.jpg.xmp", "p1.jpg", "c.jpg"]
            );
            let back = library.rename_plan(&["p1.jpg", "p2.jpg"].map(String::from), "p{seq}");
            assert_eq!(back.unwrap().moves, [], "they are in order now");
            let undo = violetear_core::rename::Plan {
                moves: (plan.moves.iter())
                    .map(|m| violetear_core::rename::Move {
                        from: m.to.clone(),
                        to: m.from.clone(),
                    })
                    .collect(),
                ..plan.clone()
            };
            library.rename(&undo).unwrap();
            library.walk().unwrap();
            assert_eq!(files(), before);
        }
        // The window is told as the library opens next.
        dav.sever(Some((writes - 1, false)));
        library.rename(&plan).unwrap_err();
        drop(library);
        dav.sever(None);
        let (_library, events) =
            DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
        wait(&events, |e| *e == Event::PutBack(3));
        assert_eq!(files(), before);
    }
}

/// A file whose old name was taken since its run stopped, on a link that broke off or on another
/// name taken on the way, waits in sight under its new one. The next walk plays the journal back
/// once, no later one of this process writes anything, and violetear's next start puts the file
/// back once its name is free.
#[test]
fn a_rename_that_waits_for_a_taken_name_comes_to_rest_until_the_next_start() {
    for (nextcloud, cut) in [(true, true), (true, false), (false, true), (false, false)] {
        let scratch = tempfile::tempdir_in("/tmp").unwrap();
        let root = scratch.path().join("library");
        let files = swapped(&root);
        let dav = Dav::start(&root, nextcloud);
        let cache = scratch.path().join("cache");
        let (library, events) =
            DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
        wait(&events, |e| *e == Event::Walked);
        let before = files();
        let moves = [
            ("p2.jpg", "p1.jpg"),
            ("p2.jpg.xmp", "p1.jpg.xmp"),
            ("p1.jpg", "q.jpg"),
            ("c.jpg", "d.jpg"),
        ];
        let plan = planned(&moves);
        // The journal, the write that asks for the `If`, p2 parked and the three straight on, after
        // which only p2 has yet to land.
        let taken: &[&str] = if cut {
            &["c.jpg"]
        } else {
            &["c.jpg", "p1.jpg"]
        };
        match cut {
            true => dav.sever(Some((6, true))),
            false => dav.plant(6, taken),
        }
        library.rename(&plan).unwrap_err();
        if cut {
            std::fs::write(root.join("c.jpg"), "another's").unwrap();
            dav.sever(None);
        }
        library.walk().unwrap();
        dav.forget();
        for _ in 0..2 {
            library.walk().unwrap();
        }
        let mut wrote = dav.requests();
        wrote.retain(|r| matches!(r.method.as_str(), "PUT" | "MOVE" | "DELETE"));
        assert!(wrote.is_empty(), "{nextcloud} {cut}: {wrote:?}");
        let now = files();
        let (journals, shown): (Vec<_>, Vec<_>) = now.iter().partition(|(n, _)| n.starts_with('.'));
        let [(journal, text)] = journals[..] else {
            panic!("{nextcloud} {cut}: a file is hidden: {now:?}");
        };
        for text in before.values() {
            assert!(shown.iter().any(|(_, t)| *t == text), "{now:?}");
        }
        assert_eq!(now["d.jpg"], "c.jpg", "it waits under its new name");

        // The next start, whose pid is another, finds the names free.
        for name in taken {
            std::fs::remove_file(root.join(name)).unwrap();
        }
        let rest = text.split_once('\0').unwrap().1;
        std::fs::write(root.join(journal), format!("4194304\0{rest}")).unwrap();
        library.walk().unwrap();
        assert_eq!(files(), before, "{nextcloud} {cut}");
    }
}

/// A pair whose link breaks off between its two photos waits together under the new name where
/// another file has taken the JPEG's old one, and goes home together at the next start that finds
/// the name free.
#[test]
fn a_pair_waits_and_goes_home_together() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    let files = swapped(&root);
    std::fs::write(root.join("p2.CR3"), "p2.CR3").unwrap();
    let dav = Dav::start(&root, true);
    let cache = scratch.path().join("cache");
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
    wait(&events, |e| *e == Event::Walked);
    let before = files();
    let plan = planned(&[
        ("p2.jpg", "q.jpg"),
        ("p2.jpg.xmp", "q.jpg.xmp"),
        ("p2.CR3", "q.CR3"),
        ("c.jpg", "d.jpg"),
    ]);
    // The journal, the write that asks for the `If`, the JPEG and its sidecar.
    dav.sever(Some((4, true)));
    library.rename(&plan).unwrap_err();
    std::fs::write(root.join("p2.jpg"), "another's").unwrap();
    dav.sever(None);
    library.walk().unwrap();
    let now = files();
    let (journal, text) = now.first_key_value().unwrap();
    let shown: Vec<&str> = now.keys().skip(1).map(String::as_str).collect();
    let waiting = ["c.jpg", "p1.jpg", "p2.jpg", "q.CR3", "q.jpg", "q.jpg.xmp"];
    assert_eq!(shown, waiting);

    std::fs::remove_file(root.join("p2.jpg")).unwrap();
    let rest = text.split_once('\0').unwrap().1;
    std::fs::write(root.join(journal), format!("4194304\0{rest}")).unwrap();
    library.walk().unwrap();
    assert_eq!(files(), before);
}

/// A run that meets a locked file puts the others back at once. Where one it had renamed is locked as
/// the journal is played back, the others go home, that one waits in sight, and it is tried again
/// ever more rarely until it goes home too.
#[test]
fn a_locked_file_waits_in_sight_and_is_tried_ever_more_rarely() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    let files = swapped(&root);
    let dav = Dav::start(&root, true);
    let cache = scratch.path().join("cache");
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
    wait(&events, |e| *e == Event::Walked);
    let before = files();
    let plan = library.rename_plan(&["p1.jpg", "p2.jpg", "c.jpg"].map(String::from), "p{seq}");
    let plan = plan.unwrap();

    dav.lock(Some("c.jpg"));
    let refused = library.rename(&plan).unwrap_err().to_string();
    assert!(refused.contains("423"), "{refused}");
    assert_eq!(files(), before, "every file is back and no journal left");

    // Cut before the last landing, with c.jpg renamed.
    dav.lock(Some("p3.jpg"));
    dav.sever(Some((8, false)));
    library.rename(&plan).unwrap_err();
    dav.sever(None);
    library.walk().unwrap();
    let mut now = files();
    now.retain(|name, _| !violetear_core::rename::is_journal::<Moves>(name));
    let mut waiting = before.clone();
    let c = waiting.remove("c.jpg").unwrap();
    waiting.insert("p3.jpg".to_string(), c);
    assert_eq!(now, waiting);
    dav.forget();
    for _ in 0..20 {
        library.walk().unwrap();
    }
    let mut tries = dav.requests();
    tries.retain(|r| r.method == "MOVE");
    assert!((2..=4).contains(&tries.len()), "{tries:?}");
    dav.lock(None);
    for _ in 0..20 {
        library.walk().unwrap();
    }
    assert_eq!(files(), before);
}

/// Three photos that pass their names round, where the locked one holds the name that the next has
/// to go home to, all come to lie in sight.
#[test]
fn a_locked_file_in_a_ring_of_names_hides_no_other() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    let files = swapped(&root);
    let dav = Dav::start(&root, true);
    let cache = scratch.path().join("cache");
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
    wait(&events, |e| *e == Event::Walked);
    let plan = planned(&[
        ("c.jpg", "p1.jpg"),
        ("p1.jpg", "p2.jpg"),
        ("p2.jpg", "c.jpg"),
        ("p2.jpg.xmp", "c.jpg.xmp"),
    ]);
    // Before p2, the last of the three, lands.
    dav.sever(Some((9, false)));
    library.rename(&plan).unwrap_err();
    dav.lock(Some("p2.jpg"));
    dav.sever(None);
    library.walk().unwrap();
    let now: Vec<String> = files().into_keys().collect();
    assert_eq!(now, ["c.jpg", "c.jpg.xmp", "p1.jpg", "p2.jpg"]);
}

/// A rename that ran shows in the index at once, where a rating finds the photo under its new name,
/// and is refused before anything moves on a name taken since its plan or by a server that ignores
/// the condition its journal rests on.
#[test]
fn a_rename_shows_at_once_and_is_refused_whole() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    let files = swapped(&root);
    let dav = Dav::start(&root, true);
    let cache = scratch.path().join("cache");
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
    wait(&events, |e| *e == Event::Walked);
    let before = files();
    let plan = library.rename_plan(&["p1.jpg", "p2.jpg", "c.jpg"].map(String::from), "p{seq}");
    let plan = plan.unwrap();

    dav.heed_if(false);
    let refused = library.rename(&plan).unwrap_err().to_string();
    assert!(refused.contains("ignores the If header"), "{refused}");
    dav.heed_if(true);
    std::fs::write(root.join("p3.jpg"), "made since").unwrap();
    let taken = library.rename(&plan).unwrap_err();
    assert_eq!(taken, violetear_core::Error::Exists("p3.jpg".into()).into());
    std::fs::remove_file(root.join("p3.jpg")).unwrap();
    assert_eq!(files(), before, "every file is back and no journal left");

    library.rename(&plan).unwrap();
    let renamed = library.photos_under("", &Query::default()).unwrap();
    let mut rels: Vec<&str> = renamed.iter().map(|p| p.rel.as_str()).collect();
    rels.sort_unstable();
    assert_eq!(rels, ["p1.jpg", "p2.jpg", "p3.jpg"]);
    dav.forget();
    let _ = library.walk().unwrap();
    let read = |r: &crate::test_server::Request| r.method == "GET";
    assert_eq!(dav.requests().iter().filter(|r| read(r)).count(), 0);
    let rated = Meta {
        rating: Some(5),
        ..Meta::default()
    };
    library.set_meta("p3.jpg", &rated).unwrap();
    assert!(files()["p3.jpg.xmp"].contains(r#"xmp:Rating="5""#));
}

/// Once a journal is taken over to be played back, a `MOVE` of its run that comes in late is
/// refused, where it would hide a file nobody looks for any more.
#[test]
fn a_move_that_comes_in_after_its_journal_is_taken_over_is_refused() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    let files = swapped(&root);
    let dav = Dav::start(&root, true);
    let server = Server::new(&dav.url, "test", "secret").unwrap();
    let journal = Path::new(".violetear-rename-7-0.dav-journal");
    let (run, next) = (Moves::new(&server, None), Moves::new(&server, None));
    run.keep(journal, "the run's").unwrap();
    assert_eq!(next.load(journal).unwrap(), "the run's");
    next.take_over(journal, "the next one's").unwrap();
    let (from, to) = (Path::new("c.jpg"), Path::new("d.jpg"));
    let late = run.rename(from, to).unwrap_err();
    assert_eq!(late, violetear_core::Error::Exists("d.jpg".into()));
    assert!(run.stayed() && files().contains_key("c.jpg"));
    next.rename(from, to).unwrap();
    assert!(files().contains_key("d.jpg"));
}

/// A card with a photo of a camera beside its sidecar and a picture without EXIF, both last changed
/// in 2025, and the empty library they go into.
fn card(scratch: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (card, root) = (scratch.join("card"), scratch.join("library"));
    std::fs::create_dir(&card).unwrap();
    std::fs::create_dir(&root).unwrap();
    // EXIF from a Canon EOS R6 that says 2025-08-03 06:43:56.
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../core/tests/fixtures/IMG_0104.JPG"
    );
    std::fs::copy(fixture, card.join("a.jpg")).unwrap();
    std::fs::write(card.join("a.jpg.xmp"), "a's sidecar").unwrap();
    std::fs::write(card.join("b.png"), "b").unwrap();
    for name in ["a.jpg", "b.png"] {
        let file = std::fs::File::options().write(true).open(card.join(name));
        let taken = SystemTime::UNIX_EPOCH + Duration::from_millis(1_754_200_000_250);
        file.unwrap().set_modified(taken).unwrap();
    }
    (card, root)
}

const TEMPLATE: &str = "{year}/{year}-{month}/{name}";

/// What importing `card` by [`TEMPLATE`] into `library` does, and which it copies.
fn imported(card: &Path, library: &DavLibrary) -> (import::Plan, import::Report) {
    imported_by(TEMPLATE, card, library)
}

fn imported_by(
    template: &str,
    card: &Path,
    library: &DavLibrary,
) -> (import::Plan, import::Report) {
    let scan = import::Scan::read(card).unwrap();
    let there = library.import_list(&scan, template).unwrap();
    let plan = scan.plan_elsewhere(template, there).unwrap();
    let send = |item: &import::Item, copied: &mut dyn FnMut(u64) -> bool| {
        library.import(item, copied).map_err(to_core)
    };
    let ran = import::run_by(&plan, send, |_, _| {}, &false.into());
    (plan, ran)
}

/// An import makes its folders and lands each photo whole beside its sidecar, sent by its length.
/// A second skips what Nextcloud keeps the mtime of, and on a plain server the photo whose EXIF
/// the walk has read.
#[test]
fn an_import_lands_on_the_server_and_a_second_skips_what_is_there() {
    for nextcloud in [true, false] {
        let scratch = tempfile::tempdir_in("/tmp").unwrap();
        let (card, root) = card(scratch.path());
        let dav = Dav::start(&root, nextcloud);
        dav.slow(Duration::from_millis(5));
        let cache = scratch.path().join("cache");
        let (library, events) =
            DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
        wait(&events, |e| *e == Event::Walked);
        dav.forget();
        let (plan, ran) = imported(&card, &library);
        assert_eq!((plan.copies, ran.copied, ran.failed), (2, 2, Vec::new()));
        let day = root.join("2025/2025-08");
        assert_eq!(names(&day), ["a.jpg", "a.jpg.xmp", "b.png"]);
        for name in names(&day) {
            let sent = std::fs::read(card.join(&name)).unwrap();
            assert_eq!(std::fs::read(day.join(&name)).unwrap(), sent, "{name}");
        }
        let made = dav
            .requests()
            .iter()
            .filter(|r| r.method == "MKCOL")
            .count();
        assert_eq!(made, 2, "each folder is made once");
        for put in dav.requests().iter().filter(|r| r.method == "PUT") {
            assert!(
                put.header("content-length").is_some() && put.header("transfer-encoding").is_none()
            );
        }

        library.walk_soon();
        wait(&events, |e| *e == Event::Walked);
        assert_eq!(
            library
                .photos("2025/2025-08", &Query::default())
                .unwrap()
                .len(),
            2
        );
        let (plan, _) = imported(&card, &library);
        let duplicates = if nextcloud { 2 } else { 1 };
        assert_eq!((plan.duplicates, plan.copies), (duplicates, 0));
    }
}

/// The shots of a burst, alike in second, size and mtime, that come one by one under a template
/// without the name, each gone from the card before the next. Every one is sent once, and found
/// there again, whether the walk has read it or not.
#[test]
fn a_burst_sent_shot_by_shot_arrives_whole_and_once() {
    for (kind, walked) in [("JPG", true), ("JPG", false), ("ARW", true), ("ARW", false)] {
        let scratch = tempfile::tempdir_in("/tmp").unwrap();
        let (card, root) = (scratch.path().join("card"), scratch.path().join("library"));
        std::fs::create_dir(&card).unwrap();
        std::fs::create_dir(&root).unwrap();
        let dav = Dav::start(&root, true);
        let cache = scratch.path().join("cache");
        let (library, events) =
            DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
        wait(&events, |e| *e == Event::Walked);
        for fraction in ["100", "200", "300"] {
            let mut bytes = camera_jpeg(&image::RgbImage::new(16, 16), fraction);
            if kind == "ARW" {
                // The TIFF its EXIF is, longer than a walk reads of a file at first.
                let tiff = bytes.windows(6).position(|w| w == b"Exif\0\0").unwrap() + 6;
                bytes.drain(..tiff);
                bytes.resize(200 << 10, 0);
            }
            let photo = card.join(format!("{fraction}.{kind}"));
            std::fs::write(&photo, bytes).unwrap();
            let file = std::fs::File::options().write(true).open(&photo).unwrap();
            let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_754_200_000);
            file.set_modified(written).unwrap();
            for sent in [1, 0] {
                let (plan, ran) = imported_by("{hour}{minute}{second}", &card, &library);
                let did = (ran.copied, plan.duplicates);
                assert_eq!(did, (sent, 1 - sent), "{fraction}.{kind}, walked {walked}");
                if walked && sent == 1 {
                    library.walk_soon();
                    wait(&events, |e| *e == Event::Walked);
                }
            }
            std::fs::remove_file(&photo).unwrap();
        }
        assert_eq!(names(&root).len(), 3);
    }
}

/// An import whose link breaks off at any of its writes, carried out or not, or midway through the
/// photo, leaves the photo whole beside its sidecar or nothing once the next walk finds the server
/// again, and the import after it goes by its own name.
#[test]
fn an_import_cut_short_at_any_write_leaves_a_whole_photo_or_none() {
    for nextcloud in [true, false] {
        // The two folders, the photo, its sidecar and its name.
        let writes = 5;
        let cuts = (1..=writes).flat_map(|n| [Some((n, false)), Some((n, true))]);
        for cut in cuts.chain([None]) {
            let scratch = tempfile::tempdir_in("/tmp").unwrap();
            let (card, root) = card(scratch.path());
            std::fs::remove_file(card.join("b.png")).unwrap();
            let dav = Dav::start(&root, nextcloud);
            let cache = scratch.path().join("cache");
            let (library, events) =
                DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
            wait(&events, |e| *e == Event::Walked);
            match cut {
                Some(_) => dav.sever(cut),
                None => dav.cut_upload(1000),
            }
            let (_, ran) = imported(&card, &library);
            assert_eq!((ran.copied, ran.failed.len()), (0, 1), "cut at {cut:?}");
            dav.sever(None);
            library.walk().unwrap();
            let day = root.join("2025/2025-08");
            let whole = ["a.jpg", "a.jpg.xmp"];
            let held = if day.exists() {
                names(&day)
            } else {
                Vec::new()
            };
            match cut == Some((writes, true)) {
                true => assert_eq!(held, whole),
                false => assert!(held.is_empty(), "cut at {cut:?}, {nextcloud}: {held:?}"),
            }
            library.walk().unwrap();
            imported(&card, &library);
            assert_eq!(names(&day), whole, "cut at {cut:?}, {nextcloud}");
        }
    }
}

/// A name taken since the plan is refused and what holds it stays, a stopped upload leaves nothing,
/// and a walk removes what one of a window long gone left.
#[test]
fn an_import_never_replaces_and_takes_back_what_it_sent() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let (card, root) = card(scratch.path());
    let dav = Dav::start(&root, true);
    let cache = scratch.path().join("cache");
    let (library, events) =
        DavLibrary::open_with(&dav.url, "test", "secret", &cache, HOUR).unwrap();
    wait(&events, |e| *e == Event::Walked);
    let scan = import::Scan::read(&card).unwrap();
    let plan = scan.plan_elsewhere(TEMPLATE, Vec::new()).unwrap();
    let photo = plan
        .files
        .iter()
        .find(|item| item.sidecar.is_some())
        .unwrap();
    let day = root.join("2025/2025-08");
    std::fs::create_dir_all(&day).unwrap();
    for taken in ["a.jpg", "a.jpg.xmp"] {
        std::fs::write(day.join(taken), "another's").unwrap();
        let refused = library.import(photo, &mut |_| true).unwrap_err();
        let name = format!("2025/2025-08/{taken}");
        assert_eq!(refused, violetear_core::Error::Exists(name).into());
        assert_eq!(names(&day), [taken]);
        assert_eq!(std::fs::read(day.join(taken)).unwrap(), b"another's");
        std::fs::remove_file(day.join(taken)).unwrap();
    }
    let stopped = library.import(photo, &mut |_| false).unwrap_err();
    assert_eq!(stopped, violetear_core::Error::Cancelled.into());
    assert_eq!(names(&day), [""; 0]);

    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.unwrap().as_secs();
    let [old, new] = [now - 90_000, now - 60].map(|s| format!(".violetear-import-{s}-0.jpg"));
    std::fs::write(day.join(&old), "half").unwrap();
    std::fs::write(day.join(&new), "half").unwrap();
    library.walk().unwrap();
    assert_eq!(names(&day), [new]);
    let listed = library.photos("2025/2025-08", &Query::default()).unwrap();
    assert_eq!(listed.len(), 0, "one on its way is no photo yet");
}

/// The names in `dir`, hidden ones too, in order.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = (std::fs::read_dir(dir).unwrap())
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

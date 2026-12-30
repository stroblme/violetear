//! A remote library in one process: the server's handler on pipes, as ssh carries it, and the
//! bytes fetched by a local `sh` in place of ssh, on a generated library in a temp dir.

use violetear_core::import::{self, Item, Scan};
use violetear_core::testing::{generate, wait};
use violetear_core::{Coming, Event, Flag, Gps, Label, Meta, Query, sidecar};

use crate::remote::RemoteLibrary;
use crate::rpc::{self, Hello};
use crate::ssh;
use crate::transfer::{self, Cache};

#[test]
fn a_library_is_read_rated_and_fetched_over_the_wire() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let at = |rel: &str| scratch.path().join(rel);
    let root = at("library");
    if !generate(&root) {
        return;
    }

    // to_server: the client writes and the server reads, to_client the other way round.
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, server_out) = std::io::pipe().unwrap();
    let (served, index, thumbs) = (root.clone(), at("index"), at("thumbnails"));
    let server = std::thread::spawn(move || {
        rpc::serve_with(
            &served,
            &index,
            &thumbs,
            server_in,
            server_out,
            rpc::SILENCE,
        )
    });
    // Each fetch runs `sh -c`, which counts it in `cats` before it runs the `cat`.
    let cats = at("cats");
    let count = format!(
        "echo >> {}; eval \"$0\"",
        ssh::quote(&cats.to_string_lossy())
    );
    let shell = ["sh", "-c", &count].map(String::from).to_vec();
    let cache = Cache::open(at("remote"), transfer::LIMIT).unwrap();
    let (library, events) = RemoteLibrary::over(
        Box::new(client_out),
        Box::new(client_in),
        None,
        shell,
        cache,
        "lost".to_string(),
    )
    .unwrap();
    assert_eq!(library.root(), root.canonicalize().unwrap());
    wait(&events, |e| *e == Event::Walked);

    assert!(
        library
            .folders()
            .unwrap()
            .contains(&"2025/2025-08 Alps".to_string())
    );
    let canons = library
        .photos_under("", &Query::parse("camera:canon"))
        .unwrap();
    assert!(!canons.is_empty() && canons.iter().all(|p| p.exif.make == "Canon"));
    // Looked up by its path, beside one that is not there.
    let asked = [canons[0].rel.clone(), "2025/gone.JPG".to_string()];
    assert_eq!(library.photos_at(&asked).unwrap(), canons[..1]);
    let rels: Vec<String> = canons.into_iter().map(|p| p.rel).collect();
    assert_eq!(library.rels(&Query::parse("camera:canon")).unwrap(), rels);
    let counted = |gap: Option<std::time::Duration>| -> u32 {
        let timeline = library.timeline("", &Query::default(), gap).unwrap();
        timeline.days.iter().map(|(_, count)| count).sum()
    };
    let stacked = counted(Some(std::time::Duration::from_secs(1)));
    assert!(0 < stacked && stacked < counted(None));
    assert!(!library.located("", &Query::default()).unwrap().is_empty());
    library.unanalysed().unwrap();
    // The analysis pass's answers cross the wire too, whatever it has measured so far.
    library.similar(10, &Query::default()).unwrap();
    let limits = violetear_core::quality::Thresholds::default();
    (library.quality_suspects("", &Query::default(), &limits)).unwrap();

    // A rating written on the host reads back from its sidecar there, beside the digiKam label
    // the generator wrote.
    let (folder, rel) = ("2026/2026-01 Family", "2026/2026-01 Family/IMG_0302.JPG");
    let photo = (library
        .photos(folder, &Query::default())
        .unwrap()
        .into_iter())
    .find(|p| p.rel == rel)
    .unwrap();
    let meta = Meta {
        rating: Some(4),
        ..photo.meta
    };
    library.set_meta(rel, &meta).unwrap();
    let written = sidecar::read(&root.join(rel)).unwrap();
    assert_eq!(
        (written.rating, written.label),
        (Some(4), Some(Label::Yellow))
    );
    let tags = library.tags().unwrap();
    assert!(tags.contains(&"places/spain/coast".into()), "{tags:?}");
    let rated = library.photos_under("", &Query::parse("rating:4")).unwrap();
    assert!(
        rated
            .iter()
            .any(|p| p.rel == rel && p.meta.flag == Flag::None)
    );

    // A second fetch of either is a hit, while a file that changed on the host is fetched again.
    let fetched = || std::fs::read_to_string(&cats).map_or(0, |s| s.lines().count());
    let thumb = library.thumbnail(rel, 256).unwrap();
    assert!(std::fs::read(&thumb).unwrap().starts_with(b"\x89PNG"));
    assert_eq!(
        (library.thumbnail(rel, 256).unwrap(), fetched()),
        (thumb, 1)
    );
    let (copy, etag) = library.read(rel).unwrap();
    assert_eq!(
        std::fs::read(&copy).unwrap(),
        std::fs::read(root.join(rel)).unwrap()
    );
    assert_eq!(
        (library.read(rel).unwrap(), fetched()),
        ((copy.clone(), etag), 2)
    );
    let other = "2025/2025-08 Alps/notes.jpg";
    std::fs::copy(root.join(rel), root.join(other)).unwrap();
    assert_ne!(library.read(other).unwrap().0, copy);
    assert_eq!(fetched(), 3);

    // The host's watcher saw the copy land, and its news crossed the wire.
    wait(&events, |e| *e == Event::Changed(other.to_string()));
    assert!(library.read("../outside").is_err());

    // A batch of thumbnails comes in at most a session a thumbnail the host makes, a second
    // batch in none, and a photo that has none fails alone. Once the host has made them all, a
    // batch the cache lacks comes in one session.
    let mut batch: Vec<String> = (library.photos("2025/2025-08 Alps", &Query::default()))
        .unwrap()
        .into_iter()
        .map(|p| p.rel)
        .filter(|rel| rel.ends_with(".JPG"))
        .collect();
    assert!(batch.len() >= 2);
    batch.push("2025/missing.jpg".to_string());
    let made = std::sync::Mutex::new(Vec::new());
    library.thumbnails(
        &batch,
        256,
        |_| true,
        |rel, png| made.lock().unwrap().push((rel.to_string(), png)),
    );
    let made = made.into_inner().unwrap();
    assert_eq!(made.len(), batch.len());
    for (rel, png) in &made {
        match png {
            Ok(png) => assert!(std::fs::read(png).unwrap().starts_with(b"\x89PNG")),
            Err(_) => assert_eq!(rel, "2025/missing.jpg"),
        }
    }
    let after = fetched();
    assert!(after > 3 && after < 3 + batch.len());
    library.thumbnails(&batch, 256, |_| true, |_, _| ());
    assert_eq!(fetched(), after);
    for copy in std::fs::read_dir(at("remote")).unwrap() {
        std::fs::remove_file(copy.unwrap().path()).unwrap();
    }
    // A batch no longer wanted copies nothing, each photo the host made coming back cancelled.
    let cancelled = std::sync::atomic::AtomicUsize::new(0);
    library.thumbnails(
        &batch,
        256,
        |_| false,
        |_, png| {
            if let Err(crate::Error::Core(violetear_core::Error::Cancelled)) = png {
                cancelled.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        },
    );
    assert_eq!(
        (fetched(), cancelled.into_inner()),
        (after, batch.len() - 1)
    );
    library.thumbnails(&batch, 256, |_| true, |_, _| ());
    assert_eq!(fetched(), after + 1);

    // A RAW the host holds a smaller thumbnail of ends at the size asked for.
    let raw = "2025/2025-08 Alps/IMG_0106.DNG".to_string();
    let jpeg = std::fs::read(root.join("2025/2025-08 Alps/IMG_0106.JPG")).unwrap();
    let dng = violetear_core::testing::dng(&jpeg, 1, "2025:08:03 06:43:56");
    std::fs::write(root.join(&raw), dng).unwrap();
    let width = |png: crate::Result<std::path::PathBuf>| {
        let png = std::fs::read(png.unwrap()).unwrap();
        u32::from_be_bytes(png[16..20].try_into().unwrap())
    };
    assert_eq!(width(library.thumbnail(&raw, 256)), 256);
    let last = std::sync::Mutex::new(0);
    let told = |_: &str, png| *last.lock().unwrap() = width(png);
    library.thumbnails(&[raw], 512, |_| true, told);
    assert_eq!(last.into_inner().unwrap(), 512);

    // The duplicates are found on the host, the copy beside its photo among them.
    let groups = library.duplicates().unwrap();
    assert!(
        groups
            .iter()
            .any(|g| g.contains(&rel.to_string()) && g.contains(&other.to_string()))
    );

    // The places of a run cross in one call and lie in the host's sidecars after it, a photo with a
    // place of its own keeping that one and a path out of the library failing alone.
    let at = |lat| {
        Some(Gps {
            lat,
            lon: 8.0,
            ele: None,
        })
    };
    let unplaced = "2026/2026-01 Family/PXL_20260101_150300000.mp4";
    let run = [
        (rel.to_string(), at(46.5)),
        ("../outside.jpg".to_string(), at(46.5)),
        (unplaced.to_string(), at(46.25)),
        (
            library.located("", &Query::default()).unwrap()[0].0.clone(),
            at(1.0),
        ),
    ];
    let (written, failed) = library.geotag(&run, false).unwrap();
    assert_eq!(written, [rel, unplaced]);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].0, "../outside.jpg");
    let place = |rel: &str| sidecar::read(&root.join(rel)).unwrap().gps;
    assert_eq!([place(rel), place(unplaced)], [at(46.5), at(46.25)]);

    // A rename is planned and run on the host, and the plan its report gives runs it back, while
    // a path out of the library is refused.
    let photo = "2025/2025-03 Lisbon/DSCF0004.JPG";
    let plan = library
        .rename_plan(&[photo.to_string()], "{name}-r")
        .unwrap();
    assert!(plan.conflicts.is_empty());
    let report = library.rename(&plan).unwrap();
    let renamed = "2025/2025-03 Lisbon/DSCF0004-r.JPG";
    assert!(root.join(renamed).exists() && !root.join(photo).exists());
    library.rename(&report.undo).unwrap();
    assert!(root.join(photo).exists() && !root.join(renamed).exists());
    let outside = ["../outside.jpg".to_string()];
    assert!(library.rename_plan(&outside, "{name}").is_err());

    // A delete takes the photo and its sidecar on the host for good, and the host's watcher tells
    // the window, while a path out of the library is refused whole.
    let gone = "2025/2025-03 Lisbon/DSCF0002.JPG";
    let done = library.delete(&[gone.to_string()]).unwrap();
    let said: Vec<(&str, bool)> = (done.iter())
        .map(|(rel, deleted)| (rel.as_str(), deleted.is_ok()))
        .collect();
    assert_eq!(said, [(gone, true), (&*format!("{gone}.xmp"), true)]);
    assert!(!root.join(gone).exists());
    wait(&events, |e| *e == Event::Removed(gone.to_string()));
    assert!(library.delete(&["../outside".to_string()]).is_err());

    drop(library);
    server.join().unwrap().unwrap();
}

/// A rename a kill stopped on its way on the host is put back as the server next opens the
/// library, and the window hears how many photos went back.
#[test]
fn a_rename_stopped_on_the_host_is_put_back_as_its_server_opens() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = scratch.path().join("library");
    std::fs::create_dir(&root).unwrap();
    // Parked by a run whose process has gone, a pid above the kernel's largest, whose journal
    // names no machine, as one from before the machine was kept.
    std::fs::write(root.join(".violetear-rename-7-0-0"), "a").unwrap();
    let journal = "4194304\x000\x000\x000\x000\x00a.jpg\x00b.jpg";
    std::fs::write(root.join(".violetear-rename-7-0.journal"), journal).unwrap();
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, server_out) = std::io::pipe().unwrap();
    let (served, cache) = (root.clone(), scratch.path().join("cache"));
    let server = std::thread::spawn(move || {
        rpc::serve_with(&served, &cache, &cache, server_in, server_out, rpc::SILENCE)
    });
    let copies = Cache::open(scratch.path().join("remote"), transfer::LIMIT).unwrap();
    let shell = ["sh", "-c"].map(String::from).to_vec();
    let (client, input) = (Box::new(client_out), Box::new(client_in));
    let (library, events) =
        RemoteLibrary::over(client, input, None, shell, copies, "lost".to_string()).unwrap();
    wait(&events, |e| *e == Event::PutBack(1));
    assert_eq!(std::fs::read_to_string(root.join("a.jpg")).unwrap(), "a");
    drop(library);
    server.join().unwrap().unwrap();
}

/// An import lands each photo with its sidecars on the host under its name, in the mtime it had,
/// and a second skips it. One stopped, cut short on its way or whose name or a sidecar's is taken
/// leaves nothing there and what was there as it was, nor does a server that ends meanwhile.
#[test]
fn an_import_lands_whole_on_the_host_or_not_at_all() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let at = |rel: &str| scratch.path().join(rel);
    let (root, card) = (at("library"), at("card"));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&card).unwrap();
    // Of a few chunks, so one can be stopped between them.
    let bytes: Vec<u8> = (0..600_000u32).map(|i| (i / 7) as u8).collect();
    std::fs::write(card.join("a.jpg"), &bytes).unwrap();
    std::fs::write(card.join("a.jpg.xmp"), b"<x/>").unwrap();
    std::fs::write(card.join("b.png"), b"b").unwrap();
    let taken = std::time::SystemTime::UNIX_EPOCH
        + std::time::Duration::from_nanos(1_750_000_000_123_456_789);
    for name in ["a.jpg", "b.png"] {
        let file = std::fs::File::options().write(true).open(card.join(name));
        file.unwrap().set_modified(taken).unwrap();
    }

    let serve = || {
        let (server_in, client_out) = std::io::pipe().unwrap();
        let (client_in, server_out) = std::io::pipe().unwrap();
        let (served, cache) = (root.clone(), at("cache"));
        let server = std::thread::spawn(move || {
            rpc::serve_with(&served, &cache, &cache, server_in, server_out, rpc::SILENCE)
        });
        (Box::new(client_out), Box::new(client_in), server)
    };
    let (client, input, server) = serve();
    // While `cut` is there, a thousand bytes alone get through.
    let cut = at("cut");
    let through = format!(
        "if [ -e {} ]; then {{ head -c 1000; cat > /dev/null; }} | eval \"$0\"; else eval \"$0\"; fi",
        ssh::quote(&cut.to_string_lossy())
    );
    let shell = ["sh", "-c", &through].map(String::from).to_vec();
    let copies = Cache::open(at("remote"), transfer::LIMIT).unwrap();
    let (library, _events) =
        RemoteLibrary::over(client, input, None, shell, copies, "lost".to_string()).unwrap();

    let template = "{year}/{name}";
    let scan = Scan::read(&card).unwrap();
    let plan = || {
        let there = library
            .import_list(&scan.folders(template).unwrap())
            .unwrap();
        scan.plan_elsewhere(template, there).unwrap()
    };
    let first = plan();
    let send = |item: &Item, copied: &mut dyn FnMut(u64) -> bool| {
        library.import(item, copied).map_err(crate::to_core)
    };
    let told = std::sync::atomic::AtomicU64::new(0);
    let told_of = |done, _| _ = told.fetch_max(done, std::sync::atomic::Ordering::Relaxed);
    let report = import::run_by(&first, send, told_of, &false.into());
    assert_eq!((report.copied, report.failed.len()), (2, 0));
    assert_eq!(told.into_inner(), first.bytes, "the sidecar is left out");
    let year = root.join("2025");
    let held = || {
        let mut names: Vec<String> = (std::fs::read_dir(&year).unwrap())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(held(), ["a.jpg", "a.jpg.xmp", "b.png"]);
    assert_eq!(std::fs::read(year.join("a.jpg")).unwrap(), bytes);
    assert_eq!(std::fs::read(year.join("a.jpg.xmp")).unwrap(), b"<x/>");
    let mtime = std::fs::metadata(year.join("a.jpg")).unwrap().modified();
    assert_eq!(mtime.unwrap(), taken);
    let second = plan();
    assert_eq!((second.copies + second.suffixed, second.duplicates), (0, 2));

    // A name taken since the plan.
    let photo = first.files.iter().find(|i| i.sidecar.is_some()).unwrap();
    std::fs::write(year.join("a.jpg"), b"another").unwrap();
    let refused = |copied: &mut dyn FnMut(u64) -> bool| library.import(photo, copied).unwrap_err();
    let exists =
        |why: crate::Error| matches!(why, crate::Error::Core(violetear_core::Error::Exists(_)));
    std::fs::remove_file(year.join("a.jpg.xmp")).unwrap();
    assert!(exists(refused(&mut |_| true)));
    assert_eq!(std::fs::read(year.join("a.jpg")).unwrap(), b"another");
    assert_eq!(held(), ["a.jpg", "b.png"], "its sidecar went again");
    std::fs::remove_file(year.join("a.jpg")).unwrap();
    std::fs::write(year.join("a.jpg.xmp"), b"kept").unwrap();
    assert!(exists(refused(&mut |_| true)));
    assert_eq!(held(), ["a.jpg.xmp", "b.png"]);
    assert_eq!(std::fs::read(year.join("a.jpg.xmp")).unwrap(), b"kept");
    std::fs::remove_file(year.join("a.jpg.xmp")).unwrap();

    let stopped = refused(&mut |_| false);
    assert_eq!(stopped, violetear_core::Error::Cancelled.into());
    std::fs::write(&cut, b"").unwrap();
    let short = refused(&mut |_| true).to_string();
    assert!(short.ends_with("1000 of 600004 bytes arrived"), "{short}");
    assert_eq!(held(), ["b.png"]);
    drop(library);
    server.join().unwrap().unwrap();

    let (client, input, server) = serve();
    let (events, _heard) = std::sync::mpsc::channel();
    let client = rpc::Client::new(client, input, events, String::new());
    let call =
        |rel: &str| client.call::<std::path::PathBuf>("import_open", serde_json::json!([rel]));
    let arriving = call("2025/a.jpg").unwrap();
    assert!(arriving.exists() && held().len() == 2);
    assert!(call("../a.jpg").is_err());
    client.close();
    server.join().unwrap().unwrap();
    assert_eq!(held(), ["b.png"]);
}

/// A server that cannot open its library says why in the answer to the window's `hello`.
#[test]
fn a_root_the_host_cannot_open_is_refused_with_its_reason() {
    let scratch = tempfile::tempdir().unwrap();
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, server_out) = std::io::pipe().unwrap();
    let missing = scratch.path().join("missing");
    let (served, cache) = (missing.clone(), scratch.path().join("cache"));
    let server = std::thread::spawn(move || {
        rpc::serve_with(&served, &cache, &cache, server_in, server_out, rpc::SILENCE)
    });
    let (events, _heard) = std::sync::mpsc::channel();
    let client = rpc::Client::new(
        Box::new(client_out),
        Box::new(client_in),
        events,
        String::new(),
    );
    let refused = client
        .call::<Hello>("hello", serde_json::json!([]))
        .unwrap_err();
    let why = format!("{} does not exist", missing.display());
    assert_eq!(refused, crate::Error::Refused(why));
    assert!(server.join().unwrap().is_err());
}

/// Every field of a photo, the zone among them, comes back off the wire as it went.
#[test]
fn a_photo_crosses_the_wire_whole() {
    let mut photo: violetear_core::Photo = serde_json::from_value(serde_json::json!({
        "rel": "a/b.jpg", "kind": "Image", "size": 1, "mtime_ns": 2,
        "exif": {"taken": "2026-05-01T06:15:00", "zone": 7200, "make": "Canon", "model": "R6",
                 "lens": "", "copyright": "d", "focal_mm": 24.0, "aperture": 4.0,
                 "exposure_s": 0.004, "iso": 100, "gps": [46.123456789, 7.1],
                 "orientation": 6, "width": 600, "height": 400},
        "meta": {"rating": 3, "flag": "Pick", "label": "Red", "tags": ["a/b"], "caption": "c",
                 "title": "t", "copyright": "e", "gps": {"lat": 0.1, "lon": 0.2, "ele": null}},
    }))
    .unwrap();
    photo.exif.gps = Some((46.0 + 1.0 / 3.0, 7.0 + 0.1));
    let back = serde_json::to_string(&photo).unwrap();
    assert_eq!(
        serde_json::from_str::<violetear_core::Photo>(&back).unwrap(),
        photo
    );
    assert_eq!(photo.exif.zone.map(|z| z.local_minus_utc()), Some(7200));
    let query = Query::parse("rating:>=4 taken:2026-05 -flag:reject tag:a beach");
    let back = serde_json::to_string(&query).unwrap();
    assert_eq!(serde_json::from_str::<Query>(&back).unwrap(), query);
}

/// A list longer than a part comes as lines of its own, which the client reads back whole, so a
/// large answer never holds the link's other lines up behind it all the way.
#[test]
fn a_long_answer_comes_in_parts_and_reads_whole() {
    use std::io::{BufRead, Write};
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, mut server_out) = std::io::pipe().unwrap();
    let server = std::thread::spawn(move || {
        for line in std::io::BufReader::new(server_in).lines() {
            let msg: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            // The client's ping comes first, without an id.
            if let Some(id) = msg.get("id") {
                let lines =
                    rpc::answer_lines(id, Ok(serde_json::json!((0..2500).collect::<Vec<u32>>())));
                for line in &lines {
                    server_out.write_all(line).unwrap();
                }
                return lines.len();
            }
        }
        0
    });
    let (events, _heard) = std::sync::mpsc::channel();
    let client = rpc::Client::new(
        Box::new(client_out),
        Box::new(client_in),
        events,
        String::new(),
    );
    let answer: Vec<u32> = client.call("photos_under", serde_json::json!([])).unwrap();
    assert_eq!(answer, (0..2500).collect::<Vec<u32>>());
    assert_eq!(server.join().unwrap(), 2500usize.div_ceil(rpc::PART));
}

/// A call that works for long sends empty parts meanwhile, so the client hears that the host is busy,
/// and they leave the answer as it is, a list or none.
#[test]
fn a_long_call_keeps_the_link_talking_until_it_answers() {
    use std::io::{BufRead, Write};
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, server_out) = std::io::pipe().unwrap();
    let server = std::thread::spawn(move || {
        let send = |line: Vec<u8>| (&server_out).write_all(&line).unwrap();
        for line in std::io::BufReader::new(server_in).lines() {
            let msg: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            let Some(id) = msg.get("id") else { continue };
            let (tell, told) = std::sync::mpsc::channel();
            let part = |items: Vec<serde_json::Value>| {
                tell.send(items.len()).unwrap();
                send(rpc::part_line(id, items));
            };
            // It works until it has seen two of them.
            let answer = rpc::busy_every(std::time::Duration::from_millis(1), &part, || {
                for _ in 0..2 {
                    let empty = told.recv_timeout(std::time::Duration::from_secs(30));
                    assert_eq!(empty, Ok(0), "no empty part came as the call worked");
                }
                msg["params"].clone()
            });
            rpc::answer_lines(id, Ok(answer)).into_iter().for_each(send);
        }
    });
    let (events, _heard) = std::sync::mpsc::channel();
    let client = rpc::Client::new(
        Box::new(client_out),
        Box::new(client_in),
        events,
        String::new(),
    );
    for answer in [serde_json::json!([1, 2]), serde_json::json!({"photos": 3})] {
        let got: serde_json::Value = client.call("duplicates", answer.clone()).unwrap();
        assert_eq!(got, answer);
    }
    drop(client);
    server.join().unwrap();
}

/// What the host's events say is coming goes photo by photo as each lands, starts anew with the
/// next walk and goes whole with one cut short, before the window hears of any of it.
#[test]
fn what_a_host_says_is_coming_goes_as_it_lands() {
    use std::io::Write;
    let (_server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, mut server_out) = std::io::pipe().unwrap();
    let (events, heard) = std::sync::mpsc::channel();
    let client = rpc::Client::new(
        Box::new(client_out),
        Box::new(client_in),
        events,
        String::new(),
    );
    let coming = |rels: &str| {
        rels.split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let landed = |rel: &str| Event::Changed(rel.to_string());
    for (event, photos, listed) in [
        (Event::Coming(coming("a b")), "a b", 2),
        (Event::Coming(coming("c")), "a b c", 3),
        (landed("a"), "b c", 3),
        (landed("rated-meanwhile"), "b c", 3),
        (landed("b"), "c", 3),
        (landed("c"), "", 3),
        (Event::Coming(coming("d")), "d", 1),
        (Event::Coming(coming("")), "", 0),
    ] {
        let note = serde_json::json!({"jsonrpc": "2.0", "method": "event", "params": event});
        writeln!(server_out, "{note}").unwrap();
        assert_eq!(heard.recv().unwrap(), event);
        let photos = coming(photos);
        assert_eq!(client.coming(), Coming { photos, listed });
    }
}

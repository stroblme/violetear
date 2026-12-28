use super::*;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use violetear_camera::Fake;
use violetear_camera::ftp::upload;

/// Its EXIF says 2025-08-03 06:43:56.
const PHOTO: &[u8] = include_bytes!("../../core/tests/fixtures/IMG_0104.JPG");
const RAW: &[u8] = &[0x49; 3000];
const PASSWORD: &str = "k3m9xq2p7w";

/// The names of the files in `folder`, the hidden ones too.
fn names(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).unwrap().flatten();
    let mut names: Vec<String> = entries
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A receiver for `folder` with where a camera reaches it.
fn receiver(folder: &Path) -> (Receiver, SocketAddr) {
    let receiver = Receiver::start(0, PASSWORD, photo, folder).unwrap();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, receiver.port));
    (receiver, addr)
}

/// Send `files` to `addr`, each of which it has to receive.
fn send(addr: SocketAddr, files: &[(&str, &[u8])]) {
    let ended = upload(addr, PASSWORD, files, Duration::ZERO).unwrap();
    assert!(ended.iter().all(|e| e.starts_with("226")), "{ended:?}");
}

/// Land what `receiver` holds in `folder` by `template` as its switch goes off, and answer what it
/// told.
fn finish(receiver: Receiver, folder: &Path, template: &str) -> Vec<News> {
    let told = Mutex::new(Vec::new());
    let (_, asked) = mpsc::channel();
    let say = |news| lock(&told).push(news);
    let landing = Landing::new(folder.to_path_buf(), template.to_string());
    take(receiver, landing, &asked, &say);
    told.into_inner().unwrap()
}

#[test]
fn a_pair_received_as_the_app_ended_lands_at_the_receivers_next_start() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path();
    let (first, addr) = receiver(folder);
    send(addr, &[("DSC00001.JPG", PHOTO), ("DSC00001.ARW", RAW)]);
    drop(first);
    let left = names(folder);
    assert!(left.len() == 2 && left.iter().all(|name| name.starts_with('.')));

    let (next, _) = receiver(folder);
    finish(next, folder, "{year}_{name}");
    assert_eq!(names(folder), ["2025_DSC00001.ARW", "2025_DSC00001.JPG"]);
    let landed = |name: &str| std::fs::read(folder.join(name)).unwrap();
    assert!(landed("2025_DSC00001.JPG") == PHOTO && landed("2025_DSC00001.ARW") == RAW);
}

/// As a library opens, a photo that is still coming in being none of them.
#[test]
fn uploads_left_in_a_folder_land_with_no_receiver_and_stay_where_they_cannot() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path();
    let (receiver, addr) = receiver(folder);
    let pair = [("DSC00001.JPG", PHOTO), ("DSC00001.ARW", RAW)];
    send(addr, &pair);
    send(addr, &[("DSC00002.JPG", b"alone")]);
    drop(receiver);
    for name in [".violetear-abcdef", "taken"] {
        std::fs::write(folder.join(name), "").unwrap();
    }
    let land = |template: &str| {
        let told = Mutex::new(Vec::new());
        let say = |news| lock(&told).push(news);
        land_left(folder.to_path_buf(), template.into(), |_| false, &say);
        told.into_inner().unwrap()
    };
    let before = names(folder);
    let told = land("taken/{name}");
    assert!(matches!(&told[..], [News::Waiting(now)] if now.shots == 2));
    assert_eq!(names(folder), before);

    let told = land("{name}");
    let landed = |news: &&News| matches!(news, News::Landed(_));
    assert_eq!(told.iter().filter(landed).count(), 2);
    let landed = ["DSC00001.ARW", "DSC00001.JPG", "DSC00002.JPG"];
    assert_eq!(names(folder)[1..4], landed);
    assert_eq!(
        [&names(folder)[0], &names(folder)[4]],
        [".violetear-abcdef", "taken"]
    );
    assert!(land("{name}").is_empty(), "nothing is left to tell of");
}

/// Sony names its HEIF `.HIF`, which pairs with the RAW of its shot as a JPEG does.
#[test]
fn a_raw_and_its_hif_received_land_as_a_pair() {
    let tmp = tempfile::tempdir().unwrap();
    let (receiver, addr) = receiver(tmp.path());
    send(addr, &[("DSC00001.HIF", b"heif"), ("DSC00001.ARW", RAW)]);
    let told = finish(receiver, tmp.path(), "{seq}_{name}");
    let pairs = told.iter().filter(|news| matches!(news, News::Landed(_)));
    assert_eq!(pairs.count(), 1, "one shot of two files");
    assert_eq!(names(tmp.path()), ["1_DSC00001.ARW", "1_DSC00001.HIF"]);
}

/// The camera sends a file again where its link dropped before the answer, alone or with the RAW
/// that had not followed yet, and its counter starts again at 9999.
#[test]
fn a_file_sent_again_lands_once_and_another_photo_of_its_name_beside_it() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path();
    let land = |files: &[(&str, &[u8])]| {
        let (receiver, addr) = receiver(folder);
        send(addr, files);
        let told = finish(receiver, folder, "{name}");
        let landed = |news: &&News| matches!(news, News::Landed(_));
        (told.iter().filter(landed).count(), names(folder))
    };
    let (jpeg, raw) = (("DSC00001.JPG", PHOTO), ("DSC00001.ARW", RAW));
    let pair = ["DSC00001.ARW", "DSC00001.JPG"].map(String::from);
    assert_eq!(land(&[jpeg]), (1, pair[1..].to_vec()));
    assert_eq!(land(&[jpeg, raw]), (1, pair.to_vec()));
    assert_eq!(land(&[jpeg, raw]), (0, pair.to_vec()));
    let (landed, names) = land(&[("DSC00001.JPG", b"another photo")]);
    assert_eq!((landed, &*names[0]), (1, "DSC00001-1.JPG"));
    assert_eq!(names[1..], pair);
}

/// Wait until `ready`, five seconds at most.
fn until(what: &str, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(5), "never {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn shots_that_cannot_land_wait_in_order_until_the_folder_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let mut landing = Landing::new(tmp.path().join("gone"), "{seq}_{name}".into());
    let waits = Mutex::new(Waiting::default());
    let say = |news| match news {
        News::Waiting(now) => *lock(&waits) = now,
        News::Landed(_) => {}
        _ => panic!("told of something else"),
    };
    let file = |name: &str, bytes: &[u8]| (name.to_string(), Held::Bytes(bytes.to_vec()));
    // The later shot has the earlier name, as after the camera's counter wrapped.
    let pair = vec![file("DSC09999.JPG", PHOTO), file("DSC09999.ARW", RAW)];
    landing.land(pair, "", &say);
    landing.land(vec![file("DSC00001.JPG", b"next")], "", &say);
    let Waiting { shots, why, .. } = lock(&waits).clone();
    assert!(shots == 2 && why.contains("DSC09999"), "{shots}: {why}");

    landing.move_to(tmp.path().to_path_buf(), &say);
    assert_eq!(lock(&waits).shots, 0);
    let landed = ["1_DSC09999.ARW", "1_DSC09999.JPG", "2_DSC00001.JPG"];
    assert_eq!(names(tmp.path()), landed);
    let bytes = landed.map(|name| std::fs::read(tmp.path().join(name)).unwrap());
    assert!(bytes == [RAW, PHOTO, b"next"]);
}

/// With no room for more the camera keeps its next shot, and what waits outlives its session.
#[test]
fn a_full_landing_leaves_shots_in_the_camera_until_there_is_room() {
    let tmp = tempfile::tempdir().unwrap();
    let landing = Mutex::new(Landing::new(tmp.path().join("gone"), "{seq}_{name}".into()));
    let (fake, slot) = (Fake::new(PHOTO.to_vec()), Slot::default());
    let (ask, asked) = mpsc::channel();
    let told = Mutex::new(Vec::new());
    let say = |news| lock(&told).push(news);
    let refused = |news: &News| matches!(news, News::Note(why) if why.starts_with("Cannot shoot"));
    let full = |news: &News| matches!(news, News::Waiting(now) if now.full);
    let landed = |news: &&News| matches!(news, News::Landed(_));
    std::thread::scope(|s| {
        let link = Box::new(fake.clone());
        let (landing_of, say_of, slot_of) = (&landing, &say, &slot);
        s.spawn(move || session(move || Ok(link), landing_of, &asked, say_of, slot_of));
        ask.send(Command::Shoot).unwrap();
        until("full", || lock(&told).iter().any(full));
        ask.send(Command::Shoot).unwrap();
        until("refused", || lock(&told).iter().any(refused));
        fake.press();
        // Longer than a file waits for a partner.
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(lock(&landing).waiting(), 1);
        lock(&landing).move_to(tmp.path().to_path_buf(), &say);
        // Not by the folder's names, as a file still being written has one too.
        until("landed", || lock(&told).iter().filter(landed).count() == 2);
        std::fs::remove_dir_all(tmp.path()).unwrap();
        fake.press();
        until("full", || lock(&landing).waiting() == 1);
        drop(ask);
    });
    assert!(matches!(lock(&told).last(), Some(News::Ended(None))));
    assert_eq!(lock(&landing).waiting(), 1);
}

/// When [`PHOTO`] was taken by its camera's clock, in milliseconds, with what EXIF leaves out.
const TAKEN: u64 = 1_754_203_436_250;
/// The settings that say whether the card can be read, and the requests of its days, of a live-view
/// frame, which is described first, of a piece and of a preview.
const READABLE: u16 = 0xd1d4;
const DAYS: u16 = 0x923b;
const FRAMES: u16 = 0x1008;
const PIECES: u16 = 0x923d;
const PREVIEWS: u16 = 0x923e;

/// [`PHOTO`] made half a megabyte long, two pieces or more, and one of its own by `n`.
fn large(n: u8) -> Vec<u8> {
    let mut photo = PHOTO.to_vec();
    photo.resize(600_000, n);
    photo
}

/// The shot of this number on the card, whose files of `formats` are each a photo of [`large`].
fn on_card(number: u32, formats: &[u32]) -> CardShot {
    let file = |(i, &format): (usize, &u32)| File {
        id: i as u16 + 1,
        name: format!(
            "DSC{number:05}.{}",
            if format == JPEG { "JPG" } else { "ARW" }
        ),
        format,
        size: 600_000,
        pixels: None,
    };
    CardShot {
        slot: violetear_camera::card::Slot::One,
        id: number,
        kind: violetear_camera::card::Kind::Still,
        created: TAKEN,
        changed: TAKEN,
        taken: TAKEN + u64::from(number) * 60_000,
        rating: 0,
        protected: false,
        files: formats.iter().enumerate().map(file).collect(),
    }
}

/// What a session on `fake` told, `on` hearing each of its news before the session goes on, with the
/// end to ask it through, until `on` answers that it is done, ten seconds at most.
fn run(
    fake: &Fake,
    landing: &Mutex<Landing>,
    slot: &Slot,
    on: impl Fn(&News, &mpsc::Sender<Command>) -> bool + Sync,
) -> Vec<News> {
    let (ask, asked) = mpsc::channel();
    let (ask, told) = (Mutex::new(Some(ask)), Mutex::new(Vec::new()));
    let say = |news: News| {
        let mut ask = lock(&ask);
        if ask.as_ref().is_some_and(|ask| on(&news, ask)) {
            *ask = None;
        }
        lock(&told).push(news);
    };
    let say = &say;
    std::thread::scope(|s| {
        let link = Box::new(fake.clone());
        let ran = s.spawn(move || session(move || Ok(link), landing, &asked, say, slot));
        let start = Instant::now();
        while !ran.is_finished() {
            if start.elapsed() > Duration::from_secs(10) {
                *lock(&ask) = None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    told.into_inner().unwrap()
}

#[test]
fn a_live_view_goes_on_a_second_after_each_frame_the_camera_failed_which_is_told_once() {
    let landing = Mutex::new(Landing::new(PathBuf::new(), String::new()));
    let fake = Fake::new(PHOTO.to_vec());
    fake.refuse_frames(2);
    let turns = Mutex::new(Vec::new());
    let told = run(&fake, &landing, &Slot::default(), |news, ask| {
        match news {
            News::Connected(_) => ask.send(Command::Live(true)).unwrap(),
            News::Stalled | News::Frame => lock(&turns).push(Instant::now()),
            _ => {}
        }
        matches!(news, News::Frame)
    });
    let turns = turns.into_inner().unwrap();
    assert_eq!(turns.len(), 3, "two frames failed and one came");
    assert!(turns.windows(2).all(|two| two[1] - two[0] >= STALLED));
    let notes = told.iter().filter(|news| matches!(news, News::Note(_)));
    assert_eq!(notes.count(), 1);
    assert!(matches!(told.last(), Some(News::Ended(None))));
}

/// The parameters of every request of `code` the camera was sent, in order.
fn asked_of(fake: &Fake, code: u16) -> Vec<Vec<u32>> {
    let number = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().unwrap());
    (fake.sent().iter())
        // A command, as a container that carries its code after its kind.
        .filter(|sent| sent[4..6] == [1, 0] && sent[6..8] == code.to_le_bytes())
        .map(|sent| sent[12..].chunks(4).map(number).collect())
        .collect()
}

fn fetching(news: &News) -> Option<&card::Fetching> {
    match news {
        News::Card(CardNews::Fetching(stands)) => Some(stands),
        _ => None,
    }
}

fn is_over(news: &News) -> bool {
    fetching(news).is_some_and(|now| now.of > 0 && now.done == now.of)
}

#[test]
fn a_shot_lands_in_the_middle_of_a_fetch_and_a_pair_lands_its_jpeg_alone_and_once() {
    let tmp = tempfile::tempdir().unwrap();
    let landing = Landing::new(tmp.path().to_path_buf(), "{name}".into()).without_raws();
    let fake = Fake::of(vec![large(1), large(2), large(3)]);
    fake.raw(true);
    let (pair, raw) = (on_card(2, &[ARW, JPEG]), on_card(3, &[ARW]));
    let fetch = || Command::Card(CardCommand::Fetch(vec![pair.clone(), raw.clone()]));
    fake.card(vec![pair.clone(), raw.clone()]);
    let overs = Mutex::new(0);
    let told = run(
        &fake,
        &Mutex::new(landing),
        &Slot::default(),
        |news, ask| {
            match news {
                News::Connected(_) => {
                    ask.send(Command::Live(true)).unwrap();
                    ask.send(fetch()).unwrap();
                }
                // After its first piece.
                news if fetching(news).is_some_and(|now| now.bytes > 0)
                    && names(tmp.path()).is_empty() =>
                {
                    fake.press();
                }
                news if is_over(news) => {
                    *lock(&overs) += 1;
                    if *lock(&overs) == 2 {
                        return true;
                    }
                    ask.send(fetch()).unwrap();
                }
                _ => {}
            }
            false
        },
    );
    let landed = told.iter().filter_map(|news| match news {
        News::Landed(paths) => Some(paths.clone()),
        _ => None,
    });
    let expected = ["DSC00001.JPG", "DSC00002.JPG"].map(|name| tmp.path().join(name));
    assert!(landed.eq(expected.iter().map(|path| vec![path.clone()])));
    assert_eq!(names(tmp.path()).len(), 2);
    assert!(std::fs::read(&expected[1]).unwrap() == large(2));
    // Only the JPEG was asked for, in pieces, each time.
    let pieces = asked_of(&fake, PIECES);
    assert!(pieces.len() > 2 && pieces.iter().all(|p| p[..2] == [2, 0x0100_0002]));
    let bytes = (told.iter().filter_map(fetching)).map(|now| (now.bytes, now.size));
    let stood = [0, 262_144, 524_288, 600_000].map(|bytes| (bytes, 600_000));
    assert!(bytes.eq(stood.into_iter().chain(stood)));
    // The live view had its turn between the pieces, whether a frame was ready by then or not.
    let sent = fake.sent();
    let codes = (sent.iter().filter(|sent| sent[4..6] == [1, 0]))
        .map(|sent| u16::from_le_bytes([sent[6], sent[7]]));
    let turns: Vec<u16> = codes
        .filter(|code| [FRAMES, PIECES].contains(code))
        .collect();
    assert!(turns.ends_with(&[PIECES, FRAMES, PIECES, FRAMES, PIECES]));
    // The RAW alone is refused in words, each time.
    let why = "DSC00003.ARW stays on the card, as only JPEG files are fetched from it";
    let refused = |news: &&News| matches!(news, News::Note(note) if note == why);
    assert_eq!(told.iter().filter(refused).count(), 2);
}

#[test]
fn a_fetch_stopped_in_the_middle_leaves_nothing_behind_and_the_session_goes_on() {
    let tmp = tempfile::tempdir().unwrap();
    let landing = Landing::new(tmp.path().to_path_buf(), "{name}".into());
    let fake = Fake::of(vec![large(1), large(2), large(3)]);
    fake.raw(true);
    let shots = vec![on_card(2, &[JPEG]), on_card(3, &[JPEG])];
    fake.card(shots.clone());
    let told = run(
        &fake,
        &Mutex::new(landing),
        &Slot::default(),
        |news, ask| {
            match news {
                News::Connected(_) => {
                    let fetch = CardCommand::Fetch(shots.clone());
                    ask.send(Command::Card(fetch)).unwrap();
                }
                news if fetching(news).is_some_and(|now| now.bytes > 0) => {
                    ask.send(Command::Card(CardCommand::Stop)).unwrap();
                    ask.send(Command::Shoot).unwrap();
                }
                _ => {}
            }
            matches!(news, News::Landed(_))
        },
    );
    let last = told.iter().filter_map(fetching).next_back();
    assert_eq!(last, Some(&card::Fetching::default()));
    assert_eq!(asked_of(&fake, PIECES).len(), 1);
    assert_eq!(names(tmp.path()), ["DSC00001.ARW", "DSC00001.JPG"]);
    assert!(matches!(told.last(), Some(News::Ended(None))));
}

/// Fetch the first `asked` of `shots`, which `fake` holds, in a session that ends as the camera goes
/// away in the middle of the second one.
///
/// Each file is the photo its name counts to, so it stays the same whatever number its shot gets.
fn break_off(fake: &Fake, landing: &Mutex<Landing>, shots: &[CardShot], asked: usize) {
    let named = |shot: &CardShot| shot.files[0].name[3..8].parse().unwrap();
    fake.card_of(shots.to_vec(), move |shot, _| large(named(shot)));
    // A file has three.
    fake.hang_up_after(4);
    let told = run(fake, landing, &Slot::default(), |news, ask| {
        if matches!(news, News::Connected(_)) {
            let fetch = CardCommand::Fetch(shots[..asked].to_vec());
            ask.send(Command::Card(fetch)).unwrap();
        }
        false
    });
    assert!(matches!(told.last(), Some(News::Ended(Some(_)))));
    let stood = told.iter().filter_map(fetching).next_back().unwrap();
    assert_eq!((stood.done, stood.bytes), (1, 600_000 + 262_144));
}

#[test]
fn a_fetch_the_camera_broke_off_goes_on_in_the_next_session_by_what_the_photos_are() {
    let tmp = tempfile::tempdir().unwrap();
    let landing = Landing::new(tmp.path().to_path_buf(), "{name}".into()).without_raws();
    let landing = Mutex::new(landing);
    let fake = Fake::of(vec![large(1)]);
    let shots: Vec<CardShot> = (1..=4).map(|n| on_card(n, &[JPEG])).collect();
    break_off(&fake, &landing, &shots, 4);

    // Neither a camera that is not found again nor a session called off as it connects lets go of it.
    let quiet = |link: violetear_camera::Result<Box<dyn Transport>>| {
        let (_, asked) = mpsc::channel();
        session(|| link, &landing, &asked, &|_| {}, &Slot::default());
    };
    quiet(Err(violetear_camera::Error::Link("gone".into())));
    quiet(Ok(Box::new(fake.clone())));

    // The camera counts anew, the fourth photo was deleted, and the second one's number names one of
    // its name and its size that was taken a day later.
    let by = |id: u32, shot: &CardShot| CardShot { id, ..shot.clone() };
    let mut other = shots[1].clone();
    other.taken += 24 * 60 * 60 * 1000;
    fake.card(vec![
        other,
        by(12, &shots[1]),
        by(13, &shots[2]),
        by(4, &shots[0]),
    ]);
    let before = asked_of(&fake, PIECES).len();
    let told = run(&fake, &landing, &Slot::default(), |news, ask| {
        if matches!(news, News::Connected(_)) {
            // As the card's screen does that showed before.
            ask.send(Command::Card(CardCommand::Open)).unwrap();
        }
        is_over(news)
    });
    assert!(matches!(told.last(), Some(News::Ended(None))));
    let stood: Vec<_> = told.iter().filter_map(fetching).collect();
    let stands = |done: usize, seeking| card::Fetching {
        done,
        of: 4,
        bytes: done as u64 * 600_000,
        size: 4 * 600_000,
        seeking,
    };
    assert_eq!(stood[..2], [&stands(1, true), &stands(1, false)]);
    assert_eq!(stood.last(), Some(&&stands(4, false)));
    let notes = told.iter().filter_map(|news| match news {
        News::Note(note) => Some(&**note),
        _ => None,
    });
    assert!(notes.eq(["1 photo left to fetch was not found on the card"]));
    // Each whole, the one that was under way too, in the listing's order.
    let pieces = asked_of(&fake, PIECES).split_off(before);
    let pieces: Vec<_> = pieces.iter().map(|piece| (piece[0], piece[2])).collect();
    let whole = |id: u32| [0, 262_144, 524_288].map(|at| (id, at));
    assert_eq!(pieces, [whole(13), whole(12)].concat());
    let landed = |news: &&News| matches!(news, News::Landed(_));
    assert_eq!(told.iter().filter(landed).count(), 2);
    let there = ["DSC00001.JPG", "DSC00002.JPG", "DSC00003.JPG"];
    assert_eq!(names(tmp.path()), there);
    for (name, n) in there.iter().zip(1..) {
        assert!(std::fs::read(tmp.path().join(name)).unwrap() == large(n));
    }
}

#[test]
fn what_is_left_of_a_fetch_is_looked_for_until_the_card_can_be_read_and_again_as_it_is_opened() {
    let tmp = tempfile::tempdir().unwrap();
    let landing = Mutex::new(Landing::new(tmp.path().to_path_buf(), "{name}".into()));
    let fake = Fake::of(vec![large(1)]);
    // The day's last ones, which its second page brings.
    let shots: Vec<CardShot> = (1..=150).rev().map(|n| on_card(n, &[JPEG])).collect();
    break_off(&fake, &landing, &shots, 3);

    fake.change(READABLE, 0);
    let opened = Mutex::new(false);
    let told = run(&fake, &landing, &Slot::default(), |news, ask| {
        match news {
            News::Note(why) => {
                assert!(why.contains("FTP Transfer"), "{why}");
                fake.change(READABLE, 1);
            }
            News::Card(CardNews::Listed(_)) if !std::mem::replace(&mut *lock(&opened), true) => {
                ask.send(Command::Card(CardCommand::Open)).unwrap();
            }
            _ => {}
        }
        is_over(news)
    });
    assert!(matches!(told.last(), Some(News::Ended(None))));
    let count = |of: fn(&News) -> bool| told.iter().filter(|news| of(news)).count();
    assert_eq!(count(|news| matches!(news, News::Note(_))), 1);
    assert_eq!(
        count(|news| matches!(news, News::Card(CardNews::Opened))),
        2
    );
    let there = ["DSC00148.JPG", "DSC00149.JPG", "DSC00150.JPG"];
    assert_eq!(names(tmp.path()), there);
}

#[test]
fn a_fetch_stopped_between_two_sessions_is_gone_and_the_next_one_counts_from_its_start() {
    let tmp = tempfile::tempdir().unwrap();
    let landing = Mutex::new(Landing::new(tmp.path().to_path_buf(), "{name}".into()));
    let fake = Fake::of(vec![large(1)]);
    let shots: Vec<CardShot> = (1..=3).map(|n| on_card(n, &[JPEG])).collect();
    break_off(&fake, &landing, &shots, 3);

    let told = Mutex::new(Vec::new());
    lock(&landing).stop_fetch(&|news| lock(&told).push(news));
    let told = told.into_inner().unwrap();
    assert_eq!(fetching(&told[0]), Some(&card::Fetching::default()));
    let told = run(&fake, &landing, &Slot::default(), |news, ask| {
        if matches!(news, News::Connected(_)) {
            let fetch = CardCommand::Fetch(shots[2..].to_vec());
            ask.send(Command::Card(fetch)).unwrap();
        }
        is_over(news)
    });
    assert!(matches!(told.last(), Some(News::Ended(None))));
    assert!(told.iter().filter_map(fetching).all(|now| now.of == 1));
    assert!(asked_of(&fake, DAYS).is_empty(), "it looked for them");
    assert_eq!(names(tmp.path()), ["DSC00001.JPG", "DSC00003.JPG"]);
}

#[test]
fn a_file_fetched_that_cannot_land_waits_and_holds_back_the_next_until_the_folder_takes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let gone = tmp.path().join("gone");
    let landing = Mutex::new(Landing::new(gone, "{seq}_{name}".into()));
    let fake = Fake::of(vec![large(1), large(2)]);
    let shots = vec![on_card(1, &[JPEG]), on_card(2, &[JPEG])];
    fake.card(shots.clone());
    let (ask, asked) = mpsc::channel();
    let told = Mutex::new(Vec::new());
    let say = |news| lock(&told).push(news);
    let (say, slot) = (&say, &Slot::default());
    std::thread::scope(|s| {
        let (link, landing) = (Box::new(fake.clone()), &landing);
        s.spawn(move || session(move || Ok(link), landing, &asked, say, slot));
        (ask.send(Command::Card(CardCommand::Fetch(shots)))).unwrap();
        let full = |news: &News| matches!(news, News::Waiting(now) if now.full && now.shots == 1);
        until("waiting", || lock(&told).iter().any(full));
        // Longer than a poll, in which the next would have been begun.
        std::thread::sleep(2 * POLL);
        let first = |asked: Vec<Vec<u32>>| asked.iter().all(|params| params[0] == 1);
        assert!(first(asked_of(&fake, PIECES)));
        lock(landing).move_to(tmp.path().to_path_buf(), say);
        until("fetched", || lock(&told).iter().any(is_over));
        drop(ask);
    });
    assert_eq!(names(tmp.path()), ["1_DSC00001.JPG", "2_DSC00002.JPG"]);
}

#[test]
fn previews_wanted_anew_replace_those_not_made_yet() {
    let landing = Mutex::new(Landing::new(PathBuf::new(), String::new()));
    let fake = Fake::new(PHOTO.to_vec());
    let shots: Vec<CardShot> = (1..=6).map(|n| on_card(n, &[ARW, JPEG])).collect();
    fake.card(shots.clone());
    let slot = Slot::default();
    lock(&slot.previews).extend(shots[..3].to_vec());
    let told = run(&fake, &landing, &slot, |news, _| match news {
        News::Card(CardNews::Preview(1, _)) => {
            // Scrolled on, with the second still in sight.
            *lock(&slot.previews) = [&shots[4..], &shots[1..2]].concat().into();
            false
        }
        News::Card(CardNews::Preview(2, picture)) => picture == PHOTO,
        _ => false,
    });
    assert!(matches!(told.last(), Some(News::Ended(None))));
    let made: Vec<Vec<u32>> = asked_of(&fake, PREVIEWS);
    // Each the small one of its RAW.
    assert_eq!(made, [1, 5, 6, 2].map(|id| vec![id, 0x0100_0001, 1]));
}

#[test]
fn the_photo_opened_has_its_large_preview_made_first_and_one_opened_after_it_in_its_place() {
    let landing = Mutex::new(Landing::new(PathBuf::new(), String::new()));
    let fake = Fake::new(PHOTO.to_vec());
    let shots: Vec<CardShot> = (1..=5).map(|n| on_card(n, &[ARW, JPEG])).collect();
    fake.card(shots.clone());
    let slot = Slot::default();
    lock(&slot.previews).extend(shots[..3].to_vec());
    let told = run(&fake, &landing, &slot, |news, _| match news {
        News::Card(CardNews::Preview(1, _)) => {
            // Swiped on from the fourth before the camera came to it.
            *lock(&slot.large) = Some(shots[3].clone());
            *lock(&slot.large) = Some(shots[4].clone());
            false
        }
        News::Card(CardNews::Large(5, picture)) => {
            assert!(picture == PHOTO);
            false
        }
        News::Card(CardNews::Preview(3, _)) => true,
        _ => false,
    });
    assert!(matches!(told.last(), Some(News::Ended(None))));
    let made: Vec<Vec<u32>> = asked_of(&fake, PREVIEWS);
    let asked = [(1, 1), (5, 2), (2, 1), (3, 1)];
    assert_eq!(made, asked.map(|(id, size)| vec![id, 0x0100_0001, size]));
    assert!(lock(&slot.large).is_none(), "made once");
}

#[test]
fn a_card_locked_by_ftp_transfer_is_told_and_read_again_once_it_can_be() {
    let tmp = tempfile::tempdir().unwrap();
    let landing = Landing::new(tmp.path().to_path_buf(), "{name}".into());
    let fake = Fake::of(vec![large(1), large(2)]);
    fake.raw(true);
    fake.card(vec![on_card(2, &[JPEG])]);
    fake.change(READABLE, 0);
    let locks = Mutex::new(0);
    let told = run(
        &fake,
        &Mutex::new(landing),
        &Slot::default(),
        |news, ask| {
            let ask = |asked| ask.send(Command::Card(asked)).unwrap();
            match news {
                News::Connected(_) => ask(CardCommand::Open),
                News::Card(CardNews::Failed(why)) => {
                    assert!(why.contains("FTP Transfer"), "{why}");
                    assert!(asked_of(&fake, DAYS).is_empty());
                    // The session shoots on.
                    fake.press();
                }
                News::Landed(paths) if paths[0].ends_with("DSC00001.JPG") => {
                    fake.change(READABLE, 1);
                    ask(CardCommand::More);
                }
                News::Card(CardNews::Listed(shots)) => ask(CardCommand::Fetch(shots.clone())),
                // Turned on again in the middle of the fetch, which waits for it.
                news if fetching(news).is_some_and(|now| now.bytes > 0) && *lock(&locks) == 0 => {
                    *lock(&locks) += 1;
                    fake.change(READABLE, 0);
                }
                News::Note(why) => {
                    assert!(why.contains("FTP Transfer"), "{why}");
                    *lock(&locks) += 1;
                    fake.change(READABLE, 1);
                }
                _ => {}
            }
            is_over(news)
        },
    );
    assert_eq!(*lock(&locks), 2, "told once");
    assert!(matches!(told.last(), Some(News::Ended(None))));
    assert!(std::fs::read(tmp.path().join("DSC00002.JPG")).unwrap() == large(2));
}

#[test]
fn a_card_that_is_empty_or_does_not_follow_on_is_told_and_listed_anew() {
    let landing = Mutex::new(Landing::new(PathBuf::new(), String::new()));
    let fake = Fake::new(PHOTO.to_vec());
    let listed = Mutex::new(Vec::new());
    let told = run(&fake, &landing, &Slot::default(), |news, ask| {
        let more = || ask.send(Command::Card(CardCommand::More)).unwrap();
        match news {
            News::Connected(_) => more(),
            News::Card(CardNews::Listed(shots)) => {
                lock(&listed).push(shots.len());
                match lock(&listed).len() {
                    1 => {
                        // The camera leaves out an hour's shots after each page.
                        fake.card((1..=200).map(|n| on_card(n, &[ARW])).collect());
                        fake.zone("+0100", false, 2 * 60 * 60 * 1000);
                    }
                    3 => fake.card(Vec::new()),
                    _ => {}
                }
                more();
            }
            News::Card(CardNews::Failed(why)) => {
                assert!(why.ends_with("so list the card anew"), "{why}");
                more();
            }
            _ => {}
        }
        false
    });
    assert_eq!(*lock(&listed), [0, 100, 100]);
    let opened = |news: &&News| matches!(news, News::Card(CardNews::Opened));
    assert_eq!(told.iter().filter(opened).count(), 3);
    // A card emptied while it is listed never answers, which costs the session.
    let why = "Cannot reach the camera: the fake camera has nothing to say";
    assert!(matches!(told.last(), Some(News::Ended(Some(e))) if e == why));
}

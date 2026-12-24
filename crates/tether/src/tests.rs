use super::*;
use colibri_camera::Fake;
use colibri_camera::ftp::upload;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Mutex;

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
        until("landed", || names(tmp.path()).len() == 2);
        std::fs::remove_dir_all(tmp.path()).unwrap();
        fake.press();
        until("full", || lock(&landing).waiting() == 1);
        drop(ask);
    });
    assert!(matches!(lock(&told).last(), Some(News::Ended(None))));
    assert_eq!(lock(&landing).waiting(), 1);
}

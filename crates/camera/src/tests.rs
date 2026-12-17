use super::*;

/// gen-library's IMG_0104.JPG, which the core's tests read too.
const PHOTO: &[u8] = include_bytes!("../../core/tests/fixtures/IMG_0104.JPG");

/// `text`, a hex dump as libgphoto2 logs it, as bytes.
fn bytes(text: &str) -> Vec<u8> {
    (text.split_whitespace())
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

/// Poll `camera` until it hands over a shot, for three seconds at most.
fn next_shot(camera: &mut Camera) -> Shot {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if let Some(shot) = camera.poll(Duration::from_millis(20)).unwrap().pop() {
            return shot;
        }
    }
    panic!("no shot came");
}

#[test]
fn a_session_connects_as_libgphoto2_connected_to_the_a7c_ii() {
    let fake = Fake::new(PHOTO.to_vec());
    let camera = Camera::connect(Box::new(fake.clone())).unwrap();
    assert_eq!(camera.info.model, "ILCE-7CM2");
    assert_eq!(camera.info.serial, "00000000000000001234567890123456");
    assert_eq!(camera.protocol, 300);
    // What libgphoto2 2.5.34 sent the camera up to its first look at the storage, which a
    // session that only shoots skips.
    let recorded = [
        "10 00 00 00 01 00 02 10 00 00 00 00 01 00 00 00",
        "0c 00 00 00 01 00 01 10 01 00 00 00",
        "18 00 00 00 01 00 01 92 02 00 00 00 01 00 00 00 00 00 00 00 00 00 00 00",
        "18 00 00 00 01 00 01 92 03 00 00 00 02 00 00 00 00 00 00 00 00 00 00 00",
        "14 00 00 00 01 00 02 92 04 00 00 00 2c 01 00 00 01 00 00 00",
        "18 00 00 00 01 00 01 92 05 00 00 00 03 00 00 00 00 00 00 00 00 00 00 00",
        "10 00 00 00 01 00 05 92 06 00 00 00 5a d2 00 00",
        "0d 00 00 00 02 00 05 92 06 00 00 00 01",
    ];
    assert_eq!(fake.sent(), recorded.map(bytes));
    camera.close().unwrap();
}

#[test]
fn a_shot_from_the_computer_lands_once_the_camera_counts_it() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    let before = fake.sent().len();
    camera.shoot().unwrap();
    // The presses as libgphoto2 sent them, but for their transactions.
    let presses: Vec<Vec<u8>> = (fake.sent()[before..].iter())
        .filter(|c| c[6..8] == [0x07, 0x92])
        .map(|c| [&c[..8], &c[12..]].concat())
        .collect();
    let pressed = |button: &str, value: &str| {
        [
            bytes(&format!("10 00 00 00 01 00 07 92 {button} 00 00")),
            bytes(&format!("0e 00 00 00 02 00 07 92 {value} 00")),
        ]
    };
    let expected = [
        pressed("c1 d2", "02"),
        pressed("c2 d2", "02"),
        pressed("c2 d2", "01"),
        pressed("c1 d2", "01"),
    ];
    assert_eq!(presses, expected.concat());
    let shot = next_shot(&mut camera);
    assert_eq!(
        shot,
        [File {
            name: "DSC00001.JPG".into(),
            bytes: PHOTO.to_vec()
        }]
    );
    assert_eq!(fake.early(), 0);
}

#[test]
fn a_raw_and_jpeg_fired_on_the_camera_land_together() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    fake.raw(true);
    fake.press();
    let start = Instant::now();
    let shot = next_shot(&mut camera);
    // A pair waits for no partner.
    assert!(start.elapsed() < SETTLE);
    let names: Vec<&str> = shot.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["DSC00001.ARW", "DSC00001.JPG"]);
    assert_eq!(fake.early(), 0);
}

#[test]
fn a_file_waiting_for_a_partner_is_handed_over_as_the_session_ends() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    fake.press();
    // Counted as 1 first, then downloaded, and held for a partner.
    for _ in 0..2 {
        assert!(camera.poll(Duration::ZERO).unwrap().is_empty());
    }
    let rest = camera.rest();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0][0].name, "DSC00001.JPG");
}

#[test]
fn a_file_filling_its_last_packet_reads_whole_with_its_response_after() {
    // A data container of exactly two packets, ended by an empty transfer.
    let photo = vec![0xab; 2 * 512 - ptp::HEADER];
    let fake = Fake::new(photo.clone());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    fake.press();
    assert_eq!(next_shot(&mut camera)[0].bytes, photo);
    // The session goes on after it.
    camera.shoot().unwrap();
    assert_eq!(next_shot(&mut camera)[0].name, "DSC00002.JPG");
}

#[test]
fn a_live_view_frame_is_the_jpeg_behind_its_header_asked_for_as_libgphoto2_asked() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    let before = fake.sent().len();
    assert_eq!(
        camera.frame().unwrap().as_deref(),
        Some(fake::LIVE_VIEW_JPEG)
    );
    // As gphoto2 --capture-preview asked the a7C II, but for their transactions.
    let asked: Vec<Vec<u8>> = (fake.sent()[before..].iter())
        .map(|c| [&c[..8], &c[12..]].concat())
        .collect();
    let recorded = [
        "10 00 00 00 01 00 08 10 02 c0 ff ff",
        "10 00 00 00 01 00 09 10 02 c0 ff ff",
    ];
    assert_eq!(asked, recorded.map(bytes));
    // Asked again at once, the camera has no new frame yet.
    assert_eq!(camera.frame().unwrap(), None);
    // Nor is one asked for while a shot waits in its memory.
    fake.press();
    camera.poll(Duration::ZERO).unwrap();
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(camera.frame().unwrap(), None);
    next_shot(&mut camera);
    camera.poll(Duration::ZERO).unwrap();
    assert!(camera.frame().unwrap().is_some());
    assert_eq!((fake.busy(), fake.early()), (0, 0));
}

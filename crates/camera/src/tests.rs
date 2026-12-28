use super::*;

/// gen-library's IMG_0104.JPG, which the core's tests read too.
const PHOTO: &[u8] = include_bytes!("../../core/tests/fixtures/IMG_0104.JPG");

/// `text`, a hex dump as libgphoto2 logs it, as bytes.
fn bytes(text: &str) -> Vec<u8> {
    (text.split_whitespace())
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

/// What libgphoto2 2.5.34 sent the a7C II up to its first look at the storage, which a session
/// that only shoots skips.
const CONNECT: [&str; 8] = [
    "10 00 00 00 01 00 02 10 00 00 00 00 01 00 00 00",
    "0c 00 00 00 01 00 01 10 01 00 00 00",
    "18 00 00 00 01 00 01 92 02 00 00 00 01 00 00 00 00 00 00 00 00 00 00 00",
    "18 00 00 00 01 00 01 92 03 00 00 00 02 00 00 00 00 00 00 00 00 00 00 00",
    "14 00 00 00 01 00 02 92 04 00 00 00 2c 01 00 00 01 00 00 00",
    "18 00 00 00 01 00 01 92 05 00 00 00 03 00 00 00 00 00 00 00 00 00 00 00",
    "10 00 00 00 01 00 05 92 06 00 00 00 5a d2 00 00",
    "0d 00 00 00 02 00 05 92 06 00 00 00 01",
];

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

/// What the camera's buttons and controls were sent among `sent`, but for their transactions.
fn controls(sent: &[Vec<u8>]) -> Vec<Vec<u8>> {
    (sent.iter())
        .filter(|c| c[6..8] == [0x07, 0x92])
        .map(|c| [&c[..8], &c[12..]].concat())
        .collect()
}

/// A press of `button` as libgphoto2 sent it, `value` 02 pressing and 01 letting go.
fn pressed(button: &str, value: &str) -> [Vec<u8>; 2] {
    [
        bytes(&format!("10 00 00 00 01 00 07 92 {button} 00 00")),
        bytes(&format!("0e 00 00 00 02 00 07 92 {value} 00")),
    ]
}

#[test]
fn a_session_connects_as_libgphoto2_connected_to_the_a7c_ii() {
    let fake = Fake::new(PHOTO.to_vec());
    let camera = Camera::connect(Box::new(fake.clone())).unwrap();
    assert_eq!(camera.info.model, "ILCE-7CM2");
    assert_eq!(camera.info.serial, "00000000000000001234567890123456");
    assert_eq!(camera.protocol, 300);
    assert_eq!(fake.sent(), CONNECT.map(bytes));
    camera.close().unwrap();
}

#[test]
fn a_session_over_ptpip_runs_as_one_over_usb() {
    // Larger than a PTP/IP data packet, so a shot comes in several.
    let photo: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
    let fake = Fake::new(photo.clone());
    let addr = crate::serve_ptpip(fake.clone()).unwrap();
    // Through a forward that stands in for the camera's SSH forward.
    let link = PtpIp::through(crate::Forward::stand_in(addr.port()), "violetear").unwrap();
    let mut camera = Camera::connect(Box::new(link)).unwrap();
    assert_eq!(
        (camera.info.model.as_str(), camera.protocol),
        ("ILCE-7CM2", 300)
    );
    assert_eq!(fake.sent(), CONNECT.map(bytes));
    // The settings, a shot and the live view take data, and a setting and the presses send it.
    camera.poll(Duration::ZERO).unwrap();
    assert_eq!(camera.props().len(), 390);
    camera.set(ISO, &Value::Int(400)).unwrap();
    fake.raw(true);
    assert!(camera.shoot().unwrap());
    let shot = next_shot(&mut camera);
    let names: Vec<&str> = shot.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["DSC00001.ARW", "DSC00001.JPG"]);
    assert!(shot[1].bytes == photo);
    std::thread::sleep(Duration::from_millis(40));
    let frame = camera.frame().unwrap().unwrap();
    assert_eq!(frame.jpeg, fake::LIVE_VIEW_JPEG);
    camera.close().unwrap();
}

#[test]
fn a_shot_from_the_computer_lands_once_the_camera_counts_it() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    let before = fake.sent().len();
    camera.shoot().unwrap();
    let expected = [
        pressed("c1 d2", "02"),
        pressed("c2 d2", "02"),
        pressed("c2 d2", "01"),
        pressed("c1 d2", "01"),
    ];
    assert_eq!(controls(&fake.sent()[before..]), expected.concat());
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
fn shoot_says_at_once_that_the_camera_found_no_focus_and_so_fired_nothing() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    // Autofocus that fails lets go of the shutter as the camera says so.
    fake.focus(3);
    let start = Instant::now();
    assert!(!camera.shoot().unwrap());
    assert!(start.elapsed() < Duration::from_secs(1));
    // Autofocus that searches for ever lets go once the hold runs out.
    fake.focus(5);
    let start = Instant::now();
    assert!(!camera.focus().unwrap());
    assert!(start.elapsed() >= FOCUS);
    for _ in 0..3 {
        assert!(camera.poll(Duration::ZERO).unwrap().is_empty());
    }
    fake.focus(2);
    assert!(camera.shoot().unwrap());
    assert_eq!(next_shot(&mut camera)[0].name, "DSC00001.JPG");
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
    let frame = camera.frame().unwrap().unwrap();
    assert_eq!(frame.jpeg, fake::LIVE_VIEW_JPEG);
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

#[test]
fn a_setting_written_shows_once_the_camera_reports_it() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    let current = |camera: &Camera, code| {
        let prop = camera.props().iter().find(|p| p.code == code).unwrap();
        (prop.current.clone(), prop.form.clone())
    };
    camera.poll(Duration::ZERO).unwrap();
    assert_eq!(current(&camera, ISO).0, Value::Int(0x1000_0040));
    let before = fake.sent().len();
    camera.set(ISO, &Value::Int(400)).unwrap();
    // The value in the property's 32 bits, as libgphoto2 sends it.
    let sent: Vec<Vec<u8>> = (fake.sent()[before..].iter())
        .map(|c| [&c[..8], &c[12..]].concat())
        .collect();
    let expected = [
        "10 00 00 00 01 00 05 92 1e d2 00 00",
        "10 00 00 00 02 00 05 92 90 01 00 00",
    ];
    assert_eq!(sent, expected.map(bytes));
    camera.poll(Duration::ZERO).unwrap();
    assert_eq!(current(&camera, ISO).0, Value::Int(0x1000_0040));
    for _ in 0..2 {
        camera.poll(Duration::ZERO).unwrap();
    }
    assert_eq!(current(&camera, ISO).0, Value::Int(400));
    // The aperture goes in 32 bits, as libgphoto2 sends it, though it reads in 16.
    camera.set(F_NUMBER, &Value::Int(560)).unwrap();
    assert_eq!(fake.sent().last().unwrap()[12..], [0x30, 0x02, 0, 0]);
    // A dial turned on the camera and a lens of other apertures.
    fake.change(SHUTTER_SPEED, 0x1_00fa);
    fake.choices(F_NUMBER, &[400, 560, 800]);
    camera.poll(Duration::ZERO).unwrap();
    assert_eq!(current(&camera, SHUTTER_SPEED).0, Value::Int(0x1_00fa));
    let choices = [400, 560, 800].map(Value::Int).to_vec();
    assert_eq!(current(&camera, F_NUMBER).1, Form::Choices(choices));
    for _ in 0..3 {
        camera.poll(Duration::ZERO).unwrap();
    }
    assert_eq!(current(&camera, F_NUMBER).0, Value::Int(560));
    // Every other property still reads as recorded.
    assert_eq!(camera.props().len(), 390);
}

#[test]
fn a_half_press_focuses_without_a_shot() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    let before = fake.sent().len();
    camera.focus().unwrap();
    let expected = [pressed("c1 d2", "02"), pressed("c1 d2", "01")];
    assert_eq!(controls(&fake.sent()[before..]), expected.concat());
    assert!(camera.poll(Duration::ZERO).unwrap().is_empty());
}

#[test]
fn a_point_of_the_live_view_is_focused_at_and_holds_until_it_is_cancelled() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    let af = |camera: &mut Camera| {
        std::thread::sleep(Duration::from_millis(40));
        let frame = camera.frame().unwrap().unwrap();
        (frame.af[0].x, frame.af[0].y)
    };
    let before = fake.sent().len();
    assert!(!camera.point_holds());
    // The camera takes no touch for its first reads, which this waits out.
    assert!(camera.focus_at(0.25, 0.75).unwrap());
    // 160 and 360 of the 640 by 480 grid, x in the high half, then a half press.
    let touch = [
        bytes("10 00 00 00 01 00 07 92 e4 d2 00 00"),
        bytes("10 00 00 00 02 00 07 92 68 01 a0 00"),
    ];
    let half = [pressed("c1 d2", "02"), pressed("c1 d2", "01")].concat();
    let expected = [&touch[..], &half].concat();
    assert_eq!(controls(&fake.sent()[before..]), expected);
    assert_eq!(af(&mut camera), (0.25, 0.75));
    // It holds on, though the camera says no for a moment after the press.
    camera.poll(Duration::ZERO).unwrap();
    assert!(camera.point_holds() && camera.focused());
    // Another one takes its place, the image's far corner being the grid's last, and outlasts a
    // press held for as long as one is.
    fake.focus(5);
    assert!(!camera.focus_at(1.0, 1.0).unwrap());
    assert!(camera.point_holds() && !camera.focused());
    assert_eq!(fake.touches(), [(160, 360), (639, 479)]);
    let before = fake.sent().len();
    camera.cancel_point().unwrap();
    let expected = [pressed("e5 d2", "02"), pressed("e5 d2", "01")].concat();
    assert_eq!(controls(&fake.sent()[before..]), expected);
    assert!(!camera.point_holds());
    assert_eq!(af(&mut camera), (0.5, 0.5));
    // With none left there is nothing to cancel.
    let before = fake.sent().len();
    camera.cancel_point().unwrap();
    assert!(controls(&fake.sent()[before..]).is_empty());
}

#[test]
fn a_camera_that_takes_no_point_or_focuses_by_hand_is_sent_none() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    let before = fake.sent().len();
    fake.touchable(false);
    let start = Instant::now();
    assert!(matches!(camera.focus_at(0.5, 0.5), Err(Error::NoPoint)));
    assert!(start.elapsed() >= MOMENT);
    fake.touchable(true);
    fake.change(FOCUS_MODE, 1);
    let start = Instant::now();
    let answer = camera.focus_at(0.5, 0.5);
    assert!(matches!(answer, Err(Error::ManualFocus)));
    assert!(start.elapsed() < MOMENT);
    assert!(controls(&fake.sent()[before..]).is_empty());
}

#[test]
fn a_press_whose_focus_cannot_be_read_still_lets_go() {
    let fake = Fake::new(PHOTO.to_vec());
    let mut camera = Camera::connect(Box::new(fake.clone())).unwrap();
    fake.mute();
    let before = fake.sent().len();
    assert!(camera.shoot().is_err());
    let let_go = [pressed("c2 d2", "01"), pressed("c1 d2", "01")].concat();
    assert_eq!(controls(&fake.sent()[before..])[4..], let_go);
    let before = fake.sent().len();
    assert!(camera.focus().is_err());
    let let_go = pressed("c1 d2", "01");
    assert_eq!(controls(&fake.sent()[before..])[2..], let_go);
}

#[test]
fn settings_read_as_a_photographer_reads_them() {
    // Values the a7C II offered, each with what gphoto2 printed for it.
    let cases = [
        (ISO, 0x00ff_ffff, "Auto"), // Auto ISO
        // 64 Multi Frame Noise Reduction, an extended speed Sony shows as a number.
        (ISO, 0x1000_0040, "64"),
        // Multi Frame Noise Reduction as libgphoto2 reads its flag, which no recording holds.
        (ISO, 0x0100_0040, "64 Multi Frame NR"),
        (ISO, 100, "100"),                  // 100
        (SHUTTER_SPEED, 19_660_810, "30″"), // 30
        (SHUTTER_SPEED, 2_097_162, "3.2″"), // 32/10
        (SHUTTER_SPEED, 65_736, "1/200"),   // 1/200
        (SHUTTER_SPEED, 0, "Bulb"),         // Bulb
        (F_NUMBER, 180, "f/1.8"),           // f/1,8
        (F_NUMBER, 1000, "f/10"),           // f/10
        (EXPOSURE_BIAS, 300, "+0.3 EV"),    // 0,3
        (EXPOSURE_BIAS, -1700, "−1.7 EV"),  // -1,7
        (EXPOSURE_BIAS, 0, "±0.0 EV"),      // 0
        (FOCUS_MODE, 2, "AF-S"),            // Automatic
        (FOCUS_MODE, 0x8005, "AF-A"),       // AF-A
        (FOCUS_MODE, 1, "MF"),              // Manual
    ];
    for (code, value, label) in cases {
        assert_eq!(super::label(code, &Value::Int(value)), label);
    }
}

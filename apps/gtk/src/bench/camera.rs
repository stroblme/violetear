//! The Camera tab's drills on the camera crate's fake camera, `VIOLETEAR_BENCH_CAMERA`, which
//! reaches the app only through `camera::open_with` and never as a USB device, and
//! `VIOLETEAR_BENCH_CAMERA_WIFI`, which reaches it through Connect over Wi-Fi… and the fake PTP/IP
//! responder standing in for the camera's SSH forward, and `VIOLETEAR_BENCH_CAMERA_WAITING`, whose
//! shots cannot be saved at first.

use super::loupe::xtest;
use super::sidebar::descendants;
use super::tree::next_frame;
use super::{after_paint, fail, ms, quit, ready, shot, soon, until};
use crate::camera::wifi::{Dialog, STAND_IN_KEY};
use crate::camera::{Camera, PENDING};
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::Cell;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use violetear_camera::{EXPOSURE_BIAS, F_NUMBER, FOCUS_MODE, Fake, ISO, SHUTTER_SPEED, ssh};
use violetear_core::config::WifiCamera;

/// The generated photo the fake camera shoots, taken on 2025-08-03 by its EXIF.
const PHOTO: &str = "2025/2025-08 Alps/IMG_0105.JPG";
/// Where the import's default template files the first session's shot.
const DATED: &str = "2025/2025-08-03/DSC00001.JPG";
/// The template the second session names its shots by, which counts them.
const TEMPLATE: &str = "tether_{seq:3}";
/// The names the second session's shots take beside the `tether_001.JPG` the drill puts in the
/// folder first: a shot from the tab, one fired on the camera and a RAW+JPEG pair from the tab.
const NAMES: [&[&str]; 3] = [
    &["tether_002.JPG"],
    &["tether_003.JPG"],
    &["tether_004.JPG", "tether_004.ARW"],
];

/// The names the RAW+JPEG pair uploaded by FTP takes after the second session's shots.
const FTP: [&str; 2] = ["tether_005.JPG", "tether_005.ARW"];

/// How long the live view's frame rate is counted.
const COUNTED: Duration = Duration::from_secs(2);
/// The apertures another lens offers, f/4 to f/16 with the recording's f/10 among them.
const APERTURES: [i128; 5] = [400, 560, 800, 1000, 1600];

/// `VIOLETEAR_BENCH_CAMERA`: shoot once from the Camera tab under the import's default template and
/// close it, then under a counting one watch the live view, focus at clicks on it, watch the
/// settings, shoot from the tab, fire the camera's own shutter and shoot a RAW+JPEG pair, printing where each landed, and wait
/// for the grid to list them before closing the tab again, which ends each session.
pub fn camera(window: &Rc<Window>, picture: Option<PathBuf>) {
    let started = Cell::new(false);
    after_paint(window, move |window| {
        let Some(root) = ready(window, 1, "camera") else {
            return false;
        };
        if !started.replace(true) {
            glib::spawn_future_local(drill(Rc::downgrade(window), root, picture.clone()));
        }
        false
    });
}

/// Connect `fake` in the Camera tab, brought to the front.
async fn connect(window: &Rc<Window>, fake: &Fake) -> Rc<Camera> {
    let win = window.window.downgrade();
    let asked = Instant::now();
    let camera = crate::camera::open_with(window, Box::new(fake.clone()))
        .unwrap_or_else(|| fail("camera", "the library offers no Camera tab"));
    let never = "the fake camera never connected";
    soon(&win, 10, "camera", never, || camera.ready().then_some(())).await;
    println!("bench camera connected {:.0}", ms(asked));
    camera
}

/// What the toast over `root`, a window or a dialog, says that has `text` in it.
fn toast(root: &impl IsA<gtk::Widget>, text: &str) -> Option<String> {
    let mut toasts = descendants(root.upcast_ref());
    toasts.retain(|w| w.css_name() == "toast");
    (toasts.iter().flat_map(descendants))
        .filter_map(|w| w.downcast::<gtk::Label>().ok())
        .map(|label| label.label().to_string())
        .find(|said| said.contains(text))
}

/// Fail `drill` where the tab as it stands takes more than a window of 360 px has inside the frame
/// it draws under Xvfb.
fn fits(drill: &str, camera: &Camera) {
    let needs = camera.page.measure(gtk::Orientation::Horizontal, -1).0;
    if needs > 350 {
        fail(drill, &format!("the Camera tab needs {needs} px"));
    }
}

/// Put three toasts of two lines each up in a window of 360 px, which leave the bar Shoot is in
/// free.
async fn toasts(window: &Window, picture: Option<&Path>) {
    let (width, height) = (window.window.width(), window.window.height());
    xtest("move 200 5; resize 360 760; sleep 0.5").await;
    for n in 1..=3 {
        window.toast(&format!(
            "Cannot save DSC0000{n}.JPG into the folder that shots land in: it is not there"
        ));
    }
    glib::timeout_future(Duration::from_millis(600)).await;
    let shown = descendants(window.window.upcast_ref());
    let bounds = |w: &gtk::Widget| w.compute_bounds(&window.window);
    let shoot = shown.iter().find(|w| {
        let button = w.downcast_ref::<gtk::Button>().filter(|b| b.is_mapped());
        button.is_some_and(|b| b.action_name().as_deref() == Some("win.shoot"))
    });
    let toasts: Vec<_> = (shown.iter().filter(|w| w.css_name() == "toast"))
        .filter_map(bounds)
        .collect();
    let bar = shoot.and_then(|shoot| shoot.parent());
    let free = bar.as_ref().and_then(bounds).is_some_and(|bar| {
        let covers = |t: &gtk::graphene::Rect| t.intersection(&bar).is_some();
        !toasts.iter().any(covers)
    });
    println!("bench camera toasts={} bar-free={free}", toasts.len());
    if let Some(picture) = picture {
        until(&window.window.downgrade(), || {
            shot(&window.window, &picture.with_extension("toasts.png")).then_some(())
        })
        .await;
    }
    if toasts.len() != 3 || !free {
        fail("camera", "the toasts cover the bar in a window of 360 px");
    }
    xtest(&format!("resize {width} {height}; sleep 0.3")).await;
}

/// Close the Camera tab and wait for its session to close on `fake`.
async fn close(window: &Rc<Window>, camera: &Camera, fake: &Fake) {
    window.close_tab(&camera.page);
    let closed = || {
        let close = [0x03, 0x10];
        (fake.sent().iter())
            .any(|c| c.get(6..8) == Some(&close[..]))
            .then_some(())
    };
    let never = "closing the tab never closed the camera's session";
    soon(&window.window.downgrade(), 10, "camera", never, closed).await;
}

async fn drill(weak: std::rc::Weak<Window>, root: PathBuf, picture: Option<PathBuf>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let win = window.window.downgrade();
    let failed = |why: &str| -> ! { fail("camera", why) };
    let photo = std::fs::read(root.join(PHOTO)).unwrap_or_else(|e| failed(&e.to_string()));
    // As the tab's button and F12 do.
    let shoot = || {
        WidgetExt::activate_action(&window.window, "win.shoot", None)
            .unwrap_or_else(|_| failed("Shoot was not offered"))
    };
    let rel = |path: &PathBuf| {
        path.strip_prefix(&root)
            .unwrap_or(path)
            .display()
            .to_string()
    };

    let first = Fake::new(photo.clone());
    let camera = connect(&window, &first).await;
    let landed = |n: usize| {
        let camera = camera.clone();
        move || (camera.paths.borrow().len() >= n).then_some(())
    };
    shoot();
    soon(&win, 10, "camera", "the first shot never landed", landed(1)).await;
    let dated = rel(&camera.paths.borrow()[0][0]);
    println!("bench camera dated {dated}");
    if dated != DATED {
        failed("the default template filed the shot elsewhere");
    }
    close(&window, &camera, &first).await;

    // The folder holds the template's first number, so the session's first shot takes the next.
    std::fs::write(root.join("tether_001.JPG"), &photo).unwrap_or_else(|e| failed(&e.to_string()));
    window.shell.update(|c| c.import_template = TEMPLATE.into());
    let fake = Fake::new(photo.clone());
    connect(&window, &fake).await;
    live(&window, &camera, &fake).await;
    point(&window, &camera, &fake, picture.as_deref()).await;
    settings(&window, &camera, &fake, picture.as_deref()).await;
    // A camera that finds no focus fires nothing, which the tab says at once, and the names below
    // count no shot for it.
    fake.focus(3);
    let asked = Instant::now();
    shoot();
    let never = "the tab never said that the camera found no focus";
    let said = || toast(&window.window, "No focus");
    soon(&win, 10, "camera", never, said).await;
    println!("bench camera no-focus said {:.0}", ms(asked));
    fake.focus(2);
    shoot();
    soon(
        &win,
        10,
        "camera",
        "the shot from the tab never landed",
        landed(2),
    )
    .await;
    fake.press();
    let never = "the shot fired on the camera never landed";
    soon(&win, 10, "camera", never, landed(3)).await;
    fake.raw(true);
    shoot();
    soon(
        &win,
        10,
        "camera",
        "the RAW+JPEG pair never landed",
        landed(4),
    )
    .await;
    let names: Vec<Vec<String>> = (camera.paths.borrow()[1..].iter())
        .map(|shot| shot.iter().map(rel).collect())
        .collect();
    for (said, names) in ["shot", "fired", "pair"].iter().zip(&names) {
        println!("bench camera {said} {}", names.join(","));
    }
    if names != NAMES.map(|n| n.iter().map(|n| n.to_string()).collect::<Vec<_>>()) {
        failed("the shots took other names");
    }
    let jpegs = NAMES
        .iter()
        .map(|shot| root.join(shot[0]))
        .chain([root.join(DATED)]);
    if !jpegs
        .into_iter()
        .all(|jpeg| std::fs::read(jpeg).is_ok_and(|b| b == photo))
    {
        failed("a shot's file does not hold what the camera sent");
    }
    if first.early() + fake.early() > 0 {
        failed("a shot was read before the camera counted it");
    }
    if fake.busy() > 0 {
        failed("a live-view frame was asked for after the camera said a shot waits in its memory");
    }
    let (addr, password) = ftp(&window, &camera, &photo, picture.as_deref()).await;
    if let Some(picture) = &picture {
        until(&win, || camera.shown().then_some(())).await;
        until(&win, || shot(&window.window, picture).then_some(())).await;
    }
    // The watcher brings them into the grid as any new photo, shown each on its own, since the
    // fake camera's shots share their capture time and so stack as a burst.
    window.stacks.set_active(false);
    let files = || {
        NAMES
            .iter()
            .flat_map(|shot| shot.iter())
            .copied()
            .chain([DATED])
            .chain(FTP)
    };
    let listed = || {
        let shown: Vec<String> = window.grid()?.items().map(|i| i.rel()).collect();
        files()
            .all(|name| shown.iter().any(|rel| rel == name))
            .then_some(())
    };
    soon(
        &win,
        10,
        "camera",
        "the grid never listed the shots",
        listed,
    )
    .await;
    println!("bench camera listed files={}", files().count());
    small(
        &window,
        &camera,
        &photo,
        (addr, &password),
        picture.as_deref(),
    )
    .await;
    toasts(&window, picture.as_deref()).await;
    close(&window, &camera, &fake).await;
    // Closing the tab turns the FTP receiver off, which frees its port.
    let never = "closing the tab never stopped the FTP receiver";
    soon(&win, 10, "camera", never, || {
        TcpStream::connect(addr).is_err().then_some(())
    })
    .await;
    println!("bench camera closed session=closed ftp=closed");
    quit(&win);
}

/// `VIOLETEAR_BENCH_CAMERA_WAITING`: shoot into a folder that cannot be made, which keeps the shots
/// and says so in a banner, have them tried again in vain, see the tab and the window ask before
/// they close, and land them in order from the banner once the folder can be made, whether the
/// camera is still there or not. Then give one up, which closes the tab, and open the library with
/// a pair an FTP receiver left hidden in it, which lands once it can.
pub fn waiting(window: &Rc<Window>, picture: Option<PathBuf>) {
    let started = Cell::new(false);
    after_paint(window, move |window| {
        let Some(root) = ready(window, 1, WAITING) else {
            return false;
        };
        if !started.replace(true) {
            glib::spawn_future_local(waiting_drill(Rc::downgrade(window), root, picture.clone()));
        }
        false
    });
}

const WAITING: &str = "camera-waiting";

async fn waiting_drill(weak: std::rc::Weak<Window>, root: PathBuf, picture: Option<PathBuf>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let win = window.window.downgrade();
    let failed = |why: &str| -> ! { fail(WAITING, why) };
    let photo = std::fs::read(root.join(PHOTO)).unwrap_or_else(|e| failed(&e.to_string()));
    // The next session files its shots into `folder`, which nobody can make while a plain file has
    // its name, not even root, whom a folder's mode does not stop and whom CI runs the drills as.
    let block = |folder: &str| {
        (window.shell).update(|c| c.import_template = format!("{folder}/{TEMPLATE}"));
        std::fs::write(root.join(folder), "").unwrap_or_else(|e| failed(&e.to_string()));
    };
    let unblock = |folder: &str| {
        std::fs::remove_file(root.join(folder)).unwrap_or_else(|e| failed(&e.to_string()));
    };
    let shoot = || {
        WidgetExt::activate_action(&window.window, "win.shoot", None)
            .unwrap_or_else(|_| failed("Shoot was not offered"))
    };
    // Each once what slides or fades in has settled.
    let picture_of = async |name: &str| {
        glib::timeout_future(Duration::from_millis(600)).await;
        if let Some(path) = (picture.as_ref()).map(|p| p.with_extension(format!("{name}.png"))) {
            until(&win, || shot(&window.window, &path).then_some(())).await;
        }
    };
    let click = async |widget: Option<gtk::Widget>| {
        let at = widget.and_then(|w| w.compute_bounds(&window.window));
        let at = at
            .unwrap_or_else(|| failed("nothing to click showed"))
            .center();
        // The window's frame lies between the window and its surface.
        let (dx, dy) = window.window.surface_transform();
        let (x, y) = (f64::from(at.x()) + dx, f64::from(at.y()) + dy);
        xtest(&format!("move {x:.0} {y:.0}; focus; down; up")).await;
    };
    block("waited");
    let fake = Fake::new(photo.clone());
    let camera = connect(&window, &fake).await;
    let within = |parent: &gtk::Widget, found: &dyn Fn(&gtk::Widget) -> bool| {
        descendants(parent).into_iter().find(|w| found(w))
    };
    let banner = within(camera.page.upcast_ref(), &|w| w.is::<adw::Banner>())
        .and_downcast::<adw::Banner>()
        .unwrap_or_else(|| failed("the tab has no banner"));
    let says = |start: &str| {
        let title = banner.title().to_string();
        (banner.is_revealed() && title.starts_with(start)).then_some(title)
    };
    let button = move |banner: &adw::Banner| {
        within(banner.upcast_ref(), &|w| {
            w.is::<gtk::Button>() && w.is_mapped()
        })
    };
    let again = || button(&banner);
    let asked = async |answer: &str| {
        let never = "nothing asked before the shots were lost";
        let alert = soon(&win, 10, WAITING, never, || {
            (window.window.visible_dialog()).and_downcast::<adw::AlertDialog>()
        })
        .await;
        picture_of(answer).await;
        let (heading, body) = (alert.heading(), alert.body());
        // As a click answers, since an `AdwAlertDialog` takes none under Xvfb.
        alert.emit_by_name::<()>("response", &[&answer.split('-').next()]);
        alert.close();
        format!("{:?} {body:?}", heading.unwrap_or_default())
    };

    let grid = window
        .grid()
        .unwrap_or_else(|| failed("the library has no grid"));
    window.bring_child(&grid.page);
    // The camera's own shutter, as Shoot is offered in the tab alone.
    fake.press();
    let never = "no toast said behind the tab that the first shot cannot be saved";
    let toasted = || (window.toasts.up() && says("1 shot waits").is_some()).then_some(());
    soon(&win, 10, WAITING, never, toasted).await;
    window.bring_child(&camera.page);
    let hushed = || (camera.page.is_mapped() && !window.toasts.up()).then_some(());
    let asked_at = Instant::now();
    soon(&win, 10, WAITING, "the toast never went", hushed).await;
    println!("bench camera-waiting toast went {:.0}", ms(asked_at));
    // One stands for 5 s by itself.
    if asked_at.elapsed() > Duration::from_secs(3) {
        failed("the toast stood on over the tab whose banner says the same");
    }
    fake.raw(true);
    shoot();
    let never = "the second shot never waited";
    let said = soon(&win, 10, WAITING, never, || says("2 shots wait")).await;
    println!("bench camera-waiting said {said:?}");
    picture_of("waiting").await;
    // Heard as it is said, as a busy machine may come back from the click once the try is over.
    let tried: Rc<Cell<bool>> = Rc::default();
    let saving = tried.clone();
    banner.connect_title_notify(move |banner| {
        let said = banner.is_revealed() && banner.title() == "Saving 2 shots…";
        if said && button(banner).is_none() {
            saving.set(true);
        }
    });
    click(again()).await;
    let never = "the banner never said without its button that the shots are tried again";
    soon(&win, 10, WAITING, never, || tried.get().then_some(())).await;
    let asked_at = Instant::now();
    let never = "a try in vain lost a shot, or its banner never said why it failed again";
    let failed_again = || says("2 shots wait").filter(|_| again().is_some());
    let said_again = soon(&win, 10, WAITING, never, failed_again).await;
    println!(
        "bench camera-waiting saving again same={} {:.0}",
        said_again == said,
        ms(asked_at)
    );
    if window.toasts.up() {
        failed("a toast said over the tab what its banner says");
    }
    picture_of("again").await;

    xtest("key ctrl+w").await;
    println!(
        "bench camera-waiting tab asked {}",
        asked("cancel-tab").await
    );
    fake.mute();
    let never = "the session never ended with its camera";
    soon(&win, 10, WAITING, never, || (!camera.ready()).then_some(())).await;
    picture_of("gone").await;
    click(within(window.window.upcast_ref(), &|w| {
        w.is::<gtk::Button>() && w.has_css_class("close") && w.is_mapped()
    }))
    .await;
    println!(
        "bench camera-waiting window asked {}",
        asked("cancel-window").await
    );
    // Open Library… on the library open, whose tabs are made anew.
    window.open(&root);
    println!(
        "bench camera-waiting library asked {}",
        asked("cancel-library").await
    );
    glib::timeout_future(Duration::from_millis(600)).await;
    if window.page_of(&camera.page).is_none() || says("2 shots wait").is_none() {
        failed("Cancel lost the shots");
    }

    unblock("waited");
    click(again()).await;
    let never = "the shots never landed once their folder could be made";
    let landed = || (camera.paths.borrow().len() == 2 && !banner.is_revealed()).then_some(());
    soon(&win, 10, WAITING, never, landed).await;
    let names: Vec<String> = (camera.paths.borrow().iter().flatten())
        .map(|path| {
            path.strip_prefix(&root)
                .unwrap_or(path)
                .display()
                .to_string()
        })
        .collect();
    println!("bench camera-waiting landed {}", names.join(","));
    let jpegs = [0, 1].map(|n| std::fs::read(&camera.paths.borrow()[n][0]).unwrap_or_default());
    let expected = ["tether_001.JPG", "tether_002.JPG", "tether_002.ARW"];
    if names != expected.map(|name| format!("waited/{name}")) || jpegs != [&*photo; 2] {
        failed("the shots that waited landed out of order or changed");
    }
    picture_of("landed").await;

    block("given-up");
    let last = Fake::new(photo.clone());
    connect(&window, &last).await;
    shoot();
    let never = "the shot to give up never waited";
    soon(&win, 10, WAITING, never, || says("1 shot waits")).await;
    xtest("key ctrl+w").await;
    let said = asked("discard").await;
    let never = "Discard never closed the tab";
    let closed = || window.page_of(&camera.page).is_none().then_some(());
    soon(&win, 10, WAITING, never, closed).await;
    unblock("given-up");
    // A tab that came back would do so as the session ends.
    glib::timeout_future(Duration::from_millis(600)).await;
    let kept = camera.paths.borrow().len();
    println!(
        "bench camera-waiting discarded {said} landed={kept} closed={}",
        closed().is_some()
    );
    if kept != 2 || closed().is_none() {
        failed("a shot given up landed or brought the tab back");
    }

    // A pair an FTP receiver took as the app ended, whose library opens again.
    let held = ["1-DSC00030.JPG", "2-DSC00030.ARW"];
    let held = held.map(|name| root.join(format!(".violetear-ftp-{name}")));
    for (path, bytes) in held.iter().zip([&photo[..], b"raw"]) {
        std::fs::write(path, bytes).unwrap_or_else(|e| failed(&e.to_string()));
    }
    block("left");
    window.open(&root);
    let never = "no toast said that the photos left behind cannot be saved";
    let said = soon(&win, 10, WAITING, never, || {
        toast(&window.window, "DSC00030.JPG")
    })
    .await;
    println!("bench camera-waiting left said {said:?}");
    if !held.iter().all(|path| path.exists()) {
        failed("a photo left behind that could not be saved is gone");
    }
    unblock("left");
    window.open(&root);
    let landed = ["JPG", "ARW"].map(|ext| root.join(format!("left/tether_001.{ext}")));
    let never = "the photos left behind never landed as their library opened";
    soon(&win, 10, WAITING, never, || {
        (landed.iter().all(|path| path.exists()) && !held.iter().any(|path| path.exists()))
            .then_some(())
    })
    .await;
    println!("bench camera-waiting left landed");
    quit(&win);
}

/// The MAC address the Wi-Fi drill connects to, in the form it is kept in.
const MAC: &str = "ac:89:95:12:34:56";

/// A key trusted before for the address the Wi-Fi drill finds changed, made up for it.
const OTHER_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA/fjEgkp6yM1eaLSa5vsFBwyIT5DJLgiM9fAqrJziY4";

/// `VIOLETEAR_BENCH_CAMERA_WIFI`: Connect over Wi-Fi… to an address whose key was trusted before as
/// another, which stops at the changed key, then to a MAC address typed with dashes in upper case,
/// which shows the fingerprint to compare, and Trust and Connect with Remember off, which connects
/// the fake camera over PTP/IP in the Camera tab and shoots once, keeping the camera and its key
/// but no password, and close the tab. The dialog opened again then stops at another key kept for
/// that camera until a click on its row's button forgets it, and shows the fingerprint to compare.
/// Connected again, the camera drops and offers another key, at which Reconnect stops on the key's
/// page, and a key that cannot be taken out of violetear's known_hosts keeps its camera.
pub fn wifi(window: &Rc<Window>, picture: Option<PathBuf>) {
    let started = Cell::new(false);
    after_paint(window, move |window| {
        let Some(root) = ready(window, 1, "camera-wifi") else {
            return false;
        };
        if !started.replace(true) {
            glib::spawn_future_local(wifi_drill(Rc::downgrade(window), root, picture.clone()));
        }
        false
    });
}

async fn wifi_drill(weak: std::rc::Weak<Window>, root: PathBuf, picture: Option<PathBuf>) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let win = window.window.downgrade();
    let failed = |why: &str| -> ! { fail("camera-wifi", why) };
    let photo = std::fs::read(root.join(PHOTO)).unwrap_or_else(|e| failed(&e.to_string()));
    let fake = Fake::new(photo);
    let addr =
        violetear_camera::serve_ptpip(fake.clone()).unwrap_or_else(|e| failed(&e.to_string()));
    Dialog::stand_in(addr.port());
    let state = violetear_core::paths::state_dir();
    let known = state.join("camera_known_hosts");
    std::fs::create_dir_all(&state).unwrap_or_else(|e| failed(&e.to_string()));
    std::fs::write(&known, format!("changed.invalid {OTHER_KEY}\n"))
        .unwrap_or_else(|e| failed(&e.to_string()));
    // Each picture once the dialog's animation has settled.
    let picture_of = async |name: &str| {
        let Some(path) = picture
            .as_ref()
            .map(|p| p.with_extension(format!("{name}.png")))
        else {
            return;
        };
        glib::timeout_future(Duration::from_millis(600)).await;
        until(&win, || shot(&window.window, &path).then_some(())).await;
    };
    // Nothing slides, so a button that a frame left where it was stays there.
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    let dialog = crate::camera::wifi::ask(&window);
    picture_of("empty").await;
    // The camera of the MAC address below, remembered by its IP address in another window.
    let by_ip = "192.0.2.20";
    window.shell.update(|c| {
        c.cameras.push(WifiCamera {
            address: by_ip.into(),
            user: "drill".into(),
            fingerprint: ssh::fingerprint(STAND_IN_KEY).unwrap_or_default(),
        })
    });
    let kept = std::fs::read_to_string(&known).unwrap_or_default();
    std::fs::write(&known, format!("{kept}{by_ip} {STAND_IN_KEY}\n"))
        .unwrap_or_else(|e| failed(&e.to_string()));
    let listed = remove_of(&dialog).is_some();
    println!("bench camera-wifi followed listed={listed}");
    if !listed {
        failed("the dialog never listed a camera remembered while it is open");
    }

    dialog.fill("changed.invalid", "drill", "drill password", false);
    if !dialog.press() {
        failed("Connect was not offered");
    }
    let never = "the changed key never stopped the connection";
    let print = soon(&win, 10, "camera-wifi", never, || match dialog.state() {
        (Some(print), true, _) => Some(print),
        _ => None,
    })
    .await;
    println!("bench camera-wifi changed fingerprint={print}");
    if dialog.press() {
        failed("Trust and Connect was offered at a changed key");
    }
    picture_of("changed").await;
    dialog.back();
    if dialog.press() {
        failed("Connect was offered again at a changed key");
    }

    dialog.fill("AC-89-95-12-34-56", "drill", "drill password", false);
    picture_of("mac").await;
    if !dialog.press() {
        failed("Connect was not offered for another address");
    }
    let never = "the fingerprint to compare never showed";
    let print = soon(&win, 10, "camera-wifi", never, || match dialog.state() {
        (Some(print), false, _) => Some(print),
        _ => None,
    })
    .await;
    println!("bench camera-wifi compare fingerprint={print}");
    if Some(print) != ssh::fingerprint(STAND_IN_KEY) {
        failed("the dialog showed another fingerprint than the camera's key has");
    }
    picture_of("fingerprint").await;

    let asked = Instant::now();
    if !dialog.press() {
        failed("Trust and Connect was not offered");
    }
    let never = "the fake camera never connected over Wi-Fi";
    let camera = soon(&win, 10, "camera-wifi", never, || camera_of(&window)).await;
    println!("bench camera-wifi connected {:.0}", ms(asked));
    WidgetExt::activate_action(&window.window, "win.shoot", None)
        .unwrap_or_else(|_| failed("Shoot was not offered"));
    let landed = || camera.paths.borrow().first().cloned();
    let shot_paths = soon(&win, 10, "camera-wifi", "the shot never landed", landed).await;
    let rel = shot_paths[0].strip_prefix(&root).unwrap_or(&shot_paths[0]);
    println!("bench camera-wifi shot {}", rel.display());
    if rel != std::path::Path::new(DATED) {
        failed("the shot over Wi-Fi was filed elsewhere than by the import's template");
    }
    // The camera and its key are kept whatever Remember says, which keeps only the password, under
    // the MAC address in the one form it is kept in.
    let cameras: Vec<String> = (window.shell.config.borrow().cameras.iter())
        .map(|c| c.address.clone())
        .collect();
    let key =
        std::fs::read_to_string(&known).is_ok_and(|k| k.contains(&format!("{MAC} {STAND_IN_KEY}")));
    println!(
        "bench camera-wifi kept cameras={} key={key}",
        cameras.join(",")
    );
    if cameras != [MAC] || !key {
        failed("the camera or its key was not kept");
    }
    let trusted = std::fs::read_to_string(&known).unwrap_or_default();
    println!("bench camera-wifi once keys={}", trusted.lines().count());
    if trusted.lines().count() != 1 {
        failed("the camera's other address or an address with no table kept its key");
    }
    if let Some(picture) = &picture {
        until(&win, || camera.shown().then_some(())).await;
        until(&win, || shot(&window.window, picture).then_some(())).await;
    }
    close(&window, &camera, &fake).await;
    println!("bench camera-wifi closed session=closed");

    std::fs::write(&known, format!("{MAC} {OTHER_KEY}\n"))
        .unwrap_or_else(|e| failed(&e.to_string()));
    let dialog = crate::camera::wifi::ask(&window);
    picture_of("forget").await;
    dialog.fill(MAC, "drill", "drill password", false);
    dialog.press();
    let never = "the remembered camera's changed key never stopped the connection";
    let changed = || dialog.state().1.then_some(());
    soon(&win, 10, "camera-wifi", never, changed).await;
    // The place of the button that forgets a camera, once a click there meets it and a frame has
    // left it there, as the dialog takes a few to open or to go back.
    let place = async |dialog: &Dialog| {
        let place = || {
            let button = remove_of(dialog)?;
            let at = button.compute_bounds(&window.window)?.center();
            let (x, y) = (at.x().into(), at.y().into());
            let met = window.window.pick(x, y, gtk::PickFlags::DEFAULT)?;
            met.is_ancestor(&button).then_some(at)
        };
        let asked = Instant::now();
        loop {
            let before = place();
            next_frame(&window).await;
            if let Some(at) = place().filter(|at| before == Some(*at)) {
                return at;
            }
            if asked.elapsed() > Duration::from_secs(10) {
                failed("the remembered camera has no button that forgets it");
            }
        }
    };
    dialog.back();
    place(&dialog).await;
    picture_of("said").await;
    let in_view = dialog.said_in_view();
    println!(
        "bench camera-wifi said {:?} in-view={in_view}",
        dialog.state().2
    );
    if !in_view {
        failed("why the dialog stopped was out of view with a camera remembered");
    }
    let remove = async |dialog: &Dialog| {
        let at = place(dialog).await;
        // The window's frame lies between the window and its surface.
        let (dx, dy) = window.window.surface_transform();
        let (x, y) = (f64::from(at.x()) + dx, f64::from(at.y()) + dy);
        xtest(&format!("move {x:.0} {y:.0}; down; up")).await;
    };
    remove(&dialog).await;
    // The private bus has no keyring, while the row, were it activated, would say it cannot read
    // the password.
    let never = "the dialog never said that the forgotten camera's password stays in the keyring";
    let said = "Cannot forget the camera: its password stays in the keyring";
    let unkept = || dialog.state().2.starts_with(said).then_some(());
    soon(&win, 10, "camera-wifi", never, unkept).await;
    let cameras = window.shell.config.borrow().cameras.len();
    let key = std::fs::read_to_string(&known).is_ok_and(|k| k.contains(MAC));
    let listed = dialog.remembered().is_visible();
    println!("bench camera-wifi forgot cameras={cameras} key={key} listed={listed}");
    if cameras != 0 || key || listed {
        failed("the camera forgotten, its key or its row was kept");
    }
    if !dialog.press() {
        failed("Connect was not offered once the camera was forgotten");
    }
    let never = "the forgotten camera's fingerprint to compare never showed";
    let compare = || matches!(dialog.state(), (Some(_), false, _)).then_some(());
    soon(&win, 10, "camera-wifi", never, compare).await;

    // Connected, dropped and reset, the camera offers another key as Reconnect logs in again.
    let addr =
        violetear_camera::serve_ptpip(fake.clone()).unwrap_or_else(|e| failed(&e.to_string()));
    Dialog::stand_in(addr.port());
    dialog.press();
    let never = "the forgotten camera never connected again";
    soon(&win, 10, "camera-wifi", never, || camera_of(&window)).await;
    fake.mute();
    Dialog::offer(OTHER_KEY);
    let never = "the session never ended with its camera";
    let (camera, reconnect) = soon(&win, 10, "camera-wifi", never, || {
        let camera = window.camera.borrow().clone()?;
        let button = (descendants(camera.page.upcast_ref()).into_iter())
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .find(|b| b.is_mapped() && b.label().as_deref() == Some("_Reconnect"))?;
        Some((camera, button))
    })
    .await;
    fits("camera-wifi", &camera);
    reconnect.emit_clicked();
    let never = "Reconnect never showed the page of a changed key";
    let (dialog, print) = soon(&win, 10, "camera-wifi", never, || {
        let dialog = window.wifi.borrow().upgrade()?;
        let (print, changed, _) = dialog.state();
        print.filter(|_| changed).map(|print| (dialog, print))
    })
    .await;
    let trusts = dialog.press();
    println!("bench camera-wifi reconnect changed fingerprint={print} trusts={trusts}");
    if Some(print) != ssh::fingerprint(OTHER_KEY) || trusts || camera_of(&window).is_some() {
        failed("Reconnect took a changed key or showed another one's fingerprint");
    }
    picture_of("reconnect").await;

    // A key that cannot be taken out keeps its camera, to be forgotten again.
    dialog.back();
    let cameras = || window.shell.config.borrow().cameras.len();
    std::fs::remove_file(&known)
        .and_then(|()| std::fs::create_dir(&known))
        .unwrap_or_else(|e| failed(&e.to_string()));
    remove(&dialog).await;
    let never = "no toast said that the camera's key stays";
    let said = soon(&win, 10, "camera-wifi", never, || {
        let open = window.window.visible_dialog()?;
        toast(&open, "Cannot forget the camera’s key: ")
    })
    .await;
    println!(
        "bench camera-wifi stays cameras={} said={said:?}",
        cameras()
    );
    if cameras() != 1 || remove_of(&dialog).is_none() {
        failed("a camera whose key stays lost its table or its row");
    }
    picture_of("stays").await;
    std::fs::remove_dir(&known).unwrap_or_else(|e| failed(&e.to_string()));
    remove(&dialog).await;
    let never = "the camera was never forgotten once its key could be";
    let forgotten = || (cameras() == 0 && remove_of(&dialog).is_none()).then_some(());
    soon(&win, 10, "camera-wifi", never, forgotten).await;
    println!("bench camera-wifi forgotten cameras={}", cameras());
    quit(&win);
}

/// The Camera tab's session, once it is up.
fn camera_of(window: &Window) -> Option<Rc<Camera>> {
    window.camera.borrow().clone().filter(|c| c.ready())
}

/// The button that forgets the first camera `dialog` lists.
fn remove_of(dialog: &Dialog) -> Option<gtk::Widget> {
    (descendants(dialog.remembered().upcast_ref()).into_iter())
        .find(|w| w.tooltip_text().as_deref() == Some("Remove"))
}

/// Turn the FTP receiver on at any free port, whose page takes the live view's place, and have
/// Camera asked for turn it off, which brings the live view back. Then upload a RAW+JPEG pair to it
/// slowly over two connections at once, as an a7C II does, which the page tells of as it comes,
/// Camera leaves alone and lands as the counting template's next shot beside the USB session's, and
/// answer the receiver's address.
async fn ftp(
    window: &Rc<Window>,
    camera: &Rc<Camera>,
    photo: &[u8],
    picture: Option<&Path>,
) -> (SocketAddr, String) {
    let win = window.window.downgrade();
    let failed = |why: &str| -> ! { fail("camera", why) };
    let shows = |text: &str| {
        (descendants(camera.page.upcast_ref()).iter())
            .filter(|w| w.is_mapped())
            .filter_map(|w| w.downcast_ref::<gtk::Label>())
            .any(|label| label.text().lines().any(|line| line == text))
    };
    let picture_of = async |name: &str| {
        if let Some(path) = picture.map(|p| p.with_extension(format!("{name}.png"))) {
            glib::timeout_future(Duration::from_millis(400)).await;
            let fades = |w: &gtk::Widget| {
                (w.downcast_ref::<gtk::Stack>()).is_some_and(|stack| stack.is_transition_running())
            };
            let page = camera.page.upcast_ref();
            until(&win, || {
                (!descendants(page).iter().any(fades)).then_some(())
            })
            .await;
            until(&win, || shot(&window.window, &path).then_some(())).await;
        }
    };
    let details = |title: &str| {
        let connects = ["Try Again", "Reconnect", "Connect over Wi-Fi…", "ISO"];
        (shows(title) && shows("Host Name") && !connects.iter().any(|text| shows(text)))
            .then_some(())
    };
    let on = async || {
        let never = "the FTP receiver never started";
        let server = soon(&win, 10, "camera", never, || camera.receive_anywhere()).await;
        let never = "FTP Transfer's page never took the stage, or shows a button to connect";
        soon(&win, 10, "camera", never, || {
            details("Waiting for the Camera").filter(|()| shows(&server.1))
        })
        .await;
        server
    };
    let ask = || {
        WidgetExt::activate_action(&window.window, "win.camera", None)
            .unwrap_or_else(|_| failed("Camera was not offered"))
    };
    // The first start asks the keyring, and Camera turns the switch off before it answers.
    let started = camera.receive_anywhere().is_some();
    ask();
    glib::timeout_future(Duration::from_millis(300)).await;
    if started || shows("Host Name") {
        failed("FTP Transfer started though it was turned off before the keyring answered");
    }
    let (_, password) = on().await;
    let paused = camera.frames.get();
    picture_of("ftp-waiting").await;
    ask();
    let never = "the live view and its strip never came back as Camera turned FTP Transfer off";
    soon(&win, 10, "camera", never, || {
        (camera.frames.get() > paused + 1 && shows("ISO") && !shows("Host Name")).then_some(())
    })
    .await;
    let server = on().await;
    if server.1 != password {
        failed("FTP Transfer took another password as it went on again");
    }
    let paused = camera.frames.get();

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, server.0));
    // Content of its own, since a copy of the shots before it would count as sent again, and as
    // much as shows in MB.
    let (asked, jpeg) = (Instant::now(), [photo, &[0; 8_000_000]].concat());
    let mb = |bytes: usize| format!("{:.1} MB", bytes as f64 / 1e6);
    let (half, whole) = (mb(jpeg.len() / 2), mb(jpeg.len()));
    let upload = |name: &'static str, bytes: Vec<u8>, pause| {
        let password = password.clone();
        std::thread::spawn(move || {
            let pause = Duration::from_millis(pause);
            violetear_camera::ftp::upload(addr, &password, &[(name, &bytes)], pause)
        })
    };
    let uploading = [
        upload("DSC00010.JPG", jpeg, 1500),
        upload("DSC00010.ARW", vec![0x49; 6_000_000], 3000),
    ];
    let never = "the page never showed the two files on their way with half of their bytes";
    soon(&win, 10, "camera", never, || {
        let shown = [
            "Receiving Photos",
            "DSC00010.JPG",
            &half,
            "DSC00010.ARW",
            "3.0 MB",
        ];
        (shown.iter().all(|text| shows(text)) && !shows("Host Name")).then_some(())
    })
    .await;
    ask();
    picture_of("ftp-sending").await;
    let never = "the page never showed the first file whole beside the second";
    soon(&win, 10, "camera", never, || {
        (shows(&whole) && shows("3.0 MB") && shows("1 so far")).then_some(())
    })
    .await;
    let landed = || (camera.paths.borrow().len() >= 5).then_some(());
    soon(&win, 10, "camera", "the FTP upload never landed", landed).await;
    let took = ms(asked);
    let never = "the page never went back to the camera's settings after the transfer";
    soon(&win, 10, "camera", never, || details("1 Photo Received")).await;
    picture_of("ftp-over").await;
    println!(
        "bench camera ftp page sending={half},{whole} over=1 frames={}",
        camera.frames.get() - paused
    );
    // One on its way as the switch went on may still show.
    if camera.frames.get() > paused + 1 {
        failed("the live view went on behind FTP Transfer's page");
    }
    let ended = uploading.map(|upload| match upload.join() {
        Ok(Ok(ended)) => ended.concat(),
        _ => failed("the FTP upload failed"),
    });
    let root = window
        .library()
        .and_then(|l| Some(l.local()?.root().to_path_buf()));
    let names: Vec<String> = (camera.paths.borrow()[4].iter())
        .map(|p| {
            let rel = root.as_deref().and_then(|root| p.strip_prefix(root).ok());
            rel.unwrap_or(p).display().to_string()
        })
        .collect();
    let codes: Vec<&str> = ended.iter().map(|e| e.get(..3).unwrap_or(e)).collect();
    println!(
        "bench camera ftp {} replies={} landed {took:.0}",
        names.join(","),
        codes.join(",")
    );
    if names != FTP || codes != ["226", "226"] {
        fail(
            "camera",
            "the FTP upload did not land as the next shot of the template",
        );
    }
    (addr, password)
}

/// The name the small copy of a shot takes, and its original after it.
const SMALL: &str = "tether_006.JPG";
/// The name the original takes where the Trash refuses its small copy.
const BESIDE: &str = "tether_007.JPG";

/// Upload a camera's small copy of a shot and then its original by FTP, as an a7C II sends a
/// remote shot at 2M and FTP Transfer its original later, and print `bench camera small <name>
/// <w>x<h> trashed=<bool> tiles=<n>` once the original took the small copy's name and tile with
/// the small copy in the scratch Trash, or landed beside it where GIO refuses a file on a system
/// mount such as a `/tmp` on tmpfs, with pictures of the grid before and after
/// (`<file>.small-before.png`, `<file>.small-after.png`).
async fn small(
    window: &Rc<Window>,
    camera: &Rc<Camera>,
    photo: &[u8],
    (addr, password): (SocketAddr, &str),
    picture: Option<&Path>,
) {
    let win = window.window.downgrade();
    let failed = |why: &str| -> ! { fail("camera", why) };
    let data = glib::user_data_dir();
    if !data.starts_with("/tmp") {
        failed(&format!("the trash would be under {}", data.display()));
    }
    let pixels =
        image::load_from_memory(photo).map_or_else(|e| failed(&e.to_string()), |p| p.to_rgb8());
    let (width, height) = pixels.dimensions();
    let shrunk = image::imageops::thumbnail(&pixels, width / 4, height / 4);
    let copies = [&shrunk, &pixels].map(|p| violetear_core::testing::camera_jpeg(p, "123"));
    let Some(root) = (window.library()).and_then(|l| Some(l.local()?.root().to_path_buf())) else {
        failed("the library is not here");
    };
    let Some(grid) = window.grid() else {
        failed("the library has no grid");
    };
    let picture_of = async |name: &str| {
        if let Some(path) = picture.map(|p| p.with_extension(format!("{name}.png"))) {
            window.bring_child(&grid.page);
            window.pick_photo(SMALL, false);
            glib::timeout_future(Duration::from_millis(600)).await;
            until(&win, || shot(&window.window, &path).then_some(())).await;
            window.bring_child(&camera.page);
        }
    };
    let holds = |rel: &str, size: usize| {
        let held = window.library().and_then(|l| l.photo(rel).ok().flatten());
        held.is_some_and(|held| held.size == size as u64)
    };
    for (n, copy) in copies.iter().enumerate() {
        let (password, sending) = (password.to_string(), copy.clone());
        let sent = std::thread::spawn(move || {
            let files = [("DSC00011.JPG", &sending[..])];
            violetear_camera::ftp::upload(addr, &password, &files, Duration::ZERO)
        });
        let never = "an upload of the small copy or its original never landed";
        soon(&win, 10, "camera", never, || {
            (camera.paths.borrow().len() > 5 + n).then_some(())
        })
        .await;
        if !matches!(sent.join(), Ok(Ok(_))) {
            failed("an upload of the small copy or its original failed");
        }
        let never = "the grid never showed the small copy or its original";
        soon(&win, 10, "camera", never, || {
            (holds(SMALL, copy.len()) || n == 1 && holds(BESIDE, copy.len())).then_some(())
        })
        .await;
        picture_of(["small-before", "small-after"][n]).await;
    }
    let trashed = data.join("Trash/files").join(SMALL).is_file();
    let tiles = descendants(camera.page.upcast_ref())
        .iter()
        .filter_map(|w| w.tooltip_text())
        .filter(|t| {
            t.lines()
                .next()
                .is_some_and(|rel| [SMALL, BESIDE].contains(&rel))
        })
        .count();
    println!("bench camera small {SMALL} {width}x{height} trashed={trashed} tiles={tiles}");
    let read = |rel: &str| std::fs::read(root.join(rel)).ok();
    let (small, original) = (Some(copies[0].clone()), Some(copies[1].clone()));
    let took = trashed && read(SMALL) == original && read(BESIDE).is_none() && tiles == 1;
    let beside = !trashed && read(SMALL) == small && read(BESIDE) == original && tiles == 2;
    if !took && !beside {
        failed(
            "the original neither took its small copy's place, name and tile with the small copy in the Trash nor landed beside it",
        );
    }
}

/// Count the live view's frames shown and the fake camera's handed over for [`COUNTED`], with the
/// longest the main loop went without a turn meanwhile, then bring the grid to the front and see
/// no frame fetched, and the Camera tab back and see frames again.
async fn live(window: &Rc<Window>, camera: &Rc<Camera>, fake: &Fake) {
    let win = window.window.downgrade();
    let never = "the live view never showed a frame";
    soon(&win, 10, "camera", never, || {
        (camera.frames.get() > 0).then_some(())
    })
    .await;
    // A tick every 2 ms, as the tree drill counts its stalls.
    let (last, stall) = (
        Rc::new(Cell::new(Instant::now())),
        Rc::new(Cell::new(0.0f64)),
    );
    let ticker = glib::timeout_add_local(Duration::from_millis(2), {
        let (last, stall) = (last.clone(), stall.clone());
        move || {
            stall.set(stall.get().max(ms(last.replace(Instant::now()))));
            glib::ControlFlow::Continue
        }
    });
    let (shown, handed, start) = (camera.frames.get(), fake.frames(), Instant::now());
    glib::timeout_future(COUNTED).await;
    ticker.remove();
    let secs = start.elapsed().as_secs_f64();
    println!(
        "bench camera live fps={:.1} camera-fps={:.1} longest-stall {:.1}",
        f64::from(camera.frames.get() - shown) / secs,
        f64::from(fake.frames() - handed) / secs,
        stall.get()
    );
    let Some(grid) = window.grid() else {
        fail("camera", "the library has no grid");
    };
    window.bring_child(&grid.page);
    // A frame on its way when the tab left may still land.
    glib::timeout_future(Duration::from_millis(200)).await;
    let paused = fake.frames();
    glib::timeout_future(Duration::from_millis(500)).await;
    let fetched = fake.frames() - paused;
    window.bring_child(&camera.page);
    let never = "the live view never came back with the tab";
    soon(&win, 10, "camera", never, || {
        (fake.frames() > paused + 1).then_some(())
    })
    .await;
    println!("bench camera paused fetched={fetched} resumed=true");
    if fetched > 0 {
        fail(
            "camera",
            "the live view went on with the tab behind the grid",
        );
    }
}

/// Half the width of the AF frame the a7C II drew with its focus area Center and at a touch, as
/// fractions of the image.
const AF_CENTER: f64 = 100_352.0 / 655_360.0 / 2.0;
const AF_TOUCH: f64 = 69_632.0 / 655_360.0 / 2.0;

/// Click on the live view by real input: at a point, which reaches the fake camera on its grid and
/// shows its AF frame there in green with the button to cancel it, on the bar beside the image,
/// which does nothing, three times while the camera seeks focus, of which the last counts, and on
/// the button, which gives the camera its own focus area back.
async fn point(window: &Rc<Window>, camera: &Rc<Camera>, fake: &Fake, picture: Option<&Path>) {
    let win = window.window.downgrade();
    let failed = |why: &str| -> ! { fail("camera", why) };
    let picture_of = async |name: &str| {
        if let Some(path) = picture.map(|p| p.with_extension(format!("{name}.png"))) {
            // Once the stage has faded over to the live view.
            glib::timeout_future(Duration::from_millis(400)).await;
            until(&win, || shot(&window.window, &path).then_some(())).await;
        }
    };
    let click = async |at: Option<(f64, f64)>| {
        let (x, y) = at.unwrap_or_else(|| fail("camera", "nothing to click was on the live view"));
        // The window's frame lies between the window and its surface.
        let (dx, dy) = window.window.surface_transform();
        xtest(&format!("move {:.0} {:.0}; down; up", x + dx, y + dy)).await;
    };
    // The left edge of the AF frame around a point of the grid, or around the centre.
    let green = |(x, y): (u16, u16)| {
        let at = (f64::from(x) / 640.0 - AF_TOUCH, f64::from(y) / 480.0);
        (camera.colour(at.0, at.1)).is_some_and(|[r, g, b]| g > 180 && r < 100 && b < 140)
    };
    let white = || {
        (camera.colour(0.5 - AF_CENTER, 0.5))
            .is_some_and(|colour| colour == [255; 3])
            .then_some(())
    };
    let never = "the camera's AF frame never showed over the live view";
    soon(&win, 10, "camera", never, white).await;
    if camera.cancel_at().is_some() {
        failed("the button to cancel a point showed with none");
    }
    picture_of("idle").await;

    let asked = Instant::now();
    click(camera.place(0.25, 0.3)).await;
    let focused = || {
        let at = *fake.touches().last()?;
        (green(at) && camera.cancel_at().is_some()).then_some(at)
    };
    let never = "a click on the live view never focused there in green with a button to cancel it";
    let (x, y) = soon(&win, 10, "camera", never, focused).await;
    println!("bench camera point at={x},{y} focused {:.0}", ms(asked));
    // The pointer stands on whole pixels, so a grid point off at most.
    if x.abs_diff(160) > 1 || y.abs_diff(144) > 1 {
        failed("a click on the live view reached the camera at another point");
    }
    picture_of("focused").await;

    click(camera.bar()).await;
    glib::timeout_future(Duration::from_millis(300)).await;
    if fake.touches().len() > 1 {
        failed("a click beside the live view's image reached the camera");
    }

    // Three clicks, the last two while the camera seeks focus for the first.
    fake.focus(5);
    click(camera.place(0.5, 0.5)).await;
    let taken = |n: usize| move || (fake.touches().len() >= n).then_some(());
    let never = "a second click on the live view never reached the camera";
    soon(&win, 10, "camera", never, taken(2)).await;
    click(camera.place(0.6, 0.6)).await;
    click(camera.place(0.75, 0.25)).await;
    fake.focus(2);
    let never = "the last of three clicks never focused";
    let last = || focused().filter(|(x, _)| x.abs_diff(480) <= 1);
    let (x, y) = soon(&win, 10, "camera", never, last).await;
    let touches = fake.touches().len();
    println!("bench camera point newest={x},{y} touches={touches}");
    if touches != 3 {
        failed("a click the camera had no time for was queued");
    }

    click(camera.cancel_at()).await;
    let never = "the button never gave the camera its own focus area back";
    soon(&win, 10, "camera", never, || {
        white().filter(|()| camera.cancel_at().is_none())
    })
    .await;
    println!("bench camera point cancelled");

    // A camera set to manual focus and one that takes no point are sent none, and the tab says why.
    // Each click is at a place of its own, as the second of a double click asks for nothing.
    let refused = async |x: f64, why: &str| {
        click(camera.place(x, 0.3)).await;
        let never = format!("no toast said {why:?}");
        let said = || toast(&window.window, &format!("Cannot focus there: {why}"));
        let said = soon(&win, 10, "camera", &never, said).await;
        println!("bench camera point said {said:?}");
    };
    fake.change(FOCUS_MODE, 1);
    refused(0.25, "the camera is set to manual focus").await;
    fake.change(FOCUS_MODE, 0x8005);
    fake.touchable(false);
    refused(0.6, "the camera takes no focus point right now").await;
    fake.touchable(true);
    if fake.touches().len() != touches {
        failed("a click the camera has no use for reached it");
    }
}

/// Pick ISO 400, which shows as asked until the fake camera reports it a few reads later, then ISO
/// 800 and ISO 400 again while the camera holds it, which stays asked past the first pick's
/// timer until its own gives up on it, then turn its shutter dial and give it a lens of other
/// apertures, which the strip follows.
async fn settings(window: &Rc<Window>, camera: &Rc<Camera>, fake: &Fake, picture: Option<&Path>) {
    let win = window.window.downgrade();
    let never = "the strip never showed the camera's settings";
    soon(&win, 10, "camera", never, || camera.dial(ISO)).await;
    fits("camera", camera);
    let asked = Instant::now();
    if !camera.pick(ISO, 400) {
        fail("camera", "ISO 400 is not among the strip's choices");
    }
    let pending = camera
        .dial(ISO)
        .is_some_and(|(label, pending, _, _)| label == "400" && pending);
    let applied = || camera.dial(ISO).filter(|(_, pending, _, _)| !pending);
    let (label, ..) = soon(&win, 10, "camera", "ISO 400 never applied", applied).await;
    println!(
        "bench camera set ISO={label} pending={pending} applied {:.0}",
        ms(asked)
    );
    if label != "400" || !pending {
        fail(
            "camera",
            "ISO 400 did not show as asked until the camera took it",
        );
    }
    repick(&win, camera, fake, asked).await;
    // ISO 800 picked and taken back before the camera reports it.
    fake.hold(true);
    camera.pick(ISO, 800);
    camera.pick(ISO, 400);
    fake.hold(false);
    let from = fake.frames();
    let never = "the live view stopped after a pick was taken back";
    soon(&win, 10, "camera", never, || {
        (fake.frames() > from + 20).then_some(())
    })
    .await;
    let ended = camera
        .dial(ISO)
        .map(|(label, pending, ..)| (label, pending));
    println!("bench camera taken-back {ended:?}");
    if ended != Some(("400".into(), false)) {
        fail("camera", "the camera did not end at the value picked last");
    }
    fake.change(SHUTTER_SPEED, 0x1_00fa);
    fake.choices(F_NUMBER, &APERTURES);
    let followed = || {
        let (shutter, ..) = camera.dial(SHUTTER_SPEED)?;
        let (aperture, _, listed, _) = camera.dial(F_NUMBER)?;
        (shutter == "1/250" && listed == APERTURES.len()).then_some((shutter, aperture, listed))
    };
    let never = "the strip never followed the camera's dial and lens";
    let (shutter, aperture, listed) = soon(&win, 10, "camera", never, followed).await;
    // The shutter speeds, more than the list shows at once, pop up with the one selected in the
    // middle from the first frame painted on.
    let list = (camera.open(SHUTTER_SPEED))
        .unwrap_or_else(|| fail("camera", "the shutter speed's dropdown popped up no list"));
    let painted = Rc::new(Cell::new(None));
    let first = painted.clone();
    list.connect_map(move |list| {
        let (weak, first) = (list.downgrade(), first.clone());
        let Some(clock) = list.frame_clock() else {
            return;
        };
        clock.connect_after_paint(move |_| {
            let sized = |l: &gtk::ListView| l.vadjustment().is_some_and(|a| a.page_size() > 0.0);
            if first.get().is_none()
                && let Some(list) = weak.upgrade().filter(sized)
            {
                first.set(Some(selected_in_middle(&list)));
            }
        });
    });
    let never = "the shutter speed's list was never painted";
    let shown = soon(&win, 10, "camera", never, || painted.get()).await;
    let Some((row, rows)) = shown else {
        fail(
            "camera",
            "the shutter speed's list was painted first with the speed selected out of its middle",
        );
    };
    println!("bench camera opened shutter row={row} rows={rows} in-middle=true");
    let popover = (list.ancestor(gtk::Popover::static_type())).and_downcast::<gtk::Popover>();
    if let (Some(picture), Some(popover)) = (picture, &popover) {
        let path = picture.with_extension("dropdown.png");
        until(&win, || shot(popover, &path).then_some(())).await;
    }
    if let Some(popover) = popover {
        popover.popdown();
    }
    // The recording's mode lets the camera alone set its exposure compensation.
    let exposure = camera
        .dial(EXPOSURE_BIAS)
        .is_some_and(|(.., sensitive)| !sensitive);
    println!(
        "bench camera followed shutter={shutter} aperture={aperture} apertures={listed} \
         exposure-shown-only={exposure}"
    );
    if !exposure {
        fail(
            "camera",
            "the camera's own exposure compensation could be set from the strip",
        );
    }
}

/// The selected row of `list` and how many rows it holds, where that row shows in the middle, or as
/// near to it as the list's ends allow, while the rows do not all fit.
fn selected_in_middle(list: &gtk::ListView) -> Option<(u32, u32)> {
    let selection = list.model().and_downcast::<gtk::SingleSelection>()?;
    let adjustment = list.vadjustment()?;
    if adjustment.upper() <= adjustment.page_size() {
        return None;
    }
    let mut child = list.first_child();
    while let Some(row) = child {
        if row.state_flags().contains(gtk::StateFlags::SELECTED) {
            let bounds = row.compute_bounds(list)?;
            let off = (bounds.center().y() - list.height() as f32 / 2.0).abs();
            let (at, end) = (
                adjustment.value(),
                adjustment.upper() - adjustment.page_size(),
            );
            let whole = bounds.y() >= 0.0 && bounds.y() + bounds.height() <= list.height() as f32;
            let middle = off <= bounds.height() || (whole && (at <= 0.0 || at >= end));
            return middle.then(|| (selection.selected(), selection.n_items()));
        }
        child = row.next_sibling();
    }
    None
}

/// Pick ISO 800, then ISO 400 again while the camera holds it, before the timer of the pick of ISO
/// 400 made at `first` ends, and see the second pick of ISO 400 stay asked past that timer, as
/// only its own timer judges it.
async fn repick(
    win: &glib::WeakRef<adw::ApplicationWindow>,
    camera: &Camera,
    fake: &Fake,
    first: Instant,
) {
    let iso = |want: &'static str| {
        move || {
            camera
                .dial(ISO)
                .filter(|(label, pending, ..)| label == want && !pending)
        }
    };
    if !camera.pick(ISO, 800) {
        fail("camera", "ISO 800 is not among the strip's choices");
    }
    soon(win, 10, "camera", "ISO 800 never applied", iso("800")).await;
    fake.hold(true);
    let wait =
        |until: Instant| glib::timeout_future(until.saturating_duration_since(Instant::now()));
    // Its own timer ends a while after the first one's.
    wait(first + PENDING / 2).await;
    camera.pick(ISO, 400);
    wait(first + PENDING + Duration::from_secs(1)).await;
    let held = camera
        .dial(ISO)
        .is_some_and(|(label, pending, ..)| label == "400" && pending);
    let never = "the second pick of ISO 400 never gave up";
    let (kept, ..) = soon(win, 10, "camera", never, || {
        camera.dial(ISO).filter(|(_, pending, ..)| !pending)
    })
    .await;
    fake.hold(false);
    soon(
        win,
        10,
        "camera",
        "the held ISO 400 never applied",
        iso("400"),
    )
    .await;
    println!("bench camera repicked ISO=400 held={held} kept={kept}");
    if !held || kept != "800" {
        fail(
            "camera",
            "the timer of an earlier pick judged ISO 400 picked again",
        );
    }
}

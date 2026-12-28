//! The Camera tab: a Sony Alpha in PC Remote mode tethered over USB (user decisions 2026-12-17),
//! or over Wi-Fi through the SSH forward Connect over Wi-Fi… opens (`wifi.rs`, user decisions
//! 2026-12-19), with its live view over a strip of its settings, the folder its shots land in,
//! Shoot (`F12`), Focus (`Shift+F12`) and the session's shots as they land.
//!
//! A thread of the tab's own runs the session (`violetear_tether::session`), which lands each shot
//! in the folder named by the import's template, so the watcher brings it into the grid as any new
//! photo. GNOME's gvfs mounts a camera it sees and so holds it, so that mount is let go first.
//! While the tab is in front the thread also fetches live-view frames and decodes them, handing
//! the newest to the tab, and each poll reads the camera's settings for the strip. A click on the
//! live view focuses there (`point.rs`).

mod ftp;
mod point;
pub mod wifi;

pub(crate) use ftp::land_left;

use crate::toasts::{Toast, Up};
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use futures_channel::mpsc::UnboundedSender;
use gtk::{gdk, gio, glib};
use point::Live;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use violetear_camera::{Form, Prop, SETTINGS, Transport, Value};
use violetear_tether::{Command, Landing, News, Slot, Waiting, lock};

/// How long a setting asked of the camera shows as asked before the strip goes back to what the
/// camera says, since a setting can take seconds.
pub(crate) const PENDING: Duration = Duration::from_secs(5);
/// A shot's thumbnail in the strip, and the last shot on the stage, the spec's xx-large.
const THUMB: u32 = 128;
const STAGE: u32 = 1024;
/// How long a window that closes waits for its session to land what the camera handed over.
const FINISH: Duration = Duration::from_secs(5);
/// How long the banner says at least that the shots that wait are being saved, since a try that fails
/// again is over before anyone sees it.
const SAVING: Duration = Duration::from_millis(800);
/// How long a camera another program still holds is waited for, ten times.
const BUSY: Duration = Duration::from_millis(200);
const NO_CAMERA: &str = "Connect a Sony Alpha by USB with its USB Connection Mode set to PC Remote";

/// One setting of the strip: a dropdown of the camera's choices.
struct Dial {
    code: u16,
    name: &'static str,
    item: gtk::Box,
    dropdown: gtk::DropDown,
    /// Shown while the value picked waits for the camera to report it.
    spinner: adw::Spinner,
    /// The values the dropdown lists, in its order.
    values: RefCell<Vec<Value>>,
    /// The value the camera reports.
    current: RefCell<Value>,
    /// The value picked, until the camera reports it.
    asked: RefCell<Option<Value>>,
    /// Counts the picks, so only the newest one's timer gives up on it.
    picks: Cell<u32>,
    /// Set while the dropdown is changed to show the camera, which then asks nothing of it.
    syncing: Cell<bool>,
}

impl Dial {
    /// Show the value picked until the camera reports it, else the camera's.
    fn sync(&self) {
        let shown = self.asked.borrow().clone();
        let shown = shown.unwrap_or_else(|| self.current.borrow().clone());
        let at = self.values.borrow().iter().position(|v| *v == shown);
        self.syncing.set(true);
        self.dropdown
            .set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |at| at as u32));
        self.syncing.set(false);
        self.spinner.set_visible(self.asked.borrow().is_some());
    }

    /// Take the camera's description of the setting: its choices, its value and whether it can be
    /// set from here, which a mode can forbid.
    fn describe(&self, prop: &Prop) {
        let mut values = match &prop.form {
            Form::Choices(values) => values.clone(),
            _ => Vec::new(),
        };
        let settable = prop.get_set == 1 && prop.enabled == 1 && !values.is_empty();
        if !values.contains(&prop.current) {
            values.push(prop.current.clone());
        }
        if *self.values.borrow() != values {
            let labels: Vec<String> = (values.iter())
                .map(|v| violetear_camera::label(self.code, v))
                .collect();
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            self.syncing.set(true);
            (self.dropdown).set_model(Some(&gtk::StringList::new(&labels)));
            self.syncing.set(false);
            self.values.replace(values);
        }
        self.current.replace(prop.current.clone());
        let asked = self.asked.borrow().clone();
        // Taken, or no longer among the choices, as another lens can make it.
        if asked.is_some_and(|a| a == prop.current || !self.values.borrow().contains(&a)) {
            self.asked.take();
        }
        self.dropdown.set_sensitive(settable);
        self.item.set_visible(true);
        self.sync();
    }
}

pub struct Camera {
    pub page: gtk::Box,
    /// Says how many shots wait to land and why, with Try Again.
    banner: adw::Banner,
    stage: gtk::Stack,
    /// What the stage shows while FTP Transfer, whose page takes its place, is off.
    shown: Cell<&'static str>,
    status: adw::StatusPage,
    retry: gtk::Button,
    /// Connect over Wi-Fi… beside Try Again.
    wifi_button: gtk::Button,
    /// What the last session over Wi-Fi logged in with, which Reconnect logs in with again, none
    /// for a session on USB.
    wifi: RefCell<Option<wifi::Login>>,
    /// Whether the camera offered another key than the one trusted as that login was made again.
    other_key: RefCell<Arc<AtomicBool>>,
    /// The last shot, which the stage shows once one landed where no live view comes.
    last: gtk::Picture,
    /// The live view, which the stage shows once its first frame came.
    live: gtk::Picture,
    /// Over the live view while the camera holds a point to focus at, which it cancels.
    cancel: gtk::Button,
    /// What the session and the tab leave each other.
    slot: RefCell<Arc<Slot>>,
    /// Where the session's thread leaves the newest live-view frame decoded for the tab to take,
    /// one not taken yet replaced, so a busy main loop skips frames and never queues them.
    frame: RefCell<Arc<Mutex<Option<Live>>>>,
    /// The strip of settings under the stage, its place, which goes with the live view while FTP
    /// Transfer is on, and its settings.
    settings: gtk::ScrolledWindow,
    under: adw::Bin,
    dials: Vec<Rc<Dial>>,
    strip: gtk::Box,
    shots: gtk::ScrolledWindow,
    said: gtk::Label,
    folder_label: gtk::Label,
    /// The folder shots land in, from the library's root.
    folder: RefCell<String>,
    commands: RefCell<Option<mpsc::Sender<Command>>>,
    /// What lands the sessions' shots and keeps those that cannot land, whatever session is up.
    landing: RefCell<Arc<Mutex<Landing>>>,
    /// How the shots it keeps stand, by its last try.
    waiting: RefCell<Waiting>,
    /// Whether they are tried again as Try Again was pressed.
    saving: Cell<bool>,
    /// The toast that says so, while it stands.
    toast: RefCell<Weak<Up>>,
    /// Tells the tab the news of the session of that number.
    tell: UnboundedSender<(u64, News)>,
    /// The camera's name while a session is up.
    ready: RefCell<Option<String>>,
    /// Counts the sessions started, so only the newest one's news lands.
    session: Cell<u64>,
    /// Whether the camera is being looked for, before its session starts.
    looking: Cell<bool>,
    /// What tells that the session's thread is done, by hanging up.
    done: RefCell<Option<mpsc::Receiver<()>>>,
    /// The FTP receiver, which takes shots with or without a camera on USB.
    ftp: ftp::Ftp,
    landed: Cell<usize>,
    /// How many times the tab said that the camera found no focus, for the drill.
    #[cfg(feature = "bench")]
    pub(crate) no_focus: Cell<u32>,
    /// Every shot landed, by its files' paths, for the drill.
    #[cfg(feature = "bench")]
    pub(crate) paths: RefCell<Vec<Vec<PathBuf>>>,
    /// How many live-view frames were shown, for the drill.
    #[cfg(feature = "bench")]
    pub(crate) frames: Cell<u32>,
    window: Weak<Window>,
}

/// Bring the Camera tab to the front, made at its first opening with the grid's folder as the one
/// shots land in, and connect the camera unless a session is up or on its way. FTP Transfer goes
/// off for it, and where a file is coming in over it nothing happens but a toast.
pub fn open(window: &Rc<Window>) {
    let Some(camera) = made(window).filter(|camera| camera.end_ftp()) else {
        return;
    };
    window.bring_up(&camera.page, "camera-photo-symbolic", "Camera");
    if camera.commands.borrow().is_none() && !camera.looking.get() {
        // The palette and a camera's toast look on USB.
        camera.wifi.take();
        camera.connect();
    }
}

/// Connect over Wi-Fi…, for which FTP Transfer goes off as for [`open`].
pub fn ask_wifi(window: &Rc<Window>) {
    let camera = window.camera.borrow().clone();
    if camera.is_none_or(|camera| camera.end_ftp()) {
        wifi::ask(window);
    }
}

/// Start a session over Wi-Fi through `forward`, which `login` opened, in the Camera tab brought
/// to the front, in place of the session there was.
pub fn open_wifi(window: &Rc<Window>, forward: violetear_camera::Forward, login: wifi::Login) {
    let Some(camera) = made(window) else {
        return;
    };
    window.bring_up(&camera.page, "camera-photo-symbolic", "Camera");
    camera.looking.set(false);
    camera.wifi.replace(Some(login));
    camera.start_wifi(Some(forward));
}

/// Shoot, as the button and `F12` do.
pub fn shoot(window: &Window) {
    if let Some(camera) = window.camera.borrow().as_ref() {
        camera.ask(Command::Shoot);
    }
}

/// Press the shutter halfway, which focuses, as `Shift+F12` does.
pub fn focus(window: &Window) {
    if let Some(camera) = window.camera.borrow().as_ref() {
        camera.ask(Command::Focus);
    }
}

/// The tab made for the library open, a folder here, since a library elsewhere offers no
/// tethering.
fn made(window: &Rc<Window>) -> Option<Rc<Camera>> {
    window.library()?.local()?;
    let camera = window.camera.borrow().clone();
    Some(camera.unwrap_or_else(|| {
        let folder = window.grid().map(|g| g.folder()).unwrap_or_default();
        let camera = Camera::new(window, folder);
        window.camera.replace(Some(camera.clone()));
        camera
    }))
}

impl Camera {
    fn new(window: &Rc<Window>, folder: String) -> Rc<Camera> {
        let retry = gtk::Button::builder()
            .label("_Try Again")
            .use_underline(true)
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        let wifi_button = gtk::Button::builder()
            .label(crate::actions::label_of("win.camera-wifi"))
            .action_name("win.camera-wifi")
            .css_classes(["pill"])
            .build();
        // One under the other where the window is too narrow for both.
        let choices = adw::WrapBox::builder()
            .child_spacing(12)
            .line_spacing(12)
            .align(0.5)
            .build();
        choices.append(&retry);
        choices.append(&wifi_button);
        let status = adw::StatusPage::builder()
            .vexpand(true)
            .child(&choices)
            .build();
        let last = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        // Where it stands, the live view, the last shot where no live view comes, or FTP Transfer's
        // page.
        let stage = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        let live = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .build();
        let (live_view, cancel) = point::view(&live);
        let ftp = ftp::Ftp::new();
        stage.add_named(&status, Some("status"));
        stage.add_named(&last, Some("last"));
        stage.add_named(&live_view, Some("live"));
        stage.add_named(&ftp.page, Some("ftp"));
        let row = gtk::Box::builder()
            .spacing(18)
            .halign(gtk::Align::Center)
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(6)
            .build();
        // Sideways, as a second line would take its height from the live view.
        let settings = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&row)
            .visible(false)
            .build();
        let dials: Vec<Rc<Dial>> = (SETTINGS.iter())
            .map(|&(code, name)| {
                let dropdown = gtk::DropDown::builder().tooltip_text(name).build();
                let spinner = adw::Spinner::builder().visible(false).build();
                let item = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                item.append(
                    &gtk::Label::builder()
                        .label(name)
                        .css_classes(["dimmed"])
                        .build(),
                );
                item.append(&dropdown);
                item.append(&spinner);
                row.append(&item);
                Rc::new(Dial {
                    code,
                    name,
                    item,
                    dropdown,
                    spinner,
                    values: RefCell::default(),
                    current: RefCell::new(Value::Int(0)),
                    asked: RefCell::default(),
                    picks: Cell::new(0),
                    syncing: Cell::new(false),
                })
            })
            .collect();
        let strip = gtk::Box::builder()
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        let shots = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&strip)
            .visible(false)
            .build();
        let said = gtk::Label::builder()
            .xalign(0.0)
            .width_chars(10)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dimmed"])
            .build();
        let folder_label = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let folder_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        folder_content.append(&gtk::Image::from_icon_name("folder-symbolic"));
        folder_content.append(&folder_label);
        let pick = gtk::Button::builder()
            .child(&folder_content)
            .tooltip_text("Choose the Folder Shots Land In")
            .css_classes(["flat"])
            .build();
        let shoot = gtk::Button::builder()
            .label(crate::actions::label_of("win.shoot"))
            .action_name("win.shoot")
            .tooltip_text("Shoot (F12)")
            .css_classes(["suggested-action", "pill"])
            .build();
        window.toasts.leave_free(&shoot);
        // On two lines where its shortened texts do not fit on one, as in a narrow window.
        let bar = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .align(1.0)
            .wrap_policy(adw::WrapPolicy::Minimum)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        said.set_hexpand(true);
        bar.append(&said);
        bar.append(&pick);
        bar.append(&ftp.switch);
        bar.append(&shoot);
        let under = adw::Bin::builder().child(&settings).build();
        let banner = adw::Banner::builder().button_label("_Try Again").build();
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&banner);
        page.append(&stage);
        page.append(&under);
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        page.append(&shots);
        page.append(&bar);
        let (tell, mut news) = futures_channel::mpsc::unbounded();
        let camera = Rc::new(Camera {
            page,
            banner,
            stage,
            shown: Cell::new("status"),
            status,
            retry,
            wifi_button,
            wifi: RefCell::default(),
            last,
            live,
            cancel,
            slot: RefCell::default(),
            frame: RefCell::default(),
            settings,
            under,
            dials,
            strip,
            shots,
            said,
            folder_label,
            folder: RefCell::new(folder),
            commands: RefCell::default(),
            landing: RefCell::new(unlanded()),
            waiting: RefCell::default(),
            saving: Cell::new(false),
            toast: RefCell::default(),
            tell,
            ready: RefCell::default(),
            session: Cell::new(0),
            looking: Cell::new(false),
            other_key: RefCell::default(),
            done: RefCell::default(),
            ftp,
            landed: Cell::new(0),
            #[cfg(feature = "bench")]
            no_focus: Cell::new(0),
            #[cfg(feature = "bench")]
            paths: RefCell::default(),
            #[cfg(feature = "bench")]
            frames: Cell::new(0),
            window: Rc::downgrade(window),
        });
        camera.show_folder();
        camera.connect_point();
        let weak = Rc::downgrade(&camera);
        glib::spawn_future_local(async move {
            while let Ok((nth, news)) = news.recv().await {
                let Some(camera) = weak.upgrade() else {
                    return;
                };
                // A session that was closed or replaced is still heard of its last shots, where
                // they could not land.
                if camera.session.get() == nth || matches!(news, News::Waiting(_)) {
                    camera.heard(news);
                }
            }
        });
        let weak = Rc::downgrade(&camera);
        camera.banner.connect_button_clicked(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.try_again();
            }
        });
        for dial in &camera.dials {
            let (weak, code) = (Rc::downgrade(&camera), dial.code);
            dial.dropdown.connect_selected_notify(move |dropdown| {
                if let Some(camera) = weak.upgrade()
                    && let Some(dial) = camera.dials.iter().find(|d| d.code == code)
                    && !dial.syncing.get()
                {
                    camera.picked(dial, dropdown.selected());
                }
            });
            scroll_to_selected(&dial.dropdown);
        }
        let weak = Rc::downgrade(&camera);
        camera.page.connect_map(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.watch();
                camera.hush();
            }
        });
        let weak = Rc::downgrade(&camera);
        camera.page.connect_unmap(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.watch();
            }
        });
        let weak = Rc::downgrade(&camera);
        camera.retry.connect_clicked(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.connect();
            }
        });
        let weak = Rc::downgrade(&camera);
        pick.connect_clicked(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.pick_folder();
            }
        });
        camera.follow_drives();
        let weak = Rc::downgrade(&camera);
        camera.ftp.switch.connect_toggled(move |switch| {
            if let Some(camera) = weak.upgrade() {
                camera.receive(switch.is_active());
            }
        });
        camera
    }

    /// Ask `command` of the session, where one is up.
    fn ask(&self, command: Command) {
        if let Some(commands) = self.commands.borrow().as_ref() {
            let _ = commands.send(command);
        }
    }

    /// Have the live view run while the tab is in front and FTP Transfer off.
    fn watch(&self) {
        self.ask(Command::Live(self.page.is_mapped() && !self.ftp.on()));
    }

    /// Show `child` on the stage, once FTP Transfer is off where that is on.
    fn put(&self, child: &'static str) {
        self.shown.set(child);
        self.sync_stage();
    }

    /// Give the stage to FTP Transfer's page while that is on, with the strip away, and else to
    /// what it showed or came to show meanwhile.
    fn sync_stage(&self) {
        let ftp = self.ftp.on();
        self.under.set_visible(!ftp);
        self.stage
            .set_visible_child_name(if ftp { "ftp" } else { self.shown.get() });
    }

    /// Ask the camera for the value at `at` of `dial`, picked in its dropdown, which shows as
    /// asked until the camera reports it, or for [`PENDING`] at most.
    fn picked(&self, dial: &Rc<Dial>, at: u32) {
        let Some(value) = dial.values.borrow().get(at as usize).cloned() else {
            return;
        };
        if value == *dial.current.borrow() {
            // One asked before may still be on its way, which only asking for this one undoes.
            if dial.asked.take().is_some() {
                self.ask(Command::Set(dial.code, value));
            }
            return dial.sync();
        }
        dial.asked.replace(Some(value.clone()));
        dial.sync();
        self.ask(Command::Set(dial.code, value.clone()));
        let nth = dial.picks.get() + 1;
        dial.picks.set(nth);
        let (weak, dial) = (self.window.clone(), dial.clone());
        glib::timeout_add_local_once(PENDING, move || {
            // A later pick, or the camera taking this one, ended it.
            if dial.picks.get() != nth || dial.asked.borrow().is_none() {
                return;
            }
            dial.asked.take();
            dial.sync();
            if let Some(window) = weak.upgrade() {
                let kept = violetear_camera::label(dial.code, &dial.current.borrow());
                let asked = violetear_camera::label(dial.code, &value);
                let name = dial.name;
                window.toast(&format!(
                    "The camera kept {name} at {kept} instead of {asked}"
                ));
            }
        });
    }

    /// Show the session's newest frame in the stage.
    fn show_frame(&self) {
        let frame = lock(&self.frame.borrow()).take();
        let Some(frame) = frame else {
            return;
        };
        self.live.set_paintable(Some(&self.framed(&frame)));
        // Unless the session is ending meanwhile.
        if self.ready() {
            self.put("live");
        }
        #[cfg(feature = "bench")]
        self.frames.set(self.frames.get() + 1);
    }

    fn root(&self) -> Option<PathBuf> {
        let library = self.window.upgrade()?.library()?;
        Some(library.local()?.root().to_path_buf())
    }

    /// Say where it stands on the stage, with a spinner while `busy` and Try Again otherwise. The
    /// page reads its description as markup, so the names and reasons in it are escaped.
    fn say(&self, title: &str, description: &str, busy: bool) {
        match busy {
            true => {
                (self.status).set_paintable(Some(&adw::SpinnerPaintable::new(Some(&self.status))))
            }
            false => self.status.set_icon_name(Some("camera-photo-symbolic")),
        }
        self.status.set_title(title);
        (self.status).set_description(Some(&glib::markup_escape_text(description)));
        let idle = !busy && self.ready.borrow().is_none();
        self.retry.set_visible(idle);
        self.wifi_button.set_visible(idle);
        self.retry.set_label(match self.wifi.borrow().is_some() {
            true => "_Reconnect",
            false => "_Try Again",
        });
        self.put("status");
    }

    /// Look for the camera, let go of gvfs's mount of it and start a session on it, or log in
    /// again as the last session over Wi-Fi did.
    fn connect(self: &Rc<Self>) {
        if self.wifi.borrow().is_some() {
            return self.start_wifi(None);
        }
        self.say("Looking for a Camera", "", true);
        self.looking.set(true);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = off_thread("camera", violetear_camera::find).await;
            // Unless the tab closed meanwhile.
            let Some(camera) = weak.upgrade().filter(|c| c.looking.get()) else {
                return;
            };
            let found = match found.unwrap_or(Ok(Vec::new())) {
                Ok(found) => found.into_iter().next(),
                Err(e) => return camera.ended(Some(format!("Cannot look for a camera: {e}"))),
            };
            let Some(found) = found else {
                return camera.ended(Some(NO_CAMERA.to_string()));
            };
            unmount(&found.device()).await;
            if camera.looking.replace(false) {
                camera.start(move || {
                    // gvfs's daemon may let go of the camera a moment after its mount went.
                    for _ in 0..10 {
                        match found.open() {
                            Err(violetear_camera::Error::Busy) => std::thread::sleep(BUSY),
                            opened => return Ok(Box::new(opened?)),
                        }
                    }
                    Ok(Box::new(found.open()?))
                });
            }
        });
    }

    /// Start a session over Wi-Fi through `forward`, or through one logged in again as the last
    /// session over Wi-Fi was.
    fn start_wifi(self: &Rc<Self>, forward: Option<violetear_camera::Forward>) {
        let Some(login) = self.wifi.borrow().clone() else {
            return;
        };
        let other_key = Arc::<AtomicBool>::default();
        self.other_key.replace(other_key.clone());
        self.start(move || {
            let forward = match forward {
                Some(forward) => forward,
                None => login.open().inspect_err(|e| {
                    let other = matches!(e, violetear_camera::Error::Key);
                    other_key.store(other, Ordering::Relaxed);
                })?,
            };
            Ok(Box::new(violetear_camera::PtpIp::through(
                forward,
                "violetear",
            )?))
        });
    }

    /// Start a session on the camera `link` opens, on a thread of its own.
    fn start(
        self: &Rc<Self>,
        link: impl FnOnce() -> violetear_camera::Result<Box<dyn Transport>> + Send + 'static,
    ) {
        let (Some(root), Some(window)) = (self.root(), self.window.upgrade()) else {
            return;
        };
        let (commands, asked) = mpsc::channel();
        let nth = self.session.get() + 1;
        self.session.set(nth);
        let (tell, landing) = (self.tell.clone(), self.landing.borrow().clone());
        let folder = root.join(&*self.folder.borrow());
        let template = window.shell.config.borrow().import_template.clone();
        let (finished, done) = mpsc::channel::<()>();
        let slot = Arc::<Slot>::default();
        self.slot.replace(slot.clone());
        let decoded = Arc::<Mutex<Option<Live>>>::default();
        self.frame.replace(decoded.clone());
        let started = std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                let say = |news| {
                    // The tab hears of a frame only where it took the last one.
                    if matches!(news, News::Frame)
                        && (Live::decode(&slot))
                            .is_none_or(|live| lock(&decoded).replace(live).is_some())
                    {
                        return;
                    }
                    let _ = tell.unbounded_send((nth, news));
                };
                lock(&landing).begin(folder, template);
                violetear_tether::session(link, &landing, &asked, &say, &slot);
                drop(finished);
            });
        if let Err(e) = started {
            return self.ended(Some(format!("Cannot start the session: {e}")));
        }
        self.commands.replace(Some(commands));
        self.watch();
        self.done.replace(Some(done));
        // A session shows its own shots.
        while let Some(tile) = self.strip.first_child() {
            self.strip.remove(&tile);
        }
        self.shots.set_visible(false);
        self.landed.set(0);
        self.last.set_paintable(None::<&gtk::gdk::Paintable>);
        self.live.set_paintable(None::<&gtk::gdk::Paintable>);
        self.cancel.set_visible(false);
        self.settings.set_visible(false);
        for dial in &self.dials {
            dial.asked.take();
        }
        self.say("Connecting", "", true);
    }

    fn heard(self: &Rc<Self>, news: News) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        match news {
            News::Frame => return self.show_frame(),
            News::Stalled => {
                self.live.set_paintable(None::<&gdk::Paintable>);
                let stage = match self.last.paintable() {
                    Some(_) => "last",
                    None => "status",
                };
                return self.put(stage);
            }
            News::Settings(props) => {
                for dial in &self.dials {
                    match props.iter().find(|p| p.code == dial.code) {
                        Some(prop) => dial.describe(prop),
                        None => dial.item.set_visible(false),
                    }
                }
                return self.settings.set_visible(!props.is_empty());
            }
            News::Point(holds) => return self.cancel.set_visible(holds),
            News::Refused(code, why) => {
                if let Some(dial) = self.dials.iter().find(|d| d.code == code) {
                    dial.asked.take();
                    dial.sync();
                }
                window.toast(&why);
            }
            News::NoFocus => {
                window.toast("No focus");
                #[cfg(feature = "bench")]
                self.no_focus.set(self.no_focus.get() + 1);
            }
            News::Connected(name) => {
                self.said.set_label(&self.connected(&name));
                self.ready.replace(Some(name.clone()));
                if self.live.paintable().is_some() {
                    self.put("live");
                } else if self.landed.get() == 0 {
                    self.say(&name, "", false);
                } else {
                    self.put("last");
                }
            }
            News::Landed(paths) => self.landed(&window, paths),
            News::Waiting(now) => {
                if now.shots > 0 && window.page_of(&self.page).is_none() {
                    window.bring_up(&self.page, "camera-photo-symbolic", "Camera");
                }
                self.waits(&self.waiting, now);
            }
            News::Note(note) => window.toast(&note),
            News::Transfer(now) => return self.ftp.stands(&now),
            // The tab asks nothing of the card yet.
            News::Card(_) => return,
            News::Ended(why) => self.ended(why),
        }
        window.sync_front();
    }

    /// Take how the shots that wait stand `now`, those `of` the session or the FTP receiver, with a
    /// toast as the first comes to wait or a try fails again while the tab is behind another, whose
    /// banner says it else.
    fn waits(self: &Rc<Self>, of: &RefCell<Waiting>, now: Waiting) {
        let (before, why) = (of.replace(now.clone()).shots, now.why);
        self.show_waiting();
        if let Some(window) = (self.window.upgrade())
            .filter(|_| now.shots > 0 && (before == 0 || now.shots <= before))
            .filter(|_| !self.page.is_mapped())
        {
            let weak = Rc::downgrade(self);
            let toast = Toast::new(&why).button("_Try Again", move || {
                if let Some(camera) = weak.upgrade() {
                    camera.try_again();
                }
            });
            // In place of the one before.
            self.hush();
            self.toast.replace(window.toasts.add(toast));
        }
    }

    /// Take the toast of the shots that wait away, as the tab comes to the front or the last one
    /// landed.
    fn hush(&self) {
        if let (Some(window), Some(toast)) = (self.window.upgrade(), self.toast.take().upgrade()) {
            window.toasts.dismiss(&toast);
        }
    }

    /// Say in the banner how many shots wait to land and why, or with no button that they are being
    /// saved while they are tried again.
    fn show_waiting(&self) {
        let (session, ftp) = (self.waiting.borrow(), self.ftp.waiting.borrow());
        let saving = self.saving.get();
        (self.banner).set_button_label((!saving).then_some("_Try Again"));
        let shots = match session.shots + ftp.shots {
            0 => {
                self.hush();
                return self.banner.set_revealed(false);
            }
            1 if saving => return self.banner.set_title("Saving 1 shot…"),
            n if saving => return self.banner.set_title(&format!("Saving {n} shots…")),
            1 => "1 shot waits".to_string(),
            n => format!("{n} shots wait"),
        };
        let why = if session.shots > 0 {
            &session.why
        } else {
            &ftp.why
        };
        let full = match session.full {
            true => " · The camera keeps further shots until they are saved",
            false => "",
        };
        let said = format!("{shots} · {why}{full}");
        self.banner.set_title(&glib::markup_escape_text(&said));
        self.banner.set_revealed(true);
    }

    /// Try to land the shots that wait again, which the banner says for [`SAVING`] at least.
    fn try_again(self: &Rc<Self>) {
        let Some(root) = self.root() else {
            return;
        };
        let tried = self.land_in(root.join(&*self.folder.borrow()));
        self.saving.set(true);
        self.show_waiting();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            glib::timeout_future(SAVING).await;
            let _ = tried.await;
            if let Some(camera) = weak.upgrade() {
                camera.saving.set(false);
                camera.show_waiting();
            }
        });
    }

    /// Land the shots in `folder` from now on, those that wait first, whose try is over with the
    /// answer.
    fn land_in(&self, folder: PathBuf) -> glib::JoinHandle<Option<()>> {
        self.ftp.move_to(&folder);
        let (landing, tell) = (self.landing.borrow().clone(), self.tell.clone());
        let nth = self.session.get();
        glib::spawn_future_local(off_thread("camera", move || {
            let say = |news| _ = tell.unbounded_send((nth, news));
            lock(&landing).move_to(folder, &say);
        }))
    }

    /// Show a shot that landed at the end of the strip and on the stage.
    fn landed(self: &Rc<Self>, window: &Rc<Window>, paths: Vec<PathBuf>) {
        let (Some(root), Some(source), Some(first)) =
            (self.root(), window.library(), paths.first())
        else {
            return;
        };
        let rel = first
            .strip_prefix(&root)
            .unwrap_or(first)
            .to_string_lossy()
            .into_owned();
        self.landed.set(self.landed.get() + 1);
        #[cfg(feature = "bench")]
        self.paths.borrow_mut().push(paths.clone());
        let tooltip = (paths.iter())
            .map(|p| p.strip_prefix(&root).unwrap_or(p).to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n");
        // An original that took its small copy's place shows in that one's tile.
        let mut tile = self.strip.first_child();
        while let Some(button) = tile {
            let shown = button.tooltip_text().unwrap_or_default();
            if shown.lines().next() == Some(rel.as_str()) {
                button.set_tooltip_text(Some(&tooltip));
                let picture = button.first_child().and_then(|b| b.first_child());
                if let Some(picture) = picture.and_downcast::<gtk::Picture>() {
                    self.show_shot(window, source, rel, &picture);
                }
                return;
            }
            tile = button.next_sibling();
        }
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .width_request(96)
            .height_request(72)
            .build();
        let label = gtk::Label::builder()
            .label(first.file_name().unwrap_or_default().to_string_lossy())
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(14)
            .css_classes(["caption"])
            .build();
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 4);
        tile.append(&picture);
        tile.append(&label);
        let button = gtk::Button::builder()
            .child(&tile)
            .tooltip_text(tooltip)
            .css_classes(["flat"])
            .build();
        let (weak, opened) = (Rc::downgrade(window), rel.clone());
        button.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                window.pick_photo(&opened, true);
            }
        });
        self.strip.append(&button);
        self.shots.set_visible(true);
        // The newest at the end, scrolled into view once laid out.
        let shots = self.shots.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(adjustment) = shots.upgrade().map(|s| s.hadjustment()) {
                adjustment.set_value(adjustment.upper());
            }
        });
        self.show_shot(window, source, rel, &picture);
    }

    /// Show the shot at `rel` in its tile's `picture` and on the stage.
    fn show_shot(
        self: &Rc<Self>,
        window: &Rc<Window>,
        source: Arc<crate::source::Source>,
        rel: String,
        picture: &gtk::Picture,
    ) {
        let mut thumbs =
            crate::grid::thumbs::read(window, source.clone(), vec![rel.clone()], THUMB);
        let tile = picture.downgrade();
        glib::spawn_future_local(async move {
            while let (Ok((_, texture)), Some(picture)) = (thumbs.recv().await, tile.upgrade()) {
                picture.set_paintable(texture.as_ref());
            }
        });
        // The stage shows the newest shot, whichever of their thumbnails comes first.
        let mut thumbs = crate::grid::thumbs::read(window, source, vec![rel], STAGE);
        let (weak, nth) = (Rc::downgrade(self), self.landed.get());
        glib::spawn_future_local(async move {
            while let Ok((_, texture)) = thumbs.recv().await {
                let Some(camera) = weak.upgrade().filter(|c| c.landed.get() == nth) else {
                    return;
                };
                camera.last.set_paintable(texture.as_ref());
            }
        });
        // The live view keeps the stage where one comes, and so do FTP Transfer's page and, with no
        // camera connected, what says so.
        if self.ready() && !self.ftp.on() && self.live.paintable().is_none() {
            self.put("last");
        }
    }

    /// What the bar says of the camera `name` while its session is up.
    fn connected(&self, name: &str) -> String {
        match self.wifi.borrow().is_some() {
            true => format!("{name} is connected over Wi-Fi"),
            false => format!("{name} is connected"),
        }
    }

    /// Show the session ended, saying `why` where it failed, with Try Again, or Reconnect for a
    /// link over Wi-Fi.
    fn ended(&self, why: Option<String>) {
        self.looking.set(false);
        self.commands.take();
        let was_up = self.ready.take().is_some();
        self.said.set_label("");
        self.settings.set_visible(false);
        let why = why.unwrap_or_else(|| NO_CAMERA.to_string());
        let why = match was_up && self.wifi.borrow().is_some() {
            true => format!("The Wi-Fi link dropped: {why}"),
            false => why,
        };
        self.say("No Camera", &why, false);
        let Some(window) = self.window.upgrade() else {
            return;
        };
        window.sync_front();
        // Only the key's page tells what that means and trusts another one.
        let login = self.wifi.borrow().clone();
        if let Some(login) = login.filter(|_| self.other_key.take().load(Ordering::Relaxed)) {
            wifi::ask_again(&window, &login);
        }
    }

    /// Name the folder shots land in, the library's own name for its root.
    fn show_folder(&self) {
        let folder = self.folder.borrow().clone();
        let name = match folder.rsplit_once('/') {
            _ if folder.is_empty() => self
                .window
                .upgrade()
                .and_then(|w| w.library())
                .map(|l| l.name())
                .unwrap_or_default(),
            Some((_, name)) => name.to_string(),
            None => folder.clone(),
        };
        self.folder_label.set_label(&name);
    }

    /// Choose another folder of the library for the shots.
    fn pick_folder(self: &Rc<Self>) {
        let (Some(root), Some(window)) = (self.root(), self.window.upgrade()) else {
            return;
        };
        let file = gio::File::for_path(root.join(&*self.folder.borrow()));
        let weak = Rc::downgrade(self);
        gtk::FileDialog::builder()
            .title("Choose the Folder Shots Land In")
            .initial_folder(&file)
            .build()
            .select_folder(
                Some(&window.window),
                gio::Cancellable::NONE,
                // Dismissing the chooser answers an error, which changes nothing.
                move |picked| {
                    let (Some(camera), Some(path)) =
                        (weak.upgrade(), picked.ok().and_then(|f| f.path()))
                    else {
                        return;
                    };
                    camera.set_folder(&root, &path);
                },
            );
    }

    fn set_folder(self: &Rc<Self>, root: &Path, path: &Path) {
        let Ok(rel) = path.strip_prefix(root) else {
            if let Some(window) = self.window.upgrade() {
                window.toast("Shots land only in a folder of the library");
            }
            return;
        };
        self.folder.replace(rel.to_string_lossy().into_owned());
        self.show_folder();
        self.land_in(path.to_path_buf());
    }

    /// Whether a session is up, which Shoot needs.
    pub fn ready(&self) -> bool {
        self.ready.borrow().is_some()
    }

    /// Whether the stage shows its live view or last shot and every shot of the strip its
    /// thumbnail, for the drill's picture.
    #[cfg(feature = "bench")]
    pub(crate) fn shown(&self) -> bool {
        let mut tile = self.strip.first_child();
        while let Some(button) = tile {
            let picture = button.first_child().and_then(|b| b.first_child());
            if picture
                .and_downcast::<gtk::Picture>()
                .and_then(|p| p.paintable())
                .is_none()
            {
                return false;
            }
            tile = button.next_sibling();
        }
        self.live.paintable().is_some() || self.last.paintable().is_some()
    }

    /// What setting `code` shows, for the drill: its label, whether it waits for the camera, how
    /// many choices it lists and whether it can be set.
    #[cfg(feature = "bench")]
    pub(crate) fn dial(&self, code: u16) -> Option<(String, bool, usize, bool)> {
        let dial = self.dials.iter().find(|d| d.code == code)?;
        let selected = dial
            .dropdown
            .selected_item()
            .and_downcast::<gtk::StringObject>()?;
        let listed = dial.values.borrow().len();
        let (pending, sensitive) = (dial.spinner.is_visible(), dial.dropdown.is_sensitive());
        Some((selected.string().into(), pending, listed, sensitive))
    }

    /// Pick `value` for setting `code` in its dropdown, as a click does, for the drill.
    #[cfg(feature = "bench")]
    pub(crate) fn pick(&self, code: u16, value: i128) -> bool {
        let Some(dial) = self.dials.iter().find(|d| d.code == code) else {
            return false;
        };
        let at = dial
            .values
            .borrow()
            .iter()
            .position(|v| *v == Value::Int(value));
        at.inspect(|&at| dial.dropdown.set_selected(at as u32))
            .is_some()
    }

    /// Open setting `code`'s dropdown as a click does, for the drill, answering the list it pops
    /// up.
    #[cfg(feature = "bench")]
    pub(crate) fn open(&self, code: u16) -> Option<gtk::ListView> {
        let dial = self.dials.iter().find(|d| d.code == code)?;
        dial.dropdown.activate();
        descendant(dial.dropdown.upcast_ref())
    }

    /// End the session and the FTP receiver, as the window or the library goes, and answer what
    /// waits until what the camera handed over landed, [`FINISH`] at most. Where shots wait already
    /// nothing ends, so the question about them can be cancelled.
    fn finish(&self) -> impl FnOnce() + Send + use<> {
        let mut done = [None, None];
        // Asked of the landing, as news of one just made may not be heard yet.
        let landing = self.landing.borrow().clone();
        let waits = landing.try_lock().is_ok_and(|l| l.waiting() > 0);
        if !waits {
            self.looking.set(false);
            self.commands.take();
            self.ready.take();
            self.ftp.switch.set_active(false);
            done = [self.done.take(), self.ftp.done.take()];
        }
        move || {
            let until = Instant::now() + FINISH;
            for done in done.into_iter().flatten() {
                let _ = done.recv_timeout(until.saturating_duration_since(Instant::now()));
            }
        }
    }

    /// How many shots could not land and would go with the tab, one still being saved among them,
    /// while those an FTP receiver leaves lie in their folder.
    fn left(&self) -> usize {
        (self.landing.borrow().try_lock()).map_or(1, |landing| landing.waiting())
    }

    /// Ask whether to give up the `shots` that wait, again where more came to wait meanwhile, and
    /// let go of them where the answer is yes.
    async fn give_up(&self, mut shots: usize) -> bool {
        while let Some(window) = self.window.upgrade() {
            if !ask_to_discard(&window, shots).await {
                return false;
            }
            let landing = self.landing.borrow().clone();
            match landing.try_lock() {
                Ok(landing) if landing.waiting() > shots => shots = landing.waiting(),
                Ok(mut landing) => {
                    landing.give_up();
                    break;
                }
                // One being saved holds it, maybe for good.
                Err(_) => {
                    self.landing.replace(unlanded());
                    break;
                }
            }
        }
        self.waiting.take();
        self.show_waiting();
        true
    }

    /// End the session and the FTP receiver, on their own threads, as the tab closes, and pass
    /// over the session's news from now on.
    pub fn clear(&self) {
        self.looking.set(false);
        self.wifi.take();
        self.commands.take();
        self.ready.take();
        self.session.set(self.session.get() + 1);
        self.ftp.switch.set_active(false);
    }
}

/// What lands the shots, with none waiting and no folder until a session begins.
fn unlanded() -> Arc<Mutex<Landing>> {
    let landing = Landing::new(PathBuf::new(), String::new());
    Arc::new(Mutex::new(landing.with_trash(crate::trash::small_copy)))
}

/// Ask whether to discard `shots` that could not be saved.
async fn ask_to_discard(window: &Window, shots: usize) -> bool {
    let body = match shots {
        1 => "One shot will be lost".to_string(),
        n => format!("{n} shots will be lost"),
    };
    let dialog = adw::AlertDialog::builder()
        .heading("Discard Unsaved Shots?")
        .body(body)
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "_Cancel"), ("discard", "_Discard")]);
    dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
    dialog.choose_future(Some(&window.window)).await == "discard"
}

/// Run `then` once the Camera tab of `window` has ended its session and let go of its shots, asking
/// first where some could not be saved, as the library it lands them in goes.
pub(crate) fn leave(window: &Rc<Window>, then: impl FnOnce(&Rc<Window>) + 'static) {
    let Some(camera) = window.camera.borrow().clone() else {
        return then(window);
    };
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        off_thread("camera", camera.finish()).await;
        let left = camera.left();
        if (left == 0 || camera.give_up(left).await)
            && let Some(window) = weak.upgrade()
        {
            then(&window);
        }
    });
}

/// End the session as `window` closes, waiting for it as the process may end with the window, and
/// keep the window open to ask first where shots could not be saved.
pub(crate) fn close_window(window: &Rc<Window>) -> glib::Propagation {
    let Some(camera) = window.camera.borrow().clone() else {
        return glib::Propagation::Proceed;
    };
    camera.finish()();
    let (left, closing) = (camera.left(), window.window.downgrade());
    if left == 0 {
        return glib::Propagation::Proceed;
    }
    glib::spawn_future_local(async move {
        if camera.give_up(left).await
            && let Some(closing) = closing.upgrade()
        {
            closing.close();
        }
    });
    glib::Propagation::Stop
}

/// Close Tab on the Camera tab asks first where shots could not be saved.
pub(crate) fn close_page(
    window: &Rc<Window>,
    tabs: &adw::TabView,
    page: &adw::TabPage,
) -> glib::Propagation {
    let camera = window.camera.borrow().clone();
    let camera = camera.filter(|c| page.child() == *c.page.upcast_ref::<gtk::Widget>());
    let shots = camera.as_ref().map_or(0, |c| c.waiting.borrow().shots);
    let Some(camera) = camera.filter(|_| shots > 0) else {
        return glib::Propagation::Proceed;
    };
    let (tabs, page) = (tabs.clone(), page.clone());
    glib::spawn_future_local(async move {
        let given_up = camera.give_up(shots).await;
        tabs.close_page_finish(&page, given_up);
    });
    glib::Propagation::Stop
}

/// Bring the choice selected to the middle of the list each time `dropdown` pops it up, as near as
/// its ends allow, where GTK leaves the list as it was, at the top at first (user decision
/// 2026-12-23), the keyboard going on from there.
fn scroll_to_selected(dropdown: &gtk::DropDown) {
    let Some(list) = descendant::<gtk::ListView>(dropdown.upcast_ref()) else {
        return;
    };
    let dropdown = dropdown.downgrade();
    list.connect_map(move |list| {
        let Some(clock) = list.frame_clock() else {
            return;
        };
        let (weak, dropdown) = (list.downgrade(), dropdown.clone());
        let handler = Rc::new(Cell::new(None));
        let own = handler.clone();
        // Before that the list has no size to scroll in, while what is asked for in this phase is
        // laid out before the frame is painted.
        handler.set(Some(clock.connect_layout(move |clock| {
            let list = weak.upgrade().filter(|list| list.is_mapped());
            if let Some(list) = &list {
                let Some(rows) = list.vadjustment().filter(|rows| rows.page_size() > 0.0) else {
                    return;
                };
                let chosen = dropdown.upgrade().map(|d| (d.selected(), d.model()));
                if let Some((at, Some(model))) = chosen
                    && at != gtk::INVALID_LIST_POSITION
                {
                    // The rows are of one height.
                    let row = rows.upper() / f64::from(model.n_items());
                    rows.set_value((f64::from(at) + 0.5) * row - rows.page_size() / 2.0);
                    list.scroll_to(at, gtk::ListScrollFlags::FOCUS, None);
                }
            }
            if let Some(own) = own.take() {
                clock.disconnect(own);
            }
        })));
    });
}

/// The first widget of type `T` under `widget`, depth first.
fn descendant<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Option<T> {
    let mut child = widget.first_child();
    while let Some(widget) = child {
        let found = widget.downcast_ref::<T>().cloned();
        if let Some(found) = found.or_else(|| descendant(&widget)) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// The mount gvfs made of the camera at `device`.
pub(crate) fn mount_of(device: &str) -> Option<gio::Mount> {
    (crate::import::mounts().mounts().into_iter()).find(|mount| {
        let of = mount.volume().and_then(|v| v.identifier("unix-device"));
        let gphoto2 = mount.root().uri_scheme().as_deref() == Some("gphoto2");
        gphoto2 && of.as_deref() == Some(device)
    })
}

/// Let go of the mount gvfs made of the camera at `device`, so its interface is free.
async fn unmount(device: &str) {
    if let Some(mount) = mount_of(device) {
        let none = gio::MountOperation::NONE;
        if let Err(e) = mount
            .unmount_with_operation_future(gio::MountUnmountFlags::NONE, none)
            .await
        {
            tracing::warn!("cannot let go of gvfs's mount of the camera: {e}");
        }
    }
}

/// Start a session on `link` in the Camera tab, brought to the front, for the drills, whose fake
/// camera reaches the app only here.
#[cfg(feature = "bench")]
pub(crate) fn open_with(window: &Rc<Window>, link: Box<dyn Transport>) -> Option<Rc<Camera>> {
    let camera = made(window)?;
    window.bring_up(&camera.page, "camera-photo-symbolic", "Camera");
    camera.start(move || Ok(link));
    Some(camera)
}

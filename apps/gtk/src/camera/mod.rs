//! The Camera tab: a Sony Alpha in PC Remote mode tethered over USB (user decisions 2026-12-17),
//! or over Wi-Fi through the SSH forward Connect over Wi-Fi… opens (`wifi.rs`, user decisions
//! 2026-12-19), with its live view over a strip of its settings, the folder its shots land in,
//! Shoot (`F12`), Focus (`Shift+F12`) and the session's shots as they land.
//!
//! A thread of the tab's own holds the session (`colibri_camera::Camera`) and polls it for shots,
//! fired from here or on the camera's own shutter, and lands each in the folder named by the
//! import's template (`import::land_shot`), so the watcher brings it into the grid as any new
//! photo. GNOME's gvfs mounts a camera it sees and so holds it, so that mount is let go first.
//! While the tab is in front the thread also fetches live-view frames and decodes them, handing
//! the newest to the tab, and each poll reads the camera's settings for the strip. A click on the
//! live view focuses there (`point.rs`).

mod ftp;
mod point;
pub mod wifi;

use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_camera::{Form, Prop, SETTINGS, Transport, Value};
use gtk::{gdk, gio, glib};
use point::{Live, Point};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// How long a poll waits for the camera's news, which a press of Shoot waits behind at most.
const POLL: Duration = Duration::from_millis(100);
/// How long the live view waits after the camera had no frame ready, where libgphoto2 waits 20 ms,
/// so a frame comes at most this late.
const RETRY: Duration = Duration::from_millis(10);
/// How long the live view rests after the camera failed a frame, since libgphoto2 fails only that
/// one call and a body may refuse frames for a while.
const STALLED: Duration = Duration::from_secs(1);
/// How long a setting asked of the camera shows as asked before the strip goes back to what the
/// camera says, since a setting can take seconds.
pub(crate) const PENDING: Duration = Duration::from_secs(5);
/// A shot's thumbnail in the strip, and the last shot on the stage, the spec's xx-large.
const THUMB: u32 = 128;
const STAGE: u32 = 1024;
/// How long a window that closes waits for its session to land what the camera handed over.
const FINISH: Duration = Duration::from_secs(5);
/// How long a camera another program still holds is waited for, ten times.
const BUSY: Duration = Duration::from_millis(200);
const NO_CAMERA: &str = "Connect a Sony Alpha by USB with its USB Connection Mode set to PC Remote";

/// What the tab asks of the session.
enum Command {
    Shoot,
    /// Press the shutter halfway, which focuses.
    Focus,
    /// Do what the session's slot says of the point to focus at.
    Point,
    /// Land the shots in this folder from now on.
    Folder(PathBuf),
    /// Fetch the live view, while the tab is in front, or stop.
    Live(bool),
    /// Change the setting of this code to this value.
    Set(u16, Value),
}

/// What the session tells the tab.
enum News {
    Connected(String),
    /// A live-view frame waits in the session's slot.
    Frame,
    /// The camera failed a frame, so the stage drops the one it shows.
    Stalled,
    /// The settings of the strip as the camera describes them now.
    Settings(Vec<Prop>),
    /// The camera did not take the setting of this code, with why.
    Refused(u16, String),
    /// Shoot or Focus let go of the shutter as the camera found no focus, so a camera that needs
    /// focus fired nothing.
    NoFocus,
    /// Whether the camera holds a point to focus at.
    Point(bool),
    /// A shot landed, its rendered file first.
    Landed(Vec<PathBuf>),
    /// A shot that did not land, with why.
    Lost(String),
    /// The session ended, with why where it failed.
    Ended(Option<String>),
}

/// Where the session leaves the newest live-view frame for the tab to take, and the tab what it
/// asks of the point to focus at. What the other has not taken yet is replaced, so a busy main loop
/// skips frames, a busy session clicks, and neither queues them.
#[derive(Default)]
struct Slot {
    frame: Mutex<Option<Live>>,
    point: Mutex<Option<Point>>,
}

fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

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
                .map(|v| colibri_camera::label(self.code, v))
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
    stage: gtk::Stack,
    status: adw::StatusPage,
    retry: gtk::Button,
    /// Connect over Wi-Fi… beside Try Again.
    wifi_button: gtk::Button,
    /// What the last session over Wi-Fi logged in with, which Reconnect logs in with again, none
    /// for a session on USB.
    wifi: RefCell<Option<wifi::Login>>,
    /// The last shot, which the stage shows once one landed where no live view comes.
    last: gtk::Picture,
    /// The live view, which the stage shows once its first frame came.
    live: gtk::Picture,
    /// Over the live view while the camera holds a point to focus at, which it cancels.
    cancel: gtk::Button,
    /// What the session and the tab leave each other.
    slot: RefCell<Arc<Slot>>,
    /// The strip of settings under the stage, and its settings.
    settings: gtk::Box,
    dials: Vec<Rc<Dial>>,
    strip: gtk::Box,
    shots: gtk::ScrolledWindow,
    said: gtk::Label,
    folder_label: gtk::Label,
    /// The folder shots land in, from the library's root.
    folder: RefCell<String>,
    /// The template the session names them by, under that folder.
    template: RefCell<String>,
    commands: RefCell<Option<mpsc::Sender<Command>>>,
    /// The camera's name while a session is up.
    ready: RefCell<Option<String>>,
    /// Counts the sessions started, so only the newest one's news lands.
    session: Cell<u64>,
    /// Whether the camera is being looked for, before its session starts.
    looking: Cell<bool>,
    /// What tells that the session's thread is done, by hanging up.
    done: RefCell<Option<mpsc::Receiver<()>>>,
    /// Why the last session ended, or that none started, which the stage says while no camera is
    /// on USB.
    why: RefCell<String>,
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
/// shots land in, and connect the camera unless a session is up or on its way.
pub fn open(window: &Rc<Window>) {
    let Some(camera) = made(window) else {
        return;
    };
    window.bring_up(&camera.page, "camera-photo-symbolic", "Camera");
    if camera.commands.borrow().is_none() && !camera.looking.get() {
        // The palette and a camera's toast look on USB.
        camera.wifi.take();
        camera.connect();
    }
}

/// Start a session over Wi-Fi through `forward`, which `login` opened, in the Camera tab brought
/// to the front, in place of the session there was.
pub fn open_wifi(window: &Rc<Window>, forward: colibri_camera::Forward, login: wifi::Login) {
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
        // The shots the camera handed over land before the window goes, since the process may
        // end with it.
        let weak = Rc::downgrade(&camera);
        window.window.connect_close_request(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.finish();
            }
            glib::Propagation::Proceed
        });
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
        let choices = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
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
        // Where it stands, the live view, or the last shot where no live view comes.
        let stage = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        let live = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .build();
        let (live_view, cancel) = point::view(&live);
        stage.add_named(&status, Some("status"));
        stage.add_named(&last, Some("last"));
        stage.add_named(&live_view, Some("live"));
        let settings = gtk::Box::builder()
            .spacing(18)
            .halign(gtk::Align::Center)
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(6)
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
                settings.append(&item);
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
        let bar = gtk::Box::builder()
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        let ftp = ftp::Ftp::new();
        said.set_hexpand(true);
        bar.append(&said);
        bar.append(&pick);
        bar.append(&ftp.switch);
        bar.append(&shoot);
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&stage);
        page.append(&settings);
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        page.append(&shots);
        page.append(&ftp.panel);
        page.append(&bar);
        let camera = Rc::new(Camera {
            page,
            stage,
            status,
            retry,
            wifi_button,
            wifi: RefCell::default(),
            last,
            live,
            cancel,
            slot: RefCell::default(),
            settings,
            dials,
            strip,
            shots,
            said,
            folder_label,
            folder: RefCell::new(folder),
            template: RefCell::default(),
            commands: RefCell::default(),
            ready: RefCell::default(),
            session: Cell::new(0),
            looking: Cell::new(false),
            done: RefCell::default(),
            why: RefCell::new(NO_CAMERA.to_string()),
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
        // The live view runs while the tab is in front.
        let weak = Rc::downgrade(&camera);
        camera.page.connect_map(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.ask(Command::Live(true));
            }
        });
        let weak = Rc::downgrade(&camera);
        camera.page.connect_unmap(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.ask(Command::Live(false));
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

    /// Ask the camera for the value at `at` of `dial`, picked in its dropdown, which shows as
    /// asked until the camera reports it, or for [`PENDING`] at most.
    fn picked(&self, dial: &Rc<Dial>, at: u32) {
        let Some(value) = dial.values.borrow().get(at as usize).cloned() else {
            return;
        };
        if value == *dial.current.borrow() {
            dial.asked.take();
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
                let kept = colibri_camera::label(dial.code, &dial.current.borrow());
                let asked = colibri_camera::label(dial.code, &value);
                let name = dial.name;
                window.toast(&format!(
                    "The camera kept {name} at {kept} instead of {asked}"
                ));
            }
        });
    }

    /// Show the session's newest frame in the stage.
    fn show_frame(&self) {
        let frame = lock(&self.slot.borrow().frame).take();
        let Some(frame) = frame else {
            return;
        };
        self.live.set_paintable(Some(&self.framed(&frame)));
        // Unless the session is ending meanwhile.
        if self.ready() {
            self.stage.set_visible_child_name("live");
        }
        #[cfg(feature = "bench")]
        self.frames.set(self.frames.get() + 1);
    }

    fn root(&self) -> Option<PathBuf> {
        let library = self.window.upgrade()?.library()?;
        Some(library.local()?.root().to_path_buf())
    }

    /// Say where it stands on the stage, with a spinner while `busy` and Try Again otherwise.
    fn say(&self, title: &str, description: &str, busy: bool) {
        match busy {
            true => {
                (self.status).set_paintable(Some(&adw::SpinnerPaintable::new(Some(&self.status))))
            }
            false => self.status.set_icon_name(Some("camera-photo-symbolic")),
        }
        self.status.set_title(title);
        self.status.set_description(Some(description));
        let idle = !busy && self.ready.borrow().is_none();
        self.retry.set_visible(idle);
        self.wifi_button.set_visible(idle);
        self.retry.set_label(match self.wifi.borrow().is_some() {
            true => "_Reconnect",
            false => "_Try Again",
        });
        self.stage.set_visible_child_name("status");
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
            let found = off_thread("camera", colibri_camera::find).await;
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
                            Err(colibri_camera::Error::Busy) => std::thread::sleep(BUSY),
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
    fn start_wifi(self: &Rc<Self>, forward: Option<colibri_camera::Forward>) {
        let Some(login) = self.wifi.borrow().clone() else {
            return;
        };
        self.start(move || {
            let forward = match forward {
                Some(forward) => forward,
                None => login.open()?,
            };
            Ok(Box::new(colibri_camera::PtpIp::through(
                forward, "colibri",
            )?))
        });
    }

    /// Start a session on the camera `link` opens, on a thread of its own.
    fn start(
        self: &Rc<Self>,
        link: impl FnOnce() -> colibri_camera::Result<Box<dyn Transport>> + Send + 'static,
    ) {
        let (Some(root), Some(window)) = (self.root(), self.window.upgrade()) else {
            return;
        };
        let (commands, asked) = mpsc::channel();
        let (tell, mut news) = futures_channel::mpsc::unbounded();
        let folder = root.join(&*self.folder.borrow());
        let template = window.shell.config.borrow().import_template.clone();
        self.template.replace(template.clone());
        let (finished, done) = mpsc::channel::<()>();
        let slot = Arc::<Slot>::default();
        self.slot.replace(slot.clone());
        let started = std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                session(link, folder, &template, &asked, &tell, &slot);
                drop(finished);
            });
        if let Err(e) = started {
            return self.ended(Some(format!("Cannot start the session: {e}")));
        }
        if self.page.is_mapped() {
            let _ = commands.send(Command::Live(true));
        }
        self.commands.replace(Some(commands));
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
        let over = (self.wifi.borrow().as_ref())
            .map(|login| format!("Over Wi-Fi to the camera at {}", login.address));
        self.say("Connecting", over.as_deref().unwrap_or_default(), true);
        let (weak, nth) = (Rc::downgrade(self), self.session.get() + 1);
        self.session.set(nth);
        glib::spawn_future_local(async move {
            while let Ok(news) = news.recv().await {
                match weak.upgrade() {
                    Some(camera) if camera.session.get() == nth => camera.heard(news),
                    _ => return,
                }
            }
        });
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
                return self.stage.set_visible_child_name(stage);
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
                    self.stage.set_visible_child_name("live");
                } else if self.landed.get() == 0 {
                    let (place, template) = (self.folder_label.label(), self.template.borrow());
                    let said = format!(
                        "Shoot here or on the camera, and each shot lands in {place} as {template}"
                    );
                    self.say(&name, &said, false);
                } else {
                    self.stage.set_visible_child_name("last");
                }
            }
            News::Landed(paths) => self.landed(&window, paths),
            News::Lost(why) => window.toast(&why),
            News::Ended(why) => self.ended(why),
        }
        window.sync_front();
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
            .tooltip_text(
                paths
                    .iter()
                    .map(|p| p.strip_prefix(&root).unwrap_or(p).to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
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
        let mut thumbs = crate::grid::thumbs::read(source.clone(), vec![rel.clone()], THUMB);
        let tile = picture.downgrade();
        glib::spawn_future_local(async move {
            if let (Ok((_, texture)), Some(picture)) = (thumbs.recv().await, tile.upgrade()) {
                picture.set_paintable(texture.as_ref());
            }
        });
        // The stage shows the newest shot, whichever of their thumbnails comes first.
        let mut thumbs = crate::grid::thumbs::read(source, vec![rel], STAGE);
        let (weak, nth) = (Rc::downgrade(self), self.landed.get());
        glib::spawn_future_local(async move {
            let texture = thumbs.recv().await;
            let camera = weak.upgrade().filter(|c| c.landed.get() == nth);
            if let (Ok((_, texture)), Some(camera)) = (texture, camera) {
                camera.last.set_paintable(texture.as_ref());
            }
        });
        // The live view keeps the stage, where one comes.
        if self.live.paintable().is_none() {
            self.stage.set_visible_child_name("last");
        }
        #[cfg(feature = "bench")]
        self.paths.borrow_mut().push(paths);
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
        let why = match self.wifi.borrow().as_ref() {
            Some(login) if was_up => {
                format!(
                    "The Wi-Fi link to the camera at {} dropped: {why}",
                    login.address
                )
            }
            _ => why,
        };
        self.why.replace(why);
        self.idle();
        if let Some(window) = self.window.upgrade() {
            window.sync_front();
        }
    }

    /// Say on the stage, while no camera is on USB nor looked for, that shots come over FTP
    /// where its receiver is on, and why no camera is on USB, with Try Again.
    fn idle(&self) {
        if self.commands.borrow().is_some() || self.looking.get() {
            return;
        }
        let why = self.why.borrow().clone();
        if !self.ftp.on() {
            return self.say("No Camera", &why, false);
        }
        let template = (self.window.upgrade())
            .map(|w| w.shell.config.borrow().import_template.clone())
            .unwrap_or_default();
        let said = format!(
            "Each shot the camera sends by FTP Transfer lands in {} as {template}\n\n{why}",
            self.folder_label.label()
        );
        self.say("Taking Shots over FTP", &said, false);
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

    fn set_folder(&self, root: &Path, path: &Path) {
        let Ok(rel) = path.strip_prefix(root) else {
            if let Some(window) = self.window.upgrade() {
                window.toast("Shots land only in a folder of the library");
            }
            return;
        };
        self.folder.replace(rel.to_string_lossy().into_owned());
        self.show_folder();
        if let Some(commands) = self.commands.borrow().as_ref() {
            let _ = commands.send(Command::Folder(path.to_path_buf()));
        }
        self.ftp.move_to(path);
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

    /// End the session and the FTP receiver and wait for both, [`FINISH`] at most, as the window
    /// closes.
    fn finish(&self) {
        self.clear();
        let until = Instant::now() + FINISH;
        for done in [self.done.take(), self.ftp.done.take()]
            .into_iter()
            .flatten()
        {
            let _ = done.recv_timeout(until.saturating_duration_since(Instant::now()));
        }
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

/// Bring the choice selected into view each time `dropdown` pops its list up, which GTK leaves
/// where it was, at the top at first (user decision 2026-12-23), the keyboard going on from there.
fn scroll_to_selected(dropdown: &gtk::DropDown) {
    let Some(list) = descendant::<gtk::ListView>(dropdown.upcast_ref()) else {
        return;
    };
    let dropdown = dropdown.downgrade();
    list.connect_map(move |list| {
        let dropdown = dropdown.clone();
        // Once the list has its size, as before that it has no rows to scroll to.
        // ponytail: so its first popup shows a frame at its top; scrolling in the frame clock's
        // layout phase would spare that frame.
        list.add_tick_callback(move |list, _| {
            if list.vadjustment().is_none_or(|a| a.page_size() <= 0.0) {
                return glib::ControlFlow::Continue;
            }
            let at = dropdown.upgrade().map(|d| d.selected());
            if let Some(at) = at.filter(|&at| at != gtk::INVALID_LIST_POSITION) {
                list.scroll_to(at, gtk::ListScrollFlags::FOCUS, None);
            }
            glib::ControlFlow::Break
        });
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

/// Let go of the mount gvfs made of the camera at `device`, so its interface is free.
async fn unmount(device: &str) {
    for mount in gio::VolumeMonitor::get().mounts() {
        let of = mount.volume().and_then(|v| v.identifier("unix-device"));
        let gphoto2 = mount.root().uri_scheme().as_deref() == Some("gphoto2");
        if gphoto2 && of.as_deref() == Some(device) {
            let none = gio::MountOperation::NONE;
            if let Err(e) = mount
                .unmount_with_operation_future(gio::MountUnmountFlags::NONE, none)
                .await
            {
                tracing::warn!("cannot let go of gvfs's mount of the camera: {e}");
            }
        }
    }
}

/// Land `shot` in `folder` named by `template`, `{seq}` counting from `next`, and tell where it
/// landed or why it did not, `camera` naming the camera where the shot's EXIF names none.
fn land(
    shot: colibri_camera::Shot,
    folder: &Path,
    template: &str,
    camera: &str,
    next: &mut usize,
    say: &dyn Fn(News),
) {
    let files: Vec<(String, Vec<u8>)> = shot.into_iter().map(|f| (f.name, f.bytes)).collect();
    let landed = match colibri_core::import::land_shot(folder, template, &files, camera, next) {
        // A template edited by hand that does not read never costs a shot, which the camera
        // holds no more, so it keeps the camera's name.
        Err(colibri_core::Error::Template(why)) => {
            say(News::Lost(format!(
                "The import template does not read, so the shot keeps the camera's name: {why}"
            )));
            colibri_core::import::land_shot(folder, "{name}", &files, camera, next)
        }
        landed => landed,
    };
    match landed {
        Ok(paths) => say(News::Landed(paths)),
        Err(e) => say(News::Lost(format!(
            "Cannot save the shot {}: {e}",
            files[0].0
        ))),
    }
}

/// The session on the camera `link` opens: shoot, focus, at the point `slot` holds too, and change
/// settings when asked, poll for shots and land each in `folder` named by `template`, tell the
/// settings of the strip as they change and, while the tab is in front, leave each live-view frame
/// decoded in `slot`, until the tab lets go of its end of `asked` or the camera goes.
fn session(
    link: impl FnOnce() -> colibri_camera::Result<Box<dyn Transport>>,
    mut folder: PathBuf,
    template: &str,
    asked: &mpsc::Receiver<Command>,
    tell: &futures_channel::mpsc::UnboundedSender<News>,
    slot: &Slot,
) {
    let say = |news| _ = tell.unbounded_send(news);
    let mut camera = match link().and_then(colibri_camera::Camera::connect) {
        Ok(camera) => camera,
        Err(e) => return say(News::Ended(Some(format!("Cannot connect the camera: {e}")))),
    };
    let info = &camera.info;
    say(News::Connected(format!(
        "{} {}",
        info.manufacturer, info.model
    )));
    let model = info.model.clone();
    // `{seq}` counts this session's shots from the first free number.
    let mut next = 1;
    // Whether the tab is in front, when the live view may be asked for again after the camera
    // failed a frame and whether that was told, and whether no frame was ready when last asked.
    let (mut live, mut resume, mut told_stall, mut waiting) = (false, Instant::now(), false, false);
    let mut told: Vec<Prop> = Vec::new();
    // Whether the tab was told that the camera holds a point.
    let mut held = false;
    let failed = loop {
        match asked.try_recv() {
            Ok(Command::Shoot) => match camera.shoot() {
                Ok(true) => {}
                Ok(false) => say(News::NoFocus),
                Err(e) => break Some(format!("Cannot shoot: {e}")),
            },
            Ok(Command::Focus) => match camera.focus() {
                Ok(true) => {}
                Ok(false) => say(News::NoFocus),
                Err(e) => break Some(format!("Cannot focus: {e}")),
            },
            Ok(Command::Point) => {
                use colibri_camera::Error::{ManualFocus, NoPoint};
                let point = lock(&slot.point).take();
                match point {
                    Some(Point::At(x, y)) => match camera.focus_at(x, y) {
                        Ok(true) => {}
                        Ok(false) => say(News::NoFocus),
                        Err(e @ (ManualFocus | NoPoint)) => {
                            say(News::Lost(format!("Cannot focus there: {e}")));
                        }
                        Err(e) => break Some(format!("Cannot focus: {e}")),
                    },
                    // A camera gone fails the poll right after.
                    Some(Point::Cancel) => {
                        if let Err(e) = camera.cancel_point() {
                            let why = format!("Cannot let the camera choose the focus: {e}");
                            say(News::Lost(why));
                        }
                    }
                    None => {}
                }
            }
            Ok(Command::Folder(to)) => (folder, next) = (to, 1),
            Ok(Command::Live(on)) => live = on,
            // A camera gone fails the poll right after.
            Ok(Command::Set(code, value)) => {
                if let Err(e) = camera.set(code, &value) {
                    let label = colibri_camera::label(code, &value);
                    say(News::Refused(code, format!("Cannot set {label}: {e}")));
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => break None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        // ponytail: the settings are read before each frame, which the a7C II took 11 to 128 ms
        // for under libgphoto2's debug log; read them every POLL while viewing if that halves the
        // frame rate.
        let viewing = live && Instant::now() >= resume;
        let wait = match (viewing, waiting) {
            (false, _) => POLL,
            (true, false) => Duration::ZERO,
            (true, true) => RETRY,
        };
        let shots = match camera.poll(wait) {
            Ok(shots) => shots,
            Err(e) => break Some(format!("Cannot reach the camera: {e}")),
        };
        for shot in shots {
            land(shot, &folder, template, &model, &mut next, &say);
        }
        let settings: Vec<Prop> = (SETTINGS.iter())
            .filter_map(|(code, _)| camera.props().iter().find(|p| p.code == *code).cloned())
            .collect();
        if settings != told {
            told = settings.clone();
            say(News::Settings(settings));
        }
        let holds = camera.point_holds();
        if std::mem::replace(&mut held, holds) != holds {
            say(News::Point(holds));
        }
        if !viewing {
            continue;
        }
        match camera.frame() {
            Ok(Some(frame)) => {
                waiting = false;
                match gdk::Texture::from_bytes(&glib::Bytes::from_owned(frame.jpeg)) {
                    Ok(texture) => {
                        let live = Live {
                            texture,
                            af: frame.af,
                            focused: camera.focused(),
                        };
                        // The tab hears of a frame only where it took the last one.
                        if lock(&slot.frame).replace(live).is_none() {
                            say(News::Frame);
                        }
                    }
                    Err(e) => tracing::debug!("a live-view frame does not decode: {e}"),
                }
            }
            Ok(None) => waiting = true,
            Err(colibri_camera::Error::Link(e)) => {
                break Some(format!("Cannot reach the camera: {e}"));
            }
            // The session shoots on meanwhile.
            Err(e) => {
                resume = Instant::now() + STALLED;
                say(News::Stalled);
                if !std::mem::replace(&mut told_stall, true) {
                    say(News::Lost(format!(
                        "The camera gave no live-view frame: {e}"
                    )));
                }
            }
        }
    };
    // The files read and still waiting for a partner, which the camera holds no more.
    for shot in camera.rest() {
        land(shot, &folder, template, &model, &mut next, &say);
    }
    if failed.is_none()
        && let Err(e) = camera.close()
    {
        tracing::debug!("the camera's session did not close: {e}");
    }
    say(News::Ended(failed));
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

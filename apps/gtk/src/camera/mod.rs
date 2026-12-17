//! The Camera tab: a Sony Alpha in PC Remote mode tethered over USB (user decisions 2026-12-17),
//! with where it stands, the folder its shots land in, Shoot (`F12`) and the session's shots as
//! they land.
//!
//! A thread of the tab's own holds the session (`colibri_camera::Camera`) and polls it for shots,
//! fired from here or on the camera's own shutter, and lands each in the folder named by the
//! import's template (`import::land_shot`), so the watcher brings it into the grid as any new
//! photo. GNOME's gvfs mounts a camera it sees and so holds it, so that mount is let go first.
//! The stage above the shots leaves room for Phase 1b's live view over a strip of settings.

use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_camera::Transport;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::time::Duration;

/// How long a poll waits for the camera's news, which a press of Shoot waits behind at most.
const POLL: Duration = Duration::from_millis(100);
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
    /// Land the shots in this folder from now on.
    Folder(PathBuf),
}

/// What the session tells the tab.
enum News {
    Connected(String),
    /// A shot landed, its rendered file first.
    Landed(Vec<PathBuf>),
    /// A shot that did not land, with why.
    Lost(String),
    /// The session ended, with why where it failed.
    Ended(Option<String>),
}

pub struct Camera {
    pub page: gtk::Box,
    stage: gtk::Stack,
    status: adw::StatusPage,
    retry: gtk::Button,
    /// The last shot, which the stage shows once one landed.
    last: gtk::Picture,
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
    landed: Cell<usize>,
    /// Every shot landed, by its files' paths, for the drill.
    #[cfg(feature = "bench")]
    pub(crate) paths: RefCell<Vec<Vec<PathBuf>>>,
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
        camera.connect();
    }
}

/// Shoot, as the button and `F12` do.
pub fn shoot(window: &Window) {
    if let Some(commands) = window
        .camera
        .borrow()
        .as_ref()
        .and_then(|c| c.commands.borrow().clone())
    {
        let _ = commands.send(Command::Shoot);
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
        let status = adw::StatusPage::builder()
            .vexpand(true)
            .child(&retry)
            .build();
        let last = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        // Where the live view and its strip of settings go in Phase 1b.
        let stage = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        stage.add_named(&status, Some("status"));
        stage.add_named(&last, Some("last"));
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
        said.set_hexpand(true);
        bar.append(&said);
        bar.append(&pick);
        bar.append(&shoot);
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&stage);
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        page.append(&shots);
        page.append(&bar);
        let camera = Rc::new(Camera {
            page,
            stage,
            status,
            retry,
            last,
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
            landed: Cell::new(0),
            #[cfg(feature = "bench")]
            paths: RefCell::default(),
            window: Rc::downgrade(window),
        });
        camera.show_folder();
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
        camera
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
        self.retry
            .set_visible(!busy && self.ready.borrow().is_none());
        self.stage.set_visible_child_name("status");
    }

    /// Look for the camera, let go of gvfs's mount of it and start a session on it.
    fn connect(self: &Rc<Self>) {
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
        let started = std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                session(link, folder, &template, &asked, &tell);
                drop(finished);
            });
        if let Err(e) = started {
            return self.ended(Some(format!("Cannot start the session: {e}")));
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
        self.say("Connecting", "", true);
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
            News::Connected(name) => {
                self.said.set_label(&format!("{name} is connected"));
                self.ready.replace(Some(name.clone()));
                if self.landed.get() == 0 {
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
        let shots = match self.landed.get() {
            1 => "1 shot".to_string(),
            n => format!("{n} shots"),
        };
        let name = self.ready.borrow().clone().unwrap_or_default();
        self.said
            .set_label(&format!("{name} is connected, {shots}, the last as {rel}"));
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
        self.stage.set_visible_child_name("last");
        #[cfg(feature = "bench")]
        self.paths.borrow_mut().push(paths);
    }

    /// Show the session ended, saying `why` where it failed, with Try Again.
    fn ended(&self, why: Option<String>) {
        self.looking.set(false);
        self.commands.take();
        self.ready.take();
        self.said.set_label("");
        let why = why.unwrap_or_else(|| NO_CAMERA.to_string());
        self.say("No Camera", &why, false);
        if let Some(window) = self.window.upgrade() {
            window.sync_front();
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
    }

    /// Whether a session is up, which Shoot needs.
    pub fn ready(&self) -> bool {
        self.ready.borrow().is_some()
    }

    /// Whether the stage and every shot of the strip show their thumbnails, for the drill's
    /// picture.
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
        self.last.paintable().is_some()
    }

    /// End the session and wait for it, [`FINISH`] at most, as the window closes.
    fn finish(&self) {
        self.clear();
        if let Some(done) = self.done.take() {
            let _ = done.recv_timeout(FINISH);
        }
    }

    /// End the session, on its own thread, as the tab closes, and pass over its news from now on.
    pub fn clear(&self) {
        self.looking.set(false);
        self.commands.take();
        self.ready.take();
        self.session.set(self.session.get() + 1);
    }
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

/// The session on the camera `link` opens: shoot when asked, poll for shots and land each in
/// `folder` named by `template`, until the tab lets go of its end of `asked` or the camera goes.
fn session(
    link: impl FnOnce() -> colibri_camera::Result<Box<dyn Transport>>,
    mut folder: PathBuf,
    template: &str,
    asked: &mpsc::Receiver<Command>,
    tell: &futures_channel::mpsc::UnboundedSender<News>,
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
    let land = |shot: colibri_camera::Shot, folder: &Path, next: &mut usize| {
        let files: Vec<(String, Vec<u8>)> = shot.into_iter().map(|f| (f.name, f.bytes)).collect();
        let landed = match colibri_core::import::land_shot(folder, template, &files, &model, next) {
            // A template edited by hand that does not read never costs a shot, which the camera
            // holds no more, so it keeps the camera's name.
            Err(colibri_core::Error::Template(why)) => {
                say(News::Lost(format!(
                    "The import template does not read, so the shot keeps the camera's name: {why}"
                )));
                colibri_core::import::land_shot(folder, "{name}", &files, &model, next)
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
    };
    let failed = loop {
        match asked.try_recv() {
            Ok(Command::Shoot) => {
                if let Err(e) = camera.shoot() {
                    break Some(format!("Cannot shoot: {e}"));
                }
            }
            Ok(Command::Folder(to)) => (folder, next) = (to, 1),
            Err(mpsc::TryRecvError::Disconnected) => break None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let shots = match camera.poll(POLL) {
            Ok(shots) => shots,
            Err(e) => break Some(format!("Cannot reach the camera: {e}")),
        };
        for shot in shots {
            land(shot, &folder, &mut next);
        }
    };
    // The files read and still waiting for a partner, which the camera holds no more.
    for shot in camera.rest() {
        land(shot, &folder, &mut next);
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

//! The Camera tab's FTP receiver (user decision 2026-12-17): while its switch is on, the camera's
//! Auto FTP Transfer uploads each shot over the network, which lands as a tethered shot does, with
//! or without a camera on USB. Meanwhile the stage shows a page of its own (user decision
//! 2026-12-24), which gives what to register as the camera's FTP server and turns to the transfer
//! while the camera sends. The password is one for the app, made the first time a switch goes on
//! and kept in the keyring (user decision 2026-12-24), so it is typed on the camera once.

use super::Camera;
use crate::keyring;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{OnceLock, mpsc};
use violetear_camera::ftp::{self, Receiver, Sent, Transfer};
use violetear_tether::{Landing, News, Waiting, photo, take};

/// How wide the page's column is at most.
const COLUMN: i32 = 420;
/// What the keyring files the password under in place of a server, which no camera's or Nextcloud
/// server's address can be, as it holds a space.
const KEPT: &str = "FTP Transfer";
/// The password once a switch went on, the keyring's or a new one.
static SECRET: OnceLock<String> = OnceLock::new();

/// The switch, the page and the receiver's thread.
pub(super) struct Ftp {
    pub switch: gtk::ToggleButton,
    pub page: adw::StatusPage,
    /// What to register on the camera, or how its transfer stands.
    views: gtk::Stack,
    host: gtk::Label,
    port: gtk::Label,
    password: gtk::Label,
    said: gtk::Label,
    bar: gtk::ProgressBar,
    /// The names of the files on their way, a line each, and how much of each came.
    names: gtk::Label,
    sizes: gtk::Label,
    speed: gtk::Label,
    /// Whether a file is on its way.
    coming: Cell<bool>,
    /// Tells the receiver's thread the folder shots land in, which ends it by hanging up.
    folder: RefCell<Option<mpsc::Sender<PathBuf>>>,
    /// What tells that the receiver's thread is done, by hanging up.
    pub done: RefCell<Option<mpsc::Receiver<()>>>,
    /// How the shots that could not land stand, which lie in their folder.
    pub waiting: RefCell<Waiting>,
    /// Counts the receivers started, so only the newest one's news lands.
    nth: Cell<u64>,
    /// Whether the receiver listens on any free port, for the drill, else on [`ftp::PORT`].
    #[cfg(feature = "bench")]
    pub(crate) any_port: Cell<bool>,
}

impl Ftp {
    pub fn new() -> Ftp {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&gtk::Image::from_icon_name("network-wireless-symbolic"));
        content.append(&gtk::Label::new(Some("FTP Transfer")));
        let switch = gtk::ToggleButton::builder()
            .child(&content)
            .css_classes(["flat"])
            .build();
        // As the camera's Server Setting names its fields.
        let settings = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(6)
            .halign(gtk::Align::Center)
            .build();
        let values = [
            "Host Name",
            "Port",
            "User",
            "Password",
            "Secure Protocol",
            "Passive Mode",
        ];
        let mut row = 0;
        let values = values.map(|name| {
            let name = gtk::Label::builder()
                .label(name)
                .xalign(1.0)
                .valign(gtk::Align::BaselineFill)
                .css_classes(["dimmed"])
                .build();
            let value = gtk::Label::builder()
                .selectable(true)
                .xalign(0.0)
                .valign(gtk::Align::BaselineFill)
                .wrap(true)
                .build();
            settings.attach(&name, 0, row, 1, 1);
            settings.attach(&value, 1, row, 1, 1);
            row += 1;
            value
        });
        let [host, port, user, password, secure, passive] = values;
        password.add_css_class("monospace");
        user.set_label(ftp::USER);
        secure.set_label("Off");
        passive.set_label("On");
        let said = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["dimmed", "caption"])
            .build();
        let details = gtk::Box::new(gtk::Orientation::Vertical, 12);
        details.append(&settings);
        details.append(&said);

        let bar = gtk::ProgressBar::builder().margin_bottom(12).build();
        let names = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let (sizes, speed) = (gtk::Label::new(None), gtk::Label::new(None));
        let apart = gtk::pango::AttrList::new();
        apart.insert(gtk::pango::AttrFloat::new_line_height(1.4));
        names.set_attributes(Some(&apart));
        sizes.set_attributes(Some(&apart));
        let of_all = gtk::Label::new(Some("Speed"));
        let transfer = gtk::Box::new(gtk::Orientation::Vertical, 6);
        transfer.append(&bar);
        for (name, number) in [(&names, &sizes), (&of_all, &speed)] {
            name.set_hexpand(true);
            name.set_xalign(0.0);
            number.set_xalign(1.0);
            number.add_css_class("numeric");
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            line.append(name);
            line.append(number);
            transfer.append(&line);
        }
        of_all.add_css_class("dimmed");
        speed.add_css_class("dimmed");

        let views = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        views.add_named(&details, Some("details"));
        views.add_named(&transfer, Some("transfer"));
        let column = adw::Clamp::builder()
            .maximum_size(COLUMN)
            .child(&views)
            .build();
        let page = adw::StatusPage::builder()
            .icon_name("network-wireless-symbolic")
            .child(&column)
            .css_classes(["compact"])
            .build();
        Ftp {
            switch,
            page,
            views,
            host,
            port,
            password,
            said,
            bar,
            names,
            sizes,
            speed,
            coming: Cell::new(false),
            folder: RefCell::default(),
            done: RefCell::default(),
            waiting: RefCell::default(),
            nth: Cell::new(0),
            #[cfg(feature = "bench")]
            any_port: Cell::new(false),
        }
    }

    /// Whether the receiver runs, whose page the stage shows meanwhile.
    pub fn on(&self) -> bool {
        self.folder.borrow().is_some()
    }

    /// Land the shots in `folder` from now on.
    pub fn move_to(&self, folder: &Path) {
        if let Some(asked) = self.folder.borrow().as_ref() {
            let _ = asked.send(folder.to_path_buf());
        }
    }

    /// Show what the camera needs to reach the receiver on `port` with `secret`.
    fn show(&self, port: u16, secret: &str) {
        // A line each, on a machine in several networks, of which the camera is on one.
        let hosts: Vec<String> = ftp::addresses().iter().map(|ip| ip.to_string()).collect();
        self.host.set_label(&match hosts.is_empty() {
            true => "this computer's address".to_string(),
            false => hosts.join("\n"),
        });
        self.port.set_label(&port.to_string());
        self.password.set_label(secret);
        self.said.set_label(&format!(
            "Let TCP ports {port} to {} through this computer’s firewall. The password and the photos \
             are sent unencrypted.",
            port.saturating_add(ftp::PASSIVE)
        ));
        self.wait("Waiting for the Camera");
    }

    /// Show what to register on the camera under `title`, while it sends nothing.
    fn wait(&self, title: &str) {
        self.coming.set(false);
        self.page.set_title(title);
        self.page.set_description(Some(
            "Enter these on the camera under FTP Transfer Func. › Server Setting",
        ));
        self.views.set_visible_child_name("details");
    }

    /// Show how the camera's transfer stands, and at its end how many shots came.
    pub fn stands(&self, now: &Transfer) {
        if now.over {
            return self.wait(&match now.photos {
                0 => "No Photos Received".to_string(),
                1 => "1 Photo Received".to_string(),
                n => format!("{n} Photos Received"),
            });
        }
        // The camera pauses between its login and its first file.
        if now.files.is_empty() {
            return self.wait("Camera Connected");
        }
        self.coming.set(now.files.iter().any(|file| file.coming));
        self.page.set_title("Receiving Photos");
        let photos = now.photos;
        (self.page).set_description(Some(&format!("{photos} so far")));
        // How much is still to come the camera never says, so the bar only moves as the bytes do.
        if self.coming.get() {
            self.bar.pulse();
        }
        // Always in MB, so that a number that grows never changes its unit.
        let mb = |bytes: u64| format!("{:.1} MB", bytes as f64 / 1e6);
        // A line for each file, dimmed once it came.
        let lines = |of: &dyn Fn(&Sent) -> String| {
            let line = |file: &Sent| {
                let text = glib::markup_escape_text(&of(file));
                match file.coming {
                    true => text.to_string(),
                    false => format!("<span alpha='55%'>{text}</span>"),
                }
            };
            now.files.iter().map(line).collect::<Vec<_>>().join("\n")
        };
        self.names.set_markup(&lines(&|file| file.name.clone()));
        self.sizes.set_markup(&lines(&|file| mb(file.bytes)));
        self.speed.set_label(&format!("{}/s", mb(now.rate)));
        self.views.set_visible_child_name("transfer");
    }
}

/// What a toast says of uploads that stay hidden in their folder, as `why` says.
fn stays(why: &str) -> String {
    format!("{why}, so it lands once FTP Transfer is on for its folder again")
}

/// Land the uploads left in the folders of the library that `window` opened, as FTP Transfer does as
/// it goes on for one, so that no photo the camera handed over stays hidden.
// ponytail: reads every folder's names again right after the walk did, so have the walk tell of them
// if that ever shows, as on a slow mount.
pub(crate) fn land_left(window: &Rc<Window>) {
    let Some(library) = window.library().filter(|l| l.local().is_some()) else {
        return;
    };
    let template = window.shell.config.borrow().import_template.clone();
    // Whose uploads may still wait for their partners.
    let receiving = window.shell.receiving();
    let (tell, mut news) = futures_channel::mpsc::unbounded();
    glib::spawn_future_local(off_thread("camera", move || {
        let folders = library.folders().unwrap_or_default();
        let folders: Vec<PathBuf> = (library.local().into_iter())
            .flat_map(|l| folders.iter().map(|folder| l.root().join(folder)))
            .collect();
        // Not held while they are read, as a library opened anew waits for its old one.
        drop(library);
        let say = |news| _ = tell.unbounded_send(news);
        for folder in folders.into_iter().filter(|f| !receiving.contains(f)) {
            violetear_tether::land_left(folder, template.clone(), crate::trash::small_copy, &say);
        }
    }));
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        while let Ok(news) = news.recv().await {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match news {
                News::Waiting(now) if now.shots > 0 => window.toast(&stays(&now.why)),
                News::Note(note) => window.toast(&note),
                // The watcher brings them into the grid.
                _ => {}
            }
        }
    });
}

impl Camera {
    /// The folder the FTP receiver lands shots in while it runs.
    pub(crate) fn receiving(&self) -> Option<PathBuf> {
        let folder = self.root()?.join(&*self.folder.borrow());
        self.ftp.on().then_some(folder)
    }

    /// Have the receiver look at its folder as the drive that holds it goes, which lets go of the
    /// uploads that wait on it, and as it comes back, which lands them as those of a folder it goes
    /// on for.
    pub(super) fn follow_drives(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let look = move |_: &gio::VolumeMonitor, mount: &gio::Mount| {
            let folder = weak.upgrade().and_then(|camera| camera.receiving());
            let on =
                |folder: &PathBuf| mount.root().path().is_some_and(|at| folder.starts_with(at));
            if let (Some(camera), Some(folder)) = (weak.upgrade(), folder.filter(on)) {
                camera.ftp.move_to(&folder);
            }
        };
        crate::import::mounts().connect_mount_removed(look.clone());
        crate::import::mounts().connect_mount_added(look);
    }

    /// Start or stop the FTP receiver, as its switch turns, once its password is known.
    pub(super) fn receive(self: &Rc<Self>, on: bool) {
        if !on {
            self.ftp.folder.take();
            self.ftp.waiting.take();
            self.show_waiting();
            self.sync_stage();
            return self.watch();
        }
        if let Some(secret) = SECRET.get() {
            return self.listen(secret);
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            keyring::unlock().await;
            let kept = keyring::lookup(KEPT, ftp::USER).await;
            // Unless the switch went off meanwhile, as it does where the tab or the library goes, or
            // came on again and got its answer first.
            let waits = |camera: &Rc<Camera>| camera.ftp.switch.is_active() && !camera.ftp.on();
            let Some(camera) = weak.upgrade().filter(waits) else {
                return;
            };
            // Another window may have got it meanwhile.
            if let Some(secret) = SECRET.get() {
                return camera.listen(secret);
            }
            let secret = match &kept {
                Ok(Some(secret)) => Ok(secret.clone()),
                _ => ftp::password(),
            };
            let secret = match secret {
                Ok(secret) => SECRET.get_or_init(|| secret),
                Err(e) => return camera.unheard(&format!("Cannot make a password: {e}")),
            };
            camera.listen(secret);
            let window = camera.window.clone();
            drop(camera);
            let refused = match kept {
                Ok(Some(_)) => return,
                Ok(None) => keyring::store(KEPT, ftp::USER, secret).await.err(),
                // It may hold one all the same, which nothing is written over.
                Err(e) => Some(e),
            };
            if let (Some(e), Some(window)) = (refused, window.upgrade()) {
                window.toast(&format!("Cannot keep the FTP password in the keyring: {e}"));
            }
        });
    }

    /// Say `why` no receiver runs and turn its switch back off.
    fn unheard(&self, why: &str) {
        if let Some(window) = self.window.upgrade() {
            window.toast(why);
        }
        self.ftp.switch.set_active(false);
    }

    /// Start the FTP receiver, which a camera logs in to with `secret`.
    fn listen(self: &Rc<Self>, secret: &str) {
        let (Some(root), Some(window)) = (self.root(), self.window.upgrade()) else {
            return;
        };
        #[cfg(not(feature = "bench"))]
        let port = ftp::PORT;
        #[cfg(feature = "bench")]
        let port = if self.ftp.any_port.get() {
            0
        } else {
            ftp::PORT
        };
        let folder = root.join(&*self.folder.borrow());
        let receiver = match Receiver::start(port, secret, photo, &folder) {
            Ok(receiver) => receiver,
            Err(e) => {
                return self.unheard(&format!("Cannot take shots over FTP on port {port}: {e}"));
            }
        };
        let template = window.shell.config.borrow().import_template.clone();
        self.ftp.show(receiver.port, secret);
        let (asked, folder_asked) = mpsc::channel();
        let (tell, mut news) = futures_channel::mpsc::unbounded();
        let (finished, done) = mpsc::channel::<()>();
        let started = std::thread::Builder::new()
            .name("ftp-land".into())
            .spawn(move || {
                let say = |news| _ = tell.unbounded_send(news);
                take(
                    receiver,
                    Landing::new(folder, template).with_trash(crate::trash::small_copy),
                    &folder_asked,
                    &say,
                );
                drop(finished);
            });
        if let Err(e) = started {
            return self.unheard(&format!("Cannot take shots over FTP: {e}"));
        }
        self.ftp.folder.replace(Some(asked));
        self.ftp.done.replace(Some(done));
        let (weak, nth) = (Rc::downgrade(self), self.ftp.nth.get() + 1);
        self.ftp.nth.set(nth);
        glib::spawn_future_local(async move {
            while let Ok(news) = news.recv().await {
                let Some(camera) = weak.upgrade().filter(|c| c.ftp.nth.get() == nth) else {
                    return;
                };
                match news {
                    News::Waiting(now) if camera.ftp.on() => camera.waits(&camera.ftp.waiting, now),
                    // Turned off since.
                    News::Waiting(now) if now.shots > 0 => {
                        camera.heard(News::Note(stays(&now.why)));
                    }
                    News::Waiting(_) => {}
                    news => camera.heard(news),
                }
            }
        });
        self.sync_stage();
        self.watch();
    }

    /// Turn FTP Transfer off for a connection asked for, unless a file is coming in, which a toast
    /// says.
    pub(super) fn end_ftp(&self) -> bool {
        let busy = self.ftp.on() && self.ftp.coming.get();
        if !busy {
            self.ftp.switch.set_active(false);
        } else if let Some(window) = self.window.upgrade() {
            window.toast("Cannot connect while an FTP transfer is running");
        }
        !busy
    }

    /// Turn the receiver on at any free port, for the drill, answering its port and its password once
    /// it runs.
    #[cfg(feature = "bench")]
    pub(crate) fn receive_anywhere(&self) -> Option<(u16, String)> {
        self.ftp.any_port.set(true);
        self.ftp.switch.set_active(true);
        let port = self.ftp.port.label().parse().ok()?;
        (self.ftp.on()).then(|| (port, self.ftp.password.label().into()))
    }
}

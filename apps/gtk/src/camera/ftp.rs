//! The Camera tab's FTP receiver (user decision 2026-12-17): while its switch is on, the camera's
//! Auto FTP Transfer uploads each shot over the network, which lands as a tethered shot does, with
//! or without a camera on USB. A panel above the bar gives what to register as the camera's FTP
//! server, the password made the first time the switch goes on and kept while the window lives,
//! so the camera's server setting holds across turning it off and on.

use super::Camera;
use adw::prelude::*;
use colibri_camera::ftp::{self, Receiver};
use colibri_tether::{Landing, News, Waiting, photo, take};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;

/// The switch, the panel and the receiver's thread.
pub(super) struct Ftp {
    pub switch: gtk::ToggleButton,
    pub panel: gtk::Box,
    host: gtk::Label,
    port: gtk::Label,
    password: gtk::Label,
    said: gtk::Label,
    /// Tells the receiver's thread the folder shots land in, which ends it by hanging up.
    folder: RefCell<Option<mpsc::Sender<PathBuf>>>,
    /// What tells that the receiver's thread is done, by hanging up.
    pub done: RefCell<Option<mpsc::Receiver<()>>>,
    /// How the shots that could not land stand, which lie in their folder.
    pub waiting: RefCell<Waiting>,
    secret: RefCell<Option<String>>,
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
            .tooltip_text("Take the Shots the Camera Sends by FTP Transfer")
            .css_classes(["flat"])
            .build();
        let value = |monospace: bool| {
            let label = gtk::Label::builder().selectable(true).build();
            if monospace {
                label.add_css_class("monospace");
            }
            label
        };
        let (host, port, password) = (value(false), value(false), value(true));
        // As the camera's Server Setting names its fields.
        let wrap = adw::WrapBox::builder()
            .child_spacing(18)
            .line_spacing(6)
            .align(0.5)
            .build();
        let user = gtk::Label::new(Some(ftp::USER));
        let (off, on) = (gtk::Label::new(Some("Off")), gtk::Label::new(Some("On")));
        for (name, value) in [
            ("Host Name", &host),
            ("Port", &port),
            ("User", &user),
            ("Password", &password),
            ("Secure Protocol", &off),
            ("Passive Mode", &on),
        ] {
            let pair = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            pair.append(
                &gtk::Label::builder()
                    .label(name)
                    .css_classes(["dimmed"])
                    .build(),
            );
            pair.append(value);
            wrap.append(&pair);
        }
        let said = gtk::Label::builder()
            .wrap(true)
            .max_width_chars(90)
            .justify(gtk::Justification::Center)
            .css_classes(["dimmed", "caption"])
            .build();
        let panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .visible(false)
            .build();
        panel.append(&wrap);
        panel.append(&said);
        Ftp {
            switch,
            panel,
            host,
            port,
            password,
            said,
            folder: RefCell::default(),
            done: RefCell::default(),
            waiting: RefCell::default(),
            secret: RefCell::default(),
            nth: Cell::new(0),
            #[cfg(feature = "bench")]
            any_port: Cell::new(false),
        }
    }

    pub fn on(&self) -> bool {
        self.switch.is_active()
    }

    /// Land the shots in `folder` from now on.
    pub fn move_to(&self, folder: &Path) {
        if let Some(asked) = self.folder.borrow().as_ref() {
            let _ = asked.send(folder.to_path_buf());
        }
    }

    /// The session's password, made the first time it is asked for.
    fn secret(&self) -> std::io::Result<String> {
        if let Some(secret) = self.secret.borrow().as_ref() {
            return Ok(secret.clone());
        }
        let secret = ftp::password()?;
        self.secret.replace(Some(secret.clone()));
        Ok(secret)
    }

    /// Show what the camera needs to reach the receiver on `port` with `secret`.
    fn show(&self, port: u16, secret: &str) {
        let host = ftp::address().map(|ip| ip.to_string());
        self.host
            .set_label(host.as_deref().unwrap_or("this computer's address"));
        self.port.set_label(&port.to_string());
        self.password.set_label(secret);
        self.said.set_label(&format!(
            "Register these under FTP Transfer Func. › Server Setting on the camera. Plain FTP \
             sends the password and the photos across the network unencrypted, and passive mode \
             takes ports {} to {}.",
            port.saturating_add(1),
            port.saturating_add(ftp::PASSIVE)
        ));
    }
}

impl Camera {
    /// Start or stop the FTP receiver, as its switch turns.
    pub(super) fn receive(self: &Rc<Self>, on: bool) {
        self.ftp.panel.set_visible(on);
        if !on {
            self.ftp.folder.take();
            self.ftp.waiting.take();
            self.show_waiting();
            return self.idle();
        }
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
        let started = (self.ftp.secret())
            .and_then(|secret| Ok((Receiver::start(port, &secret, photo, &folder)?, secret)));
        let (receiver, secret) = match started {
            Ok(started) => started,
            Err(e) => {
                window.toast(&format!("Cannot take shots over FTP on port {port}: {e}"));
                return self.ftp.switch.set_active(false);
            }
        };
        self.ftp.show(receiver.port, &secret);
        let (asked, folder_asked) = mpsc::channel();
        let (tell, mut news) = futures_channel::mpsc::unbounded();
        let (finished, done) = mpsc::channel::<()>();
        let template = window.shell.config.borrow().import_template.clone();
        let started = std::thread::Builder::new()
            .name("ftp-land".into())
            .spawn(move || {
                let say = |news| _ = tell.unbounded_send(news);
                take(
                    receiver,
                    Landing::new(folder, template),
                    &folder_asked,
                    &say,
                );
                drop(finished);
            });
        if let Err(e) = started {
            window.toast(&format!("Cannot take shots over FTP: {e}"));
            return self.ftp.switch.set_active(false);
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
                    News::Waiting(now) if now.shots > 0 => camera.heard(News::Note(format!(
                        "{}, so it lands once FTP Transfer is on for its folder again",
                        now.why
                    ))),
                    News::Waiting(_) => {}
                    news => camera.heard(news),
                }
            }
        });
        self.idle();
    }

    /// The port the receiver listens on and its password, once the drill turned it on at any free
    /// port.
    #[cfg(feature = "bench")]
    pub(crate) fn receive_anywhere(&self) -> Option<(u16, String)> {
        self.ftp.any_port.set(true);
        self.ftp.switch.set_active(true);
        let port = self.ftp.port.label().parse().ok()?;
        Some((port, self.ftp.secret.borrow().clone()?))
    }

    /// Whether the panel shows the receiver's address, port and password, for the drill.
    #[cfg(feature = "bench")]
    pub(crate) fn ftp_shown(&self) -> bool {
        self.ftp.panel.is_visible() && !self.ftp.password.label().is_empty()
    }
}

//! Connect over Wi-Fi…: a Sony Alpha's PC Remote reached over the network (user decisions
//! 2026-12-19), logged in to with the user and password its Access Authen. Info shows, which are
//! typed into the dialog and never read from a file or the environment.
//!
//! The camera's key is read before anything is sent and trusted only once the user compared its
//! fingerprint with the one the camera shows, and ssh then logs in trusting that key alone
//! (`colibri_camera::ssh`). The dialog stays until the forward is up or says why it is not, and
//! hands the forward to the Camera tab's session.

use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_camera::Forward;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// What the camera needs set, which the dialog says above its rows.
const NEEDS: &str = "Turn on PC Remote in the camera’s Network menu with Access Authen. on, and take out its USB cable, as the camera answers over Wi-Fi only then. Access Authen. Info shows its user and password.";

/// What a session over Wi-Fi logs in with, which the Camera tab keeps to connect again.
#[derive(Clone)]
pub struct Login {
    pub address: String,
    pub user: String,
    pub password: String,
    /// The camera's key the user trusted, "<type> <base64>".
    pub key: String,
}

impl Login {
    /// Log in and forward the camera's PTP/IP, colibri itself answering ssh's prompt.
    pub fn open(&self) -> colibri_camera::Result<Forward> {
        #[cfg(feature = "bench")]
        if let Some(port) = stand_in() {
            return Ok(Forward::stand_in(port));
        }
        let askpass = std::env::current_exe()
            .map_err(|e| colibri_camera::Error::Link(format!("cannot find colibri itself: {e}")))?;
        let (address, user) = (&self.address, &self.user);
        Forward::open(address, user, &self.key, &self.password, &askpass, &[])
    }
}

/// The dialog's rows and where its connection has got to.
pub struct Dialog {
    window: Weak<Window>,
    dialog: adw::Dialog,
    form: adw::PreferencesGroup,
    address: adw::EntryRow,
    user: adw::EntryRow,
    password: adw::PasswordEntryRow,
    /// The fingerprint to compare.
    key: adw::PreferencesGroup,
    print: gtk::Label,
    connect: adw::ButtonRow,
    spinner: adw::Spinner,
    said: gtk::Label,
    /// The address and key shown to compare, and those trusted, which a later attempt in this
    /// dialog takes without asking again.
    shown: RefCell<Option<(String, String)>>,
    trusted: RefCell<Option<(String, String)>>,
    /// Set while the key is read or ssh logs in.
    busy: Cell<bool>,
}

/// Connect over Wi-Fi…, the dialog over `window`.
pub fn ask(window: &Rc<Window>) -> Rc<Dialog> {
    let address = adw::EntryRow::builder().title("Address").build();
    let user = adw::EntryRow::builder().title("User").build();
    let password = adw::PasswordEntryRow::builder().title("Password").build();
    let form = adw::PreferencesGroup::builder()
        .title("Camera")
        .description(NEEDS)
        .build();
    form.add(&address);
    form.add(&user);
    form.add(&password);
    let print = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::Char)
        .selectable(true)
        .css_classes(["monospace", "title-4"])
        .build();
    let key = adw::PreferencesGroup::builder()
        .title("Compare the Fingerprint")
        .description(
            "Connect only where it matches the fingerprint under Access Authen. Info on the camera",
        )
        .visible(false)
        .build();
    key.add(&print);
    let connect = adw::ButtonRow::builder()
        .title("_Connect")
        .use_underline(true)
        .sensitive(false)
        .build();
    connect.add_css_class("suggested-action");
    let spinner = adw::Spinner::builder().visible(false).build();
    let said = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .build();
    let status = gtk::Box::builder().spacing(6).margin_top(12).build();
    status.append(&spinner);
    status.append(&said);
    let go = adw::PreferencesGroup::new();
    go.add(&connect);
    go.add(&status);
    let page = adw::PreferencesPage::new();
    page.add(&form);
    page.add(&key);
    page.add(&go);
    let toolbar = adw::ToolbarView::builder().content(&page).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder()
        .title("Connect over Wi-Fi")
        .content_width(460)
        .child(&toolbar)
        .build();
    let this = Rc::new(Dialog {
        window: Rc::downgrade(window),
        dialog,
        form,
        address,
        user,
        password,
        key,
        print,
        connect,
        spinner,
        said,
        shown: RefCell::default(),
        trusted: RefCell::default(),
        busy: Cell::new(false),
    });
    for row in [
        this.address.upcast_ref::<adw::EntryRow>(),
        &this.user,
        this.password.upcast_ref(),
    ] {
        let weak = Rc::downgrade(&this);
        row.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.edited();
            }
        });
        let weak = Rc::downgrade(&this);
        row.connect_entry_activated(move |_| {
            if let Some(this) = weak.upgrade().filter(|t| t.connect.is_sensitive()) {
                this.go();
            }
        });
    }
    let weak = Rc::downgrade(&this);
    this.connect.connect_activated(move |_| {
        if let Some(this) = weak.upgrade() {
            this.go();
        }
    });
    // The dialog holds its state until it closes, and an answer that comes later is dropped, a
    // forward opened meanwhile ending with it.
    let kept = RefCell::new(Some(this.clone()));
    this.dialog.connect_closed(move |_| drop(kept.take()));
    this.dialog.present(Some(&window.window));
    this
}

impl Dialog {
    /// Take an edit: another address has its key read again, and Connect is offered once the
    /// rows read.
    fn edited(&self) {
        let address = self.address.text();
        let other = |kept: &RefCell<Option<(String, String)>>| {
            (kept.borrow().as_ref()).is_some_and(|(a, _)| *a != address)
        };
        if other(&self.shown) {
            self.shown.take();
            self.key.set_visible(false);
            self.connect.set_title("_Connect");
        }
        if other(&self.trusted) {
            self.trusted.take();
        }
        self.say("", false);
        self.sync();
    }

    /// Offer Connect where the rows read and nothing is under way.
    fn sync(&self) {
        let reads = |text: glib::GString| {
            let text = text.trim();
            !text.is_empty() && !text.starts_with('-') && !text.contains(char::is_whitespace)
        };
        let ready = reads(self.address.text()) && reads(self.user.text());
        let ready = ready && !self.password.text().is_empty() && !self.busy.get();
        self.connect.set_sensitive(ready);
        self.form.set_sensitive(!self.busy.get());
    }

    /// Say `what`, an error where `failed`, or nothing for an empty text.
    fn say(&self, what: &str, failed: bool) {
        self.said.set_label(what);
        self.said
            .set_css_classes(if failed { &["error"] } else { &["dimmed"] });
    }

    /// Show `what` beside a spinner while a step is under way, or end it.
    fn working(&self, what: Option<&str>) {
        self.busy.set(what.is_some());
        self.spinner.set_visible(what.is_some());
        self.say(what.unwrap_or_default(), false);
        self.sync();
    }

    /// The step `why` failed, which the dialog says.
    fn failed(&self, why: &str) {
        self.working(None);
        self.say(why, true);
    }

    /// Connect with what the rows say: log in where the key shown or trusted is the address's,
    /// and read the key first otherwise.
    fn go(self: &Rc<Self>) {
        let login = Login {
            address: self.address.text().trim().to_string(),
            user: self.user.text().trim().to_string(),
            password: self.password.text().to_string(),
            key: String::new(),
        };
        let trusted = (self.shown.take()).or_else(|| self.trusted.borrow().clone());
        match trusted.filter(|(address, _)| *address == login.address) {
            Some((address, key)) => {
                self.trusted.replace(Some((address, key.clone())));
                self.log_in(Login { key, ..login });
            }
            None => self.scan(login),
        }
    }

    /// Read the key of the camera `login` names, and ask to compare its fingerprint.
    fn scan(self: &Rc<Self>, login: Login) {
        self.working(Some("Reading the camera’s key…"));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let address = login.address.clone();
            let scanned = off_thread("camera key", move || scan(&address)).await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            let key = match scanned {
                Some(Ok(key)) => key,
                Some(Err(e)) => {
                    let at = &login.address;
                    return this.failed(&format!("Cannot reach the camera at {at}: {e}"));
                }
                None => return this.failed("Cannot read the camera’s key: its worker stopped"),
            };
            this.compare(login.address, key);
        });
    }

    /// Show the fingerprint of `key` to compare with the camera's, Connect then trusting it.
    fn compare(&self, address: String, key: String) {
        self.working(None);
        let fingerprint = colibri_camera::ssh::fingerprint(&key).unwrap_or_default();
        self.print.set_label(&fingerprint);
        self.key.set_visible(true);
        self.connect.set_title("_Trust and Connect");
        self.shown.replace(Some((address, key)));
    }

    /// Log in as `login` says and hand the forward to the Camera tab, or say why it failed.
    fn log_in(self: &Rc<Self>, login: Login) {
        self.key.set_visible(false);
        self.connect.set_title("_Connect");
        self.working(Some("Logging in…"));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let opening = login.clone();
            let opened = off_thread("camera login", move || opening.open()).await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            let at = &login.address;
            match opened {
                Some(Ok(forward)) => {
                    this.working(None);
                    this.dialog.close();
                    if let Some(window) = this.window.upgrade() {
                        super::open_wifi(&window, forward, login);
                    }
                }
                Some(Err(e)) => this.failed(&format!("Cannot log in to the camera at {at}: {e}")),
                None => this.failed("Cannot log in: its worker stopped"),
            }
        });
    }
}

/// The key the camera at `address` offers, or the drills' made-up one.
fn scan(address: &str) -> colibri_camera::Result<String> {
    #[cfg(feature = "bench")]
    if stand_in().is_some() {
        return Ok(STAND_IN_KEY.to_string());
    }
    colibri_camera::ssh::scan(address)
}

/// The port of the drill's fake PTP/IP responder, which stands in for every camera's forward
/// while set, 0 while not.
#[cfg(feature = "bench")]
static STAND_IN: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

/// The key every camera offers while a drill stands in for them, made up for it.
#[cfg(feature = "bench")]
pub(crate) const STAND_IN_KEY: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEElpoDN5Ce138+ds5SOxqD/C3LYIkzib7XkTYf/M8CmEOGKb4RJHsYZYZz7O4gEr1mEORWHbCXHEOuO8znqLfI=";

#[cfg(feature = "bench")]
fn stand_in() -> Option<u16> {
    Some(STAND_IN.load(std::sync::atomic::Ordering::Relaxed)).filter(|&port| port != 0)
}

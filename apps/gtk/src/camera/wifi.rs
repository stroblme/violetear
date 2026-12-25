//! Connect over Wi-Fi…: a Sony Alpha's PC Remote reached over the network (user decisions
//! 2026-12-19), logged in to with the user and password its Access Authen. Info shows, which are
//! typed into the dialog and never read from a file or the environment. The camera is named by
//! its address or by the MAC address Access Authen. Info shows, which is found at an IP address
//! anew each time the camera is reached (`colibri_camera::mac`, user decision 2026-12-23).
//!
//! The camera's key is read before anything is sent and trusted only once the user compared its
//! fingerprint with the one the camera shows, and ssh then logs in trusting that key alone
//! (`colibri_camera::ssh`), the fingerprint and a key that changed shown on a page of their own.
//! The dialog stays until the forward is up or says why it is not, and hands the forward to the
//! Camera tab's session.
//!
//! A camera logged in to is kept app-wide (user decision 2026-12-19), its address, user and
//! fingerprint in the config's `[[camera]]` tables and its key in a known_hosts file of colibri's
//! own, against which a later key is checked, and with Remember on its password in the keyring as
//! Nextcloud's app passwords are.

use crate::keyring;
use crate::shell::Shell;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_camera::Forward;
use colibri_camera::ssh::{self, Trust};
use colibri_core::config::{Config, WifiCamera};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// What the camera needs set, which the dialog says above its rows.
const NEEDS: &str = "Turn on PC Remote in the camera’s Network menu with Access Authen. on, and take out its USB cable, as the camera answers over Wi-Fi only then. Access Authen. Info shows its user and password.";

/// What the key's page says of a fingerprint to compare.
const COMPARE: &str =
    "Connect only where it matches the fingerprint under Access Authen. Info on the camera";

/// What a session over Wi-Fi logs in with, which the Camera tab keeps to connect again.
#[derive(Clone)]
pub struct Login {
    /// The camera's address, or its MAC address in the one form [`colibri_camera::mac::parse`]
    /// gives, which names it in the config, colibri's known_hosts and the keyring.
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
        let (address, user) = (colibri_camera::mac::reach(&self.address)?, &self.user);
        Forward::open(&address, user, &self.key, &self.password, &askpass, &[])
    }
}

/// The dialog's rows and where its connection has got to.
pub struct Dialog {
    window: Weak<Window>,
    dialog: adw::Dialog,
    nav: adw::NavigationView,
    /// The cameras logged in to before, hidden while there is none.
    remembered: adw::PreferencesGroup,
    form: adw::PreferencesGroup,
    address: adw::EntryRow,
    user: adw::EntryRow,
    password: adw::PasswordEntryRow,
    remember: adw::SwitchRow,
    /// The page of the fingerprint to compare, or of the one that stopped the connection.
    key: adw::NavigationPage,
    key_status: adw::StatusPage,
    print: gtk::Label,
    trust: gtk::Button,
    connect: adw::ButtonRow,
    /// What the dialog says under the scrolled rows, hidden while that is nothing.
    status: gtk::Box,
    spinner: adw::Spinner,
    said: gtk::Label,
    /// The address and key shown to compare, and those trusted, which a later attempt in this
    /// dialog takes without asking again.
    shown: RefCell<Option<(String, String)>>,
    trusted: RefCell<Option<(String, String)>>,
    /// The address whose key changed, which is not connected to until another is typed.
    refused: RefCell<Option<String>>,
    /// Set while the key is read or ssh logs in.
    busy: Cell<bool>,
}

/// Connect over Wi-Fi…, the dialog over `window`.
pub fn ask(window: &Rc<Window>) -> Rc<Dialog> {
    let address = adw::EntryRow::builder().title("IP or MAC Address").build();
    let user = adw::EntryRow::builder().title("User").build();
    let password = adw::PasswordEntryRow::builder().title("Password").build();
    let remember = adw::SwitchRow::builder()
        .title("Remember")
        .subtitle("Keep the password in the keyring for every window")
        .active(true)
        .build();
    let form = adw::PreferencesGroup::builder()
        .title("Camera")
        .description(NEEDS)
        .build();
    form.add(&address);
    form.add(&user);
    form.add(&password);
    form.add(&remember);
    let print = gtk::Label::builder()
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::Char)
        .selectable(true)
        .justify(gtk::Justification::Center)
        .css_classes(["monospace", "title-4"])
        .build();
    let trust = gtk::Button::builder()
        .label("_Trust and Connect")
        .use_underline(true)
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();
    let key_box = gtk::Box::new(gtk::Orientation::Vertical, 24);
    key_box.append(&print);
    key_box.append(&trust);
    let key_status = adw::StatusPage::builder().child(&key_box).build();
    let key = self::page("The Camera’s Key", "key", &key_status);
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
    let status = gtk::Box::builder()
        .spacing(6)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .visible(false)
        .build();
    status.append(&spinner);
    status.append(&said);
    let go = adw::PreferencesGroup::new();
    go.add(&connect);
    let page = adw::PreferencesPage::new();
    let cameras = window.shell.config.borrow().cameras.clone();
    let remembered = adw::PreferencesGroup::builder()
        .title("Remembered Cameras")
        .visible(!cameras.is_empty())
        .build();
    page.add(&remembered);
    page.add(&form);
    page.add(&go);
    let nav = adw::NavigationView::new();
    // Under the scrolled page, so that it stays in view, and clamped as the page clamps its rows.
    let body = adw::ToolbarView::builder().content(&page).build();
    body.add_bottom_bar(&adw::Clamp::builder().child(&status).build());
    nav.add(&self::page("Connect over Wi-Fi", "form", &body));
    let dialog = adw::Dialog::builder()
        .title("Connect over Wi-Fi")
        .content_width(480)
        .content_height(660)
        .child(&nav)
        .build();
    let this = Rc::new(Dialog {
        window: Rc::downgrade(window),
        dialog,
        nav,
        remembered,
        form,
        address,
        user,
        password,
        remember,
        key,
        key_status,
        print,
        trust,
        connect,
        status,
        spinner,
        said,
        shown: RefCell::default(),
        trusted: RefCell::default(),
        refused: RefCell::default(),
        busy: Cell::new(false),
    });
    for camera in cameras {
        let row = adw::ActionRow::builder()
            .title(&camera.address)
            .subtitle(&camera.user)
            .use_markup(false)
            .activatable(true)
            .build();
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Remove")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let (weak, gone, named) = (Rc::downgrade(&this), row.downgrade(), camera.clone());
        remove.connect_clicked(move |_| {
            if let (Some(this), Some(row)) = (weak.upgrade(), gone.upgrade()) {
                this.forget(&row, &named);
            }
        });
        row.add_suffix(&remove);
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let weak = Rc::downgrade(&this);
        row.connect_activated(move |_| {
            if let Some(this) = weak.upgrade().filter(|t| !t.busy.get()) {
                this.reuse(camera.clone());
            }
        });
        this.remembered.add(&row);
    }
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
    let weak = Rc::downgrade(&this);
    this.trust.connect_clicked(move |_| {
        if let Some(this) = weak.upgrade().filter(|t| !t.busy.get()) {
            this.go();
        }
    });
    // Back from the key's page trusts nothing.
    let weak = Rc::downgrade(&this);
    this.nav.connect_popped(move |_, _| {
        if let Some(this) = weak.upgrade() {
            this.shown.take();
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
        let address = self.address();
        let other = |kept: &RefCell<Option<(String, String)>>| {
            (kept.borrow().as_ref()).is_some_and(|(a, _)| *a != address)
        };
        if other(&self.trusted) {
            self.trusted.take();
        }
        if (self.refused.borrow().as_ref()).is_some_and(|a| *a != address) {
            self.refused.take();
        }
        self.say("", false);
        self.sync();
    }

    /// The address the row names, a MAC address in the one form it is kept in.
    fn address(&self) -> String {
        let text = self.address.text();
        let text = text.trim();
        colibri_camera::mac::parse(text).unwrap_or_else(|| text.to_string())
    }

    /// Offer Connect where the rows read and nothing is under way.
    fn sync(&self) {
        let reads = |text: glib::GString| {
            let text = text.trim();
            !text.is_empty() && !text.starts_with('-') && !text.contains(char::is_whitespace)
        };
        let ready = reads(self.address.text()) && reads(self.user.text());
        let ready = ready && !self.password.text().is_empty() && !self.busy.get();
        let ready = ready && self.refused.borrow().is_none();
        self.connect.set_sensitive(ready);
        self.form.set_sensitive(!self.busy.get());
        self.remembered.set_sensitive(!self.busy.get());
    }

    /// Say `what`, an error where `failed`, or nothing for an empty text.
    fn say(&self, what: &str, failed: bool) {
        self.status.set_visible(!what.is_empty());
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

    /// Connect to the remembered `camera` with the password the keyring keeps, put in its row
    /// masked as a typed one is, or ask for it where the keyring keeps none.
    fn reuse(self: &Rc<Self>, camera: WifiCamera) {
        self.address.set_text(&camera.address);
        self.user.set_text(&camera.user);
        self.password.set_text("");
        self.working(Some("Reading the password from the keyring…"));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = keyring::lookup(&camera.address, &camera.user).await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            match found {
                Ok(Some(password)) => {
                    this.working(None);
                    this.password.set_text(&password);
                    this.go();
                }
                Ok(None) => {
                    this.failed("Type the password, as the keyring keeps none for this camera");
                    this.password.grab_focus();
                }
                Err(e) => this.failed(&format!("Cannot read the password from the keyring: {e}")),
            }
        });
    }

    /// Forget `camera`, taking its `row` off (user decision 2026-12-23), and what this dialog holds
    /// of its key, so that Connect shows the fingerprint to compare again, even where it changed.
    fn forget(self: &Rc<Self>, row: &adw::ActionRow, camera: &WifiCamera) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let forgetting = forget(&window.shell, camera);
        self.remembered.remove(row);
        self.remembered
            .set_visible(self.remembered.row(0).is_some());
        for kept in [&self.shown, &self.trusted] {
            kept.borrow_mut().take_if(|(a, _)| *a == camera.address);
        }
        (self.refused.borrow_mut()).take_if(|a| *a == camera.address);
        self.say("", false);
        self.sync();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // Only said, as Connect may be under way again by now.
            if let (Err(e), Some(this)) = (forgetting.await, weak.upgrade()) {
                this.say(&format!("Cannot forget the camera: {e}"), true);
            }
        });
    }

    /// Connect with what the rows say: log in where the key shown or trusted is the address's,
    /// and read the key first otherwise.
    fn go(self: &Rc<Self>) {
        let login = Login {
            address: self.address(),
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
            match ssh::trust(&known(&known_hosts()), &login.address, &key) {
                Trust::Known => this.log_in(Login { key, ..login }),
                Trust::New => this.compare(login.address, key),
                Trust::Changed(before) => this.refuse(login.address, &key, &before),
            }
        });
    }

    /// Show the fingerprint of `key` to compare with the camera's on the key's page, whose Trust
    /// and Connect then trusts it.
    fn compare(&self, address: String, key: String) {
        self.working(None);
        self.print
            .set_label(&ssh::fingerprint(&key).unwrap_or_default());
        self.key_status
            .set_icon_name(Some("security-medium-symbolic"));
        self.key_status.set_title("Compare the Fingerprint");
        self.key_status.set_description(Some(COMPARE));
        self.trust.set_visible(true);
        self.show_key();
        self.shown.replace(Some((address, key)));
    }

    /// Stop at `key`, which is not the key trusted before for `address`, of the fingerprint
    /// `before`, and say how to trust it.
    fn refuse(&self, address: String, key: &str, before: &str) {
        self.failed("Not connected, as the camera’s key changed");
        self.print
            .set_label(&ssh::fingerprint(key).unwrap_or_default());
        self.key_status
            .set_icon_name(Some("dialog-warning-symbolic"));
        self.key_status.set_title("The Camera’s Key Changed");
        self.key_status.set_description(Some(&glib::markup_escape_text(&format!(
            "The camera at {address} shows another key than the one trusted before, {before}, so \
             colibri does not connect. Someone on the network may pose as the camera, or the \
             camera was reset. Where the fingerprint below matches the one under Access Authen. \
             Info, remove the camera under Remembered Cameras or in Preferences and connect again."
        ))));
        self.trust.set_visible(false);
        self.show_key();
        self.refused.replace(Some(address));
        self.sync();
    }

    /// Bring the key's page up over the form, as the one page over it.
    fn show_key(&self) {
        self.nav.pop_to_tag("form");
        self.nav.push(&self.key);
    }

    /// Log in as `login` says and hand the forward to the Camera tab, or say why it failed.
    fn log_in(self: &Rc<Self>, login: Login) {
        self.nav.pop_to_tag("form");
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
                    let Some(window) = this.window.upgrade() else {
                        return;
                    };
                    remember(&window, &login, this.remember.is_active());
                    super::open_wifi(&window, forward, login);
                }
                Some(Err(e)) => this.failed(&format!("Cannot log in to the camera at {at}: {e}")),
                None => this.failed("Cannot log in: its worker stopped"),
            }
        });
    }
}

/// A page of the dialog titled `title` and tagged `tag`, with a header bar over `content`.
fn page(title: &str, tag: &str, content: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::builder().content(content).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    adw::NavigationPage::builder()
        .title(title)
        .tag(tag)
        .child(&toolbar)
        .build()
}

/// Remember the camera `login` logged in to: its address, user and fingerprint in the config, its
/// key in colibri's known_hosts and, with `password` set as Remember is, its password in the
/// keyring, a keyring that refuses it saying so once while the session goes on.
fn remember(window: &Rc<Window>, login: &Login, password: bool) {
    let camera = WifiCamera {
        address: login.address.clone(),
        user: login.user.clone(),
        fingerprint: ssh::fingerprint(&login.key).unwrap_or_default(),
    };
    let mut before = None;
    window.shell.update(|c| before = remembered(c, camera));
    let kept = rewrite(&known_hosts(), |known| {
        ssh::keep(known, &login.address, &login.key)
    });
    if let Err(e) = kept {
        window.toast(&format!("Cannot keep the camera’s key: {e}"));
    }
    if !password {
        return;
    }
    let (weak, login) = (Rc::downgrade(window), login.clone());
    glib::spawn_future_local(async move {
        // The password of the user the camera had before, as a reset camera shows another.
        if let Some(before) = before.filter(|b| b.user != login.user) {
            let _ = keyring::forget(&before.address, &before.user).await;
        }
        let kept = keyring::store(&login.address, &login.user, &login.password).await;
        if let (Err(e), Some(window)) = (kept, weak.upgrade()) {
            window.toast(&format!(
                "Cannot keep the camera’s password in the keyring, so the next connection asks for it: {e}"
            ));
        }
    });
}

/// Keep `camera` among the config's cameras in place of the one at its address, answering that
/// one.
fn remembered(config: &mut Config, camera: WifiCamera) -> Option<WifiCamera> {
    match config
        .cameras
        .iter_mut()
        .find(|c| c.address == camera.address)
    {
        Some(kept) => Some(std::mem::replace(kept, camera)),
        None => {
            config.cameras.push(camera);
            None
        }
    }
}

/// Forget `camera`: its table in the config and its key at once, and its password in the keyring
/// as the answer is awaited, which says why where it failed.
pub fn forget(
    shell: &Rc<Shell>,
    camera: &WifiCamera,
) -> impl std::future::Future<Output = Result<(), String>> + use<> {
    shell.update(|c| c.cameras.retain(|k| k.address != camera.address));
    let unkept = rewrite(&known_hosts(), |known| ssh::forget(known, &camera.address));
    let (address, user) = (camera.address.clone(), camera.user.clone());
    async move {
        unkept.map_err(|e| format!("its key stays in colibri’s known_hosts: {e}"))?;
        (keyring::forget(&address, &user).await)
            .map_err(|e| format!("its password stays in the keyring: {e}"))
    }
}

/// colibri's own known_hosts, the keys of the cameras logged in to, in its state directory and never
/// ssh's own.
fn known_hosts() -> PathBuf {
    colibri_core::paths::state_dir().join("camera_known_hosts")
}

/// What the known_hosts at `path` holds, nothing where it is not there yet.
fn known(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Write the known_hosts at `path` as `change` makes it of what it holds.
fn rewrite(path: &Path, change: impl FnOnce(&str) -> String) -> Result<(), String> {
    let text = change(&known(path));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    (colibri_core::fs::write(path, text.as_bytes(), None)).map_err(|e| e.to_string())?;
    Ok(())
}

/// The key the camera at `address` offers, or the drills' made-up one.
fn scan(address: &str) -> colibri_camera::Result<String> {
    #[cfg(feature = "bench")]
    if stand_in().is_some() {
        return Ok(STAND_IN_KEY.to_string());
    }
    colibri_camera::ssh::scan(&colibri_camera::mac::reach(address)?)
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

#[cfg(feature = "bench")]
impl Dialog {
    /// Have the PTP/IP responder at `port` stand in for every camera, its key the made-up one.
    pub(crate) fn stand_in(port: u16) {
        STAND_IN.store(port, std::sync::atomic::Ordering::Relaxed);
    }

    /// Fill the rows as typing does, and set Remember.
    pub(crate) fn fill(&self, address: &str, user: &str, password: &str, remember: bool) {
        self.address.set_text(address);
        self.user.set_text(user);
        self.password.set_text(password);
        self.remember.set_active(remember);
    }

    /// Press what the page shown offers, Trust and Connect on the key's page and Connect on the
    /// form, answering whether it was offered.
    pub(crate) fn press(&self) -> bool {
        if self.on_key() {
            let offered = self.trust.is_visible();
            if offered {
                self.trust.emit_clicked();
            }
            return offered;
        }
        let offered = self.connect.is_sensitive();
        if offered {
            self.connect.emit_by_name::<()>("activated", &[]);
        }
        offered
    }

    /// Go back from the key's page to the form, as its back button does.
    pub(crate) fn back(&self) {
        self.nav.pop();
    }

    /// The group of the cameras remembered.
    pub(crate) fn remembered(&self) -> &adw::PreferencesGroup {
        &self.remembered
    }

    /// The fingerprint the key's page shows while it waits for Trust and Connect or stopped at a
    /// key that changed, whether it changed, and what the form says.
    pub(crate) fn state(&self) -> (Option<String>, bool, String) {
        let changed = self.refused.borrow().is_some();
        let waits = self.on_key() && (changed || self.shown.borrow().is_some());
        let shown = waits.then(|| self.print.label().to_string());
        (shown, changed, self.said.label().to_string())
    }

    /// Whether what the form says stands in full inside the dialog, which cuts off what scrolls.
    pub(crate) fn said_in_view(&self) -> bool {
        let said = self.said.compute_bounds(&self.nav);
        let shown = self.nav.compute_bounds(&self.nav);
        self.said.is_mapped()
            && shown
                .zip(said)
                .is_some_and(|(all, s)| all.contains_rect(&s))
    }

    fn on_key(&self) -> bool {
        self.nav.visible_page().is_some_and(|p| p == self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key made up for the tests, as the drill's is.
    const KEY: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEElpoDN5Ce138+ds5SOxqD/C3LYIkzib7XkTYf/M8CmEOGKb4RJHsYZYZz7O4gEr1mEORWHbCXHEOuO8znqLfI=";

    /// A camera is remembered by its address, a reset one showing another user in place of the
    /// first, as a Nextcloud account is kept once.
    #[test]
    fn a_camera_is_remembered_once_by_its_address() {
        let camera = |user: &str| WifiCamera {
            address: "192.168.1.20".to_string(),
            user: user.to_string(),
            fingerprint: "SHA256:Ny5qNrDmZtx3ppDoC3wxqN9oHpaOd2/R1zk9bbFIXJA".to_string(),
        };
        let mut config = Config::default();
        assert_eq!(remembered(&mut config, camera("a")), None);
        assert_eq!(remembered(&mut config, camera("b")), Some(camera("a")));
        assert_eq!(config.cameras, [camera("b")]);
    }

    /// The key confirmed at first use is kept in a known_hosts file made for it, the same key is
    /// known after, another one stops as changed, and a camera removed is new again.
    #[test]
    fn a_kept_key_is_known_then_a_changed_one_stops() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/colibri/camera_known_hosts");
        let (host, key) = ("192.168.1.20", KEY);
        let other =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA/fjEgkp6yM1eaLSa5vsFBwyIT5DJLgiM9fAqrJziY4";
        assert_eq!(ssh::trust(&known(&path), host, key), Trust::New);
        rewrite(&path, |known| ssh::keep(known, host, key)).unwrap();
        assert_eq!(ssh::trust(&known(&path), host, key), Trust::Known);
        let before = ssh::fingerprint(key).unwrap();
        assert_eq!(
            ssh::trust(&known(&path), host, other),
            Trust::Changed(before)
        );
        rewrite(&path, |known| ssh::forget(known, host)).unwrap();
        assert_eq!(ssh::trust(&known(&path), host, key), Trust::New);
    }
}

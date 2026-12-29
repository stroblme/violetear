//! Connect over Wi-Fi…: a Sony Alpha's PC Remote reached over the network (user decisions
//! 2026-12-19), logged in to with the user and password its Access Authen. Info shows, which are
//! typed into the dialog and never read from a file or the environment. The camera is named by
//! its address or by the MAC address Access Authen. Info shows, which is found at an IP address
//! anew each time the camera is reached (`violetear_camera::mac`, user decision 2026-12-23).
//!
//! The camera's key is read before anything is sent and trusted only once the user compared its
//! fingerprint with the one the camera shows, and ssh then logs in trusting that key alone
//! (`violetear_camera::ssh`), the fingerprint and a key that changed shown on a page of their own.
//! The dialog stays until the forward is up or says why it is not, and hands the forward to the
//! Camera tab's session.
//!
//! A camera logged in to is kept app-wide (user decision 2026-12-19), its address, user and
//! fingerprint in the config's `[[camera]]` tables and its key in a known_hosts file of violetear's
//! own, against which a later key is checked, and with Remember on its password in the keyring as
//! Nextcloud's app passwords are. Its key tells it whatever address it is named by, so it is kept
//! once.

use crate::keyring;
use crate::shell::Shell;
use crate::start::named_row;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use violetear_camera::Forward;
use violetear_camera::ssh::{self, Trust};
use violetear_core::config::{Config, WifiCamera};

/// What the camera needs set, which the dialog says above its rows.
const NEEDS: &str = "Turn on PC Remote and Access Authen. in the camera’s Network menu and unplug its USB cable. Access Authen. Info shows user and password.";

/// What the key's page says of a fingerprint to compare.
const COMPARE: &str =
    "Connect only where it matches the fingerprint under Access Authen. Info on the camera";

/// What a session over Wi-Fi logs in with, which the Camera tab keeps to connect again.
#[derive(Clone)]
pub struct Login {
    /// The camera's address, or its MAC address in the one form [`violetear_camera::mac::parse`]
    /// gives, which names it in the config, violetear's known_hosts and the keyring.
    pub address: String,
    pub user: String,
    pub password: String,
    /// The camera's key the user trusted, "<type> <base64>".
    pub key: String,
    /// Whether the keyring keeps the password.
    pub remember: bool,
}

impl Login {
    /// Log in and forward the camera's PTP/IP, violetear itself answering ssh's prompt.
    pub fn open(&self) -> violetear_camera::Result<Forward> {
        #[cfg(feature = "bench")]
        if let Some(port) = stand_in() {
            return match self.key == offered() {
                true => Ok(Forward::stand_in(port)),
                false => Err(violetear_camera::Error::Key),
            };
        }
        let askpass = std::env::current_exe().map_err(|e| {
            violetear_camera::Error::Link(format!("cannot find violetear itself: {e}"))
        })?;
        let (address, user) = (violetear_camera::mac::reach(&self.address)?, &self.user);
        Forward::open(&address, user, &self.key, &self.password, &askpass, &[])
    }
}

/// The dialog's rows and where its connection has got to.
pub struct Dialog {
    window: Weak<Window>,
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    nav: adw::NavigationView,
    /// The cameras logged in to before, hidden while there is none, and each with its row.
    remembered: adw::PreferencesGroup,
    cameras: RefCell<Vec<(WifiCamera, adw::ActionRow)>>,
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
        .subtitle("Keep the password in the keyring")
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
    // Compared letter by letter, so a line ends in no hyphen of Pango's.
    let plain = gtk::pango::AttrList::new();
    plain.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
    let print = gtk::Label::builder()
        .attributes(&plain)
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
    let remembered = adw::PreferencesGroup::builder()
        .title("Remembered Cameras")
        .build();
    page.add(&remembered);
    page.add(&form);
    page.add(&go);
    let nav = adw::NavigationView::new();
    // Under the scrolled page, so that it stays in view, and clamped as the page clamps its rows.
    let body = adw::ToolbarView::builder().content(&page).build();
    body.add_bottom_bar(&adw::Clamp::builder().child(&status).build());
    nav.add(&self::page("Connect over Wi-Fi", "form", &body));
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&nav));
    let dialog = adw::Dialog::builder()
        .title("Connect over Wi-Fi")
        .content_width(480)
        .content_height(660)
        .child(&toasts)
        .build();
    let this = Rc::new(Dialog {
        window: Rc::downgrade(window),
        dialog,
        toasts,
        nav,
        remembered,
        cameras: RefCell::default(),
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
    this.list(&window.shell.config.borrow().cameras);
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
    window.wifi.replace(Rc::downgrade(&this));
    this
}

/// Connect over Wi-Fi… as `login` says, the key its camera offers now being another than its own,
/// which stops at the key's page as any key not trusted does.
pub(super) fn ask_again(window: &Rc<Window>, login: &Login) {
    let dialog = ask(window);
    dialog.fill(&login.address, &login.user, &login.password, login.remember);
    dialog.go();
}

impl Dialog {
    /// List `cameras` as those remembered, here or in another window, and let go of what this dialog
    /// holds of the key of one forgotten, so that Connect shows the fingerprint to compare again,
    /// even where it changed.
    pub(crate) fn list(self: &Rc<Self>, cameras: &[WifiCamera]) {
        let rows = cameras.iter().map(|camera| self.row(camera)).collect();
        for (before, row) in self.cameras.replace(rows) {
            self.remembered.remove(&row);
            if cameras.iter().any(|c| c.address == before.address) {
                continue;
            }
            for kept in [&self.shown, &self.trusted] {
                kept.borrow_mut().take_if(|(a, _)| *a == before.address);
            }
            (self.refused.borrow_mut()).take_if(|a| *a == before.address);
        }
        for (_, row) in self.cameras.borrow().iter() {
            self.remembered.add(row);
        }
        self.remembered.set_visible(!cameras.is_empty());
        self.sync();
    }

    /// The row of `camera`, which connects to it, with a button that forgets it.
    fn row(self: &Rc<Self>, camera: &WifiCamera) -> (WifiCamera, adw::ActionRow) {
        let row = named_row(&camera.address, &camera.user);
        row.set_activatable(true);
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Remove")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let (weak, named) = (Rc::downgrade(self), camera.clone());
        remove.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.forget(&named);
            }
        });
        row.add_suffix(&remove);
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let (weak, named) = (Rc::downgrade(self), camera.clone());
        row.connect_activated(move |_| {
            if let Some(this) = weak.upgrade().filter(|t| !t.busy.get()) {
                this.reuse(named.clone());
            }
        });
        (camera.clone(), row)
    }

    /// Fill the rows as typing does, and set Remember.
    pub(crate) fn fill(&self, address: &str, user: &str, password: &str, remember: bool) {
        self.address.set_text(address);
        self.user.set_text(user);
        self.password.set_text(password);
        self.remember.set_active(remember);
    }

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
        violetear_camera::mac::parse(text).unwrap_or_else(|| text.to_string())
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
        // Without the keyboard, as an entry row that loses it by turning insensitive goes on blinking
        // its cursor, which GTK warns of.
        if self.busy.get()
            && self.form.focus_child().is_some()
            && let Some(root) = self.form.root()
        {
            root.set_focus(None::<&gtk::Widget>);
        }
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
            keyring::unlock().await;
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
                    this.failed("The keyring has no password for this camera");
                    this.password.grab_focus();
                }
                Err(e) => this.failed(&format!("Cannot read the password from the keyring: {e}")),
            }
        });
    }

    /// Forget `camera`, whose row goes with its table ([`Self::list`], user decision 2026-12-23).
    fn forget(self: &Rc<Self>, camera: &WifiCamera) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.say("", false);
        let forgetting = forget(&window.shell, camera);
        let stays = window.shell.config.borrow().cameras.contains(camera);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let (Err(e), Some(this)) = (forgetting.await, weak.upgrade()) {
                match stays {
                    true => this.toasts.add_toast(toast(&e)),
                    // Only said, as Connect may be under way again by now.
                    false => this.say(&e, true),
                }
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
            remember: self.remember.is_active(),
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
            let known = match known(&known_hosts()) {
                Ok(known) => known,
                Err(e) => return this.failed(&format!("Cannot read violetear’s known_hosts: {e}")),
            };
            match ssh::trust(&known, &login.address, &key) {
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
            "This is not the key trusted before, {before}. The camera was reset, or someone on the \
             network poses as it. If the fingerprint below matches the one under Access Authen. \
             Info, remove the camera under Remembered Cameras and connect again."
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
                    remember(&window, &login);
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
/// key in violetear's known_hosts and, as `login` says, its password in the keyring, a keyring that
/// refuses it saying so once while the session goes on. What was kept of it under another address
/// goes.
fn remember(window: &Rc<Window>, login: &Login) {
    let camera = WifiCamera {
        address: login.address.clone(),
        user: login.user.clone(),
        fingerprint: ssh::fingerprint(&login.key).unwrap_or_default(),
    };
    let mut before = Vec::new();
    window.shell.update(|c| before = remembered(c, camera));
    let kept = rewrite(&known_hosts(), |known| {
        ssh::keep(&listed(&window.shell, known), &login.address, &login.key)
    });
    if let Err(e) = kept {
        window.toast(&format!("Cannot keep the camera’s key: {e}"));
    }
    let (weak, login) = (Rc::downgrade(window), login.clone());
    glib::spawn_future_local(async move {
        // The passwords no table names any more, as of the user a camera had before it was reset.
        for camera in before {
            if (&camera.address, &camera.user) != (&login.address, &login.user) {
                let _ = keyring::forget(&camera.address, &camera.user).await;
            }
        }
        if !login.remember {
            return;
        }
        let kept = keyring::store(&login.address, &login.user, &login.password).await;
        if let (Err(e), Some(window)) = (kept, weak.upgrade()) {
            window.toast(&format!(
                "Cannot keep the camera’s password in the keyring: {e}"
            ));
        }
    });
}

/// Keep `camera` among the config's cameras in place of those at its address or of its key, which
/// are the same camera, answering them.
fn remembered(config: &mut Config, camera: WifiCamera) -> Vec<WifiCamera> {
    let same = |c: &WifiCamera| {
        c.address == camera.address
            || (!c.fingerprint.is_empty() && c.fingerprint == camera.fingerprint)
    };
    let cameras = &mut config.cameras;
    let at = cameras.iter().position(same).unwrap_or(cameras.len());
    let before = cameras.extract_if(.., |c| same(c)).collect();
    cameras.insert(at, camera);
    before
}

/// `known`, the text of violetear's known_hosts, without the keys of cameras no longer in the
/// config, as one whose table was removed by hand.
fn listed(shell: &Shell, known: &str) -> String {
    let config = shell.config.borrow();
    let cameras: Vec<&str> = config.cameras.iter().map(|c| c.address.as_str()).collect();
    ssh::only(known, &cameras)
}

/// Forget `camera`: its key and its table in the config at once, and its password in the keyring
/// as the answer is awaited, which says why where it failed. A key that stays keeps the table, so
/// that the camera can be forgotten again.
pub fn forget(
    shell: &Rc<Shell>,
    camera: &WifiCamera,
) -> impl std::future::Future<Output = Result<(), String>> + use<> {
    let unkept = rewrite(&known_hosts(), |known| {
        ssh::forget(&listed(shell, known), &camera.address)
    });
    if unkept.is_ok() {
        shell.update(|c| c.cameras.retain(|k| k.address != camera.address));
    }
    let (address, user) = (camera.address.clone(), camera.user.clone());
    async move {
        unkept.map_err(|e| format!("Cannot forget the camera’s key: {e}"))?;
        (keyring::forget(&address, &user).await).map_err(|e| {
            format!("Cannot forget the camera: its password stays in the keyring: {e}")
        })
    }
}

/// A dialog's toast that says `why` on two lines, as many as fit it, since a plain one cuts it off
/// before its reason.
pub fn toast(why: &str) -> adw::Toast {
    let label = gtk::Label::builder()
        .label(why)
        .wrap(true)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    adw::Toast::builder().custom_title(&label).build()
}

/// violetear's own known_hosts, the keys of the cameras logged in to, in its state directory and
/// never ssh's own.
fn known_hosts() -> PathBuf {
    violetear_core::paths::state_dir().join("camera_known_hosts")
}

/// What the known_hosts at `path` holds, nothing where it is not there yet.
fn known(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        read => read,
    }
}

/// Write the known_hosts at `path` as `change` makes it of what it holds.
fn rewrite(path: &Path, change: impl FnOnce(&str) -> String) -> Result<(), String> {
    let text = change(&known(path).map_err(|e| e.to_string())?);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    (violetear_core::fs::write(path, text.as_bytes(), None)).map_err(|e| e.to_string())?;
    Ok(())
}

/// The key the camera at `address` offers, or the drills' made-up one.
fn scan(address: &str) -> violetear_camera::Result<String> {
    #[cfg(feature = "bench")]
    if stand_in().is_some() {
        return Ok(offered().to_string());
    }
    violetear_camera::ssh::scan(&violetear_camera::mac::reach(address)?)
}

/// The port of the drill's fake PTP/IP responder, which stands in for every camera's forward
/// while set, 0 while not.
#[cfg(feature = "bench")]
static STAND_IN: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

/// The key every camera offers while a drill stands in for them, made up for it, until
/// [`Dialog::offer`] has them offer another.
#[cfg(feature = "bench")]
pub(crate) const STAND_IN_KEY: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEElpoDN5Ce138+ds5SOxqD/C3LYIkzib7XkTYf/M8CmEOGKb4RJHsYZYZz7O4gEr1mEORWHbCXHEOuO8znqLfI=";

#[cfg(feature = "bench")]
static OFFERED: std::sync::Mutex<&str> = std::sync::Mutex::new(STAND_IN_KEY);

#[cfg(feature = "bench")]
fn offered() -> &'static str {
    *OFFERED.lock().unwrap_or_else(|e| e.into_inner())
}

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

    /// Have every camera offer `key` from now on, as one that was reset does.
    pub(crate) fn offer(key: &'static str) {
        *OFFERED.lock().unwrap_or_else(|e| e.into_inner()) = key;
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

    /// A reset camera shows another user and key at its address, and one named by its MAC address
    /// after its IP address the same key.
    #[test]
    fn a_camera_is_remembered_once_by_its_address_and_its_key() {
        let camera = |address: &str, user: &str, key: &str| WifiCamera {
            address: address.to_string(),
            user: user.to_string(),
            fingerprint: key.to_string(),
        };
        let mut config = Config::default();
        let mut keep = |camera| {
            let before = remembered(&mut config, camera);
            (before, config.cameras.clone())
        };
        let (ip, mac) = ("192.168.1.20", "ac:89:95:12:34:56");
        // One whose key was never read is only its address.
        let (first, other) = (camera(ip, "a", "one"), camera("10.0.0.5", "a", ""));
        assert_eq!(keep(first.clone()), (vec![], vec![first.clone()]));
        assert_eq!(keep(other.clone()).0, []);
        let reset = camera(ip, "b", "two");
        let both = vec![reset.clone(), other.clone()];
        assert_eq!(keep(reset.clone()), (vec![first], both));
        let renamed = camera(mac, "b", "two");
        let both = vec![renamed.clone(), other];
        assert_eq!(keep(renamed.clone()), (vec![reset], both.clone()));
        assert_eq!(keep(renamed.clone()), (vec![renamed], both));
    }

    /// The key confirmed at first use is kept in a known_hosts file made for it, the same key is
    /// known after, another one stops as changed, and a camera removed is new again.
    #[test]
    fn a_kept_key_is_known_then_a_changed_one_stops() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/violetear/camera_known_hosts");
        let (host, key) = ("192.168.1.20", KEY);
        let other =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA/fjEgkp6yM1eaLSa5vsFBwyIT5DJLgiM9fAqrJziY4";
        let trust = |key| ssh::trust(&known(&path).unwrap(), host, key);
        assert_eq!(trust(key), Trust::New);
        rewrite(&path, |known| ssh::keep(known, host, key)).unwrap();
        assert_eq!(trust(key), Trust::Known);
        let before = ssh::fingerprint(key).unwrap();
        assert_eq!(trust(other), Trust::Changed(before));
        rewrite(&path, |known| ssh::forget(known, host)).unwrap();
        assert_eq!(trust(key), Trust::New);
        // One that does not read is never taken for one that trusts nothing, nor written over.
        std::fs::write(&path, [0xff]).unwrap();
        assert!(known(&path).is_err() && rewrite(&path, str::to_string).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), [0xff]);
    }
}

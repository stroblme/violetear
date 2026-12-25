//! Add Nextcloud Account…, an `AdwNavigationView` of the accounts signed in and a server to sign
//! in at, the sign-in through the browser, and each folder level's page, whose Open opens it as
//! the library.

use super::{files, folder_in, forget, open_on, remember};
use crate::keyring;
use crate::source::host_of;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_api::Error;
use colibri_core::config::NextcloudAccount;
use colibri_dav::login;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// How often a sign-in asks whether the user has signed in yet.
const POLL: Duration = Duration::from_secs(2);

/// What hears why a folder did not open, on the page it was opened from.
type Failed = Box<dyn Fn(&str)>;

/// The Nextcloud dialog's pages and where its sign-in has got to.
struct Dialog {
    window: Weak<Window>,
    dialog: adw::Dialog,
    nav: adw::NavigationView,
    /// The accounts and the server address to sign in at, its first page.
    first: adw::NavigationPage,
    /// The folder to open once signed in again, in place of choosing one.
    target: Option<String>,
    /// Counts the sign-ins, so the poll of one given up stops.
    flow: Cell<u64>,
    /// Why the keyring did not keep the app password, said once the library opens.
    unkept: RefCell<Option<String>>,
}

/// Add Nextcloud Account…: the accounts signed in and a server to sign in at, `server` filled
/// in and signed in at once where given, and `target` opened once signed in where given.
pub fn ask(window: &Rc<Window>, server: Option<&str>, target: Option<&str>) {
    let nav = adw::NavigationView::new();
    let dialog = adw::Dialog::builder()
        .title("Nextcloud")
        .content_width(480)
        .content_height(560)
        .child(&nav)
        .build();
    let this = Rc::new_cyclic(|weak: &Weak<Dialog>| Dialog {
        window: Rc::downgrade(window),
        first: first_page(weak, window, server.unwrap_or_default()),
        dialog,
        nav,
        target: target.map(String::from),
        flow: Cell::new(0),
        unkept: RefCell::default(),
    });
    this.nav.add(&this.first);
    // A sign-in whose page goes stops polling.
    let weak = Rc::downgrade(&this);
    this.nav.connect_popped(move |_, _| {
        if let Some(this) = weak.upgrade() {
            this.flow.set(this.flow.get() + 1);
        }
    });
    // The dialog holds its state until it closes, which lets go of it and stops a sign-in's poll.
    let kept = RefCell::new(Some(this.clone()));
    this.dialog.connect_closed(move |_| {
        if let Some(this) = kept.take() {
            this.flow.set(this.flow.get() + 1);
        }
    });
    this.dialog.present(Some(&window.window));
    if let Some(server) = server {
        this.sign_in(server);
    }
}

/// A page titled `title` with a header bar over `content`, and `end` at the header's end.
fn page(
    title: &str,
    content: &impl IsA<gtk::Widget>,
    end: Option<&gtk::Button>,
) -> adw::NavigationPage {
    let header = adw::HeaderBar::new();
    if let Some(end) = end {
        header.pack_end(end);
    }
    let toolbar = adw::ToolbarView::builder().content(content).build();
    toolbar.add_top_bar(&header);
    adw::NavigationPage::builder()
        .title(title)
        .child(&toolbar)
        .build()
}

/// A label for what went wrong, hidden while nothing has.
fn error_label() -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .margin_top(12)
        .css_classes(["error"])
        .build()
}

fn say(label: &gtk::Label, why: &str) {
    label.set_label(why);
    label.set_visible(!why.is_empty());
}

/// The first page: the accounts signed in, each opening a folder of it, and a server to sign in
/// at.
fn first_page(this: &Weak<Dialog>, window: &Rc<Window>, server: &str) -> adw::NavigationPage {
    let prefs = adw::PreferencesPage::new();
    let accounts = adw::PreferencesGroup::builder().title("Accounts").build();
    for account in window.shell.config.borrow().nextcloud.clone() {
        accounts.add(&account_row(this, window, &accounts, account));
    }
    accounts.set_visible(!window.shell.config.borrow().nextcloud.is_empty());
    prefs.add(&accounts);
    let address = adw::EntryRow::builder()
        .title("Server Address")
        .text(server)
        .input_purpose(gtk::InputPurpose::Url)
        .build();
    let sign_in = adw::ButtonRow::builder()
        .title("_Sign In")
        .use_underline(true)
        .build();
    sign_in.add_css_class("suggested-action");
    let why = error_label();
    let add = adw::PreferencesGroup::builder()
        .title("Add an Account")
        .description("You sign in through your browser, and colibri gets an app password of its own, which the keyring keeps")
        .build();
    add.add(&address);
    add.add(&sign_in);
    add.add(&why);
    prefs.add(&add);
    let go = {
        let (this, address, why) = (this.clone(), address.downgrade(), why.downgrade());
        move || {
            let (Some(this), Some(address), Some(why)) =
                (this.upgrade(), address.upgrade(), why.upgrade())
            else {
                return;
            };
            match login::server_address(&address.text()) {
                Ok(server) => {
                    say(&why, "");
                    this.sign_in(&server);
                }
                Err(e) => say(&why, &format!("Cannot sign in there: {e}")),
            }
        }
    };
    let pressed = go.clone();
    sign_in.connect_activated(move |_| pressed());
    address.connect_entry_activated(move |_| go());
    page("Nextcloud", &prefs, None)
}

/// An account's row, opening its folders, with a button that removes it and its app password.
fn account_row(
    this: &Weak<Dialog>,
    window: &Rc<Window>,
    group: &adw::PreferencesGroup,
    account: NextcloudAccount,
) -> adw::ActionRow {
    let subtitle = match account.folders.is_empty() {
        true => host_of(&account.server).to_string(),
        false => format!(
            "{} · {}",
            host_of(&account.server),
            account.folders.join(", ")
        ),
    };
    let row = adw::ActionRow::builder()
        .title(&account.login)
        .subtitle(subtitle)
        .use_markup(false)
        .activatable(true)
        .build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Remove Account")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    row.add_prefix(&remove);
    let (weak, chosen) = (this.clone(), account.clone());
    row.connect_activated(move |_| {
        if let Some(this) = weak.upgrade() {
            this.choose(chosen.clone());
        }
    });
    let (win, group, gone) = (Rc::downgrade(window), group.downgrade(), row.downgrade());
    remove.connect_clicked(move |_| {
        let (Some(window), Some(group), Some(row)) =
            (win.upgrade(), group.upgrade(), gone.upgrade())
        else {
            return;
        };
        forget(&window, &account);
        group.remove(&row);
    });
    row
}

impl Dialog {
    /// Open a folder of `account`, signed in already, with the password the keyring keeps, or
    /// sign it in again where it keeps none.
    fn choose(self: &Rc<Self>, account: NextcloudAccount) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = keyring::lookup(&account.server, &account.login).await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            match found {
                Ok(Some(password)) => this.nav.push(&this.folder_page(&account, &password, "")),
                Ok(None) => this.sign_in(&account.server),
                Err(e) => {
                    *this.unkept.borrow_mut() = Some(e);
                    this.sign_in(&account.server);
                }
            }
        });
    }

    /// Sign in at `server` through the browser, then choose a folder, or open the folder the
    /// dialog was asked for.
    fn sign_in(self: &Rc<Self>, server: &str) {
        let n = self.flow.get() + 1;
        self.flow.set(n);
        let spinner = adw::Spinner::builder()
            .width_request(32)
            .height_request(32)
            .build();
        let link = gtk::Label::builder()
            .selectable(true)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::Char)
            .css_classes(["caption", "dimmed"])
            .build();
        let again = gtk::Button::builder()
            .label("_Open the Sign-In Page")
            .use_underline(true)
            .halign(gtk::Align::Center)
            .visible(false)
            .css_classes(["pill"])
            .build();
        let why = error_label();
        why.set_halign(gtk::Align::Center);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 18);
        for child in [
            spinner.upcast_ref::<gtk::Widget>(),
            again.upcast_ref(),
            link.upcast_ref(),
            why.upcast_ref(),
        ] {
            column.append(child);
        }
        let status = adw::StatusPage::builder()
            .icon_name("web-browser-symbolic")
            .title("Sign In in Your Browser")
            .description(format!(
                "Sign in to {} and grant colibri access, and it goes on here by itself",
                glib::markup_escape_text(host_of(server))
            ))
            .child(&column)
            .build();
        self.nav.push(&page("Sign In", &status, None));
        let (weak, server) = (Rc::downgrade(self), server.to_string());
        glib::spawn_future_local(async move {
            let asked = server.clone();
            let started = off_thread("sign-in", move || login::start(&asked)).await;
            let Some(this) = weak.upgrade().filter(|t| t.flow.get() == n) else {
                return;
            };
            let flow = match started {
                Some(Ok(flow)) => flow,
                Some(Err(e)) => return this.failed(&spinner, &why, &e.to_string()),
                None => return this.failed(&spinner, &why, "its worker stopped"),
            };
            link.set_label(&flow.login);
            again.set_visible(true);
            let address = flow.login.clone();
            let window = this.dialog.root().and_downcast::<gtk::Window>();
            again.connect_clicked(move |button| {
                let window = button.root().and_downcast::<gtk::Window>();
                launch(&address, window.as_ref());
            });
            launch(&flow.login, window.as_ref());
            let account = loop {
                glib::timeout_future(POLL).await;
                if weak.upgrade().is_none_or(|t| t.flow.get() != n) {
                    return;
                }
                let polled = flow.clone();
                match off_thread("sign-in", move || polled.poll()).await {
                    Some(Ok(None)) => continue,
                    Some(Ok(Some(account))) => break account,
                    Some(Err(e)) => {
                        if let Some(this) = weak.upgrade() {
                            this.failed(&spinner, &why, &e.to_string());
                        }
                        return;
                    }
                    None => return,
                }
            };
            let Some(this) = weak.upgrade().filter(|t| t.flow.get() == n) else {
                return;
            };
            this.signed_in(account).await;
        });
    }

    /// The sign-in failed with `why`.
    fn failed(&self, spinner: &adw::Spinner, label: &gtk::Label, why: &str) {
        spinner.set_visible(false);
        say(label, &format!("Cannot sign in: {why}"));
    }

    /// Keep the account and its app password, then open the folder asked for, or choose one.
    async fn signed_in(self: &Rc<Self>, account: login::Account) {
        let account_kept = NextcloudAccount {
            server: account.server.clone(),
            login: account.login.clone(),
            user: account.user.clone(),
            folders: Vec::new(),
        };
        if let Err(e) = keyring::store(&account.server, &account.login, &account.password).await {
            *self.unkept.borrow_mut() = Some(e);
        }
        let Some(window) = self.window.upgrade() else {
            return;
        };
        window.shell.update(|c| remember(c, &account_kept, None));
        let target = (self.target.clone()).filter(|t| folder_in(&account.files(), t).is_some());
        match target {
            Some(target) => self.open(&window, account_kept, target, account.password, None),
            None => {
                let folders = self.folder_page(&account_kept, &account.password, "");
                self.nav.replace(&[self.first.clone(), folders]);
            }
        }
    }

    /// The page of the folder `folder` of `account`, its folders listed on a worker, each
    /// opening its own page, and Open opening it as the library.
    fn folder_page(
        self: &Rc<Self>,
        account: &NextcloudAccount,
        password: &str,
        folder: &str,
    ) -> adw::NavigationPage {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let spinner = adw::Spinner::builder().height_request(32).build();
        let why = error_label();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.append(&spinner);
        column.append(&list);
        column.append(&why);
        let group = adw::PreferencesGroup::builder()
            .description(match folder {
                "" => "Open all of your files as the library, or a folder of them".to_string(),
                folder => format!("Open {folder} as the library, or a folder in it"),
            })
            .build();
        group.add(&column);
        let prefs = adw::PreferencesPage::new();
        prefs.add(&group);
        let open = gtk::Button::builder()
            .label("_Open")
            .use_underline(true)
            .css_classes(["suggested-action"])
            .build();
        let title = folder.rsplit('/').next().filter(|n| !n.is_empty());
        let page = page(title.unwrap_or("All Files"), &prefs, Some(&open));
        let address = format!("{}{folder}", files(account));
        let (weak, chosen, key) = (Rc::downgrade(self), account.clone(), password.to_string());
        let (target, why_open) = (address.clone(), why.downgrade());
        open.connect_clicked(move |button| {
            let (Some(this), Some(window), Some(why)) = (
                weak.upgrade(),
                weak.upgrade().and_then(|t| t.window.upgrade()),
                why_open.upgrade(),
            ) else {
                return;
            };
            button.set_sensitive(false);
            say(&why, "");
            let button = button.downgrade();
            let reset = move |e: &str| {
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                }
                say(&why, e);
            };
            this.open(
                &window,
                chosen.clone(),
                target.clone(),
                key.clone(),
                Some(Box::new(reset)),
            );
        });
        let (weak, account, password, url) = (
            Rc::downgrade(self),
            account.clone(),
            password.to_string(),
            address,
        );
        let (list_weak, folder) = (list.downgrade(), folder.to_string());
        glib::spawn_future_local(async move {
            let (login, key) = (account.login.clone(), password.clone());
            let listed = off_thread("folders", move || {
                colibri_dav::list_folders(&url, &login, &key)
            });
            let listed = listed.await;
            spinner.set_visible(false);
            let Some(list) = list_weak.upgrade() else {
                return;
            };
            let names = match listed {
                Some(Ok(names)) => names,
                // A revoked app password, which only signing in again replaces.
                Some(Err(Error::Login(_))) => {
                    if let Some(this) = weak.upgrade() {
                        this.sign_in(&account.server);
                    }
                    return;
                }
                Some(Err(e)) => return say(&why, &format!("Cannot list the folders: {e}")),
                None => return,
            };
            if names.is_empty() {
                list.append(&adw::ActionRow::builder().title("No folders inside").build());
            }
            for name in names {
                let row = adw::ActionRow::builder()
                    .title(&name)
                    .use_markup(false)
                    .activatable(true)
                    .build();
                row.add_prefix(&gtk::Image::from_icon_name("folder-symbolic"));
                row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                let below = match folder.as_str() {
                    "" => name,
                    folder => format!("{folder}/{name}"),
                };
                let (weak, account, password) = (weak.clone(), account.clone(), password.clone());
                row.connect_activated(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.nav
                            .push(&this.folder_page(&account, &password, &below));
                    }
                });
                list.append(&row);
            }
        });
        page
    }

    /// Open `address` of `account` as the window's library, closing the dialog once it is open,
    /// or telling `failed` why it is not, a refused password signing the account in again.
    fn open(
        self: &Rc<Self>,
        window: &Rc<Window>,
        account: NextcloudAccount,
        address: String,
        password: String,
        failed: Option<Failed>,
    ) {
        let (weak, failed) = (Rc::downgrade(self), Rc::new(failed));
        window.leave_for(&address.clone(), move |window| {
            let (window, account, address) = (window.clone(), account.clone(), address.clone());
            let (password, weak, failed) = (password.clone(), weak.clone(), failed.clone());
            glib::spawn_future_local(async move {
                let server = account.server.clone();
                let opened = open_on(&window, account, &address, password).await;
                let Some(this) = weak.upgrade() else {
                    return;
                };
                match opened {
                    Ok(()) => {
                        this.dialog.force_close();
                        if let Some(why) = this.unkept.take() {
                            window.toast(&format!(
                                "The keyring did not keep the app password, so colibri asks you to sign in next time: {why}"
                            ));
                        }
                    }
                    Err(Error::Login(_)) => this.sign_in(&server),
                    Err(e) => match failed.as_ref() {
                        Some(failed) => failed(&format!("Cannot open this folder: {e}")),
                        None => window.toast(&format!("Cannot open this folder: {e}")),
                    },
                }
            });
        });
    }
}

/// Open the sign-in page `address` in the browser, over `window`.
fn launch(address: &str, window: Option<&gtk::Window>) {
    let address = address.to_string();
    gtk::UriLauncher::new(&address).launch(window, gio::Cancellable::NONE, move |done| {
        // The address shows on the page to open by hand, as where no portal answers.
        if let Err(e) = done {
            tracing::info!("cannot open {address}: {e}");
        }
    });
}

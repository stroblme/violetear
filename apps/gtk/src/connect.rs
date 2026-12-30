//! Opening a library on a host over ssh: a dialog that asks for its `ssh://` address and shows
//! how far the connection has got, the master dialled, the server checked or uploaded and the
//! library opened, while `RemoteLibrary::connect` works on a worker.
//!
//! A passphrase or an unknown host key comes up in a dialog of its own (`askpass.rs`). The
//! dialog stays up until the library is open, or says why it is not, so a mistyped address is
//! put right in place. A connection still on its way as the dialog is cancelled is let go once
//! it lands.

use crate::opening::Connecting;
use crate::source::{Detached, Source};
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use violetear_api::RemoteLibrary;
use violetear_api::ssh::{self, Url};

/// How often an indeterminate step moves the bar, as accent pulses its own.
const PULSE: Duration = Duration::from_millis(80);

/// The dialog's widgets.
struct Connect {
    dialog: adw::Dialog,
    address: adw::EntryRow,
    connect: gtk::Button,
    /// Why the address does not read, or why the connection failed.
    why: gtk::Label,
    progress: adw::PreferencesGroup,
    step: gtk::Label,
    bar: gtk::ProgressBar,
    /// Whether a connection is on its way.
    busy: Cell<bool>,
    /// The library that connection is of, so a second pick of it comes here.
    connecting: RefCell<Option<Connecting>>,
    /// Whether the dialog has gone, so a connection landing after it is let go.
    closed: Cell<bool>,
}

/// Ask for a remote library's address, `address` filled in, and connect at once where `now`.
pub fn ask(window: &Rc<Window>, address: Option<&str>, now: bool) {
    let connect = Rc::new(build(address.unwrap_or("ssh://")));
    // The dialog holds its state until it closes, which lets go of it, so the two do not keep
    // each other alive after.
    let kept = RefCell::new(Some(connect.clone()));
    connect.dialog.connect_closed(move |_| {
        if let Some(connect) = kept.take() {
            connect.closed.set(true);
        }
    });
    let check = {
        let connect = Rc::downgrade(&connect);
        move || {
            if let Some(connect) = connect.upgrade() {
                connect.check();
            }
        }
    };
    connect.address.connect_changed(move |_| check());
    let (weak, win) = (Rc::downgrade(&connect), Rc::downgrade(window));
    let go = move || {
        if let (Some(connect), Some(window)) = (weak.upgrade(), win.upgrade()) {
            connect.start(&window);
        }
    };
    let pressed = go.clone();
    connect.connect.connect_clicked(move |_| pressed());
    connect.address.connect_entry_activated(move |_| go());
    connect.check();
    connect.dialog.present(Some(&window.window));
    if now {
        connect.start(window);
    }
}

/// Turn `rows` insensitive while they are `held`, the keyboard going to what holds them first. An
/// entry row that loses it by turning insensitive goes on blinking its cursor, which GTK warns of, and
/// with the keyboard nowhere Escape would not close their dialog.
pub fn hold(rows: &impl IsA<gtk::Widget>, held: bool) {
    if held
        && rows.focus_child().is_some()
        && let Some(root) = rows.root()
    {
        root.set_focus(rows.parent().as_ref());
    }
    rows.set_sensitive(!held);
}

fn build(address: &str) -> Connect {
    let cancel = gtk::Button::with_mnemonic("_Cancel");
    let connect = gtk::Button::builder()
        .label("C_onnect")
        .use_underline(true)
        .css_classes(["suggested-action"])
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&connect);
    let address = adw::EntryRow::builder()
        .title("Address")
        .text(address)
        .input_purpose(gtk::InputPurpose::Url)
        .build();
    let why = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .margin_top(12)
        .visible(false)
        .css_classes(["error"])
        .build();
    let form = adw::PreferencesGroup::builder()
        .description("ssh://[user@]host[:port]/path, the host as in your ssh config")
        .build();
    form.add(&address);
    form.add(&why);
    let step = gtk::Label::builder().xalign(0.0).wrap(true).build();
    let bar = gtk::ProgressBar::builder().pulse_step(0.1).build();
    let progress = adw::PreferencesGroup::builder().visible(false).build();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.append(&step);
    column.append(&bar);
    progress.add(&column);
    let page = adw::PreferencesPage::new();
    page.add(&form);
    page.add(&progress);
    // 460 px wide, and as high as what it shows, as the progress and a reason come and go.
    let width = (adw::Clamp::builder().maximum_size(460).width_request(460))
        .child(&page)
        .build();
    let toolbar = adw::ToolbarView::builder().content(&width).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder()
        .title("Open Remote Library")
        .follows_content_size(true)
        .child(&toolbar)
        .default_widget(&connect)
        .focus_widget(&address)
        .build();
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    Connect {
        dialog,
        address,
        connect,
        why,
        progress,
        step,
        bar,
        busy: Cell::new(false),
        connecting: RefCell::default(),
        closed: Cell::new(false),
    }
}

impl Connect {
    /// The address typed, or why it does not read, empty while it is not typed yet.
    fn url(&self) -> Result<Url, String> {
        let text = self.address.text();
        match text.trim() {
            "" | "ssh://" => Err(String::new()),
            typed => ssh::parse(typed),
        }
    }

    /// Offer Connect only for an address that reads, and say what is wrong with another.
    fn check(&self) {
        let url = self.url();
        self.say(url.as_ref().err().map(String::as_str).unwrap_or_default());
        self.connect.set_sensitive(url.is_ok() && !self.busy.get());
    }

    fn say(&self, why: &str) {
        self.why.set_label(why);
        self.why.set_visible(!why.is_empty());
    }

    /// Connect to the address on a worker, showing each step until it lands, or close where a
    /// window has the library open or connects to it.
    fn start(self: &Rc<Self>, window: &Rc<Window>) {
        let Ok(url) = self.url() else {
            return;
        };
        if self.busy.get() {
            return;
        }
        let this = Rc::downgrade(self);
        let address = url.to_string();
        let there = window.leave_for(&address, move |window| {
            if let Some(connect) = this.upgrade() {
                connect.run(window, url.clone());
            }
        });
        // It went with this window where that held nothing.
        if there && window.window.visible_dialog().as_ref() == Some(&self.dialog) {
            self.dialog.close();
        }
    }

    fn run(self: &Rc<Self>, window: &Rc<Window>, url: Url) {
        self.busy.set(true);
        self.connecting
            .replace(Some(window.connecting_to(&url.to_string())));
        hold(&self.address, true);
        self.connect.set_sensitive(false);
        self.say("");
        self.progress.set_visible(true);
        self.step.set_label(&format!("Connecting to {}", url.host));
        let pulsing = Rc::new(Cell::new(true));
        let (this, pulse) = (Rc::downgrade(self), pulsing.clone());
        // Until the connection lands or the dialog goes, so a second attempt has a timer alone.
        glib::timeout_add_local(PULSE, move || match this.upgrade() {
            Some(connect) if connect.busy.get() => {
                if pulse.get() {
                    connect.bar.pulse();
                }
                glib::ControlFlow::Continue
            }
            _ => glib::ControlFlow::Break,
        });
        let (tx, mut rx) = futures_channel::mpsc::unbounded::<(String, Option<f64>)>();
        let (step, bar, steps) = (self.step.downgrade(), self.bar.downgrade(), pulsing.clone());
        glib::spawn_future_local(async move {
            while let Ok((what, fraction)) = rx.recv().await {
                let (Some(step), Some(bar)) = (step.upgrade(), bar.upgrade()) else {
                    return;
                };
                step.set_label(&what);
                steps.set(fraction.is_none());
                if let Some(fraction) = fraction {
                    bar.set_fraction(fraction);
                }
            }
        });
        let (this, win) = (Rc::downgrade(self), Rc::downgrade(window));
        glib::spawn_future_local(async move {
            let asked = url.clone();
            let connected = off_thread("connect", move || {
                RemoteLibrary::connect(&asked, &|what, fraction| {
                    let _ = tx.unbounded_send((what.to_string(), fraction));
                })
            })
            .await;
            let connect = this.upgrade().filter(|c| !c.closed.get());
            let (Some(connect), Some(window)) = (connect, win.upgrade()) else {
                // Let go off the main loop, as reaping ssh takes up to a second.
                drop(connected.map(|c| c.map(|(library, _)| Detached::new(library))));
                return;
            };
            pulsing.set(false);
            match connected {
                Some(Ok((library, events))) => {
                    connect.dialog.force_close();
                    let library = Detached::new(library);
                    window.show_source(Source::Ssh { library, url }, events);
                }
                Some(Err(e)) => connect.failed(&format!("Cannot connect: {e}")),
                None => connect.failed("Cannot connect: the connection's worker stopped"),
            }
        });
    }

    /// Say why the connection failed and give the form back.
    fn failed(&self, why: &str) {
        self.busy.set(false);
        self.connecting.take();
        self.progress.set_visible(false);
        hold(&self.address, false);
        self.say(why);
        self.check_enabled();
        self.address.grab_focus();
    }

    fn check_enabled(&self) {
        self.connect.set_sensitive(self.url().is_ok());
    }
}

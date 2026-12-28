//! Connecting again after the link to a library's host dropped, after accent's `reconnect`.
//!
//! A banner over the photos says the link is lost and counts down to the next attempt, which
//! comes after 1, 2, 4, 8 and 16 seconds and then every 30 seconds, for ten minutes. Those
//! attempts ask nothing (`RemoteLibrary::connect_quietly`), so a passphrase the master needs
//! again waits for Reconnect Now, which may ask for it. A host that refuses the library stops
//! the attempts, since trying again cannot help, and leaves Reconnect for once it is put right.
//! The views stay as they are across a reconnect and ask the new link from then on.

use crate::source::{Detached, Source};
use crate::window::Window;
use crate::work::off_thread;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use violetear_api::{Error, RemoteLibrary};

/// How long after the drop the automatic attempts stop.
const GIVE_UP: Duration = Duration::from_secs(10 * 60);

/// The wait before the `n`th automatic attempt after a drop, counting from zero.
pub fn backoff(n: u32) -> Duration {
    Duration::from_secs(match n {
        0..=4 => 1 << n,
        _ => 30,
    })
}

/// Where a window's reconnect has got to.
#[derive(Default)]
pub struct Retry {
    /// When the link dropped, kept until it is back, so a failed attempt does not reset it.
    since: Cell<Option<Instant>>,
    /// What the banner says was lost, across the failed attempts that follow.
    lost: RefCell<String>,
    attempts: Cell<u32>,
    /// The tick counting down to the next attempt.
    tick: RefCell<Option<glib::SourceId>>,
    /// Whether an attempt is on its way.
    trying: Cell<bool>,
}

impl Retry {
    fn stop(&self) {
        if let Some(tick) = self.tick.take() {
            tick.remove();
        }
    }
}

/// The banner over the photos, hidden until a link drops.
pub fn banner() -> adw::Banner {
    adw::Banner::builder().revealed(false).build()
}

impl Window {
    /// The host answers again: nothing to count down to, and the next drop starts from one second.
    pub(crate) fn connection_up(&self) {
        let retry = &self.retry;
        retry.stop();
        retry.since.set(None);
        retry.attempts.set(0);
        self.banner.set_revealed(false);
    }

    /// The link to the host dropped, or an attempt to bring it back failed with `why`.
    pub(crate) fn connection_down(self: &Rc<Self>, why: &str) {
        let retry = &self.retry;
        retry.stop();
        let since = match retry.since.get() {
            Some(since) => since,
            None => {
                retry.lost.replace(why.to_string());
                retry.attempts.set(0);
                let now = Instant::now();
                retry.since.set(Some(now));
                now
            }
        };
        if since.elapsed() >= GIVE_UP {
            return self.show_lost(why);
        }
        let n = retry.attempts.get();
        retry.attempts.set(n + 1);
        self.count_down(Instant::now() + backoff(n));
    }

    /// Say `why` with a Reconnect button and no attempts of its own.
    fn show_lost(&self, why: &str) {
        self.retry.stop();
        self.banner.set_title(&glib::markup_escape_text(why));
        self.banner.set_button_label(Some("_Reconnect"));
        self.banner.set_revealed(true);
    }

    /// The banner's button: an attempt that may ask for a passphrase, whatever was counting down.
    pub(crate) fn reconnect_now(self: &Rc<Self>) {
        self.retry.stop();
        self.attempt(false);
    }

    /// Count down to the next quiet attempt, once a second.
    fn count_down(self: &Rc<Self>, at: Instant) {
        self.say_count(at);
        self.banner.set_button_label(Some("_Reconnect Now"));
        self.banner.set_revealed(true);
        let weak = Rc::downgrade(self);
        let tick = glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(window) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if Instant::now() < at {
                window.say_count(at);
                return glib::ControlFlow::Continue;
            }
            // Out of the slot before it ends, so nothing removes it a second time.
            window.retry.tick.take();
            window.attempt(true);
            glib::ControlFlow::Break
        });
        self.retry.tick.replace(Some(tick));
    }

    fn say_count(&self, at: Instant) {
        let left = at.saturating_duration_since(Instant::now()).as_secs_f64();
        let lost = self.retry.lost.borrow();
        self.banner.set_title(&glib::markup_escape_text(&format!(
            "{} · Reconnecting in {} s",
            capitalised(&lost),
            left.ceil().max(1.0) as u64
        )));
    }

    /// Connect to the library's host again on a worker, `quiet`ly for an automatic attempt, and
    /// put the new link in place of the lost one, keeping the views.
    fn attempt(self: &Rc<Self>, quiet: bool) {
        let url = match self.library().as_deref() {
            Some(Source::Ssh { url, .. }) => url.clone(),
            _ => return,
        };
        if self.retry.trying.replace(true) {
            return;
        }
        self.banner.set_title("Reconnecting…");
        self.banner.set_button_label(None);
        let (weak, nth) = (Rc::downgrade(self), self.opened.get());
        glib::spawn_future_local(async move {
            let asked = url.clone();
            let connected = off_thread("reconnect", move || match quiet {
                true => RemoteLibrary::connect_quietly(&asked, &|_, _| ()),
                false => RemoteLibrary::connect(&asked, &|_, _| ()),
            })
            .await;
            // Done trying whatever the window has opened meanwhile, so its next drop is tried.
            if let Some(window) = weak.upgrade() {
                window.retry.trying.set(false);
            }
            let window = weak.upgrade().filter(|w| w.opened.get() == nth);
            let Some(window) = window else {
                drop(connected.map(|c| c.map(|(library, _)| Detached::new(library))));
                return;
            };
            match connected {
                Some(Ok((library, events))) => {
                    let library = Detached::new(library);
                    window.reconnected(Source::Ssh { library, url }, events);
                    window.connection_up();
                }
                Some(Err(e @ Error::Refused(_))) => window.show_lost(&capitalised(&e.to_string())),
                Some(Err(e)) => window.connection_down(&e.to_string()),
                None => window.connection_down("the connection's worker stopped"),
            }
        });
    }
}

/// `text` with its first letter in upper case, as a banner's title starts.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_doubles_to_sixteen_seconds_and_then_holds_at_thirty() {
        let waits: Vec<u64> = (0..8).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(backoff(u32::MAX), Duration::from_secs(30));
        assert_eq!(capitalised("lost the connection"), "Lost the connection");
    }
}

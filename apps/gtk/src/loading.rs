//! The spinner a photo view shows while a decode takes a moment, after accent's Loading rules:
//! the view is up at once and blank, and once the decode has taken [`OPENING`] a spinner says it
//! is coming, so a quick decode never flashes one.

use gtk::glib;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

/// How long a decode runs before its view shows a spinner, accent's: a spinner that comes and
/// goes in one breath reads as a flash.
pub const OPENING: Duration = Duration::from_millis(160);
/// How long the view crossfades from the spinner to the photo, accent's.
pub const FADE_MS: u32 = 250;

/// How many times a wait has put its spinner up, which a quick decode never does.
#[cfg(feature = "bench")]
pub static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A spinner `size` pixels square, centred where it is put.
pub fn spinner(size: i32) -> adw::Spinner {
    adw::Spinner::builder()
        .width_request(size)
        .height_request(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build()
}

/// What a view waits for. Each [`start`](Wait::start) and [`done`](Wait::done) ends the wait
/// before it, so the timer of a photo since stepped away from, or landed, does nothing.
#[derive(Clone, Default)]
pub struct Wait {
    /// Counts the waits started and ended, so a timer knows whether its own is still on.
    nth: Rc<Cell<u64>>,
    on: Rc<Cell<bool>>,
}

impl Wait {
    /// Run `show` once [`OPENING`] has passed, unless the wait has ended by then.
    pub fn start(&self, show: impl FnOnce() + 'static) {
        let nth = self.nth.get() + 1;
        self.nth.set(nth);
        self.on.set(true);
        let now = self.nth.clone();
        glib::timeout_add_local_once(OPENING, move || {
            if now.get() == nth {
                #[cfg(feature = "bench")]
                SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                show();
            }
        });
    }

    /// End the wait, as what it waited for has landed.
    pub fn done(&self) {
        self.nth.set(self.nth.get() + 1);
        self.on.set(false);
    }

    /// Whether a wait is on, its spinner up or still to come.
    pub fn on(&self) -> bool {
        self.on.get()
    }
}

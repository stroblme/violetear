//! The analysis pass's progress as the similar photos and quality views show it.
//!
//! No event marks the pass's end, so each burst of `Event::Analysed` has the library count the
//! photos it has yet to measure, on a worker, and the views open say how many are left in a
//! banner and look again once none is.

use crate::window::Window;
use crate::work::off_thread;
use gtk::glib;
use std::rc::Rc;
use std::time::Duration;

/// How long a burst of the pass's batches gathers before the photos left are counted.
const SETTLE: Duration = Duration::from_millis(300);

/// The banner a view says the pass's progress in, hidden until it has photos left.
pub fn banner() -> adw::Banner {
    adw::Banner::builder().revealed(false).build()
}

/// Say in `banner` that `left` photos wait to be measured, or hide it, and answer whether the pass
/// has just ended, the banner having said photos were left.
pub fn show_left(banner: &adw::Banner, left: usize) -> bool {
    let waited = banner.is_revealed();
    banner.set_title(&match left {
        1 => "1 photo is still being measured, the list follows once it is".to_string(),
        n => format!("{n} photos are still being measured, the list follows once they are"),
    });
    banner.set_revealed(left > 0);
    waited && left == 0
}

impl Window {
    /// Count the photos left to measure once a burst of the pass's batches has gathered.
    pub(crate) fn analysed(self: &Rc<Self>) {
        if self.counting.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(SETTLE, move || {
            if let Some(window) = weak.upgrade() {
                window.counting.take();
                window.count_unanalysed();
            }
        });
        self.counting.replace(Some(id));
    }

    /// Count the photos the analysis pass has yet to measure on a worker, and tell the views.
    pub(crate) fn count_unanalysed(self: &Rc<Self>) {
        let Some(library) = self.library() else {
            return;
        };
        let (weak, nth) = (Rc::downgrade(self), self.opened.get());
        glib::spawn_future_local(async move {
            let left = off_thread("count", move || library.unanalysed()).await;
            let Some(window) = weak.upgrade().filter(|w| w.opened.get() == nth) else {
                return;
            };
            let Some(Ok(left)) = left else {
                return;
            };
            if let Some(groups) = window.groups.borrow().clone() {
                groups.analysing(left);
            }
            if let Some(quality) = window.quality.borrow().clone() {
                quality.analysing(left);
            }
        });
    }
}

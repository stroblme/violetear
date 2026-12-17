//! The analysis pass's progress as the similar photos and quality views show it.
//!
//! No event marks the pass's end, so each burst of `Event::Analysed` has the library count the
//! photos it has yet to measure, on a worker, and the views open say how many are left in a
//! banner and look again once none is and a batch landed since they last looked. The counts are
//! numbered as they are asked, so one that lands after a newer one is dropped.

use crate::window::Window;
use gtk::glib;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How long a burst of the pass's batches gathers before the photos left are counted.
const SETTLE: Duration = Duration::from_millis(300);

/// The counts asked so far, in every window, which number them.
static COUNTS: AtomicU64 = AtomicU64::new(0);

/// The banner a view says the pass's progress in, hidden until it has photos left.
pub fn banner() -> adw::Banner {
    adw::Banner::builder().revealed(false).build()
}

/// Say in `banner` that `left` photos wait to be measured, or hide it.
pub fn show_left(banner: &adw::Banner, left: usize) {
    banner.set_title(&match left {
        1 => "1 photo is still being measured, the list follows once it is".to_string(),
        n => format!("{n} photos are still being measured, the list follows once they are"),
    });
    banner.set_revealed(left > 0);
}

/// Whether a view that looked as the window had heard of `asked` batches of the pass should look
/// again, now `left` photos wait and it has heard of `heard`: the pass is done and measured some
/// since, however the count's answers and the batches fell around each other.
pub fn ended(left: usize, asked: u64, heard: u64) -> bool {
    left == 0 && heard > asked
}

/// Whether the count `nth` was asked after the newest one a view took in, `counted`, which it
/// then is, so a count that lands late never brings back photos the pass has measured since.
pub fn newer(counted: &Cell<u64>, nth: u64) -> bool {
    let newer = nth > counted.get();
    if newer {
        counted.set(nth);
    }
    newer
}

impl Window {
    /// Count the photos left to measure once a burst of the pass's batches has gathered.
    pub(crate) fn analysed(self: &Rc<Self>) {
        self.batches.set(self.batches.get() + 1);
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
        let nth = COUNTS.fetch_add(1, Ordering::Relaxed) + 1;
        self.ask_library(
            "count",
            |l| l.unanalysed(),
            move |window, left| {
                let Ok(left) = left else {
                    return;
                };
                let heard = window.batches.get();
                if let Some(groups) = window.groups.borrow().clone() {
                    groups.analysing(left, heard, nth);
                }
                if let Some(quality) = window.quality.borrow().clone() {
                    quality.analysing(left, heard, nth);
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{ended, newer};
    use std::cell::Cell;

    #[test]
    fn a_view_looks_again_once_the_pass_ends_with_a_batch_it_did_not_see() {
        assert!(
            ended(0, 3, 4),
            "the last batch landed after the view looked"
        );
        assert!(!ended(0, 4, 4), "the view saw every batch");
        assert!(!ended(2, 3, 4), "photos are still waiting");
    }

    #[test]
    fn a_count_that_lands_after_a_newer_one_is_dropped() {
        let counted = Cell::new(0);
        assert!(newer(&counted, 2));
        assert!(!newer(&counted, 1), "asked before the one that landed");
        assert!(newer(&counted, 3));
    }
}

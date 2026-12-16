//! The analysis pass's progress as the similar photos and quality views show it.
//!
//! No event marks the pass's end, so each burst of `Event::Analysed` has the library count the
//! photos it has yet to measure, on a worker, and the views open say how many are left in a
//! banner and look again once none is and a batch landed since they last looked.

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
            let heard = window.batches.get();
            if let Some(groups) = window.groups.borrow().clone() {
                groups.analysing(left, heard);
            }
            if let Some(quality) = window.quality.borrow().clone() {
                quality.analysing(left, heard);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::ended;

    #[test]
    fn a_view_looks_again_once_the_pass_ends_with_a_batch_it_did_not_see() {
        assert!(
            ended(0, 3, 4),
            "the last batch landed after the view looked"
        );
        assert!(!ended(0, 4, 4), "the view saw every batch");
        assert!(!ended(2, 3, 4), "photos are still waiting");
    }
}

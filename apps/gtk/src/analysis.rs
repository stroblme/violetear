//! The analysis pass's progress, in the status bar and as the similar photos and quality views
//! show it.
//!
//! Each batch says how many photos are left, and until none is the status bar says how many of
//! those it had to the pass has measured since it started. Each burst of `Event::Analysed` also
//! has the library count the photos it has yet to measure, on a worker, and the views open say how
//! many are left in a banner and look again once none is and a batch landed since they last
//! looked. The counts are numbered as they are asked, so one that lands after a newer one is
//! dropped. A search by content is asked again after each burst.

use crate::loading::OPENING;
use crate::window::Window;
use gtk::glib;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long a burst of the pass's batches gathers before the photos left are counted.
const SETTLE: Duration = Duration::from_millis(300);

/// The counts asked so far, in every window, which number them.
static COUNTS: AtomicU64 = AtomicU64::new(0);

/// The banner a view says the pass's progress in, hidden until it has photos left.
pub fn banner() -> adw::Banner {
    adw::Banner::builder().revealed(false).build()
}

/// What a view says of the `left` photos the pass has yet to measure.
pub fn said(left: usize) -> String {
    match left {
        1 => "1 photo not indexed yet".to_string(),
        n => format!("{n} photos not indexed yet"),
    }
}

/// Say in `banner` that `left` photos wait to be measured, or hide it.
pub fn show_left(banner: &adw::Banner, left: usize) {
    banner.set_title(&said(left));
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
    /// Count the `measured` photos of a batch with `left` more to measure for the status bar, and
    /// the photos left once a burst of the pass's batches has gathered. A batch of
    /// `vectors_only` has nothing new for the views, which it does not have look again.
    pub(crate) fn analysed(self: &Rc<Self>, measured: usize, left: usize, vectors_only: bool) {
        self.count_batch(measured, left);
        if !vectors_only {
            self.batches.set(self.batches.get() + 1);
        }
        if self.counting.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(SETTLE, move || {
            if let Some(window) = weak.upgrade() {
                window.counting.take();
                window.count_unanalysed();
                // Those it has stay, as each question may hold the index for 170 ms.
                if window.info.suggested.shown().is_empty() {
                    window.info.suggested.ask();
                }
                window.look_again();
            }
        });
        self.counting.replace(Some(id));
    }

    /// Keep how far the pass has got, by the photos measured since it started, `measured` of them in
    /// the batch just landed with `left` more to measure, and say it in the status bar. None left
    /// ends it, as its library or its worker going does.
    pub(crate) fn count_batch(self: &Rc<Self>, measured: usize, left: usize) {
        let (since, done, _) = self.analysing.get().unwrap_or_else(|| {
            let (since, weak) = (Instant::now(), Rc::downgrade(self));
            glib::timeout_add_local_once(OPENING, move || {
                if let Some(window) = weak.upgrade() {
                    window.show_indexing();
                }
            });
            (since, 0, 0)
        });
        let pass = (left > 0).then_some((since, done + measured, left));
        self.analysing.set(pass);
        self.show_indexing();
    }

    /// Say how far the pass has got once it has gone on for [`OPENING`] after its first batch, so
    /// a quick one never flashes the line and one of a single batch never shows it.
    fn show_indexing(&self) {
        let pass = self.analysing.get();
        let pass = pass.filter(|(since, ..)| since.elapsed() >= OPENING);
        (self.status).set_indexing(pass.map(|(_, done, left)| (done, done + left)));
    }

    /// How many photos the pass said it has left, none until its first batch.
    pub(crate) fn unlooked(&self) -> usize {
        self.analysing.get().map_or(0, |(.., left)| left)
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

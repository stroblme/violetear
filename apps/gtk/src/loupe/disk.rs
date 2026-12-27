//! A photo's file changed on disk by another tool while the loupe holds its decode, as the
//! index's news of it says: a photo stepped past is decoded again when it is shown, the photo
//! shown reloads at the zoom it has, and one with edits not saved asks first in a banner over
//! the loupe (user decision 2026-12-17).
//!
//! Reload decodes the new file and renders the same adjustments over it, while Keep Editing goes
//! on with the old preview until the edit is saved or dropped, and then the photo reloads. A save
//! meanwhile renders the file as it is on disk now, so the banner says that a save applies the
//! edits to the changed file.
//!
//! A photo whose file is gone has each view that shows it step on, as Move to Trash does, but one
//! with edits not saved, which stays until they are saved or dropped. A tool that saves by a rename
//! over the file never leaves it missing by the time the library looks, and one that takes the
//! file away first brings it back within [`BACK`], after which the window looks again. One there
//! still that the library lists no more, as a link hidden behind its own file, stays shown until
//! the library tells that it went too.

use super::Loupe;
use crate::item::Item;
use crate::views::Front;
use crate::window::Window;
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

/// How long a photo that is gone has to come back before the views step on from it.
const BACK: Duration = Duration::from_secs(1);

/// How many times a photo reloaded, for the export drill, which writes over its photo itself.
#[cfg(feature = "bench")]
pub static RELOADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// What the gone drill does to the answer that a photo is gone, 1 to hold the next one back, 2
/// while one is held and 0 to let it go.
#[cfg(feature = "bench")]
pub static HOLD: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub(super) struct Disk {
    /// The banner, its text and its two buttons.
    pub(super) banner: gtk::Revealer,
    keep: gtk::Button,
    reload: gtk::Button,
    /// The photo whose old preview Keep Editing kept, by its path.
    kept: RefCell<Option<String>>,
    /// The photo an overwrite of ours is writing, whose change is no news.
    writing: RefCell<Option<String>>,
}

impl Disk {
    pub(super) fn new() -> Disk {
        let label = gtk::Label::builder()
            .label("The photo changed on disk, and a save uses the changed file")
            .wrap(true)
            .xalign(0.0)
            .hexpand(true)
            .build();
        let keep = gtk::Button::with_mnemonic("_Keep Editing");
        let reload = gtk::Button::builder()
            .use_underline(true)
            .label("_Reload")
            .css_classes(["suggested-action"])
            .build();
        let bar = gtk::Box::builder()
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .css_classes(["osd", "toolbar"])
            .build();
        bar.append(&label);
        bar.append(&keep);
        bar.append(&reload);
        let banner = gtk::Revealer::builder()
            .child(&bar)
            .valign(gtk::Align::Start)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .build();
        Disk {
            banner,
            keep,
            reload,
            kept: RefCell::default(),
            writing: RefCell::default(),
        }
    }
}

impl Loupe {
    /// Hear of the photos held whose file changed, and the banner's buttons.
    pub(super) fn connect_disk(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.decodes.on_changed(move |item| {
            if let Some(loupe) = weak.upgrade() {
                loupe.photo_changed(item);
            }
        });
        let weak = Rc::downgrade(self);
        self.disk.reload.connect_clicked(move |_| {
            if let Some((loupe, item)) = weak.upgrade().and_then(|l| Some((l.clone(), l.item()?))) {
                loupe.reload(&item);
            }
        });
        let weak = Rc::downgrade(self);
        self.disk.keep.connect_clicked(move |_| {
            if let Some(loupe) = weak.upgrade() {
                loupe.disk.kept.replace(loupe.item().map(|i| i.rel()));
                loupe.disk.banner.set_reveal_child(false);
                loupe.page.grab_focus();
            }
        });
    }

    /// The file of `item`, held, changed on disk since its decode, so it is decoded again, at once
    /// where it is shown, as [`Self::check_file`] says, and as it is shown otherwise, unless it
    /// holds edits not saved, whose banner asks then.
    fn photo_changed(self: &Rc<Self>, item: &Item) {
        let unsaved = (self.window.upgrade()).is_some_and(|w| w.edit.unsaved(&item.rel()));
        match self.item().as_ref() == Some(item) {
            true => self.check_file(),
            false if !unsaved => self.decodes.forget(&item.rel()),
            false => {}
        }
    }

    /// Reload the photo shown where its file changed on disk since its decode, or ask first in
    /// the banner while it holds edits not saved, unless Keep Editing kept its old preview or an
    /// overwrite of ours is writing it.
    pub(super) fn check_file(self: &Rc<Self>) {
        let (Some(window), Some(item)) = (self.window.upgrade(), self.item()) else {
            return;
        };
        let rel = item.rel();
        let ours = self.disk.writing.borrow().as_deref() == Some(&rel);
        let kept = self.disk.kept.borrow().as_deref() == Some(&rel);
        if ours || kept || !self.decodes.stale(&item) {
            return;
        }
        match window.edit.unsaved(&rel) {
            true => self.disk.banner.set_reveal_child(true),
            false => self.reload(&item),
        }
    }

    /// Decode `item` again from its file and show it at the zoom it has, rendering its edit over
    /// the new pixels.
    fn reload(self: &Rc<Self>, item: &Item) {
        #[cfg(feature = "bench")]
        RELOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.disk.kept.take();
        self.decodes.forget(&item.rel());
        self.preview.clear();
        self.show_at(item, self.viewer.view());
    }

    /// The photo shown no longer holds edits not saved, as it was saved or its edit dropped, so
    /// a preview Keep Editing kept gives way to its file as it is now.
    pub fn edits_settled(self: &Rc<Self>) {
        let (Some(window), Some(item)) = (self.window.upgrade(), self.item()) else {
            return;
        };
        let rel = item.rel();
        let kept = self.disk.kept.borrow().as_deref() == Some(&rel);
        if kept && !window.edit.unsaved(&rel) {
            self.reload(&item);
        }
    }

    /// Note that an overwrite of ours is writing the photo at `rel`, or with `None` that it is
    /// done, so its change is no news to ask about.
    pub fn writing(&self, rel: Option<String>) {
        self.disk.writing.replace(rel);
    }

    /// Put the banner away as the loupe leaves its photo.
    pub(super) fn left_file(&self) {
        self.disk.banner.set_reveal_child(false);
    }

    /// Whether the banner is up, for the reload drill.
    #[cfg(feature = "bench")]
    pub fn banner_up(&self) -> bool {
        self.disk.banner.reveals_child()
    }

    /// Press the banner's Reload, or Keep Editing with `false`, for the reload drill.
    #[cfg(feature = "bench")]
    pub fn answer_banner(&self, reload: bool) {
        match reload {
            true => self.disk.reload.emit_clicked(),
            false => self.disk.keep.emit_clicked(),
        }
    }
}

impl Window {
    /// The loupes that show the photo at `rel`.
    fn loupes_on(&self, rel: &str) -> Vec<Rc<Loupe>> {
        let loupes = self.loupes.borrow();
        let on = loupes
            .iter()
            .filter(|l| l.item().is_some_and(|i| i.rel() == rel));
        on.cloned().collect()
    }

    /// The photo at `rel` is gone, as the library says: have the views that show it step on
    /// where it is gone still after [`BACK`] and the writes on their way, as a rename of ours may
    /// have moved it. They keep it until then, whatever the grid lists meanwhile.
    pub(crate) fn photo_removed(self: &Rc<Self>, rel: String) {
        let compare = self.compare.borrow().clone();
        let survey = self.survey.borrow().clone();
        if self.loupes_on(&rel).is_empty()
            && !compare.is_some_and(|c| c.holds(&rel))
            && !survey.is_some_and(|s| s.holds(&rel))
        {
            return;
        }
        self.leaving.borrow_mut().insert(rel.clone());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            glib::timeout_future(BACK).await;
            let now = |w: Rc<Self>| (w.writes.clone(), w.renames.asked.get());
            let Some((writes, renames)) = weak.upgrade().map(now) else {
                return;
            };
            writes.run(|| ()).await;
            let asked = rel.clone();
            if let Some(window) = weak.upgrade() {
                window.ask_library(
                    "photo",
                    move |l| {
                        let gone = l.is_gone(&asked);
                        #[cfg(feature = "bench")]
                        bench_hold(gone);
                        gone
                    },
                    move |window, gone| {
                        // A rename asked for meanwhile may have moved the photo or put it back.
                        let stale = window.renames.asked.get() != renames;
                        if gone && !stale {
                            return window.photo_gone(rel);
                        }
                        window.leaving.borrow_mut().remove(&rel);
                        if gone {
                            window.photo_removed(rel);
                        }
                    },
                );
            }
        });
    }

    /// Have the views that show the photo at `rel`, which is gone, step on, and look for the
    /// photo each loupe then shows, which may have gone with it. One with edits not saved stays,
    /// still among those leaving, which it is looked for again by as they are saved or dropped.
    fn photo_gone(self: &Rc<Self>, rel: String) {
        if self.edit.unsaved(&rel) {
            return;
        }
        let loupes = self.loupes_on(&rel);
        self.step_on(&HashSet::from([rel.clone()]), None);
        for item in loupes.iter().filter_map(|l| l.item()) {
            if item.rel() != rel {
                self.photo_removed(item.rel());
            }
        }
    }

    /// Have every view step on from the photos `gone`, in front or not. Each loupe shows the next
    /// that stays, or the one before it at the end, and with none left the one in front gives way
    /// to the grid, where there is one. The grid in front selects `next`, and compare and survey
    /// drop what they show of them.
    pub(crate) fn step_on(&self, gone: &HashSet<String>, next: Option<&Item>) {
        self.leaving.borrow_mut().retain(|rel| !gone.contains(rel));
        if let Some(grid) = self.grid() {
            grid.gone(gone);
        }
        let front = self.front_loupe_page();
        let mut moved = false;
        for loupe in gone.iter().flat_map(|rel| self.loupes_on(rel)) {
            if loupe.step_on(gone) {
                moved = true;
            } else if front.as_ref().is_some_and(|f| Rc::ptr_eq(f, &loupe)) {
                self.grid_with(None);
            }
        }
        if moved {
            self.loupe_moved();
        }
        if let (Front::Grid, Some(grid), Some(next)) = (self.front(), self.grid(), next) {
            grid.select(next);
        }
        let (compare, survey) = (self.compare.borrow().clone(), self.survey.borrow().clone());
        if let Some(compare) = compare {
            compare.gone(gone);
        }
        if let Some(survey) = survey {
            survey.gone(gone);
        }
    }

    /// Whether `item` is said to be gone and kept by the views that show it, for the moment it may
    /// take to come back or for its edits not saved.
    pub(crate) fn is_leaving(&self, item: &Item) -> bool {
        self.leaving.borrow().contains(&item.rel())
    }
}

/// Hold back the answer of a photo that is `gone` while the gone drill asks for it.
#[cfg(feature = "bench")]
fn bench_hold(gone: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    if gone && HOLD.compare_exchange(1, 2, Relaxed, Relaxed).is_ok() {
        while HOLD.load(Relaxed) == 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The photos `now` listed, with those of `was` that `stays` holds back put after the one they
/// stood after.
pub fn keeping(was: &[Item], mut now: Vec<Item>, stays: impl Fn(&Item) -> bool) -> Vec<Item> {
    for (at, item) in was.iter().enumerate() {
        if stays(item) && !now.contains(item) {
            let before = was[..at].iter().rev();
            let after = before
                .filter_map(|b| now.iter().position(|i| i == b))
                .next();
            now.insert(after.map_or(0, |after| after + 1), item.clone());
        }
    }
    now
}

//! A photo's file changed on disk by another tool while the loupe holds its decode, as the
//! index's news of it says: a photo stepped past is decoded again when it is shown, the photo
//! shown reloads at the zoom it has, and one with edits not saved asks first in a banner over
//! the loupe (user decision 2026-12-17).
//!
//! Reload decodes the new file and renders the same adjustments over it, while Keep Editing goes
//! on with the old preview until the edit is saved or dropped, and then the photo reloads. A save
//! meanwhile renders the file as it is on disk now, so the banner says that a save applies the
//! edits to the changed file.

use super::Loupe;
use crate::item::Item;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// How many times a photo reloaded, for the export drill, which writes over its photo itself.
#[cfg(feature = "bench")]
pub static RELOADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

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
            .label(
                "The photo changed on disk. Keep Editing goes on with the old preview, while a \
                 save applies the edits to the changed file.",
            )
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
    /// Hear of every photo's change, and the banner's buttons.
    pub(super) fn connect_disk(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        crate::item::follow_all(move |item| {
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

    /// `item` changed: a photo held whose file changed on disk since its decode is decoded again,
    /// at once where it is shown, as [`Self::check_file`] says, and as it is shown otherwise,
    /// unless it holds edits not saved, whose banner asks then.
    fn photo_changed(self: &Rc<Self>, item: &Item) {
        if !self.decodes.stale(item) {
            return;
        }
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
        let kept = self.disk.kept.borrow().as_deref() == Some(&item.rel());
        if kept && !window.edit.unsaved(&item.rel()) {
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

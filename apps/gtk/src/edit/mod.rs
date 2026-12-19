//! Editing: the Edit pane for the loupe's photo, and the edits the session holds.
//!
//! Each photo's adjustments live in memory with their undo and redo (`history.rs`) until they are
//! saved to a new folder or written over the original (`save.rs`), so nothing records a slider
//! and a saved photo never reopens with its sliders. The pane (`pane.rs`, its sliders in
//! `sliders.rs`, the curve in `curve.rs` and the histogram in `histogram.rs`) edits the loupe's
//! photo, whose preview renders each change (`loupe/preview.rs`). A preset is named adjustments
//! in the config (`presets.rs`).

mod curve;
mod export;
mod histogram;
mod history;
mod pane;
mod presets;
pub mod save;
mod sliders;

use crate::item::Item;
use crate::loupe::Tool;
use crate::window::Window;
use crate::work::Later;
use adw::prelude::*;
use colibri_core::Kind;
use colibri_core::develop::{self, Histogram, Params};
use gtk::{gio, glib};
use history::History;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// How long after a press ends its step stays open, so a double-click that resets a slider
/// joins the press before it rather than leave its jump as a step of its own.
fn double_click() -> std::time::Duration {
    let ms = gtk::Settings::default().map_or(400, |s| s.gtk_double_click_time());
    std::time::Duration::from_millis(ms.max(0) as u64)
}

/// Read LensFun's database once, on a thread of its own once the main loop is idle, as a library
/// opens, so the first render of the session finds it read and does not wait for it.
fn read_lens_database_ahead() {
    static AHEAD: std::sync::Once = std::sync::Once::new();
    AHEAD.call_once(|| {
        glib::idle_add_local_once(|| {
            let spawned = std::thread::Builder::new()
                .name("colibri-lensfun".to_string())
                .spawn(develop::read_lens_database);
            if let Err(e) = spawned {
                tracing::warn!("Cannot read LensFun's database ahead: {e}");
            }
        });
    });
}

/// What the adjustments of the photo at `rel` start at, its baseline, by its kind.
fn baseline(rel: &str) -> Params {
    Params::baseline(Kind::of(Path::new(rel)).unwrap_or(Kind::Image))
}

pub struct Edit {
    /// The pane: the controls, or a status page while the loupe is not in front.
    pub root: gtk::Stack,
    pane: Rc<pane::Pane>,
    /// Every photo edited this session, by its path in the library.
    edits: RefCell<HashMap<String, History>>,
    /// The loupe's photo, which the pane edits.
    item: RefCell<Option<Item>>,
    /// Whether the loupe's RAW is being developed, which the pane says while it has no photo.
    developing: Cell<bool>,
    /// What Copy Edits took, for Paste Edits, and the kind of photo it was taken from.
    clipboard: RefCell<Option<(Params, Kind)>>,
    /// The step's end waiting out a double-click (`end_step_soon`).
    ending: Later,
    /// The folder last picked and saved to, which the save dialogs offer before `edited`.
    pub(crate) folder: RefCell<Option<PathBuf>>,
    window: RefCell<Weak<Window>>,
}

impl Edit {
    pub fn new() -> Rc<Edit> {
        let pane = pane::Pane::new();
        let none = adw::StatusPage::builder()
            .icon_name("document-edit-symbolic")
            .title("No Photo to Edit")
            .description("A photo opened in the loupe is edited here, videos aside")
            .build();
        none.add_css_class("compact");
        let video = adw::StatusPage::builder()
            .icon_name("video-x-generic-symbolic")
            .title("Videos Are Not Edited")
            .description("Videos are played beside the photos and never changed")
            .build();
        video.add_css_class("compact");
        let developing = adw::StatusPage::builder()
            .title("Developing the RAW")
            .description("Its development is what the editor works on and a save renders")
            .build();
        developing.set_paintable(Some(&adw::SpinnerPaintable::new(Some(&developing))));
        developing.add_css_class("compact");
        let root = gtk::Stack::new();
        root.add_named(&none, Some("none"));
        root.add_named(&video, Some("video"));
        root.add_named(&developing, Some("developing"));
        root.add_named(&pane.root, Some("photo"));
        let edit = Rc::new(Edit {
            root,
            pane,
            edits: RefCell::default(),
            item: RefCell::default(),
            developing: Cell::new(false),
            clipboard: RefCell::default(),
            ending: Later::default(),
            folder: RefCell::default(),
            window: RefCell::default(),
        });
        edit.pane.attach(&edit);
        edit
    }

    pub fn attach(&self, window: &Rc<Window>) {
        self.window.replace(Rc::downgrade(window));
        self.fill_presets();
        // Escape hands the keyboard back to the photo, as `D` took it from there.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(window);
        keys.connect_key_pressed(move |_, key, _, _| {
            let loupe = weak.upgrade().and_then(|w| w.loupe());
            match loupe.filter(|_| key == gtk::gdk::Key::Escape) {
                Some(loupe) if loupe.page.is_mapped() => {
                    loupe.page.grab_focus();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.root.add_controller(keys);
    }

    pub(crate) fn window(&self) -> Option<Rc<Window>> {
        self.window.borrow().upgrade()
    }

    /// The photo the pane edits.
    pub fn item(&self) -> Option<Item> {
        self.item.borrow().clone()
    }

    /// The adjustments of the photo at `rel`, its baseline for one not edited.
    pub fn params(&self, rel: &str) -> Params {
        let edits = self.edits.borrow();
        edits
            .get(rel)
            .map(|h| h.params().clone())
            .unwrap_or_else(|| baseline(rel))
    }

    /// Whether the photo at `rel` holds edits, adjustments other than its baseline.
    pub fn is_edited(&self, rel: &str) -> bool {
        self.params(rel) != baseline(rel)
    }

    /// The kind of the photo the pane edits, whose baseline its resets put back.
    pub fn kind(&self) -> Kind {
        self.item().map_or(Kind::Image, |item| item.photo().kind)
    }

    /// The adjustments of the photo the pane edits, the identity without one.
    fn item_params(&self) -> Params {
        (self.item()).map_or_else(Params::default, |item| self.params(&item.rel()))
    }

    /// Whether the photo at `rel` holds edits not saved as they stand, which its cell marks.
    pub fn unsaved(&self, rel: &str) -> bool {
        self.edits.borrow().get(rel).is_some_and(History::unsaved)
    }

    /// Whether the photo the pane edits has a step to undo and one to redo.
    pub fn can(&self) -> (bool, bool) {
        let rel = self.item().map(|item| item.rel()).unwrap_or_default();
        (self.edits.borrow().get(&rel)).map_or((false, false), History::can)
    }

    /// How many photos hold edits not saved as they stand.
    pub fn unsaved_count(&self) -> usize {
        self.edits.borrow().values().filter(|h| h.unsaved()).count()
    }

    /// Whether the pane is in front in the sidebar, where its histogram wants renders.
    pub fn is_open(&self) -> bool {
        let window = self.window();
        window.is_some_and(|w| w.panes.visible_child_name().as_deref() == Some("edit"))
            && self.item.borrow().is_some()
    }

    /// Bring the pane to the front of the sidebar, the sidebar shown.
    pub fn present(&self) {
        if let Some(window) = self.window() {
            crate::fade::show(&window);
            window.show_sidebar();
            window.panes.set_visible_child_name("edit");
            self.root.child_focus(gtk::DirectionType::TabForward);
        }
    }

    /// Edit `item`, the loupe's photo, or nothing with `None`.
    pub fn show(&self, item: Option<Item>) {
        if *self.item.borrow() == item {
            return;
        }
        self.end_step();
        let idle = if self.developing.get() {
            "developing"
        } else {
            "none"
        };
        self.root
            .set_visible_child_name(if item.is_some() { "photo" } else { idle });
        self.item.replace(item);
        self.sync_actions();
        self.pane.set_histogram(None);
        self.pane.forget_lens_profile();
        self.refresh();
        if let Some(loupe) = self.window().and_then(|w| w.loupe()) {
            loupe.rerender();
        }
    }

    /// Say that videos are not edited in place of the pane while the loupe plays one, with no
    /// photo to edit.
    pub fn set_video(&self, video: bool) {
        if self.item.borrow().is_none() {
            let idle = if self.developing.get() {
                "developing"
            } else {
                "none"
            };
            self.root
                .set_visible_child_name(if video { "video" } else { idle });
        }
    }

    /// Say that the loupe's RAW is being developed in place of the pane, while it has no photo to
    /// edit, or that it has none once that is done.
    pub fn set_developing(&self, developing: bool) {
        self.developing.set(developing);
        if self.item.borrow().is_none() {
            self.root
                .set_visible_child_name(if developing { "developing" } else { "none" });
        }
    }

    /// Offer Overwrite only while the pane edits a photo in a format colibri writes, as it acts
    /// on that one, and say in its place that a RAW is never overwritten. Save As follows the photos in front (`Window::sync_front`). Once a library is
    /// open, which syncs these, LensFun's database is read ahead too.
    pub fn sync_actions(&self) {
        let Some(window) = self.window() else {
            return;
        };
        let item = self.item();
        let library = window.library();
        if library.is_some() {
            read_lens_database_ahead();
        }
        let unoffered = library.as_ref().and_then(|l| l.unoffered("win.overwrite"));
        let overwritable = unoffered.is_none()
            && (item.as_ref()).is_some_and(|i| save::format_of(i.rel().as_ref()).is_some());
        self.pane.set_overwritable(overwritable, unoffered);
        let raw = (item.as_ref()).is_some_and(|i| i.photo().kind == Kind::Raw);
        self.pane.show_raw(raw);
        let action = window.window.lookup_action("overwrite");
        if let Some(action) = action.and_downcast::<gio::SimpleAction>() {
            action.set_enabled(overwritable);
        }
    }

    /// Set the pane's controls to the photo's adjustments, writing nothing back.
    fn refresh(&self) {
        self.pane.refresh(&self.item_params());
        self.show_changes();
    }

    /// Show on the pane which looks the photo holds and what each Revert would put back.
    fn show_changes(&self) {
        self.pane.show_changes(&self.item_params());
    }

    /// The loupe's histogram of its latest render.
    pub fn set_histogram(&self, histogram: &Histogram) {
        self.pane.set_histogram(Some(histogram.clone()));
    }

    /// Turn the loupe's split view on or off, as the pane's toggle does.
    fn toggle_split(&self) {
        match self.window().and_then(|w| w.loupe()) {
            Some(loupe) => loupe.toggle_split(),
            None => self.pane.show_split(false),
        }
    }

    /// The loupe's split view went on or off, which the pane's toggle shows.
    pub fn split_changed(&self, on: bool) {
        self.pane.show_split(on);
    }

    /// Whether the pane's split view toggle is on, for the split drill.
    #[cfg(feature = "bench")]
    pub fn split_shown(&self) -> bool {
        self.pane.split_shown()
    }

    /// The loupe took up `tool`, which the pane's toggles show.
    pub fn tool_changed(&self, tool: Tool) {
        self.pane.show_tool(tool);
    }

    /// Move the pane's slider of `step` to `value`, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn slide(&self, step: &str, value: f64) {
        self.pane.slide(step, value);
    }

    /// The loupe's `[` or `]` sized new discs to `radius`, which the pane's slider shows.
    pub fn radius_changed(&self, radius: f32) {
        self.pane.show_radius(radius);
    }

    /// Change the photo's adjustments as part of the step under way for `step`, else as a new
    /// one, the pane's controls set to them and the loupe rendering them.
    pub fn change(&self, step: &'static str, change: impl FnOnce(&mut Params)) {
        if let Some(item) = self.item() {
            self.change_item(&item, step, change);
            self.refresh();
        }
    }

    /// [`Self::change`] from the pane's own control, which already shows the change.
    fn change_from_pane(&self, step: &'static str, change: impl FnOnce(&mut Params)) {
        if let Some(item) = self.item() {
            self.change_item(&item, step, change);
            self.show_changes();
        }
    }

    /// Change `item`'s adjustments, its grid cell's badge and the loupe following.
    fn change_item(&self, item: &Item, step: &'static str, change: impl FnOnce(&mut Params)) {
        let changed = {
            let mut edits = self.edits.borrow_mut();
            let history = (edits.entry(item.rel()))
                .or_insert_with(|| History::starting(baseline(&item.rel())));
            history.change(step, change)
        };
        if changed {
            self.edited(item);
        }
    }

    /// `item`'s adjustments changed: mark its cell, render it if the loupe shows it and offer
    /// Undo and Redo as its history now allows.
    fn edited(&self, item: &Item) {
        item.set_edited(self.unsaved(&item.rel()));
        let Some(window) = self.window() else {
            return;
        };
        if let Some(loupe) = window.loupe().filter(|l| l.item().as_ref() == Some(item)) {
            loupe.changed();
            loupe.edits_settled();
        }
        window.sync_front();
    }

    /// End the step under way, so the next change is a step of its own.
    pub fn end_step(&self) {
        self.ending.cancel();
        if let Some(rel) = self.item().map(|item| item.rel())
            && let Some(history) = self.edits.borrow_mut().get_mut(&rel)
        {
            history.end_step();
        }
    }

    /// End the step once a double-click would have come, as a press on the pane ends.
    fn end_step_soon(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.ending.after(double_click(), move || {
            if let Some(edit) = weak.upgrade() {
                edit.end_step();
            }
        });
    }

    /// Keep the step open, as a second press of a double-click begins.
    fn hold_step(&self) {
        self.ending.cancel();
    }

    pub fn undo(&self) {
        self.step_history(History::undo);
    }

    pub fn redo(&self) {
        self.step_history(History::redo);
    }

    fn step_history(&self, step: fn(&mut History) -> bool) {
        self.hold_step();
        let Some(item) = self.item() else {
            return;
        };
        let stepped = (self.edits.borrow_mut().get_mut(&item.rel())).is_some_and(step);
        if stepped {
            self.edited(&item);
            self.refresh();
        }
    }

    /// Put every adjustment of the photo back to its baseline, as one step.
    pub fn reset_all(&self) {
        let base = Params::baseline(self.kind());
        self.change("reset", |p| *p = base);
        self.end_step();
    }

    /// The automatic exposure or white balance for the photo, from its preview.
    fn auto(&self, white_balance: bool) {
        let input = self.window().and_then(|w| w.loupe()?.pixels());
        let Some(input) = input else {
            return;
        };
        let step = if white_balance {
            "auto-wb"
        } else {
            "auto-exposure"
        };
        self.change(step, |p| {
            *p = match white_balance {
                true => develop::auto_white_balance(&input, p),
                false => develop::auto_exposure(&input, p),
            }
        });
        self.end_step();
    }

    /// Copy `item`'s adjustments, leaving its spots and geometry, for Paste Edits.
    pub fn copy(&self, item: &Item) {
        let kind = item.photo().kind;
        (self.clipboard).replace(Some((self.params(&item.rel()).portable(), kind)));
        if let Some(window) = self.window() {
            window.toast("Copied the edits");
            window.sync_front();
        }
    }

    /// Whether Copy Edits took something for Paste Edits.
    pub fn copied(&self) -> bool {
        self.clipboard.borrow().is_some()
    }

    /// Lay the copied adjustments onto `items`, each keeping its own spots and geometry, as a
    /// step of each. What differs from the baseline of the photo they were copied from is what
    /// lands over each photo's own, so an untouched RAW's contrast neither reaches a JPEG nor
    /// leaves a RAW that a JPEG's edits are pasted onto.
    pub fn paste(&self, items: &[Item]) {
        let Some((settings, from)) = self.clipboard.borrow().clone() else {
            return;
        };
        // Video and HEIF wait for decoders of their own.
        let items: Vec<Item> = (items.iter())
            .filter(|i| colibri_core::decode::decodes(i.rel().as_ref()))
            .cloned()
            .collect();
        self.apply(
            &items,
            |item| settings.rebased(from, item.photo().kind),
            "paste",
        );
        if let (Some(window), n @ 2..) = (self.window(), items.len()) {
            window.toast(&format!("Pasted the edits onto {n} photos"));
        }
    }

    /// Lay what `settings` gives each of `items` onto it as a step of its own.
    fn apply(&self, items: &[Item], settings: impl Fn(&Item) -> Params, step: &'static str) {
        for item in items {
            let own = self.params(&item.rel());
            self.change_item(item, step, |p| *p = history::onto(&settings(item), &own));
            if let Some(history) = self.edits.borrow_mut().get_mut(&item.rel()) {
                history.end_step();
            }
        }
        self.refresh();
    }

    /// Note that `rel` was saved with `params`, so it holds nothing unsaved until it changes.
    pub fn saved(&self, item: &Item, params: &Params) {
        if let Some(history) = self.edits.borrow_mut().get_mut(&item.rel()) {
            history.saved(params);
        }
        item.set_edited(self.unsaved(&item.rel()));
        self.settled(item);
    }

    /// Tell the loupe showing `item` that its edits may no longer be unsaved, for a preview Keep
    /// Editing kept.
    fn settled(&self, item: &Item) {
        let loupe = self.window().and_then(|w| w.loupe());
        if let Some(loupe) = loupe.filter(|l| l.item().as_ref() == Some(item)) {
            loupe.edits_settled();
        }
    }

    /// Drop `item`'s edits, as once they are written into it.
    pub fn forget(&self, item: &Item) {
        self.edits.borrow_mut().remove(&item.rel());
        item.set_edited(false);
        if self.item().as_ref() == Some(item) {
            self.refresh();
        }
        self.settled(item);
        if let Some(window) = self.window() {
            window.sync_front();
        }
    }

    /// Drop the edits of the photos at `rels`, gone from the library.
    pub fn gone(&self, rels: &[String]) {
        let mut edits = self.edits.borrow_mut();
        for rel in rels {
            edits.remove(rel);
        }
    }

    /// Keep the edits of the photos `moves` renames, each `(from, to)`, under their new names,
    /// all taken out first so a swap's two photos keep their own.
    pub fn renamed(&self, moves: &[(String, String)]) {
        {
            let mut edits = self.edits.borrow_mut();
            let moved: Vec<(String, History)> = (moves.iter())
                .filter_map(|(from, to)| Some((to.clone(), edits.remove(from)?)))
                .collect();
            edits.extend(moved);
        }
        // A render in flight under the loupe's photo's old name is dropped as it lands, so it is
        // asked again under the new one.
        if let Some(loupe) = self.window().and_then(|w| w.loupe())
            && (loupe.item()).is_some_and(|item| moves.iter().any(|(_, to)| *to == item.rel()))
        {
            loupe.rerender();
        }
    }

    /// Drop every edit, as the library they were made in goes.
    pub fn discard_all(&self) {
        self.edits.borrow_mut().clear();
        let items = self
            .window()
            .and_then(|w| w.grid())
            .map(|g| g.items().collect::<Vec<_>>());
        for item in items.unwrap_or_default() {
            item.set_edited(false);
        }
        self.refresh();
        if let Some(loupe) = self.window().and_then(|w| w.loupe()) {
            loupe.edits_settled();
        }
    }

    /// List the config's presets in the pane.
    pub fn fill_presets(&self) {
        if let Some(window) = self.window() {
            let names = window
                .shell
                .config
                .borrow()
                .presets
                .keys()
                .cloned()
                .collect();
            self.pane.fill_presets(names);
        }
    }

    /// Lay the built-in look `index` onto the photo as one step, in place of the looks it holds,
    /// or take it off again where the photo holds it.
    fn apply_look(&self, index: usize) {
        let Some(item) = self.item().filter(|_| index < develop::looks().len()) else {
            return;
        };
        self.hold_step();
        self.edits
            .borrow_mut()
            .entry(item.rel())
            .or_insert_with(|| History::starting(baseline(&item.rel())))
            .look(index);
        self.edited(&item);
        self.refresh();
    }

    /// The loupe found `profile`, the name of the photo's lens in LensFun, or none.
    pub fn set_lens_profile(&self, profile: Option<&str>) {
        self.pane.show_lens_profile(profile);
    }

    /// Lay the preset `name` onto the photo, as one step.
    fn apply_preset(&self, name: &str) {
        let preset =
            (self.window()).and_then(|w| w.shell.config.borrow().presets.get(name).cloned());
        if let (Some(preset), Some(item)) = (preset, self.item()) {
            self.apply(&[item], |_| preset.clone(), "preset");
        }
    }

    /// Ask before `then` drops edits not yet saved, unless there are none.
    pub fn ask_to_discard(self: &Rc<Self>, then: impl Fn() + 'static) {
        let n = self.unsaved_count();
        let Some(window) = self.window().filter(|_| n > 0) else {
            return then();
        };
        let body = match n {
            1 => "One photo has edits that are not saved, and they will be lost".to_string(),
            n => format!("{n} photos have edits that are not saved, and they will be lost"),
        };
        let dialog = adw::AlertDialog::builder()
            .heading("Discard Unsaved Edits?")
            .body(body)
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("discard", "_Discard")]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if response == "discard"
                && let Some(edit) = weak.upgrade()
            {
                edit.discard_all();
                then();
            }
        });
        dialog.present(Some(&window.window));
    }
}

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
use crate::toasts::Toast;
use crate::window::Window;
use adw::prelude::*;
use colibri_core::develop::{self, Histogram, Params};
use gtk::{gio, glib};
use history::History;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// How long after a press ends its step stays open, so a double-click that resets a slider
/// joins the press before it rather than leave its jump as a step of its own.
fn double_click() -> std::time::Duration {
    let ms = gtk::Settings::default().map_or(400, |s| s.gtk_double_click_time());
    std::time::Duration::from_millis(ms.max(0) as u64)
}

pub struct Edit {
    /// The pane: the controls, or a status page while the loupe is not in front.
    pub root: gtk::Stack,
    pane: Rc<pane::Pane>,
    /// Every photo edited this session, by its path in the library.
    edits: RefCell<HashMap<String, History>>,
    /// The loupe's photo, which the pane edits.
    item: RefCell<Option<Item>>,
    /// What Copy Edits took, for Paste Edits.
    clipboard: RefCell<Option<Params>>,
    /// The step's end waiting out a double-click (`end_step_soon`).
    ending: RefCell<Option<glib::SourceId>>,
    /// The folder last saved to, which the save dialogs offer first.
    pub(crate) folder: RefCell<Option<PathBuf>>,
    window: RefCell<Weak<Window>>,
}

impl Edit {
    pub fn new() -> Rc<Edit> {
        let pane = pane::Pane::new();
        let none = adw::StatusPage::builder()
            .icon_name("document-edit-symbolic")
            .title("No Photo to Edit")
            .description("A photo opened in the loupe is edited here, RAW and video aside")
            .build();
        none.add_css_class("compact");
        let video = adw::StatusPage::builder()
            .icon_name("video-x-generic-symbolic")
            .title("Videos Are Not Edited")
            .description("Videos are played beside the photos and never changed")
            .build();
        video.add_css_class("compact");
        let root = gtk::Stack::new();
        root.add_named(&none, Some("none"));
        root.add_named(&video, Some("video"));
        root.add_named(&pane.root, Some("photo"));
        let edit = Rc::new(Edit {
            root,
            pane,
            edits: RefCell::default(),
            item: RefCell::default(),
            clipboard: RefCell::default(),
            ending: RefCell::default(),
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

    /// The adjustments of the photo at `rel`, the identity for one not edited.
    pub fn params(&self, rel: &str) -> Params {
        let edits = self.edits.borrow();
        edits
            .get(rel)
            .map(|h| h.params().clone())
            .unwrap_or_default()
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
        self.root
            .set_visible_child_name(if item.is_some() { "photo" } else { "none" });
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
            self.root
                .set_visible_child_name(if video { "video" } else { "none" });
        }
    }

    /// Offer Overwrite only while the pane edits a photo in a format colibri writes, as it acts
    /// on that one. Save As follows the photos in front (`Window::sync_front`).
    pub fn sync_actions(&self) {
        let Some(window) = self.window() else {
            return;
        };
        let item = self.item();
        let library = window.library();
        let unoffered = library.as_ref().and_then(|l| l.unoffered("win.overwrite"));
        let overwritable = unoffered.is_none()
            && (item.as_ref()).is_some_and(|i| save::format_of(i.rel().as_ref()).is_some());
        self.pane.set_overwritable(overwritable, unoffered);
        let action = window.window.lookup_action("overwrite");
        if let Some(action) = action.and_downcast::<gio::SimpleAction>() {
            action.set_enabled(overwritable);
        }
    }

    /// Set the pane's controls to the photo's adjustments, writing nothing back.
    fn refresh(&self) {
        let rel = self.item().map(|item| item.rel()).unwrap_or_default();
        self.pane.refresh(&self.params(&rel));
        self.show_changes();
    }

    /// Show on the pane which look the photo holds and what each Revert would put back.
    fn show_changes(&self) {
        let rel = self.item().map(|item| item.rel()).unwrap_or_default();
        let look = (self.edits.borrow().get(&rel)).and_then(History::applied_look);
        self.pane.show_changes(&self.params(&rel), look);
    }

    /// The loupe's histogram of its latest render.
    pub fn set_histogram(&self, histogram: &Histogram) {
        self.pane.set_histogram(Some(histogram.clone()));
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
            edits.entry(item.rel()).or_default().change(step, change)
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
        }
        window.sync_front();
    }

    /// End the step under way, so the next change is a step of its own.
    pub fn end_step(&self) {
        if let Some(id) = self.ending.take() {
            id.remove();
        }
        if let Some(rel) = self.item().map(|item| item.rel())
            && let Some(history) = self.edits.borrow_mut().get_mut(&rel)
        {
            history.end_step();
        }
    }

    /// End the step once a double-click would have come, as a press on the pane ends.
    fn end_step_soon(self: &Rc<Self>) {
        self.hold_step();
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(double_click(), move || {
            if let Some(edit) = weak.upgrade() {
                edit.ending.take();
                edit.end_step();
            }
        });
        self.ending.replace(Some(id));
    }

    /// Keep the step open, as a second press of a double-click begins.
    fn hold_step(&self) {
        if let Some(id) = self.ending.take() {
            id.remove();
        }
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

    /// Put every adjustment of the photo back to the identity, as one step.
    pub fn reset_all(&self) {
        self.change("reset", |p| *p = Params::default());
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
        self.clipboard
            .replace(Some(history::portable(&self.params(&item.rel()))));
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
    /// step of each.
    pub fn paste(&self, items: &[Item]) {
        let Some(settings) = self.clipboard.borrow().clone() else {
            return;
        };
        // RAW, video and HEIF wait for decoders of their own.
        let items: Vec<Item> = (items.iter())
            .filter(|i| colibri_core::decode::decodes(i.rel().as_ref()))
            .cloned()
            .collect();
        self.apply(&items, &settings, "paste");
        if let (Some(window), n @ 2..) = (self.window(), items.len()) {
            window.toast(&format!("Pasted the edits onto {n} photos"));
        }
    }

    /// Lay `settings` onto each of `items` as a step of its own.
    fn apply(&self, items: &[Item], settings: &Params, step: &'static str) {
        for item in items {
            let own = self.params(&item.rel());
            self.change_item(item, step, |p| *p = history::onto(settings, &own));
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
    }

    /// Drop `item`'s edits, as once they are written into it.
    pub fn forget(&self, item: &Item) {
        self.edits.borrow_mut().remove(&item.rel());
        item.set_edited(false);
        if self.item().as_ref() == Some(item) {
            self.refresh();
        }
        if let Some(window) = self.window() {
            window.sync_front();
        }
    }

    /// Keep the edits of the photos `moves` renames, each `(from, to)`, under their new names,
    /// all taken out first so a swap's two photos keep their own.
    pub fn renamed(&self, moves: &[(String, String)]) {
        let mut edits = self.edits.borrow_mut();
        let moved: Vec<(String, History)> = (moves.iter())
            .filter_map(|(from, to)| Some((to.clone(), edits.remove(from)?)))
            .collect();
        edits.extend(moved);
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

    /// Lay the built-in look `index` onto the photo as one step, in place of the look laid on
    /// last while nothing else has changed, or take it off again where it is that look.
    fn apply_look(&self, index: usize) {
        let (Some(item), Some((_, look))) = (self.item(), develop::looks().get(index)) else {
            return;
        };
        self.hold_step();
        self.edits
            .borrow_mut()
            .entry(item.rel())
            .or_default()
            .look(index, *look);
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
            self.apply(&[item], &preset, "preset");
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

    /// Say `title` in a toast with Undo running `undo`.
    fn toast_with_undo(&self, title: &str, undo: impl Fn() + 'static) {
        if let Some(window) = self.window() {
            window.toasts.add(Toast::new(title).button("_Undo", undo));
        }
    }
}

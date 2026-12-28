//! The loupe: one photo at a time in a tab of its own, fitted to the window until zoomed, as
//! accent's image tab shows an image, and stepped through the grid's photos with the arrows.
//!
//! The photo is shown by a [`Viewer`] from the loupe's [`Decodes`], its thumbnail blurred in its
//! place until its decode lands, and the photos ahead in the direction it steps decoded ahead so a
//! step lands at once. An edited photo shows as the engine renders its preview
//! (`preview.rs`), and the part in view at full resolution once zoomed past the preview
//! (`part.rs`), with the crop and retouching tools drawn over it (`overlay.rs`, placed by
//! `stage.rs`). `\` shows the original, and `Y` the original and the edit side by side in one
//! photo (`split.rs`). A file another tool changed reloads, or asks first while its edits are
//! not saved (`disk.rs`). A video plays in place of the photo view
//! (`video.rs`).

mod disk;
mod overlay;
mod part;
mod preview;
mod split;
mod stage;
mod video;

pub use disk::keeping;
#[cfg(feature = "bench")]
pub use disk::{HOLD, RELOADS};
pub use overlay::Tool;

use crate::decodes::{Decodes, Shown};
use crate::grid::Grid;
use crate::item::Item;
use crate::viewer::{View, Viewer};
use crate::window::Window;
use crate::{cull, fade, menu};
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;
use violetear_core::Kind;
use violetear_core::decode::Rgba32F;

/// How many photos are decoded ahead in the direction the loupe last stepped, and behind it, so
/// it holds four previews at most, each about 87 MB at 2560 pixels with the linear copy the
/// editor renders from beside its texture.
const AHEAD: u32 = 2;
const BEHIND: u32 = 1;

pub struct Loupe {
    /// The tab's page, which holds the keyboard while the loupe is in front, a plain box around
    /// the photo view's stack, as the photo menu needs a parent that lays it out again
    /// (`menu::popup`).
    pub page: gtk::Box,
    viewer: Rc<Viewer>,
    /// What is decoded, of the photo shown and its neighbours, with their linear previews.
    decodes: Rc<Decodes>,
    /// Says the original is shown, while `\` holds it.
    before_label: gtk::Label,
    overlay: overlay::Overlay,
    preview: preview::Preview,
    split: split::Split,
    disk: disk::Disk,
    /// When `\` was pressed, by the keyboard's clock, and last repeated, and whether the original
    /// showed before, while it is held, and the key it was last pressed on and when, whose release
    /// ends the hold whatever the modifiers let go of first make of it.
    backslash: Cell<Option<(u32, Instant, bool)>>,
    backslash_key: Cell<(u32, u32)>,
    video: Rc<video::Video>,
    /// Where the photo shown last stood in the grid's list, which a step goes on from once a
    /// search or a removal has taken it out.
    at: Cell<u32>,
    /// Whether the last step went on through the grid's list rather than back.
    forward: Cell<bool>,
    window: Weak<Window>,
}

impl Loupe {
    pub fn new(window: &Rc<Window>) -> Rc<Loupe> {
        let decodes = Decodes::new(window);
        decodes.keep_pixels();
        let viewer = Viewer::new(&decodes);
        let page = gtk::Box::builder().focusable(true).build();
        page.append(&viewer.page);
        let before_label = gtk::Label::builder()
            .label("Before")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(12)
            .margin_top(12)
            .visible(false)
            .can_target(false)
            .css_classes(["osd", "violetear-badge", "heading"])
            .build();
        let overlay = overlay::Overlay::new();
        viewer.add_overlay(&overlay.area);
        viewer.add_overlay(&before_label);
        let split = split::Split::new();
        for label in &split.labels {
            viewer.add_overlay(label);
        }
        let disk = disk::Disk::new();
        viewer.add_overlay(&disk.banner);
        let (preview, frames) = preview::Preview::new();
        preview.part.picture.set_content_fit(gtk::ContentFit::Fill);
        viewer.add_on_photo(&preview.part.picture);
        let video = video::Video::new(window);
        viewer.page.add_named(&video.page, Some("video"));
        let loupe = Rc::new(Loupe {
            page,
            viewer,
            decodes,
            before_label,
            overlay,
            preview,
            split,
            disk,
            backslash: Cell::new(None),
            backslash_key: Cell::new((0, 0)),
            video,
            at: Cell::new(0),
            forward: Cell::new(true),
            window: Rc::downgrade(window),
        });
        loupe.connect();
        loupe.hear_renders(frames);
        loupe.connect_overlay();
        loupe.connect_split();
        loupe.connect_disk();
        loupe
    }

    fn connect(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |keys, key, code, state| match weak.upgrade() {
            Some(loupe) => {
                if key == gdk::Key::backslash {
                    (loupe.backslash_key).set((code, keys.current_event_time()));
                }
                match loupe.key(key, state) {
                    true => glib::Propagation::Stop,
                    false => glib::Propagation::Proceed,
                }
            }
            None => glib::Propagation::Proceed,
        });
        let weak = Rc::downgrade(self);
        keys.connect_key_released(move |keys, _, code, _| {
            if let Some(loupe) = weak.upgrade().filter(|l| l.backslash_key.get().0 == code) {
                loupe.release_backslash(keys.current_event_time());
            }
        });
        self.page.add_controller(keys);
        // A click on the photo gives the loupe the keyboard, as a click into accent's document.
        let click = gtk::GestureClick::new();
        let page = self.page.downgrade();
        click.connect_pressed(move |_, _, _, _| {
            if let Some(page) = page.upgrade() {
                page.grab_focus();
            }
        });
        self.page.add_controller(click);
        // A right click opens the photo's menu, which the primary button's pan and tools never
        // hear.
        let page = self.page.downgrade();
        menu::on_right_click(&self.page, move |host, at| {
            if let Some(page) = page.upgrade() {
                page.grab_focus();
                menu::popup(host, &menu::photo_menu(), Some(at));
            }
        });
        let weak = Rc::downgrade(self);
        self.viewer.on_zoom(move |zoom, at| {
            if let Some(loupe) = weak.upgrade() {
                loupe.viewer.set_zoom(zoom, at);
                loupe.redraw_tools();
            }
        });
        // A photo whole, or a RAW's development, is rendered from as it lands.
        let weak = Rc::downgrade(self);
        self.decodes.on_landed(move |rel, whole| {
            if let Some(loupe) = weak.upgrade() {
                loupe.viewer.landed(rel, whole);
                if whole {
                    loupe.landed_more();
                }
            }
        });
        // An edited photo shows its render, and the Edit pane takes the photo once its preview
        // is decoded, which it renders from.
        let weak = Rc::downgrade(self);
        self.viewer
            .on_show_as(move |item, decoded| match weak.upgrade() {
                Some(loupe) => loupe.show_as(item, decoded),
                None => Some(decoded),
            });
        // An edited photo waits for its render instead, so it never shows as it was.
        let window = self.window.clone();
        self.viewer.on_stand_in(move |item| {
            (window.upgrade()).is_some_and(|w| !w.edit.is_edited(&item.rel()))
        });
        let weak = Rc::downgrade(self);
        self.viewer.on_shown(move || {
            let Some(loupe) = weak.upgrade() else {
                return;
            };
            loupe.render();
            loupe.redraw_tools();
            loupe.check_file();
            if let Some(window) = loupe.window.upgrade() {
                window.sync_edit();
            }
        });
        let weak = Rc::downgrade(self);
        self.viewer.on_zoomed(move || {
            let Some(loupe) = weak.upgrade() else {
                return;
            };
            loupe.want_part_soon();
            if let Some(window) = loupe.window.upgrade() {
                window.sync_front();
            }
        });
        let weak = Rc::downgrade(self);
        self.viewer.on_panned(move || {
            if let Some(loupe) = weak.upgrade() {
                loupe.redraw_tools();
                loupe.want_part_soon();
            }
        });
    }

    pub fn item(&self) -> Option<Item> {
        self.viewer.item()
    }

    /// Where the menu Menu or Shift+F10 asks for opens: in the middle of the photo's view.
    pub fn menu_anchor(&self) -> menu::Anchor {
        let middle = (
            f64::from(self.page.width()) / 2.0,
            f64::from(self.page.height()) / 2.0,
        );
        (self.page.clone().upcast(), Some(middle))
    }

    /// The preview of the photo shown in linear light, which the engine renders from and the
    /// automatic fixes read, a RAW's development once it landed.
    pub fn pixels(&self) -> Option<Arc<Rgba32F>> {
        match self.decodes.get(&self.item()?.rel())? {
            Shown::Photo { pixels, .. } => pixels.map(|(pixels, _)| pixels),
            Shown::Failed(_) => None,
        }
    }

    /// Show `item`, fitted, from what is decoded already or once its decode lands, or play it if
    /// it is a video, and decode the photos after it in the grid ahead.
    pub fn show(self: &Rc<Self>, item: &Item) {
        self.forward.set(true);
        self.show_at(item, (None, [None; 2]));
    }

    /// Show `item` as [`Self::show`] does, at `view`'s zoom and centre where it is zoomed.
    fn show_at(self: &Rc<Self>, item: &Item, view: View) {
        self.left_photo();
        // A video elsewhere would be fetched whole, so it shows as its thumbnail.
        let window = self.window.upgrade();
        let local = window.as_ref().and_then(|w| w.library()).and_then(|l| {
            let library = l.local()?;
            Some(library.root().join(item.rel()))
        });
        if let Some(path) = local.filter(|_| item.photo().kind == Kind::Video) {
            self.viewer.hold(item, view);
            self.video.show(&path);
            self.viewer.page.set_visible_child_name("video");
        } else {
            self.video.stop();
            self.viewer.show_at(item, view);
        }
        self.ahead();
    }

    /// Pause the video shown, which a window over the loupe leaves on screen.
    pub fn pause_video(&self) {
        self.video.pause();
    }

    /// Whether a video is shown in place of the photo view.
    fn playing(&self) -> bool {
        self.viewer.page.visible_child_name().as_deref() == Some("video")
    }

    /// Step `by` photos through the grid's list, staying at its ends, keeping the zoom and the
    /// point in the middle of the view, as Lightroom does.
    pub fn step(self: &Rc<Self>, by: i32) {
        let (Some(window), Some(item)) = (self.window.upgrade(), self.item()) else {
            return;
        };
        let Some(grid) = window.grid() else {
            return;
        };
        let (before, after) = self.neighbours(&grid, &item, 1, 1);
        let next = match by < 0 {
            true => before.into_iter().next(),
            false => after.into_iter().next(),
        };
        if let Some(next) = next {
            self.forward.set(by > 0);
            fade::hide(&window);
            self.show_at(&next, self.viewer.view());
            window.loupe_moved();
        }
    }

    /// What a key does in the loupe: the arrows step, Escape leaves a tool or goes back to the
    /// grid, a video's own keys play, seek and turn it up or down (`video::Video::key`), `+`,
    /// `-`, `Ctrl+0` and `Ctrl+1` zoom, `\` shows the original, `Y` the split view, the tool keys
    /// pick a tool, `C` and `N` open compare and survey, and the culling keys cull the photo
    /// shown.
    fn key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> bool {
        use gdk::Key;
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        if !ctrl && self.tool_key(key) {
            return true;
        }
        match key {
            Key::Left | Key::KP_Left => self.step(-1),
            Key::Right | Key::KP_Right => self.step(1),
            Key::Escape => window.back_to_grid(),
            _ if self.playing() && cull::alone(state) && self.video.key(key) => {}
            // Which draws what it changes, so the repeats of a held key draw nothing.
            Key::backslash if !ctrl => {
                self.press_backslash();
                return true;
            }
            Key::y | Key::Y if !ctrl => self.toggle_split(),
            Key::plus | Key::equal | Key::KP_Add => self.step_zoom(false),
            Key::minus | Key::KP_Subtract => self.step_zoom(true),
            Key::_0 | Key::KP_0 if ctrl => self.viewer.ask_zoom(None),
            Key::_1 | Key::KP_1 if ctrl => self.viewer.ask_zoom(Some(1.0)),
            _ if window.view_key(key, state) => {}
            _ => {
                let items: Vec<Item> = self.item().into_iter().collect();
                if !cull::key(&window, &items, key, state) {
                    return false;
                }
                if window.shell.config.borrow().auto_advance {
                    self.step(1);
                }
            }
        }
        self.redraw_tools();
        true
    }

    /// Press `key` alone in the loupe, as `VIOLETEAR_BENCH_CULL` does.
    #[cfg(feature = "bench")]
    pub fn press(self: &Rc<Self>, key: gdk::Key) -> bool {
        self.key(key, gdk::ModifierType::empty())
    }

    /// The photo view, for `VIOLETEAR_BENCH_ZOOM` and `VIOLETEAR_BENCH_LOADING`.
    #[cfg(feature = "bench")]
    pub fn viewer(&self) -> &Rc<Viewer> {
        &self.viewer
    }

    /// What is decoded, for `VIOLETEAR_BENCH_LOADING`.
    #[cfg(feature = "bench")]
    pub fn decodes(&self) -> &Rc<Decodes> {
        &self.decodes
    }

    /// The video's stream as `video::Video::state` gives it, for `VIOLETEAR_BENCH_VIDEO`.
    #[cfg(feature = "bench")]
    pub fn video_state(&self) -> Option<(bool, i64, i64, bool)> {
        self.video.state()
    }

    /// The video's stream, for `VIOLETEAR_BENCH_VIDEO`.
    #[cfg(feature = "bench")]
    pub fn video_stream(&self) -> Option<gtk::MediaStream> {
        self.video.stream()
    }

    /// Why the video's stream failed, for `VIOLETEAR_BENCH_VIDEO`.
    #[cfg(feature = "bench")]
    pub fn video_error(&self) -> Option<String> {
        self.video.error()
    }

    fn step_zoom(&self, out: bool) {
        if let Some(zoom) = self.viewer.stepped(out) {
            self.viewer.set_zoom(Some(zoom), None);
        }
    }

    /// The zoom of the photo shown, `None` within while fitted, and `None` while no photo is.
    pub fn zoom(&self) -> Option<Option<f64>> {
        self.viewer.zoom()
    }

    /// Draw the photo at `zoom`, or fitted with `None`, as `Ctrl+1` and `Ctrl+0` do.
    pub fn set_zoom(&self, zoom: Option<f64>) {
        self.viewer.ask_zoom(zoom);
        self.redraw_tools();
    }

    /// Decode the [`AHEAD`] photos after the one shown in the direction of the last step, then the
    /// one behind it, and let go of the rest, so a turn back drops what lay the other way.
    fn ahead(self: &Rc<Self>) {
        let (Some(window), Some(item)) = (self.window.upgrade(), self.item()) else {
            return;
        };
        let Some(grid) = window.grid() else {
            return;
        };
        let forward = self.forward.get();
        let (before, after) = match forward {
            true => self.neighbours(&grid, &item, BEHIND, AHEAD),
            false => self.neighbours(&grid, &item, AHEAD, BEHIND),
        };
        let (ahead, behind) = match forward {
            true => (after, before),
            false => (before, after),
        };
        // A video is played, never decoded.
        let near: Vec<Item> = (ahead.into_iter().chain(behind))
            .filter(|i| i.photo().kind != Kind::Video)
            .collect();
        let mut keep: HashSet<String> = near.iter().map(Item::rel).collect();
        keep.insert(item.rel());
        self.decodes.keep_only(&keep);
        for item in &near {
            self.decodes.decode(item, self.viewer.edge());
        }
    }

    /// Up to `before` photos before `item` in the grid's list and `after` after it, nearest
    /// first, from where it stands, or from where it stood once the grid has let go of it, the end
    /// where that lists fewer now.
    fn neighbours(
        &self,
        grid: &Grid,
        item: &Item,
        before: u32,
        after: u32,
    ) -> (Vec<Item>, Vec<Item>) {
        let (back, on) = match grid.store.find(item) {
            Some(at) => {
                self.at.set(at);
                (at, at + 1)
            }
            None => {
                let at = self.at.get().min(grid.store.n_items());
                (at, at)
            }
        };
        let item = |at: u32| grid.store.item(at).and_downcast::<Item>();
        (
            (1..=before)
                .filter_map(|k| back.checked_sub(k))
                .filter_map(item)
                .collect(),
            (on..on + after).filter_map(item).collect(),
        )
    }

    /// The grid lists `new` in place of `old`. Where the photo shown is not among them, note where
    /// the photo after it stands now, or the end of those before it, which a step goes on from.
    pub fn relisted(&self, old: &[Item], new: &[Item]) {
        let Some(item) = self.item().filter(|item| !new.contains(item)) else {
            return;
        };
        let at = old.iter().position(|i| *i == item);
        let at = at.unwrap_or(self.at.get() as usize).min(old.len());
        let places: HashMap<&Item, usize> = new.iter().enumerate().map(|(n, i)| (i, n)).collect();
        let place = |item: &Item| places.get(item).copied();
        let next = (old[at..].iter().find_map(place))
            .or_else(|| Some(old[..at].iter().rev().find_map(place)? + 1));
        // Another folder's list holds none of them, and leaves the place as it was.
        if let Some(next) = next {
            self.at.set(next as u32);
        }
    }

    /// Show the photo after the one shown that `gone` does not hold, or the one before it at the
    /// end, as the one shown went, and answer whether there is one.
    pub(super) fn step_on(self: &Rc<Self>, gone: &HashSet<String>) -> bool {
        let grid = self.window.upgrade().and_then(|w| w.grid());
        let (Some(grid), Some(item)) = (grid, self.item()) else {
            return false;
        };
        let all = grid.store.n_items();
        let (before, after) = self.neighbours(&grid, &item, all, all);
        let next = (after.iter().chain(&before)).find(|i| !gone.contains(&i.rel()));
        if let Some(next) = next {
            self.show(next);
        }
        next.is_some()
    }

    /// Keep what is decoded for the photos `moves` renames, each `(from, to)`, under their new
    /// names, all at once so a swap's two photos keep their own.
    pub fn renamed(&self, moves: &[(String, String)]) {
        self.decodes.renamed(moves);
        self.preview.renamed(moves);
    }

    /// Let go of every decoded photo and the editor's render, as the tab closes.
    pub fn clear(&self) {
        self.video.stop();
        self.decodes.clear();
        self.viewer.clear();
        self.drop_part();
        self.preview.clear();
        self.overlay.tool.set(Tool::None);
        self.overlay.area.set_can_target(false);
        self.set_room(0);
    }

    /// Decode `rel` again, as after it was written over, showing it anew if it is shown.
    pub fn forget(self: &Rc<Self>, rel: &str) {
        self.decodes.forget(rel);
        if let Some(item) = self.item().filter(|i| i.rel() == rel) {
            self.preview.clear();
            self.show(&item);
        }
    }
}

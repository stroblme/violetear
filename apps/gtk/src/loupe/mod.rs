//! The loupe: one photo at a time in a tab of its own, fitted to the window until zoomed, as
//! accent's image tab shows an image, and stepped through the grid's photos with the arrows.
//!
//! A photo is decoded on a worker at the monitor's size (`decode::decode_scaled`), converted for
//! the screen and shown as a `GdkMemoryTexture`, its neighbours decoded ahead so a step lands at
//! once. A zoom counts the file's own pixels, 100 % being one of them to one of the display's, and
//! a zoom past what the preview holds decodes the photo whole. A file the core cannot decode shows
//! as GDK reads it, else as its thumbnail, else as a status page saying so.
//!
//! An edited photo shows as the engine renders its preview (`preview.rs`), with the crop and
//! retouching tools drawn over it (`overlay.rs`, placed by `stage.rs`), and `\` shows the
//! original.

mod load;
mod overlay;
mod preview;
mod stage;

pub use overlay::Tool;

use crate::grid::Grid;
use crate::item::Item;
use crate::window::Window;
use crate::work::off_thread;
use crate::zoom::{self, clamp_scale, stepped_zoom};
use crate::{cull, fade};
use adw::prelude::*;
use colibri_core::decode::{self, Rgba32F};
use gtk::{gdk, glib};
use load::{full_size, load, texture, upright};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

/// A photo as the loupe holds it.
#[derive(Clone)]
enum Shown {
    Photo {
        texture: gdk::Texture,
        /// The photo's upright size in its file, which a zoom counts in.
        full: (i32, i32),
        /// Whether decoding it whole would give more pixels than `texture` has.
        more: bool,
        /// The preview in linear light, which the editor renders from, `None` for a file only GDK
        /// or the thumbnail cache could show.
        pixels: Option<Arc<Rgba32F>>,
    },
    Failed(String),
}

pub struct Loupe {
    /// The tab's page, which holds the keyboard while the loupe is in front.
    pub page: gtk::Stack,
    scroller: gtk::ScrolledWindow,
    picture: gtk::Picture,
    failed: adw::StatusPage,
    /// Says the original is shown, while `\` holds it.
    before_label: gtk::Label,
    overlay: overlay::Overlay,
    preview: preview::Preview,
    root: PathBuf,
    item: RefCell<Option<Item>>,
    /// Where the photo shown last stood in the grid's list, which a step goes on from once a
    /// search or a removal has taken it out.
    at: Cell<u32>,
    /// The zoom asked for, `None` while fitted.
    zoom: Cell<Option<f64>>,
    /// What is decoded, of the photo shown and its neighbours, by path.
    decoded: RefCell<Vec<(String, Shown)>>,
    /// The paths whose decode is on its way.
    asked: RefCell<HashSet<String>>,
    window: Weak<Window>,
}

impl Loupe {
    pub fn new(window: &Rc<Window>, root: &Path) -> Rc<Loupe> {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        let scroller = gtk::ScrolledWindow::builder().child(&picture).build();
        let failed = adw::StatusPage::builder()
            .icon_name("image-missing-symbolic")
            .title("Can’t Show This Photo Yet")
            .build();
        let before_label = gtk::Label::builder()
            .label("Before")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(12)
            .margin_top(12)
            .visible(false)
            .can_target(false)
            .css_classes(["osd", "colibri-badge", "heading"])
            .build();
        let overlay = overlay::Overlay::new();
        // The tools draw over the scroller rather than inside it, so a zoomed photo never makes
        // their drawing as large as itself.
        let stage = gtk::Overlay::builder().child(&scroller).build();
        stage.add_overlay(&overlay.area);
        stage.add_overlay(&before_label);
        let page = gtk::Stack::builder().focusable(true).build();
        page.add_named(&stage, Some("photo"));
        page.add_named(&failed, Some("failed"));
        let (preview, frames) = preview::Preview::new();
        let loupe = Rc::new(Loupe {
            page,
            scroller,
            picture,
            failed,
            before_label,
            overlay,
            preview,
            root: root.to_path_buf(),
            item: RefCell::default(),
            at: Cell::new(0),
            zoom: Cell::new(None),
            decoded: RefCell::default(),
            asked: RefCell::default(),
            window: Rc::downgrade(window),
        });
        loupe.connect(&stage);
        loupe.hear_renders(frames);
        loupe.connect_overlay();
        loupe
    }

    fn connect(self: &Rc<Self>, stage: &gtk::Overlay) {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(loupe) if loupe.key(key, state) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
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
        // Over the whole stage, so a wheel over the space around a fitted photo zooms too, and so
        // does one over a tool's drawing. The stage is the scroller's size and place.
        let (weak, pointer) = (Rc::downgrade(self), zoom::track_pointer(stage));
        zoom::zoom_on_wheel(stage, move |out| {
            if let Some(loupe) = weak.upgrade() {
                loupe.step_zoom(out, pointer.get());
            }
        });
        let (from, to) = (Rc::downgrade(self), Rc::downgrade(self));
        zoom::zoom_on_pinch(
            stage,
            move || from.upgrade().and_then(|l| l.zoom_now()).unwrap_or(1.0),
            move |zoom, at| {
                if let Some(loupe) = to.upgrade() {
                    loupe.set_zoom(Some(zoom), Some(at));
                }
            },
        );
        self.drag_to_pan();
    }

    /// A press and drag moves a zoomed photo under the pointer. A touchscreen's drag is the
    /// scroller's own already.
    fn drag_to_pan(&self) {
        let drag = gtk::GestureDrag::new();
        let start = Rc::new(Cell::new((0.0, 0.0)));
        let (began, scroller) = (start.clone(), self.scroller.clone());
        drag.connect_drag_begin(move |gesture, _, _| {
            let source = gesture.current_event_device().map(|d| d.source());
            if source == Some(gdk::InputSource::Touchscreen) {
                gesture.set_state(gtk::EventSequenceState::Denied);
                return;
            }
            began.set((
                scroller.hadjustment().value(),
                scroller.vadjustment().value(),
            ));
        });
        let scroller = self.scroller.clone();
        drag.connect_drag_update(move |_, dx, dy| {
            let (x, y) = start.get();
            scroller.hadjustment().set_value(x - dx);
            scroller.vadjustment().set_value(y - dy);
        });
        self.scroller.add_controller(drag);
    }

    pub fn item(&self) -> Option<Item> {
        self.item.borrow().clone()
    }

    /// The preview of the photo shown in linear light, which the engine renders from and the
    /// automatic fixes read.
    pub fn pixels(&self) -> Option<Arc<Rgba32F>> {
        match self.decoded(&self.item()?.rel())? {
            Shown::Photo { pixels, .. } => pixels,
            Shown::Failed(_) => None,
        }
    }

    /// Show `item`, fitted, from what is decoded already or once its decode lands, and decode its
    /// neighbours in the grid ahead.
    pub fn show(self: &Rc<Self>, item: &Item) {
        let rel = item.rel();
        self.item.replace(Some(item.clone()));
        self.zoom.set(None);
        self.left_photo();
        match self.decoded(&rel) {
            Some(shown) => self.display(&shown),
            None => {
                self.picture.set_paintable(None::<&gdk::Paintable>);
                self.page.set_visible_child_name("photo");
                self.decode(item);
            }
        }
        self.ahead();
    }

    /// Step `by` photos through the grid's list, staying at its ends.
    pub fn step(self: &Rc<Self>, by: i32) {
        let (Some(window), Some(item)) = (self.window.upgrade(), self.item()) else {
            return;
        };
        let Some(grid) = window.grid() else {
            return;
        };
        let (before, after) = self.neighbours(&grid, &item);
        let next = match by < 0 {
            true => before,
            false => after,
        };
        if let Some(next) = next {
            fade::hide(&window);
            self.show(&next);
            window.loupe_moved();
        }
    }

    /// What a key does in the loupe: the arrows step, Escape leaves a tool or goes back to the
    /// grid, `+`, `-`, `Ctrl+0` and `Ctrl+1` zoom, `\` shows the original, the tool keys pick a
    /// tool, and the culling keys cull the photo shown.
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
            Key::backslash if !ctrl => self.toggle_before(),
            Key::plus | Key::equal | Key::KP_Add => self.step_zoom(false, None),
            Key::minus | Key::KP_Subtract => self.step_zoom(true, None),
            Key::_0 | Key::KP_0 if ctrl => self.set_zoom(None, None),
            Key::_1 | Key::KP_1 if ctrl => self.set_zoom(Some(1.0), None),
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
        true
    }

    /// Press `key` alone in the loupe, as `COLIBRI_BENCH_CULL` does.
    #[cfg(feature = "bench")]
    pub fn press(self: &Rc<Self>, key: gdk::Key) -> bool {
        self.key(key, gdk::ModifierType::empty())
    }

    /// Show `shown`, fitted, and ask for its render where the editor wants one.
    fn display(self: &Rc<Self>, shown: &Shown) {
        match shown {
            Shown::Photo { .. } => {
                self.page.set_visible_child_name("photo");
                self.render();
                self.set_zoom(None, None);
            }
            Shown::Failed(why) => {
                self.failed.set_description(Some(why));
                self.page.set_visible_child_name("failed");
            }
        }
        // The Edit pane takes the photo once its preview is decoded, which it renders from.
        if let Some(window) = self.window.upgrade() {
            window.sync_edit();
        }
    }

    fn decoded(&self, rel: &str) -> Option<Shown> {
        let decoded = self.decoded.borrow();
        decoded
            .iter()
            .find(|(r, _)| r == rel)
            .map(|(_, s)| s.clone())
    }

    /// Decode `item` on a worker, and show it if it is still the one shown when that lands.
    fn decode(self: &Rc<Self>, item: &Item) {
        let rel = item.rel();
        if !self.asked.borrow_mut().insert(rel.clone()) {
            return;
        }
        let (path, edge) = (self.root.join(&rel), self.edge());
        let file = upright(&item.photo().exif);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let loaded = off_thread("loupe", move || load(&path, edge)).await;
            let Some(loupe) = weak.upgrade() else {
                return;
            };
            loupe.asked.borrow_mut().remove(&rel);
            let shown = match loaded {
                Some(Ok((texture, pixels))) => {
                    let own = (texture.width(), texture.height());
                    let full = match pixels {
                        Some(_) => full_size(own, edge, file),
                        None => own,
                    };
                    Shown::Photo {
                        texture,
                        full,
                        more: pixels.is_some() && full.0 > own.0,
                        pixels,
                    }
                }
                Some(Err(why)) => Shown::Failed(why),
                None => Shown::Failed("Its decoder stopped".to_string()),
            };
            loupe.keep(&rel, shown.clone());
            if loupe.item().is_some_and(|i| i.rel() == rel) {
                loupe.display(&shown);
            }
        });
    }

    /// Hold `shown` for `rel`, in place of what was held for it.
    fn keep(&self, rel: &str, shown: Shown) {
        let mut decoded = self.decoded.borrow_mut();
        decoded.retain(|(r, _)| r != rel);
        decoded.push((rel.to_string(), shown));
    }

    /// Decode the photos either side of the one shown, and let go of the rest.
    fn ahead(self: &Rc<Self>) {
        let (Some(window), Some(item)) = (self.window.upgrade(), self.item()) else {
            return;
        };
        let Some(grid) = window.grid() else {
            return;
        };
        let (before, after) = self.neighbours(&grid, &item);
        let near: Vec<Item> = [before, after].into_iter().flatten().collect();
        let mut keep: HashSet<String> = near.iter().map(Item::rel).collect();
        keep.insert(item.rel());
        self.decoded
            .borrow_mut()
            .retain(|(rel, _)| keep.contains(rel));
        for item in near.iter().filter(|i| self.decoded(&i.rel()).is_none()) {
            self.decode(item);
        }
    }

    /// The photos before and after `item` in the grid's list, from where it stands, or from where
    /// it stood once the grid has let go of it.
    fn neighbours(&self, grid: &Grid, item: &Item) -> (Option<Item>, Option<Item>) {
        let (before, after) = match grid.store.find(item) {
            Some(at) => {
                self.at.set(at);
                (at.checked_sub(1), at + 1)
            }
            None => (self.at.get().checked_sub(1), self.at.get()),
        };
        let item = |at: u32| grid.store.item(at).and_downcast::<Item>();
        (before.and_then(item), item(after))
    }

    /// Keep what is decoded for the photos `moves` renames, each `(from, to)`, under their new
    /// names, all at once so a swap's two photos keep their own.
    pub fn renamed(&self, moves: &[(String, String)]) {
        for (rel, _) in self.decoded.borrow_mut().iter_mut() {
            if let Some((_, to)) = moves.iter().find(|(from, _)| from == rel) {
                rel.clone_from(to);
            }
        }
        self.preview.renamed(moves);
    }

    /// Let go of every decoded photo and the editor's render, as the tab closes.
    pub fn clear(&self) {
        self.decoded.borrow_mut().clear();
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.item.take();
        self.preview.clear();
        self.overlay.tool.set(Tool::None);
        self.overlay.area.set_can_target(false);
        self.picture.set_margin_start(0);
        self.picture.set_margin_end(0);
        self.picture.set_margin_top(0);
        self.picture.set_margin_bottom(0);
    }

    /// Decode `rel` again, as after it was written over, showing it anew if it is shown.
    pub fn forget(self: &Rc<Self>, rel: &str) {
        self.decoded.borrow_mut().retain(|(r, _)| r != rel);
        self.preview.clear();
        if let Some(item) = self.item().filter(|i| i.rel() == rel) {
            self.show(&item);
        }
    }

    /// The longest side a preview is decoded at: the monitor's, in its pixels.
    fn edge(&self) -> u32 {
        let monitor = (self.page.native())
            .and_then(|n| n.surface())
            .and_then(|s| self.page.display().monitor_at_surface(&s));
        let side = monitor.map_or(2560, |m| m.geometry().width().max(m.geometry().height()));
        (side * self.page.scale_factor().max(1)) as u32
    }

    /// The zoom the photo is drawn at: the one asked for, or the one fitting it gave.
    fn zoom_now(&self) -> Option<f64> {
        if let Some(zoom) = self.zoom.get() {
            return Some(zoom);
        }
        let (texture, full, _) = self.view()?;
        let (tw, th) = (f64::from(texture.width()), f64::from(texture.height()));
        let (pw, ph) = (
            f64::from(self.picture.width()),
            f64::from(self.picture.height()),
        );
        let fitted = (pw / tw).min(ph / th).min(1.0);
        Some(tw * fitted * f64::from(self.picture.scale_factor()) / f64::from(full.0.max(1)))
    }

    fn step_zoom(self: &Rc<Self>, out: bool, at: Option<(f64, f64)>) {
        if let Some(zoom) = self.zoom_now() {
            self.set_zoom(Some(stepped_zoom(zoom, out)), at);
        }
    }

    /// Draw what [`Self::view`] gives at `zoom`, or fitted with `None`, keeping what is under
    /// `at`, or the middle of the view, where it is. A zoom past the preview's pixels decodes the
    /// photo whole.
    fn set_zoom(self: &Rc<Self>, zoom: Option<f64>, at: Option<(f64, f64)>) {
        // Only while a tool draws, as each redraw of it repaints the photo under it.
        if self.overlay.tool.get() != Tool::None {
            self.overlay.area.queue_draw();
        }
        let Some((texture, full, more)) = self.view() else {
            self.picture.set_paintable(None::<&gdk::Paintable>);
            return;
        };
        if self.picture.paintable().as_ref() != Some(texture.upcast_ref()) {
            self.picture.set_paintable(Some(&texture));
        }
        let zoom = zoom.map(clamp_scale);
        self.zoom.set(zoom);
        let Some(zoom) = zoom else {
            self.picture.set_content_fit(gtk::ContentFit::ScaleDown);
            self.picture.set_halign(gtk::Align::Fill);
            self.picture.set_valign(gtk::Align::Fill);
            self.picture.set_size_request(-1, -1);
            return;
        };
        let scale = f64::from(self.picture.scale_factor());
        let side = |n: i32| (f64::from(n) * zoom / scale).round() as i32;
        let size = (side(full.0), side(full.1));
        self.picture.set_content_fit(gtk::ContentFit::Fill);
        self.picture.set_halign(gtk::Align::Center);
        self.picture.set_valign(gtk::Align::Center);
        self.picture.set_size_request(size.0, size.1);
        let middle = (
            f64::from(self.scroller.width()) / 2.0,
            f64::from(self.scroller.height()) / 2.0,
        );
        zoom::keep_under(&self.scroller, size, at.unwrap_or(middle));
        if more && f64::from(full.0) * zoom > f64::from(texture.width()) {
            self.decode_whole();
        }
    }

    /// Decode the photo shown whole, for a zoom past its preview, and swap it in where it lands.
    fn decode_whole(self: &Rc<Self>) {
        let Some(item) = self.item() else {
            return;
        };
        let rel = item.rel();
        if !self.asked.borrow_mut().insert(rel.clone()) {
            return;
        }
        // Held as it was asked for, so a second zoom meanwhile asks nothing more.
        if let Some(Shown::Photo {
            texture,
            full,
            pixels,
            ..
        }) = self.decoded(&rel)
        {
            self.keep(
                &rel,
                Shown::Photo {
                    texture,
                    full,
                    more: false,
                    pixels,
                },
            );
        }
        let path = self.root.join(&rel);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let whole =
                off_thread("loupe", move || decode::decode(&path).map(|d| texture(&d))).await;
            let Some(loupe) = weak.upgrade() else {
                return;
            };
            loupe.asked.borrow_mut().remove(&rel);
            let (Some(Ok(texture)), Some(Shown::Photo { full, pixels, .. })) =
                (whole, loupe.decoded(&rel))
            else {
                return;
            };
            loupe.keep(
                &rel,
                Shown::Photo {
                    texture,
                    full,
                    more: false,
                    pixels,
                },
            );
            // An edited photo keeps its render, which the whole decode is not.
            if loupe.item().is_some_and(|i| i.rel() == rel) {
                loupe.paint();
            }
        });
    }
}

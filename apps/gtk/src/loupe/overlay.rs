//! The tools drawn over the loupe's photo: the crop with its handles and thirds, the straighten
//! line, and the heal, clone and red-eye discs, each placed by click and moved by drag.
//!
//! Every point is the engine's own, so nothing here is in screen pixels once a drag ends. The
//! crop is normalised to the turned frame, which the crop tool shows uncropped, where a warp
//! leaves the largest rectangle inside the photo (`crop::region`). Discs sit on the photo as it
//! was shot, normalised to its width and height with radii in its short edge, and reach the screen
//! through the lens correction and `geometry::from_source`.

use super::Loupe;
use super::stage::{Grab, MIN_CROP, Stage, cursor, levelling, stroke};
use crate::decodes::Shown;
use gtk::prelude::*;
use gtk::{cairo, gdk};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use violetear_core::develop::{Disc, LensCorrection, Params, Spot, SpotKind, crop};

/// What a drag on the photo does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    None,
    /// The crop's rectangle, and a Ctrl+drag that straightens.
    Crop,
    /// A line drawn along what should be level or upright.
    Level,
    Heal,
    Clone,
    RedEye,
}

impl Tool {
    /// Whether the photo shows uncropped under the tool, so the crop is seen whole.
    pub fn uncropped(self) -> bool {
        matches!(self, Tool::Crop | Tool::Level)
    }

    pub(super) fn spots(self) -> Option<SpotKind> {
        match self {
            Tool::Heal => Some(SpotKind::Heal),
            Tool::Clone => Some(SpotKind::Clone),
            _ => None,
        }
    }
}

/// Two points of the area, from one to the other.
type Span = ((f64, f64), (f64, f64));

/// The radii a disc may have, in the photo's short edge.
const RADII: (f32, f32) = (0.005, 0.25);

pub(super) struct Overlay {
    pub area: gtk::DrawingArea,
    pub tool: Cell<Tool>,
    grab: Cell<Option<Grab>>,
    /// Where the drag under way began and where it is now, in the area's pixels.
    drag: Cell<Option<Span>>,
    /// The adjustments as the drag began.
    began: RefCell<Params>,
    /// The pointer over the area, where a disc would go.
    pointer: Cell<Option<(f64, f64)>>,
    /// The spot or red-eye disc picked, by its place in its list.
    selected: Cell<Option<usize>>,
    /// The radius a new disc gets, in the photo's short edge.
    pub radius: Cell<f32>,
    /// The crop's width over its height in the output's pixels, held either way round as the
    /// crop stands, `None` while free.
    pub aspect: Cell<Option<f32>>,
}

impl Overlay {
    pub(super) fn new() -> Overlay {
        let area = gtk::DrawingArea::builder()
            .can_target(false)
            .hexpand(true)
            .vexpand(true)
            .build();
        Overlay {
            area,
            tool: Cell::new(Tool::None),
            grab: Cell::new(None),
            drag: Cell::new(None),
            began: RefCell::default(),
            pointer: Cell::new(None),
            selected: Cell::new(None),
            radius: Cell::new(0.03),
            aspect: Cell::new(None),
        }
    }

    pub(super) fn left_photo(&self) {
        self.selected.set(None);
        self.grab.set(None);
        self.drag.set(None);
    }
}

impl Loupe {
    pub(super) fn connect_overlay(self: &Rc<Self>) {
        let area = &self.overlay.area;
        let weak = Rc::downgrade(self);
        area.set_draw_func(move |_, cr, _, _| {
            if let Some(loupe) = weak.upgrade() {
                loupe.draw(cr);
            }
        });
        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, x, y| {
            let ctrl = (gesture.current_event_state()).contains(gdk::ModifierType::CONTROL_MASK);
            match weak.upgrade().and_then(|loupe| loupe.grab((x, y), ctrl)) {
                Some(()) => gesture.set_state(gtk::EventSequenceState::Claimed),
                None => gesture.set_state(gtk::EventSequenceState::Denied),
            };
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(loupe) = weak.upgrade() {
                loupe.dragged(dx, dy);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(loupe) = weak.upgrade() {
                loupe.dropped();
            }
        });
        area.add_controller(drag);
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(loupe) = weak.upgrade() {
                loupe.hover(Some((x, y)));
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(loupe) = weak.upgrade() {
                loupe.hover(None);
            }
        });
        area.add_controller(motion);
    }

    pub fn tool(&self) -> Tool {
        self.overlay.tool.get()
    }

    /// Leave `room` pixels around the photo.
    pub(super) fn set_room(&self, room: i32) {
        let picture = self.viewer.picture();
        picture.set_margin_start(room);
        picture.set_margin_end(room);
        picture.set_margin_top(room);
        picture.set_margin_bottom(room);
    }

    /// Draw the tools again, while one is up, and the split view's divider while it is on, as
    /// each redraw repaints the photo under them.
    pub(super) fn redraw_tools(&self) {
        self.sync_split();
        if self.overlay.tool.get() != Tool::None || self.split_on() {
            self.overlay.area.queue_draw();
        }
    }

    /// Take up `tool`, the area taking the pointer from the photo while one is up, and render
    /// the photo as the tool shows it.
    pub fn set_tool(self: &Rc<Self>, tool: Tool) {
        if self.overlay.tool.replace(tool) == tool {
            return;
        }
        self.overlay.left_photo();
        self.overlay.area.set_can_target(tool != Tool::None);
        // Room around an uncropped photo, so the crop's handles at its edges can be taken.
        self.set_room(if tool.uncropped() { 24 } else { 0 });
        let cursor = match tool {
            Tool::None | Tool::Crop => None,
            _ => Some("crosshair"),
        };
        self.overlay.area.set_cursor_from_name(cursor);
        self.overlay.area.queue_draw();
        if let Some(window) = self.window.upgrade() {
            window.edit.tool_changed(tool);
        }
        self.changed();
    }

    /// The tool keys: `R` crops, `Q` heals, Escape and Enter put a tool down, Delete removes
    /// the disc picked and stays the tool's with none picked, so it never trashes the photo under
    /// a tool, `[` and `]` size the discs, and `D` shows the edit pane.
    pub(super) fn tool_key(self: &Rc<Self>, key: gdk::Key) -> bool {
        use gdk::Key;
        let tool = self.overlay.tool.get();
        let toggle = |on: Tool| if tool == on { Tool::None } else { on };
        // A photo the engine cannot read has nothing for a tool to work on.
        if matches!(key, Key::r | Key::R | Key::q | Key::Q) && self.pixels().is_none() {
            return false;
        }
        match key {
            Key::r | Key::R => self.set_tool(toggle(Tool::Crop)),
            Key::q | Key::Q => self.set_tool(match tool {
                Tool::Heal | Tool::Clone => Tool::None,
                _ => Tool::Heal,
            }),
            Key::Escape if tool != Tool::None => self.set_tool(Tool::None),
            Key::Return | Key::KP_Enter if tool.uncropped() => self.set_tool(Tool::None),
            Key::Delete | Key::BackSpace | Key::KP_Delete => {
                return self.remove_picked() || tool != Tool::None;
            }
            Key::bracketleft => return self.resize(0.8),
            Key::bracketright => return self.resize(1.25),
            Key::d | Key::D => match self.window.upgrade() {
                Some(window) => window.edit.present(),
                None => return false,
            },
            _ => return false,
        }
        true
    }

    /// Remove the disc picked, answering whether there was one.
    fn remove_picked(self: &Rc<Self>) -> bool {
        let (tool, Some(index)) = (self.overlay.tool.get(), self.overlay.selected.take()) else {
            return false;
        };
        self.edit("remove", |p| match tool {
            Tool::RedEye if index < p.retouch.red_eye.len() => {
                p.retouch.red_eye.remove(index);
            }
            Tool::Heal | Tool::Clone if index < p.retouch.spots.len() => {
                p.retouch.spots.remove(index);
            }
            _ => {}
        });
        self.end_edit();
        true
    }

    /// Scale the radius new discs get, and the picked disc's, by `by`.
    fn resize(self: &Rc<Self>, by: f32) -> bool {
        let tool = self.overlay.tool.get();
        if tool.spots().is_none() && tool != Tool::RedEye {
            return false;
        }
        let radius = (self.overlay.radius.get() * by).clamp(RADII.0, RADII.1);
        self.overlay.radius.set(radius);
        if let Some(window) = self.window.upgrade() {
            window.edit.radius_changed(radius);
        }
        if let Some(index) = self.overlay.selected.get() {
            self.edit("disc-size", |p| {
                let disc = match tool {
                    Tool::RedEye => p.retouch.red_eye.get_mut(index),
                    _ => p.retouch.spots.get_mut(index).map(|s| &mut s.dst),
                };
                if let Some(disc) = disc {
                    disc.radius = (disc.radius * by).clamp(RADII.0, RADII.1);
                }
            });
        }
        self.overlay.area.queue_draw();
        true
    }

    /// Change the photo's adjustments through the edit pane, as one step with others of `step`.
    fn edit(&self, step: &'static str, change: impl FnOnce(&mut Params)) {
        if let Some(window) = self.window.upgrade() {
            window.edit.change(step, change);
        }
    }

    fn end_edit(&self) {
        if let Some(window) = self.window.upgrade() {
            window.edit.end_step();
        }
    }

    fn params(&self) -> Params {
        let rel = self.item().map(|item| item.rel()).unwrap_or_default();
        (self.window.upgrade()).map_or_else(Params::default, |w| w.edit.params(&rel))
    }

    /// The size of the preview the engine renders from, which normalised points are taken in.
    fn source_size(&self) -> Option<(u32, u32)> {
        self.pixels().map(|p| (p.width, p.height))
    }

    /// Give new discs `radius`, in the photo's short edge.
    pub fn set_radius(&self, radius: f32) {
        self.overlay.radius.set(radius.clamp(RADII.0, RADII.1));
        self.overlay.area.queue_draw();
    }

    /// Hold the crop to `aspect`, a width over a height and 0 for the photo's own, and fit the
    /// crop to it, or with `None` let it be dragged freely.
    pub fn set_aspect(self: &Rc<Self>, aspect: Option<f32>) {
        let (Some(aspect), Some(size)) = (aspect, self.source_size()) else {
            self.overlay.aspect.set(None);
            return;
        };
        let geometry = self.params().geometry;
        let crop = crop::fitted(size, &geometry, aspect);
        // Held as fitted, which turned it to the photo's own orientation.
        let held = crop::ratio(size, &geometry, crop);
        self.overlay.aspect.set(Some(held));
        self.edit("aspect", |p| p.geometry.crop = Some(crop));
        self.end_edit();
    }

    /// Where the photo lies in the area, as `[x, y, width, height]` in its pixels.
    pub(super) fn image_rect(&self) -> Option<[f64; 4]> {
        let Some(Shown::Photo { texture, .. }) = self.viewer.shown() else {
            return None;
        };
        let b = self.viewer.picture().compute_bounds(&self.overlay.area)?;
        let (x, y, pw, ph) = (
            f64::from(b.x()),
            f64::from(b.y()),
            f64::from(b.width()),
            f64::from(b.height()),
        );
        if self.viewer.zoomed() {
            return Some([x, y, pw, ph]);
        }
        // Fitted as `ContentFit::ScaleDown` fits, never past the texture's own size.
        let (tw, th) = (f64::from(texture.width()), f64::from(texture.height()));
        let s = (pw / tw).min(ph / th).min(1.0);
        let (w, h) = (tw * s, th * s);
        Some([x + (pw - w) / 2.0, y + (ph - h) / 2.0, w, h])
    }

    /// Where the drawing goes: the photo's place in the area, the preview's size, and the lens
    /// correction and the geometry of what is shown.
    fn stage(&self) -> Option<Stage> {
        let (width, height) = self.source_size()?;
        Some(Stage {
            rect: self.image_rect()?,
            size: (width, height),
            lens: LensCorrection::new(
                &self.params().lens,
                self.lens_profile().as_ref(),
                width,
                height,
            ),
            geometry: self.shown_geometry(),
        })
    }

    /// Take hold of what is under `at` as a drag begins, placing a disc where there is none.
    fn grab(self: &Rc<Self>, at: (f64, f64), ctrl: bool) -> Option<()> {
        let stage = self.stage()?;
        let params = self.params();
        let tool = self.overlay.tool.get();
        // A drag is a step of its own, even begun as a slider's step waits out a double-click.
        self.end_edit();
        let grab = match tool {
            Tool::None => return None,
            Tool::Level => Grab::Level,
            Tool::Crop if ctrl => Grab::Level,
            Tool::Crop => {
                let from = stage.crop(&params.geometry);
                let edges = stage.crop_edges(from, at, self.overlay.aspect.get().is_some())?;
                Grab::Crop { edges, from }
            }
            Tool::Heal | Tool::Clone | Tool::RedEye => {
                let point = stage.area_to_source(at)?;
                match stage.disc_at(&params, tool, at) {
                    Some(grab) => grab,
                    None => self.place(tool, point)?,
                }
            }
        };
        self.overlay.selected.set(match grab {
            Grab::Spot { index, .. } | Grab::RedEye { index, .. } => Some(index),
            _ => None,
        });
        self.overlay.grab.set(Some(grab));
        self.overlay.drag.set(Some((at, at)));
        // With the disc a press placed.
        self.overlay.began.replace(self.params());
        self.overlay.area.queue_draw();
        Some(())
    }

    /// Place a new disc at the source's `point`, a spot's source beside it, and hold the source,
    /// so the drag that goes on picks where the spot paints from, in the same step.
    fn place(self: &Rc<Self>, tool: Tool, point: [f32; 2]) -> Option<Grab> {
        let (w, h) = self.source_size()?;
        let radius = self.overlay.radius.get();
        let params = self.params();
        // A first disc fades out over a feather, which a hard edge would show.
        let feather = match params.retouch.feather {
            0.0 => 0.01,
            f => f,
        };
        let disc = Disc {
            centre: point,
            radius,
        };
        let grab = match tool.spots() {
            Some(kind) => {
                let across = 2.5 * radius * w.min(h) as f32 / w as f32;
                let x = match point[0] + across < 0.95 {
                    true => point[0] + across,
                    false => point[0] - across,
                };
                let spot = Spot {
                    kind,
                    dst: disc,
                    src: [x, point[1]],
                };
                let index = params.retouch.spots.len();
                self.edit("disc", |p| {
                    p.retouch.spots.push(spot);
                    p.retouch.feather = feather;
                });
                Grab::Spot {
                    index,
                    src: true,
                    off: [0.0, 0.0],
                }
            }
            None => {
                let index = params.retouch.red_eye.len();
                self.edit("disc", |p| {
                    p.retouch.red_eye.push(disc);
                    p.retouch.feather = feather;
                });
                Grab::RedEye {
                    index,
                    off: [0.0, 0.0],
                }
            }
        };
        Some(grab)
    }

    fn dragged(self: &Rc<Self>, dx: f64, dy: f64) {
        let (Some(grab), Some((start, _))) = (self.overlay.grab.get(), self.overlay.drag.get())
        else {
            return;
        };
        let now = (start.0 + dx, start.1 + dy);
        self.overlay.drag.set(Some((start, now)));
        let Some(stage) = self.stage() else {
            return;
        };
        let began = self.overlay.began.borrow().clone();
        match grab {
            Grab::Crop { edges, from } => {
                let crop = stage.dragged(from, edges, (dx, dy), self.overlay.aspect.get());
                // Back where it was, which a photo without a crop has none for.
                let crop = match crop == from {
                    true => began.geometry.crop,
                    false => Some(crop),
                };
                self.edit("crop", |p| p.geometry.crop = crop);
            }
            // Back where it was, which its way over the screen would miss by a rounding.
            Grab::Spot { .. } | Grab::RedEye { .. } if now == start => {
                self.edit("disc", |p| p.retouch = began.retouch);
            }
            Grab::Spot { index, src, off } => {
                let Some([x, y]) = stage.area_to_source(now) else {
                    return;
                };
                let centre = [x + off[0], y + off[1]];
                self.edit("disc", |p| {
                    if let Some(spot) = p.retouch.spots.get_mut(index) {
                        match src {
                            true => spot.src = centre,
                            false => spot.dst.centre = centre,
                        }
                    }
                });
            }
            Grab::RedEye { index, off } => {
                let Some([x, y]) = stage.area_to_source(now) else {
                    return;
                };
                self.edit("disc", |p| {
                    if let Some(disc) = p.retouch.red_eye.get_mut(index) {
                        disc.centre = [x + off[0], y + off[1]];
                    }
                });
            }
            Grab::Level => self.overlay.area.queue_draw(),
        }
    }

    /// End the drag, a level line turning into the straighten that makes it level.
    fn dropped(self: &Rc<Self>) {
        let grab = self.overlay.grab.take();
        let drag = self.overlay.drag.take();
        if let (Some(Grab::Level), Some((a, b))) = (grab, drag) {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            if dx.hypot(dy) > MIN_CROP {
                let tilt = levelling(dx, dy);
                self.edit("geometry.straighten", |p| {
                    p.geometry.straighten = (p.geometry.straighten - tilt).clamp(-45.0, 45.0);
                });
            }
        }
        self.end_edit();
        self.overlay.area.queue_draw();
    }

    /// Drag the tool up through each of `by`, the area's pixels in all from `at`, a point of the
    /// photo shown normalised, or from the crop's bottom right corner without one, as the pointer
    /// would, for `VIOLETEAR_BENCH_EDIT`.
    #[cfg(feature = "bench")]
    pub fn drag_tool(self: &Rc<Self>, at: Option<[f64; 2]>, by: &[(f64, f64)]) -> bool {
        let Some(stage) = self.stage() else {
            return false;
        };
        let [x, y, w, h] = stage.rect;
        let from = match at {
            Some([u, v]) => (x + u * w, y + v * h),
            None => {
                let [_, _, right, bottom] = stage.crop_box(stage.crop(&self.params().geometry));
                (right, bottom)
            }
        };
        if self.grab(from, false).is_none() {
            return false;
        }
        for &(dx, dy) in by {
            self.dragged(dx, dy);
        }
        self.dropped();
        true
    }

    /// Follow the pointer, for the disc a click would place and the cursor over a handle.
    fn hover(&self, at: Option<(f64, f64)>) {
        self.overlay.pointer.set(at);
        let tool = self.overlay.tool.get();
        if tool == Tool::Crop
            && let (Some(at), Some(stage)) = (at, self.stage())
        {
            let crop = stage.crop(&self.params().geometry);
            let edges = stage.crop_edges(crop, at, self.overlay.aspect.get().is_some());
            self.overlay.area.set_cursor_from_name(edges.map(cursor));
        }
        if tool != Tool::None {
            self.overlay.area.queue_draw();
        }
    }

    fn draw(&self, cr: &cairo::Context) {
        self.draw_split(cr);
        let tool = self.overlay.tool.get();
        if tool == Tool::None || self.preview.before.get() {
            return;
        }
        let Some(stage) = self.stage() else {
            return;
        };
        let params = self.params();
        let accent = adw::StyleManager::default().accent_color_rgba();
        let accent = [accent.red(), accent.green(), accent.blue()].map(f64::from);
        match tool {
            Tool::Crop | Tool::Level => {
                stage.draw_crop(cr, stage.crop(&params.geometry), tool == Tool::Crop);
                if let (Some(Grab::Level), Some((a, b))) =
                    (self.overlay.grab.get(), self.overlay.drag.get())
                {
                    cr.move_to(a.0, a.1);
                    cr.line_to(b.0, b.1);
                    stroke(cr, 1.5, Some(accent));
                }
            }
            _ => {
                let selected = self.overlay.selected.get();
                if tool == Tool::RedEye {
                    for (i, disc) in params.retouch.red_eye.iter().enumerate() {
                        let pick = (selected == Some(i)).then_some(accent);
                        stage.draw_disc(cr, disc.centre, disc.radius, pick, false);
                    }
                } else {
                    for (i, spot) in params.retouch.spots.iter().enumerate() {
                        let pick = (selected == Some(i)).then_some(accent);
                        stage.draw_spot(cr, spot, pick);
                    }
                }
                // The disc a click would place, while nothing is held.
                if let (Some(at), None) = (self.overlay.pointer.get(), self.overlay.grab.get())
                    && let Some(point) = stage.area_to_source(at)
                {
                    cr.set_dash(&[3.0, 3.0], 0.0);
                    stage.draw_disc(cr, point, self.overlay.radius.get(), None, true);
                    cr.set_dash(&[], 0.0);
                }
            }
        }
    }
}

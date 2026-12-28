//! Before and after in one photo: the original left of a vertical divider and the edit right of
//! it, sharing the zoom and the pan, as Lightroom's split view shows them. `Y` or the header's
//! Before and After turns it on and off, and the divider stays where it was dragged while it is on.
//!
//! The render thread lays the two together in each render (`preview.rs`, `part.rs`), the
//! original through the edit's geometry and its correction of the lens's distortion alone, so both
//! halves line up everywhere, and the divider is drawn over the photo with the tools
//! (`overlay.rs`).

use super::Loupe;
use super::stage::stroke;
use gtk::prelude::*;
use gtk::{cairo, graphene};
use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;
use violetear_core::Kind;
use violetear_core::develop::{Lens, Params};

/// How near the divider a press takes it, in pixels either side.
const GRIP: f64 = 16.0;

pub(super) struct Split {
    on: Cell<bool>,
    /// Where the divider stands, as a fraction of the photo's width.
    at: Cell<f64>,
    /// Where a drag of the divider began, as `at`.
    from: Cell<Option<f64>>,
    /// "Before" and "After" in the view's bottom corners.
    pub(super) labels: [gtk::Label; 2],
}

impl Split {
    pub(super) fn new() -> Split {
        let label = |text: &str, align: gtk::Align| {
            gtk::Label::builder()
                .label(text)
                .halign(align)
                .valign(gtk::Align::End)
                .margin_start(12)
                .margin_end(12)
                .margin_bottom(12)
                .visible(false)
                .can_target(false)
                .css_classes(["osd", "violetear-badge", "heading"])
                .build()
        };
        Split {
            on: Cell::new(false),
            at: Cell::new(0.5),
            from: Cell::new(None),
            labels: [
                label("Before", gtk::Align::Start),
                label("After", gtk::Align::End),
            ],
        }
    }
}

/// What the original side shows of a photo of `kind` edited with `params`: its baseline with what
/// of the edit moves the photo's content, its geometry and the lens's distortion.
pub(super) fn original(params: &Params, kind: Kind) -> Params {
    Params {
        geometry: params.geometry,
        lens: Lens {
            tca: false,
            vignetting: false,
            manual_vignetting: 0.0,
            ..params.lens
        },
        ..Params::baseline(kind)
    }
}

/// `after`'s pixels, rows of `width` in 8-bit RGBA, with `before`'s left of the column `x`.
pub(super) fn splice(after: &mut [u8], before: &[u8], width: u32, x: f64) {
    let row = 4 * width as usize;
    let cut = 4 * x.clamp(0.0, f64::from(width)) as usize;
    for (after, before) in after.chunks_mut(row).zip(before.chunks(row)) {
        after[..cut].copy_from_slice(&before[..cut]);
    }
}

impl Loupe {
    /// Turn the split view on or off, as `Y` and the header's Before and After do, on only while
    /// the photo differs from its baseline, as there is nothing to compare otherwise.
    pub fn toggle_split(self: &Rc<Self>) {
        if !self.split.on.get() && !self.differs() {
            return;
        }
        self.split.on.set(!self.split.on.get());
        if let Some(window) = self.window.upgrade() {
            window.sync_front();
        }
        self.overlay.area.queue_draw();
        self.changed();
    }

    /// Whether the split view is on.
    pub fn split_on(&self) -> bool {
        self.split.on.get()
    }

    /// Whether the photo's edits differ from its baseline, so it has a before and an after.
    pub fn differs(&self) -> bool {
        let (Some(window), Some(item)) = (self.window.upgrade(), self.item()) else {
            return false;
        };
        window.edit.params(&item.rel()) != Params::baseline(item.photo().kind)
    }

    /// Where the divider stands, as a fraction of the photo's width, while the split view shows:
    /// on, with the photo edited and its edit shown.
    pub(super) fn split(&self) -> Option<f64> {
        let (_, params) = self.adjustments()?;
        let kind = self.item()?.photo().kind;
        let shows = self.split.on.get() && !self.preview.before.get();
        (shows && params != Params::baseline(kind)).then(|| self.split.at.get())
    }

    /// Show the labels while the split view shows.
    pub(super) fn sync_split(&self) {
        let shows = self.split().is_some();
        for label in &self.split.labels {
            label.set_visible(shows);
        }
    }

    /// The divider's place across the tools' area and the photo's place in it, while it shows.
    fn divider(&self) -> Option<(f64, [f64; 4])> {
        let at = self.split()?;
        let rect = self.image_rect()?;
        Some((rect[0] + at * rect[2], rect))
    }

    /// Draw the divider down the part of the photo in view, a white line with a dark edge and a
    /// knob in its middle.
    pub(super) fn draw_split(&self, cr: &cairo::Context) {
        let Some((x, [_, y, _, h])) = self.divider() else {
            return;
        };
        let area = f64::from(self.overlay.area.height());
        let (top, bottom) = (y.max(0.0), (y + h).min(area));
        cr.move_to(x, top);
        cr.line_to(x, bottom);
        stroke(cr, 2.0, None);
        let middle = (top + bottom) / 2.0;
        cr.arc(x, middle, 12.0, 0.0, 2.0 * PI);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.6);
        let _ = cr.fill_preserve();
        stroke(cr, 2.0, None);
        // Two chevrons, which say it moves either way.
        for side in [-1.0, 1.0] {
            cr.move_to(x + side * 3.0, middle - 4.0);
            cr.line_to(x + side * 7.0, middle);
            cr.line_to(x + side * 3.0, middle + 4.0);
        }
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.set_line_width(1.5);
        let _ = cr.stroke();
    }

    /// A press near the divider drags it, and the pointer over it shows that it does, while the
    /// pan and the tools keep every other press.
    pub(super) fn connect_split(self: &Rc<Self>) {
        let drag = gtk::GestureDrag::new();
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, x, y| {
            let loupe = weak.upgrade();
            let grip = loupe.as_ref().and_then(|l| l.near_divider((x, y)));
            match (loupe, grip) {
                (Some(loupe), Some(_)) => {
                    loupe.split.from.set(Some(loupe.split.at.get()));
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
                _ => {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                }
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, _| {
            if let Some(loupe) = weak.upgrade() {
                loupe.drag_divider(dx);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(loupe) = weak.upgrade() {
                loupe.split.from.set(None);
            }
        });
        self.page.add_controller(drag);
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(loupe) = weak.upgrade() {
                let near = loupe.near_divider((x, y)).is_some() || loupe.split.from.get().is_some();
                loupe
                    .page
                    .set_cursor_from_name(near.then_some("col-resize"));
            }
        });
        self.page.add_controller(motion);
    }

    /// The photo's width in the tools' area, where `at`, a point of the loupe's page, lies within
    /// reach of the divider.
    fn near_divider(&self, (x, y): (f64, f64)) -> Option<f64> {
        let point = graphene::Point::new(x as f32, y as f32);
        let at = self.page.compute_point(&self.overlay.area, &point)?;
        let (divider, rect) = self.divider()?;
        let inside = (rect[1]..=rect[1] + rect[3]).contains(&f64::from(at.y()));
        ((f64::from(at.x()) - divider).abs() <= GRIP && inside).then_some(rect[2])
    }

    /// Move the divider by `dx` pixels from where its drag began, within the photo.
    fn drag_divider(self: &Rc<Self>, dx: f64) {
        let (Some(from), Some((_, rect))) = (self.split.from.get(), self.divider()) else {
            return;
        };
        self.split.at.set((from + dx / rect[2]).clamp(0.0, 1.0));
        self.changed();
    }

    /// Where the divider stands, for the split drill.
    #[cfg(feature = "bench")]
    pub fn split_at(&self) -> f64 {
        self.split.at.get()
    }

    /// The divider's knob in the window's coordinates and the photo's width there, for the split
    /// drill.
    #[cfg(feature = "bench")]
    pub fn divider_point(&self) -> Option<(f64, f64, f64)> {
        let (x, [_, y, _, h]) = self.divider()?;
        let area = &self.overlay.area;
        let middle = (y.max(0.0) + (y + h).min(f64::from(area.height()))) / 2.0;
        let point = graphene::Point::new(x as f32, middle as f32);
        let at = area.compute_point(&area.root()?, &point)?;
        Some((f64::from(at.x()), f64::from(at.y()), self.image_rect()?[2]))
    }

    /// Whether the original shows in place of the edit, for the split drill.
    #[cfg(feature = "bench")]
    pub fn before(&self) -> bool {
        self.preview.before.get()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gtk::gdk;
    use gtk::prelude::*;
    use std::sync::Arc;
    use violetear_core::develop::{Lens, LensInfo, Params, Rgba32F};

    /// A photo of diagonal stripes with the RF 24-105 at 24 mm, an edit that corrects no more than
    /// its distortion, and one that changes the light and the colours too. The original beside
    /// the second is the photo as the first shows it.
    pub fn case() -> (Arc<Rgba32F>, LensInfo, [Params; 2]) {
        let (width, height) = (600, 400);
        let stripe = |i: u32| ((i % width + i / width) / 8 % 2) as f32 * 0.5 + 0.1;
        let photo = Rgba32F {
            width,
            height,
            data: (0..width * height)
                .flat_map(|i| [stripe(i), 0.3, 0.2, 1.0])
                .collect(),
        };
        let lens = LensInfo {
            make: "Canon".into(),
            model: "Canon EOS R6".into(),
            lens: "RF24-105mm F4 L IS USM".into(),
            focal_mm: Some(24.0),
            aperture: Some(4.0),
            ..LensInfo::default()
        };
        let corrected = Lens {
            enabled: true,
            ..Lens::default()
        };
        let distortion = Params {
            lens: Lens {
                tca: false,
                vignetting: false,
                ..corrected
            },
            ..Params::default()
        };
        let edited = Params {
            lens: Lens {
                manual_vignetting: 0.5,
                ..corrected
            },
            exposure: 1.0,
            ..Params::default()
        };
        (Arc::new(photo), lens, [distortion, edited])
    }

    pub fn pixels(texture: &gdk::Texture) -> Vec<u8> {
        let stride = 4 * texture.width() as usize;
        let mut pixels = vec![0; stride * texture.height() as usize];
        texture.download(&mut pixels, stride);
        pixels
    }
}

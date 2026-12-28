//! The part of an edited photo in view, rendered at full resolution once a zoom goes past the
//! preview's pixels, as darktable's full-resolution preview renders it.
//!
//! The photo is decoded whole on a worker the first time, and the render thread holds one
//! pipeline over the part a view needs at the zoom's scale, never more than one of the photo's
//! pixels to one of the screen's ([`Pipeline::part`]). A slider's move keeps that pipeline's
//! stages while the view stays, and a pan or a zoom makes the part anew. Meanwhile the preview
//! shows enlarged under the last part rendered, and a zoom back to the preview lets go of the
//! part's pipeline and of the whole decode.

use super::{Loupe, split};
use crate::decodes::{Shown, srgb_texture};
use crate::work::off_thread;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Instant;
use violetear_core::develop::{
    LensProfile, Params, Pipeline, Rgba32F, geometry, is_grey, scaled_size,
};
use violetear_core::{Kind, color, decode};

/// A part asked for.
pub(super) struct Job {
    rel: String,
    whole: Arc<Rgba32F>,
    /// Whether the photo has no colour, which spares it the lens's colour fringes.
    grey: bool,
    /// The photo's lens in LensFun, as the preview's pipeline found it.
    profile: Option<LensProfile>,
    /// The photo's kind, whose pipeline rolls a RAW's highlights off.
    kind: Kind,
    params: Params,
    scale: f32,
    /// `[x, y, width, height]` of the output at `scale`.
    out: [u32; 4],
    /// The same as fractions of the output, `[left, top, right, bottom]`, where it is drawn.
    part: [f64; 4],
    /// Where a split view's divider stands, as a fraction of the output's width.
    split: Option<f64>,
    seq: u64,
}

pub(super) enum Ask {
    Render(Box<Job>),
    /// Let go of the part's pipeline, as the zoom is back at the preview.
    Drop,
}

/// A part rendered.
pub(super) struct Frame {
    rel: String,
    seq: u64,
    texture: gdk::Texture,
    part: [f64; 4],
    /// How long the engine took, a new part made included.
    ms: f64,
}

/// The part's pipelines on the render thread, the edit's and, for a split view, the original's,
/// with the whole decode they were cut from, held weakly as the preview's is.
pub(super) type Held = Option<(Weak<Rgba32F>, Pipeline, Option<Pipeline>)>;

/// Render `job`, from the pipeline held where it covers the part and its adjustments, else from
/// a new one, the old let go of first so two parts are never held at once.
pub(super) fn render(held: &mut Held, job: Box<Job>) -> Option<Frame> {
    let start = Instant::now();
    let original = job.split.map(|_| split::original(&job.params, job.kind));
    let covers = (held.as_ref()).is_some_and(|(whole, edit, before)| {
        let before = match (before, &original) {
            (Some(before), Some(params)) => before.covers(job.scale, params, job.out),
            (_, None) => true,
            (None, Some(_)) => false,
        };
        whole.as_ptr() == Arc::as_ptr(&job.whole)
            && edit.covers(job.scale, &job.params, job.out)
            && before
    });
    if !covers {
        *held = None;
        let part = |params: &Params| {
            Pipeline::part(
                &job.whole,
                job.grey,
                job.scale,
                job.profile.clone(),
                params,
                job.out,
            )
            .inspect_err(|e| tracing::warn!("Cannot render the part in view: {e}"))
            .ok()
            .map(|part| part.with_raw(job.kind == Kind::Raw))
        };
        let before = match &original {
            Some(params) => Some(part(params)?),
            None => None,
        };
        *held = Some((Arc::downgrade(&job.whole), part(&job.params)?, before));
    }
    let (_, edit, before) = held.as_mut()?;
    let out = edit.render(&job.params);
    let (width, height) = (out.width, out.height);
    let mut bytes = color::to_srgb8(out);
    if let (Some(before), Some(params), Some(at)) = (before, &original, job.split) {
        // The divider's column in the part, from its place in the whole output.
        let [left, _, right, _] = job.part;
        let x = (at - left) / (right - left) * f64::from(width);
        split::splice(
            &mut bytes,
            &color::to_srgb8(before.render(params)),
            width,
            x.round(),
        );
    }
    let texture = srgb_texture(width, height, bytes);
    Some(Frame {
        rel: job.rel,
        seq: job.seq,
        texture,
        part: job.part,
        ms: start.elapsed().as_secs_f64() * 1e3,
    })
}

/// The photo, the adjustments, the scale, the output's part and the split's divider a part was
/// asked with.
type Asked = (String, Params, f32, [u32; 4], Option<f64>);

/// The loupe's side of the part.
#[derive(Default)]
pub(super) struct State {
    /// The photo decoded whole, by its path, once a zoom past the preview asked for it, and
    /// whether it has no colour, which its decode finds once for every part.
    whole: RefCell<Option<(String, Arc<Rgba32F>, bool)>>,
    /// The path of the photo whose whole decode is on its way, or failed.
    decoding: RefCell<Option<String>>,
    /// What the last part was asked with, so the same again asks nothing.
    last: RefCell<Option<Asked>>,
    asked: Cell<u64>,
    /// The number of the part shown, below which none lands, raised to the last asked as the
    /// part is let go of.
    floor: Cell<u64>,
    /// Whether anything is held or shown, which a zoom back to the preview lets go of.
    active: Cell<bool>,
    /// Whether a look at the view is due once the zoom or the pan has been laid out.
    due: Cell<bool>,
    /// The part shown over the preview.
    pub(super) picture: gtk::Picture,
    /// The size of the part shown and what the engine took for it, and how many parts were
    /// shown, for the editing drill.
    #[cfg(feature = "bench")]
    shown: Cell<Option<(i32, i32, f64)>>,
    #[cfg(feature = "bench")]
    count: Cell<u32>,
}

impl State {
    /// Keep the whole decode under its photo's new name.
    pub(super) fn renamed(&self, moves: &[(String, String)]) {
        if let Some((rel, ..)) = self.whole.borrow_mut().as_mut()
            && let Some((_, to)) = moves.iter().find(|(from, _)| from == rel)
        {
            rel.clone_from(to);
        }
        self.last.take();
    }

    /// Let go of the whole decode and what was asked, so a part on its way lands as stale,
    /// answering whether anything was held.
    fn clear(&self) -> bool {
        self.whole.take();
        self.decoding.take();
        self.last.take();
        self.floor.set(self.asked.get());
        self.active.replace(false)
    }
}

impl Loupe {
    /// Look at the view again once the zoom or the pan just made is laid out.
    pub(super) fn want_part_soon(self: &Rc<Self>) {
        let window = self.window.upgrade();
        let Some(clock) = window.and_then(|w| w.window.frame_clock()) else {
            return;
        };
        if self.preview.part.due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        let handler = Rc::new(Cell::new(None));
        let own = handler.clone();
        // Comes after GTK's own, which lays the window out.
        handler.set(Some(clock.connect_layout(move |clock| {
            if let Some(own) = own.take() {
                clock.disconnect(own);
            }
            if let Some(loupe) = weak.upgrade() {
                loupe.preview.part.due.set(false);
                loupe.want_part();
            }
        })));
        clock.request_phase(gdk::FrameClockPhase::LAYOUT);
    }

    /// Ask for the part in view where the zoom has gone past the preview's pixels of an edited
    /// photo, decoding the photo whole first, and let go of the part otherwise.
    pub(super) fn want_part(&self) {
        let Some((rel, params, scale)) = self.part_wanted() else {
            return self.drop_part();
        };
        let state = &self.preview.part;
        state.active.set(true);
        let whole = (state.whole.borrow().as_ref())
            .filter(|(r, ..)| *r == rel)
            .map(|(_, whole, grey)| (whole.clone(), *grey));
        let Some((whole, grey)) = whole else {
            return self.decode_whole(&rel);
        };
        // As right after the crop tool, whose render still shows. The next one asks again.
        if !self.laid_out_for(&params.geometry) {
            return;
        }
        let Some(view) = self.viewer.in_view() else {
            return;
        };
        let (w, h) = scaled_size(whole.width, whole.height, scale);
        let (fw, fh) = geometry::frame_size(w, h, &params.geometry);
        let (fw, fh) = (f64::from(fw), f64::from(fh));
        let [x0, y0] = [view[0] * fw, view[1] * fh].map(|v| v.floor());
        let [x1, y1] = [(view[2] * fw).ceil().min(fw), (view[3] * fh).ceil().min(fh)];
        let out = [x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0)].map(|v| v as u32);
        let split = self.split();
        let asked = Some((rel.clone(), params.clone(), scale, out, split));
        if *state.last.borrow() == asked {
            return;
        }
        state.last.replace(asked);
        let seq = state.asked.get() + 1;
        state.asked.set(seq);
        let kind = self.item().map_or(Kind::Image, |i| i.photo().kind);
        let part = [x0 / fw, y0 / fh, x1 / fw, y1 / fh];
        self.preview.put_part(Ask::Render(Box::new(Job {
            rel,
            whole,
            grey,
            profile: self.lens_profile(),
            kind,
            params,
            scale,
            out,
            part,
            split,
            seq,
        })));
    }

    /// The photo shown, its adjustments and the scale a part of it renders at, where the photo
    /// shows its render (`Loupe::shows_render`), not a RAW's original, and is zoomed past the
    /// preview's pixels: the zoom, never past one of the photo's pixels to one of the screen's.
    fn part_wanted(&self) -> Option<(String, Params, f32)> {
        let (rel, params) = self.adjustments()?;
        let item = self.item()?;
        // A file changed on disk since its preview would cut its part from another photo.
        let stale = self.decodes.stale(&item);
        if !self.shows_render(&item, &params) || self.preview.before.get() || stale {
            return None;
        }
        let zoom = self.viewer.zoom().flatten()?;
        let Some(Shown::Photo { full, .. }) = self.viewer.shown() else {
            return None;
        };
        let rendered = self.preview.rendered.borrow();
        let preview = rendered.as_ref().filter(|r| r.rel == rel)?.texture.width();
        (zoom * f64::from(full.0) > f64::from(preview)).then(|| (rel, params, zoom.min(1.0) as f32))
    }

    /// Decode the photo at `rel` whole on a worker, unless that is on its way or failed, and ask
    /// for its part once it lands.
    fn decode_whole(&self, rel: &str) {
        let state = &self.preview.part;
        if state.decoding.borrow().as_deref() == Some(rel) {
            return;
        }
        let Some(source) = self.window.upgrade().and_then(|w| w.library()) else {
            return;
        };
        state.decoding.replace(Some(rel.to_string()));
        let (window, asked) = (self.window.clone(), rel.to_string());
        glib::spawn_future_local(async move {
            let path = asked.clone();
            let whole = off_thread("decode", move || {
                let file = source.file(&path).ok()?;
                let whole = decode::decode(&file).ok()?.pixels;
                let grey = is_grey(&whole);
                Some((Arc::new(whole), grey))
            })
            .await
            .flatten();
            let Some(loupe) = window.upgrade().and_then(|w| w.loupe()) else {
                return;
            };
            let state = &loupe.preview.part;
            // Let go of meanwhile, or failed, which is not tried again for this photo.
            if state.decoding.borrow().as_deref() != Some(&asked) {
                return;
            }
            let Some((whole, grey)) = whole else {
                return;
            };
            state.decoding.take();
            state.whole.replace(Some((asked, whole, grey)));
            loupe.want_part();
        });
    }

    /// Show `frame` over the preview, if it is of the photo shown, newer than the part shown
    /// and still wanted, so a drag shows each part as it lands, each at its own place.
    pub(super) fn part_landed(&self, frame: Frame) {
        let state = &self.preview.part;
        let current = self.item().is_some_and(|i| i.rel() == frame.rel);
        if !current || frame.seq <= state.floor.get() || self.part_wanted().is_none() {
            return;
        }
        state.floor.set(frame.seq);
        tracing::trace!(ms = frame.ms, "part landed");
        #[cfg(feature = "bench")]
        {
            let (w, h) = (frame.texture.width(), frame.texture.height());
            state.shown.set(Some((w, h, frame.ms)));
            state.count.set(state.count.get() + 1);
        }
        state.picture.set_paintable(Some(&frame.texture));
        self.viewer.place_on_photo(&state.picture, Some(frame.part));
    }

    /// Let go of the part, its pipeline and the whole decode, where anything is held.
    pub(super) fn drop_part(&self) {
        let state = &self.preview.part;
        if !state.clear() {
            return;
        }
        self.viewer.place_on_photo(&state.picture, None);
        state.picture.set_paintable(None::<&gdk::Paintable>);
        self.preview.put_part(Ask::Drop);
    }

    /// The size of the part shown and what the engine took for it, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn part_shown(&self) -> Option<(i32, i32, f64)> {
        self.preview.part.shown.get()
    }

    /// How many parts were shown, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn parts_shown(&self) -> u32 {
        self.preview.part.count.get()
    }

    /// Whether the last part asked for has landed, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn part_settled(&self) -> bool {
        self.preview.part.floor.get() == self.preview.part.asked.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loupe::split::tests::{case, pixels};

    #[test]
    fn the_original_side_of_a_part_is_corrected_for_the_lens_s_distortion() {
        let (whole, lens, [distortion, edited]) = case();
        let pipeline = Pipeline::new((*whole).clone()).with_lens(lens);
        let show = |params: &Params, split| {
            let job = Job {
                rel: String::new(),
                whole: whole.clone(),
                grey: false,
                profile: pipeline.lens_profile().cloned(),
                kind: Kind::Image,
                params: params.clone(),
                scale: 1.0,
                out: [20, 20, 200, 150],
                part: [0.0, 0.0, 1.0, 1.0],
                split,
                seq: 0,
            };
            pixels(&render(&mut None, Box::new(job)).unwrap().texture)
        };
        assert!(show(&edited, Some(1.0)) == show(&distortion, None));
    }
}

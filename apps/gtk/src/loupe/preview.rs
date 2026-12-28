//! The edited preview: the loupe's photo rendered through the engine on a thread of its own as
//! the edit pane moves its sliders.
//!
//! The thread holds one [`Pipeline`] over the preview the loupe decoded for the photo shown, so
//! each stage's output is kept from one render to the next and a slider re-runs only the stages
//! from its own on. The loupe asks by putting its newest adjustments in a slot that holds one,
//! which the thread takes whenever it is free, so a drag that outruns the renders skips to its
//! latest values and never queues stale ones. Each render comes back as a `GdkMemoryTexture` with
//! the histogram of its bytes, and is shown if nothing newer has been shown. The same thread
//! renders the part in view of a zoom past the preview (`part.rs`), from a slot of its own.
//!
//! A RAW always shows as the engine renders its development, which the loupe's store develops
//! once the RAW's embedded picture has landed (`decodes.rs`), the embedded picture standing in
//! meanwhile, since even an untouched RAW is rendered: its baseline holds some contrast, and its
//! pipeline rolls its highlights off a full depth down (user decision 2026-12-19).

use super::{Loupe, part, split};
use crate::decodes::{Shown, srgb_texture};
use crate::item::Item;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use violetear_core::develop::{
    Geometry, Histogram, LensInfo, LensProfile, Params, Pipeline, Rgba32F, geometry,
};
use violetear_core::{Kind, color};

/// A render asked for.
struct Job {
    rel: String,
    input: Arc<Rgba32F>,
    /// The camera and lens its EXIF names and the distance it states, which lens correction looks
    /// up.
    lens: LensInfo,
    /// The photo's kind, whose pipeline rolls a RAW's highlights off and whose original is its
    /// baseline.
    kind: Kind,
    params: Params,
    /// Where a split view's divider stands, as a fraction of the output's width.
    split: Option<f64>,
    seq: u64,
}

/// A render done.
pub(super) struct Frame {
    rel: String,
    seq: u64,
    texture: gdk::Texture,
    histogram: Histogram,
    /// The geometry it was rendered with, which sizes a zoom and places the tools' drawing.
    geometry: Geometry,
    /// How long the engine took, from the adjustments to the texture's bytes.
    ms: f64,
    /// The photo's lens in LensFun, `None` where it holds none.
    profile: Option<LensProfile>,
}

enum Ask {
    Render(Box<Job>),
    /// Let go of the pipeline, as the loupe lets go of its photo.
    Drop,
    Quit,
}

/// The asks waiting for the thread, the newest of the preview's and of the part's, and whether
/// the last taken was the part's.
#[derive(Default)]
struct Waiting {
    ask: Option<Ask>,
    part: Option<part::Ask>,
    parted: bool,
}

/// An ask the thread took.
enum Taken {
    Preview(Ask),
    Part(part::Ask),
}

#[derive(Default)]
struct Slot {
    waiting: Mutex<Waiting>,
    ready: Condvar,
}

impl Slot {
    fn put(&self, ask: Ask) {
        self.lock().ask = Some(ask);
        self.ready.notify_one();
    }

    fn put_part(&self, ask: part::Ask) {
        self.lock().part = Some(ask);
        self.ready.notify_one();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next ask: the preview's while it lets go or quits, else the preview's and the part's
    /// by turns while both wait, so a drag at 100 % keeps the preview and its histogram moving
    /// under the parts.
    fn take(&self) -> Taken {
        let mut waiting = self.lock();
        loop {
            let ending = matches!(waiting.ask, Some(Ask::Drop | Ask::Quit));
            let first = ending || waiting.parted;
            match (waiting.ask.take(), waiting.part.take()) {
                (Some(ask), part) if first || part.is_none() => {
                    (waiting.part, waiting.parted) = (part, false);
                    return Taken::Preview(ask);
                }
                (ask, Some(part)) => {
                    (waiting.ask, waiting.parted) = (ask, true);
                    return Taken::Part(part);
                }
                _ => {}
            }
            waiting = self
                .ready
                .wait(waiting)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// What the thread hands back.
pub(super) enum Landed {
    Preview(Box<Frame>),
    Part(part::Frame),
}

/// The render thread, which ends when this is dropped.
struct Renderer(Arc<Slot>);

impl Renderer {
    fn new() -> (Renderer, UnboundedReceiver<Landed>) {
        let slot = Arc::new(Slot::default());
        let (tx, rx) = futures_channel::mpsc::unbounded();
        let theirs = slot.clone();
        let spawned = std::thread::Builder::new()
            .name("violetear-render".to_string())
            .spawn(move || run(&theirs, &tx));
        if let Err(e) = spawned {
            tracing::warn!("Cannot start the render thread: {e}");
        }
        (Renderer(slot), rx)
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.0.put(Ask::Quit);
    }
}

/// The pipelines of the photo shown, the edit's and, for a split view, the original's.
struct Pipelines {
    /// The decode they were made over, held weakly so a photo let go of frees its pixels and its
    /// address cannot come back as another's.
    input: std::sync::Weak<Rgba32F>,
    edit: Pipeline,
    original: Option<Pipeline>,
}

type Held = Option<Pipelines>;

/// The thread's loop: each ask taken as it comes, the pipelines kept while the photo and the
/// part in view stay.
fn run(slot: &Slot, frames: &UnboundedSender<Landed>) {
    let (mut held, mut part): (Held, part::Held) = (None, None);
    loop {
        let rendered = match slot.take() {
            Taken::Preview(Ask::Render(job)) => catch_unwind(AssertUnwindSafe(|| {
                Some(Landed::Preview(Box::new(render(&mut held, job))))
            })),
            Taken::Preview(Ask::Drop) => {
                (held, part) = (None, None);
                continue;
            }
            Taken::Preview(Ask::Quit) => return,
            Taken::Part(part::Ask::Render(job)) => catch_unwind(AssertUnwindSafe(|| {
                part::render(&mut part, job).map(Landed::Part)
            })),
            Taken::Part(part::Ask::Drop) => {
                part = None;
                continue;
            }
        };
        match rendered {
            Ok(Some(landed)) => {
                if frames.unbounded_send(landed).is_err() {
                    return;
                }
            }
            Ok(None) => {}
            Err(_) => {
                tracing::warn!("a render panicked");
                (held, part) = (None, None);
            }
        }
    }
}

fn render(held: &mut Held, job: Box<Job>) -> Frame {
    #[cfg(feature = "bench")]
    crate::decodes::bench_delay();
    let same = (held.as_ref()).is_some_and(|p| p.input.as_ptr() == Arc::as_ptr(&job.input));
    if !same {
        // The old one goes first, so two photos' stages are never held at once.
        *held = None;
        let edit = Pipeline::new((*job.input).clone())
            .with_lens(job.lens.clone())
            .with_raw(job.kind == Kind::Raw);
        *held = Some(Pipelines {
            input: Arc::downgrade(&job.input),
            edit,
            original: None,
        });
    }
    let pipelines = held.as_mut().expect("made above");
    let profile = pipelines.edit.lens_profile().cloned();
    // From here, so the copy of the preview and LensFun's first lookup are not counted.
    let start = Instant::now();
    let out = pipelines.edit.render(&job.params);
    let (width, height) = (out.width, out.height);
    let mut bytes = color::to_srgb8(out);
    let histogram = Histogram::from_srgb8(&bytes);
    match job.split {
        Some(at) => {
            let raw = job.kind == Kind::Raw;
            let original = pipelines.original.get_or_insert_with(|| {
                Pipeline::new((*job.input).clone())
                    .with_lens(job.lens.clone())
                    .with_raw(raw)
            });
            let before = color::to_srgb8(original.render(&split::original(&job.params, job.kind)));
            split::splice(&mut bytes, &before, width, (at * f64::from(width)).round());
        }
        None => pipelines.original = None,
    }
    let texture = srgb_texture(width, height, bytes);
    Frame {
        rel: job.rel,
        seq: job.seq,
        texture,
        histogram,
        geometry: job.params.geometry,
        ms: start.elapsed().as_secs_f64() * 1e3,
        profile,
    }
}

/// A render shown, of the photo at `rel`.
pub(super) struct Rendered {
    pub(super) rel: String,
    pub(super) texture: gdk::Texture,
    geometry: Geometry,
    /// The photo's lens in LensFun.
    profile: Option<LensProfile>,
}

/// The loupe's side of the renders.
pub(super) struct Preview {
    renderer: Renderer,
    /// The number of the last render asked for and of the one shown, counting up across photos.
    asked: Cell<u64>,
    shown: Cell<u64>,
    /// What the last render was asked with, so the same again, as a crop dragged while the crop
    /// tool shows the photo uncropped, asks nothing.
    last: RefCell<Option<(String, Params, Option<f64>)>>,
    pub(super) rendered: RefCell<Option<Rendered>>,
    /// Whether `\` shows the original.
    pub(super) before: Cell<bool>,
    /// The part in view of a zoom past the preview.
    pub(super) part: part::State,
    /// What the engine took for the render shown, and how many renders came back, for the
    /// editing drill.
    #[cfg(feature = "bench")]
    ms: Cell<f64>,
    #[cfg(feature = "bench")]
    frames: Cell<u64>,
}

impl Preview {
    pub(super) fn new() -> (Preview, UnboundedReceiver<Landed>) {
        let (renderer, frames) = Renderer::new();
        let preview = Preview {
            renderer,
            asked: Cell::new(0),
            shown: Cell::new(0),
            last: RefCell::default(),
            rendered: RefCell::default(),
            before: Cell::new(false),
            part: part::State::default(),
            #[cfg(feature = "bench")]
            ms: Cell::new(0.0),
            #[cfg(feature = "bench")]
            frames: Cell::new(0),
        };
        (preview, frames)
    }

    /// Keep the render shown under its photo's new name, as [`Loupe::renamed`] does.
    pub(super) fn renamed(&self, moves: &[(String, String)]) {
        if let Some(rendered) = self.rendered.borrow_mut().as_mut()
            && let Some((_, to)) = moves.iter().find(|(from, _)| *from == rendered.rel)
        {
            rendered.rel.clone_from(to);
        }
        self.last.take();
        self.part.renamed(moves);
    }

    /// Let go of the render and the pipelines.
    pub(super) fn clear(&self) {
        self.rendered.take();
        self.last.take();
        self.renderer.0.put(Ask::Drop);
    }

    /// Ask for a part, or to let go of it, in place of the part asked for before.
    pub(super) fn put_part(&self, ask: part::Ask) {
        self.renderer.0.put_part(ask);
    }
}

impl Loupe {
    /// Show each render as it lands.
    pub(super) fn hear_renders(self: &Rc<Self>, mut frames: UnboundedReceiver<Landed>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(landed) = frames.recv().await {
                let Some(loupe) = weak.upgrade() else {
                    return;
                };
                match landed {
                    Landed::Preview(frame) => loupe.landed(*frame),
                    Landed::Part(frame) => loupe.part_landed(frame),
                }
            }
        });
    }

    /// The photo shown's adjustments, as the tool in use shows them: uncropped while cropping.
    pub(super) fn adjustments(&self) -> Option<(String, Params)> {
        let window = self.window.upgrade()?;
        let rel = self.item()?.rel();
        let mut params = window.edit.params(&rel);
        if self.overlay.tool.get().uncropped() {
            params.geometry.crop = None;
        }
        Some((rel, params))
    }

    /// Ask for the photo shown to be rendered with its adjustments, once it is edited, while the
    /// edit pane shows its histogram, or always for a RAW, and once its preview is decoded or
    /// developed, and for the part in view where a zoom has gone past the preview. A RAW's
    /// original is its baseline, and while its development is on its way the Edit pane says so.
    pub fn render(&self) {
        self.want_part();
        let (Some(window), Some(item)) = (self.window.upgrade(), self.item()) else {
            return;
        };
        let Some((rel, mut params)) = self.adjustments() else {
            return;
        };
        let kind = item.photo().kind;
        let shown = self.decodes.get(&rel);
        let developing = kind == Kind::Raw
            && matches!(shown, Some(Shown::Photo { pixels: None, .. }))
            && self.decodes.on_its_way(&item);
        if self.is_edited(&window) {
            window.edit.set_developing(developing);
        }
        let edited = params != Params::baseline(kind);
        if kind != Kind::Raw && !edited && !window.edit.is_open() {
            return;
        }
        let Some(Shown::Photo {
            pixels: Some((input, distance_m)),
            ..
        }) = shown
        else {
            return;
        };
        if kind == Kind::Raw && self.preview.before.get() {
            params = Params::baseline(kind);
        }
        let split = self.split();
        let asked = Some((rel.clone(), params.clone(), split));
        if *self.preview.last.borrow() == asked {
            return;
        }
        let lens = LensInfo {
            distance_m,
            ..LensInfo::from(&item.photo().exif)
        };
        self.preview.last.replace(asked);
        let seq = self.preview.asked.get() + 1;
        self.preview.asked.set(seq);
        self.preview.renderer.0.put(Ask::Render(Box::new(Job {
            rel,
            input,
            lens,
            kind,
            params,
            split,
            seq,
        })));
    }

    /// Whether the Edit pane edits this loupe's photo, as it does that of the one last in front.
    fn is_edited(&self, window: &crate::window::Window) -> bool {
        window.loupe().is_some_and(|l| std::ptr::eq(&*l, self))
    }

    /// Render the photo again even with the adjustments of the last render, for a histogram
    /// shown afresh.
    pub fn rerender(&self) {
        self.preview.last.take();
        self.render();
    }

    /// A photo whole, or a RAW's development, landed: render from it, and let the Edit pane take
    /// up a RAW it can now edit.
    pub(super) fn landed_more(&self) {
        self.render();
        if let Some(window) = self.window.upgrade() {
            window.sync_edit();
        }
    }

    /// Whether the view shows the engine's render of `item` with `params` in place of its decode:
    /// an edited photo while `\` does not hold its original, and a RAW always once developed.
    pub(super) fn shows_render(&self, item: &Item, params: &Params) -> bool {
        let kind = item.photo().kind;
        match kind {
            Kind::Raw => matches!(
                self.decodes.get(&item.rel()),
                Some(Shown::Photo {
                    pixels: Some(_),
                    ..
                })
            ),
            _ => *params != Params::baseline(kind) && !self.preview.before.get(),
        }
    }

    /// The photo's adjustments changed: render them, and redraw what shows them meanwhile.
    pub fn changed(self: &Rc<Self>) {
        self.render();
        self.paint();
    }

    /// Show `frame` if it is of the photo shown and newer than what is shown.
    fn landed(self: &Rc<Self>, frame: Frame) {
        #[cfg(feature = "bench")]
        self.preview.frames.set(self.preview.frames.get() + 1);
        let current = self.item().is_some_and(|item| item.rel() == frame.rel);
        if !current || frame.seq <= self.preview.shown.get() {
            return;
        }
        self.preview.shown.set(frame.seq);
        #[cfg(feature = "bench")]
        self.preview.ms.set(frame.ms);
        tracing::trace!(ms = frame.ms, "render landed");
        if let Some(window) = self.window.upgrade().filter(|w| self.is_edited(w)) {
            window.edit.set_histogram(&frame.histogram);
            let profile = frame.profile.as_ref().map(LensProfile::name);
            window.edit.set_lens_profile(profile);
        }
        self.preview.rendered.replace(Some(Rendered {
            rel: frame.rel,
            texture: frame.texture,
            geometry: frame.geometry,
            profile: frame.profile,
        }));
        self.paint();
    }

    /// What the viewer shows of `item`'s `decoded` photo: its render where [`Self::shows_render`]
    /// says, with the size in the file's pixels its geometry leaves, which a zoom counts in, and
    /// no more to decode, and the decode itself otherwise.
    pub(super) fn show_as(&self, item: &Item, decoded: Shown) -> Option<Shown> {
        let rel = item.rel();
        let kind = item.photo().kind;
        let Shown::Photo { full, pixels, .. } = &decoded else {
            return Some(decoded);
        };
        let params = self.adjustments().map(|(_, p)| p).unwrap_or_default();
        let edited = params != Params::baseline(kind);
        // A photo the engine cannot read shows as it is, whatever it holds, while a RAW's embedded
        // picture stands in for its development on its way, unless it is edited.
        if pixels.is_none() {
            let waits = kind == Kind::Raw && edited && self.decodes.on_its_way(item);
            return (!waits).then_some(decoded);
        }
        if !self.shows_render(item, &params) {
            return Some(decoded);
        }
        // An edited photo waits for its render as for a decode (`Viewer::settle`), so it never
        // flashes as it was, where an untouched RAW shows its embedded picture meanwhile.
        let rendered = self.preview.rendered.borrow();
        let Some(rendered) = rendered.as_ref().filter(|r| r.rel == rel) else {
            return (!edited).then_some(decoded);
        };
        let (w, h) = geometry::frame_size(full.0 as u32, full.1 as u32, &rendered.geometry);
        Some(Shown::Photo {
            texture: rendered.texture.clone(),
            full: (w as i32, h as i32),
            more: false,
            pixels: None,
        })
    }

    /// The photo shown's lens in LensFun, once a render has found it, which the part in view is
    /// corrected with and the tools draw through.
    pub(super) fn lens_profile(&self) -> Option<LensProfile> {
        let rendered = self.preview.rendered.borrow();
        let rel = self.item()?.rel();
        rendered.as_ref().filter(|r| r.rel == rel)?.profile.clone()
    }

    /// Whether the render shown is turned and cropped as `geometry` is, so that a part of the view
    /// is that part of the photo.
    pub(super) fn laid_out_for(&self, geometry: &Geometry) -> bool {
        let layout = |g: &Geometry| (g.rotate % 2, g.crop);
        let rendered = self.preview.rendered.borrow();
        (rendered.as_ref()).is_some_and(|r| layout(&r.geometry) == layout(geometry))
    }

    /// The geometry of what the picture shows, which the tools draw through.
    pub(super) fn shown_geometry(&self) -> Geometry {
        let (_, params) = self.adjustments().unwrap_or_default();
        match self.preview.before.get() {
            true => Geometry::default(),
            false => params.geometry,
        }
    }

    /// Draw what [`Self::show_as`] gives again, at the zoom it has, and the tools over it.
    pub(super) fn paint(&self) {
        self.viewer.repaint();
        self.redraw_tools();
    }

    /// Show the original in place of the edit, or the edit again, over the split view too.
    fn set_before(&self, before: bool) {
        if self.preview.before.replace(before) == before {
            return;
        }
        self.before_label.set_visible(before);
        self.render();
        self.paint();
    }

    /// `\` pressed: the original at once, which a tap keeps and a long press shows only while it
    /// is held. A press while the key is held is its repeat, unless the last came long ago, as
    /// when the key went up after the loupe lost the keyboard.
    pub(super) fn press_backslash(&self) {
        let now = Instant::now();
        if let Some((first, last, was)) = self.backslash.get()
            && now - last < Duration::from_secs(1)
        {
            self.backslash.set(Some((first, now, was)));
            return;
        }
        let pressed = self.backslash_key.get().1;
        (self.backslash).set(Some((pressed, now, self.preview.before.get())));
        self.set_before(true);
    }

    /// `\` released `at`: a tap turns the original on or off from where it was, and a press held
    /// for GTK's long-press time, as a long-press gesture waits, puts back what showed before it.
    /// Both by the keyboard's clock, as a busy machine may get to the release long after.
    pub(super) fn release_backslash(&self, at: u32) {
        let Some((first, _, was)) = self.backslash.take() else {
            return;
        };
        let long = gtk::Settings::default().map_or(500, |s| s.gtk_long_press_time());
        let held = at.wrapping_sub(first) >= long;
        self.set_before(if held { was } else { !was });
    }

    /// A step to another photo shows its edit, not its original.
    pub(super) fn left_photo(&self) {
        // A render landing after the step is dropped, so coming back asks again.
        self.preview.last.take();
        self.preview.before.set(false);
        self.before_label.set_visible(false);
        self.overlay.left_photo();
        self.drop_part();
        self.left_file();
    }

    /// Whether the view shows the render of the RAW at `rel` developed, for
    /// `VIOLETEAR_BENCH_RAW_STEP`.
    #[cfg(feature = "bench")]
    pub fn shows_development(&self, rel: &str) -> bool {
        let rendered = self.preview.rendered.borrow();
        self.item().is_some_and(|item| item.rel() == rel)
            && self.pixels().is_some()
            && rendered.as_ref().is_some_and(|r| r.rel == rel)
    }

    /// How many renders came back, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn frames(&self) -> u64 {
        self.preview.frames.get()
    }

    /// The number of the last render asked for and of the one shown, the size of the preview
    /// rendered from and what the engine took for the render shown, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn renders(&self) -> (u64, u64, (u32, u32), f64) {
        let size = (self.item())
            .and_then(|item| match self.decodes.get(&item.rel()) {
                Some(Shown::Photo {
                    pixels: Some((p, _)),
                    ..
                }) => Some((p.width, p.height)),
                _ => None,
            })
            .unwrap_or_default();
        (
            self.preview.asked.get(),
            self.preview.shown.get(),
            size,
            self.preview.ms.get(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loupe::split::tests::{case, pixels};

    #[test]
    fn the_original_side_of_a_preview_is_corrected_for_the_lens_s_distortion() {
        let (input, lens, [distortion, edited]) = case();
        let show = |params: &Params, split| {
            let job = Job {
                rel: String::new(),
                input: input.clone(),
                lens: lens.clone(),
                kind: Kind::Image,
                params: params.clone(),
                split,
                seq: 0,
            };
            pixels(&render(&mut None, Box::new(job)).texture)
        };
        assert!(show(&edited, Some(1.0)) == show(&distortion, None));
    }
}

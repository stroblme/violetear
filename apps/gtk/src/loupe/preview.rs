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
//! A RAW, which the loupe shows by its embedded picture, is developed on a worker at half size
//! for the screen once the Edit pane is in front or the RAW is edited, and that development is
//! the pipeline's input from then on, so a slider never develops it again. It shows in place of
//! the embedded picture while the Edit pane is in front, since that is what a save renders.

use super::{Loupe, part, split};
use crate::decodes::{Shown, srgb_texture};
use crate::item::Item;
use crate::window::Window;
use crate::work::off_thread;
use colibri_core::develop::{Geometry, Histogram, LensInfo, Params, Pipeline, Rgba32F, geometry};
use colibri_core::{Kind, color, decode};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A render asked for.
struct Job {
    rel: String,
    input: Arc<Rgba32F>,
    /// The camera and lens its EXIF names, which lens correction looks up.
    lens: LensInfo,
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
    profile: Option<String>,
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
            .name("colibri-render".to_string())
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
    /// The name of the photo's lens profile.
    profile: Option<String>,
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
        let edit = Pipeline::new((*job.input).clone()).with_lens(job.lens);
        let profile = edit.lens_profile().map(String::from);
        *held = Some(Pipelines {
            input: Arc::downgrade(&job.input),
            edit,
            original: None,
            profile,
        });
    }
    let pipelines = held.as_mut().expect("made above");
    let profile = pipelines.profile.clone();
    // From here, so the copy of the preview and LensFun's first lookup are not counted.
    let start = Instant::now();
    let out = pipelines.edit.render(&job.params);
    let (width, height) = (out.width, out.height);
    let mut bytes = color::to_srgb8(out);
    let histogram = Histogram::from_srgb8(&bytes);
    match job.split {
        Some(at) => {
            let original =
                (pipelines.original).get_or_insert_with(|| Pipeline::new((*job.input).clone()));
            let before = color::to_srgb8(original.render(&split::original(&job.params)));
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
}

/// A RAW developed, its path in the library, its pixels and its upright size whole, which a zoom
/// counts in.
type Developed = (String, Arc<Rgba32F>, (i32, i32));

/// A RAW's development at the screen's size, the engine's input in place of a decode, which the
/// loupe's store holds for no RAW.
#[derive(Default)]
struct Development {
    /// The RAW developed, once it landed.
    // ponytail: one RAW's, so a step back develops it again, and a file changed while another
    // photo is shown is read anew only once the loupe reloads it.
    held: RefCell<Option<Developed>>,
    /// The RAW whose development is on its way, or failed with `true`, which is not tried again.
    asked: RefCell<Option<(String, bool)>>,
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
    /// A RAW's development for the screen.
    development: Development,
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
            development: Development::default(),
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
        if let Some((rel, ..)) = self.development.held.borrow_mut().as_mut()
            && let Some((_, to)) = moves.iter().find(|(from, _)| from == rel)
        {
            rel.clone_from(to);
        }
        self.development.asked.take();
        self.last.take();
        self.part.renamed(moves);
    }

    /// Let go of the render, the pipelines and a RAW's development.
    pub(super) fn clear(&self) {
        self.rendered.take();
        self.last.take();
        self.development.held.take();
        self.development.asked.take();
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

    /// Ask for the photo shown to be rendered with its adjustments, once it is edited or while
    /// the edit pane shows its histogram, and once its preview is decoded, or a RAW developed,
    /// and for the part in view where a zoom has gone past the preview. A RAW's original is its
    /// development as it is, rendered as its edit is.
    pub fn render(&self) {
        self.want_part();
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some((rel, mut params)) = self.adjustments() else {
            return;
        };
        let raw = self.raw();
        let editing = window.edit.is_open() || (raw && edit_in_front(&window));
        if params == Params::default() && !editing {
            return;
        }
        let input = match self.decodes.get(&rel) {
            Some(Shown::Photo {
                pixels: Some(input),
                ..
            }) => input,
            Some(Shown::Photo { pixels: None, .. }) if raw => match self.development(&rel) {
                Some((input, _)) => input,
                None => return self.develop(&rel),
            },
            _ => return,
        };
        if raw && self.preview.before.get() {
            params = Params::default();
        }
        let split = self.split();
        let asked = Some((rel.clone(), params.clone(), split));
        if *self.preview.last.borrow() == asked {
            return;
        }
        let lens =
            (self.item()).map_or_else(LensInfo::default, |i| LensInfo::from(&i.photo().exif));
        self.preview.last.replace(asked);
        let seq = self.preview.asked.get() + 1;
        self.preview.asked.set(seq);
        self.preview.renderer.0.put(Ask::Render(Box::new(Job {
            rel,
            input,
            lens,
            params,
            split,
            seq,
        })));
    }

    /// Render the photo again even with the adjustments of the last render, for a histogram
    /// shown afresh, and show a RAW as the Edit pane in front or not has it shown.
    pub fn rerender(&self) {
        self.preview.last.take();
        self.render();
        self.paint();
    }

    /// Whether the photo shown is a RAW, which the engine renders from its development.
    fn raw(&self) -> bool {
        self.item()
            .is_some_and(|item| item.photo().kind == Kind::Raw)
    }

    /// The development of the RAW at `rel` and its upright size whole, once it landed.
    fn development(&self, rel: &str) -> Option<(Arc<Rgba32F>, (i32, i32))> {
        let held = self.preview.development.held.borrow();
        let (_, pixels, full) = held.as_ref().filter(|(r, ..)| r == rel)?;
        Some((pixels.clone(), *full))
    }

    /// The development of the RAW shown, which the engine renders from and the automatic fixes
    /// read, once it landed.
    pub(super) fn developed(&self) -> Option<Arc<Rgba32F>> {
        let rel = self.item().filter(|_| self.raw())?.rel();
        self.development(&rel).map(|(pixels, _)| pixels)
    }

    /// Develop the RAW at `rel` for the screen on a worker, unless that is on its way or failed,
    /// and render it once it lands, the Edit pane taking it up.
    fn develop(&self, rel: &str) {
        let development = &self.preview.development;
        if development
            .asked
            .borrow()
            .as_ref()
            .is_some_and(|(r, _)| r == rel)
        {
            return;
        }
        let Some(source) = self.window.upgrade().and_then(|w| w.library()) else {
            return;
        };
        development.asked.replace(Some((rel.to_string(), false)));
        if let Some(window) = self.window.upgrade() {
            window.edit.set_developing(true);
        }
        let (window, asked, edge) = (self.window.clone(), rel.to_string(), self.viewer.edge());
        glib::spawn_future_local(async move {
            let path = asked.clone();
            let developed = off_thread("develop", move || {
                let file = source.file(&path).map_err(|e| e.to_string())?;
                decode::decode_scaled(&file, edge).map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|| Err("its decoder stopped".to_string()));
            let Some((window, loupe)) =
                window.upgrade().and_then(|w| Some((w.clone(), w.loupe()?)))
            else {
                return;
            };
            let development = &loupe.preview.development;
            // Let go of meanwhile, while another may be on its way.
            if development.asked.borrow().as_ref() != Some(&(asked.clone(), false)) {
                let on = development
                    .asked
                    .borrow()
                    .as_ref()
                    .is_some_and(|(_, failed)| !failed);
                return window.edit.set_developing(on);
            }
            window.edit.set_developing(false);
            match developed {
                Ok(decoded) => {
                    development.asked.take();
                    let full = (decoded.size.0 as i32, decoded.size.1 as i32);
                    development
                        .held
                        .replace(Some((asked, Arc::new(decoded.pixels), full)));
                    window.sync_edit();
                    loupe.render();
                }
                Err(why) => {
                    tracing::warn!("Cannot develop {asked}: {why}");
                    development.asked.replace(Some((asked, true)));
                    let why = why.rsplit(": ").next().unwrap_or_default().to_string();
                    window.toast(&format!("Cannot develop the RAW: {why}"));
                }
            }
            loupe.paint();
        });
    }

    /// Whether the RAW at `rel` failed to develop, so it shows its embedded picture.
    fn undeveloped(&self, rel: &str) -> bool {
        let asked = self.preview.development.asked.borrow();
        asked
            .as_ref()
            .is_some_and(|(r, failed)| r == rel && *failed)
    }

    /// Whether the view shows the engine's render of `item` with `params` in place of its decode:
    /// an edited photo while `\` does not hold its original, and a RAW also unedited while the
    /// Edit pane is in front, unless it does not develop.
    pub(super) fn shows_render(&self, item: &Item, params: &Params) -> bool {
        let edited = *params != Params::default();
        match item.photo().kind == Kind::Raw {
            true => {
                let window = self.window.upgrade();
                let editing = window.as_ref().is_some_and(|w| edit_in_front(w));
                (edited || editing) && !self.undeveloped(&item.rel())
            }
            false => edited && !self.preview.before.get(),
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
        if let Some(window) = self.window.upgrade() {
            window.edit.set_histogram(&frame.histogram);
            window.edit.set_lens_profile(frame.profile.as_deref());
        }
        self.preview.rendered.replace(Some(Rendered {
            rel: frame.rel,
            texture: frame.texture,
            geometry: frame.geometry,
        }));
        self.paint();
        self.want_part();
    }

    /// What the viewer shows of `item`'s `decoded` photo: its render where [`Self::shows_render`]
    /// says, with the size in the file's pixels its geometry leaves, which a zoom counts in, and
    /// no more to decode, and the decode itself otherwise. A RAW's size is its development's.
    pub(super) fn show_as(&self, item: &Item, decoded: Shown) -> Option<Shown> {
        let rel = item.rel();
        let Shown::Photo { full, pixels, .. } = &decoded else {
            return Some(decoded);
        };
        let params = self.adjustments().map(|(_, p)| p).unwrap_or_default();
        let raw = item.photo().kind == Kind::Raw && pixels.is_none();
        // A photo the engine cannot read shows as it is, whatever it holds.
        if (pixels.is_none() && !raw) || !self.shows_render(item, &params) {
            return Some(decoded);
        }
        let full = match raw {
            true => self.development(&rel).map(|(_, full)| full),
            false => Some(*full),
        };
        // An edited photo waits for its render as for a decode (`Viewer::settle`), so it never
        // flashes as it was, while an unedited RAW shows its embedded picture meanwhile.
        let rendered = self.preview.rendered.borrow();
        let (Some(rendered), Some(full)) = (rendered.as_ref().filter(|r| r.rel == rel), full)
        else {
            return (params == Params::default()).then_some(decoded);
        };
        let (w, h) = geometry::frame_size(full.0 as u32, full.1 as u32, &rendered.geometry);
        Some(Shown::Photo {
            texture: rendered.texture.clone(),
            full: (w as i32, h as i32),
            more: false,
            pixels: None,
        })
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
        self.backslash
            .set(Some((now, now, self.preview.before.get())));
        self.set_before(true);
    }

    /// `\` released: a tap turns the original on or off from where it was, and a press held for
    /// GTK's long-press time, as a long-press gesture waits, puts back what showed before it.
    pub(super) fn release_backslash(&self) {
        let Some((first, _, was)) = self.backslash.take() else {
            return;
        };
        let long = gtk::Settings::default().map_or(500, |s| s.gtk_long_press_time());
        let held = first.elapsed() >= Duration::from_millis(u64::from(long));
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

    /// How many renders came back, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn frames(&self) -> u64 {
        self.preview.frames.get()
    }

    /// The number of the last render asked for and of the one shown, the size of the preview
    /// rendered from and what the engine took for the render shown, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn renders(&self) -> (u64, u64, (u32, u32), f64) {
        let size = (self.pixels())
            .map(|p| (p.width, p.height))
            .unwrap_or_default();
        (
            self.preview.asked.get(),
            self.preview.shown.get(),
            size,
            self.preview.ms.get(),
        )
    }
}

/// Whether the Edit pane is in front in the sidebar, where a RAW shown is developed for it to
/// take up.
fn edit_in_front(window: &Window) -> bool {
    window.panes.visible_child_name().as_deref() == Some("edit")
}

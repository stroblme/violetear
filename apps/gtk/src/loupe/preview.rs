//! The edited preview: the loupe's photo rendered through the engine on a thread of its own as
//! the edit pane moves its sliders.
//!
//! The thread holds one [`Pipeline`] over the preview the loupe decoded for the photo shown, so
//! each stage's output is kept from one render to the next and a slider re-runs only the stages
//! from its own on. The loupe asks by putting its newest adjustments in a slot that holds one,
//! which the thread takes whenever it is free, so a drag that outruns the renders skips to its
//! latest values and never queues stale ones. Each render comes back as a `GdkMemoryTexture` with
//! the histogram of its bytes, and is shown if nothing newer has been shown.

use super::Loupe;
use crate::decodes::Shown;
use crate::item::Item;
use colibri_core::color;
use colibri_core::develop::{Geometry, Histogram, LensInfo, Params, Pipeline, Rgba32F, geometry};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Instant;

/// A render asked for.
struct Job {
    rel: String,
    input: Arc<Rgba32F>,
    /// The camera and lens its EXIF names, which lens correction looks up.
    lens: LensInfo,
    params: Params,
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

/// The one ask waiting for the thread, the newest one.
#[derive(Default)]
struct Slot {
    ask: Mutex<Option<Ask>>,
    ready: Condvar,
}

impl Slot {
    fn put(&self, ask: Ask) {
        *self.ask.lock().unwrap_or_else(PoisonError::into_inner) = Some(ask);
        self.ready.notify_one();
    }

    fn take(&self) -> Ask {
        let mut ask = self.ask.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(ask) = ask.take() {
                return ask;
            }
            ask = self.ready.wait(ask).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// The render thread, which ends when this is dropped.
struct Renderer(Arc<Slot>);

impl Renderer {
    fn new() -> (Renderer, UnboundedReceiver<Frame>) {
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

/// The pipeline of the photo shown, with the decode it was made over, held weakly so a photo
/// let go of frees its pixels and its address cannot come back as another's, and its lens
/// profile's name.
type Held = Option<(std::sync::Weak<Rgba32F>, Pipeline, Option<String>)>;

/// The thread's loop: each ask taken as it comes, the pipeline kept while the photo stays.
fn run(slot: &Slot, frames: &UnboundedSender<Frame>) {
    let mut held: Held = None;
    loop {
        let job = match slot.take() {
            Ask::Render(job) => job,
            Ask::Drop => {
                held = None;
                continue;
            }
            Ask::Quit => return,
        };
        match catch_unwind(AssertUnwindSafe(|| render(&mut held, job))) {
            Ok(frame) => {
                if frames.unbounded_send(frame).is_err() {
                    return;
                }
            }
            Err(_) => {
                tracing::warn!("a render panicked");
                held = None;
            }
        }
    }
}

fn render(held: &mut Held, job: Box<Job>) -> Frame {
    let same =
        (held.as_ref()).is_some_and(|(input, _, _)| input.as_ptr() == Arc::as_ptr(&job.input));
    if !same {
        // The old one goes first, so two photos' stages are never held at once.
        *held = None;
        let pipeline = Pipeline::new((*job.input).clone()).with_lens(job.lens);
        let profile = pipeline.lens_profile().map(String::from);
        *held = Some((Arc::downgrade(&job.input), pipeline, profile));
    }
    let (_, pipeline, profile) = held.as_mut().expect("made above");
    let profile = profile.clone();
    // From here, so the copy of the preview and LensFun's first lookup are not counted.
    let start = Instant::now();
    let out = pipeline.render(&job.params);
    let (width, height) = (out.width, out.height);
    let bytes = color::to_srgb8(out);
    let histogram = Histogram::from_srgb8(&bytes);
    let texture = gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(bytes),
        width as usize * 4,
    )
    .upcast();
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
struct Rendered {
    rel: String,
    texture: gdk::Texture,
    geometry: Geometry,
}

/// The loupe's side of the renders.
pub(super) struct Preview {
    renderer: Renderer,
    /// The number of the last render asked for and of the one shown, counting up across photos.
    asked: Cell<u64>,
    shown: Cell<u64>,
    /// What the last render was asked with, so the same again, as a crop dragged while the crop
    /// tool shows the photo uncropped, asks nothing.
    last: RefCell<Option<(String, Params)>>,
    rendered: RefCell<Option<Rendered>>,
    /// Whether `\` shows the original.
    pub(super) before: Cell<bool>,
    /// What the engine took for the render shown, and how many renders came back, for the
    /// editing drill.
    #[cfg(feature = "bench")]
    ms: Cell<f64>,
    #[cfg(feature = "bench")]
    frames: Cell<u64>,
}

impl Preview {
    pub(super) fn new() -> (Preview, UnboundedReceiver<Frame>) {
        let (renderer, frames) = Renderer::new();
        let preview = Preview {
            renderer,
            asked: Cell::new(0),
            shown: Cell::new(0),
            last: RefCell::default(),
            rendered: RefCell::default(),
            before: Cell::new(false),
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
    }

    /// Let go of the render and the pipeline.
    pub(super) fn clear(&self) {
        self.rendered.take();
        self.last.take();
        self.renderer.0.put(Ask::Drop);
    }
}

impl Loupe {
    /// Show each render as it lands.
    pub(super) fn hear_renders(self: &Rc<Self>, mut frames: UnboundedReceiver<Frame>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(frame) = frames.recv().await {
                let Some(loupe) = weak.upgrade() else {
                    return;
                };
                loupe.landed(frame);
            }
        });
    }

    /// The photo shown's adjustments, as the tool in use shows them: uncropped while cropping.
    fn adjustments(&self) -> Option<(String, Params)> {
        let window = self.window.upgrade()?;
        let rel = self.item()?.rel();
        let mut params = window.edit.params(&rel);
        if self.overlay.tool.get().uncropped() {
            params.geometry.crop = None;
        }
        Some((rel, params))
    }

    /// Ask for the photo shown to be rendered with its adjustments, once it is edited or while
    /// the edit pane shows its histogram, and once its preview is decoded.
    pub fn render(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some((rel, params)) = self.adjustments() else {
            return;
        };
        if params == Params::default() && !window.edit.is_open() {
            return;
        }
        let Some(Shown::Photo {
            pixels: Some(input),
            ..
        }) = self.decodes.get(&rel)
        else {
            return;
        };
        let asked = Some((rel.clone(), params.clone()));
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
            seq,
        })));
    }

    /// Render the photo again even with the adjustments of the last render, for a histogram
    /// shown afresh.
    pub fn rerender(&self) {
        self.preview.last.take();
        self.render();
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
    }

    /// What the viewer shows of `item`'s `decoded` photo: its render once it is edited, with the
    /// size in the file's pixels its geometry leaves, which a zoom counts in, and no more to
    /// decode, and the decode itself otherwise and while `\` holds the original.
    pub(super) fn show_as(&self, item: &Item, decoded: Shown) -> Option<Shown> {
        let rel = item.rel();
        let Shown::Photo {
            full,
            pixels: Some(_),
            ..
        } = &decoded
        else {
            // A photo the engine cannot read shows as it is, whatever it holds.
            return Some(decoded);
        };
        let params = self.adjustments().map(|(_, p)| p).unwrap_or_default();
        if self.preview.before.get() || params == Params::default() {
            return Some(decoded);
        }
        // An edited photo stays blank until its render lands, so it never flashes as it was.
        let rendered = self.preview.rendered.borrow();
        let rendered = rendered.as_ref().filter(|r| r.rel == rel)?;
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

    /// Show the original in place of the edit, or the edit again, as `\` does.
    pub fn toggle_before(self: &Rc<Self>) {
        let before = !self.preview.before.get();
        self.preview.before.set(before);
        self.before_label.set_visible(before);
        self.paint();
    }

    /// A step to another photo shows its edit, not its original.
    pub(super) fn left_photo(&self) {
        // A render landing after the step is dropped, so coming back asks again.
        self.preview.last.take();
        self.preview.before.set(false);
        self.before_label.set_visible(false);
        self.overlay.left_photo();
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
                    pixels: Some(p), ..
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

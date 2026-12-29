//! What the photo views hold of their photos: each decoded on a worker at the monitor's size
//! (`decode::decode_scaled`), converted for the screen and kept as a `GdkMemoryTexture`, and
//! decoded whole for a zoom past that preview. A RAW is its largest embedded picture, or its
//! development where it holds none, as its thumbnail is made (`thumb::pixels`), and a file the
//! core cannot decode is read as GDK reads it, else as its thumbnail, else held as the reason it
//! cannot be shown. A video that has no thumbnail yet has one made of its frame.
//!
//! The loupe, compare and survey each hold their own, told of each decode as it lands, and the
//! loupe's keeps each preview in linear light too, which the editor renders from. A photo of a
//! library elsewhere is decoded from the copy [`Source::file`] fetches, on the same worker.
//!
//! The loupe's store also develops each RAW once its embedded picture has landed, a decode queued
//! as any other, and holds the development as the RAW's preview in linear light, with the
//! embedded picture standing in for it until the engine renders it (`loupe/preview.rs`). A RAW
//! that holds no picture lands developed, so it is developed once.
//!
//! A decode the view no longer wants, as of a photo stepped past, is let go: one still waiting
//! for a worker never starts, and one already running is dropped as it lands, so a view stepped
//! through fast never waits behind the photos it has left. A view runs [`RUNNING`] decodes at
//! once and queues the rest in the order asked, as each holds its photo's whole pixels while it
//! reads them.

use crate::grid::frames;
use crate::item::{Follower, Item};
use crate::source::Source;
use crate::window::Window;
use crate::work::off_thread;
use gtk::prelude::*;
use gtk::{gdk, glib, graphene};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use violetear_core::decode::{Decoded, Rgba32F};
use violetear_core::fs::Etag;
use violetear_core::{Kind, color, decode, thumb};

/// A photo as a view holds it.
#[derive(Clone)]
pub enum Shown {
    Photo {
        texture: gdk::Texture,
        /// The photo's upright size in its file, which a zoom counts in.
        full: (i32, i32),
        /// Whether decoding it whole would give more pixels than `texture` has.
        more: bool,
        /// The preview in linear light where the store keeps it and the core decoded the photo.
        pixels: Option<Linear>,
    },
    Failed(String),
}

/// A preview in linear light, with how many metres away its EXIF says the subject was, which lens
/// correction takes from here so that it never asks a library elsewhere for the file again.
pub type Linear = (Arc<Rgba32F>, Option<f32>);

fn linear(decoded: Decoded) -> Linear {
    let distance = decoded.subject_distance();
    (Arc::new(decoded.pixels), distance)
}

/// What hears of each decode as it lands, with its path and whether it is the photo whole.
type Landed = Box<dyn Fn(&str, bool)>;

/// What hears of each photo held whose file changed on disk since its decode.
type Changed = Box<dyn Fn(&Item)>;

/// Set once the view no longer wants a decode on its way, or what stands in for a photo until then,
/// which the worker reads before it starts.
pub type Dropped = Arc<AtomicBool>;

/// A file's size and mtime in nanoseconds, as the index keeps them for a photo.
type Stamp = (u64, i64);

/// How many decodes a view runs at once, each holding its photo's whole pixels as it reads them,
/// about 100 MB for a 33 MP JPEG, so a run of steps through such photos holds no more meanwhile.
const RUNNING: usize = 3;

/// The decoded photos of a view, by path, and the decodes on their way.
pub struct Decodes {
    /// Whose library the photos are fetched from, asked at each decode, so a reconnect's new
    /// link serves the next one.
    window: Weak<Window>,
    held: RefCell<Vec<(String, Shown)>>,
    /// The photos whose decode is on its way, each with the flag that lets it go.
    asked: RefCell<HashMap<Item, Dropped>>,
    /// How many decodes run, and those asked for meanwhile, in the order asked, at their edges,
    /// each a RAW's development where its flag says.
    running: Cell<usize>,
    queued: RefCell<VecDeque<(Item, u32, Dropped, bool)>>,
    landed: RefCell<Option<Landed>>,
    changed: RefCell<Option<Changed>>,
    /// Hears of every photo's change for `changed`, until the store goes.
    follower: RefCell<Option<Follower>>,
    /// Whether each preview's linear pixels are kept beside its texture.
    pixels: Cell<bool>,
    /// The file each photo held was decoded from, by its path, which tells one changed on disk
    /// since: its stat where the library is here, else the index's, and the index's as it was
    /// asked for.
    stamps: RefCell<HashMap<String, (Stamp, Stamp)>>,
}

impl Decodes {
    pub fn new(window: &Rc<Window>) -> Rc<Decodes> {
        Rc::new(Decodes {
            window: Rc::downgrade(window),
            held: RefCell::default(),
            asked: RefCell::default(),
            running: Cell::new(0),
            queued: RefCell::default(),
            landed: RefCell::default(),
            changed: RefCell::default(),
            follower: RefCell::default(),
            pixels: Cell::new(false),
            stamps: RefCell::default(),
        })
    }

    /// Keep each preview's linear pixels beside its texture, as the loupe's editor renders them.
    pub fn keep_pixels(&self) {
        self.pixels.set(true);
    }

    /// Let go of what is held for `rel` and of its decodes on their way, so the next show decodes
    /// it again, as after it was written over.
    pub fn forget(&self, rel: &str) {
        self.keep_where(|r| r != rel);
    }

    /// Tell `changed` of each photo held whose file changed on disk since it was decoded
    /// ([`stale`](Self::stale)), as the index's news of it comes, or as its decode lands after that
    /// news. The view then shows it again, as only it knows how.
    pub fn on_changed(self: &Rc<Self>, changed: impl Fn(&Item) + 'static) {
        self.changed.replace(Some(Box::new(changed)));
        let weak = Rc::downgrade(self);
        let follower = crate::item::follow_all(move |item| {
            if let Some(decodes) = weak.upgrade() {
                decodes.check(item);
            }
        });
        self.follower.replace(Some(follower));
    }

    /// Say that the file of `item` changed on disk since it was decoded, where it did.
    fn check(&self, item: &Item) {
        if let Some(changed) = (self.changed.borrow().as_ref()).filter(|_| self.stale(item)) {
            changed(item);
        }
    }

    /// Whether the file of `item`, held, changed on disk since it was decoded, as the index now
    /// says: its row has moved since, and not to the file decoded, as it does when the index
    /// catches up with a file written just before the decode.
    pub fn stale(&self, item: &Item) -> bool {
        let photo = item.photo();
        let now = (photo.size, photo.mtime_ns);
        let stamps = self.stamps.borrow();
        stamps
            .get(&photo.rel)
            .is_some_and(|(file, asked)| now != *asked && now != *file)
    }

    /// Tell `landed` of each decode as it lands, with its path and whether it is the photo whole.
    pub fn on_landed(&self, landed: impl Fn(&str, bool) + 'static) {
        self.landed.replace(Some(Box::new(landed)));
    }

    pub fn get(&self, rel: &str) -> Option<Shown> {
        let held = self.held.borrow();
        held.iter().find(|(r, _)| r == rel).map(|(_, s)| s.clone())
    }

    /// Hold `shown` for `rel`, in place of what was held for it.
    fn keep(&self, rel: &str, shown: Shown) {
        let mut held = self.held.borrow_mut();
        held.retain(|(r, _)| r != rel);
        held.push((rel.to_string(), shown));
    }

    /// Let go of every photo but those in `rels`, and of the decodes on their way of the others.
    pub fn keep_only(&self, rels: &HashSet<String>) {
        self.keep_where(|rel| rels.contains(rel));
    }

    /// Let go of every photo but those whose path `keeps` holds of, and of the decodes on their way
    /// of the others.
    fn keep_where(&self, keeps: impl Fn(&str) -> bool) {
        self.held.borrow_mut().retain(|(rel, _)| keeps(rel));
        self.stamps.borrow_mut().retain(|rel, _| keeps(rel));
        self.queued.borrow_mut().retain(|(item, ..)| {
            let keep = keeps(&item.rel());
            if !keep {
                let_go();
            }
            keep
        });
        self.asked.borrow_mut().retain(|item, dropped| {
            let keep = keeps(&item.rel());
            if !keep {
                dropped.store(true, Ordering::Relaxed);
            }
            keep
        });
    }

    /// Keep what is held for the photos `moves` renames, each `(from, to)`, under their new names,
    /// all at once so a swap's two photos keep their own.
    pub fn renamed(&self, moves: &[(String, String)]) {
        for (rel, _) in self.held.borrow_mut().iter_mut() {
            if let Some((_, to)) = moves.iter().find(|(from, _)| from == rel) {
                rel.clone_from(to);
            }
        }
        let mut stamps = self.stamps.borrow_mut();
        let moved: Vec<(String, (Stamp, Stamp))> = (moves.iter())
            .filter_map(|(from, to)| Some((to.clone(), stamps.remove(from)?)))
            .collect();
        stamps.extend(moved);
    }

    /// Let go of every photo and every decode on its way, as the view's tab closes.
    pub fn clear(&self) {
        self.keep_only(&HashSet::new());
    }

    /// Note a decode of `item` on its way, answering the flag that lets it go, or `None` where
    /// one is on its way already.
    fn ask(&self, item: &Item) -> Option<Dropped> {
        let mut asked = self.asked.borrow_mut();
        if asked.contains_key(item) {
            return None;
        }
        let dropped = Dropped::default();
        asked.insert(item.clone(), dropped.clone());
        Some(dropped)
    }

    /// Note the decode of `item` asked with `dropped` as landed, answering whether it is still
    /// wanted. One let go of meanwhile leaves a newer ask for the photo on its way.
    fn answered(&self, item: &Item, dropped: &Dropped) -> bool {
        let mut asked = self.asked.borrow_mut();
        if asked.get(item).is_some_and(|d| Arc::ptr_eq(d, dropped)) {
            asked.remove(item);
        }
        !dropped.load(Ordering::Relaxed)
    }

    /// Decode `item` on a worker at most `edge` pixels either way, unless what is held of it will
    /// do there or its decode is on its way already, queued while [`RUNNING`] decodes run.
    pub fn decode(self: &Rc<Self>, item: &Item, edge: u32) {
        if self.holds(&item.rel(), edge) {
            return;
        }
        self.queue(item, edge, false);
    }

    /// Whether a decode of `item` is on its way, as a RAW's development is once its embedded
    /// picture has landed, which the loupe shows meanwhile.
    pub fn on_its_way(&self, item: &Item) -> bool {
        self.asked.borrow().contains_key(item)
    }

    /// Decode `item`, or develop it where `develop` says, unless one is on its way already.
    fn queue(self: &Rc<Self>, item: &Item, edge: u32, develop: bool) {
        let Some(dropped) = self.ask(item) else {
            return;
        };
        match self.running.get() < RUNNING {
            true => self.start(item, edge, dropped, develop),
            false => (self.queued.borrow_mut()).push_back((item.clone(), edge, dropped, develop)),
        }
    }

    /// Whether what is held for `rel` will do at `edge` pixels: it cannot be shown, holds every
    /// pixel there is, or is that large already.
    fn holds(&self, rel: &str, edge: u32) -> bool {
        match self.get(rel) {
            Some(Shown::Photo { texture, more, .. }) => {
                !more || texture.width().max(texture.height()) as u32 >= edge
            }
            Some(Shown::Failed(_)) => true,
            None => false,
        }
    }

    /// Start the decodes queued while [`RUNNING`] ran, as far as there is room.
    fn next(self: &Rc<Self>) {
        while self.running.get() < RUNNING {
            let Some((item, edge, dropped, develop)) = self.queued.borrow_mut().pop_front() else {
                return;
            };
            self.start(&item, edge, dropped, develop);
        }
    }

    /// Run the decode of `item` asked with `dropped` on a worker, or its development where
    /// `develop` says.
    fn start(self: &Rc<Self>, item: &Item, edge: u32, dropped: Dropped, develop: bool) {
        let rel = item.rel();
        let Some(source) = self.source() else {
            self.answered(item, &dropped);
            return;
        };
        if develop {
            return self.develop(item, edge, dropped, source);
        }
        self.running.set(self.running.get() + 1);
        let file = upright(&item.photo().exif);
        let keep = self.pixels.get();
        let indexed = (item.photo().size, item.photo().mtime_ns);
        let (weak, asked, item) = (Rc::downgrade(self), rel.clone(), item.clone());
        let gone = dropped.clone();
        glib::spawn_future_local(async move {
            let loaded = off_thread("decode", move || {
                runs(&gone).then(|| {
                    // Stat before the read, so a change during it still reads as one.
                    let stat = (source.local()).and_then(|l| Etag::of(&l.root().join(&asked)).ok());
                    let stamp = (stat.map_or(indexed, |e| (e.size, e.mtime_ns)), indexed);
                    let loaded = load(&source, &asked, edge).map(|(texture, pixels, whole)| {
                        (texture, pixels.is_some(), whole, pixels.filter(|_| keep))
                    });
                    (loaded, stamp)
                })
            })
            .await;
            let Some(decodes) = weak.upgrade() else {
                return;
            };
            decodes.running.set(decodes.running.get() - 1);
            decodes.next();
            let mut loaded = loaded.flatten();
            let window = decodes.window.upgrade();
            if let (Some((loaded @ Err(_), _)), Some(window)) = (&mut loaded, window)
                && item.photo().kind == Kind::Video
            {
                let (asked, dropped) = (item.clone(), dropped.clone());
                let wanted = move || (!dropped.load(Ordering::Relaxed)).then(|| asked.rel());
                if let Ok(texture) = frames::make(&window, edge, wanted).await {
                    *loaded = Ok((texture, false, None, None));
                }
            }
            if !decodes.answered(&item, &dropped) {
                return;
            }
            // A rename on the way leaves the file read under another name, so the photo is
            // decoded again under its new one.
            if item.rel() != rel {
                return decodes.decode(&item, edge);
            }
            let (loaded, stamp) = match loaded {
                Some((loaded, stamp)) => (Some(loaded), Some(stamp)),
                None => (None, None),
            };
            let shown = match loaded {
                Some(Ok((texture, core, whole, pixels))) => {
                    let own = (texture.width(), texture.height());
                    let full = match whole {
                        Some(whole) => whole,
                        None if core => full_size(own, edge, file),
                        None => own,
                    };
                    // A RAW's development in linear light is all the loupe's store asks of it.
                    let developed = pixels.is_some() && item.photo().kind == Kind::Raw;
                    Shown::Photo {
                        texture,
                        full,
                        more: full.0 > own.0 && !developed,
                        pixels,
                    }
                }
                Some(Err(why)) => Shown::Failed(why),
                None => Shown::Failed("Its decoder stopped".to_string()),
            };
            let embedded = matches!(shown, Shown::Photo { pixels: None, .. });
            decodes.keep(&rel, shown);
            if let Some(stamp) = stamp {
                decodes.stamps.borrow_mut().insert(rel.clone(), stamp);
            }
            decodes.tell(&rel, false);
            decodes.check(&item);
            if keep && embedded && item.photo().kind == Kind::Raw {
                decodes.queue(&item, edge, true);
            }
        });
    }

    /// Develop the RAW `item`, whose embedded picture is held, at most `edge` pixels either way on
    /// a worker, and hold the development as its preview where it lands, the embedded picture
    /// kept as what it shows until the engine has rendered the development. One that fails
    /// leaves the embedded picture, and is not tried again.
    fn develop(self: &Rc<Self>, item: &Item, edge: u32, dropped: Dropped, source: Arc<Source>) {
        self.running.set(self.running.get() + 1);
        let (weak, rel, item) = (Rc::downgrade(self), item.rel(), item.clone());
        let (asked, gone) = (rel.clone(), dropped.clone());
        glib::spawn_future_local(async move {
            let developed = off_thread("develop", move || {
                runs(&gone).then(|| {
                    let file = source.file(&asked).map_err(|e| e.to_string())?;
                    decode::decode_scaled(&file, edge).map_err(|e| e.to_string())
                })
            })
            .await
            .flatten();
            let Some(decodes) = weak.upgrade() else {
                return;
            };
            decodes.running.set(decodes.running.get() - 1);
            decodes.next();
            if !decodes.answered(&item, &dropped) {
                return;
            }
            if item.rel() != rel {
                return decodes.queue(&item, edge, true);
            }
            match (developed, decodes.get(&rel)) {
                (Some(Ok(developed)), Some(Shown::Photo { texture, .. })) => {
                    let full = (developed.size.0 as i32, developed.size.1 as i32);
                    let pixels = Some(linear(developed));
                    let shown = Shown::Photo {
                        texture,
                        full,
                        more: false,
                        pixels,
                    };
                    decodes.keep(&rel, shown);
                }
                (Some(Err(why)), _) => tracing::warn!("Cannot develop {rel}: {why}"),
                _ => {}
            }
            decodes.tell(&rel, true);
        });
    }

    /// Decode `item` whole, for a zoom past its preview, and hold it in place of the preview where
    /// it lands. A photo with no more pixels than its preview, or whose decode is on its way, asks
    /// nothing.
    pub fn decode_whole(self: &Rc<Self>, item: &Item) {
        let rel = item.rel();
        let Some(Shown::Photo {
            texture: preview,
            full,
            more: true,
            pixels,
        }) = self.get(&rel)
        else {
            return;
        };
        let Some(source) = self.source() else {
            return;
        };
        let Some(dropped) = self.ask(item) else {
            return;
        };
        // Held as it was asked for, so a second zoom meanwhile asks nothing more.
        self.keep(
            &rel,
            Shown::Photo {
                texture: preview,
                full,
                more: false,
                pixels,
            },
        );
        let (asked, item) = (rel.clone(), item.clone());
        let (weak, gone) = (Rc::downgrade(self), dropped.clone());
        glib::spawn_future_local(async move {
            let whole = off_thread("decode", move || {
                if !runs(&gone) {
                    return None;
                }
                let path = source.file(&asked).ok()?;
                match Kind::of(&path) {
                    Some(Kind::Raw) => (thumb::pixels(&path, u32::MAX).ok()).map(|shown| {
                        let (w, h) = shown.rgba.dimensions();
                        srgb_texture(w, h, shown.rgba.into_raw())
                    }),
                    _ => decode::decode(&path).ok().map(|d| texture(&d.pixels)),
                }
            })
            .await;
            let Some(decodes) = weak.upgrade() else {
                return;
            };
            if !decodes.answered(&item, &dropped) {
                return;
            }
            // A rename on the way may have read another photo's file, so the preview stays.
            let whole = whole.flatten().filter(|_| item.rel() == rel);
            let rel = item.rel();
            if let (Some(texture), Some(Shown::Photo { full, pixels, .. })) =
                (whole, decodes.get(&rel))
            {
                decodes.keep(
                    &rel,
                    Shown::Photo {
                        texture,
                        full,
                        more: false,
                        pixels,
                    },
                );
                decodes.tell(&rel, true);
            }
        });
    }

    /// How many photos are held, for `VIOLETEAR_BENCH_SURVEY_FOLLOW`.
    #[cfg(feature = "bench")]
    pub fn held(&self) -> usize {
        self.held.borrow().len()
    }

    /// The paths of the photos held and how many decodes are on their way, for
    /// `VIOLETEAR_BENCH_LOADING`.
    #[cfg(feature = "bench")]
    pub fn wanted(&self) -> (Vec<String>, usize) {
        let held = self
            .held
            .borrow()
            .iter()
            .map(|(rel, _)| rel.clone())
            .collect();
        (held, self.asked.borrow().len())
    }

    pub fn source(&self) -> Option<Arc<Source>> {
        self.window.upgrade()?.library()
    }

    fn tell(&self, rel: &str, whole: bool) {
        if let Some(landed) = self.landed.borrow().as_ref() {
            landed(rel, whole);
        }
    }
}

/// Whether a decode runs as the worker takes it up, which one let go of before then does not. A
/// bench build holds one that runs back by `DELAY_MS` first.
fn runs(dropped: &Dropped) -> bool {
    if dropped.load(Ordering::Relaxed) {
        let_go();
        return false;
    }
    #[cfg(feature = "bench")]
    bench_delay();
    true
}

/// Note a decode let go of before it started, which a bench build counts.
fn let_go() {
    #[cfg(feature = "bench")]
    DROPPED.fetch_add(1, Ordering::Relaxed);
}

/// How long each decode, and each render of an edit, waits before it starts, in milliseconds,
/// which `VIOLETEAR_BENCH_LOADING` sets to see one that takes a moment, one waiting going on as
/// soon as a drill lowers it.
#[cfg(feature = "bench")]
pub static DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many decodes were let go of before they started, for `VIOLETEAR_BENCH_LOADING`.
#[cfg(feature = "bench")]
pub static DROPPED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(feature = "bench")]
pub(crate) fn bench_delay() {
    let start = std::time::Instant::now();
    while start.elapsed().as_millis() < DELAY_MS.load(Ordering::Relaxed).into() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The longest side a preview for `widget` is decoded at: its monitor's, in that monitor's pixels.
pub fn edge(widget: &impl IsA<gtk::Widget>) -> u32 {
    let monitor = (widget.native())
        .and_then(|n| n.surface())
        .and_then(|s| widget.display().monitor_at_surface(&s));
    let side = monitor.map_or(2560, |m| m.geometry().width().max(m.geometry().height()));
    (side * widget.scale_factor().max(1)) as u32
}

/// A photo for the screen: its texture, its linear pixels where the core decoded it, and the
/// upright size of a RAW's embedded picture, or of the RAW developed in its place, whole.
pub type Loaded = (gdk::Texture, Option<Linear>, Option<(i32, i32)>);

/// The photo at `rel` for the screen at most `edge` pixels either way: through the core, else as
/// GDK reads it, else its thumbnail. The core's decode comes with its linear pixels, which tell a
/// zoom it can ask the core for every pixel and the editor it can edit the photo. A RAW comes as
/// its largest embedded picture with that picture's whole upright size, which a zoom counts in
/// until its development lands, or developed where it holds none. A video or a RAW is never read by
/// GDK, which would read the whole file, before finding a video is no image, and a video elsewhere
/// is never fetched whole.
pub fn load(source: &Source, rel: &str, edge: u32) -> Result<Loaded, String> {
    let kind = Kind::of(Path::new(rel));
    let path = match kind == Some(Kind::Video) && source.local().is_none() {
        true => None,
        false => Some(source.file(rel).map_err(|e| e.to_string())?),
    };
    let e = match (kind, path.as_deref()) {
        (Some(Kind::Raw), Some(path)) => match thumb::pixels(path, edge) {
            Ok(shown) => {
                let (w, h) = shown.rgba.dimensions();
                let texture = srgb_texture(w, h, shown.rgba.into_raw());
                let whole = (shown.whole.0 as i32, shown.whole.1 as i32);
                return Ok((texture, shown.developed.map(linear), Some(whole)));
            }
            Err(e) => e.to_string(),
        },
        (_, Some(path)) => match decode::decode_scaled(path, edge) {
            Ok(decoded) => {
                return Ok((texture(&decoded.pixels), Some(linear(decoded)), None));
            }
            Err(e) => e.to_string(),
        },
        (_, None) => "A video of a library elsewhere shows as its thumbnail".to_string(),
    };
    // Each size the spec has, largest first, as one GNOME made may be of any of them.
    let thumbnail = || {
        [1024, 512, 256, 128].into_iter().find_map(|size| {
            let png = source.thumbnail(rel, size).ok()?;
            gdk::Texture::from_filename(png).ok()
        })
    };
    let read = || match (kind, &path) {
        (Some(Kind::Image), Some(path)) => gdk::Texture::from_filename(path).ok(),
        _ => None,
    };
    match read().or_else(thumbnail) {
        Some(texture) => Ok((texture, None, None)),
        // The reason, without the path the error leads with.
        None => Err(e.rsplit(": ").next().unwrap_or_default().to_string()),
    }
}

/// Linear pixels as a texture for the screen: sRGB in 8 bits, straight alpha.
pub fn texture(pixels: &Rgba32F) -> gdk::Texture {
    srgb_texture(pixels.width, pixels.height, color::to_srgb8(pixels))
}

/// A `w` by `h` picture of sRGB `bytes`, 8 bits a channel with straight alpha, as a texture.
pub fn srgb_texture(w: u32, h: u32, bytes: Vec<u8>) -> gdk::Texture {
    let bytes = glib::Bytes::from_owned(bytes);
    let format = gdk::MemoryFormat::R8g8b8a8;
    gdk::MemoryTexture::new(w as i32, h as i32, format, &bytes, w as usize * 4).upcast()
}

/// `texture`, the picture of `item`, as compare and survey lay it out: a RAW's embedded picture
/// smaller than its photo at the photo's size, where the photo's room was held, and any other at its
/// own.
pub fn laid(item: &Item, texture: &gdk::Texture) -> gdk::Paintable {
    let photo = item.photo();
    let full = upright(&photo.exif).filter(|_| photo.kind == Kind::Raw);
    let (w, h) = (texture.width() as f32, texture.height() as f32);
    let grown = full.map_or(1.0, |full| (full.0 as f32 / w).min(full.1 as f32 / h));
    if grown <= 1.0 {
        return texture.clone().upcast();
    }
    let size = graphene::Size::new(w * grown, h * grown);
    let snapshot = gtk::Snapshot::new();
    let room = graphene::Rect::new(0.0, 0.0, w * grown, h * grown);
    snapshot.append_texture(texture, &room);
    (snapshot.to_paintable(Some(&size))).unwrap_or_else(|| texture.clone().upcast())
}

/// The photo's upright size as its EXIF or header gives it, `None` where neither does.
pub fn upright(exif: &violetear_core::Exif) -> Option<(i32, i32)> {
    let (w, h) = (exif.width as i32, exif.height as i32);
    match (w, h, exif.orientation) {
        (0, _, _) | (_, 0, _) => None,
        (_, _, 5..=8) => Some((h, w)),
        _ => Some((w, h)),
    }
}

/// The file's upright size, from a preview `own` decoded to fit `edge`: the preview itself where
/// it was not shrunk, else the size the file gives when it has the preview's shape.
fn full_size(own: (i32, i32), edge: u32, file: Option<(i32, i32)>) -> (i32, i32) {
    let shrunk = own.0.max(own.1) as u32 >= edge;
    let shaped = |(w, h): (i32, i32)| {
        let (a, b) = (
            f64::from(w) / f64::from(h),
            f64::from(own.0) / f64::from(own.1),
        );
        (a - b).abs() < 0.02 * b && w >= own.0
    };
    match file {
        Some(file) if shrunk && shaped(file) => file,
        _ => own,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shrunk_preview_counts_in_the_files_pixels() {
        assert_eq!(
            full_size((600, 400), 1400, Some((6000, 4000))),
            (600, 400),
            "not shrunk"
        );
        assert_eq!(
            full_size((1400, 933), 1400, Some((6000, 4000))),
            (6000, 4000)
        );
        assert_eq!(
            full_size((1400, 933), 1400, Some((160, 120))),
            (1400, 933),
            "a thumbnail's size"
        );
        assert_eq!(full_size((1400, 933), 1400, None), (1400, 933));
        let turned = violetear_core::Exif {
            width: 600,
            height: 400,
            orientation: 6,
            ..Default::default()
        };
        assert_eq!(upright(&turned), Some((400, 600)));
    }
}

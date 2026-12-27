//! A pass over a library's photos for their vectors alone, of pixels its caller decodes and lends,
//! as the phone's job in the background does with Android's own decoder.
//!
//! It walks the library itself and needs neither one that is open nor a worker, though one may be
//! open beside it, which finds each new vector at its next search. What a photo is owed and how it is
//! kept is the analysis pass's (`analysis`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::vec::IntoIter;

use image::RgbaImage;

use super::analysis::{look, put, unchanged};
use super::attach;
use crate::content::{Model, Pass};
use crate::index::{self, Index, Lacking, Vector};
use crate::photo::Kind;
use crate::{Error, Result, similar, walk};

/// The pass, which any number of threads share, each on a photo of its own.
pub struct VectorPass {
    root: PathBuf,
    cache: PathBuf,
    model: Arc<Model>,
    /// Keeps the model's image part loaded from photo to photo.
    _loaded: Pass,
    /// `None` until the first photo is asked for.
    walked: Mutex<Option<Walked>>,
    stop: AtomicBool,
}

/// The library's index once the walk has brought it up to date, and the photos the pass has left.
struct Walked {
    index: Index,
    left: IntoIter<Lacking>,
}

/// A photo to decode, whose file the store does not know.
pub struct Owed {
    photo: Lacking,
    hash: blake3::Hash,
    pub path: PathBuf,
}

impl VectorPass {
    /// A pass over the library at `root`, its index and the store under `cache`, which does nothing
    /// until a photo is asked for.
    pub fn new(root: &Path, cache: &Path, model: Arc<Model>) -> VectorPass {
        VectorPass {
            root: root.to_path_buf(),
            cache: cache.to_path_buf(),
            _loaded: model.pass(),
            model,
            walked: Mutex::default(),
            stop: AtomicBool::new(false),
        }
    }

    /// The next photo to decode, the newest first, for [`look`](Self::look) or
    /// [`undecoded`](Self::undecoded), and `None` once there is none or the pass was stopped.
    ///
    /// The first call walks the library, and every other waits for that. A file the store knows
    /// already and one only the core decodes, a RAW or a TIFF, are done with on the way.
    pub fn next(&self) -> Result<Option<Owed>> {
        match self.find() {
            Err(Error::Cancelled) => Ok(None),
            found => self.ended_by(found),
        }
    }

    fn find(&self) -> Result<Option<Owed>> {
        while !self.stop.load(Ordering::Relaxed) {
            let Some(photo) = self.with(|walked| Ok(walked.left.next()))? else {
                break;
            };
            let path = self.root.join(&photo.rel);
            let hash = match similar::content_until(&path, &self.stop) {
                Ok(hash) => hash,
                // Gone since the walk or not to be read, so it waits for the next pass.
                Err(e) => {
                    tracing::debug!("no vector: {e}");
                    continue;
                }
            };
            let owed = Owed { photo, hash, path };
            if self.with(|walked| walked.index.has_vector(&owed.hash))? {
                self.keep(&owed, None)?;
            } else if is_the_cores(&owed.path) {
                let made = look(&self.root, &owed.photo, Some(&self.model)).vector;
                self.keep(&owed, made)?;
            } else {
                return Ok(Some(owed));
            }
        }
        Ok(None)
    }

    /// Make the vector of a photo from its pixels, `width` × `height` of them upright in sRGB as
    /// RGBA8, and keep it at once. A file that changed or went since the walk is left for the next
    /// pass, and a model that fails ends this one.
    pub fn look(&self, owed: Owed, (width, height): (u32, u32), rgba: Vec<u8>) -> Result<()> {
        let photo = RgbaImage::from_raw(width, height, rgba).ok_or_else(|| {
            let why = format!("{width} × {height} pixels do not fit their bytes");
            Error::Decode(format!("{}: {why}", owed.path.display()))
        })?;
        let made = self.model.image(&photo).map(Some);
        self.ended_by(self.keep(&owed, Some(made)))
    }

    /// Look at a photo the caller's decoder refused with the core's own, as at a JPEG XL, and keep an
    /// empty vector for one that does not decode here either, so it is not tried again until its
    /// file changes.
    pub fn undecoded(&self, owed: Owed) -> Result<()> {
        let made = look(&self.root, &owed.photo, Some(&self.model)).vector;
        self.ended_by(self.keep(&owed, made))
    }

    /// End the pass at the next file or MiB it reads. What a thread is looking at is still kept.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// `result`, whose error ends the pass for every thread.
    fn ended_by<T>(&self, result: Result<T>) -> Result<T> {
        result.inspect_err(|_| self.stop())
    }

    /// Do `work` with the library as it was walked, which is walked now where it was not yet.
    fn with<T>(&self, work: impl FnOnce(&mut Walked) -> Result<T>) -> Result<T> {
        let mut walked = self.walked.lock().unwrap_or_else(PoisonError::into_inner);
        let walked = match &mut *walked {
            Some(walked) => walked,
            none => none.insert(self.walk()?),
        };
        work(walked)
    }

    fn walk(&self) -> Result<Walked> {
        let mut index = Index::open_at(&index::path_in(&self.cache, &self.root)?)?;
        walk::walk(&mut index, &self.root, "", &mut |_| {}, None, &self.stop)?;
        let store = index::content_path_in(&self.cache, self.model.id());
        attach(&mut index, Some(&(self.model.clone(), store)))?;
        let left = index.owed()?.into_iter();
        Ok(Walked { index, left })
    }

    /// Write what was `made` of a photo in a transaction of its own, as whoever runs the pass may be
    /// killed at any moment.
    fn keep(&self, owed: &Owed, made: Option<Result<Option<Vector>>>) -> Result<()> {
        let made = made.transpose()?;
        if !unchanged(&self.root, &owed.photo) {
            return Ok(());
        }
        self.with(|walked| {
            let tx = walked.index.write_tx()?;
            put(&tx, &owed.photo, &owed.hash, made)?;
            Ok(tx.commit()?)
        })
    }
}

/// Whether the photo at `path` is one Android's own decoder reads nothing of, or not for sure.
fn is_the_cores(path: &Path) -> bool {
    let ext = path.extension().unwrap_or_default();
    let tiff = ["tif", "tiff"].iter().any(|t| ext.eq_ignore_ascii_case(t));
    tiff || Kind::of(path) == Some(Kind::Raw)
}

//! A RAW's embedded preview through `rawler` (user decision 2026-12-17), the decoder RAW
//! development will read through too.
//!
//! rawler maps a file with `MAP_POPULATE`, which reads all of it, so a read takes the file's
//! first [`HEAD`] bytes and the whole file only where those are not enough, as for a CR3's
//! metadata, part of which lies at its end. A head that ends inside what is read fails, since
//! rawler checks every offset against the bytes it has, and never reads as zeros.

use std::fs::File;
use std::io::Read as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

use image::metadata::Orientation;
use rawler::decoders::{Decoder, RawDecodeParams};
use rawler::rawsource::RawSource;

use crate::decode::Source;
use crate::{Error, Result};

/// What a read takes of a RAW first: the metadata and the largest preview of the ARW, CR3, NEF,
/// RAF, ORF and RW2 samples tried lie in it, all but the CR3's metadata, which takes the whole
/// file.
const HEAD: u64 = 8 << 20;

/// `path`'s largest embedded picture as it is stored, the full-size one where rawler finds one,
/// else its preview, else its thumbnail, with the orientation the RAW's metadata gives it.
pub(crate) fn preview(path: &Path) -> Result<Source> {
    let params = RawDecodeParams::default();
    let found = read(path, |file, decoder, whole| {
        // Read first, so a head that lacks it fails before a preview is decoded for nothing.
        let orientation = match decoder.raw_metadata(file, &params) {
            Ok(meta) => meta.exif.orientation,
            // The rest of the file may hold it, as a CR3's does.
            Err(e) if !whole => return Err(e),
            Err(_) => None,
        };
        let orientation = orientation.and_then(|o| Orientation::from_exif(u8::try_from(o).ok()?));
        let image = match decoder.full_image(file, &params)? {
            Some(image) => Some(image),
            None => match decoder.preview_image(file, &params)? {
                Some(image) => Some(image),
                None => decoder.thumbnail_image(file, &params)?,
            },
        };
        let Some(image) = image else {
            return Ok(None);
        };
        Ok(Some((
            image,
            orientation.unwrap_or(Orientation::NoTransforms),
        )))
    })?;
    let (image, orientation) =
        found.ok_or_else(|| Error::Decode(format!("{}: it holds no preview", path.display())))?;
    Ok(Source {
        image,
        icc: None,
        exif: None,
        xmp: None,
        iptc: None,
        orientation,
    })
}

/// What `f` reads of `path` through rawler, told whether it has the whole file, from the file's
/// head and, where that fails in a file longer than it, from the whole file. A panic, as rawler
/// has on paths a cut or damaged file leads to, fails as an error does.
fn read<T>(
    path: &Path,
    f: impl Fn(&RawSource, &dyn Decoder, bool) -> rawler::Result<T>,
) -> Result<T> {
    let attempt = |file: RawSource, whole: bool| {
        let read = catch_unwind(AssertUnwindSafe(|| {
            let decoder = rawler::get_decoder(&file)?;
            f(&file, decoder.as_ref(), whole)
        }));
        match read {
            Ok(read) => read.map_err(|e| e.to_string()),
            Err(_) => Err("its decoder panicked".to_string()),
        }
    };
    let io = |e| Error::io(path.display(), e);
    let file = File::open(path).map_err(io)?;
    let len = file.metadata().map_err(io)?.len();
    let failed = |why: String| Error::Decode(format!("{}: {why}", path.display()));
    // A placeholder, which rawler would log an error for at each of its decoders.
    if len == 0 {
        return Err(failed("it is empty".to_string()));
    }
    let mut head = Vec::new();
    file.take(HEAD).read_to_end(&mut head).map_err(io)?;
    let cut = len > HEAD;
    match attempt(
        RawSource::new_from_shared_vec(Arc::new(head)).with_path(path),
        !cut,
    ) {
        Err(_) if cut => attempt(RawSource::new(path).map_err(io)?, true).map_err(failed),
        read => read.map_err(failed),
    }
}

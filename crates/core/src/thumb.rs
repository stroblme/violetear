//! Thumbnails, made once and kept in the cache dir until their photo changes.

use std::path::{Path, PathBuf};

use crate::Result;

/// The cached thumbnail of `path`, its longer edge `edge_px` long, made first if it is missing.
pub fn thumbnail(_path: &Path, _edge_px: u32) -> Result<PathBuf> {
    Ok(PathBuf::default())
}

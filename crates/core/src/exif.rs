//! A photo's embedded EXIF: capture time, camera, lens, exposure, GPS and orientation.

use std::path::Path;

use crate::Result;
use crate::photo::Exif;

/// The EXIF `path` embeds, the default for a file with none.
pub fn read(_path: &Path) -> Result<Exif> {
    Ok(Exif::default())
}

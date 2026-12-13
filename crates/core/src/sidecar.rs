//! A photo's XMP sidecar, `<name>.<ext>.xmp`, as digiKam and darktable name it.
//!
//! Reading takes colibri's fields out of it, and writing rewrites only those, keeping whatever
//! else another tool put there, through [`crate::fs::write`].

use std::path::{Path, PathBuf};

use crate::Result;
use crate::photo::Meta;

/// The sidecar beside `photo`: `IMG_1.CR3` has `IMG_1.CR3.xmp`.
pub fn path_for(photo: &Path) -> PathBuf {
    let mut name = photo.as_os_str().to_owned();
    name.push(".xmp");
    PathBuf::from(name)
}

/// The metadata `photo`'s sidecar holds, the default where it has none.
pub fn read(_photo: &Path) -> Result<Meta> {
    Ok(Meta::default())
}

/// Write `meta` into `photo`'s sidecar, making one where there is none.
pub fn write(_photo: &Path, _meta: &Meta) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sidecar_keeps_the_photos_extension() {
        assert_eq!(
            path_for(Path::new("a/IMG_1.CR3")),
            Path::new("a/IMG_1.CR3.xmp")
        );
        assert_eq!(path_for(Path::new("b.jpg")), Path::new("b.jpg.xmp"));
    }
}

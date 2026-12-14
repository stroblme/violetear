//! A photo decoded for the loupe: through the core into linear light and a texture, else as GDK
//! reads it, else as its thumbnail, with the size in the file's pixels a zoom counts in.

use colibri_core::decode::{self, Rgba32F};
use colibri_core::{color, paths, thumb};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::path::Path;
use std::sync::Arc;

/// `path` for the screen at most `edge` pixels either way: through the core, else as GDK reads
/// it, else its thumbnail. The core's decode comes with its linear pixels, which the editor
/// renders from and which tell a zoom it can ask the core for every pixel.
pub(super) fn load(path: &Path, edge: u32) -> Result<(gdk::Texture, Option<Arc<Rgba32F>>), String> {
    let e = match decode::decode_scaled(path, edge) {
        Ok(decoded) => return Ok((texture(&decoded), Some(Arc::new(decoded.pixels)))),
        Err(e) => e,
    };
    // Each size the spec has, largest first, as one GNOME made may be of any of them.
    let thumbnail = || {
        [1024, 512, 256, 128].into_iter().find_map(|size| {
            let png = thumb::thumbnail(&paths::thumbnails_dir(), path, size).ok()?;
            gdk::Texture::from_filename(png).ok()
        })
    };
    match gdk::Texture::from_filename(path).ok().or_else(thumbnail) {
        Some(texture) => Ok((texture, None)),
        // The reason, without the path the error leads with.
        None => Err(e
            .to_string()
            .rsplit(": ")
            .next()
            .unwrap_or_default()
            .to_string()),
    }
}

/// Decoded pixels as a texture for the screen: sRGB in 8 bits, straight alpha.
pub(super) fn texture(decoded: &decode::Decoded) -> gdk::Texture {
    let (w, h) = (decoded.pixels.width, decoded.pixels.height);
    let bytes = glib::Bytes::from_owned(color::to_srgb8(&decoded.pixels));
    let format = gdk::MemoryFormat::R8g8b8a8;
    gdk::MemoryTexture::new(w as i32, h as i32, format, &bytes, w as usize * 4).upcast()
}

/// The photo's upright size as its EXIF or header gives it, `None` where neither does.
pub(super) fn upright(exif: &colibri_core::Exif) -> Option<(i32, i32)> {
    let (w, h) = (exif.width as i32, exif.height as i32);
    match (w, h, exif.orientation) {
        (0, _, _) | (_, 0, _) => None,
        (_, _, 5..=8) => Some((h, w)),
        _ => Some((w, h)),
    }
}

/// The file's upright size, from a preview `own` decoded to fit `edge`: the preview itself where
/// it was not shrunk, else the size the file gives when it has the preview's shape.
pub(super) fn full_size(own: (i32, i32), edge: u32, file: Option<(i32, i32)>) -> (i32, i32) {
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
        let turned = colibri_core::Exif {
            width: 600,
            height: 400,
            orientation: 6,
            ..Default::default()
        };
        assert_eq!(upright(&turned), Some((400, 600)));
    }
}

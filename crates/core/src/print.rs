//! A photo rendered for a printed page: decoded whole, edited as a save is, and shrunk in linear
//! light to the pixels the page holds at the printer's resolution.

use std::path::Path;

use image::{DynamicImage, Rgba32FImage};

use crate::decode::{self, Rgba32F};
use crate::develop::{self, LensInfo, Params};
use crate::{Result, color};

/// A page's photo, straight sRGB RGBA8 converted exactly, row by row from the top left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printed {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The photo at `source` rendered whole with `params`, then shrunk to fit `page`, its printable
/// area in the printer's pixels, or with `fill` to cover it. A photo smaller than that is never
/// grown, as the page scales it.
pub fn render(source: &Path, params: &Params, page: (u32, u32), fill: bool) -> Result<Printed> {
    let mut pixels = decode::decode(source)?.pixels;
    // Lens correction looks its profile up by the camera and lens the source's EXIF names.
    let lens = match params.lens.enabled {
        true => LensInfo::from(&crate::exif::read(source)?),
        false => LensInfo::default(),
    };
    develop::apply(&mut pixels, params, &lens);
    let (width, height) = (pixels.width, pixels.height);
    let image = Rgba32FImage::from_raw(width, height, pixels.data).expect("four values a pixel");
    let edge = edge((width, height), page, fill);
    let shrunk = decode::shrink(DynamicImage::ImageRgba32F(image), edge, true)?.into_rgba32f();
    let pixels = Rgba32F {
        width: shrunk.width(),
        height: shrunk.height(),
        data: shrunk.into_raw(),
    };
    Ok(Printed {
        width: pixels.width,
        height: pixels.height,
        rgba: color::to_srgb8_exact(&pixels),
    })
}

/// The longest side a photo of `size` shrinks to so it fits `page`, or covers it with `fill`,
/// never grown.
fn edge((width, height): (u32, u32), (pw, ph): (u32, u32), fill: bool) -> u32 {
    let (x, y) = (
        f64::from(pw) / f64::from(width),
        f64::from(ph) / f64::from(height),
    );
    let scale = match fill {
        true => x.max(y),
        false => x.min(y),
    };
    (f64::from(width.max(height)) * scale.min(1.0))
        .round()
        .max(1.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_fits_or_covers_its_page_and_is_never_grown() {
        // A 3:2 photo on a page of the same turn, √2:1.
        assert_eq!(edge((6000, 4000), (3508, 2480), false), 3508);
        assert_eq!(edge((6000, 4000), (3508, 2480), true), 3720);
        assert_eq!(edge((600, 400), (3508, 2480), true), 600, "not grown");
    }

    #[test]
    fn a_print_holds_the_edit_at_the_pages_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grey.png");
        image::RgbImage::from_pixel(300, 200, image::Rgb([100, 100, 100]))
            .save(&path)
            .unwrap();
        let brighter = Params {
            exposure: 1.0,
            ..Params::default()
        };
        let plain = render(&path, &Params::default(), (150, 150), false).unwrap();
        let edited = render(&path, &brighter, (150, 150), false).unwrap();
        assert_eq!((plain.width, plain.height), (150, 100));
        assert_eq!((edited.width, edited.height), (150, 100));
        assert!(plain.rgba[0].abs_diff(100) <= 1, "{}", plain.rgba[0]);
        assert!(edited.rgba[0] > 120, "{}", edited.rgba[0]);
    }
}

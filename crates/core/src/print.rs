//! A photo rendered for a printed page: decoded whole, edited as a save is, and shrunk in linear
//! light to the pixels the page holds at the printer's resolution.

use std::path::Path;

use crate::Result;
use crate::color::Space;
use crate::decode;
use crate::develop::{self, Params};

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
    let pixels = develop::render(source, params)?.pixels;
    let edge = edge((pixels.width, pixels.height), page, fill);
    let (width, height) = decode::fit(pixels.width, pixels.height, edge);
    let pixels = decode::resized(pixels, width, height, true)?;
    Ok(Printed {
        width: pixels.width,
        height: pixels.height,
        rgba: Space::srgb().rgba8(&pixels),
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

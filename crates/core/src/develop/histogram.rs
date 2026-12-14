//! The histogram the editor draws, and the curves widget draws behind its curves.

use rayon::prelude::*;

use super::Rgba32F;

/// 256 bins for each of red, green and blue and for luma, counting pixels as the display shows
/// them, in sRGB's 8-bit levels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram {
    pub red: [u32; 256],
    pub green: [u32; 256],
    pub blue: [u32; 256],
    /// Rec.709 luma of the encoded levels, as Lightroom's and darktable's histograms count it.
    pub luma: [u32; 256],
}

/// The histogram of `pixels`, the pipeline's linear Rec.2020 output, once encoded for display.
pub fn histogram(pixels: &Rgba32F) -> Histogram {
    Histogram::from_srgb8(&crate::color::to_srgb8(pixels))
}

impl Histogram {
    fn empty() -> Histogram {
        Histogram {
            red: [0; 256],
            green: [0; 256],
            blue: [0; 256],
            luma: [0; 256],
        }
    }

    /// The histogram of straight sRGB RGBA8, the bytes a texture of the result is made from, so
    /// the editor encodes its result once for both.
    pub fn from_srgb8(rgba: &[u8]) -> Histogram {
        rgba.par_chunks(4 * 64 * 1024)
            .fold(Histogram::empty, |mut h, band| {
                for p in band.as_chunks::<4>().0 {
                    let [r, g, b] = [p[0], p[1], p[2]].map(usize::from);
                    h.red[r] += 1;
                    h.green[g] += 1;
                    h.blue[b] += 1;
                    // Rec.709's weights in 256ths, which sum to 256 so white stays 255.
                    h.luma[(54 * r + 183 * g + 19 * b + 128) >> 8] += 1;
                }
                h
            })
            .reduce(Histogram::empty, |mut a, b| {
                for (a, b) in [
                    (&mut a.red, b.red),
                    (&mut a.green, b.green),
                    (&mut a.blue, b.blue),
                    (&mut a.luma, b.luma),
                ] {
                    a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
                }
                a
            })
    }
}

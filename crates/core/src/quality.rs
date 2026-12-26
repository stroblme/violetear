//! The quality scan: how sharp and how well exposed each photo looks.
//!
//! The worker's analysis pass measures every rendered photo once, from one decode at a fixed
//! size, and keeps the measures with the photo's pHash (`similar`) in the index. They are judged
//! at read time against [`Thresholds`] from the config, so a changed threshold needs no new pass.
//! A photo is only ever suggested for rejection, and nothing goes into its sidecar until the user
//! rejects it.

use std::path::Path;

use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::photo::Photo;
use crate::{Result, similar, thumb};

/// The long edge a photo is measured at, the thumbnail spec's x-large. A fixed size keeps the
/// blur measure apart from the camera's resolution, at the price of seeing only blur that still
/// shows at it, a pixel there being a dozen of a 24 MP photo's.
const EDGE: u32 = 512;

/// The luma levels at and above which a pixel is clipped white and at and below which it is
/// crushed black, within 2 % of either end, since JPEG's ringing leaves a clipped area a few
/// levels short of it.
const WHITE: usize = 250;
const BLACK: usize = 5;

/// What the analysis pass measures of a photo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Measures {
    /// The pHash `similar` groups by.
    pub phash: u64,
    /// How crisp its edges are at [`EDGE`] (`sharpness`), about 2 for a step across one pixel
    /// and 2/`w` for one spread over `w`.
    pub sharpness: f64,
    /// The share of pixels clipped white and the share crushed black.
    pub highlights: f64,
    pub shadows: f64,
    /// The mean luma, 0 to 1.
    pub brightness: f64,
}

/// What the quality scan calls blurred or badly exposed, the config's `[quality]` table.
///
/// The defaults leave every photo of the generated library alone, whose sharpness runs from 1.6
/// to 3.1, its brightness from 0.23 to 0.72 and its clipping under 1 %. Blurred by a Gaussian
/// whose σ is one or two pixels, 59 of its 64 photos fall under the blur threshold, and 56 at
/// three, while the misses are its flattest photos or lie just over it. The exposure thresholds
/// are reasoned from middle grey, since none of the photos clips.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thresholds {
    /// The sharpness under which a photo is blurred, edges about two pixels wide at [`EDGE`].
    pub blur: f64,
    /// The share of a photo clipped white over which it is overexposed, and crushed black over
    /// which it is underexposed, a quarter of the frame.
    pub clipped: f64,
    /// The mean luma, 0 to 1, under which a photo is underexposed, about 3 EV under an average
    /// scene, whose middle grey encodes to 0.46.
    pub dark: f64,
    /// The mean luma over which a photo is overexposed, about 2 EV over an average scene.
    pub bright: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            blur: 1.0,
            clipped: 0.25,
            dark: 0.15,
            bright: 0.85,
        }
    }
}

/// Why the quality scan suggests rejecting a photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    Blurred,
    Overexposed,
    Underexposed,
}

/// A photo the quality scan suggests rejecting, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suspect {
    pub photo: Photo,
    pub reasons: Vec<Reason>,
    /// The other files of its folder that share its stem, which a cull of it reaches, but for those
    /// that are suspects too and are culled on their own.
    pub partners: Vec<Photo>,
}

/// The photo at `path` as the analysis pass looks at it, an error for one that does not decode, as a
/// video or a HEIF does not yet.
pub(crate) fn pixels(path: &Path) -> Result<RgbaImage> {
    Ok(thumb::pixels(path, EDGE)?.rgba)
}

/// Measure the [`pixels`] of a photo.
pub(crate) fn measures(rgba: &RgbaImage) -> Measures {
    let width = rgba.width() as usize;
    // Rec.709 luma in 256ths, as the editor's histogram counts it.
    let luma: Vec<u8> = (rgba.pixels())
        .map(|p| {
            let [r, g, b] = [p[0], p[1], p[2]].map(u32::from);
            ((54 * r + 183 * g + 19 * b + 128) >> 8) as u8
        })
        .collect();
    let mut histogram = [0u32; 256];
    for &level in &luma {
        histogram[usize::from(level)] += 1;
    }
    let pixels = luma.len() as f64;
    let share = |bins: &[u32]| bins.iter().map(|&n| f64::from(n)).sum::<f64>() / pixels;
    let total: f64 = (histogram.iter().enumerate())
        .map(|(level, &n)| level as f64 * f64::from(n))
        .sum();
    Measures {
        phash: similar::phash(&luma, width),
        sharpness: sharpness(&luma, width),
        highlights: share(&histogram[WHITE..]),
        shadows: share(&histogram[..=BLACK]),
        brightness: total / pixels / 255.0,
    }
}

/// How crisp the edges of a luma plane `width` pixels wide are: the energy of its 4-neighbour
/// Laplacian over the energy of its gradient. Both grow alike with contrast and with how many
/// edges a photo holds, so those cancel out and leave the width of its edges, a step across one
/// pixel giving 2 and one spread over `w` pixels about 2/`w`. A plane with few edges, such as a
/// smooth gradient, is judged by its 8-bit steps and its noise, and a fine pattern blurred to a
/// ripple by the ripple's width, so either may read as sharp, and one with no edges at all reads
/// as sharp since it has nothing to judge.
fn sharpness(luma: &[u8], width: usize) -> f64 {
    let height = luma.len() / width;
    let at = |x: usize, y: usize| f64::from(luma[y * width + x]);
    let (mut laplacian, mut gradient) = (0.0, 0.0);
    for y in 1..height.saturating_sub(1) {
        for x in 1..width.saturating_sub(1) {
            let here = at(x, y);
            let l = at(x - 1, y) + at(x + 1, y) + at(x, y - 1) + at(x, y + 1) - 4.0 * here;
            let (dx, dy) = (at(x + 1, y) - here, at(x, y + 1) - here);
            laplacian += l * l;
            gradient += dx * dx + dy * dy;
        }
    }
    if gradient > 0.0 {
        laplacian / gradient
    } else {
        f64::MAX
    }
}

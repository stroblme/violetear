//! Noise reduction, sharpening and clarity, on Oklab's lightness and chroma.
//!
//! The controls are those of LightCraft's Detail panel, sharpening and luminance and colour noise
//! reduction, with clarity beside them since it falls out of the same filter.
//!
//! Oklab spaces the tones about evenly to the eye, so one noise level fits the shadows and the
//! highlights alike, where in linear light the shadows' noise would be a hundredth of the
//! highlights'. Its a and b carry the colour apart from the lightness.
//!
//! Luminance noise reduction is the guided filter of He, Sun and Tang (ECCV 2010) on lightness by
//! itself. In each small box a pixel becomes `a·L + b`, with `a` the share of the box's variance
//! above the noise's, so a flat patch is smoothed and an edge stays. It is the simplest
//! edge-preserving filter that costs the same at any radius and never reverses a gradient, as a
//! bilateral filter can. Colour noise reduction runs the same filter on a and b over a larger box,
//! guided by lightness, so colour blotches are smoothed without bleeding across the photo's edges.
//!
//! Sharpening is darktable's sharpen module, an unsharp mask on lightness alone. The detail,
//! lightness less its Gaussian blur, loses the threshold from its size and comes back amplified.
//! Clarity amplifies or takes away the detail the guided filter leaves over a far larger box, which
//! He et al. show raises local contrast without the halos of a large unsharp mask. The new
//! lightness reaches a pixel as a gain on R, G and B, which keeps its hue and saturation.
//!
//! Radii are normalised to the short edge, so a preview resembles the export shrunk to its size.
//! A preview cannot show what happens at the scale of the whole photo's pixels, though. Shrinking
//! has already averaged most of their noise away, and a radius below a preview's pixel blurs it by
//! one pixel at least, so the preview overstates noise reduction and understates sharpening.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::Rgba32F;
use super::color::Oklab;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Detail {
    /// Luminance noise reduction, from 0 to 1.
    pub luma_nr: f32,
    /// Colour noise reduction, from 0 to 1.
    pub chroma_nr: f32,
    /// How much of the detail sharpening adds back, from 0 to 1.
    pub sharpen_amount: f32,
    /// The blur's sigma, in the photo's short edge.
    pub sharpen_radius: f32,
    /// The detail too faint to sharpen, from 0 to 1.
    pub sharpen_threshold: f32,
    /// Local contrast, from −1 to 1.
    pub clarity: f32,
}

impl Default for Detail {
    fn default() -> Detail {
        Detail {
            luma_nr: 0.0,
            chroma_nr: 0.0,
            sharpen_amount: 0.0,
            // A pixel of a 24 MP photo's 4000.
            sharpen_radius: 0.000_25,
            sharpen_threshold: 0.0,
            clarity: 0.0,
        }
    }
}

impl Detail {
    pub(super) fn denoises(&self) -> bool {
        self.luma_nr > 0.0 || self.chroma_nr > 0.0
    }

    pub(super) fn sharpens(&self) -> bool {
        self.sharpen_amount != 0.0 || self.clarity != 0.0
    }

    /// Whether `a` and `b` sharpen alike, any two that do not being alike.
    pub(super) fn same_sharpening(a: &Detail, b: &Detail) -> bool {
        let key = |d: &Detail| {
            [
                d.sharpen_amount,
                d.sharpen_radius,
                d.sharpen_threshold,
                d.clarity,
            ]
        };
        key(a) == key(b) || (!a.sharpens() && !b.sharpens())
    }
}

/// The noise in Oklab lightness that full luminance noise reduction smooths away, the square
/// root of the guided filter's `eps`.
const LUMA_NOISE: f32 = 0.05;
/// The luminance filter's box radius, 3 pixels of a 24 MP photo.
const LUMA_RADIUS: f32 = 0.000_8;
/// The colour filter's box radius, 16 pixels of a 24 MP photo, since colour noise is coarse.
const CHROMA_RADIUS: f32 = 0.004;
/// The lightness variance above which the colour filter takes a box for an edge.
const CHROMA_EPS: f32 = 1e-4;
/// How many times the detail full sharpening adds back.
const SHARPEN: f32 = 2.0;
/// The detail in Oklab lightness that the full threshold leaves unsharpened.
const THRESHOLD: f32 = 0.05;
/// The clarity filter's box radius, and the lightness variance above which it keeps an edge, the
/// ε of 0.1² He et al. enhance detail with.
const CLARITY_RADIUS: f32 = 0.03;
const CLARITY_EPS: f32 = 0.01;

/// Luminance and colour noise reduction on `image` in place, part of a photo whose short edge is
/// `short` pixels.
pub(super) fn denoise(detail: &Detail, short: f32, image: &mut Rgba32F) {
    let width = image.width as usize;
    let [mut l, mut a, mut b] = planes(image);
    if detail.luma_nr > 0.0 {
        // ponytail: one guided filter over a small box smooths fine noise only. darktable's
        // denoise (profiled) takes noise apart at several scales with a wavelet soft threshold,
        // or by non-local means, which is the upgrade for heavy or coarse noise.
        let eps = (detail.luma_nr * LUMA_NOISE).powi(2);
        l = Guide::new(&l, width, radius(LUMA_RADIUS, short)).filter(None, eps);
    }
    if detail.chroma_nr > 0.0 {
        let guide = Guide::new(&l, width, radius(CHROMA_RADIUS, short));
        let s = detail.chroma_nr.min(1.0);
        for plane in [&mut a, &mut b] {
            let smooth = guide.filter(Some(plane), CHROMA_EPS);
            plane
                .par_iter_mut()
                .zip(smooth)
                .for_each(|(v, q)| *v += s * (q - *v));
        }
    }
    image
        .data
        .par_chunks_mut(4 * width)
        .enumerate()
        .for_each(|(y, row)| {
            let oklab = Oklab::new();
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let i = y * width + x;
                let [r, g, b] = oklab.rgb([l[i], a[i], b[i]]);
                *px = [r, g, b, px[3]];
            }
        });
}

/// The unsharp mask and clarity on `image` in place, part of a photo whose short edge is
/// `short` pixels.
pub(super) fn sharpen(detail: &Detail, short: f32, image: &mut Rgba32F) {
    let width = image.width as usize;
    let oklab = Oklab::new();
    let l: Vec<f32> = image
        .data
        .par_chunks(4)
        .map(|p| oklab.lab([p[0], p[1], p[2]])[0])
        .collect();
    let mut sharp = l.clone();
    if detail.sharpen_amount != 0.0 {
        let blur = gaussian(&l, width, detail.sharpen_radius * short);
        let (amount, t) = (
            detail.sharpen_amount * SHARPEN,
            detail.sharpen_threshold.max(0.0) * THRESHOLD,
        );
        sharp.par_iter_mut().zip(blur).for_each(|(v, blur)| {
            let d = *v - blur;
            *v += amount * d.signum() * (d.abs() - t).max(0.0);
        });
    }
    if detail.clarity != 0.0 {
        let r = radius(CLARITY_RADIUS, short);
        let base = Guide::new(&l, width, r).filter(None, CLARITY_EPS);
        sharp
            .par_iter_mut()
            .zip(&l)
            .zip(base)
            .for_each(|((v, l), base)| *v += detail.clarity * (l - base));
    }
    image
        .data
        .par_chunks_mut(4 * width)
        .zip(l.par_chunks(width).zip(sharp.par_chunks(width)))
        .for_each(|(row, (l, sharp))| {
            for ((px, l), sharp) in row.as_chunks_mut::<4>().0.iter_mut().zip(l).zip(sharp) {
                // Oklab is a cube root of linear light, so a gain of the ratio cubed scales its
                // lightness by the ratio and its chroma along with it.
                if *l > 0.0 {
                    let g = (sharp / l).max(0.0).powi(3);
                    *px = [px[0] * g, px[1] * g, px[2] * g, px[3]];
                }
            }
        });
}

/// How far noise reduction reads around a pixel, on a photo whose short edge is `short` pixels: a
/// guided filter's two boxes, the colour's guided by the lightness already filtered.
pub(super) fn denoise_reach(detail: &Detail, short: f32) -> i64 {
    let boxes = |on: bool, r: f32| if on { 2 * radius(r, short) } else { 0 };
    (boxes(detail.luma_nr > 0.0, LUMA_RADIUS) + boxes(detail.chroma_nr > 0.0, CHROMA_RADIUS)) as i64
}

/// How far sharpening and clarity read around a pixel, on a photo whose short edge is `short`
/// pixels: the Gaussian's three sigmas, or the clarity filter's two boxes.
pub(super) fn sharpen_reach(detail: &Detail, short: f32) -> i64 {
    let blur = match detail.sharpen_amount != 0.0 {
        true => (3.0 * detail.sharpen_radius * short).ceil() as usize,
        false => 0,
    };
    let clarity = match detail.clarity != 0.0 {
        true => 2 * radius(CLARITY_RADIUS, short),
        false => 0,
    };
    blur.max(clarity) as i64
}

/// `image`'s Oklab L, a and b as three planes.
fn planes(image: &Rgba32F) -> [Vec<f32>; 3] {
    let n = image.data.len() / 4;
    let mut out = [vec![0.0; n], vec![0.0; n], vec![0.0; n]];
    let [l, a, b] = &mut out;
    let band = 16 * 1024;
    image
        .data
        .par_chunks(4 * band)
        .zip(
            l.par_chunks_mut(band)
                .zip(a.par_chunks_mut(band).zip(b.par_chunks_mut(band))),
        )
        .for_each(|(pixels, (l, (a, b)))| {
            let oklab = Oklab::new();
            for (i, px) in pixels.as_chunks::<4>().0.iter().enumerate() {
                [l[i], a[i], b[i]] = oklab.lab([px[0], px[1], px[2]]);
            }
        });
    out
}

/// A radius normalised to `short` in whole pixels, one at least.
fn radius(normalised: f32, short: f32) -> usize {
    ((normalised * short).round() as usize).max(1)
}

/// A guide's mean and variance over each box of radius `r`, shared by every plane it filters.
struct Guide<'a> {
    plane: &'a [f32],
    width: usize,
    r: usize,
    mean: Vec<f32>,
    var: Vec<f32>,
}

impl<'a> Guide<'a> {
    fn new(plane: &'a [f32], width: usize, r: usize) -> Guide<'a> {
        let mean = box_mean(plane, width, r);
        let mut var = box_mean(&product(plane, plane), width, r);
        var.par_iter_mut()
            .zip(&mean)
            .for_each(|(v, m)| *v = (*v - m * m).max(0.0));
        Guide {
            plane,
            width,
            r,
            mean,
            var,
        }
    }

    /// `src` filtered by the guide, or the guide itself without a `src`. In each box `src` is
    /// fitted as `a·guide + b` by least squares, `a` damped by `eps`, the variance under which a
    /// box counts as flat, and each pixel takes the mean fit of the boxes over it.
    fn filter(&self, src: Option<&[f32]>, eps: f32) -> Vec<f32> {
        let mean = |v: &[f32]| box_mean(v, self.width, self.r);
        // The covariance of guide and source and the source's mean, which for the guide itself
        // are its variance and mean.
        let (mut a, mut b) = match src {
            None => (self.var.clone(), self.mean.clone()),
            Some(src) => {
                let mut cov = mean(&product(self.plane, src));
                let mean_src = mean(src);
                cov.par_iter_mut()
                    .zip(&self.mean)
                    .zip(&mean_src)
                    .for_each(|((c, m), ms)| *c -= m * ms);
                (cov, mean_src)
            }
        };
        a.par_iter_mut()
            .zip(&mut b)
            .zip(&self.var)
            .zip(&self.mean)
            .for_each(|(((a, b), var), m)| {
                *a /= var + eps;
                *b -= *a * m;
            });
        let (a, b) = (mean(&a), mean(&b));
        a.par_iter()
            .zip(b)
            .zip(self.plane)
            .map(|((a, b), g)| a * g + b)
            .collect()
    }
}

fn product(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.par_iter().zip(b).map(|(a, b)| a * b).collect()
}

/// The rows of `width` values a band of work holds.
const ROWS: usize = 32;

/// `src`, rows of `width` values, averaged over the (2r + 1)² box around each value, the edges
/// repeated. Running sums make the cost the same at any radius.
fn box_mean(src: &[f32], width: usize, r: usize) -> Vec<f32> {
    let height = src.len() / width;
    let scale = 1.0 / (2 * r + 1) as f32;
    let r = r as isize;
    let mut rows = vec![0.0; src.len()];
    rows.par_chunks_mut(width)
        .zip(src.par_chunks(width))
        .for_each(|(out, line)| {
            let at = |x: isize| line[x.clamp(0, width as isize - 1) as usize];
            let mut sum: f32 = (-r..=r).map(at).sum();
            for (x, out) in out.iter_mut().enumerate() {
                *out = sum * scale;
                sum += at(x as isize + r + 1) - at(x as isize - r);
            }
        });
    // Down each column, a running sum of rows, begun afresh for each band of rows.
    let row = |y: isize| {
        let y = y.clamp(0, height as isize - 1) as usize;
        &rows[y * width..(y + 1) * width]
    };
    let mut out = vec![0.0; src.len()];
    out.par_chunks_mut(width * ROWS)
        .enumerate()
        .for_each(|(band, out)| {
            let y0 = (band * ROWS) as isize;
            let mut sum = vec![0.0f32; width];
            for dy in -r..=r {
                sum.iter_mut().zip(row(y0 + dy)).for_each(|(s, v)| *s += v);
            }
            for (j, out) in out.chunks_mut(width).enumerate() {
                let y = y0 + j as isize;
                let (add, sub) = (row(y + r + 1), row(y - r));
                for x in 0..width {
                    out[x] = sum[x] * scale;
                    sum[x] += add[x] - sub[x];
                }
            }
        });
    out
}

/// `src`, rows of `width` values, blurred by a sampled Gaussian of `sigma` pixels out to three
/// sigmas, the edges repeated. A sigma below a pixel still blurs by its own amount, which a box
/// filter, a pixel wide at the least, could not.
fn gaussian(src: &[f32], width: usize, sigma: f32) -> Vec<f32> {
    if sigma <= 0.0 {
        return src.to_vec();
    }
    let height = src.len() / width;
    let r = (3.0 * sigma).ceil() as usize;
    let weights: Vec<f32> = (0..=2 * r)
        .map(|i| (-((i as f32 - r as f32) / sigma).powi(2) / 2.0).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    let weights: Vec<f32> = weights.iter().map(|w| w / total).collect();
    let mut rows = vec![0.0; src.len()];
    rows.par_chunks_mut(width)
        .zip(src.par_chunks(width))
        .for_each(|(out, line)| {
            let padded: Vec<f32> = (0..width + 2 * r)
                .map(|i| line[(i as isize - r as isize).clamp(0, width as isize - 1) as usize])
                .collect();
            for (k, w) in weights.iter().enumerate() {
                for (o, v) in out.iter_mut().zip(&padded[k..]) {
                    *o += w * v;
                }
            }
        });
    let row = |y: isize| {
        let y = y.clamp(0, height as isize - 1) as usize;
        &rows[y * width..(y + 1) * width]
    };
    let mut out = vec![0.0; src.len()];
    out.par_chunks_mut(width).enumerate().for_each(|(y, out)| {
        for (k, w) in weights.iter().enumerate() {
            let line = row(y as isize + k as isize - r as isize);
            for (o, v) in out.iter_mut().zip(line) {
                *o += w * v;
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::develop::tests::{noise, paint};

    /// The mean and variance of channel `c` over the pixels with `x` in `xs`.
    fn stats(image: &Rgba32F, xs: std::ops::Range<u32>, c: usize) -> (f32, f32) {
        let values: Vec<f32> = (0..image.height)
            .flat_map(|y| xs.clone().map(move |x| (x, y)))
            .map(|(x, y)| image.data[((y * image.width + x) * 4) as usize + c])
            .collect();
        let n = values.len() as f32;
        let mean = values.iter().sum::<f32>() / n;
        (
            mean,
            values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n,
        )
    }

    /// A dark grey and a light grey half, each with noise in light and in colour.
    #[test]
    fn noise_reduction_smooths_a_flat_patch_and_keeps_a_hard_edge() {
        let image = paint(400, 200, |x, y| {
            let grey = if x < 200 { 0.1 } else { 0.5 };
            let (n, m) = (noise(x, y, 1), noise(x, y, 2));
            [
                grey * (1.0 + 0.15 * n + 0.1 * m),
                grey * (1.0 + 0.15 * n),
                grey * (1.0 + 0.15 * n - 0.1 * m),
            ]
        });
        let mut out = image.clone();
        let detail = Detail {
            luma_nr: 1.0,
            chroma_nr: 1.0,
            ..Detail::default()
        };
        denoise(&detail, image.width.min(image.height) as f32, &mut out);
        for (xs, c) in [(40..160, 1), (240..360, 1), (40..160, 0), (240..360, 2)] {
            let (before, after) = (stats(&image, xs.clone(), c), stats(&out, xs.clone(), c));
            assert!(
                after.1 < 0.25 * before.1,
                "{xs:?} {c}: {after:?} from {before:?}"
            );
            assert!((after.0 - before.0).abs() < 0.02 * before.0, "{xs:?} {c}");
        }
        // The pixels either side of the edge keep 90 % of the step between the halves.
        let (left, right) = (stats(&out, 199..200, 1).0, stats(&out, 200..201, 1).0);
        assert!(right - left > 0.36, "{left} to {right}");
    }

    #[test]
    fn sharpening_steepens_an_edge_and_leaves_a_flat_patch() {
        // A soft step from 0.1 to 0.5 over ten pixels, and a flat stretch on either side.
        let image = paint(200, 20, |x, _| {
            let t = ((x as f32 - 95.0) / 10.0).clamp(0.0, 1.0);
            let v = 0.1 + 0.4 * t * t * (3.0 - 2.0 * t);
            [v, v, v]
        });
        let mut out = image.clone();
        let detail = Detail {
            sharpen_amount: 1.0,
            sharpen_radius: 0.1,
            ..Detail::default()
        };
        sharpen(&detail, image.width.min(image.height) as f32, &mut out);
        let at = |image: &Rgba32F, x: u32| image.data[(x * 4) as usize + 1];
        let slope = |image: &Rgba32F| at(image, 101) - at(image, 99);
        assert!(slope(&out) > 1.2 * slope(&image), "{}", slope(&out));
        for x in (0..60).chain(140..200) {
            assert!((at(&out, x) - at(&image, x)).abs() < 1e-5, "{x}");
        }
    }
}

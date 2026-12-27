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
//! bilateral filter can.
//!
//! Colour noise reduction is the edge-avoiding à trous wavelet of Dammertz, Sewtz, Hanika and
//! Lensch (HPG 2010), which darktable's denoise (profiled) runs too, on a and b. Each scale blurs
//! what the one before it left with the same few taps twice as far apart, so coarse blotches go at
//! the cost of a few small blurs, and a tap counts the less the further its colour or its lightness
//! lies from the pixel's. The noise shrinks from scale to scale and so does the difference that
//! still counts, which is how two tones of skin that lie closer than the noise of a pixel stay
//! apart. darktable weighs 5 × 5 taps, while here a row's five come before a column's, as Pham and
//! van Vliet split a bilateral filter (ICME 2005).
//!
//! What a coarse scale takes away beyond the noise it can hold comes back, as wavelet shrinkage
//! has it, by Gao's garrote (1998), since the blur alone draws a soft fade out into flat steps.
//! The noise is a fixed one, where darktable and RawTherapee measure the photo's, so that a part of
//! the photo comes out as the whole does.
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

use super::color::Oklab;
use super::{Rgba32F, Stage};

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
/// The difference in a and b, their distance, from which a tap no longer counts on the colour
/// filter's finest scale, some ten times what noise of 8 % in R, G and B puts into either of them.
const CHROMA_FAR: f32 = 0.45;
/// About what a scale leaves of the noise, and so of that difference on the next one.
const CHROMA_FALL: f32 = 0.35;
/// The least that difference falls to, over what coarse blotches differ by and under a step of
/// 0.06 as two tones of skin have it.
const CHROMA_NEAR: f32 = 0.045;
/// The difference in lightness from which a tap no longer counts, on every scale.
const CHROMA_LIGHT: f32 = 0.25;
/// The first scale that gives back what it took beyond the noise, and the most it takes for noise,
/// six times what noise of 8 % leaves there. Each scale after it holds half as much.
const CHROMA_BACK: u32 = 2;
const CHROMA_NOISE: f32 = 0.0216;
/// How many times the detail full sharpening adds back.
const SHARPEN: f32 = 2.0;
/// The detail in Oklab lightness that the full threshold leaves unsharpened.
const THRESHOLD: f32 = 0.05;
/// The clarity filter's box radius, and the lightness variance above which it keeps an edge, the
/// ε of 0.1² He et al. enhance detail with.
const CLARITY_RADIUS: f32 = 0.03;
const CLARITY_EPS: f32 = 0.01;

/// Planes of values the detail stages work in, which a pipeline keeps from one render to the next,
/// since planes made afresh each run cost a 2048 px preview 25–35 ms of page faults. A pipeline's
/// planes also hold what a drag of one of a stage's own sliders leaves as it was, for as long as
/// the stage's input stays, so the drag redoes only what follows from that slider.
#[derive(Default)]
pub(super) struct Planes {
    spare: Vec<Vec<f32>>,
    /// Whether the stages keep what a drag reuses, as a pipeline's do and a save's do not.
    keep: bool,
    denoised: Option<Denoised>,
    sharpened: Option<Sharpened>,
}

/// What noise reduction made of its input: the lightness filtered for `luma_nr`, and a and b with
/// what the colour filter smooths each to, which colour noise reduction only blends them towards.
struct Denoised {
    luma_nr: f32,
    lab: [Vec<f32>; 3],
    smooth: Option<[Vec<f32>; 2]>,
}

/// What sharpening made of its input: its lightness, its blur of `sigma` pixels and the base that
/// clarity lifts the detail off, each once worked out.
struct Sharpened {
    l: Vec<f32>,
    blur: Option<(f32, Vec<f32>)>,
    base: Option<Vec<f32>>,
}

impl Planes {
    /// Planes that keep what a drag reuses.
    pub(super) fn keeping() -> Planes {
        Planes {
            keep: true,
            ..Planes::default()
        }
    }

    /// A plane of `n` values, holding whatever it held before.
    fn take(&mut self, n: usize) -> Vec<f32> {
        let mut plane = self.spare.pop().unwrap_or_default();
        plane.resize(n, 0.0);
        plane
    }

    fn put(&mut self, planes: impl IntoIterator<Item = Vec<f32>>) {
        self.spare.extend(planes);
    }

    /// Let go of what `stage` kept, since its input changed.
    pub(super) fn forget(&mut self, stage: Stage) {
        match stage {
            Stage::Denoise => {
                if let Some(Denoised { lab, smooth, .. }) = self.denoised.take() {
                    self.put(lab.into_iter().chain(smooth.into_iter().flatten()));
                }
            }
            Stage::Sharpen => {
                if let Some(Sharpened { l, blur, base }) = self.sharpened.take() {
                    self.put([l].into_iter().chain(blur.map(|b| b.1)).chain(base));
                }
            }
            _ => {}
        }
    }
}

/// Luminance and colour noise reduction of `src` into `dst`, or of `dst` in place, part of a photo
/// whose short edge is `short` pixels.
pub(super) fn denoise(
    detail: &Detail,
    short: f32,
    src: Option<&Rgba32F>,
    dst: &mut Rgba32F,
    planes: &mut Planes,
) {
    let image = src.unwrap_or(&*dst);
    let width = image.width as usize;
    // A drag of colour noise reduction reuses the last run, which a lightness filtered for
    // another amount or a and b never smoothed cannot serve.
    let stale = |d: &Denoised| {
        d.luma_nr != detail.luma_nr || (detail.chroma_nr > 0.0 && d.smooth.is_none())
    };
    if planes.denoised.as_ref().is_some_and(stale) {
        planes.forget(Stage::Denoise);
    }
    let Denoised { lab, smooth, .. } = match planes.denoised.take() {
        Some(kept) => kept,
        None => {
            let n = image.data.len() / 4;
            let mut lab = [(); 3].map(|()| planes.take(n));
            let [l, a, b] = &mut lab;
            oklab_planes(&image.data, l, a, b);
            let smooth = match src {
                Some(_) => {
                    let mut work = [(); 4].map(|()| planes.take(n));
                    let slices = work.each_mut().map(|plane| &mut plane[..]);
                    let smooth = filter_noise(detail, short, width, &mut lab, slices, planes);
                    planes.put(work);
                    smooth
                }
                // In place the photo's values are not needed past their Oklab planes but for their
                // alpha, so its buffer holds the four planes the filters work in, its alpha set
                // aside unless it is opaque, and a save never holds two photos' worth here.
                None => {
                    let opaque = dst.data.par_chunks(4).all(|p| p[3] == 1.0);
                    let alpha = (!opaque).then(|| {
                        let mut alpha = planes.take(n);
                        let pixels = dst.data.par_chunks(4);
                        alpha
                            .par_iter_mut()
                            .zip(pixels)
                            .for_each(|(a, p)| *a = p[3]);
                        alpha
                    });
                    let mut work = dst.data.chunks_exact_mut(n);
                    let slices = [(); 4].map(|()| work.next().expect("four planes"));
                    let smooth = filter_noise(detail, short, width, &mut lab, slices, planes);
                    let pixels = dst.data.par_chunks_mut(4);
                    match &alpha {
                        Some(alpha) => pixels.zip(alpha).for_each(|(p, a)| p[3] = *a),
                        None => pixels.for_each(|p| p[3] = 1.0),
                    }
                    planes.put(alpha);
                    smooth
                }
            };
            Denoised {
                luma_nr: detail.luma_nr,
                lab,
                smooth,
            }
        }
    };
    let (oklab, s) = (Oklab::new(), detail.chroma_nr.min(1.0));
    let [l, a, b] = [&lab[0], &lab[1], &lab[2]];
    match &smooth {
        Some([sa, sb]) if s > 0.0 => {
            let blend = |v: f32, q: f32| v + s * (q - v);
            each(src, dst, move |i, _| {
                oklab.rgb([l[i], blend(a[i], sa[i]), blend(b[i], sb[i])])
            });
        }
        _ => each(src, dst, move |i, _| oklab.rgb([l[i], a[i], b[i]])),
    }
    planes.denoised = Some(Denoised {
        luma_nr: detail.luma_nr,
        lab,
        smooth,
    });
    if !planes.keep {
        planes.forget(Stage::Denoise);
    }
}

/// The Oklab planes `lab` with the lightness filtered and a and b smoothed as `detail` says, in
/// the planes `work`, and what a and b are smoothed to where `planes` keep it, else a and b
/// blended towards it.
fn filter_noise(
    detail: &Detail,
    short: f32,
    width: usize,
    [l, a, b]: &mut [Vec<f32>; 3],
    [mean, var, rows, fit]: [&mut [f32]; 4],
    planes: &mut Planes,
) -> Option<[Vec<f32>; 2]> {
    if detail.luma_nr > 0.0 {
        // ponytail: one guided filter over a small box smooths fine noise only. darktable's
        // denoise (profiled) takes noise apart at several scales with a wavelet soft threshold,
        // or by non-local means, which is the upgrade for heavy or coarse noise.
        let eps = (detail.luma_nr * LUMA_NOISE).powi(2);
        let r = radius(LUMA_RADIUS, short);
        guide(l, width, r, mean, var, rows);
        smooth(l, width, r, eps, mean, var, rows);
    }
    if detail.chroma_nr == 0.0 {
        return None;
    }
    // A save scales a and b to what the slider leaves of them and adds its share of the filter's
    // output there, while a pipeline sums that output up whole in planes it keeps.
    let mut kept = (planes.keep).then(|| [(); 2].map(|()| planes.take(l.len())));
    let mut level = [rows, fit];
    level[0].copy_from_slice(a);
    level[1].copy_from_slice(b);
    let (mut out, share) = match &mut kept {
        Some(kept) => (kept.each_mut().map(|plane| &mut plane[..]), 1.0),
        None => ([&mut a[..], &mut b[..]], detail.chroma_nr.min(1.0)),
    };
    for (out, level) in out.iter_mut().zip(&level) {
        (out.par_iter_mut().zip(&**level)).for_each(|(out, v)| *out = (1.0 - share) * v);
    }
    for scale in 0..chroma_scales(short) {
        colour_scale(l, width, scale, &mut level, [mean, var], &mut out, share);
    }
    for (out, level) in out.iter_mut().zip(&level) {
        (out.par_iter_mut().zip(&**level)).for_each(|(out, v)| *out += share * v);
    }
    kept
}

/// The scales the colour filter runs over, five on a 24 MP photo, whose taps reach 62 pixels.
fn chroma_scales(short: f32) -> u32 {
    (0.01 * short).log2().round().max(1.0) as u32
}

/// One scale of the colour filter on `level`, two planes with rows of `width` pixels, blurred
/// along the rows into `rows` and from there down the columns, the edges repeated. `share` of what
/// that took away beyond the noise is added to `out`.
fn colour_scale(
    l: &[f32],
    width: usize,
    scale: u32,
    [a, b]: &mut [&mut [f32]; 2],
    [rows_a, rows_b]: [&mut [f32]; 2],
    [out_a, out_b]: &mut [&mut [f32]; 2],
    share: f32,
) {
    const TAPS: [usize; 4] = [0, 1, 3, 4];
    let (height, step) = (l.len() / width, 1 << scale);
    let far = (CHROMA_FAR * CHROMA_FALL.powi(scale as i32)).max(CHROMA_NEAR);
    let along = rows_a
        .par_chunks_mut(width)
        .zip(rows_b.par_chunks_mut(width));
    along.enumerate().for_each(|(y, to)| {
        let row = [l, a, b].map(|plane| &plane[y * width..][..width]);
        let padded = row.map(|row| {
            let mut padded = vec![row[0]; width + 4 * step];
            padded[2 * step..][..width].copy_from_slice(row);
            padded[2 * step + width..].fill(row[width - 1]);
            padded
        });
        let tap = |tap| padded.each_ref().map(|row| &row[tap * step..][..width]);
        blur_alike(row, TAPS.map(tap), far, to);
    });
    let row = |y: usize| [l, &*rows_a, &*rows_b].map(|plane| &plane[y * width..][..width]);
    (a.par_chunks_mut(width).zip(b.par_chunks_mut(width)))
        .zip(out_a.par_chunks_mut(width).zip(out_b.par_chunks_mut(width)))
        .enumerate()
        .for_each(|(y, ((a, b), (out_a, out_b)))| {
            let mut to = [(); 2].map(|()| vec![0.0; width]);
            let [to_a, to_b] = &mut to;
            let tap = |tap: usize| row((y + tap * step).saturating_sub(2 * step).min(height - 1));
            blur_alike(row(y), TAPS.map(tap), far, (to_a, to_b));
            if scale >= CHROMA_BACK {
                let noise = (CHROMA_NOISE / (1 << (scale - CHROMA_BACK)) as f32).powi(2);
                for x in 0..width {
                    let (da, db) = (a[x] - to_a[x], b[x] - to_b[x]);
                    let back = share * (1.0 - noise / (da * da + db * db).max(noise));
                    out_a[x] += back * da;
                    out_b[x] += back * db;
                }
            }
            a.copy_from_slice(to_a);
            b.copy_from_slice(to_b);
        });
}

/// A row of pixels, their lightness and their two colours, blurred into `to` by the B3 spline's
/// five taps, the row itself and `taps` to both sides of it. A tap counts by Tukey's biweight of
/// how far it lies from the pixel, nothing from a difference of `far` in the colours on.
fn blur_alike(
    [l, a, b]: [&[f32]; 3],
    taps: [[&[f32]; 3]; 4],
    far: f32,
    (to_a, to_b): (&mut [f32], &mut [f32]),
) {
    let (width, light, colour) = (l.len(), CHROMA_LIGHT.powi(-2), far.powi(-2));
    // The pixel itself always counts whole.
    let mut sum = vec![6.0f32; width];
    for x in 0..width {
        (to_a[x], to_b[x]) = (6.0 * a[x], 6.0 * b[x]);
    }
    for ([tl, ta, tb], weight) in taps.into_iter().zip([1.0, 4.0, 4.0, 1.0]) {
        for x in 0..width {
            let (dl, da, db) = (l[x] - tl[x], a[x] - ta[x], b[x] - tb[x]);
            let alike = 1.0 - light * dl * dl - colour * (da * da + db * db);
            let w = weight * alike.max(0.0).powi(2);
            sum[x] += w;
            to_a[x] += w * ta[x];
            to_b[x] += w * tb[x];
        }
    }
    for x in 0..width {
        let scale = 1.0 / sum[x];
        to_a[x] *= scale;
        to_b[x] *= scale;
    }
}

/// The unsharp mask and clarity of `src` into `dst`, or of `dst` in place, part of a photo whose
/// short edge is `short` pixels.
pub(super) fn sharpen(
    detail: &Detail,
    short: f32,
    src: Option<&Rgba32F>,
    dst: &mut Rgba32F,
    planes: &mut Planes,
) {
    let image = src.unwrap_or(&*dst);
    let (width, n) = (image.width as usize, image.data.len() / 4);
    let mut kept = planes.sharpened.take().unwrap_or_else(|| {
        let mut l = planes.take(n);
        let oklab = Oklab::new();
        (l.par_chunks_mut(BAND))
            .zip(image.data.par_chunks(4 * BAND))
            .for_each(|(l, pixels)| {
                let oklab = oklab.clone();
                for (l, px) in l.iter_mut().zip(pixels.as_chunks::<4>().0) {
                    *l = oklab.lab([px[0], px[1], px[2]])[0];
                }
            });
        Sharpened {
            l,
            blur: None,
            base: None,
        }
    });
    // Clarity's base first, whose filter needs more planes than the blur, so a save holds four
    // planes at most beside the photo.
    if detail.clarity != 0.0 && kept.base.is_none() {
        let r = radius(CLARITY_RADIUS, short);
        let [mut base, mut var, mut rows] = [(); 3].map(|()| planes.take(n));
        guide(&kept.l, width, r, &mut base, &mut var, &mut rows);
        smooth_fit(width, r, CLARITY_EPS, &mut base, &mut var, &mut rows);
        // The guided filter's `a·l + b`, its `a` in `var` and its `b` in `base`, the detail
        // being what lies above it.
        (base.par_iter_mut().zip(&var))
            .zip(&kept.l)
            .for_each(|((b, a), l)| *b += a * l);
        planes.put([var, rows]);
        kept.base = Some(base);
    }
    let sigma = detail.sharpen_radius * short;
    if detail.sharpen_amount != 0.0 && kept.blur.as_ref().is_none_or(|b| b.0 != sigma) {
        let [mut blur, mut rows] = [(); 2].map(|()| planes.take(n));
        gaussian(&kept.l, width, sigma, &mut rows, &mut blur);
        if let Some((_, old)) = kept.blur.replace((sigma, blur)) {
            planes.put([old]);
        }
        planes.put([rows]);
    }
    let (amount, t) = (
        detail.sharpen_amount * SHARPEN,
        detail.sharpen_threshold.max(0.0) * THRESHOLD,
    );
    let Sharpened { l, blur, base } = &kept;
    let blur = blur.as_ref().map(|b| &b.1).filter(|_| amount != 0.0);
    let base = base.as_ref().filter(|_| detail.clarity != 0.0);
    each(src, dst, |i, rgb| {
        let l = l[i];
        let mut v = l;
        if let Some(blur) = blur {
            let d = v - blur[i];
            v += amount * d.signum() * (d.abs() - t).max(0.0);
        }
        if let Some(base) = base {
            v += detail.clarity * (l - base[i]);
        }
        // Oklab is a cube root of linear light, so a gain of the ratio cubed scales its
        // lightness by the ratio and its chroma along with it.
        if l > 0.0 {
            let g = (v / l).max(0.0).powi(3);
            rgb.map(|c| c * g)
        } else {
            rgb
        }
    });
    planes.sharpened = Some(kept);
    if !planes.keep {
        planes.forget(Stage::Sharpen);
    }
}

/// How far noise reduction reads around a pixel, on a photo whose short edge is `short` pixels: the
/// guided filter's two boxes, and the colour filter's two taps to a side on each scale, guided by
/// the lightness already filtered.
pub(super) fn denoise_reach(detail: &Detail, short: f32) -> i64 {
    let luma = match detail.luma_nr > 0.0 {
        true => 2 * radius(LUMA_RADIUS, short),
        false => 0,
    };
    let chroma = match detail.chroma_nr > 0.0 {
        true => 2 * ((1 << chroma_scales(short)) - 1),
        false => 0,
    };
    (luma + chroma) as i64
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

/// The pixels a band of work holds.
const BAND: usize = 16 * 1024;

/// The Oklab L, a and b of the RGBA `pixels` into three planes.
fn oklab_planes(pixels: &[f32], l: &mut [f32], a: &mut [f32], b: &mut [f32]) {
    (pixels.par_chunks(4 * BAND))
        .zip(
            l.par_chunks_mut(BAND)
                .zip(a.par_chunks_mut(BAND).zip(b.par_chunks_mut(BAND))),
        )
        .for_each(|(pixels, (l, (a, b)))| {
            let oklab = Oklab::new();
            for (i, px) in pixels.as_chunks::<4>().0.iter().enumerate() {
                [l[i], a[i], b[i]] = oklab.lab([px[0], px[1], px[2]]);
            }
        });
}

/// Each pixel of `src` into `dst`, or of `dst` in place, its RGB as `rgb` makes it from its index
/// and its RGB, its alpha passed on.
///
/// Each band works with its own copy of `rgb`, as [`super::map`] says why.
fn each(
    src: Option<&Rgba32F>,
    dst: &mut Rgba32F,
    rgb: impl Fn(usize, [f32; 3]) -> [f32; 3] + Sync + Clone,
) {
    if let Some(src) = src {
        (dst.width, dst.height) = (src.width, src.height);
        dst.data.resize(src.data.len(), 0.0);
    }
    let bands = dst.data.par_chunks_mut(4 * BAND).enumerate();
    match src {
        Some(src) => bands
            .zip(src.data.par_chunks(4 * BAND))
            .for_each(|((band, out), pixels)| {
                let rgb = rgb.clone();
                let pixels = pixels.as_chunks::<4>().0;
                let out = out.as_chunks_mut::<4>().0;
                for (i, (out, px)) in out.iter_mut().zip(pixels).enumerate() {
                    let [r, g, b] = rgb(band * BAND + i, [px[0], px[1], px[2]]);
                    *out = [r, g, b, px[3]];
                }
            }),
        None => bands.for_each(|(band, out)| {
            let rgb = rgb.clone();
            for (i, out) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let [r, g, b] = rgb(band * BAND + i, [out[0], out[1], out[2]]);
                *out = [r, g, b, out[3]];
            }
        }),
    }
}

/// A radius normalised to `short` in whole pixels, one at least.
fn radius(normalised: f32, short: f32) -> usize {
    ((normalised * short).round() as usize).max(1)
}

/// The guide `plane`'s mean and variance over each box of radius `r` into `mean` and `var`, which
/// the guided filter fits its boxes by, with `rows` for the box's sums.
fn guide(
    plane: &[f32],
    width: usize,
    r: usize,
    mean: &mut [f32],
    var: &mut [f32],
    rows: &mut [f32],
) {
    box_mean(|i| plane[i], width, r, rows, mean);
    box_mean(|i| plane[i] * plane[i], width, r, rows, var);
    var.par_iter_mut()
        .zip(&*mean)
        .for_each(|(v, m)| *v = (*v - m * m).max(0.0));
}

/// `plane` filtered by the guided filter with itself as the guide, from its `mean` and `var` as
/// [`guide`] makes them, `eps` the variance under which a box counts as flat. In each box the
/// plane is fitted as `a·plane + b`, and each pixel takes the mean fit of the boxes over it.
fn smooth(
    plane: &mut [f32],
    width: usize,
    r: usize,
    eps: f32,
    mean: &mut [f32],
    var: &mut [f32],
    rows: &mut [f32],
) {
    smooth_fit(width, r, eps, mean, var, rows);
    plane
        .par_iter_mut()
        .zip(var.par_iter().zip(&*mean))
        .for_each(|(g, (a, b))| *g = a * *g + b);
}

/// The mean fit [`smooth`] lays over each pixel, its `a` into `var` and its `b` into `mean`.
fn smooth_fit(
    width: usize,
    r: usize,
    eps: f32,
    mean: &mut [f32],
    var: &mut [f32],
    rows: &mut [f32],
) {
    // For the guide itself its covariance with the plane is its variance and the plane's mean its
    // own.
    var.par_iter_mut().zip(&mut *mean).for_each(|(a, b)| {
        *a /= *a + eps;
        *b -= *a * *b;
    });
    box_in_place(var, width, r, rows);
    box_in_place(mean, width, r, rows);
}

/// The rows of `width` values a band of work holds.
const ROWS: usize = 32;

/// The values `value` gives by their index, rows of `width`, averaged over the (2r + 1)² box
/// around each into `out`, the edges repeated, with `rows` for the sums along each row. Running
/// sums make the cost the same at any radius.
fn box_mean(
    value: impl Fn(usize) -> f32 + Sync,
    width: usize,
    r: usize,
    rows: &mut [f32],
    out: &mut [f32],
) {
    box_rows(value, width, r, rows);
    box_columns(rows, width, r, out);
}

/// `plane` averaged over boxes as [`box_mean`] does, in place.
fn box_in_place(plane: &mut [f32], width: usize, r: usize, rows: &mut [f32]) {
    box_rows(|i| plane[i], width, r, rows);
    box_columns(rows, width, r, plane);
}

/// Along each row, the means over `2r + 1` values of what `value` gives.
fn box_rows(value: impl Fn(usize) -> f32 + Sync, width: usize, r: usize, rows: &mut [f32]) {
    let scale = 1.0 / (2 * r + 1) as f32;
    let r = r as isize;
    rows.par_chunks_mut(width).enumerate().for_each(|(y, out)| {
        let at = |x: isize| value(y * width + x.clamp(0, width as isize - 1) as usize);
        let mut sum: f32 = (-r..=r).map(at).sum();
        for (x, out) in out.iter_mut().enumerate() {
            *out = sum * scale;
            sum += at(x as isize + r + 1) - at(x as isize - r);
        }
    });
}

/// Down each column of `rows`, the means over `2r + 1` rows into `out`, a running sum of rows
/// begun afresh for each band of rows.
fn box_columns(rows: &[f32], width: usize, r: usize, out: &mut [f32]) {
    let height = rows.len() / width;
    let scale = 1.0 / (2 * r + 1) as f32;
    let r = r as isize;
    let row = |y: isize| {
        let y = y.clamp(0, height as isize - 1) as usize;
        &rows[y * width..(y + 1) * width]
    };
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
}

/// `src`, rows of `width` values, blurred by a sampled Gaussian of `sigma` pixels out to three
/// sigmas into `out`, the edges repeated, with `rows` for the blur along each row. A sigma below
/// a pixel still blurs by its own amount, which a box filter, a pixel wide at the least, could
/// not.
fn gaussian(src: &[f32], width: usize, sigma: f32, rows: &mut [f32], out: &mut [f32]) {
    if sigma <= 0.0 {
        out.copy_from_slice(src);
        return;
    }
    let height = src.len() / width;
    let r = (3.0 * sigma).ceil() as usize;
    let weights: Vec<f32> = (0..=2 * r)
        .map(|i| (-((i as f32 - r as f32) / sigma).powi(2) / 2.0).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    let weights: Vec<f32> = weights.iter().map(|w| w / total).collect();
    rows.par_chunks_mut(width)
        .zip(src.par_chunks(width))
        .for_each(|(out, line)| {
            let padded: Vec<f32> = (0..width + 2 * r)
                .map(|i| line[(i as isize - r as isize).clamp(0, width as isize - 1) as usize])
                .collect();
            out.fill(0.0);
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
    out.par_chunks_mut(width).enumerate().for_each(|(y, out)| {
        out.fill(0.0);
        for (k, w) in weights.iter().enumerate() {
            let line = row(y as isize + k as isize - r as isize);
            for (o, v) in out.iter_mut().zip(line) {
                *o += w * v;
            }
        }
    });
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
        let short = image.width.min(image.height) as f32;
        denoise(&detail, short, None, &mut out, &mut Planes::default());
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

    /// Two colours of one lightness, a red and a green, each with noise in colour, and a stripe
    /// narrower than the filter's box.
    #[test]
    fn colour_noise_reduction_keeps_an_edge_between_colours_of_equal_lightness() {
        let oklab = Oklab::new();
        let red = |x: u32| x < 200 || (300..306).contains(&x);
        let image = paint(400, 2000, |x, y| {
            let a = if red(x) { 0.1 } else { -0.1 };
            oklab.rgb([0.6, a + 0.03 * noise(x, y, 1), 0.05 + 0.03 * noise(x, y, 2)])
        });
        let mut out = image.clone();
        let detail = Detail {
            chroma_nr: 1.0,
            ..Detail::default()
        };
        denoise(&detail, 2000.0, None, &mut out, &mut Planes::default());
        let a = |x: usize| {
            let pixels = out.data.as_chunks::<4>().0.iter().skip(x).step_by(400);
            let sum: f32 = pixels.map(|p| oklab.lab([p[0], p[1], p[2]])[1]).sum();
            sum / 2000.0
        };
        for x in [100, 199, 303] {
            assert!((a(x) - 0.1).abs() < 0.02, "{x}: {}", a(x));
        }
        for x in [200, 201, 299, 306] {
            assert!((a(x) + 0.1).abs() < 0.02, "{x}: {}", a(x));
        }
        for c in [0, 1, 2] {
            let (before, after) = (stats(&image, 40..160, c), stats(&out, 40..160, c));
            assert!(after.1 < 0.25 * before.1, "{c}: {after:?} from {before:?}");
        }
    }

    /// Two tones of one lightness 0.06 apart in a, about as two tones of skin are, and a soft fade
    /// beside them, under noise of 2 and of 8 % in R, G and B, whose own spread in a is 0.01 and
    /// 0.04.
    #[test]
    fn colour_noise_reduction_keeps_two_close_tones_and_a_fade() {
        let oklab = Oklab::new();
        let clean = |x: u32| match x {
            0..200 => 0.03,
            200..400 => -0.03,
            _ => -0.03 + 0.001 * (x - 400).min(200) as f32,
        };
        for percent in [2.0, 8.0] {
            let amount = percent / 100.0 * 3f32.sqrt();
            let image = paint(800, 2000, |x, y| {
                let rgb = oklab.rgb([0.8, clean(x), 0.05]);
                std::array::from_fn(|c| rgb[c] + amount * noise(x, y, 11 + c as u32))
            });
            let mut out = image.clone();
            let detail = Detail {
                chroma_nr: 1.0,
                ..Detail::default()
            };
            denoise(&detail, 2000.0, None, &mut out, &mut Planes::default());
            // The mean and spread of a down a column.
            let a = |image: &Rgba32F, x: u32| {
                let pixels = image.data.as_chunks::<4>().0.iter().skip(x as usize);
                let a = pixels
                    .step_by(800)
                    .map(|p| oklab.lab([p[0], p[1], p[2]])[1]);
                let (sum, squares) = a.fold((0.0, 0.0), |(s, q), a| (s + a, q + a * a));
                let mean = sum / 2000.0;
                (mean, (squares / 2000.0 - mean * mean).sqrt())
            };
            let step = |by: u32| (a(&out, 200 - by).0 - a(&out, 199 + by).0) / 0.06;
            assert!(step(1) > 0.35, "{percent} %: {}", step(1));
            assert!(step(4) > 0.85, "{percent} %: {}", step(4));
            for x in (400..620).step_by(10) {
                let off = a(&out, x).0 - a(&image, x).0;
                assert!(off.abs() < 0.01, "{percent} % at {x}: {off}");
            }
            let left = a(&out, 100).1 / a(&image, 100).1;
            assert!(left < 0.12, "{percent} %: {left}");
        }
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
        let short = image.width.min(image.height) as f32;
        sharpen(&detail, short, None, &mut out, &mut Planes::default());
        let at = |image: &Rgba32F, x: u32| image.data[(x * 4) as usize + 1];
        let slope = |image: &Rgba32F| at(image, 101) - at(image, 99);
        assert!(slope(&out) > 1.2 * slope(&image), "{}", slope(&out));
        for x in (0..60).chain(140..200) {
            assert!((at(&out, x) - at(&image, x)).abs() < 1e-5, "{x}");
        }
    }
}

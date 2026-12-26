//! Colour conversion through moxcms, from a file's profile into the engine's linear Rec.2020 and
//! from there to an sRGB display.

use std::sync::Arc;

use image::DynamicImage;
use moxcms::{
    CicpColorPrimaries, CicpProfile, CmsError, ColorProfile, DataColorSpace, Layout,
    MatrixCoefficients, ToneReprCurve, TransferCharacteristics, TransformOptions,
};
use rayon::prelude::*;

use crate::decode::Rgba32F;

/// The values one rayon task converts, a whole number of RGBA pixels.
const BAND: usize = 4 * 16 * 1024;

/// The engine's working space, Rec.2020 primaries with a linear transfer. moxcms's own
/// `new_bt2020` carries the BT.709 curve, so it is built from CICP instead.
fn linear_rec2020() -> ColorProfile {
    ColorProfile::new_from_cicp(CicpProfile {
        color_primaries: CicpColorPrimaries::Bt2020,
        transfer_characteristics: TransferCharacteristics::Linear,
        matrix_coefficients: MatrixCoefficients::Identity,
        full_range: true,
    })
}

/// The profile a PNG's pixels are in, as the PNG specification ranks the chunks that say so: its
/// cICP where moxcms makes a profile of it, else its iCCP (`icc`), else sRGB where its sRGB chunk
/// says so or nothing does, else the curve of its gAMA with the primaries of its cHRM, or sRGB's
/// without one. `None` stands for sRGB, as for a file without a profile.
pub(crate) fn png_profile(info: &png::Info, icc: Option<Vec<u8>>) -> Option<Vec<u8>> {
    let cicp = (info.coding_independent_code_points)
        .filter(|c| c.matrix_coefficients == 0 && c.is_video_full_range_image)
        .and_then(|c| {
            Some(ColorProfile::new_from_cicp(CicpProfile {
                color_primaries: c.color_primaries.try_into().ok()?,
                transfer_characteristics: c.transfer_function.try_into().ok()?,
                matrix_coefficients: MatrixCoefficients::Identity,
                full_range: true,
            }))
        })
        // One of a transfer moxcms has no curve for, as PQ's or HLG's, is passed over.
        .filter(ColorProfile::is_matrix_shaper);
    if let Some(cicp) = cicp {
        return cicp.encode().ok().or(icc);
    }
    if icc.is_some() || info.srgb.is_some() {
        return icc;
    }
    let gamma = info
        .gama_chunk
        .map(|g| g.into_value())
        .filter(|&g| g > 0.0)?;
    let mut profile = ColorProfile::new_srgb();
    if let Some(c) = &info.chrm_chunk {
        let xy = |(x, y): (png::ScaledFloat, png::ScaledFloat)| {
            moxcms::Chromaticity::new(x.into_value(), y.into_value())
        };
        let primaries = moxcms::ColorPrimaries {
            red: xy(c.red),
            green: xy(c.green),
            blue: xy(c.blue),
        };
        profile.update_rgb_colorimetry(xy(c.white).to_xyyb(), primaries);
    }
    // gAMA holds the exponent that encoded the samples, so the curve that decodes them is its
    // inverse, and the sRGB code points must not stand in for it.
    profile.cicp = None;
    let curve = ToneReprCurve::Parametric(vec![1.0 / gamma]);
    for trc in [
        &mut profile.red_trc,
        &mut profile.green_trc,
        &mut profile.blue_trc,
    ] {
        *trc = Some(curve.clone());
    }
    profile.encode().ok()
}

/// What `create` makes from the profile in `icc`, or from sRGB for a file without one. A grey
/// profile counts as [`grey_as_rgb`] makes it. A profile that does not parse or convert, or is
/// CMYK while the pixels are RGB, is read as sRGB too and taken out of `icc`, so that a save does
/// not tag the pixels with it.
fn from_file<T: ?Sized>(
    icc: &mut Option<Vec<u8>>,
    create: impl Fn(&ColorProfile) -> Result<Arc<T>, CmsError>,
) -> Arc<T> {
    let parsed = icc
        .as_deref()
        .and_then(|icc| ColorProfile::new_from_slice(icc).ok())
        .map(grey_as_rgb)
        .filter(|p| p.color_space == DataColorSpace::Rgb)
        .map(parametric);
    if let Some(transform) = parsed.and_then(|p| create(&p).ok()) {
        return transform;
    }
    if icc.take().is_some() {
        tracing::debug!("reading a colour profile moxcms cannot convert from as sRGB");
    }
    create(&ColorProfile::new_srgb()).expect("a transform between moxcms's own profiles")
}

/// An RGB profile that takes the greys of a grey `profile`, red, green and blue equal, to the
/// neutrals it takes them to, through its curve on sRGB's primaries, since a grey photo's pixels
/// reach moxcms here as RGB. Any other profile comes back as it is.
fn grey_as_rgb(profile: ColorProfile) -> ColorProfile {
    let Some(curve) = profile
        .gray_trc
        .as_ref()
        .filter(|_| profile.color_space == DataColorSpace::Gray)
    else {
        return profile;
    };
    let mut rgb = ColorProfile::new_srgb();
    rgb.cicp = None;
    for trc in [&mut rgb.red_trc, &mut rgb.green_trc, &mut rgb.blue_trc] {
        *trc = Some(curve.clone());
    }
    rgb
}

/// Whether `icc` is a CMYK profile, by the colour space its header names.
pub(crate) fn is_cmyk(icc: &[u8]) -> bool {
    icc.get(16..20) == Some(b"CMYK")
}

/// CMYK `ink`, four values a pixel from none to full, converted from the CMYK profile in `icc`
/// into 16-bit RGB on Rec.2020's primaries with BT.709's curve, wide enough for any ink and fine
/// enough in the shadows, beside that space's profile, which then stands for the file's. `None`
/// for a profile moxcms cannot convert from.
pub(crate) fn from_cmyk(
    (width, height, ink): (u32, u32, Vec<u16>),
    icc: &[u8],
) -> Option<(DynamicImage, Vec<u8>)> {
    let rgb = ColorProfile::new_bt2020();
    // moxcms takes four channels of ink as it takes RGBA.
    let transform = ColorProfile::new_from_slice(icc)
        .ok()?
        .create_transform_16bit(Layout::Rgba, &rgb, Layout::Rgb, TransformOptions::default())
        .ok()?;
    let mut out = vec![0; ink.len() / 4 * 3];
    out.par_chunks_mut(BAND / 4 * 3)
        .zip(ink.par_chunks(BAND))
        .for_each(|(out, ink)| transform.transform(ink, out).expect("whole pixels"));
    let image = image::ImageBuffer::from_raw(width, height, out)?;
    Some((DynamicImage::ImageRgb16(image), rgb.encode().ok()?))
}

/// moxcms's own sRGB for `profile` where it is sRGB with its curves stored as samples, as older
/// embedded profiles are (HP's of 1998 among them), which moxcms would convert through tables
/// about 1.5 % off in deep shadows, and `profile` itself otherwise. Its colorants match sRGB's to
/// within the rounding of other adaptations to D50, and its samples the sRGB curve to within 0.1 %
/// of white, far closer than a gamma of 2.2 comes.
fn parametric(profile: ColorProfile) -> ColorProfile {
    let srgb = ColorProfile::new_srgb();
    let near = |a: moxcms::Xyzd, b: moxcms::Xyzd| {
        [a.x - b.x, a.y - b.y, a.z - b.z]
            .iter()
            .all(|d| d.abs() < 3e-3)
    };
    let curve = |x: f64| match x <= 0.04045 {
        true => x / 12.92,
        false => ((x + 0.055) / 1.055).powf(2.4),
    };
    let sampled = |trc: &Option<ToneReprCurve>| match trc {
        Some(ToneReprCurve::Lut(lut)) if lut.len() > 1 => {
            (lut.iter().enumerate()).all(|(i, &v)| {
                let x = i as f64 / (lut.len() - 1) as f64;
                (f64::from(v) / 65535.0 - curve(x)).abs() < 1e-3
            })
        }
        _ => false,
    };
    let colorants = [
        (profile.red_colorant, srgb.red_colorant),
        (profile.green_colorant, srgb.green_colorant),
        (profile.blue_colorant, srgb.blue_colorant),
    ];
    let srgb_like = colorants.iter().all(|&(a, b)| near(a, b))
        && [&profile.red_trc, &profile.green_trc, &profile.blue_trc]
            .into_iter()
            .all(sampled)
        && profile.lut_a_to_b_perceptual.is_none()
        && profile.lut_a_to_b_colorimetric.is_none();
    if srgb_like { srgb } else { profile }
}

/// Exact float conversion when `precise`, keeping values below 0 and above 1. Otherwise moxcms
/// works through 14-bit tables and clips, about six times faster.
fn options(precise: bool) -> TransformOptions {
    TransformOptions {
        allow_extended_range_rgb_xyz: precise,
        ..TransformOptions::default()
    }
}

/// `image` converted from `icc`'s profile into straight linear Rec.2020 RGBA.
///
/// The conversion is exact wherever moxcms recognises a profile's curve as a formula, which an
/// sRGB profile whose curve is stored as samples gets by [`parametric`]. Any other sampled curve
/// goes through tables, about 1.5 % off in deep shadows.
pub(crate) fn to_linear(image: &DynamicImage, icc: &mut Option<Vec<u8>>) -> Vec<f32> {
    let unit8 = |v: u8| f32::from(v) / 255.0;
    let unit16 = |v: u16| f32::from(v) / 65535.0;
    match image {
        DynamicImage::ImageRgb8(i) => linear(i, Layout::Rgb, icc, unit8),
        DynamicImage::ImageRgba8(i) => linear(i, Layout::Rgba, icc, unit8),
        DynamicImage::ImageRgb16(i) => linear(i, Layout::Rgb, icc, unit16),
        DynamicImage::ImageRgba16(i) => linear(i, Layout::Rgba, icc, unit16),
        DynamicImage::ImageRgb32F(i) => linear(i, Layout::Rgb, icc, |v| v),
        DynamicImage::ImageRgba32F(i) => linear(i, Layout::Rgba, icc, |v| v),
        // Grey, which photos rarely are, as RGBA first.
        grey => to_linear(&DynamicImage::ImageRgba32F(grey.to_rgba32f()), icc),
    }
}

/// `samples`, RGB or RGBA as `layout` says, converted a band of pixels per rayon task, each
/// band's samples brought to 0–1 by `unit` on the way.
fn linear<T: Copy + Sync>(
    samples: &[T],
    layout: Layout,
    icc: &mut Option<Vec<u8>>,
    unit: impl Fn(T) -> f32 + Sync,
) -> Vec<f32> {
    let rec2020 = linear_rec2020();
    let transform = from_file(icc, |p| {
        p.create_transform_f32(layout, &rec2020, Layout::Rgba, options(true))
    });
    let channels = layout.channels();
    let mut out = vec![0.0; samples.len() / channels * 4];
    out.par_chunks_mut(BAND)
        .zip(samples.par_chunks(BAND / 4 * channels))
        .for_each(|(out, samples)| {
            let src: Vec<f32> = samples.iter().map(|&v| unit(v)).collect();
            // Bands are whole pixels, the only thing a transform checks.
            transform.transform(&src, out).expect("whole pixels");
        });
    out
}

/// Convert straight RGBA8 `data` from `icc`'s profile to sRGB through moxcms's 8-bit tables, which
/// suit a thumbnail. A file without a profile is sRGB already.
pub(crate) fn to_srgb8_fast(data: &mut [u8], icc: &mut Option<Vec<u8>>) {
    if icc.is_none() {
        return;
    }
    let srgb = ColorProfile::new_srgb();
    let transform = from_file(icc, |p| {
        p.create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgba, options(false))
    });
    let src = data.to_vec();
    transform.transform(&src, data).expect("whole pixels");
}

/// The sRGB colour `rgb` in the engine's linear Rec.2020, converted exactly.
pub(crate) fn srgb8_to_linear(rgb: [u8; 3]) -> [f32; 3] {
    let transform = (ColorProfile::new_srgb())
        .create_transform_f32(Layout::Rgb, &linear_rec2020(), Layout::Rgb, options(true))
        .expect("a transform between moxcms's own profiles");
    let mut out = [0.0; 3];
    (transform.transform(&rgb.map(|v| f32::from(v) / 255.0), &mut out)).expect("one pixel");
    out
}

/// `pixels` for an sRGB display, straight RGBA8, colours outside sRGB clipped.
pub fn to_srgb8(pixels: &Rgba32F) -> Vec<u8> {
    to_srgb(pixels, false, |v| (v * 255.0).round() as u8)
}

/// `pixels` as straight sRGB RGBA8, converted exactly, for an 8-bit save.
pub(crate) fn to_srgb8_exact(pixels: &Rgba32F) -> Vec<u8> {
    to_srgb(pixels, true, |v| (v * 255.0).round() as u8)
}

/// `pixels` as straight sRGB RGBA16, converted exactly, for a save.
pub(crate) fn to_srgb16(pixels: &Rgba32F) -> Vec<u16> {
    to_srgb(pixels, true, |v| (v * 65535.0).round() as u16)
}

/// How far a colour's channels may lie apart in linear light and still count as none, as a share
/// of the largest, or of [`GREY_FLOOR`] below it. It is about one 16-bit level at white and half
/// one at black, and what the engine's f32 maths leaves of a grey stays under it.
const GREY: f32 = 3e-5;
const GREY_FLOOR: f32 = 0.02;

/// `pixels` converted to sRGB, clipped to 0–1 and quantised value by value, a pixel without colour
/// to three equal values, which the noise in its last digits could round apart otherwise.
fn to_srgb<T: Copy + Default + Send>(
    pixels: &Rgba32F,
    precise: bool,
    quantise: impl Fn(f32) -> T + Sync,
) -> Vec<T> {
    let srgb = ColorProfile::new_srgb();
    // Both are matrix-shaper profiles of moxcms's own, which it always converts between.
    let transform = linear_rec2020()
        .create_transform_f32(Layout::Rgba, &srgb, Layout::Rgba, options(precise))
        .expect("a transform between moxcms's own profiles");
    let mut out = vec![T::default(); pixels.data.len()];
    out.par_chunks_mut(BAND)
        .zip(pixels.data.par_chunks(BAND))
        .for_each(|(out, linear)| {
            let mut encoded = vec![0.0; linear.len()];
            // Bands are whole pixels, the only thing a transform checks.
            transform
                .transform(linear, &mut encoded)
                .expect("whole pixels");
            let pixels = (encoded.as_chunks_mut::<4>().0.iter_mut()).zip(linear.as_chunks::<4>().0);
            for (out, (encoded, &[r, g, b, _])) in out.as_chunks_mut::<4>().0.iter_mut().zip(pixels)
            {
                let (low, high) = (r.min(g).min(b), r.max(g).max(b));
                if high - low <= GREY * high.max(GREY_FLOOR) {
                    (encoded[0], encoded[2]) = (encoded[1], encoded[1]);
                }
                *out = encoded.map(|v| quantise(v.clamp(0.0, 1.0)));
            }
        });
    out
}

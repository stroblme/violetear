//! Colour conversion through moxcms, from a file's profile into the engine's linear Rec.2020 and
//! from there to an sRGB display.

use std::sync::Arc;

use moxcms::{
    CicpColorPrimaries, CicpProfile, CmsError, ColorProfile, DataColorSpace, Layout,
    MatrixCoefficients, TransferCharacteristics, TransformOptions,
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

/// What `create` makes from `icc`'s profile, or from sRGB for a file without one. A profile that
/// does not parse or convert, or is grey or CMYK while `image` hands out RGB, is read as sRGB too.
fn from_file<T: ?Sized>(
    icc: Option<&[u8]>,
    create: impl Fn(&ColorProfile) -> Result<Arc<T>, CmsError>,
) -> Arc<T> {
    let parsed = icc
        .and_then(|icc| ColorProfile::new_from_slice(icc).ok())
        .filter(|p| p.color_space == DataColorSpace::Rgb);
    if let Some(transform) = parsed.and_then(|p| create(&p).ok()) {
        return transform;
    }
    if icc.is_some() {
        tracing::debug!("reading a colour profile moxcms cannot convert from as sRGB");
    }
    create(&ColorProfile::new_srgb()).expect("a transform between moxcms's own profiles")
}

/// Exact float conversion when `precise`, keeping values below 0 and above 1. Otherwise moxcms
/// works through 14-bit tables and clips, about six times faster.
fn options(precise: bool) -> TransformOptions {
    TransformOptions {
        allow_extended_range_rgb_xyz: precise,
        ..TransformOptions::default()
    }
}

/// Convert straight RGBA `data` in 0–1 from `icc`'s profile to linear Rec.2020, exactly, a band of
/// pixels per rayon task.
pub(crate) fn to_linear(data: &mut [f32], icc: Option<&[u8]>) {
    let rec2020 = linear_rec2020();
    let transform = from_file(icc, |p| {
        p.create_transform_f32(Layout::Rgba, &rec2020, Layout::Rgba, options(true))
    });
    data.par_chunks_mut(BAND).for_each(|band| {
        let src = band.to_vec();
        // Bands are whole pixels, the only thing a transform checks.
        transform.transform(&src, band).expect("whole pixels");
    });
}

/// Convert straight RGBA8 `data` from `icc`'s profile to sRGB through moxcms's 8-bit tables, which
/// suit a thumbnail. A file without a profile is sRGB already.
pub(crate) fn to_srgb8_fast(data: &mut [u8], icc: Option<&[u8]>) {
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

/// `pixels` for an sRGB display, straight RGBA8, colours outside sRGB clipped.
pub fn to_srgb8(pixels: &Rgba32F) -> Vec<u8> {
    to_srgb(pixels, false, |v| (v * 255.0).round() as u8)
}

/// `pixels` as straight sRGB RGBA16, converted exactly, for a save.
pub fn to_srgb16(pixels: &Rgba32F) -> Vec<u16> {
    to_srgb(pixels, true, |v| (v * 65535.0).round() as u16)
}

/// `pixels` converted to sRGB, clipped to 0–1 and quantised value by value.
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
            for (o, v) in out.iter_mut().zip(encoded) {
                *o = quantise(v.clamp(0.0, 1.0));
            }
        });
    out
}

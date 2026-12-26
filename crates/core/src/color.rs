//! Colour conversion through moxcms, from a file's profile into the engine's linear Rec.2020 and
//! from there to an sRGB display or into the space a save is written in.

use std::sync::Arc;

use image::DynamicImage;
use moxcms::{
    CicpColorPrimaries, CicpProfile, CmsError, ColorProfile, DataColorSpace, Layout,
    MatrixCoefficients, ProfileClass, ToneCurveEvaluator, ToneReprCurve, TransferCharacteristics,
    TransformOptions,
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
        return encoded(&cicp).or(icc);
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
    encoded(&profile)
}

/// `profile` as moxcms encodes it but as libpng accepts it, its PCS illuminant exactly the D50
/// libpng compares with and each tag starting on a multiple of four bytes, where moxcms writes its
/// own D50 and lets a tag follow a description of odd length.
///
/// Its creation date is the day colibri first wrote one, 2026-12-19, where moxcms stamps the time
/// of the save, which the profile never meant, so two saves of one edit compare equal byte for
/// byte.
fn encoded(profile: &ColorProfile) -> Option<Vec<u8>> {
    let icc = profile.encode().ok()?;
    let be = |at: usize| u32::from_be_bytes(icc[at..at + 4].try_into().unwrap()) as usize;
    let count = be(128);
    let mut out = icc[..132 + 12 * count].to_vec();
    for entry in (132..).step_by(12).take(count) {
        let (at, len) = (be(entry + 4), be(entry + 8));
        out.resize(out.len().next_multiple_of(4), 0);
        let start = (out.len() as u32).to_be_bytes();
        out[entry + 4..entry + 8].copy_from_slice(&start);
        out.extend_from_slice(&icc[at..at + len]);
    }
    out.resize(out.len().next_multiple_of(4), 0);
    let len = (out.len() as u32).to_be_bytes();
    out[..4].copy_from_slice(&len);
    // Year, month, day, hours, minutes and seconds, each a big-endian u16.
    out[24..36].copy_from_slice(&[0x07, 0xEA, 0, 12, 0, 19, 0, 0, 0, 0, 0, 0]);
    // ICC.1's D50, 0.9642, 1 and 0.8249 in s15Fixed16.
    out[68..80].copy_from_slice(&[0, 0, 0xF6, 0xD6, 0, 1, 0, 0, 0, 0, 0xD3, 0x2D]);
    Some(out)
}

/// moxcms's sRGB profile, which every save in sRGB is tagged with.
pub(crate) fn srgb_profile() -> Vec<u8> {
    encoded(&ColorProfile::new_srgb()).expect("moxcms encodes its own sRGB")
}

/// The space a save is written in and the profile that tags it.
pub(crate) struct Space {
    /// What moxcms converts into, sRGB or a space's linear light, which `curve` then encodes.
    profile: ColorProfile,
    /// Apart from the conversion, as moxcms's gamma takes a colour outside the space, negative in
    /// its linear light, for a positive one, where it has to be clipped first.
    curve: Option<Curve>,
    pub icc: Vec<u8>,
}

type Curve = Box<dyn ToneCurveEvaluator + Send + Sync>;

impl Space {
    pub(crate) fn srgb() -> Space {
        Space {
            profile: ColorProfile::new_srgb(),
            curve: None,
            icc: srgb_profile(),
        }
    }

    /// The space of the profile `icc` where it is one made to see photos in, as Display P3, Adobe
    /// RGB, Rec.2020 and ProPhoto are: a display's, of a matrix and one curve for all three
    /// channels, whose equal values are neutral. `None` for a device's own tables or curves, for a
    /// linear space, whose shadows 8 bits leave a few steps, and HDR's, and for sRGB, which a save
    /// tags with [`srgb_profile`] whichever the original held.
    pub(crate) fn of(icc: Vec<u8>) -> Option<Space> {
        let mut profile = parametric(ColorProfile::new_from_slice(&icc).ok()?);
        let tables = [
            &profile.lut_a_to_b_perceptual,
            &profile.lut_a_to_b_colorimetric,
            &profile.lut_a_to_b_saturation,
            &profile.lut_b_to_a_perceptual,
            &profile.lut_b_to_a_colorimetric,
            &profile.lut_b_to_a_saturation,
        ];
        let white = (profile.colorant_matrix().v).map(|row| row.iter().sum::<f64>());
        let neutral =
            (white.iter().zip([0.9642, 1.0, 0.8249])).all(|(w, d50)| (w - d50).abs() < 3e-3);
        let curve = profile.red_trc.as_ref()?;
        let one_curve = [&profile.green_trc, &profile.blue_trc]
            .iter()
            .all(|trc| trc.as_ref() == Some(curve));
        // Half way up sRGB's lies at 0.21 and ProPhoto's at 0.29, a linear one's at 0.5 and PQ's
        // and HLG's under 0.1.
        let middle = curve.make_linear_evaluator().ok()?.evaluate_value(0.5);
        let seen = profile.profile_class == ProfileClass::DisplayDevice
            && profile.is_matrix_shaper()
            && tables.iter().all(|table| table.is_none())
            && (neutral && one_curve && (0.1..0.4).contains(&middle))
            && !is_srgb(&profile);
        let encoding = curve.make_gamma_evaluator().ok().filter(|_| seen)?;
        let linear = Some(ToneReprCurve::Lut(Vec::new()));
        profile.red_trc.clone_from(&linear);
        profile.green_trc.clone_from(&linear);
        profile.blue_trc = linear;
        profile.cicp = None;
        Some(Space {
            profile,
            curve: Some(encoding),
            icc,
        })
    }

    /// `pixels` as straight RGBA8 in this space, converted exactly, for a save or a print.
    pub(crate) fn rgba8(&self, pixels: &Rgba32F) -> Vec<u8> {
        encode(pixels, self, true, |v| (v * 255.0).round() as u8)
    }

    /// `pixels` as straight RGBA16 in this space, converted exactly, for a save.
    pub(crate) fn rgba16(&self, pixels: &Rgba32F) -> Vec<u16> {
        encode(pixels, self, true, |v| (v * 65535.0).round() as u16)
    }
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
    let mut rgb = ColorProfile::new_bt2020();
    // Not a display's, so that a save of the photo is not written in it ([`Space::of`]).
    rgb.profile_class = ProfileClass::InputDevice;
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
/// about 1.5 % off in deep shadows, and `profile` itself otherwise.
///
/// A curve that is one gamma alone turns into the formula it stands for, since moxcms's power for
/// it takes 0 to −1.7e8 under ProPhoto's 1.8.
fn parametric(mut profile: ColorProfile) -> ColorProfile {
    let sampled = [&profile.red_trc, &profile.green_trc, &profile.blue_trc]
        .iter()
        .all(|trc| matches!(trc, Some(ToneReprCurve::Lut(lut)) if lut.len() > 1));
    let tables =
        profile.lut_a_to_b_perceptual.is_some() || profile.lut_a_to_b_colorimetric.is_some();
    if sampled && !tables && is_srgb(&profile) {
        return ColorProfile::new_srgb();
    }
    for trc in [
        &mut profile.red_trc,
        &mut profile.green_trc,
        &mut profile.blue_trc,
    ] {
        if let Some(ToneReprCurve::Lut(lut)) = trc
            && let [gamma] = lut[..]
        {
            *trc = Some(ToneReprCurve::Parametric(vec![f32::from(gamma) / 256.0]));
        }
    }
    profile
}

/// Whether `profile`'s colorants match sRGB's to within the rounding of other adaptations to D50,
/// and its curves the sRGB curve to within 0.1 % of white, far closer than a gamma of 2.2 comes.
fn is_srgb(profile: &ColorProfile) -> bool {
    let srgb = ColorProfile::new_srgb();
    let near = |a: moxcms::Xyzd, b: moxcms::Xyzd| {
        [a.x - b.x, a.y - b.y, a.z - b.z]
            .iter()
            .all(|d| d.abs() < 3e-3)
    };
    let curve = |x: f32| match x <= 0.04045 {
        true => x / 12.92,
        false => ((x + 0.055) / 1.055).powf(2.4),
    };
    let curved = |trc: &Option<ToneReprCurve>| {
        (trc.as_ref()
            .and_then(|trc| trc.make_linear_evaluator().ok()))
        .is_some_and(|trc| {
            (0..=1023)
                .map(|i| i as f32 / 1023.0)
                .all(|x| (trc.evaluate_value(x) - curve(x)).abs() < 1e-3)
        })
    };
    [
        (profile.red_colorant, srgb.red_colorant),
        (profile.green_colorant, srgb.green_colorant),
        (profile.blue_colorant, srgb.blue_colorant),
    ]
    .iter()
    .all(|&(a, b)| near(a, b))
        && [&profile.red_trc, &profile.green_trc, &profile.blue_trc]
            .into_iter()
            .all(curved)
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
    // `f32::round` is a library call on plain x86-64 and took a third of a preview's conversion,
    // where the largest float under a half added before the cut rounds each value alike.
    encode(pixels, &Space::srgb(), false, |v| {
        (v * 255.0 + 0.5f32.next_down()) as u8
    })
}

/// How far a colour's channels may lie apart in linear light and still count as none, as a share
/// of the largest, or of [`GREY_FLOOR`] below it. It is about one 16-bit level at white and half
/// one at black, and what the engine's f32 maths leaves of a grey stays under it.
const GREY: f32 = 3e-5;
const GREY_FLOOR: f32 = 0.02;

/// `pixels` converted to `space`, clipped to 0–1 and quantised value by value, a pixel without
/// colour to three equal values, which the noise in its last digits could round apart otherwise.
fn encode<T: Copy + Default + Send>(
    pixels: &Rgba32F,
    space: &Space,
    precise: bool,
    quantise: impl Fn(f32) -> T + Sync,
) -> Vec<T> {
    // All are matrix-shaper profiles, which moxcms always converts between.
    let transform = linear_rec2020()
        .create_transform_f32(Layout::Rgba, &space.profile, Layout::Rgba, options(precise))
        .expect("a transform between matrix-shaper profiles");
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
                let mut clipped = encoded.map(|v| v.clamp(0.0, 1.0));
                if let Some(curve) = &space.curve {
                    for v in &mut clipped[..3] {
                        *v = curve.evaluate_value(*v);
                    }
                }
                *out = clipped.map(&quantise);
            }
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A save keeps the spaces photos are made to be seen in and turns to sRGB for the rest, sRGB
    /// itself among them.
    #[test]
    fn a_save_keeps_only_the_spaces_photos_are_seen_in() {
        let with = |change: &dyn Fn(&mut ColorProfile)| {
            let mut profile = ColorProfile::new_display_p3();
            profile.cicp = None;
            change(&mut profile);
            profile
        };
        let linear = Some(ToneReprCurve::Lut(vec![]));
        let cases = [
            ("Display P3", ColorProfile::new_display_p3(), true),
            ("Adobe RGB", ColorProfile::new_adobe_rgb(), true),
            ("Rec.2020", ColorProfile::new_bt2020(), true),
            ("ProPhoto", ColorProfile::new_pro_photo_rgb(), true),
            ("sRGB", ColorProfile::new_srgb(), false),
            ("grey", ColorProfile::new_gray_with_gamma(2.2), false),
            ("PQ", ColorProfile::new_bt2020_pq(), false),
            (
                "linear",
                with(&|p| [p.red_trc, p.green_trc, p.blue_trc] = [(); 3].map(|()| linear.clone())),
                false,
            ),
            (
                "a monitor's own curves",
                with(&|p| p.blue_trc = Some(moxcms::curve_from_gamma(2.1))),
                false,
            ),
            (
                "a scanner's",
                with(&|p| p.profile_class = ProfileClass::InputDevice),
                false,
            ),
        ];
        for (name, profile, kept) in cases {
            let icc = profile.encode().unwrap();
            let space = Space::of(icc.clone());
            assert_eq!(space.is_some(), kept, "{name}");
            assert!(space.is_none_or(|space| space.icc == icc), "{name}");
        }
    }
}

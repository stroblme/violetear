//! Colour conversion through moxcms, from a file's profile into the engine's linear Rec.2020 and
//! from there to an sRGB display or into the space a save is written in.

use std::array::from_fn;
use std::borrow::Cow;
use std::sync::Arc;

use image::{DynamicImage, RgbaImage};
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
        .and_then(|c| cicp_profile(c.color_primaries, c.transfer_function));
    if cicp.is_some() {
        return cicp;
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

/// A profile of the code points `primaries` and `transfer` (ITU-T H.273), `None` where they name no
/// space. It keeps them beside its curves, which tells [`hdr`] a PQ or an HLG.
pub(crate) fn cicp_profile(primaries: u8, transfer: u8) -> Option<Vec<u8>> {
    let profile = ColorProfile::new_from_cicp(CicpProfile {
        color_primaries: primaries.try_into().ok()?,
        transfer_characteristics: transfer.try_into().ok()?,
        matrix_coefficients: MatrixCoefficients::Identity,
        full_range: true,
    });
    encoded(&profile).filter(|_| profile.is_matrix_shaper())
}

/// The two curves HDR is stored in (ITU-R BT.2100).
#[derive(Clone, Copy, PartialEq)]
enum Hdr {
    Pq,
    Hlg,
}

/// The curve of the HDR profile in `icc` and that profile in linear light, `None` for any other.
///
/// moxcms has both curves for a display's peak at 1, where the engine wants its diffuse white and
/// keeps what is brighter above it, as a RAW's highlights are.
fn hdr(icc: &[u8]) -> Option<(Hdr, ColorProfile)> {
    let cicp = ColorProfile::new_from_slice(icc).ok()?.cicp?;
    let curve = match cicp.transfer_characteristics {
        TransferCharacteristics::Smpte2084 => Hdr::Pq,
        TransferCharacteristics::Hlg => Hdr::Hlg,
        _ => return None,
    };
    let light = ColorProfile::new_from_cicp(CicpProfile {
        transfer_characteristics: TransferCharacteristics::Linear,
        ..cicp
    });
    Some((curve, light))
}

/// How bright diffuse white is in HDR, in cd/m², 58 % of PQ's signal and 75 % of HLG's (ITU-R
/// BT.2408).
const DIFFUSE: f32 = 203.0;

impl Hdr {
    /// The light `v` stands for, PQ's with diffuse white at 1 and HLG's as the camera saw it, with
    /// its peak at 1.
    fn light(self, v: f32) -> f32 {
        match self {
            Hdr::Pq => {
                let v = v.max(0.0).powf(32.0 / 2523.0);
                let over = (v - 3424.0 / 4096.0).max(0.0);
                let light = (over / (2413.0 / 128.0 - 2392.0 / 128.0 * v)).powf(8192.0 / 1305.0);
                light * 10_000.0 / DIFFUSE
            }
            Hdr::Hlg if v <= 0.5 => v * v.abs() / 3.0,
            Hdr::Hlg => (((v - 0.559_910_7) / 0.178_832_77).exp() + 0.284_668_92) / 12.0,
        }
    }

    /// Bring linear Rec.2020 `pixels` of [`light`](Self::light) to diffuse white at 1, HLG's
    /// through the gamma of the display of 1000 cd/m² it is graded on, which works on the luminance
    /// and so keeps the hue.
    fn show(self, pixels: &mut [f32]) {
        if self == Hdr::Pq {
            return;
        }
        for [r, g, b, _] in pixels.as_chunks_mut::<4>().0 {
            let luminance = 0.2627 * *r + 0.678 * *g + 0.0593 * *b;
            let by = luminance.max(0.0).powf(0.2) * 1000.0 / DIFFUSE;
            for v in [r, g, b] {
                *v *= by;
            }
        }
    }
}

/// `profile` as moxcms encodes it but as libpng accepts it, its PCS illuminant exactly the D50
/// libpng compares with and each tag starting on a multiple of four bytes, where moxcms writes its
/// own D50 and lets a tag follow a description of odd length.
///
/// Its creation date is the day violetear first wrote one, 2026-12-19, where moxcms stamps the time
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

/// moxcms's Adobe RGB (1998) profile, which stands for the one a JPEG lacks whose EXIF alone names
/// that space.
pub(crate) fn adobe_rgb_profile() -> Vec<u8> {
    encoded(&ColorProfile::new_adobe_rgb()).expect("moxcms encodes its own Adobe RGB")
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
    let unit16 = |v: u16| f32::from(v) / 65535.0;
    match image {
        DynamicImage::ImageRgb8(i) => linear8(i, Layout::Rgb, icc),
        DynamicImage::ImageRgba8(i) => linear8(i, Layout::Rgba, icc),
        DynamicImage::ImageRgb16(i) => linear(i, Layout::Rgb, icc, unit16),
        DynamicImage::ImageRgba16(i) => linear(i, Layout::Rgba, icc, unit16),
        DynamicImage::ImageRgb32F(i) => linear(i, Layout::Rgb, icc, |v| v),
        DynamicImage::ImageRgba32F(i) => linear(i, Layout::Rgba, icc, |v| v),
        // Grey, which photos rarely are, as RGBA first.
        grey => to_linear(&DynamicImage::ImageRgba32F(grey.to_rgba32f()), icc),
    }
}

fn unit8(v: u8) -> f32 {
    f32::from(v) / 255.0
}

/// 8-bit `samples` as [`linear`] converts them, which takes a power for each and so 58 to 92 ns a
/// pixel, in about 6. A matrix profile's colour is the sum of what its three channels add, so
/// [`linear`] says once what each of their levels adds. Where those do not add up to its colours,
/// as under a profile that holds a table of them, it converts every pixel.
fn linear8(samples: &[u8], layout: Layout, icc: &mut Option<Vec<u8>>) -> Vec<f32> {
    // Each level of each channel alone, then a grid of colours to check their sums on.
    let level = |i: usize| from_fn(|c| if i / 256 == c { i as u8 } else { 0 });
    let grid = |i: usize| [i / 81, i / 9 % 9, i % 9].map(|v| (v * 255 / 8) as u8);
    let colours: Vec<[u8; 3]> = (0..768).map(level).chain((0..729).map(grid)).collect();
    let light = linear(colours.as_flattened(), Layout::Rgb, icc, unit8);
    let light = light.as_chunks::<4>().0;
    let (red, green, blue) = (&light[..256], &light[256..512], &light[512..768]);
    let sum = |r: u8, g: u8, b: u8| -> [f32; 4] {
        let (r, g, b) = (&red[r as usize], &green[g as usize], &blue[b as usize]);
        // Each holds what the other two add at 0, and an alpha of 1.
        from_fn(|i| r[i] + g[i] + b[i] - 2.0 * red[0][i])
    };
    let near = |a: &[f32; 4], b: &[f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
    let mut checked = colours.iter().zip(light).skip(768);
    if !checked.all(|(&[r, g, b], light)| near(&sum(r, g, b), light)) {
        return linear(samples, layout, icc, unit8);
    }
    let channels = layout.channels();
    let mut out = vec![0.0; samples.len() / channels * 4];
    out.par_chunks_mut(BAND)
        .zip(samples.par_chunks(BAND / 4 * channels))
        .for_each(|(out, samples)| {
            let out = out.as_chunks_mut::<4>().0.iter_mut();
            for (out, px) in out.zip(samples.chunks_exact(channels)) {
                *out = sum(px[0], px[1], px[2]);
                if let Some(&alpha) = px.get(3) {
                    out[3] = unit8(alpha);
                }
            }
        });
    out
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
    let into =
        |p: &ColorProfile| p.create_transform_f32(layout, &rec2020, Layout::Rgba, options(true));
    let hdr = icc.as_deref().and_then(hdr);
    let made = hdr.as_ref().and_then(|(_, light)| into(light).ok());
    let transform = made.unwrap_or_else(|| from_file(icc, into));
    let channels = layout.channels();
    let mut out = vec![0.0; samples.len() / channels * 4];
    out.par_chunks_mut(BAND)
        .zip(samples.par_chunks(BAND / 4 * channels))
        .for_each(|(out, samples)| {
            let mut src: Vec<f32> = samples.iter().map(|&v| unit(v)).collect();
            if let Some((curve, _)) = &hdr {
                let colours = src.chunks_exact_mut(channels).flat_map(|px| &mut px[..3]);
                colours.for_each(|v| *v = curve.light(*v));
            }
            // Bands are whole pixels, the only thing a transform checks.
            transform.transform(&src, out).expect("whole pixels");
            if let Some((curve, _)) = &hdr {
                curve.show(out);
            }
        });
    out
}

/// `image` from `icc`'s profile as straight sRGB RGBA8, for a thumbnail or what stands in for a
/// photo. One in sRGB, whether its profile says so or it has none, and a grey one are spared the
/// way through linear light and go through moxcms's 8-bit tables. Any other becomes what the loupe
/// shows of it, so a colour outside sRGB keeps its hue, which those tables would clip.
pub(crate) fn to_srgb8_of(image: DynamicImage, icc: &mut Option<Vec<u8>>) -> RgbaImage {
    let (width, height) = (image.width(), image.height());
    let coloured = icc.as_deref().filter(|_| image.color().has_color());
    let parsed = coloured.and_then(|icc| ColorProfile::new_from_slice(icc).ok());
    if parsed.is_some_and(|profile| !is_srgb(&parametric(profile))) {
        let data = to_linear(&image, icc);
        let pixels = Rgba32F {
            width,
            height,
            data,
        };
        return RgbaImage::from_raw(width, height, to_srgb8(&pixels)).expect("four bytes a pixel");
    }
    let mut rgba = image.into_rgba8();
    if icc.is_some() {
        let srgb = ColorProfile::new_srgb();
        let transform = from_file(icc, |p| {
            p.create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgba, options(false))
        });
        let src = rgba.to_vec();
        transform.transform(&src, &mut rgba).expect("whole pixels");
    }
    rgba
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

/// `pixels` for an sRGB display, straight RGBA8, colours outside sRGB brought in as a save's are.
pub fn to_srgb8(pixels: &Rgba32F) -> Vec<u8> {
    // `f32::round` is a library call on plain x86-64 and took a third of a preview's conversion,
    // where the largest float under a half added before the cut rounds each value alike.
    encode(pixels, &Space::srgb(), false, |v| {
        (v * 255.0 + 0.5f32.next_down()) as u8
    })
}

/// How far under 0 a channel may lie in linear light, as a share of the largest, and still count as
/// inside a space, since other makers' sRGB profiles put its pure colours up to 0.0004 outside
/// moxcms's, and a photo in one that nobody edited keeps its values.
const HAIR: f32 = 1e-3;
/// The pixels [`into_gamut`] works on side by side, which the compiler turns into whole registers.
const WIDE: usize = 8;
/// The red, the green and the blue of [`WIDE`] pixels.
type Channels = [[f32; WIDE]; 3];

/// `channels` through the matrix `by`.
fn turned(by: &[[f32; 3]; 3], channels: &Channels) -> Channels {
    by.map(|row| from_fn(|i| (0..3).map(|c| row[c] * channels[c][i]).sum()))
}

/// Linear Rec.2020 `pixels` with every colour outside a space brought onto its edge and the others
/// bit for bit as they were. `there` is the matrix into the space's own linear light and `back` the
/// one out of it, and `luminance` is what each channel adds to a colour's.
///
/// A clip turns a colour's hue, an orange to red, where this mixes the colour with grey until its
/// least channel reaches 0. As in darktable's filmic (`gamut_check_RGB`) the hue stays the one of
/// its chromaticity, and its luminance rises half as far as white light filling that channel would
/// raise it, without which a deep blue turned black. OkLCh's chroma reduction speckled such blues
/// and costs several times as much.
fn into_gamut<'a>(
    pixels: &'a [f32],
    there: &[[f32; 3]; 3],
    back: &[[f32; 3]; 3],
    luminance: &[f32; 3],
) -> Cow<'a, [f32]> {
    // `f32::min` and `f32::max` see to NaN as well, which kept them from a register's one step.
    let min = |a: f32, b: f32| if a < b { a } else { b };
    let max = |a: f32, b: f32| if a > b { a } else { b };
    let mut out = Cow::Borrowed(pixels);
    for (n, some) in pixels.chunks(4 * WIDE).enumerate() {
        // The last few pixels count as black where they do not fill it.
        let mut full = [[0.0; 4]; WIDE];
        full.as_flattened_mut()[..some.len()].copy_from_slice(some);
        let rgb: Channels = from_fn(|c| from_fn(|i| full[i][c]));
        let inside = turned(there, &rgb);
        let [x, y, z] = &inside;
        let low: [f32; WIDE] = from_fn(|i| min(min(x[i], y[i]), z[i]));
        let past: [f32; WIDE] = from_fn(|i| low[i] + HAIR * max(max(x[i], y[i]), z[i]));
        if past.iter().all(|&past| past >= 0.0) {
            continue;
        }
        let grey: [f32; WIDE] = from_fn(|i| (0..3).map(|c| luminance[c] * rgb[c][i]).sum());
        let lifted: [f32; WIDE] = from_fn(|i| max(grey[i] - low[i] / 2.0, 0.0));
        let kept: [f32; WIDE] = from_fn(|i| lifted[i] / max(grey[i] - low[i], f32::MIN_POSITIVE));
        // Cut at white here, as moxcms's fast path cuts Rec.2020's own channels there, which would
        // give the least one light again on the screen and not in a save.
        let edge = inside.map(|v| from_fn(|i| min(lifted[i] + kept[i] * (v[i] - grey[i]), 1.0)));
        let edge = turned(back, &edge);
        let moved = &mut out.to_mut()[4 * WIDE * n..][..some.len()];
        for (i, pixel) in moved.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if past[i] < 0.0 {
                (pixel[0], pixel[1], pixel[2]) = (edge[0][i], edge[1][i], edge[2][i]);
            }
        }
    }
    out
}

/// How far a colour's channels may lie apart in linear light and still count as none, as a share
/// of the largest, or of [`GREY_FLOOR`] below it. It is about one 16-bit level at white and half
/// one at black, and what the engine's f32 maths leaves of a grey stays under it.
const GREY: f32 = 3e-5;
const GREY_FLOOR: f32 = 0.02;

/// `pixels` brought [`into_gamut`] and converted to `space`, clipped to 0–1 and quantised value by
/// value, a pixel without colour to three equal values, which the noise in its last digits could
/// round apart otherwise.
fn encode<T: Copy + Default + Send>(
    pixels: &Rgba32F,
    space: &Space,
    precise: bool,
    quantise: impl Fn(f32) -> T + Sync,
) -> Vec<T> {
    // All are matrix-shaper profiles, which moxcms always converts between.
    let rec2020 = linear_rec2020();
    let transform = rec2020
        .create_transform_f32(Layout::Rgba, &space.profile, Layout::Rgba, options(precise))
        .expect("a transform between matrix-shaper profiles");
    let there = rec2020.transform_matrix(&space.profile).to_f32().v;
    let back = space.profile.transform_matrix(&rec2020).to_f32().v;
    let [_, luminance, _] = rec2020.colorant_matrix().to_f32().v;
    let mut out = vec![T::default(); pixels.data.len()];
    out.par_chunks_mut(BAND)
        .zip(pixels.data.par_chunks(BAND))
        .for_each(|(out, linear)| {
            let linear = into_gamut(linear, &there, &back, &luminance);
            let mut encoded = vec![0.0; linear.len()];
            // Bands are whole pixels, the only thing a transform checks.
            transform
                .transform(&linear, &mut encoded)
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
    use moxcms::{LutDataType, LutStore, LutType, LutWarehouse, Matrix3d};

    /// An 8-bit photo reads through its channels' tables as it does pixel by pixel, and so does one
    /// whose profile holds a table of colours, here one that darkens every colour but the pure
    /// ones, which no table for each channel can say.
    #[test]
    fn an_8_bit_photo_reads_through_tables_as_it_does_without_them() {
        let mut tabled = ColorProfile::new_display_p3();
        let corner = |i: u16| [i / 4, i / 2 % 2, i % 2];
        let xyz = |i: u16| corner(i).map(|v| v * 0x4000 / corner(i).iter().sum::<u16>().max(1));
        tabled.lut_a_to_b_perceptual = Some(LutWarehouse::Lut(LutDataType {
            num_input_channels: 3,
            num_output_channels: 3,
            num_clut_grid_points: 2,
            matrix: Matrix3d::IDENTITY,
            num_input_table_entries: 2,
            num_output_table_entries: 2,
            input_table: LutStore::Store16([0, u16::MAX].repeat(3)),
            clut_table: LutStore::Store16((0..8).flat_map(xyz).collect()),
            output_table: LutStore::Store16([0, u16::MAX].repeat(3)),
            lut_type: LutType::Lut16,
        }));
        let level = |i: u32| (i.wrapping_mul(2_654_435_761) >> 24) as u8;
        let colours: Vec<u8> = (0..4 * 4096).map(level).collect();
        for profile in [
            ColorProfile::new_srgb(),
            ColorProfile::new_display_p3(),
            ColorProfile::new_adobe_rgb(),
            ColorProfile::new_pro_photo_rgb(),
            tabled,
        ] {
            let icc = Some(profile.encode().unwrap());
            for layout in [Layout::Rgb, Layout::Rgba] {
                let samples = &colours[..4096 * layout.channels()];
                let tables = linear8(samples, layout, &mut icc.clone());
                let exact = linear(samples, layout, &mut icc.clone(), unit8);
                assert_eq!(tables.len(), exact.len());
                assert!(tables.iter().zip(&exact).all(|(a, b)| (a - b).abs() < 1e-6));
            }
        }
    }

    /// A colour outside a space lands on its edge in its own hue, in a save and on the screen
    /// alike, one over white among them, a deep blue stays blue, and a colour inside keeps its
    /// value beside it, as does one that another maker's rounding of sRGB puts a hair outside.
    #[test]
    fn a_colour_outside_a_space_keeps_its_hue() {
        // Linear sRGB, taken to the engine's space, where all of them are ordinary colours.
        let colours = [
            [0.6, 0.15, -0.08],
            [-0.02, -0.01, 0.15],
            [0.6, 0.15, 0.08],
            [1.6, 0.3, -0.1],
            [-0.0003, 0.5, 1.0],
        ];
        let matrix = (ColorProfile::new_srgb().transform_matrix(&linear_rec2020()))
            .to_f32()
            .v;
        let data = (colours.iter())
            .flat_map(|rgb| {
                let row = |row: [f32; 3]| (0..3).map(|c| row[c] * rgb[c]).sum::<f32>();
                let [r, g, b] = matrix.map(row);
                [r, g, b, 1.0]
            })
            .collect();
        let pixels = Rgba32F {
            width: 5,
            height: 1,
            data,
        };
        let linear = |v: u16| match f32::from(v) / 65535.0 {
            v if v <= 0.04045 => v / 12.92,
            v => ((v + 0.055) / 1.055).powf(2.4),
        };
        let saved = Space::srgb().rgba16(&pixels);
        let [orange, blue, inside, hair] =
            [0, 4, 8, 16].map(|at| [saved[at], saved[at + 1], saved[at + 2]].map(linear));
        let hue = |[r, g, b]: [f32; 3]| (g - b) / (r - b);
        assert!((hue(orange) - hue(colours[0])).abs() < 1e-3, "{orange:?}");
        assert!(orange[2] < 1e-4 && blue[0] < 1e-4, "{orange:?} {blue:?}");
        assert!(blue[2] > 0.05, "{blue:?}");
        for (kept, want) in [(inside, colours[2]), (hair, [0.0, 0.5, 1.0])] {
            let near = kept
                .iter()
                .zip(want)
                .all(|(v, want)| (v - want).abs() < 1e-4);
            assert!(near, "{kept:?} for {want:?}");
        }
        for (shown, saved) in to_srgb8(&pixels).iter().zip(&saved) {
            assert!((f32::from(*shown) - f32::from(*saved) / 257.0).abs() < 1.0);
        }
    }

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

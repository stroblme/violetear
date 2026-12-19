//! A photo's pixels in linear light, the input of the editing pipeline.
//!
//! `image` decodes the rendered formats and hands out the ICC profile and EXIF it finds, the
//! pixels are turned upright by the EXIF orientation, and [`crate::color`] converts them into
//! linear Rec.2020.

use std::path::Path;

use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Rgba32FImage};

use crate::photo::Kind;
use crate::{Error, Result, color};

/// Linear Rec.2020 RGBA in f32, four values a pixel, row by row from the top left.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rgba32F {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

/// A photo decoded for the engine, with what a save carries over from its file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Decoded {
    /// Upright, straight alpha, values below 0 and above 1 kept.
    pub pixels: Rgba32F,
    /// The profile the file's pixels are in, its embedded ICC profile or one made of a PNG's cICP
    /// or gAMA, `None` for a file read as sRGB.
    pub icc: Option<Vec<u8>>,
    /// The file's raw EXIF, a TIFF structure, its Orientation reset to upright as the pixels are.
    pub exif: Option<Vec<u8>>,
    /// The file's XMP packet.
    pub xmp: Option<Vec<u8>>,
    /// A JPEG's IPTC-IIM datasets, from its Photoshop resources.
    pub iptc: Option<Vec<u8>>,
}

/// The formats decoded so far. HEIF, AVIF and JPEG XL come next, RAW development after them.
const FORMATS: [ImageFormat; 5] = [
    ImageFormat::Jpeg,
    ImageFormat::Png,
    ImageFormat::Tiff,
    ImageFormat::WebP,
    ImageFormat::Gif,
];

/// Decode `path`, upright as its orientation says, into linear light.
pub fn decode(path: &Path) -> Result<Decoded> {
    decode_scaled(path, u32::MAX)
}

/// [`decode`], then shrunk in linear light to fit `max_edge` × `max_edge`, so the engine works at
/// screen size. A photo that fits comes back whole.
pub fn decode_scaled(path: &Path, max_edge: u32) -> Result<Decoded> {
    let Source {
        mut image,
        mut icc,
        mut exif,
        xmp,
        iptc,
        orientation,
    } = read(path)?;
    let alpha = image.color().has_alpha();
    image.apply_orientation(orientation);
    if let Some(exif) = &mut exif {
        // A save carries this along, and the pixels must not be turned twice.
        let _ = Orientation::remove_from_exif_chunk(exif);
    }
    // ponytail: the whole photo is converted before it is shrunk, in linear light, which costs a
    // 24 MP JPEG about 100 ms and 100 MB more than the full decode. Shrinking first in the file's
    // own space, as darktable's mipmaps do, would make a preview far cheaper.
    let linear = Rgba32F {
        width: image.width(),
        height: image.height(),
        data: color::to_linear(&image, &mut icc),
    };
    drop(image);
    let (width, height) = fit(linear.width, linear.height, max_edge);
    let pixels = resized(linear, width, height, alpha)?;
    Ok(Decoded {
        pixels,
        icc,
        exif,
        xmp,
        iptc,
    })
}

/// Whether [`decode`] reads a file of `path`'s name, a rendered format it has a decoder for,
/// told by the extension alone so a list of photos is sorted without opening any.
pub fn decodes(path: &Path) -> bool {
    Kind::of(path) == Some(Kind::Image)
        && ImageFormat::from_path(path).is_ok_and(|f| FORMATS.contains(&f))
}

/// A photo as its file holds it, before it is turned or converted.
pub(crate) struct Source {
    pub image: DynamicImage,
    pub icc: Option<Vec<u8>>,
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    pub iptc: Option<Vec<u8>>,
    pub orientation: Orientation,
}

/// Decode `path` as it is stored, the first frame of an animation.
pub(crate) fn read(path: &Path) -> Result<Source> {
    let opened = |e| Error::io(path.display(), e);
    let reader = ImageReader::open(path)
        .map_err(opened)?
        .with_guessed_format()
        .map_err(opened)?;
    // A TIFF-based RAW reads as a TIFF, its small preview standing in for the photo.
    if Kind::of(path) != Some(Kind::Image) || !reader.format().is_some_and(|f| FORMATS.contains(&f))
    {
        let ext = path.extension().unwrap_or_default().to_string_lossy();
        return Err(Error::Decode(format!(
            "{}: {} files are not supported yet",
            path.display(),
            ext.to_uppercase()
        )));
    }
    let failed = |e: image::ImageError| Error::Decode(format!("{}: {e}", path.display()));
    let format = reader.format();
    let jpeg = format == Some(ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder().map_err(failed)?;
    let mut icc = decoder.icc_profile().map_err(failed)?;
    if format == Some(ImageFormat::Png) {
        icc = color::png_profile(&png_info(path)?, icc);
    }
    let exif = decoder.exif_metadata().map_err(failed)?;
    // Only a save reads these, so one that does not read costs only itself. A PNG's decoder hands
    // out its IPTC as ImageMagick's text profile, which is left out.
    let xmp = decoder.xmp_metadata().ok().flatten();
    let iptc = (jpeg.then(|| decoder.iptc_metadata().ok().flatten()))
        .flatten()
        .and_then(|resources| iptc(&resources));
    // From the EXIF just read, or a TIFF's own tag.
    let orientation = decoder.orientation().map_err(failed)?;
    let image = DynamicImage::from_decoder(decoder).map_err(failed)?;
    Ok(Source {
        image,
        icc,
        exif,
        xmp,
        iptc,
        orientation,
    })
}

/// A PNG's chunks up to its pixels, which say what colour space they are in and which `image`
/// hands out only the iCCP of.
fn png_info(path: &Path) -> Result<png::Info<'static>> {
    let file = std::fs::File::open(path).map_err(|e| Error::io(path.display(), e))?;
    let reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .map_err(|e| Error::Decode(format!("{}: {e}", path.display())))?;
    Ok(reader.info().clone())
}

/// The IPTC-IIM datasets among Photoshop's image `resources`, each `8BIM`, its id, its name as a
/// Pascal string and its length, both padded to an even length, and its data, the IPTC's id being
/// 0x0404. The others, a thumbnail among them, stay behind.
fn iptc(mut resources: &[u8]) -> Option<Vec<u8>> {
    while let [b'8', b'B', b'I', b'M', a, b, name, ..] = *resources {
        let at = 6 + (1 + usize::from(name)).next_multiple_of(2);
        let len = u32::from_be_bytes(resources.get(at..at + 4)?.try_into().ok()?) as usize;
        let data = resources.get(at + 4..at + 4 + len)?;
        if [a, b] == [0x04, 0x04] {
            return Some(data.to_vec());
        }
        resources = resources.get(at + 4 + len.next_multiple_of(2)..)?;
    }
    None
}

/// `width` × `height` shrunk to fit `edge` × `edge`, never grown.
pub(crate) fn fit(width: u32, height: u32, edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= edge {
        return (width, height);
    }
    let scale = |v: u32| (u64::from(v) * u64::from(edge) / u64::from(long)).max(1) as u32;
    (scale(width), scale(height))
}

/// `image` shrunk to fit `edge` × `edge` by [`resize`].
pub(crate) fn shrink(image: DynamicImage, edge: u32, alpha: bool) -> Result<DynamicImage> {
    let (width, height) = fit(image.width(), image.height(), edge);
    resize(image, width, height, alpha)
}

/// `pixels` resized to `width` × `height` by [`resize`].
pub(crate) fn resized(pixels: Rgba32F, width: u32, height: u32, alpha: bool) -> Result<Rgba32F> {
    let image = Rgba32FImage::from_raw(pixels.width, pixels.height, pixels.data)
        .expect("four values a pixel");
    let image = resize(DynamicImage::ImageRgba32F(image), width, height, alpha)?.into_rgba32f();
    Ok(Rgba32F {
        width: image.width(),
        height: image.height(),
        data: image.into_raw(),
    })
}

/// `image` resized to `width` × `height` with Lanczos3, its colours weighted by their alpha unless
/// `alpha` says the photo has none. Lanczos3 is the sharpest of the usual windowed sincs and the
/// filter darktable scales an export with by default, at the cost of a faint ring beside a hard
/// edge.
fn resize(image: DynamicImage, width: u32, height: u32, alpha: bool) -> Result<DynamicImage> {
    if (width, height) == (image.width(), image.height()) {
        return Ok(image);
    }
    let mut out = DynamicImage::new(width, height, image.color());
    let lanczos = ResizeAlg::Convolution(FilterType::Lanczos3);
    let options = ResizeOptions::new().resize_alg(lanczos).use_alpha(alpha);
    Resizer::new()
        .resize(&image, &mut out, &options)
        .map_err(|e| Error::Decode(format!("resizing a photo: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use image::codecs::png::PngEncoder;
    use image::{ExtendedColorType, ImageEncoder};

    #[test]
    fn only_the_formats_with_a_decoder_are_decoded() {
        for (name, decoded) in [
            ("a.JPG", true),
            ("a.webp", true),
            ("a.heic", false),
            ("a.avif", false),
            ("a.CR3", false),
            ("a.mp4", false),
        ] {
            assert_eq!(decodes(Path::new(name)), decoded, "{name}");
        }
    }

    /// The sRGB transfer curve, decoded.
    fn srgb_eotf(v: u8) -> f64 {
        srgb_eotf_unit(f64::from(v) / 255.0)
    }

    fn srgb_eotf_unit(v: f64) -> f64 {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    /// Linear BT.709 (sRGB) to linear BT.2020, ITU-R BT.2087 to more places.
    const BT709_TO_BT2020: [[f64; 3]; 3] = [
        [0.627_403_896, 0.329_283_038, 0.043_313_066],
        [0.069_097_289, 0.919_540_395, 0.011_362_316],
        [0.016_391_439, 0.088_013_308, 0.895_595_253],
    ];

    /// An RGB8 JPEG at quality 100, with `exif` in it.
    fn jpeg(path: &Path, (w, h): (u32, u32), rgb: &[u8], exif: Option<Vec<u8>>) {
        let mut out = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut out, 100);
        if let Some(exif) = exif {
            encoder.set_exif_metadata(exif).unwrap();
        }
        encoder
            .write_image(rgb, w, h, ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(path, out).unwrap();
    }

    /// Every pixel is checked against the sRGB curve and BT.2087 applied to what `image` decodes,
    /// to a tolerance far under moxcms's 14-bit tables' 7.5 % in deep shadows, which the
    /// gradient's first values reach. Back to 8 bits, nothing moves by more than one step.
    #[test]
    fn an_srgb_jpeg_decodes_to_linear_rec2020_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ramp.jpg");
        let (w, h) = (64, 8);
        let rgb: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let x = (i % w) as u8;
                [x * 4, x * 2, x]
            })
            .collect();
        jpeg(&path, (w, h), &rgb, None);
        let srgb8 = image::open(&path).unwrap().into_rgba8().into_raw();

        let decoded = decode(&path).unwrap();
        assert_eq!((decoded.pixels.width, decoded.pixels.height), (w, h));
        assert_eq!((decoded.icc, decoded.exif), (None, None));
        for (got, src) in decoded.pixels.data.chunks(4).zip(srgb8.chunks(4)) {
            let linear = [0, 1, 2].map(|c| srgb_eotf(src[c]));
            for (c, row) in BT709_TO_BT2020.iter().enumerate() {
                let want: f64 = row.iter().zip(linear).map(|(m, v)| m * v).sum();
                let err = (f64::from(got[c]) - want).abs();
                assert!(
                    err <= 1e-3 * want + 1e-6,
                    "{src:?} {c}: {} for {want}",
                    got[c]
                );
            }
            assert_eq!(got[3], 1.0);
        }

        let back = color::to_srgb8(&decoded.pixels);
        for (b, s) in back.iter().zip(&srgb8) {
            assert!(b.abs_diff(*s) <= 1, "{b} for {s}");
        }
    }

    #[test]
    fn a_display_p3_png_decodes_unlike_the_same_bytes_tagged_srgb() {
        let dir = tempfile::tempdir().unwrap();
        let red = |profile: moxcms::ColorProfile, name: &str| {
            let path = dir.path().join(name);
            let mut out = Vec::new();
            let mut encoder = PngEncoder::new(&mut out);
            encoder.set_icc_profile(profile.encode().unwrap()).unwrap();
            encoder
                .write_image(&[255, 0, 0], 1, 1, ExtendedColorType::Rgb8)
                .unwrap();
            std::fs::write(&path, out).unwrap();
            decode(&path).unwrap().pixels.data
        };
        let srgb = red(moxcms::ColorProfile::new_srgb(), "srgb.png");
        let p3 = red(moxcms::ColorProfile::new_display_p3(), "p3.png");
        // sRGB's red is BT.2087's first column, and P3's lies further out.
        assert!((srgb[0] - 0.6274).abs() < 1e-3, "{srgb:?}");
        assert!(p3[0] - srgb[0] > 0.1, "{p3:?} against {srgb:?}");
    }

    /// A PNG of `rgb`, one pixel a triple, in a row, tagged with `icc`.
    fn png(path: &Path, rgb: &[u8], icc: Option<Vec<u8>>) {
        let mut out = Vec::new();
        let mut encoder = PngEncoder::new(&mut out);
        if let Some(icc) = icc {
            encoder.set_icc_profile(icc).unwrap();
        }
        let w = (rgb.len() / 3) as u32;
        encoder
            .write_image(rgb, w, 1, ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(path, out).unwrap();
    }

    /// Each pixel's green, which sRGB's green row of BT.2087 makes mostly its own, against the
    /// exact sRGB curve, as a share of it.
    fn shadow_error(decoded: &Decoded, src: &[u8]) -> f64 {
        (decoded.pixels.data.chunks(4).zip(src.chunks(3)))
            .map(|(got, src)| {
                let linear = [0, 1, 2].map(|c| srgb_eotf(src[c]));
                let row = BT709_TO_BT2020[1];
                let want: f64 = row.iter().zip(linear).map(|(m, v)| m * v).sum();
                (f64::from(got[1]) - want).abs() / want
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn an_old_srgb_profile_with_a_sampled_curve_decodes_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.png");
        // sRGB as HP's profile of 1998 holds it, its curve 1024 samples.
        let mut old = moxcms::ColorProfile::new_srgb();
        let lut: Vec<u16> = (0..1024)
            .map(|i| (srgb_eotf_unit(f64::from(i) / 1023.0) * 65535.0).round() as u16)
            .collect();
        for trc in [&mut old.red_trc, &mut old.green_trc, &mut old.blue_trc] {
            *trc = Some(moxcms::ToneReprCurve::Lut(lut.clone()));
        }
        old.cicp = None;
        let rgb: Vec<u8> = (1..=24u8).flat_map(|v| [v, v, v]).collect();
        png(&path, &rgb, Some(old.encode().unwrap()));

        let err = shadow_error(&decode(&path).unwrap(), &rgb);
        assert!(err < 1e-3, "{:.2} % off", err * 100.0);
    }

    /// The first pixel's linear values, its alpha left out.
    fn first(path: &Path) -> [f32; 3] {
        let data = decode(path).unwrap().pixels.data;
        [data[0], data[1], data[2]]
    }

    /// Whether `rgb` is grey at `want` to within 1 %.
    fn grey_at(rgb: [f32; 3], want: f32) -> bool {
        rgb.iter().all(|v| (v - want).abs() < 0.01 * want)
    }

    /// Grey 128, which a linear curve keeps at 0.502 and sRGB's takes to 0.216.
    const LINEAR_128: f32 = 128.0 / 255.0;
    const SRGB_128: f32 = 0.2158;

    #[test]
    fn a_pngs_cicp_iccp_srgb_and_gama_are_honoured_in_the_specs_order() {
        let dir = tempfile::tempdir().unwrap();
        // BT.709's primaries with a linear transfer, full range.
        let linear = [1, 8, 0, 1];
        // Each with a cICP, an iCCP of sRGB, an sRGB chunk and a gAMA of 1 or not.
        let cases = [
            ("gama.png", None, false, false, true, LINEAR_128),
            ("srgb.png", None, false, true, true, SRGB_128),
            ("iccp.png", None, true, false, true, SRGB_128),
            ("cicp.png", Some(linear), true, true, true, LINEAR_128),
            ("none.png", None, false, false, false, SRGB_128),
        ];
        for (name, cicp, iccp, srgb, gama, want) in cases {
            let path = dir.path().join(name);
            let mut info = png::Info::with_size(1, 1);
            let icc = iccp.then(|| moxcms::ColorProfile::new_srgb().encode().unwrap());
            info.icc_profile = icc.map(Into::into);
            let mut out = Vec::new();
            let mut encoder = png::Encoder::with_info(&mut out, info).unwrap();
            encoder.set_color(png::ColorType::Rgb);
            if srgb {
                encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
            }
            if gama {
                // An encoding gamma of 1, which the sRGB chunk would otherwise replace.
                encoder.set_source_gamma(png::ScaledFloat::new(1.0));
            }
            let mut writer = encoder.write_header().unwrap();
            if let Some(cicp) = cicp {
                writer
                    .write_chunk(png::chunk::ChunkType(*b"cICP"), &cicp)
                    .unwrap();
            }
            writer.write_image_data(&[128; 3]).unwrap();
            writer.finish().unwrap();
            std::fs::write(&path, out).unwrap();
            let rgb = first(&path);
            assert!(grey_at(rgb, want), "{name}: {rgb:?} for {want}");
        }
    }

    #[test]
    fn orientation_6_swaps_the_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("turned.jpg");
        // A big-endian TIFF structure whose one directory holds Orientation (0x0112) = 6.
        let exif = vec![
            b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0,
            0,
        ];
        jpeg(&path, (32, 16), &[128; 32 * 16 * 3], Some(exif));

        let decoded = decode(&path).unwrap();
        assert_eq!((decoded.pixels.width, decoded.pixels.height), (16, 32));
        let exif = decoded.exif.unwrap();
        assert_eq!(
            Orientation::from_exif_chunk(&exif),
            Some(Orientation::NoTransforms)
        );
    }
}

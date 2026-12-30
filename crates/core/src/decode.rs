//! A photo's pixels in linear light, the input of the editing pipeline.
//!
//! `image` decodes the rendered formats and hands out the ICC profile and EXIF it finds, as
//! [`heif`] does of a HEIF and an AVIF and [`jxl`] of a JPEG XL. The pixels are turned upright by
//! the EXIF orientation, and [`crate::color`] converts them into linear Rec.2020.

use std::ffi::OsStr;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegDecoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Rgba32FImage};

use crate::photo::Kind;
use crate::{Error, Result, color, heif, jxl, raw};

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
    /// The photo's upright size whole, which a decode shrunk for the screen is smaller than.
    pub size: (u32, u32),
    /// The profile the file's pixels are in, its embedded ICC profile, one made of a PNG's cICP or
    /// gAMA or of the code points of a HEIF or an AVIF, Adobe RGB's for a JPEG whose EXIF alone
    /// names it, or Rec.2020's for CMYK ink converted into it, `None` for a file read as sRGB.
    pub icc: Option<Vec<u8>>,
    /// The file's raw EXIF, a TIFF structure, its Orientation reset to upright as the pixels are.
    pub exif: Option<Vec<u8>>,
    /// The file's XMP packet.
    pub xmp: Option<Vec<u8>>,
    /// A JPEG's IPTC-IIM datasets, from its Photoshop resources, or a TIFF's.
    pub iptc: Option<Vec<u8>>,
}

impl Decoded {
    /// How many metres away the EXIF says the subject was, which lens correction asks for.
    pub fn subject_distance(&self) -> Option<f32> {
        crate::exif::subject_distance(self.exif.clone()?)
    }
}

/// The rendered formats `image` decodes. A RAW is developed.
const FORMATS: [ImageFormat; 5] = [
    ImageFormat::Jpeg,
    ImageFormat::Png,
    ImageFormat::Tiff,
    ImageFormat::WebP,
    ImageFormat::Gif,
];

/// The most a decoder may allocate, 4 GiB, which a 16-bit RGBA photo of 536 MP takes, more than
/// any camera's 400 MP pixel-shift composite. `image`'s own 512 MiB refuses a 16-bit RGB TIFF from
/// 90 MP up, and a TIFF decoder takes as much of it as the photo's pixels need.
pub(crate) const MAX_ALLOC: u64 = 4 << 30;

/// Decode `path`, upright as its orientation says, into linear light.
pub fn decode(path: &Path) -> Result<Decoded> {
    decode_scaled(path, u32::MAX)
}

/// [`decode`] shrunk to fit `max_edge` × `max_edge`, so the engine works at screen size. A photo
/// that fits comes back whole.
///
/// It is shrunk in the file's own colours before they are converted, as a thumbnail is and as
/// darktable's mipmaps are, which spares a large photo the conversion of every pixel and its
/// linear copy, at the cost of fine contrast averaging a little darker than in light. A RAW is
/// developed at half its size, a third for X-Trans, for anything less than whole, and shrunk from
/// there in linear light.
pub fn decode_scaled(path: &Path, max_edge: u32) -> Result<Decoded> {
    if Kind::of(path) == Some(Kind::Raw) {
        let mut decoded = raw::develop(path, max_edge != u32::MAX)?;
        let pixels = std::mem::take(&mut decoded.pixels);
        let (width, height) = fit(pixels.width, pixels.height, max_edge);
        decoded.pixels = resized(pixels, width, height, false)?;
        return Ok(decoded);
    }
    let Source {
        image,
        mut icc,
        mut exif,
        xmp,
        iptc,
        orientation,
    } = read(path)?;
    let alpha = image.color().has_alpha();
    let size = upright((image.width(), image.height()), orientation);
    let mut image = shrink(image, max_edge, alpha)?;
    image.apply_orientation(orientation);
    if let Some(exif) = &mut exif {
        // A save carries this along, and the pixels must not be turned twice.
        let _ = Orientation::remove_from_exif_chunk(exif);
    }
    let pixels = Rgba32F {
        width: image.width(),
        height: image.height(),
        data: color::to_linear(&image, &mut icc),
    };
    Ok(Decoded {
        pixels,
        size,
        icc,
        exif,
        xmp,
        iptc,
    })
}

/// Whether [`decode`] reads a file of `path`'s name, a rendered format it has a decoder for or a
/// RAW, told by the extension alone so a list of photos is sorted without opening any. A HEIF is
/// HEVC but for a few, so without that decoder it counts as none.
pub fn decodes(path: &Path) -> bool {
    let heif = |ext: &OsStr| (["heic", "heif", "hif"].iter()).any(|e| ext.eq_ignore_ascii_case(e));
    match Kind::of(path) {
        Some(Kind::Raw) => true,
        Some(Kind::Image) => cfg!(feature = "hevc") || !path.extension().is_some_and(heif),
        _ => false,
    }
}

/// Why a file of `path`'s format is not decoded, which the phone says of a RAW too, as it leaves
/// developing one to the desktop.
pub fn unsupported(path: &Path) -> Error {
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    Error::Decode(format!(
        "{}: {} files are not supported yet",
        path.display(),
        ext.to_uppercase()
    ))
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
    read_on(path, 0)
}

/// [`read`] on at most `threads` threads, or as many as it finds where that is 0, which only the
/// decoders of HEIF, AVIF and JPEG XL work on more than one of.
pub(crate) fn read_on(path: &Path, threads: usize) -> Result<Source> {
    let opened = |e| Error::io(path.display(), e);
    let mut head = Vec::new();
    let file = std::fs::File::open(path).map_err(opened)?;
    file.take(12).read_to_end(&mut head).map_err(opened)?;
    if decodes(path) && heif::is(&head) {
        return heif::read(path, threads);
    }
    if decodes(path) && jxl::is(&head) {
        return jxl::read(path, threads);
    }
    let mut reader = ImageReader::open(path)
        .map_err(opened)?
        .with_guessed_format()
        .map_err(opened)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    // A TIFF-based RAW reads as a TIFF, its small preview standing in for the photo.
    if Kind::of(path) != Some(Kind::Image) || !reader.format().is_some_and(|f| FORMATS.contains(&f))
    {
        return Err(unsupported(path));
    }
    let failed = |e: image::ImageError| Error::Decode(format!("{}: {e}", path.display()));
    let format = reader.format();
    let jpeg = format == Some(ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder().map_err(failed)?;
    let mut icc = decoder.icc_profile().map_err(failed)?;
    if format == Some(ImageFormat::Png) {
        icc = color::png_profile(&png_info(path)?, icc);
    }
    let mut exif = decoder.exif_metadata().map_err(failed)?;
    if jpeg {
        icc = jpeg_profile(icc, exif.as_ref());
    }
    // Only a save reads these, so one that does not read costs only itself. A PNG's decoder hands
    // out its IPTC as ImageMagick's text profile, which is left out.
    let xmp = decoder.xmp_metadata().ok().flatten();
    let mut iptc = (jpeg.then(|| decoder.iptc_metadata().ok().flatten()))
        .flatten()
        .and_then(|resources| iptc(&resources));
    if format == Some(ImageFormat::Tiff) {
        // `image` hands out neither of a TIFF's, which lie in its own directories.
        (exif, iptc) = crate::exif::of_tiff(path);
    }
    // From the EXIF just read, or a TIFF's own tag.
    let orientation = decoder.orientation().map_err(failed)?;
    let cmyk = (icc.as_deref())
        .filter(|icc| color::is_cmyk(icc))
        .map(|profile| Ok::<_, Error>(color::from_cmyk(ink(path, jpeg)?, profile)))
        .transpose()?
        .flatten();
    let image = match cmyk {
        Some((image, rgb)) => {
            icc = Some(rgb);
            image
        }
        None => DynamicImage::from_decoder(decoder).map_err(failed)?,
    };
    Ok(Source {
        image,
        icc,
        exif,
        xmp,
        iptc,
        orientation,
    })
}

/// The shortest a HEIF's preview may be on its longer side to stand in for its photo in a view, as
/// a phone files one of 320 pixels where the thumbnail that stands in otherwise has 512.
const SHORTEST: u32 = 512;

/// The largest preview a camera filed in the HEIF at `path` or after the JPEG there ([`filed`]) as
/// it is stored, `None` for a photo without one that [`stands_in`] for it.
pub(crate) fn preview(path: &Path) -> Option<Source> {
    heif::preview(path, SHORTEST, 0).or_else(|| Some(filed(path, 0)?.0))
}

/// The largest preview a camera filed after the JPEG at `path` as it is stored, in the photo's
/// profile and orientation where it names none of its own, and the photo's upright size, `None`
/// where none [`stands_in`] for the photo or is at least `least` on its longer side. Only the
/// photo's head and the preview are read.
pub(crate) fn filed(path: &Path, least: u32) -> Option<(Source, (u32, u32))> {
    let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let (head, index) = head(&mut file)?;
    let previews = crate::exif::previews(head[index.clone()].to_vec());
    let (photo, photo_icc, turned) = jpeg_of(head)?;
    let turned = turned.unwrap_or(Orientation::NoTransforms);
    let size = upright(photo.dimensions(), turned);
    previews.into_iter().find_map(|(at, len)| {
        file.seek(SeekFrom::Start(index.start as u64 + at)).ok()?;
        let mut jpeg = Vec::new();
        file.by_ref().take(len).read_to_end(&mut jpeg).ok()?;
        let (preview, icc, own) = jpeg_of(jpeg)?;
        let orientation = own.unwrap_or(turned);
        let shown = upright(preview.dimensions(), orientation);
        if shown.0.max(shown.1) < least || !stands_in(shown, size) {
            return None;
        }
        let source = Source {
            image: DynamicImage::from_decoder(preview).ok()?,
            icc: icc.or_else(|| photo_icc.clone()),
            exif: None,
            xmp: None,
            iptc: None,
            orientation,
        };
        Some((source, size))
    })
}

/// Whether a preview of `w` × `h` shows a photo of `width` × `height`, both upright, and not one
/// cropped otherwise or a larger picture. A camera rounds the shorter side, as 1616 × 1080 of
/// 7008 × 4672.
pub(crate) fn stands_in((w, h): (u32, u32), (width, height): (u32, u32)) -> bool {
    let (a, b) = (
        u64::from(w) * u64::from(height),
        u64::from(h) * u64::from(width),
    );
    w <= width && a.abs_diff(b) * 100 <= b
}

/// The JPEG `file` up to its image data, and where in it the index of the pictures filed after it
/// lies, `None` for one that has none.
fn head(file: &mut impl Read) -> Option<(Vec<u8>, Range<usize>)> {
    let mut head = Vec::new();
    let mut read = |head: &mut Vec<u8>, len: usize| {
        file.by_ref().take(len as u64).read_to_end(head).ok() == Some(len)
    };
    if !read(&mut head, 2) || head != [0xFF, 0xD8] {
        return None;
    }
    let mut index = None;
    loop {
        let at = head.len();
        if !read(&mut head, 4) || head[at] != 0xFF {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([head[at + 2], head[at + 3]]));
        if !read(&mut head, len.checked_sub(2)?) {
            return None;
        }
        match head[at + 1] {
            0xE2 if head[at + 4..].starts_with(b"MPF\0") => index = Some(at + 8..head.len()),
            // Its scan.
            0xDA => return Some((head, index?)),
            _ => {}
        }
    }
}

/// A JPEG read up to its pixels, with its profile and its orientation where it names them.
pub(crate) type Jpeg = (
    JpegDecoder<Cursor<Vec<u8>>>,
    Option<Vec<u8>>,
    Option<Orientation>,
);

pub(crate) fn jpeg_of(bytes: Vec<u8>) -> Option<Jpeg> {
    let mut decoder = JpegDecoder::new(Cursor::new(bytes)).ok()?;
    let icc = decoder.icc_profile().ok()?;
    let exif = decoder.exif_metadata().ok()?;
    let icc = jpeg_profile(icc, exif.as_ref());
    let turned = exif.and_then(|exif| Orientation::from_exif_chunk(&exif));
    Some((decoder, icc, turned))
}

/// The profile of a JPEG, its own `icc`, else Adobe RGB's where its `exif` names that space, as a
/// camera set to it writes its photos without a profile.
fn jpeg_profile(icc: Option<Vec<u8>>, exif: Option<&Vec<u8>>) -> Option<Vec<u8>> {
    let adobe = || crate::exif::in_adobe_rgb(exif?.clone()).then(color::adobe_rgb_profile);
    icc.or_else(adobe)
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

/// A CMYK JPEG's or TIFF's ink, four 16-bit values a pixel from none to full, read past `image`,
/// which turns CMYK into RGB by a formula of its own.
fn ink(path: &Path, jpeg: bool) -> Result<(u32, u32, Vec<u16>)> {
    let failed = |e: &dyn std::fmt::Display| Error::Decode(format!("{}: {e}", path.display()));
    let wide = |v: u8| u16::from(v) * 257;
    if !jpeg {
        let file = std::fs::File::open(path).map_err(|e| Error::io(path.display(), e))?;
        let mut limits = tiff::decoder::Limits::default();
        limits.decoding_buffer_size = MAX_ALLOC as usize;
        let mut tiff = (tiff::decoder::Decoder::new(std::io::BufReader::new(file)))
            .map_err(|e| failed(&e))?
            .with_limits(limits);
        let (width, height) = tiff.dimensions().map_err(|e| failed(&e))?;
        let ink = match tiff.read_image().map_err(|e| failed(&e))? {
            tiff::decoder::DecodingResult::U8(v) => v.into_iter().map(wide).collect(),
            tiff::decoder::DecodingResult::U16(v) => v,
            _ => return Err(failed(&"CMYK of neither 8 nor 16 bits")),
        };
        return Ok((width, height, ink));
    }
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let bytes = std::fs::read(path).map_err(|e| Error::io(path.display(), e))?;
    let mut decoder = zune_jpeg::JpegDecoder::new(ZCursor::new(&bytes[..]));
    decoder.decode_headers().map_err(|e| failed(&e))?;
    // zune-jpeg hands YCCK out only as it is stored, its cyan, magenta and yellow turned into
    // YCbCr as the RGB of a photo is.
    let ycck = decoder.input_colorspace() == Some(ColorSpace::YCCK);
    let options = (DecoderOptions::default())
        .set_strict_mode(false)
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX)
        .jpeg_set_out_colorspace(if ycck {
            ColorSpace::YCCK
        } else {
            ColorSpace::CMYK
        });
    decoder.set_options(options);
    let samples = decoder.decode().map_err(|e| failed(&e))?;
    let (width, height) = decoder.dimensions().expect("the headers are read");
    // ponytail: inverted as Adobe stores CMYK, which Photoshop and the IJG's library write every
    // CMYK JPEG as, beside a marker saying so, and one without the marker shows as its negative.
    let ink = (samples.as_chunks::<4>().0.iter())
        .flat_map(|&[a, b, c, k]| {
            let [c, m, y] = match ycck {
                true => ycc_to_rgb(a, b, c),
                false => [255 - a, 255 - b, 255 - c],
            };
            [c, m, y, 255 - k].map(wide)
        })
        .collect();
    Ok((width as u32, height as u32, ink))
}

/// JFIF's YCbCr as RGB.
fn ycc_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let (y, cb, cr) = (f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0);
    let rgb = [
        y + 1.402 * cr,
        y - 0.344_136 * cb - 0.714_136 * cr,
        y + 1.772 * cb,
    ];
    rgb.map(|v| v.round().clamp(0.0, 255.0) as u8)
}

/// The IPTC-IIM datasets among Photoshop's image `resources`, each `8BIM`, its id, its name as a
/// Pascal string and its length, both padded to an even length, and its data, the IPTC's id being
/// 0x0404. The others, a thumbnail among them, stay behind.
pub(crate) fn iptc(mut resources: &[u8]) -> Option<Vec<u8>> {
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

/// `size` as it stands once turned by `orientation`.
pub(crate) fn upright(size: (u32, u32), orientation: Orientation) -> (u32, u32) {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (size.1, size.0),
        _ => size,
    }
}

/// `width` × `height` shrunk to fit `edge` × `edge`, never grown.
pub fn fit(width: u32, height: u32, edge: u32) -> (u32, u32) {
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
pub fn resized(pixels: Rgba32F, width: u32, height: u32, alpha: bool) -> Result<Rgba32F> {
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
pub(crate) fn resize(
    image: DynamicImage,
    width: u32,
    height: u32,
    alpha: bool,
) -> Result<DynamicImage> {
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
            ("a.heic", cfg!(feature = "hevc")),
            ("a.HIF", cfg!(feature = "hevc")),
            ("a.avif", true),
            ("a.jxl", true),
            ("a.CR3", true),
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

    /// A photo turned by its EXIF, which its preview has none of, with a panorama's shot, a gain map
    /// and a preview of another shape after it, all of them larger files than the one it shows.
    #[test]
    fn a_photos_preview_is_the_one_of_its_own_shape_and_no_other_kind_of_picture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let photo = std::fs::read(fixture).unwrap();
        let picture = |w, h, colour: [u8; 3], icc: Option<Vec<u8>>| {
            let mut out = Vec::new();
            let mut encoder = JpegEncoder::new_with_quality(&mut out, 100);
            if let Some(icc) = icc {
                encoder.set_icc_profile(icc).unwrap();
            }
            let rgb = colour.repeat((w * h) as usize);
            encoder
                .write_image(&rgb, w, h, ExtendedColorType::Rgb8)
                .unwrap();
            out
        };
        let red = |w, h| picture(w, h, [200, 0, 0], None);
        // As far off the photo's 3:2 as an a7C II's 1616 × 1080.
        let own = picture(202, 135, [0, 200, 0], None);
        let others = [red(600, 400), red(400, 300), red(300, 200)];
        let kinds = [0x0002_0001, 0x0001_0002, 0x0005_0000];
        let mut filed: Vec<(u32, &[u8])> = (kinds.into_iter())
            .zip(others.iter().map(Vec::as_slice))
            .collect();
        std::fs::write(&path, crate::testing::mpf(&photo, &filed)).unwrap();
        assert!(preview(&path).is_none());

        filed.push((0x0001_0001, &own));
        std::fs::write(&path, crate::testing::mpf(&photo, &filed)).unwrap();
        let shown = crate::thumb::embedded(&path).unwrap();
        assert_eq!(shown.dimensions(), (135, 202), "upright as the photo is");
        assert!(
            shown.get_pixel(60, 60).0[1] > 190,
            "{:?}",
            shown.get_pixel(60, 60)
        );

        // In its own profile where it names one, as in the photo's.
        let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let tagged = picture(202, 135, [0, 200, 0], Some(p3));
        std::fs::write(
            &path,
            crate::testing::mpf(&photo, &[(0x0001_0002, &tagged)]),
        )
        .unwrap();
        let tagged = crate::thumb::embedded(&path).unwrap();
        assert!(tagged.get_pixel(60, 60).0[1] > shown.get_pixel(60, 60).0[1] + 3);

        std::fs::write(&path, photo).unwrap();
        assert!(preview(&path).is_none(), "a photo without any");
    }

    /// EXIF with `space` as its ColorSpace and `index` as its InteroperabilityIndex.
    fn dcf(space: u16, index: &[u8; 4]) -> Vec<u8> {
        let mut out = b"MM\0\x2a\0\0\0\x08".to_vec();
        // The Exif directory at 26, the interoperability one at 56, a count of 1 for each.
        for (tag, ty, count, value, last) in [
            (0x8769u16, 4u16, 1u32, 26u32.to_be_bytes(), true),
            (0xA001, 3, 1, (u32::from(space) << 16).to_be_bytes(), false),
            (0xA005, 4, 1, 56u32.to_be_bytes(), true),
            (0x0001, 2, 4, *index, true),
        ] {
            match tag {
                0xA005 => {}
                0xA001 => out.extend(2u16.to_be_bytes()),
                _ => out.extend(1u16.to_be_bytes()),
            }
            out.extend(tag.to_be_bytes());
            out.extend(ty.to_be_bytes());
            out.extend(count.to_be_bytes());
            out.extend(value);
            if last {
                out.extend([0; 4]);
            }
        }
        out
    }

    /// Only the index of DCF's option files makes a JPEG without a profile Adobe RGB, whatever it is
    /// called, in the photo, in the preview filed after it, in the thumbnail and in a save.
    #[test]
    fn a_jpeg_whose_exif_alone_names_adobe_rgb_is_read_and_saved_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let red = [200, 40, 40].repeat(48 * 32);
        let written = |name: &str, exif: Option<Vec<u8>>, icc: Option<Vec<u8>>| {
            let path = dir.path().join(name);
            let mut out = Vec::new();
            let mut encoder = JpegEncoder::new_with_quality(&mut out, 100);
            if let Some(exif) = exif {
                encoder.set_exif_metadata(exif).unwrap();
            }
            if let Some(icc) = icc {
                encoder.set_icc_profile(icc).unwrap();
            }
            encoder
                .write_image(&red, 48, 32, ExtendedColorType::Rgb8)
                .unwrap();
            std::fs::write(&path, out).unwrap();
            path
        };
        let adobe = moxcms::ColorProfile::new_adobe_rgb().encode().unwrap();
        let tagged = decode(&written("tagged.jpg", None, Some(adobe))).unwrap();
        let camera = written("IMG_1.JPG", Some(dcf(0xFFFF, b"R03\0")), None);
        let decoded = decode(&camera).unwrap();
        assert!(decoded.pixels == tagged.pixels);

        let plain = decode(&written("plain.jpg", None, None)).unwrap();
        assert!(decoded.pixels.data[0] > 1.1 * plain.pixels.data[0]);
        let srgb = color::srgb_profile();
        for (exif, icc) in [
            (dcf(0xFFFF, b"R98\0"), None),
            (dcf(0xFFFF, b"\0\0\0\0"), None),
            (dcf(1, b"R03\0"), None),
            (dcf(0xFFFF, b"R03\0"), Some(srgb)),
        ] {
            let got = decode(&written("_DSC0001.JPG", Some(exif), icc.clone())).unwrap();
            let near = |(a, b): (&f32, &f32)| (a - b).abs() < 1e-3;
            assert!((got.pixels.data.iter().zip(&plain.pixels.data)).all(near));
            assert_eq!(got.icc, icc);
        }

        let shown = crate::thumb::pixels(&camera, 64).unwrap().rgba;
        let photo = std::fs::read(&camera).unwrap();
        let bare = std::fs::read(dir.path().join("plain.jpg")).unwrap();
        let filed = crate::testing::mpf(&photo, &[(0x0001_0002, &bare)]);
        std::fs::write(&camera, filed).unwrap();
        assert!(crate::thumb::embedded(&camera).unwrap() == shown);

        let saved = dir.path().join("saved.jpg");
        let opts = crate::export::ExportOptions::default();
        crate::export::export(&camera, &Default::default(), &saved, &opts).unwrap();
        let saved = decode(&saved).unwrap();
        assert_eq!(saved.icc, decoded.icc);
        assert!((saved.pixels.data[0] - decoded.pixels.data[0]).abs() < 0.01);
        // The index follows a save in sRGB, and stands beside any other space.
        let index = |space| {
            let exif = crate::exif::fitted(dcf(0xFFFF, b"R03\0"), 48, 32, space).unwrap();
            [b"R03", b"R98"].map(|index| exif.windows(3).any(|w| w == index))
        };
        assert_eq!([index(1), index(0xFFFF)], [[false, true], [true, false]]);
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
    fn a_grey_profile_is_converted_as_grey() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grey.png");
        let mut out = Vec::new();
        let mut encoder = PngEncoder::new(&mut out);
        let linear = moxcms::ColorProfile::new_gray_with_gamma(1.0);
        encoder.set_icc_profile(linear.encode().unwrap()).unwrap();
        encoder
            .write_image(&[128], 1, 1, ExtendedColorType::L8)
            .unwrap();
        std::fs::write(&path, out).unwrap();
        let rgb = first(&path);
        assert!(grey_at(rgb, LINEAR_128), "{rgb:?}");
    }

    /// A CMYK profile whose paper is white and whose every ink is black, so that black ink alone
    /// mixes linearly between the two, to D50's XYZ halved at half of it.
    fn cmyk_profile() -> Vec<u8> {
        use moxcms::{LutDataType, LutStore, LutType, LutWarehouse};
        // XYZ in 16 bits, 1.0 at 0x8000, the first input the slowest of the grid's corners.
        let white = [31595u16, 32768, 27030];
        let clut = (0..16).flat_map(|i| if i == 0 { white } else { [0; 3] });
        let lut = LutWarehouse::Lut(LutDataType {
            num_input_channels: 4,
            num_output_channels: 3,
            num_clut_grid_points: 2,
            matrix: moxcms::Matrix3d::IDENTITY,
            num_input_table_entries: 2,
            num_output_table_entries: 2,
            input_table: LutStore::Store16([0, 65535].repeat(4)),
            clut_table: LutStore::Store16(clut.collect()),
            output_table: LutStore::Store16([0, 65535].repeat(3)),
            lut_type: LutType::Lut16,
        });
        let d50 = moxcms::Xyzd {
            x: 0.9642,
            y: 1.0,
            z: 0.8249,
        };
        let mut cmyk = moxcms::ColorProfile::default();
        cmyk.color_space = moxcms::DataColorSpace::Cmyk;
        cmyk.pcs = moxcms::DataColorSpace::Xyz;
        cmyk.profile_class = moxcms::ProfileClass::OutputDevice;
        cmyk.white_point = d50;
        cmyk.media_white_point = Some(d50);
        cmyk.lut_a_to_b_perceptual = Some(lut.clone());
        cmyk.lut_a_to_b_colorimetric = Some(lut);
        cmyk.encode().unwrap()
    }

    #[test]
    fn a_cmyk_profile_is_converted_as_cmyk() {
        let dir = tempfile::tempdir().unwrap();
        let icc = cmyk_profile();
        // Half black ink, which `image`'s own formula would read as RGB 128 in sRGB.
        let ink = [0, 0, 0, 128u8];
        for (name, color) in [
            ("cmyk.jpg", jpeg_encoder::ColorType::Cmyk),
            ("ycck.jpg", jpeg_encoder::ColorType::CmykAsYcck),
        ] {
            let path = dir.path().join(name);
            let mut out = Vec::new();
            let mut encoder = jpeg_encoder::Encoder::new(&mut out, 100);
            encoder.add_icc_profile(&icc).unwrap();
            encoder.encode(&ink.repeat(64), 8, 8, color).unwrap();
            std::fs::write(&path, out).unwrap();
            let rgb = first(&path);
            assert!((rgb[1] - 0.5).abs() < 0.02, "{name}: {rgb:?}");
        }
        let path = dir.path().join("cmyk.tif");
        let mut out = std::io::Cursor::new(Vec::new());
        let mut tiff = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
        // `image` lets tiff read no tag of more values than the image's bytes hold at 32 bytes
        // each, so the profile of a smaller TIFF reads as none.
        let mut image = tiff
            .new_image::<tiff::encoder::colortype::CMYK8>(128, 128)
            .unwrap();
        (image.encoder())
            .write_tag(tiff::tags::Tag::IccProfile, &icc[..])
            .unwrap();
        image.write_data(&ink.repeat(128 * 128)).unwrap();
        std::fs::write(&path, out.into_inner()).unwrap();
        let rgb = first(&path);
        assert!((rgb[1] - 0.5).abs() < 0.02, "cmyk.tif: {rgb:?}");
    }

    #[test]
    fn a_preview_is_shrunk_in_the_files_own_colours_before_they_are_converted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checks.png");
        // Black and white checks, which average to 128 in sRGB's values and to 0.5 in light.
        let rgb: Vec<u8> = (0..64 * 64)
            .flat_map(|i| [if (i % 64 + i / 64) % 2 == 0 { 0 } else { 255 }; 3])
            .collect();
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(&rgb, 64, 64, ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(&path, out).unwrap();

        let decoded = decode_scaled(&path, 16).unwrap();
        assert_eq!((decoded.pixels.width, decoded.pixels.height), (16, 16));
        let middle = &decoded.pixels.data[(8 * 16 + 8) * 4..][..3];
        let want = srgb_eotf(128) as f32;
        assert!(
            middle.iter().all(|v| (v - want).abs() < 0.02),
            "{middle:?} for {want}"
        );
    }

    #[test]
    fn a_tiff_larger_than_images_default_allowance_decodes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.tif");
        // An uncompressed grey TIFF of 537.6 MB in one strip, a hole in the file, over the
        // 512 MiB `image` allows by default.
        let (w, h) = (24_000u32, 22_400u32);
        let entries: [(u16, u16, u32); 9] = [
            (256, 4, w),
            (257, 4, h),
            (258, 3, 8),
            (259, 3, 1),
            (262, 3, 1),
            (273, 4, 128),
            (277, 3, 1),
            (278, 4, h),
            (279, 4, w * h),
        ];
        let mut tiff = b"II*\0\x08\0\0\0\x09\0".to_vec();
        for (tag, ty, value) in entries {
            tiff.extend(tag.to_le_bytes());
            tiff.extend(ty.to_le_bytes());
            tiff.extend(1u32.to_le_bytes());
            tiff.extend(value.to_le_bytes());
        }
        tiff.resize(128, 0);
        std::fs::write(&path, tiff).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(128 + u64::from(w * h)).unwrap();

        let source = read(&path).unwrap();
        assert_eq!((source.image.width(), source.image.height()), (w, h));
    }

    #[test]
    fn a_tiffs_exif_comes_from_its_own_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("canon.tif");
        let mut out = std::io::Cursor::new(Vec::new());
        let mut tiff = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
        let mut image = tiff
            .new_image::<tiff::encoder::colortype::RGB8>(2, 2)
            .unwrap();
        (image.encoder())
            .write_tag(tiff::tags::Tag::Make, "Canon")
            .unwrap();
        image.write_data(&[128; 12]).unwrap();
        std::fs::write(&path, out.into_inner()).unwrap();

        let exif = decode(&path).unwrap().exif.expect("the TIFF's EXIF");
        let exif = ::exif::Reader::new().read_raw(exif).unwrap();
        let make = exif.get_field(::exif::Tag::Make, ::exif::In::PRIMARY);
        assert_eq!(
            make.map(|f| f.display_value().to_string()),
            Some("\"Canon\"".into())
        );
    }

    /// A preview of a 24 MP JPEG at 2048 px and its peak memory, on the P-cores of a release build:
    /// `taskset -c 0-7 cargo test --release -p violetear-core -- --ignored --nocapture decode::`.
    #[test]
    #[ignore = "timing, run by hand"]
    fn timings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.jpg");
        let (w, h) = (6000u32, 4000u32);
        let rgb: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                let n = (i.wrapping_mul(2_654_435_761) >> 29) as u8;
                [(x / 24) as u8 ^ n, (y / 16) as u8, ((x + y) / 40) as u8 ^ n]
            })
            .collect();
        jpeg(&path, (w, h), &rgb, None);
        drop(rgb);
        let peak = || {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
            let kb: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
            kb / 1024
        };
        for _ in 0..3 {
            // Resets the peak to what the process holds now.
            std::fs::write("/proc/self/clear_refs", "5").unwrap();
            let start = std::time::Instant::now();
            let decoded = decode_scaled(&path, 2048).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1e3;
            let size = (decoded.pixels.width, decoded.pixels.height);
            println!(
                "bench decode-24mp-preview {size:?} {ms:.0} ms peak {} MB",
                peak()
            );
        }
        // What the decoder itself takes, which zune-jpeg has no scaled decode to cut.
        let start = std::time::Instant::now();
        read(&path).unwrap();
        let ms = start.elapsed().as_secs_f64() * 1e3;
        println!("bench decode-24mp-read {ms:.0} ms");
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

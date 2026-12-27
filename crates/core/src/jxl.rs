//! JPEG XL photos, read by the libjxl project's own decoder in Rust.
//!
//! The codestream turns its picture itself, which the decoder does, so the Orientation of the EXIF
//! counts for nothing (ISO/IEC 18181-2).

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use bytemuck::Pod;
use image::metadata::Orientation;
use image::{DynamicImage, ImageBuffer};
use jxl::api::{
    AlphaMode, Event, ExtraChannel, JxlBitDepth, JxlDecoder, JxlDecoderOptions, JxlOutputBuffer,
    JxlParallelRunner, JxlParallelRunnerFun, JxlPixelFormat, ProfileLevel,
};
use rayon::prelude::*;

use crate::decode::{MAX_ALLOC, Source};
use crate::video::boxes;
use crate::{Error, Result};

/// The box a file of boxes starts with, where a bare codestream starts with its own two bytes.
const BOXED: &[u8] = b"\0\0\0\x0cJXL \r\n\x87\n";

/// The most bytes of metadata unpacked, since a few packed ones may stand for any number.
const LONGEST: u64 = 16 << 20;

/// Whether a file that starts with `head` is a JPEG XL.
pub(crate) fn is(head: &[u8]) -> bool {
    head.starts_with(&[0xFF, 0x0A]) || boxed(head)
}

/// Whether the JPEG XL that starts with `head` is made of boxes, which alone hold metadata.
pub(crate) fn boxed(head: &[u8]) -> bool {
    head.starts_with(BOXED)
}

/// The upright size the JPEG XL in `file` declares, `None` for any other file.
pub(crate) fn size(file: &mut (impl Read + Seek)) -> Option<(u32, u32)> {
    sniffed(file).filter(|head| is(head))?;
    let mut decoder = JxlDecoder::new(options());
    let mut file = BufReader::new(file);
    let read = catch_unwind(AssertUnwindSafe(|| decoder.process(&mut file, None, None)));
    let Ok(Ok(Event::BasicInfo)) = read else {
        return None;
    };
    let (width, height) = decoder.basic_info()?.size;
    Some((width.try_into().ok()?, height.try_into().ok()?))
}

/// The EXIF of the JPEG XL in `file`, a TIFF structure.
pub(crate) fn exif(file: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    let mut exif = metadata(file, b"Exif")?;
    // Behind how far from there the TIFF starts.
    let at = u32::from_be_bytes(*exif.first_chunk()?) as usize;
    let at = at.checked_add(4).filter(|&at| at < exif.len())?;
    exif.drain(..at);
    Some(exif)
}

/// What the box of `kind` in the JPEG XL in `file` holds, unpacked where it is packed.
fn metadata(file: &mut (impl Read + Seek), kind: &[u8; 4]) -> Option<Vec<u8>> {
    sniffed(file).filter(|head| boxed(head))?;
    let end = file.seek(SeekFrom::End(0)).ok()?;
    boxes(file, 0..end).into_iter().find_map(|(name, body)| {
        let packed = &name == b"brob";
        if !packed && &name != kind {
            return None;
        }
        file.seek(SeekFrom::Start(body.start)).ok()?;
        let mut body = file.by_ref().take(body.end - body.start);
        let mut held = [0; 4];
        if packed && (body.read_exact(&mut held).is_err() || &held != kind) {
            return None;
        }
        let mut bytes = Vec::new();
        let read = match packed {
            true => brotli_decompressor::Decompressor::new(body, 4 << 10)
                .take(LONGEST)
                .read_to_end(&mut bytes),
            false => body.take(LONGEST).read_to_end(&mut bytes),
        };
        read.is_ok().then_some(bytes)
    })
}

/// The first bytes of `file`, which is left at its start.
fn sniffed(file: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    file.rewind().ok()?;
    file.by_ref()
        .take(BOXED.len() as u64)
        .read_to_end(&mut head)
        .ok()?;
    file.rewind().ok()?;
    Some(head)
}

/// The photo at `path`, the first frame of an animation, decoded on this thread where `threads` is
/// 1 and on rayon's otherwise.
pub(crate) fn read(path: &Path, threads: usize) -> Result<Source> {
    let opened = |e| Error::io(path.display(), e);
    let mut file = BufReader::new(std::fs::File::open(path).map_err(opened)?);
    let read = catch_unwind(AssertUnwindSafe(|| pixels(&mut file, threads)));
    let (image, icc) = read
        .unwrap_or_else(|_| Err("its decoder panicked".to_string()))
        .map_err(|e| Error::Decode(format!("{}: {e}", path.display())))?;
    Ok(Source {
        image,
        icc,
        exif: exif(&mut file),
        xmp: metadata(&mut file, b"xml "),
        iptc: None,
        orientation: Orientation::NoTransforms,
    })
}

/// The first picture in `file` and the profile it is in.
///
/// It comes in the whole numbers the file was made of, but where its colours are stored in JPEG XL's
/// own and its profile is one the decoder cannot convert into. For whole numbers the decoder cuts
/// such colours off at sRGB, so they come as floats, which hold what lies outside.
fn pixels(
    file: &mut BufReader<std::fs::File>,
    threads: usize,
) -> Result<(DynamicImage, Option<Vec<u8>>), String> {
    let mut decoder = JxlDecoder::new(options());
    let mut runner = Rayon;
    let mut next = |decoder: &mut JxlDecoder, out: Option<&mut [JxlOutputBuffer]>| {
        let runner = (threads != 1).then_some(&mut runner as &mut dyn JxlParallelRunner);
        match decoder.process(file, out, runner) {
            Ok(Event::NeedMoreInput { .. } | Event::Complete) => Err("it is cut short".to_string()),
            Ok(event) => Ok(event),
            Err(e) => Err(e.to_string()),
        }
    };
    while next(&mut decoder, None)? != Event::BasicInfo {}
    let info = decoder.basic_info().expect("just read");
    let (width, height) = info.size;
    let extra = info.extra_channels.len();
    let alpha = (info.extra_channels.iter()).any(|c| c.ec_type == ExtraChannel::Alpha);
    let mut bits = match info.bit_depth {
        JxlBitDepth::Int { bits_per_sample } if bits_per_sample <= 8 => 8,
        JxlBitDepth::Int { bits_per_sample } if bits_per_sample <= 16 => 16,
        _ => 32,
    };
    let own = decoder.embedded_color_profile().cloned();
    loop {
        let format = match (bits, alpha) {
            (8, false) => JxlPixelFormat::rgb8(extra),
            (8, true) => JxlPixelFormat::rgba8(extra),
            (16, false) => JxlPixelFormat::rgb16(extra),
            (16, true) => JxlPixelFormat::rgba16(extra),
            (_, false) => JxlPixelFormat::rgb_f32(extra),
            (_, true) => JxlPixelFormat::rgba_f32(extra),
        };
        decoder
            .set_pixel_format(format)
            .map_err(|e| e.to_string())?;
        let into = decoder.output_color_profile();
        let kept = own
            .as_ref()
            .zip(into)
            .is_some_and(|(own, into)| own.same_color_encoding(into));
        if kept || bits == 32 {
            break;
        }
        bits = 32;
    }
    let icc = (decoder.output_color_profile()).and_then(|p| Some(p.try_as_icc()?.into_owned()));

    let row = width * if alpha { 4 } else { 3 };
    let samples = row
        .checked_mul(height)
        .filter(|n| (n * bits / 8) as u64 <= MAX_ALLOC);
    let samples = samples.ok_or("it is too large")?;
    let mut fill = |out: &mut [u8]| {
        let mut out = [JxlOutputBuffer::new(out, height, row * bits / 8)];
        while !matches!(
            next(&mut decoder, Some(&mut out))?,
            Event::FrameComplete { .. }
        ) {}
        Ok::<_, String>(())
    };
    let (w, h) = (width as u32, height as u32);
    let image =
        match (bits, alpha) {
            (8, false) => ImageBuffer::from_raw(w, h, filled(samples, &mut fill)?)
                .map(DynamicImage::ImageRgb8),
            (8, true) => ImageBuffer::from_raw(w, h, filled(samples, &mut fill)?)
                .map(DynamicImage::ImageRgba8),
            (16, false) => ImageBuffer::from_raw(w, h, filled(samples, &mut fill)?)
                .map(DynamicImage::ImageRgb16),
            (16, true) => ImageBuffer::from_raw(w, h, filled(samples, &mut fill)?)
                .map(DynamicImage::ImageRgba16),
            (_, false) => ImageBuffer::from_raw(w, h, filled(samples, &mut fill)?)
                .map(DynamicImage::ImageRgb32F),
            (_, true) => ImageBuffer::from_raw(w, h, filled(samples, &mut fill)?)
                .map(DynamicImage::ImageRgba32F),
        };
    Ok((image.expect("as many samples as it has"), icc))
}

/// `samples` values `fill` writes the bytes of.
fn filled<T: Pod>(
    samples: usize,
    fill: &mut impl FnMut(&mut [u8]) -> Result<(), String>,
) -> Result<Vec<T>, String> {
    let mut out = vec![T::zeroed(); samples];
    fill(bytemuck::cast_slice_mut(&mut out))?;
    Ok(out)
}

/// The decoder's options, with a limit it holds a file's own numbers against before it allocates.
fn options() -> JxlDecoderOptions {
    let mut options = JxlDecoderOptions::default();
    options.sample_limit = Some((MAX_ALLOC / 4) as usize);
    options.alpha_mode = AlphaMode::Unpremultiplied;
    // A photo of floating-point samples is of the higher level.
    options.max_profile_level = ProfileLevel::Main10;
    options
}

/// The decoder's work on rayon's threads.
struct Rayon;

impl JxlParallelRunner for Rayon {
    fn run(&mut self, num: usize, work: &JxlParallelRunnerFun<'_>) -> jxl::error::Result<()> {
        (0..num).into_par_iter().try_for_each(work)
    }

    fn num_threads(&self) -> usize {
        rayon::current_num_threads()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{decode, decode_scaled};
    use jixel::{EncodeConfig, Orientation as Turn, encode_image, encode_image_16bit};

    /// 64 × 32 of `left` beside `right`, in the depth of `T`.
    fn halves<T: Copy>(left: [T; 3], right: [T; 3]) -> Vec<T> {
        let row: Vec<T> = [left.repeat(32), right.repeat(32)].concat();
        row.repeat(32)
    }

    fn write(dir: &tempfile::TempDir, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.path().join("a.jxl");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_photo_is_turned_once_and_keeps_its_depth_its_gamut_and_its_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let config = (EncodeConfig::default().with_lossless(true))
            .with_icc_profile(p3.clone())
            .with_exif(crate::testing::camera("Canon", "2026:12:27 10:00:00"))
            .with_orientation(Turn::Rotate90);
        let samples = halves([65535, 0, 0], [32000; 3]);
        let file = encode_image_16bit(&samples, 64, 32, &config).unwrap();
        // Its XMP packed, as Brotli holds bytes it leaves as they are, behind the two boxes each
        // file starts with.
        let xmp = b"<x:xmpmeta/>";
        let head = (xmp.len() as u32 - 1) << 4 | 1 << 20;
        let packed = [&head.to_le_bytes()[..3], xmp, &[3]].concat();
        let packed = crate::raw::boxed(b"brob", &[b"xml ", &packed]);
        let path = write(&dir, &[&file[..32], &packed, &file[32..]].concat());

        let decoded = decode(&path).unwrap();
        assert_eq!((decoded.pixels.width, decoded.pixels.height), (32, 64));
        assert!((decoded.pixels.data[0] - 0.7539).abs() < 2e-3);
        let grey = decoded.pixels.data[63 * 32 * 4];
        let want = ((32000.0 / 65535.0 + 0.055) / 1.055f32).powf(2.4);
        assert!((grey - want).abs() < 1e-4, "{grey} for {want}");
        assert_eq!(decoded.xmp.as_deref(), Some(&xmp[..]));
        assert!(decoded.exif.is_some());

        let said = crate::exif::read(&path).unwrap();
        assert_eq!((said.width, said.height, said.orientation), (32, 64, 1));
        assert_eq!(said.make, "Canon");
        assert!(said.taken.is_some());
    }

    /// As most are stored that are not lossless, in JPEG XL's own colours.
    #[test]
    fn a_colour_outside_srgb_survives_a_profile_the_decoder_cannot_convert_into() {
        let dir = tempfile::tempdir().unwrap();
        // ProPhoto's green as sampled curves, which has no name among JPEG XL's own.
        let mut wide = moxcms::ColorProfile::new_pro_photo_rgb();
        let curve = (0..1024).map(|i| ((i as f32 / 1023.0).powf(1.7) * 65535.0) as u16);
        let curve = Some(moxcms::ToneReprCurve::Lut(curve.collect()));
        (wide.red_trc, wide.green_trc, wide.blue_trc) = (curve.clone(), curve.clone(), curve);
        let config =
            (EncodeConfig::default().with_distance(0.1)).with_icc_profile(wide.encode().unwrap());
        let samples = halves([40u8, 200, 40], [128; 3]);
        let path = write(&dir, &encode_image(&samples, 64, 32, &config).unwrap());
        let decoded = decode(&path).unwrap();
        let [r, g, b] = [0, 1, 2].map(|c| decoded.pixels.data[16 * 64 * 4 + 8 * 4 + c]);
        // Cut off at sRGB its red would be a third of its green or more.
        assert!(r < 0.1 * g && b < 0.2 * g, "{r} {g} {b}");
    }

    /// The decoder names PQ in the profile it makes, which puts white where a HEIF's is.
    #[test]
    fn hdr_has_its_diffuse_white_at_one() {
        let dir = tempfile::tempdir().unwrap();
        let config = (EncodeConfig::default().with_lossless(true))
            .with_color_encoding(jixel::ColorEncoding::bt2020_pq());
        // Red alone, since greys would be stored as a grey picture's.
        let code = |signal: f32| [(signal * 65535.0) as u16, 20000, 20000];
        let samples = halves(code(0.5807), code(0.7518));
        let path = write(
            &dir,
            &encode_image_16bit(&samples, 64, 32, &config).unwrap(),
        );
        let decoded = decode(&path).unwrap();
        for (x, want) in [(0, 1.0), (63, 1000.0 / 203.0)] {
            let v = decoded.pixels.data[x * 4];
            assert!((v / want - 1.0).abs() < 0.01, "{v} for {want}");
        }
    }

    /// Neither a panic nor memory a header alone asks for.
    #[test]
    fn a_damaged_file_does_not_decode() {
        let dir = tempfile::tempdir().unwrap();
        let config = (EncodeConfig::default())
            .with_exif(crate::testing::camera("Canon", "2026:12:27 10:00:00"));
        let whole = encode_image(&halves([20u8, 90, 200], [128; 3]), 64, 32, &config).unwrap();
        crate::testing::damaged(&whole, |bytes| {
            let path = write(&dir, bytes);
            let _ = (decode_scaled(&path, 16), crate::exif::read(&path));
        });
        // In its picture, which its EXIF follows.
        let cut = write(&dir, &whole[..whole.len() / 3]);
        assert!(matches!(decode_scaled(&cut, 16), Err(Error::Decode(_))));
        // A bare codestream whose header claims 1073741824 × 1073741824.
        let huge = [0xFF, 0x0A, 0xFE, 0xFF, 0xFF, 0xFF, 0x1F, 0, 0, 0, 0, 0];
        assert!(size(&mut std::io::Cursor::new(&huge)).is_none());
        assert!(matches!(
            decode_scaled(&write(&dir, &huge), 16),
            Err(Error::Decode(_))
        ));
    }
}

//! A RAW developed for the engine, its embedded preview, and the EXIF of a RAW that
//! `kamadak-exif` cannot read, all through `rawler` (user decisions 2026-12-17).
//!
//! rawler maps a file with `MAP_POPULATE`, which reads all of it, so a read of the preview or the
//! EXIF takes the file's first [`HEAD`] bytes and the whole file only where those are not enough,
//! as for a CR3's metadata, part of which lies at its end, though [`exif`] mostly does without
//! that part. A head that ends inside what is read fails, since rawler checks every offset against
//! the bytes it has. Zeros stand for the bytes left out only where [`head`] and [`developed_size`]
//! say so.
//! A development reads the whole file, as its photosites fill most of it.

mod ciff;
mod highlights;
mod rcd;
mod tiles;

use std::fs::File;
use std::io::{Cursor, Read as _, Seek as _, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

use chrono::{FixedOffset, NaiveDateTime};
use image::metadata::Orientation;
use image::{DynamicImage, Rgba32FImage};
use rawler::decoders::{Decoder, FormatHint, RawDecodeParams, RawMetadata, WellKnownIFD};
use rawler::formats::tiff::ifd::OffsetMode;
use rawler::formats::tiff::reader::TiffReader as _;
use rawler::formats::tiff::{GenericTiffReader, IFD, Rational, Value};
use rawler::imgop::sensor::xtrans::markesteijn::XTransMarkesteijnDemosaic;
use rawler::imgop::sensor::{Demosaic, SensorType};
use rawler::imgop::{Dim2, Point, Rect};
use rawler::lens::LensDescription;
use rawler::pixarray::PixF32;
use rawler::rawimage::{BlackLevel, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, ExifTag, TiffCommonTag};
use rawler::{CFA, RawImage, RawImageData};
use rayon::prelude::*;

use crate::decode::{Decoded, Rgba32F, Source};
use crate::photo::Exif;
use crate::{Error, Result, develop};

/// What a read takes of a RAW first: the metadata and the largest preview of the ARW, CR3, NEF,
/// RAF, ORF and RW2 samples tried lie in it, all but the CR3's metadata, which takes the whole
/// file.
const HEAD: u64 = 8 << 20;

/// The box a CR3 starts with, after its length.
const CR3: &[u8] = b"ftypcrx ";

/// What a RAF starts with.
const RAF: &[u8] = b"FUJIFILM";

/// What an ORF and an RW2 start with, a TIFF but for its mark.
const MARKED: [&[u8]; 4] = [b"IIU\0", b"IIRO", b"IIRS", b"MMOR"];

/// `path`'s largest embedded picture as it is stored, the full-size one where rawler finds one,
/// else its preview, else its thumbnail, with the orientation the RAW's metadata gives it. `None`
/// where rawler reads none, as of an ORF, whose development stands in for it (`thumb::pixels`).
pub(crate) fn preview(path: &Path) -> Result<Option<Source>> {
    let params = RawDecodeParams::default();
    let found = read(path, |file, decoder, whole| {
        // Read first, so a head that lacks it fails before a preview is decoded for nothing.
        let exif = match metadata(file, decoder) {
            Ok(meta) => meta.exif,
            // The rest of the file may hold it, as a CR3's does.
            Err(e) if !whole => return Err(e),
            Err(_) => Default::default(),
        };
        let orientation = exif
            .orientation
            .and_then(|o| Orientation::from_exif(u8::try_from(o).ok()?));
        let image = match decoder.full_image(file, &params)? {
            Some(image) => Some(image),
            None => match decoder.preview_image(file, &params)? {
                Some(image) => Some(image),
                None => decoder.thumbnail_image(file, &params)?,
            },
        };
        let Some(image) = image else {
            return Ok(None);
        };
        Ok(Some((
            image,
            preview_profile(file, decoder, exif.color_space),
            orientation.unwrap_or(Orientation::NoTransforms),
        )))
    })?;
    Ok(found.map(|(image, icc, orientation)| Source {
        image,
        icc,
        exif: None,
        xmp: None,
        iptc: None,
        orientation,
    }))
}

/// The profile of the picture `file` embeds, Adobe RGB's where its camera was set to that, `None`
/// for sRGB, as rawler hands out neither the picture's own profile nor its EXIF. `space` is the
/// `ColorSpace` of the RAW's EXIF.
// ponytail: an older Pentax's DNG says it in private data and a phone's DNG may hold Display P3,
// and both are read as sRGB.
fn preview_profile(file: &RawSource, decoder: &dyn Decoder, space: Option<u16>) -> Option<Vec<u8>> {
    let noted = |tag: u16, adobe| Some(notes(file)?.get_entry(tag)?.force_u16(0) == adobe);
    let adobe = match decoder.format_hint() {
        // These cameras offer no other space but sRGB, so uncalibrated means this one, though a
        // CR2 names the index of sRGB beside it. A Canon's HDR PQ says so too, but holds no
        // picture rawler reads.
        FormatHint::ARW | FormatHint::CR2 | FormatHint::CR3 | FormatHint::RAF => {
            matches!(space, Some(2 | 0xFFFF))
        }
        FormatHint::NEF | FormatHint::NRW => noted(0x1E, 2)?,
        FormatHint::PEF => noted(0x37, 1)?,
        FormatHint::DNG => {
            let root = decoder.ifd(WellKnownIFD::Root).ok()??;
            root.get_entry(DngTag::PreviewColorSpace)?.force_u16(0) == 3
        }
        FormatHint::RW2 => {
            const JPEG: u16 = 0x2E;
            let tiff = GenericTiffReader::new_with_buffer(file.buf(), 0, 0, None).ok()?;
            let jpeg = tiff.root_ifd().get_entry(JPEG)?.get_data();
            return crate::decode::jpeg_of(jpeg.clone())?.1;
        }
        _ => false,
    };
    adobe.then(crate::color::adobe_rgb_profile)
}

/// The maker note of a RAW built like a TIFF.
fn notes(file: &RawSource) -> Option<IFD> {
    let tiff = GenericTiffReader::new_with_buffer(file.buf(), 0, 0, None).ok()?;
    let exif = tiff.find_first_ifd_with_tag(ExifTag::MakerNotes)?;
    let notes = exif.parse_makernote(&mut file.reader(), OffsetMode::Absolute, &[]);
    notes.ok().flatten()
}

/// How much brighter a development is than the sensor's scale, one EV, since a camera meters
/// middle grey about three stops under its white and its JPEG lifts it so (user decision
/// 2026-12-19).
const LIFT: f64 = 2.0;

/// The RAW at `path` developed into linear Rec.2020 for the engine, upright, at half its size, a
/// third for X-Trans, where `half` asks, as a screen's preview is, with its whole upright size and
/// its EXIF for a save to carry.
///
/// Its photosites are scaled from the black to the white level and multiplied by the camera's
/// white balance, and those blown past the sensor's white are rebuilt from the colours about them
/// ([`highlights`]), before a demosaic fills in the colours each one lacks, RCD whole and a 2 × 2
/// superpixel at half size, or for X-Trans Markesteijn's whole and a 3 × 3 superpixel at a third.
/// A linear RAW, as a phone's or Lightroom's DNG, holds all three already, and a monochrome
/// sensor's one stands for them. The camera's colour matrix then takes them through XYZ into
/// Rec.2020, one EV up ([`LIFT`]). Nothing is clipped or toned, so the pipeline gets the scene's
/// light as the sensor saw it.
pub(crate) fn develop(path: &Path, half: bool) -> Result<Decoded> {
    let failed = |why: String| Error::Decode(format!("{}: {why}", path.display()));
    let io = |e| Error::io(path.display(), e);
    // A placeholder, which rawler would log an error for at each of its decoders.
    if std::fs::metadata(path).map_err(io)?.len() == 0 {
        return Err(failed("it is empty".to_string()));
    }
    let file = RawSource::new(path).map_err(io)?;
    let developed = catch_unwind(AssertUnwindSafe(|| {
        let decoder = rawler::get_decoder(&file).map_err(|e| e.to_string())?;
        let params = RawDecodeParams::default();
        let mut raw = (decoder.raw_image(&file, &params, false)).map_err(|e| e.to_string())?;
        // Of a DNG alone.
        let ifd = decoder.ifd(WellKnownIFD::Raw).ok().flatten();
        if ifd.as_ref().is_some_and(|ifd| restarts(&file, ifd)) {
            return Err("its lossless JPEG restarts, which is not decoded yet".to_string());
        }
        let root = decoder.ifd(WellKnownIFD::Root).ok().flatten();
        let version = root
            .as_ref()
            .and_then(|root| root.get_entry(DngTag::DNGVersion));
        if version.is_some_and(|version| version.get_data().starts_with(&[1, 0]))
            && let (Some(ifd), RawImageData::Integer(data)) = (&ifd, &mut raw.data)
        {
            tiles::read_anew(file.buf(), ifd, data);
        }
        let curves = ifd.and_then(|ifd| curves(&ifd));
        let hint = decoder.format_hint();
        if (raw.wb_coeffs[0].is_nan() || hint == FormatHint::KDC)
            && let Some(wb) = kodak_balance(&file)
        {
            raw.wb_coeffs = wb;
        }
        if matches!(hint, FormatHint::KDC | FormatHint::ORF)
            && let RawPhotometricInterpretation::Cfa(config) = &mut raw.photometric
            && let Some(cfa) = mosaic(&file)
        {
            config.cfa = cfa;
        }
        if hint == FormatHint::ORF
            && let Some(black) = olympus_black(&file)
        {
            raw.blacklevel = black;
        }
        let meta = metadata(&file, decoder.as_ref()).ok();
        // The metadata's, as the embedded preview is turned by.
        let orientation = (meta.as_ref())
            .and_then(|m| m.exif.orientation)
            .unwrap_or_else(|| raw.orientation.to_u16());
        let exif = meta.as_ref().and_then(|m| exif_of(m, &raw));
        let scale = raw.camera.default_scale.0;
        let (pixels, size) = developed(raw, curves, half)?;
        let (width, height) = squared((pixels.width, pixels.height), scale);
        let pixels = crate::decode::resized(pixels, width, height, false);
        let pixels = pixels.map_err(|e| e.to_string())?;
        Ok::<_, String>(((pixels, squared(size, scale)), orientation, exif))
    }));
    let ((pixels, size), orientation, exif) = match developed {
        Ok(developed) => developed.map_err(failed)?,
        Err(_) => return Err(failed("its decoder panicked".to_string())),
    };
    let orientation = (u8::try_from(orientation).ok())
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::NoTransforms);
    let image = Rgba32FImage::from_raw(pixels.width, pixels.height, pixels.data);
    let mut image = DynamicImage::ImageRgba32F(image.expect("four values a pixel"));
    image.apply_orientation(orientation);
    Ok(Decoded {
        pixels: Rgba32F {
            width: image.width(),
            height: image.height(),
            data: image.into_rgba32f().into_raw(),
        },
        size: crate::decode::upright(size, orientation),
        icc: None,
        exif,
        xmp: None,
        iptc: None,
    })
}

/// The polynomial of each of three colours, from its constant up, that takes a sample to its light.
type Curves = [Vec<f32>; 3];

/// `raw`, whose samples lie on `curves` where it has any, developed as [`develop`] says, as it
/// lies on the sensor, with its whole size.
fn developed(
    mut raw: RawImage,
    curves: Option<Curves>,
    half: bool,
) -> std::result::Result<(Rgba32F, (u32, u32)), String> {
    if raw.fuji_rotation_width.is_some() {
        return Err("its sensor is turned by 45°, which is not developed yet".to_string());
    }
    // Canon's sRAW, whose black level rawler takes for a mosaic's, and the DNGs of Sigma's Foveon
    // sensors, which their colour matrix alone leaves pale.
    let untrue = raw.camera.mode.starts_with("sRaw") || (raw.cpp == 3 && raw.make == "SIGMA");
    let (mosaic, cpp) = match &raw.photometric {
        RawPhotometricInterpretation::Cfa(config) if config.cfa.is_rgb() => (Some(config), 1),
        RawPhotometricInterpretation::LinearRaw if matches!(raw.cpp, 1 | 3) && !untrue => {
            (None, raw.cpp)
        }
        // ponytail: a sensor of four colours keeps its embedded picture.
        _ => return Err("its sensor's colours are not developed yet".to_string()),
    };
    // What a monochrome sensor saw stands for all three colours.
    let mono = mosaic.is_none() && cpp == 1;
    let (matrix, daylight) = match mono {
        true => ([[1.0, 0.0, 0.0]; 3], [1.0; 3]),
        false => camera_to_rec2020(&raw)?,
    };
    let m = develop::to_f32(&matrix.map(|row| row.map(|v| v * LIFT)));
    let wb = white_balance(raw.wb_coeffs, daylight);
    let whole = Rect::new(Point::zero(), Dim2::new(raw.width, raw.height));
    let active = raw.active_area.unwrap_or(whole);
    let crop = crop(&raw, active);
    let size = (crop.d.w as u32, crop.d.h as u32);
    // From here on the active area alone, whose corner may start within the mosaic's pattern, and
    // a pixel that holds all its colours as a mosaic of three columns.
    let cfa = mosaic.map(|config| config.cfa.shift(active.p.x, active.p.y));
    let color = |row, col| match &cfa {
        Some(cfa) => cfa.color_at(row, col),
        None => col % cpp,
    };
    if let (Some(config), None, RawImageData::Integer(data)) = (mosaic, &curves, &raw.data) {
        let levels = (
            raw.blacklevel.levels[0].as_f32(),
            raw.whitelevel.0[0] as f32,
        );
        let color = |row, col| config.cfa.color_at(row, col);
        if let Some(white) = highlights::reached(data, raw.width, levels, color) {
            raw.whitelevel.0 = vec![white.into()];
        }
    }
    let mut data = balanced(&raw, curves.as_ref(), active, wb, color);
    raw.data = RawImageData::Float(Vec::new());
    let (width, height) = (active.d.w, active.d.h);
    if !mono {
        highlights::rebuild(&mut data, width * cpp, cpp, wb, color);
    }
    if half {
        // A Bayer block of 2 × 2 and an X-Trans block of 3 × 3 each hold all three colours.
        let n = match mosaic {
            Some(config) if config.sensor == SensorType::Xtrans => 3,
            _ => 2,
        };
        let mut small = crop;
        small.scale(1.0 / n as f32);
        let rgb = superpixel(&data, width * cpp, (n, n * cpp), small, color);
        let all = Rect::new(Point::zero(), small.d);
        return Ok((rgba(&rgb, small.d.w, all, &m), size));
    }
    let rgb = match mosaic {
        None => (data.par_chunks_exact(cpp))
            .map(|px| [0, 1, 2].map(|c| px.get(c).copied().unwrap_or(0.0)))
            .collect(),
        Some(config) if config.sensor == SensorType::Xtrans => {
            let pixels = PixF32::new_with(std::mem::take(&mut data), width, height);
            let cfa = config.cfa.shift(active.p.x, active.p.y);
            let area = Rect::new(Point::zero(), active.d);
            let demosaic = XTransMarkesteijnDemosaic::new_pass_1();
            (demosaic.demosaic(&pixels, &cfa, &config.colors, area)).data
        }
        Some(_) => {
            let pattern = [0, 1].map(|r| [0, 1].map(|c| color(r, c)));
            rcd::demosaic(&data, width, height, pattern)
        }
    };
    drop(data);
    Ok((rgba(&rgb, width, crop, &m), size))
}

/// The camera's crop of `raw` within its `active` area.
fn crop(raw: &RawImage, active: Rect) -> Rect {
    match raw.crop_area {
        Some(crop) if raw.active_area.is_some() => crop.adapt(&active),
        Some(crop) => crop,
        None => Rect::new(Point::zero(), active.d),
    }
}

/// The photosites of `raw` in `area`, `raw.cpp` to a pixel, on a scale from its black at 0 to its
/// white at 1, taken off their `curves`, each multiplied by the gain in `wb` of its colour, which
/// `color` tells by row and column in `area`.
fn balanced(
    raw: &RawImage,
    curves: Option<&Curves>,
    area: Rect,
    wb: [f32; 3],
    color: impl Fn(usize, usize) -> usize + Sync,
) -> Vec<f32> {
    // rawler's own scaling leaves out the last row of an odd height, and a linear RAW whose black
    // levels are more than its white ones.
    let (black, white) = (&raw.blacklevel, &raw.whitelevel.0);
    let levels: Vec<(f32, f32)> = (black.levels.iter().enumerate())
        .map(|(i, level)| {
            let (black, white) = (level.as_f32(), white[i % white.len()] as f32);
            (black, white - black)
        })
        .collect();
    let across = black.width * black.cpp;
    let [width, left, stride] = [area.d.w, area.p.x, raw.width].map(|w| w * raw.cpp);
    let mut out = vec![0.0; width * area.d.h];
    out.par_chunks_mut(width).enumerate().for_each(|(y, line)| {
        let row = area.p.y + y;
        let levels = &levels[row % black.height * across..][..across];
        for (x, out) in line.iter_mut().enumerate() {
            let at = row * stride + left + x;
            let v = match &raw.data {
                RawImageData::Integer(data) => f32::from(data[at]),
                RawImageData::Float(data) => data[at],
            };
            let (black, range) = levels[(left + x) % across];
            let (v, c) = ((v - black).max(0.0) / range, color(y, x));
            let light = curves.map_or(v, |curves| {
                curves[c].iter().rfold(0.0, |sum, k| sum * v + k)
            });
            *out = light * wb[c];
        }
    });
    out
}

/// Whether the raw picture of the DNG `file`, which `ifd` describes, is a lossless JPEG that
/// restarts along the way, as Samsung's phones write one, which rawler decodes into noise.
fn restarts(file: &RawSource, ifd: &IFD) -> bool {
    let first = |tag: TiffCommonTag| ifd.get_entry(tag).map(|entry| entry.force_usize(0));
    let at = first(TiffCommonTag::TileOffsets).or(first(TiffCommonTag::StripOffsets));
    let jpeg = (at.filter(|_| first(TiffCommonTag::Compression) == Some(7)))
        .and_then(|at| file.buf().get(at..));
    // Its restart interval, before the scan starts.
    (jpeg.unwrap_or_default().windows(2))
        .take_while(|marker| marker != b"\xff\xda")
        .any(|marker| marker == b"\xff\xdd")
}

/// The curves a lossy DNG keeps its 8 bits on, which rawler leaves to its caller, from the
/// `MapPolynomial` opcodes of the second list in `ifd`, as dcraw reads them.
fn curves(ifd: &IFD) -> Option<Curves> {
    const MAP_POLYNOMIAL: usize = 8;
    let list = ifd.get_entry(DngTag::OpcodeList2)?.get_data();
    let long = |at: usize| Some(u32::from_be_bytes(*list.get(at..)?.first_chunk()?) as usize);
    let (mut curves, mut at) = (None, 4);
    for _ in 0..long(0)? {
        if long(at)? == MAP_POLYNOMIAL {
            let (plane, planes, degree) = (long(at + 32)?, long(at + 36)?, long(at + 48)?);
            let curve = (list.get(at + 52..)?.as_chunks().0.iter())
                .take(degree + 1)
                .map(|&k| f64::from_be_bytes(k) as f32);
            let curve: Vec<f32> = curve.collect();
            (curves.get_or_insert_with(|| [0; 3].map(|_| vec![0.0, 1.0])))
                .iter_mut()
                .skip(plane)
                .take(planes)
                .for_each(|of| of.clone_from(&curve));
        }
        at += 16 + long(at + 12)?;
    }
    curves
}

/// The photosites `cfa`, `width` a row, shrunk over `crop`, which counts blocks of `down` ×
/// `across` of them, each block one pixel of the mean of each colour in it, which `color` tells by
/// row and column.
fn superpixel(
    cfa: &[f32],
    width: usize,
    (down, across): (usize, usize),
    crop: Rect,
    color: impl Fn(usize, usize) -> usize + Sync,
) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0; 3]; crop.d.w * crop.d.h];
    out.par_chunks_mut(crop.d.w)
        .enumerate()
        .for_each(|(y, line)| {
            let row = down * (crop.p.y + y);
            for (x, px) in line.iter_mut().enumerate() {
                let col = across * (crop.p.x + x);
                let (mut sum, mut count) = ([0.0f32; 3], [0u8; 3]);
                for (dy, dx) in (0..down).flat_map(|dy| (0..across).map(move |dx| (dy, dx))) {
                    let c = color(row + dy, col + dx);
                    sum[c] += cfa[(row + dy) * width + col + dx];
                    count[c] += 1;
                }
                *px = [0, 1, 2].map(|c| sum[c] / f32::from(count[c].max(1)));
            }
        });
    out
}

/// The `crop` of `rgb`, `stride` pixels a row, through the matrix `m` as RGBA, opaque.
fn rgba(rgb: &[[f32; 3]], stride: usize, crop: Rect, m: &[[f32; 3]; 3]) -> Rgba32F {
    let (width, height) = (crop.d.w, crop.d.h);
    let mut data = vec![0.0; width * height * 4];
    data.par_chunks_mut(width * 4)
        .enumerate()
        .for_each(|(y, line)| {
            let from = &rgb[(crop.p.y + y) * stride + crop.p.x..][..width];
            for (out, &px) in line.as_chunks_mut::<4>().0.iter_mut().zip(from) {
                let [r, g, b] = develop::times(m, px);
                *out = [r, g, b, 1.0];
            }
        });
    Rgba32F {
        width: width as u32,
        height: height as u32,
        data,
    }
}

/// The camera's white balance as shot from rawler's `coeffs`, red, green, blue and a fourth
/// colour, as a gain each of red, green and blue, the least of them 1 so the sensor's white stays
/// at 1. A file that names none, as a CHDK dump of a PowerShot's sensor, takes the gains of
/// `daylight`, as in dcraw.
fn white_balance(coeffs: [f32; 4], daylight: [f32; 3]) -> [f32; 3] {
    let [r, g, b, _] = coeffs;
    let gains = match [r, g, b].iter().all(|v| v.is_finite() && *v > 0.0) {
        true => [r, g, b],
        false => daylight,
    };
    let least = gains[0].min(gains[1]).min(gains[2]);
    gains.map(|v| v / least)
}

/// The white balance of the Kodak DCR or KDC in `file`, which rawler reads of a DCR only where
/// Kodak's software wrote one, so four of five samples come without, and of a KDC from a place that
/// not every camera keeps it in. The camera notes the preset it was set to and a level each of red,
/// green and blue for every preset, as dcraw reads them.
fn kodak_balance(file: &RawSource) -> Option<[f32; 4]> {
    let tiff = GenericTiffReader::new_with_buffer(file.buf(), 0, 0, None).ok()?;
    let notes = |tag: TiffCommonTag| {
        let at = tiff.root_ifd().get_entry(tag)?.force_u32(0);
        IFD::new(&mut file.reader(), at, 0, 0, tiff.get_endian(), &[]).ok()
    };
    let gains = if let Some(notes) = notes(TiffCommonTag::KodakIFD) {
        const PRESET: u16 = 1020;
        const LEVELS: u16 = 2120;
        let preset = notes.get_entry(PRESET)?.force_u16(0);
        let levels = notes.get_entry(LEVELS.checked_add(preset)?)?;
        [0, 1, 2].map(|c| 2048.0 / levels.force_f32(c))
    } else {
        const PRESET: u16 = 64013;
        const GAINS: [u16; 7] = [64037, 64040, 64039, 64041, 0, 0, 64042];
        let notes = notes(TiffCommonTag::KdcIFD)?;
        let preset = notes.get_entry(PRESET)?.force_usize(0);
        let gains = notes.get_entry(*GAINS.get(preset)?)?;
        [0, 1, 2].map(|c| gains.force_f32(c))
    };
    let [r, g, b] = gains;
    Some([r, g, b, f32::NAN])
}

/// The mosaic the ORF or KDC in `file` says its sensor has, in the EXIF's `CFAPattern` or in
/// Kodak's own. rawler goes by a table of cameras, which is wrong for an E-10 and a Z981 and for
/// the high-resolution shots of an E-M5 II and a PEN-F.
fn mosaic(file: &RawSource) -> Option<CFA> {
    const KODAKS: u16 = 64777;
    let tiff = GenericTiffReader::new_with_buffer(file.buf(), 0, 0, None).ok()?;
    let colors = match tiff.find_first_ifd_with_tag(ExifTag::CFAPattern) {
        // After how many colours it repeats across and down.
        Some(exif) => exif.get_entry(ExifTag::CFAPattern)?.get_data().get(4..)?,
        None => (tiff.find_first_ifd_with_tag(KODAKS)?.get_entry(KODAKS)?).get_data(),
    };
    let bayer = colors.len() == 4 && colors.iter().all(|&color| color < 3);
    bayer.then(|| CFA::new_from_tag(&Value::Byte(colors.to_vec())))
}

/// The black level the ORF in `file` notes, counted in the 12 bits rawler reads it in, for a sensor
/// of fewer, `None` for any other, which keeps rawler's. An E-10 and an E-20 note 32 of 10 bits,
/// so 128, where rawler's table says 64 and 0, which left an E-10's hazy.
fn olympus_black(file: &RawSource) -> Option<BlackLevel> {
    const LEVELS: u16 = 0x1012;
    const VALID_BITS: u16 = 0x102C;
    let notes = notes(file)?;
    let bits = notes.get_entry(VALID_BITS)?.force_u32(0);
    let short = 12u32.checked_sub(bits).filter(|&short| short > 0)?;
    let levels = notes.get_entry(LEVELS)?;
    let levels = [0, 1, 2, 3].map(|i| levels.force_u32(i) << short);
    Some(BlackLevel::new(&levels, 2, 2, 1))
}

/// The matrix from the camera's white-balanced colours to linear Rec.2020, from its D65 colour
/// matrix, or another illuminant's adapted to D65 by Bradford, as rawler and dcraw build it: XYZ
/// to camera times Rec.2020 to XYZ, each row scaled to sum to one so white stays white, inverted.
/// Beside it the gains that balance the camera for daylight, one over what each row summed to.
fn camera_to_rec2020(raw: &RawImage) -> std::result::Result<(develop::Mat, [f32; 3]), String> {
    use rawler::imgop::xyz::Illuminant;
    let (illuminant, matrix) = (raw.color_matrix_find_first([
        Illuminant::D65,
        Illuminant::A,
        Illuminant::B,
        Illuminant::C,
        Illuminant::D50,
        Illuminant::D55,
        Illuminant::D75,
        Illuminant::Daylight,
        Illuminant::Flash,
    ]))
    .ok_or("its camera's colours are not known")?;
    let mut xyz_to_cam =
        rawler::imgop::matrix::transform_1d::<3, 3>(&matrix[..9.min(matrix.len())])
            .ok_or("its colour matrix is not 3 × 3")?;
    if illuminant != Illuminant::D65 {
        xyz_to_cam = rawler::imgop::chromatic_adaption::adapt_bradford(
            &illuminant,
            &Illuminant::D65,
            &xyz_to_cam,
        );
    }
    let xyz_to_cam = xyz_to_cam.map(|row| row.map(f64::from));
    let rgb_to_cam = develop::mul(&xyz_to_cam, &develop::REC2020_TO_XYZ);
    let white = rgb_to_cam.map(|row| row.iter().sum::<f64>());
    let scaled = [0, 1, 2].map(|r| rgb_to_cam[r].map(|v| v / white[r]));
    Ok((develop::inverse(&scaled), white.map(|v| 1.0 / v as f32)))
}

/// The EXIF of the RAW `meta` describes, as a TIFF structure a save carries along, upright as the
/// developed pixels are, with the camera's make and model as its file names them.
fn exif_of(meta: &RawMetadata, raw: &RawImage) -> Option<Vec<u8>> {
    use rawler::formats::tiff::{DirectoryWriter, TiffWriter};
    let mut meta = meta.clone();
    meta.exif.orientation = Some(1);
    let mut out = Cursor::new(Vec::new());
    let mut tiff = TiffWriter::new(&mut out).ok()?;
    let (mut root, mut exif) = (DirectoryWriter::new(), DirectoryWriter::new());
    meta.write_exif_tags(&mut tiff, &mut root, &mut exif).ok()?;
    root.add_tag(TiffCommonTag::Make, raw.make.as_str());
    root.add_tag(TiffCommonTag::Model, raw.model.as_str());
    let at = exif.build(&mut tiff).ok()?;
    root.add_tag(TiffCommonTag::ExifIFDPointer, at);
    tiff.build(root).ok()?;
    Some(out.into_inner())
}

/// The photosites the RAW at `path` holds, across and down, read without its pixels.
pub(crate) fn size(path: &Path) -> Result<(u32, u32)> {
    let params = RawDecodeParams::default();
    read(path, |file, decoder, _| {
        // Of a DNG alone, which rawler would decode whole for its size.
        if let Some(ifd) = decoder.ifd(WellKnownIFD::Raw)? {
            let side = |tag: TiffCommonTag| ifd.get_entry(tag).map_or(0, |side| side.force_u32(0));
            let (width, height) = (TiffCommonTag::ImageWidth, TiffCommonTag::ImageLength);
            return Ok((side(width), side(height)));
        }
        let raw = decoder.raw_image(file, &params, true)?;
        Ok((raw.width as u32, raw.height as u32))
    })
}

/// The size the RAW at `path` develops into as it lies on the sensor, read without its photosites
/// from its first and its last half megabyte, or its first [`HEAD`] bytes and its last megabyte,
/// with zeros for what lies between.
///
/// 43 of 49 samples (raw.pixls.us) gave the size their whole files give from the first two, and
/// five RAFs and a PEF from the others. A DNG's header says it, as rawler decodes one all the same.
pub(crate) fn developed_size(path: &Path) -> Option<(u32, u32)> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok().filter(|m| m.len() > 0)?.len() as usize;
    let parts = [(512 << 10, 512 << 10), (HEAD as usize, 1 << 20)];
    parts.into_iter().find_map(|(head, tail)| {
        let mut bytes = vec![0; len];
        for part in [0..head.min(len), len.saturating_sub(tail)..len] {
            file.seek(SeekFrom::Start(part.start as u64)).ok()?;
            file.read_exact(&mut bytes[part]).ok()?;
        }
        sized(&held(bytes).with_path(path))
    })
}

/// The size `file` develops into, `None` where rawler does not know it or its bytes do not say.
fn sized(file: &RawSource) -> Option<(u32, u32)> {
    let params = RawDecodeParams::default();
    let raw = attempt(file, |file, decoder| decoder.raw_image(file, &params, true));
    raw.ok().map(|raw| size_of(&raw))
}

/// The size `raw` develops into, its [`crop`]'s. Where the crop lies in the active area is not
/// asked, since rawler gives a compressed RAF read without its photosites the area of an
/// uncompressed one, which the crop may reach past, and panics on such a pair.
fn size_of(raw: &RawImage) -> (u32, u32) {
    let size = (raw.crop_area.or(raw.active_area)).map_or(raw.dim(), |area| area.d);
    squared((size.w as u32, size.h as u32), raw.camera.default_scale.0)
}

/// The size in pixels, which are square, of a picture of `size` photosites, which are not on a
/// Nikon D1X, twice as tall as wide, and on a Kodak DC120, half again as wide as tall. rawler has
/// the `scale` that gives each the size of its camera's own JPEGs.
fn squared((width, height): (u32, u32), [across, down]: [[u32; 2]; 2]) -> (u32, u32) {
    (width * across[0] / across[1], height * down[0] / down[1])
}

/// What the RAW at `path` says of itself as rawler reads it, a CR3 from its first 64 KiB where
/// those settle its lens.
///
/// rawler tells lenses that share a number apart by the focal length and the aperture that a
/// record at the file's end repeats, so the head's answer holds where it named one lens and the
/// EXIF's focal length and aperture are that lens's.
// ponytail: another lens has a walk read the CR3 whole, and a RAF, ORF or RW2 is read for 8 MiB,
// each once a file. rawler reading a CR3's metadata without its CTMD is the upgrade. The first
// 64 KiB did for the other three on 68 samples, but a field of an ORF past them would read as
// missing.
pub(crate) fn exif(path: &Path) -> Result<Exif> {
    let mut start = Vec::new();
    File::open(path)
        .and_then(|file| file.take(64 << 10).read_to_end(&mut start))
        .map_err(|e| Error::io(path.display(), e))?;
    let settled = |meta: &RawMetadata| {
        let within = |lens: &LensDescription| {
            let focal = meta.exif.focal_length?;
            let [from, to] = lens.focal_range;
            Some(focal >= from && focal <= to && meta.exif.fnumber? >= lens.aperture_range[0])
        };
        meta.lens.as_ref().and_then(within) == Some(true)
    };
    if start.get(4..12) == Some(CR3)
        && let Some(meta) = cr3_head(&start)
            .and_then(|file| said(&held(file)))
            .filter(settled)
    {
        return Ok(named(fill(&meta), &start));
    }
    let params = RawDecodeParams::default();
    let (meta, raw) = read(path, |file, decoder, _| {
        let meta = metadata(file, decoder)?;
        Ok((meta, decoder.raw_image(file, &params, true).ok()))
    })?;
    let mut exif = fill(&meta);
    if let Some(raw) = raw {
        (exif.width, exif.height) = size_of(&raw);
        (exif.make, exif.model) = (raw.make, raw.model);
    } else if let Some(size) = developed_size(path) {
        (exif.width, exif.height) = size;
    }
    Ok(named(exif, &start))
}

/// `exif` with the camera under the name `head`, the RAW's first bytes, has for it, as the JPEG
/// of the same shot says it, where rawler cleans it, as `EOS R6` for `Canon EOS R6`. A CR3 names
/// it in a TIFF in a box, beside the size it develops into, a RAF in the EXIF of the JPEG it holds
/// and an ORF or an RW2 in its own first directory.
fn named(exif: Exif, head: &[u8]) -> Exif {
    let cr3 = head.get(4..12) == Some(CR3);
    let own = || {
        let mut tiff = if cr3 {
            let at = head.windows(4).position(|name| name == b"CMT1")? + 4;
            head[at..].to_vec()
        } else if head.starts_with(RAF) {
            let jpeg = u32::from_be_bytes(*head.get(84..)?.first_chunk()?) as usize;
            // After the JPEG's mark, its first segment's and that one's length and name.
            head.get(jpeg.checked_add(12)?..)?.to_vec()
        } else {
            head.to_vec()
        };
        if MARKED.iter().any(|mark| tiff.starts_with(mark)) {
            let mark = if tiff[0] == b'M' { b"\0*" } else { b"*\0" };
            tiff[2..4].copy_from_slice(mark);
        }
        crate::exif::read_tiff(&mut Cursor::new(tiff)).filter(|own| !own.model.is_empty())
    };
    match own() {
        Some(own) => Exif {
            make: own.make,
            model: own.model,
            width: if cr3 { own.width } else { exif.width },
            height: if cr3 { own.height } else { exif.height },
            ..exif
        },
        None => exif,
    }
}

/// An ISO box of `kind` around `body`, as a CR3 is made of.
pub(crate) fn boxed(kind: &[u8; 4], body: &[&[u8]]) -> Vec<u8> {
    let body = body.concat();
    let size = (body.len() as u32 + 8).to_be_bytes();
    [&size[..], kind, &body].concat()
}

/// What `head`, the first bytes of a RAW, say of it as [`exif`] reads it from the whole file, and
/// whether they end before what says it. `None` for a file that is no CR3, RAF, ORF or RW2, whose
/// EXIF `kamadak-exif` reads or nothing does.
///
/// A CR3 said it within the first 41 KB in 45 samples of 26 cameras, and the other three within
/// 32 KiB in 67 samples (raw.pixls.us). An ORF's maker note also holds a preview that runs up to
/// 2 MiB in, which rawler takes in with the rest, so zeros stand for what follows the head, as
/// many as the photosites of an ORF and an RW2 may take, whose size is then known too.
pub(crate) fn head(head: &[u8]) -> Option<(Exif, bool)> {
    const PADDED: usize = 64 << 20;
    if head.get(4..12) == Some(CR3) {
        let Some(file) = cr3_head(head) else {
            return Some((Exif::default(), true));
        };
        let exif = said(&held(file)).map(|meta| named(fill(&meta), head));
        return Some((exif.unwrap_or_default(), false));
    }
    if !head.starts_with(RAF) && !MARKED.iter().any(|mark| head.starts_with(mark)) {
        return None;
    }
    let mut padded = vec![0; PADDED.max(head.len())];
    padded[..head.len()].copy_from_slice(head);
    let file = held(padded);
    let mut exif = said(&file).map_or_else(Exif::default, |meta| named(fill(&meta), head));
    (exif.width, exif.height) = sized(&file).unwrap_or_default();
    Some((exif, false))
}

/// `bytes` as rawler reads a file.
fn held(bytes: Vec<u8>) -> RawSource {
    RawSource::new_from_shared_vec(Arc::new(bytes))
}

/// What rawler reads of `file`, a RAW's first bytes made whole.
fn said(file: &RawSource) -> Option<RawMetadata> {
    attempt(file, metadata)
        .inspect_err(|e| tracing::debug!("no EXIF read from a RAW's head: {e}"))
        .ok()
}

/// What rawler reads of `file`, and of a CRW, whose EXIF it leaves empty, what its records say.
fn metadata(file: &RawSource, decoder: &dyn Decoder) -> rawler::Result<RawMetadata> {
    let mut meta = decoder.raw_metadata(file, &RawDecodeParams::default())?;
    if decoder.format_hint() == FormatHint::CRW {
        meta.exif = ciff::exif(file.buf());
    }
    Ok(meta)
}

/// A CR3 of what the first bytes of one say of it alone, `None` where they end before Canon's box
/// in its movie box has said it.
///
/// rawler also asks for the thumbnail and the tracks that follow there, up to 90 KB in, and for a
/// record at the file's end, which the EXIF does not need.
fn cr3_head(head: &[u8]) -> Option<Vec<u8>> {
    let size = |at: usize| Some(u32::from_be_bytes(*head.get(at..)?.first_chunk()?) as usize);
    // Past the head of the movie box, and past that of Canon's box, the first in it, with its uuid.
    let start = size(0)? + 8;
    let mut end = start + 24;
    while head.get(end + 4..)?.first_chunk()? != b"CMT4" {
        end += size(end)?.max(8);
    }
    end += size(end)?;
    let canon = boxed(b"uuid", &[head.get(start + 8..end)?, &boxed(b"THMB", &[])]);
    let movie = boxed(b"moov", &[&canon, &boxed(b"mvhd", &[&[0; 20]])]);
    Some([&head[..start - 8], &movie, &boxed(b"mdat", &[])].concat())
}

/// What `f` reads of `file` through rawler. A panic, as rawler has on paths a cut or damaged file
/// leads to, fails as an error does.
fn attempt<T>(
    file: &RawSource,
    f: impl Fn(&RawSource, &dyn Decoder) -> rawler::Result<T>,
) -> std::result::Result<T, String> {
    let read = catch_unwind(AssertUnwindSafe(|| {
        let decoder = rawler::get_decoder(file)?;
        f(file, decoder.as_ref())
    }));
    match read {
        Ok(read) => read.map_err(|e| e.to_string()),
        Err(_) => Err("its decoder panicked".to_string()),
    }
}

/// What `f` reads of `path` through rawler, told whether it has the whole file, from the file's
/// head and, where that fails in a file longer than it, from the whole file, as a CRW is at once,
/// whose directory lies at its end.
fn read<T>(
    path: &Path,
    f: impl Fn(&RawSource, &dyn Decoder, bool) -> rawler::Result<T>,
) -> Result<T> {
    let io = |e| Error::io(path.display(), e);
    let file = File::open(path).map_err(io)?;
    let len = file.metadata().map_err(io)?.len();
    let failed = |why: String| Error::Decode(format!("{}: {why}", path.display()));
    // A placeholder, which rawler would log an error for at each of its decoders.
    if len == 0 {
        return Err(failed("it is empty".to_string()));
    }
    let mut head = Vec::new();
    file.take(HEAD).read_to_end(&mut head).map_err(io)?;
    let cut = len > HEAD;
    let from_head = match cut && head.get(6..14) == Some(b"HEAPCCDR") {
        true => Err("a CRW's directory is cut off".to_string()),
        false => attempt(&held(head).with_path(path), |file, decoder| {
            f(file, decoder, !cut)
        }),
    };
    match from_head {
        Err(_) if cut => attempt(&RawSource::new(path).map_err(io)?, |file, decoder| {
            f(file, decoder, true)
        })
        .map_err(failed),
        read => read.map_err(failed),
    }
}

/// violetear's fields of rawler's `meta`, where the camera comes under the name rawler cleans it
/// to, which [`named`] sets right, and the size is left to the file's header.
fn fill(meta: &RawMetadata) -> Exif {
    let exif = &meta.exif;
    let real = |r: Option<Rational>| r.filter(|r| r.d != 0).map(|r| r.n as f32 / r.d as f32);
    let taken = |t: &Option<String>| {
        NaiveDateTime::parse_from_str(t.as_deref()?.trim(), "%Y:%m:%d %H:%M:%S").ok()
    };
    let zone = |z: &Option<String>| z.as_deref()?.trim().parse::<FixedOffset>().ok();
    // Degrees, minutes and seconds, the sign in the reference letter.
    let degrees = |dms: Option<[Rational; 3]>, reference: &Option<String>, negative: &str| {
        let sum: f64 = (dms?.iter())
            .zip([1.0, 60.0, 3600.0])
            .map(|(r, per)| (r.d != 0).then(|| f64::from(r.n) / f64::from(r.d) / per))
            .sum::<Option<f64>>()?;
        Some(match reference.as_deref().map(str::trim) {
            Some(r) if r == negative => -sum,
            _ => sum,
        })
    };
    let (taken, zone) = match taken(&exif.date_time_original) {
        Some(t) => (Some(t), zone(&exif.offset_time_original)),
        None => (taken(&exif.modify_date), zone(&exif.offset_time)),
    };
    let gps = exif.gps.as_ref().and_then(|gps| {
        let lat = degrees(gps.gps_latitude, &gps.gps_latitude_ref, "S")?;
        Some((
            lat,
            degrees(gps.gps_longitude, &gps.gps_longitude_ref, "W")?,
        ))
    });
    let lens = (exif.lens_model.clone())
        .or_else(|| meta.lens.as_ref().map(|l| l.lens_model.clone()))
        .unwrap_or_default();
    Exif {
        taken,
        fraction: (exif.sub_sec_time_original.as_deref()).and_then(crate::exif::fraction),
        zone,
        make: meta.make.trim().to_string(),
        model: meta.model.trim().to_string(),
        lens: lens.trim().to_string(),
        copyright: exif.copyright.clone().unwrap_or_default(),
        focal_mm: real(exif.focal_length),
        aperture: real(exif.fnumber),
        exposure_s: real(exif.exposure_time),
        iso: (exif.iso_speed_ratings.map(u32::from))
            .or(exif.recommended_exposure_index)
            .or(exif.iso_speed),
        gps,
        orientation: (exif.orientation)
            .and_then(|o| u8::try_from(o).ok())
            .filter(|o| (1..=8).contains(o))
            .unwrap_or(1),
        width: 0,
        height: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Sensor;
    use rawler::exif::ExifGPS;

    #[test]
    fn rawlers_fields_map_onto_violetears() {
        let r = |n, d| Rational { n, d };
        let meta = RawMetadata {
            exif: rawler::exif::Exif {
                modify_date: Some("2025:08:03 06:43:56".into()),
                offset_time: Some("+02:00".into()),
                copyright: Some("Jane Doe".into()),
                fnumber: Some(r(28, 10)),
                exposure_time: Some(r(1, 0)),
                recommended_exposure_index: Some(800),
                orientation: Some(6),
                gps: Some(ExifGPS {
                    gps_latitude_ref: Some("S".into()),
                    gps_latitude: Some([r(33, 1), r(51, 1), r(36, 1)]),
                    gps_longitude: Some([r(151, 1), r(12, 1), r(0, 1)]),
                    ..ExifGPS::default()
                }),
                ..Default::default()
            },
            make: "Sony".into(),
            model: "ILCE-7CM2".into(),
            lens: None,
            unique_image_id: None,
            rating: None,
        };
        let exif = fill(&meta);
        assert_eq!(exif.taken.unwrap().to_string(), "2025-08-03 06:43:56");
        assert_eq!(exif.zone.unwrap().local_minus_utc(), 7200);
        assert_eq!((exif.aperture, exif.exposure_s), (Some(2.8), None));
        assert_eq!((exif.iso, exif.orientation), (Some(800), 6));
        assert_eq!(exif.camera(), "Sony ILCE-7CM2");
        assert_eq!(exif.copyright, "Jane Doe");
        let (lat, lon) = exif.gps.unwrap();
        assert!((lat + 33.86).abs() < 1e-9 && (lon - 151.2).abs() < 1e-9);
        // A CR3 without a fix still hands out a GPS directory, which is no place.
        let mut empty = meta;
        empty.exif.gps = Some(ExifGPS::default());
        assert_eq!(fill(&empty).gps, None);
    }

    /// A JPEG of four flat quadrants, `w` × `h`, at quality 100.
    fn quadrants(w: u32, h: u32) -> Vec<u8> {
        let colours = [[200, 60, 30], [40, 160, 90], [70, 90, 220], [128, 128, 128]];
        let image = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb(colours[usize::from(x >= w / 2) + 2 * usize::from(y >= h / 2)])
        });
        let mut out = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 100);
        image.write_with_encoder(encoder).unwrap();
        out
    }

    /// The generator's DNG holds its preview's colours as a sensor records them, so the
    /// development, whole and at half size, gives each quadrant's middle the colour the JPEG
    /// decodes to one EV up, its white balance, black and white levels and colour matrix undone,
    /// turned upright by its orientation. A monochrome sensor's comes out grey.
    #[test]
    fn a_dng_develops_into_the_colours_it_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let (jpeg, dng) = (dir.path().join("q.jpg"), dir.path().join("q.dng"));
        let bytes = quadrants(64, 48);
        std::fs::write(&jpeg, &bytes).unwrap();
        let want = crate::decode::decode(&jpeg).unwrap().pixels;
        let raws = [Sensor::Rggb, Sensor::Linear, Sensor::Mono];
        for (sensor, (half, scale)) in
            (raws.iter()).flat_map(|&sensor| [(false, 1), (true, 2)].map(|size| (sensor, size)))
        {
            let raw = crate::testing::dng_of(sensor, &bytes, 1, "2025:08:03 06:43:56");
            std::fs::write(&dng, raw).unwrap();
            let got = develop(&dng, half).unwrap();
            assert_eq!(got.size, (64, 48));
            assert_eq!(size(&dng).unwrap(), (64, 48));
            let (w, h) = (got.pixels.width, got.pixels.height);
            assert_eq!((w * scale, h * scale), (64, 48));
            for (x, y) in [(16, 12), (48, 12), (16, 36), (48, 36)] {
                let at = |p: &Rgba32F, x: u32, y: u32| {
                    let i = 4 * (y * p.width + x) as usize;
                    p.data[i..i + 4].to_vec()
                };
                let (got, mut want) = (at(&got.pixels, x / scale, y / scale), at(&want, x, y));
                if sensor == Sensor::Mono {
                    let [r, g, b] = [want[0], want[1], want[2]];
                    want = vec![0.2627 * r + 0.678 * g + 0.0593 * b; 3];
                }
                for c in 0..3 {
                    let want = want[c] * LIFT as f32;
                    assert!(
                        (got[c] - want).abs() < 4e-3,
                        "{sensor:?} {half} {x},{y}: {got:?} for {want}"
                    );
                }
                assert_eq!(got[3], 1.0);
            }
        }
        std::fs::write(&dng, crate::testing::dng(&bytes, 6, "2025:08:03 06:43:56")).unwrap();
        let turned = develop(&dng, false).unwrap();
        assert_eq!(
            (turned.pixels.width, turned.pixels.height, turned.size),
            (48, 64, (48, 64))
        );
        let exif = turned.exif.expect("the RAW's EXIF");
        let read = ::exif::Reader::new().read_raw(exif).unwrap();
        let model = read
            .get_field(::exif::Tag::Model, ::exif::In::PRIMARY)
            .unwrap();
        assert_eq!(model.display_value().to_string(), "\"Canon EOS R6\"");
        let upright = read
            .get_field(::exif::Tag::Orientation, ::exif::In::PRIMARY)
            .unwrap();
        assert_eq!(upright.value.get_uint(0), Some(1));
    }

    /// The least gain is 1, so no colour's white lies below the sensor's.
    #[test]
    fn a_white_balance_only_ever_raises() {
        let wb = white_balance([1.6, 2.0, 2.4, f32::NAN], [1.0; 3]);
        assert_eq!(wb, [1.0, 1.25, 1.5]);
        let unnamed = white_balance([f32::NAN; 4], [3.0, 1.5, 2.25]);
        assert_eq!(unnamed, [2.0, 1.0, 1.5], "daylight's");
    }

    /// A big-endian TIFF of `entries`, a tag, its type, count and value or where that lies, with a
    /// second directory of `notes` at byte 256 and `data` at 512.
    fn tiff(entries: &[[u32; 4]], notes: &[[u32; 4]], data: &[u8]) -> Vec<u8> {
        let mut out = b"MM\0*\0\0\0\x08".to_vec();
        for (at, directory) in [(8, entries), (256, notes)] {
            out.resize(at, 0);
            out.extend((directory.len() as u16).to_be_bytes());
            for &[tag, ty, count, value] in directory {
                out.extend([tag as u16, ty as u16].iter().flat_map(|v| v.to_be_bytes()));
                out.extend([count, value].iter().flat_map(|v| v.to_be_bytes()));
            }
        }
        out.resize(512, 0);
        [&out, data].concat()
    }

    /// A Kodak's directory of notes as its DCRs hold it and as its KDCs do, set to the second and
    /// to the last preset, whose tags do not follow the presets' order.
    #[test]
    fn a_kodaks_white_balance_is_its_presets() {
        let [short, long, rational] = [3, 4, 5];
        let levels = [1024, 1, 2048, 1, 1365, 1].map(u32::to_be_bytes).concat();
        let dcr = tiff(
            &[[0x8290, long, 1, 256]],
            &[
                [1020, short, 1, 1 << 16],
                [2120, rational, 3, 0],
                [2121, rational, 3, 512],
            ],
            &levels,
        );
        let gains = [0x2_0000, 0x1_0000, 0x1_8000]
            .map(u32::to_be_bytes)
            .concat();
        let kdc = tiff(
            &[[0xFE00, long, 1, 256]],
            &[
                [64013, 1, 1, 6 << 24],
                [64041, long, 3, 0],
                [64042, long, 3, 512],
            ],
            &gains,
        );
        for file in [dcr, kdc] {
            let wb = kodak_balance(&RawSource::new_from_slice(&file)).unwrap();
            let [r, g, b] = white_balance(wb, [1.0; 3]);
            assert_eq!((r, g), (2.0, 1.0));
            assert!((b - 1.5).abs() < 1e-2, "{b}");
        }
    }

    /// The EXIF's pattern says how often it repeats before its colours, and Kodak's says them alone.
    #[test]
    fn a_mosaic_is_the_one_its_file_names() {
        let named = |entry, data: &[u8]| {
            let file = tiff(&[entry], &[], data);
            mosaic(&RawSource::new_from_slice(&file)).map(|cfa| cfa.name)
        };
        let exif = [0xA302, 7, 8, 512];
        let grbg = Some("GRBG".to_string());
        assert_eq!(named(exif, &[0, 2, 0, 2, 1, 0, 2, 1]), grbg);
        assert_eq!(named(exif, &[0, 2, 0, 2, 9, 0, 2, 1]), None);
        assert_eq!(named([64777, 1, 4, 0x0100_0201], &[]), grbg);
    }

    /// rawler reads of the generator's DNG what kamadak-exif does, its camera under the name the
    /// file has for it.
    #[test]
    fn a_dngs_exif_reads_through_rawler() {
        let dir = tempfile::tempdir().unwrap();
        let jpeg = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let raw = dir.path().join("IMG_0104.DNG");
        let dng = crate::testing::dng(&std::fs::read(jpeg).unwrap(), 6, "2025:08:03 06:43:56");
        std::fs::write(&raw, dng).unwrap();
        let exif = super::exif(&raw).unwrap();
        assert_eq!(
            (exif.camera(), exif.lens.as_str(), exif.orientation),
            ("Canon EOS R6".to_string(), "RF24-105mm F4 L IS USM", 6)
        );
        assert_eq!(exif.taken.unwrap().to_string(), "2025-08-03 06:43:56");
        let exposure = (exif.focal_mm, exif.aperture, exif.exposure_s, exif.iso);
        assert_eq!(exposure, (Some(105.0), Some(4.0), Some(0.004), Some(400)));
        assert_eq!(crate::exif::read(&raw).unwrap().camera(), exif.camera());
    }

    /// A RAF names its camera as the JPEG it holds does, wherever that starts, and one without a
    /// JPEG keeps the name it came under.
    /// rawler reads a compressed RAF of an X-T2 so where it is not asked for the photosites, its
    /// crop wider than the active area.
    #[test]
    fn a_crop_past_the_active_area_still_says_the_size() {
        let jpeg = quadrants(64, 48);
        let file = held(crate::testing::dng_of(Sensor::Rggb, &jpeg, 1, ""));
        let mut raw = (rawler::get_decoder(&file).unwrap())
            .raw_image(&file, &RawDecodeParams::default(), true)
            .unwrap();
        raw.active_area = Some(Rect::new(Point::zero(), Dim2::new(50, 48)));
        raw.crop_area = Some(Rect::new(Point::new(2, 2), Dim2::new(60, 40)));
        assert_eq!(size_of(&raw), (60, 40));
        // A Nikon D1X's, whose photosites are twice as tall as wide.
        raw.crop_area = Some(Rect::new(Point::zero(), Dim2::new(4012, 1308)));
        raw.camera.default_scale.0 = [[3, 4], [3, 2]];
        assert_eq!(size_of(&raw), (3009, 1962));
    }

    #[test]
    fn a_raf_names_its_camera_as_its_jpeg_does() {
        let jpeg = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let mut raf = [&b"FUJIFILMCCD-RAW "[..], &[0; 132]].concat();
        raf[84..88].copy_from_slice(&148u32.to_be_bytes());
        let cleaned = || Exif {
            model: "EOS R6".into(),
            ..Exif::default()
        };
        assert_eq!(named(cleaned(), &raf), cleaned());
        raf.extend(std::fs::read(jpeg).unwrap());
        assert_eq!(named(cleaned(), &raf).model, "Canon EOS R6");
    }

    /// A CR3 cut short at its end reads from its head, which shows that no more of it is read,
    /// while one whose lens rawler does not settle from there asks for the whole file.
    #[test]
    fn a_cr3s_exif_reads_from_its_head_where_that_settles_the_lens() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG_1.CR3");
        let whole = crate::testing::cr3("2025:08:03 06:43:56");
        let cut = &whole[..64 << 10];
        std::fs::write(&raw, cut).unwrap();
        assert_eq!(super::exif(&raw).unwrap(), head(&whole).unwrap().0);
        // An unknown lens, and one zoomed past its range as by an extender.
        for (known, other) in [
            (&b"RF24-105"[..], &b"RF24-10?"[..]),
            (b"\x69\0\0\0\x01", b"\xd2\0\0\0\x01"),
        ] {
            let at = whole.windows(known.len()).position(|w| w == known).unwrap();
            let mut unsettled = cut.to_vec();
            unsettled[at..at + other.len()].copy_from_slice(other);
            std::fs::write(&raw, unsettled).unwrap();
            assert!(super::exif(&raw).is_err());
        }
    }
}

//! Saving an edit, the photo decoded whole, rendered, resized, watermarked, encoded and written
//! beside its sidecar.
//!
//! The output is in the original's colour space, tagged with its profile, where that is one made to
//! see photos in, and else in sRGB, as an export preset's always is, converted exactly from linear
//! Rec.2020 through moxcms. It carries the original's EXIF along, its Orientation upright as the
//! pixels already are, its size and colour space theirs and its thumbnail left out, and its own XMP
//! and IPTC where the format has a place for them. JPEGs are written by
//! jpeg-encoder, which is based in part on the work of the Independent JPEG Group. A watermark is
//! set in DejaVu Sans Bold, whose licence lies beside it in `fonts/`.

use std::collections::HashMap;
use std::io::{Cursor, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tiff::encoder::colortype::{ColorType, RGB16, RGBA16};
use tiff::encoder::{DirectoryEncoder, TiffKind};
use tiff::tags::{ExtraSamples, Tag, Type};

use crate::color::{self, Space};
use crate::decode::{self, Rgba32F};
use crate::develop::{self, Params};
use crate::fs::Etag;
use crate::rename::{self, Template};
use crate::{Error, Kind, Photo, Result, sidecar};

/// The watermark's typeface, DejaVu Sans Bold 2.37, under the Bitstream Vera licence.
const FONT: &[u8] = include_bytes!("../fonts/DejaVuSans-Bold.ttf");

/// An export preset's format is its `format` key, a JPEG's quality beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "lowercase")]
pub enum Format {
    /// 8-bit and 4:2:0, at a `quality` from 1 to 100.
    Jpeg {
        #[serde(default = "jpeg_quality")]
        quality: u8,
    },
    /// 16-bit.
    Png,
    /// 16-bit, compressed without loss.
    Tiff,
}

impl Format {
    /// The extensions a file of this format may have, the first the one a batch names it with.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Format::Jpeg { .. } => &["jpg", "jpeg"],
            Format::Png => &["png"],
            Format::Tiff => &["tif", "tiff"],
        }
    }

    /// The format a file named `path` is saved in, a JPEG at `quality`, `None` for one violetear
    /// cannot encode.
    pub fn of(path: &Path, quality: u8) -> Option<Format> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        [Format::Jpeg { quality }, Format::Png, Format::Tiff]
            .into_iter()
            .find(|f| f.extensions().contains(&ext.as_str()))
    }

    /// The format a save writes over the file at `path` in, `None` for one violetear cannot encode.
    pub fn over(path: &Path) -> Option<Format> {
        // A JPEG written over keeps as much as it can, since each save loses a little.
        Format::of(path, 95)
    }
}

/// How large a save is, never larger than what its crop leaves. An export preset's size is its
/// `size` key, its pixels beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "size", rename_all = "snake_case")]
pub enum Size {
    /// The long edge this many pixels.
    LongEdge { pixels: u32 },
    /// The short edge this many pixels.
    ShortEdge { pixels: u32 },
    /// Inside `width` × `height`.
    Fit { width: u32, height: u32 },
}

impl Size {
    /// The size a `width` × `height` photo is saved at.
    pub fn of(self, width: u32, height: u32) -> (u32, u32) {
        let (w, h) = (f64::from(width), f64::from(height));
        let scale = match self {
            Size::LongEdge { pixels } => f64::from(pixels) / w.max(h),
            Size::ShortEdge { pixels } => f64::from(pixels) / w.min(h),
            Size::Fit { width, height } => (f64::from(width) / w).min(f64::from(height) / h),
        };
        if scale >= 1.0 {
            return (width, height);
        }
        let side = |v: f64| (v * scale).round().max(1.0) as u32;
        (side(w), side(h))
    }
}

/// Text set in a colour in a corner of a save, over a soft shadow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watermark {
    pub text: String,
    /// The text's height, from its font's ascent to its descent, as a share of the photo's short
    /// edge.
    pub size: f32,
    /// From 0, unseen, to 1, opaque.
    pub opacity: f32,
    pub corner: Corner,
    /// The gap between the text and the photo's edges, as a share of its short edge.
    pub margin: f32,
    /// The text's colour, sRGB red, green and blue, white unless a preset names one.
    pub color: [u8; 3],
}

impl Default for Watermark {
    fn default() -> Watermark {
        Watermark {
            text: String::new(),
            size: 0.04,
            opacity: 0.6,
            corner: Corner::BottomRight,
            margin: 0.02,
            color: [255; 3],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// What a save carries of the original's EXIF and sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Metadata {
    #[default]
    All,
    /// All but the place, the EXIF's GPS directory and maker note and the sidecar's `exif:GPS…`
    /// properties and names of the place (`sidecar::without_gps`).
    NoGps,
    /// The copyright notice alone, the EXIF's `Copyright` and the sidecar's `dc:rights`.
    CopyrightOnly,
}

/// A saved way to export, an `[[export_preset]]` table in `config.toml`.
///
/// ```toml
/// [[export_preset]]
/// name = "Web"
/// format = "jpeg"
/// quality = 85
/// size = "long_edge"
/// pixels = 2048
/// template = "{year}/{name}-web"
/// metadata = "no_gps"
///
/// [export_preset.watermark]
/// text = "© Jane Doe"
/// size = 0.04
/// opacity = 0.6
/// corner = "bottom_right"
/// margin = 0.02
/// color = [255, 255, 255]
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportPreset {
    pub name: String,
    #[serde(flatten)]
    pub format: Format,
    /// `None`, no `size` key, for the size the crop leaves.
    #[serde(flatten, deserialize_with = "size_key")]
    pub size: Option<Size>,
    /// What [`export_batch`] names each file by, as [`ExportOptions::template`].
    #[serde(default = "name_template")]
    pub template: String,
    #[serde(default)]
    pub metadata: Metadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark: Option<Watermark>,
}

impl ExportPreset {
    /// The options this preset saves with, in sRGB and writing over nothing.
    pub fn options(&self) -> ExportOptions {
        ExportOptions {
            format: self.format,
            size: self.size,
            template: self.template.clone(),
            watermark: self.watermark.clone(),
            metadata: self.metadata,
            srgb: true,
            ..ExportOptions::default()
        }
    }
}

/// A preset's size from its flat keys, `None` where it names none of them. A flattened `Option`
/// would read a misspelt one as none at all, so a size that does not read is refused instead, as a
/// misspelt format is.
fn size_key<'de, D: serde::Deserializer<'de>>(keys: D) -> Result<Option<Size>, D::Error> {
    let keys = toml::Table::deserialize(keys)?;
    if !["size", "pixels", "width", "height"]
        .iter()
        .any(|key| keys.contains_key(*key))
    {
        return Ok(None);
    }
    Size::deserialize(toml::Value::Table(keys))
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// A JPEG's quality where none is named.
fn jpeg_quality() -> u8 {
    90
}

/// A batch's files named as their sources are.
fn name_template() -> String {
    "{name}".to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportOptions {
    pub format: Format,
    /// Whether an existing file may be written over, the source among them.
    pub overwrite: bool,
    /// `None` for the size the crop leaves.
    pub size: Option<Size>,
    /// The name template [`export_batch`] names each file by, relative to its folder, with
    /// import's tokens and `{seq}` counting the batch in capture order (`rename::Template`).
    pub template: String,
    pub watermark: Option<Watermark>,
    pub metadata: Metadata,
    /// Whether the save is in sRGB whatever the original is in, as an export preset's is, made to
    /// be handed on, and not in the original's own space.
    pub srgb: bool,
}

impl Default for ExportOptions {
    fn default() -> ExportOptions {
        ExportOptions {
            format: Format::Jpeg {
                quality: jpeg_quality(),
            },
            overwrite: false,
            size: None,
            template: name_template(),
            watermark: None,
            metadata: Metadata::All,
            srgb: false,
        }
    }
}

/// Render `source` with `params` and save it as `dest`, at `opts.size` with `opts.watermark`,
/// with what `opts.metadata` keeps of the source's EXIF and sidecar beside it.
///
/// A `dest` that exists, or whose sidecar does, is refused as [`Error::Exists`] unless
/// `opts.overwrite` allows it, and so is one made there during the render where none was before.
/// The copy of the sidecar leaves darktable's history and Camera Raw's settings behind, and an
/// overwrite carrying none takes away the sidecar there, which described the file replaced.
/// Writing over the source leaves its sidecar where it is, without its `tiff:Orientation`,
/// darktable's history and Camera Raw's settings, and without the place unless [`Metadata::All`]
/// keeps it. A file written over is refused as
/// [`Error::ChangedOnDisk`] if it changed after the check, and a new photo whose sidecar cannot
/// follow is taken away again.
pub fn export(source: &Path, params: &Params, dest: &Path, opts: &ExportOptions) -> Result<()> {
    let ext = dest.extension().and_then(|e| e.to_str()).unwrap_or("");
    let exts = opts.format.extensions();
    // A WebP or GIF source has no encoder here, so it is never written over in another format.
    if !exts.contains(&ext.to_ascii_lowercase().as_str()) {
        return Err(Error::Encode(format!(
            "{}: this format is named .{}",
            dest.display(),
            exts.join(" or .")
        )));
    }
    let dest_sidecar = sidecar::path_for(dest);
    // Taken before the source is read, so that any change to either from here on fails its write.
    let expected = etag(dest)?;
    let sidecar_expected = etag(&dest_sidecar)?;
    if !opts.overwrite && (expected.is_some() || sidecar_expected.is_some()) {
        return Err(Error::Exists(dest.display().to_string()));
    }
    let canonical = |p: &Path| p.canonicalize().map_err(|e| Error::io(p.display(), e));
    let same = expected.is_some() && canonical(source)? == canonical(dest)?;
    // Made before the photo is, so a sidecar that cannot be stripped leaves nothing written.
    let beside = sidecar_beside(source, opts.metadata, same)?;

    let decoded = develop::render(source, params)?;
    let own = decoded.icc.filter(|_| !opts.srgb).and_then(Space::of);
    // EXIF names sRGB alone, and anything else as uncalibrated.
    let color_space = if own.is_some() { 0xFFFF } else { 1 };
    let mut pixels = decoded.pixels;
    if let Some(size) = opts.size {
        pixels = resized(pixels, size)?;
    }
    if let Some(mark) = &opts.watermark {
        watermark(&mut pixels, mark);
    }
    let exif = decoded.exif;
    let exif = match opts.metadata {
        Metadata::All => exif,
        Metadata::NoGps => exif
            .and_then(crate::exif::without_gps)
            .and_then(crate::exif::without_maker_note),
        Metadata::CopyrightOnly => exif.as_deref().and_then(crate::exif::copyright_only),
    };
    let exif =
        exif.and_then(|exif| crate::exif::fitted(exif, pixels.width, pixels.height, color_space));
    // A packet that cannot be stripped as `metadata` asks is left out whole.
    let xmp = (decoded.xmp).and_then(|xmp| carried_xmp(source, &xmp, opts.metadata).ok().flatten());
    let iptc = (decoded.iptc).and_then(|iim| carried_iptc(&iim, opts.metadata));
    let embedded = [exif.as_deref(), xmp.as_deref(), iptc.as_deref()];
    let space = own.unwrap_or_else(Space::srgb);
    let bytes = encode(pixels, &space, embedded, opts.format)
        .map_err(|e| Error::Encode(format!("{}: {e}", dest.display())))?;
    write_both(dest, &bytes, expected, beside, sidecar_expected, same)
}

/// Write the photo's `bytes` to `dest`, and `beside` as its sidecar, each over the file its etag
/// names, or where nothing was without one, and a file that was not there at the check never
/// lands on one made since. Both are written and synced, and the sidecar checked, before the
/// photo lands, so a sidecar that cannot be written, as one another tool changed during the render
/// or one a full disk refuses, stops the save with the photo and its sidecar as they were. A copy
/// carrying no sidecar takes away the one of the file it replaced, while writing over the source
/// (`same`) without one leaves its own.
fn write_both(
    dest: &Path,
    bytes: &[u8],
    expected: Option<Etag>,
    beside: Option<Vec<u8>>,
    sidecar_expected: Option<Etag>,
    same: bool,
) -> Result<()> {
    let stage = |path: &Path, bytes: &[u8], at: Option<Etag>| match at {
        Some(_) => crate::fs::stage(path, bytes, at),
        None => crate::fs::stage_new(path, bytes),
    };
    let dest_sidecar = sidecar::path_for(dest);
    let photo = stage(dest, bytes, expected)?;
    let staged = (beside.as_deref())
        .map(|xmp| stage(&dest_sidecar, xmp, sidecar_expected))
        .transpose()?;
    let removed = sidecar_expected.filter(|_| beside.is_none() && !same);
    match (&staged, removed) {
        (Some(staged), _) => staged.check()?,
        (None, Some(at)) => crate::fs::check(&dest_sidecar, at)?,
        (None, None) => {}
    }
    let written = photo.land()?;
    let landed = match (staged, removed) {
        (Some(staged), _) => staged.land().map(|_| ()),
        (None, Some(at)) => crate::fs::remove(&dest_sidecar, at),
        (None, None) => Ok(()),
    };
    // A sidecar changed between the photo's rename and its own still fails, and a new photo then
    // goes again, so it never stands without it.
    if landed.is_err() && expected.is_none() {
        let _ = crate::fs::remove(dest, written);
    }
    landed
}

/// What becomes of the sidecar beside the destination, `None` for none or, writing over the source
/// (`same`), for its own as it is. A copy gets what [`carried_xmp`] keeps of `source`'s sidecar,
/// Lightroom's for a RAW without one of its own, and the source keeps its own as
/// [`sidecar::for_overwrite`] leaves it, and without the place unless `metadata` keeps all.
fn sidecar_beside(source: &Path, metadata: Metadata, same: bool) -> Result<Option<Vec<u8>>> {
    let own = sidecar::path_for(source);
    let path = match own.exists() || same {
        true => own,
        false => sidecar::lightroom_for(source)?.unwrap_or(own),
    };
    let xmp = match crate::fs::read(&path) {
        Ok((xmp, _)) => xmp,
        Err(Error::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    match same {
        true => {
            let kept = match metadata {
                Metadata::All => sidecar::for_overwrite(&path, &xmp),
                _ => sidecar::for_overwrite(&path, &sidecar::without_gps(&path, &xmp)?),
            };
            Ok(Some(kept).filter(|s| *s != xmp))
        }
        false => carried_xmp(&path, &xmp, metadata),
    }
}

/// What `metadata` keeps of the XMP `xmp` at `path`, a sidecar or the source's own packet, for a
/// copy of the photo rendered, as [`sidecar::for_copy`] carries it.
fn carried_xmp(path: &Path, xmp: &[u8], metadata: Metadata) -> Result<Option<Vec<u8>>> {
    Ok(match metadata {
        Metadata::All => Some(sidecar::for_copy(path, xmp)),
        Metadata::NoGps => Some(sidecar::for_copy(path, &sidecar::without_gps(path, xmp)?)),
        Metadata::CopyrightOnly => sidecar::rights_only(path, xmp)?.map(String::into_bytes),
    })
}

/// What `metadata` keeps of the IPTC-IIM datasets `iim`, each `0x1C`, its record, its number and
/// its length: all but the place's under [`Metadata::NoGps`], its content location, city,
/// sublocation, state and country, and the copyright notice alone under
/// [`Metadata::CopyrightOnly`], with the record version and the character set it is read in.
/// `None` where none of the application record's is left or they do not read, while the zeros a
/// TIFF pads them with to whole LONGs are left behind.
pub(crate) fn carried_iptc(mut iim: &[u8], metadata: Metadata) -> Option<Vec<u8>> {
    let keep = |set| match metadata {
        Metadata::All => true,
        Metadata::NoGps => !matches!(set, (2, 26 | 27 | 90 | 92 | 95 | 100 | 101)),
        Metadata::CopyrightOnly => matches!(set, (1, 90) | (2, 0 | 116)),
    };
    let (mut out, mut any) = (Vec::new(), false);
    while let [0x1C, record, number, a, b, ..] = *iim {
        let (mut head, mut len) = (5, usize::from(u16::from_be_bytes([a, b])));
        // An extended length, the low bits counting the bytes of the length after them.
        if len & 0x8000 != 0 {
            let bytes = iim.get(5..5 + (len & 0x7FFF)).filter(|b| b.len() <= 4)?;
            (head, len) = (
                5 + bytes.len(),
                (bytes.iter()).fold(0, |l, &b| l << 8 | usize::from(b)),
            );
        }
        let set = iim.get(..head + len)?;
        if keep((record, number)) {
            out.extend_from_slice(set);
            any |= record == 2 && number != 0;
        }
        iim = &iim[set.len()..];
    }
    (iim.iter().all(|&b| b == 0) && any).then_some(out)
}

/// A JPEG's Photoshop segment holding the IPTC-IIM datasets `iim` as its one resource.
pub(crate) fn photoshop(iim: &[u8]) -> Vec<u8> {
    let (len, pad) = ((iim.len() as u32).to_be_bytes(), &[0][..iim.len() % 2]);
    [&b"Photoshop 3.0\08BIM\x04\x04\0\0"[..], &len, iim, pad].concat()
}

/// `pixels` at the size `size` gives them, in linear light by [`decode::resized`].
fn resized(pixels: Rgba32F, size: Size) -> Result<Rgba32F> {
    let (width, height) = size.of(pixels.width, pixels.height);
    if (width, height) == (pixels.width, pixels.height) {
        return Ok(pixels);
    }
    let alpha = pixels.data.as_chunks::<4>().0.iter().any(|p| p[3] < 1.0);
    decode::resized(pixels, width, height, alpha)
}

/// Set `mark`'s text into `pixels` in its colour at its opacity over a soft shadow, black under a
/// light colour and white under a dark one, so it reads on light and dark photos alike, all
/// blended in linear light.
fn watermark(pixels: &mut Rgba32F, mark: &Watermark) {
    use ab_glyph::{Font, FontRef, OutlinedGlyph, PxScale, ScaleFont, point};
    use image::{ImageBuffer, Luma};
    let font = FontRef::try_from_slice(FONT).expect("the bundled font reads");
    let short = pixels.width.min(pixels.height) as f32;
    let scaled = font.as_scaled(PxScale::from(mark.size * short));
    // One line along a baseline at 0, each glyph after the last one's advance and kerning.
    let (mut x, mut last) = (0.0, None);
    let glyphs: Vec<OutlinedGlyph> = (mark.text.chars())
        .map(|c| scaled.glyph_id(c))
        // ponytail: a character DejaVu Sans has no glyph for, as a CJK one or an emoji, is left
        // out where it would show as a box, until a fallback font comes from the system's fonts.
        .filter(|id| id.0 != 0)
        .filter_map(|id| {
            x += last.map_or(0.0, |last| scaled.kern(last, id));
            let glyph = id.with_scale_and_position(scaled.scale(), point(x, 0.0));
            (x, last) = (x + scaled.h_advance(id), Some(id));
            font.outline_glyph(glyph)
        })
        .collect();
    let Some((min, max)) = (glyphs.iter())
        .map(|g| (g.px_bounds().min, g.px_bounds().max))
        .reduce(|(lo, hi), (min, max)| {
            let lo = point(lo.x.min(min.x), lo.y.min(min.y));
            (lo, point(hi.x.max(max.x), hi.y.max(max.y)))
        })
    else {
        return;
    };
    let margin = mark.margin * short;
    let (width, height) = (pixels.width as f32, pixels.height as f32);
    let left = match mark.corner {
        Corner::TopLeft | Corner::BottomLeft => margin,
        Corner::TopRight | Corner::BottomRight => width - margin - (max.x - min.x),
    };
    let top = match mark.corner {
        Corner::TopLeft | Corner::TopRight => margin,
        Corner::BottomLeft | Corner::BottomRight => height - margin - (max.y - min.y),
    };
    // The text's coverage on a canvas around it, with room on each side for the shadow, which is
    // that coverage blurred and moved down and right by its blur's sigma.
    let sigma = (SHADOW_SIGMA * mark.size * short).max(1.0);
    let room = (3.0 * sigma).ceil() as i64;
    let origin = (
        (left - min.x).round() as i64 + min.x as i64 - room,
        (top - min.y).round() as i64 + min.y as i64 - room,
    );
    let size = |lo: f32, hi: f32| (hi - lo) as u32 + 2 * room as u32;
    let mut coverage =
        ImageBuffer::<Luma<f32>, Vec<f32>>::new(size(min.x, max.x), size(min.y, max.y));
    for glyph in &glyphs {
        let at = glyph.px_bounds().min;
        glyph.draw(|gx, gy, c| {
            let x = (at.x - min.x) as u32 + gx + room as u32;
            let y = (at.y - min.y) as u32 + gy + room as u32;
            if let Some(p) = coverage.get_pixel_mut_checked(x, y) {
                p[0] = (p[0] + c).min(1.0);
            }
        });
    }
    let shadow = image::imageops::fast_blur(&coverage, sigma);
    let color = color::srgb8_to_linear(mark.color);
    // BT.2020's luminance against middle grey.
    let light = 0.2627 * color[0] + 0.678 * color[1] + 0.0593 * color[2] > 0.18;
    let under = [if light { 0.0 } else { 1.0 }; 3];
    let opacity = mark.opacity.clamp(0.0, 1.0);
    let step = sigma.round() as u32;
    for (cx, cy, c) in coverage.enumerate_pixels() {
        let (x, y) = (origin.0 + i64::from(cx), origin.1 + i64::from(cy));
        let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
            continue;
        };
        if x >= pixels.width || y >= pixels.height {
            continue;
        }
        let s = (cx.checked_sub(step).zip(cy.checked_sub(step)))
            .map_or(0.0, |(sx, sy)| shadow.get_pixel(sx, sy)[0]);
        let i = (y as usize * pixels.width as usize + x as usize) * 4;
        let px = &mut pixels.data[i..i + 4];
        over(px, under, s * opacity);
        over(px, color, c[0] * opacity);
    }
}

/// The sigma of a watermark's shadow's blur, as a share of the text's height.
const SHADOW_SIGMA: f32 = 0.06;

/// `color` at `alpha` over the straight RGBA pixel `px`, whose alpha stays straight.
fn over(px: &mut [f32], color: [f32; 3], alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let under = px[3] * (1.0 - alpha);
    let total = alpha + under;
    for (c, v) in px[..3].iter_mut().zip(color) {
        *c = (v * alpha + *c * under) / total;
    }
    px[3] = total;
}

/// [`export`] for each of `sources` into `dest_dir` with the adjustments `params` gives it, as
/// many at once as the memory holds ([`Turns`]), each named by `opts.template` with the
/// format's extension, `{name}` by default, in the folders the template's `/` makes.
///
/// The results come in the order of `sources`, and a name two sources share goes to the first of
/// them, the others refused as [`Error::Exists`]. `progress` hears how many are done after each.
/// Once `cancel` is set the batch starts no further file, and those it never started are refused
/// as [`Error::Cancelled`].
pub fn export_batch(
    sources: &[PathBuf],
    params: impl Fn(&Path) -> Params + Sync,
    dest_dir: &Path,
    opts: &ExportOptions,
    cancel: &AtomicBool,
    progress: impl Fn(usize) + Sync,
) -> Vec<Result<PathBuf>> {
    let dests = destinations(sources, &NameFields::default(), dest_dir, opts);
    let save = |_, source: &Path, dest: &Path| export(source, &params(source), dest, opts);
    export_each(&dests, |i| Ok(sources[i].clone()), save, cancel, progress)
}

/// [`export_batch`] into `dests`, as [`destinations`] names them, of photos that take a step to
/// get, as one of a library elsewhere does. `fetch` answers the file of the photo at a place in
/// `dests`, and `save` saves that file as its destination.
///
/// A photo is fetched as its turn comes, one at a time, so no more of them are here than are being
/// saved and the next. One that cannot be fetched fails alone.
pub fn export_each(
    dests: &[Result<PathBuf>],
    fetch: impl Fn(usize) -> Result<PathBuf> + Sync,
    save: impl Fn(usize, &Path, &Path) -> Result<()> + Sync,
    cancel: &AtomicBool,
    progress: impl Fn(usize) + Sync,
) -> Vec<Result<PathBuf>> {
    // What each photo saves from and as, told as its turn comes.
    let ready: Vec<OnceLock<Result<(PathBuf, &Path)>>> = vec![OnceLock::new(); dests.len()];
    let peak = |i: usize| {
        let taken = |dest| dests[..i].iter().any(|d| d.as_ref().ok() == Some(dest));
        let ready = ready[i].get_or_init(|| match &dests[i] {
            Err(e) => Err(e.clone()),
            Ok(dest) if taken(dest) => Err(Error::Exists(dest.display().to_string())),
            Ok(dest) => fetch(i).map(|source| (source, dest.as_path())),
        });
        // A photo that saves nothing takes nothing.
        ready.as_ref().map_or(0, |(source, _)| {
            pixels(source).unwrap_or(24_000_000) * PEAK_PER_PIXEL
        })
    };
    let save = |i: usize| {
        let (source, dest) = match ready[i].get() {
            Some(ready) => ready.clone()?,
            None => return Err(Error::Cancelled),
        };
        let dir = dest.parent().unwrap_or(dest);
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), e))?;
        save(i, &source, dest)?;
        Ok(dest.to_path_buf())
    };
    let turns = Turns::new(available_memory().unwrap_or(u64::MAX));
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    // Threads of their own, each taking the next file, so the stages inside each file keep the
    // whole of rayon's pool.
    let done = AtomicUsize::new(0);
    let mut results = vec![Err(Error::Cancelled); dests.len()];
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..cores.min(dests.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut saved = Vec::new();
                    while let Some(turn) = turns.next(dests.len(), cancel, peak) {
                        saved.push((turn.file, save(turn.file)));
                        // Told first, since giving the turn back waits for a photo being fetched.
                        progress(done.fetch_add(1, Ordering::Relaxed) + 1);
                        drop(turn);
                    }
                    saved
                })
            })
            .collect();
        for worker in workers {
            let saved = worker
                .join()
                .unwrap_or_else(|e| std::panic::resume_unwind(e));
            for (i, result) in saved {
                results[i] = result;
            }
        }
    });
    results
}

/// The peak memory a batch's file takes for each of its pixels, the most measured being 838 MiB
/// for a 24 MP photo with transparency saved as a PNG with every detail stage and a straighten,
/// where the photo takes 16 bytes a pixel and the warp's output or noise reduction's planes as
/// much again.
const PEAK_PER_PIXEL: u64 = 37;

/// The pixels of `source`, from the EXIF or the file's header, as `image`'s reader would read a
/// whole JPEG for it, and a RAW's from its photosites, whose border its development holds too. A
/// RAW's save peaked at 32 bytes a pixel of them.
fn pixels(source: &Path) -> Option<u64> {
    let (width, height) = match Kind::of(source) {
        Some(Kind::Raw) => crate::raw::size(source).ok()?,
        _ => {
            let exif = crate::exif::read(source).ok()?;
            (exif.width, exif.height)
        }
    };
    Some(u64::from(width) * u64::from(height)).filter(|&pixels| pixels > 0)
}

/// Refuse to save `source` where the memory available does not hold the peak of it, since Android
/// ends an app that takes more than there is. What cannot be read refuses nothing.
pub fn fits_memory(source: &Path) -> Result<()> {
    match (available_memory(), pixels(source)) {
        (Some(available), Some(pixels)) => fits(available, pixels),
        _ => Ok(()),
    }
}

/// [`fits_memory`] of a photo of `pixels` in `available` bytes.
fn fits(available: u64, pixels: u64) -> Result<()> {
    let peak = pixels * PEAK_PER_PIXEL;
    if peak <= available {
        return Ok(());
    }
    let gb = |bytes: u64| bytes as f64 / 1e9;
    Err(Error::Encode(format!(
        "a photo of {:.0} megapixels takes {:.1} GB of memory to save, and {:.1} GB are free",
        pixels as f64 / 1e6,
        gb(peak),
        gb(available)
    )))
}

/// A batch's files in their order, each starting once the files being saved leave its peak free of
/// the `room` the batch has, or alone where it takes more than that.
struct Turns {
    /// ponytail: read once as the batch starts, so what another program takes meanwhile goes
    /// unseen. The memory free now cannot stand in for it, as a file just started has yet to take
    /// what it reserved.
    room: u64,
    line: Mutex<Line>,
    freed: Condvar,
}

/// The next file to start with its peak once that is read, and what the files being saved have
/// reserved.
#[derive(Default)]
struct Line {
    next: usize,
    peak: Option<u64>,
    reserved: u64,
}

/// A file's turn, which gives back the `peak` it reserved as it is dropped, on a panic too.
struct Turn<'a> {
    file: usize,
    peak: u64,
    turns: &'a Turns,
}

impl Turns {
    fn new(room: u64) -> Turns {
        Turns {
            room,
            line: Mutex::default(),
            freed: Condvar::new(),
        }
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait for the next of `files` to start, whose peak `peak` tells, `None` once none is left or
    /// `cancel` is set. A file that waits holds back the ones after it, so smaller ones never keep
    /// a large one waiting to the end.
    fn next(
        &self,
        files: usize,
        cancel: &AtomicBool,
        peak: impl Fn(usize) -> u64,
    ) -> Option<Turn<'_>> {
        let mut line = self.line();
        loop {
            let file = line.next;
            if file >= files || cancel.load(Ordering::Relaxed) {
                return None;
            }
            let peak = *line.peak.get_or_insert_with(|| peak(file));
            let reserved = line.reserved.saturating_add(peak);
            if line.reserved == 0 || reserved <= self.room {
                *line = Line {
                    next: file + 1,
                    peak: None,
                    reserved,
                };
                return Some(Turn {
                    file,
                    peak,
                    turns: self,
                });
            }
            line = (self.freed.wait(line)).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.turns.line().reserved -= self.peak;
        self.turns.freed.notify_all();
    }
}

/// The memory available for new work without swapping, the kernel's `MemAvailable` or what a
/// cgroup this process runs in, as a systemd scope or a sandbox makes one, leaves of its limit
/// where that is less.
pub(crate) fn available_memory() -> Option<u64> {
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let host = || {
        let info = read("/proc/meminfo")?;
        let kb = info.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
        let kb: u64 = kb.trim().strip_suffix("kB")?.trim().parse().ok()?;
        Some(kb * 1024)
    };
    // Version 2's one line, whose groups' limits all hold, a parent's too.
    let groups = Path::new("/sys/fs/cgroup");
    let own = read("/proc/self/cgroup").unwrap_or_default();
    let own = (own.lines().find_map(|l| l.strip_prefix("0::/"))).map(|own| groups.join(own));
    let limits = (own.iter())
        .flat_map(|own| own.ancestors().take_while(|dir| dir.starts_with(groups)))
        .filter_map(left_in_cgroup);
    host().into_iter().chain(limits).min()
}

/// What the cgroup at `dir` leaves of its `memory.max`, `None` without one. The file cache counts
/// as left, since the kernel drops it for new work, as `MemAvailable` counts it.
fn left_in_cgroup(dir: &Path) -> Option<u64> {
    let read = |name| std::fs::read_to_string(dir.join(name)).ok();
    let number = |name| read(name)?.trim().parse::<u64>().ok();
    let (max, current) = (number("memory.max")?, number("memory.current")?);
    let stat = read("memory.stat")?;
    let cache: u64 = (stat.lines().filter_map(|l| l.split_once(' ')))
        .filter(|(name, _)| ["inactive_file", "active_file"].contains(name))
        .filter_map(|(_, bytes)| bytes.parse::<u64>().ok())
        .sum();
    Some((max + cache).saturating_sub(current))
}

/// What a batch's names are made from, each photo's name, capture time and camera, which
/// [`destinations`] reads from the photos the first time and keeps, so planning a template as it is
/// typed reads each photo's EXIF once.
#[derive(Default)]
pub struct NameFields(Mutex<Option<Vec<rename::Group>>>);

impl NameFields {
    /// What an index says of `photos`, each at the path it is planned by, for ones of a library
    /// elsewhere, whose files are not read for their names.
    pub fn of(photos: &HashMap<PathBuf, Photo>) -> NameFields {
        let groups = rename::groups_by(
            photos.keys().cloned().collect(),
            |photo| {
                let exif = &photos[photo].exif;
                Some((exif.taken?, exif.model.clone()))
            },
            |photo| {
                let since = Duration::from_nanos(photos[photo].mtime_ns.max(0) as u64);
                Ok(SystemTime::UNIX_EPOCH + since)
            },
        );
        NameFields(Mutex::new(groups.ok()))
    }
}

/// Where each of `sources` goes in `dest_dir`, named as [`export_batch`] says. Partners, files of
/// one folder that share a stem, are named alike, as an import names them, and a source that is
/// gone fails alone, as its export would, as does one the name would save over itself, which a
/// batch never does. A dialog shows what its template makes of a photo by it, and keeps `read`.
pub fn destinations(
    sources: &[PathBuf],
    read: &NameFields,
    dest_dir: &Path,
    opts: &ExportOptions,
) -> Vec<Result<PathBuf>> {
    // Held while they are read, so a plan asked for meanwhile waits for them.
    let mut read = read.0.lock().unwrap_or_else(PoisonError::into_inner);
    let planned = Template::parse(&opts.template).and_then(|template| {
        if read.is_none() {
            let there = sources.iter().filter(|s| s.exists()).cloned().collect();
            *read = Some(rename::groups(there)?);
        }
        Ok((template, read.as_deref().unwrap_or_default()))
    });
    let (template, groups) = match planned {
        Ok(planned) => planned,
        Err(e) => return vec![Err(e); sources.len()],
    };
    let mut named = HashMap::new();
    for group in groups {
        let rel = template.render(&group.fields, opts.format.extensions()[0], 0);
        named.extend(group.files.iter().map(|file| (file, rel.clone())));
    }
    (sources.iter())
        .map(|s| match named.get(s) {
            Some(rel) => {
                rel.clone().map(|rel| dest_dir.join(rel)).and_then(|dest| {
                    match same_file(s, &dest) {
                        true => Err(Error::Itself(dest.display().to_string())),
                        false => Ok(dest),
                    }
                })
            }
            None => Err(Error::NotFound(s.display().to_string())),
        })
        .collect()
}

/// Whether a save to `dest` would write over a file, `dest` or its sidecar, which [`export`]
/// refuses unless `overwrite` allows it.
pub fn taken(dest: &Path) -> bool {
    [dest.to_path_buf(), sidecar::path_for(dest)]
        .iter()
        .any(|path| matches!(etag(path), Ok(Some(_))))
}

/// Whether the photo at `path` is in a colour space of its own, one other than sRGB, which a save
/// with no export preset keeps and one with a preset turns into sRGB, read as [`export`] reads it.
// ponytail: decodes the photo whole, shrunk only after, as a header's profile would differ from a
// save's for a PNG's cICP or gAMA, so read those apart if a large photo makes it late.
pub fn own_space(path: &Path) -> bool {
    let raw = Kind::of(path) == Some(Kind::Raw);
    !raw && decode::decode_scaled(path, 1).is_ok_and(|d| d.icc.and_then(Space::of).is_some())
}

/// The colour profile a photo embeds as it is stored, `None` for one with none or that does not
/// read, which a save of violetear's always tags with one.
pub(crate) fn profile(photo: &[u8]) -> Option<Vec<u8>> {
    let reader = image::ImageReader::new(Cursor::new(photo)).with_guessed_format();
    let mut decoder = reader.ok()?.into_decoder().ok()?;
    image::ImageDecoder::icc_profile(&mut decoder).ok()?
}

/// Whether `a` and `b` are one file, known by its device and inode, which a card's
/// case-insensitive volume gives `X.JPG` and `X.jpg` alike.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let id = |path: &Path| (path.metadata().ok()).map(|m| (m.dev(), m.ino()));
    id(a).is_some() && id(a) == id(b)
}

/// The etag of `path`, `None` where nothing is there.
fn etag(path: &Path) -> Result<Option<Etag>> {
    match Etag::of(path) {
        Ok(etag) => Ok(Some(etag)),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `pixels` in `space` as `format`, tagged with its profile and carrying the raw EXIF, the XMP and
/// the IPTC-IIM `embedded` holds, each where the format has a place for it. The linear pixels
/// are dropped once quantised, before the encoder's own buffers grow.
fn encode(
    pixels: Rgba32F,
    space: &Space,
    embedded: [Option<&[u8]>; 3],
    format: Format,
) -> Result<Vec<u8>, String> {
    let [exif, xmp, iptc] = embedded;
    let icc = &space.icc;
    let (width, height) = (pixels.width, pixels.height);
    let mut out = Vec::new();
    match format {
        Format::Jpeg { quality } => {
            let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
                return Err(format!(
                    "a JPEG holds 65,535 pixels a side, not {width}×{height}"
                ));
            };
            let failed = |e: jpeg_encoder::EncodingError| e.to_string();
            let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
            // jpeg-encoder's own default turns to 4:4:4 from quality 90.
            encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
            encoder.add_icc_profile(icc).map_err(failed)?;
            // Each is one segment of under 64 KiB, which a PNG's or TIFF's can outgrow, and the
            // photo is then saved without it.
            let segments = [
                (
                    "EXIF",
                    1,
                    exif.map(|exif| [&b"Exif\0\0"[..], exif].concat()),
                ),
                (
                    "XMP",
                    1,
                    xmp.map(|xmp| [&b"http://ns.adobe.com/xap/1.0/\0"[..], xmp].concat()),
                ),
                ("IPTC", 13, iptc.map(photoshop)),
            ];
            for (what, number, data) in segments {
                if let Some(Err(e)) = data.map(|data| encoder.add_app_segment(number, data)) {
                    tracing::warn!("leaving out {what} too large for a JPEG: {e}");
                }
            }
            // A JPEG holds no alpha, so what shows through lies over white, as on a page, blended
            // in linear light as the watermark is.
            let mut pixels = pixels;
            for p in pixels.data.as_chunks_mut::<4>().0 {
                let a = p[3].clamp(0.0, 1.0);
                for c in &mut p[..3] {
                    *c = *c * a + (1.0 - a);
                }
            }
            let rgba = space.rgba8(&pixels);
            drop(pixels);
            encoder
                .encode(&rgba, w, h, jpeg_encoder::ColorType::Rgba)
                .map_err(failed)?;
        }
        Format::Png | Format::Tiff => {
            let opaque = pixels.data.as_chunks::<4>().0.iter().all(|p| p[3] >= 1.0);
            let rgba = space.rgba16(&pixels);
            drop(pixels);
            let samples: Vec<u16> = match opaque {
                true => {
                    let rgb = (rgba.as_chunks::<4>().0.iter())
                        .flat_map(|p| [p[0], p[1], p[2]])
                        .collect();
                    drop(rgba);
                    rgb
                }
                false => rgba,
            };
            let size = (width, height);
            match (format, opaque) {
                (Format::Png, _) => encode_png(&mut out, size, &samples, opaque, icc, exif, xmp)
                    .map_err(|e| e.to_string()),
                (_, true) => encode_tiff::<RGB16>(&mut out, size, &samples, icc, embedded)
                    .map_err(|e| e.to_string()),
                (_, false) => encode_tiff::<RGBA16>(&mut out, size, &samples, icc, embedded)
                    .map_err(|e| e.to_string()),
            }?;
        }
    }
    Ok(out)
}

/// `samples`, 16 bits each and three a pixel where `opaque` or else four, as a PNG tagged with
/// `icc` and carrying `exif` and `xmp`, the latter uncompressed under XMP's own key as its
/// specification asks. A PNG has no standard place for IPTC-IIM.
fn encode_png(
    out: &mut Vec<u8>,
    (width, height): (u32, u32),
    samples: &[u16],
    opaque: bool,
    icc: &[u8],
    exif: Option<&[u8]>,
    xmp: Option<&[u8]>,
) -> Result<(), png::EncodingError> {
    let mut info = png::Info::with_size(width, height);
    info.icc_profile = Some(icc.into());
    info.exif_metadata = exif.map(Into::into);
    let mut encoder = png::Encoder::with_info(out, info)?;
    encoder.set_color(match opaque {
        true => png::ColorType::Rgb,
        false => png::ColorType::Rgba,
    });
    encoder.set_depth(png::BitDepth::Sixteen);
    // As `image` wrote it, a save of 24 MP taking about a second less than at the default.
    encoder.set_compression(png::Compression::Fast);
    if let Some(xmp) = xmp {
        let xmp = String::from_utf8_lossy(xmp).into_owned();
        encoder.add_itxt_chunk("XML:com.adobe.xmp".to_string(), xmp)?;
    }
    let mut writer = encoder.write_header()?;
    let big_endian: Vec<u8> = samples.iter().flat_map(|s| s.to_be_bytes()).collect();
    writer.write_image_data(&big_endian)?;
    writer.finish()
}

/// `samples`, 16 bits each, as a TIFF tagged with `icc` and carrying the fields of the raw EXIF
/// `embedded` holds, its XMP and its IPTC-IIM, any alpha unassociated as the engine keeps it. It
/// is compressed by Deflate after a horizontal predictor, Photoshop's ZIP with prediction, which
/// loses nothing, which every TIFF reader decodes and which turns a photo's smooth gradients into
/// small steps that pack well. On the timing test's synthetic 24 MP photo Deflate's fastest level
/// added about 0.2 s to a save for a tenth of the size, where its default added 1.7 s for another
/// fifth off.
fn encode_tiff<C: ColorType<Inner = u16>>(
    out: &mut Vec<u8>,
    (width, height): (u32, u32),
    samples: &[u16],
    icc: &[u8],
    [exif, xmp, iptc]: [Option<&[u8]>; 3],
) -> tiff::TiffResult<()> {
    use tiff::encoder::{Compression, DeflateLevel, Predictor, TiffEncoder};
    let mut fields = exif.map(crate::exif::tiff_fields).unwrap_or_default();
    // XMP is bytes in the image's own directory, and IPTC-IIM longs as Photoshop writes them.
    fields.extend(xmp.map(|xmp| (0, 700, 1, xmp.to_vec())));
    fields.extend(iptc.map(|iim| {
        let mut longs = iim.to_vec();
        longs.resize(iim.len().next_multiple_of(4), 0);
        (0, 33723, 4, longs)
    }));
    let mut tiff = TiffEncoder::new(Cursor::new(&mut *out))?
        .with_compression(Compression::Deflate(DeflateLevel::Fast))
        .with_predictor(Predictor::Horizontal);
    // The Exif and GPS directories come first, as the image's own then points at them.
    let mut pointers = Vec::new();
    for pointer in [0x8769, 0x8825] {
        if fields.iter().any(|f| f.0 == pointer) {
            let mut dir = tiff.extra_directory()?;
            put_fields(&mut dir, &fields, pointer)?;
            pointers.push((pointer, dir.finish_with_offsets()?.offset));
        }
    }
    let mut image = tiff.new_image::<C>(width, height)?;
    let dir = image.encoder();
    // Not `extra_samples`, after which the crate's predictor would step by three samples a pixel.
    if C::BITS_PER_SAMPLE.len() == 4 {
        dir.write_tag(Tag::ExtraSamples, ExtraSamples::UnassociatedAlpha.to_u16())?;
    }
    dir.write_tag(Tag::IccProfile, icc)?;
    put_fields(dir, &fields, 0)?;
    for (pointer, offset) in pointers {
        dir.write_tag(Tag::from_u16_exhaustive(pointer), offset)?;
    }
    image.write_data(samples)?;
    directory_first(out);
    Ok(())
}

/// `tiff` with the image's directory in front of the strips, where the `tiff` crate writes it after
/// them with the strips' offsets and counts, so that a reader of the file's head, as a library over
/// WebDAV reads its first 1 MiB, finds the directory and the EXIF it points at. Everything after
/// the strips moves in front of them, and the offsets into what moved are changed to match.
///
/// The crate writes in this machine's byte order, little-endian wherever violetear builds.
fn directory_first(tiff: &mut Vec<u8>) {
    let u16_at = |t: &[u8], at: usize| usize::from(u16::from_le_bytes([t[at], t[at + 1]]));
    let u32_at =
        |t: &[u8], at: usize| u32::from_le_bytes(t[at..at + 4].try_into().unwrap()) as usize;
    let set = |t: &mut [u8], at: usize, v: usize| {
        t[at..at + 4].copy_from_slice(&(v as u32).to_le_bytes())
    };
    let ifd = u32_at(tiff, 4);
    let entries: Vec<usize> = (0..u16_at(tiff, ifd)).map(|i| ifd + 2 + 12 * i).collect();
    let field = |tag| {
        *entries
            .iter()
            .find(|&&e| u16_at(tiff, e) == tag)
            .expect("strip fields")
    };
    let (offsets, counts) = (field(0x0111), field(0x0117));
    let n = u32_at(tiff, offsets + 4);
    // A LONG each, in the entry itself for one strip.
    let at = |t: &[u8], entry: usize, i: usize| match n {
        1 => entry + 8,
        _ => u32_at(t, entry + 8) + 4 * i,
    };
    let strip = |i| {
        (
            u32_at(tiff, at(tiff, offsets, i)),
            u32_at(tiff, at(tiff, counts, i)),
        )
    };
    let start = (0..n).map(|i| strip(i).0).min().expect("a strip");
    let tail = (0..n)
        .map(|i| strip(i).0 + strip(i).1)
        .max()
        .expect("a strip");
    // A directory begins on a word boundary.
    let pad = (start + ifd - tail) % 2;
    let moved = |old: usize| match old {
        _ if old < start => old,
        _ if old < tail => old + pad + tiff.len() - tail,
        _ => old - tail + start + pad,
    };
    let mut out = Vec::with_capacity(tiff.len() + pad);
    out.extend_from_slice(&tiff[..start]);
    out.resize(start + pad, 0);
    out.extend_from_slice(&tiff[tail..]);
    out.extend_from_slice(&tiff[start..tail]);
    set(&mut out, 4, moved(ifd));
    for entry in entries.iter().map(|&e| moved(e)) {
        let size = match u16_at(&out, entry + 2) {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            _ => 8,
        };
        if size * u32_at(&out, entry + 4) > 4 {
            let value = moved(u32_at(&out, entry + 8));
            set(&mut out, entry + 8, value);
        }
    }
    for i in 0..n {
        let at = at(&out, moved(offsets), i);
        let offset = moved(u32_at(&out, at));
        set(&mut out, at, offset);
    }
    *tiff = out;
}

/// Write the `fields` of the directory `pointer` names, as [`crate::exif::tiff_fields`] gives
/// them, into `dir`.
fn put_fields<W: Write + Seek, K: TiffKind>(
    dir: &mut DirectoryEncoder<W, K>,
    fields: &[(u16, u16, u16, Vec<u8>)],
    pointer: u16,
) -> tiff::TiffResult<()> {
    let mut entries = tiff::Directory::empty();
    for (_, tag, ty, bytes) in fields.iter().filter(|f| f.0 == pointer) {
        if let Some(ty) = Type::from_u16(*ty) {
            let entry = dir.write_entry_bytes(ty, bytes)?;
            entries.extend([(Tag::from_u16_exhaustive(*tag), entry)]);
        }
    }
    dir.extend_from(&entries);
    Ok(())
}

#[cfg(test)]
mod tests;

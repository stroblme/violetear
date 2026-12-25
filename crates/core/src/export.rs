//! Saving an edit, the photo decoded whole, rendered, resized, watermarked, encoded and written
//! beside its sidecar.
//!
//! The output is sRGB in this slice, converted exactly from linear Rec.2020 through moxcms and
//! tagged with moxcms's own sRGB profile. It carries the original's EXIF along, its Orientation
//! upright as the pixels already are, its size and colour space theirs and its thumbnail left out,
//! and its own XMP and IPTC where the format has a place for them. JPEGs are written by
//! jpeg-encoder, which is based in part on the work of the Independent JPEG Group. A watermark is
//! set in DejaVu Sans Bold, whose licence lies beside it in `fonts/`.

use std::collections::HashMap;
use std::io::{Cursor, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use tiff::encoder::colortype::{ColorType, RGB16, RGBA16};
use tiff::encoder::{DirectoryEncoder, TiffKind};
use tiff::tags::{ExtraSamples, Tag, Type};

use crate::decode::{self, Rgba32F};
use crate::develop::{self, Params};
use crate::fs::Etag;
use crate::rename::{self, Template};
use crate::{Error, Kind, Result, color, sidecar};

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

    /// The format a file named `path` is saved in, a JPEG at `quality`, `None` for one colibri
    /// cannot encode.
    pub fn of(path: &Path, quality: u8) -> Option<Format> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        [Format::Jpeg { quality }, Format::Png, Format::Tiff]
            .into_iter()
            .find(|f| f.extensions().contains(&ext.as_str()))
    }

    /// The format a save writes over the file at `path` in, `None` for one colibri cannot encode.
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
    /// The options this preset saves with, writing over nothing.
    pub fn options(&self) -> ExportOptions {
        ExportOptions {
            format: self.format,
            size: self.size,
            template: self.template.clone(),
            watermark: self.watermark.clone(),
            metadata: self.metadata,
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
    let exif = exif.and_then(|exif| crate::exif::fitted(exif, pixels.width, pixels.height));
    // A packet that cannot be stripped as `metadata` asks is left out whole.
    let xmp = (decoded.xmp).and_then(|xmp| carried_xmp(source, &xmp, opts.metadata).ok().flatten());
    let iptc = (decoded.iptc).and_then(|iim| carried_iptc(&iim, opts.metadata));
    let embedded = [exif.as_deref(), xmp.as_deref(), iptc.as_deref()];
    let bytes = encode(pixels, embedded, opts.format)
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
/// many at once as the memory holds ([`files_at_once`]), each named by `opts.template` with the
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
    let dests = destinations(sources, dest_dir, opts);
    let save = |i: usize| {
        let taken = |dest| dests[..i].iter().any(|d| d.as_ref().ok() == Some(dest));
        match &dests[i] {
            Err(e) => Err(e.clone()),
            Ok(dest) if taken(dest) => Err(Error::Exists(dest.display().to_string())),
            Ok(dest) => {
                let dir = dest.parent().unwrap_or(dest_dir);
                (std::fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), e)))
                    .and_then(|()| export(&sources[i], &params(&sources[i]), dest, opts))
                    .map(|()| dest.clone())
            }
        }
    };
    let pixels = sources.first().and_then(|source| pixels(source));
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = files_at_once(available_memory(), pixels, cores);
    // Threads of their own, each taking the next file, so the stages inside each file keep the
    // whole of rayon's pool.
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let mut results = vec![Err(Error::Cancelled); sources.len()];
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads.min(sources.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut saved = Vec::new();
                    while !cancel.load(Ordering::Relaxed) {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= sources.len() {
                            break;
                        }
                        saved.push((i, save(i)));
                        progress(done.fetch_add(1, Ordering::Relaxed) + 1);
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
/// whole JPEG for it, and a RAW's from its photosites, where its EXIF's is often its thumbnail's. A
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

/// How many files a batch saves at once: as many as `available` bytes hold at the peak a file of
/// `pixels` takes, a 24 MP one where its size is unknown, one at least and one per core at most.
///
/// ponytail: the first photo's size stands for the batch's, as one camera's photos share it, so
/// a batch of larger photos after a small one can peak above the memory; reserving each file's
/// peak as it starts would hold that.
fn files_at_once(available: Option<u64>, pixels: Option<u64>, cores: usize) -> usize {
    let peak = pixels.unwrap_or(24_000_000).max(1) * PEAK_PER_PIXEL;
    match available {
        Some(bytes) => usize::try_from(bytes / peak).map_or(cores, |n| n.clamp(1, cores)),
        None => cores,
    }
}

/// The memory the kernel holds available for new work without swapping, `MemAvailable`.
pub(crate) fn available_memory() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = info.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let kb: u64 = kb.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kb * 1024)
}

/// Where each of `sources` goes in `dest_dir`, named as [`export_batch`] says. Partners, files of
/// one folder that share a stem, are named alike, as an import names them, and a source that is
/// gone fails alone, as its export would, as does one the name would save over itself, which a
/// batch never does. A dialog shows what its template makes of a photo by it.
pub fn destinations(
    sources: &[PathBuf],
    dest_dir: &Path,
    opts: &ExportOptions,
) -> Vec<Result<PathBuf>> {
    let template = Template::parse(&opts.template);
    let there = sources.iter().filter(|s| s.exists()).cloned().collect();
    let (template, groups) = match template.and_then(|t| Ok((t, rename::groups(there)?))) {
        Ok(planned) => planned,
        Err(e) => return vec![Err(e); sources.len()],
    };
    let mut named = HashMap::new();
    for group in groups {
        let rel = template.render(&group.fields, opts.format.extensions()[0], 0);
        named.extend(group.files.into_iter().map(|file| (file, rel.clone())));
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

/// `pixels` in sRGB as `format`, tagged with the sRGB profile and carrying the raw EXIF, the XMP
/// and the IPTC-IIM `embedded` holds, each where the format has a place for it. The linear pixels
/// are dropped once quantised, before the encoder's own buffers grow.
fn encode(
    pixels: Rgba32F,
    embedded: [Option<&[u8]>; 3],
    format: Format,
) -> Result<Vec<u8>, String> {
    let [exif, xmp, iptc] = embedded;
    let icc = srgb_profile();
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
            encoder.add_icc_profile(&icc).map_err(failed)?;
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
            let rgba = color::to_srgb8_exact(&pixels);
            drop(pixels);
            encoder
                .encode(&rgba, w, h, jpeg_encoder::ColorType::Rgba)
                .map_err(failed)?;
        }
        Format::Png | Format::Tiff => {
            let opaque = pixels.data.as_chunks::<4>().0.iter().all(|p| p[3] >= 1.0);
            let rgba = color::to_srgb16(&pixels);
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
                (Format::Png, _) => encode_png(&mut out, size, &samples, opaque, &icc, exif, xmp)
                    .map_err(|e| e.to_string()),
                (_, true) => encode_tiff::<RGB16>(&mut out, size, &samples, &icc, embedded)
                    .map_err(|e| e.to_string()),
                (_, false) => encode_tiff::<RGBA16>(&mut out, size, &samples, &icc, embedded)
                    .map_err(|e| e.to_string()),
            }?;
        }
    }
    Ok(out)
}

/// moxcms's sRGB profile as libpng accepts it, its PCS illuminant exactly the D50 libpng compares
/// with and each tag starting on a multiple of four bytes, where moxcms writes its own D50 and
/// lets a tag follow a description of odd length.
///
/// Its creation date is the day colibri first wrote it, 2026-12-19, where moxcms stamps the time
/// of the save, which the profile never meant, so two saves of one edit compare equal byte for
/// byte.
fn srgb_profile() -> Vec<u8> {
    let icc = (moxcms::ColorProfile::new_srgb().encode()).expect("moxcms encodes its own sRGB");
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
    out
}

/// `samples`, sRGB in 16 bits and three a pixel where `opaque` or else four, as a PNG tagged with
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

/// `samples`, sRGB in 16 bits, as a TIFF tagged with `icc` and carrying the fields of the raw EXIF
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
/// The crate writes in this machine's byte order, little-endian wherever colibri builds.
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
mod tests {
    use super::*;
    use image::DynamicImage;

    /// The generated library's Alps photo, a Canon JPEG turned by Orientation 6, copied into
    /// `dir` with a sidecar beside it.
    fn photo(dir: &Path) -> PathBuf {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let path = dir.join("IMG_0104.JPG");
        std::fs::copy(fixture, &path).unwrap();
        std::fs::write(sidecar::path_for(&path), XMP).unwrap();
        path
    }

    const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4"/></rdf:RDF></x:xmpmeta>"#;

    fn icc_and_size(path: &Path) -> (Option<Vec<u8>>, (u32, u32)) {
        use image::ImageDecoder;
        let mut decoder = image::ImageReader::open(path)
            .unwrap()
            .with_guessed_format()
            .unwrap()
            .into_decoder()
            .unwrap();
        (decoder.icc_profile().unwrap(), decoder.dimensions())
    }

    #[test]
    fn a_jpeg_saves_with_the_srgb_profile_the_exif_and_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("out").join("IMG_0104.jpg");
        std::fs::create_dir(dest.parent().unwrap()).unwrap();
        let params = Params {
            exposure: 0.5,
            ..Params::default()
        };
        export(&source, &params, &dest, &ExportOptions::default()).unwrap();

        // Turned upright as decoding turned it, so the EXIF says upright too.
        let (icc, size) = icc_and_size(&dest);
        assert_eq!(size, (400, 600));
        assert_eq!(icc, Some(srgb_profile()));
        let exif = crate::exif::read(&dest).unwrap();
        assert_eq!(
            (exif.make.as_str(), exif.model.as_str()),
            ("Canon", "Canon EOS R6")
        );
        assert_eq!(exif.orientation, 1);
        assert_eq!(
            std::fs::read_to_string(sidecar::path_for(&dest)).unwrap(),
            XMP
        );
    }

    #[test]
    fn a_saves_srgb_profile_is_one_libpng_accepts() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("out.png");
        let opts = ExportOptions {
            format: Format::Png,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &opts).unwrap();

        let icc = icc_and_size(&dest).0.unwrap();
        let be = |at: usize| u32::from_be_bytes(icc[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!((be(0), icc.len() % 4), (icc.len(), 0));
        // The PCS illuminant libpng compares with, D50 in s15Fixed16.
        let d50 = [0, 0, 0xF6, 0xD6, 0, 1, 0, 0, 0, 0, 0xD3, 0x2D];
        assert_eq!(icc[68..80], d50);
        for entry in (132..).step_by(12).take(be(128)) {
            assert_eq!(be(entry + 4) % 4, 0, "tag {:?}", &icc[entry..entry + 4]);
        }
        // What moxcms's own encoding reads as, moved and not changed.
        let read = moxcms::ColorProfile::new_from_slice(&icc).unwrap();
        let own = moxcms::ColorProfile::new_srgb().encode().unwrap();
        let own = moxcms::ColorProfile::new_from_slice(&own).unwrap();
        assert_eq!(read.red_trc, own.red_trc);
        assert_eq!(read.green_colorant, own.green_colorant);
        assert_eq!(
            format!("{:?}", read.description),
            format!("{:?}", own.description)
        );
    }

    #[test]
    fn two_saves_of_one_edit_are_equal_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let params = Params {
            exposure: 0.5,
            ..Params::default()
        };
        for format in [Format::Jpeg { quality: 90 }, Format::Png, Format::Tiff] {
            let ext = format.extensions()[0];
            let saves = ["a", "b"].map(|name| {
                let dest = dir.path().join(format!("{name}.{ext}"));
                let opts = ExportOptions {
                    format,
                    ..ExportOptions::default()
                };
                export(&source, &params, &dest, &opts).unwrap();
                std::fs::read(dest).unwrap()
            });
            assert!(saves[0] == saves[1], "{ext}");
            // The profile's creation date, which moxcms would stamp with the time of the save.
            let icc = icc_and_size(&dir.path().join(format!("a.{ext}")))
                .0
                .unwrap();
            assert_eq!(
                icc[24..36],
                [0x07, 0xEA, 0, 12, 0, 19, 0, 0, 0, 0, 0, 0],
                "{ext}"
            );
        }
    }

    #[test]
    fn a_tiffs_directory_and_exif_lie_before_its_strips() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("out.tif");
        let opts = ExportOptions {
            format: Format::Tiff,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &opts).unwrap();

        let bytes = std::fs::read(&dest).unwrap();
        let mut tiff = tiff::decoder::Decoder::new(Cursor::new(&bytes)).unwrap();
        let strips = tiff.get_tag_u32_vec(Tag::StripOffsets).unwrap();
        let first = *strips.iter().min().unwrap() as usize;
        let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        assert!(
            ifd < first,
            "the directory at {ifd}, the strips from {first}"
        );
        // What a library over WebDAV reads of a file larger than its head.
        let (exif, _) = crate::exif::read_head(&bytes[..first]);
        assert_eq!((exif.make.as_str(), exif.width), ("Canon", 400));
        assert_eq!(decode::decode(&dest).unwrap().pixels.width, 400);
    }

    /// A RAW saves from its development whole, in the colours its generated DNG recorded, with
    /// its camera in the EXIF and Lightroom's sidecar copied where it has none of its own.
    #[test]
    fn a_raw_saves_from_its_development() {
        let dir = tempfile::tempdir().unwrap();
        let jpeg = std::fs::read(photo(dir.path())).unwrap();
        let source = dir.path().join("IMG_1.DNG");
        // Turned as the fixture's EXIF turns it.
        std::fs::write(
            &source,
            crate::testing::dng(&jpeg, 6, "2025:08:03 06:43:56"),
        )
        .unwrap();
        std::fs::write(dir.path().join("IMG_1.xmp"), XMP).unwrap();
        let dest = dir.path().join("out.png");
        let opts = ExportOptions {
            format: Format::Png,
            ..ExportOptions::default()
        };
        // Two EV down, one undoing the development's lift, puts the middle under the roll-off's
        // knee, at half the JPEG's light.
        let params = Params {
            exposure: -2.0,
            ..Params::default()
        };
        export(&source, &params, &dest, &opts).unwrap();
        let (saved, want) = (
            decode::decode(&dest).unwrap(),
            decode::decode(&photo(dir.path())).unwrap(),
        );
        assert_eq!(saved.size, want.size);
        let (w, h) = (want.pixels.width as usize, want.pixels.height as usize);
        let middle = 4 * (h / 2 * w + w / 2);
        for c in 0..3 {
            let (got, want) = (
                saved.pixels.data[middle + c],
                want.pixels.data[middle + c] / 2.0,
            );
            assert!((got - want).abs() < 0.02, "{c}: {got} for {want}");
        }
        assert_eq!(crate::exif::read(&dest).unwrap().camera(), "Canon EOS R6");
        assert_eq!(sidecar::read(&dest).unwrap().rating, Some(4));
    }

    #[test]
    fn an_export_takes_the_size_of_its_crop() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("cropped.jpg");
        let params = Params {
            geometry: develop::Geometry {
                crop: Some(develop::geometry::Crop {
                    x: 0.25,
                    y: 0.25,
                    width: 0.5,
                    height: 0.5,
                }),
                ..Default::default()
            },
            ..Params::default()
        };
        export(&source, &params, &dest, &ExportOptions::default()).unwrap();
        assert_eq!(icc_and_size(&dest).1, (200, 300));
    }

    /// The source's EXIF names a Canon EOS R6 with its RF 24-105, which LensFun holds, so turning
    /// lens correction on changes the photo.
    #[test]
    fn lens_correction_finds_the_lens_the_sources_exif_names() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let opts = ExportOptions {
            format: Format::Png,
            ..ExportOptions::default()
        };
        let mut params = Params::default();
        let (plain, corrected) = (dir.path().join("plain.png"), dir.path().join("lens.png"));
        export(&source, &params, &plain, &opts).unwrap();
        params.lens.enabled = true;
        export(&source, &params, &corrected, &opts).unwrap();
        let pixels = |path: &Path| image::open(path).unwrap().into_rgb16().into_raw();
        assert_ne!(pixels(&plain), pixels(&corrected));
    }

    /// A 16-bit grey that is no 8-bit level comes back to within a step, which a byte-order slip
    /// or an 8-bit detour would miss by far.
    #[test]
    fn png_and_tiff_save_sixteen_bits() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("grey.png");
        // `image` reads a TIFF's tags into a buffer as large as the image, at about 32 bytes for
        // each byte of a tag, so the photo is made large enough to bring its profile back.
        let grey: Vec<u16> = [12_345, 40_000, 51_234].repeat(64 * 64);
        DynamicImage::ImageRgb16(image::ImageBuffer::from_raw(64, 64, grey.clone()).unwrap())
            .save(&source)
            .unwrap();
        for (format, name) in [(Format::Png, "out.png"), (Format::Tiff, "out.tif")] {
            let dest = dir.path().join(name);
            let opts = ExportOptions {
                format,
                ..ExportOptions::default()
            };
            export(&source, &Params::default(), &dest, &opts).unwrap();
            assert!(icc_and_size(&dest).0.is_some(), "{name}");
            let back = image::open(&dest).unwrap().into_rgb16().into_raw();
            for (b, g) in back.iter().zip(&grey) {
                assert!(b.abs_diff(*g) <= 1, "{name}: {b} for {g}");
            }
        }
    }

    /// A TIFF carries the EXIF too, the camera, the exposure and the place, compressed without
    /// loss, a TIFF saved again keeps it, and its alpha reads back as alpha.
    #[test]
    fn a_tiff_saves_compressed_with_the_exif() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("out.tif");
        let opts = ExportOptions {
            format: Format::Tiff,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &opts).unwrap();
        let (before, after) = (crate::exif::read(&source), crate::exif::read(&dest));
        let (before, after) = (before.unwrap(), after.unwrap());
        assert_eq!(
            (after.model, after.exposure_s, after.gps, after.orientation),
            (before.model.clone(), before.exposure_s, before.gps, 1)
        );
        let file = std::fs::File::open(&dest).unwrap();
        let raw = ::exif::Reader::new()
            .read_from_container(&mut std::io::BufReader::new(file))
            .unwrap();
        let compression = raw.get_field(::exif::Tag::Compression, ::exif::In::PRIMARY);
        assert_eq!(compression.and_then(|f| f.value.get_uint(0)), Some(8));
        // `image` hands out no TIFF's EXIF, so saving that TIFF again reads it from the file.
        let again = dir.path().join("again.jpg");
        export(&dest, &Params::default(), &again, &ExportOptions::default()).unwrap();
        let again = crate::exif::read(&again).unwrap();
        assert_eq!((again.model, again.gps), (before.model, before.gps));

        let clear = dir.path().join("clear.png");
        let ramp = image::RgbaImage::from_fn(64, 64, |x, y| image::Rgba([x as u8, 0, 0, y as u8]));
        ramp.save(&clear).unwrap();
        let dest = dir.path().join("clear.tif");
        export(&clear, &Params::default(), &dest, &opts).unwrap();
        let back = image::open(&dest).unwrap().into_rgba8();
        assert_eq!(back.get_pixel(63, 40)[3], 40);
    }

    #[test]
    fn writing_over_a_file_needs_the_flag_and_keeps_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let before = std::fs::read(&source).unwrap();
        let opts = ExportOptions::default();
        assert_eq!(
            export(&source, &Params::default(), &source, &opts),
            Err(Error::Exists(source.display().to_string()))
        );
        assert_eq!(std::fs::read(&source).unwrap(), before);

        let overwrite = ExportOptions {
            overwrite: true,
            ..opts
        };
        export(&source, &Params::default(), &source, &overwrite).unwrap();
        assert_ne!(std::fs::read(&source).unwrap(), before);
        assert_eq!(
            std::fs::read_to_string(sidecar::path_for(&source)).unwrap(),
            XMP
        );
        let entries = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(entries, 2, "no sidecar copy and no temp file left");
    }

    /// A dangling link, which the check before the render takes for nothing, stands for a file
    /// made at the destination while the photo renders, and the save refuses to land on it.
    #[test]
    fn a_new_destination_refuses_a_file_made_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("taken.jpg");
        std::os::unix::fs::symlink("nowhere", &dest).unwrap();
        assert_eq!(
            export(
                &source,
                &Params::default(),
                &dest,
                &ExportOptions::default()
            ),
            Err(Error::Exists(dest.display().to_string()))
        );
        assert!(dest.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);

        // A sidecar made at its name takes the new photo back with it.
        let dest = dir.path().join("new.jpg");
        let dest_sidecar = sidecar::path_for(&dest);
        std::os::unix::fs::symlink("nowhere", &dest_sidecar).unwrap();
        assert_eq!(
            export(
                &source,
                &Params::default(),
                &dest,
                &ExportOptions::default()
            ),
            Err(Error::Exists(dest_sidecar.display().to_string()))
        );
        assert!(!dest.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
    }

    /// A sidecar linked to the photo changes as the photo is written, which stands for another
    /// tool's change during the render, and an overwrite refuses to write over it.
    #[test]
    fn an_overwrite_refuses_a_sidecar_changed_during_the_render() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("out.jpg");
        std::fs::copy(&source, &dest).unwrap();
        std::os::unix::fs::symlink("out.jpg", sidecar::path_for(&dest)).unwrap();
        let overwrite = ExportOptions {
            overwrite: true,
            ..ExportOptions::default()
        };
        let refused = export(&source, &Params::default(), &dest, &overwrite);
        assert!(
            matches!(refused, Err(Error::ChangedOnDisk { .. })),
            "{refused:?}"
        );
        assert!(decode::decode(&dest).is_ok(), "the photo is no sidecar");
    }

    /// A sidecar another tool changed during the render, an etag older than the file, stops the
    /// save before the photo is written over, so both stay as they were and no temp file is left.
    #[test]
    fn a_sidecar_that_cannot_be_written_leaves_the_photo_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("out.jpg");
        std::fs::copy(&source, &dest).unwrap();
        let dest_sidecar = sidecar::path_for(&dest);
        std::fs::write(&dest_sidecar, XMP).unwrap();
        let seen = Etag::of(&dest_sidecar).unwrap();
        std::fs::write(&dest_sidecar, format!("{XMP} ")).unwrap();
        let before = std::fs::read(&dest).unwrap();
        let refused = write_both(
            &dest,
            b"new",
            Some(Etag::of(&dest).unwrap()),
            Some(XMP.into()),
            Some(seen),
            false,
        );
        assert!(
            matches!(refused, Err(Error::ChangedOnDisk { .. })),
            "{refused:?}"
        );
        assert_eq!(std::fs::read(&dest).unwrap(), before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
    }

    /// An overwrite that carries no sidecar takes away the one there, which described the file
    /// it replaced.
    #[test]
    fn an_overwrite_carrying_nothing_removes_the_old_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("out.jpg");
        let overwrite = ExportOptions {
            overwrite: true,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &overwrite).unwrap();
        assert!(sidecar::path_for(&dest).exists());
        std::fs::remove_file(sidecar::path_for(&source)).unwrap();
        export(&source, &Params::default(), &dest, &overwrite).unwrap();
        assert!(!sidecar::path_for(&dest).exists());
    }

    /// A copy is rendered already, so darktable's history, which darktable would apply to it
    /// again, stays behind, while the rating, the tags, darktable's colour label and its flag
    /// that keeps the copy from reading as a legacy edit go along.
    #[test]
    fn a_carried_darktable_sidecar_leaves_its_history_behind() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/darktable.xmp");
        let labelled = std::fs::read_to_string(fixture).unwrap().replace(
            "   <darktable:history>",
            "   <darktable:colorlabels><rdf:Seq><rdf:li>2</rdf:li></rdf:Seq></darktable:colorlabels>\n   <darktable:history>",
        );
        std::fs::write(sidecar::path_for(&source), labelled).unwrap();
        let dest = dir.path().join("out.jpg");
        export(
            &source,
            &Params::default(),
            &dest,
            &ExportOptions::default(),
        )
        .unwrap();

        let xmp = std::fs::read_to_string(sidecar::path_for(&dest)).unwrap();
        assert!(
            !xmp.contains("history") && !xmp.contains("iop_order") && xmp.contains("presets"),
            "{xmp}"
        );
        let meta = sidecar::read(&dest).unwrap();
        assert_eq!(
            (meta.rating, meta.label, meta.tags),
            (
                Some(1),
                Some(crate::Label::Green),
                vec!["Folk".into(), "toto".into()]
            )
        );
    }

    /// Writing over the source without the place, or with the copyright alone, takes the place
    /// out of the source's own sidecar too, which keeps the rest.
    #[test]
    fn writing_over_the_source_without_the_place_strips_its_own_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/darktable-gps.xmp");
        for metadata in [Metadata::NoGps, Metadata::CopyrightOnly] {
            std::fs::copy(&fixture, sidecar::path_for(&source)).unwrap();
            let opts = ExportOptions {
                overwrite: true,
                metadata,
                ..ExportOptions::default()
            };
            export(&source, &Params::default(), &source, &opts).unwrap();
            let meta = sidecar::read(&source).unwrap();
            assert_eq!((meta.gps, meta.rating), (None, Some(1)), "{metadata:?}");
        }
    }

    /// Writing over the source takes `tiff:Orientation` out of its own sidecar whatever metadata
    /// goes along, as the pixels are upright now, and leaves a sidecar without it alone.
    #[test]
    fn writing_over_the_source_takes_the_orientation_out_of_its_own_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let path = sidecar::path_for(&source);
        let turned = XMP.replace(
            "xmp:Rating",
            r#"xmlns:tiff="http://ns.adobe.com/tiff/1.0/" tiff:Orientation="6" tiff:ImageWidth="600" xmp:Rating"#,
        );
        for metadata in [Metadata::All, Metadata::NoGps, Metadata::CopyrightOnly] {
            let opts = ExportOptions {
                overwrite: true,
                metadata,
                ..ExportOptions::default()
            };
            std::fs::write(&path, &turned).unwrap();
            export(&source, &Params::default(), &source, &opts).unwrap();
            let xmp = std::fs::read_to_string(&path).unwrap();
            assert!(
                !xmp.contains("Orientation")
                    && xmp.contains("ImageWidth")
                    && xmp.contains(r#"xmp:Rating="4""#),
                "{metadata:?}: {xmp}"
            );
            let upright = Etag::of(&path).unwrap();
            export(&source, &Params::default(), &source, &opts).unwrap();
            assert_eq!(Etag::of(&path).unwrap(), upright, "{metadata:?}");
        }
    }

    /// Writing over the source leaves darktable's history and Camera Raw's settings out of its own
    /// sidecar, which darktable or Lightroom would apply again to the photo now holding the edit,
    /// and keeps every other field.
    #[test]
    fn writing_over_the_source_leaves_the_edits_of_other_tools_out_of_its_own_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/darktable.xmp");
        let edited = std::fs::read_to_string(fixture).unwrap().replace(
            r#"xmp:Rating="1""#,
            r#"xmp:Rating="1" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="+0.35" xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" GCamera:MotionPhoto="1""#,
        );
        std::fs::write(sidecar::path_for(&source), edited).unwrap();
        let opts = ExportOptions {
            overwrite: true,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &source, &opts).unwrap();
        let xmp = std::fs::read_to_string(sidecar::path_for(&source)).unwrap();
        assert!(
            !xmp.contains("darktable:history")
                && !xmp.contains("iop_order")
                && !xmp.contains("Exposure2012")
                && !xmp.contains("MotionPhoto"),
            "{xmp}"
        );
        assert!(
            xmp.contains("auto_presets_applied") && xmp.contains("hlrecovery.arw"),
            "{xmp}"
        );
        assert_eq!(sidecar::read(&source).unwrap().rating, Some(1));
    }

    /// A batch of RAWs saves each from its development whole, its memory reckoned from its
    /// photosites.
    #[test]
    fn a_batch_saves_raws_from_their_development() {
        let dir = tempfile::tempdir().unwrap();
        let jpeg = std::fs::read(photo(dir.path())).unwrap();
        let sources = ["a.DNG", "b.DNG"].map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, crate::testing::dng(&jpeg, 6, "2025:08:03 06:43:56")).unwrap();
            path
        });
        assert_eq!(crate::raw::size(&sources[0]).unwrap(), (600, 400));
        let go = AtomicBool::new(false);
        let out = dir.path().join("out");
        let opts = ExportOptions::default();
        for saved in export_batch(&sources, |_| Params::default(), &out, &opts, &go, |_| {}) {
            assert_eq!(decode::decode(&saved.unwrap()).unwrap().size, (400, 600));
        }
    }

    #[test]
    fn a_batch_names_by_the_source_and_gives_a_shared_name_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let first = photo(dir.path());
        let second = dir.path().join("IMG_0104.png");
        std::fs::copy(&first, &second).unwrap();
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let opts = ExportOptions {
            template: "{name}-edit".into(),
            ..ExportOptions::default()
        };
        let calls = AtomicUsize::new(0);
        let gone = dir.path().join("gone.jpg");
        let sources = [first, second, gone.clone()];
        let go = AtomicBool::new(false);
        let results = export_batch(
            &sources,
            |_| Params::default(),
            &out,
            &opts,
            &go,
            |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            },
        );
        let named = out.join("IMG_0104-edit.jpg");
        assert_eq!(results[0], Ok(named.clone()));
        assert_eq!(results[1], Err(Error::Exists(named.display().to_string())));
        assert_eq!(results[2], Err(Error::NotFound(gone.display().to_string())));
        assert_eq!(calls.into_inner(), 3);
    }

    /// A batch that would write a photo over itself plans an error for it and writes nothing
    /// there, even where writing over files is allowed.
    #[test]
    fn a_batch_never_writes_a_photo_over_itself() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("lower.jpg");
        std::fs::copy(photo(dir.path()), &source).unwrap();
        let opts = ExportOptions {
            overwrite: true,
            ..ExportOptions::default()
        };
        let before = Etag::of(&source).unwrap();
        let refused = Err(Error::Itself(source.display().to_string()));
        let sources = [source.clone()];
        assert_eq!(destinations(&sources, dir.path(), &opts)[0], refused);
        let go = AtomicBool::new(false);
        let results = export_batch(
            &sources,
            |_| Params::default(),
            dir.path(),
            &opts,
            &go,
            |_| {},
        );
        assert_eq!(results, [refused]);
        assert_eq!(Etag::of(&source).unwrap(), before);
    }

    /// A batch cancelled before it starts saves nothing and says so of each file.
    #[test]
    fn a_cancelled_batch_starts_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let sources = [photo(dir.path())];
        let out = dir.path().join("out");
        let stop = AtomicBool::new(true);
        let opts = ExportOptions::default();
        let results = export_batch(&sources, |_| Params::default(), &out, &opts, &stop, |_| {});
        assert_eq!(results, [Err(Error::Cancelled)]);
        assert!(!out.exists());
    }

    /// A batch saves as many files at once as the memory holds, one at least and one per core at
    /// most.
    #[test]
    fn a_batch_takes_as_many_files_as_the_memory_holds() {
        let file = 24_000_000 * PEAK_PER_PIXEL;
        assert_eq!(
            files_at_once(Some(4 * file + file / 2), Some(24_000_000), 8),
            4
        );
        assert_eq!(files_at_once(Some(4 * file), Some(48_000_000), 8), 2);
        assert_eq!(files_at_once(Some(file / 2), Some(24_000_000), 8), 1);
        assert_eq!(files_at_once(Some(64 * file), None, 8), 8);
        assert_eq!(files_at_once(None, Some(24_000_000), 6), 6);
    }

    #[test]
    fn a_save_the_memory_does_not_hold_is_refused() {
        assert_eq!(fits(1_300_000_000, 33_000_000), Ok(()));
        let refused = fits(900_000_000, 33_000_000).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "a photo of 33 megapixels takes 1.2 GB of memory to save, and 0.9 GB are free"
        );
    }

    /// A save is taken where its file or only its sidecar is there, as `export` refuses both.
    #[test]
    fn a_save_is_taken_by_its_file_or_its_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.jpg");
        assert!(!taken(&dest));
        std::fs::write(sidecar::path_for(&dest), XMP).unwrap();
        assert!(taken(&dest));
        std::fs::remove_file(sidecar::path_for(&dest)).unwrap();
        std::fs::write(&dest, b"x").unwrap();
        assert!(taken(&dest));
    }

    /// The carried EXIF says what the save holds, its size and sRGB, and its IFD1 thumbnail, which
    /// shows the photo uncropped and unedited, is gone with its bytes.
    #[test]
    fn the_carried_exif_says_what_the_save_holds() {
        use ::exif::{Field, In, Tag, Value};
        let dir = tempfile::tempdir().unwrap();
        let field = |tag, value| Field {
            tag,
            ifd_num: In::PRIMARY,
            value,
        };
        let fields = [
            field(Tag::Make, Value::Ascii(vec![b"Canon".to_vec()])),
            field(Tag::ImageWidth, Value::Short(vec![60])),
            field(Tag::PixelXDimension, Value::Short(vec![60])),
            field(Tag::PixelYDimension, Value::Short(vec![40])),
            field(Tag::ColorSpace, Value::Short(vec![0xFFFF])),
            Field {
                ifd_num: In::THUMBNAIL,
                ..field(Tag::Compression, Value::Short(vec![6]))
            },
        ];
        let thumbnail = b"\xFF\xD8an uncropped thumbnail\xFF\xD9";
        let mut writer = ::exif::experimental::Writer::new();
        fields.iter().for_each(|f| writer.push_field(f));
        writer.set_jpeg(thumbnail, In::THUMBNAIL);
        let mut exif = Cursor::new(Vec::new());
        writer.write(&mut exif, false).unwrap();
        let mut jpeg = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
        encoder.add_exif_metadata(&exif.into_inner()).unwrap();
        (encoder.encode(&[128; 60 * 40 * 3], 60, 40, jpeg_encoder::ColorType::Rgb)).unwrap();
        let source = dir.path().join("thumbed.jpg");
        std::fs::write(&source, jpeg).unwrap();

        let opts = ExportOptions {
            size: Some(Size::LongEdge { pixels: 30 }),
            ..ExportOptions::default()
        };
        let dest = dir.path().join("out.jpg");
        export(&source, &Params::default(), &dest, &opts).unwrap();
        let raw = decode::read(&dest).unwrap().exif.unwrap();
        let exif = ::exif::Reader::new().read_raw(raw).unwrap();
        let uint = |tag| exif.get_field(tag, In::PRIMARY)?.value.get_uint(0);
        let size = [Tag::ImageWidth, Tag::PixelXDimension, Tag::PixelYDimension].map(uint);
        assert_eq!(size, [Some(30), Some(30), Some(20)]);
        assert_eq!(uint(Tag::ColorSpace), Some(1));
        assert!(exif.get_field(Tag::Make, In::PRIMARY).is_some());
        assert!(exif.fields().all(|f| f.ifd_num == In::PRIMARY));
        let bytes = std::fs::read(&dest).unwrap();
        assert!(!bytes.windows(9).any(|w| w == b"uncropped"));
    }

    /// The source's own XMP and IPTC go along into each format that holds them, without what no
    /// longer holds of the photo or the edits of darktable and Camera Raw, and keep what the
    /// metadata says.
    #[test]
    fn the_embedded_xmp_and_iptc_go_along_as_the_metadata_says() {
        let dir = tempfile::tempdir().unwrap();
        let packet = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/" xmlns:tiff="http://ns.adobe.com/tiff/1.0/" xmlns:darktable="http://darktable.sf.net/" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" xmlns:Container="http://ns.google.com/photos/1.0/container/" photoshop:City="Grindelwald" tiff:Orientation="6" darktable:history_end="1" crs:Exposure2012="+0.35" GCamera:MotionPhoto="1" GCamera:MicroVideoOffset="9"><Container:Directory><rdf:Seq/></Container:Directory><dc:subject><rdf:Bag><rdf:li>Alps</rdf:li></rdf:Bag></dc:subject><dc:rights><rdf:Alt><rdf:li xml:lang="x-default">Jane Doe</rdf:li></rdf:Alt></dc:rights></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        // As a camera or Photoshop embeds it, wrapped and padded for an edit in place.
        let padding = " ".repeat(200);
        let xmp = format!(
            "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>{packet}{padding}<?xpacket end=\"w\"?>"
        );
        let dataset = |record: u8, number: u8, text: &[u8]| {
            let len = (text.len() as u16).to_be_bytes();
            [&[0x1C, record, number, len[0], len[1]], text].concat()
        };
        let iim = [
            dataset(1, 90, b"\x1b%G"),
            dataset(2, 0, &[0, 4]),
            dataset(2, 25, b"Alps"),
            dataset(2, 90, b"Grindelwald"),
            dataset(2, 116, b"Jane Doe"),
        ]
        .concat();
        let len = (iim.len() as u32).to_be_bytes();
        let irb = [&b"Photoshop 3.0\08BIM\x04\x04\0\0"[..], &len, &iim].concat();
        let mut jpeg = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
        let packet = [&b"http://ns.adobe.com/xap/1.0/\0"[..], xmp.as_bytes()].concat();
        encoder.add_app_segment(1, packet).unwrap();
        encoder.add_app_segment(13, irb).unwrap();
        // Large enough for `image` to read the TIFF's XMP back, as its limit on a tag grows with
        // the image.
        let rgb = vec![128; 256 * 256 * 3];
        (encoder.encode(&rgb, 256, 256, jpeg_encoder::ColorType::Rgb)).unwrap();
        let source = dir.path().join("tagged.jpg");
        std::fs::write(&source, jpeg).unwrap();

        let carried = |name: &str, metadata| {
            let dest = dir.path().join(name);
            let format = match name.rsplit('.').next() {
                Some("png") => Format::Png,
                Some("tif") => Format::Tiff,
                _ => Format::Jpeg { quality: 90 },
            };
            let opts = ExportOptions {
                format,
                metadata,
                ..ExportOptions::default()
            };
            export(&source, &Params::default(), &dest, &opts).unwrap();
            let read = decode::read(&dest).unwrap();
            let text =
                |b: Option<Vec<u8>>| String::from_utf8_lossy(&b.unwrap_or_default()).into_owned();
            (
                text(read.xmp),
                text(read.iptc),
                std::fs::read(&dest).unwrap(),
            )
        };
        let (xmp, iptc, _) = carried("all.jpg", Metadata::All);
        assert!(xmp.contains("Alps") && xmp.contains("Grindelwald"), "{xmp}");
        assert!(
            !xmp.contains("Orientation") && !xmp.contains("history") && !xmp.contains("crs:"),
            "{xmp}"
        );
        // The save holds the still of a motion photo alone.
        assert!(
            !xmp.contains("GCamera:M") && !xmp.contains("Container:D"),
            "{xmp}"
        );
        assert!(
            iptc.contains("Alps") && iptc.contains("Grindelwald"),
            "{iptc:?}"
        );
        let (xmp, iptc, _) = carried("nogps.jpg", Metadata::NoGps);
        assert!(
            xmp.contains("Alps") && !xmp.contains("Grindelwald"),
            "{xmp}"
        );
        assert!(
            iptc.contains("Alps") && !iptc.contains("Grindelwald"),
            "{iptc:?}"
        );
        let (xmp, iptc, _) = carried("rights.jpg", Metadata::CopyrightOnly);
        assert!(xmp.contains("Jane Doe") && !xmp.contains("Alps"), "{xmp}");
        assert!(
            iptc.contains("Jane Doe") && !iptc.contains("Alps"),
            "{iptc:?}"
        );
        let (xmp, _, _) = carried("all.png", Metadata::All);
        assert!(
            xmp.contains("Alps") && !xmp.contains("Orientation"),
            "{xmp}"
        );
        let (xmp, _, bytes) = carried("all.tif", Metadata::All);
        assert!(
            xmp.contains("Alps") && !xmp.contains("Orientation"),
            "{xmp}"
        );
        let city = dataset(2, 90, b"Grindelwald");
        assert!(
            bytes.windows(city.len()).any(|w| w == city),
            "the TIFF's IPTC"
        );
        // A TIFF's own IPTC goes along too, as the one just saved holds it.
        let again = dir.path().join("again.jpg");
        let tiff = dir.path().join("all.tif");
        export(&tiff, &Params::default(), &again, &ExportOptions::default()).unwrap();
        let iptc = decode::read(&again).unwrap().iptc.unwrap_or_default();
        let iptc = String::from_utf8_lossy(&iptc);
        assert!(
            iptc.contains("Alps") && iptc.contains("Grindelwald"),
            "{iptc:?}"
        );
    }

    /// A JPEG holds no alpha, so a transparent black source comes out white, as on a white page.
    #[test]
    fn a_jpeg_of_a_transparent_source_lies_over_white() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("clear.png");
        image::RgbaImage::new(16, 16).save(&source).unwrap();
        let dest = dir.path().join("clear.jpg");
        export(
            &source,
            &Params::default(),
            &dest,
            &ExportOptions::default(),
        )
        .unwrap();
        let out = image::open(&dest).unwrap().into_rgb8();
        assert!(
            out.pixels().all(|p| p.0.iter().all(|&c| c >= 250)),
            "{:?}",
            out.get_pixel(0, 0)
        );
    }

    /// A size a preset misspells, or names without its pixels, is refused as a misspelt format
    /// is, and only a preset naming none keeps what its crop leaves.
    #[test]
    fn a_preset_refuses_a_size_it_cannot_read() {
        let preset = |size: &str| {
            toml::from_str::<ExportPreset>(&format!("name = \"Web\"\nformat = \"png\"\n{size}"))
        };
        assert_eq!(preset("").unwrap().size, None);
        assert_eq!(
            preset("size = \"long_edge\"\npixels = 2048").unwrap().size,
            Some(Size::LongEdge { pixels: 2048 })
        );
        for wrong in [
            "size = \"long_egde\"\npixels = 2048",
            "size = \"long_edge\"\npixel = 2048",
            "sise = \"long_edge\"\npixels = 2048",
        ] {
            assert!(preset(wrong).is_err(), "{wrong}");
        }
    }

    /// The fixture is 400 × 600 upright, and a save is never grown.
    #[test]
    fn a_size_shrinks_by_its_edge_and_never_grows() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        for (size, expected) in [
            (Size::LongEdge { pixels: 300 }, (200, 300)),
            (Size::ShortEdge { pixels: 100 }, (100, 150)),
            (
                Size::Fit {
                    width: 100,
                    height: 100,
                },
                (67, 100),
            ),
            (Size::LongEdge { pixels: 1000 }, (400, 600)),
        ] {
            let dest = dir.path().join("sized.jpg");
            let opts = ExportOptions {
                size: Some(size),
                overwrite: true,
                ..ExportOptions::default()
            };
            export(&source, &Params::default(), &dest, &opts).unwrap();
            assert_eq!(icc_and_size(&dest).1, expected, "{size:?}");
        }
    }

    /// White text in the bottom-right corner of a grey photo brightens that corner alone, inside
    /// its margin.
    #[test]
    fn a_watermark_shows_in_its_corner_inside_its_margin() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("grey.png");
        let (w, h) = (400u32, 300u32);
        image::RgbImage::from_pixel(w, h, image::Rgb([100, 100, 100]))
            .save(&source)
            .unwrap();
        let dest = dir.path().join("marked.png");
        let opts = ExportOptions {
            format: Format::Png,
            watermark: Some(Watermark {
                text: "colibri".into(),
                size: 0.1,
                opacity: 1.0,
                corner: Corner::BottomRight,
                margin: 0.05,
                ..Watermark::default()
            }),
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &opts).unwrap();
        let out = image::open(&dest).unwrap().into_rgb8();
        let margin = 15;
        let lit: Vec<(u32, u32)> = (out.enumerate_pixels())
            .filter(|(_, _, p)| p[0] > 110)
            .map(|(x, y, _)| (x, y))
            .collect();
        assert!(
            lit.iter().any(|p| out.get_pixel(p.0, p.1)[0] > 250),
            "white text"
        );
        assert!(
            lit.iter()
                .all(|&(x, y)| x > w / 2 && y > h * 3 / 4 && x < w - margin && y < h - margin),
            "{:?}",
            lit.iter().find(|&&(x, y)| x <= w / 2 || y <= h * 3 / 4)
        );
    }

    /// The place goes from the EXIF's bytes and from the sidecar, and copyright alone keeps
    /// nothing of a photo and sidecar that name no copyright.
    #[test]
    fn a_watermark_takes_its_colour_over_a_shadow_and_leaves_out_what_its_font_lacks() {
        let marked = |text: &str, color: [u8; 3], under: f32| {
            let (width, height) = (400, 300);
            let mut pixels = Rgba32F {
                width,
                height,
                data: [under, under, under, 1.0].repeat((width * height) as usize),
            };
            let mark = Watermark {
                text: text.into(),
                size: 0.1,
                opacity: 1.0,
                color,
                ..Watermark::default()
            };
            watermark(&mut pixels, &mark);
            pixels.data
        };
        let red = marked("colibri", [255, 0, 0], 0.2);
        assert!(red.chunks(4).any(|p| p[0] > 0.5 && p[1] < 0.1), "red text");
        // White on white reads by its dark shadow, and black on black by its light one.
        let white = marked("colibri", [255; 3], 1.0);
        assert!(white.chunks(4).any(|p| p[1] < 0.6), "a dark shadow");
        let black = marked("colibri", [0; 3], 0.0);
        assert!(black.chunks(4).any(|p| p[1] > 0.4), "a light shadow");
        // No box stands in for a glyph DejaVu has none of.
        assert!(marked("co山libri", [255; 3], 0.2) == marked("colibri", [255; 3], 0.2));
    }

    #[test]
    fn stripping_takes_the_place_from_the_exif_and_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/darktable-gps.xmp");
        std::fs::copy(fixture, sidecar::path_for(&source)).unwrap();
        let dest = dir.path().join("out.jpg");
        let opts = ExportOptions {
            metadata: Metadata::NoGps,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &opts).unwrap();

        let exif = crate::exif::read(&dest).unwrap();
        assert_eq!((exif.gps, exif.make.as_str()), (None, "Canon"));
        let raw = |path: &Path| decode::read(path).unwrap().exif.unwrap();
        let (before, after) = (raw(&source), raw(&dest));
        let parsed = ::exif::Reader::new().read_raw(before.clone()).unwrap();
        let field = parsed.get_field(::exif::Tag::GPSLatitude, ::exif::In::PRIMARY);
        let Some(::exif::Value::Rational(lat)) = field.map(|f| &f.value) else {
            panic!("the fixture has a latitude");
        };
        let big = before.starts_with(b"MM");
        let bytes: Vec<u8> = (lat.iter().flat_map(|r| [r.num, r.denom]))
            .flat_map(|v| {
                if big {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            })
            .collect();
        let holds = |exif: &[u8]| exif.windows(bytes.len()).any(|w| w == bytes);
        assert!(holds(&before) && !holds(&after));
        let xmp = std::fs::read_to_string(sidecar::path_for(&dest)).unwrap();
        assert!(
            !xmp.contains("GPS") && xmp.contains(r#"xmp:Rating="1""#),
            "{xmp}"
        );
        let meta = sidecar::read(&dest).unwrap();
        assert_eq!((meta.gps, meta.rating), (None, Some(1)));

        let bare = dir.path().join("bare.jpg");
        let opts = ExportOptions {
            metadata: Metadata::CopyrightOnly,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &bare, &opts).unwrap();
        assert_eq!(crate::exif::read(&bare).unwrap().make, "");
        assert!(!sidecar::path_for(&bare).exists());
    }

    /// Leaving the place out takes a JPEG's or a PNG's maker note too, a place it may keep among
    /// what colibri does not read, while all the metadata keeps it.
    #[test]
    fn leaving_the_place_out_takes_the_maker_note_too() {
        use ::exif::{Field, In, Tag, Value};
        let dir = tempfile::tempdir().unwrap();
        let field = |tag, value| Field {
            tag,
            ifd_num: In::PRIMARY,
            value,
        };
        let note = b"Panasonic\0\0\0Grindelwald".to_vec();
        let fields = [
            field(Tag::Make, Value::Ascii(vec![b"Panasonic".to_vec()])),
            field(Tag::MakerNote, Value::Undefined(note, 0)),
        ];
        let mut writer = ::exif::experimental::Writer::new();
        fields.iter().for_each(|f| writer.push_field(f));
        let mut exif = Cursor::new(Vec::new());
        writer.write(&mut exif, false).unwrap();
        let mut jpeg = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
        encoder.add_exif_metadata(&exif.into_inner()).unwrap();
        (encoder.encode(&[128; 60 * 40 * 3], 60, 40, jpeg_encoder::ColorType::Rgb)).unwrap();
        let source = dir.path().join("noted.jpg");
        std::fs::write(&source, jpeg).unwrap();

        for format in [Format::Jpeg { quality: 90 }, Format::Png] {
            for metadata in [Metadata::All, Metadata::NoGps] {
                let ext = format.extensions()[0];
                let dest = dir.path().join(format!("{metadata:?}.{ext}"));
                let opts = ExportOptions {
                    format,
                    metadata,
                    ..ExportOptions::default()
                };
                export(&source, &Params::default(), &dest, &opts).unwrap();
                let raw = decode::read(&dest).unwrap().exif.unwrap();
                let exif = ::exif::Reader::new().read_raw(raw).unwrap();
                assert!(exif.get_field(Tag::Make, In::PRIMARY).is_some());
                let noted = exif.get_field(Tag::MakerNote, In::PRIMARY).is_some();
                let bytes = std::fs::read(&dest).unwrap();
                let named = bytes.windows(11).any(|w| w == b"Grindelwald");
                let all = metadata == Metadata::All;
                assert_eq!((noted, named), (all, all), "{metadata:?} .{ext}");
            }
        }
    }

    #[test]
    fn a_batch_template_makes_folders_and_counts_in_capture_order() {
        let dir = tempfile::tempdir().unwrap();
        let first = photo(dir.path());
        let second = dir.path().join("scan.png");
        image::RgbImage::new(8, 8).save(&second).unwrap();
        let out = dir.path().join("out");
        let opts = ExportOptions {
            template: "{year}/trip_{seq:2}".into(),
            ..ExportOptions::default()
        };
        let go = AtomicBool::new(false);
        let sources = [second, first];
        let results = export_batch(&sources, |_| Params::default(), &out, &opts, &go, |_| {});
        // The scan's capture time is its mtime, today, after the photo's 2025.
        let year = chrono::Local::now().format("%Y").to_string();
        assert_eq!(results[1], Ok(out.join("2025/trip_01.jpg")));
        assert_eq!(results[0], Ok(out.join(year).join("trip_02.jpg")));
    }

    /// A 24 MP JPEG export on the P-cores of a release build:
    /// `nice -n 10 taskset -c 0-7 cargo test --release -p colibri-core -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, run by hand"]
    fn timings() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("big.jpg");
        let (w, h) = (6000u32, 4000u32);
        let rgb: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                let n = (i.wrapping_mul(2_654_435_761) >> 29) as u8;
                [(x / 24) as u8 ^ n, (y / 16) as u8, ((x + y) / 40) as u8 ^ n]
            })
            .collect();
        let mut bytes = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, 90);
        encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
        encoder
            .encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        std::fs::write(&source, bytes).unwrap();

        let params = Params {
            exposure: 0.3,
            tone: develop::Tone {
                contrast: 0.3,
                shadows: 0.4,
                ..Default::default()
            },
            color: develop::Color {
                vibrance: 0.3,
                ..Default::default()
            },
            rolloff: 0.3,
            ..Params::default()
        };
        let formats = [
            ("jpeg", Format::Jpeg { quality: 90 }),
            ("jpeg", Format::Jpeg { quality: 90 }),
            ("jpeg", Format::Jpeg { quality: 90 }),
            ("png", Format::Png),
            ("tiff", Format::Tiff),
        ];
        for (run, (name, format)) in formats.into_iter().enumerate() {
            let dest = dir.path().join(format!("{run}.{}", format.extensions()[0]));
            let opts = ExportOptions {
                format,
                ..ExportOptions::default()
            };
            let start = std::time::Instant::now();
            export(&source, &params, &dest, &opts).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1e3;
            println!("bench export-24mp-{name} {ms:.0} ms");
        }
    }
}

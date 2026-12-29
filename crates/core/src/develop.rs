//! The editing engine, a photo's adjustments ([`Params`]) and the pipeline that renders them.
//!
//! The pipeline works on linear Rec.2020 in f32, as [`crate::decode`] hands it out, in a fixed
//! order of stages that ends in one display transform, after darktable's scene-referred pixelpipe.
//!
//! 1. `lens` corrects distortion, chromatic aberration and vignetting from the lens's profile.
//! 2. `retouch` heals, clones and takes out red-eye, where its spots are placed.
//! 3. `denoise` smooths luminance and colour noise in Oklab, in the scene's light.
//! 4. `scene` takes white balance and exposure as one 3×3 matrix.
//! 5. `tone` takes contrast and the four tonal ranges as one gain on luminance.
//! 6. `color` takes vibrance, saturation and the HSL mixer in OkLCh.
//! 7. `curve` takes the tone curves on the display-encoded axis.
//! 8. `sharpen` takes the unsharp mask and clarity on Oklab lightness.
//! 9. `display` rolls the highlights off into the display's range.
//! 10. `geometry` turns, flips, straightens, corrects perspective and crops.
//!
//! Every stage is the identity at its defaults and is skipped there, so a photo looks exactly as
//! it did the moment the editor opens. The colour stages work pixel by pixel in bands on rayon,
//! and the detail stages read each pixel's neighbours within a few dozen pixels, which is why
//! geometry can come last, where moving the crop or the straighten re-runs it alone.
//! [`Pipeline`] keeps each stage's output, so a change re-runs only the stages from the first one
//! it touches.

mod auto;
mod color;
pub mod crop;
mod curve;
mod detail;
mod display;
pub mod geometry;
mod histogram;
pub mod history;
mod lens;
mod looks;
mod retouch;
mod scene;
mod tone;

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

pub use crate::decode::Rgba32F;
use crate::decode::{self, Decoded};
use crate::{Kind, Result};
pub use auto::{auto_exposure, auto_white_balance};
pub use detail::Detail;
pub use geometry::Geometry;
pub use histogram::Histogram;
pub use history::History;
pub use lens::{Correction as LensCorrection, Lens, LensInfo, Profile as LensProfile};
pub use looks::{Look, looks};
pub use retouch::{Disc, Retouch, Spot, SpotKind};
pub(crate) use scene::REC2020_TO_XYZ;

/// A photo's adjustments, the identity by default. Sliders run from −1 to 1 unless said otherwise.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub lens: Lens,
    pub retouch: Retouch,
    pub detail: Detail,
    pub white_balance: WhiteBalance,
    /// In EV, so +1 doubles the light.
    pub exposure: f32,
    pub tone: Tone,
    pub color: Color,
    pub curves: Curves,
    /// How far below white the highlights start to roll off, from 0 (not at all) to 1.
    pub rolloff: f32,
    pub geometry: Geometry,
}

/// The range of the number at the dotted `key`, as `tone.contrast`, which its slider in the Edit
/// pane and `violetear-cli edit --set` keep to, and 0 to 1 for a crop, a curve's point or a spot.
pub fn range(key: &str) -> (f64, f64) {
    match key {
        "exposure" => (-5.0, 5.0),
        "geometry.straighten" => (-45.0, 45.0),
        // Any number of quarter turns.
        "geometry.rotate" => (0.0, 255.0),
        // From 0.4 to 3 pixels of a 24 MP photo's short edge, 4000 of them.
        "detail.sharpen_radius" => (0.4 / 4000.0, 3.0 / 4000.0),
        "retouch.feather" => (0.0, 0.1),
        "rolloff"
        | "detail.luma_nr"
        | "detail.chroma_nr"
        | "detail.sharpen_amount"
        | "detail.sharpen_threshold" => (0.0, 1.0),
        _ if ["geometry.crop", "curves.", "retouch."]
            .iter()
            .any(|p| key.starts_with(p)) =>
        {
            (0.0, 1.0)
        }
        _ => (-1.0, 1.0),
    }
}

/// The contrast a RAW's adjustments start at, its baseline (user decision 2026-12-19).
const RAW_CONTRAST: f32 = 0.25;

impl Params {
    /// What a preset or a paste carries: everything but the spots and the geometry, which belong
    /// to the photo they were placed on.
    pub fn portable(&self) -> Params {
        Params {
            retouch: Retouch::default(),
            geometry: Geometry::default(),
            ..self.clone()
        }
    }

    /// What the adjustments of a photo of `kind` start at, its baseline: the identity for a
    /// rendered photo, and for a RAW some contrast, which its scene-referred development wants
    /// beside the EV and the roll-off its development and display stage add outside them (user
    /// decision 2026-12-19).
    pub fn baseline(kind: Kind) -> Params {
        let mut params = Params::default();
        if kind == Kind::Raw {
            params.tone.contrast = RAW_CONTRAST;
        }
        params
    }

    /// `self`, made over the baseline of a photo of `from`'s kind, as the same edit over one of
    /// `to`'s: what the two baselines set apart, the contrast alone, moves by their difference.
    pub fn rebased(&self, from: Kind, to: Kind) -> Params {
        let shift = Params::baseline(to).tone.contrast - Params::baseline(from).tone.contrast;
        let mut params = self.clone();
        params.tone.contrast = (params.tone.contrast + shift).clamp(-1.0, 1.0);
        params
    }

    /// The adjustments as the stages take them. A RAW's development, where `raw` says, has its
    /// display roll-off a full depth deeper than its slider says, since its highlights pass white
    /// (user decision 2026-12-19). A photo without colour, where `grey` says, keeps its red and
    /// blue where they are, as darktable leaves a monochrome one's (`src/iop/lens.cc`), since the
    /// fringes they mend went with the colour and moving them would make new ones.
    fn rendered(&self, raw: bool, grey: bool) -> Cow<'_, Params> {
        if !raw && !(grey && self.lens.tca) {
            return Cow::Borrowed(self);
        }
        let mut params = self.clone();
        params.rolloff += f32::from(raw);
        params.lens.tca &= !grey;
        Cow::Owned(params)
    }
}

/// Whether no pixel of `pixels` has a colour, to within a thousandth of its light, which a colour
/// profile's rounding stays under and the least colour of an 8-bit file passes but on black. The
/// first pixel with one ends the search, so only a grey photo is read whole, 24 MP in about 13 ms.
pub fn is_grey(pixels: &Rgba32F) -> bool {
    pixels.data.par_chunks(BAND).all(|band| {
        band.as_chunks::<4>().0.iter().all(|&[r, g, b, _]| {
            let (low, high) = (r.min(g).min(b), r.max(g).max(b));
            high - low <= 1e-3 * high.max(0.02)
        })
    })
}

/// A shift of the photo's white, relative to how it was taken.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WhiteBalance {
    /// Warmer above 0, cooler below.
    pub temperature: f32,
    /// Magenta above 0, green below.
    pub tint: f32,
}

/// Global tone controls, with local tone mapping to come later.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tone {
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Color {
    pub vibrance: f32,
    pub saturation: f32,
    /// The HSL mixer's bands, red, orange, yellow, green, aqua, blue, purple and magenta in turn.
    pub mixer: [Band; 8],
}

/// One hue band of the HSL mixer.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Band {
    pub hue: f32,
    pub saturation: f32,
    pub luminance: f32,
}

/// The tone curves, the master one applied to each channel before the channel's own.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Curves {
    pub master: Curve,
    pub red: Curve,
    pub green: Curve,
    pub blue: Curve,
}

/// Control points `[x, y]` on the display-encoded axis, from 0 to 1, the identity by default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Curve(pub Vec<[f32; 2]>);

impl Default for Curve {
    fn default() -> Curve {
        Curve(vec![[0.0, 0.0], [1.0, 1.0]])
    }
}

/// The stages in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Lens,
    Retouch,
    Denoise,
    Scene,
    Tone,
    Color,
    Curve,
    Sharpen,
    Display,
    Geometry,
}

const STAGES: [Stage; 10] = [
    Stage::Lens,
    Stage::Retouch,
    Stage::Denoise,
    Stage::Scene,
    Stage::Tone,
    Stage::Color,
    Stage::Curve,
    Stage::Sharpen,
    Stage::Display,
    Stage::Geometry,
];

impl Stage {
    /// Whether `a` and `b` set this stage alike, for a photo whose lens resolved to `lens`.
    fn same(self, a: &Params, b: &Params, lens: Option<&lens::Profile>) -> bool {
        match self {
            Stage::Lens => {
                a.lens == b.lens || (a.lens.is_identity(lens) && b.lens.is_identity(lens))
            }
            // Two that do nothing are alike, whatever their feather or number of turns says.
            Stage::Retouch => {
                a.retouch == b.retouch || (a.retouch.is_identity() && b.retouch.is_identity())
            }
            Stage::Denoise => {
                (a.detail.luma_nr, a.detail.chroma_nr) == (b.detail.luma_nr, b.detail.chroma_nr)
            }
            Stage::Scene => a.white_balance == b.white_balance && a.exposure == b.exposure,
            Stage::Tone => a.tone == b.tone,
            Stage::Color => a.color == b.color,
            Stage::Curve => a.curves == b.curves,
            Stage::Sharpen => Detail::same_sharpening(&a.detail, &b.detail),
            Stage::Display => a.rolloff == b.rolloff,
            Stage::Geometry => {
                a.geometry == b.geometry || (a.geometry.is_identity() && b.geometry.is_identity())
            }
        }
    }

    /// Whether the stage does nothing, for a photo whose lens resolved to `lens`, of which
    /// `frame` renders. Geometry cuts a part of the output in any case.
    fn is_identity(self, params: &Params, lens: Option<&lens::Profile>, frame: &Frame) -> bool {
        match self {
            Stage::Lens => params.lens.is_identity(lens),
            Stage::Retouch => params.retouch.is_identity(),
            Stage::Denoise => !params.detail.denoises(),
            Stage::Sharpen => !params.detail.sharpens(),
            Stage::Geometry => params.geometry.is_identity() && frame.out.is_none(),
            _ => self.same(params, &Params::default(), lens),
        }
    }

    /// Run the stage from `src` into `dst`, or on `dst` in place without a `src`, either being
    /// the part `frame` says of the photo, the detail stages working in `planes`.
    fn run(
        self,
        params: &Params,
        lens: Option<&lens::Profile>,
        frame: &Frame,
        src: Option<&Rgba32F>,
        dst: &mut Rgba32F,
        planes: &mut detail::Planes,
    ) {
        let short = frame.size.0.min(frame.size.1) as f32;
        let data = src.map(|s| s.data.as_slice());
        // Retouching works in place, so it starts from a copy of its input.
        if let Some(src) = src
            && self == Stage::Retouch
        {
            dst.clone_from(src);
        }
        match self {
            Stage::Lens => match src {
                Some(src) => lens::apply(&params.lens, lens, frame, src, dst),
                None => lens::apply(&params.lens, lens, frame, &std::mem::take(dst), dst),
            },
            Stage::Retouch => {
                let placed = lens::placed(&params.retouch, &params.lens, lens, frame.size);
                retouch::apply(&placed, frame, dst);
            }
            Stage::Denoise => detail::denoise(&params.detail, short, src, dst, planes),
            Stage::Sharpen => detail::sharpen(&params.detail, short, src, dst, planes),
            Stage::Geometry => match src {
                Some(src) => geometry::apply(&params.geometry, frame, src, dst),
                None => geometry::apply_in_place(&params.geometry, frame, dst),
            },
            _ => self.run_by_pixel(params, data, &mut dst.data),
        }
    }

    /// Whether the stage makes each pixel of the one it was alone.
    fn is_by_pixel(self) -> bool {
        use Stage::{Color, Curve, Display, Scene, Tone};
        matches!(self, Scene | Tone | Color | Curve | Display)
    }

    /// Run a stage that [is by pixel](Self::is_by_pixel) from the pixels `src` into `dst`, or on
    /// `dst` in place.
    fn run_by_pixel(self, params: &Params, src: Option<&[f32]>, dst: &mut [f32]) {
        match self {
            Stage::Scene => map(src, dst, scene::prepare(params)),
            Stage::Tone => map(src, dst, tone::prepare(params.tone)),
            Stage::Color => color::run(&params.color, src, dst),
            Stage::Curve => map(src, dst, curve::prepare(&params.curves)),
            Stage::Display => map(src, dst, display::prepare(params.rolloff)),
            _ => unreachable!("{self:?} reads a pixel's neighbours"),
        }
    }
}

/// Where the pixels a stage works on lie in their photo: the whole photo's size, the top left
/// corner of the part held, both in the part's pixels, the part of the output to render, `[x, y,
/// width, height]`, `None` for all of it, and whether every pixel held is opaque, which spares a
/// resampling the weighing by alpha.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    size: (u32, u32),
    at: (u32, u32),
    out: Option<[u32; 4]>,
    opaque: bool,
}

impl Frame {
    /// `pixels` as the whole photo.
    fn of(pixels: &Rgba32F) -> Frame {
        Frame {
            size: (pixels.width, pixels.height),
            at: (0, 0),
            out: None,
            opaque: (pixels.data.par_chunks(BAND))
                .all(|band| band.as_chunks::<4>().0.iter().all(|p| p[3] >= 1.0)),
        }
    }
}

/// The part `[x0, y0, x1, y1]` of a photo of `size` that the stages read to render the output's
/// part `out`, `[x, y, width, height]`, under `params` with the lens's `profile`, each stage
/// widening what the one after it reads by how far it reads around a pixel.
fn reach(
    params: &Params,
    profile: Option<&lens::Profile>,
    size: (u32, u32),
    out: [u32; 4],
) -> [i64; 4] {
    let short = size.0.min(size.1) as f32;
    let grow = |[x0, y0, x1, y1]: [i64; 4], by: i64| [x0 - by, y0 - by, x1 + by, y1 + by];
    let mut rect = geometry::source_of(&params.geometry, size, out);
    if params.detail.sharpens() {
        rect = grow(rect, detail::sharpen_reach(&params.detail, short) + 1);
    }
    if params.detail.denoises() {
        rect = grow(rect, detail::denoise_reach(&params.detail, short) + 1);
    }
    if !params.retouch.is_identity() {
        let placed = lens::placed(&params.retouch, &params.lens, profile, size);
        rect = retouch::reach(&placed, size, rect);
    }
    if !params.lens.is_identity(profile) {
        rect = lens::reach(&params.lens, profile, size, rect);
    }
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    let [x0, y0] = [rect[0].clamp(0, w - 1), rect[1].clamp(0, h - 1)];
    [x0, y0, rect[2].clamp(x0 + 1, w), rect[3].clamp(y0 + 1, h)]
}

/// The size of a `width` × `height` photo shrunk by `scale`, as [`Pipeline::part`] shrinks it.
pub fn scaled_size(width: u32, height: u32, scale: f32) -> (u32, u32) {
    let side = |n: u32| ((n as f32 * scale).round() as u32).clamp(1, n);
    (side(width), side(height))
}

/// The part `[x0, y0, x1, y1]` of `whole` shrunk by `scale`, in the shrunk photo's pixels.
fn cut(whole: &Rgba32F, scale: f32, [x0, y0, x1, y1]: [i64; 4]) -> Result<Rgba32F> {
    let source = |v: i64, round: fn(f32) -> f32, n: u32| (round(v as f32 / scale) as u32).min(n);
    let (sx0, sy0) = (
        source(x0, f32::floor, whole.width - 1),
        source(y0, f32::floor, whole.height - 1),
    );
    let (sx1, sy1) = (
        source(x1, f32::ceil, whole.width).max(sx0 + 1),
        source(y1, f32::ceil, whole.height).max(sy0 + 1),
    );
    let row = 4 * whole.width as usize;
    let data = (sy0..sy1)
        .flat_map(|y| {
            let start = y as usize * row + 4 * sx0 as usize;
            &whole.data[start..start + 4 * (sx1 - sx0) as usize]
        })
        .copied()
        .collect();
    let part = Rgba32F {
        width: sx1 - sx0,
        height: sy1 - sy0,
        data,
    };
    let size = ((x1 - x0) as u32, (y1 - y0) as u32);
    if size == (part.width, part.height) {
        return Ok(part);
    }
    let alpha = part.data.as_chunks::<4>().0.iter().any(|p| p[3] < 1.0);
    decode::resized(part, size.0, size.1, alpha)
}

/// The values one rayon task works on, a whole number of RGBA pixels.
const BAND: usize = 4 * 16 * 1024;

/// `pixel` applied to the RGB of every pixel of `src` into `dst`, or of `dst` in place, alpha
/// passed on, in bands on rayon.
///
/// Each band works with its own copy of `pixel`, which no write to `dst` can change. The compiler
/// then keeps its matrices and tables at hand, where with a shared one it read them again after
/// every pixel's write, which made the colour stage three times as slow.
fn map(src: Option<&[f32]>, dst: &mut [f32], pixel: impl Fn([f32; 3]) -> [f32; 3] + Sync + Clone) {
    match src {
        Some(src) => dst
            .par_chunks_mut(BAND)
            .zip(src.par_chunks(BAND))
            .for_each(|(dst, src)| {
                let pixel = pixel.clone();
                for (out, px) in dst
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(src.as_chunks::<4>().0)
                {
                    let [r, g, b] = pixel([px[0], px[1], px[2]]);
                    *out = [r, g, b, px[3]];
                }
            }),
        None => dst.par_chunks_mut(BAND).for_each(|dst| {
            let pixel = pixel.clone();
            for out in dst.as_chunks_mut::<4>().0 {
                let [r, g, b] = pixel([out[0], out[1], out[2]]);
                *out = [r, g, b, out[3]];
            }
        }),
    }
}

/// The photo at `source` decoded whole, or a RAW developed, and rendered with `params` by
/// [`apply`], as a save or a print does, with what its file carries beside the pixels. Lens
/// correction looks its profile up by the camera and lens the source's EXIF names.
pub(crate) fn render(source: &Path, params: &Params) -> Result<Decoded> {
    let mut decoded = decode::decode(source)?;
    let raw = Kind::of(source) == Some(Kind::Raw);
    let lens = match params.lens.enabled {
        true => LensInfo {
            raw,
            distance_m: decoded.subject_distance(),
            ..LensInfo::from(&crate::exif::read(source)?)
        },
        false => LensInfo::default(),
    };
    let grey = params.lens.enabled && is_grey(&decoded.pixels);
    apply(&mut decoded.pixels, &params.rendered(raw, grey), &lens);
    Ok(decoded)
}

/// Read LensFun's database, which the first lens lookup of a session waits for otherwise, as an
/// editor's first render does to say whether the photo has a profile.
pub fn read_lens_database() {
    lens::database();
}

/// `params` rendered onto `pixels` in place, keeping no stage's output, as a save does. The
/// geometry gives `pixels` the size of its crop, and `lens` names the lens it was taken with.
fn apply(pixels: &mut Rgba32F, params: &Params, lens: &LensInfo) {
    let profile = params.lens.enabled.then(|| lens::find(lens)).flatten();
    let mut planes = detail::Planes::default();
    // Only geometry, the last, changes the size, and an opaque photo stays opaque throughout.
    let frame = Frame::of(pixels);
    for stage in STAGES {
        if !stage.is_identity(params, profile.as_ref(), &frame) {
            stage.run(params, profile.as_ref(), &frame, None, pixels, &mut planes);
        }
        // Let go of the detail stages' planes before geometry holds the photo twice.
        if stage == Stage::Sharpen {
            planes = detail::Planes::default();
        }
    }
}

/// The stages over one photo, or over the part of it a zoom past the preview shows, each one's
/// output kept for the next render.
pub struct Pipeline {
    input: Rgba32F,
    /// Where `input` lies in its photo, and the part of the output rendered.
    frame: Frame,
    /// The scale of a part's photo, which a part with another needs anew.
    scale: f32,
    /// Whether `input` is a RAW's development, whose display roll-off starts a full depth down.
    raw: bool,
    /// Whether the whole photo, of which `input` may be a part, has no colour.
    grey: bool,
    lens: LensInfo,
    /// `lens`'s profile, looked up the first time lens correction is on.
    profile: OnceLock<Option<lens::Profile>>,
    /// What `outputs` were rendered with, `None` before the first render.
    params: Option<Params>,
    /// Each stage's output, `None` for a stage at its identity, which passes its input on.
    outputs: [Option<Rgba32F>; STAGES.len()],
    /// The retouching's output before the last change of the spots alone, which tells what of the
    /// photo that change reached.
    retouched: Option<Rgba32F>,
    /// The detail stages' planes and what they kept of their last run, for the next render.
    planes: detail::Planes,
    /// The stages each render ran, for the cache's test.
    #[cfg(test)]
    runs: Vec<Stage>,
}

impl Pipeline {
    /// A pipeline over `input`, the screen-sized preview or the whole photo.
    pub fn new(input: Rgba32F) -> Pipeline {
        let grey = is_grey(&input);
        Pipeline::over(input, grey)
    }

    fn over(input: Rgba32F, grey: bool) -> Pipeline {
        Pipeline {
            frame: Frame::of(&input),
            scale: 1.0,
            grey,
            input,
            raw: false,
            lens: LensInfo::default(),
            profile: OnceLock::new(),
            params: None,
            outputs: Default::default(),
            retouched: None,
            planes: detail::Planes::keeping(),
            #[cfg(test)]
            runs: Vec::new(),
        }
    }

    /// The pipeline over a RAW's development where `raw` says, whose display roll-off starts a
    /// full depth down.
    pub fn with_raw(self, raw: bool) -> Pipeline {
        Pipeline {
            raw,
            lens: LensInfo { raw, ..self.lens },
            params: None,
            ..self
        }
    }

    /// The pipeline with the lens the photo was taken with, which lens correction looks up.
    pub fn with_lens(self, lens: LensInfo) -> Pipeline {
        Pipeline {
            lens: LensInfo {
                raw: self.raw,
                ..lens
            },
            profile: OnceLock::new(),
            params: None,
            ..self
        }
    }

    /// A pipeline over the part of `whole`, the photo at full size, that renders `out`, `[x, y,
    /// width, height]` of what `params` make of the photo shrunk by `scale`, as a zoom past the
    /// preview shows the part in view, with the `profile` the preview's pipeline found and whether
    /// `whole` [has no colour](is_grey), found once for all its parts. Its input is what the
    /// stages read for that part, shrunk alike, so the part renders as the whole photo would, cut
    /// to `out`.
    pub fn part(
        whole: &Rgba32F,
        grey: bool,
        scale: f32,
        profile: Option<LensProfile>,
        params: &Params,
        out: [u32; 4],
    ) -> Result<Pipeline> {
        let size = scaled_size(whole.width, whole.height, scale);
        let rect = reach(params, profile.as_ref(), size, out);
        let input = cut(whole, scale, rect)?;
        let mut pipeline = Pipeline::over(input, grey);
        let _ = pipeline.profile.set(profile);
        pipeline.frame = Frame {
            size,
            at: (rect[0] as u32, rect[1] as u32),
            out: Some(out),
            ..pipeline.frame
        };
        pipeline.scale = scale;
        Ok(pipeline)
    }

    /// Whether this pipeline, made by [`Self::part`], renders `out` at `scale` under `params`
    /// from what its input holds, so a slider's move keeps its stages' outputs where a pan or
    /// a zoom needs a new part.
    pub fn covers(&self, scale: f32, params: &Params, out: [u32; 4]) -> bool {
        if self.scale != scale || self.frame.out != Some(out) {
            return false;
        }
        let profile = match params.lens.enabled {
            true => self.profile.get_or_init(|| lens::find(&self.lens)).as_ref(),
            false => self.profile.get().and_then(Option::as_ref),
        };
        let [x0, y0, x1, y1] = reach(params, profile, self.frame.size, out);
        let (ax, ay) = (i64::from(self.frame.at.0), i64::from(self.frame.at.1));
        let (w, h) = (i64::from(self.input.width), i64::from(self.input.height));
        x0 >= ax && y0 >= ay && x1 <= ax + w && y1 <= ay + h
    }

    /// The lens profile LensFun holds for the photo, `None` where it holds none, in which case lens
    /// correction does nothing. The first call reads LensFun's database.
    pub fn lens_profile(&self) -> Option<&LensProfile> {
        let profile = self.profile.get_or_init(|| lens::find(&self.lens));
        profile.as_ref()
    }

    /// The photo before any stage, which the timing test starts each stage from.
    #[cfg(test)]
    fn input(&self) -> &Rgba32F {
        &self.input
    }

    /// The photo with `params` applied, re-running only the stages from the first one whose
    /// adjustments changed since the last render.
    pub fn render(&mut self, params: &Params) -> &Rgba32F {
        let params = &*params.rendered(self.raw, self.grey);
        // Looked up once lens correction is on, and known from then on.
        let profile = match params.lens.enabled {
            true => self.profile.get_or_init(|| lens::find(&self.lens)).as_ref(),
            false => self.profile.get().and_then(Option::as_ref),
        };
        let first = match &self.params {
            Some(last) => STAGES
                .iter()
                .position(|s| !s.same(last, params, profile))
                .unwrap_or(STAGES.len()),
            None => 0,
        };
        // Where the spots alone changed, as while one is dragged, the stages by pixel take only the
        // rows that came out of the retouching otherwise, up to the first stage that reads a
        // pixel's neighbours. Those are the values `changed`, all of them where it is `None`.
        let spots_alone = STAGES.get(first) == Some(&Stage::Retouch)
            && (self.params.as_ref()).is_some_and(|last| {
                let mut after = STAGES[first + 1..].iter();
                after.all(|stage| stage.same(last, params, profile))
            });
        let mut changed = None;
        for (i, stage) in STAGES.iter().enumerate().skip(first) {
            let identity = stage.is_identity(params, profile, &self.frame);
            // A stage's input changed where one before it ran again, and what the stage kept of
            // its last run goes then, as it does while the stage does nothing.
            if i > first || identity {
                self.planes.forget(*stage);
            }
            if identity {
                self.outputs[i] = None;
                continue;
            }
            let (before, rest) = self.outputs.split_at_mut(i);
            let src = before.iter().rev().flatten().next().unwrap_or(&self.input);
            if spots_alone && i == first {
                std::mem::swap(&mut rest[0], &mut self.retouched);
            }
            let dst = rest[0].get_or_insert_with(|| Rgba32F {
                data: vec![0.0; src.data.len()],
                ..*src
            });
            changed = changed.filter(|_| stage.is_by_pixel());
            match changed.clone() {
                Some(rows) => {
                    let src = &src.data[Range::clone(&rows)];
                    stage.run_by_pixel(params, Some(src), &mut dst.data[rows]);
                }
                None => stage.run(
                    params,
                    profile,
                    &self.frame,
                    Some(src),
                    dst,
                    &mut self.planes,
                ),
            }
            if spots_alone && i == first {
                let last = self.retouched.as_ref().unwrap_or(src);
                changed = Some(changed_rows(last, dst));
            }
            #[cfg(test)]
            self.runs.push(*stage);
        }
        self.params = Some(params.clone());
        self.outputs
            .iter()
            .rev()
            .flatten()
            .next()
            .unwrap_or(&self.input)
    }
}

/// The values of the rows from the first to the last that `a` and `b`, of one size, differ in.
fn changed_rows(a: &Rgba32F, b: &Rgba32F) -> Range<usize> {
    let row = 4 * a.width as usize;
    let rows = || a.data.par_chunks(row).zip(b.data.par_chunks(row));
    let first = rows().position_first(|(a, b)| a != b);
    let last = rows().position_last(|(a, b)| a != b);
    first
        .zip(last)
        .map_or(0..0, |(first, last)| first * row..(last + 1) * row)
}

/// A function of a value from 0 to 16, sampled at even steps of its square root and read by
/// linear interpolation. Square-root steps space the samples about as the sRGB curve spaces its
/// levels, so a stage that depends on one value pays a lookup per pixel in place of its maths.
#[derive(Clone)]
struct Lut(Vec<f32>);

const LUT_STEPS: usize = 4096;
/// The square root of the largest value sampled.
const LUT_TOP: f32 = 4.0;

impl Lut {
    fn new(f: impl Fn(f32) -> f32) -> Lut {
        Lut((0..=LUT_STEPS)
            .map(|i| {
                let u = i as f32 * LUT_TOP / LUT_STEPS as f32;
                f(u * u)
            })
            .collect())
    }

    /// The sampled function at `x`, `None` outside 0–16, where the caller computes it itself.
    fn get(&self, x: f32) -> Option<f32> {
        if !(0.0..LUT_TOP * LUT_TOP).contains(&x) {
            return None;
        }
        let u = x.sqrt() * (LUT_STEPS as f32 / LUT_TOP);
        let i = (u as usize).min(LUT_STEPS - 1);
        let t = u - i as f32;
        Some(self.0[i] + t * (self.0[i + 1] - self.0[i]))
    }
}

/// A 3×3 matrix, row by row, built in f64 and applied in f32.
pub(crate) type Mat = [[f64; 3]; 3];

pub(crate) fn mul(a: &Mat, b: &Mat) -> Mat {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

pub(crate) fn inverse(m: &Mat) -> Mat {
    let cofactor = |r: usize, c: usize| {
        let (r0, r1, c0, c1) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * cofactor(0, c)).sum();
    // The adjugate is the transposed cofactor matrix.
    std::array::from_fn(|r| std::array::from_fn(|c| cofactor(c, r) / det))
}

pub(crate) fn to_f32(m: &Mat) -> [[f32; 3]; 3] {
    m.map(|row| row.map(|v| v as f32))
}

pub(crate) fn times(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

#[cfg(test)]
mod tests;

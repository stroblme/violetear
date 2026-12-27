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
mod tests {
    use super::*;
    use crate::decode;
    use std::path::Path;

    /// The generated library's Alps photo, a real camera JPEG turned by Orientation 6.
    fn photo() -> Rgba32F {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        decode::decode(&path).unwrap().pixels
    }

    /// A `width` × `height` photo of `colour(x, y)`, for the stages' tests.
    pub(super) fn paint(width: u32, height: u32, colour: impl Fn(u32, u32) -> [f32; 3]) -> Rgba32F {
        Rgba32F {
            width,
            height,
            data: (0..width * height)
                .flat_map(|i| {
                    let [r, g, b] = colour(i % width, i / width);
                    [r, g, b, 1.0]
                })
                .collect(),
        }
    }

    /// Repeatable noise from −1 to 1.
    pub(super) fn noise(x: u32, y: u32, seed: u32) -> f32 {
        let n = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ seed)
            .wrapping_mul(2_654_435_761);
        (n >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }

    /// Params that set every stage away from its identity.
    fn busy() -> Params {
        let mut p = Params {
            detail: Detail {
                luma_nr: 0.3,
                chroma_nr: 0.5,
                sharpen_amount: 0.4,
                sharpen_threshold: 0.1,
                clarity: 0.2,
                ..Detail::default()
            },
            white_balance: WhiteBalance {
                temperature: 0.3,
                tint: -0.2,
            },
            exposure: 0.5,
            tone: Tone {
                contrast: 0.4,
                highlights: -0.6,
                shadows: 0.5,
                whites: 0.2,
                blacks: -0.3,
            },
            color: Color {
                vibrance: 0.4,
                saturation: 0.1,
                ..Color::default()
            },
            rolloff: 0.5,
            lens: Lens {
                enabled: true,
                manual_vignetting: -0.3,
                ..Lens::default()
            },
            retouch: Retouch {
                spots: vec![heal(0.3)],
                red_eye: vec![Disc {
                    centre: [0.5, 0.5],
                    radius: 0.02,
                }],
                feather: 0.01,
            },
            geometry: Geometry {
                rotate: 1,
                flip_h: true,
                straighten: 2.5,
                perspective: geometry::Perspective {
                    vertical: 0.2,
                    horizontal: -0.1,
                },
                crop: Some(geometry::Crop {
                    x: 0.1,
                    y: 0.1,
                    width: 0.8,
                    height: 0.7,
                }),
                ..Geometry::default()
            },
            ..Params::default()
        };
        p.color.mixer[5] = Band {
            hue: 0.3,
            saturation: -0.2,
            luminance: -0.4,
        };
        p.curves.master = Curve(vec![[0.0, 0.05], [0.5, 0.55], [1.0, 1.0]]);
        p.curves.red = Curve(vec![[0.0, 0.0], [0.4, 0.45], [1.0, 1.0]]);
        p
    }

    /// A heal spot at `x` across, painted from further right.
    fn heal(x: f32) -> Spot {
        Spot {
            kind: SpotKind::Heal,
            dst: Disc {
                centre: [x, 0.4],
                radius: 0.05,
            },
            src: [x + 0.3, 0.4],
        }
    }

    /// A RAW's baseline is no edit: taken over to a rendered photo it leaves the identity, and a
    /// rendered photo's edit taken over to a RAW keeps the RAW's contrast. Its pipeline rolls off
    /// what passes white, where a rendered photo's passes it on to the display unchanged.
    #[test]
    fn a_raw_starts_at_its_baseline() {
        let raw = Params::baseline(Kind::Raw);
        assert_eq!(raw.rebased(Kind::Raw, Kind::Image), Params::default());
        let edit = Params {
            exposure: 0.5,
            ..Params::default()
        };
        let want = Params {
            exposure: 0.5,
            ..raw.clone()
        };
        assert_eq!(edit.rebased(Kind::Image, Kind::Raw), want);
        let bright = Rgba32F {
            width: 1,
            height: 1,
            data: vec![2.0, 2.0, 2.0, 1.0],
        };
        let rendered = Pipeline::new(bright.clone())
            .render(&Params::default())
            .data[0];
        let rolled = (Pipeline::new(bright).with_raw(true))
            .render(&Params::default())
            .data[0];
        assert_eq!(rendered, 2.0);
        assert!((rolled - 0.875).abs() < 1e-6, "{rolled}");
    }

    #[test]
    fn default_params_leave_a_decoded_jpeg_within_one_step_of_its_bytes() {
        let input = photo();
        let before = crate::color::to_srgb8(&input);
        let mut pipeline = Pipeline::new(input);
        let after = crate::color::to_srgb8(pipeline.render(&Params::default()));
        assert!(before.iter().zip(&after).all(|(a, b)| a.abs_diff(*b) <= 1));
    }

    /// The skip hides a stage's maths at its defaults, so each is run there by force, since a
    /// stage that is not the identity would change the photo the moment its slider is touched.
    #[test]
    fn every_stage_run_at_its_defaults_is_the_identity() {
        let input = photo();
        let mut out = input.clone();
        for stage in STAGES {
            stage.run(
                &Params::default(),
                None,
                &Frame::of(&input),
                Some(&input),
                &mut out,
                &mut detail::Planes::default(),
            );
            for (o, i) in out.data.iter().zip(&input.data) {
                assert!(
                    (o - i).abs() <= 1e-5 + 1e-5 * i.abs(),
                    "{stage:?}: {o} for {i}"
                );
            }
        }
    }

    /// A photo without colour comes out with red, green and blue equal in every pixel, whether it
    /// was taken out of it or never there, in a preview, a part and what a save writes.
    #[test]
    fn a_photo_without_colour_comes_out_grey() {
        let grey = |bytes: &[u8]| {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == p[1] && p[1] == p[2])
        };
        let grey16 = |v: &[u16]| {
            v.as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == p[1] && p[1] == p[2])
        };
        let colourful = paint(320, 200, |x, y| {
            let (x, y) = (x as f32 / 319.0, y as f32 / 199.0);
            [
                x * x,
                y * y * 0.9 + 0.01 * noise(x.to_bits(), 3, 1),
                0.7 * x * (1.0 - y),
            ]
        });
        // Every 8-bit level of a grey JPEG as the decoder hands it out.
        let levels = image::RgbImage::from_fn(256, 8, |x, _| image::Rgb([x as u8; 3]));
        let levels = Rgba32F {
            width: 256,
            height: 8,
            data: crate::color::to_linear(&levels.into(), &mut None),
        };
        let mut black_and_white = Params::default();
        black_and_white.color.saturation = -1.0;
        black_and_white.tone.contrast = 0.15;
        let graded = Params {
            exposure: 0.37,
            detail: busy().detail,
            tone: busy().tone,
            color: Color {
                vibrance: 1.0,
                saturation: 1.0,
                ..Color::default()
            },
            rolloff: 0.4,
            geometry: Geometry {
                straighten: 1.5,
                ..Geometry::default()
            },
            ..Params::default()
        };
        for (name, input, params) in [
            ("taken out", &colourful, &black_and_white),
            ("never there", &levels, &graded),
        ] {
            let mut pipeline = Pipeline::new(input.clone());
            let shown = pipeline.render(params).clone();
            assert!(grey(&crate::color::to_srgb8(&shown)), "a preview, {name}");
            let out = [20, 2, 100, 4];
            let mut part = Pipeline::part(input, is_grey(input), 1.0, None, params, out).unwrap();
            assert!(
                grey(&crate::color::to_srgb8(part.render(params))),
                "a part, {name}"
            );
            let mut saved = input.clone();
            apply(&mut saved, params, &LensInfo::default());
            assert!(
                grey(&crate::color::Space::srgb().rgba8(&saved)),
                "an 8-bit save, {name}"
            );
            assert!(
                grey16(&crate::color::Space::srgb().rgba16(&saved)),
                "a 16-bit save, {name}"
            );
        }
    }

    #[test]
    fn plus_one_ev_doubles_linear_values_below_the_rolloff() {
        let input = Rgba32F {
            width: 3,
            height: 1,
            data: vec![0.1, 0.2, 0.3, 1.0, 0.05, 0.3, 0.1, 1.0, 0.5, 0.6, 0.7, 1.0],
        };
        let params = Params {
            exposure: 1.0,
            rolloff: 0.4,
            ..Params::default()
        };
        let out = Pipeline::new(input.clone()).render(&params).data.clone();
        // The knee sits at 0.8, so the first two pixels stay under it and the third rolls off.
        for c in (0..8).filter(|c| c % 4 != 3) {
            assert!(
                (out[c] - 2.0 * input.data[c]).abs() < 1e-6,
                "{c}: {}",
                out[c]
            );
        }
        assert!(out[8..11].iter().all(|&v| v < 1.0) && out[10] > out[9]);
    }

    #[test]
    fn a_change_reruns_only_the_stages_from_the_first_it_touches() {
        let mut pipeline = Pipeline::new(photo());
        let mut params = Params::default();
        pipeline.render(&params);
        assert_eq!(pipeline.runs, []);

        params.tone.contrast = 0.3;
        params.curves.master = Curve(vec![[0.0, 0.1], [1.0, 1.0]]);
        pipeline.render(&params);
        assert_eq!(pipeline.runs, [Stage::Tone, Stage::Curve]);

        pipeline.runs.clear();
        params.rolloff = 0.5;
        pipeline.render(&params);
        assert_eq!(pipeline.runs, [Stage::Display]);

        pipeline.runs.clear();
        params.curves.red = Curve(vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]]);
        let changed = pipeline.render(&params).clone();
        assert_eq!(pipeline.runs, [Stage::Curve, Stage::Display]);

        // Color stays at its identity and is skipped.
        pipeline.runs.clear();
        params.exposure = 0.5;
        pipeline.render(&params);
        assert_eq!(
            pipeline.runs,
            [Stage::Scene, Stage::Tone, Stage::Curve, Stage::Display]
        );

        // Back where it was, the result is the earlier one, as a fresh pipeline renders it.
        params.exposure = 0.0;
        let back = pipeline.render(&params).clone();
        assert_eq!(back, changed);
        assert_eq!(Pipeline::new(photo()).render(&params), &back);

        pipeline.runs.clear();
        pipeline.render(&params);
        assert_eq!(pipeline.runs, []);

        // Geometry comes last, so a straighten or a crop re-runs it alone.
        params.geometry.straighten = 1.5;
        pipeline.render(&params);
        params.geometry.crop = Some(geometry::Crop {
            x: 0.2,
            y: 0.2,
            width: 0.5,
            height: 0.5,
        });
        pipeline.render(&params);
        assert_eq!(pipeline.runs, [Stage::Geometry, Stage::Geometry]);

        // A spot sits on the source, so it re-runs every stage not at its identity.
        pipeline.runs.clear();
        params.retouch.spots.push(heal(0.3));
        pipeline.render(&params);
        assert_eq!(
            pipeline.runs,
            [
                Stage::Retouch,
                Stage::Tone,
                Stage::Curve,
                Stage::Display,
                Stage::Geometry
            ]
        );

        // A sharpening radius without an amount does nothing, and an amount re-runs sharpening
        // and what follows it.
        pipeline.runs.clear();
        params.detail.sharpen_radius = 0.001;
        pipeline.render(&params);
        params.detail.sharpen_amount = 0.5;
        pipeline.render(&params);
        assert_eq!(
            pipeline.runs,
            [Stage::Sharpen, Stage::Display, Stage::Geometry]
        );

        // Noise reduction sits right after retouching, so it re-runs all but that.
        pipeline.runs.clear();
        params.detail.luma_nr = 0.4;
        pipeline.render(&params);
        assert_eq!(
            pipeline.runs,
            [
                Stage::Denoise,
                Stage::Tone,
                Stage::Curve,
                Stage::Sharpen,
                Stage::Display,
                Stage::Geometry
            ]
        );

        // Without a lens profile, turning lens correction on leaves the photo as it was.
        pipeline.runs.clear();
        let before = pipeline.render(&params).clone();
        params.lens.enabled = true;
        assert_eq!(pipeline.render(&params), &before);
        assert_eq!(pipeline.runs, []);
        assert!(pipeline.lens_profile().is_none());

        // The manual vignetting needs no profile, and comes first.
        params.lens.manual_vignetting = 0.2;
        pipeline.render(&params);
        assert_eq!(
            pipeline.runs,
            [
                Stage::Lens,
                Stage::Retouch,
                Stage::Denoise,
                Stage::Tone,
                Stage::Curve,
                Stage::Sharpen,
                Stage::Display,
                Stage::Geometry
            ]
        );
    }

    /// The detail stages' planes still hold the last run's values, which no run may read.
    #[test]
    fn a_pipeline_rendering_again_matches_a_fresh_one() {
        let input = paint(120, 80, |x, y| {
            [0.3 + 0.1 * noise(x, y, 1), 0.4, 0.2 + 0.1 * noise(x, y, 2)]
        });
        let mut pipeline = Pipeline::new(input.clone());
        let mut params = busy();
        let moves: [fn(&mut Params); 12] = [
            |p| p.detail.sharpen_radius = 0.01,
            |p| p.detail.sharpen_amount = 0.8,
            |p| p.detail.clarity = -0.5,
            |p| p.detail.chroma_nr = 0.2,
            |p| p.detail.luma_nr = 0.8,
            |p| p.detail.chroma_nr = 0.0,
            |p| p.detail.clarity = 0.0,
            |p| p.detail.chroma_nr = 0.9,
            // Before sharpening, and before noise reduction.
            |p| p.exposure = 0.9,
            |p| p.lens.manual_vignetting = 0.4,
            |p| p.detail.clarity = 0.3,
            |p| p.detail.luma_nr = 0.0,
        ];
        for change in moves {
            change(&mut params);
            let fresh = Pipeline::new(input.clone()).render(&params).clone();
            assert_eq!(pipeline.render(&params), &fresh);
        }
    }

    /// A spot that comes, moves, grows or goes re-runs the stages by pixel on the rows it changed
    /// alone, which leaves the photo as a fresh render has it, with a stage that reads a pixel's
    /// neighbours among them or not.
    #[test]
    fn a_moved_spot_renders_as_a_fresh_pipeline_does() {
        let input = paint(120, 80, |x, y| {
            [0.3 + 0.1 * noise(x, y, 1), 0.4, 0.2 + 0.1 * noise(x, y, 2)]
        });
        for detail in [Detail::default(), busy().detail] {
            let mut params = Params {
                detail,
                retouch: Retouch::default(),
                ..busy()
            };
            let mut pipeline = Pipeline::new(input.clone());
            pipeline.render(&params);
            let moves: [fn(&mut Vec<Spot>); 6] = [
                |spots| spots.push(heal(0.3)),
                |spots| spots[0].dst.centre = [0.4, 0.7],
                |spots| spots.push(heal(0.1)),
                |spots| spots[1].dst.radius = 0.1,
                |spots| {
                    spots.remove(0);
                },
                |spots| spots.clear(),
            ];
            for change in moves {
                change(&mut params.retouch.spots);
                let fresh = Pipeline::new(input.clone()).render(&params).clone();
                assert_eq!(pipeline.render(&params), &fresh);
            }
        }
    }

    /// A save renders in place, the photo's own buffer holding noise reduction's planes and a
    /// crop alone moving its rows, to what a pipeline renders from each stage's input into its
    /// output, opaque or not.
    #[test]
    fn a_save_in_place_renders_as_a_pipeline_does() {
        let opaque = paint(240, 160, |x, y| {
            [0.3 + 0.1 * noise(x, y, 1), x as f32 / 240.0, 0.4]
        });
        let mut clear = opaque.clone();
        for (i, px) in clear.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[3] = (i % 7) as f32 / 6.0;
        }
        let canon = lens::tests::canon();
        let mut every = busy();
        every.lens.enabled = true;
        let cropped = Params {
            detail: every.detail,
            geometry: Geometry {
                crop: every.geometry.crop,
                ..Geometry::default()
            },
            ..Params::default()
        };
        for input in [&opaque, &clear] {
            for params in [&every, &cropped] {
                let mut pixels = input.clone();
                apply(&mut pixels, params, &canon);
                let mut pipeline = Pipeline::new(input.clone()).with_lens(canon.clone());
                let want = pipeline.render(params);
                assert_eq!((pixels.width, pixels.height), (want.width, want.height));
                // The colour filter sums its scales up in another order on a save.
                for (got, want) in pixels.data.iter().zip(&want.data) {
                    assert!((got - want).abs() < 1e-5, "{got} against {want}");
                }
            }
        }
    }

    /// A resampling keeps the colour of a shape on a transparent ground up to its very edge,
    /// whatever the pixels that show nothing hold.
    #[test]
    fn a_transparent_ground_leaves_no_fringe() {
        let ink = [0.8, 0.3, 0.1];
        let mut input = paint(300, 200, |_, _| ink);
        for (i, px) in input.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = ((i % 300) as f32 - 60.0, (i / 300) as f32 - 50.0);
            // A soft edge of two pixels, black where nothing shows.
            let alpha = (40.0 - x.hypot(y)).clamp(0.0, 2.0) / 2.0;
            let [r, g, b] = if alpha > 0.0 { ink } else { [0.0; 3] };
            *px = [r, g, b, alpha];
        }
        let canon = lens::tests::canon();
        let lens = |tca| Params {
            lens: Lens {
                enabled: true,
                vignetting: false,
                tca,
                ..Lens::default()
            },
            ..Params::default()
        };
        let straightened = Params {
            geometry: Geometry {
                straighten: 3.0,
                ..Geometry::default()
            },
            ..Params::default()
        };
        for (name, params) in [
            ("lens", lens(false)),
            ("lens with TCA", lens(true)),
            ("straighten", straightened),
        ] {
            let mut pipeline = Pipeline::new(input.clone()).with_lens(canon.clone());
            let out = pipeline.render(&params);
            let mut soft = 0;
            for px in out.data.as_chunks::<4>().0.iter().filter(|p| p[3] > 0.01) {
                soft += i32::from(px[3] < 0.99);
                for c in 0..3 {
                    assert!((px[c] - ink[c]).abs() < 1e-3, "{name}: {px:?}");
                }
            }
            assert!(
                soft > 200,
                "{name}: the edge stays soft, {soft} pixels of it"
            );
        }
    }

    /// Every 8-bit level of grey counts as none in sRGB and the wide spaces, whatever their
    /// profiles' rounding makes of it, and one level of difference as a colour.
    #[test]
    fn a_colour_profile_leaves_a_grey_photo_grey() {
        use moxcms::ColorProfile;
        for profile in [
            ColorProfile::new_srgb(),
            ColorProfile::new_adobe_rgb(),
            ColorProfile::new_display_p3(),
            ColorProfile::new_pro_photo_rgb(),
        ] {
            let read = |blue: u8| {
                let levels = image::RgbImage::from_fn(255, 1, |x, _| {
                    image::Rgb([x as u8, x as u8, x as u8 + blue])
                });
                Rgba32F {
                    width: 255,
                    height: 1,
                    data: crate::color::to_linear(
                        &levels.into(),
                        &mut Some(profile.encode().unwrap()),
                    ),
                }
            };
            assert!(is_grey(&read(0)));
            let coloured = |px: &[f32; 4]| {
                !is_grey(&Rgba32F {
                    width: 1,
                    height: 1,
                    data: px.to_vec(),
                })
            };
            let pixels = read(1);
            // A single level of blue on black is as dark as a wide space's rounding.
            let mut lit = pixels.data.as_chunks::<4>().0.iter().skip(2);
            assert_eq!(lit.find(|px| !coloured(px)), None);
        }
    }

    /// A line chart without colour keeps red, green and blue equal under a lens whose profile moves
    /// red and blue, while a grey area of a colour photo has them moved, by the whole photo and by a
    /// part that holds no colour itself.
    #[test]
    fn only_a_photo_without_colour_is_spared_the_tca_correction() {
        let chart = |colour: f32| {
            paint(600, 400, |x, y| {
                let line = f32::from(u8::from((x + y) / 4 % 2 == 0)) * 0.8 + 0.1;
                match x < 40 {
                    true => [line, line, line * colour],
                    false => [line; 3],
                }
            })
        };
        let canon = lens::tests::canon();
        let mut params = Params::default();
        params.lens.enabled = true;
        let fringed = |image: &Rgba32F, from: u32| {
            (image.data.as_chunks::<4>().0.iter().enumerate())
                .filter(|(i, _)| *i as u32 % image.width >= from)
                .filter(|(_, p)| (p[0] - p[1]).abs().max((p[2] - p[1]).abs()) > 1e-3)
                .count()
        };
        let render = |image: Rgba32F| {
            let mut pipeline = Pipeline::new(image).with_lens(canon.clone());
            pipeline.render(&params).clone()
        };
        assert_eq!(fringed(&render(chart(1.0)), 0), 0);
        assert!(fringed(&render(chart(0.5)), 100) > 1000);

        let part = |whole: &Rgba32F| {
            let out = [400, 200, 190, 190];
            let mut part =
                Pipeline::part(whole, is_grey(whole), 1.0, lens::find(&canon), &params, out)
                    .unwrap();
            assert!(is_grey(&part.input), "the part holds no colour itself");
            fringed(part.render(&params), 0)
        };
        assert_eq!(part(&chart(1.0)), 0);
        assert!(part(&chart(0.5)) > 1000);
    }

    /// A part renders as the whole photo does, cut to it, with every stage on, a heal reaching in
    /// from beside it and the lens's distortion and TCA, in the middle of the output and at its
    /// corner.
    #[test]
    fn a_part_renders_as_the_whole_photo_cut_to_it() {
        let input = paint(360, 240, |x, y| {
            let n = noise(x, y, 7);
            [
                0.3 + 0.1 * n,
                0.2 + x as f32 / 900.0,
                0.4 + y as f32 / 600.0,
            ]
        });
        let mut params = busy();
        params.lens.manual_vignetting = 0.0;
        params.retouch.spots.push(Spot {
            kind: SpotKind::Clone,
            dst: Disc {
                centre: [0.45, 0.5],
                radius: 0.04,
            },
            src: [0.8, 0.2],
        });
        let canon = lens::tests::canon();
        check_part(&input, &canon, &params);
        // The lens alone too, whose distortion the margins of the other stages would hide, on a
        // photo large enough for it to move pixels further than the bicubic's taps reach.
        let lens = Params {
            lens: params.lens,
            ..Params::default()
        };
        let large = paint(1500, 1000, |x, y| [noise(x, y, 3), x as f32 / 1500.0, 0.5]);
        check_part(&large, &canon, &lens);
        // A part made while lens correction was off has the profile for when it goes on.
        let (off, all) = (Params::default(), [0, 0, 360, 240]);
        let mut part =
            Pipeline::part(&input, is_grey(&input), 1.0, lens::find(&canon), &off, all).unwrap();
        assert!(part.covers(1.0, &lens, all) && part.render(&lens) != &input);
        // And noise reduction alone, whose boxes clarity's would hide.
        let denoise = Params {
            detail: Detail {
                luma_nr: 0.5,
                chroma_nr: 0.5,
                ..Detail::default()
            },
            ..Params::default()
        };
        check_part(&large, &canon, &denoise);
        // At half size, where the part is cut from the whole decode and shrunk, against the
        // whole photo shrunk first, both by the same whole number of pixels, away from the
        // shrink's edges.
        let ramp = paint(360, 240, |x, y| [x as f32 / 360.0, y as f32 / 240.0, 0.5]);
        let straightened = Params {
            exposure: 0.3,
            geometry: Geometry {
                straighten: 2.0,
                ..Geometry::default()
            },
            ..Params::default()
        };
        let small = decode::resized(ramp.clone(), 180, 120, false).unwrap();
        let whole = Pipeline::new(small).render(&straightened).clone();
        let out = [40, 30, 60, 40];
        let mut part =
            Pipeline::part(&ramp, is_grey(&ramp), 0.5, None, &straightened, out).unwrap();
        let got = part.render(&straightened);
        for row in 3..out[3] - 3 {
            for col in 3..out[2] - 3 {
                let i = ((row * out[2] + col) * 4) as usize;
                let j = (((out[1] + row) * whole.width + out[0] + col) * 4) as usize;
                for c in 0..3 {
                    let (a, b) = (got.data[i + c], whole.data[j + c]);
                    assert!(
                        (a - b).abs() < 2e-3,
                        "half size at {col},{row}: {a} for {b}"
                    );
                }
            }
        }
    }

    fn check_part(input: &Rgba32F, canon: &LensInfo, params: &Params) {
        let mut whole = Pipeline::new(input.clone()).with_lens(canon.clone());
        let rendered = whole.render(params).clone();
        let (fw, fh) = (rendered.width, rendered.height);
        for out in [[fw / 4, fh / 3, fw / 3, fh / 4], [0, 0, fw / 2, fh / 3]] {
            let mut part =
                Pipeline::part(input, is_grey(input), 1.0, lens::find(canon), params, out).unwrap();
            assert!(part.covers(1.0, params, out) && !part.covers(0.5, params, out));
            let got = part.render(params);
            let [x, y, w, h] = out;
            assert_eq!((got.width, got.height), (w, h));
            for row in 0..h {
                for col in 0..w {
                    let i = ((row * w + col) * 4) as usize;
                    let j = (((y + row) * fw + x + col) * 4) as usize;
                    for c in 0..4 {
                        let (a, b) = (got.data[i + c], rendered.data[j + c]);
                        assert!((a - b).abs() < 1e-3, "{out:?} at {col},{row}: {a} for {b}");
                    }
                }
            }
        }
    }

    /// A dark dot near a corner, which lens correction moves by more than its size, stays under the
    /// spot that hides it whatever the lens corrects, in a preview, a part and a save.
    #[test]
    fn a_spot_stays_on_its_content_as_lens_correction_goes_on() {
        let photo = paint(1200, 800, |x, y| {
            let dot = (x as f32 - 96.0).hypot(y as f32 - 80.0) < 4.0;
            [if dot { 0.0 } else { 0.5 }; 3]
        });
        let canon = lens::tests::canon();
        let dots = |image: &Rgba32F| image.data.iter().filter(|v| **v < 0.4).count();
        for distortion in [false, true] {
            let mut params = Params::default();
            params.lens.enabled = true;
            params.lens.distortion = distortion;
            let mut preview = Pipeline::new(photo.clone()).with_lens(canon.clone());
            assert!(dots(preview.render(&params)) > 0, "the dot is in view");
            params.retouch.spots.push(Spot {
                kind: SpotKind::Clone,
                dst: Disc {
                    centre: [96.5 / 1200.0, 80.5 / 800.0],
                    radius: 7.0 / 800.0,
                },
                src: [0.2, 0.1],
            });
            assert_eq!(dots(preview.render(&params)), 0);
            let (profile, out) = (lens::find(&canon), [0, 0, 300, 200]);
            let mut part =
                Pipeline::part(&photo, is_grey(&photo), 1.0, profile, &params, out).unwrap();
            assert_eq!(dots(part.render(&params)), 0);
            let mut saved = photo.clone();
            apply(&mut saved, &params, &canon);
            assert_eq!(dots(&saved), 0);
        }
    }

    /// A preview shrunk with Lanczos3 holds negatives and values above 1 at hard edges.
    #[test]
    fn values_outside_zero_to_one_stay_finite_through_every_stage() {
        let input = Rgba32F {
            width: 4,
            height: 1,
            data: vec![
                -0.02, 0.1, 0.3, 1.0, 1.4, 0.9, -0.01, 1.0, 0.0, 0.0, 0.0, 1.0, 20.0, 30.0, 25.0,
                1.0,
            ],
        };
        let out = Pipeline::new(input).render(&busy()).clone();
        assert!(out.data.iter().all(|v| v.is_finite()), "{:?}", out.data);
    }

    #[test]
    fn params_round_trip_through_toml() {
        let params = busy();
        let text = toml::to_string(&params).unwrap();
        assert_eq!(toml::from_str::<Params>(&text).unwrap(), params);
        // An older preset that lacks fields reads with their defaults.
        let old: Params = toml::from_str("exposure = 1.5\n[tone]\nshadows = 0.2\n").unwrap();
        assert_eq!(old.exposure, 1.5);
        assert_eq!(old.tone.shadows, 0.2);
        assert_eq!(old.curves, Curves::default());
    }

    /// The engine's timings on a synthetic photo, run on the P-cores of a release build:
    /// `nice -n 10 taskset -c 0-7 cargo test --release -p colibri-core -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, run by hand"]
    fn timings() {
        use std::time::Instant;
        let synthetic = |width: u32, height: u32| Rgba32F {
            width,
            height,
            data: (0..width * height)
                .flat_map(|i| {
                    let (x, y) = ((i % width) as f32 / width as f32, (i / width) as f32);
                    let n = ((i.wrapping_mul(2_654_435_761)) >> 24) as f32 / 2550.0;
                    [
                        x * x + n,
                        (y / height as f32) * 0.8 + n,
                        0.5 * x + 0.2 + n,
                        1.0,
                    ]
                })
                .collect(),
        };
        let median = |mut runs: Vec<f64>| {
            runs.sort_by(f64::total_cmp);
            runs[runs.len() / 2]
        };
        let ms = |start: Instant| start.elapsed().as_secs_f64() * 1e3;

        let mut pipeline = Pipeline::new(synthetic(2048, 1365));
        // Without retouching, detail or geometry, so the colour sliders time only their own
        // stages.
        let mut params = Params {
            lens: Lens::default(),
            retouch: Retouch::default(),
            detail: Detail::default(),
            geometry: Geometry::default(),
            ..busy()
        };
        pipeline.render(&params);
        let mut slider = |name: &str, change: &dyn Fn(&mut Params, f32)| {
            let runs = (0..9)
                .map(|i| {
                    change(&mut params, i as f32 / 20.0);
                    let start = Instant::now();
                    pipeline.render(&params);
                    ms(start)
                })
                .collect();
            println!("bench preview-2048 {name} {:.1} ms", median(runs));
        };
        slider("rolloff", &|p, v| p.rolloff = 0.3 + v);
        slider("curve", &|p, v| {
            p.curves.blue = Curve(vec![[0.0, v], [1.0, 1.0]])
        });
        slider("hsl", &|p, v| p.color.mixer[2].hue = v);
        slider("tone", &|p, v| p.tone.shadows = v);
        slider("white-balance", &|p, v| p.white_balance.tint = v);
        slider("straighten", &|p, v| p.geometry.straighten = 1.0 + v);
        slider("perspective", &|p, v| {
            p.geometry.perspective.vertical = 0.2 + v
        });
        slider("crop-on-warp", &|p, v| {
            p.geometry.crop = Some(geometry::Crop {
                x: v / 4.0,
                y: 0.1,
                width: 0.7,
                height: 0.7,
            })
        });
        slider("rolloff-on-warp", &|p, v| p.rolloff = 0.3 + v);
        slider("heal-spot", &|p, v| p.retouch.spots = vec![heal(0.1 + v)]);
        let shown = pipeline.render(&params).clone();
        let start = Instant::now();
        let bytes = crate::color::to_srgb8(&shown);
        println!("bench preview-2048 to_srgb8 {:.1} ms", ms(start));
        let start = Instant::now();
        Histogram::from_srgb8(&bytes);
        println!("bench preview-2048 histogram {:.1} ms", ms(start));
        let mut source = pipeline.input().clone();
        let start = Instant::now();
        retouch::apply(&params.retouch, &Frame::of(&source), &mut source);
        println!("bench preview-2048 heal-spot stage {:.1} ms", ms(start));
        // The largest spot the loupe draws, as it is dragged and on its own.
        let largest = |x: f32| Retouch {
            spots: vec![Spot {
                dst: Disc {
                    centre: [x, 0.4],
                    radius: 0.25,
                },
                ..heal(x)
            }],
            feather: 0.01,
            ..Retouch::default()
        };
        params.geometry = Geometry::default();
        pipeline.render(&params);
        let runs = (0..9)
            .map(|i| {
                params.retouch = largest(0.3 + i as f32 / 100.0);
                let start = Instant::now();
                pipeline.render(&params);
                ms(start)
            })
            .collect();
        println!(
            "bench preview-2048 largest heal-spot {:.1} ms",
            median(runs)
        );
        for (name, photo) in [
            ("preview-2048", &mut source),
            ("full-24mp", &mut synthetic(6000, 4000)),
        ] {
            let frame = Frame::of(photo);
            let start = Instant::now();
            (0..5).for_each(|i| retouch::apply(&largest(0.3 + i as f32 / 100.0), &frame, photo));
            println!(
                "bench {name} largest heal-spot alone {:.1} ms",
                ms(start) / 5.0
            );
        }
        // Each stage alone, lens correction through the RF 24-105's profile.
        let canon = lens::tests::canon();
        let profile = lens::find(&canon);
        let input = pipeline.input().clone();
        let (frame, mut out) = (Frame::of(&input), input.clone());
        let mut planes = detail::Planes::default();
        let mut stage = |name: &str, stage: Stage, params: &Params| {
            let runs = (0..9)
                .map(|_| {
                    let start = Instant::now();
                    stage.run(
                        params,
                        profile.as_ref(),
                        &frame,
                        Some(&input),
                        &mut out,
                        &mut planes,
                    );
                    ms(start)
                })
                .collect();
            println!("bench preview-2048 {name} stage {:.1} ms", median(runs));
        };
        stage("color", Stage::Color, &params);
        params.color.mixer = Default::default();
        stage("color without mixer", Stage::Color, &params);
        let corrected = Lens {
            enabled: true,
            ..Lens::default()
        };
        let detail = Params {
            lens: corrected,
            detail: busy().detail,
            ..Params::default()
        };
        stage("denoise", Stage::Denoise, &detail);
        stage("sharpen and clarity", Stage::Sharpen, &detail);
        stage("lens", Stage::Lens, &detail);

        // The detail and lens sliders each on their own, over the colour stages of `busy`
        // without retouching or geometry.
        let without = Params {
            lens: Lens::default(),
            detail: Detail::default(),
            ..busy()
        };
        let base = Params {
            retouch: Retouch::default(),
            geometry: Geometry::default(),
            ..without.clone()
        };
        let mut pipeline = Pipeline::new(synthetic(2048, 1365)).with_lens(canon.clone());
        pipeline.lens_profile();
        type Slider = (&'static str, fn(&mut Params, f32));
        let sliders: [Slider; 5] = [
            ("luma-nr", |p, v| p.detail.luma_nr = 0.3 + v),
            ("chroma-nr", |p, v| p.detail.chroma_nr = 0.3 + v),
            ("sharpen", |p, v| p.detail.sharpen_amount = 0.3 + v),
            ("clarity", |p, v| p.detail.clarity = 0.1 + v),
            ("lens", |p, v| {
                p.lens = Lens {
                    enabled: true,
                    manual_vignetting: v,
                    ..Lens::default()
                }
            }),
        ];
        for (name, change) in sliders {
            let mut params = base.clone();
            pipeline.render(&params);
            let runs = (0..9)
                .map(|i| {
                    change(&mut params, i as f32 / 20.0);
                    let start = Instant::now();
                    pipeline.render(&params);
                    ms(start)
                })
                .collect();
            println!("bench preview-2048 {name} {:.1} ms", median(runs));
        }

        let full = synthetic(6000, 4000);
        let everything = Params {
            lens: corrected,
            ..busy()
        };
        for (name, params, lens) in [
            ("all stages", &without, LensInfo::default()),
            ("with lens and detail", &everything, canon.clone()),
        ] {
            let mut pixels = full.clone();
            let start = Instant::now();
            apply(&mut pixels, params, &lens);
            println!("bench full-24mp {name} in place {:.0} ms", ms(start));
        }

        // The part a 1400 × 900 view shows at 1:1, as a zoom past the preview renders it: made
        // and first rendered, and rendered again as exposure moves, which keeps the stages
        // before it.
        for (name, params) in [("colour", &without), ("lens and detail", &everything)] {
            let out = [2000, 1300, 1400, 900];
            let start = Instant::now();
            let mut part =
                Pipeline::part(&full, is_grey(&full), 1.0, lens::find(&canon), params, out)
                    .unwrap();
            part.render(params);
            let first = ms(start);
            let mut params = params.clone();
            let runs = (0..9)
                .map(|i| {
                    params.exposure = i as f32 / 20.0;
                    let start = Instant::now();
                    part.render(&params);
                    ms(start)
                })
                .collect();
            println!(
                "bench part-24mp-1400x900 {name} first {first:.0} ms exposure {:.1} ms",
                median(runs)
            );
        }
    }

    /// A hash of every stage's output alone, of a pipeline's renders as its sliders move, of a
    /// part and of a save's in-place render, for telling whether a change to the engine keeps its
    /// output to the bit: run it on two builds and compare the lines,
    /// `cargo test --release -p colibri-core -- --ignored --nocapture hashes`.
    #[test]
    #[ignore = "compares two builds, run by hand"]
    fn hashes() {
        let hash = |name: &str, image: &Rgba32F| {
            let bytes: Vec<u8> = image.data.iter().flat_map(|v| v.to_le_bytes()).collect();
            let hex = blake3::hash(&bytes).to_hex();
            println!(
                "hash {name} {}x{} {}",
                image.width,
                image.height,
                &hex[..16]
            );
        };
        let canon = lens::tests::canon();
        let profile = lens::find(&canon);
        let mut all = busy();
        all.lens.enabled = true;
        let detail = |luma_nr, chroma_nr, sharpen_amount, clarity| Params {
            detail: Detail {
                luma_nr,
                chroma_nr,
                sharpen_amount,
                sharpen_threshold: 0.1,
                clarity,
                ..Detail::default()
            },
            ..Params::default()
        };
        let lens = |tca, distortion, manual_vignetting| Params {
            lens: Lens {
                enabled: true,
                tca,
                distortion,
                manual_vignetting,
                ..Lens::default()
            },
            ..Params::default()
        };
        let geometry = |geometry| Params {
            geometry,
            ..Params::default()
        };
        let cases = [
            ("lens", Stage::Lens, lens(true, true, -0.3)),
            ("lens-no-tca", Stage::Lens, lens(false, true, 0.0)),
            ("lens-tca-only", Stage::Lens, lens(true, false, 0.0)),
            ("lens-vignetting", Stage::Lens, lens(false, false, 0.4)),
            ("retouch", Stage::Retouch, all.clone()),
            ("luma-nr", Stage::Denoise, detail(0.4, 0.0, 0.0, 0.0)),
            ("chroma-nr", Stage::Denoise, detail(0.0, 0.6, 0.0, 0.0)),
            ("denoise", Stage::Denoise, detail(0.3, 0.5, 0.0, 0.0)),
            ("sharpen", Stage::Sharpen, detail(0.0, 0.0, 0.5, 0.0)),
            ("clarity", Stage::Sharpen, detail(0.0, 0.0, 0.0, -0.4)),
            (
                "sharpen-clarity",
                Stage::Sharpen,
                detail(0.0, 0.0, 0.4, 0.3),
            ),
            ("scene", Stage::Scene, all.clone()),
            ("tone", Stage::Tone, all.clone()),
            ("color", Stage::Color, all.clone()),
            ("curve", Stage::Curve, all.clone()),
            ("display", Stage::Display, all.clone()),
            ("geometry", Stage::Geometry, all.clone()),
            (
                "straighten",
                Stage::Geometry,
                geometry(Geometry {
                    straighten: -3.0,
                    ..Geometry::default()
                }),
            ),
            (
                "turn-crop",
                Stage::Geometry,
                geometry(Geometry {
                    rotate: 3,
                    flip_v: true,
                    crop: all.geometry.crop,
                    ..Geometry::default()
                }),
            ),
        ];
        // An odd size, and the timing test's preview, whose clarity box is wider than a band of
        // rows.
        for (width, height) in [(777, 519), (2048, 1365)] {
            let input = paint(width, height, |x, y| {
                let n = noise(x, y, 5);
                [
                    0.3 + 0.1 * n + x as f32 / (2 * width) as f32,
                    0.2 + 0.05 * noise(x, y, 6) + y as f32 / (2 * height) as f32,
                    0.4 + 0.08 * noise(x, y, 7),
                ]
            });
            let frame = Frame::of(&input);
            for (name, stage, params) in &cases {
                let mut out = input.clone();
                let planes = &mut detail::Planes::default();
                stage.run(
                    params,
                    profile.as_ref(),
                    &frame,
                    Some(&input),
                    &mut out,
                    planes,
                );
                hash(&format!("{width} stage {name}"), &out);
            }
            // A pipeline as sliders move, each render after a change of an earlier stage.
            let mut pipeline = Pipeline::new(input.clone()).with_lens(canon.clone());
            let mut params = all.clone();
            type Move = (&'static str, fn(&mut Params));
            let moves: [Move; 7] = [
                ("busy", |_| {}),
                ("luma-nr", |p| p.detail.luma_nr = 0.6),
                ("chroma-nr", |p| p.detail.chroma_nr = 0.2),
                ("sharpen", |p| p.detail.sharpen_amount = 0.7),
                ("clarity", |p| p.detail.clarity = -0.3),
                ("lens", |p| p.lens.manual_vignetting = 0.2),
                ("exposure", |p| p.exposure = -0.4),
            ];
            for (name, change) in moves {
                change(&mut params);
                hash(&format!("{width} render {name}"), pipeline.render(&params));
            }
            let mut pixels = input.clone();
            apply(&mut pixels, &all, &canon);
            hash(&format!("{width} apply"), &pixels);
            let out = [width / 5, height / 4, width / 2, height / 3];
            let mut part =
                Pipeline::part(&input, is_grey(&input), 1.0, lens::find(&canon), &all, out)
                    .unwrap();
            hash(&format!("{width} part"), part.render(&all));
            part.render(&params);
            hash(&format!("{width} part moved"), part.render(&params));
        }
    }

    /// A save's render of a 24 MP photo with lens correction and every detail stage on, for its
    /// peak memory: `/usr/bin/time -v <test binary> --ignored --exact develop::tests::memory`.
    #[test]
    #[ignore = "memory, run by hand"]
    fn memory() {
        let peak = || {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
            line.split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u64>()
                .unwrap()
                / 1024
        };
        let mut pixels = paint(6000, 4000, |x, y| {
            [0.3 + 0.1 * noise(x, y, 1), y as f32 / 8000.0, 0.5]
        });
        let canon = lens::tests::canon();
        lens::database();
        let before = peak();
        let mut params = busy();
        params.lens.enabled = true;
        let start = std::time::Instant::now();
        apply(&mut pixels, &params, &canon);
        let ms = start.elapsed().as_secs_f64() * 1e3;
        println!(
            "bench memory-24mp apply {ms:.0} ms peak {} MB over the photo's {before} MB",
            peak() - before
        );
    }
}

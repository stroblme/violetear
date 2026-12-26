//! Lens correction of distortion, transverse chromatic aberration and vignetting from the photo's
//! LensFun profile, and a manual vignetting amount.
//!
//! The profile is looked up in LensFun's database by the camera and lens the EXIF names, or by a
//! camera with a fixed lens alone, as darktable's lens correction module looks it up
//! (`src/iop/lens.cc`, GPL-3.0-or-later), through the
//! `lensfun` crate, a pure-Rust port of the library (LGPL-3.0) with its database (CC-BY-SA 3.0, by
//! the LensFun contributors).
//! Each output pixel finds where its light fell, the distortion model mapping it into the source
//! for green and the TCA model mapping that point on for red and blue, in the order LensFun's
//! subpixel geometry distortion composes them. Each channel is sampled there with Catmull-Rom
//! bicubic interpolation and takes the vignetting gain of that point of the source, where the
//! vignetting model lies. The corrected photo is scaled about its centre until its border lands
//! inside the source, the best fit darktable's auto scale finds, so no corner is left empty. That
//! takes the photo's centre for the lens's, as LensFun's database holds no lens that states
//! another one or a rotation, which a test tells of once one does.
//!
//! The stage comes first, while the retouching's spots lie on the photo as it was shot, so
//! [`placed`] takes each to where the correction puts its content, and turning the correction on
//! or off leaves every spot on what it was placed on.

use std::borrow::Cow;
use std::path::Path;
use std::sync::OnceLock;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::geometry::{bicubic, catmull_rom, index, taps};
use super::{Disc, Frame, Retouch, Rgba32F};
use crate::photo::Exif;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lens {
    /// Whether the photo's LensFun profile corrects it, where the database holds one.
    pub enabled: bool,
    pub distortion: bool,
    pub tca: bool,
    pub vignetting: bool,
    /// Light added to the corners in EV, from −1 to 1, for a lens without a profile or for effect.
    pub manual_vignetting: f32,
}

impl Default for Lens {
    fn default() -> Lens {
        Lens {
            enabled: false,
            distortion: true,
            tca: true,
            vignetting: true,
            manual_vignetting: 0.0,
        }
    }
}

impl Lens {
    fn corrects(&self) -> bool {
        self.enabled && (self.distortion || self.tca || self.vignetting)
    }

    /// Whether the stage does nothing to a photo whose lens resolved to `profile`.
    pub(super) fn is_identity(&self, profile: Option<&Profile>) -> bool {
        self.manual_vignetting == 0.0 && !(self.corrects() && profile.is_some())
    }
}

/// The camera and lens a photo was taken with, as its EXIF names them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LensInfo {
    pub make: String,
    pub model: String,
    pub lens: String,
    pub focal_mm: Option<f32>,
    pub aperture: Option<f32>,
    /// How many metres away the subject was, which [`LensInfo::at_distance`] reads from the file,
    /// as the index holds none.
    pub distance_m: Option<f32>,
    /// Whether the photo is a RAW, which a pipeline says of its own ([`super::Pipeline::with_raw`]).
    pub raw: bool,
}

impl LensInfo {
    /// The same with the distance to the subject that the EXIF of the photo at `file` states.
    pub fn at_distance(self, file: Option<&Path>) -> LensInfo {
        LensInfo {
            distance_m: file.and_then(crate::exif::subject_distance),
            ..self
        }
    }
}

impl From<&Exif> for LensInfo {
    fn from(exif: &Exif) -> LensInfo {
        LensInfo {
            make: exif.make.clone(),
            model: exif.model.clone(),
            lens: exif.lens.clone(),
            focal_mm: exif.focal_mm,
            aperture: exif.aperture,
            distance_m: None,
            raw: false,
        }
    }
}

/// A photo's lens in LensFun's database, with how it was shot.
#[derive(Clone)]
pub struct Profile {
    pub(super) lens: &'static lensfun::Lens,
    crop: f32,
    focal: f32,
    aperture: Option<f32>,
    distance: f32,
}

impl Profile {
    /// The lens's name in LensFun's database.
    pub fn name(&self) -> &str {
        &self.lens.model
    }
}

/// The subject distance in metres that vignetting is corrected for where the EXIF states none, the
/// farthest LensFun calibrates at, as darktable takes it.
const DISTANCE: f32 = 1000.0;

/// LensFun's database, read on the first call, in about 40 ms, `None` where it does not read.
pub(super) fn database() -> Option<&'static lensfun::Database> {
    static DATABASE: OnceLock<Option<lensfun::Database>> = OnceLock::new();
    let read = || {
        let start = std::time::Instant::now();
        let database = lensfun::Database::load_bundled()
            .inspect_err(|e| tracing::warn!("cannot read LensFun's database: {e}"))
            .ok();
        let ms = start.elapsed().as_secs_f64() * 1e3;
        let thread = std::thread::current();
        tracing::debug!(ms, thread = ?thread.name(), "read LensFun's database");
        database
    };
    DATABASE.get_or_init(read).as_ref()
}

/// The profile of the lens `info` names, or of its camera's fixed lens where it names none or one
/// LensFun does not know, `None` where LensFun holds none. The database is read on the first call.
pub(super) fn find(info: &LensInfo) -> Option<Profile> {
    if info.lens.is_empty() && info.model.is_empty() {
        return None;
    }
    let database = database()?;
    let cameras = database.find_cameras(Some(&info.make), &info.model);
    let camera = cameras.first().copied();
    let named = match info.lens.as_str() {
        "" => None,
        name => database.find_lenses(camera, name).into_iter().next(),
    };
    let lens = named.or_else(|| fixed_lens(database, &cameras, info))?;
    // A prime's focal length goes without saying, a zoom's does not.
    let prime = (lens.focal_min == lens.focal_max).then_some(lens.focal_min);
    Some(Profile {
        lens,
        crop: camera.map_or(lens.crop_factor, |c| c.crop_factor),
        focal: info.focal_mm.or(prime)?,
        aperture: info.aperture,
        distance: info.distance_m.unwrap_or(DISTANCE),
    })
}

/// The lens built into the first of `cameras`, a compact or a phone. LensFun gives such a camera a
/// mount of its own, whose name starts in lower case. The camera's name has to be the photo's to
/// the letter, as the lookup also returns similar ones, and a name two different cameras share, as
/// Sony's `CYBERSHOT`, says nothing. A lens calibrated at one focal length has to be the photo's,
/// since a phone gives all its cameras one name.
///
/// Of several lenses on the mount only the one LensFun calls "fixed lens" and no more is the
/// camera's own by itself, the others being it with a converter or close up. darktable takes the
/// shortest name, which is the same one. The one measured on the DNGs that CHDK, a firmware for
/// Canon's compacts, writes is for a RAW alone, and comes first there, since a JPEG of the same
/// camera may have been corrected in it.
///
/// A lens to clip onto a phone, as the only ones LensFun holds for the Galaxy S7 edge and the
/// Note 8 are, is no built-in one. Its photos have the phone's own focal length, so only its name
/// says so.
fn fixed_lens<'a>(
    database: &'a lensfun::Database,
    cameras: &[&lensfun::Camera],
    info: &LensInfo,
) -> Option<&'a lensfun::Lens> {
    let named = |c: &&&lensfun::Camera| c.model.eq_ignore_ascii_case(&info.model);
    let camera = cameras.first().filter(named)?;
    let own_mount = camera.mount.starts_with(|c: char| c.is_ascii_lowercase());
    if !own_mount || (cameras.iter().filter(named)).any(|c| c.mount != camera.mount) {
        return None;
    }
    let (of_dng, others): (Vec<_>, Vec<_>) = (database.find_lenses(Some(camera), ""))
        .into_iter()
        .partition(|l| l.model.ends_with("with CHDK's DNG"));
    let alone = |l: &&lensfun::Lens| {
        l.model_localized
            .get("en")
            .is_some_and(|n| n == "fixed lens")
    };
    let lens = match (of_dng.first(), &others[..]) {
        (Some(lens), _) if info.raw => lens,
        (_, [lens]) => lens,
        (_, several) => several.iter().copied().find(alone)?,
    };
    if lens.model.contains("wide angle lens") {
        return None;
    }
    let focal = info.focal_mm?;
    let calibrated = (lens.calib_distortion.iter().map(|c| c.focal))
        .chain(lens.calib_tca.iter().map(|c| c.focal))
        .chain(lens.calib_vignetting.iter().map(|c| c.focal));
    let (least, most) = range(calibrated);
    (least < most || (focal / least - 1.0).abs() < 0.1).then_some(lens)
}

/// The least and the largest of `focals`.
fn range(focals: impl Iterator<Item = f32>) -> (f32, f32) {
    focals.fold((f32::MAX, f32::MIN), |(a, b), f| (a.min(f), b.max(f)))
}

/// `src`, the part `frame` says of its photo, corrected as `lens` and its `profile` say, into
/// `dst`.
pub(super) fn apply(
    lens: &Lens,
    profile: Option<&Profile>,
    frame: &Frame,
    src: &Rgba32F,
    dst: &mut Rgba32F,
) {
    let (width, height) = frame.size;
    Correction::new(lens, profile, width, height).run(src, dst, frame);
}

/// The part `[x0, y0, x1, y1]` of a photo of `size` that holds the corrected photo's part `rect`
/// and what it samples, as far as the bicubic's taps reach, since the correction writes onto the
/// grid it reads from.
pub(super) fn reach(
    lens: &Lens,
    profile: Option<&Profile>,
    (width, height): (u32, u32),
    rect: [i64; 4],
) -> [i64; 4] {
    let correction = Correction::new(lens, profile, width, height);
    if !(correction.distortion || correction.tca) {
        return rect;
    }
    // A lens's smooth model maps the part's inside within what its border maps to.
    let [x0, y0, x1, y1] = rect;
    let along = |a: i64, b: i64| (a..b).step_by(CELL).chain([b - 1]);
    let border: Vec<(i64, i64)> = (along(x0, x1).flat_map(|x| [(x, y0), (x, y1 - 1)]))
        .chain(along(y0, y1).flat_map(|y| [(x0, y), (x1 - 1, y)]))
        .collect();
    let mut out = [x0, y0, x1, y1].map(|v| v as f32);
    for (x, y) in border {
        let s = correction.sources(x as f32, y as f32);
        for c in 0..3 {
            let [u, v] = [s[2 * c], s[2 * c + 1]];
            out = [out[0].min(u), out[1].min(v), out[2].max(u), out[3].max(v)];
        }
    }
    [
        out[0].floor() as i64 - 2,
        out[1].floor() as i64 - 2,
        out[2].ceil() as i64 + 3,
        out[3].ceil() as i64 + 3,
    ]
}

/// `retouch`, whose spots lie on the photo as it was shot, with each where `lens` and its `profile`
/// put its content in the corrected photo of `size`.
pub(super) fn placed<'a>(
    retouch: &'a Retouch,
    lens: &Lens,
    profile: Option<&Profile>,
    (width, height): (u32, u32),
) -> Cow<'a, Retouch> {
    let correction = Correction::new(lens, profile, width, height);
    if !correction.distortion || retouch.is_identity() {
        return Cow::Borrowed(retouch);
    }
    let mut placed = retouch.clone();
    let place = |disc: &mut Disc| *disc = correction.disc_from_shot(*disc);
    for spot in &mut placed.spots {
        place(&mut spot.dst);
        spot.src = correction.from_shot(spot.src);
    }
    placed.red_eye.iter_mut().for_each(place);
    Cow::Owned(placed)
}

/// The corrections set up for a photo's size, those of its profile that LensFun holds
/// calibrations for and the manual vignetting.
pub struct Correction {
    modifier: Option<lensfun::Modifier>,
    distortion: bool,
    tca: bool,
    vignetting: Option<lensfun::Modifier>,
    manual: f32,
    /// What the output's distances from the centre are divided by before they are corrected.
    scale: f32,
    centre: [f32; 2],
}

/// The points along each edge of the frame that the auto scale checks.
const BORDER: usize = 64;

/// The pixels between the points whose sources are worked out exactly.
const CELL: usize = 8;

impl Correction {
    /// What `lens` corrects of a `width` × `height` photo whose lens resolved to `profile`.
    pub fn new(lens: &Lens, profile: Option<&Profile>, width: u32, height: u32) -> Correction {
        let mut correction = Correction {
            modifier: None,
            distortion: false,
            tca: false,
            vignetting: None,
            manual: lens.manual_vignetting,
            scale: 1.0,
            // LensFun's pixel coordinates put pixel centres at whole numbers.
            centre: [(width as f32 - 1.0) / 2.0, (height as f32 - 1.0) / 2.0],
        };
        if let Some(p) = profile.filter(|_| lens.corrects()) {
            // LensFun's `reverse` set false corrects the photo and true imitates the lens, which the
            // tests below pin down.
            let at = |focal| lensfun::Modifier::new(p.lens, focal, p.crop, width, height, false);
            let mut m = at(p.focal);
            correction.distortion = lens.distortion && m.enable_distortion_correction(p.lens);
            correction.tca = lens.tca && m.enable_tca_correction(p.lens);
            correction.modifier = Some(m);
            // Beyond the calibrated focal lengths LensFun takes the nearest one's distortion and TCA
            // but goes on weighting the vignetting's by their distance, so its own is held to them.
            // So is how near the subject was, closer than which it would find no calibration at all.
            let (least, most) = range(p.lens.calib_vignetting.iter().map(|c| c.focal));
            let (nearest, _) = range(p.lens.calib_vignetting.iter().map(|c| c.distance));
            let mut m = at(p.focal.max(least).min(most));
            // Between two far apart it may find none either, and the photo takes the farthest.
            let distance = p.distance.max(nearest).min(DISTANCE);
            let mut found = |f| {
                [distance, DISTANCE]
                    .iter()
                    .any(|&d| m.enable_vignetting_correction(p.lens, f, d))
            };
            if lens.vignetting && p.aperture.is_some_and(&mut found) {
                correction.vignetting = Some(m);
            }
        }
        if correction.distortion {
            correction.scale = correction.auto_scale();
        }
        correction
    }

    /// The scale under which the frame's border lands inside the source: the largest ratio of
    /// how far from the centre a border point's sample lies to how far the point does, which
    /// holds for any radial distortion.
    fn auto_scale(&self) -> f32 {
        let [cx, cy] = self.centre;
        let (right, bottom) = (2.0 * cx, 2.0 * cy);
        (0..=BORDER)
            .flat_map(|i| {
                let t = i as f32 / BORDER as f32;
                [
                    [t * right, 0.0],
                    [t * right, bottom],
                    [0.0, t * bottom],
                    [right, t * bottom],
                ]
            })
            .map(|p| {
                let [sx, sy] = self.distort(p);
                (sx - cx).hypot(sy - cy) / (p[0] - cx).hypot(p[1] - cy)
            })
            .fold(0.0, f32::max)
    }

    /// Where the light of the corrected photo's point `p` fell in the source, for green.
    fn distort(&self, p: [f32; 2]) -> [f32; 2] {
        let mut out = p;
        if let Some(m) = &self.modifier {
            m.apply_geometry_distortion(p[0], p[1], 1, 1, &mut out);
        }
        out
    }

    /// The corrected photo's `point`, normalised, as it lies in the photo as it was shot.
    pub fn to_shot(&self, point: [f32; 2]) -> [f32; 2] {
        // A pixel's centre is a half in from its corner, and LensFun's whole number.
        let [w, h] = self.centre.map(|c| 2.0 * c + 1.0);
        let s = self.sources(point[0] * w - 0.5, point[1] * h - 0.5);
        [(s[2] + 0.5) / w, (s[3] + 0.5) / h]
    }

    /// The other way round, by halving how far out along its line from the centre the point can
    /// lie, up to the frame's edge, since a model may turn back beyond it. A point that the
    /// correction pushes out of the frame is looked for from there on.
    pub fn from_shot(&self, point: [f32; 2]) -> [f32; 2] {
        if !self.distortion {
            return point;
        }
        let [dx, dy] = point.map(|v| v - 0.5);
        let along = |t: f32| [0.5 + t * dx, 0.5 + t * dy];
        let falls_short = |t: f32| {
            let [x, y] = self.to_shot(along(t));
            (x - 0.5).hypot(y - 0.5) < dx.hypot(dy)
        };
        // With a pixel to spare, so a point on the edge counts as inside.
        let edge = 0.501 / dx.abs().max(dy.abs()).max(1e-6);
        let (mut near, mut far) = match falls_short(edge) {
            true => (edge, 2.0 * edge),
            false => (0.0, edge),
        };
        for _ in 0..24 {
            let t = (near + far) / 2.0;
            match falls_short(t) {
                true => near = t,
                false => far = t,
            }
        }
        along(far)
    }

    /// `disc` of the photo as it was shot in the corrected photo, as large as the mean of its reach
    /// across and down there.
    fn disc_from_shot(&self, Disc { centre, radius }: Disc) -> Disc {
        let [w, h] = self.centre.map(|c| 2.0 * c + 1.0);
        let short = w.min(h);
        let at = self.from_shot(centre);
        let reach = |[dx, dy]: [f32; 2]| {
            let [x, y] = self.from_shot([centre[0] + dx / w, centre[1] + dy / h]);
            ((x - at[0]) * w).hypot((y - at[1]) * h) / short
        };
        let r = radius * short;
        Disc {
            centre: at,
            radius: (reach([r, 0.0]) * reach([0.0, r])).sqrt(),
        }
    }

    /// For the output pixel at `(x, y)`, the source points of red, green and blue, and the gain
    /// that corrects the vignetting at green's.
    fn sources(&self, x: f32, y: f32) -> [f32; 7] {
        let [cx, cy] = self.centre;
        let p = [cx + (x - cx) / self.scale, cy + (y - cy) / self.scale];
        let [gx, gy] = if self.distortion { self.distort(p) } else { p };
        let mut out = [gx, gy, gx, gy, gx, gy, 1.0];
        if let Some(m) = self.modifier.as_ref().filter(|_| self.tca) {
            m.apply_subpixel_distortion(gx, gy, 1, 1, &mut out[..6]);
        }
        if let Some(m) = &self.vignetting {
            m.apply_color_modification_f32(&mut out[6..], gx, gy, 1, 1, 1);
        }
        let r2 = ((gx - cx).powi(2) + (gy - cy).powi(2)) / (cx * cx + cy * cy);
        out[6] *= (self.manual * r2).exp2();
        out
    }

    /// `src`, the part `frame` says of its photo, corrected into `dst`. The source points and gains
    /// are worked out on a grid of `CELL` pixels of the photo and interpolated bilinearly in
    /// between, which the smooth lens models allow within a thousandth of a pixel at 24 MP, so a
    /// part takes the points the whole photo does. Without distortion or TCA each pixel keeps
    /// its place and takes only its gain.
    fn run(&self, src: &Rgba32F, dst: &mut Rgba32F, &Frame { at, opaque, .. }: &Frame) {
        let (ax, ay) = (at.0 as usize, at.1 as usize);
        let (gx, gy) = (ax / CELL, ay / CELL);
        let columns = (ax + src.width as usize) / CELL + 2 - gx;
        let rows = (ay + src.height as usize) / CELL + 2 - gy;
        let (fx, fy) = (ax as f32, ay as f32);
        let grid: Vec<[f32; 7]> = (0..columns * rows)
            .into_par_iter()
            .map(|i| {
                let (x, y) = ((gx + i % columns) * CELL, (gy + i / columns) * CELL);
                let mut s = self.sources(x as f32, y as f32);
                for c in 0..3 {
                    s[2 * c] -= fx;
                    s[2 * c + 1] -= fy;
                }
                s
            })
            .collect();
        let warps = self.distortion || self.tca;
        let (w, h) = (src.width as isize, src.height as isize);
        dst.width = src.width;
        dst.height = src.height;
        dst.data.resize(src.data.len(), 0.0);
        dst.data
            .par_chunks_mut(4 * src.width as usize)
            .enumerate()
            .for_each(|(y, row)| {
                let (grid, data) = (grid.as_slice(), src.data.as_slice());
                let (j, ty) = ((ay + y) / CELL - gy, ((ay + y) % CELL) as f32 / CELL as f32);
                for (x, out) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let (i, tx) = ((ax + x) / CELL - gx, ((ax + x) % CELL) as f32 / CELL as f32);
                    let cell = |i: usize, j: usize| grid[j * columns + i];
                    let top = mix(cell(i, j), cell(i + 1, j), tx);
                    let s = mix(top, mix(cell(i, j + 1), cell(i + 1, j + 1), tx), ty);
                    let points = [0, 1, 2].map(|c| [s[2 * c], s[2 * c + 1]]);
                    let [r, g, b, a] = if self.tca {
                        bicubic3(data, (w, h), points, opaque)
                    } else if warps {
                        sample(data, (w, h), points[1], opaque)
                    } else {
                        let i = index(w, h, x as isize, y as isize);
                        [data[i], data[i + 1], data[i + 2], data[i + 3]]
                    };
                    *out = [r * s[6], g * s[6], b * s[6], a];
                }
            });
    }
}

fn mix(a: [f32; 7], b: [f32; 7], t: f32) -> [f32; 7] {
    std::array::from_fn(|k| a[k] + t * (b[k] - a[k]))
}

/// `data`, a `w` × `h` photo, at the point `[u, v]`, by Catmull-Rom over the 4 × 4 pixels around
/// it, its colours weighted by their alpha unless it is `opaque`.
fn sample(data: &[f32], size: (isize, isize), [u, v]: [f32; 2], opaque: bool) -> [f32; 4] {
    let (fx, fy) = (u.floor(), v.floor());
    let at = (fx as isize, fy as isize);
    bicubic(data, size, at, [u - fx, v - fy], opaque)
}

/// `data`, a `w` × `h` photo, by Catmull-Rom over the 4 × 4 pixels around each of red's, green's
/// and blue's `points` in turn, as [`sample`] takes each, and its alpha at green's. The pixels of
/// an opaque photo are read once for all three where the points share them, as they do for four
/// pixels in five on a preview of the RF 24-105.
fn bicubic3(data: &[f32], size: (isize, isize), points: [[f32; 2]; 3], opaque: bool) -> [f32; 4] {
    let floors = points.map(|p| p.map(f32::floor));
    if !opaque || floors[1] != floors[0] || floors[2] != floors[0] {
        let [r, g, b] = points.map(|p| sample(data, size, p, opaque));
        return [r[0], g[1], b[2], g[3]];
    }
    let [fx, fy] = floors[0];
    // Each tap's weights for red, green and blue side by side, the fourth, alpha's, unused.
    let weights = |axis: usize, floor: f32| -> [[f32; 4]; 4] {
        let [r, g, b] = points.map(|p| catmull_rom(p[axis] - floor));
        std::array::from_fn(|k| [r[k], g[k], b[k], 0.0])
    };
    let (wx, wy) = (weights(0, fx), weights(1, fy));
    let (xs, rows) = taps(size, (fx as isize, fy as isize));
    let mut sum = [0.0; 4];
    for (row, wy) in rows.iter().zip(&wy) {
        for (x, wx) in xs.iter().zip(&wx) {
            let p = &data[row + x..row + x + 4];
            for c in 0..4 {
                sum[c] += wy[c] * wx[c] * p[c];
            }
        }
    }
    [sum[0], sum[1], sum[2], 1.0]
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::develop::tests::paint;
    use lensfun::DistortionModel;

    /// The generated library's Canon EOS R6 with its RF 24-105 at 24 mm and f/4.
    pub(in super::super) fn canon() -> LensInfo {
        LensInfo {
            make: "Canon".into(),
            model: "Canon EOS R6".into(),
            lens: "RF24-105mm F4 L IS USM".into(),
            focal_mm: Some(24.0),
            aperture: Some(4.0),
            ..LensInfo::default()
        }
    }

    /// A 3:2 photo whose red is `x / 300` and green `y / 200`, so a sample's colour says where it
    /// was taken from: Catmull-Rom reproduces a straight line exactly.
    fn ramp() -> Rgba32F {
        paint(300, 200, |x, y| [x as f32 / 300.0, y as f32 / 200.0, 0.5])
    }

    /// The database's PTLens coefficients `a`, `b`, `c` model the source radius as
    /// `R(u) = a·u⁴ + b·u³ + c·u² + d·u`, `d = 1 − a − b − c`, in units of half the short edge,
    /// and LensFun keeps the centre's scale, so a corrected point at `ρ` pixels takes its light
    /// from `h·R(ρ / (h·d))`, with `h` the half short edge.
    #[test]
    fn a_profile_maps_a_grid_as_its_distortion_model_says() {
        let profile = find(&canon()).expect("the RF 24-105 is in LensFun");
        assert_eq!(profile.lens.model, "Canon RF 24-105mm F4L IS USM");
        let calibration = profile
            .lens
            .calib_distortion
            .iter()
            .find(|c| c.focal == 24.0);
        let Some(DistortionModel::Ptlens { a, b, c }) = calibration.map(|c| c.model) else {
            panic!("a PTLens calibration at 24 mm");
        };
        let lens = Lens {
            enabled: true,
            tca: false,
            vignetting: false,
            ..Lens::default()
        };
        let src = ramp();
        let mut out = Rgba32F::default();
        apply(&lens, Some(&profile), &Frame::of(&src), &src, &mut out);

        let correction = Correction::new(&lens, Some(&profile), 300, 200);
        let (h, d, centre) = (100.0, 1.0 - a - b - c, [149.5f32, 99.5]);
        let model = |rho: f32| {
            let u = rho / (h * d);
            h * (a * u.powi(4) + b * u.powi(3) + c * u * u + d * u)
        };
        for (x, y) in [10, 75, 150, 225, 289]
            .into_iter()
            .flat_map(|x| [10, 50, 100, 150, 189].map(|y| (x, y)))
        {
            let p = [x as f32, y as f32];
            let q = [0, 1].map(|i| centre[i] + (p[i] - centre[i]) / correction.scale);
            let rho = (q[0] - centre[0]).hypot(q[1] - centre[1]);
            let k = if rho > 0.0 { model(rho) / rho } else { 1.0 };
            let want = [0, 1].map(|i| centre[i] + (q[i] - centre[i]) * k);
            let i = ((y * 300 + x) * 4) as usize;
            let got = [out.data[i] * 300.0, out.data[i + 1] * 200.0];
            for axis in 0..2 {
                assert!(
                    (got[axis] - want[axis]).abs() < 0.01,
                    "({x}, {y}): {got:?} for {want:?}"
                );
            }
        }
        // The scale brings every border point's sample inside the source, and one onto its edge.
        let inside = (0..=BORDER).flat_map(|i| {
            let t = i as f32 / BORDER as f32;
            [[t * 299.0, 0.0], [0.0, t * 199.0]]
        });
        let reach = inside
            .map(|p| correction.sources(p[0], p[1]))
            .map(|s| {
                ((s[2] - centre[0]) / 149.5)
                    .abs()
                    .max(((s[3] - centre[1]) / 99.5).abs())
            })
            .fold(0.0, f32::max);
        assert!((reach - 1.0).abs() < 1e-3, "{reach}");
    }

    #[test]
    fn vignetting_brightens_the_corners_and_the_manual_amount_is_in_ev() {
        let grey = Rgba32F {
            width: 300,
            height: 200,
            data: [0.2, 0.2, 0.2, 1.0].repeat(300 * 200),
        };
        let at = |image: &Rgba32F, x: usize, y: usize| image.data[(y * 300 + x) * 4];
        let profile = find(&canon()).unwrap();
        let lens = Lens {
            enabled: true,
            distortion: false,
            tca: false,
            ..Lens::default()
        };
        let mut out = Rgba32F::default();
        apply(&lens, Some(&profile), &Frame::of(&grey), &grey, &mut out);
        assert!(at(&out, 0, 0) > 1.5 * 0.2, "{}", at(&out, 0, 0));
        assert!((at(&out, 150, 100) - 0.2).abs() < 1e-3);

        let manual = Lens {
            manual_vignetting: -1.0,
            ..Lens::default()
        };
        apply(&manual, None, &Frame::of(&grey), &grey, &mut out);
        assert!((at(&out, 0, 0) - 0.1).abs() < 1e-6, "{}", at(&out, 0, 0));
    }

    /// The EF 100 mm macro darkens the corners at f/2.8 by its calibration
    /// `1 + k1 + k2 + k3`, to 0.36 of their light from 1000 m and to 0.78 from 0.3 m, so a subject
    /// close by has them brightened less. One closer than any calibration takes the nearest, and
    /// one at infinity or at a distance not stated the farthest.
    #[test]
    fn a_subject_close_by_has_its_own_vignetting_corrected() {
        let lens = Lens {
            enabled: true,
            ..Lens::default()
        };
        let corner = |distance_m: Option<f32>| {
            let info = LensInfo {
                make: "Canon".into(),
                model: "Canon EOS 5D Mark III".into(),
                lens: "EF100mm f/2.8L Macro IS USM".into(),
                focal_mm: Some(100.0),
                aperture: Some(2.8),
                distance_m,
                ..LensInfo::default()
            };
            let correction = Correction::new(&lens, find(&info).as_ref(), 6000, 4000);
            correction.sources(0.0, 0.0)[6]
        };
        let (near, far) = (corner(Some(0.3)), corner(None));
        assert!((near - 1.0 / 0.7823).abs() < 0.05, "{near}");
        assert!((far - 1.0 / 0.3619).abs() < 0.1, "{far}");
        assert_eq!(corner(Some(0.05)), near);
        assert_eq!(corner(Some(u32::MAX as f32)), far);
    }

    /// LensFun finds nothing between the 10 m and the 1000 m that some lenses were calibrated at, where
    /// the photo keeps the correction for 1000 m.
    #[test]
    fn a_distance_without_a_calibration_near_it_takes_the_farthest() {
        let lens = Lens {
            enabled: true,
            ..Lens::default()
        };
        let mut all = database().unwrap().lenses.iter();
        let gm = all.find(|l| l.model == "FE 24-70mm f/2.8 GM").unwrap();
        let corner = |distance| {
            let profile = Profile {
                lens: gm,
                crop: 1.0,
                focal: 25.0,
                aperture: Some(16.0),
                distance,
            };
            Correction::new(&lens, Some(&profile), 6000, 4000).sources(0.0, 0.0)[6]
        };
        assert!(corner(DISTANCE) > 1.05, "{}", corner(DISTANCE));
        assert_eq!(corner(30.0), corner(DISTANCE));
    }

    /// Every lens of the database puts a point of the corrected photo back where it was, its corners
    /// included, to a fiftieth of a pixel, and keeps a point of the shot that it pushes out of the
    /// frame out of it. The two circular fisheyes hold no picture out there.
    #[test]
    fn a_point_comes_back_from_the_shot_where_it_was() {
        let lens = Lens {
            enabled: true,
            ..Lens::default()
        };
        let off = |a: [f32; 2], b: [f32; 2]| 2048.0 * (a[0] - b[0]).hypot(a[1] - b[1]);
        let all = database().unwrap().lenses.iter();
        for l in all.filter(|l| !l.model.to_lowercase().contains("circular")) {
            for c in &l.calib_distortion {
                let profile = Profile {
                    lens: l,
                    crop: l.crop_factor,
                    focal: c.focal,
                    aperture: None,
                    distance: DISTANCE,
                };
                let correction = Correction::new(&lens, Some(&profile), 2048, 1365);
                for p in [[0.0, 0.0], [1.0, 0.5], [0.5, 0.0], [0.7, 0.4]] {
                    let back = correction.from_shot(correction.to_shot(p));
                    assert!(off(p, back) < 0.02, "{}: {p:?} {back:?}", l.model);
                    let at = correction.from_shot(p);
                    let inside = at.iter().all(|v| (0.0..=1.0).contains(v));
                    let shot = correction.to_shot(at);
                    assert!(
                        !inside || off(p, shot) < 0.02,
                        "{}: {p:?} {shot:?}",
                        l.model
                    );
                }
            }
        }
    }

    /// The auto scale and the manual vignetting take the photo's centre for the lens's.
    #[test]
    fn no_lens_of_the_database_states_a_centre() {
        let stated = |l: &&lensfun::Lens| (l.center_x, l.center_y) != (0.0, 0.0);
        assert_eq!(database().unwrap().lenses.iter().find(stated), None);
    }

    /// A profile at a focal length it holds no calibration near takes its nearest calibrated one.
    #[test]
    fn a_focal_length_beyond_the_profile_takes_the_nearest_calibrated_one() {
        let lens = Lens {
            enabled: true,
            ..Lens::default()
        };
        let sources = |focal: f32| {
            let info = LensInfo {
                focal_mm: Some(focal),
                ..canon()
            };
            Correction::new(&lens, find(&info).as_ref(), 300, 200).sources(290.0, 10.0)
        };
        for (beyond, nearest) in [(16.0, 24.0), (150.0, 105.0)] {
            let (got, want) = (sources(beyond), sources(nearest));
            for i in 0..7 {
                assert!(
                    (got[i] - want[i]).abs() < 1e-3,
                    "{beyond}: {got:?} {want:?}"
                );
            }
        }
    }

    /// LensFun's header defines its linear TCA model by `r_d = r_u · k`, `r_u` the corrected
    /// photo's distance from the centre and `r_d` the one in the photo as shot, with a `k` for red
    /// and one for blue. The database's are 1.0002511 and 1.0000958 for the RF 24-105 at 24 mm, so
    /// red and blue are taken from farther out than green.
    #[test]
    fn red_and_blue_are_taken_from_where_the_tca_model_puts_them() {
        let lens = Lens {
            enabled: true,
            distortion: false,
            vignetting: false,
            ..Lens::default()
        };
        let correction = Correction::new(&lens, find(&canon()).as_ref(), 6000, 4000);
        let [cx, cy] = [2999.5, 1999.5];
        for (x, y) in [(5999.0, 3999.0), (0.0, 1999.5), (4000.0, 100.0)] {
            let s = correction.sources(x, y);
            for (c, k) in [(0, 1.000_251), (1, 1.0), (2, 1.000_095_8)] {
                let want = [cx + (x - cx) * k, cy + (y - cy) * k];
                for axis in 0..2 {
                    let got = s[2 * c + axis];
                    assert!((got - want[axis]).abs() < 0.01, "{c}: {got} {want:?}");
                }
            }
        }
    }

    /// A compact or a phone whose EXIF names no lens has the one LensFun holds for its body, but
    /// not the one of another camera of the same phone.
    #[test]
    fn a_camera_with_a_fixed_lens_needs_no_lens_name() {
        let name = |make: &str, model: &str, focal: f32| {
            find(&LensInfo {
                make: make.into(),
                model: model.into(),
                focal_mm: Some(focal),
                ..LensInfo::default()
            })
            .map(|p| p.lens.model.as_str())
        };
        let sony = name("SONY", "DSC-RX100M3", 8.8);
        assert_eq!(sony, Some("DSC-RX100 III & compatibles"));
        let ultrawide = name("samsung", "SM-G991B", 2.2);
        assert_eq!(ultrawide, Some("Samsung Galaxy S21 ultrawide"));
        assert_eq!(name("samsung", "SM-G991B", 5.4), None);
        assert_eq!(name("SONY", "DSC-RX100M99", 8.8), None);
        assert_eq!(name("Canon", "Canon EOS R6", 24.0), None);
    }

    /// Every camera of the database with a mount of its own gets its lens by itself, whether its
    /// EXIF names none or one LensFun does not know, and a RAW the lens measured on CHDK's DNGs
    /// where there is one.
    ///
    /// None goes to the two whose only lens is one to clip on, to the JPEGs of the eleven whose only
    /// lens was measured on CHDK's DNGs, and to the four Sonys that all call themselves Cybershot.
    /// The three whose lens was calibrated on a sensor more than 4 % smaller get none either, as
    /// LensFun's own rule for the crop factor has it, since the calibration says nothing of the
    /// corners a larger sensor sees.
    #[test]
    fn a_fixed_lens_camera_gets_its_own_lens_whatever_its_exif_names() {
        let database = database().unwrap();
        let (mut found, mut of_dng, mut without) = ([0; 2], 0, [vec![], vec![]]);
        for camera in &database.cameras {
            let own = (database.lenses.iter()).filter(|l| l.mounts.contains(&camera.mount));
            let own: Vec<_> = own.collect();
            let built_in = camera.mount.starts_with(|c: char| c.is_ascii_lowercase());
            let Some(first) = own.first().filter(|_| built_in) else {
                continue;
            };
            let focal = (first.calib_distortion.first().map(|c| c.focal))
                .or(first.calib_tca.first().map(|c| c.focal))
                .or(first.calib_vignetting.first().map(|c| c.focal));
            let named = |name: &str, raw| {
                let info = LensInfo {
                    make: camera.maker.clone(),
                    model: camera.model.clone(),
                    lens: name.into(),
                    focal_mm: focal,
                    raw,
                    ..LensInfo::default()
                };
                find(&info).map(|p| p.lens.model.as_str())
            };
            for raw in [false, true] {
                let got = named("", raw);
                assert_eq!(got, named("24-70mm F1.8-2.8", raw), "{}", camera.model);
                match got {
                    Some(got) if got.contains(", with CHDK's DNG") => {
                        assert!(raw, "{got}");
                        of_dng += 1;
                    }
                    Some(got) => {
                        assert!(!got.contains("compatibles, "), "{got}");
                        found[usize::from(raw)] += 1;
                    }
                    None => without[usize::from(raw)].push(camera.model.as_str()),
                }
            }
        }
        assert_eq!((found, of_dng), ([412, 406], 17));
        let any = [
            "Canon DIGITAL IXUS 95 IS",
            "Kodak CX7525 Zoom Digital Camera",
            "D-Lux 3",
            "SM-G935F",
            "SM-N950U",
            "Cybershot",
            "Cybershot",
            "Cybershot",
            "Cybershot",
        ];
        assert_eq!(without[1], any);
        without[0].retain(|model| !any.contains(model));
        assert_eq!(
            without[0],
            [
                "Canon PowerShot SX230 HS",
                "Canon PowerShot SX240 HS",
                "Canon PowerShot SX260 HS",
                "Canon IXUS 220 HS",
                "Canon PowerShot A4000 IS",
                "Canon PowerShot SX160 IS",
                "Canon PowerShot A495",
                "Canon PowerShot A490",
                "Canon PowerShot SX30 IS",
                "Canon PowerShot SX700 HS",
                "Canon PowerShot SX710 HS",
            ]
        );
    }

    #[test]
    fn an_unknown_lens_finds_no_profile() {
        assert!(find(&LensInfo::default()).is_none());
        let unknown = LensInfo {
            lens: "Nonexistent 13-17mm f/9".into(),
            ..canon()
        };
        assert!(find(&unknown).is_none());
    }
}

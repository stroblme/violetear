//! Geometry, the photo turned, flipped, straightened, put in perspective and cropped.
//!
//! Quarter turns and flips move whole pixels. Straighten and perspective are one homography about
//! the frame's centre, a rotation followed by a keystone, as darktable's rotate and perspective
//! module (ashift) models a tilted camera with its rotation and lens shift, and the keystone is
//! the projective map with the bottom row `(kx, ky, 1)` (Hartley and Zisserman, Multiple View
//! Geometry, 2.3). Both keep the centre and its scale, so the output has the source's resolution
//! there. The warped photo is cut to the largest centred axis-aligned rectangle inside it, as
//! ashift's "largest area" cropping does, unless an explicit crop is set, which is cut at the
//! frame's edges and shrunk about its centre until it fits inside the warped photo.
//!
//! A warp is sampled with Catmull-Rom bicubic interpolation in linear light, which passes through
//! the samples and softens a small straighten less than bilinear does, at 16 taps a pixel. Alpha
//! is interpolated bilinearly, which never overshoots and keeps an opaque photo exactly opaque.
//! Without a warp the output is a plain copy of whole pixels.
//!
//! Points are normalised, 0 to 1 across each axis, so an edit made on a preview applies to the
//! whole photo unchanged.

use std::f64::consts::FRAC_PI_2;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::{Frame, Mat, Rgba32F, inverse, mul};

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Geometry {
    /// Quarter turns clockwise, any number of them.
    pub rotate: u8,
    /// Mirrored left to right, after the turns.
    pub flip_h: bool,
    /// Mirrored top to bottom, after the turns.
    pub flip_v: bool,
    /// Degrees clockwise, from −45 to 45.
    pub straighten: f32,
    pub perspective: Perspective,
    /// The part kept, normalised to the turned frame before any crop, `None` for the largest
    /// rectangle inside the warped photo.
    pub crop: Option<Crop>,
}

/// Keystone correction, each from −1 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Perspective {
    /// Widens the top above 0, as a building shot from below needs, and the bottom below 0.
    pub vertical: f32,
    /// Enlarges the right side above 0 and the left side below 0.
    pub horizontal: f32,
}

/// A rectangle from its top left corner, normalised to the frame it lies in.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Crop {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The keystone at full travel, in the frame's half diagonal. Below 1/√2 the homography's
/// denominator stays above 0.29 anywhere in the warped frame, whatever both sliders say.
const KEYSTONE: f64 = 0.5;

impl Geometry {
    pub(super) fn is_identity(&self) -> bool {
        self.rotate.is_multiple_of(4)
            && !self.flip_h
            && !self.flip_v
            && !self.warps()
            && self.crop.is_none()
    }

    fn warps(&self) -> bool {
        self.straighten != 0.0 || self.perspective != Perspective::default()
    }

    /// The geometry that shows the output turned a quarter further, clockwise or anticlockwise,
    /// with its crop and keystone turned along. A screen turn carries a mirror over to the other
    /// axis, as turning after a left to right mirror is mirroring top to bottom after the turn,
    /// and it leaves the straighten as it is, since rotations commute.
    pub fn turned(&self, clockwise: bool) -> Geometry {
        let Perspective {
            vertical: v,
            horizontal: h,
        } = self.perspective;
        let (perspective, crop) = match clockwise {
            true => (
                Perspective {
                    vertical: -h,
                    horizontal: v,
                },
                self.crop.map(|c| Crop {
                    x: 1.0 - c.y - c.height,
                    y: c.x,
                    width: c.height,
                    height: c.width,
                }),
            ),
            false => (
                Perspective {
                    vertical: h,
                    horizontal: -v,
                },
                self.crop.map(|c| Crop {
                    x: c.y,
                    y: 1.0 - c.x - c.width,
                    width: c.height,
                    height: c.width,
                }),
            ),
        };
        Geometry {
            rotate: (self.rotate % 4 + if clockwise { 1 } else { 3 }) % 4,
            flip_h: self.flip_v,
            flip_v: self.flip_h,
            perspective,
            crop,
            ..*self
        }
    }

    /// The geometry that shows the output mirrored left to right, or top to bottom, which turns
    /// the straighten the other way and mirrors the crop and the keystone along that axis.
    pub fn mirrored(&self, horizontal: bool) -> Geometry {
        let mut g = Geometry {
            straighten: -self.straighten,
            ..*self
        };
        if horizontal {
            g.flip_h = !g.flip_h;
            g.perspective.horizontal = -g.perspective.horizontal;
            if let Some(c) = &mut g.crop {
                c.x = 1.0 - c.x - c.width;
            }
        } else {
            g.flip_v = !g.flip_v;
            g.perspective.vertical = -g.perspective.vertical;
            if let Some(c) = &mut g.crop {
                c.y = 1.0 - c.y - c.height;
            }
        }
        g
    }
}

/// The size of the output of a `width` × `height` photo under `geometry`.
pub fn frame_size(width: u32, height: u32, geometry: &Geometry) -> (u32, u32) {
    plan(width, height, geometry).size
}

/// The point of the source that `point` of the output shows, both normalised.
pub fn to_source(width: u32, height: u32, geometry: &Geometry, point: [f32; 2]) -> [f32; 2] {
    let plan = plan(width, height, geometry);
    let [x, y] = point.map(f64::from);
    let [u, v] = project(
        &plan.to_source,
        [x * f64::from(plan.size.0), y * f64::from(plan.size.1)],
    );
    [
        (u / f64::from(width)) as f32,
        (v / f64::from(height)) as f32,
    ]
}

/// The point of the output that shows `point` of the source, both normalised, the inverse of
/// [`to_source`]. It lies outside 0–1 for a point the crop leaves out.
pub fn from_source(width: u32, height: u32, geometry: &Geometry, point: [f32; 2]) -> [f32; 2] {
    let plan = plan(width, height, geometry);
    let [u, v] = point.map(f64::from);
    let [x, y] = project(
        &inverse(&plan.to_source),
        [u * f64::from(width), v * f64::from(height)],
    );
    [
        (x / f64::from(plan.size.0)) as f32,
        (y / f64::from(plan.size.1)) as f32,
    ]
}

/// `geometry` applied to `src`, the part `frame` says of its photo, into `dst`, which takes the
/// size of the output's part the frame asks for, or of the whole output.
pub(super) fn apply(geometry: &Geometry, frame: &Frame, src: &Rgba32F, dst: &mut Rgba32F) {
    let plan = plan(frame.size.0, frame.size.1, geometry);
    let out = frame.out.unwrap_or([0, 0, plan.size.0, plan.size.1]);
    resample(src, &plan, geometry.warps(), frame.at, out, dst);
}

/// `geometry` applied to `image` in place, the part `frame` says of its photo. A crop alone moves
/// the rows it keeps up in the photo's own buffer, so a save never holds the photo twice for it,
/// while anything else renders from the photo moved out first, since a new size or place of each
/// pixel cannot be written over the pixels still to be read.
pub(super) fn apply_in_place(geometry: &Geometry, frame: &Frame, image: &mut Rgba32F) {
    let plan = plan(frame.size.0, frame.size.1, geometry);
    let [x0, y0] = [plan.to_source[0][2], plan.to_source[1][2]];
    let crops = !geometry.warps()
        && frame.at == (0, 0)
        && frame.out.is_none()
        && plan.to_source == translate(x0, y0)
        && x0.fract() == 0.0
        && y0.fract() == 0.0;
    if !crops {
        return apply(geometry, frame, &std::mem::take(image), image);
    }
    let (x0, y0, from_width) = (x0 as usize, y0 as usize, image.width as usize);
    let (width, height) = (plan.size.0 as usize, plan.size.1 as usize);
    // Each row lands at or before where it was read, below the rows still to be read.
    for row in 0..height {
        let from = ((y0 + row) * from_width + x0) * 4;
        image
            .data
            .copy_within(from..from + width * 4, row * width * 4);
    }
    image.data.truncate(width * height * 4);
    image.data.shrink_to_fit();
    (image.width, image.height) = plan.size;
}

/// The part `[x0, y0, x1, y1]` of a photo of `size` that the output's part `out`, `[x, y, width,
/// height]`, shows, as far as the bicubic's taps reach. A projective map takes the part's
/// corners to the corners of what it shows.
pub(super) fn source_of(
    geometry: &Geometry,
    (width, height): (u32, u32),
    out: [u32; 4],
) -> [i64; 4] {
    let plan = plan(width, height, geometry);
    let [x, y, w, h] = out.map(f64::from);
    let corners =
        [[x, y], [x + w, y], [x, y + h], [x + w, y + h]].map(|p| project(&plan.to_source, p));
    let (xs, ys) = (corners.map(|p| p[0]), corners.map(|p| p[1]));
    let low = |v: [f64; 4]| v.into_iter().fold(f64::INFINITY, f64::min).floor() as i64 - 2;
    let high = |v: [f64; 4]| v.into_iter().fold(f64::NEG_INFINITY, f64::max).ceil() as i64 + 2;
    [low(xs), low(ys), high(xs), high(ys)]
}

/// What a geometry does to a photo of a given size.
struct Plan {
    /// The output's width and height.
    size: (u32, u32),
    /// An output pixel's coordinates to the source's, both from the top left corner with pixel
    /// centres at halves.
    to_source: Mat,
}

fn plan(width: u32, height: u32, g: &Geometry) -> Plan {
    let (w, h) = (f64::from(width), f64::from(height));
    let turns = g.rotate % 4;
    let (tw, th) = if turns % 2 == 1 { (h, w) } else { (w, h) };

    // The turned frame to the source, the flips undone and then the turns.
    let flip = |on: bool, extent: f64| if on { (-1.0, extent) } else { (1.0, 0.0) };
    let ((fx, ox), (fy, oy)) = (flip(g.flip_h, tw), flip(g.flip_v, th));
    let unflip = [[fx, 0.0, ox], [0.0, fy, oy], [0.0, 0.0, 1.0]];
    let unturn = match turns {
        0 => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        1 => [[0.0, 1.0, 0.0], [-1.0, 0.0, h], [0.0, 0.0, 1.0]],
        2 => [[-1.0, 0.0, w], [0.0, -1.0, h], [0.0, 0.0, 1.0]],
        _ => [[0.0, -1.0, w], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
    };

    // The warp and the kept rectangle, both about the turned frame's centre.
    let forward = warp(g, tw, th);
    let [left, top, right, bottom] = kept(g, &forward, tw, th);
    let edge = |v: f64, extent: f64| v.round().clamp(0.0, extent - 1.0);
    let (x0, y0) = (edge(left + tw / 2.0, tw), edge(top + th / 2.0, th));
    let (x1, y1) = (
        (right + tw / 2.0).round().clamp(x0 + 1.0, tw),
        (bottom + th / 2.0).round().clamp(y0 + 1.0, th),
    );

    let to_source = [
        unturn,
        unflip,
        translate(tw / 2.0, th / 2.0),
        inverse(&forward),
        translate(x0 - tw / 2.0, y0 - th / 2.0),
    ]
    .iter()
    .fold(translate(0.0, 0.0), |m, next| mul(&m, next));
    Plan {
        size: ((x1 - x0) as u32, (y1 - y0) as u32),
        to_source,
    }
}

/// The homography from the turned frame to the output, both about the centre: a rotation by
/// `straighten` clockwise, then the keystone, normalised by the half diagonal of the
/// `width` × `height` frame.
fn warp(g: &Geometry, width: f64, height: f64) -> Mat {
    let (sin, cos) = f64::from(g.straighten.clamp(-45.0, 45.0))
        .to_radians()
        .sin_cos();
    let rotate = [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]];
    let travel = |v: f32| KEYSTONE * f64::from(v.clamp(-1.0, 1.0));
    let half_diagonal = width.hypot(height) / 2.0;
    let (kx, ky) = (
        -travel(g.perspective.horizontal) / half_diagonal,
        travel(g.perspective.vertical) / half_diagonal,
    );
    let keystone = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [kx, ky, 1.0]];
    mul(&keystone, &rotate)
}

/// The rectangle kept, as `[left, top, right, bottom]` about the turned frame's centre.
fn kept(g: &Geometry, forward: &Mat, width: f64, height: f64) -> [f64; 4] {
    let (hw, hh) = (width / 2.0, height / 2.0);
    // The warped photo's edges and the frame's own, each as a half-plane n·p ≤ c.
    let corners = [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]].map(|p| project(forward, p));
    let mut planes = vec![
        [1.0, 0.0, hw],
        [-1.0, 0.0, hw],
        [0.0, 1.0, hh],
        [0.0, -1.0, hh],
    ];
    for (i, a) in corners.iter().enumerate() {
        let b = corners[(i + 1) % 4];
        let normal = [b[1] - a[1], a[0] - b[0]];
        let c = normal[0] * a[0] + normal[1] * a[1];
        // The centre lies inside, so the sign of `c` says which side that is.
        let sign = c.signum();
        planes.push([sign * normal[0], sign * normal[1], c.abs()]);
    }

    let [ax, ay] = if g.warps() {
        largest(&planes)
    } else {
        [hw, hh]
    };
    let auto = [-ax, -ay, ax, ay];
    let Some(crop) = g.crop else {
        return auto;
    };
    let (x, y) = (
        f64::from(crop.x) * width - hw,
        f64::from(crop.y) * height - hh,
    );
    let [left, right] = [x, x + f64::from(crop.width) * width].map(|v| v.clamp(-hw, hw));
    let [top, bottom] = [y, y + f64::from(crop.height) * height].map(|v| v.clamp(-hh, hh));
    if !g.warps() {
        return [left, top, right, bottom];
    }
    // Under a warp it shrinks about its centre, keeping its aspect, until it lies inside the
    // warped photo, and one centred off the photo gives way to the largest rectangle.
    let centre = [(left + right) / 2.0, (top + bottom) / 2.0];
    let scale = reach(
        &planes,
        centre,
        [(right - left) / 2.0, (bottom - top) / 2.0],
    )
    .min(1.0);
    if scale <= 0.0 {
        return auto;
    }
    let half = [scale * (right - left) / 2.0, scale * (bottom - top) / 2.0];
    [
        centre[0] - half[0],
        centre[1] - half[1],
        centre[0] + half[0],
        centre[1] + half[1],
    ]
}

/// The half width and height of the largest rectangle centred on the origin inside `planes`.
/// Its area along the boundary is unimodal in the angle of its corner, since the planes bound a
/// convex region, so a golden-section search finds it.
///
/// ponytail: centred, so a keystone, whose largest rectangle sits off the centre, keeps a little
/// less than it could. darktable's ashift searches the centre too, with a simplex.
fn largest(planes: &[[f64; 3]]) -> [f64; 2] {
    let corner = |angle: f64| {
        let (sin, cos) = angle.sin_cos();
        let t = reach(planes, [0.0, 0.0], [cos, sin]);
        [t * cos, t * sin]
    };
    let area = |angle: f64| {
        let [x, y] = corner(angle);
        x * y
    };
    let ratio = (5f64.sqrt() - 1.0) / 2.0;
    let (mut a, mut b) = (0.0, FRAC_PI_2);
    for _ in 0..60 {
        let (c, d) = (b - ratio * (b - a), a + ratio * (b - a));
        if area(c) < area(d) {
            a = c;
        } else {
            b = d;
        }
    }
    corner((a + b) / 2.0)
}

/// How many times `half` the rectangle centred at `centre` can be before a corner leaves one of
/// `planes`. The corner furthest along a plane's normal is the one that meets it.
fn reach(planes: &[[f64; 3]], centre: [f64; 2], half: [f64; 2]) -> f64 {
    planes
        .iter()
        .filter_map(|&[nx, ny, c]| {
            let out = nx.abs() * half[0] + ny.abs() * half[1];
            (out > 0.0).then(|| (c - nx * centre[0] - ny * centre[1]) / out)
        })
        .fold(f64::INFINITY, f64::min)
}

fn translate(x: f64, y: f64) -> Mat {
    [[1.0, 0.0, x], [0.0, 1.0, y], [0.0, 0.0, 1.0]]
}

/// The point `m` maps `p` to, divided through.
fn project(m: &Mat, [x, y]: [f64; 2]) -> [f64; 2] {
    let [u, v, w] = m.map(|row| row[0] * x + row[1] * y + row[2]);
    [u / w, v / w]
}

/// `src`, which lies at `at` in the source, sampled for each pixel of the part `out` of the output
/// `plan` describes, with bicubic interpolation where it `warps`, else the nearest pixel, which
/// then sits exactly under each output pixel.
fn resample(
    src: &Rgba32F,
    plan: &Plan,
    warps: bool,
    at: (u32, u32),
    [ox, oy, width, height]: [u32; 4],
    dst: &mut Rgba32F,
) {
    dst.width = width;
    dst.height = height;
    dst.data.resize(width as usize * height as usize * 4, 0.0);
    let (sw, sh) = (src.width as isize, src.height as isize);
    let pixel = |x: isize, y: isize| -> [f32; 4] {
        let i = index(sw, sh, x, y);
        src.data[i..i + 4].try_into().expect("four values")
    };
    let m = &plan.to_source;
    dst.data
        .par_chunks_mut(width as usize * 4)
        .enumerate()
        .for_each(|(row, out)| {
            let y = f64::from(oy) + row as f64 + 0.5;
            for (col, out) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let [u, v] = project(m, [f64::from(ox) + col as f64 + 0.5, y]);
                // Index space of `src`, where pixel centres are whole numbers.
                let (u, v) = (u - 0.5 - f64::from(at.0), v - 0.5 - f64::from(at.1));
                if !warps {
                    *out = pixel(u.round() as isize, v.round() as isize);
                    continue;
                }
                let (x0, y0) = (u.floor(), v.floor());
                let (tx, ty) = ((u - x0) as f32, (v - y0) as f32);
                let (x0, y0) = (x0 as isize, y0 as isize);
                let rgb = bicubic(&src.data, (sw, sh), (x0, y0), [tx, ty]);
                let lerp = |a: f32, b: f32, t: f32| a + t * (b - a);
                let alpha = |y: isize| lerp(pixel(x0, y)[3], pixel(x0 + 1, y)[3], tx);
                *out = [rgb[0], rgb[1], rgb[2], lerp(alpha(y0), alpha(y0 + 1), ty)];
            }
        });
}

/// Where pixel `(x, y)` of a `w` × `h` photo starts, the nearest pixel's for one outside it.
pub(super) fn index(w: isize, h: isize, x: isize, y: isize) -> usize {
    (y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize * 4
}

/// Where the 4 × 4 pixels around pixel `(x, y)` of a `w` × `h` photo, from the one before it to
/// the two after, start, column by column and row by row, the nearest pixel's for one outside it.
pub(super) fn taps((w, h): (isize, isize), (x, y): (isize, isize)) -> ([usize; 4], [usize; 4]) {
    let (x0, y0) = (x - 1, y - 1);
    // Inside the photo the clamps change nothing and are skipped.
    if x0 >= 0 && y0 >= 0 && x0 + 3 < w && y0 + 3 < h {
        let (x0, y0, w) = (x0 as usize, y0 as usize, w as usize);
        return (
            std::array::from_fn(|i| (x0 + i) * 4),
            std::array::from_fn(|j| (y0 + j) * w * 4),
        );
    }
    (
        std::array::from_fn(|i| index(w, h, x0 + i as isize, 0)),
        std::array::from_fn(|j| index(w, h, 0, y0 + j as isize)),
    )
}

/// `data`, a `w` × `h` photo, by Catmull-Rom over the 4 × 4 pixels around the point `t` of the way
/// from pixel `(x, y)` to the next along each axis, which lens correction and the warp both
/// sample with.
#[inline]
pub(super) fn bicubic(
    data: &[f32],
    size: (isize, isize),
    at: (isize, isize),
    t: [f32; 2],
) -> [f32; 4] {
    let (wx, wy) = (catmull_rom(t[0]), catmull_rom(t[1]));
    let (xs, rows) = taps(size, at);
    let mut sum = [0.0; 4];
    for (row, wy) in rows.iter().zip(wy) {
        for (x, wx) in xs.iter().zip(wx) {
            let p = &data[row + x..row + x + 4];
            for c in 0..4 {
                sum[c] += wy * wx * p[c];
            }
        }
    }
    sum
}

/// The Catmull-Rom weights of the four samples around a point `t` past the second of them (Keys'
/// cubic convolution with a = −0.5), which reproduce a straight line exactly.
pub(super) fn catmull_rom(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        (-t3 + 2.0 * t2 - t) / 2.0,
        (3.0 * t3 - 5.0 * t2 + 2.0) / 2.0,
        (-3.0 * t3 + 4.0 * t2 + t) / 2.0,
        (t3 - t2) / 2.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::develop::tests::paint;

    /// A `width` × `height` photo whose pixels count up from 0 in red, alpha 1.
    fn counted(width: u32, height: u32) -> Rgba32F {
        paint(width, height, |x, y| [(y * width + x) as f32, 0.0, 0.0])
    }

    fn render(src: &Rgba32F, g: &Geometry) -> Rgba32F {
        let mut out = Rgba32F::default();
        apply(g, &Frame::of(src), src, &mut out);
        out
    }

    fn reds(img: &Rgba32F) -> Vec<f32> {
        img.data.iter().step_by(4).copied().collect()
    }

    /// A source point lands where the screen turn or mirror of the output would put it, crop,
    /// straighten and keystone included.
    #[test]
    fn a_turn_or_a_mirror_moves_the_output_as_the_screen_sees_it() {
        let (w, h) = (6000, 4000);
        let busy = Geometry {
            rotate: 1,
            flip_h: true,
            straighten: 3.0,
            perspective: Perspective {
                vertical: 0.3,
                horizontal: -0.2,
            },
            crop: Some(Crop {
                x: 0.1,
                y: 0.2,
                width: 0.5,
                height: 0.6,
            }),
            ..Geometry::default()
        };
        let auto = Geometry { crop: None, ..busy };
        for g in [busy, auto, Geometry::default()] {
            for s in [[0.5, 0.5], [0.4, 0.6], [0.55, 0.45]] {
                let [x, y] = from_source(w, h, &g, s);
                let moved = [
                    (g.turned(true), [1.0 - y, x]),
                    (g.turned(false), [y, 1.0 - x]),
                    (g.mirrored(true), [1.0 - x, y]),
                    (g.mirrored(false), [x, 1.0 - y]),
                ];
                for (moved, want) in moved {
                    let got = from_source(w, h, &moved, s);
                    assert!(
                        (got[0] - want[0]).abs() < 1e-3 && (got[1] - want[1]).abs() < 1e-3,
                        "{g:?} → {moved:?}: {got:?} for {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn quarter_turns_and_flips_move_whole_pixels() {
        // 0 1 2
        // 3 4 5
        let src = counted(3, 2);
        let turned = |rotate, flip_h, flip_v| {
            let g = Geometry {
                rotate,
                flip_h,
                flip_v,
                ..Geometry::default()
            };
            let out = render(&src, &g);
            ((out.width, out.height), reds(&out))
        };
        assert_eq!(
            turned(1, false, false),
            ((2, 3), vec![3., 0., 4., 1., 5., 2.])
        );
        assert_eq!(
            turned(2, false, false),
            ((3, 2), vec![5., 4., 3., 2., 1., 0.])
        );
        assert_eq!(
            turned(3, false, false),
            ((2, 3), vec![2., 5., 1., 4., 0., 3.])
        );
        assert_eq!(
            turned(0, true, false),
            ((3, 2), vec![2., 1., 0., 5., 4., 3.])
        );
        assert_eq!(
            turned(0, false, true),
            ((3, 2), vec![3., 4., 5., 0., 1., 2.])
        );
        // The flip comes after the turn, so it mirrors what the turned photo shows.
        assert_eq!(
            turned(1, true, false),
            ((2, 3), vec![0., 3., 1., 4., 2., 5.])
        );

        let quarter = Geometry {
            rotate: 1,
            ..Geometry::default()
        };
        let four = (0..4).fold(src.clone(), |img, _| render(&img, &quarter));
        assert_eq!(four, src);
        assert!(
            Geometry {
                rotate: 4,
                ..Geometry::default()
            }
            .is_identity()
        );
    }

    #[test]
    fn an_explicit_crop_keeps_its_pixels() {
        let src = counted(10, 8);
        let g = Geometry {
            crop: Some(Crop {
                x: 0.2,
                y: 0.25,
                width: 0.5,
                height: 0.5,
            }),
            ..Geometry::default()
        };
        assert_eq!(frame_size(10, 8, &g), (5, 4));
        let out = render(&src, &g);
        let want: Vec<f32> = (2..6)
            .flat_map(|y| (2..7).map(move |x| (y * 10 + x) as f32))
            .collect();
        assert_eq!(reds(&out), want);
        // A save crops in place, to the same pixels.
        let in_place = |g: &Geometry| {
            let mut image = src.clone();
            apply_in_place(g, &Frame::of(&src), &mut image);
            image
        };
        assert_eq!(in_place(&g), out);
        // The crop's top left corner is the source's pixel (2, 2), whose top left is (0.2, 0.25).
        let back = to_source(10, 8, &g, [0.0, 0.0]);
        assert!((back[0] - 0.2).abs() < 1e-6 && (back[1] - 0.25).abs() < 1e-6);
        let there = from_source(10, 8, &g, [0.7, 0.75]);
        assert!((there[0] - 1.0).abs() < 1e-6 && (there[1] - 1.0).abs() < 1e-6);

        // A crop past the frame is cut at its edge.
        let past = Geometry {
            crop: Some(Crop {
                x: 0.8,
                y: 0.0,
                width: 0.5,
                height: 1.0,
            }),
            ..Geometry::default()
        };
        let out = render(&src, &past);
        assert_eq!((out.width, out.height), (2, 8));
        let want: Vec<f32> = (0..8)
            .flat_map(|y| (8..10).map(move |x| (y * 10 + x) as f32))
            .collect();
        assert_eq!(reds(&out), want);
        assert_eq!(in_place(&past), out);
    }

    /// The warp path is skipped at a straighten and perspective of 0, so it is run here by force
    /// through the identity plan.
    #[test]
    fn a_warp_of_zero_is_the_identity() {
        let src = counted(7, 5);
        for g in [
            Geometry {
                straighten: 0.0,
                ..Geometry::default()
            },
            Geometry {
                perspective: Perspective::default(),
                ..Geometry::default()
            },
        ] {
            assert_eq!(frame_size(7, 5, &g), (7, 5));
            let mut out = Rgba32F::default();
            resample(&src, &plan(7, 5, &g), true, (0, 0), [0, 0, 7, 5], &mut out);
            assert_eq!(out, src);
        }
    }

    /// The largest rectangle inside a `w` × `h` frame turned by θ, the closed form for the
    /// rectangle touched on all four sides (w ≥ h and h > w·sin 2θ).
    #[test]
    fn a_small_straighten_crops_to_the_inscribed_rectangle() {
        let (w, h, degrees) = (300u32, 200u32, 2.0f32);
        let g = Geometry {
            straighten: degrees,
            ..Geometry::default()
        };
        let t = f64::from(degrees).to_radians();
        let (fw, fh) = (f64::from(w), f64::from(h));
        let want = (
            (fw * t.cos() - fh * t.sin()) / (2.0 * t).cos(),
            (fh * t.cos() - fw * t.sin()) / (2.0 * t).cos(),
        );
        let (gw, gh) = frame_size(w, h, &g);
        assert!(
            (f64::from(gw) - want.0).abs() <= 1.0 && (f64::from(gh) - want.1).abs() <= 1.0,
            "{gw}×{gh} for {want:?}"
        );
    }

    #[test]
    fn a_keystone_maps_the_corners_as_the_homography_says() {
        let g = Geometry {
            perspective: Perspective {
                vertical: 1.0,
                horizontal: 0.0,
            },
            ..Geometry::default()
        };
        // A 100 × 100 frame's half diagonal is 50√2, so a corner's denominator is 1 ∓ 0.5/√2.
        let forward = warp(&g, 100.0, 100.0);
        let top = 50.0 / (1.0 - 0.5 / 2f64.sqrt());
        let bottom = 50.0 / (1.0 + 0.5 / 2f64.sqrt());
        for (corner, want) in [
            ([-50.0, -50.0], [-top, -top]),
            ([50.0, -50.0], [top, -top]),
            ([50.0, 50.0], [bottom, bottom]),
            ([-50.0, 50.0], [-bottom, bottom]),
        ] {
            let got = project(&forward, corner);
            assert!(
                (got[0] - want[0]).abs() < 1e-9 && (got[1] - want[1]).abs() < 1e-9,
                "{corner:?}: {got:?} for {want:?}"
            );
        }
    }

    /// A ramp holds each pixel's own coordinates, which bicubic interpolation reproduces exactly,
    /// so the render shows where each output pixel was sampled.
    #[test]
    fn a_warp_samples_where_to_source_says_inside_the_photo() {
        let (w, h) = (120u32, 80u32);
        let src = paint(w, h, |x, y| [x as f32 + 0.5, y as f32 + 0.5, 0.0]);
        let g = Geometry {
            straighten: -3.0,
            perspective: Perspective {
                vertical: 0.6,
                horizontal: -0.3,
            },
            ..Geometry::default()
        };
        let out = render(&src, &g);
        assert_eq!((out.width, out.height), frame_size(w, h, &g));
        for [x, y] in [[0.25, 0.25], [0.75, 0.3], [0.5, 0.5], [0.3, 0.8]] {
            let (col, row) = (
                (x * out.width as f32) as usize,
                (y * out.height as f32) as usize,
            );
            let at = [
                (col as f32 + 0.5) / out.width as f32,
                (row as f32 + 0.5) / out.height as f32,
            ];
            let [u, v] = to_source(w, h, &g, at);
            let i = (row * out.width as usize + col) * 4;
            let got = [out.data[i], out.data[i + 1]];
            let want = [u * w as f32, v * h as f32];
            assert!(
                (got[0] - want[0]).abs() < 1e-2 && (got[1] - want[1]).abs() < 1e-2,
                "{got:?} for {want:?}"
            );
        }
        // Every corner of the output shows the photo, and one of them touches its edge.
        let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]
            .map(|p| to_source(w, h, &g, p).map(|v| v.clamp(-1.0, 2.0)));
        let margin = corners
            .iter()
            .flat_map(|[u, v]| {
                [
                    u * w as f32,
                    (1.0 - u) * w as f32,
                    v * h as f32,
                    (1.0 - v) * h as f32,
                ]
            })
            .fold(f32::INFINITY, f32::min);
        assert!((-0.5..1.0).contains(&margin), "{corners:?}");
    }

    #[test]
    fn a_crop_past_the_warped_photo_shrinks_about_its_centre() {
        let g = Geometry {
            straighten: 10.0,
            crop: Some(Crop {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 0.5,
            }),
            ..Geometry::default()
        };
        let (w, h) = frame_size(300, 200, &g);
        // It keeps its aspect, 300 × 100, and its corners lie on the photo to within the half
        // pixel the rounding to whole pixels moves them.
        assert!((f64::from(w) / f64::from(h) - 3.0).abs() < 0.05, "{w}×{h}");
        for p in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
            let [u, v] = to_source(300, 200, &g, p);
            let (u, v) = (u * 300.0, v * 200.0);
            assert!(
                (-0.5..=300.5).contains(&u) && (-0.5..=200.5).contains(&v),
                "{u}, {v}"
            );
        }
    }
}

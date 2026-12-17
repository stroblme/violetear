//! Retouching on the source photo, heal and clone spots in their order, then red-eye.
//!
//! Every disc fades out over the feather inside its radius, a smoothstep. Clone copies the source
//! disc as it is. Heal is a frequency separation, the source's details over the destination's own
//! smooth light, which comes from the ring around the disc blurred inwards (a normalised
//! convolution, Knutsson and Westin 1993), so a blemish inside the disc leaves no trace and the
//! patch meets its surroundings without a seam. Red-eye pulls the red of a pixel whose red
//! dominates towards the mean of its green and blue, after GEGL's red-eye-removal, which GIMP's
//! Red Eye Removal filter runs.
//!
//! Centres are normalised to the source's width and height, and radii and the feather to its
//! short edge, so spots stay on the content whatever the geometry and land in the same place on a
//! preview and on the whole photo.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::{Frame, Rgba32F};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Retouch {
    pub spots: Vec<Spot>,
    pub red_eye: Vec<Disc>,
    /// How far inside each disc's radius it starts to fade out, in the photo's short edge.
    pub feather: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub kind: SpotKind,
    /// The disc painted over.
    pub dst: Disc,
    /// The centre of the disc painted from, of the same radius.
    pub src: [f32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpotKind {
    Heal,
    Clone,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Disc {
    pub centre: [f32; 2],
    pub radius: f32,
}

impl Retouch {
    pub(super) fn is_identity(&self) -> bool {
        self.spots.is_empty() && self.red_eye.is_empty()
    }
}

/// How far out the ring a heal takes its light from reaches, in radii.
const RING: f32 = 1.5;

/// Where red-eye starts and reaches full strength, in how far red exceeds the mean of green and
/// blue, `(r − gb) / (r + gb)`: red at 3 and 5.7 times that mean in linear light, about 1.6 and
/// 2.2 times in sRGB levels, around GEGL's default of twice.
const REDNESS: [f32; 2] = [0.5, 0.7];

/// `retouch` on `image`, the part `frame` says of its photo.
pub(super) fn apply(retouch: &Retouch, frame: &Frame, image: &mut Rgba32F) {
    let (w, h) = (frame.size.0 as f32, frame.size.1 as f32);
    let short = w.min(h);
    let (ax, ay) = (frame.at.0 as f32, frame.at.1 as f32);
    let px = |[x, y]: [f32; 2]| [x * w - ax, y * h - ay];
    let feather = retouch.feather.max(0.0) * short;
    for spot in &retouch.spots {
        let disc = Circle {
            centre: px(spot.dst.centre),
            radius: spot.dst.radius * short,
            feather,
        };
        let [sx, sy] = px(spot.src);
        let offset = [
            (sx - disc.centre[0]).round() as isize,
            (sy - disc.centre[1]).round() as isize,
        ];
        match spot.kind {
            SpotKind::Clone => clone(image, &disc, offset),
            SpotKind::Heal => heal(image, &disc, offset),
        }
    }
    for disc in &retouch.red_eye {
        let disc = Circle {
            centre: px(disc.centre),
            radius: disc.radius * short,
            feather,
        };
        red_eye(image, &disc);
    }
}

/// The part `[x0, y0, x1, y1]` of a photo of `size` that the spots read to retouch its part
/// `rect`: each disc whose spot reaches into it with the disc's own surroundings and its source,
/// and so on for the spots under those, as a heal blurs as far as its region reaches.
///
/// ponytail: one rectangle around them all, so a source far from the part grows it towards the
/// whole photo. A part per source, read beside the main one, would keep it to the view.
pub(super) fn reach(retouch: &Retouch, (width, height): (u32, u32), rect: [i64; 4]) -> [i64; 4] {
    let (w, h) = (width as f32, height as f32);
    let short = w.min(h);
    let around = |[x, y]: [f32; 2], r: f32| {
        let [x, y] = [x * w, y * h];
        [
            (x - r).floor(),
            (y - r).floor(),
            (x + r).ceil(),
            (y + r).ceil(),
        ]
        .map(|v| v as i64)
    };
    let meets = |a: [i64; 4], b: [i64; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
    let union = |a: [i64; 4], b: [i64; 4]| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    };
    let mut rect = rect;
    loop {
        let before = rect;
        for spot in &retouch.spots {
            let r = spot.dst.radius * short;
            // A heal's region, the ring and three of its blur's sigmas, else the disc itself.
            let reach = match spot.kind {
                SpotKind::Heal => RING * r + 1.5 * r,
                SpotKind::Clone => r,
            } + 2.0;
            if meets(around(spot.dst.centre, r + 1.0), rect) {
                rect = union(
                    rect,
                    union(around(spot.dst.centre, reach), around(spot.src, reach)),
                );
            }
        }
        if rect == before {
            return rect;
        }
    }
}

/// A disc in pixels, with its feather.
struct Circle {
    centre: [f32; 2],
    radius: f32,
    feather: f32,
}

impl Circle {
    /// How much of an edit the pixel `(x, y)` takes, 1 inside the feather and 0 outside.
    fn mask(&self, x: isize, y: isize) -> f32 {
        let d = self.distance(x, y);
        let feather = self.feather.min(self.radius);
        if d >= self.radius {
            return 0.0;
        }
        if feather <= 0.0 {
            return 1.0;
        }
        let t = ((self.radius - d) / feather).min(1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// From pixel `(x, y)`'s centre.
    fn distance(&self, x: isize, y: isize) -> f32 {
        (x as f32 + 0.5 - self.centre[0]).hypot(y as f32 + 0.5 - self.centre[1])
    }

    /// The pixels within `reach` of the centre, as a top left corner and a size, `None` where they
    /// miss the photo.
    fn bounds(&self, reach: f32, image: &Rgba32F) -> Option<Region> {
        let lo = |c: f32, extent: u32| ((c - reach).floor() as isize).clamp(0, extent as isize);
        let hi = |c: f32, extent: u32| ((c + reach).ceil() as isize).clamp(0, extent as isize);
        let (x0, y0) = (
            lo(self.centre[0], image.width),
            lo(self.centre[1], image.height),
        );
        let (x1, y1) = (
            hi(self.centre[0], image.width),
            hi(self.centre[1], image.height),
        );
        (x1 > x0 && y1 > y0).then_some(Region {
            x0,
            y0,
            width: (x1 - x0) as usize,
            height: (y1 - y0) as usize,
        })
    }
}

#[derive(Clone, Copy)]
struct Region {
    x0: isize,
    y0: isize,
    width: usize,
    height: usize,
}

impl Region {
    fn pixels(self) -> impl Iterator<Item = (usize, isize, isize)> {
        (0..self.width * self.height).map(move |i| {
            let (x, y) = (i % self.width, i / self.width);
            (i, self.x0 + x as isize, self.y0 + y as isize)
        })
    }

    /// The pixels of `image` under this region moved by `offset`, those off the photo taken
    /// from its nearest edge.
    fn read(self, image: &Rgba32F, offset: [isize; 2]) -> Vec<[f32; 4]> {
        self.pixels()
            .map(|(_, x, y)| *pixel(image, x + offset[0], y + offset[1]))
            .collect()
    }
}

fn pixel(image: &Rgba32F, x: isize, y: isize) -> &[f32; 4] {
    let x = x.clamp(0, image.width as isize - 1) as usize;
    let y = y.clamp(0, image.height as isize - 1) as usize;
    let i = (y * image.width as usize + x) * 4;
    image.data[i..i + 4].try_into().expect("four values")
}

fn pixel_mut(image: &mut Rgba32F, x: isize, y: isize) -> &mut [f32; 4] {
    let i = (y as usize * image.width as usize + x as usize) * 4;
    (&mut image.data[i..i + 4]).try_into().expect("four values")
}

/// Each pixel of the disc blended towards `edited`, by its mask, alpha kept.
fn blend(image: &mut Rgba32F, disc: &Circle, region: Region, edited: impl Fn(usize) -> [f32; 3]) {
    for (i, x, y) in region.pixels() {
        let m = disc.mask(x, y);
        if m > 0.0 {
            let rgb = edited(i);
            let p = pixel_mut(image, x, y);
            for c in 0..3 {
                // Exact at a mask of 1, where a clone copies its source unchanged.
                p[c] = p[c] * (1.0 - m) + rgb[c] * m;
            }
        }
    }
}

fn clone(image: &mut Rgba32F, disc: &Circle, offset: [isize; 2]) {
    let Some(region) = disc.bounds(disc.radius, image) else {
        return;
    };
    // Read before any write, so a source that overlaps the destination is copied as it was.
    let src = region.read(image, offset);
    blend(image, disc, region, |i| [src[i][0], src[i][1], src[i][2]]);
}

/// The source's details, itself less its blur, over the ring's light blurred into the disc.
///
/// ponytail: the blur fills the disc with a weighted mean of the ring, which is smooth but not
/// the smoothest fill. Poisson blending (Pérez et al. 2003), a Laplace solve of the difference
/// over the disc as darktable's heal (`src/common/heal.c`, after GIMP's healing tool) does, is
/// the upgrade where a heal across a gradient shows.
fn heal(image: &mut Rgba32F, disc: &Circle, offset: [isize; 2]) {
    let sigma = disc.radius / 2.0;
    // The ring, and as far again as three of the blur's sigmas reach.
    let reach = RING * disc.radius + 3.0 * sigma;
    let Some(region) = disc.bounds(reach, image) else {
        return;
    };
    let src = region.read(image, offset);
    let dst = region.read(image, [0, 0]);
    let detail: Vec<[f32; 3]> = {
        let blurred = blur(src.clone(), region.width, sigma);
        src.iter()
            .zip(blurred)
            .map(|(s, b)| [s[0] - b[0], s[1] - b[1], s[2] - b[2]])
            .collect()
    };
    let ring: Vec<[f32; 4]> = region
        .pixels()
        .map(|(i, x, y)| {
            let d = disc.distance(x, y);
            let w = if (disc.radius..=RING * disc.radius).contains(&d) {
                1.0
            } else {
                0.0
            };
            let p = dst[i];
            [w * p[0], w * p[1], w * p[2], w]
        })
        .collect();
    let light = blur(ring, region.width, sigma);
    blend(image, disc, region, |i| {
        let [r, g, b, w] = light[i];
        // A disc too small for the blur to reach its ring keeps its own light.
        let base = if w > 0.0 {
            [r / w, g / w, b / w]
        } else {
            [dst[i][0], dst[i][1], dst[i][2]]
        };
        std::array::from_fn(|c| base[c] + detail[i][c])
    });
}

/// `data`, rows of `width` pixels, blurred by three passes of a box filter each way, which come
/// within a few per cent of a Gaussian of `sigma` (Wells 1986) at a cost that does not grow with
/// it, so a large spot on the whole photo stays quick. The edges repeat their last pixel.
fn blur(mut data: Vec<[f32; 4]>, width: usize, sigma: f32) -> Vec<[f32; 4]> {
    let height = data.len() / width;
    // Three boxes of 2k + 1 pixels have a variance of k(k + 1).
    let k = (((1.0 + 4.0 * sigma * sigma).sqrt() - 1.0) / 2.0)
        .round()
        .max(1.0) as usize;
    for (w, h) in [(width, height), (height, width)] {
        data.par_chunks_mut(w).for_each(|row| {
            let mut line = row.to_vec();
            for _ in 0..3 {
                box_pass(&line, row, k);
                line.copy_from_slice(row);
            }
        });
        data = transpose(&data, w, h);
    }
    data
}

/// `line` averaged over `2k + 1` pixels into `out`.
fn box_pass(line: &[[f32; 4]], out: &mut [[f32; 4]], k: usize) {
    let n = line.len() as isize;
    let at = |i: isize| line[i.clamp(0, n - 1) as usize];
    let scale = 1.0 / (2 * k + 1) as f32;
    let mut sum = [0.0f32; 4];
    for i in -(k as isize)..=k as isize {
        let p = at(i);
        for c in 0..4 {
            sum[c] += p[c];
        }
    }
    for (i, out) in out.iter_mut().enumerate() {
        let i = i as isize;
        *out = sum.map(|v| v * scale);
        let (add, sub) = (at(i + k as isize + 1), at(i - k as isize));
        for c in 0..4 {
            sum[c] += add[c] - sub[c];
        }
    }
}

/// Rows of `width` pixels, `height` of them, turned into rows of `height`.
fn transpose(data: &[[f32; 4]], width: usize, height: usize) -> Vec<[f32; 4]> {
    (0..width * height)
        .map(|i| data[(i % height) * width + i / height])
        .collect()
}

fn red_eye(image: &mut Rgba32F, disc: &Circle) {
    let Some(region) = disc.bounds(disc.radius, image) else {
        return;
    };
    let [lo, hi] = REDNESS;
    for (_, x, y) in region.pixels() {
        let m = disc.mask(x, y);
        let p = pixel_mut(image, x, y);
        let gb = (p[1] + p[2]) / 2.0;
        if m <= 0.0 || p[0] + gb <= 0.0 {
            continue;
        }
        let t = (((p[0] - gb) / (p[0] + gb) - lo) / (hi - lo)).clamp(0.0, 1.0);
        p[0] += m * t * t * (3.0 - 2.0 * t) * (gb - p[0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::develop::tests::{noise, paint};

    fn at(image: &Rgba32F, x: u32, y: u32) -> [f32; 4] {
        *pixel(image, x as isize, y as isize)
    }

    #[test]
    fn a_clone_copies_the_source_into_the_destination() {
        let mut image = paint(100, 50, |x, y| [noise(x, y, 0), noise(y, x, 0), 0.5]);
        let before = image.clone();
        let retouch = Retouch {
            spots: vec![Spot {
                kind: SpotKind::Clone,
                dst: Disc {
                    centre: [0.25, 0.5],
                    radius: 0.2,
                },
                src: [0.75, 0.5],
            }],
            feather: 0.05,
            ..Retouch::default()
        };
        apply(&retouch, &Frame::of(&image), &mut image);
        // Inside the feather, 7.5 pixels from the centre, every pixel is the one 50 to its right.
        for y in 20..30 {
            for x in 20..30 {
                assert_eq!(at(&image, x, y), at(&before, x + 50, y), "({x}, {y})");
            }
        }
        // Outside the radius nothing moved.
        assert_eq!(at(&image, 25, 2), at(&before, 25, 2));
        assert_eq!(at(&image, 40, 25), at(&before, 40, 25));
    }

    /// The left half is flat with a blemish, the right half noise over another colour.
    #[test]
    fn a_heal_takes_the_light_around_it_and_the_texture_of_its_source() {
        let (flat, under) = ([0.2, 0.3, 0.4], [0.6, 0.5, 0.2]);
        let mut image = paint(200, 100, |x, y| {
            if x >= 100 {
                under.map(|v| v + 0.05 * noise(x, y, 0))
            } else if (x as f32 - 49.5).hypot(y as f32 - 49.5) < 8.0 {
                [0.8, 0.1, 0.1]
            } else {
                flat
            }
        });
        let source = image.clone();
        let retouch = Retouch {
            spots: vec![Spot {
                kind: SpotKind::Heal,
                dst: Disc {
                    centre: [0.25, 0.5],
                    radius: 0.12,
                },
                src: [0.75, 0.5],
            }],
            feather: 0.02,
            ..Retouch::default()
        };
        apply(&retouch, &Frame::of(&image), &mut image);

        // The pixels within 8 of the centre, where the blemish was, well inside the feather.
        let inside: Vec<(u32, u32)> = (42..58)
            .flat_map(|y| (42..58).map(move |x| (x, y)))
            .filter(|&(x, y)| (x as f32 - 49.5).hypot(y as f32 - 49.5) < 8.0)
            .collect();
        let n = inside.len() as f32;
        for (c, want) in flat.iter().enumerate() {
            let mean = inside
                .iter()
                .map(|&(x, y)| at(&image, x, y)[c])
                .sum::<f32>()
                / n;
            assert!((mean - want).abs() < 0.01, "{c}: {mean} for {want}");
        }
        // What remains around that mean is the source's noise, pixel for pixel.
        let (mut cov, mut var_h, mut var_s) = (0.0, 0.0, 0.0);
        for &(x, y) in &inside {
            let h = at(&image, x, y)[1] - flat[1];
            let s = at(&source, x + 100, y)[1] - under[1];
            cov += h * s;
            var_h += h * h;
            var_s += s * s;
        }
        let correlation = cov / (var_h * var_s).sqrt();
        assert!(correlation > 0.9, "{correlation}");
        assert!(var_h > 0.5 * var_s, "{var_h} against {var_s}");
    }

    #[test]
    fn red_eye_takes_the_red_out_of_a_red_disc_and_leaves_a_grey_one() {
        let mut image = paint(60, 30, |x, _| {
            if x < 30 {
                [0.6, 0.05, 0.04]
            } else {
                [0.3, 0.3, 0.3]
            }
        });
        let before = image.clone();
        let disc = |x| Disc {
            centre: [x, 0.5],
            radius: 0.4,
        };
        let retouch = Retouch {
            red_eye: vec![disc(0.25), disc(0.75)],
            feather: 0.1,
            ..Retouch::default()
        };
        apply(&retouch, &Frame::of(&image), &mut image);
        let red = at(&image, 15, 15);
        assert!((red[0] - 0.045).abs() < 1e-6, "{red:?}");
        assert_eq!((red[1], red[2]), (0.05, 0.04));
        for (x, y) in (30..60).flat_map(|x| (0..30).map(move |y| (x, y))) {
            assert_eq!(at(&image, x, y), at(&before, x, y));
        }
    }
}

//! Retouching on the source photo, heal and clone spots in their order, then red-eye.
//!
//! Every disc fades out over the feather inside its radius, a smoothstep. Clone copies the source
//! disc as it is. Heal is Poisson blending (Pérez, Gangnet and Blake, SIGGRAPH 2003), as darktable
//! and GIMP heal: the source plus the smoothest light that takes it to the destination all around
//! the disc's rim, so a blemish inside the disc leaves no trace and the patch meets a gradient or
//! an edge of light without a seam. They solve for that light step by step, while on a disc
//! Poisson's integral gives it at once, a mean of the rim by its distance squared. Red-eye pulls
//! the red of a pixel whose red dominates towards the mean of its green and blue, after GEGL's
//! red-eye-removal, which GIMP's Red Eye Removal filter runs.
//!
//! Centres are normalised to the source's width and height, and radii and the feather to its
//! short edge, so spots stay on the content whatever the geometry and land in the same place on a
//! preview and on the whole photo.

use std::f32::consts::TAU;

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

/// The arcs a heal reads the rim of its disc in.
const ARCS: usize = 128;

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
/// and so on for the spots under those.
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
            let reach = match spot.kind {
                SpotKind::Heal => r + rim(r),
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
        let mut read = vec![[0.0; 4]; self.width * self.height];
        let rows = read.par_chunks_mut(self.width).enumerate();
        rows.for_each(|(row, read)| {
            let y = self.y0 + row as isize + offset[1];
            for (x, read) in read.iter_mut().enumerate() {
                *read = *pixel(image, self.x0 + x as isize + offset[0], y);
            }
        });
        read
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

/// Each pixel of the disc blended towards the region's pixels `edited` by its mask, alpha kept.
fn blend(image: &mut Rgba32F, disc: &Circle, region: Region, edited: &[[f32; 4]]) {
    let rows = (image.data.par_chunks_mut(4 * image.width as usize)).skip(region.y0 as usize);
    let rows = rows.zip(edited.par_chunks(region.width)).enumerate();
    rows.for_each(|(row, (pixels, edited))| {
        let pixels = &mut pixels.as_chunks_mut::<4>().0[region.x0 as usize..];
        for (x, (p, rgb)) in pixels.iter_mut().zip(edited).enumerate() {
            let m = disc.mask(region.x0 + x as isize, region.y0 + row as isize);
            if m > 0.0 {
                for c in 0..3 {
                    // Exact at a mask of 1, where a clone copies its source unchanged.
                    p[c] = p[c] * (1.0 - m) + rgb[c] * m;
                }
            }
        }
    });
}

fn clone(image: &mut Rgba32F, disc: &Circle, offset: [isize; 2]) {
    let Some(region) = disc.bounds(disc.radius, image) else {
        return;
    };
    // Read before any write, so a source that overlaps the destination is copied as it was.
    let src = region.read(image, offset);
    blend(image, disc, region, &src);
}

/// How wide the rim outside a disc of `radius` pixels is that a heal meets.
fn rim(radius: f32) -> f32 {
    (radius / 16.0).max(2.0)
}

/// The source plus the light that takes it to the destination, their difference on the rim spread
/// into the disc by Poisson's integral. That is the one harmonic function with the rim's values,
/// and inside a circle a mean of them by one over the squared distance to each.
fn heal(image: &mut Rgba32F, disc: &Circle, offset: [isize; 2]) {
    let width = rim(disc.radius);
    let Some(region) = disc.bounds(disc.radius + width, image) else {
        return;
    };
    let mut healed = region.read(image, offset);
    // Each arc's differences summed, with its pixels counted, the photo's edge cutting some off.
    let mut arcs = [[0.0f32; 4]; ARCS];
    for (i, x, y) in region.pixels() {
        let (dx, dy) = (
            x as f32 + 0.5 - disc.centre[0],
            y as f32 + 0.5 - disc.centre[1],
        );
        let from_rim = (dx * dx + dy * dy).sqrt() - disc.radius;
        if (0.0..width).contains(&from_rim) {
            let turn = dy.atan2(dx) / TAU + 0.5;
            let arc = &mut arcs[(turn * ARCS as f32) as usize % ARCS];
            let dst = pixel(image, x, y);
            for c in 0..3 {
                arc[c] += dst[c] - healed[i][c];
            }
            arc[3] += 1.0;
        }
    }
    let arcs: Vec<([f32; 2], [f32; 4])> = (arcs.into_iter().enumerate())
        .filter(|(_, sum)| sum[3] > 0.0)
        .map(|(i, sum)| {
            let (sin, cos) = (((i as f32 + 0.5) / ARCS as f32 - 0.5) * TAU).sin_cos();
            let r = disc.radius + width / 2.0;
            ([disc.centre[0] + r * cos, disc.centre[1] + r * sin], sum)
        })
        .collect();
    // A disc that covers the whole photo has no rim to meet.
    if !arcs.is_empty() {
        let xs: Vec<f32> = (0..region.width)
            .map(|x| (region.x0 + x as isize) as f32 + 0.5)
            .collect();
        let rows = healed.par_chunks_mut(region.width).enumerate();
        rows.for_each(|(row, healed)| {
            let y = (region.y0 + row as isize) as f32 + 0.5;
            // The row's pixels inside the disc, all that the blend takes.
            let half = (disc.radius.powi(2) - (y - disc.centre[1]).powi(2)).max(0.0);
            let from = xs.partition_point(|x| *x < disc.centre[0] - half.sqrt());
            let to = xs.partition_point(|x| *x <= disc.centre[0] + half.sqrt());
            let (xs, healed) = (&xs[from..to], &mut healed[from..to]);
            let mut light = [(); 4].map(|()| vec![0.0f32; xs.len()]);
            let [r, g, b, w] = light.each_mut().map(|plane| &mut plane[..xs.len()]);
            for ([ax, ay], sum) in &arcs {
                let dy2 = (y - ay).powi(2);
                for x in 0..xs.len() {
                    let near = 1.0 / ((xs[x] - ax).powi(2) + dy2);
                    r[x] += near * sum[0];
                    g[x] += near * sum[1];
                    b[x] += near * sum[2];
                    w[x] += near * sum[3];
                }
            }
            for (x, px) in healed.iter_mut().enumerate() {
                for c in 0..3 {
                    px[c] += light[c][x] / light[3][x];
                }
            }
        });
    }
    blend(image, disc, region, &healed);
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

    /// A spot over a sky that darkens to the right and downwards, healed from beside it where the
    /// light and its slope are others, and one on a horizon healed from along it, where all of the
    /// scene is lighter.
    #[test]
    fn a_heal_meets_a_gradient_and_a_horizon_without_a_seam() {
        let sky = |x: u32, y: u32| {
            let (x, y) = (x as f32 / 300.0, y as f32 / 150.0);
            [0.6 - 0.3 * x * x, 0.5 - 0.2 * x - 0.2 * y, 0.8 - 0.3 * y]
        };
        let horizon = |x: u32, y: u32| {
            let ground = if y < 80 {
                [0.5, 0.6, 0.8]
            } else {
                [0.05, 0.1, 0.1]
            };
            ground.map(|v| v + x as f32 / 1500.0)
        };
        for clean in [&sky as &dyn Fn(u32, u32) -> [f32; 3], &horizon] {
            let before = paint(300, 150, clean);
            let mut image = paint(300, 150, |x, y| {
                match (x as f32 - 80.0).hypot(y as f32 - 80.0) < 8.0 {
                    true => [0.02; 3],
                    false => clean(x, y),
                }
            });
            let retouch = Retouch {
                spots: vec![Spot {
                    kind: SpotKind::Heal,
                    dst: Disc {
                        centre: [80.0 / 300.0, 80.0 / 150.0],
                        radius: 0.2,
                    },
                    src: [200.0 / 300.0, 80.0 / 150.0],
                }],
                feather: 0.01,
                ..Retouch::default()
            };
            apply(&retouch, &Frame::of(&image), &mut image);
            let off = |(a, b): (&f32, &f32)| (a - b).abs();
            let worst = image.data.iter().zip(&before.data).map(off);
            let worst = worst.fold(0.0, f32::max);
            assert!(worst < 0.01, "{worst}");
        }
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

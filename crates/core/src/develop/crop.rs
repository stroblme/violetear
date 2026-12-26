//! The crop tool's rules, which the desktop's loupe and the phone's editor share: where the crop lies
//! on the photo shown uncropped, which of its edges a press takes, and how a drag moves them.
//!
//! A crop is normalised to the turned frame, of which a warp leaves the largest rectangle inside
//! the photo to show ([`region`]), and no drag takes the crop out of that.

use super::Geometry;
use super::geometry::{Crop, uncropped};

/// The crop's aspects, a width over a height, `None` for free and 0 for the photo's own.
pub const ASPECTS: [(&str, Option<f32>); 7] = [
    ("Free", None),
    ("Original", Some(0.0)),
    ("1 : 1", Some(1.0)),
    ("4 : 3", Some(4.0 / 3.0)),
    ("3 : 2", Some(1.5)),
    ("16 : 9", Some(16.0 / 9.0)),
    ("5 : 4", Some(1.25)),
];

/// Which of the crop's edges a drag moves, all four for a move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Edges {
    pub const ALL: Edges = Edges {
        left: true,
        top: true,
        right: true,
        bottom: true,
    };
}

/// A `size` photo's width and height the way `geometry`'s quarter turns stand it.
pub fn turned((w, h): (u32, u32), geometry: &Geometry) -> (u32, u32) {
    if geometry.rotate % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Where the uncropped output of a `size` photo under `geometry` lies in the turned frame the crop
/// is normalised to, as `[x, y, width, height]`: all of it, or under a warp the largest rectangle
/// inside the photo.
pub fn region(size: (u32, u32), geometry: &Geometry) -> [f32; 4] {
    uncropped(size.0, size.1, geometry)
}

/// Where `crop` lies on the uncropped output of a `size` photo under `geometry`, as `[left, top,
/// right, bottom]` in shares of the output.
pub fn shown(size: (u32, u32), geometry: &Geometry, crop: Crop) -> [f32; 4] {
    let [x, y, w, h] = region(size, geometry);
    [
        (crop.x - x) / w,
        (crop.y - y) / h,
        (crop.x + crop.width - x) / w,
        (crop.y + crop.height - y) / h,
    ]
}

/// `geometry`'s crop of a `size` photo, the whole region where it has none.
pub fn of(size: (u32, u32), geometry: &Geometry) -> Crop {
    let [x, y, width, height] = region(size, geometry);
    geometry.crop.unwrap_or(Crop {
        x,
        y,
        width,
        height,
    })
}

/// Which edges of a crop drawn as `[left, top, right, bottom]` a press at `at` takes within
/// `reach`, all four inside it, and a single edge only while the aspect is free.
pub fn grabbed(
    [l, t, r, b]: [f64; 4],
    (x, y): (f64, f64),
    reach: f64,
    locked: bool,
) -> Option<Edges> {
    let (across, down) = (
        (l - reach..=r + reach).contains(&x),
        (t - reach..=b + reach).contains(&y),
    );
    let near = |a: f64, b: f64| (a - b).abs() <= reach;
    let edges = Edges {
        left: down && near(x, l),
        top: across && near(y, t),
        right: down && near(x, r) && !near(x, l),
        bottom: across && near(y, b) && !near(y, t),
    };
    let corner = (edges.left || edges.right) && (edges.top || edges.bottom);
    let edge = edges.left || edges.right || edges.top || edges.bottom;
    let inside = (l..=r).contains(&x) && (t..=b).contains(&y);
    match () {
        _ if corner || (edge && !locked) => Some(edges),
        _ if inside => Some(Edges::ALL),
        _ => None,
    }
}

/// `from` with `edges` moved by `by`, held inside the region of a `size` photo under `geometry`, no
/// smaller than `min` and at `aspect` where one is set, both `by` and `min` in shares of the
/// uncropped output.
pub fn dragged(
    size: (u32, u32),
    geometry: &Geometry,
    from: Crop,
    edges: Edges,
    by: [f64; 2],
    min: [f64; 2],
    aspect: Option<f32>,
) -> Crop {
    let region = region(size, geometry);
    let d = [
        (by[0] * f64::from(region[2])) as f32,
        (by[1] * f64::from(region[3])) as f32,
    ];
    let min = [min[0] as f32 * region[2], min[1] as f32 * region[3]];
    let (tw, th) = turned(size, geometry);
    // The aspect in normalised units, a pixel aspect over the frame's own, the way round the
    // crop stands, which a quarter turn and its undo flip under a held aspect.
    let wide = from.width * tw as f32 >= from.height * th as f32;
    let ratio = aspect.map(|a| {
        let a = if (a >= 1.0) == wide { a } else { 1.0 / a };
        a * th as f32 / tw as f32
    });
    or_as_it_was(moved(from, edges, d, region, min, ratio), from)
}

/// `crop`, or `was` where the two differ by no more than the rounding on the way, so a crop put back
/// where it was is the same one.
fn or_as_it_was(crop: Crop, was: Crop) -> Crop {
    let off = [
        crop.x - was.x,
        crop.y - was.y,
        crop.width - was.width,
        crop.height - was.height,
    ];
    match off.iter().all(|d| d.abs() < 1e-6) {
        true => was,
        false => crop,
    }
}

/// `from` with `edges` moved by `d`, all in the turned frame's normalised units: held inside
/// `region` and no smaller than `min`, and at `ratio`, a width over a height, where one is set.
fn moved(
    from: Crop,
    edges: Edges,
    d: [f32; 2],
    region: [f32; 4],
    min: [f32; 2],
    ratio: Option<f32>,
) -> Crop {
    let [rx, ry, rw, rh] = region;
    let (rx1, ry1) = (rx + rw, ry + rh);
    let (mut x0, mut y0) = (from.x, from.y);
    let (mut x1, mut y1) = (from.x + from.width, from.y + from.height);
    if edges == Edges::ALL {
        let dx = d[0].clamp(rx - x0, (rx1 - x1).max(rx - x0));
        let dy = d[1].clamp(ry - y0, (ry1 - y1).max(ry - y0));
        return Crop {
            x: x0 + dx,
            y: y0 + dy,
            ..from
        };
    }
    if edges.left {
        x0 = (x0 + d[0]).clamp(rx, (x1 - min[0]).max(rx));
    }
    if edges.right {
        x1 = (x1 + d[0]).clamp((x0 + min[0]).min(rx1), rx1);
    }
    if edges.top {
        y0 = (y0 + d[1]).clamp(ry, (y1 - min[1]).max(ry));
    }
    if edges.bottom {
        y1 = (y1 + d[1]).clamp((y0 + min[1]).min(ry1), ry1);
    }
    if let Some(ratio) = ratio {
        // The height follows the width, and both shrink from the corner that stays until the
        // height fits.
        let room = if edges.top { y1 - ry } else { ry1 - y0 };
        let mut w = x1 - x0;
        let mut h = w / ratio;
        if h > room {
            h = room;
            w = h * ratio;
        }
        if edges.left {
            x0 = x1 - w;
        } else {
            x1 = x0 + w;
        }
        if edges.top {
            y0 = y1 - h;
        } else {
            y1 = y0 + h;
        }
    }
    Crop {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }
}

/// `crop` scaled down to fit into `region` and moved the least that takes it inside, its aspect as it
/// was, which the phone's straightening keeps a crop with.
pub fn inside(crop: Crop, [x, y, w, h]: [f32; 4]) -> Crop {
    let scale = (w / crop.width).min(h / crop.height).min(1.0);
    let (width, height) = (crop.width * scale, crop.height * scale);
    // About its own centre, then no further than the region's edges.
    let place = |at: f32, was: f32, now: f32, from: f32, room: f32| {
        (at + (was - now) / 2.0).min(from + room - now).max(from)
    };
    let inside = Crop {
        x: place(crop.x, crop.width, width, x, w),
        y: place(crop.y, crop.height, height, y, h),
        width,
        height,
    };
    or_as_it_was(inside, crop)
}

/// The aspect `crop` has on a `size` photo under `geometry`, its width over its height in pixels.
pub fn ratio(size: (u32, u32), geometry: &Geometry, crop: Crop) -> f32 {
    let (tw, th) = turned(size, geometry);
    crop.width * tw as f32 / (crop.height * th as f32)
}

/// The largest crop of `aspect`, a width over a height in the output's pixels and 0 for the photo's
/// own, centred in the region of a `size` photo under `geometry`, turned to the region's own
/// orientation.
pub fn fitted(size: (u32, u32), geometry: &Geometry, aspect: f32) -> Crop {
    let [rx, ry, rw, rh] = region(size, geometry);
    let (tw, th) = turned(size, geometry);
    let (pw, ph) = (rw * tw as f32, rh * th as f32);
    let aspect = match aspect {
        0.0 => tw as f32 / th as f32,
        aspect => aspect,
    };
    let aspect = if (pw >= ph) == (aspect >= 1.0) {
        aspect
    } else {
        1.0 / aspect
    };
    let (cw, ch) = match pw / ph > aspect {
        true => (ph * aspect, ph),
        false => (pw, pw / aspect),
    };
    let (width, height) = (cw / tw as f32, ch / th as f32);
    Crop {
        x: rx + (rw - width) / 2.0,
        y: ry + (rh - height) / 2.0,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_drag_stays_in_the_region_and_keeps_its_aspect() {
        let from = Crop {
            x: 0.2,
            y: 0.2,
            width: 0.4,
            height: 0.4,
        };
        let region = [0.0, 0.0, 1.0, 1.0];
        let min = [0.05, 0.05];
        let shifted = moved(from, Edges::ALL, [0.7, -0.1], region, min, None);
        assert!((shifted.x - 0.6).abs() < 1e-6 && (shifted.y - 0.1).abs() < 1e-6);
        assert_eq!(shifted.width, 0.4);
        let corner = Edges {
            left: false,
            top: false,
            right: true,
            bottom: true,
        };
        let grown = moved(from, corner, [0.2, 0.0], region, min, Some(1.0));
        assert!((grown.width - 0.6).abs() < 1e-6 && (grown.height - 0.6).abs() < 1e-6);
        let past = moved(from, corner, [0.9, 0.9], region, min, Some(2.0));
        assert!(past.x + past.width <= 1.0 && past.y + past.height <= 1.0 + 1e-6);
        assert!((past.width / past.height - 2.0).abs() < 1e-4);
        let left = Edges {
            left: true,
            top: false,
            right: false,
            bottom: false,
        };
        let thin = moved(from, left, [0.9, 0.0], region, min, None);
        assert!((thin.width - 0.05).abs() < 1e-6);
    }

    /// Whatever the rounding on the way, and against an edge of the region or along the way a held
    /// aspect leaves aside, so the drag is no step to undo.
    #[test]
    fn a_drag_that_moves_nothing_answers_the_crop_it_began_with() {
        let size = (600, 400);
        let geometry = Geometry {
            straighten: 7.3,
            ..Geometry::default()
        };
        let whole = of(size, &geometry);
        let from = Crop {
            x: whole.x,
            y: whole.y + 0.013,
            width: whole.width / 1.7,
            height: whole.height / 1.7,
        };
        let edges = |corner: bool| Edges {
            left: false,
            top: false,
            right: true,
            bottom: corner,
        };
        let held = Some(ratio(size, &geometry, from));
        for (from, edges, by, aspect) in [
            (from, edges(true), [0.0, 0.0], None),
            (from, edges(true), [0.0, 0.0], held),
            (from, edges(true), [0.0, 0.2], held),
            (from, Edges::ALL, [-0.3, 0.0], None),
            (whole, edges(false), [0.3, 0.0], None),
        ] {
            let to = dragged(size, &geometry, from, edges, by, [0.05, 0.05], aspect);
            assert_eq!(to, from, "{edges:?} by {by:?}");
        }
        assert_eq!(inside(from, region(size, &geometry)), from);
    }

    #[test]
    fn a_crop_put_inside_a_region_keeps_its_aspect() {
        let crop = |x, y, width, height| Crop {
            x,
            y,
            width,
            height,
        };
        let region = [0.25, 0.25, 0.5, 0.5];
        // One that is inside stays, one beside it only moves, and one too wide shrinks.
        let lies = crop(0.375, 0.375, 0.25, 0.125);
        assert_eq!(inside(lies, region), lies);
        assert_eq!(
            inside(crop(0.0, 0.375, 0.25, 0.125), region),
            crop(0.25, 0.375, 0.25, 0.125)
        );
        assert_eq!(
            inside(crop(0.0, 0.0, 1.0, 0.5), region),
            crop(0.25, 0.25, 0.5, 0.25)
        );
    }

    /// Under a keystone the uncropped photo lies off the frame's centre, and a crop of all of it
    /// cuts to the same pixels.
    #[test]
    fn a_crop_of_the_whole_region_is_the_uncropped_photo() {
        let size = (6000, 4000);
        let mut geometry = Geometry {
            rotate: 1,
            straighten: 4.0,
            ..Geometry::default()
        };
        geometry.perspective.vertical = 0.7;
        let [x, y, w, h] = region(size, &geometry);
        assert!(y + h / 2.0 < 0.49, "{y} {h}");
        let cropped = Geometry {
            crop: Some(of(size, &geometry)),
            ..geometry
        };
        let corners = |g: &Geometry| {
            [[0.0, 0.0], [1.0, 1.0]]
                .map(|p| crate::develop::geometry::to_source(size.0, size.1, g, p))
        };
        for (a, b) in corners(&cropped)
            .iter()
            .flatten()
            .zip(corners(&geometry).iter().flatten())
        {
            assert!((a - b).abs() < 3e-4, "{a} for {b}");
        }
        // The largest crop of a picked aspect lies inside it.
        let square = fitted(size, &geometry, 1.0);
        assert!(square.x >= x - 1e-6 && square.x + square.width <= x + w + 1e-6);
        assert!(square.y >= y - 1e-6 && square.y + square.height <= y + h + 1e-6);
    }

    /// A 3:2 lock on a landscape photo turned a quarter, which turned its crop to 2:3 along.
    #[test]
    fn a_locked_crop_keeps_the_way_round_a_turn_left_it() {
        let size = (600, 400);
        let geometry = Geometry {
            rotate: 1,
            ..Geometry::default()
        };
        let from = Crop {
            x: 0.1,
            y: 0.1,
            width: 0.5,
            height: 0.5,
        };
        let corner = Edges {
            left: false,
            top: false,
            right: true,
            bottom: true,
        };
        let crop = dragged(
            size,
            &geometry,
            from,
            corner,
            [-0.05, 0.0],
            [0.05; 2],
            Some(1.5),
        );
        let aspect = ratio(size, &geometry, crop);
        assert!((aspect - 2.0 / 3.0).abs() < 1e-4, "{aspect}");
    }
}

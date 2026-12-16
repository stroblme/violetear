//! Where the loupe's tools draw and what a press on them takes: the photo's place on screen,
//! the crop's region in the turned frame, its handles and drags, and the discs.

use super::overlay::Tool;
use colibri_core::develop::geometry::{self, Crop};
use colibri_core::develop::{Geometry, Params, Spot};
use gtk::cairo;

/// Which of the crop's edges a drag moves, all four for a move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Edges {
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

    pub fn cursor(self) -> &'static str {
        match (self.left, self.top, self.right, self.bottom) {
            (true, true, true, true) => "move",
            (true, true, _, _) | (_, _, true, true) => "nwse-resize",
            (true, _, _, true) | (_, true, true, _) => "nesw-resize",
            (true, _, _, _) | (_, _, true, _) => "ew-resize",
            _ => "ns-resize",
        }
    }
}

/// What the drag under way holds, with where it was when the drag began.
#[derive(Debug, Clone, Copy)]
pub(super) enum Grab {
    Crop {
        edges: Edges,
        from: Crop,
    },
    /// A spot's disc, or its source with `src`, the grab's offset from its centre in the source.
    Spot {
        index: usize,
        src: bool,
        off: [f32; 2],
    },
    RedEye {
        index: usize,
        off: [f32; 2],
    },
    Level,
}

/// The pixels within which a press takes a handle or a disc's edge.
pub(super) const REACH: f64 = 10.0;
/// The smallest crop, in the area's pixels.
pub(super) const MIN_CROP: f64 = 24.0;

/// The degrees clockwise that a line drawn `(dx, dy)` across the screen is off level, or off
/// upright for a line steeper than 45°.
pub(super) fn levelling(dx: f64, dy: f64) -> f32 {
    let mut angle = dy.atan2(dx).to_degrees();
    // A line drawn right to left is the same line.
    if angle > 90.0 {
        angle -= 180.0;
    } else if angle < -90.0 {
        angle += 180.0;
    }
    if angle > 45.0 {
        angle -= 90.0;
    } else if angle < -45.0 {
        angle += 90.0;
    }
    angle as f32
}

/// What the tools draw through: the photo's place in the area, the preview's size and the
/// geometry of what is shown.
pub(super) struct Stage {
    pub rect: [f64; 4],
    pub size: (u32, u32),
    pub geometry: Geometry,
}

impl Stage {
    /// The area's point as a point of the output shown, normalised.
    fn area_to_output(&self, (x, y): (f64, f64)) -> [f32; 2] {
        let [rx, ry, rw, rh] = self.rect;
        [((x - rx) / rw) as f32, ((y - ry) / rh) as f32]
    }

    fn output_to_area(&self, [u, v]: [f32; 2]) -> (f64, f64) {
        let [rx, ry, rw, rh] = self.rect;
        (rx + f64::from(u) * rw, ry + f64::from(v) * rh)
    }

    /// The area's point as a point of the source, `None` off the photo.
    pub fn area_to_source(&self, at: (f64, f64)) -> Option<[f32; 2]> {
        let point = self.area_to_output(at);
        if !point.iter().all(|v| (0.0..=1.0).contains(v)) {
            return None;
        }
        let (w, h) = self.size;
        Some(geometry::to_source(w, h, &self.geometry, point))
    }

    pub fn source_to_area(&self, point: [f32; 2]) -> (f64, f64) {
        let (w, h) = self.size;
        self.output_to_area(geometry::from_source(w, h, &self.geometry, point))
    }

    /// A radius in the source's short edge as the area's pixels at the source's `centre`, the
    /// mean of its reach across and down there, since a keystone scales the photo unevenly.
    ///
    /// ponytail: a circle, where a strong keystone draws the disc as a slight ellipse.
    pub fn radius(&self, centre: [f32; 2], radius: f32) -> f64 {
        let (w, h) = self.size;
        let r = radius * w.min(h) as f32;
        let at = self.source_to_area(centre);
        let reach = |point: [f32; 2]| {
            let (x, y) = self.source_to_area(point);
            (x - at.0).hypot(y - at.1)
        };
        let across = reach([centre[0] + r / w as f32, centre[1]]);
        let down = reach([centre[0], centre[1] + r / h as f32]);
        (across * down).sqrt()
    }

    /// Where the uncropped output shown lies in the turned frame the crop is normalised to, as
    /// `[x, y, width, height]`: all of it, or under a warp the largest centred rectangle.
    pub fn region(&self) -> [f32; 4] {
        let (w, h) = self.size;
        let g = Geometry {
            crop: None,
            ..self.geometry
        };
        let (fw, fh) = geometry::frame_size(w, h, &g);
        let (tw, th) = turned(self.size, &g);
        let (rw, rh) = (fw as f32 / tw as f32, fh as f32 / th as f32);
        [(1.0 - rw) / 2.0, (1.0 - rh) / 2.0, rw, rh]
    }

    /// The crop of `geometry`, or the whole region where there is none.
    pub fn crop(&self, geometry: &Geometry) -> Crop {
        let [x, y, width, height] = self.region();
        geometry.crop.unwrap_or(Crop {
            x,
            y,
            width,
            height,
        })
    }

    /// A crop's corners in the area's pixels, as `[left, top, right, bottom]`.
    pub fn crop_box(&self, crop: Crop) -> [f64; 4] {
        let [x, y, w, h] = self.region();
        let (left, top) = self.output_to_area([(crop.x - x) / w, (crop.y - y) / h]);
        let (right, bottom) = self.output_to_area([
            (crop.x + crop.width - x) / w,
            (crop.y + crop.height - y) / h,
        ]);
        [left, top, right, bottom]
    }

    /// Which edges of `crop` a press at `at` takes, all four inside it, and a single edge only
    /// while the aspect is free.
    pub fn crop_edges(&self, crop: Crop, (x, y): (f64, f64), locked: bool) -> Option<Edges> {
        let [l, t, r, b] = self.crop_box(crop);
        let (across, down) = (
            (l - REACH..=r + REACH).contains(&x),
            (t - REACH..=b + REACH).contains(&y),
        );
        let near = |a: f64, b: f64| (a - b).abs() <= REACH;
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

    /// `from` with `edges` moved by `(dx, dy)` of the area's pixels, held inside the region, no
    /// smaller than [`MIN_CROP`], and at `aspect` where one is set.
    pub fn dragged(
        &self,
        from: Crop,
        edges: Edges,
        (dx, dy): (f64, f64),
        aspect: Option<f32>,
    ) -> Crop {
        let region = self.region();
        let [_, _, rw, rh] = self.rect;
        let d = [
            dx / rw * f64::from(region[2]),
            dy / rh * f64::from(region[3]),
        ]
        .map(|v| v as f32);
        let min = [
            (MIN_CROP / rw) as f32 * region[2],
            (MIN_CROP / rh) as f32 * region[3],
        ];
        let (tw, th) = turned(self.size, &self.geometry);
        // The aspect in normalised units, a pixel aspect over the frame's own, the way round the
        // crop stands, which a quarter turn and its undo flip under a held aspect.
        let wide = from.width * tw as f32 >= from.height * th as f32;
        let ratio = aspect.map(|a| {
            let a = if (a >= 1.0) == wide { a } else { 1.0 / a };
            a * th as f32 / tw as f32
        });
        dragged(from, edges, d, region, min, ratio)
    }

    /// The crop over the dimmed rest of the photo, with its thirds and, while it can be dragged,
    /// its handles.
    pub fn draw_crop(&self, cr: &cairo::Context, crop: Crop, handles: bool) {
        let [x, y, w, h] = self.rect;
        let [l, t, r, b] = self.crop_box(crop);
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        cr.rectangle(x, y, w, h);
        cr.rectangle(l, t, r - l, b - t);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.5);
        let _ = cr.fill();
        cr.set_fill_rule(cairo::FillRule::Winding);
        for i in 1..3 {
            let f = f64::from(i) / 3.0;
            cr.move_to(l + f * (r - l), t);
            cr.line_to(l + f * (r - l), b);
            cr.move_to(l, t + f * (b - t));
            cr.line_to(r, t + f * (b - t));
        }
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.45);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
        cr.rectangle(l, t, r - l, b - t);
        stroke(cr, 1.5, None);
        if !handles {
            return;
        }
        let (mx, my) = ((l + r) / 2.0, (t + b) / 2.0);
        for (hx, hy) in [
            (l, t),
            (r, t),
            (l, b),
            (r, b),
            (mx, t),
            (mx, b),
            (l, my),
            (r, my),
        ] {
            cr.rectangle(hx - 4.0, hy - 4.0, 8.0, 8.0);
        }
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
        cr.set_line_width(2.0);
        let _ = cr.stroke_preserve();
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        let _ = cr.fill();
    }

    /// A disc of the source's `centre` and `radius`, in `colour` where it is picked.
    pub fn draw_disc(
        &self,
        cr: &cairo::Context,
        centre: [f32; 2],
        radius: f32,
        colour: Option<[f64; 3]>,
        thin: bool,
    ) {
        let (x, y) = self.source_to_area(centre);
        cr.new_sub_path();
        cr.arc(
            x,
            y,
            self.radius(centre, radius),
            0.0,
            std::f64::consts::TAU,
        );
        stroke(cr, if thin { 1.0 } else { 1.5 }, colour);
    }

    /// A spot: its disc, its source dashed and a line between their edges.
    pub fn draw_spot(&self, cr: &cairo::Context, spot: &Spot, colour: Option<[f64; 3]>) {
        self.draw_disc(cr, spot.dst.centre, spot.dst.radius, colour, false);
        cr.set_dash(&[4.0, 3.0], 0.0);
        self.draw_disc(cr, spot.src, spot.dst.radius, colour, false);
        cr.set_dash(&[], 0.0);
        let (a, b) = (
            self.source_to_area(spot.dst.centre),
            self.source_to_area(spot.src),
        );
        let (ra, rb) = (
            self.radius(spot.dst.centre, spot.dst.radius),
            self.radius(spot.src, spot.dst.radius),
        );
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = dx.hypot(dy);
        if length > ra + rb {
            let (ux, uy) = (dx / length, dy / length);
            cr.move_to(a.0 + ux * ra, a.1 + uy * ra);
            cr.line_to(b.0 - ux * rb, b.1 - uy * rb);
            stroke(cr, 1.0, colour);
        }
    }

    /// The disc under `at`, the topmost first, with the grab's offset from its centre.
    pub fn disc_at(&self, params: &Params, tool: Tool, at: (f64, f64)) -> Option<Grab> {
        let point = self.area_to_source(at)?;
        let hit = |centre: [f32; 2], radius: f32| {
            let (x, y) = self.source_to_area(centre);
            ((x - at.0).hypot(y - at.1) <= self.radius(centre, radius).max(REACH))
                .then(|| [centre[0] - point[0], centre[1] - point[1]])
        };
        if tool == Tool::RedEye {
            let mut discs = params.retouch.red_eye.iter().enumerate().rev();
            return discs.find_map(|(index, d)| {
                Some(Grab::RedEye {
                    index,
                    off: hit(d.centre, d.radius)?,
                })
            });
        }
        params
            .retouch
            .spots
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, s)| {
                let (dst, src) = (hit(s.dst.centre, s.dst.radius), hit(s.src, s.dst.radius));
                let (src, off) = match (dst, src) {
                    (Some(off), _) => (false, off),
                    (None, Some(off)) => (true, off),
                    (None, None) => return None,
                };
                Some(Grab::Spot { index, src, off })
            })
    }
}

/// Stroke the path in white, or `colour`, over a dark edge, so it reads on any photo.
pub(super) fn stroke(cr: &cairo::Context, width: f64, colour: Option<[f64; 3]>) {
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
    cr.set_line_width(width + 2.0);
    let _ = cr.stroke_preserve();
    let [r, g, b] = colour.unwrap_or([1.0, 1.0, 1.0]);
    cr.set_source_rgba(r, g, b, 1.0);
    cr.set_line_width(width);
    let _ = cr.stroke();
}

/// `from` with `edges` moved by `d`, all in the turned frame's normalised units: held inside
/// `region` and no smaller than `min`, and at `ratio`, a width over a height, where one is set.
fn dragged(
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

/// A `size` photo's width and height the way `geometry`'s quarter turns stand it.
pub(crate) fn turned((w, h): (u32, u32), geometry: &Geometry) -> (u32, u32) {
    if geometry.rotate % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    }
}

/// The largest crop of `aspect`, a width over a height in the output's pixels, centred in the
/// region of a `size` photo under `geometry`, turned to the region's own orientation.
pub(super) fn fitted(size: (u32, u32), geometry: &Geometry, aspect: f32) -> Crop {
    let stage = Stage {
        rect: [0.0, 0.0, 1.0, 1.0],
        size,
        geometry: *geometry,
    };
    let [rx, ry, rw, rh] = stage.region();
    let (tw, th) = turned(size, geometry);
    let (pw, ph) = (rw * tw as f32, rh * th as f32);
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
    fn a_line_is_levelled_by_the_angle_it_is_off() {
        assert!((levelling(100.0, 5.0) - 2.862).abs() < 1e-3);
        assert!(
            (levelling(-100.0, -5.0) - 2.862).abs() < 1e-3,
            "drawn backwards"
        );
        assert!((levelling(5.0, 100.0) + 2.862).abs() < 1e-3, "near upright");
    }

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
        let moved = dragged(from, Edges::ALL, [0.7, -0.1], region, min, None);
        assert!((moved.x - 0.6).abs() < 1e-6 && (moved.y - 0.1).abs() < 1e-6);
        assert_eq!(moved.width, 0.4);
        let corner = Edges {
            left: false,
            top: false,
            right: true,
            bottom: true,
        };
        let grown = dragged(from, corner, [0.2, 0.0], region, min, Some(1.0));
        assert!((grown.width - 0.6).abs() < 1e-6 && (grown.height - 0.6).abs() < 1e-6);
        let past = dragged(from, corner, [0.9, 0.9], region, min, Some(2.0));
        assert!(past.x + past.width <= 1.0 && past.y + past.height <= 1.0 + 1e-6);
        assert!((past.width / past.height - 2.0).abs() < 1e-4);
        let left = Edges {
            left: true,
            top: false,
            right: false,
            bottom: false,
        };
        let thin = dragged(from, left, [0.9, 0.0], region, min, None);
        assert!((thin.width - 0.05).abs() < 1e-6);
    }

    /// A disc's radius on screen is the photo's scale where it lies, which a keystone changes
    /// away from the centre.
    #[test]
    fn a_disc_is_drawn_at_the_scale_where_it_lies() {
        let flat = Stage {
            rect: [0.0, 0.0, 600.0, 400.0],
            size: (600, 400),
            geometry: Geometry::default(),
        };
        assert!((flat.radius([0.2, 0.3], 0.05) - 20.0).abs() < 1e-3);
        let mut geometry = Geometry::default();
        geometry.perspective.vertical = 1.0;
        let (w, h) = geometry::frame_size(600, 400, &geometry);
        let tilted = Stage {
            rect: [0.0, 0.0, f64::from(w), f64::from(h)],
            geometry,
            ..flat
        };
        let [top, centre, bottom] = [0.2, 0.5, 0.8].map(|y| tilted.radius([0.5, y], 0.05));
        assert!(
            (centre - 20.0).abs() < 0.5,
            "the centre keeps its scale: {centre}"
        );
        assert!(
            top > 1.2 * bottom,
            "the widened top is larger: {top} {bottom}"
        );
    }

    /// A 3:2 lock on a landscape photo turned a quarter, which turned its crop to 2:3 along.
    #[test]
    fn a_locked_crop_keeps_the_way_round_a_turn_left_it() {
        let stage = Stage {
            rect: [0.0, 0.0, 400.0, 600.0],
            size: (600, 400),
            geometry: Geometry {
                rotate: 1,
                ..Geometry::default()
            },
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
        let crop = stage.dragged(from, corner, (-20.0, 0.0), Some(1.5));
        let aspect = crop.width * 400.0 / (crop.height * 600.0);
        assert!((aspect - 2.0 / 3.0).abs() < 1e-4, "{aspect}");
    }
}

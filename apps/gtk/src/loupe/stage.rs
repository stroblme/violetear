//! Where the loupe's tools draw and what a press on them takes: the photo's place on screen,
//! the crop's handles and drags by the core's rules (`develop::crop`), and the discs.

use super::overlay::Tool;
use gtk::cairo;
use violetear_core::develop::crop::{self, Edges};
use violetear_core::develop::geometry::{self, Crop};
use violetear_core::develop::{Geometry, LensCorrection, Params, Spot};

/// The cursor over what a press would take.
pub(super) fn cursor(edges: Edges) -> &'static str {
    match (edges.left, edges.top, edges.right, edges.bottom) {
        (true, true, true, true) => "move",
        (true, true, _, _) | (_, _, true, true) => "nwse-resize",
        (true, _, _, true) | (_, true, true, _) => "nesw-resize",
        (true, _, _, _) | (_, _, true, _) => "ew-resize",
        _ => "ns-resize",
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

/// What the tools draw through: the photo's place in the area, the preview's size, and the lens
/// correction and the geometry of what is shown.
pub(super) struct Stage {
    pub rect: [f64; 4],
    pub size: (u32, u32),
    pub lens: LensCorrection,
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
        let corrected = geometry::to_source(w, h, &self.geometry, point);
        Some(self.lens.to_shot(corrected))
    }

    pub fn source_to_area(&self, point: [f32; 2]) -> (f64, f64) {
        let (w, h) = self.size;
        let corrected = self.lens.from_shot(point);
        self.output_to_area(geometry::from_source(w, h, &self.geometry, corrected))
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

    /// The crop of `geometry`, or the whole photo shown where there is none.
    pub fn crop(&self, geometry: &Geometry) -> Crop {
        let whole = Geometry {
            crop: geometry.crop,
            ..self.geometry
        };
        crop::of(self.size, &whole)
    }

    /// A crop's corners in the area's pixels, as `[left, top, right, bottom]`.
    pub fn crop_box(&self, crop: Crop) -> [f64; 4] {
        let [l, t, r, b] = crop::shown(self.size, &self.geometry, crop);
        let (left, top) = self.output_to_area([l, t]);
        let (right, bottom) = self.output_to_area([r, b]);
        [left, top, right, bottom]
    }

    /// Which edges of `crop` a press at `at` takes, all four inside it, and a single edge only
    /// while the aspect is free.
    pub fn crop_edges(&self, crop: Crop, at: (f64, f64), locked: bool) -> Option<Edges> {
        crop::grabbed(self.crop_box(crop), at, REACH, locked)
    }

    /// `from` with `edges` moved by `(dx, dy)` of the area's pixels, held inside the photo shown,
    /// no smaller than [`MIN_CROP`], and at `aspect` where one is set.
    pub fn dragged(
        &self,
        from: Crop,
        edges: Edges,
        (dx, dy): (f64, f64),
        aspect: Option<f32>,
    ) -> Crop {
        let [_, _, rw, rh] = self.rect;
        let (by, min) = ([dx / rw, dy / rh], [MIN_CROP / rw, MIN_CROP / rh]);
        crop::dragged(self.size, &self.geometry, from, edges, by, min, aspect)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loupe::split::tests::case;
    use violetear_core::develop::{Lens, Pipeline};

    #[test]
    fn a_line_is_levelled_by_the_angle_it_is_off() {
        assert!((levelling(100.0, 5.0) - 2.862).abs() < 1e-3);
        assert!(
            (levelling(-100.0, -5.0) - 2.862).abs() < 1e-3,
            "drawn backwards"
        );
        assert!((levelling(5.0, 100.0) + 2.862).abs() < 1e-3, "near upright");
    }

    /// A disc near a corner is drawn where lens correction puts its content, and a press there
    /// takes that content.
    #[test]
    fn a_disc_is_drawn_where_the_lens_correction_puts_its_content() {
        let (photo, lens, [distortion, _]) = case();
        let pipeline = Pipeline::new((*photo).clone()).with_lens(lens);
        let stage = |lens: &Lens| Stage {
            rect: [0.0, 0.0, 600.0, 400.0],
            size: (600, 400),
            lens: LensCorrection::new(lens, pipeline.lens_profile(), 600, 400),
            geometry: Geometry::default(),
        };
        let (shot, corrected) = (stage(&Lens::default()), stage(&distortion.lens));
        let point = [0.06, 0.08];
        let (a, b) = (shot.source_to_area(point), corrected.source_to_area(point));
        assert!((a.0 - b.0).hypot(a.1 - b.1) > 5.0, "{a:?} {b:?}");
        let [x, y] = corrected.area_to_source(b).unwrap();
        assert!((x - point[0]).hypot(y - point[1]) < 1e-4, "{x} {y}");
    }

    /// A disc's radius on screen is the photo's scale where it lies, which a keystone changes
    /// away from the centre.
    #[test]
    fn a_disc_is_drawn_at_the_scale_where_it_lies() {
        let flat = Stage {
            rect: [0.0, 0.0, 600.0, 400.0],
            size: (600, 400),
            lens: LensCorrection::new(&Lens::default(), None, 600, 400),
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
}

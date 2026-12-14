//! The tone curves, each a monotone cubic spline through its control points (Fritsch and
//! Carlson, 1980), so a curve never overshoots its points and tones never swap places.
//!
//! The points sit on the sRGB-encoded axis the histogram behind them shows. The master curve
//! applies to each channel alike, as in Lightroom and Photoshop, and each channel's own curve
//! follows it, on the working space's red, green and blue as in darktable's rgb curve. Beyond its
//! end points a spline goes on along its end tangents, so values above white reach the roll-off.
//! Each channel's whole chain (encode, master, own curve, decode) is sampled into a [`Lut`].

use super::{Curve, Curves, Lut};

/// A monotone cubic Hermite spline.
#[derive(Clone)]
pub(super) struct Spline {
    x: Vec<f32>,
    y: Vec<f32>,
    /// The tangent at each point.
    m: Vec<f32>,
}

impl Spline {
    /// The spline through `curve`'s points, taken in order of x, one per x. Fewer than two
    /// points make the identity.
    pub(super) fn new(curve: &Curve) -> Spline {
        let mut points: Vec<[f32; 2]> = curve
            .0
            .iter()
            .copied()
            .filter(|p| p.iter().all(|v| v.is_finite()))
            .collect();
        points.sort_by(|a, b| a[0].total_cmp(&b[0]));
        points.dedup_by(|a, b| a[0] == b[0]);
        if points.len() < 2 {
            points = Curve::default().0;
        }
        let (x, y): (Vec<f32>, Vec<f32>) = points.iter().map(|p| (p[0], p[1])).unzip();
        let n = x.len();
        let secant: Vec<f32> = (0..n - 1)
            .map(|k| (y[k + 1] - y[k]) / (x[k + 1] - x[k]))
            .collect();
        // Each inner tangent is the mean of the secants beside it, or flat at a peak or a dip.
        let mut m: Vec<f32> = (0..n)
            .map(
                |k| match (k.checked_sub(1).map(|k| secant[k]), secant.get(k)) {
                    (Some(a), Some(&b)) if a * b > 0.0 => (a + b) / 2.0,
                    (Some(_), Some(_)) => 0.0,
                    (Some(a), None) => a,
                    (None, Some(&b)) => b,
                    (None, None) => unreachable!("two points at least"),
                },
            )
            .collect();
        // Tangents too steep for their secant are scaled into Fritsch and Carlson's circle of
        // radius 3, inside which a cubic stays monotone.
        for k in 0..n - 1 {
            if secant[k] == 0.0 {
                (m[k], m[k + 1]) = (0.0, 0.0);
                continue;
            }
            let (a, b) = (m[k] / secant[k], m[k + 1] / secant[k]);
            let r = a.hypot(b);
            if r > 3.0 {
                (m[k], m[k + 1]) = (3.0 * a * secant[k] / r, 3.0 * b * secant[k] / r);
            }
        }
        Spline { x, y, m }
    }

    pub(super) fn at(&self, x: f32) -> f32 {
        let last = self.x.len() - 1;
        if x <= self.x[0] {
            return self.y[0] + self.m[0] * (x - self.x[0]);
        }
        if x >= self.x[last] {
            return self.y[last] + self.m[last] * (x - self.x[last]);
        }
        let k = self.x.partition_point(|&v| v <= x) - 1;
        let h = self.x[k + 1] - self.x[k];
        let t = (x - self.x[k]) / h;
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * self.y[k]
            + (t3 - 2.0 * t2 + t) * h * self.m[k]
            + (-2.0 * t3 + 3.0 * t2) * self.y[k + 1]
            + (t3 - t2) * h * self.m[k + 1]
    }
}

impl Curve {
    /// The curve's output at `n` even steps of its input from 0 to 1, as the pipeline applies
    /// it, for the editor to draw.
    pub fn samples(&self, n: usize) -> Vec<f32> {
        let spline = Spline::new(self);
        let last = n.saturating_sub(1).max(1) as f32;
        (0..n).map(|i| spline.at(i as f32 / last)).collect()
    }
}

/// The sRGB transfer curve, extended as straight lines below 0.
fn encode(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn decode(e: f32) -> f32 {
    if e <= 0.040_45 {
        e / 12.92
    } else {
        ((e + 0.055) / 1.055).powf(2.4)
    }
}

pub(super) fn prepare(curves: &Curves) -> impl Fn([f32; 3]) -> [f32; 3] + Sync + Clone {
    let master = Spline::new(&curves.master);
    let channels = [&curves.red, &curves.green, &curves.blue].map(Spline::new);
    let chain = move |c: usize, v: f32| decode(channels[c].at(master.at(encode(v))));
    let luts = [0, 1, 2].map(|c| Lut::new(|v| chain(c, v)));
    move |rgb| std::array::from_fn(|c| luts[c].get(rgb[c]).unwrap_or_else(|| chain(c, rgb[c])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spline_is_the_identity_at_its_defaults_and_monotone_through_rising_points() {
        let identity = Spline::new(&Curve::default());
        for i in -10..=30 {
            let x = i as f32 / 20.0;
            assert!((identity.at(x) - x).abs() < 1e-6, "{x}: {}", identity.at(x));
        }
        // A steep step, which an ordinary cubic spline overshoots on both sides.
        let step = Spline::new(&Curve(vec![
            [0.0, 0.0],
            [0.4, 0.05],
            [0.5, 0.9],
            [0.6, 0.95],
            [1.0, 1.0],
        ]));
        let ys: Vec<f32> = (0..=1000).map(|i| step.at(i as f32 / 1000.0)).collect();
        assert!(ys.windows(2).all(|w| w[1] >= w[0]));
        assert!(ys.iter().all(|&y| (0.0..=1.0).contains(&y)));
        assert!((step.at(0.5) - 0.9).abs() < 1e-6);
    }

    #[test]
    fn samples_run_from_end_to_end_through_the_points() {
        assert_eq!(Curve::default().samples(3), [0.0, 0.5, 1.0]);
        let lifted = Curve(vec![[0.0, 0.1], [0.5, 0.7], [1.0, 1.0]]);
        let samples = lifted.samples(5);
        assert_eq!((samples[0], samples[2], samples[4]), (0.1, 0.7, 1.0));
    }
}

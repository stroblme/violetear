//! Vibrance, saturation and the HSL mixer, in one round trip through OkLCh.
//!
//! Oklab (Björn Ottosson, 2020) is the simplest space even enough that scaling a colour's chroma
//! keeps its hue and lightness, which is why LightCraft grades colour in it too. Saturation scales
//! chroma, and vibrance scales dull colours more than vivid ones, as darktable's color balance rgb
//! favours low chroma. The mixer's eight bands sit at the Oklab hues of sRGB's red, orange,
//! yellow, green, aqua, blue, purple and magenta, and a colour between two bands takes a smooth
//! blend of both.

use std::f32::consts::PI;

use super::scene::REC2020_TO_XYZ;
use super::{Band, Color, Mat, inverse, map, mul, times, to_f32};

/// XYZ to Oklab's cone responses, and the cube-rooted responses to L, a and b (Ottosson's M1, M2).
const XYZ_TO_LMS: Mat = [
    [0.818_933_010_1, 0.361_866_742_4, -0.128_859_713_7],
    [0.032_984_543_6, 0.929_311_871_5, 0.036_145_638_7],
    [0.048_200_301_8, 0.264_366_269_1, 0.633_851_707_0],
];
const LMS_TO_LAB: Mat = [
    [0.210_454_255_3, 0.793_617_785_0, -0.004_072_046_8],
    [1.977_998_495_1, -2.428_592_205_0, 0.450_593_709_9],
    [0.025_904_037_1, 0.782_771_766_2, -0.808_675_766_0],
];

/// The bands' centres in degrees of Oklab hue, those of the sRGB colours at HSL hues 0, 30, 60,
/// 120, 180, 240, 270 and 300.
const HUES: [f32; 8] = [29.2, 52.8, 109.8, 142.5, 194.8, 264.1, 293.8, 328.3];

/// The hue a band's slider turns its colours by at full travel.
const HUE_SHIFT: f32 = 30.0 * PI / 180.0;

/// The share of Oklab lightness a band's luminance slider adds or takes away at full travel.
const LUMINANCE: f32 = 0.5;

/// The chroma from which vibrance leaves a colour alone, about that of sRGB's primaries.
const VIVID: f32 = 0.3;

/// The chroma below which a band's luminance fades out, since a grey's hue is noise.
const GREY: f32 = 0.05;

pub(super) fn prepare<const MIXING: bool>(
    color: &Color,
) -> impl Fn([f32; 3]) -> [f32; 3] + Sync + Clone {
    let oklab = Oklab::new();
    let Color {
        vibrance,
        saturation,
        mixer,
    } = *color;
    let hues = Hues::new(&mixer);
    move |rgb| {
        let [mut l, mut a, mut b] = oklab.lab(rgb);
        let c = (a * a + b * b).sqrt();
        let mut k = (1.0 + saturation) * (1.0 + vibrance * (1.0 - c * (1.0 / VIVID)).max(0.0));
        if MIXING {
            let [gain, luminance, cos, sin] = hues.at(hue(a, b));
            k *= gain;
            l *= 1.0 + LUMINANCE * luminance * (c * (1.0 / GREY)).min(1.0);
            (a, b) = (a * cos - b * sin, a * sin + b * cos);
        }
        let k = k.max(0.0);
        oklab.rgb([l, a * k, b * k])
    }
}

/// The stage from `src` into `dst`, or on `dst` in place, with the mixer's maths compiled out
/// where it is at its defaults.
pub(super) fn run(color: &Color, src: Option<&[f32]>, dst: &mut [f32]) {
    if color.mixer == [Band::default(); 8] {
        map(src, dst, prepare::<false>(color));
    } else {
        map(src, dst, prepare::<true>(color));
    }
}

/// Linear Rec.2020 to Oklab and back, Ottosson's two matrices around a cube root.
#[derive(Clone)]
pub(super) struct Oklab {
    to_lms: [[f32; 3]; 3],
    to_lab: [[f32; 3]; 3],
    from_lab: [[f32; 3]; 3],
    from_lms: [[f32; 3]; 3],
}

impl Oklab {
    /// The cone responses are scaled so that white has all three at 1, each row's sum, since
    /// Ottosson fitted them to a white a shade off Rec.2020's, under which a colour whose chroma
    /// was taken out came back 0.1 % off grey, a level in one pixel of ten.
    pub(super) fn new() -> Oklab {
        let to_lms =
            mul(&XYZ_TO_LMS, &REC2020_TO_XYZ).map(|row| row.map(|v| v / row.iter().sum::<f64>()));
        Oklab {
            to_lms: to_f32(&to_lms),
            to_lab: to_f32(&LMS_TO_LAB),
            from_lab: to_f32(&inverse(&LMS_TO_LAB)),
            from_lms: to_f32(&inverse(&to_lms)),
        }
    }

    /// L, a and b of a linear Rec.2020 colour.
    pub(super) fn lab(&self, rgb: [f32; 3]) -> [f32; 3] {
        times(&self.to_lab, times(&self.to_lms, rgb).map(cbrt))
    }

    pub(super) fn rgb(&self, lab: [f32; 3]) -> [f32; 3] {
        times(
            &self.from_lms,
            times(&self.from_lab, lab).map(|v| v * v * v),
        )
    }
}

/// The real cube root, from a guess that divides the float's exponent by three, as fdlibm's
/// `cbrtf` makes it, refined by two steps of Halley's method, which triple the correct digits
/// each. It comes within 3e-7 of `f32::cbrt` at about half the cost, and 0 comes out as 2e-13.
fn cbrt(v: f32) -> f32 {
    let a = v.abs().max(f32::MIN_POSITIVE);
    let step = |y: f32| {
        let y3 = y * y * y;
        y * (y3 + 2.0 * a) / (2.0 * y3 + a)
    };
    step(step(f32::from_bits(a.to_bits() / 3 + 709_958_130))).copysign(v)
}

/// The Oklab hue of `(a, b)` in degrees from 0 to 360. The arctangent on 0–1 is Hastings'
/// polynomial (Abramowitz and Stegun 4.4.47), within 1e-5 radians, and the octant comes from the
/// signs and the larger of `a` and `b`. A grey's hue is 0.
fn hue(a: f32, b: f32) -> f32 {
    let (x, y) = (a.abs(), b.abs());
    let z = x.min(y) / x.max(y).max(f32::MIN_POSITIVE);
    let z2 = z * z;
    let t = z
        * (0.999_866
            + z2 * (-0.330_299_5 + z2 * (0.180_141 + z2 * (-0.085_133 + z2 * 0.020_835_1))));
    let h = t.to_degrees();
    let h = if y > x { 90.0 - h } else { h };
    let h = if a < 0.0 { 180.0 - h } else { h };
    if b < 0.0 { 360.0 - h } else { h }
}

/// The mixer blended at even steps of hue, each a gain on chroma, the luminance slider and the
/// cosine and sine of the hue's turn, so a pixel pays a lookup in place of the blend.
#[derive(Clone)]
struct Hues(Box<[[f32; 4]; HUE_STEPS + 1]>);

/// Half a degree a step, over which a band's turn moves at most 0.6°.
const HUE_STEPS: usize = 720;

impl Hues {
    fn new(mixer: &[Band; 8]) -> Hues {
        let mut table = Box::new([[0.0; 4]; HUE_STEPS + 1]);
        for (i, entry) in table.iter_mut().enumerate() {
            let band = blend(mixer, i as f32 * 360.0 / HUE_STEPS as f32);
            let (sin, cos) = (band.hue * HUE_SHIFT).sin_cos();
            *entry = [1.0 + band.saturation, band.luminance, cos, sin];
        }
        Hues(table)
    }

    /// The settings at hue `h` from 0 to 360, read by linear interpolation.
    fn at(&self, h: f32) -> [f32; 4] {
        let u = h * (HUE_STEPS as f32 / 360.0);
        let i = (u as usize).min(HUE_STEPS - 1);
        let t = u - i as f32;
        let (p, q) = (self.0[i], self.0[i + 1]);
        std::array::from_fn(|c| p[c] + t * (q[c] - p[c]))
    }
}

/// The mixer's settings at hue `h` in degrees, blended between the two bands around it.
fn blend(mixer: &[Band; 8], h: f32) -> Band {
    let h = h.rem_euclid(360.0);
    // Below red's centre or above magenta's, `h` lies between magenta and red.
    let i = HUES.iter().rposition(|&c| c <= h).unwrap_or(HUES.len() - 1);
    let j = (i + 1) % HUES.len();
    let t = (h - HUES[i]).rem_euclid(360.0) / (HUES[j] - HUES[i]).rem_euclid(360.0);
    let s = t * t * (3.0 - 2.0 * t);
    let (p, q) = (mixer[i], mixer[j]);
    let mix = |a: f32, b: f32| a + s * (b - a);
    Band {
        hue: mix(p.hue, q.hue),
        saturation: mix(p.saturation, q.saturation),
        luminance: mix(p.luminance, q.luminance),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_cube_root_and_hue_match_the_standard_library() {
        for i in -2000..=2000 {
            let v = (i as f32 / 100.0).powi(3) + if i % 3 == 0 { 1e-7 } else { 0.0 };
            let (fast, exact) = (cbrt(v), v.cbrt());
            assert!((fast - exact).abs() <= 3e-7 * exact.abs(), "{v}: {fast}");
        }
        assert!(cbrt(0.0) < 1e-12);

        for i in 0..3600 {
            let (sin, cos) = (i as f32 / 10.0).to_radians().sin_cos();
            let (a, b) = (0.2 * cos, 0.2 * sin);
            let exact = b.atan2(a).to_degrees().rem_euclid(360.0);
            let d = (hue(a, b) - exact).abs();
            assert!(d.min(360.0 - d) < 1e-3, "{i}: {} for {exact}", hue(a, b));
        }
    }

    #[test]
    fn a_band_moves_its_own_hue_and_leaves_the_opposite_one() {
        let mut color = Color::default();
        color.mixer[5].saturation = -1.0;
        let pixel = prepare::<true>(&color);
        // sRGB's blue in Rec.2020 loses its colour, while a yellow across the circle keeps it.
        let blue = pixel([0.043_313, 0.011_362, 0.895_595]);
        assert!((blue[0] - blue[2]).abs() < 1e-3, "{blue:?}");
        let yellow = [0.7, 0.6, 0.05];
        assert!(
            pixel(yellow)
                .iter()
                .zip(yellow)
                .all(|(o, i)| (o - i).abs() < 1e-5)
        );
    }
}

//! Vibrance, saturation and the HSL mixer, in one round trip through OkLCh.
//!
//! Oklab (Björn Ottosson, 2020) is the simplest space even enough that scaling a colour's chroma
//! keeps its hue and lightness, which is why LightCraft grades colour in it too. Saturation scales
//! chroma, and vibrance scales dull colours more than vivid ones, as darktable's color balance rgb
//! favours low chroma. The mixer's eight bands sit at the Oklab hues of sRGB's red, orange,
//! yellow, green, aqua, blue, purple and magenta, and a colour between two bands takes a smooth
//! blend of both.

use std::f32::consts::PI;

use super::{Band, Color, Mat, inverse, mul, times, to_f32};

/// Rec.2020 RGB to CIE XYZ under D65, as in `scene`.
const REC2020_TO_XYZ: Mat = [
    [0.636_958_048, 0.144_616_904, 0.168_880_975],
    [0.262_700_212, 0.677_998_072, 0.059_301_717],
    [0.0, 0.028_072_693, 1.060_985_058],
];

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

pub(super) fn prepare(color: &Color) -> impl Fn([f32; 3]) -> [f32; 3] + Sync {
    let to_lms = mul(&XYZ_TO_LMS, &REC2020_TO_XYZ);
    let (from_lms, from_lab) = (to_f32(&inverse(&to_lms)), to_f32(&inverse(&LMS_TO_LAB)));
    let (to_lms, to_lab) = (to_f32(&to_lms), to_f32(&LMS_TO_LAB));
    let Color {
        vibrance,
        saturation,
        mixer,
    } = *color;
    let mixing = mixer != [Band::default(); 8];
    move |rgb| {
        let [mut l, mut a, mut b] = times(&to_lab, times(&to_lms, rgb).map(f32::cbrt));
        let c = (a * a + b * b).sqrt();
        let mut k = (1.0 + saturation) * (1.0 + vibrance * (1.0 - c / VIVID).max(0.0));
        if mixing {
            let band = blend(&mixer, b.atan2(a).to_degrees());
            k *= 1.0 + band.saturation;
            l *= 1.0 + LUMINANCE * band.luminance * (c / GREY).min(1.0);
            let (sin, cos) = (band.hue * HUE_SHIFT).sin_cos();
            (a, b) = (a * cos - b * sin, a * sin + b * cos);
        }
        let k = k.max(0.0);
        let lms = times(&from_lab, [l, a * k, b * k]).map(|v| v * v * v);
        times(&from_lms, lms)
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
    fn a_band_moves_its_own_hue_and_leaves_the_opposite_one() {
        let mut color = Color::default();
        color.mixer[5].saturation = -1.0;
        let pixel = prepare(&color);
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

//! Contrast and the four tonal ranges, one gain on luminance.
//!
//! Blacks, shadows, highlights and whites are darktable's tone equalizer reduced to four bands.
//! Each slider adds up to ±1 EV at its band's centre, falling off as a Gaussian of log2
//! luminance. Contrast then bends CIE lightness L* (scaled to 0–1) with a sine S-curve around
//! L* 50, middle grey, which keeps black and white in place and sets the slope at middle grey.
//! The gain multiplies R, G and B alike, so hue and chroma hold, and since it depends on
//! luminance alone it is sampled once into a [`Lut`] and looked up per pixel.

use std::f32::consts::TAU;

use super::{Lut, Tone};

/// Rec.2020's luminance weights, the Y row of its XYZ matrix.
pub(super) const LUMA: [f32; 3] = [0.2627, 0.6780, 0.0593];

/// The centres of the blacks, shadows, highlights and whites bands, in EV from white.
const CENTRES: [f32; 4] = [-7.0, -4.5, -2.0, 0.0];

/// A band's width in EV, the Gaussian's sigma. At 1.5 no setting of the four sliders makes the
/// curve fall anywhere, so tones never swap places.
const WIDTH: f32 = 1.5;

/// Contrast's full travel, which takes the slope at middle grey from 0.5 to 1.5.
const CONTRAST: f32 = 0.5;

pub(super) fn luminance(rgb: [f32; 3]) -> f32 {
    LUMA[0] * rgb[0] + LUMA[1] * rgb[1] + LUMA[2] * rgb[2]
}

pub(super) fn prepare(tone: Tone) -> impl Fn([f32; 3]) -> [f32; 3] + Sync + Clone {
    let lut = Lut::new(|y| gain(tone, y));
    move |rgb| {
        let y = luminance(rgb);
        let g = lut.get(y).unwrap_or_else(|| gain(tone, y));
        rgb.map(|v| v * g)
    }
}

/// The factor `tone` multiplies a pixel of luminance `y` by.
fn gain(tone: Tone, y: f32) -> f32 {
    let k = CONTRAST * tone.contrast;
    // The limit at black, where the bands have faded out and the S-curve's slope is 1 − k.
    if y <= 0.0 {
        return 1.0 - k;
    }
    let ev = y.log2();
    let sliders = [tone.blacks, tone.shadows, tone.highlights, tone.whites];
    let ev_gain: f32 = sliders
        .iter()
        .zip(CENTRES)
        .map(|(s, c)| s * (-(ev - c).powi(2) / (2.0 * WIDTH * WIDTH)).exp())
        .sum();
    let banded = y * ev_gain.exp2();
    from_lightness(s_curve(to_lightness(banded), k)) / y
}

/// CIE 1976 L* of luminance `y`, divided by 100.
fn to_lightness(y: f32) -> f32 {
    if y > 216.0 / 24389.0 {
        1.16 * y.cbrt() - 0.16
    } else {
        y * (24389.0 / 2700.0)
    }
}

fn from_lightness(l: f32) -> f32 {
    if l > 0.08 {
        ((l + 0.16) / 1.16).powi(3)
    } else {
        l * (2700.0 / 24389.0)
    }
}

/// `l` less a sine wave of one period over 0–1, so its slope is 1 + k at 0.5 and 1 − k at
/// either end, continued as straight lines beyond them.
fn s_curve(l: f32, k: f32) -> f32 {
    match l {
        ..=0.0 => (1.0 - k) * l,
        1.0.. => 1.0 + (1.0 - k) * (l - 1.0),
        _ => l - k / TAU * (TAU * l).sin(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four sliders at each of their extremes, contrast at both of its own, never make a
    /// darker pixel come out brighter than a lighter one.
    #[test]
    fn the_tone_curve_keeps_rising_at_any_setting() {
        let ys: Vec<f32> = (0..2000)
            .map(|i| (i as f32 / 100.0 - 16.0).exp2())
            .collect();
        for code in 0..81 * 2 {
            let s = |i: u32| (code / 3_i32.pow(i) % 3 - 1) as f32;
            let tone = Tone {
                blacks: s(0),
                shadows: s(1),
                highlights: s(2),
                whites: s(3),
                contrast: if code >= 81 { 1.0 } else { -1.0 },
            };
            let out: Vec<f32> = ys.iter().map(|&y| y * gain(tone, y)).collect();
            assert!(out.windows(2).all(|w| w[1] > w[0]), "{tone:?}");
        }
    }
}

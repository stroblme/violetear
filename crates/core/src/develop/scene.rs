//! White balance and exposure, one 3×3 matrix on linear Rec.2020.
//!
//! White balance is a von Kries adaptation in Bradford's cone space (ICC.1:2022 Annex E, which
//! LightCraft adapts by too), each cone scaled by a gain in EV. Temperature moves the gains along
//! the line from daylight to tungsten light, mostly S against L and M, blue against yellow, and
//! tint moves M against L and S, green against magenta. The matrix is then scaled so white keeps
//! its luminance, and exposure multiplies it by 2^EV as darktable's exposure module multiplies
//! linear light.

use super::{Mat, Params, WhiteBalance, inverse, mul, times, to_f32};

/// Rec.2020 RGB to CIE XYZ under D65 (ITU-R BT.2020's primaries).
pub(super) const REC2020_TO_XYZ: Mat = [
    [0.636_958_048, 0.144_616_904, 0.168_880_975],
    [0.262_700_212, 0.677_998_072, 0.059_301_717],
    [0.0, 0.028_072_693, 1.060_985_058],
];

/// XYZ to the Bradford cone responses L, M and S, linearised as ICC profiles use it.
const BRADFORD: Mat = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];

/// The EV of L against S that temperature's full travel moves, which takes a photo lit by
/// tungsten (CIE illuminant A, 2856 K) and balanced for daylight back to grey.
const TEMPERATURE_EV: f64 = 1.4;
/// The EV of M against L and S that tint's full travel moves, a cast of about 0.03 Δuv.
const TINT_EV: f64 = 0.2;

/// Rec.2020 RGB to Bradford cones.
fn to_cones() -> Mat {
    mul(&BRADFORD, &REC2020_TO_XYZ)
}

/// The cone gains `wb` sets, as EV of L, M and S. Temperature's direction is the one from D65 to
/// illuminant A in log cone space, which holds for the lights between them to within 0.05 of tint.
fn cone_ev(wb: WhiteBalance) -> [f64; 3] {
    let (t, g) = (
        f64::from(wb.temperature) * TEMPERATURE_EV,
        f64::from(wb.tint) * TINT_EV,
    );
    [0.625 * t + 0.5 * g, 0.25 * t - g, -0.875 * t + 0.5 * g]
}

pub(super) fn prepare(params: &Params) -> impl Fn([f32; 3]) -> [f32; 3] + Sync + Clone {
    let cones = to_cones();
    let gains = cone_ev(params.white_balance).map(f64::exp2);
    let scaled = std::array::from_fn(|r| cones[r].map(|v| v * gains[r]));
    let adapt = mul(&inverse(&cones), &scaled);
    let white_y: f64 = (0..3)
        .map(|k| REC2020_TO_XYZ[1][k] * adapt[k].iter().sum::<f64>())
        .sum();
    let scale = f64::from(params.exposure).exp2() / white_y;
    let m = to_f32(&adapt.map(|row| row.map(|v| v * scale)));
    move |rgb| times(&m, rgb)
}

/// The white balance under which `seen`, a colour in linear Rec.2020, turns grey. The two cone
/// ratios it has to change are exactly what temperature and tint move, so this inverts
/// [`cone_ev`] in closed form.
pub(super) fn neutralising(seen: [f64; 3]) -> WhiteBalance {
    let cones = to_cones();
    let cone = |rgb: [f64; 3]| cones.map(|row| row.iter().zip(rgb).map(|(m, v)| m * v).sum());
    let (white, seen): ([f64; 3], [f64; 3]) = (cone([1.0; 3]), cone(seen));
    let ev: [f64; 3] = std::array::from_fn(|i| (white[i] / seen[i]).log2());
    // Whatever the overall gain, L − S is 3/2 of temperature's EV, and L − M is 3/8 of it plus
    // 3/2 of tint's.
    let t = 2.0 * (ev[0] - ev[2]) / 3.0;
    let g = 2.0 * (ev[0] - ev[1]) / 3.0 - t / 4.0;
    WhiteBalance {
        temperature: (t / TEMPERATURE_EV) as f32,
        tint: (g / TINT_EV) as f32,
    }
}

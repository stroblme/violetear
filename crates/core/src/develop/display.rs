//! The display transform, the highlights' roll-off into the display's range.
//!
//! Above a knee, the largest of R, G and B goes through a rational shoulder in the manner of
//! Reinhard's operator, which leaves the knee with slope 1 and approaches white without reaching
//! it. All three channels are scaled alike, so hue and saturation hold, as darktable's filmic does
//! with its max RGB norm. At the default the knee sits at white and nothing changes, since a
//! rendered photo already fits the display and must look as it did.

/// How far below white the knee sits at full strength.
const DEPTH: f32 = 0.5;

pub(super) fn prepare(rolloff: f32) -> impl Fn([f32; 3]) -> [f32; 3] + Sync + Clone {
    let knee = 1.0 - DEPTH * rolloff.clamp(0.0, 1.0);
    let room = 1.0 - knee;
    move |rgb| {
        let peak = rgb[0].max(rgb[1]).max(rgb[2]);
        // No room under white is no roll-off, and the display clips as it would without it.
        if peak <= knee || room <= 0.0 {
            return rgb;
        }
        let over = peak - knee;
        let scale = (knee + over / (1.0 + over / room)) / peak;
        rgb.map(|v| v * scale)
    }
}

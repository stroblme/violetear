// Ported from libgphoto2 (LGPL-2.1-or-later): how Sony's bodies encode their ISO, shutter speed,
// aperture, exposure compensation and focus mode, after _stringify_Sony_ISO,
// _get_Sony_ShutterSpeed, _get_Sony_FNumber and the focus modes of camlibs/ptp2/config.c.
//
// Copyright (C) 2003-2026 Marcus Meissner <marcus@jet.franken.de> and libgphoto2's contributors.
//
// libgphoto2 is licensed "under the terms of the GNU Lesser General Public License as published by
// the Free Software Foundation; either version 2 of the License, or (at your option) any later
// version", and LGPL-2.1 §3 lets this copy be under the GPL-3.0-or-later violetear is under.

//! The settings a window offers for a Sony body, and each value as a photographer reads it.

use crate::Value;

pub const ISO: u16 = 0xd21e;
/// The shutter speed, its seconds as a fraction in 16 bits each, 0 for Bulb.
pub const SHUTTER_SPEED: u16 = 0xd20d;
/// The aperture in hundredths, 1000 for f/10.
pub const F_NUMBER: u16 = 0x5007;
/// The exposure compensation in thousandths of a stop.
pub const EXPOSURE_BIAS: u16 = 0x5010;
/// The focus mode, 1 being manual.
pub const FOCUS_MODE: u16 = 0x500a;

/// The settings a window offers, in the order it shows them, with their short names.
pub const SETTINGS: [(u16, &str); 5] = [
    (ISO, "ISO"),
    (SHUTTER_SPEED, "Shutter"),
    (F_NUMBER, "Aperture"),
    (EXPOSURE_BIAS, "Exposure"),
    (FOCUS_MODE, "Focus"),
];

/// Sony's ISO is the speed in its low 24 bits, all set for Auto, and flags in its top 8, 1 and 2
/// for Multi Frame Noise Reduction as libgphoto2 reads them. The a7C II flags its extended speeds
/// with 0x10, which libgphoto2 also calls noise reduction, and Sony shows them as numbers.
const ISO_AUTO: i128 = 0x00ff_ffff;

/// `value` of setting `code` as a photographer reads it, as `1/200`, `f/1.8` or `+0.3 EV`.
pub fn label(code: u16, value: &Value) -> String {
    let v = match value {
        Value::Int(v) => *v,
        Value::Text(text) => return text.clone(),
        Value::Array(_) => return "…".into(),
    };
    match code {
        ISO => {
            let speed = match v & ISO_AUTO {
                ISO_AUTO => "Auto".to_string(),
                speed => speed.to_string(),
            };
            match v >> 24 {
                1 => format!("{speed} Multi Frame NR"),
                2 => format!("{speed} Multi Frame NR High"),
                _ => speed,
            }
        }
        SHUTTER_SPEED if v == 0 => "Bulb".into(),
        SHUTTER_SPEED => match (v >> 16, v & 0xffff) {
            (1, d) if d > 1 => format!("1/{d}"),
            (n, d) if d > 0 && n % d == 0 => format!("{}″", n / d),
            (n, d) => format!("{:.1}″", n as f64 / d.max(1) as f64),
        },
        F_NUMBER if v % 100 == 0 => format!("f/{}", v / 100),
        F_NUMBER => format!("f/{}.{}", v / 100, v % 100 / 10),
        EXPOSURE_BIAS => {
            let stops = format!("{:.1} EV", v.abs() as f64 / 1000.0);
            match v.signum() {
                1 => format!("+{stops}"),
                -1 => format!("−{stops}"),
                _ => format!("±{stops}"),
            }
        }
        // Sony's names: 2 is the standard's Automatic, a single AF.
        FOCUS_MODE => match v {
            1 => "MF".into(),
            2 => "AF-S".into(),
            0x8004 => "AF-C".into(),
            0x8005 => "AF-A".into(),
            0x8006 => "DMF".into(),
            v => format!("0x{v:04x}"),
        },
        _ => v.to_string(),
    }
}

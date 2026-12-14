//! What a photo is: its kind, the facts its file embeds and the metadata its sidecar holds.

use std::path::Path;

use chrono::{FixedOffset, NaiveDateTime};

/// What the library lists, told by the file's extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    /// A rendered format the editor works on.
    Image,
    /// A camera's sensor data, developed later by a decode stage in front of the same pipeline.
    Raw,
    /// Listed and played beside the photos, never edited.
    Video,
}

const IMAGE: &[&str] = &[
    "jpg", "jpeg", "png", "tif", "tiff", "webp", "heic", "heif", "avif", "jxl", "gif",
];
const RAW: &[&str] = &[
    "3fr", "arw", "cr2", "cr3", "crw", "dcr", "dng", "erf", "iiq", "kdc", "mef", "mos", "mrw",
    "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];
const VIDEO: &[&str] = &["mp4", "mov", "mkv", "avi", "m4v", "webm"];

impl Kind {
    /// The kind of `path` by its extension, any case, or `None` for a file that is no photo or
    /// video, a sidecar among them.
    pub fn of(path: &Path) -> Option<Kind> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        [(IMAGE, Kind::Image), (RAW, Kind::Raw), (VIDEO, Kind::Video)]
            .into_iter()
            .find(|(exts, _)| exts.contains(&ext.as_str()))
            .map(|(_, kind)| kind)
    }
}

/// Pick or reject, the culling decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Flag {
    #[default]
    None,
    Pick,
    Reject,
}

/// The five colour labels digiKam, darktable and Lightroom share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Label {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

/// Where a photo was taken, north and east positive.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Gps {
    /// Degrees from -90 to 90.
    pub lat: f64,
    /// Degrees from -180 to 180.
    pub lon: f64,
    /// Metres above sea level, negative below it.
    pub ele: Option<f64>,
}

/// What the user says about a photo, kept in its XMP sidecar.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Meta {
    /// 1 to 5 stars, `None` unrated.
    pub rating: Option<u8>,
    pub flag: Flag,
    pub label: Option<Label>,
    /// Hierarchical with `/`, as `places/beach`.
    pub tags: Vec<String>,
    pub caption: String,
    pub title: String,
    /// The sidecar's place, which goes before the one the photo's EXIF holds.
    pub gps: Option<Gps>,
}

/// What the file says about itself, read from its embedded EXIF.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Exif {
    /// The camera's clock, in no zone.
    pub taken: Option<NaiveDateTime>,
    /// The zone `taken` was in, where the EXIF names it (`OffsetTimeOriginal`).
    #[serde(with = "zone")]
    pub zone: Option<FixedOffset>,
    pub make: String,
    pub model: String,
    pub lens: String,
    pub focal_mm: Option<f32>,
    pub aperture: Option<f32>,
    pub exposure_s: Option<f32>,
    pub iso: Option<u32>,
    /// Latitude and longitude in degrees, north and east positive. A photo the index hands out
    /// has its sidecar's place here where the sidecar holds one.
    pub gps: Option<(f64, f64)>,
    /// EXIF's 1 to 8, 1 being upright and 0 unknown.
    pub orientation: u8,
    pub width: u32,
    pub height: u32,
}

/// One file of the library as the index lists it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Photo {
    /// The path relative to the library root, with `/` between folders.
    pub rel: String,
    pub kind: Kind,
    pub size: u64,
    pub mtime_ns: i64,
    pub exif: Exif,
    pub meta: Meta,
}

/// A zone as its seconds east of UTC, since chrono gives `FixedOffset` no serde of its own.
mod zone {
    use chrono::FixedOffset;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(zone: &Option<FixedOffset>, s: S) -> Result<S::Ok, S::Error> {
        zone.map(|z| z.local_minus_utc()).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<FixedOffset>, D::Error> {
        Option::<i32>::deserialize(d)?
            .map(|east| {
                FixedOffset::east_opt(east)
                    .ok_or_else(|| serde::de::Error::custom(format!("{east} s is no zone")))
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_is_told_by_extension_in_any_case() {
        let kind = |name: &str| Kind::of(Path::new(name));
        assert_eq!(kind("a/IMG_0001.JPG"), Some(Kind::Image));
        assert_eq!(kind("b.jxl"), Some(Kind::Image));
        assert_eq!(kind("c.CR3"), Some(Kind::Raw));
        assert_eq!(kind("d.dng"), Some(Kind::Raw));
        assert_eq!(kind("e.mp4"), Some(Kind::Video));
        assert_eq!(kind("f.jpg.xmp"), None);
        assert_eq!(kind("notes.txt"), None);
        assert_eq!(kind("jpg"), None);
    }
}

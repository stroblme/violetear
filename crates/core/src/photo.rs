//! What a photo is: its kind, the facts its file embeds and the metadata its sidecar holds.

use std::path::Path;

use chrono::{FixedOffset, NaiveDateTime};

/// What the library lists, told by the file's extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    /// A rendered format the editor works on.
    Image,
    /// A camera's sensor data, developed by a decode stage in front of the same pipeline.
    Raw,
    /// Listed and played beside the photos, never edited.
    Video,
}

/// `hif` is Sony's name for a HEIF.
const IMAGE: &[&str] = &[
    "jpg", "jpeg", "png", "tif", "tiff", "webp", "heic", "heif", "hif", "avif", "jxl", "gif",
];
const RAW: &[&str] = &[
    "3fr", "arw", "cr2", "cr3", "crw", "dcr", "dng", "erf", "iiq", "kdc", "mef", "mos", "mrw",
    "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];
const VIDEO: &[&str] = &["mp4", "mov", "mkv", "avi", "m4v", "webm", "3gp"];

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

impl Flag {
    /// The flag as a search and the command line name it, which is not serde's `Pick`.
    pub fn name(self) -> &'static str {
        match self {
            Flag::None => "none",
            Flag::Pick => "pick",
            Flag::Reject => "reject",
        }
    }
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

impl Label {
    pub const ALL: [Label; 5] = [
        Label::Red,
        Label::Yellow,
        Label::Green,
        Label::Blue,
        Label::Purple,
    ];

    /// The label as a search and the command line name it, which is not serde's `Red`.
    pub fn name(self) -> &'static str {
        match self {
            Label::Red => "red",
            Label::Yellow => "yellow",
            Label::Green => "green",
            Label::Blue => "blue",
            Label::Purple => "purple",
        }
    }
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
    /// The sidecar's copyright notice, which goes before the one the photo's EXIF holds
    /// ([`Photo::copyright`]).
    pub copyright: String,
    /// The sidecar's place, which goes before the one the photo's EXIF holds.
    pub gps: Option<Gps>,
}

impl Meta {
    /// Give the photo `stars`, 0 taking them away. Stars lift a reject, since a sidecar keeps
    /// both in `xmp:Rating` as darktable writes it.
    pub fn set_rating(&mut self, stars: u8) {
        self.rating = (stars > 0).then_some(stars);
        if self.flag == Flag::Reject {
            self.flag = Flag::None;
        }
    }

    /// Pick, reject or unflag the photo. A reject takes the stars, as both live in `xmp:Rating`.
    pub fn set_flag(&mut self, flag: Flag) {
        self.flag = flag;
        if flag == Flag::Reject {
            self.rating = None;
        }
    }
}

/// What the file says about itself, read from its embedded EXIF or a video's boxes.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Exif {
    /// The camera's clock, in no zone.
    pub taken: Option<NaiveDateTime>,
    /// The fraction of `taken`'s second, as the camera writes its digits.
    pub fraction: Option<String>,
    /// The zone `taken` was in, where the EXIF names it (`OffsetTimeOriginal`) or a video does.
    #[serde(with = "zone")]
    pub zone: Option<FixedOffset>,
    pub make: String,
    pub model: String,
    pub lens: String,
    /// The copyright notice.
    pub copyright: String,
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

impl Exif {
    /// The camera as violetear names it, the model alone where it starts with the make, as
    /// `Canon EOS R5` does, else the make and the model.
    pub fn camera(&self) -> String {
        match self.model.starts_with(&self.make) {
            true => self.model.clone(),
            false => format!("{} {}", self.make, self.model).trim().to_string(),
        }
    }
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

impl Photo {
    /// The photo's copyright notice, its sidecar's or, where that holds none, its EXIF's.
    pub fn copyright(&self) -> &str {
        match self.meta.copyright.as_str() {
            "" => &self.exif.copyright,
            notice => notice,
        }
    }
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
        assert_eq!(kind("DSC00001.HIF"), Some(Kind::Image));
        assert_eq!(kind("c.CR3"), Some(Kind::Raw));
        assert_eq!(kind("d.dng"), Some(Kind::Raw));
        assert_eq!(kind("e.mp4"), Some(Kind::Video));
        assert_eq!(kind("VID_1.3gp"), Some(Kind::Video));
        assert_eq!(kind("f.jpg.xmp"), None);
        assert_eq!(kind("notes.txt"), None);
        assert_eq!(kind("jpg"), None);
    }

    #[test]
    fn stars_lift_a_reject_and_a_reject_takes_the_stars() {
        let mut meta = Meta {
            rating: Some(4),
            ..Meta::default()
        };
        meta.set_flag(Flag::Reject);
        assert_eq!((meta.rating, meta.flag), (None, Flag::Reject));
        meta.set_rating(2);
        assert_eq!((meta.rating, meta.flag), (Some(2), Flag::None));
        meta.set_flag(Flag::Pick);
        assert_eq!((meta.rating, meta.flag), (Some(2), Flag::Pick));
    }

    #[test]
    fn the_camera_is_its_model_alone_where_that_names_the_make() {
        let camera = |make: &str, model: &str| {
            let exif = Exif {
                make: make.to_string(),
                model: model.to_string(),
                ..Exif::default()
            };
            exif.camera()
        };
        assert_eq!(camera("Canon", "Canon EOS R5"), "Canon EOS R5");
        assert_eq!(camera("FUJIFILM", "X-T5"), "FUJIFILM X-T5");
        assert_eq!(camera("", ""), "");
    }
}

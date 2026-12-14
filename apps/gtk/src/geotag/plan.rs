//! What the Geotag dialog's preview makes of a plan: which photos Apply writes, as
//! `Library::geotag` chooses them, and why each of the others is left, with the time zones the
//! dialog offers.

use chrono::{DateTime, Duration, FixedOffset, Utc};
use colibri_core::geotag::{self, Point};
use colibri_core::{Gps, Photo};
use gtk::glib;

/// The UTC offsets in use somewhere, in minutes, which the time zone row offers.
pub const ZONES: [i32; 38] = [
    -720, -660, -600, -570, -540, -480, -420, -360, -300, -240, -210, -180, -120, -60, 0, 60, 120,
    180, 210, 240, 270, 300, 330, 345, 360, 390, 420, 480, 525, 540, 570, 600, 630, 660, 720, 765,
    780, 840,
];

/// Why a photo is not placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
    /// It has a place already, which stays without Replace.
    Placed,
    Undated,
    /// It was taken before the track starts or after it ends.
    Outside,
    /// It falls in a pause of the track longer than the gap.
    Gap,
}

impl Miss {
    pub fn said(self) -> &'static str {
        match self {
            Miss::Placed => "Has a place already",
            Miss::Undated => "Has no capture time",
            Miss::Outside => "Taken outside the track",
            Miss::Gap => "Taken in a gap of the track",
        }
    }
}

/// A plan and what the preview makes of it.
pub struct Planned {
    pub plan: Vec<(String, Option<Gps>)>,
    /// What each photo not written misses, in the photos' order.
    pub misses: Vec<(String, Miss)>,
    /// How many photos Apply writes.
    pub placed: usize,
}

/// The plan of `photos` by `track` and what the preview says of it: which photos Apply writes,
/// as `Library::geotag` chooses them, and why each of the others is left.
pub fn planned(
    photos: &[Photo],
    track: &[Point],
    zone: FixedOffset,
    offset: Duration,
    gap: Duration,
    replace: bool,
) -> Planned {
    let plan = geotag::plan(photos, track, zone, offset, gap);
    let (first, last) = (track[0].time - gap, track[track.len() - 1].time + gap);
    let misses: Vec<(String, Miss)> = (photos.iter().zip(&plan))
        .filter_map(|(photo, (rel, gps))| {
            let miss = match (gps, geotag::taken_utc(photo, zone, offset)) {
                (Some(_), _) if photo.exif.gps.is_some() && !replace => Miss::Placed,
                (Some(_), _) => return None,
                (None, None) => Miss::Undated,
                (None, Some(at)) if at < first || at > last => Miss::Outside,
                (None, Some(_)) => Miss::Gap,
            };
            Some((rel.clone(), miss))
        })
        .collect();
    let placed = plan.iter().filter(|(_, gps)| gps.is_some()).count()
        - misses.iter().filter(|(_, m)| *m == Miss::Placed).count();
    Planned {
        plan,
        misses,
        placed,
    }
}

/// The system's offset from UTC at `at`, in minutes, which changes with daylight saving time.
pub(crate) fn local_offset(at: DateTime<Utc>) -> i32 {
    glib::DateTime::from_unix_local(at.timestamp())
        .map_or(0, |t| (t.utc_offset().as_seconds() / 60) as i32)
}

/// Where among [`ZONES`] the offset nearest `minutes` is.
pub fn nearest_zone(minutes: i32) -> u32 {
    (ZONES.iter().enumerate())
        .min_by_key(|(_, m)| (*m - minutes).abs())
        .map_or(0, |(at, _)| at as u32)
}

/// A UTC offset as the time zone row names it, `UTC+05:30`.
pub fn zone_name(minutes: i32) -> String {
    let sign = if minutes < 0 { '−' } else { '+' };
    let m = minutes.abs();
    format!("UTC{sign}{:02}:{:02}", m / 60, m % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use colibri_core::{Exif, Kind, Meta};

    fn photo(rel: &str, minute: Option<u32>, placed: bool) -> Photo {
        Photo {
            rel: rel.to_string(),
            kind: Kind::Image,
            size: 1,
            mtime_ns: 1,
            exif: Exif {
                taken: minute.map(|m| {
                    chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
                        .unwrap()
                        .and_hms_opt(15, m, 0)
                        .unwrap()
                }),
                gps: placed.then_some((1.0, 2.0)),
                ..Exif::default()
            },
            meta: Meta::default(),
        }
    }

    /// Points every minute from 15:00 to 15:10 UTC, and again from 15:40 to 15:50.
    fn track() -> Vec<Point> {
        let at = |m: u32| {
            chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
                .unwrap()
                .and_hms_opt(15, m, 0)
                .unwrap()
                .and_utc()
        };
        (0..=10)
            .chain(40..=50)
            .map(|m| Point {
                time: at(m),
                gps: Gps {
                    lat: 47.0 + f64::from(m) / 1000.0,
                    lon: 8.0,
                    ele: None,
                },
            })
            .collect()
    }

    #[test]
    fn the_preview_says_why_each_photo_is_left() {
        let photos = [
            photo("in.jpg", Some(5), false),
            photo("placed.jpg", Some(6), true),
            photo("gap.jpg", Some(25), false),
            photo("after.jpg", Some(59), false),
            photo("undated.jpg", None, false),
        ];
        let utc = FixedOffset::east_opt(0).unwrap();
        let gap = Duration::minutes(5);
        let planned = planned(&photos, &track(), utc, Duration::zero(), gap, false);
        assert_eq!(planned.placed, 1);
        let misses: Vec<(&str, Miss)> = (planned.misses.iter())
            .map(|(rel, miss)| (rel.as_str(), *miss))
            .collect();
        assert_eq!(
            misses,
            [
                ("placed.jpg", Miss::Placed),
                ("gap.jpg", Miss::Gap),
                ("after.jpg", Miss::Outside),
                ("undated.jpg", Miss::Undated),
            ]
        );
        let replaced = planned_with_replace(&photos);
        assert_eq!(replaced.placed, 2);
    }

    fn planned_with_replace(photos: &[Photo]) -> Planned {
        let utc = FixedOffset::east_opt(0).unwrap();
        planned(
            photos,
            &track(),
            utc,
            Duration::zero(),
            Duration::minutes(5),
            true,
        )
    }

    #[test]
    fn zones_are_named_and_the_nearest_is_found() {
        assert_eq!(zone_name(-210), "UTC−03:30");
        assert_eq!(zone_name(345), "UTC+05:45");
        assert_eq!(ZONES[nearest_zone(61) as usize], 60);
        assert_eq!(ZONES[nearest_zone(0) as usize], 0);
    }
}

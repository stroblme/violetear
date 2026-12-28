//! What the Geotag dialog's preview makes of a plan: which photos Apply writes, as
//! `Library::geotag` chooses them, and why each of the others is left, with the named time zones
//! the dialog offers and their offsets at a photo's time, which GLib reads from the system's tzdata.

use chrono::{DateTime, Duration, FixedOffset, NaiveDateTime, Offset, Utc};
use gtk::glib;
use std::path::PathBuf;
use violetear_core::geotag::{self, Point};
use violetear_core::{Gps, Photo};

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
    /// Where Apply places each photo it writes, in the photos' order.
    pub placed: Vec<Gps>,
}

/// The plan of `photos` by `track` and what the preview says of it: which photos Apply writes,
/// as `Library::geotag` chooses them, and why each of the others is left.
pub fn planned(
    photos: &[Photo],
    track: &[Point],
    zone: &glib::TimeZone,
    offset: Duration,
    gap: Duration,
    replace: bool,
) -> Planned {
    let zone = |at| offset_at(zone, at);
    let plan = geotag::plan(photos, track, zone, offset, gap);
    let (first, last) = (track[0].time - gap, track[track.len() - 1].time + gap);
    let (mut misses, mut placed) = (Vec::new(), Vec::new());
    for (photo, (rel, gps)) in photos.iter().zip(&plan) {
        let miss = match (gps, geotag::taken_utc(photo, zone, offset)) {
            (Some(_), _) if photo.exif.gps.is_some() && !replace => Miss::Placed,
            (Some(gps), _) => {
                placed.push(*gps);
                continue;
            }
            (None, None) => Miss::Undated,
            (None, Some(at)) if at < first || at > last => Miss::Outside,
            (None, Some(_)) => Miss::Gap,
        };
        misses.push((rel.clone(), miss));
    }
    Planned {
        plan,
        misses,
        placed,
    }
}

/// The named zones of the system's tzdata that its `zone.tab` lists by country, and UTC, the
/// system's own zone first and the rest in order.
pub fn zones() -> Vec<String> {
    let dir = std::env::var_os("TZDIR").map_or_else(|| "/usr/share/zoneinfo".into(), PathBuf::from);
    let table = std::fs::read_to_string(dir.join("zone.tab")).unwrap_or_default();
    let named = (table.lines())
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split('\t').nth(2));
    let mut zones: Vec<String> = named.chain(["UTC"]).map(str::to_string).collect();
    zones.sort();
    zones.dedup();
    let local = glib::TimeZone::local().identifier().to_string();
    zones.retain(|zone| *zone != local);
    zones.insert(0, local);
    zones
}

/// The offset from UTC `zone` had at the local time `at`, daylight saving time as it was on that
/// day. A time the clocks skipped as they went forward reads as GLib moves it on past the change.
pub fn offset_at(zone: &glib::TimeZone, at: NaiveDateTime) -> FixedOffset {
    let (interval, _) = zone.adjust_time(glib::TimeType::Standard, at.and_utc().timestamp());
    FixedOffset::east_opt(zone.offset(interval)).unwrap_or(Utc.fix())
}

/// The offset from UTC `zone` had at the instant `at`.
pub fn offset_then(zone: &glib::TimeZone, at: DateTime<Utc>) -> FixedOffset {
    let interval = zone.find_interval(glib::TimeType::Universal, at.timestamp());
    FixedOffset::east_opt(zone.offset(interval)).unwrap_or(Utc.fix())
}

#[cfg(test)]
mod tests {
    use super::*;
    use violetear_core::{Exif, Kind, Meta};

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
        let gap = Duration::minutes(5);
        let utc = glib::TimeZone::utc();
        let planned = planned(&photos, &track(), &utc, Duration::zero(), gap, false);
        assert_eq!(planned.placed.len(), 1);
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
        assert_eq!(replaced.placed.len(), 2);
    }

    fn planned_with_replace(photos: &[Photo]) -> Planned {
        planned(
            photos,
            &track(),
            &glib::TimeZone::utc(),
            Duration::zero(),
            Duration::minutes(5),
            true,
        )
    }

    /// Zürich on winter and summer time, and on the night its clocks went forward in 2026.
    #[test]
    fn a_named_zone_keeps_the_offset_of_each_date_and_the_systems_comes_first() {
        let zurich = glib::TimeZone::from_identifier(Some("Europe/Zurich")).unwrap();
        let at = |month, day, hour| {
            let date = chrono::NaiveDate::from_ymd_opt(2026, month, day).unwrap();
            date.and_hms_opt(hour, 30, 0).unwrap()
        };
        let east = |at| offset_at(&zurich, at).local_minus_utc() / 3600;
        assert_eq!((east(at(1, 1, 12)), east(at(7, 1, 12))), (1, 2));
        assert_eq!(east(at(3, 29, 2)), 2, "02:30 never was");
        let noon = at(7, 1, 10).and_utc();
        assert_eq!(offset_then(&zurich, noon).local_minus_utc(), 7200);
        let zones = zones();
        assert_eq!(zones[0], glib::TimeZone::local().identifier());
        assert!(zones.iter().any(|z| z == "Europe/Zurich"));
        assert!(zones.iter().any(|z| z == "UTC"));
    }
}

//! Geotagging from a GPX track, each photo placed where the track was when it was taken.
//!
//! A camera's clock names no zone and may run off, so a capture time becomes UTC through the zone
//! the photo's EXIF names, or else the offset the zone given had at that time, less how far the
//! clock ran ahead. Between two
//! track points at most `max_gap` apart the place is interpolated linearly, as darktable does, and
//! across a longer gap, where the logger paused or lost its signal, the nearest point stands if it
//! lies within `max_gap`. [`plan`] writes nothing, and `Library::geotag` writes what it planned.

use chrono::{DateTime, Duration, FixedOffset, NaiveDateTime, Utc};
use roxmltree::{Document, Node};

use crate::photo::{Gps, Photo};
use crate::{Error, Result};

/// How far a photo may lie from the track points that place it, unless the caller says.
pub const MAX_GAP: Duration = Duration::minutes(5);

/// The largest gap a photo may lie in for `track`, oldest first: twice the usual spacing of its
/// points, the lower median, so a logger sampling less often than [`MAX_GAP`] still places the photos
/// between its points while a pause of more than one missed point leaves them, and never less
/// than [`MAX_GAP`].
pub fn gap(track: &[Point]) -> Duration {
    let mut spacings: Vec<Duration> = track.windows(2).map(|w| w[1].time - w[0].time).collect();
    spacings.sort();
    let usual = spacings.get(spacings.len().saturating_sub(1) / 2);
    let usual = usual.copied().unwrap_or_default();
    (usual * 2).max(MAX_GAP)
}

/// One point of a track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub time: DateTime<Utc>,
    pub gps: Gps,
}

/// The timed points of every track in the GPX 1.0 or 1.1 `text`, oldest first. A point without
/// a time or a place is left out, since nothing can be placed by it.
pub fn parse(text: &str) -> Result<Vec<Point>> {
    let doc = Document::parse(text).map_err(|e| Error::Gpx(e.to_string()))?;
    // By local name, since GPX 1.0 and 1.1 differ in their namespace and some files have none.
    if doc.root_element().tag_name().name() != "gpx" {
        return Err(Error::Gpx("it is no GPX file".to_string()));
    }
    let number = |text: Option<&str>| text?.trim().parse::<f64>().ok();
    let mut points: Vec<Point> = (doc.descendants())
        .filter(|n| n.tag_name().name() == "trkpt")
        .filter_map(|n| {
            let gps = Gps {
                lat: number(n.attribute("lat"))?,
                lon: number(n.attribute("lon"))?,
                ele: number(child(n, "ele")),
            };
            Some(Point {
                time: utc(child(n, "time")?.trim())?,
                gps,
            })
        })
        .collect();
    points.sort_by_key(|p| p.time);
    Ok(points)
}

/// Each of `photos` by its path with the place `track` puts it at, `None` where it has no capture
/// time or lies farther than `max_gap` from every point.
///
/// A capture time is read in the zone the photo's EXIF names, else in the offset `zone` gives for
/// that local time, and `offset` is how far the camera's clock ran ahead of the true time, so a
/// clock 30 s fast takes 30 s off.
pub fn plan(
    photos: &[Photo],
    track: &[Point],
    zone: impl Fn(NaiveDateTime) -> FixedOffset,
    offset: Duration,
    max_gap: Duration,
) -> Vec<(String, Option<Gps>)> {
    let mut track = track.to_vec();
    track.sort_by_key(|p| p.time);
    (photos.iter())
        .map(|photo| {
            let at = taken_utc(photo, &zone, offset);
            (
                photo.rel.clone(),
                at.and_then(|at| place(&track, at, max_gap)),
            )
        })
        .collect()
}

/// When `photo` was taken as [`plan`] reads it: its capture time less `offset`, in the zone its
/// EXIF names, else in the offset `zone` gives for that local time. `None` for a photo without a
/// capture time.
pub fn taken_utc(
    photo: &Photo,
    zone: impl Fn(NaiveDateTime) -> FixedOffset,
    offset: Duration,
) -> Option<DateTime<Utc>> {
    let local = photo.exif.taken? - offset;
    let east = photo
        .exif
        .zone
        .unwrap_or_else(|| zone(local))
        .local_minus_utc();
    Some((local - Duration::seconds(i64::from(east))).and_utc())
}

/// Where `track`, oldest first, was at `at`, on a straight line in degrees between two points,
/// which crosses the antimeridian where that way is the shorter.
fn place(track: &[Point], at: DateTime<Utc>, max_gap: Duration) -> Option<Gps> {
    let next = track.partition_point(|p| p.time < at);
    let before = next.checked_sub(1).map(|i| track[i]);
    let after = track.get(next).copied();
    if let (Some(a), Some(b)) = (before, after)
        && b.time - a.time <= max_gap
    {
        let span = (b.time - a.time).num_milliseconds();
        let share = match span {
            0 => 0.0,
            span => (at - a.time).num_milliseconds() as f64 / span as f64,
        };
        let mix = |x: f64, y: f64| x + share * (y - x);
        let east = b.gps.lon - a.gps.lon;
        let lon = a.gps.lon + share * (east - 360.0 * (east / 360.0).round());
        return Some(Gps {
            lat: mix(a.gps.lat, b.gps.lat),
            lon: match lon {
                180.0.. => lon - 360.0,
                ..-180.0 => lon + 360.0,
                _ => lon,
            },
            ele: a.gps.ele.zip(b.gps.ele).map(|(x, y)| mix(x, y)),
        });
    }
    let away = |p: &Point| (p.time - at).abs();
    (before.into_iter().chain(after))
        .filter(|p| away(p) <= max_gap)
        .min_by_key(away)
        .map(|p| p.gps)
}

/// The text of `node`'s child `name`.
fn child<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|c| c.tag_name().name() == name)?
        .text()
}

/// A GPX time, which is UTC, read as such where it leaves out its `Z`.
fn utc(text: &str) -> Option<DateTime<Utc>> {
    let zoneless = || NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f").ok();
    (DateTime::parse_from_rfc3339(text).ok().map(|t| t.to_utc()))
        .or_else(|| zoneless().map(|t| t.and_utc()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo::{Exif, Kind};
    use chrono::Datelike;

    const GPX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="violetear" xmlns="http://www.topografix.com/GPX/1/1">
 <trk><trkseg>
  <trkpt lat="46.0" lon="8.0"><ele>1000</ele><time>2025-08-03T06:00:00Z</time></trkpt>
  <trkpt lat="46.1" lon="8.2"><ele>1200</ele><time>2025-08-03T06:02:00.000Z</time></trkpt>
  <trkpt lat="0" lon="0"><ele>0</ele></trkpt>
 </trkseg></trk>
 <trk><trkseg>
  <trkpt lat="47.0" lon="9.0"><time>2025-08-03T07:00:00Z</time></trkpt>
 </trkseg></trk>
</gpx>"#;

    fn photo(rel: &str, taken: Option<&str>, zone: Option<i32>) -> Photo {
        Photo {
            rel: rel.to_string(),
            kind: Kind::Image,
            size: 1,
            mtime_ns: 1,
            exif: Exif {
                taken: taken.map(|t| {
                    NaiveDateTime::parse_from_str(&format!("2025-08-03 {t}"), "%Y-%m-%d %H:%M:%S")
                        .unwrap()
                }),
                zone: zone.and_then(FixedOffset::east_opt),
                ..Exif::default()
            },
            meta: Default::default(),
        }
    }

    /// The camera is on UTC+2 and its clock runs 30 s fast, so 08:01:30 on it is 06:01:00 UTC,
    /// halfway between the first two points.
    #[test]
    fn a_photo_is_placed_between_two_points_by_its_clock_and_refused_far_from_the_track() {
        let track = parse(GPX).unwrap();
        assert_eq!(track.len(), 3, "the point without a time is left out");
        let gpx_1_0 = GPX.replace("GPX/1/1", "GPX/1/0").replace("1.1", "1.0");
        assert_eq!(parse(&gpx_1_0).unwrap(), track);

        let photos = [
            photo("half.jpg", Some("08:01:30"), None),
            // Its EXIF names UTC+1, which goes before the zone given.
            photo("zoned.jpg", Some("07:01:30"), Some(3600)),
            // 3 min after a point and 55 min before the next, a pause in the track.
            photo("paused.jpg", Some("08:05:30"), None),
            photo("far.jpg", Some("08:30:30"), None),
            photo("undated.jpg", None, None),
        ];
        let zone = FixedOffset::east_opt(2 * 3600).unwrap();
        let planned = plan(&photos, &track, |_| zone, Duration::seconds(30), MAX_GAP);
        let near = |got: Option<Gps>, (lat, lon, ele): (f64, f64, f64)| {
            let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
            got.is_some_and(|g| {
                close(g.lat, lat) && close(g.lon, lon) && g.ele.is_some_and(|e| close(e, ele))
            })
        };
        assert!(near(planned[0].1, (46.05, 8.1, 1100.0)), "{planned:?}");
        assert!(near(planned[1].1, (46.05, 8.1, 1100.0)), "{planned:?}");
        assert!(near(planned[2].1, (46.1, 8.2, 1200.0)), "{planned:?}");
        assert_eq!((planned[3].1, planned[4].1), (None, None));
        assert_eq!(planned[4].0, "undated.jpg");

        assert!(matches!(parse("<kml/>"), Err(Error::Gpx(_))));
    }

    /// Points `(minute, longitude)` after 06:00 UTC on the photos' day, at 46° north.
    fn track(points: &[(i64, f64)]) -> Vec<Point> {
        let six = utc("2025-08-03T06:00:00Z").unwrap();
        (points.iter())
            .map(|&(minute, lon)| Point {
                time: six + Duration::minutes(minute),
                gps: Gps {
                    lat: 46.0,
                    lon,
                    ele: None,
                },
            })
            .collect()
    }

    /// A logger every ten minutes that paused for an hour after its third point.
    #[test]
    fn a_sparse_loggers_photos_are_interpolated_while_a_pause_still_leaves_them() {
        let track = track(&[(0, 8.0), (10, 8.1), (20, 8.2), (80, 9.0), (90, 9.1)]);
        assert_eq!(gap(&track), Duration::minutes(20));
        assert_eq!(
            gap(&parse(GPX).unwrap()),
            MAX_GAP,
            "a dense logger keeps five minutes"
        );
        let photos = [
            photo("between.jpg", Some("06:05:00"), None),
            photo("paused.jpg", Some("06:50:00"), None),
        ];
        let utc = FixedOffset::east_opt(0).unwrap();
        let planned = plan(&photos, &track, |_| utc, Duration::zero(), gap(&track));
        let lon = planned[0].1.map(|g| g.lon);
        assert!(
            lon.is_some_and(|lon| (lon - 8.05).abs() < 1e-9),
            "{planned:?}"
        );
        assert_eq!(planned[1].1, None, "{planned:?}");
    }

    /// Points either side of the antimeridian, a minute apart.
    #[test]
    fn a_photo_between_points_across_the_antimeridian_is_placed_the_short_way() {
        let track = track(&[(0, 179.9), (1, -179.9)]);
        let photos = [
            photo("west.jpg", Some("06:00:15"), None),
            photo("east.jpg", Some("06:00:45"), None),
        ];
        let utc = FixedOffset::east_opt(0).unwrap();
        let planned = plan(&photos, &track, |_| utc, Duration::zero(), MAX_GAP);
        let lon = |i: usize| planned[i].1.map_or(0.0, |g| g.lon);
        assert!((lon(0) - 179.95).abs() < 1e-9, "{planned:?}");
        assert!((lon(1) + 179.95).abs() < 1e-9, "{planned:?}");
    }

    /// A zone on summer time from April, asked for the photo's own time, a clock 30 s fast taken
    /// off first.
    #[test]
    fn the_zone_gives_the_offset_at_each_photos_own_time() {
        let track = track(&[(0, 8.0), (2, 8.2)]);
        let asked = std::cell::RefCell::new(Vec::new());
        let summer = |at: NaiveDateTime| {
            asked.borrow_mut().push(at);
            let hours = if at.month() >= 4 { 2 } else { 1 };
            FixedOffset::east_opt(hours * 3600).unwrap()
        };
        let photos = [photo("summer.jpg", Some("08:01:30"), None)];
        let planned = plan(&photos, &track, summer, Duration::seconds(30), MAX_GAP);
        assert!(
            planned[0].1.is_some_and(|g| (g.lon - 8.1).abs() < 1e-9),
            "{planned:?}"
        );
        let expected = NaiveDateTime::parse_from_str("2025-08-03 08:01:00", "%Y-%m-%d %H:%M:%S");
        assert_eq!(*asked.borrow(), [expected.unwrap()]);
    }
}

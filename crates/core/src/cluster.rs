//! Places on the Web Mercator world the map draws, and photos gathered into clusters by the
//! squares of a grid they fall in at a whole zoom level.
//!
//! A world point is in pixels at zoom 0, where the world is one 256-pixel tile, so at zoom `z`
//! it lies `2^z` times as far from the corner. The grid is laid on the world rather than on the
//! screen, so panning never moves a photo from one cluster to another.

use std::collections::BTreeMap;
use std::f64::consts::PI;

/// The world's width in pixels at zoom 0, one tile.
pub const TILE: f64 = 256.0;
/// The grid square that gathers a cluster, a little larger than a marker so two seldom overlap.
pub const CELL: f64 = 64.0;
/// The closest zoom a fit or Show on Map goes to, a city across, where the bundled world still
/// draws a coast or a name (user decision 2026-12-15). The map itself goes on to 18, so photos close
/// together still part.
pub const CLOSE: f64 = 12.0;
/// The farthest latitude Web Mercator draws, where the world is square.
const MAX_LATITUDE: f64 = 85.051_128_78;

/// The world point of `lat` and `lon`, from 0 to 256 across from the antimeridian and down from
/// the north.
pub fn world(lat: f64, lon: f64) -> (f64, f64) {
    let lat = lat.clamp(-MAX_LATITUDE, MAX_LATITUDE).to_radians();
    let x = (lon + 180.0) / 360.0 * TILE;
    let y = (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / PI) / 2.0 * TILE;
    (x, y)
}

/// The copy of the world point across `x` nearest `to`, the short way round the antimeridian, as
/// the world repeats past its edges.
pub fn across(x: f64, to: f64) -> f64 {
    x + ((to - x) / TILE).round() * TILE
}

/// The latitude and longitude of the world point `(x, y)`, a longitude past ±180 for one past the
/// world's edges.
pub fn location(x: f64, y: f64) -> (f64, f64) {
    let lat = (PI * (1.0 - 2.0 * y / TILE)).sinh().atan().to_degrees();
    (lat, x / TILE * 360.0 - 180.0)
}

/// Photos that fall in one square of the grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    /// The square, counted in squares across and down the world.
    pub cell: (i64, i64),
    /// Where its photos are among those given, in their order.
    pub members: Vec<usize>,
    /// Its marker's place, the middle of its photos' world points.
    pub lat: f64,
    pub lon: f64,
}

/// The places `spots`, each a latitude and longitude, gathered by the squares of `cell` pixels
/// they fall in at `zoom`, in the order of their squares.
///
/// The grid sits a third of a square in from the world's corner, since the antimeridian, the
/// prime meridian and the equator would be squares' edges at every zoom and part the photos on
/// either side for good. Its columns wrap around the world, so a square can straddle the
/// antimeridian.
pub fn clusters(spots: &[(f64, f64)], zoom: u32, cell: f64) -> Vec<Cluster> {
    let scale = f64::from(1u32 << zoom.min(30)) / cell;
    let columns = (TILE * scale).round() as i64;
    let square = |v: f64| (v * scale + 1.0 / 3.0).floor() as i64;
    let mut squares: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    let points: Vec<(f64, f64)> = spots.iter().map(|&(lat, lon)| world(lat, lon)).collect();
    for (i, (x, y)) in points.iter().enumerate() {
        squares
            .entry((square(*x).rem_euclid(columns), square(*y)))
            .or_default()
            .push(i);
    }
    (squares.into_iter())
        .map(|(cell, members)| {
            let n = members.len() as f64;
            // Each across from the first the short way round, then back onto the world.
            let first = points[members[0]].0;
            let x = members
                .iter()
                .map(|&i| across(points[i].0, first))
                .sum::<f64>()
                / n;
            let y = members.iter().map(|&i| points[i].1).sum::<f64>() / n;
            let (lat, lon) = location(x.rem_euclid(TILE), y);
            Cluster {
                cell,
                members,
                lat,
                lon,
            }
        })
        .collect()
}

/// The centre and the zoom, at most `max_zoom`, that show every one of `spots` within the middle
/// four fifths of a `width` × `height` view, `None` for no spots.
///
/// Across, the span is the least that holds every spot round the world, which leaves out the
/// widest gap between neighbours, the antimeridian's among them and kept out among equals, so
/// spots either side of the antimeridian are framed the short way across it.
pub fn fit(
    spots: &[(f64, f64)],
    width: f64,
    height: f64,
    max_zoom: f64,
) -> Option<(f64, f64, f64)> {
    let points: Vec<(f64, f64)> = spots.iter().map(|&(lat, lon)| world(lat, lon)).collect();
    let (top, bottom) = (points.iter()).fold((f64::MAX, f64::MIN), |(top, bottom), p| {
        (top.min(p.1), bottom.max(p.1))
    });
    let mut xs: Vec<f64> = points.iter().map(|p| p.0).collect();
    xs.sort_by(f64::total_cmp);
    let (first, last) = (*xs.first()?, *xs.last()?);
    // Each gap and the spot east of it.
    let gaps = xs.windows(2).map(|w| (w[1] - w[0], w[1]));
    let (gap, west) =
        (gaps.chain([(first + TILE - last, first)])).max_by(|a, b| a.0.total_cmp(&b.0))?;
    let across = TILE - gap;
    // How many doublings bring `extent` to four fifths of `size`.
    let zoom = |extent: f64, size: f64| match extent > 0.0 {
        true => (0.8 * size / extent).log2(),
        false => max_zoom,
    };
    let z = zoom(across, width).min(zoom(bottom - top, height));
    let (lat, lon) = location((west + across / 2.0).rem_euclid(TILE), (top + bottom) / 2.0);
    Some((lat, lon, z.clamp(1.0, max_zoom)))
}

/// The zoom at which the world's height fills a view `height` pixels tall, which the map never
/// zooms out past, so the world is never shown smaller than the view.
pub fn floor(height: f64) -> f64 {
    (height / TILE).log2().max(0.0)
}

/// Where each of `n` markers of a fanned cluster stands from its point, in pixels: a grid of rows
/// `pitch` apart, as square as `n` allows and centred on the point, filled row by row.
pub fn fan(n: usize, pitch: f64) -> Vec<(f64, f64)> {
    let columns = (n as f64).sqrt().ceil().max(1.0) as usize;
    let rows = n.div_ceil(columns);
    let middle = |count: usize, i: usize| (i as f64 - (count as f64 - 1.0) / 2.0) * pitch;
    (0..n)
        .map(|i| {
            let (row, column) = (i / columns, i % columns);
            // A last row cut short is centred too.
            let across = match row + 1 == rows {
                true => n - row * columns,
                false => columns,
            };
            (middle(across, column), middle(rows, row))
        })
        .collect()
}

/// The whole zoom level a step in, or out with `out`, goes to from `zoom`, a level a hair off a
/// whole one counting as that one, so the step still moves a whole level.
pub fn stepped(zoom: f64, out: bool) -> f64 {
    const HAIR: f64 = 1e-6;
    match out {
        true => (zoom - HAIR).ceil() - 1.0,
        false => (zoom + HAIR).floor() + 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_world_point_reads_back_as_its_place() {
        assert_eq!(world(0.0, -180.0), (0.0, 128.0));
        let (x, y) = world(46.5583, 7.9958);
        let (lat, lon) = location(x, y);
        assert!((lat - 46.5583).abs() < 1e-9 && (lon - 7.9958).abs() < 1e-9);
    }

    /// Lisbon and the two Alps folders of the generated library, a few kilometres apart there.
    #[test]
    fn nearby_photos_share_a_cluster_until_the_zoom_parts_them() {
        let spots = [
            (38.7223, -9.1393),
            (46.5583, 7.9958),
            (46.5370, 7.9620),
            (38.7225, -9.1390),
        ];
        let at = |zoom| -> Vec<Vec<usize>> {
            let clusters = clusters(&spots, zoom, 64.0);
            clusters.into_iter().map(|c| c.members).collect()
        };
        assert_eq!(at(4), [vec![0, 3], vec![1, 2]]);
        assert_eq!(at(14), [vec![0, 3], vec![2], vec![1]]);
        assert_eq!(at(19).len(), 4);
        let alps = &clusters(&spots, 4, 64.0)[1];
        assert!((alps.lat - 46.5477).abs() < 0.01 && (alps.lon - 7.9789).abs() < 1e-6);
    }

    /// Photos a stone's throw apart either side of the antimeridian or the prime meridian, which
    /// a grid on the world's corner would part at every zoom.
    #[test]
    fn photos_either_side_of_the_antimeridian_or_greenwich_share_a_cluster() {
        let fiji = clusters(&[(-17.0, 179.98), (-17.0, -179.98)], 4, 64.0);
        assert_eq!(fiji.len(), 1);
        assert!(fiji[0].lon.abs() > 179.9, "{}", fiji[0].lon);
        assert_eq!(clusters(&[(51.48, -0.01), (51.48, 0.01)], 8, 64.0).len(), 1);
    }

    /// Fiji and Samoa, either side of the antimeridian, and two photos a stone's throw apart on
    /// it, framed the short way across it, and the copy of a place nearest a view across it.
    #[test]
    fn a_fit_across_the_antimeridian_frames_the_places_the_short_way() {
        let spots = [
            (-17.7, 178.1),
            (-13.8, -171.8),
            (-16.8, 179.99),
            (-16.8, -179.99),
        ];
        let (lat, lon, zoom) = fit(&spots, 800.0, 600.0, 15.0).unwrap();
        assert!(lon < -176.0 && lon > -177.5 && lat < -14.0, "{lat} {lon}");
        assert!(zoom > 5.0, "{zoom}");
        let scale = 2f64.powf(zoom);
        let (cx, cy) = world(lat, lon);
        for (x, y) in spots.map(|(lat, lon)| world(lat, lon)) {
            let x = across(x, cx);
            assert!(((x - cx) * scale).abs() <= 400.0 && ((y - cy) * scale).abs() <= 300.0);
        }
        assert_eq!(across(1.0, 255.0), 257.0);
        assert_eq!(across(255.0, 1.0), -1.0);
        assert_eq!(across(100.0, 120.0), 100.0);
        assert!((location(257.0, 128.0).1 - 181.40625).abs() < 1e-9);
    }

    #[test]
    fn a_step_lands_on_the_next_whole_level() {
        assert_eq!(stepped(4.0, false), 5.0);
        assert_eq!(stepped(4.0, true), 3.0);
        assert_eq!(stepped(4.3, false), 5.0);
        assert_eq!(stepped(4.3, true), 4.0);
        assert_eq!(stepped(4.999_999_9, false), 6.0);
        assert_eq!(stepped(3.000_000_1, true), 2.0);
    }

    #[test]
    fn a_fan_is_a_grid_centred_on_its_cluster() {
        assert_eq!(fan(1, 10.0), [(0.0, 0.0)]);
        assert_eq!(
            fan(4, 10.0),
            [(-5.0, -5.0), (5.0, -5.0), (-5.0, 5.0), (5.0, 5.0)]
        );
        // Three columns, the last row's two centred under them.
        let five = fan(5, 10.0);
        assert_eq!(five[3..], [(-5.0, 5.0), (5.0, 5.0)]);
        assert_eq!(fan(16, 10.0).len(), 16);
    }

    #[test]
    fn the_floor_fits_the_world_to_the_views_height() {
        assert_eq!(floor(256.0), 0.0);
        assert_eq!(floor(1024.0), 2.0);
        assert_eq!(floor(100.0), 0.0);
        assert!((floor(700.0) - 1.4512).abs() < 1e-3);
    }

    #[test]
    fn the_fit_holds_every_spot_and_a_lone_one_takes_the_closest_zoom() {
        assert_eq!(fit(&[], 800.0, 600.0, 15.0), None);
        assert_eq!(
            fit(&[(10.0, 20.0)], 800.0, 600.0, 15.0).map(|f| f.2),
            Some(15.0)
        );
        let spots = [(38.7223, -9.1393), (46.5583, 7.9958)];
        let (lat, lon, zoom) = fit(&spots, 800.0, 600.0, 15.0).unwrap();
        let scale = 2f64.powf(zoom);
        let (cx, cy) = world(lat, lon);
        for (x, y) in spots.map(|(lat, lon)| world(lat, lon)) {
            assert!(((x - cx) * scale).abs() <= 400.0 && ((y - cy) * scale).abs() <= 300.0);
        }
        assert!(zoom > 3.0, "{zoom}");
    }
}

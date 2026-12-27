//! The maps' world, land, water, country borders, towns, rivers and the names of countries and
//! cities from Natural Earth, bundled as vector tiles, so a map never reaches the network.
//!
//! `world.tiles` holds zoom levels 0 to [`DEPTH`], made by `build-aux/world-tiles.py` (`make
//! world`). Each app draws them its own way, and the linker leaves them out of a program without a
//! map, as the server a remote library uploads.

/// The deepest zoom level the bundled tiles hold, `DEPTH` in `build-aux/world-tiles.py`.
pub const DEPTH: u32 = 6;
/// The tiles zoom by zoom and row by row, after a table of each one's end as a little-endian u32.
static WORLD: &[u8] = include_bytes!("world.tiles");

/// The bundled tile at `x`, `y` and `zoom`, empty where it holds nothing.
pub fn tile(x: i32, y: i32, zoom: i32) -> Option<&'static [u8]> {
    let (x, y, zoom) = (
        usize::try_from(x).ok()?,
        usize::try_from(y).ok()?,
        u32::try_from(zoom).ok()?,
    );
    let side = 1usize << zoom.min(DEPTH);
    if zoom > DEPTH || x >= side || y >= side {
        return None;
    }
    // How many tiles the levels above `zoom` hold, 4^0 + … + 4^(zoom-1).
    let above = |zoom: u32| ((1usize << (2 * zoom)) - 1) / 3;
    let i = above(zoom) + y * side + x;
    let table = 4 * above(DEPTH + 1);
    let end = |i: usize| {
        let bytes = WORLD.get(4 * i..4 * i + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
    };
    let start = if i == 0 { 0 } else { end(i - 1)? };
    WORLD.get(table + start..table + end(i)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table holds one end for each tile of zoom 0 to `DEPTH` and the last ends the file,
    /// which fails if `DEPTH` and the script's part ways.
    #[test]
    fn the_table_covers_every_tile_and_the_tiles_fill_the_file() {
        let count = ((1usize << (2 * (DEPTH + 1))) - 1) / 3;
        let last = u32::from_le_bytes(WORLD[4 * count - 4..4 * count].try_into().unwrap());
        assert_eq!(4 * count + last as usize, WORLD.len());
        let world = tile(0, 0, 0).unwrap();
        assert!(world.len() > 1000, "{}", world.len());
        assert!(tile(0, 0, DEPTH as i32 + 1).is_none());
        assert!(tile(1, 0, 0).is_none() && tile(-1, 0, 3).is_none());
    }
}

#!/usr/bin/env python3
"""Make the map's bundled world, crates/core/src/world.tiles, from Natural Earth (public domain).

Usage: build-aux/world-tiles.py <out-file>, run by `make world`, which supplies shapely, pyshp and
mapbox-vector-tile through uv.

It downloads Natural Earth's ocean, lakes, land borders, countries and populated places, and its
urban areas and rivers, and cuts them into Mapbox Vector Tiles for zoom levels 0 to DEPTH, the
1:50m data up to zoom 3 and the 1:10m data below it, where the urban areas and rivers start. The
layers take OpenMapTiles' names: `water` (class ocean or lake), `boundary`, `landuse` (class
residential), `waterway` (class river) and `place` (class country or city, with its name, the zoom
it shows from and a rank). A place shows from Natural Earth's own zoom, except a country smaller than SMALL_KM2,
whose name waits until SMALL_ZOOM (user decision 2026-12-15). Every place goes into the deepest
tiles, as a deeper zoom draws them larger.

The file holds the tiles zoom by zoom, row by row, after a table of 4^0 + … + 4^DEPTH little-endian
u32s, each the end of its tile past the table, so tile i runs from the end of tile i-1 (0 for the
first) to its own.
"""
import io
import struct
import sys
import urllib.request
import zipfile

import mapbox_vector_tile
import numpy as np
import shapefile
import shapely
from shapely import affinity, box
from shapely.geometry import Point, shape
from shapely.strtree import STRtree

DEPTH = 6
EXTENT = 4096
BUFFER = 64
MAX_LAT = 85.0511287798
SMALL_KM2 = 2000
SMALL_ZOOM = 7
NATURAL_EARTH = "https://naciscdn.org/naturalearth"
# Each layer's geometry, as a cut can leave a polygon's edge as a line.
KINDS = {"water": "Polygon", "boundary": "LineString", "landuse": "Polygon", "waterway": "LineString"}


def read(name):
    """A Natural Earth dataset, such as 50m/physical/ne_50m_ocean, as (shape, record) pairs."""
    request = urllib.request.Request(f"{NATURAL_EARTH}/{name}.zip", headers={"User-Agent": "violetear-world-tiles"})
    with urllib.request.urlopen(request) as answer:
        archive = zipfile.ZipFile(io.BytesIO(answer.read()))
    base = name.rsplit("/", 1)[1]
    part = {ext: io.BytesIO(archive.read(f"{base}.{ext}")) for ext in ("shp", "shx", "dbf")}
    reader = shapefile.Reader(**part, encoding="utf-8")
    return [(shape(s.__geo_interface__), r.as_dict()) for s, r in zip(reader.shapes(), reader.records())]


def mercator(lon, lat):
    """World coordinates from 0 to 1, east from the antimeridian and down from the north."""
    lat = np.radians(np.clip(lat, -MAX_LAT, MAX_LAT))
    return (lon + 180.0) / 360.0, (1.0 - np.log(np.tan(np.pi / 4 + lat / 2)) / np.pi) / 2.0


def project(geom):
    return shapely.transform(geom, lambda c: np.column_stack(mercator(c[:, 0], c[:, 1])))


def km2(geom):
    """The area of a shape in longitude and latitude, roughly in square kilometres."""
    return geom.area * 111.32**2 * np.cos(np.radians(geom.centroid.y))


def sources():
    """Each zoom's water and borders, and from zoom 4 its urban areas and rivers, simplified to half
    a tile pixel before they are cut, so two tiles draw an edge alike where they meet, and the
    places."""
    zooms = {}
    for scale, levels in (("50m", range(0, 4)), ("10m", range(4, DEPTH + 1))):
        water = [(project(g), {"class": "ocean"}) for g, _ in read(f"{scale}/physical/ne_{scale}_ocean")]
        water += [(project(g), {"class": "lake"}) for g, _ in read(f"{scale}/physical/ne_{scale}_lakes")]
        borders = [(project(g), {"admin_level": 2}) for g, _ in read(f"{scale}/cultural/ne_{scale}_admin_0_boundary_lines_land")]
        layers = [("water", water), ("boundary", borders)]
        if scale == "10m":
            layers.append(("landuse", [(project(g), {"class": "residential"}) for g, _ in read("10m/cultural/ne_10m_urban_areas")]))
            layers.append(("waterway", [(project(g), {"class": "river"}) for g, _ in read("10m/physical/ne_10m_rivers_lake_centerlines")]))
        for z in levels:
            tolerance = 0.5 / EXTENT / (1 << z)
            zooms[z] = {name: [(g.simplify(tolerance), props) for g, props in features] for name, features in layers}
    places = []
    for g, r in read("50m/cultural/ne_50m_admin_0_countries"):
        shown = float(r["MIN_LABEL"]) if km2(g) >= SMALL_KM2 else max(float(r["MIN_LABEL"]), SMALL_ZOOM)
        props = {"class": "country", "name": r["NAME"], "min_zoom": shown, "rank": int(r["LABELRANK"])}
        places.append((Point(*mercator(r["LABEL_X"], r["LABEL_Y"])), props))
    for _, r in read("10m/cultural/ne_10m_populated_places_simple"):
        props = {"class": "city", "name": r["name"], "min_zoom": float(r["min_zoom"]), "rank": int(r["scalerank"])}
        places.append((Point(*mercator(r["longitude"], r["latitude"])), props))
    return zooms, places


def tile(z, x, y, zooms, places, trees):
    """The layers of the tile at `z`, `x` and `y`, in its own coordinates."""
    n = 1 << z
    pad = BUFFER / EXTENT / n
    area = box(x / n - pad, y / n - pad, (x + 1) / n + pad, (y + 1) / n + pad)
    to_tile = [n * EXTENT, 0, 0, n * EXTENT, -x * EXTENT, -y * EXTENT]
    layers = []
    for name, kind in KINDS.items():
        if name not in zooms[z]:
            continue
        features = []
        for i in trees[z][name].query(area):
            geom, props = zooms[z][name][i]
            # Only the parts of the layer's own kind.
            parts = [p for p in shapely.get_parts(geom.intersection(area)) if p.geom_type == kind]
            if parts:
                cut = shapely.union_all(parts) if kind == "Polygon" else shapely.multilinestrings(parts)
                features.append({"geometry": affinity.affine_transform(cut, to_tile), "properties": props})
        if features:
            layers.append({"name": name, "features": features})
    shown = [
        {"geometry": affinity.affine_transform(point, to_tile), "properties": props}
        for point, props in (places[i] for i in trees["place"].query(area))
        if z == DEPTH or props["min_zoom"] < z + 1
    ]
    if shown:
        layers.append({"name": "place", "features": shown})
    return layers


def main():
    zooms, places = sources()
    trees = {z: {name: STRtree([g for g, _ in features]) for name, features in layers.items()} for z, layers in zooms.items()}
    trees["place"] = STRtree([g for g, _ in places])
    tiles = []
    for z in range(DEPTH + 1):
        for y in range(1 << z):
            for x in range(1 << z):
                layers = tile(z, x, y, zooms, places, trees)
                options = {"extents": EXTENT, "y_coord_down": True}
                tiles.append(mapbox_vector_tile.encode(layers, default_options=options) if layers else b"")
        print(f"zoom {z}: {sum(map(len, tiles))} bytes", file=sys.stderr)
    ends = np.cumsum([len(t) for t in tiles], dtype=np.uint32)
    with open(sys.argv[1], "wb") as out:
        out.write(struct.pack(f"<{len(ends)}I", *ends))
        out.writelines(tiles)


if __name__ == "__main__":
    main()

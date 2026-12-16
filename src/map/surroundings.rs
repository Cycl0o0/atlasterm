// SPDX-License-Identifier: AGPL-3.0-only
//! What the map data holds at and around a point, read from the vector tile
//! under it: the land use or cover, the waters and the buildings the point
//! is in or near, the named roads, waterways, places and stops around it,
//! and the nearest named locality. For the map services without a request
//! that tells it (HERE, TomTom and Esri); Mapbox has Tilequery.

use crate::map::mvt::{Feature, GeomType, VectorTile};
use crate::map::projection::{self, TileId, WORLD_TILE_PX};
use crate::map::textmap::Schema;
use crate::utils::{LatLon, plain_text};

/// What is looked for around a point.
#[derive(Debug, Clone, Copy)]
pub struct Query<'a> {
    pub point: LatLon,
    /// Features this far from the point are listed, in meters.
    pub radius_m: f64,
    /// Whether the points of interest of the tile are listed: not when the
    /// service has a search for them, whose answers say more.
    pub points_of_interest: bool,
    /// The property a name in the language of the interface is read from
    /// (see [`Schema::name_key`]).
    pub name_key: &'a str,
}

/// A locality is named by a point at its middle: the nearest one this far
/// away is the one the point is likely in.
pub const LOCALITY_RADIUS_M: f64 = 1_000.0;

/// The longest name kept.
const MAX_NAME: usize = 60;

/// Most points of interest listed: the nearest, leaving room for the rest.
pub const MAX_PLACES: usize = 8;

/// What a feature is, in words, and how many of its kind are listed.
enum Found {
    /// Listed when near the point.
    Feature(String),
    /// A point of interest: only the nearest [`MAX_PLACES`] are listed.
    Place(String),
    /// A building without a name: only the nearest is listed.
    Building(String),
    /// A named locality: only the nearest is listed, from farther away.
    Locality(String),
}

/// Lines saying what is at and near `query.point` in `tile` (the tile `id`
/// of the map data of `schema`), with their distances in meters (0 for an
/// area the point is in), nearest first.
pub fn describe(schema: Schema, tile: &VectorTile, id: TileId, query: &Query<'_>) -> Vec<(String, f64)> {
    let (x, y) = projection::project(query.point);
    let n = 2f64.powi(i32::from(id.z));
    let (fx, fy) = (x * n - f64::from(id.x), y * n - f64::from(id.y));
    let tile_m = projection::meters_per_pixel(query.point.lat, f64::from(id.z)) * WORLD_TILE_PX;
    let mut lines: Vec<(String, f64)> = Vec::new();
    let mut places: Vec<(String, f64)> = Vec::new();
    let mut building: Option<(String, f64)> = None;
    let mut locality: Option<(String, f64)> = None;
    for &name in schema.layers() {
        let Some(layer) = tile.layer(name) else { continue };
        let extent = f64::from(layer.extent);
        let at = (fx * extent, fy * extent);
        let unit = tile_m / extent;
        for f in &layer.features {
            let Some(found) = found(schema, name, f, query) else { continue };
            let limit = if matches!(found, Found::Locality(_)) { LOCALITY_RADIUS_M } else { query.radius_m };
            let distance = distance(f, at) * unit;
            if distance.is_nan() || distance > limit {
                continue;
            }
            let nearest = |kept: &Option<(String, f64)>| kept.as_ref().is_none_or(|(_, d)| distance < *d);
            match found {
                Found::Feature(text) => add(&mut lines, text, distance),
                Found::Place(text) => add(&mut places, text, distance),
                Found::Building(text) if nearest(&building) => building = Some((text, distance)),
                Found::Locality(text) if nearest(&locality) => locality = Some((text, distance)),
                Found::Building(_) | Found::Locality(_) => {}
            }
        }
    }
    places.sort_by(|a, b| a.1.total_cmp(&b.1));
    places.truncate(MAX_PLACES);
    for (text, distance) in building.into_iter().chain(locality).chain(places) {
        add(&mut lines, text, distance);
    }
    lines.sort_by(|a, b| a.1.total_cmp(&b.1));
    lines
}

/// Adds a line, or keeps the nearer of two identical lines.
fn add(lines: &mut Vec<(String, f64)>, text: String, distance: f64) {
    match lines.iter_mut().find(|(t, _)| *t == text) {
        Some((_, d)) => *d = d.min(distance),
        None => lines.push((text, distance)),
    }
}

// ----- Geometry, in tile units -----

/// Distance from `p` to a feature: 0 inside a polygon, else to its nearest
/// edge, line or point.
fn distance(f: &Feature, p: (f64, f64)) -> f64 {
    if f.kind == GeomType::Polygon && inside(&f.parts, p) {
        return 0.0;
    }
    let mut best = f64::INFINITY;
    for part in &f.parts {
        match part.as_slice() {
            [single] => best = best.min(length(p, point(*single))),
            points => {
                for w in points.windows(2) {
                    best = best.min(segment_distance(p, point(w[0]), point(w[1])));
                }
            }
        }
    }
    best
}

fn point((x, y): (i32, i32)) -> (f64, f64) {
    (f64::from(x), f64::from(y))
}

fn length(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let squared = dx * dx + dy * dy;
    let t = if squared == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / squared).clamp(0.0, 1.0) };
    length(p, (a.0 + t * dx, a.1 + t * dy))
}

/// Whether `p` is inside the rings (holes and several polygons included:
/// even-odd rule). Rings are closed.
fn inside(rings: &[Vec<(i32, i32)>], p: (f64, f64)) -> bool {
    let mut crossings = 0usize;
    for ring in rings {
        for w in ring.windows(2) {
            let (a, b) = (point(w[0]), point(w[1]));
            if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
                crossings += 1;
            }
        }
    }
    crossings % 2 == 1
}

// ----- Words -----

/// `living_street` → `living street`.
fn words(kind: &str) -> String {
    kind.trim().replace('_', " ")
}

fn name(schema: Schema, f: &Feature, query: &Query<'_>) -> Option<String> {
    let keys = std::iter::once(query.name_key).chain(schema.other_name_keys().iter().copied());
    keys.filter_map(|key| f.str(key))
        .map(|name| plain_text(name).split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|name| !name.is_empty())
        .map(|name| name.chars().take(MAX_NAME).collect())
}

/// `kind` with its name, when it has one: `Land use: park (Jardin Public)`.
fn titled(title: &str, kind: &str, name: Option<String>) -> String {
    match name {
        Some(name) => format!("{title}: {kind} ({name})"),
        None => format!("{title}: {kind}"),
    }
}

fn water(name: Option<String>) -> Found {
    Found::Feature(name.map_or_else(|| "Water".to_owned(), |n| format!("Water: {n}")))
}

fn waterway(name: Option<String>, kind: &str) -> Found {
    let kind = words(kind);
    Found::Feature(match (name, kind.is_empty()) {
        (Some(n), true) => format!("Waterway: {n}"),
        (Some(n), false) => format!("Waterway: {n} ({kind})"),
        (None, false) => format!("Waterway ({kind})"),
        (None, true) => "Waterway".to_owned(),
    })
}

fn road(name: Option<String>, kind: &str) -> Option<Found> {
    let kind = words(kind);
    // As Tilequery's answers are read: the roads that have a name.
    let name = name?;
    Some(Found::Feature(if kind.is_empty() { format!("Road: {name}") } else { format!("Road: {name} ({kind})") }))
}

fn building(name: Option<String>, kind: Option<&str>, height: Option<f64>) -> Found {
    let height = height.filter(|h| h.is_finite() && *h > 0.0 && *h < 1_000.0).map(|h| format!(", {h:.0} m high"));
    let height = height.unwrap_or_default();
    let kind = kind.map(words).filter(|k| !k.is_empty() && !k.starts_with("building"));
    match (name, kind) {
        (Some(n), Some(k)) => Found::Feature(format!("Building: {n} ({k}){height}")),
        (Some(n), None) => Found::Feature(format!("Building: {n}{height}")),
        (None, Some(k)) => Found::Building(format!("Building: {k}{height}")),
        (None, None) => Found::Building(format!("Building{height}")),
    }
}

fn locality(name: Option<String>, kind: &str) -> Option<Found> {
    let name = name?;
    let kind = words(kind);
    Some(Found::Locality(if kind.is_empty() {
        format!("Locality: {name}")
    } else {
        format!("Locality: {name} ({kind})")
    }))
}

fn place(name: Option<String>, kind: &str, stop: bool) -> Option<Found> {
    let name = name?;
    let kind = words(kind);
    let named =
        |title: &str| if kind.is_empty() { format!("{title}: {name}") } else { format!("{title}: {name} ({kind})") };
    Some(if stop { Found::Feature(named("Transit stop")) } else { Found::Place(named("Place")) })
}

fn found(schema: Schema, layer: &str, f: &Feature, query: &Query<'_>) -> Option<Found> {
    let name = || name(schema, f, query);
    match schema {
        Schema::HereOmv => here(layer, f, name, query),
        Schema::TomTomOrbis => tomtom(layer, f, name, query),
        Schema::EsriBasemap => esri(layer, f, name),
        // Mapbox has Tilequery.
        Schema::MapboxStreets => None,
    }
}

/// HERE's tiles: features of a `kind`, often with a `kind_detail`.
fn here(layer: &str, f: &Feature, name: impl Fn() -> Option<String>, query: &Query<'_>) -> Option<Found> {
    let kind = f.str("kind").unwrap_or_default();
    let detail = f.str("kind_detail").filter(|d| !d.is_empty());
    match (layer, f.kind) {
        // A zone of traffic rules is no use of the land.
        ("landuse", GeomType::Polygon) if !kind.is_empty() && kind != "low_emission_zone" => {
            Some(Found::Feature(titled("Land use", &words(kind), name())))
        }
        ("water", GeomType::Polygon) => Some(water(name())),
        ("water", GeomType::Line) => Some(waterway(name(), kind)),
        ("buildings", GeomType::Polygon) => Some(building(name(), detail, f.number("height"))),
        ("roads", GeomType::Line) => road(name(), detail.unwrap_or(kind)),
        ("places", GeomType::Point) => locality(name(), detail.unwrap_or(kind)),
        ("pois", GeomType::Point) if query.points_of_interest => {
            let stop = matches!(kind, "station" | "bus_stop" | "tram_stop" | "ferry_terminal" | "subway_entrance");
            place(name(), kind, stop)
        }
        _ => None,
    }
}

/// TomTom's tiles: features of a `category`, some with a `subcategory`.
fn tomtom(layer: &str, f: &Feature, name: impl Fn() -> Option<String>, query: &Query<'_>) -> Option<Found> {
    let category = f.str("category").unwrap_or_default();
    let subcategory = f.str("subcategory").filter(|s| !s.is_empty());
    match (layer, f.kind) {
        // What the land is used for is in its tag (`lsr:park`), its category
        // being wider ("ground").
        ("land_use", GeomType::Polygon) => {
            let tag = f.str("primary_tag").and_then(|t| t.split_once(':')).map(|(_, value)| value);
            let kind = tag.filter(|t| !t.is_empty()).unwrap_or(category);
            (!kind.is_empty()).then(|| Found::Feature(titled("Land use", &words(kind), name())))
        }
        ("land_cover", GeomType::Polygon) if !category.is_empty() => {
            Some(Found::Feature(titled("Land cover", &words(category), name())))
        }
        ("water", GeomType::Polygon) => Some(water(name())),
        ("water_lines", GeomType::Line) => Some(waterway(name(), category)),
        ("buildings", GeomType::Polygon) => Some(building(name(), subcategory, f.number("height"))),
        ("roads", GeomType::Line) => road(name(), subcategory.unwrap_or(category)),
        ("places", GeomType::Point) => locality(name(), subcategory.unwrap_or(category)),
        ("carto_labels", GeomType::Point) => name().map(|n| Found::Feature(format!("Natural feature: {n}"))),
        ("poi", GeomType::Point) if query.points_of_interest => {
            let stop = f.str("group") == Some("transport")
                && ["station", "stop", "terminal"].iter().any(|word| category.contains(word));
            place(name(), category, stop)
        }
        _ => None,
    }
}

/// Esri's tiles: layers named after what they hold, their kinds told apart
/// by numbers (see the text maps). Its points of interest are left to the
/// geocoder.
fn esri(layer: &str, f: &Feature, name: impl Fn() -> Option<String>) -> Option<Found> {
    let symbol = f.number("_symbol").map_or(-1, |n| n as i64);
    let class = f.number("_label_class").map_or(-1, |n| n as i64);
    let land_use = |kind: &str| Some(Found::Feature(format!("Land use: {kind}")));
    match (layer, f.kind) {
        ("Park or farming", GeomType::Polygon) => land_use("park or farming"),
        ("Openspace or forest", GeomType::Polygon) => land_use("open space or forest"),
        ("Admin0 forest or park" | "Admin1 forest or park", GeomType::Polygon) => land_use("forest or park"),
        ("Golf course", GeomType::Polygon) => land_use("golf course"),
        ("Cemetery", GeomType::Polygon) => land_use("cemetery"),
        ("Zoo", GeomType::Polygon) => land_use("zoo"),
        ("Beach", GeomType::Polygon) => land_use("beach"),
        ("Vegetation small scale", GeomType::Polygon) => Some(Found::Feature("Land cover: vegetation".to_owned())),
        (
            "Marine area"
            | "Bathymetry"
            | "Water area small scale"
            | "Water area medium scale"
            | "Water area large scale",
            GeomType::Polygon,
        ) => Some(water(None)),
        ("Water area", GeomType::Polygon) => Some(Found::Feature(
            match symbol {
                1 => "Land cover: playa",
                2 => "Land cover: ice",
                3 => "Land cover: swamp",
                6 => "Water (intermittent)",
                _ => "Water",
            }
            .to_owned(),
        )),
        ("Building", GeomType::Polygon) => Some(building(None, None, None)),
        // The names of roads are lines of their own, by class.
        ("Road/label", GeomType::Line) => {
            let kind = match class {
                0 | 1 => "motorway",
                75 => "highway",
                2 | 3 => "major road",
                4 => "minor road",
                5 => "local road",
                6 => "pedestrian",
                // Road numbers and one-way arrows.
                _ => return None,
            };
            road(name(), kind)
        }
        ("Water line/label" | "Water line medium scale/label" | "Water line large scale/label", GeomType::Line) => {
            Some(waterway(Some(name()?), ""))
        }
        (
            "Water line" | "Water line small scale" | "Water line medium scale" | "Water line large scale",
            GeomType::Line,
        ) => Some(waterway(None, "")),
        ("City small scale" | "City large scale", GeomType::Point) => locality(name(), ""),
        ("Neighborhood", GeomType::Point) => locality(name(), "neighbourhood"),
        (
            "Marine waterbody/label"
            | "Marine area/label"
            | "Ocean area/label"
            | "Water area small scale/label"
            | "Water area medium scale/label"
            | "Water area large scale/label"
            | "Water area/label"
            | "Landform/label",
            GeomType::Point | GeomType::Line,
        ) => name().map(|n| Found::Feature(format!("Natural feature: {n}"))),
        ("Airport/label", GeomType::Point) => name().map(|n| Found::Feature(format!("Airport: {n}"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::mvt::tests::{feature, layer, tile, zz};

    /// The tile of the test and a point at its middle; at zoom 17 and the
    /// latitude 0 a tile of extent 4096 is 305.75 m wide, about 0.0746 m a
    /// unit.
    const ID: TileId = TileId { z: 17, x: 65_536, y: 65_536 };

    fn query(points_of_interest: bool, name_key: &str) -> Query<'_> {
        // The middle of the tile.
        let n = 2f64.powi(17);
        let point = projection::unproject((65_536.5) / n, (65_536.5) / n);
        Query { point, radius_m: 60.0, points_of_interest, name_key }
    }

    /// Tile units `meters` away from the middle of the tile, eastwards.
    fn east(meters: f64) -> i32 {
        2048 + (meters / 0.074_65) as i32
    }

    /// A square of `half` units around (x, y).
    fn square(x: i32, y: i32, half: i32) -> Vec<u32> {
        vec![9, zz(x - half), zz(y - half), 26, zz(2 * half), 0, 0, zz(2 * half), zz(-2 * half), 0, 15]
    }

    fn spot(x: i32, y: i32) -> Vec<u32> {
        vec![9, zz(x), zz(y)]
    }

    /// A line from north to south through (x, 2048).
    fn north_south(x: i32) -> Vec<u32> {
        vec![9, zz(x), 0, 10, 0, zz(4096)]
    }

    fn texts(lines: &[(String, f64)]) -> Vec<&str> {
        lines.iter().map(|(t, _)| t.as_str()).collect()
    }

    #[test]
    fn here_land_use_buildings_roads_and_places() {
        let data = tile(&[
            layer(
                "landuse",
                &["kind", "name", "name:fr"],
                &["park", "Public Garden", "Jardin Public", "low_emission_zone", "urban"],
                &[
                    feature(3, &[0, 0, 1, 1, 2, 2], &square(2048, 2048, 400)),
                    feature(3, &[0, 3], &square(2048, 2048, 2000)),
                    feature(3, &[0, 4], &square(east(20.0) + 300, 2048, 300)),
                ],
            ),
            layer(
                "buildings",
                &["kind", "kind_detail", "height", "name"],
                &["building", "historical", "#10", "Palais Essai", "#12", "#30"],
                &[
                    feature(3, &[0, 0, 1, 1, 2, 2, 3, 3], &square(east(10.0), 2048, 20)),
                    feature(3, &[0, 0, 2, 4], &square(east(30.0), 2048, 20)),
                    feature(3, &[0, 0, 2, 5], &square(east(40.0), 2048, 20)),
                ],
            ),
            layer(
                "roads",
                &["kind", "kind_detail", "name:fr"],
                &["minor_road", "residential", "Rue Essai", "path"],
                &[
                    feature(2, &[0, 0, 1, 1, 2, 2], &north_south(east(25.0))),
                    feature(2, &[0, 3], &north_south(east(5.0))),
                    feature(2, &[0, 0, 1, 1, 2, 2], &north_south(east(200.0))),
                ],
            ),
            layer(
                "places",
                &["kind", "name"],
                &["neighbourhood", "Quartier Essai"],
                &[feature(1, &[0, 0, 1, 1], &spot(east(500.0), 2048))],
            ),
            layer(
                "pois",
                &["kind", "name"],
                &["cafe", "Café Essai"],
                &[feature(1, &[0, 0, 1, 1], &spot(east(12.0), 2048))],
            ),
        ]);
        let tile = crate::map::mvt::decode(&data, Schema::HereOmv.layers()).unwrap();
        let lines = describe(Schema::HereOmv, &tile, ID, &query(false, "name:fr"));
        assert_eq!(
            texts(&lines),
            [
                "Land use: park (Jardin Public)",
                "Building: Palais Essai (historical), 10 m high",
                "Land use: urban",
                "Road: Rue Essai (residential)",
                "Building, 12 m high",
                "Locality: Quartier Essai (neighbourhood)",
            ],
            "{lines:?}"
        );
        // Areas the point is in are at 0 m; the rest at their distance.
        assert_eq!(lines[0].1, 0.0);
        assert!((lines[2].1 - 20.0).abs() < 1.0 && (lines[3].1 - 25.0).abs() < 1.0, "{lines:?}");
        assert!((lines[5].1 - 500.0).abs() < 2.0, "{lines:?}");
        // The points of interest only when asked for.
        let lines = describe(Schema::HereOmv, &tile, ID, &query(true, "name:fr"));
        assert!(texts(&lines).contains(&"Place: Café Essai (cafe)"), "{lines:?}");
    }

    #[test]
    fn tomtom_land_use_and_points_of_interest() {
        let data = tile(&[
            layer(
                "land_use",
                &["category", "primary_tag"],
                &["ground", "lsr:park"],
                &[feature(3, &[0, 0, 1, 1], &square(2048, 2048, 400))],
            ),
            layer("land_cover", &["category"], &["grassland"], &[feature(3, &[0, 0], &square(2048, 2048, 100))]),
            layer(
                "water_lines",
                &["category", "name"],
                &["stream", "Ruisseau Essai"],
                &[feature(2, &[0, 0, 1, 1], &north_south(east(45.0)))],
            ),
            layer(
                "places",
                &["category", "subcategory", "name"],
                &["settlement", "hamlet", "Hameau Essai"],
                &[feature(1, &[0, 0, 1, 1, 2, 2], &spot(east(86.0), 2048))],
            ),
            layer(
                "poi",
                &["category", "group", "name"],
                &["restaurant", "eat_and_drink", "Bistrot Essai", "railway_station", "transport", "Gare Essai"],
                &[
                    feature(1, &[0, 0, 1, 1, 2, 2], &spot(east(2.0), 2048)),
                    feature(1, &[0, 3, 1, 4, 2, 5], &spot(east(50.0), 2048)),
                    feature(1, &[0, 0, 1, 1, 2, 2], &spot(east(40.0), 2048)),
                ],
            ),
        ]);
        let tile = crate::map::mvt::decode(&data, Schema::TomTomOrbis.layers()).unwrap();
        let lines = describe(Schema::TomTomOrbis, &tile, ID, &query(true, "name_fr"));
        assert_eq!(
            texts(&lines),
            [
                "Land cover: grassland",
                "Land use: park",
                "Place: Bistrot Essai (restaurant)",
                "Waterway: Ruisseau Essai (stream)",
                "Transit stop: Gare Essai (railway station)",
                "Locality: Hameau Essai (hamlet)",
            ],
            "the same place farther is listed once, at its nearest: {lines:?}"
        );
    }

    #[test]
    fn only_the_nearest_points_of_interest() {
        let names: Vec<String> = (0..12).map(|i| format!("Shop {i:02}")).collect();
        let mut values = vec!["shop", "shopping"];
        values.extend(names.iter().map(String::as_str));
        let features: Vec<Vec<u8>> =
            (0..12u32).map(|i| feature(1, &[0, 0, 1, 1, 2, 2 + i], &spot(east(f64::from(40 - 3 * i)), 2048))).collect();
        let data = tile(&[layer("poi", &["category", "group", "name"], &values, &features)]);
        let tile = crate::map::mvt::decode(&data, Schema::TomTomOrbis.layers()).unwrap();
        let lines = describe(Schema::TomTomOrbis, &tile, ID, &query(true, "name_fr"));
        assert_eq!(lines.len(), MAX_PLACES);
        // Shop 11 is the nearest (7 m), Shop 04 the eighth.
        assert_eq!((lines[0].0.as_str(), lines[7].0.as_str()), ("Place: Shop 11 (shop)", "Place: Shop 04 (shop)"));
    }

    #[test]
    fn esri_layers_and_classes() {
        let data = tile(&[
            layer("Park or farming", &[], &[], &[feature(3, &[], &square(2048, 2048, 300))]),
            layer("Water area", &["_symbol"], &["#7"], &[feature(3, &[0, 0], &square(east(40.0) + 200, 2048, 200))]),
            layer("Building", &["_symbol"], &["#2"], &[feature(3, &[0, 0], &square(east(15.0), 2048, 20))]),
            layer(
                "Road/label",
                &["_label_class", "_name_global", "_name_fr", "_name"],
                &["#5", "Rue Essai", "", "#7", "D 10"],
                &[
                    feature(2, &[0, 0, 1, 1, 2, 2], &north_south(east(20.0))),
                    feature(2, &[0, 3, 3, 4], &north_south(east(21.0))),
                ],
            ),
            layer(
                "City large scale",
                &["_label_class", "_name_fr", "_name_global"],
                &["#5", "Quartier Essai", "Essai Quarter"],
                &[feature(1, &[0, 0, 1, 1, 2, 2], &spot(east(86.0), 2048))],
            ),
            layer("Food and Drink place", &["_name"], &["Café Essai"], &[feature(1, &[0, 0], &spot(east(3.0), 2048))]),
        ]);
        let tile = crate::map::mvt::decode(&data, Schema::EsriBasemap.layers()).unwrap();
        let lines = describe(Schema::EsriBasemap, &tile, ID, &query(true, "_name_fr"));
        // An empty name in the language asked for gives way to the next; the
        // road number is no road; the café is left to the geocoder.
        assert_eq!(
            texts(&lines),
            [
                "Land use: park or farming",
                "Building",
                "Road: Rue Essai (local road)",
                "Water",
                "Locality: Quartier Essai"
            ],
            "{lines:?}"
        );
    }

    #[test]
    fn geometry() {
        let square = vec![vec![(0, 0), (10, 0), (10, 10), (0, 10), (0, 0)]];
        assert!(inside(&square, (5.0, 5.0)));
        assert!(!inside(&square, (15.0, 5.0)));
        // A hole.
        let ring = vec![square[0].clone(), vec![(3, 3), (3, 7), (7, 7), (7, 3), (3, 3)]];
        assert!(!inside(&ring, (5.0, 5.0)) && inside(&ring, (1.0, 1.0)));
        assert_eq!(segment_distance((5.0, 3.0), (0.0, 0.0), (10.0, 0.0)), 3.0);
        assert_eq!(segment_distance((13.0, 4.0), (0.0, 0.0), (10.0, 0.0)), 5.0);
        assert_eq!(segment_distance((1.0, 1.0), (0.0, 0.0), (0.0, 0.0)), 2f64.sqrt());
        let f = Feature { kind: GeomType::Polygon, properties: Vec::new(), parts: square };
        assert_eq!((distance(&f, (5.0, 5.0)), distance(&f, (5.0, 13.0))), (0.0, 3.0));
    }
}

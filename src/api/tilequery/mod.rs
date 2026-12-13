// SPDX-License-Identifier: AGPL-3.0-only
//! Mapbox Tilequery API: map features and terrain around a point.

use crate::api::mapbox::{ApiError, MapboxClient};
use crate::utils::LatLon;
use serde::Deserialize;
use serde_json::{Map, Value};

/// Streets (roads, POIs, buildings, land use) and terrain (elevation
/// contours) queried in a single composite request.
pub const STREETS_AND_TERRAIN: &str = "mapbox.mapbox-streets-v8,mapbox.mapbox-terrain-v2";

/// Maximum `limit` accepted by the API.
pub const MAX_LIMIT: u8 = 50;

/// A feature near the queried point.
#[derive(Debug, Clone, PartialEq)]
pub struct NearbyFeature {
    /// Source layer, e.g. `road`, `poi_label`, `building`, `contour`.
    pub layer: String,
    /// `point`, `linestring` or `polygon`.
    pub geometry: String,
    /// Distance from the queried point in meters (0 inside polygons).
    pub distance_m: f64,
    pub properties: Map<String, Value>,
}

/// What the point-information panel shows about the surroundings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Surroundings {
    /// Contour band containing the point: the elevation is at least this
    /// value and below the next contour (10 m interval).
    pub elevation_band_m: Option<(i64, i64)>,
    /// Human-readable descriptions with distances, nearest first.
    pub features: Vec<(String, f64)>,
}

#[derive(Debug, Deserialize)]
struct RawCollection {
    #[serde(default)]
    features: Vec<RawFeature>,
}

#[derive(Debug, Deserialize)]
struct RawFeature {
    #[serde(default)]
    properties: Map<String, Value>,
}

fn convert(raw: RawCollection) -> Vec<NearbyFeature> {
    raw.features
        .into_iter()
        .filter_map(|f| {
            let mut properties = f.properties;
            let meta = properties.remove("tilequery")?;
            Some(NearbyFeature {
                layer: meta.get("layer")?.as_str()?.to_owned(),
                geometry: meta.get("geometry").and_then(Value::as_str).unwrap_or("unknown").to_owned(),
                distance_m: meta.get("distance").and_then(Value::as_f64).unwrap_or(0.0),
                properties,
            })
        })
        .collect()
}

/// Queries `tilesets` around `point`.
pub async fn query(
    client: &MapboxClient,
    tilesets: &str,
    point: LatLon,
    radius_m: u32,
    limit: u8,
) -> Result<Vec<NearbyFeature>, ApiError> {
    let path = format!("/v4/{tilesets}/tilequery/{:.6},{:.6}.json", point.lon, point.lat);
    let query = [
        ("radius", radius_m.to_string()),
        ("limit", limit.clamp(1, MAX_LIMIT).to_string()),
        ("dedupe", "true".to_owned()),
    ];
    let raw: RawCollection = client.get_json(&path, &query).await?;
    Ok(convert(raw))
}

fn text(props: &Map<String, Value>, key: &str) -> Option<String> {
    props
        .get(key)
        .and_then(Value::as_str)
        .map(crate::utils::plain_text)
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('_', " "))
}

/// Turns raw features into readable lines, skipping unnamed clutter.
pub fn summarize(features: &[NearbyFeature]) -> Surroundings {
    let elevation = features
        .iter()
        .filter(|f| f.layer == "contour" && f.distance_m == 0.0)
        .filter_map(|f| f.properties.get("ele").and_then(Value::as_i64))
        .max();
    let mut lines: Vec<(String, f64)> = Vec::new();
    for f in features {
        let p = &f.properties;
        let name = text(p, "name_en").or_else(|| text(p, "name"));
        let class = match f.layer.as_str() {
            "poi_label" | "transit_stop_label" => {
                text(p, "category_en").or_else(|| text(p, "type")).or_else(|| text(p, "class"))
            }
            _ => text(p, "class").or_else(|| text(p, "type")),
        };
        let line = match (f.layer.as_str(), name, class) {
            ("road", Some(n), c) => format!("Road: {n}{}", c.map(|c| format!(" ({c})")).unwrap_or_default()),
            ("poi_label", Some(n), c) => format!("Place: {n}{}", c.map(|c| format!(" ({c})")).unwrap_or_default()),
            ("transit_stop_label", Some(n), c) => {
                format!("Transit stop: {n}{}", c.map(|c| format!(" ({c})")).unwrap_or_default())
            }
            ("airport_label", Some(n), _) => format!("Airport: {n}"),
            ("natural_label" | "water_label", Some(n), _) => format!("Natural feature: {n}"),
            ("place_label", Some(n), c) => format!("Locality: {n}{}", c.map(|c| format!(" ({c})")).unwrap_or_default()),
            ("building", _, _) => {
                let height = p.get("height").and_then(Value::as_f64);
                let kind = text(p, "type").filter(|t| !t.starts_with("building"));
                match (kind, height) {
                    (Some(k), Some(h)) => format!("Building: {k}, {h:.0} m high"),
                    (None, Some(h)) => format!("Building, {h:.0} m high"),
                    (Some(k), None) => format!("Building: {k}"),
                    (None, None) => "Building".to_owned(),
                }
            }
            ("landuse" | "landuse_overlay", _, Some(c)) => format!("Land use: {c}"),
            ("water", _, _) => "Water".to_owned(),
            ("waterway", n, c) => match (n, c) {
                (Some(n), _) => format!("Waterway: {n}"),
                (None, Some(c)) => format!("Waterway ({c})"),
                (None, None) => "Waterway".to_owned(),
            },
            _ => continue,
        };
        if !lines.iter().any(|(existing, _)| existing == &line) {
            lines.push((line, f.distance_m));
        }
    }
    lines.sort_by(|a, b| a.1.total_cmp(&b.1));
    Surroundings { elevation_band_m: elevation.map(|e| (e, e + 10)), features: lines }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_fixture() {
        let raw: RawCollection = serde_json::from_str(include_str!("../../../tests/fixtures/tilequery.json")).unwrap();
        let features = convert(raw);
        assert_eq!(features.len(), 16);
        assert_eq!(features[0].layer, "landuse");
        let s = summarize(&features);
        assert_eq!(s.elevation_band_m, Some((10, 20)));
        let lines: Vec<&str> = s.features.iter().map(|(l, _)| l.as_str()).collect();
        assert!(lines.contains(&"Land use: commercial area"), "{lines:?}");
        assert!(lines.contains(&"Building, 8 m high"), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("Road: Pl. Rohan")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("Place: Direction générale")), "{lines:?}");
        // Sorted by distance and without duplicates.
        assert!(s.features.windows(2).all(|w| w[0].1 <= w[1].1));
    }

    #[test]
    fn features_without_metadata_are_ignored() {
        let raw: RawCollection = serde_json::from_str(r#"{"features":[{"properties":{"name":"x"}}]}"#).unwrap();
        assert!(convert(raw).is_empty());
        assert_eq!(summarize(&[]), Surroundings::default());
    }
}

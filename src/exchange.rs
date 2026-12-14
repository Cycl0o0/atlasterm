// SPDX-License-Identifier: AGPL-3.0-only
//! GPX and GeoJSON: named points (waypoints, favorites) and lines (tracks)
//! in the formats other map and GPS applications read and write.
//!
//! Reading accepts GPX 1.0/1.1 waypoints (`wpt`), routes (`rte`) and tracks
//! (`trk`), and GeoJSON `Point`, `MultiPoint`, `LineString` and
//! `MultiLineString` geometries, bare or in features and feature
//! collections. Writing produces GPX 1.1 waypoints or a GeoJSON feature
//! collection of points.

use crate::utils::{LatLon, plain_text};
use serde_json::{Value, json};
use std::path::Path;

/// File formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Gpx,
    Geojson,
}

impl Format {
    /// From a file extension (`.gpx`, `.geojson`, `.json`).
    pub fn from_path(path: &Path) -> Option<Format> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "gpx" => Some(Format::Gpx),
            "geojson" | "json" => Some(Format::Geojson),
            _ => None,
        }
    }
}

impl std::str::FromStr for Format {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "gpx" => Ok(Format::Gpx),
            "geojson" | "json" => Ok(Format::Geojson),
            other => Err(format!("unknown format {other:?} (expected gpx or geojson)")),
        }
    }
}

/// A named point.
#[derive(Debug, Clone, PartialEq)]
pub struct Waypoint {
    pub name: String,
    pub position: LatLon,
}

/// A line, such as a recorded track.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub name: Option<String>,
    pub points: Vec<LatLon>,
}

/// The content of a file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Collection {
    pub waypoints: Vec<Waypoint>,
    pub tracks: Vec<Track>,
}

impl Collection {
    pub fn is_empty(&self) -> bool {
        self.waypoints.is_empty() && self.tracks.is_empty()
    }

    /// Every position, for fitting the map to the content.
    pub fn positions(&self) -> impl Iterator<Item = LatLon> + '_ {
        self.waypoints.iter().map(|w| w.position).chain(self.tracks.iter().flat_map(|t| t.points.iter().copied()))
    }
}

/// Files larger than this are refused.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Reads a GPX or GeoJSON file (by extension, or by content).
pub fn read_file(path: &Path) -> Result<Collection, String> {
    let size = std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?.len();
    if size > MAX_FILE_BYTES {
        return Err(format!("{} is larger than 64 MB", path.display()));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let format = Format::from_path(path).unwrap_or(if text.trim_start().starts_with('<') {
        Format::Gpx
    } else {
        Format::Geojson
    });
    let collection = match format {
        Format::Gpx => read_gpx(&text),
        Format::Geojson => read_geojson(&text),
    }
    .map_err(|e| format!("{}: {e}", path.display()))?;
    if collection.is_empty() {
        return Err(format!("{} holds no points or tracks", path.display()));
    }
    Ok(collection)
}

fn gpx_point(node: roxmltree::Node) -> Option<LatLon> {
    let lat = node.attribute("lat")?.trim().parse().ok()?;
    let lon = node.attribute("lon")?.trim().parse().ok()?;
    LatLon::new(lat, lon).ok()
}

fn gpx_name(node: roxmltree::Node) -> Option<String> {
    node.children()
        .find(|c| c.tag_name().name() == "name")
        .and_then(|n| n.text())
        .map(plain_text)
        .filter(|n| !n.trim().is_empty())
}

/// Reads GPX 1.0 or 1.1.
pub fn read_gpx(text: &str) -> Result<Collection, String> {
    let options = roxmltree::ParsingOptions { allow_dtd: false, ..Default::default() };
    let doc = roxmltree::Document::parse_with_options(text, options).map_err(|e| format!("invalid GPX: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "gpx" {
        return Err("not a GPX file".into());
    }
    let mut out = Collection::default();
    for node in root.children().filter(roxmltree::Node::is_element) {
        match node.tag_name().name() {
            "wpt" => {
                if let Some(position) = gpx_point(node) {
                    let name = gpx_name(node).unwrap_or_else(|| position.to_decimal_string());
                    out.waypoints.push(Waypoint { name, position });
                }
            }
            "rte" => {
                let points: Vec<LatLon> =
                    node.children().filter(|c| c.tag_name().name() == "rtept").filter_map(gpx_point).collect();
                if points.len() >= 2 {
                    out.tracks.push(Track { name: gpx_name(node), points });
                }
            }
            "trk" => {
                let name = gpx_name(node);
                for segment in node.children().filter(|c| c.tag_name().name() == "trkseg") {
                    let points: Vec<LatLon> =
                        segment.children().filter(|c| c.tag_name().name() == "trkpt").filter_map(gpx_point).collect();
                    if points.len() >= 2 {
                        out.tracks.push(Track { name: name.clone(), points });
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn json_position(v: &Value) -> Option<LatLon> {
    let a = v.as_array()?;
    let (lon, lat) = (a.first()?.as_f64()?, a.get(1)?.as_f64()?);
    LatLon::new(lat, lon).ok()
}

fn json_line(v: &Value) -> Option<Vec<LatLon>> {
    let points: Vec<LatLon> = v.as_array()?.iter().filter_map(json_position).collect();
    (points.len() >= 2).then_some(points)
}

fn add_geometry(out: &mut Collection, geometry: &Value, name: Option<String>) {
    let coords = &geometry["coordinates"];
    match geometry["type"].as_str() {
        Some("Point") => {
            if let Some(position) = json_position(coords) {
                let name = name.unwrap_or_else(|| position.to_decimal_string());
                out.waypoints.push(Waypoint { name, position });
            }
        }
        Some("MultiPoint") => {
            for position in coords.as_array().into_iter().flatten().filter_map(json_position) {
                let name = name.clone().unwrap_or_else(|| position.to_decimal_string());
                out.waypoints.push(Waypoint { name, position });
            }
        }
        Some("LineString") => {
            if let Some(points) = json_line(coords) {
                out.tracks.push(Track { name, points });
            }
        }
        Some("MultiLineString") => {
            for points in coords.as_array().into_iter().flatten().filter_map(json_line) {
                out.tracks.push(Track { name: name.clone(), points });
            }
        }
        Some("GeometryCollection") => {
            for g in geometry["geometries"].as_array().into_iter().flatten() {
                add_geometry(out, g, name.clone());
            }
        }
        _ => {}
    }
}

/// Reads GeoJSON (RFC 7946).
pub fn read_geojson(text: &str) -> Result<Collection, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid GeoJSON: {e}"))?;
    let mut out = Collection::default();
    let feature = |out: &mut Collection, f: &Value| {
        let props = &f["properties"];
        let name = ["name", "title", "Name"]
            .iter()
            .find_map(|k| props[*k].as_str())
            .map(plain_text)
            .filter(|n| !n.trim().is_empty());
        add_geometry(out, &f["geometry"], name);
    };
    match value["type"].as_str() {
        Some("FeatureCollection") => {
            for f in value["features"].as_array().into_iter().flatten() {
                feature(&mut out, f);
            }
        }
        Some("Feature") => feature(&mut out, &value),
        Some(_) => add_geometry(&mut out, &value, None),
        None => return Err("not GeoJSON (no \"type\")".into()),
    }
    Ok(out)
}

fn escape_xml(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\t')
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            '\'' => "&apos;".to_owned(),
            c => c.to_string(),
        })
        .collect()
}

/// GPX 1.1 with one waypoint per point.
pub fn write_gpx(waypoints: &[Waypoint]) -> String {
    let mut out = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<gpx version=\"1.1\" creator=\"AtlasTerm\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n"
    ));
    for w in waypoints {
        out.push_str(&format!(
            "  <wpt lat=\"{}\" lon=\"{}\">\n    <name>{}</name>\n  </wpt>\n",
            w.position.lat,
            w.position.lon,
            escape_xml(&w.name)
        ));
    }
    out.push_str("</gpx>\n");
    out
}

/// A GeoJSON feature collection of points with a `name` property.
pub fn write_geojson(waypoints: &[Waypoint]) -> String {
    let features: Vec<Value> = waypoints
        .iter()
        .map(|w| {
            json!({
                "type": "Feature",
                "properties": { "name": w.name },
                "geometry": { "type": "Point", "coordinates": [w.position.lon, w.position.lat] }
            })
        })
        .collect();
    let mut text =
        serde_json::to_string_pretty(&json!({ "type": "FeatureCollection", "features": features })).unwrap_or_default();
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const GPX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
  <wpt lat="44.8411" lon="-0.5704"><name>Place de la Bourse</name></wpt>
  <wpt lat="44.8256" lon="-0.5560"/>
  <wpt lat="95" lon="0"><name>invalid</name></wpt>
  <rte><name>Route</name><rtept lat="44.80" lon="-0.60"/><rtept lat="44.81" lon="-0.61"/></rte>
  <trk><name>Morning walk</name>
    <trkseg><trkpt lat="44.83" lon="-0.57"><ele>12</ele></trkpt><trkpt lat="44.84" lon="-0.58"/></trkseg>
    <trkseg><trkpt lat="44.85" lon="-0.59"/></trkseg>
  </trk>
</gpx>"#;

    #[test]
    fn reads_gpx() {
        let c = read_gpx(GPX).unwrap();
        assert_eq!(c.waypoints.len(), 2);
        assert_eq!(c.waypoints[0].name, "Place de la Bourse");
        assert_eq!(c.waypoints[1].name, "44.825600, -0.556000");
        // The one-point segment is dropped.
        assert_eq!(c.tracks.len(), 2);
        assert_eq!(c.tracks[1].name.as_deref(), Some("Morning walk"));
        assert!(read_gpx("<kml/>").is_err());
        assert!(read_gpx("<gpx").is_err());
        // No external entities.
        assert!(read_gpx("<!DOCTYPE gpx [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><gpx>&x;</gpx>").is_err());
    }

    #[test]
    fn reads_geojson() {
        let text = r#"{"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {"name": "Café"}, "geometry": {"type": "Point", "coordinates": [-0.5704, 44.8411]}},
            {"type": "Feature", "properties": {}, "geometry": {"type": "LineString", "coordinates": [[-0.57, 44.83], [-0.58, 44.84, 12.0]]}},
            {"type": "Feature", "properties": null, "geometry": null}
        ]}"#;
        let c = read_geojson(text).unwrap();
        assert_eq!(
            c.waypoints,
            vec![Waypoint { name: "Café".into(), position: LatLon { lat: 44.8411, lon: -0.5704 } }]
        );
        assert_eq!(c.tracks.len(), 1);
        let bare = read_geojson(r#"{"type": "Point", "coordinates": [2.35, 48.85]}"#).unwrap();
        assert_eq!(bare.waypoints[0].position, LatLon { lat: 48.85, lon: 2.35 });
        assert!(read_geojson("[]").is_err());
    }

    #[test]
    fn writes_and_reads_back() {
        let points = vec![
            Waypoint { name: "Tom & Jerry's <café>".into(), position: LatLon { lat: 44.8411, lon: -0.5704 } },
            Waypoint { name: "Gare".into(), position: LatLon { lat: 44.8256, lon: -0.556 } },
        ];
        assert_eq!(read_gpx(&write_gpx(&points)).unwrap().waypoints, points);
        assert_eq!(read_geojson(&write_geojson(&points)).unwrap().waypoints, points);
        assert_eq!("GeoJSON".parse::<Format>(), Ok(Format::Geojson));
        assert_eq!(Format::from_path(Path::new("walk.GPX")), Some(Format::Gpx));
    }
}

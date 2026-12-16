// SPDX-License-Identifier: AGPL-3.0-only
//! The suppliers HERE asks to credit with its maps.
//!
//! HERE's notice reads "© <year> HERE, <labels>", where the labels are
//! those of the data suppliers for the zoom level and the area in view.
//! The raster and the vector tile services each publish their list, which
//! may be kept for 24 hours.

use crate::api::here::{HereClient, Host};
use crate::api::mapbox::ApiError;
use crate::utils::geodesy::Bounds;
use crate::utils::plain_text;
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;

/// How long the lists may be kept before they are fetched again.
pub const MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// HERE's deepest zoom level: the levels of its lists end there.
pub const MAX_LEVEL: f64 = 20.0;

/// The longest label or notice kept (they come from the network).
const MAX_TEXT: usize = 200;

/// A supplier, credited in some areas at some zoom levels.
#[derive(Debug, Clone, PartialEq)]
struct Supplier {
    label: String,
    /// The supplier's own, longer notice.
    notice: String,
    min_level: u8,
    max_level: u8,
    /// Where it is credited; everywhere when empty.
    areas: Vec<Bounds>,
}

impl Supplier {
    fn applies(&self, zoom: f64, view: &Bounds) -> bool {
        // Whether the levels are those of the view or of the tiles is not
        // documented: a level on either side of the zoom counts.
        f64::from(self.min_level) <= zoom.ceil()
            && zoom.floor() <= f64::from(self.max_level)
            && (self.areas.is_empty() || self.areas.iter().any(|a| a.overlaps(view)))
    }
}

/// A supplier to credit: its label for the map and its longer notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credit {
    pub label: String,
    pub notice: String,
}

/// The suppliers of HERE's maps.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Suppliers {
    /// Raster tiles: the suppliers of each data source, and the data
    /// sources of each style.
    sources: HashMap<String, Vec<Supplier>>,
    styles: HashMap<String, Vec<String>>,
    /// Vector tiles.
    vector: Vec<Supplier>,
}

impl Suppliers {
    /// The suppliers of what `view` shows at `zoom`: of the raster tiles of
    /// a style, or of the vector tiles (`None`).
    pub fn credits(&self, style: Option<&str>, zoom: f64, view: &Bounds) -> Vec<Credit> {
        let lists: Vec<&Vec<Supplier>> = match style {
            None => vec![&self.vector],
            Some(style) => self.styles.get(style).into_iter().flatten().filter_map(|s| self.sources.get(s)).collect(),
        };
        let mut credits: Vec<Credit> = Vec::new();
        for supplier in lists.into_iter().flatten().filter(|s| s.applies(zoom, view)) {
            if !credits.iter().any(|c| c.label == supplier.label) {
                credits.push(Credit { label: supplier.label.clone(), notice: supplier.notice.clone() });
            }
        }
        credits
    }
}

/// One entry of either list. The raster service writes `copyrightText` and
/// `boundingBoxes` (named edges), the vector service `alt` and `boxes`
/// (south, west, north, east).
#[derive(Deserialize)]
struct Entry {
    label: String,
    #[serde(default, alias = "copyrightText")]
    alt: Option<String>,
    #[serde(default, rename = "minLevel")]
    min_level: Option<i64>,
    #[serde(default, rename = "maxLevel")]
    max_level: Option<i64>,
    #[serde(default, rename = "boundingBoxes")]
    bounding_boxes: Vec<NamedBox>,
    #[serde(default)]
    boxes: Vec<[f64; 4]>,
}

#[derive(Deserialize)]
struct NamedBox {
    west: f64,
    south: f64,
    east: f64,
    north: f64,
}

/// A box as HERE gives it. One whose west edge lies east of its east edge
/// stands for every longitude (HERE writes the whole world that way).
fn area(south: f64, west: f64, north: f64, east: f64) -> Option<Bounds> {
    if ![south, west, north, east].iter().all(|v| v.is_finite()) || south > north {
        return None;
    }
    let (west, east) = if west > east { (-180.0, 180.0) } else { (west, east) };
    Some(Bounds { south, west, north, east })
}

fn text(value: &str) -> String {
    plain_text(value).chars().take(MAX_TEXT).collect()
}

fn supplier(e: Entry) -> Option<Supplier> {
    let label = text(&e.label);
    let listed = e.bounding_boxes.len() + e.boxes.len();
    let areas: Vec<Bounds> = e
        .bounding_boxes
        .iter()
        .map(|b| area(b.south, b.west, b.north, b.east))
        .chain(e.boxes.iter().map(|[south, west, north, east]| area(*south, *west, *north, *east)))
        .flatten()
        .collect();
    // Without any usable box of those it lists, where it applies is unknown.
    if label.is_empty() || (listed > 0 && areas.is_empty()) {
        return None;
    }
    let level = |v: Option<i64>, default: u8| v.map_or(default, |v| v.clamp(0, 255) as u8);
    Some(Supplier {
        notice: e.alt.as_deref().map(text).unwrap_or_default(),
        label,
        min_level: level(e.min_level, 0),
        max_level: level(e.max_level, u8::MAX),
        areas,
    })
}

fn suppliers(entries: Vec<Entry>) -> Vec<Supplier> {
    entries.into_iter().filter_map(supplier).collect()
}

/// The list of the raster tile service.
#[derive(Deserialize)]
struct RasterList {
    #[serde(default)]
    copyrights: HashMap<String, Vec<Entry>>,
    #[serde(default)]
    resources: HashMap<String, Resource>,
}

#[derive(Deserialize)]
struct Resource {
    #[serde(default)]
    styles: HashMap<String, Vec<String>>,
}

/// The list of the vector tile service.
#[derive(Deserialize)]
struct VectorList {
    #[serde(default)]
    base: Vec<Entry>,
}

impl Suppliers {
    fn new(mut raster: RasterList, vector: VectorList) -> Self {
        Suppliers {
            sources: raster.copyrights.into_iter().map(|(source, entries)| (source, suppliers(entries))).collect(),
            // AtlasTerm asks for the `base` tiles of both services.
            styles: raster.resources.remove("base").map(|r| r.styles).unwrap_or_default(),
            vector: suppliers(vector.base),
        }
    }
}

/// Fetches both lists.
pub async fn fetch(client: &HereClient) -> Result<Suppliers, ApiError> {
    let (raster, vector) = tokio::join!(
        client.get_json::<RasterList>(Host::Maps, "/v3/copyright", &[]),
        client.get_json::<VectorList>(Host::Vector, "/v2/vectortiles/copyright", &[]),
    );
    Ok(Suppliers::new(raster?, vector?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Suppliers {
        let raster = r#"{"copyrights": {
              "land": [
                {"label": "Survey A", "copyrightText": "Copyright Survey A", "minLevel": 11, "maxLevel": 20,
                 "boundingBoxes": [{"west": 1.0, "south": 40.0, "east": 3.0, "north": 42.0}]},
                {"label": "Survey B", "minLevel": 0, "maxLevel": 5,
                 "boundingBoxes": [{"west": 100.0, "south": 10.0, "east": 170.0, "north": 60.0}]},
                {"label": " ", "boundingBoxes": []},
                {"label": "Broken", "boundingBoxes": [{"west": 0.0, "south": 9.0, "east": 1.0, "north": 2.0}]}],
              "air": [
                {"label": "Imagery\u001b[31m Co", "copyrightText": "Copyright Imagery Co", "minLevel": 0,
                 "maxLevel": 20, "boundingBoxes": [{"west": 180, "south": -90, "east": -180, "north": 90}]}]},
            "resources": {
              "base": {"styles": {"plain.day": ["land"], "photo.day": ["land", "air"]}},
              "blank": {"styles": {"plain.day": ["air"]}}}}"#;
        let vector = r#"{"base": [
              {"label": "Survey A", "alt": "Copyright Survey A", "minLevel": 11, "maxLevel": 20,
               "boxes": [[40.0, 1.0, 42.0, 3.0], [50.0, 5.0, 51.0, 6.0]]},
              {"label": "Everywhere Ltd", "alt": "x", "minLevel": 3, "maxLevel": 9}],
            "core": [{"label": "Other", "alt": "x", "minLevel": 0, "maxLevel": 20}]}"#;
        Suppliers::new(serde_json::from_str(raster).unwrap(), serde_json::from_str(vector).unwrap())
    }

    fn labels(credits: Vec<Credit>) -> Vec<String> {
        credits.into_iter().map(|c| c.label).collect()
    }

    #[test]
    fn credits_follow_style_zoom_and_area() {
        let s = sample();
        let inside = Bounds { south: 40.5, west: 1.5, north: 40.6, east: 1.6 };
        let outside = Bounds { south: 10.0, west: -60.0, north: 11.0, east: -59.0 };
        assert_eq!(labels(s.credits(Some("plain.day"), 12.0, &inside)), ["Survey A"]);
        assert_eq!(s.credits(Some("plain.day"), 12.0, &inside)[0].notice, "Copyright Survey A");
        // Below its first level, outside its area, or for an unknown style: nobody.
        assert!(s.credits(Some("plain.day"), 9.0, &inside).is_empty());
        assert!(s.credits(Some("plain.day"), 12.0, &outside).is_empty());
        assert!(s.credits(Some("other.day"), 12.0, &inside).is_empty());
        // Between two levels, the nearer one counts.
        assert_eq!(labels(s.credits(Some("plain.day"), 10.4, &inside)), ["Survey A"]);
        // A style drawn from two sources credits both; a box written from
        // 180 to -180 is the whole world, and control characters are removed.
        assert_eq!(labels(s.credits(Some("photo.day"), 12.0, &inside)), ["Survey A", "Imagery[31m Co"]);
        assert_eq!(labels(s.credits(Some("photo.day"), 12.0, &outside)), ["Imagery[31m Co"]);
        // Entries without a label or with an impossible box are left out.
        assert_eq!(s.sources["land"].len(), 2);
    }

    #[test]
    fn vector_tiles_have_their_own_list() {
        let s = sample();
        let second_box = Bounds { south: 50.2, west: 5.2, north: 50.3, east: 5.3 };
        assert_eq!(labels(s.credits(None, 14.0, &second_box)), ["Survey A"]);
        // An entry without boxes is credited everywhere, at its levels.
        let anywhere = Bounds { south: -30.0, west: 20.0, north: -29.0, east: 21.0 };
        assert_eq!(labels(s.credits(None, 5.0, &anywhere)), ["Everywhere Ltd"]);
        assert!(s.credits(None, 14.0, &anywhere).is_empty());
        // A view across the antimeridian reaches a box on its far side.
        let pacific = Bounds { south: 20.0, west: 160.0, north: 30.0, east: -170.0 };
        assert_eq!(labels(s.credits(Some("plain.day"), 3.0, &pacific)), ["Survey B"]);
    }
}

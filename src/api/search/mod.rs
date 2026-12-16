// SPDX-License-Identifier: AGPL-3.0-only
//! Search for addresses, places and points of interest with the map
//! service in use, and what a result holds. The Mapbox implementation
//! (Search Box API: forward search, category search and the category list)
//! is here; HERE's, TomTom's and Esri's are with their clients.
//!
//! Results are for display only and are not stored.

use crate::api::geocoding::{AddressContext, RawContext};
use crate::api::mapbox::{ApiError, MapboxClient};
use crate::api::{MapService, esri, here, tomtom};
use crate::utils::{LatLon, plain_text};
use serde::Deserialize;
use serde_json::{Map, Value};

/// Query length limit documented by Mapbox.
pub const MAX_QUERY_CHARS: usize = 256;
/// `limit` maximum of `/forward`.
pub const MAX_FORWARD_LIMIT: u8 = 10;
/// `limit` maximum of `/category`.
pub const MAX_CATEGORY_LIMIT: u8 = 25;

/// Common search parameters.
#[derive(Debug, Clone)]
pub struct SearchParams<'a> {
    /// Bias results towards this point.
    pub proximity: Option<LatLon>,
    /// Restrict results to `[min_lon, min_lat, max_lon, max_lat]`.
    pub bbox: Option<[f64; 4]>,
    pub limit: u8,
    /// Comma-separated feature types, e.g. `poi`.
    pub types: Option<&'a str>,
    /// Canonical category ids, comma-separated (`/forward` only).
    pub poi_category: Option<&'a str>,
    pub language: &'a str,
}

/// A search result.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    /// `poi`, `address`, `street`, `place`, `postcode`, `region`, …
    pub feature_type: String,
    pub full_address: Option<String>,
    pub place_formatted: Option<String>,
    pub position: LatLon,
    /// Category names, e.g. `cafe`, `food and drink`.
    pub categories: Vec<String>,
    pub brand: Vec<String>,
    pub context: AddressContext,
    pub metadata: PlaceMetadata,
}

impl Place {
    /// One-line description of where the place is.
    pub fn address_line(&self) -> Option<&str> {
        self.full_address.as_deref().or(self.place_formatted.as_deref())
    }
}

/// Optional business details. `None` means the service did not provide the
/// field.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaceMetadata {
    pub phone: Option<String>,
    pub website: Option<String>,
    pub email: Option<String>,
    pub rating: Option<f64>,
    pub rating_provider: Option<String>,
    pub review_count: Option<u64>,
    pub price_level: Option<String>,
    pub open_hours: Option<OpeningHours>,
    /// Other simple attributes reported by Mapbox (e.g. wheelchair access),
    /// as human-readable label/value pairs.
    pub other: Vec<(String, String)>,
}

/// Weekly opening hours.
#[derive(Debug, Clone, PartialEq)]
pub struct OpeningHours {
    pub periods: Vec<OpenPeriod>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenPeriod {
    pub open: DayTime,
    /// `None` means the place does not close (open around the clock).
    pub close: Option<DayTime>,
}

/// A day of the week (`0` = Sunday … `6` = Saturday, as Mapbox numbers
/// them) and a time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayTime {
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

const DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

impl OpeningHours {
    /// One line per day, Monday first: `("Mon", "08:30–19:30")` or
    /// `("Sun", "Closed")`.
    pub fn weekly(&self) -> Vec<(&'static str, String)> {
        if self.periods.iter().any(|p| p.close.is_none()) && self.periods.len() == 1 {
            return [1, 2, 3, 4, 5, 6, 0].iter().map(|&d| (DAY_NAMES[d], "Open 24 hours".to_owned())).collect();
        }
        [1u8, 2, 3, 4, 5, 6, 0]
            .iter()
            .map(|&day| {
                let mut ranges: Vec<&OpenPeriod> = self.periods.iter().filter(|p| p.open.day == day).collect();
                ranges.sort_by_key(|p| (p.open.hour, p.open.minute));
                let text = if ranges.is_empty() {
                    "Closed".to_owned()
                } else {
                    ranges
                        .iter()
                        .map(|p| match p.close {
                            Some(c) => {
                                let overnight = if c.day != p.open.day { " (+1)" } else { "" };
                                format!(
                                    "{:02}:{:02}–{:02}:{:02}{overnight}",
                                    p.open.hour, p.open.minute, c.hour, c.minute
                                )
                            }
                            None => format!("{:02}:{:02}–open end", p.open.hour, p.open.minute),
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                (DAY_NAMES[day as usize], text)
            })
            .collect()
    }
}

/// A category of places, as the service in use names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    /// Id used in requests: `coffee_shop` (Mapbox), `100-1100-0010` (HERE),
    /// `cafe` (TomTom), `Coffee Shop` (Esri).
    pub id: String,
    pub name: String,
}

// ----- Raw response types -----

#[derive(Debug, Deserialize)]
struct RawCollection {
    #[serde(default)]
    features: Vec<RawFeature>,
}

#[derive(Debug, Deserialize)]
struct RawFeature {
    geometry: Option<RawPoint>,
    properties: RawProperties,
}

#[derive(Debug, Deserialize)]
struct RawPoint {
    coordinates: Vec<f64>,
}

#[derive(Debug, Deserialize)]
struct RawProperties {
    name: Option<String>,
    feature_type: Option<String>,
    full_address: Option<String>,
    place_formatted: Option<String>,
    coordinates: Option<RawCoordinates>,
    #[serde(default)]
    context: RawContext,
    #[serde(default)]
    poi_category: Vec<String>,
    #[serde(default)]
    brand: Vec<String>,
    #[serde(default)]
    metadata: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct RawCoordinates {
    longitude: f64,
    latitude: f64,
}

#[derive(Debug, Deserialize)]
struct RawCategoryList {
    #[serde(rename = "listItems", default)]
    list_items: Vec<RawCategory>,
}

#[derive(Debug, Deserialize)]
struct RawCategory {
    canonical_id: String,
    name: String,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.map(|v| plain_text(&v)).filter(|v| !v.is_empty())
}

fn convert(raw: RawCollection) -> Vec<Place> {
    raw.features
        .into_iter()
        .filter_map(|f| {
            let p = f.properties;
            let position = match (&p.coordinates, &f.geometry) {
                (Some(c), _) => LatLon::new(c.latitude, c.longitude).ok(),
                (None, Some(g)) => match g.coordinates.as_slice() {
                    [lon, lat, ..] => LatLon::new(*lat, *lon).ok(),
                    _ => None,
                },
                _ => None,
            }?;
            let mut categories: Vec<String> = Vec::new();
            for c in p.poi_category {
                let c = plain_text(&c);
                if !c.is_empty() && !categories.contains(&c) {
                    categories.push(c);
                }
            }
            Some(Place {
                name: non_empty(p.name)?,
                feature_type: non_empty(p.feature_type).unwrap_or_else(|| "unknown".to_owned()),
                full_address: non_empty(p.full_address),
                place_formatted: non_empty(p.place_formatted),
                position,
                categories,
                brand: p.brand.iter().map(|b| plain_text(b)).filter(|b| !b.is_empty()).collect(),
                context: p.context.into(),
                metadata: parse_metadata(p.metadata),
            })
        })
        .collect()
}

fn parse_metadata(mut raw: Map<String, Value>) -> PlaceMetadata {
    let mut take_string = |key: &str| match raw.remove(key) {
        Some(Value::String(s)) if !plain_text(&s).is_empty() => Some(plain_text(&s)),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    let phone = take_string("phone");
    let website = take_string("website");
    let email = take_string("email");
    let rating_provider = take_string("rating_provider");
    let price_level = take_string("price_level");
    let rating = raw.remove("rating").and_then(|v| v.as_f64()).filter(|r| r.is_finite());
    let review_count = raw.remove("review_count").and_then(|v| v.as_u64());
    let open_hours = raw.remove("open_hours").and_then(parse_open_hours);
    let mut other: Vec<(String, String)> = raw
        .into_iter()
        .filter_map(|(key, value)| {
            let text = match value {
                Value::Bool(true) => "Yes".to_owned(),
                Value::Bool(false) => "No".to_owned(),
                Value::String(s) if !plain_text(&s).is_empty() && s.len() <= 120 => plain_text(&s),
                Value::Number(n) => n.to_string(),
                _ => return None,
            };
            Some((humanize(&key), text))
        })
        .collect();
    other.sort();
    PlaceMetadata { phone, website, email, rating, rating_provider, review_count, price_level, open_hours, other }
}

fn humanize(key: &str) -> String {
    let words = key.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn parse_open_hours(value: Value) -> Option<OpeningHours> {
    let periods = value.get("periods")?.as_array()?;
    let parse_point = |v: &Value| -> Option<DayTime> {
        let day = u8::try_from(v.get("day")?.as_u64()?).ok().filter(|d| *d < 7)?;
        let time = v.get("time")?.as_str()?;
        if time.len() != 4 || !time.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let hour: u8 = time[..2].parse().ok()?;
        let minute: u8 = time[2..].parse().ok()?;
        (hour <= 24 && minute < 60).then_some(DayTime { day, hour, minute })
    };
    let periods: Vec<OpenPeriod> = periods
        .iter()
        .filter_map(|p| {
            let open = parse_point(p.get("open")?)?;
            let close = match p.get("close") {
                Some(c) => Some(parse_point(c)?),
                None => None,
            };
            Some(OpenPeriod { open, close })
        })
        .collect();
    (!periods.is_empty()).then_some(OpeningHours { periods })
}

fn common_query(params: &SearchParams<'_>, max_limit: u8) -> Vec<(&'static str, String)> {
    let mut query =
        vec![("language", params.language.to_owned()), ("limit", params.limit.clamp(1, max_limit).to_string())];
    if let Some(p) = params.proximity {
        query.push(("proximity", format!("{:.6},{:.6}", p.lon, p.lat)));
    }
    if let Some([a, b, c, d]) = params.bbox {
        query.push(("bbox", format!("{a:.6},{b:.6},{c:.6},{d:.6}")));
    }
    if let Some(t) = params.types {
        query.push(("types", t.to_owned()));
    }
    query
}

/// Free-text search for addresses, places and points of interest.
pub async fn forward(service: &MapService, text: &str, params: &SearchParams<'_>) -> Result<Vec<Place>, ApiError> {
    match service {
        MapService::Mapbox(client) => mapbox_forward(client, text, params).await,
        MapService::Here(client) => here::search::discover(client, text, params).await,
        MapService::TomTom(client) => tomtom::search::discover(client, text, params).await,
        MapService::Esri(client) => esri::search::find(client, text, params).await,
    }
}

/// All categories of places of the service, sorted by name.
pub async fn list_categories(service: &MapService, language: &str) -> Result<Vec<Category>, ApiError> {
    match service {
        MapService::Mapbox(client) => mapbox_categories(client, language).await,
        MapService::Here(_) => Ok(here::categories::all()),
        MapService::TomTom(_) => Ok(tomtom::categories::all()),
        MapService::Esri(_) => Ok(esri::categories::all()),
    }
}

/// Free-text search with the Search Box API.
pub(crate) async fn mapbox_forward(
    client: &MapboxClient,
    text: &str,
    params: &SearchParams<'_>,
) -> Result<Vec<Place>, ApiError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::InvalidRequest("the search text is empty".into()));
    }
    let text: String = text.chars().take(MAX_QUERY_CHARS).collect();
    let mut query = common_query(params, MAX_FORWARD_LIMIT);
    query.push(("q", text));
    if let Some(c) = params.poi_category {
        query.push(("poi_category", c.to_owned()));
    }
    let raw: RawCollection = client.get_json("/search/searchbox/v1/forward", &query).await?;
    Ok(convert(raw))
}

/// Points of interest of one Search Box category.
pub(crate) async fn mapbox_category(
    client: &MapboxClient,
    category_id: &str,
    params: &SearchParams<'_>,
) -> Result<Vec<Place>, ApiError> {
    if category_id.is_empty() || !category_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(ApiError::InvalidRequest(format!("invalid category id {category_id:?}")));
    }
    // Every result of a category is a point of interest: the request has
    // no filter by type, and is refused with one.
    let query = common_query(&SearchParams { types: None, ..params.clone() }, MAX_CATEGORY_LIMIT);
    let path = format!("/search/searchbox/v1/category/{category_id}");
    let raw: RawCollection = client.get_json(&path, &query).await?;
    Ok(convert(raw))
}

/// All Search Box categories, sorted by name.
pub(crate) async fn mapbox_categories(client: &MapboxClient, language: &str) -> Result<Vec<Category>, ApiError> {
    let raw: RawCategoryList =
        client.get_json("/search/searchbox/v1/list/category", &[("language", language.to_owned())]).await?;
    let mut list: Vec<Category> = raw
        .list_items
        .into_iter()
        .filter(|c| !c.canonical_id.is_empty() && !c.name.trim().is_empty())
        .map(|c| Category { id: c.canonical_id, name: plain_text(&c.name) })
        .collect();
    list.sort_by_key(|c| c.name.to_lowercase());
    list.dedup_by(|a, b| a.id == b.id);
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str) -> Vec<Place> {
        convert(serde_json::from_str(body).unwrap())
    }

    #[test]
    fn parses_poi_with_metadata() {
        let places = parse(include_str!("../../../tests/fixtures/searchbox_category.json"));
        assert_eq!(places.len(), 3);
        let cafe = &places[0];
        assert_eq!(cafe.name, "Remparts Café");
        assert_eq!(cafe.feature_type, "poi");
        assert_eq!(cafe.full_address.as_deref(), Some("75 Rue des Remparts, 33000 Bordeaux, France"));
        assert_eq!(cafe.categories.first().map(String::as_str), Some("café"));
        assert_eq!(cafe.metadata.phone.as_deref(), Some("+33556814429"));
        assert!(cafe.metadata.website.as_deref().unwrap().starts_with("https://"));
        assert_eq!(cafe.metadata.rating, None);
        let hours = cafe.metadata.open_hours.as_ref().unwrap().weekly();
        assert_eq!(hours[0], ("Mon", "08:30–19:30".to_owned()));
        assert_eq!(hours[6], ("Sun", "Closed".to_owned()));
        assert_eq!(cafe.context.city(), Some("Bordeaux"));
    }

    #[test]
    fn parses_mixed_forward_results() {
        let places = parse(include_str!("../../../tests/fixtures/searchbox_forward.json"));
        assert_eq!(places[0].name, "Eiffel Tower");
        assert_eq!(places[0].feature_type, "poi");
        let m = &places[0].metadata;
        assert_eq!(m.rating, Some(4.5));
        assert_eq!(m.rating_provider.as_deref(), Some("tripadvisor"));
        assert_eq!(m.review_count, Some(141_783));
        assert!((places[0].position.lat - 48.858).abs() < 0.01);
    }

    #[test]
    fn opening_hours_edge_cases() {
        let always = parse_open_hours(serde_json::json!({
            "periods": [{"open": {"day": 0, "time": "0000"}}]
        }))
        .unwrap();
        assert!(always.weekly().iter().all(|(_, t)| t == "Open 24 hours"));

        let overnight = parse_open_hours(serde_json::json!({
            "periods": [
                {"open": {"day": 5, "time": "2200"}, "close": {"day": 6, "time": "0300"}},
                {"open": {"day": 5, "time": "1200"}, "close": {"day": 5, "time": "1430"}},
                {"open": {"day": 9, "time": "1200"}, "close": {"day": 9, "time": "1400"}},
                {"open": {"day": 1, "time": "12h"}, "close": {"day": 1, "time": "1400"}}
            ]
        }))
        .unwrap();
        let week = overnight.weekly();
        assert_eq!(week[4], ("Fri", "12:00–14:30, 22:00–03:00 (+1)".to_owned()));
        assert_eq!(week[0], ("Mon", "Closed".to_owned()));
        assert!(parse_open_hours(serde_json::json!({"periods": []})).is_none());
    }

    #[test]
    fn metadata_extras_are_humanized() {
        let mut raw = Map::new();
        raw.insert("wheelchair_accessible".into(), Value::Bool(true));
        raw.insert("photos".into(), serde_json::json!([{"url": "x"}]));
        raw.insert("price_level".into(), Value::String("$$".into()));
        let m = parse_metadata(raw);
        assert_eq!(m.price_level.as_deref(), Some("$$"));
        assert_eq!(m.other, vec![("Wheelchair accessible".to_owned(), "Yes".to_owned())]);
    }

    #[test]
    fn service_text_cannot_inject_escape_sequences() {
        let places = parse(
            r#"{"features":[{"geometry":{"coordinates":[1,2]},
            "properties":{"name":"Evil\u001b]52;c;AAAA\u0007 Café","full_address":"1 Rue\u001b[2J"}}]}"#,
        );
        assert_eq!(places[0].name, "Evil]52;c;AAAA Café");
        assert_eq!(places[0].full_address.as_deref(), Some("1 Rue[2J"));
    }

    #[test]
    fn features_without_name_or_position_are_skipped() {
        let places = parse(
            r#"{"features":[{"properties":{"name":"No position"}},
            {"geometry":{"coordinates":[1,2]},"properties":{"name":""}},
            {"geometry":{"coordinates":[1,2]},"properties":{"name":"Ok"}}]}"#,
        );
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].feature_type, "unknown");
    }
}

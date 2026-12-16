// SPDX-License-Identifier: AGPL-3.0-only
//! Reverse geocoding with the map service in use, and what a result
//! holds. The Mapbox implementation (Geocoding API v6) is here; HERE's,
//! TomTom's and Esri's are with their clients.
//!
//! Forward search goes through the Search Box API (see [`crate::api::search`])
//! because Geocoding v6 has no points of interest, so queries such as
//! "Eiffel Tower" or "Bordeaux Saint-Jean" would find nothing.
//!
//! Results are "temporary geocoding" results: they are displayed but never
//! persisted, as the Mapbox terms require.

use crate::api::mapbox::{ApiError, MapboxClient};
use crate::api::{MapService, esri, here, tomtom};
use crate::utils::LatLon;
use serde::Deserialize;

/// Administrative and address context of a feature. Every field is optional
/// because coverage varies by country and by location.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AddressContext {
    pub address: Option<String>,
    pub address_number: Option<String>,
    pub street: Option<String>,
    pub neighborhood: Option<String>,
    pub locality: Option<String>,
    pub place: Option<String>,
    pub district: Option<String>,
    pub region: Option<String>,
    pub region_code: Option<String>,
    pub postcode: Option<String>,
    pub country: Option<String>,
    pub country_code: Option<String>,
}

impl AddressContext {
    /// The city: `place`, else `locality`.
    pub fn city(&self) -> Option<&str> {
        self.place.as_deref().or(self.locality.as_deref())
    }
}

/// Raw `context` object shared by Geocoding v6 and the Search Box API.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct RawContext {
    address: Option<RawContextEntry>,
    street: Option<RawContextEntry>,
    neighborhood: Option<RawContextEntry>,
    locality: Option<RawContextEntry>,
    place: Option<RawContextEntry>,
    district: Option<RawContextEntry>,
    region: Option<RawContextEntry>,
    postcode: Option<RawContextEntry>,
    country: Option<RawContextEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct RawContextEntry {
    name: Option<String>,
    address_number: Option<String>,
    region_code: Option<String>,
    country_code: Option<String>,
}

impl From<RawContext> for AddressContext {
    fn from(raw: RawContext) -> Self {
        let name = |e: &Option<RawContextEntry>| e.as_ref().and_then(|e| clean(e.name.clone()));
        AddressContext {
            address: name(&raw.address),
            address_number: raw.address.as_ref().and_then(|a| clean(a.address_number.clone())),
            street: name(&raw.street),
            neighborhood: name(&raw.neighborhood),
            locality: name(&raw.locality),
            place: name(&raw.place),
            district: name(&raw.district),
            region: name(&raw.region),
            region_code: raw.region.as_ref().and_then(|r| clean(r.region_code.clone())),
            postcode: name(&raw.postcode),
            country: name(&raw.country),
            country_code: raw.country.as_ref().and_then(|c| clean(c.country_code.clone())),
        }
    }
}

fn clean(value: Option<String>) -> Option<String> {
    value.map(|v| crate::utils::plain_text(&v)).filter(|v| !v.is_empty())
}

/// One reverse geocoding feature (an address, a street, a city…).
#[derive(Debug, Clone, PartialEq)]
pub struct GeocodeFeature {
    /// `address`, `street`, `neighborhood`, `postcode`, `place`, `region`, …
    pub feature_type: String,
    pub name: String,
    pub full_address: Option<String>,
    pub position: LatLon,
    /// Positional accuracy of address points: `rooftop`, `parcel`,
    /// `interpolated`, `approximate`, …
    pub accuracy: Option<String>,
    pub context: AddressContext,
}

/// Reverse geocoding result, most specific feature first.
#[derive(Debug, Clone, PartialEq)]
pub struct ReverseGeocode {
    pub features: Vec<GeocodeFeature>,
}

impl ReverseGeocode {
    /// The most specific feature, whose context is the most complete.
    pub fn best(&self) -> Option<&GeocodeFeature> {
        self.features.first()
    }

    /// Best available one-line address.
    pub fn label(&self) -> Option<String> {
        let best = self.best()?;
        Some(best.full_address.clone().unwrap_or_else(|| best.name.clone()))
    }
}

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
    feature_type: Option<String>,
    name: Option<String>,
    full_address: Option<String>,
    coordinates: Option<RawCoordinates>,
    #[serde(default)]
    context: RawContext,
}

#[derive(Debug, Deserialize)]
struct RawCoordinates {
    longitude: f64,
    latitude: f64,
    accuracy: Option<String>,
}

fn feature_position(geometry: Option<&RawPoint>, coords: Option<&RawCoordinates>) -> Option<LatLon> {
    if let Some(c) = coords {
        return LatLon::new(c.latitude, c.longitude).ok();
    }
    let g = geometry?;
    match g.coordinates.as_slice() {
        [lon, lat, ..] => LatLon::new(*lat, *lon).ok(),
        _ => None,
    }
}

/// Converts a raw response. Features without a usable name or position are
/// skipped rather than shown half-empty.
fn from_raw(raw: RawCollection) -> ReverseGeocode {
    let features = raw
        .features
        .into_iter()
        .filter_map(|f| {
            let position = feature_position(f.geometry.as_ref(), f.properties.coordinates.as_ref())?;
            let p = f.properties;
            let name = clean(p.name)?;
            Some(GeocodeFeature {
                feature_type: p.feature_type.unwrap_or_else(|| "unknown".to_owned()),
                name,
                full_address: clean(p.full_address),
                position,
                accuracy: p.coordinates.and_then(|c| clean(c.accuracy)),
                context: p.context.into(),
            })
        })
        .collect();
    ReverseGeocode { features }
}

/// Reverse geocodes `point`: the address there, most specific first.
pub async fn reverse(service: &MapService, point: LatLon, language: &str) -> Result<ReverseGeocode, ApiError> {
    match service {
        MapService::Mapbox(client) => mapbox_reverse(client, point, language).await,
        MapService::Here(client) => here::search::reverse(client, point, language).await,
        MapService::TomTom(client) => tomtom::search::reverse(client, point, language).await,
        MapService::Esri(client) => esri::search::reverse(client, point, language).await,
    }
}

/// Reverse geocodes `point` with Geocoding v6: one feature per
/// administrative level.
pub(crate) async fn mapbox_reverse(
    client: &MapboxClient,
    point: LatLon,
    language: &str,
) -> Result<ReverseGeocode, ApiError> {
    let query = [
        ("longitude", format!("{:.6}", point.lon)),
        ("latitude", format!("{:.6}", point.lat)),
        ("language", language.to_owned()),
    ];
    let raw: RawCollection = client.get_json("/search/geocode/v6/reverse", &query).await?;
    Ok(from_raw(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/geocode_reverse.json");

    fn parse_reverse(body: &str) -> Result<ReverseGeocode, serde_json::Error> {
        Ok(from_raw(serde_json::from_str(body)?))
    }

    #[test]
    fn parses_reverse_response() {
        let result = parse_reverse(FIXTURE).unwrap();
        assert_eq!(result.features.len(), 6);
        let best = result.best().unwrap();
        assert_eq!(best.feature_type, "address");
        assert_eq!(best.name, "6 Place Rohan");
        assert_eq!(best.accuracy.as_deref(), Some("point"));
        assert_eq!(best.context.address_number.as_deref(), Some("6"));
        assert_eq!(best.context.street.as_deref(), Some("Place Rohan"));
        assert_eq!(best.context.city(), Some("Bordeaux"));
        assert_eq!(best.context.region.as_deref(), Some("Gironde"));
        assert_eq!(best.context.postcode.as_deref(), Some("33000"));
        assert_eq!(best.context.country.as_deref(), Some("France"));
        assert_eq!(best.context.country_code.as_deref(), Some("FR"));
        assert_eq!(result.label().as_deref(), Some("6 Place Rohan, 33000 Bordeaux, France"));
        let types: Vec<_> = result.features.iter().map(|f| f.feature_type.as_str()).collect();
        assert_eq!(types, ["address", "neighborhood", "postcode", "place", "region", "country"]);
    }

    #[test]
    fn empty_result_is_not_an_error() {
        let result = parse_reverse(r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        assert!(result.best().is_none());
        assert!(result.label().is_none());
    }

    #[test]
    fn incomplete_features_are_tolerated_or_skipped() {
        let body = r#"{"features":[
            {"geometry":{"type":"Point","coordinates":[1.0,2.0]},"properties":{"feature_type":"place","name":"Somewhere"}},
            {"geometry":{"type":"Point","coordinates":[1.0]},"properties":{"name":"Broken"}},
            {"properties":{"name":"  ","coordinates":{"longitude":1.0,"latitude":2.0}}}
        ]}"#;
        let result = parse_reverse(body).unwrap();
        assert_eq!(result.features.len(), 1);
        assert_eq!(result.features[0].context, AddressContext::default());
        assert!(parse_reverse("<html>").is_err());
    }
}

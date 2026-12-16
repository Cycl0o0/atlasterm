// SPDX-License-Identifier: AGPL-3.0-only
//! TomTom Orbis search: the Places Search API (free-text search and
//! points of interest by type, `/places/discover`) and the Reverse
//! Geocoding API.

use super::{Request, TomTomClient};
use crate::api::geocoding::{AddressContext, GeocodeFeature, ReverseGeocode};
use crate::api::mapbox::ApiError;
use crate::api::search::{DayTime, OpenPeriod, OpeningHours, Place, PlaceMetadata, SearchParams};
use crate::utils::{LatLon, plain_text};
use serde::Deserialize;
use serde_json::json;

/// `maxResults` maximum of `/places/discover`.
pub const MAX_LIMIT: u8 = 100;
/// Radius maximum of a circle filter, in meters.
const MAX_RADIUS_M: f64 = 1_000_000.0;
const DISCOVER: &str = "/maps/orbis/places/discover";
/// The whole of each result is wanted.
const ATTRIBUTES: &str = "results";

#[derive(Debug, Deserialize)]
struct RawResults {
    #[serde(default)]
    results: Vec<RawResult>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawResult {
    title: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    position: Option<RawPoint>,
    subtitles: Vec<String>,
    address: RawAddress,
    poi_types: Vec<RawNamed>,
    poi_brands: Vec<RawNamed>,
    contacts: Vec<RawContact>,
    opening_hours: Vec<RawDay>,
}

/// A GeoJSON point: longitude, then latitude.
#[derive(Debug, Deserialize)]
struct RawPoint {
    #[serde(default)]
    coordinates: Vec<f64>,
}

impl RawPoint {
    fn position(&self) -> Option<LatLon> {
        let (lon, lat) = (*self.coordinates.first()?, *self.coordinates.get(1)?);
        ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some(LatLon { lat, lon })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawAddress {
    country: Option<String>,
    country_code_iso2: Option<String>,
    country_subdivision: Option<String>,
    country_subdivision_code_iso: Option<String>,
    country_secondary_subdivision: Option<String>,
    municipality: Option<String>,
    municipality_subdivision: Option<String>,
    neighborhood: Option<String>,
    postal_code: Option<String>,
    street: Option<String>,
    house_number: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawNamed {
    name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawContact {
    phones: Vec<String>,
    websites: Vec<String>,
}

/// The opening times of one date.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawDay {
    /// `2026-12-17`.
    date: Option<String>,
    time_ranges: Vec<RawRange>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawRange {
    /// `09:00`.
    start: Option<String>,
    end: Option<String>,
}

fn clean(value: Option<String>) -> Option<String> {
    value.map(|v| plain_text(&v)).filter(|v| !v.is_empty())
}

/// The kind of result, in the words used for every service.
fn feature_type(kind: Option<&str>) -> String {
    match kind.unwrap_or_default() {
        "poi" => "poi",
        "address" => "address",
        "street" => "street",
        "area" => "place",
        other => return plain_text(other),
    }
    .to_owned()
}

fn context(address: &RawAddress, street_address: Option<String>) -> AddressContext {
    AddressContext {
        address: street_address,
        address_number: clean(address.house_number.clone()),
        street: clean(address.street.clone()),
        neighborhood: clean(address.neighborhood.clone()).or_else(|| clean(address.municipality_subdivision.clone())),
        locality: None,
        place: clean(address.municipality.clone()),
        district: clean(address.country_secondary_subdivision.clone()),
        region: clean(address.country_subdivision.clone()),
        // `FR-NAQ` → `NAQ`.
        region_code: clean(address.country_subdivision_code_iso.clone())
            .map(|code| code.rsplit('-').next().unwrap_or(&code).to_owned()),
        postcode: clean(address.postal_code.clone()),
        country: clean(address.country.clone()),
        country_code: clean(address.country_code_iso2.clone()).map(|c| c.to_uppercase()),
    }
}

/// `09:30` → (9, 30).
fn time_of_day(text: &str) -> Option<(u8, u8)> {
    let (hour, minute) = text.split_once(':')?;
    let (hour, minute): (u8, u8) = (hour.parse().ok()?, minute.get(0..2)?.parse().ok()?);
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// Weekly opening hours from the times of the coming days.
fn opening_hours(days: &[RawDay]) -> Option<OpeningHours> {
    let mut periods = Vec::new();
    let mut seen = [false; 7];
    for day in days {
        let Some(date) = day.date.as_deref().and_then(|d| d.parse::<jiff::civil::Date>().ok()) else { continue };
        let weekday = date.weekday().to_sunday_zero_offset() as u8;
        // A week at most: a later date of the same weekday repeats it.
        if std::mem::replace(&mut seen[usize::from(weekday)], true) {
            continue;
        }
        for range in &day.time_ranges {
            let (Some(open), Some(close)) =
                (range.start.as_deref().and_then(time_of_day), range.end.as_deref().and_then(time_of_day))
            else {
                continue;
            };
            let next_day = close <= open;
            periods.push(OpenPeriod {
                open: DayTime { day: weekday, hour: open.0, minute: open.1 },
                close: Some(DayTime { day: (weekday + u8::from(next_day)) % 7, hour: close.0, minute: close.1 }),
            });
        }
    }
    (!periods.is_empty()).then_some(OpeningHours { periods })
}

fn place(result: RawResult) -> Option<Place> {
    let position = result.position.as_ref()?.position()?;
    let name = clean(result.title.clone())?;
    let feature_type = feature_type(result.kind.as_deref());
    let rest: Vec<String> = result.subtitles.iter().filter_map(|s| clean(Some(s.clone()))).collect();
    // A place's subtitles are its address; an address's title is its
    // first line.
    let full_address = match (feature_type.as_str(), rest.is_empty()) {
        ("poi", true) => None,
        ("poi", false) => Some(rest.join(", ")),
        (_, true) => Some(name.clone()),
        (_, false) => Some(format!("{name}, {}", rest.join(", "))),
    };
    let contact = result.contacts.first();
    let street_address = (feature_type == "address").then(|| name.clone());
    let metadata = PlaceMetadata {
        phone: contact.and_then(|c| c.phones.iter().find_map(|p| clean(Some(p.clone())))),
        website: contact.and_then(|c| c.websites.iter().find_map(|w| clean(Some(w.clone())))),
        open_hours: opening_hours(&result.opening_hours),
        ..PlaceMetadata::default()
    };
    Some(Place {
        name,
        feature_type,
        full_address,
        place_formatted: None,
        position,
        categories: result.poi_types.iter().filter_map(|t| clean(t.name.clone())).collect(),
        brand: result.poi_brands.iter().filter_map(|b| clean(b.name.clone())).collect(),
        context: context(&result.address, street_address),
        metadata,
    })
}

fn point(p: LatLon) -> serde_json::Value {
    json!({ "type": "point", "coordinates": [p.lon, p.lat] })
}

fn text_of(text: &str) -> Result<String, ApiError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::InvalidRequest("the search text is empty".into()));
    }
    Ok(text.chars().take(crate::api::search::MAX_QUERY_CHARS).collect())
}

async fn discover_request(
    client: &TomTomClient,
    body: serde_json::Value,
    language: &str,
) -> Result<Vec<Place>, ApiError> {
    let request =
        Request { path: DISCOVER, version: 3, query: &[], language: Some(language), attributes: Some(ATTRIBUTES) };
    let raw: RawResults = client.post_json(&request, &body).await?;
    Ok(raw.results.into_iter().filter_map(place).collect())
}

/// Free-text search for addresses, streets, places and points of interest,
/// preferring results near `proximity`.
pub async fn discover(client: &TomTomClient, text: &str, params: &SearchParams<'_>) -> Result<Vec<Place>, ApiError> {
    let mut body = json!({ "query": text_of(text)?, "maxResults": params.limit.clamp(1, MAX_LIMIT) });
    if let Some(p) = params.proximity {
        // The origin only measures distances; the preference ranks.
        body["origin"] = point(p);
        body["preferences"] = json!({ "geometry": point(p) });
    }
    if let Some([west, south, east, north]) = params.bbox {
        body["filters"] = json!({ "geometry": { "type": "rectangle", "bbox": [west, south, east, north] } });
    }
    discover_request(client, body, params.language).await
}

/// Points of interest inside a circle: with this name, of this type (an id
/// such as `pharmacy`), or both.
pub async fn discover_around(
    client: &TomTomClient,
    text: Option<&str>,
    poi_type: Option<&str>,
    center: LatLon,
    radius_m: f64,
    limit: u8,
    language: &str,
) -> Result<Vec<Place>, ApiError> {
    let mut filters = json!({
        "types": ["poi"],
        "geometry": {
            "type": "circle",
            "center": [center.lon, center.lat],
            "radiusInMeters": radius_m.clamp(1.0, MAX_RADIUS_M).round(),
        },
    });
    if let Some(id) = poi_type {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(ApiError::InvalidRequest(format!("invalid TomTom place type {id:?}")));
        }
        filters["poiTypes"] = json!([id]);
    }
    let mut body = json!({ "maxResults": limit.clamp(1, MAX_LIMIT), "origin": point(center), "filters": filters });
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => body["query"] = json!(text_of(text)?),
        None if poi_type.is_none() => {
            return Err(ApiError::InvalidRequest("enter a name or choose a category".into()));
        }
        None => {}
    }
    discover_request(client, body, language).await
}

/// Reverse geocodes `point`: the nearest address, else the street or the
/// area there.
pub async fn reverse(client: &TomTomClient, point: LatLon, language: &str) -> Result<ReverseGeocode, ApiError> {
    let query = [("position", format!("{:.6},{:.6}", point.lon, point.lat))];
    let request = Request {
        path: "/maps/orbis/places/reverseGeocode",
        version: 2,
        query: &query,
        language: Some(language),
        attributes: Some(ATTRIBUTES),
    };
    let raw: RawResults = client.get_json(&request).await?;
    let features = raw
        .results
        .into_iter()
        .filter_map(|result| {
            let position = result.position.as_ref()?.position()?;
            let title = clean(result.title.clone())?;
            let feature_type = feature_type(result.kind.as_deref());
            // `9 Place de la Bourse, 33000 Bordeaux`: the street address
            // comes first.
            let street_address =
                (feature_type == "address").then(|| title.split(", ").next().unwrap_or(&title).to_owned());
            let context = context(&result.address, street_address.clone());
            let full_address = match &context.country {
                Some(country) if !title.ends_with(country.as_str()) => format!("{title}, {country}"),
                _ => title.clone(),
            };
            Some(GeocodeFeature {
                name: street_address.unwrap_or(title),
                feature_type,
                full_address: Some(full_address),
                position,
                accuracy: None,
                context,
            })
        })
        .collect();
    Ok(ReverseGeocode { features })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like TomTom's answers; the content is made up.
    const RESULTS: &str = r#"{"results": [
      {"id": "a1", "title": "Pharmacie de l'Exemple",
       "poiTypes": [{"id": "pharmacy", "name": "Pharmacie", "groupId": "healthcare", "role": "preferred"}],
       "position": {"coordinates": [-0.5712, 44.8401], "type": "Point"},
       "subtitles": ["1 Place de l'Essai", "33000 Bordeaux"], "distanceInMeters": 105,
       "address": {"country": "France", "countryCodeIso2": "FR", "countrySubdivision": "Nouvelle-Aquitaine",
                   "countrySubdivisionCodeIso": "FR-NAQ", "countrySecondarySubdivision": "Gironde",
                   "municipality": "Bordeaux", "neighborhood": "Centre Ville", "postalCode": "33000",
                   "street": "Place de l'Essai", "houseNumber": "1"},
       "poiBrands": [{"id": "EXEMPLE", "name": "Exemple Santé"}],
       "contacts": [{"type": "default", "phones": ["+33 5 00 00 00 00"], "websites": ["https://pharmacie.example"]}],
       "timeZones": [{"ianaId": "Europe/Paris", "currentUTCOffsetSeconds": 3600}],
       "openingHours": [
         {"date": "2026-12-17", "timeRanges": [{"start": "09:00", "end": "12:30", "utcOffsetSeconds": 3600},
                                                {"start": "14:00", "end": "19:00", "utcOffsetSeconds": 3600}]},
         {"date": "2026-12-18", "timeRanges": [{"start": "20:00", "end": "02:00", "utcOffsetSeconds": 3600}]},
         {"date": "2026-12-24", "timeRanges": [{"start": "10:00", "end": "11:00", "utcOffsetSeconds": 3600}]}],
       "type": "poi"},
      {"id": "b2", "title": "12 Cours de l'Essai", "position": {"coordinates": [-0.5757, 44.8419], "type": "Point"},
       "subtitles": ["33000 Bordeaux"],
       "address": {"country": "France", "countryCodeIso2": "fr", "municipality": "Bordeaux", "postalCode": "33000",
                   "street": "Cours de l'Essai", "houseNumber": "12"}, "type": "address"},
      {"id": "c3", "title": "Sans position", "type": "poi"}
    ]}"#;

    #[test]
    fn converts_places() {
        let raw: RawResults = serde_json::from_str(RESULTS).unwrap();
        let places: Vec<Place> = raw.results.into_iter().filter_map(place).collect();
        assert_eq!(places.len(), 2, "a result without a position is dropped");
        let pharmacy = &places[0];
        assert_eq!((pharmacy.name.as_str(), pharmacy.feature_type.as_str()), ("Pharmacie de l'Exemple", "poi"));
        assert_eq!(pharmacy.address_line(), Some("1 Place de l'Essai, 33000 Bordeaux"));
        assert_eq!(pharmacy.position, LatLon { lat: 44.8401, lon: -0.5712 });
        assert_eq!(
            (pharmacy.categories.as_slice(), pharmacy.brand.as_slice()),
            (&["Pharmacie".to_owned()][..], &["Exemple Santé".to_owned()][..])
        );
        let c = &pharmacy.context;
        assert_eq!(
            (c.region_code.as_deref(), c.district.as_deref(), c.city()),
            (Some("NAQ"), Some("Gironde"), Some("Bordeaux"))
        );
        assert_eq!(pharmacy.metadata.phone.as_deref(), Some("+33 5 00 00 00 00"));
        assert_eq!(pharmacy.metadata.website.as_deref(), Some("https://pharmacie.example"));
        // 2026-12-17 is a Thursday; the Friday evening runs past midnight;
        // the second Thursday repeats the first.
        let week = pharmacy.metadata.open_hours.as_ref().unwrap().weekly();
        assert_eq!(week[3], ("Thu", "09:00–12:30, 14:00–19:00".to_owned()));
        assert_eq!(week[4], ("Fri", "20:00–02:00 (+1)".to_owned()));
        assert_eq!(week[0], ("Mon", "Closed".to_owned()));
        let address = &places[1];
        assert_eq!(address.feature_type, "address");
        assert_eq!(address.address_line(), Some("12 Cours de l'Essai, 33000 Bordeaux"));
        assert_eq!(address.context.address.as_deref(), Some("12 Cours de l'Essai"));
        assert_eq!(address.context.country_code.as_deref(), Some("FR"));
    }

    #[test]
    fn small_parts() {
        assert_eq!(
            (time_of_day("09:05"), time_of_day("23:59:59"), time_of_day("24:00"), time_of_day("9h")),
            (Some((9, 5)), Some((23, 59)), None, None)
        );
        assert_eq!(point(LatLon { lat: 1.5, lon: 2.5 }), json!({"type": "point", "coordinates": [2.5, 1.5]}));
        assert_eq!(
            (feature_type(Some("area")), feature_type(Some("intersection")), feature_type(None)),
            ("place".to_owned(), "intersection".to_owned(), String::new())
        );
        assert!(opening_hours(&[RawDay { date: Some("not a date".into()), time_ranges: vec![] }]).is_none());
        assert!(text_of("  ").is_err());
    }
}

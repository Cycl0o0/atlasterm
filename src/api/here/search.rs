// SPDX-License-Identifier: AGPL-3.0-only
//! HERE Geocoding and Search API v7: free-text search (`/discover`),
//! businesses of a category around a point (`/browse`) and reverse
//! geocoding (`/revgeocode`).

use super::{HereClient, Host, language, lat_lng};
use crate::api::geocoding::{AddressContext, GeocodeFeature, ReverseGeocode};
use crate::api::mapbox::ApiError;
use crate::api::search::{DayTime, OpenPeriod, OpeningHours, Place, PlaceMetadata, SearchParams};
use crate::utils::{LatLon, countries, plain_text};
use serde::Deserialize;

/// `limit` maximum of `/discover` and `/browse`.
pub const MAX_LIMIT: u8 = 100;
/// Radius maximum of a circle, in meters.
const MAX_RADIUS_M: f64 = 250_000.0;

#[derive(Debug, Deserialize)]
struct RawItems {
    #[serde(default)]
    items: Vec<RawItem>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawItem {
    title: Option<String>,
    result_type: Option<String>,
    locality_type: Option<String>,
    administrative_area_type: Option<String>,
    house_number_type: Option<String>,
    address: RawAddress,
    position: Option<RawPosition>,
    categories: Vec<RawNamed>,
    chains: Vec<RawNamed>,
    food_types: Vec<RawNamed>,
    contacts: Vec<RawContacts>,
    opening_hours: Vec<RawHours>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawAddress {
    label: Option<String>,
    country_code: Option<String>,
    country_name: Option<String>,
    state_code: Option<String>,
    state: Option<String>,
    county: Option<String>,
    city: Option<String>,
    district: Option<String>,
    subdistrict: Option<String>,
    street: Option<String>,
    postal_code: Option<String>,
    house_number: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
struct RawPosition {
    lat: f64,
    lng: f64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawNamed {
    name: Option<String>,
    primary: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawContacts {
    phone: Vec<RawValue>,
    mobile: Vec<RawValue>,
    www: Vec<RawValue>,
    email: Vec<RawValue>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawValue {
    value: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawHours {
    structured: Vec<RawOpening>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawOpening {
    /// `T073000`: the time of day the place opens.
    start: Option<String>,
    /// `PT18H30M`: for how long.
    duration: Option<String>,
    /// `FREQ:DAILY;BYDAY:MO,TU,WE`: on which days.
    recurrence: Option<String>,
}

fn clean(value: Option<String>) -> Option<String> {
    value.map(|v| plain_text(&v)).filter(|v| !v.is_empty())
}

fn first(values: &[RawValue]) -> Option<String> {
    values.iter().find_map(|v| clean(v.value.clone()))
}

/// The kind of result, in the words used for every service.
fn feature_type(item: &RawItem) -> String {
    let detail = |d: &Option<String>| d.as_deref().unwrap_or_default().to_owned();
    match item.result_type.as_deref().unwrap_or_default() {
        "place" => "poi".into(),
        "houseNumber" | "addressBlock" => "address".into(),
        "street" => "street".into(),
        "postalCodePoint" => "postcode".into(),
        "locality" => match detail(&item.locality_type).as_str() {
            "postalCode" => "postcode".into(),
            "district" | "subdistrict" => "neighborhood".into(),
            _ => "place".into(),
        },
        "administrativeArea" => match detail(&item.administrative_area_type).as_str() {
            "country" => "country".into(),
            "county" => "district".into(),
            _ => "region".into(),
        },
        other => plain_text(other),
    }
}

fn context(address: &RawAddress, street_address: Option<String>) -> AddressContext {
    AddressContext {
        address: street_address,
        address_number: clean(address.house_number.clone()),
        street: clean(address.street.clone()),
        neighborhood: clean(address.district.clone()).or_else(|| clean(address.subdistrict.clone())),
        locality: None,
        place: clean(address.city.clone()),
        district: clean(address.county.clone()),
        region: clean(address.state.clone()),
        region_code: clean(address.state_code.clone()),
        postcode: clean(address.postal_code.clone()),
        country: clean(address.country_name.clone()),
        // Two letters, as the other services write them.
        country_code: clean(address.country_code.clone())
            .map(|code| countries::alpha2(&code).map(str::to_owned).unwrap_or(code)),
    }
}

/// `T073000` → (7, 30).
fn time_of_day(start: &str) -> Option<(u32, u32)> {
    let digits = start.strip_prefix('T')?;
    let hour: u32 = digits.get(0..2)?.parse().ok()?;
    let minute: u32 = digits.get(2..4)?.parse().ok()?;
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// `PT18H30M` → 1110 minutes.
fn minutes(duration: &str) -> Option<u32> {
    let mut rest = duration.strip_prefix("PT")?;
    let mut total = 0u32;
    for (unit, factor) in [('H', 60), ('M', 1)] {
        if let Some((number, tail)) = rest.split_once(unit) {
            total = total.checked_add(number.parse::<u32>().ok()?.checked_mul(factor)?)?;
            rest = tail;
        }
    }
    (rest.is_empty() || rest.ends_with('S')).then_some(total).filter(|t| *t > 0 && *t <= 7 * 24 * 60)
}

/// The days of `FREQ:DAILY;BYDAY:MO,TU` (0 = Sunday); every day without a
/// `BYDAY` part.
fn days(recurrence: &str) -> Vec<u8> {
    const NAMES: [&str; 7] = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"];
    match recurrence.split(';').find_map(|part| part.trim().strip_prefix("BYDAY:")) {
        Some(list) => {
            list.split(',').filter_map(|d| NAMES.iter().position(|n| *n == d.trim()).map(|i| i as u8)).collect()
        }
        None => (0..7).collect(),
    }
}

/// Weekly opening hours from HERE's recurring periods.
fn opening_hours(hours: &[RawHours]) -> Option<OpeningHours> {
    // The first entry is the place's own; others belong to one of its
    // activities.
    let structured = &hours.first()?.structured;
    let mut periods = Vec::new();
    let mut around_the_clock = 0;
    for opening in structured {
        let (Some((hour, minute)), Some(length)) =
            (opening.start.as_deref().and_then(time_of_day), opening.duration.as_deref().and_then(minutes))
        else {
            continue;
        };
        let days = days(opening.recurrence.as_deref().unwrap_or_default());
        if hour == 0 && minute == 0 && length >= 24 * 60 && days.len() == 7 {
            around_the_clock += 1;
        }
        let end = hour * 60 + minute + length;
        for day in days {
            periods.push(OpenPeriod {
                open: DayTime { day, hour: hour as u8, minute: minute as u8 },
                close: Some(DayTime {
                    day: ((u32::from(day) + end / (24 * 60)) % 7) as u8,
                    hour: (end / 60 % 24) as u8,
                    minute: (end % 60) as u8,
                }),
            });
        }
    }
    if around_the_clock > 0 && around_the_clock == structured.len() {
        // Open every day, all day: one period that never closes.
        return Some(OpeningHours {
            periods: vec![OpenPeriod { open: DayTime { day: 0, hour: 0, minute: 0 }, close: None }],
        });
    }
    (!periods.is_empty()).then_some(OpeningHours { periods })
}

fn place(item: RawItem) -> Option<Place> {
    let position = item.position?;
    if !(-90.0..=90.0).contains(&position.lat) || !(-180.0..=180.0).contains(&position.lng) {
        return None;
    }
    let name = clean(item.title.clone())?;
    let feature_type = feature_type(&item);
    let label = clean(item.address.label.clone());
    // The label of a place starts with its name.
    let full_address = label.map(|l| match l.strip_prefix(&format!("{name}, ")) {
        Some(rest) if feature_type == "poi" => rest.to_owned(),
        _ => l,
    });
    let mut categories: Vec<(bool, String)> =
        item.categories.iter().filter_map(|c| clean(c.name.clone()).map(|n| (c.primary, n))).collect();
    categories.sort_by_key(|(primary, _)| !*primary);
    let contacts = item.contacts.first();
    let cuisines: Vec<String> = item.food_types.iter().filter_map(|f| clean(f.name.clone())).collect();
    let metadata = PlaceMetadata {
        phone: contacts.and_then(|c| first(&c.phone).or_else(|| first(&c.mobile))),
        website: contacts.and_then(|c| first(&c.www)),
        email: contacts.and_then(|c| first(&c.email)),
        open_hours: opening_hours(&item.opening_hours),
        other: if cuisines.is_empty() { Vec::new() } else { vec![("Cuisine".to_owned(), cuisines.join(", "))] },
        ..PlaceMetadata::default()
    };
    Some(Place {
        name,
        feature_type,
        full_address,
        place_formatted: None,
        position: LatLon { lat: position.lat, lon: position.lng },
        categories: categories.into_iter().map(|(_, n)| n).collect(),
        brand: item.chains.iter().filter_map(|c| clean(c.name.clone())).collect(),
        context: context(&item.address, None),
        metadata,
    })
}

fn text_of(text: &str) -> Result<String, ApiError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::InvalidRequest("the search text is empty".into()));
    }
    Ok(text.chars().take(crate::api::search::MAX_QUERY_CHARS).collect())
}

fn circle(center: LatLon, radius_m: f64) -> String {
    format!("circle:{};r={:.0}", lat_lng(center), radius_m.clamp(1.0, MAX_RADIUS_M))
}

/// Free-text search for addresses, places and points of interest: near
/// `proximity`, inside `bbox`, or anywhere.
pub async fn discover(client: &HereClient, text: &str, params: &SearchParams<'_>) -> Result<Vec<Place>, ApiError> {
    let mut query = vec![
        ("q", text_of(text)?),
        ("lang", language(params.language)),
        ("limit", params.limit.clamp(1, MAX_LIMIT).to_string()),
    ];
    // One of a position and an area is required, and only one is allowed.
    match (params.bbox, params.proximity) {
        (Some([west, south, east, north]), _) => {
            query.push(("in", format!("bbox:{west:.6},{south:.6},{east:.6},{north:.6}")));
        }
        (None, Some(p)) => query.push(("at", lat_lng(p))),
        (None, None) => query.push(("in", "bbox:-180,-85,180,85".to_owned())),
    }
    let raw: RawItems = client.get_json(Host::Discover, "/v1/discover", &query).await?;
    Ok(raw.items.into_iter().filter_map(place).collect())
}

/// Free-text search inside a circle.
pub async fn discover_around(
    client: &HereClient,
    text: &str,
    center: LatLon,
    radius_m: f64,
    limit: u8,
    lang: &str,
) -> Result<Vec<Place>, ApiError> {
    let query = [
        ("q", text_of(text)?),
        ("in", circle(center, radius_m)),
        ("lang", language(lang)),
        ("limit", limit.clamp(1, MAX_LIMIT).to_string()),
    ];
    let raw: RawItems = client.get_json(Host::Discover, "/v1/discover", &query).await?;
    Ok(raw.items.into_iter().filter_map(place).collect())
}

/// Places of a category (an id of HERE's category system, such as
/// `100-1000`) inside a circle, nearest first.
pub async fn browse(
    client: &HereClient,
    category_id: &str,
    center: LatLon,
    radius_m: f64,
    limit: u8,
    lang: &str,
) -> Result<Vec<Place>, ApiError> {
    if category_id.is_empty() || !category_id.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return Err(ApiError::InvalidRequest(format!("invalid HERE category id {category_id:?}")));
    }
    let query = [
        ("at", lat_lng(center)),
        ("in", circle(center, radius_m)),
        ("categories", category_id.to_owned()),
        ("lang", language(lang)),
        ("limit", limit.clamp(1, MAX_LIMIT).to_string()),
    ];
    let raw: RawItems = client.get_json(Host::Browse, "/v1/browse", &query).await?;
    Ok(raw.items.into_iter().filter_map(place).collect())
}

/// The places within `radius_m` of `point`, nearest first, with their
/// distance in meters.
pub async fn nearby(
    client: &HereClient,
    point: LatLon,
    radius_m: f64,
    lang: &str,
) -> Result<Vec<(Place, f64)>, ApiError> {
    let query =
        [("at", lat_lng(point)), ("in", circle(point, radius_m)), ("lang", language(lang)), ("limit", "20".to_owned())];
    let raw: RawItems = client.get_json(Host::Browse, "/v1/browse", &query).await?;
    let mut places: Vec<(Place, f64)> = raw
        .items
        .into_iter()
        .filter_map(place)
        .map(|p| {
            let distance = crate::utils::geodesy::distance_m(point, p.position);
            (p, distance)
        })
        .collect();
    places.sort_by(|a, b| a.1.total_cmp(&b.1));
    Ok(places)
}

/// Reverse geocodes `point`: the nearest address, or what there is (a
/// street, a district…).
pub async fn reverse(client: &HereClient, point: LatLon, lang: &str) -> Result<ReverseGeocode, ApiError> {
    let query = [("at", lat_lng(point)), ("lang", language(lang)), ("limit", "1".to_owned())];
    let raw: RawItems = client.get_json(Host::ReverseGeocode, "/v1/revgeocode", &query).await?;
    let features = raw
        .items
        .into_iter()
        .filter_map(|item| {
            let position = item.position?;
            let feature_type = feature_type(&item);
            let label = clean(item.address.label.clone());
            // The street address is the first part of the label, in the
            // order of the country (`9 Place de la Bourse`, `Hauptstraße 5`).
            let street_address = (feature_type == "address")
                .then(|| label.as_deref().and_then(|l| l.split(", ").next()).map(str::to_owned))
                .flatten();
            let accuracy = match item.house_number_type.as_deref() {
                Some("PA") => Some("point address".to_owned()),
                Some("interpolated") => Some("interpolated".to_owned()),
                _ => None,
            };
            Some(GeocodeFeature {
                name: street_address.clone().or_else(|| clean(item.title.clone())).or_else(|| label.clone())?,
                feature_type,
                full_address: label,
                position: LatLon { lat: position.lat, lon: position.lng },
                accuracy,
                context: context(&item.address, street_address),
            })
        })
        .collect();
    Ok(ReverseGeocode { features })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like HERE's answers; the content is made up.
    const ITEMS: &str = r#"{"items": [
      {"title": "Café des Exemples", "id": "here:pds:place:x", "language": "fr", "resultType": "place",
       "address": {"label": "Café des Exemples, 1 Place de l'Essai, 33000 Bordeaux, France", "countryCode": "FRA",
                   "countryName": "France", "stateCode": "NAQ", "state": "Nouvelle-Aquitaine", "county": "Gironde",
                   "city": "Bordeaux", "district": "Centre", "street": "Place de l'Essai", "postalCode": "33000",
                   "houseNumber": "1"},
       "position": {"lat": 44.8401, "lng": -0.5712}, "access": [{"lat": 44.8402, "lng": -0.5713}], "distance": 50,
       "categories": [{"id": "100-1100-0010", "name": "Café"}, {"id": "100-1000-0000", "name": "Restaurant", "primary": true}],
       "chains": [{"id": "1", "name": "Exemples & Cie"}],
       "foodTypes": [{"id": "301-000", "name": "Française", "primary": true}],
       "contacts": [{"phone": [{"value": "+33500000000"}], "mobile": [{"value": "+33600000000"}],
                     "www": [{"value": "https://cafe.example"}], "email": [{"value": "bonjour@cafe.example"}]}],
       "openingHours": [
         {"text": ["lun.-dim.: 00:00 - 02:00, 07:30 - 24:00"], "isOpen": true,
          "structured": [{"start": "T073000", "duration": "PT18H30M", "recurrence": "FREQ:DAILY;BYDAY:MO,TU,WE,TH,FR,SA,SU"}]},
         {"categories": [{"id": "200-2000-0011"}], "text": ["mar.: 10:00 - 18:00"], "isOpen": false,
          "structured": [{"start": "T100000", "duration": "PT08H00M", "recurrence": "FREQ:DAILY;BYDAY:TU"}]}]},
      {"title": "Rue de l'Essai, 33000 Bordeaux, France", "resultType": "street",
       "address": {"label": "Rue de l'Essai, 33000 Bordeaux, France", "countryCode": "FRA", "city": "Bordeaux"},
       "position": {"lat": 44.84, "lng": -0.57}},
      {"title": "Bordeaux, Nouvelle-Aquitaine, France", "resultType": "locality", "localityType": "city",
       "address": {"label": "Bordeaux, Nouvelle-Aquitaine, France"}, "position": {"lat": 44.8378, "lng": -0.5792}},
      {"title": "Sans position", "resultType": "place", "address": {}}
    ]}"#;

    #[test]
    fn converts_places() {
        let raw: RawItems = serde_json::from_str(ITEMS).unwrap();
        let places: Vec<Place> = raw.items.into_iter().filter_map(place).collect();
        assert_eq!(places.len(), 3, "an item without a position is dropped");
        let cafe = &places[0];
        assert_eq!((cafe.name.as_str(), cafe.feature_type.as_str()), ("Café des Exemples", "poi"));
        // The name is not repeated in the address.
        assert_eq!(cafe.address_line(), Some("1 Place de l'Essai, 33000 Bordeaux, France"));
        assert_eq!(cafe.position, LatLon { lat: 44.8401, lon: -0.5712 });
        assert_eq!(cafe.categories, ["Restaurant", "Café"], "the main category first");
        assert_eq!(cafe.brand, ["Exemples & Cie"]);
        assert_eq!(cafe.context.country_code.as_deref(), Some("FR"));
        assert_eq!(
            (cafe.context.place.as_deref(), cafe.context.district.as_deref(), cafe.context.region_code.as_deref()),
            (Some("Bordeaux"), Some("Gironde"), Some("NAQ"))
        );
        let m = &cafe.metadata;
        assert_eq!(m.phone.as_deref(), Some("+33500000000"));
        assert_eq!(m.website.as_deref(), Some("https://cafe.example"));
        assert_eq!(m.email.as_deref(), Some("bonjour@cafe.example"));
        assert_eq!(m.rating, None, "HERE gives no ratings");
        assert_eq!(m.other, [("Cuisine".to_owned(), "Française".to_owned())]);
        // Open from 07:30 to 02:00 the next day, every day: the first entry only.
        let week = m.open_hours.as_ref().unwrap().weekly();
        assert_eq!(week.len(), 7);
        assert!(week.iter().all(|(_, text)| text == "07:30–02:00 (+1)"), "{week:?}");
        assert_eq!((places[1].feature_type.as_str(), places[2].feature_type.as_str()), ("street", "place"));
        assert_eq!(places[1].address_line(), Some("Rue de l'Essai, 33000 Bordeaux, France"));
    }

    #[test]
    fn reads_opening_hours() {
        let hours = |json: &str| opening_hours(&[serde_json::from_str::<RawHours>(json).unwrap()]);
        let week = hours(
            r#"{"structured": [
              {"start": "T090000", "duration": "PT06H30M", "recurrence": "FREQ:DAILY;BYDAY:MO"},
              {"start": "T090000", "duration": "PT09H00M", "recurrence": "FREQ:DAILY;BYDAY:TU,WE,TH,FR,SA"}]}"#,
        )
        .unwrap()
        .weekly();
        assert_eq!(week[0], ("Mon", "09:00–15:30".to_owned()));
        assert_eq!(week[1], ("Tue", "09:00–18:00".to_owned()));
        assert_eq!(week[6], ("Sun", "Closed".to_owned()));
        // Around the clock, every day.
        let always =
            hours(r#"{"structured": [{"start": "T000000", "duration": "PT24H00M", "recurrence": "FREQ:DAILY"}]}"#);
        assert!(always.unwrap().weekly().iter().all(|(_, t)| t == "Open 24 hours"));
        // Around the clock on some days only.
        let some = hours(
            r#"{"structured": [{"start": "T000000", "duration": "PT24H00M", "recurrence": "FREQ:DAILY;BYDAY:MO,SU"}]}"#,
        )
        .unwrap()
        .weekly();
        assert_eq!((some[0].1.as_str(), some[1].1.as_str()), ("00:00–00:00 (+1)", "Closed"));
        // Nothing usable.
        assert!(hours(r#"{"structured": [{"start": "0900", "duration": "PT1H"}]}"#).is_none());
        assert!(opening_hours(&[]).is_none());
        assert_eq!((time_of_day("T235900"), time_of_day("T240000"), time_of_day("T12")), (Some((23, 59)), None, None));
        assert_eq!(
            (minutes("PT08H00M"), minutes("PT45M"), minutes("PT2H"), minutes("P1D")),
            (Some(480), Some(45), Some(120), None)
        );
        assert_eq!(days("FREQ:DAILY;BYDAY:SU,WE"), [0, 3]);
    }

    #[test]
    fn reverse_results_and_types() {
        let item: RawItem = serde_json::from_str(
            r#"{"title": "9 Place de l'Essai, 33000 Bordeaux, France", "resultType": "houseNumber", "houseNumberType": "PA",
                "address": {"label": "9 Place de l'Essai, 33000 Bordeaux, France", "countryCode": "FRA", "countryName": "France",
                            "city": "Bordeaux", "district": "Centre", "street": "Place de l'Essai", "postalCode": "33000",
                            "houseNumber": "9"},
                "position": {"lat": 44.84, "lng": -0.57}}"#,
        )
        .unwrap();
        assert_eq!(feature_type(&item), "address");
        let c = context(&item.address, Some("9 Place de l'Essai".into()));
        assert_eq!((c.address.as_deref(), c.address_number.as_deref()), (Some("9 Place de l'Essai"), Some("9")));
        assert_eq!((c.neighborhood.as_deref(), c.city()), (Some("Centre"), Some("Bordeaux")));
        let kind = |result: &str, key: &str, value: &str| {
            feature_type(
                &serde_json::from_str(&format!(r#"{{"resultType": "{result}", "{key}": "{value}"}}"#)).unwrap(),
            )
        };
        assert_eq!(kind("locality", "localityType", "postalCode"), "postcode");
        assert_eq!(kind("locality", "localityType", "district"), "neighborhood");
        assert_eq!(kind("administrativeArea", "administrativeAreaType", "country"), "country");
        assert_eq!(kind("administrativeArea", "administrativeAreaType", "state"), "region");
        assert_eq!(kind("administrativeArea", "administrativeAreaType", "county"), "district");
        assert_eq!(kind("intersection", "x", "y"), "intersection");
        assert_eq!(circle(LatLon { lat: 1.0, lon: 2.0 }, 1e9), "circle:1.000000,2.000000;r=250000");
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Search, businesses and reverse geocoding with the ArcGIS Geocoding
//! service (`findAddressCandidates`, `reverseGeocode`).
//!
//! The geocoder also finds places by name and by category, with their
//! address, telephone number and website in the same answer, which is why
//! it is used for businesses too. Results are asked for display only
//! (`forStorage` is left at its default), as Esri's terms require of
//! results that are not kept.

use crate::api::esri::{EsriClient, Host, lon_lat};
use crate::api::geocoding::{AddressContext, GeocodeFeature, ReverseGeocode};
use crate::api::mapbox::ApiError;
use crate::api::search::{Place, PlaceMetadata, SearchParams};
use crate::utils::countries::alpha2;
use crate::utils::{LatLon, geodesy, plain_text};
use serde::Deserialize;

/// Most candidates one request may return.
pub const MAX_LIMIT: u8 = 50;

const FIND: &str = "/arcgis/rest/services/World/GeocodeServer/findAddressCandidates";
const REVERSE: &str = "/arcgis/rest/services/World/GeocodeServer/reverseGeocode";

/// The fields asked of the geocoder (it gives a dozen by default and some
/// sixty on request).
const OUT_FIELDS: &str = "PlaceName,Place_addr,Addr_type,Type,Phone,URL,StAddr,AddNum,Nbrhd,District,City,Subregion,\
                          Region,RegionAbbr,Postal,Country,CntryName,ShortLabel,LongLabel";

#[derive(Debug, Deserialize)]
pub(crate) struct RawCandidates {
    #[serde(default)]
    candidates: Vec<RawCandidate>,
}

#[derive(Debug, Deserialize)]
struct RawCandidate {
    address: Option<String>,
    location: Option<RawPoint>,
    #[serde(default)]
    attributes: RawAttributes,
}

#[derive(Debug, Deserialize)]
struct RawPoint {
    x: f64,
    y: f64,
}

/// The attributes of a candidate, and the `address` object of a reverse
/// geocoding answer, which names some of them differently.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawAttributes {
    #[serde(rename = "PlaceName")]
    place_name: String,
    #[serde(rename = "Place_addr")]
    place_addr: String,
    #[serde(rename = "Addr_type")]
    addr_type: String,
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "Phone")]
    phone: String,
    #[serde(rename = "URL")]
    url: String,
    #[serde(rename = "StAddr", alias = "Address")]
    street_address: String,
    #[serde(rename = "AddNum")]
    number: String,
    #[serde(rename = "Nbrhd", alias = "Neighborhood")]
    neighborhood: String,
    #[serde(rename = "District")]
    district: String,
    #[serde(rename = "City")]
    city: String,
    #[serde(rename = "Subregion")]
    subregion: String,
    #[serde(rename = "Region")]
    region: String,
    #[serde(rename = "RegionAbbr")]
    region_code: String,
    #[serde(rename = "Postal")]
    postcode: String,
    #[serde(rename = "Country", alias = "CountryCode")]
    country_code: String,
    #[serde(rename = "CntryName")]
    country: String,
    #[serde(rename = "ShortLabel")]
    short_label: String,
    #[serde(rename = "LongLabel")]
    long_label: String,
    #[serde(rename = "Match_addr")]
    match_addr: String,
}

fn clean(value: &str) -> Option<String> {
    Some(plain_text(value)).filter(|v| !v.is_empty())
}

/// The kind of result, in the words shared by the services, from the
/// geocoder's `Addr_type` and, for localities, its `Type`.
fn feature_type(addr_type: &str, kind: &str) -> String {
    match addr_type {
        "POI" => "poi",
        "PointAddress" | "StreetAddress" | "StreetAddressExt" | "BuildingName" | "Subaddress" => "address",
        "StreetName" | "StreetMidBlock" | "StreetBetween" | "DistanceMarker" => "street",
        "StreetInt" => "intersection",
        "Postal" | "PostalExt" | "PostalLoc" => "postcode",
        "Locality" => match kind {
            "Country" => "country",
            "State or Province" | "Territory" => "region",
            "County" | "Metro Area" => "district",
            "Neighborhood" | "District" | "Block" | "Sector" => "neighborhood",
            _ => "place",
        },
        _ => "place",
    }
    .to_owned()
}

/// The street of a street address: the address without its number,
/// wherever the country writes it.
fn street_of(address: &str, number: &str) -> Option<String> {
    let address = address.trim();
    if address.is_empty() {
        return None;
    }
    let number = number.trim();
    let street = if number.is_empty() {
        address
    } else if let Some(rest) = address.strip_prefix(number).filter(|rest| rest.starts_with([' ', ','])) {
        rest.trim_start_matches([' ', ','])
    } else if let Some(rest) = address.strip_suffix(number).filter(|rest| rest.ends_with([' ', ','])) {
        rest.trim_end_matches([' ', ','])
    } else {
        address
    };
    clean(street)
}

fn context(a: &RawAttributes, with_address: bool) -> AddressContext {
    AddressContext {
        address: clean(&a.street_address).filter(|_| with_address),
        address_number: clean(&a.number),
        street: street_of(&a.street_address, &a.number),
        // The district of a city (an arrondissement of Paris) where Esri
        // has no smaller area.
        neighborhood: clean(&a.neighborhood).or_else(|| clean(&a.district)),
        locality: None,
        place: clean(&a.city),
        district: clean(&a.subregion),
        region: clean(&a.region),
        region_code: clean(&a.region_code),
        postcode: clean(&a.postcode),
        country: clean(&a.country),
        // The geocoder gives three letters (`FRA`).
        country_code: clean(&a.country_code).map(|code| alpha2(&code).map_or(code, str::to_owned)),
    }
}

/// `+(33)-(5)-56102030` as `+33 5 56102030`.
fn phone(raw: &str) -> Option<String> {
    let digits: String =
        raw.chars().filter(|c| !matches!(c, '(' | ')')).map(|c| if c == '-' { ' ' } else { c }).collect();
    clean(&digits)
}

/// A one-line address ending with the name of the country, which the
/// geocoder's own lines leave out or give as a code.
fn with_country(line: &str, a: &RawAttributes) -> Option<String> {
    let line = clean(line)?;
    let line = match clean(&a.country_code) {
        Some(code) => line.strip_suffix(&format!(", {code}")).map_or(line.clone(), str::to_owned),
        None => line,
    };
    Some(match clean(&a.country) {
        Some(country) if !line.ends_with(&country) => format!("{line}, {country}"),
        _ => line,
    })
}

fn place(candidate: RawCandidate) -> Option<Place> {
    let point = candidate.location?;
    let position = LatLon::new(point.y, point.x).ok()?;
    let a = candidate.attributes;
    let feature_type = feature_type(&a.addr_type, &a.kind);
    let poi = feature_type == "poi";
    let name = [a.place_name.as_str(), a.short_label.as_str(), candidate.address.as_deref().unwrap_or_default()]
        .into_iter()
        .find_map(clean)?;
    // Where a place is: its own address line, else the geocoder's label
    // (which starts with the name of a place: left out then).
    let line = if a.place_addr.trim().is_empty() { &a.long_label } else { &a.place_addr };
    let full_address = with_country(line, &a).map(|line| {
        line.strip_prefix(&format!("{name}, "))
            .filter(|_| poi && a.place_addr.trim().is_empty())
            .map_or(line.clone(), str::to_owned)
    });
    Some(Place {
        categories: clean(&a.kind).filter(|_| poi).into_iter().collect(),
        metadata: PlaceMetadata { phone: phone(&a.phone), website: clean(&a.url), ..PlaceMetadata::default() },
        context: context(&a, true),
        name,
        feature_type,
        full_address,
        place_formatted: None,
        position,
        brand: Vec::new(),
    })
}

fn text_of(text: &str) -> Result<String, ApiError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::InvalidRequest("the search text is empty".into()));
    }
    Ok(text.chars().take(crate::api::search::MAX_QUERY_CHARS).collect())
}

fn base_query(limit: u8, language: &str) -> Vec<(&'static str, String)> {
    vec![
        ("f", "json".to_owned()),
        ("outFields", OUT_FIELDS.to_owned()),
        ("maxLocations", limit.clamp(1, MAX_LIMIT).to_string()),
        ("langCode", language.trim().replace('_', "-")),
    ]
}

/// Free-text search for addresses, places and points of interest,
/// preferring results near `proximity`, or inside `bbox`.
pub async fn find(client: &EsriClient, text: &str, params: &SearchParams<'_>) -> Result<Vec<Place>, ApiError> {
    let mut query = base_query(params.limit, params.language);
    query.push(("SingleLine", text_of(text)?));
    if let Some(p) = params.proximity {
        query.push(("location", lon_lat(p)));
    }
    if let Some([west, south, east, north]) = params.bbox {
        query.push(("searchExtent", format!("{west:.6},{south:.6},{east:.6},{north:.6}")));
    }
    let raw: RawCandidates = client.get_json(Host::Geocode, FIND, &query).await?;
    Ok(raw.candidates.into_iter().filter_map(place).collect())
}

/// Points of interest around `center`: of a category (one of the
/// geocoder's category names, such as `Pharmacy`), with a name, or both.
/// The search is limited to the square around the circle; the caller keeps
/// what is inside the circle.
pub async fn find_around(
    client: &EsriClient,
    text: Option<&str>,
    category: Option<&str>,
    center: LatLon,
    radius_m: f64,
    language: &str,
) -> Result<Vec<Place>, ApiError> {
    let mut query = base_query(MAX_LIMIT, language);
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => query.push(("SingleLine", text_of(text)?)),
        None if category.is_none() => {
            return Err(ApiError::InvalidRequest("enter a name or choose a category".into()));
        }
        None => {}
    }
    // Without a category every kind of result is searched: only the points
    // of interest are wanted.
    let category = category.map(str::trim).filter(|c| !c.is_empty()).unwrap_or("POI");
    if category.chars().any(char::is_control) {
        return Err(ApiError::InvalidRequest(format!("invalid category {category:?}")));
    }
    query.push(("category", category.to_owned()));
    query.push(("location", lon_lat(center)));
    if let Some([west, south, east, north]) = geodesy::bbox_around(center, radius_m) {
        query.push(("searchExtent", format!("{west:.6},{south:.6},{east:.6},{north:.6}")));
    }
    let raw: RawCandidates = client.get_json(Host::Geocode, FIND, &query).await?;
    Ok(raw.candidates.into_iter().filter_map(place).filter(|p| p.feature_type == "poi").collect())
}

#[derive(Debug, Deserialize)]
struct RawReverse {
    address: Option<RawAttributes>,
    location: Option<RawPoint>,
}

/// Reverse geocodes `point`: the nearest address or place.
pub async fn reverse(client: &EsriClient, point: LatLon, language: &str) -> Result<ReverseGeocode, ApiError> {
    let query =
        [("f", "json".to_owned()), ("location", lon_lat(point)), ("langCode", language.trim().replace('_', "-"))];
    let raw: RawReverse = match client.get_json(Host::Geocode, REVERSE, &query).await {
        Ok(raw) => raw,
        // Nothing within reach of the point is an answer, not a failure.
        Err(ApiError::InvalidRequest(why)) if why.contains("Unable to find address") => {
            return Ok(ReverseGeocode { features: Vec::new() });
        }
        Err(e) => return Err(e),
    };
    let (Some(a), Some(location)) = (raw.address, raw.location) else {
        return Ok(ReverseGeocode { features: Vec::new() });
    };
    let Ok(position) = LatLon::new(location.y, location.x) else {
        return Ok(ReverseGeocode { features: Vec::new() });
    };
    let feature_type = feature_type(&a.addr_type, &a.kind);
    // A place is named; anything else is known by its address.
    let name = [a.place_name.as_str(), a.street_address.as_str(), a.short_label.as_str(), a.match_addr.as_str()]
        .into_iter()
        .filter(|_| true)
        .find_map(clean);
    let Some(name) = name else { return Ok(ReverseGeocode { features: Vec::new() }) };
    let full_address = with_country(if a.long_label.trim().is_empty() { &a.match_addr } else { &a.long_label }, &a);
    let accuracy = match a.addr_type.as_str() {
        "PointAddress" | "Subaddress" => Some("point address".to_owned()),
        "StreetAddress" | "StreetAddressExt" => Some("interpolated".to_owned()),
        _ => None,
    };
    let feature = GeocodeFeature {
        // The address of a place is known too: it is shown as the address
        // at the point.
        context: context(&a, true),
        name,
        feature_type,
        full_address,
        position,
        accuracy,
    };
    Ok(ReverseGeocode { features: vec![feature] })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like the geocoder's answers; the content is made up.
    const CANDIDATES: &str = r#"{"spatialReference": {"wkid": 4326, "latestWkid": 4326}, "candidates": [
      {"address": "Pharmacie de l'Exemple", "location": {"x": -0.5712, "y": 44.8401}, "score": 100,
       "attributes": {"PlaceName": "Pharmacie de l'Exemple",
         "Place_addr": "1 Place de l'Essai, 33000, Bordeaux, Gironde, Nouvelle-Aquitaine", "Addr_type": "POI",
         "Type": "Pharmacy", "Phone": "+(33)-(5)-00000000", "URL": "www.pharmacie.example", "StAddr": "1 Place de l'Essai",
         "AddNum": "1", "Nbrhd": "", "District": "", "City": "Bordeaux", "Subregion": "Gironde",
         "Region": "Nouvelle-Aquitaine", "RegionAbbr": "NAQ", "Postal": "33000", "Country": "FRA", "CntryName": "France",
         "ShortLabel": "Pharmacie de l'Exemple",
         "LongLabel": "Pharmacie de l'Exemple, 1 Place de l'Essai, 33000, Bordeaux, Gironde, Nouvelle-Aquitaine, FRA"},
       "extent": {"xmin": -0.58, "ymin": 44.83, "xmax": -0.56, "ymax": 44.85}},
      {"address": "Essaistraße 12, 10115, Berlin", "location": {"x": 13.4, "y": 52.52}, "score": 98.5,
       "attributes": {"PlaceName": "", "Place_addr": "Essaistraße 12, 10115, Berlin", "Addr_type": "PointAddress", "Type": "",
         "Phone": "", "URL": "", "StAddr": "Essaistraße 12", "AddNum": "12", "City": "Berlin", "Region": "Berlin",
         "Postal": "10115", "Country": "DEU", "CntryName": "Deutschland", "ShortLabel": "Essaistraße 12",
         "LongLabel": "Essaistraße 12, 10115, Berlin, DEU"}},
      {"address": "Bordeaux, Gironde, Nouvelle-Aquitaine", "location": {"x": -0.5792, "y": 44.8378}, "score": 100,
       "attributes": {"Addr_type": "Locality", "Type": "City", "City": "Bordeaux", "Country": "FRA", "CntryName": "France",
         "ShortLabel": "Bordeaux", "LongLabel": "Bordeaux, Gironde, Nouvelle-Aquitaine, FRA"}},
      {"address": "Sans position", "attributes": {"Addr_type": "POI", "PlaceName": "Sans position"}},
      {"address": "Hors du monde", "location": {"x": 500.0, "y": 44.0}, "attributes": {"PlaceName": "Hors du monde"}}
    ]}"#;

    #[test]
    fn converts_candidates() {
        let raw: RawCandidates = serde_json::from_str(CANDIDATES).unwrap();
        let places: Vec<Place> = raw.candidates.into_iter().filter_map(place).collect();
        assert_eq!(places.len(), 3, "candidates without a valid position are dropped");
        let pharmacy = &places[0];
        assert_eq!((pharmacy.name.as_str(), pharmacy.feature_type.as_str()), ("Pharmacie de l'Exemple", "poi"));
        assert_eq!(
            pharmacy.address_line(),
            Some("1 Place de l'Essai, 33000, Bordeaux, Gironde, Nouvelle-Aquitaine, France")
        );
        assert_eq!(pharmacy.position, LatLon { lat: 44.8401, lon: -0.5712 });
        assert_eq!(pharmacy.categories, ["Pharmacy"]);
        assert_eq!(pharmacy.metadata.phone.as_deref(), Some("+33 5 00000000"));
        assert_eq!(pharmacy.metadata.website.as_deref(), Some("www.pharmacie.example"));
        assert_eq!(pharmacy.metadata.open_hours, None, "the geocoder has no opening hours");
        let c = &pharmacy.context;
        assert_eq!((c.address.as_deref(), c.street.as_deref()), (Some("1 Place de l'Essai"), Some("Place de l'Essai")));
        assert_eq!(
            (c.city(), c.district.as_deref(), c.region_code.as_deref()),
            (Some("Bordeaux"), Some("Gironde"), Some("NAQ"))
        );
        assert_eq!((c.country.as_deref(), c.country_code.as_deref()), (Some("France"), Some("FR")));
        // The number after the street, and a country whose code is replaced by its name.
        let address = &places[1];
        assert_eq!((address.name.as_str(), address.feature_type.as_str()), ("Essaistraße 12", "address"));
        assert_eq!(address.context.street.as_deref(), Some("Essaistraße"));
        assert_eq!(address.address_line(), Some("Essaistraße 12, 10115, Berlin, Deutschland"));
        assert!(address.categories.is_empty());
        let city = &places[2];
        assert_eq!((city.name.as_str(), city.feature_type.as_str()), ("Bordeaux", "place"));
        assert_eq!(city.address_line(), Some("Bordeaux, Gironde, Nouvelle-Aquitaine, France"));
    }

    #[test]
    fn kinds_streets_and_telephones() {
        assert_eq!(feature_type("StreetName", ""), "street");
        assert_eq!(feature_type("StreetInt", ""), "intersection");
        assert_eq!(feature_type("Postal", ""), "postcode");
        assert_eq!(feature_type("Locality", "Country"), "country");
        assert_eq!(feature_type("Locality", "State or Province"), "region");
        assert_eq!(feature_type("Locality", "Neighborhood"), "neighborhood");
        assert_eq!(feature_type("LatLong", ""), "place");
        assert_eq!(street_of("12 Rue de l'Essai", "12").as_deref(), Some("Rue de l'Essai"));
        assert_eq!(street_of("Calle del Ensayo, 12", "12").as_deref(), Some("Calle del Ensayo"));
        assert_eq!(street_of("120 Rue des 12 Apôtres", "12").as_deref(), Some("120 Rue des 12 Apôtres"));
        assert_eq!(street_of("Place de l'Essai", "").as_deref(), Some("Place de l'Essai"));
        assert_eq!(street_of(" ", "1"), None);
        assert_eq!(phone("+(33)-(5)-56102030").as_deref(), Some("+33 5 56102030"));
        assert_eq!(phone(""), None);
    }

    #[test]
    fn reverse_answers() {
        // A place at the point: its name, and its address as the address there.
        let raw: RawReverse = serde_json::from_str(
            r#"{"address": {"Match_addr": "Café des Exemples", "LongLabel": "Café des Exemples, 6 Place de l'Essai, 33000, Bordeaux, Gironde, Nouvelle-Aquitaine, FRA",
                "ShortLabel": "Café des Exemples", "Addr_type": "POI", "Type": "Coffee Shop", "PlaceName": "Café des Exemples",
                "AddNum": "6", "Address": "6 Place de l'Essai", "Neighborhood": "Centre", "City": "Bordeaux",
                "Subregion": "Gironde", "Region": "Nouvelle-Aquitaine", "RegionAbbr": "NAQ", "Postal": "33000",
                "CntryName": "France", "CountryCode": "FRA"},
               "location": {"x": -0.5792, "y": 44.8378, "spatialReference": {"wkid": 4326}}}"#,
        )
        .unwrap();
        let a = raw.address.unwrap();
        assert_eq!(feature_type(&a.addr_type, &a.kind), "poi");
        let c = context(&a, true);
        assert_eq!((c.address.as_deref(), c.address_number.as_deref()), (Some("6 Place de l'Essai"), Some("6")));
        assert_eq!((c.neighborhood.as_deref(), c.country_code.as_deref()), (Some("Centre"), Some("FR")));
        assert_eq!(
            with_country(&a.long_label, &a).as_deref(),
            Some("Café des Exemples, 6 Place de l'Essai, 33000, Bordeaux, Gironde, Nouvelle-Aquitaine, France")
        );
    }
}

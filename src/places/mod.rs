// SPDX-License-Identifier: AGPL-3.0-only
//! Business and point-of-interest discovery within a radius.
//!
//! The map service in use is asked for points of interest around the
//! center (Mapbox and Esri inside the bounding box of the search circle,
//! HERE and TomTom inside the circle itself); results are then filtered by
//! their true (geodesic) distance and sorted nearest first.

use crate::api::mapbox::{ApiError, MapboxClient};
use crate::api::search::{self, Category, MAX_CATEGORY_LIMIT, MAX_FORWARD_LIMIT, Place, SearchParams};
use crate::api::{MapService, esri, here, tomtom};
use crate::utils::LatLon;
use crate::utils::geodesy;

/// Radius choices offered in the interface, in meters.
pub const RADIUS_STEPS_M: [f64; 8] = [250.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 25_000.0, 50_000.0];

/// A business search.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceQuery {
    /// Name or free text (e.g. "boulangerie"); `None` to list a category.
    pub text: Option<String>,
    pub category: Option<Category>,
    pub center: LatLon,
    pub radius_m: f64,
    pub language: String,
}

/// A result with its position relative to the search center.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceHit {
    pub place: Place,
    pub distance_m: f64,
    pub bearing_deg: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaceResults {
    pub hits: Vec<PlaceHit>,
    /// Results returned by the service but outside the radius.
    pub outside_radius: usize,
}

/// Results asked of HERE and TomTom, which can give more than Mapbox (Esri
/// gives its most, 50).
const WIDE_LIMIT: u8 = 50;

/// Searches businesses and other points of interest around a point, with
/// the map service in use.
pub async fn search_places(service: &MapService, query: &PlaceQuery) -> Result<PlaceResults, ApiError> {
    let text = query.text.as_deref().map(str::trim).filter(|t| !t.is_empty());
    if text.is_none() && query.category.is_none() {
        return Err(ApiError::InvalidRequest("enter a name or choose a category".into()));
    }
    let places = match service {
        MapService::Mapbox(client) => mapbox_places(client, query, text).await?,
        MapService::Here(client) => here_places(client, query, text).await?,
        MapService::TomTom(client) => {
            // A category given by its name is searched for as text.
            let category = query.category.as_ref().map(|c| match tomtom::categories::find(&c.id) {
                Some(known) => (Some(known.id), None),
                None => (None, Some(c.id.clone())),
            });
            let (poi_type, words) = category.unwrap_or((None, None));
            let text = match (text, words) {
                (Some(text), Some(words)) => Some(format!("{words} {text}")),
                (Some(text), None) => Some(text.to_owned()),
                (None, words) => words,
            };
            tomtom::search::discover_around(
                client,
                text.as_deref(),
                poi_type.as_deref(),
                query.center,
                query.radius_m,
                WIDE_LIMIT,
                &query.language,
            )
            .await?
        }
        MapService::Esri(client) => {
            // A category given by its name is searched for as text, among
            // all points of interest.
            let (category, text) = match query.category.as_ref().map(|c| esri::categories::find(&c.id).ok_or(&c.id)) {
                Some(Ok(known)) => (Some(known.id), text.map(str::to_owned)),
                Some(Err(words)) => {
                    (None, Some(text.map_or_else(|| words.trim().to_owned(), |t| format!("{} {t}", words.trim()))))
                }
                None => (None, text.map(str::to_owned)),
            };
            let (center, radius, language) = (query.center, query.radius_m, query.language.as_str());
            esri::search::find_around(client, text.as_deref(), category.as_deref(), center, radius, language).await?
        }
    };
    Ok(rank(places, query.center, query.radius_m))
}

async fn mapbox_places(client: &MapboxClient, query: &PlaceQuery, text: Option<&str>) -> Result<Vec<Place>, ApiError> {
    let mut params = SearchParams {
        proximity: Some(query.center),
        bbox: geodesy::bbox_around(query.center, query.radius_m),
        limit: MAX_FORWARD_LIMIT,
        types: Some("poi"),
        poi_category: query.category.as_ref().map(|c| c.id.as_str()),
        language: &query.language,
    };
    // Mapbox's category ids are words joined by `_` (`coffee_shop`): a
    // category given by its name is read as one.
    let id = query.category.as_ref().map(|c| c.id.trim().to_lowercase().replace([' ', '-'], "_"));
    params.poi_category = id.as_deref();
    match (text, id.as_deref()) {
        (Some(text), _) => search::mapbox_forward(client, text, &params).await,
        (None, Some(id)) => {
            let mut by_category = params.clone();
            by_category.limit = MAX_CATEGORY_LIMIT;
            by_category.poi_category = None;
            match search::mapbox_category(client, id, &by_category).await {
                // Not one of Mapbox's categories: the words are searched for.
                Err(ApiError::NotFound(_) | ApiError::InvalidRequest(_)) => {
                    let words = query.category.as_ref().map_or(id, |c| c.id.trim());
                    params.poi_category = None;
                    search::mapbox_forward(client, words, &params).await
                }
                other => other,
            }
        }
        (None, None) => Err(ApiError::InvalidRequest("enter a name or choose a category".into())),
    }
}

async fn here_places(
    client: &here::HereClient,
    query: &PlaceQuery,
    text: Option<&str>,
) -> Result<Vec<Place>, ApiError> {
    // A category given by its name is searched for as text.
    let category = query.category.as_ref().map(|c| here::categories::find(&c.id).ok_or(c.id.as_str()));
    let (center, radius, language) = (query.center, query.radius_m, query.language.as_str());
    let places = match (text, category) {
        (None, Some(Ok(known))) => {
            return here::search::browse(client, &known.id, center, radius, WIDE_LIMIT, language).await;
        }
        (None, Some(Err(words))) => {
            here::search::discover_around(client, words, center, radius, WIDE_LIMIT, language).await?
        }
        (Some(text), Some(Err(words))) => {
            let text = format!("{words} {text}");
            here::search::discover_around(client, &text, center, radius, WIDE_LIMIT, language).await?
        }
        (Some(text), Some(Ok(known))) => {
            let text = format!("{} {text}", known.name);
            here::search::discover_around(client, &text, center, radius, WIDE_LIMIT, language).await?
        }
        (Some(text), None) => here::search::discover_around(client, text, center, radius, WIDE_LIMIT, language).await?,
        (None, None) => return Err(ApiError::InvalidRequest("enter a name or choose a category".into())),
    };
    // A free-text search also finds streets and towns.
    Ok(places.into_iter().filter(|p| p.feature_type == "poi").collect())
}

/// Keeps places within `radius_m` of `center`, nearest first.
pub fn rank(places: Vec<Place>, center: LatLon, radius_m: f64) -> PlaceResults {
    let total = places.len();
    let mut hits: Vec<PlaceHit> = places
        .into_iter()
        .map(|place| PlaceHit {
            distance_m: geodesy::distance_m(center, place.position),
            bearing_deg: geodesy::bearing_deg(center, place.position),
            place,
        })
        .filter(|h| h.distance_m <= radius_m)
        .collect();
    hits.sort_by(|a, b| a.distance_m.total_cmp(&b.distance_m));
    let outside_radius = total - hits.len();
    PlaceResults { hits, outside_radius }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::geocoding::AddressContext;
    use crate::api::search::PlaceMetadata;

    fn place(name: &str, lat: f64, lon: f64) -> Place {
        Place {
            name: name.into(),
            feature_type: "poi".into(),
            full_address: None,
            place_formatted: None,
            position: LatLon { lat, lon },
            categories: vec![],
            brand: vec![],
            context: AddressContext::default(),
            metadata: PlaceMetadata::default(),
        }
    }

    #[test]
    fn ranks_by_distance_and_filters_radius() {
        let center = LatLon { lat: 44.8378, lon: -0.5792 };
        let places = vec![
            place("far", 44.86, -0.5792),      // ~2.5 km north
            place("near", 44.8388, -0.5792),   // ~111 m north
            place("middle", 44.8378, -0.5692), // ~790 m east
        ];
        let results = rank(places, center, 1_000.0);
        let names: Vec<_> = results.hits.iter().map(|h| h.place.name.as_str()).collect();
        assert_eq!(names, ["near", "middle"]);
        assert_eq!(results.outside_radius, 1);
        assert!((results.hits[0].distance_m - 111.1).abs() < 1.0);
        assert!(results.hits[0].bearing_deg.abs() < 0.01);
        assert!((results.hits[1].bearing_deg - 90.0).abs() < 0.1);
    }

    #[test]
    fn radius_steps_are_increasing() {
        assert!(RADIUS_STEPS_M.windows(2).all(|w| w[0] < w[1]));
    }
}

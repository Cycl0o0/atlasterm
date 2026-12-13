// SPDX-License-Identifier: AGPL-3.0-only
//! Business and point-of-interest discovery within a radius.
//!
//! The Search Box API is asked for points of interest inside the bounding box
//! of the search circle; results are then filtered by their true (geodesic)
//! distance and sorted nearest first.

use crate::api::mapbox::{ApiError, MapboxClient};
use crate::api::search::{self, Category, MAX_CATEGORY_LIMIT, MAX_FORWARD_LIMIT, Place, SearchParams};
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
    /// Results returned by Mapbox but outside the radius.
    pub outside_radius: usize,
}

/// Runs the search.
pub async fn search_places(client: &MapboxClient, query: &PlaceQuery) -> Result<PlaceResults, ApiError> {
    let text = query.text.as_deref().map(str::trim).filter(|t| !t.is_empty());
    let mut params = SearchParams {
        proximity: Some(query.center),
        bbox: geodesy::bbox_around(query.center, query.radius_m),
        limit: MAX_FORWARD_LIMIT,
        types: Some("poi"),
        poi_category: query.category.as_ref().map(|c| c.id.as_str()),
        language: &query.language,
    };
    let places = match (text, &query.category) {
        (Some(text), _) => search::forward(client, text, &params).await?,
        (None, Some(category)) => {
            params.limit = MAX_CATEGORY_LIMIT;
            params.poi_category = None;
            search::category(client, &category.id, &params).await?
        }
        (None, None) => {
            return Err(ApiError::InvalidRequest("enter a name or choose a category".into()));
        }
    };
    Ok(rank(places, query.center, query.radius_m))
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

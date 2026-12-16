// SPDX-License-Identifier: AGPL-3.0-only
//! What is at and around a point: its elevation and the named features
//! nearby.
//!
//! Mapbox answers both from its map data (Tilequery). With the other
//! services the vector tile under the point says what the point is in and
//! what is near it (see [`crate::map::surroundings`]); HERE and Esri find
//! the places nearby with their search, TomTom's come from its tile. They
//! give the elevation from their terrain tiles or, for Esri, its elevation
//! service (see [`crate::api::elevation`]).

use crate::api::mapbox::ApiError;
use crate::api::search::Place;
use crate::api::{MapService, elevation, esri, here, tilequery};
use crate::map::projection::TileId;
use crate::map::surroundings;
use crate::map::tiles::{TileKind, VectorSource};
use crate::utils::{LatLon, geodesy};

/// Features this far around the point are listed, in meters.
pub const RADIUS_M: u32 = 60;

/// How high a point is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Elevation {
    /// Between two terrain contours, in meters.
    Band(i64, i64),
    /// Meters above sea level, from an elevation model.
    Height(f64),
}

/// What the point-information panel shows about the surroundings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Surroundings {
    pub elevation: Option<Elevation>,
    /// Human-readable descriptions with distances, nearest first. `None`
    /// when the map service does not tell what is near a point.
    pub features: Option<Vec<(String, f64)>>,
}

/// The surroundings of `point`.
pub async fn around(service: &MapService, point: LatLon, language: &str) -> Result<Surroundings, ApiError> {
    // A failure to read the elevation leaves it unknown; the rest is shown.
    let height = async {
        elevation::at(service, point).await.unwrap_or_else(|e| {
            tracing::warn!(target: "atlasterm::api", error = %e, "elevation request failed");
            None
        })
    };
    match service {
        MapService::Mapbox(client) => {
            let features =
                tilequery::query(client, tilequery::STREETS_AND_TERRAIN, point, RADIUS_M, tilequery::MAX_LIMIT).await?;
            Ok(tilequery::summarize(&features))
        }
        MapService::Here(client) => {
            let (places, height, map) = tokio::join!(
                here::search::nearby(client, point, f64::from(RADIUS_M), language),
                height,
                map_data(service, point, language, false)
            );
            let places = places?.into_iter().map(|(place, distance)| (described(&place), distance));
            Ok(Surroundings { elevation: height.map(Elevation::Height), features: Some(merged(places, map)) })
        }
        MapService::Esri(client) => {
            let radius = f64::from(RADIUS_M);
            let (places, height, map) = tokio::join!(
                esri::search::find_around(client, None, Some("POI"), point, radius, language),
                height,
                map_data(service, point, language, false)
            );
            let places = places?
                .into_iter()
                .map(|place| (described(&place), geodesy::distance_m(point, place.position)))
                .filter(|(_, distance)| *distance <= radius);
            Ok(Surroundings { elevation: height.map(Elevation::Height), features: Some(merged(places, map)) })
        }
        // TomTom has no search for what is near a point: its tile tells.
        MapService::TomTom(_) => {
            let (height, map) = tokio::join!(height, map_data(service, point, language, true));
            Ok(Surroundings { elevation: height.map(Elevation::Height), features: Some(map?) })
        }
    }
}

/// What the map data of `service` says is at and near `point`, read from
/// the vector tile under it, with the points of interest of the tile or
/// without them.
async fn map_data(
    service: &MapService,
    point: LatLon,
    language: &str,
    points_of_interest: bool,
) -> Result<Vec<(String, f64)>, ApiError> {
    let source = VectorSource::of(service.kind());
    let id = TileId::containing(point, source.max_zoom());
    let response = service.tile(&source.request(id), source.media_type()).await?;
    let tile = source.decode(&response.bytes).map_err(ApiError::InvalidResponse)?;
    let name_key = source.schema.name_key(language);
    let query = surroundings::Query { point, radius_m: f64::from(RADIUS_M), points_of_interest, name_key: &name_key };
    Ok(surroundings::describe(source.schema, &tile, id, &query))
}

/// What the map data says and the nearest places found by a search,
/// nearest first (at the same distance, what the point is in first).
/// Without the map data, the places are shown alone.
fn merged(
    places: impl Iterator<Item = (String, f64)>,
    map: Result<Vec<(String, f64)>, ApiError>,
) -> Vec<(String, f64)> {
    let mut features = map.unwrap_or_else(|error| {
        tracing::warn!(target: "atlasterm::api", %error, "cannot read the map data around the point");
        Vec::new()
    });
    let mut places: Vec<(String, f64)> = places.collect();
    places.sort_by(|a, b| a.1.total_cmp(&b.1));
    features.extend(places.into_iter().take(surroundings::MAX_PLACES));
    features.sort_by(|a, b| a.1.total_cmp(&b.1));
    features
}

/// A place nearby in words, as Mapbox's are: its name and its kind.
fn described(place: &Place) -> String {
    let kind = place.categories.first().map(|c| format!(" ({c})")).unwrap_or_default();
    format!("Place: {}{kind}", place.name)
}

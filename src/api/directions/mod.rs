// SPDX-License-Identifier: AGPL-3.0-only
//! Mapbox Directions API v5.

use crate::api::mapbox::{ApiError, MapboxClient};
use crate::routing::{Maneuver, Route, RouteStep, TravelMode};
use crate::utils::format::Units;
use crate::utils::{LatLon, plain_text};
use serde::Deserialize;

/// Maximum number of coordinates per request for every profile.
pub const MAX_WAYPOINTS: usize = 25;

/// Mapbox routing profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    DrivingTraffic,
    Driving,
    Walking,
    Cycling,
}

impl Profile {
    /// The profile for a travel mode; `None` for modes Mapbox does not route.
    pub fn for_mode(mode: TravelMode) -> Option<Profile> {
        match mode {
            TravelMode::Driving => Some(Profile::Driving),
            TravelMode::DrivingTraffic => Some(Profile::DrivingTraffic),
            TravelMode::Walking => Some(Profile::Walking),
            TravelMode::Cycling => Some(Profile::Cycling),
            TravelMode::Transit => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Profile::DrivingTraffic => "mapbox/driving-traffic",
            Profile::Driving => "mapbox/driving",
            Profile::Walking => "mapbox/walking",
            Profile::Cycling => "mapbox/cycling",
        }
    }

    /// Mapbox returns alternatives for every profile except walking.
    pub fn supports_alternatives(self) -> bool {
        !matches!(self, Profile::Walking)
    }
}

/// Route options for one request.
#[derive(Debug, Clone)]
pub struct DirectionsRequest {
    pub profile: Profile,
    pub mode: TravelMode,
    pub waypoints: Vec<LatLon>,
    pub alternatives: bool,
    pub language: String,
    /// Units of the distances in spoken instructions.
    pub units: Units,
}

/// Parsed response.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectionsResult {
    pub routes: Vec<Route>,
    /// Distance in meters between each requested coordinate and the point on
    /// the road network that Mapbox snapped it to.
    pub snap_distances: Vec<f64>,
}

#[derive(Debug, Deserialize)]
struct RawResponse {
    code: String,
    message: Option<String>,
    #[serde(default)]
    routes: Vec<RawRoute>,
    #[serde(default)]
    waypoints: Vec<RawWaypoint>,
}

#[derive(Debug, Deserialize)]
struct RawWaypoint {
    distance: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawRoute {
    distance: f64,
    duration: f64,
    geometry: RawLine,
    #[serde(default)]
    legs: Vec<RawLeg>,
}

#[derive(Debug, Deserialize)]
struct RawLine {
    coordinates: Vec<Vec<f64>>,
}

#[derive(Debug, Deserialize)]
struct RawLeg {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStep {
    distance: f64,
    duration: f64,
    mode: Option<String>,
    maneuver: RawManeuver,
    #[serde(default)]
    voice_instructions: Vec<RawVoice>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawVoice {
    distance_along_geometry: f64,
    announcement: String,
}

#[derive(Debug, Deserialize)]
struct RawManeuver {
    location: Vec<f64>,
    #[serde(default)]
    instruction: String,
    #[serde(rename = "type")]
    kind: String,
    modifier: Option<String>,
    bearing_after: Option<f64>,
}

fn to_latlon(c: &[f64]) -> Option<LatLon> {
    match c {
        [lon, lat, ..] => LatLon::new(*lat, *lon).ok(),
        _ => None,
    }
}

fn convert(raw: RawResponse, mode: TravelMode) -> Result<DirectionsResult, ApiError> {
    match raw.code.as_str() {
        "Ok" => {}
        "NoRoute" => {
            return Err(ApiError::NotFound("no route between these points for this mode of transport".into()));
        }
        "NoSegment" => {
            return Err(ApiError::NotFound("a point is too far from any road or path usable with this profile".into()));
        }
        code => {
            let message = raw.message.unwrap_or_else(|| code.to_owned());
            return Err(ApiError::InvalidRequest(message));
        }
    }
    let mut routes = Vec::with_capacity(raw.routes.len());
    for r in raw.routes {
        let geometry: Vec<LatLon> = r.geometry.coordinates.iter().filter_map(|c| to_latlon(c)).collect();
        if geometry.len() < 2 || !r.distance.is_finite() || !r.duration.is_finite() {
            return Err(ApiError::InvalidResponse("route geometry is incomplete".into()));
        }
        let summary =
            r.legs.iter().map(|l| plain_text(&l.summary)).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" / ");
        let steps = r
            .legs
            .into_iter()
            .flat_map(|l| l.steps)
            .filter_map(|s| {
                Some(RouteStep {
                    instruction: plain_text(&s.maneuver.instruction),
                    maneuver: Maneuver { kind: s.maneuver.kind, modifier: s.maneuver.modifier },
                    distance_m: s.distance,
                    duration_s: s.duration,
                    location: to_latlon(&s.maneuver.location)?,
                    bearing_after: s.maneuver.bearing_after,
                    travel: s.mode,
                    voice: s
                        .voice_instructions
                        .into_iter()
                        .filter(|v| v.distance_along_geometry.is_finite() && v.distance_along_geometry >= 0.0)
                        .map(|v| (v.distance_along_geometry, plain_text(&v.announcement)))
                        .collect(),
                })
            })
            .collect();
        routes.push(Route {
            mode,
            provider: "Mapbox Directions",
            distance_m: r.distance,
            duration_s: r.duration,
            summary,
            geometry,
            steps,
            legs: Vec::new(),
            departure: None,
            arrival: None,
            transfers: None,
        });
    }
    if routes.is_empty() {
        return Err(ApiError::NotFound("Mapbox returned no route".into()));
    }
    let snap_distances = raw.waypoints.iter().map(|w| w.distance.unwrap_or(0.0)).collect();
    Ok(DirectionsResult { routes, snap_distances })
}

/// Requests routes. The first route is Mapbox's recommendation.
pub async fn directions(client: &MapboxClient, request: &DirectionsRequest) -> Result<DirectionsResult, ApiError> {
    if request.waypoints.len() < 2 || request.waypoints.len() > MAX_WAYPOINTS {
        return Err(ApiError::InvalidRequest(format!("a route needs between 2 and {MAX_WAYPOINTS} points")));
    }
    let coordinates =
        request.waypoints.iter().map(|p| format!("{:.6},{:.6}", p.lon, p.lat)).collect::<Vec<_>>().join(";");
    let path = format!("/directions/v5/{}/{coordinates}", request.profile.id());
    let alternatives = request.alternatives && request.profile.supports_alternatives();
    let query = [
        ("alternatives", alternatives.to_string()),
        ("geometries", "geojson".to_owned()),
        ("overview", "full".to_owned()),
        ("steps", "true".to_owned()),
        ("voice_instructions", "true".to_owned()),
        ("voice_units", if request.units == Units::Imperial { "imperial" } else { "metric" }.to_owned()),
        ("language", request.language.clone()),
    ];
    let raw: RawResponse = client.get_json(&path, &query).await?;
    convert(raw, request.mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str, mode: TravelMode) -> Result<DirectionsResult, ApiError> {
        convert(serde_json::from_str(body).unwrap(), mode)
    }

    #[test]
    fn parses_walking_route() {
        let result =
            parse(include_str!("../../../tests/fixtures/directions_walking.json"), TravelMode::Walking).unwrap();
        assert_eq!(result.routes.len(), 1);
        let route = &result.routes[0];
        assert_eq!(route.mode, TravelMode::Walking);
        assert!((route.distance_m - 2_690.741).abs() < 1e-6);
        assert!((route.duration_s - 1_922.146).abs() < 1e-6);
        assert_eq!(route.geometry.len(), 157);
        assert_eq!(route.summary, "Rue Jules Guesde, Cours de la Marne");
        assert_eq!(route.steps.len(), 4);
        assert_eq!(route.steps[1].instruction, "Continue on Place Pey Berland.");
        assert_eq!(route.steps[1].maneuver.kind, "new name");
        assert_eq!(route.steps[1].maneuver.modifier.as_deref(), Some("straight"));
        assert_eq!(route.steps.last().unwrap().maneuver.kind, "arrive");
        assert_eq!(result.snap_distances.len(), 2);
    }

    #[test]
    fn maps_error_codes() {
        let no_route = r#"{"code":"NoRoute","message":"No route found","routes":[]}"#;
        assert!(matches!(parse(no_route, TravelMode::Driving), Err(ApiError::NotFound(_))));
        let no_segment = r#"{"code":"NoSegment","routes":[]}"#;
        assert!(matches!(parse(no_segment, TravelMode::Driving), Err(ApiError::NotFound(_))));
        let invalid = r#"{"code":"InvalidInput","message":"Coordinate is invalid"}"#;
        assert_eq!(
            parse(invalid, TravelMode::Driving).unwrap_err(),
            ApiError::InvalidRequest("Coordinate is invalid".into())
        );
        let broken = r#"{"code":"Ok","routes":[{"distance":1,"duration":1,"geometry":{"coordinates":[[1,2]]}}]}"#;
        assert!(matches!(parse(broken, TravelMode::Driving), Err(ApiError::InvalidResponse(_))));
    }

    #[test]
    fn profiles() {
        assert_eq!(Profile::for_mode(TravelMode::Cycling).unwrap().id(), "mapbox/cycling");
        assert_eq!(Profile::for_mode(TravelMode::DrivingTraffic).unwrap().id(), "mapbox/driving-traffic");
        assert!(Profile::for_mode(TravelMode::Transit).is_none());
        assert!(!Profile::Walking.supports_alternatives());
        assert!(Profile::Cycling.supports_alternatives());
    }
}

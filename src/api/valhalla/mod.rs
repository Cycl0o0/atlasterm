// SPDX-License-Identifier: AGPL-3.0-only
//! Routes from a public Valhalla server, for map services whose own
//! routing AtlasTerm does not use.
//!
//! Valhalla routes on OpenStreetMap data and needs no key. The default
//! server is the one FOSSGIS runs for the OpenStreetMap community. Its
//! terms ask for at most one request per second, an identifying
//! `User-Agent` and `X-Client-Id`, the OpenStreetMap attribution with a
//! link to report errors ([`ATTRIBUTION`]), and an address that can be
//! changed (`fallback.routing_endpoint`): requests are only sent when the
//! user asks for a route (or leaves it while being guided), and are spaced
//! out ([`MIN_INTERVAL`]).

use crate::api::mapbox::{ApiError, check_base_url, failure_of, http_client, json_from, map_reqwest_error, snippet};
use crate::api::transitous::decode_polyline;
use crate::routing::{Maneuver, Route, RouteRequest, RouteStep, TravelMode};
use crate::utils::format::Units;
use crate::utils::{LatLon, plain_text};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// The Valhalla server of FOSSGIS (OpenStreetMap Germany).
pub const VALHALLA_BASE_URL: &str = "https://valhalla1.openstreetmap.de";
/// To be shown with the routes.
pub const ATTRIBUTION: &str =
    "Routes: Valhalla (FOSSGIS) · Data © OpenStreetMap contributors (ODbL), openstreetmap.org/fixthemap";
/// How the application names itself to the server, as its operators ask
/// of published applications.
const CLIENT_ID: &str = "atlasterm";
/// Requests are at least this far apart.
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);
/// Alternatives asked for.
const ALTERNATES: u8 = 2;
const METERS_PER_MILE: f64 = 1_609.344;

/// Client for a Valhalla server. Cheap to clone.
#[derive(Clone)]
pub struct ValhallaClient {
    http: reqwest::Client,
    base: Arc<str>,
    last_request: Arc<tokio::sync::Mutex<Option<tokio::time::Instant>>>,
}

impl std::fmt::Debug for ValhallaClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValhallaClient").field("base", &self.base).finish()
    }
}

#[derive(Debug, Deserialize)]
struct RawResponse {
    trip: RawTrip,
    #[serde(default)]
    alternates: Vec<RawAlternate>,
}

#[derive(Debug, Deserialize)]
struct RawAlternate {
    trip: RawTrip,
}

#[derive(Debug, Deserialize)]
struct RawTrip {
    #[serde(default)]
    legs: Vec<RawLeg>,
    summary: RawSummary,
    /// `kilometers` or `miles`: the unit of every length.
    #[serde(default)]
    units: String,
}

#[derive(Debug, Deserialize)]
struct RawSummary {
    /// Seconds.
    time: f64,
    length: f64,
}

#[derive(Debug, Deserialize)]
struct RawLeg {
    #[serde(default)]
    maneuvers: Vec<RawManeuver>,
    /// The line, encoded with six decimals.
    shape: String,
}

#[derive(Debug, Deserialize)]
struct RawManeuver {
    #[serde(rename = "type")]
    kind: u32,
    #[serde(default)]
    instruction: String,
    #[serde(default)]
    street_names: Vec<String>,
    #[serde(default)]
    time: f64,
    #[serde(default)]
    length: f64,
    #[serde(default)]
    begin_shape_index: usize,
    bearing_after: Option<f64>,
    travel_mode: Option<String>,
}

/// Valhalla's way of travelling for a mode it covers.
fn costing(mode: TravelMode) -> Option<&'static str> {
    match mode {
        TravelMode::Driving => Some("auto"),
        TravelMode::Walking => Some("pedestrian"),
        TravelMode::Cycling => Some("bicycle"),
        // No live traffic on the public server, and no timetables.
        TravelMode::DrivingTraffic | TravelMode::Transit => None,
    }
}

/// Whether a Valhalla server covers `mode`.
pub fn supports(mode: TravelMode) -> bool {
    costing(mode).is_some()
}

/// The maneuver of a Valhalla maneuver type, in the words shared by the
/// routing services.
fn maneuver(kind: u32) -> Maneuver {
    let (kind, modifier) = match kind {
        1..=3 => ("depart", None),
        4..=6 => ("arrive", None),
        9 => ("turn", Some("slight right")),
        10 => ("turn", Some("right")),
        11 => ("turn", Some("sharp right")),
        12 | 13 => ("turn", Some("uturn")),
        14 => ("turn", Some("sharp left")),
        15 => ("turn", Some("left")),
        16 => ("turn", Some("slight left")),
        17 => ("on ramp", Some("straight")),
        18 => ("on ramp", Some("slight right")),
        19 => ("on ramp", Some("slight left")),
        20 => ("off ramp", Some("slight right")),
        21 => ("off ramp", Some("slight left")),
        23 => ("fork", Some("slight right")),
        24 => ("fork", Some("slight left")),
        25 => ("merge", Some("straight")),
        37 => ("merge", Some("slight right")),
        38 => ("merge", Some("slight left")),
        26 => ("roundabout", Some("straight")),
        27 => ("exit roundabout", Some("straight")),
        _ => ("continue", Some("straight")),
    };
    Maneuver { kind: kind.to_owned(), modifier: modifier.map(str::to_owned) }
}

/// The two streets the most distance is covered on, in the order travelled.
fn summary(streets: &[(String, f64)]) -> String {
    let mut totals: Vec<(&str, f64)> = Vec::new();
    for (name, length) in streets {
        match totals.iter_mut().find(|(n, _)| *n == name.as_str()) {
            Some((_, total)) => *total += length,
            None => totals.push((name, *length)),
        }
    }
    let mut longest: Vec<usize> = (0..totals.len()).collect();
    longest.sort_by(|a, b| totals[*b].1.total_cmp(&totals[*a].1));
    longest.truncate(2);
    longest.sort_unstable();
    longest.into_iter().map(|i| totals[i].0).collect::<Vec<_>>().join(", ")
}

fn route(trip: RawTrip, mode: TravelMode) -> Result<Route, ApiError> {
    let invalid = |m: &str| ApiError::InvalidResponse(m.to_owned());
    let unit_m = if trip.units == "miles" { METERS_PER_MILE } else { 1_000.0 };
    let mut geometry: Vec<LatLon> = Vec::new();
    let mut steps = Vec::new();
    let mut streets = Vec::new();
    for leg in trip.legs {
        let line = decode_polyline(&leg.shape, 6);
        if line.is_empty() {
            return Err(invalid("route leg with an empty line"));
        }
        for m in leg.maneuvers {
            let at = m.begin_shape_index.min(line.len() - 1);
            let length = m.length * unit_m;
            if let Some(street) = m.street_names.first().map(|s| plain_text(s)).filter(|s| !s.is_empty()) {
                streets.push((street, length));
            }
            steps.push(RouteStep {
                instruction: plain_text(&m.instruction),
                maneuver: maneuver(m.kind),
                distance_m: length,
                duration_s: m.time,
                location: line[at],
                bearing_after: m.bearing_after,
                travel: m.travel_mode.map(|t| {
                    match t.as_str() {
                        "drive" => "driving",
                        "pedestrian" => "walking",
                        "bicycle" => "cycling",
                        other => other,
                    }
                    .to_owned()
                }),
                voice: Vec::new(),
            });
        }
        let skip = usize::from(geometry.last().is_some() && geometry.last() == line.first());
        geometry.extend(line.into_iter().skip(skip));
    }
    if geometry.len() < 2 || steps.is_empty() {
        return Err(invalid("route without a line or without instructions"));
    }
    Ok(Route {
        mode,
        provider: "Valhalla",
        distance_m: trip.summary.length * unit_m,
        duration_s: trip.summary.time,
        summary: summary(&streets),
        geometry,
        steps,
        legs: Vec::new(),
        departure: None,
        arrival: None,
        transfers: None,
    })
}

/// Converts an unsuccessful response into an [`ApiError`]. Valhalla answers
/// `{"error_code", "error", "status_code", "status"}`.
async fn error_from(response: reqwest::Response) -> ApiError {
    let (status, retry_after, body) = failure_of(response).await;
    #[derive(Deserialize)]
    struct ErrorBody {
        error_code: Option<u32>,
        error: Option<String>,
    }
    let parsed = serde_json::from_str::<ErrorBody>(&body).ok();
    let message =
        parsed.as_ref().and_then(|b| b.error.as_deref().map(plain_text)).unwrap_or_else(|| snippet(&body, status));
    match (status, parsed.and_then(|b| b.error_code)) {
        // No road near a location, or no path between the locations.
        (_, Some(170 | 171 | 441 | 442)) => ApiError::NotFound(format!("Valhalla found no route ({message})")),
        (429, _) => ApiError::RateLimited(retry_after.unwrap_or(60)),
        (400..=499, _) => ApiError::InvalidRequest(message),
        _ => ApiError::Server { status, message },
    }
}

impl ValhallaClient {
    pub fn new(timeout: Duration, base: &str) -> Result<Self, ApiError> {
        let base = base.trim_end_matches('/');
        check_base_url(base)?;
        Ok(Self { http: http_client(timeout)?, base: Arc::from(base), last_request: Arc::default() })
    }

    /// Waits so that requests stay [`MIN_INTERVAL`] apart.
    async fn pace(&self) {
        let mut last = self.last_request.lock().await;
        if let Some(at) = *last {
            tokio::time::sleep_until(at + MIN_INTERVAL).await;
        }
        *last = Some(tokio::time::Instant::now());
    }

    /// Routes from `request.origin` to `request.destination`.
    pub async fn routes(&self, request: &RouteRequest) -> Result<Vec<Route>, ApiError> {
        let costing = costing(request.mode)
            .ok_or_else(|| ApiError::InvalidRequest("Valhalla does not route this mode here".into()))?;
        let mut body = json!({
            "locations": [
                { "lat": request.origin.lat, "lon": request.origin.lon },
                { "lat": request.destination.lat, "lon": request.destination.lon },
            ],
            "costing": costing,
            "units": if request.units == Units::Imperial { "miles" } else { "kilometers" },
            "language": request.language.trim().replace('_', "-"),
        });
        if request.alternatives {
            body["alternates"] = json!(ALTERNATES);
        }
        self.pace().await;
        tracing::debug!(target: "atlasterm::api", service = "valhalla", "route request");
        let response = self
            .http
            .post(format!("{}/route", self.base))
            .header("X-Client-Id", CLIENT_ID)
            .json(&body)
            .send()
            .await
            .map_err(map_reqwest_error)?;
        if !response.status().is_success() {
            let error = error_from(response).await;
            tracing::warn!(target: "atlasterm::api", service = "valhalla", %error, "request failed");
            return Err(error);
        }
        let raw: RawResponse = json_from(response, "/route").await?;
        let mut routes = vec![route(raw.trip, request.mode)?];
        for alternate in raw.alternates {
            routes.push(route(alternate.trip, request.mode)?);
        }
        Ok(routes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like Valhalla's answers; the content is made up. The line is
    /// `(38.5, -120.2), (40.7, -120.95), (43.252, -126.453)` with six
    /// decimals.
    const TRIP: &str = r#"{"trip": {"locations": [], "status": 0, "status_message": "Found route between points",
        "units": "kilometers", "language": "fr-FR",
        "summary": {"time": 690.5, "length": 2.763},
        "legs": [{"summary": {"time": 690.5, "length": 2.763}, "shape": "_izlhA~rlgdF_{geC~ywl@_kwzCn`{nI",
          "maneuvers": [
            {"type": 2, "instruction": "Conduisez vers le sud sur Rue A.", "street_names": ["Rue A"], "bearing_after": 173,
             "time": 53.4, "length": 0.4, "begin_shape_index": 0, "end_shape_index": 1, "travel_mode": "drive", "travel_type": "car",
             "verbal_pre_transition_instruction": "Conduisez vers le sud sur Rue A."},
            {"type": 10, "instruction": "Tournez à droite dans Rue B.", "street_names": ["Rue B"], "bearing_before": 103,
             "bearing_after": 173, "time": 600.0, "length": 2.363, "begin_shape_index": 1, "end_shape_index": 2,
             "travel_mode": "drive", "travel_type": "car"},
            {"type": 5, "instruction": "Votre destination est sur la droite.", "time": 0.0, "length": 0.0,
             "begin_shape_index": 2, "end_shape_index": 2, "travel_mode": "drive", "travel_type": "car"}]}]},
      "alternates": [{"trip": {"units": "miles", "summary": {"time": 700.0, "length": 2.0},
        "legs": [{"shape": "_izlhA~rlgdF_{geC~ywl@", "maneuvers": [
          {"type": 1, "instruction": "Go.", "time": 700.0, "length": 2.0, "begin_shape_index": 0},
          {"type": 4, "instruction": "Arrive.", "begin_shape_index": 9}]}]}}]}"#;

    #[test]
    fn converts_routes() {
        let raw: RawResponse = serde_json::from_str(TRIP).unwrap();
        let r = route(raw.trip, TravelMode::Driving).unwrap();
        assert_eq!((r.provider, r.mode), ("Valhalla", TravelMode::Driving));
        assert_eq!((r.distance_m, r.duration_s, r.geometry.len()), (2763.0, 690.5, 3));
        assert_eq!(r.summary, "Rue A, Rue B");
        assert_eq!(r.steps.len(), 3);
        let turn = &r.steps[1];
        assert_eq!(turn.instruction, "Tournez à droite dans Rue B.");
        assert_eq!((turn.maneuver.kind.as_str(), turn.maneuver.modifier.as_deref()), ("turn", Some("right")));
        assert_eq!((turn.distance_m, turn.duration_s, turn.bearing_after), (2363.0, 600.0, Some(173.0)));
        assert_eq!(turn.location, r.geometry[1]);
        assert_eq!(turn.travel.as_deref(), Some("driving"));
        assert_eq!(r.steps[2].maneuver.kind, "arrive");
        // An alternative in miles, with an index past the end of its line.
        let alternate = route(raw.alternates.into_iter().next().unwrap().trip, TravelMode::Driving).unwrap();
        assert!((alternate.distance_m - 3218.688).abs() < 1e-6);
        assert_eq!(alternate.steps[1].location, *alternate.geometry.last().unwrap());
    }

    #[test]
    fn modes_and_maneuvers() {
        assert!(supports(TravelMode::Driving) && supports(TravelMode::Walking) && supports(TravelMode::Cycling));
        assert!(!supports(TravelMode::DrivingTraffic) && !supports(TravelMode::Transit));
        assert_eq!(maneuver(16).symbol(true), "\\");
        assert_eq!(maneuver(26).symbol(true), "@");
        assert_eq!(maneuver(13).symbol(true), "U");
        assert_eq!(maneuver(99).kind, "continue");
        assert!(ValhallaClient::new(Duration::from_secs(1), "http://example.com").is_err());
    }
}

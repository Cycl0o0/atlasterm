// SPDX-License-Identifier: AGPL-3.0-only
//! Public transport from [Transitous](https://transitous.org), a
//! community-run, non-commercial MOTIS 2 service with timetables and
//! real-time data from open sources around the world.
//!
//! Its usage policy asks for an identifying User-Agent (the shared HTTP
//! client sends name, version and project URL), a visible link to its data
//! sources ([`ATTRIBUTION`]), and light use: AtlasTerm only sends requests the
//! user asks for, never reroutes public transport automatically, and spaces
//! its requests ([`MIN_INTERVAL`]).

use crate::api::mapbox::{ApiError, error_from_response, http_client, map_reqwest_error};
use crate::utils::{LatLon, plain_text};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

pub const TRANSITOUS_BASE_URL: &str = "https://api.transitous.org";
/// Shown wherever Transitous data appears, as its usage policy requires.
pub const ATTRIBUTION: &str = "Public transport: Transitous (https://transitous.org/sources/)";
/// Requests to Transitous are at least this far apart.
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);

/// Client of the Transitous API.
#[derive(Clone)]
pub struct TransitClient {
    http: reqwest::Client,
    base: Arc<str>,
    last_request: Arc<Mutex<Option<tokio::time::Instant>>>,
}

/// A stop and when a vehicle stops there.
#[derive(Debug, Clone, PartialEq)]
pub struct StopVisit {
    pub name: String,
    pub position: LatLon,
    /// Expected time (real-time when available).
    pub time: Option<jiff::Timestamp>,
    pub scheduled: Option<jiff::Timestamp>,
}

/// One part of an itinerary: a walk or a ride.
#[derive(Debug, Clone, PartialEq)]
pub struct Leg {
    /// MOTIS mode: `WALK`, `BUS`, `TRAM`, `SUBWAY`, `RAIL`, `FERRY`, …
    pub mode: String,
    /// Line name as shown to passengers (`D`, `5`, `TER 864012`).
    pub line: Option<String>,
    pub headsign: Option<String>,
    pub agency: Option<String>,
    pub from: StopVisit,
    pub to: StopVisit,
    pub departure: jiff::Timestamp,
    pub arrival: jiff::Timestamp,
    pub scheduled_departure: Option<jiff::Timestamp>,
    pub scheduled_arrival: Option<jiff::Timestamp>,
    /// The times come from real-time data.
    pub realtime: bool,
    pub cancelled: bool,
    /// Stops between boarding and leaving.
    pub intermediate_stops: usize,
    pub distance_m: Option<f64>,
    /// Line color (`#RRGGBB` in the data).
    pub color: Option<[u8; 3]>,
    pub geometry: Vec<LatLon>,
}

impl Leg {
    pub fn is_walk(&self) -> bool {
        matches!(self.mode.as_str(), "WALK" | "FOOT")
    }

    /// Minutes late (negative: early) compared with the timetable.
    pub fn delay_min(&self) -> Option<i64> {
        let scheduled = self.scheduled_departure?;
        self.realtime.then(|| (self.departure.as_second() - scheduled.as_second()) / 60)
    }

    /// `Tram D`, `Bus 5`, or the mode alone.
    pub fn title(&self) -> String {
        let mode = mode_label(&self.mode);
        match &self.line {
            Some(line) if !line.eq_ignore_ascii_case(mode) => format!("{mode} {line}"),
            _ => mode.to_owned(),
        }
    }
}

/// A public transport itinerary.
#[derive(Debug, Clone, PartialEq)]
pub struct Itinerary {
    pub departure: jiff::Timestamp,
    pub arrival: jiff::Timestamp,
    pub duration_s: f64,
    pub transfers: u32,
    pub legs: Vec<Leg>,
}

/// A departure from a stop.
#[derive(Debug, Clone, PartialEq)]
pub struct Departure {
    pub stop: String,
    pub stop_position: LatLon,
    pub mode: String,
    pub line: Option<String>,
    pub headsign: Option<String>,
    pub time: jiff::Timestamp,
    pub scheduled: Option<jiff::Timestamp>,
    pub realtime: bool,
    pub cancelled: bool,
    pub color: Option<[u8; 3]>,
}

impl Departure {
    pub fn delay_min(&self) -> Option<i64> {
        let scheduled = self.scheduled?;
        self.realtime.then(|| (self.time.as_second() - scheduled.as_second()) / 60)
    }

    pub fn title(&self) -> String {
        let mode = mode_label(&self.mode);
        match &self.line {
            Some(line) if !line.eq_ignore_ascii_case(mode) => format!("{mode} {line}"),
            _ => mode.to_owned(),
        }
    }
}

/// Plain-language name of a MOTIS mode.
pub fn mode_label(mode: &str) -> &'static str {
    match mode {
        "WALK" | "FOOT" => "Walk",
        "BUS" | "COACH" => "Bus",
        "TRAM" => "Tram",
        "SUBWAY" | "METRO" => "Metro",
        "RAIL" | "REGIONAL_RAIL" | "REGIONAL_FAST_RAIL" | "LONG_DISTANCE" | "NIGHT_RAIL" | "HIGHSPEED_RAIL" => "Train",
        "SUBURBAN" => "Suburban train",
        "FERRY" => "Ferry",
        "AIRPLANE" => "Flight",
        "CABLE_CAR" | "AERIAL_LIFT" | "FUNICULAR" => "Cable car",
        "ODM" | "FLEX" => "On-demand",
        "BIKE" => "Bike",
        "CAR" => "Car",
        _ => "Transit",
    }
}

// ----- Wire format (MOTIS 2, API v6) -----

#[derive(Debug, Deserialize)]
struct RawPlan {
    #[serde(default)]
    itineraries: Vec<RawItinerary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawItinerary {
    duration: f64,
    start_time: String,
    end_time: String,
    #[serde(default)]
    transfers: u32,
    legs: Vec<RawLeg>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLeg {
    mode: String,
    from: RawPlace,
    to: RawPlace,
    start_time: String,
    end_time: String,
    scheduled_start_time: Option<String>,
    scheduled_end_time: Option<String>,
    #[serde(default)]
    real_time: bool,
    #[serde(default)]
    cancelled: bool,
    distance: Option<f64>,
    headsign: Option<String>,
    route_short_name: Option<String>,
    display_name: Option<String>,
    route_color: Option<String>,
    agency_name: Option<String>,
    intermediate_stops: Option<Vec<RawPlace>>,
    leg_geometry: Option<RawPolyline>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPlace {
    name: String,
    lat: f64,
    lon: f64,
    arrival: Option<String>,
    departure: Option<String>,
    scheduled_arrival: Option<String>,
    scheduled_departure: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawPolyline {
    points: String,
    #[serde(default = "default_precision")]
    precision: u32,
}

fn default_precision() -> u32 {
    6
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStopTimes {
    #[serde(default)]
    stop_times: Vec<RawStopTime>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStopTime {
    place: RawPlace,
    mode: String,
    #[serde(default)]
    real_time: bool,
    headsign: Option<String>,
    route_short_name: Option<String>,
    display_name: Option<String>,
    route_color: Option<String>,
    #[serde(default)]
    cancelled: bool,
    #[serde(default)]
    trip_cancelled: bool,
}

fn timestamp(text: &str) -> Result<jiff::Timestamp, ApiError> {
    text.parse().map_err(|e| ApiError::InvalidResponse(format!("bad time {text:?}: {e}")))
}

fn optional_timestamp(text: Option<&str>) -> Option<jiff::Timestamp> {
    text.and_then(|t| t.parse().ok())
}

fn color(hex: Option<&str>) -> Option<[u8; 3]> {
    let hex = hex?.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn position(lat: f64, lon: f64) -> Result<LatLon, ApiError> {
    LatLon::new(lat, lon).map_err(|e| ApiError::InvalidResponse(e.to_string()))
}

/// Line name, preferring the short public name.
fn line_name(short: Option<String>, display: Option<String>) -> Option<String> {
    short.or(display).map(|s| plain_text(&s)).filter(|s| !s.is_empty())
}

/// Decodes an encoded polyline (Google's algorithm) of the given precision.
pub fn decode_polyline(text: &str, precision: u32) -> Vec<LatLon> {
    let factor = 10f64.powi(precision.min(9) as i32);
    let bytes = text.as_bytes();
    let (mut i, mut lat, mut lon) = (0usize, 0i64, 0i64);
    let mut out = Vec::new();
    let next = |i: &mut usize| -> Option<i64> {
        let (mut result, mut shift) = (0i64, 0u32);
        loop {
            let b = i64::from(*bytes.get(*i)?) - 63;
            *i += 1;
            if !(0..64).contains(&b) || shift > 60 {
                return None;
            }
            result |= (b & 0x1f) << shift;
            shift += 5;
            if b < 0x20 {
                break;
            }
        }
        Some(if result & 1 == 1 { !(result >> 1) } else { result >> 1 })
    };
    while i < bytes.len() {
        let (Some(dlat), Some(dlon)) = (next(&mut i), next(&mut i)) else { break };
        // Whatever the text holds, the sums stay numbers (a point out of
        // the world is left out below).
        lat = lat.wrapping_add(dlat);
        lon = lon.wrapping_add(dlon);
        if let Ok(p) = LatLon::new(lat as f64 / factor, lon as f64 / factor) {
            out.push(p);
        }
    }
    out
}

fn convert_place(place: &RawPlace, arriving: bool) -> Result<StopVisit, ApiError> {
    let (time, scheduled) = if arriving {
        (&place.arrival, &place.scheduled_arrival)
    } else {
        (&place.departure, &place.scheduled_departure)
    };
    // MOTIS names the request's own end points START and END.
    let name = match place.name.as_str() {
        "START" => "your start".to_owned(),
        "END" => "your destination".to_owned(),
        other => plain_text(other),
    };
    Ok(StopVisit {
        name,
        position: position(place.lat, place.lon)?,
        time: optional_timestamp(time.as_deref()),
        scheduled: optional_timestamp(scheduled.as_deref()),
    })
}

fn convert_leg(raw: RawLeg) -> Result<Leg, ApiError> {
    Ok(Leg {
        from: convert_place(&raw.from, false)?,
        to: convert_place(&raw.to, true)?,
        departure: timestamp(&raw.start_time)?,
        arrival: timestamp(&raw.end_time)?,
        scheduled_departure: optional_timestamp(raw.scheduled_start_time.as_deref()),
        scheduled_arrival: optional_timestamp(raw.scheduled_end_time.as_deref()),
        realtime: raw.real_time,
        cancelled: raw.cancelled,
        intermediate_stops: raw.intermediate_stops.map_or(0, |s| s.len()),
        distance_m: raw.distance.filter(|d| d.is_finite() && *d >= 0.0),
        line: line_name(raw.route_short_name, raw.display_name),
        headsign: raw.headsign.map(|h| plain_text(&h)).filter(|h| !h.is_empty()),
        agency: raw.agency_name.map(|a| plain_text(&a)),
        color: color(raw.route_color.as_deref()),
        geometry: raw.leg_geometry.map(|g| decode_polyline(&g.points, g.precision)).unwrap_or_default(),
        mode: plain_text(&raw.mode),
    })
}

fn convert_itinerary(raw: RawItinerary) -> Result<Itinerary, ApiError> {
    Ok(Itinerary {
        departure: timestamp(&raw.start_time)?,
        arrival: timestamp(&raw.end_time)?,
        duration_s: raw.duration,
        transfers: raw.transfers,
        legs: raw.legs.into_iter().map(convert_leg).collect::<Result<_, _>>()?,
    })
}

impl TransitClient {
    pub fn new(timeout: Duration, base: &str) -> Result<Self, ApiError> {
        let base = base.trim_end_matches('/');
        crate::api::mapbox::check_base_url(base)?;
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

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T, ApiError> {
        self.pace().await;
        let url = format!("{}{path}", self.base);
        let response = self.http.get(&url).query(query).send().await.map_err(map_reqwest_error)?;
        if !response.status().is_success() {
            return Err(error_from_response(response).await);
        }
        response.json::<T>().await.map_err(map_reqwest_error)
    }

    /// Itineraries from `from` to `to`, leaving at `time` (now when `None`).
    pub async fn plan(
        &self,
        from: LatLon,
        to: LatLon,
        time: Option<jiff::Timestamp>,
    ) -> Result<Vec<Itinerary>, ApiError> {
        let mut query = vec![
            ("fromPlace", format!("{},{}", from.lat, from.lon)),
            ("toPlace", format!("{},{}", to.lat, to.lon)),
            ("numItineraries", "4".to_owned()),
        ];
        if let Some(t) = time {
            query.push(("time", t.to_string()));
        }
        let raw: RawPlan = self.get("/api/v6/plan", &query).await?;
        raw.itineraries.into_iter().map(convert_itinerary).collect()
    }

    /// The next departures from the stops within `radius_m` of `center`.
    pub async fn departures(&self, center: LatLon, radius_m: u32, count: u8) -> Result<Vec<Departure>, ApiError> {
        let query = [
            ("center", format!("{},{}", center.lat, center.lon)),
            ("radius", radius_m.to_string()),
            ("n", count.to_string()),
        ];
        let raw: RawStopTimes = self.get("/api/v6/stoptimes", &query).await?;
        raw.stop_times
            .into_iter()
            .take(usize::from(count))
            .map(|s| {
                let stop = convert_place(&s.place, false)?;
                Ok(Departure {
                    time: stop.time.ok_or_else(|| ApiError::InvalidResponse("departure without a time".into()))?,
                    scheduled: stop.scheduled,
                    stop: stop.name,
                    stop_position: stop.position,
                    line: line_name(s.route_short_name, s.display_name),
                    headsign: s.headsign.map(|h| plain_text(&h)).filter(|h| !h.is_empty()),
                    realtime: s.real_time,
                    cancelled: s.cancelled || s.trip_cancelled,
                    color: color(s.route_color.as_deref()),
                    mode: plain_text(&s.mode),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_polylines() {
        // Google's reference example, precision 5.
        let p = decode_polyline("_p~iF~ps|U_ulLnnqC_mqNvxq`@", 5);
        assert_eq!(
            p,
            vec![
                LatLon { lat: 38.5, lon: -120.2 },
                LatLon { lat: 40.7, lon: -120.95 },
                LatLon { lat: 43.252, lon: -126.453 }
            ]
        );
        assert!(decode_polyline("", 6).is_empty());
        // Truncated input stops cleanly.
        assert_eq!(decode_polyline("_p~iF~ps|U_ulL", 5).len(), 1);
    }

    #[test]
    fn reads_colors_and_modes() {
        assert_eq!(color(Some("E10A1C")), Some([0xE1, 0x0A, 0x1C]));
        assert_eq!(color(Some("#00ff00")), Some([0, 255, 0]));
        assert_eq!(color(Some("bad")), None);
        assert_eq!(mode_label("TRAM"), "Tram");
        assert_eq!(mode_label("SOMETHING_NEW"), "Transit");
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Machine-readable results, shared by the command line (`--json`) and the
//! MCP server. Field names are stable; coordinates are decimal degrees
//! (WGS 84), distances meters, durations seconds, times RFC 3339 (UTC).

use crate::api::geocoding::ReverseGeocode;
use crate::api::search::Place;
use crate::api::transitous::{self, Departure};
use crate::geolocation::Fix;
use crate::links::{LinkFormat, LinkTarget};
use crate::places::PlaceHit;
use crate::routing::{Route, TransitLeg};
use crate::storage::Favorite;
use crate::utils::LatLon;
use serde::Serialize;

pub const MAPBOX_ATTRIBUTION: &str = "© Mapbox © OpenStreetMap";

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Point {
    pub lat: f64,
    pub lon: f64,
}

impl From<LatLon> for Point {
    fn from(p: LatLon) -> Self {
        Point { lat: p.lat, lon: p.lon }
    }
}

fn time(ts: jiff::Timestamp) -> String {
    ts.to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct PlaceOut {
    pub name: String,
    /// `poi`, `address`, `street`, `place`, `postcode`, …
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(flatten)]
    pub position: Point,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bearing_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub opening_hours: Vec<String>,
}

impl From<&Place> for PlaceOut {
    fn from(p: &Place) -> Self {
        let m = &p.metadata;
        PlaceOut {
            name: p.name.clone(),
            kind: p.feature_type.clone(),
            address: p.address_line().map(str::to_owned),
            position: p.position.into(),
            categories: p.categories.clone(),
            distance_m: None,
            bearing_deg: None,
            phone: m.phone.clone(),
            website: m.website.clone(),
            rating: m.rating,
            opening_hours: m
                .open_hours
                .as_ref()
                .map(|h| h.weekly().into_iter().map(|(day, hours)| format!("{day}: {hours}")).collect())
                .unwrap_or_default(),
        }
    }
}

impl From<&PlaceHit> for PlaceOut {
    fn from(hit: &PlaceHit) -> Self {
        PlaceOut {
            distance_m: Some(hit.distance_m.round()),
            bearing_deg: Some(hit.bearing_deg.round()),
            ..PlaceOut::from(&hit.place)
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Places {
    pub places: Vec<PlaceOut>,
    pub attribution: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct AddressOut {
    #[serde(flatten)]
    pub position: Point,
    pub found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub street: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neighborhood: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postcode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country_code: Option<String>,
    /// Kind of feature matched: `address`, `street`, `place`, …
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<String>,
    pub attribution: &'static str,
}

impl AddressOut {
    pub fn new(point: LatLon, result: &ReverseGeocode) -> Self {
        let best = result.best();
        let c = best.map(|b| &b.context);
        AddressOut {
            position: point.into(),
            found: best.is_some(),
            full_address: result.label(),
            address: best.and_then(|b| {
                b.context.address.clone().or_else(|| (b.feature_type == "address").then(|| b.name.clone()))
            }),
            street: c.and_then(|c| c.street.clone()),
            neighborhood: c.and_then(|c| c.neighborhood.clone()),
            postcode: c.and_then(|c| c.postcode.clone()),
            city: c.and_then(|c| c.city().map(str::to_owned)),
            region: c.and_then(|c| c.region.clone()),
            country: c.and_then(|c| c.country.clone()),
            country_code: c.and_then(|c| c.country_code.clone()),
            matched: best.map(|b| b.feature_type.clone()),
            attribution: MAPBOX_ATTRIBUTION,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LocationOut {
    #[serde(flatten)]
    pub position: Point,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accuracy_m: Option<f64>,
    /// IP-based or coarser than 1 km.
    pub approximate: bool,
    /// What the position is based on (`satellite (GNSS)`, `Wi-Fi`, …).
    pub source: String,
    pub provider: String,
    pub time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub altitude_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_mps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub course_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

impl From<&Fix> for LocationOut {
    fn from(f: &Fix) -> Self {
        LocationOut {
            position: f.position.into(),
            accuracy_m: f.accuracy_m,
            approximate: f.is_approximate(),
            source: f.source.label().to_owned(),
            provider: f.provider.label().to_owned(),
            time: time(f.timestamp),
            altitude_m: f.altitude_m,
            speed_mps: f.speed_mps,
            course_deg: f.course_deg,
            address: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StepOut {
    pub instruction: String,
    pub distance_m: f64,
    pub duration_s: f64,
    #[serde(flatten)]
    pub position: Point,
}

#[derive(Debug, Clone, Serialize)]
pub struct LegOut {
    /// `WALK`, `BUS`, `TRAM`, `SUBWAY`, `RAIL`, …
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headsign: Option<String>,
    pub from: String,
    pub to: String,
    pub departure: String,
    pub arrival: String,
    pub realtime: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_min: Option<i64>,
    pub cancelled: bool,
    pub stops: usize,
}

impl From<&TransitLeg> for LegOut {
    fn from(l: &TransitLeg) -> Self {
        LegOut {
            mode: l.mode.clone(),
            line: l.line.clone(),
            headsign: l.headsign.clone(),
            from: l.from.name.clone(),
            to: l.to.name.clone(),
            departure: time(l.departure),
            arrival: time(l.arrival),
            realtime: l.realtime,
            delay_min: l.delay_min(),
            cancelled: l.cancelled,
            stops: if l.is_walk() { 0 } else { l.intermediate_stops + 1 },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RouteOut {
    /// `driving`, `driving-traffic`, `walking`, `cycling` or `transit`.
    pub mode: String,
    pub provider: &'static str,
    pub summary: String,
    pub distance_m: f64,
    pub duration_s: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub departure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arrival: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfers: Option<u32>,
    pub steps: Vec<StepOut>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub legs: Vec<LegOut>,
}

impl From<&Route> for RouteOut {
    fn from(r: &Route) -> Self {
        RouteOut {
            mode: r.mode.id().to_owned(),
            provider: r.provider,
            summary: r.summary.clone(),
            distance_m: r.distance_m.round(),
            duration_s: r.duration_s.round(),
            departure: r.departure.map(time),
            arrival: r.arrival.map(time),
            transfers: r.transfers,
            steps: r
                .steps
                .iter()
                .map(|s| StepOut {
                    instruction: s.instruction.clone(),
                    distance_m: s.distance_m.round(),
                    duration_s: s.duration_s.round(),
                    position: s.location.into(),
                })
                .collect(),
            legs: r.legs.iter().map(LegOut::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Routes {
    pub from: NamedPoint,
    pub to: NamedPoint,
    pub routes: Vec<RouteOut>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    pub attribution: &'static str,
}

/// A point and the name it was given or found under.
#[derive(Debug, Clone, Serialize)]
pub struct NamedPoint {
    pub name: String,
    #[serde(flatten)]
    pub position: Point,
}

#[derive(Debug, Clone, Serialize)]
pub struct DepartureOut {
    pub stop: String,
    #[serde(flatten)]
    pub stop_position: Point,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headsign: Option<String>,
    pub time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled: Option<String>,
    pub realtime: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_min: Option<i64>,
    pub cancelled: bool,
}

impl From<&Departure> for DepartureOut {
    fn from(d: &Departure) -> Self {
        DepartureOut {
            stop: d.stop.clone(),
            stop_position: d.stop_position.into(),
            mode: d.mode.clone(),
            line: d.line.clone(),
            headsign: d.headsign.clone(),
            time: time(d.time),
            scheduled: d.scheduled.map(time),
            realtime: d.realtime,
            delay_min: d.delay_min(),
            cancelled: d.cancelled,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Departures {
    #[serde(flatten)]
    pub center: Point,
    pub radius_m: u32,
    pub departures: Vec<DepartureOut>,
    pub attribution: &'static str,
}

impl Departures {
    pub fn new(center: LatLon, radius_m: u32, departures: &[Departure]) -> Self {
        Departures {
            center: center.into(),
            radius_m,
            departures: departures.iter().map(DepartureOut::from).collect(),
            attribution: transitous::ATTRIBUTION,
        }
    }
}

/// A link read and the links made for its position.
#[derive(Debug, Clone, Serialize)]
pub struct LinkOut {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Links to the position, by format (`openstreetmap`, `google`, `apple`, `geo`).
    pub links: std::collections::BTreeMap<&'static str, String>,
}

impl LinkOut {
    pub fn new(target: &LinkTarget) -> Self {
        let links = target
            .position
            .map(|p| {
                LinkFormat::ALL
                    .into_iter()
                    .map(|f| (f.label(), f.link(p, target.zoom.unwrap_or(16.0), target.query.as_deref())))
                    .collect()
            })
            .unwrap_or_default();
        LinkOut { position: target.position.map(Point::from), zoom: target.zoom, query: target.query.clone(), links }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FavoriteOut {
    pub name: String,
    #[serde(flatten)]
    pub position: Point,
    pub created: i64,
}

impl From<&Favorite> for FavoriteOut {
    fn from(f: &Favorite) -> Self {
        FavoriteOut { name: f.name.clone(), position: f.position.into(), created: f.created }
    }
}

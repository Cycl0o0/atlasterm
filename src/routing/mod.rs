// SPDX-License-Identifier: AGPL-3.0-only
//! Route planning.
//!
//! Routes come from [`RouteProvider`]s. Mapbox Directions routes driving
//! (with or without live traffic), walking and cycling; Transitous routes
//! public transport. Without a provider for a mode, a request fails with
//! [`RoutingError::Unsupported`] instead of returning a route for another
//! mode.

use crate::api::directions::{self, DirectionsRequest, Profile};
use crate::api::mapbox::{ApiError, MapboxClient};
pub use crate::api::transitous::Leg as TransitLeg;
use crate::api::transitous::{Itinerary, TransitClient};
use crate::utils::LatLon;
use crate::utils::format::{self, Units};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// Mode of transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TravelMode {
    #[default]
    Driving,
    DrivingTraffic,
    Walking,
    Cycling,
    Transit,
}

impl TravelMode {
    pub const ALL: [TravelMode; 5] = [
        TravelMode::Driving,
        TravelMode::DrivingTraffic,
        TravelMode::Walking,
        TravelMode::Cycling,
        TravelMode::Transit,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TravelMode::Driving => "Driving",
            TravelMode::DrivingTraffic => "Driving (live traffic)",
            TravelMode::Walking => "Walking",
            TravelMode::Cycling => "Cycling",
            TravelMode::Transit => "Public transport",
        }
    }

    pub fn next(self) -> TravelMode {
        let i = Self::ALL.iter().position(|m| *m == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    /// The name used in the configuration and on the command line.
    pub fn id(self) -> &'static str {
        match self {
            TravelMode::Driving => "driving",
            TravelMode::DrivingTraffic => "driving-traffic",
            TravelMode::Walking => "walking",
            TravelMode::Cycling => "cycling",
            TravelMode::Transit => "transit",
        }
    }
}

impl std::str::FromStr for TravelMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim().to_ascii_lowercase();
        let alias = match s.as_str() {
            "car" | "drive" => "driving",
            "traffic" => "driving-traffic",
            "walk" | "foot" => "walking",
            "bike" | "bicycle" => "cycling",
            "public-transport" | "public_transport" | "pt" | "bus" | "train" => "transit",
            other => other,
        };
        TravelMode::ALL.into_iter().find(|m| m.id() == alias).ok_or_else(|| {
            format!("unknown travel mode {s:?} (expected driving, driving-traffic, walking, cycling or transit)")
        })
    }
}

/// A maneuver as reported by the routing service (`turn` + `left`, …).
#[derive(Debug, Clone, PartialEq)]
pub struct Maneuver {
    pub kind: String,
    pub modifier: Option<String>,
}

impl Maneuver {
    /// Arrow symbol for the maneuver; ASCII when `ascii` is set.
    pub fn symbol(&self, ascii: bool) -> &'static str {
        let m = self.modifier.as_deref().unwrap_or("straight");
        match (self.kind.as_str(), m) {
            ("walk", _) => {
                if ascii {
                    "."
                } else {
                    "⋯"
                }
            }
            ("transit", _) => {
                if ascii {
                    "T"
                } else {
                    "▣"
                }
            }
            ("depart", _) => {
                if ascii {
                    "o"
                } else {
                    "●"
                }
            }
            ("arrive", _) => {
                if ascii {
                    "X"
                } else {
                    "◎"
                }
            }
            ("roundabout" | "rotary" | "roundabout turn" | "exit roundabout" | "exit rotary", _) => {
                if ascii {
                    "@"
                } else {
                    "⟳"
                }
            }
            (_, "uturn") => {
                if ascii {
                    "U"
                } else {
                    "↶"
                }
            }
            (_, "sharp right") | (_, "right") => {
                if ascii {
                    ">"
                } else {
                    "→"
                }
            }
            (_, "slight right") => {
                if ascii {
                    "/"
                } else {
                    "↗"
                }
            }
            (_, "sharp left") | (_, "left") => {
                if ascii {
                    "<"
                } else {
                    "←"
                }
            }
            (_, "slight left") => {
                if ascii {
                    "\\"
                } else {
                    "↖"
                }
            }
            _ => {
                if ascii {
                    "^"
                } else {
                    "↑"
                }
            }
        }
    }
}

/// One instruction of a route.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteStep {
    pub instruction: String,
    pub maneuver: Maneuver,
    pub distance_m: f64,
    pub duration_s: f64,
    /// Where the maneuver takes place.
    pub location: LatLon,
    pub bearing_after: Option<f64>,
    /// How this step is travelled as reported by the service (`driving`,
    /// `walking`, `cycling`, `pushing bike`, `ferry`, …).
    pub travel: Option<String>,
    /// Spoken instructions: what to say, and how many meters before the end
    /// of this step (the next maneuver) to say it.
    pub voice: Vec<(f64, String)>,
}

/// A computed route.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub mode: TravelMode,
    pub provider: &'static str,
    pub distance_m: f64,
    pub duration_s: f64,
    pub summary: String,
    pub geometry: Vec<LatLon>,
    pub steps: Vec<RouteStep>,
    /// Public transport: the walks and rides, in order (empty otherwise).
    pub legs: Vec<TransitLeg>,
    /// Timed itineraries (public transport) leave and arrive at set times.
    pub departure: Option<jiff::Timestamp>,
    pub arrival: Option<jiff::Timestamp>,
    pub transfers: Option<u32>,
}

impl Route {
    /// `12 km · 18 min`, or `08:12–08:39 · 27 min · 1 transfer`.
    pub fn headline(&self, units: Units) -> String {
        match (self.departure, self.arrival) {
            (Some(d), Some(a)) => {
                let transfers = match self.transfers.unwrap_or(0) {
                    0 => "direct".to_owned(),
                    1 => "1 transfer".to_owned(),
                    n => format!("{n} transfers"),
                };
                format!(
                    "{}–{} · {} · {transfers}",
                    format::local_time_hm(d),
                    format::local_time_hm(a),
                    format::duration(self.duration_s)
                )
            }
            _ => format!("{} · {}", format::distance(self.distance_m, units), format::duration(self.duration_s)),
        }
    }
}

/// What to route.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteRequest {
    pub origin: LatLon,
    pub destination: LatLon,
    pub mode: TravelMode,
    pub alternatives: bool,
    pub language: String,
    pub units: Units,
}

/// Routes plus remarks worth showing to the user.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutePlan {
    pub routes: Vec<Route>,
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RoutingError {
    #[error("{mode} routing is not available: {reason}")]
    Unsupported { mode: &'static str, reason: String },
    #[error("origin and destination are the same point")]
    SamePoint,
    #[error("{0}")]
    Api(#[from] ApiError),
}

type RouteFuture<'a> = Pin<Box<dyn Future<Output = Result<RoutePlan, RoutingError>> + Send + 'a>>;

/// A routing service.
pub trait RouteProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn supports(&self, mode: TravelMode) -> bool;
    fn route<'a>(&'a self, request: &'a RouteRequest) -> RouteFuture<'a>;
}

/// Routing with the Mapbox Directions API.
pub struct MapboxRouter {
    client: MapboxClient,
}

impl MapboxRouter {
    pub fn new(client: MapboxClient) -> Self {
        Self { client }
    }
}

/// Snapping farther than this from the requested point is reported.
const SNAP_WARNING_M: f64 = 250.0;

impl RouteProvider for MapboxRouter {
    fn name(&self) -> &'static str {
        "Mapbox Directions"
    }

    fn supports(&self, mode: TravelMode) -> bool {
        Profile::for_mode(mode).is_some()
    }

    fn route<'a>(&'a self, request: &'a RouteRequest) -> RouteFuture<'a> {
        Box::pin(async move {
            let profile = Profile::for_mode(request.mode).ok_or(RoutingError::Unsupported {
                mode: request.mode.label(),
                reason: "Mapbox Directions has no such profile".into(),
            })?;
            let api_request = DirectionsRequest {
                profile,
                mode: request.mode,
                waypoints: vec![request.origin, request.destination],
                alternatives: request.alternatives,
                language: request.language.clone(),
                units: request.units,
            };
            let result = directions::directions(&self.client, &api_request).await?;
            let mut notices = Vec::new();
            if request.alternatives && !profile.supports_alternatives() {
                notices.push("Mapbox does not provide alternative routes for walking.".to_owned());
            } else if request.alternatives && result.routes.len() == 1 {
                notices.push("No alternative route was found.".to_owned());
            }
            for (label, distance) in ["Origin", "Destination"].iter().zip(&result.snap_distances) {
                if *distance > SNAP_WARNING_M {
                    notices.push(format!(
                        "{label} is {} from the nearest road or path usable for {}.",
                        format::distance(*distance, Units::Metric),
                        request.mode.label().to_lowercase()
                    ));
                }
            }
            Ok(RoutePlan { routes: result.routes, notices })
        })
    }
}

/// Public transport routing with Transitous.
pub struct TransitousRouter {
    client: TransitClient,
}

impl TransitousRouter {
    pub fn new(client: TransitClient) -> Self {
        Self { client }
    }
}

/// Length of a polyline in meters.
fn length_m(points: &[LatLon]) -> f64 {
    points.windows(2).map(|w| crate::utils::geodesy::distance_m(w[0], w[1])).sum()
}

/// One instruction per leg: walk to …, take … towards …, get off at ….
fn leg_step(leg: &TransitLeg, distance_m: f64) -> RouteStep {
    let instruction = if leg.is_walk() {
        format!("Walk to {}", leg.to.name)
    } else {
        let towards = leg.headsign.as_ref().map(|h| format!(" towards {h}")).unwrap_or_default();
        let stops = match leg.intermediate_stops + 1 {
            1 => "1 stop".to_owned(),
            n => format!("{n} stops"),
        };
        let cancelled = if leg.cancelled { " (cancelled)" } else { "" };
        format!(
            "Take {}{towards} at {} from {}, get off at {} ({stops}){cancelled}",
            leg.title(),
            format::local_time_hm(leg.departure),
            leg.from.name,
            leg.to.name
        )
    };
    RouteStep {
        instruction,
        maneuver: Maneuver {
            kind: if leg.is_walk() { "walk".into() } else { "transit".into() },
            modifier: Some(leg.mode.to_lowercase()),
        },
        distance_m,
        duration_s: (leg.arrival.as_second() - leg.departure.as_second()).max(0) as f64,
        location: leg.from.position,
        bearing_after: None,
        travel: Some(leg.mode.to_lowercase()),
        voice: Vec::new(),
    }
}

/// An itinerary as a route: its rides as the summary, one step per leg and
/// a final arrival step.
pub fn itinerary_route(itinerary: Itinerary) -> Route {
    let mut geometry: Vec<LatLon> = Vec::new();
    let mut steps = Vec::new();
    let mut distance = 0.0;
    for leg in &itinerary.legs {
        let leg_distance = leg.distance_m.unwrap_or_else(|| length_m(&leg.geometry));
        distance += leg_distance;
        steps.push(leg_step(leg, leg_distance));
        let skip = usize::from(geometry.last().is_some() && geometry.last() == leg.geometry.first());
        geometry.extend(leg.geometry.iter().skip(skip));
    }
    if let Some(last) = itinerary.legs.last() {
        steps.push(RouteStep {
            instruction: format!("Arrive at {}", last.to.name),
            maneuver: Maneuver { kind: "arrive".into(), modifier: None },
            distance_m: 0.0,
            duration_s: 0.0,
            location: last.to.position,
            bearing_after: None,
            travel: None,
            voice: Vec::new(),
        });
    }
    let rides: Vec<String> = itinerary.legs.iter().filter(|l| !l.is_walk()).map(TransitLeg::title).collect();
    Route {
        mode: TravelMode::Transit,
        provider: "Transitous",
        distance_m: distance,
        duration_s: itinerary.duration_s,
        summary: if rides.is_empty() { "Walk".to_owned() } else { rides.join(" → ") },
        geometry,
        steps,
        departure: Some(itinerary.departure),
        arrival: Some(itinerary.arrival),
        transfers: Some(itinerary.transfers),
        legs: itinerary.legs,
    }
}

impl RouteProvider for TransitousRouter {
    fn name(&self) -> &'static str {
        "Transitous"
    }

    fn supports(&self, mode: TravelMode) -> bool {
        mode == TravelMode::Transit
    }

    fn route<'a>(&'a self, request: &'a RouteRequest) -> RouteFuture<'a> {
        Box::pin(async move {
            let itineraries = self.client.plan(request.origin, request.destination, None).await?;
            if itineraries.is_empty() {
                return Err(RoutingError::Api(ApiError::NotFound(
                    "Transitous found no public transport connection".into(),
                )));
            }
            let routes: Vec<Route> = itineraries.into_iter().map(itinerary_route).collect();
            let mut notices = Vec::new();
            if routes.iter().any(|r| r.legs.iter().any(|l| l.cancelled)) {
                notices.push("Some connections include a cancelled ride.".to_owned());
            }
            if routes.iter().all(|r| r.legs.iter().all(TransitLeg::is_walk)) {
                notices.push("No public transport is faster than walking here.".to_owned());
            }
            notices.push(crate::api::transitous::ATTRIBUTION.to_owned());
            Ok(RoutePlan { routes, notices })
        })
    }
}

/// A planner with the available providers: Mapbox Directions with a Mapbox
/// client, Transitous with a transit client. `None` without either.
pub fn planner(mapbox: Option<MapboxClient>, transit: Option<TransitClient>) -> Option<RoutePlanner> {
    let mut providers: Vec<Arc<dyn RouteProvider>> = Vec::new();
    if let Some(client) = mapbox {
        providers.push(Arc::new(MapboxRouter::new(client)));
    }
    if let Some(client) = transit {
        providers.push(Arc::new(TransitousRouter::new(client)));
    }
    (!providers.is_empty()).then(|| RoutePlanner::new(providers))
}

/// Dispatches requests to the first provider that supports the mode.
#[derive(Clone)]
pub struct RoutePlanner {
    providers: Vec<Arc<dyn RouteProvider>>,
}

impl RoutePlanner {
    pub fn new(providers: Vec<Arc<dyn RouteProvider>>) -> Self {
        Self { providers }
    }

    /// Whether any provider can route this mode.
    pub fn supports(&self, mode: TravelMode) -> bool {
        self.providers.iter().any(|p| p.supports(mode))
    }

    /// Name of the provider that would route this mode.
    pub fn provider_name(&self, mode: TravelMode) -> Option<&'static str> {
        self.providers.iter().find(|p| p.supports(mode)).map(|p| p.name())
    }

    pub async fn plan(&self, request: &RouteRequest) -> Result<RoutePlan, RoutingError> {
        if crate::utils::geodesy::distance_m(request.origin, request.destination) < 1.0 {
            return Err(RoutingError::SamePoint);
        }
        let Some(provider) = self.providers.iter().find(|p| p.supports(request.mode)) else {
            let reason = if request.mode == TravelMode::Transit {
                "Mapbox Directions does not offer public transport routing and Transitous is \
                 turned off (transit.enabled)"
                    .to_owned()
            } else {
                "no configured routing provider supports it".to_owned()
            };
            return Err(RoutingError::Unsupported { mode: request.mode.label(), reason });
        };
        let mut plan = provider.route(request).await?;
        // A provider must never answer for another mode than requested.
        plan.routes.retain(|r| r.mode == request.mode);
        if plan.routes.is_empty() {
            return Err(RoutingError::Api(ApiError::NotFound("no route returned".into())));
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProvider;

    impl RouteProvider for FakeProvider {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn supports(&self, mode: TravelMode) -> bool {
            mode == TravelMode::Walking
        }
        fn route<'a>(&'a self, request: &'a RouteRequest) -> RouteFuture<'a> {
            Box::pin(async move {
                let route = |mode| Route {
                    mode,
                    provider: "fake",
                    distance_m: 10.0,
                    duration_s: 5.0,
                    summary: String::new(),
                    geometry: vec![request.origin, request.destination],
                    steps: Vec::new(),
                    legs: Vec::new(),
                    departure: None,
                    arrival: None,
                    transfers: None,
                };
                // Misbehaving on purpose: also returns a driving route.
                Ok(RoutePlan { routes: vec![route(TravelMode::Driving), route(request.mode)], notices: vec![] })
            })
        }
    }

    fn request(mode: TravelMode) -> RouteRequest {
        RouteRequest {
            origin: LatLon { lat: 44.8378, lon: -0.5792 },
            destination: LatLon { lat: 44.8256, lon: -0.5566 },
            mode,
            alternatives: true,
            language: "en".into(),
            units: Units::Metric,
        }
    }

    #[tokio::test]
    async fn transit_is_reported_as_unsupported() {
        let planner = RoutePlanner::new(vec![Arc::new(FakeProvider)]);
        let err = planner.plan(&request(TravelMode::Transit)).await.unwrap_err();
        assert!(matches!(err, RoutingError::Unsupported { mode: "Public transport", .. }));
        assert!(err.to_string().contains("does not offer public transport"));
        assert!(!planner.supports(TravelMode::Transit));
    }

    #[tokio::test]
    async fn routes_of_another_mode_are_dropped() {
        let planner = RoutePlanner::new(vec![Arc::new(FakeProvider)]);
        let plan = planner.plan(&request(TravelMode::Walking)).await.unwrap();
        assert_eq!(plan.routes.len(), 1);
        assert_eq!(plan.routes[0].mode, TravelMode::Walking);
    }

    #[tokio::test]
    async fn identical_points_are_rejected() {
        let planner = RoutePlanner::new(vec![Arc::new(FakeProvider)]);
        let mut r = request(TravelMode::Walking);
        r.destination = r.origin;
        assert_eq!(planner.plan(&r).await.unwrap_err(), RoutingError::SamePoint);
    }

    #[test]
    fn maneuver_symbols() {
        let m = |kind: &str, modifier: Option<&str>| Maneuver { kind: kind.into(), modifier: modifier.map(Into::into) };
        assert_eq!(m("turn", Some("left")).symbol(false), "←");
        assert_eq!(m("turn", Some("slight right")).symbol(true), "/");
        assert_eq!(m("arrive", None).symbol(false), "◎");
        assert_eq!(m("roundabout", Some("right")).symbol(false), "⟳");
        assert_eq!(m("continue", Some("uturn")).symbol(false), "↶");
        assert_eq!(m("new name", None).symbol(false), "↑");
    }

    #[test]
    fn mode_cycle_covers_all_modes() {
        let mut m = TravelMode::Driving;
        for _ in 0..TravelMode::ALL.len() {
            m = m.next();
        }
        assert_eq!(m, TravelMode::Driving);
    }
}

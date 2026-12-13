// SPDX-License-Identifier: AGPL-3.0-only
//! Route planning.
//!
//! Routes come from [`RouteProvider`]s. Mapbox Directions is the only
//! provider shipped: it routes driving (with or without live traffic),
//! walking and cycling. Mapbox has no public transport routing, so a transit
//! request fails with [`RoutingError::Unsupported`] instead of returning a
//! route for another mode. A transit-capable service can be added by
//! implementing [`RouteProvider`] and registering it in [`RoutePlanner`].

use crate::api::directions::{self, DirectionsRequest, Profile};
use crate::api::mapbox::{ApiError, MapboxClient};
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
}

impl Route {
    /// `12 km · 18 min`
    pub fn headline(&self, units: Units) -> String {
        format!("{} · {}", format::distance(self.distance_m, units), format::duration(self.duration_s))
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
                "Mapbox Directions does not offer public transport routing and no transit \
                 provider is configured"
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

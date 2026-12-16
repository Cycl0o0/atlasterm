// SPDX-License-Identifier: AGPL-3.0-only
//! Routes with the ArcGIS Routing service (`Route_World/solve`): driving,
//! with live traffic on request, and walking. The service has no cycling
//! and gives one route per request.

use crate::api::esri::{EsriClient, Host};
use crate::api::mapbox::ApiError;
use crate::routing::{Maneuver, Route, RouteRequest, RouteStep, TravelMode};
use crate::utils::{LatLon, geodesy, plain_text};
use serde::Deserialize;

const SOLVE: &str = "/arcgis/rest/services/World/Route/NAServer/Route_World/solve";
const TRAVEL_MODES: &str = "/arcgis/rest/services/World/Utilities/GPServer/GetTravelModes/execute";

/// The languages the service writes directions in.
const LANGUAGES: [&str; 40] = [
    "ar", "bg", "bs", "ca", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "he", "hr", "hu", "id", "it", "ja",
    "ko", "lt", "lv", "nb", "nl", "pl", "pt-BR", "pt-PT", "ro", "ru", "sk", "sl", "sr", "sv", "th", "tr", "uk", "vi",
    "zh-CN", "zh-HK", "zh-TW",
];

/// Whether the service routes `mode`.
pub fn supports(mode: TravelMode) -> bool {
    matches!(mode, TravelMode::Driving | TravelMode::DrivingTraffic | TravelMode::Walking)
}

/// The language of the directions: the one asked for when the service has
/// it, else English.
fn directions_language(tag: &str) -> &'static str {
    let tag = tag.trim().replace('_', "-");
    let primary = tag.split('-').next().unwrap_or_default();
    LANGUAGES
        .iter()
        .find(|code| code.eq_ignore_ascii_case(&tag))
        .or_else(|| LANGUAGES.iter().find(|code| code.eq_ignore_ascii_case(primary)))
        .copied()
        .unwrap_or("en")
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawSolution {
    routes: Option<RawFeatures<RawRouteAttributes, RawLine>>,
    #[serde(rename = "directionPoints")]
    points: Option<RawFeatures<RawPointAttributes, RawPoint>>,
    #[serde(rename = "directionLines")]
    lines: Option<RawFeatures<RawLineAttributes, serde::de::IgnoredAny>>,
}

#[derive(Debug, Deserialize)]
struct RawFeatures<A, G> {
    #[serde(default = "Vec::new")]
    features: Vec<RawFeature<A, G>>,
}

#[derive(Debug, Deserialize)]
struct RawFeature<A, G> {
    attributes: A,
    geometry: Option<G>,
}

/// Lengths are kilometers and times minutes; the time is that of the
/// travel mode (`Total_WalkTime` on foot).
#[derive(Debug, Deserialize)]
struct RawRouteAttributes {
    #[serde(rename = "Total_Kilometers")]
    kilometers: Option<f64>,
    #[serde(rename = "Total_TravelTime", alias = "Total_WalkTime")]
    minutes: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawLine {
    #[serde(default)]
    paths: Vec<Vec<[f64; 2]>>,
}

#[derive(Debug, Deserialize)]
struct RawPointAttributes {
    #[serde(rename = "ObjectID")]
    id: i64,
    #[serde(rename = "Sequence", default)]
    sequence: i64,
    #[serde(rename = "DirectionPointType", default)]
    kind: i64,
    #[serde(rename = "DisplayText", default)]
    text: String,
    /// The road the maneuver leads onto.
    #[serde(rename = "Name", default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawPoint {
    x: f64,
    y: f64,
}

/// The stretch that follows a direction point.
#[derive(Debug, Deserialize)]
struct RawLineAttributes {
    #[serde(rename = "DirectionPointID")]
    point: i64,
    #[serde(rename = "Meters", default)]
    meters: f64,
    #[serde(rename = "Minutes", default)]
    minutes: f64,
}

/// The maneuver of a direction point, in the words shared by the routing
/// services; `None` for what is no maneuver (events along the way).
fn maneuver(kind: i64) -> Option<Maneuver> {
    let (kind, modifier) = match kind {
        50 => ("arrive", None),
        51 => ("depart", None),
        102 => ("fork", Some("straight")),
        103 => ("roundabout", Some("straight")),
        104 | 203 | 303 => ("turn", Some("uturn")),
        200 => ("fork", Some("slight left")),
        201 => ("on ramp", Some("slight left")),
        202 => ("roundabout", Some("left")),
        204 => ("turn", Some("slight left")),
        205 | 207 | 208 => ("turn", Some("left")),
        206 => ("turn", Some("sharp left")),
        300 => ("fork", Some("slight right")),
        301 => ("on ramp", Some("slight right")),
        302 => ("roundabout", Some("right")),
        304 => ("turn", Some("slight right")),
        305 | 307 | 308 => ("turn", Some("right")),
        306 => ("turn", Some("sharp right")),
        // Events: a restriction passed, a boundary crossed, a landmark…
        1000.. => return None,
        // Straight on, ferries, doors, stairs and lifts.
        _ => ("continue", Some("straight")),
    };
    Some(Maneuver { kind: kind.to_owned(), modifier: modifier.map(str::to_owned) })
}

/// The two roads the most distance is covered on, in the order travelled.
fn summary(roads: &[(String, f64)]) -> String {
    let mut longest: Vec<usize> = (0..roads.len()).collect();
    longest.sort_by(|a, b| roads[*b].1.total_cmp(&roads[*a].1));
    longest.truncate(2);
    longest.sort_unstable();
    longest.into_iter().map(|i| roads[i].0.clone()).collect::<Vec<_>>().join(", ")
}

pub(crate) fn route(raw: RawSolution, mode: TravelMode) -> Result<Route, ApiError> {
    let invalid = |m: &str| ApiError::InvalidResponse(m.to_owned());
    let feature =
        raw.routes.and_then(|r| r.features.into_iter().next()).ok_or_else(|| invalid("no route in the answer"))?;
    let geometry: Vec<LatLon> = feature
        .geometry
        .map(|g| g.paths)
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .filter_map(|[x, y]| LatLon::new(y, x).ok())
        .collect();
    if geometry.len() < 2 {
        return Err(invalid("route without a line"));
    }
    let lines = raw.lines.map(|l| l.features).unwrap_or_default();
    let mut points = raw.points.map(|p| p.features).unwrap_or_default();
    points.sort_by_key(|p| p.attributes.sequence);
    let mut steps: Vec<RouteStep> = Vec::new();
    let mut roads: Vec<(String, f64)> = Vec::new();
    let travel = if mode == TravelMode::Walking { "walking" } else { "driving" };
    for point in points {
        let a = point.attributes;
        let (Some(mut maneuver), Some(at)) = (maneuver(a.kind), point.geometry) else { continue };
        let Ok(location) = LatLon::new(at.y, at.x) else { continue };
        let (meters, minutes) = lines
            .iter()
            .filter(|l| l.attributes.point == a.id)
            .fold((0.0, 0.0), |sum, l| (sum.0 + l.attributes.meters.max(0.0), sum.1 + l.attributes.minutes.max(0.0)));
        if let Some(road) = a.name.as_deref().map(plain_text).filter(|n| !n.is_empty())
            && meters > 0.0
        {
            match roads.iter_mut().find(|(name, _)| *name == road) {
                Some((_, length)) => *length += meters,
                None => roads.push((road, meters)),
            }
        }
        // The service first names the start ("Start at A"), then gives the
        // way to take from it: that second line is the departure.
        if let Some(previous) = steps.last()
            && steps.len() == 1
            && previous.maneuver.kind == "depart"
            && previous.distance_m == 0.0
            && maneuver.kind != "arrive"
        {
            maneuver = Maneuver { kind: "depart".to_owned(), modifier: None };
            steps.clear();
        }
        steps.push(RouteStep {
            instruction: plain_text(&a.text),
            maneuver,
            distance_m: meters,
            duration_s: minutes * 60.0,
            location,
            bearing_after: None,
            travel: Some(travel.to_owned()),
            voice: Vec::new(),
        });
    }
    if steps.is_empty() {
        return Err(invalid("route without directions"));
    }
    let attributes = feature.attributes;
    Ok(Route {
        mode,
        provider: "ArcGIS Routing",
        distance_m: attributes.kilometers.unwrap_or(0.0) * 1_000.0,
        duration_s: attributes.minutes.unwrap_or(0.0) * 60.0,
        summary: summary(&roads),
        geometry,
        steps,
        legs: Vec::new(),
        departure: None,
        arrival: None,
        transfers: None,
    })
}

/// The settings of the service's travel mode for walking, which a request
/// on foot must carry whole. They are asked of the service.
pub(crate) async fn walking_mode(client: &EsriClient) -> Result<String, ApiError> {
    #[derive(Deserialize)]
    struct Reply {
        #[serde(default)]
        results: Vec<Parameter>,
    }
    #[derive(Deserialize)]
    struct Parameter {
        #[serde(rename = "paramName", default)]
        name: String,
        value: Option<serde_json::Value>,
    }
    #[derive(Deserialize)]
    struct Modes {
        #[serde(default)]
        features: Vec<Mode>,
    }
    #[derive(Deserialize)]
    struct Mode {
        attributes: ModeAttributes,
    }
    #[derive(Deserialize)]
    struct ModeAttributes {
        #[serde(rename = "TravelMode")]
        settings: Option<String>,
    }
    #[derive(Deserialize)]
    struct Settings {
        #[serde(rename = "type", default)]
        kind: String,
        #[serde(rename = "impedanceAttributeName", default)]
        impedance: String,
    }
    let reply: Reply = client.get_json(Host::Route, TRAVEL_MODES, &[("f", "json".to_owned())]).await?;
    let modes: Vec<String> = reply
        .results
        .into_iter()
        .filter(|p| p.name == "supportedTravelModes")
        .filter_map(|p| serde_json::from_value::<Modes>(p.value?).ok())
        .flat_map(|m| m.features)
        .filter_map(|m| m.attributes.settings)
        .collect();
    // On foot, by time rather than by distance.
    let walking = |by_time: bool| {
        modes.iter().find(|text| {
            serde_json::from_str::<Settings>(text)
                .is_ok_and(|s| s.kind == "WALK" && (!by_time || s.impedance.contains("Time")))
        })
    };
    walking(true)
        .or_else(|| walking(false))
        .cloned()
        .ok_or_else(|| ApiError::InvalidResponse("the routing service names no travel mode for walking".into()))
}

/// The query of a route request. The stops are named `A` and `B`: the
/// last direction names the destination ("Finish at B, on the left").
fn query(request: &RouteRequest, walking: Option<String>) -> Vec<(&'static str, String)> {
    let stop = |p: LatLon, name: &str| serde_json::json!({ "geometry": { "x": p.lon, "y": p.lat }, "attributes": { "Name": name } });
    let stops = serde_json::json!({ "features": [stop(request.origin, "A"), stop(request.destination, "B")] });
    let mut query = vec![
        ("f", "json".to_owned()),
        ("stops", stops.to_string()),
        ("returnRoutes", "true".to_owned()),
        ("returnStops", "false".to_owned()),
        ("returnDirections", "true".to_owned()),
        // The maneuvers as points, with the stretch after each.
        ("directionsOutputType", "esriDOTFeatureSets".to_owned()),
        ("directionsLanguage", directions_language(&request.language).to_owned()),
        ("directionsLengthUnits", "esriNAUMeters".to_owned()),
        ("outSR", "4326".to_owned()),
    ];
    if let Some(settings) = walking {
        query.push(("travelMode", settings));
    }
    // With a start time, the traffic of that time is counted; without
    // one, the usual speeds of the roads.
    if request.mode == TravelMode::DrivingTraffic {
        query.push(("startTime", "now".to_owned()));
    }
    query
}

/// The route from `request.origin` to `request.destination`.
pub async fn routes(client: &EsriClient, request: &RouteRequest) -> Result<Vec<Route>, ApiError> {
    if !supports(request.mode) {
        return Err(ApiError::InvalidRequest("the ArcGIS Routing service has no such travel mode".into()));
    }
    let walking = match request.mode {
        TravelMode::Walking => Some(client.walking_mode().await?),
        _ => None,
    };
    let raw: RawSolution = match client.get_json(Host::Route, SOLVE, &query(request, walking)).await {
        Ok(raw) => raw,
        // A stop too far from any road, or no way between the stops.
        Err(ApiError::InvalidRequest(why)) => return Err(ApiError::NotFound(format!("Esri found no route ({why})"))),
        Err(e) => return Err(e),
    };
    let route = route(raw, request.mode)?;
    // The bearing after each maneuver, from the line of the route.
    Ok(vec![with_bearings(route)])
}

/// Fills the direction taken after each maneuver, read on the route's line.
fn with_bearings(mut route: Route) -> Route {
    let line = &route.geometry;
    let mut from = 0;
    for step in &mut route.steps {
        // The vertex of the line nearest the maneuver, not before the last one.
        let nearest = line[from..]
            .iter()
            .enumerate()
            .min_by(|a, b| {
                geodesy::distance_m(*a.1, step.location).total_cmp(&geodesy::distance_m(*b.1, step.location))
            })
            .map(|(i, _)| from + i);
        if let Some(i) = nearest {
            from = i;
            step.bearing_after = line.get(i + 1).map(|next| geodesy::bearing_deg(line[i], *next));
        }
    }
    route
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like the service's answers; the content is made up.
    pub(crate) const SOLUTION: &str = r#"{"checksum": "x", "requestID": "y",
      "routes": {"fieldAliases": {}, "geometryType": "esriGeometryPolyline", "spatialReference": {"wkid": 4326},
        "features": [{"attributes": {"ObjectID": 1, "Name": "A - B", "Total_TravelTime": 2.5, "Total_Kilometers": 0.9,
                                     "Total_Miles": 0.56, "Shape_Length": 0.01},
                      "geometry": {"paths": [[[8.0, 50.0], [8.002, 50.0], [8.002, 50.003]], [[8.002, 50.003], [8.01, 50.003]]]}}]},
      "directionPoints": {"geometryType": "esriGeometryPoint", "features": [
        {"attributes": {"ObjectID": 1, "RouteID": 1, "Sequence": 1, "StopID": 1, "DirectionPointType": 51,
                        "DisplayText": "Start at A", "Name": "A", "Azimuth": 0}, "geometry": {"x": 8.0, "y": 50.0}},
        {"attributes": {"ObjectID": 2, "RouteID": 1, "Sequence": 2, "DirectionPointType": 52,
                        "DisplayText": "Go east on Rue A toward Rue B", "Name": "Rue A", "Azimuth": 90}, "geometry": {"x": 8.0, "y": 50.0}},
        {"attributes": {"ObjectID": 4, "RouteID": 1, "Sequence": 4, "DirectionPointType": 305,
                        "DisplayText": "Turn right on Rue C\u001b[31m", "Name": "Rue C"}, "geometry": {"x": 8.002, "y": 50.003}},
        {"attributes": {"ObjectID": 3, "RouteID": 1, "Sequence": 3, "DirectionPointType": 205,
                        "DisplayText": "Turn left on Rue B", "Name": "Rue B"}, "geometry": {"x": 8.002, "y": 50.0}},
        {"attributes": {"ObjectID": 5, "RouteID": 1, "Sequence": 5, "DirectionPointType": 1006,
                        "DisplayText": "A restriction is passed"}, "geometry": {"x": 8.005, "y": 50.003}},
        {"attributes": {"ObjectID": 6, "RouteID": 1, "Sequence": 6, "StopID": 2, "DirectionPointType": 50,
                        "DisplayText": "Finish at B, on the left", "Name": "B"}, "geometry": {"x": 8.01, "y": 50.003}}]},
      "directionLines": {"geometryType": "esriGeometryPolyline", "features": [
        {"attributes": {"ObjectID": 1, "DirectionPointID": 2, "DirectionLineType": 1, "Meters": 143.0, "Minutes": 0.4},
         "geometry": {"paths": [[[8.0, 50.0], [8.002, 50.0]]]}},
        {"attributes": {"ObjectID": 2, "DirectionPointID": 3, "DirectionLineType": 1, "Meters": 334.0, "Minutes": 0.9}},
        {"attributes": {"ObjectID": 3, "DirectionPointID": 4, "DirectionLineType": 1, "Meters": 400.0, "Minutes": 1.0}},
        {"attributes": {"ObjectID": 4, "DirectionPointID": 4, "DirectionLineType": 1, "Meters": 23.0, "Minutes": 0.2}}]},
      "messages": [{"type": 50, "description": "A note", "code": -1}]}"#;

    #[test]
    fn converts_routes() {
        let raw: RawSolution = serde_json::from_str(SOLUTION).unwrap();
        let r = with_bearings(route(raw, TravelMode::Driving).unwrap());
        assert_eq!((r.provider, r.mode), ("ArcGIS Routing", TravelMode::Driving));
        assert_eq!((r.distance_m, r.duration_s, r.geometry.len()), (900.0, 150.0, 5));
        // The line naming the start gives way to the first way to take; an
        // event along the way is no step; the steps are in their order.
        let texts: Vec<&str> = r.steps.iter().map(|s| s.instruction.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Go east on Rue A toward Rue B",
                "Turn left on Rue B",
                "Turn right on Rue C[31m",
                "Finish at B, on the left"
            ]
        );
        let kinds: Vec<(&str, Option<&str>)> =
            r.steps.iter().map(|s| (s.maneuver.kind.as_str(), s.maneuver.modifier.as_deref())).collect();
        assert_eq!(kinds, [("depart", None), ("turn", Some("left")), ("turn", Some("right")), ("arrive", None)]);
        // The stretches after a maneuver are added up; times are seconds.
        assert_eq!((r.steps[0].distance_m, r.steps[0].duration_s), (143.0, 24.0));
        assert_eq!((r.steps[2].distance_m, r.steps[2].duration_s), (423.0, 72.0));
        assert_eq!(r.steps[3].distance_m, 0.0);
        assert_eq!(r.steps[1].location, LatLon { lat: 50.0, lon: 8.002 });
        // East, then north at the first turn.
        assert!((r.steps[0].bearing_after.unwrap() - 90.0).abs() < 1.0);
        assert!(r.steps[1].bearing_after.unwrap().abs() < 1.0);
        assert_eq!(r.steps[0].travel.as_deref(), Some("driving"));
        // The two longest roads, in the order travelled.
        assert_eq!(r.summary, "Rue B, Rue C");
    }

    #[test]
    fn walking_times_and_broken_answers() {
        let walk = r#"{"routes": {"features": [{"attributes": {"Total_WalkTime": 30.0, "Total_Kilometers": 2.5},
              "geometry": {"paths": [[[8.0, 50.0], [8.01, 50.0]]]}}]},
            "directionPoints": {"features": [
              {"attributes": {"ObjectID": 1, "Sequence": 1, "DirectionPointType": 51, "DisplayText": "Start at A"},
               "geometry": {"x": 8.0, "y": 50.0}},
              {"attributes": {"ObjectID": 2, "Sequence": 2, "DirectionPointType": 50, "DisplayText": "Finish at B"},
               "geometry": {"x": 8.01, "y": 50.0}}]},
            "directionLines": {"features": []}}"#;
        let r = route(serde_json::from_str(walk).unwrap(), TravelMode::Walking).unwrap();
        assert_eq!((r.duration_s, r.distance_m), (1_800.0, 2_500.0));
        // A start right before the arrival stays the departure.
        assert_eq!(r.steps.len(), 2);
        assert_eq!((r.steps[0].maneuver.kind.as_str(), r.steps[0].travel.as_deref()), ("depart", Some("walking")));
        for broken in [
            r#"{"routes": {"features": []}}"#,
            r#"{"routes": {"features": [{"attributes": {}, "geometry": {"paths": [[[8.0, 50.0]]]}}]}}"#,
            r#"{"routes": {"features": [{"attributes": {}, "geometry": {"paths": [[[8.0, 50.0], [8.1, 50.0]]]}}]}}"#,
        ] {
            assert!(route(serde_json::from_str(broken).unwrap(), TravelMode::Driving).is_err(), "{broken}");
        }
    }

    #[test]
    fn requests_and_words() {
        let request = |mode| RouteRequest {
            origin: LatLon { lat: 44.8378, lon: -0.5792 },
            destination: LatLon { lat: 44.8259, lon: -0.5566 },
            mode,
            alternatives: true,
            language: "pt_br".into(),
            units: crate::utils::format::Units::Metric,
        };
        let get = |q: &[(&str, String)], key: &str| q.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone());
        let q = query(&request(TravelMode::Driving), None);
        let stops: serde_json::Value = serde_json::from_str(&get(&q, "stops").unwrap()).unwrap();
        assert_eq!(stops["features"][0]["geometry"]["x"], -0.5792);
        assert_eq!(stops["features"][1]["attributes"]["Name"], "B");
        assert_eq!(get(&q, "directionsLanguage").as_deref(), Some("pt-BR"));
        assert_eq!(get(&q, "directionsOutputType").as_deref(), Some("esriDOTFeatureSets"));
        assert!(get(&q, "startTime").is_none() && get(&q, "travelMode").is_none());
        assert_eq!(get(&query(&request(TravelMode::DrivingTraffic), None), "startTime").as_deref(), Some("now"));
        let q = query(&request(TravelMode::Walking), Some("{\"type\":\"WALK\"}".into()));
        assert_eq!(get(&q, "travelMode").as_deref(), Some("{\"type\":\"WALK\"}"));
        assert_eq!(
            (directions_language("fr-CA"), directions_language("eo"), directions_language("ZH_tw")),
            ("fr", "en", "zh-TW")
        );
        assert!(supports(TravelMode::Walking) && !supports(TravelMode::Cycling) && !supports(TravelMode::Transit));
        let words = |kind| maneuver(kind).map(|m| (m.kind, m.modifier.unwrap_or_default()));
        assert_eq!(words(204), Some(("turn".into(), "slight left".into())));
        assert_eq!(words(306), Some(("turn".into(), "sharp right".into())));
        assert_eq!(words(104), Some(("turn".into(), "uturn".into())));
        assert_eq!(words(302), Some(("roundabout".into(), "right".into())));
        assert_eq!(words(300), Some(("fork".into(), "slight right".into())));
        assert_eq!(words(152), Some(("continue".into(), "straight".into())));
        assert_eq!(words(1005), None);
    }
}

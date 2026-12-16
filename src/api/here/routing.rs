// SPDX-License-Identifier: AGPL-3.0-only
//! HERE Routing API v8: routes by car (with or without live traffic), on
//! foot and by bike, with localized instructions.

use super::{HereClient, Host, lat_lng, polyline};
use crate::api::mapbox::ApiError;
use crate::routing::{Maneuver, Route, RouteRequest, RouteStep, TravelMode};
use crate::utils::format::Units;
use crate::utils::{LatLon, geodesy, plain_text};
use serde::Deserialize;

/// Alternatives asked for (HERE can give up to six).
const ALTERNATIVES: u8 = 2;

/// Routes, the distance each end was moved to reach the road network, and
/// what HERE remarks about the routes.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutingResult {
    pub routes: Vec<Route>,
    /// Meters between the requested origin and destination and where the
    /// route starts and ends.
    pub snap_distances: [f64; 2],
    pub notices: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawResponse {
    #[serde(default)]
    routes: Vec<RawRoute>,
    #[serde(default)]
    notices: Vec<RawNotice>,
}

#[derive(Debug, Deserialize)]
struct RawNotice {
    title: Option<String>,
    code: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawRoute {
    #[serde(default)]
    sections: Vec<RawSection>,
    #[serde(default)]
    notices: Vec<RawNotice>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSection {
    #[serde(default)]
    actions: Vec<RawAction>,
    #[serde(default)]
    turn_by_turn_actions: Vec<RawTurn>,
    departure: Option<RawEnd>,
    arrival: Option<RawEnd>,
    summary: Option<RawSummary>,
    polyline: Option<String>,
    transport: Option<RawTransport>,
    #[serde(default)]
    notices: Vec<RawNotice>,
}

#[derive(Debug, Deserialize)]
struct RawSummary {
    duration: f64,
    length: f64,
}

#[derive(Debug, Deserialize)]
struct RawTransport {
    mode: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawEnd {
    place: Option<RawPlace>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPlace {
    location: Option<RawPosition>,
    original_location: Option<RawPosition>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
struct RawPosition {
    lat: f64,
    lng: f64,
}

impl From<RawPosition> for LatLon {
    fn from(p: RawPosition) -> Self {
        LatLon { lat: p.lat, lon: p.lng }
    }
}

#[derive(Debug, Deserialize)]
struct RawAction {
    action: String,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    length: f64,
    #[serde(default)]
    instruction: String,
    /// Index, in the section's line, of the point where this happens.
    #[serde(default)]
    offset: usize,
    direction: Option<String>,
    severity: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTurn {
    #[serde(default)]
    length: f64,
    next_road: Option<RawRoad>,
}

#[derive(Debug, Deserialize)]
struct RawRoad {
    #[serde(default)]
    name: Vec<RawName>,
    #[serde(default)]
    number: Vec<RawName>,
}

#[derive(Debug, Deserialize)]
struct RawName {
    value: Option<String>,
}

/// HERE's word for the way of travelling.
fn transport_mode(mode: TravelMode) -> Option<&'static str> {
    match mode {
        TravelMode::Driving | TravelMode::DrivingTraffic => Some("car"),
        TravelMode::Walking => Some("pedestrian"),
        TravelMode::Cycling => Some("bicycle"),
        TravelMode::Transit => None,
    }
}

/// Whether HERE Routing covers `mode`.
pub fn supports(mode: TravelMode) -> bool {
    transport_mode(mode).is_some()
}

/// The maneuver in the words shared by the routing services.
fn maneuver(action: &RawAction) -> Maneuver {
    let side = action.direction.as_deref().filter(|d| matches!(*d, "left" | "right"));
    let turn = |default: &str| {
        Some(match (side, action.severity.as_deref()) {
            (Some(side), Some("light")) => format!("slight {side}"),
            (Some(side), Some("heavy")) => format!("sharp {side}"),
            (Some(side), _) => side.to_owned(),
            (None, _) => default.to_owned(),
        })
    };
    let slight = || Some(side.map_or("straight".to_owned(), |s| format!("slight {s}")));
    let (kind, modifier) = match action.action.as_str() {
        "depart" => ("depart", None),
        "arrive" => ("arrive", None),
        "turn" => ("turn", turn("straight")),
        "uTurn" => ("turn", Some("uturn".to_owned())),
        "keep" => ("fork", slight()),
        "ramp" | "enterHighway" => ("on ramp", slight()),
        "exit" => ("off ramp", slight()),
        "roundaboutEnter" | "roundaboutPass" => ("roundabout", turn("straight")),
        "roundaboutExit" => ("exit roundabout", turn("straight")),
        _ => ("continue", Some("straight".to_owned())),
    };
    Maneuver { kind: kind.to_owned(), modifier }
}

/// HERE ends its instructions with how far to go ("Turn right onto
/// Cours d'Albret. Go for 208 m."); the distance is shown next to each
/// step, and said when the step nears, so that last sentence is dropped.
fn instruction(text: &str, length: f64) -> String {
    let text = plain_text(text);
    if length > 0.0
        && let Some((head, tail)) = text.rsplit_once(". ")
        && tail.chars().any(|c| c.is_ascii_digit())
        && !head.trim().is_empty()
    {
        return format!("{}.", head.trim());
    }
    text
}

/// The two roads the most distance is covered on, in the order travelled.
fn summary(turns: &[RawTurn]) -> String {
    let mut roads: Vec<(String, f64)> = Vec::new();
    for turn in turns {
        let Some(road) = &turn.next_road else { continue };
        let name = road.name.iter().chain(&road.number).find_map(|n| n.value.as_deref()).map(plain_text);
        let Some(name) = name.filter(|n| !n.is_empty()) else { continue };
        match roads.iter_mut().find(|(n, _)| *n == name) {
            Some((_, length)) => *length += turn.length,
            None => roads.push((name, turn.length)),
        }
    }
    let mut longest: Vec<usize> = (0..roads.len()).collect();
    longest.sort_by(|a, b| roads[*b].1.total_cmp(&roads[*a].1));
    longest.truncate(2);
    longest.sort_unstable();
    longest.into_iter().map(|i| roads[i].0.clone()).collect::<Vec<_>>().join(", ")
}

/// How a section is travelled, in the words of the other services.
fn travel(section: &RawSection) -> Option<String> {
    Some(
        match section.transport.as_ref()?.mode.as_deref()? {
            "car" | "taxi" | "truck" | "bus" | "privateBus" => "driving",
            "pedestrian" => "walking",
            "bicycle" => "cycling",
            other => other,
        }
        .to_owned(),
    )
}

fn route(raw: RawRoute, mode: TravelMode) -> Result<(Route, [f64; 2], Vec<String>), ApiError> {
    let invalid = |m: &str| ApiError::InvalidResponse(m.to_owned());
    let mut geometry: Vec<LatLon> = Vec::new();
    let mut steps = Vec::new();
    let (mut distance, mut duration) = (0.0, 0.0);
    let mut turns = Vec::new();
    let mut notices: Vec<String> = raw.notices.iter().filter_map(notice).collect();
    let snap = |end: Option<&RawEnd>| {
        end.and_then(|e| e.place.as_ref())
            .and_then(|p| Some(geodesy::distance_m(p.location?.into(), p.original_location?.into())))
            .unwrap_or(0.0)
    };
    let snaps = [
        snap(raw.sections.first().and_then(|s| s.departure.as_ref())),
        snap(raw.sections.last().and_then(|s| s.arrival.as_ref())),
    ];
    let count = raw.sections.len();
    for (index, section) in raw.sections.into_iter().enumerate() {
        let line =
            polyline::decode(section.polyline.as_deref().ok_or_else(|| invalid("route section without a line"))?)
                .map_err(ApiError::InvalidResponse)?;
        if line.is_empty() {
            return Err(invalid("route section with an empty line"));
        }
        let summary = section.summary.as_ref().ok_or_else(|| invalid("route section without a summary"))?;
        distance += summary.length;
        duration += summary.duration;
        notices.extend(section.notices.iter().filter_map(notice));
        let travel = travel(&section);
        for action in &section.actions {
            // The arrival of a section that is not the last is a change
            // of vehicle or a stop on the way, told by the next departure.
            if action.action == "arrive" && index + 1 < count {
                continue;
            }
            let at = action.offset.min(line.len() - 1);
            steps.push(RouteStep {
                instruction: instruction(&action.instruction, action.length),
                maneuver: maneuver(action),
                distance_m: action.length,
                duration_s: action.duration,
                location: line[at],
                bearing_after: line.get(at + 1).map(|next| geodesy::bearing_deg(line[at], *next)),
                travel: travel.clone(),
                voice: Vec::new(),
            });
        }
        turns.extend(section.turn_by_turn_actions);
        let skip = usize::from(geometry.last().is_some() && geometry.last() == line.first());
        geometry.extend(line.into_iter().skip(skip));
    }
    if geometry.len() < 2 || steps.is_empty() {
        return Err(invalid("route without a line or without instructions"));
    }
    let route = Route {
        mode,
        provider: "HERE Routing",
        distance_m: distance,
        duration_s: duration,
        summary: summary(&turns),
        geometry,
        steps,
        legs: Vec::new(),
        departure: None,
        arrival: None,
        transfers: None,
    };
    Ok((route, snaps, notices))
}

fn notice(notice: &RawNotice) -> Option<String> {
    notice.title.as_deref().map(plain_text).filter(|t| !t.is_empty())
}

/// Routes from `request.origin` to `request.destination`.
pub async fn routes(client: &HereClient, request: &RouteRequest) -> Result<RoutingResult, ApiError> {
    let mode = transport_mode(request.mode)
        .ok_or_else(|| ApiError::InvalidRequest("HERE Routing has no public transport".into()))?;
    let mut query = vec![
        ("transportMode", mode.to_owned()),
        ("origin", lat_lng(request.origin)),
        ("destination", lat_lng(request.destination)),
        ("return", "polyline,summary,actions,instructions,turnByTurnActions".to_owned()),
        ("lang", super::language(&request.language)),
        ("units", if request.units == Units::Imperial { "imperial" } else { "metric" }.to_owned()),
    ];
    if request.alternatives {
        query.push(("alternatives", ALTERNATIVES.to_string()));
    }
    // HERE counts on the traffic of the moment unless told that any time
    // of departure will do.
    if request.mode == TravelMode::Driving {
        query.push(("departureTime", "any".to_owned()));
    }
    let raw: RawResponse = client.get_json(Host::Router, "/v8/routes", &query).await?;
    if raw.routes.is_empty() {
        let why = raw.notices.iter().find_map(|n| notice(n).or_else(|| n.code.as_deref().map(plain_text)));
        return Err(ApiError::NotFound(match why {
            Some(why) => format!("HERE found no route ({why})"),
            None => "HERE found no route".to_owned(),
        }));
    }
    let mut result = RoutingResult { routes: Vec::new(), snap_distances: [0.0; 2], notices: Vec::new() };
    for (index, raw_route) in raw.routes.into_iter().enumerate() {
        let (route, snaps, notices) = route(raw_route, request.mode)?;
        if index == 0 {
            result.snap_distances = snaps;
        }
        for n in notices {
            if !result.notices.contains(&n) {
                result.notices.push(n);
            }
        }
        result.routes.push(route);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(kind: &str, direction: Option<&str>, severity: Option<&str>) -> Maneuver {
        maneuver(&RawAction {
            action: kind.into(),
            duration: 0.0,
            length: 0.0,
            instruction: String::new(),
            offset: 0,
            direction: direction.map(str::to_owned),
            severity: severity.map(str::to_owned),
        })
    }

    #[test]
    fn maneuvers_use_the_shared_words() {
        let words = |m: Maneuver| (m.kind, m.modifier.unwrap_or_default());
        assert_eq!(words(action("turn", Some("left"), Some("light"))), ("turn".into(), "slight left".into()));
        assert_eq!(words(action("turn", Some("right"), Some("quite"))), ("turn".into(), "right".into()));
        assert_eq!(words(action("turn", Some("right"), Some("heavy"))), ("turn".into(), "sharp right".into()));
        assert_eq!(words(action("uTurn", Some("left"), None)), ("turn".into(), "uturn".into()));
        assert_eq!(words(action("keep", Some("right"), None)), ("fork".into(), "slight right".into()));
        assert_eq!(words(action("exit", Some("right"), None)), ("off ramp".into(), "slight right".into()));
        assert_eq!(words(action("roundaboutExit", Some("right"), None)), ("exit roundabout".into(), "right".into()));
        assert_eq!(words(action("continue", None, None)), ("continue".into(), "straight".into()));
        assert_eq!(action("depart", None, None).modifier, None);
        // The symbols follow.
        assert_eq!(action("turn", Some("left"), Some("quite")).symbol(true), "<");
        assert_eq!(action("roundaboutEnter", None, None).symbol(true), "@");
        assert_eq!(action("arrive", None, None).symbol(true), "X");
    }

    #[test]
    fn instructions_lose_their_distance() {
        assert_eq!(
            instruction("Tournez à droite sur Rue du 14 Juillet. Continuez pendant 180 m.", 180.0),
            "Tournez à droite sur Rue du 14 Juillet."
        );
        assert_eq!(
            instruction("Turn left onto Av. du Gén. Leclerc. Go for 1.2 km.", 1200.0),
            "Turn left onto Av. du Gén. Leclerc."
        );
        // Nothing to drop: one sentence, no distance, or the arrival.
        assert_eq!(instruction("Head toward Place de l'Essai.", 25.0), "Head toward Place de l'Essai.");
        assert_eq!(instruction("Take the D 1215. Keep left.", 300.0), "Take the D 1215. Keep left.");
        let arrival = "Arrive at Rue de l'Essai. Your destination is on the right 20 m ahead.";
        assert_eq!(instruction(arrival, 0.0), arrival);
    }

    /// Shaped like HERE's answers; the content is made up. The line is the
    /// reference example of the encoding (four points).
    const ROUTES: &str = r#"{"routes": [{"id": "r1", "sections": [{
        "id": "s1", "type": "vehicle",
        "actions": [
          {"action": "depart", "duration": 30, "length": 190, "instruction": "Head toward Rue A. Go for 190 m.", "offset": 0},
          {"action": "turn", "duration": 40, "length": 330, "instruction": "Turn right onto Rue B. Go for 330 m.", "offset": 1,
           "direction": "right", "severity": "quite"},
          {"action": "roundaboutExit", "duration": 35, "length": 350, "instruction": "Take the 2nd exit onto Rue C. Go for 350 m.",
           "offset": 2, "direction": "right", "exit": 2},
          {"action": "arrive", "duration": 0, "length": 0, "instruction": "Arrive at Rue C.", "offset": 3}],
        "turnByTurnActions": [
          {"action": "depart", "length": 190, "offset": 0, "nextRoad": {"name": [{"value": "Rue A", "language": "fr"}]}},
          {"action": "turn", "length": 330, "offset": 1, "nextRoad": {"name": [{"value": "Rue B", "language": "fr"}]}},
          {"action": "roundaboutExit", "length": 350, "offset": 2, "nextRoad": {"number": [{"value": "D 1"}]}},
          {"action": "arrive", "length": 0, "offset": 3}],
        "departure": {"time": "2026-01-01T10:00:00+01:00", "place": {"type": "place",
           "location": {"lat": 50.10228, "lng": 8.69821}, "originalLocation": {"lat": 50.10328, "lng": 8.69821}}},
        "arrival": {"time": "2026-01-01T10:01:45+01:00", "place": {"type": "place",
           "location": {"lat": 50.09878, "lng": 8.68752}, "originalLocation": {"lat": 50.09878, "lng": 8.68752}}},
        "summary": {"duration": 105, "length": 870, "baseDuration": 90},
        "polyline": "BFoz5xJ67i1B1B7PzIhaxL7Y", "language": "en-US", "transport": {"mode": "car"},
        "notices": [{"title": "The route uses a road that is closed in winter", "code": "seasonalClosure", "severity": "info"}]
      }]}]}"#;

    #[test]
    fn converts_routes() {
        let raw: RawResponse = serde_json::from_str(ROUTES).unwrap();
        let (r, snaps, notices) = route(raw.routes.into_iter().next().unwrap(), TravelMode::DrivingTraffic).unwrap();
        assert_eq!((r.provider, r.mode), ("HERE Routing", TravelMode::DrivingTraffic));
        assert_eq!((r.distance_m, r.duration_s, r.geometry.len()), (870.0, 105.0, 4));
        // The two roads with the most distance, in the order travelled.
        assert_eq!(r.summary, "Rue B, D 1");
        assert_eq!(r.steps.len(), 4);
        let step = &r.steps[1];
        assert_eq!(step.instruction, "Turn right onto Rue B.");
        assert_eq!((step.distance_m, step.duration_s), (330.0, 40.0));
        assert_eq!(step.location, r.geometry[1]);
        assert_eq!(step.travel.as_deref(), Some("driving"));
        assert!(step.bearing_after.is_some() && r.steps[3].bearing_after.is_none());
        assert_eq!(r.steps[2].maneuver.kind, "exit roundabout");
        assert_eq!(r.steps[3].maneuver.kind, "arrive");
        // The origin was 111 m from the road.
        assert!((snaps[0] - 111.2).abs() < 1.0 && snaps[1] < 0.5, "{snaps:?}");
        assert_eq!(notices, ["The route uses a road that is closed in winter"]);
        assert!(supports(TravelMode::Cycling) && !supports(TravelMode::Transit));
    }

    #[test]
    fn rejects_incomplete_routes() {
        let parse = |json: &str| {
            let raw: RawResponse = serde_json::from_str(json).unwrap();
            route(raw.routes.into_iter().next().unwrap(), TravelMode::Walking)
        };
        assert!(parse(r#"{"routes": [{"sections": []}]}"#).is_err());
        assert!(parse(r#"{"routes": [{"sections": [{"summary": {"duration": 1, "length": 1}}]}]}"#).is_err());
        assert!(
            parse(r#"{"routes": [{"sections": [{"polyline": "BF", "summary": {"duration": 1, "length": 1}}]}]}"#)
                .is_err()
        );
        assert!(
            parse(r#"{"routes": [{"sections": [{"polyline": "B*", "summary": {"duration": 1, "length": 1}}]}]}"#)
                .is_err()
        );
    }
}

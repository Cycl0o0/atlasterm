// SPDX-License-Identifier: AGPL-3.0-only
//! Public transport through Transitous, against a local mock server with
//! recorded (trimmed) answers for Bordeaux: the client, the commands and the
//! MCP tool.

use atlasterm::api::mapbox::ApiError;
use atlasterm::api::transitous::TransitClient;
use atlasterm::commands::{self, Context, Outcome};
use atlasterm::config::Config;
use atlasterm::routing::TravelMode;
use atlasterm::utils::LatLon;
use std::time::Duration;
use wiremock::matchers::{path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const STATION: LatLon = LatLon { lat: 44.8256, lon: -0.5560 };
const BOURSE: LatLon = LatLon { lat: 44.8411, lon: -0.5704 };

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

async fn server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path("/api/v6/plan"))
        .and(query_param("fromPlace", "44.8256,-0.556"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(fixture("transitous_plan.json"), "application/json"))
        .mount(&server)
        .await;
    Mock::given(path("/api/v6/stoptimes"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(fixture("transitous_stoptimes.json"), "application/json"))
        .mount(&server)
        .await;
    server
}

fn context(server: &MockServer) -> Context {
    let mut config = Config::default();
    config.transit.endpoint = server.uri();
    config.fallback.routing_endpoint = server.uri();
    // No Mapbox token: public transport does not need one.
    Context::new(config, Err("no Mapbox token file found".into()))
}

#[tokio::test]
async fn plans_and_lists_departures() {
    let server = server().await;
    let client = TransitClient::new(Duration::from_secs(5), &server.uri()).unwrap();
    let itineraries = client.plan(STATION, BOURSE, None).await.unwrap();
    let it = &itineraries[0];
    let modes: Vec<&str> = it.legs.iter().map(|l| l.mode.as_str()).collect();
    assert_eq!(modes, ["WALK", "TRAM", "WALK"]);
    let tram = &it.legs[1];
    assert_eq!((tram.title().as_str(), tram.from.name.as_str()), ("Tram D", "Gare Saint-Jean"));
    assert_eq!(tram.to.name, "Place de la Bourse");
    assert!(tram.geometry.len() > 10 && tram.intermediate_stops > 0, "{tram:?}");
    // MOTIS names the request's end points START and END.
    assert_eq!(it.legs[0].from.name, "your start");
    assert_eq!(it.legs[2].to.name, "your destination");

    let started = tokio::time::Instant::now();
    let departures = client.departures(BOURSE, 300, 2).await.unwrap();
    // Requests are spaced to stay light on the service.
    assert!(started.elapsed() >= Duration::from_millis(1900));
    assert_eq!(departures.len(), 2);
    assert_eq!(departures[0].title(), "Tram C");
    assert!(departures.iter().any(|d| d.cancelled), "the recorded answer has a cancelled tram");
}

#[tokio::test]
async fn reports_service_errors() {
    let server = MockServer::start().await;
    Mock::given(path("/api/v6/plan")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    let client = TransitClient::new(Duration::from_secs(5), &server.uri()).unwrap();
    assert!(matches!(client.plan(STATION, BOURSE, None).await, Err(ApiError::Server { .. })));
    assert!(TransitClient::new(Duration::from_secs(5), "http://example.com").is_err(), "plain HTTP refused");
}

#[tokio::test]
async fn commands_and_mcp_tool() {
    let server = server().await;
    let ctx = context(&server);
    let mut out = Vec::new();
    let outcome =
        commands::route(&ctx, "44.8256,-0.556", "44.8411,-0.5704", TravelMode::Transit, false, true, &mut out)
            .await
            .unwrap();
    assert_eq!(outcome, Outcome::Found);
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let route = &json["routes"][0];
    assert_eq!((route["mode"].as_str(), route["provider"].as_str()), (Some("transit"), Some("Transitous")));
    assert_eq!(route["legs"][1]["line"], "D");
    assert!(json["attribution"].as_str().unwrap().contains("transitous.org/sources"));

    let mut out = Vec::new();
    commands::route(&ctx, "44.8256,-0.556", "44.8411,-0.5704", TravelMode::Transit, false, false, &mut out)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Tram D") && text.contains("Gare Saint-Jean → Place de la Bourse"), "{text}");

    // Driving without a map service: the routing service that needs no key
    // answers (a made-up route here).
    Mock::given(wiremock::matchers::method("POST"))
        .and(path("/route"))
        .and(wiremock::matchers::body_partial_json(serde_json::json!({"costing": "auto", "units": "kilometers"})))
        .and(wiremock::matchers::header("X-Client-Id", "atlasterm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "trip": {"units": "kilometers", "language": "en-US", "status": 0, "summary": {"time": 300.0, "length": 2.5},
                "legs": [{"shape": "_izlhA~rlgdF_{geC~ywl@", "summary": {"time": 300.0, "length": 2.5}, "maneuvers": [
                    {"type": 1, "instruction": "Drive north on Example Street.", "street_names": ["Example Street"],
                     "time": 300.0, "length": 2.5, "begin_shape_index": 0, "end_shape_index": 1, "travel_mode": "drive"},
                    {"type": 4, "instruction": "You have arrived.", "time": 0.0, "length": 0.0,
                     "begin_shape_index": 1, "end_shape_index": 1, "travel_mode": "drive"}]}]}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let mut out = Vec::new();
    commands::route(&ctx, "44.8256,-0.556", "44.8411,-0.5704", TravelMode::Driving, false, true, &mut out)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let route = &json["routes"][0];
    assert_eq!((route["mode"].as_str(), route["provider"].as_str()), (Some("driving"), Some("Valhalla")));
    assert_eq!(route["distance_m"], 2500.0);
    assert!(json["attribution"].as_str().unwrap().contains("OpenStreetMap"));
    // It has no live traffic, and says what would.
    let mut out = Vec::new();
    let err =
        commands::route(&ctx, "44.8256,-0.556", "44.8411,-0.5704", TravelMode::DrivingTraffic, false, true, &mut out)
            .await
            .unwrap_err();
    assert!(err.contains("live traffic needs") && err.contains("Mapbox token"), "{err}");
    // Turned off, driving needs the map service, and says so.
    let mut config = ctx.config.clone();
    config.fallback.routing = false;
    let without = Context::new(config, Err("no Mapbox token file found".into()));
    let mut out = Vec::new();
    let err =
        commands::route(&without, "44.8256,-0.556", "44.8411,-0.5704", TravelMode::Driving, false, true, &mut out)
            .await
            .unwrap_err();
    assert!(err.contains("Mapbox token"), "{err}");

    let mut out = Vec::new();
    commands::departures(&ctx, "44.8411,-0.5704", 300, 3, true, &mut out).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(json["departures"].as_array().unwrap().len(), 3);
    assert_eq!(json["departures"][0]["line"], "C");

    let request = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "transit_departures", "arguments": {"at": "44.8411,-0.5704", "limit": 2}}});
    let reply = atlasterm::mcp::handle(&ctx, false, request).await;
    assert_eq!(reply["result"]["isError"], false);
    assert_eq!(reply["result"]["structuredContent"]["departures"].as_array().unwrap().len(), 2);
}

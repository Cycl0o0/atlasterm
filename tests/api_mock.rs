// SPDX-License-Identifier: AGPL-3.0-only
//! Mapbox API clients against a local mock server (deterministic, offline).

use atlasterm::api::directions::{self, DirectionsRequest, Profile};
use atlasterm::api::mapbox::{AccessToken, ApiError, MapboxClient, TokenKind};
use atlasterm::api::nearby::Elevation;
use atlasterm::api::search::{self, SearchParams};
use atlasterm::api::{MapService, geocoding, tilequery};
use atlasterm::places::{self, PlaceQuery};
use atlasterm::routing::{MapboxRouter, RoutePlanner, RouteRequest, RoutingError, TravelMode};
use atlasterm::utils::LatLon;
use std::sync::Arc;
use std::time::Duration;
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "pk.eyJ1IjoidGVzdCIsImEiOiJ0ZXN0In0.dGVzdC1zaWduYXR1cmU";
const BORDEAUX: LatLon = LatLon { lat: 44.8378, lon: -0.5792 };

fn fixture(name: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    serde_json::from_str(&text).unwrap()
}

async fn setup() -> (MockServer, MapService) {
    let server = MockServer::start().await;
    let client =
        MapboxClient::with_base_url(AccessToken::parse(TOKEN).unwrap(), Duration::from_secs(2), &server.uri()).unwrap();
    (server, client.into())
}

/// The Mapbox client of a service made by [`setup`].
fn mapbox(service: &MapService) -> &MapboxClient {
    match service {
        MapService::Mapbox(client) => client,
        other => panic!("not Mapbox: {other:?}"),
    }
}

#[tokio::test]
async fn token_validation() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/tokens/v2"))
        .and(query_param("access_token", TOKEN))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "code": "TokenValid", "token": {"usage": "pk", "user": "test", "authorization": "x"}
        })))
        .expect(2)
        .mount(&server)
        .await;
    let status = mapbox(&client).validate_token().await.unwrap();
    // The service-neutral check asks the same.
    let access = client.check().await.unwrap();
    assert!(!access.secret_token && access.notices.is_none());
    assert_eq!(status.kind, TokenKind::Public);
    assert_eq!(status.user.as_deref(), Some("test"));

    let (server, client) = setup().await;
    Mock::given(path("/tokens/v2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"code": "TokenRevoked"})))
        .mount(&server)
        .await;
    let err = mapbox(&client).validate_token().await.unwrap_err();
    assert!(matches!(&err, ApiError::Unauthorized(_)), "{err:?}");
    // The message names the service, the reason and the file to check.
    assert_eq!(err.to_string(), "Mapbox rejected the access token (token revoked). Check mapbox.api");
}

#[tokio::test]
async fn reverse_geocoding() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/search/geocode/v6/reverse"))
        .and(query_param("longitude", "-0.579200"))
        .and(query_param("latitude", "44.837800"))
        .and(query_param("language", "en"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("geocode_reverse.json")))
        .mount(&server)
        .await;
    let result = geocoding::reverse(&client, BORDEAUX, "en").await.unwrap();
    assert_eq!(result.best().unwrap().context.city(), Some("Bordeaux"));
    assert_eq!(result.label().as_deref(), Some("6 Place Rohan, 33000 Bordeaux, France"));
}

#[tokio::test]
async fn forward_search_and_categories() {
    let (server, client) = setup().await;
    Mock::given(path("/search/searchbox/v1/forward"))
        .and(query_param("q", "Eiffel Tower"))
        .and(query_param("limit", "10"))
        .and(query_param("proximity", "-0.579200,44.837800"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("searchbox_forward.json")))
        .mount(&server)
        .await;
    Mock::given(path("/search/searchbox/v1/list/category"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("searchbox_categories.json")))
        .mount(&server)
        .await;
    let params = SearchParams {
        proximity: Some(BORDEAUX),
        bbox: None,
        limit: 50, // clamped to the API maximum of 10
        types: None,
        poi_category: None,
        language: "en",
    };
    let places = search::forward(&client, "  Eiffel Tower ", &params).await.unwrap();
    assert_eq!(places[0].name, "Eiffel Tower");
    assert!(search::forward(&client, "   ", &params).await.is_err(), "empty queries are not sent");

    let categories = search::list_categories(&client, "en").await.unwrap();
    let ids: Vec<&str> = categories.iter().map(|c| c.id.as_str()).collect();
    assert!(ids.contains(&"cafe") && ids.contains(&"pharmacy"));
    assert!(categories.windows(2).all(|w| w[0].name.to_lowercase() <= w[1].name.to_lowercase()));
}

#[tokio::test]
async fn business_search_filters_by_radius() {
    let (server, client) = setup().await;
    Mock::given(path("/search/searchbox/v1/category/cafe"))
        .and(query_param("limit", "25"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("searchbox_category.json")))
        .expect(1)
        .mount(&server)
        .await;
    let query = PlaceQuery {
        text: None,
        category: Some(atlasterm::api::search::Category { id: "cafe".into(), name: "Café".into() }),
        center: BORDEAUX,
        radius_m: 100.0,
        language: "en".into(),
    };
    let results = places::search_places(&client, &query).await.unwrap();
    // The category request has no filter by type: Mapbox refuses it there.
    let requests = server.received_requests().await.unwrap();
    assert!(requests[0].url.query_pairs().all(|(key, _)| key != "types"), "{}", requests[0].url);
    // The fixture has cafés at about 77 m, 97 m and 122 m.
    assert_eq!(results.hits.len(), 2);
    assert_eq!(results.outside_radius, 1);
    assert!(results.hits[0].distance_m <= results.hits[1].distance_m);

    let nothing = PlaceQuery { category: None, ..query };
    assert!(matches!(places::search_places(&client, &nothing).await, Err(ApiError::InvalidRequest(_))));
}

#[tokio::test]
async fn categories_by_name_and_unknown_categories() {
    let (server, client) = setup().await;
    // A category given by its name is asked for by the id Mapbox gives it.
    Mock::given(path("/search/searchbox/v1/category/coffee_shop"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("searchbox_category.json")))
        .expect(1)
        .mount(&server)
        .await;
    // Words that are no category of Mapbox are searched for.
    Mock::given(path("/search/searchbox/v1/category/bouquiniste"))
        .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({"message": "Not Found"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/search/searchbox/v1/forward"))
        .and(query_param("q", "Bouquiniste"))
        .and(query_param("types", "poi"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("searchbox_forward.json")))
        .expect(1)
        .mount(&server)
        .await;
    let category = |id: &str| Some(atlasterm::api::search::Category { id: id.into(), name: id.into() });
    let mut query = PlaceQuery {
        text: None,
        category: category("Coffee Shop"),
        center: BORDEAUX,
        radius_m: 150.0,
        language: "en".into(),
    };
    assert_eq!(places::search_places(&client, &query).await.unwrap().hits.len(), 3);
    query.category = category("Bouquiniste");
    // The fixture's places are elsewhere: the request was made, nothing is near.
    let results = places::search_places(&client, &query).await.unwrap();
    assert!(results.hits.is_empty() && results.outside_radius > 0);
}

#[tokio::test]
async fn credentials_do_not_follow_a_redirection_to_another_host() {
    let (server, client) = setup().await;
    let elsewhere = MockServer::start().await;
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "1.000000"))
        .respond_with(
            ResponseTemplate::new(302).insert_header(
                "location",
                format!("{}/search/geocode/v6/reverse?latitude=9", elsewhere.uri()).as_str(),
            ),
        )
        .mount(&server)
        .await;
    // Within the service, a redirection is followed, without telling where
    // the request comes from (the address holds the token).
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "2.000000"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", "/moved"))
        .mount(&server)
        .await;
    Mock::given(path("/moved"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("geocode_reverse.json")))
        .mount(&server)
        .await;
    Mock::given(path_regex(".*")).respond_with(ResponseTemplate::new(200)).mount(&elsewhere).await;
    let at = |lat: f64| LatLon { lat, lon: 0.0 };
    let err = geocoding::reverse(&client, at(1.0), "en").await.unwrap_err();
    assert!(matches!(err, ApiError::Server { status: 302, .. }), "{err:?}");
    assert!(elsewhere.received_requests().await.unwrap().is_empty(), "the other host was never asked");
    assert!(geocoding::reverse(&client, at(2.0), "en").await.unwrap().best().is_some());
    let requests = server.received_requests().await.unwrap();
    let moved = requests.iter().find(|r| r.url.path() == "/moved").expect("followed");
    assert!(!moved.headers.contains_key("referer"));
}

#[tokio::test]
async fn directions_and_route_planner() {
    let (server, client) = setup().await;
    Mock::given(path_regex(r"^/directions/v5/mapbox/walking/-0\.579200,44\.837800;-0\.556600,44\.825600$"))
        .and(query_param("geometries", "geojson"))
        .and(query_param("steps", "true"))
        .and(query_param("alternatives", "false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("directions_walking.json")))
        .mount(&server)
        .await;
    Mock::given(path_regex(r"^/directions/v5/mapbox/driving/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"code": "NoRoute", "routes": []})))
        .mount(&server)
        .await;
    let destination = LatLon { lat: 44.8256, lon: -0.5566 };
    let request = DirectionsRequest {
        profile: Profile::Walking,
        mode: TravelMode::Walking,
        waypoints: vec![BORDEAUX, destination],
        alternatives: true,
        language: "en".into(),
        units: atlasterm::utils::format::Units::Metric,
    };
    let result = directions::directions(mapbox(&client), &request).await.unwrap();
    assert_eq!(result.routes[0].mode, TravelMode::Walking);

    let planner = RoutePlanner::new(vec![Arc::new(MapboxRouter::new(mapbox(&client).clone()))]);
    let req = |mode| RouteRequest {
        origin: BORDEAUX,
        destination,
        mode,
        alternatives: true,
        language: "en".into(),
        units: atlasterm::utils::format::Units::Metric,
    };
    let plan = planner.plan(&req(TravelMode::Walking)).await.unwrap();
    assert!(plan.notices.iter().any(|n| n.contains("alternative")));
    assert!(matches!(planner.plan(&req(TravelMode::Driving)).await, Err(RoutingError::Api(ApiError::NotFound(_)))));
    // Public transport is refused locally, without any request.
    assert!(matches!(planner.plan(&req(TravelMode::Transit)).await, Err(RoutingError::Unsupported { .. })));
}

#[tokio::test]
async fn tilequery_surroundings() {
    let (server, client) = setup().await;
    Mock::given(path("/v4/mapbox.mapbox-streets-v8,mapbox.mapbox-terrain-v2/tilequery/-0.579200,44.837800.json"))
        .and(query_param("radius", "60"))
        .and(query_param("limit", "50"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("tilequery.json")))
        .mount(&server)
        .await;
    let features = tilequery::query(mapbox(&client), tilequery::STREETS_AND_TERRAIN, BORDEAUX, 60, 200).await.unwrap();
    assert_eq!(tilequery::summarize(&features).elevation, Some(Elevation::Band(10, 20)));
    // The same through the service-neutral request.
    let around = atlasterm::api::nearby::around(&client, BORDEAUX, "en").await.unwrap();
    assert_eq!(around.elevation, Some(Elevation::Band(10, 20)));
    assert!(around.features.is_some_and(|f| !f.is_empty()));
}

#[tokio::test]
async fn http_errors_are_mapped() {
    let (server, client) = setup().await;
    let respond = |status: u16, body: serde_json::Value| ResponseTemplate::new(status).set_body_json(body);
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "1.000000"))
        .respond_with(respond(401, serde_json::json!({"message": "Not Authorized - Invalid Token"})))
        .mount(&server)
        .await;
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "2.000000"))
        .respond_with(respond(403, serde_json::json!({"message": "Forbidden"})))
        .mount(&server)
        .await;
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "3.000000"))
        .respond_with(
            respond(429, serde_json::json!({"message": "Too Many Requests"})).insert_header("retry-after", "42"),
        )
        .mount(&server)
        .await;
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "4.000000"))
        .respond_with(ResponseTemplate::new(503).set_body_string("upstream unavailable"))
        .mount(&server)
        .await;
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "5.000000"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>not json</html>"))
        .mount(&server)
        .await;
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "6.000000"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)).set_body_json(serde_json::json!({})))
        .mount(&server)
        .await;
    // Some answers hold the words one level deeper.
    Mock::given(path("/search/geocode/v6/reverse"))
        .and(query_param("latitude", "7.000000"))
        .respond_with(respond(
            400,
            serde_json::json!({"message": {"status_code": 400, "error": "Query deserialize error: unknown field"}}),
        ))
        .mount(&server)
        .await;
    let at = |lat: f64| LatLon { lat, lon: 0.0 };
    assert_eq!(
        geocoding::reverse(&client, at(7.0), "en").await.unwrap_err(),
        ApiError::InvalidRequest("Query deserialize error: unknown field".into())
    );
    let err = geocoding::reverse(&client, at(1.0), "en").await.unwrap_err();
    assert!(matches!(&err, ApiError::Unauthorized(m) if m.contains("Invalid Token")));
    assert!(!err.to_string().contains(TOKEN), "errors never contain the token");
    assert!(matches!(geocoding::reverse(&client, at(2.0), "en").await, Err(ApiError::Forbidden(_))));
    assert_eq!(geocoding::reverse(&client, at(3.0), "en").await.unwrap_err(), ApiError::RateLimited(42));
    let server_error = geocoding::reverse(&client, at(4.0), "en").await.unwrap_err();
    assert_eq!(server_error, ApiError::Server { status: 503, message: "upstream unavailable".into() });
    assert!(server_error.is_transient());
    assert!(matches!(geocoding::reverse(&client, at(5.0), "en").await, Err(ApiError::InvalidResponse(_))));
    assert_eq!(geocoding::reverse(&client, at(6.0), "en").await.unwrap_err(), ApiError::Timeout);
}

#[tokio::test]
async fn network_failure_is_reported_without_url() {
    // Nothing listens on this reserved port, and no server of another test
    // is ever given it (a port taken and freed can be). Windows retries a
    // refused connection for about two seconds before failing, so the
    // timeout must be longer.
    let port = 1;
    let client: MapService = MapboxClient::with_base_url(
        AccessToken::parse(TOKEN).unwrap(),
        Duration::from_secs(10),
        &format!("http://127.0.0.1:{port}"),
    )
    .unwrap()
    .into();
    let err = geocoding::reverse(&client, BORDEAUX, "en").await.unwrap_err();
    assert!(matches!(err, ApiError::Network(_)), "{err:?}");
    assert!(!err.to_string().contains("access_token"));
}

#[tokio::test]
async fn cli_commands_print_results() {
    let (server, client) = setup().await;
    Mock::given(path("/search/searchbox/v1/forward"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("searchbox_forward.json")))
        .mount(&server)
        .await;
    Mock::given(path("/search/geocode/v6/reverse"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("geocode_reverse.json")))
        .mount(&server)
        .await;
    let ctx = atlasterm::commands::Context::new(atlasterm::config::Config::default(), Ok(client));
    let mut out = Vec::new();
    let outcome = atlasterm::commands::geocode(&ctx, "Eiffel Tower", None, 5, false, &mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(outcome, atlasterm::commands::Outcome::Found);
    assert!(text.starts_with("1. Eiffel Tower — point of interest"));
    assert!(text.contains("5 Avenue Anatole France, 75007 Paris, France"));
    assert!(text.contains("© Mapbox"));
    // The same as JSON.
    let mut out = Vec::new();
    atlasterm::commands::geocode(&ctx, "Eiffel Tower", None, 5, true, &mut out).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(json["places"][0]["name"], "Eiffel Tower");
    assert_eq!(json["places"][0]["kind"], "poi");
    assert!(json["places"][0]["lat"].as_f64().is_some());
    assert_eq!(json["attribution"], "© Mapbox © OpenStreetMap");

    let mut out = Vec::new();
    let outcome = atlasterm::commands::reverse(&ctx, BORDEAUX, false, &mut out).await.unwrap();
    assert_eq!(outcome, atlasterm::commands::Outcome::Found);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("City          Bordeaux"));
    assert!(text.contains("Country       France (FR)"));
    assert!(text.contains("District      not available"));
    let mut out = Vec::new();
    atlasterm::commands::reverse(&ctx, BORDEAUX, true, &mut out).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        (json["found"].as_bool(), json["city"].as_str(), json["country_code"].as_str()),
        (Some(true), Some("Bordeaux"), Some("FR"))
    );
}

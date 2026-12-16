// SPDX-License-Identifier: AGPL-3.0-only
//! The HERE, TomTom and Esri clients against a local mock server
//! (deterministic, offline). The answers have the shape of the services' own; their content
//! is made up.

use atlasterm::api::esri::{EsriClient, Sources};
use atlasterm::api::here::HereClient;
use atlasterm::api::key::ApiKey;
use atlasterm::api::mapbox::ApiError;
use atlasterm::api::nearby::{self, Elevation};
use atlasterm::api::search::{self, Category, SearchParams};
use atlasterm::api::tomtom::TomTomClient;
use atlasterm::api::valhalla::ValhallaClient;
use atlasterm::api::{MapService, Notices, ServiceKind, geocoding};
use atlasterm::map::mvt::VectorTile;
use atlasterm::map::projection::TileId;
use atlasterm::map::raster::TileImage;
use atlasterm::map::tiles::{Notify, TileFailure, TileKind, TileLoaded, TileManager, TileSource, VectorSource};
use atlasterm::places::{self, PlaceQuery};
use atlasterm::routing::{self, RouteRequest, RoutingError, TravelMode};
use atlasterm::utils::LatLon;
use atlasterm::utils::format::Units;
use atlasterm::utils::geodesy::Bounds;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use wiremock::matchers::{body_partial_json, header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const HERE_KEY: &str = "Zx3kQ9-a_bCdEfGhIjKlMnOpQrStUvWxYz012345678";
const TOMTOM_KEY: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz012345";
const BORDEAUX: LatLon = LatLon { lat: 44.8378, lon: -0.5792 };
const STATION: LatLon = LatLon { lat: 44.8259, lon: -0.5566 };

async fn here() -> (MockServer, MapService) {
    let server = MockServer::start().await;
    let key = ApiKey::parse(HERE_KEY, "HERE").unwrap();
    let client = HereClient::with_base_url(key, Duration::from_secs(2), &server.uri()).unwrap();
    (server, client.into())
}

async fn tomtom() -> (MockServer, MapService) {
    let server = MockServer::start().await;
    let key = ApiKey::parse(TOMTOM_KEY, "TomTom").unwrap();
    let client = TomTomClient::with_base_url(key, Duration::from_secs(2), &server.uri()).unwrap();
    (server, client.into())
}

fn params(proximity: Option<LatLon>) -> SearchParams<'static> {
    SearchParams { proximity, bbox: None, limit: 5, types: None, poi_category: None, language: "fr" }
}

fn request(mode: TravelMode) -> RouteRequest {
    RouteRequest {
        origin: BORDEAUX,
        destination: STATION,
        mode,
        alternatives: false,
        language: "fr".into(),
        units: Units::Metric,
    }
}

/// A square PNG of one color.
fn png(size: u32, color: [u8; 3]) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(size, size, image::Rgb(color));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

/// The color of a terrain tile pixel `meters` above sea level.
fn terrain(meters: f64) -> [u8; 3] {
    let value = ((meters + 10_000.0) * 10.0).round() as u32;
    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

/// Loads one tile through a manager and returns the outcome.
async fn load<K: TileKind>(service: &MapService, source: K, id: TileId) -> TileLoaded<K::Data> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let notify: Notify<K::Data> = Arc::new(move |loaded| {
        let _ = tx.send(loaded);
    });
    let mut manager = TileManager::new(Some(service.clone()), None, source, notify);
    manager.request(&[id]);
    tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("tile in time").unwrap()
}

/// A small encoder of vector tiles (with text values), for the tiles the
/// services send.
mod mvt {
    fn varint(mut n: u64, out: &mut Vec<u8>) {
        while n >= 0x80 {
            out.push((n as u8) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }

    fn bytes(field: u64, data: &[u8], out: &mut Vec<u8>) {
        varint(field << 3 | 2, out);
        varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    fn packed(values: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        for v in values {
            varint(u64::from(*v), &mut out);
        }
        out
    }

    pub fn zz(n: i32) -> u32 {
        ((n << 1) ^ (n >> 31)) as u32
    }

    /// A feature of a kind (1 point, 2 line, 3 polygon) with the
    /// properties `tags` (pairs of indexes of a key and a value).
    pub fn feature(kind: u64, tags: &[u32], geometry: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        bytes(2, &packed(tags), &mut out);
        varint(3 << 3, &mut out);
        varint(kind, &mut out);
        bytes(4, &packed(geometry), &mut out);
        out
    }

    pub fn layer(name: &str, keys: &[&str], values: &[&str], features: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        varint(15 << 3, &mut out);
        varint(2, &mut out);
        bytes(1, name.as_bytes(), &mut out);
        for f in features {
            bytes(2, f, &mut out);
        }
        for k in keys {
            bytes(3, k.as_bytes(), &mut out);
        }
        for v in values {
            let mut value = Vec::new();
            bytes(1, v.as_bytes(), &mut value);
            bytes(4, &value, &mut out);
        }
        varint(5 << 3, &mut out);
        varint(4096, &mut out);
        out
    }

    pub fn tile(layers: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for l in layers {
            bytes(3, l, &mut out);
        }
        out
    }

    /// The whole tile, as a polygon.
    pub fn whole() -> Vec<u32> {
        vec![9, 0, 0, 26, zz(4096), 0, 0, zz(4096), zz(-4096), 0, 15]
    }

    /// A point.
    pub fn spot((x, y): (i32, i32)) -> Vec<u32> {
        vec![9, zz(x), zz(y)]
    }
}

/// Where `p` is in the tile `id`, in the units of its features (4096 a side).
fn local(p: LatLon, id: TileId) -> (i32, i32) {
    let (x, y) = atlasterm::map::projection::project(p);
    let n = f64::from(1u32 << id.z);
    (((x * n - f64::from(id.x)) * 4096.0) as i32, ((y * n - f64::from(id.y)) * 4096.0) as i32)
}

fn texts(features: &[(String, f64)]) -> Vec<&str> {
    features.iter().map(|(t, _)| t.as_str()).collect()
}

// ----- HERE -----

const HERE_ITEMS: &str = r#"{"items": [
  {"title": "Café des Exemples", "id": "here:pds:place:x", "resultType": "place",
   "address": {"label": "Café des Exemples, 1 Place de l'Essai, 33000 Bordeaux, France", "countryCode": "FRA",
               "countryName": "France", "state": "Nouvelle-Aquitaine", "county": "Gironde", "city": "Bordeaux",
               "district": "Centre", "street": "Place de l'Essai", "postalCode": "33000", "houseNumber": "1"},
   "position": {"lat": 44.8381, "lng": -0.5790}, "distance": 40,
   "categories": [{"id": "100-1100-0010", "name": "Café", "primary": true}]},
  {"title": "Rue de l'Essai, 33000 Bordeaux, France", "resultType": "street",
   "address": {"label": "Rue de l'Essai, 33000 Bordeaux, France", "countryCode": "FRA", "city": "Bordeaux"},
   "position": {"lat": 44.8379, "lng": -0.5793}}
]}"#;

fn items() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(HERE_ITEMS, "application/json")
}

#[tokio::test]
async fn here_checks_the_key_and_fetches_the_supplier_notices() {
    let (server, service) = here().await;
    Mock::given(method("GET"))
        .and(path("/v2/vectortiles/base/mc/0/0/0/omv"))
        .and(query_param("apiKey", HERE_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_raw(Vec::new(), "application/x-protobuf"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/v3/copyright"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "copyrights": {
                "land": [{"label": "Survey A", "copyrightText": "Copyright Survey A", "minLevel": 11, "maxLevel": 20,
                          "boundingBoxes": [{"west": -1.0, "south": 44.0, "east": 0.0, "north": 45.0}]}],
                "air": [{"label": "Imagery Co", "copyrightText": "Copyright Imagery Co", "minLevel": 0,
                         "maxLevel": 20, "boundingBoxes": [{"west": -180, "south": -90, "east": 180, "north": 90}]}]},
            "resources": {"base": {"styles": {"explore.day": ["land"], "explore.satellite.day": ["land", "air"]}}}
        })))
        .mount(&server)
        .await;
    Mock::given(path("/v2/vectortiles/copyright"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "base": [{"label": "Survey V", "alt": "Copyright Survey V", "minLevel": 9, "maxLevel": 20,
                      "boxes": [[44.0, -1.0, 45.0, 0.0]]}],
            "core": []
        })))
        .mount(&server)
        .await;
    let access = service.check().await.unwrap();
    assert!(!access.secret_token);
    let Some(Notices::Here(suppliers)) = access.notices else { panic!("no supplier notices") };
    let view = Bounds { south: 44.8, west: -0.6, north: 44.9, east: -0.5 };
    let labels =
        |style, zoom| -> Vec<String> { suppliers.credits(style, zoom, &view).into_iter().map(|c| c.label).collect() };
    assert_eq!(labels(Some("explore.day"), 14.0), ["Survey A"]);
    assert_eq!(labels(Some("explore.satellite.day"), 14.0), ["Survey A", "Imagery Co"]);
    assert_eq!(labels(Some("explore.satellite.day"), 5.0), ["Imagery Co"]);
    // Text maps are drawn from the vector tiles, which have their own list.
    assert_eq!(labels(None, 14.0), ["Survey V"]);
    assert!(labels(None, 5.0).is_empty());

    // A key that HERE refuses: the message names the service and the file.
    let (server, service) = here().await;
    Mock::given(path("/v2/vectortiles/base/mc/0/0/0/omv"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": "Unauthorized", "error_description": "apiKey invalid. apiKey not found."
        })))
        .mount(&server)
        .await;
    let err = service.check().await.unwrap_err();
    assert!(matches!(&err, ApiError::Unauthorized(_)), "{err:?}");
    assert_eq!(err.to_string(), "HERE rejected the API key (apiKey invalid. apiKey not found.). Check here.api");
    // An answer that repeats the key, or tries to write on the terminal,
    // is shown without either.
    let (server, service) = here().await;
    Mock::given(path("/v2/vectortiles/base/mc/0/0/0/omv"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": "Unauthorized",
            "error_description": format!("apiKey {HERE_KEY} is \u{1b}]0;not\u{7} valid (apiKey={HERE_KEY})")
        })))
        .mount(&server)
        .await;
    let text = service.check().await.unwrap_err().to_string();
    assert!(!text.contains(HERE_KEY) && !text.contains('\u{1b}') && !text.contains('\u{7}'), "{text}");
    assert!(text.contains("apiKey Zx…5678 is ]0;not valid"), "{text}");

    // A valid key without the lists: the check passes, the notices are
    // asked for again later.
    let (server, service) = here().await;
    Mock::given(path("/v2/vectortiles/base/mc/0/0/0/omv"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(Vec::new(), "application/x-protobuf"))
        .mount(&server)
        .await;
    Mock::given(path("/v3/copyright")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
    Mock::given(path("/v2/vectortiles/copyright")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
    let access = service.check().await.unwrap();
    assert_eq!(access.notices, None);
}

#[tokio::test]
async fn here_searches_places_and_addresses() {
    let (server, service) = here().await;
    // Near a position.
    Mock::given(method("GET"))
        .and(path("/v1/discover"))
        .and(query_param("q", "café"))
        .and(query_param("at", "44.837800,-0.579200"))
        .and(query_param("lang", "fr"))
        .and(query_param("limit", "5"))
        .and(query_param("apiKey", HERE_KEY))
        .respond_with(items())
        .expect(1)
        .mount(&server)
        .await;
    // Anywhere: HERE wants an area, the world is given.
    Mock::given(path("/v1/discover"))
        .and(query_param("q", "Bordeaux"))
        .and(query_param("in", "bbox:-180,-85,180,85"))
        .respond_with(items())
        .expect(1)
        .mount(&server)
        .await;
    let found = search::forward(&service, " café ", &params(Some(BORDEAUX))).await.unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!((found[0].name.as_str(), found[0].feature_type.as_str()), ("Café des Exemples", "poi"));
    assert_eq!(found[0].address_line(), Some("1 Place de l'Essai, 33000 Bordeaux, France"));
    assert_eq!(found[0].context.country_code.as_deref(), Some("FR"));
    assert_eq!(search::forward(&service, "Bordeaux", &params(None)).await.unwrap().len(), 2);
    assert!(search::forward(&service, "  ", &params(None)).await.is_err(), "empty queries are not sent");

    // The address of a point.
    Mock::given(path("/v1/revgeocode"))
        .and(query_param("at", "44.837800,-0.579200"))
        .and(query_param("lang", "fr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [{
            "title": "9 Place de l'Essai, 33000 Bordeaux, France", "resultType": "houseNumber",
            "houseNumberType": "PA",
            "address": {"label": "9 Place de l'Essai, 33000 Bordeaux, France", "countryCode": "FRA",
                        "countryName": "France", "city": "Bordeaux", "street": "Place de l'Essai",
                        "postalCode": "33000", "houseNumber": "9"},
            "position": {"lat": 44.8378, "lng": -0.5792}}]})))
        .mount(&server)
        .await;
    let address = geocoding::reverse(&service, BORDEAUX, "fr").await.unwrap();
    let best = address.best().unwrap();
    assert_eq!((best.name.as_str(), best.feature_type.as_str()), ("9 Place de l'Essai", "address"));
    assert_eq!(address.label().as_deref(), Some("9 Place de l'Essai, 33000 Bordeaux, France"));
    assert_eq!(best.accuracy.as_deref(), Some("point address"));

    // Businesses: a category by its id is browsed, a name is searched for
    // inside the circle, and only points of interest are kept.
    Mock::given(path("/v1/browse"))
        .and(query_param("categories", "100-1100"))
        .and(query_param("at", "44.837800,-0.579200"))
        .and(query_param("in", "circle:44.837800,-0.579200;r=500"))
        .respond_with(items())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/v1/discover"))
        .and(query_param("q", "boulangerie"))
        .and(query_param("in", "circle:44.837800,-0.579200;r=500"))
        .respond_with(items())
        .expect(1)
        .mount(&server)
        .await;
    let categories = search::list_categories(&service, "fr").await.unwrap();
    assert!(categories.len() > 300, "HERE's categories come with the program");
    let coffee = categories.iter().find(|c| c.id == "100-1100").expect("coffee and tea").clone();
    let mut query =
        PlaceQuery { text: None, category: Some(coffee), center: BORDEAUX, radius_m: 500.0, language: "fr".into() };
    let results = places::search_places(&service, &query).await.unwrap();
    // Nearest first: the street 14 m away, then the café 37 m away.
    let names: Vec<&str> = results.hits.iter().map(|h| h.place.name.as_str()).collect();
    assert_eq!(names, ["Rue de l'Essai, 33000 Bordeaux, France", "Café des Exemples"]);
    assert!(results.hits[0].distance_m < 20.0 && results.hits[1].distance_m > 30.0);
    query = PlaceQuery { text: Some("boulangerie".into()), category: None, ..query };
    let results = places::search_places(&service, &query).await.unwrap();
    assert_eq!(results.hits.len(), 1, "the street is not a business");
    assert_eq!(results.hits[0].place.name, "Café des Exemples");
    // A category of another service is searched for by its name.
    let foreign = Category { id: "bakery".into(), name: "Bakery".into() };
    Mock::given(path("/v1/discover"))
        .and(query_param("q", "bakery"))
        .respond_with(items())
        .expect(1)
        .mount(&server)
        .await;
    query = PlaceQuery { text: None, category: Some(foreign), ..query };
    assert_eq!(places::search_places(&service, &query).await.unwrap().hits.len(), 1);
}

const HERE_ROUTE: &str = r#"{"routes": [{"id": "r1", "sections": [{
    "id": "s1", "type": "vehicle",
    "actions": [
      {"action": "depart", "duration": 30, "length": 190, "instruction": "Prenez Rue A. Continuez pendant 190 m.", "offset": 0},
      {"action": "turn", "duration": 40, "length": 330, "instruction": "Tournez à droite sur Rue B. Continuez pendant 330 m.",
       "offset": 1, "direction": "right", "severity": "quite"},
      {"action": "arrive", "duration": 0, "length": 0, "instruction": "Arrivez à Rue B.", "offset": 3}],
    "turnByTurnActions": [
      {"action": "depart", "length": 190, "offset": 0, "nextRoad": {"name": [{"value": "Rue A", "language": "fr"}]}},
      {"action": "turn", "length": 330, "offset": 1, "nextRoad": {"name": [{"value": "Rue B", "language": "fr"}]}},
      {"action": "arrive", "length": 0, "offset": 3}],
    "departure": {"time": "2026-01-01T10:00:00+01:00", "place": {"type": "place",
       "location": {"lat": 50.10228, "lng": 8.69821}, "originalLocation": {"lat": 50.10228, "lng": 8.69821}}},
    "arrival": {"time": "2026-01-01T10:01:10+01:00", "place": {"type": "place",
       "location": {"lat": 50.09878, "lng": 8.68752}, "originalLocation": {"lat": 50.09878, "lng": 8.68752}}},
    "summary": {"duration": 70, "length": 520, "baseDuration": 60},
    "polyline": "BFoz5xJ67i1B1B7PzIhaxL7Y", "language": "fr-FR", "transport": {"mode": "car"}
  }]}]}"#;

#[tokio::test]
async fn here_plans_routes() {
    let (server, service) = here().await;
    // Without traffic, any time of departure is asked for.
    Mock::given(method("GET"))
        .and(path("/v8/routes"))
        .and(query_param("transportMode", "car"))
        .and(query_param("origin", "44.837800,-0.579200"))
        .and(query_param("destination", "44.825900,-0.556600"))
        .and(query_param("departureTime", "any"))
        .and(query_param("lang", "fr"))
        .and(query_param("units", "metric"))
        .and(query_param("apiKey", HERE_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_raw(HERE_ROUTE, "application/json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/v8/routes"))
        .and(query_param("transportMode", "pedestrian"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "routes": [],
            "notices": [{"title": "Route calculation failed: Couldn't find a route.", "code": "noRouteFound"}]
        })))
        .mount(&server)
        .await;
    let planner = routing::planner(Some(service), None, None).unwrap();
    let plan = planner.plan(&request(TravelMode::Driving)).await.unwrap();
    let route = &plan.routes[0];
    assert_eq!((route.provider, route.mode), ("HERE Routing", TravelMode::Driving));
    assert_eq!((route.distance_m, route.duration_s, route.geometry.len()), (520.0, 70.0, 4));
    assert_eq!(route.steps.len(), 3);
    // The instruction is given without the distance, which is shown apart.
    assert_eq!(route.steps[1].instruction, "Tournez à droite sur Rue B.");
    assert_eq!(route.steps[1].distance_m, 330.0);
    assert!(plan.attribution.starts_with("© 20") && plan.attribution.ends_with(" HERE"), "{}", plan.attribution);

    // No route is an answer without routes, not an HTTP error.
    let err = planner.plan(&request(TravelMode::Walking)).await.unwrap_err();
    let RoutingError::Api(ApiError::NotFound(text)) = &err else { panic!("{err:?}") };
    assert!(text.contains("HERE found no route") && text.contains("Couldn't find a route"), "{text}");
    // HERE's routing has no public transport: nothing else answers for it.
    assert!(matches!(
        planner.plan(&request(TravelMode::Transit)).await,
        Err(RoutingError::Unsupported { mode: "Public transport", .. })
    ));
    assert_eq!(planner.provider_name(TravelMode::DrivingTraffic), Some("HERE Routing"));
    assert_eq!(planner.summary(), "HERE Routing: driving, driving (live traffic), walking, cycling");
}

#[tokio::test]
async fn here_serves_tiles_and_the_elevation() {
    let (server, service) = here().await;
    let id = TileId { z: 3, x: 4, y: 2 };
    Mock::given(method("GET"))
        .and(path("/v3/base/mc/3/4/2/png8"))
        .and(query_param("style", "explore.day"))
        .and(query_param("size", "512"))
        .and(query_param("lang", "fr"))
        .and(query_param("apiKey", HERE_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_raw(png(512, [10, 20, 30]), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    let source = TileSource::new(ServiceKind::Here, "explore.day", false, "fr-FR");
    let loaded: TileLoaded<TileImage> = load(&service, source, id).await;
    assert_eq!(loaded.result.unwrap().average(), [10, 20, 30]);

    // An empty vector tile is answered without content.
    Mock::given(path("/v2/vectortiles/base/mc/3/4/2/omv"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    let loaded: TileLoaded<VectorTile> = load(&service, VectorSource::of(ServiceKind::Here), id).await;
    assert!(loaded.result.unwrap().layers.is_empty());
    // Anything else than a tile is refused.
    Mock::given(path("/v2/vectortiles/base/mc/3/5/2/omv"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("<html>", "text/html"))
        .mount(&server)
        .await;
    let other = TileId { x: 5, ..id };
    assert!(load::<VectorSource>(&service, VectorSource::of(ServiceKind::Here), other).await.result.is_err());

    // The elevation is read from a terrain tile, the places from a search
    // of 60 m around the point.
    let terrain_tile = TileId::containing(BORDEAUX, 13);
    Mock::given(path(format!("/v3/base/mc/13/{}/{}/png", terrain_tile.x, terrain_tile.y)))
        .and(query_param("style", "dem"))
        .and(query_param("size", "256"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(png(256, terrain(123.4)), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/v1/browse"))
        .and(query_param("in", "circle:44.837800,-0.579200;r=60"))
        .respond_with(items())
        .mount(&server)
        .await;
    // What the point is in comes from the vector tile under it; its points
    // of interest are left to the search.
    let under = TileId::containing(BORDEAUX, 17);
    Mock::given(path(format!("/v2/vectortiles/base/mc/17/{}/{}/omv", under.x, under.y)))
        .and(query_param("apiKey", HERE_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            mvt::tile(&[
                mvt::layer("landuse", &["kind"], &["park"], &[mvt::feature(3, &[0, 0], &mvt::whole())]),
                mvt::layer(
                    "pois",
                    &["kind", "name"],
                    &["cafe", "Café des Exemples"],
                    &[mvt::feature(1, &[0, 0, 1, 1], &mvt::spot(local(BORDEAUX, under)))],
                ),
            ]),
            "application/x-protobuf",
        ))
        .expect(1)
        .mount(&server)
        .await;
    let around = nearby::around(&service, BORDEAUX, "fr").await.unwrap();
    let Some(Elevation::Height(meters)) = around.elevation else { panic!("{:?}", around.elevation) };
    assert!((meters - 123.4).abs() < 0.05, "{meters}");
    let features = around.features.unwrap();
    assert_eq!(features.len(), 3, "{features:?}");
    assert_eq!(features[0], ("Land use: park".to_owned(), 0.0));
    assert!(features.windows(2).all(|w| w[0].1 <= w[1].1), "nearest first");
    assert!(texts(&features).contains(&"Place: Café des Exemples (Café)"), "{features:?}");
}

// ----- TomTom -----

const TOMTOM_RESULTS: &str = r#"{"results": [
  {"id": "a1", "title": "Pharmacie de l'Exemple", "type": "poi",
   "poiTypes": [{"id": "pharmacy", "name": "Pharmacie", "groupId": "healthcare", "role": "preferred"}],
   "position": {"coordinates": [-0.5790, 44.8381], "type": "Point"},
   "subtitles": ["1 Place de l'Essai", "33000 Bordeaux"], "distanceInMeters": 40,
   "address": {"country": "France", "countryCodeIso2": "FR", "countrySubdivision": "Nouvelle-Aquitaine",
               "municipality": "Bordeaux", "postalCode": "33000", "street": "Place de l'Essai", "houseNumber": "1"}},
  {"id": "b2", "title": "12 Cours de l'Essai", "type": "address",
   "position": {"coordinates": [-0.5793, 44.8379], "type": "Point"}, "subtitles": ["33000 Bordeaux"],
   "address": {"country": "France", "countryCodeIso2": "FR", "municipality": "Bordeaux", "postalCode": "33000",
               "street": "Cours de l'Essai", "houseNumber": "12"}}
]}"#;

fn results() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(TOMTOM_RESULTS, "application/json")
}

#[tokio::test]
async fn tomtom_checks_the_key_and_gives_its_caption() {
    let (server, service) = tomtom().await;
    // The key travels in a header, never in the address.
    Mock::given(method("GET"))
        .and(path("/maps/orbis/copyrights/caption.json"))
        .and(header("TomTom-Api-Key", TOMTOM_KEY))
        .and(header("TomTom-Api-Version", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "formatVersion": "0.0.1", "copyrightsCaption": "©Example Maps, ©OpenStreetMap\u{1b}[31m"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let access = service.check().await.unwrap();
    // The caption is shown as given, without what a terminal would obey.
    assert_eq!(access.notices, Some(Notices::TomTom("©Example Maps, ©OpenStreetMap[31m".into())));
    let requests = server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| !r.url.as_str().contains(TOMTOM_KEY)));

    let (server, service) = tomtom().await;
    Mock::given(path("/maps/orbis/copyrights/caption.json"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "detailedError": {"code": "Unauthorized", "message": "You are missing valid authentication credentials"}
        })))
        .mount(&server)
        .await;
    let err = service.check().await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "TomTom rejected the API key (You are missing valid authentication credentials). Check tomtom.api"
    );

    let (server, service) = tomtom().await;
    Mock::given(path("/maps/orbis/copyrights/caption.json"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "detailedError": {"code": "Forbidden", "message": "You are not allowed to access this endpoint"}
        })))
        .mount(&server)
        .await;
    let err = service.check().await.unwrap_err();
    assert!(matches!(&err, ApiError::Forbidden(text) if text.starts_with("TomTom denied access")), "{err:?}");
    // Too many requests: the wait the service asks for is kept.
    let (server, service) = tomtom().await;
    Mock::given(path("/maps/orbis/copyrights/caption.json"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "7"))
        .mount(&server)
        .await;
    assert_eq!(service.check().await.unwrap_err(), ApiError::RateLimited(7));
}

#[tokio::test]
async fn tomtom_searches_places_and_addresses() {
    let (server, service) = tomtom().await;
    // Free text, ranked by nearness to a position.
    Mock::given(method("POST"))
        .and(path("/maps/orbis/places/discover"))
        .and(header("TomTom-Api-Key", TOMTOM_KEY))
        .and(header("TomTom-Api-Version", "3"))
        .and(header("Attributes", "results"))
        .and(header("Accept-Language", "fr"))
        .and(body_partial_json(json!({
            "query": "pharmacie", "maxResults": 5,
            "origin": {"type": "point", "coordinates": [-0.5792, 44.8378]},
            "preferences": {"geometry": {"type": "point", "coordinates": [-0.5792, 44.8378]}}
        })))
        .respond_with(results())
        .expect(1)
        .mount(&server)
        .await;
    let found = search::forward(&service, "pharmacie", &params(Some(BORDEAUX))).await.unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!((found[0].name.as_str(), found[0].feature_type.as_str()), ("Pharmacie de l'Exemple", "poi"));
    assert_eq!(found[0].categories, ["Pharmacie"]);
    assert_eq!(found[1].address_line(), Some("12 Cours de l'Essai, 33000 Bordeaux"));

    // The address of a point: longitude first.
    Mock::given(method("GET"))
        .and(path("/maps/orbis/places/reverseGeocode"))
        .and(query_param("position", "-0.579200,44.837800"))
        .and(header("TomTom-Api-Version", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [{
            "id": "r1", "type": "address", "title": "9 Place de l'Essai, 33000 Bordeaux",
            "position": {"coordinates": [-0.5792, 44.8378], "type": "Point"},
            "address": {"country": "France", "countryCodeIso2": "FR", "municipality": "Bordeaux",
                        "postalCode": "33000", "street": "Place de l'Essai", "houseNumber": "9"}}]})))
        .mount(&server)
        .await;
    let address = geocoding::reverse(&service, BORDEAUX, "fr").await.unwrap();
    assert_eq!(address.best().unwrap().name, "9 Place de l'Essai");
    assert_eq!(address.label().as_deref(), Some("9 Place de l'Essai, 33000 Bordeaux, France"));

    // Businesses of a kind inside a circle.
    Mock::given(method("POST"))
        .and(path("/maps/orbis/places/discover"))
        .and(body_partial_json(json!({
            "filters": {"types": ["poi"], "poiTypes": ["pharmacy"],
                        "geometry": {"type": "circle", "center": [-0.5792, 44.8378], "radiusInMeters": 500.0}}
        })))
        .respond_with(results())
        .expect(1)
        .mount(&server)
        .await;
    let categories = search::list_categories(&service, "fr").await.unwrap();
    assert!(categories.len() > 500, "TomTom's kinds of places come with the program");
    let pharmacy = categories.iter().find(|c| c.id == "pharmacy").expect("pharmacy").clone();
    assert_eq!(pharmacy.name, "Pharmacy");
    let query =
        PlaceQuery { text: None, category: Some(pharmacy), center: BORDEAUX, radius_m: 500.0, language: "fr".into() };
    let found = places::search_places(&service, &query).await.unwrap();
    assert_eq!(found.hits.len(), 2);
    assert_eq!(found.hits[0].place.name, "12 Cours de l'Essai", "nearest first");
    // Neither a name nor a kind: nothing is asked.
    let nothing = PlaceQuery { text: None, category: None, ..query };
    assert!(matches!(places::search_places(&service, &nothing).await, Err(ApiError::InvalidRequest(_))));
}

#[tokio::test]
async fn tomtom_serves_tiles_and_the_elevation() {
    let (server, service) = tomtom().await;
    let id = TileId { z: 3, x: 4, y: 2 };
    Mock::given(method("GET"))
        .and(path("/maps/orbis/display/raster/tile/3/4/2"))
        .and(query_param("style", "street-dark"))
        .and(query_param("tileSize", "512"))
        .and(header("TomTom-Api-Key", TOMTOM_KEY))
        .and(header("TomTom-Api-Version", "2"))
        .and(header("Accept-Language", "fr-FR"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(png(512, [1, 2, 3]), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    // High density: the same ground on 512 pixels.
    let source = TileSource::new(ServiceKind::TomTom, "street-dark", true, "fr-FR");
    let loaded: TileLoaded<TileImage> = load(&service, source, id).await;
    assert_eq!(loaded.result.unwrap().size(), 512);
    // Satellite images have their own address and size.
    Mock::given(path("/maps/orbis/display/satellite/tile/3/4/2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(png(256, [9, 9, 9]), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    let source = TileSource::new(ServiceKind::TomTom, "satellite", true, "fr");
    assert_eq!(load(&service, source, id).await.result.unwrap().size(), 256);
    Mock::given(path("/maps/orbis/display/vector/tile/3/4/2"))
        .and(header("TomTom-Api-Version", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(Vec::new(), "application/vnd.mapbox-vector-tile"))
        .expect(1)
        .mount(&server)
        .await;
    let loaded: TileLoaded<VectorTile> = load(&service, VectorSource::of(ServiceKind::TomTom), id).await;
    assert!(loaded.result.unwrap().layers.is_empty());

    // The elevation comes from a terrain tile with a pixel of margin; what
    // is at and near the point, places included, from the vector tile under
    // it, TomTom having no search for it.
    let terrain_tile = TileId::containing(BORDEAUX, 13);
    Mock::given(path(format!("/maps/orbis/display/hillshade/tile/13/{}/{}", terrain_tile.x, terrain_tile.y)))
        .respond_with(ResponseTemplate::new(200).set_body_raw(png(514, terrain(8.2)), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    let under = TileId::containing(BORDEAUX, 17);
    let (x, y) = local(BORDEAUX, under);
    Mock::given(path(format!("/maps/orbis/display/vector/tile/17/{}/{}", under.x, under.y)))
        .and(header("TomTom-Api-Version", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            mvt::tile(&[
                mvt::layer(
                    "land_use",
                    &["category", "primary_tag"],
                    &["ground", "lsr:park"],
                    &[mvt::feature(3, &[0, 0, 1, 1], &mvt::whole())],
                ),
                mvt::layer(
                    "poi",
                    &["category", "group", "name"],
                    &["pharmacy", "health", "Pharmacie de l'Exemple", "Pharmacie Lointaine"],
                    &[
                        mvt::feature(1, &[0, 0, 1, 1, 2, 2], &mvt::spot((x + 50, y))),
                        mvt::feature(1, &[0, 0, 1, 1, 2, 3], &mvt::spot((x + 3_000, y))),
                    ],
                ),
            ]),
            "application/vnd.mapbox-vector-tile",
        ))
        .expect(1)
        .mount(&server)
        .await;
    let around = nearby::around(&service, BORDEAUX, "fr").await.unwrap();
    let Some(Elevation::Height(meters)) = around.elevation else { panic!("{:?}", around.elevation) };
    assert!((meters - 8.2).abs() < 0.05, "{meters}");
    let features = around.features.unwrap();
    assert_eq!(texts(&features), ["Land use: park", "Place: Pharmacie de l'Exemple (pharmacy)"]);
    assert!(features[1].1 < 5.0, "{features:?}");
}

#[tokio::test]
async fn routes_come_from_elsewhere_with_tomtom() {
    let (_tomtom_server, service) = tomtom().await;
    // Without the routing service that needs no key, nothing routes.
    assert!(routing::planner(Some(service.clone()), None, None).is_none());
    let open = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/route"))
        .and(header("X-Client-Id", "atlasterm"))
        .and(body_partial_json(json!({"costing": "bicycle"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"trip": {
            "status": 0, "units": "kilometers", "language": "fr-FR",
            "summary": {"length": 0.5, "time": 120.0},
            "legs": [{"shape": "_p~iF~ps|U_ulLnnqC_mqNvxq`@", "summary": {"length": 0.5, "time": 120.0},
                      "maneuvers": [
                        {"type": 1, "instruction": "Partez vers l'est.", "length": 0.5, "time": 120.0,
                         "begin_shape_index": 0, "end_shape_index": 2, "street_names": ["Rue de l'Essai"]},
                        {"type": 4, "instruction": "Vous êtes arrivé.", "length": 0.0, "time": 0.0,
                         "begin_shape_index": 2, "end_shape_index": 2}]}]}})))
        .expect(1)
        .mount(&open)
        .await;
    let fallback = ValhallaClient::new(Duration::from_secs(2), &open.uri()).unwrap();
    let planner = routing::planner(Some(service), Some(fallback), None).unwrap();
    assert_eq!(planner.summary(), "Valhalla: driving, walking, cycling");
    let plan = planner.plan(&request(TravelMode::Cycling)).await.unwrap();
    assert_eq!((plan.routes[0].provider, plan.routes[0].mode), ("Valhalla", TravelMode::Cycling));
    assert!(plan.attribution.contains("OpenStreetMap") && plan.attribution.contains("fixthemap"));
    // Live traffic is not something that service knows.
    let err = planner.plan(&request(TravelMode::DrivingTraffic)).await.unwrap_err();
    assert!(err.to_string().contains("Mapbox, HERE or Esri"), "{err}");
}

// ----- Esri -----

const ESRI_KEY: &str = "NotAKeyxy0Zw9-v_u8.Tt7Ss6Rr5Qq4Pp3Oo2Nn1Mm0LlKkJjIiHhGgFfEeDdCcBbAa";
const ESRI_STYLE: &str = "/arcgis/rest/services/styles/v2/styles/arcgis/navigation";
const ESRI_IMAGERY: &str = "/arcgis/rest/services/World_Imagery/MapServer";
const ESRI_FIND: &str = "/arcgis/rest/services/World/GeocodeServer/findAddressCandidates";
const ESRI_REVERSE: &str = "/arcgis/rest/services/World/GeocodeServer/reverseGeocode";
const ESRI_SOLVE: &str = "/arcgis/rest/services/World/Route/NAServer/Route_World/solve";
const ESRI_MODES: &str = "/arcgis/rest/services/World/Utilities/GPServer/GetTravelModes/execute";

async fn esri() -> (MockServer, MapService) {
    let server = MockServer::start().await;
    let key = ApiKey::parse(ESRI_KEY, "Esri").unwrap();
    let client = EsriClient::with_base_url(key, Duration::from_secs(2), &server.uri()).unwrap();
    (server, client.into())
}

/// The header that carries the key wherever Esri accepts it.
fn bearer() -> String {
    format!("Bearer {ESRI_KEY}")
}

/// An answer with an error in its body, which Esri sends with status 200
/// as well as with failure statuses.
fn esri_error(status: u16, code: i64, message: &str, details: &[&str]) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .set_body_json(json!({"error": {"code": code, "message": message, "details": details}}))
}

const ESRI_CANDIDATES: &str = r#"{"spatialReference": {"wkid": 4326, "latestWkid": 4326}, "candidates": [
  {"address": "Pharmacie de l'Exemple", "location": {"x": -0.5790, "y": 44.8381}, "score": 100,
   "attributes": {"PlaceName": "Pharmacie de l'Exemple", "Place_addr": "1 Place de l'Essai, 33000, Bordeaux",
     "Addr_type": "POI", "Type": "Pharmacy", "Phone": "+(33)-(5)-00000000", "URL": "", "StAddr": "1 Place de l'Essai",
     "AddNum": "1", "City": "Bordeaux", "Postal": "33000", "Country": "FRA", "CntryName": "France",
     "ShortLabel": "Pharmacie de l'Exemple", "LongLabel": "Pharmacie de l'Exemple, 1 Place de l'Essai, 33000, Bordeaux, FRA"}},
  {"address": "12 Cours de l'Essai, 33000, Bordeaux", "location": {"x": -0.5793, "y": 44.8379}, "score": 99,
   "attributes": {"PlaceName": "", "Place_addr": "12 Cours de l'Essai, 33000, Bordeaux", "Addr_type": "PointAddress",
     "Type": "", "StAddr": "12 Cours de l'Essai", "AddNum": "12", "City": "Bordeaux", "Postal": "33000",
     "Country": "FRA", "CntryName": "France", "ShortLabel": "12 Cours de l'Essai",
     "LongLabel": "12 Cours de l'Essai, 33000, Bordeaux, FRA"}},
  {"address": "Café Lointain", "location": {"x": -0.5712, "y": 44.8401}, "score": 97,
   "attributes": {"PlaceName": "Café Lointain", "Place_addr": "3 Rue Lointaine, 33000, Bordeaux", "Addr_type": "POI",
     "Type": "Coffee Shop", "City": "Bordeaux", "Country": "FRA", "CntryName": "France"}}
]}"#;

fn candidates() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(ESRI_CANDIDATES, "application/json")
}

#[tokio::test]
async fn esri_checks_the_key_and_reads_the_sources() {
    let (server, service) = esri().await;
    // The style document is asked for without the key written in it; the
    // key travels in a header.
    Mock::given(method("GET"))
        .and(path(ESRI_STYLE))
        .and(query_param("echoToken", "false"))
        .and(header("X-Esri-Authorization", bearer().as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "version": 8,
            "sources": {"esri": {"type": "vector", "url": "https://example.com/VectorTileServer",
                                 "attribution": "Sources: Example Survey, © OpenStreetMap contributors\u{1b}[31m"}},
            "layers": []
        })))
        .expect(1)
        .mount(&server)
        .await;
    // The imagery's service takes the key in its query only.
    Mock::given(method("GET"))
        .and(path(ESRI_IMAGERY))
        .and(query_param("f", "json"))
        .and(query_param("token", ESRI_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"copyrightText": "Source: Example Imagery Co"})))
        .expect(1)
        .mount(&server)
        .await;
    let access = service.check().await.unwrap();
    assert!(!access.secret_token);
    // The sources as given, without the word before them nor what a
    // terminal would obey.
    let sources = Sources {
        map: "Example Survey, © OpenStreetMap contributors[31m".into(),
        imagery: Some("Example Imagery Co".into()),
    };
    assert_eq!(access.notices, Some(Notices::Esri(sources.clone())));
    let requests = server.received_requests().await.unwrap();
    let style = requests.iter().find(|r| r.url.path() == ESRI_STYLE).unwrap();
    assert!(!style.url.as_str().contains(ESRI_KEY), "the key is in a header there");

    // A key Esri refuses, with a failure status…
    let (server, service) = esri().await;
    Mock::given(path(ESRI_STYLE))
        .respond_with(esri_error(401, 498, "Token Invalid.", &["The token is either invalid or has expired."]))
        .mount(&server)
        .await;
    Mock::given(path(ESRI_IMAGERY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&server)
        .await;
    let err = service.check().await.unwrap_err();
    assert!(matches!(&err, ApiError::Unauthorized(_)), "{err:?}");
    assert_eq!(
        err.to_string(),
        "Esri rejected the API key (Token Invalid: The token is either invalid or has expired). \
         Check arcgis.api: ArcGIS keys expire, after a year at most"
    );
    // … or with status 200 and the error in the body, here repeating the
    // key: it is not shown.
    let (server, service) = esri().await;
    Mock::given(path(ESRI_STYLE))
        .respond_with(esri_error(200, 498, &format!("Invalid Token {ESRI_KEY}"), &[]))
        .mount(&server)
        .await;
    Mock::given(path(ESRI_IMAGERY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&server)
        .await;
    let err = service.check().await.unwrap_err();
    assert!(matches!(&err, ApiError::Unauthorized(_)), "{err:?}");
    assert!(!err.to_string().contains(ESRI_KEY) && err.to_string().contains("Invalid Token No…BbAa"), "{err}");

    // Without the notice of the imagery the check passes: the imagery is
    // credited to Esri alone.
    let (server, service) = esri().await;
    Mock::given(path(ESRI_STYLE))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "sources": {"esri": {"attribution": "Sources: Example Survey"}}
        })))
        .mount(&server)
        .await;
    Mock::given(path(ESRI_IMAGERY)).respond_with(ResponseTemplate::new(503)).mount(&server).await;
    let access = service.check().await.unwrap();
    assert_eq!(access.notices, Some(Notices::Esri(Sources { map: "Example Survey".into(), imagery: None })));
}

#[tokio::test]
async fn esri_searches_places_and_addresses() {
    let (server, service) = esri().await;
    // Free text, ranked by nearness to a position (longitude first).
    Mock::given(method("GET"))
        .and(path(ESRI_FIND))
        .and(query_param("f", "json"))
        .and(query_param("SingleLine", "pharmacie"))
        .and(query_param("location", "-0.579200,44.837800"))
        .and(query_param("maxLocations", "5"))
        .and(query_param("langCode", "fr"))
        .and(query_param_is_missing("category"))
        .and(query_param_is_missing("token"))
        .and(header("X-Esri-Authorization", bearer().as_str()))
        .respond_with(candidates())
        .expect(1)
        .mount(&server)
        .await;
    let found = search::forward(&service, "pharmacie", &params(Some(BORDEAUX))).await.unwrap();
    assert_eq!(found.len(), 3);
    assert_eq!((found[0].name.as_str(), found[0].feature_type.as_str()), ("Pharmacie de l'Exemple", "poi"));
    assert_eq!(found[0].categories, ["Pharmacy"]);
    assert_eq!(found[0].metadata.phone.as_deref(), Some("+33 5 00000000"));
    assert_eq!(found[1].address_line(), Some("12 Cours de l'Essai, 33000, Bordeaux, France"));

    // The address of a point; a place there is named, with its address.
    Mock::given(method("GET"))
        .and(path(ESRI_REVERSE))
        .and(query_param("location", "-0.579200,44.837800"))
        .and(query_param("langCode", "fr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "address": {"Match_addr": "9 Place de l'Essai, 33000, Bordeaux", "LongLabel": "9 Place de l'Essai, 33000, Bordeaux, FRA",
                        "ShortLabel": "9 Place de l'Essai", "Addr_type": "PointAddress", "Type": "", "PlaceName": "",
                        "AddNum": "9", "Address": "9 Place de l'Essai", "City": "Bordeaux", "Postal": "33000",
                        "CntryName": "France", "CountryCode": "FRA"},
            "location": {"x": -0.5792, "y": 44.8378, "spatialReference": {"wkid": 4326}}
        })))
        .mount(&server)
        .await;
    let address = geocoding::reverse(&service, BORDEAUX, "fr").await.unwrap();
    let best = address.best().unwrap();
    assert_eq!((best.name.as_str(), best.accuracy.as_deref()), ("9 Place de l'Essai", Some("point address")));
    assert_eq!(best.context.country_code.as_deref(), Some("FR"));
    assert_eq!(address.label().as_deref(), Some("9 Place de l'Essai, 33000, Bordeaux, France"));
    // Nowhere to name: no address, and no failure.
    Mock::given(path(ESRI_REVERSE))
        .and(query_param("location", "-30.000000,40.000000"))
        .respond_with(esri_error(
            200,
            400,
            "Cannot perform query. Invalid query parameters.",
            &["Unable to find address for the specified location."],
        ))
        .mount(&server)
        .await;
    let nothing = geocoding::reverse(&service, LatLon { lat: 40.0, lon: -30.0 }, "fr").await.unwrap();
    assert!(nothing.features.is_empty());

    // Businesses of a category, nearest first, without any text; only
    // points of interest, inside the circle.
    Mock::given(method("GET"))
        .and(path(ESRI_FIND))
        .and(query_param("category", "Pharmacy"))
        .and(query_param("location", "-0.579200,44.837800"))
        .and(query_param("maxLocations", "50"))
        .and(query_param_is_missing("SingleLine"))
        .respond_with(candidates())
        .expect(1)
        .mount(&server)
        .await;
    let categories = search::list_categories(&service, "fr").await.unwrap();
    assert!(categories.len() > 300, "Esri's categories come with the program");
    let pharmacy = categories.iter().find(|c| c.id == "Pharmacy").expect("pharmacy").clone();
    let query =
        PlaceQuery { text: None, category: Some(pharmacy), center: BORDEAUX, radius_m: 500.0, language: "fr".into() };
    let found = places::search_places(&service, &query).await.unwrap();
    let names: Vec<&str> = found.hits.iter().map(|h| h.place.name.as_str()).collect();
    assert_eq!(names, ["Pharmacie de l'Exemple"]);
    assert_eq!(found.outside_radius, 1);
    // A category the geocoder does not know is searched for as words,
    // among all points of interest.
    Mock::given(method("GET"))
        .and(path(ESRI_FIND))
        .and(query_param("category", "POI"))
        .and(query_param("SingleLine", "boulangerie bio"))
        .respond_with(candidates())
        .expect(1)
        .mount(&server)
        .await;
    let words = Category { id: "boulangerie bio".into(), name: "boulangerie bio".into() };
    let query = PlaceQuery { category: Some(words), ..query };
    assert_eq!(places::search_places(&service, &query).await.unwrap().hits.len(), 1);
}

const ESRI_SOLUTION: &str = r#"{"routes": {"spatialReference": {"wkid": 4326}, "features": [
    {"attributes": {"ObjectID": 1, "Name": "A - B", "Total_TravelTime": 6.5, "Total_Kilometers": 2.4},
     "geometry": {"paths": [[[-0.5792, 44.8378], [-0.5700, 44.8378], [-0.5566, 44.8259]]]}}]},
  "directionPoints": {"features": [
    {"attributes": {"ObjectID": 1, "Sequence": 1, "DirectionPointType": 51, "DisplayText": "Partir de A", "Name": "A"},
     "geometry": {"x": -0.5792, "y": 44.8378}},
    {"attributes": {"ObjectID": 2, "Sequence": 2, "DirectionPointType": 52, "DisplayText": "Aller vers l'est sur Rue A",
                    "Name": "Rue A"}, "geometry": {"x": -0.5792, "y": 44.8378}},
    {"attributes": {"ObjectID": 3, "Sequence": 3, "DirectionPointType": 305, "DisplayText": "Tourner à droite sur Rue B",
                    "Name": "Rue B"}, "geometry": {"x": -0.5700, "y": 44.8378}},
    {"attributes": {"ObjectID": 4, "Sequence": 4, "DirectionPointType": 50, "DisplayText": "Arriver à B, sur la gauche",
                    "Name": "B"}, "geometry": {"x": -0.5566, "y": 44.8259}}]},
  "directionLines": {"features": [
    {"attributes": {"DirectionPointID": 2, "Meters": 730.0, "Minutes": 2.0}},
    {"attributes": {"DirectionPointID": 3, "Meters": 1670.0, "Minutes": 4.5}}]}}"#;

#[tokio::test]
async fn esri_plans_routes() {
    let (server, service) = esri().await;
    // Driving with the traffic of the moment.
    Mock::given(method("GET"))
        .and(path(ESRI_SOLVE))
        .and(query_param("f", "json"))
        .and(query_param("directionsOutputType", "esriDOTFeatureSets"))
        .and(query_param("directionsLanguage", "fr"))
        .and(query_param("outSR", "4326"))
        .and(query_param("startTime", "now"))
        .and(query_param_is_missing("travelMode"))
        .and(header("X-Esri-Authorization", bearer().as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ESRI_SOLUTION, "application/json"))
        .expect(1)
        .mount(&server)
        .await;
    // Walking: the settings of the travel mode are asked for once, then sent
    // whole with each request.
    let walk = json!({"name": "Walking Time", "type": "WALK", "impedanceAttributeName": "WalkTime", "id": "w1"});
    let drive =
        json!({"name": "Driving Time", "type": "AUTOMOBILE", "impedanceAttributeName": "TravelTime", "id": "d1"});
    let walk_distance = json!({"name": "Walking Distance", "type": "WALK", "impedanceAttributeName": "Kilometers"});
    Mock::given(method("GET"))
        .and(path(ESRI_MODES))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"paramName": "supportedTravelModes", "dataType": "GPRecordSet", "value": {"features": [
                {"attributes": {"Name": "Driving Time", "TravelMode": drive.to_string()}},
                {"attributes": {"Name": "Walking Distance", "TravelMode": walk_distance.to_string()}},
                {"attributes": {"Name": "Walking Time", "TravelMode": walk.to_string()}}]}},
            {"paramName": "defaultTravelMode", "dataType": "GPString", "value": "d1"}], "messages": []})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(ESRI_SOLVE))
        .and(query_param("travelMode", walk.to_string().as_str()))
        .and(query_param_is_missing("startTime"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            ESRI_SOLUTION.replace("Total_TravelTime", "Total_WalkTime").replace("6.5", "30.0"),
            "application/json",
        ))
        .expect(2)
        .mount(&server)
        .await;
    let open = ValhallaClient::new(Duration::from_secs(2), "http://127.0.0.1:9").unwrap();
    let planner = routing::planner(Some(service.clone()), Some(open), None).unwrap();
    assert_eq!(
        planner.summary(),
        "ArcGIS Routing: driving, driving (live traffic), walking · Valhalla: cycling",
        "cycling falls to the routing service that needs no key"
    );
    let mut asked = request(TravelMode::DrivingTraffic);
    asked.alternatives = true;
    let plan = planner.plan(&asked).await.unwrap();
    let route = &plan.routes[0];
    assert_eq!((route.provider, route.mode), ("ArcGIS Routing", TravelMode::DrivingTraffic));
    assert_eq!((route.distance_m, route.duration_s), (2_400.0, 390.0));
    let texts: Vec<&str> = route.steps.iter().map(|s| s.instruction.as_str()).collect();
    assert_eq!(texts, ["Aller vers l'est sur Rue A", "Tourner à droite sur Rue B", "Arriver à B, sur la gauche"]);
    assert_eq!(route.summary, "Rue A, Rue B");
    assert_eq!(plan.attribution, "Powered by Esri");
    assert_eq!(plan.notices, ["ArcGIS Routing gives no alternative routes."]);
    for _ in 0..2 {
        let plan = planner.plan(&request(TravelMode::Walking)).await.unwrap();
        assert_eq!((plan.routes[0].mode, plan.routes[0].duration_s), (TravelMode::Walking, 1_800.0));
        assert_eq!(plan.routes[0].steps[0].travel.as_deref(), Some("walking"));
    }

    // No way between the stops: no route, with Esri's reason.
    let (server, service) = esri().await;
    Mock::given(path(ESRI_SOLVE))
        .respond_with(esri_error(
            200,
            400,
            "Unable to complete operation.",
            &["Location \"B\" in \"Stops\" is unlocated. Need at least 2 valid stops."],
        ))
        .mount(&server)
        .await;
    let planner = routing::planner(Some(service), None, None).unwrap();
    let err = planner.plan(&request(TravelMode::Driving)).await.unwrap_err();
    assert!(err.to_string().contains("Esri found no route"), "{err}");
    assert!(err.to_string().contains("is unlocated"), "{err}");
    // Without the routing service that needs no key, nothing cycles.
    let err = planner.plan(&request(TravelMode::Cycling)).await.unwrap_err();
    assert!(matches!(err, RoutingError::Unsupported { .. }), "{err:?}");
    assert!(err.to_string().contains("Mapbox or HERE"), "{err}");
}

#[tokio::test]
async fn esri_serves_tiles_and_the_elevation() {
    let (server, service) = esri().await;
    let id = TileId { z: 3, x: 4, y: 2 };
    // Maps as images: level, row, column; labels in a language Esri has.
    Mock::given(method("GET"))
        .and(path("/arcgis/rest/services/static-basemap-tiles-service/v1/arcgis/navigation/static/tile/3/2/4"))
        .and(query_param("language", "fr"))
        .and(query_param_is_missing("token"))
        .and(header("X-Esri-Authorization", bearer().as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_raw(png(512, [1, 2, 3]), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    let source = TileSource::new(ServiceKind::Esri, "arcgis/navigation", true, "fr-FR");
    let loaded: TileLoaded<TileImage> = load(&service, source, id).await;
    assert_eq!(loaded.result.unwrap().size(), 512);
    // The imagery and the vector tiles take the key in their query.
    Mock::given(method("GET"))
        .and(path("/arcgis/rest/services/World_Imagery/MapServer/tile/3/2/4"))
        .and(query_param("token", ESRI_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_raw(png(256, [9, 9, 9]), "image/jpeg"))
        .expect(1)
        .mount(&server)
        .await;
    let source = TileSource::new(ServiceKind::Esri, "arcgis/imagery", false, "fr");
    assert_eq!(load(&service, source, id).await.result.unwrap().size(), 256);
    Mock::given(method("GET"))
        .and(path("/arcgis/rest/services/World_Basemap_v2/VectorTileServer/tile/3/2/4.pbf"))
        .and(query_param("token", ESRI_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_raw(Vec::new(), "application/octet-stream"))
        .expect(1)
        .mount(&server)
        .await;
    let loaded: TileLoaded<VectorTile> = load(&service, VectorSource::of(ServiceKind::Esri), id).await;
    assert!(loaded.result.unwrap().layers.is_empty());
    // A tile server that refuses the key says so in a text body, with
    // status 200.
    Mock::given(path("/arcgis/rest/services/World_Basemap_v2/VectorTileServer/tile/3/2/5.pbf"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            r#"{"error":{"code":499,"message":"Token Required.","details":[]}}"#,
            "text/plain;charset=utf-8",
        ))
        .mount(&server)
        .await;
    let loaded: TileLoaded<VectorTile> =
        load(&service, VectorSource::of(ServiceKind::Esri), TileId { z: 3, x: 5, y: 2 }).await;
    assert!(
        matches!(&loaded.result, Err(TileFailure::Failed { error: ApiError::Unauthorized(_) })),
        "{:?}",
        loaded.result.err()
    );

    // The elevation comes from Esri's elevation service; the places nearby
    // from the geocoder, within 60 m.
    Mock::given(method("GET"))
        .and(path("/arcgis/rest/services/elevation-service/v1/elevation/at-point"))
        .and(query_param("lon", "-0.579200"))
        .and(query_param("lat", "44.837800"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "result": {"point": {"x": -0.5792, "y": 44.8378, "z": 9.4, "spatialReference": {"wkid": 4326}}},
            "elevationInfo": {"relativeTo": "meanSeaLevel"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(ESRI_FIND))
        .and(query_param("category", "POI"))
        .respond_with(candidates())
        .expect(1)
        .mount(&server)
        .await;
    let under = TileId::containing(BORDEAUX, 16);
    Mock::given(method("GET"))
        .and(path(format!(
            "/arcgis/rest/services/World_Basemap_v2/VectorTileServer/tile/16/{}/{}.pbf",
            under.y, under.x
        )))
        .and(query_param("token", ESRI_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            mvt::tile(&[mvt::layer("Park or farming", &[], &[], &[mvt::feature(3, &[], &mvt::whole())])]),
            "application/octet-stream",
        ))
        .expect(1)
        .mount(&server)
        .await;
    let around = nearby::around(&service, BORDEAUX, "fr").await.unwrap();
    assert_eq!(around.elevation, Some(Elevation::Height(9.4)));
    let features = around.features.unwrap();
    assert_eq!(texts(&features), ["Land use: park or farming", "Place: Pharmacie de l'Exemple (Pharmacy)"]);
    assert!((30.0..45.0).contains(&features[1].1), "{}", features[1].1);
}

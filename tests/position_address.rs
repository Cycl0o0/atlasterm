// SPDX-License-Identifier: AGPL-3.0-only
//! The address of the current position is looked up only for precise
//! positions, and not again until the position has moved (against a local
//! mock server).

use atlasterm::api::mapbox::{AccessToken, MapboxClient};
use atlasterm::app::{App, AppEvent, AppParts, View};
use atlasterm::config::Config;
use atlasterm::geolocation::{Fix, LocationEvent, PositionSource, ProviderKind};
use atlasterm::map::MapView;
use atlasterm::map::caps::{ColorDepth, TerminalCaps};
use atlasterm::map::mvt::VectorTile;
use atlasterm::map::raster::TileImage;
use atlasterm::map::tiles::{Notify, TileManager, TileSource, VectorSource};
use atlasterm::map::viewport::Viewport;
use atlasterm::storage::FavoritesStore;
use atlasterm::utils::{LatLon, geodesy};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "pk.eyJ1IjoidGVzdCIsImEiOiJ0ZXN0In0.dGVzdC1zaWduYXR1cmU";
const BORDEAUX: LatLon = LatLon { lat: 44.8378, lon: -0.5792 };

fn app(dir: &tempfile::TempDir, client: MapboxClient) -> (App, UnboundedReceiver<AppEvent>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let notify: Notify<TileImage> = Arc::new(|_| {});
    let tiles = TileManager::new(
        None,
        None,
        TileSource::new(atlasterm::api::ServiceKind::Mapbox, "mapbox/streets-v12", false, "en"),
        notify,
    );
    let vector_notify: Notify<VectorTile> = Arc::new(|_| {});
    let vectors = TileManager::new(None, None, VectorSource::streets(), vector_notify);
    let caps = TerminalCaps {
        color: ColorDepth::Ansi256,
        unicode: true,
        graphics: None,
        cell_px: None,
        multiplexer: false,
        imageless: None,
        braille_font: false,
        probe: None,
    };
    let config = Config::default();
    let map = MapView::new(Viewport::new(BORDEAUX, 14.0), tiles, vectors, caps, config.map.renderer, config.map.color);
    let app = App::new(AppParts {
        config,
        overridden: Vec::new(),
        config_path: dir.path().join("config.toml"),
        client: Some(client.into()),
        // No key file is read, not even the project's.
        credential_files: atlasterm::api::ServiceKind::ALL
            .iter()
            .map(|kind| (*kind, dir.path().join(format!("absent-{}", kind.credentials_file()))))
            .collect(),
        map,
        favorites: FavoritesStore::load(dir.path().join("favorites.json")).map_err(|e| e.to_string()),
        tx,
        positioned: true,
        first_fix_zoom: None,
    });
    (app, rx)
}

fn fix(position: LatLon, source: PositionSource, accuracy_m: f64) -> AppEvent {
    let provider = if source == PositionSource::IpAddress { ProviderKind::Ip } else { ProviderKind::CoreLocation };
    AppEvent::Location(LocationEvent::Fix(Fix {
        position,
        accuracy_m: Some(accuracy_m),
        accuracy_estimated: false,
        altitude_m: None,
        speed_mps: None,
        course_deg: None,
        source,
        provider,
        quality: None,
        satellites: None,
        hdop: None,
        timestamp: jiff::Timestamp::now(),
        detail: None,
    }))
}

fn screen(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(140, 40)).unwrap();
    terminal.draw(|f| atlasterm::ui::draw(f, app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..40).map(|y| (0..140).map(|x| buffer[(x, y)].symbol().to_owned()).collect::<String>() + "\n").collect()
}

#[tokio::test]
async fn looks_up_precise_positions_only_and_not_too_often() {
    let server = MockServer::start().await;
    let body = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/geocode_reverse.json"));
    Mock::given(path("/search/geocode/v6/reverse"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body.unwrap(), "application/json"))
        // Exactly one lookup in this test.
        .expect(1)
        .mount(&server)
        .await;
    let client =
        MapboxClient::with_base_url(AccessToken::parse(TOKEN).unwrap(), Duration::from_secs(2), &server.uri()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (mut app, mut rx) = app(&dir, client);

    // An IP position is too coarse for an address.
    app.on_event(fix(BORDEAUX, PositionSource::IpAddress, 25_000.0));
    assert!(!app.position_address.is_pending());
    assert!(screen(&mut app).contains("Address     for positions within ±200 m"));

    // A precise one is looked up.
    app.on_event(fix(BORDEAUX, PositionSource::Wifi, 35.0));
    assert!(app.position_address.is_pending());
    let event = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
    assert!(matches!(event, AppEvent::PositionAddress { .. }));
    app.on_event(event);
    assert!(!app.position_address.is_pending());
    let address = app.position_address.result.ready().and_then(|r| r.label()).unwrap();
    assert_eq!(address, "6 Place Rohan, 33000 Bordeaux, France");

    // Shown with the position, in the information and location views.
    assert!(screen(&mut app).contains("6 Place Rohan, 33000 Bordeaux"));
    app.view = View::Location;
    assert!(screen(&mut app).contains("6 Place Rohan, 33000 Bordeaux"));

    // A few meters away: same address. Farther: not again within 20 s.
    let near = geodesy::destination(BORDEAUX, 90.0, 20.0);
    app.on_event(fix(near, PositionSource::Wifi, 35.0));
    assert!(!app.position_address.is_pending());
    let far = geodesy::destination(BORDEAUX, 90.0, 300.0);
    app.on_event(fix(far, PositionSource::Wifi, 35.0));
    app.on_tick();
    assert!(!app.position_address.is_pending());

    // Turned off in the settings: nothing is shown or requested.
    app.config.geolocation.lookup_address = false;
    assert!(!screen(&mut app).contains("Place Rohan"));
}

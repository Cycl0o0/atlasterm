// SPDX-License-Identifier: AGPL-3.0-only
//! Turn-by-turn navigation in the application: starting it from the route
//! planner, instructions as the position moves, leaving the route and
//! arriving. Voice and notifications are off, so nothing leaves the test.

use atlasterm::app::{App, AppEvent, AppParts, Focus, Loadable, View};
use atlasterm::config::Config;
use atlasterm::geolocation::{Fix, LocationEvent, PositionSource, ProviderKind};
use atlasterm::map::MapView;
use atlasterm::map::caps::{ColorDepth, TerminalCaps};
use atlasterm::map::mvt::VectorTile;
use atlasterm::map::raster::TileImage;
use atlasterm::map::tiles::{Notify, TileManager, TileSource, VectorSource};
use atlasterm::map::viewport::Viewport;
use atlasterm::routing::{Maneuver, Route, RoutePlan, RouteStep, TravelMode};
use atlasterm::storage::FavoritesStore;
use atlasterm::utils::{LatLon, geodesy};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::sync::Arc;

const START: LatLon = LatLon { lat: 44.8378, lon: -0.5792 };

fn app(dir: &tempfile::TempDir) -> App {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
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
    let mut config = Config::default();
    config.navigation.voice = false;
    config.navigation.notifications = false;
    config.transit.enabled = false;
    let map = MapView::new(Viewport::new(START, 14.0), tiles, vectors, caps, config.map.renderer, config.map.color);
    App::new(AppParts {
        config,
        overridden: Vec::new(),
        config_path: dir.path().join("config.toml"),
        client: None,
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
    })
}

/// 300 m east, then 300 m north, with spoken instructions.
fn route(mode: TravelMode) -> Route {
    let corner = geodesy::destination(START, 90.0, 300.0);
    let end = geodesy::destination(corner, 0.0, 300.0);
    let step = |instruction: &str, kind: &str, location, voice: &[(f64, &str)]| RouteStep {
        instruction: instruction.into(),
        maneuver: Maneuver { kind: kind.into(), modifier: Some("left".into()) },
        distance_m: 300.0,
        duration_s: 220.0,
        location,
        bearing_after: None,
        travel: None,
        voice: voice.iter().map(|(d, t)| (*d, (*t).to_owned())).collect(),
    };
    Route {
        mode,
        provider: "test",
        distance_m: 600.0,
        duration_s: 440.0,
        summary: "Test route".into(),
        geometry: vec![START, corner, end],
        steps: vec![
            step(
                "Head east on Rue A",
                "depart",
                START,
                &[(300.0, "Head east on Rue A"), (50.0, "In 50 meters, turn left onto Rue B")],
            ),
            step("Turn left onto Rue B", "turn", corner, &[(30.0, "You have arrived at your destination")]),
            step("You have arrived", "arrive", end, &[]),
        ],
        legs: Vec::new(),
        departure: None,
        arrival: None,
        transfers: None,
    }
}

fn fix(position: LatLon) -> AppEvent {
    AppEvent::Location(LocationEvent::Fix(Fix {
        position,
        accuracy_m: Some(8.0),
        accuracy_estimated: false,
        altitude_m: None,
        speed_mps: Some(1.3),
        course_deg: None,
        source: PositionSource::Satellite,
        provider: ProviderKind::Gpsd,
        quality: None,
        satellites: None,
        hdop: None,
        timestamp: jiff::Timestamp::now(),
        detail: None,
    }))
}

fn key(app: &mut App, code: KeyCode) {
    app.on_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

fn screen(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal.draw(|f| atlasterm::ui::draw(f, app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..40).map(|y| (0..120).map(|x| buffer[(x, y)].symbol().to_owned()).collect::<String>() + "\n").collect()
}

fn plan(app: &mut App, route: Route) {
    app.route.lines = vec![Arc::from(route.geometry.as_slice())];
    app.route.plan = Loadable::Ready(RoutePlan { routes: vec![route], notices: Vec::new(), attribution: "test" });
    app.view = View::Route;
    app.focus = Focus::Panel;
}

#[tokio::test]
async fn guides_from_start_to_arrival() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(&dir);
    // Without a position, navigation does not start.
    plan(&mut app, route(TravelMode::Walking));
    key(&mut app, KeyCode::Char('n'));
    assert!(app.navigation.is_none());

    app.on_event(fix(START));
    key(&mut app, KeyCode::Char('n'));
    let nav = app.navigation.as_ref().expect("navigating");
    assert_eq!(nav.instruction.as_deref(), Some("Head east on Rue A"));
    assert_eq!(app.view, View::Navigation);
    assert!(app.follow);
    let text = screen(&mut app);
    assert!(text.contains("Turn left onto Rue B") && text.contains("Remaining"), "{text}");

    // Walking along: the turn is announced before the corner.
    app.on_event(fix(geodesy::destination(START, 90.0, 150.0)));
    assert_eq!(app.navigation.as_ref().unwrap().instruction.as_deref(), Some("Head east on Rue A"));
    app.on_event(fix(geodesy::destination(START, 90.0, 260.0)));
    assert_eq!(app.navigation.as_ref().unwrap().instruction.as_deref(), Some("In 50 meters, turn left onto Rue B"));
    let remaining = app.navigation.as_ref().unwrap().progress.remaining_m;
    assert!((remaining - 340.0).abs() < 10.0, "{remaining}");

    // Arriving ends the guidance.
    let corner = geodesy::destination(START, 90.0, 300.0);
    app.on_event(fix(geodesy::destination(corner, 0.0, 295.0)));
    assert!(app.navigation.is_none());
    assert!(app.status.as_ref().unwrap().text.contains("arrived"));
    assert_eq!(app.view, View::Route);
}

#[tokio::test]
async fn leaving_a_public_transport_route_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(&dir);
    app.on_event(fix(START));
    plan(&mut app, route(TravelMode::Transit));
    key(&mut app, KeyCode::Char('n'));
    assert!(app.navigation.is_some());
    // Far from the route for three fixes; public transport is not rerouted.
    for _ in 0..3 {
        app.on_event(fix(geodesy::destination(START, 180.0, 400.0)));
    }
    let nav = app.navigation.as_ref().unwrap();
    assert!(nav.progress.off_route && !nav.rerouting);
    assert!(app.status.as_ref().unwrap().text.contains("left the planned route"));
    // Stopping.
    key(&mut app, KeyCode::Char('n'));
    assert!(app.navigation.is_none());
}

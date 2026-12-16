// SPDX-License-Identifier: AGPL-3.0-only
//! Drawing the interface at various terminal sizes (including resizes and
//! sizes too small to use), without a network.

use atlasterm::api::here::HereClient;
use atlasterm::api::key::ApiKey;
use atlasterm::api::mapbox::ApiError;
use atlasterm::api::tomtom::TomTomClient;
use atlasterm::api::{MapService, ServiceKind};
use atlasterm::app::{App, AppEvent, AppParts, Setting, TokenState};
use atlasterm::config::Config;
use atlasterm::geolocation::{Fix, LocationEvent, PositionSource, ProviderKind};
use atlasterm::map::MapView;
use atlasterm::map::caps::{ColorDepth, TerminalCaps};
use atlasterm::map::mvt::VectorTile;
use atlasterm::map::raster::TileImage;
use atlasterm::map::tiles::{Notify, TileManager, TileSource, VectorSource};
use atlasterm::map::viewport::Viewport;
use atlasterm::storage::FavoritesStore;
use atlasterm::utils::LatLon;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn app(dir: &tempfile::TempDir) -> App {
    app_with(dir, true)
}

/// `positioned`: the map was placed at startup (otherwise the first position
/// fix places it).
fn app_with(dir: &tempfile::TempDir, positioned: bool) -> App {
    app_in(dir, positioned, false)
}

/// `braille`: the terminal's font has braille characters (then the map is
/// drawn with them rather than with half blocks).
fn app_in(dir: &tempfile::TempDir, positioned: bool, braille: bool) -> App {
    build(dir, positioned, braille, Vec::new()).0
}

/// The application with the receiver of its background results, and the
/// credential files it is told to use.
fn build(
    dir: &tempfile::TempDir,
    positioned: bool,
    braille: bool,
    credential_files: Vec<(ServiceKind, PathBuf)>,
) -> (App, UnboundedReceiver<AppEvent>) {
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
        braille_font: braille,
        probe: None,
    };
    // A service without a key file of its own here has none: the files in
    // the folder the tests run in (the project's) are never read.
    let mut credential_files = credential_files;
    for kind in ServiceKind::ALL {
        if !credential_files.iter().any(|(k, _)| *k == kind) {
            credential_files.push((kind, dir.path().join(format!("absent-{}", kind.credentials_file()))));
        }
    }
    let config = Config::default();
    let map = MapView::new(
        Viewport::new(LatLon { lat: 44.8378, lon: -0.5792 }, 14.0),
        tiles,
        vectors,
        caps,
        config.map.renderer,
        config.map.color,
    );
    let app = App::new(AppParts {
        config,
        overridden: Vec::new(),
        config_path: dir.path().join("config.toml"),
        client: None,
        credential_files,
        map,
        favorites: FavoritesStore::load(dir.path().join("favorites.json")).map_err(|e| e.to_string()),
        tx,
        positioned,
        first_fix_zoom: None,
    });
    (app, rx)
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| atlasterm::ui::draw(f, app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .map(|y| (0..width).map(|x| buffer[(x, y)].symbol().to_owned()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn key(app: &mut App, code: KeyCode) {
    app.on_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

#[tokio::test]
async fn draws_at_many_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(&dir);
    for (w, h) in [(160, 48), (120, 40), (100, 30), (80, 24), (60, 16), (40, 12)] {
        let screen = render(&mut app, w, h);
        assert!(screen.contains("AtlasTerm"), "{w}x{h}");
        assert!(screen.contains("Map"), "{w}x{h}");
        assert!(screen.contains('▀'), "map drawn with half blocks at {w}x{h}");
        assert!(app.hits.map.width > 0 && app.hits.map.height > 0);
        // Side panel on wide terminals, below the map on narrow ones.
        if w >= 100 {
            assert!(app.hits.panel.x > app.hits.map.x);
        } else {
            assert!(app.hits.panel.y > app.hits.map.y);
        }
    }
    let tiny = render(&mut app, 30, 8);
    assert!(tiny.contains("Terminal too small"));
}

#[tokio::test]
async fn every_view_renders() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(&dir);
    let _ = render(&mut app, 120, 40);
    for (c, title) in [
        ('s', "Search"),
        ('b', "Places & businesses"),
        ('r', "Route planner"),
        ('l', "Location & GPS"),
        ('f', "Favorites"),
        (',', "Settings"),
        ('?', "Help"),
        ('a', "About"),
        ('m', "Point information"),
    ] {
        key(&mut app, KeyCode::Esc); // leave any text field
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Char(c));
        let screen = render(&mut app, 120, 40);
        assert!(screen.contains(title), "view {c}: {title}");
    }
    let about = {
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Char('a'));
        render(&mut app, 120, 40)
    };
    assert!(about.contains("Cycl0o0"));
    assert!(about.contains("Affero"), "license named");
    assert!(about.contains("© OpenStreetMap"));
}

#[tokio::test]
async fn point_selection_without_network_shows_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(&dir);
    let _ = render(&mut app, 120, 40);
    key(&mut app, KeyCode::Char('p'));
    assert!(app.point_cursor.is_some());
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    let selection = app.selection.clone().expect("selected");
    assert!(app.point_cursor.is_none());
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains(&format!("{:.6}", selection.point.lat)));
    assert!(screen.contains("no Mapbox token"), "lookups explain why they failed");
    // Mouse: a click on the map selects the point under the cursor.
    let map = app.hits.map;
    app.on_terminal_event(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: map.x + 3,
        row: map.y + 3,
        modifiers: KeyModifiers::NONE,
    }));
    app.on_terminal_event(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: map.x + 3,
        row: map.y + 3,
        modifiers: KeyModifiers::NONE,
    }));
    assert_ne!(app.selection.unwrap().point, selection.point);
}

#[tokio::test]
async fn keyboard_navigation_changes_the_view() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(&dir);
    let _ = render(&mut app, 120, 40);
    let start = app.map.viewport().center();
    key(&mut app, KeyCode::Right);
    assert!(app.map.viewport().center().lon > start.lon);
    key(&mut app, KeyCode::Char('+'));
    assert_eq!(app.map.viewport().zoom(), 15.0);
    key(&mut app, KeyCode::Char('-'));
    key(&mut app, KeyCode::Char('-'));
    assert_eq!(app.map.viewport().zoom(), 13.0);
    // Coordinates typed in the search are reverse geocoded, not searched.
    key(&mut app, KeyCode::Char('s'));
    for c in "48.8584, 2.2945".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    key(&mut app, KeyCode::Enter);
    let selected = app.selection.clone().unwrap().point;
    assert!((selected.lat - 48.8584).abs() < 1e-9 && (selected.lon - 2.2945).abs() < 1e-9);
    key(&mut app, KeyCode::Char('q'));
    assert!(app.quit);
}

#[tokio::test]
async fn settings_are_saved_without_command_line_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(&dir);
    let _ = render(&mut app, 120, 40);
    key(&mut app, KeyCode::Char(','));
    let row = atlasterm::app::Setting::ALL.iter().position(|s| *s == atlasterm::app::Setting::Units).unwrap();
    for _ in 0..row {
        key(&mut app, KeyCode::Down);
    }
    key(&mut app, KeyCode::Right);
    let (saved, _) = Config::load(Some(&dir.path().join("config.toml"))).unwrap();
    assert_eq!(saved.ui.units, atlasterm::utils::format::Units::Imperial);
}

fn fix(position: LatLon, source: PositionSource, accuracy_m: f64) -> AppEvent {
    let provider = if source == PositionSource::IpAddress { ProviderKind::Ip } else { ProviderKind::Termux };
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

const IP_POSITION: LatLon = LatLon { lat: 48.8566, lon: 2.3522 };
const PRECISE: LatLon = LatLon { lat: 44.8378, lon: -0.5792 };

/// Equal up to the rounding of the map projection.
fn near(a: LatLon, b: LatLon) -> bool {
    (a.lat - b.lat).abs() < 1e-9 && (a.lon - b.lon).abs() < 1e-9
}

#[tokio::test]
async fn a_precise_fix_replaces_the_view_of_an_ip_position() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with(&dir, false);
    // IP positioning answers first: a wide view around it.
    app.on_event(fix(IP_POSITION, PositionSource::IpAddress, 25_000.0));
    assert!(near(app.map.viewport().center(), IP_POSITION) && app.map.viewport().zoom() == 11.0);
    // The precise position arrives later: the map moves there.
    app.on_event(fix(PRECISE, PositionSource::System, 100.0));
    assert!(near(app.map.viewport().center(), PRECISE) && app.map.viewport().zoom() == 14.0);
}

#[tokio::test]
async fn a_moved_map_stays_where_the_user_put_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with(&dir, false);
    app.on_event(fix(IP_POSITION, PositionSource::IpAddress, 25_000.0));
    key(&mut app, KeyCode::Char('+'));
    let view = (app.map.viewport().center(), app.map.viewport().zoom());
    app.on_event(fix(PRECISE, PositionSource::System, 100.0));
    assert_eq!((app.map.viewport().center(), app.map.viewport().zoom()), view);
}

#[tokio::test]
async fn terminals_without_images_show_the_braille_map() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_in(&dir, true, true);
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("Mapbox Streets data · braille"), "{screen}");
    assert!(!screen.contains('▀'));
    // Half blocks stay a choice in the settings.
    key(&mut app, KeyCode::Char(','));
    let row = atlasterm::app::Setting::ALL.iter().position(|s| *s == atlasterm::app::Setting::Renderer).unwrap();
    for _ in 0..row {
        key(&mut app, KeyCode::Down);
    }
    // The list holds what this terminal can show: no image protocol is
    // switched on, even in passing, where none is known to work.
    use atlasterm::map::caps::{RenderMode, RendererChoice};
    assert!(!app.repaint);
    key(&mut app, KeyCode::Right);
    assert_eq!(app.config.map.renderer, RendererChoice::Halfblock);
    assert_eq!(app.map.mode(), RenderMode::Halfblock);
    // The screen is drawn in full after a change of renderer.
    assert!(std::mem::take(&mut app.repaint));
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("half-blocks · N↑") && screen.contains('▀'), "{screen}");
    let mut seen = vec![app.config.map.renderer];
    for _ in 0..3 {
        key(&mut app, KeyCode::Right);
        seen.push(app.config.map.renderer);
        assert!(!matches!(app.map.mode(), RenderMode::Graphics(_)));
    }
    assert_eq!(seen, [RendererChoice::Halfblock, RendererChoice::Braille, RendererChoice::Ascii, RendererChoice::Auto]);
    key(&mut app, KeyCode::Left);
    assert_eq!(app.config.map.renderer, RendererChoice::Ascii);
    // A protocol set in the configuration file that is not offered here
    // gives way to `auto` on the first change.
    app.config.map.renderer = RendererChoice::Iterm2;
    key(&mut app, KeyCode::Right);
    assert_eq!(app.config.map.renderer, RendererChoice::Auto);
    // Ctrl+L asks for the screen to be drawn again.
    app.repaint = false;
    app.on_terminal_event(Event::Key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL)));
    assert!(app.repaint && app.dirty);
}

/// Applies background results until the answer to the check of the
/// credentials has come.
async fn credentials_checked(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("an answer in time").unwrap();
        let answer = matches!(event, AppEvent::Token { .. });
        app.on_event(event);
        if answer {
            return;
        }
    }
}

fn setting_row(app: &mut App, setting: Setting) {
    key(app, KeyCode::Esc);
    key(app, KeyCode::Char(','));
    for _ in 0..Setting::ALL.len() {
        key(app, KeyCode::Up);
    }
    for _ in 0..Setting::ALL.iter().position(|s| *s == setting).unwrap() {
        key(app, KeyCode::Down);
    }
}

#[tokio::test]
async fn the_map_and_its_notices_follow_the_map_service() {
    // HERE: a valid key, and the suppliers of its two kinds of tiles (the
    // content is made up).
    let here = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/copyright"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "copyrights": {"land": [{"label": "Survey A", "copyrightText": "Copyright Survey A", "minLevel": 11,
                "maxLevel": 20, "boundingBoxes": [{"west": -1.0, "south": 44.0, "east": 0.0, "north": 45.0}]}]},
            "resources": {"base": {"styles": {"explore.day": ["land"]}}}
        })))
        .mount(&here)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/vectortiles/copyright"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "base": [{"label": "Survey V", "alt": "Copyright Survey V", "minLevel": 9, "maxLevel": 20,
                      "boxes": [[44.0, -1.0, 45.0, 0.0]]}]
        })))
        .mount(&here)
        .await;
    // Every vector tile is an empty one; raster tiles are not found.
    Mock::given(path_regex(r"^/v2/vectortiles/base/mc/\d+/\d+/\d+/omv$"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&here)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let (mut app, mut rx) = build(&dir, true, true, Vec::new());
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("no Mapbox token") && screen.contains("© Mapbox © OpenStreetMap"), "{screen}");

    let key_of = |text, service| ApiKey::parse(text, service).unwrap();
    let client = HereClient::with_base_url(
        key_of("Zx3kQ9-a_bCdEfGhIjKlMnOpQrStUvWxYz012345678", "HERE"),
        Duration::from_secs(5),
        &here.uri(),
    );
    // What Mapbox found before the switch does not stay under HERE's name,
    // and its answers still on their way are not taken for HERE's.
    app.select_point(LatLon { lat: 44.84, lon: -0.57 }, Some("A point".into()), None);
    app.set_service(MapService::Here(client.unwrap()));
    assert_eq!((app.service(), &app.token), (ServiceKind::Here, &TokenState::Checking));
    let mapbox_categories = vec![atlasterm::api::search::Category { id: "cafe".into(), name: "Café".into() }];
    app.on_event(AppEvent::Categories { service: ServiceKind::Mapbox, result: Ok(mapbox_categories) });
    assert!(app.places.categories.ready().is_none());
    let selection = app.selection.as_ref().expect("the point stays selected");
    assert!(selection.reverse.is_loading() && selection.nearby.is_loading(), "looked up again with HERE");
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("HERE …") && screen.contains("HERE map data · braille"), "{screen}");
    credentials_checked(&mut app, &mut rx).await;
    assert_eq!(app.token, TokenState::Valid);
    // The text map is drawn from the vector tiles: their supplier here.
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("HERE ✓"), "{screen}");
    assert!(screen.contains(" HERE, Survey V ") && !screen.contains("Mapbox"), "{screen}");
    // Far from the supplier's area, HERE alone.
    let bordeaux = app.map.viewport().center();
    app.map.viewport_mut().set_center(LatLon { lat: 10.0, lon: 20.0 });
    assert!(!render(&mut app, 120, 40).contains("Survey"));
    app.map.viewport_mut().set_center(bordeaux);
    // Maps of images have the suppliers of their style.
    setting_row(&mut app, Setting::Renderer);
    key(&mut app, KeyCode::Right);
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("HERE explore.day · half-blocks") && screen.contains(" HERE, Survey A "), "{screen}");
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Char('a'));
    let about = render(&mut app, 120, 40);
    assert!(about.contains("Supplier terms and notices") && about.contains("Survey A: Copyright Survey A"), "{about}");
    assert!(about.contains("HERE Raster Tile, Vector Tile"), "{about}");

    // TomTom: the caption its Copyrights API gives is the notice.
    let tomtom = MockServer::start().await;
    Mock::given(path("/maps/orbis/copyrights/caption.json"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"copyrightsCaption": "©Example Maps, ©OpenStreetMap"})),
        )
        .mount(&tomtom)
        .await;
    let client = TomTomClient::with_base_url(
        key_of("AbCdEfGhIjKlMnOpQrStUvWxYz012345", "TomTom"),
        Duration::from_secs(5),
        &tomtom.uri(),
    );
    app.set_service(MapService::TomTom(client.unwrap()));
    // A late answer about the service used before is not this one's.
    app.on_event(AppEvent::Token { service: ServiceKind::Here, result: Err(ApiError::Unauthorized("late".into())) });
    assert_eq!(app.token, TokenState::Checking);
    assert!(render(&mut app, 120, 40).contains("© TomTom © OpenStreetMap"), "the notice before the caption is known");
    credentials_checked(&mut app, &mut rx).await;
    let about = render(&mut app, 120, 40);
    assert!(about.contains("TomTom ✓") && about.contains("©Example Maps, ©OpenStreetMap"), "{about}");
    assert!(about.contains("© TomTom. All rights reserved.") && !about.contains("Survey"), "{about}");
    // TomTom's routing is not used: the service that needs no key routes.
    let routing = app.planner.as_ref().map(|p| p.summary()).unwrap_or_default();
    assert_eq!(routing, "Valhalla: driving, walking, cycling · Transitous: public transport");
}

#[tokio::test]
async fn a_service_without_credentials_is_not_switched_to() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _rx) = build(&dir, true, false, Vec::new());
    let _ = render(&mut app, 120, 40);
    setting_row(&mut app, Setting::Service);
    key(&mut app, KeyCode::Right);
    assert_eq!(app.service(), ServiceKind::Mapbox);
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("No other map service can be used"), "{screen}");
    // A key file that cannot be a key is refused with its reason, and the
    // key itself is not shown.
    std::fs::write(dir.path().join("absent-here.api"), "qwertz\n").unwrap();
    key(&mut app, KeyCode::Right);
    let status = app.status.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    assert!(status.contains("HERE: the HERE API key is malformed") && !status.contains("qwertz"), "{status}");
    assert_eq!(app.service(), ServiceKind::Mapbox);
}

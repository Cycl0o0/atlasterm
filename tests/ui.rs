// SPDX-License-Identifier: AGPL-3.0-only
//! Drawing the interface at various terminal sizes (including resizes and
//! sizes too small to use), without a network.

use atlasterm::app::{App, AppEvent, AppParts};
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
use std::sync::Arc;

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
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let notify: Notify<TileImage> = Arc::new(|_| {});
    let tiles = TileManager::new(None, None, TileSource { style: "mapbox/streets-v12".into(), hidpi: false }, notify);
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
    let config = Config::default();
    let map = MapView::new(
        Viewport::new(LatLon { lat: 44.8378, lon: -0.5792 }, 14.0),
        tiles,
        vectors,
        caps,
        config.map.renderer,
        config.map.color,
    );
    App::new(AppParts {
        config,
        overridden: Vec::new(),
        config_path: dir.path().join("config.toml"),
        client: None,
        map,
        favorites: FavoritesStore::load(dir.path().join("favorites.json")).map_err(|e| e.to_string()),
        tx,
        positioned,
        first_fix_zoom: None,
    })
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

// SPDX-License-Identifier: AGPL-3.0-only
//! Application state, input handling and background requests.

use crate::api::geocoding::{self, ReverseGeocode};
use crate::api::here::copyright::{self, Credit};
use crate::api::mapbox::ApiError;
use crate::api::nearby::{self, Surroundings};
use crate::api::search::{self, Category, Place, SearchParams};
use crate::api::transitous::{Departure, TransitClient};
use crate::api::valhalla::ValhallaClient;
use crate::api::{Access, MapService, Notices, ServiceKind};
use crate::config::Config;
use crate::geolocation::{Fix, LocationEvent, LocationService, ProviderChoice, ProviderKind, ProviderStatus, Sink};
use crate::links::{self, LinkTarget};
use crate::map::caps::{ColorChoice, RendererChoice};
use crate::map::mvt::VectorTile;
use crate::map::raster::TileImage;
use crate::map::tiles::TileLoaded;
use crate::map::tiles::style_presets;
use crate::map::{LocationMark, MapView, Marker, MarkerKind, Overlay, RouteLine};
use crate::places::{self, PlaceQuery, PlaceResults, RADIUS_STEPS_M};
use crate::routing::{RoutePlan, RoutePlanner, RouteRequest, RoutingError, TravelMode};
use crate::storage::FavoritesStore;
use crate::ui::input::{InputOutcome, TextInput};
use crate::utils::format::{self, Units};
use crate::utils::{LatLon, clipboard, geodesy};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// Results of background work, delivered to the UI loop.
#[derive(Debug)]
pub enum AppEvent {
    Tile(TileLoaded<TileImage>),
    VectorTile(TileLoaded<VectorTile>),
    Location(LocationEvent),
    /// The answer of a map service to the check of its credentials.
    Token {
        service: ServiceKind,
        result: Result<Access, ApiError>,
    },
    Search {
        id: u64,
        result: Result<Vec<Place>, ApiError>,
    },
    Reverse {
        id: u64,
        result: Result<ReverseGeocode, ApiError>,
    },
    PositionAddress {
        id: u64,
        result: Result<ReverseGeocode, ApiError>,
    },
    Departures {
        id: u64,
        result: Result<Vec<Departure>, ApiError>,
    },
    /// A short map link, resolved.
    LinkOpened(Result<LinkTarget, String>),
    /// A new route after leaving the planned one during navigation.
    Reroute {
        id: u64,
        result: Result<RoutePlan, RoutingError>,
    },
    Nearby {
        id: u64,
        result: Result<Surroundings, ApiError>,
    },
    Places {
        id: u64,
        result: Result<PlaceResults, ApiError>,
    },
    /// The categories of places of a map service.
    Categories {
        service: ServiceKind,
        result: Result<Vec<Category>, ApiError>,
    },
    Route {
        id: u64,
        result: Result<RoutePlan, RoutingError>,
    },
    RouteCandidates {
        id: u64,
        result: Result<Vec<Place>, ApiError>,
    },
    Clipboard {
        what: &'static str,
        text: String,
        result: Result<&'static str, String>,
    },
    CacheCleared(Result<(), String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Info,
    Search,
    Places,
    Route,
    Location,
    Favorites,
    Settings,
    Help,
    About,
    Navigation,
}

impl View {
    pub fn title(self) -> &'static str {
        match self {
            View::Info => "Point information",
            View::Search => "Search",
            View::Places => "Places & businesses",
            View::Route => "Route planner",
            View::Location => "Location & GPS",
            View::Favorites => "Favorites",
            View::Settings => "Settings",
            View::Help => "Help",
            View::About => "About",
            View::Navigation => "Navigation",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Map,
    Panel,
}

/// Data being fetched.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Loadable<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Loadable<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Loadable::Ready(v) => Some(v),
            _ => None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Loadable::Loading)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub text: String,
    pub level: Level,
    at: Instant,
}

/// Outcome of the check of the map service's credentials.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenState {
    Checking,
    Valid,
    Rejected(String),
    Unverified(String),
}

/// The point shown in the information view.
#[derive(Debug, Clone)]
pub struct Selection {
    pub point: LatLon,
    /// Name of the place when it comes from a search result.
    pub title: Option<String>,
    pub place: Option<Place>,
    pub reverse: Loadable<ReverseGeocode>,
    pub nearby: Loadable<Surroundings>,
    /// Public transport departures nearby, when asked for (`t`).
    pub departures: Loadable<Vec<Departure>>,
    request: u64,
}

impl Selection {
    /// Best short label: place name, street address, or coordinates.
    pub fn label(&self) -> String {
        if let Some(t) = &self.title {
            return t.clone();
        }
        if let Some(best) = self.reverse.ready().and_then(|r| r.best()) {
            return best.name.clone();
        }
        self.point.to_decimal_string()
    }

    /// Best full address available.
    pub fn address(&self) -> Option<String> {
        self.place
            .as_ref()
            .and_then(|p| p.address_line().map(str::to_owned))
            .or_else(|| self.reverse.ready().and_then(|r| r.label()))
    }
}

/// Text field being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Editing {
    Search,
    PlacesQuery,
    CategoryFilter,
    RouteAddress(Endpoint),
    FavoriteName,
    FavoriteRename,
    ManualLocation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    Origin,
    Destination,
}

#[derive(Debug, Default)]
pub struct SearchState {
    pub input: TextInput,
    pub results: Loadable<Vec<Place>>,
    pub selected: usize,
    /// Point the search was biased towards, and what it was.
    pub reference: Option<(LatLon, &'static str)>,
    request: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CenterChoice {
    CurrentLocation,
    SelectedPoint,
    MapCenter,
}

impl CenterChoice {
    pub fn label(self) -> &'static str {
        match self {
            CenterChoice::CurrentLocation => "current location",
            CenterChoice::SelectedPoint => "selected point",
            CenterChoice::MapCenter => "map center",
        }
    }
}

/// Rows of the places form, before the results.
pub const PLACES_FORM_ROWS: usize = 5;

#[derive(Debug)]
pub struct PlacesState {
    pub query: TextInput,
    pub category: Option<Category>,
    pub center: CenterChoice,
    pub radius_index: usize,
    /// Row under the cursor: 0 query, 1 category, 2 center, 3 radius,
    /// 4 search button, then results.
    pub cursor: usize,
    pub results: Loadable<PlaceResults>,
    pub searched_center: Option<LatLon>,
    pub detail: bool,
    pub categories: Loadable<Vec<Category>>,
    pub picker: Option<CategoryPicker>,
    request: u64,
}

#[derive(Debug, Default)]
pub struct CategoryPicker {
    pub filter: TextInput,
    pub selected: usize,
}

impl PlacesState {
    pub fn radius_m(&self) -> f64 {
        RADIUS_STEPS_M[self.radius_index]
    }

    pub fn result_count(&self) -> usize {
        self.results.ready().map_or(0, |r| r.hits.len())
    }

    pub fn selected_result(&self) -> Option<usize> {
        self.cursor.checked_sub(PLACES_FORM_ROWS).filter(|i| *i < self.result_count())
    }
}

/// A route end.
#[derive(Debug, Clone, PartialEq)]
pub struct Waypoint {
    pub label: String,
    /// `None` for "current location", resolved when routing.
    pub point: Option<LatLon>,
}

/// Rows of the route form, before alternatives and steps.
pub const ROUTE_FORM_ROWS: usize = 4;

#[derive(Debug, Default)]
pub struct RouteState {
    pub origin: Option<Waypoint>,
    pub destination: Option<Waypoint>,
    pub mode: TravelMode,
    /// 0 origin, 1 destination, 2 mode, 3 calculate, then steps.
    pub cursor: usize,
    pub plan: Loadable<RoutePlan>,
    pub lines: Vec<Arc<[LatLon]>>,
    pub selected_route: usize,
    pub address: TextInput,
    pub candidates: Loadable<Vec<Place>>,
    pub candidates_for: Option<Endpoint>,
    pub candidate_selected: usize,
    request: u64,
    candidates_request: u64,
}

impl RouteState {
    pub fn step_count(&self) -> usize {
        self.plan.ready().and_then(|p| p.routes.get(self.selected_route)).map_or(0, |r| r.steps.len())
    }

    pub fn selected_step(&self) -> Option<usize> {
        self.cursor.checked_sub(ROUTE_FORM_ROWS).filter(|i| *i < self.step_count())
    }
}

#[derive(Debug, Default)]
pub struct FavoritesView {
    pub selected: usize,
    pub name: TextInput,
    pending_point: Option<LatLon>,
}

/// Settings shown in the settings view, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// The map service: Mapbox, HERE or TomTom.
    Service,
    Style,
    GraphicsStyle,
    Renderer,
    Colors,
    Units,
    TravelMode,
    Alternatives,
    Voice,
    Notifications,
    Provider,
    IpFallback,
    LookupAddress,
    Mouse,
    ShareLink,
    Timeout,
    CacheSize,
    DefaultView,
    ClearDefaultView,
    ClearCache,
}

impl Setting {
    pub const ALL: [Setting; 20] = [
        Setting::Service,
        Setting::Style,
        Setting::GraphicsStyle,
        Setting::Renderer,
        Setting::Colors,
        Setting::Units,
        Setting::TravelMode,
        Setting::Alternatives,
        Setting::Voice,
        Setting::Notifications,
        Setting::Provider,
        Setting::IpFallback,
        Setting::LookupAddress,
        Setting::Mouse,
        Setting::ShareLink,
        Setting::Timeout,
        Setting::CacheSize,
        Setting::DefaultView,
        Setting::ClearDefaultView,
        Setting::ClearCache,
    ];
}

const TIMEOUT_CHOICES: [u64; 6] = [5, 10, 15, 30, 60, 120];
const CACHE_CHOICES_MB: [u64; 7] = [64, 128, 256, 512, 1024, 2048, 4096];

/// Where widgets were drawn, for mouse hit testing.
#[derive(Debug, Clone, Default)]
pub struct HitAreas {
    pub map: Rect,
    pub panel: Rect,
    pub lists: Vec<ListHit>,
    pub footer: Vec<(Rect, char)>,
}

/// A clickable list: its area, the index of its first visible row, what
/// clicking selects, and the logical index of its first item.
#[derive(Debug, Clone, Copy)]
pub struct ListHit {
    pub area: Rect,
    pub offset: usize,
    pub target: ListTarget,
    pub base: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListTarget {
    SearchResults,
    PlacesRows,
    RouteRows,
    Favorites,
    Settings,
    Categories,
    RouteCandidates,
}

/// Turn-by-turn guidance in progress.
pub struct Navigation {
    pub guide: crate::navigation::Guide,
    pub progress: crate::navigation::Progress,
    /// The last instruction given.
    pub instruction: Option<String>,
    pub voice: bool,
    pub rerouting: bool,
    last_reroute: Option<Instant>,
    reroute_request: u64,
    /// A voice or notification helper failed (reported once).
    helper_failed: bool,
}

/// The style after (or before) `current` among the presets of the service;
/// a custom style is kept as the first choice.
fn next_style(service: ServiceKind, current: &str, forward: bool) -> String {
    let mut list: Vec<String> = style_presets(service).iter().map(|s| s.to_string()).collect();
    if !list.iter().any(|s| s == current) {
        list.insert(0, current.to_owned());
    }
    let i = list.iter().position(|s| s == current).unwrap_or(0);
    list[cycle(i, forward, list.len())].clone()
}

/// Routes are recalculated at most this often while navigating.
const REROUTE_INTERVAL: Duration = Duration::from_secs(20);

/// Public transport lines without a color of their own.
const TRANSIT_DEFAULT: [u8; 3] = [0, 130, 120];

/// Positions at least this precise get their address looked up.
pub const ADDRESS_ACCURACY_M: f64 = 200.0;
/// The address is looked up again after moving this far…
const ADDRESS_MOVE_M: f64 = 50.0;
/// …but not more often than this.
const ADDRESS_INTERVAL: Duration = Duration::from_secs(20);
/// How long to wait before checking again credentials that could not be
/// checked, or asking again for notices that could not be fetched.
const CHECK_RETRY: Duration = Duration::from_secs(600);

/// The address of the current position, looked up while the position is
/// precise (see [`ADDRESS_ACCURACY_M`]).
#[derive(Debug, Default)]
pub struct PositionAddress {
    /// Position of the last completed lookup, and its outcome.
    pub point: Option<LatLon>,
    pub result: Loadable<ReverseGeocode>,
    /// Lookup in flight: request id and position.
    pending: Option<(u64, LatLon)>,
    requested_at: Option<Instant>,
}

impl PositionAddress {
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// Latest fix and status of each provider.
#[derive(Debug, Default)]
pub struct LocationState {
    pub fixes: BTreeMap<ProviderKind, Fix>,
    pub statuses: BTreeMap<ProviderKind, ProviderStatus>,
}

impl LocationState {
    /// The fix to use: the newest precise one younger than two minutes,
    /// otherwise the newest of any kind.
    pub fn best(&self) -> Option<&Fix> {
        let now = jiff::Timestamp::now();
        let fresh = |f: &&Fix| now.duration_since(f.timestamp).as_secs() < 120;
        self.fixes
            .values()
            .filter(|f| !f.is_approximate())
            .filter(fresh)
            .max_by_key(|f| f.timestamp)
            .or_else(|| self.fixes.values().max_by_key(|f| (!f.is_approximate(), f.timestamp)))
    }
}

pub struct App {
    pub config: Config,
    overridden: Vec<(Setting, Config)>,
    pub config_path: PathBuf,
    /// The client of the map service in use; `None` without its
    /// credentials.
    pub client: Option<MapService>,
    /// Public transport (Transitous), unless turned off.
    pub transit: Option<TransitClient>,
    /// Routes from a service that needs no key, for what the map service
    /// does not route; `None` when turned off.
    pub open_router: Option<ValhallaClient>,
    credential_files: Vec<(ServiceKind, PathBuf)>,
    /// Lines and points loaded from GPX or GeoJSON files (`--track`).
    pub tracks: Vec<Arc<[LatLon]>>,
    pub waypoints: Vec<LatLon>,
    pending_fit: Option<(Vec<LatLon>, f64)>,
    pub navigation: Option<Navigation>,
    pub token: TokenState,
    /// What the map service asks to show with its maps, beyond its name.
    pub notices: Option<Notices>,
    /// When the credentials were last checked.
    checked_at: Option<Instant>,
    pub map: MapView,
    pub planner: Option<RoutePlanner>,
    pub favorites: Result<FavoritesStore, String>,
    pub location: LocationState,
    pub position_address: PositionAddress,
    location_service: Option<LocationService>,
    pub provider: ProviderChoice,
    tx: UnboundedSender<AppEvent>,

    pub view: View,
    pub focus: Focus,
    pub editing: Option<Editing>,
    pub point_cursor: Option<LatLon>,
    pub selection: Option<Selection>,
    pub search: SearchState,
    pub places: PlacesState,
    pub route: RouteState,
    pub favorites_view: FavoritesView,
    pub manual_input: TextInput,
    pub settings_cursor: usize,
    pub scroll: u16,
    pub follow: bool,
    positioned: bool,
    first_fix_zoom: Option<f64>,
    /// The view an approximate first fix chose (center and zoom), replaced
    /// by the first precise fix unless the user has moved the map since.
    approximate_view: Option<(LatLon, f64)>,
    pub status: Option<StatusMessage>,
    pub hits: HitAreas,
    drag: Option<(u16, u16, bool)>,
    pub spinner: usize,
    /// Bytes for the terminal (OSC 52 clipboard) written after the frame.
    pub terminal_output: Vec<u8>,
    /// Mouse capture change requested by the settings view.
    pub mouse_capture_request: Option<bool>,
    /// The screen is to be cleared and drawn in full: after a change of
    /// renderer, or on request when something else wrote on it.
    pub repaint: bool,
    pub quit: bool,
    pub dirty: bool,
    request_counter: u64,
}

/// Everything needed to build an [`App`].
pub struct AppParts {
    /// Effective configuration (file plus command-line overrides).
    pub config: Config,
    /// Settings overridden on the command line: never written back unless
    /// changed in the settings view.
    pub overridden: Vec<(Setting, Config)>,
    pub config_path: PathBuf,
    pub client: Option<MapService>,
    /// Credential files named on the command line, per service.
    pub credential_files: Vec<(ServiceKind, PathBuf)>,
    pub map: MapView,
    pub favorites: Result<FavoritesStore, String>,
    pub tx: UnboundedSender<AppEvent>,
    /// The map shows a chosen place; the first fix must not move it.
    pub positioned: bool,
    /// Zoom to use when centering on the first fix (from `--zoom`).
    pub first_fix_zoom: Option<f64>,
}

impl App {
    pub fn new(parts: AppParts) -> App {
        let timeout = Duration::from_secs(parts.config.network.timeout_secs);
        let transit = parts.config.transit.client(timeout);
        let open_router = parts.config.fallback.router(timeout);
        let planner = crate::routing::planner(parts.client.clone(), open_router.clone(), transit.clone());
        let token =
            if parts.client.is_some() { TokenState::Checking } else { TokenState::Rejected("no credentials".into()) };
        let mode = parts.config.routing.profile;
        let provider = parts.config.geolocation.provider;
        let mut app = App {
            config: parts.config,
            overridden: parts.overridden,
            config_path: parts.config_path,
            client: parts.client,
            transit,
            open_router,
            credential_files: parts.credential_files,
            tracks: Vec::new(),
            waypoints: Vec::new(),
            pending_fit: None,
            navigation: None,
            token,
            notices: None,
            checked_at: None,
            map: parts.map,
            planner,
            favorites: parts.favorites,
            location: LocationState::default(),
            position_address: PositionAddress::default(),
            location_service: None,
            provider,
            tx: parts.tx,
            view: View::Info,
            focus: Focus::Map,
            editing: None,
            point_cursor: None,
            selection: None,
            search: SearchState::default(),
            places: PlacesState {
                query: TextInput::default(),
                category: None,
                center: CenterChoice::CurrentLocation,
                radius_index: 2,
                cursor: 0,
                results: Loadable::Idle,
                searched_center: None,
                detail: false,
                categories: Loadable::Idle,
                picker: None,
                request: 0,
            },
            route: RouteState { mode, ..RouteState::default() },
            favorites_view: FavoritesView::default(),
            manual_input: TextInput::default(),
            settings_cursor: 0,
            scroll: 0,
            follow: false,
            positioned: parts.positioned,
            approximate_view: None,
            first_fix_zoom: parts.first_fix_zoom,
            status: None,
            hits: HitAreas::default(),
            drag: None,
            spinner: 0,
            terminal_output: Vec::new(),
            mouse_capture_request: None,
            repaint: false,
            quit: false,
            dirty: true,
            request_counter: 0,
        };
        if let Err(e) = &app.favorites {
            app.set_status(Level::Warning, format!("Favorites unavailable: {e}"));
        }
        app
    }

    /// Starts background work: token check and location providers.
    pub fn start(&mut self) {
        self.check_credentials();
        self.restart_location();
    }

    fn spawn<F>(&self, future: F)
    where
        F: Future<Output = AppEvent> + Send + 'static,
    {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let _ = tx.send(future.await);
        });
    }

    fn next_id(&mut self) -> u64 {
        self.request_counter += 1;
        self.request_counter
    }

    pub fn set_status(&mut self, level: Level, text: impl Into<String>) {
        let text = text.into();
        // Only errors are logged: informational messages can contain places
        // and coordinates, which must not end up in the log.
        if level == Level::Error {
            tracing::warn!(target: "atlasterm::ui", "{text}");
        }
        self.status = Some(StatusMessage { text, level, at: Instant::now() });
        self.dirty = true;
    }

    fn info(&mut self, text: impl Into<String>) {
        self.set_status(Level::Info, text);
    }

    fn warn(&mut self, text: impl Into<String>) {
        self.set_status(Level::Warning, text);
    }

    fn error(&mut self, text: impl Into<String>) {
        self.set_status(Level::Error, text);
    }

    /// Asks the map service whether it accepts the credentials, and for
    /// the notices that go with its maps.
    fn check_credentials(&mut self) {
        if let Some(client) = self.client.clone() {
            self.token = TokenState::Checking;
            self.checked_at = Some(Instant::now());
            let service = client.kind();
            self.spawn(async move { AppEvent::Token { service, result: client.check().await } });
        }
    }

    /// Checks again what could not be checked, and fetches HERE's list of
    /// suppliers again once it may no longer be kept.
    fn recheck_credentials(&mut self) {
        let Some(at) = self.checked_at else { return };
        let due = match (&self.token, self.service(), &self.notices) {
            (TokenState::Unverified(_), _, _) | (TokenState::Valid, ServiceKind::Here, None) => CHECK_RETRY,
            (TokenState::Valid, ServiceKind::Here, Some(_)) => copyright::MAX_AGE,
            _ => return,
        };
        if at.elapsed() >= due {
            self.check_credentials();
        }
    }

    /// The suppliers HERE asks to credit for what the map shows.
    pub fn supplier_credits(&self) -> Vec<Credit> {
        let Some(Notices::Here(suppliers)) = &self.notices else { return Vec::new() };
        if self.map.service() != ServiceKind::Here {
            return Vec::new();
        }
        // Text maps are drawn from the vector tiles, which have their own list.
        let style = (!self.map.mode().is_text()).then(|| self.map.style());
        let view = self.map.transform(self.hits.map).bounds();
        // Past HERE's deepest level its tiles are shown enlarged: their
        // suppliers are still those of that level.
        suppliers.credits(style, self.map.viewport().zoom().min(copyright::MAX_LEVEL), &view)
    }

    /// The notice shown with the map: the service's own, with the suppliers
    /// HERE credits for what is in view, as TomTom's Copyrights API words
    /// it, or with the imagery of Mapbox's satellite styles.
    pub fn attribution(&self) -> String {
        let service = self.map.service();
        match (service, &self.notices) {
            (ServiceKind::TomTom, Some(Notices::TomTom(caption))) => caption.clone(),
            (ServiceKind::Here, _) => {
                let mut text = service.attribution().to_owned();
                for credit in self.supplier_credits() {
                    text.push_str(", ");
                    text.push_str(&credit.label);
                }
                text
            }
            (ServiceKind::Mapbox, _) if !self.map.mode().is_text() && self.map.tiles().source().is_satellite() => {
                format!("{} © Maxar", service.attribution())
            }
            // "Powered by Esri", then the suppliers of what the map shows.
            (ServiceKind::Esri, Some(Notices::Esri(sources))) => {
                let imagery = !self.map.mode().is_text() && self.map.tiles().source().is_satellite();
                let suppliers = if imagery { sources.imagery.as_deref().unwrap_or("Esri") } else { &sources.map };
                format!("{} · {suppliers}", service.attribution())
            }
            _ => service.attribution().to_owned(),
        }
    }

    /// The map service in use (the configured one, even without its
    /// credentials).
    pub fn service(&self) -> ServiceKind {
        self.client.as_ref().map_or(self.config.map.service, MapService::kind)
    }

    fn require_client(&mut self) -> Option<MapService> {
        if self.client.is_none() {
            let service = self.service();
            self.error(format!(
                "This needs a {} {} (see {})",
                service.label(),
                service.credentials_name(),
                service.credentials_file()
            ));
        }
        self.client.clone()
    }

    pub fn units(&self) -> Units {
        self.config.ui.units
    }

    pub fn language(&self) -> String {
        self.config.map.language.clone()
    }

    /// Restarts the location providers with the current settings.
    pub fn restart_location(&mut self) {
        if let Some(service) = self.location_service.take() {
            service.stop();
        }
        self.location = LocationState::default();
        self.position_address = PositionAddress::default();
        if self.provider == ProviderChoice::None {
            return;
        }
        let tx = self.tx.clone();
        let sink: Sink = Arc::new(move |event| {
            let _ = tx.send(AppEvent::Location(event));
        });
        let timeout = Duration::from_secs(self.config.network.timeout_secs);
        self.location_service =
            Some(LocationService::start(self.provider, self.config.geolocation.clone(), timeout, sink));
    }

    /// The current position, if any.
    pub fn current_fix(&self) -> Option<&Fix> {
        self.location.best()
    }

    /// The current position when it is precise enough for its address to
    /// mean something.
    pub fn precise_fix(&self) -> Option<&Fix> {
        self.current_fix().filter(|f| !f.is_approximate() && f.accuracy_m.is_none_or(|a| a <= ADDRESS_ACCURACY_M))
    }

    /// Looks up the address of the current position when it is precise,
    /// again after it has moved, and at most every [`ADDRESS_INTERVAL`].
    fn update_position_address(&mut self) {
        if !self.config.geolocation.lookup_address || self.position_address.is_pending() {
            return;
        }
        let Some(client) = self.client.clone() else { return };
        let Some(point) = self.precise_fix().map(|f| f.position) else { return };
        let state = &self.position_address;
        let moved = state.point.is_none_or(|p| geodesy::distance_m(p, point) > ADDRESS_MOVE_M);
        let failed = matches!(state.result, Loadable::Failed(_));
        let due = state.requested_at.is_none_or(|t| t.elapsed() >= ADDRESS_INTERVAL);
        if !((moved || failed) && due) {
            return;
        }
        let id = self.next_id();
        self.position_address.pending = Some((id, point));
        self.position_address.requested_at = Some(Instant::now());
        let language = self.language();
        self.spawn(async move {
            AppEvent::PositionAddress { id, result: geocoding::reverse(&client, point, &language).await }
        });
    }

    /// The overlay drawn on the map.
    pub fn overlay(&self) -> Overlay {
        let mut overlay = Overlay { tracks: self.tracks.clone(), ..Overlay::default() };
        overlay.markers.extend(self.waypoints.iter().map(|p| Marker { position: *p, kind: MarkerKind::Waypoint }));
        let selected = self.route.plan.ready().and_then(|p| p.routes.get(self.route.selected_route));
        for (i, line) in self.route.lines.iter().enumerate() {
            let is_selected = i == self.route.selected_route;
            // Public transport: each leg in its line's color, walks in gray.
            if is_selected && let Some(route) = selected.filter(|r| !r.legs.is_empty()) {
                for leg in &route.legs {
                    let color =
                        if leg.is_walk() { crate::map::ROUTE_WALK } else { leg.color.unwrap_or(TRANSIT_DEFAULT) };
                    overlay.routes.push(RouteLine {
                        points: Arc::from(leg.geometry.as_slice()),
                        selected: true,
                        color: Some(color),
                    });
                }
                continue;
            }
            overlay.routes.push(RouteLine { points: line.clone(), selected: is_selected, color: None });
        }
        overlay.location = self.current_fix().map(|f| LocationMark {
            position: f.position,
            accuracy_m: f.accuracy_m,
            approximate: f.is_approximate(),
        });
        match self.view {
            View::Search => {
                if let Some(results) = self.search.results.ready() {
                    for (i, p) in results.iter().enumerate() {
                        overlay.markers.push(Marker {
                            position: p.position,
                            kind: MarkerKind::Result(i + 1, i == self.search.selected),
                        });
                    }
                }
            }
            View::Places => {
                if let Some(results) = self.places.results.ready() {
                    let selected = self.places.selected_result();
                    for (i, h) in results.hits.iter().enumerate() {
                        overlay.markers.push(Marker {
                            position: h.place.position,
                            kind: MarkerKind::Result(i + 1, Some(i) == selected),
                        });
                    }
                }
            }
            View::Favorites => {
                if let Ok(store) = &self.favorites {
                    for f in store.items() {
                        overlay.markers.push(Marker { position: f.position, kind: MarkerKind::Favorite });
                    }
                }
            }
            _ => {}
        }
        if let Some(sel) = &self.selection
            && !overlay.markers.iter().any(|m| m.position == sel.point)
        {
            overlay.markers.push(Marker { position: sel.point, kind: MarkerKind::Selection });
        }
        let fix = self.current_fix().map(|f| f.position);
        if let Some(p) = self.route.origin.as_ref().and_then(|w| w.point.or(fix)) {
            overlay.markers.push(Marker { position: p, kind: MarkerKind::Origin });
        }
        if let Some(p) = self.route.destination.as_ref().and_then(|w| w.point.or(fix)) {
            overlay.markers.push(Marker { position: p, kind: MarkerKind::Destination });
        }
        overlay.cursor = self.point_cursor;
        overlay
    }

    // ----- Events -----

    pub fn on_tick(&mut self) {
        // A lookup put off by the rate limit happens once it is due.
        self.update_position_address();
        self.recheck_credentials();
        let busy = self.map.loading() > 0
            || self.search.results.is_loading()
            || self.places.results.is_loading()
            || self.route.plan.is_loading()
            || self.selection.as_ref().is_some_and(|s| s.reverse.is_loading() || s.nearby.is_loading())
            || self.position_address.is_pending();
        if busy {
            self.spinner = self.spinner.wrapping_add(1);
            self.dirty = true;
        }
        if let Some(s) = &self.status {
            let ttl = match s.level {
                Level::Info => 6,
                Level::Warning => 10,
                Level::Error => 15,
            };
            if s.at.elapsed() > Duration::from_secs(ttl) {
                self.status = None;
                self.dirty = true;
            }
        }
        if self.map.graphics_pending() {
            self.dirty = true;
        }
        // Ages in the location view tick every second.
        if self.view == View::Location && self.spinner.is_multiple_of(4) {
            self.dirty = true;
        }
        if !busy {
            self.spinner = self.spinner.wrapping_add(1);
        }
    }

    pub fn on_event(&mut self, event: AppEvent) {
        self.dirty = true;
        match event {
            AppEvent::Tile(loaded) => {
                if !self.map.on_tile_loaded(loaded) {
                    self.dirty = false;
                }
            }
            AppEvent::VectorTile(loaded) => {
                if !self.map.on_vector_loaded(loaded) {
                    self.dirty = false;
                }
            }
            AppEvent::Location(ev) => self.on_location(ev),
            // An answer for the service used before a switch is not this one's.
            AppEvent::Token { service, .. } if service != self.service() => self.dirty = false,
            AppEvent::Token { service, result } => match result {
                Ok(access) => {
                    if access.secret_token {
                        self.warn("A secret (sk.) token is configured; a public (pk.) token is recommended");
                    }
                    // A list that could not be fetched again does not
                    // replace the one in use.
                    if access.notices.is_some() {
                        self.notices = access.notices;
                    }
                    self.token = TokenState::Valid;
                }
                Err(e @ (ApiError::Unauthorized(_) | ApiError::Forbidden(_))) => {
                    self.error(e.to_string());
                    self.token = TokenState::Rejected(e.to_string());
                }
                Err(e) => {
                    self.warn(format!("Cannot verify the {} {}: {e}", service.label(), service.credentials_name()));
                    self.token = TokenState::Unverified(e.to_string());
                }
            },
            AppEvent::Search { id, result } => {
                if id != self.search.request {
                    return;
                }
                match result {
                    Ok(places) if places.is_empty() => {
                        self.search.results = Loadable::Ready(places);
                        self.warn("No results");
                    }
                    Ok(places) => {
                        self.search.selected = 0;
                        self.focus = Focus::Panel;
                        let first = places[0].clone();
                        self.search.results = Loadable::Ready(places);
                        self.show_place(&first);
                    }
                    Err(e) => {
                        self.error(format!("Search failed: {e}"));
                        self.search.results = Loadable::Failed(e.to_string());
                    }
                }
            }
            AppEvent::Reverse { id, result } => {
                if let Some(sel) = self.selection.as_mut().filter(|s| s.request == id) {
                    sel.reverse = match result {
                        Ok(r) => Loadable::Ready(r),
                        Err(e) => Loadable::Failed(e.to_string()),
                    };
                }
            }
            AppEvent::PositionAddress { id, result } => {
                let state = &mut self.position_address;
                if let Some((_, point)) = state.pending.filter(|(pending, _)| *pending == id) {
                    state.pending = None;
                    state.point = Some(point);
                    state.result = match result {
                        Ok(r) => Loadable::Ready(r),
                        Err(e) => Loadable::Failed(e.to_string()),
                    };
                }
            }
            AppEvent::Departures { id, result } => {
                if let Some(sel) = self.selection.as_mut().filter(|s| s.request == id) {
                    sel.departures = match result {
                        Ok(d) => Loadable::Ready(d),
                        Err(e) => Loadable::Failed(e.to_string()),
                    };
                }
            }
            AppEvent::Reroute { id, result } => self.on_reroute(id, result),
            AppEvent::LinkOpened(result) => match result {
                Ok(target) => self.open_link_target(target),
                Err(e) => self.error(format!("Cannot open the link: {e}")),
            },
            AppEvent::Nearby { id, result } => {
                if let Some(sel) = self.selection.as_mut().filter(|s| s.request == id) {
                    sel.nearby = match result {
                        Ok(r) => Loadable::Ready(r),
                        Err(e) => Loadable::Failed(e.to_string()),
                    };
                }
            }
            AppEvent::Places { id, result } => {
                if id != self.places.request {
                    return;
                }
                match result {
                    Ok(results) => {
                        let n = results.hits.len();
                        if n == 0 {
                            self.warn(format!(
                                "No places within {}",
                                format::distance(self.places.radius_m(), self.units())
                            ));
                        } else {
                            self.places.cursor = PLACES_FORM_ROWS;
                            let points: Vec<LatLon> = results.hits.iter().map(|h| h.place.position).collect();
                            self.fit_map(&points, 17.0);
                        }
                        self.places.results = Loadable::Ready(results);
                    }
                    Err(e) => {
                        self.error(format!("Business search failed: {e}"));
                        self.places.results = Loadable::Failed(e.to_string());
                    }
                }
            }
            // The categories of the service used before a switch are not
            // this one's.
            AppEvent::Categories { service, .. } if service != self.service() => self.dirty = false,
            AppEvent::Categories { result, .. } => {
                self.places.categories = match result {
                    Ok(list) => Loadable::Ready(list),
                    Err(e) => {
                        self.error(format!("Cannot load categories: {e}"));
                        Loadable::Failed(e.to_string())
                    }
                };
            }
            AppEvent::Route { id, result } => {
                if id != self.route.request {
                    return;
                }
                match result {
                    Ok(plan) => {
                        self.route.lines = plan.routes.iter().map(|r| Arc::from(r.geometry.as_slice())).collect();
                        self.route.selected_route = 0;
                        self.route.cursor = ROUTE_FORM_ROWS;
                        if let Some(notice) = plan.notices.first() {
                            self.info(notice.clone());
                        }
                        let all: Vec<LatLon> = plan.routes.iter().flat_map(|r| r.geometry.iter().copied()).collect();
                        self.fit_map(&all, 18.0);
                        self.route.plan = Loadable::Ready(plan);
                    }
                    Err(e) => {
                        self.route.lines.clear();
                        self.error(format!("Routing failed: {e}"));
                        self.route.plan = Loadable::Failed(e.to_string());
                    }
                }
            }
            AppEvent::RouteCandidates { id, result } => {
                if id != self.route.candidates_request {
                    return;
                }
                self.route.candidate_selected = 0;
                self.route.candidates = match result {
                    Ok(list) if list.is_empty() => {
                        self.warn("No matching place");
                        Loadable::Ready(list)
                    }
                    Ok(list) => Loadable::Ready(list),
                    Err(e) => {
                        self.error(format!("Search failed: {e}"));
                        Loadable::Failed(e.to_string())
                    }
                };
            }
            AppEvent::Clipboard { what, text, result } => match result {
                Ok(tool) => self.info(format!("Copied {what} ({tool})")),
                Err(e) => {
                    tracing::debug!(target: "atlasterm::ui", error = %e, "native clipboard failed");
                    self.terminal_output.extend_from_slice(clipboard::osc52_sequence(&text).as_bytes());
                    self.info(format!("Copied {what} through the terminal (OSC 52)"));
                }
            },
            AppEvent::CacheCleared(result) => match result {
                Ok(()) => self.info("Tile cache cleared"),
                Err(e) => self.error(format!("Cannot clear the tile cache: {e}")),
            },
        }
    }

    fn on_location(&mut self, event: LocationEvent) {
        match event {
            LocationEvent::Status { provider, status } => {
                if matches!(status, ProviderStatus::Denied(_)) {
                    self.warn(format!("{}: {}", provider.label(), status.label()));
                }
                self.location.statuses.insert(provider, status);
            }
            LocationEvent::Fix(fix) => {
                let provider = fix.provider;
                let first = self.location.fixes.is_empty();
                self.location.statuses.remove(&provider);
                self.location.fixes.insert(provider, fix);
                let Some((position, approximate)) = self.current_fix().map(|f| (f.position, f.is_approximate())) else {
                    return;
                };
                let precise_zoom = self.first_fix_zoom.unwrap_or(self.config.map.default_zoom);
                if first && !self.positioned {
                    self.positioned = true;
                    let zoom = if approximate { self.first_fix_zoom.unwrap_or(11.0) } else { precise_zoom };
                    self.map.viewport_mut().set_center(position);
                    self.map.viewport_mut().set_zoom(zoom);
                    if approximate {
                        self.approximate_view = Some((self.map.viewport().center(), self.map.viewport().zoom()));
                    }
                } else if let Some((center, zoom)) = self.approximate_view.filter(|_| !approximate) {
                    // The first precise fix after an approximate one (IP
                    // positioning answers first): show it, unless the map
                    // has been moved meanwhile.
                    self.approximate_view = None;
                    let viewport = self.map.viewport();
                    if viewport.center() == center && viewport.zoom() == zoom {
                        self.map.viewport_mut().set_center(position);
                        self.map.viewport_mut().set_zoom(precise_zoom);
                    }
                } else if self.follow {
                    self.map.viewport_mut().set_center(position);
                }
                // A route from "current location" follows the position.
                self.dirty = true;
                self.update_position_address();
                if let Some(fix) = self.current_fix().filter(|f| !f.is_approximate()).cloned() {
                    self.navigation_update(fix.position, fix.accuracy_m);
                }
            }
        }
    }

    pub fn on_terminal_event(&mut self, event: Event) {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.on_key(key),
            Event::Mouse(m) => self.on_mouse(m),
            Event::Resize(_, _) => {
                self.map.invalidate_graphics();
                self.dirty = true;
            }
            Event::Paste(text) => {
                if let Some(input) = self.editing.and_then(|e| self.input_mut(e)) {
                    input.insert_str(&text);
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    // ----- Keyboard -----

    fn input_mut(&mut self, editing: Editing) -> Option<&mut TextInput> {
        Some(match editing {
            Editing::Search => &mut self.search.input,
            Editing::PlacesQuery => &mut self.places.query,
            Editing::CategoryFilter => &mut self.places.picker.as_mut()?.filter,
            Editing::RouteAddress(_) => &mut self.route.address,
            Editing::FavoriteName | Editing::FavoriteRename => &mut self.favorites_view.name,
            Editing::ManualLocation => &mut self.manual_input,
        })
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        self.dirty = true;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('l') {
            self.repaint = true;
            return;
        }
        if let Some(editing) = self.editing {
            self.on_edit_key(editing, key);
            return;
        }
        if self.point_cursor.is_some() {
            self.on_point_select_key(key);
            return;
        }
        if self.on_view_key(key) {
            return;
        }
        self.on_global_key(key);
    }

    fn on_edit_key(&mut self, editing: Editing, key: KeyEvent) {
        // Lists below an input remain navigable while typing.
        match (editing, key.code) {
            (Editing::CategoryFilter, KeyCode::Up | KeyCode::Down) => {
                if let Some(p) = self.places.picker.as_mut() {
                    p.selected = step(p.selected, key.code == KeyCode::Down, usize::MAX);
                }
                return;
            }
            (Editing::Search, KeyCode::Down) if self.search.results.ready().is_some_and(|r| !r.is_empty()) => {
                self.editing = None;
                self.focus = Focus::Panel;
                return;
            }
            _ => {}
        }
        let Some(input) = self.input_mut(editing) else {
            self.editing = None;
            return;
        };
        match input.handle_key(key) {
            InputOutcome::Submit => {
                self.editing = None;
                self.submit_input(editing);
            }
            InputOutcome::Cancel => {
                self.editing = None;
                if editing == Editing::CategoryFilter {
                    self.places.picker = None;
                }
                if matches!(editing, Editing::FavoriteName | Editing::FavoriteRename) {
                    self.favorites_view.pending_point = None;
                }
            }
            InputOutcome::Changed if editing == Editing::CategoryFilter => {
                if let Some(p) = self.places.picker.as_mut() {
                    p.selected = 0;
                }
            }
            _ => {}
        }
    }

    fn submit_input(&mut self, editing: Editing) {
        match editing {
            Editing::Search => self.submit_search(),
            Editing::PlacesQuery => self.run_places_search(),
            Editing::CategoryFilter => self.pick_category(),
            Editing::RouteAddress(endpoint) => self.search_route_address(endpoint),
            Editing::FavoriteName => self.save_favorite(),
            Editing::FavoriteRename => self.rename_favorite(),
            Editing::ManualLocation => self.apply_manual_location(),
        }
    }

    fn on_point_select_key(&mut self, key: KeyEvent) {
        let Some(cursor) = self.point_cursor else { return };
        let area = self.hits.map;
        let fast = key.modifiers.contains(KeyModifiers::SHIFT);
        let step_cells = if fast { 8 } else { 1 };
        let Some((col, row)) =
            self.map.geo_to_cell(area, cursor).or(Some((area.x + area.width / 2, area.y + area.height / 2)))
        else {
            return;
        };
        let (mut col, mut row) = (col as i32, row as i32);
        match key.code {
            KeyCode::Left => col -= step_cells,
            KeyCode::Right => col += step_cells,
            KeyCode::Up => row -= step_cells,
            KeyCode::Down => row += step_cells,
            KeyCode::Enter | KeyCode::Char('p') | KeyCode::Char('P') => {
                self.point_cursor = None;
                self.select_point(cursor, None, None);
                return;
            }
            KeyCode::Esc => {
                self.point_cursor = None;
                self.info("Point selection cancelled");
                return;
            }
            KeyCode::Char('+' | '=') => self.zoom(1.0),
            KeyCode::Char('-' | '_') => self.zoom(-1.0),
            _ => return,
        }
        // Keep the cursor inside the map, panning when it reaches an edge.
        let (min_c, max_c) = (area.x as i32, (area.x + area.width) as i32 - 1);
        let (min_r, max_r) = (area.y as i32, (area.y + area.height) as i32 - 1);
        let (mut pan_c, mut pan_r) = (0, 0);
        if col < min_c {
            pan_c = col - min_c;
            col = min_c;
        } else if col > max_c {
            pan_c = col - max_c;
            col = max_c;
        }
        if row < min_r {
            pan_r = row - min_r;
            row = min_r;
        } else if row > max_r {
            pan_r = row - max_r;
            row = max_r;
        }
        if pan_c != 0 || pan_r != 0 {
            self.map.pan_cells(area, pan_c as f64, pan_r as f64);
            self.follow = false;
        }
        self.point_cursor = Some(self.map.cell_to_geo(area, col as u16, row as u16));
    }

    fn on_global_key(&mut self, key: KeyEvent) {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Char(c) => match c.to_ascii_lowercase() {
                'q' => self.quit = true,
                '?' => self.open_view(View::Help),
                's' => self.open_search(),
                'b' => self.open_places(),
                'r' => self.open_view(View::Route),
                'p' => self.start_point_select(),
                'g' => self.go_to_location(),
                'l' => self.open_view(View::Location),
                'f' => self.open_view(View::Favorites),
                'm' => {
                    self.view = View::Info;
                    self.focus = Focus::Map;
                    self.scroll = 0;
                }
                'a' => self.open_view(View::About),
                ',' => self.open_view(View::Settings),
                '+' | '=' => self.zoom(1.0),
                '-' | '_' => self.zoom(-1.0),
                _ => self.dirty = false,
            },
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = if self.focus == Focus::Map { Focus::Panel } else { Focus::Map };
            }
            KeyCode::Esc => {
                self.focus = Focus::Map;
            }
            KeyCode::PageUp => self.zoom(1.0),
            KeyCode::PageDown => self.zoom(-1.0),
            KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => {
                let area = self.hits.map;
                let frac = if shift { 0.5 } else { 0.125 };
                let (dx, dy) = match key.code {
                    KeyCode::Left => (-(area.width as f64) * frac, 0.0),
                    KeyCode::Right => (area.width as f64 * frac, 0.0),
                    KeyCode::Up => (0.0, -(area.height as f64) * frac),
                    _ => (0.0, area.height as f64 * frac),
                };
                self.map.pan_cells(area, dx.round(), dy.round());
                self.follow = false;
                self.positioned = true;
            }
            _ => self.dirty = false,
        }
    }

    fn open_view(&mut self, view: View) {
        if self.view != view {
            self.scroll = 0;
        }
        self.view = view;
        self.focus = Focus::Panel;
        if view == View::Route && self.route.origin.is_none() && self.current_fix().is_some() {
            self.route.origin = Some(Waypoint { label: "Current location".into(), point: None });
        }
    }

    fn open_search(&mut self) {
        self.open_view(View::Search);
        self.editing = Some(Editing::Search);
    }

    fn open_places(&mut self) {
        let had_selection = self.selection.is_some();
        self.open_view(View::Places);
        self.places.detail = false;
        if had_selection {
            self.places.center = CenterChoice::SelectedPoint;
        } else if self.current_fix().is_none() {
            self.places.center = CenterChoice::MapCenter;
        }
        if self.places.results.ready().is_none() {
            self.places.cursor = 0;
            self.editing = Some(Editing::PlacesQuery);
        }
    }

    fn start_point_select(&mut self) {
        let start = self.selection.as_ref().map(|s| s.point).unwrap_or_else(|| self.map.viewport().center());
        let area = self.hits.map;
        let inside = self.map.geo_to_cell(area, start).is_some();
        self.point_cursor = Some(if inside { start } else { self.map.viewport().center() });
        self.focus = Focus::Map;
        self.info("Point selection: arrows move (Shift: faster), Enter selects, Esc cancels");
    }

    fn zoom(&mut self, delta: f64) {
        let target = (self.map.viewport().zoom() + delta).round();
        self.map.viewport_mut().set_zoom(target);
        self.positioned = true;
    }

    fn go_to_location(&mut self) {
        match self.current_fix().map(|f| (f.position, f.is_approximate())) {
            Some((p, approximate)) => {
                self.map.viewport_mut().set_center(p);
                if approximate {
                    let zoom = self.map.viewport().zoom().min(12.0);
                    self.map.viewport_mut().set_zoom(zoom);
                    self.warn("Position is approximate (IP-based)");
                } else {
                    self.follow = true;
                    self.info("Following your position (pan the map to stop)");
                }
                self.positioned = true;
            }
            None => {
                let reason = self
                    .location
                    .statuses
                    .iter()
                    .next_back()
                    .map(|(k, s)| format!("{}: {}", k.label(), s.label()))
                    .unwrap_or_else(|| "no location provider is active".into());
                self.warn(format!("No position yet ({reason}). Press L for details"));
            }
        }
    }

    /// Centers the map on points with a suitable zoom. Before the first
    /// frame the map's size is unknown: the fit is then done when it is
    /// drawn ([`App::apply_pending_fit`]).
    fn fit_map(&mut self, points: &[LatLon], max_zoom: f64) {
        let area = self.hits.map;
        if points.is_empty() {
            return;
        }
        if area.width == 0 {
            self.pending_fit = Some((points.to_vec(), max_zoom));
            return;
        }
        let spec = self.map.raster_spec(area);
        let margin = (spec.width.min(spec.height) as f64 * 0.08).max(2.0);
        self.map.viewport_mut().fit(points, spec, margin, max_zoom);
        self.positioned = true;
        self.follow = false;
    }

    // ----- View-specific keys -----

    fn on_view_key(&mut self, key: KeyEvent) -> bool {
        // Actions on the selected point work from the map too.
        if self.view == View::Info && self.on_selection_key(key) {
            return true;
        }
        if self.focus != Focus::Panel {
            return false;
        }
        match self.view {
            View::Search => self.on_search_key(key),
            View::Places => self.on_places_key(key),
            View::Route => self.on_route_key(key),
            View::Location => self.on_location_key(key),
            View::Favorites => self.on_favorites_key(key),
            View::Settings => self.on_settings_key(key),
            View::Navigation => self.on_navigation_key(key),
            View::Help | View::About | View::Info => self.on_scroll_key(key),
        }
    }

    fn on_scroll_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down => self.scroll = self.scroll.saturating_add(1),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::Home => self.scroll = 0,
            _ => return false,
        }
        true
    }

    fn on_selection_key(&mut self, key: KeyEvent) -> bool {
        let Some(sel) = self.selection.clone() else { return false };
        match key.code {
            KeyCode::Char('c') => self.copy(sel.point.to_decimal_string(), "coordinates"),
            KeyCode::Char('y') => match sel.address() {
                Some(a) => self.copy(a, "address"),
                None => self.warn("No address for this point"),
            },
            KeyCode::Char('o') => self.set_endpoint(Endpoint::Origin, sel.label(), sel.point),
            KeyCode::Char('d') => self.set_endpoint(Endpoint::Destination, sel.label(), sel.point),
            KeyCode::Char('*') => self.begin_favorite(sel.point, &sel.label()),
            KeyCode::Char('k') => self.copy_share_link(sel.point, Some(&sel.label())),
            KeyCode::Char('t') => self.load_departures(),
            KeyCode::Char('x') | KeyCode::Delete => {
                self.selection = None;
                self.info("Marker removed");
            }
            _ => return false,
        }
        true
    }

    fn on_search_key(&mut self, key: KeyEvent) -> bool {
        let count = self.search.results.ready().map_or(0, Vec::len);
        let selected = self.search.results.ready().and_then(|r| r.get(self.search.selected)).cloned();
        match key.code {
            KeyCode::Up if self.search.selected == 0 => self.editing = Some(Editing::Search),
            KeyCode::Up | KeyCode::Down => {
                self.search.selected = step(self.search.selected, key.code == KeyCode::Down, count);
                if let Some(p) = self.search.results.ready().and_then(|r| r.get(self.search.selected)).cloned() {
                    self.show_place(&p);
                }
            }
            KeyCode::Char('/') | KeyCode::Char('i') => self.editing = Some(Editing::Search),
            KeyCode::Enter => match selected {
                Some(p) => self.show_place(&p),
                None => self.editing = Some(Editing::Search),
            },
            KeyCode::Char('c') => {
                if let Some(p) = selected {
                    self.copy(p.position.to_decimal_string(), "coordinates");
                }
            }
            KeyCode::Char('y') => {
                if let Some(a) = selected.as_ref().and_then(|p| p.address_line()) {
                    self.copy(a.to_owned(), "address");
                }
            }
            KeyCode::Char('o') => {
                if let Some(p) = selected {
                    self.set_endpoint(Endpoint::Origin, p.name.clone(), p.position);
                }
            }
            KeyCode::Char('d') => {
                if let Some(p) = selected {
                    self.set_endpoint(Endpoint::Destination, p.name.clone(), p.position);
                }
            }
            KeyCode::Char('*') => {
                if let Some(p) = selected {
                    self.begin_favorite(p.position, &p.name);
                }
            }
            _ => return false,
        }
        true
    }

    fn on_places_key(&mut self, key: KeyEvent) -> bool {
        if self.places.picker.is_some() {
            match key.code {
                KeyCode::Up | KeyCode::Down => {
                    if let Some(p) = self.places.picker.as_mut() {
                        p.selected = step(p.selected, key.code == KeyCode::Down, usize::MAX);
                    }
                }
                KeyCode::Enter => self.pick_category(),
                KeyCode::Esc => self.places.picker = None,
                KeyCode::Char('/') | KeyCode::Char('i') => self.editing = Some(Editing::CategoryFilter),
                _ => return false,
            }
            return true;
        }
        let rows = PLACES_FORM_ROWS + self.places.result_count();
        let hit = self.places.selected_result().and_then(|i| self.places.results.ready().map(|r| r.hits[i].clone()));
        match key.code {
            KeyCode::Up | KeyCode::Down => {
                self.places.cursor = step(self.places.cursor, key.code == KeyCode::Down, rows);
                self.places.detail = false;
                if let Some(h) =
                    self.places.selected_result().and_then(|i| self.places.results.ready().map(|r| r.hits[i].clone()))
                {
                    self.select_place_marker(&h.place);
                }
            }
            KeyCode::Left | KeyCode::Right => {
                let forward = key.code == KeyCode::Right;
                match self.places.cursor {
                    1 => self.places.category = None,
                    2 => {
                        let order =
                            [CenterChoice::CurrentLocation, CenterChoice::SelectedPoint, CenterChoice::MapCenter];
                        let i = order.iter().position(|c| *c == self.places.center).unwrap_or(0);
                        self.places.center = order[cycle(i, forward, order.len())];
                    }
                    3 => self.places.radius_index = step(self.places.radius_index, forward, RADIUS_STEPS_M.len()),
                    _ => return false,
                }
            }
            KeyCode::Enter => match self.places.cursor {
                0 => self.editing = Some(Editing::PlacesQuery),
                1 => self.open_category_picker(),
                2 | 3 => self.run_places_search(),
                4 => self.run_places_search(),
                _ => {
                    if let Some(h) = hit {
                        self.places.detail = !self.places.detail;
                        self.select_place_marker(&h.place);
                        self.map.viewport_mut().set_center(h.place.position);
                    }
                }
            },
            KeyCode::Esc if self.places.detail => self.places.detail = false,
            KeyCode::Char('/') | KeyCode::Char('i') => {
                self.places.cursor = 0;
                self.editing = Some(Editing::PlacesQuery);
            }
            KeyCode::Char(c @ ('c' | 'y' | 'o' | 'd' | '*')) => {
                let Some(h) = hit else { return false };
                match c {
                    'c' => self.copy(h.place.position.to_decimal_string(), "coordinates"),
                    'y' => match h.place.address_line() {
                        Some(a) => self.copy(a.to_owned(), "address"),
                        None => self.warn("No address for this place"),
                    },
                    'o' => self.set_endpoint(Endpoint::Origin, h.place.name.clone(), h.place.position),
                    'd' => self.set_endpoint(Endpoint::Destination, h.place.name.clone(), h.place.position),
                    _ => self.begin_favorite(h.place.position, &h.place.name),
                }
            }
            _ => return false,
        }
        true
    }

    fn on_route_key(&mut self, key: KeyEvent) -> bool {
        if self.route.candidates_for.is_some() {
            let count = self.route.candidates.ready().map_or(0, Vec::len);
            match key.code {
                KeyCode::Up | KeyCode::Down => {
                    self.route.candidate_selected =
                        step(self.route.candidate_selected, key.code == KeyCode::Down, count)
                }
                KeyCode::Enter => self.pick_route_candidate(),
                KeyCode::Esc => {
                    self.route.candidates_for = None;
                    self.route.candidates = Loadable::Idle;
                }
                _ => return false,
            }
            return true;
        }
        let rows = ROUTE_FORM_ROWS + self.route.step_count();
        match key.code {
            KeyCode::Up | KeyCode::Down => {
                self.route.cursor = step(self.route.cursor, key.code == KeyCode::Down, rows);
                if let Some(i) = self.route.selected_step() {
                    self.center_on_step(i);
                }
            }
            KeyCode::Left | KeyCode::Right => {
                let forward = key.code == KeyCode::Right;
                match self.route.cursor {
                    0 => self.cycle_endpoint(Endpoint::Origin, forward),
                    1 => self.cycle_endpoint(Endpoint::Destination, forward),
                    2 => self.cycle_mode(forward),
                    _ => self.cycle_alternative(forward),
                }
            }
            KeyCode::Char('[') => self.cycle_alternative(false),
            KeyCode::Char(']') => self.cycle_alternative(true),
            KeyCode::Char('t') => self.cycle_mode(true),
            KeyCode::Char('n') => self.toggle_navigation(),
            KeyCode::Char('w') => {
                std::mem::swap(&mut self.route.origin, &mut self.route.destination);
                self.recalculate_if_planned();
            }
            KeyCode::Char('x') => {
                self.route.plan = Loadable::Idle;
                self.route.lines.clear();
                self.route.cursor = 0;
                self.info("Route cleared");
            }
            KeyCode::Enter => match self.route.cursor {
                0 => self.begin_route_address(Endpoint::Origin),
                1 => self.begin_route_address(Endpoint::Destination),
                2 => self.cycle_mode(true),
                3 => self.calculate_route(),
                _ => {
                    if let Some(i) = self.route.selected_step() {
                        self.center_on_step(i);
                    }
                }
            },
            _ => return false,
        }
        true
    }

    fn on_location_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('e') => {
                let current = self.current_fix().map(|f| f.position.to_string()).unwrap_or_default();
                self.manual_input.set(&current);
                self.editing = Some(Editing::ManualLocation);
            }
            KeyCode::Char('u') => {
                self.restart_location();
                self.info("Location providers restarted");
            }
            KeyCode::Char('x') if self.provider == ProviderChoice::Manual => {
                self.provider = self.config.geolocation.provider;
                if self.provider == ProviderChoice::Manual {
                    self.provider = ProviderChoice::Auto;
                }
                self.restart_location();
                self.info(format!("Manual position cleared; using {}", self.provider.label()));
            }
            KeyCode::Char('c') => match self.current_fix().map(|f| f.position) {
                Some(p) => self.copy(p.to_decimal_string(), "position"),
                None => self.warn("No position to copy"),
            },
            KeyCode::Char('k') => match self.current_fix().map(|f| f.position) {
                Some(p) => self.copy_share_link(p, None),
                None => self.warn("No position to share"),
            },
            KeyCode::Char('y') => match self.position_address.result.ready().and_then(|r| r.label()) {
                Some(address) if self.precise_fix().is_some() => self.copy(address, "address"),
                _ => self.warn("No address for the current position"),
            },
            _ => return self.on_scroll_key(key),
        }
        true
    }

    fn on_favorites_key(&mut self, key: KeyEvent) -> bool {
        let Ok(store) = &self.favorites else { return false };
        let count = store.items().len();
        let item = store.items().get(self.favorites_view.selected).cloned();
        match key.code {
            KeyCode::Up | KeyCode::Down => {
                self.favorites_view.selected = step(self.favorites_view.selected, key.code == KeyCode::Down, count);
            }
            KeyCode::Enter => {
                if let Some(f) = item {
                    self.map.viewport_mut().set_center(f.position);
                    let zoom = self.map.viewport().zoom().max(15.0);
                    self.map.viewport_mut().set_zoom(zoom);
                    self.positioned = true;
                    self.follow = false;
                    self.select_point(f.position, Some(f.name.clone()), None);
                    self.view = View::Favorites;
                }
            }
            KeyCode::Char('o') => {
                if let Some(f) = item {
                    self.set_endpoint(Endpoint::Origin, f.name, f.position);
                }
            }
            KeyCode::Char('d') => {
                if let Some(f) = item {
                    self.set_endpoint(Endpoint::Destination, f.name, f.position);
                }
            }
            KeyCode::Char('c') => {
                if let Some(f) = item {
                    self.copy(f.position.to_decimal_string(), "coordinates");
                }
            }
            KeyCode::Char('n') => {
                if let Some(f) = item {
                    self.favorites_view.name.set(&f.name);
                    self.editing = Some(Editing::FavoriteRename);
                }
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                if let Ok(store) = self.favorites.as_mut()
                    && item.is_some()
                {
                    match store.remove(self.favorites_view.selected) {
                        Ok(f) => {
                            self.favorites_view.selected = self.favorites_view.selected.min(count.saturating_sub(2));
                            self.info(format!("Deleted favorite \"{}\"", f.name));
                        }
                        Err(e) => self.error(e.to_string()),
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn on_settings_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Up | KeyCode::Down => {
                self.settings_cursor = step(self.settings_cursor, key.code == KeyCode::Down, Setting::ALL.len());
            }
            KeyCode::Left => self.change_setting(Setting::ALL[self.settings_cursor], false),
            KeyCode::Right | KeyCode::Enter => self.change_setting(Setting::ALL[self.settings_cursor], true),
            _ => return false,
        }
        true
    }

    // ----- Mouse -----

    fn on_mouse(&mut self, m: MouseEvent) {
        let pos = Position::new(m.column, m.row);
        let in_map = self.hits.map.contains(pos);
        self.dirty = true;
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if in_map => {
                let delta = if m.kind == MouseEventKind::ScrollUp { 1.0 } else { -1.0 };
                self.map.zoom_at_cell(self.hits.map, m.column, m.row, delta);
                self.positioned = true;
                self.follow = false;
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let down = m.kind == MouseEventKind::ScrollDown;
                self.on_view_key(KeyEvent::new(if down { KeyCode::Down } else { KeyCode::Up }, KeyModifiers::NONE));
            }
            MouseEventKind::Down(MouseButton::Left) if in_map => {
                self.focus = Focus::Map;
                self.drag = Some((m.column, m.row, false));
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((c, r, _)) = self.drag {
                    let (dc, dr) = (c as f64 - m.column as f64, r as f64 - m.row as f64);
                    if dc != 0.0 || dr != 0.0 {
                        self.map.pan_cells(self.hits.map, dc, dr);
                        self.drag = Some((m.column, m.row, true));
                        self.follow = false;
                        self.positioned = true;
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some((_, _, moved)) = self.drag.take()
                    && !moved
                    && in_map
                {
                    let p = self.map.cell_to_geo(self.hits.map, m.column, m.row);
                    self.point_cursor = None;
                    self.select_point(p, None, None);
                }
            }
            MouseEventKind::Down(MouseButton::Right) if in_map => {
                let p = self.map.cell_to_geo(self.hits.map, m.column, m.row);
                self.map.viewport_mut().set_center(p);
                self.follow = false;
                self.positioned = true;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some((_, key)) = self.hits.footer.iter().find(|(r, _)| r.contains(pos)).copied() {
                    self.on_global_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
                } else if self.hits.panel.contains(pos) {
                    self.focus = Focus::Panel;
                    if let Some(hit) = self.hits.lists.iter().find(|l| l.area.contains(pos)).copied() {
                        self.click_list(hit.target, hit.base + hit.offset + (m.row - hit.area.y) as usize);
                    }
                }
            }
            _ => self.dirty = false,
        }
    }

    fn click_list(&mut self, target: ListTarget, index: usize) {
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        match target {
            ListTarget::SearchResults => {
                if self.search.results.ready().is_some_and(|r| index < r.len()) {
                    self.search.selected = index;
                    self.on_search_key(enter);
                }
            }
            ListTarget::PlacesRows => {
                self.places.cursor = index;
                self.on_places_key(enter);
            }
            ListTarget::Categories => {
                if let Some(p) = self.places.picker.as_mut() {
                    p.selected = index;
                }
                self.pick_category();
            }
            ListTarget::RouteRows => {
                self.route.cursor = index;
                if index >= ROUTE_FORM_ROWS {
                    self.on_route_key(enter);
                }
            }
            ListTarget::RouteCandidates => {
                self.route.candidate_selected = index;
                self.pick_route_candidate();
            }
            ListTarget::Favorites => {
                self.favorites_view.selected = index;
                self.on_favorites_key(enter);
            }
            ListTarget::Settings => {
                if index < Setting::ALL.len() {
                    self.settings_cursor = index;
                }
            }
        }
    }

    // ----- Actions -----

    /// Shows the tracks and waypoints of a GPX or GeoJSON file; the map
    /// shows them all unless it was placed already.
    /// Fits the map postponed until its size was known.
    pub fn apply_pending_fit(&mut self) {
        if self.hits.map.width > 0
            && let Some((points, max_zoom)) = self.pending_fit.take()
        {
            self.fit_map(&points, max_zoom);
        }
    }

    pub fn add_file_content(&mut self, content: &crate::exchange::Collection) {
        self.tracks.extend(content.tracks.iter().map(|t| Arc::from(t.points.as_slice())));
        self.waypoints.extend(content.waypoints.iter().map(|w| w.position));
        if !self.positioned {
            let all: Vec<LatLon> = content.positions().collect();
            self.fit_map(&all, 17.0);
            self.positioned = true;
        }
    }

    fn on_navigation_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('n') => self.toggle_navigation(),
            KeyCode::Char('v') => {
                if let Some(nav) = self.navigation.as_mut() {
                    nav.voice = !nav.voice;
                    let state = if nav.voice { "on" } else { "off" };
                    self.info(format!("Voice guidance {state}"));
                }
            }
            _ => return false,
        }
        true
    }

    // ----- Navigation -----

    /// Starts guidance along the selected route, or stops it.
    pub fn toggle_navigation(&mut self) {
        if self.navigation.is_some() {
            self.stop_navigation("Navigation stopped");
            return;
        }
        let Some(route) = self.route.plan.ready().and_then(|p| p.routes.get(self.route.selected_route)).cloned() else {
            self.warn("Plan a route first (Route view)");
            return;
        };
        let Some(fix) = self.precise_fix().cloned() else {
            self.warn("Navigation needs a precise position: press L to see the location providers");
            return;
        };
        let zoom = match route.mode {
            TravelMode::Walking | TravelMode::Cycling => 17.0,
            _ => 16.0,
        };
        let guide = crate::navigation::Guide::new(route);
        self.navigation = Some(Navigation {
            progress: guide.start(),
            guide,
            instruction: None,
            voice: self.config.navigation.voice,
            rerouting: false,
            last_reroute: None,
            reroute_request: 0,
            helper_failed: false,
        });
        self.follow = true;
        self.positioned = true;
        self.map.viewport_mut().set_center(fix.position);
        self.map.viewport_mut().set_zoom(zoom);
        self.view = View::Navigation;
        self.focus = Focus::Panel;
        self.info("Navigation started");
        self.navigation_update(fix.position, fix.accuracy_m);
    }

    fn stop_navigation(&mut self, message: &str) {
        self.navigation = None;
        crate::navigation::clear_notification();
        if self.view == View::Navigation {
            self.view = View::Route;
        }
        self.info(message.to_owned());
    }

    /// Guidance for a new precise position.
    fn navigation_update(&mut self, position: LatLon, accuracy_m: Option<f64>) {
        let Some(nav) = self.navigation.as_mut() else { return };
        let (progress, events) = nav.guide.update(position, accuracy_m);
        nav.progress = progress;
        for event in events {
            match event {
                crate::navigation::Event::Say(text) => self.give_instruction(text),
                crate::navigation::Event::OffRoute => self.reroute(position),
                crate::navigation::Event::Arrived => {
                    self.stop_navigation("You have arrived");
                    return;
                }
            }
        }
    }

    /// Shows an instruction, and says and notifies it when enabled.
    fn give_instruction(&mut self, text: String) {
        let (voice, notify) = (self.navigation.as_ref().is_some_and(|n| n.voice), self.config.navigation.notifications);
        let mut failure = None;
        if voice && let Err(e) = crate::navigation::speak(&text) {
            failure = Some(format!("Voice unavailable: {e}"));
        }
        if notify && let Err(e) = crate::navigation::notify("AtlasTerm navigation", &text) {
            failure = failure.or(Some(format!("Notifications unavailable: {e}")));
        }
        self.info(text.clone());
        if let Some(nav) = self.navigation.as_mut() {
            nav.instruction = Some(text);
            if let Some(f) = failure
                && !nav.helper_failed
            {
                nav.helper_failed = true;
                tracing::warn!(target: "atlasterm::navigation", error = %f, "guidance helper");
                self.warn(f);
            }
        }
    }

    /// A new route from `position` after leaving the planned one. Public
    /// transport is not rerouted (Transitous asks for few requests).
    fn reroute(&mut self, position: LatLon) {
        let Some(nav) = self.navigation.as_ref() else { return };
        let mode = nav.guide.route().mode;
        if mode == TravelMode::Transit {
            self.warn("You have left the planned route");
            return;
        }
        if nav.rerouting || nav.last_reroute.is_some_and(|t| t.elapsed() < REROUTE_INTERVAL) {
            return;
        }
        let (Some(planner), Some(destination)) = (self.planner.clone(), nav.guide.route().geometry.last().copied())
        else {
            return;
        };
        let id = self.next_id();
        let request = RouteRequest {
            origin: position,
            destination,
            mode,
            alternatives: false,
            language: self.language(),
            units: self.units(),
        };
        if let Some(nav) = self.navigation.as_mut() {
            nav.rerouting = true;
            nav.last_reroute = Some(Instant::now());
            nav.reroute_request = id;
        }
        self.info("Off the route: recalculating…");
        self.spawn(async move { AppEvent::Reroute { id, result: planner.plan(&request).await } });
    }

    fn on_reroute(&mut self, id: u64, result: Result<RoutePlan, RoutingError>) {
        let Some(nav) = self.navigation.as_mut().filter(|n| n.reroute_request == id) else { return };
        nav.rerouting = false;
        match result {
            Ok(plan) => {
                let Some(route) = plan.routes.first().cloned() else { return };
                nav.guide = crate::navigation::Guide::new(route.clone());
                nav.progress = nav.guide.start();
                self.route.lines = vec![Arc::from(route.geometry.as_slice())];
                self.route.selected_route = 0;
                self.route.plan = Loadable::Ready(RoutePlan {
                    routes: vec![route],
                    notices: Vec::new(),
                    attribution: plan.attribution,
                });
                self.info("Route recalculated");
                if let Some(fix) = self.precise_fix().cloned() {
                    self.navigation_update(fix.position, fix.accuracy_m);
                }
            }
            Err(e) => self.warn(format!("Recalculating the route failed: {e}")),
        }
    }

    /// Copies a link to `point` in the configured format (`ui.share_link`).
    fn copy_share_link(&mut self, point: LatLon, name: Option<&str>) {
        let format = self.config.ui.share_link;
        let link = format.link(point, self.map.viewport().zoom().max(15.0), name);
        self.copy(link, "link");
    }

    /// Public transport departures near the selected point (Transitous).
    fn load_departures(&mut self) {
        let Some(transit) = self.transit.clone() else {
            self.warn("Public transport is turned off (transit.enabled = false)");
            return;
        };
        let Some(sel) = self.selection.as_mut() else { return };
        sel.departures = Loadable::Loading;
        let (id, point) = (sel.request, sel.point);
        self.view = View::Info;
        self.spawn(async move { AppEvent::Departures { id, result: transit.departures(point, 300, 12).await } });
    }

    /// Opens a map link (Google Maps, Apple Maps, OpenStreetMap, `geo:`):
    /// its place is selected, or its text searched. Short links are
    /// resolved first.
    pub fn open_link(&mut self, text: &str) {
        if links::is_short_link(text) {
            let (link, timeout) = (text.trim().to_owned(), Duration::from_secs(self.config.network.timeout_secs));
            self.info("Opening the link…");
            self.spawn(async move {
                let result = match links::resolve_short_link(&link, timeout).await {
                    Ok(target) => links::parse(&target).ok_or_else(|| "no place in this link".to_owned()),
                    Err(e) => Err(e),
                };
                AppEvent::LinkOpened(result)
            });
            return;
        }
        match links::parse(text) {
            Some(target) => self.open_link_target(target),
            None => self.warn("This link has no position or place AtlasTerm can read"),
        }
    }

    fn open_link_target(&mut self, target: LinkTarget) {
        match (target.position, target.query) {
            (Some(point), title) => {
                self.map.viewport_mut().set_center(point);
                self.map.viewport_mut().set_zoom(target.zoom.unwrap_or(16.0).clamp(3.0, 19.0));
                self.positioned = true;
                self.follow = false;
                self.select_point(point, title, None);
            }
            (None, Some(query)) => self.start_search(&query),
            (None, None) => self.warn("This link has no position or place AtlasTerm can read"),
        }
    }

    /// Opens the search view and runs `query` (used by `--search`).
    pub fn start_search(&mut self, query: &str) {
        self.view = View::Search;
        self.focus = Focus::Panel;
        self.search.input.set(query);
        self.submit_search();
    }

    fn submit_search(&mut self) {
        let query = self.search.input.text().trim().to_owned();
        if query.is_empty() {
            return;
        }
        // A pasted map link opens its place.
        if links::is_link(&query) {
            self.open_link(&query);
            return;
        }
        // Coordinates: reverse geocode the point instead of searching.
        if let Ok(point) = query.parse::<LatLon>() {
            self.map.viewport_mut().set_center(point);
            let zoom = self.map.viewport().zoom().max(15.0);
            self.map.viewport_mut().set_zoom(zoom);
            self.positioned = true;
            self.follow = false;
            self.select_point(point, None, None);
            return;
        }
        let Some(client) = self.require_client() else { return };
        let id = self.next_id();
        self.search.request = id;
        self.search.results = Loadable::Loading;
        let (proximity, label) = match self.current_fix() {
            Some(f) => (f.position, "you"),
            None => (self.map.viewport().center(), "the map center"),
        };
        self.search.reference = Some((proximity, label));
        let language = self.language();
        self.spawn(async move {
            let params = SearchParams {
                proximity: Some(proximity),
                bbox: None,
                limit: search::MAX_FORWARD_LIMIT,
                types: None,
                poi_category: None,
                language: &language,
            };
            AppEvent::Search { id, result: search::forward(&client, &query, &params).await }
        });
    }

    /// Centers the map on a search result and marks it.
    fn show_place(&mut self, place: &Place) {
        let zoom = match place.feature_type.as_str() {
            "country" => 5.0,
            "region" => 8.0,
            "district" => 10.0,
            "place" | "city" => 12.0,
            "postcode" | "locality" | "neighborhood" => 14.0,
            "street" => 16.0,
            _ => 17.0,
        };
        self.map.viewport_mut().set_center(place.position);
        self.map.viewport_mut().set_zoom(zoom);
        self.positioned = true;
        self.follow = false;
        self.select_place_marker(place);
    }

    /// Marks a place as the selection without leaving the current view.
    fn select_place_marker(&mut self, place: &Place) {
        let id = self.next_id();
        self.selection = Some(Selection {
            point: place.position,
            title: Some(place.name.clone()),
            place: Some(place.clone()),
            reverse: Loadable::Idle,
            nearby: Loadable::Idle,
            departures: Loadable::Idle,
            request: id,
        });
    }

    /// Selects a point and fetches its address and surroundings.
    pub fn select_point(&mut self, point: LatLon, title: Option<String>, place: Option<Place>) {
        self.selection = Some(Selection {
            point,
            title,
            place,
            reverse: Loadable::Idle,
            nearby: Loadable::Idle,
            departures: Loadable::Idle,
            request: 0,
        });
        if self.view != View::Favorites {
            self.view = View::Info;
            self.scroll = 0;
        }
        self.look_up_selection();
    }

    /// Asks the map service for the address and the surroundings of the
    /// selected point; answers to earlier requests are then ignored.
    fn look_up_selection(&mut self) {
        let id = self.next_id();
        let service = self.service();
        let client = self.client.clone();
        let Some(selection) = self.selection.as_mut() else { return };
        selection.request = id;
        // Without credentials the lookups say why they were not made.
        let missing = client.is_none().then(|| format!("no {} {}", service.label(), service.credentials_name()));
        selection.reverse = missing.clone().map_or(Loadable::Loading, Loadable::Failed);
        selection.nearby = missing.map_or(Loadable::Loading, Loadable::Failed);
        let point = selection.point;
        let Some(client) = client else { return };
        let language = self.language();
        let c2 = client.clone();
        self.spawn(
            async move { AppEvent::Reverse { id, result: geocoding::reverse(&client, point, &language).await } },
        );
        let language = self.language();
        self.spawn(async move { AppEvent::Nearby { id, result: nearby::around(&c2, point, &language).await } });
    }

    fn copy(&mut self, text: String, what: &'static str) {
        if clipboard::use_terminal_clipboard() {
            self.terminal_output.extend_from_slice(clipboard::osc52_sequence(&text).as_bytes());
            self.info(format!("Copied {what} through the terminal (OSC 52)"));
            return;
        }
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let result = clipboard::copy_native(&text);
            let _ = tx.send(AppEvent::Clipboard { what, text, result });
        });
    }

    fn set_endpoint(&mut self, endpoint: Endpoint, label: String, point: LatLon) {
        let waypoint = Some(Waypoint { label: label.clone(), point: Some(point) });
        match endpoint {
            Endpoint::Origin => self.route.origin = waypoint,
            Endpoint::Destination => self.route.destination = waypoint,
        }
        if self.route.origin.is_none() && endpoint == Endpoint::Destination && self.current_fix().is_some() {
            self.route.origin = Some(Waypoint { label: "Current location".into(), point: None });
        }
        let what = if endpoint == Endpoint::Origin { "Origin" } else { "Destination" };
        if !self.recalculate_if_planned() {
            self.info(format!("{what}: {label}. Press R to open the route planner"));
        }
    }

    /// Recomputes the route if one is shown; returns whether it did.
    fn recalculate_if_planned(&mut self) -> bool {
        if matches!(self.route.plan, Loadable::Ready(_) | Loadable::Failed(_))
            && self.route.origin.is_some()
            && self.route.destination.is_some()
        {
            self.calculate_route();
            true
        } else {
            false
        }
    }

    fn cycle_mode(&mut self, forward: bool) {
        let all = TravelMode::ALL;
        let i = all.iter().position(|m| *m == self.route.mode).unwrap_or(0);
        self.route.mode = all[cycle(i, forward, all.len())];
        let supported = self.planner.as_ref().is_some_and(|p| p.supports(self.route.mode));
        if !supported {
            self.warn(format!("{} routing is not available with {}", self.route.mode.label(), self.service().label()));
        }
        self.recalculate_if_planned();
    }

    fn cycle_alternative(&mut self, forward: bool) {
        let count = self.route.plan.ready().map_or(0, |p| p.routes.len());
        if count > 1 {
            self.route.selected_route = cycle(self.route.selected_route, forward, count);
            self.route.cursor = self.route.cursor.min(ROUTE_FORM_ROWS + self.route.step_count()).max(ROUTE_FORM_ROWS);
        }
    }

    /// Quick choices for a route end: current location, selected point, map
    /// center and favorites.
    fn endpoint_choices(&self) -> Vec<Waypoint> {
        let mut list = vec![Waypoint { label: "Current location".into(), point: None }];
        if let Some(sel) = &self.selection {
            list.push(Waypoint { label: format!("Selected: {}", sel.label()), point: Some(sel.point) });
        }
        list.push(Waypoint { label: "Map center".into(), point: Some(self.map.viewport().center()) });
        if let Ok(store) = &self.favorites {
            for f in store.items() {
                list.push(Waypoint { label: format!("★ {}", f.name), point: Some(f.position) });
            }
        }
        list
    }

    fn cycle_endpoint(&mut self, endpoint: Endpoint, forward: bool) {
        let choices = self.endpoint_choices();
        let current = match endpoint {
            Endpoint::Origin => &self.route.origin,
            Endpoint::Destination => &self.route.destination,
        };
        let i = current.as_ref().and_then(|c| choices.iter().position(|w| w.label == c.label));
        let next = match i {
            Some(i) => cycle(i, forward, choices.len()),
            None => 0,
        };
        let chosen = Some(choices[next].clone());
        match endpoint {
            Endpoint::Origin => self.route.origin = chosen,
            Endpoint::Destination => self.route.destination = chosen,
        }
    }

    fn begin_route_address(&mut self, endpoint: Endpoint) {
        self.route.address.clear();
        self.editing = Some(Editing::RouteAddress(endpoint));
    }

    fn search_route_address(&mut self, endpoint: Endpoint) {
        let text = self.route.address.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        if let Ok(p) = text.parse::<LatLon>() {
            self.set_endpoint(endpoint, p.to_decimal_string(), p);
            return;
        }
        let Some(client) = self.require_client() else { return };
        let id = self.next_id();
        self.route.candidates_request = id;
        self.route.candidates_for = Some(endpoint);
        self.route.candidates = Loadable::Loading;
        let proximity = self.current_fix().map(|f| f.position).unwrap_or_else(|| self.map.viewport().center());
        let language = self.language();
        self.spawn(async move {
            let params = SearchParams {
                proximity: Some(proximity),
                bbox: None,
                limit: search::MAX_FORWARD_LIMIT,
                types: None,
                poi_category: None,
                language: &language,
            };
            AppEvent::RouteCandidates { id, result: search::forward(&client, &text, &params).await }
        });
    }

    fn pick_route_candidate(&mut self) {
        let Some(endpoint) = self.route.candidates_for else { return };
        let Some(place) = self.route.candidates.ready().and_then(|c| c.get(self.route.candidate_selected)).cloned()
        else {
            return;
        };
        self.route.candidates_for = None;
        self.route.candidates = Loadable::Idle;
        self.set_endpoint(endpoint, place.name.clone(), place.position);
    }

    pub fn calculate_route(&mut self) {
        let Some(planner) = self.planner.clone() else {
            self.error("Routing needs a map service's credentials, or the services that need no key");
            return;
        };
        let fix = self.current_fix().map(|f| f.position);
        let resolve = |w: &Option<Waypoint>| w.as_ref().map(|w| w.point.or(fix));
        let (origin, destination) = match (resolve(&self.route.origin), resolve(&self.route.destination)) {
            (Some(Some(o)), Some(Some(d))) => (o, d),
            (None, _) | (_, None) => {
                self.warn("Set both an origin and a destination (o / d on a point, or Enter on the field)");
                return;
            }
            _ => {
                self.warn("Current location is not known yet");
                return;
            }
        };
        let id = self.next_id();
        self.route.request = id;
        self.route.plan = Loadable::Loading;
        let request = RouteRequest {
            origin,
            destination,
            mode: self.route.mode,
            alternatives: self.config.routing.alternatives,
            language: self.language(),
            units: self.units(),
        };
        self.spawn(async move { AppEvent::Route { id, result: planner.plan(&request).await } });
    }

    fn center_on_step(&mut self, index: usize) {
        let location = self
            .route
            .plan
            .ready()
            .and_then(|p| p.routes.get(self.route.selected_route))
            .and_then(|r| r.steps.get(index))
            .map(|s| s.location);
        if let Some(p) = location {
            self.map.viewport_mut().set_center(p);
            let zoom = self.map.viewport().zoom().max(16.0);
            self.map.viewport_mut().set_zoom(zoom);
            self.follow = false;
            self.positioned = true;
        }
    }

    fn open_category_picker(&mut self) {
        self.places.picker = Some(CategoryPicker::default());
        self.editing = Some(Editing::CategoryFilter);
        if matches!(self.places.categories, Loadable::Idle | Loadable::Failed(_))
            && let Some(client) = self.require_client()
        {
            self.places.categories = Loadable::Loading;
            let (language, service) = (self.language(), client.kind());
            self.spawn(async move {
                AppEvent::Categories { service, result: search::list_categories(&client, &language).await }
            });
        }
    }

    /// Categories matching the picker filter.
    pub fn filtered_categories(&self) -> Vec<&Category> {
        let filter = self.places.picker.as_ref().map(|p| p.filter.text().trim().to_lowercase()).unwrap_or_default();
        self.places
            .categories
            .ready()
            .map(|list| {
                list.iter()
                    .filter(|c| filter.is_empty() || c.name.to_lowercase().contains(&filter) || c.id.contains(&filter))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn pick_category(&mut self) {
        let selected = self.places.picker.as_ref().map_or(0, |p| p.selected);
        let filtered = self.filtered_categories();
        if filtered.is_empty() {
            return;
        }
        let category = filtered[selected.min(filtered.len() - 1)].clone();
        self.places.picker = None;
        self.editing = None;
        self.info(format!("Category: {}", category.name));
        self.places.category = Some(category);
        self.places.cursor = 4;
    }

    fn places_center(&mut self) -> Option<LatLon> {
        match self.places.center {
            CenterChoice::CurrentLocation => self.current_fix().map(|f| f.position).or_else(|| {
                self.warn("No current position; searching around the map center");
                Some(self.map.viewport().center())
            }),
            CenterChoice::SelectedPoint => self.selection.as_ref().map(|s| s.point).or_else(|| {
                self.warn("No selected point; searching around the map center");
                Some(self.map.viewport().center())
            }),
            CenterChoice::MapCenter => Some(self.map.viewport().center()),
        }
    }

    fn run_places_search(&mut self) {
        let text = Some(self.places.query.text().trim().to_owned()).filter(|t| !t.is_empty());
        if text.is_none() && self.places.category.is_none() {
            self.warn("Type a name or choose a category first");
            return;
        }
        let Some(client) = self.require_client() else { return };
        let Some(center) = self.places_center() else { return };
        let id = self.next_id();
        self.places.request = id;
        self.places.results = Loadable::Loading;
        self.places.searched_center = Some(center);
        self.places.detail = false;
        let query = PlaceQuery {
            text,
            category: self.places.category.clone(),
            center,
            radius_m: self.places.radius_m(),
            language: self.language(),
        };
        self.spawn(async move { AppEvent::Places { id, result: places::search_places(&client, &query).await } });
    }

    fn begin_favorite(&mut self, point: LatLon, suggestion: &str) {
        if let Err(e) = &self.favorites {
            let e = e.clone();
            self.error(format!("Favorites unavailable: {e}"));
            return;
        }
        self.favorites_view.pending_point = Some(point);
        self.favorites_view.name.set(suggestion);
        self.editing = Some(Editing::FavoriteName);
    }

    fn save_favorite(&mut self) {
        let Some(point) = self.favorites_view.pending_point.take() else { return };
        let name = self.favorites_view.name.text().to_owned();
        if let Ok(store) = self.favorites.as_mut() {
            match store.add(&name, point) {
                Ok(()) => self.info(format!("Saved favorite \"{}\"", name.trim())),
                Err(e) => self.error(e.to_string()),
            }
        }
    }

    fn rename_favorite(&mut self) {
        let name = self.favorites_view.name.text().to_owned();
        let index = self.favorites_view.selected;
        if let Ok(store) = self.favorites.as_mut() {
            match store.rename(index, &name) {
                Ok(()) => self.info("Favorite renamed"),
                Err(e) => self.error(e.to_string()),
            }
        }
    }

    fn apply_manual_location(&mut self) {
        match self.manual_input.text().parse::<LatLon>() {
            Ok(point) => {
                self.config.geolocation.manual_location = Some(point);
                self.provider = ProviderChoice::Manual;
                self.restart_location();
                self.save_config();
                self.map.viewport_mut().set_center(point);
                self.positioned = true;
                self.info(format!("Manual position set to {}", point.to_hemisphere_string()));
            }
            Err(e) => self.error(format!("Invalid position: {e}")),
        }
    }

    /// Writes the configuration, keeping the file's values for settings
    /// that were only overridden on the command line.
    fn save_config(&mut self) {
        let mut out = self.config.clone();
        for (setting, file) in &self.overridden {
            match setting {
                Setting::Service => out.map.service = file.map.service,
                Setting::Style | Setting::GraphicsStyle => {
                    let graphics = *setting == Setting::GraphicsStyle;
                    for service in ServiceKind::ALL {
                        let (style, graphics_style) = file.styles(service);
                        out.set_style(service, graphics, if graphics { graphics_style } else { style }.to_owned());
                    }
                }
                Setting::Renderer => out.map.renderer = file.map.renderer,
                Setting::Colors => out.map.color = file.map.color,
                Setting::Provider => out.geolocation.provider = file.geolocation.provider,
                _ => {}
            }
        }
        if let Err(e) = out.save(&self.config_path) {
            self.error(format!("Settings not saved: {e}"));
        }
    }

    /// Switches to the next map service whose credentials are found, and
    /// tells whether there was one.
    fn cycle_service(&mut self, forward: bool) -> bool {
        let all = ServiceKind::ALL;
        let start = all.iter().position(|k| *k == self.service()).unwrap_or(0);
        let timeout = Duration::from_secs(self.config.network.timeout_secs);
        let mut missing = Vec::new();
        for step in 1..all.len() {
            let kind = all[(start + if forward { step } else { all.len() - step }) % all.len()];
            let explicit = self.credential_files.iter().find(|(k, _)| *k == kind).map(|(_, path)| path.as_path());
            let client = self
                .config
                .resolve_credentials_file(kind, explicit, &self.config_path)
                .map_err(|_| format!("no {}", kind.credentials_file()))
                .and_then(|path| MapService::from_file(kind, &path, timeout));
            match client {
                Ok(client) => {
                    self.set_service(client);
                    return true;
                }
                Err(e) => missing.push(format!("{}: {e}", kind.label())),
            }
        }
        self.warn(format!("No other map service can be used ({})", missing.join("; ")));
        false
    }

    /// Uses another map service for the map, search, addresses, businesses
    /// and, when it has routing, routes.
    pub fn set_service(&mut self, client: MapService) {
        let kind = client.kind();
        self.config.map.service = kind;
        let (style, graphics_style) = self.config.styles(kind);
        self.map.set_service(kind, Some(client.clone()), style, graphics_style);
        self.planner = crate::routing::planner(Some(client.clone()), self.open_router.clone(), self.transit.clone());
        self.client = Some(client);
        // Categories and their ids belong to a service.
        self.places.categories = Loadable::Idle;
        self.places.category = None;
        self.places.picker = None;
        // What the service before found is not shown under the name of
        // this one, and its answers still on their way are ignored.
        self.search.request = self.next_id();
        self.search.results = Loadable::Idle;
        self.places.request = self.next_id();
        self.places.results = Loadable::Idle;
        self.places.detail = false;
        self.places.cursor = self.places.cursor.min(PLACES_FORM_ROWS - 1);
        self.route.candidates_request = self.next_id();
        self.route.candidates = Loadable::Idle;
        self.route.candidates_for = None;
        // The selected point and the position are looked up again.
        if let Some(selection) = self.selection.as_mut() {
            selection.place = None;
        }
        self.look_up_selection();
        self.position_address = PositionAddress::default();
        self.notices = None;
        self.check_credentials();
        self.repaint = true;
        self.info(format!("Map service: {}", kind.label()));
    }

    /// A style, marked when it is the one drawn now.
    fn style_value(&self, style: &str, graphics: bool) -> String {
        // Text maps are drawn from vector data, not from a style.
        let active = matches!(self.map.mode(), crate::map::caps::RenderMode::Graphics(_)) == graphics
            && !self.map.mode().is_text();
        if active { format!("{style} (in use)") } else { style.to_owned() }
    }

    /// Current value of a setting, as shown in the settings view.
    pub fn setting_value(&self, setting: Setting) -> String {
        let c = &self.config;
        match setting {
            Setting::Service => {
                // The service of this session may be another than the
                // configured one (`--service`, or credentials not found).
                let configured =
                    self.overridden.iter().find(|(s, _)| *s == Setting::Service).map(|(_, file)| file.map.service);
                match configured.filter(|kind| *kind != self.service()) {
                    Some(kind) => format!("{} (this session; configured: {})", self.service().label(), kind.label()),
                    None => self.service().label().to_owned(),
                }
            }
            Setting::Style => self.style_value(c.styles(self.service()).0, false),
            Setting::GraphicsStyle => self.style_value(c.styles(self.service()).1, true),
            Setting::Renderer => format!("{} (using {})", c.map.renderer.label(), self.map.mode().label()),
            Setting::Colors => format!("{} (using {})", c.map.color.label(), self.map.depth().label()),
            Setting::Units => c.ui.units.label().to_owned(),
            Setting::TravelMode => c.routing.profile.label().to_owned(),
            Setting::Alternatives => on_off(c.routing.alternatives),
            Setting::Voice => on_off(c.navigation.voice),
            Setting::Notifications => on_off(c.navigation.notifications),
            Setting::Provider => {
                if self.provider == c.geolocation.provider {
                    c.geolocation.provider.label().to_owned()
                } else {
                    format!("{} (session: {})", c.geolocation.provider.label(), self.provider.label())
                }
            }
            Setting::IpFallback => on_off(c.geolocation.ip_fallback),
            Setting::LookupAddress => on_off(c.geolocation.lookup_address),
            Setting::Mouse => on_off(c.ui.mouse),
            Setting::ShareLink => c.ui.share_link.label().to_owned(),
            Setting::Timeout => format!("{} s (next start)", c.network.timeout_secs),
            Setting::CacheSize => format!("{} MB (next start)", c.cache.max_size_mb),
            Setting::DefaultView => match c.map.default_location {
                Some(p) => format!("{} z{:.0}", p.to_hemisphere_string(), c.map.default_zoom),
                None => format!("first position fix, z{:.0}", c.map.default_zoom),
            },
            Setting::ClearDefaultView => String::new(),
            Setting::ClearCache => {
                let used = self.map.tiles().disk().map(|d| d.used_bytes()).unwrap_or(0);
                format!("{:.1} MB used", used as f64 / 1_048_576.0)
            }
        }
    }

    fn change_setting(&mut self, setting: Setting, forward: bool) {
        // Changing a setting here makes it a deliberate, persistent choice;
        // the map service only once another one is in use.
        if setting != Setting::Service {
            self.overridden.retain(|(s, _)| *s != setting);
        }
        match setting {
            Setting::Service => {
                if !self.cycle_service(forward) {
                    return;
                }
                self.overridden.retain(|(s, _)| *s != Setting::Service);
            }
            Setting::Style | Setting::GraphicsStyle => {
                let (service, graphics) = (self.service(), setting == Setting::GraphicsStyle);
                let (style, graphics_style) = self.config.styles(service);
                let next = next_style(service, if graphics { graphics_style } else { style }, forward);
                self.config.set_style(service, graphics, next);
                let (style, graphics_style) = self.config.styles(service);
                self.map.set_styles(style, graphics_style);
            }
            Setting::Renderer => {
                // Only what this terminal can show: stepping through the
                // list must not switch on an image protocol it lacks.
                let caps = self.map.caps();
                let all: Vec<RendererChoice> = RendererChoice::ALL.into_iter().filter(|r| caps.offers(*r)).collect();
                let next = match all.iter().position(|r| *r == self.config.map.renderer) {
                    Some(i) => all[cycle(i, forward, all.len())],
                    // A choice from the configuration file that is not offered here.
                    None => RendererChoice::Auto,
                };
                self.config.map.renderer = next;
                self.map.set_render_choice(self.config.map.renderer, self.config.map.color);
                self.repaint = true;
                if let Some(note) = self.map.note().map(str::to_owned) {
                    self.warn(note);
                }
            }
            Setting::Colors => {
                let all = ColorChoice::ALL;
                let i = all.iter().position(|r| *r == self.config.map.color).unwrap_or(0);
                self.config.map.color = all[cycle(i, forward, all.len())];
                self.map.set_render_choice(self.config.map.renderer, self.config.map.color);
                self.repaint = true;
            }
            Setting::Units => {
                self.config.ui.units = match self.config.ui.units {
                    Units::Metric => Units::Imperial,
                    Units::Imperial => Units::Metric,
                }
            }
            Setting::TravelMode => {
                let all = TravelMode::ALL;
                let i = all.iter().position(|m| *m == self.config.routing.profile).unwrap_or(0);
                self.config.routing.profile = all[cycle(i, forward, all.len())];
                self.route.mode = self.config.routing.profile;
            }
            Setting::Alternatives => self.config.routing.alternatives = !self.config.routing.alternatives,
            Setting::Voice => {
                self.config.navigation.voice = !self.config.navigation.voice;
                if let Some(nav) = self.navigation.as_mut() {
                    nav.voice = self.config.navigation.voice;
                }
            }
            Setting::Notifications => self.config.navigation.notifications = !self.config.navigation.notifications,
            Setting::Provider => {
                let all = ProviderChoice::ALL;
                let i = all.iter().position(|p| *p == self.config.geolocation.provider).unwrap_or(0);
                self.config.geolocation.provider = all[cycle(i, forward, all.len())];
                self.provider = self.config.geolocation.provider;
                self.restart_location();
            }
            Setting::IpFallback => {
                self.config.geolocation.ip_fallback = !self.config.geolocation.ip_fallback;
                self.restart_location();
            }
            Setting::LookupAddress => {
                self.config.geolocation.lookup_address = !self.config.geolocation.lookup_address;
                self.position_address = PositionAddress::default();
                self.update_position_address();
            }
            Setting::Mouse => {
                self.config.ui.mouse = !self.config.ui.mouse;
                self.mouse_capture_request = Some(self.config.ui.mouse);
            }
            Setting::ShareLink => {
                let all = links::LinkFormat::ALL;
                let i = all.iter().position(|f| *f == self.config.ui.share_link).unwrap_or(0);
                self.config.ui.share_link = all[cycle(i, forward, all.len())];
            }
            Setting::Timeout => {
                let i = TIMEOUT_CHOICES.iter().position(|t| *t == self.config.network.timeout_secs).unwrap_or(2);
                self.config.network.timeout_secs = TIMEOUT_CHOICES[cycle(i, forward, TIMEOUT_CHOICES.len())];
            }
            Setting::CacheSize => {
                let i = CACHE_CHOICES_MB.iter().position(|t| *t == self.config.cache.max_size_mb).unwrap_or(3);
                self.config.cache.max_size_mb = CACHE_CHOICES_MB[cycle(i, forward, CACHE_CHOICES_MB.len())];
            }
            Setting::DefaultView => {
                self.config.map.default_location = Some(self.map.viewport().center());
                self.config.map.default_zoom = self.map.viewport().zoom().round();
            }
            Setting::ClearDefaultView => self.config.map.default_location = None,
            Setting::ClearCache => {
                if let Some(disk) = self.map.tiles().disk().cloned() {
                    let tx = self.tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let _ = tx.send(AppEvent::CacheCleared(disk.clear().map_err(|e| e.to_string())));
                    });
                }
                return;
            }
        }
        self.save_config();
        if !matches!(self.status, Some(StatusMessage { level: Level::Error | Level::Warning, .. })) {
            self.info(format!("Saved to {}", self.config_path.display()));
        }
    }
}

fn on_off(value: bool) -> String {
    if value { "on".into() } else { "off".into() }
}

/// Moves a list index up or down within `0..len`, without wrapping.
pub fn step(index: usize, forward: bool, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    if forward { (index + 1).min(len - 1) } else { index.saturating_sub(1) }
}

/// Moves an index with wrap-around.
fn cycle(index: usize, forward: bool, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    if forward { (index + 1) % len } else { (index + len - 1) % len }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_helpers() {
        assert_eq!(step(0, false, 5), 0);
        assert_eq!(step(4, true, 5), 4);
        assert_eq!(step(2, true, 5), 3);
        assert_eq!(step(3, true, 0), 0);
        assert_eq!(cycle(4, true, 5), 0);
        assert_eq!(cycle(0, false, 5), 4);
    }

    #[test]
    fn best_fix_prefers_precise_and_recent() {
        use crate::geolocation::PositionSource;
        let mut state = LocationState::default();
        let mut ip = Fix::manual(LatLon { lat: 1.0, lon: 1.0 });
        ip.provider = ProviderKind::Ip;
        ip.source = PositionSource::IpAddress;
        state.fixes.insert(ProviderKind::Ip, ip.clone());
        assert_eq!(state.best().unwrap().provider, ProviderKind::Ip);
        let mut gps = Fix::manual(LatLon { lat: 2.0, lon: 2.0 });
        gps.provider = ProviderKind::Gpsd;
        gps.source = PositionSource::Satellite;
        gps.accuracy_m = Some(4.0);
        state.fixes.insert(ProviderKind::Gpsd, gps);
        assert_eq!(state.best().unwrap().provider, ProviderKind::Gpsd);
        // A newer IP fix does not override a fresh precise one.
        ip.timestamp = jiff::Timestamp::now();
        state.fixes.insert(ProviderKind::Ip, ip);
        assert_eq!(state.best().unwrap().provider, ProviderKind::Gpsd);
    }
}

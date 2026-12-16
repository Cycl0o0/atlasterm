// SPDX-License-Identifier: AGPL-3.0-only
//! Tile loading: memory cache, disk cache and concurrent downloads of
//! raster tiles and vector tiles from the map service in use (Mapbox, HERE,
//! TomTom or Esri).
//!
//! Each tile is requested at most once at a time (deduplication), at most
//! [`MAX_CONCURRENT_DOWNLOADS`] downloads run in parallel, and queued
//! downloads for tiles that scrolled out of view are dropped before they
//! start. Failed tiles are retried with exponential back-off, honouring
//! the services' rate-limit hints.

use crate::api::mapbox::ApiError;
use crate::api::{MapService, ServiceKind, TileEndpoint, TileRequest};
use crate::map::cache::DiskCache;
use crate::map::mvt::{self, VectorTile};
use crate::map::projection::TileId;
use crate::map::raster::TileImage;
use crate::map::textmap::Schema;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

pub const MAX_CONCURRENT_DOWNLOADS: usize = 8;

/// A kind of tile: where it comes from and how it is decoded.
pub trait TileKind: Clone + PartialEq + Send + Sync + 'static {
    type Data: Send + Sync + 'static;
    /// Decoded tiles kept in memory, in bytes.
    const MEMORY_BUDGET: usize;
    fn request(&self, id: TileId) -> TileRequest;
    /// Directory name in the disk cache.
    fn cache_key(&self) -> String;
    /// Whether these tiles may be kept on disk.
    fn cacheable(&self) -> bool {
        true
    }
    /// Media type prefix the server must answer with.
    fn media_type(&self) -> &'static str;
    fn decode(&self, bytes: &[u8]) -> Result<Self::Data, String>;
    fn size_of(data: &Self::Data) -> usize;
}

/// Which raster tiles to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileSource {
    pub service: ServiceKind,
    /// The service's name of the style: `owner/style_id` (Mapbox),
    /// `explore.day` (HERE), `street-light` (TomTom), `arcgis/navigation`
    /// (Esri).
    pub style: String,
    /// Request tiles of twice the pixel density, for terminal graphics on
    /// high-density displays.
    pub hidpi: bool,
    /// Language of the labels, where the service draws them in a chosen
    /// one (HERE, TomTom); empty otherwise.
    pub language: String,
}

/// Raster styles offered in the settings view, per service. Mapbox styles
/// are `owner/style_id`; any classic style that supports raster tiles can
/// also be configured.
pub fn style_presets(service: ServiceKind) -> &'static [&'static str] {
    match service {
        ServiceKind::Mapbox => &[
            "mapbox/streets-v12",
            "mapbox/standard",
            "mapbox/standard-satellite",
            "mapbox/outdoors-v12",
            "mapbox/light-v11",
            "mapbox/dark-v11",
            "mapbox/satellite-streets-v12",
            "mapbox/satellite-v9",
            "mapbox/navigation-day-v1",
            "mapbox/navigation-night-v1",
        ],
        ServiceKind::Here => &[
            "explore.day",
            "explore.night",
            "explore.satellite.day",
            "lite.day",
            "lite.night",
            "lite.satellite.day",
            "topo.day",
            "topo.night",
            "satellite.day",
        ],
        ServiceKind::TomTom => &["street-light", "street-dark", "satellite"],
        // The styles of the Static Basemap Tiles service that are whole
        // maps (its others are labels to lay over imagery), and the World
        // Imagery tiles.
        ServiceKind::Esri => &[
            "arcgis/navigation",
            "arcgis/navigation-night",
            "arcgis/streets",
            "arcgis/streets-night",
            "arcgis/outdoor",
            "arcgis/community",
            "arcgis/light-gray",
            "arcgis/dark-gray",
            "arcgis/nova",
            "arcgis/midcentury",
            "arcgis/newspaper",
            "arcgis/human-geography",
            "arcgis/human-geography-dark",
            "open/navigation",
            "open/navigation-dark",
            "open/streets",
            "open/osm-style",
            "open/light-gray",
            "open/dark-gray",
            ESRI_IMAGERY,
        ],
    }
}

/// The name AtlasTerm gives Esri's satellite imagery (World Imagery),
/// after the style of that name of Esri's other basemap service.
pub const ESRI_IMAGERY: &str = "arcgis/imagery";

/// The languages Esri's static tiles are labelled in.
const ESRI_TILE_LANGUAGES: [&str; 8] = ["en", "nl", "da", "fi", "fr", "de", "nb", "no"];

/// Checks the form of a style name for `service` (not whether it exists).
pub fn validate_style(service: ServiceKind, style: &str) -> Result<(), String> {
    // Letters, digits and a few signs; never a part that is only dots,
    // which an address would read as "the folder above".
    let ok = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let valid = match service {
        ServiceKind::Mapbox => {
            let mut parts = style.split('/');
            matches!((parts.next(), parts.next(), parts.next()), (Some(owner), Some(id), None) if ok(owner) && ok(id))
        }
        ServiceKind::Here | ServiceKind::TomTom => ok(style),
        // A family (Esri has two) and a style, some with one more part.
        ServiceKind::Esri => {
            let parts: Vec<&str> = style.split('/').collect();
            (2..=3).contains(&parts.len()) && matches!(parts[0], "arcgis" | "open") && parts.iter().all(|part| ok(part))
        }
    };
    if valid {
        Ok(())
    } else {
        Err(match service {
            ServiceKind::Mapbox => format!("invalid style {style:?}: expected owner/style_id, e.g. mapbox/streets-v12"),
            ServiceKind::Here => format!("invalid HERE style {style:?}: expected a name such as explore.day"),
            ServiceKind::TomTom => {
                format!("invalid TomTom style {style:?}: expected street-light, street-dark or satellite")
            }
            ServiceKind::Esri => {
                format!(
                    "invalid Esri style {style:?}: expected arcgis/… or open/…, e.g. arcgis/navigation or open/streets"
                )
            }
        })
    }
}

/// The first part of a language tag (`fr` of `fr-FR`), in lower case.
fn primary_language(tag: &str) -> String {
    tag.split(['-', '_']).next().unwrap_or_default().trim().to_lowercase()
}

impl TileSource {
    pub fn new(service: ServiceKind, style: &str, hidpi: bool, language: &str) -> Self {
        let language = match service {
            // Mapbox draws raster tiles in the language of the style.
            ServiceKind::Mapbox => String::new(),
            ServiceKind::Here => primary_language(language),
            ServiceKind::TomTom => language.trim().replace('_', "-"),
            // Esri labels its tiles in a few languages; in the others it
            // uses its default labels.
            ServiceKind::Esri => Some(primary_language(language))
                .filter(|l| ESRI_TILE_LANGUAGES.contains(&l.as_str()))
                .unwrap_or_default(),
        };
        // Esri has no denser tiles: its sources are the same on every display.
        let hidpi = hidpi && service != ServiceKind::Esri;
        TileSource { service, style: style.to_owned(), hidpi, language }
    }

    /// TomTom's satellite imagery has its own endpoint, tile size and
    /// zoom range.
    fn tomtom_satellite(&self) -> bool {
        self.service == ServiceKind::TomTom && self.is_satellite()
    }

    /// Esri's imagery comes from its own service, in 256-pixel tiles.
    fn esri_imagery(&self) -> bool {
        self.service == ServiceKind::Esri && self.style == ESRI_IMAGERY
    }

    /// Size of the tile images in pixels.
    ///
    /// Mapbox and HERE serve 512-pixel tiles of the 512-pixel grid: each
    /// covers the same area as four 256-pixel tiles at the next zoom level,
    /// for a quarter of the requests. For high-density displays Mapbox
    /// doubles them (`@2x`, 1024 px) and HERE draws the 512 pixels of the
    /// 256-pixel grid twice as large (`scale=2`). TomTom's tiles follow the
    /// 256-pixel grid, at 256 pixels or, for high density, 512. Esri's are
    /// 512 pixels (its imagery 256) and have no denser form: on
    /// high-density displays tiles of the next level are used, whose
    /// labels are smaller.
    pub fn tile_px(&self) -> u32 {
        match (self.service, self.hidpi) {
            (ServiceKind::Mapbox, true) => 1024,
            (ServiceKind::Esri, _) if self.esri_imagery() => 256,
            (ServiceKind::Mapbox, false) | (ServiceKind::Here, _) | (ServiceKind::Esri, _) => 512,
            (ServiceKind::TomTom, hidpi) => {
                if hidpi && !self.tomtom_satellite() {
                    512
                } else {
                    256
                }
            }
        }
    }

    /// Highest zoom level the service has tiles for.
    pub fn max_zoom(&self) -> u8 {
        match self.service {
            ServiceKind::Mapbox => 22,
            ServiceKind::Here => 20,
            ServiceKind::TomTom => {
                if self.tomtom_satellite() {
                    19
                } else {
                    22
                }
            }
            ServiceKind::Esri => {
                if self.esri_imagery() {
                    19
                } else {
                    22
                }
            }
        }
    }

    /// Satellite imagery has its own attribution requirement.
    pub fn is_satellite(&self) -> bool {
        self.style.contains("satellite") || self.esri_imagery()
    }

    /// Whether the style has a dark background (affects placeholders).
    pub fn is_dark(&self) -> bool {
        self.style.contains("dark") || self.style.contains("night") || self.is_satellite()
    }
}

fn file_safe(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect()
}

impl TileKind for TileSource {
    type Data = TileImage;
    const MEMORY_BUDGET: usize = 256 * 1024 * 1024;

    fn request(&self, id: TileId) -> TileRequest {
        match self.service {
            ServiceKind::Mapbox => TileRequest {
                endpoint: TileEndpoint::Mapbox,
                path: format!(
                    "/styles/v1/{}/tiles/512/{}/{}/{}{}",
                    self.style,
                    id.z,
                    id.x,
                    id.y,
                    if self.hidpi { "@2x" } else { "" }
                ),
                query: Vec::new(),
                language: None,
            },
            ServiceKind::Here => {
                // Satellite imagery is served as JPEG whatever is asked.
                let format = if self.is_satellite() { "jpeg" } else { "png8" };
                let mut query = vec![("style", self.style.clone()), ("size", "512".to_owned())];
                if self.hidpi {
                    query.push(("scale", "2".to_owned()));
                }
                if !self.language.is_empty() {
                    query.push(("lang", self.language.clone()));
                }
                TileRequest {
                    endpoint: TileEndpoint::HereRaster,
                    path: format!("/v3/base/mc/{}/{}/{}/{format}", id.z, id.x, id.y),
                    query,
                    language: None,
                }
            }
            ServiceKind::TomTom if self.tomtom_satellite() => TileRequest {
                endpoint: TileEndpoint::TomTom { version: 2 },
                path: format!("/maps/orbis/display/satellite/tile/{}/{}/{}", id.z, id.x, id.y),
                query: Vec::new(),
                language: None,
            },
            ServiceKind::TomTom => TileRequest {
                endpoint: TileEndpoint::TomTom { version: 2 },
                path: format!("/maps/orbis/display/raster/tile/{}/{}/{}", id.z, id.x, id.y),
                query: vec![("style", self.style.clone()), ("tileSize", self.tile_px().to_string())],
                language: (!self.language.is_empty()).then(|| self.language.clone()),
            },
            // Esri addresses its tiles by level, row and column.
            ServiceKind::Esri if self.esri_imagery() => TileRequest {
                endpoint: TileEndpoint::EsriImagery,
                path: format!("/arcgis/rest/services/World_Imagery/MapServer/tile/{}/{}/{}", id.z, id.y, id.x),
                query: Vec::new(),
                language: None,
            },
            ServiceKind::Esri => TileRequest {
                endpoint: TileEndpoint::EsriStatic,
                path: format!(
                    "/arcgis/rest/services/static-basemap-tiles-service/v1/{}/static/tile/{}/{}/{}",
                    self.style, id.z, id.y, id.x
                ),
                query: if self.language.is_empty() { Vec::new() } else { vec![("language", self.language.clone())] },
                language: None,
            },
        }
    }

    fn cache_key(&self) -> String {
        match self.service {
            ServiceKind::Mapbox => format!("{}_512{}", file_safe(&self.style), if self.hidpi { "@2x" } else { "" }),
            service => format!(
                "{}_{}_{}{}{}",
                service.id(),
                file_safe(&self.style),
                self.tile_px(),
                if self.hidpi { "@2x" } else { "" },
                if self.language.is_empty() { String::new() } else { format!("_{}", file_safe(&self.language)) }
            ),
        }
    }

    /// HERE's terms allow no caching of satellite imagery.
    fn cacheable(&self) -> bool {
        !(self.service == ServiceKind::Here && self.is_satellite())
    }

    fn media_type(&self) -> &'static str {
        "image/"
    }

    fn decode(&self, bytes: &[u8]) -> Result<TileImage, String> {
        TileImage::decode(bytes, self.tile_px())
    }

    fn size_of(data: &TileImage) -> usize {
        data.byte_size()
    }
}

/// Vector tiles, used for text maps: Mapbox Streets v8, HERE's OMV tiles
/// or TomTom's Orbis tiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorSource {
    pub schema: Schema,
}

impl VectorSource {
    /// Mapbox Streets v8.
    pub fn streets() -> Self {
        VectorSource { schema: Schema::MapboxStreets }
    }

    pub fn of(service: ServiceKind) -> Self {
        VectorSource {
            schema: match service {
                ServiceKind::Mapbox => Schema::MapboxStreets,
                ServiceKind::Here => Schema::HereOmv,
                ServiceKind::TomTom => Schema::TomTomOrbis,
                ServiceKind::Esri => Schema::EsriBasemap,
            },
        }
    }

    /// Highest zoom level of the tiles (deeper views reuse its tiles).
    pub fn max_zoom(&self) -> u8 {
        match self.schema {
            Schema::MapboxStreets => 16,
            Schema::HereOmv => 17,
            // Orbis tiles go to 22; nothing is added past 17 that a text
            // map shows.
            Schema::TomTomOrbis => 17,
            Schema::EsriBasemap => 16,
        }
    }
}

impl TileKind for VectorSource {
    type Data = VectorTile;
    const MEMORY_BUDGET: usize = 96 * 1024 * 1024;

    fn request(&self, id: TileId) -> TileRequest {
        match self.schema {
            Schema::MapboxStreets => TileRequest {
                endpoint: TileEndpoint::Mapbox,
                path: format!("/v4/mapbox.mapbox-streets-v8/{}/{}/{}.vector.pbf", id.z, id.x, id.y),
                query: Vec::new(),
                language: None,
            },
            Schema::HereOmv => TileRequest {
                endpoint: TileEndpoint::HereVector,
                path: format!("/v2/vectortiles/base/mc/{}/{}/{}/omv", id.z, id.x, id.y),
                query: Vec::new(),
                language: None,
            },
            Schema::TomTomOrbis => TileRequest {
                endpoint: TileEndpoint::TomTom { version: 2 },
                path: format!("/maps/orbis/display/vector/tile/{}/{}/{}", id.z, id.x, id.y),
                query: Vec::new(),
                language: None,
            },
            // The tiles of Esri's basemap styles, by level, row and column.
            Schema::EsriBasemap => TileRequest {
                endpoint: TileEndpoint::EsriVector,
                path: format!(
                    "/arcgis/rest/services/World_Basemap_v2/VectorTileServer/tile/{}/{}/{}.pbf",
                    id.z, id.y, id.x
                ),
                query: Vec::new(),
                language: None,
            },
        }
    }

    fn cache_key(&self) -> String {
        match self.schema {
            Schema::MapboxStreets => "mapbox.mapbox-streets-v8_mvt".to_owned(),
            Schema::HereOmv => "here_omv".to_owned(),
            Schema::TomTomOrbis => "tomtom_orbis_mvt".to_owned(),
            Schema::EsriBasemap => "esri_world_basemap_v2".to_owned(),
        }
    }

    fn media_type(&self) -> &'static str {
        "application/"
    }

    fn decode(&self, bytes: &[u8]) -> Result<VectorTile, String> {
        mvt::decode(bytes, self.schema.layers())
    }

    fn size_of(data: &VectorTile) -> usize {
        data.byte_size()
    }
}

/// Why a tile could not be loaded.
#[derive(Debug, Clone, PartialEq)]
pub enum TileFailure {
    /// The tile left the view before its download started.
    Cancelled,
    Failed {
        error: ApiError,
    },
    Undecodable(String),
}

/// Completion of a tile load, delivered through the notify callback.
#[derive(Debug, Clone)]
pub struct TileLoaded<D> {
    pub generation: u64,
    pub id: TileId,
    pub result: Result<Arc<D>, TileFailure>,
}

pub type Notify<D> = Arc<dyn Fn(TileLoaded<D>) + Send + Sync>;

/// Summary of the tile pipeline for the status bar.
#[derive(Debug, Clone, PartialEq)]
pub enum NetworkState {
    Idle,
    Loading(usize),
    Error(String),
}

struct FailureState {
    retry_at: Instant,
    attempts: u32,
}

pub struct TileManager<K: TileKind> {
    client: Option<MapService>,
    disk: Option<Arc<DiskCache>>,
    source: K,
    generation: u64,
    memory: HashMap<TileId, (Arc<K::Data>, u64)>,
    memory_bytes: usize,
    clock: u64,
    revision: u64,
    in_flight: HashSet<TileId>,
    failures: HashMap<TileId, FailureState>,
    wanted: Arc<Mutex<HashSet<TileId>>>,
    permits: Arc<Semaphore>,
    notify: Notify<K::Data>,
    last_error: Option<String>,
}

impl<K: TileKind> TileManager<K> {
    /// `client` is `None` when no usable credentials are available: nothing
    /// is fetched and the map shows its placeholder.
    pub fn new(client: Option<MapService>, disk: Option<Arc<DiskCache>>, source: K, notify: Notify<K::Data>) -> Self {
        TileManager {
            client,
            disk,
            source,
            generation: 0,
            memory: HashMap::new(),
            memory_bytes: 0,
            clock: 0,
            revision: 0,
            in_flight: HashSet::new(),
            failures: HashMap::new(),
            wanted: Arc::new(Mutex::new(HashSet::new())),
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS)),
            notify,
            last_error: None,
        }
    }

    pub fn source(&self) -> &K {
        &self.source
    }

    pub fn disk(&self) -> Option<&Arc<DiskCache>> {
        self.disk.as_ref()
    }

    /// Switches to another map service (with its source).
    pub fn set_service(&mut self, client: Option<MapService>, source: K) {
        self.client = client;
        // Even an equal source is another one now.
        self.replace_source(source);
    }

    /// Switches style or resolution; everything in memory is discarded and
    /// late results of the previous source are ignored.
    pub fn set_source(&mut self, source: K) {
        if source == self.source {
            return;
        }
        self.replace_source(source);
    }

    fn replace_source(&mut self, source: K) {
        self.source = source;
        self.generation += 1;
        self.memory.clear();
        self.memory_bytes = 0;
        self.in_flight.clear();
        self.failures.clear();
        self.last_error = None;
        self.revision += 1;
        self.wanted.lock().expect("wanted lock").clear();
    }

    /// Changes with every tile added, so cached frames can be invalidated.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn state(&self) -> NetworkState {
        if let Some(e) = &self.last_error {
            NetworkState::Error(e.clone())
        } else if self.in_flight.is_empty() {
            NetworkState::Idle
        } else {
            NetworkState::Loading(self.in_flight.len())
        }
    }

    /// A tile from memory, marked as recently used.
    pub fn get(&mut self, id: TileId) -> Option<Arc<K::Data>> {
        self.clock += 1;
        let clock = self.clock;
        self.memory.get_mut(&id).map(|(img, used)| {
            *used = clock;
            img.clone()
        })
    }

    /// Declares the tiles the view needs and starts the missing downloads,
    /// nearest first.
    pub fn request(&mut self, visible: &[TileId]) {
        {
            let mut wanted = self.wanted.lock().expect("wanted lock");
            wanted.clear();
            wanted.extend(visible.iter().copied());
        }
        let Some(client) = self.client.clone() else { return };
        let now = Instant::now();
        for &id in visible {
            if self.memory.contains_key(&id) || self.in_flight.contains(&id) {
                continue;
            }
            if self.failures.get(&id).is_some_and(|f| f.retry_at > now) {
                continue;
            }
            self.in_flight.insert(id);
            let job = Job {
                client: client.clone(),
                disk: self.disk.clone(),
                source: self.source.clone(),
                id,
                wanted: self.wanted.clone(),
                permits: self.permits.clone(),
            };
            let generation = self.generation;
            let notify = self.notify.clone();
            tokio::spawn(async move {
                let started = std::time::Instant::now();
                let result = job.run().await;
                tracing::debug!(
                    target: "atlasterm::tiles",
                    tile = %id,
                    ms = started.elapsed().as_millis() as u64,
                    ok = result.is_ok(),
                    "tile finished"
                );
                notify(TileLoaded { generation, id, result });
            });
        }
    }

    /// Applies a finished load. Returns `true` when the map should redraw.
    pub fn on_loaded(&mut self, loaded: TileLoaded<K::Data>) -> bool {
        if loaded.generation != self.generation {
            return false;
        }
        self.in_flight.remove(&loaded.id);
        match loaded.result {
            Ok(image) => {
                self.failures.remove(&loaded.id);
                if self.failures.is_empty() {
                    self.last_error = None;
                }
                self.insert(loaded.id, image);
                true
            }
            Err(TileFailure::Cancelled) => false,
            Err(failure) => {
                let attempts = self.failures.get(&loaded.id).map_or(1, |f| f.attempts + 1);
                let (delay, message) = match &failure {
                    TileFailure::Failed { error } => (retry_delay(error, attempts), error.to_string()),
                    TileFailure::Undecodable(m) => (Duration::from_secs(60), format!("invalid tile image: {m}")),
                    TileFailure::Cancelled => unreachable!("handled above"),
                };
                tracing::warn!(target: "atlasterm::tiles", tile = %loaded.id, %message, "tile failed");
                self.failures.insert(loaded.id, FailureState { retry_at: Instant::now() + delay, attempts });
                self.last_error = Some(message);
                true
            }
        }
    }

    fn insert(&mut self, id: TileId, data: Arc<K::Data>) {
        self.clock += 1;
        self.revision += 1;
        self.memory_bytes += K::size_of(&data);
        if let Some((old, _)) = self.memory.insert(id, (data, self.clock)) {
            self.memory_bytes -= K::size_of(&old);
        }
        if self.memory_bytes > K::MEMORY_BUDGET {
            let wanted = self.wanted.lock().expect("wanted lock").clone();
            let mut by_age: Vec<(u64, TileId)> =
                self.memory.iter().filter(|(k, _)| !wanted.contains(k)).map(|(k, (_, t))| (*t, *k)).collect();
            by_age.sort_unstable();
            for (_, key) in by_age {
                if self.memory_bytes <= K::MEMORY_BUDGET / 10 * 9 {
                    break;
                }
                if let Some((data, _)) = self.memory.remove(&key) {
                    self.memory_bytes -= K::size_of(&data);
                }
            }
        }
    }
}

/// How long to wait before retrying after `error` (attempt number ≥ 1).
fn retry_delay(error: &ApiError, attempts: u32) -> Duration {
    let backoff = |base: u64, cap: u64| Duration::from_secs((base << attempts.saturating_sub(1).min(6)).min(cap));
    match error {
        ApiError::RateLimited(secs) => Duration::from_secs((*secs).clamp(1, 3_600)),
        e if e.is_transient() => backoff(2, 120),
        _ => backoff(60, 900),
    }
}

struct Job<K: TileKind> {
    client: MapService,
    disk: Option<Arc<DiskCache>>,
    source: K,
    id: TileId,
    wanted: Arc<Mutex<HashSet<TileId>>>,
    permits: Arc<Semaphore>,
}

impl<K: TileKind> Job<K> {
    async fn run(self) -> Result<Arc<K::Data>, TileFailure> {
        let key = self.source.cache_key();
        let id = self.id;
        // Tiles that may not be kept are neither read from nor written to
        // the disk.
        let disk = self.disk.clone().filter(|_| self.source.cacheable());
        if let Some(disk) = disk.clone() {
            let key = key.clone();
            let source = self.source.clone();
            let cached =
                tokio::task::spawn_blocking(move || disk.get(&key, id).and_then(|bytes| source.decode(&bytes).ok()))
                    .await
                    .ok()
                    .flatten();
            if let Some(image) = cached {
                return Ok(Arc::new(image));
            }
        }
        let _permit = self.permits.acquire_owned().await.map_err(|_| TileFailure::Cancelled)?;
        if !self.wanted.lock().expect("wanted lock").contains(&id) {
            return Err(TileFailure::Cancelled);
        }
        let response = self
            .client
            .tile(&self.source.request(id), self.source.media_type())
            .await
            .map_err(|error| TileFailure::Failed { error })?;
        let source = self.source.clone();
        tokio::task::spawn_blocking(move || {
            let image = source.decode(&response.bytes).map_err(TileFailure::Undecodable)?;
            if let Some(disk) = disk
                && let Err(e) = disk.put(&key, id, &response.bytes, response.max_age)
            {
                tracing::warn!(target: "atlasterm::tiles", error = %e, "cannot write tile cache");
            }
            Ok(Arc::new(image))
        })
        .await
        .map_err(|e| TileFailure::Undecodable(e.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapbox(style: &str, hidpi: bool) -> TileSource {
        TileSource::new(ServiceKind::Mapbox, style, hidpi, "fr")
    }

    #[test]
    fn source_paths_and_keys() {
        let s = mapbox("mapbox/streets-v12", false);
        let id = TileId { z: 12, x: 2041, y: 1476 };
        assert_eq!(s.request(id).path, "/styles/v1/mapbox/streets-v12/tiles/512/12/2041/1476");
        assert_eq!((s.request(id).endpoint, s.request(id).query.len()), (TileEndpoint::Mapbox, 0));
        let v = VectorSource::streets();
        assert_eq!(
            v.request(TileId { z: 14, x: 8165, y: 5904 }).path,
            "/v4/mapbox.mapbox-streets-v8/14/8165/5904.vector.pbf"
        );
        assert_eq!(v.cache_key(), "mapbox.mapbox-streets-v8_mvt");
        assert!(v.decode(&[]).unwrap().layers.is_empty());
        assert_eq!(s.cache_key(), "mapbox_streets-v12_512");
        assert_eq!((s.tile_px(), s.max_zoom()), (512, 22));
        let hd = mapbox("mapbox/streets-v12", true);
        assert!(hd.request(TileId { z: 1, x: 0, y: 1 }).path.ends_with("/1/0/1@2x"));
        assert_eq!(hd.cache_key(), "mapbox_streets-v12_512@2x");
        assert_eq!(hd.tile_px(), 1024);
        assert!(mapbox("mapbox/satellite-v9", false).is_satellite());
        assert!(mapbox("mapbox/dark-v11", false).is_dark());
        assert!(s.cacheable() && v.cacheable());
    }

    #[test]
    fn here_tiles() {
        let id = TileId { z: 13, x: 4082, y: 2952 };
        let s = TileSource::new(ServiceKind::Here, "explore.day", false, "fr-FR");
        let r = s.request(id);
        assert_eq!((r.endpoint, r.path.as_str()), (TileEndpoint::HereRaster, "/v3/base/mc/13/4082/2952/png8"));
        assert_eq!(
            r.query,
            [("style", "explore.day".to_owned()), ("size", "512".to_owned()), ("lang", "fr".to_owned())]
        );
        assert_eq!((s.tile_px(), s.max_zoom(), s.cache_key().as_str()), (512, 20, "here_explore.day_512_fr"));
        // High density: the same 512 pixels, drawn twice as large.
        let hd = TileSource::new(ServiceKind::Here, "explore.night", true, "fr");
        assert!(hd.request(id).query.contains(&("scale", "2".to_owned())));
        assert_eq!((hd.tile_px(), hd.cache_key().as_str()), (512, "here_explore.night_512@2x_fr"));
        assert!(hd.is_dark() && hd.cacheable());
        // Satellite imagery: JPEG, never kept on disk.
        let sat = TileSource::new(ServiceKind::Here, "explore.satellite.day", false, "");
        assert!(sat.request(id).path.ends_with("/jpeg") && sat.is_satellite() && !sat.cacheable());
        assert!(!sat.request(id).query.iter().any(|(k, _)| *k == "lang"));
        let v = VectorSource::of(ServiceKind::Here);
        let r = v.request(id);
        assert_eq!(
            (r.endpoint, r.path.as_str()),
            (TileEndpoint::HereVector, "/v2/vectortiles/base/mc/13/4082/2952/omv")
        );
        assert_eq!((v.max_zoom(), v.cache_key().as_str()), (17, "here_omv"));
    }

    #[test]
    fn tomtom_tiles() {
        let id = TileId { z: 13, x: 4082, y: 2952 };
        let s = TileSource::new(ServiceKind::TomTom, "street-light", false, "fr_FR");
        let r = s.request(id);
        assert_eq!(r.endpoint, TileEndpoint::TomTom { version: 2 });
        assert_eq!(r.path, "/maps/orbis/display/raster/tile/13/4082/2952");
        assert_eq!(r.query, [("style", "street-light".to_owned()), ("tileSize", "256".to_owned())]);
        // The language travels in a header.
        assert_eq!(r.language.as_deref(), Some("fr-FR"));
        assert_eq!((s.tile_px(), s.max_zoom()), (256, 22));
        let hd = TileSource::new(ServiceKind::TomTom, "street-dark", true, "fr");
        assert!(hd.request(id).query.contains(&("tileSize", "512".to_owned())));
        assert_eq!((hd.tile_px(), hd.cache_key().as_str()), (512, "tomtom_street-dark_512@2x_fr"));
        // Satellite: its own endpoint, 256 pixels, to zoom 19.
        let sat = TileSource::new(ServiceKind::TomTom, "satellite", true, "fr");
        let r = sat.request(id);
        assert_eq!((r.path.as_str(), r.query.len()), ("/maps/orbis/display/satellite/tile/13/4082/2952", 0));
        assert_eq!((sat.tile_px(), sat.max_zoom()), (256, 19));
        let v = VectorSource::of(ServiceKind::TomTom);
        assert_eq!(v.request(id).path, "/maps/orbis/display/vector/tile/13/4082/2952");
        assert_eq!(v.cache_key(), "tomtom_orbis_mvt");
    }

    #[test]
    fn esri_tiles() {
        // Level, row, column: the row comes before the column.
        let id = TileId { z: 13, x: 4082, y: 2952 };
        let s = TileSource::new(ServiceKind::Esri, "arcgis/navigation", false, "fr-FR");
        let r = s.request(id);
        assert_eq!(r.endpoint, TileEndpoint::EsriStatic);
        assert_eq!(
            r.path,
            "/arcgis/rest/services/static-basemap-tiles-service/v1/arcgis/navigation/static/tile/13/2952/4082"
        );
        assert_eq!(r.query, [("language", "fr".to_owned())]);
        assert_eq!((s.tile_px(), s.max_zoom(), s.cache_key().as_str()), (512, 22, "esri_arcgis_navigation_512_fr"));
        // A language its tiles are not labelled in is not asked for, and
        // there are no denser tiles for high-density displays.
        let hd = TileSource::new(ServiceKind::Esri, "open/navigation-dark", true, "pt-BR");
        assert!(hd.request(id).query.is_empty());
        assert_eq!((hd.tile_px(), hd.is_dark(), hd.cacheable()), (512, true, true));
        assert_eq!(hd.cache_key(), "esri_open_navigation-dark_512");
        // Imagery: its own service, 256 pixels, to level 19.
        let sat = TileSource::new(ServiceKind::Esri, ESRI_IMAGERY, true, "fr");
        let r = sat.request(id);
        assert_eq!(r.endpoint, TileEndpoint::EsriImagery);
        assert_eq!(r.path, "/arcgis/rest/services/World_Imagery/MapServer/tile/13/2952/4082");
        assert_eq!((sat.tile_px(), sat.max_zoom(), sat.is_satellite()), (256, 19, true));
        let v = VectorSource::of(ServiceKind::Esri);
        let r = v.request(id);
        assert_eq!(r.endpoint, TileEndpoint::EsriVector);
        assert_eq!(r.path, "/arcgis/rest/services/World_Basemap_v2/VectorTileServer/tile/13/2952/4082.pbf");
        assert_eq!((v.max_zoom(), v.cache_key().as_str()), (16, "esri_world_basemap_v2"));
    }

    #[test]
    fn styles_per_service() {
        for service in ServiceKind::ALL {
            for style in style_presets(service) {
                assert!(validate_style(service, style).is_ok(), "{service} {style}");
            }
        }
        assert!(validate_style(ServiceKind::Mapbox, "mapbox").is_err());
        assert!(validate_style(ServiceKind::Mapbox, "a/b/c").is_err());
        assert!(validate_style(ServiceKind::Mapbox, "mapbox/streets?x=1").is_err());
        assert!(validate_style(ServiceKind::Mapbox, "../..").is_err());
        assert!(validate_style(ServiceKind::Here, "explore day").is_err());
        assert!(validate_style(ServiceKind::Here, "mapbox/streets-v12").is_err());
        assert!(validate_style(ServiceKind::TomTom, "").is_err());
        assert!(validate_style(ServiceKind::Esri, "navigation").is_err());
        assert!(validate_style(ServiceKind::Esri, "arcgis/imagery/labels").is_ok());
        assert!(validate_style(ServiceKind::Esri, "arcgis/../x").is_err());
        assert!(validate_style(ServiceKind::Esri, "mapbox/dark-v11").is_err());
    }

    #[test]
    fn retry_policy() {
        assert_eq!(retry_delay(&ApiError::RateLimited(30), 1), Duration::from_secs(30));
        // However long a service says to wait, the wait can be added to a time.
        assert_eq!(retry_delay(&ApiError::RateLimited(u64::MAX), 1), Duration::from_secs(3_600));
        assert_eq!(retry_delay(&ApiError::Timeout, 1), Duration::from_secs(2));
        assert_eq!(retry_delay(&ApiError::Timeout, 3), Duration::from_secs(8));
        assert_eq!(retry_delay(&ApiError::Timeout, 30), Duration::from_secs(120));
        assert_eq!(retry_delay(&ApiError::Unauthorized("x".into()), 1), Duration::from_secs(60));
        assert_eq!(retry_delay(&ApiError::NotFound("x".into()), 9), Duration::from_secs(900));
    }

    type Events = Arc<Mutex<Vec<TileLoaded<TileImage>>>>;

    fn manager() -> (TileManager<TileSource>, Events) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let notify: Notify<TileImage> = Arc::new(move |e| sink.lock().unwrap().push(e));
        (TileManager::new(None, None, mapbox("mapbox/streets-v12", false), notify), events)
    }

    fn tile() -> Arc<TileImage> {
        Arc::new(TileImage::from_rgb(2, vec![0; 12]))
    }

    #[test]
    fn stale_generations_are_ignored() {
        let (mut m, _) = manager();
        let id = TileId { z: 3, x: 1, y: 1 };
        m.set_source(mapbox("mapbox/dark-v11", false));
        assert!(!m.on_loaded(TileLoaded { generation: 0, id, result: Ok(tile()) }));
        assert!(m.get(id).is_none());
        assert!(m.on_loaded(TileLoaded { generation: 1, id, result: Ok(tile()) }));
        assert!(m.get(id).is_some());
        // Another service, even with the same source, starts afresh.
        m.set_service(None, mapbox("mapbox/dark-v11", false));
        assert!(m.get(id).is_none());
        assert!(!m.on_loaded(TileLoaded { generation: 1, id, result: Ok(tile()) }));
    }

    #[test]
    fn failures_are_reported_then_cleared() {
        let (mut m, _) = manager();
        let id = TileId { z: 3, x: 1, y: 1 };
        let failure = TileFailure::Failed { error: ApiError::Network("offline".into()) };
        assert!(m.on_loaded(TileLoaded { generation: 0, id, result: Err(failure) }));
        assert!(matches!(m.state(), NetworkState::Error(e) if e.contains("offline")));
        assert!(!m.on_loaded(TileLoaded { generation: 0, id, result: Err(TileFailure::Cancelled) }));
        m.on_loaded(TileLoaded { generation: 0, id, result: Ok(tile()) });
        assert_eq!(m.state(), NetworkState::Idle);
        let before = m.revision();
        m.on_loaded(TileLoaded { generation: 0, id: TileId { z: 3, x: 2, y: 1 }, result: Ok(tile()) });
        assert!(m.revision() > before);
    }

    #[test]
    fn without_client_nothing_is_fetched() {
        let (mut m, events) = manager();
        m.request(&[TileId { z: 1, x: 0, y: 0 }]);
        assert_eq!(m.state(), NetworkState::Idle);
        assert!(events.lock().unwrap().is_empty());
    }
}

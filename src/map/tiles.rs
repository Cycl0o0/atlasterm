// SPDX-License-Identifier: AGPL-3.0-only
//! Tile loading: memory cache, disk cache and concurrent downloads of
//! Mapbox raster tiles (Static Tiles API) and vector tiles (Vector Tiles API).
//!
//! Each tile is requested at most once at a time (deduplication), at most
//! [`MAX_CONCURRENT_DOWNLOADS`] downloads run in parallel, and queued
//! downloads for tiles that scrolled out of view are dropped before they
//! start. Failed tiles are retried with exponential back-off, honouring
//! Mapbox rate-limit hints.

use crate::api::mapbox::{ApiError, MapboxClient};
use crate::map::cache::DiskCache;
use crate::map::mvt::{self, VectorTile};
use crate::map::projection::TileId;
use crate::map::raster::TileImage;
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
    fn path(&self, id: TileId) -> String;
    /// Directory name in the disk cache.
    fn cache_key(&self) -> String;
    /// Media type prefix the server must answer with.
    fn media_type(&self) -> &'static str;
    fn decode(&self, bytes: &[u8]) -> Result<Self::Data, String>;
    fn size_of(data: &Self::Data) -> usize;
}

/// Which raster tiles to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileSource {
    /// Mapbox style, `owner/style_id`.
    pub style: String,
    /// Request `@2x` tiles (1024 px) for high-density terminal graphics.
    pub hidpi: bool,
}

impl TileSource {
    /// Size of the tile images in pixels. Mapbox 512-pixel tiles are used:
    /// they cover the same area as four 256-pixel tiles at the next zoom
    /// level, for a quarter of the requests.
    pub fn tile_px(&self) -> u32 {
        if self.hidpi { 1024 } else { 512 }
    }

    /// Satellite imagery has its own attribution requirement (© Maxar).
    pub fn is_satellite(&self) -> bool {
        self.style.contains("satellite")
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

    fn path(&self, id: TileId) -> String {
        format!("/styles/v1/{}/tiles/512/{}/{}/{}{}", self.style, id.z, id.x, id.y, if self.hidpi { "@2x" } else { "" })
    }

    fn cache_key(&self) -> String {
        format!("{}_512{}", file_safe(&self.style), if self.hidpi { "@2x" } else { "" })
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

/// Mapbox Streets vector tiles, used for text maps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorSource {
    pub tileset: &'static str,
}

/// Highest zoom level of the Mapbox Streets v8 tileset (deeper views reuse
/// zoom 16 tiles).
pub const VECTOR_MAX_ZOOM: u8 = 16;

impl VectorSource {
    pub fn streets() -> Self {
        VectorSource { tileset: "mapbox.mapbox-streets-v8" }
    }

    /// Layers text maps use; the rest of each tile is skipped.
    pub const LAYERS: [&'static str; 12] = [
        "water",
        "waterway",
        "landuse",
        "landuse_overlay",
        "building",
        "admin",
        "road",
        "poi_label",
        "place_label",
        "natural_label",
        "airport_label",
        "transit_stop_label",
    ];
}

impl TileKind for VectorSource {
    type Data = VectorTile;
    const MEMORY_BUDGET: usize = 96 * 1024 * 1024;

    fn path(&self, id: TileId) -> String {
        format!("/v4/{}/{}/{}/{}.vector.pbf", self.tileset, id.z, id.x, id.y)
    }

    fn cache_key(&self) -> String {
        format!("{}_mvt", file_safe(self.tileset))
    }

    fn media_type(&self) -> &'static str {
        "application/"
    }

    fn decode(&self, bytes: &[u8]) -> Result<VectorTile, String> {
        mvt::decode(bytes, &Self::LAYERS)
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
    client: Option<MapboxClient>,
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
    /// `client` is `None` when no usable token is available: nothing is
    /// fetched and the map shows its placeholder.
    pub fn new(client: Option<MapboxClient>, disk: Option<Arc<DiskCache>>, source: K, notify: Notify<K::Data>) -> Self {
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

    /// Switches style or resolution; everything in memory is discarded and
    /// late results of the previous source are ignored.
    pub fn set_source(&mut self, source: K) {
        if source == self.source {
            return;
        }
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
        ApiError::RateLimited(secs) => Duration::from_secs((*secs).max(1)),
        e if e.is_transient() => backoff(2, 120),
        _ => backoff(60, 900),
    }
}

struct Job<K: TileKind> {
    client: MapboxClient,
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
        if let Some(disk) = self.disk.clone() {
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
            .get_binary(&self.source.path(id), &[], self.source.media_type())
            .await
            .map_err(|error| TileFailure::Failed { error })?;
        let disk = self.disk.clone();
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

    #[test]
    fn source_paths_and_keys() {
        let s = TileSource { style: "mapbox/streets-v12".into(), hidpi: false };
        assert_eq!(s.path(TileId { z: 12, x: 2041, y: 1476 }), "/styles/v1/mapbox/streets-v12/tiles/512/12/2041/1476");
        let v = VectorSource::streets();
        assert_eq!(v.path(TileId { z: 14, x: 8165, y: 5904 }), "/v4/mapbox.mapbox-streets-v8/14/8165/5904.vector.pbf");
        assert_eq!(v.cache_key(), "mapbox.mapbox-streets-v8_mvt");
        assert!(v.decode(&[]).unwrap().layers.is_empty());
        assert_eq!(s.cache_key(), "mapbox_streets-v12_512");
        assert_eq!(s.tile_px(), 512);
        let hd = TileSource { hidpi: true, ..s };
        assert!(hd.path(TileId { z: 1, x: 0, y: 1 }).ends_with("/1/0/1@2x"));
        assert_eq!(hd.cache_key(), "mapbox_streets-v12_512@2x");
        assert_eq!(hd.tile_px(), 1024);
        assert!(TileSource { style: "mapbox/satellite-v9".into(), hidpi: false }.is_satellite());
        assert!(TileSource { style: "mapbox/dark-v11".into(), hidpi: false }.is_dark());
    }

    #[test]
    fn retry_policy() {
        assert_eq!(retry_delay(&ApiError::RateLimited(30), 1), Duration::from_secs(30));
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
        let source = TileSource { style: "mapbox/streets-v12".into(), hidpi: false };
        (TileManager::new(None, None, source, notify), events)
    }

    fn tile() -> Arc<TileImage> {
        Arc::new(TileImage::from_rgb(2, vec![0; 12]))
    }

    #[test]
    fn stale_generations_are_ignored() {
        let (mut m, _) = manager();
        let id = TileId { z: 3, x: 1, y: 1 };
        m.set_source(TileSource { style: "mapbox/dark-v11".into(), hidpi: false });
        assert!(!m.on_loaded(TileLoaded { generation: 0, id, result: Ok(tile()) }));
        assert!(m.get(id).is_none());
        assert!(m.on_loaded(TileLoaded { generation: 1, id, result: Ok(tile()) }));
        assert!(m.get(id).is_some());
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

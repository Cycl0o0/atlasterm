// SPDX-License-Identifier: AGPL-3.0-only
//! Persistent tile cache.
//!
//! Each tile is one file, `<root>/<source>/<z>/<x>/<y>.tile`, holding a small
//! header (fetch time and lifetime) followed by the tile's bytes exactly as
//! the map service sent them. Lifetimes honour the `Cache-Control: max-age`
//! of the response (12 hours for Mapbox's tiles, 24 for HERE's and
//! TomTom's) and the configured maximum, so tiles are never kept longer
//! than the service allows; a tile whose response gives no lifetime is not
//! kept. Total size is bounded: the least recently fetched tiles are
//! removed first.

use crate::map::projection::TileId;
use crate::storage::write_atomic;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAGIC: &[u8; 4] = b"ATLT";
const VERSION: u8 = 1;
const HEADER_LEN: usize = 4 + 1 + 8 + 4;
const EXTENSION: &str = "tile";

/// Statistics from a cache scan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub files: u64,
    pub bytes: u64,
    pub removed: u64,
}

#[derive(Debug)]
pub struct DiskCache {
    root: PathBuf,
    max_bytes: u64,
    max_age: Duration,
    used: AtomicU64,
    evicting: Mutex<()>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl DiskCache {
    pub fn new(root: PathBuf, max_bytes: u64, max_age: Duration) -> DiskCache {
        DiskCache { root, max_bytes, max_age, used: AtomicU64::new(0), evicting: Mutex::new(()) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Bytes used, as of the last scan plus later writes.
    pub fn used_bytes(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    /// Path of a tile. `source` must be a filesystem-safe identifier.
    pub fn path_for(&self, source: &str, id: TileId) -> PathBuf {
        self.root.join(source).join(id.z.to_string()).join(id.x.to_string()).join(format!("{}.{EXTENSION}", id.y))
    }

    /// Returns the cached bytes if present and fresh. Expired or corrupt
    /// entries are deleted.
    pub fn get(&self, source: &str, id: TileId) -> Option<Vec<u8>> {
        let path = self.path_for(source, id);
        let data = fs::read(&path).ok()?;
        match parse_entry(&data, now_secs()) {
            Entry::Fresh(start) => Some(data[start..].to_vec()),
            Entry::Expired | Entry::Corrupt => {
                if fs::remove_file(&path).is_ok() {
                    self.used.fetch_sub((data.len() as u64).min(self.used_bytes()), Ordering::Relaxed);
                }
                None
            }
        }
    }

    /// Stores a tile for as long as its response allows (`server_max_age`,
    /// from the cache headers) and no longer than the configured maximum.
    /// A response that says nothing about caching is not kept: the map
    /// services allow what their headers allow.
    pub fn put(&self, source: &str, id: TileId, bytes: &[u8], server_max_age: Option<u64>) -> io::Result<()> {
        let lifetime = server_max_age.unwrap_or(0).min(self.max_age.as_secs());
        if lifetime == 0 {
            return Ok(());
        }
        let mut data = Vec::with_capacity(HEADER_LEN + bytes.len());
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.extend_from_slice(&now_secs().to_le_bytes());
        data.extend_from_slice(&(lifetime.min(u32::MAX as u64) as u32).to_le_bytes());
        data.extend_from_slice(bytes);
        write_atomic(&self.path_for(source, id), &data)?;
        let used = self.used.fetch_add(data.len() as u64, Ordering::Relaxed) + data.len() as u64;
        if used > self.max_bytes {
            self.scan_and_evict()?;
        }
        Ok(())
    }

    /// Walks the cache: deletes expired, corrupt and leftover temporary
    /// files, then the oldest tiles until usage is under 90 % of the limit.
    pub fn scan_and_evict(&self) -> io::Result<CacheStats> {
        let Ok(_guard) = self.evicting.try_lock() else {
            return Ok(CacheStats::default());
        };
        let now = now_secs();
        let mut entries: Vec<(u64, u64, PathBuf)> = Vec::new();
        let mut stats = CacheStats::default();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(read) = fs::read_dir(&dir) else { continue };
            for entry in read.flatten() {
                let path = entry.path();
                let Ok(meta) = entry.metadata() else { continue };
                if meta.is_dir() {
                    stack.push(path);
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".tmp") {
                    // Leftover of an interrupted write.
                    if fs::remove_file(&path).is_ok() {
                        stats.removed += 1;
                    }
                    continue;
                }
                if !name.ends_with(EXTENSION) {
                    continue;
                }
                let mut header = [0u8; HEADER_LEN];
                let valid = fs::File::open(&path)
                    .and_then(|mut f| io::Read::read_exact(&mut f, &mut header))
                    .ok()
                    .map(|_| parse_header(&header));
                match valid {
                    Some(Some((fetched, lifetime))) if fetched + lifetime > now => {
                        entries.push((fetched, meta.len(), path));
                    }
                    _ => {
                        if fs::remove_file(&path).is_ok() {
                            stats.removed += 1;
                        }
                    }
                }
            }
        }
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        if total > self.max_bytes {
            entries.sort_by_key(|e| e.0);
            let target = self.max_bytes / 10 * 9;
            let mut kept = Vec::with_capacity(entries.len());
            for (fetched, len, path) in entries {
                if total > target && fs::remove_file(&path).is_ok() {
                    total -= len;
                    stats.removed += 1;
                } else {
                    kept.push((fetched, len, path));
                }
            }
            entries = kept;
        }
        stats.files = entries.len() as u64;
        stats.bytes = total;
        self.used.store(total, Ordering::Relaxed);
        Ok(stats)
    }

    /// Deletes every cached tile.
    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.root) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        self.used.store(0, Ordering::Relaxed);
        Ok(())
    }
}

enum Entry {
    Fresh(usize),
    Expired,
    Corrupt,
}

fn parse_header(data: &[u8]) -> Option<(u64, u64)> {
    if data.len() < HEADER_LEN || &data[..4] != MAGIC || data[4] != VERSION {
        return None;
    }
    let fetched = u64::from_le_bytes(data[5..13].try_into().ok()?);
    let lifetime = u32::from_le_bytes(data[13..17].try_into().ok()?) as u64;
    Some((fetched, lifetime))
}

fn parse_entry(data: &[u8], now: u64) -> Entry {
    match parse_header(data) {
        None => Entry::Corrupt,
        Some(_) if data.len() == HEADER_LEN => Entry::Corrupt,
        // A fetch time in the future means the clock moved: do not trust it.
        Some((fetched, _)) if fetched > now + 300 => Entry::Expired,
        Some((fetched, lifetime)) if fetched + lifetime > now => Entry::Fresh(HEADER_LEN),
        Some(_) => Entry::Expired,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: TileId = TileId { z: 12, x: 2041, y: 1476 };

    fn cache(dir: &Path, max_bytes: u64) -> DiskCache {
        DiskCache::new(dir.join("tiles"), max_bytes, Duration::from_secs(3_600))
    }

    #[test]
    fn stores_and_returns_tiles() {
        let dir = tempfile::tempdir().unwrap();
        let c = cache(dir.path(), 1 << 20);
        assert!(c.get("style", ID).is_none());
        c.put("style", ID, b"png-bytes", Some(43_200)).unwrap();
        assert_eq!(c.get("style", ID).unwrap(), b"png-bytes");
        assert!(c.get("other-style", ID).is_none());
        assert!(c.path_for("style", ID).ends_with("style/12/2041/1476.tile"));
    }

    #[test]
    fn honours_lifetimes() {
        let dir = tempfile::tempdir().unwrap();
        let c = cache(dir.path(), 1 << 20);
        // A response forbidding caching, or silent about it, is not stored.
        c.put("s", ID, b"x", Some(0)).unwrap();
        c.put("s", ID, b"x", None).unwrap();
        assert!(!c.path_for("s", ID).exists());
        // Expired entries are removed on access.
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.push(VERSION);
        data.extend_from_slice(&(now_secs() - 100).to_le_bytes());
        data.extend_from_slice(&50u32.to_le_bytes());
        data.extend_from_slice(b"old");
        let path = c.path_for("s", ID);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &data).unwrap();
        assert!(c.get("s", ID).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn server_lifetime_is_capped_by_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let c = DiskCache::new(dir.path().to_path_buf(), 1 << 20, Duration::from_secs(60));
        c.put("s", ID, b"x", Some(43_200)).unwrap();
        let data = fs::read(c.path_for("s", ID)).unwrap();
        assert_eq!(parse_header(&data).unwrap().1, 60);
    }

    #[test]
    fn corrupt_entries_are_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let c = cache(dir.path(), 1 << 20);
        let path = c.path_for("s", ID);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"garbage").unwrap();
        assert!(c.get("s", ID).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn evicts_oldest_when_over_limit() {
        let dir = tempfile::tempdir().unwrap();
        let c = cache(dir.path(), 1_000);
        for i in 0..20u32 {
            c.put("s", TileId { z: 5, x: i, y: 0 }, &[0u8; 100], Some(3_600)).unwrap();
        }
        let stats = c.scan_and_evict().unwrap();
        assert!(stats.bytes <= 1_000, "{stats:?}");
        assert!(stats.files < 20);
        assert_eq!(c.used_bytes(), stats.bytes);
        // Temporary leftovers are cleaned up too.
        let tmp = c.root().join("s").join(".x.tmp");
        fs::write(&tmp, b"partial").unwrap();
        c.scan_and_evict().unwrap();
        assert!(!tmp.exists());
        c.clear().unwrap();
        assert_eq!(c.scan_and_evict().unwrap().files, 0);
    }
}

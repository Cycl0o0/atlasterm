// SPDX-License-Identifier: AGPL-3.0-only
//! Persistent user data: atomic file writes and saved favorite places.

use crate::utils::LatLon;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Writes `bytes` to `path` atomically: the data goes to a fresh, exclusively
/// created file in the same directory which then replaces the target. On Unix
/// the file is readable by the owner only, since it may contain locations.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?
        .to_string_lossy()
        .into_owned();
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = dir.join(format!(".{file_name}.{}.{nanos}.tmp", std::process::id()));

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: io::Error },
    #[error("{path} is not a valid favorites file: {message}")]
    Corrupt { path: PathBuf, message: String },
    #[error("cannot save {path}: {source}")]
    Write { path: PathBuf, source: io::Error },
    #[error("there is no favorite number {0}")]
    NoSuchFavorite(usize),
    #[error("a favorite needs a non-empty name")]
    EmptyName,
}

/// A place saved by the user. Only the user-chosen name and the coordinates
/// are stored; addresses are looked up again when needed, because the map
/// services' geocoding results may not be retained.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Favorite {
    pub name: String,
    pub position: LatLon,
    /// Creation time, seconds since the Unix epoch.
    pub created: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct FavoritesFile {
    version: u32,
    favorites: Vec<Favorite>,
}

const FAVORITES_VERSION: u32 = 1;

/// Favorites kept in a JSON file.
#[derive(Debug)]
pub struct FavoritesStore {
    path: PathBuf,
    items: Vec<Favorite>,
}

impl FavoritesStore {
    /// Loads favorites; a missing file means no favorites yet.
    pub fn load(path: PathBuf) -> Result<Self, StorageError> {
        let items = match fs::read_to_string(&path) {
            Ok(text) => {
                let file: FavoritesFile = serde_json::from_str(&text)
                    .map_err(|e| StorageError::Corrupt { path: path.clone(), message: e.to_string() })?;
                if file.version != FAVORITES_VERSION {
                    return Err(StorageError::Corrupt {
                        path,
                        message: format!("unsupported version {}", file.version),
                    });
                }
                file.favorites
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(source) => return Err(StorageError::Read { path, source }),
        };
        Ok(Self { path, items })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn items(&self) -> &[Favorite] {
        &self.items
    }

    pub fn add(&mut self, name: &str, position: LatLon) -> Result<(), StorageError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StorageError::EmptyName);
        }
        let created = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        self.items.push(Favorite { name: name.to_owned(), position, created });
        self.save().inspect_err(|_| {
            self.items.pop();
        })
    }

    pub fn remove(&mut self, index: usize) -> Result<Favorite, StorageError> {
        if index >= self.items.len() {
            return Err(StorageError::NoSuchFavorite(index + 1));
        }
        let removed = self.items.remove(index);
        if let Err(e) = self.save() {
            self.items.insert(index, removed);
            return Err(e);
        }
        Ok(removed)
    }

    pub fn rename(&mut self, index: usize, name: &str) -> Result<(), StorageError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StorageError::EmptyName);
        }
        let item = self.items.get_mut(index).ok_or(StorageError::NoSuchFavorite(index + 1))?;
        let previous = std::mem::replace(&mut item.name, name.to_owned());
        self.save().inspect_err(|_| self.items[index].name = previous)
    }

    fn save(&self) -> Result<(), StorageError> {
        let file = FavoritesFile { version: FAVORITES_VERSION, favorites: self.items.clone() };
        let json = serde_json::to_vec_pretty(&file).expect("favorites serialize to JSON");
        write_atomic(&self.path, &json).map_err(|source| StorageError::Write { path: self.path.clone(), source })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point() -> LatLon {
        LatLon { lat: 44.8378, lon: -0.5792 }
    }

    #[test]
    fn favorites_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join("favorites.json");
        let mut store = FavoritesStore::load(path.clone()).unwrap();
        assert!(store.items().is_empty());
        store.add("  Home ", point()).unwrap();
        store.add("Work", LatLon { lat: 1.0, lon: 2.0 }).unwrap();
        store.rename(1, "Office").unwrap();

        let mut reloaded = FavoritesStore::load(path.clone()).unwrap();
        assert_eq!(reloaded.items().len(), 2);
        assert_eq!(reloaded.items()[0].name, "Home");
        assert_eq!(reloaded.items()[0].position, point());
        assert_eq!(reloaded.items()[1].name, "Office");

        let removed = reloaded.remove(0).unwrap();
        assert_eq!(removed.name, "Home");
        assert_eq!(FavoritesStore::load(path).unwrap().items().len(), 1);
    }

    #[test]
    fn rejects_bad_input() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = FavoritesStore::load(dir.path().join("f.json")).unwrap();
        assert!(matches!(store.add("   ", point()), Err(StorageError::EmptyName)));
        assert!(matches!(store.remove(3), Err(StorageError::NoSuchFavorite(4))));
        assert!(matches!(store.rename(0, "x"), Err(StorageError::NoSuchFavorite(1))));
    }

    #[test]
    fn corrupt_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.json");
        fs::write(&path, "{ not json").unwrap();
        assert!(matches!(FavoritesStore::load(path), Err(StorageError::Corrupt { .. })));
    }

    #[test]
    fn atomic_write_replaces_content_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Certificate authorities on Android.
//!
//! Elsewhere TLS certificates are checked by the operating system's verifier
//! (`rustls-platform-verifier`). On Android that verifier works through the
//! Java runtime, which a terminal program such as AtlasTerm in Termux does not
//! have. AtlasTerm therefore reads the system's certificate authorities from
//! disk: the updatable store of Android 14 and later, the store in the system
//! image, or, failing both, the bundle of Termux's `ca-certificates` package.
//! `SSL_CERT_FILE` overrides them all.

use reqwest::Certificate;
use std::path::{Path, PathBuf};

/// System stores, newest first: the Conscrypt module's (updated through
/// Google Play system updates since Android 14), then the system image's.
#[cfg(target_os = "android")]
const SYSTEM_STORES: [&str; 2] = ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"];

/// Where the certificates are looked for.
pub struct Sources {
    /// `SSL_CERT_FILE`, if set.
    pub file: Option<PathBuf>,
    /// Directories with one certificate per file.
    pub stores: Vec<PathBuf>,
    /// A PEM bundle used when no store has any certificate.
    pub bundle: PathBuf,
}

impl Sources {
    #[cfg(target_os = "android")]
    pub fn android() -> Sources {
        let prefix = std::env::var_os("PREFIX")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/data/data/com.termux/files/usr"));
        Sources {
            file: std::env::var_os("SSL_CERT_FILE").map(PathBuf::from),
            stores: SYSTEM_STORES.iter().map(PathBuf::from).collect(),
            bundle: prefix.join("etc/tls/cert.pem"),
        }
    }
}

/// Certificates of a PEM file; files may hold several, and text around them
/// (Android's store adds a description after each certificate).
fn read_pem(path: &Path) -> Vec<Certificate> {
    std::fs::read(path).ok().and_then(|bytes| Certificate::from_pem_bundle(&bytes).ok()).unwrap_or_default()
}

fn read_store(dir: &Path) -> Vec<Certificate> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    paths.sort();
    paths.iter().flat_map(|p| read_pem(p)).collect()
}

/// The certificate authorities to trust, and where they come from.
pub fn load(sources: &Sources) -> Result<(Vec<Certificate>, PathBuf), String> {
    if let Some(file) = &sources.file {
        let certs = read_pem(file);
        return if certs.is_empty() {
            Err(format!("SSL_CERT_FILE ({}) holds no certificate", file.display()))
        } else {
            Ok((certs, file.clone()))
        };
    }
    for store in &sources.stores {
        let certs = read_store(store);
        if !certs.is_empty() {
            return Ok((certs, store.clone()));
        }
    }
    let certs = read_pem(&sources.bundle);
    if certs.is_empty() {
        let looked: Vec<String> =
            sources.stores.iter().chain([&sources.bundle]).map(|p| p.display().to_string()).collect();
        Err(format!(
            "no certificate authorities found (looked in {}); set SSL_CERT_FILE to a PEM bundle",
            looked.join(", ")
        ))
    } else {
        Ok((certs, sources.bundle.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = include_str!("../../../tests/fixtures/isrg-root-x1.pem");

    #[test]
    fn reads_stores_bundles_and_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let (newer, older, bundle) = (dir.path().join("apex"), dir.path().join("system"), dir.path().join("cert.pem"));
        std::fs::create_dir_all(&older).unwrap();
        // Android's files: the certificate followed by a description.
        std::fs::write(older.join("4042bcee.0"), format!("{ROOT}Certificate:\n    Data:\n        Version: 3 (0x2)\n"))
            .unwrap();
        std::fs::write(older.join("readme"), "not a certificate").unwrap();
        let sources = Sources { file: None, stores: vec![newer.clone(), older.clone()], bundle: bundle.clone() };

        // The first store with certificates wins; a missing one is skipped.
        let (certs, from) = load(&sources).unwrap();
        assert_eq!((certs.len(), from), (1, older.clone()));

        // Without stores: the bundle, which may hold several certificates.
        std::fs::remove_dir_all(&older).unwrap();
        assert!(load(&sources).unwrap_err().contains("SSL_CERT_FILE"));
        std::fs::write(&bundle, format!("{ROOT}{ROOT}")).unwrap();
        let (certs, from) = load(&sources).unwrap();
        assert_eq!((certs.len(), from), (2, bundle.clone()));

        // SSL_CERT_FILE replaces everything, and must hold certificates.
        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "").unwrap();
        let overridden = Sources { file: Some(empty), ..sources };
        assert!(load(&overridden).unwrap_err().contains("holds no certificate"));
    }
}

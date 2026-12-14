// SPDX-License-Identifier: AGPL-3.0-only
//! Persistent configuration (`config.toml`).

pub mod paths;

use crate::geolocation::ProviderChoice;
use crate::map::caps::{ColorChoice, RendererChoice};
use crate::routing::TravelMode;
use crate::storage;
use crate::utils::LatLon;
use crate::utils::format::Units;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Mapbox styles offered in the settings view. Any `owner/style_id` of a
/// classic style that supports raster tiles can also be configured.
pub const STYLE_PRESETS: &[&str] = &[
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
];

pub const MIN_ZOOM: f64 = 0.0;
pub const MAX_ZOOM: f64 = 22.0;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("configuration file {path} not found")]
    NotFound { path: PathBuf },
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("invalid configuration in {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("invalid configuration: {0}")]
    Invalid(String),
    #[error("cannot write {path}: {source}")]
    Write { path: PathBuf, source: std::io::Error },
    #[error(
        "no Mapbox token file found (looked in: {searched}).\n\
         Create a file named `mapbox.api` containing your public token (pk.…), \
         or set `mapbox.token_file` in the configuration, or pass --token-file."
    )]
    TokenFileMissing { searched: String },
    #[error("cannot determine a home directory for the configuration")]
    NoHome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub mapbox: MapboxConfig,
    pub map: MapConfig,
    pub cache: CacheConfig,
    pub geolocation: GeolocationConfig,
    pub routing: RoutingConfig,
    pub transit: TransitConfig,
    pub navigation: NavigationConfig,
    pub network: NetworkConfig,
    pub ui: UiConfig,
    pub logging: LoggingConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MapboxConfig {
    /// File containing the access token. Relative paths are resolved against
    /// the directory of the configuration file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_file: Option<PathBuf>,
    /// Language of place names and instructions returned by Mapbox (IETF tag).
    pub language: String,
}

impl Default for MapboxConfig {
    fn default() -> Self {
        Self { token_file: None, language: "en".to_owned() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MapConfig {
    /// Mapbox style as `owner/style_id`, for maps drawn with characters
    /// (half blocks).
    pub style: String,
    /// Mapbox style for maps drawn with terminal graphics (kitty, iTerm2,
    /// Sixel), at full resolution.
    pub graphics_style: String,
    /// Initial zoom level (web map convention, 256-pixel tiles).
    pub default_zoom: f64,
    /// Initial map center as "lat,lon". When unset the map centers on the
    /// first position fix.
    #[serde(with = "opt_latlon", skip_serializing_if = "Option::is_none")]
    pub default_location: Option<LatLon>,
    pub renderer: RendererChoice,
    pub color: ColorChoice,
}

impl Default for MapConfig {
    fn default() -> Self {
        Self {
            style: STYLE_PRESETS[0].to_owned(),
            graphics_style: "mapbox/standard".to_owned(),
            default_zoom: 14.0,
            default_location: None,
            renderer: RendererChoice::Auto,
            color: ColorChoice::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheConfig {
    /// Tile cache directory. Defaults to the platform cache directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<PathBuf>,
    /// Maximum disk usage of the tile cache in megabytes.
    pub max_size_mb: u64,
    /// Upper bound for keeping a tile. Mapbox's own cache headers (currently
    /// 12 hours) are always honoured, so a larger value has no effect.
    pub max_age_hours: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self { directory: None, max_size_mb: 512, max_age_hours: 12 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeolocationConfig {
    pub provider: ProviderChoice,
    /// Use the approximate IP-based position when no other provider works.
    pub ip_fallback: bool,
    /// Ichnaea-compatible geolocation endpoint used for IP positioning.
    pub ip_endpoint: String,
    pub gpsd_host: String,
    pub gpsd_port: u16,
    /// Serial device of an NMEA 0183 receiver, e.g. /dev/ttyUSB0 or COM3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nmea_device: Option<String>,
    pub nmea_baud: u32,
    /// Position used by the "manual" provider, as "lat,lon".
    #[serde(with = "opt_latlon", skip_serializing_if = "Option::is_none")]
    pub manual_location: Option<LatLon>,
    /// Look up the street address of the current position (with the Mapbox
    /// Geocoding API) while the position is precise.
    pub lookup_address: bool,
}

impl Default for GeolocationConfig {
    fn default() -> Self {
        Self {
            provider: ProviderChoice::Auto,
            ip_fallback: true,
            ip_endpoint: "https://api.beacondb.net/v1/geolocate".to_owned(),
            gpsd_host: "127.0.0.1".to_owned(),
            gpsd_port: 2947,
            nmea_device: None,
            nmea_baud: 9600,
            manual_location: None,
            lookup_address: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoutingConfig {
    pub profile: TravelMode,
    /// Ask for alternative routes when the profile supports them.
    pub alternatives: bool,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self { profile: TravelMode::Driving, alternatives: true }
    }
}

/// Public transport through Transitous.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TransitConfig {
    /// Use Transitous for public transport routes and departures.
    pub enabled: bool,
    /// MOTIS 2 API endpoint.
    pub endpoint: String,
}

impl TransitConfig {
    /// The Transitous client, when public transport is enabled.
    pub fn client(&self, timeout: std::time::Duration) -> Option<crate::api::transitous::TransitClient> {
        if !self.enabled {
            return None;
        }
        crate::api::transitous::TransitClient::new(timeout, &self.endpoint)
            .inspect_err(|e| tracing::warn!(error = %e, "Transitous client unavailable"))
            .ok()
    }
}

impl Default for TransitConfig {
    fn default() -> Self {
        Self { enabled: true, endpoint: crate::api::transitous::TRANSITOUS_BASE_URL.to_owned() }
    }
}

/// Turn-by-turn guidance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationConfig {
    /// Speak instructions (termux-tts-speak, say, spd-say or espeak, or
    /// Windows speech).
    pub voice: bool,
    /// Show the next instruction as a system notification (Termux:API,
    /// notify-send or macOS notifications).
    pub notifications: bool,
}

impl Default for NavigationConfig {
    fn default() -> Self {
        Self { voice: false, notifications: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkConfig {
    /// Timeout for each HTTP request, in seconds.
    pub timeout_secs: u64,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self { timeout_secs: 15 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub units: Units,
    /// Capture the mouse (click to select, drag to pan, wheel to zoom).
    pub mouse: bool,
    /// Kind of link copied with `k`: openstreetmap, google, apple or geo.
    pub share_link: crate::links::LinkFormat,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self { units: Units::Metric, mouse: true, share_link: crate::links::LinkFormat::Openstreetmap }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    /// `error`, `warn`, `info`, `debug`, `trace`, or per-target directives
    /// such as `atlasterm=debug,reqwest=warn`.
    pub level: String,
    /// Log file. Defaults to the platform state directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self { level: "info".to_owned(), file: None }
    }
}

/// Serde helper storing an optional coordinate as a `"lat,lon"` string.
mod opt_latlon {
    use crate::utils::LatLon;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<LatLon>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(p) => s.serialize_str(&p.to_string()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<LatLon>, D::Error> {
        let raw = Option::<String>::deserialize(d)?;
        match raw.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(text) => text.parse().map(Some).map_err(serde::de::Error::custom),
        }
    }
}

impl Config {
    /// Path of the default configuration file.
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        paths::config_dir().map(|d| d.join("config.toml")).ok_or(ConfigError::NoHome)
    }

    /// Loads the configuration. An explicitly requested file must exist; a
    /// missing default file simply yields the defaults.
    pub fn load(explicit: Option<&Path>) -> Result<(Config, PathBuf), ConfigError> {
        let path = match explicit {
            Some(p) => p.to_path_buf(),
            None => Self::default_path()?,
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let config =
                    Self::from_toml(&text).map_err(|message| ConfigError::Parse { path: path.clone(), message })?;
                Ok((config, path))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if explicit.is_some() {
                    Err(ConfigError::NotFound { path })
                } else {
                    Ok((Config::default(), path))
                }
            }
            Err(source) => Err(ConfigError::Read { path, source }),
        }
    }

    /// Parses and validates TOML text.
    pub fn from_toml(text: &str) -> Result<Config, String> {
        let config: Config = toml::from_str(text).map_err(|e| e.to_string().trim_end().to_owned())?;
        config.validate().map_err(|e| e.to_string())?;
        Ok(config)
    }

    /// Checks value ranges that serde cannot express.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |m: String| Err(ConfigError::Invalid(m));
        if !(MIN_ZOOM..=MAX_ZOOM).contains(&self.map.default_zoom) {
            return invalid(format!(
                "map.default_zoom must be between {MIN_ZOOM} and {MAX_ZOOM}, got {}",
                self.map.default_zoom
            ));
        }
        validate_style(&self.map.style).map_err(ConfigError::Invalid)?;
        validate_style(&self.map.graphics_style)
            .map_err(|e| ConfigError::Invalid(e.replace("map.style", "map.graphics_style")))?;
        if self.cache.max_size_mb == 0 {
            return invalid("cache.max_size_mb must be greater than 0".into());
        }
        if self.network.timeout_secs == 0 || self.network.timeout_secs > 300 {
            return invalid("network.timeout_secs must be between 1 and 300".into());
        }
        if self.geolocation.gpsd_port == 0 {
            return invalid("geolocation.gpsd_port must not be 0".into());
        }
        if self.geolocation.nmea_baud == 0 {
            return invalid("geolocation.nmea_baud must be greater than 0".into());
        }
        if !self.geolocation.ip_endpoint.starts_with("https://") {
            return invalid("geolocation.ip_endpoint must be an https:// URL".into());
        }
        if self.mapbox.language.trim().is_empty() {
            return invalid("mapbox.language must not be empty".into());
        }
        if crate::api::mapbox::check_base_url(self.transit.endpoint.trim_end_matches('/')).is_err() {
            return invalid("transit.endpoint must be an https:// URL".into());
        }
        Ok(())
    }

    /// Writes the configuration atomically.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let body = toml::to_string_pretty(self).map_err(|e| ConfigError::Invalid(e.to_string()))?;
        let text = format!(
            "# AtlasTerm configuration. Edited by the Settings view; comments are not preserved.\n\
             # See the configuration guide in the README for every option.\n\n{body}"
        );
        storage::write_atomic(path, text.as_bytes())
            .map_err(|source| ConfigError::Write { path: path.to_path_buf(), source })
    }

    /// Finds the Mapbox token file. Order: command line, `mapbox.token_file`
    /// (relative to the configuration file), `./mapbox.api`, then
    /// `mapbox.api` next to the configuration file.
    pub fn resolve_token_file(&self, cli: Option<&Path>, config_path: &Path) -> Result<PathBuf, ConfigError> {
        let config_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
        let mut candidates = Vec::new();
        if let Some(p) = cli {
            // An explicit request must not silently fall back to another file.
            if p.is_file() {
                return Ok(p.to_path_buf());
            }
            return Err(ConfigError::TokenFileMissing { searched: p.display().to_string() });
        }
        if let Some(p) = &self.mapbox.token_file {
            let p = if p.is_relative() { config_dir.join(p) } else { p.clone() };
            if p.is_file() {
                return Ok(p);
            }
            return Err(ConfigError::TokenFileMissing { searched: p.display().to_string() });
        }
        candidates.push(PathBuf::from("mapbox.api"));
        candidates.push(config_dir.join("mapbox.api"));
        for c in &candidates {
            if c.is_file() {
                return Ok(c.clone());
            }
        }
        Err(ConfigError::TokenFileMissing {
            searched: candidates.iter().map(|c| c.display().to_string()).collect::<Vec<_>>().join(", "),
        })
    }
}

/// A style must look like `owner/style_id` using URL-safe characters.
pub fn validate_style(style: &str) -> Result<(), String> {
    let mut parts = style.split('/');
    let (Some(owner), Some(id), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(format!("map.style must be \"owner/style_id\", got {style:?}"));
    };
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok(owner) && ok(id) { Ok(()) } else { Err(format!("map.style contains invalid characters: {style:?}")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_style_defaults_and_validation() {
        let c = Config::default();
        assert_eq!((c.map.style.as_str(), c.map.graphics_style.as_str()), ("mapbox/streets-v12", "mapbox/standard"));
        let mut bad = Config::default();
        bad.map.graphics_style = "standard".into();
        let err = bad.validate().unwrap_err().to_string();
        assert!(err.contains("map.graphics_style"), "{err}");
        assert!(STYLE_PRESETS.contains(&"mapbox/standard") && STYLE_PRESETS.contains(&"mapbox/standard-satellite"));
    }

    #[test]
    fn defaults_are_valid_and_round_trip() {
        let config = Config::default();
        config.validate().unwrap();
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), config);
    }

    #[test]
    fn partial_file_uses_defaults() {
        let config = Config::from_toml(
            r#"
            [map]
            style = "mapbox/dark-v11"
            default_location = "44.8378,-0.5792"
            renderer = "halfblock"
            color = "256"

            [geolocation]
            provider = "gpsd"
            gpsd_port = 3000
            "#,
        )
        .unwrap();
        assert_eq!(config.map.style, "mapbox/dark-v11");
        assert_eq!(config.map.default_location, Some(LatLon { lat: 44.8378, lon: -0.5792 }));
        assert_eq!(config.map.renderer, RendererChoice::Halfblock);
        assert_eq!(config.map.color, ColorChoice::Ansi256);
        assert_eq!(config.geolocation.provider, ProviderChoice::Gpsd);
        assert_eq!(config.geolocation.gpsd_port, 3000);
        assert_eq!(config.geolocation.gpsd_host, "127.0.0.1");
        assert_eq!(config.network.timeout_secs, 15);
    }

    #[test]
    fn rejects_unknown_keys_and_bad_values() {
        assert!(Config::from_toml("[map]\nzom = 3").unwrap_err().contains("zom"));
        assert!(Config::from_toml("[map]\ndefault_zoom = 40").unwrap_err().contains("default_zoom"));
        assert!(Config::from_toml("[map]\nstyle = \"streets\"").unwrap_err().contains("owner/style_id"));
        assert!(Config::from_toml("[map]\ndefault_location = \"95,0\"").is_err());
        assert!(Config::from_toml("[network]\ntimeout_secs = 0").is_err());
        assert!(Config::from_toml("[geolocation]\nip_endpoint = \"http://x\"").is_err());
        assert!(Config::from_toml("[geolocation]\nprovider = \"carrier-pigeon\"").is_err());
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let mut config = Config::default();
        config.map.style = "mapbox/outdoors-v12".into();
        config.geolocation.manual_location = Some(LatLon { lat: 1.5, lon: 2.5 });
        config.save(&path).unwrap();
        let (loaded, loaded_path) = Config::load(Some(&path)).unwrap();
        assert_eq!(loaded, config);
        assert_eq!(loaded_path, path);
    }

    #[test]
    fn explicit_missing_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.toml");
        assert!(matches!(Config::load(Some(&path)), Err(ConfigError::NotFound { .. })));
    }

    #[test]
    fn token_file_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let token = dir.path().join("tokens").join("my.api");
        std::fs::create_dir_all(token.parent().unwrap()).unwrap();
        std::fs::write(&token, "pk.x.y").unwrap();

        let mut config = Config::default();
        config.mapbox.token_file = Some(PathBuf::from("tokens/my.api"));
        assert_eq!(config.resolve_token_file(None, &config_path).unwrap(), token);

        // An explicit CLI path wins, and a missing one is reported as such.
        let missing = dir.path().join("nope.api");
        let err = config.resolve_token_file(Some(&missing), &config_path).unwrap_err();
        assert!(err.to_string().contains("nope.api"));
        assert_eq!(config.resolve_token_file(Some(&token), &config_path).unwrap(), token);
    }

    #[test]
    fn style_validation() {
        assert!(validate_style("mapbox/streets-v12").is_ok());
        assert!(validate_style("someone/ckx1y2z3.custom_style").is_ok());
        assert!(validate_style("mapbox").is_err());
        assert!(validate_style("a/b/c").is_err());
        assert!(validate_style("mapbox/streets?x=1").is_err());
    }
}

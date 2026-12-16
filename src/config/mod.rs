// SPDX-License-Identifier: AGPL-3.0-only
//! Persistent configuration (`config.toml`).

pub mod paths;

use crate::api::ServiceKind;
use crate::geolocation::ProviderChoice;
use crate::map::caps::{ColorChoice, RendererChoice};
use crate::map::tiles::{style_presets, validate_style};
use crate::routing::TravelMode;
use crate::storage;
use crate::utils::LatLon;
use crate::utils::format::Units;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
    #[error("{}", missing_credentials(*.service, .searched))]
    CredentialsMissing { service: ServiceKind, searched: String },
    #[error("cannot determine a home directory for the configuration")]
    NoHome,
}

/// What to do about missing credentials, per service.
fn missing_credentials(service: ServiceKind, searched: &str) -> String {
    match service {
        ServiceKind::Mapbox => format!(
            "no Mapbox token file found (looked in: {searched}).\n\
             Create a file named `mapbox.api` containing your public token (pk.…), \
             or set `mapbox.token_file` in the configuration, or pass --token-file.\n\
             Another map service can be used instead, with --service or map.service."
        ),
        ServiceKind::Here => format!(
            "no HERE key file found (looked in: {searched}).\n\
             Create a file named `here.api` containing your HERE API key, \
             or set `here.key_file` in the configuration, or pass --here-key-file.\n\
             Another map service can be used instead, with --service or map.service."
        ),
        ServiceKind::TomTom => format!(
            "no TomTom key file found (looked in: {searched}).\n\
             Create a file named `tomtom.api` containing your TomTom API key, \
             or set `tomtom.key_file` in the configuration, or pass --tomtom-key-file.\n\
             Another map service can be used instead, with --service or map.service."
        ),
        ServiceKind::Esri => format!(
            "no Esri key file found (looked in: {searched}).\n\
             Create a file named `arcgis.api` containing your ArcGIS Location Platform API key, \
             or set `esri.key_file` in the configuration, or pass --esri-key-file.\n\
             Another map service can be used instead, with --service or map.service."
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub mapbox: MapboxConfig,
    pub here: HereConfig,
    pub tomtom: TomTomConfig,
    pub esri: EsriConfig,
    pub map: MapConfig,
    pub cache: CacheConfig,
    pub geolocation: GeolocationConfig,
    pub routing: RoutingConfig,
    pub transit: TransitConfig,
    pub fallback: FallbackConfig,
    pub navigation: NavigationConfig,
    pub network: NetworkConfig,
    pub ui: UiConfig,
    pub logging: LoggingConfig,
}

/// Settings of the Mapbox services.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MapboxConfig {
    /// File containing the access token. Relative paths are resolved against
    /// the directory of the configuration file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_file: Option<PathBuf>,
    /// Mapbox style as `owner/style_id`, for maps drawn with half blocks.
    pub style: String,
    /// Mapbox style for maps drawn with terminal graphics (kitty, iTerm2,
    /// Sixel), at full resolution.
    pub graphics_style: String,
}

impl Default for MapboxConfig {
    fn default() -> Self {
        Self {
            token_file: None,
            style: style_presets(ServiceKind::Mapbox)[0].to_owned(),
            graphics_style: "mapbox/standard".to_owned(),
        }
    }
}

/// Settings of the HERE location services.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HereConfig {
    /// File containing the API key. Relative paths are resolved against the
    /// directory of the configuration file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
    /// HERE raster style for maps drawn with half blocks.
    pub style: String,
    /// HERE raster style for maps drawn with terminal graphics.
    pub graphics_style: String,
}

impl Default for HereConfig {
    fn default() -> Self {
        let style = style_presets(ServiceKind::Here)[0].to_owned();
        Self { key_file: None, graphics_style: style.clone(), style }
    }
}

/// Settings of the TomTom Orbis Maps APIs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TomTomConfig {
    /// File containing the API key. Relative paths are resolved against the
    /// directory of the configuration file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
    /// TomTom raster style for maps drawn with half blocks.
    pub style: String,
    /// TomTom raster style for maps drawn with terminal graphics.
    pub graphics_style: String,
}

impl Default for TomTomConfig {
    fn default() -> Self {
        let style = style_presets(ServiceKind::TomTom)[0].to_owned();
        Self { key_file: None, graphics_style: style.clone(), style }
    }
}

/// Settings of Esri's ArcGIS location services.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EsriConfig {
    /// File containing the API key. Relative paths are resolved against the
    /// directory of the configuration file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
    /// Esri basemap style for maps drawn with half blocks.
    pub style: String,
    /// Esri basemap style for maps drawn with terminal graphics.
    pub graphics_style: String,
}

impl Default for EsriConfig {
    fn default() -> Self {
        let style = style_presets(ServiceKind::Esri)[0].to_owned();
        Self { key_file: None, graphics_style: style.clone(), style }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MapConfig {
    /// The map service: maps, search, addresses and businesses come from
    /// it, and routes when it offers them.
    pub service: ServiceKind,
    /// Language of place names and instructions (IETF tag, e.g. `en`,
    /// `fr`, `pt-BR`), whichever the map service.
    pub language: String,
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
            service: ServiceKind::Mapbox,
            language: "en".to_owned(),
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
    /// Upper bound for keeping a tile. The services' own cache headers
    /// (12 hours for Mapbox, 24 for HERE and TomTom at present) are always
    /// honoured: a tile is never kept longer than they allow.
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
    /// Look up the street address of the current position (with the map
    /// service) while the position is precise.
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

/// Services that need no key, used for what the map service in use lacks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FallbackConfig {
    /// Take routes from a Valhalla server where the map service has no
    /// routing that AtlasTerm uses (TomTom), or without a map service.
    pub routing: bool,
    /// The Valhalla server.
    pub routing_endpoint: String,
}

impl FallbackConfig {
    /// The routing client, unless turned off.
    pub fn router(&self, timeout: std::time::Duration) -> Option<crate::api::valhalla::ValhallaClient> {
        if !self.routing {
            return None;
        }
        crate::api::valhalla::ValhallaClient::new(timeout, &self.routing_endpoint)
            .inspect_err(|e| tracing::warn!(error = %e, "fallback routing unavailable"))
            .ok()
    }
}

impl Default for FallbackConfig {
    fn default() -> Self {
        Self { routing: true, routing_endpoint: crate::api::valhalla::VALHALLA_BASE_URL.to_owned() }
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

/// A configuration written before version 1.0, in the present layout; or
/// `None` when `text` already has it (or cannot be read: the error is then
/// reported from the text itself, with its line).
///
/// Until 1.0 Mapbox was the only map service: its styles were `map.style`
/// and `map.graphics_style`, and the language `mapbox.language`. Each
/// service now has its styles in its own section, and the language, which
/// is that of all of them, is `map.language`.
fn current_layout(text: &str) -> Option<String> {
    let mut file: toml::Table = toml::from_str(text).ok()?;
    let mut moved = false;
    for (from, to, key) in
        [("map", "mapbox", "style"), ("map", "mapbox", "graphics_style"), ("mapbox", "map", "language")]
    {
        let Some(value) = file.get_mut(from).and_then(toml::Value::as_table_mut).and_then(|t| t.remove(key)) else {
            continue;
        };
        moved = true;
        let target = file.entry(to).or_insert_with(|| toml::Value::Table(toml::Table::new()));
        // A key already in its present place wins.
        if let Some(table) = target.as_table_mut() {
            table.entry(key).or_insert(value);
        }
    }
    moved.then(|| toml::to_string(&file).ok()).flatten()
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

    /// Parses and validates TOML text. Files written before version 1.0
    /// are read too (see [`current_layout`]).
    pub fn from_toml(text: &str) -> Result<Config, String> {
        let updated = current_layout(text);
        let config: Config = toml::from_str(updated.as_deref().unwrap_or(text)).map_err(|e| match &updated {
            // The lines of the rewritten text are not those of the file.
            Some(_) => format!("{} (in a file of the layout of versions before 1.0)", e.message()),
            None => e.to_string().trim_end().to_owned(),
        })?;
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
        for service in ServiceKind::ALL {
            let section = service.id();
            let (style, graphics_style) = self.styles(service);
            validate_style(service, style).map_err(|e| ConfigError::Invalid(format!("{section}.style: {e}")))?;
            validate_style(service, graphics_style)
                .map_err(|e| ConfigError::Invalid(format!("{section}.graphics_style: {e}")))?;
        }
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
        if self.map.language.trim().is_empty() {
            return invalid("map.language must not be empty".into());
        }
        if crate::api::mapbox::check_base_url(self.transit.endpoint.trim_end_matches('/')).is_err() {
            return invalid("transit.endpoint must be an https:// URL".into());
        }
        if crate::api::mapbox::check_base_url(self.fallback.routing_endpoint.trim_end_matches('/')).is_err() {
            return invalid("fallback.routing_endpoint must be an https:// URL".into());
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

    /// The styles of a service: for maps drawn with half blocks, and for
    /// maps drawn with terminal graphics.
    pub fn styles(&self, service: ServiceKind) -> (&str, &str) {
        match service {
            ServiceKind::Mapbox => (&self.mapbox.style, &self.mapbox.graphics_style),
            ServiceKind::Here => (&self.here.style, &self.here.graphics_style),
            ServiceKind::TomTom => (&self.tomtom.style, &self.tomtom.graphics_style),
            ServiceKind::Esri => (&self.esri.style, &self.esri.graphics_style),
        }
    }

    /// Sets a style of a service: the one of terminal graphics when
    /// `graphics` is set, else the one of half blocks.
    pub fn set_style(&mut self, service: ServiceKind, graphics: bool, style: String) {
        let (plain, with_graphics) = match service {
            ServiceKind::Mapbox => (&mut self.mapbox.style, &mut self.mapbox.graphics_style),
            ServiceKind::Here => (&mut self.here.style, &mut self.here.graphics_style),
            ServiceKind::TomTom => (&mut self.tomtom.style, &mut self.tomtom.graphics_style),
            ServiceKind::Esri => (&mut self.esri.style, &mut self.esri.graphics_style),
        };
        *(if graphics { with_graphics } else { plain }) = style;
    }

    /// Finds the file holding a service's credentials. Order: command
    /// line, the configured file (`mapbox.token_file`, `here.key_file`,
    /// `tomtom.key_file`, `esri.key_file`, relative to the configuration
    /// file), the file of the service's usual name (`mapbox.api`,
    /// `here.api`, `tomtom.api`, `arcgis.api`) in the current directory,
    /// then next to the configuration file.
    pub fn resolve_credentials_file(
        &self,
        service: ServiceKind,
        cli: Option<&Path>,
        config_path: &Path,
    ) -> Result<PathBuf, ConfigError> {
        self.resolve_credentials_from(service, cli, config_path, Path::new(""))
    }

    /// [`Config::resolve_credentials_file`] with the current directory
    /// given.
    fn resolve_credentials_from(
        &self,
        service: ServiceKind,
        cli: Option<&Path>,
        config_path: &Path,
        current_dir: &Path,
    ) -> Result<PathBuf, ConfigError> {
        let config_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
        let missing = |searched: String| ConfigError::CredentialsMissing { service, searched };
        if let Some(p) = cli {
            // An explicit request must not silently fall back to another file.
            if p.is_file() {
                return Ok(p.to_path_buf());
            }
            return Err(missing(p.display().to_string()));
        }
        let configured = match service {
            ServiceKind::Mapbox => &self.mapbox.token_file,
            ServiceKind::Here => &self.here.key_file,
            ServiceKind::TomTom => &self.tomtom.key_file,
            ServiceKind::Esri => &self.esri.key_file,
        };
        if let Some(p) = configured {
            let p = if p.is_relative() { config_dir.join(p) } else { p.clone() };
            if p.is_file() {
                return Ok(p);
            }
            return Err(missing(p.display().to_string()));
        }
        let candidates = [current_dir.join(service.credentials_file()), config_dir.join(service.credentials_file())];
        for c in &candidates {
            if c.is_file() {
                return Ok(c.clone());
            }
        }
        Err(missing(candidates.iter().map(|c| c.display().to_string()).collect::<Vec<_>>().join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_style_defaults_and_validation() {
        let c = Config::default();
        assert_eq!(
            (c.mapbox.style.as_str(), c.mapbox.graphics_style.as_str()),
            ("mapbox/streets-v12", "mapbox/standard")
        );
        let mut bad = Config::default();
        bad.mapbox.graphics_style = "standard".into();
        let err = bad.validate().unwrap_err().to_string();
        assert!(err.contains("mapbox.graphics_style"), "{err}");
        let presets = style_presets(ServiceKind::Mapbox);
        assert!(presets.contains(&"mapbox/standard") && presets.contains(&"mapbox/standard-satellite"));
    }

    #[test]
    fn services_and_their_styles() {
        let mut c = Config::default();
        assert_eq!(c.map.service, ServiceKind::Mapbox);
        assert_eq!(c.styles(ServiceKind::Here), ("explore.day", "explore.day"));
        assert_eq!(c.styles(ServiceKind::TomTom), ("street-light", "street-light"));
        assert_eq!(c.styles(ServiceKind::Esri), ("arcgis/navigation", "arcgis/navigation"));
        let esri = Config::from_toml("[map]\nservice = \"esri\"\n[esri]\ngraphics_style = \"arcgis/imagery\"").unwrap();
        assert_eq!((esri.map.service, esri.esri.graphics_style.as_str()), (ServiceKind::Esri, "arcgis/imagery"));
        assert!(Config::from_toml("[esri]\nstyle = \"navigation\"").unwrap_err().contains("esri.style"));
        c.set_style(ServiceKind::Here, true, "explore.night".into());
        c.set_style(ServiceKind::TomTom, false, "street-dark".into());
        c.set_style(ServiceKind::Mapbox, false, "mapbox/dark-v11".into());
        assert_eq!(c.styles(ServiceKind::Here), ("explore.day", "explore.night"));
        assert_eq!(c.styles(ServiceKind::TomTom), ("street-dark", "street-light"));
        assert_eq!(c.mapbox.style, "mapbox/dark-v11");
        let config = Config::from_toml("[map]\nservice = \"here\"\n[here]\nstyle = \"lite.day\"\n[tomtom]\n").unwrap();
        assert_eq!((config.map.service, config.here.style.as_str()), (ServiceKind::Here, "lite.day"));
        assert!(Config::from_toml("[map]\nservice = \"google\"").is_err());
        let err = Config::from_toml("[here]\nstyle = \"mapbox/streets-v12\"").unwrap_err();
        assert!(err.contains("here.style"), "{err}");
        assert!(Config::from_toml("[tomtom]\ngraphics_style = \"\"").unwrap_err().contains("tomtom.graphics_style"));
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
            language = "fr"
            default_location = "44.8378,-0.5792"
            renderer = "halfblock"
            color = "256"

            [mapbox]
            style = "mapbox/dark-v11"

            [geolocation]
            provider = "gpsd"
            gpsd_port = 3000
            "#,
        )
        .unwrap();
        assert_eq!((config.mapbox.style.as_str(), config.map.language.as_str()), ("mapbox/dark-v11", "fr"));
        assert_eq!(config.mapbox.graphics_style, "mapbox/standard");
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
        assert!(Config::from_toml("[mapbox]\nstyle = \"streets\"").unwrap_err().contains("owner/style_id"));
        assert!(Config::from_toml("[mapbox]\nstyle = \"streets\"").unwrap_err().contains("mapbox.style"));
        assert!(Config::from_toml("[map]\nlanguage = \" \"").unwrap_err().contains("map.language"));
        // The line of a mistake is given.
        assert!(Config::from_toml("[map]\n\nzom = 3").unwrap_err().contains("line 3"));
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
        config.mapbox.style = "mapbox/outdoors-v12".into();
        config.map.language = "pt-BR".into();
        config.geolocation.manual_location = Some(LatLon { lat: 1.5, lon: 2.5 });
        config.save(&path).unwrap();
        let (loaded, loaded_path) = Config::load(Some(&path)).unwrap();
        assert_eq!(loaded, config);
        assert_eq!(loaded_path, path);
    }

    #[test]
    fn files_from_before_1_0_are_read() {
        // Mapbox's styles were in `[map]`, the language in `[mapbox]`.
        let old = r#"
            [mapbox]
            token_file = "tokens/my.api"
            language = "fr"

            [map]
            style = "mapbox/dark-v11"
            graphics_style = "mapbox/satellite-streets-v12"
            default_zoom = 12.0
            renderer = "braille"
            "#;
        let config = Config::from_toml(old).unwrap();
        assert_eq!(config.map.language, "fr");
        assert_eq!(config.styles(ServiceKind::Mapbox), ("mapbox/dark-v11", "mapbox/satellite-streets-v12"));
        assert_eq!(config.mapbox.token_file.as_deref(), Some(Path::new("tokens/my.api")));
        assert_eq!((config.map.default_zoom, config.map.renderer), (12.0, RendererChoice::Braille));
        // Written back, the file has the present layout and reads the same.
        let text = toml::to_string_pretty(&config).unwrap();
        let written: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(written["mapbox"]["style"].as_str(), Some("mapbox/dark-v11"));
        assert_eq!(written["map"]["language"].as_str(), Some("fr"));
        assert!(written["map"].get("style").is_none() && written["mapbox"].get("language").is_none(), "{text}");
        assert!(current_layout(&text).is_none() && Config::from_toml(&text).unwrap() == config);
        // A key in its present place wins over the old one; a mistake in
        // an old file is still reported.
        let both = "[map]\nstyle = \"mapbox/dark-v11\"\n[mapbox]\nstyle = \"mapbox/light-v11\"";
        assert_eq!(Config::from_toml(both).unwrap().mapbox.style, "mapbox/light-v11");
        assert!(Config::from_toml("[map]\nstyle = \"streets\"").unwrap_err().contains("mapbox.style"));
        let err = Config::from_toml("[mapbox]\nlanguage = \"fr\"\n[map]\nzom = 3").unwrap_err();
        assert!(err.contains("zom") && err.contains("before 1.0") && !err.contains("line "), "{err}");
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
        let mapbox = ServiceKind::Mapbox;
        assert_eq!(config.resolve_credentials_file(mapbox, None, &config_path).unwrap(), token);

        // An explicit CLI path wins, and a missing one is reported as such.
        let missing = dir.path().join("nope.api");
        let err = config.resolve_credentials_file(mapbox, Some(&missing), &config_path).unwrap_err();
        assert!(err.to_string().contains("nope.api"));
        assert_eq!(config.resolve_credentials_file(mapbox, Some(&token), &config_path).unwrap(), token);

        // Each service has its own file: in the current directory, else
        // next to the configuration.
        let elsewhere = tempfile::tempdir().unwrap();
        let find =
            |config: &Config, service| config.resolve_credentials_from(service, None, &config_path, elsewhere.path());
        let err = find(&config, ServiceKind::Here).unwrap_err().to_string();
        assert!(err.contains("here.api") && err.contains("--here-key-file"), "{err}");
        let key = dir.path().join("tomtom.api");
        std::fs::write(&key, "AbCdEfGhIjKlMnOpQrStUvWxYz012345").unwrap();
        assert_eq!(find(&config, ServiceKind::TomTom).unwrap(), key);
        let local = elsewhere.path().join("tomtom.api");
        std::fs::write(&local, "AbCdEfGhIjKlMnOpQrStUvWxYz012345").unwrap();
        assert_eq!(find(&config, ServiceKind::TomTom).unwrap(), local, "the current directory first");
        config.here.key_file = Some(PathBuf::from("tokens/my.api"));
        assert_eq!(find(&config, ServiceKind::Here).unwrap(), token);
    }

    #[test]
    fn style_validation() {
        let mapbox = ServiceKind::Mapbox;
        assert!(validate_style(mapbox, "mapbox/streets-v12").is_ok());
        assert!(validate_style(mapbox, "someone/ckx1y2z3.custom_style").is_ok());
        assert!(validate_style(mapbox, "mapbox").is_err());
        assert!(validate_style(mapbox, "a/b/c").is_err());
        assert!(validate_style(mapbox, "mapbox/streets?x=1").is_err());
    }
}

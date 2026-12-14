// SPDX-License-Identifier: AGPL-3.0-only
//! Position providers and their automatic selection.
//!
//! | Provider        | Platforms              | Source                         |
//! |-----------------|------------------------|--------------------------------|
//! | gpsd            | all (usually Linux)    | GNSS receiver through gpsd     |
//! | NMEA            | all                    | GNSS receiver on a serial port |
//! | GeoClue         | Linux                  | system service (D-Bus)         |
//! | Core Location   | macOS                  | system service                 |
//! | Windows Location| Windows                | system service (WinRT)         |
//! | IP              | all                    | IP address lookup, approximate |
//! | Manual          | all                    | coordinates set by the user    |
//!
//! In `auto` mode a running gpsd wins, then a configured NMEA device, then
//! the platform service. If the platform service is unavailable, refused, or
//! has not produced a fix after [`IP_FALLBACK_DELAY`], the approximate IP
//! position is used (when `ip_fallback` is enabled).

pub mod gpsd;
pub mod ip;
pub mod nmea;

#[cfg(target_os = "linux")]
pub mod geoclue;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(target_os = "android", all(test, unix)))]
pub mod termux;
#[cfg(windows)]
pub mod windows;

use crate::config::GeolocationConfig;
use crate::utils::LatLon;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Time the platform service gets to produce a fix before the IP fallback
/// starts alongside it.
pub const IP_FALLBACK_DELAY: Duration = Duration::from_secs(20);

/// Configured provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderChoice {
    #[default]
    Auto,
    Gpsd,
    Nmea,
    Geoclue,
    Corelocation,
    Windows,
    /// Termux:API on Android.
    Termux,
    Ip,
    Manual,
    /// Geolocation disabled.
    None,
}

impl ProviderChoice {
    pub const ALL: [ProviderChoice; 10] = [
        ProviderChoice::Auto,
        ProviderChoice::Gpsd,
        ProviderChoice::Nmea,
        ProviderChoice::Geoclue,
        ProviderChoice::Corelocation,
        ProviderChoice::Windows,
        ProviderChoice::Termux,
        ProviderChoice::Ip,
        ProviderChoice::Manual,
        ProviderChoice::None,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ProviderChoice::Auto => "auto",
            ProviderChoice::Gpsd => "gpsd",
            ProviderChoice::Nmea => "nmea",
            ProviderChoice::Geoclue => "geoclue",
            ProviderChoice::Corelocation => "corelocation",
            ProviderChoice::Windows => "windows",
            ProviderChoice::Termux => "termux",
            ProviderChoice::Ip => "ip",
            ProviderChoice::Manual => "manual",
            ProviderChoice::None => "none",
        }
    }
}

impl std::str::FromStr for ProviderChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ProviderChoice::ALL.into_iter().find(|p| p.label().eq_ignore_ascii_case(s.trim())).ok_or_else(|| {
            format!(
                "unknown provider {s:?} (expected auto, gpsd, nmea, geoclue, corelocation, windows, termux, ip, manual or none)"
            )
        })
    }
}

/// A running provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProviderKind {
    Gpsd,
    Nmea,
    GeoClue,
    CoreLocation,
    WindowsLocation,
    Termux,
    Ip,
    Manual,
}

impl ProviderKind {
    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::Gpsd => "gpsd",
            ProviderKind::Nmea => "NMEA receiver",
            ProviderKind::GeoClue => "GeoClue",
            ProviderKind::CoreLocation => "Core Location",
            ProviderKind::WindowsLocation => "Windows Location",
            ProviderKind::Termux => "Termux:API",
            ProviderKind::Ip => "IP geolocation",
            ProviderKind::Manual => "Manual",
        }
    }
}

/// What a position is based on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionSource {
    /// GNSS (GPS, Galileo, GLONASS, BeiDou…).
    Satellite,
    Wifi,
    Cellular,
    /// Public IP address: approximate (city level at best).
    IpAddress,
    /// The operating system's location service, which does not say which
    /// technology it used.
    System,
    Manual,
}

impl PositionSource {
    pub fn label(self) -> &'static str {
        match self {
            PositionSource::Satellite => "satellite (GNSS)",
            PositionSource::Wifi => "Wi-Fi",
            PositionSource::Cellular => "cellular network",
            PositionSource::IpAddress => "IP address (approximate)",
            PositionSource::System => "system location service",
            PositionSource::Manual => "set manually",
        }
    }
}

/// GNSS fix type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixQuality {
    Fix2d,
    Fix3d,
    Dgps,
    Rtk,
    /// Dead reckoning.
    Estimated,
}

impl FixQuality {
    pub fn label(self) -> &'static str {
        match self {
            FixQuality::Fix2d => "2D fix",
            FixQuality::Fix3d => "3D fix",
            FixQuality::Dgps => "DGPS fix",
            FixQuality::Rtk => "RTK fix",
            FixQuality::Estimated => "estimated (dead reckoning)",
        }
    }
}

/// A position report.
#[derive(Debug, Clone, PartialEq)]
pub struct Fix {
    pub position: LatLon,
    /// Horizontal accuracy radius in meters, when known.
    pub accuracy_m: Option<f64>,
    /// The accuracy is derived from HDOP rather than reported.
    pub accuracy_estimated: bool,
    pub altitude_m: Option<f64>,
    pub speed_mps: Option<f64>,
    /// Direction of travel, degrees from true north.
    pub course_deg: Option<f64>,
    pub source: PositionSource,
    pub provider: ProviderKind,
    pub quality: Option<FixQuality>,
    pub satellites: Option<u32>,
    pub hdop: Option<f64>,
    /// When the fix was received.
    pub timestamp: jiff::Timestamp,
    /// Provider specific detail (device, service name, description).
    pub detail: Option<String>,
}

impl Fix {
    /// IP-based or coarser than 1 km.
    pub fn is_approximate(&self) -> bool {
        self.source == PositionSource::IpAddress || self.accuracy_m.is_some_and(|a| a > 1_000.0)
    }

    /// A manual position.
    pub fn manual(position: LatLon) -> Fix {
        Fix {
            position,
            accuracy_m: None,
            accuracy_estimated: false,
            altitude_m: None,
            speed_mps: None,
            course_deg: None,
            source: PositionSource::Manual,
            provider: ProviderKind::Manual,
            quality: None,
            satellites: None,
            hdop: None,
            timestamp: jiff::Timestamp::now(),
            detail: None,
        }
    }
}

/// Provider state shown in the GPS view.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderStatus {
    Connecting(String),
    WaitingForFix,
    Failed(String),
    Unavailable(String),
    Denied(String),
}

impl ProviderStatus {
    pub fn label(&self) -> String {
        match self {
            ProviderStatus::Connecting(what) => format!("connecting ({what})"),
            ProviderStatus::WaitingForFix => "waiting for a fix".to_owned(),
            ProviderStatus::Failed(e) => format!("error: {e}"),
            ProviderStatus::Unavailable(e) => format!("unavailable: {e}"),
            ProviderStatus::Denied(e) => format!("permission denied: {e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LocationEvent {
    Status { provider: ProviderKind, status: ProviderStatus },
    Fix(Fix),
}

/// Receives location events (called from provider tasks and threads).
pub type Sink = Arc<dyn Fn(LocationEvent) + Send + Sync>;

/// Why a provider stopped for good.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderError {
    Unavailable(String),
    Denied(String),
}

impl ProviderError {
    fn into_status(self) -> ProviderStatus {
        match self {
            ProviderError::Unavailable(m) => ProviderStatus::Unavailable(m),
            ProviderError::Denied(m) => ProviderStatus::Denied(m),
        }
    }
}

/// The running location providers.
pub struct LocationService {
    task: tokio::task::JoinHandle<()>,
    stop: Arc<AtomicBool>,
}

impl LocationService {
    /// Starts the configured provider(s). Must be called within a Tokio
    /// runtime.
    pub fn start(choice: ProviderChoice, config: GeolocationConfig, timeout: Duration, sink: Sink) -> LocationService {
        let stop = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(run(choice, config, timeout, sink, stop.clone()));
        LocationService { task, stop }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.task.abort();
    }
}

impl Drop for LocationService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn report(sink: &Sink, provider: ProviderKind, status: ProviderStatus) {
    sink(LocationEvent::Status { provider, status });
}

/// Provider of the operating system, if any.
pub fn platform_provider() -> Option<ProviderKind> {
    if cfg!(target_os = "linux") {
        Some(ProviderKind::GeoClue)
    } else if cfg!(target_os = "macos") {
        Some(ProviderKind::CoreLocation)
    } else if cfg!(windows) {
        Some(ProviderKind::WindowsLocation)
    } else if cfg!(target_os = "android") {
        Some(ProviderKind::Termux)
    } else {
        None
    }
}

async fn run_nmea(device: String, baud: u32, sink: Sink, stop: Arc<AtomicBool>) {
    let _ = tokio::task::spawn_blocking(move || nmea::run_serial(device, baud, sink, stop)).await;
}

/// Runs the operating system's location service until it stops for good.
async fn run_platform(sink: Sink, stop: Arc<AtomicBool>) -> Result<(), ProviderError> {
    #[cfg(target_os = "linux")]
    {
        let _ = &stop;
        geoclue::run(sink).await
    }
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(move || macos::run(sink, stop))
            .await
            .unwrap_or_else(|e| Err(ProviderError::Unavailable(e.to_string())))
    }
    #[cfg(windows)]
    {
        tokio::task::spawn_blocking(move || windows::run(sink, stop))
            .await
            .unwrap_or_else(|e| Err(ProviderError::Unavailable(e.to_string())))
    }
    #[cfg(target_os = "android")]
    {
        termux::run(sink, stop).await
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows, target_os = "android")))]
    {
        let _ = (sink, stop);
        Err(ProviderError::Unavailable("no system location service on this platform".into()))
    }
}

async fn run(choice: ProviderChoice, config: GeolocationConfig, timeout: Duration, sink: Sink, stop: Arc<AtomicBool>) {
    let platform_only = |name: &str, kind: ProviderKind| {
        if platform_provider() == Some(kind) {
            None
        } else {
            Some(ProviderStatus::Unavailable(format!("{name} is not available on this operating system")))
        }
    };
    match choice {
        ProviderChoice::Auto => auto(config, timeout, sink, stop).await,
        ProviderChoice::Gpsd => {
            let _ = gpsd::run(config.gpsd_host, config.gpsd_port, sink, false).await;
        }
        ProviderChoice::Nmea => match config.nmea_device {
            Some(device) => run_nmea(device, config.nmea_baud, sink, stop).await,
            None => report(
                &sink,
                ProviderKind::Nmea,
                ProviderStatus::Unavailable("set geolocation.nmea_device to the receiver's serial port".into()),
            ),
        },
        ProviderChoice::Geoclue | ProviderChoice::Corelocation | ProviderChoice::Windows | ProviderChoice::Termux => {
            let (name, kind) = match choice {
                ProviderChoice::Geoclue => ("GeoClue", ProviderKind::GeoClue),
                ProviderChoice::Corelocation => ("Core Location", ProviderKind::CoreLocation),
                ProviderChoice::Termux => ("Termux:API", ProviderKind::Termux),
                _ => ("Windows Location", ProviderKind::WindowsLocation),
            };
            if let Some(status) = platform_only(name, kind) {
                report(&sink, kind, status);
            } else if let Err(e) = run_platform(sink.clone(), stop).await {
                report(&sink, kind, e.into_status());
            }
        }
        ProviderChoice::Ip => ip::run(config.ip_endpoint, timeout, sink).await,
        ProviderChoice::Manual => match config.manual_location {
            Some(p) => sink(LocationEvent::Fix(Fix::manual(p))),
            None => report(
                &sink,
                ProviderKind::Manual,
                ProviderStatus::Unavailable("no manual position set (geolocation.manual_location)".into()),
            ),
        },
        ProviderChoice::None => {}
    }
}

async fn auto(config: GeolocationConfig, timeout: Duration, sink: Sink, stop: Arc<AtomicBool>) {
    if gpsd::probe(&config.gpsd_host, config.gpsd_port).await {
        let _ = gpsd::run(config.gpsd_host, config.gpsd_port, sink, false).await;
        return;
    }
    report(
        &sink,
        ProviderKind::Gpsd,
        ProviderStatus::Unavailable(format!("no gpsd at {}:{}", config.gpsd_host, config.gpsd_port)),
    );
    if let Some(device) = config.nmea_device.clone()
        && (cfg!(windows) || std::path::Path::new(&device).exists())
    {
        run_nmea(device, config.nmea_baud, sink, stop).await;
        return;
    }

    let got_fix = Arc::new(AtomicBool::new(false));
    let tracking: Sink = {
        let (sink, got_fix) = (sink.clone(), got_fix.clone());
        Arc::new(move |event| {
            if matches!(event, LocationEvent::Fix(_)) {
                got_fix.store(true, Ordering::Relaxed);
            }
            sink(event)
        })
    };
    let ip_task = |sink: Sink| {
        let endpoint = config.ip_endpoint.clone();
        tokio::spawn(ip::run(endpoint, timeout, sink))
    };
    let mut platform = tokio::spawn(run_platform(tracking, stop));
    let platform_kind = platform_provider();
    let mut ip: Option<tokio::task::JoinHandle<()>> = None;
    tokio::select! {
        result = &mut platform => {
            if let (Ok(Err(e)), Some(kind)) = (result, platform_kind) {
                report(&sink, kind, e.into_status());
            }
            if config.ip_fallback {
                ip = Some(ip_task(sink.clone()));
            }
        }
        _ = tokio::time::sleep(IP_FALLBACK_DELAY) => {
            if config.ip_fallback && !got_fix.load(Ordering::Relaxed) {
                ip = Some(ip_task(sink.clone()));
            }
            if let (Ok(Err(e)), Some(kind)) = ((&mut platform).await, platform_kind) {
                report(&sink, kind, e.into_status());
                if config.ip_fallback && ip.is_none() {
                    ip = Some(ip_task(sink.clone()));
                }
            }
        }
    }
    if let Some(ip) = ip {
        let _ = ip.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn collecting() -> (Sink, Arc<Mutex<Vec<LocationEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let e = events.clone();
        (Arc::new(move |ev| e.lock().unwrap().push(ev)), events)
    }

    #[tokio::test]
    async fn manual_provider_reports_configured_position() {
        let (sink, events) = collecting();
        let config = GeolocationConfig {
            manual_location: Some(LatLon { lat: 44.8378, lon: -0.5792 }),
            ..GeolocationConfig::default()
        };
        run(ProviderChoice::Manual, config, Duration::from_secs(1), sink, Arc::new(AtomicBool::new(false))).await;
        let events = events.lock().unwrap();
        let LocationEvent::Fix(fix) = &events[0] else { panic!("{events:?}") };
        assert_eq!(fix.source, PositionSource::Manual);
        assert!(!fix.is_approximate());
    }

    #[tokio::test]
    async fn missing_settings_are_reported() {
        let (sink, events) = collecting();
        run(
            ProviderChoice::Nmea,
            GeolocationConfig::default(),
            Duration::from_secs(1),
            sink.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        run(
            ProviderChoice::Manual,
            GeolocationConfig::default(),
            Duration::from_secs(1),
            sink,
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        let events = events.lock().unwrap();
        assert!(
            events.iter().all(|e| matches!(e, LocationEvent::Status { status: ProviderStatus::Unavailable(_), .. }))
        );
        assert_eq!(events.len(), 2);
    }

    #[tokio::test]
    async fn foreign_platform_services_are_unavailable() {
        let (sink, events) = collecting();
        let other = if cfg!(target_os = "macos") { ProviderChoice::Geoclue } else { ProviderChoice::Corelocation };
        run(other, GeolocationConfig::default(), Duration::from_secs(1), sink, Arc::new(AtomicBool::new(false))).await;
        let events = events.lock().unwrap();
        assert!(
            matches!(&events[0], LocationEvent::Status { status: ProviderStatus::Unavailable(m), .. } if m.contains("not available"))
        );
    }

    #[test]
    fn approximate_fixes() {
        let mut fix = Fix::manual(LatLon { lat: 0.0, lon: 0.0 });
        fix.accuracy_m = Some(5_000.0);
        assert!(fix.is_approximate());
        fix.accuracy_m = Some(15.0);
        assert!(!fix.is_approximate());
        fix.source = PositionSource::IpAddress;
        assert!(fix.is_approximate());
    }

    #[test]
    fn provider_choice_names() {
        for choice in ProviderChoice::ALL {
            let text = toml::to_string(&std::collections::BTreeMap::from([("p", choice)])).unwrap();
            assert!(text.contains(choice.label()), "{text}");
        }
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Android location through Termux:API.
//!
//! In Termux, the device's location is available from `termux-location`
//! (package `termux-api`, which talks to the Termux:API app). Its continuous
//! mode (`-r updates`) is not used: depending on the Termux:API version it
//! delivers its first fix only after a minute or at the end of the request.
//! One-shot requests (`-r once`) answer within seconds, so AtlasTerm repeats
//! them: satellite (`gps`) fixes as often as they come, network fixes (Wi-Fi
//! and cell towers) every ten seconds while no recent satellite fix exists.
//! A first request for the last known position gives a position at once and
//! shows that the Termux:API app answers.
//!
//! Termux:API answers `{"error": …}` while Android asks the user for the
//! location permission, and `{"API_ERROR": …}` for other problems, such as
//! background location not being allowed (required by recent versions on
//! Android 11 and later). When the Termux:API app is not installed, the
//! command never answers.

use crate::geolocation::{Fix, LocationEvent, PositionSource, ProviderError, ProviderKind, ProviderStatus, Sink};
use crate::utils::{LatLon, plain_text};
use serde::Deserialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;
use tokio::io::AsyncReadExt;

#[cfg(target_os = "android")]
const COMMAND: &str = "termux-location";
const INSTALL_HELP: &str = "termux-location not found: install the Termux:API app (from the same source as Termux) \
     and run `pkg install termux-api`";
const NO_ANSWER_HELP: &str = "Termux:API does not answer: install the Termux:API app (from the same source as \
     Termux) and open it once";
const BACKGROUND_HELP: &str = "Termux:API may not use the location: set Android Settings › Apps › Termux:API › \
     Permissions › Location to \"Allow all the time\", then press u";
/// The last known position is answered at once by a working Termux:API.
const FIRST_ANSWER_LIMIT: Duration = Duration::from_secs(20);
/// A one-shot request waits for a fix; without one (no satellites indoors)
/// it is ended after this long and asked again.
const REQUEST_LIMIT: Duration = Duration::from_secs(45);
/// A last known position older than this is not shown.
const LAST_KNOWN_MAX_AGE: jiff::SignedDuration = jiff::SignedDuration::from_mins(2);
/// Network fixes are not used while a satellite fix this recent exists.
const SATELLITE_PREFERENCE_MS: i64 = 15_000;
/// Satellite requests start at most this often.
const SATELLITE_INTERVAL: Duration = Duration::from_secs(2);
/// Network requests start at most this often.
const NETWORK_INTERVAL: Duration = Duration::from_secs(10);
/// Pause after an error before asking again.
const RETRY: Duration = Duration::from_secs(5);
/// Pause while Android asks for the permission, so as not to ask again and
/// again.
const PERMISSION_RETRY: Duration = Duration::from_secs(15);

/// One object printed by `termux-location`.
#[derive(Debug, Default, Deserialize)]
struct Message {
    latitude: Option<f64>,
    longitude: Option<f64>,
    altitude: Option<f64>,
    accuracy: Option<f64>,
    bearing: Option<f64>,
    speed: Option<f64>,
    #[serde(rename = "elapsedMs")]
    elapsed_ms: Option<i64>,
    provider: Option<String>,
    error: Option<String>,
    #[serde(rename = "API_ERROR")]
    api_error: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Reading {
    Fix(Box<Fix>),
    /// Android is showing the permission dialog.
    Asking,
    Denied,
    Error(String),
    /// Nothing usable (for example no last known position).
    Nothing,
}

fn read(message: Message, now: jiff::Timestamp) -> Reading {
    if message.error.is_some() {
        return Reading::Asking;
    }
    if let Some(e) = message.api_error {
        return if e.contains("ackground location") {
            Reading::Denied
        } else if e.starts_with("Failed to get location") {
            Reading::Nothing
        } else {
            Reading::Error(plain_text(e.lines().next().unwrap_or_default()))
        };
    }
    let (Some(lat), Some(lon)) = (message.latitude, message.longitude) else { return Reading::Nothing };
    let Ok(position) = LatLon::new(lat, lon) else { return Reading::Nothing };
    let provider = message.provider.as_deref().unwrap_or_default();
    let satellite = provider == "gps";
    let finite = |v: Option<f64>| v.filter(|v| v.is_finite());
    // Android reports 0 for an unknown altitude, speed or bearing; only
    // satellite fixes have a meaningful speed (and so a direction).
    let speed = finite(message.speed).filter(|s| satellite && *s >= 0.0);
    let age = jiff::SignedDuration::from_millis(message.elapsed_ms.unwrap_or(0).max(0));
    Reading::Fix(Box::new(Fix {
        position,
        accuracy_m: finite(message.accuracy).filter(|a| *a > 0.0),
        accuracy_estimated: false,
        altitude_m: finite(message.altitude).filter(|a| *a != 0.0),
        speed_mps: speed,
        course_deg: finite(message.bearing).filter(|_| speed.is_some_and(|s| s > 0.5)),
        source: if satellite { PositionSource::Satellite } else { PositionSource::System },
        provider: ProviderKind::Termux,
        quality: None,
        satellites: None,
        hdop: None,
        timestamp: now.checked_sub(age).unwrap_or(now),
        detail: Some(match provider {
            "gps" => "Android GPS provider".to_owned(),
            "network" => "Android network provider (Wi-Fi, cell towers)".to_owned(),
            other => format!("Android {} provider", plain_text(other)),
        }),
    }))
}

/// Splits a stream of JSON text into its top-level objects, wherever they
/// are (some Termux:API versions wrap them in an array).
#[derive(Default)]
struct Objects {
    current: Vec<u8>,
    depth: usize,
    in_string: bool,
    escaped: bool,
}

impl Objects {
    fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for &b in bytes {
            if self.depth == 0 && b != b'{' {
                continue;
            }
            self.current.push(b);
            if self.in_string {
                match (self.escaped, b) {
                    (true, _) => self.escaped = false,
                    (false, b'\\') => self.escaped = true,
                    (false, b'"') => self.in_string = false,
                    _ => {}
                }
                continue;
            }
            match b {
                b'"' => self.in_string = true,
                b'{' => self.depth += 1,
                b'}' => {
                    self.depth -= 1;
                    if self.depth == 0 {
                        out.push(std::mem::take(&mut self.current));
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// How one request ended.
#[derive(Debug, PartialEq)]
enum Ended {
    Fix(Box<Fix>),
    /// It ended without a position (none known yet).
    Nothing,
    /// No answer within the time limit.
    TimedOut,
    Asking,
    Error(String),
}

/// A `termux-location` process and its helpers (`termux-api` and Android's
/// activity manager client), ended together when a request is abandoned. It
/// must be disarmed once the process has been waited for, as its id may then
/// be reused.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0.and_then(|pid| i32::try_from(pid).ok()) {
            // SAFETY: signals the process group created for this request.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
    }
}

/// Runs one request (`once` or `last`) for an Android provider.
async fn request(command: &str, provider: &str, kind: &str, limit: Duration) -> Result<Ended, ProviderError> {
    let mut child = tokio::process::Command::new(command)
        .args(["-p", provider, "-r", kind])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ProviderError::Unavailable(INSTALL_HELP.into()),
            _ => ProviderError::Unavailable(format!("cannot run {command}: {e}")),
        })?;
    let mut group = Group(child.id());
    let Some(mut stdout) = child.stdout.take() else { return Ok(Ended::Nothing) };
    let deadline = tokio::time::Instant::now() + limit;
    let (mut objects, mut buf, mut ended) = (Objects::default(), [0u8; 4096], Ended::Nothing);
    loop {
        let n = match tokio::time::timeout_at(deadline, stdout.read(&mut buf)).await {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => return Err(ProviderError::Unavailable(format!("cannot read from {command}: {e}"))),
            Err(_) => return Ok(Ended::TimedOut),
        };
        if n == 0 {
            break;
        }
        for object in objects.feed(&buf[..n]) {
            let Ok(message) = serde_json::from_slice::<Message>(&object) else { continue };
            ended = match read(message, jiff::Timestamp::now()) {
                Reading::Fix(fix) => Ended::Fix(fix),
                Reading::Asking => Ended::Asking,
                Reading::Denied => return Err(ProviderError::Denied(BACKGROUND_HELP.into())),
                Reading::Error(e) => Ended::Error(e),
                Reading::Nothing => continue,
            };
        }
    }
    let _ = child.wait().await;
    group.0 = None;
    Ok(ended)
}

/// Shared state of the two request loops.
struct Shared<'a> {
    command: &'a str,
    sink: &'a Sink,
    stop: &'a AtomicBool,
    /// Time of the newest satellite fix, in milliseconds.
    last_satellite_ms: AtomicI64,
}

impl Shared<'_> {
    fn status(&self, status: ProviderStatus) {
        (self.sink)(LocationEvent::Status { provider: ProviderKind::Termux, status });
    }

    fn satellite_is_recent(&self) -> bool {
        jiff::Timestamp::now().as_millisecond() - self.last_satellite_ms.load(Ordering::Relaxed)
            < SATELLITE_PREFERENCE_MS
    }

    /// Reports a fix; network fixes only without a recent satellite fix.
    fn fix(&self, fix: Fix) {
        if fix.source == PositionSource::Satellite {
            self.last_satellite_ms.fetch_max(fix.timestamp.as_millisecond(), Ordering::Relaxed);
        } else if self.satellite_is_recent() {
            return;
        }
        (self.sink)(LocationEvent::Fix(fix));
    }

    /// Repeats one-shot requests for `provider` until stopped.
    async fn follow(&self, provider: &str, interval: Duration) -> Result<(), ProviderError> {
        let satellite = provider == "gps";
        while !self.stop.load(Ordering::Relaxed) {
            if !satellite && self.satellite_is_recent() {
                tokio::time::sleep(interval).await;
                continue;
            }
            let started = tokio::time::Instant::now();
            let next = match request(self.command, provider, "once", REQUEST_LIMIT).await? {
                Ended::Fix(fix) => {
                    self.fix(*fix);
                    started + interval
                }
                // No fix yet (no satellites indoors): ask again.
                Ended::Nothing | Ended::TimedOut => started + interval,
                Ended::Asking => {
                    self.status(ProviderStatus::Connecting("allow Termux:API to use the location on the phone".into()));
                    tokio::time::Instant::now() + PERMISSION_RETRY
                }
                Ended::Error(e) => {
                    self.status(ProviderStatus::Failed(e));
                    tokio::time::Instant::now() + RETRY
                }
            };
            tokio::time::sleep_until(next).await;
        }
        Ok(())
    }
}

/// Reports positions from `command` (a `termux-location`) until stopped.
async fn run_with(command: &str, sink: Sink, stop: Arc<AtomicBool>) -> Result<(), ProviderError> {
    let shared = Shared { command, sink: &sink, stop: &stop, last_satellite_ms: AtomicI64::new(i64::MIN / 2) };
    shared.status(ProviderStatus::Connecting("asking Termux:API".into()));
    // The last known position: shown if recent, and proof that the app answers.
    match request(command, "network", "last", FIRST_ANSWER_LIMIT).await? {
        Ended::TimedOut => return Err(ProviderError::Unavailable(NO_ANSWER_HELP.into())),
        Ended::Fix(fix) if jiff::Timestamp::now().duration_since(fix.timestamp) <= LAST_KNOWN_MAX_AGE => {
            shared.fix(*fix)
        }
        _ => shared.status(ProviderStatus::WaitingForFix),
    }
    tokio::try_join!(shared.follow("gps", SATELLITE_INTERVAL), shared.follow("network", NETWORK_INTERVAL))?;
    Ok(())
}

/// Reports the device's positions until stopped.
#[cfg(target_os = "android")]
pub async fn run(sink: Sink, stop: Arc<AtomicBool>) -> Result<(), ProviderError> {
    run_with(COMMAND, sink, stop).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(json: &str) -> Message {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn reads_fixes_and_errors() {
        let now = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        // As printed by Termux:API for a satellite fix.
        let gps = r#"{"latitude": 44.8378, "longitude": -0.5792, "altitude": 42.5, "accuracy": 4.8,
            "vertical_accuracy": 2.0, "bearing": 90.0, "speed": 1.4, "elapsedMs": 1500, "provider": "gps"}"#;
        let Reading::Fix(fix) = read(message(gps), now) else { panic!() };
        assert_eq!(fix.position, LatLon { lat: 44.8378, lon: -0.5792 });
        assert_eq!(
            (fix.accuracy_m, fix.altitude_m, fix.speed_mps, fix.course_deg),
            (Some(4.8), Some(42.5), Some(1.4), Some(90.0))
        );
        assert_eq!((fix.source, fix.provider), (PositionSource::Satellite, ProviderKind::Termux));
        assert_eq!(fix.timestamp, now.checked_sub(jiff::SignedDuration::from_millis(1500)).unwrap());
        // Network fixes have no speed or bearing; an altitude of 0 is unknown.
        let network = r#"{"latitude": 44.84, "longitude": -0.58, "altitude": 0.0, "accuracy": 30.0,
            "bearing": 0.0, "speed": 0.0, "elapsedMs": 20, "provider": "network"}"#;
        let Reading::Fix(fix) = read(message(network), now) else { panic!() };
        assert_eq!((fix.altitude_m, fix.speed_mps, fix.course_deg), (None, None, None));
        assert_eq!(fix.source, PositionSource::System);
        assert!(fix.detail.unwrap().contains("network"));
        // As printed by Termux:API 0.53 for a network fix with an altitude.
        let network = "{\n  \"latitude\": 44.84,\n  \"longitude\": -0.58,\n  \"altitude\": 31.399999618530273,\n  \
            \"accuracy\": 100.0,\n  \"vertical_accuracy\": 50.7,\n  \"bearing\": 0.0,\n  \"speed\": 0.0,\n  \
            \"elapsedMs\": 33,\n  \"provider\": \"network\"\n}";
        let Reading::Fix(fix) = read(message(network), now) else { panic!() };
        assert_eq!((fix.altitude_m, fix.accuracy_m), (Some(31.399999618530273), Some(100.0)));
        // Errors.
        let asking = r#"{"error": "Please grant the following permission to use this command: android.permission.ACCESS_FINE_LOCATION"}"#;
        assert_eq!(read(message(asking), now), Reading::Asking);
        let background = r#"{"API_ERROR": "Background location permission not granted. Grant it manually"}"#;
        assert_eq!(read(message(background), now), Reading::Denied);
        assert_eq!(read(message(r#"{"API_ERROR": "Failed to get location"}"#), now), Reading::Nothing);
        let other = r#"{"API_ERROR": "Failed to request location:\njava.lang.Exception\n\tat x"}"#;
        assert_eq!(read(message(other), now), Reading::Error("Failed to request location:".into()));
        assert_eq!(read(message(r#"{"latitude": 95.0, "longitude": 0.0}"#), now), Reading::Nothing);
    }

    #[test]
    fn splits_streamed_objects() {
        let mut objects = Objects::default();
        let text = br#"[{"a": "}{", "b": "\"}"}, {"c": {"d": 1}}]"#;
        // Delivered in awkward pieces.
        let mut found = Vec::new();
        for piece in text.chunks(3) {
            found.extend(objects.feed(piece));
        }
        assert_eq!(found, vec![br#"{"a": "}{", "b": "\"}"}"#.to_vec(), br#"{"c": {"d": 1}}"#.to_vec()]);
    }

    /// A fake `termux-location`: `script` handles `$2` (provider) and `$4`
    /// (request kind).
    fn fake_command(dir: &tempfile::TempDir, script: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.path().join("termux-location");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn collector() -> (Sink, Arc<std::sync::Mutex<Vec<LocationEvent>>>) {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink: Sink = {
            let events = events.clone();
            Arc::new(move |e| events.lock().unwrap().push(e))
        };
        (sink, events)
    }

    #[tokio::test]
    async fn follows_termux_location() {
        let dir = tempfile::tempdir().unwrap();
        let command = fake_command(
            &dir,
            r#"case "$2:$4" in
  network:last|network:once) printf '{"latitude": 44.9, "longitude": -0.6, "accuracy": 40.0, "provider": "network", "elapsedMs": 0}';;
  gps:once) sleep 0.3; printf '{"latitude": 44.8, "longitude": -0.5, "accuracy": 5.0, "provider": "gps", "elapsedMs": 0}';;
esac"#,
        );
        let (sink, events) = collector();
        let stop = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(run_with_owned(command, sink, stop.clone()));
        tokio::time::sleep(Duration::from_millis(2500)).await;
        stop.store(true, Ordering::Relaxed);
        task.abort();
        let sources: Vec<PositionSource> = events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                LocationEvent::Fix(f) => Some(f.source),
                _ => None,
            })
            .collect();
        // The last known position comes first; once satellite fixes arrive,
        // network fixes are no longer used.
        assert_eq!(sources.first(), Some(&PositionSource::System), "{sources:?}");
        let first_satellite = sources.iter().position(|s| *s == PositionSource::Satellite).expect("satellite fix");
        assert!(sources[first_satellite..].iter().all(|s| *s == PositionSource::Satellite), "{sources:?}");
    }

    #[tokio::test]
    async fn reports_refusals_and_missing_commands() {
        let dir = tempfile::tempdir().unwrap();
        let command = fake_command(
            &dir,
            r#"printf '{"API_ERROR": "Background location permission not granted. Grant it manually"}'"#,
        );
        let (sink, _) = collector();
        let refused = run_with(&command, sink, Arc::new(AtomicBool::new(false))).await;
        assert!(matches!(refused, Err(ProviderError::Denied(m)) if m.contains("Allow all the time")));
        let missing = run_with("/nonexistent/termux-location", Arc::new(|_| {}), Arc::new(AtomicBool::new(false)));
        assert!(matches!(missing.await, Err(ProviderError::Unavailable(m)) if m.contains("Termux:API")));
    }

    async fn run_with_owned(command: String, sink: Sink, stop: Arc<AtomicBool>) -> Result<(), ProviderError> {
        run_with(&command, sink, stop).await
    }
}

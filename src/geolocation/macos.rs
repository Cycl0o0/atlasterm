// SPDX-License-Identifier: AGPL-3.0-only
//! macOS Core Location, through a small helper application.
//!
//! macOS shows its location permission dialog only for applications, and a
//! program running inside a terminal is not one: its requests are refused
//! without a dialog. AtlasTerm therefore installs `AtlasTerm.app` in its data
//! directory (a copy of its own executable with an `Info.plist` holding the
//! usage description), starts it through Launch Services (`open`), and
//! receives positions from it over a private Unix socket. The helper has no
//! Dock icon, comes to the front only to show the permission dialog, and
//! exits as soon as AtlasTerm closes the connection. System Settings ›
//! Privacy & Security › Location Services lists it as "AtlasTerm".

use crate::config::paths;
use crate::geolocation::{Fix, LocationEvent, PositionSource, ProviderError, ProviderKind, ProviderStatus, Sink};
use crate::utils::LatLon;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_core_location::{
    CLAuthorizationStatus, CLLocation, CLLocationManager, CLLocationManagerDelegate, kCLLocationAccuracyBest,
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// First argument of the helper mode, handled before the command-line parser.
pub const HELPER_ARG: &str = "--corelocation-helper";
const BUNDLE_NAME: &str = "AtlasTerm.app";
const BUNDLE_ID: &str = "io.github.cycl0o0.atlasterm";
const INFO_PLIST: &str = include_str!("../../packaging/macos/Info.plist");
const DENIED_HELP: &str =
    "allow AtlasTerm in System Settings › Privacy & Security › Location Services, then press u to retry";
/// `kCLErrorDenied`
const ERROR_DENIED: isize = 1;
/// `kCLErrorLocationUnknown`: temporary, Core Location keeps trying.
const ERROR_LOCATION_UNKNOWN: isize = 0;

/// Messages from the helper to AtlasTerm, one JSON object per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    /// The permission dialog is being shown.
    Asking,
    Authorized,
    Denied,
    /// Location Services are turned off for the whole system.
    Disabled,
    Error {
        message: String,
    },
    Fix {
        lat: f64,
        lon: f64,
        accuracy: f64,
        altitude: Option<f64>,
        speed: Option<f64>,
        course: Option<f64>,
    },
}

impl Message {
    fn into_fix(self) -> Option<Fix> {
        let Message::Fix { lat, lon, accuracy, altitude, speed, course } = self else { return None };
        Some(Fix {
            position: LatLon::new(lat, lon).ok()?,
            accuracy_m: Some(accuracy),
            accuracy_estimated: false,
            altitude_m: altitude,
            speed_mps: speed,
            course_deg: course,
            source: PositionSource::System,
            provider: ProviderKind::CoreLocation,
            quality: None,
            satellites: None,
            hdop: None,
            timestamp: jiff::Timestamp::now(),
            detail: None,
        })
    }
}

// ----- AtlasTerm side -----

fn bundle_path() -> Result<PathBuf, String> {
    paths::data_dir().map(|d| d.join(BUNDLE_NAME)).ok_or_else(|| "no data directory".to_owned())
}

/// Marker recording that the current helper build was authorized, so later
/// starts can launch it in the background without taking the focus.
fn marker_path(bundle: &Path) -> PathBuf {
    bundle.join("Contents").join("authorized")
}

/// FNV-1a fingerprint of the helper executable.
fn fingerprint(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3));
    format!("{}-{hash:016x}", bytes.len())
}

/// Creates or updates `AtlasTerm.app` from the running executable. Returns
/// the bundle path and the executable's fingerprint.
fn install_helper() -> Result<(PathBuf, String), String> {
    let bundle = bundle_path()?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let binary = std::fs::read(&exe).map_err(|e| format!("cannot read {}: {e}", exe.display()))?;
    let contents = bundle.join("Contents");
    let target = contents.join("MacOS").join("atlasterm");
    let plist_path = contents.join("Info.plist");
    let plist = INFO_PLIST.replace("@VERSION@", env!("CARGO_PKG_VERSION"));
    let mut changed = false;
    if std::fs::read(&target).ok().as_deref() != Some(binary.as_slice()) {
        crate::storage::write_atomic(&target, &binary)
            .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        changed = true;
    }
    if std::fs::read_to_string(&plist_path).ok().as_deref() != Some(plist.as_str()) {
        crate::storage::write_atomic(&plist_path, plist.as_bytes()).map_err(|e| e.to_string())?;
        changed = true;
    }
    if changed {
        let _ = std::fs::remove_file(marker_path(&bundle));
        // Seal the bundle with an ad-hoc signature so that macOS can identify
        // it (and remember the user's decision).
        let output = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--identifier", BUNDLE_ID])
            .arg(&bundle)
            .output();
        match output {
            Ok(o) if o.status.success() => {}
            Ok(o) => tracing::warn!(
                target: "atlasterm::corelocation",
                stderr = %String::from_utf8_lossy(&o.stderr).trim(),
                "codesign failed"
            ),
            Err(e) => tracing::warn!(target: "atlasterm::corelocation", error = %e, "codesign unavailable"),
        }
    }
    Ok((bundle, fingerprint(&binary)))
}

/// A directory only the current user can enter, removed on drop.
struct PrivateDir(PathBuf);

impl PrivateDir {
    fn create() -> std::io::Result<PrivateDir> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let path = std::env::temp_dir().join(format!("atlasterm-{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(PrivateDir(path))
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn random_token() -> String {
    let mut bytes = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut bytes);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Waits for the helper to connect, checking `stop`.
fn accept(listener: &UnixListener, timeout: Duration, stop: &AtomicBool) -> Result<Option<UnixStream>, ProviderError> {
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, _)) => return Ok(Some(stream)),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if stop.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                if Instant::now() > deadline {
                    return Err(ProviderError::Unavailable("the AtlasTerm location helper did not start".into()));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(ProviderError::Unavailable(format!("location helper connection failed: {e}"))),
        }
    }
}

enum Session {
    /// The helper needs to show the dialog but was started in the
    /// background: start it again in the foreground.
    NeedsForeground,
    Stopped,
}

/// Runs Core Location until `stop` is set or access is refused.
pub fn run(sink: Sink, stop: Arc<AtomicBool>) -> Result<(), ProviderError> {
    let status = |s: ProviderStatus| sink(LocationEvent::Status { provider: ProviderKind::CoreLocation, status: s });
    status(ProviderStatus::Connecting("starting the AtlasTerm location helper".into()));
    let (bundle, print) =
        install_helper().map_err(|e| ProviderError::Unavailable(format!("cannot install the location helper: {e}")))?;
    let marker = marker_path(&bundle);
    let mut background = std::fs::read_to_string(&marker).is_ok_and(|m| m == print);
    loop {
        match session(&bundle, background, &sink, &stop)? {
            Session::Stopped => return Ok(()),
            Session::NeedsForeground if background => {
                let _ = std::fs::remove_file(&marker);
                background = false;
            }
            Session::NeedsForeground => {
                return Err(ProviderError::Unavailable("macOS did not show the location permission dialog".into()));
            }
        }
    }
}

fn session(bundle: &Path, background: bool, sink: &Sink, stop: &AtomicBool) -> Result<Session, ProviderError> {
    let status = |s: ProviderStatus| sink(LocationEvent::Status { provider: ProviderKind::CoreLocation, status: s });
    let unavailable = |e: std::io::Error| ProviderError::Unavailable(format!("location helper: {e}"));
    let dir = PrivateDir::create().map_err(unavailable)?;
    let socket = dir.0.join("loc.sock");
    let listener = UnixListener::bind(&socket).map_err(unavailable)?;
    listener.set_nonblocking(true).map_err(unavailable)?;
    let token = random_token();
    let mut open = Command::new("/usr/bin/open");
    open.arg("-n");
    if background {
        open.arg("-g");
    }
    let output = open
        .arg("-a")
        .arg(bundle)
        .arg("--args")
        .arg(HELPER_ARG)
        .arg(&socket)
        .arg(&token)
        .output()
        .map_err(|e| ProviderError::Unavailable(format!("cannot run open: {e}")))?;
    if !output.status.success() {
        return Err(ProviderError::Unavailable(format!(
            "cannot start the location helper (a graphical login session is required): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let Some(stream) = accept(&listener, Duration::from_secs(20), stop)? else {
        return Ok(Session::Stopped);
    };
    stream.set_nonblocking(false).map_err(unavailable)?;
    stream.set_read_timeout(Some(Duration::from_millis(500))).map_err(unavailable)?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut authenticated = false;
    let marker = marker_path(bundle);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(Session::Stopped);
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return Err(ProviderError::Unavailable("the location helper stopped".into())),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(e) => return Err(unavailable(e)),
        }
        if !authenticated {
            if line.trim() != token {
                return Err(ProviderError::Unavailable("unexpected connection on the helper socket".into()));
            }
            authenticated = true;
            continue;
        }
        let Ok(message) = serde_json::from_str::<Message>(&line) else { continue };
        match message {
            Message::Asking if background => return Ok(Session::NeedsForeground),
            Message::Asking => status(ProviderStatus::Connecting(
                "answer the macOS dialog asking to let AtlasTerm use your location".into(),
            )),
            Message::Authorized => {
                let print = std::fs::read(bundle.join("Contents/MacOS/atlasterm")).map(|b| fingerprint(&b));
                if let Ok(print) = print {
                    let _ = std::fs::write(&marker, print);
                }
                status(ProviderStatus::WaitingForFix);
            }
            Message::Denied => {
                let _ = std::fs::remove_file(&marker);
                return Err(ProviderError::Denied(DENIED_HELP.into()));
            }
            Message::Disabled => {
                return Err(ProviderError::Unavailable(
                    "Location Services are turned off (System Settings › Privacy & Security)".into(),
                ));
            }
            Message::Error { message } => status(ProviderStatus::Failed(message)),
            fix @ Message::Fix { .. } => {
                if let Some(fix) = fix.into_fix() {
                    sink(LocationEvent::Fix(fix));
                }
            }
        }
    }
}

// ----- Helper side (runs inside AtlasTerm.app) -----

type Writer = Arc<Mutex<UnixStream>>;

fn send(writer: &Writer, message: &Message) {
    let mut line = serde_json::to_string(message).expect("message serializes");
    line.push('\n');
    let ok = writer.lock().map(|mut w| w.write_all(line.as_bytes()).is_ok()).unwrap_or(false);
    if !ok {
        // AtlasTerm is gone.
        std::process::exit(0);
    }
}

struct Ivars {
    writer: Writer,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class does
    // not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "AtlasTermLocationDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl CLLocationManagerDelegate for Delegate {
        #[unsafe(method(locationManager:didUpdateLocations:))]
        fn did_update_locations(&self, _manager: &CLLocationManager, locations: &NSArray<CLLocation>) {
            if let Some(location) = locations.lastObject()
                && let Some(message) = fix_message(&location)
            {
                send(&self.ivars().writer, &message);
            }
        }

        #[unsafe(method(locationManager:didFailWithError:))]
        fn did_fail(&self, _manager: &CLLocationManager, error: &NSError) {
            match error.code() {
                ERROR_DENIED => {
                    send(&self.ivars().writer, &Message::Denied);
                    std::process::exit(0);
                }
                ERROR_LOCATION_UNKNOWN => {}
                _ => send(&self.ivars().writer, &Message::Error { message: error.localizedDescription().to_string() }),
            }
        }

        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn did_change_authorization(&self, manager: &CLLocationManager) {
            // SAFETY: plain property read on the main thread.
            let status = unsafe { manager.authorizationStatus() };
            if status == CLAuthorizationStatus::AuthorizedAlways || status == CLAuthorizationStatus::AuthorizedWhenInUse
            {
                send(&self.ivars().writer, &Message::Authorized);
                // Give the keyboard back to the terminal after the dialog.
                if let Some(mtm) = MainThreadMarker::new() {
                    NSApplication::sharedApplication(mtm).hide(None);
                }
            } else if status == CLAuthorizationStatus::Denied || status == CLAuthorizationStatus::Restricted {
                send(&self.ivars().writer, &Message::Denied);
                std::process::exit(0);
            }
        }
    }
);

impl Delegate {
    fn new(writer: Writer) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars { writer });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

fn fix_message(location: &CLLocation) -> Option<Message> {
    // SAFETY: simple property getters of an immutable CLLocation.
    let (coordinate, accuracy, altitude, vertical, speed, course) = unsafe {
        (
            location.coordinate(),
            location.horizontalAccuracy(),
            location.altitude(),
            location.verticalAccuracy(),
            location.speed(),
            location.course(),
        )
    };
    // A negative horizontal accuracy marks an invalid coordinate.
    (accuracy >= 0.0).then_some(Message::Fix {
        lat: coordinate.latitude,
        lon: coordinate.longitude,
        accuracy,
        altitude: (vertical >= 0.0).then_some(altitude),
        speed: (speed >= 0.0).then_some(speed),
        course: (course >= 0.0).then_some(course),
    })
}

/// Entry point of the helper application. Returns the process exit code.
pub fn helper_main(socket: &str, token: &str) -> u8 {
    let Some(mtm) = MainThreadMarker::new() else { return 2 };
    let Ok(stream) = UnixStream::connect(socket) else { return 1 };
    let Ok(reader) = stream.try_clone() else { return 1 };
    let writer: Writer = Arc::new(Mutex::new(stream));
    if writer.lock().map(|mut w| writeln!(w, "{token}").is_err()).unwrap_or(true) {
        return 1;
    }
    // Exit as soon as AtlasTerm closes the connection.
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; 64];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => std::process::exit(0),
                Ok(_) => {}
            }
        }
    });

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // SAFETY: class method without preconditions.
    if !unsafe { CLLocationManager::locationServicesEnabled_class() } {
        send(&writer, &Message::Disabled);
        return 0;
    }
    let delegate = Delegate::new(writer.clone());
    // SAFETY: the manager is created and used on the main thread, whose run
    // loop (NSApplication::run below) delivers the delegate callbacks; the
    // delegate lives until the process exits.
    let manager = unsafe { CLLocationManager::new() };
    unsafe {
        manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        manager.setDesiredAccuracy(kCLLocationAccuracyBest);
        manager.setDistanceFilter(2.0);
    }
    let status = unsafe { manager.authorizationStatus() };
    if status == CLAuthorizationStatus::Denied || status == CLAuthorizationStatus::Restricted {
        send(&writer, &Message::Denied);
        return 0;
    }
    if status == CLAuthorizationStatus::NotDetermined {
        send(&writer, &Message::Asking);
        // The dialog is only shown to the active application.
        if app.respondsToSelector(sel!(activate)) {
            app.activate();
        } else {
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
        unsafe { manager.requestWhenInUseAuthorization() };
    } else {
        send(&writer, &Message::Authorized);
    }
    unsafe { manager.startUpdatingLocation() };
    app.run();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_round_trip() {
        let fix =
            Message::Fix { lat: 44.8378, lon: -0.5792, accuracy: 35.0, altitude: None, speed: Some(1.2), course: None };
        let line = serde_json::to_string(&fix).unwrap();
        assert!(line.contains("\"type\":\"fix\""));
        let back: Message = serde_json::from_str(&line).unwrap();
        let fix = back.into_fix().unwrap();
        assert_eq!(fix.position, LatLon { lat: 44.8378, lon: -0.5792 });
        assert_eq!(fix.accuracy_m, Some(35.0));
        assert_eq!(fix.provider, ProviderKind::CoreLocation);
        assert_eq!(serde_json::from_str::<Message>(r#"{"type":"denied"}"#).unwrap(), Message::Denied);
        assert!(Message::Asking.into_fix().is_none());
    }

    #[test]
    fn fingerprints_differ() {
        assert_ne!(fingerprint(b"abc"), fingerprint(b"abd"));
        assert!(fingerprint(b"abc").starts_with("3-"));
    }
}

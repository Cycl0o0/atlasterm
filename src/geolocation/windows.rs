// SPDX-License-Identifier: AGPL-3.0-only
//! Windows location service (`Windows.Devices.Geolocation`).
//!
//! Desktop applications need "Location services" and "Let desktop apps
//! access your location" enabled in Settings › Privacy & security ›
//! Location.

use crate::geolocation::{Fix, LocationEvent, PositionSource, ProviderError, ProviderKind, ProviderStatus, Sink};
use crate::utils::LatLon;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Devices::Geolocation::{
    GeolocationAccessStatus, Geolocator, Geoposition, PositionAccuracy, PositionSource as WinSource,
};

const DENIED_HELP: &str = "turn on Location services and \"Let desktop apps access your location\" in Settings › Privacy & security › Location";
/// `E_ACCESSDENIED`
const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
const POLL: Duration = Duration::from_secs(5);

fn to_fix(position: &Geoposition) -> Option<Fix> {
    let coordinate = position.Coordinate().ok()?;
    let basic = coordinate.Point().ok()?.Position().ok()?;
    let position = LatLon::new(basic.Latitude, basic.Longitude).ok()?;
    let source = match coordinate.PositionSource() {
        Ok(WinSource::Satellite) => PositionSource::Satellite,
        Ok(WinSource::WiFi) => PositionSource::Wifi,
        Ok(WinSource::Cellular) => PositionSource::Cellular,
        Ok(WinSource::IPAddress) => PositionSource::IpAddress,
        _ => PositionSource::System,
    };
    let positive = |v: f64| v.is_finite() && v >= 0.0;
    Some(Fix {
        position,
        accuracy_m: coordinate.Accuracy().ok().filter(|a| positive(*a)),
        accuracy_estimated: false,
        altitude_m: coordinate
            .AltitudeAccuracy()
            .ok()
            .and_then(|r| r.Value().ok())
            .filter(|a| positive(*a))
            .map(|_| basic.Altitude),
        speed_mps: coordinate.Speed().ok().and_then(|r| r.Value().ok()).filter(|v| positive(*v)),
        course_deg: coordinate.Heading().ok().and_then(|r| r.Value().ok()).filter(|v| positive(*v)),
        source,
        provider: ProviderKind::WindowsLocation,
        quality: None,
        satellites: None,
        hdop: None,
        timestamp: jiff::Timestamp::now(),
        detail: None,
    })
}

/// Polls the location service until `stop` is set or access is refused.
pub fn run(sink: Sink, stop: Arc<AtomicBool>) -> Result<(), ProviderError> {
    let status = |s: ProviderStatus| sink(LocationEvent::Status { provider: ProviderKind::WindowsLocation, status: s });
    status(ProviderStatus::Connecting("Windows location service".into()));
    let access = Geolocator::RequestAccessAsync()
        .and_then(|op| op.join())
        .map_err(|e| ProviderError::Unavailable(format!("Windows location service: {}", e.message())))?;
    if access == GeolocationAccessStatus::Denied {
        return Err(ProviderError::Denied(DENIED_HELP.into()));
    }
    if access != GeolocationAccessStatus::Allowed {
        return Err(ProviderError::Unavailable("Windows did not grant location access".into()));
    }
    let locator = Geolocator::new()
        .map_err(|e| ProviderError::Unavailable(format!("cannot create Geolocator: {}", e.message())))?;
    // Best effort: high accuracy uses GNSS when the device has it.
    let _ = locator.SetDesiredAccuracy(PositionAccuracy::High);
    status(ProviderStatus::WaitingForFix);
    while !stop.load(Ordering::Relaxed) {
        match locator.GetGeopositionAsync().and_then(|op| op.join()) {
            Ok(position) => {
                if let Some(fix) = to_fix(&position) {
                    sink(LocationEvent::Fix(fix));
                }
            }
            Err(e) if e.code().0 == E_ACCESSDENIED => return Err(ProviderError::Denied(DENIED_HELP.into())),
            Err(e) => status(ProviderStatus::Failed(e.message())),
        }
        let mut waited = Duration::ZERO;
        while waited < POLL && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
            waited += Duration::from_millis(200);
        }
    }
    Ok(())
}

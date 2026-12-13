// SPDX-License-Identifier: AGPL-3.0-only
//! GeoClue 2 (Linux location service) over the D-Bus system bus.
//!
//! GeoClue asks the desktop's location agent (GNOME, KDE) for permission
//! and applies the system's privacy settings. Without an agent, an
//! administrator must allow AtlasTerm in `/etc/geoclue/geoclue.conf`
//! (see `packaging/linux/geoclue-atlasterm.conf`).

use crate::geolocation::{Fix, LocationEvent, PositionSource, ProviderError, ProviderKind, ProviderStatus, Sink};
use crate::utils::LatLon;
use futures::StreamExt;
use std::time::Duration;
use zbus::{ObjectPath, OwnedObjectPath, proxy};

/// Desktop file id (`atlasterm.desktop`), used by GeoClue to identify and
/// authorize the application.
pub const DESKTOP_ID: &str = "atlasterm";
/// `GCLUE_ACCURACY_LEVEL_EXACT`.
const ACCURACY_EXACT: u32 = 8;

#[proxy(
    interface = "org.freedesktop.GeoClue2.Manager",
    default_service = "org.freedesktop.GeoClue2",
    default_path = "/org/freedesktop/GeoClue2/Manager"
)]
trait Manager {
    fn get_client(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.GeoClue2.Client",
    default_service = "org.freedesktop.GeoClue2",
    assume_defaults = false
)]
trait Client {
    fn start(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn set_desktop_id(&self, id: &str) -> zbus::Result<()>;

    #[zbus(property)]
    fn set_requested_accuracy_level(&self, level: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn location_updated(&self, old: ObjectPath<'_>, new: ObjectPath<'_>) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.freedesktop.GeoClue2.Location",
    default_service = "org.freedesktop.GeoClue2",
    assume_defaults = false
)]
trait Location {
    #[zbus(property)]
    fn latitude(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn longitude(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn accuracy(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn altitude(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn speed(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn heading(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn description(&self) -> zbus::Result<String>;
}

fn classify(context: &str, error: zbus::Error) -> ProviderError {
    let text = error.to_string();
    if text.contains("AccessDenied") || text.contains("NotAuthorized") {
        ProviderError::Denied(format!(
            "GeoClue refused access ({text}). Allow AtlasTerm in the desktop privacy settings, \
             or add an [{DESKTOP_ID}] section to /etc/geoclue/geoclue.conf"
        ))
    } else if text.contains("ServiceUnknown") || text.contains("NameHasNoOwner") {
        ProviderError::Unavailable("the GeoClue service is not installed or not running".into())
    } else {
        ProviderError::Unavailable(format!("{context}: {text}"))
    }
}

/// Converts GeoClue's "unknown" sentinels (negative or -DBL_MAX) to `None`.
fn known(value: zbus::Result<f64>, allow_negative: bool) -> Option<f64> {
    value.ok().filter(|v| v.is_finite() && v.abs() < 1e300 && (allow_negative || *v >= 0.0))
}

fn source_from_description(description: &str) -> PositionSource {
    let d = description.to_ascii_lowercase();
    if d.contains("gps") || d.contains("gnss") || d.contains("nmea") {
        PositionSource::Satellite
    } else if d.contains("wifi") || d.contains("wi-fi") {
        PositionSource::Wifi
    } else if d.contains("cell") || d.contains("3g") || d.contains("modem") {
        PositionSource::Cellular
    } else if d.contains("ip") {
        PositionSource::IpAddress
    } else {
        PositionSource::System
    }
}

/// Streams GeoClue locations until the service stops or refuses access.
pub async fn run(sink: Sink) -> Result<(), ProviderError> {
    let status = |s: ProviderStatus| sink(LocationEvent::Status { provider: ProviderKind::GeoClue, status: s });
    status(ProviderStatus::Connecting("D-Bus system bus".into()));
    let conn = zbus::Connection::system()
        .await
        .map_err(|e| ProviderError::Unavailable(format!("cannot connect to the D-Bus system bus: {e}")))?;
    let manager = ManagerProxy::new(&conn).await.map_err(|e| classify("GeoClue manager", e))?;
    // GeoClue holds the reply until the desktop's location agent (if any)
    // has registered; say so instead of looking stuck.
    let get_client = manager.get_client();
    tokio::pin!(get_client);
    let path = tokio::select! {
        result = &mut get_client => result,
        _ = tokio::time::sleep(Duration::from_secs(3)) => {
            status(ProviderStatus::Connecting(
                "waiting for GeoClue: it answers once a location agent runs in your session \
                 (desktops start one; see packaging/linux/geoclue-atlasterm.conf otherwise)"
                    .into(),
            ));
            get_client.await
        }
    }
    .map_err(|e| classify("GeoClue GetClient", e))?;
    let client = ClientProxy::builder(&conn).path(path).build().await.map_err(|e| classify("GeoClue client", e))?;
    client.set_desktop_id(DESKTOP_ID).await.map_err(|e| classify("setting DesktopId", e))?;
    client
        .set_requested_accuracy_level(ACCURACY_EXACT)
        .await
        .map_err(|e| classify("setting RequestedAccuracyLevel", e))?;
    let mut updates = client.receive_location_updated().await.map_err(|e| classify("subscribing", e))?;
    client.start().await.map_err(|e| classify("starting GeoClue", e))?;
    status(ProviderStatus::WaitingForFix);
    while let Some(signal) = updates.next().await {
        let Ok(args) = signal.args() else { continue };
        let location = match LocationProxy::builder(&conn).path(args.new().to_owned()).build().await {
            Ok(l) => l,
            Err(e) => {
                status(ProviderStatus::Failed(format!("cannot read location: {e}")));
                continue;
            }
        };
        let (Ok(lat), Ok(lon)) = (location.latitude().await, location.longitude().await) else {
            continue;
        };
        let Ok(position) = LatLon::new(lat, lon) else { continue };
        let description = crate::utils::plain_text(&location.description().await.unwrap_or_default());
        sink(LocationEvent::Fix(Fix {
            position,
            accuracy_m: known(location.accuracy().await, false),
            accuracy_estimated: false,
            altitude_m: known(location.altitude().await, true),
            speed_mps: known(location.speed().await, false),
            course_deg: known(location.heading().await, false),
            source: source_from_description(&description),
            provider: ProviderKind::GeoClue,
            quality: None,
            satellites: None,
            hdop: None,
            timestamp: jiff::Timestamp::now(),
            detail: (!description.is_empty()).then_some(description),
        }));
    }
    Err(ProviderError::Unavailable("GeoClue stopped sending locations".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentinels_and_sources() {
        assert_eq!(known(Ok(-1.0), false), None);
        assert_eq!(known(Ok(-f64::MAX), true), None);
        assert_eq!(known(Ok(-12.5), true), Some(-12.5));
        assert_eq!(known(Ok(3.0), false), Some(3.0));
        assert_eq!(source_from_description("GPS"), PositionSource::Satellite);
        assert_eq!(source_from_description("WiFi"), PositionSource::Wifi);
        assert_eq!(source_from_description("Static"), PositionSource::System);
    }
}

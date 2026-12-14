// SPDX-License-Identifier: AGPL-3.0-only
//! One position, for commands that need "here": runs the location providers
//! until a fix arrives or time runs out.

use crate::config::GeolocationConfig;
use crate::geolocation::{Fix, LocationEvent, LocationService, ProviderChoice, Sink};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// After an approximate fix, a precise one is awaited this much longer.
const PRECISE_GRACE: Duration = Duration::from_secs(3);

/// The current position from `choice`, waiting at most `wait`. A precise fix
/// is returned as soon as it arrives; an approximate one (IP-based) only if
/// `precise_only` is off and nothing better follows shortly.
pub async fn current(
    choice: ProviderChoice,
    config: GeolocationConfig,
    network_timeout: Duration,
    wait: Duration,
    precise_only: bool,
) -> Result<Fix, String> {
    if choice == ProviderChoice::None {
        return Err("geolocation is turned off (geolocation.provider = \"none\")".into());
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let sink: Sink = Arc::new(move |event| {
        let _ = tx.send(event);
    });
    let service = LocationService::start(choice, config, network_timeout, sink);
    let mut deadline = tokio::time::Instant::now() + wait;
    let mut approximate: Option<Fix> = None;
    let mut statuses = BTreeMap::new();
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        match event {
            LocationEvent::Fix(fix) if !fix.is_approximate() => {
                service.stop();
                return Ok(fix);
            }
            LocationEvent::Fix(fix) => {
                if approximate.is_none() && !precise_only {
                    deadline = deadline.min(tokio::time::Instant::now() + PRECISE_GRACE);
                }
                approximate = Some(fix);
            }
            LocationEvent::Status { provider, status } => {
                statuses.insert(provider, status);
            }
        }
    }
    service.stop();
    match approximate {
        Some(fix) if !precise_only => Ok(fix),
        _ => {
            let why: Vec<String> = statuses.iter().map(|(p, s)| format!("{}: {}", p.label(), s.label())).collect();
            let kind = if precise_only { "precise position" } else { "position" };
            Err(if why.is_empty() {
                format!("no {kind} within {} s", wait.as_secs())
            } else {
                format!("no {kind} within {} s ({})", wait.as_secs(), why.join("; "))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::LatLon;

    #[tokio::test]
    async fn manual_and_missing_positions() {
        let config = GeolocationConfig {
            manual_location: Some(LatLon { lat: 44.8378, lon: -0.5792 }),
            ..GeolocationConfig::default()
        };
        let fix = current(ProviderChoice::Manual, config.clone(), Duration::from_secs(1), Duration::from_secs(2), true)
            .await
            .unwrap();
        assert_eq!(fix.position, LatLon { lat: 44.8378, lon: -0.5792 });
        let none = GeolocationConfig { manual_location: None, ..config };
        let err = current(ProviderChoice::Manual, none, Duration::from_secs(1), Duration::from_millis(300), false)
            .await
            .unwrap_err();
        assert!(err.contains("no manual position"), "{err}");
        let off = current(
            ProviderChoice::None,
            GeolocationConfig::default(),
            Duration::from_secs(1),
            Duration::from_secs(1),
            false,
        );
        assert!(off.await.unwrap_err().contains("turned off"));
    }
}

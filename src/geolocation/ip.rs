// SPDX-License-Identifier: AGPL-3.0-only
//! Approximate position from the public IP address, using an
//! Ichnaea-compatible geolocation service (BeaconDB by default).
//!
//! Only `{"considerIp": true}` is sent: no Wi-Fi or cell data. The result
//! is city-level at best and is always labelled as approximate.

use crate::api::mapbox::{ApiError, error_from_response, http_client, map_reqwest_error};
use crate::geolocation::{Fix, LocationEvent, PositionSource, ProviderKind, ProviderStatus, Sink};
use crate::utils::LatLon;
use serde::Deserialize;
use std::time::Duration;

/// How often the IP position is refreshed.
const REFRESH: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Deserialize)]
struct Response {
    location: Location,
    accuracy: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct Location {
    lat: f64,
    lng: f64,
}

/// Host name of the service, for display.
pub fn service_name(endpoint: &str) -> String {
    endpoint.trim_start_matches("https://").split('/').next().unwrap_or(endpoint).to_owned()
}

fn parse(body: &[u8], service: &str) -> Result<Fix, ApiError> {
    let r: Response = serde_json::from_slice(body).map_err(|e| ApiError::InvalidResponse(e.to_string()))?;
    let position = LatLon::new(r.location.lat, r.location.lng).map_err(|e| ApiError::InvalidResponse(e.to_string()))?;
    Ok(Fix {
        position,
        accuracy_m: r.accuracy.filter(|a| a.is_finite() && *a > 0.0),
        accuracy_estimated: false,
        altitude_m: None,
        speed_mps: None,
        course_deg: None,
        source: PositionSource::IpAddress,
        provider: ProviderKind::Ip,
        quality: None,
        satellites: None,
        hdop: None,
        timestamp: jiff::Timestamp::now(),
        detail: Some(format!("{service} (IP address lookup)")),
    })
}

/// Looks up the position once.
pub async fn locate(endpoint: &str, timeout: Duration) -> Result<Fix, ApiError> {
    let client = http_client(timeout)?;
    let response = client
        .post(endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(r#"{"considerIp":true}"#)
        .send()
        .await
        .map_err(map_reqwest_error)?;
    if !response.status().is_success() {
        return Err(error_from_response(response).await);
    }
    let body = response.bytes().await.map_err(map_reqwest_error)?;
    parse(&body, &service_name(endpoint))
}

/// Publishes the IP position now and every 30 minutes.
pub async fn run(endpoint: String, timeout: Duration, sink: Sink) {
    let status = |s: ProviderStatus| sink(LocationEvent::Status { provider: ProviderKind::Ip, status: s });
    loop {
        status(ProviderStatus::Connecting(service_name(&endpoint)));
        let wait = match locate(&endpoint, timeout).await {
            Ok(fix) => {
                sink(LocationEvent::Fix(fix));
                REFRESH
            }
            Err(e) => {
                status(ProviderStatus::Failed(format!("IP lookup failed: {e}")));
                Duration::from_secs(60)
            }
        };
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn parses_ichnaea_response() {
        let fix =
            parse(br#"{"location":{"lat":44.84,"lng":-0.58},"accuracy":25000,"fallback":"ipf"}"#, "api.beacondb.net")
                .unwrap();
        assert_eq!(fix.position, LatLon { lat: 44.84, lon: -0.58 });
        assert_eq!(fix.accuracy_m, Some(25_000.0));
        assert_eq!(fix.source, PositionSource::IpAddress);
        assert!(fix.is_approximate());
        assert!(parse(br#"{"location":{"lat":144,"lng":0}}"#, "x").is_err());
        assert!(parse(b"{}", "x").is_err());
        assert_eq!(service_name("https://api.beacondb.net/v1/geolocate"), "api.beacondb.net");
    }

    #[tokio::test]
    async fn queries_the_service() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/geolocate"))
            .and(body_json(serde_json::json!({"considerIp": true})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "location": {"lat": 48.85, "lng": 2.35}, "accuracy": 20000.0
            })))
            .mount(&server)
            .await;
        let fix = locate(&format!("{}/v1/geolocate", server.uri()), Duration::from_secs(5)).await.unwrap();
        assert_eq!(fix.position, LatLon { lat: 48.85, lon: 2.35 });

        let failing = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_json(serde_json::json!({"error": {"code": 404, "message": "Not found"}})),
            )
            .mount(&failing)
            .await;
        let err = locate(&format!("{}/v1/geolocate", failing.uri()), Duration::from_secs(5)).await.unwrap_err();
        assert!(matches!(err, ApiError::NotFound(_)));
    }
}

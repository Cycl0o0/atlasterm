// SPDX-License-Identifier: AGPL-3.0-only
//! HTTP client for the HERE location services.
//!
//! Each HERE service has its own host. All of them take the API key as the
//! `apiKey` query parameter, which is added at send time and never appears
//! in logs or error messages.

pub mod categories;
pub mod copyright;
pub mod polyline;
pub mod routing;
pub mod search;

use crate::api::key::ApiKey;
use crate::api::mapbox::{
    ApiError, BinaryResponse, binary_from, check_base_url, failure_of, http_client, json_from, loggable_path,
    map_reqwest_error, service_error, snippet,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::sync::Arc;
use std::time::Duration;

/// The HERE services AtlasTerm uses, each on its own host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// Raster Tile API v3 and its metadata (copyright notices).
    Maps,
    /// Vector Tile API v2.
    Vector,
    /// Geocoding and Search API v7, one host per endpoint.
    Discover,
    Browse,
    ReverseGeocode,
    /// Routing API v8.
    Router,
}

impl Host {
    fn url(self) -> &'static str {
        match self {
            Host::Maps => "https://maps.hereapi.com",
            Host::Vector => "https://vector.hereapi.com",
            Host::Discover => "https://discover.search.hereapi.com",
            Host::Browse => "https://browse.search.hereapi.com",
            Host::ReverseGeocode => "https://revgeocode.search.hereapi.com",
            Host::Router => "https://router.hereapi.com",
        }
    }
}

/// Client for the HERE APIs. Cheap to clone.
#[derive(Clone)]
pub struct HereClient {
    http: reqwest::Client,
    key: ApiKey,
    /// One address for every service, instead of HERE's hosts (tests).
    base: Option<Arc<str>>,
}

impl std::fmt::Debug for HereClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HereClient").field("base", &self.base).field("key", &self.key).finish()
    }
}

impl HereClient {
    pub fn new(key: ApiKey, timeout: Duration) -> Result<Self, ApiError> {
        Ok(Self { http: http_client(timeout)?, key, base: None })
    }

    /// Sends every request to `base` instead of HERE's hosts. Only HTTPS is
    /// accepted, except for loopback addresses, which the test suite uses
    /// for its mock server.
    pub fn with_base_url(key: ApiKey, timeout: Duration, base: &str) -> Result<Self, ApiError> {
        let base = base.trim_end_matches('/');
        check_base_url(base)?;
        Ok(Self { http: http_client(timeout)?, key, base: Some(Arc::from(base)) })
    }

    pub fn key(&self) -> &ApiKey {
        &self.key
    }

    async fn get(&self, host: Host, path: &str, query: &[(&str, String)]) -> Result<reqwest::Response, ApiError> {
        let url = format!("{}{}", self.base.as_deref().unwrap_or(host.url()), path);
        let logged = loggable_path(path);
        tracing::debug!(target: "atlasterm::api", service = "here", path = %logged, "GET");
        let response = self
            .http
            .get(&url)
            .query(query)
            .query(&[("apiKey", self.key.expose())])
            .send()
            .await
            .map_err(map_reqwest_error)?;
        if response.status().is_success() {
            Ok(response)
        } else {
            let error = error_from(response).await.map_text(|text| self.key.scrub(text));
            tracing::warn!(target: "atlasterm::api", service = "here", path = %logged, %error, "request failed");
            Err(error)
        }
    }

    /// GET returning JSON.
    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        host: Host,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, ApiError> {
        json_from(self.get(host, path, query).await?, path).await
    }

    /// GET returning binary content of the expected media type family.
    pub(crate) async fn get_binary(
        &self,
        host: Host,
        path: &str,
        query: &[(&str, String)],
        expected_type: &str,
    ) -> Result<BinaryResponse, ApiError> {
        binary_from(self.get(host, path, query).await?, expected_type).await
    }

    /// Checks the key with the smallest request that needs one: the vector
    /// tile of the whole world at zoom 0. (The metadata endpoints answer
    /// without a key.)
    pub async fn validate_key(&self) -> Result<(), ApiError> {
        self.get_binary(Host::Vector, "/v2/vectortiles/base/mc/0/0/0/omv", &[], "application/").await.map(|_| ())
    }
}

/// Converts an unsuccessful response into an [`ApiError`]. The gateway
/// answers `{"error", "error_description"}`; the services answer
/// `{"title", "cause", "action"}`.
async fn error_from(response: reqwest::Response) -> ApiError {
    let (status, retry_after, body) = failure_of(response).await;
    #[derive(Deserialize)]
    struct ErrorBody {
        error_description: Option<String>,
        error: Option<String>,
        title: Option<String>,
        cause: Option<String>,
    }
    let message = serde_json::from_str::<ErrorBody>(&body)
        .ok()
        .and_then(|b| match (b.title, b.cause) {
            (Some(title), Some(cause)) if !cause.is_empty() && cause != title => Some(format!("{title}: {cause}")),
            (Some(title), _) => Some(title),
            (None, _) => b.error_description.or(b.error),
        })
        .unwrap_or_else(|| snippet(&body, status));
    match service_error("HERE", "API key", status, retry_after, message) {
        ApiError::Unauthorized(text) => ApiError::Unauthorized(format!("{text}. Check here.api")),
        ApiError::Forbidden(text) => {
            ApiError::Forbidden(format!("{text}; check that this service is enabled for the key's app"))
        }
        other => other,
    }
}

/// Languages are IETF tags for HERE too; a bare `fr` is accepted as is.
pub(crate) fn language(tag: &str) -> String {
    tag.trim().replace('_', "-")
}

/// `lat,lng` with six decimals (about 0.1 m), as HERE writes positions.
pub(crate) fn lat_lng(p: crate::utils::LatLon) -> String {
    format!("{:.6},{:.6}", p.lat, p.lon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_plain_http() {
        let key = ApiKey::parse("Zx3kQ9-a_bCdEfGhIjKlMnOpQrStUvWxYz012345678", "HERE").unwrap();
        assert!(HereClient::with_base_url(key.clone(), Duration::from_secs(1), "http://example.com").is_err());
        let client = HereClient::with_base_url(key, Duration::from_secs(1), "http://127.0.0.1:9/").unwrap();
        assert!(!format!("{client:?}").contains("Zx3kQ9-a_bCd"));
        assert_eq!(lat_lng(crate::utils::LatLon { lat: 44.8378, lon: -0.5792 }), "44.837800,-0.579200");
        assert_eq!(language("fr_FR"), "fr-FR");
    }
}

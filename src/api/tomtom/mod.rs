// SPDX-License-Identifier: AGPL-3.0-only
//! HTTP client for TomTom's Orbis Maps APIs (map display, geocoding,
//! places search).
//!
//! The key travels in the `TomTom-Api-Key` header, never in a URL, and each
//! API's version is given with the request.

pub mod categories;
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

/// Production endpoint. All TomTom requests use HTTPS.
pub const TOMTOM_BASE_URL: &str = "https://api.tomtom.com";

/// Client for the TomTom APIs. Cheap to clone.
#[derive(Clone)]
pub struct TomTomClient {
    http: reqwest::Client,
    key: ApiKey,
    base: Arc<str>,
}

impl std::fmt::Debug for TomTomClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TomTomClient").field("base", &self.base).field("key", &self.key).finish()
    }
}

/// A request to TomTom: the path, the version of its API, and what else it
/// needs.
pub(crate) struct Request<'a> {
    pub path: &'a str,
    /// `apiVersion` of the API the path belongs to.
    pub version: u8,
    pub query: &'a [(&'a str, String)],
    /// Language of names, as an `Accept-Language` header.
    pub language: Option<&'a str>,
    /// The `Attributes` header of the Places Search API: which fields the
    /// response is to hold.
    pub attributes: Option<&'a str>,
}

impl TomTomClient {
    pub fn new(key: ApiKey, timeout: Duration) -> Result<Self, ApiError> {
        Self::with_base_url(key, timeout, TOMTOM_BASE_URL)
    }

    /// Uses another endpoint. Only HTTPS is accepted, except for loopback
    /// addresses, which the test suite uses for its mock server.
    pub fn with_base_url(key: ApiKey, timeout: Duration, base: &str) -> Result<Self, ApiError> {
        let base = base.trim_end_matches('/');
        check_base_url(base)?;
        Ok(Self { http: http_client(timeout)?, key, base: Arc::from(base) })
    }

    pub fn key(&self) -> &ApiKey {
        &self.key
    }

    async fn send(
        &self,
        request: &Request<'_>,
        body: Option<&serde_json::Value>,
    ) -> Result<reqwest::Response, ApiError> {
        let url = format!("{}{}", self.base, request.path);
        let logged = loggable_path(request.path);
        tracing::debug!(target: "atlasterm::api", service = "tomtom", path = %logged, "request");
        let mut builder = match body {
            Some(json) => self.http.post(&url).json(json),
            None => self.http.get(&url),
        };
        builder = builder
            .query(request.query)
            .header("TomTom-Api-Key", self.key.expose())
            .header("TomTom-Api-Version", request.version.to_string());
        if let Some(language) = request.language {
            builder = builder.header(reqwest::header::ACCEPT_LANGUAGE, language);
        }
        if let Some(attributes) = request.attributes {
            builder = builder.header("Attributes", attributes);
        }
        let response = builder.send().await.map_err(map_reqwest_error)?;
        if response.status().is_success() {
            Ok(response)
        } else {
            let error = error_from(response).await.map_text(|text| self.key.scrub(text));
            tracing::warn!(target: "atlasterm::api", service = "tomtom", path = %logged, %error, "request failed");
            Err(error)
        }
    }

    /// GET returning JSON.
    pub(crate) async fn get_json<T: DeserializeOwned>(&self, request: &Request<'_>) -> Result<T, ApiError> {
        json_from(self.send(request, None).await?, request.path).await
    }

    /// POST of a JSON body, returning JSON.
    pub(crate) async fn post_json<T: DeserializeOwned>(
        &self,
        request: &Request<'_>,
        body: &serde_json::Value,
    ) -> Result<T, ApiError> {
        json_from(self.send(request, Some(body)).await?, request.path).await
    }

    /// GET returning binary content of the expected media type family.
    pub(crate) async fn get_binary(
        &self,
        request: &Request<'_>,
        expected_type: &str,
    ) -> Result<BinaryResponse, ApiError> {
        binary_from(self.send(request, None).await?, expected_type).await
    }

    /// The copyright caption to show with the maps, from the Copyrights
    /// API. It is only given to a valid key, and asking costs nothing: this
    /// is also how the key is checked.
    pub async fn caption(&self) -> Result<String, ApiError> {
        #[derive(Deserialize)]
        struct Caption {
            #[serde(rename = "copyrightsCaption")]
            caption: String,
        }
        let request = Request {
            path: "/maps/orbis/copyrights/caption.json",
            version: 1,
            query: &[],
            language: None,
            attributes: None,
        };
        let reply: Caption = self.get_json(&request).await?;
        let caption: String = crate::utils::plain_text(&reply.caption).chars().take(120).collect();
        if caption.is_empty() {
            return Err(ApiError::InvalidResponse("empty copyright caption".into()));
        }
        Ok(caption)
    }
}

/// Converts an unsuccessful response into an [`ApiError`]. TomTom answers
/// `{"detailedError": {"code", "message"}}`, older services also
/// `{"errorText"}`.
async fn error_from(response: reqwest::Response) -> ApiError {
    let (status, retry_after, body) = failure_of(response).await;
    #[derive(Deserialize)]
    struct Detailed {
        message: Option<String>,
        code: Option<String>,
    }
    #[derive(Deserialize)]
    struct ErrorBody {
        #[serde(rename = "detailedError")]
        detailed: Option<Detailed>,
        #[serde(rename = "errorText")]
        text: Option<String>,
    }
    let message = serde_json::from_str::<ErrorBody>(&body)
        .ok()
        .and_then(|b| b.detailed.and_then(|d| d.message.or(d.code)).or(b.text))
        .unwrap_or_else(|| snippet(&body, status));
    match service_error("TomTom", "API key", status, retry_after, message) {
        ApiError::Unauthorized(text) => ApiError::Unauthorized(format!("{text}. Check tomtom.api")),
        ApiError::Forbidden(text) => {
            ApiError::Forbidden(format!("{text}; check that this API is enabled for the key and its allowance"))
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_plain_http() {
        let key = ApiKey::parse("AbCdEfGhIjKlMnOpQrStUvWxYz012345", "TomTom").unwrap();
        assert!(TomTomClient::with_base_url(key.clone(), Duration::from_secs(1), "http://example.com").is_err());
        let client = TomTomClient::with_base_url(key, Duration::from_secs(1), "http://127.0.0.1:9/").unwrap();
        assert!(!format!("{client:?}").contains("AbCdEfGhIjKl"));
    }
}

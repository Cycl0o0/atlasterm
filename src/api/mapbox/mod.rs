// SPDX-License-Identifier: AGPL-3.0-only
//! HTTP client for the Mapbox web services.

#[cfg(any(target_os = "android", test))]
pub mod roots;
pub mod token;

pub use token::{AccessToken, TokenError, TokenKind};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::sync::Arc;
use std::time::Duration;

/// Production endpoint. All Mapbox requests use HTTPS.
pub const MAPBOX_BASE_URL: &str = "https://api.mapbox.com";

/// Largest response body accepted (tiles at @2x are well below this).
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Errors from Mapbox (or other HTTP) services, phrased for end users.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ApiError {
    #[error("Mapbox rejected the access token ({0}). Check mapbox.api")]
    Unauthorized(String),
    #[error("Mapbox denied access ({0}); check the token's scopes and URL restrictions")]
    Forbidden(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("rate limit reached; retry in {0} s")]
    RateLimited(u64),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("service error (HTTP {status}): {message}")]
    Server { status: u16, message: String },
    #[error("request timed out")]
    Timeout,
    #[error("network error: {0}")]
    Network(String),
    #[error("unexpected response: {0}")]
    InvalidResponse(String),
}

impl ApiError {
    /// Whether retrying later could succeed.
    pub fn is_transient(&self) -> bool {
        matches!(self, ApiError::RateLimited(_) | ApiError::Server { .. } | ApiError::Timeout | ApiError::Network(_))
    }
}

/// Builds the shared HTTP client (rustls with the `ring` provider, the
/// operating system's trust store, gzip, HTTP/2).
pub fn http_client(timeout: Duration) -> Result<reqwest::Client, ApiError> {
    http_client_builder(timeout)?.build().map_err(|e| ApiError::Network(describe_reqwest_error(e)))
}

/// The settings of [`http_client`], for clients that need more (such as not
/// following redirects).
pub fn http_client_builder(timeout: Duration) -> Result<reqwest::ClientBuilder, ApiError> {
    // `ring` is used rather than rustls' default `aws-lc-rs` backend because
    // aws-lc carries OpenSSL-licensed code, which is not compatible with the
    // AGPL. rustls flags this provider as deprecated only because ring has no
    // post-quantum key exchange. Installing twice is harmless.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let builder = reqwest::Client::builder()
        .user_agent(concat!("AtlasTerm/", env!("CARGO_PKG_VERSION"), " (+https://github.com/Cycl0o0/atlasterm)"))
        .timeout(timeout)
        .connect_timeout(timeout.min(Duration::from_secs(10)));
    // The platform verifier needs the Java runtime on Android: use the
    // system's certificate authorities directly (see `roots.rs`).
    #[cfg(target_os = "android")]
    let builder = {
        let (certs, from) = roots::load(&roots::Sources::android()).map_err(ApiError::Network)?;
        tracing::debug!(target: "atlasterm::http", certificates = certs.len(), from = %from.display(), "trust store");
        builder.tls_certs_only(certs)
    };
    Ok(builder)
}

/// Services are only reached over HTTPS; plain HTTP is accepted for loopback
/// addresses, which the tests use.
pub fn check_base_url(base: &str) -> Result<(), ApiError> {
    let loopback = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"];
    if base.starts_with("https://") || loopback.iter().any(|p| base.starts_with(p)) {
        Ok(())
    } else {
        Err(ApiError::InvalidRequest(format!("refusing non-HTTPS endpoint {base}")))
    }
}

/// Maps a transport error to an [`ApiError`] without ever exposing the URL.
pub fn map_reqwest_error(error: reqwest::Error) -> ApiError {
    if error.is_timeout() {
        ApiError::Timeout
    } else if error.is_decode() || error.is_body() {
        ApiError::InvalidResponse(describe_reqwest_error(error))
    } else {
        ApiError::Network(describe_reqwest_error(error))
    }
}

fn describe_reqwest_error(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut message = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !message.contains(&text) {
            message.push_str(": ");
            message.push_str(&text);
        }
        source = cause.source();
    }
    token::redact_url(&message)
}

/// Converts an unsuccessful HTTP response into an [`ApiError`].
pub async fn error_from_response(response: reqwest::Response) -> ApiError {
    let status = response.status().as_u16();
    let retry_after = retry_after_secs(response.headers());
    let body = response.text().await.unwrap_or_default();
    #[derive(Deserialize)]
    struct ErrorBody {
        message: Option<String>,
        code: Option<String>,
    }
    let message =
        serde_json::from_str::<ErrorBody>(&body).ok().and_then(|b| b.message.or(b.code)).unwrap_or_else(|| {
            let snippet: String = body.chars().take(160).collect();
            if snippet.trim().is_empty() { format!("HTTP {status}") } else { snippet }
        });
    let message = token::redact_url(&message);
    match status {
        401 => ApiError::Unauthorized(message),
        403 => ApiError::Forbidden(message),
        404 => ApiError::NotFound(message),
        400 | 422 => ApiError::InvalidRequest(message),
        429 => ApiError::RateLimited(retry_after.unwrap_or(60)),
        _ => ApiError::Server { status, message },
    }
}

fn retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    if let Some(v) = headers.get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()) {
        return v.trim().parse().ok();
    }
    // Mapbox reports the reset time as a Unix timestamp.
    let reset: u64 = headers.get("x-rate-limit-reset")?.to_str().ok()?.trim().parse().ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(reset.saturating_sub(now).clamp(1, 3_600))
}

/// Result of a token check against `/tokens/v2`.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenStatus {
    pub kind: TokenKind,
    /// Mapbox account that owns the token, when reported.
    pub user: Option<String>,
}

/// A binary response (map tile).
#[derive(Debug, Clone)]
pub struct BinaryResponse {
    pub bytes: Vec<u8>,
    /// `max-age` from `Cache-Control`, in seconds.
    pub max_age: Option<u64>,
}

/// Client for the Mapbox APIs. Cheap to clone.
#[derive(Clone)]
pub struct MapboxClient {
    http: reqwest::Client,
    token: AccessToken,
    base: Arc<str>,
}

impl std::fmt::Debug for MapboxClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MapboxClient").field("base", &self.base).field("token", &self.token).finish()
    }
}

impl MapboxClient {
    pub fn new(token: AccessToken, timeout: Duration) -> Result<Self, ApiError> {
        Self::with_base_url(token, timeout, MAPBOX_BASE_URL)
    }

    /// Uses another endpoint. Only HTTPS is accepted, except for loopback
    /// addresses, which the test suite uses for its mock server.
    pub fn with_base_url(token: AccessToken, timeout: Duration, base: &str) -> Result<Self, ApiError> {
        let base = base.trim_end_matches('/');
        check_base_url(base)?;
        Ok(Self { http: http_client(timeout)?, token, base: Arc::from(base) })
    }

    pub fn token(&self) -> &AccessToken {
        &self.token
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<reqwest::Response, ApiError> {
        let url = format!("{}{}", self.base, path);
        let logged = loggable_path(path);
        tracing::debug!(target: "atlasterm::api", path = %logged, "GET");
        let response = self
            .http
            .get(&url)
            .query(query)
            .query(&[("access_token", self.token.expose())])
            .send()
            .await
            .map_err(map_reqwest_error)?;
        if response.status().is_success() {
            Ok(response)
        } else {
            let error = error_from_response(response).await;
            tracing::warn!(target: "atlasterm::api", path = %logged, %error, "request failed");
            Err(error)
        }
    }

    async fn body(response: reqwest::Response) -> Result<Vec<u8>, ApiError> {
        if response.content_length().is_some_and(|len| len as usize > MAX_BODY_BYTES) {
            return Err(ApiError::InvalidResponse("response body too large".into()));
        }
        let bytes = response.bytes().await.map_err(map_reqwest_error)?;
        if bytes.len() > MAX_BODY_BYTES {
            return Err(ApiError::InvalidResponse("response body too large".into()));
        }
        Ok(bytes.to_vec())
    }

    /// GET returning JSON.
    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, ApiError> {
        let response = self.get(path, query).await?;
        let bytes = Self::body(response).await?;
        serde_json::from_slice(&bytes).map_err(|e| {
            tracing::warn!(target: "atlasterm::api", path = %loggable_path(path), error = %e, "cannot decode response");
            ApiError::InvalidResponse(e.to_string())
        })
    }

    /// GET returning binary content of the expected media type family.
    pub(crate) async fn get_binary(
        &self,
        path: &str,
        query: &[(&str, String)],
        expected_type: &str,
    ) -> Result<BinaryResponse, ApiError> {
        let response = self.get(path, query).await?;
        let headers = response.headers();
        let content_type =
            headers.get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        if !content_type.starts_with(expected_type) {
            return Err(ApiError::InvalidResponse(format!("expected {expected_type}* content, got {content_type:?}")));
        }
        let max_age = headers.get(reqwest::header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).and_then(parse_max_age);
        // An empty body is valid for some content (vector tiles of empty
        // areas); decoders reject it where it is not.
        let bytes = Self::body(response).await?;
        Ok(BinaryResponse { bytes, max_age })
    }

    /// Checks the token with the Tokens API.
    pub async fn validate_token(&self) -> Result<TokenStatus, ApiError> {
        #[derive(Deserialize)]
        struct Reply {
            code: String,
            token: Option<TokenDetails>,
        }
        #[derive(Deserialize)]
        struct TokenDetails {
            user: Option<String>,
        }
        let reply: Reply = self.get_json("/tokens/v2", &[]).await?;
        match reply.code.as_str() {
            "TokenValid" => Ok(TokenStatus { kind: self.token.kind(), user: reply.token.and_then(|t| t.user) }),
            "TokenExpired" => Err(ApiError::Unauthorized("token expired".into())),
            "TokenRevoked" => Err(ApiError::Unauthorized("token revoked".into())),
            "TokenMalformed" => Err(ApiError::Unauthorized("token malformed".into())),
            "TokenInvalid" => Err(ApiError::Unauthorized("token invalid".into())),
            other => Err(ApiError::InvalidResponse(format!("unknown token status {other}"))),
        }
    }
}

/// The request path with coordinates removed, for the log: path segments
/// that start with a number and contain a decimal point (`-0.579200,44.8378`)
/// become `…`. Tile indices (integers) are kept.
pub fn loggable_path(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            let numeric = segment.starts_with(|c: char| c.is_ascii_digit() || c == '-');
            if numeric && segment.contains('.') { "…" } else { segment }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Extracts `max-age` from a `Cache-Control` header value.
pub fn parse_max_age(value: &str) -> Option<u64> {
    value.split(',').find_map(|directive| {
        let (name, arg) = directive.trim().split_once('=')?;
        if name.trim().eq_ignore_ascii_case("max-age") { arg.trim().trim_matches('"').parse().ok() } else { None }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_never_reach_the_log() {
        assert_eq!(
            loggable_path("/directions/v5/mapbox/walking/-0.579200,44.837800;-0.556600,44.825600"),
            "/directions/v5/mapbox/walking/…"
        );
        assert_eq!(
            loggable_path("/v4/mapbox.mapbox-streets-v8,mapbox.mapbox-terrain-v2/tilequery/-0.579200,44.837800.json"),
            "/v4/mapbox.mapbox-streets-v8,mapbox.mapbox-terrain-v2/tilequery/…"
        );
        assert_eq!(
            loggable_path("/styles/v1/mapbox/streets-v12/tiles/512/13/4082/2952"),
            "/styles/v1/mapbox/streets-v12/tiles/512/13/4082/2952"
        );
    }

    #[test]
    fn cache_control_parsing() {
        assert_eq!(parse_max_age("max-age=43200,s-maxage=7200"), Some(43_200));
        assert_eq!(parse_max_age("public, s-maxage=10, max-age=\"60\""), Some(60));
        assert_eq!(parse_max_age("no-store"), None);
    }

    #[test]
    fn refuses_plain_http() {
        let token = AccessToken::parse("pk.eyJ1IjoiZXhhbXBsZSJ9.c2lnbmF0dXJl").unwrap();
        let err = MapboxClient::with_base_url(token.clone(), Duration::from_secs(1), "http://example.com").unwrap_err();
        assert!(matches!(err, ApiError::InvalidRequest(_)));
        assert!(MapboxClient::with_base_url(token, Duration::from_secs(1), "http://127.0.0.1:8080").is_ok());
    }

    #[test]
    fn transient_errors() {
        assert!(ApiError::Timeout.is_transient());
        assert!(ApiError::RateLimited(5).is_transient());
        assert!(!ApiError::Unauthorized("x".into()).is_transient());
    }
}

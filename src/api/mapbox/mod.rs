// SPDX-License-Identifier: AGPL-3.0-only
//! HTTP client for the Mapbox web services.

#[cfg(any(target_os = "android", test))]
pub mod roots;
pub mod token;

pub use token::{AccessToken, TokenError, TokenKind};

use crate::utils::plain_text;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::sync::Arc;
use std::time::Duration;

/// Production endpoint. All Mapbox requests use HTTPS.
pub const MAPBOX_BASE_URL: &str = "https://api.mapbox.com";

/// Largest response body accepted (tiles at @2x are well below this).
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// How much of the body of a failed request is read: enough for any
/// service's explanation.
const MAX_ERROR_BYTES: usize = 64 * 1024;
/// The longest wait a service may ask for before a retry, in seconds.
const MAX_RETRY_AFTER_SECS: u64 = 3_600;

/// Errors from the web services, phrased for end users.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ApiError {
    /// The credentials were refused (HTTP 401). The text names the service
    /// and the file to check.
    #[error("{0}")]
    Unauthorized(String),
    /// Access was denied (HTTP 403), with the same kind of text.
    #[error("{0}")]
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

    /// The same error with its text passed through `f` (to take
    /// credentials out of what a service wrote).
    pub(crate) fn map_text(self, f: impl Fn(&str) -> String) -> ApiError {
        match self {
            ApiError::Unauthorized(t) => ApiError::Unauthorized(f(&t)),
            ApiError::Forbidden(t) => ApiError::Forbidden(f(&t)),
            ApiError::NotFound(t) => ApiError::NotFound(f(&t)),
            ApiError::InvalidRequest(t) => ApiError::InvalidRequest(f(&t)),
            ApiError::Server { status, message } => ApiError::Server { status, message: f(&message) },
            ApiError::Network(t) => ApiError::Network(f(&t)),
            ApiError::InvalidResponse(t) => ApiError::InvalidResponse(f(&t)),
            other @ (ApiError::RateLimited(_) | ApiError::Timeout) => other,
        }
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
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        // Credentials travel in the query or in a header: they must not
        // follow a redirection to another host, nor be given away as the
        // address of the page a request comes from.
        .referer(false)
        .redirect(same_origin_redirects());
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

/// Redirections are followed only to the host, port and scheme that were
/// asked; any other is left unfollowed and its answer is the result (which
/// the clients report as a failure).
fn same_origin_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let same = attempt.previous().last().is_some_and(|from| {
            let to = attempt.url();
            (from.scheme(), from.host_str(), from.port_or_known_default())
                == (to.scheme(), to.host_str(), to.port_or_known_default())
        });
        if !same {
            attempt.stop()
        } else if attempt.previous().len() > 5 {
            attempt.error("too many redirections")
        } else {
            attempt.follow()
        }
    })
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
    let (status, retry_after, body) = failure_of(response).await;
    // `{"message": "…"}`, or for some services `{"message": {"error": "…"}}`.
    #[derive(Deserialize)]
    struct ErrorBody {
        message: Option<serde_json::Value>,
        code: Option<String>,
    }
    let text = |value: serde_json::Value| match value {
        serde_json::Value::String(text) => Some(text),
        serde_json::Value::Object(mut fields) => match fields.remove("error").or_else(|| fields.remove("message")) {
            Some(serde_json::Value::String(text)) => Some(text),
            _ => None,
        },
        _ => None,
    };
    let message = serde_json::from_str::<ErrorBody>(&body)
        .ok()
        .and_then(|b| b.message.and_then(text).or(b.code))
        .unwrap_or_else(|| snippet(&body, status));
    let message = plain_text(&token::redact_url(&message));
    match status {
        401 => ApiError::Unauthorized(format!("the service refused the request ({message})")),
        403 => ApiError::Forbidden(format!("the service denied access ({message})")),
        404 => ApiError::NotFound(message),
        400 | 422 => ApiError::InvalidRequest(message),
        429 => ApiError::RateLimited(retry_after.unwrap_or(60)),
        _ => ApiError::Server { status, message },
    }
}

fn retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    if let Some(v) = headers.get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()) {
        // A wait is bounded whatever the service says.
        return v.trim().parse::<u64>().ok().map(|secs| secs.min(MAX_RETRY_AFTER_SECS));
    }
    // Mapbox reports the reset time as a Unix timestamp.
    let reset: u64 = headers.get("x-rate-limit-reset")?.to_str().ok()?.trim().parse().ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(reset.saturating_sub(now).clamp(1, 3_600))
}

/// The body of a successful response, within the size limit. It is read
/// piece by piece, so that a body of unannounced or compressed size never
/// takes more memory than the limit.
pub(crate) async fn body_of(mut response: reqwest::Response) -> Result<Vec<u8>, ApiError> {
    let too_large = || ApiError::InvalidResponse("response body too large".into());
    if response.content_length().is_some_and(|len| len > MAX_BODY_BYTES as u64) {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(map_reqwest_error)? {
        if bytes.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Decodes the JSON body of a successful response to a request for `path`.
pub(crate) async fn json_from<T: DeserializeOwned>(response: reqwest::Response, path: &str) -> Result<T, ApiError> {
    let bytes = body_of(response).await?;
    serde_json::from_slice(&bytes).map_err(|e| {
        tracing::warn!(target: "atlasterm::api", path = %loggable_path(path), error = %e, "cannot decode response");
        ApiError::InvalidResponse(e.to_string())
    })
}

/// The binary body of a successful response, which must be of the
/// expected media type family.
pub(crate) async fn binary_from(response: reqwest::Response, expected_type: &str) -> Result<BinaryResponse, ApiError> {
    let headers = response.headers();
    let max_age = headers.get(reqwest::header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).and_then(parse_max_age);
    // "No content" is how a service says that a tile is empty: there is no
    // body and no media type to check. An empty body is valid for vector
    // tiles; decoders reject it where it is not.
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(BinaryResponse { bytes: Vec::new(), max_age });
    }
    let content_type =
        headers.get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    if !content_type.starts_with(expected_type) {
        return Err(ApiError::InvalidResponse(format!("expected {expected_type}* content, got {content_type:?}")));
    }
    let bytes = body_of(response).await?;
    Ok(BinaryResponse { bytes, max_age })
}

/// What a service answered to an unsuccessful request: the status, how long
/// to wait when it says so, and its body.
pub(crate) async fn failure_of(mut response: reqwest::Response) -> (u16, Option<u64>, String) {
    let status = response.status().as_u16();
    let retry_after = retry_after_secs(response.headers());
    // Only the start of the body is read: it holds the explanation.
    let mut bytes = Vec::new();
    while bytes.len() < MAX_ERROR_BYTES
        && let Ok(Some(chunk)) = response.chunk().await
    {
        bytes.extend_from_slice(&chunk[..chunk.len().min(MAX_ERROR_BYTES - bytes.len())]);
    }
    (status, retry_after, String::from_utf8_lossy(&bytes).into_owned())
}

/// An [`ApiError`] for an unsuccessful request to `service` (its name, and
/// the file holding its credentials), given the message found in the body.
pub(crate) fn service_error(
    service: &str,
    credentials: &str,
    status: u16,
    retry_after: Option<u64>,
    message: String,
) -> ApiError {
    // What a service writes is shown as plain text, without credentials.
    let message = plain_text(&token::redact_url(&message));
    match status {
        401 => ApiError::Unauthorized(format!("{service} rejected the {credentials} ({message})")),
        403 => ApiError::Forbidden(format!("{service} denied access ({message})")),
        404 => ApiError::NotFound(message),
        400 | 422 => ApiError::InvalidRequest(message),
        429 => ApiError::RateLimited(retry_after.unwrap_or(60)),
        _ => ApiError::Server { status, message },
    }
}

/// The start of a response body, for an error message, when nothing better
/// could be read from it.
pub(crate) fn snippet(body: &str, status: u16) -> String {
    let snippet: String = plain_text(body).chars().take(160).collect();
    if snippet.is_empty() { format!("HTTP {status}") } else { snippet }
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
            let error = match error_from_response(response).await {
                ApiError::Unauthorized(reason) => rejected(&reason),
                ApiError::Forbidden(reason) => ApiError::Forbidden(format!(
                    "Mapbox denied access ({}); check the token's scopes and URL restrictions",
                    reason_only(&reason)
                )),
                other => other,
            }
            .map_text(|text| self.token.scrub(text));
            tracing::warn!(target: "atlasterm::api", path = %logged, %error, "request failed");
            Err(error)
        }
    }

    /// GET returning JSON.
    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, ApiError> {
        json_from(self.get(path, query).await?, path).await
    }

    /// GET returning binary content of the expected media type family.
    pub(crate) async fn get_binary(
        &self,
        path: &str,
        query: &[(&str, String)],
        expected_type: &str,
    ) -> Result<BinaryResponse, ApiError> {
        binary_from(self.get(path, query).await?, expected_type).await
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
            "TokenExpired" => Err(rejected("token expired")),
            "TokenRevoked" => Err(rejected("token revoked")),
            "TokenMalformed" => Err(rejected("token malformed")),
            "TokenInvalid" => Err(rejected("token invalid")),
            other => Err(ApiError::InvalidResponse(format!("unknown token status {other}"))),
        }
    }
}

/// Mapbox refused the token.
fn rejected(reason: &str) -> ApiError {
    ApiError::Unauthorized(format!("Mapbox rejected the access token ({}). Check mapbox.api", reason_only(reason)))
}

/// The service's own words inside a general refusal message.
fn reason_only(text: &str) -> &str {
    text.split_once('(').and_then(|(_, rest)| rest.strip_suffix(')')).unwrap_or(text)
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

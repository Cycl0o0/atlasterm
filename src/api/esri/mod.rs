// SPDX-License-Identifier: AGPL-3.0-only
//! HTTP client for Esri's ArcGIS location services (ArcGIS Location
//! Platform): basemap tiles, geocoding, routing and elevation.
//!
//! Each service has its own host. The API key travels in the
//! `X-Esri-Authorization` header wherever the service accepts it; the two
//! tile servers behind the basemap styles (vector tiles and imagery) only
//! take it as the `token` query parameter. It never appears in logs or
//! error messages. Several services answer HTTP 200 with an error in the
//! body, so every answer is checked for one.

pub mod categories;
pub mod routing;
pub mod search;

use crate::api::key::ApiKey;
use crate::api::mapbox::{
    ApiError, BinaryResponse, body_of, check_base_url, failure_of, http_client, loggable_path, map_reqwest_error,
    parse_max_age, service_error, snippet,
};
use crate::utils::plain_text;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::sync::Arc;
use std::time::Duration;

/// The ArcGIS services AtlasTerm uses, each on its own host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// Basemap Styles service: the style documents, with the notice of
    /// the map data.
    Styles,
    /// Static Basemap Tiles service: maps as images.
    StaticTiles,
    /// The vector tiles the styles are drawn from.
    VectorTiles,
    /// World Imagery map tiles.
    Imagery,
    Geocode,
    Route,
    Elevation,
}

impl Host {
    fn url(self) -> &'static str {
        match self {
            Host::Styles => "https://basemapstyles-api.arcgis.com",
            Host::StaticTiles => "https://static-map-tiles-api.arcgis.com",
            Host::VectorTiles => "https://basemaps-api.arcgis.com",
            Host::Imagery => "https://ibasemaps-api.arcgis.com",
            Host::Geocode => "https://geocode-api.arcgis.com",
            Host::Route => "https://route-api.arcgis.com",
            Host::Elevation => "https://elevation-api.arcgis.com",
        }
    }

    /// The tile servers refuse the header and want the key in the query.
    fn key_in_query(self) -> bool {
        matches!(self, Host::VectorTiles | Host::Imagery)
    }
}

/// The style whose document gives the notice of the map data, and whose
/// vector tiles text maps are drawn from.
const STYLE_PATH: &str = "/arcgis/rest/services/styles/v2/styles/arcgis/navigation";
const IMAGERY_PATH: &str = "/arcgis/rest/services/World_Imagery/MapServer";
const ELEVATION_PATH: &str = "/arcgis/rest/services/elevation-service/v1/elevation/at-point";

/// The longest notice kept (it comes from the network).
const MAX_NOTICE: usize = 300;

/// What Esri asks to credit with its maps: the suppliers of the map data,
/// and those of the imagery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources {
    pub map: String,
    pub imagery: Option<String>,
}

/// Client for the ArcGIS location services. Cheap to clone.
#[derive(Clone)]
pub struct EsriClient {
    http: reqwest::Client,
    key: ApiKey,
    /// One address for every service, instead of Esri's hosts (tests).
    base: Option<Arc<str>>,
    /// The settings of the travel mode for walking, asked of the routing
    /// service the first time a route on foot is planned.
    walking: Arc<tokio::sync::OnceCell<String>>,
}

impl std::fmt::Debug for EsriClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EsriClient").field("base", &self.base).field("key", &self.key).finish()
    }
}

impl EsriClient {
    pub fn new(key: ApiKey, timeout: Duration) -> Result<Self, ApiError> {
        Ok(Self { http: http_client(timeout)?, key, base: None, walking: Arc::default() })
    }

    /// Sends every request to `base` instead of Esri's hosts. Only HTTPS is
    /// accepted, except for loopback addresses, which the test suite uses
    /// for its mock server.
    pub fn with_base_url(key: ApiKey, timeout: Duration, base: &str) -> Result<Self, ApiError> {
        let base = base.trim_end_matches('/');
        check_base_url(base)?;
        Ok(Self { http: http_client(timeout)?, key, base: Some(Arc::from(base)), walking: Arc::default() })
    }

    pub fn key(&self) -> &ApiKey {
        &self.key
    }

    async fn get(&self, host: Host, path: &str, query: &[(&str, String)]) -> Result<reqwest::Response, ApiError> {
        let url = format!("{}{}", self.base.as_deref().unwrap_or(host.url()), path);
        let logged = loggable_path(path);
        tracing::debug!(target: "atlasterm::api", service = "esri", path = %logged, "GET");
        let mut request = self.http.get(&url).query(query);
        request = if host.key_in_query() {
            request.query(&[("token", self.key.expose())])
        } else {
            request.header("X-Esri-Authorization", format!("Bearer {}", self.key.expose()))
        };
        let response = request.send().await.map_err(map_reqwest_error)?;
        if response.status().is_success() {
            Ok(response)
        } else {
            let (status, retry_after, body) = failure_of(response).await;
            let error = error_of(status, retry_after, &body).map_text(|text| self.key.scrub(text));
            tracing::warn!(target: "atlasterm::api", service = "esri", path = %logged, %error, "request failed");
            Err(error)
        }
    }

    /// GET returning JSON. An error given in the body of a successful
    /// answer is an error.
    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        host: Host,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, ApiError> {
        let bytes = body_of(self.get(host, path, query).await?).await?;
        let invalid = |e: serde_json::Error| {
            tracing::warn!(target: "atlasterm::api", path = %loggable_path(path), error = %e, "cannot decode response");
            ApiError::InvalidResponse(e.to_string())
        };
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid)?;
        if let Some(error) = error_in(&value) {
            let error = error.map_text(|text| self.key.scrub(text));
            tracing::warn!(target: "atlasterm::api", service = "esri", path = %loggable_path(path), %error, "request failed");
            return Err(error);
        }
        serde_json::from_value(value).map_err(invalid)
    }

    /// GET returning binary content of the expected media type family.
    pub(crate) async fn get_binary(
        &self,
        host: Host,
        path: &str,
        query: &[(&str, String)],
        expected_type: &str,
    ) -> Result<BinaryResponse, ApiError> {
        let response = self.get(host, path, query).await?;
        let headers = response.headers();
        let max_age = headers.get(reqwest::header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).and_then(parse_max_age);
        let content_type =
            headers.get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        let bytes = body_of(response).await?;
        if content_type.starts_with(expected_type) {
            return Ok(BinaryResponse { bytes, max_age });
        }
        // The tile servers say what is wrong in a text body, with status 200.
        match serde_json::from_slice::<serde_json::Value>(&bytes).ok().as_ref().and_then(error_in) {
            Some(error) => Err(error.map_text(|text| self.key.scrub(text))),
            None => Err(ApiError::InvalidResponse(format!("expected {expected_type}* content, got {content_type:?}"))),
        }
    }

    /// Asks the Basemap Styles service for a style document, which it only
    /// gives to a valid key, and reads the notice of the map data in it.
    /// The notice of the imagery comes from its own service; without it,
    /// the imagery is credited to Esri alone.
    pub async fn sources(&self) -> Result<Sources, ApiError> {
        #[derive(Deserialize)]
        struct Style {
            #[serde(default)]
            sources: std::collections::HashMap<String, Source>,
        }
        #[derive(Deserialize)]
        struct Source {
            attribution: Option<String>,
            #[serde(rename = "copyrightText")]
            copyright_text: Option<String>,
        }
        #[derive(Deserialize)]
        struct Service {
            #[serde(rename = "copyrightText")]
            copyright_text: Option<String>,
        }
        // Without `echoToken=false` the document repeats the key in its
        // addresses.
        let query = [("echoToken", "false".to_owned())];
        let json = [("f", "json".to_owned())];
        let (style, imagery) = tokio::join!(
            self.get_json::<Style>(Host::Styles, STYLE_PATH, &query),
            self.get_json::<Service>(Host::Imagery, IMAGERY_PATH, &json),
        );
        let map = style?
            .sources
            .into_values()
            .find_map(|s| s.attribution.or(s.copyright_text).map(|t| notice(&t)).filter(|t| !t.is_empty()))
            .ok_or_else(|| ApiError::InvalidResponse("the style names no source of its data".into()))?;
        let imagery = match imagery {
            Ok(service) => service.copyright_text.map(|t| notice(&t)).filter(|t| !t.is_empty()),
            Err(error) => {
                tracing::warn!(target: "atlasterm::api", %error, "cannot read the notice of Esri's imagery");
                None
            }
        };
        Ok(Sources { map, imagery })
    }
}

impl EsriClient {
    /// The settings of the travel mode for walking (see
    /// [`routing::walking_mode`]), kept once known.
    pub(crate) async fn walking_mode(&self) -> Result<String, ApiError> {
        self.walking.get_or_try_init(|| routing::walking_mode(self)).await.cloned()
    }

    /// Meters above mean sea level at `point`, from the Elevation service;
    /// `None` where it has no value.
    pub async fn elevation(&self, point: crate::utils::LatLon) -> Result<Option<f64>, ApiError> {
        #[derive(Deserialize)]
        struct Reply {
            result: Option<Outcome>,
        }
        #[derive(Deserialize)]
        struct Outcome {
            point: Option<Point>,
        }
        #[derive(Deserialize)]
        struct Point {
            z: Option<f64>,
        }
        let query = [("lon", format!("{:.6}", point.lon)), ("lat", format!("{:.6}", point.lat))];
        let reply: Reply = self.get_json(Host::Elevation, ELEVATION_PATH, &query).await?;
        Ok(reply.result.and_then(|r| r.point).and_then(|p| p.z).filter(|z| z.is_finite()))
    }
}

/// A notice as shown: plain text, without the word that introduces it
/// ("Sources: Esri, TomTom…").
fn notice(text: &str) -> String {
    let text = plain_text(text);
    let text = text.strip_prefix("Sources:").or_else(|| text.strip_prefix("Source:")).unwrap_or(&text);
    text.trim().chars().take(MAX_NOTICE).collect()
}

/// The error an answer holds in its body, if it holds one:
/// `{"error": {"code": 498, "message": "Invalid Token", "details": []}}`.
fn error_in(value: &serde_json::Value) -> Option<ApiError> {
    let error = value.get("error")?.as_object()?;
    let code = error.get("code").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let message = error.get("message").and_then(serde_json::Value::as_str).unwrap_or_default();
    let detail = error
        .get("details")
        .and_then(serde_json::Value::as_array)
        .and_then(|d| d.first())
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    Some(esri_error(code, None, message, detail))
}

/// The error of an answer with a failure status, whose body usually has
/// the same form.
fn error_of(status: u16, retry_after: Option<u64>, body: &str) -> ApiError {
    #[derive(Deserialize)]
    struct Body {
        error: Detail,
    }
    #[derive(Deserialize)]
    struct Detail {
        code: Option<u64>,
        message: Option<String>,
        #[serde(default)]
        details: Vec<serde_json::Value>,
    }
    match serde_json::from_str::<Body>(body) {
        Ok(Body { error }) => {
            let detail = error.details.first().and_then(serde_json::Value::as_str).unwrap_or_default();
            // 498 and 499 are Esri's own codes, sent with status 401.
            let code = error.code.filter(|c| matches!(c, 498 | 499)).unwrap_or(u64::from(status));
            esri_error(code, retry_after, error.message.as_deref().unwrap_or_default(), detail)
        }
        Err(_) => esri_error(u64::from(status), retry_after, &snippet(body, status), ""),
    }
}

/// An [`ApiError`] for Esri's error `code` (an HTTP status, or 498 for a
/// token that is invalid or has expired, 499 for a missing one).
fn esri_error(code: u64, retry_after: Option<u64>, message: &str, detail: &str) -> ApiError {
    let message = plain_text(message);
    let message = message.trim_end_matches('.');
    let detail = plain_text(detail);
    let text = match (message.is_empty(), detail.is_empty()) {
        (false, false) if !detail.contains(message) => format!("{message}: {}", detail.trim_end_matches('.')),
        (true, false) => detail.trim_end_matches('.').to_owned(),
        (true, true) => format!("error {code}"),
        _ => message.to_owned(),
    };
    let status = match code {
        498 | 499 => 401,
        400..=599 => code as u16,
        _ => 500,
    };
    match service_error("Esri", "API key", status, retry_after, text) {
        ApiError::Unauthorized(text) => {
            ApiError::Unauthorized(format!("{text}. Check arcgis.api: ArcGIS keys expire, after a year at most"))
        }
        ApiError::Forbidden(text) => ApiError::Forbidden(format!(
            "{text}; check the privileges of the key and the allowance of the account for this service"
        )),
        other => other,
    }
}

/// `x,y` (longitude first) with six decimals, as ArcGIS writes points.
pub(crate) fn lon_lat(p: crate::utils::LatLon) -> String {
    format!("{:.6},{:.6}", p.lon, p.lat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_plain_http() {
        let key = ApiKey::parse(&format!("AAPT{}", "x1-Y_z.".repeat(40)), "Esri").unwrap();
        assert!(EsriClient::with_base_url(key.clone(), Duration::from_secs(1), "http://example.com").is_err());
        let client = EsriClient::with_base_url(key, Duration::from_secs(1), "http://127.0.0.1:9/").unwrap();
        assert!(!format!("{client:?}").contains("x1-Y_z"));
        assert_eq!(lon_lat(crate::utils::LatLon { lat: 44.8378, lon: -0.5792 }), "-0.579200,44.837800");
    }

    #[test]
    fn errors_in_bodies_and_statuses() {
        // A successful status with an error in the body.
        let body = serde_json::json!({"error": {"code": 498, "message": "Invalid Token", "details": []}});
        let err = error_in(&body).unwrap();
        assert_eq!(
            err.to_string(),
            "Esri rejected the API key (Invalid Token). Check arcgis.api: ArcGIS keys expire, after a year at most"
        );
        assert!(matches!(err, ApiError::Unauthorized(_)));
        let body = serde_json::json!({"error": {"code": 499, "message": "Token Required.", "details": []}});
        assert!(matches!(error_in(&body), Some(ApiError::Unauthorized(_))));
        assert!(error_in(&serde_json::json!({"candidates": []})).is_none());
        // A failure status, with Esri's code and its explanation.
        let err = error_of(
            401,
            None,
            r#"{"error":{"code":498,"message":"Token Invalid.","details":["The token is either invalid or has expired."]}}"#,
        );
        assert!(err.to_string().contains("Token Invalid: The token is either invalid or has expired"), "{err}");
        let err = error_of(403, None, r#"{"error":{"code":403,"message":"No privilege \u001b[31m","details":[]}}"#);
        assert!(matches!(&err, ApiError::Forbidden(text) if text.contains("privileges") && !text.contains('\u{1b}')));
        assert_eq!(
            error_of(404, None, r#"{"error":{"code":404,"message":"Tile not found.","details":["level: 23"]}}"#),
            ApiError::NotFound("Tile not found: level: 23".into())
        );
        assert_eq!(error_of(429, Some(9), ""), ApiError::RateLimited(9));
        assert!(error_of(502, None, "<html>bad gateway</html>").to_string().contains("bad gateway"));
        // A code that is no HTTP status is a failure of the service.
        let body = serde_json::json!({"error": {"code": -2147201018, "message": "Network analysis failed"}});
        assert!(matches!(error_in(&body), Some(ApiError::Server { status: 500, .. })));
    }

    #[test]
    fn notices_lose_their_first_word() {
        assert_eq!(
            notice("Sources: Esri, TomTom\u{7}, and the GIS User Community"),
            "Esri, TomTom, and the GIS User Community"
        );
        assert_eq!(notice("Source: Esri, Vantor"), "Esri, Vantor");
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! The map services AtlasTerm can use: Mapbox, HERE, TomTom and Esri.
//!
//! One of them is chosen (`map.service`) for the map, search, addresses and
//! businesses. Routes come from it too when it offers routing, otherwise
//! from another service whose credentials are present.

use crate::api::esri::{self, EsriClient};
use crate::api::here::copyright::Suppliers;
use crate::api::here::{self, HereClient};
use crate::api::key::ApiKey;
use crate::api::mapbox::{AccessToken, ApiError, BinaryResponse, MapboxClient, TokenKind};
use crate::api::tomtom::{self, TomTomClient};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// A map service, as named in the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceKind {
    #[default]
    Mapbox,
    Here,
    TomTom,
    /// Esri's ArcGIS Location Platform.
    Esri,
}

impl ServiceKind {
    pub const ALL: [ServiceKind; 4] = [ServiceKind::Mapbox, ServiceKind::Here, ServiceKind::TomTom, ServiceKind::Esri];

    /// The name used in the configuration and on the command line.
    pub fn id(self) -> &'static str {
        match self {
            ServiceKind::Mapbox => "mapbox",
            ServiceKind::Here => "here",
            ServiceKind::TomTom => "tomtom",
            ServiceKind::Esri => "esri",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ServiceKind::Mapbox => "Mapbox",
            ServiceKind::Here => "HERE",
            ServiceKind::TomTom => "TomTom",
            ServiceKind::Esri => "Esri",
        }
    }

    /// The file holding the credentials, by default.
    pub fn credentials_file(self) -> &'static str {
        match self {
            ServiceKind::Mapbox => "mapbox.api",
            ServiceKind::Here => "here.api",
            ServiceKind::TomTom => "tomtom.api",
            // The key is one of the ArcGIS Location Platform.
            ServiceKind::Esri => "arcgis.api",
        }
    }

    /// What the credentials are called.
    pub fn credentials_name(self) -> &'static str {
        match self {
            ServiceKind::Mapbox => "token",
            ServiceKind::Here | ServiceKind::TomTom | ServiceKind::Esri => "API key",
        }
    }

    /// The notice to show with this service's maps and results.
    pub fn attribution(self) -> &'static str {
        match self {
            ServiceKind::Mapbox => "© Mapbox © OpenStreetMap",
            ServiceKind::Here => {
                // HERE asks for the current year in its notice.
                static NOTICE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
                NOTICE.get_or_init(|| {
                    format!("© {} HERE", jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC).year())
                })
            }
            ServiceKind::TomTom => "© TomTom © OpenStreetMap",
            // The text Esri asks for wherever its services are used.
            ServiceKind::Esri => "Powered by Esri",
        }
    }
}

impl std::fmt::Display for ServiceKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

impl std::str::FromStr for ServiceKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let name = s.trim();
        // Esri's services are also known by the name of its platform.
        let name = if name.eq_ignore_ascii_case("arcgis") { "esri" } else { name };
        ServiceKind::ALL
            .into_iter()
            .find(|k| k.id().eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("unknown map service {s:?} (expected mapbox, here, tomtom or esri)"))
    }
}

/// What a service asks to show with its maps, beyond its own notice.
#[derive(Debug, Clone, PartialEq)]
pub enum Notices {
    /// HERE: the suppliers of its data, by style, zoom level and area.
    Here(Suppliers),
    /// TomTom: the caption of its Copyrights API.
    TomTom(String),
    /// Esri: the suppliers of its maps and of its imagery.
    Esri(esri::Sources),
}

/// A service's answer to a check of the credentials.
#[derive(Debug, Clone, PartialEq)]
pub struct Access {
    /// A secret Mapbox token is in use, where a public one is recommended.
    pub secret_token: bool,
    /// The notices the service publishes, when they could be fetched.
    pub notices: Option<Notices>,
}

/// Where a tile is fetched from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileEndpoint {
    Mapbox,
    HereRaster,
    HereVector,
    /// TomTom, with the version of the API the path belongs to.
    TomTom {
        version: u8,
    },
    /// Esri: maps as images, the vector tiles of its maps, its imagery.
    EsriStatic,
    EsriVector,
    EsriImagery,
}

/// A request for one tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileRequest {
    pub endpoint: TileEndpoint,
    pub path: String,
    pub query: Vec<(&'static str, String)>,
    /// Language of the labels, where it is asked for with a header (TomTom).
    pub language: Option<String>,
}

/// The client of a map service. Cheap to clone.
#[derive(Debug, Clone)]
pub enum MapService {
    Mapbox(MapboxClient),
    Here(HereClient),
    TomTom(TomTomClient),
    Esri(EsriClient),
}

impl From<EsriClient> for MapService {
    fn from(client: EsriClient) -> Self {
        MapService::Esri(client)
    }
}

impl From<MapboxClient> for MapService {
    fn from(client: MapboxClient) -> Self {
        MapService::Mapbox(client)
    }
}

impl From<HereClient> for MapService {
    fn from(client: HereClient) -> Self {
        MapService::Here(client)
    }
}

impl From<TomTomClient> for MapService {
    fn from(client: TomTomClient) -> Self {
        MapService::TomTom(client)
    }
}

impl MapService {
    /// Reads the credentials of a service from a file and makes its
    /// client. The credentials themselves are never logged.
    pub fn from_file(kind: ServiceKind, path: &Path, timeout: Duration) -> Result<MapService, String> {
        let service = match kind {
            ServiceKind::Mapbox => {
                let token = AccessToken::from_file(path).map_err(|e| e.to_string())?;
                if token.kind() == TokenKind::Secret {
                    tracing::warn!("a secret token is configured; a public token is recommended");
                }
                tracing::info!(token = %token, file = %path.display(), "Mapbox token loaded");
                MapService::Mapbox(MapboxClient::new(token, timeout).map_err(|e| e.to_string())?)
            }
            ServiceKind::Here => {
                let key = ApiKey::from_file(path, "HERE").map_err(|e| e.to_string())?;
                tracing::info!(key = %key, file = %path.display(), "HERE key loaded");
                MapService::Here(HereClient::new(key, timeout).map_err(|e| e.to_string())?)
            }
            ServiceKind::TomTom => {
                let key = ApiKey::from_file(path, "TomTom").map_err(|e| e.to_string())?;
                tracing::info!(key = %key, file = %path.display(), "TomTom key loaded");
                MapService::TomTom(TomTomClient::new(key, timeout).map_err(|e| e.to_string())?)
            }
            ServiceKind::Esri => {
                let key = ApiKey::from_file(path, "Esri").map_err(|e| e.to_string())?;
                tracing::info!(key = %key, file = %path.display(), "Esri key loaded");
                MapService::Esri(EsriClient::new(key, timeout).map_err(|e| e.to_string())?)
            }
        };
        Ok(service)
    }

    pub fn kind(&self) -> ServiceKind {
        match self {
            MapService::Mapbox(_) => ServiceKind::Mapbox,
            MapService::Here(_) => ServiceKind::Here,
            MapService::TomTom(_) => ServiceKind::TomTom,
            MapService::Esri(_) => ServiceKind::Esri,
        }
    }

    pub fn name(&self) -> &'static str {
        self.kind().label()
    }

    /// The credentials in use, shortened so that they are not disclosed.
    pub fn credentials(&self) -> String {
        match self {
            MapService::Mapbox(c) => c.token().redacted(),
            MapService::Here(c) => c.key().redacted(),
            MapService::TomTom(c) => c.key().redacted(),
            MapService::Esri(c) => c.key().redacted(),
        }
    }

    /// Asks the service whether it accepts the credentials, and for the
    /// notices it publishes for its maps.
    pub async fn check(&self) -> Result<Access, ApiError> {
        match self {
            MapService::Mapbox(c) => {
                let status = c.validate_token().await?;
                Ok(Access { secret_token: status.kind == TokenKind::Secret, notices: None })
            }
            MapService::Here(c) => {
                // The lists of suppliers are given to any key: the key is
                // checked with a tile.
                let (valid, suppliers) = tokio::join!(c.validate_key(), here::copyright::fetch(c));
                valid?;
                let notices = match suppliers {
                    Ok(suppliers) => Some(Notices::Here(suppliers)),
                    Err(error) => {
                        tracing::warn!(target: "atlasterm::api", %error, "cannot fetch HERE's supplier notices");
                        None
                    }
                };
                Ok(Access { secret_token: false, notices })
            }
            MapService::TomTom(c) => {
                Ok(Access { secret_token: false, notices: Some(Notices::TomTom(c.caption().await?)) })
            }
            // The style document that names the suppliers is only given to
            // a valid key.
            MapService::Esri(c) => Ok(Access { secret_token: false, notices: Some(Notices::Esri(c.sources().await?)) }),
        }
    }

    /// Fetches a tile, which must be of the expected media type family.
    pub(crate) async fn tile(&self, request: &TileRequest, media_type: &str) -> Result<BinaryResponse, ApiError> {
        match (self, request.endpoint) {
            (MapService::Mapbox(c), TileEndpoint::Mapbox) => {
                c.get_binary(&request.path, &request.query, media_type).await
            }
            (MapService::Here(c), TileEndpoint::HereRaster) => {
                c.get_binary(here::Host::Maps, &request.path, &request.query, media_type).await
            }
            (MapService::Here(c), TileEndpoint::HereVector) => {
                c.get_binary(here::Host::Vector, &request.path, &request.query, media_type).await
            }
            (MapService::TomTom(c), TileEndpoint::TomTom { version }) => {
                let query: Vec<(&str, String)> = request.query.clone();
                let request = tomtom::Request {
                    path: &request.path,
                    version,
                    query: &query,
                    language: request.language.as_deref(),
                    attributes: None,
                };
                c.get_binary(&request, media_type).await
            }
            (MapService::Esri(c), TileEndpoint::EsriStatic | TileEndpoint::EsriVector | TileEndpoint::EsriImagery) => {
                let host = match request.endpoint {
                    TileEndpoint::EsriVector => esri::Host::VectorTiles,
                    TileEndpoint::EsriImagery => esri::Host::Imagery,
                    _ => esri::Host::StaticTiles,
                };
                c.get_binary(host, &request.path, &request.query, media_type).await
            }
            _ => Err(ApiError::InvalidRequest(format!("these tiles do not come from {}", self.name()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for kind in ServiceKind::ALL {
            assert_eq!(kind.id().parse::<ServiceKind>(), Ok(kind));
            assert_eq!(toml::Value::try_from(kind).unwrap().as_str(), Some(kind.id()));
        }
        assert_eq!("HERE".parse::<ServiceKind>(), Ok(ServiceKind::Here));
        assert_eq!("ArcGIS".parse::<ServiceKind>(), Ok(ServiceKind::Esri));
        assert_eq!(
            (ServiceKind::Esri.credentials_file(), ServiceKind::Esri.attribution()),
            ("arcgis.api", "Powered by Esri")
        );
        assert!("google".parse::<ServiceKind>().unwrap_err().contains("mapbox, here, tomtom or esri"));
        assert_eq!(ServiceKind::default(), ServiceKind::Mapbox);
        let here = ServiceKind::Here.attribution();
        assert!(here.starts_with("© 20") && here.ends_with(" HERE"), "{here}");
        assert!(ServiceKind::Mapbox.attribution().contains("OpenStreetMap"));
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Turning what a user (or a script, or an assistant) types into a point:
//! `here`, `LAT,LON`, a map link, or a place name to search for.

use crate::api::search::{self, SearchParams};
use crate::api::{MapService, ServiceKind};
use crate::links;
use crate::output::NamedPoint;
use crate::utils::LatLon;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// Finds the current position for `here`.
pub type Locator<'a> = &'a (dyn Fn() -> Pin<Box<dyn Future<Output = Result<LatLon, String>> + Send>> + Sync);

/// What a place can be resolved with.
pub struct Resolver<'a> {
    /// The map service in use, when its credentials are there.
    pub service: Option<&'a MapService>,
    /// The service whose credentials a search needs.
    pub needs: ServiceKind,
    pub language: &'a str,
    pub timeout: Duration,
    /// Search results are biased towards this point.
    pub near: Option<LatLon>,
    /// `None` when the current position may not be used.
    pub locate: Option<Locator<'a>>,
}

/// Words meaning the current position.
pub fn is_here(text: &str) -> bool {
    matches!(text.trim().to_ascii_lowercase().as_str(), "here" | "me" | "current" | "current location" | "my location")
}

impl Resolver<'_> {
    pub async fn resolve(&self, text: &str) -> Result<NamedPoint, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("empty place".into());
        }
        if is_here(text) {
            let locate = self
                .locate
                .ok_or("the current position is not shared (start `atlasterm mcp` with --allow-location)")?;
            let p = locate().await?;
            return Ok(NamedPoint { name: "Current location".into(), position: p.into() });
        }
        if let Ok(p) = text.parse::<LatLon>() {
            return Ok(NamedPoint { name: p.to_decimal_string(), position: p.into() });
        }
        if links::is_link(text) {
            let target = self.read_link(text).await?;
            return match (target.position, target.query) {
                (Some(p), query) => {
                    Ok(NamedPoint { name: query.unwrap_or_else(|| p.to_decimal_string()), position: p.into() })
                }
                (None, Some(query)) => self.search(&query).await,
                (None, None) => Err("the link has no place".into()),
            };
        }
        self.search(text).await
    }

    /// Reads a link, resolving short links first.
    pub async fn read_link(&self, text: &str) -> Result<links::LinkTarget, String> {
        let resolved;
        let text = if links::is_short_link(text) {
            resolved = links::resolve_short_link(text, self.timeout).await?;
            resolved.as_str()
        } else {
            text
        };
        links::parse(text).ok_or_else(|| "this link has no position or place AtlasTerm can read".into())
    }

    async fn search(&self, text: &str) -> Result<NamedPoint, String> {
        let client = self.service.ok_or_else(|| {
            format!(
                "searching for a place needs a {} {} ({})",
                self.needs.label(),
                self.needs.credentials_name(),
                self.needs.credentials_file()
            )
        })?;
        let params = SearchParams {
            proximity: self.near,
            bbox: None,
            limit: 1,
            types: None,
            poi_category: None,
            language: self.language,
        };
        let places = search::forward(client, text, &params).await.map_err(|e| e.to_string())?;
        let place = places.into_iter().next().ok_or_else(|| format!("no place found for {text:?}"))?;
        let name = match place.address_line() {
            Some(a) if !a.starts_with(&place.name) => format!("{}, {a}", place.name),
            Some(a) => a.to_owned(),
            None => place.name.clone(),
        };
        Ok(NamedPoint { name, position: place.position.into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver<'a>(locate: Option<Locator<'a>>) -> Resolver<'a> {
        Resolver {
            service: None,
            needs: ServiceKind::Mapbox,
            language: "en",
            timeout: Duration::from_secs(1),
            near: None,
            locate,
        }
    }

    #[tokio::test]
    async fn coordinates_links_and_here() {
        let r = resolver(None);
        let p = r.resolve("44.8378,-0.5792").await.unwrap();
        assert_eq!((p.position.lat, p.position.lon), (44.8378, -0.5792));
        let p = r.resolve("https://www.openstreetmap.org/?mlat=44.84&mlon=-0.57").await.unwrap();
        assert_eq!((p.position.lat, p.position.lon), (44.84, -0.57));
        assert!(r.resolve("here").await.unwrap_err().contains("not shared"));
        // Place names need Mapbox.
        assert!(r.resolve("Gare Saint-Jean").await.unwrap_err().contains("Mapbox token"));
        let locate = || -> Pin<Box<dyn Future<Output = Result<LatLon, String>> + Send>> {
            Box::pin(async { Ok(LatLon { lat: 1.0, lon: 2.0 }) })
        };
        let r = resolver(Some(&locate));
        assert_eq!(r.resolve("Here").await.unwrap().name, "Current location");
    }
}

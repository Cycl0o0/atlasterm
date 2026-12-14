// SPDX-License-Identifier: AGPL-3.0-only
//! Map links: reading the links other map applications share, and making
//! links for them.
//!
//! Understood: `geo:` URIs (RFC 5870 and the Android `?q=` form), Google Maps
//! (`/maps/@lat,lon,zoomz`, `/maps/place/…`, `?q=`, `?ll=`,
//! `/maps/search/?api=1&query=`, `/maps/dir/?api=1&destination=`, and the
//! `maps.app.goo.gl` short links, which are resolved with one request to
//! Google), Apple Maps (`?ll=`, `?q=`, `?address=`, `?daddr=`,
//! `/place?coordinate=`) and OpenStreetMap (`#map=zoom/lat/lon`,
//! `?mlat=&mlon=`).

use crate::utils::{LatLon, plain_text};
use serde::{Deserialize, Serialize};
use url::Url;

/// What a link points at: a position, a text to search for, or both.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LinkTarget {
    pub position: Option<LatLon>,
    pub zoom: Option<f64>,
    /// Name or address given by the link (a search text when there is no
    /// position).
    pub query: Option<String>,
}

/// Formats of the links AtlasTerm makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkFormat {
    #[default]
    Openstreetmap,
    Google,
    Apple,
    Geo,
}

impl LinkFormat {
    pub const ALL: [LinkFormat; 4] =
        [LinkFormat::Openstreetmap, LinkFormat::Google, LinkFormat::Apple, LinkFormat::Geo];

    pub fn label(self) -> &'static str {
        match self {
            LinkFormat::Openstreetmap => "openstreetmap",
            LinkFormat::Google => "google",
            LinkFormat::Apple => "apple",
            LinkFormat::Geo => "geo",
        }
    }

    /// A link to `position`, labelled `name` where the format allows it.
    pub fn link(self, position: LatLon, zoom: f64, name: Option<&str>) -> String {
        let (lat, lon) = (round6(position.lat), round6(position.lon));
        let z = zoom.round().clamp(1.0, 19.0) as u8;
        let encode = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        match self {
            LinkFormat::Openstreetmap => {
                format!("https://www.openstreetmap.org/?mlat={lat}&mlon={lon}#map={z}/{lat}/{lon}")
            }
            LinkFormat::Google => format!("https://www.google.com/maps/search/?api=1&query={lat}%2C{lon}"),
            LinkFormat::Apple => match name {
                Some(n) => format!("https://maps.apple.com/?ll={lat},{lon}&q={}&z={z}", encode(n)),
                None => format!("https://maps.apple.com/?ll={lat},{lon}&z={z}"),
            },
            LinkFormat::Geo => format!("geo:{lat},{lon}"),
        }
    }
}

impl std::str::FromStr for LinkFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim().to_ascii_lowercase();
        match s.as_str() {
            "osm" => Ok(LinkFormat::Openstreetmap),
            _ => LinkFormat::ALL
                .into_iter()
                .find(|f| f.label() == s)
                .ok_or_else(|| format!("unknown link format {s:?} (expected openstreetmap, google, apple or geo)")),
        }
    }
}

/// Coordinates printed with six decimals (about 10 cm).
fn round6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// Whether `text` looks like a link this module understands (it may still
/// fail to parse).
pub fn is_link(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    t.starts_with("geo:") || t.starts_with("http://") || t.starts_with("https://")
}

/// Hosts of short links that must be resolved before they can be read.
pub fn is_short_link(text: &str) -> bool {
    Url::parse(text.trim()).ok().is_some_and(|u| {
        let host = u.host_str().unwrap_or_default();
        host == "maps.app.goo.gl" || (host == "goo.gl" && u.path().starts_with("/maps"))
    })
}

/// Reads a link. Short links must be resolved first ([`resolve_short_link`]).
pub fn parse(text: &str) -> Option<LinkTarget> {
    let text = text.trim();
    if text.len() > 4 && text[..4].eq_ignore_ascii_case("geo:") {
        return parse_geo(&text[4..]);
    }
    let url = Url::parse(text).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let target = if host == "maps.apple.com" {
        parse_apple(&url)
    } else if host == "openstreetmap.org" || host == "osm.org" {
        parse_osm(&url)
    } else if host.starts_with("google.") && url.path().starts_with("/maps")
        || host.starts_with("maps.google.")
        || host == "maps.app.goo.gl"
    {
        parse_google(&url)
    } else {
        None
    }?;
    (target.position.is_some() || target.query.is_some()).then_some(target)
}

fn param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn latlon(text: &str) -> Option<LatLon> {
    text.trim().parse().ok()
}

/// A query that is either coordinates or a text to search for.
fn coordinates_or_text(target: &mut LinkTarget, value: &str) {
    // `lat,lon(Label)` (Android) and plain `lat,lon`.
    let (coords, label) = match value.split_once('(') {
        Some((c, rest)) => (c, Some(rest.trim_end_matches(')'))),
        None => (value, None),
    };
    match latlon(coords) {
        Some(p) => {
            target.position = Some(p);
            if let Some(l) = label.map(plain_text).filter(|l| !l.is_empty()) {
                target.query = Some(l);
            }
        }
        None => target.query = Some(plain_text(value)),
    }
}

fn parse_geo(rest: &str) -> Option<LinkTarget> {
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut target = LinkTarget::default();
    // `lat,lon[,alt][;crs=…;u=…]`; `0,0` with a query means "no position".
    let coords: Vec<&str> = path.split(';').next().unwrap_or_default().split(',').collect();
    if let [lat, lon, ..] = coords.as_slice()
        && let (Ok(lat), Ok(lon)) = (lat.trim().parse::<f64>(), lon.trim().parse::<f64>())
        && let Ok(p) = LatLon::new(lat, lon)
    {
        target.position = Some(p);
    }
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match &*key {
            "z" => target.zoom = value.parse().ok(),
            "q" if !value.trim().is_empty() => {
                if target.position.is_some_and(|p| p.lat == 0.0 && p.lon == 0.0) {
                    target.position = None;
                }
                coordinates_or_text(&mut target, &value);
            }
            _ => {}
        }
    }
    (target.position.is_some() || target.query.is_some()).then_some(target)
}

fn parse_google(url: &Url) -> Option<LinkTarget> {
    let mut target = LinkTarget::default();
    let path = url.path();
    // `@lat,lon,15z` (view) and `!3dLAT!4dLON` (the place itself, preferred).
    if let Some(at) = path.split('/').find_map(|seg| seg.strip_prefix('@')) {
        let parts: Vec<&str> = at.split(',').collect();
        if let [lat, lon, rest @ ..] = parts.as_slice() {
            target.position = latlon(&format!("{lat},{lon}"));
            target.zoom = rest.first().and_then(|z| z.trim_end_matches('z').parse().ok());
        }
    }
    let data = url.as_str();
    if let (Some(lat), Some(lon)) = (between(data, "!3d", "!"), between(data, "!4d", "!"))
        && let Some(p) = latlon(&format!("{lat},{lon}"))
    {
        target.position = Some(p);
    }
    // `/maps/place/Name+Here/…`
    let segments: Vec<&str> = path.split('/').collect();
    if let Some(i) = segments.iter().position(|s| *s == "place")
        && let Some(name) = segments.get(i + 1).filter(|s| !s.is_empty() && !s.starts_with('@'))
    {
        let decoded: String = url::form_urlencoded::parse(format!("q={name}").as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        if target.position.is_none() {
            coordinates_or_text(&mut target, &decoded);
        } else {
            target.query = Some(plain_text(&decoded));
        }
    }
    for name in ["query", "q", "destination", "daddr", "ll"] {
        if target.position.is_some() {
            break;
        }
        if let Some(v) = param(url, name) {
            coordinates_or_text(&mut target, &v);
        }
    }
    Some(target)
}

/// Text after `start` up to `end` (or the end of `text`).
fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    let rest = &text[from..];
    Some(rest.find(end).map_or(rest, |i| &rest[..i]))
}

fn parse_apple(url: &Url) -> Option<LinkTarget> {
    let mut target = LinkTarget::default();
    for name in ["ll", "coordinate", "sll", "center"] {
        if let Some(p) = param(url, name).as_deref().and_then(latlon) {
            target.position = Some(p);
            break;
        }
    }
    target.zoom = param(url, "z").and_then(|z| z.parse().ok());
    for name in ["q", "name", "address", "daddr"] {
        if let Some(v) = param(url, name) {
            if target.position.is_some() {
                target.query = Some(plain_text(&v));
            } else {
                coordinates_or_text(&mut target, &v);
            }
            break;
        }
    }
    Some(target)
}

fn parse_osm(url: &Url) -> Option<LinkTarget> {
    let mut target = LinkTarget::default();
    // `#map=zoom/lat/lon`
    if let Some(map) = url.fragment().and_then(|f| f.split('&').find_map(|p| p.strip_prefix("map="))) {
        let parts: Vec<&str> = map.split('/').collect();
        if let [z, lat, lon, ..] = parts.as_slice() {
            target.zoom = z.parse().ok();
            target.position = latlon(&format!("{lat},{lon}"));
        }
    }
    // A marker (`mlat`/`mlon`) is the point itself.
    if let (Some(lat), Some(lon)) = (param(url, "mlat"), param(url, "mlon"))
        && let Some(p) = latlon(&format!("{lat},{lon}"))
    {
        target.position = Some(p);
    }
    if target.position.is_none()
        && let Some(q) = param(url, "query")
    {
        coordinates_or_text(&mut target, &q);
    }
    Some(target)
}

/// Resolves a short link (`maps.app.goo.gl/…`) to the link it redirects to,
/// with one request to its host and without following further.
pub async fn resolve_short_link(link: &str, timeout: std::time::Duration) -> Result<String, String> {
    let client = crate::api::mapbox::http_client_builder(timeout)
        .map_err(|e| e.to_string())?
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let response =
        client.get(link.trim()).send().await.map_err(|e| format!("cannot open the link: {}", e.without_url()))?;
    response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .map(str::to_owned)
        .ok_or_else(|| format!("the link did not redirect (HTTP {})", response.status().as_u16()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(lat: f64, lon: f64) -> Option<LatLon> {
        Some(LatLon { lat, lon })
    }

    #[test]
    fn geo_uris() {
        let t = parse("geo:44.8378,-0.5792").unwrap();
        assert_eq!((t.position, t.query), (at(44.8378, -0.5792), None));
        let t = parse("geo:44.8378,-0.5792,12;u=35?z=17").unwrap();
        assert_eq!((t.position, t.zoom), (at(44.8378, -0.5792), Some(17.0)));
        // Android: a labelled point, or an address to search.
        let t = parse("geo:0,0?q=44.8411,-0.5704(Place%20de%20la%20Bourse)").unwrap();
        assert_eq!((t.position, t.query.as_deref()), (at(44.8411, -0.5704), Some("Place de la Bourse")));
        let t = parse("geo:0,0?q=Gare+Saint-Jean,+Bordeaux").unwrap();
        assert_eq!((t.position, t.query.as_deref()), (None, Some("Gare Saint-Jean, Bordeaux")));
        assert!(parse("geo:95,0").is_none());
        assert!(parse("geo:").is_none());
    }

    #[test]
    fn google_links() {
        let t = parse("https://www.google.com/maps/@44.8378,-0.5792,15z").unwrap();
        assert_eq!((t.position, t.zoom), (at(44.8378, -0.5792), Some(15.0)));
        // The place's own coordinates win over the view's.
        let t = parse(
            "https://www.google.com/maps/place/Place+de+la+Bourse,+33000+Bordeaux/@44.8410,-0.5710,17z/data=!3m1!4b1!4m6!3m5!1s0x0:0x0!8m2!3d44.8415528!4d-0.5696673!16s",
        )
        .unwrap();
        assert_eq!(t.position, at(44.8415528, -0.5696673));
        assert_eq!(t.query.as_deref(), Some("Place de la Bourse, 33000 Bordeaux"));
        let t = parse("https://maps.google.com/?q=44.8378,-0.5792").unwrap();
        assert_eq!(t.position, at(44.8378, -0.5792));
        let t = parse("https://www.google.com/maps/search/?api=1&query=Gare%20Saint-Jean").unwrap();
        assert_eq!((t.position, t.query.as_deref()), (None, Some("Gare Saint-Jean")));
        let t = parse("https://www.google.com/maps/dir/?api=1&destination=44.84,-0.57").unwrap();
        assert_eq!(t.position, at(44.84, -0.57));
        assert!(is_short_link("https://maps.app.goo.gl/AbCdEf123"));
        assert!(!is_short_link("https://www.google.com/maps/@1,2,3z"));
    }

    #[test]
    fn apple_and_openstreetmap_links() {
        let t = parse("https://maps.apple.com/?ll=44.8378,-0.5792&q=Bordeaux&z=14").unwrap();
        assert_eq!((t.position, t.query.as_deref(), t.zoom), (at(44.8378, -0.5792), Some("Bordeaux"), Some(14.0)));
        let t = parse("https://maps.apple.com/?address=Place%20de%20la%20Bourse,%20Bordeaux").unwrap();
        assert_eq!((t.position, t.query.as_deref()), (None, Some("Place de la Bourse, Bordeaux")));
        let t = parse("https://maps.apple.com/place?coordinate=44.84,-0.57&name=Bourse").unwrap();
        assert_eq!((t.position, t.query.as_deref()), (at(44.84, -0.57), Some("Bourse")));
        let t = parse("https://www.openstreetmap.org/#map=16/44.8378/-0.5792").unwrap();
        assert_eq!((t.position, t.zoom), (at(44.8378, -0.5792), Some(16.0)));
        let t = parse("https://www.openstreetmap.org/?mlat=44.84&mlon=-0.57#map=12/44.8/-0.5").unwrap();
        assert_eq!((t.position, t.zoom), (at(44.84, -0.57), Some(12.0)));
        assert!(parse("https://example.com/?q=44.84,-0.57").is_none());
        assert!(parse("not a link").is_none());
    }

    #[test]
    fn makes_links_that_read_back() {
        let p = LatLon { lat: 44.8378123456, lon: -0.5792 };
        for format in LinkFormat::ALL {
            let link = format.link(p, 15.0, Some("Café Pompon"));
            let t = parse(&link).unwrap_or_else(|| panic!("{link}"));
            assert_eq!(t.position, at(44.837812, -0.5792), "{link}");
        }
        assert_eq!(LinkFormat::Geo.link(p, 15.0, None), "geo:44.837812,-0.5792");
        assert!(LinkFormat::Apple.link(p, 15.0, Some("Café Pompon")).contains("q=Caf%C3%A9+Pompon"));
        assert_eq!("osm".parse::<LinkFormat>(), Ok(LinkFormat::Openstreetmap));
    }
}

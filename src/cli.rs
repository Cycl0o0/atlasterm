// SPDX-License-Identifier: AGPL-3.0-only
//! Command-line interface and the non-interactive commands.

use crate::api::geocoding::{self, AddressContext};
use crate::api::mapbox::{ApiError, MapboxClient};
use crate::api::search::{self, Place, SearchParams};
use crate::geolocation::ProviderChoice;
use crate::map::caps::{ColorChoice, RendererChoice};
use crate::utils::LatLon;
use clap::Parser;
use std::io::Write;
use std::path::PathBuf;

/// AtlasTerm: interactive maps, search, business discovery and routing in
/// the terminal, powered by Mapbox.
#[derive(Debug, Parser)]
#[command(
    name = "atlasterm",
    version,
    author = "Cycl0o0",
    after_help = "Without a command, the interactive map starts. Press ? inside for help.\n\
                  The Mapbox token is read from ./mapbox.api or from mapbox.api next to the\n\
                  configuration file (see --token-file)."
)]
pub struct Cli {
    /// Configuration file [default: ~/.config/atlasterm/config.toml]
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// File holding the Mapbox access token
    #[arg(long, value_name = "PATH")]
    pub token_file: Option<PathBuf>,

    /// Start centered on this position, e.g. 44.8378,-0.5792
    #[arg(long, value_name = "LAT,LON", allow_hyphen_values = true)]
    pub location: Option<LatLon>,

    /// Start at this zoom level (0-22)
    #[arg(long, value_name = "LEVEL", value_parser = parse_zoom)]
    pub zoom: Option<f64>,

    /// Open the interactive search with this query
    #[arg(long, value_name = "QUERY", conflicts_with_all = ["geocode", "reverse_geocode"])]
    pub search: Option<String>,

    /// Print the places matching QUERY and exit
    #[arg(long, value_name = "QUERY", conflicts_with = "reverse_geocode")]
    pub geocode: Option<String>,

    /// Print the address at LAT,LON and exit
    #[arg(long, value_name = "LAT,LON", allow_hyphen_values = true)]
    pub reverse_geocode: Option<LatLon>,

    /// Number of results printed by --geocode (1-10)
    #[arg(long, value_name = "N", default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=10))]
    pub limit: u8,

    /// Map renderer: auto, kitty, iterm2, sixel, halfblock, ascii
    #[arg(long, value_name = "NAME")]
    pub renderer: Option<RendererChoice>,

    /// Color depth: auto, truecolor, 256, 16, none
    #[arg(long, value_name = "DEPTH")]
    pub color: Option<ColorChoice>,

    /// Mapbox style as owner/style_id, e.g. mapbox/dark-v11
    #[arg(long, value_name = "STYLE")]
    pub style: Option<String>,

    /// Position provider: auto, gpsd, nmea, geoclue, corelocation, windows, termux, ip, manual, none
    #[arg(long, value_name = "NAME")]
    pub provider: Option<ProviderChoice>,
}

fn parse_zoom(s: &str) -> Result<f64, String> {
    let z: f64 = s.parse().map_err(|_| format!("{s:?} is not a number"))?;
    if (crate::config::MIN_ZOOM..=crate::config::MAX_ZOOM).contains(&z) {
        Ok(z)
    } else {
        Err(format!("zoom must be between {} and {}", crate::config::MIN_ZOOM, crate::config::MAX_ZOOM))
    }
}

fn context_line(ctx: &AddressContext) -> Option<String> {
    let parts: Vec<&str> = [ctx.city(), ctx.region.as_deref(), ctx.country.as_deref()].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn write_place(out: &mut dyn Write, index: usize, place: &Place) -> std::io::Result<()> {
    let kind = if place.feature_type == "poi" { "point of interest" } else { place.feature_type.as_str() };
    let categories =
        if place.categories.is_empty() { String::new() } else { format!(" ({})", place.categories.join(", ")) };
    writeln!(out, "{index}. {} — {kind}{categories}", place.name)?;
    if let Some(a) = place.address_line() {
        writeln!(out, "   Address:     {a}")?;
    }
    writeln!(
        out,
        "   Coordinates: {}  ({})",
        place.position.to_decimal_string(),
        place.position.to_hemisphere_string()
    )?;
    if let Some(c) = context_line(&place.context) {
        writeln!(out, "   Context:     {c}")?;
    }
    Ok(())
}

/// `--geocode`: prints matching places (addresses, places, postcodes and
/// points of interest). Returns the number of results.
pub async fn geocode(
    client: &MapboxClient,
    query: &str,
    limit: u8,
    language: &str,
    near: Option<LatLon>,
    out: &mut dyn Write,
) -> Result<usize, ApiError> {
    let params = SearchParams { proximity: near, bbox: None, limit, types: None, poi_category: None, language };
    let places = search::forward(client, query, &params).await?;
    let io = |e: std::io::Error| ApiError::InvalidResponse(format!("cannot write output: {e}"));
    if places.is_empty() {
        writeln!(out, "No results for {query:?}.").map_err(io)?;
    }
    for (i, place) in places.iter().enumerate() {
        write_place(out, i + 1, place).map_err(io)?;
    }
    writeln!(out, "\n© Mapbox © OpenStreetMap").map_err(io)?;
    Ok(places.len())
}

/// `--reverse-geocode`: prints the address hierarchy at a point. Returns
/// whether an address was found.
pub async fn reverse_geocode(
    client: &MapboxClient,
    point: LatLon,
    language: &str,
    out: &mut dyn Write,
) -> Result<bool, ApiError> {
    let result = geocoding::reverse(client, point, language).await?;
    let io = |e: std::io::Error| ApiError::InvalidResponse(format!("cannot write output: {e}"));
    writeln!(out, "Reverse geocoding of {} ({})", point.to_decimal_string(), point.to_hemisphere_string())
        .map_err(io)?;
    let Some(best) = result.best() else {
        writeln!(out, "No address found: Mapbox has no result at this location.").map_err(io)?;
        return Ok(false);
    };
    let c = &best.context;
    let street_address = c.address.clone().or_else(|| (best.feature_type == "address").then(|| best.name.clone()));
    let country = c.country.as_ref().map(|n| match &c.country_code {
        Some(code) => format!("{n} ({code})"),
        None => n.clone(),
    });
    let rows: [(&str, Option<String>); 8] = [
        ("Address", street_address),
        ("Street", c.street.clone()),
        ("Neighborhood", c.neighborhood.clone()),
        ("Postcode", c.postcode.clone()),
        ("City", c.city().map(str::to_owned)),
        ("District", c.district.clone()),
        ("Region", c.region.clone()),
        ("Country", country),
    ];
    for (label, value) in rows {
        let value = value.unwrap_or_else(|| "not available".to_owned());
        writeln!(out, "{label:<13} {value}").map_err(io)?;
    }
    if let Some(full) = &best.full_address {
        writeln!(out, "{:<13} {full}", "Full address").map_err(io)?;
    }
    let precision = match &best.accuracy {
        Some(a) => format!("{} ({a})", best.feature_type),
        None => best.feature_type.clone(),
    };
    writeln!(out, "{:<13} {precision}", "Matched").map_err(io)?;
    let types: Vec<&str> = result.features.iter().map(|f| f.feature_type.as_str()).collect();
    writeln!(out, "{:<13} {}", "Levels", types.join(", ")).map_err(io)?;
    writeln!(out, "\n© Mapbox © OpenStreetMap").map_err(io)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_arguments() {
        let cli = Cli::try_parse_from([
            "atlasterm",
            "--location",
            "-33.8688,151.2093",
            "--zoom",
            "12",
            "--renderer",
            "halfblock",
            "--provider",
            "gpsd",
            "--color",
            "256",
        ])
        .unwrap();
        assert_eq!(cli.location, Some(LatLon { lat: -33.8688, lon: 151.2093 }));
        assert_eq!(cli.zoom, Some(12.0));
        assert_eq!(cli.renderer, Some(RendererChoice::Halfblock));
        assert_eq!(cli.provider, Some(ProviderChoice::Gpsd));
        assert_eq!(cli.color, Some(ColorChoice::Ansi256));
        assert_eq!(cli.limit, 5);
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(Cli::try_parse_from(["atlasterm", "--zoom", "40"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--location", "95,0"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--renderer", "vga"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--geocode", "x", "--reverse-geocode", "1,2"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--search", "x", "--geocode", "y"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--limit", "0"]).is_err());
    }
}

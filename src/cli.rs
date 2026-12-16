// SPDX-License-Identifier: AGPL-3.0-only
//! The command line: the interactive map's options, and commands for
//! scripts (with `--json`), the MCP server and the agent skill.

use crate::api::ServiceKind;
use crate::exchange::Format;
use crate::geolocation::ProviderChoice;
use crate::links::LinkFormat;
use crate::map::caps::{ColorChoice, RendererChoice};
use crate::routing::TravelMode;
use crate::utils::LatLon;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// AtlasTerm: interactive maps, search, business discovery, routing and
/// public transport in the terminal.
#[derive(Debug, Parser)]
#[command(
    name = "atlasterm",
    version,
    author = "Cycl0o0",
    after_help = "Without a command, the interactive map starts (on LINK, if given). Press ? inside for help.\n\
                  Places can be given as LAT,LON, \"here\", a map link or a name to search for.\n\
                  The map service's credentials are read from ./mapbox.api (or here.api, tomtom.api,\n\
                  arcgis.api) or from the same file next to the configuration file (see --service)."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// A map link or geo: URI to open (Google Maps, Apple Maps, OpenStreetMap)
    #[arg(value_name = "LINK")]
    pub link: Option<String>,

    /// Configuration file [default: ~/.config/atlasterm/config.toml]
    #[arg(long, value_name = "PATH", global = true)]
    pub config: Option<PathBuf>,

    /// Map service: mapbox, here, tomtom, esri
    #[arg(long, value_name = "NAME", global = true)]
    pub service: Option<ServiceKind>,

    /// File holding the Mapbox access token
    #[arg(long, value_name = "PATH", global = true)]
    pub token_file: Option<PathBuf>,

    /// File holding the HERE API key
    #[arg(long, value_name = "PATH", global = true)]
    pub here_key_file: Option<PathBuf>,

    /// File holding the TomTom API key
    #[arg(long, value_name = "PATH", global = true)]
    pub tomtom_key_file: Option<PathBuf>,

    /// File holding the Esri (ArcGIS Location Platform) API key
    #[arg(long, value_name = "PATH", global = true)]
    pub esri_key_file: Option<PathBuf>,

    /// Start centered on this position, e.g. 44.8378,-0.5792
    #[arg(long, value_name = "LAT,LON", allow_hyphen_values = true)]
    pub location: Option<LatLon>,

    /// Start at this zoom level (0-22)
    #[arg(long, value_name = "LEVEL", value_parser = parse_zoom)]
    pub zoom: Option<f64>,

    /// Open the interactive search with this query
    #[arg(long, value_name = "QUERY", conflicts_with_all = ["geocode", "reverse_geocode"])]
    pub search: Option<String>,

    /// Show a GPX or GeoJSON file (tracks and waypoints) on the map; repeatable
    #[arg(long, value_name = "FILE")]
    pub track: Vec<PathBuf>,

    /// Print the places matching QUERY and exit (see also `atlasterm geocode`)
    #[arg(long, value_name = "QUERY", conflicts_with = "reverse_geocode")]
    pub geocode: Option<String>,

    /// Print the address at LAT,LON and exit (see also `atlasterm reverse`)
    #[arg(long, value_name = "LAT,LON", allow_hyphen_values = true)]
    pub reverse_geocode: Option<LatLon>,

    /// Number of results printed by --geocode (1-10)
    #[arg(long, value_name = "N", default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=10))]
    pub limit: u8,

    /// Map renderer: auto, kitty, iterm2, sixel, halfblock, braille, ascii
    #[arg(long, value_name = "NAME")]
    pub renderer: Option<RendererChoice>,

    /// Color depth: auto, truecolor, 256, 16, none
    #[arg(long, value_name = "DEPTH")]
    pub color: Option<ColorChoice>,

    /// Map style of the service, e.g. mapbox/dark-v11, explore.night, street-dark, arcgis/streets
    #[arg(long, value_name = "STYLE")]
    pub style: Option<String>,

    /// Position provider: auto, gpsd, nmea, geoclue, corelocation, windows, termux, ip, manual, none
    #[arg(long, value_name = "NAME")]
    pub provider: Option<ProviderChoice>,
}

/// Commands for scripts and other programs. With `--json`, each prints one
/// JSON document. Exit status: 0 success, 1 nothing found, 2 error.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Find places, addresses, postcodes and points of interest
    Geocode {
        query: String,
        /// Prefer results near LAT,LON
        #[arg(long, value_name = "LAT,LON", allow_hyphen_values = true)]
        near: Option<LatLon>,
        /// Number of results (1-10)
        #[arg(long, value_name = "N", default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=10))]
        limit: u8,
        #[arg(long)]
        json: bool,
    },
    /// Print the address at a point
    Reverse {
        #[arg(value_name = "LAT,LON", allow_hyphen_values = true)]
        point: LatLon,
        #[arg(long)]
        json: bool,
    },
    /// Print the current position
    Locate {
        /// Position provider (default: the configured one)
        #[arg(long, value_name = "NAME")]
        provider: Option<ProviderChoice>,
        /// Longest wait for a position, in seconds
        #[arg(long, value_name = "SECONDS", default_value_t = 30)]
        timeout: u64,
        /// Only accept a precise position (not IP-based)
        #[arg(long)]
        precise: bool,
        /// Also look up the address (with the map service)
        #[arg(long)]
        address: bool,
        #[arg(long)]
        json: bool,
    },
    /// Plan a route between two places
    Route {
        /// Start: LAT,LON, "here", a map link or a place name
        #[arg(allow_hyphen_values = true)]
        from: String,
        /// Destination: LAT,LON, "here", a map link or a place name
        #[arg(allow_hyphen_values = true)]
        to: String,
        /// driving, driving-traffic, walking, cycling or transit
        #[arg(long, value_name = "MODE", default_value = "driving")]
        mode: TravelMode,
        /// Ask for alternative routes
        #[arg(long)]
        alternatives: bool,
        #[arg(long)]
        json: bool,
    },
    /// Find businesses and places around a point
    Places {
        /// Name or kind of place, e.g. "boulangerie" (or use --category)
        query: Option<String>,
        /// Category: an id of the map service (see `atlasterm categories`) or a name, e.g. cafe, pharmacy
        #[arg(long, value_name = "ID")]
        category: Option<String>,
        /// Search center: LAT,LON, "here", a map link or a place name
        #[arg(long, value_name = "PLACE", default_value = "here", allow_hyphen_values = true)]
        near: String,
        /// Search radius in meters
        #[arg(long, value_name = "METERS", default_value_t = 1000)]
        radius: u32,
        /// Number of results
        #[arg(long, value_name = "N", default_value_t = 10, value_parser = clap::value_parser!(u8).range(1..=25))]
        limit: u8,
        #[arg(long)]
        json: bool,
    },
    /// List the map service's place categories usable with `places --category`
    Categories {
        #[arg(long)]
        json: bool,
    },
    /// Next public transport departures near a stop or point (Transitous)
    Departures {
        /// LAT,LON, "here", a map link or a stop or place name
        #[arg(allow_hyphen_values = true)]
        at: String,
        /// Stops within this many meters
        #[arg(long, value_name = "METERS", default_value_t = 300)]
        radius: u32,
        /// Number of departures
        #[arg(long, value_name = "N", default_value_t = 10, value_parser = clap::value_parser!(u8).range(1..=50))]
        limit: u8,
        #[arg(long)]
        json: bool,
    },
    /// Read a map link (or LAT,LON) and print links to it for other map apps
    Link {
        /// A Google Maps, Apple Maps, OpenStreetMap or geo: link, or LAT,LON
        #[arg(allow_hyphen_values = true)]
        target: String,
        /// Print only this kind of link: openstreetmap, google, apple or geo
        #[arg(long, value_name = "FORMAT")]
        format: Option<LinkFormat>,
        #[arg(long)]
        json: bool,
    },
    /// List, export or import favorites
    Favorites {
        #[command(subcommand)]
        action: FavoritesAction,
    },
    /// Serve the Model Context Protocol on standard input and output
    Mcp {
        /// Offer a tool reporting the current position
        #[arg(long)]
        allow_location: bool,
    },
    /// Print or install the agent skill describing these commands
    Skill {
        #[command(subcommand)]
        action: Option<SkillAction>,
    },
}

#[derive(Debug, Subcommand)]
pub enum FavoritesAction {
    /// List favorites
    List {
        #[arg(long)]
        json: bool,
    },
    /// Write favorites as GPX waypoints or GeoJSON points
    Export {
        /// gpx or geojson
        #[arg(long, value_name = "FORMAT", default_value = "gpx")]
        format: Format,
        /// File to write (default: standard output)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Add the waypoints of a GPX or GeoJSON file to the favorites
    Import { file: PathBuf },
}

#[derive(Debug, Subcommand)]
pub enum SkillAction {
    /// Print the skill (SKILL.md)
    Print,
    /// Write the skill into DIR/atlasterm/ (e.g. ~/.claude/skills)
    Install {
        #[arg(long, value_name = "DIR")]
        dir: PathBuf,
    },
}

impl Cli {
    /// Parses the command line; map options are refused alongside a command.
    pub fn parse_checked() -> Cli {
        let cli = <Cli as Parser>::parse();
        if let Err(e) = cli.check() {
            let mut cmd = <Cli as clap::CommandFactory>::command();
            cmd.error(clap::error::ErrorKind::ArgumentConflict, e).exit();
        }
        cli
    }

    /// Map options (and a link) only apply to the interactive map.
    pub fn check(&self) -> Result<(), String> {
        let Some(command) = &self.command else { return Ok(()) };
        let map_options = [
            ("LINK", self.link.is_some()),
            ("--location", self.location.is_some()),
            ("--zoom", self.zoom.is_some()),
            ("--search", self.search.is_some()),
            ("--track", !self.track.is_empty()),
            ("--geocode", self.geocode.is_some()),
            ("--reverse-geocode", self.reverse_geocode.is_some()),
            ("--renderer", self.renderer.is_some()),
            ("--color", self.color.is_some()),
            ("--style", self.style.is_some()),
            ("--provider", self.provider.is_some()),
        ];
        match map_options.iter().find(|(_, set)| *set) {
            Some((name, _)) => {
                Err(format!("{name} applies to the interactive map, not to the {} command", command.name()))
            }
            None => Ok(()),
        }
    }
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Command::Geocode { .. } => "geocode",
            Command::Reverse { .. } => "reverse",
            Command::Locate { .. } => "locate",
            Command::Route { .. } => "route",
            Command::Places { .. } => "places",
            Command::Categories { .. } => "categories",
            Command::Departures { .. } => "departures",
            Command::Link { .. } => "link",
            Command::Favorites { .. } => "favorites",
            Command::Mcp { .. } => "mcp",
            Command::Skill { .. } => "skill",
        }
    }
}

fn parse_zoom(s: &str) -> Result<f64, String> {
    let z: f64 = s.parse().map_err(|_| format!("{s:?} is not a number"))?;
    if (crate::config::MIN_ZOOM..=crate::config::MAX_ZOOM).contains(&z) {
        Ok(z)
    } else {
        Err(format!("zoom must be between {} and {}", crate::config::MIN_ZOOM, crate::config::MAX_ZOOM))
    }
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
        assert!(cli.command.is_none());
    }

    #[test]
    fn parses_commands_and_links() {
        let cli =
            Cli::try_parse_from(["atlasterm", "route", "here", "-33.8,151.2", "--mode", "walk", "--json"]).unwrap();
        let Some(Command::Route { from, to, mode, json, .. }) = cli.command else { panic!() };
        assert_eq!((from.as_str(), to.as_str(), mode, json), ("here", "-33.8,151.2", TravelMode::Walking, true));
        let cli = Cli::try_parse_from(["atlasterm", "geo:44.84,-0.57"]).unwrap();
        assert_eq!(cli.link.as_deref(), Some("geo:44.84,-0.57"));
        let cli =
            Cli::try_parse_from(["atlasterm", "--config", "c.toml", "favorites", "export", "--format", "geojson"])
                .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Favorites { action: FavoritesAction::Export { format: Format::Geojson, .. } })
        ));
        assert_eq!(cli.config, Some(PathBuf::from("c.toml")));
        let cli = Cli::try_parse_from(["atlasterm", "skill", "install", "--dir", "/tmp/skills"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Skill { action: Some(SkillAction::Install { .. }) })));
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(Cli::try_parse_from(["atlasterm", "--zoom", "40"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--location", "95,0"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--renderer", "vga"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--geocode", "x", "--reverse-geocode", "1,2"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--search", "x", "--geocode", "y"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "--limit", "0"]).is_err());
        assert!(Cli::try_parse_from(["atlasterm", "route", "a", "b", "--mode", "teleport"]).is_err());
        // Map options do not mix with commands.
        let cli = Cli::try_parse_from(["atlasterm", "--zoom", "3", "locate"]).unwrap();
        assert!(cli.check().unwrap_err().contains("--zoom"));
        assert!(Cli::try_parse_from(["atlasterm", "locate", "--precise"]).unwrap().check().is_ok());
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! AtlasTerm entry point.
//!
//! Copyright (C) 2026 Cycl0o0. Licensed under the GNU Affero General Public
//! License, version 3 only.

use anyhow::Context;
use atlasterm::api::mapbox::{AccessToken, MapboxClient, TokenKind};
use atlasterm::app::{App, AppEvent, AppParts, Setting};
use atlasterm::cli::{Cli, Command};
use atlasterm::commands::{self, Outcome};
use atlasterm::config::{Config, LoggingConfig, paths, validate_style};
use atlasterm::map::MapView;
use atlasterm::map::cache::DiskCache;
use atlasterm::map::caps::TerminalCaps;
use atlasterm::map::mvt::VectorTile;
use atlasterm::map::raster::TileImage;
use atlasterm::map::tiles::{Notify, TileManager, TileSource, VectorSource};
use atlasterm::map::viewport::Viewport;
use atlasterm::storage::FavoritesStore;
use atlasterm::utils::LatLon;
use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

fn main() -> ExitCode {
    // On macOS the same executable also runs as the Core Location helper app.
    #[cfg(target_os = "macos")]
    {
        use atlasterm::geolocation::macos;
        let args: Vec<String> = std::env::args().collect();
        if args.get(1).map(String::as_str) == Some(macos::HELPER_ARG) {
            return match (args.get(2), args.get(3)) {
                (Some(socket), Some(token)) => ExitCode::from(macos::helper_main(socket, token)),
                _ => ExitCode::from(2),
            };
        }
    }
    let cli = Cli::parse_checked();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("atlasterm: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Logs go to a file (the terminal belongs to the interface). Positions
/// are never logged.
fn init_logging(config: &LoggingConfig) -> Option<PathBuf> {
    let path = config.file.clone().or_else(|| paths::state_dir().map(|d| d.join("atlasterm.log")))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).ok()?;
    }
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = fs::rename(&path, path.with_extension("log.old"));
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path).ok()?;
    let targets: Targets = config.level.parse().unwrap_or_else(|_| {
        eprintln!("atlasterm: invalid logging.level {:?}; using info", config.level);
        Targets::new().with_default(LevelFilter::INFO)
    });
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(Mutex::new(file)).with_ansi(false))
        .with(targets)
        .try_init()
        .ok()?;
    Some(path)
}

fn run(mut cli: Cli) -> anyhow::Result<ExitCode> {
    let (file_config, config_path) = Config::load(cli.config.as_deref())?;
    let mut config = file_config.clone();
    let mut overridden = Vec::new();
    if let Some(r) = cli.renderer {
        config.map.renderer = r;
        overridden.push((Setting::Renderer, file_config.clone()));
    }
    if let Some(c) = cli.color {
        config.map.color = c;
        overridden.push((Setting::Colors, file_config.clone()));
    }
    if let Some(style) = &cli.style {
        validate_style(style).map_err(anyhow::Error::msg)?;
        // One style for this session, whatever the renderer.
        config.map.style = style.clone();
        config.map.graphics_style = style.clone();
        overridden.push((Setting::Style, file_config.clone()));
        overridden.push((Setting::GraphicsStyle, file_config.clone()));
    }
    if let Some(p) = cli.provider {
        config.geolocation.provider = p;
        overridden.push((Setting::Provider, file_config.clone()));
    }
    let log_path = init_logging(&config.logging);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "AtlasTerm starting");

    let runtime =
        tokio::runtime::Builder::new_multi_thread().enable_all().build().context("cannot start the async runtime")?;
    let timeout = Duration::from_secs(config.network.timeout_secs);
    // The map needs Mapbox; commands work without it where they can.
    let client: Result<MapboxClient, String> = config
        .resolve_token_file(cli.token_file.as_deref(), &config_path)
        .map_err(|e| e.to_string())
        .and_then(|path| {
            let token = AccessToken::from_file(&path).map_err(|e| e.to_string())?;
            if token.kind() == TokenKind::Secret {
                tracing::warn!("a secret token is configured; a public token is recommended");
            }
            tracing::info!(token = %token, file = %path.display(), "token loaded");
            runtime.block_on(async { MapboxClient::new(token, timeout) }).map_err(|e| e.to_string())
        });

    let command = match (cli.command.take(), &cli.geocode, cli.reverse_geocode) {
        (Some(command), _, _) => Some(command),
        (None, Some(query), _) => {
            Some(Command::Geocode { query: query.clone(), near: cli.location, limit: cli.limit, json: false })
        }
        (None, None, Some(point)) => Some(Command::Reverse { point, json: false }),
        (None, None, None) => None,
    };
    if let Some(command) = command {
        let mut ctx = commands::Context::new(config, client);
        if let Command::Mcp { allow_location } = command {
            ctx.allow_here = allow_location;
        }
        let mut out = std::io::stdout();
        return Ok(match runtime.block_on(commands::run(command, &ctx, &mut out)) {
            Ok(Outcome::Found) => ExitCode::SUCCESS,
            Ok(Outcome::NotFound) => ExitCode::from(1),
            Err(e) => {
                eprintln!("atlasterm: {e}");
                ExitCode::from(2)
            }
        });
    }

    let client = client.map_err(anyhow::Error::msg)?;
    let result = runtime.block_on(interactive(cli, config, overridden, config_path, client));
    if let Err(e) = &result
        && let Some(path) = &log_path
    {
        tracing::error!(error = %e, "fatal error");
        eprintln!("atlasterm: see the log at {}", path.display());
    }
    result.map(|()| ExitCode::SUCCESS)
}

async fn interactive(
    cli: Cli,
    config: Config,
    overridden: Vec<(Setting, Config)>,
    config_path: PathBuf,
    client: MapboxClient,
) -> anyhow::Result<()> {
    // Files to show are read first, so that a bad one is reported before
    // the interface starts.
    let tracks = cli
        .track
        .iter()
        .map(|path| atlasterm::exchange::read_file(path))
        .collect::<Result<Vec<_>, _>>()
        .map_err(anyhow::Error::msg)?;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<AppEvent>();
    let caps = TerminalCaps::detect();

    let cache_dir = config.cache.directory.clone().or_else(|| paths::cache_dir().map(|d| d.join("tiles")));
    let disk = cache_dir.map(|dir| {
        Arc::new(DiskCache::new(
            dir,
            config.cache.max_size_mb * 1024 * 1024,
            Duration::from_secs(config.cache.max_age_hours * 3_600),
        ))
    });
    if let Some(disk) = disk.clone() {
        // Remove expired tiles and measure the cache in the background.
        tokio::task::spawn_blocking(move || {
            if let Err(e) = disk.scan_and_evict() {
                tracing::warn!(error = %e, "tile cache scan failed");
            }
        });
    }
    let tile_tx = tx.clone();
    let notify: Notify<TileImage> = Arc::new(move |loaded| {
        let _ = tile_tx.send(AppEvent::Tile(loaded));
    });
    let tiles = TileManager::new(
        Some(client.clone()),
        disk.clone(),
        TileSource { style: config.map.style.clone(), hidpi: false },
        notify,
    );
    let vector_tx = tx.clone();
    let vector_notify: Notify<VectorTile> = Arc::new(move |loaded| {
        let _ = vector_tx.send(AppEvent::VectorTile(loaded));
    });
    let vectors = TileManager::new(Some(client.clone()), disk, VectorSource::streets(), vector_notify);

    // Without a start position the world is shown until the first fix.
    let (center, zoom, positioned) = match (cli.location, config.map.default_location) {
        (Some(p), _) | (None, Some(p)) => (p, cli.zoom.unwrap_or(config.map.default_zoom), true),
        (None, None) => (LatLon { lat: 30.0, lon: 0.0 }, 2.0, false),
    };
    let mut map =
        MapView::new(Viewport::new(center, zoom), tiles, vectors, caps, config.map.renderer, config.map.color);
    map.set_language(&config.mapbox.language);
    map.set_styles(&config.map.style, &config.map.graphics_style);
    let favorites = paths::data_dir()
        .ok_or_else(|| "no data directory".to_owned())
        .and_then(|dir| FavoritesStore::load(dir.join("favorites.json")).map_err(|e| e.to_string()));

    let mut app = App::new(AppParts {
        config,
        overridden,
        config_path,
        client: Some(client),
        map,
        favorites,
        tx,
        positioned,
        first_fix_zoom: cli.zoom,
    });
    if let Some(note) = app.map.note().map(str::to_owned) {
        app.set_status(atlasterm::app::Level::Warning, note);
    }
    for content in tracks {
        app.add_file_content(&content);
    }
    if let Some(link) = &cli.link {
        app.open_link(link);
    }
    if let Some(query) = cli.search {
        app.start_search(&query);
    }
    atlasterm::tui::run(app, rx).await
}

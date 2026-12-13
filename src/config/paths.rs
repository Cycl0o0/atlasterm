// SPDX-License-Identifier: AGPL-3.0-only
//! Platform directories.
//!
//! Linux and macOS follow the XDG base directory layout (`~/.config`,
//! `~/.cache`, `~/.local/share`, `~/.local/state`), honouring the `XDG_*`
//! variables. Windows uses the known folders (`%APPDATA%`, `%LOCALAPPDATA%`).

use std::path::PathBuf;

const APP: &str = "atlasterm";

fn xdg(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).map(|p| p.join(APP))
}

#[cfg(unix)]
fn home_relative(rel: &str) -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(rel).join(APP))
}

/// Directory holding `config.toml` (and optionally `mapbox.api`).
pub fn config_dir() -> Option<PathBuf> {
    if let Some(p) = xdg("XDG_CONFIG_HOME") {
        return Some(p);
    }
    #[cfg(windows)]
    {
        dirs::config_dir().map(|p| p.join(APP))
    }
    #[cfg(unix)]
    {
        home_relative(".config")
    }
}

/// Directory for disposable data such as map tiles.
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(p) = xdg("XDG_CACHE_HOME") {
        return Some(p);
    }
    #[cfg(windows)]
    {
        dirs::cache_dir().map(|p| p.join(APP).join("cache"))
    }
    #[cfg(unix)]
    {
        home_relative(".cache")
    }
}

/// Directory for user data such as favorites.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(p) = xdg("XDG_DATA_HOME") {
        return Some(p);
    }
    #[cfg(windows)]
    {
        dirs::data_dir().map(|p| p.join(APP).join("data"))
    }
    #[cfg(unix)]
    {
        home_relative(".local/share")
    }
}

/// Directory for logs.
pub fn state_dir() -> Option<PathBuf> {
    if let Some(p) = xdg("XDG_STATE_HOME") {
        return Some(p);
    }
    #[cfg(windows)]
    {
        dirs::data_local_dir().map(|p| p.join(APP).join("state"))
    }
    #[cfg(unix)]
    {
        home_relative(".local/state")
    }
}

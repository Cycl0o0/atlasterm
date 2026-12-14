# Changelog

All notable changes to AtlasTerm are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the
project uses [semantic versioning](https://semver.org/).

## [0.2.0] - 2026-12-14

### Added

- Android build for Termux (64-bit ARM, Android 7.0 or later), with the
  system's certificate authorities read from disk and copying through the
  terminal (OSC 52).
- Termux:API location provider (`termux`): the last known position at once,
  then satellite and network fixes from one-shot requests.

### Fixed

- Startup could fail with "The cursor position could not be read" on slow
  connections (SSH, adb): clearing the screen no longer asks the terminal
  for the cursor position.
- When the approximate IP position arrived before the precise one, the map
  stayed on the IP position; it now moves to the first precise fix unless
  the map has been moved meanwhile.

## [0.1.0] - 2026-12-13

First release, by Cycl0o0.

### Added

- Interactive terminal map from Mapbox raster tiles (Static Tiles API, 512 px
  and @2x tiles) with seamless tile assembly, ancestor-tile placeholders while
  loading, keyboard and mouse panning and zooming, scale bar, compass
  orientation and attribution.
- Renderers: kitty graphics, iTerm2 inline images and Sixel at full
  resolution; Unicode half blocks in 24-bit, 256 and 16 colors; an ASCII map
  drawn from Mapbox Streets vector tiles, with names written as text.
  Automatic selection from the terminal's environment and its answers to
  capability queries; image protocols the terminal does not support are
  refused even when requested.
- Tile cache on disk (size limit, expiry following Mapbox cache headers) and
  in memory, with request deduplication, concurrency limit, cancellation and
  retries with back-off.
- Search for places, addresses, postcodes and landmarks (Mapbox Search Box),
  reverse geocoding (Mapbox Geocoding v6), coordinates in the search box.
- Point selection with address, nearby features and elevation (Mapbox
  Tilequery), geographic metadata, copy to clipboard, route ends, favorites.
- Business discovery by name and/or category within a radius around your
  position, the selected point or the map center, with contact details,
  opening hours and ratings when Mapbox provides them.
- Route planner for driving, driving with traffic, walking and cycling
  (Mapbox Directions) with alternatives, maneuvers and recalculation;
  public transport reported as unavailable; pluggable routing providers.
- Geolocation: gpsd, NMEA 0183 serial receivers, GeoClue (Linux), Core
  Location (macOS, through a helper application so that macOS can ask for
  permission), Windows Location, approximate IP positioning (BeaconDB),
  manual position, with automatic provider selection.
- Address of the current position, looked up while it is precise and again
  as it moves (can be turned off).
- Favorites, persistent settings, help and about screens, log file.
- Command line: `--location`, `--zoom`, `--search`, `--geocode`,
  `--reverse-geocode`, `--renderer`, `--color`, `--style`, `--provider`,
  `--config`, `--token-file`.
- CI (formatting, Clippy, tests on Linux, macOS and Windows, license checks)
  and a release workflow producing archives, Debian and RPM packages, a
  universal macOS binary, Windows executables and checksums.

[0.2.0]: https://github.com/Cycl0o0/atlasterm/releases/tag/v0.2.0
[0.1.0]: https://github.com/Cycl0o0/atlasterm/releases/tag/v0.1.0

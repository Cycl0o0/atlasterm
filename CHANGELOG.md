# Changelog

All notable changes to AtlasTerm are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the
project uses [semantic versioning](https://semver.org/).

## [0.4.0] - 2026-12-14

### Added

- Mapbox Standard style: `map.graphics_style` (default `mapbox/standard`) is
  used when the map is drawn with kitty, iTerm2 or Sixel graphics, and
  `map.style` (default `mapbox/streets-v12`) with half blocks; the map
  switches with the renderer. `mapbox/standard` and
  `mapbox/standard-satellite` are among the presets in Settings.

## [0.3.0] - 2026-12-14

### Added

- Public transport through Transitous: itineraries with lines in their own
  colors, stops, times, real-time delays, cancellations and transfers, and
  the next departures near any point (`t` in the information view).
- Turn-by-turn navigation (`n` in the route planner): next maneuver and
  distance, remaining distance, time and arrival, spoken instructions in the
  configured language (Mapbox voice instructions; termux-tts-speak, say,
  spd-say/espeak, Windows speech), system notifications, rerouting after
  leaving the route, arrival.
- Commands for scripts with JSON output: `geocode`, `reverse`, `locate`,
  `route`, `places`, `categories`, `departures`, `link`, `favorites`
  (`list`, `export`, `import`). Places can be given as coordinates, `here`,
  a map link or a name.
- Map links: Google Maps (including short links), Apple Maps, OpenStreetMap
  and `geo:` links open on the map (`atlasterm LINK`, or in the search);
  `k` copies a link to the selected point or the position; Linux desktop
  entry for `geo:` links; Termux share target.
- GPX and GeoJSON: favorites export and import, tracks and waypoints on the
  map (`--track`).
- MCP server (`atlasterm mcp`, protocol revisions 2025-03-26 to 2026-07-28),
  with the position and favorites only behind `--allow-location`.
- Agent skill (`skills/atlasterm`, `atlasterm skill install`).

### Changed

- Commands work without a Mapbox token where they can (public transport,
  links, favorites, position).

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

[0.4.0]: https://github.com/Cycl0o0/atlasterm/releases/tag/v0.4.0
[0.3.0]: https://github.com/Cycl0o0/atlasterm/releases/tag/v0.3.0
[0.2.0]: https://github.com/Cycl0o0/atlasterm/releases/tag/v0.2.0
[0.1.0]: https://github.com/Cycl0o0/atlasterm/releases/tag/v0.1.0

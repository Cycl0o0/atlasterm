# Testing guide

```sh
cargo test --all-targets          # everything that needs no network or daemon
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
```

The test suite never contacts a map service, nor the routing and public
transport services. HTTP is served by
[wiremock](https://crates.io/crates/wiremock) mock servers on `127.0.0.1`.
The fixtures in `tests/fixtures/` are trimmed copies of real Mapbox
responses; the answers of HERE, TomTom and Esri in the tests have the
shape of the real ones with made-up content, because their terms do not
allow publishing their data. Mocks exist only in tests; the production code
paths are the ones exercised. No test reads the credential files of the
project folder (where `cargo test` runs): the tests that build the
interface give every service a key file that does not exist.

## What is covered

| Area | Where |
|---|---|
| Coordinate parsing, formatting, DMS | `src/utils/coords.rs` |
| Distances, durations, units, truncation | `src/utils/format.rs` |
| Geodesic distance, bearing, destination, bounding boxes | `src/utils/geodesy.rs` |
| Configuration defaults, parsing, validation, round trip, the services and their styles, files written before 1.0, lookup of the credential files | `src/config/mod.rs` |
| Token format, redaction, token files | `src/api/mapbox/token.rs` |
| API keys of HERE, TomTom and Esri: format, files, redaction | `src/api/key.rs` |
| API response parsing (geocoding, search, directions, tilequery) | `src/api/*/mod.rs` with fixtures |
| Mapbox clients over HTTP, error mapping (401, 403, 404, 429, 5xx), timeouts, invalid JSON, network failure | `tests/api_mock.rs` |
| HERE: places, addresses, opening hours, routes and maneuvers, flexible polylines, categories, supplier notices by style, zoom and area | `src/api/here/*.rs` |
| TomTom: places, addresses, opening hours, kinds of places | `src/api/tomtom/*.rs` |
| Esri: errors in bodies and statuses, notices, places, addresses, kinds of results, telephones, routes and maneuvers, travel modes, categories | `src/api/esri/*.rs` |
| Elevation read from terrain tiles | `src/api/elevation.rs` |
| What a vector tile holds at and near a point (HERE, TomTom, Esri): areas the point is in, lines and points within the radius, the nearest locality, the nearest places only, geometry | `src/map/surroundings.rs` |
| Valhalla: routes, maneuvers, errors | `src/api/valhalla/mod.rs` |
| HERE, TomTom and Esri over HTTP: check of the key, notices, search, reverse geocoding, businesses by category and by name, routes (Esri's walking mode asked for once), tiles (raster, vector, empty, satellite, high density, the key in a header or the query), elevation, what is near a point from the vector tile under it, error messages (Esri's in bodies of successful answers, never with the key); routes from Valhalla with TomTom, and for cycling with Esri | `tests/services.rs` |
| Web Mercator projection, tile addressing, wrapping | `src/map/projection.rs` |
| Viewport, screen/geo conversion, zoom anchoring, fitting | `src/map/viewport.rs` |
| Tile assembly: 1:1 copy across tile seams, ancestors, wrap, poles, resampling | `src/map/compose.rs` |
| Disk cache: storage, expiry, corruption, eviction | `src/map/cache.rs` |
| Tile downloads, validation, deduplication, cache reuse, cancellation, failures | `tests/tiles.rs` |
| Rasterization, color quantization | `src/map/raster.rs`, `src/map/renderer.rs` |
| Vector tile decoding (points, lines, polygons, values, malformed data) | `src/map/mvt.rs` |
| Text maps (braille, ASCII): lines as dots, areas as backgrounds and block characters, routes above roads, the accuracy circle, labels and their placement at the edges, street names along sloping streets, shields, borders, wide characters, road symbols, readable colors; the tiles of HERE, TomTom and Esri read in their own words; room kept for street names among points of interest | `src/map/textmap.rs` |
| kitty / iTerm2 / Sixel encoding (decoded back and compared) | `src/map/graphics.rs` |
| Terminal capability detection, query answers, UTF-8 decoding told by the cursor position, refusal of unsupported protocols (Terminal.app, Linux console, Termux 0.118), renderers offered in the settings | `src/map/caps.rs` |
| Core Location helper protocol | `src/geolocation/macos.rs` |
| Termux:API messages, streamed JSON, request loop with a fake `termux-location`, refusals | `src/geolocation/termux.rs` |
| Android trust store: system stores, Termux bundle, `SSL_CERT_FILE` | `src/api/mapbox/roots.rs` |
| A precise fix replaces the view chosen for an IP position (unless the map was moved) | `tests/ui.rs` |
| Map links: geo:, Google (place coordinates, search, directions), Apple, OpenStreetMap; making links; short links by their redirect | `src/links.rs`, `tests/links.rs` |
| GPX and GeoJSON reading and writing, entities refused | `src/exchange.rs` |
| Command line: commands, map options refused with a command, commands without credentials, favorites round trip, skill install | `src/cli.rs`, `tests/cli.rs` |
| Commands' text and JSON output (geocoding) | `tests/api_mock.rs` |
| Transitous: itineraries, departures, request spacing, errors; transit routes and departures as commands and MCP tool; routes without credentials through the routing service that needs no key | `src/api/transitous/mod.rs`, `tests/transit.rs` |
| MCP: handshake, discovery, per-request versions, tool list with and without location, tool calls and errors | `src/mcp.rs` |
| Navigation: progress, spoken instructions at the right distances, leaving the route, arrival, routes crossing themselves | `src/navigation.rs` |
| Navigation in the application: start from the planner, instructions, arrival, public transport not rerouted | `tests/navigation.rs` |
| The agent skill follows the Agent Skills format | `src/commands.rs` |
| Address of the current position: precise fixes only, rate limit, display | `tests/position_address.rs` |
| NMEA parsing and checksums, fix assembly | `src/geolocation/nmea.rs` |
| NMEA receiver on a real pseudo-terminal serial port (Linux) | `tests/geolocation.rs` |
| gpsd protocol parsing and a gpsd server conversation | `src/geolocation/gpsd.rs`, `tests/geolocation.rs` |
| IP positioning, manual provider, provider errors | `src/geolocation/*.rs` |
| Route planner (unsupported modes, mode mismatch) and route geometry | `src/routing/mod.rs`, `src/api/directions/mod.rs` |
| Business search radius filtering | `src/places/mod.rs`, `tests/api_mock.rs` |
| Favorites and atomic writes | `src/storage/mod.rs` |
| Command line: help, version, errors, invalid arguments and tokens | `src/cli.rs`, `tests/cli.rs` |
| Interface at many terminal sizes (including too small), every view, keyboard, mouse, settings persistence, the braille map without images, the renderers a terminal is offered, redrawing the screen; a change of map service (map, header, notices, About), services without credentials | `tests/ui.rs` |

`tests/live_daemons.rs` contains tests against real gpsd and GeoClue
daemons. They are ignored by default.

## Running the daemon tests in a container

The following, run in a Debian container (`gpsd gpsd-clients geoclue-2.0
dbus python3` installed, the source in `/src`), starts real daemons and runs
the ignored tests:

```sh
# gpsd, replaying a generated NMEA log with gpsfake
python3 - > /tmp/track.nmea <<'EOF'
import functools
def s(b): return "$%s*%02X" % (b, functools.reduce(lambda a, c: a ^ ord(c), b, 0))
for i in range(40):
    t = "1200%02d.00" % i
    print(s(f"GPGGA,{t},4450.268,N,00034.752,W,1,09,0.8,17.0,M,49.0,M,,"))
    print(s(f"GPRMC,{t},A,4450.268,N,00034.752,W,000.5,090.0,131226,,,A"))
EOF
gpsfake -q -c 0.1 -P 2947 /tmp/track.nmea &
ATLASTERM_TEST_GPSD=127.0.0.1:2947 ATLASTERM_TEST_EXPECT=44.8378,-0.5792 \
  cargo test --test live_daemons -- --ignored gpsd_daemon

# GeoClue with its static source and the demo agent
mkdir -p /run/dbus && dbus-daemon --system --fork
printf '44.8378\n-0.5792\n17\n10\n' > /etc/geolocation
cat /src/packaging/linux/geoclue-atlasterm.conf >> /etc/geoclue/geoclue.conf
runuser -u geoclue -- /usr/libexec/geoclue &
/usr/libexec/geoclue-2.0/demos/agent &
ATLASTERM_TEST_EXPECT=44.8378,-0.5792 \
  cargo test --test live_daemons -- --ignored geoclue_daemon
```

## Manual checks

Things the automated tests cannot see:

- **Rendering in real terminals.** Run `atlasterm --location 44.8378,-0.5792`
  with each renderer (`--renderer kitty|iterm2|sixel|halfblock|braille|ascii`) and
  color depth (`--color truecolor|256|16|none`), pan across tile borders,
  zoom in and out, resize the window, open every view.
- **Live data of each service.** `atlasterm --geocode "Eiffel Tower"` and
  `atlasterm --reverse-geocode 44.8378,-0.5792` with real credentials, for
  each of `--service mapbox`, `here`, `tomtom` and `esri`; in the interface, a
  search, a business search, a point selection (address, elevation, what
  is nearby) and a route; the braille map and a map of images at several
  zoom levels; a change of service in the settings; the notice on the map
  (HERE's names the suppliers of the area in view).
- **Location hardware and services.** A GNSS receiver through gpsd and
  directly (NMEA); GeoClue on a desktop; Core Location on macOS (the
  permission dialog on first use, then a fix and its address); Windows
  Location on Windows (with location access on and off).
- **Android.** In Termux on a phone: `atlasterm --geocode "Eiffel Tower"`,
  the map, and the position from Termux:API (with the app missing, the
  permission refused, and indoors).
- **Navigation outdoors.** Walk or drive a planned route with a GNSS
  position (phone in Termux, gpsd): instructions before each turn, voice
  (`v`), notifications, a new route after leaving it, arrival.
- **MCP clients.** `claude mcp add atlasterm -- atlasterm mcp`, then ask for
  places, routes and departures.
- **Terminals without image support.** In Terminal.app, `--renderer sixel`
  must give the braille map with a message and no escape sequences printed
  on the screen, also when Sixel is chosen in the settings.
- **Locales.** `LANG=C atlasterm` in a UTF-8 terminal must still give the
  braille map (and the ASCII map inside tmux started the same way).
- **Fonts.** The braille map in the terminals you care about: dots that
  line up from cell to cell, block characters at the edges of water and
  parks, markers (`●`, `▣`) one cell wide.

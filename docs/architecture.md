# Architecture

AtlasTerm is a single Rust crate: a library (`src/lib.rs`) holding all the
logic, and a small binary (`src/main.rs`) that parses the command line,
loads the configuration and the token, and starts the interface or a
command.

## Modules

```
src/
├── main.rs            entry point: CLI, logging, token, runtime
├── cli.rs             clap definitions, --geocode / --reverse-geocode
├── app.rs             application state, input handling, background requests
├── tui.rs             terminal setup/restore, event loop
├── ui/                drawing (ratatui): layout, panels, text input, theme
├── config/            config.toml model, validation, platform directories
├── api/
│   ├── mapbox/        HTTP client, token handling, error mapping, Android trust store
│   ├── geocoding/     Geocoding v6 (reverse)
│   ├── search/        Search Box (forward, category, category list)
│   ├── directions/    Directions v5
│   └── tilequery/     Tilequery (nearby features, elevation contours)
├── map/
│   ├── projection.rs  Web Mercator, tile addressing
│   ├── viewport.rs    center/zoom, screen ↔ geographic transforms
│   ├── tiles.rs       tile loading (raster and vector): memory cache, downloads, retries
│   ├── cache.rs       disk cache with expiry and size limit
│   ├── raster.rs      RGB images, overlay drawing primitives
│   ├── compose.rs     assembling the view from tiles
│   ├── renderer.rs    half-block output, color quantization
│   ├── mvt.rs         Mapbox Vector Tile (protobuf) decoder
│   ├── ascii.rs       the ASCII map, drawn from vector tiles
│   ├── graphics.rs    kitty, iTerm2 and Sixel encoders
│   ├── caps.rs        terminal capabilities: environment, queries, renderer choice
│   └── mod.rs         MapView: ties the pipeline together
├── geolocation/       providers: gpsd, nmea, geoclue, macos, windows, termux, ip
├── routing/           RouteProvider trait, Mapbox provider, planner
├── places/            business search within a radius
├── storage/           atomic file writes, favorites
└── utils/             coordinates, formatting, geodesy, clipboard
```

The separation follows the data: `api` knows HTTP and JSON, `map` knows
pixels, `geolocation` knows devices and system services, `ui` knows the
terminal, and `app` connects them. Platform-specific code is confined to
`geolocation/{geoclue,macos,windows,termux}.rs`, `api/mapbox/roots.rs`, `config/paths.rs`,
`utils/clipboard.rs` and `packaging/macos/Info.plist` (the Core Location
helper app's identity).

## Concurrency model

A multi-threaded Tokio runtime runs everything. The interface runs one loop
(`tui.rs`) that waits for the first of: a terminal event (keys, mouse,
resize, paste), an `AppEvent` from background work, or a 250 ms tick. Every
network request, tile download, clipboard command and location provider is a
separate task that reports back through an unbounded channel as an
`AppEvent`; results carry a request id so that stale answers (for example
an earlier search) are ignored. All queued events are handled before the
next frame is drawn, so bursts cost one frame. The frame is drawn inside a
synchronized update (`CSI ? 2026`) to avoid tearing.

Blocking work runs off the async threads: PNG and vector tile decoding and
disk I/O in `spawn_blocking`, the NMEA serial reader on a dedicated thread,
Windows Location polling in `spawn_blocking`. Core Location runs in a
separate helper process (`AtlasTerm.app`, the same executable started in
helper mode): macOS grants location permission only to applications, and
Core Location needs the main thread's run loop. The helper sends its
positions as JSON lines over a Unix socket to a thread in AtlasTerm.

Before the loop starts, `tui.rs` asks the terminal for its device
attributes, Sixel color registers and cell size, and for kitty graphics
support except in terminals that would print that query (`caps.rs`). The
answers are read straight from the terminal before the event reader exists,
and decide which graphics protocols may be used, even when they are only
chosen later in the settings. The screen is cleared afterwards, in case the
terminal printed a query it did not understand.

## Map pipeline

1. **Viewport.** The view has a center and a fractional zoom in the
   256-pixel web map convention. The map area becomes a raster: one pixel
   per cell column and two per row for half blocks, or the cell size in
   pixels for terminal graphics (capped at 3 megapixels except for Sixel,
   whose height is a multiple of six; the terminal scales the image). The
   ASCII map uses its own path, described below.
2. **Tile zoom.** Mapbox 512-pixel tiles (1024 with `@2x` on high-density
   displays) are requested at the zoom whose pixels are at least as dense as
   the output and at most twice as dense. At whole zoom levels the copy is
   exactly 1:1.
3. **Composition** (`compose.rs`). Every output pixel is mapped to the
   global pixel space of that tile zoom and sampled from the tile covering
   it: nearest at 1:1 (sharp), area-averaged when shrinking, bilinear when
   enlarging. Because sampling ignores tile boundaries, neighbouring tiles
   join without seams, and the scale is uniform. The world wraps
   horizontally; outside ±85.05° latitude is background. A tile not yet in
   memory is replaced by the matching quarter of a loaded ancestor (up to six
   levels up), or by the average color of the loaded tiles.
4. **Overlays.** Routes, the accuracy circle and, for terminal graphics,
   markers and the crosshair are drawn into the raster (anti-aliased).
5. **Output.** Half blocks: `▀` with the upper pixel as foreground and the
   lower as background, colors quantized to the terminal's depth (xterm 256
   cube and gray ramp, or a hue-preserving 16-color mapping). Graphics: the
   raster is encoded (kitty: zlib-compressed RGB in 4 KiB chunks with
   alternating image ids so the old image disappears only after the new one
   is placed; iTerm2: PNG; Sixel: a 6×6×6 palette in registers 16–231 with
   ordered dithering, at most one image every 150 ms) and written after the
   frame over the map area, whose cells ratatui is told to skip. In
   character modes markers are drawn as glyphs.
6. **Caching.** The composed frame is kept and reused while the viewport,
   raster size, loaded tiles and overlays are unchanged; terminal graphics
   are re-sent only when the frame or the area changes.

### ASCII map

Raster tiles do not survive being reduced to one character per cell, so the
ASCII renderer (`ascii.rs`) draws from Mapbox Streets v8 vector tiles
(`/v4/mapbox.mapbox-streets-v8/{z}/{x}/{y}.vector.pbf`, decoded by `mvt.rs`
and loaded by the same `TileManager` as raster tiles). Each cell spans eight
map pixels across and sixteen down. Areas are filled by scanline (water `~`,
vegetation `,`, buildings `:` from zoom 19), lines are traced through the
cells they cross; a road cell gets `-`, `|`, `/` or `\` from the direction
of the roads through it and `+` where directions meet, railways `#`, paths
`.`. Road classes appear from a minimum zoom each, like a map style. Labels
(places, natural features, stations with `o`, points of interest with `*`)
are placed by importance and distance from the center without overlapping;
street names are written along the longest horizontal stretch of their
road. The result is cached until the view or the loaded tiles change; while
tiles load, a loaded ancestor tile stands in.

## Tile loading

`TileManager` keeps decoded tiles in memory (256 MB, least recently used
first, never evicting visible tiles), deduplicates requests, limits
downloads to eight at a time, and drops queued downloads whose tile left the
view before they start. A download first looks in the disk cache
(`cache.rs`): one file per tile with a header holding the fetch time and the
lifetime (the response's `max-age`, capped by `max_age_hours`), followed by
the bytes as received. Responses must have the expected content type
(`image/*` for raster tiles, `application/*` for vector tiles) and decode
(raster tiles to the expected size) before being cached. Failures are retried with
exponential back-off (2 s up to 2 min for network errors, the server's
`Retry-After` for rate limits, 1 to 15 min for authorization errors).
Changing the style or resolution starts a new generation; late results of
the old one are discarded.

## Mapbox client

`MapboxClient` wraps one `reqwest` client (rustls with the `ring` provider,
the system trust store through `rustls-platform-verifier`, HTTP/2, gzip).
On Android that verifier needs the Java runtime, which a program running in
Termux does not have, so the system's certificate authorities are read from
disk instead (`roots.rs`: the updatable Conscrypt store, the system image's
store, or Termux's bundle; `SSL_CERT_FILE` overrides them).
The base URL must be HTTPS; plain HTTP is accepted only for loopback
addresses, which the tests use. The token is added as a query parameter at
send time and never appears in logs or error messages: transport errors are
stripped of their URL and any `access_token=` text is redacted. HTTP
statuses map to `ApiError` variants (unauthorized, forbidden, not found,
rate limited with retry delay, invalid request, server error, timeout,
network, invalid response) that the interface turns into messages.

| Feature | Endpoint |
|---|---|
| Map tiles | Static Tiles `/styles/v1/{style}/tiles/512/{z}/{x}/{y}[@2x]` |
| Search (all kinds), business search | Search Box `/search/searchbox/v1/forward`, `/category/{id}`, `/list/category` |
| Reverse geocoding (selected point, your position) | Geocoding v6 `/search/geocode/v6/reverse` |
| Routes | Directions v5 `/directions/v5/mapbox/{profile}/{coordinates}` |
| ASCII map | Vector Tiles `/v4/mapbox.mapbox-streets-v8/{z}/{x}/{y}.vector.pbf` |
| Nearby features, elevation | Tilequery `/v4/mapbox.mapbox-streets-v8,mapbox.mapbox-terrain-v2/tilequery/{lon},{lat}.json` |
| Token check | Tokens `/tokens/v2` |

Forward search uses the Search Box API rather than Geocoding v6 because v6
has no points of interest: landmarks such as "Eiffel Tower" or stations such
as "Bordeaux Saint-Jean" would not be found.

## Routing

`routing::RouteProvider` is the extension point:

```rust
pub trait RouteProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn supports(&self, mode: TravelMode) -> bool;
    fn route<'a>(&'a self, request: &'a RouteRequest) -> RouteFuture<'a>;
}
```

`RoutePlanner` holds a list of providers and sends each request to the first
that supports the mode; it also discards any route whose mode differs from
the request, so a provider can never present, say, a driving route as a
cycling one. `MapboxRouter` covers driving, driving with traffic, walking and
cycling. Public transport has no provider: the planner returns
`RoutingError::Unsupported` with the reason. Adding a transit service (for
example a GTFS-based or MOTIS server) means implementing `RouteProvider` and
registering it in `App::new`.

## Geolocation

Each provider is a function that streams `LocationEvent`s (`Fix` or
`Status`) to a sink and returns only when it stops for good
(`ProviderError::Unavailable` or `Denied`); transient problems are reported
as statuses and retried internally. `LocationService` runs the configured
provider, or the automatic chain described in
[geolocation.md](geolocation.md), and stops everything when dropped. The
interface keeps the latest fix and status of each provider and chooses the
best fix.

## Persistence

`storage::write_atomic` writes to an exclusively created temporary file in
the target directory (mode 0600 on Unix), syncs it and renames it over the
target, so a crash never leaves a half-written configuration or favorites
file. Favorites (`favorites.json`, versioned) hold names and coordinates
only.

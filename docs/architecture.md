# Architecture

AtlasTerm is a single Rust crate: a library (`src/lib.rs`) holding all the
logic, and a small binary (`src/main.rs`) that parses the command line,
loads the configuration and the credentials of the map service in use, and
starts the interface or a command.

## Modules

```
src/
├── main.rs            entry point: CLI, logging, credentials, runtime
├── cli.rs             clap definitions: map options and commands
├── commands.rs        the commands for scripts (text and JSON)
├── output.rs          JSON shapes shared by the commands and the MCP server
├── mcp.rs             MCP server (JSON-RPC over standard input and output)
├── resolve.rs         "here", LAT,LON, map links and names → a point
├── locate.rs          one position for commands (runs the providers)
├── links.rs           reading and making map links (Google, Apple, OSM, geo:)
├── exchange.rs        GPX and GeoJSON
├── navigation.rs      turn-by-turn guidance, voice, notifications
├── app.rs             application state, input handling, background requests
├── tui.rs             terminal setup/restore, event loop
├── ui/                drawing (ratatui): layout, panels, text input, theme
├── config/            config.toml model, validation, platform directories
├── api/
│   ├── service.rs     the map services: ServiceKind, MapService, tile requests, notices
│   ├── key.rs         API keys of HERE, TomTom and Esri: files, format, redaction
│   ├── mapbox/        Mapbox client, token handling, shared HTTP helpers and errors, Android trust store
│   ├── geocoding/     reverse geocoding: the shared result, Mapbox Geocoding v6
│   ├── search/        search: the shared place, Mapbox Search Box (forward, category, category list)
│   ├── directions/    Mapbox Directions v5 (with voice instructions)
│   ├── tilequery/     Mapbox Tilequery (nearby features, elevation contours)
│   ├── here/          HERE client; search, reverse geocoding, places, routing, flexible polyline,
│   │                  categories, supplier notices
│   ├── tomtom/        TomTom Orbis client; search, reverse geocoding, places, kinds of places
│   ├── esri/          Esri (ArcGIS Location Platform) client; search, reverse geocoding,
│   │                  places, routing, categories, notices, elevation
│   ├── elevation.rs   elevation of a point (HERE and TomTom terrain tiles, Esri's service)
│   ├── nearby.rs      what is at and around a point, per service
│   ├── valhalla/      Valhalla (routes without a key)
│   └── transitous/    Transitous (MOTIS 2): itineraries, departures
├── map/
│   ├── projection.rs  Web Mercator, tile addressing
│   ├── viewport.rs    center/zoom, screen ↔ geographic transforms
│   ├── tiles.rs       tile loading (raster and vector): memory cache, downloads, retries
│   ├── cache.rs       disk cache with expiry and size limit
│   ├── raster.rs      RGB images, overlay drawing primitives
│   ├── compose.rs     assembling the view from tiles
│   ├── renderer.rs    half-block output, color quantization
│   ├── mvt.rs         Mapbox Vector Tile (protobuf) decoder
│   ├── textmap.rs     text maps (braille, ASCII), drawn from vector tiles
│   ├── surroundings.rs what a vector tile holds at and around a point (HERE, TomTom, Esri)
│   ├── graphics.rs    kitty, iTerm2 and Sixel encoders
│   ├── caps.rs        terminal capabilities: environment, queries, renderer choice
│   └── mod.rs         MapView: ties the pipeline together
├── geolocation/       providers: gpsd, nmea, geoclue, macos, windows, termux, ip
├── routing/           RouteProvider trait; Mapbox, HERE, Valhalla and Transitous providers; planner
├── places/            business search within a radius
├── storage/           atomic file writes, favorites
└── utils/             coordinates, formatting, geodesy, country codes, clipboard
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
support except in terminals that would print that query (`caps.rs`). It
also writes a braille character (three bytes in UTF-8) in the corner of the
screen and asks for the cursor position: one column further means that the
terminal decodes UTF-8, three that it takes every byte for a character.
That answer replaces the guess made from the locale variables, except
inside tmux or screen, which answer for their own screen whatever they send
to the terminal behind them. The answers are read straight from the
terminal before the event reader exists, and decide whether Unicode and
which graphics protocols may be used, even when a renderer is only chosen
later in the settings. The screen is cleared afterwards, in case the
terminal printed a query it did not understand.

## Map pipeline

1. **Viewport.** The view has a center and a fractional zoom in the
   256-pixel web map convention. The map area becomes a raster: one pixel
   per cell column and two per row for half blocks, or the cell size in
   pixels for terminal graphics (capped at 3 megapixels except for Sixel,
   whose height is a multiple of six; the terminal scales the image). The
   braille and ASCII maps use their own path, described below.
2. **Tile zoom.** Tiles are requested at the zoom whose pixels are at least
   as dense as the output and at most twice as dense; at whole zoom levels
   the copy is exactly 1:1. Their size depends on the service
   (`TileSource::tile_px`): Mapbox's and HERE's are 512 pixels (1024 with
   Mapbox's `@2x` on high-density displays, where HERE draws its 512 pixels
   twice as large with `scale=2`); TomTom's are 256 pixels, or 512 for high
   density (its satellite images always 256); Esri's are 512 pixels, without
   a denser version, and its imagery 256.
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

### Text maps

Raster tiles do not survive being reduced to characters, so the braille and
ASCII maps (`textmap.rs`) are drawn from the vector tiles of the service in
use: Mapbox Streets v8, HERE's OMV tiles, TomTom's Orbis tiles or Esri's
World Basemap v2, loaded by the same `TileManager` as raster tiles and
decoded by `mvt.rs`, which keeps only the layers that are drawn. The four
describe the same things in different words (a `road` layer with a
`class`, a `roads` layer with a `kind`, or with a `category`, a `Road`
layer whose kinds are numbers…), so `textmap.rs` has one small adapter per
schema (`Schema`) that reads a feature and calls shared operations: fill an
area with a ground, stroke a road of a class, add the label of a place, a
water, a stop or a point of interest. Everything after that is common.
Each cell spans eight map pixels across and sixteen down, and holds a grid
of dots: 2×4 with braille characters, one in ASCII.

1. **Areas** are filled by scanline, one ground per dot: land, sand, ice,
   wood, park, building or water, the later ones covering the earlier.
2. **Lines** are traced dot by dot: borders, waterways, ferries, railways,
   paths and roads, each class from a minimum zoom, like a map style (one
   level earlier with braille, whose dots resolve more). Paths, railways,
   ferries, tunnels and regional borders are dashed, with dashes counted
   from the map's corner so that the pieces of a line agree; motorways and
   trunk roads are two dots wide from zoom 12. Where lines cross, the dot
   goes to the more important class. Routes, public transport lines,
   tracks and the dotted circle of the position's accuracy are lines of
   the same canvas, above the roads.
3. **Cells** are composed from their dots. With braille, the dots holding
   a line make the character (`U+2800` plus one bit per dot), in the color
   of the cell's most important line, on the background color of the
   cell's main ground. A cell without a line that the edge of an area
   crosses gets a quadrant block character (`▌`, `▞`, `▟`…) in the color
   of its second ground. In ASCII a road cell gets `-`, `|`, `/` or `\`
   from the directions of the roads through it and `+` where directions
   meet, railways `#`, paths and borders `.`, waterways `~`, and areas are
   filled with a symbol (water `~`, vegetation `,`, buildings `:`) on
   their background color. Without colors both maps show areas by these
   symbols alone.
4. **Texts** are kept apart from the cells and written over them, so that
   wide characters keep their width. Places, waters and landforms,
   airports, road numbers (shields with the colors the data describes, no
   more than one for every 200 cells of map) and stations are placed by
   importance, then by distance from the center, without overlapping. Of
   the points of interest, the most important are placed next (one for
   every 300 cells), then the street names, then the other points where
   room is left: a service may give more points than a screen can name.
   The pieces of a road with one name are joined, and the name is written
   along a level stretch of it or, where the street slopes, stepping one
   row between words. Importance is each service's own: Mapbox's ranks,
   TomTom's display classes and priorities, HERE's and Esri's suggested
   zoom levels, with landmarks before utilities among equals.

Colors come from one palette for 24-bit terminals and another, made of
colors of the xterm palette, for 256 and 16 colors, where dark shades would
otherwise be rounded to gray. The result is cached until the view, the
loaded tiles or the lines drawn over the map change; while tiles load, a
loaded ancestor tile stands in.

## Tile loading

`TileManager` keeps decoded tiles in memory (256 MB, least recently used
first, never evicting visible tiles), deduplicates requests, limits
downloads to eight at a time, and drops queued downloads whose tile left the
view before they start. A download first looks in the disk cache
(`cache.rs`): one file per tile with a header holding the fetch time and the
lifetime (the response's `max-age`, capped by `max_age_hours`), followed by
the bytes as received. A tile whose response names no lifetime is not kept,
nor are HERE's satellite images, which its terms exclude. Responses must
have the expected content type (`image/*` for raster tiles, `application/*`
for vector tiles; an answer without content is an empty vector tile) and
decode (raster tiles to the expected size) before being cached. Failures are retried with
exponential back-off (2 s up to 2 min for network errors, the server's
`Retry-After` for rate limits, 1 to 15 min for authorization errors).
Changing the service, the style or the resolution starts a new generation;
late results of the old one are discarded.

## Map services

`api::MapService` is the client of the service in use, one of four
(`ServiceKind`): `MapboxClient`, `HereClient`, `TomTomClient` or
`EsriClient`. The rest of
the program asks it, not a service by name: `search::forward`,
`geocoding::reverse`, `places::search_places`, `nearby::around` and the
tile managers take a `MapService` and give the same types whichever answers
(`Place`, `ReverseGeocode`, `Surroundings`, tiles). Each service module
turns its own answers into those types: feature types and maneuvers in
shared words, opening hours as a week, country codes with two letters.
The service is chosen at startup (`map.service`, `--service`) and can be
replaced while the interface runs (`App::set_service`), which resets what
belongs to a service: tiles, categories, the planner, the notices.

The clients share one `reqwest` setup (rustls with the `ring` provider, the
system trust store through `rustls-platform-verifier`, HTTP/2, gzip).
On Android that verifier needs the Java runtime, which a program running in
Termux does not have, so the system's certificate authorities are read from
disk instead (`roots.rs`: the updatable Conscrypt store, the system image's
store, or Termux's bundle; `SSL_CERT_FILE` overrides them).
Base URLs must be HTTPS; plain HTTP is accepted only for loopback
addresses, which the tests use. Credentials are added at send time and
never appear in logs or error messages: Mapbox's token and HERE's key are
query parameters (transport errors are stripped of their URL and any
`access_token=` or `apiKey=` text is redacted), TomTom's key is a request
header, and so is Esri's (`X-Esri-Authorization`) except for its two tile
servers, which only take it as the `token` query parameter. HTTP statuses
map to `ApiError` variants (unauthorized, forbidden,
not found, rate limited with retry delay, invalid request, server error,
timeout, network, invalid response) whose messages name the service and
the file to check.

| Feature | Mapbox (`api.mapbox.com`) |
|---|---|
| Map tiles | Static Tiles `/styles/v1/{style}/tiles/512/{z}/{x}/{y}[@2x]` |
| Search (all kinds), business search | Search Box `/search/searchbox/v1/forward`, `/category/{id}`, `/list/category` |
| Reverse geocoding (selected point, your position) | Geocoding v6 `/search/geocode/v6/reverse` |
| Routes | Directions v5 `/directions/v5/mapbox/{profile}/{coordinates}` |
| Braille and ASCII maps | Vector Tiles `/v4/mapbox.mapbox-streets-v8/{z}/{x}/{y}.vector.pbf` |
| Nearby features, elevation | Tilequery `/v4/mapbox.mapbox-streets-v8,mapbox.mapbox-terrain-v2/tilequery/{lon},{lat}.json` |
| Token check | Tokens `/tokens/v2` |

Forward search uses the Search Box API rather than Geocoding v6 because v6
has no points of interest: landmarks such as "Eiffel Tower" or stations such
as "Bordeaux Saint-Jean" would not be found.

| Feature | HERE (one host per service) |
|---|---|
| Map tiles | Raster Tile v3 `maps.hereapi.com/v3/base/mc/{z}/{x}/{y}/{png8\|jpeg}?style=…&size=512[&scale=2]&lang=…` |
| Search, business search by name | Geocoding & Search v7 `discover.search.hereapi.com/v1/discover` (near a point, in a circle, or in the world) |
| Business search by category, places near a point | `browse.search.hereapi.com/v1/browse` |
| Reverse geocoding | `revgeocode.search.hereapi.com/v1/revgeocode` |
| Routes | Routing v8 `router.hereapi.com/v8/routes` (flexible polyline, actions) |
| Braille and ASCII maps | Vector Tile v2 `vector.hereapi.com/v2/vectortiles/base/mc/{z}/{x}/{y}/omv` |
| Elevation | Raster Tile v3, style `dem` (heights in the colors) |
| Key check | the vector tile of the whole world (the lists below are given to any key) |
| Supplier notices | `maps.hereapi.com/v3/copyright`, `vector.hereapi.com/v2/vectortiles/copyright` |

HERE's categories (`here/categories.tsv`) come with the program: the API
has no request listing them.

| Feature | TomTom (`api.tomtom.com`, Orbis Maps) |
|---|---|
| Map tiles | `/maps/orbis/display/raster/tile/{z}/{x}/{y}?style=…&tileSize=…`; satellite `/maps/orbis/display/satellite/tile/{z}/{x}/{y}` |
| Search, business search | Places Search v3 `POST /maps/orbis/places/discover` |
| Reverse geocoding | Reverse Geocoding v2 `/maps/orbis/places/reverseGeocode` |
| Braille and ASCII maps | `/maps/orbis/display/vector/tile/{z}/{x}/{y}` |
| Elevation | `/maps/orbis/display/hillshade/tile/{z}/{x}/{y}` (heights in the colors) |
| Key check and notice | `/maps/orbis/copyrights/caption.json` |

TomTom's kinds of places (`tomtom/categories.tsv`) come with the program
too. Its routing is not used (`routing::planner` registers no router for
it).

| Feature | Esri (one host per service, ArcGIS Location Platform) |
|---|---|
| Map tiles | Static Basemap Tiles `static-map-tiles-api.arcgis.com/arcgis/rest/services/static-basemap-tiles-service/v1/{style}/static/tile/{z}/{y}/{x}[?language=…]`; imagery `ibasemaps-api.arcgis.com/arcgis/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}` |
| Search, business search | Geocoding `geocode-api.arcgis.com/arcgis/rest/services/World/GeocodeServer/findAddressCandidates` (with a category, near a point and in a box) |
| Reverse geocoding | `…/GeocodeServer/reverseGeocode` |
| Routes | `route-api.arcgis.com/arcgis/rest/services/World/Route/NAServer/Route_World/solve` (directions as points and stretches); the settings of the walking mode from `…/World/Utilities/GPServer/GetTravelModes/execute`, once |
| Braille and ASCII maps | `basemaps-api.arcgis.com/arcgis/rest/services/World_Basemap_v2/VectorTileServer/tile/{z}/{y}/{x}.pbf` |
| Elevation | `elevation-api.arcgis.com/arcgis/rest/services/elevation-service/v1/elevation/at-point` |
| Key check and notices | the style `basemapstyles-api.arcgis.com/arcgis/rest/services/styles/v2/styles/arcgis/navigation?echoToken=false` (its sources) and the description of World Imagery (`copyrightText`) |

Several of Esri's services answer an error with HTTP 200 and the error in
the body (`{"error": {"code": 498, …}}`), so every answer is checked for
one. Esri's categories (`esri/categories.tsv`, from the hierarchy its
geocoder publishes) come with the program; they are searched by name.
Cycling is not among Esri's travel modes: the Valhalla router takes it.

### What is at and near a point

Mapbox answers with Tilequery. The other services have no such request, so
`map::surroundings` reads the vector tile under the point (the one the text
maps use, at its deepest zoom): the areas the point is in (land use or
cover, water, a building), and the named roads, waterways, places and stops
within 60 m, nearest first, with the nearest named locality within 1 km.
HERE's and Esri's own searches give the places nearby (the eight nearest);
TomTom's come from its tile.

### Notices

Each service says how it is to be credited (`service::Notices`, fetched
with the check of the credentials). Mapbox: a fixed notice, with the
imagery supplier for satellite styles. TomTom: the caption its Copyrights
API returns, shown as given. Esri: "Powered by Esri", then the sources of
the map data (from the style document) or, for the imagery, those of World
Imagery. HERE: "© year HERE" followed by the labels of
the data suppliers of what is in view. `here/copyright.rs` reads the two
lists HERE publishes (raster tiles: suppliers by data source, and the
sources of each style; vector tiles: one list), each entry with zoom levels
and boxes, and `Suppliers::credits` gives those whose levels include the
view's zoom and whose boxes meet the view's bounds
(`ScreenTransform::bounds`). The lists are fetched again after 24 hours, as
HERE asks. The About view shows the suppliers' own longer notices.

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
cycling one. `MapboxRouter` and `HereRouter` cover driving, driving with
traffic, walking and cycling; `EsriRouter` driving, driving with traffic
and walking; `ValhallaRouter` covers driving, walking and
cycling without a key; `TransitousRouter` covers public transport, turning
each MOTIS itinerary into a route whose steps are its legs (and keeping the
legs, with times, lines, colors and real-time status). `routing::planner`
registers the providers available, in this order: the router of the map
service (none for TomTom), the Valhalla router unless `fallback.routing` is
off, Transitous unless turned off. Without a provider for a mode, the
planner returns `RoutingError::Unsupported` with the reason. A plan carries
the notice of the service that made it, shown with the route.

## Navigation

`navigation::Guide` follows one route. Each precise position is projected
onto the route's polyline (preferring matches ahead of the progress made, so
a route passing the same street twice does not jump back), giving the
distance along it, the step being travelled and the distance to the next
maneuver. Mapbox steps carry localized spoken instructions, each to be said
a given distance before the step's end; the guide says the latest one
reached (and only once). The steps of HERE and Valhalla routes and public
transport legs have none: their instructions are made from the steps (the
step when it starts, the next one as it nears). Three consecutive
positions farther than 35 m (50 m by car, more with poor accuracy) from the
route make it "left"; the application then asks for a new route from the
position (at most every 20 seconds, never for public transport). Speech and
notifications are external programs started in the background and stopped
after 30 seconds (Termux:API commands never end without the Termux:API app).

## Commands and MCP

`commands.rs` implements each command once, printing text or a JSON
document from the `output.rs` types. The MCP server (`mcp.rs`) calls the same
functions in JSON mode, so the command line and the MCP tools give the same
results. Requests are read line by line and answered concurrently (in a
`FuturesUnordered`, in one task); both the stateless protocol revision
2026-07-28 (`server/discover`, version in each request's `_meta`) and the
earlier `initialize` handshake are answered. Places are resolved by
`resolve.rs`; `here` uses `locate.rs`, and is refused in the MCP server
unless it was started with `--allow-location`.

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

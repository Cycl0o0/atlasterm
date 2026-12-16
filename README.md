# AtlasTerm

**A terminal-based interactive mapping and navigation application.**

AtlasTerm renders real maps inside your terminal, from the map service you
choose (Mapbox, HERE, TomTom or Esri), and adds place search, reverse geocoding,
business discovery, routing, turn-by-turn navigation, public transport,
favorites and live positioning from GPS receivers or the operating system's
location service.

- Author: **Cycl0o0**
- License: [GNU Affero General Public License v3.0 only](LICENSE) (`AGPL-3.0-only`)
- Source: <https://github.com/Cycl0o0/atlasterm>

```
 AtlasTerm │ 44.83780°N 0.57920°W │ z15.0 │ gpsd 3D fix ±4 m │ Tiles ✓ │ Mapbox ✓
╭ Map · streets-v12 · kitty graphics · N↑ ─────────────╮╭ Route planner ───────────────────╮
│                                                      ││ From  Place de la Bourse          │
│                 (map rendered here)                  ││ To    Remparts Café               │
│                                                      ││ Mode  ◂ Walking ▸                 │
│                                                      ││ 1.2 km · 15 min · arrive 09:42    │
╰ ├────────┤ 200 m ─────── © Mapbox © OpenStreetMap ───╯╰───────────────────────────────────╯
 S Search  B Places  R Route  P Point  G Go to me  L GPS  F Favorites  M Map  , Settings  ? Help
```

## Contents

- [Features](#features)
- [Installation](#installation)
- [Map services and credentials](#map-services-and-credentials)
- [Quick start](#quick-start)
- [Using AtlasTerm](#using-atlasterm)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Command-line reference](#command-line-reference)
- [Map rendering](#map-rendering)
- [Configuration](#configuration)
- [Geolocation](#geolocation)
- [Platform support](#platform-support)
- [Troubleshooting](#troubleshooting)
- [Known limitations](#known-limitations)
- [Development](#development)
- [Privacy](#privacy)
- [License and attribution](#license-and-attribution)

## Features

**Four map services**
- Maps, search, addresses, businesses and routes come from **Mapbox**,
  **HERE**, **TomTom** or **Esri** (ArcGIS Location Platform): each needs
  its own key, and you choose one in the settings, in the configuration or
  with `--service`, and can change while the map is open. See
  [Map services and credentials](#map-services-and-credentials).
- What a service lacks comes from services that need no key: public
  transport from Transitous, and routes from a public Valhalla server
  where the map service's routing is not used (TomTom), has no such mode
  (cycling with Esri), or no key is present.

**Interactive map**
- In terminals that display images: real raster tiles of the service
  (Mapbox Static Tiles, HERE Raster Tile API, TomTom Orbis raster tiles,
  Esri Static Basemap Tiles and World Imagery),
  assembled seamlessly (tiles are sampled in one global pixel space, so
  there are no gaps or seams between them) and drawn at full pixel
  resolution with the kitty graphics protocol, iTerm2 inline images or
  Sixel.
- Everywhere else: a text map drawn from the service's vector tiles. With
  braille characters, every cell holds 2×4 dots: roads, railways, paths, rivers and
  borders are fine lines colored by class, water, woods, parks and buildings
  are background colors, and the names of places, waters, streets, stations
  and points of interest are written as real text, with road numbers as
  shields. The same map exists in plain ASCII (`-` `|` `/` `\` `+` roads,
  `~` water) for terminals without Unicode.
- Optionally, the raster tiles as Unicode half blocks (two map pixels per
  character cell) in 24-bit, 256 or 16 colors.
- Panning (arrow keys or mouse drag), zooming (keys, mouse wheel at the
  cursor), window resizing, north-up orientation, scale bar, zoom level,
  center coordinates and the service's notice on screen (with the data
  suppliers HERE credits for the area in view, and those Esri names).
- While a tile loads, its already-loaded parent tile is shown enlarged
  instead of a blank square.
- Tile cache on disk (bounded size, expiry that honours the services'
  cache headers), in-memory cache, request deduplication, at most eight concurrent
  downloads, cancellation of downloads for tiles that left the view, and
  retries with back-off.

**Search and geocoding**
- Forward search for addresses, places, postcodes, streets and landmarks
  (*Paris, France*, *Bordeaux Saint-Jean*, *Eiffel Tower*, a street address,
  a postal code) with name, full address, coordinates, type and context.
- Reverse geocoding (address, street, postcode, city, district, region,
  country), interactive or with `--reverse-geocode`.
- Typing coordinates (`44.8378,-0.5792`) in the search reverse geocodes them.

**Point selection**
- Pick any point with the crosshair (`P`) or a mouse click. The information
  panel shows latitude/longitude (decimal and DMS), the resolved address,
  city, region, country, what the point is in and what is within 60 m
  (land use or cover, water, the building, roads, waterways, places and
  stops, and the nearest named locality: from Mapbox's Tilequery, or read
  from the vector tile under the point with the other services, with the
  places HERE's and Esri's searches find) and metadata: approximate
  elevation (from terrain contours with Mapbox, from the terrain tiles of
  HERE and TomTom, from Esri's elevation service), distance and bearing
  from your position, Web Mercator coordinates and the tile address.
- Copy the coordinates or the address, set the point as route origin or
  destination, save it as a favorite, or remove the marker.

**Places and businesses**
- Search businesses by name, by category (the service's full category
  list, filterable), or both, around your position, the selected point or
  the map center, within a radius from 250 m to 50 km.
- Results show name, distance and direction, address, coordinates,
  categories, phone, website, e-mail, rating, price level, opening hours and
  other attributes **when the service provides them**; missing fields are
  shown as "not provided", distinct from data such as a day marked closed.

**Routing**
- Driving, driving with live traffic, walking and cycling through the
  Mapbox Directions API or HERE Routing, and driving (with live traffic)
  and walking through ArcGIS Routing (Esri), with distance, duration,
  arrival time, the route drawn on the map, alternatives (when the service
  returns them), and every maneuver with its instruction and distance. With
  TomTom, or without any key, driving, walking and cycling routes come from
  a public Valhalla server (no live traffic); with Esri, cycling routes do.
- Origin and destination from your position, the selected point, the map
  center, a favorite, a search result or a typed address. Changing an end
  recalculates the route.
- Public transport through [Transitous](https://transitous.org), a free
  community service with timetables and real-time data from open sources
  around the world: itineraries with lines (drawn in their own colors),
  stops, times, real-time delays, cancellations and transfers, and the next
  departures near any point (`t` in the information view).
- Turn-by-turn navigation (`n` in the route planner): the next maneuver and
  its distance, the one after, remaining distance, time and arrival, spoken
  instructions in your language (the service's instructions, read by the
  system's speech: `termux-tts-speak`, `say`, `spd-say`/`espeak`, Windows
  speech) and a system notification with the next instruction; the route is
  recalculated when you leave it (not for public transport).

**Geolocation**
- gpsd, NMEA 0183 serial receivers, GeoClue (Linux), Core Location (macOS),
  Windows Location, Termux:API (Android), approximate IP positioning
  (BeaconDB), and a manual position, with automatic provider selection.
- The street address of your position, looked up like a selected point
  while the position is precise (±200 m or better) and again as you move;
  this can be turned off.

**Integration with other tools**
- Commands for scripts, with JSON output: `geocode`, `reverse`, `locate`,
  `route`, `places`, `categories`, `departures`, `link`, `favorites`. Places
  can be given as coordinates, `here`, a map link or a name.
- Map links: Google Maps (including `maps.app.goo.gl` short links), Apple
  Maps, OpenStreetMap and `geo:` links open on the map (`atlasterm LINK`, or
  pasted in the search), and `k` copies a link to the selected point for
  any of them. On Android, "Share → Termux" from a map app opens AtlasTerm;
  on Linux desktops it can handle `geo:` links.
- GPX and GeoJSON: favorites import and export, and tracks and waypoints
  shown on the map (`--track`).
- An MCP server (`atlasterm mcp`) offering search, addresses, businesses,
  routes, public transport and links as tools to MCP clients, and an agent
  skill (`atlasterm skill install`) describing the commands to coding
  agents. See [docs/integrations.md](docs/integrations.md).

**Everything else**
- Favorites, persistent settings (edited in the Settings view), a help
  screen, an About screen with license and attributions, a status line with
  context-sensitive hints, and a log file.

## Installation

### Pre-built binaries

Download an archive from the
[releases page](https://github.com/Cycl0o0/atlasterm/releases) and check it
against `SHA256SUMS`:

| Platform | Files |
|---|---|
| Linux x86-64 / ARM64 (glibc 2.35+) | `.tar.gz`, `.deb`, `.rpm` |
| macOS (Apple silicon, Intel, universal) | `.tar.gz` |
| Windows x86-64 (and ARM64 when published) | `.zip`, portable `.exe` |
| Android ARM64, in Termux (Android 7.0+) | `.tar.gz` |

```sh
# Debian / Ubuntu
sudo apt install ./atlasterm_1.0.0-1_amd64.deb
# Fedora / openSUSE
sudo rpm -i atlasterm-1.0.0-1.x86_64.rpm
# Any platform: extract the archive and put the binary on your PATH
tar -xzf atlasterm-v1.0.0-x86_64-unknown-linux-gnu.tar.gz
```

On macOS, binaries downloaded with a browser are quarantined; run
`xattr -d com.apple.quarantine atlasterm` once, or install from source.

### Android (Termux)

AtlasTerm runs natively in [Termux](https://termux.dev) on 64-bit ARM
phones and tablets. In Termux, download the `aarch64-linux-android` archive
of the [latest release](https://github.com/Cycl0o0/atlasterm/releases/latest)
and put the binary on the `PATH`:

```sh
tar -xzf atlasterm-v*-aarch64-linux-android.tar.gz
mv atlasterm-v*-aarch64-linux-android/atlasterm "$PREFIX/bin/"
mkdir -p ~/.config/atlasterm   # put mapbox.api (or here.api, tomtom.api) here
```

For your position, install the Termux:API app (from the same source as
Termux) and `pkg install termux-api`; see
[docs/geolocation.md](docs/geolocation.md#android-termuxapi). Copying
uses the terminal's clipboard (OSC 52), which Termux supports. Navigation
speaks with `termux-tts-speak` and shows its instructions as an Android
notification (Termux:API). To open places shared from Google Maps or other
apps ("Share → Termux"), see
[docs/integrations.md](docs/integrations.md#android-share--termux).

### From source

Requirements: Rust 1.90 or later (stable) and a C compiler (for the `ring`
cryptography crate). No other system libraries are needed.

```sh
git clone https://github.com/Cycl0o0/atlasterm
cd atlasterm
cargo build --release
./target/release/atlasterm --version
# or install into ~/.cargo/bin
cargo install --path .
```

## Map services and credentials

AtlasTerm draws its maps and answers searches with one map service at a
time. Each needs its own credentials, in a small file; you only need those
of the service you use.

| | Mapbox | HERE | TomTom | Esri |
|---|---|---|---|---|
| Credentials file | `mapbox.api` (access token) | `here.api` (API key) | `tomtom.api` (API key) | `arcgis.api` (API key) |
| Maps as images | Static Tiles, 10 preset styles and your own | Raster Tile API, 9 styles | Orbis raster tiles: light, dark, satellite | Static Basemap Tiles, 19 styles, and World Imagery |
| Text maps (braille, ASCII) | Mapbox Streets vector tiles | HERE vector tiles | Orbis vector tiles | World Basemap v2 vector tiles |
| Search and addresses | Search Box, Geocoding | Geocoding & Search | Orbis Places Search, Reverse Geocoding | ArcGIS Geocoding |
| Businesses by category | yes | yes (ids such as `100-1000`) | yes (ids such as `pharmacy`) | yes (names such as `Pharmacy`) |
| Routes: driving, walking, cycling | Mapbox Directions | HERE Routing | a Valhalla server, no key (TomTom's routing is not used) | ArcGIS Routing; cycling from a Valhalla server, no key |
| Routes with live traffic | yes | yes | no | yes |
| Public transport | Transitous, no key | Transitous, no key | Transitous, no key | Transitous, no key |
| Elevation of a point | between two terrain contours | from the terrain model | from the terrain model | from the elevation service |
| What is at and near a point | Tilequery: land use, buildings, roads, places | its map data, and the places of its search | its map data, places included | its map data, and the places of its geocoder |
| Notice on the map | © Mapbox © OpenStreetMap | © HERE and the suppliers of the area in view | the caption of TomTom's Copyrights API | Powered by Esri, and the sources Esri names |

Choose the service in the Settings view (*Map service*, which steps through
the services whose credentials are found), with `map.service` in the
configuration file, or for one session with `--service mapbox|here|tomtom|esri`.
Mapbox is the default. When the configured service has no usable
credentials and another one has, AtlasTerm uses that one for the session
and says so; a service named with `--service` is never replaced.

**Mapbox.** Create a free account at <https://account.mapbox.com/>. On the
[Access tokens](https://account.mapbox.com/access-tokens/) page, use the
default public token or create one; it needs the public scope `styles:tiles`
(default public tokens have all public scopes). Secret (`sk.`) tokens work
but trigger a warning: use a public token.

**HERE.** Create an account at <https://platform.here.com/> (new accounts
must give a payment method), then in *Access Manager* register an app and
create an API key for it. The key is used for the Raster Tile, Vector Tile,
Geocoding & Search and Routing services.

**TomTom.** Register at <https://my.tomtom.com/>; a first API key is
created with the account. The key is used for the Orbis Maps APIs: Map
Display, Places Search and Reverse Geocoding.

**Esri.** Create an ArcGIS Location Platform account at
<https://location.arcgis.com/>, then in the developer dashboard create API
key credentials with the privileges for the basemap styles and static
basemap tiles, geocoding (not stored), routing and elevation, and copy the
key. ArcGIS keys expire, one year after their creation at most: when Esri
rejects the key (`Token Invalid`), create a new one and put it in the file.

Put the token or key in its file:

```sh
echo 'pk.your_token_here' > mapbox.api     # or here.api, tomtom.api, arcgis.api
chmod 600 mapbox.api
```

AtlasTerm looks for the file of the service in use in this order:

1. the path given with `--token-file` (Mapbox), `--here-key-file`,
   `--tomtom-key-file` or `--esri-key-file`;
2. `mapbox.token_file`, `here.key_file`, `tomtom.key_file` or
   `esri.key_file` in the configuration file (relative paths are resolved
   against the configuration directory);
3. the file in the current directory (`./mapbox.api`, `./here.api`,
   `./tomtom.api`, `./arcgis.api`);
4. the file in the configuration directory
   (`~/.config/atlasterm/mapbox.api`, or `%APPDATA%\atlasterm\mapbox.api`).

The file contains the token or key on its first line; blank lines and lines
starting with `#` are ignored. `mapbox.api.example`, `here.api.example`,
`tomtom.api.example` and `arcgis.api.example` show the format, and `*.api`
files are listed in `.gitignore`: never commit real credentials.

The form of the credentials is checked before any request, and the service
is asked whether it accepts them at startup (the header shows `Mapbox ✓`,
`HERE API key rejected`, `TomTom API key unverified` when offline…). Logs and
screens only ever show a shortened form (`pk.…AbCd`). The keys travel over
HTTPS only: Mapbox's token and HERE's key as a query parameter (never
logged), TomTom's and Esri's in a request header (Esri's two tile servers
take it only as a query parameter). Restricting a key to specific URLs is
not possible for a terminal application, so keep the files private.

Each service bills usage beyond its free allowance; see
<https://www.mapbox.com/pricing>, <https://www.here.com/get-started/pricing>,
<https://docs.tomtom.com/pricing> and <https://location.arcgis.com/pricing/>.
AtlasTerm keeps the number of requests low: large tiles (512 pixels with
Mapbox, HERE and Esri, a quarter of the requests of 256-pixel tiles), a tile
cache, and no request that you did not cause.

Each service has its own terms, which bind you as the holder of the key.
Four points matter with AtlasTerm, which is why they are written here:

- **HERE** does not allow its results to be used "in connection with" an
  artificial intelligence system without its permission. The MCP server and
  the agent skill work with HERE; using them that way is your decision and
  needs HERE's agreement.
- **TomTom** leaves real-time turn-by-turn guidance out of its licence
  unless agreed in writing, and expects business use of its keys.
  AtlasTerm takes no routes from TomTom; ask TomTom before using navigation
  on its maps.
- **Esri**'s product terms (E300, footnote 5) exclude applications aimed at
  consumers for real-time routing or navigation. Navigation works with
  ArcGIS Routing; using it is your decision as the holder of the key. Its
  geocoding results are asked for display, not storage, and AtlasTerm keeps
  none (favorites hold only the name you choose and the coordinates).
- **No service allows keeping its map** beyond what its cache headers say
  (12 to 24 hours): there is no offline map. HERE's satellite images and
  Esri's imagery are never kept.

## Quick start

```sh
atlasterm                                   # start; centers on your position when known
atlasterm --location 44.8378,-0.5792        # start somewhere specific
atlasterm --service here                    # with another map service, for this session
atlasterm --search "Bordeaux Saint-Jean"    # start with a search
atlasterm --geocode "Eiffel Tower"          # print search results and exit
atlasterm --reverse-geocode 44.8378,-0.5792 # print the address at a point and exit
```

Inside the application press `?` for help and `q` to quit.

## Using AtlasTerm

The screen has a header (center, zoom, position source, tiles, and the map
service with the state of its credentials), the map on the left, an information panel on the right (below the
map on terminals narrower than 100 columns), a status line and a footer
whose items can be clicked. `Tab` moves the keyboard focus between the map
(arrows pan) and the panel (arrows move in lists); the focused box has a
green border.

| View | Key | What it does |
|---|---|---|
| Map / point information | `M` | Details of the selected point, or the map view |
| Search | `S` | Places, addresses, landmarks, postcodes, coordinates |
| Places & businesses | `B` | Name and/or category search within a radius |
| Route planner | `R` | Origin, destination, travel mode, routes and steps |
| Location & GPS | `L` | Current fix, accuracy, source, provider status |
| Favorites | `F` | Saved places |
| Settings | `,` | Map service, style, renderer, colors, units, providers… (saved) |
| Help | `?` | Keyboard reference |
| About | `A` | Version, author, license, attributions |

Typical flows:

- **Find a place:** `S`, type `Eiffel Tower`, `Enter`. `↑`/`↓` browse the
  results (the map follows), `o`/`d` make the selected one the route origin
  or destination, `*` saves it.
- **Inspect a point:** `P`, move the crosshair with the arrows (`Shift`
  for bigger steps), `Enter`. Or click the map.
- **Find a business:** `B`, type a name (or leave it empty), `Enter`;
  choose a category with `Enter` on *Category*, change *Around* and *Radius*
  with `←`/`→`, then *Search*. `Enter` on a result shows its details.
- **Plan a route:** set the destination with `d` on a point or result, press
  `R`, check *From* (`←`/`→` for quick picks, `Enter` to search an address),
  choose the mode, then `Enter` on *Calculate route*. `↑`/`↓` on the steps
  centers the map on each maneuver; `[`/`]` switch alternatives.

## Keyboard shortcuts

Letter keys work in either case.

| Key | Action |
|---|---|
| `←` `↑` `→` `↓` | Pan the map (focus on the map) / move in lists (focus on the panel) |
| `Shift` + arrows | Pan by half a screen |
| `+` `=` / `-` `_` | Zoom in / out (also `PgUp` / `PgDn`) |
| `G` | Go to my position and follow it (panning stops following) |
| `S` `B` `R` `L` `F` `M` `,` `?` `A` | Open a view (see above) |
| `P` | Point selection crosshair: arrows move, `Enter` selects, `Esc` cancels |
| `Tab` | Switch focus between the map and the panel |
| `Esc` | Leave a text field / detail, focus the map |
| `Q`, `Ctrl+C` | Quit |
| `Ctrl+L` | Clear and redraw the screen |
| `c` / `y` / `k` | Copy coordinates / address / a map link (format in Settings) of the selection or result |
| `t` | Information view: public transport departures near the selected point |
| `o` / `d` | Set the selection or result as route origin / destination |
| `*` | Save as favorite |
| `x`, `Delete` | Remove the marker, delete a favorite, clear the route |
| `/` | Edit the search text (search and places views) |
| `t`, `w`, `[` `]` | Route: next travel mode, swap ends, alternatives |
| `n` | Route: start or stop turn-by-turn navigation |
| `v` | Navigation: voice on or off |
| `e`, `u`, `y`, `k` | Location view: enter a manual position, restart providers, copy the position's address, copy a link to it |
| `n` | Favorites: rename |
| `Ctrl+U`, `Ctrl+W`, `Ctrl+A`, `Ctrl+E` | Text fields: clear, delete word, start, end |

Mouse (when enabled): left click selects a point, drag pans, the wheel zooms
at the pointer, right click centers the map, clicks in lists select items and
footer items open views. With mouse capture on, hold `Shift` (most
terminals) to select text.

## Command-line reference

```
atlasterm [OPTIONS] [LINK]        the interactive map (on LINK, a map link or geo: URI)
atlasterm <COMMAND> [ARGS]        a command for scripts (add --json for JSON)

Commands:
  geocode     Find places, addresses, postcodes and points of interest
  reverse     Print the address at a point
  locate      Print the current position
  route       Plan a route between two places
  places      Find businesses and places around a point
  categories  List the map service's place categories usable with `places --category`
  departures  Next public transport departures near a stop or point (Transitous)
  link        Read a map link (or LAT,LON) and print links to it for other map apps
  favorites   List, export or import favorites
  mcp         Serve the Model Context Protocol on standard input and output
  skill       Print or install the agent skill describing these commands

Map options:
  --config <PATH>              Configuration file [default: ~/.config/atlasterm/config.toml]
  --service <NAME>             Map service: mapbox, here, tomtom, esri
  --token-file <PATH>          File holding the Mapbox access token
  --here-key-file <PATH>       File holding the HERE API key
  --tomtom-key-file <PATH>     File holding the TomTom API key
  --esri-key-file <PATH>       File holding the Esri (ArcGIS Location Platform) API key
  --location <LAT,LON>         Start centered on this position, e.g. 44.8378,-0.5792
  --zoom <LEVEL>               Start at this zoom level (0-22)
  --search <QUERY>             Open the interactive search with this query
  --track <FILE>               Show a GPX or GeoJSON file (tracks and waypoints) on the map; repeatable
  --geocode <QUERY>            Print the places matching QUERY and exit (see also `atlasterm geocode`)
  --reverse-geocode <LAT,LON>  Print the address at LAT,LON and exit (see also `atlasterm reverse`)
  --limit <N>                  Number of results printed by --geocode (1-10) [default: 5]
  --renderer <NAME>            Map renderer: auto, kitty, iterm2, sixel, halfblock, braille, ascii
  --color <DEPTH>              Color depth: auto, truecolor, 256, 16, none
  --style <STYLE>              Map style of the service, e.g. mapbox/dark-v11, explore.night, street-dark, arcgis/streets
  --provider <NAME>            Position provider: auto, gpsd, nmea, geoclue, corelocation, windows, termux, ip, manual, none
```

Examples:

```sh
atlasterm route "Gare Saint-Jean, Bordeaux" here --mode transit
atlasterm --service tomtom geocode "Place de la Bourse, Bordeaux"
atlasterm places boulangerie --near 44.8378,-0.5792 --radius 500 --json
atlasterm departures "Place de la Bourse, Bordeaux"
atlasterm link "https://maps.app.goo.gl/…" --format openstreetmap
atlasterm favorites export --format gpx -o favorites.gpx
atlasterm "geo:44.8378,-0.5792?z=16"
```

- Places (`route`, `places --near`, `departures`) are `LAT,LON`, `here`
  (your position), a map link, or a name searched with the map service.
- `--service` and the three options naming a credentials file work with
  every command. Categories belong to a service: `places --category` takes
  an id listed by `categories` for the service in use, or a name.
- Each command prints text, or one JSON document with `--json`; the formats
  are described in [skills/atlasterm/references/json-output.md](skills/atlasterm/references/json-output.md).
- Commands that only use public transport, links, favorites or your
  position work without any credentials, and so does `route` between
  coordinates (through the routing service that needs no key).
- Negative coordinates work as written (`--location -33.8688,151.2093`).
- `--renderer`, `--color`, `--style` and `--provider` apply to this session
  only; they are not written to the configuration file, and are refused
  with a command.
- Exit status: `0` success, `1` nothing found, `2` configuration,
  credentials or other error.

## Map rendering

| Renderer | Picture | Requirements |
|---|---|---|
| `kitty` | Full resolution | kitty, Ghostty (kitty graphics protocol) |
| `iterm2` | Full resolution | iTerm2, WezTerm |
| `sixel` | Full resolution, 216 colors dithered | foot, mlterm, xterm (`-ti vt340`), Windows Terminal 1.22+, … |
| `braille` | Map drawn from vector data: 2×4 dots per cell for lines, background colors for areas, names as text | A UTF-8 terminal whose font has braille characters (most have) |
| `ascii` | The same map with one ASCII symbol per cell, for terminals that cannot show braille | Anything |
| `halfblock` | Raster tiles, 2 pixels per cell | Any terminal with Unicode and colors |

At startup AtlasTerm asks the terminal what it supports: its device
attributes (which announce Sixel), its Sixel color registers, its cell size
in pixels and, except where the query would be printed, kitty graphics. It
also writes one braille character and asks where the cursor went, which
tells whether the terminal decodes UTF-8.
`auto` (default) uses graphics only where they work: kitty graphics where the
terminal confirms them (kitty, Ghostty), iTerm2 images in iTerm2 and WezTerm,
Sixel where the terminal announces it (foot, mlterm, …), and only when the
terminal reports its pixel size and is not inside tmux or screen. Otherwise
(Terminal.app, Termux, tmux, most SSH sessions…) it draws the braille map.
The ASCII map is only what remains where braille cannot be shown: in a
terminal that does not decode UTF-8 (the terminal's answer counts, not the
locale, so a container or a remote session without `LANG` still gets
braille; inside tmux or screen, which answer for themselves, the locale
variables decide), or by choice (`--renderer ascii`) when a font has no
braille characters. Two consoles whose fonts lack them keep half blocks:
the Linux console and the old Windows console (not Windows Terminal).

The Settings view lists the renderers this terminal can show, and says
which one is in use: an image protocol appears there only where it is known
to work, so that stepping through the list never switches on one the
terminal lacks. `--renderer` and the configuration file can ask for any
protocol, but not one the terminal says it lacks. Sixel is refused when the
device attributes do not include it or the terminal has fewer than 232 color
registers. kitty graphics are refused when the terminal does not confirm
them. iTerm2 images cannot be asked about, and are used on request. No image
protocol is used in Terminal.app, in the Linux console or in Termux before
its image support (0.118), which print image data as text. AtlasTerm then
falls back as `auto` does and says why in the status line. The screen is
drawn in full after a change of renderer; `Ctrl+L` does the same at any
time.

Color depth (`auto`) follows `COLORTERM`, `TERM` and known terminals; set it
explicitly (`truecolor`, `256`, `16`, `none`) if colors look wrong.
`NO_COLOR` is honoured.

Zoom levels use the standard web map convention (OpenStreetMap, Leaflet):
zoom 0 shows the world in 256 pixels. In half-block mode one map pixel is
half a cell, so the map is shown at its native tile resolution (sharp, and
labels stay legible but large); zoom out to see a wider area. With terminal
graphics the map is drawn at the terminal's pixel resolution, using the
service's tiles of twice the density on high-density displays.

The braille and ASCII maps are not made from raster tiles, whose labels and
icons become noise when shown with characters. They are drawn from the
vector tiles of the service in use (Mapbox Streets, HERE's vector tiles,
TomTom's Orbis tiles or Esri's World Basemap v2: each is read in its own
words and drawn the same way), with eight map pixels per character column,
so that a screen shows
eight times the width of a half-block map and names have their usual size
on it:

- lines by class and color: motorways (from any zoom, wide from zoom 12),
  trunk roads (from zoom 7 on the braille map), primary roads (9),
  secondary roads (12), tertiary roads (14), streets (15), service roads
  and dotted paths (16), the tunnels of main roads (dashed), railways
  (dashed), ferries, rivers, canals and streams, country and regional
  borders; the ASCII map, coarser, shows each class of road, railway and
  waterway one zoom level later;
- areas: water, woods, parks, sand, glaciers, and buildings from zoom 17
  (18 in ASCII), as background colors on a dark map (with block characters
  where an edge crosses a cell), or as symbols without colors;
- text: countries, regions, towns and neighbourhoods, seas, rivers and
  lakes, peaks, airports (their code from afar), stations and stops,
  points of interest in the color of their kind, road numbers as shields
  in their road sign's colors, and street names written along the streets.
  The most important points of interest are named first, then the streets,
  then the other points where room is left.

Names follow the configured language (`map.language`) and are folded to
plain ASCII when the terminal has no Unicode. Routes, public transport lines,
tracks and the circle of the position's accuracy are drawn as lines of the
same map.

Styles: each service has two, in its section of the configuration: maps
drawn with terminal graphics (kitty, iTerm2, Sixel) use `graphics_style`,
and maps drawn with half blocks use `style`. AtlasTerm switches between
them with the renderer; both are set in the Settings view, which lists the
styles of the service in use. The braille and ASCII maps have their own
colors and use no style. `--style` sets one style for the session, whatever
the renderer.

| Service | Defaults | Styles |
|---|---|---|
| Mapbox (`[mapbox]`) | `mapbox/standard` for graphics, whose fine details need full resolution; `mapbox/streets-v12` for half blocks, whose bold roads stay legible at two pixels per character | `mapbox/standard`, `standard-satellite`, `streets-v12`, `outdoors-v12`, `light-v11`, `dark-v11`, `satellite-streets-v12`, `satellite-v9`, `navigation-day-v1`, `navigation-night-v1`, or any style of your account (`username/style_id`) |
| HERE (`[here]`) | `explore.day` | `explore.day`, `explore.night`, `explore.satellite.day`, `lite.day`, `lite.night`, `lite.satellite.day`, `topo.day`, `topo.night`, `satellite.day` |
| TomTom (`[tomtom]`) | `street-light` | `street-light`, `street-dark`, `satellite` |
| Esri (`[esri]`) | `arcgis/navigation` | `arcgis/navigation`, `navigation-night`, `streets`, `streets-night`, `outdoor`, `community`, `light-gray`, `dark-gray`, `nova`, `midcentury`, `newspaper`, `human-geography`, `human-geography-dark`, `open/navigation`, `open/navigation-dark`, `open/streets`, `open/osm-style`, `open/light-gray`, `open/dark-gray`, and `arcgis/imagery` (World Imagery) |

HERE and TomTom draw the labels of their raster tiles in the configured
language, Esri in English, Danish, Dutch, Finnish, French, German or
Norwegian (else its own choice); Mapbox draws them in the language of the
style.

## Configuration

The configuration file is created by the Settings view and can be edited by
hand. Default location:

| Platform | Path |
|---|---|
| Linux, macOS | `$XDG_CONFIG_HOME/atlasterm/config.toml`, else `~/.config/atlasterm/config.toml` |
| Windows | `%APPDATA%\atlasterm\config.toml` |

Every key is optional. The full reference is in
[docs/configuration.md](docs/configuration.md); the defaults are:

```toml
[map]
service = "mapbox"                 # mapbox, here, tomtom
language = "en"                    # language of names and instructions
default_zoom = 14.0
# default_location = "44.8378,-0.5792"   # unset: center on the first fix
renderer = "auto"                  # auto, kitty, iterm2, sixel, halfblock, braille, ascii
color = "auto"                     # auto, truecolor, 256, 16, none

[mapbox]
# token_file = "mapbox.api"        # relative to this file's directory
style = "mapbox/streets-v12"       # maps drawn with half blocks
graphics_style = "mapbox/standard" # maps drawn with kitty, iTerm2 or Sixel graphics

[here]
# key_file = "here.api"
style = "explore.day"
graphics_style = "explore.day"

[tomtom]
# key_file = "tomtom.api"
style = "street-light"
graphics_style = "street-light"

[cache]
# directory = "/path/to/tiles"
max_size_mb = 512
max_age_hours = 12                 # never longer than the services' cache headers

[geolocation]
provider = "auto"                  # auto, gpsd, nmea, geoclue, corelocation, windows, termux, ip, manual, none
ip_fallback = true
ip_endpoint = "https://api.beacondb.net/v1/geolocate"
gpsd_host = "127.0.0.1"
gpsd_port = 2947
# nmea_device = "/dev/ttyUSB0"     # COM3 on Windows
nmea_baud = 9600
# manual_location = "44.8378,-0.5792"
lookup_address = true              # address of your precise position (map service)

[routing]
profile = "driving"                # driving, driving-traffic, walking, cycling, transit
alternatives = true

[transit]
enabled = true                     # public transport through Transitous
endpoint = "https://api.transitous.org"

[fallback]
routing = true                     # routes without a key where the map service has none
routing_endpoint = "https://valhalla1.openstreetmap.de"

[navigation]
voice = false                      # speak instructions
notifications = true               # next instruction as a system notification

[network]
timeout_secs = 15

[ui]
units = "metric"                   # metric, imperial
mouse = true
share_link = "openstreetmap"       # link copied with k: openstreetmap, google, apple, geo

[logging]
level = "info"                     # or per target: "atlasterm=debug,hyper=warn"
# file = "/path/to/atlasterm.log"
```

Files written by versions before 1.0, where Mapbox's styles were
`map.style` and `map.graphics_style` and the language `mapbox.language`,
are still read; the Settings view writes them back in this layout.

Other files:

| What | Linux, macOS | Windows |
|---|---|---|
| Tile cache | `~/.cache/atlasterm/tiles` (`$XDG_CACHE_HOME`) | `%LOCALAPPDATA%\atlasterm\cache\tiles` |
| Favorites | `~/.local/share/atlasterm/favorites.json` (`$XDG_DATA_HOME`) | `%APPDATA%\atlasterm\data\favorites.json` |
| Log | `~/.local/state/atlasterm/atlasterm.log` (`$XDG_STATE_HOME`) | `%LOCALAPPDATA%\atlasterm\state\atlasterm.log` |

## Geolocation

In `auto` mode AtlasTerm uses, in order:

1. **gpsd**, if it answers at `gpsd_host:gpsd_port` (default `127.0.0.1:2947`);
2. an **NMEA 0183 receiver** on `nmea_device`, if configured and present;
3. the **operating system's service**: GeoClue on Linux, Core Location on
   macOS, Windows Location on Windows, Termux:API on Android;
4. **IP positioning** (approximate, ±25 km typically) when the system service
   is unavailable, refused, or has produced nothing after 20 seconds, if
   `ip_fallback` is on.

You can also choose one provider (`--provider` or Settings), set a manual
position (`L`, then `e`), or disable geolocation (`none`). AtlasTerm stays
fully usable without any position. IP-based positions are always labelled
approximate and drawn in orange. The Location view shows the provider,
coordinates, accuracy (reported, or estimated from HDOP for NMEA), source,
fix type, satellites, altitude, speed, heading and the time of the last
update, plus the status of every provider tried.

While the position is precise (±200 m or better, not IP-based), its address
is looked up with the map service and shown in the Location view and under
"Your position" in the information view (`y` in the Location view copies
it). It is looked up again after moving more than 50 m, at most every 20
seconds. Turn it off with `lookup_address = false` or in the settings ("My
address"); the position is then never sent to the map service for this.

On macOS, Core Location is reached through a small helper application,
`AtlasTerm.app`, that AtlasTerm installs in its data directory, because
macOS only asks applications, not programs running in a terminal, for
permission to use the location. The first time, macOS asks whether
"AtlasTerm" may use your location.

Setup guides for gpsd, NMEA receivers, GeoClue, macOS and Windows
permissions: [docs/geolocation.md](docs/geolocation.md).

## Platform support

| Target | Status |
|---|---|
| `aarch64-apple-darwin` | Built and tested in CI (macOS 15) and interactively |
| `x86_64-apple-darwin` | Built (cross-compiled on Apple silicon); releases also include a universal binary made with `lipo` |
| `aarch64-unknown-linux-gnu` | Built and tested in CI (Ubuntu 24.04 ARM64), including live gpsd and GeoClue daemons outside CI |
| `x86_64-unknown-linux-gnu` | Built and tested in CI (Ubuntu 24.04) |
| `x86_64-pc-windows-msvc` | Built and tested in CI (Windows Server 2022) |
| `aarch64-pc-windows-msvc` | Type-checked in CI; the release workflow builds it as experimental and publishes it only if the build succeeds |
| `aarch64-linux-android` | Built with the Android NDK (API level 24) and checked with Clippy in CI; run in Termux on a Pixel (Android 17): map, search, address lookup and Termux:API location |
| `x86_64-pc-windows-gnu` | Built with the MinGW cross-compiler and checked with Clippy; not a release target |

The CI workflow (`.github/workflows/ci.yml`) runs formatting, Clippy and the
test suite on Linux (x86-64 and ARM64), macOS and Windows for every push and
pull request; a release is published only when all of it passes.

## Troubleshooting

See [docs/troubleshooting.md](docs/troubleshooting.md). The most common
issues:

- **`no Mapbox token file found`**, **`no HERE key file found`**, **`no
  TomTom key file found`**, **`no Esri key file found`** — create the file
  of the service in use (see [above](#map-services-and-credentials)), pass
  its option, or choose another service with `--service`.
- **`Mapbox token rejected`**, **`HERE API key rejected`**, **`TomTom API
  key rejected`**, **`Esri API key rejected`** in the header — the
  credentials were revoked, expired (ArcGIS keys always do, within a year)
  or mistyped; the status line says what the service answered.
- **Map stays grey, `Network: …` in red** — no connection to the map
  service, a proxy issue (`HTTPS_PROXY` is honoured), a service not enabled
  for the key, or a rate limit; tiles are retried automatically.
- **Garbled characters where the map should be** — the terminal does not
  support the selected graphics protocol but claims to (or AtlasTerm runs
  inside a multiplexer that passes the claim on): use `--renderer braille`.
  `Ctrl+L` redraws a screen that something else wrote on.
- **No position** — press `L` to see each provider's status;
  [docs/geolocation.md](docs/geolocation.md) explains each one.
- **Logs** — see the log file path above; set `logging.level = "atlasterm=debug"`
  for details. Positions are never written to the log.

## Known limitations

- **GeoClue needs a location agent:** GeoClue only answers while a location
  agent runs for the user (every desktop environment provides one). See
  [docs/geolocation.md](docs/geolocation.md) for headless systems.
- **Half-block maps** are limited by the terminal grid: labels are drawn at
  the tile's pixel size, which is large on screen. Terminal graphics show the
  map at full resolution; the braille and ASCII maps write names as text.
- **Braille maps** depend on the font: some draw braille dots very small,
  which makes lines faint (the ASCII map, or another font, helps), and a
  cell has one line color, so lines of different classes sharing a cell
  take the color of the most important.
- **Terminal.app** (macOS) and Termux 0.118 have no image protocol, so
  maps there are text maps (or half blocks).
- **Windows:** the native build draws no images, because the console does
  not tell the size of a character in pixels; maps there are braille maps
  (or half blocks, or ASCII).
- **Android:** the pre-built binary is for 64-bit ARM only, and runs in
  Termux (not as an Android app).
- **Navigation** is drawn north-up (the map does not turn with you), and
  needs a precise position. Voice needs a speech program (see
  [Configuration](docs/configuration.md#navigation)); Windows has no
  navigation notifications.
- **Public transport** depends on the timetables Transitous has for the
  region; real-time data exists only where operators publish it.
- **Business details** (hours, phone, rating…) exist only where the map
  service has them, and differ between services: HERE, TomTom and Esri give
  no ratings, Esri no opening hours, and some Mapbox fields may require
  particular plans.
- **The services differ:** TomTom's routing is not used (routes come from
  a public Valhalla server, without live traffic), and its satellite images
  stop at zoom 19; Esri routes no bicycles (the Valhalla server does), its
  map data has parks, woods and waters but no residential or commercial
  areas, and its geocoder knows the districts of some cities only;
  HERE's vector tiles stop at zoom 17 and Mapbox's and Esri's at 16 (deeper
  text maps enlarge them); HERE's satellite images and Esri's imagery are
  never kept in the cache. What is near a point comes from Mapbox's
  Tilequery, and with the other services from the one vector tile under
  the point: what lies across its edge is not listed. The terms of HERE,
  TomTom and Esri restrict some uses: see
  [Map services and credentials](#map-services-and-credentials).
- **The routing service that needs no key** is a public server run by
  volunteers (FOSSGIS): at most one request per second, no guarantee of
  availability. Turn it off with `fallback.routing = false`, or point
  `fallback.routing_endpoint` at your own Valhalla server.
- **Offline use:** no service allows keeping its tiles longer than its
  cache headers permit (12 to 24 hours), so there is no offline map.

## Development

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

- Architecture: [docs/architecture.md](docs/architecture.md)
- Testing guide: [docs/testing.md](docs/testing.md)
- Contributing and the release process: [CONTRIBUTING.md](CONTRIBUTING.md)
- Security policy: [SECURITY.md](SECURITY.md)
- Changes: [CHANGELOG.md](CHANGELOG.md)

## Privacy

AtlasTerm has no telemetry. It contacts the map service in use (Mapbox,
HERE, TomTom or Esri, never the others) for tiles, searches, routes, point
information and the address of your precise position (these requests
contain the coordinates or text they are about; the address lookup can be
turned off), Transitous only for public transport, the Valhalla server of
FOSSGIS only for routes the map service does not give, Google only to
resolve a `maps.app.goo.gl` short link you open, and BeaconDB only when IP
positioning is used. The MCP server sees your position and favorites only
with `--allow-location`. Favorites and
settings stay on your computer. Details: [docs/privacy.md](docs/privacy.md).

## License and attribution

Copyright © 2026 Cycl0o0.

AtlasTerm is free software: you can redistribute it and/or modify it under
the terms of the GNU Affero General Public License as published by the Free
Software Foundation, version 3 only. It is distributed WITHOUT ANY WARRANTY;
see [LICENSE](LICENSE). Source files carry the identifier
`SPDX-License-Identifier: AGPL-3.0-only`.

All dependencies are under licenses compatible with the AGPL (MIT,
Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, Unlicense, MPL-2.0, CDLA-Permissive-2.0);
`deny.toml` enforces this with cargo-deny. TLS uses rustls with the `ring`
provider rather than `aws-lc-rs`, whose OpenSSL-licensed parts are not
AGPL-compatible.

Map data and services, according to the service in use:

- © [Mapbox](https://www.mapbox.com/about/maps),
  © [OpenStreetMap](https://www.openstreetmap.org/copyright) contributors,
  satellite imagery © Maxar. Improve the map at
  <https://apps.mapbox.com/feedback/>.
- © HERE and its suppliers: the notice names those of the area and zoom
  level in view, from the lists HERE publishes (refreshed every 24 hours);
  see the [supplier terms and notices](https://legal.here.com/en-gb/terms/general-content-supplier-terms-and-notices).
- © TomTom, © OpenStreetMap contributors (ODbL): the notice on the map is
  the caption given by TomTom's Copyrights API.
- Powered by [Esri](https://www.esri.com): the notice on the map adds the
  sources of the map data (or of the imagery) as Esri's services name them,
  such as "Esri, TomTom, Garmin, FAO, NOAA, USGS, © OpenStreetMap
  contributors, and the GIS User Community".

AtlasTerm shows the notice as text on the map border at all times, and the
full notices in the About view (`A`); terminals cannot display logos.
Routes without a key: [Valhalla](https://github.com/valhalla/valhalla) on
the server of [FOSSGIS](https://www.fossgis.de), data © OpenStreetMap
contributors (ODbL), errors can be reported at
<https://www.openstreetmap.org/fixthemap>. Public transport:
[Transitous](https://transitous.org/sources/). IP positioning:
[BeaconDB](https://beacondb.net).

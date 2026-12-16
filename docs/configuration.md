# Configuration reference

AtlasTerm reads a TOML file at startup. Every section and key is optional;
missing keys take the default shown below. Unknown keys are rejected with an
error naming them, so typos do not go unnoticed.

## Location of the file

| Platform | Default path |
|---|---|
| Linux, macOS | `$XDG_CONFIG_HOME/atlasterm/config.toml`, otherwise `~/.config/atlasterm/config.toml` |
| Windows | `%APPDATA%\atlasterm\config.toml` |

`atlasterm --config PATH` uses another file; that file must exist. A missing
default file simply means "all defaults".

The Settings view (`,`) changes values and saves the file immediately. It
rewrites the whole file, so comments are not kept. Values given on the
command line (`--service`, `--renderer`, `--color`, `--style`, `--provider`)
apply to the session only and are not saved, unless you change the same
setting in the Settings view.

Files written by versions before 1.0 are still read: there, Mapbox's styles
were `map.style` and `map.graphics_style`, and the language was
`mapbox.language`. The Settings view writes them back in the present layout.

## `[map]`

| Key | Default | Description |
|---|---|---|
| `service` | `"mapbox"` | The map service: `mapbox`, `here`, `tomtom` or `esri`. Maps, search, addresses and businesses come from it, and routes when AtlasTerm uses its routing (Mapbox, HERE, Esri without cycling). Each needs its credentials (see below and the [README](../README.md#map-services-and-credentials)). Settings › *Map service* steps through the services whose credentials are found; `--service` chooses one for a session. Without usable credentials for this service, another one whose credentials are found is used for the session, with a notice (not when the service was named with `--service`). |
| `language` | `"en"` | IETF language tag (`en`, `fr`, `pt-BR`…) for place names, addresses and route instructions, whichever the service. The interface itself is in English. |
| `default_zoom` | `14.0` | Zoom used at startup with `default_location`, and when centering on the first position fix. Range 0–22 (256-pixel web map convention). |
| `default_location` | unset | Start position as `"lat,lon"`. When unset, the world is shown until the first position fix, then the map centers on it. Settings › *Start view* stores the current view here. |
| `renderer` | `"auto"` | `auto`, `kitty`, `iterm2`, `sixel`, `halfblock`, `braille`, `ascii`. `auto` uses images where the terminal shows them and the braille map elsewhere. See [Map rendering](../README.md#map-rendering). |
| `color` | `"auto"` | `auto`, `truecolor`, `256`, `16`, `none`. Used by the maps drawn with characters (braille, ASCII, half blocks) and the interface. Without colors, the braille and ASCII maps show areas as symbols. |

## `[mapbox]`

| Key | Default | Description |
|---|---|---|
| `token_file` | unset | Path of the file holding the access token. Relative paths are resolved against the directory of the configuration file. When unset, `./mapbox.api` and then `mapbox.api` next to the configuration file are used. |
| `style` | `"mapbox/streets-v12"` | Mapbox style of maps drawn with half blocks, `owner/style_id`. The braille and ASCII maps have their own colors and use no style. Presets offered in Settings: `mapbox/streets-v12`, `mapbox/standard`, `mapbox/standard-satellite`, `mapbox/outdoors-v12`, `mapbox/light-v11`, `mapbox/dark-v11`, `mapbox/satellite-streets-v12`, `mapbox/satellite-v9`, `mapbox/navigation-day-v1`, `mapbox/navigation-night-v1`. Styles of your own account work too. |
| `graphics_style` | `"mapbox/standard"` | Mapbox style of maps drawn with terminal graphics (kitty, iTerm2, Sixel), at full resolution: Mapbox Standard by default, whose thin lines and small labels suit it better than half blocks. Same presets. |

## `[here]`

| Key | Default | Description |
|---|---|---|
| `key_file` | unset | Path of the file holding the API key. Relative paths are resolved against the directory of the configuration file. When unset, `./here.api` and then `here.api` next to the configuration file are used. |
| `style` | `"explore.day"` | Style of the HERE Raster Tile API for maps drawn with half blocks. Offered in Settings: `explore.day`, `explore.night`, `explore.satellite.day`, `lite.day`, `lite.night`, `lite.satellite.day`, `topo.day`, `topo.night`, `satellite.day`. Any other style name of the API can be written here. |
| `graphics_style` | `"explore.day"` | Style of maps drawn with terminal graphics. Same styles. |

## `[tomtom]`

| Key | Default | Description |
|---|---|---|
| `key_file` | unset | Path of the file holding the API key. Relative paths are resolved against the directory of the configuration file. When unset, `./tomtom.api` and then `tomtom.api` next to the configuration file are used. |
| `style` | `"street-light"` | Style of TomTom's Orbis raster tiles for maps drawn with half blocks: `street-light`, `street-dark`, or `satellite` (satellite images, to zoom 19). |
| `graphics_style` | `"street-light"` | Style of maps drawn with terminal graphics. Same styles. |

## `[esri]`

| Key | Default | Description |
|---|---|---|
| `key_file` | unset | Path of the file holding the API key of the ArcGIS Location Platform. Relative paths are resolved against the directory of the configuration file. When unset, `./arcgis.api` and then `arcgis.api` next to the configuration file are used. |
| `style` | `"arcgis/navigation"` | Style of Esri's Static Basemap Tiles for maps drawn with half blocks, `family/style` with the family `arcgis` or `open`. Offered in Settings: `arcgis/navigation`, `arcgis/navigation-night`, `arcgis/streets`, `arcgis/streets-night`, `arcgis/outdoor`, `arcgis/community`, `arcgis/light-gray`, `arcgis/dark-gray`, `arcgis/nova`, `arcgis/midcentury`, `arcgis/newspaper`, `arcgis/human-geography`, `arcgis/human-geography-dark`, `open/navigation`, `open/navigation-dark`, `open/streets`, `open/osm-style`, `open/light-gray`, `open/dark-gray`, and `arcgis/imagery` for the World Imagery satellite images (to zoom 19). |
| `graphics_style` | `"arcgis/navigation"` | Style of maps drawn with terminal graphics. Same styles. |

`--style` sets both styles of the service in use for the session.

## `[cache]`

| Key | Default | Description |
|---|---|---|
| `directory` | platform cache directory + `tiles` | Where tiles are stored. |
| `max_size_mb` | `512` | Disk space limit. When exceeded, the oldest tiles are deleted until usage is below 90 % of the limit. |
| `max_age_hours` | `12` | Longest time a tile is kept. The `Cache-Control: max-age` sent by the service (at present 12 hours for Mapbox and Esri's vector tiles, 24 for HERE, TomTom and Esri's maps as images) always applies: a tile is never kept longer than it allows, and a tile sent without it is not kept. Lower values shorten the lifetime. HERE's satellite images and Esri's imagery are never kept. |

Expired tiles and leftovers of interrupted writes are removed at startup.
Settings › *Clear cache* deletes everything.

## `[geolocation]`

| Key | Default | Description |
|---|---|---|
| `provider` | `"auto"` | `auto`, `gpsd`, `nmea`, `geoclue` (Linux), `corelocation` (macOS), `windows` (Windows), `termux` (Android, Termux:API), `ip`, `manual`, `none`. See [geolocation.md](geolocation.md). |
| `ip_fallback` | `true` | In `auto` mode, use the approximate IP position when the system service is unavailable, refused, or silent for 20 seconds. |
| `ip_endpoint` | `"https://api.beacondb.net/v1/geolocate"` | Ichnaea-compatible geolocation endpoint used for IP positioning. Must be `https://`. |
| `gpsd_host` | `"127.0.0.1"` | gpsd host. |
| `gpsd_port` | `2947` | gpsd port. |
| `nmea_device` | unset | Serial port of an NMEA 0183 receiver, e.g. `/dev/ttyUSB0`, `/dev/ttyACM0`, `/dev/cu.usbserial-1410`, `COM3`. |
| `nmea_baud` | `9600` | Serial speed. Many receivers use 4800 or 9600, some 38400 or 115200. |
| `manual_location` | unset | Position used by the `manual` provider, `"lat,lon"`. Setting a manual position in the Location view stores it here. |
| `lookup_address` | `true` | Look up the address of your position with the map service while it is precise (±200 m or better, not IP-based): when first known, then after each move of more than 50 m, at most every 20 seconds. Shown in the Location and information views. `false` never sends your position for this. Settings › *My address*. |

## `[transit]`

| Key | Default | Description |
|---|---|---|
| `enabled` | `true` | Public transport routes and departures through [Transitous](https://transitous.org), a free, community-run service. Only used when you choose public transport, ask for departures, or a command or MCP client does. `false` turns public transport off. |
| `endpoint` | `"https://api.transitous.org"` | MOTIS 2 API (version 6) endpoint. Must be `https://`. |

## `[fallback]`

Services that need no key, used for what the map service does not give.

| Key | Default | Description |
|---|---|---|
| `routing` | `true` | Take driving, walking and cycling routes from a [Valhalla](https://github.com/valhalla/valhalla) server when the map service's routing is not used (TomTom), has no such mode (cycling with Esri) or its credentials are missing. Routes with live traffic are not available this way. `false`: such routes fail with an explanation. |
| `routing_endpoint` | `"https://valhalla1.openstreetmap.de"` | The Valhalla server: by default the public one run by [FOSSGIS](https://www.fossgis.de/arbeitsgruppen/osm-server/nutzungsbedingungen/) for OpenStreetMap, free and without guarantee. Each running AtlasTerm sends it at most one request every two seconds, only when you ask for a route (or leave it while being guided), and names itself (`User-Agent`, `X-Client-Id`). Must be `https://`; your own server works too. |

## `[navigation]`

| Key | Default | Description |
|---|---|---|
| `voice` | `false` | Speak navigation instructions: `termux-tts-speak` on Android (Termux:API), `say` on macOS, `spd-say` or `espeak` on Linux and BSDs, Windows speech. Settings › *Voice*; `v` while navigating. |
| `notifications` | `true` | Show the next instruction as a system notification: Termux:API on Android, `notify-send` on Linux and BSDs, Notification Center on macOS (none on Windows). Settings › *Notifications*. |

## `[routing]`

| Key | Default | Description |
|---|---|---|
| `profile` | `"driving"` | Default travel mode: `driving`, `driving-traffic` (Mapbox and HERE only), `walking`, `cycling`, `transit` (public transport, Transitous). |
| `alternatives` | `true` | Ask for alternative routes. Mapbox returns up to two for driving and cycling, none for walking; HERE and Valhalla return them when they find some. |

## `[network]`

| Key | Default | Description |
|---|---|---|
| `timeout_secs` | `15` | Timeout of every HTTP request, 1–300 seconds. Takes effect at the next start. |

Proxies configured through `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`, and
system proxy settings on macOS and Windows, are honoured.

## `[ui]`

| Key | Default | Description |
|---|---|---|
| `units` | `"metric"` | `metric` or `imperial` distances and speeds. |
| `mouse` | `true` | Capture the mouse for clicks, dragging and the wheel. Disable it to select text with the mouse without holding `Shift`. |
| `share_link` | `"openstreetmap"` | Kind of link copied with `k`: `openstreetmap`, `google`, `apple` or `geo` (a `geo:` URI). Settings › *Share links*. |

## `[logging]`

| Key | Default | Description |
|---|---|---|
| `level` | `"info"` | `error`, `warn`, `info`, `debug`, `trace`, or per-target directives such as `"atlasterm=debug,hyper=warn"`. |
| `file` | platform state directory + `atlasterm.log` | Log file. At startup, a log larger than 5 MB is renamed to `atlasterm.log.old`. |

The log never contains a token or a key (only a shortened form) and never
contains positions.

## Example

```toml
[map]
service = "here"
language = "fr"
default_location = "44.8378,-0.5792"
default_zoom = 13

[here]
style = "explore.night"

[geolocation]
provider = "nmea"
nmea_device = "/dev/ttyACM0"
nmea_baud = 38400

[routing]
profile = "cycling"

[ui]
units = "metric"
```

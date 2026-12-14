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
command line (`--renderer`, `--color`, `--style`, `--provider`) apply to the
session only and are not saved, unless you change the same setting in the
Settings view.

## `[mapbox]`

| Key | Default | Description |
|---|---|---|
| `token_file` | unset | Path of the file holding the access token. Relative paths are resolved against the directory of the configuration file. When unset, `./mapbox.api` and then `mapbox.api` next to the configuration file are used. |
| `language` | `"en"` | IETF language tag for place names, addresses and route instructions returned by Mapbox. The interface itself is in English. |

## `[map]`

| Key | Default | Description |
|---|---|---|
| `style` | `"mapbox/streets-v12"` | Mapbox style of maps drawn with half blocks, `owner/style_id`. The braille and ASCII maps have their own colors and use no style. Presets offered in Settings: `mapbox/streets-v12`, `mapbox/standard`, `mapbox/standard-satellite`, `mapbox/outdoors-v12`, `mapbox/light-v11`, `mapbox/dark-v11`, `mapbox/satellite-streets-v12`, `mapbox/satellite-v9`, `mapbox/navigation-day-v1`, `mapbox/navigation-night-v1`. Styles of your own account work too. |
| `graphics_style` | `"mapbox/standard"` | Mapbox style of maps drawn with terminal graphics (kitty, iTerm2, Sixel), at full resolution: Mapbox Standard by default, whose thin lines and small labels suit it better than half blocks. Same presets. `--style` sets both styles for the session. |
| `default_zoom` | `14.0` | Zoom used at startup with `default_location`, and when centering on the first position fix. Range 0–22 (256-pixel web map convention). |
| `default_location` | unset | Start position as `"lat,lon"`. When unset, the world is shown until the first position fix, then the map centers on it. Settings › *Start view* stores the current view here. |
| `renderer` | `"auto"` | `auto`, `kitty`, `iterm2`, `sixel`, `halfblock`, `braille`, `ascii`. `auto` uses images where the terminal shows them and the braille map elsewhere. See [Map rendering](../README.md#map-rendering). |
| `color` | `"auto"` | `auto`, `truecolor`, `256`, `16`, `none`. Used by the maps drawn with characters (braille, ASCII, half blocks) and the interface. Without colors, the braille and ASCII maps show areas as symbols. |

## `[cache]`

| Key | Default | Description |
|---|---|---|
| `directory` | platform cache directory + `tiles` | Where tiles are stored. |
| `max_size_mb` | `512` | Disk space limit. When exceeded, the oldest tiles are deleted until usage is below 90 % of the limit. |
| `max_age_hours` | `12` | Longest time a tile is kept. The `Cache-Control: max-age` sent by Mapbox (currently 12 hours) always applies, so values above it have no effect; lower values shorten the lifetime. |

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
| `lookup_address` | `true` | Look up the address of your position with the Mapbox Geocoding API while it is precise (±200 m or better, not IP-based): when first known, then after each move of more than 50 m, at most every 20 seconds. Shown in the Location and information views. `false` never sends your position for this. Settings › *My address*. |

## `[transit]`

| Key | Default | Description |
|---|---|---|
| `enabled` | `true` | Public transport routes and departures through [Transitous](https://transitous.org), a free, community-run service. Only used when you choose public transport, ask for departures, or a command or MCP client does. `false` turns public transport off. |
| `endpoint` | `"https://api.transitous.org"` | MOTIS 2 API (version 6) endpoint. Must be `https://`. |

## `[navigation]`

| Key | Default | Description |
|---|---|---|
| `voice` | `false` | Speak navigation instructions: `termux-tts-speak` on Android (Termux:API), `say` on macOS, `spd-say` or `espeak` on Linux and BSDs, Windows speech. Settings › *Voice*; `v` while navigating. |
| `notifications` | `true` | Show the next instruction as a system notification: Termux:API on Android, `notify-send` on Linux and BSDs, Notification Center on macOS (none on Windows). Settings › *Notifications*. |

## `[routing]`

| Key | Default | Description |
|---|---|---|
| `profile` | `"driving"` | Default travel mode: `driving`, `driving-traffic`, `walking`, `cycling`, `transit` (public transport, Transitous). |
| `alternatives` | `true` | Ask for alternative routes. Mapbox returns up to two for driving and cycling, none for walking. |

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

The log never contains the access token (only a redacted form) and never
contains positions.

## Example

```toml
[map]
style = "mapbox/dark-v11"
default_location = "44.8378,-0.5792"
default_zoom = 13

[geolocation]
provider = "nmea"
nmea_device = "/dev/ttyACM0"
nmea_baud = 38400

[routing]
profile = "cycling"

[ui]
units = "metric"
```

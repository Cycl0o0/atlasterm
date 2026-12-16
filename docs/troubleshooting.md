# Troubleshooting

Start with the status line, the header and the Location view (`L`): they
name most problems. For more detail set `logging.level = "atlasterm=debug"`
and read the log:

| Platform | Log file |
|---|---|
| Linux, macOS | `~/.local/state/atlasterm/atlasterm.log` |
| Windows | `%LOCALAPPDATA%\atlasterm\state\atlasterm.log` |

The log never contains your tokens, keys or positions, so it can be shared.

## Credentials

The header names the map service in use and the state of its credentials:
`Mapbox ✓`, `HERE …` while they are checked, `TomTom API key rejected`.

**`no Mapbox token file found (looked in: …)`**, **`no HERE key file
found`**, **`no TomTom key file found`**, **`no Esri key file found`** —
create the file of the service in use (`mapbox.api`, `here.api`,
`tomtom.api`, `arcgis.api`) in one of the listed places (see the README),
pass `--token-file`, `--here-key-file`, `--tomtom-key-file` or
`--esri-key-file`, or choose another service with `--service`.

**`… still contains the example placeholder`** — replace the text of the
example file (`pk.your_mapbox_public_token`, `your_here_api_key`,
`your_tomtom_api_key`, `your_arcgis_api_key`) with your real token or key.

**`the Mapbox token is malformed`** — the file must contain only the token
(`pk.` followed by two dot-separated parts). Copy it again from
<https://account.mapbox.com/access-tokens/>. **`the HERE API key is
malformed`**, **`the TomTom API key is malformed`**, **`the Esri API key is
malformed`** — the file must contain only the key: letters, digits, `-`,
`_` and `.`, without spaces.

**Header shows `Mapbox token rejected`** — Mapbox refused the token
(revoked, expired, deleted or mistyped). Map tiles and searches fail with
"Mapbox rejected the access token". **`HERE API key rejected`**, **`TomTom
API key rejected`**, **`Esri API key rejected`** — the same for a key; the
status line gives the service's own words. ArcGIS keys expire (one year
after their creation at most): Esri then answers `Invalid Token` or `Token
Invalid`; create a new key in the ArcGIS Location Platform dashboard.

**`Mapbox denied access … check the token's scopes`** — the token lacks the
`styles:tiles` scope (map tiles) or has URL restrictions; use a default
public token or add the scope. **`HERE denied access … check that this
service is enabled for the key's app`**, **`TomTom denied access … check
that this API is enabled for the key and its allowance`**, **`Esri denied
access … check the privileges of the key`** — the key is valid but may not
use that service: enable it in the service's console (for Esri, the
privileges of the API key credentials: basemaps, geocoding, routing,
elevation), or check the plan's allowance.

**Header shows `… unverified`** — the service could not be reached at
startup; the check is made again every ten minutes, and everything retries
once the network is back.

**`No other map service can be used (…)`** in Settings › *Map service* —
the credentials of the other services were not found or cannot be read;
the message says why for each.

## Network and map

**Grey map, header `Network: …` in red** — tiles cannot be downloaded:
no connection, DNS failure, a firewall or proxy (`HTTPS_PROXY` is honoured),
or an outage of the map service. Failed tiles are retried with back-off.

**`rate limit reached; retry in N s`** — the service throttled the
requests; AtlasTerm waits as instructed.

**`not found: Style not found`** — `mapbox.style` (or `graphics_style`)
names a style that does not exist or is not shared with your account. With
HERE, TomTom or Esri, an unknown style gives `invalid request` or `not
found` for every tile: choose one in Settings › *Map style*. **`invalid Esri
style`** — Esri's styles start with `arcgis/` or `open/`.

**Tiles look stale** — tiles are cached for at most 12 hours. Settings ›
*Clear cache* removes them.

**The notice on the map changes as I move (HERE)** — HERE asks for the
suppliers of its data to be credited where their data is shown: the notice
names those of the area and zoom level in view (`© 2026 HERE, IGN`).

**The map looks different after changing the service** — each service has
its own data, styles and names; the braille and ASCII maps are drawn the
same way from each, but what is on them is the service's.

## Rendering

**Escape-sequence garbage or stray letters instead of the map** — the
terminal does not support the graphics protocol in use. AtlasTerm asks the
terminal first and refuses Sixel or kitty graphics when it does not announce
them (and every image protocol in Terminal.app, the Linux console and
Termux 0.118), and the Settings view only lists the renderers known to work,
so this happens when a terminal, or a multiplexer in between, claims support
it does not have, or when `--renderer iterm2` (or the configuration file)
asks for iTerm2 images in a terminal without them, which cannot be checked.
Run with `--renderer braille` (or `halfblock`), or choose that renderer in
Settings. Inside tmux or screen, `auto` already avoids graphics.

**Something else wrote on the screen** (a message from another program, a
notification of the terminal) — press `Ctrl+L`: the screen is cleared and
drawn again.

**A renderer is missing from the Settings view** — only those this terminal
is known to show are listed there. Any protocol the terminal does not rule
out can be set with `--renderer` or `renderer = "…"` in the configuration
file.

**`… cannot display images; using braille instead`** or **`this terminal
does not report Sixel support`** — the renderer you chose cannot work in this
terminal (Terminal.app has no image protocol at all), so the map `auto`
would choose there is drawn: the braille map, or half blocks or ASCII where
the font has no braille. Terminals with Sixel include foot, mlterm, xterm started with
`-ti vt340` and Windows Terminal 1.22+; with kitty graphics, kitty and
Ghostty; with iTerm2 images, iTerm2 and WezTerm.

**The map image covers the wrong place or stays after quitting** — happens
with some terminals' partial support of a protocol; prefer the protocol the
terminal documents (kitty for kitty and Ghostty, iterm2 for iTerm2 and
WezTerm), or the braille map.

**Wrong or washed-out colors** — set the color depth explicitly:
`--color 256` (or `16`, `truecolor`). Over SSH, `COLORTERM` is often not
forwarded, so 24-bit color is not detected.

**Boxes or question marks instead of the map** — the font lacks braille
or block characters: change the font, or use `--renderer ascii`, which
needs neither.

**The ASCII map is shown although the terminal has Unicode** — AtlasTerm
asks the terminal whether it decodes UTF-8, except inside tmux or screen,
where the locale variables decide: set `LANG` (or `LC_ALL`) to a UTF-8
locale there, such as `C.UTF-8`, and start tmux with `-u` if it shows `_`
in place of characters. Elsewhere, check that the renderer is not set to
`ascii` in Settings.

**The lines of the braille map are faint, or do not join** — some fonts
draw braille dots very small or with gaps between cells. Another font or a
larger size helps (fonts with braille made for drawing: Cascadia Code,
JetBrains Mono, Iosevka, DejaVu Sans Mono…); otherwise use `--renderer
ascii`, whose symbols are as heavy as text, or `--renderer halfblock`.

**The braille map has no colors, only dots and `~`** — the terminal is
taken to have no colors (`NO_COLOR`, `TERM=dumb`, or `--color none`). Set
the color depth: `--color 256`, or in Settings.

**Labels are huge** — in half-block mode the map is drawn at tile
resolution and one map pixel is half a cell. Zoom out for more area, use a
terminal with graphics support for a full-resolution map, or the braille or
ASCII map, which write names as text.

**The braille or ASCII map shows few streets** — smaller roads appear as
you zoom in (on the braille map: secondary roads from zoom 12, streets from
15, paths from 16; one level later in ASCII), as on any map; at city zoom a
character covers a whole block.

**A name is missing on the braille or ASCII map** — names never overlap:
where they would, the more important one is kept. Zoom in, or select the
point (`P`, then `Enter`) to read what is there.

**`Terminal too small`** — AtlasTerm needs at least 40×12 characters.

**Can't select text with the mouse** — mouse capture is on; hold `Shift`
while selecting, or disable *Mouse* in Settings.

## Position

**`Locating…` forever** — press `L`. Each provider shows why it gives no
position; see [geolocation.md](geolocation.md).

**`gpsd: unavailable: no gpsd at 127.0.0.1:2947`** — gpsd is not running or
listens elsewhere (`gpsd_host`, `gpsd_port`). This is normal without gpsd.

**`gpsd is running but has no GPS device`** — configure gpsd's `DEVICES`.

**NMEA: `cannot open /dev/ttyUSB0: Permission denied`** — add your user to
the `dialout` group (Linux). **`invalid NMEA data`** — wrong `nmea_baud`.
**`no data from … for 10 s`** — the receiver is silent (check cabling and
power).

**GeoClue: `waiting for GeoClue…`** — no location agent runs for your user;
desktops start one, otherwise see [geolocation.md](geolocation.md#geoclue-linux).
**`the GeoClue service is not installed or not running`** — install
`geoclue-2.0`.

**Core Location: `permission denied`** — allow *AtlasTerm* in System
Settings › Privacy & Security › Location Services, then press `u` in the
Location view; see [geolocation.md](geolocation.md#macos-core-location).
**`answer the macOS dialog…`** — macOS is asking whether AtlasTerm may use
your location; answer it to continue.

**No address under the position** — the address is looked up only for
precise positions (±200 m or better, not IP-based) and when `lookup_address`
is on.

**Termux:API: `termux-location not found`** — run `pkg install termux-api`.
**`Termux:API does not answer`** — install the Termux:API app from the same
source as Termux (F-Droid or GitHub) and open it once. **`permission
denied: … Allow all the time`** — set Android Settings › Apps › Termux:API ›
Permissions › Location to "Allow all the time", then press `u` in the
Location view. See [geolocation.md](geolocation.md#android-termuxapi).

**Windows Location: `permission denied`** — enable Location services and
"Let desktop apps access your location" in Settings › Privacy & security ›
Location.

**Position is far off, orange marker** — it is the approximate IP position
(city level). Use a precise provider or set a manual position (`L`, `e`).

## Navigation, public transport and integrations

**`Navigation needs a precise position`** — navigation starts only with a
position of ±200 m or better (not IP-based); press `L` to see the providers.

**`Voice unavailable: …`** — no speech program was found: install
`termux-api` (Android), `speech-dispatcher` (`spd-say`) or `espeak` (Linux).
macOS has `say`, Windows has its speech service. **`Notifications
unavailable`** — install `libnotify` (`notify-send`) on Linux, or turn
notifications off in Settings. Windows has no navigation notifications.

**`Driving (live traffic): live traffic needs the routing of Mapbox, HERE
or Esri`** — with TomTom, or without credentials, routes come from the
routing service that needs no key, which knows no traffic: choose
*Driving*. **`… it needs the credentials of Mapbox, HERE or Esri, or the
routing service without a key`** (for cycling: *of Mapbox or HERE*) —
`fallback.routing` is off and the map service gives no routes for that
mode. **`Esri found no route (…)`** — a stop is too far from any road
usable in that mode, or no way joins them; Esri's reason follows.

**Routes fail with `rate limit reached` or `service error` (Valhalla)** —
the public routing server is shared and limited to one request per second;
wait and ask again, or set `fallback.routing_endpoint` to another Valhalla
server.

**Public transport: `Transitous found no public transport connection`** —
Transitous has no timetable for that region or time. **`public transport is
turned off`** — set `transit.enabled = true`.

**`Cannot open the link: the link did not redirect (HTTP 404)`** — the
short link is wrong or expired. **`this link has no position or place`** —
the link is not a map link AtlasTerm understands; see
[integrations.md](integrations.md#map-links).

**The MCP client says `the current position is not shared`** — start the
server with `atlasterm mcp --allow-location` if you want the assistant to
know where you are.

## Clipboard

Copying uses `pbcopy` (macOS), `wl-copy`, `xclip` or `xsel` (Linux),
PowerShell `Set-Clipboard` (Windows), or the OSC 52 escape sequence when no
tool is available or over SSH. If nothing is copied over SSH, enable OSC 52 in
the terminal (tmux: `set -g set-clipboard on`).

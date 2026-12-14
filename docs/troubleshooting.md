# Troubleshooting

Start with the status line, the header and the Location view (`L`): they
name most problems. For more detail set `logging.level = "atlasterm=debug"`
and read the log:

| Platform | Log file |
|---|---|
| Linux, macOS | `~/.local/state/atlasterm/atlasterm.log` |
| Windows | `%LOCALAPPDATA%\atlasterm\state\atlasterm.log` |

The log never contains your token or your positions, so it can be shared.

## Token

**`no Mapbox token file found (looked in: …)`** — create `mapbox.api` in one
of the listed places (see the README) or pass `--token-file PATH`.

**`token file … still contains the example placeholder`** — replace
`pk.your_mapbox_public_token` with your real token.

**`the Mapbox token is malformed`** — the file must contain only the token
(`pk.` followed by two dot-separated parts). Copy it again from
<https://account.mapbox.com/access-tokens/>.

**Header shows `Token rejected`** — Mapbox refused the token (revoked,
expired, deleted or mistyped). Map tiles and searches fail with
"Mapbox rejected the access token".

**`Mapbox denied access … check the token's scopes`** — the token lacks the
`styles:tiles` scope (map tiles) or has URL restrictions; use a default
public token or add the scope.

**Header shows `Token unverified`** — Mapbox could not be reached at startup;
everything retries once the network is back.

## Network and map

**Grey map, header `Network: …` in red** — tiles cannot be downloaded:
no connection, DNS failure, a firewall or proxy (`HTTPS_PROXY` is honoured),
or a Mapbox outage. Failed tiles are retried with back-off.

**`rate limit reached; retry in N s`** — Mapbox throttled the requests;
AtlasTerm waits as instructed.

**`not found: Style not found`** — `map.style` names a style that does not
exist or is not shared with your account.

**Tiles look stale** — tiles are cached for at most 12 hours. Settings ›
*Clear cache* removes them.

## Rendering

**Escape-sequence garbage instead of the map** — the terminal does not
support the graphics protocol in use. AtlasTerm asks the terminal first and
refuses Sixel or kitty graphics when it does not announce them (and every
image protocol in Terminal.app and the Linux console), so this happens when a
terminal, or a multiplexer in between, claims support it does not have. Run
with `--renderer halfblock`, or set `renderer = "halfblock"` in Settings.
Inside tmux or screen, `auto` already avoids graphics.

**`… cannot display images; using half-blocks instead`** or **`this terminal
does not report Sixel support`** — the renderer you chose cannot work in this
terminal (Terminal.app has no image protocol at all), so half blocks are
used. Terminals with Sixel include foot, mlterm, xterm started with
`-ti vt340` and Windows Terminal 1.22+; with kitty graphics, kitty and
Ghostty; with iTerm2 images, iTerm2 and WezTerm.

**The map image covers the wrong place or stays after quitting** — happens
with some terminals' partial support of a protocol; prefer the protocol the
terminal documents (kitty for kitty and Ghostty, iterm2 for iTerm2 and
WezTerm), or half blocks.

**Wrong or washed-out colors** — set the color depth explicitly:
`--color 256` (or `16`, `truecolor`). Over SSH, `COLORTERM` is often not
forwarded, so 24-bit color is not detected.

**Boxes or question marks instead of `▀`** — the locale is not UTF-8 or the
font lacks block characters: set `LANG=en_US.UTF-8` (or another UTF-8
locale), change the font, or use `--renderer ascii`.

**Labels are huge** — in half-block mode the map is drawn at tile
resolution and one map pixel is half a cell. Zoom out for more area, use a
terminal with graphics support for a full-resolution map, or the ASCII
renderer, which writes names as text.

**The ASCII map shows few streets** — smaller roads appear as you zoom in
(streets from zoom 16, paths from 17), as on any map; at city zoom a
character covers a whole block.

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

# Privacy and third-party data handling

AtlasTerm has no telemetry, no analytics and no account of its own. It talks
only to the services below, only when a feature needs them, and always over
HTTPS.

## Mapbox

All requests carry your access token (which identifies your Mapbox account)
and your public IP address, as any HTTP request does.

| Feature | Sent to Mapbox |
|---|---|
| Map display | Tile coordinates of the area you look at (raster tiles; vector tiles for the braille and ASCII maps) |
| Search | The text you typed and a nearby point to rank results (your position, or the map center when your position is unknown) |
| Business search | Text and/or category, the search center and a bounding box |
| Point information | The selected coordinates (reverse geocoding and nearby features) |
| Address of your position | Your position, while it is precise (±200 m or better): when it is first known, then after each move of more than 50 m, at most every 20 seconds. Off with `lookup_address = false` or Settings › My address |
| Routing | Origin and destination coordinates and the travel mode; while navigating, your position as the new origin when you leave the route (at most every 20 seconds) |
| Startup | A token validity check |

Mapbox's handling of this data is described in the
[Mapbox privacy policy](https://www.mapbox.com/legal/privacy).

Mapbox results are used as its terms require:

- Geocoding and search results are displayed and not stored (the address of
  your position is kept in memory only while it is shown). Favorites store
  only the name you choose and the coordinates; addresses are looked up again
  when a favorite is opened.
- Tiles are cached on disk no longer than Mapbox's cache headers allow
  (12 hours), within a size limit, and never used offline beyond that.
- The Mapbox and OpenStreetMap attribution is always shown on the map
  border, with an "Improve this map" link in the About view.

## Transitous (public transport)

Only when you use public transport (the `transit` travel mode, departures
with `t` or `atlasterm departures`, or the MCP tools for them), AtlasTerm
sends [Transitous](https://transitous.org) the start and destination of the
trip, or the point whose departures you want, and its User-Agent
(`AtlasTerm/version` and the project's address). Transitous keeps its
request logs (IP address, time, request, User-Agent) for up to two days;
see its [privacy policy](https://transitous.org/privacy/). Navigation never
sends Transitous your moving position. Set `transit.enabled = false` to
never contact it.

## Map links

Opening a `maps.app.goo.gl` short link sends one request to Google to find
where the link leads (the link itself, not your position). Other links are
read without any request. Links copied with `k` are made locally.

## MCP server and commands

`atlasterm mcp` answers the MCP client that started it, over standard input
and output; it opens no network port. The client may use the tools to
search places and plan routes as described above. Your position and your
favorites are only available to it when the server is started with
`--allow-location`.

## BeaconDB (IP positioning)

Only when IP positioning is used (`provider = "ip"`, or the `auto` fallback
with `ip_fallback = true`), AtlasTerm sends `{"considerIp": true}` to
`ip_endpoint` (BeaconDB by default) every 30 minutes. The service sees your IP
address; no Wi-Fi, cell or GPS data is sent. Set `ip_fallback = false` to
never contact it. See <https://beacondb.net> for its policy.

## Location data on your computer

- Positions from GPS, GeoClue, Core Location, Windows or Termux:API stay in
  memory. They are not written to disk and not logged.
- Your position is sent to Mapbox only as part of a request you make (a
  search ranked near you, a route from "Current location", a business search
  around you) and, unless turned off, to look up its address, as listed
  above.
- Navigation instructions are spoken and shown with programs of your system
  (`termux-tts-speak` and `termux-notification` through the Termux:API app
  on Android, `say` and Notification Center on macOS, `spd-say`/`espeak`
  and `notify-send` elsewhere, Windows speech). They receive the
  instruction text (such as a street name), not your position.
- On macOS, Core Location positions come from the AtlasTerm helper
  application over a Unix socket in a directory only you can open. AtlasTerm
  accepts positions only from the helper it started, which identifies itself
  with a random token.
- `config.toml` may contain a start position or a manual position if you set
  one; `favorites.json` contains the places you saved. Both are written with
  owner-only permissions on Unix.

## Logs

The log file contains technical events: API endpoints (with any coordinates
in the path replaced by `…`), errors, provider status and, at debug level, the
addresses of the map tiles loaded (which show the area displayed, not your
position). It never contains the access token (only `pk.…` plus its last four
characters), search text, query parameters, positions or coordinates.

## Clipboard

Copying coordinates or addresses uses the local clipboard tool, or the
terminal (OSC 52) over SSH and in Termux. Nothing leaves your computer or
phone.

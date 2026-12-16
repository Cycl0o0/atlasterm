# Privacy and third-party data handling

AtlasTerm has no telemetry, no analytics and no account of its own. It talks
only to the services below, only when a feature needs them, and always over
HTTPS.

## The map service: Mapbox, HERE, TomTom or Esri

One map service is used at a time (`map.service`): the others are never
contacted. All requests carry your token or key (which identifies your
account with the service) and your public IP address, as any HTTP request
does.

| Feature | Sent to the map service |
|---|---|
| Map display | Tile coordinates of the area you look at (raster tiles; vector tiles for the braille and ASCII maps) and, with HERE, TomTom and Esri, the language of the labels |
| Search | The text you typed and a nearby point to rank results (your position, or the map center when your position is unknown) |
| Business search | Text and/or category, the search center and its radius (Mapbox: a bounding box) |
| Point information | The selected coordinates (reverse geocoding; what is nearby: Mapbox's Tilequery, or the vector tile under the point and, with HERE and Esri, a search for the places within 60 m; the elevation: with HERE and TomTom the terrain tile around the point, with Esri its elevation service) |
| Address of your position | Your position, while it is precise (±200 m or better): when it is first known, then after each move of more than 50 m, at most every 20 seconds. Off with `lookup_address = false` or Settings › My address |
| Routing (Mapbox, HERE, Esri) | Origin and destination coordinates and the travel mode; while navigating, your position as the new origin when you leave the route (at most every 20 seconds) |
| Startup, and a change of service | A check of the credentials; with HERE, the lists of its data suppliers (again every 24 hours); with TomTom, its copyright caption; with Esri, the notices of its map data and imagery |

How each service handles this data is described in its privacy policy:
[Mapbox](https://www.mapbox.com/legal/privacy),
[HERE](https://www.here.com/en-gb/privacy),
[TomTom](https://www.tomtom.com/privacy/),
[Esri](https://www.esri.com/en-us/privacy/overview).

Their results are used as their terms require:

- Geocoding and search results are displayed and not stored (the address of
  your position is kept in memory only while it is shown). Favorites store
  only the name you choose and the coordinates; addresses are looked up again
  when a favorite is opened.
- Tiles are cached on disk no longer than the service's cache headers allow
  (12 hours for Mapbox and Esri's vector tiles, 24 for HERE, TomTom and
  Esri's maps as images, and never longer than `cache.max_age_hours`),
  within a size limit, and never used offline beyond that. HERE's satellite
  images and Esri's imagery are not cached at all.
- The service's notice is always shown on the map border: Mapbox and
  OpenStreetMap; HERE and the suppliers of the data in view; the caption
  TomTom's Copyrights API gives; "Powered by Esri" and the sources Esri
  names for its map data or imagery. The About view has the full notices
  and, for Mapbox, the "Improve this map" link.

## Valhalla on the FOSSGIS server (routes without a key)

Only when you ask for a driving, walking or cycling route that the map
service does not give (with TomTom, whose routing is not used, cycling with
Esri, or without credentials), AtlasTerm sends the origin, the destination, the travel mode
and the language to the [Valhalla](https://github.com/valhalla/valhalla)
server run by [FOSSGIS](https://www.fossgis.de) for OpenStreetMap, with its
User-Agent (`AtlasTerm/version` and the project's address) and the
application name (`X-Client-Id: atlasterm`), as the operators ask of
published applications. While navigating on such a route, leaving it sends
your position as the new origin, at most every 20 seconds. The requests of
a running AtlasTerm are at least two seconds apart. FOSSGIS publishes no privacy statement for this
server. Set `fallback.routing = false` to never contact it, or
`fallback.routing_endpoint` to use another Valhalla server.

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
- Your position is sent to the map service (or to the routing service
  without a key) only as part of a request you make (a search ranked near
  you, a route from "Current location", a business search around you) and,
  unless turned off, to look up its address, as listed above.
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
position). It never contains a token or a key (only a shortened form, such
as `pk.…` plus its last four characters), search text, query parameters,
positions or coordinates.

## Clipboard

Copying coordinates or addresses uses the local clipboard tool, or the
terminal (OSC 52) over SSH and in Termux. Nothing leaves your computer or
phone.

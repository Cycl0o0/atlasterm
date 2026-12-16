# Using AtlasTerm with other tools

AtlasTerm is a full-screen map, but also a set of commands for scripts, a
handler for map links, a reader and writer of GPX and GeoJSON, an MCP server
and an agent skill.

## Commands and JSON

Every command prints text, or one JSON document with `--json`:

```sh
atlasterm geocode "Gare Saint-Jean, Bordeaux" --limit 3 --json
atlasterm reverse 44.8378,-0.5792 --json
atlasterm locate --precise --address --json
atlasterm route here "Place de la Bourse, Bordeaux" --mode walking --json
atlasterm places --category pharmacy --near here --radius 800 --json
atlasterm --service here places --category 100-1100 --near 44.8378,-0.5792 --json
atlasterm departures "Place de la Bourse, Bordeaux" --limit 8 --json
atlasterm link "https://maps.apple.com/?ll=44.84,-0.57&q=Bourse" --json
atlasterm favorites list --json
```

- **Places** (`route`, `places --near`, `departures`) are `LAT,LON`, `here`
  (your position, from the configured provider), a map link, or a name or
  address searched with the map service (the first result).
- **The map service** is the configured one (`map.service`), or the one
  named with `--service mapbox|here|tomtom|esri`, which every command
  accepts. Results have the same shape whichever answers. Category ids
  belong to a service: list them with `atlasterm categories` (for example
  `cafe` with Mapbox and TomTom, `100-1100` with HERE, `Coffee Shop` with
  Esri); `--category` also takes a name.
- **Exit status**: `0` results, `1` nothing found (the JSON is still
  printed), `2` error (a message on standard error).
- **JSON**: coordinates `lat`/`lon` in decimal degrees, meters, seconds,
  times in RFC 3339 (UTC). Each result includes the `attribution` to show
  with the data. The shapes are described in
  [skills/atlasterm/references/json-output.md](../skills/atlasterm/references/json-output.md).
- **Without any credentials**, `departures`, `route` between coordinates
  (public transport through Transitous; driving, walking and cycling
  through the routing service that needs no key), `link`, `favorites` and
  `locate` still work.

For example, the next tram from where you are, in a status line:

```sh
atlasterm departures here --limit 1 --json | jq -r '.departures[0] | "\(.line) → \(.headsign) \(.time)"'
```

## Map links

AtlasTerm reads links from Google Maps (`/maps/@…`, `/maps/place/…`,
`?q=`, `?ll=`, `/maps/search/?api=1&query=`, `/maps/dir/?api=1&destination=`
and `maps.app.goo.gl` short links), Apple Maps (`?ll=`, `?q=`, `?address=`,
`?daddr=`, `/place?coordinate=`), OpenStreetMap (`#map=zoom/lat/lon`,
`?mlat=&mlon=`) and `geo:` URIs (RFC 5870, and Android's `geo:0,0?q=…`).

- `atlasterm LINK` opens the map on the link's place (or searches its text);
  so does pasting a link into the search (`S`).
- `k` in the information view copies a link to the selected point (and in
  the Location view, to your position) in the format chosen in Settings ›
  *Share links*: OpenStreetMap (default), Google Maps, Apple Maps or `geo:`.
- `atlasterm link TARGET` converts a link or coordinates into all four.

Short links (`maps.app.goo.gl`) are resolved with one request to Google,
reading where the link redirects without following it; other links are read
without any request.

### Android: "Share → Termux"

When a link is shared to Termux, Termux runs `~/bin/termux-url-opener` with
the link. To open shared map links in AtlasTerm:

```sh
mkdir -p ~/bin
printf '#!/data/data/com.termux/files/usr/bin/sh\nexec atlasterm "$1"\n' > ~/bin/termux-url-opener
chmod +x ~/bin/termux-url-opener
```

Then, in Google Maps (or any app), share a place and pick Termux.

### Linux desktops: `geo:` links

The desktop entry (`atlasterm.desktop`, installed by the `.deb` and `.rpm`
packages) declares the `geo:` scheme. To make AtlasTerm the handler:

```sh
xdg-mime default atlasterm.desktop x-scheme-handler/geo
```

## GPX and GeoJSON

- `atlasterm favorites export --format gpx -o favorites.gpx` (or `geojson`,
  or to standard output) writes the favorites as GPX 1.1 waypoints or a
  GeoJSON feature collection of points.
- `atlasterm favorites import FILE` adds the waypoints (GPX `wpt`, GeoJSON
  points) of a file, skipping those already present.
- `atlasterm --track FILE` (repeatable) shows a file's tracks (GPX `trk` and
  `rte`, GeoJSON lines) and waypoints on the map, and fits the map to them.

Routes computed by the map services are not exported: their terms restrict
storing their results.

## MCP server

`atlasterm mcp` serves the [Model Context Protocol](https://modelcontextprotocol.io)
on standard input and output, for assistants and other MCP clients. It
understands the stateless protocol revision 2026-07-28 and the earlier ones
with the `initialize` handshake (2025-11-25 back to 2025-03-26).

| Tool | What it does |
|---|---|
| `geocode` | Places, addresses and points of interest by name |
| `reverse_geocode` | Address at a point |
| `search_places` | Businesses near a place, by name, kind or category |
| `list_categories` | Category ids for `search_places` |
| `plan_route` | Routes by car, on foot, by bike or by public transport |
| `transit_departures` | Next departures near a place |
| `map_links` | Read a map link; links to a place for other map apps |
| `current_location` | The user's position (only with `--allow-location`) |
| `list_favorites` | The user's saved places (only with `--allow-location`) |

Results come as JSON (`structuredContent`, and the same text in `content`);
failures as tool errors with a message. The position and favorites reveal
where the user is and lives, so they are offered only when the server is
started with `--allow-location`; without it, `here` is refused too.

With Claude Code:

```sh
claude mcp add atlasterm -- atlasterm mcp
# or, sharing the position and favorites:
claude mcp add atlasterm -- atlasterm mcp --allow-location
```

Most other clients take a JSON configuration such as:

```json
{
  "mcpServers": {
    "atlasterm": { "command": "atlasterm", "args": ["mcp"] }
  }
}
```

The server reads the same configuration and credentials as the application
(`--config`, `--service` and the options naming a credentials file work as
usual) and logs to the usual log file, never to standard output. Its
instructions to the client name the services in use.

The terms of the map service apply to what an assistant does with its
results. HERE's do not allow its results to be used in connection with an
artificial intelligence system without HERE's permission: with
`map.service = "here"`, using the MCP server or the agent skill is your
decision and needs that permission. Mapbox's, TomTom's and Esri's terms
have their own conditions on such uses; read them for your case.

## Agent skill

The [Agent Skills](https://agentskills.io) package in
[skills/atlasterm](../skills/atlasterm) tells coding agents when and how to
use the commands: `--json`, exit codes, how to give places, privacy and
attribution rules. Install it into an agent's skills directory:

```sh
atlasterm skill install --dir ~/.claude/skills    # Claude Code, for all projects
atlasterm skill install --dir .claude/skills      # Claude Code, this project
atlasterm skill                                   # print SKILL.md
```

For other agents, use their skills directory. The release archives also
contain the `skills/` folder.

---
name: atlasterm
description: Answers location questions with the AtlasTerm command line - finding places and addresses, reverse geocoding coordinates, nearby businesses with opening hours, routes by car, on foot, by bike or by public transport, live transit departures, the user's current position, reading or making Google Maps, Apple Maps, OpenStreetMap and geo links, and GPX or GeoJSON favorites. Use when a task involves addresses, coordinates, places, directions, travel times, public transport or map links and the atlasterm command is installed.
license: AGPL-3.0-only
compatibility: Requires the atlasterm command (https://github.com/Cycl0o0/atlasterm) and network access. Searches, addresses, businesses and car, walking and cycling routes need a Mapbox token in mapbox.api; public transport (Transitous), links and favorites do not.
metadata:
  author: Cycl0o0
  version: "0.4.0"
---

# AtlasTerm

AtlasTerm is a terminal map application whose commands print results as
JSON for scripts and agents. Data comes from Mapbox (places, addresses,
routes) and Transitous (public transport).

## Before using it

Run `atlasterm --version`. If the command is missing, tell the user it can
be installed from https://github.com/Cycl0o0/atlasterm/releases. If a
command fails with "no Mapbox token file found" or "Token rejected", the
user must put a Mapbox public token (`pk.…`) in `mapbox.api` (next to the
configuration file, `~/.config/atlasterm/`); never ask them to paste it
into the conversation.

## How to call it

- Always add `--json` and parse standard output; messages go to standard
  error.
- Exit status: `0` results, `1` nothing found (still valid JSON), `2` error
  (message on standard error).
- Places (`route`, `places --near`, `departures`) can be written as:
  - `LAT,LON` in decimal degrees, e.g. `44.8378,-0.5792` (prefer this when
    you already have coordinates);
  - a map link: Google Maps (also `maps.app.goo.gl` short links), Apple
    Maps, OpenStreetMap or `geo:`;
  - a name or address, searched with Mapbox (first result);
  - `here`: the user's current position (see Privacy).
- Units: meters, seconds, RFC 3339 times in UTC, WGS 84 coordinates.

## Commands

| Task | Command |
|---|---|
| Find places by name or address | `atlasterm geocode "Gare Saint-Jean, Bordeaux" --limit 3 --json` |
| Address at coordinates | `atlasterm reverse 44.8378,-0.5792 --json` |
| Businesses near a place | `atlasterm places "bakery" --near 44.8378,-0.5792 --radius 800 --json` |
| Businesses by category | `atlasterm places --category pharmacy --near "Place de la Bourse, Bordeaux" --json` |
| Category ids | `atlasterm categories --json` |
| Route | `atlasterm route "Gare Saint-Jean, Bordeaux" 44.8411,-0.5704 --mode walking --json` |
| Public transport route | `atlasterm route 44.8256,-0.5560 44.8411,-0.5704 --mode transit --json` |
| Next departures near a stop | `atlasterm departures "Place de la Bourse, Bordeaux" --limit 8 --json` |
| Current position | `atlasterm locate --json` (add `--precise`, `--address`, `--timeout 60`) |
| Read or make map links | `atlasterm link "https://maps.app.goo.gl/…" --json` or `atlasterm link 44.84,-0.57 --format google` |
| Favorites | `atlasterm favorites list --json`; `atlasterm favorites export --format gpx -o places.gpx`; `atlasterm favorites import places.gpx` |

Modes for `route --mode`: `driving`, `driving-traffic` (live traffic),
`walking`, `cycling`, `transit`. Add `--alternatives` for alternative routes
(not for walking).

The JSON shapes are described in
[references/json-output.md](references/json-output.md).

## Answering well

- Report distances and durations in the user's units, and transit times in
  local time (convert from UTC).
- For public transport, mention the lines, the departure stop and time, the
  number of transfers, delays (`delay_min`) and cancellations
  (`cancelled`).
- Show the `attribution` of the results with the data you present
  (Mapbox/OpenStreetMap, or Transitous for public transport).
- Do not keep results for later use: Mapbox geocoding results may not be
  stored. Ask again when needed.
- Transitous is a free, volunteer-run service: make only the requests the
  task needs, and do not poll departures in a loop.

## Privacy

`locate` and the place `here` reveal where the user is. Use them only when
the user asks about their own position or surroundings, and do not send the
position anywhere else. Favorites can also reveal personal places (home,
work).

## The interactive map

`atlasterm` without a command opens a full-screen map in the terminal; it
needs an interactive terminal, so do not run it from a non-interactive
shell. To show the user a place, suggest a command such as
`atlasterm "geo:44.8378,-0.5792"` or `atlasterm --track walk.gpx` for them
to run.

## MCP server

The same features are available as Model Context Protocol tools:
`atlasterm mcp` (add `--allow-location` to offer `current_location` and
`list_favorites`). For example, with Claude Code:
`claude mcp add atlasterm -- atlasterm mcp`.

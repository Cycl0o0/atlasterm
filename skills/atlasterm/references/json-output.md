# AtlasTerm JSON output

Every command run with `--json` prints one JSON document. Optional fields
are left out when unknown. Coordinates are `lat` and `lon` in decimal
degrees; distances are meters, durations seconds, and times RFC 3339 in UTC.

The shapes are the same whichever map service answers (Mapbox, HERE,
TomTom or Esri). `attribution` names the service that gave the data, and is
to be shown with it: `© Mapbox © OpenStreetMap`, `© 2026 HERE` (with the
current year), `© TomTom © OpenStreetMap`, `Powered by Esri`; for routes
without a key,
`Routes: Valhalla (FOSSGIS) · Data © OpenStreetMap contributors (ODbL),
openstreetmap.org/fixthemap`; for public transport, Transitous. Some fields
exist with some services only: `rating` with Mapbox; `categories` are the
service's own words.

## `geocode`, `places`

```json
{
  "places": [
    {
      "name": "Eiffel Tower",
      "kind": "poi",
      "address": "5 Avenue Anatole France, 75007 Paris, France",
      "lat": 48.858349, "lon": 2.294508,
      "categories": ["historic site", "monument"],
      "distance_m": 420, "bearing_deg": 135,
      "phone": "+33 …", "website": "https://…", "rating": 4.6,
      "opening_hours": ["Monday: 09:00–23:45", "…"]
    }
  ],
  "attribution": "© Mapbox © OpenStreetMap"
}
```

`kind` is `poi`, `address`, `street`, `place`, `postcode`, `neighborhood`,
`region`, `country`, … `distance_m` and `bearing_deg` (from the search
center) appear for `places`.

## `reverse`

```json
{
  "lat": 44.8378, "lon": -0.5792, "found": true,
  "full_address": "6 Place Rohan, 33000 Bordeaux, France",
  "address": "6 Place Rohan", "street": "Place Rohan",
  "neighborhood": "…", "postcode": "33000", "city": "Bordeaux",
  "region": "Nouvelle-Aquitaine", "country": "France", "country_code": "FR",
  "matched": "address",
  "attribution": "© Mapbox © OpenStreetMap"
}
```

## `locate`

```json
{
  "lat": 44.8378, "lon": -0.5792, "accuracy_m": 35.0,
  "approximate": false,
  "source": "Wi-Fi", "provider": "Core Location",
  "time": "2026-12-14T09:12:30Z",
  "altitude_m": 21.0, "speed_mps": 1.2, "course_deg": 90.0,
  "address": "…"
}
```

`approximate` is true for IP-based positions (city level) and anything
coarser than 1 km. `address` appears with `--address`.

## `route`

```json
{
  "from": { "name": "Current location", "lat": 44.8256, "lon": -0.5560 },
  "to": { "name": "Place de la Bourse, Bordeaux", "lat": 44.8411, "lon": -0.5704 },
  "routes": [
    {
      "mode": "transit", "provider": "Transitous", "summary": "Tram C",
      "distance_m": 2400, "duration_s": 900,
      "departure": "2026-12-14T08:31:00Z", "arrival": "2026-12-14T08:46:00Z",
      "transfers": 0,
      "steps": [ { "instruction": "Walk to Gare Saint-Jean", "distance_m": 180, "duration_s": 180, "lat": 44.8256, "lon": -0.5560 } ],
      "legs": [
        { "mode": "WALK", "from": "Start", "to": "Gare Saint-Jean", "departure": "…", "arrival": "…",
          "realtime": false, "cancelled": false, "stops": 0 },
        { "mode": "TRAM", "line": "C", "headsign": "Les Aubiers", "from": "Gare Saint-Jean", "to": "Place de la Bourse",
          "departure": "…", "arrival": "…", "realtime": true, "delay_min": 2, "cancelled": false, "stops": 6 }
      ]
    }
  ],
  "notices": ["…"],
  "attribution": "© Mapbox © OpenStreetMap"
}
```

`mode` is `driving`, `driving-traffic`, `walking`, `cycling` or `transit`.
`provider` is `Mapbox Directions`, `HERE Routing`, `Valhalla` or
`Transitous`. Only public transport routes have `departure`, `arrival`,
`transfers` and `legs`; leg modes are `WALK`, `BUS`, `TRAM`, `SUBWAY`,
`RAIL`, `FERRY`, … `attribution` is that of the service that planned the
route.

## `categories`

```json
[ { "id": "pharmacy", "name": "Pharmacy" } ]
```

The ids are those of the map service in use: words with Mapbox and TomTom
(`cafe`, `pharmacy`), numbers with HERE (`100-1100`, `600-6400-0070`),
English names with Esri (`Coffee Shop`, `Pharmacy`), for which `id` and
`name` are the same.

## `departures`

```json
{
  "lat": 44.8411, "lon": -0.5704, "radius_m": 300,
  "departures": [
    { "stop": "Place de la Bourse", "lat": 44.84155, "lon": -0.56967,
      "mode": "TRAM", "line": "C", "headsign": "Les Pyrénées",
      "time": "2026-12-14T08:29:00Z", "scheduled": "2026-12-14T08:28:00Z",
      "realtime": true, "delay_min": 1, "cancelled": false }
  ],
  "attribution": "Public transport: Transitous (https://transitous.org/sources/)"
}
```

## `link`

```json
{
  "position": { "lat": 44.8415528, "lon": -0.5696673 },
  "zoom": 17.0,
  "query": "Place de la Bourse, 33000 Bordeaux",
  "links": {
    "apple": "https://maps.apple.com/?ll=…",
    "geo": "geo:44.841553,-0.569667",
    "google": "https://www.google.com/maps/search/?api=1&query=…",
    "openstreetmap": "https://www.openstreetmap.org/?mlat=…"
  }
}
```

## `favorites list`

```json
[ { "name": "Home", "lat": 44.8, "lon": -0.57, "created": 1765700000 } ]
```

`created` is seconds since 1970-01-01 UTC.

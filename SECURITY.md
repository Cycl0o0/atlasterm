# Security policy

## Supported versions

Security fixes are made in the latest released version of AtlasTerm.

## Reporting a vulnerability

Please do not open a public issue for security problems. Report them
privately through GitHub's
[private vulnerability reporting](https://github.com/Cycl0o0/atlasterm/security/advisories/new)
for this repository, with a description, the affected version and steps to
reproduce. You will receive an answer as soon as possible; once a fix is
available, the advisory is published with credit to the reporter if they
wish.

## Scope and design

Relevant areas include, for example: exposure of the credentials of a map
service (the Mapbox access token, the HERE, TomTom or Esri API key),
handling of untrusted data (API responses, tile images, NMEA and gpsd input,
configuration files), terminal escape-sequence injection, and file handling.

What AtlasTerm does to protect you:

- **Credentials.** The token or key of the map service in use is read
  from a file, validated before use and only sent to that service over
  HTTPS (`api.mapbox.com`, the `hereapi.com` hosts, `api.tomtom.com`, the
  `arcgis.com` hosts of Esri's location services): as a query parameter for
  Mapbox and HERE, as a request header for TomTom and Esri (except Esri's
  two tile servers, which take it only in the query). Esri's style document
  is asked for without the key written into it (`echoToken=false`).
  It is shortened (`pk.…abcd`) in every log line, error message and
  screen, and transport errors are stripped of URLs. `*.api` files are
  ignored by Git. Use a public (`pk.`) Mapbox token: a secret token
  triggers a warning.
- **Transport.** All network requests use HTTPS with certificate
  verification against the operating system's trust store (rustls). Plain
  HTTP endpoints are refused, except loopback addresses used by the tests.
- **Untrusted input.** API responses are size-limited (16 MB) and parsed
  into typed structures; tiles must have an image content type and decode to
  the expected dimensions before being cached; NMEA sentences need valid
  checksums; gpsd lines are length-limited; text from services is displayed
  as plain text (control characters are not interpreted by the interface).
- **Files.** Configuration, favorites and cached tiles are written
  atomically through exclusively created temporary files in the target
  directory (no predictable names in shared temporary directories), with
  owner-only permissions on Unix for configuration and favorites. The log
  file is created owner-only on Unix.
- **Privacy.** No telemetry; positions are never logged. See
  [docs/privacy.md](docs/privacy.md).

## Dependencies

Dependencies come from crates.io only and are checked with cargo-deny
(`deny.toml`) for license compatibility and source. Run
`cargo deny check advisories` to check for published advisories.

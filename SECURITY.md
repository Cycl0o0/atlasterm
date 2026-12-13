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

Relevant areas include, for example: exposure of the Mapbox access token,
handling of untrusted data (API responses, tile images, NMEA and gpsd input,
configuration files), terminal escape-sequence injection, and file handling.

What AtlasTerm does to protect you:

- **Token.** The token is read from a file, validated before use and only
  sent to `api.mapbox.com` over HTTPS. It is redacted (`pk.…abcd`) in every
  log line, error message and screen, and transport errors are stripped of
  URLs. `mapbox.api` is ignored by Git. Use a public (`pk.`) token: a secret
  token triggers a warning.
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

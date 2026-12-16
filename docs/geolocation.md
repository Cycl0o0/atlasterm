# Geolocation setup

AtlasTerm works without any position. With one, it shows where you are,
follows you (`G`), uses your position as a route origin and as the center of
searches. Press `L` to see the current fix and the status of every provider.

## Providers and automatic selection

| Provider | `provider =` | Platforms | Typical accuracy |
|---|---|---|---|
| gpsd | `gpsd` | all (usually Linux) | GNSS, a few meters |
| NMEA 0183 serial receiver | `nmea` | all | GNSS, a few meters |
| GeoClue | `geoclue` | Linux | Wi-Fi to GNSS, depending on the hardware |
| Core Location | `corelocation` | macOS | Wi-Fi |
| Windows Location | `windows` | Windows | Wi-Fi, cellular or GNSS |
| Termux:API | `termux` | Android (Termux) | GNSS, Wi-Fi and cell towers |
| IP address | `ip` | all | city level (±25 km) |
| Manual | `manual` | all | what you type |

`auto` (default) tries, in order:

1. gpsd, if something answers at `gpsd_host:gpsd_port`;
2. the NMEA receiver at `nmea_device`, if configured and present;
3. the operating system's service (GeoClue, Core Location, Windows
   Location, or Termux:API on Android);
4. the IP position, when the system service is unavailable, refuses access,
   or has produced no fix after 20 seconds (and `ip_fallback = true`). The
   system service keeps running: a precise fix replaces the IP position as
   soon as one arrives.

When several providers have reported, AtlasTerm uses the newest precise fix
younger than two minutes, and an approximate one (IP-based or worse than
1 km) only when nothing better exists. Approximate positions are labelled as
such and drawn in orange; IP positions are never presented as GPS fixes.

The Location view shows the provider, coordinates, horizontal accuracy (as
reported, or estimated from HDOP for NMEA receivers that do not send GST),
source, fix type, satellites, HDOP, altitude, speed, heading and the time of
the last update.

### Manual position

Press `L`, then `e`, and type `lat,lon`. The position is stored in
`geolocation.manual_location` and used for the session (`x` in the Location
view returns to the configured provider). To always use it, set
`provider = "manual"`.

### Address of your position

While the position is precise (±200 m or better and not IP-based; a manual
position counts as precise), AtlasTerm looks up its address with the map
service in use, as for a selected point, and shows it in the Location view
and under "Your position" in the information view. `y` in the Location view
copies it. The lookup is repeated after a move of more than 50 m, at most
every 20 seconds, and after a failure. Set `lookup_address = false` (or
Settings › *My address*) to never send your position to the map service for
this.

## gpsd

[gpsd](https://gpsd.io) manages GNSS receivers and shares their data. It is
the most robust way to use a USB or serial GPS on Linux, and also runs on
macOS (`brew install gpsd`) and BSDs.

```sh
# Debian/Ubuntu
sudo apt install gpsd gpsd-clients
# Point gpsd at the receiver (Debian: edit /etc/default/gpsd)
DEVICES="/dev/ttyACM0"
GPSD_OPTIONS="-n"
sudo systemctl restart gpsd
# Check that fixes arrive
cgps        # or: gpspipe -w | head
```

AtlasTerm connects to `127.0.0.1:2947` (configurable), enables JSON
watching, reads TPV (position, speed, track, errors) and SKY (satellites,
HDOP) reports and reconnects automatically (2 s, doubling up to 30 s) when
gpsd restarts. The accuracy is gpsd's `eph` (or `epx`/`epy`), a 95 %
estimate. The Location view reports "gpsd is running but has no GPS device"
when gpsd has no receiver.

## NMEA 0183 serial receivers

For a receiver used without gpsd:

```toml
[geolocation]
provider = "nmea"            # or keep "auto": used when gpsd is not running
nmea_device = "/dev/ttyACM0" # Linux: ttyACM*/ttyUSB*; macOS: /dev/cu.*; Windows: COM3
nmea_baud = 9600             # check the receiver's documentation (4800, 9600, 38400…)
```

- Linux: your user must be able to open the device, usually by joining the
  `dialout` group (`sudo usermod -aG dialout $USER`, then log in again).
- macOS: use the `/dev/cu.*` device (not `/dev/tty.*`).
- Windows: use the COM port shown in Device Manager.

Supported sentences, from any talker (GP, GN, GL, GA, GB, BD…): GGA (fix,
altitude, satellites, HDOP), RMC (position, speed, course), GLL (position),
GSA (2D/3D, HDOP), VTG (speed, course) and GST (error statistics, used for
accuracy when present). Every sentence must have a valid checksum; corrupted
ones are dropped, and many in a row are reported (usually a wrong baud
rate). The port is reopened automatically if the receiver is unplugged.

To try it without hardware on Linux, create a virtual serial pair and feed it
recorded sentences:

```sh
socat -d -d pty,raw,echo=0,link=/tmp/gps-in pty,raw,echo=0,link=/tmp/gps-out &
atlasterm --provider nmea   # with nmea_device = "/tmp/gps-out"
cat recorded.nmea > /tmp/gps-in
```

## GeoClue (Linux)

GeoClue is the location service of Linux desktops. AtlasTerm talks to it
over the D-Bus system bus with the desktop id `atlasterm` and requests the
"exact" accuracy level.

**Desktop sessions** (GNOME, KDE Plasma, Phosh): the desktop's location
agent asks you the first time whether AtlasTerm may use your location, and
the desktop's privacy settings apply (for example GNOME Settings › Privacy ›
Location Services). Installing the `.deb`/`.rpm` package also installs
`atlasterm.desktop`, which gives the dialog a proper name and reason.

**Without a desktop** (servers, tiling window managers, SSH sessions),
GeoClue does not answer applications until a location agent is running for
your user. Either:

- start GeoClue's demo agent in your session:
  `/usr/libexec/geoclue-2.0/demos/agent &`, and
- authorize AtlasTerm in `/etc/geoclue/geoclue.conf` (or a file in
  `/etc/geoclue/conf.d/` with GeoClue 2.7+) with the section from
  `packaging/linux/geoclue-atlasterm.conf`:

  ```ini
  [atlasterm]
  allowed=true
  system=false
  users=
  ```

  then `sudo systemctl restart geoclue`.

Or use gpsd/NMEA, which need neither. While GeoClue waits for an agent the
Location view says so; in `auto` mode the IP fallback starts after 20
seconds. "Permission denied" means the agent or configuration refused
access; "not installed or not running" means the service is missing
(`sudo apt install geoclue-2.0`).

## macOS: Core Location

macOS asks for location permission only for applications; a program running
inside a terminal is refused without a dialog. AtlasTerm therefore installs
a small helper application, `AtlasTerm.app`, in its data directory
(`~/.local/share/atlasterm/`, or `$XDG_DATA_HOME/atlasterm/`): a copy of the
`atlasterm` executable with an `Info.plist` (bundle id
`io.github.cycl0o0.atlasterm`, holding the usage description macOS shows),
signed ad hoc with `codesign`. AtlasTerm starts it with `open` and receives
its positions over a Unix socket in a private temporary directory; the helper
proves it is the one AtlasTerm started with a random token. It has no Dock
icon, uses Core Location through the `objc2-core-location` bindings, and
quits when AtlasTerm closes the connection. The helper is updated (copied
and signed again) when the `atlasterm` executable changes.

The first time, the helper comes to the front and macOS asks whether
"AtlasTerm" may use your location; the Location view says "answer the macOS
dialog…" meanwhile. Once allowed, the helper starts in the background at
each launch. The choice can be changed in System Settings › Privacy &
Security › Location Services, where the helper is listed as AtlasTerm; after
allowing it there, press `u` in the Location view to retry. If Location
Services are turned off for the whole system, the Location view says so.

Without a GNSS receiver, Core Location positions a Mac with Wi-Fi. For GNSS
fixes, use a receiver through gpsd (`brew install gpsd`) or NMEA
(`/dev/cu.*`).

## Windows: Windows Location

AtlasTerm uses the `Windows.Devices.Geolocation` API, polling every five
seconds with high accuracy requested. Enable:

- Settings › Privacy & security › Location › **Location services**, and
- **Let desktop apps access your location** on the same page.

If either is off, the Location view reports "permission denied" with these
instructions. The position source reported by Windows (satellite, Wi-Fi,
cellular, IP) is shown as is.

## Android: Termux:API

In [Termux](https://termux.dev), the position comes from Android through
the Termux:API add-on. Install both parts:

- the **Termux:API app**, from the same source as Termux (F-Droid or GitHub;
  apps from different sources cannot talk to each other), and
- the **`termux-api` package**: `pkg install termux-api`.

Then allow Termux:API to use the location: Android asks the first time
(the Location view says "allow Termux:API to use the location on the phone"
meanwhile). Recent Termux:API versions also require background location on
Android 11 and later; AtlasTerm then explains how to set it: Android Settings
› Apps › Termux:API › Permissions › Location › **Allow all the time**, then
`u` in the Location view.

AtlasTerm first asks for the last known position (shown if it is less than
two minutes old), then repeats one-shot requests: satellite (GPS) fixes as
often as every two seconds, and network fixes (Wi-Fi and cell towers) every
ten seconds while there is no satellite fix from the last fifteen seconds.
Indoors there may be no satellite fix at all; network fixes usually come
within seconds. Continuous updates (`termux-location -r updates`) are not
used: in testing with Termux:API 0.53 they delivered their first fix only
after about a minute.

"termux-location not found" means the `termux-api` package is missing;
"Termux:API does not answer" means the Termux:API app is missing or cannot
start (a `termux-location` command then waits forever).

## IP positioning

With `provider = "ip"`, or as the `auto` fallback, AtlasTerm asks
[BeaconDB](https://beacondb.net) (an open, Ichnaea-compatible service) for the
position of your public IP address. Only `{"considerIp": true}` is sent; no
Wi-Fi or cell data. The answer is refreshed every 30 minutes, reports its
uncertainty (typically ±25 km) and is always labelled approximate. Any
Ichnaea-compatible service can be used with `ip_endpoint`. Disable it with
`ip_fallback = false`.

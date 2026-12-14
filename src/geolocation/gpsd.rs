// SPDX-License-Identifier: AGPL-3.0-only
//! Client for the gpsd daemon's JSON protocol (default port 2947).

use crate::geolocation::{Fix, FixQuality, LocationEvent, PositionSource, ProviderKind, ProviderStatus, Sink};
use crate::utils::LatLon;
use serde::Deserialize;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const WATCH: &[u8] = b"?WATCH={\"enable\":true,\"json\":true};\n";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// gpsd lines are short; anything longer is not gpsd.
const MAX_LINE: usize = 64 * 1024;

/// A gpsd report, by `class`.
#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    Version { release: String },
    Devices { count: usize },
    Tpv(Tpv),
    Sky { used: Option<u32>, visible: Option<u32>, hdop: Option<f64> },
    Error(String),
    Other,
}

/// Time-position-velocity report.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Tpv {
    #[serde(default)]
    pub mode: u8,
    pub status: Option<u8>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    #[serde(rename = "altHAE")]
    pub alt_hae: Option<f64>,
    #[serde(rename = "altMSL")]
    pub alt_msl: Option<f64>,
    pub alt: Option<f64>,
    pub eph: Option<f64>,
    pub epx: Option<f64>,
    pub epy: Option<f64>,
    pub speed: Option<f64>,
    pub track: Option<f64>,
    pub device: Option<String>,
}

#[derive(Deserialize)]
struct Envelope {
    class: String,
    release: Option<String>,
    devices: Option<Vec<serde_json::Value>>,
    #[serde(rename = "uSat")]
    used: Option<u32>,
    #[serde(rename = "nSat")]
    visible: Option<u32>,
    hdop: Option<f64>,
    satellites: Option<Vec<Satellite>>,
    message: Option<String>,
}

#[derive(Deserialize)]
struct Satellite {
    #[serde(default)]
    used: bool,
}

/// Parses one line of gpsd output.
pub fn parse_line(line: &str) -> Result<Report, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(line)?;
    let envelope: Envelope = serde_json::from_value(value.clone())?;
    Ok(match envelope.class.as_str() {
        "VERSION" => Report::Version { release: envelope.release.unwrap_or_default() },
        "DEVICES" => Report::Devices { count: envelope.devices.map_or(0, |d| d.len()) },
        "TPV" => Report::Tpv(serde_json::from_value(value)?),
        "SKY" => {
            let counted = envelope.satellites.as_ref().map(|s| s.iter().filter(|x| x.used).count() as u32);
            Report::Sky {
                used: envelope.used.or(counted),
                visible: envelope.visible.or(envelope.satellites.as_ref().map(|s| s.len() as u32)),
                hdop: envelope.hdop,
            }
        }
        "ERROR" => Report::Error(envelope.message.unwrap_or_else(|| "unknown error".into())),
        _ => Report::Other,
    })
}

/// Satellite information carried over to the next fixes.
#[derive(Debug, Default)]
struct SkyState {
    used: Option<u32>,
    hdop: Option<f64>,
}

impl Tpv {
    /// A fix, when gpsd reports a 2D or 3D position.
    fn to_fix(&self, sky: &SkyState) -> Option<Fix> {
        if self.mode < 2 {
            return None;
        }
        let position = LatLon::new(self.lat?, self.lon?).ok()?;
        let accuracy = self.eph.or_else(|| match (self.epx, self.epy) {
            (Some(x), Some(y)) => Some(x.hypot(y)),
            _ => None,
        });
        let quality = match (self.status, self.mode) {
            (Some(2), _) => FixQuality::Dgps,
            (Some(3 | 4), _) => FixQuality::Rtk,
            (_, 3) => FixQuality::Fix3d,
            _ => FixQuality::Fix2d,
        };
        Some(Fix {
            position,
            accuracy_m: accuracy,
            accuracy_estimated: false,
            altitude_m: if self.mode == 3 { self.alt_msl.or(self.alt).or(self.alt_hae) } else { None },
            speed_mps: self.speed,
            course_deg: self.track,
            source: PositionSource::Satellite,
            provider: ProviderKind::Gpsd,
            quality: Some(quality),
            satellites: sky.used,
            hdop: sky.hdop,
            timestamp: jiff::Timestamp::now(),
            detail: self.device.as_deref().map(crate::utils::plain_text).filter(|d| !d.is_empty()),
        })
    }
}

/// Checks whether gpsd accepts connections.
pub async fn probe(host: &str, port: u16) -> bool {
    matches!(tokio::time::timeout(Duration::from_secs(1), TcpStream::connect((host, port))).await, Ok(Ok(_)))
}

/// Streams fixes from gpsd, reconnecting forever. Returns only if
/// `give_up_if_unreachable` is set and the first connection fails.
pub async fn run(host: String, port: u16, sink: Sink, give_up_if_unreachable: bool) -> Result<(), String> {
    let status = |s: ProviderStatus| sink(LocationEvent::Status { provider: ProviderKind::Gpsd, status: s });
    let address = format!("{host}:{port}");
    let mut delay = Duration::from_secs(2);
    let mut ever_connected = false;
    loop {
        status(ProviderStatus::Connecting(address.clone()));
        let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), port))).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                let message = format!("cannot connect to gpsd at {address}: {e}");
                if give_up_if_unreachable && !ever_connected {
                    return Err(message);
                }
                status(ProviderStatus::Failed(message));
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(30));
                continue;
            }
            Err(_) => {
                let message = format!("timed out connecting to gpsd at {address}");
                if give_up_if_unreachable && !ever_connected {
                    return Err(message);
                }
                status(ProviderStatus::Failed(message));
                tokio::time::sleep(delay).await;
                continue;
            }
        };
        ever_connected = true;
        delay = Duration::from_secs(2);
        let reason = session(stream, &sink).await;
        status(ProviderStatus::Failed(format!("gpsd connection lost: {reason}")));
        tokio::time::sleep(delay).await;
    }
}

/// One connection; returns why it ended.
async fn session(mut stream: TcpStream, sink: &Sink) -> String {
    let status = |s: ProviderStatus| sink(LocationEvent::Status { provider: ProviderKind::Gpsd, status: s });
    if let Err(e) = stream.write_all(WATCH).await {
        return e.to_string();
    }
    status(ProviderStatus::WaitingForFix);
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut sky = SkyState::default();
    loop {
        line.clear();
        // gpsd sends at least a TPV per second while a device is active; a
        // long silence means the device or daemon is gone.
        let read = tokio::time::timeout(Duration::from_secs(30), reader.read_line(&mut line)).await;
        match read {
            Err(_) => status(ProviderStatus::Failed("no reports from gpsd for 30 s".into())),
            Ok(Err(e)) => return e.to_string(),
            Ok(Ok(0)) => return "closed by gpsd".into(),
            Ok(Ok(n)) if n > MAX_LINE => return "unexpected data (not gpsd?)".into(),
            Ok(Ok(_)) => match parse_line(line.trim()) {
                Ok(Report::Tpv(tpv)) => {
                    if let Some(fix) = tpv.to_fix(&sky) {
                        sink(LocationEvent::Fix(fix));
                    } else if tpv.mode <= 1 {
                        status(ProviderStatus::WaitingForFix);
                    }
                }
                Ok(Report::Sky { used, hdop, .. }) => {
                    sky.used = used.or(sky.used);
                    sky.hdop = hdop.or(sky.hdop);
                }
                Ok(Report::Devices { count: 0 }) => {
                    status(ProviderStatus::Failed("gpsd is running but has no GPS device".into()));
                }
                Ok(Report::Version { release }) => {
                    tracing::info!(target: "atlasterm::gpsd", %release, "connected to gpsd");
                }
                Ok(Report::Error(message)) => status(ProviderStatus::Failed(format!("gpsd: {message}"))),
                Ok(_) => {}
                Err(e) => tracing::debug!(target: "atlasterm::gpsd", error = %e, "unparsable line"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    const TPV: &str = r#"{"class":"TPV","device":"/dev/ttyUSB0","status":1,"mode":3,"time":"2026-12-13T08:00:00.000Z","ept":0.005,"lat":44.837800,"lon":-0.579200,"altHAE":67.2,"altMSL":17.6,"eph":6.3,"epx":4.1,"epy":4.9,"track":91.2,"speed":1.4}"#;

    #[test]
    fn parses_reports() {
        assert_eq!(
            parse_line(r#"{"class":"VERSION","release":"3.25","rev":"3.25","proto_major":3,"proto_minor":15}"#)
                .unwrap(),
            Report::Version { release: "3.25".into() }
        );
        assert_eq!(parse_line(r#"{"class":"DEVICES","devices":[]}"#).unwrap(), Report::Devices { count: 0 });
        let Report::Tpv(tpv) = parse_line(TPV).unwrap() else { panic!() };
        let fix = tpv.to_fix(&SkyState { used: Some(9), hdop: Some(0.8) }).unwrap();
        assert_eq!(fix.position, LatLon { lat: 44.8378, lon: -0.5792 });
        assert_eq!(fix.accuracy_m, Some(6.3));
        assert_eq!(fix.altitude_m, Some(17.6));
        assert_eq!(fix.quality, Some(FixQuality::Fix3d));
        assert_eq!(fix.satellites, Some(9));
        assert_eq!(fix.detail.as_deref(), Some("/dev/ttyUSB0"));
        let sky =
            parse_line(r#"{"class":"SKY","hdop":1.1,"satellites":[{"PRN":1,"used":true},{"PRN":2,"used":false}]}"#)
                .unwrap();
        assert_eq!(sky, Report::Sky { used: Some(1), visible: Some(2), hdop: Some(1.1) });
        assert_eq!(parse_line(r#"{"class":"ERROR","message":"bad"}"#).unwrap(), Report::Error("bad".into()));
        assert!(parse_line("not json").is_err());
    }

    #[test]
    fn no_fix_and_fallback_accuracy() {
        let Report::Tpv(tpv) = parse_line(r#"{"class":"TPV","mode":1}"#).unwrap() else { panic!() };
        assert!(tpv.to_fix(&SkyState::default()).is_none());
        let Report::Tpv(tpv) =
            parse_line(r#"{"class":"TPV","mode":2,"lat":1.0,"lon":2.0,"epx":3.0,"epy":4.0,"alt":9.0}"#).unwrap()
        else {
            panic!()
        };
        let fix = tpv.to_fix(&SkyState::default()).unwrap();
        assert_eq!(fix.accuracy_m, Some(5.0));
        assert_eq!(fix.altitude_m, None, "no altitude in a 2D fix");
        assert_eq!(fix.quality, Some(FixQuality::Fix2d));
        let Report::Tpv(tpv) = parse_line(r#"{"class":"TPV","mode":3,"lat":95.0,"lon":2.0}"#).unwrap() else {
            panic!()
        };
        assert!(tpv.to_fix(&SkyState::default()).is_none(), "invalid latitude");
    }

    #[tokio::test]
    async fn talks_to_a_gpsd_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 64];
            let n = socket.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"?WATCH="));
            let script = format!(
                "{{\"class\":\"VERSION\",\"release\":\"3.25\"}}\n{{\"class\":\"SKY\",\"uSat\":7,\"nSat\":12,\"hdop\":0.9}}\n{TPV}\n"
            );
            socket.write_all(script.as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink_events = events.clone();
        let sink: Sink = Arc::new(move |e| sink_events.lock().unwrap().push(e));
        let task = tokio::spawn(run("127.0.0.1".into(), port, sink, true));
        let fix = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(fix) = events.lock().unwrap().iter().find_map(|e| match e {
                    LocationEvent::Fix(f) => Some(f.clone()),
                    _ => None,
                }) {
                    return fix;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        task.abort();
        assert_eq!(fix.provider, ProviderKind::Gpsd);
        assert_eq!(fix.satellites, Some(7));
        assert_eq!(fix.hdop, Some(0.9));
    }

    #[tokio::test]
    async fn unreachable_daemon_is_reported() {
        // A port that refuses connections: a reserved one, which no server
        // of a test running at the same time is ever given. (A port taken
        // and freed can be: the provider would then reconnect to that
        // server forever.)
        let port = 1;
        let sink: Sink = Arc::new(|_| {});
        let attempt = tokio::time::timeout(Duration::from_secs(20), run("127.0.0.1".into(), port, sink, true));
        let err = attempt.await.expect("gives up instead of trying again").unwrap_err();
        assert!(err.contains("cannot connect"), "{err}");
        assert!(!probe("127.0.0.1", port).await);
    }
}

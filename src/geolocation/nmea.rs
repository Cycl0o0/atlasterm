// SPDX-License-Identifier: AGPL-3.0-only
//! NMEA 0183 receivers on a serial port.
//!
//! Supported sentences (any talker: GP, GN, GL, GA, GB, BD, …): GGA (fix,
//! altitude, satellites, HDOP), RMC (position, speed, course), GLL
//! (position), GSA (2D/3D fix, DOP), VTG (speed, course) and GST (position
//! error statistics). Every sentence must carry a valid checksum.

use crate::geolocation::{Fix, FixQuality, LocationEvent, PositionSource, ProviderKind, ProviderStatus, Sink};
use crate::utils::LatLon;
use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Typical GNSS user equivalent range error used to turn HDOP into a rough
/// accuracy when the receiver does not report error estimates (GST).
const UERE_M: f64 = 5.0;
const KNOT_MPS: f64 = 0.514_444;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum NmeaError {
    #[error("not an NMEA sentence")]
    NotNmea,
    #[error("missing checksum")]
    MissingChecksum,
    #[error("checksum mismatch (expected {expected:02X}, computed {computed:02X})")]
    Checksum { expected: u8, computed: u8 },
    #[error("unsupported sentence {0}")]
    Unsupported(String),
    #[error("malformed {0} sentence")]
    Malformed(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Sentence {
    Gga { position: Option<LatLon>, quality: u8, satellites: Option<u32>, hdop: Option<f64>, altitude_m: Option<f64> },
    Rmc { valid: bool, position: Option<LatLon>, speed_mps: Option<f64>, course_deg: Option<f64> },
    Gll { valid: bool, position: Option<LatLon> },
    Gsa { fix_type: u8, hdop: Option<f64> },
    Vtg { course_deg: Option<f64>, speed_mps: Option<f64> },
    Gst { lat_sigma_m: Option<f64>, lon_sigma_m: Option<f64> },
}

/// Validates and parses one sentence.
pub fn parse(line: &str) -> Result<Sentence, NmeaError> {
    let line = line.trim();
    let body = line.strip_prefix('$').ok_or(NmeaError::NotNmea)?;
    let (data, checksum) = body.rsplit_once('*').ok_or(NmeaError::MissingChecksum)?;
    let expected = u8::from_str_radix(checksum.get(..2).ok_or(NmeaError::MissingChecksum)?, 16)
        .map_err(|_| NmeaError::MissingChecksum)?;
    let computed = data.bytes().fold(0u8, |acc, b| acc ^ b);
    if expected != computed {
        return Err(NmeaError::Checksum { expected, computed });
    }
    let fields: Vec<&str> = data.split(',').collect();
    let address = fields[0];
    if address.len() < 5 || !address.is_ascii() {
        return Err(NmeaError::NotNmea);
    }
    let kind = &address[address.len() - 3..];
    let f = |i: usize| fields.get(i).copied().unwrap_or("");
    let num = |i: usize| -> Option<f64> { f(i).parse::<f64>().ok().filter(|v| v.is_finite()) };
    match kind {
        "GGA" => {
            if fields.len() < 10 {
                return Err(NmeaError::Malformed("GGA"));
            }
            Ok(Sentence::Gga {
                position: position(f(2), f(3), f(4), f(5)),
                quality: f(6).parse().unwrap_or(0),
                satellites: f(7).parse().ok(),
                hdop: num(8),
                altitude_m: num(9),
            })
        }
        "RMC" => {
            if fields.len() < 9 {
                return Err(NmeaError::Malformed("RMC"));
            }
            Ok(Sentence::Rmc {
                valid: f(2) == "A",
                position: position(f(3), f(4), f(5), f(6)),
                speed_mps: num(7).map(|k| k * KNOT_MPS),
                course_deg: num(8),
            })
        }
        "GLL" => {
            if fields.len() < 7 {
                return Err(NmeaError::Malformed("GLL"));
            }
            Ok(Sentence::Gll { valid: f(6) == "A", position: position(f(1), f(2), f(3), f(4)) })
        }
        "GSA" => {
            if fields.len() < 17 {
                return Err(NmeaError::Malformed("GSA"));
            }
            Ok(Sentence::Gsa { fix_type: f(2).parse().unwrap_or(1), hdop: num(16) })
        }
        "VTG" => {
            if fields.len() < 8 {
                return Err(NmeaError::Malformed("VTG"));
            }
            Ok(Sentence::Vtg { course_deg: num(1), speed_mps: num(7).map(|kmh| kmh / 3.6) })
        }
        "GST" => {
            if fields.len() < 8 {
                return Err(NmeaError::Malformed("GST"));
            }
            Ok(Sentence::Gst { lat_sigma_m: num(6), lon_sigma_m: num(7) })
        }
        other => Err(NmeaError::Unsupported(other.to_owned())),
    }
}

/// `ddmm.mmmm,N,dddmm.mmmm,E` to decimal degrees; `None` when empty or out
/// of range.
fn position(lat: &str, ns: &str, lon: &str, ew: &str) -> Option<LatLon> {
    let lat = degrees(lat, 2)?
        * match ns {
            "N" => 1.0,
            "S" => -1.0,
            _ => return None,
        };
    let lon = degrees(lon, 3)?
        * match ew {
            "E" => 1.0,
            "W" => -1.0,
            _ => return None,
        };
    LatLon::new(lat, lon).ok()
}

fn degrees(value: &str, degree_digits: usize) -> Option<f64> {
    if value.len() < degree_digits + 2 || !value.is_char_boundary(degree_digits) {
        return None;
    }
    let deg: f64 = value[..degree_digits].parse().ok()?;
    let min: f64 = value[degree_digits..].parse().ok()?;
    (0.0..60.0).contains(&min).then_some(deg + min / 60.0)
}

/// Combines sentences of one receiver into fixes.
#[derive(Debug, Default)]
pub struct Assembler {
    satellites: Option<u32>,
    hdop: Option<f64>,
    fix_type: Option<u8>,
    speed_mps: Option<f64>,
    course_deg: Option<f64>,
    sigma: Option<f64>,
    last_gga: Option<Instant>,
}

impl Assembler {
    /// Feeds a sentence; returns a fix when one is complete. Fixes come from
    /// GGA, or from RMC/GLL for receivers that do not send GGA.
    pub fn push(&mut self, sentence: Sentence, now: Instant) -> Option<Fix> {
        match sentence {
            Sentence::Gga { position, quality, satellites, hdop, altitude_m } => {
                self.last_gga = Some(now);
                self.satellites = satellites.or(self.satellites);
                self.hdop = hdop.or(self.hdop);
                if quality == 0 {
                    return None;
                }
                let quality = match quality {
                    2 => FixQuality::Dgps,
                    4 | 5 => FixQuality::Rtk,
                    6 => FixQuality::Estimated,
                    _ => match self.fix_type {
                        Some(2) => FixQuality::Fix2d,
                        _ if altitude_m.is_some() => FixQuality::Fix3d,
                        _ => FixQuality::Fix2d,
                    },
                };
                Some(self.fix(position?, altitude_m, quality))
            }
            Sentence::Rmc { valid, position, speed_mps, course_deg } => {
                self.speed_mps = speed_mps;
                self.course_deg = course_deg;
                (valid && !self.gga_recent(now)).then(|| self.fix_without_gga(position)).flatten()
            }
            Sentence::Gll { valid, position } => {
                (valid && !self.gga_recent(now)).then(|| self.fix_without_gga(position)).flatten()
            }
            Sentence::Gsa { fix_type, hdop } => {
                self.fix_type = Some(fix_type);
                self.hdop = hdop.or(self.hdop);
                None
            }
            Sentence::Vtg { course_deg, speed_mps } => {
                self.course_deg = course_deg.or(self.course_deg);
                self.speed_mps = speed_mps.or(self.speed_mps);
                None
            }
            Sentence::Gst { lat_sigma_m, lon_sigma_m } => {
                self.sigma = match (lat_sigma_m, lon_sigma_m) {
                    (Some(a), Some(b)) => Some(a.hypot(b)),
                    _ => None,
                };
                None
            }
        }
    }

    fn gga_recent(&self, now: Instant) -> bool {
        self.last_gga.is_some_and(|t| now.duration_since(t) < Duration::from_secs(3))
    }

    fn fix_without_gga(&self, position: Option<LatLon>) -> Option<Fix> {
        let quality = if self.fix_type == Some(3) { FixQuality::Fix3d } else { FixQuality::Fix2d };
        Some(self.fix(position?, None, quality))
    }

    fn fix(&self, position: LatLon, altitude_m: Option<f64>, quality: FixQuality) -> Fix {
        let (accuracy_m, accuracy_estimated) = match (self.sigma, self.hdop) {
            (Some(s), _) => (Some(s), false),
            (None, Some(h)) => (Some(h * UERE_M), true),
            _ => (None, false),
        };
        Fix {
            position,
            accuracy_m,
            accuracy_estimated,
            altitude_m,
            speed_mps: self.speed_mps,
            course_deg: self.course_deg,
            source: PositionSource::Satellite,
            provider: ProviderKind::Nmea,
            quality: Some(quality),
            satellites: self.satellites,
            hdop: self.hdop,
            timestamp: jiff::Timestamp::now(),
            detail: None,
        }
    }
}

/// Reads a serial receiver until `stop` is set, reopening the port after
/// errors. Blocking: run on its own thread.
pub fn run_serial(device: String, baud: u32, sink: Sink, stop: Arc<AtomicBool>) {
    let status = |s: ProviderStatus| sink(LocationEvent::Status { provider: ProviderKind::Nmea, status: s });
    let mut delay = Duration::from_secs(2);
    while !stop.load(Ordering::Relaxed) {
        status(ProviderStatus::Connecting(format!("{device} at {baud} baud")));
        let port = serialport::new(&device, baud).timeout(Duration::from_millis(500)).open();
        let port = match port {
            Ok(p) => p,
            Err(e) => {
                status(ProviderStatus::Failed(format!("cannot open {device}: {e}")));
                sleep_unless_stopped(delay, &stop);
                delay = (delay * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        delay = Duration::from_secs(2);
        status(ProviderStatus::WaitingForFix);
        let mut reader = BufReader::new(port);
        let mut assembler = Assembler::default();
        let mut line = Vec::new();
        let mut last_data = Instant::now();
        let mut bad = 0u32;
        let mut warned_silence = false;
        while !stop.load(Ordering::Relaxed) {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) => {
                    status(ProviderStatus::Failed(format!("{device} was closed")));
                    break;
                }
                Ok(_) => {
                    last_data = Instant::now();
                    warned_silence = false;
                    let text = String::from_utf8_lossy(&line);
                    match parse(&text) {
                        Ok(sentence) => {
                            bad = 0;
                            if let Some(fix) = assembler.push(sentence, Instant::now()) {
                                sink(LocationEvent::Fix(fix));
                            }
                        }
                        Err(NmeaError::Unsupported(_)) => {}
                        Err(e) => {
                            bad += 1;
                            tracing::debug!(target: "atlasterm::nmea", error = %e, "rejected sentence");
                            if bad == 20 {
                                status(ProviderStatus::Failed(format!(
                                    "{device} sends invalid NMEA data ({e}); check the baud rate"
                                )));
                            }
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    if !warned_silence && last_data.elapsed() > Duration::from_secs(10) {
                        warned_silence = true;
                        status(ProviderStatus::Failed(format!("no data from {device} for 10 s")));
                    }
                }
                Err(e) => {
                    status(ProviderStatus::Failed(format!("read error on {device}: {e}")));
                    break;
                }
            }
        }
        sleep_unless_stopped(delay, &stop);
    }
}

fn sleep_unless_stopped(total: Duration, stop: &AtomicBool) {
    let step = Duration::from_millis(200);
    let mut slept = Duration::ZERO;
    while slept < total && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(step);
        slept += step;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Appends a correct checksum to a sentence body.
    fn with_checksum(body: &str) -> String {
        let cs = body.bytes().fold(0u8, |a, b| a ^ b);
        format!("${body}*{cs:02X}")
    }

    #[test]
    fn parses_reference_gga() {
        // Example from the NMEA reference (checksum 47).
        let s = parse("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47").unwrap();
        let Sentence::Gga { position, quality, satellites, hdop, altitude_m } = s else { panic!() };
        let p = position.unwrap();
        assert!((p.lat - 48.1173).abs() < 1e-4 && (p.lon - 11.516_666).abs() < 1e-4);
        assert_eq!((quality, satellites, hdop, altitude_m), (1, Some(8), Some(0.9), Some(545.4)));
    }

    #[test]
    fn parses_reference_rmc() {
        let s = parse("$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A").unwrap();
        let Sentence::Rmc { valid, position, speed_mps, course_deg } = s else { panic!() };
        assert!(valid);
        assert!(position.is_some());
        assert!((speed_mps.unwrap() - 22.4 * KNOT_MPS).abs() < 1e-9);
        assert_eq!(course_deg, Some(84.4));
    }

    #[test]
    fn validates_checksums() {
        assert_eq!(
            parse("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*48"),
            Err(NmeaError::Checksum { expected: 0x48, computed: 0x47 })
        );
        assert_eq!(parse("$GPGGA,123519,4807.038,N"), Err(NmeaError::MissingChecksum));
        assert_eq!(parse("GPGGA,1*00"), Err(NmeaError::NotNmea));
        assert_eq!(parse("$GPGGA*ZZ"), Err(NmeaError::MissingChecksum));
    }

    #[test]
    fn handles_other_talkers_and_sentences() {
        let gll = parse(&with_checksum("GNGLL,4450.268,N,00034.752,W,101010.00,A,A")).unwrap();
        let Sentence::Gll { valid: true, position: Some(p) } = gll else { panic!("{gll:?}") };
        assert!((p.lat - 44.837_8).abs() < 1e-4 && (p.lon + 0.579_2).abs() < 1e-4);
        let gsa = parse(&with_checksum("GPGSA,A,3,04,05,,09,12,,,24,,,,,2.5,1.3,2.1")).unwrap();
        assert_eq!(gsa, Sentence::Gsa { fix_type: 3, hdop: Some(1.3) });
        let vtg = parse(&with_checksum("GPVTG,054.7,T,034.4,M,005.5,N,010.2,K")).unwrap();
        let Sentence::Vtg { course_deg: Some(c), speed_mps: Some(v) } = vtg else { panic!() };
        assert_eq!(c, 54.7);
        assert!((v - 10.2 / 3.6).abs() < 1e-9);
        let gst = parse(&with_checksum("GPGST,172814.0,0.006,0.023,0.020,273.6,0.3,0.4,0.9")).unwrap();
        assert_eq!(gst, Sentence::Gst { lat_sigma_m: Some(0.3), lon_sigma_m: Some(0.4) });
        assert_eq!(parse(&with_checksum("GPGSV,1,1,00")), Err(NmeaError::Unsupported("GSV".into())));
    }

    #[test]
    fn missing_or_invalid_coordinates() {
        let empty = parse(&with_checksum("GPGGA,123519,,,,,0,00,,,M,,M,,")).unwrap();
        assert!(matches!(empty, Sentence::Gga { position: None, quality: 0, .. }));
        let bad_minutes = parse(&with_checksum("GPGGA,1,4875.000,N,01131.000,E,1,08,0.9,5,M,4,M,,")).unwrap();
        assert!(matches!(bad_minutes, Sentence::Gga { position: None, .. }));
        let bad_hemisphere = parse(&with_checksum("GPGLL,4807.038,X,01131.000,E,1,A")).unwrap();
        assert!(matches!(bad_hemisphere, Sentence::Gll { position: None, .. }));
        assert_eq!(parse(&with_checksum("GPRMC,1,A")), Err(NmeaError::Malformed("RMC")));
    }

    #[test]
    fn assembles_fixes() {
        let mut a = Assembler::default();
        let t0 = Instant::now();
        let gst = parse(&with_checksum("GPGST,1,0.0,0,0,0,3.0,4.0,1")).unwrap();
        assert!(a.push(gst, t0).is_none());
        let rmc = parse("$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A").unwrap();
        // RMC alone yields a fix (no GGA seen yet).
        let fix = a.push(rmc.clone(), t0).unwrap();
        assert_eq!(fix.accuracy_m, Some(5.0));
        assert!(!fix.accuracy_estimated);
        let gga = parse("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47").unwrap();
        let fix = a.push(gga, t0).unwrap();
        assert_eq!(fix.quality, Some(FixQuality::Fix3d));
        assert_eq!(fix.satellites, Some(8));
        assert_eq!(fix.altitude_m, Some(545.4));
        assert_eq!(fix.course_deg, Some(84.4));
        assert_eq!(fix.source, PositionSource::Satellite);
        // With GGA flowing, RMC no longer produces duplicate fixes.
        assert!(a.push(rmc, t0 + Duration::from_secs(1)).is_none());
        // Without GST the accuracy is estimated from HDOP.
        let mut b = Assembler::default();
        let gga = parse("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47").unwrap();
        let fix = b.push(gga, t0).unwrap();
        assert_eq!(fix.accuracy_m, Some(0.9 * UERE_M));
        assert!(fix.accuracy_estimated);
        let invalid = parse(&with_checksum("GPRMC,1,V,4807.038,N,01131.000,E,0,0,230394,,")).unwrap();
        assert!(Assembler::default().push(invalid, t0).is_none());
    }
}

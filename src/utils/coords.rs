// SPDX-License-Identifier: AGPL-3.0-only
//! Geographic coordinates (WGS 84): validation, parsing and formatting.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// A WGS 84 position in decimal degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoordError {
    #[error("expected \"latitude,longitude\" in decimal degrees, for example 44.8378,-0.5792")]
    Format,
    #[error("latitude {0} is outside the valid range -90..=90")]
    Latitude(String),
    #[error("longitude {0} is outside the valid range -180..=180")]
    Longitude(String),
}

impl LatLon {
    /// Creates a validated coordinate.
    pub fn new(lat: f64, lon: f64) -> Result<Self, CoordError> {
        if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
            return Err(CoordError::Latitude(lat.to_string()));
        }
        if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
            return Err(CoordError::Longitude(lon.to_string()));
        }
        Ok(Self { lat, lon })
    }

    /// Returns the same position with the longitude wrapped into `[-180, 180)`.
    pub fn wrapped(self) -> Self {
        let lon = (self.lon + 180.0).rem_euclid(360.0) - 180.0;
        Self { lat: self.lat, lon }
    }

    /// `44.83780, -0.57920`: the form accepted by [`FromStr`], handy for copying.
    pub fn to_decimal_string(self) -> String {
        format!("{:.6}, {:.6}", self.lat, self.lon)
    }

    /// `44.83780°N 0.57920°W`
    pub fn to_hemisphere_string(self) -> String {
        let ns = if self.lat >= 0.0 { 'N' } else { 'S' };
        let ew = if self.lon >= 0.0 { 'E' } else { 'W' };
        format!("{:.5}°{ns} {:.5}°{ew}", self.lat.abs(), self.lon.abs())
    }

    /// `44°50'16.1"N 0°34'45.1"W`
    pub fn to_dms_string(self) -> String {
        let ns = if self.lat >= 0.0 { 'N' } else { 'S' };
        let ew = if self.lon >= 0.0 { 'E' } else { 'W' };
        format!("{}{ns} {}{ew}", dms(self.lat.abs()), dms(self.lon.abs()))
    }
}

fn dms(value: f64) -> String {
    // Work in tenths of arc-seconds so rounding never yields 60".
    let tenths = (value * 36_000.0).round() as u64;
    let degrees = tenths / 36_000;
    let minutes = (tenths % 36_000) / 600;
    let seconds = (tenths % 600) as f64 / 10.0;
    format!("{degrees}°{minutes:02}'{seconds:04.1}\"")
}

impl fmt::Display for LatLon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.6},{:.6}", self.lat, self.lon)
    }
}

impl FromStr for LatLon {
    type Err = CoordError;

    /// Accepts `lat,lon`, `lat lon` or `lat, lon`, with optional hemisphere
    /// letters (`44.8378N 0.5792W`).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> =
            s.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|p| !p.is_empty()).collect();
        if parts.len() != 2 {
            return Err(CoordError::Format);
        }
        let lat = parse_component(parts[0], 'N', 'S')?;
        let lon = parse_component(parts[1], 'E', 'W')?;
        LatLon::new(lat, lon)
    }
}

fn parse_component(raw: &str, positive: char, negative: char) -> Result<f64, CoordError> {
    let raw = raw.trim().trim_end_matches('°');
    let upper = raw.to_ascii_uppercase();
    let (number, sign) = if let Some(n) = upper.strip_suffix(positive) {
        (n.trim_end_matches('°').to_owned(), 1.0)
    } else if let Some(n) = upper.strip_suffix(negative) {
        (n.trim_end_matches('°').to_owned(), -1.0)
    } else {
        (upper, 1.0)
    };
    let value: f64 = number.parse().map_err(|_| CoordError::Format)?;
    if !value.is_finite() {
        return Err(CoordError::Format);
    }
    if sign < 0.0 && value < 0.0 {
        // "-44S" is contradictory.
        return Err(CoordError::Format);
    }
    Ok(value * sign)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_forms() {
        let expected = LatLon { lat: 44.8378, lon: -0.5792 };
        for input in
            ["44.8378,-0.5792", "44.8378, -0.5792", " 44.8378   -0.5792 ", "44.8378N 0.5792W", "44.8378°N, 0.5792°W"]
        {
            assert_eq!(input.parse::<LatLon>().unwrap(), expected, "{input}");
        }
    }

    #[test]
    fn rejects_invalid_input() {
        assert_eq!("".parse::<LatLon>(), Err(CoordError::Format));
        assert_eq!("44.8".parse::<LatLon>(), Err(CoordError::Format));
        assert_eq!("1,2,3".parse::<LatLon>(), Err(CoordError::Format));
        assert_eq!("abc,def".parse::<LatLon>(), Err(CoordError::Format));
        assert_eq!("NaN,0".parse::<LatLon>(), Err(CoordError::Format));
        assert_eq!("-44S,0".parse::<LatLon>(), Err(CoordError::Format));
        assert!(matches!("91,0".parse::<LatLon>(), Err(CoordError::Latitude(_))));
        assert!(matches!("0,180.5".parse::<LatLon>(), Err(CoordError::Longitude(_))));
    }

    #[test]
    fn formats_coordinates() {
        let p = LatLon::new(44.8378, -0.5792).unwrap();
        assert_eq!(p.to_hemisphere_string(), "44.83780°N 0.57920°W");
        assert_eq!(p.to_dms_string(), "44°50'16.1\"N 0°34'45.1\"W");
        assert_eq!(p.to_decimal_string(), "44.837800, -0.579200");
        assert_eq!(p.to_string().parse::<LatLon>().unwrap(), p);
    }

    #[test]
    fn dms_never_rounds_to_sixty_seconds() {
        let p = LatLon::new(10.999_999_99, 0.0).unwrap();
        assert_eq!(p.to_dms_string(), "11°00'00.0\"N 0°00'00.0\"E");
    }

    #[test]
    fn wraps_longitude() {
        let p = LatLon { lat: 0.0, lon: 190.0 }.wrapped();
        assert!((p.lon + 170.0).abs() < 1e-9);
        let p = LatLon { lat: 0.0, lon: -540.0 }.wrapped();
        assert!((p.lon + 180.0).abs() < 1e-9);
    }
}

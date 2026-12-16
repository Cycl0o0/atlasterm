// SPDX-License-Identifier: AGPL-3.0-only
//! HERE's flexible polyline encoding (routes are returned in it).
//!
//! A string of characters of a 64-letter alphabet, each holding five bits
//! and a continuation flag: two header numbers (format version, then the
//! precisions and the kind of third dimension), then the coordinates as
//! zig-zag signed differences from the previous point, latitude first.

use crate::utils::LatLon;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
/// Routes of a few thousand kilometers have tens of thousands of points.
const MAX_POINTS: usize = 2_000_000;

/// The points of an encoded line. A third dimension (altitude…) is read
/// and dropped.
pub fn decode(encoded: &str) -> Result<Vec<LatLon>, String> {
    let mut numbers = Numbers { bytes: encoded.as_bytes(), at: 0 };
    match numbers.next() {
        Some(Ok(1)) => {}
        Some(Ok(v)) => return Err(format!("unsupported polyline version {v}")),
        Some(Err(e)) => return Err(e),
        None => return Err("empty polyline".into()),
    }
    let header = numbers.next().ok_or("polyline without a header")??;
    let precision = (header & 15) as i32;
    let third_dimension = (header >> 4) & 7 != 0;
    let scale = 10f64.powi(precision);
    let (mut lat, mut lon) = (0i64, 0i64);
    let mut points = Vec::new();
    while let Some(d_lat) = numbers.next() {
        let d_lon = numbers.next().ok_or("polyline ends inside a point")?;
        lat = lat.checked_add(signed(d_lat?)).ok_or("polyline value out of range")?;
        lon = lon.checked_add(signed(d_lon?)).ok_or("polyline value out of range")?;
        if third_dimension {
            numbers.next().ok_or("polyline ends inside a point")??;
        }
        let point = LatLon { lat: lat as f64 / scale, lon: lon as f64 / scale };
        if !(-90.0..=90.0).contains(&point.lat) || !(-180.0..=180.0).contains(&point.lon) {
            return Err("polyline with coordinates outside the world".into());
        }
        if points.len() >= MAX_POINTS {
            return Err("polyline too long".into());
        }
        points.push(point);
    }
    Ok(points)
}

/// Zig-zag decoding: the lowest bit is the sign.
fn signed(v: u64) -> i64 {
    let half = (v >> 1) as i64;
    if v & 1 == 1 { !half } else { half }
}

/// The unsigned numbers of an encoded string.
struct Numbers<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Iterator for Numbers<'_> {
    type Item = Result<u64, String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.at >= self.bytes.len() {
            return None;
        }
        let (mut value, mut shift) = (0u64, 0u32);
        while let Some(&byte) = self.bytes.get(self.at) {
            self.at += 1;
            let Some(bits) = ALPHABET.iter().position(|c| *c == byte) else {
                return Some(Err(format!("invalid polyline character {:?}", byte as char)));
            };
            if shift > 60 {
                return Some(Err("polyline number too large".into()));
            }
            value |= ((bits & 0x1f) as u64) << shift;
            if bits & 0x20 == 0 {
                return Some(Ok(value));
            }
            shift += 5;
        }
        Some(Err("polyline ends inside a number".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &[LatLon], b: &[(f64, f64)], tolerance: f64) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(p, q)| (p.lat - q.0).abs() < tolerance && (p.lon - q.1).abs() < tolerance)
    }

    #[test]
    fn decodes_the_reference_examples() {
        // From the format's reference implementation (precision 5).
        let points = decode("BFoz5xJ67i1B1B7PzIhaxL7Y").unwrap();
        let expected = [(50.10228, 8.69821), (50.10201, 8.69567), (50.10063, 8.69150), (50.09878, 8.68752)];
        assert!(close(&points, &expected, 1e-5), "{points:?}");
        // With a third dimension (altitude, precision 0), which is dropped.
        let points = decode("BlBoz5xJ67i1BU1B7PUzIhaUxL7YU").unwrap();
        assert!(close(&points, &expected, 1e-5), "{points:?}");
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(decode("").is_err());
        assert!(decode("CFoz5xJ67i1B").unwrap_err().contains("version"));
        assert!(decode("BFoz5xJ*").unwrap_err().contains("character"));
        // A latitude without its longitude.
        assert!(decode("BFoz5xJ").is_err());
        // A number whose continuation never ends.
        assert!(decode("BF_____________").is_err());
        assert_eq!(decode("BF").unwrap(), Vec::new());
        assert_eq!((signed(0), signed(1), signed(2), signed(3)), (0, -1, 1, -2));
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Spherical (Web) Mercator projection, EPSG:3857, and XYZ tile addressing.

use crate::utils::LatLon;
use std::f64::consts::PI;

/// Latitude limit of the square Web Mercator world.
pub const MAX_LATITUDE: f64 = 85.051_128_779_806_59;
/// Semi-major axis of WGS 84, used as the sphere radius by EPSG:3857.
pub const EARTH_RADIUS_M: f64 = 6_378_137.0;
/// Reference tile size of the zoom convention (zoom z = 256·2^z pixels).
pub const WORLD_TILE_PX: f64 = 256.0;

/// Projects to normalized world coordinates in `[0, 1]` (x east, y south).
pub fn project(p: LatLon) -> (f64, f64) {
    let lat = p.lat.clamp(-MAX_LATITUDE, MAX_LATITUDE).to_radians();
    let x = (p.lon + 180.0) / 360.0;
    let y = 0.5 - (PI / 4.0 + lat / 2.0).tan().ln() / (2.0 * PI);
    (x, y)
}

/// Inverse of [`project`]; `x` may lie outside `[0, 1]` and is wrapped.
pub fn unproject(x: f64, y: f64) -> LatLon {
    let lon = x * 360.0 - 180.0;
    let lat = (PI * (1.0 - 2.0 * y)).sinh().atan().to_degrees();
    LatLon { lat, lon }.wrapped()
}

/// Ground resolution in meters per world pixel at `zoom` and latitude.
pub fn meters_per_pixel(lat: f64, zoom: f64) -> f64 {
    2.0 * PI * EARTH_RADIUS_M * lat.to_radians().cos() / (WORLD_TILE_PX * 2f64.powf(zoom))
}

/// EPSG:3857 easting and northing in meters.
pub fn to_web_mercator(p: LatLon) -> (f64, f64) {
    let lat = p.lat.clamp(-MAX_LATITUDE, MAX_LATITUDE).to_radians();
    let x = EARTH_RADIUS_M * p.lon.to_radians();
    let y = EARTH_RADIUS_M * (PI / 4.0 + lat / 2.0).tan().ln();
    (x, y)
}

/// Address of an XYZ tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

impl TileId {
    /// Creates a tile id, wrapping `x` around the antimeridian. Returns `None`
    /// when `y` is outside the world.
    pub fn wrapped(z: u8, x: i64, y: i64) -> Option<TileId> {
        let n = 1i64 << z;
        if !(0..n).contains(&y) {
            return None;
        }
        Some(TileId { z, x: x.rem_euclid(n) as u32, y: y as u32 })
    }

    /// The ancestor `levels` zoom levels up.
    pub fn ancestor(self, levels: u8) -> Option<TileId> {
        (levels <= self.z).then(|| TileId { z: self.z - levels, x: self.x >> levels, y: self.y >> levels })
    }

    /// The tile at `z` containing `p`.
    pub fn containing(p: LatLon, z: u8) -> TileId {
        let (x, y) = project(p);
        let n = (1u64 << z) as f64;
        let max = (1u64 << z) as i64 - 1;
        TileId { z, x: ((x * n).floor() as i64).clamp(0, max) as u32, y: ((y * n).floor() as i64).clamp(0, max) as u32 }
    }
}

impl std::fmt::Display for TileId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}/{}", self.z, self.x, self.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn projection_round_trip() {
        for (lat, lon) in [(44.8378, -0.5792), (-33.8688, 151.2093), (0.0, 0.0), (85.0, 179.9), (-85.0, -179.9)] {
            let p = LatLon { lat, lon };
            let (x, y) = project(p);
            let back = unproject(x, y);
            assert!(close(back.lat, lat, 1e-9) && close(back.lon, lon, 1e-9), "{lat},{lon}");
        }
    }

    #[test]
    fn projection_reference_points() {
        let (x, y) = project(LatLon { lat: 0.0, lon: 0.0 });
        assert!(close(x, 0.5, 1e-15) && close(y, 0.5, 1e-15));
        let (_, top) = project(LatLon { lat: MAX_LATITUDE, lon: 0.0 });
        assert!(close(top, 0.0, 1e-12));
        let (_, clamped) = project(LatLon { lat: 89.9, lon: 0.0 });
        assert!(close(clamped, 0.0, 1e-12));
    }

    #[test]
    fn tile_addressing_matches_slippy_map_convention() {
        // Bordeaux at zoom 12 is tile 12/2041/1476 (verified against Mapbox).
        let bordeaux = LatLon { lat: 44.8378, lon: -0.5792 };
        assert_eq!(TileId::containing(bordeaux, 12), TileId { z: 12, x: 2041, y: 1476 });
        assert_eq!(TileId::containing(bordeaux, 0), TileId { z: 0, x: 0, y: 0 });
        // Sydney at zoom 10.
        let sydney = LatLon { lat: -33.8688, lon: 151.2093 };
        assert_eq!(TileId::containing(sydney, 10), TileId { z: 10, x: 942, y: 614 });
    }

    #[test]
    fn wrapping_and_ancestors() {
        assert_eq!(TileId::wrapped(2, -1, 1), Some(TileId { z: 2, x: 3, y: 1 }));
        assert_eq!(TileId::wrapped(2, 4, 0), Some(TileId { z: 2, x: 0, y: 0 }));
        assert_eq!(TileId::wrapped(2, 0, 4), None);
        assert_eq!(TileId::wrapped(2, 0, -1), None);
        let t = TileId { z: 12, x: 2041, y: 1476 };
        assert_eq!(t.ancestor(2), Some(TileId { z: 10, x: 510, y: 369 }));
        assert_eq!(t.ancestor(13), None);
        assert_eq!(t.to_string(), "12/2041/1476");
    }

    #[test]
    fn ground_resolution() {
        // 156 543.03 m/px at the equator, zoom 0.
        assert!(close(meters_per_pixel(0.0, 0.0), 156_543.033_928, 1e-3));
        assert!(close(meters_per_pixel(60.0, 1.0), 156_543.033_928 / 4.0, 1e-3));
        let (x, y) = to_web_mercator(LatLon { lat: 0.0, lon: 180.0 });
        assert!(close(x, 20_037_508.342_789, 1e-3) && close(y, 0.0, 1e-6));
    }
}

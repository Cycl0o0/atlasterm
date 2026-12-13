// SPDX-License-Identifier: AGPL-3.0-only
//! Ellipsoidal (WGS 84) geodesic computations.
//!
//! These use Karney's algorithms through the `geo` crate's `Geodesic` metric
//! space (backed by `geographiclib-rs`), so results match GeographicLib.

use crate::utils::coords::LatLon;
use geo::{Bearing, Destination, Distance, Geodesic, Point};

fn point(p: LatLon) -> Point<f64> {
    Point::new(p.lon, p.lat)
}

/// Geodesic distance in meters.
pub fn distance_m(a: LatLon, b: LatLon) -> f64 {
    Geodesic.distance(point(a), point(b))
}

/// Initial bearing from `a` to `b` in degrees clockwise from north, `[0, 360)`.
pub fn bearing_deg(a: LatLon, b: LatLon) -> f64 {
    Geodesic.bearing(point(a), point(b))
}

/// The point reached by travelling `distance_m` from `origin` on `bearing_deg`.
pub fn destination(origin: LatLon, bearing_deg: f64, distance_m: f64) -> LatLon {
    let p = Geodesic.destination(point(origin), bearing_deg, distance_m);
    LatLon { lat: p.y(), lon: p.x() }.wrapped()
}

/// Axis-aligned bounding box `(min_lon, min_lat, max_lon, max_lat)` that
/// contains the circle of `radius_m` around `center`.
///
/// Returns `None` when the box would cross the antimeridian or a pole; callers
/// then search without a box and rely on distance filtering alone.
pub fn bbox_around(center: LatLon, radius_m: f64) -> Option<[f64; 4]> {
    let north = destination(center, 0.0, radius_m);
    let south = destination(center, 180.0, radius_m);
    // The widest longitude extent of a small circle is not exactly due east at
    // high latitudes, so pad slightly.
    let east = destination(center, 90.0, radius_m * 1.02);
    let west = destination(center, 270.0, radius_m * 1.02);
    let (min_lon, max_lon) = (west.lon, east.lon);
    if min_lon >= max_lon || north.lat <= center.lat || south.lat >= center.lat {
        return None;
    }
    Some([min_lon, south.lat, max_lon, north.lat])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_matches_geographiclib() {
        // Paris (Notre-Dame) to Bordeaux (Pey-Berland): GeographicLib gives
        // about 499.4 km for this pair.
        let paris = LatLon::new(48.853, 2.3499).unwrap();
        let bordeaux = LatLon::new(44.8378, -0.5792).unwrap();
        let d = distance_m(paris, bordeaux);
        assert!((d - 499_400.0).abs() < 1_500.0, "{d}");
        assert_eq!(distance_m(paris, paris), 0.0);
    }

    #[test]
    fn bearing_and_destination_round_trip() {
        let origin = LatLon::new(44.8378, -0.5792).unwrap();
        let target = destination(origin, 60.0, 5_000.0);
        assert!((distance_m(origin, target) - 5_000.0).abs() < 0.01);
        assert!((bearing_deg(origin, target) - 60.0).abs() < 1e-6);
    }

    #[test]
    fn bbox_contains_circle() {
        let center = LatLon::new(44.8378, -0.5792).unwrap();
        let [min_lon, min_lat, max_lon, max_lat] = bbox_around(center, 1_000.0).unwrap();
        assert!(min_lon < center.lon && center.lon < max_lon);
        assert!(min_lat < center.lat && center.lat < max_lat);
        for bearing in (0..360).step_by(15) {
            let p = destination(center, bearing as f64, 1_000.0);
            assert!(p.lon >= min_lon && p.lon <= max_lon, "{bearing}");
            assert!(p.lat >= min_lat && p.lat <= max_lat, "{bearing}");
        }
    }

    #[test]
    fn bbox_rejects_antimeridian() {
        let center = LatLon::new(0.0, 179.99).unwrap();
        assert!(bbox_around(center, 5_000.0).is_none());
    }
}

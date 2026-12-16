// SPDX-License-Identifier: AGPL-3.0-only
//! The visible part of the map: center, zoom, and conversions between
//! geographic and screen (output raster) coordinates.

use crate::config::{MAX_ZOOM, MIN_ZOOM};
use crate::map::projection::{self, MAX_LATITUDE, TileId, WORLD_TILE_PX};
use crate::utils::LatLon;
use crate::utils::geodesy::Bounds;

/// Size of the raster the map is drawn into.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RasterSpec {
    pub width: u32,
    pub height: u32,
    /// Output pixels per world pixel (1 for character cells, the device pixel
    /// ratio for terminal graphics).
    pub scale: f64,
}

/// Map center and zoom level (256-pixel web map convention).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    center: LatLon,
    zoom: f64,
}

impl Viewport {
    pub fn new(center: LatLon, zoom: f64) -> Self {
        let mut v = Self { center, zoom: MIN_ZOOM };
        v.set_center(center);
        v.set_zoom(zoom);
        v
    }

    pub fn center(&self) -> LatLon {
        self.center
    }

    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    pub fn set_center(&mut self, p: LatLon) {
        self.center = LatLon { lat: p.lat.clamp(-MAX_LATITUDE, MAX_LATITUDE), lon: p.lon }.wrapped();
    }

    pub fn set_zoom(&mut self, zoom: f64) {
        if zoom.is_finite() {
            self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        }
    }

    fn world_px(&self) -> f64 {
        WORLD_TILE_PX * 2f64.powf(self.zoom)
    }

    /// Moves the center by a number of world pixels at the current zoom.
    pub fn pan(&mut self, dx: f64, dy: f64) {
        let (x, y) = projection::project(self.center);
        let ws = self.world_px();
        let y = (y + dy / ws).clamp(0.0, 1.0);
        self.set_center(projection::unproject(x + dx / ws, y));
    }

    /// Changes the zoom while keeping the geographic point at `anchor` (world
    /// pixels from the center, at the current zoom) at the same screen place.
    pub fn zoom_around(&mut self, zoom: f64, anchor: (f64, f64)) {
        let (cx, cy) = projection::project(self.center);
        let old_ws = self.world_px();
        let (ax, ay) = (cx + anchor.0 / old_ws, cy + anchor.1 / old_ws);
        self.set_zoom(zoom);
        let new_ws = self.world_px();
        let y = (ay - anchor.1 / new_ws).clamp(0.0, 1.0);
        self.set_center(projection::unproject(ax - anchor.0 / new_ws, y));
    }

    /// Screen transform for a raster.
    pub fn transform(&self, spec: RasterSpec) -> ScreenTransform {
        let (cx, cy) = projection::project(self.center);
        ScreenTransform {
            cx,
            cy,
            world_px: self.world_px() * spec.scale,
            half_w: spec.width as f64 / 2.0,
            half_h: spec.height as f64 / 2.0,
            meters_per_px: projection::meters_per_pixel(self.center.lat, self.zoom) / spec.scale,
        }
    }

    /// Centers on `points` with the largest whole zoom (at most `max_zoom`)
    /// that shows them all with `margin` pixels to spare.
    pub fn fit(&mut self, points: &[LatLon], spec: RasterSpec, margin: f64, max_zoom: f64) {
        let Some(first) = points.first() else { return };
        let (x0, y0) = projection::project(*first);
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (x0, x0, y0, y0);
        for p in &points[1..] {
            let (mut x, y) = projection::project(*p);
            // Unwrap relative to the first point so a route crossing the
            // antimeridian stays contiguous.
            x -= (x - x0).round();
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        let usable_w = (spec.width as f64 - 2.0 * margin).max(1.0);
        let usable_h = (spec.height as f64 - 2.0 * margin).max(1.0);
        let base = WORLD_TILE_PX * spec.scale;
        let zoom_for = |extent: f64, usable: f64| {
            if extent <= 0.0 { max_zoom } else { (usable / (extent * base)).log2() }
        };
        let zoom = zoom_for(max_x - min_x, usable_w).min(zoom_for(max_y - min_y, usable_h));
        self.set_zoom(zoom.floor().min(max_zoom));
        self.set_center(projection::unproject((min_x + max_x) / 2.0, (min_y + max_y) / 2.0));
    }
}

/// Converts between geographic coordinates and raster pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenTransform {
    cx: f64,
    cy: f64,
    world_px: f64,
    half_w: f64,
    half_h: f64,
    meters_per_px: f64,
}

impl ScreenTransform {
    /// Raster position of `p`, using the copy of the world nearest the center.
    pub fn to_screen(&self, p: LatLon) -> (f64, f64) {
        let (x, y) = projection::project(p);
        let mut dx = x - self.cx;
        dx -= dx.round();
        (self.half_w + dx * self.world_px, self.half_h + (y - self.cy) * self.world_px)
    }

    /// Raster positions of a line, unwrapped so that consecutive points never
    /// jump across the antimeridian.
    pub fn line_to_screen(&self, points: &[LatLon]) -> Vec<(f64, f64)> {
        let mut out = Vec::with_capacity(points.len());
        let mut prev_x: Option<f64> = None;
        for p in points {
            let (mut x, y) = projection::project(*p);
            match prev_x {
                None => {
                    let mut dx = x - self.cx;
                    dx -= dx.round();
                    x = self.cx + dx;
                }
                Some(px) => x -= (x - px).round(),
            }
            prev_x = Some(x);
            out.push((self.half_w + (x - self.cx) * self.world_px, self.half_h + (y - self.cy) * self.world_px));
        }
        out
    }

    /// Geographic position of a raster point.
    pub fn to_geo(&self, px: f64, py: f64) -> LatLon {
        let x = self.cx + (px - self.half_w) / self.world_px;
        let y = (self.cy + (py - self.half_h) / self.world_px).clamp(0.0, 1.0);
        projection::unproject(x, y)
    }

    /// Ground distance covered by one raster pixel at the center latitude.
    pub fn meters_per_px(&self) -> f64 {
        self.meters_per_px
    }

    /// The area the raster shows.
    pub fn bounds(&self) -> Bounds {
        let (nw, se) = (self.to_geo(0.0, 0.0), self.to_geo(2.0 * self.half_w, 2.0 * self.half_h));
        // A raster wider than the world shows every longitude.
        let (west, east) = if 2.0 * self.half_w >= self.world_px { (-180.0, 180.0) } else { (nw.lon, se.lon) };
        Bounds { south: se.lat, west, north: nw.lat, east }
    }

    /// Whole-world offset to apply to normalized x coordinates near `x` so
    /// that they use the copy of the world nearest the center.
    pub fn wrap_offset(&self, x: f64) -> f64 {
        (x - self.cx).round()
    }

    /// Raster position of normalized world coordinates (no wrapping).
    pub fn norm_to_screen(&self, x: f64, y: f64) -> (f64, f64) {
        (self.half_w + (x - self.cx) * self.world_px, self.half_h + (y - self.cy) * self.world_px)
    }

    /// Tiles of zoom `z` covering the raster, nearest the center first.
    pub fn visible_tiles(&self, z: u8) -> Vec<TileId> {
        let n = (1u64 << z) as f64;
        let to_tile = |px: f64, py: f64| {
            let x = self.cx + (px - self.half_w) / self.world_px;
            let y = self.cy + (py - self.half_h) / self.world_px;
            ((x * n).floor() as i64, (y.clamp(0.0, 1.0 - 1e-12) * n).floor() as i64)
        };
        let (x0, y0) = to_tile(0.0, 0.0);
        let (x1, y1) = to_tile(2.0 * self.half_w, 2.0 * self.half_h);
        let (cx, cy) = ((self.cx * n).floor() as i64, (self.cy * n).floor() as i64);
        let mut tiles: Vec<(i64, TileId)> = Vec::new();
        for ty in y0..=y1 {
            for tx in x0..=x1 {
                if let Some(id) = TileId::wrapped(z, tx, ty)
                    && !tiles.iter().any(|(_, t)| *t == id)
                {
                    tiles.push(((tx - cx).abs() + (ty - cy).abs(), id));
                }
            }
        }
        tiles.sort_by_key(|(d, _)| *d);
        tiles.into_iter().map(|(_, id)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BORDEAUX: LatLon = LatLon { lat: 44.8378, lon: -0.5792 };

    fn spec() -> RasterSpec {
        RasterSpec { width: 200, height: 100, scale: 1.0 }
    }

    #[test]
    fn center_maps_to_raster_center() {
        let v = Viewport::new(BORDEAUX, 14.0);
        let t = v.transform(spec());
        let (x, y) = t.to_screen(BORDEAUX);
        assert!((x - 100.0).abs() < 1e-6 && (y - 50.0).abs() < 1e-6);
        let back = t.to_geo(37.0, 81.0);
        let (x, y) = t.to_screen(back);
        assert!((x - 37.0).abs() < 1e-6 && (y - 81.0).abs() < 1e-6);
    }

    #[test]
    fn pan_moves_by_world_pixels() {
        let mut v = Viewport::new(BORDEAUX, 14.0);
        let before = v.transform(spec()).to_screen(BORDEAUX);
        v.pan(10.0, -5.0);
        let after = v.transform(spec()).to_screen(BORDEAUX);
        assert!((after.0 - (before.0 - 10.0)).abs() < 1e-6);
        assert!((after.1 - (before.1 + 5.0)).abs() < 1e-6);
    }

    #[test]
    fn zoom_around_keeps_anchor_fixed() {
        let mut v = Viewport::new(BORDEAUX, 12.0);
        let s = spec();
        let anchor_px = (150.0, 20.0);
        let geo = v.transform(s).to_geo(anchor_px.0, anchor_px.1);
        v.zoom_around(14.0, (anchor_px.0 - 100.0, anchor_px.1 - 50.0));
        assert_eq!(v.zoom(), 14.0);
        let (x, y) = v.transform(s).to_screen(geo);
        assert!((x - anchor_px.0).abs() < 1e-6 && (y - anchor_px.1).abs() < 1e-6, "{x},{y}");
    }

    #[test]
    fn zoom_and_latitude_are_clamped() {
        let mut v = Viewport::new(LatLon { lat: 89.0, lon: 0.0 }, 40.0);
        assert_eq!(v.zoom(), MAX_ZOOM);
        assert!(v.center().lat <= MAX_LATITUDE);
        v.set_zoom(-3.0);
        assert_eq!(v.zoom(), MIN_ZOOM);
        v.set_zoom(f64::NAN);
        assert_eq!(v.zoom(), MIN_ZOOM);
    }

    #[test]
    fn wraps_across_antimeridian() {
        let v = Viewport::new(LatLon { lat: 0.0, lon: 179.9 }, 8.0);
        let t = v.transform(spec());
        let (x, _) = t.to_screen(LatLon { lat: 0.0, lon: -179.9 });
        assert!(x > 100.0, "east of the center, not on the far side: {x}");
        let line = t.line_to_screen(&[LatLon { lat: 0.0, lon: 179.95 }, LatLon { lat: 0.0, lon: -179.95 }]);
        assert!(line[1].0 > line[0].0 && line[1].0 - line[0].0 < 100.0);
    }

    #[test]
    fn fit_shows_all_points() {
        let points = [BORDEAUX, LatLon { lat: 44.8256, lon: -0.5566 }];
        let mut v = Viewport::new(LatLon { lat: 0.0, lon: 0.0 }, 3.0);
        let s = spec();
        v.fit(&points, s, 5.0, 18.0);
        assert_eq!(v.zoom().fract(), 0.0);
        let t = v.transform(s);
        for p in points {
            let (x, y) = t.to_screen(p);
            assert!((5.0..=195.0).contains(&x) && (5.0..=95.0).contains(&y), "{x},{y}");
        }
        // One zoom level more would not fit.
        let mut tighter = v;
        tighter.set_zoom(v.zoom() + 1.0);
        let t = tighter.transform(s);
        let xs: Vec<f64> = points.iter().map(|p| t.to_screen(*p).0).collect();
        let ys: Vec<f64> = points.iter().map(|p| t.to_screen(*p).1).collect();
        assert!(xs.iter().any(|x| !(5.0..=195.0).contains(x)) || ys.iter().any(|y| !(5.0..=95.0).contains(y)));
    }

    #[test]
    fn visible_tiles_cover_the_view() {
        let v = Viewport::new(BORDEAUX, 15.0);
        let t = v.transform(spec());
        let tiles = t.visible_tiles(14);
        assert!(!tiles.is_empty() && tiles.len() <= 4);
        assert_eq!(tiles[0], TileId::containing(BORDEAUX, 14));
        // A tile's own coordinates land where the projection puts them.
        let nw = t.norm_to_screen(tiles[0].x as f64 / 16_384.0, tiles[0].y as f64 / 16_384.0);
        assert!(nw.0 <= 100.0 && nw.1 <= 50.0);
        assert_eq!(t.wrap_offset(0.5), 0.0);
        assert_eq!(t.wrap_offset(1.49), 1.0);
    }

    #[test]
    fn bounds_of_the_view() {
        let b = Viewport::new(BORDEAUX, 14.0).transform(spec()).bounds();
        assert!(b.west < BORDEAUX.lon && BORDEAUX.lon < b.east && b.south < BORDEAUX.lat && BORDEAUX.lat < b.north);
        assert!(b.east - b.west < 0.03 && b.north - b.south < 0.01, "{b:?}");
        // Across the antimeridian the west edge is the greater longitude.
        let b = Viewport::new(LatLon { lat: 0.0, lon: 180.0 }, 8.0).transform(spec()).bounds();
        assert!(b.west > 179.0 && b.east < -179.0, "{b:?}");
        // The whole world, more than once.
        let wide = RasterSpec { width: 600, ..spec() };
        let b = Viewport::new(LatLon { lat: 0.0, lon: 20.0 }, 0.0).transform(wide).bounds();
        assert_eq!((b.west, b.east), (-180.0, 180.0));
    }

    #[test]
    fn meters_per_pixel_accounts_for_scale() {
        let v = Viewport::new(BORDEAUX, 14.0);
        let one = v.transform(spec()).meters_per_px();
        let two = v.transform(RasterSpec { scale: 2.0, ..spec() }).meters_per_px();
        assert!((one / two - 2.0).abs() < 1e-9);
        assert!((one - 6.77).abs() < 0.05, "{one}");
    }
}

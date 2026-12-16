// SPDX-License-Identifier: AGPL-3.0-only
//! Assembles the visible map from tiles.
//!
//! Every output pixel is mapped to a position in the global pixel space of
//! the chosen tile zoom level and sampled from whichever tile covers it, so
//! adjacent tiles join without seams and the scale is identical everywhere.
//! When the zoom is a whole number and the tile resolution matches the
//! output, pixels are copied 1:1 (no resampling blur); otherwise the tiles
//! are area-averaged when shrinking or bilinearly interpolated when
//! enlarging. Tiles that are still loading are approximated from an already
//! loaded ancestor tile, so no gaps appear while panning or zooming.

use crate::map::projection::{self, TileId, WORLD_TILE_PX};
use crate::map::raster::{Frame, Rgb, TileImage};
use crate::map::viewport::{RasterSpec, Viewport};
use std::sync::Arc;

/// Highest zoom level of web map tiles (each service has its own limit at
/// or below it, see `TileSource::max_zoom`).
pub const MAX_TILE_ZOOM: u8 = 22;
/// How many zoom levels up to look for a placeholder tile.
const MAX_ANCESTOR_LEVELS: u8 = 6;

/// Tile zoom whose resolution best matches the output: tile pixels are at
/// least as dense as output pixels (so detail is never invented), and at
/// most twice as dense, up to the deepest level the service has
/// (`max_zoom`), whose tiles are enlarged beyond it.
pub fn tile_zoom(view_zoom: f64, scale: f64, tile_px: u32, max_zoom: u8) -> u8 {
    let ideal = view_zoom + (WORLD_TILE_PX * scale / tile_px as f64).log2();
    (ideal - 1e-9).ceil().clamp(0.0, f64::from(max_zoom.min(MAX_TILE_ZOOM))) as u8
}

enum Slot {
    Tile(Arc<TileImage>),
    Ancestor { image: Arc<TileImage>, levels: u8, ox: u32, oy: u32 },
    Empty,
}

/// Output of [`compose`].
pub struct Composition {
    pub frame: Frame,
    /// Tiles covering the view at the chosen zoom, nearest to the center first.
    pub visible: Vec<TileId>,
    /// How many of them are not loaded yet.
    pub missing: usize,
}

struct Sampler {
    tile_px: i64,
    world_px: i64,
    tx0: i64,
    ty0: i64,
    cols: i64,
    rows: i64,
    slots: Vec<Slot>,
    background: Rgb,
    placeholder: Rgb,
}

impl Sampler {
    /// Pixel at integer coordinates of the global tile-pixel space.
    #[inline]
    fn fetch(&self, u: i64, v: i64) -> Rgb {
        if v < 0 || v >= self.world_px {
            return self.background;
        }
        let tx = u.div_euclid(self.tile_px);
        let ty = v.div_euclid(self.tile_px);
        let gx = (tx - self.tx0).clamp(0, self.cols - 1);
        let gy = (ty - self.ty0).clamp(0, self.rows - 1);
        let lx = (u - tx * self.tile_px) as u32;
        let ly = (v - ty * self.tile_px) as u32;
        match &self.slots[(gy * self.cols + gx) as usize] {
            Slot::Tile(img) => img.pixel(lx, ly),
            Slot::Ancestor { image, levels, ox, oy } => image.pixel(ox + (lx >> levels), oy + (ly >> levels)),
            Slot::Empty => self.placeholder,
        }
    }

    #[inline]
    fn nearest(&self, u: f64, v: f64) -> Rgb {
        self.fetch(u.floor() as i64, v.floor() as i64)
    }

    fn bilinear(&self, u: f64, v: f64) -> Rgb {
        let (u, v) = (u - 0.5, v - 0.5);
        let (x0, y0) = (u.floor(), v.floor());
        let (fx, fy) = ((u - x0) as f32, (v - y0) as f32);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let p00 = self.fetch(x0, y0);
        let p10 = self.fetch(x0 + 1, y0);
        let p01 = self.fetch(x0, y0 + 1);
        let p11 = self.fetch(x0 + 1, y0 + 1);
        let mut out = [0u8; 3];
        for c in 0..3 {
            let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
            let bottom = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
            out[c] = (top * (1.0 - fy) + bottom * fy).round() as u8;
        }
        out
    }

    /// Box filter over an `r`×`r` footprint, using `n`×`n` samples.
    fn area(&self, u: f64, v: f64, r: f64, n: u32) -> Rgb {
        let mut sum = [0u32; 3];
        for j in 0..n {
            for i in 0..n {
                let du = ((i as f64 + 0.5) / n as f64 - 0.5) * r;
                let dv = ((j as f64 + 0.5) / n as f64 - 0.5) * r;
                let p = self.nearest(u + du, v + dv);
                for c in 0..3 {
                    sum[c] += p[c] as u32;
                }
            }
        }
        let count = n * n;
        [(sum[0] / count) as u8, (sum[1] / count) as u8, (sum[2] / count) as u8]
    }
}

/// Composes the map for `view` into a raster of `spec`.
///
/// `lookup` returns tiles already in memory (it is also asked for ancestors);
/// `background` fills the area beyond the poles and `fallback` stands in for
/// tiles with no loaded ancestor (the average color of loaded tiles is used
/// when there is one, to avoid jarring contrast).
pub fn compose(
    view: &Viewport,
    spec: RasterSpec,
    tile_px: u32,
    max_zoom: u8,
    lookup: &mut dyn FnMut(TileId) -> Option<Arc<TileImage>>,
    background: Rgb,
    fallback: Rgb,
) -> Composition {
    let (width, height) = (spec.width.max(1), spec.height.max(1));
    let tz = tile_zoom(view.zoom(), spec.scale, tile_px, max_zoom);
    let n = 1i64 << tz;
    let tile = tile_px as i64;
    let world_tile_px = (n * tile) as f64;
    // Tile pixels per output pixel.
    let r = world_tile_px / (WORLD_TILE_PX * 2f64.powf(view.zoom()) * spec.scale);
    let (cx, cy) = projection::project(view.center());
    let (cu, cv) = (cx * world_tile_px, cy * world_tile_px);
    let u_at = |px: f64| cu + (px + 0.5 - width as f64 / 2.0) * r;
    let v_at = |py: f64| cv + (py + 0.5 - height as f64 / 2.0) * r;

    let margin = r.max(1.0) + 1.0;
    let tx0 = ((u_at(0.0) - margin) / tile as f64).floor() as i64;
    let tx1 = ((u_at(width as f64 - 1.0) + margin) / tile as f64).floor() as i64;
    let ty0 = (((v_at(0.0) - margin) / tile as f64).floor() as i64).clamp(0, n - 1);
    let ty1 = (((v_at(height as f64 - 1.0) + margin) / tile as f64).floor() as i64).clamp(0, n - 1);
    let (cols, rows) = (tx1 - tx0 + 1, ty1 - ty0 + 1);

    let mut slots = Vec::with_capacity((cols * rows) as usize);
    let mut visible: Vec<(f64, TileId)> = Vec::new();
    let mut missing = 0usize;
    let mut loaded_colors: Vec<Rgb> = Vec::new();
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let Some(id) = TileId::wrapped(tz, tx, ty) else {
                slots.push(Slot::Empty);
                continue;
            };
            // Only tiles that intersect the view itself count as visible.
            let (left, right) = ((tx * tile) as f64, ((tx + 1) * tile) as f64);
            let (top, bottom) = ((ty * tile) as f64, ((ty + 1) * tile) as f64);
            let in_view = right > u_at(-0.5)
                && left < u_at(width as f64 - 0.5)
                && bottom > v_at(-0.5)
                && top < v_at(height as f64 - 0.5);
            if in_view && !visible.iter().any(|(_, v)| *v == id) {
                let center_u = (left + right) / 2.0 - cu;
                let center_v = (top + bottom) / 2.0 - cv;
                visible.push((center_u.hypot(center_v), id));
            }
            if let Some(image) = lookup(id) {
                loaded_colors.push(image.average());
                slots.push(Slot::Tile(image));
                continue;
            }
            if in_view {
                missing += 1;
            }
            let ancestor = (1..=MAX_ANCESTOR_LEVELS.min(tz)).find_map(|levels| {
                let anc = id.ancestor(levels)?;
                let image = lookup(anc)?;
                let mask = (1u32 << levels) - 1;
                let sub = tile_px >> levels;
                Some(Slot::Ancestor { levels, ox: (id.x & mask) * sub, oy: (id.y & mask) * sub, image })
            });
            slots.push(ancestor.unwrap_or(Slot::Empty));
        }
    }
    let placeholder = if loaded_colors.is_empty() {
        fallback
    } else {
        let mut sum = [0u32; 3];
        for c in &loaded_colors {
            for i in 0..3 {
                sum[i] += c[i] as u32;
            }
        }
        let k = loaded_colors.len() as u32;
        [(sum[0] / k) as u8, (sum[1] / k) as u8, (sum[2] / k) as u8]
    };
    let sampler = Sampler { tile_px: tile, world_px: n * tile, tx0, ty0, cols, rows, slots, background, placeholder };

    let mut frame = Frame::new(width, height, background);
    let exact = (r - 1.0).abs() < 1e-9;
    let samples = r.ceil().clamp(1.0, 4.0) as u32;
    for py in 0..height {
        let v = v_at(py as f64);
        for px in 0..width {
            let u = u_at(px as f64);
            let color = if exact {
                sampler.nearest(u, v)
            } else if r > 1.0 {
                sampler.area(u, v, r, samples.max(2))
            } else {
                sampler.bilinear(u, v)
            };
            frame.set(px, py, color);
        }
    }
    visible.sort_by(|a, b| a.0.total_cmp(&b.0));
    Composition { frame, visible: visible.into_iter().map(|(_, id)| id).collect(), missing }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::LatLon;
    use std::collections::HashMap;

    /// A tile whose pixels encode their global tile-pixel coordinates, so the
    /// tests can check exactly which source pixel ended up where.
    fn coded_tile(id: TileId, size: u32) -> Arc<TileImage> {
        let mut pixels = Vec::with_capacity((size * size * 3) as usize);
        for y in 0..size {
            for x in 0..size {
                let gx = id.x * size + x;
                let gy = id.y * size + y;
                pixels.extend_from_slice(&[(gx % 251) as u8, (gy % 251) as u8, id.z * 10]);
            }
        }
        Arc::new(TileImage::from_rgb(size, pixels))
    }

    fn all_tiles(z: u8, size: u32) -> HashMap<TileId, Arc<TileImage>> {
        let mut map = HashMap::new();
        for x in 0..(1u32 << z) {
            for y in 0..(1u32 << z) {
                let id = TileId { z, x, y };
                map.insert(id, coded_tile(id, size));
            }
        }
        map
    }

    #[test]
    fn chooses_tile_zoom_for_resolution() {
        // 512-pixel tiles one zoom level below give 1:1 pixels.
        assert_eq!(tile_zoom(14.0, 1.0, 512, MAX_TILE_ZOOM), 13);
        assert_eq!(tile_zoom(14.5, 1.0, 512, MAX_TILE_ZOOM), 14);
        // @2x tiles on a 2x display.
        assert_eq!(tile_zoom(14.0, 2.0, 1024, MAX_TILE_ZOOM), 13);
        assert_eq!(tile_zoom(0.0, 1.0, 512, MAX_TILE_ZOOM), 0);
        assert_eq!(tile_zoom(30.0, 1.0, 512, MAX_TILE_ZOOM), MAX_TILE_ZOOM);
        // A service with shallower tiles: its deepest level is enlarged.
        assert_eq!(tile_zoom(21.0, 1.0, 256, 19), 19);
        assert_eq!(tile_zoom(14.0, 2.0, 512, 20), 14);
        assert_eq!(tile_zoom(14.0, 1.0, 256, 22), 14);
    }

    #[test]
    fn integer_zoom_copies_pixels_seamlessly_across_tiles() {
        let tiles = all_tiles(2, 16);
        // At tile zoom 2 the world is 4 × 16 = 64 tile pixels; a raster scale
        // of 0.25 at view zoom 0 also makes it 64 output pixels wide: 1:1.
        let view = Viewport::new(LatLon { lat: 0.0, lon: 0.0 }, 0.0);
        let spec = RasterSpec { width: 40, height: 30, scale: 0.25 };
        assert_eq!(tile_zoom(0.0, 0.25, 16, MAX_TILE_ZOOM), 2);
        let comp = compose(&view, spec, 16, MAX_TILE_ZOOM, &mut |id| tiles.get(&id).cloned(), [1, 2, 3], [9, 9, 9]);
        assert_eq!(comp.missing, 0);
        // The world center (32, 32) is at the raster center (20, 15), so
        // output pixel (x, y) shows global pixel (x + 12, y + 17): one step
        // in the output is one step in the source, also across tile edges.
        for y in 0..30 {
            for x in 0..40 {
                let p = comp.frame.get(x, y);
                assert_eq!((p[0] as u32, p[1] as u32), (x + 12, y + 17), "at {x},{y}");
            }
        }
        // The view spans tile columns 0..=3 and rows 1..=2.
        assert_eq!(comp.visible.len(), 8);
    }

    #[test]
    fn missing_tiles_use_ancestors_then_placeholder() {
        let z1 = all_tiles(1, 16);
        let view = Viewport::new(LatLon { lat: 0.0, lon: 0.0 }, 0.0);
        let spec = RasterSpec { width: 8, height: 8, scale: 0.25 };
        // Only zoom-1 tiles are available, zoom 2 is requested.
        let comp = compose(&view, spec, 16, MAX_TILE_ZOOM, &mut |id| z1.get(&id).cloned(), [0, 0, 0], [7, 7, 7]);
        assert_eq!(comp.missing, 4);
        let p = comp.frame.get(0, 0);
        assert_eq!(p[2], 10, "pixel comes from a zoom-1 ancestor");
        let none = compose(&view, spec, 16, MAX_TILE_ZOOM, &mut |_| None, [0, 0, 0], [7, 7, 7]);
        assert_eq!(none.frame.get(3, 3), [7, 7, 7]);
    }

    #[test]
    fn outside_the_world_is_background() {
        let tiles = all_tiles(0, 16);
        let view = Viewport::new(LatLon { lat: 85.0, lon: 0.0 }, 0.0);
        let spec = RasterSpec { width: 20, height: 20, scale: 1.0 / 16.0 };
        let comp = compose(&view, spec, 16, MAX_TILE_ZOOM, &mut |id| tiles.get(&id).cloned(), [5, 6, 7], [9, 9, 9]);
        assert_eq!(comp.frame.get(10, 0), [5, 6, 7]);
        assert_ne!(comp.frame.get(10, 19), [5, 6, 7]);
    }

    #[test]
    fn wraps_horizontally() {
        let tiles = all_tiles(1, 16);
        let view = Viewport::new(LatLon { lat: 0.0, lon: 179.0 }, 0.0);
        let spec = RasterSpec { width: 16, height: 4, scale: 0.125 };
        let comp = compose(&view, spec, 16, MAX_TILE_ZOOM, &mut |id| tiles.get(&id).cloned(), [0, 0, 0], [0, 0, 0]);
        assert_eq!(comp.missing, 0);
        // Left half shows the east edge of the world, right half the west edge.
        assert_eq!(comp.frame.get(0, 2)[0] as u32, 24);
        assert_eq!(comp.frame.get(15, 2)[0] as u32, 7);
    }

    #[test]
    fn fractional_zoom_is_smooth() {
        // Zoom 0.5 needs tile zoom 3 so that tiles are never magnified.
        let tiles = all_tiles(3, 16);
        let view = Viewport::new(LatLon { lat: 0.0, lon: 0.0 }, 0.5);
        let spec = RasterSpec { width: 10, height: 10, scale: 0.25 };
        let comp = compose(&view, spec, 16, MAX_TILE_ZOOM, &mut |id| tiles.get(&id).cloned(), [0, 0, 0], [0, 0, 0]);
        assert_eq!(comp.missing, 0);
        // Consecutive output pixels advance by √2 source pixels.
        let a = comp.frame.get(2, 5)[0] as f64;
        let b = comp.frame.get(7, 5)[0] as f64;
        assert!(((b - a) - 5.0 * 2f64.sqrt()).abs() <= 1.0, "{a} {b}");
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! The elevation of a point, from the map service in use.
//!
//! HERE (the `dem` style of its raster tiles) and TomTom (its "hillshade"
//! tiles) give the height of the ground in the color of each pixel, with
//! the same formula. One tile is fetched for the point. Esri has an
//! elevation service, asked for the point itself. (With Mapbox the
//! elevation comes from terrain contours, see [`crate::api::tilequery`].)

use crate::api::mapbox::ApiError;
use crate::api::{MapService, TileEndpoint, TileRequest};
use crate::map::projection::{TileId, project};
use crate::utils::LatLon;

/// Zoom level of the terrain tiles asked for: the deepest TomTom has, with
/// pixels of about 10 m.
const TERRAIN_ZOOM: u8 = 13;

/// The tile holding `point`, and the pixels of buffer around the tile's
/// own area in its image.
fn request(service: &MapService, id: TileId) -> Option<(TileRequest, u32)> {
    match service {
        MapService::Mapbox(_) | MapService::Esri(_) => None,
        MapService::Here(_) => Some((
            TileRequest {
                endpoint: TileEndpoint::HereRaster,
                // `png8` would reduce the colors, and with them the heights.
                path: format!("/v3/base/mc/{}/{}/{}/png", id.z, id.x, id.y),
                query: vec![("style", "dem".to_owned()), ("size", "256".to_owned())],
                language: None,
            },
            0,
        )),
        MapService::TomTom(_) => Some((
            TileRequest {
                endpoint: TileEndpoint::TomTom { version: 2 },
                path: format!("/maps/orbis/display/hillshade/tile/{}/{}/{}", id.z, id.x, id.y),
                query: Vec::new(),
                language: None,
            },
            // One pixel of the neighbouring tiles on every side.
            1,
        )),
    }
}

/// Meters above sea level of a pixel; `None` where there is no data.
fn height([r, g, b]: [u8; 3]) -> Option<f64> {
    let value = u32::from(r) * 65_536 + u32::from(g) * 256 + u32::from(b);
    (value != 0).then(|| f64::from(value) / 10.0 - 10_000.0)
}

/// The height at the fractions `(fx, fy)` of the tile's own area in a
/// terrain tile image.
fn sample(bytes: &[u8], fx: f64, fy: f64, buffer: u32) -> Result<Option<f64>, String> {
    let image = image::load_from_memory(bytes).map_err(|e| format!("cannot decode the terrain tile: {e}"))?.to_rgb8();
    let (width, height_px) = image.dimensions();
    if width <= 2 * buffer || height_px <= 2 * buffer {
        return Err(format!("unexpected terrain tile size {width}x{height_px}"));
    }
    let at = |fraction: f64, size: u32| {
        let inner = size - 2 * buffer;
        buffer + ((fraction.clamp(0.0, 1.0) * f64::from(inner)) as u32).min(inner - 1)
    };
    Ok(height(image.get_pixel(at(fx, width), at(fy, height_px)).0))
}

/// Meters above sea level at `point`, from the terrain tiles of `service`
/// or Esri's elevation service; `None` where it has no terrain data, or no
/// terrain tiles (Mapbox).
pub async fn at(service: &MapService, point: LatLon) -> Result<Option<f64>, ApiError> {
    if let MapService::Esri(client) = service {
        return client.elevation(point).await;
    }
    let id = TileId::containing(point, TERRAIN_ZOOM);
    let Some((request, buffer)) = request(service, id) else { return Ok(None) };
    let response = service.tile(&request, "image/").await?;
    let (x, y) = project(point);
    let n = f64::from(1u32 << TERRAIN_ZOOM);
    sample(&response.bytes, x * n - f64::from(id.x), y * n - f64::from(id.y), buffer).map_err(ApiError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(size: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let image = image::RgbImage::from_fn(size, size, |x, y| image::Rgb(pixel(x, y)));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn decodes_heights() {
        // The example of the documentation: one meter above sea level.
        assert_eq!(height([1, 134, 170]), Some(1.0));
        assert_eq!(height([1, 134, 160]), Some(0.0));
        assert_eq!(height([0, 0, 0]), None, "no data");
        assert!((height([1, 221, 76]).unwrap() - 2218.8).abs() < 1e-9);
    }

    #[test]
    fn samples_the_pixel_of_the_point() {
        // The red channel tells the column, the green one the row.
        let tile = png(4, |x, y| [1, 134 + y as u8, 160 + 10 * x as u8]);
        let h = |fx, fy, buffer| sample(&tile, fx, fy, buffer).unwrap().unwrap();
        let is = |height: f64, expected: f64| (height - expected).abs() < 1e-9;
        assert!(is(h(0.0, 0.0, 0), 0.0));
        assert!(is(h(0.99, 0.0, 0), 3.0));
        assert!(is(h(0.3, 0.6, 0), 25.6 * 2.0 + 1.0), "column 1, row 2");
        // With a buffer of one pixel the tile's own area is the middle.
        assert!(is(h(0.0, 0.0, 1), 25.6 + 1.0));
        assert!(is(h(1.0, 1.0, 1), 2.0 * 25.6 + 2.0));
        assert!(sample(&tile, 0.5, 0.5, 2).is_err());
        assert!(sample(b"not an image", 0.5, 0.5, 0).is_err());
    }
}

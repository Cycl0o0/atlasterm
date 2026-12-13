// SPDX-License-Identifier: AGPL-3.0-only
//! RGB rasters: decoded tiles and the composed map frame, with the drawing
//! primitives used for overlays (routes, markers, accuracy circles).

pub type Rgb = [u8; 3];

/// A decoded, square map tile.
#[derive(Debug, Clone, PartialEq)]
pub struct TileImage {
    size: u32,
    pixels: Vec<u8>,
    average: Rgb,
}

impl TileImage {
    /// Decodes PNG, JPEG or WebP bytes and checks the expected dimensions.
    pub fn decode(bytes: &[u8], expected_size: u32) -> Result<TileImage, String> {
        let format = image::guess_format(bytes).map_err(|e| format!("unrecognized image data: {e}"))?;
        let image = image::load_from_memory_with_format(bytes, format)
            .map_err(|e| format!("cannot decode {format:?} tile: {e}"))?
            .to_rgb8();
        let (w, h) = image.dimensions();
        if w != expected_size || h != expected_size {
            return Err(format!("unexpected tile size {w}x{h}, expected {expected_size}x{expected_size}"));
        }
        Ok(Self::from_rgb(expected_size, image.into_raw()))
    }

    /// Wraps raw RGB data of a `size`×`size` image.
    pub fn from_rgb(size: u32, pixels: Vec<u8>) -> TileImage {
        assert_eq!(pixels.len(), (size * size * 3) as usize, "pixel buffer size");
        let mut sum = [0u64; 3];
        for px in pixels.as_chunks::<3>().0 {
            for c in 0..3 {
                sum[c] += px[c] as u64;
            }
        }
        let count = (size as u64 * size as u64).max(1);
        let average = [(sum[0] / count) as u8, (sum[1] / count) as u8, (sum[2] / count) as u8];
        TileImage { size, pixels, average }
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    pub fn average(&self) -> Rgb {
        self.average
    }

    /// Memory used by the pixels.
    pub fn byte_size(&self) -> usize {
        self.pixels.len()
    }

    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> Rgb {
        let i = ((y.min(self.size - 1) * self.size + x.min(self.size - 1)) * 3) as usize;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]]
    }
}

/// The composed map image.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Frame {
    pub fn new(width: u32, height: u32, fill: Rgb) -> Frame {
        let mut pixels = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&fill);
        }
        Frame { width, height, pixels }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Row-major RGB bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.pixels
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> Rgb {
        let i = ((y * self.width + x) * 3) as usize;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]]
    }

    #[inline]
    pub fn set(&mut self, x: u32, y: u32, c: Rgb) {
        let i = ((y * self.width + x) * 3) as usize;
        self.pixels[i..i + 3].copy_from_slice(&c);
    }

    /// Alpha-blends `c` over the pixel; coordinates outside are ignored.
    #[inline]
    pub fn blend(&mut self, x: i64, y: i64, c: Rgb, alpha: f32) {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 || alpha <= 0.0 {
            return;
        }
        let (x, y) = (x as u32, y as u32);
        if alpha >= 1.0 {
            self.set(x, y, c);
            return;
        }
        let old = self.get(x, y);
        let mix = |o: u8, n: u8| (o as f32 + (n as f32 - o as f32) * alpha).round() as u8;
        self.set(x, y, [mix(old[0], c[0]), mix(old[1], c[1]), mix(old[2], c[2])]);
    }

    /// Draws a line segment of `width` pixels. With `smooth`, edges are
    /// anti-aliased; otherwise pixels are either fully covered or untouched.
    pub fn line(&mut self, a: (f64, f64), b: (f64, f64), width: f64, c: Rgb, smooth: bool) {
        let Some((a, b)) = clip_segment(a, b, self.width as f64, self.height as f64, width) else {
            return;
        };
        let half = width / 2.0;
        let pad = half + 1.0;
        let x0 = (a.0.min(b.0) - pad).floor().max(0.0) as i64;
        let x1 = (a.0.max(b.0) + pad).ceil().min(self.width as f64 - 1.0) as i64;
        let y0 = (a.1.min(b.1) - pad).floor().max(0.0) as i64;
        let y1 = (a.1.max(b.1) + pad).ceil().min(self.height as f64 - 1.0) as i64;
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let t = if len2 > 0.0 { (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let (qx, qy) = (a.0 + t * dx, a.1 + t * dy);
                let dist = ((px - qx).powi(2) + (py - qy).powi(2)).sqrt();
                let coverage = if smooth {
                    (half + 0.5 - dist).clamp(0.0, 1.0) as f32
                } else if dist <= half.max(0.5) {
                    1.0
                } else {
                    0.0
                };
                self.blend(x, y, c, coverage);
            }
        }
    }

    /// Draws connected segments.
    pub fn polyline(&mut self, points: &[(f64, f64)], width: f64, c: Rgb, smooth: bool) {
        for w in points.windows(2) {
            self.line(w[0], w[1], width, c, smooth);
        }
    }

    /// Fills a disc, optionally with a ring of `ring_width` in `ring`.
    pub fn disc(&mut self, center: (f64, f64), radius: f64, fill: Rgb, alpha: f32, ring: Option<(Rgb, f64)>) {
        let outer = radius + ring.map(|(_, w)| w).unwrap_or(0.0);
        let x0 = (center.0 - outer - 1.0).floor().max(0.0) as i64;
        let x1 = (center.0 + outer + 1.0).ceil().min(self.width as f64 - 1.0) as i64;
        let y0 = (center.1 - outer - 1.0).floor().max(0.0) as i64;
        let y1 = (center.1 + outer + 1.0).ceil().min(self.height as f64 - 1.0) as i64;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f64 + 0.5 - center.0).powi(2) + (y as f64 + 0.5 - center.1).powi(2)).sqrt();
                if let Some((ring_color, _)) = ring {
                    let cov = (outer + 0.5 - d).clamp(0.0, 1.0) as f32;
                    let inner = (radius + 0.5 - d).clamp(0.0, 1.0) as f32;
                    if cov > 0.0 {
                        self.blend(x, y, ring_color, cov);
                    }
                    if inner > 0.0 {
                        self.blend(x, y, fill, inner * alpha);
                    }
                } else {
                    self.blend(x, y, fill, (radius + 0.5 - d).clamp(0.0, 1.0) as f32 * alpha);
                }
            }
        }
    }

    /// Strokes a circle outline (used for accuracy radii).
    pub fn circle(&mut self, center: (f64, f64), radius: f64, width: f64, c: Rgb, alpha: f32) {
        let outer = radius + width / 2.0;
        let x0 = (center.0 - outer - 1.0).floor().max(0.0) as i64;
        let x1 = (center.0 + outer + 1.0).ceil().min(self.width as f64 - 1.0) as i64;
        let y0 = (center.1 - outer - 1.0).floor().max(0.0) as i64;
        let y1 = (center.1 + outer + 1.0).ceil().min(self.height as f64 - 1.0) as i64;
        if x0 > x1 || y0 > y1 {
            return;
        }
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f64 + 0.5 - center.0).powi(2) + (y as f64 + 0.5 - center.1).powi(2)).sqrt();
                let cov = (width / 2.0 + 0.5 - (d - radius).abs()).clamp(0.0, 1.0) as f32;
                self.blend(x, y, c, cov * alpha);
            }
        }
    }

    /// Draws a character from the built-in 5×7 font, scaled by `scale`,
    /// centered on `center`. Unsupported characters are skipped.
    pub fn glyph(&mut self, center: (f64, f64), ch: char, scale: u32, c: Rgb) {
        let Some(rows) = glyph_rows(ch) else { return };
        let scale = scale.max(1) as i64;
        let left = (center.0 - 2.5 * scale as f64).round() as i64;
        let top = (center.1 - 3.5 * scale as f64).round() as i64;
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (0b10000 >> col) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            self.blend(left + col * scale + sx, top + row as i64 * scale + sy, c, 1.0);
                        }
                    }
                }
            }
        }
    }
}

/// Liang–Barsky clipping of a segment to the frame, expanded by `pad`.
pub(crate) fn clip_segment(a: (f64, f64), b: (f64, f64), w: f64, h: f64, pad: f64) -> Option<((f64, f64), (f64, f64))> {
    let (xmin, ymin, xmax, ymax) = (-pad - 1.0, -pad - 1.0, w + pad + 1.0, h + pad + 1.0);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let mut t0 = 0.0f64;
    let mut t1 = 1.0f64;
    for (p, q) in [(-dx, a.0 - xmin), (dx, xmax - a.0), (-dy, a.1 - ymin), (dy, ymax - a.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
        }
    }
    (t0 <= t1).then_some(((a.0 + t0 * dx, a.1 + t0 * dy), (a.0 + t1 * dx, a.1 + t1 * dy)))
}

/// Rows of a 5×7 glyph, most significant bit on the left.
fn glyph_rows(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_png_and_checks_size() {
        let mut img = image::RgbImage::new(4, 4);
        img.put_pixel(1, 2, image::Rgb([10, 20, 30]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let tile = TileImage::decode(&png, 4).unwrap();
        assert_eq!(tile.pixel(1, 2), [10, 20, 30]);
        assert_eq!(tile.pixel(0, 0), [0, 0, 0]);
        assert!(TileImage::decode(&png, 8).unwrap_err().contains("unexpected tile size"));
        assert!(TileImage::decode(b"<html>not an image</html>", 4).is_err());
        assert!(TileImage::decode(&png[..png.len() / 2], 4).is_err());
    }

    #[test]
    fn average_color() {
        let tile = TileImage::from_rgb(2, vec![0, 0, 0, 100, 100, 100, 200, 200, 200, 100, 100, 100]);
        assert_eq!(tile.average(), [100, 100, 100]);
    }

    #[test]
    fn crisp_line_covers_exact_pixels() {
        let mut f = Frame::new(10, 5, [0, 0, 0]);
        f.line((0.0, 2.5), (10.0, 2.5), 1.0, [255, 0, 0], false);
        for x in 0..10 {
            assert_eq!(f.get(x, 2), [255, 0, 0]);
            assert_eq!(f.get(x, 1), [0, 0, 0]);
            assert_eq!(f.get(x, 3), [0, 0, 0]);
        }
    }

    #[test]
    fn segments_outside_are_clipped() {
        let mut f = Frame::new(10, 10, [0, 0, 0]);
        f.line((-1e9, -1e9), (-1e9 + 1.0, -1e9), 3.0, [255, 255, 255], true);
        assert!(f.as_bytes().iter().all(|b| *b == 0));
        // A huge segment crossing the frame is still drawn inside it.
        f.line((-1e6, 5.0), (1e6, 5.0), 1.0, [255, 255, 255], false);
        assert_eq!(f.get(0, 5), [255, 255, 255]);
        assert_eq!(f.get(9, 5), [255, 255, 255]);
    }

    #[test]
    fn disc_and_glyph() {
        let mut f = Frame::new(21, 21, [0, 0, 0]);
        f.disc((10.5, 10.5), 4.0, [0, 0, 255], 1.0, Some(([255, 255, 255], 2.0)));
        assert_eq!(f.get(10, 10), [0, 0, 255]);
        assert_eq!(f.get(10, 5), [255, 255, 255]);
        assert_eq!(f.get(0, 0), [0, 0, 0]);
        let mut g = Frame::new(7, 9, [0, 0, 0]);
        g.glyph((3.5, 4.5), '1', 1, [255, 255, 255]);
        let lit = g.as_bytes().chunks(3).filter(|p| p[0] == 255).count();
        assert_eq!(lit, 10); // the strokes of "1" in the 5×7 font
    }

    #[test]
    fn blend_mixes_colors() {
        let mut f = Frame::new(1, 1, [0, 0, 0]);
        f.blend(0, 0, [200, 100, 50], 0.5);
        assert_eq!(f.get(0, 0), [100, 50, 25]);
        f.blend(5, 5, [1, 1, 1], 1.0); // out of bounds: ignored
    }
}

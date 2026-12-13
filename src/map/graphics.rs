// SPDX-License-Identifier: AGPL-3.0-only
//! Pixel-accurate map output with terminal graphics protocols: kitty
//! graphics, iTerm2 inline images and DEC Sixel.
//!
//! The encoded image is written directly to the terminal after each frame,
//! at the map area, while the character cells underneath are left alone.

use crate::map::caps::GraphicsProtocol;
use crate::map::raster::Frame;
use base64::Engine;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use ratatui::layout::Rect;
use std::io::Write;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
/// Kitty limits each escape-sequence chunk to 4096 bytes of payload.
const KITTY_CHUNK: usize = 4096;
/// Image ids used alternately, so the new image is shown before the old
/// one is deleted (no flicker).
const KITTY_IDS: [u32; 2] = [0x4174_6c01, 0x4174_6c02];

/// Encodes frames for one protocol.
#[derive(Debug)]
pub struct GraphicsEncoder {
    protocol: GraphicsProtocol,
    kitty_slot: usize,
    kitty_visible: bool,
}

impl GraphicsEncoder {
    pub fn new(protocol: GraphicsProtocol) -> Self {
        Self { protocol, kitty_slot: 0, kitty_visible: false }
    }

    pub fn protocol(&self) -> GraphicsProtocol {
        self.protocol
    }

    /// Escape sequences drawing `frame` over the cells of `area`.
    pub fn encode(&mut self, frame: &Frame, area: Rect) -> Vec<u8> {
        let mut out = Vec::with_capacity(frame.as_bytes().len() / 2);
        out.extend_from_slice(b"\x1b7"); // save cursor
        out.extend_from_slice(format!("\x1b[{};{}H", area.y + 1, area.x + 1).as_bytes());
        match self.protocol {
            GraphicsProtocol::Kitty => self.kitty(frame, area, &mut out),
            GraphicsProtocol::Iterm2 => iterm2(frame, area, &mut out),
            GraphicsProtocol::Sixel => sixel(frame, &mut out),
        }
        out.extend_from_slice(b"\x1b8"); // restore cursor
        out
    }

    /// Escape sequences removing what this encoder drew (kitty images live
    /// outside the text and must be deleted explicitly; the other protocols
    /// draw into the cells, which are simply redrawn).
    pub fn clear(&mut self) -> Vec<u8> {
        if self.protocol == GraphicsProtocol::Kitty && self.kitty_visible {
            self.kitty_visible = false;
            let mut out = Vec::new();
            for id in KITTY_IDS {
                out.extend_from_slice(format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").as_bytes());
            }
            out
        } else {
            Vec::new()
        }
    }

    fn kitty(&mut self, frame: &Frame, area: Rect, out: &mut Vec<u8>) {
        let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
        z.write_all(frame.as_bytes()).expect("writing to memory cannot fail");
        let compressed = z.finish().expect("writing to memory cannot fail");
        let payload = B64.encode(compressed);
        let id = KITTY_IDS[self.kitty_slot];
        let previous = KITTY_IDS[1 - self.kitty_slot];
        let chunks: Vec<&[u8]> = payload.as_bytes().chunks(KITTY_CHUNK).collect();
        for (i, chunk) in chunks.iter().enumerate() {
            let more = u8::from(i + 1 < chunks.len());
            if i == 0 {
                out.extend_from_slice(
                    format!(
                        "\x1b_Ga=T,f=24,o=z,s={},v={},c={},r={},i={id},C=1,q=2,m={more};",
                        frame.width(),
                        frame.height(),
                        area.width,
                        area.height
                    )
                    .as_bytes(),
                );
            } else {
                out.extend_from_slice(format!("\x1b_Gm={more};").as_bytes());
            }
            out.extend_from_slice(chunk);
            out.extend_from_slice(b"\x1b\\");
        }
        if self.kitty_visible {
            out.extend_from_slice(format!("\x1b_Ga=d,d=I,i={previous},q=2\x1b\\").as_bytes());
        }
        self.kitty_visible = true;
        self.kitty_slot = 1 - self.kitty_slot;
    }
}

fn iterm2(frame: &Frame, area: Rect, out: &mut Vec<u8>) {
    let mut png = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    );
    image::ImageEncoder::write_image(
        encoder,
        frame.as_bytes(),
        frame.width(),
        frame.height(),
        image::ExtendedColorType::Rgb8,
    )
    .expect("encoding to memory cannot fail");
    out.extend_from_slice(
        format!(
            "\x1b]1337;File=inline=1;size={};width={};height={};preserveAspectRatio=0;doNotMoveCursor=1:",
            png.len(),
            area.width,
            area.height
        )
        .as_bytes(),
    );
    out.extend_from_slice(B64.encode(&png).as_bytes());
    out.push(0x07);
}

/// 4×4 Bayer matrix for ordered dithering, values in 0..16.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
/// Channel levels of the xterm 6×6×6 color cube.
const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
/// The cube occupies color registers 16–231, as in the xterm 256-color
/// palette: terminals that share Sixel registers with their text colors
/// keep their 16 ANSI colors, and the cube entries keep their usual values.
const FIRST_REGISTER: usize = 16;

/// Cube level for a channel value, dithered between the two nearest levels.
fn cube_level(v: u8, threshold: f32) -> usize {
    let upper = CUBE.iter().position(|&l| l >= v).unwrap_or(5);
    if upper == 0 || CUBE[upper] == v {
        return upper;
    }
    let (lo, hi) = (CUBE[upper - 1] as f32, CUBE[upper] as f32);
    if (v as f32 - lo) / (hi - lo) > threshold { upper } else { upper - 1 }
}

/// Sixel with the xterm color cube and ordered dithering: fast, and stable
/// from frame to frame (no palette flicker while panning).
fn sixel(frame: &Frame, out: &mut Vec<u8>) {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    out.extend_from_slice(format!("\x1bP0;1;0q\"1;1;{w};{h}").as_bytes());
    let percent = |level: usize| (CUBE[level] as u32 * 100 + 127) / 255;
    for i in 0..216 {
        let (r, g, b) = (i / 36, (i / 6) % 6, i % 6);
        out.extend_from_slice(
            format!("#{};2;{};{};{}", FIRST_REGISTER + i, percent(r), percent(g), percent(b)).as_bytes(),
        );
    }
    let mut index = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let p = frame.get(x as u32, y as u32);
            let threshold = (BAYER[y % 4][x % 4] as f32 + 0.5) / 16.0;
            let (r, g, b) = (cube_level(p[0], threshold), cube_level(p[1], threshold), cube_level(p[2], threshold));
            index[y * w + x] = (r * 36 + g * 6 + b) as u8;
        }
    }
    let mut masks: Vec<Option<Vec<u8>>> = vec![None; 216];
    let mut used: Vec<usize> = Vec::new();
    for band in (0..h).step_by(6) {
        for &c in &used {
            masks[c] = None;
        }
        used.clear();
        for dy in 0..6.min(h - band) {
            let row = &index[(band + dy) * w..(band + dy + 1) * w];
            for (x, &c) in row.iter().enumerate() {
                let c = c as usize;
                let mask = masks[c].get_or_insert_with(|| {
                    used.push(c);
                    vec![0u8; w]
                });
                mask[x] |= 1 << dy;
            }
        }
        for (n, &c) in used.iter().enumerate() {
            out.extend_from_slice(format!("#{}", FIRST_REGISTER + c).as_bytes());
            let mask = masks[c].as_ref().expect("used colors have masks");
            let mut x = 0;
            while x < w {
                let value = mask[x];
                let mut run = 1;
                while x + run < w && mask[x + run] == value {
                    run += 1;
                }
                let ch = 63 + value;
                if run > 3 {
                    out.extend_from_slice(format!("!{run}").as_bytes());
                    out.push(ch);
                } else {
                    out.extend(std::iter::repeat_n(ch, run));
                }
                x += run;
            }
            out.push(if n + 1 < used.len() { b'$' } else { b'-' });
        }
    }
    out.extend_from_slice(b"\x1b\\");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn sample_frame() -> Frame {
        let mut f = Frame::new(13, 7, [10, 20, 30]);
        f.set(3, 2, [255, 255, 255]);
        f
    }

    #[test]
    fn kitty_round_trips_pixels_and_alternates_ids() {
        let frame = sample_frame();
        let area = Rect::new(4, 2, 13, 4);
        let mut enc = GraphicsEncoder::new(GraphicsProtocol::Kitty);
        let first = String::from_utf8(enc.encode(&frame, area)).unwrap();
        assert!(first.starts_with("\x1b7\x1b[3;5H\x1b_Ga=T,f=24,o=z,s=13,v=7,c=13,r=4,"));
        assert!(!first.contains("a=d"), "nothing to delete yet");
        // Decode the payload back and compare with the frame.
        let mut b64 = String::new();
        for part in first.split("\x1b_G").skip(1) {
            let body = part.split_once(';').unwrap().1;
            b64.push_str(body.split("\x1b\\").next().unwrap());
        }
        let compressed = B64.decode(b64).unwrap();
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&compressed[..]).read_to_end(&mut raw).unwrap();
        assert_eq!(raw, frame.as_bytes());

        let second = String::from_utf8(enc.encode(&frame, area)).unwrap();
        assert!(second.contains(&format!("i={}", KITTY_IDS[1])));
        assert!(second.contains(&format!("a=d,d=I,i={}", KITTY_IDS[0])));
        assert!(!enc.clear().is_empty());
        assert!(enc.clear().is_empty());
    }

    #[test]
    fn kitty_chunks_large_payloads() {
        let mut frame = Frame::new(300, 300, [0, 0, 0]);
        // Noise defeats compression so several chunks are needed.
        let mut state = 12345u32;
        for y in 0..300 {
            for x in 0..300 {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                frame.set(x, y, [(state >> 16) as u8, (state >> 8) as u8, state as u8]);
            }
        }
        let out =
            String::from_utf8(GraphicsEncoder::new(GraphicsProtocol::Kitty).encode(&frame, Rect::new(0, 0, 30, 15)))
                .unwrap();
        let parts: Vec<&str> = out.split("\x1b_G").skip(1).collect();
        assert!(parts.len() > 2);
        assert!(parts[0].contains("m=1;"));
        assert!(parts.last().unwrap().starts_with("m=0;"));
        for p in &parts {
            let payload = p.split_once(';').unwrap().1.split("\x1b\\").next().unwrap();
            assert!(payload.len() <= KITTY_CHUNK);
        }
    }

    #[test]
    fn iterm2_embeds_a_png() {
        let frame = sample_frame();
        let out =
            String::from_utf8(GraphicsEncoder::new(GraphicsProtocol::Iterm2).encode(&frame, Rect::new(0, 0, 13, 4)))
                .unwrap();
        let start = out.find("\x1b]1337;File=inline=1;").unwrap();
        let data = &out[start..];
        let b64 = data.split_once(':').unwrap().1.trim_end_matches("\x1b8").trim_end_matches('\x07');
        let png = B64.decode(b64).unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), (13, 7));
        assert_eq!(decoded.get_pixel(3, 2).0, [255, 255, 255]);
    }

    #[test]
    fn cube_levels_dither_between_neighbours() {
        assert_eq!(cube_level(0, 0.5), 0);
        assert_eq!(cube_level(255, 0.5), 5);
        assert_eq!(cube_level(95, 0.9), 1);
        // 115 is halfway between 95 and 135.
        assert_eq!(cube_level(115, 0.4), 2);
        assert_eq!(cube_level(115, 0.6), 1);
    }

    #[test]
    fn sixel_structure() {
        let frame = sample_frame();
        let out =
            String::from_utf8(GraphicsEncoder::new(GraphicsProtocol::Sixel).encode(&frame, Rect::new(0, 0, 13, 4)))
                .unwrap();
        assert!(out.contains("\x1bP0;1;0q\"1;1;13;7"));
        // Registers 0-15 (the ANSI colors in some terminals) are never set.
        assert!(out.contains("#231;2;100;100;100"));
        assert!(out.contains("#16;2;0;0;0"));
        assert!(!out.contains("#15;2"));
        // 7 rows need two bands, each ending with "-".
        let body = out.split("\x1bP").nth(1).unwrap();
        assert_eq!(body.matches('-').count(), 2);
        assert!(body.ends_with("\x1b\\\x1b8"));
        // The white pixel uses the white cube entry.
        assert!(body.contains("#231"));
        // Sixel data characters are all in the valid range.
        let data_start = body.rfind("#231;2;100;100;100").unwrap() + 18;
        for ch in body[data_start..].chars() {
            assert!(ch.is_ascii() && !ch.is_ascii_control() || ch == '\x1b', "{ch:?}");
        }
    }
}

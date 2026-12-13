// SPDX-License-Identifier: AGPL-3.0-only
//! Character-cell map output: Unicode half blocks (two pixels per cell) in
//! 24-bit, 256 or 16 colors, and the color quantizers shared by the
//! interface. (The ASCII map is drawn from vector data, see `ascii.rs`.)

use crate::map::caps::ColorDepth;
use crate::map::raster::{Frame, Rgb};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

/// Maps an RGB color to what the terminal can display.
pub fn to_color(c: Rgb, depth: ColorDepth) -> Color {
    match depth {
        ColorDepth::Truecolor => Color::Rgb(c[0], c[1], c[2]),
        ColorDepth::Ansi256 => Color::Indexed(xterm256(c)),
        ColorDepth::Ansi16 => ansi16(c),
        ColorDepth::Mono => Color::Reset,
    }
}

/// Nearest entry of the xterm 256-color palette (6×6×6 cube or gray ramp).
pub fn xterm256(c: Rgb) -> u8 {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let level = |v: u8| -> usize {
        match v {
            0..=47 => 0,
            48..=114 => 1,
            _ => ((v as usize - 35) / 40).min(5),
        }
    };
    let (r, g, b) = (level(c[0]), level(c[1]), level(c[2]));
    let cube = [LEVELS[r], LEVELS[g], LEVELS[b]];
    let avg = (c[0] as i32 + c[1] as i32 + c[2] as i32) / 3;
    let gray_step = ((avg - 8 + 5) / 10).clamp(0, 23);
    let gray = 8 + 10 * gray_step;
    let dist = |p: [i32; 3]| {
        let d = [p[0] - c[0] as i32, p[1] - c[1] as i32, p[2] - c[2] as i32];
        2 * d[0] * d[0] + 4 * d[1] * d[1] + 3 * d[2] * d[2]
    };
    if dist([gray, gray, gray]) < dist(cube) { 232 + gray_step as u8 } else { 16 + (36 * r + 6 * g + b) as u8 }
}

/// Hue (degrees), saturation and value of a color, each in natural ranges.
fn hsv(c: Rgb) -> (f32, f32, f32) {
    let [r, g, b] = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let saturation = if max == 0.0 { 0.0 } else { delta / max };
    (hue, saturation, max)
}

fn luminance(c: Rgb) -> f32 {
    (0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32) / 255.0
}

/// 16-color mapping that keeps hues (water stays blue, parks green) rather
/// than collapsing pastel map colors to gray.
pub fn ansi16(c: Rgb) -> Color {
    let (h, s, v) = hsv(c);
    let l = luminance(c);
    if s < 0.18 || v < 0.15 {
        // Fixed bands chosen from the Mapbox palettes: on light styles roads
        // (white) / land (~0.91) / buildings (~0.86) fall in different bands,
        // on dark styles land (~0.2) and roads (~0.3–0.5) do.
        return match l {
            l if l < 0.25 => Color::Black,
            l if l < 0.885 => Color::DarkGray,
            l if l < 0.975 => Color::Gray,
            _ => Color::White,
        };
    }
    let bright = l > 0.55;
    let (normal, light) = match h {
        h if !(30.0..330.0).contains(&h) => (Color::Red, Color::LightRed),
        h if h < 75.0 => (Color::Yellow, Color::LightYellow),
        h if h < 160.0 => (Color::Green, Color::LightGreen),
        h if h < 200.0 => (Color::Cyan, Color::LightCyan),
        h if h < 265.0 => (Color::Blue, Color::LightBlue),
        _ => (Color::Magenta, Color::LightMagenta),
    };
    if bright { light } else { normal }
}

/// Draws the frame with "▀": foreground is the upper pixel, background the
/// lower one. The frame must be `area.width` × `2·area.height` pixels.
pub fn halfblock(frame: &Frame, area: Rect, buf: &mut Buffer, depth: ColorDepth) {
    for row in 0..area.height.min((frame.height() / 2) as u16) {
        for col in 0..area.width.min(frame.width() as u16) {
            let top = frame.get(col as u32, row as u32 * 2);
            let bottom = frame.get(col as u32, row as u32 * 2 + 1);
            if let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) {
                cell.set_symbol("▀").set_fg(to_color(top, depth)).set_bg(to_color(bottom, depth));
            }
        }
    }
}

pub fn average(a: Rgb, b: Rgb) -> Rgb {
    [
        ((a[0] as u16 + b[0] as u16) / 2) as u8,
        ((a[1] as u16 + b[1] as u16) / 2) as u8,
        ((a[2] as u16 + b[2] as u16) / 2) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xterm256_palette() {
        assert_eq!(xterm256([0, 0, 0]), 16);
        assert_eq!(xterm256([255, 255, 255]), 231);
        assert_eq!(xterm256([255, 0, 0]), 196);
        assert_eq!(xterm256([128, 128, 128]), 244);
        assert_eq!(xterm256([95, 135, 175]), 16 + 36 + 2 * 6 + 3);
    }

    #[test]
    fn ansi16_keeps_map_hues() {
        assert_eq!(ansi16([0x75, 0xcf, 0xf0]), Color::LightCyan); // water
        assert_eq!(ansi16([0xa8, 0xd8, 0x8c]), Color::LightGreen); // park
        // streets-v12: roads, land and buildings stay distinct.
        assert_eq!(ansi16([0xff, 0xff, 0xff]), Color::White);
        assert_eq!(ansi16([0xec, 0xe7, 0xe4]), Color::Gray);
        assert_eq!(ansi16([0xda, 0xdc, 0xe2]), Color::DarkGray);
        // dark-v11 land versus roads.
        assert_eq!(ansi16([0x34, 0x33, 0x32]), Color::Black);
        assert_eq!(ansi16([0x60, 0x60, 0x60]), Color::DarkGray);
        assert_eq!(ansi16([0xe0, 0x40, 0x40]), Color::Red);
    }

    #[test]
    fn halfblock_uses_two_pixels_per_cell() {
        let mut frame = Frame::new(2, 4, [0, 0, 0]);
        frame.set(1, 0, [255, 0, 0]);
        frame.set(1, 1, [0, 0, 255]);
        let area = Rect::new(0, 0, 2, 2);
        let mut buf = Buffer::empty(area);
        halfblock(&frame, area, &mut buf, ColorDepth::Truecolor);
        let cell = &buf[(1, 0)];
        assert_eq!(cell.symbol(), "▀");
        assert_eq!(cell.fg, Color::Rgb(255, 0, 0));
        assert_eq!(cell.bg, Color::Rgb(0, 0, 255));
        assert_eq!(buf[(0, 1)].fg, Color::Rgb(0, 0, 0));
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Text maps, drawn from Mapbox Streets vector tiles.
//!
//! Raster tiles cannot be shown legibly with characters: their labels and
//! icons become noise. Text maps are drawn from the map data itself, with
//! one of two character sets:
//!
//! - **Braille** ([`Charset::Braille`]): every cell holds 2×4 dots. Roads,
//!   railways, paths, rivers and borders are lines of dots, colored by
//!   class; water, woods, parks and buildings are background colors, with
//!   block characters where their edge crosses a cell.
//! - **ASCII** ([`Charset::Ascii`]): one symbol per cell: roads as `-` `|`
//!   `/` `\` `+`, paths `.`, railways `#`, water `~`, vegetation `,`,
//!   buildings `:`.
//!
//! With both, the names of places, waters, streets, stations and points of
//! interest are written as text, and road numbers as shields.

use crate::map::mvt::{Feature, GeomType, Layer, VectorTile};
use crate::map::projection::TileId;
use crate::map::raster::{Rgb, clip_segment};
use crate::map::viewport::ScreenTransform;
use crate::utils::LatLon;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The characters a map is drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charset {
    Ascii,
    Braille,
}

impl Charset {
    /// Dots per cell, across and down.
    fn dots(self) -> (i64, i64) {
        match self {
            Charset::Ascii => (1, 1),
            Charset::Braille => (2, 4),
        }
    }
}

/// One character cell of the map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgb,
    /// Background color; `None` (maps without colors) leaves the terminal's.
    pub bg: Option<Rgb>,
    pub bold: bool,
}

/// A piece of text written over the cells: a name, a marker or a shield.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub col: u16,
    pub row: u16,
    pub text: String,
    pub fg: Rgb,
    /// `None` keeps the background of the cells underneath.
    pub bg: Option<Rgb>,
    pub bold: bool,
}

/// A rendered map: `cols × rows` cells and the texts written over them.
#[derive(Debug, Clone, PartialEq)]
pub struct TextMap {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Cell>,
    pub texts: Vec<Text>,
}

impl TextMap {
    pub fn get(&self, col: usize, row: usize) -> Option<Cell> {
        (col < self.cols).then(|| self.cells.get(row * self.cols + col).copied()).flatten()
    }

    /// The map as plain text, one line per row (for tests and debugging).
    pub fn text(&self) -> Vec<String> {
        let mut grid: Vec<Vec<char>> =
            (0..self.rows).map(|r| (0..self.cols).map(|c| self.cells[r * self.cols + c].ch).collect()).collect();
        for t in &self.texts {
            let mut col = t.col as usize;
            for ch in t.text.chars() {
                let width = ch.width().unwrap_or(0);
                if width == 0 {
                    continue;
                }
                if let Some(cell) = grid.get_mut(t.row as usize).and_then(|row| row.get_mut(col)) {
                    *cell = ch;
                }
                col += width;
            }
        }
        grid.into_iter().map(|row| row.into_iter().collect()).collect()
    }
}

/// What covers the ground, in increasing precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
enum Ground {
    Land,
    Sand,
    Ice,
    Wood,
    Park,
    Building,
    Water,
}

const GROUNDS: usize = 7;

/// Background colors of the areas, and the colors of their textures (the
/// symbols filling them on ASCII maps).
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    grounds: [Rgb; GROUNDS],
    textures: [Rgb; GROUNDS],
}

impl Palette {
    /// For 24-bit terminals: a dark map.
    pub const TRUECOLOR: Palette = Palette {
        grounds: [[24, 27, 33], [60, 54, 38], [84, 96, 106], [18, 47, 34], [25, 62, 41], [44, 47, 58], [15, 46, 84]],
        textures: [
            [24, 27, 33],
            [120, 110, 80],
            [150, 165, 175],
            [56, 118, 78],
            [70, 145, 92],
            [98, 102, 118],
            [66, 122, 196],
        ],
    };

    /// For 256- and 16-color terminals: the same map with colors that exist
    /// in the xterm palette, so that they are not rounded to gray.
    pub const INDEXED: Palette = Palette {
        grounds: [[28, 28, 28], [95, 95, 0], [95, 135, 135], [0, 95, 0], [0, 95, 0], [48, 48, 48], [0, 0, 95]],
        textures: [
            [28, 28, 28],
            [175, 175, 95],
            [175, 215, 215],
            [95, 175, 95],
            [95, 215, 95],
            [128, 128, 128],
            [95, 135, 215],
        ],
    };

    fn ground(&self, g: Ground) -> Rgb {
        self.grounds[g as usize]
    }

    fn texture(&self, g: Ground) -> Rgb {
        self.textures[g as usize]
    }
}

// Lines, in increasing precedence: where several cross a cell, the highest
// gives its color.
const BORDER_MINOR: u8 = 1;
const BORDER: u8 = 2;
const WATERWAY: u8 = 3;
const FERRY: u8 = 4;
const RAIL: u8 = 5;
const PATH: u8 = 6;
const SERVICE: u8 = 7;
const STREET: u8 = 8;
const TERTIARY: u8 = 9;
const SECONDARY: u8 = 10;
const PRIMARY: u8 = 11;
const TRUNK: u8 = 12;
const MOTORWAY: u8 = 13;
/// Lines of the overlay (routes, tracks) are numbered from here.
const OVERLAY_BASE: u8 = 32;
const MAX_OVERLAYS: usize = 200;

const LINE_COLORS: [Rgb; 14] = [
    [0, 0, 0],
    [122, 98, 146],
    [216, 128, 224],
    [74, 136, 208],
    [66, 112, 176],
    [156, 150, 172],
    [188, 162, 122],
    [130, 134, 148],
    [182, 186, 200],
    [226, 230, 238],
    [244, 232, 172],
    [250, 208, 104],
    [255, 170, 96],
    [255, 128, 88],
];

// Directions of the roads crossing a cell of an ASCII map, as bits: one
// direction gives a line glyph, several a junction.
const DIR_H: u8 = 1;
const DIR_V: u8 = 2;
/// Rising to the right: `/`.
const DIR_SLASH: u8 = 4;
/// Falling to the right: `\`.
const DIR_BACKSLASH: u8 = 8;

/// Braille dot of each position in a cell (rows, then columns).
const BRAILLE_BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
/// Block characters by quadrants set: upper left 1, upper right 2, lower
/// left 4, lower right 8.
const QUADRANTS: [char; 16] = [' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█'];

const PLACE: Rgb = [255, 255, 255];
const PLACE_MINOR: Rgb = [224, 226, 234];
const SUBDIVISION: Rgb = [178, 184, 202];
const STATE: Rgb = [170, 158, 196];
const WATER_LABEL: Rgb = [130, 186, 255];
const LANDFORM_LABEL: Rgb = [206, 192, 162];
const AIRPORT_LABEL: Rgb = [204, 194, 250];
const TRANSIT: Rgb = [110, 202, 255];
const BUS: Rgb = [142, 176, 206];
const ROAD_NAME: Rgb = [198, 202, 212];
const ROAD_NAME_MAJOR: Rgb = [242, 230, 180];

/// Rendering options.
#[derive(Debug, Clone)]
pub struct Options<'a> {
    /// Display zoom level (decides how many details are shown).
    pub zoom: f64,
    /// Property holding names in the wanted language (`name_en`), with
    /// `name` as fallback.
    pub name_key: &'a str,
    /// The terminal shows Unicode; otherwise names are folded to ASCII.
    pub unicode: bool,
    pub charset: Charset,
    /// Colors of the areas; `None` for terminals without colors, where
    /// areas are filled with symbols instead.
    pub palette: Option<&'a Palette>,
}

/// What a line of the overlay is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKind {
    /// The selected route.
    Route,
    /// Another route offered.
    Alternative,
    /// A track loaded from a file.
    Track,
    /// The circle within which the position lies.
    Accuracy,
}

/// A line drawn above the map's own: a route, a track, the circle around
/// the position.
#[derive(Debug, Clone)]
pub struct OverlayLine<'a> {
    pub points: &'a [LatLon],
    pub color: Rgb,
    pub kind: OverlayKind,
}

/// A color light enough to be read on the dark map.
pub fn visible_on_dark(c: Rgb) -> Rgb {
    let luminance = 0.2126 * f64::from(c[0]) + 0.7152 * f64::from(c[1]) + 0.0722 * f64::from(c[2]);
    if luminance >= 120.0 { c } else { lighten(c, ((120.0 - luminance) / 160.0).clamp(0.25, 0.7)) }
}

fn lighten(c: Rgb, t: f64) -> Rgb {
    let mix = |v: u8| (f64::from(v) + (255.0 - f64::from(v)) * t).round() as u8;
    [mix(c[0]), mix(c[1]), mix(c[2])]
}

struct Label {
    /// Group, then rank within it: lower is placed first.
    priority: (u8, i64),
    text: String,
    /// Cell of the anchor point.
    at: (i64, i64),
    marker: Option<(char, Rgb)>,
    fg: Rgb,
    /// Shields have their own background.
    bg: Option<Rgb>,
    bold: bool,
}

/// The cells of the roads sharing a name (roads come in short pieces).
struct NamedRoad {
    class: u8,
    cells: HashSet<(i64, i64)>,
}

/// How a line is drawn with dots.
#[derive(Debug, Clone, Copy)]
struct Stroke {
    /// Dots on, and period, along the line's main axis.
    dash: Option<(i64, i64)>,
    /// Two dots wide.
    wide: bool,
}

const SOLID: Stroke = Stroke { dash: None, wide: false };

/// A dot along a line.
struct Step {
    x: i64,
    y: i64,
    /// Direction of the segment (for ASCII glyphs).
    dir: u8,
    /// The segment is closer to horizontal than to vertical.
    flat: bool,
}

struct Canvas<'a> {
    cols: i64,
    rows: i64,
    /// Dots per cell.
    dx: i64,
    dy: i64,
    /// Size of the dot grid.
    w: i64,
    h: i64,
    /// Dots per raster pixel of the transform.
    kx: f64,
    ky: f64,
    /// Zoom used to decide which lines are shown: dots are finer than
    /// cells, so braille maps show each class one level earlier.
    detail: f64,
    ground: Vec<Ground>,
    line: Vec<u8>,
    /// Direction bits of the roads in each cell (ASCII).
    dir: Vec<u8>,
    labels: Vec<Label>,
    roads: HashMap<String, NamedRoad>,
    overlays: Vec<(Rgb, OverlayKind)>,
    t: &'a ScreenTransform,
    options: &'a Options<'a>,
}

/// Class and first zoom level (of an ASCII map) of a road.
fn road_class(class: &str) -> Option<(u8, f64)> {
    Some(match class {
        "motorway" => (MOTORWAY, 0.0),
        "motorway_link" => (MOTORWAY, 12.0),
        "trunk" => (TRUNK, 8.0),
        "trunk_link" => (TRUNK, 12.0),
        "primary" => (PRIMARY, 10.0),
        "primary_link" => (PRIMARY, 13.0),
        "secondary" => (SECONDARY, 13.0),
        "secondary_link" => (SECONDARY, 14.0),
        "tertiary" => (TERTIARY, 15.0),
        "tertiary_link" => (TERTIARY, 16.0),
        "street" | "street_limited" | "pedestrian" => (STREET, 16.0),
        "service" => (SERVICE, 17.0),
        "track" | "path" => (PATH, 17.0),
        "ferry" => (FERRY, 8.0),
        "major_rail" => (RAIL, 10.0),
        "minor_rail" => (RAIL, 13.0),
        "service_rail" => (RAIL, 16.0),
        _ => return None,
    })
}

fn landuse_ground(class: &str) -> Option<Ground> {
    Some(match class {
        "park" | "pitch" | "cemetery" | "grass" | "wetland" | "wetland_noveg" => Ground::Park,
        "wood" | "scrub" => Ground::Wood,
        "sand" => Ground::Sand,
        "glacier" => Ground::Ice,
        _ => return None,
    })
}

fn poi_color(class: &str) -> Rgb {
    match class {
        "food_and_drink" => [245, 150, 70],
        "food_and_drink_stores" | "store_like" | "commercial_services" => [236, 120, 166],
        "lodging" => [176, 142, 240],
        "arts_and_entertainment" => [240, 112, 190],
        "education" => [204, 172, 130],
        "medical" => [240, 96, 96],
        "park_like" => [112, 202, 122],
        "sport_and_leisure" => [84, 202, 182],
        "historic" | "landmark" | "religion" => [216, 186, 136],
        "motorist" => [122, 162, 240],
        "public_facilities" | "building" => [172, 182, 202],
        _ => [250, 205, 100],
    }
}

/// Background and text colors of a road shield, from Mapbox's description
/// of it (`rectangle-red`, `us-interstate`, …) and the road's class.
fn shield_colors(shield: &str, text: &str, class: u8) -> (Rgb, Rgb) {
    const WHITE: Rgb = [255, 255, 255];
    const BLACK: Rgb = [16, 16, 20];
    let bg = if shield.contains("red") {
        [196, 44, 44]
    } else if shield.contains("yellow") {
        [244, 202, 64]
    } else if shield.contains("green") {
        [38, 132, 72]
    } else if shield.contains("blue") || shield.contains("interstate") {
        [44, 84, 180]
    } else if shield.contains("orange") {
        [236, 142, 44]
    } else if shield.contains("brown") {
        [132, 92, 60]
    } else if class >= TRUNK {
        [196, 70, 52]
    } else {
        [232, 232, 236]
    };
    let light = 0.2126 * f64::from(bg[0]) + 0.7152 * f64::from(bg[1]) + 0.0722 * f64::from(bg[2]) > 140.0;
    let fg = match text {
        "white" => WHITE,
        "black" => BLACK,
        _ if light => BLACK,
        _ => WHITE,
    };
    // Never the same shade twice.
    if (fg == WHITE) == light { (bg, if light { BLACK } else { WHITE }) } else { (bg, fg) }
}

impl Canvas<'_> {
    fn dot_index(&self, x: i64, y: i64) -> Option<usize> {
        ((0..self.w).contains(&x) && (0..self.h).contains(&y)).then(|| (y * self.w + x) as usize)
    }

    fn cell_index(&self, col: i64, row: i64) -> Option<usize> {
        ((0..self.cols).contains(&col) && (0..self.rows).contains(&row)).then(|| (row * self.cols + col) as usize)
    }

    fn braille(&self) -> bool {
        self.options.charset == Charset::Braille
    }

    /// Dot coordinates (fractional) of a tile point.
    fn to_dots(&self, tile: TileId, extent: u32, offset: f64, p: (i32, i32)) -> (f64, f64) {
        let n = (1u64 << tile.z) as f64;
        let x = (tile.x as f64 + p.0 as f64 / extent as f64) / n - offset;
        let y = (tile.y as f64 + p.1 as f64 / extent as f64) / n;
        let (sx, sy) = self.t.norm_to_screen(x, y);
        (sx * self.kx, sy * self.ky)
    }

    fn project(&self, f: &Feature, tile: TileId, extent: u32, offset: f64) -> Vec<Vec<(f64, f64)>> {
        f.parts.iter().map(|part| part.iter().map(|p| self.to_dots(tile, extent, offset, *p)).collect()).collect()
    }

    /// Cell of a point feature, if it is on the map.
    fn point_cell(&self, f: &Feature, tile: TileId, extent: u32, offset: f64) -> Option<(i64, i64)> {
        let p = f.parts.first()?.first()?;
        let (x, y) = self.to_dots(tile, extent, offset, *p);
        let cell = ((x / self.dx as f64).floor() as i64, (y / self.dy as f64).floor() as i64);
        self.cell_index(cell.0, cell.1).map(|_| cell)
    }

    /// Fills polygon rings (even-odd), dot by dot.
    fn fill(&mut self, rings: &[Vec<(f64, f64)>], ground: Ground) {
        let ys = rings.iter().flatten().map(|p| p.1);
        let (min_y, max_y) = ys.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), y| (a.min(y), b.max(y)));
        if !min_y.is_finite() {
            return;
        }
        let first = (min_y.floor() as i64).max(0);
        let last = (max_y.ceil() as i64).min(self.h - 1);
        let mut crossings = Vec::new();
        for row in first..=last {
            let yc = row as f64 + 0.5;
            crossings.clear();
            for ring in rings {
                for w in ring.windows(2) {
                    let (a, b) = (w[0], w[1]);
                    if (a.1 <= yc) != (b.1 <= yc) {
                        crossings.push(a.0 + (yc - a.1) * (b.0 - a.0) / (b.1 - a.1));
                    }
                }
            }
            crossings.sort_by(f64::total_cmp);
            for pair in crossings.as_chunks::<2>().0 {
                let start = ((pair[0] - 0.5).ceil() as i64).max(0);
                let end = ((pair[1] - 0.5).floor() as i64).min(self.w - 1);
                for col in start..=end {
                    let i = (row * self.w + col) as usize;
                    if ground > self.ground[i] {
                        self.ground[i] = ground;
                    }
                }
            }
        }
    }

    /// Dots along a polyline (clipped to the map), without repeats.
    fn trace(&self, points: &[(f64, f64)]) -> Vec<Step> {
        let mut out: Vec<Step> = Vec::new();
        for w in points.windows(2) {
            let Some((a, b)) = clip_segment(w[0], w[1], self.w as f64, self.h as f64, 1.0) else { continue };
            let dir = direction(w[0], w[1]);
            let flat = (w[1].0 - w[0].0).abs() >= (w[1].1 - w[0].1).abs();
            let (mut x0, mut y0) = (a.0.floor() as i64, a.1.floor() as i64);
            let (x1, y1) = (b.0.floor() as i64, b.1.floor() as i64);
            let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
            let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
            let mut err = dx + dy;
            loop {
                if self.dot_index(x0, y0).is_some() && out.last().is_none_or(|s| (s.x, s.y) != (x0, y0)) {
                    out.push(Step { x: x0, y: y0, dir, flat });
                }
                if x0 == x1 && y0 == y1 {
                    break;
                }
                let e2 = 2 * err;
                if e2 >= dy {
                    err += dy;
                    x0 += sx;
                }
                if e2 <= dx {
                    err += dx;
                    y0 += sy;
                }
            }
        }
        out
    }

    fn plot(&mut self, x: i64, y: i64, id: u8) {
        if let Some(i) = self.dot_index(x, y)
            && id > self.line[i]
        {
            self.line[i] = id;
        }
    }

    /// Draws a line; returns the cells it passes, in order.
    fn stroke(&mut self, points: &[(f64, f64)], id: u8, style: Stroke) -> Vec<(i64, i64)> {
        let braille = self.braille();
        // Dashes are counted from the map's corner, not from the start of
        // the line, so that pieces of the same line agree.
        let dash = if braille {
            style.dash
        } else {
            // On ASCII maps only the faintest lines are thinned out.
            let faint = matches!(id, BORDER | BORDER_MINOR | FERRY)
                || self.overlay(id).is_some_and(|o| o.1 == OverlayKind::Accuracy);
            faint.then_some((1, 2))
        };
        let directed = (SERVICE..=MOTORWAY).contains(&id);
        let mut cells: Vec<(i64, i64)> = Vec::new();
        for step in self.trace(points) {
            let cell = (step.x / self.dx, step.y / self.dy);
            let entered = cells.last() != Some(&cell);
            if entered {
                cells.push(cell);
            }
            let on = dash.is_none_or(|(on, period)| (if step.flat { step.x } else { step.y }).rem_euclid(period) < on);
            if !on {
                continue;
            }
            self.plot(step.x, step.y, id);
            if style.wide && braille {
                if step.flat {
                    self.plot(step.x, step.y + 1, id);
                } else {
                    self.plot(step.x + 1, step.y, id);
                }
            }
            // The first segment to reach a cell gives a line its direction
            // there; other lines add theirs (a junction).
            if !braille
                && directed
                && entered
                && let Some(i) = self.cell_index(cell.0, cell.1)
            {
                self.dir[i] |= step.dir;
            }
        }
        cells
    }

    fn stroke_style(&self, id: u8) -> Stroke {
        match id {
            BORDER_MINOR => Stroke { dash: Some((2, 4)), wide: false },
            FERRY => Stroke { dash: Some((2, 4)), wide: false },
            RAIL => Stroke { dash: Some((3, 5)), wide: false },
            PATH => Stroke { dash: Some((1, 2)), wide: false },
            MOTORWAY | TRUNK if self.options.zoom >= 12.0 => Stroke { dash: None, wide: true },
            _ => SOLID,
        }
    }

    /// A feature's name in the wanted language, fit for the terminal.
    fn name(&self, f: &Feature) -> Option<String> {
        let name = f.str(self.options.name_key).or_else(|| f.str("name"))?;
        self.clean(name, 24)
    }

    fn clean(&self, text: &str, max: usize) -> Option<String> {
        let text: String = text.chars().filter(|c| !c.is_control() && c.width().unwrap_or(0) > 0).collect();
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let text = if self.options.unicode { text.to_owned() } else { ascii_fold(text) };
        // A name in a script that cannot be shown says nothing.
        let unknown = text.chars().filter(|c| *c == '?').count();
        if !self.options.unicode && unknown * 2 > text.chars().count() {
            return None;
        }
        Some(truncate(&text, max, self.options.unicode))
    }

    fn layer(&mut self, name: &str, layer: &Layer, tile: TileId, offset: f64) {
        let extent = layer.extent;
        for f in &layer.features {
            match (name, f.kind) {
                ("water", GeomType::Polygon) => {
                    let rings = self.project(f, tile, extent, offset);
                    self.fill(&rings, Ground::Water);
                }
                ("landuse" | "landuse_overlay", GeomType::Polygon) => {
                    if let Some(ground) = landuse_ground(f.str("class").unwrap_or_default()) {
                        let rings = self.project(f, tile, extent, offset);
                        self.fill(&rings, ground);
                    }
                }
                ("building", GeomType::Polygon) => {
                    if self.detail >= 18.0 && f.str("underground") != Some("true") {
                        let rings = self.project(f, tile, extent, offset);
                        self.fill(&rings, Ground::Building);
                    }
                }
                ("admin", GeomType::Line) => self.border(f, tile, extent, offset),
                ("waterway", GeomType::Line) => {
                    let min_zoom = match f.str("class").unwrap_or_default() {
                        "river" | "canal" => 9.0,
                        "stream" => 14.0,
                        _ => 16.0,
                    };
                    if self.detail >= min_zoom {
                        for part in self.project(f, tile, extent, offset) {
                            self.stroke(&part, WATERWAY, SOLID);
                        }
                    }
                }
                ("road", GeomType::Line) => self.road(f, tile, extent, offset),
                ("road", GeomType::Point) => self.shield_point(f, tile, extent, offset),
                ("place_label", GeomType::Point) => self.place(f, tile, extent, offset),
                ("natural_label", GeomType::Point | GeomType::Line) => self.natural(f, tile, extent, offset),
                ("airport_label", GeomType::Point) => self.airport(f, tile, extent, offset),
                ("transit_stop_label", GeomType::Point) => self.transit_stop(f, tile, extent, offset),
                ("poi_label", GeomType::Point) => self.poi(f, tile, extent, offset),
                _ => {}
            }
        }
    }

    fn border(&mut self, f: &Feature, tile: TileId, extent: u32, offset: f64) {
        // Borders at sea are not drawn, and of disputed borders only the
        // version shown to all (or, as Mapbox does by default, the US one).
        let worldview = f.str("worldview").unwrap_or("all");
        if f.str("maritime") == Some("true") || !(worldview == "all" || worldview.split(',').any(|w| w == "US")) {
            return;
        }
        let (id, min_zoom) = match f.number("admin_level").unwrap_or(0.0) as i64 {
            0 => (BORDER, 0.0),
            1 => (BORDER_MINOR, 5.0),
            _ => (BORDER_MINOR, 9.0),
        };
        if self.options.zoom < min_zoom {
            return;
        }
        let style = self.stroke_style(id);
        for part in self.project(f, tile, extent, offset) {
            self.stroke(&part, id, style);
        }
    }

    fn road(&mut self, f: &Feature, tile: TileId, extent: u32, offset: f64) {
        let Some((id, min_zoom)) = road_class(f.str("class").unwrap_or_default()) else { return };
        if self.detail < min_zoom {
            return;
        }
        // Tunnels: only those of main roads are shown, dashed.
        let tunnel = f.str("structure") == Some("tunnel");
        if tunnel && id < SECONDARY {
            return;
        }
        let style = if tunnel { Stroke { dash: Some((2, 4)), wide: false } } else { self.stroke_style(id) };
        let mut cells = Vec::new();
        for part in self.project(f, tile, extent, offset) {
            cells.extend(self.stroke(&part, id, style));
        }
        if cells.is_empty() {
            return;
        }
        if id >= STREET
            && let Some(name) = self.name(f)
        {
            let road = self.roads.entry(name).or_insert_with(|| NamedRoad { class: id, cells: HashSet::new() });
            road.class = road.class.max(id);
            road.cells.extend(cells.iter().copied());
        }
        if id >= SECONDARY {
            self.shield(f, cells[cells.len() / 2], id);
        }
    }

    /// The number of a main road, as a shield.
    fn shield(&mut self, f: &Feature, at: (i64, i64), class: u8) {
        let Some(text) = f.str("ref").and_then(|r| self.clean(r, 9)) else { return };
        let (bg, fg) =
            shield_colors(f.str("shield").unwrap_or_default(), f.str("shield_text_color").unwrap_or_default(), class);
        self.labels.push(Label {
            priority: (2, i64::from(MOTORWAY - class.min(MOTORWAY))),
            text,
            at,
            marker: None,
            fg,
            bg: Some(bg),
            bold: true,
        });
    }

    /// At low zoom levels Mapbox gives the places of shields as points.
    fn shield_point(&mut self, f: &Feature, tile: TileId, extent: u32, offset: f64) {
        let Some((id, _)) = road_class(f.str("class").unwrap_or_default()) else { return };
        if id >= SECONDARY
            && f.str("ref").is_some()
            && let Some(at) = self.point_cell(f, tile, extent, offset)
        {
            self.shield(f, at, id);
        }
    }

    fn place(&mut self, f: &Feature, tile: TileId, extent: u32, offset: f64) {
        let zoom = self.options.zoom;
        let rank = f.number("symbolrank").unwrap_or(20.0) as i64;
        let (fg, bold, upper) = match f.str("class").unwrap_or_default() {
            "country" if zoom < 7.0 => (PLACE, true, true),
            "state" if (4.0..9.0).contains(&zoom) => (STATE, false, true),
            "settlement" if rank <= 13 => (PLACE, true, false),
            "settlement" => (PLACE_MINOR, false, false),
            "settlement_subdivision" => (SUBDIVISION, false, false),
            _ => return,
        };
        let Some(at) = self.point_cell(f, tile, extent, offset) else { return };
        let Some(mut text) = self.name(f) else { return };
        if upper {
            text = text.to_uppercase();
        }
        self.labels.push(Label { priority: (0, rank), text, at, marker: None, fg, bg: None, bold });
    }

    fn natural(&mut self, f: &Feature, tile: TileId, extent: u32, offset: f64) {
        let rank = f.number("filterrank").unwrap_or(5.0) as i64;
        if rank > 3 && self.options.zoom < 15.0 {
            return;
        }
        let at = match f.kind {
            GeomType::Point => self.point_cell(f, tile, extent, offset),
            // Rivers: the middle of what is visible.
            _ => {
                let steps: Vec<Step> =
                    self.project(f, tile, extent, offset).iter().flat_map(|part| self.trace(part)).collect();
                steps.get(steps.len() / 2).map(|s| (s.x / self.dx, s.y / self.dy))
            }
        };
        let (Some(at), Some(text)) = (at, self.name(f)) else { return };
        let watery = !matches!(f.str("class").unwrap_or_default(), "landform" | "glacier" | "wetland");
        let peak = f.str("maki") == Some("mountain");
        let fg = if watery { WATER_LABEL } else { LANDFORM_LABEL };
        let marker = peak.then_some((if self.options.unicode && self.braille() { '▲' } else { '^' }, LANDFORM_LABEL));
        self.labels.push(Label { priority: (1, rank), text, at, marker, fg, bg: None, bold: false });
    }

    fn airport(&mut self, f: &Feature, tile: TileId, extent: u32, offset: f64) {
        let zoom = self.options.zoom;
        if zoom < 9.0 {
            return;
        }
        let Some(at) = self.point_cell(f, tile, extent, offset) else { return };
        // The code from afar, the name from nearby.
        let code = f.str("ref").filter(|_| zoom < 11.5).and_then(|r| self.clean(r, 6));
        let Some(text) = code.or_else(|| self.name(f)) else { return };
        let rank = f.number("sizerank").unwrap_or(16.0) as i64;
        self.labels.push(Label {
            priority: (2, rank),
            text,
            at,
            marker: None,
            fg: AIRPORT_LABEL,
            bg: None,
            bold: true,
        });
    }

    fn transit_stop(&mut self, f: &Feature, tile: TileId, extent: u32, offset: f64) {
        let (min_zoom, fg, big) = match f.str("mode").unwrap_or_default() {
            "rail" => (12.0, TRANSIT, true),
            "metro_rail" | "light_rail" | "tram" | "monorail" | "funicular" | "ferry" => (14.5, TRANSIT, true),
            "bus" => (17.0, BUS, false),
            _ => return,
        };
        if self.options.zoom < min_zoom || f.str("stop_type") == Some("entrance") {
            return;
        }
        let Some(at) = self.point_cell(f, tile, extent, offset) else { return };
        let Some(text) = self.name(f) else { return };
        let marker = match (self.options.unicode && self.braille(), big) {
            (true, true) => '▣',
            (true, false) => '▫',
            (false, _) => 'o',
        };
        let rank = f.number("filterrank").unwrap_or(5.0) as i64;
        self.labels.push(Label {
            priority: (if big { 3 } else { 5 }, rank),
            text,
            at,
            marker: Some((marker, fg)),
            fg,
            bg: None,
            bold: false,
        });
    }

    fn poi(&mut self, f: &Feature, tile: TileId, extent: u32, offset: f64) {
        // Mapbox ranks the points of interest of each tile from 0 (shown
        // first) to 5, for an even density at every zoom level. Past the
        // most detailed tiles, more ranks are shown.
        let zoom = self.options.zoom;
        let max_rank = match zoom {
            z if z < 13.0 => return,
            z if z < 16.0 => 1,
            z if z < 17.0 => 2,
            z if z < 18.0 => 3,
            z if z < 19.0 => 4,
            _ => 5,
        };
        let rank = f.number("filterrank").unwrap_or(5.0) as i64;
        if rank > max_rank {
            return;
        }
        let Some(at) = self.point_cell(f, tile, extent, offset) else { return };
        let Some(text) = self.name(f) else { return };
        let color = poi_color(f.str("class").unwrap_or_default());
        let marker = if self.options.unicode && self.braille() { '●' } else { '*' };
        self.labels.push(Label {
            priority: (4, rank),
            text,
            at,
            marker: Some((marker, color)),
            fg: lighten(color, 0.4),
            bg: None,
            bold: false,
        });
    }

    fn overlay_line(&mut self, line: &OverlayLine<'_>) {
        if self.overlays.len() >= MAX_OVERLAYS {
            return;
        }
        let id = OVERLAY_BASE + self.overlays.len() as u8;
        self.overlays.push((line.color, line.kind));
        let points: Vec<(f64, f64)> =
            self.t.line_to_screen(line.points).into_iter().map(|(x, y)| (x * self.kx, y * self.ky)).collect();
        let dash = (line.kind == OverlayKind::Accuracy).then_some((1, 3));
        let style = Stroke { dash, wide: line.kind == OverlayKind::Route };
        self.stroke(&points, id, style);
    }

    /// The overlay line with this number, if it is one.
    fn overlay(&self, id: u8) -> Option<(Rgb, OverlayKind)> {
        self.overlays.get(usize::from(id.checked_sub(OVERLAY_BASE)?)).copied()
    }

    fn line_color(&self, id: u8) -> Rgb {
        const WHITE: Rgb = [255, 255, 255];
        self.overlay(id).map_or_else(|| LINE_COLORS.get(usize::from(id)).copied().unwrap_or(WHITE), |o| o.0)
    }

    /// The symbol of a line on an ASCII map.
    fn ascii_line(&self, id: u8, dir: u8) -> char {
        match id {
            BORDER | BORDER_MINOR | PATH => '.',
            WATERWAY => '~',
            FERRY => ':',
            RAIL => '#',
            SERVICE..=MOTORWAY => road_symbol(dir),
            _ => match self.overlay(id).map(|o| o.1) {
                Some(OverlayKind::Route) => '*',
                Some(OverlayKind::Track) => '%',
                _ => '.',
            },
        }
    }

    /// The cells of the map, without the texts.
    fn compose(&self) -> Vec<Cell> {
        let palette = self.options.palette;
        let mut cells = Vec::with_capacity((self.cols * self.rows) as usize);
        for row in 0..self.rows {
            for col in 0..self.cols {
                let mut counts = [0u8; GROUNDS];
                let mut grounds = [Ground::Land; 8];
                let (mut bits, mut top) = (0u8, 0u8);
                for sy in 0..self.dy {
                    for sx in 0..self.dx {
                        let i = ((row * self.dy + sy) * self.w + col * self.dx + sx) as usize;
                        let ground = self.ground[i];
                        counts[ground as usize] += 1;
                        grounds[(sy * self.dx + sx) as usize] = ground;
                        if self.line[i] != 0 {
                            bits |= BRAILLE_BITS[sy as usize][sx as usize];
                            top = top.max(self.line[i]);
                        }
                    }
                }
                // The most common ground of the cell (the one of higher
                // precedence when equal), and the next.
                let mut ranked = [(0u8, Ground::Land); 2];
                for ground in [
                    Ground::Land,
                    Ground::Sand,
                    Ground::Ice,
                    Ground::Wood,
                    Ground::Park,
                    Ground::Building,
                    Ground::Water,
                ] {
                    let entry = (counts[ground as usize], ground);
                    if entry >= ranked[0] {
                        ranked = [entry, ranked[0]];
                    } else if entry >= ranked[1] {
                        ranked[1] = entry;
                    }
                }
                let major = ranked[0].1;
                let minor = (ranked[1].0 > 0).then_some(ranked[1].1);
                let bg = palette.map(|p| p.ground(major));
                let blank = palette.map_or([255, 255, 255], |p| p.texture(major));
                let cell = if top != 0 {
                    let route = self.overlay(top).is_some_and(|o| o.1 == OverlayKind::Route);
                    let bold = route || (if self.braille() { PRIMARY } else { SECONDARY }..=MOTORWAY).contains(&top);
                    let ch = if self.braille() {
                        char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
                    } else {
                        self.ascii_line(top, self.dir[(row * self.cols + col) as usize])
                    };
                    Cell { ch, fg: self.line_color(top), bg, bold }
                } else if let (true, Some(p), Some(minor)) = (self.braille(), palette, minor) {
                    // The edge of an area: the two grounds, by quadrant (a
                    // quadrant shared equally goes to the rarer ground, so
                    // that thin areas keep their shape).
                    let mut mask = 0usize;
                    for (q, dots) in [[0, 2], [1, 3], [4, 6], [5, 7]].iter().enumerate() {
                        let count = |g: Ground| dots.iter().filter(|d| grounds[**d] == g).count();
                        if count(minor) > 0 && count(minor) >= count(major) {
                            mask |= 1 << q;
                        }
                    }
                    match mask {
                        0 => Cell { ch: ' ', fg: blank, bg, bold: false },
                        15 => Cell { ch: ' ', fg: blank, bg: Some(p.ground(minor)), bold: false },
                        _ => Cell { ch: QUADRANTS[mask], fg: p.ground(minor), bg, bold: false },
                    }
                } else {
                    // Braille maps in color show areas by their background
                    // alone; the others fill them with a symbol.
                    let ch = match major {
                        _ if self.braille() && palette.is_some() => ' ',
                        Ground::Water => '~',
                        Ground::Wood | Ground::Park => ',',
                        Ground::Building => ':',
                        _ => ' ',
                    };
                    Cell { ch, fg: blank, bg, bold: false }
                };
                cells.push(cell);
            }
        }
        cells
    }
}

/// Direction of a segment given in cell units. Cells are twice as tall as
/// they are wide, so a `/` is steeper than 45°: segments between about 40°
/// and 70° are drawn diagonally.
fn direction(a: (f64, f64), b: (f64, f64)) -> u8 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let slope = dy.abs() / dx.abs().max(f64::EPSILON);
    if slope < 0.4 {
        DIR_H
    } else if slope > 1.6 {
        DIR_V
    } else if (dx > 0.0) == (dy > 0.0) {
        DIR_BACKSLASH
    } else {
        DIR_SLASH
    }
}

/// The glyph for a road cell: a line along its only direction, or a
/// junction where roads of different directions meet.
fn road_symbol(dir: u8) -> char {
    match dir {
        DIR_H => '-',
        DIR_V => '|',
        DIR_SLASH => '/',
        DIR_BACKSLASH => '\\',
        0 => '.',
        _ => '+',
    }
}

/// Folds accented Latin letters to ASCII; other characters become `?`.
pub fn ascii_fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
            continue;
        }
        let folded = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
            'ç' | 'ć' | 'č' => "c",
            'Ç' | 'Ć' | 'Č' => "C",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
            'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ė' | 'Ę' | 'Ě' => "E",
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => "i",
            'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' | 'Į' | 'İ' => "I",
            'ñ' | 'ń' | 'ň' => "n",
            'Ñ' | 'Ń' | 'Ň' => "N",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ő' => "O",
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
            'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ū' | 'Ů' | 'Ű' => "U",
            'ý' | 'ÿ' => "y",
            'Ý' | 'Ÿ' => "Y",
            'ś' | 'š' | 'ş' => "s",
            'Ś' | 'Š' | 'Ş' => "S",
            'ź' | 'ż' | 'ž' => "z",
            'Ź' | 'Ż' | 'Ž' => "Z",
            'ł' => "l",
            'Ł' => "L",
            'ř' => "r",
            'Ř' => "R",
            'ť' => "t",
            'Ť' => "T",
            'ď' => "d",
            'Ď' => "D",
            'ß' => "ss",
            'æ' => "ae",
            'Æ' => "AE",
            'œ' => "oe",
            'Œ' => "OE",
            '’' | '‘' | 'ʼ' => "'",
            '“' | '”' => "\"",
            '–' | '—' => "-",
            '·' | '•' => ".",
            '\u{a0}' => " ",
            _ => "?",
        };
        out.push_str(folded);
    }
    out
}

/// Cuts a text to `max` columns.
fn truncate(text: &str, max: usize, unicode: bool) -> String {
    if text.width() <= max {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if width + w > max - 1 {
            break;
        }
        out.push(ch);
        width += w;
    }
    out.push(if unicode { '…' } else { '.' });
    out
}

/// How good a place for a street name is: changes of row, then distance
/// from the center of the map. Lower is better.
type Cost = (usize, i64);

/// Which cells hold a label, so that labels stay apart.
struct Placer {
    cols: i64,
    rows: i64,
    taken: Vec<bool>,
    placed: HashSet<String>,
    texts: Vec<Text>,
}

impl Placer {
    /// A cell and its neighbours are free of labels.
    fn clear(&self, col: i64, row: i64) -> bool {
        (0..self.cols).contains(&col)
            && (0..self.rows).contains(&row)
            && (row.max(1) - 1..=(row + 1).min(self.rows - 1)).all(|y| {
                (col.max(1) - 1..=(col + 1).min(self.cols - 1)).all(|x| !self.taken[(y * self.cols + x) as usize])
            })
    }

    /// `len` cells of a row, with a free cell on each side and free cells
    /// above and below.
    fn free(&self, row: i64, from: i64, len: i64) -> bool {
        from >= 0 && from + len <= self.cols && (from..from + len).all(|col| self.clear(col, row))
    }

    fn write(&mut self, row: i64, col: i64, text: &str, fg: Rgb, bg: Option<Rgb>, bold: bool) {
        for k in 0..text.width() as i64 {
            if (0..self.cols).contains(&(col + k)) && (0..self.rows).contains(&row) {
                self.taken[(row * self.cols + col + k) as usize] = true;
            }
        }
        self.texts.push(Text { col: col as u16, row: row as u16, text: text.to_owned(), fg, bg, bold });
    }

    /// Places a label of a point: beside its marker, or centered.
    fn point(&mut self, label: &Label) {
        if self.placed.contains(&label.text) {
            return;
        }
        let width = label.text.width() as i64;
        let (col, row) = label.at;
        let candidates: Vec<(Option<i64>, i64, i64)> = match label.marker {
            // Marker on the point, name to its right, or to its left.
            Some(_) => vec![(Some(col), col + 1, row), (Some(col), col - width, row)],
            None => [row, row - 1, row + 1].into_iter().map(|r| (None, col - width / 2, r)).collect(),
        };
        for (marker_col, text_col, row) in candidates {
            let start = marker_col.map_or(text_col, |m| m.min(text_col));
            let len = width + i64::from(marker_col.is_some());
            if !self.free(row, start, len) {
                continue;
            }
            self.write(row, text_col, &label.text, label.fg, label.bg, label.bold);
            if let (Some(m), Some((ch, color))) = (marker_col, label.marker) {
                self.write(row, m, &ch.to_string(), color, None, true);
            }
            self.placed.insert(label.text.clone());
            return;
        }
    }

    /// Writes a road's name along the road: on a level stretch, or
    /// following it up or down by a row at a time. Main roads without such
    /// a stretch get their name across their middle.
    fn road(&mut self, name: &str, road: &NamedRoad) {
        if self.placed.contains(name) {
            return;
        }
        let chars: Vec<(char, i64)> =
            name.chars().map(|c| (c, c.width().unwrap_or(0) as i64)).filter(|c| c.1 > 0).collect();
        let width: i64 = chars.iter().map(|c| c.1).sum();
        let center = (self.cols / 2, self.rows / 2);
        // The best place so far: its cost (steps, then distance from the
        // center of the map) and the cell of each column.
        let mut best: Option<(Cost, Vec<(i64, i64)>)> = None;
        for chain in chains(&road.cells) {
            let n = chain.len() as i64;
            // A column of the road stays visible at each end of the name.
            for start in 1..n - width {
                let window = &chain[start as usize..(start + width) as usize];
                let Some(steps) = step_count(window, &chars) else { continue };
                let middle = window[window.len() / 2];
                let distance = (middle.0 - center.0).abs() + 2 * (middle.1 - center.1).abs();
                if best.as_ref().is_none_or(|b| (steps, distance) < b.0)
                    && window.iter().all(|&(c, r)| self.clear(c, r))
                {
                    best = Some(((steps, distance), window.to_vec()));
                }
            }
        }
        let fg = if road.class >= SECONDARY { ROAD_NAME_MAJOR } else { ROAD_NAME };
        if let Some((_, window)) = best {
            // One text per level stretch.
            let (mut k, mut piece, mut from) = (0usize, String::new(), window[0]);
            for (ch, w) in &chars {
                let cell = window[k];
                if cell.1 != from.1 && !piece.is_empty() {
                    self.write(from.1, from.0, &std::mem::take(&mut piece), fg, None, false);
                }
                if piece.is_empty() {
                    from = cell;
                }
                piece.push(*ch);
                k += *w as usize;
            }
            self.write(from.1, from.0, &piece, fg, None, false);
            self.placed.insert(name.to_owned());
        } else if road.class >= SECONDARY && road.cells.len() as i64 >= width / 2 {
            // Across the middle of the road.
            let n = road.cells.len() as i64;
            let (sx, sy) = road.cells.iter().fold((0, 0), |a, c| (a.0 + c.0, a.1 + c.1));
            let centroid = (sx / n, sy / n);
            let Some(&(col, row)) =
                road.cells.iter().min_by_key(|c| ((c.0 - centroid.0).abs() + 2 * (c.1 - centroid.1).abs(), **c))
            else {
                return;
            };
            if self.free(row, col - width / 2, width) {
                self.write(row, col - width / 2, name, fg, None, false);
                self.placed.insert(name.to_owned());
            }
        }
    }
}

/// Left-to-right chains of a road's cells: one cell per column, the row
/// changing by one at most from a column to the next.
fn chains(cells: &HashSet<(i64, i64)>) -> Vec<Vec<(i64, i64)>> {
    let mut starts: Vec<(i64, i64)> =
        cells.iter().copied().filter(|&(c, r)| !(-1..=1).any(|d| cells.contains(&(c - 1, r + d)))).collect();
    starts.sort_unstable();
    starts
        .into_iter()
        .map(|start| {
            let mut chain = vec![start];
            let (mut c, mut r) = start;
            // Straight on where possible.
            while let Some(next) = [0, -1, 1].into_iter().map(|d| (c + 1, r + d)).find(|p| cells.contains(p)) {
                chain.push(next);
                (c, r) = next;
            }
            chain
        })
        .collect()
}

/// How many times a name written on these columns changes row, if it reads
/// well: only between words, once (twice for long names), and never for a
/// word shorter than three columns.
fn step_count(window: &[(i64, i64)], chars: &[(char, i64)]) -> Option<usize> {
    let width: i64 = chars.iter().map(|c| c.1).sum();
    let mut steps = 0;
    let mut run = 0;
    let mut k = 0usize;
    for (i, (ch, w)) in chars.iter().enumerate() {
        let w = *w as usize;
        if (1..w).any(|j| window[k + j].1 != window[k].1) {
            return None;
        }
        if i > 0 && window[k].1 != window[k - 1].1 {
            // The space before a word may sit on either level.
            let between_words = *ch == ' ' || chars[i - 1].0 == ' ';
            if !between_words || run < 3 {
                return None;
            }
            steps += 1;
            run = 0;
        }
        run += w;
        k += w;
    }
    let allowed = if width >= 16 { 2 } else { 1 };
    (steps <= allowed && (steps == 0 || run >= 3)).then_some(steps)
}

/// Draws the map of `tiles` (with the tile each was loaded for) on a grid of
/// `cols × rows` cells, positioned by `t` (whose raster is `cols` pixels
/// wide and `2·rows` high), with the lines of `overlay` on top.
pub fn render(
    tiles: &[(TileId, Arc<VectorTile>)],
    t: &ScreenTransform,
    cols: usize,
    rows: usize,
    options: &Options<'_>,
    overlay: &[OverlayLine<'_>],
) -> TextMap {
    let (dx, dy) = options.charset.dots();
    let (c, r) = (cols as i64, rows as i64);
    let dots = (c * dx * r * dy) as usize;
    let mut canvas = Canvas {
        cols: c,
        rows: r,
        dx,
        dy,
        w: c * dx,
        h: r * dy,
        kx: dx as f64,
        ky: dy as f64 / 2.0,
        detail: options.zoom + if options.charset == Charset::Braille { 1.0 } else { 0.0 },
        ground: vec![Ground::Land; dots],
        line: vec![0; dots],
        dir: vec![0; cols * rows],
        labels: Vec::new(),
        roads: HashMap::new(),
        overlays: Vec::new(),
        t,
        options,
    };
    // Areas, lines, then labels.
    const ORDER: [&str; 12] = [
        "landuse",
        "landuse_overlay",
        "building",
        "water",
        "admin",
        "waterway",
        "road",
        "place_label",
        "natural_label",
        "airport_label",
        "transit_stop_label",
        "poi_label",
    ];
    for name in ORDER {
        for (id, tile) in tiles {
            let center = (id.x as f64 + 0.5) / (1u64 << id.z) as f64;
            let offset = t.wrap_offset(center);
            if let Some(layer) = tile.layer(name) {
                canvas.layer(name, layer, *id, offset);
            }
        }
    }
    for line in overlay {
        canvas.overlay_line(line);
    }
    let cells = canvas.compose();

    // Labels: places, waters, shields, stations and points of interest,
    // most important first and nearest the center first, then street names.
    let mut placer =
        Placer { cols: c, rows: r, taken: vec![false; cols * rows], placed: HashSet::new(), texts: Vec::new() };
    let center = (c / 2, r / 2);
    canvas.labels.sort_by_key(|l| (l.priority, (l.at.0 - center.0).abs() + 2 * (l.at.1 - center.1).abs(), l.at));
    for label in &canvas.labels {
        placer.point(label);
    }
    let mut roads: Vec<(&String, &NamedRoad)> = canvas.roads.iter().collect();
    roads.sort_by_key(|(name, road)| (std::cmp::Reverse((road.class, road.cells.len())), *name));
    for (name, road) in roads {
        placer.road(name, road);
    }
    TextMap { cols, rows, cells, texts: placer.texts }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::mvt::tests::{feature, layer, tile, zz};
    use crate::map::viewport::{RasterSpec, Viewport};

    /// A view whose 40×10-cell raster shows the corner of tile 15/16384/16384
    /// so that tile coordinates map simply to cells.
    fn setup_with(data: Vec<u8>, charset: Charset, palette: Option<&Palette>, overlay: &[OverlayLine<'_>]) -> TextMap {
        let tile_id = TileId { z: 15, x: 16_384, y: 16_384 };
        let view = Viewport::new(center(), 16.0);
        let t = view.transform(RasterSpec { width: 40, height: 20, scale: 1.0 });
        let decoded = Arc::new(crate::map::mvt::decode(&data, &crate::map::tiles::VectorSource::LAYERS).unwrap());
        // Filter as at street level, where paths and minor POIs are shown.
        let options = Options { zoom: 18.0, name_key: "name_en", unicode: true, charset, palette };
        render(&[(tile_id, decoded)], &t, 40, 10, &options, overlay)
    }

    /// Zoom 16 with 512-pixel tiles: the tile spans 512 world pixels, the
    /// raster is 40 px wide, so cells are 4096/512 = 8 tile units wide.
    fn center() -> LatLon {
        let world_px = 256.0 * 2f64.powi(16);
        let (x, y) = crate::map::projection::project(LatLon { lat: 0.0, lon: 0.0 });
        crate::map::projection::unproject(x + 20.0 / world_px, y + 10.0 / world_px)
    }

    fn setup(data: Vec<u8>) -> TextMap {
        setup_with(data, Charset::Ascii, None, &[])
    }

    /// Tile units for a cell position (cells are 8 units wide, 16 tall).
    fn at(col: i32, row: i32) -> (i32, i32) {
        (col * 8 + 4, row * 16 + 8)
    }

    /// A street across row 5, a path down column 30, a lake, a café.
    fn town() -> Vec<u8> {
        let (x0, y) = at(0, 5);
        let (x1, _) = at(39, 5);
        let street = feature(2, &[0, 0, 1, 1], &[9, zz(x0), zz(y), 10, zz(x1 - x0), 0]);
        let (px, py0) = at(30, 0);
        let (_, py1) = at(30, 9);
        let path = feature(2, &[0, 2], &[9, zz(px), zz(py0), 10, 0, zz(py1 - py0)]);
        let lake = feature(3, &[], &[9, zz(8), zz(8), 26, zz(48), 0, 0, zz(48), zz(-48), 0, 15]);
        let (cx, cy) = at(10, 2);
        let cafe = feature(1, &[0, 0, 1, 1, 2, 2], &[9, zz(cx), zz(cy)]);
        tile(&[
            layer("road", &["class", "name"], &["street", "Rue Sainte-Catherine", "path"], &[street, path]),
            layer("water", &[], &[], &[lake]),
            layer("poi_label", &["class", "name", "filterrank"], &["food_and_drink", "Café Pompon", "#1"], &[cafe]),
        ])
    }

    #[test]
    fn ascii_draws_roads_water_and_labels() {
        let map = setup(town());
        let text = map.text();
        // The street is drawn as a line, with its name written on it.
        assert!(text[5].contains("Rue Sainte-Catherine"), "{text:#?}");
        assert!(text[5].starts_with("--"), "{text:#?}");
        // The path is dotted, crossing the street.
        assert_eq!(text[0].chars().nth(30), Some('.'));
        assert_eq!(text[9].chars().nth(30), Some('.'));
        // The lake is water in the top-left corner.
        assert_eq!(text[0].chars().nth(1), Some('~'));
        // The café: marker and name, as text.
        assert!(text[2].contains("*Café Pompon"), "{text:#?}");
        // Without colors nothing has a background.
        assert!(map.cells.iter().all(|c| c.bg.is_none()));
        // With colors, areas also get one.
        let colored = setup_with(town(), Charset::Ascii, Some(&Palette::TRUECOLOR), &[]);
        assert_eq!(colored.get(3, 1).unwrap().bg, Some(Palette::TRUECOLOR.ground(Ground::Water)));
        assert_eq!(colored.get(3, 1).unwrap().ch, '~');
        assert_eq!(colored.get(20, 8).unwrap().bg, Some(Palette::TRUECOLOR.ground(Ground::Land)));
    }

    #[test]
    fn braille_draws_lines_as_dots_and_areas_as_backgrounds() {
        let p = &Palette::TRUECOLOR;
        let map = setup_with(town(), Charset::Braille, Some(p), &[]);
        let text = map.text();
        // The street: the third row of dots of row 5, in the street's color.
        let street = map.get(2, 5).unwrap();
        assert_eq!((street.ch, street.fg), ('⠤', LINE_COLORS[STREET as usize]));
        assert_eq!(street.bg, Some(p.ground(Ground::Land)));
        assert!(text[5].contains("Rue Sainte-Catherine"), "{text:#?}");
        // The path: every other dot of the left column (the tile's x is the
        // middle of the cell, which is its second column of dots).
        assert_eq!(map.get(30, 1).unwrap().ch, '⠨');
        // The lake: a background inside, block characters on its edge (its
        // top edge is the middle of row 0, its left edge that of column 1).
        let inside = map.get(3, 1).unwrap();
        assert_eq!((inside.ch, inside.bg), (' ', Some(p.ground(Ground::Water))));
        let top = map.get(3, 0).unwrap();
        assert_eq!((top.ch, top.fg, top.bg), ('▀', p.ground(Ground::Land), Some(p.ground(Ground::Water))));
        let bottom = map.get(3, 3).unwrap();
        assert_eq!((bottom.ch, bottom.fg, bottom.bg), ('▄', p.ground(Ground::Land), Some(p.ground(Ground::Water))));
        assert_eq!(map.get(8, 1).unwrap().bg, Some(p.ground(Ground::Land)));
        // The café, with a marker in the color of places to eat.
        assert!(text[2].contains("●Café Pompon"), "{text:#?}");
        let marker = map.texts.iter().find(|t| t.text == "●").unwrap();
        assert_eq!(marker.fg, poi_color("food_and_drink"));
        // Without colors: dots, and symbols for the water.
        let mono = setup_with(town(), Charset::Braille, None, &[]);
        assert_eq!(mono.get(2, 5).unwrap().ch, '⠤');
        assert_eq!(mono.get(3, 1).unwrap().ch, '~');
        assert!(mono.cells.iter().all(|c| c.bg.is_none()));
    }

    #[test]
    fn overlay_lines_are_drawn_above_the_roads() {
        // A route down the diagonal of the view.
        let t = Viewport::new(center(), 16.0).transform(RasterSpec { width: 40, height: 20, scale: 1.0 });
        let points = [t.to_geo(2.0, 1.0), t.to_geo(38.0, 19.0)];
        let route = [OverlayLine { points: &points, color: [10, 200, 250], kind: OverlayKind::Route }];
        let map = setup_with(town(), Charset::Braille, Some(&Palette::TRUECOLOR), &route);
        // Where it crosses the street, the cell takes the route's color.
        let crossing = (0..40).filter_map(|c| map.get(c, 5)).filter(|c| c.fg == [10, 200, 250]).count();
        assert!(crossing >= 1, "{:#?}", map.text());
        assert!(map.cells.iter().filter(|c| c.fg == [10, 200, 250] && c.bold).count() >= 9);
        let ascii = setup_with(town(), Charset::Ascii, None, &route);
        assert!(ascii.text().iter().filter(|row| row.contains('*')).count() >= 8, "{:#?}", ascii.text());
    }

    #[test]
    fn labels_near_the_right_edge_go_left() {
        let (x, y) = at(37, 4);
        let shop = feature(1, &[0, 0, 1, 1, 2, 2], &[9, zz(x), zz(y)]);
        let data =
            tile(&[layer("poi_label", &["class", "name", "filterrank"], &["shop", "Boulangerie", "#1"], &[shop])]);
        let text = setup(data).text();
        // The name sits left of the marker instead of running off the row.
        assert_eq!(&text[4][26..38], "Boulangerie*", "{text:#?}");
        assert!(text.iter().enumerate().all(|(row, line)| row == 4 || line.trim().is_empty()), "{text:#?}");
    }

    #[test]
    fn street_names_join_pieces_and_follow_slopes() {
        // A street in three pieces: level, down a row, level again.
        let piece = |from: (i32, i32), to: (i32, i32)| {
            let (a, b) = (at(from.0, from.1), at(to.0, to.1));
            feature(2, &[0, 0, 1, 1], &[9, zz(a.0), zz(a.1), 10, zz(b.0 - a.0), zz(b.1 - a.1)])
        };
        let data = tile(&[layer(
            "road",
            &["class", "name"],
            &["street", "Rue du Loup"],
            &[piece((2, 3), (12, 3)), piece((12, 3), (13, 4)), piece((13, 4), (30, 4))],
        )]);
        let map = setup(data);
        let text = map.text();
        // No piece is long enough alone on one level... except the last:
        // the name goes on the level stretch nearest the center.
        assert!(text[4].contains("Rue du Loup"), "{text:#?}");
        // A sloping street: the name steps down with it, between two words.
        let data = tile(&[layer(
            "road",
            &["class", "name"],
            &["street", "Rue du Loup"],
            &[piece((10, 3), (17, 3)), piece((17, 3), (18, 4)), piece((18, 4), (24, 4))],
        )]);
        let text = setup(data).text();
        assert!(text[3].contains("Rue du") && text[4].contains("Loup") && !text[3].contains("Loup"), "{text:#?}");
        // No level stretch and no break between words: no name rather than
        // a name cut inside a word.
        let data = tile(&[layer(
            "road",
            &["class", "name"],
            &["street", "Promenade"],
            &[piece((10, 3), (15, 3)), piece((15, 3), (16, 4)), piece((16, 4), (21, 4))],
        )]);
        assert!(setup(data).texts.is_empty());
    }

    #[test]
    fn shields_borders_and_wide_names() {
        let (x0, y) = at(2, 6);
        let (x1, _) = at(38, 6);
        let motorway = feature(2, &[0, 0, 1, 1, 2, 2], &[9, zz(x0), zz(y), 10, zz(x1 - x0), 0]);
        let border = feature(2, &[0, 0, 1, 1, 2, 2], &[9, zz(8), zz(40), 10, zz(300), 0]);
        let sea = feature(2, &[0, 0, 1, 3], &[9, zz(8), zz(8), 10, zz(300), 0]);
        let (cx, cy) = at(20, 8);
        let city = feature(1, &[0, 0, 1, 1, 2, 2], &[9, zz(cx), zz(cy)]);
        let data = tile(&[
            layer("road", &["class", "ref", "shield"], &["motorway", "A 62", "rectangle-red"], &[motorway]),
            layer("admin", &["admin_level", "maritime", "worldview"], &["#1", "false", "all", "true"], &[border, sea]),
            layer("place_label", &["class", "name", "symbolrank"], &["settlement", "東京都", "#5"], &[city]),
        ]);
        let map = setup_with(data, Charset::Braille, Some(&Palette::TRUECOLOR), &[]);
        let shield = map.texts.iter().find(|t| t.text == "A 62").expect("shield");
        assert_eq!((shield.row, shield.bg, shield.fg), (6, Some([196, 44, 44]), [255, 255, 255]));
        // The border of a region is dashed (two dots in four); the one at
        // sea is not drawn at all.
        let row = |r: usize| (0..40).map(|c| map.get(c, r).unwrap().ch).collect::<String>();
        assert!(row(2).contains("⠤ ⠤ ⠤ ⠤"), "{:?}", row(2));
        assert_eq!(map.get(4, 2).unwrap().fg, LINE_COLORS[BORDER_MINOR as usize]);
        assert!(row(0).trim().is_empty(), "{:?}", row(0));
        // Wide characters take two columns each: the name is centered on six.
        let name = map.texts.iter().find(|t| t.text == "東京都").expect("city");
        assert_eq!((name.col, name.row), (17, 8));
    }

    #[test]
    fn folds_names_for_ascii_terminals() {
        assert_eq!(ascii_fold("Bègles Saint-Jean · Café"), "Begles Saint-Jean . Cafe");
        assert_eq!(ascii_fold("Straße 東"), "Strasse ?");
        assert_eq!(truncate("Rue de la République", 10, false), "Rue de la.");
        assert_eq!(truncate("東京都千代田区", 7, true), "東京都…");
    }

    #[test]
    fn road_symbols_follow_directions() {
        // Cells are twice as tall as wide: one row per column is a steep line.
        assert_eq!(road_symbol(direction((0.0, 0.0), (10.0, 1.0))), '-');
        assert_eq!(road_symbol(direction((0.0, 0.0), (1.0, 10.0))), '|');
        assert_eq!(road_symbol(direction((0.0, 0.0), (5.0, -5.0))), '/');
        assert_eq!(road_symbol(direction((5.0, 5.0), (0.0, 0.0))), '\\');
        assert_eq!(road_symbol(direction((0.0, 0.0), (-4.0, 4.0))), '/');
        assert_eq!(road_symbol(DIR_H | DIR_V), '+');
        assert_eq!(road_symbol(0), '.');
    }

    #[test]
    fn shield_and_route_colors_stay_readable() {
        assert_eq!(shield_colors("rectangle-yellow", "black", SECONDARY), ([244, 202, 64], [16, 16, 20]));
        assert_eq!(shield_colors("us-interstate", "white", MOTORWAY).0, [44, 84, 180]);
        // A description that would give white on white is corrected.
        assert_eq!(shield_colors("default", "white", SECONDARY), ([232, 232, 236], [16, 16, 20]));
        assert_eq!(visible_on_dark([250, 210, 100]), [250, 210, 100]);
        let lifted = visible_on_dark([90, 0, 120]);
        assert!(lifted[0] > 150 && lifted[2] > 180, "{lifted:?}");
    }
}

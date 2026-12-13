// SPDX-License-Identifier: AGPL-3.0-only
//! The ASCII map, drawn from Mapbox Streets vector tiles.
//!
//! Raster tiles cannot be shown legibly with one character per cell: their
//! labels and icons become noise. The ASCII map is therefore drawn from the
//! map data itself: roads become line drawings (`-` `|` `/` `\` `+`, paths
//! `.`), water `~`, vegetation `,`, railways `#`, buildings `:` (when zoomed
//! in), and the names of places, streets, stations and points of interest
//! are written as text.

use crate::map::mvt::{Feature, GeomType, Layer, VectorTile};
use crate::map::projection::TileId;
use crate::map::raster::{Rgb, clip_segment};
use crate::map::viewport::ScreenTransform;
use std::sync::Arc;

/// One character of the ASCII map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub ch: char,
    pub color: Rgb,
    pub bold: bool,
}

/// A rendered ASCII map: `cols × rows` cells, `None` where empty.
#[derive(Debug, Clone, PartialEq)]
pub struct AsciiMap {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Option<Glyph>>,
}

impl AsciiMap {
    pub fn get(&self, col: usize, row: usize) -> Option<Glyph> {
        self.cells.get(row * self.cols + col).copied().flatten()
    }

    /// The map as plain text, one line per row (for tests and debugging).
    pub fn text(&self) -> Vec<String> {
        (0..self.rows).map(|r| (0..self.cols).map(|c| self.get(c, r).map_or(' ', |g| g.ch)).collect()).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ground {
    None,
    Green,
    Building,
    Water,
}

const PATH: u8 = 1;
const STREET: u8 = 2;
const MAJOR: u8 = 3;

// Directions of the roads crossing a cell, as bits: one direction gives a
// line glyph, several a junction.
const DIR_H: u8 = 1;
const DIR_V: u8 = 2;
/// Rising to the right: `/`.
const DIR_SLASH: u8 = 4;
/// Falling to the right: `\`.
const DIR_BACKSLASH: u8 = 8;

const MAJOR_COLOR: Rgb = [240, 190, 70];
const STREET_COLOR: Rgb = [225, 225, 225];
const PATH_COLOR: Rgb = [150, 150, 150];
const RAIL_COLOR: Rgb = [165, 165, 175];
const WATER_COLOR: Rgb = [80, 150, 235];
const GREEN_COLOR: Rgb = [90, 175, 90];
const BUILDING_COLOR: Rgb = [125, 125, 130];
const PLACE_COLOR: Rgb = [255, 255, 255];
const POI_COLOR: Rgb = [250, 205, 100];
const POI_MARK_COLOR: Rgb = [250, 120, 60];
const ROAD_NAME_COLOR: Rgb = [205, 205, 205];
const TRANSIT_COLOR: Rgb = [120, 200, 255];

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
}

struct Label {
    priority: (u8, i64),
    text: String,
    /// Cell of the anchor point.
    at: (i64, i64),
    marker: Option<(char, Rgb)>,
    color: Rgb,
    bold: bool,
}

struct RoadName {
    rank: u8,
    name: String,
    cells: Vec<(i64, i64)>,
}

struct Canvas<'a> {
    cols: i64,
    rows: i64,
    ground: Vec<Ground>,
    road: Vec<u8>,
    /// Direction bits of the streets and major roads in each cell.
    dir: Vec<u8>,
    rail: Vec<bool>,
    labels: Vec<Label>,
    road_names: Vec<RoadName>,
    t: &'a ScreenTransform,
    options: &'a Options<'a>,
}

impl Canvas<'_> {
    fn index(&self, col: i64, row: i64) -> Option<usize> {
        ((0..self.cols).contains(&col) && (0..self.rows).contains(&row)).then(|| (row * self.cols + col) as usize)
    }

    /// Cell coordinates (fractional) of a tile point.
    fn to_cells(&self, tile: TileId, extent: u32, offset: f64, p: (i32, i32)) -> (f64, f64) {
        let n = (1u64 << tile.z) as f64;
        let x = (tile.x as f64 + p.0 as f64 / extent as f64) / n - offset;
        let y = (tile.y as f64 + p.1 as f64 / extent as f64) / n;
        let (sx, sy) = self.t.norm_to_screen(x, y);
        (sx, sy / 2.0)
    }

    fn fill(&mut self, rings: &[Vec<(f64, f64)>], ground: Ground) {
        let ys = rings.iter().flatten().map(|p| p.1);
        let (min_y, max_y) = ys.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), y| (a.min(y), b.max(y)));
        if !min_y.is_finite() {
            return;
        }
        let first = (min_y.floor() as i64).max(0);
        let last = (max_y.ceil() as i64).min(self.rows - 1);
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
                let end = ((pair[1] - 0.5).floor() as i64).min(self.cols - 1);
                for col in start..=end {
                    if let Some(i) = self.index(col, row)
                        && ground > self.ground[i]
                    {
                        self.ground[i] = ground;
                    }
                }
            }
        }
    }

    /// Cells along a polyline (clipped to the map).
    fn line_cells(&self, points: &[(f64, f64)]) -> Vec<(i64, i64)> {
        self.directed_cells(points).into_iter().map(|(c, r, _)| (c, r)).collect()
    }

    /// Cells along a polyline with the direction of the segment that reached
    /// each one first.
    fn directed_cells(&self, points: &[(f64, f64)]) -> Vec<(i64, i64, u8)> {
        let mut out: Vec<(i64, i64, u8)> = Vec::new();
        for w in points.windows(2) {
            let Some((a, b)) = clip_segment(w[0], w[1], self.cols as f64, self.rows as f64, 1.0) else { continue };
            let dir = direction(w[0], w[1]);
            let (mut x0, mut y0) = (a.0.floor() as i64, a.1.floor() as i64);
            let (x1, y1) = (b.0.floor() as i64, b.1.floor() as i64);
            let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
            let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
            let mut err = dx + dy;
            loop {
                if self.index(x0, y0).is_some() && out.last().is_none_or(|&(c, r, _)| (c, r) != (x0, y0)) {
                    out.push((x0, y0, dir));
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

    fn name(&self, f: &Feature) -> Option<String> {
        let name = f.str(self.options.name_key).or_else(|| f.str("name"))?.trim();
        if name.is_empty() {
            return None;
        }
        let name = if self.options.unicode { name.to_owned() } else { ascii_fold(name) };
        Some(truncate(&name, 22, self.options.unicode))
    }

    fn layer(&mut self, name: &str, layer: &Layer, tile: TileId, offset: f64) {
        let zoom = self.options.zoom;
        for f in &layer.features {
            let parts: Vec<Vec<(f64, f64)>> = f
                .parts
                .iter()
                .map(|part| part.iter().map(|p| self.to_cells(tile, layer.extent, offset, *p)).collect())
                .collect();
            let class = f.str("class").unwrap_or_default();
            match (name, f.kind) {
                ("water", GeomType::Polygon) => self.fill(&parts, Ground::Water),
                ("landuse" | "landuse_overlay", GeomType::Polygon)
                    if matches!(
                        class,
                        "park"
                            | "grass"
                            | "wood"
                            | "scrub"
                            | "cemetery"
                            | "pitch"
                            | "agriculture"
                            | "national_park"
                            | "wetland"
                            | "wetland_noveg"
                    ) =>
                {
                    self.fill(&parts, Ground::Green)
                }
                ("building", GeomType::Polygon) if zoom >= 19.0 => self.fill(&parts, Ground::Building),
                ("waterway", GeomType::Line) => {
                    for part in &parts {
                        for (c, r) in self.line_cells(part) {
                            if let Some(i) = self.index(c, r) {
                                self.ground[i] = Ground::Water;
                            }
                        }
                    }
                }
                ("road", GeomType::Line) => {
                    if f.str("structure") == Some("tunnel") {
                        continue;
                    }
                    // Like any map style, smaller roads only appear once there is room for them:
                    // at city zoom a cell spans a whole block, so drawing every street fills the
                    // screen with junctions.
                    let (rank, min_zoom) = match class {
                        "motorway" | "motorway_link" | "trunk" | "trunk_link" | "primary" | "primary_link" => {
                            (MAJOR, 0.0)
                        }
                        "secondary" | "secondary_link" => (MAJOR, 13.0),
                        "tertiary" | "tertiary_link" => (STREET, 15.0),
                        "street" | "street_limited" | "pedestrian" => (STREET, 16.0),
                        "service" => (STREET, 17.0),
                        "track" | "path" => (PATH, 17.0),
                        "major_rail" | "minor_rail" | "service_rail" if zoom >= 13.0 => {
                            for part in &parts {
                                for (c, r) in self.line_cells(part) {
                                    if let Some(i) = self.index(c, r) {
                                        self.rail[i] = true;
                                    }
                                }
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    if zoom < min_zoom {
                        continue;
                    }
                    let mut cells = Vec::new();
                    for part in &parts {
                        for (c, r, dir) in self.directed_cells(part) {
                            if let Some(i) = self.index(c, r) {
                                self.road[i] = self.road[i].max(rank);
                                if rank >= STREET {
                                    self.dir[i] |= dir;
                                }
                            }
                            cells.push((c, r));
                        }
                    }
                    if rank >= STREET
                        && let Some(name) = self.name(f)
                    {
                        self.road_names.push(RoadName { rank, name, cells });
                    }
                }
                ("place_label", GeomType::Point)
                    if matches!(class, "settlement" | "settlement_subdivision")
                        || (class == "country" && zoom < 7.0)
                        || (class == "state" && (4.0..9.0).contains(&zoom)) =>
                {
                    let rank = f.number("symbolrank").unwrap_or(20.0) as i64;
                    self.point_label(f, &parts, (0, rank), None, PLACE_COLOR, true)
                }
                ("natural_label", GeomType::Point) => self.point_label(
                    f,
                    &parts,
                    (1, f.number("filterrank").unwrap_or(5.0) as i64),
                    None,
                    WATER_COLOR,
                    false,
                ),
                ("transit_stop_label", GeomType::Point)
                    if zoom >= 15.0
                        && matches!(f.str("mode"), Some("rail" | "metro_rail" | "light_rail" | "tram" | "ferry")) =>
                {
                    self.point_label(
                        f,
                        &parts,
                        (2, f.number("filterrank").unwrap_or(5.0) as i64),
                        Some(('o', TRANSIT_COLOR)),
                        TRANSIT_COLOR,
                        false,
                    )
                }
                ("poi_label", GeomType::Point) => {
                    let rank = f.number("filterrank").unwrap_or(5.0);
                    // Mapbox ranks POIs 0 (most important) to 5: show more as
                    // the map zooms in.
                    let max_rank = (zoom - 15.5).floor().clamp(0.0, 5.0);
                    if rank <= max_rank {
                        self.point_label(f, &parts, (3, rank as i64), Some(('*', POI_MARK_COLOR)), POI_COLOR, false)
                    }
                }
                _ => {}
            }
        }
    }

    fn point_label(
        &mut self,
        f: &Feature,
        parts: &[Vec<(f64, f64)>],
        priority: (u8, i64),
        marker: Option<(char, Rgb)>,
        color: Rgb,
        bold: bool,
    ) {
        let Some(&(x, y)) = parts.first().and_then(|p| p.first()) else { return };
        let at = (x.floor() as i64, y.floor() as i64);
        if self.index(at.0, at.1).is_none() {
            return;
        }
        if let Some(text) = self.name(f) {
            self.labels.push(Label { priority, text, at, marker, color, bold });
        }
    }
}

/// Line character for a road cell, from which neighbours are roads.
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

fn truncate(text: &str, max: usize, unicode: bool) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push(if unicode { '…' } else { '.' });
    out
}

/// Draws the ASCII map of `tiles` (with the tile each was loaded for) on a
/// grid of `cols × rows` cells, positioned by `t` (whose raster is `cols`
/// pixels wide and `2·rows` high).
pub fn render(
    tiles: &[(TileId, Arc<VectorTile>)],
    t: &ScreenTransform,
    cols: usize,
    rows: usize,
    options: &Options<'_>,
) -> AsciiMap {
    let mut canvas = Canvas {
        cols: cols as i64,
        rows: rows as i64,
        ground: vec![Ground::None; cols * rows],
        road: vec![0; cols * rows],
        dir: vec![0; cols * rows],
        rail: vec![false; cols * rows],
        labels: Vec::new(),
        road_names: Vec::new(),
        t,
        options,
    };
    // Areas first (in order of precedence), then lines, then labels.
    let order = [
        "landuse",
        "landuse_overlay",
        "building",
        "water",
        "waterway",
        "road",
        "place_label",
        "natural_label",
        "transit_stop_label",
        "poi_label",
    ];
    for name in order {
        for (id, tile) in tiles {
            let center = (id.x as f64 + 0.5) / (1u64 << id.z) as f64;
            let offset = t.wrap_offset(center);
            if let Some(layer) = tile.layer(name) {
                canvas.layer(name, layer, *id, offset);
            }
        }
    }

    let mut cells: Vec<Option<Glyph>> = vec![None; cols * rows];
    let (c, r) = (cols as i64, rows as i64);
    for row in 0..r {
        for col in 0..c {
            let i = (row * c + col) as usize;
            cells[i] = match canvas.road[i] {
                MAJOR => Some(Glyph { ch: road_symbol(canvas.dir[i]), color: MAJOR_COLOR, bold: true }),
                STREET => Some(Glyph { ch: road_symbol(canvas.dir[i]), color: STREET_COLOR, bold: false }),
                PATH => Some(Glyph { ch: '.', color: PATH_COLOR, bold: false }),
                _ if canvas.rail[i] => Some(Glyph { ch: '#', color: RAIL_COLOR, bold: false }),
                _ => match canvas.ground[i] {
                    Ground::Water => Some(Glyph { ch: '~', color: WATER_COLOR, bold: false }),
                    Ground::Green => Some(Glyph { ch: ',', color: GREEN_COLOR, bold: false }),
                    Ground::Building => Some(Glyph { ch: ':', color: BUILDING_COLOR, bold: false }),
                    Ground::None => None,
                },
            };
        }
    }

    // Labels: places, natural features, stations and POIs, most important
    // first, without overlapping each other.
    let mut taken = vec![false; cols * rows];
    // Labels need a free cell on each side and free cells above and below,
    // so that neighbouring names stay apart.
    let free = |taken: &[bool], row: i64, from: i64, len: i64| {
        (0..r).contains(&row)
            && from >= 0
            && from + len <= c
            && (row.max(1) - 1..=(row + 1).min(r - 1))
                .all(|y| (from.max(1) - 1..(from + len + 1).min(c)).all(|col| !taken[(y * c + col) as usize]))
    };
    let put_text = |cells: &mut Vec<Option<Glyph>>,
                    taken: &mut Vec<bool>,
                    row: i64,
                    from: i64,
                    text: &str,
                    color: Rgb,
                    bold: bool| {
        for (k, ch) in text.chars().enumerate() {
            let i = (row * c + from + k as i64) as usize;
            cells[i] = Some(Glyph { ch, color, bold });
            taken[i] = true;
        }
    };
    canvas.labels.sort_by_key(|l| l.priority);
    let center = (c / 2, r / 2);
    canvas.labels.sort_by_key(|l| (l.priority, (l.at.0 - center.0).abs() + (l.at.1 - center.1).abs()));
    let mut placed_names: Vec<String> = Vec::new();
    for label in &canvas.labels {
        if placed_names.contains(&label.text) {
            continue;
        }
        let len = label.text.chars().count() as i64;
        let (col, row) = label.at;
        let marker_len = i64::from(label.marker.is_some());
        let candidates = match label.marker {
            // Marker on the point, name to its right, or to its left.
            Some(_) => vec![(col, col + 1), (col, col - len)],
            // Centered on the point.
            None => vec![(i64::MAX, col - len / 2)],
        };
        for (marker_col, text_col) in candidates {
            let start = if marker_col == i64::MAX { text_col } else { marker_col.min(text_col) };
            if !free(&taken, row, start, len + marker_len) {
                continue;
            }
            put_text(&mut cells, &mut taken, row, text_col, &label.text, label.color, label.bold);
            if let Some((ch, color)) = label.marker {
                let i = (row * c + marker_col) as usize;
                cells[i] = Some(Glyph { ch, color, bold: true });
                taken[i] = true;
            }
            placed_names.push(label.text.clone());
            break;
        }
    }

    // Street names along horizontal stretches of their roads.
    canvas.road_names.sort_by_key(|n| std::cmp::Reverse((n.rank, n.cells.len())));
    for road in &canvas.road_names {
        if placed_names.contains(&road.name) {
            continue;
        }
        let len = road.name.chars().count() as i64;
        let mut cells_sorted = road.cells.clone();
        cells_sorted.sort_by_key(|&(c, r)| (r, c));
        cells_sorted.dedup();
        // Longest run of consecutive cells in one row.
        let mut best: Option<(i64, i64, i64)> = None; // (row, from, length)
        let mut run_start = 0;
        for k in 1..=cells_sorted.len() {
            let continues = k < cells_sorted.len()
                && cells_sorted[k].1 == cells_sorted[k - 1].1
                && cells_sorted[k].0 == cells_sorted[k - 1].0 + 1;
            if !continues {
                let (col, row) = cells_sorted[run_start];
                let length = (k - run_start) as i64;
                if best.is_none_or(|b| length > b.2) {
                    best = Some((row, col, length));
                }
                run_start = k;
            }
        }
        if let Some((row, from, length)) = best
            && length >= len + 2
        {
            let start = from + (length - len) / 2;
            if free(&taken, row, start, len) {
                put_text(&mut cells, &mut taken, row, start, &road.name, ROAD_NAME_COLOR, false);
                placed_names.push(road.name.clone());
            }
        }
    }
    AsciiMap { cols, rows, cells }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::mvt::tests::{feature, layer, tile, zz};
    use crate::map::viewport::{RasterSpec, Viewport};
    use crate::utils::LatLon;

    /// A view whose 40×10-cell raster shows exactly tile 15/0/0 shifted so
    /// that tile coordinates map simply to cells.
    fn setup(data: Vec<u8>) -> AsciiMap {
        let tile_id = TileId { z: 15, x: 16_384, y: 16_384 };
        // Zoom 16 with 512-pixel tiles: the tile spans 512 world pixels, the
        // raster is 40 px wide, so cells are 4096/512 = 8 tile units wide.
        let nw = LatLon { lat: 0.0, lon: 0.0 };
        let center = {
            let world_px = 256.0 * 2f64.powi(16);
            let (x, y) = crate::map::projection::project(nw);
            crate::map::projection::unproject(x + 20.0 / world_px, y + 10.0 / world_px)
        };
        let view = Viewport::new(center, 16.0);
        let t = view.transform(RasterSpec { width: 40, height: 20, scale: 1.0 });
        let decoded = Arc::new(crate::map::mvt::decode(&data, &crate::map::tiles::VectorSource::LAYERS).unwrap());
        // Filter as at street level, where paths and minor POIs are shown.
        let options = Options { zoom: 18.0, name_key: "name_en", unicode: true };
        render(&[(tile_id, decoded)], &t, 40, 10, &options)
    }

    /// Tile units for a cell position (cells are 8 units wide, 16 tall).
    fn at(col: i32, row: i32) -> (i32, i32) {
        (col * 8 + 4, row * 16 + 8)
    }

    #[test]
    fn draws_roads_water_and_labels() {
        // A street across row 5, a path down column 30, a lake, a café.
        let (x0, y) = at(0, 5);
        let (x1, _) = at(39, 5);
        let street = feature(2, &[0, 0, 1, 1], &[9, zz(x0), zz(y), 10, zz(x1 - x0), 0]);
        let (px, py0) = at(30, 0);
        let (_, py1) = at(30, 9);
        let path = feature(2, &[0, 2], &[9, zz(px), zz(py0), 10, 0, zz(py1 - py0)]);
        let lake = feature(3, &[], &[9, zz(8), zz(8), 26, zz(48), 0, 0, zz(48), zz(-48), 0, 15]);
        let (cx, cy) = at(10, 2);
        let cafe = feature(1, &[0, 0, 1, 1, 2, 2], &[9, zz(cx), zz(cy)]);
        let data = tile(&[
            layer("road", &["class", "name"], &["street", "Rue Sainte-Catherine", "path"], &[street, path]),
            layer("water", &[], &[], &[lake]),
            layer("poi_label", &["class", "name", "filterrank"], &["food", "Café Pompon", "#1"], &[cafe]),
        ]);
        let map = setup(data);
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
    fn folds_names_for_ascii_terminals() {
        assert_eq!(ascii_fold("Bègles Saint-Jean · Café"), "Begles Saint-Jean . Cafe");
        assert_eq!(ascii_fold("Straße 東"), "Strasse ?");
        assert_eq!(truncate("Rue de la République", 10, false), "Rue de la.");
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
}

// SPDX-License-Identifier: AGPL-3.0-only
//! Text maps, drawn from the vector tiles of the map service in use: Mapbox
//! Streets, HERE's tiles or TomTom's Orbis tiles, each read in its own
//! words ([`Schema`]) and drawn the same way.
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

/// How the vector tiles describe the map: each service has its own layers
/// and names for the same things.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Schema {
    /// Mapbox Streets v8.
    MapboxStreets,
    /// HERE Vector Tile API v2 ("OMV", derived from Tilezen).
    HereOmv,
    /// TomTom Orbis vector tiles.
    TomTomOrbis,
    /// Esri World Basemap v2 vector tiles.
    EsriBasemap,
}

impl Schema {
    /// Layers text maps use, in the order they are drawn (areas, lines,
    /// then labels); the rest of each tile is skipped.
    pub fn layers(self) -> &'static [&'static str] {
        match self {
            Schema::MapboxStreets => &[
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
            ],
            Schema::HereOmv => &["landuse", "buildings", "water", "boundaries", "roads", "places", "pois"],
            Schema::TomTomOrbis => &[
                "earth_cover",
                "land_cover",
                "land_use",
                "buildings",
                "water",
                "boundaries",
                "water_lines",
                "transit",
                "roads",
                "places",
                "carto_labels",
                "poi",
            ],
            // Esri names its layers after what a map shows, with one layer
            // per range of scales for waters.
            Schema::EsriBasemap => &[
                "Marine area",
                "Bathymetry",
                "Vegetation small scale",
                "Admin0 forest or park",
                "Admin1 forest or park",
                "Openspace or forest",
                "Park or farming",
                "Golf course",
                "Cemetery",
                "Zoo",
                "Beach",
                "Water area small scale",
                "Water area medium scale",
                "Water area large scale",
                "Water area",
                "Building",
                "Boundary line",
                "Water line small scale",
                "Water line medium scale",
                "Water line large scale",
                "Water line",
                "Ferry",
                "Railroad",
                "Trail or path",
                "Road tunnel",
                "Road",
                "Road/label",
                "Admin0 point",
                "Admin1 area/label",
                "City small scale",
                "City large scale",
                "Neighborhood",
                "Marine waterbody/label",
                "Marine area/label",
                "Ocean area/label",
                "Water area small scale/label",
                "Water area medium scale/label",
                "Water area large scale/label",
                "Water area/label",
                "Water line medium scale/label",
                "Water line large scale/label",
                "Water line/label",
                "Landform/label",
                "Admin0 forest or park/label",
                "Admin1 forest or park/label",
                "Airport/label",
                "Point of interest",
                "Transportation place",
                "Park or farming/label",
                "Openspace or forest/label",
                "Golf course/label",
                "Zoo/label",
                "Beach/label",
                "Cemetery/label",
                "Medical/label",
                "Education/label",
                "Landmark place",
                "Arts and Entertainment place",
                "Education place",
                "Food and Drink place",
                "Government or Public Facility place",
                "Lodging place",
                "Medical place",
                "Outdoors place",
                "Religion place",
                "Shop or Service place",
                "Sport place",
            ],
        }
    }

    /// The property holding a feature's name in a language (`fr`):
    /// `name_fr` for Mapbox and TomTom, `name:fr` for HERE, `_name_fr` for
    /// Esri (which shortens some languages its own way).
    pub fn name_key(self, language: &str) -> String {
        let language = language.trim().replace('_', "-").to_lowercase();
        let primary = language.split('-').next().unwrap_or("en").to_owned();
        match self {
            Schema::MapboxStreets | Schema::TomTomOrbis => format!("name_{primary}"),
            Schema::HereOmv => format!("name:{primary}"),
            Schema::EsriBasemap => format!(
                "_name_{}",
                match (language.as_str(), primary.as_str()) {
                    ("pt-br", _) => "pt_b",
                    (_, "pt") => "pt_p",
                    ("zh-tw" | "zh-hant" | "zh-hant-tw", _) => "zh_t",
                    ("zh-hk" | "zh-mo" | "zh-hant-hk", _) => "zh_h",
                    (_, "zh") => "zh_s",
                    (_, "nb" | "nn") => "no",
                    (_, primary) => primary,
                }
            ),
        }
    }

    /// The properties a name is read from when the language asked for has
    /// none, in order.
    pub(crate) fn other_name_keys(self) -> &'static [&'static str] {
        match self {
            Schema::EsriBasemap => &["_name_global", "_name", "_name_local"],
            _ => &["name"],
        }
    }
}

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
    /// How the tiles describe the map.
    pub schema: Schema,
    /// Display zoom level (decides how many details are shown).
    pub zoom: f64,
    /// Property holding names in the wanted language (see
    /// [`Schema::name_key`]), with `name` as fallback.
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

/// Zoom levels and ranks read from a tile are kept within this before they
/// are counted with: a tile may hold any number.
const MAX_TILE_NUMBER: f64 = 99.0;

/// The group of the points of interest among labels (the lesser stops
/// come after them).
const POINT_PRIORITY: u8 = 4;
/// Cells of map for each point of interest placed before the names of
/// streets; the others are placed after them.
const CELLS_PER_POINT: usize = 300;
/// Cells of map for each road number: a service may give one for every
/// stretch of every road in view.
const CELLS_PER_SHIELD: usize = 200;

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
/// Where the features of a tile go on the canvas.
#[derive(Clone, Copy)]
struct Sheet {
    tile: TileId,
    extent: u32,
    offset: f64,
}

/// What a place name names.
#[derive(Clone, Copy, PartialEq)]
enum PlaceKind {
    Country,
    Region,
    /// A city, town or village; `major` ones are written in bold.
    Town {
        major: bool,
    },
    /// A district or a neighbourhood.
    Quarter,
}

/// A station or a stop, by what calls there.
#[derive(Clone, Copy, PartialEq)]
enum StopKind {
    Rail,
    /// Tram, metro, light rail, funicular, ferry.
    Light,
    Bus,
}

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

/// The class of a road of Esri's tiles, from its `_symbol`: motorways,
/// highways, their ramps, major, minor and local roads, service roads,
/// pedestrian streets and tracks.
fn esri_road(symbol: i64) -> Option<(u8, f64)> {
    Some(match symbol {
        0 => (MOTORWAY, 0.0),
        1 => (TRUNK, 8.0),
        2 => (MOTORWAY, 12.0),
        3 => (PRIMARY, 10.0),
        4 => (PRIMARY, 13.0),
        5 => (SECONDARY, 13.0),
        6 => (SECONDARY, 14.0),
        7 | 9 => (STREET, 16.0),
        8 => (SERVICE, 17.0),
        10 => (PATH, 17.0),
        _ => return None,
    })
}

/// The colors of the shields of Esri's road numbers: its label classes 7
/// to 74 go by pairs (a shield and its alternate), each named after a
/// shape, a background and a text color ("Rectangle red white").
const ESRI_SHIELDS: [(&str, &str); 34] = [
    ("blue", "white"),
    ("", "black"),
    ("", "black"),
    ("green", "white"),
    ("red", "white"),
    ("", "black"),
    ("", "black"),
    ("green", "white"),
    ("yellow", "black"),
    ("red", "white"),
    ("blue", "white"),
    ("", "black"),
    ("", "black"),
    ("blue", "white"),
    ("red", "white"),
    ("yellow", "black"),
    ("green", "white"),
    ("green", "white"),
    ("", "black"),
    ("", "black"),
    ("blue", "white"),
    ("yellow", "black"),
    ("green", "white"),
    ("green", "white"),
    ("", "black"),
    ("blue", "white"),
    ("red", "white"),
    ("green", "white"),
    ("orange", "black"),
    ("blue", "white"),
    ("red", "white"),
    ("green", "white"),
    ("brown", "white"),
    ("green", "white"),
];

/// How far a kind of HERE point of interest is from a landmark that helps
/// to find one's way: 0 for those known to all around, 3 for utilities.
/// HERE gives the points of a zoom level no order among themselves.
fn here_poi_weight(kind: &str) -> i64 {
    match kind {
        "airport" | "aerodrome" | "hospital" | "university" | "museum" | "townhall" | "landmark" | "attraction"
        | "theme_park" | "water_park" | "zoo" | "wildlife_park" | "aquarium" | "sports_centre" | "mall" | "park"
        | "nature_reserve" | "ferry_terminal" | "marina" | "library" | "theatre" | "event_venue" | "peak"
        | "viewpoint" | "waterfall" | "border_crossing" => 0,
        "historical"
        | "place_of_worship"
        | "college"
        | "school"
        | "educational_institution"
        | "government"
        | "administrative"
        | "courthouse"
        | "embassy"
        | "police"
        | "fire_station"
        | "post_office"
        | "cinema"
        | "arts_centre"
        | "gallery"
        | "hotel"
        | "resort"
        | "marketplace"
        | "department_store"
        | "garden"
        | "golf_course"
        | "cemetery"
        | "camp_site"
        | "beach_resort"
        | "casino"
        | "clinic"
        | "health_centre" => 1,
        "fuel"
        | "parking"
        | "parking_garage"
        | "atm"
        | "charging_station"
        | "toilets"
        | "telephone"
        | "emergency_phone"
        | "recycling"
        | "waste_disposal"
        | "car_wash"
        | "car_repair"
        | "car_parts"
        | "tyres"
        | "bicycle_repair_station"
        | "rest_area"
        | "utility"
        | "storage"
        | "taxi"
        | "walking_junction"
        | "meeting_point"
        | "information" => 3,
        _ => 2,
    }
}

/// The kind of a HERE point of interest, from the first part of its
/// category (`100-1000-0000`: eat and drink), in Mapbox's words.
fn here_poi_class(category: &str) -> &'static str {
    let mut parts = category.split('-');
    match (parts.next().unwrap_or_default(), parts.next().unwrap_or_default()) {
        ("100", _) => "food_and_drink",
        ("200", _) => "arts_and_entertainment",
        ("300", _) => "historic",
        ("350", _) => "park_like",
        ("400", _) => "motorist",
        ("500", _) => "lodging",
        ("550", _) => "sport_and_leisure",
        ("600", _) => "store_like",
        ("700", _) => "commercial_services",
        ("800", "8000") => "medical",
        ("800", "8200") => "education",
        ("800", _) => "public_facilities",
        ("900", _) => "building",
        _ => "",
    }
}

/// Background and text colors of a road shield, from the service's
/// description of it (`rectangle-red`, `us-interstate`, …) and the road's
/// class.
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
        let keys = std::iter::once(self.options.name_key).chain(self.options.schema.other_name_keys().iter().copied());
        // An empty name in a language is no name in it.
        let name = keys.filter_map(|key| f.str(key)).find(|name| !name.trim().is_empty())?;
        self.clean(name, 24)
    }

    fn clean(&self, text: &str, max: usize) -> Option<String> {
        // Names written on several lines (HERE's seas) become one line;
        // other control characters and characters without width are left out.
        let words: Vec<String> = text
            .split_whitespace()
            .map(|word| word.chars().filter(|c| !c.is_control() && c.width().unwrap_or(0) > 0).collect::<String>())
            .filter(|word| !word.is_empty())
            .collect();
        let text = words.join(" ");
        if text.is_empty() {
            return None;
        }
        let text = if self.options.unicode { text } else { ascii_fold(&text) };
        // A name in a script that cannot be shown says nothing.
        let unknown = text.chars().filter(|c| *c == '?').count();
        if !self.options.unicode && unknown * 2 > text.chars().count() {
            return None;
        }
        Some(truncate(&text, max, self.options.unicode))
    }

    fn layer(&mut self, name: &str, layer: &Layer, tile: TileId, offset: f64) {
        let at = Sheet { tile, extent: layer.extent, offset };
        for f in &layer.features {
            match self.options.schema {
                Schema::MapboxStreets => self.mapbox_feature(name, f, at),
                Schema::HereOmv => self.here_feature(name, f, at),
                Schema::TomTomOrbis => self.tomtom_feature(name, f, at),
                Schema::EsriBasemap => self.esri_feature(name, f, at),
            }
        }
    }

    // ----- What every schema is turned into -----

    /// Fills a polygon feature with `ground`.
    fn area(&mut self, f: &Feature, at: Sheet, ground: Ground) {
        let rings = self.project(f, at.tile, at.extent, at.offset);
        self.fill(&rings, ground);
    }

    /// Strokes a line feature; returns the cells it passes, in order.
    fn line(&mut self, f: &Feature, at: Sheet, id: u8, style: Stroke) -> Vec<(i64, i64)> {
        let mut cells = Vec::new();
        for part in self.project(f, at.tile, at.extent, at.offset) {
            cells.extend(self.stroke(&part, id, style));
        }
        cells
    }

    fn cell(&self, f: &Feature, at: Sheet) -> Option<(i64, i64)> {
        self.point_cell(f, at.tile, at.extent, at.offset)
    }

    /// The cell at the middle of what is visible of a line (where the name
    /// of a river goes).
    fn middle(&self, f: &Feature, at: Sheet) -> Option<(i64, i64)> {
        let steps: Vec<Step> =
            self.project(f, at.tile, at.extent, at.offset).iter().flat_map(|part| self.trace(part)).collect();
        steps.get(steps.len() / 2).map(|s| (s.x / self.dx, s.y / self.dy))
    }

    /// The cells a line passes, in order, without drawing it.
    fn cells_along(&self, f: &Feature, at: Sheet) -> Vec<(i64, i64)> {
        let mut cells: Vec<(i64, i64)> = Vec::new();
        for part in self.project(f, at.tile, at.extent, at.offset) {
            for step in self.trace(&part) {
                let cell = (step.x / self.dx, step.y / self.dy);
                if cells.last() != Some(&cell) {
                    cells.push(cell);
                }
            }
        }
        cells
    }

    /// The name of a road of class `id`, given apart from the road itself
    /// as a line along it (Esri): written where roads of that class are
    /// drawn.
    fn way_name(&mut self, f: &Feature, at: Sheet, (id, min_zoom): (u8, f64)) {
        if self.detail < min_zoom || id < STREET {
            return;
        }
        let Some(name) = self.name(f) else { return };
        let cells = self.cells_along(f, at);
        if cells.is_empty() {
            return;
        }
        let road = self.roads.entry(name).or_insert_with(|| NamedRoad { class: id, cells: HashSet::new() });
        road.class = road.class.max(id);
        road.cells.extend(cells);
    }

    /// The name of an airport, or its code.
    fn airport_label(&mut self, cell: (i64, i64), text: String, rank: i64) {
        self.labels.push(Label {
            priority: (2, rank),
            text,
            at: cell,
            marker: None,
            fg: AIRPORT_LABEL,
            bg: None,
            bold: true,
        });
    }

    /// A river, a canal, a stream or a ditch, each from its zoom level.
    fn waterway(&mut self, f: &Feature, at: Sheet, kind: &str) {
        let min_zoom = match kind {
            "river" | "canal" => 9.0,
            "stream" => 14.0,
            _ => 16.0,
        };
        if self.detail >= min_zoom {
            self.line(f, at, WATERWAY, SOLID);
        }
    }

    /// A border: of a country (level 0), of its regions (1) or below (2).
    fn boundary(&mut self, f: &Feature, at: Sheet, level: u8) {
        let (id, min_zoom) = match level {
            0 => (BORDER, 0.0),
            1 => (BORDER_MINOR, 5.0),
            _ => (BORDER_MINOR, 9.0),
        };
        if self.options.zoom < min_zoom {
            return;
        }
        let style = self.stroke_style(id);
        self.line(f, at, id, style);
    }

    /// A road or a railway of class `id`, shown from `min_zoom`. `sign` is
    /// the road's number with the colors of its shield.
    fn way(&mut self, f: &Feature, at: Sheet, (id, min_zoom): (u8, f64), tunnel: bool, sign: Option<(&str, Rgb, Rgb)>) {
        if self.detail < min_zoom {
            return;
        }
        // Tunnels: only those of main roads are shown, dashed.
        if tunnel && id < SECONDARY {
            return;
        }
        let style = if tunnel { Stroke { dash: Some((2, 4)), wide: false } } else { self.stroke_style(id) };
        let cells = self.line(f, at, id, style);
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
        if id >= SECONDARY
            && let Some((text, bg, fg)) = sign
        {
            self.sign(cells[cells.len() / 2], text, bg, fg, id);
        }
    }

    /// The number of a main road, as a shield.
    fn sign(&mut self, cell: (i64, i64), text: &str, bg: Rgb, fg: Rgb, class: u8) {
        let Some(text) = self.clean(text, 9) else { return };
        self.labels.push(Label {
            priority: (2, i64::from(MOTORWAY - class.min(MOTORWAY))),
            text,
            at: cell,
            marker: None,
            fg,
            bg: Some(bg),
            bold: true,
        });
    }

    /// The name of a country, a region, a town or a part of a town; lower
    /// ranks are placed first.
    fn place_label(&mut self, cell: (i64, i64), mut text: String, kind: PlaceKind, rank: i64) {
        let zoom = self.options.zoom;
        let (fg, bold, upper) = match kind {
            PlaceKind::Country if zoom < 7.0 => (PLACE, true, true),
            PlaceKind::Region if (4.0..9.0).contains(&zoom) => (STATE, false, true),
            PlaceKind::Country | PlaceKind::Region => return,
            PlaceKind::Town { major: true } => (PLACE, true, false),
            PlaceKind::Town { major: false } => (PLACE_MINOR, false, false),
            PlaceKind::Quarter => (SUBDIVISION, false, false),
        };
        if upper {
            text = text.to_uppercase();
        }
        self.labels.push(Label { priority: (0, rank), text, at: cell, marker: None, fg, bg: None, bold });
    }

    /// The name of a sea, a lake or a river, or of a landform (with a
    /// summit mark for peaks).
    fn nature_label(&mut self, cell: (i64, i64), text: String, watery: bool, peak: bool, rank: i64) {
        let fg = if watery { WATER_LABEL } else { LANDFORM_LABEL };
        let marker = peak.then_some((if self.options.unicode && self.braille() { '▲' } else { '^' }, LANDFORM_LABEL));
        self.labels.push(Label { priority: (1, rank), text, at: cell, marker, fg, bg: None, bold: false });
    }

    /// A station or a stop, from the zoom level of its kind.
    fn stop_label(&mut self, f: &Feature, at: Sheet, kind: StopKind, rank: i64) {
        let (min_zoom, fg, big) = match kind {
            StopKind::Rail => (12.0, TRANSIT, true),
            StopKind::Light => (14.5, TRANSIT, true),
            StopKind::Bus => (17.0, BUS, false),
        };
        if self.options.zoom < min_zoom {
            return;
        }
        let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) else { return };
        let marker = match (self.options.unicode && self.braille(), big) {
            (true, true) => '▣',
            (true, false) => '▫',
            (false, _) => 'o',
        };
        self.labels.push(Label {
            priority: (if big { 3 } else { POINT_PRIORITY + 1 }, rank),
            text,
            at: cell,
            marker: Some((marker, fg)),
            fg,
            bg: None,
            bold: false,
        });
    }

    /// A point of interest, in the color of its kind.
    fn poi_label(&mut self, f: &Feature, at: Sheet, color: Rgb, rank: i64) {
        let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) else { return };
        let marker = if self.options.unicode && self.braille() { '●' } else { '*' };
        self.labels.push(Label {
            priority: (POINT_PRIORITY, rank),
            text,
            at: cell,
            marker: Some((marker, color)),
            fg: lighten(color, 0.4),
            bg: None,
            bold: false,
        });
    }

    // ----- Mapbox Streets v8 -----

    fn mapbox_feature(&mut self, layer: &str, f: &Feature, at: Sheet) {
        match (layer, f.kind) {
            ("water", GeomType::Polygon) => self.area(f, at, Ground::Water),
            ("landuse" | "landuse_overlay", GeomType::Polygon) => {
                if let Some(ground) = landuse_ground(f.str("class").unwrap_or_default()) {
                    self.area(f, at, ground);
                }
            }
            ("building", GeomType::Polygon) => {
                if self.detail >= 18.0 && f.str("underground") != Some("true") {
                    self.area(f, at, Ground::Building);
                }
            }
            ("admin", GeomType::Line) => {
                // Borders at sea are not drawn, and of disputed borders only
                // the version shown to all (or, as Mapbox does by default,
                // the US one).
                let worldview = f.str("worldview").unwrap_or("all");
                if f.str("maritime") != Some("true") && (worldview == "all" || worldview.split(',').any(|w| w == "US"))
                {
                    self.boundary(f, at, f.number("admin_level").unwrap_or(0.0).clamp(0.0, 2.0) as u8);
                }
            }
            ("waterway", GeomType::Line) => self.waterway(f, at, f.str("class").unwrap_or_default()),
            ("road", GeomType::Line) => {
                let Some(class) = road_class(f.str("class").unwrap_or_default()) else { return };
                let tunnel = f.str("structure") == Some("tunnel");
                let colors = shield_colors(
                    f.str("shield").unwrap_or_default(),
                    f.str("shield_text_color").unwrap_or_default(),
                    class.0,
                );
                self.way(f, at, class, tunnel, f.str("ref").map(|r| (r, colors.0, colors.1)));
            }
            // At low zoom levels Mapbox gives the places of shields as points.
            ("road", GeomType::Point) => {
                let Some((id, _)) = road_class(f.str("class").unwrap_or_default()) else { return };
                if id >= SECONDARY
                    && let Some(text) = f.str("ref")
                    && let Some(cell) = self.cell(f, at)
                {
                    let (bg, fg) = shield_colors(
                        f.str("shield").unwrap_or_default(),
                        f.str("shield_text_color").unwrap_or_default(),
                        id,
                    );
                    self.sign(cell, text, bg, fg, id);
                }
            }
            ("place_label", GeomType::Point) => {
                let rank = f.number("symbolrank").unwrap_or(20.0) as i64;
                let kind = match f.str("class").unwrap_or_default() {
                    "country" => PlaceKind::Country,
                    "state" => PlaceKind::Region,
                    "settlement" => PlaceKind::Town { major: rank <= 13 },
                    "settlement_subdivision" => PlaceKind::Quarter,
                    _ => return,
                };
                if let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    self.place_label(cell, text, kind, rank);
                }
            }
            ("natural_label", GeomType::Point | GeomType::Line) => {
                let rank = f.number("filterrank").unwrap_or(5.0) as i64;
                if rank > 3 && self.options.zoom < 15.0 {
                    return;
                }
                // Rivers: the middle of what is visible.
                let cell = if f.kind == GeomType::Point { self.cell(f, at) } else { self.middle(f, at) };
                let (Some(cell), Some(text)) = (cell, self.name(f)) else { return };
                let watery = !matches!(f.str("class").unwrap_or_default(), "landform" | "glacier" | "wetland");
                self.nature_label(cell, text, watery, f.str("maki") == Some("mountain"), rank);
            }
            ("airport_label", GeomType::Point) => {
                let zoom = self.options.zoom;
                if zoom < 9.0 {
                    return;
                }
                let Some(cell) = self.cell(f, at) else { return };
                // The code from afar, the name from nearby.
                let code = f.str("ref").filter(|_| zoom < 11.5).and_then(|r| self.clean(r, 6));
                let Some(text) = code.or_else(|| self.name(f)) else { return };
                let rank = f.number("sizerank").unwrap_or(16.0) as i64;
                self.airport_label(cell, text, rank);
            }
            ("transit_stop_label", GeomType::Point) => {
                let kind = match f.str("mode").unwrap_or_default() {
                    "rail" => StopKind::Rail,
                    "metro_rail" | "light_rail" | "tram" | "monorail" | "funicular" | "ferry" => StopKind::Light,
                    "bus" => StopKind::Bus,
                    _ => return,
                };
                if f.str("stop_type") != Some("entrance") {
                    self.stop_label(f, at, kind, f.number("filterrank").unwrap_or(5.0) as i64);
                }
            }
            ("poi_label", GeomType::Point) => {
                // Mapbox ranks the points of interest of each tile from 0
                // (shown first) to 5, for an even density at every zoom
                // level. Past the most detailed tiles, more ranks are shown.
                let max_rank = match self.options.zoom {
                    z if z < 13.0 => return,
                    z if z < 16.0 => 1,
                    z if z < 17.0 => 2,
                    z if z < 18.0 => 3,
                    z if z < 19.0 => 4,
                    _ => 5,
                };
                let rank = f.number("filterrank").unwrap_or(5.0) as i64;
                if rank <= max_rank {
                    self.poi_label(f, at, poi_color(f.str("class").unwrap_or_default()), rank);
                }
            }
            _ => {}
        }
    }

    // ----- HERE Vector Tile API (OMV) -----

    fn here_feature(&mut self, layer: &str, f: &Feature, at: Sheet) {
        let kind = f.str("kind").unwrap_or_default();
        let detail = f.str("kind_detail").unwrap_or_default();
        // The zoom level HERE suggests showing a feature from.
        let from = f.number("min_zoom").unwrap_or(0.0).clamp(0.0, MAX_TILE_NUMBER);
        match (layer, f.kind) {
            ("water", GeomType::Polygon) => {
                if !matches!(kind, "playa" | "dry_lake") {
                    self.area(f, at, Ground::Water);
                }
            }
            // A line of the water layer is a stream too narrow for an area,
            // or the course along which a river's name is written.
            ("water", GeomType::Line) => {
                if !f.flag("is_label") {
                    self.waterway(f, at, kind);
                } else if let (Some(cell), Some(text)) = (self.middle(f, at), self.name(f)) {
                    self.nature_label(cell, text, true, false, from as i64);
                }
            }
            ("water", GeomType::Point) => {
                if let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f))
                    && from <= self.options.zoom
                {
                    self.nature_label(cell, text, true, false, from as i64);
                }
            }
            ("landuse", GeomType::Polygon) => {
                let ground = match kind {
                    "park" | "garden" | "playground" | "pitch" | "golf_course" | "cemetery" | "grass" | "meadow"
                    | "village_green" | "recreation_ground" | "zoo" | "grassland" | "wetland" => Ground::Park,
                    "forest" | "wood" | "natural_wood" | "scrub" | "woodland" => Ground::Wood,
                    "beach" | "sand" => Ground::Sand,
                    "glacier" => Ground::Ice,
                    _ => return,
                };
                self.area(f, at, ground);
            }
            ("buildings", GeomType::Polygon) => {
                if self.detail >= 18.0 {
                    self.area(f, at, Ground::Building);
                }
            }
            ("boundaries", GeomType::Line) => {
                let level = match kind {
                    "country" => 0,
                    "region" | "macroregion" => 1,
                    _ => 2,
                };
                self.boundary(f, at, level);
            }
            ("roads", GeomType::Line) => {
                let link = f.flag("is_link");
                let class = match (kind, detail) {
                    ("highway", "motorway") if link => (MOTORWAY, 12.0),
                    ("highway", "motorway") => (MOTORWAY, 0.0),
                    ("highway", _) if link => (TRUNK, 12.0),
                    ("highway", _) => (TRUNK, 8.0),
                    ("major_road", "secondary") => (SECONDARY, if link { 14.0 } else { 13.0 }),
                    ("major_road", "tertiary") => (TERTIARY, if link { 16.0 } else { 15.0 }),
                    ("major_road", _) => (PRIMARY, if link { 13.0 } else { 10.0 }),
                    ("minor_road", "service") => (SERVICE, 17.0),
                    ("minor_road", _) => (STREET, 16.0),
                    ("path", "pedestrian") => (STREET, 16.0),
                    ("path", _) => (PATH, 17.0),
                    ("rail", "rail") => (RAIL, 10.0),
                    ("rail", _) => (RAIL, 13.0),
                    ("ferry", _) => (FERRY, 8.0),
                    _ => return,
                };
                // HERE gives a road's number, not the look of its sign.
                let (bg, fg) =
                    shield_colors(if f.str("network") == Some("e-road") { "green" } else { "" }, "", class.0);
                let number = f.str("shield_text").or_else(|| f.str("ref"));
                self.way(f, at, class, f.flag("is_tunnel"), number.map(|n| (n, bg, fg)));
            }
            ("places", GeomType::Point) => {
                if from > self.options.zoom {
                    return;
                }
                let population = f.number("population").unwrap_or(0.0);
                let capital = f.flag("country_capital") || f.flag("region_capital");
                let place = match (kind, detail) {
                    ("country", _) => PlaceKind::Country,
                    ("region", _) => PlaceKind::Region,
                    ("locality", "city") => PlaceKind::Town { major: capital || population >= 100_000.0 },
                    ("locality", _) => PlaceKind::Town { major: false },
                    ("borough" | "neighbourhood" | "macrohood" | "microhood", _) => PlaceKind::Quarter,
                    _ => return,
                };
                // Earlier zoom levels first, then the more populous.
                let rank = from as i64 * 100 - (population.max(1.0).log10() * 10.0) as i64;
                if let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    self.place_label(cell, text, place, rank);
                }
            }
            ("pois", GeomType::Point) => {
                let weight = if f.flag("has_national_importance") { 0 } else { here_poi_weight(kind) };
                let quality = f.number("quality_score").unwrap_or(0.0).clamp(0.0, 9.0) as i64;
                let rank = from as i64 * 100 + weight * 10 - quality;
                if let Some(stop) = f.str("stop_type") {
                    // One mark per stop: not its platforms and entrances.
                    if !matches!(stop, "station" | "stop") {
                        return;
                    }
                    let kind = if f.flag("is_train") {
                        StopKind::Rail
                    } else if f.flag("is_bus") && !f.flag("is_tram") && !f.flag("is_subway") {
                        StopKind::Bus
                    } else {
                        StopKind::Light
                    };
                    self.stop_label(f, at, kind, rank);
                } else if !matches!(kind, "traffic_signals" | "toll_booth" | "motorway_junction" | "address") {
                    // Landmarks first; the rest as the view gets closer,
                    // for a density like that of the other services.
                    let max_weight = match self.options.zoom {
                        z if z < 13.0 => return,
                        z if z < 15.0 => 0,
                        z if z < 16.0 => 1,
                        z if z < 17.0 => 2,
                        _ => 3,
                    };
                    if weight <= max_weight && from <= self.options.zoom {
                        let color = poi_color(here_poi_class(f.str("pds_category").unwrap_or_default()));
                        self.poi_label(f, at, color, rank);
                    }
                }
            }
            _ => {}
        }
    }

    // ----- TomTom Orbis vector tiles -----

    fn tomtom_feature(&mut self, layer: &str, f: &Feature, at: Sheet) {
        let category = f.str("category").unwrap_or_default();
        let sub = f.str("subcategory").unwrap_or_default();
        // The zoom level TomTom suggests showing a feature from.
        let from = f.number("display_class").unwrap_or(0.0).clamp(0.0, MAX_TILE_NUMBER);
        match (layer, f.kind) {
            ("water", GeomType::Polygon) => self.area(f, at, Ground::Water),
            ("earth_cover", GeomType::Polygon) => {
                if category == "woody" {
                    self.area(f, at, Ground::Wood);
                }
            }
            ("land_cover", GeomType::Polygon) => {
                let tag = f.str("primary_tag").unwrap_or_default();
                let ground = match category {
                    "woodland" => Ground::Wood,
                    "grassland" | "wetland" => Ground::Park,
                    "ice" => Ground::Ice,
                    "bareland" if sub == "sand" || tag.ends_with("beach") || tag.ends_with("sand") => Ground::Sand,
                    "bareland" if tag.ends_with("glacier") => Ground::Ice,
                    _ => return,
                };
                self.area(f, at, ground);
            }
            ("land_use", GeomType::Polygon) => {
                let tag = f.str("primary_tag").unwrap_or_default();
                if matches!(category, "pitch" | "cemetery" | "golf_course")
                    || matches!(tag, "lsr:park" | "lsr:garden" | "lsr:playground" | "lsr:golf_course" | "lds:cemetery")
                {
                    self.area(f, at, Ground::Park);
                }
            }
            ("buildings", GeomType::Polygon) => {
                if self.detail >= 18.0 {
                    self.area(f, at, Ground::Building);
                }
            }
            ("water_lines", GeomType::Line) => self.waterway(f, at, category),
            ("boundaries", GeomType::Line) => {
                // Borders at sea are not drawn.
                let level = match category {
                    "maritime" => return,
                    "country" => 0,
                    "state" => 1,
                    _ => 2,
                };
                self.boundary(f, at, level);
            }
            ("transit", GeomType::Line) => {
                let class = match (category, sub) {
                    ("railway", _) if f.flag("service") => (RAIL, 16.0),
                    ("railway", "main") => (RAIL, 10.0),
                    ("railway", _) => (RAIL, 13.0),
                    ("ferry", _) => (FERRY, 8.0),
                    _ => return,
                };
                self.way(f, at, class, f.flag("tunnel"), None);
            }
            ("roads", GeomType::Line) => {
                // TomTom names the classes of roads as Mapbox does.
                let class = match category {
                    "bus" => (SERVICE, 17.0),
                    other => match road_class(other) {
                        Some(class) => class,
                        None => return,
                    },
                };
                let (bg, fg) = shield_colors(
                    f.str("route_shield_icon").unwrap_or_default(),
                    f.str("route_shield_text_color").unwrap_or_default(),
                    class.0,
                );
                let number = f.str("route_shield_text").or_else(|| f.str("route_number"));
                self.way(f, at, class, f.flag("tunnel"), number.map(|n| (n, bg, fg)));
            }
            ("places", GeomType::Point) => {
                if from > self.options.zoom {
                    return;
                }
                let place = match (category, sub) {
                    ("country", _) => PlaceKind::Country,
                    ("admin_division" | "state", _) => PlaceKind::Region,
                    ("settlement", "city") => PlaceKind::Town { major: from <= 6.0 },
                    ("settlement", _) => PlaceKind::Town { major: false },
                    ("settlement_division", _) => PlaceKind::Quarter,
                    _ => return,
                };
                if let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    self.place_label(cell, text, place, from as i64);
                }
            }
            ("carto_labels", GeomType::Point) => {
                if from > self.options.zoom {
                    return;
                }
                let peak = f.number("elevation").is_some() || sub == "peak";
                if let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    self.nature_label(cell, text, category == "water", peak, from as i64);
                }
            }
            ("poi", GeomType::Point) => {
                let priority = f.number("priority").unwrap_or(500.0).clamp(0.0, 999.0) as i64;
                let rank = from as i64 * 1000 + priority;
                let stop = matches!(
                    category,
                    "railway_station" | "public_transport_stop" | "public_transport_station" | "bus_station"
                );
                if stop {
                    let kind = match f.str("modality").unwrap_or_default() {
                        "rail" | "train" => StopKind::Rail,
                        "bus" => StopKind::Bus,
                        "" if category == "railway_station" => StopKind::Rail,
                        "" if category == "bus_station" => StopKind::Bus,
                        _ => StopKind::Light,
                    };
                    self.stop_label(f, at, kind, rank);
                } else if self.options.zoom >= 13.0 && from <= self.options.zoom {
                    let class = match f.str("group").unwrap_or_default() {
                        "eat_and_drink" => "food_and_drink",
                        "shopping" => "store_like",
                        "lodging" => "lodging",
                        "leisure" | "cultural" | "entertainment" => "arts_and_entertainment",
                        "healthcare" => "medical",
                        "education" => "education",
                        "outdoor" | "protected" => "park_like",
                        "sport" => "sport_and_leisure",
                        "transport" | "automotive" => "motorist",
                        "public" | "religion" => "public_facilities",
                        "business" | "services" => "commercial_services",
                        _ => "",
                    };
                    self.poi_label(f, at, poi_color(class), rank);
                }
            }
            _ => {}
        }
    }

    // ----- Esri World Basemap v2 vector tiles -----

    /// Esri's tiles tell the kinds of a layer apart with numbers
    /// (`_symbol`, `_label_class`), whose meaning is that of the layers of
    /// the styles Esri publishes for them ("Road/Minor", "City large
    /// scale/town small"…).
    fn esri_feature(&mut self, layer: &str, f: &Feature, at: Sheet) {
        let number = |key: &str| f.number(key).map_or(-1, |n| n.clamp(-1.0, 9_999.0) as i64);
        let (symbol, class) = (number("_symbol"), number("_label_class"));
        // Tenths of the zoom level a label is suggested from.
        let from = f.number("_minzoom").unwrap_or(0.0).clamp(0.0, 10.0 * MAX_TILE_NUMBER) / 10.0;
        let shown = from <= self.options.zoom;
        match (layer, f.kind) {
            (
                "Marine area"
                | "Bathymetry"
                | "Water area small scale"
                | "Water area medium scale"
                | "Water area large scale",
                GeomType::Polygon,
            ) => self.area(f, at, Ground::Water),
            ("Water area", GeomType::Polygon) => match symbol {
                // A playa is dry.
                1 => {}
                2 => self.area(f, at, Ground::Ice),
                3 => self.area(f, at, Ground::Park),
                _ => self.area(f, at, Ground::Water),
            },
            ("Vegetation small scale" | "Openspace or forest", GeomType::Polygon) => self.area(f, at, Ground::Wood),
            (
                "Park or farming"
                | "Golf course"
                | "Cemetery"
                | "Zoo"
                | "Admin0 forest or park"
                | "Admin1 forest or park",
                GeomType::Polygon,
            ) => self.area(f, at, Ground::Park),
            ("Beach", GeomType::Polygon) => self.area(f, at, Ground::Sand),
            ("Building", GeomType::Polygon) => {
                if self.detail >= 18.0 {
                    self.area(f, at, Ground::Building);
                }
            }
            ("Boundary line", GeomType::Line) => {
                // Countries, their regions, and below; a disputed border
                // is drawn as the border it would be.
                let level = match symbol {
                    0 | 6 => 0,
                    1 | 7 => 1,
                    2 | 8 => 2,
                    _ => return,
                };
                self.boundary(f, at, level);
            }
            ("Water line small scale" | "Water line medium scale" | "Water line large scale", GeomType::Line) => {
                self.waterway(f, at, "river");
            }
            // Wide rivers are areas at this scale: these are the others.
            ("Water line", GeomType::Line) => self.waterway(f, at, "stream"),
            ("Ferry", GeomType::Line) => self.way(f, at, (FERRY, 8.0), false, None),
            ("Railroad", GeomType::Line) => self.way(f, at, (RAIL, 11.0), false, None),
            ("Trail or path", GeomType::Line) => self.way(f, at, (PATH, 17.0), false, None),
            ("Road" | "Road tunnel", GeomType::Line) => {
                if let Some(class) = esri_road(symbol) {
                    self.way(f, at, class, layer == "Road tunnel", None);
                }
            }
            // The names of roads and their numbers are lines of their own.
            ("Road/label", GeomType::Line) => match class {
                0 | 1 => self.way_name(f, at, (MOTORWAY, 0.0)),
                75 => self.way_name(f, at, (TRUNK, 8.0)),
                2 | 3 => self.way_name(f, at, (PRIMARY, 10.0)),
                4 => self.way_name(f, at, (SECONDARY, 13.0)),
                5 | 6 => self.way_name(f, at, (STREET, 16.0)),
                7..=74 => {
                    let (shield, text_color) = ESRI_SHIELDS[((class - 7) / 2) as usize];
                    let (bg, fg) = shield_colors(shield, text_color, PRIMARY);
                    // A number is in `_name` alone, whatever the language.
                    if let (Some(cell), Some(number)) = (self.middle(f, at), f.str("_name")) {
                        self.sign(cell, number, bg, fg, PRIMARY);
                    }
                }
                // Arrows of one-way streets.
                _ => {}
            },
            ("Admin0 point", GeomType::Point) => {
                if let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    self.place_label(cell, text, PlaceKind::Country, class);
                }
            }
            ("Admin1 area/label", GeomType::Point) => {
                if let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    self.place_label(cell, text, PlaceKind::Region, class);
                }
            }
            // From afar: the largest towns and the capitals have the
            // lowest numbers.
            ("City small scale", GeomType::Point) => {
                if shown && let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    self.place_label(cell, text, PlaceKind::Town { major: (0..=6).contains(&symbol) }, symbol.max(0));
                }
            }
            // From nearby: six sizes, from the largest city to the smallest town.
            ("City large scale", GeomType::Point) => {
                if shown && let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    let rank = class.max(0) * 1_000 + (from * 10.0) as i64;
                    self.place_label(cell, text, PlaceKind::Town { major: (0..=1).contains(&class) }, rank);
                }
            }
            ("Neighborhood", GeomType::Point) => {
                if shown && let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f)) {
                    self.place_label(cell, text, PlaceKind::Quarter, (from * 10.0) as i64);
                }
            }
            (
                "Marine waterbody/label"
                | "Marine area/label"
                | "Ocean area/label"
                | "Water area small scale/label"
                | "Water area medium scale/label"
                | "Water area large scale/label"
                | "Water area/label"
                | "Water line medium scale/label"
                | "Water line large scale/label"
                | "Water line/label"
                | "Landform/label"
                | "Admin0 forest or park/label"
                | "Admin1 forest or park/label",
                GeomType::Point | GeomType::Line,
            ) => {
                if !shown {
                    return;
                }
                let cell = if f.kind == GeomType::Point { self.cell(f, at) } else { self.middle(f, at) };
                let watery =
                    !matches!(layer, "Landform/label" | "Admin0 forest or park/label" | "Admin1 forest or park/label");
                // Seas before rivers before streams.
                let rank = match layer {
                    "Water line/label" => 60,
                    "Water area/label" | "Water line large scale/label" => 40,
                    _ => 20,
                } + class.clamp(0, 19);
                if let (Some(cell), Some(text)) = (cell, self.name(f)) {
                    self.nature_label(cell, text, watery, false, rank);
                }
            }
            ("Airport/label", GeomType::Point) => {
                if self.options.zoom >= 9.0
                    && let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f))
                {
                    self.airport_label(cell, text, (from * 10.0) as i64);
                }
            }
            ("Point of interest", GeomType::Point) => {
                let rank = (from * 10.0) as i64;
                match (symbol, class) {
                    (3, _) => self.stop_label(f, at, StopKind::Rail, rank),
                    (2, _) => self.stop_label(f, at, StopKind::Bus, rank),
                    (_, 1) if shown && self.options.zoom >= 13.0 => self.poi_label(f, at, poi_color("park_like"), rank),
                    _ if shown && self.options.zoom >= 13.0 => self.poi_label(f, at, poi_color(""), rank),
                    _ => {}
                }
            }
            ("Transportation place", GeomType::Point) => {
                let rank = (from * 10.0) as i64;
                match symbol {
                    // Airports and their terminals.
                    0 | 1 => {
                        if shown
                            && self.options.zoom >= 9.0
                            && let (Some(cell), Some(text)) = (self.cell(f, at), self.name(f))
                        {
                            self.airport_label(cell, text, rank);
                        }
                    }
                    24 | 29 => self.stop_label(f, at, StopKind::Rail, rank),
                    // Ferry terminals, light rail, local transit, metro, water transit.
                    9 | 13 | 14 | 16 | 33 => self.stop_label(f, at, StopKind::Light, rank),
                    6 => self.stop_label(f, at, StopKind::Bus, rank),
                    // Bridges, exits, car parks, tollbooths, tunnels: not named.
                    5 | 12 | 20 | 28 | 32 => {}
                    _ if shown && self.options.zoom >= 13.0 => self.poi_label(f, at, poi_color("motorist"), rank),
                    _ => {}
                }
            }
            (_, GeomType::Point) => {
                // The places of a kind, and the names of areas of a kind.
                let class = match layer {
                    "Food and Drink place" => "food_and_drink",
                    "Shop or Service place" => "store_like",
                    "Lodging place" => "lodging",
                    "Arts and Entertainment place" => "arts_and_entertainment",
                    "Education place" | "Education/label" => "education",
                    "Medical place" | "Medical/label" => "medical",
                    "Sport place" | "Golf course/label" => "sport_and_leisure",
                    "Outdoors place"
                    | "Park or farming/label"
                    | "Openspace or forest/label"
                    | "Zoo/label"
                    | "Beach/label" => "park_like",
                    "Government or Public Facility place" => "public_facilities",
                    "Religion place" | "Cemetery/label" => "religion",
                    "Landmark place" => "landmark",
                    _ => return,
                };
                if shown && self.options.zoom >= 13.0 {
                    let priority = f.number("SelectionPriority").unwrap_or(500.0).clamp(0.0, 999.0) as i64;
                    self.poi_label(f, at, poi_color(class), (from * 10.0) as i64 * 1_000 + priority);
                }
            }
            _ => {}
        }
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

    /// Places a label of a point: beside its marker, or centered. Returns
    /// whether there was room for it.
    fn point(&mut self, label: &Label) -> bool {
        if self.placed.contains(&label.text) {
            return false;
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
            return true;
        }
        false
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
    for name in options.schema.layers().iter().copied() {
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

    // Labels, most important first and nearest the center first: places,
    // waters, shields and stations; as many points of interest as leave
    // room for the names of streets; those names; then the other points of
    // interest, where room is left.
    let mut placer =
        Placer { cols: c, rows: r, taken: vec![false; cols * rows], placed: HashSet::new(), texts: Vec::new() };
    let center = (c / 2, r / 2);
    canvas.labels.sort_by_key(|l| (l.priority, (l.at.0 - center.0).abs() + 2 * (l.at.1 - center.1).abs(), l.at));
    let mut first_points = (cols * rows / CELLS_PER_POINT).max(2);
    let mut shields = (cols * rows / CELLS_PER_SHIELD).max(2);
    let mut later = Vec::new();
    for label in &canvas.labels {
        if label.bg.is_some() {
            // Road numbers: no more than keep the map legible.
            if shields > 0 && placer.point(label) {
                shields -= 1;
            }
        } else if label.priority.0 < POINT_PRIORITY {
            placer.point(label);
        } else if first_points == 0 {
            later.push(label);
        } else if placer.point(label) {
            first_points -= 1;
        }
    }
    let mut roads: Vec<(&String, &NamedRoad)> = canvas.roads.iter().collect();
    roads.sort_by_key(|(name, road)| (std::cmp::Reverse((road.class, road.cells.len())), *name));
    for (name, road) in roads {
        placer.road(name, road);
    }
    for label in later {
        placer.point(label);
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
        let decoded = Arc::new(crate::map::mvt::decode(&data, Schema::MapboxStreets.layers()).unwrap());
        // Filter as at street level, where paths and minor POIs are shown.
        let options =
            Options { schema: Schema::MapboxStreets, zoom: 18.0, name_key: "name_en", unicode: true, charset, palette };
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

    /// A braille map in color of a tile of another service, at a display
    /// zoom, with names in French.
    fn setup_schema(schema: Schema, data: Vec<u8>, zoom: f64) -> TextMap {
        let tile_id = TileId { z: 15, x: 16_384, y: 16_384 };
        let t = Viewport::new(center(), 16.0).transform(RasterSpec { width: 40, height: 20, scale: 1.0 });
        let decoded = Arc::new(crate::map::mvt::decode(&data, schema.layers()).unwrap());
        let name_key = schema.name_key("fr-FR");
        let options = Options {
            schema,
            zoom,
            name_key: &name_key,
            unicode: true,
            charset: Charset::Braille,
            palette: Some(&Palette::TRUECOLOR),
        };
        render(&[(tile_id, decoded)], &t, 40, 10, &options, &[])
    }

    fn found<'a>(map: &'a TextMap, text: &str) -> Option<&'a Text> {
        map.texts.iter().find(|t| t.text == text)
    }

    /// A road across row 6, a sea in the top-left corner and points.
    fn line_and_sea() -> (Vec<u8>, Vec<u8>) {
        let (x0, y) = at(2, 6);
        let (x1, _) = at(38, 6);
        let road = feature(2, &[0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5], &[9, zz(x0), zz(y), 10, zz(x1 - x0), 0]);
        let sea = feature(3, &[0, 0], &[9, zz(8), zz(8), 26, zz(48), 0, 0, zz(48), zz(-48), 0, 15]);
        (road, sea)
    }

    fn point(col: i32, row: i32, tags: &[u32]) -> Vec<u8> {
        let (x, y) = at(col, row);
        feature(1, tags, &[9, zz(x), zz(y)])
    }

    #[test]
    fn here_tiles_are_read_in_their_own_words() {
        let (road, sea) = line_and_sea();
        let data = tile(&[
            layer(
                "roads",
                &["kind", "kind_detail", "name", "name:fr", "shield_text", "network"],
                &["major_road", "secondary", "Example Road", "Cours Essai", "D 10", "FR:D-road"],
                &[road],
            ),
            // HERE writes the names of seas on two lines.
            layer(
                "water",
                &["kind", "name", "min_zoom"],
                &["sea", "Golfe de\nl'Essai", "#5"],
                &[sea, point(20, 1, &[0, 0, 1, 1, 2, 2])],
            ),
            layer(
                "places",
                &["kind", "kind_detail", "name", "population", "min_zoom"],
                &["locality", "city", "Essaiville", "#250000", "#4", "hamlet", "Hameau Loin", "#17"],
                &[point(20, 3, &[0, 0, 1, 1, 2, 2, 3, 3, 4, 4]), point(32, 3, &[0, 0, 1, 5, 2, 6, 4, 7])],
            ),
            layer(
                "pois",
                &["kind", "pds_category", "name", "min_zoom", "quality_score", "stop_type", "is_train"],
                &[
                    "hospital",
                    "800-8000-0159",
                    "Hôpital Essai",
                    "#14",
                    "#5",
                    "historical",
                    "300-3000-0025",
                    "Buste Essai",
                    "station",
                    "400-4100-0035",
                    "Gare Essai",
                    "#1",
                    "platform",
                    "Quai 1",
                ],
                &[
                    point(10, 8, &[0, 0, 1, 1, 2, 2, 3, 3, 4, 4]),
                    point(26, 8, &[0, 5, 1, 6, 2, 7, 3, 3, 4, 4]),
                    point(1, 4, &[0, 8, 1, 9, 2, 10, 3, 3, 5, 8, 6, 11]),
                    point(30, 4, &[0, 8, 1, 9, 2, 13, 5, 12, 6, 11]),
                ],
            ),
        ]);
        let p = &Palette::TRUECOLOR;
        let map = setup_schema(Schema::HereOmv, data.clone(), 14.0);
        // The road: a line of its class, its number on a shield, its name
        // in the language asked for.
        assert_eq!(map.get(4, 6).unwrap().fg, LINE_COLORS[SECONDARY as usize]);
        assert!(found(&map, "D 10").is_some_and(|t| t.row == 6 && t.bg.is_some()), "{:#?}", map.text());
        assert!(map.text()[6].contains("Cours Essai"), "{:#?}", map.text());
        // The sea, and its name on one line.
        assert_eq!(map.get(3, 1).unwrap().bg, Some(p.ground(Ground::Water)));
        assert_eq!(found(&map, "Golfe de l'Essai").map(|t| t.fg), Some(WATER_LABEL));
        // A large town in bold; the hamlet HERE keeps for closer views is not shown.
        assert_eq!(found(&map, "Essaiville").map(|t| (t.fg, t.bold)), Some((PLACE, true)));
        assert!(found(&map, "Hameau Loin").is_none());
        // From afar the landmarks only; the station, not its platforms.
        assert_eq!(found(&map, "Hôpital Essai").map(|t| t.fg), Some(lighten(poi_color("medical"), 0.4)));
        assert!(found(&map, "Buste Essai").is_none());
        assert_eq!(found(&map, "Gare Essai").map(|t| t.fg), Some(TRANSIT));
        assert!(found(&map, "Quai 1").is_none());
        // Closer, the rest.
        let near = setup_schema(Schema::HereOmv, data, 16.0);
        assert!(found(&near, "Buste Essai").is_some(), "{:#?}", near.text());
    }

    #[test]
    fn tomtom_tiles_are_read_in_their_own_words() {
        let (road, sea) = line_and_sea();
        let border = feature(2, &[0, 0], &[9, zz(8), zz(152), 10, zz(300), 0]);
        let at_sea = feature(2, &[0, 1], &[9, zz(8), zz(136), 10, zz(300), 0]);
        let data = tile(&[
            layer(
                "roads",
                &["category", "name", "name_fr", "route_shield_text", "route_shield_icon", "route_shield_text_color"],
                &["secondary", "Example Road", "Cours Essai", "D 10", "rectangle-yellow2-black-4", "black"],
                &[road],
            ),
            layer("water", &["display_class"], &["#3"], &[sea]),
            layer("boundaries", &["category"], &["country", "maritime"], &[border, at_sea]),
            layer(
                "places",
                &["category", "subcategory", "name", "display_class"],
                &["settlement", "city", "Essaiville", "#4", "hamlet", "Hameau Loin", "#17"],
                &[point(20, 3, &[0, 0, 1, 1, 2, 2, 3, 3]), point(32, 3, &[0, 0, 1, 4, 2, 5, 3, 6])],
            ),
            layer(
                "carto_labels",
                &["category", "subcategory", "name", "display_class"],
                &["water", "bay", "Golfe de l'Essai", "#5"],
                &[point(20, 1, &[0, 0, 1, 1, 2, 2, 3, 3])],
            ),
            layer(
                "poi",
                &["category", "group", "name", "display_class", "priority", "modality"],
                &["hospital", "healthcare", "Hôpital Essai", "#13", "#5", "railway_station", "transport", "Gare Essai"],
                &[point(10, 8, &[0, 0, 1, 1, 2, 2, 3, 3, 4, 4]), point(1, 4, &[0, 5, 1, 6, 2, 7, 3, 3, 4, 4])],
            ),
        ]);
        let p = &Palette::TRUECOLOR;
        let map = setup_schema(Schema::TomTomOrbis, data, 14.0);
        assert_eq!(map.get(4, 6).unwrap().fg, LINE_COLORS[SECONDARY as usize]);
        // The shield has the colors TomTom describes: black on yellow.
        let shield = found(&map, "D 10").expect("shield");
        assert_eq!((shield.row, shield.bg, shield.fg), (6, Some([244, 202, 64]), [16, 16, 20]));
        assert!(map.text()[6].contains("Cours Essai"), "{:#?}", map.text());
        assert_eq!(map.get(3, 1).unwrap().bg, Some(p.ground(Ground::Water)));
        assert_eq!(found(&map, "Golfe de l'Essai").map(|t| t.fg), Some(WATER_LABEL));
        // The border of a country is drawn (row 9); a border at sea is not
        // (row 8 keeps only the hospital's name).
        assert_eq!(map.get(4, 9).unwrap().fg, LINE_COLORS[BORDER as usize]);
        assert_eq!(map.get(4, 8).unwrap().ch, ' ');
        assert_eq!(found(&map, "Essaiville").map(|t| (t.fg, t.bold)), Some((PLACE, true)));
        assert!(found(&map, "Hameau Loin").is_none());
        assert_eq!(found(&map, "Hôpital Essai").map(|t| t.fg), Some(lighten(poi_color("medical"), 0.4)));
        // A railway station without its kind of transport is a rail stop.
        assert_eq!(found(&map, "Gare Essai").map(|t| t.fg), Some(TRANSIT));
    }

    #[test]
    fn esri_tiles_are_read_in_their_own_words() {
        let (road, sea) = line_and_sea();
        let (x0, y) = at(2, 6);
        let (x1, _) = at(38, 6);
        // Esri gives the names and numbers of roads as lines of their own.
        let name_line = feature(2, &[0, 0, 1, 1, 2, 2], &[9, zz(x0), zz(y), 10, zz(x1 - x0), 0]);
        let number_line = feature(2, &[0, 3, 2, 4], &[9, zz(x0), zz(y), 10, zz(x1 - x0), 0]);
        let border = feature(2, &[0, 0], &[9, zz(8), zz(152), 10, zz(300), 0]);
        let data = tile(&[
            layer("Water area large scale", &[], &[], &[sea]),
            layer("Road", &["_symbol"], &["#5"], &[road]),
            layer(
                "Road/label",
                &["_label_class", "_name_fr", "_name"],
                &["#4", "Cours Essai", "Example Road", "#7", "D 10"],
                &[name_line, number_line],
            ),
            layer("Boundary line", &["_symbol"], &["#0"], &[border]),
            layer(
                "Water area/label",
                &["_label_class", "_name", "_minzoom"],
                &["#0", "Golfe de l'Essai", "#50"],
                &[point(20, 1, &[0, 0, 1, 1, 2, 2])],
            ),
            layer(
                "City large scale",
                &["_label_class", "_name_fr", "_minzoom", "_name"],
                &["#0", "Essaiville", "#40", "#5", "Hameau Loin", "#170"],
                &[point(20, 3, &[0, 0, 1, 1, 2, 2]), point(32, 3, &[0, 3, 3, 4, 2, 5])],
            ),
            // An empty name in the language asked for gives way to the next.
            layer(
                "Medical place",
                &["_name_fr", "_name", "_minzoom"],
                &["", "Hôpital Essai", "#130"],
                &[point(10, 8, &[0, 0, 1, 1, 2, 2])],
            ),
            layer(
                "Transportation place",
                &["_symbol", "_name", "_minzoom"],
                &["#24", "Gare Essai", "#140", "#20", "Parking Essai"],
                &[point(1, 4, &[0, 0, 1, 1, 2, 2]), point(30, 4, &[0, 3, 1, 4, 2, 2])],
            ),
        ]);
        let p = &Palette::TRUECOLOR;
        let map = setup_schema(Schema::EsriBasemap, data.clone(), 14.0);
        // The road, its number on a blue shield, its name in the language
        // asked for.
        assert_eq!(map.get(4, 6).unwrap().fg, LINE_COLORS[SECONDARY as usize]);
        let shield = found(&map, "D 10").expect("shield");
        assert_eq!((shield.row, shield.bg.is_some()), (6, true));
        assert!(map.text()[6].contains("Cours Essai") && !map.text()[6].contains("Example Road"), "{:#?}", map.text());
        assert_eq!(map.get(3, 1).unwrap().bg, Some(p.ground(Ground::Water)));
        assert_eq!(found(&map, "Golfe de l'Essai").map(|t| t.fg), Some(WATER_LABEL));
        assert_eq!(map.get(4, 9).unwrap().fg, LINE_COLORS[BORDER as usize]);
        // The largest towns in bold; the hamlet Esri keeps for closer views
        // is not shown.
        assert_eq!(found(&map, "Essaiville").map(|t| (t.fg, t.bold)), Some((PLACE, true)));
        assert!(found(&map, "Hameau Loin").is_none());
        assert_eq!(found(&map, "Hôpital Essai").map(|t| t.fg), Some(lighten(poi_color("medical"), 0.4)));
        assert_eq!(found(&map, "Gare Essai").map(|t| t.fg), Some(TRANSIT));
        // Car parks are not named.
        assert!(found(&map, "Parking Essai").is_none());
        // Its names of languages are its own.
        assert_eq!(Schema::EsriBasemap.name_key("pt-BR"), "_name_pt_b");
        assert_eq!(Schema::EsriBasemap.name_key("zh-TW"), "_name_zh_t");
        assert_eq!(Schema::EsriBasemap.name_key("nb_NO"), "_name_no");
        assert_eq!(Schema::EsriBasemap.name_key("fr-FR"), "_name_fr");
    }

    #[test]
    fn points_of_interest_leave_room_for_street_names() {
        // Places all along a street: the first ones are named (those
        // nearest the center), then the street, then the others where room
        // is left. Named all at once, they would leave none for the street.
        let (x0, y) = at(0, 5);
        let (x1, _) = at(39, 5);
        let street = feature(2, &[0, 0, 1, 1], &[9, zz(x0), zz(y), 10, zz(x1 - x0), 0]);
        let places: Vec<Vec<u8>> = (0..8).map(|i| point(i * 5, 5, &[0, 0, 1, 1 + i as u32, 2, 9])).collect();
        let data = tile(&[
            layer("road", &["class", "name"], &["street", "Rue Essai"], &[street]),
            layer(
                "poi_label",
                &["class", "name", "filterrank"],
                &["food_and_drink", "A1", "B2", "C3", "D4", "E5", "F6", "G7", "H8", "#1"],
                &places,
            ),
        ]);
        let map = setup_with(data, Charset::Braille, Some(&Palette::TRUECOLOR), &[]);
        let text = map.text();
        assert!(text[5].contains("Rue Essai"), "{text:#?}");
        assert!(found(&map, "D4").is_some() && found(&map, "E5").is_some(), "{text:#?}");
        let named =
            ["A1", "B2", "C3", "D4", "E5", "F6", "G7", "H8"].iter().filter(|n| found(&map, n).is_some()).count();
        assert!((3..8).contains(&named), "{named} named: {text:#?}");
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

// SPDX-License-Identifier: AGPL-3.0-only
//! The interactive map: tiles → composed frame → overlays → terminal.

pub mod cache;
pub mod caps;
pub mod compose;
pub mod graphics;
pub mod mvt;
pub mod projection;
pub mod raster;
pub mod renderer;
pub mod surroundings;
pub mod textmap;
pub mod tiles;
pub mod viewport;

use crate::api::{MapService, ServiceKind};
use crate::map::caps::{ColorChoice, ColorDepth, GraphicsProtocol, RenderMode, RendererChoice, TerminalCaps};
use crate::map::graphics::GraphicsEncoder;
use crate::map::mvt::VectorTile;
use crate::map::raster::TileImage;
use crate::map::raster::{Frame, Rgb};
use crate::map::textmap::{Charset, OverlayKind, OverlayLine, Palette, TextMap};
use crate::map::tiles::{NetworkState, TileLoaded, TileManager, TileSource, VectorSource};
use crate::map::viewport::{RasterSpec, ScreenTransform, Viewport};
use crate::utils::LatLon;
use crate::utils::format::{self, Units};
use crate::utils::geodesy;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::sync::Arc;

/// Upper bound on graphics frame size; larger areas are rendered at a lower
/// resolution and scaled by the terminal (kitty, iTerm2).
const MAX_GRAPHICS_PIXELS: u32 = 3_000_000;
/// Raster pixels per world pixel for text maps (one cell = 8×16 px).
const TEXT_SCALE: f64 = 1.0 / 8.0;
/// Minimum interval between Sixel or iTerm2 images.
const GRAPHICS_PACE: std::time::Duration = std::time::Duration::from_millis(150);

const ROUTE: Rgb = [37, 99, 235];
const ROUTE_CASING: Rgb = [12, 36, 97];
const ROUTE_ALTERNATIVE: Rgb = [128, 141, 168];
const LOCATION: Rgb = [30, 136, 229];
const LOCATION_APPROX: Rgb = [245, 140, 30];
const SELECTION: Rgb = [220, 40, 60];
const RESULT: Rgb = [0, 160, 190];
const RESULT_HIGHLIGHT: Rgb = [250, 190, 0];
const ORIGIN: Rgb = [30, 150, 70];
const DESTINATION: Rgb = [200, 40, 40];
const FAVORITE: Rgb = [235, 170, 0];
/// Tracks and waypoints loaded from files.
const TRACK: Rgb = [170, 60, 200];
/// Walking parts of a public transport route.
pub const ROUTE_WALK: Rgb = [110, 110, 120];
/// Routes and tracks on text maps, whose background is dark.
const TEXT_ROUTE: Rgb = [72, 156, 255];
const TEXT_ROUTE_ALTERNATIVE: Rgb = [150, 160, 186];
const TEXT_TRACK: Rgb = [218, 122, 242];
const WHITE: Rgb = [255, 255, 255];
const BLACK: Rgb = [0, 0, 0];

/// A route drawn on the map.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteLine {
    pub points: Arc<[LatLon]>,
    pub selected: bool,
    /// Drawn in this color rather than the route color (public transport
    /// lines, walks).
    pub color: Option<Rgb>,
}

/// The user's position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocationMark {
    pub position: LatLon,
    pub accuracy_m: Option<f64>,
    /// IP-based or otherwise coarse: drawn in a different color.
    pub approximate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MarkerKind {
    /// The point chosen with point selection.
    Selection,
    /// A numbered search result (1-based); `true` when highlighted.
    Result(usize, bool),
    Origin,
    Destination,
    Favorite,
    /// A waypoint loaded from a file.
    Waypoint,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Marker {
    pub position: LatLon,
    pub kind: MarkerKind,
}

/// Everything drawn on top of the tiles.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overlay {
    pub routes: Vec<RouteLine>,
    /// Lines loaded from GPX or GeoJSON files.
    pub tracks: Vec<Arc<[LatLon]>>,
    pub location: Option<LocationMark>,
    pub markers: Vec<Marker>,
    /// Crosshair of the point-selection mode.
    pub cursor: Option<LatLon>,
}

#[derive(Debug, Clone, PartialEq)]
struct FrameKey {
    center: LatLon,
    zoom: f64,
    spec: RasterSpec,
    tiles: u64,
    overlay: Overlay,
    mode: RenderMode,
}

/// Inputs of a cached text map.
#[derive(Debug, Clone, PartialEq)]
struct TextKey {
    center: LatLon,
    zoom: f64,
    size: (u16, u16),
    revision: u64,
    unicode: bool,
    charset: Charset,
    depth: ColorDepth,
    /// Routes and tracks, drawn as part of the map.
    lines: Vec<(Arc<[LatLon]>, Rgb, OverlayKind)>,
}

/// State of the map widget.
pub struct MapView {
    viewport: Viewport,
    tiles: TileManager<TileSource>,
    /// Vector tiles, for text maps.
    vectors: TileManager<VectorSource>,
    text_cache: Option<(TextKey, TextMap)>,
    /// Vector tile property holding names in the wanted language.
    name_key: String,
    /// Language of names and labels (IETF tag).
    language: String,
    caps: TerminalCaps,
    /// Style of character-cell maps (half blocks).
    style: String,
    /// Style of maps drawn with terminal graphics, where fine details stay
    /// legible.
    graphics_style: String,
    renderer: RendererChoice,
    color: ColorChoice,
    mode: RenderMode,
    depth: ColorDepth,
    note: Option<String>,
    encoder: Option<GraphicsEncoder>,
    cached: Option<(FrameKey, Frame)>,
    graphics_drawn: Option<(Rect, FrameKey)>,
    graphics_out: Vec<u8>,
    /// When the last image was sent, to pace slow protocols.
    graphics_sent: Option<std::time::Instant>,
    /// A newer frame is waiting for the pacing interval to pass.
    graphics_pending: bool,
    loading: usize,
}

impl MapView {
    pub fn new(
        viewport: Viewport,
        tiles: TileManager<TileSource>,
        vectors: TileManager<VectorSource>,
        caps: TerminalCaps,
        renderer: RendererChoice,
        color: ColorChoice,
    ) -> Self {
        let style = tiles.source().style.clone();
        let mut view = MapView {
            viewport,
            graphics_style: style.clone(),
            style,
            tiles,
            vectors,
            text_cache: None,
            name_key: "name_en".to_owned(),
            language: "en".to_owned(),
            caps,
            renderer,
            color,
            mode: RenderMode::Halfblock,
            depth: ColorDepth::Truecolor,
            note: None,
            encoder: None,
            cached: None,
            graphics_drawn: None,
            graphics_out: Vec::new(),
            graphics_sent: None,
            graphics_pending: false,
            loading: 0,
        };
        view.set_render_choice(renderer, color);
        view
    }

    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    pub fn viewport_mut(&mut self) -> &mut Viewport {
        &mut self.viewport
    }

    pub fn tiles(&self) -> &TileManager<TileSource> {
        &self.tiles
    }

    /// Applies a finished raster tile load; `true` when the map changed.
    pub fn on_tile_loaded(&mut self, loaded: TileLoaded<TileImage>) -> bool {
        self.tiles.on_loaded(loaded)
    }

    /// Applies a finished vector tile load; `true` when the map changed.
    pub fn on_vector_loaded(&mut self, loaded: TileLoaded<VectorTile>) -> bool {
        self.vectors.on_loaded(loaded)
    }

    /// State of the downloads the current renderer depends on.
    pub fn network_state(&self) -> NetworkState {
        if self.mode.is_text() { self.vectors.state() } else { self.tiles.state() }
    }

    /// Language of names on text maps and of the labels of raster tiles
    /// drawn in a chosen language (IETF tag, e.g. `en`).
    pub fn set_language(&mut self, language: &str) {
        self.language = language.to_owned();
        self.name_key = self.vectors.source().schema.name_key(language);
        self.text_cache = None;
        self.apply_style();
    }

    /// The map service the tiles come from.
    pub fn service(&self) -> ServiceKind {
        self.tiles.source().service
    }

    /// Switches to another map service: its client (`None` without
    /// credentials: nothing is fetched) and its styles.
    pub fn set_service(&mut self, kind: ServiceKind, client: Option<MapService>, style: &str, graphics_style: &str) {
        self.style = style.to_owned();
        self.graphics_style = graphics_style.to_owned();
        let source = self.raster_source(kind);
        self.tiles.set_service(client.clone(), source);
        self.vectors.set_service(client, VectorSource::of(kind));
        self.name_key = self.vectors.source().schema.name_key(&self.language);
        self.text_cache = None;
        self.cached = None;
        self.graphics_drawn = None;
    }

    /// The raster tiles of `service` for the current mode: its style, and
    /// tiles of twice the density for graphics on high-density displays.
    fn raster_source(&self, service: ServiceKind) -> TileSource {
        let graphics = matches!(self.mode, RenderMode::Graphics(_));
        let hidpi = graphics && self.device_scale() >= 2.0;
        TileSource::new(service, if graphics { &self.graphics_style } else { &self.style }, hidpi, &self.language)
    }

    pub fn mode(&self) -> RenderMode {
        self.mode
    }

    pub fn depth(&self) -> ColorDepth {
        self.depth
    }

    /// Why the configured renderer could not be used, if that happened.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// Tiles of the current view still loading.
    pub fn loading(&self) -> usize {
        self.loading
    }

    pub fn caps(&self) -> &TerminalCaps {
        &self.caps
    }

    /// Applies renderer settings; any image on screen is removed first.
    pub fn set_render_choice(&mut self, renderer: RendererChoice, color: ColorChoice) {
        self.renderer = renderer;
        self.color = color;
        let (mode, depth, note) = self.caps.resolve(renderer, color);
        if let Some(mut old) = self.encoder.take() {
            self.graphics_out.extend(old.clear());
        }
        self.mode = mode;
        self.depth = depth;
        self.note = note;
        self.encoder = match mode {
            RenderMode::Graphics(p) => Some(GraphicsEncoder::new(p)),
            _ => None,
        };
        self.cached = None;
        self.graphics_drawn = None;
        self.apply_style();
    }

    /// Points the tiles at the style of the current mode (and at tiles of
    /// twice the density for graphics on high-density displays).
    fn apply_style(&mut self) {
        let source = self.raster_source(self.service());
        if *self.tiles.source() != source {
            self.tiles.set_source(source);
            self.cached = None;
        }
    }

    /// The style in use now.
    pub fn style(&self) -> &str {
        &self.tiles.source().style
    }

    /// Uses the terminal's answers to capability queries (see
    /// [`caps::probe_terminal`]) and resolves the renderer again.
    pub fn apply_probe(&mut self, probe: caps::Probe) {
        self.caps.apply_probe(probe);
        self.set_render_choice(self.renderer, self.color);
    }

    /// A frame is waiting to be sent (slow protocols are paced).
    pub fn graphics_pending(&self) -> bool {
        self.graphics_pending
    }

    /// Sets the styles of character-cell maps and of terminal graphics; the
    /// one for the current mode is used.
    pub fn set_styles(&mut self, style: &str, graphics_style: &str) {
        self.style = style.to_owned();
        self.graphics_style = graphics_style.to_owned();
        self.apply_style();
    }

    /// Ratio of physical to logical pixels for terminal graphics, guessed from
    /// the cell height (Retina-class displays report about twice as many).
    fn device_scale(&self) -> f64 {
        match self.caps.cell_px {
            Some((_, h)) if h >= 28 => 2.0,
            _ => 1.0,
        }
    }

    fn cell_px(&self) -> (f64, f64) {
        let (w, h) = self.caps.cell_px.unwrap_or((8, 16));
        (w as f64, h as f64)
    }

    /// Raster geometry for a map area in the current mode.
    pub fn raster_spec(&self, area: Rect) -> RasterSpec {
        match self.mode {
            RenderMode::Graphics(protocol) => {
                let (cw, ch) = self.cell_px();
                let (mut w, mut h) = ((area.width as f64 * cw).max(1.0), (area.height as f64 * ch).max(1.0));
                let mut scale = self.device_scale();
                if protocol != GraphicsProtocol::Sixel && w * h > MAX_GRAPHICS_PIXELS as f64 {
                    let k = (MAX_GRAPHICS_PIXELS as f64 / (w * h)).sqrt();
                    w *= k;
                    h *= k;
                    scale *= k;
                }
                if protocol == GraphicsProtocol::Sixel {
                    // Sixel draws bands of six pixel rows: never let the last
                    // band spill below the map area.
                    h = ((h / 6.0).floor() * 6.0).max(6.0);
                }
                RasterSpec { width: w as u32, height: h as u32, scale }
            }
            // Text maps are drawn from vector data: a cell covers what it
            // would on an ordinary map shown at the terminal's resolution
            // (8×16 px), so that names have their usual size on it.
            RenderMode::Ascii | RenderMode::Braille => {
                RasterSpec { width: area.width.max(1) as u32, height: area.height.max(1) as u32 * 2, scale: TEXT_SCALE }
            }
            _ => RasterSpec { width: area.width.max(1) as u32, height: area.height.max(1) as u32 * 2, scale: 1.0 },
        }
    }

    pub fn transform(&self, area: Rect) -> ScreenTransform {
        self.viewport.transform(self.raster_spec(area))
    }

    /// Raster pixel at the center of a cell.
    fn cell_to_px(&self, area: Rect, col: u16, row: u16) -> (f64, f64) {
        let spec = self.raster_spec(area);
        let fx = spec.width as f64 / area.width.max(1) as f64;
        let fy = spec.height as f64 / area.height.max(1) as f64;
        ((col.saturating_sub(area.x) as f64 + 0.5) * fx, (row.saturating_sub(area.y) as f64 + 0.5) * fy)
    }

    /// Geographic position under a terminal cell.
    pub fn cell_to_geo(&self, area: Rect, col: u16, row: u16) -> LatLon {
        let (x, y) = self.cell_to_px(area, col, row);
        self.transform(area).to_geo(x, y)
    }

    /// Terminal cell showing `p`, if it is inside `area`.
    pub fn geo_to_cell(&self, area: Rect, p: LatLon) -> Option<(u16, u16)> {
        let spec = self.raster_spec(area);
        let (x, y) = self.viewport.transform(spec).to_screen(p);
        let col = (x / spec.width as f64 * area.width as f64).floor();
        let row = (y / spec.height as f64 * area.height as f64).floor();
        ((0.0..area.width as f64).contains(&col) && (0.0..area.height as f64).contains(&row))
            .then(|| (area.x + col as u16, area.y + row as u16))
    }

    /// World pixels (at the current zoom) covered by one cell.
    fn world_px_per_cell(&self, area: Rect) -> (f64, f64) {
        let spec = self.raster_spec(area);
        (
            spec.width as f64 / area.width.max(1) as f64 / spec.scale,
            spec.height as f64 / area.height.max(1) as f64 / spec.scale,
        )
    }

    /// Pans by a number of cells (fractions allowed).
    pub fn pan_cells(&mut self, area: Rect, cols: f64, rows: f64) {
        let (px, py) = self.world_px_per_cell(area);
        self.viewport.pan(cols * px, rows * py);
    }

    /// Zooms by `delta` levels keeping the point under `cell` in place.
    pub fn zoom_at_cell(&mut self, area: Rect, col: u16, row: u16, delta: f64) {
        let (x, y) = self.cell_to_px(area, col, row);
        let spec = self.raster_spec(area);
        let anchor = ((x - spec.width as f64 / 2.0) / spec.scale, (y - spec.height as f64 / 2.0) / spec.scale);
        let target = (self.viewport.zoom() + delta).round();
        self.viewport.zoom_around(target, anchor);
    }

    /// A scale bar for `area`: its length in cells and its label.
    pub fn scale_bar(&self, area: Rect, units: Units, max_cells: u16) -> Option<(u16, String)> {
        let spec = self.raster_spec(area);
        let meters_per_cell = self.transform(area).meters_per_px() * spec.width as f64 / area.width.max(1) as f64;
        if !meters_per_cell.is_finite() || meters_per_cell <= 0.0 {
            return None;
        }
        let unit_m = match units {
            Units::Metric => 1.0,
            Units::Imperial => 0.3048,
        };
        let max_len = meters_per_cell * max_cells as f64;
        let mut best = None;
        let mut magnitude = 1.0;
        while magnitude * unit_m <= max_len * 10.0 {
            for step in [1.0, 2.0, 5.0] {
                let len_units = step * magnitude;
                let len_m = len_units * unit_m;
                if len_m <= max_len {
                    best = Some(len_m);
                }
            }
            magnitude *= 10.0;
        }
        let len_m = best?;
        let cells = (len_m / meters_per_cell).round().max(1.0) as u16;
        Some((cells, format::distance(len_m, units)))
    }

    /// Escape sequences to write after the frame (terminal graphics).
    pub fn take_graphics_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.graphics_out)
    }

    /// Forces the image to be sent again (after the screen was cleared).
    pub fn invalidate_graphics(&mut self) {
        self.graphics_drawn = None;
    }

    /// Removes any image from the screen (before exiting).
    pub fn clear_graphics(&mut self) -> Vec<u8> {
        self.graphics_drawn = None;
        let mut out = self.take_graphics_output();
        if let Some(enc) = self.encoder.as_mut() {
            out.extend(enc.clear());
        }
        out
    }

    /// Draws the map into `area`.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer, overlay: &Overlay) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        if self.mode.is_text() {
            self.render_text(area, buf, overlay);
            return;
        }
        let spec = self.raster_spec(area);
        let key = FrameKey {
            center: self.viewport.center(),
            zoom: self.viewport.zoom(),
            spec,
            tiles: self.tiles.revision(),
            overlay: overlay.clone(),
            mode: self.mode,
        };
        if self.cached.as_ref().map(|(k, _)| k) != Some(&key) {
            let source = self.tiles.source().clone();
            let fallback = if source.is_dark() { [40, 42, 46] } else { [232, 229, 222] };
            let tiles = &mut self.tiles;
            let composition = compose::compose(
                &self.viewport,
                spec,
                source.tile_px(),
                source.max_zoom(),
                &mut |id| tiles.get(id),
                [24, 26, 30],
                fallback,
            );
            self.tiles.request(&composition.visible);
            self.loading = composition.missing;
            let mut frame = composition.frame;
            let transform = self.viewport.transform(spec);
            draw_pixels(&mut frame, &transform, overlay, self.mode, spec.scale);
            self.cached = Some((key.clone(), frame));
        }
        let (_, frame) = self.cached.as_ref().expect("frame composed above");
        match self.mode {
            RenderMode::Halfblock => {
                renderer::halfblock(frame, area, buf, self.depth);
                draw_cells(Some(frame), &self.viewport.transform(spec), area, buf, overlay, false, self.depth);
            }
            RenderMode::Ascii | RenderMode::Braille => unreachable!("drawn by render_text"),
            RenderMode::Graphics(_) => {
                for y in area.top()..area.bottom() {
                    for x in area.left()..area.right() {
                        if let Some(cell) = buf.cell_mut((x, y)) {
                            cell.set_diff_option(CellDiffOption::Skip);
                        }
                    }
                }
                let up_to_date = self.graphics_drawn.as_ref().is_some_and(|(a, k)| *a == area && *k == key);
                // Sixel and iTerm2 images are slow for terminals to decode:
                // while panning, send at most one every GRAPHICS_PACE.
                let paced =
                    matches!(self.mode, RenderMode::Graphics(GraphicsProtocol::Sixel | GraphicsProtocol::Iterm2))
                        && self.graphics_drawn.as_ref().is_some_and(|(a, _)| *a == area)
                        && self.graphics_sent.is_some_and(|t| t.elapsed() < GRAPHICS_PACE);
                self.graphics_pending = !up_to_date && paced;
                if !up_to_date
                    && !paced
                    && let Some(encoder) = self.encoder.as_mut()
                {
                    self.graphics_out.extend(encoder.encode(frame, area));
                    self.graphics_drawn = Some((area, key));
                    self.graphics_sent = Some(std::time::Instant::now());
                }
            }
        }
    }
}

impl MapView {
    /// A text map, drawn from vector tiles (see [`textmap`]).
    fn render_text(&mut self, area: Rect, buf: &mut Buffer, overlay: &Overlay) {
        let charset = if self.mode == RenderMode::Braille { Charset::Braille } else { Charset::Ascii };
        let spec = self.raster_spec(area);
        let transform = self.viewport.transform(spec);
        let zoom = self.viewport.zoom();
        // The circle around the position, tracks, then the other routes,
        // then the selected one on top.
        let mut lines: Vec<(Arc<[LatLon]>, Rgb, OverlayKind)> = Vec::new();
        if let Some(loc) = overlay.location
            && let Some(accuracy) = loc.accuracy_m.filter(|a| *a > 0.0)
            // From a radius that clears the position's own marker.
            && (1.5..20_000.0).contains(&(accuracy / transform.meters_per_px()))
        {
            let ring: Arc<[LatLon]> =
                (0..=72).map(|i| geodesy::destination(loc.position, f64::from(i) * 5.0, accuracy)).collect();
            let color = textmap::visible_on_dark(if loc.approximate { LOCATION_APPROX } else { LOCATION });
            lines.push((ring, color, OverlayKind::Accuracy));
        }
        lines.extend(overlay.tracks.iter().map(|t| (t.clone(), TEXT_TRACK, OverlayKind::Track)));
        let mut routes: Vec<&RouteLine> = overlay.routes.iter().collect();
        routes.sort_by_key(|r| r.selected);
        for route in routes {
            lines.push(if route.selected {
                let color = route.color.map_or(TEXT_ROUTE, textmap::visible_on_dark);
                (route.points.clone(), color, OverlayKind::Route)
            } else {
                (route.points.clone(), TEXT_ROUTE_ALTERNATIVE, OverlayKind::Alternative)
            });
        }
        let key = TextKey {
            center: self.viewport.center(),
            zoom,
            size: (area.width, area.height),
            revision: self.vectors.revision(),
            unicode: self.caps.unicode,
            charset,
            depth: self.depth,
            lines,
        };
        if self.text_cache.as_ref().map(|(k, _)| k) != Some(&key) {
            // Vector tiles are made for 512-pixel display: zoom z of the
            // web map convention uses tiles of zoom z - 1.
            let z = ((zoom - 1.0).floor() as i64).clamp(0, i64::from(self.vectors.source().max_zoom())) as u8;
            debug_assert_eq!(spec.scale, TEXT_SCALE);
            let visible = transform.visible_tiles(z);
            self.vectors.request(&visible);
            let mut tiles = Vec::new();
            let mut missing = 0;
            for id in &visible {
                if let Some(tile) = self.vectors.get(*id) {
                    tiles.push((*id, tile));
                    continue;
                }
                missing += 1;
                // A loaded ancestor (less detailed) stands in meanwhile.
                let ancestor = (1..=3).find_map(|levels| {
                    let a = id.ancestor(levels)?;
                    self.vectors.get(a).map(|t| (a, t))
                });
                if let Some((a, t)) = ancestor
                    && !tiles.iter().any(|(i, _)| *i == a)
                {
                    tiles.push((a, t));
                }
            }
            self.loading = missing;
            let palette = match self.depth {
                ColorDepth::Truecolor => Some(&Palette::TRUECOLOR),
                ColorDepth::Ansi256 | ColorDepth::Ansi16 => Some(&Palette::INDEXED),
                ColorDepth::Mono => None,
            };
            let options = textmap::Options {
                schema: self.vectors.source().schema,
                zoom,
                name_key: &self.name_key,
                unicode: self.caps.unicode,
                charset,
                palette,
            };
            let overlay_lines: Vec<OverlayLine<'_>> = key
                .lines
                .iter()
                .map(|(points, color, kind)| OverlayLine { points, color: *color, kind: *kind })
                .collect();
            let map = textmap::render(
                &tiles,
                &transform,
                area.width as usize,
                area.height as usize,
                &options,
                &overlay_lines,
            );
            self.text_cache = Some((key, map));
        }
        let (_, map) = self.text_cache.as_ref().expect("map drawn above");
        let depth = self.depth;
        let color = |c: Rgb| if depth == ColorDepth::Mono { Color::Reset } else { renderer::to_color(c, depth) };
        for row in 0..area.height {
            for col in 0..area.width {
                let (Some(glyph), Some(cell)) =
                    (map.get(col as usize, row as usize), buf.cell_mut((area.x + col, area.y + row)))
                else {
                    continue;
                };
                cell.set_char(glyph.ch).set_fg(color(glyph.fg)).set_bg(glyph.bg.map_or(Color::Reset, color));
                if glyph.bold {
                    cell.modifier.insert(Modifier::BOLD);
                }
            }
        }
        // Names, markers and shields, over the cells: only shields change
        // the background.
        for text in &map.texts {
            if text.row >= area.height || text.col >= area.width {
                continue;
            }
            let mut style = Style::default().fg(color(text.fg));
            if let Some(bg) = text.bg.filter(|_| depth != ColorDepth::Mono) {
                style = style.bg(color(bg));
            }
            // The cells underneath may be bold (main roads): say which.
            style = if text.bold { style.add_modifier(Modifier::BOLD) } else { style.remove_modifier(Modifier::BOLD) };
            let room = (area.width - text.col) as usize;
            buf.set_stringn(area.x + text.col, area.y + text.row, &text.text, room, style);
        }
        draw_cells(None, &transform, area, buf, overlay, charset == Charset::Ascii, self.depth);
    }
}

/// Overlays drawn into the raster. Routes and accuracy circles are drawn in
/// every mode; markers only for terminal graphics (character modes use
/// glyphs, see [`draw_cells`]).
fn draw_pixels(frame: &mut Frame, t: &ScreenTransform, overlay: &Overlay, mode: RenderMode, scale: f64) {
    let graphics = matches!(mode, RenderMode::Graphics(_));
    if let Some(loc) = overlay.location
        && let Some(acc) = loc.accuracy_m.filter(|a| *a > 0.0)
    {
        let radius = acc / t.meters_per_px();
        let color = if loc.approximate { LOCATION_APPROX } else { LOCATION };
        let center = t.to_screen(loc.position);
        if radius > 3.0 && radius < 20_000.0 {
            let width = if graphics { 2.0 * scale } else { 1.0 };
            frame.circle(center, radius, width, color, 0.8);
        }
    }
    for track in &overlay.tracks {
        let points = t.line_to_screen(track);
        frame.polyline(&points, if graphics { 3.0 * scale } else { 1.0 }, TRACK, graphics);
    }
    // Alternatives first so the selected route is on top.
    let mut routes: Vec<&RouteLine> = overlay.routes.iter().collect();
    routes.sort_by_key(|r| r.selected);
    for route in routes {
        let points = t.line_to_screen(&route.points);
        if graphics {
            if route.selected {
                frame.polyline(&points, 7.0 * scale, ROUTE_CASING, true);
                frame.polyline(&points, 4.5 * scale, route.color.unwrap_or(ROUTE), true);
            } else {
                frame.polyline(&points, 4.0 * scale, ROUTE_ALTERNATIVE, true);
            }
        } else {
            let color = if route.selected { route.color.unwrap_or(ROUTE) } else { ROUTE_ALTERNATIVE };
            frame.polyline(&points, 1.0, color, false);
        }
    }
    if !graphics {
        return;
    }
    let glyph_scale = (scale * 1.5).round().max(1.0) as u32;
    let r = 8.0 * scale;
    if let Some(loc) = overlay.location {
        let color = if loc.approximate { LOCATION_APPROX } else { LOCATION };
        frame.disc(t.to_screen(loc.position), 5.0 * scale, color, 1.0, Some((WHITE, 2.0 * scale)));
    }
    for marker in &overlay.markers {
        let at = t.to_screen(marker.position);
        let (color, label) = match marker.kind {
            MarkerKind::Selection => (SELECTION, None),
            MarkerKind::Result(n, highlighted) => {
                let label = char::from_digit(n as u32, 10).filter(|_| n < 10).unwrap_or('+');
                (if highlighted { RESULT_HIGHLIGHT } else { RESULT }, Some(label))
            }
            MarkerKind::Origin => (ORIGIN, Some('A')),
            MarkerKind::Destination => (DESTINATION, Some('B')),
            MarkerKind::Favorite => (FAVORITE, None),
            MarkerKind::Waypoint => (TRACK, None),
        };
        frame.disc(at, r, color, 1.0, Some((WHITE, 2.0 * scale)));
        match label {
            Some(ch) => frame.glyph(at, ch, glyph_scale, if color == RESULT_HIGHLIGHT { BLACK } else { WHITE }),
            None => frame.disc(at, 2.5 * scale, WHITE, 1.0, None),
        }
    }
    if let Some(cursor) = overlay.cursor {
        let (x, y) = t.to_screen(cursor);
        let arm = 12.0 * scale;
        for (a, b) in [((x - arm, y), (x + arm, y)), ((x, y - arm), (x, y + arm))] {
            frame.line(a, b, 4.0 * scale, BLACK, true);
            frame.line(a, b, 2.0 * scale, WHITE, true);
        }
    }
}

/// Markers and crosshair as character glyphs (half-block and text maps).
/// `frame` is the raster under the cells, when there is one.
fn draw_cells(
    frame: Option<&Frame>,
    t: &ScreenTransform,
    area: Rect,
    buf: &mut Buffer,
    overlay: &Overlay,
    ascii: bool,
    depth: ColorDepth,
) {
    let to_cell = |p: LatLon| {
        let (x, y) = t.to_screen(p);
        (x.floor() as i64, (y / 2.0).floor() as i64)
    };
    let mut put = |(col, row): (i64, i64), symbol: &str, fg: Rgb, bg: Option<Rgb>| {
        if !(0..area.width as i64).contains(&col) || !(0..area.height as i64).contains(&row) {
            return;
        }
        let (col, row) = (col as u16, row as u16);
        let under =
            frame.map(|f| renderer::average(f.get(col as u32, row as u32 * 2), f.get(col as u32, row as u32 * 2 + 1)));
        if let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) {
            let fg_color = if depth == ColorDepth::Mono { Color::Reset } else { renderer::to_color(fg, depth) };
            cell.set_symbol(symbol).set_fg(fg_color);
            match (bg, under) {
                _ if depth == ColorDepth::Mono => {}
                (Some(b), _) => {
                    cell.set_bg(renderer::to_color(b, depth));
                }
                (None, Some(u)) => {
                    cell.set_bg(renderer::to_color(u, depth));
                }
                // On a text map the cell keeps the map's background.
                (None, None) => {}
            }
            cell.modifier.insert(Modifier::BOLD);
        }
    };
    if let Some(loc) = overlay.location {
        let color = if loc.approximate { LOCATION_APPROX } else { LOCATION };
        put(to_cell(loc.position), if ascii { "@" } else { "●" }, WHITE, Some(color));
    }
    for marker in &overlay.markers {
        let digit;
        let (symbol, fg, bg): (&str, Rgb, Option<Rgb>) = match marker.kind {
            MarkerKind::Selection => (if ascii { "X" } else { "◆" }, WHITE, Some(SELECTION)),
            MarkerKind::Result(n, highlighted) => {
                digit = if n < 10 { n.to_string() } else { "+".to_owned() };
                (digit.as_str(), BLACK, Some(if highlighted { RESULT_HIGHLIGHT } else { RESULT }))
            }
            MarkerKind::Origin => ("A", WHITE, Some(ORIGIN)),
            MarkerKind::Destination => ("B", WHITE, Some(DESTINATION)),
            MarkerKind::Favorite => (if ascii { "*" } else { "★" }, FAVORITE, None),
            MarkerKind::Waypoint => {
                (if ascii { "o" } else { "◇" }, if frame.is_some() { TRACK } else { TEXT_TRACK }, None)
            }
        };
        put(to_cell(marker.position), symbol, fg, bg);
    }
    if let Some(cursor) = overlay.cursor {
        put(to_cell(cursor), if ascii { "+" } else { "╋" }, [255, 230, 0], None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::caps::TerminalCaps;
    use crate::map::tiles::Notify;

    fn view(mode: RendererChoice) -> MapView {
        let notify: Notify<TileImage> = Arc::new(|_| {});
        let tiles = TileManager::new(
            None,
            None,
            TileSource::new(ServiceKind::Mapbox, "mapbox/streets-v12", false, "en"),
            notify,
        );
        let vector_notify: Notify<VectorTile> = Arc::new(|_| {});
        let vectors = TileManager::new(None, None, VectorSource::streets(), vector_notify);
        let caps = TerminalCaps {
            color: ColorDepth::Truecolor,
            unicode: true,
            graphics: None,
            cell_px: Some((10, 20)),
            multiplexer: false,
            imageless: None,
            braille_font: true,
            probe: None,
        };
        MapView::new(
            Viewport::new(LatLon { lat: 44.8378, lon: -0.5792 }, 14.0),
            tiles,
            vectors,
            caps,
            mode,
            ColorChoice::Auto,
        )
    }

    #[test]
    fn style_follows_the_renderer() {
        // The test terminal reports its cell size, so graphics can be forced.
        let mut v = view(RendererChoice::Halfblock);
        v.set_styles("mapbox/streets-v12", "mapbox/standard");
        assert_eq!(v.style(), "mapbox/streets-v12");
        v.set_render_choice(RendererChoice::Kitty, ColorChoice::Auto);
        assert!(matches!(v.mode(), RenderMode::Graphics(_)));
        assert_eq!(v.style(), "mapbox/standard");
        // Changing the graphics style applies at once; the other waits.
        v.set_styles("mapbox/dark-v11", "mapbox/standard-satellite");
        assert_eq!(v.style(), "mapbox/standard-satellite");
        assert!(v.tiles().source().is_satellite());
        v.set_render_choice(RendererChoice::Halfblock, ColorChoice::Auto);
        assert_eq!(v.style(), "mapbox/dark-v11");
    }

    #[test]
    fn cell_and_geo_conversions_agree() {
        let area = Rect::new(2, 1, 80, 30);
        for mode in [RendererChoice::Halfblock, RendererChoice::Kitty, RendererChoice::Braille, RendererChoice::Ascii] {
            let v = view(mode);
            let p = v.cell_to_geo(area, 30, 12);
            assert_eq!(v.geo_to_cell(area, p), Some((30, 12)), "{mode:?}");
            assert_eq!(v.geo_to_cell(area, LatLon { lat: 0.0, lon: 0.0 }), None);
        }
    }

    #[test]
    fn halfblock_render_draws_markers() {
        let mut v = view(RendererChoice::Halfblock);
        let area = Rect::new(0, 0, 40, 12);
        let mut buf = Buffer::empty(area);
        let center = v.viewport().center();
        let overlay =
            Overlay { markers: vec![Marker { position: center, kind: MarkerKind::Origin }], ..Overlay::default() };
        v.render(area, &mut buf, &overlay);
        assert_eq!(buf[(20, 6)].symbol(), "A");
        assert_eq!(buf[(0, 0)].symbol(), "▀");
        assert!(v.take_graphics_output().is_empty());
        // No token: every visible tile is reported as missing.
        assert!(v.loading() > 0);
    }

    #[test]
    fn text_maps_draw_routes_and_markers_on_their_own_background() {
        let area = Rect::new(0, 0, 40, 12);
        let overlay = |v: &MapView| {
            // A route across the middle of the map, a favorite at its center.
            let t = v.transform(area);
            let route: Arc<[LatLon]> = Arc::from(vec![t.to_geo(2.0, 12.0), t.to_geo(38.0, 12.0)]);
            Overlay {
                routes: vec![RouteLine { points: route, selected: true, color: None }],
                markers: vec![Marker { position: v.viewport().center(), kind: MarkerKind::Favorite }],
                ..Overlay::default()
            }
        };
        let land = Color::Rgb(24, 27, 33);

        let mut v = view(RendererChoice::Braille);
        assert_eq!(v.mode(), RenderMode::Braille);
        let mut buf = Buffer::empty(area);
        v.render(area, &mut buf, &overlay(&v));
        // No tiles without a network: land, in the map's own color.
        assert_eq!((buf[(1, 1)].symbol(), buf[(1, 1)].bg), (" ", land));
        assert!(v.loading() > 0);
        // The route: braille dots in the route's color, in bold.
        let cell = &buf[(10, 6)];
        assert!(cell.symbol().chars().all(|c| ('\u{2801}'..='\u{28ff}').contains(&c)), "{:?}", cell.symbol());
        assert_eq!(cell.fg, Color::Rgb(TEXT_ROUTE[0], TEXT_ROUTE[1], TEXT_ROUTE[2]));
        assert!(cell.modifier.contains(Modifier::BOLD));
        // The favorite's star keeps the map's background.
        assert_eq!((buf[(20, 6)].symbol(), buf[(20, 6)].bg), ("★", land));
        assert!(v.take_graphics_output().is_empty());

        // ASCII: the route as asterisks, the favorite as one too.
        let mut v = view(RendererChoice::Ascii);
        let mut buf = Buffer::empty(area);
        v.render(area, &mut buf, &overlay(&v));
        assert_eq!((buf[(10, 6)].symbol(), buf[(20, 6)].symbol()), ("*", "*"));
        assert_eq!(buf[(1, 1)].bg, land);

        // Without colors nothing is painted.
        let mut v = view(RendererChoice::Braille);
        v.set_render_choice(RendererChoice::Braille, ColorChoice::None);
        let mut buf = Buffer::empty(area);
        v.render(area, &mut buf, &overlay(&v));
        assert_eq!((buf[(1, 1)].bg, buf[(10, 6)].fg), (Color::Reset, Color::Reset));
    }

    #[test]
    fn text_maps_draw_the_circle_around_the_position() {
        let area = Rect::new(0, 0, 40, 12);
        let ring = textmap::visible_on_dark(LOCATION);
        let ring = Color::Rgb(ring[0], ring[1], ring[2]);
        // The cells of the middle row, left of the position, with the circle's color.
        let on_ring = |buf: &Buffer| -> Vec<(u16, String)> {
            (0..19).filter(|x| buf[(*x, 6)].fg == ring).map(|x| (x, buf[(x, 6)].symbol().to_owned())).collect()
        };
        for (renderer, radius) in [(RendererChoice::Braille, 6.25), (RendererChoice::Ascii, 6.5)] {
            let mut v = view(renderer);
            let accuracy_m = radius * v.transform(area).meters_per_px();
            let position = v.viewport().center();
            let location = |accuracy_m| Overlay {
                location: Some(LocationMark { position, accuracy_m: Some(accuracy_m), approximate: false }),
                ..Overlay::default()
            };
            let mut buf = Buffer::empty(area);
            let overlay = location(accuracy_m);
            v.render(area, &mut buf, &overlay);
            // A circle of that many cells around the position's marker.
            let cells = on_ring(&buf);
            assert_eq!(cells.len(), 1, "{renderer:?} {cells:?}");
            let (x, symbol) = &cells[0];
            assert_eq!(*x, 13, "{renderer:?}");
            if renderer == RendererChoice::Braille {
                assert!(symbol.chars().all(|c| ('\u{2801}'..='\u{28ff}').contains(&c)), "{symbol:?}");
                assert_eq!(buf[(20, 6)].symbol(), "●");
            } else {
                assert_eq!((symbol.as_str(), buf[(20, 6)].symbol()), (".", "@"));
            }
            // Too small to be told from the marker: no circle.
            let mut buf = Buffer::empty(area);
            let overlay = location(accuracy_m / 6.0);
            v.render(area, &mut buf, &overlay);
            assert!(on_ring(&buf).is_empty());
        }
    }

    #[test]
    fn graphics_render_skips_cells_and_sends_image_once() {
        let mut v = view(RendererChoice::Kitty);
        assert_eq!(v.mode(), RenderMode::Graphics(GraphicsProtocol::Kitty));
        let area = Rect::new(0, 0, 20, 6);
        let mut buf = Buffer::empty(area);
        v.render(area, &mut buf, &Overlay::default());
        assert_eq!(buf[(3, 3)].diff_option, CellDiffOption::Skip);
        let first = v.take_graphics_output();
        assert!(first.windows(4).any(|w| w == b"\x1b_Ga"));
        v.render(area, &mut buf, &Overlay::default());
        assert!(v.take_graphics_output().is_empty(), "unchanged frame is not resent");
        v.invalidate_graphics();
        v.render(area, &mut buf, &Overlay::default());
        assert!(!v.take_graphics_output().is_empty());
        assert!(!v.clear_graphics().is_empty());
    }

    #[test]
    fn scale_bar_uses_round_numbers() {
        let v = view(RendererChoice::Halfblock);
        let area = Rect::new(0, 0, 100, 40);
        let (cells, label) = v.scale_bar(area, Units::Metric, 12).unwrap();
        // About 6.8 m per cell at zoom 14 in Bordeaux: 50 m fits in 12 cells.
        assert_eq!(label, "50 m");
        assert!((7..=8).contains(&cells), "{cells}");
        let (_, imperial) = v.scale_bar(area, Units::Imperial, 12).unwrap();
        assert!(imperial.ends_with("ft"), "{imperial}");
    }

    #[test]
    fn pan_and_zoom_in_cells() {
        let mut v = view(RendererChoice::Halfblock);
        let area = Rect::new(0, 0, 80, 24);
        let before = v.cell_to_geo(area, 50, 10);
        v.pan_cells(area, 10.0, 5.0);
        let after = v.cell_to_geo(area, 40, 5);
        assert!((before.lat - after.lat).abs() < 1e-9 && (before.lon - after.lon).abs() < 1e-9);
        let anchor = v.cell_to_geo(area, 60, 6);
        v.zoom_at_cell(area, 60, 6, 1.0);
        assert_eq!(v.viewport().zoom(), 15.0);
        let again = v.cell_to_geo(area, 60, 6);
        assert!((anchor.lat - again.lat).abs() < 1e-4 && (anchor.lon - again.lon).abs() < 1e-4);
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
//! The information panel: one renderer per view.

use crate::api::nearby::{self, Elevation};
use crate::api::search::Place;
use crate::api::{MapService, Notices, ServiceKind};
use crate::app::{
    ADDRESS_ACCURACY_M, App, Editing, Endpoint, Focus, ListHit, ListTarget, Loadable, PLACES_FORM_ROWS,
    ROUTE_FORM_ROWS, Setting, View,
};
use crate::geolocation::{PositionSource, ProviderChoice};
use crate::map::projection::{self, TileId};
use crate::routing::TravelMode;
use crate::ui::input::TextInput;
use crate::ui::theme::Theme;
use crate::utils::format::{self, Units};
use crate::utils::{LatLon, geodesy};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

const NOT_PROVIDED: &str = "not provided";

pub fn draw(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let focused = app.focus == Focus::Panel || app.editing.is_some();
    let block = Block::bordered()
        .border_type(if app.map.caps().unicode { BorderType::Rounded } else { BorderType::Plain })
        .border_style(theme.border(focused))
        .title(Line::from(Span::styled(format!(" {} ", app.view.title()), theme.strong())));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    match app.view {
        View::Info => info(frame, inner, app, theme),
        View::Search => search(frame, inner, app, theme),
        View::Places => places(frame, inner, app, theme),
        View::Route => route(frame, inner, app, theme),
        View::Location => location(frame, inner, app, theme),
        View::Favorites => favorites(frame, inner, app, theme),
        View::Settings => settings(frame, inner, app, theme),
        View::Help => help(frame, inner, app, theme),
        View::About => about(frame, inner, app, theme),
        View::Navigation => navigation(frame, inner, app, theme),
    }
    if let Some(editing) = app.editing {
        let prompt = match editing {
            Editing::FavoriteName => Some(("Save favorite as", &app.favorites_view.name, "a name, e.g. Home")),
            Editing::FavoriteRename => Some(("Rename favorite", &app.favorites_view.name, "new name")),
            Editing::ManualLocation => Some(("Manual position", &app.manual_input, "lat,lon e.g. 44.8378,-0.5792")),
            Editing::RouteAddress(Endpoint::Origin) => {
                Some(("Route origin", &app.route.address, "address, place or lat,lon"))
            }
            Editing::RouteAddress(Endpoint::Destination) => {
                Some(("Route destination", &app.route.address, "address, place or lat,lon"))
            }
            _ => None,
        };
        if let Some((title, input, placeholder)) = prompt
            && inner.height >= 3
        {
            let box_area = Rect::new(inner.x, inner.y + inner.height - 3, inner.width, 3);
            frame.render_widget(Clear, box_area);
            let block = Block::bordered()
                .border_style(theme.accent())
                .title(Span::styled(format!(" {title} "), theme.accent()));
            let line_area = block.inner(box_area);
            frame.render_widget(block, box_area);
            input_line(frame, line_area, "", input, true, placeholder, theme);
        }
    }
}

// ----- Helpers -----

fn kv(theme: &Theme, label: &str, value: impl Into<String>) -> Line<'static> {
    Line::from(vec![Span::styled(format!(" {label:<11} "), theme.dim()), Span::styled(value.into(), theme.text())])
}

fn kv_missing(theme: &Theme, label: &str, why: &str) -> Line<'static> {
    Line::from(vec![Span::styled(format!(" {label:<11} "), theme.dim()), Span::styled(why.to_owned(), theme.dim())])
}

fn section(theme: &Theme, title: &str) -> Line<'static> {
    Line::from(Span::styled(format!(" ── {title} ──"), theme.accent2()))
}

fn note(theme: &Theme, text: impl Into<String>) -> Line<'static> {
    Line::from(Span::styled(format!(" {}", text.into()), theme.dim()))
}

fn spinner(app: &App) -> &'static str {
    let frames = if app.map.caps().unicode { super::SPINNER } else { super::SPINNER_ASCII };
    frames[app.spinner % frames.len()]
}

fn loading(app: &App, theme: &Theme, what: &str) -> Line<'static> {
    Line::from(Span::styled(format!(" {} {what}", spinner(app)), theme.accent2()))
}

fn paragraph(frame: &mut Frame, area: Rect, lines: Vec<Line<'static>>, scroll: u16) {
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((scroll, 0)), area);
}

/// One-line text field with a label; places the terminal cursor when active.
fn input_line(
    frame: &mut Frame,
    area: Rect,
    label: &str,
    input: &TextInput,
    active: bool,
    placeholder: &str,
    theme: &Theme,
) {
    let label_text = if label.is_empty() { String::new() } else { format!(" {label} ") };
    let label_width = label_text.width() as u16;
    let available = area.width.saturating_sub(label_width + 1) as usize;
    let text = input.text();
    let cursor = input.cursor_width();
    // Scroll horizontally so the cursor stays visible.
    let skip = cursor.saturating_sub(available.saturating_sub(1));
    let mut shown = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if width >= skip && width - skip + w <= available {
            shown.push(ch);
        }
        width += w;
    }
    let mut spans = vec![Span::styled(label_text, theme.accent())];
    if text.is_empty() && !placeholder.is_empty() {
        spans.push(Span::styled(placeholder.to_owned(), theme.dim()));
    } else {
        spans.push(Span::styled(shown, if active { theme.strong() } else { theme.text() }));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    if active {
        let x = area.x + label_width + (cursor - skip) as u16;
        frame.set_cursor_position(Position::new(x.min(area.x + area.width.saturating_sub(1)), area.y));
    }
}

fn list_items<'a>(rows: Vec<Line<'a>>) -> Vec<ListItem<'a>> {
    rows.into_iter().map(ListItem::new).collect()
}

/// Renders a selectable list and registers it for mouse clicks.
/// `hit` is what clicking selects and the logical index of the first row.
fn selectable_list(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    rows: Vec<Line<'static>>,
    selected: Option<usize>,
    (target, base): (ListTarget, usize),
    theme: &Theme,
) {
    let highlight = if app.focus == Focus::Panel || app.editing.is_some() { theme.selected() } else { theme.text() };
    let list = List::new(list_items(rows)).highlight_style(highlight);
    let mut state = ListState::default().with_selected(selected);
    frame.render_stateful_widget(list, area, &mut state);
    app.hits.lists.push(ListHit { area, offset: state.offset(), target, base });
}

fn distance_and_bearing(from: LatLon, to: LatLon, units: Units) -> String {
    let d = geodesy::distance_m(from, to);
    if d < 1.0 {
        return "0 m".into();
    }
    format!("{} {}", format::distance(d, units), format::compass_point(geodesy::bearing_deg(from, to)))
}

fn human_type(feature_type: &str) -> &str {
    match feature_type {
        "poi" => "point of interest",
        "place" => "city / town",
        "secondary_address" => "unit",
        other => other,
    }
}

/// Details of a search result. Missing business information is shown
/// as such, distinct from data reported as absent (e.g. a closed day).
fn place_lines(theme: &Theme, place: &Place, reference: Option<(LatLon, &str)>, units: Units) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(Span::styled(format!(" {}", place.name), theme.strong()))];
    lines.push(kv(theme, "Type", human_type(&place.feature_type).to_owned()));
    if !place.categories.is_empty() {
        lines.push(kv(theme, "Categories", place.categories.join(", ")));
    } else if place.feature_type == "poi" {
        lines.push(kv_missing(theme, "Categories", NOT_PROVIDED));
    }
    match place.address_line() {
        Some(a) => lines.push(kv(theme, "Address", a.to_owned())),
        None => lines.push(kv_missing(theme, "Address", NOT_PROVIDED)),
    }
    lines.push(kv(theme, "Coordinates", place.position.to_decimal_string()));
    if let Some((from, label)) = reference {
        lines.push(kv(
            theme,
            "Distance",
            format!("{} from {label}", distance_and_bearing(from, place.position, units)),
        ));
    }
    let ctx = &place.context;
    if let Some(city) = ctx.city() {
        lines.push(kv(theme, "City", city.to_owned()));
    }
    if let Some(r) = &ctx.region {
        lines.push(kv(theme, "Region", r.clone()));
    }
    if let Some(c) = &ctx.country {
        let code = ctx.country_code.as_deref().map(|c| format!(" ({c})")).unwrap_or_default();
        lines.push(kv(theme, "Country", format!("{c}{code}")));
    }
    if let Some(p) = &ctx.postcode {
        lines.push(kv(theme, "Postcode", p.clone()));
    }
    if !place.brand.is_empty() {
        lines.push(kv(theme, "Brand", place.brand.join(", ")));
    }
    if place.feature_type != "poi" {
        return lines;
    }
    let m = &place.metadata;
    lines.push(section(theme, "Contact"));
    for (label, value) in [("Phone", &m.phone), ("Website", &m.website), ("Email", &m.email)] {
        match value {
            Some(v) => lines.push(kv(theme, label, v.clone())),
            None => lines.push(kv_missing(theme, label, NOT_PROVIDED)),
        }
    }
    match m.rating {
        Some(r) => {
            let mut text = format!("{r:.1} / 5");
            if let Some(n) = m.review_count {
                text.push_str(&format!(" ({n} reviews)"));
            }
            if let Some(p) = &m.rating_provider {
                text.push_str(&format!(" · {p}"));
            }
            lines.push(kv(theme, "Rating", text));
        }
        None => lines.push(kv_missing(theme, "Rating", NOT_PROVIDED)),
    }
    if let Some(p) = &m.price_level {
        lines.push(kv(theme, "Price", p.clone()));
    }
    lines.push(section(theme, "Opening hours"));
    match &m.open_hours {
        Some(hours) => {
            for (day, text) in hours.weekly() {
                lines.push(kv(theme, day, text));
            }
            lines.push(note(theme, "Times are local to the place."));
        }
        None => lines.push(note(theme, NOT_PROVIDED)),
    }
    if !m.other.is_empty() {
        lines.push(section(theme, "Other information"));
        for (k, v) in &m.other {
            lines.push(kv(theme, &format::truncate(k, 11), v.clone()));
        }
    }
    lines
}

// ----- Views -----

fn info(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let units = app.units();
    let mut lines = Vec::new();
    let Some(sel) = app.selection.clone() else {
        lines.push(Line::from(Span::styled(" No point selected", theme.strong())));
        lines.push(note(theme, "Press P and move the crosshair, or click the map, to see the address, surroundings and geographic details of any point."));
        lines.push(Line::default());
        lines.push(section(theme, "Map view"));
        let v = app.map.viewport();
        lines.push(kv(theme, "Center", v.center().to_hemisphere_string()));
        lines.push(kv(theme, "Zoom", format!("{:.1}", v.zoom())));
        let mpp = app.map.transform(app.hits.map).meters_per_px();
        lines.push(kv(theme, "Resolution", format!("{} per pixel", format::distance(mpp, units))));
        lines.push(kv(theme, "Renderer", format!("{} · {}", app.map.mode().label(), app.map.depth().label())));
        if let Some(n) = app.map.note() {
            lines.push(note(theme, n.to_owned()));
        }
        lines.push(section(theme, "Your position"));
        match app.current_fix() {
            Some(fix) => {
                lines.push(kv(theme, "Position", fix.position.to_hemisphere_string()));
                lines.push(kv(theme, "Source", format!("{} via {}", fix.source.label(), fix.provider.label())));
                lines.extend(position_address(app, theme));
            }
            None => lines.push(note(theme, "Not known yet — press L for the location providers.")),
        }
        paragraph(frame, area, lines, app.scroll);
        return;
    };

    lines.push(Line::from(Span::styled(
        format!(" {}", sel.title.clone().unwrap_or_else(|| "Selected point".into())),
        theme.strong(),
    )));
    lines.push(kv(theme, "Latitude", format!("{:.6}", sel.point.lat)));
    lines.push(kv(theme, "Longitude", format!("{:.6}", sel.point.lon)));
    lines.push(kv(theme, "DMS", sel.point.to_dms_string()));

    if let Some(place) = &sel.place {
        lines.push(section(theme, "Place"));
        lines.extend(
            place_lines(theme, place, app.current_fix().map(|f| (f.position, "you")), units).into_iter().skip(1),
        );
    }

    if !matches!(sel.reverse, Loadable::Idle) {
        lines.push(section(theme, "Address"));
    }
    match &sel.reverse {
        Loadable::Idle => {}
        Loadable::Loading => lines.push(loading(app, theme, "Looking up the address…")),
        Loadable::Failed(e) => {
            lines.push(Line::from(Span::styled(format!(" Address lookup failed: {e}"), theme.error())))
        }
        Loadable::Ready(r) => match r.best() {
            None => lines.push(note(
                theme,
                format!("No address here: {} has no geocoding result for this point.", app.service().label()),
            )),
            Some(best) => {
                let c = &best.context;
                let field = |lines: &mut Vec<Line<'static>>, label: &str, value: Option<&str>| match value {
                    Some(v) => lines.push(kv(theme, label, v.to_owned())),
                    None => lines.push(kv_missing(theme, label, "not available at this location")),
                };
                let street_address =
                    c.address.clone().or_else(|| (best.feature_type == "address").then(|| best.name.clone()));
                field(&mut lines, "Address", street_address.as_deref());
                field(&mut lines, "Street", c.street.as_deref());
                if let Some(n) = &c.neighborhood {
                    lines.push(kv(theme, "Area", n.clone()));
                }
                field(&mut lines, "Postcode", c.postcode.as_deref());
                field(&mut lines, "City", c.city());
                if let Some(d) = &c.district {
                    lines.push(kv(theme, "District", d.clone()));
                }
                field(&mut lines, "Region", c.region.as_deref());
                let country = c
                    .country
                    .as_ref()
                    .map(|n| c.country_code.as_ref().map(|code| format!("{n} ({code})")).unwrap_or_else(|| n.clone()));
                field(&mut lines, "Country", country.as_deref());
                if let Some(full) = &best.full_address {
                    lines.push(kv(theme, "Full", full.clone()));
                }
                let mut precision = human_type(&best.feature_type).to_owned();
                if let Some(a) = &best.accuracy {
                    precision.push_str(&format!(" ({a})"));
                }
                lines.push(kv(theme, "Matched", precision));
                let distance = geodesy::distance_m(sel.point, best.position);
                if distance > 30.0 {
                    lines.push(note(
                        theme,
                        format!(
                            "The matched {} is referenced by a point {} away.",
                            human_type(&best.feature_type),
                            format::distance(distance, units)
                        ),
                    ));
                }
            }
        },
    }

    if !matches!(sel.nearby, Loadable::Idle) {
        lines.push(section(theme, "Surroundings"));
    }
    match &sel.nearby {
        Loadable::Idle => {}
        Loadable::Loading => lines.push(loading(app, theme, "Querying nearby features…")),
        Loadable::Failed(e) => {
            lines.push(Line::from(Span::styled(format!(" Nearby features unavailable: {e}"), theme.error())))
        }
        Loadable::Ready(s) => {
            match s.elevation {
                Some(Elevation::Band(lo, hi)) => {
                    lines.push(kv(theme, "Elevation", format!("≈ {lo}–{hi} m (terrain contours)")))
                }
                Some(Elevation::Height(h)) => lines.push(kv(theme, "Elevation", format!("≈ {h:.0} m (terrain model)"))),
                None => lines.push(kv_missing(theme, "Elevation", "no terrain data here")),
            }
            match &s.features {
                Some(features) if features.is_empty() => {
                    lines.push(note(theme, format!("No named map features within {} m.", nearby::RADIUS_M)))
                }
                Some(_) => {}
                None => {
                    lines.push(note(theme, format!("{} does not tell what is near a point.", app.service().label())))
                }
            }
            let width = area.width.saturating_sub(12) as usize;
            for (text, distance) in s.features.iter().flatten().take(20) {
                let at = if *distance < 1.0 { "here".to_owned() } else { format::distance(*distance, units) };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {at:>6} "), theme.dim()),
                    Span::styled(format::truncate(text, width), theme.text()),
                ]));
            }
        }
    }

    lines.push(section(theme, "Geographic metadata"));
    if let Some(fix) = app.current_fix() {
        lines.push(kv(theme, "From you", distance_and_bearing(fix.position, sel.point, units)));
    }
    let (x, y) = projection::to_web_mercator(sel.point);
    lines.push(kv(theme, "EPSG:3857", format!("{x:.1} E, {y:.1} N")));
    let z = app.map.viewport().zoom().floor().clamp(0.0, 22.0) as u8;
    lines.push(kv(theme, "Tile", TileId::containing(sel.point, z).to_string()));
    lines.push(kv(
        theme,
        "Ground res.",
        format!("{}/px at z{z}", format::distance(projection::meters_per_pixel(sel.point.lat, z as f64), units)),
    ));
    lines.push(Line::default());
    lines.extend(departure_lines(app, &sel.departures, theme));
    lines.push(note(
        theme,
        "c copy coords · y copy address · k copy link · o origin · d destination · * save favorite · \
         x remove marker · b businesses around · t transit departures",
    ));
    paragraph(frame, area, lines, app.scroll);
}

fn search(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let [input_area, list_area] = Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);
    let editing = app.editing == Some(Editing::Search);
    input_line(
        frame,
        Rect { height: 1, ..input_area },
        "Search ▸",
        &app.search.input,
        editing,
        "place, address, landmark, postcode or lat,lon",
        theme,
    );
    match &app.search.results {
        Loadable::Idle => paragraph(
            frame,
            list_area,
            vec![
                note(
                    theme,
                    "Examples: Paris, France · Bordeaux Saint-Jean · Eiffel Tower · 12 Rue Sainte-Catherine, Bordeaux · 33000 · 44.8378,-0.5792",
                ),
                Line::default(),
                note(
                    theme,
                    "Results are biased towards your position (or the map center). Coordinates are reverse geocoded.",
                ),
            ],
            0,
        ),
        Loadable::Loading => paragraph(frame, list_area, vec![loading(app, theme, "Searching…")], 0),
        Loadable::Failed(e) => {
            paragraph(frame, list_area, vec![Line::from(Span::styled(format!(" {e}"), theme.error()))], 0)
        }
        Loadable::Ready(results) if results.is_empty() => {
            paragraph(frame, list_area, vec![note(theme, "No results. Try another spelling or a broader query.")], 0)
        }
        Loadable::Ready(results) => {
            let results = results.clone();
            let list_height = (results.len() as u16).min(list_area.height / 2).max(3);
            let [list, detail] =
                Layout::vertical([Constraint::Length(list_height), Constraint::Fill(1)]).areas(list_area);
            let (reference, reference_label) =
                app.search.reference.unwrap_or_else(|| (app.map.viewport().center(), "the map center"));
            let width = list.width.saturating_sub(16) as usize;
            let rows = results
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    Line::from(vec![
                        Span::styled(format!(" {:>2} ", i + 1), theme.accent2()),
                        Span::styled(format::truncate(&p.name, width.max(10)), theme.text()),
                        Span::styled(
                            format!("  {}", format::distance(geodesy::distance_m(reference, p.position), app.units())),
                            theme.dim(),
                        ),
                    ])
                })
                .collect();
            selectable_list(frame, app, list, rows, Some(app.search.selected), (ListTarget::SearchResults, 0), theme);
            if let Some(place) = results.get(app.search.selected) {
                let mut lines = vec![Line::default()];
                lines.extend(place_lines(theme, place, Some((reference, reference_label)), app.units()));
                paragraph(frame, detail, lines, app.scroll);
            }
        }
    }
}

fn places(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    if app.places.picker.is_some() {
        category_picker(frame, area, app, theme);
        return;
    }
    let units = app.units();
    if app.places.detail
        && let Some(i) = app.places.selected_result()
        && let Some(hit) = app.places.results.ready().map(|r| r.hits[i].clone())
    {
        let mut lines = vec![note(theme, "Esc or Enter: back to the results"), Line::default()];
        let center = app.places.searched_center.unwrap_or(hit.place.position);
        lines.extend(place_lines(theme, &hit.place, Some((center, "the search center")), units));
        paragraph(frame, area, lines, app.scroll);
        return;
    }
    let [form, header, results] =
        Layout::vertical([Constraint::Length(PLACES_FORM_ROWS as u16), Constraint::Length(1), Constraint::Fill(1)])
            .areas(area);
    let editing_query = app.editing == Some(Editing::PlacesQuery);
    let arrows = |text: &str| format!("◂ {text} ▸");
    let mut rows = vec![
        Line::default(), // query row, drawn below with a cursor
        Line::from(vec![
            Span::styled(" Category  ", theme.dim()),
            Span::styled(
                app.places
                    .category
                    .as_ref()
                    .map_or("any (Enter to choose)".to_owned(), |c| format!("{} (← clear)", c.name)),
                theme.text(),
            ),
        ]),
        Line::from(vec![
            Span::styled(" Around    ", theme.dim()),
            Span::styled(arrows(app.places.center.label()), theme.text()),
        ]),
        Line::from(vec![
            Span::styled(" Radius    ", theme.dim()),
            Span::styled(arrows(&format::distance(app.places.radius_m(), units)), theme.text()),
        ]),
        Line::from(Span::styled(
            if app.places.results.is_loading() {
                format!(" {} Searching…", spinner(app))
            } else {
                " [ Search ]".to_owned()
            },
            theme.accent(),
        )),
    ];
    if app.places.query.text().is_empty() && !editing_query {
        rows[0] = Line::from(vec![
            Span::styled(" Name      ", theme.dim()),
            Span::styled("any (Enter to type)", theme.dim()),
        ]);
    } else {
        rows[0] = Line::from(vec![
            Span::styled(" Name      ", theme.dim()),
            Span::styled(app.places.query.text().to_owned(), theme.text()),
        ]);
    }
    let selected_form = (app.places.cursor < PLACES_FORM_ROWS).then_some(app.places.cursor);
    selectable_list(frame, app, form, rows, selected_form, (ListTarget::PlacesRows, 0), theme);
    if editing_query {
        input_line(frame, Rect { height: 1, ..form }, "Name     ", &app.places.query, true, "", theme);
    }
    match &app.places.results {
        Loadable::Ready(r) => {
            let outside = if r.outside_radius > 0 {
                format!(", {} further away hidden", r.outside_radius)
            } else {
                String::new()
            };
            let text =
                format!(" ── {} within {}{outside} ──", r.hits.len(), format::distance(app.places.radius_m(), units));
            frame.render_widget(Paragraph::new(Span::styled(text, theme.accent2())), header);
            let width = results.width.saturating_sub(18) as usize;
            let rows: Vec<Line<'static>> = r
                .hits
                .iter()
                .enumerate()
                .map(|(i, h)| {
                    let category = h.place.categories.first().cloned().unwrap_or_default();
                    Line::from(vec![
                        Span::styled(format!(" {:>2} ", i + 1), theme.accent2()),
                        Span::styled(format::truncate(&h.place.name, width.max(8)), theme.text()),
                        Span::styled(
                            format!(
                                "  {} {}",
                                format::distance(h.distance_m, units),
                                format::compass_point(h.bearing_deg)
                            ),
                            theme.dim(),
                        ),
                        Span::styled(
                            if category.is_empty() { String::new() } else { format!(" · {category}") },
                            theme.dim(),
                        ),
                    ])
                })
                .collect();
            let selected = app.places.selected_result();
            selectable_list(frame, app, results, rows, selected, (ListTarget::PlacesRows, PLACES_FORM_ROWS), theme);
        }
        Loadable::Failed(e) => {
            paragraph(frame, results, vec![Line::from(Span::styled(format!(" {e}"), theme.error()))], 0)
        }
        Loadable::Loading => {}
        Loadable::Idle => paragraph(
            frame,
            results,
            vec![note(
                theme,
                format!(
                    "Search businesses by name, by category, or both, around your position, the selected point or the map center. Results come from {}.",
                    match app.service() {
                        ServiceKind::Mapbox => "the Mapbox Search Box API",
                        ServiceKind::Here => "HERE Geocoding & Search",
                        ServiceKind::TomTom => "TomTom Places Search",
                        ServiceKind::Esri => "the ArcGIS Geocoding service",
                    }
                ),
            )],
            0,
        ),
    }
}

fn category_picker(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let [input_area, list_area] = Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);
    let Some(picker) = app.places.picker.as_ref() else { return };
    let filter = picker.filter.clone();
    let selected = picker.selected;
    input_line(
        frame,
        Rect { height: 1, ..input_area },
        "Category ▸",
        &filter,
        app.editing == Some(Editing::CategoryFilter),
        "type to filter",
        theme,
    );
    match &app.places.categories {
        Loadable::Loading | Loadable::Idle => {
            paragraph(frame, list_area, vec![loading(app, theme, "Loading categories…")], 0)
        }
        Loadable::Failed(e) => {
            paragraph(frame, list_area, vec![Line::from(Span::styled(format!(" {e}"), theme.error()))], 0)
        }
        Loadable::Ready(_) => {
            let rows: Vec<Line<'static>> = app
                .filtered_categories()
                .iter()
                .map(|c| {
                    Line::from(vec![
                        Span::styled(format!(" {}", c.name), theme.text()),
                        Span::styled(format!("  {}", c.id), theme.dim()),
                    ])
                })
                .collect();
            if rows.is_empty() {
                paragraph(frame, list_area, vec![note(theme, "No category matches.")], 0);
                return;
            }
            let selected = selected.min(rows.len() - 1);
            if let Some(p) = app.places.picker.as_mut() {
                p.selected = selected;
            }
            selectable_list(frame, app, list_area, rows, Some(selected), (ListTarget::Categories, 0), theme);
        }
    }
}

fn route(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let units = app.units();
    if let Some(endpoint) = app.route.candidates_for {
        let title = if endpoint == Endpoint::Origin { "origin" } else { "destination" };
        let [head, list] = Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);
        paragraph(frame, head, vec![note(theme, format!("Choose the {title} (Enter), Esc to cancel"))], 0);
        match &app.route.candidates {
            Loadable::Loading | Loadable::Idle => paragraph(frame, list, vec![loading(app, theme, "Searching…")], 0),
            Loadable::Failed(e) => {
                paragraph(frame, list, vec![Line::from(Span::styled(format!(" {e}"), theme.error()))], 0)
            }
            Loadable::Ready(places) => {
                let rows: Vec<Line<'static>> = places
                    .iter()
                    .map(|p| {
                        Line::from(vec![
                            Span::styled(format!(" {}", p.name), theme.text()),
                            Span::styled(format!("  {}", p.address_line().unwrap_or_default()), theme.dim()),
                        ])
                    })
                    .collect();
                let selected = app.route.candidate_selected;
                selectable_list(frame, app, list, rows, Some(selected), (ListTarget::RouteCandidates, 0), theme);
            }
        }
        return;
    }

    let waypoint = |w: &Option<crate::app::Waypoint>| {
        w.as_ref().map_or("not set (Enter to search, ←→ quick picks)".to_owned(), |w| w.label.clone())
    };
    let supported = app.planner.as_ref().is_some_and(|p| p.supports(app.route.mode));
    let rows = vec![
        Line::from(vec![Span::styled(" From  ", theme.dim()), Span::styled(waypoint(&app.route.origin), theme.text())]),
        Line::from(vec![
            Span::styled(" To    ", theme.dim()),
            Span::styled(waypoint(&app.route.destination), theme.text()),
        ]),
        Line::from(vec![
            Span::styled(" Mode  ", theme.dim()),
            Span::styled(
                format!("◂ {} ▸", app.route.mode.label()),
                if supported { theme.text() } else { theme.warning() },
            ),
            Span::styled(if supported { "" } else { "  not available" }, theme.warning()),
        ]),
        Line::from(Span::styled(
            if app.route.plan.is_loading() {
                format!(" {} Calculating…", spinner(app))
            } else {
                " [ Calculate route ]".to_owned()
            },
            theme.accent(),
        )),
    ];
    let mut lines = Vec::new();
    match &app.route.plan {
        Loadable::Idle if !supported => lines.push(Line::from(Span::styled(
            format!(" {}: {}.", app.route.mode.label(), crate::routing::unsupported_reason(app.route.mode)),
            theme.warning(),
        ))),
        Loadable::Idle => {
            lines.push(note(theme, "Set the origin and destination here, or with o / d on a selected point, search result, business or favorite."));
            if let Some(planner) = &app.planner {
                lines.push(note(theme, planner.summary()));
            }
        }
        Loadable::Loading => {
            let provider = app.planner.as_ref().and_then(|p| p.provider_name(app.route.mode)).unwrap_or("the router");
            lines.push(loading(app, theme, &format!("Requesting routes from {provider}…")));
        }
        Loadable::Failed(e) => lines.push(Line::from(Span::styled(format!(" {e}"), theme.error()))),
        Loadable::Ready(plan) => {
            if let Some(r) = plan.routes.get(app.route.selected_route) {
                // Timed itineraries say when they arrive themselves.
                let eta = if r.arrival.is_some() {
                    None
                } else {
                    jiff::Timestamp::now().checked_add(jiff::SignedDuration::from_secs(r.duration_s as i64)).ok()
                };
                let alt = if plan.routes.len() > 1 {
                    format!(" · route {} of {} ([ ] to switch)", app.route.selected_route + 1, plan.routes.len())
                } else {
                    String::new()
                };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {}", r.headline(units)), theme.strong()),
                    Span::styled(
                        eta.map(|t| format!(" · arrive {}", format::local_time_hm(t))).unwrap_or_default(),
                        theme.text(),
                    ),
                ]));
                lines.push(note(theme, format!("{} · {}{alt}", r.mode.label(), r.provider)));
                if !r.summary.is_empty() {
                    lines.push(note(theme, format!("via {}", r.summary)));
                }
                // Routes from another service than the map's carry its notice.
                if plan.attribution != app.service().attribution() {
                    lines.push(note(theme, plan.attribution));
                }
                for n in &plan.notices {
                    lines.push(Line::from(Span::styled(format!(" ▲ {n}"), theme.warning())));
                }
                for (i, other) in plan.routes.iter().enumerate().filter(|(i, _)| *i != app.route.selected_route) {
                    lines.push(note(theme, format!("Alternative {}: {}", i + 1, other.headline(units))));
                }
            }
        }
    }
    // The summary takes the rows its lines need once wrapped, within limits.
    let width = area.width.max(1) as usize;
    let wrapped: usize = lines.iter().map(|l| l.width().max(1).div_ceil(width)).sum();
    let summary_rows = wrapped.clamp(6, 10).min(area.height.saturating_sub(ROUTE_FORM_ROWS as u16 + 3) as usize).max(3);
    let [form, summary, steps] = Layout::vertical([
        Constraint::Length(ROUTE_FORM_ROWS as u16),
        Constraint::Length(summary_rows as u16),
        Constraint::Fill(1),
    ])
    .areas(area);
    let selected = (app.route.cursor < ROUTE_FORM_ROWS).then_some(app.route.cursor);
    selectable_list(frame, app, form, rows, selected, (ListTarget::RouteRows, 0), theme);
    paragraph(frame, summary, lines, 0);

    if let Some(route) = app.route.plan.ready().and_then(|p| p.routes.get(app.route.selected_route)).cloned() {
        let ascii = !app.map.caps().unicode;
        let width = steps.width.saturating_sub(14) as usize;
        let rows: Vec<Line<'static>> = route
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if let Some(leg) = route.legs.get(i) {
                    return transit_row(leg, s.maneuver.symbol(ascii), steps.width as usize, units, theme);
                }
                let mut instruction = s.instruction.clone();
                if let Some(t) = s.travel.as_deref().filter(|t| *t != "driving" && *t != "walking" && *t != "cycling") {
                    instruction.push_str(&format!(" [{t}]"));
                }
                Line::from(vec![
                    Span::styled(format!(" {} ", s.maneuver.symbol(ascii)), theme.accent()),
                    Span::styled(format::truncate(&instruction, width.max(10)), theme.text()),
                    Span::styled(
                        if s.distance_m > 0.0 {
                            format!("  {}", format::distance(s.distance_m, units))
                        } else {
                            String::new()
                        },
                        theme.dim(),
                    ),
                ])
            })
            .collect();
        let selected = app.route.selected_step();
        selectable_list(frame, app, steps, rows, selected, (ListTarget::RouteRows, ROUTE_FORM_ROWS), theme);
    }
}

/// Guidance: the next maneuver, the one after, what remains.
fn navigation(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let units = app.units();
    let ascii = !app.map.caps().unicode;
    let mut lines = Vec::new();
    let Some(nav) = app.navigation.as_ref() else {
        lines.push(note(theme, "Not navigating. Plan a route (R), then press n to start guidance."));
        paragraph(frame, area, lines, 0);
        return;
    };
    let route = nav.guide.route();
    let p = &nav.progress;
    if let Some(next) = route.steps.get(p.step + 1) {
        lines.push(Line::from(vec![
            Span::styled(format!(" {} ", next.maneuver.symbol(ascii)), theme.accent()),
            Span::styled(format!("In {}", format::distance(p.to_next_m, units)), theme.strong()),
        ]));
        lines.push(Line::from(Span::styled(format!("   {}", next.instruction), theme.strong())));
        if let Some(after) = route.steps.get(p.step + 2) {
            lines.push(note(theme, format!("then {} {}", after.maneuver.symbol(ascii), after.instruction)));
        }
    } else {
        lines.push(Line::from(Span::styled(" Arriving", theme.strong())));
    }
    if let Some(leg) = route.legs.get(p.step).filter(|l| !l.is_walk()) {
        lines.push(note(
            theme,
            format!(
                "On {} towards {}: get off at {}",
                leg.title(),
                leg.headsign.as_deref().unwrap_or("?"),
                leg.to.name
            ),
        ));
    }
    if p.off_route {
        let text = if nav.rerouting { " ▲ Off the route: recalculating…" } else { " ▲ Off the route" };
        lines.push(Line::from(Span::styled(text, theme.warning())));
    }
    lines.push(section(theme, "Remaining"));
    let eta = jiff::Timestamp::now().checked_add(jiff::SignedDuration::from_secs(p.remaining_s as i64)).ok();
    let arrival = match (route.arrival, eta) {
        (Some(a), _) => format!(" · arrive {}", format::local_time_hm(a)),
        (None, Some(e)) => format!(" · arrive {}", format::local_time_hm(e)),
        _ => String::new(),
    };
    lines.push(kv(
        theme,
        "Distance",
        format!("{} · {}{arrival}", format::distance(p.remaining_m, units), format::duration(p.remaining_s)),
    ));
    if let Some(speed) = app.current_fix().and_then(|f| f.speed_mps) {
        lines.push(kv(theme, "Speed", format::speed(speed, units)));
    }
    lines.push(kv(theme, "Route", format!("{} · {}", route.mode.label(), route.provider)));
    if let Some(i) = &nav.instruction {
        lines.push(kv(theme, "Last", i.clone()));
    }
    let voice = if nav.voice { "on" } else { "off" };
    let notes = if app.config.navigation.notifications { "on" } else { "off" };
    lines.push(kv(theme, "Voice", format!("{voice} · notifications {notes}")));
    lines.push(Line::default());
    lines.push(note(theme, "n stop navigation · v voice on/off"));
    paragraph(frame, area, lines, app.scroll);
}

/// Public transport departures near the selected point.
fn departure_lines(
    app: &App,
    departures: &Loadable<Vec<crate::api::transitous::Departure>>,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if matches!(departures, Loadable::Idle) {
        return lines;
    }
    lines.push(section(theme, "Departures"));
    match departures {
        Loadable::Idle => {}
        Loadable::Loading => lines.push(loading(app, theme, "Asking Transitous for departures…")),
        Loadable::Failed(e) => {
            lines.push(Line::from(Span::styled(format!(" Departures unavailable: {e}"), theme.error())))
        }
        Loadable::Ready(list) if list.is_empty() => {
            lines.push(note(theme, "No public transport departures within 300 m."));
        }
        Loadable::Ready(list) => {
            for d in list {
                let (status, style) = if d.cancelled {
                    (" cancelled".to_owned(), theme.error())
                } else {
                    match d.delay_min() {
                        Some(0) => (" on time".to_owned(), theme.dim()),
                        Some(m) if m > 0 => (format!(" +{m} min"), theme.warning()),
                        Some(m) => (format!(" {m} min"), theme.dim()),
                        None => (String::new(), theme.dim()),
                    }
                };
                let towards = d.headsign.as_ref().map(|h| format!(" → {h}")).unwrap_or_default();
                lines.push(Line::from(vec![
                    Span::styled(format!(" {} ", format::local_time_hm(d.time)), theme.text()),
                    Span::styled(format!("{}{towards}", d.title()), theme.strong()),
                    Span::styled(format!(" · {}", d.stop), theme.dim()),
                    Span::styled(status, style),
                ]));
            }
            lines.push(note(theme, crate::api::transitous::ATTRIBUTION));
        }
    }
    lines
}

/// One leg of a public transport route: time, line badge in the line's
/// color, direction, stops and real-time status, in `width` columns.
fn transit_row(
    leg: &crate::routing::TransitLeg,
    symbol: &str,
    width: usize,
    units: Units,
    theme: &Theme,
) -> Line<'static> {
    let time = format::local_time_hm(leg.departure);
    if leg.is_walk() {
        let distance = leg.distance_m.map(|d| format!("  {}", format::distance(d, units))).unwrap_or_default();
        let room = width.saturating_sub(4 + time.width() + 1 + distance.width() + 2).max(8);
        return Line::from(vec![
            Span::styled(format!(" {symbol} "), theme.accent()),
            Span::styled(format!("{time} "), theme.dim()),
            Span::styled(format::truncate(&format!("Walk to {}", leg.to.name), room), theme.text()),
            Span::styled(distance, theme.dim()),
        ]);
    }
    let badge = match leg.color {
        Some([r, g, b]) => {
            // Dark text on light lines, light text on dark ones.
            let light = 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b) > 150.0;
            ratatui::style::Style::default().bg(ratatui::style::Color::Rgb(r, g, b)).fg(if light {
                ratatui::style::Color::Black
            } else {
                ratatui::style::Color::White
            })
        }
        None => theme.strong(),
    };
    let towards = leg.headsign.as_ref().map(|h| format!(" → {h}")).unwrap_or_default();
    let detail = format!("{towards} · {} → {} · {} stops", leg.from.name, leg.to.name, leg.intermediate_stops + 1);
    let (status, style) = if leg.cancelled {
        (" cancelled".to_owned(), theme.error())
    } else {
        match leg.delay_min() {
            Some(0) => (" on time".to_owned(), theme.dim()),
            Some(d) if d > 0 => (format!(" +{d} min"), theme.warning()),
            Some(d) => (format!(" {d} min"), theme.dim()),
            None => (String::new(), theme.dim()),
        }
    };
    let badge_text = format!(" {} ", leg.title());
    let room = width.saturating_sub(4 + time.width() + 1 + badge_text.width() + status.width() + 2).max(8);
    Line::from(vec![
        Span::styled(format!(" {symbol} "), theme.accent()),
        Span::styled(format!("{time} "), theme.text()),
        Span::styled(badge_text, badge),
        Span::styled(format::truncate(&detail, room), theme.text()),
        Span::styled(status, style),
    ])
}

/// The address of the current position, when it is looked up.
fn position_address(app: &App, theme: &Theme) -> Vec<Line<'static>> {
    if !app.config.geolocation.lookup_address {
        return Vec::new();
    }
    if app.precise_fix().is_none() {
        let limit = format::distance(ADDRESS_ACCURACY_M, app.units());
        return vec![kv_missing(theme, "Address", &format!("for positions within ±{limit}"))];
    }
    let state = &app.position_address;
    match &state.result {
        Loadable::Ready(r) => match r.label() {
            Some(address) => vec![kv(theme, "Address", address)],
            None => vec![kv_missing(theme, "Address", &format!("{} has no address here", app.service().label()))],
        },
        Loadable::Failed(e) => vec![Line::from(Span::styled(format!(" Address lookup failed: {e}"), theme.error()))],
        Loadable::Idle | Loadable::Loading if state.is_pending() => {
            vec![loading(app, theme, "Looking up the address…")]
        }
        Loadable::Idle | Loadable::Loading if app.client.is_none() => {
            let service = app.service();
            vec![kv_missing(theme, "Address", &format!("needs a {} {}", service.label(), service.credentials_name()))]
        }
        Loadable::Idle | Loadable::Loading => Vec::new(),
    }
}

fn location(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let units = app.units();
    let mut lines = Vec::new();
    let configured = app.config.geolocation.provider;
    let provider_text = if app.provider == configured {
        configured.label().to_owned()
    } else {
        format!("{} (session override; configured: {})", app.provider.label(), configured.label())
    };
    lines.push(kv(theme, "Provider", provider_text));
    match app.current_fix() {
        Some(fix) => {
            lines.push(kv(theme, "Position", fix.position.to_hemisphere_string()));
            lines.push(kv(theme, "Decimal", fix.position.to_decimal_string()));
            let accuracy = match (fix.accuracy_m, fix.accuracy_estimated) {
                (Some(a), false) => format!("±{}", format::distance(a, units)),
                (Some(a), true) => format!("≈ ±{} (estimated from HDOP)", format::distance(a, units)),
                (None, _) => "not reported".to_owned(),
            };
            lines.push(kv(theme, "Accuracy", accuracy));
            lines.push(kv(theme, "Source", fix.source.label().to_owned()));
            lines.push(kv(theme, "Provider", fix.provider.label().to_owned()));
            if fix.source == PositionSource::IpAddress {
                lines.push(Line::from(Span::styled(
                    " ▲ Approximate position from your IP address; not a GPS fix.",
                    theme.warning(),
                )));
            }
            if let Some(q) = fix.quality {
                let mut text = q.label().to_owned();
                if let Some(n) = fix.satellites {
                    text.push_str(&format!(" · {n} satellites"));
                }
                if let Some(h) = fix.hdop {
                    text.push_str(&format!(" · HDOP {h:.1}"));
                }
                lines.push(kv(theme, "Fix", text));
            }
            if let Some(a) = fix.altitude_m {
                lines.push(kv(theme, "Altitude", format!("{a:.0} m")));
            }
            if let Some(s) = fix.speed_mps {
                let mut text = format::speed(s, units);
                if let Some(c) = fix.course_deg {
                    text.push_str(&format!(" · heading {}", format::bearing(c)));
                }
                lines.push(kv(theme, "Speed", text));
            }
            let age = jiff::Timestamp::now().duration_since(fix.timestamp).unsigned_abs();
            lines.push(kv(
                theme,
                "Updated",
                format!("{} ({})", format::local_datetime(fix.timestamp), format::age(age)),
            ));
            if let Some(d) = &fix.detail {
                lines.push(kv(theme, "Detail", d.clone()));
            }
            lines.extend(position_address(app, theme));
        }
        None if app.provider == ProviderChoice::None => {
            lines.push(note(theme, "Geolocation is disabled (Settings › Geolocation provider)."));
        }
        None => lines.push(loading(app, theme, "Waiting for a position…")),
    }
    lines.push(section(theme, "Providers"));
    if app.location.statuses.is_empty() && app.location.fixes.is_empty() {
        lines.push(note(theme, "No provider has reported yet."));
    }
    for (kind, fix) in &app.location.fixes {
        let age = jiff::Timestamp::now().duration_since(fix.timestamp).unsigned_abs();
        lines.push(Line::from(vec![
            Span::styled(format!(" ● {}: ", kind.label()), theme.accent()),
            Span::styled(format!("fix {}", format::age(age)), theme.text()),
        ]));
    }
    for (kind, status) in &app.location.statuses {
        lines.push(Line::from(vec![
            Span::styled(format!(" ○ {}: ", kind.label()), theme.dim()),
            Span::styled(status.label(), theme.text()),
        ]));
    }
    lines.push(Line::default());
    lines.push(note(
        theme,
        "e set a manual position · u restart providers · c copy position · y copy address · k copy link",
    ));
    if app.provider == ProviderChoice::Manual {
        lines.push(note(theme, "x clear the manual position"));
    }
    lines.push(note(theme, "Provider order in auto mode: gpsd, NMEA device, system service, IP."));
    paragraph(frame, area, lines, app.scroll);
}

fn favorites(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let units = app.units();
    let items = match &app.favorites {
        Err(e) => {
            paragraph(
                frame,
                area,
                vec![Line::from(Span::styled(format!(" Favorites unavailable: {e}"), theme.error()))],
                0,
            );
            return;
        }
        Ok(store) => store.items().to_vec(),
    };
    if items.is_empty() {
        paragraph(
            frame,
            area,
            vec![note(theme, "No favorites yet. Select a point, search result or business and press * to save it.")],
            0,
        );
        return;
    }
    let reference = app.current_fix().map(|f| f.position);
    let width = area.width.saturating_sub(16) as usize;
    let rows: Vec<Line<'static>> = items
        .iter()
        .map(|f| {
            Line::from(vec![
                Span::styled(" ★ ", theme.warning()),
                Span::styled(format::truncate(&f.name, width.max(8)), theme.text()),
                Span::styled(
                    reference.map(|r| format!("  {}", distance_and_bearing(r, f.position, units))).unwrap_or_default(),
                    theme.dim(),
                ),
            ])
        })
        .collect();
    let [list, detail] =
        Layout::vertical([Constraint::Length((rows.len() as u16).min(area.height / 2).max(3)), Constraint::Fill(1)])
            .areas(area);
    let selected = app.favorites_view.selected.min(items.len() - 1);
    selectable_list(frame, app, list, rows, Some(selected), (ListTarget::Favorites, 0), theme);
    if let Some(f) = items.get(selected) {
        let created = jiff::Timestamp::from_second(f.created).map(format::local_datetime).unwrap_or_default();
        paragraph(
            frame,
            detail,
            vec![
                Line::default(),
                kv(theme, "Name", f.name.clone()),
                kv(theme, "Position", f.position.to_hemisphere_string()),
                kv(theme, "Decimal", f.position.to_decimal_string()),
                kv(theme, "Saved", created),
                Line::default(),
                note(theme, "Addresses are looked up again when you open a favorite."),
            ],
            0,
        );
    }
}

fn setting_label(setting: Setting) -> (&'static str, &'static str) {
    match setting {
        Setting::Service => (
            "Map service",
            "Where maps, search, addresses and businesses come from: Mapbox, HERE or TomTom (each needs its key file).",
        ),
        Setting::Style => ("Map style", "The service's style of maps drawn with half blocks."),
        Setting::GraphicsStyle => (
            "Graphics style",
            "The service's style of maps drawn with kitty, iTerm2 or Sixel graphics (full resolution).",
        ),
        Setting::Renderer => (
            "Renderer",
            "auto: images where the terminal shows them, else the braille map. Lists what this terminal can show.",
        ),
        Setting::Colors => ("Colors", "Color depth of maps drawn with characters."),
        Setting::Units => ("Units", "Distances and speeds."),
        Setting::TravelMode => ("Travel mode", "Default mode of the route planner."),
        Setting::Alternatives => ("Alternatives", "Ask for alternative routes (Mapbox has none for walking)."),
        Setting::Voice => ("Voice", "Speak navigation instructions (termux-tts-speak, say, spd-say/espeak, Windows)."),
        Setting::Notifications => ("Notifications", "Show the next navigation instruction as a system notification."),
        Setting::Provider => ("Geolocation", "Position provider; auto tries gpsd, NMEA, system service, IP."),
        Setting::IpFallback => ("IP fallback", "Use the approximate IP position when nothing better works."),
        Setting::LookupAddress => {
            ("My address", "Look up the address of a precise position; sends the position to the map service.")
        }
        Setting::Mouse => ("Mouse", "Mouse capture: click, drag and wheel on the map."),
        Setting::ShareLink => ("Share links", "Kind of link copied with k: openstreetmap, google, apple or geo."),
        Setting::Timeout => ("Timeout", "Network request timeout."),
        Setting::CacheSize => ("Tile cache", "Maximum disk space for cached tiles."),
        Setting::DefaultView => ("Start view", "Enter: use the current map view at startup."),
        Setting::ClearDefaultView => ("Reset start", "Enter: start at the first position fix instead."),
        Setting::ClearCache => ("Clear cache", "Enter: delete all cached tiles."),
    }
}

fn settings(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let [list, detail] =
        Layout::vertical([Constraint::Length(Setting::ALL.len() as u16), Constraint::Fill(1)]).areas(area);
    let rows: Vec<Line<'static>> = Setting::ALL
        .iter()
        .map(|s| {
            let (label, _) = setting_label(*s);
            Line::from(vec![
                Span::styled(format!(" {label:<15}"), theme.dim()),
                Span::styled(app.setting_value(*s), theme.text()),
            ])
        })
        .collect();
    let selected = app.settings_cursor;
    selectable_list(frame, app, list, rows, Some(selected), (ListTarget::Settings, 0), theme);
    let (_, description) = setting_label(Setting::ALL[selected]);
    paragraph(
        frame,
        detail,
        vec![
            Line::default(),
            note(theme, description),
            Line::default(),
            note(theme, format!("Saved to {}", app.config_path.display())),
        ],
        0,
    );
}

fn help(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let key = |k: &str, what: &str| {
        Line::from(vec![Span::styled(format!(" {k:<13}"), theme.accent()), Span::styled(what.to_owned(), theme.text())])
    };
    let lines = vec![
        section(theme, "Views"),
        key("S", "search places, addresses, coordinates and map links"),
        key("B", "businesses and points of interest"),
        key("R", "route planner"),
        key("P", "point selection (crosshair)"),
        key("G", "go to my position and follow it"),
        key("L", "location / GPS status"),
        key("F", "favorites"),
        key("M", "map and point information"),
        key(",", "settings"),
        key("A", "about, license and attributions"),
        key("? / Q", "this help / quit (also Ctrl+C)"),
        key("Ctrl+L", "clear and redraw the screen"),
        section(theme, "Map"),
        key("← ↑ → ↓", "pan (Shift: half a screen)"),
        key("+ / -", "zoom in / out (also PgUp / PgDn)"),
        key("Tab", "switch focus between map and panel"),
        key("Esc", "back to the map"),
        key("Mouse", "click: select · drag: pan · wheel: zoom · right-click: center"),
        section(theme, "Point and results"),
        key("c / y / k", "copy coordinates / address / a map link"),
        key("t", "public transport departures near the point"),
        key("o / d", "set as route origin / destination"),
        key("*", "save as favorite"),
        key("x", "remove marker / delete"),
        section(theme, "Route planner"),
        key("Enter", "search an address for From/To, calculate"),
        key("← →", "quick picks: my position, selected point, favorites"),
        key("t / w", "change travel mode / swap ends"),
        key("[ / ]", "previous / next alternative route"),
        key("n", "start / stop turn-by-turn navigation"),
        key("v", "navigation: voice on / off"),
        section(theme, "Text fields"),
        key("Enter / Esc", "confirm / cancel"),
        key("Ctrl+U / W", "clear field / delete word"),
        Line::default(),
        note(theme, "Letters work in either case. Full documentation: README.md."),
    ];
    paragraph(frame, area, lines, app.scroll);
}

fn about(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let service = app.service();
    let cache = app
        .map
        .tiles()
        .disk()
        .map(|d| format!("{} ({:.1} MB)", d.root().display(), d.used_bytes() as f64 / 1_048_576.0))
        .unwrap_or_else(|| "disabled".into());
    let cell = app.map.caps().cell_px.map(|(w, h)| format!(" · cell {w}×{h} px")).unwrap_or_default();
    let mut lines = vec![
        Line::from(Span::styled(format!(" AtlasTerm {}", env!("CARGO_PKG_VERSION")), theme.accent())),
        note(theme, "Terminal mapping and navigation"),
        Line::default(),
        kv(theme, "Author", "Cycl0o0"),
        kv(theme, "License", "GNU Affero General Public License v3.0 only"),
        kv(theme, "Source", "https://github.com/Cycl0o0/atlasterm"),
        note(
            theme,
            "Copyright © 2026 Cycl0o0. This program comes with ABSOLUTELY NO WARRANTY. It is free software: you may redistribute and modify it under the terms of the AGPL v3.0 (see the LICENSE file).",
        ),
        section(theme, "Map data"),
    ];
    lines.extend(map_data_notices(app, theme));
    lines.push(section(theme, "Services"));
    lines.push(note(
        theme,
        match service {
            ServiceKind::Mapbox => {
                "Mapbox Static Tiles, Vector Tiles, Search Box, Geocoding, Directions and Tilequery APIs."
            }
            ServiceKind::Here => "HERE Raster Tile, Vector Tile, Geocoding & Search and Routing APIs.",
            ServiceKind::TomTom => "TomTom Orbis Maps: Map Display, Places Search and Reverse Geocoding APIs.",
            ServiceKind::Esri => {
                "ArcGIS Location Platform: Basemap Styles, Static Basemap Tiles, Geocoding, Routing and Elevation services."
            }
        },
    ));
    if let Some(planner) = &app.planner {
        lines.push(note(theme, format!("Routing: {}", planner.summary())));
    }
    if app.planner.as_ref().is_some_and(|p| p.provider_name(TravelMode::Driving) == Some("Valhalla")) {
        lines.push(note(theme, crate::api::valhalla::ATTRIBUTION));
    }
    if app.transit.is_some() {
        lines.push(note(theme, crate::api::transitous::ATTRIBUTION));
    }
    lines.extend([
        note(theme, "IP positioning (when used): BeaconDB, https://beacondb.net"),
        section(theme, "This session"),
        kv(theme, "Renderer", format!("{} · {}{cell}", app.map.mode().label(), app.map.depth().label())),
        kv(theme, "Map service", service.label().to_owned()),
        kv(
            theme,
            if service == ServiceKind::Mapbox { "Token" } else { "Key" },
            app.client.as_ref().map(MapService::credentials).unwrap_or_else(|| "none".into()),
        ),
        kv(theme, "Config", app.config_path.display().to_string()),
        kv(theme, "Tile cache", cache),
    ]);
    paragraph(frame, area, lines, app.scroll);
}

/// The notices of the map service in use, as it asks for them.
fn map_data_notices(app: &App, theme: &Theme) -> Vec<Line<'static>> {
    let service = app.service();
    let mut lines = Vec::new();
    match service {
        ServiceKind::Mapbox => {
            let v = app.map.viewport();
            lines.push(note(theme, "© Mapbox  https://www.mapbox.com/about/maps"));
            lines.push(note(theme, "© OpenStreetMap contributors  https://www.openstreetmap.org/copyright"));
            if !app.map.mode().is_text() && app.map.tiles().source().is_satellite() {
                lines.push(note(theme, "© Maxar  https://www.maxar.com"));
            }
            lines.push(note(theme, "Improve this map:"));
            lines.push(note(
                theme,
                format!(
                    "https://apps.mapbox.com/feedback/#/{:.5}/{:.5}/{:.0}",
                    v.center().lon,
                    v.center().lat,
                    v.zoom().round()
                ),
            ));
        }
        ServiceKind::Here => {
            lines.push(note(theme, app.attribution()));
            lines.push(note(
                theme,
                "Supplier terms and notices: https://legal.here.com/en-gb/terms/general-content-supplier-terms-and-notices",
            ));
            // The suppliers of what the map shows now, in their own words.
            for credit in app.supplier_credits() {
                if credit.notice.is_empty() || credit.notice == credit.label {
                    lines.push(note(theme, credit.label));
                } else {
                    lines.push(note(theme, format!("{}: {}", credit.label, credit.notice)));
                }
            }
        }
        ServiceKind::TomTom => {
            lines.push(note(theme, app.attribution()));
            lines.push(note(
                theme,
                "© TomTom. All rights reserved. This material is proprietary and the subject of copyright protection, database right protection, and other intellectual property rights owned by TomTom or its suppliers. The use of this material is subject to the terms of a license agreement. Any unauthorized copying or disclosure of this material will lead to criminal and civil liabilities.",
            ));
            lines.push(note(
                theme,
                "© OpenStreetMap contributors. This data is licensed under the terms of the Open Database License (ODbL) available at https://opendatacommons.org/licenses/odbl/1-0/. More information can be found here at: https://www.openstreetmap.org/copyright/en. To the extent that you create a browsable electronic map using this product, you are further required to comply with the provisions of https://www.openstreetmap.org/copyright/en.",
            ));
        }
        ServiceKind::Esri => {
            lines.push(note(theme, "Powered by Esri  https://www.esri.com"));
            match &app.notices {
                Some(Notices::Esri(sources)) => {
                    lines.push(note(theme, format!("Map data: {}", sources.map)));
                    if let Some(imagery) = &sources.imagery {
                        lines.push(note(theme, format!("Imagery: {imagery}")));
                    }
                }
                _ => lines.push(note(theme, "The suppliers of the map data are named once the API key is checked.")),
            }
            lines.push(note(theme, "© OpenStreetMap contributors  https://www.openstreetmap.org/copyright"));
        }
    }
    lines
}

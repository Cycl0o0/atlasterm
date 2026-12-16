// SPDX-License-Identifier: AGPL-3.0-only
//! Screen layout: header, map, information panel, status line and footer.

pub mod input;
pub mod panels;
pub mod theme;

use crate::api::ServiceKind;
use crate::app::{App, Editing, Focus, Level, TokenState, View};
use crate::geolocation::ProviderChoice;
use crate::map::tiles::NetworkState;
use crate::ui::theme::Theme;
use crate::utils::format;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use unicode_width::UnicodeWidthStr;

pub const SPINNER: [&str; 4] = ["◐", "◓", "◑", "◒"];
pub const SPINNER_ASCII: [&str; 4] = ["|", "/", "-", "\\"];

/// Draws the whole screen and records hit areas for the mouse.
pub fn draw(frame: &mut Frame, app: &mut App) {
    let theme = Theme::new(app.map.depth());
    let area = frame.area();
    frame.render_widget(Block::new().style(Style::new().bg(theme.background())), area);
    if area.width < 40 || area.height < 12 {
        let msg = Paragraph::new(format!(
            "Terminal too small ({}×{}); AtlasTerm needs at least 40×12.",
            area.width, area.height
        ))
        .style(theme.warning())
        .wrap(ratatui::widgets::Wrap { trim: true });
        frame.render_widget(msg, area);
        app.hits = Default::default();
        return;
    }
    let [header, body, status, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1), Constraint::Length(1), Constraint::Length(1)])
            .areas(area);
    let (map_area, panel_area) = if body.width >= 100 {
        let width = ((body.width as f32 * 0.36) as u16).clamp(40, 64);
        let [m, p] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(width)]).areas(body);
        (m, p)
    } else {
        let height = (body.height * 2 / 5).max(8).min(body.height.saturating_sub(6));
        let [m, p] = Layout::vertical([Constraint::Fill(1), Constraint::Length(height)]).areas(body);
        (m, p)
    };
    // The map first: the header reports what it is loading.
    draw_map(frame, map_area, app, &theme);
    draw_header(frame, header, app, &theme);
    app.hits.lists.clear();
    panels::draw(frame, panel_area, app, &theme);
    app.hits.panel = panel_area;
    draw_status(frame, status, app, &theme);
    draw_footer(frame, footer, app, &theme);
}

fn spinner(app: &App) -> &'static str {
    let frames = if app.map.caps().unicode { SPINNER } else { SPINNER_ASCII };
    frames[app.spinner % frames.len()]
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let sep = Span::styled(" │ ", theme.dim());
    let v = app.map.viewport();
    let mut spans = vec![
        Span::styled(" AtlasTerm", theme.accent().add_modifier(Modifier::BOLD)),
        sep.clone(),
        Span::styled(v.center().to_hemisphere_string(), theme.text()),
        sep.clone(),
        Span::styled(format!("z{:.1}", v.zoom()), theme.text()),
        sep.clone(),
    ];
    // Position.
    match app.current_fix() {
        Some(fix) => {
            let mut text = fix.provider.label().to_owned();
            if let Some(q) = fix.quality {
                text.push_str(&format!(" {}", q.label()));
            }
            if let Some(a) = fix.accuracy_m {
                text.push_str(&format!(" ±{}", format::distance(a, app.units())));
            }
            if fix.is_approximate() {
                text.push_str(" (approximate)");
            }
            let style = if fix.is_approximate() { theme.warning() } else { theme.accent() };
            spans.push(Span::styled(text, style));
        }
        None if app.provider == ProviderChoice::None => spans.push(Span::styled("Location off", theme.dim())),
        None => spans.push(Span::styled(format!("{} Locating…", spinner(app)), theme.dim())),
    }
    if app.follow {
        spans.push(Span::styled(" ⌖ follow", theme.accent2()));
    }
    spans.push(sep.clone());
    // Network and tiles.
    match app.map.network_state() {
        NetworkState::Idle if app.map.loading() == 0 => spans.push(Span::styled("Tiles ✓", theme.dim())),
        NetworkState::Idle | NetworkState::Loading(_) => {
            spans.push(Span::styled(format!("{} {} tiles", spinner(app), app.map.loading().max(1)), theme.accent2()))
        }
        NetworkState::Error(e) => {
            spans.push(Span::styled(format!("Network: {}", format::truncate(&e, 40)), theme.error()))
        }
    }
    spans.push(sep);
    // The service and its credentials ("Mapbox ✓", "HERE key rejected").
    let (name, credentials) = (app.service().label(), app.service().credentials_name());
    spans.push(match &app.token {
        TokenState::Checking => Span::styled(format!("{name} …"), theme.dim()),
        TokenState::Valid => Span::styled(format!("{name} ✓"), theme.dim()),
        TokenState::Rejected(_) if app.client.is_none() => {
            Span::styled(format!("no {name} {credentials}"), theme.error())
        }
        TokenState::Rejected(_) => Span::styled(format!("{name} {credentials} rejected"), theme.error()),
        TokenState::Unverified(_) => Span::styled(format!("{name} {credentials} unverified"), theme.warning()),
    });
    if app.editing.is_some() {
        spans.push(Span::styled("  EDIT ", theme.key()));
    } else if app.point_cursor.is_some() {
        spans.push(Span::styled("  POINT ", theme.key()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(theme.header()), area);
}

fn draw_map(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let unicode = app.map.caps().unicode;
    let text_map = app.map.mode().is_text();
    // Text maps are drawn from map data, not from a style.
    let service = app.map.service();
    let source = match (text_map, service) {
        (true, ServiceKind::Mapbox) => "Mapbox Streets data".to_owned(),
        (true, ServiceKind::Here) => "HERE map data".to_owned(),
        (true, ServiceKind::TomTom) => "TomTom Orbis data".to_owned(),
        (true, ServiceKind::Esri) => "Esri basemap data".to_owned(),
        (false, ServiceKind::Mapbox) => {
            app.map.tiles().source().style.rsplit('/').next().unwrap_or_default().to_owned()
        }
        (false, _) => format!("{} {}", service.label(), app.map.tiles().source().style),
    };
    let title = Line::from(vec![
        Span::styled(" Map ", theme.strong()),
        Span::styled(format!("· {source} · {} · N↑ ", app.map.mode().label()), theme.dim()),
    ]);
    let block = Block::bordered()
        .border_type(if unicode { BorderType::Rounded } else { BorderType::Plain })
        .border_style(theme.border(app.focus == Focus::Map))
        .title(title);
    let inner = block.inner(area);
    // Recorded before the notice is worded: it depends on the area in view.
    app.hits.map = inner;
    let mut block = block;
    // The scale bar on the left of the bottom border, the attribution on
    // its right; the longer attribution only when both fit.
    let mut bar_width = 0;
    if let Some((cells, label)) = app.map.scale_bar(inner, app.units(), 16) {
        let bar = if unicode {
            format!("├{}┤ {label}", "─".repeat(cells.saturating_sub(2) as usize))
        } else {
            format!("|{}| {label}", "-".repeat(cells.saturating_sub(2) as usize))
        };
        bar_width = bar.width() + 3;
        block = block.title_bottom(Line::from(Span::styled(format!(" {bar} "), theme.text())).left_aligned());
    }
    // The notice takes the room the scale bar leaves; too long, it is cut
    // at its end (its start names the service), and the About view has
    // the whole of it.
    let room = (inner.width as usize).saturating_sub(bar_width + 4);
    let notice = app.attribution();
    let mut attribution = format!(" {}", format::truncate(&notice, room.max(8)));
    let more = if service == ServiceKind::Mapbox {
        // Mapbox asks for a way to report errors on the map.
        " · Improve this map: see About (A)"
    } else if notice.width() > room {
        " · About (A)"
    } else {
        ""
    };
    if service == ServiceKind::Mapbox {
        if attribution.width() + more.width() <= room {
            attribution.push_str(more);
        }
    } else if !more.is_empty() {
        attribution = format!(" {}{more}", format::truncate(&notice, room.saturating_sub(more.width()).max(8)));
    }
    attribution.push(' ');
    block = block.title_bottom(Line::from(Span::styled(attribution, theme.dim())).right_aligned());
    frame.render_widget(block, area);
    app.apply_pending_fit();
    let overlay = app.overlay();
    app.map.render(inner, frame.buffer_mut(), &overlay);
}

fn draw_status(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let line = match &app.status {
        Some(s) => {
            let (icon, style) = match s.level {
                Level::Info => ("●", theme.accent2()),
                Level::Warning => ("▲", theme.warning()),
                Level::Error => ("✖", theme.error()),
            };
            Line::from(vec![Span::styled(format!(" {icon} "), style), Span::styled(s.text.clone(), style)])
        }
        None => Line::from(Span::styled(format!(" {}", hints(app)), theme.dim())),
    };
    frame.render_widget(Paragraph::new(line), area);
}

/// Context-sensitive key hints.
fn hints(app: &App) -> String {
    if let Some(editing) = app.editing {
        let what = match editing {
            Editing::Search => "search: place, address, postcode or lat,lon",
            Editing::PlacesQuery => "business name or keywords (empty: category only)",
            Editing::CategoryFilter => "filter categories, ↑↓ choose",
            Editing::RouteAddress(_) => "address, place or lat,lon",
            Editing::FavoriteName | Editing::FavoriteRename => "favorite name",
            Editing::ManualLocation => "position as lat,lon",
        };
        return format!("Typing {what} · Enter confirm · Esc cancel · Ctrl+U clear");
    }
    if app.point_cursor.is_some() {
        return "Point selection · ←↑↓→ move (Shift: faster) · Enter select · Esc cancel · +/- zoom".into();
    }
    if app.focus == Focus::Map {
        return "Map · ←↑↓→ pan (Shift: faster) · +/- zoom · click select · drag pan · wheel zoom · Tab panel".into();
    }
    match app.view {
        View::Info => {
            "c coords · y address · k link · o origin · d destination · * favorite · t departures · x remove".into()
        }
        View::Search => "↑↓ results · Enter show · / edit · o origin · d destination · * favorite · c copy".into(),
        View::Places => "↑↓ rows · ←→ change · Enter edit/search/details · o d * c on a result".into(),
        View::Route => {
            "↑↓ rows · ←→ choose · Enter edit/calculate · n navigate · t mode · w swap · [ ] alternatives · x clear"
                .into()
        }
        View::Location => "e manual position · u restart · c copy · y address · k link · x clear manual".into(),
        View::Favorites => "↑↓ select · Enter go · o origin · d destination · n rename · x delete · c copy".into(),
        View::Settings => "↑↓ select · ←→/Enter change (saved automatically)".into(),
        View::Navigation => "n stop navigation · v voice on/off".into(),
        View::Help | View::About => "↑↓ scroll · Esc back to the map".into(),
    }
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    const ITEMS: [(char, &str); 11] = [
        ('s', "Search"),
        ('b', "Places"),
        ('r', "Route"),
        ('p', "Point"),
        ('g', "Go to me"),
        ('l', "GPS"),
        ('f', "Favorites"),
        ('m', "Map"),
        (',', "Settings"),
        ('?', "Help"),
        ('q', "Quit"),
    ];
    let mut spans = Vec::new();
    let mut x = area.x;
    app.hits.footer.clear();
    for (key, label) in ITEMS {
        let key_text = format!(" {} ", key.to_ascii_uppercase());
        let label_text = format!("{label} ");
        let width = (key_text.chars().count() + label_text.chars().count() + 1) as u16;
        if x + width > area.x + area.width {
            break;
        }
        let active = match key {
            's' => app.view == View::Search,
            'b' => app.view == View::Places,
            'r' => app.view == View::Route,
            'l' => app.view == View::Location,
            'f' => app.view == View::Favorites,
            'm' => app.view == View::Info,
            ',' => app.view == View::Settings,
            '?' => app.view == View::Help,
            _ => false,
        };
        spans.push(Span::styled(key_text, theme.key()));
        spans.push(Span::styled(
            label_text,
            if active { theme.accent().add_modifier(Modifier::BOLD) } else { theme.text() },
        ));
        spans.push(Span::raw(" "));
        app.hits.footer.push((Rect::new(x, area.y, width, 1), key));
        x += width;
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).alignment(Alignment::Left), area);
}

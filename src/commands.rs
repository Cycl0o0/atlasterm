// SPDX-License-Identifier: AGPL-3.0-only
//! The non-interactive commands: geocoding, position, routes, places,
//! departures, links and favorites, as text or JSON.

use crate::api::geocoding::{self, AddressContext};
use crate::api::search::{self, Category, Place, SearchParams};
use crate::api::transitous::{self, TransitClient};
use crate::api::valhalla::ValhallaClient;
use crate::api::{MapService, ServiceKind};
use crate::cli::{Command, FavoritesAction, SkillAction};
use crate::config::{Config, paths};
use crate::exchange::{self, Format, Waypoint};
use crate::geolocation::ProviderChoice;
use crate::links::LinkFormat;
use crate::output::{
    AddressOut, Departures, FavoriteOut, LinkOut, LocationOut, NamedPoint, PlaceOut, Places, RouteOut, Routes,
};
use crate::places::{self, PlaceQuery};
use crate::resolve::{Locator, Resolver};
use crate::routing::{self, Route, RouteRequest, TravelMode};
use crate::storage::FavoritesStore;
use crate::utils::format::{self, Units};
use crate::utils::{LatLon, geodesy};
use serde::Serialize;
use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

/// The agent skill, also installed by `atlasterm skill install`.
pub const SKILL_MD: &str = include_str!("../skills/atlasterm/SKILL.md");
/// Files of the skill, relative to its directory.
pub const SKILL_FILES: [(&str, &str); 2] = [
    ("SKILL.md", SKILL_MD),
    ("references/json-output.md", include_str!("../skills/atlasterm/references/json-output.md")),
];

/// How a command ended (errors are returned separately).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Found,
    NotFound,
}

/// What the commands work with.
pub struct Context {
    pub config: Config,
    /// The client of the map service in use, or why there is none (no or
    /// invalid credentials).
    pub service: Result<MapService, String>,
    /// The routing service that needs no key, unless turned off.
    pub open_router: Option<ValhallaClient>,
    pub transit: Option<TransitClient>,
    /// Places may be given as `here` (the current position). Off for the
    /// MCP server unless it was started with `--allow-location`.
    pub allow_here: bool,
}

impl Context {
    pub fn new(config: Config, service: Result<MapService, String>) -> Context {
        let timeout = Duration::from_secs(config.network.timeout_secs);
        let transit = config.transit.client(timeout);
        let open_router = config.fallback.router(timeout);
        Context { config, service, open_router, transit, allow_here: true }
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.config.network.timeout_secs)
    }

    pub fn service(&self) -> Result<&MapService, String> {
        self.service.as_ref().map_err(Clone::clone)
    }

    /// The map service in use (the configured one, even without its
    /// credentials).
    pub fn service_kind(&self) -> ServiceKind {
        self.service.as_ref().map_or(self.config.map.service, MapService::kind)
    }

    /// The notice to show with the map service's results.
    pub fn attribution(&self) -> &'static str {
        self.service_kind().attribution()
    }

    /// The services that plan routes, in the order they are asked; `None`
    /// without any.
    pub fn planner(&self) -> Option<routing::RoutePlanner> {
        routing::planner(self.service.as_ref().ok().cloned(), self.open_router.clone(), self.transit.clone())
    }

    pub fn transit(&self) -> Result<&TransitClient, String> {
        self.transit.as_ref().ok_or_else(|| "public transport is turned off (transit.enabled = false)".into())
    }

    fn language(&self) -> &str {
        &self.config.map.language
    }

    fn units(&self) -> Units {
        self.config.ui.units
    }

    /// Resolves places, with `here` allowed when `locate` is given.
    pub fn resolver<'a>(&'a self, near: Option<LatLon>, locate: Option<Locator<'a>>) -> Resolver<'a> {
        Resolver {
            service: self.service.as_ref().ok(),
            needs: self.service_kind(),
            language: self.language(),
            timeout: self.timeout(),
            near,
            locate,
        }
    }
}

type BoxedLocate<'a> = Box<dyn Fn() -> Pin<Box<dyn Future<Output = Result<LatLon, String>> + Send>> + Sync + 'a>;

/// `here`, when allowed: the configured provider.
fn here_locator(ctx: &Context) -> Option<BoxedLocate<'static>> {
    ctx.allow_here.then(|| locator(ctx))
}

fn locator(ctx: &Context) -> BoxedLocate<'static> {
    let (choice, config, timeout) = (ctx.config.geolocation.provider, ctx.config.geolocation.clone(), ctx.timeout());
    Box::new(move || {
        let config = config.clone();
        Box::pin(async move {
            crate::locate::current(choice, config, timeout, Duration::from_secs(30), false).await.map(|f| f.position)
        })
    })
}

fn print_json(out: &mut dyn Write, value: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    writeln!(out, "{text}").map_err(io)
}

fn io(e: std::io::Error) -> String {
    format!("cannot write output: {e}")
}

fn found(any: bool) -> Outcome {
    if any { Outcome::Found } else { Outcome::NotFound }
}

/// Runs a command, writing its result to `out`.
pub async fn run(command: Command, ctx: &Context, out: &mut dyn Write) -> Result<Outcome, String> {
    match command {
        Command::Geocode { query, near, limit, json } => geocode(ctx, &query, near, limit, json, out).await,
        Command::Reverse { point, json } => reverse(ctx, point, json, out).await,
        Command::Locate { provider, timeout, precise, address, json } => {
            locate(ctx, provider, timeout, precise, address, json, out).await
        }
        Command::Route { from, to, mode, alternatives, json } => {
            route(ctx, &from, &to, mode, alternatives, json, out).await
        }
        Command::Places { query, category, near, radius, limit, json } => {
            places(ctx, query, category, &near, radius, limit, json, out).await
        }
        Command::Categories { json } => categories(ctx, json, out).await,
        Command::Departures { at, radius, limit, json } => departures(ctx, &at, radius, limit, json, out).await,
        Command::Link { target, format, json } => link(ctx, &target, format, json, out).await,
        Command::Favorites { action } => favorites(action, out),
        Command::Skill { action } => skill(action, out),
        Command::Mcp { allow_location } => crate::mcp::serve(ctx, allow_location).await.map(|()| Outcome::Found),
    }
}

// ----- Geocoding -----

fn context_line(ctx: &AddressContext) -> Option<String> {
    let parts: Vec<&str> = [ctx.city(), ctx.region.as_deref(), ctx.country.as_deref()].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn write_place(out: &mut dyn Write, index: usize, place: &Place) -> std::io::Result<()> {
    let kind = if place.feature_type == "poi" { "point of interest" } else { place.feature_type.as_str() };
    let categories =
        if place.categories.is_empty() { String::new() } else { format!(" ({})", place.categories.join(", ")) };
    writeln!(out, "{index}. {} — {kind}{categories}", place.name)?;
    if let Some(a) = place.address_line() {
        writeln!(out, "   Address:     {a}")?;
    }
    writeln!(
        out,
        "   Coordinates: {}  ({})",
        place.position.to_decimal_string(),
        place.position.to_hemisphere_string()
    )?;
    if let Some(c) = context_line(&place.context) {
        writeln!(out, "   Context:     {c}")?;
    }
    Ok(())
}

pub async fn geocode(
    ctx: &Context,
    query: &str,
    near: Option<LatLon>,
    limit: u8,
    json: bool,
    out: &mut dyn Write,
) -> Result<Outcome, String> {
    let params =
        SearchParams { proximity: near, bbox: None, limit, types: None, poi_category: None, language: ctx.language() };
    let places = search::forward(ctx.service()?, query, &params).await.map_err(|e| e.to_string())?;
    if json {
        let list = Places { places: places.iter().map(PlaceOut::from).collect(), attribution: ctx.attribution() };
        print_json(out, &list)?;
    } else {
        if places.is_empty() {
            writeln!(out, "No results for {query:?}.").map_err(io)?;
        }
        for (i, place) in places.iter().enumerate() {
            write_place(out, i + 1, place).map_err(io)?;
        }
        writeln!(out, "\n{}", ctx.attribution()).map_err(io)?;
    }
    Ok(found(!places.is_empty()))
}

pub async fn reverse(ctx: &Context, point: LatLon, json: bool, out: &mut dyn Write) -> Result<Outcome, String> {
    let result = geocoding::reverse(ctx.service()?, point, ctx.language()).await.map_err(|e| e.to_string())?;
    if json {
        print_json(out, &AddressOut::new(point, &result, ctx.attribution()))?;
        return Ok(found(result.best().is_some()));
    }
    writeln!(out, "Reverse geocoding of {} ({})", point.to_decimal_string(), point.to_hemisphere_string())
        .map_err(io)?;
    let Some(best) = result.best() else {
        writeln!(out, "No address found: {} has no result at this location.", ctx.service_kind().label())
            .map_err(io)?;
        return Ok(Outcome::NotFound);
    };
    let c = &best.context;
    let street_address = c.address.clone().or_else(|| (best.feature_type == "address").then(|| best.name.clone()));
    let country = c.country.as_ref().map(|n| match &c.country_code {
        Some(code) => format!("{n} ({code})"),
        None => n.clone(),
    });
    let rows: [(&str, Option<String>); 8] = [
        ("Address", street_address),
        ("Street", c.street.clone()),
        ("Neighborhood", c.neighborhood.clone()),
        ("Postcode", c.postcode.clone()),
        ("City", c.city().map(str::to_owned)),
        ("District", c.district.clone()),
        ("Region", c.region.clone()),
        ("Country", country),
    ];
    for (label, value) in rows {
        writeln!(out, "{label:<13} {}", value.unwrap_or_else(|| "not available".to_owned())).map_err(io)?;
    }
    if let Some(full) = &best.full_address {
        writeln!(out, "{:<13} {full}", "Full address").map_err(io)?;
    }
    let precision = match &best.accuracy {
        Some(a) => format!("{} ({a})", best.feature_type),
        None => best.feature_type.clone(),
    };
    writeln!(out, "{:<13} {precision}", "Matched").map_err(io)?;
    let types: Vec<&str> = result.features.iter().map(|f| f.feature_type.as_str()).collect();
    writeln!(out, "{:<13} {}", "Levels", types.join(", ")).map_err(io)?;
    writeln!(out, "\n{}", ctx.attribution()).map_err(io)?;
    Ok(Outcome::Found)
}

// ----- Position -----

pub async fn locate(
    ctx: &Context,
    provider: Option<ProviderChoice>,
    timeout: u64,
    precise: bool,
    address: bool,
    json: bool,
    out: &mut dyn Write,
) -> Result<Outcome, String> {
    let choice = provider.unwrap_or(ctx.config.geolocation.provider);
    let wait = Duration::from_secs(timeout.clamp(1, 600));
    let fix = match crate::locate::current(choice, ctx.config.geolocation.clone(), ctx.timeout(), wait, precise).await {
        Ok(fix) => fix,
        Err(e) => {
            eprintln!("atlasterm: {e}");
            return Ok(Outcome::NotFound);
        }
    };
    let mut result = LocationOut::from(&fix);
    if address {
        let reverse =
            geocoding::reverse(ctx.service()?, fix.position, ctx.language()).await.map_err(|e| e.to_string())?;
        result.address = reverse.label();
    }
    if json {
        print_json(out, &result)?;
        return Ok(Outcome::Found);
    }
    let units = ctx.units();
    let mut rows = vec![
        ("Position", format!("{} ({})", fix.position.to_hemisphere_string(), fix.position.to_decimal_string())),
        (
            "Accuracy",
            fix.accuracy_m.map(|a| format!("±{}", format::distance(a, units))).unwrap_or_else(|| "not reported".into()),
        ),
        ("Source", format!("{} via {}", fix.source.label(), fix.provider.label())),
        ("Time", format::local_datetime(fix.timestamp)),
    ];
    if fix.is_approximate() {
        rows.push(("Note", "approximate position (not a GPS fix)".into()));
    }
    if let Some(a) = &result.address {
        rows.push(("Address", a.clone()));
    }
    for (label, value) in rows {
        writeln!(out, "{label:<9} {value}").map_err(io)?;
    }
    Ok(Outcome::Found)
}

// ----- Routes -----

fn write_route(out: &mut dyn Write, index: usize, route: &Route, units: Units) -> std::io::Result<()> {
    let summary = if route.summary.is_empty() { String::new() } else { format!(" — {}", route.summary) };
    writeln!(out, "{index}. {}{summary}", route.headline(units))?;
    if route.legs.is_empty() {
        for (i, step) in route.steps.iter().enumerate() {
            let distance = if step.distance_m > 0.0 {
                format!(" ({})", format::distance(step.distance_m, units))
            } else {
                String::new()
            };
            writeln!(out, "   {:>2}. {}{distance}", i + 1, step.instruction)?;
        }
        return Ok(());
    }
    for leg in &route.legs {
        let (dep, arr) = (format::local_time_hm(leg.departure), format::local_time_hm(leg.arrival));
        if leg.is_walk() {
            let d = leg.distance_m.map(|d| format!(" ({})", format::distance(d, units))).unwrap_or_default();
            writeln!(out, "   {dep}–{arr}  Walk to {}{d}", leg.to.name)?;
        } else {
            let towards = leg.headsign.as_ref().map(|h| format!(" → {h}")).unwrap_or_default();
            let delay = match leg.delay_min() {
                Some(0) => " (on time)".to_owned(),
                Some(d) if d > 0 => format!(" (+{d} min)"),
                Some(d) => format!(" ({d} min)"),
                None => String::new(),
            };
            let cancelled = if leg.cancelled { " CANCELLED" } else { "" };
            writeln!(out, "   {dep}–{arr}  {}{towards}{delay}{cancelled}", leg.title())?;
            writeln!(out, "               {} → {} ({} stops)", leg.from.name, leg.to.name, leg.intermediate_stops + 1)?;
        }
    }
    Ok(())
}

pub async fn route(
    ctx: &Context,
    from: &str,
    to: &str,
    mode: TravelMode,
    alternatives: bool,
    json: bool,
    out: &mut dyn Write,
) -> Result<Outcome, String> {
    let locator = here_locator(ctx);
    let resolver = ctx.resolver(None, locator.as_deref());
    let origin = resolver.resolve(from).await.map_err(|e| format!("start: {e}"))?;
    let destination = resolver.resolve(to).await.map_err(|e| format!("destination: {e}"))?;
    plan_and_print(ctx, origin, destination, mode, alternatives, json, out).await
}

pub async fn plan_routes(
    ctx: &Context,
    origin: &NamedPoint,
    destination: &NamedPoint,
    mode: TravelMode,
    alternatives: bool,
) -> Result<routing::RoutePlan, String> {
    let planner = ctx.planner().ok_or_else(|| {
        "no routing service: add the credentials of Mapbox, HERE or Esri, or turn on the routing without a key \
         (fallback.routing) or public transport (transit.enabled)"
            .to_owned()
    })?;
    let request = RouteRequest {
        origin: LatLon { lat: origin.position.lat, lon: origin.position.lon },
        destination: LatLon { lat: destination.position.lat, lon: destination.position.lon },
        mode,
        alternatives,
        language: ctx.language().to_owned(),
        units: ctx.units(),
    };
    planner.plan(&request).await.map_err(|e| match (&e, ctx.service.as_ref().err()) {
        (routing::RoutingError::Unsupported { .. }, Some(token)) if mode != TravelMode::Transit => {
            format!("{e} ({token})")
        }
        _ => e.to_string(),
    })
}

async fn plan_and_print(
    ctx: &Context,
    origin: NamedPoint,
    destination: NamedPoint,
    mode: TravelMode,
    alternatives: bool,
    json: bool,
    out: &mut dyn Write,
) -> Result<Outcome, String> {
    let plan = plan_routes(ctx, &origin, &destination, mode, alternatives).await?;
    let attribution = plan.attribution;
    let notices = plan.notices.clone();
    if json {
        let routes = Routes {
            from: origin,
            to: destination,
            routes: plan.routes.iter().map(RouteOut::from).collect(),
            notices,
            attribution,
        };
        print_json(out, &routes)?;
        return Ok(Outcome::Found);
    }
    let provider = plan.routes.first().map_or("", |r| r.provider);
    writeln!(out, "{} from {} to {} ({provider})", mode.label(), origin.name, destination.name).map_err(io)?;
    for (i, route) in plan.routes.iter().enumerate() {
        write_route(out, i + 1, route, ctx.units()).map_err(io)?;
    }
    for notice in &notices {
        writeln!(out, "Note: {notice}").map_err(io)?;
    }
    writeln!(out, "\n{attribution}").map_err(io)?;
    Ok(Outcome::Found)
}

// ----- Places -----

#[allow(clippy::too_many_arguments)]
pub async fn places(
    ctx: &Context,
    query: Option<String>,
    category: Option<String>,
    near: &str,
    radius: u32,
    limit: u8,
    json: bool,
    out: &mut dyn Write,
) -> Result<Outcome, String> {
    let client = ctx.service()?;
    let locator = here_locator(ctx);
    let center =
        ctx.resolver(None, locator.as_deref()).resolve(near).await.map_err(|e| format!("search center: {e}"))?;
    let center_point = LatLon { lat: center.position.lat, lon: center.position.lon };
    let query = PlaceQuery {
        text: query,
        category: category.map(|id| Category { name: id.clone(), id }),
        center: center_point,
        radius_m: f64::from(radius.clamp(10, 50_000)),
        language: ctx.language().to_owned(),
    };
    let results = places::search_places(client, &query).await.map_err(|e| e.to_string())?;
    let hits: Vec<_> = results.hits.iter().take(usize::from(limit)).collect();
    if json {
        let list = Places { places: hits.iter().map(|h| PlaceOut::from(*h)).collect(), attribution: ctx.attribution() };
        print_json(out, &list)?;
        return Ok(found(!hits.is_empty()));
    }
    let units = ctx.units();
    writeln!(out, "Within {} of {}:", format::distance(query.radius_m, units), center.name).map_err(io)?;
    if hits.is_empty() {
        writeln!(out, "Nothing found.").map_err(io)?;
    }
    for (i, hit) in hits.iter().enumerate() {
        let p = &hit.place;
        writeln!(
            out,
            "{:>2}. {} — {} {}",
            i + 1,
            p.name,
            format::distance(hit.distance_m, units),
            format::bearing(hit.bearing_deg)
        )
        .map_err(io)?;
        if let Some(a) = p.address_line() {
            writeln!(out, "    {a}").map_err(io)?;
        }
        if let Some(phone) = &p.metadata.phone {
            writeln!(out, "    Phone: {phone}").map_err(io)?;
        }
    }
    writeln!(out, "\n{}", ctx.attribution()).map_err(io)?;
    Ok(found(!hits.is_empty()))
}

pub async fn categories(ctx: &Context, json: bool, out: &mut dyn Write) -> Result<Outcome, String> {
    let list = search::list_categories(ctx.service()?, ctx.language()).await.map_err(|e| e.to_string())?;
    if json {
        #[derive(Serialize)]
        struct Out<'a> {
            id: &'a str,
            name: &'a str,
        }
        let items: Vec<Out> = list.iter().map(|c| Out { id: &c.id, name: &c.name }).collect();
        print_json(out, &items)?;
    } else {
        for c in &list {
            // Esri's categories are known by their names alone.
            if c.id == c.name {
                writeln!(out, "{}", c.id).map_err(io)?;
            } else {
                writeln!(out, "{:<32} {}", c.id, c.name).map_err(io)?;
            }
        }
    }
    Ok(found(!list.is_empty()))
}

// ----- Public transport -----

pub async fn departures(
    ctx: &Context,
    at: &str,
    radius: u32,
    limit: u8,
    json: bool,
    out: &mut dyn Write,
) -> Result<Outcome, String> {
    let transit = ctx.transit()?;
    let locator = here_locator(ctx);
    let center = ctx.resolver(None, locator.as_deref()).resolve(at).await?;
    let point = LatLon { lat: center.position.lat, lon: center.position.lon };
    let radius = radius.clamp(10, 2_000);
    let list = transit.departures(point, radius, limit).await.map_err(|e| e.to_string())?;
    if json {
        print_json(out, &Departures::new(point, radius, &list))?;
        return Ok(found(!list.is_empty()));
    }
    writeln!(out, "Departures within {} m of {}:", radius, center.name).map_err(io)?;
    if list.is_empty() {
        writeln!(out, "No departures found.").map_err(io)?;
    }
    for d in &list {
        let towards = d.headsign.as_deref().map(|h| format!("→ {h}")).unwrap_or_default();
        let status = if d.cancelled {
            "cancelled".to_owned()
        } else {
            match d.delay_min() {
                Some(0) => "on time".to_owned(),
                Some(m) if m > 0 => format!("+{m} min"),
                Some(m) => format!("{m} min"),
                None => "scheduled".to_owned(),
            }
        };
        writeln!(out, "{}  {:<10} {:<28} {:<24} {status}", format::local_time_hm(d.time), d.title(), towards, d.stop)
            .map_err(io)?;
    }
    writeln!(out, "\n{}", transitous::ATTRIBUTION).map_err(io)?;
    Ok(found(!list.is_empty()))
}

// ----- Links -----

pub async fn link(
    ctx: &Context,
    target: &str,
    format: Option<LinkFormat>,
    json: bool,
    out: &mut dyn Write,
) -> Result<Outcome, String> {
    let resolver = ctx.resolver(None, None);
    let mut read = match target.parse::<LatLon>() {
        Ok(p) => crate::links::LinkTarget { position: Some(p), ..Default::default() },
        Err(_) => resolver.read_link(target).await?,
    };
    // A link naming a place without coordinates: find it.
    if read.position.is_none()
        && let Some(query) = read.query.clone()
    {
        let place = resolver.resolve(&query).await?;
        read.position = Some(LatLon { lat: place.position.lat, lon: place.position.lon });
    }
    let result = LinkOut::new(&read);
    if json {
        print_json(out, &result)?;
    } else if let Some(format) = format {
        writeln!(out, "{}", result.links.get(format.label()).cloned().unwrap_or_default()).map_err(io)?;
    } else {
        if let Some(p) = read.position {
            writeln!(out, "{:<14} {} ({})", "Position", p.to_hemisphere_string(), p.to_decimal_string()).map_err(io)?;
        }
        if let Some(q) = &read.query {
            writeln!(out, "{:<14} {q}", "Name").map_err(io)?;
        }
        for (name, url) in &result.links {
            writeln!(out, "{name:<14} {url}").map_err(io)?;
        }
    }
    Ok(found(read.position.is_some()))
}

// ----- Favorites -----

fn favorites_store() -> Result<FavoritesStore, String> {
    let dir = paths::data_dir().ok_or("no data directory")?;
    FavoritesStore::load(dir.join("favorites.json")).map_err(|e| e.to_string())
}

pub fn favorites(action: FavoritesAction, out: &mut dyn Write) -> Result<Outcome, String> {
    let mut store = favorites_store()?;
    match action {
        FavoritesAction::List { json } => {
            if json {
                let items: Vec<FavoriteOut> = store.items().iter().map(FavoriteOut::from).collect();
                print_json(out, &items)?;
            } else {
                for f in store.items() {
                    writeln!(out, "{} — {}", f.name, f.position.to_decimal_string()).map_err(io)?;
                }
            }
            Ok(found(!store.items().is_empty()))
        }
        FavoritesAction::Export { format, output } => {
            let points: Vec<Waypoint> =
                store.items().iter().map(|f| Waypoint { name: f.name.clone(), position: f.position }).collect();
            let text = match format {
                Format::Gpx => exchange::write_gpx(&points),
                Format::Geojson => exchange::write_geojson(&points),
            };
            match output {
                Some(path) => {
                    crate::storage::write_atomic(&path, text.as_bytes())
                        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                    writeln!(out, "Exported {} favorites to {}", points.len(), path.display()).map_err(io)?;
                }
                None => out.write_all(text.as_bytes()).map_err(io)?,
            }
            Ok(Outcome::Found)
        }
        FavoritesAction::Import { file } => {
            let content = exchange::read_file(&file)?;
            let (mut added, mut present) = (0, 0);
            for w in &content.waypoints {
                let exists =
                    store.items().iter().any(|f| f.name == w.name && geodesy::distance_m(f.position, w.position) < 1.0);
                if exists {
                    present += 1;
                } else {
                    store.add(&w.name, w.position).map_err(|e| e.to_string())?;
                    added += 1;
                }
            }
            write!(out, "Imported {added} {}", if added == 1 { "favorite" } else { "favorites" }).map_err(io)?;
            if present > 0 {
                write!(out, " ({present} already present)").map_err(io)?;
            }
            if !content.tracks.is_empty() {
                write!(out, "; {} tracks skipped (show them with --track)", content.tracks.len()).map_err(io)?;
            }
            writeln!(out).map_err(io)?;
            Ok(found(added + present > 0))
        }
    }
}

// ----- Agent skill -----

pub fn skill(action: Option<SkillAction>, out: &mut dyn Write) -> Result<Outcome, String> {
    match action.unwrap_or(SkillAction::Print) {
        SkillAction::Print => out.write_all(SKILL_MD.as_bytes()).map_err(io)?,
        SkillAction::Install { dir } => {
            let root = dir.join("atlasterm");
            for (name, content) in SKILL_FILES {
                let path = root.join(name);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
                }
                write_public(&path, content)?;
            }
            writeln!(out, "Installed the AtlasTerm skill in {}", root.display()).map_err(io)?;
        }
    }
    Ok(Outcome::Found)
}

/// Writes a file readable by everyone (skills are documentation).
fn write_public(path: &Path, content: &str) -> Result<(), String> {
    std::fs::write(path, content).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The skill follows the Agent Skills format.
    #[test]
    fn skill_frontmatter_is_valid() {
        let text = SKILL_MD.replace("\r\n", "\n");
        let front = text.strip_prefix("---\n").and_then(|s| s.split_once("\n---\n")).map(|(f, _)| f).unwrap();
        let field = |name: &str| {
            front.lines().find_map(|l| l.strip_prefix(&format!("{name}: "))).map(str::trim).unwrap_or_default()
        };
        let name = field("name");
        assert_eq!(name, "atlasterm", "must match the directory name");
        assert!(name.len() <= 64 && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        let description = field("description");
        assert!(!description.is_empty() && description.len() <= 1024, "{}", description.len());
        assert!(field("compatibility").len() <= 500);
        assert!(field("license") == "AGPL-3.0-only");
        // Each file the skill links to is installed with it.
        for (path, _) in SKILL_FILES.iter().skip(1) {
            assert!(SKILL_MD.contains(path), "{path} is not linked from SKILL.md");
        }
    }
}

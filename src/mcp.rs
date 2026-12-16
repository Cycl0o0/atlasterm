// SPDX-License-Identifier: AGPL-3.0-only
//! A Model Context Protocol server on standard input and output
//! (`atlasterm mcp`): geocoding, places, routes, public transport and map
//! links as tools for MCP clients.
//!
//! Messages are JSON-RPC 2.0, one per line. Both the stateless revision
//! (2026-07-28: `server/discover`, protocol version in each request's
//! `_meta`) and the earlier ones (`initialize` handshake) are answered.
//! Tools that reveal personal locations (the current position, favorites)
//! are only offered with `--allow-location`.

use crate::commands::{self, Context, Outcome};
use crate::output::{FavoriteOut, LocationOut};
use crate::routing::TravelMode;
use crate::utils::LatLon;
use futures::stream::{FuturesUnordered, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Protocol revisions understood, newest first.
pub const SUPPORTED_VERSIONS: [&str; 4] = ["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26"];
/// Answered to an `initialize` asking for a version not listed above.
const HANDSHAKE_VERSION: &str = "2025-11-25";
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";

const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INVALID_REQUEST: i64 = -32600;
const PARSE_ERROR: i64 = -32700;

/// What the server tells its client about itself, naming the services in
/// use.
fn instructions(ctx: &Context) -> String {
    let routes = ctx.planner().map_or_else(|| "no service at present".to_owned(), |p| p.summary());
    let departures = if ctx.transit.is_some() { " Live public transport departures come from Transitous." } else { "" };
    format!(
        "AtlasTerm answers questions about places. Search, addresses and businesses come from {}; routes from: \
         {routes}.{departures} Places may be given as \"LAT,LON\", a map link (Google Maps, Apple Maps, \
         OpenStreetMap, geo:) or a name. Coordinates are decimal degrees, distances meters, durations seconds, \
         times RFC 3339. Results include an attribution that must be shown with the data.",
        ctx.service_kind().label()
    )
}

fn server_info() -> Value {
    json!({ "name": "atlasterm", "title": "AtlasTerm", "version": env!("CARGO_PKG_VERSION") })
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn tool(name: &str, title: &str, description: &str, input: Value) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": input,
        "annotations": { "readOnlyHint": true, "idempotentHint": true, "openWorldHint": true }
    })
}

/// The tools offered.
pub fn tools(allow_location: bool) -> Vec<Value> {
    let place = |what: &str| {
        json!({ "type": "string", "description": format!("{what}: \"LAT,LON\", a map link, or a place name or address{}",
            if allow_location { ", or \"here\" for the current position" } else { "" }) })
    };
    let mut list = vec![
        tool(
            "geocode",
            "Find places",
            "Find addresses, places, postcodes and points of interest (landmarks, stations) by name.",
            object_schema(
                json!({
                    "query": { "type": "string", "description": "What to look for, e.g. \"Eiffel Tower\" or a street address" },
                    "near": { "type": "string", "description": "Prefer results near \"LAT,LON\"" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 10, "default": 5 }
                }),
                &["query"],
            ),
        ),
        tool(
            "reverse_geocode",
            "Address at a point",
            "The address and administrative areas (street, postcode, city, region, country) at a point.",
            object_schema(
                json!({ "lat": { "type": "number", "minimum": -90, "maximum": 90 },
                        "lon": { "type": "number", "minimum": -180, "maximum": 180 } }),
                &["lat", "lon"],
            ),
        ),
        tool(
            "search_places",
            "Businesses nearby",
            "Businesses and points of interest within a radius, nearest first, with address, phone, website, \
             rating and opening hours when available. Give a name or kind (\"bakery\") or a category id \
             (see list_categories).",
            object_schema(
                json!({
                    "query": { "type": "string", "description": "Name or kind of place" },
                    "category": { "type": "string", "description": "Category id from list_categories, or a kind of place in words" },
                    "near": place("Search center"),
                    "radius_m": { "type": "integer", "minimum": 10, "maximum": 50000, "default": 1000 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 25, "default": 10 }
                }),
                &["near"],
            ),
        ),
        tool(
            "list_categories",
            "Place categories",
            "The category ids usable with search_places.",
            object_schema(json!({}), &[]),
        ),
        tool(
            "plan_route",
            "Plan a route",
            "Routes between two places by car (driving, or driving-traffic with live traffic), on foot, by bike \
             or by public transport (transit, Transitous: itineraries with lines, times, real-time delays and \
             transfers).",
            object_schema(
                json!({
                    "from": place("Start"),
                    "to": place("Destination"),
                    "mode": { "type": "string", "enum": ["driving", "driving-traffic", "walking", "cycling", "transit"], "default": "driving" },
                    "alternatives": { "type": "boolean", "default": false }
                }),
                &["from", "to"],
            ),
        ),
        tool(
            "transit_departures",
            "Public transport departures",
            "The next departures (line, direction, time, real-time delay, cancellations) from the stops near \
             a place (Transitous).",
            object_schema(
                json!({
                    "at": place("Stop or place"),
                    "radius_m": { "type": "integer", "minimum": 10, "maximum": 2000, "default": 300 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 }
                }),
                &["at"],
            ),
        ),
        tool(
            "map_links",
            "Read or make map links",
            "Reads a map link (Google Maps, including maps.app.goo.gl short links, Apple Maps, OpenStreetMap, \
             geo:) or \"LAT,LON\", and returns its position and links to it for OpenStreetMap, Google Maps, \
             Apple Maps and geo: URIs.",
            object_schema(
                json!({ "target": { "type": "string", "description": "A map link or \"LAT,LON\"" } }),
                &["target"],
            ),
        ),
    ];
    if allow_location {
        list.push(tool(
            "current_location",
            "Current position",
            "The user's current position from the configured location provider (GPS, the system's location \
             service, or an approximate IP-based position), with accuracy and source.",
            object_schema(
                json!({
                    "precise_only": { "type": "boolean", "default": false, "description": "Refuse IP-based positions" },
                    "timeout_s": { "type": "integer", "minimum": 1, "maximum": 120, "default": 30 },
                    "with_address": { "type": "boolean", "default": false }
                }),
                &[],
            ),
        ));
        list.push(tool(
            "list_favorites",
            "Saved places",
            "The user's saved places (favorites): name and position.",
            object_schema(json!({}), &[]),
        ));
    }
    list
}

fn str_arg<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args[name].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn int_arg(args: &Value, name: &str, default: u64, min: u64, max: u64) -> u64 {
    args[name].as_u64().unwrap_or(default).clamp(min, max)
}

/// A finished tool call: its JSON result, or an error message.
type ToolResult = Result<Value, String>;

/// Runs a command in JSON mode and returns its document.
async fn json_command<'a, F, Fut>(run: F) -> ToolResult
where
    F: FnOnce(Vec<u8>) -> Fut,
    Fut: std::future::Future<Output = (Vec<u8>, Result<Outcome, String>)> + 'a,
{
    let (buf, outcome) = run(Vec::new()).await;
    outcome?;
    serde_json::from_slice(&buf).map_err(|e| format!("internal error: {e}"))
}

async fn call_tool(ctx: &Context, allow_location: bool, name: &str, args: &Value) -> Option<ToolResult> {
    let required = |key: &str| str_arg(args, key).ok_or_else(|| format!("missing argument {key:?}"));
    let result = match name {
        "geocode" => match required("query") {
            Ok(query) => {
                let near = str_arg(args, "near").and_then(|n| n.parse::<LatLon>().ok());
                let limit = int_arg(args, "limit", 5, 1, 10) as u8;
                json_command(|mut buf| async move {
                    let r = commands::geocode(ctx, query, near, limit, true, &mut buf).await;
                    (buf, r)
                })
                .await
            }
            Err(e) => Err(e),
        },
        "reverse_geocode" => match (args["lat"].as_f64(), args["lon"].as_f64()) {
            (Some(lat), Some(lon)) => match LatLon::new(lat, lon) {
                Ok(point) => {
                    json_command(|mut buf| async move {
                        let r = commands::reverse(ctx, point, true, &mut buf).await;
                        (buf, r)
                    })
                    .await
                }
                Err(e) => Err(e.to_string()),
            },
            _ => Err("missing argument \"lat\" or \"lon\"".into()),
        },
        "search_places" => match required("near") {
            Ok(near) => {
                let (query, category) =
                    (str_arg(args, "query").map(str::to_owned), str_arg(args, "category").map(str::to_owned));
                if query.is_none() && category.is_none() {
                    Err("give a query or a category".into())
                } else {
                    let radius = int_arg(args, "radius_m", 1000, 10, 50_000) as u32;
                    let limit = int_arg(args, "limit", 10, 1, 25) as u8;
                    json_command(|mut buf| async move {
                        let r = commands::places(ctx, query, category, near, radius, limit, true, &mut buf).await;
                        (buf, r)
                    })
                    .await
                }
            }
            Err(e) => Err(e),
        },
        "list_categories" => {
            json_command(|mut buf| async move {
                let r = commands::categories(ctx, true, &mut buf).await;
                (buf, r)
            })
            .await
        }
        "plan_route" => match (required("from"), required("to")) {
            (Ok(from), Ok(to)) => {
                let mode = match str_arg(args, "mode").map(str::parse::<TravelMode>) {
                    None => Ok(TravelMode::Driving),
                    Some(m) => m,
                };
                match mode {
                    Ok(mode) => {
                        let alternatives = args["alternatives"].as_bool().unwrap_or(false);
                        json_command(|mut buf| async move {
                            let r = commands::route(ctx, from, to, mode, alternatives, true, &mut buf).await;
                            (buf, r)
                        })
                        .await
                    }
                    Err(e) => Err(e),
                }
            }
            (Err(e), _) | (_, Err(e)) => Err(e),
        },
        "transit_departures" => match required("at") {
            Ok(at) => {
                let radius = int_arg(args, "radius_m", 300, 10, 2_000) as u32;
                let limit = int_arg(args, "limit", 10, 1, 50) as u8;
                json_command(|mut buf| async move {
                    let r = commands::departures(ctx, at, radius, limit, true, &mut buf).await;
                    (buf, r)
                })
                .await
            }
            Err(e) => Err(e),
        },
        "map_links" => match required("target") {
            Ok(target) => {
                json_command(|mut buf| async move {
                    let r = commands::link(ctx, target, None, true, &mut buf).await;
                    (buf, r)
                })
                .await
            }
            Err(e) => Err(e),
        },
        "current_location" if allow_location => {
            let wait = Duration::from_secs(int_arg(args, "timeout_s", 30, 1, 120));
            let precise = args["precise_only"].as_bool().unwrap_or(false);
            match crate::locate::current(
                ctx.config.geolocation.provider,
                ctx.config.geolocation.clone(),
                ctx.timeout(),
                wait,
                precise,
            )
            .await
            {
                Ok(fix) => {
                    let mut location = LocationOut::from(&fix);
                    if args["with_address"].as_bool().unwrap_or(false)
                        && let Ok(client) = ctx.service()
                    {
                        location.address =
                            crate::api::geocoding::reverse(client, fix.position, &ctx.config.map.language)
                                .await
                                .ok()
                                .and_then(|r| r.label());
                    }
                    serde_json::to_value(location).map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            }
        }
        "list_favorites" if allow_location => {
            let dir = crate::config::paths::data_dir();
            match dir.map(|d| crate::storage::FavoritesStore::load(d.join("favorites.json"))) {
                Some(Ok(store)) => {
                    let items: Vec<FavoriteOut> = store.items().iter().map(FavoriteOut::from).collect();
                    Ok(json!({ "favorites": items }))
                }
                Some(Err(e)) => Err(e.to_string()),
                None => Err("no data directory".into()),
            }
        }
        _ => return None,
    };
    Some(result)
}

fn error(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({ "code": code, "message": message });
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": e })
}

fn success(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Answers one request.
pub async fn handle(ctx: &Context, allow_location: bool, request: Value) -> Value {
    let id = request["id"].clone();
    let method = request["method"].as_str().unwrap_or_default();
    let params = &request["params"];
    // Stateless revisions name their version in every request.
    if let Some(version) = params["_meta"][VERSION_META].as_str()
        && !SUPPORTED_VERSIONS.contains(&version)
    {
        return error(
            &id,
            UNSUPPORTED_PROTOCOL_VERSION,
            "unsupported protocol version",
            Some(json!({ "supported": SUPPORTED_VERSIONS, "requested": version })),
        );
    }
    let cacheable = |mut v: Value| {
        v["resultType"] = json!("complete");
        v["ttlMs"] = json!(3_600_000);
        v["cacheScope"] = json!("public");
        v
    };
    match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or(HANDSHAKE_VERSION);
            let version = if SUPPORTED_VERSIONS[1..].contains(&asked) { asked } else { HANDSHAKE_VERSION };
            success(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": server_info(),
                    "instructions": instructions(ctx)
                }),
            )
        }
        "server/discover" => success(
            &id,
            cacheable(json!({
                "supportedVersions": SUPPORTED_VERSIONS,
                "capabilities": { "tools": {} },
                "instructions": instructions(ctx),
                "_meta": { "io.modelcontextprotocol/serverInfo": server_info() }
            })),
        ),
        "ping" => success(&id, json!({})),
        "tools/list" => success(&id, cacheable(json!({ "tools": tools(allow_location) }))),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let args = if params["arguments"].is_object() { params["arguments"].clone() } else { json!({}) };
            match call_tool(ctx, allow_location, name, &args).await {
                None => error(&id, INVALID_PARAMS, &format!("unknown tool {name:?}"), None),
                Some(Ok(value)) => success(
                    &id,
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
                        "structuredContent": value,
                        "isError": false
                    }),
                ),
                Some(Err(message)) => success(
                    &id,
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": message }],
                        "isError": true
                    }),
                ),
            }
        }
        _ => error(&id, METHOD_NOT_FOUND, &format!("method not found: {method}"), None),
    }
}

/// What a line of input asks for.
enum Incoming {
    Request(Value),
    /// Notifications and responses need no answer.
    Ignored,
    Reply(Value),
}

fn classify(line: &str) -> Incoming {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Incoming::Reply(error(&Value::Null, PARSE_ERROR, "parse error", None));
    };
    if value.is_array() {
        return Incoming::Reply(error(&Value::Null, INVALID_REQUEST, "batches are not supported", None));
    }
    match (value.get("method").and_then(Value::as_str), value.get("id")) {
        (Some(_), Some(id)) if !id.is_null() => Incoming::Request(value),
        (Some(_), _) => Incoming::Ignored,
        (None, _) if value.get("result").is_some() || value.get("error").is_some() => Incoming::Ignored,
        (None, _) => Incoming::Reply(error(&value["id"], INVALID_REQUEST, "not a JSON-RPC request", None)),
    }
}

/// Serves requests from standard input until it closes.
pub async fn serve(ctx: &Context, allow_location: bool) -> Result<(), String> {
    tracing::info!(allow_location, "MCP server started");
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    let mut pending = FuturesUnordered::new();
    let mut input_open = true;
    loop {
        tokio::select! {
            line = lines.next_line(), if input_open => match line {
                Ok(Some(line)) if line.trim().is_empty() => {}
                Ok(Some(line)) => match classify(&line) {
                    Incoming::Request(request) => pending.push(handle(ctx, allow_location, request)),
                    Incoming::Reply(reply) => write_message(&mut stdout, &reply).await?,
                    Incoming::Ignored => {}
                },
                Ok(None) => input_open = false,
                Err(e) => return Err(format!("cannot read standard input: {e}")),
            },
            Some(reply) = pending.next(), if !pending.is_empty() => write_message(&mut stdout, &reply).await?,
            else => break,
        }
    }
    Ok(())
}

async fn write_message(out: &mut tokio::io::Stdout, message: &Value) -> Result<(), String> {
    let mut text = serde_json::to_string(message).map_err(|e| e.to_string())?;
    text.push('\n');
    out.write_all(text.as_bytes()).await.map_err(|e| e.to_string())?;
    out.flush().await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn ctx() -> Context {
        let mut ctx = Context::new(Config::default(), Err("no Mapbox token file found".into()));
        ctx.allow_here = false;
        ctx
    }

    #[tokio::test]
    async fn handshake_discovery_and_tool_list() {
        let ctx = ctx();
        let r = handle(&ctx, false, json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}})).await;
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["serverInfo"]["name"], "atlasterm");
        // The services in use are named: the configured map service, and
        // who plans routes without its credentials.
        let text = r["result"]["instructions"].as_str().unwrap();
        assert!(text.contains("come from Mapbox") && text.contains("Valhalla: driving, walking, cycling"), "{text}");
        let r = handle(
            &ctx,
            false,
            json!({"jsonrpc": "2.0", "id": 2, "method": "initialize",
            "params": {"protocolVersion": "1999-01-01"}}),
        )
        .await;
        assert_eq!(r["result"]["protocolVersion"], HANDSHAKE_VERSION);
        let r =
            handle(&ctx, false, json!({"jsonrpc": "2.0", "id": "d", "method": "server/discover", "params": {}})).await;
        assert_eq!(r["id"], "d");
        assert_eq!(r["result"]["supportedVersions"][0], "2026-07-28");
        // Stateless requests carry their version.
        let meta = |v: &str| json!({"_meta": {"io.modelcontextprotocol/protocolVersion": v, "io.modelcontextprotocol/clientCapabilities": {}}});
        let r = handle(
            &ctx,
            false,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": meta("2026-07-28")}),
        )
        .await;
        let names: Vec<&str> =
            r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"plan_route") && !names.contains(&"current_location"), "{names:?}");
        let r = handle(&ctx, true, json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"})).await;
        assert!(r["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "current_location"));
        let r = handle(
            &ctx,
            false,
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/list", "params": meta("2030-01-01")}),
        )
        .await;
        assert_eq!(r["error"]["code"], UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(r["error"]["data"]["requested"], "2030-01-01");
        let r = handle(&ctx, false, json!({"jsonrpc": "2.0", "id": 6, "method": "resources/list"})).await;
        assert_eq!(r["error"]["code"], METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn tool_calls() {
        let ctx = ctx();
        let call = |name: &str, args: Value| json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": args}});
        // Works without any service.
        let r = handle(&ctx, false, call("map_links", json!({"target": "geo:44.8378,-0.5792"}))).await;
        assert_eq!(r["result"]["isError"], false);
        assert_eq!(r["result"]["structuredContent"]["position"]["lat"], 44.8378);
        assert!(r["result"]["structuredContent"]["links"]["openstreetmap"].as_str().unwrap().contains("mlat=44.8378"));
        // Errors are tool results, not protocol errors.
        let r = handle(&ctx, false, call("geocode", json!({"query": "Bordeaux"}))).await;
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("Mapbox token"));
        let r = handle(&ctx, false, call("plan_route", json!({"from": "here", "to": "1,1"}))).await;
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("--allow-location"));
        let r = handle(&ctx, false, call("current_location", json!({}))).await;
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
        let r = handle(&ctx, false, call("geocode", json!({}))).await;
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("missing argument"));
    }

    #[test]
    fn classifies_messages() {
        assert!(matches!(classify("{"), Incoming::Reply(_)));
        assert!(matches!(classify("[]"), Incoming::Reply(_)));
        assert!(matches!(classify(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), Incoming::Ignored));
        assert!(matches!(classify(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#), Incoming::Ignored));
        assert!(matches!(classify(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#), Incoming::Request(_)));
    }
}

//! Full 3-tool Amap & OpenStreetMap connectors aligned with `OutcomeGo` HEAD `0f9a819b8`.
//!
//! Both expose `SearchPlaces`, `SearchNearbyPlaces`, and `RoutePlaces` with WGS-84 coordinates
//! at the application boundary.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use botseat_core::CoreError;
use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const URI_COMPONENT_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

use crate::manifest::{PluginToolDef, ToolRisk};
use crate::redactor::redact_text;

const PI: f64 = std::f64::consts::PI;
const AXIS: f64 = 6_378_245.0;
const EE: f64 = 0.006_693_421_622_965_943;
const EARTH_RADIUS_AMAP: f64 = 6_378_245.0;
const EARTH_RADIUS_OSM: f64 = 6_371_008.8;
const AMAP_ATTRIBUTION: &str = "高德地图";
const OSM_ATTRIBUTION: &str = "© OpenStreetMap contributors";
const OSM_USER_AGENT: &str = "BotSeat OpenStreetMap plugin (https://github.com/jingyi0605/BotSeat)";

static NOMINATIM_GATE: LazyLock<Mutex<Option<tokio::time::Instant>>> =
    LazyLock::new(|| Mutex::new(None));

fn transform_lat(x: f64, y: f64) -> f64 {
    let mut ret = -100.0 + 2.0 * x + 3.0 * y + 0.2 * y * y + 0.1 * x * y + 0.2 * x.abs().sqrt();
    ret += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    ret += (20.0 * (y * PI).sin() + 40.0 * (y / 3.0 * PI).sin()) * 2.0 / 3.0;
    ret += (160.0 * (y / 12.0 * PI).sin() + 320.0 * (y * PI / 30.0).sin()) * 2.0 / 3.0;
    ret
}

fn transform_lng(x: f64, y: f64) -> f64 {
    let mut ret = 300.0 + x + 2.0 * y + 0.1 * x * x + 0.1 * x * y + 0.1 * x.abs().sqrt();
    ret += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    ret += (20.0 * (x * PI).sin() + 40.0 * (x / 3.0 * PI).sin()) * 2.0 / 3.0;
    ret += (150.0 * (x / 12.0 * PI).sin() + 300.0 * (x / 30.0 * PI).sin()) * 2.0 / 3.0;
    ret
}

fn out_of_china(lat: f64, lng: f64) -> bool {
    !(72.004..=137.8347).contains(&lng) || !(0.8293..=55.8271).contains(&lat)
}

/// Convert WGS-84 `(lat, lng)` to GCJ-02 `(lat, lng)`.
pub fn wgs84_to_gcj02(lat: f64, lng: f64) -> (f64, f64) {
    if out_of_china(lat, lng) {
        return (lat, lng);
    }
    let mut dlat = transform_lat(lng - 105.0, lat - 35.0);
    let mut dlng = transform_lng(lng - 105.0, lat - 35.0);
    let radlat = lat / 180.0 * PI;
    let mut magic = radlat.sin();
    magic = 1.0 - EE * magic * magic;
    let sqrtmagic = magic.sqrt();
    dlat = (dlat * 180.0) / ((AXIS * (1.0 - EE)) / (magic * sqrtmagic) * PI);
    dlng = (dlng * 180.0) / (AXIS / sqrtmagic * radlat.cos() * PI);
    (lat + dlat, lng + dlng)
}

/// Convert GCJ-02 `(lat, lng)` returned by Amap into standard WGS-84 `(lat, lng)`.
pub fn gcj02_to_wgs84(lat: f64, lng: f64) -> (f64, f64) {
    if out_of_china(lat, lng) {
        return (lat, lng);
    }
    let (mg_lat, mg_lng) = wgs84_to_gcj02(lat, lng);
    (lat * 2.0 - mg_lat, lng * 2.0 - mg_lng)
}

fn haversine_meters(radius: f64, lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let dlat = (lat2 - lat1).to_radians();
    let dlng = (lng2 - lng1).to_radians();
    let h = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlng / 2.0).sin().powi(2);
    2.0 * radius * h.sqrt().min(1.0).asin()
}

fn clean_str(val: Option<&Value>, max_len: usize) -> Option<String> {
    let s = val?.as_str()?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.chars().take(max_len).collect())
    }
}

fn finite_num(val: Option<&Value>, limit: f64) -> Option<f64> {
    let v = val?;
    let n = v
        .as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))?;
    if n.is_finite() && n.abs() <= limit {
        Some(n)
    } else {
        None
    }
}

fn https_url(val: Option<&Value>) -> Option<String> {
    let text = clean_str(val, 4096)?;
    let with_scheme = if text.contains("://") {
        text
    } else {
        format!("https://{text}")
    };
    let mut url = Url::parse(&with_scheme).ok()?;
    if url.scheme() == "http" {
        let _ = url.set_scheme("https");
    }
    if url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|h| h.contains('.'))
    {
        Some(url.to_string())
    } else {
        None
    }
}

fn parse_amap_coord(val: Option<&Value>) -> Option<(f64, f64)> {
    let v = val?;
    if let Some(obj) = v.as_object() {
        let lng = finite_num(
            obj.get("longitude")
                .or_else(|| obj.get("lon"))
                .or_else(|| obj.get("lng")),
            180.0,
        )?;
        let lat = finite_num(obj.get("latitude").or_else(|| obj.get("lat")), 90.0)?;
        return Some((lat, lng));
    }
    let s = v.as_str()?;
    let (lng_s, lat_s) = s.split_once(',')?;
    let lng = lng_s.trim().parse::<f64>().ok()?;
    let lat = lat_s.trim().parse::<f64>().ok()?;
    if lng.is_finite() && lat.is_finite() && lng.abs() <= 180.0 && lat.abs() <= 90.0 {
        Some((lat, lng))
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct RouteStop {
    id: String,
    lat: f64,
    lng: f64,
}

fn parse_route_stops(args: &Value) -> Result<(Vec<RouteStop>, String), CoreError> {
    let mode = args
        .get("mode")
        .and_then(Value::as_str)
        .filter(|m| matches!(*m, "walking" | "driving" | "cycling"))
        .ok_or_else(|| {
            CoreError::validation(
                "invalid_args",
                "mode must be one of 'walking', 'driving', or 'cycling'",
            )
        })?
        .to_owned();
    let arr = args
        .get("places")
        .and_then(Value::as_array)
        .filter(|a| (2..=10).contains(&a.len()))
        .ok_or_else(|| {
            CoreError::validation("invalid_args", "places must contain 2 to 10 stops")
        })?;
    let mut stops = Vec::with_capacity(arr.len());
    let mut seen_ids = BTreeSet::new();
    for (idx, item) in arr.iter().enumerate() {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::validation("invalid_args", format!("places[{idx}].id is required"))
            })?;
        if !seen_ids.insert(id.to_owned()) {
            return Err(CoreError::validation(
                "invalid_args",
                "Route places must have distinct ids",
            ));
        }
        let lat = finite_num(item.get("latitude"), 90.0).ok_or_else(|| {
            CoreError::validation("invalid_args", format!("places[{idx}].latitude is invalid"))
        })?;
        let lng = finite_num(item.get("longitude"), 180.0).ok_or_else(|| {
            CoreError::validation(
                "invalid_args",
                format!("places[{idx}].longitude is invalid"),
            )
        })?;
        stops.push(RouteStop {
            id: id.to_owned(),
            lat,
            lng,
        });
    }
    Ok((stops, mode))
}

fn map_tool(name: &str, desc: &str, input_schema: Value) -> PluginToolDef {
    PluginToolDef {
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        risk: ToolRisk::Read,
        input_schema,
        read_only_hint: Some(true),
        host_only: false,
    }
}

/// Complete 3-tool manifest definitions for Amap aligned with `OutcomeGo`.
pub fn amap_tool_defs() -> Vec<PluginToolDef> {
    let lat = json!({ "type": "number", "minimum": -90, "maximum": 90 });
    let lng = json!({ "type": "number", "minimum": -180, "maximum": 180 });
    vec![
        map_tool(
            "SearchPlaces",
            "Find real places, landmarks or addresses with Amap. Include the city or address to distinguish branches. Coordinates returned by this tool are normalized to WGS-84.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 2, "maxLength": 80, "description": "A place name, landmark or address." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Default 5." },
                    "latitude": lat,
                    "longitude": lng,
                    "region": { "type": "string", "minLength": 1, "maxLength": 40, "description": "Optional city or administrative region." }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        map_tool(
            "SearchNearbyPlaces",
            "Find places near a point with Amap, such as restaurants, coffee shops, pharmacies or supermarkets. Pass the center's latitude and longitude from SearchPlaces.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 2, "maxLength": 80, "description": "What to find, such as restaurant, coffee or pharmacy." },
                    "latitude": lat,
                    "longitude": lng,
                    "radiusMeters": { "type": "integer", "minimum": 1, "maximum": 50000, "description": "Default 1500." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Default 10." },
                    "region": { "type": "string", "minLength": 1, "maxLength": 40, "description": "Optional city or administrative region." }
                },
                "required": ["query", "latitude", "longitude"],
                "additionalProperties": false
            }),
        ),
        map_tool(
            "RoutePlaces",
            "Compute a real walking, cycling or driving route through 2–10 places in visit order with Amap. Returns normalized WGS-84 route geometry, total and per-leg distance and duration, and turn instructions.",
            json!({
                "type": "object",
                "properties": {
                    "places": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 10,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 200 },
                                "name": { "type": "string" },
                                "latitude": lat,
                                "longitude": lng
                            },
                            "required": ["id", "latitude", "longitude"],
                            "additionalProperties": false
                        }
                    },
                    "mode": { "type": "string", "enum": ["walking", "driving", "cycling"] }
                },
                "required": ["places", "mode"],
                "additionalProperties": false
            }),
        ),
    ]
}

/// Complete 3-tool manifest definitions for OpenStreetMap aligned with `OutcomeGo`.
pub fn osm_tool_defs() -> Vec<PluginToolDef> {
    let lat = json!({ "type": "number", "minimum": -90, "maximum": 90 });
    let lng = json!({ "type": "number", "minimum": -180, "maximum": 180 });
    vec![
        map_tool(
            "SearchPlaces",
            "Find real places and geocode names or addresses with OpenStreetMap (Photon). Returns places with ids, verified coordinates, addresses and OpenStreetMap links.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 2, "maxLength": 500, "description": "A place name, landmark or address." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 10, "description": "Default 5." },
                    "latitude": lat,
                    "longitude": lng
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        map_tool(
            "SearchNearbyPlaces",
            "Find places of a kind near a point with OpenStreetMap (Nominatim). Returns places nearest first, with distance, cuisine, website, phone and opening hours.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 2, "maxLength": 200, "description": "What to find: a kind of place, a cuisine or a name." },
                    "latitude": lat,
                    "longitude": lng,
                    "radiusMeters": { "type": "integer", "minimum": 100, "maximum": 20000, "description": "Search radius. Default 1500." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Default 10." },
                    "openNow": { "type": "boolean", "description": "Only places whose hours show them open now. Needs timeZone." },
                    "timeZone": { "type": "string", "minLength": 1, "maxLength": 64, "description": "The area's IANA time zone, e.g. America/New_York." }
                },
                "required": ["query", "latitude", "longitude"],
                "additionalProperties": false
            }),
        ),
        map_tool(
            "RoutePlaces",
            "Compute a real walking, cycling or driving route through 2–10 places in visit order with Valhalla (OpenStreetMap). Returns GeoJSON LineString geometry, distance, duration, and turn instructions.",
            json!({
                "type": "object",
                "properties": {
                    "places": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 10,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 200 },
                                "name": { "type": "string" },
                                "latitude": lat,
                                "longitude": lng
                            },
                            "required": ["id", "latitude", "longitude"]
                        }
                    },
                    "mode": { "type": "string", "enum": ["walking", "driving", "cycling"] }
                },
                "required": ["places", "mode"],
                "additionalProperties": false
            }),
        ),
    ]
}

// =============================================================================
// Amap Client
// =============================================================================

#[derive(Debug, Clone)]
pub struct AmapClient {
    api_base: String,
    api_key: String,
    client: reqwest::Client,
}

impl AmapClient {
    pub fn new(
        api_base: impl Into<String>,
        api_key: impl Into<String>,
        accept_terms: bool,
    ) -> Result<Self, CoreError> {
        if !accept_terms {
            return Err(CoreError::validation(
                "amap_terms_not_accepted",
                "Amap connector requires explicit acceptance of Amap Web Service terms (acceptAmapTerms: true)",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| CoreError::unavailable("amap_client_init", e.to_string()))?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            client,
        })
    }

    async fn request_v5(&self, path: &str, params: &[(&str, String)]) -> Result<Value, CoreError> {
        let mut qs: Vec<String> = params
            .iter()
            .map(|(k, v)| format!("{k}={}", utf8_percent_encode(v, URI_COMPONENT_SET)))
            .collect();
        qs.push(format!(
            "key={}",
            utf8_percent_encode(&self.api_key, URI_COMPONENT_SET)
        ));
        let url = format!("{}{path}?{}", self.api_base, qs.join("&"));
        let resp = self
            .client
            .get(&url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "amap_api_error",
                    redact_text(&e.to_string(), &[&self.api_key]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "amap_api_error",
                format!("Amap returned HTTP {}", resp.status().as_u16()),
            ));
        }
        let val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("amap_api_error", e.to_string()))?;
        if val.get("status").and_then(Value::as_str) != Some("1") {
            let info = val
                .get("info")
                .and_then(Value::as_str)
                .unwrap_or("Unknown Amap error");
            let infocode = val.get("infocode").and_then(Value::as_str).unwrap_or("");
            return Err(CoreError::unavailable(
                "amap_api_error",
                format!(
                    "Amap rejected the request: {info}{}",
                    if infocode.is_empty() {
                        String::new()
                    } else {
                        format!(" ({infocode})")
                    }
                ),
            ));
        }
        Ok(val)
    }

    fn place_from_poi(raw: &Value) -> Option<(Value, (f64, f64), Option<String>)> {
        let id = clean_str(raw.get("id"), 200)?;
        let name = clean_str(raw.get("name"), 2000)?;
        let (g_lat, g_lng) = parse_amap_coord(
            raw.get("location")
                .or_else(|| raw.get("center"))
                .or(Some(raw)),
        )?;
        let (w_lat, w_lng) = gcj02_to_wgs84(g_lat, g_lng);
        let address = clean_str(
            raw.get("address")
                .or_else(|| raw.get("adname"))
                .or_else(|| raw.get("business_area")),
            2000,
        );
        let category = clean_str(raw.get("type").or_else(|| raw.get("typecode")), 2000);
        let website_url = https_url(
            raw.get("website")
                .or_else(|| raw.get("business").and_then(|b| b.get("website"))),
        );
        let hours = clean_str(
            raw.get("business")
                .and_then(|b| b.get("opentime_today"))
                .or_else(|| raw.get("business").and_then(|b| b.get("opentime")))
                .or_else(|| raw.get("business").and_then(|b| b.get("opening_hours"))),
            500,
        );
        let source_url = format!(
            "https://uri.amap.com/marker?position={:.6},{:.6}&name={}&coordinate=gaode&callnative=0",
            g_lng,
            g_lat,
            utf8_percent_encode(&name, NON_ALPHANUMERIC)
        );
        let mut place = json!({
            "id": format!("amap:{id}"),
            "name": name,
            "latitude": w_lat,
            "longitude": w_lng,
            "provider": "Amap",
            "sourceUrl": source_url,
            "attribution": AMAP_ATTRIBUTION,
        });
        if let Some(a) = address {
            place["address"] = json!(a);
        }
        if let Some(c) = category {
            place["category"] = json!(c);
        }
        if let Some(w) = website_url {
            place["websiteUrl"] = json!(w);
        }
        if let Some(h) = hours {
            place["hours"] = json!(h);
        }
        let phone = clean_str(
            raw.get("tel")
                .or_else(|| raw.get("business").and_then(|b| b.get("tel"))),
            100,
        );
        Some((place, (w_lat, w_lng), phone))
    }

    /// Legacy v3 text search helper preserving backward compatibility for direct Rust callers.
    pub async fn search_places(&self, keywords: &str) -> Result<Value, CoreError> {
        let url = format!(
            "{}/v3/place/text?keywords={}&key={}",
            self.api_base,
            utf8_percent_encode(keywords, NON_ALPHANUMERIC),
            utf8_percent_encode(&self.api_key, NON_ALPHANUMERIC)
        );
        let resp = self.client.get(&url).send().await.map_err(|e| {
            CoreError::unavailable(
                "amap_api_error",
                redact_text(&e.to_string(), &[&self.api_key]),
            )
        })?;
        let mut val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("amap_api_error", e.to_string()))?;
        if let Some(pois) = val.get_mut("pois").and_then(Value::as_array_mut) {
            for poi in pois {
                if let Some((lat, lng)) = parse_amap_coord(poi.get("location")) {
                    let (w_lat, w_lng) = gcj02_to_wgs84(lat, lng);
                    poi["wgs84Location"] = json!({ "lat": w_lat, "lng": w_lng });
                }
            }
        }
        Ok(val)
    }

    pub async fn dispatch_tool(&self, tool_name: &str, args: &Value) -> Result<Value, CoreError> {
        match tool_name {
            "SearchPlaces" => {
                let query = args
                    .get("query")
                    .or_else(|| args.get("keywords"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.chars().count() >= 2)
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "query (min 2 chars) is required")
                    })?;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(5)
                    .clamp(1, 20) as usize;
                let mut params = vec![
                    ("keywords", query.to_owned()),
                    ("offset", limit.to_string()),
                    ("page", "1".to_owned()),
                    ("extensions", "all".to_owned()),
                ];
                if let (Some(lat), Some(lng)) = (
                    finite_num(args.get("latitude"), 90.0),
                    finite_num(args.get("longitude"), 180.0),
                ) {
                    let (g_lat, g_lng) = wgs84_to_gcj02(lat, lng);
                    params.push(("location", format!("{g_lng:.6},{g_lat:.6}")));
                }
                if let Some(region) = clean_str(args.get("region"), 40) {
                    params.push(("region", region));
                }
                let body = self.request_v5("/v5/place/text", &params).await?;
                let places: Vec<Value> = body
                    .get("pois")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .take(limit)
                    .filter_map(|row| {
                        let (place, _, phone) = Self::place_from_poi(row)?;
                        let mut entry = json!({ "place": place });
                        if let Some(p) = phone {
                            entry["phone"] = json!(p);
                        }
                        Some(entry)
                    })
                    .collect();
                Ok(json!({
                    "places": places,
                    "provider": "Amap",
                    "attribution": AMAP_ATTRIBUTION,
                    "fetchedAt": Utc::now().to_rfc3339(),
                    "instruction": "Check the city and address before choosing a result. For nearby searches around a named landmark, use the POI coordinates from this result rather than a separate geocoder result.",
                }))
            }
            "SearchNearbyPlaces" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.chars().count() >= 2)
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "query (min 2 chars) is required")
                    })?;
                let lat = finite_num(args.get("latitude"), 90.0).ok_or_else(|| {
                    CoreError::validation("invalid_args", "valid latitude is required")
                })?;
                let lng = finite_num(args.get("longitude"), 180.0).ok_or_else(|| {
                    CoreError::validation("invalid_args", "valid longitude is required")
                })?;
                let radius = args
                    .get("radiusMeters")
                    .and_then(Value::as_u64)
                    .unwrap_or(1_500)
                    .clamp(1, 50_000);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(10)
                    .clamp(1, 20) as usize;
                let (g_lat, g_lng) = wgs84_to_gcj02(lat, lng);
                let mut params = vec![
                    ("keywords", query.to_owned()),
                    ("location", format!("{g_lng:.6},{g_lat:.6}")),
                    ("radius", radius.to_string()),
                    ("sortrule", "distance".to_owned()),
                    ("offset", limit.clamp(10, 25).to_string()),
                    ("page", "1".to_owned()),
                    ("extensions", "all".to_owned()),
                ];
                if let Some(region) = clean_str(args.get("region"), 40) {
                    params.push(("region", region));
                }
                let body = self.request_v5("/v5/place/around", &params).await?;
                let mut results: Vec<(u64, Value)> = body
                    .get("pois")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|row| {
                        let (place, (w_lat, w_lng), phone) = Self::place_from_poi(row)?;
                        let dist = finite_num(row.get("distance"), 10_000_000.0)
                            .unwrap_or_else(|| {
                                haversine_meters(EARTH_RADIUS_AMAP, lat, lng, w_lat, w_lng)
                            })
                            .round() as u64;
                        if dist > radius {
                            return None;
                        }
                        let mut entry = json!({
                            "place": place,
                            "distanceMeters": dist,
                        });
                        if let Some(p) = phone {
                            entry["phone"] = json!(p);
                        }
                        Some((dist, entry))
                    })
                    .collect();
                results.sort_by_key(|(d, _)| *d);
                let items: Vec<Value> = results.into_iter().take(limit).map(|(_, v)| v).collect();
                Ok(json!({
                    "results": items,
                    "provider": "Amap",
                    "attribution": AMAP_ATTRIBUTION,
                    "fetchedAt": Utc::now().to_rfc3339(),
                    "instruction": "Results are sorted by distance when Amap provides a distance.",
                }))
            }
            "RoutePlaces" => {
                let (stops, mode) = parse_route_stops(args)?;
                let endpoint = match mode.as_str() {
                    "walking" => "/v5/direction/walking",
                    "driving" => "/v5/direction/driving",
                    "cycling" => "/v5/direction/bicycling",
                    _ => unreachable!(),
                };
                let mut all_coords: Vec<[f64; 2]> = Vec::new();
                let mut legs_out: Vec<Value> = Vec::new();
                let mut total_dist = 0.0_f64;
                let mut total_dur = 0.0_f64;

                for idx in 0..stops.len() - 1 {
                    let from = &stops[idx];
                    let to = &stops[idx + 1];
                    let (fg_lat, fg_lng) = wgs84_to_gcj02(from.lat, from.lng);
                    let (tg_lat, tg_lng) = wgs84_to_gcj02(to.lat, to.lng);
                    let mut params = vec![
                        ("origin", format!("{fg_lng:.6},{fg_lat:.6}")),
                        ("destination", format!("{tg_lng:.6},{tg_lat:.6}")),
                        ("show_fields", "cost,polyline".to_owned()),
                    ];
                    if mode == "walking" {
                        params.push(("isindoor", "0".to_owned()));
                    }
                    let body = self.request_v5(endpoint, &params).await?;
                    let path = body
                        .get("route")
                        .and_then(|r| r.get("paths").or_else(|| r.get("path")))
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .or_else(|| {
                            body.get("paths")
                                .and_then(Value::as_array)
                                .and_then(|a| a.first())
                        })
                        .ok_or_else(|| {
                            CoreError::unavailable(
                                "amap_route_failed",
                                "Amap could not resolve this route leg",
                            )
                        })?;
                    let steps = path
                        .get("steps")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut leg_pts: Vec<[f64; 2]> = Vec::new();
                    let mut instructions: Vec<String> = Vec::new();
                    for step in &steps {
                        if let Some(poly) = step.get("polyline").and_then(Value::as_str) {
                            for pair in poly.split(';') {
                                if let Some((g_lat, g_lng)) =
                                    parse_amap_coord(Some(&Value::String(pair.to_owned())))
                                {
                                    let (w_lat, w_lng) = gcj02_to_wgs84(g_lat, g_lng);
                                    leg_pts.push([w_lng, w_lat]);
                                }
                            }
                        }
                        if instructions.len() < 200
                            && let Some(instr) = clean_str(
                                step.get("instruction").or_else(|| step.get("road")),
                                2000,
                            )
                        {
                            instructions.push(instr);
                        }
                    }
                    if leg_pts.len() < 2 {
                        return Err(CoreError::unavailable(
                            "amap_route_failed",
                            "Amap returned a route without usable geometry",
                        ));
                    }
                    let leg_dist = finite_num(path.get("distance"), 1_000_000_000.0).unwrap_or(0.0);
                    let leg_dur = finite_num(
                        path.get("duration")
                            .or_else(|| path.get("cost").and_then(|c| c.get("duration"))),
                        10_000_000.0,
                    )
                    .unwrap_or(0.0);
                    total_dist += leg_dist;
                    total_dur += leg_dur;
                    if idx == 0 {
                        all_coords.extend(leg_pts);
                    } else {
                        all_coords.extend(leg_pts.into_iter().skip(1));
                    }
                    legs_out.push(json!({
                        "fromPlaceId": from.id,
                        "toPlaceId": to.id,
                        "distanceMeters": leg_dist,
                        "durationSeconds": leg_dur,
                        "instructions": instructions,
                    }));
                }
                all_coords.truncate(20_000);
                let rid = format!("route:{}", &Uuid::new_v4().simple().to_string()[..13]);
                Ok(json!({
                    "route": {
                        "id": rid,
                        "mode": mode,
                        "geometry": {
                            "type": "LineString",
                            "coordinates": all_coords,
                        },
                        "distanceMeters": total_dist,
                        "durationSeconds": total_dur,
                        "legs": legs_out,
                        "provider": "Amap",
                        "attribution": AMAP_ATTRIBUTION,
                    }
                }))
            }
            _ => Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("Amap connector tool '{tool_name}' is not supported"),
            )),
        }
    }
}

// =============================================================================
// OpenStreetMap Client (Photon + Nominatim + Valhalla)
// =============================================================================

#[derive(Debug, Clone)]
pub struct OsmClient {
    geocoder_url: String,
    nearby_url: String,
    router_url: String,
    nominatim_base: String,
    pace_nominatim: bool,
    client: reqwest::Client,
}

impl OsmClient {
    pub fn new(nominatim_base: impl Into<String>) -> Result<Self, CoreError> {
        let base = nominatim_base.into().trim_end_matches('/').to_owned();
        Self::with_endpoints(None, Some(format!("{base}/search")), None, Some(base))
    }

    pub fn with_endpoints(
        geocoder_url: Option<String>,
        nearby_url: Option<String>,
        router_url: Option<String>,
        nominatim_base: Option<String>,
    ) -> Result<Self, CoreError> {
        let geo = geocoder_url
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://photon.komoot.io/api/".to_owned());
        let nearby = nearby_url
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://nominatim.openstreetmap.org/search".to_owned());
        let router = router_url
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://valhalla1.openstreetmap.de/route".to_owned());
        for raw in [&geo, &nearby, &router] {
            let u = Url::parse(raw).map_err(|_| {
                CoreError::validation("invalid_osm_url", "Invalid OpenStreetMap service URL")
            })?;
            if !matches!(u.scheme(), "http" | "https")
                || !u.username().is_empty()
                || u.password().is_some()
            {
                return Err(CoreError::validation(
                    "invalid_osm_url",
                    "Invalid OpenStreetMap service URL",
                ));
            }
        }
        let pace =
            !nearby.starts_with("http://127.0.0.1") && !nearby.starts_with("http://localhost");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(OSM_USER_AGENT)
            .build()
            .map_err(|e| CoreError::unavailable("osm_client_init", e.to_string()))?;
        Ok(Self {
            geocoder_url: geo,
            nearby_url: nearby,
            router_url: router,
            nominatim_base: nominatim_base
                .unwrap_or_else(|| "https://nominatim.openstreetmap.org".to_owned())
                .trim_end_matches('/')
                .to_owned(),
            pace_nominatim: pace,
            client,
        })
    }

    /// Legacy Nominatim search helper preserving backward compatibility.
    pub async fn search_places(&self, query: &str) -> Result<Value, CoreError> {
        let url = format!(
            "{}/search?format=json&q={}",
            self.nominatim_base,
            utf8_percent_encode(query, NON_ALPHANUMERIC)
        );
        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("osm_api_error", e.to_string()))?;
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("osm_api_error", e.to_string()))
    }

    async fn fetch_json(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&Value>,
        service: &str,
    ) -> Result<Value, CoreError> {
        let mut req = self
            .client
            .request(method, url)
            .header("Accept", "application/json");
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "osm_api_error",
                format!("{service} could not be reached: {e}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "osm_api_error",
                format!("{service} returned HTTP {}", resp.status().as_u16()),
            ));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| CoreError::unavailable("osm_api_error", e.to_string()))?;
        if text.len() > 4_000_000 {
            return Err(CoreError::unavailable(
                "osm_api_error",
                format!("{service} response is too large"),
            ));
        }
        serde_json::from_str(&text)
            .map_err(|e| CoreError::unavailable("osm_api_error", e.to_string()))
    }

    async fn acquire_nominatim_slot(&self) {
        if !self.pace_nominatim {
            return;
        }
        let mut guard = NOMINATIM_GATE.lock().await;
        if let Some(prev) = *guard {
            let elapsed = prev.elapsed();
            if elapsed < Duration::from_millis(1_100) {
                tokio::time::sleep(Duration::from_millis(1_100) - elapsed).await;
            }
        }
        *guard = Some(tokio::time::Instant::now());
    }

    pub async fn dispatch_tool(&self, tool_name: &str, args: &Value) -> Result<Value, CoreError> {
        match tool_name {
            "SearchPlaces" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.chars().count() >= 2)
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "query (min 2 chars) is required")
                    })?;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(5)
                    .clamp(1, 10) as usize;
                let mut url = Url::parse(&self.geocoder_url)
                    .map_err(|e| CoreError::validation("invalid_osm_url", e.to_string()))?;
                {
                    let mut qp = url.query_pairs_mut();
                    qp.append_pair("q", query);
                    qp.append_pair("limit", &limit.to_string());
                    if let (Some(lat), Some(lng)) = (
                        finite_num(args.get("latitude"), 90.0),
                        finite_num(args.get("longitude"), 180.0),
                    ) {
                        qp.append_pair("lat", &lat.to_string());
                        qp.append_pair("lon", &lng.to_string());
                    }
                }
                let result = self
                    .fetch_json(reqwest::Method::GET, url.as_str(), None, "Photon")
                    .await?;
                let features = result
                    .get("features")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut places = Vec::new();
                for feat in features.into_iter().take(limit) {
                    if feat
                        .get("geometry")
                        .and_then(|g| g.get("type"))
                        .and_then(Value::as_str)
                        != Some("Point")
                    {
                        continue;
                    }
                    let coords = feat
                        .get("geometry")
                        .and_then(|g| g.get("coordinates"))
                        .and_then(Value::as_array);
                    let (Some(lng), Some(lat)) = (
                        coords.and_then(|c| finite_num(c.first(), 180.0)),
                        coords.and_then(|c| finite_num(c.get(1), 90.0)),
                    ) else {
                        continue;
                    };
                    let props = feat.get("properties").and_then(Value::as_object);
                    let Some(p) = props else { continue };
                    let Some(kind) = p.get("osm_type").and_then(Value::as_str).and_then(osm_kind)
                    else {
                        continue;
                    };
                    let Some(osm_id) = p.get("osm_id").and_then(|v| {
                        v.as_i64()
                            .map(|n| n.to_string())
                            .or_else(|| v.as_str().map(str::to_owned))
                    }) else {
                        continue;
                    };
                    let street = match (
                        p.get("housenumber").and_then(Value::as_str),
                        p.get("street").and_then(Value::as_str),
                    ) {
                        (Some(h), Some(s)) if !h.trim().is_empty() && !s.trim().is_empty() => {
                            Some(format!("{} {}", h.trim(), s.trim()))
                        }
                        (_, Some(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                        _ => None,
                    };
                    let addr_parts: Vec<String> = [
                        street,
                        p.get("city")
                            .or_else(|| p.get("town"))
                            .or_else(|| p.get("village"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        p.get("state")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        p.get("postcode")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        p.get("country")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    let address = addr_parts.join(", ");
                    let name = clean_str(p.get("name"), 2000)
                        .or_else(|| clean_str(p.get("street"), 2000))
                        .or_else(|| (!address.is_empty()).then_some(address.clone()));
                    let Some(name) = name else { continue };
                    let cat_raw = if p.get("osm_value").and_then(Value::as_str) == Some("yes") {
                        p.get("osm_key")
                    } else {
                        p.get("osm_value")
                    };
                    let category = osm_label(cat_raw);
                    let mut entry = json!({
                        "id": format!("osm:{kind}:{osm_id}"),
                        "name": name,
                        "latitude": lat,
                        "longitude": lng,
                        "provider": "OpenStreetMap",
                        "sourceUrl": format!("https://www.openstreetmap.org/{kind}/{osm_id}"),
                        "attribution": OSM_ATTRIBUTION,
                    });
                    if !address.is_empty() {
                        entry["address"] = json!(address);
                    }
                    if let Some(cat) = category {
                        entry["category"] = json!(cat);
                    }
                    places.push(entry);
                }
                Ok(json!({
                    "places": places,
                    "provider": "Photon / OpenStreetMap",
                    "attribution": OSM_ATTRIBUTION,
                    "fetchedAt": Utc::now().to_rfc3339(),
                    "instruction": "Check the name, city and address before using a result. To find places of a kind near one of these, pass its coordinates to SearchNearbyPlaces.",
                }))
            }
            "SearchNearbyPlaces" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.chars().count() >= 2)
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "query (min 2 chars) is required")
                    })?;
                let lat = finite_num(args.get("latitude"), 90.0).ok_or_else(|| {
                    CoreError::validation("invalid_args", "valid latitude is required")
                })?;
                let lng = finite_num(args.get("longitude"), 180.0).ok_or_else(|| {
                    CoreError::validation("invalid_args", "valid longitude is required")
                })?;
                let radius = args
                    .get("radiusMeters")
                    .and_then(Value::as_u64)
                    .unwrap_or(1_500)
                    .clamp(100, 20_000);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(10)
                    .clamp(1, 20) as usize;
                let open_now = args
                    .get("openNow")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let tz = clean_str(args.get("timeZone"), 64);
                let now_utc = Utc::now();
                let tz_offset: Option<FixedOffset> = match tz.as_deref() {
                    Some(zone) => Some(resolve_iana_offset_at(zone, now_utc).ok_or_else(|| {
                        CoreError::validation("invalid_args", format!("Unknown timeZone: {zone}"))
                    })?),
                    None => None,
                };
                if open_now && tz_offset.is_none() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "openNow needs timeZone, the area's IANA time zone",
                    ));
                }

                let dlat = (radius as f64) / 111_320.0;
                let dlng = (radius as f64) / (111_320.0 * lat.to_radians().cos().max(0.01));
                let viewbox = format!(
                    "{:.6},{:.6},{:.6},{:.6}",
                    (lng - dlng).max(-180.0),
                    (lat + dlat).min(90.0),
                    (lng + dlng).min(180.0),
                    (lat - dlat).max(-90.0),
                );
                let mut url = Url::parse(&self.nearby_url)
                    .map_err(|e| CoreError::validation("invalid_osm_url", e.to_string()))?;
                {
                    let mut qp = url.query_pairs_mut();
                    qp.append_pair("q", query);
                    qp.append_pair("format", "jsonv2");
                    qp.append_pair("extratags", "1");
                    qp.append_pair("addressdetails", "1");
                    qp.append_pair("limit", "40");
                    qp.append_pair("bounded", "1");
                    qp.append_pair("viewbox", &viewbox);
                }

                self.acquire_nominatim_slot().await;
                let rows = self
                    .fetch_json(reqwest::Method::GET, url.as_str(), None, "Nominatim")
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default();

                let mut seen = BTreeSet::new();
                let mut results: Vec<(u64, Value)> = Vec::new();
                for row in rows {
                    let Some(kind) = row
                        .get("osm_type")
                        .and_then(Value::as_str)
                        .and_then(osm_kind)
                    else {
                        continue;
                    };
                    let Some(osm_id) = row.get("osm_id").and_then(|v| {
                        v.as_i64()
                            .map(|n| n.to_string())
                            .or_else(|| v.as_str().map(str::to_owned))
                    }) else {
                        continue;
                    };
                    let (Some(rlat), Some(rlng)) = (
                        finite_num(row.get("lat"), 90.0),
                        finite_num(row.get("lon"), 180.0),
                    ) else {
                        continue;
                    };
                    let id = format!("osm:{kind}:{osm_id}");
                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    let dist =
                        haversine_meters(EARTH_RADIUS_OSM, lat, lng, rlat, rlng).round() as u64;
                    if dist > radius {
                        continue;
                    }
                    let tags = row
                        .get("extratags")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let addr = row
                        .get("address")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let street = addr.get("road").and_then(Value::as_str).map(|road| {
                        match addr.get("house_number").and_then(Value::as_str) {
                            Some(hn) if !hn.trim().is_empty() => format!("{} {road}", hn.trim()),
                            _ => road.to_owned(),
                        }
                    });
                    let line_parts: Vec<String> = [
                        street,
                        addr.get("city")
                            .or_else(|| addr.get("town"))
                            .or_else(|| addr.get("village"))
                            .or_else(|| addr.get("suburb"))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        addr.get("state").and_then(Value::as_str).map(str::to_owned),
                        addr.get("postcode")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .collect();
                    let line = line_parts.join(", ");
                    let name = clean_str(row.get("name"), 2000)
                        .or_else(|| clean_str(tags.get("brand"), 2000))
                        .or_else(|| (!line.is_empty()).then_some(line.clone()));
                    let Some(name) = name else { continue };
                    let cuisine = clean_str(tags.get("cuisine"), 200).map(|c| {
                        c.split(';')
                            .map(|p| p.trim().replace('_', " "))
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(", ")
                    });
                    let place_type = osm_label(row.get("type"));
                    let category = match (cuisine, place_type) {
                        (Some(c), Some(t)) => Some(format!("{c} {t}")),
                        (None, Some(t)) => Some(t),
                        (Some(c), None) => Some(c),
                        (None, None) => None,
                    };
                    let raw_hours = clean_str(tags.get("opening_hours"), 500);
                    let parsed_week = raw_hours.as_deref().and_then(parse_opening_hours);
                    let (computed_open, display_hours) = match (parsed_week.as_ref(), tz_offset) {
                        (Some(week), Some(off)) => (
                            Some(is_open_at(week, now_utc, off)),
                            Some(todays_hours(week, now_utc, off)),
                        ),
                        _ => (None, raw_hours.clone()),
                    };
                    if open_now && computed_open != Some(true) {
                        continue;
                    }
                    let website =
                        https_url(tags.get("website").or_else(|| tags.get("contact:website")));
                    let phone =
                        clean_str(tags.get("phone").or_else(|| tags.get("contact:phone")), 100);
                    let mut place = json!({
                        "id": id,
                        "name": name,
                        "latitude": rlat,
                        "longitude": rlng,
                        "provider": "OpenStreetMap",
                        "sourceUrl": format!("https://www.openstreetmap.org/{kind}/{osm_id}"),
                        "attribution": OSM_ATTRIBUTION,
                    });
                    if !line.is_empty() {
                        place["address"] = json!(line);
                    }
                    if let Some(cat) = category {
                        place["category"] = json!(cat);
                    }
                    if let Some(w) = website {
                        place["websiteUrl"] = json!(w);
                    }
                    if let Some(ref h) = display_hours {
                        place["hours"] = json!(h);
                    }
                    if let Some(op) = computed_open {
                        place["isOpen"] = json!(op);
                    }
                    let mut entry = Map::new();
                    entry.insert("place".to_owned(), place);
                    entry.insert("distanceMeters".to_owned(), json!(dist));
                    if let Some(p) = phone {
                        entry.insert("phone".to_owned(), json!(p));
                    }
                    if let Some(h) = raw_hours {
                        entry.insert("openingHours".to_owned(), json!(h));
                    }
                    if let Some(op) = computed_open {
                        entry.insert("openNow".to_owned(), json!(op));
                    }
                    results.push((dist, Value::Object(entry)));
                }
                results.sort_by_key(|(d, _)| *d);
                let items: Vec<Value> = results.into_iter().take(limit).map(|(_, v)| v).collect();
                Ok(json!({
                    "results": items,
                    "provider": "Nominatim / OpenStreetMap",
                    "attribution": OSM_ATTRIBUTION,
                    "fetchedAt": Utc::now().to_rfc3339(),
                    "instruction": "Sorted by straight-line distance. OpenStreetMap has no ratings, reviews or photos.",
                }))
            }
            "RoutePlaces" => {
                let (stops, mode) = parse_route_stops(args)?;
                let costing = match mode.as_str() {
                    "walking" => "pedestrian",
                    "cycling" => "bicycle",
                    "driving" => "auto",
                    _ => unreachable!(),
                };
                let locations: Vec<Value> = stops
                    .iter()
                    .map(|s| json!({ "lat": s.lat, "lon": s.lng, "type": "break" }))
                    .collect();
                let res = self
                    .fetch_json(
                        reqwest::Method::POST,
                        &self.router_url,
                        Some(&json!({
                            "locations": locations,
                            "costing": costing,
                            "format": "osrm",
                            "shape_format": "geojson",
                            "units": "kilometers",
                        })),
                        "Valhalla",
                    )
                    .await?;
                let candidate = res
                    .get("routes")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .ok_or_else(|| {
                        CoreError::unavailable(
                            "osm_route_failed",
                            "The routing service could not resolve every stop",
                        )
                    })?;
                let geom = candidate.get("geometry");
                let coords_raw = geom
                    .and_then(|g| g.get("coordinates"))
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        CoreError::unavailable(
                            "osm_route_failed",
                            "The routing service returned invalid geometry",
                        )
                    })?;
                let raw_legs = candidate
                    .get("legs")
                    .and_then(Value::as_array)
                    .filter(|l| l.len() == stops.len() - 1)
                    .ok_or_else(|| {
                        CoreError::unavailable(
                            "osm_route_failed",
                            "The routing service could not resolve every stop",
                        )
                    })?;
                let mut coords: Vec<[f64; 2]> = Vec::with_capacity(coords_raw.len().min(20_000));
                for pt in coords_raw.iter().take(20_000) {
                    let Some(pair) = pt.as_array() else {
                        return Err(CoreError::unavailable(
                            "osm_route_failed",
                            "Invalid coordinate in Valhalla route",
                        ));
                    };
                    let (Some(lon), Some(lat)) = (
                        finite_num(pair.first(), 180.0),
                        finite_num(pair.get(1), 90.0),
                    ) else {
                        return Err(CoreError::unavailable(
                            "osm_route_failed",
                            "Invalid coordinate in Valhalla route",
                        ));
                    };
                    coords.push([lon, lat]);
                }
                if coords.len() < 2 {
                    return Err(CoreError::unavailable(
                        "osm_route_failed",
                        "The routing service returned fewer than 2 coordinates",
                    ));
                }
                let legs: Vec<Value> = raw_legs
                    .iter()
                    .enumerate()
                    .map(|(idx, leg)| {
                        let instructions: Vec<String> = leg
                            .get("steps")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|step| {
                                clean_str(
                                    step.get("maneuver").and_then(|m| m.get("instruction")),
                                    2000,
                                )
                            })
                            .take(200)
                            .collect();
                        json!({
                            "fromPlaceId": stops[idx].id,
                            "toPlaceId": stops[idx + 1].id,
                            "distanceMeters": leg.get("distance").and_then(Value::as_f64).unwrap_or(0.0).max(0.0),
                            "durationSeconds": leg.get("duration").and_then(Value::as_f64).unwrap_or(0.0).max(0.0),
                            "instructions": instructions,
                        })
                    })
                    .collect();
                let rid = format!("route:{}", &Uuid::new_v4().simple().to_string()[..13]);
                Ok(json!({
                    "route": {
                        "id": rid,
                        "mode": mode,
                        "geometry": {
                            "type": "LineString",
                            "coordinates": coords,
                        },
                        "distanceMeters": candidate.get("distance").and_then(Value::as_f64).unwrap_or(0.0).max(0.0),
                        "durationSeconds": candidate.get("duration").and_then(Value::as_f64).unwrap_or(0.0).max(0.0),
                        "legs": legs,
                        "provider": "Valhalla / OpenStreetMap",
                        "attribution": OSM_ATTRIBUTION,
                    }
                }))
            }
            _ => Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("OpenStreetMap connector tool '{tool_name}' is not supported"),
            )),
        }
    }
}

fn osm_kind(raw: &str) -> Option<&'static str> {
    match raw {
        "N" | "node" => Some("node"),
        "W" | "way" => Some("way"),
        "R" | "relation" => Some("relation"),
        _ => None,
    }
}

fn osm_label(val: Option<&Value>) -> Option<String> {
    let s = clean_str(val, 200)?;
    if s == "yes" {
        None
    } else {
        Some(s.replace('_', " "))
    }
}

/// Per weekday (`Mo = 0 .. Su = 6`): open spans in minutes since midnight; an end > 1440 runs overnight.
pub type OpeningWeek = [Vec<(u16, u16)>; 7];

fn day_index(tok: &str) -> Option<usize> {
    match tok {
        "Mo" => Some(0),
        "Tu" => Some(1),
        "We" => Some(2),
        "Th" => Some(3),
        "Fr" => Some(4),
        "Sa" => Some(5),
        "Su" => Some(6),
        _ => None,
    }
}

fn is_day_or_ph_prefix(s: &str) -> bool {
    const TOKENS: [&str; 8] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su", "PH"];
    TOKENS.iter().any(|t| {
        s.strip_prefix(t)
            .is_some_and(|rest| rest.is_empty() || !rest.as_bytes()[0].is_ascii_alphanumeric())
    })
}

/// Split a single `;`-delimited rule on commas that separate rules (e.g. `Mo-Fr 09:00-17:00, Sa 10:00-14:00`),
/// while preserving commas inside day lists (`Sa,Su`) and time lists (`09:00-12:00, 14:00-18:00`).
fn split_comma_rules(rule: &str) -> Vec<&str> {
    let bytes = rule.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b',' {
            // Check preceding non-space char is an ASCII digit
            let prev_digit = rule[start..i]
                .trim_end()
                .as_bytes()
                .last()
                .is_some_and(|b| b.is_ascii_digit());
            let after = rule[i + 1..].trim_start();
            if prev_digit && is_day_or_ph_prefix(after) {
                parts.push(rule[start..i].trim());
                start = i + 1;
            }
        }
        i += 1;
    }
    parts.push(rule[start..].trim());
    parts
}

fn parse_hm(s: &str) -> Option<u16> {
    let (h_str, m_str) = s.trim().split_once(':')?;
    if h_str.is_empty() || h_str.len() > 2 || m_str.len() != 2 {
        return None;
    }
    if !h_str.bytes().all(|b| b.is_ascii_digit()) || !m_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: u16 = h_str.parse().ok()?;
    let m: u16 = m_str.parse().ok()?;
    if m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

/// Parse the common subset of OSM `opening_hours`
/// (e.g. `"Mo-Fr 11:00-22:00; Sa,Su 12:00-02:00; PH off"`, `"24/7"`).
/// Anything else (months, weeks, sunrise, comments) returns `None`, so open-now is never guessed.
pub fn parse_opening_hours(value: &str) -> Option<OpeningWeek> {
    let text = value.trim();
    if text == "24/7" {
        return Some(std::array::from_fn(|_| vec![(0, 1440)]));
    }
    let mut week: OpeningWeek = std::array::from_fn(|_| Vec::new());
    let mut saw_rule = false;

    for semi in text.split(';') {
        for raw in split_comma_rules(semi) {
            let rule = raw.trim();
            if rule.is_empty() {
                continue;
            }
            saw_rule = true;

            // Consume leading day/PH selector tokens (`Mo-Fr,Sa`, `PH`, etc.)
            let mut rest = rule;
            let mut selector_tokens: Vec<&str> = Vec::new();
            loop {
                let trimmed = rest.trim_start();
                if !is_day_or_ph_prefix(trimmed) {
                    rest = trimmed;
                    break;
                }
                let mut end = 2usize;
                // Optional `- <Day>` range
                let after_first = trimmed[end..].trim_start();
                if let Some(after_dash) = after_first.strip_prefix('-') {
                    let after_dash_ws = after_dash.trim_start();
                    if after_dash_ws.len() >= 2 && day_index(&after_dash_ws[..2]).is_some() {
                        let consumed = trimmed.len() - after_dash_ws.len() + 2;
                        end = consumed;
                    } else {
                        return None;
                    }
                }
                selector_tokens.push(trimmed[..end].trim());
                let after_tok = trimmed[end..].trim_start();
                if let Some(after_comma) = after_tok.strip_prefix(',') {
                    rest = after_comma;
                } else {
                    rest = after_tok;
                    break;
                }
            }

            let times = rest.trim();
            if selector_tokens.is_empty() {
                selector_tokens.push("Mo-Su");
            }
            // Public holidays can't be known here; skip holiday-only rules rather than misapply them.
            if selector_tokens.iter().all(|p| *p == "PH") {
                continue;
            }

            let mut days = BTreeSet::new();
            for part in &selector_tokens {
                if *part == "PH" {
                    continue;
                }
                if let Some((from, to)) = part.split_once('-') {
                    let start = day_index(from.trim())?;
                    let end = day_index(to.trim())?;
                    let mut d = start;
                    loop {
                        days.insert(d);
                        if d == end {
                            break;
                        }
                        d = (d + 1) % 7;
                    }
                } else {
                    days.insert(day_index(part.trim())?);
                }
            }

            let mut spans: Vec<(u16, u16)> = Vec::new();
            if !times.eq_ignore_ascii_case("off") && !times.eq_ignore_ascii_case("closed") {
                if times.is_empty() {
                    return None;
                }
                for span in times.split(',') {
                    let (open_s, close_s) = span.trim().split_once('-')?;
                    let open = parse_hm(open_s)?;
                    let mut close = parse_hm(close_s)?;
                    if open > 1440 || close > 2880 {
                        return None;
                    }
                    if close <= open {
                        close = close.checked_add(1440)?;
                    }
                    spans.push((open, close));
                }
            }

            // A later rule replaces earlier ones for the days it names.
            for d in days {
                week[d] = spans.clone();
            }
        }
    }

    saw_rule.then_some(week)
}

/// Whether a parsed week schedule is open at `now` in `offset`, including overnight spans.
pub fn is_open_at(week: &OpeningWeek, now: DateTime<Utc>, offset: FixedOffset) -> bool {
    let local = now.with_timezone(&offset);
    let day = local.weekday().num_days_from_monday() as usize;
    let minute = (local.hour() * 60 + local.minute()) as u16;
    if week[day]
        .iter()
        .any(|&(open, close)| minute >= open && minute < close)
    {
        return true;
    }
    week[(day + 6) % 7]
        .iter()
        .any(|&(_, close)| close > 1440 && minute < close - 1440)
}

/// Format today's hours for a place in `offset`: `"Today 11:00–22:30"`, `"Open 24 hours today"`, `"Closed today"`.
pub fn todays_hours(week: &OpeningWeek, now: DateTime<Utc>, offset: FixedOffset) -> String {
    let local = now.with_timezone(&offset);
    let day = local.weekday().num_days_from_monday() as usize;
    let spans = &week[day];
    if spans.is_empty() {
        return "Closed today".to_owned();
    }
    if spans.len() == 1 && spans[0].0 == 0 && spans[0].1 >= 1440 {
        return "Open 24 hours today".to_owned();
    }
    let fmt_time = |m: u16| format!("{:02}:{:02}", (m / 60) % 24, m % 60);
    let rendered = spans
        .iter()
        .map(|&(open, close)| format!("{}–{}", fmt_time(open), fmt_time(close)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("Today {rendered}")
}

/// Validate an IANA time zone name (e.g. `America/New_York`, `Asia/Shanghai`, `UTC`) and resolve
/// its UTC offset at `now` using the host's TZif zoneinfo database (zero extra crates).
pub fn resolve_iana_offset_at(zone: &str, now: DateTime<Utc>) -> Option<FixedOffset> {
    let tz = zone.trim();
    if tz.is_empty() || tz.len() > 64 {
        return None;
    }
    if matches!(tz, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Z") {
        return FixedOffset::east_opt(0);
    }
    if !tz
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b'.'))
    {
        return None;
    }
    let rel = Path::new(tz);
    if rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(tzdir) = std::env::var("TZDIR")
        && !tzdir.trim().is_empty()
    {
        roots.push(PathBuf::from(tzdir));
    }
    roots.push(PathBuf::from("/usr/share/zoneinfo"));
    roots.push(PathBuf::from("/var/db/timezone/zoneinfo"));

    for root in roots {
        let candidate = root.join(rel);
        if candidate.is_file()
            && let Ok(bytes) = std::fs::read(&candidate)
            && let Some(utoff) = parse_tzif_offset_at(&bytes, now.timestamp())
        {
            return FixedOffset::east_opt(utoff);
        }
    }
    None
}

fn parse_tzif_offset_at(data: &[u8], unix_ts: i64) -> Option<i32> {
    if data.len() < 44 || &data[0..4] != b"TZif" {
        return None;
    }
    let version = data[4];
    let read_u32 = |buf: &[u8], off: usize| -> Option<usize> {
        let s: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(s) as usize)
    };

    let parse_block = |buf: &[u8], is_64: bool| -> Option<(usize, i32)> {
        if buf.len() < 44 || &buf[0..4] != b"TZif" {
            return None;
        }
        let isutcnt = read_u32(buf, 20)?;
        let isstdcnt = read_u32(buf, 24)?;
        let leapcnt = read_u32(buf, 28)?;
        let timecnt = read_u32(buf, 32)?;
        let typecnt = read_u32(buf, 36)?;
        let charcnt = read_u32(buf, 40)?;
        if typecnt == 0 {
            return None;
        }
        let ts_size = if is_64 { 8 } else { 4 };
        let leap_size = if is_64 { 12 } else { 8 };
        let trans_off = 44usize;
        let idx_off = trans_off.checked_add(timecnt.checked_mul(ts_size)?)?;
        let ttinfo_off = idx_off.checked_add(timecnt)?;
        let abbr_off = ttinfo_off.checked_add(typecnt.checked_mul(6)?)?;
        let end = abbr_off
            .checked_add(charcnt)?
            .checked_add(leapcnt.checked_mul(leap_size)?)?
            .checked_add(isstdcnt)?
            .checked_add(isutcnt)?;
        if end > buf.len() {
            return None;
        }

        // Find the last transition timestamp <= unix_ts
        let mut chosen_type: usize = 0;
        if timecnt > 0 {
            let mut found: Option<usize> = None;
            for i in 0..timecnt {
                let off = trans_off + i * ts_size;
                let ts = if is_64 {
                    i64::from_be_bytes(buf[off..off + 8].try_into().ok()?)
                } else {
                    i64::from(i32::from_be_bytes(buf[off..off + 4].try_into().ok()?))
                };
                if ts <= unix_ts {
                    found = Some(i);
                } else {
                    break;
                }
            }
            if let Some(idx) = found {
                chosen_type = buf[idx_off + idx] as usize;
            }
        }
        if chosen_type >= typecnt {
            return None;
        }
        let rec = ttinfo_off + chosen_type * 6;
        let utoff = i32::from_be_bytes(buf[rec..rec + 4].try_into().ok()?);
        Some((end, utoff))
    };

    let (v1_end, v1_off) = parse_block(data, false)?;
    if version >= b'2'
        && let Some((_, v2_off)) = parse_block(data.get(v1_end..)?, true)
    {
        return Some(v2_off);
    }
    Some(v1_off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn osm_opening_hours_parses_ranges_overnight_off_and_24_7() {
        let w24 = parse_opening_hours("24/7").unwrap();
        let utc = FixedOffset::east_opt(0).unwrap();
        let wed_noon = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        assert!(is_open_at(&w24, wed_noon, utc));
        assert_eq!(todays_hours(&w24, wed_noon, utc), "Open 24 hours today");

        let w =
            parse_opening_hours("Mo-Fr 09:00-22:00; Sa,Su 12:00-02:00; We off; PH off").unwrap();
        // Wednesday is explicitly off
        assert!(!is_open_at(&w, wed_noon, utc));
        assert_eq!(todays_hours(&w, wed_noon, utc), "Closed today");
        // Thursday 10:00 is open
        let thu_10 = Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap();
        assert!(is_open_at(&w, thu_10, utc));
        assert_eq!(todays_hours(&w, thu_10, utc), "Today 09:00–22:00");
        // Sunday 01:30 is open via Saturday overnight 12:00-02:00 span
        let sun_0130 = Utc.with_ymd_and_hms(2026, 12, 27, 1, 30, 0).unwrap();
        assert!(is_open_at(&w, sun_0130, utc));
        // Sunday 03:00 is closed
        let sun_0300 = Utc.with_ymd_and_hms(2026, 12, 27, 3, 0, 0).unwrap();
        assert!(!is_open_at(&w, sun_0300, utc));

        // Comma-separated rules after time
        let w_comma = parse_opening_hours("Mo-Fr 09:00-17:00, Sa 10:00-14:00").unwrap();
        let sat_11 = Utc.with_ymd_and_hms(2026, 12, 26, 11, 0, 0).unwrap();
        assert!(is_open_at(&w_comma, sat_11, utc));

        // Unsupported complex rules return None instead of guessing
        assert!(parse_opening_hours("sunrise-sunset").is_none());
        assert!(parse_opening_hours("Jan-Mar Mo-Fr 09:00-17:00").is_none());
    }

    #[test]
    fn iana_timezone_validation_and_offset_resolution() {
        let winter = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        assert_eq!(
            resolve_iana_offset_at("UTC", winter).map(|o| o.local_minus_utc()),
            Some(0)
        );
        assert_eq!(
            resolve_iana_offset_at("Asia/Shanghai", winter).map(|o| o.local_minus_utc()),
            Some(8 * 3600)
        );
        assert_eq!(
            resolve_iana_offset_at("America/New_York", winter).map(|o| o.local_minus_utc()),
            Some(-5 * 3600)
        );
        assert!(resolve_iana_offset_at("Mars/Olympus", winter).is_none());
        assert!(resolve_iana_offset_at("../etc/passwd", winter).is_none());
    }
}

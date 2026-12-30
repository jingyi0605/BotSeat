//! Rich media & interactive map/place card (`presentation` v1) validation, plugin reference extraction,
//! ID resolution with bot override fields, and plain-text fallback rendering (`FP-032`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::chat::rich_content::{
    ChartSpec, DataTableSpec, StatItem, chart_fallback_text, datatable_fallback_text,
    parse_chart_spec_value, parse_datatable_spec_value, stat_tiles_fallback_text,
    validate_stat_items,
};
use crate::enums::ChannelKind;
use crate::error::CoreError;

pub const MAX_PRESENTATION_PLACES: usize = 50;
pub const MAX_PRESENTATION_BLOCKS: usize = 20;
pub const MAX_MARKDOWN_BLOCK_CHARS: usize = 20_000;
pub const MAX_RANKED_LIST_ITEMS: usize = 50;
pub const MAX_ROUTE_VERTICES: usize = 20_000;
pub const MIN_ROUTE_VERTICES: usize = 2;
pub const MAX_ROUTE_LEGS: usize = 49;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationPlace {
    pub id: String,
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationRouteLeg {
    pub from_place_id: String,
    pub to_place_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance_meters: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationRoute {
    pub id: String,
    /// GeoJSON `[longitude, latitude]` coordinate sequence (2..=20,000 vertices).
    pub coordinates: Vec<[f64; 2]>,
    #[serde(default)]
    pub legs: Vec<PresentationRouteLeg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedMediaItem {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PresentationBlock {
    Markdown {
        content: String,
    },
    PlaceMap {
        #[serde(rename = "placeIds")]
        place_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route: Option<PresentationRoute>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    RankedMediaList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        items: Vec<RankedMediaItem>,
    },
    Chart {
        spec: Box<ChartSpec>,
    },
    DataTable {
        spec: Box<DataTableSpec>,
    },
    StatTiles {
        items: Vec<StatItem>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationPayload {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub places: Vec<PresentationPlace>,
    pub blocks: Vec<PresentationBlock>,
}

/// Extracted structured place and route index from a plugin tool JSON result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceReferenceIndex {
    pub places: BTreeMap<String, PresentationPlace>,
    pub routes: BTreeMap<String, PresentationRoute>,
}

/// Strict HTTPS URL validator rejecting http, javascript, data, and embedded userinfo credentials.
pub fn validate_safe_https_url(raw: &str) -> Result<(), CoreError> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(CoreError::validation(
            "presentation_invalid",
            format!("URL '{trimmed}' must use https://"),
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || trimmed.chars().any(char::is_whitespace) {
        return Err(CoreError::validation(
            "presentation_invalid",
            format!("URL '{trimmed}' must be a valid HTTPS URL without embedded credentials"),
        ));
    }
    Ok(())
}

fn validate_lat_lng(lat: f64, lng: f64) -> Result<(), CoreError> {
    if !lat.is_finite()
        || !lng.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lng)
    {
        return Err(CoreError::validation(
            "presentation_invalid",
            format!("Invalid coordinates (latitude={lat}, longitude={lng})"),
        ));
    }
    Ok(())
}

fn validate_place(place: &PresentationPlace) -> Result<(), CoreError> {
    if place.id.trim().is_empty() || place.name.trim().is_empty() {
        return Err(CoreError::validation(
            "presentation_invalid",
            "Place id and name must be non-empty",
        ));
    }
    validate_lat_lng(place.latitude, place.longitude)?;
    if let Some(img) = place.image_url.as_deref() {
        validate_safe_https_url(img)?;
    }
    if let Some(u) = place.url.as_deref() {
        validate_safe_https_url(u)?;
    }
    Ok(())
}

fn validate_route(route: &PresentationRoute, stops: &[String]) -> Result<(), CoreError> {
    if route.coordinates.len() < MIN_ROUTE_VERTICES || route.coordinates.len() > MAX_ROUTE_VERTICES
    {
        return Err(CoreError::validation(
            "presentation_invalid",
            format!(
                "Route coordinates must contain {MIN_ROUTE_VERTICES}..={MAX_ROUTE_VERTICES} GeoJSON [longitude, latitude] vertices"
            ),
        ));
    }
    for [lng, lat] in &route.coordinates {
        validate_lat_lng(*lat, *lng)?;
    }
    if route.legs.len() > MAX_ROUTE_LEGS {
        return Err(CoreError::validation(
            "presentation_invalid",
            format!("Route legs cannot exceed {MAX_ROUTE_LEGS}"),
        ));
    }
    if !route.legs.is_empty() {
        if route.legs.len() + 1 != stops.len() {
            return Err(CoreError::validation(
                "presentation_invalid",
                "Route legs must strictly chain all place_map stops in order",
            ));
        }
        for (idx, leg) in route.legs.iter().enumerate() {
            if leg.from_place_id != stops[idx] || leg.to_place_id != stops[idx + 1] {
                return Err(CoreError::validation(
                    "presentation_invalid",
                    format!(
                        "Route leg {idx} ({} -> {}) does not match stops[{}] -> stops[{}]",
                        leg.from_place_id,
                        leg.to_place_id,
                        stops[idx],
                        stops[idx + 1]
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Extract structured `PresentationPlace` and `PresentationRoute` entries from a plugin tool JSON
/// result BEFORE truncation. Only inspects structured JSON objects/arrays — NEVER parses arbitrary
/// relay text such as web pages or email bodies (prevents prompt/coordinate injection).
pub fn extract_place_references_from_plugin_json(result: &Value) -> PlaceReferenceIndex {
    let mut index = PlaceReferenceIndex::default();
    collect_refs_recursive(result, &mut index, 0);
    index
}

fn collect_refs_recursive(val: &Value, index: &mut PlaceReferenceIndex, depth: usize) {
    if depth > 8 {
        return;
    }
    match val {
        Value::Object(map) => {
            if let Some(place) = try_parse_place_object(map) {
                index.places.insert(place.id.clone(), place);
            }
            if let Some(route) = try_parse_route_object(map) {
                index.routes.insert(route.id.clone(), route);
            }
            for child in map.values() {
                if child.is_object() || child.is_array() {
                    collect_refs_recursive(child, index, depth + 1);
                }
            }
        }
        Value::Array(arr) => {
            for child in arr {
                if child.is_object() || child.is_array() {
                    collect_refs_recursive(child, index, depth + 1);
                }
            }
        }
        _ => {}
    }
}

fn try_parse_place_object(map: &Map<String, Value>) -> Option<PresentationPlace> {
    let id = map.get("id").and_then(Value::as_str)?.trim();
    let name = map.get("name").and_then(Value::as_str)?.trim();
    let lat = map
        .get("latitude")
        .or_else(|| map.get("lat"))
        .and_then(Value::as_f64)?;
    let lng = map
        .get("longitude")
        .or_else(|| map.get("lng"))
        .or_else(|| map.get("lon"))
        .and_then(Value::as_f64)?;
    if id.is_empty() || name.is_empty() || validate_lat_lng(lat, lng).is_err() {
        return None;
    }
    let image_url = map
        .get("imageUrl")
        .or_else(|| map.get("image_url"))
        .and_then(Value::as_str)
        .filter(|u| validate_safe_https_url(u).is_ok())
        .map(str::to_owned);
    let url = map
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| validate_safe_https_url(u).is_ok())
        .map(str::to_owned);
    Some(PresentationPlace {
        id: id.to_owned(),
        name: name.to_owned(),
        latitude: lat,
        longitude: lng,
        address: map
            .get("address")
            .and_then(Value::as_str)
            .map(str::to_owned),
        description: map
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned),
        notes: map.get("notes").and_then(Value::as_str).map(str::to_owned),
        icon: map.get("icon").and_then(Value::as_str).map(str::to_owned),
        rating: map.get("rating").and_then(Value::as_f64),
        image_url,
        url,
    })
}

fn try_parse_route_object(map: &Map<String, Value>) -> Option<PresentationRoute> {
    let id = map.get("id").and_then(Value::as_str)?.trim();
    let coords_val = map.get("coordinates").and_then(Value::as_array)?;
    if id.is_empty()
        || coords_val.len() < MIN_ROUTE_VERTICES
        || coords_val.len() > MAX_ROUTE_VERTICES
    {
        return None;
    }
    let mut coordinates = Vec::with_capacity(coords_val.len());
    for pair in coords_val {
        let arr = pair.as_array()?;
        if arr.len() != 2 {
            return None;
        }
        let lng = arr[0].as_f64()?;
        let lat = arr[1].as_f64()?;
        if validate_lat_lng(lat, lng).is_err() {
            return None;
        }
        coordinates.push([lng, lat]);
    }
    let legs: Vec<PresentationRouteLeg> = map
        .get("legs")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    Some(PresentationRoute {
        id: id.to_owned(),
        coordinates,
        legs,
        mode: map.get("mode").and_then(Value::as_str).map(str::to_owned),
    })
}

/// Resolve place/route ID references (with bot override fields `notes`/`description`/`icon`)
/// against the 24h plugin reference index and validate the full `presentation` v1 payload.
/// Strictly rejects `group` and `external_dm` channels (only `bot_dm` and `bot_side_chat` are permitted).
pub fn resolve_and_validate_presentation(
    channel_kind: ChannelKind,
    raw: &Value,
    index: &PlaceReferenceIndex,
) -> Result<PresentationPayload, CoreError> {
    if !matches!(channel_kind, ChannelKind::BotDm | ChannelKind::BotSideChat) {
        return Err(CoreError::forbidden(
            "presentation_channel_unsupported",
            "Presentation cards are only supported in direct bot_dm or bot_side_chat channels",
        ));
    }

    let obj = raw.as_object().ok_or_else(|| {
        CoreError::validation("presentation_invalid", "Presentation must be a JSON object")
    })?;

    let version = obj.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version != 1 {
        return Err(CoreError::validation(
            "presentation_invalid",
            "Presentation version must be 1",
        ));
    }

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    // Resolve places (accepting full objects, plain ID strings, or `{ id, notes, description, icon }`)
    let mut places = Vec::new();
    let mut place_ids_set = BTreeSet::new();
    if let Some(raw_places) = obj.get("places").and_then(Value::as_array) {
        if raw_places.len() > MAX_PRESENTATION_PLACES {
            return Err(CoreError::validation(
                "presentation_invalid",
                format!("places cannot exceed {MAX_PRESENTATION_PLACES}"),
            ));
        }
        for entry in raw_places {
            let resolved = resolve_place_entry(entry, index)?;
            validate_place(&resolved)?;
            if !place_ids_set.insert(resolved.id.clone()) {
                return Err(CoreError::validation(
                    "presentation_invalid",
                    format!("Duplicate place id '{}'", resolved.id),
                ));
            }
            places.push(resolved);
        }
    }

    let raw_blocks = obj
        .get("blocks")
        .and_then(Value::as_array)
        .ok_or_else(|| CoreError::validation("presentation_invalid", "blocks array is required"))?;
    if raw_blocks.is_empty() || raw_blocks.len() > MAX_PRESENTATION_BLOCKS {
        return Err(CoreError::validation(
            "presentation_invalid",
            format!("blocks must contain 1..={MAX_PRESENTATION_BLOCKS} items"),
        ));
    }

    let mut blocks = Vec::with_capacity(raw_blocks.len());
    for (block_idx, raw_block) in raw_blocks.iter().enumerate() {
        let bobj = raw_block.as_object().ok_or_else(|| {
            CoreError::validation("presentation_invalid", "Each block must be a JSON object")
        })?;
        let btype = bobj.get("type").and_then(Value::as_str).unwrap_or_default();
        match btype {
            "markdown" => {
                let content = bobj
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if content.trim().is_empty() || content.chars().count() > MAX_MARKDOWN_BLOCK_CHARS {
                    return Err(CoreError::validation(
                        "presentation_invalid",
                        format!(
                            "markdown block content must be 1..={MAX_MARKDOWN_BLOCK_CHARS} chars"
                        ),
                    ));
                }
                blocks.push(PresentationBlock::Markdown {
                    content: content.to_owned(),
                });
            }
            "place_map" => {
                let raw_pids = bobj
                    .get("placeIds")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        CoreError::validation(
                            "presentation_invalid",
                            "place_map requires placeIds array",
                        )
                    })?;
                if raw_pids.is_empty() || raw_pids.len() > MAX_PRESENTATION_PLACES {
                    return Err(CoreError::validation(
                        "presentation_invalid",
                        format!("place_map requires 1..={MAX_PRESENTATION_PLACES} stops"),
                    ));
                }
                let mut stop_ids = Vec::with_capacity(raw_pids.len());
                let mut distinct = BTreeSet::new();
                for pid_val in raw_pids {
                    let pid = pid_val.as_str().ok_or_else(|| {
                        CoreError::validation("presentation_invalid", "placeIds must be strings")
                    })?;
                    if !distinct.insert(pid.to_owned()) {
                        return Err(CoreError::validation(
                            "presentation_invalid",
                            format!("place_map contains duplicate stop '{pid}'"),
                        ));
                    }
                    if !place_ids_set.contains(pid) {
                        // Allow resolving stop directly from plugin index if omitted from top-level places
                        if let Some(indexed) = index.places.get(pid) {
                            if places.len() >= MAX_PRESENTATION_PLACES {
                                return Err(CoreError::validation(
                                    "presentation_invalid",
                                    format!("places cannot exceed {MAX_PRESENTATION_PLACES}"),
                                ));
                            }
                            place_ids_set.insert(pid.to_owned());
                            places.push(indexed.clone());
                        } else {
                            return Err(CoreError::validation(
                                "presentation_reference_unresolved",
                                format!("Unresolved place reference '{pid}' in place_map"),
                            ));
                        }
                    }
                    stop_ids.push(pid.to_owned());
                }

                let route = match bobj.get("route") {
                    None | Some(Value::Null) => None,
                    Some(route_val) => {
                        let resolved_route = resolve_route_entry(route_val, index)?;
                        validate_route(&resolved_route, &stop_ids)?;
                        Some(resolved_route)
                    }
                };
                blocks.push(PresentationBlock::PlaceMap {
                    place_ids: stop_ids,
                    route,
                    title: bobj.get("title").and_then(Value::as_str).map(str::to_owned),
                });
            }
            "ranked_media_list" => {
                let items: Vec<RankedMediaItem> = bobj
                    .get("items")
                    .ok_or_else(|| {
                        CoreError::validation(
                            "presentation_invalid",
                            "ranked_media_list requires items",
                        )
                    })
                    .and_then(|v| {
                        serde_json::from_value(v.clone()).map_err(|e| {
                            CoreError::validation(
                                "presentation_invalid",
                                format!("Invalid ranked_media_list items: {e}"),
                            )
                        })
                    })?;
                if items.is_empty() || items.len() > MAX_RANKED_LIST_ITEMS {
                    return Err(CoreError::validation(
                        "presentation_invalid",
                        format!("ranked_media_list must contain 1..={MAX_RANKED_LIST_ITEMS} items"),
                    ));
                }
                for item in &items {
                    if item.title.trim().is_empty() {
                        return Err(CoreError::validation(
                            "presentation_invalid",
                            "ranked_media_list item title must not be empty",
                        ));
                    }
                    if let Some(img) = item.image_url.as_deref() {
                        validate_safe_https_url(img)?;
                    }
                    if let Some(u) = item.url.as_deref() {
                        validate_safe_https_url(u)?;
                    }
                }
                blocks.push(PresentationBlock::RankedMediaList {
                    title: bobj.get("title").and_then(Value::as_str).map(str::to_owned),
                    items,
                });
            }
            "chart" => {
                let spec_val = bobj.get("spec").ok_or_else(|| {
                    CoreError::validation(
                        "presentation_invalid",
                        format!("chart block {block_idx}: spec is required"),
                    )
                    .with_details(serde_json::json!({
                        "field": format!("blocks[{block_idx}].spec")
                    }))
                })?;
                let spec = parse_chart_spec_value(spec_val).map_err(|err| {
                    let sub_field = err
                        .details()
                        .and_then(|d| d.get("field"))
                        .and_then(Value::as_str)
                        .unwrap_or("spec");
                    let field_path = if sub_field == "chart" {
                        format!("blocks[{block_idx}].spec")
                    } else {
                        format!("blocks[{block_idx}].spec.{sub_field}")
                    };
                    CoreError::validation(
                        "presentation_invalid",
                        format!("chart block {block_idx}: {}", err.message()),
                    )
                    .with_details(serde_json::json!({ "field": field_path }))
                })?;
                blocks.push(PresentationBlock::Chart {
                    spec: Box::new(spec),
                });
            }
            "data_table" => {
                let spec_val = bobj.get("spec").ok_or_else(|| {
                    CoreError::validation(
                        "presentation_invalid",
                        format!("data_table block {block_idx}: spec is required"),
                    )
                    .with_details(serde_json::json!({
                        "field": format!("blocks[{block_idx}].spec")
                    }))
                })?;
                let spec = parse_datatable_spec_value(spec_val).map_err(|err| {
                    let sub_field = err
                        .details()
                        .and_then(|d| d.get("field"))
                        .and_then(Value::as_str)
                        .unwrap_or("spec");
                    let field_path = if sub_field == "datatable" {
                        format!("blocks[{block_idx}].spec")
                    } else {
                        format!("blocks[{block_idx}].spec.{sub_field}")
                    };
                    CoreError::validation(
                        "presentation_invalid",
                        format!("data_table block {block_idx}: {}", err.message()),
                    )
                    .with_details(serde_json::json!({ "field": field_path }))
                })?;
                blocks.push(PresentationBlock::DataTable {
                    spec: Box::new(spec),
                });
            }
            "stat_tiles" => {
                let items_val = bobj.get("items").ok_or_else(|| {
                    CoreError::validation(
                        "presentation_invalid",
                        format!("stat_tiles block {block_idx}: items array is required"),
                    )
                    .with_details(serde_json::json!({
                        "field": format!("blocks[{block_idx}].items")
                    }))
                })?;
                let items: Vec<StatItem> =
                    serde_json::from_value(items_val.clone()).map_err(|e| {
                        CoreError::validation(
                            "presentation_invalid",
                            format!("stat_tiles block {block_idx}: invalid items: {e}"),
                        )
                        .with_details(serde_json::json!({
                            "field": format!("blocks[{block_idx}].items")
                        }))
                    })?;
                validate_stat_items(&items).map_err(|err| {
                    let sub_field = err
                        .details()
                        .and_then(|d| d.get("field"))
                        .and_then(Value::as_str)
                        .unwrap_or("items");
                    CoreError::validation(
                        "presentation_invalid",
                        format!("stat_tiles block {block_idx}: {}", err.message()),
                    )
                    .with_details(serde_json::json!({
                        "field": format!("blocks[{block_idx}].{sub_field}")
                    }))
                })?;
                blocks.push(PresentationBlock::StatTiles { items });
            }
            other => {
                return Err(CoreError::validation(
                    "presentation_invalid",
                    format!("Unsupported presentation block type '{other}'"),
                ));
            }
        }
    }

    Ok(PresentationPayload {
        version: 1,
        title,
        places,
        blocks,
    })
}

fn resolve_place_entry(
    entry: &Value,
    index: &PlaceReferenceIndex,
) -> Result<PresentationPlace, CoreError> {
    if let Some(id_str) = entry.as_str() {
        return index.places.get(id_str).cloned().ok_or_else(|| {
            CoreError::validation(
                "presentation_reference_unresolved",
                format!("Unresolved place reference '{id_str}'"),
            )
        });
    }
    let obj = entry.as_object().ok_or_else(|| {
        CoreError::validation(
            "presentation_invalid",
            "Place entry must be string or object",
        )
    })?;

    // If latitude/longitude are omitted, treat as `{ id, notes?, description?, icon? }` reference
    if obj.get("latitude").is_none() || obj.get("longitude").is_none() {
        let id = obj.get("id").and_then(Value::as_str).ok_or_else(|| {
            CoreError::validation(
                "presentation_invalid",
                "Place reference object requires 'id'",
            )
        })?;
        let mut base = index.places.get(id).cloned().ok_or_else(|| {
            CoreError::validation(
                "presentation_reference_unresolved",
                format!("Unresolved place reference '{id}'"),
            )
        })?;
        if let Some(notes) = obj.get("notes").and_then(Value::as_str) {
            base.notes = Some(notes.to_owned());
        }
        if let Some(desc) = obj.get("description").and_then(Value::as_str) {
            base.description = Some(desc.to_owned());
        }
        if let Some(icon) = obj.get("icon").and_then(Value::as_str) {
            base.icon = Some(icon.to_owned());
        }
        return Ok(base);
    }

    serde_json::from_value(entry.clone()).map_err(|e| {
        CoreError::validation("presentation_invalid", format!("Invalid place object: {e}"))
    })
}

fn resolve_route_entry(
    entry: &Value,
    index: &PlaceReferenceIndex,
) -> Result<PresentationRoute, CoreError> {
    if let Some(id_str) = entry.as_str() {
        return index.routes.get(id_str).cloned().ok_or_else(|| {
            CoreError::validation(
                "presentation_reference_unresolved",
                format!("Unresolved route reference '{id_str}'"),
            )
        });
    }
    if let Some(obj) = entry.as_object()
        && obj.get("coordinates").is_none()
        && let Some(id) = obj.get("id").and_then(Value::as_str)
    {
        return index.routes.get(id).cloned().ok_or_else(|| {
            CoreError::validation(
                "presentation_reference_unresolved",
                format!("Unresolved route reference '{id}'"),
            )
        });
    }
    serde_json::from_value(entry.clone()).map_err(|e| {
        CoreError::validation("presentation_invalid", format!("Invalid route object: {e}"))
    })
}

/// Generate a readable plain-text fallback stored in `channel_messages.content`
/// for notifications, search, and older clients.
pub fn presentation_fallback_text(payload: &PresentationPayload) -> String {
    let place_by_id: BTreeMap<&str, &PresentationPlace> =
        payload.places.iter().map(|p| (p.id.as_str(), p)).collect();

    let mut sections = Vec::new();
    if let Some(t) = payload.title.as_deref() {
        sections.push(t.to_owned());
    }
    for block in &payload.blocks {
        match block {
            PresentationBlock::Markdown { content } => sections.push(content.trim().to_owned()),
            PresentationBlock::PlaceMap {
                place_ids,
                route,
                title,
            } => {
                let mut lines = Vec::new();
                if let Some(t) = title {
                    lines.push(format!("Map: {t}"));
                }
                for (i, pid) in place_ids.iter().enumerate() {
                    if let Some(p) = place_by_id.get(pid.as_str()) {
                        let extra = p
                            .notes
                            .as_deref()
                            .or(p.address.as_deref())
                            .map(|s| format!(" — {s}"))
                            .unwrap_or_default();
                        lines.push(format!("{}. {}{}", i + 1, p.name, extra));
                    }
                }
                if let Some(r) = route {
                    lines.push(format!(
                        "Route: {} legs ({} points)",
                        r.legs.len(),
                        r.coordinates.len()
                    ));
                }
                sections.push(lines.join("\n"));
            }
            PresentationBlock::RankedMediaList { title, items } => {
                let mut lines = Vec::new();
                if let Some(t) = title {
                    lines.push(t.clone());
                }
                for (i, item) in items.iter().enumerate() {
                    let rating = item
                        .rating
                        .map(|r| format!(" ({r:.1})"))
                        .unwrap_or_default();
                    lines.push(format!("{}. {}{}", i + 1, item.title, rating));
                }
                sections.push(lines.join("\n"));
            }
            PresentationBlock::Chart { spec } => {
                sections.push(chart_fallback_text(spec));
            }
            PresentationBlock::DataTable { spec } => {
                sections.push(datatable_fallback_text(spec));
            }
            PresentationBlock::StatTiles { items } => {
                sections.push(stat_tiles_fallback_text(items));
            }
        }
    }
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn resolves_plugin_references_with_bot_overrides_and_validates_route_and_https() {
        let plugin_output = json!({
            "places": [
                { "id": "p1", "name": "Central Park", "latitude": 40.785091, "longitude": -73.968285, "notes": "index note" },
                { "id": "p2", "name": "MoMA", "latitude": 40.761436, "longitude": -73.977621 }
            ],
            "route": {
                "id": "r1",
                "coordinates": [[-73.968285, 40.785091], [-73.977621, 40.761436]],
                "legs": [{ "fromPlaceId": "p1", "toPlaceId": "p2", "distanceMeters": 2700.0 }]
            }
        });
        let index = extract_place_references_from_plugin_json(&plugin_output);
        assert_eq!(index.places.len(), 2);
        assert_eq!(index.routes.len(), 1);

        let card = json!({
            "version": 1,
            "title": "NYC Walk",
            "places": [
                { "id": "p1", "notes": "Start here at 9am", "icon": "park" },
                "p2"
            ],
            "blocks": [
                { "type": "place_map", "title": "Morning Route", "placeIds": ["p1", "p2"], "route": "r1" },
                {
                    "type": "ranked_media_list",
                    "title": "Top Picks",
                    "items": [{ "title": "MoMA", "rating": 4.8, "url": "https://moma.org" }]
                }
            ]
        });

        let resolved =
            resolve_and_validate_presentation(ChannelKind::BotDm, &card, &index).unwrap();
        assert_eq!(
            resolved.places[0].notes.as_deref(),
            Some("Start here at 9am")
        );
        let fallback = presentation_fallback_text(&resolved);
        assert!(fallback.contains("Central Park"));
        assert!(fallback.contains("Start here at 9am"));
        assert!(fallback.contains("MoMA (4.8)"));

        // Group and external_dm channels rejected
        assert!(resolve_and_validate_presentation(ChannelKind::Group, &card, &index).is_err());
        assert!(resolve_and_validate_presentation(ChannelKind::ExternalDm, &card, &index).is_err());

        // Embedded credentials in HTTPS URL rejected
        assert!(validate_safe_https_url("https://user:pass@example.com/img.png").is_err());
        assert!(validate_safe_https_url("http://example.com/img.png").is_err());

        // Missing reference rejected with presentation_reference_unresolved
        let missing = json!({
            "version": 1,
            "places": ["nonexistent"],
            "blocks": [{ "type": "markdown", "content": "hi" }]
        });
        let err =
            resolve_and_validate_presentation(ChannelKind::BotDm, &missing, &index).unwrap_err();
        assert_eq!(err.code(), "presentation_reference_unresolved");
    }

    #[test]
    fn validates_and_renders_fallback_for_chart_data_table_and_stat_tiles_blocks() {
        let index = PlaceReferenceIndex::default();
        let card = json!({
            "version": 1,
            "title": "Q4 Report",
            "blocks": [
                {
                    "type": "chart",
                    "spec": {
                        "type": "hbar",
                        "title": "Memory",
                        "unit": "GB",
                        "data": [
                            { "label": "Mac Studio", "value": 192, "highlight": true },
                            { "label": "Mac mini", "value": 64 }
                        ]
                    }
                },
                {
                    "type": "data_table",
                    "spec": {
                        "columns": [
                            { "key": "k", "label": "Workflow" },
                            { "key": "p", "label": "Progress", "type": "progress" }
                        ],
                        "rows": [{ "k": "Spec 016", "p": 90 }]
                    }
                },
                {
                    "type": "stat_tiles",
                    "items": [
                        { "label": "Active Bots", "value": 6, "delta": 2, "deltaTone": "positive" }
                    ]
                }
            ]
        });

        let resolved =
            resolve_and_validate_presentation(ChannelKind::BotDm, &card, &index).unwrap();
        assert_eq!(resolved.blocks.len(), 3);
        let fallback = presentation_fallback_text(&resolved);
        assert!(fallback.contains("Mac Studio：192 GB"));
        assert!(fallback.contains("| Workflow | Progress |"));
        assert!(fallback.contains("Active Bots：6（+2）"));

        // Invalid series length returns presentation_invalid with details.field
        let bad = json!({
            "version": 1,
            "blocks": [{
                "type": "chart",
                "spec": {
                    "type": "line",
                    "categories": ["A", "B"],
                    "series": [{ "name": "S", "values": [1] }]
                }
            }]
        });
        let err = resolve_and_validate_presentation(ChannelKind::BotDm, &bad, &index).unwrap_err();
        assert_eq!(err.code(), "presentation_invalid");
        assert_eq!(
            err.details()
                .and_then(|d| d.get("field"))
                .and_then(Value::as_str),
            Some("blocks[0].spec.series[0].values")
        );
    }
}

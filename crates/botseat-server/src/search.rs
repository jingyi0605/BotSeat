//! Permission-aware full-text search (`GET /api/v0/search`) backed by PG17 `search_documents`
//! (`tsv TSVECTOR` + GIN index), NFKC normalization, prefix `tsquery`, enterprise owner/active
//! visibility isolation, and title boost re-ranking (`FP-021`).

use std::collections::HashMap;
use std::time::Instant;

use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MAX_SEARCH_QUERY_CHARS: usize = 200;
const MAX_SEARCH_TOKENS: usize = 8;
const MAX_CANDIDATES: i64 = 512;
const MAX_RETURNED_RESULTS: usize = 24;

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub category: Option<String>,
    pub capabilities: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResultItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub channel_id: Option<String>,
    pub message_id: Option<String>,
    pub bot_id: Option<Uuid>,
    pub url: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Normalize search query with NFKC and cap length to 200 characters.
pub fn normalize_search_query(raw: &str) -> String {
    raw.nfkc()
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_SEARCH_QUERY_CHARS)
        .collect()
}

/// Build a PostgreSQL `to_tsquery('simple', ...)` expression from normalized user input:
/// - up to 8 tokens
/// - preserves hyphenated numeric fragments (e.g. `-0916` -> `0916:*`)
/// - 1-char tokens use exact matching; >=2-char tokens use prefix matching `:*`.
pub fn build_prefix_tsquery(normalized: &str) -> Option<String> {
    let mut tokens = Vec::new();
    for raw_tok in normalized.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        let cleaned = raw_tok.trim_matches('-');
        if cleaned.is_empty() {
            continue;
        }
        // Split internal hyphens into safe lexemes while also matching numeric suffixes like -0916
        for sub in cleaned.split('-') {
            let safe: String = sub
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if safe.is_empty() {
                continue;
            }
            let lower = safe.to_lowercase();
            let expr = if lower.chars().count() == 1 {
                lower
            } else {
                format!("{lower}:*")
            };
            tokens.push(expr);
            if tokens.len() >= MAX_SEARCH_TOKENS {
                break;
            }
        }
        if tokens.len() >= MAX_SEARCH_TOKENS {
            break;
        }
    }

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" & "))
    }
}

fn allowed_entity_types(category: &str) -> ApiResult<Option<Vec<&'static str>>> {
    match category {
        "" | "all" => Ok(None),
        "messages" => Ok(Some(vec!["message"])),
        "bots" => Ok(Some(vec!["bot"])),
        "channels" => Ok(Some(vec!["channel"])),
        "files" => Ok(Some(vec!["file"])),
        "links" => Ok(Some(vec!["link"])),
        "routines" => Ok(Some(vec!["routine"])),
        _ => Err(ApiError::bad_request(
            "invalid_search_category",
            format!("Unsupported search category '{category}'"),
        )),
    }
}

/// `GET /api/v0/search?q=<query>&category=<category>`.
pub async fn search_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Query(query): Query<SearchQuery>,
) -> ApiResult<Response> {
    let started = Instant::now();
    let supports_parallel_tasks =
        crate::spec023::client_supports_parallel_tasks(&headers, query.capabilities.as_deref());
    let category = query.category.as_deref().unwrap_or("all").trim();
    let entity_types = allowed_entity_types(category)?;
    let normalized = normalize_search_query(query.q.as_deref().unwrap_or_default());

    // Spec 004: `category=messages` with empty `q` returns empty list rather than dumping history.
    if category == "messages" && normalized.is_empty() {
        return Ok(build_search_response(normalized, Vec::new(), started));
    }

    let tsquery = build_prefix_tsquery(&normalized);
    let is_enterprise = state.config.is_enterprise();
    let type_filter: Option<Vec<String>> =
        entity_types.map(|list| list.into_iter().map(str::to_owned).collect());

    let mut ranked: HashMap<(String, String), (f64, SearchResultItem)> = HashMap::new();
    let norm_lower = normalized.to_lowercase();

    if let Some(ref tsq) = tsquery {
        // 1. FTS candidate window (up to 512 recent matching documents with visibility enforcement)
        let fts_rows = sqlx::query(
            r#"
            WITH recent_candidates AS (
                SELECT sd.id, sd.entity_type, sd.entity_id, sd.owner_id, sd.bot_id,
                       sd.title, sd.body, sd.tsv, sd.updated_at
                FROM search_documents sd
                LEFT JOIN bots b ON b.id = sd.bot_id
                LEFT JOIN channels c ON sd.entity_type = 'channel' AND c.id::text = sd.entity_id
                LEFT JOIN channel_messages cm ON sd.entity_type = 'message' AND cm.id::text = sd.entity_id
                LEFT JOIN channels mc ON mc.id = cm.channel_id
                WHERE ($1::text[] IS NULL OR sd.entity_type = ANY($1))
                  AND sd.tsv @@ to_tsquery('simple', $2)
                  AND (
                      sd.bot_id IS NULL
                      OR (
                          b.id IS NOT NULL
                          AND b.archived_at IS NULL
                          AND COALESCE((b.preferences->>'isSubagent')::boolean, false) = false
                          AND (NOT $3 OR (b.owner_user_id = $4 AND b.enterprise_lifecycle = 'active'))
                      )
                  )
                  AND (NOT $3 OR sd.owner_id = $4)
                  AND (sd.entity_type <> 'channel' OR (c.id IS NOT NULL AND c.archived_at IS NULL AND c.kind <> 'agent_dm' AND ($6::bool OR c.kind <> 'bot_side_chat')))
                  AND (sd.entity_type <> 'message' OR (mc.id IS NOT NULL AND mc.archived_at IS NULL AND mc.kind <> 'agent_dm' AND ($6::bool OR mc.kind <> 'bot_side_chat')))
                ORDER BY sd.updated_at DESC
                LIMIT $5
            )
            SELECT id, entity_type, entity_id, bot_id, title, body, updated_at,
                   ts_rank_cd(tsv, to_tsquery('simple', $2))::double precision AS rank
            FROM recent_candidates
            "#,
        )
        .bind(&type_filter)
        .bind(tsq)
        .bind(is_enterprise)
        .bind(&auth.user_id)
        .bind(MAX_CANDIDATES)
        .bind(supports_parallel_tasks)
        .fetch_all(&state.pool)
        .await?;

        for r in fts_rows {
            let entity_type: String = r.try_get("entity_type")?;
            let entity_id: String = r.try_get("entity_id")?;
            let title: String = r.try_get("title")?;
            let body: String = r.try_get("body")?;
            let bot_id: Option<Uuid> = r.try_get("bot_id")?;
            let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
            let base_rank: f64 = r.try_get("rank")?;

            let score = base_rank + title_match_boost(&title, &norm_lower);
            let item = to_search_item(&entity_type, &entity_id, title, body, bot_id, updated_at);
            ranked.insert((entity_type, entity_id), (score, item));
        }

        // 2. Exact/prefix title matches (up to 24) to ensure short or exact titles never miss the 512 window
        let like_pattern = format!("{}%", escape_like(&norm_lower));
        let title_rows = sqlx::query(
            r#"
            SELECT sd.entity_type, sd.entity_id, sd.bot_id, sd.title, sd.body, sd.updated_at
            FROM search_documents sd
            LEFT JOIN bots b ON b.id = sd.bot_id
            LEFT JOIN channels c ON sd.entity_type = 'channel' AND c.id::text = sd.entity_id
            LEFT JOIN channel_messages cm ON sd.entity_type = 'message' AND cm.id::text = sd.entity_id
            LEFT JOIN channels mc ON mc.id = cm.channel_id
            WHERE ($1::text[] IS NULL OR sd.entity_type = ANY($1))
              AND lower(sd.title) LIKE $2 ESCAPE '\'
              AND (
                  sd.bot_id IS NULL
                  OR (
                      b.id IS NOT NULL
                      AND b.archived_at IS NULL
                      AND COALESCE((b.preferences->>'isSubagent')::boolean, false) = false
                      AND (NOT $3 OR (b.owner_user_id = $4 AND b.enterprise_lifecycle = 'active'))
                  )
              )
              AND (NOT $3 OR sd.owner_id = $4)
              AND (sd.entity_type <> 'channel' OR (c.id IS NOT NULL AND c.archived_at IS NULL AND c.kind <> 'agent_dm' AND ($6::bool OR c.kind <> 'bot_side_chat')))
              AND (sd.entity_type <> 'message' OR (mc.id IS NOT NULL AND mc.archived_at IS NULL AND mc.kind <> 'agent_dm' AND ($6::bool OR mc.kind <> 'bot_side_chat')))
            ORDER BY (lower(sd.title) = $5) DESC, sd.updated_at DESC
            LIMIT 24
            "#,
        )
        .bind(&type_filter)
        .bind(&like_pattern)
        .bind(is_enterprise)
        .bind(&auth.user_id)
        .bind(&norm_lower)
        .bind(supports_parallel_tasks)
        .fetch_all(&state.pool)
        .await?;

        for r in title_rows {
            let entity_type: String = r.try_get("entity_type")?;
            let entity_id: String = r.try_get("entity_id")?;
            let title: String = r.try_get("title")?;
            let body: String = r.try_get("body")?;
            let bot_id: Option<Uuid> = r.try_get("bot_id")?;
            let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
            let boost = title_match_boost(&title, &norm_lower);

            let key = (entity_type.clone(), entity_id.clone());
            ranked
                .entry(key)
                .and_modify(|(score, _)| {
                    if boost > *score {
                        *score = boost;
                    }
                })
                .or_insert_with(|| {
                    (
                        boost,
                        to_search_item(&entity_type, &entity_id, title, body, bot_id, updated_at),
                    )
                });
        }
    } else if !category.is_empty() && category != "all" {
        // Non-empty non-message category browse when `q` is empty
        let browse_rows = sqlx::query(
            r#"
            SELECT sd.entity_type, sd.entity_id, sd.bot_id, sd.title, sd.body, sd.updated_at
            FROM search_documents sd
            LEFT JOIN bots b ON b.id = sd.bot_id
            LEFT JOIN channels c ON sd.entity_type = 'channel' AND c.id::text = sd.entity_id
            LEFT JOIN channel_messages cm ON sd.entity_type = 'message' AND cm.id::text = sd.entity_id
            LEFT JOIN channels mc ON mc.id = cm.channel_id
            WHERE ($1::text[] IS NULL OR sd.entity_type = ANY($1))
              AND (
                  sd.bot_id IS NULL
                  OR (
                      b.id IS NOT NULL
                      AND b.archived_at IS NULL
                      AND COALESCE((b.preferences->>'isSubagent')::boolean, false) = false
                      AND (NOT $2 OR (b.owner_user_id = $3 AND b.enterprise_lifecycle = 'active'))
                  )
              )
              AND (NOT $2 OR sd.owner_id = $3)
              AND (sd.entity_type <> 'channel' OR (c.id IS NOT NULL AND c.archived_at IS NULL AND c.kind <> 'agent_dm' AND ($4::bool OR c.kind <> 'bot_side_chat')))
              AND (sd.entity_type <> 'message' OR (mc.id IS NOT NULL AND mc.archived_at IS NULL AND mc.kind <> 'agent_dm' AND ($4::bool OR mc.kind <> 'bot_side_chat')))
            ORDER BY sd.updated_at DESC
            LIMIT 24
            "#,
        )
        .bind(&type_filter)
        .bind(is_enterprise)
        .bind(&auth.user_id)
        .bind(supports_parallel_tasks)
        .fetch_all(&state.pool)
        .await?;

        for r in browse_rows {
            let entity_type: String = r.try_get("entity_type")?;
            let entity_id: String = r.try_get("entity_id")?;
            let title: String = r.try_get("title")?;
            let body: String = r.try_get("body")?;
            let bot_id: Option<Uuid> = r.try_get("bot_id")?;
            let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
            ranked.insert(
                (entity_type.clone(), entity_id.clone()),
                (
                    1.0,
                    to_search_item(&entity_type, &entity_id, title, body, bot_id, updated_at),
                ),
            );
        }
    }

    let mut results: Vec<(f64, SearchResultItem)> = ranked.into_values().collect();
    results.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.created_at.cmp(&a.1.created_at))
    });
    let final_items: Vec<SearchResultItem> = results
        .into_iter()
        .take(MAX_RETURNED_RESULTS)
        .map(|(_, item)| item)
        .collect();

    Ok(build_search_response(normalized, final_items, started))
}

fn title_match_boost(title: &str, query_lower: &str) -> f64 {
    if query_lower.is_empty() {
        return 0.0;
    }
    let t_lower = title.to_lowercase();
    if t_lower == query_lower {
        4.0
    } else if t_lower.starts_with(query_lower) {
        1.5
    } else {
        0.0
    }
}

fn escape_like(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn to_search_item(
    entity_type: &str,
    entity_id: &str,
    title: String,
    body: String,
    bot_id: Option<Uuid>,
    updated_at: DateTime<Utc>,
) -> SearchResultItem {
    let subtitle: String = body.chars().take(180).collect();
    let (channel_id, message_id, url) = match entity_type {
        "channel" => (Some(entity_id.to_owned()), None, None),
        "message" => (None, Some(entity_id.to_owned()), None),
        "link" => (None, None, Some(body.trim().to_owned())),
        _ => (None, None, None),
    };
    SearchResultItem {
        id: entity_id.to_owned(),
        kind: entity_type.to_owned(),
        title,
        subtitle,
        channel_id,
        message_id,
        bot_id,
        url,
        created_at: updated_at,
    }
}

fn build_search_response(
    query: String,
    results: Vec<SearchResultItem>,
    started: Instant,
) -> Response {
    let dur_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut resp = (
        StatusCode::OK,
        Json(json!({
            "query": query,
            "results": results,
        })),
    )
        .into_response();
    if let Ok(val) = HeaderValue::from_str(&format!("search;dur={dur_ms:.2}")) {
        resp.headers_mut()
            .insert(HeaderName::from_static("server-timing"), val);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_builds_prefix_tsquery() {
        let q = normalize_search_query("  Release-0916  A  plan ");
        assert_eq!(q, "Release-0916  A  plan");
        let tsq = build_prefix_tsquery(&q).unwrap();
        assert_eq!(tsq, "release:* & 0916:* & a & plan:*");

        // Cap at 8 tokens
        let many = "one two three four five six seven eight nine ten";
        let tsq2 = build_prefix_tsquery(&normalize_search_query(many)).unwrap();
        assert_eq!(tsq2.split(" & ").count(), 8);
    }
}

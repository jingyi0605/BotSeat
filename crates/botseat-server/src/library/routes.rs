//! HTTP REST routes for Materials Space (`FP-045`):
//! `/api/v0/library/{entries,entries/recent,files,preferences}` & entry actions.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{BotStatus, LibraryEntryKind, LibraryOrigin, SettingsNamespace};
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::{
    LibraryCursor, LibraryOutcomeLink, OutcomeLinkRelation, derive_library_system_tags,
    validate_and_normalize_custom_tags,
};
use botseat_core::models::LibraryEntry;
use botseat_core::outcome::OutcomeErrors;
use botseat_db::{
    IdentityRepo, LibraryQuery, LibraryRepo, OutcomeRepo, Spec005BotRepo, Spec005ChatRepo,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::library::output_file::materialize_output_into_asset;
use crate::outcome::memory_sync::{sync_note_library_in_tx, sync_note_memory_in_tx};
use crate::outcome::owner::{outcome_write_idempotent, require_outcome_owner};
use crate::state::AppState;

// ============================================================================
// Request / Query DTOs
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryEntriesParams {
    pub scope: Option<String>,
    pub tag: Option<String>,
    pub tags: Option<String>,
    pub q: Option<String>,
    pub bot_id: Option<Uuid>,
    pub outcome_id: Option<Uuid>,
    pub include_child_outcomes: Option<bool>,
    pub sort: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRecentParams {
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPreferencesPayload {
    pub hidden_bot_ids: Vec<Uuid>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryUploadAttachment {
    pub sha256: Option<String>,
    pub asset_ref: Option<String>,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryUploadRequest {
    pub attachments: Vec<LibraryUploadAttachment>,
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub link_outcome_ids: Vec<Uuid>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryUpdateTagsRequest {
    pub tags: Vec<String>,
    pub expected_revision: Option<i32>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPinRequest {
    pub pinned: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryMutationRequest {
    pub client_request_id: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryAddLinkRequest {
    pub outcome_id: Uuid,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryForwardRequest {
    pub target_bot_id: Uuid,
    pub note: Option<String>,
}

// ============================================================================
// Helpers
// ============================================================================

async fn load_hidden_bot_ids(state: &AppState, owner_id: &str) -> ApiResult<Vec<Uuid>> {
    let id_repo = IdentityRepo::new(state.pool.clone());
    let Some(setting) = id_repo
        .get_setting(SettingsNamespace::LibraryPreferences)
        .await?
    else {
        return Ok(Vec::new());
    };
    let raw = setting
        .value
        .get("byOwner")
        .and_then(|m| m.get(owner_id))
        .and_then(|o| o.get("hiddenBotIds"))
        .or_else(|| setting.value.get("hiddenBotIds"));
    let ids = raw
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect()
        })
        .unwrap_or_default();
    Ok(ids)
}

async fn require_library_entry_owner(
    state: &AppState,
    auth: &AuthContext,
    entry_id: Uuid,
) -> ApiResult<LibraryEntry> {
    let repo = LibraryRepo::new(state.pool.clone());
    let entry = repo
        .get_entry(entry_id)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::library_entry_not_found()))?;
    if entry.owner_id != auth.user_id {
        return Err(ApiError::from(OutcomeErrors::library_entry_not_found()));
    }
    Ok(entry)
}

fn entry_to_json(e: &LibraryEntry) -> Value {
    json!({
        "id": e.id,
        "ownerId": e.owner_id,
        "botId": e.bot_id,
        "kind": e.kind.as_str(),
        "sourceKind": e.source_kind,
        "origin": e.origin.as_str(),
        "dedupeKey": e.dedupe_key,
        "title": e.title,
        "searchSnippet": e.search_snippet,
        "assetSha256": e.asset_sha256,
        "assetRef": e.asset_sha256.as_ref().map(|s| format!("asset:{s}")),
        "fileName": e.file_name,
        "mimeType": e.mime_type,
        "pinned": e.pinned,
        "lastOpenedAt": e.last_opened_at,
        "systemTags": e.system_tags,
        "customTags": e.custom_tags,
        "outcomeLinks": e.outcome_links,
        "trashedAt": e.trashed_at,
        "trashPurgeAt": e.trash_purge_at,
        "archivedAt": e.archived_at,
        "archivePurgeAt": e.archive_purge_at,
        "createdAt": e.created_at,
        "updatedAt": e.updated_at,
    })
}

// ============================================================================
// Handlers
// ============================================================================

/// `GET /api/v0/library/entries`
pub async fn list_library_entries_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<LibraryEntriesParams>,
) -> ApiResult<Response> {
    let scope = q.scope.unwrap_or_else(|| "all".to_owned());
    if !matches!(
        scope.as_str(),
        "all" | "notes" | "user_sent" | "bot_sent" | "archived" | "trash"
    ) {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "scope must be one of all, notes, user_sent, bot_sent, archived, trash",
        )));
    }
    let sort = q.sort.unwrap_or_else(|| "recent".to_owned());
    if !matches!(sort.as_str(), "recent" | "created" | "opened") {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "sort must be one of recent, created, opened",
        )));
    }
    if let Some(lim) = q.limit
        && !(1..=100).contains(&lim)
    {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "limit must be between 1 and 100",
        )));
    }

    let cursor = match q.cursor.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(LibraryCursor::decode(raw.trim())?),
        _ => None,
    };

    let mut tags = Vec::new();
    if let Some(t) = q.tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(t.to_owned());
    }
    if let Some(ts) = q.tags.as_deref() {
        for t in ts.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            tags.push(t.to_owned());
        }
    }

    let hidden_bot_ids = load_hidden_bot_ids(&state, &auth.user_id).await?;
    let repo = LibraryRepo::new(state.pool.clone());
    let page = repo
        .list_entries(&LibraryQuery {
            owner_id: auth.user_id.clone(),
            scope,
            tags,
            q: q.q,
            bot_id: q.bot_id,
            outcome_id: q.outcome_id,
            include_child_outcomes: q.include_child_outcomes.unwrap_or(false),
            hidden_bot_ids: hidden_bot_ids.clone(),
            sort,
            cursor,
            limit: q.limit.unwrap_or(30),
        })
        .await?;

    let items: Vec<Value> = page.items.iter().map(entry_to_json).collect();
    Ok((
        StatusCode::OK,
        Json(json!({
            "items": items,
            "nextCursor": page.next_cursor,
            "facets": page.facets,
            "scopeCounts": page.scope_counts,
            "hiddenBotIds": hidden_bot_ids,
        })),
    )
        .into_response())
}

/// `GET /api/v0/library/entries/recent`
pub async fn list_library_recent_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<LibraryRecentParams>,
) -> ApiResult<Response> {
    let limit = q.limit.unwrap_or(15);
    if !(1..=50).contains(&limit) {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "limit must be between 1 and 50",
        )));
    }
    let repo = LibraryRepo::new(state.pool.clone());
    let items: Vec<Value> = repo
        .list_recent(&auth.user_id, limit)
        .await?
        .iter()
        .map(entry_to_json)
        .collect();
    Ok((StatusCode::OK, Json(json!({ "items": items }))).into_response())
}

/// `GET /api/v0/library/preferences`
pub async fn get_library_preferences_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Response> {
    let hidden = load_hidden_bot_ids(&state, &auth.user_id).await?;
    Ok((StatusCode::OK, Json(json!({ "hiddenBotIds": hidden }))).into_response())
}

/// `PUT /api/v0/library/preferences`
pub async fn put_library_preferences_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<LibraryPreferencesPayload>,
) -> ApiResult<Response> {
    let mut unique = BTreeSet::new();
    let mut deduped = Vec::new();
    for bid in req.hidden_bot_ids {
        if unique.insert(bid) {
            deduped.push(bid);
        }
    }
    if deduped.len() > 200 {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "hiddenBotIds exceeds maximum of 200 entries",
        )));
    }

    let id_repo = IdentityRepo::new(state.pool.clone());
    let mut current_val = id_repo
        .get_setting(SettingsNamespace::LibraryPreferences)
        .await?
        .map(|s| s.value)
        .unwrap_or_else(|| json!({}));
    if let Some(obj) = current_val.as_object_mut() {
        let by_owner = obj.entry("byOwner".to_owned()).or_insert_with(|| json!({}));
        if let Some(map) = by_owner.as_object_mut() {
            map.insert(auth.user_id.clone(), json!({ "hiddenBotIds": deduped }));
        }
    }
    let _ = id_repo
        .upsert_setting(SettingsNamespace::LibraryPreferences, &current_val)
        .await?;

    Ok((StatusCode::OK, Json(json!({ "hiddenBotIds": deduped }))).into_response())
}

/// `POST /api/v0/library/files` — direct upload indexing (locks assets, sets `source_kind = direct_upload`).
pub async fn upload_library_files_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<LibraryUploadRequest>,
) -> ApiResult<Response> {
    if req.attachments.is_empty() || req.attachments.len() > 20 {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "attachments must contain between 1 and 20 items",
        )));
    }
    if req.link_outcome_ids.len() > 20 {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "linkOutcomeIds supports at most 20 outcomes",
        )));
    }
    let custom_tags = validate_and_normalize_custom_tags(&req.tags)?;

    // Validate all linked outcomes belong to the caller
    for &oid in &req.link_outcome_ids {
        let _ = require_outcome_owner(&state, &auth, oid).await?;
    }

    let mut shas = Vec::with_capacity(req.attachments.len());
    for att in &req.attachments {
        let sha = att
            .sha256
            .as_deref()
            .or_else(|| {
                att.asset_ref
                    .as_deref()
                    .and_then(|r| r.strip_prefix("asset:"))
            })
            .ok_or_else(|| {
                ApiError::from(OutcomeErrors::invalid_request(
                    "Each attachment requires sha256 or assetRef ('asset:<64hex>')",
                ))
            })?;
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ApiError::from(OutcomeErrors::invalid_request(format!(
                "Invalid SHA-256 '{sha}'"
            ))));
        }
        shas.push(sha.to_owned());
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("library:upload:{}", auth.user_id);

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_and_retain_assets_in_tx(&mut tx, &shas).await?;

            let now = Utc::now();
            let links: Vec<LibraryOutcomeLink> = req
                .link_outcome_ids
                .iter()
                .map(|&oid| LibraryOutcomeLink {
                    outcome_id: oid,
                    relation: OutcomeLinkRelation::Manual,
                })
                .collect();
            let links_json = serde_json::to_value(&links).unwrap_or_else(|_| json!([]));

            let mut created = Vec::with_capacity(req.attachments.len());
            for (att, sha) in req.attachments.iter().zip(shas.iter()) {
                let asset_row =
                    sqlx::query("SELECT original_name, mime_type FROM assets WHERE sha256 = $1")
                        .bind(sha)
                        .fetch_one(&mut *tx)
                        .await?;
                let orig_name: Option<String> = asset_row.try_get("original_name")?;
                let db_mime: String = asset_row.try_get("mime_type")?;

                let file_name = att.file_name.clone().or(orig_name);
                let mime_type = att.mime_type.clone().unwrap_or(db_mime);
                let title = att
                    .title
                    .clone()
                    .or_else(|| file_name.clone())
                    .unwrap_or_else(|| format!("File {}", &sha[..8]));
                let sys_tags = derive_library_system_tags(
                    Some(&mime_type),
                    file_name.as_deref(),
                    "direct_upload",
                    !links.is_empty(),
                );

                let entry_id = new_uuid_v7();
                let inserted = LibraryRepo::upsert_or_merge_in_tx(
                    &mut tx,
                    &LibraryEntry {
                        id: entry_id,
                        owner_id: auth.user_id.clone(),
                        bot_id: req.bot_id,
                        kind: LibraryEntryKind::File,
                        source_kind: "direct_upload".to_owned(),
                        origin: LibraryOrigin::User,
                        // Direct uploads maintain independent lifecycle via `upload:<id>`
                        dedupe_key: Some(format!("upload:{entry_id}")),
                        title,
                        search_snippet: None,
                        asset_sha256: Some(sha.clone()),
                        file_name,
                        mime_type: Some(mime_type),
                        pinned: false,
                        last_opened_at: None,
                        system_tags: sys_tags,
                        custom_tags: custom_tags.clone(),
                        outcome_links: links_json.clone(),
                        trashed_at: None,
                        trash_purge_at: None,
                        archived_at: None,
                        archive_purge_at: None,
                        created_at: now,
                        updated_at: now,
                    },
                )
                .await?;
                created.push(entry_to_json(&inserted));
            }

            tx.commit().await?;
            Ok((StatusCode::CREATED, json!({ "items": created })))
        },
    )
    .await
}

/// `PATCH /api/v0/library/entries/:eid` — update custom tags (rejects `sys:`, archived, and trashed entries).
pub async fn patch_library_entry_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
    Json(req): Json<LibraryUpdateTagsRequest>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.archived_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_archived()));
    }
    if entry.trashed_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_trashed()));
    }
    let clean_tags = validate_and_normalize_custom_tags(&req.tags)?;

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("library:patch:{eid}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let repo = LibraryRepo::new(state.pool.clone());
            let updated = repo.update_custom_tags(eid, &clean_tags).await?;
            Ok((StatusCode::OK, entry_to_json(&updated)))
        },
    )
    .await
}

/// `POST /api/v0/library/entries/:eid/materialize` — materialize an `outcome_output` entry on demand.
pub async fn materialize_library_entry_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.source_kind != "outcome_output" {
        return Err(ApiError::from(
            OutcomeErrors::library_materialize_not_allowed(),
        ));
    }
    let output_id = entry
        .dedupe_key
        .as_deref()
        .and_then(|k| k.strip_prefix("output:"))
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| ApiError::from(OutcomeErrors::output_not_found()))?;

    let o_repo = OutcomeRepo::new(state.pool.clone());
    let output = o_repo
        .get_output(output_id)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::output_not_found()))?;

    let sha = materialize_output_into_asset(&state, &auth.user_id, &output).await?;
    let lib_repo = LibraryRepo::new(state.pool.clone());
    let updated = lib_repo.set_entry_asset_sha256(eid, &sha).await?;
    Ok((StatusCode::OK, Json(entry_to_json(&updated))).into_response())
}

/// `POST /api/v0/library/entries/:eid/pin`
pub async fn pin_library_entry_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
    Json(req): Json<LibraryPinRequest>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.archived_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_archived()));
    }
    if entry.trashed_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_trashed()));
    }
    let repo = LibraryRepo::new(state.pool.clone());
    let updated = repo.set_pinned(eid, req.pinned).await?;
    Ok((StatusCode::OK, Json(entry_to_json(&updated))).into_response())
}

/// `POST /api/v0/library/entries/:eid/open`
pub async fn open_library_entry_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.archived_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_archived()));
    }
    let repo = LibraryRepo::new(state.pool.clone());
    let last_opened = repo.record_open(eid).await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "lastOpenedAt": last_opened })),
    )
        .into_response())
}

/// `POST /api/v0/library/entries/:eid/trash`
pub async fn trash_library_entry_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
    _body: Option<Json<LibraryMutationRequest>>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.archived_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_archived()));
    }
    let mut tx = state.pool.begin().await?;

    let updated = if entry.kind == LibraryEntryKind::Note
        && let Some(oid_str) = entry
            .dedupe_key
            .as_deref()
            .and_then(|k| k.strip_prefix("note:"))
        && let Ok(oid) = Uuid::parse_str(oid_str)
    {
        OutcomeRepo::lock_outcome_in_tx(&mut tx, oid).await?;
        if let Some(mut note) = OutcomeRepo::get_outcome_in_tx(&mut tx, oid).await? {
            note.status = "archived".to_owned();
            note.archived_at = Some(Utc::now());
            let saved = OutcomeRepo::save_outcome_in_tx(&mut tx, &note, None).await?;
            sync_note_memory_in_tx(&mut tx, &saved).await?;
            sync_note_library_in_tx(&mut tx, &saved).await?;
        }
        LibraryRepo::set_trashed_in_tx(&mut tx, eid, true).await?
    } else {
        LibraryRepo::set_trashed_in_tx(&mut tx, eid, true).await?
    };

    tx.commit().await?;
    Ok((StatusCode::OK, Json(entry_to_json(&updated))).into_response())
}

/// `POST /api/v0/library/entries/:eid/restore`
pub async fn restore_library_entry_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
    _body: Option<Json<LibraryMutationRequest>>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.archived_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_archived()));
    }
    let mut tx = state.pool.begin().await?;

    let updated = if entry.kind == LibraryEntryKind::Note
        && let Some(oid_str) = entry
            .dedupe_key
            .as_deref()
            .and_then(|k| k.strip_prefix("note:"))
        && let Ok(oid) = Uuid::parse_str(oid_str)
    {
        // Req 8.5: restores BOTH `archived` AND `cancelled` notes back to `active` & rebuilds memory!
        OutcomeRepo::lock_outcome_in_tx(&mut tx, oid).await?;
        if let Some(mut note) = OutcomeRepo::get_outcome_in_tx(&mut tx, oid).await? {
            note.status = "active".to_owned();
            note.archived_at = None;
            let saved = OutcomeRepo::save_outcome_in_tx(&mut tx, &note, None).await?;
            sync_note_memory_in_tx(&mut tx, &saved).await?;
            sync_note_library_in_tx(&mut tx, &saved).await?;
        }
        LibraryRepo::set_trashed_in_tx(&mut tx, eid, false).await?
    } else {
        LibraryRepo::set_trashed_in_tx(&mut tx, eid, false).await?
    };

    tx.commit().await?;
    Ok((StatusCode::OK, Json(entry_to_json(&updated))).into_response())
}

/// `POST /api/v0/library/entries/:eid/forward` — forward a library file (including archived files)
/// to another active owned bot's DM channel and create an independent active copy in that bot's library.
pub async fn forward_library_entry_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
    Json(req): Json<LibraryForwardRequest>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.trashed_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_trashed()));
    }
    if entry.kind != LibraryEntryKind::File {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Only file library entries can be forwarded to another bot",
        )));
    }

    // Materialize unmaterialized `outcome_output` files on demand so archived deliverables
    // can always be forwarded without failing on NULL `asset_sha256`.
    let sha256 = if let Some(sha) = entry.asset_sha256.clone() {
        sha
    } else if entry.source_kind == "outcome_output" {
        let output_id = entry
            .dedupe_key
            .as_deref()
            .and_then(|k| k.strip_prefix("output:"))
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| ApiError::from(OutcomeErrors::output_not_found()))?;
        let o_repo = OutcomeRepo::new(state.pool.clone());
        let output = o_repo
            .get_output(output_id)
            .await?
            .ok_or_else(|| ApiError::from(OutcomeErrors::output_not_found()))?;
        let sha = materialize_output_into_asset(&state, &auth.user_id, &output).await?;
        let lib_repo = LibraryRepo::new(state.pool.clone());
        let _ = lib_repo.set_entry_asset_sha256(eid, &sha).await?;
        sha
    } else {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Library file has no materialized asset to forward",
        )));
    };

    let target_bot = crate::spec005::bots::load_owned_bot(&state, &auth, req.target_bot_id).await?;
    if target_bot.status == BotStatus::Archived || target_bot.archived_at.is_some() {
        return Err(ApiError::conflict(
            "target_bot_archived",
            "Cannot forward files to an archived bot",
        ));
    }

    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let dm_channel_id = bot_repo
        .find_primary_dm_channel(target_bot.id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found("bot_dm_not_found", "Target bot direct channel not found")
        })?;

    // Step 1: Lock and retain the asset + create the independent active target library entry
    // BEFORE sending the DM message so a concurrent 7-day purge cannot race and leave a dangling attachment.
    let now = Utc::now();
    let new_entry_id = new_uuid_v7();
    let mut tx = state.pool.begin().await?;
    OutcomeRepo::lock_and_retain_assets_in_tx(&mut tx, std::slice::from_ref(&sha256)).await?;
    let asset_row =
        sqlx::query("SELECT byte_size, mime_type, original_name FROM assets WHERE sha256 = $1")
            .bind(&sha256)
            .fetch_one(&mut *tx)
            .await?;
    let byte_size: i64 = asset_row.try_get("byte_size")?;
    let db_mime: String = asset_row.try_get("mime_type")?;
    let orig_name: Option<String> = asset_row.try_get("original_name")?;

    let file_name = entry
        .file_name
        .clone()
        .or(orig_name)
        .unwrap_or_else(|| entry.title.clone());
    let mime_type = entry.mime_type.clone().unwrap_or(db_mime);
    let sys_tags = derive_library_system_tags(
        Some(&mime_type),
        Some(&file_name),
        "forwarded_archive",
        false,
    );

    let forwarded_entry = LibraryRepo::upsert_or_merge_in_tx(
        &mut tx,
        &LibraryEntry {
            id: new_entry_id,
            owner_id: auth.user_id.clone(),
            bot_id: Some(target_bot.id),
            kind: LibraryEntryKind::File,
            source_kind: "forwarded_archive".to_owned(),
            origin: LibraryOrigin::User,
            dedupe_key: Some(format!(
                "forward:{}:{}:{}",
                entry.id, target_bot.id, new_entry_id
            )),
            title: file_name.clone(),
            search_snippet: None,
            asset_sha256: Some(sha256.clone()),
            file_name: Some(file_name.clone()),
            mime_type: Some(mime_type.clone()),
            pinned: false,
            last_opened_at: None,
            system_tags: sys_tags,
            custom_tags: Vec::new(),
            outcome_links: json!([]),
            trashed_at: None,
            trash_purge_at: None,
            archived_at: None,
            archive_purge_at: None,
            created_at: now,
            updated_at: now,
        },
    )
    .await?;
    tx.commit().await?;

    // Step 2: Deliver the message + attachment to the target bot's DM channel
    let content = req
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("转发已归档文件：{file_name}"));

    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let forward_client_id = format!("forward-{}-{}", eid, new_entry_id);
    let send_res = chat_repo
        .send_user_message_atomic(
            dm_channel_id,
            &content,
            Some(&forward_client_id),
            None,
            Some(json!({
                "forwardedFromLibraryEntryId": entry.id,
                "attachments": [{
                    "sha256": sha256,
                    "fileName": file_name,
                    "mimeType": mime_type,
                    "byteSize": byte_size,
                }],
            })),
        )
        .await?;

    state.wakeup.notify();
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "channelId": dm_channel_id,
            "messageId": send_res.message.id,
            "targetBotId": target_bot.id,
            "entry": entry_to_json(&forwarded_entry),
        })),
    )
        .into_response())
}

/// `DELETE /api/v0/library/entries/:eid` — strictly allows ONLY trashed `direct_upload` files.
pub async fn delete_library_entry_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
) -> ApiResult<Response> {
    let repo = LibraryRepo::new(state.pool.clone());
    repo.hard_delete_trashed_direct_upload(&auth.user_id, eid)
        .await?;
    Ok((StatusCode::OK, Json(json!({ "deleted": true }))).into_response())
}

/// `POST /api/v0/library/entries/:eid/links`
pub async fn add_library_entry_link_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(eid): Path<Uuid>,
    Json(req): Json<LibraryAddLinkRequest>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.archived_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_archived()));
    }
    let _ = require_outcome_owner(&state, &auth, req.outcome_id).await?;
    let repo = LibraryRepo::new(state.pool.clone());
    let updated = repo.add_manual_link(eid, req.outcome_id).await?;
    Ok((StatusCode::OK, Json(entry_to_json(&updated))).into_response())
}

/// `DELETE /api/v0/library/entries/:eid/links/:oid`
pub async fn delete_library_entry_link_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((eid, oid)): Path<(Uuid, Uuid)>,
) -> ApiResult<Response> {
    let entry = require_library_entry_owner(&state, &auth, eid).await?;
    if entry.archived_at.is_some() {
        return Err(ApiError::from(OutcomeErrors::library_entry_archived()));
    }
    let repo = LibraryRepo::new(state.pool.clone());
    let updated = repo.remove_manual_link(eid, oid).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "removed": true,
            "entry": entry_to_json(&updated),
        })),
    )
        .into_response())
}

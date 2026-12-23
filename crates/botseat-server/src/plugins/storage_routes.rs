//! Spec 017 HTTP control-plane routes for storage bot-access grants (Task 2.4)
//! and owner file browsing, thumbnails, and streaming import (Stage 4).

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{BotStatus, PluginConnectionStatus};
use botseat_core::storage::{
    StorageBotGrant, StorageListResult, StoragePermission, StorageScope,
    normalize_storage_permissions,
};
use botseat_db::{Spec005BotRepo, Spec010PluginRepo};
use botseat_plugins::storage::{
    MAX_STORAGE_THUMBNAIL_BYTES, StorageFetchParams, StorageListParams, StorageSearchParams,
    StorageThumbnailSource,
};
use botseat_plugins::url_guard::validate_ssrf_safe_url_with_dns;
use chrono::Utc;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::ensure_connection_owner;
use crate::plugins::storage_service::{
    build_storage_provider, map_storage_core_error, resolve_effective_storage_def,
    stream_transfer_source_to_asset_store,
};
use crate::state::AppState;

/// Chat-layer upload bounds (`Spec 012` & `Spec 017` I1):
/// Kept independent from `AssetStore` generic limits (50 MiB image / 200 MiB general).
const MAX_CHAT_IMPORT_ITEMS: usize = 20;
const MAX_CHAT_IMPORT_CONCURRENCY: usize = 3;
const MAX_CHAT_FILE_OR_IMAGE_BYTES: u64 = 25 * 1024 * 1024;
const MAX_CHAT_VIDEO_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageBotGrantInput {
    pub bot_id: Uuid,
    #[serde(default)]
    pub permissions: Vec<StoragePermission>,
    #[serde(default)]
    pub allowed_scopes: Vec<StorageScope>,
    #[serde(default = "default_true")]
    pub require_write_approval: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceBotAccessRequest {
    #[serde(default)]
    pub grants: Vec<StorageBotGrantInput>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchBotAccessRequest {
    #[serde(default)]
    pub permissions: Vec<StoragePermission>,
    #[serde(default)]
    pub allowed_scopes: Vec<StorageScope>,
    #[serde(default = "default_true")]
    pub require_write_approval: bool,
}

fn default_true() -> bool {
    true
}

async fn validate_owned_active_bot(
    state: &AppState,
    auth: &AuthContext,
    bot_id: Uuid,
) -> ApiResult<()> {
    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let bot = bot_repo.get_bot(bot_id).await?.ok_or_else(|| {
        ApiError::not_found("bot_not_found", format!("Bot '{bot_id}' does not exist"))
    })?;
    if bot.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "bot_owner_forbidden",
            "Cannot grant storage access to a bot owned by another user",
        ));
    }
    if bot.status != BotStatus::Active {
        return Err(ApiError::conflict(
            "bot_not_active",
            "Storage access can only be granted to active bots",
        ));
    }
    Ok(())
}

/// `GET /api/plugin-connections/{id}/storage/bot-access`
pub async fn get_storage_bot_access(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::InvokeTool,
    )?;
    let storage_def = resolve_effective_storage_def(&repo, &conn.plugin_key)
        .await
        .ok_or_else(|| {
            ApiError::bad_request(
                "storage_not_supported",
                format!(
                    "Plugin '{}' does not declare storage capabilities",
                    conn.plugin_key
                ),
            )
        })?;
    let caps = storage_def.effective_capabilities();
    let grants = repo.list_storage_bot_grants_for_connection(id).await?;
    Ok(Json(json!({
        "connectionId": id,
        "defaultPolicy": "deny",
        "scopedDirectoryGrant": caps.scoped_directory_grant,
        "capabilities": caps,
        "grants": grants,
    })))
}

/// `PUT /api/plugin-connections/{id}/storage/bot-access`
/// Atomically replaces all bot grants for this storage connection.
pub async fn put_storage_bot_access(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<ReplaceBotAccessRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::InvokeTool,
    )?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::ConfigureConnection,
    )?;
    let storage_def = resolve_effective_storage_def(&repo, &conn.plugin_key)
        .await
        .ok_or_else(|| {
            ApiError::bad_request(
                "storage_not_supported",
                format!(
                    "Plugin '{}' does not declare storage capabilities",
                    conn.plugin_key
                ),
            )
        })?;
    let caps = storage_def.effective_capabilities();

    let now = Utc::now();
    let mut normalized_grants = Vec::with_capacity(req.grants.len());
    for item in req.grants {
        validate_owned_active_bot(&state, &auth, item.bot_id).await?;
        let norm_perms = normalize_storage_permissions(&item.permissions);
        if norm_perms.is_empty() {
            continue;
        }
        if !item.allowed_scopes.is_empty() && !caps.scoped_directory_grant {
            return Err(ApiError::bad_request(
                "storage_scope_unsupported",
                "This storage connector does not support directory-level scope grants",
            ));
        }
        let norm_scopes: Vec<StorageScope> = item
            .allowed_scopes
            .iter()
            .map(StorageScope::normalized)
            .collect::<Result<_, _>>()?;
        normalized_grants.push(StorageBotGrant {
            connection_id: id,
            bot_id: item.bot_id,
            owner_user_id: auth.user_id.clone(),
            permissions: norm_perms,
            allowed_scopes: norm_scopes,
            require_write_approval: item.require_write_approval,
            created_at: now,
            updated_at: now,
        });
    }

    let saved = repo
        .replace_storage_bot_grants_for_connection(id, &auth.user_id, &normalized_grants)
        .await?;
    Ok(Json(json!({
        "connectionId": id,
        "defaultPolicy": "deny",
        "scopedDirectoryGrant": caps.scoped_directory_grant,
        "grants": saved,
    })))
}

/// `PATCH /api/plugin-connections/{id}/storage/bot-access/{bot_id}`
/// Atomically updates or revokes (empty permissions) a single bot's grant on this connection.
pub async fn patch_storage_bot_access(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, bot_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<PatchBotAccessRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::InvokeTool,
    )?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::ConfigureConnection,
    )?;
    let storage_def = resolve_effective_storage_def(&repo, &conn.plugin_key)
        .await
        .ok_or_else(|| {
            ApiError::bad_request(
                "storage_not_supported",
                format!(
                    "Plugin '{}' does not declare storage capabilities",
                    conn.plugin_key
                ),
            )
        })?;
    let caps = storage_def.effective_capabilities();

    let norm_perms = normalize_storage_permissions(&req.permissions);
    if !norm_perms.is_empty() {
        validate_owned_active_bot(&state, &auth, bot_id).await?;
        if !req.allowed_scopes.is_empty() && !caps.scoped_directory_grant {
            return Err(ApiError::bad_request(
                "storage_scope_unsupported",
                "This storage connector does not support directory-level scope grants",
            ));
        }
    }
    let norm_scopes: Vec<StorageScope> = req
        .allowed_scopes
        .iter()
        .map(StorageScope::normalized)
        .collect::<Result<_, _>>()?;

    let now = Utc::now();
    let grant = StorageBotGrant {
        connection_id: id,
        bot_id,
        owner_user_id: auth.user_id.clone(),
        permissions: norm_perms,
        allowed_scopes: norm_scopes,
        require_write_approval: req.require_write_approval,
        created_at: now,
        updated_at: now,
    };
    let updated = repo.upsert_storage_bot_grant(&grant).await?;
    let all_grants = repo.list_storage_bot_grants_for_connection(id).await?;
    Ok(Json(json!({
        "connectionId": id,
        "botId": bot_id,
        "grant": updated,
        "grants": all_grants,
        "capabilities": caps,
    })))
}

// -----------------------------------------------------------------------------
// Spec 017 Stage 4: Owner Storage Browse, Thumbnail Proxy & Streaming Import
// -----------------------------------------------------------------------------

async fn load_ready_owner_storage_provider(
    state: &AppState,
    auth: &AuthContext,
    connection_id: Uuid,
) -> ApiResult<(
    botseat_core::models::PluginConnection,
    botseat_plugins::manifest::ConnectorStorageDef,
    Box<dyn botseat_plugins::storage::StorageProvider>,
)> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(connection_id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, auth)?;
    state
        .plugins
        .check_policy(auth, Some(&conn.plugin_key), PluginPolicyAction::InvokeTool)?;
    if conn.status != PluginConnectionStatus::Ready {
        return Err(ApiError::conflict(
            "plugin_connection_not_ready",
            format!(
                "Storage connection '{}' is not ready (status: {})",
                conn.account_label, conn.status
            ),
        ));
    }
    let def = resolve_effective_storage_def(&repo, &conn.plugin_key)
        .await
        .ok_or_else(|| {
            ApiError::bad_request(
                "storage_not_supported",
                format!(
                    "Plugin '{}' does not declare storage capabilities",
                    conn.plugin_key
                ),
            )
        })?;
    let provider = build_storage_provider(state, &conn, &def, auth.space_type).await?;
    Ok((conn, def, provider))
}

/// `GET /api/plugin-connections/{id}/storage/roots`
pub async fn list_storage_roots(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let (_, _, provider) = load_ready_owner_storage_provider(&state, &auth, id).await?;
    let roots = provider
        .list_roots()
        .await
        .map_err(map_storage_core_error)?;
    Ok(Json(json!({ "roots": roots })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageEntriesQuery {
    pub root_id: Option<String>,
    pub parent_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
    #[serde(alias = "q")]
    pub query: Option<String>,
}

/// `GET /api/plugin-connections/{id}/storage/entries`
pub async fn list_storage_entries(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(q): Query<StorageEntriesQuery>,
) -> ApiResult<Json<Value>> {
    let (_, def, provider) = load_ready_owner_storage_provider(&state, &auth, id).await?;
    let caps = def.effective_capabilities();
    let limit = q.limit.unwrap_or(100).clamp(1, 200);
    let search_q = q.query.as_deref().map(str::trim).filter(|s| !s.is_empty());

    if let Some(search_term) = search_q
        && caps.search
    {
        let res = provider
            .search(StorageSearchParams {
                query: search_term.to_owned(),
                root_id: q.root_id.clone(),
                cursor: q.cursor.clone(),
                limit: Some(limit),
            })
            .await
            .map_err(map_storage_core_error)?;
        let wrapped = StorageListResult {
            root_id: q.root_id,
            parent_id: q.parent_id.unwrap_or_else(|| "/".to_owned()),
            breadcrumbs: Vec::new(),
            entries: res.entries,
            next_cursor: res.next_cursor,
            has_more: res.has_more,
        };
        return Ok(Json(
            serde_json::to_value(wrapped).unwrap_or_else(|_| json!({})),
        ));
    }

    let mut res = provider
        .list_entries(StorageListParams {
            root_id: q.root_id,
            parent_id: q.parent_id.unwrap_or_else(|| "/".to_owned()),
            cursor: q.cursor,
            limit: Some(limit),
            sort_by: q.sort_by,
            sort_order: q.sort_order,
        })
        .await
        .map_err(map_storage_core_error)?;

    if let Some(filter) = search_q {
        let lower = filter.to_lowercase();
        res.entries
            .retain(|e| e.name.to_lowercase().contains(&lower));
    }

    Ok(Json(
        serde_json::to_value(res).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageThumbnailQuery {
    pub item_id: String,
    pub root_id: Option<String>,
    pub size: Option<u32>,
}

/// `GET /api/plugin-connections/{id}/storage/thumbnail`
pub async fn get_storage_thumbnail(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(q): Query<StorageThumbnailQuery>,
) -> ApiResult<Response> {
    let (conn, _, provider) = load_ready_owner_storage_provider(&state, &auth, id).await?;
    let size = q.size.unwrap_or(256).clamp(32, 1024);
    let src = provider
        .get_thumbnail(q.root_id.as_deref(), &q.item_id, size)
        .await
        .map_err(map_storage_core_error)?;

    let (bytes, mime_type) = match src {
        StorageThumbnailSource::InlineBytes { bytes, mime_type } => (bytes, mime_type),
        StorageThumbnailSource::DownloadUrl {
            url,
            headers,
            mime_type,
        } => {
            let allow_priv = conn
                .config
                .get("allowPrivateEndpoint")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (validated, _) = validate_ssrf_safe_url_with_dns(&url, allow_priv).await?;
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| {
                    ApiError::unavailable(
                        "storage_upstream_error",
                        "Failed building thumbnail client",
                    )
                })?;
            let mut req_b = client.get(validated);
            for (k, v) in headers {
                req_b = req_b.header(k, v);
            }
            let resp = req_b.send().await.map_err(|_| {
                ApiError::unavailable("storage_upstream_error", "Failed fetching thumbnail")
            })?;
            if !resp.status().is_success() {
                return Err(ApiError::not_found(
                    "storage_item_not_found",
                    "Thumbnail not available",
                ));
            }
            let resp_mime = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let raw = resp.bytes().await.map_err(|_| {
                ApiError::unavailable("storage_upstream_error", "Failed reading thumbnail bytes")
            })?;
            if raw.len() > MAX_STORAGE_THUMBNAIL_BYTES {
                return Err(ApiError::payload_too_large(
                    "asset_too_large",
                    "Thumbnail exceeds 512 KiB limit",
                ));
            }
            (
                raw.to_vec(),
                mime_type
                    .or(resp_mime)
                    .unwrap_or_else(|| "image/png".to_owned()),
            )
        }
    };

    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_type)
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "private, max-age=300")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    resp.headers_mut().insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    Ok(resp)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageImportItemInput {
    pub client_item_id: Option<String>,
    pub root_id: Option<String>,
    pub item_id: String,
    pub name: Option<String>,
    pub export_mime_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageImportRequest {
    pub items: Vec<StorageImportItemInput>,
}

fn is_video_hint(name: Option<&str>, mime: Option<&str>) -> bool {
    if let Some(m) = mime
        && m.to_ascii_lowercase().starts_with("video/")
    {
        return true;
    }
    if let Some(n) = name {
        let l = n.to_ascii_lowercase();
        return l.ends_with(".mp4")
            || l.ends_with(".webm")
            || l.ends_with(".mov")
            || l.ends_with(".mkv")
            || l.ends_with(".m4v");
    }
    false
}

/// `POST /api/plugin-connections/{id}/storage/import`
/// Streams up to 20 selected remote files directly into `AssetStore` with concurrency=3
/// and chat-layer size limits (25 MiB file/image, 200 MiB video).
pub async fn import_storage_files(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<StorageImportRequest>,
) -> ApiResult<Json<Value>> {
    if req.items.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "At least one storage item is required for import",
        ));
    }
    if req.items.len() > MAX_CHAT_IMPORT_ITEMS {
        return Err(ApiError::bad_request(
            "too_many_attachments",
            format!("Maximum {MAX_CHAT_IMPORT_ITEMS} items per import batch"),
        ));
    }

    let (conn, _, provider) = load_ready_owner_storage_provider(&state, &auth, id).await?;
    let provider: std::sync::Arc<dyn botseat_plugins::storage::StorageProvider> =
        std::sync::Arc::from(provider);
    let allow_priv = conn
        .config
        .get("allowPrivateEndpoint")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let indexed_items: Vec<(usize, StorageImportItemInput)> =
        req.items.into_iter().enumerate().collect();

    let mut outcomes: Vec<(usize, Value)> = futures_util::stream::iter(indexed_items)
        .map(|(idx, item)| {
            let state = state.clone();
            let provider = std::sync::Arc::clone(&provider);
            async move {
                let client_item_id = item
                    .client_item_id
                    .clone()
                    .unwrap_or_else(|| format!("item-{idx}"));
                let limit = if is_video_hint(item.name.as_deref(), item.export_mime_type.as_deref())
                {
                    MAX_CHAT_VIDEO_BYTES
                } else {
                    MAX_CHAT_FILE_OR_IMAGE_BYTES
                };

                let fetch_res = provider
                    .fetch_file(StorageFetchParams {
                        root_id: item.root_id.clone(),
                        item_id: item.item_id.clone(),
                        export_mime_type: item.export_mime_type.clone(),
                        max_bytes: limit,
                    })
                    .await
                    .map_err(map_storage_core_error);

                let outcome = match fetch_res {
                    Ok(source) => {
                        match stream_transfer_source_to_asset_store(
                            &state,
                            source,
                            item.name.as_deref(),
                            limit,
                            allow_priv,
                        )
                        .await
                        {
                            Ok(asset) => json!({
                                "clientItemId": client_item_id,
                                "rootId": item.root_id,
                                "itemId": item.item_id,
                                "ok": true,
                                "asset": asset,
                            }),
                            Err(err) => {
                                let (code, message) = api_error_summary(&err);
                                json!({
                                    "clientItemId": client_item_id,
                                    "rootId": item.root_id,
                                    "itemId": item.item_id,
                                    "ok": false,
                                    "error": { "code": code, "message": message },
                                })
                            }
                        }
                    }
                    Err(err) => {
                        let (code, message) = api_error_summary(&err);
                        json!({
                            "clientItemId": client_item_id,
                            "rootId": item.root_id,
                            "itemId": item.item_id,
                            "ok": false,
                            "error": { "code": code, "message": message },
                        })
                    }
                };
                (idx, outcome)
            }
        })
        .buffer_unordered(MAX_CHAT_IMPORT_CONCURRENCY)
        .collect()
        .await;

    outcomes.sort_by_key(|(idx, _)| *idx);
    let results: Vec<Value> = outcomes.into_iter().map(|(_, v)| v).collect();
    Ok(Json(json!({ "results": results })))
}

fn api_error_summary(err: &ApiError) -> (String, String) {
    match err {
        ApiError::Core(c) => (c.code().to_owned(), c.message().to_owned()),
        ApiError::Custom { code, message, .. } => (code.clone(), message.clone()),
        ApiError::RangeNotSatisfiable { .. } => (
            "range_not_satisfiable".to_owned(),
            "Byte range not satisfiable".to_owned(),
        ),
    }
}

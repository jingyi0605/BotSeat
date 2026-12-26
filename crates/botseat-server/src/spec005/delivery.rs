//! Chat file delivery. Only the authenticated owner can claim a desktop request.
use super::{bots::load_owned_bot, documents};
use crate::host_bridge::{GrantAuthRequest, HostMachineGrantService};
use crate::{
    auth::AuthContext,
    error::{ApiError, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use botseat_core::{
    enums::{ChannelKind, HostDeviceKind, LibraryEntryKind, LibraryOrigin, MessageSenderKind},
    ids::new_uuid_v7,
    library::derive_library_system_tags,
    models::{Bot, Channel, ChannelMessage, LibraryEntry},
    sandbox::MAX_SANDBOX_CHAT_FILE_BYTES,
};
use botseat_db::{
    HostMachineGrantsRepo, LibraryRepo, RuntimeRepo, Spec005BotRepo, Spec005ChatRepo,
};
use chrono::Utc;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn invalid(reason: impl Into<String>) -> ApiError {
    ApiError::bad_request("invalid_document", reason)
}
fn stale() -> ApiError {
    ApiError::conflict(
        "job_unavailable",
        "Desktop job is no longer available on this device",
    )
}
fn denied() -> ApiError {
    ApiError::forbidden(
        "document_access_denied",
        "Document not available in this chat",
    )
}

pub(super) async fn send(
    state: &AppState,
    bot: &Bot,
    ch: &Channel,
    run: Option<Uuid>,
    args: &Value,
) -> ApiResult<Json<Value>> {
    let dm = ch.kind == ChannelKind::BotDm && ch.metadata["botId"] == bot.id.to_string();
    if !(dm
        || ch.kind == ChannelKind::Group
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id=$1 AND bot_id=$2)",
            )
            .bind(ch.id)
            .bind(bot.id)
            .fetch_one(&state.pool)
            .await?)
    {
        return Err(denied());
    }
    let name = args["fileName"]
        .as_str()
        .ok_or_else(|| invalid("Missing fileName"))?;
    documents::mime(name).map_err(invalid)?;
    let cid = args["clientId"].as_str().filter(|s| !s.is_empty());
    let chat = Spec005ChatRepo::new(state.pool.clone());
    if let Some(id) = cid
        && let Some(existing) = chat.get_message_by_client_id(ch.id, id).await?
        && existing.sender_bot_id == Some(bot.id)
    {
        return Ok(Json(json!({"ok":true,"message":existing,"duplicate":true})));
    }
    let (msg, duplicate) = if args["type"] == "desktop_job" {
        if !dm {
            return Err(denied());
        }
        let mut job = prepare_job(state, ch.id, bot, args).await?;
        // Derive the approval surface from the triggering message, never from model arguments.
        if !state.config.is_enterprise() && let Some(run) = run
            && sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT 1 FROM runs r JOIN channel_messages m ON m.id=r.user_message_id
                 WHERE r.id=$1 AND r.bot_id=$2 AND m.channel_id=$3 AND m.sender_kind='user'
                   AND m.metadata->>'clientPlatform'='web')"
            ).bind(run).bind(bot.id).bind(ch.id).fetch_one(&state.pool).await?
        {
            job["webApproval"] = json!(true);
        }
        chat.append_agent_message(
            ch.id,
            Some(bot.id),
            run,
            &format!("{} · {name}", job["engine"].as_str().unwrap_or_default()),
            cid,
            json!({"desktopJob":job}),
        )
        .await?
    } else {
        let input = args.clone();
        let data = tokio::task::spawn_blocking(move || {
            documents::generate(input["fileName"].as_str().unwrap_or_default(), &input)
        })
        .await
        .map_err(|e| invalid(e.to_string()))?
        .map_err(invalid)?;
        let file = Delivery {
            state,
            bot,
            channel: ch.id,
            group: !dm,
            name,
            mime_override: None,
            client_id: cid,
            run,
        };
        file.publish(data.into(), args["text"].as_str(), None)
            .await?
    };
    state.wakeup.notify();
    Ok(Json(json!({"ok":true,"message":msg,"duplicate":duplicate})))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InternalDeliverFileQuery {
    bot_id: Uuid,
    run_id: Option<Uuid>,
    file_name: String,
    client_id: Option<String>,
    text: Option<String>,
}

/// `POST /api/internal/channels/{channel_id}/deliver-file` (protected by `BOTSEAT_CONTROL_TOKEN`).
///
/// Streams raw file bytes (up to 100 MiB) read from a bot's active sandbox or cloud computer
/// directly into the chat channel, reusing the exact asset storage, attachment metadata,
/// idempotency, and Library indexing pipeline as `SendToUser(type='file')`.
pub(super) async fn deliver_internal_file(
    State(state): State<AppState>,
    Path(channel_id): Path<Uuid>,
    Query(query): Query<InternalDeliverFileQuery>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    if body.is_empty() {
        return Err(invalid("Cannot deliver an empty file"));
    }
    if body.len() as u64 > MAX_SANDBOX_CHAT_FILE_BYTES {
        return Err(ApiError::custom(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
            format!(
                "File exceeds the {} MiB chat delivery limit",
                MAX_SANDBOX_CHAT_FILE_BYTES / (1024 * 1024)
            ),
            false,
        ));
    }
    let name = query.file_name.trim();
    let mime = documents::mime_for_binary_delivery(name).map_err(invalid)?;

    let bot = Spec005BotRepo::new(state.pool.clone())
        .get_bot(query.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;

    if let Some(rid) = query.run_id {
        let auth_run = RuntimeRepo::new(state.pool.clone())
            .get_authoritative_run_context(rid)
            .await?
            .ok_or_else(|| {
                ApiError::forbidden("invalid_run_context", "Referenced runId does not exist")
            })?;
        if auth_run.bot_id != bot.id {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "runId does not belong to botId",
            ));
        }
        if let Some(auth_cid) = auth_run.channel_id
            && auth_cid != channel_id
        {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "channelId mismatches authoritative run channelId",
            ));
        }
        if auth_run.is_subagent
            || matches!(
                auth_run.origin.as_str(),
                "routine" | "curation" | "automation" | "voice_digest_silent"
            )
        {
            return Err(ApiError::forbidden(
                "foreground_required",
                "File delivery requires a foreground chat",
            ));
        }
    }

    let chat = Spec005ChatRepo::new(state.pool.clone());
    let ch = chat
        .get_channel(channel_id)
        .await?
        .ok_or_else(|| ApiError::not_found("channel_not_found", "Channel not found"))?;
    let dm = ch.kind == ChannelKind::BotDm && ch.metadata["botId"] == bot.id.to_string();
    if !(dm
        || ch.kind == ChannelKind::Group
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id=$1 AND bot_id=$2)",
            )
            .bind(ch.id)
            .bind(bot.id)
            .fetch_one(&state.pool)
            .await?)
    {
        return Err(denied());
    }

    let cid = query.client_id.as_deref().filter(|s| !s.is_empty());
    if let Some(id) = cid
        && let Some(existing) = chat.get_message_by_client_id(ch.id, id).await?
        && existing.sender_bot_id == Some(bot.id)
    {
        return Ok(Json(json!({"ok":true,"message":existing,"duplicate":true})));
    }

    let file = Delivery {
        state: &state,
        bot: &bot,
        channel: ch.id,
        group: !dm,
        name,
        mime_override: Some(mime),
        client_id: cid,
        run: query.run_id,
    };
    let (msg, duplicate) = file.publish(body, query.text.as_deref(), None).await?;
    state.wakeup.notify();
    Ok(Json(json!({"ok":true,"message":msg,"duplicate":duplicate})))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InternalAttachmentDownloadQuery {
    bot_id: Uuid,
    run_id: Option<Uuid>,
}

/// `GET /api/internal/channels/{channel_id}/attachments/{sha256}` (protected by `BOTSEAT_CONTROL_TOKEN`).
///
/// Streams raw bytes (up to 100 MiB) of an authorized channel attachment or bot library file
/// so the worker can materialize it into the bot's sandbox or cloud computer workspace.
pub(super) async fn download_internal_attachment(
    State(state): State<AppState>,
    Path((channel_id, raw_sha)): Path<(Uuid, String)>,
    Query(query): Query<InternalAttachmentDownloadQuery>,
) -> ApiResult<Response> {
    let sha = raw_sha.trim().to_ascii_lowercase();
    if sha.len() != 64 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(ApiError::bad_request(
            "invalid_asset_sha256",
            "Attachment download requires a valid 64-character hex assetSha256",
        ));
    }

    let bot = Spec005BotRepo::new(state.pool.clone())
        .get_bot(query.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;

    if let Some(rid) = query.run_id {
        let auth_run = RuntimeRepo::new(state.pool.clone())
            .get_authoritative_run_context(rid)
            .await?
            .ok_or_else(|| {
                ApiError::forbidden("invalid_run_context", "Referenced runId does not exist")
            })?;
        if auth_run.bot_id != bot.id {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "runId does not belong to botId",
            ));
        }
        if let Some(auth_cid) = auth_run.channel_id
            && auth_cid != channel_id
        {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "channelId mismatches authoritative run channelId",
            ));
        }
    }

    let in_channel: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM channel_messages m,
                 LATERAL jsonb_array_elements(
                     CASE WHEN jsonb_typeof(m.metadata->'attachments') = 'array'
                          THEN m.metadata->'attachments'
                          ELSE '[]'::jsonb END
                 ) AS att
            WHERE m.channel_id = $1
              AND (
                  LOWER(COALESCE(att->>'sha256', '')) = $2
                  OR LOWER(COALESCE(att->>'assetRef', '')) = 'asset:' || $2
              )
        )
        "#,
    )
    .bind(channel_id)
    .bind(&sha)
    .fetch_one(&state.pool)
    .await?;

    let authorized = if in_channel {
        true
    } else {
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM library_entries
                WHERE owner_id = $1
                  AND (
                      bot_id = $2
                      OR (bot_id IS NULL AND source_kind <> 'chat_attachment')
                  )
                  AND LOWER(COALESCE(asset_sha256, '')) = $3
                  AND trashed_at IS NULL
            )
            "#,
        )
        .bind(&bot.owner_user_id)
        .bind(bot.id)
        .bind(&sha)
        .fetch_one(&state.pool)
        .await?
    };

    if !authorized {
        return Err(ApiError::forbidden(
            "attachment_access_denied",
            "Asset is not attached to the current channel or this bot's library",
        ));
    }

    let meta = state
        .assets
        .get_metadata(&state.pool, &sha)
        .await?
        .ok_or_else(|| ApiError::not_found("asset_not_found", "Attachment asset not found"))?;
    if meta.byte_size < 0 || meta.byte_size as u64 > MAX_SANDBOX_CHAT_FILE_BYTES {
        return Err(ApiError::custom(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
            format!(
                "Attachment exceeds the {} MiB sandbox transfer limit",
                MAX_SANDBOX_CHAT_FILE_BYTES / (1024 * 1024)
            ),
            false,
        ));
    }

    let blob_path = state.assets.blob_path(&sha);
    let raw_bytes = tokio::fs::read(&blob_path)
        .await
        .map_err(|_| ApiError::not_found("asset_not_found", "Attachment file missing on disk"))?;
    if raw_bytes.len() as u64 > MAX_SANDBOX_CHAT_FILE_BYTES {
        return Err(ApiError::custom(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
            format!(
                "Attachment exceeds the {} MiB sandbox transfer limit",
                MAX_SANDBOX_CHAT_FILE_BYTES / (1024 * 1024)
            ),
            false,
        ));
    }

    let mut resp = (StatusCode::OK, raw_bytes).into_response();
    let headers = resp.headers_mut();
    let mime_val = HeaderValue::from_str(&meta.mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::CONTENT_TYPE, mime_val.clone());
    headers.insert("x-asset-mime-type", mime_val);
    if let Ok(sha_val) = HeaderValue::from_str(&sha) {
        headers.insert("x-asset-sha256", sha_val);
    }
    if let Some(ref file_name) = meta.file_name {
        // Encode filename as base64 in header to preserve arbitrary UTF-8 (e.g. CJK filenames).
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(file_name.as_bytes());
        if let Ok(val) = HeaderValue::from_str(&encoded) {
            headers.insert("x-asset-file-name-b64", val);
        }
    }
    Ok(resp)
}

struct Delivery<'a> {
    state: &'a AppState,
    bot: &'a Bot,
    channel: Uuid,
    group: bool,
    name: &'a str,
    mime_override: Option<&'a str>,
    client_id: Option<&'a str>,
    run: Option<Uuid>,
}
impl Delivery<'_> {
    async fn publish(
        &self,
        bytes: Bytes,
        caption: Option<&str>,
        job: Option<(Uuid, String)>,
    ) -> ApiResult<(ChannelMessage, bool)> {
        let name = self.name;
        let mime = match self.mime_override {
            Some(m) => m,
            None => documents::mime(name).map_err(invalid)?,
        };
        let pool = &self.state.pool;
        let mut tx = pool.begin().await?;
        if let Some((id, proof)) = job {
            advance(&mut tx, id, "running", "completed", Some(&proof), None).await?;
        }
        let stored = self
            .state
            .assets
            .store_stream(
                &mut *tx,
                futures_util::stream::iter([Ok::<_, String>(bytes)]),
                mime,
                Some(name),
            )
            .await?;
        let meta = json!({"attachments":[{"fileName":name,"sha256":stored.sha256,"assetRef":format!("asset:{}",stored.sha256),"byteSize":stored.byte_size,"mimeType":mime}]});
        let (msg, duplicate) = Spec005ChatRepo::append_agent_message_in_tx(
            &mut tx,
            self.channel,
            Some(self.bot.id),
            self.run,
            caption.filter(|s| !s.trim().is_empty()).unwrap_or(name),
            self.client_id,
            meta,
        )
        .await?;
        if duplicate {
            sqlx::query("UPDATE assets SET ref_count=ref_count-1 WHERE sha256=$1")
                .bind(&stored.sha256)
                .execute(&mut *tx)
                .await?;
        } else if !self.group {
            // Group files are indexed when the message is appended.
            let now = Utc::now();
            LibraryRepo::upsert_or_merge_in_tx(
                &mut tx,
                &LibraryEntry {
                    id: new_uuid_v7(),
                    owner_id: self.bot.owner_user_id.clone(),
                    bot_id: Some(self.bot.id),
                    kind: LibraryEntryKind::File,
                    source_kind: "chat_attachment".into(),
                    origin: LibraryOrigin::Bot,
                    dedupe_key: None,
                    title: name.into(),
                    search_snippet: None,
                    asset_sha256: Some(stored.sha256),
                    file_name: Some(name.into()),
                    mime_type: Some(mime.into()),
                    pinned: false,
                    last_opened_at: None,
                    system_tags: derive_library_system_tags(
                        Some(mime),
                        Some(name),
                        "chat_attachment",
                        false,
                    ),
                    custom_tags: vec![],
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
        }
        tx.commit().await?;
        Ok((msg, duplicate))
    }
}

async fn desktop_policy(state: &AppState, bot: &Bot) -> ApiResult<()> {
    if bot.required_isolation_rank > 0
        || !HostMachineGrantService::is_enterprise_host_machine_allowed(
            &state.pool,
            state.config.is_enterprise(),
        )
        .await?
    {
        return Err(ApiError::forbidden(
            "desktop_disabled",
            "Host execution disabled by policy",
        ));
    }
    Ok(())
}
/// Honor explicit per-bot restrictions for an enrolled desktop session. Enterprise
/// execution always requires a registered device with the corresponding grants.
async fn check_device(
    state: &AppState,
    auth: &AuthContext,
    bot: &Bot,
    python: bool,
) -> ApiResult<()> {
    let enterprise = state.config.is_enterprise();
    let machines = if let Some(sid) = &auth.session_id {
        HostMachineGrantsRepo::new(state.pool.clone())
            .list_machines_by_session(sid)
            .await?
    } else {
        Vec::new()
    };
    let mut desktops = machines
        .iter()
        .filter(|m| m.device_kind == HostDeviceKind::Desktop);
    let Some(machine) = desktops.next() else {
        if enterprise || !machines.is_empty() {
            return Err(ApiError::forbidden(
                "desktop_required",
                "An enrolled desktop is required for this session",
            ));
        }
        return Ok(());
    };
    if desktops.next().is_some() {
        return Err(ApiError::conflict(
            "ambiguous_desktop",
            "Sign in again to select the current desktop",
        ));
    }
    HostMachineGrantService::assert_authorized(
        &state.pool,
        enterprise,
        machine,
        &GrantAuthRequest {
            owner_user_id: &auth.user_id,
            scope_type: Some("bot"),
            scope_id: Some(&bot.id.to_string()),
            capability: None,
            require_browser_egress: false,
            require_host_shell: python,
            require_file_transfer: true,
            enforce_grant: enterprise,
        },
    )
    .await?;
    Ok(())
}

async fn prepare_job(state: &AppState, channel: Uuid, bot: &Bot, args: &Value) -> ApiResult<Value> {
    desktop_policy(state, bot).await?;
    let inputs = match args.get("inputs") {
        None => &[][..],
        Some(Value::Array(a)) if a.len() <= 8 => a.as_slice(),
        _ => return Err(invalid("Expected up to eight inputs")),
    };
    let script = args["script"].as_str().unwrap_or_default();
    let name = args["fileName"].as_str().unwrap_or_default();
    match args["engine"].as_str() {
        Some("python")
            if !script.trim().is_empty() && script.len() <= 32768 && !script.contains('\0') => {}
        Some("libreoffice")
            if script.is_empty()
                && inputs.len() == 1
                && matches!(
                    name.to_ascii_lowercase().rsplit('.').next(),
                    Some("pdf" | "png" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp")
                ) => {}
        _ => {
            return Err(invalid(
                "Expected a Python script up to 32 KiB or one LibreOffice input with a supported output",
            ));
        }
    }
    let mut files = vec![];
    let mut total = 0;
    let mut names = std::collections::HashSet::new();
    for input in inputs {
        let file = input["fileName"]
            .as_str()
            .ok_or_else(|| invalid("Missing input fileName"))?;
        documents::mime(file).map_err(invalid)?;
        if !names.insert(file.to_lowercase()) {
            return Err(invalid("Duplicate input name"));
        }
        let sha = input["sha256"].as_str().ok_or_else(denied)?;
        let size = sqlx::query_scalar::<_, i64>(
            r#"SELECT a.byte_size FROM assets a WHERE a.sha256=$2 AND EXISTS (
          SELECT 1 FROM channel_messages m, LATERAL jsonb_array_elements(
          CASE WHEN jsonb_typeof(m.metadata->'attachments')='array' THEN m.metadata->'attachments' ELSE '[]'::jsonb END) att
          WHERE m.channel_id=$1 AND COALESCE(att->>'fileName',att->>'name')=$3 AND
          (att->>'sha256'=$2 OR att->>'assetRef'='asset:'||$2))"#)
            .bind(channel).bind(sha).bind(file).fetch_optional(&state.pool).await?.ok_or_else(denied)?;
        total += size;
        if total > 32 * 1024 * 1024 {
            return Err(invalid("Inputs exceed 32 MiB"));
        }
        files.push(json!({"fileName":file,"sha256":sha,"byteSize":size}));
    }
    Ok(
        json!({"engine":args["engine"],"fileName":name,"inputs":files,"script":script,"state":"pending","epoch":bot.ownership_epoch}),
    )
}

async fn advance(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    from: &str,
    to: &str,
    proof: Option<&str>,
    device: Option<&str>,
) -> ApiResult<()> {
    let now = Utc::now().timestamp_millis();
    let result = sqlx::query(
        r#"UPDATE channel_messages SET updated_at=now(),
          metadata=jsonb_set(metadata,'{desktopJob}',((metadata->'desktopJob') - 'proof'::text - 'expiresAt'::text) ||
            jsonb_build_object('state',$3::text) ||
            CASE WHEN $3='running' THEN jsonb_build_object('proof',$4::text,'expiresAt',$5::bigint + 300000) ELSE '{}'::jsonb END)
          WHERE id=$1 AND (
            ($2='auto' AND metadata#>>'{desktopJob,state}'='pending') OR
            ($2='pending' AND (metadata#>>'{desktopJob,state}'='pending' OR
              (metadata#>>'{desktopJob,state}' IN ('running','approved') AND (metadata#>>'{desktopJob,expiresAt}')::bigint <= $5)))
            OR ($2='approved' AND metadata#>>'{desktopJob,state}'='approved'
                AND metadata#>>'{desktopJob,deviceId}'=$6 AND (metadata#>>'{desktopJob,expiresAt}')::bigint > $5)
            OR ($2='running' AND metadata#>>'{desktopJob,state}'='running'
              AND metadata#>>'{desktopJob,proof}'=$4 AND (metadata#>>'{desktopJob,expiresAt}')::bigint > $5)
          )"#,
    )
    .bind(id)
    .bind(from)
    .bind(to)
    .bind(proof)
    .bind(now)
    .bind(device)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(stale());
    }
    Ok(())
}

// The public device ID is scoped to a single enabled desktop and login session.
// Only the desktop knows its random runner key, including in local passwordless mode.
struct OnlineDesktop {
    owner: String,
    name: String,
    seen: Instant,
}

#[derive(Default)]
pub(super) struct DesktopRunners(Mutex<HashMap<String, OnlineDesktop>>);

const RUNNER_TTL: Duration = Duration::from_secs(75);

impl DesktopRunners {
    fn register(&self, id: String, owner: String, name: String) {
        let mut runners = self.0.lock().unwrap();
        runners.retain(|_, runner| runner.seen.elapsed() < RUNNER_TTL);
        runners.insert(
            id,
            OnlineDesktop {
                owner,
                name,
                seen: Instant::now(),
            },
        );
    }

    fn online(&self, owner: &str) -> Vec<(String, String)> {
        let runners = self.0.lock().unwrap();
        let mut devices: Vec<_> = runners
            .iter()
            .filter(|(_, r)| r.owner == owner && r.seen.elapsed() < RUNNER_TTL)
            .map(|(id, r)| (id.clone(), r.name.clone()))
            .collect();
        devices.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        for group in devices.chunk_by_mut(|a, b| a.1 == b.1) {
            if group.len() > 1 {
                for (id, name) in group {
                    name.push_str(&format!(" · {}", &id[..6]));
                }
            }
        }
        devices
    }
}

fn device_id(auth: &AuthContext, key: Uuid) -> String {
    hex::encode(Sha256::digest(format!(
        "{}:{}:{key}",
        auth.user_id,
        auth.session_id.as_deref().unwrap_or_default()
    )))
}

#[derive(serde::Deserialize)]
pub(super) struct RunnerRequest {
    key: Uuid,
    name: Option<String>,
    after: Option<i64>,
}

pub(super) async fn runner(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<RunnerRequest>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(denied());
    }
    let id = device_id(&auth, req.key);
    let runners = &state.spec005.desktop_runners;
    let Some(raw_name) = req.name.as_deref() else {
        runners.0.lock().unwrap().remove(&id);
        return Ok(Json(json!({"ids":[],"assigned":[]})));
    };
    let name = raw_name.trim();
    if name.is_empty() || name.chars().count() > 128 || name.contains(char::is_control) {
        return Err(invalid("Missing desktop name"));
    }
    runners.register(id.clone(), auth.user_id.clone(), name.to_owned());
    discover_jobs(&state, &auth, req.after, Some(&id)).await
}

#[derive(serde::Deserialize)]
pub(super) struct PendingQuery {
    after: Option<i64>,
}

/// Capture a server-side watermark on opt-in. Old requests and expired claims
/// always require a single manual decision, even after a reconnect.
pub(super) async fn pending_jobs(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PendingQuery>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(denied());
    }
    let Some(after) = query.after else {
        let cursor: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(sequence),0) FROM channel_messages")
                .fetch_one(&state.pool)
                .await?;
        return Ok(Json(json!({"cursor":cursor,"ids":[]})));
    };
    discover_jobs(&state, &auth, Some(after), None).await
}

async fn discover_jobs(
    state: &AppState,
    auth: &AuthContext,
    after: Option<i64>,
    device: Option<&str>,
) -> ApiResult<Json<Value>> {
    let jobs = sqlx::query_as::<_, (Uuid, bool)>(
        r#"SELECT m.id, m.metadata#>>'{desktopJob,state}'='approved' FROM channel_messages m
           JOIN bots b ON b.id=m.sender_bot_id
           JOIN channels c ON c.id=m.channel_id
           WHERE b.owner_user_id=$2 AND m.sender_kind='agent'
             AND m.metadata ? 'desktopJob'
             AND c.kind='bot_dm' AND c.archived_at IS NULL
             AND (($1::bigint IS NOT NULL AND m.sequence > $1 AND m.metadata#>>'{desktopJob,state}'='pending'
                    AND m.metadata#>>'{desktopJob,webApproval}' IS DISTINCT FROM 'true')
               OR ($3::text IS NOT NULL AND m.metadata#>>'{desktopJob,state}'='approved'
                   AND m.metadata#>>'{desktopJob,deviceId}'=$3
                   AND (m.metadata#>>'{desktopJob,expiresAt}')::bigint > $4))
             AND m.metadata#>>'{desktopJob,epoch}'=b.ownership_epoch::text
           ORDER BY m.sequence LIMIT 32"#,
    )
    .bind(after)
    .bind(&auth.user_id)
    .bind(device)
    .bind(Utc::now().timestamp_millis())
    .fetch_all(&state.pool)
    .await?;
    let mut ids = vec![];
    let mut assigned = vec![];
    for (id, remote) in jobs {
        if remote {
            assigned.push(id);
        } else {
            ids.push(id);
        }
    }
    Ok(Json(json!({"ids":ids,"assigned":assigned})))
}

pub(super) async fn desktop_job(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, action)): Path<(Uuid, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let msg = Spec005ChatRepo::new(state.pool.clone())
        .get_message(id)
        .await?
        .ok_or_else(denied)?;
    let job = &msg.metadata["desktopJob"];
    let bot = load_owned_bot(&state, &auth, msg.sender_bot_id.ok_or_else(denied)?).await?;
    if msg.sender_kind != MessageSenderKind::Agent
        || job["epoch"] != bot.ownership_epoch
        || bot.owner_user_id != auth.user_id
    {
        return Err(denied());
    }
    let web = job["webApproval"] == true;
    if web && matches!(action.as_str(), "auto" | "claim") {
        return Err(stale());
    }
    let mut device = None;
    if matches!(action.as_str(), "devices" | "approve" | "assigned") {
        if !web || state.config.is_enterprise() {
            return Err(denied());
        }
        desktop_policy(&state, &bot).await?;
        let devices = state.spec005.desktop_runners.online(&auth.user_id);
        if action == "devices" {
            let list = devices
                .into_iter()
                .map(|(id, name)| json!({"id":id,"name":name}))
                .collect::<Vec<_>>();
            return Ok(Json(
                json!({"devices":list,"state":job["state"],"expiresAt":job["expiresAt"]}),
            ));
        }
        let params: Value =
            serde_json::from_slice(&body).map_err(|_| invalid("Missing desktop"))?;
        if action == "approve" {
            let (target, name) = devices
                .into_iter()
                .find(|(id, _)| params["deviceId"] == *id)
                .ok_or_else(stale)?;
            let now = Utc::now().timestamp_millis();
            let result = sqlx::query(
                r#"UPDATE channel_messages SET updated_at=now(),
                metadata=jsonb_set(metadata,'{desktopJob}',((metadata->'desktopJob') - 'proof'::text) ||
                  jsonb_build_object('state','approved','deviceId',$2::text,'deviceName',$3::text,'expiresAt',$4::bigint + 60000))
                WHERE id=$1 AND metadata->'desktopJob'=$5 AND (
                  metadata#>>'{desktopJob,state}'='pending' OR
                  (metadata#>>'{desktopJob,state}' IN ('approved','running')
                   AND (metadata#>>'{desktopJob,expiresAt}')::bigint <= $4))"#
            ).bind(id).bind(target).bind(name).bind(now).bind(job).execute(&state.pool).await?;
            if result.rows_affected() != 1 {
                return Err(stale());
            }
            state.wakeup.notify();
            return Ok(Json(json!({"ok":true})));
        }
        let runner_key = params["runnerKey"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(stale)?;
        let target = device_id(&auth, runner_key);
        if !devices.iter().any(|(id, _)| id == &target) {
            return Err(stale());
        }
        device = Some(target);
    }
    if action == "auto" && (state.config.is_enterprise() || job["state"] != "pending") {
        return Err(stale());
    }
    if matches!(
        action.as_str(),
        "claim" | "auto" | "assigned" | "start" | "complete"
    ) {
        desktop_policy(&state, &bot).await?;
        check_device(&state, &auth, &bot, job["engine"] == "python").await?;
    }
    let key = match action.as_str() {
        "claim" | "auto" | "assigned" => Uuid::new_v4().to_string(),
        "decline" => String::new(),
        _ => headers
            .get("x-job-receipt")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(stale)?
            .to_owned(),
    };
    let proof = hex::encode(Sha256::digest(format!(
        "{}:{key}",
        auth.session_id.as_deref().unwrap_or_default()
    )));
    if action == "complete" {
        if job["state"] != "running" || job["proof"] != proof || body.is_empty() {
            return Err(stale());
        }
        let cid = format!("desktop:{id}");
        let file = Delivery {
            state: &state,
            bot: &bot,
            channel: msg.channel_id,
            group: false,
            name: job["fileName"].as_str().ok_or_else(denied)?,
            mime_override: None,
            client_id: Some(&cid),
            run: None,
        };
        let (output, _) = file.publish(body, None, Some((id, proof))).await?;
        state.wakeup.notify();
        return Ok(Json(json!({"message":output})));
    }
    let (from, to) = match action.as_str() {
        "claim" => ("pending", "running"),
        "auto" => ("auto", "running"),
        "assigned" => ("approved", "running"),
        // Recheck the live receipt after input downloads, before local execution.
        "start" => ("running", "running"),
        "decline" => ("pending", "declined"),
        "fail" => ("running", "failed"),
        "cancel" => ("running", "declined"),
        _ => return Err(invalid("Unknown job action")),
    };
    let mut tx = state.pool.begin().await?;
    advance(&mut tx, id, from, to, Some(&proof), device.as_deref()).await?;
    tx.commit().await?;
    state.wakeup.notify();
    Ok(Json(
        if matches!(action.as_str(), "claim" | "auto" | "assigned") {
            json!({"receipt":key,"job":job,"sequence":msg.sequence})
        } else {
            json!({"ok":true})
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_list_is_owner_scoped_and_expires_without_heartbeats() {
        let runners = DesktopRunners::default();
        for (id, owner) in [("123456", "user"), ("654321", "user"), ("111111", "other")] {
            runners.register(id.into(), owner.into(), "Laptop".into());
        }
        let devices = runners.online("user");
        assert_eq!(devices.len(), 2);
        assert_ne!(devices[0].1, devices[1].1);
        runners.0.lock().unwrap().get_mut("654321").unwrap().seen -= RUNNER_TTL;
        assert_eq!(
            runners.online("user"),
            vec![("123456".into(), "Laptop".into())]
        );
    }
}

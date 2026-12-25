//! External Draft Review Cards (`FP-073`, Req 4.1–4.3) and Bitwarden / Vaultwarden
//! multi-instance per-read Approval Gate (`FP-074`, Req 5).

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, ChannelKind, MessageSenderKind, MessageStatus,
    PluginConnectionStatus, PluginInvocationStatus,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{ApprovalRequest, PluginInvocation};
use botseat_db::Spec010PluginRepo;
use botseat_plugins::connectors::bitwarden::{BitwardenVaultClient, BitwardenVaultConfig};
use botseat_plugins::connectors::comm::{EmailConnectorClient, EmailDraftPayload};
use botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool;
use botseat_plugins::connectors::email::MailAttachmentInput;
use botseat_plugins::manifest::sha256_hex_bytes;
use botseat_plugins::url_guard::validate_ssrf_safe_url;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::connections::{email_uses_http_gateway, validate_bitwarden_url};
use crate::plugins::{
    SecureFillLease, connection_visible_to, ensure_connection_owner, save_owner_tool_permission,
};
use crate::state::AppState;

/// Timeout threshold after which an unresolved sending draft converges to `unknown` (180s, Req 4.2).
pub const EXTERNAL_DRAFT_UNKNOWN_TIMEOUT_SECS: i64 = 180;

// =============================================================================
// External Draft Review Cards (`external-draft`)
// =============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateExternalDraftRequest {
    pub connection_id: Uuid,
    pub bot_id: Uuid,
    pub channel_id: Option<Uuid>,
    pub from: String,
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
    #[serde(default, alias = "htmlBody")]
    pub html: Option<String>,
    #[serde(default)]
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    pub forward_message_id: Option<String>,
    #[serde(default)]
    pub attachments: Vec<MailAttachmentInput>,
    #[serde(default)]
    pub wait_for_review: bool,
    pub source_call_id: Option<String>,
}

/// `POST /api/external-drafts` (invoked by `DraftExternalMessage` tool):
/// 1. Mandatory pre-create `verify` against the email connection's authorized sender identity
/// 2. Routes card to owner's `bot_dm` channel if source is group / external_dm
/// 3. Checks owner whitelist / disabled-review exception (unless `waitForReview == true`)
/// 4. Even on whitelist auto-send, performs a SECOND `verify` right before calling `send`!
pub async fn create_external_draft(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateExternalDraftRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let body = create_external_draft_core(&state, &auth, req).await?;
    Ok((StatusCode::CREATED, Json(body)))
}

/// Shared implementation for both `POST /api/external-drafts` and built-in `DraftExternalMessage`.
pub async fn create_external_draft_core(
    state: &AppState,
    auth: &AuthContext,
    req: CreateExternalDraftRequest,
) -> ApiResult<Value> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo
        .get_connection(req.connection_id)
        .await?
        .ok_or_else(|| {
            ApiError::conflict("draft_unavailable", "Email connection is not available")
        })?;
    ensure_connection_owner(&conn, auth)?;
    if conn.status != PluginConnectionStatus::Ready {
        return Err(ApiError::conflict(
            "draft_unavailable",
            "Email connection is not ready",
        ));
    }
    state
        .plugins
        .check_policy(auth, Some(&conn.plugin_key), PluginPolicyAction::InvokeTool)?;

    // Step 1: Pre-create route & sender verification (`drafts.tool(action="verify")`)
    let draft_payload = EmailDraftPayload {
        from: req.from.clone(),
        to: req.to.clone(),
        cc: req.cc.clone(),
        subject: req.subject.clone(),
        body: req.body.clone(),
        html: req.html.clone(),
        reply_to_message_id: req.reply_to_message_id.clone(),
        forward_message_id: req.forward_message_id.clone(),
        attachments: req.attachments.clone(),
    };
    let verify_info = verify_email_draft_for_conn(state, &repo, &conn, &draft_payload).await?;

    // Step 2: Determine target owner `bot_dm` channel
    let target_channel_id = resolve_owner_bot_dm_channel(state, req.bot_id, req.channel_id).await?;

    // Check owner's bot drafting policy (whitelist / skipReview)
    let drafting_policy: Option<Value> =
        sqlx::query_scalar("SELECT drafting_policy FROM bots WHERE id = $1")
            .bind(req.bot_id)
            .fetch_optional(&state.pool)
            .await?;
    let (skip_review, whitelist) = extract_drafting_policy(drafting_policy.as_ref());
    let all_recipients_whitelisted = !req.to.is_empty()
        && req
            .to
            .iter()
            .chain(req.cc.iter())
            .all(|r| whitelist.contains(&r.trim().to_ascii_lowercase()));
    let auto_send_allowed = !req.wait_for_review && (skip_review || all_recipients_whitelisted);

    let now = Utc::now();
    let msg_id = new_uuid_v7();
    let approval_id = new_uuid_v7();
    let source_call_id = req
        .source_call_id
        .unwrap_or_else(|| format!("draft-create:{msg_id}"));

    let initial_card_state = if auto_send_allowed {
        "sending"
    } else {
        "pending"
    };
    let metadata = json!({
        "type": "external-draft",
        "cardType": "external-draft",
        "ownerUserId": auth.user_id,
        "cardState": initial_card_state,
        "connectionId": conn.id,
        "botId": req.bot_id,
        "approvalId": approval_id,
        "draft": draft_payload,
        "routeVerification": verify_info,
        "sendStartedAt": if auto_send_allowed { Some(now.to_rfc3339()) } else { None },
        "autoSendException": auto_send_allowed,
    });

    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, sender_bot_id, conversation_source,
            content, message_status, metadata, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, 'channel', $5, $6, $7, $8, $8)
        "#,
    )
    .bind(msg_id)
    .bind(target_channel_id)
    .bind(MessageSenderKind::Agent.as_str())
    .bind(req.bot_id)
    .bind(format!("External email draft: {}", req.subject))
    .bind(MessageStatus::Completed.as_str())
    .bind(&metadata)
    .bind(now)
    .execute(&state.pool)
    .await?;

    let approval = ApprovalRequest {
        id: approval_id,
        kind: ApprovalKind::ExternalDraft,
        owner_user_id: auth.user_id.clone(),
        bot_id: Some(req.bot_id),
        run_id: None,
        channel_id: Some(target_channel_id),
        message_id: Some(msg_id),
        source_call_id: Some(source_call_id),
        status: if auto_send_allowed {
            ApprovalStatus::Approved
        } else {
            ApprovalStatus::Pending
        },
        policy_version: Some(1),
        read_lease_digest: None,
        request_payload: json!({
            "connectionId": conn.id,
            "draft": draft_payload,
            "waitForReview": req.wait_for_review,
        }),
        decision_payload: None,
        expires_at: Some(now + Duration::hours(24)),
        decided_at: if auto_send_allowed { Some(now) } else { None },
        consumed_at: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_approval(&approval).await?;

    if auto_send_allowed {
        // Mandatory SECOND verify right before calling send (even on whitelist auto-send exception!)
        let send_outcome =
            execute_verified_draft_send(state, msg_id, conn.id, &draft_payload).await?;
        return Ok(json!({
            "messageId": msg_id,
            "channelId": target_channel_id,
            "approvalId": approval_id,
            "cardState": send_outcome["cardState"],
            "delivery": send_outcome,
        }));
    }

    Ok(json!({
        "messageId": msg_id,
        "channelId": target_channel_id,
        "approvalId": approval_id,
        "cardState": "pending",
        "routeVerification": verify_info,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalDraftActionRequest {
    pub action: String, // "save" | "send" | "cancel" | "refresh" | "approval"
    pub draft: Option<EmailDraftPayload>,
}

/// `POST /api/channel-messages/:mid/external-draft`
pub async fn handle_external_draft_action(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(mid): Path<Uuid>,
    Json(req): Json<ExternalDraftActionRequest>,
) -> ApiResult<Json<Value>> {
    let row = sqlx::query("SELECT metadata FROM channel_messages WHERE id = $1")
        .bind(mid)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Draft message not found"))?;
    let mut metadata: Value = row.try_get("metadata")?;
    if metadata.get("type").and_then(Value::as_str) != Some("external-draft")
        && metadata.get("cardType").and_then(Value::as_str) != Some("external-draft")
    {
        return Err(ApiError::bad_request(
            "not_an_external_draft",
            "Message is not an external draft card",
        ));
    }
    if let Some(card_owner) = metadata.get("ownerUserId").and_then(Value::as_str)
        && !card_owner.is_empty()
        && card_owner != auth.user_id
    {
        return Err(ApiError::forbidden(
            "draft_owner_forbidden",
            "External draft card belongs to another user",
        ));
    }

    let card_state = metadata
        .get("cardState")
        .and_then(Value::as_str)
        .unwrap_or("pending")
        .to_owned();
    let conn_id: Uuid = metadata
        .get("connectionId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| ApiError::conflict("draft_unavailable", "Missing connectionId on draft"))?;
    let approval_id = metadata
        .get("approvalId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());

    let repo = Spec010PluginRepo::new(state.pool.clone());
    if let Some(conn) = repo.get_connection(conn_id).await? {
        ensure_connection_owner(&conn, &auth)?;
    }

    match req.action.as_str() {
        "save" => {
            if card_state != "pending" {
                return Err(ApiError::conflict(
                    "draft_not_editable",
                    format!("Cannot edit draft in '{card_state}' state"),
                ));
            }
            let updated_draft = req.draft.ok_or_else(|| {
                ApiError::bad_request("invalid_draft", "Missing updated draft payload")
            })?;
            metadata["draft"] = serde_json::to_value(&updated_draft).unwrap();
            update_message_metadata(&state, mid, &metadata).await?;
            Ok(Json(
                json!({ "messageId": mid, "cardState": "pending", "draft": updated_draft }),
            ))
        }
        "cancel" => {
            if card_state != "pending" {
                return Err(ApiError::conflict(
                    "draft_terminal",
                    format!("Cannot cancel draft in '{card_state}' state"),
                ));
            }
            metadata["cardState"] = json!("dismissed");
            update_message_metadata(&state, mid, &metadata).await?;
            if let Some(aid) = approval_id
                && let Err(err) = repo
                    .deny_request(aid, &auth.user_id, Some(&json!({"cancelled": true})))
                    .await
            {
                tracing::warn!(approval_id = %aid, error = %err, "Failed marking external draft approval denied on cancel");
            }
            Ok(Json(json!({ "messageId": mid, "cardState": "dismissed" })))
        }
        "refresh" => {
            // If stuck in `sending` > 180s without confirmed completion, converge to `unknown` (NEVER resend!)
            if card_state == "sending"
                && let Some(started_str) = metadata.get("sendStartedAt").and_then(Value::as_str)
                && let Ok(started) = DateTime::parse_from_rfc3339(started_str)
            {
                let elapsed = Utc::now()
                    .signed_duration_since(started.with_timezone(&Utc))
                    .num_seconds();
                if elapsed >= EXTERNAL_DRAFT_UNKNOWN_TIMEOUT_SECS {
                    let call_id = format!("draft-send:{mid}:send");
                    let inv = repo.get_invocation_by_call_id(&call_id).await?;
                    let resolved = match inv.map(|i| i.status) {
                        Some(PluginInvocationStatus::Completed) => "sent",
                        _ => "unknown",
                    };
                    metadata["cardState"] = json!(resolved);
                    update_message_metadata(&state, mid, &metadata).await?;
                    return Ok(Json(json!({
                        "messageId": mid,
                        "cardState": resolved,
                        "convergedAfterTimeout": true,
                    })));
                }
            }
            Ok(Json(json!({ "messageId": mid, "cardState": card_state })))
        }
        "send" | "approval" => {
            // Terminal or in-flight states MUST NEVER be resent
            if matches!(
                card_state.as_str(),
                "sent" | "dismissed" | "unknown" | "sending"
            ) {
                return Err(ApiError::conflict(
                    "plugin_call_outcome_unknown",
                    format!("Draft is in '{card_state}' state and cannot be sent again"),
                ));
            }
            let draft_payload: EmailDraftPayload =
                serde_json::from_value(metadata.get("draft").cloned().unwrap_or(Value::Null))
                    .map_err(|_| ApiError::bad_request("invalid_draft", "Corrupt draft payload"))?;

            // Atomically claim pending -> sending first to prevent concurrent double-click races (`P2`)
            let claimed = repo
                .claim_external_draft_card_for_send(mid, &auth.user_id)
                .await?;
            if claimed.is_none() {
                return Err(ApiError::conflict(
                    "plugin_call_outcome_unknown",
                    "Draft is no longer pending or is already being sent",
                ));
            }

            // Approval MUST succeed before sending (`P2`: never swallow approve_request failure!)
            if let Some(aid) = approval_id {
                let approved = repo
                    .approve_request(aid, &auth.user_id, None, Some(&json!({"action": "send"})))
                    .await?;
                if approved.is_none() {
                    if let Err(err) = set_draft_card_state(&state, mid, "pending").await {
                        tracing::warn!(message_id = %mid, error = ?err, "Failed reverting draft card state after approval failure");
                    }
                    return Err(ApiError::forbidden(
                        "draft_approval_failed",
                        "External draft approval could not be verified or has expired",
                    ));
                }
            }

            let outcome = execute_verified_draft_send(&state, mid, conn_id, &draft_payload).await?;
            Ok(Json(outcome))
        }
        _ => Err(ApiError::bad_request(
            "invalid_draft_action",
            "Unsupported external draft action",
        )),
    }
}

async fn execute_verified_draft_send(
    state: &AppState,
    msg_id: Uuid,
    conn_id: Uuid,
    draft: &EmailDraftPayload,
) -> ApiResult<Value> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(conn_id).await?.ok_or_else(|| {
        ApiError::conflict("draft_unavailable", "Email connection no longer exists")
    })?;
    if conn.status != PluginConnectionStatus::Ready {
        // Revert to pending when pre-send check fails before sending
        if let Err(err) = set_draft_card_state(state, msg_id, "pending").await {
            tracing::warn!(message_id = %msg_id, error = ?err, "Failed reverting draft card state");
        }
        return Err(ApiError::conflict(
            "draft_unavailable",
            "Email connection is not ready",
        ));
    }

    // Mandatory SECOND verify right before calling `drafts.tool(action="send")`
    if let Err(err) = verify_email_draft_for_conn(state, &repo, &conn, draft).await {
        if let Err(revert_err) = set_draft_card_state(state, msg_id, "pending").await {
            tracing::warn!(message_id = %msg_id, error = ?revert_err, "Failed reverting draft card state after verify error");
        }
        return Err(err);
    }

    // Idempotent `callId = draft-send:<message_id>:send`
    let call_id = format!("draft-send:{msg_id}:send");
    let now = Utc::now();
    let inv = PluginInvocation {
        id: new_uuid_v7(),
        call_id: call_id.clone(),
        connection_id: Some(conn_id),
        bot_id: None,
        run_id: None,
        tool_name: "send_reviewed_email".to_owned(),
        status: PluginInvocationStatus::Running,
        duration_ms: None,
        error: None,
        created_at: now,
        completed_at: None,
    };
    let (existing, created_new) = repo.begin_invocation(&inv).await?;
    if !created_new {
        let final_state = match existing.status {
            PluginInvocationStatus::Completed => "sent",
            PluginInvocationStatus::Failed => "failed",
            PluginInvocationStatus::Running => "unknown",
        };
        if let Err(err) = set_draft_card_state(state, msg_id, final_state).await {
            tracing::warn!(message_id = %msg_id, error = ?err, "Failed updating draft card state on replay");
        }
        return Err(ApiError::conflict(
            "plugin_call_outcome_unknown",
            format!("Draft send callId '{call_id}' already executed (status: {final_state})"),
        ));
    }

    let send_res = send_email_draft_for_conn(state, &repo, &conn, &call_id, draft).await;
    match send_res {
        Ok(delivery) => {
            repo.finish_invocation(&call_id, PluginInvocationStatus::Completed, 10, None)
                .await?;
            set_draft_card_state(state, msg_id, "sent").await?;
            Ok(json!({
                "messageId": msg_id,
                "cardState": "sent",
                "callId": call_id,
                "delivery": delivery,
            }))
        }
        Err(err) => {
            let is_timeout_or_transport = err.retryable();
            let final_state = if is_timeout_or_transport {
                "unknown"
            } else {
                "failed"
            };
            if let Err(fin_err) = repo
                .finish_invocation(
                    &call_id,
                    PluginInvocationStatus::Failed,
                    10,
                    Some(err.code()),
                )
                .await
            {
                tracing::warn!(call_id = %call_id, error = %fin_err, "Failed finalizing failed draft invocation");
            }
            set_draft_card_state(state, msg_id, final_state).await?;
            Ok(json!({
                "messageId": msg_id,
                "cardState": final_state,
                "callId": call_id,
                "error": err.code(),
                "errorMessage": err.message(),
            }))
        }
    }
}

async fn verify_email_draft_for_conn(
    state: &AppState,
    repo: &Spec010PluginRepo,
    conn: &botseat_core::models::PluginConnection,
    draft: &EmailDraftPayload,
) -> ApiResult<Value> {
    if email_uses_http_gateway(&conn.config) {
        let email_client = build_email_client_from_conn(conn)?;
        email_client.verify_draft_route(draft)?;
        return Ok(json!({
            "identity": email_client.account_address,
            "sendingAddresses": [email_client.account_address],
        }));
    }

    let empty = json!({});
    let values = conn.config.get("values").unwrap_or(&empty);
    let secrets = repo
        .decrypt_connection_secrets(conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    if draft.to.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_draft_recipients",
            "Email draft must specify at least one recipient",
        ));
    }
    let out = dispatch_builtin_connector_tool(
        "email",
        "send_reviewed_email",
        &json!({
            "action": "verify",
            "draft": draft,
        }),
        values,
        &secrets,
    )
    .await?;
    Ok(out)
}

async fn send_email_draft_for_conn(
    state: &AppState,
    repo: &Spec010PluginRepo,
    conn: &botseat_core::models::PluginConnection,
    call_id: &str,
    draft: &EmailDraftPayload,
) -> Result<Value, botseat_core::CoreError> {
    if email_uses_http_gateway(&conn.config) {
        let email_client = build_email_client_from_conn(conn).map_err(|_| {
            botseat_core::CoreError::validation(
                "draft_unavailable",
                "Email connection is not configured",
            )
        })?;
        let sent = email_client.send_reviewed_email(call_id, draft).await?;
        return Ok(serde_json::to_value(sent).unwrap_or_else(|_| json!({})));
    }

    let empty = json!({});
    let values = conn.config.get("values").unwrap_or(&empty);
    let secrets = repo
        .decrypt_connection_secrets(conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    dispatch_builtin_connector_tool(
        "email",
        "send_reviewed_email",
        &json!({
            "action": "send",
            "callId": call_id,
            "draft": draft,
        }),
        values,
        &secrets,
    )
    .await
}

fn build_email_client_from_conn(
    conn: &botseat_core::models::PluginConnection,
) -> ApiResult<EmailConnectorClient> {
    let values = conn
        .config
        .get("values")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ApiError::conflict("draft_unavailable", "Email connection is not configured")
        })?;
    let account = values
        .get("EMAIL_ADDRESS")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::conflict("draft_unavailable", "EMAIL_ADDRESS is missing"))?;
    let owners: Vec<String> = values
        .get("OWNER_ADDRESSES")
        .and_then(Value::as_str)
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_owned())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let allow_private = values
        .get("ALLOW_PRIVATE_SMTP_GATEWAY")
        .and_then(Value::as_bool)
        .or_else(|| {
            conn.config
                .get("allowPrivateEndpoint")
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);
    let mock_smtp_url = values
        .get("SMTP_GATEWAY_URL")
        .or_else(|| values.get("SMTP_SERVER"))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .map(|raw| {
            validate_ssrf_safe_url(raw, allow_private)?;
            Ok::<String, ApiError>(raw.to_owned())
        })
        .transpose()?;
    Ok(EmailConnectorClient::new(account, owners, mock_smtp_url)?)
}

fn extract_drafting_policy(policy: Option<&Value>) -> (bool, Vec<String>) {
    let Some(obj) = policy.and_then(Value::as_object) else {
        return (false, Vec::new());
    };
    let skip_review = obj
        .get("disableDraftReview")
        .or_else(|| obj.get("skipReview"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let whitelist = obj
        .get("allowedRecipients")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_ascii_lowercase()))
                .collect()
        })
        .unwrap_or_default();
    (skip_review, whitelist)
}

pub(crate) async fn resolve_owner_bot_dm_channel(
    state: &AppState,
    bot_id: Uuid,
    requested_channel: Option<Uuid>,
) -> ApiResult<Uuid> {
    if let Some(cid) = requested_channel {
        let kind: Option<String> = sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
            .bind(cid)
            .fetch_optional(&state.pool)
            .await?;
        if kind.as_deref() == Some(ChannelKind::BotDm.as_str()) {
            return Ok(cid);
        }
    }

    // Route to existing owner bot_dm or create one
    let direct_key = format!("bot_dm:{bot_id}");
    if let Some(existing) =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM channels WHERE direct_key = $1")
            .bind(&direct_key)
            .fetch_optional(&state.pool)
            .await?
    {
        return Ok(existing);
    }

    let cid = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channels (id, kind, name, direct_key, metadata, created_at, updated_at)
        VALUES ($1, 'bot_dm', 'Bot DM', $2, '{}'::jsonb, now(), now())
        "#,
    )
    .bind(cid)
    .bind(&direct_key)
    .execute(&state.pool)
    .await?;
    Ok(cid)
}

async fn update_message_metadata(state: &AppState, mid: Uuid, metadata: &Value) -> ApiResult<()> {
    sqlx::query("UPDATE channel_messages SET metadata = $2, updated_at = now() WHERE id = $1")
        .bind(mid)
        .bind(metadata)
        .execute(&state.pool)
        .await?;
    Ok(())
}

async fn set_draft_card_state(state: &AppState, mid: Uuid, card_state: &str) -> ApiResult<()> {
    sqlx::query(
        "UPDATE channel_messages SET metadata = jsonb_set(metadata, '{cardState}', to_jsonb($2::text)), updated_at = now() WHERE id = $1",
    )
    .bind(mid)
    .bind(card_state)
    .execute(&state.pool)
    .await?;
    Ok(())
}

// =============================================================================
// Bitwarden / Vaultwarden Multi-Instance Per-Read Approval Gate (`FP-074`, Req 5)
// =============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenSearchRequest {
    pub hostname: String,
}

/// `POST /api/bitwarden/search` — read-only search across all `ready` Bitwarden instances,
/// NEVER returning any secret values (only `{ connectionId, accountLabel, itemId, title, uris }`).
pub async fn search_bitwarden_items(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BitwardenSearchRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, Some("bitwarden"), PluginPolicyAction::InvokeTool)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conns = repo.list_connections(Some("bitwarden")).await?;
    let host_q = req.hostname.trim().to_ascii_lowercase();
    let mut matches = Vec::new();

    for conn in conns {
        if conn.status != PluginConnectionStatus::Ready || !connection_visible_to(&conn, &auth) {
            continue;
        }
        if let Some(items) = conn.config.get("vault_index").and_then(Value::as_array) {
            for item in items {
                // Strictly filter to Login items only (Req 5.5)
                if item
                    .get("itemType")
                    .and_then(Value::as_str)
                    .unwrap_or("login")
                    != "login"
                {
                    continue;
                }
                let uris: Vec<String> = item
                    .get("uris")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let title = item.get("title").and_then(Value::as_str).unwrap_or("");
                let matched = host_q.is_empty()
                    || title.to_ascii_lowercase().contains(&host_q)
                    || uris
                        .iter()
                        .any(|u| u.to_ascii_lowercase().contains(&host_q));
                if matched {
                    // Explicitly strip any password/totp/username fields from search output
                    matches.push(json!({
                        "connectionId": conn.id,
                        "accountLabel": conn.account_label,
                        "itemId": item.get("itemId").and_then(Value::as_str).unwrap_or(""),
                        "title": title,
                        "uris": uris,
                    }));
                }
            }
        }
    }

    Ok(Json(json!({
        "items": matches,
        "requiresUserChoice": matches.len() > 1,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenApprovalRequestBody {
    pub connection_id: Uuid,
    pub item_id: String,
    pub item_title: String,
    pub target_hostname: String,
    pub fields: Vec<String>,
    pub task_scope_id: String,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub source_call_id: Option<String>,
    pub ttl_seconds: Option<i64>,
}

/// `POST /api/bitwarden/request-approval` (`RequestBitwardenReadApproval`)
pub async fn request_bitwarden_approval(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BitwardenApprovalRequestBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    state
        .plugins
        .check_policy(&auth, Some("bitwarden"), PluginPolicyAction::InvokeTool)?;

    for f in &req.fields {
        if !matches!(f.as_str(), "username" | "password" | "totp") {
            return Err(ApiError::bad_request(
                "bitwarden_field_not_allowed",
                format!(
                    "Unsupported Bitwarden read field '{f}'; only username, password, totp allowed"
                ),
            ));
        }
    }

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo
        .get_connection(req.connection_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "plugin_connection_unavailable",
                "Bitwarden instance connection not found",
            )
        })?;
    ensure_connection_owner(&conn, &auth)?;
    if conn.plugin_key != "bitwarden" || conn.status != PluginConnectionStatus::Ready {
        return Err(ApiError::conflict(
            "plugin_connection_not_ready",
            "Bitwarden instance must be in ready status",
        ));
    }
    if let Some(raw_url) = conn
        .config
        .get("values")
        .and_then(|v| v.get("BW_SERVER_URL"))
        .and_then(Value::as_str)
    {
        let allow_local_test = conn
            .config
            .get("values")
            .and_then(|v| v.get("BW_ALLOW_LOCAL_TEST_HTTP"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        validate_bitwarden_url(raw_url, allow_local_test)?;
    }

    let now = Utc::now();
    let ttl = req.ttl_seconds.unwrap_or(300).clamp(1, 1800);
    let approval_id = new_uuid_v7();
    let approval = ApprovalRequest {
        id: approval_id,
        kind: ApprovalKind::BitwardenRead,
        owner_user_id: auth.user_id.clone(),
        bot_id: req.bot_id,
        run_id: req.run_id,
        channel_id: None,
        message_id: None,
        source_call_id: req.source_call_id,
        status: ApprovalStatus::ApprovalPending,
        policy_version: Some(1),
        read_lease_digest: None,
        request_payload: json!({
            "connectionId": conn.id.to_string(),
            "accountLabel": conn.account_label,
            "itemId": req.item_id,
            "itemTitle": req.item_title,
            "targetHostname": req.target_hostname,
            "fields": req.fields,
            "taskScopeId": req.task_scope_id,
        }),
        decision_payload: None,
        expires_at: Some(now + Duration::seconds(ttl)),
        decided_at: None,
        consumed_at: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_approval(&approval).await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "approvalId": approval.id,
            "status": approval.status,
            "accountLabel": conn.account_label,
            "itemTitle": req.item_title,
            "expiresAt": approval.expires_at,
        })),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenReadRequest {
    pub connection_id: Uuid,
    pub item_id: String,
    pub field: String,
    pub task_scope_id: String,
    #[serde(default)]
    pub read_lease_digest: String,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
}

/// `POST /api/bitwarden/read` (`ReadBitwardenCredential`):
/// Hard server-side gate:
/// - Enforces connection owner isolation and non-empty `readLeaseDigest` + `(botId, runId)` binding (`P1-1`)
/// - Rejects any non-readonly field or missing/denied/expired/mismatched approval with `403`
/// - Atomically transitions approval `approved` -> `consumed` (single-use per read!)
/// - Fetches the approved Login item field from the real configured Bitwarden/Vaultwarden API
///   (returning `501 bitwarden_vault_unconfigured` when vault credentials are absent — ZERO fake stubs!)
/// - Stores fetched plaintext strictly inside an ephemeral server-side secure-fill lease and returns ONLY the opaque handle!
pub async fn read_bitwarden_credential(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BitwardenReadRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, Some("bitwarden"), PluginPolicyAction::InvokeTool)?;

    if !matches!(req.field.as_str(), "username" | "password" | "totp") {
        return Err(ApiError::forbidden(
            "bitwarden_action_forbidden",
            "Only read-only Login fields (username, password, totp) are permitted",
        ));
    }

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo
        .get_connection(req.connection_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "plugin_connection_unavailable",
                "Bitwarden instance connection not found",
            )
        })?;
    ensure_connection_owner(&conn, &auth)?;
    if conn.plugin_key != "bitwarden" || conn.status != PluginConnectionStatus::Ready {
        return Err(ApiError::conflict(
            "plugin_connection_not_ready",
            "Bitwarden instance must be in ready status",
        ));
    }

    if let Err(err) = repo.expire_overdue_approvals().await {
        tracing::warn!(error = %err, "Failed expiring overdue Bitwarden approvals");
    }

    if req.read_lease_digest.trim().is_empty() {
        return Err(ApiError::forbidden(
            "bitwarden_approval_required",
            "readLeaseDigest is required to consume a Bitwarden read approval",
        ));
    }

    let consumed = repo
        .consume_bitwarden_approval(
            &auth.user_id,
            req.connection_id,
            &req.item_id,
            &req.task_scope_id,
            &req.read_lease_digest,
            req.bot_id,
            req.run_id,
        )
        .await?;

    let Some(approval) = consumed else {
        // Distinguish expired vs missing approval for clearer diagnostics
        let has_expired: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM approval_requests
                WHERE kind = 'bitwarden_read'
                  AND owner_user_id = $1
                  AND status = 'expired'
                  AND request_payload->>'connectionId' = $2
                  AND request_payload->>'itemId' = $3
                  AND request_payload->>'taskScopeId' = $4
            )
            "#,
        )
        .bind(&auth.user_id)
        .bind(req.connection_id.to_string())
        .bind(&req.item_id)
        .bind(&req.task_scope_id)
        .fetch_one(&state.pool)
        .await?;

        if has_expired {
            return Err(ApiError::forbidden(
                "bitwarden_approval_expired",
                "Bitwarden read approval has expired; request fresh owner approval",
            ));
        }
        return Err(ApiError::forbidden(
            "bitwarden_approval_required",
            "Reading credentials from this Bitwarden instance requires an approved, unconsumed owner approval matching lease digest, instance, item, task scope, and bot/run",
        ));
    };

    // Verify requested field was included in approved payload
    let allowed_fields: Vec<String> = approval
        .request_payload
        .get("fields")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if !allowed_fields.contains(&req.field) {
        return Err(ApiError::forbidden(
            "bitwarden_approval_required",
            format!(
                "Field '{}' was not approved in this Bitwarden approval",
                req.field
            ),
        ));
    }

    // Fetch real credential from configured Bitwarden / Vaultwarden server (ZERO fake stubs!)
    let secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    let values = conn.config.get("values");
    let get_field = |k: &str| -> Option<String> {
        values
            .and_then(|v| v.get(k))
            .or_else(|| secrets.get(k))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let (
        Some(server_url),
        Some(email),
        Some(client_id),
        Some(client_secret),
        Some(master_password),
    ) = (
        get_field("BW_SERVER_URL"),
        get_field("BW_EMAIL"),
        get_field("BW_CLIENT_ID"),
        get_field("BW_CLIENT_SECRET"),
        get_field("BW_MASTER_PASSWORD"),
    )
    else {
        return Err(ApiError::custom(
            StatusCode::NOT_IMPLEMENTED,
            "bitwarden_vault_unconfigured",
            "Bitwarden vault credentials (BW_SERVER_URL, BW_EMAIL, BW_CLIENT_ID, BW_CLIENT_SECRET, BW_MASTER_PASSWORD) are not configured on this connection",
            false,
        ));
    };
    let allow_local_test = values
        .and_then(|v| v.get("BW_ALLOW_LOCAL_TEST_HTTP"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let vault_client = BitwardenVaultClient::new(BitwardenVaultConfig {
        server_url,
        email,
        client_id,
        client_secret,
        master_password,
        allow_local_test_http: allow_local_test,
    })?;
    let fetched = vault_client
        .fetch_approved_login_field(&req.item_id, &req.field)
        .await?;

    // Store plaintext strictly in ephemeral server-side secure-fill store (NEVER return in HTTP JSON!)
    let fill_handle = format!("bwfill_{}", Uuid::new_v4().simple());
    let now = Utc::now();
    {
        let mut leases = state
            .plugins
            .secure_fill_leases
            .lock()
            .expect("secure_fill_leases");
        leases.retain(|_, l| l.expires_at > now);
        leases.insert(
            fill_handle.clone(),
            SecureFillLease {
                owner_user_id: auth.user_id.clone(),
                connection_id: req.connection_id,
                item_id: fetched.item_id,
                field: fetched.field,
                value: fetched.value,
                expires_at: now + Duration::seconds(30),
            },
        );
    }

    Ok(Json(json!({
        "deliveredToSecureFill": true,
        "secureFillHandle": fill_handle,
        "ttlSeconds": 30,
        "approvalId": approval.id,
        "consumedAt": approval.consumed_at,
        "field": req.field,
        "vaultVerified": true,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecisionBody {
    #[serde(default)]
    pub always_allow_tool: bool,
    pub note: Option<String>,
}

/// `POST /api/approvals/:id/approve`
pub async fn approve_approval_request(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    raw_body: Bytes,
) -> ApiResult<Json<Value>> {
    let body: Option<ApprovalDecisionBody> = if raw_body.is_empty() {
        None
    } else {
        Some(serde_json::from_slice(&raw_body).map_err(|e| {
            ApiError::bad_request(
                "invalid_json",
                format!("Invalid approval decision JSON: {e}"),
            )
        })?)
    };
    let repo = Spec010PluginRepo::new(state.pool.clone());
    if let Err(err) = repo.expire_overdue_approvals().await {
        tracing::warn!(error = %err, "Failed expiring overdue approvals before approve");
    }
    let lease_digest =
        sha256_hex_bytes(format!("{id}:{}:{}", auth.user_id, Uuid::new_v4()).as_bytes());
    let decision = body.as_ref().map(|b| {
        json!({
            "alwaysAllowTool": b.always_allow_tool,
            "note": b.note,
        })
    });
    let approved = repo
        .approve_request(id, &auth.user_id, Some(&lease_digest), decision.as_ref())
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "approval_not_found_or_expired",
                "Approval request not found, not owned by user, already decided, or expired",
            )
        })?;

    // Spec 017 (S9): `storage_bot_write` approvals re-verify live grant, execute immediately,
    // and scoped-update ONLY `(connection_id, bot_id).require_write_approval` (NEVER global Allow).
    let is_storage_approval = approved
        .request_payload
        .get("approvalType")
        .and_then(Value::as_str)
        == Some("storage_bot_write");
    if is_storage_approval {
        let always_allow = body.as_ref().is_some_and(|b| b.always_allow_tool);
        let execution_result = crate::plugins::storage_service::execute_approved_storage_bot_write(
            &state,
            &auth,
            &approved,
            always_allow,
        )
        .await?;
        return Ok(Json(json!({
            "approval": approved,
            "readLeaseDigest": lease_digest,
            "executionResult": execution_result,
        })));
    }

    // If user ticked "always allow this tool" on a non-storage plugin_tool_write approval card, persist Allow mode in PG17 (`P1-2`)
    if body.as_ref().is_some_and(|b| b.always_allow_tool)
        && let Some(tool_id) = approved
            .request_payload
            .get("toolId")
            .and_then(Value::as_str)
    {
        save_owner_tool_permission(
            &state.pool,
            &auth.user_id,
            tool_id,
            botseat_plugins::permission_gate::ToolPermissionMode::Allow,
        )
        .await?;
    }

    Ok(Json(json!({
        "approval": approved,
        "readLeaseDigest": lease_digest,
    })))
}

/// `POST /api/approvals/:id/deny`
pub async fn deny_approval_request(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    raw_body: Bytes,
) -> ApiResult<Json<Value>> {
    let body: Option<ApprovalDecisionBody> = if raw_body.is_empty() {
        None
    } else {
        Some(serde_json::from_slice(&raw_body).map_err(|e| {
            ApiError::bad_request(
                "invalid_json",
                format!("Invalid approval decision JSON: {e}"),
            )
        })?)
    };
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let decision = body.map(|b| json!({ "note": b.note }));
    let denied = repo
        .deny_request(id, &auth.user_id, decision.as_ref())
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "approval_not_found",
                "Approval request not found or already decided",
            )
        })?;
    if let Some(msg_id) = denied.message_id {
        let _ = sqlx::query(
            r#"
            UPDATE channel_messages
            SET metadata = jsonb_set(metadata, '{cardState}', '"rejected"'::jsonb, true),
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(msg_id)
        .execute(&state.pool)
        .await;
    }
    Ok(Json(json!({ "approval": denied })))
}

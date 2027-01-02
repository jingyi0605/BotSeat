//! External Draft Review Cards (`FP-073`, Req 4.1–4.3) and Bitwarden / Vaultwarden
//! multi-instance per-read Approval Gate (`FP-074`, Req 5).

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, ChannelKind, JobQueueName, MessageSenderKind, MessageStatus,
    PluginConnectionStatus, PluginInvocationStatus,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    ApprovalRequest, EnqueueJob, NewEvent, PluginConnection, PluginInvocation,
};
use botseat_db::{ConsumeCredentialApprovalOutcome, EventLogRepo, JobQueueRepo, Spec010PluginRepo};
use botseat_plugins::connectors::bitwarden::{
    BitwardenVaultClient, BitwardenVaultConfig, extract_normalized_hostname,
};
use botseat_plugins::connectors::comm::{EmailConnectorClient, EmailDraftPayload};
use botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool;
use botseat_plugins::connectors::email::MailAttachmentInput;
use botseat_plugins::connectors::onepassword::{OnePasswordClient, OnePasswordConfig};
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
    SecureFillLease, connection_visible_to, ensure_connection_owner, save_owner_plugin_allow_all,
    save_owner_tool_permission,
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
    let row = sqlx::query(
        "SELECT channel_id, sender_bot_id, metadata FROM channel_messages WHERE id = $1",
    )
    .bind(mid)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("message_not_found", "Draft message not found"))?;
    let channel_id: Uuid = row.try_get("channel_id")?;
    let sender_bot_id: Option<Uuid> = row.try_get("sender_bot_id")?;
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
            emit_card_state_event(&state.pool, channel_id, mid, "dismissed").await;
            if let Some(aid) = approval_id
                && let Err(err) = repo
                    .deny_request(aid, &auth.user_id, Some(&json!({"cancelled": true})))
                    .await
            {
                tracing::warn!(approval_id = %aid, error = %err, "Failed marking external draft approval denied on cancel");
            }
            enqueue_external_draft_wake(
                &state.pool,
                channel_id,
                mid,
                sender_bot_id,
                &metadata,
                "dismissed",
                None,
            )
            .await;
            state.wakeup.notify();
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
                    emit_card_state_event(&state.pool, channel_id, mid, resolved).await;
                    enqueue_external_draft_wake(
                        &state.pool,
                        channel_id,
                        mid,
                        sender_bot_id,
                        &metadata,
                        resolved,
                        None,
                    )
                    .await;
                    state.wakeup.notify();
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
            let final_state = outcome
                .get("cardState")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let err_detail = outcome
                .get("errorMessage")
                .or_else(|| outcome.get("error"))
                .and_then(Value::as_str);
            emit_card_state_event(&state.pool, channel_id, mid, final_state).await;
            enqueue_external_draft_wake(
                &state.pool,
                channel_id,
                mid,
                sender_bot_id,
                &metadata,
                final_state,
                err_detail,
            )
            .await;
            state.wakeup.notify();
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

/// Resolve `(origin_channel_id, subagent_id, task_id, task_generation)` for an approval created
/// during `run_id`, ensuring `bot_side_chat` and background `bot_tasks` approvals route back to
/// their true originating conversation and can resume in place on approval.
pub(crate) async fn resolve_run_approval_context(
    pool: &sqlx::PgPool,
    run_id: Option<Uuid>,
) -> (Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<i64>) {
    let Some(rid) = run_id else {
        return (None, None, None, None);
    };
    if let Ok(Some(row)) = sqlx::query(
        r#"
        SELECT s.id AS subagent_id,
               s.parent_channel_id,
               s.task_id,
               COALESCE(t.generation, s.task_generation) AS task_generation,
               COALESCE(t.origin_channel_id, s.parent_channel_id) AS origin_channel_id
        FROM subagents s
        LEFT JOIN bot_tasks t ON t.id = s.task_id
        WHERE s.current_run_id = $1
        ORDER BY s.updated_at DESC
        LIMIT 1
        "#,
    )
    .bind(rid)
    .fetch_optional(pool)
    .await
    {
        let origin_cid: Option<Uuid> = row.try_get("origin_channel_id").ok().flatten();
        let sub_id: Option<Uuid> = row.try_get("subagent_id").ok();
        let task_id: Option<Uuid> = row.try_get("task_id").ok().flatten();
        let task_gen: Option<i64> = row.try_get("task_generation").ok().flatten();
        return (origin_cid, sub_id, task_id, task_gen);
    }

    let run_cid: Option<Uuid> = sqlx::query_scalar("SELECT channel_id FROM runs WHERE id = $1")
        .bind(rid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    (run_cid, None, None, None)
}

pub(crate) async fn resolve_owner_bot_dm_channel(
    state: &AppState,
    bot_id: Uuid,
    requested_channel: Option<Uuid>,
) -> ApiResult<Uuid> {
    if let Some(cid) = requested_channel
        && let Some(row) = sqlx::query(
            r#"
            SELECT kind, metadata, archived_at
            FROM channels
            WHERE id = $1
            "#,
        )
        .bind(cid)
        .fetch_optional(&state.pool)
        .await?
    {
        let kind: String = row.try_get("kind")?;
        let archived_at: Option<chrono::DateTime<chrono::Utc>> = row.try_get("archived_at")?;
        let metadata: Value = row.try_get("metadata")?;
        if kind == ChannelKind::BotDm.as_str() && archived_at.is_none() {
            return Ok(cid);
        }
        if kind == ChannelKind::BotSideChat.as_str() && archived_at.is_none() {
            let deleting = metadata
                .get("sideChat")
                .and_then(|sc| sc.get("deletingAt"))
                .and_then(Value::as_str)
                .is_some();
            let owner_bot_matches = metadata
                .get("sideChat")
                .and_then(|sc| sc.get("botId"))
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .is_none_or(|b| b == bot_id);
            if !deleting && owner_bot_matches {
                return Ok(cid);
            }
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
// Bitwarden / Vaultwarden & 1Password Unified Per-Read Approval Gate & Secure Fill
// (`Spec 010.4`, `FP-074`)
// =============================================================================

const DEFAULT_SECURE_FILL_TTL_SECS: i64 = 120;

fn get_conn_field(conn: &PluginConnection, secrets: &Value, key: &str) -> Option<String> {
    conn.config
        .get("values")
        .and_then(|v| v.get(key))
        .or_else(|| secrets.get(key))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Build a `BitwardenVaultClient` from a connection's stored config + decrypted secrets.
pub fn build_bitwarden_client_for_connection(
    conn: &PluginConnection,
    secrets: &Value,
) -> ApiResult<BitwardenVaultClient> {
    let get_trimmed = |k: &str| {
        get_conn_field(conn, secrets, k)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    // Master password preserves leading/trailing whitespace (matching Bitwarden spec).
    let master_password = get_conn_field(conn, secrets, "BW_MASTER_PASSWORD");
    let (
        Some(server_url),
        Some(email),
        Some(client_id),
        Some(client_secret),
        Some(master_password),
    ) = (
        get_trimmed("BW_SERVER_URL"),
        get_trimmed("BW_EMAIL"),
        get_trimmed("BW_CLIENT_ID"),
        get_trimmed("BW_CLIENT_SECRET"),
        master_password,
    )
    else {
        return Err(ApiError::custom(
            StatusCode::NOT_IMPLEMENTED,
            "bitwarden_vault_unconfigured",
            "Bitwarden vault credentials (BW_SERVER_URL, BW_EMAIL, BW_CLIENT_ID, BW_CLIENT_SECRET, BW_MASTER_PASSWORD) are not configured on this connection",
            false,
        ));
    };
    let allow_local_test = conn
        .config
        .get("values")
        .and_then(|v| v.get("BW_ALLOW_LOCAL_TEST_HTTP"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    BitwardenVaultClient::new(BitwardenVaultConfig {
        server_url,
        email,
        client_id,
        client_secret,
        master_password,
        allow_local_test_http: allow_local_test,
    })
    .map_err(ApiError::from)
}

/// Build a `OnePasswordClient` from a connection's stored config + decrypted secrets.
pub fn build_onepassword_client_for_connection(
    conn: &PluginConnection,
    secrets: &Value,
) -> ApiResult<OnePasswordClient> {
    let get_trimmed = |k: &str| {
        get_conn_field(conn, secrets, k)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let sa_token = get_trimmed("OP_SERVICE_ACCOUNT_TOKEN");
    let connect_host = get_trimmed("OP_CONNECT_HOST");
    let connect_token = get_trimmed("OP_CONNECT_TOKEN");
    let cli_path = get_trimmed("BOTSEAT_OP_CLI_PATH");
    if sa_token.is_none() && (connect_host.is_none() || connect_token.is_none()) {
        return Err(ApiError::custom(
            StatusCode::NOT_IMPLEMENTED,
            "onepassword_vault_unconfigured",
            "1Password connection requires OP_SERVICE_ACCOUNT_TOKEN or OP_CONNECT_HOST + OP_CONNECT_TOKEN",
            false,
        ));
    }
    let allow_local_test_http = conn
        .config
        .get("values")
        .and_then(|v| v.get("OP_ALLOW_LOCAL_TEST_HTTP"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    OnePasswordClient::new(OnePasswordConfig {
        service_account_token: sa_token,
        cli_path,
        connect_host,
        connect_token,
        allow_local_test_http,
    })
    .map_err(ApiError::from)
}

fn is_credential_provider_key(key: &str) -> bool {
    matches!(key, "bitwarden" | "1password")
}

/// Core provider-neutral credential status query (`GetCredentialProviderStatus` & `GET /api/credentials/status`).
/// NEVER returns secret values, item titles, sites, item IDs, vault IDs, or tokens.
pub async fn credential_provider_status_core(
    state: &AppState,
    auth: &AuthContext,
) -> ApiResult<Value> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let mut providers = Vec::new();
    let mut total_ready = 0usize;
    let mut total_saved_items = 0usize;
    let mut needs_attention = false;

    for provider_key in ["bitwarden", "1password"] {
        let conns = repo.list_connections(Some(provider_key)).await?;
        let mut ready_count = 0usize;
        let mut error_count = 0usize;
        let mut needs_auth_count = 0usize;
        let mut saved_item_count = 0usize;

        for conn in conns {
            if !connection_visible_to(&conn, auth) {
                continue;
            }
            match conn.status {
                PluginConnectionStatus::Ready => {
                    ready_count += 1;
                    if let Some(c) = conn.config.get("lastLoginCount").and_then(Value::as_u64) {
                        saved_item_count += c as usize;
                    } else if let Some(arr) =
                        conn.config.get("vault_index").and_then(Value::as_array)
                    {
                        saved_item_count += arr
                            .iter()
                            .filter(|i| {
                                i.get("itemType").and_then(Value::as_str).unwrap_or("login")
                                    == "login"
                            })
                            .count();
                    }
                }
                PluginConnectionStatus::Error => {
                    error_count += 1;
                    needs_attention = true;
                }
                PluginConnectionStatus::NeedsAuth | PluginConnectionStatus::Revoked => {
                    needs_auth_count += 1;
                    needs_attention = true;
                }
                PluginConnectionStatus::Disconnected => {}
            }
        }
        total_ready += ready_count;
        total_saved_items += saved_item_count;
        providers.push(json!({
            "provider": provider_key,
            "connected": ready_count > 0,
            "readyCount": ready_count,
            "errorCount": error_count,
            "needsAuthCount": needs_auth_count,
            "savedItemCount": saved_item_count,
        }));
    }

    Ok(json!({
        "ok": true,
        "connected": total_ready > 0,
        "providers": providers,
        "totalReadyInstances": total_ready,
        "totalSavedItems": total_saved_items,
        "needsAttention": needs_attention,
    }))
}

/// Core unified credential metadata search (`ListCredentials`, `POST /api/credentials/search`,
/// `POST /api/bitwarden/search`). Performs real vault decryption/search and NEVER returns secrets.
pub async fn list_credentials_core(
    state: &AppState,
    auth: &AuthContext,
    site: Option<&str>,
    query: Option<&str>,
    provider_filter: Option<&str>,
) -> ApiResult<Value> {
    list_credentials_core_for_bot(state, auth, None, site, query, provider_filter).await
}

/// Bot-aware unified credential metadata search: additionally annotates items already covered by
/// an active short-term or permanent chat grant for `bot_id` (`preAuthorized: true`) so the bot
/// can invoke `ReadCredential` directly without re-prompting the owner (ZERO secrets).
pub async fn list_credentials_core_for_bot(
    state: &AppState,
    auth: &AuthContext,
    bot_id: Option<Uuid>,
    site: Option<&str>,
    query: Option<&str>,
    provider_filter: Option<&str>,
) -> ApiResult<Value> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let providers_to_scan: Vec<&str> = match provider_filter.map(str::trim) {
        Some("bitwarden") => vec!["bitwarden"],
        Some("1password") => vec!["1password"],
        Some("") | None => vec!["bitwarden", "1password"],
        Some(other) => {
            return Err(ApiError::bad_request(
                "invalid_credential_provider",
                format!(
                    "Unsupported credential provider '{other}'; expected 'bitwarden' or '1password'"
                ),
            ));
        }
    };

    let mut matches = Vec::new();
    let mut provider_errors = Vec::new();

    for provider_key in providers_to_scan {
        if state
            .plugins
            .check_policy(auth, Some(provider_key), PluginPolicyAction::InvokeTool)
            .is_err()
        {
            continue;
        }
        let conns = repo.list_connections(Some(provider_key)).await?;
        for conn in conns {
            if conn.status != PluginConnectionStatus::Ready || !connection_visible_to(&conn, auth) {
                continue;
            }
            let secrets = repo
                .decrypt_connection_secrets(&conn, &state.config.auth_secret)
                .await
                .unwrap_or_else(|_| json!({}));

            match provider_key {
                "bitwarden" => match build_bitwarden_client_for_connection(&conn, &secrets) {
                    Ok(client) => match client.search_login_items(site, query).await {
                        Ok(items) => {
                            for item in items {
                                matches.push(json!({
                                    "provider": "bitwarden",
                                    "connectionId": conn.id,
                                    "accountLabel": conn.account_label,
                                    "itemId": item.item_id,
                                    "title": item.title,
                                    "uris": item.uris,
                                    "hostnames": item.hostnames,
                                }));
                            }
                        }
                        Err(err) => {
                            provider_errors.push(json!({
                                "provider": "bitwarden",
                                "connectionId": conn.id,
                                "accountLabel": conn.account_label,
                                "error": err.code(),
                                "message": err.message(),
                            }));
                        }
                    },
                    Err(err) => {
                        let has_legacy_index = conn
                            .config
                            .get("vault_index")
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty());
                        if has_legacy_index {
                            append_legacy_vault_index_matches(&conn, site, query, &mut matches);
                        } else {
                            let (err_code, err_msg) = match &err {
                                ApiError::Core(c) => (c.code().to_owned(), c.message().to_owned()),
                                ApiError::Custom { code, message, .. } => {
                                    (code.clone(), message.clone())
                                }
                                ApiError::RangeNotSatisfiable { .. } => (
                                    "range_not_satisfiable".to_owned(),
                                    "Range not satisfiable".to_owned(),
                                ),
                            };
                            provider_errors.push(json!({
                                "provider": "bitwarden",
                                "connectionId": conn.id,
                                "accountLabel": conn.account_label,
                                "error": err_code,
                                "message": err_msg,
                            }));
                        }
                    }
                },
                "1password" => match build_onepassword_client_for_connection(&conn, &secrets) {
                    Ok(client) => match client.search_login_items(site, query).await {
                        Ok(items) => {
                            for item in items {
                                matches.push(json!({
                                    "provider": "1password",
                                    "connectionId": conn.id,
                                    "accountLabel": conn.account_label,
                                    "vaultId": item.vault_id,
                                    "vaultName": item.vault_name,
                                    "itemId": item.item_id,
                                    "title": item.title,
                                    "uris": item.uris,
                                    "hostnames": item.hostnames,
                                }));
                            }
                        }
                        Err(err) => {
                            provider_errors.push(json!({
                                "provider": "1password",
                                "connectionId": conn.id,
                                "accountLabel": conn.account_label,
                                "error": err.code(),
                                "message": err.message(),
                            }));
                        }
                    },
                    Err(err) => {
                        let (err_code, err_msg) = match &err {
                            ApiError::Core(c) => (c.code().to_owned(), c.message().to_owned()),
                            ApiError::Custom { code, message, .. } => {
                                (code.clone(), message.clone())
                            }
                            ApiError::RangeNotSatisfiable { .. } => (
                                "range_not_satisfiable".to_owned(),
                                "Range not satisfiable".to_owned(),
                            ),
                        };
                        provider_errors.push(json!({
                            "provider": "1password",
                            "connectionId": conn.id,
                            "accountLabel": conn.account_label,
                            "error": err_code,
                            "message": err_msg,
                        }));
                    }
                },
                _ => {}
            }
        }
    }

    if let Some(bid) = bot_id
        && let Ok(active_grants) = repo
            .list_routine_credential_grants(&auth.user_id, Some(bid), None)
            .await
    {
        let chat_grants: Vec<_> = active_grants
            .into_iter()
            .filter(|g| g.allow_in_chat && g.connection_status.as_deref() == Some("ready"))
            .collect();
        if !chat_grants.is_empty() {
            for item in &mut matches {
                let conn_id_str = item
                    .get("connectionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let item_id_str = item.get("itemId").and_then(Value::as_str).unwrap_or("");
                let vault_id_str = item.get("vaultId").and_then(Value::as_str).unwrap_or("");
                let matching_grants: Vec<_> = chat_grants
                    .iter()
                    .filter(|g| {
                        g.connection_id.to_string() == conn_id_str
                            && g.item_id == item_id_str
                            && (g.vault_id.is_empty() || g.vault_id == vault_id_str)
                    })
                    .collect();
                if !matching_grants.is_empty()
                    && let Some(obj) = item.as_object_mut()
                {
                    let mut union_fields: Vec<String> = Vec::new();
                    for g in &matching_grants {
                        for f in &g.allowed_fields {
                            if !union_fields.contains(f) {
                                union_fields.push(f.clone());
                            }
                        }
                    }
                    union_fields.sort();
                    let has_permanent = matching_grants.iter().any(|g| g.expires_at.is_none());
                    let latest_exp = if has_permanent {
                        None
                    } else {
                        matching_grants.iter().filter_map(|g| g.expires_at).max()
                    };
                    obj.insert("preAuthorized".to_owned(), Value::Bool(true));
                    obj.insert("preAuthorizedFields".to_owned(), json!(union_fields));
                    obj.insert(
                        "preAuthorizedHostname".to_owned(),
                        Value::String(matching_grants[0].target_hostname.clone()),
                    );
                    if let Some(exp) = latest_exp {
                        obj.insert(
                            "preAuthorizedExpiresAt".to_owned(),
                            Value::String(exp.to_rfc3339()),
                        );
                    }
                }
            }
        }
    }

    let mut out = json!({
        "ok": true,
        "items": matches,
        "requiresUserChoice": matches.len() > 1,
    });
    if !provider_errors.is_empty() {
        out["providerErrors"] = Value::Array(provider_errors);
    }
    Ok(out)
}

fn append_legacy_vault_index_matches(
    conn: &PluginConnection,
    site: Option<&str>,
    query: Option<&str>,
    matches: &mut Vec<Value>,
) {
    let Some(items) = conn.config.get("vault_index").and_then(Value::as_array) else {
        return;
    };
    let site_host = site.and_then(extract_normalized_hostname);
    let q_lower = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let raw_site_lower = site
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    for item in items {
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
        let hostnames: Vec<String> = uris
            .iter()
            .filter_map(|u| extract_normalized_hostname(u))
            .collect();
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let site_ok = match (site_host.as_deref(), raw_site_lower.as_deref()) {
            (Some(sh), Some(raw)) => {
                hostnames.iter().any(|h| h == sh)
                    || title.to_ascii_lowercase().contains(raw)
                    || uris.iter().any(|u| u.to_ascii_lowercase().contains(raw))
            }
            _ => true,
        };
        let query_ok = match q_lower.as_deref() {
            Some(q) => {
                title.to_ascii_lowercase().contains(q)
                    || hostnames.iter().any(|h| h.contains(q))
                    || uris.iter().any(|u| u.to_ascii_lowercase().contains(q))
            }
            None => true,
        };
        if site_ok && query_ok {
            matches.push(json!({
                "provider": "bitwarden",
                "connectionId": conn.id,
                "accountLabel": conn.account_label,
                "itemId": item.get("itemId").and_then(Value::as_str).unwrap_or(""),
                "title": title,
                "uris": uris,
                "hostnames": hostnames,
            }));
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenSearchRequest {
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub query: Option<String>,
}

/// `POST /api/bitwarden/search` — read-only search across all `ready` Bitwarden instances,
/// NEVER returning any secret values.
pub async fn search_bitwarden_items(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BitwardenSearchRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, Some("bitwarden"), PluginPolicyAction::InvokeTool)?;
    let site = req.hostname.trim();
    let out = list_credentials_core(
        &state,
        &auth,
        if site.is_empty() { None } else { Some(site) },
        req.query.as_deref(),
        Some("bitwarden"),
    )
    .await?;
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialSearchRequest {
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
}

/// `GET /api/credentials/status`
pub async fn get_credential_provider_status(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    Ok(Json(credential_provider_status_core(&state, &auth).await?))
}

/// `POST /api/credentials/search`
pub async fn search_credentials(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CredentialSearchRequest>,
) -> ApiResult<Json<Value>> {
    let site = req
        .site
        .as_deref()
        .or(req.hostname.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Ok(Json(
        list_credentials_core(
            &state,
            &auth,
            site,
            req.query.as_deref(),
            req.provider.as_deref(),
        )
        .await?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenApprovalRequestBody {
    pub connection_id: Uuid,
    pub item_id: String,
    #[serde(default)]
    pub vault_id: Option<String>,
    pub item_title: String,
    pub target_hostname: String,
    pub fields: Vec<String>,
    #[serde(default)]
    pub task_scope_id: String,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub source_call_id: Option<String>,
    pub ttl_seconds: Option<i64>,
}

/// Core per-read credential approval creator for both Bitwarden and 1Password.
pub async fn request_credential_approval_core(
    state: &AppState,
    auth: &AuthContext,
    req: BitwardenApprovalRequestBody,
) -> ApiResult<Value> {
    if req.fields.is_empty() {
        return Err(ApiError::bad_request(
            "bitwarden_field_not_allowed",
            "At least one Login field (username, password, totp) must be requested",
        ));
    }
    for f in &req.fields {
        if !matches!(f.as_str(), "username" | "password" | "totp") {
            return Err(ApiError::bad_request(
                "bitwarden_field_not_allowed",
                format!(
                    "Unsupported credential read field '{f}'; only username, password, totp allowed"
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
                "Credential provider instance connection not found",
            )
        })?;
    ensure_connection_owner(&conn, auth)?;
    if !is_credential_provider_key(&conn.plugin_key) || conn.status != PluginConnectionStatus::Ready
    {
        return Err(ApiError::conflict(
            "plugin_connection_not_ready",
            "Credential provider instance must be a ready Bitwarden or 1Password connection",
        ));
    }
    state
        .plugins
        .check_policy(auth, Some(&conn.plugin_key), PluginPolicyAction::InvokeTool)?;

    if conn.plugin_key == "bitwarden"
        && let Some(raw_url) = conn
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

    let target_hostname = extract_normalized_hostname(&req.target_hostname).ok_or_else(|| {
        ApiError::bad_request(
            "invalid_target_hostname",
            "RequestCredentialReadApproval requires a non-empty valid targetHostname or URL",
        )
    })?;
    let task_scope_id = if req.task_scope_id.trim().is_empty() {
        req.run_id
            .map(|r| r.to_string())
            .unwrap_or_else(|| new_uuid_v7().to_string())
    } else {
        req.task_scope_id.trim().to_owned()
    };

    let now = Utc::now();
    let ttl = req.ttl_seconds.unwrap_or(300).clamp(1, 1800);

    // Spec 010.4.1+: If this bot already has an active short-term or permanent chat grant covering
    // the exact (connection, item, vault, targetHostname, fields), do NOT spam a duplicate DM card;
    // return `alreadyApproved: true` so the bot calls `ReadCredential` immediately.
    if let Some(bot_id) = req.bot_id
        && let Ok(Some(existing_grant)) = repo
            .find_matching_credential_grant(
                &auth.user_id,
                bot_id,
                conn.id,
                &req.item_id,
                req.vault_id.as_deref(),
                Some(&target_hostname),
                &req.fields,
                false,
                false,
            )
            .await
    {
        return Ok(json!({
            "ok": true,
            "status": "approved",
            "alreadyApproved": true,
            "preAuthorized": true,
            "routineGrantId": existing_grant.id,
            "allowInRoutines": existing_grant.allow_in_routines,
            "grantExpiresAt": existing_grant.expires_at,
            "provider": conn.plugin_key,
            "accountLabel": conn.account_label,
            "itemTitle": req.item_title,
            "targetHostname": target_hostname,
            "fields": req.fields,
            "taskScopeId": task_scope_id,
            "message": "Already covered by an active approval-free grant; call ReadCredential directly without asking the user again.",
        }));
    }

    let approval_id = new_uuid_v7();

    // Best-effort lookup of authoritative non-secret item metadata (URIs, real title, vault name)
    // so the approval card lets the user verify the exact vault item (e.g. among many ports on one IP)
    // without ever decrypting or exposing username/password/totp.
    let mut item_uris: Vec<String> = Vec::new();
    let mut vault_item_title: Option<String> = None;
    let mut vault_name: Option<String> = None;
    let vault_account: Option<String> = conn
        .config
        .get("values")
        .and_then(|v| v.get("BW_EMAIL"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if let Ok(secrets) = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
    {
        let meta_lookup = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            match conn.plugin_key.as_str() {
                "bitwarden" => {
                    let client = build_bitwarden_client_for_connection(&conn, &secrets).ok()?;
                    let meta = client.fetch_login_item_metadata(&req.item_id).await.ok()?;
                    Some((meta.title, meta.uris, None::<String>))
                }
                "1password" => {
                    let client = build_onepassword_client_for_connection(&conn, &secrets).ok()?;
                    let meta = client
                        .fetch_login_item_metadata(
                            req.vault_id.as_deref().unwrap_or(""),
                            &req.item_id,
                        )
                        .await
                        .ok()?;
                    let vn = (!meta.vault_name.trim().is_empty()).then_some(meta.vault_name);
                    Some((meta.title, meta.uris, vn))
                }
                _ => None,
            }
        })
        .await;
        if let Ok(Some((real_title, uris, vname))) = meta_lookup {
            if !real_title.trim().is_empty() {
                vault_item_title = Some(real_title);
            }
            item_uris = uris;
            vault_name = vname;
        }
    }

    // Resolve originating channel & background task context so approvals never leak from
    // `bot_side_chat` into `bot_dm` and can resume linked `bot_tasks` in place.
    let (run_origin_cid, run_subagent_id, run_task_id, run_task_gen) =
        resolve_run_approval_context(&state.pool, req.run_id).await;
    let mut card_channel_id = req.channel_id.or(run_origin_cid);
    let mut card_message_id: Option<Uuid> = None;
    if let Some(bot_id) = req.bot_id {
        if let Ok(ch_id) = resolve_owner_bot_dm_channel(state, bot_id, card_channel_id).await {
            card_channel_id = Some(ch_id);
        }
        if let Some(ch_id) = card_channel_id {
            let msg_id = new_uuid_v7();
            let card_meta = json!({
                "type": "credential-read-approval",
                "cardKind": "credential_read_approval",
                "cardState": "pending",
                "approvalId": approval_id,
                "provider": conn.plugin_key,
                "accountLabel": conn.account_label,
                "vaultAccount": vault_account,
                "vaultName": vault_name,
                "connectionId": conn.id,
                "itemId": req.item_id,
                "vaultId": req.vault_id,
                "itemTitle": req.item_title,
                "vaultItemTitle": vault_item_title,
                "itemUris": item_uris,
                "targetHostname": target_hostname,
                "fields": req.fields,
            });
            let content = format!(
                "Approval requested to read [{}] for '{}' ({}) to sign in on {}",
                req.fields.join(", "),
                req.item_title,
                conn.account_label,
                target_hostname
            );
            let inserted = sqlx::query(
                r#"
                INSERT INTO channel_messages (
                    id, channel_id, sender_kind, sender_bot_id, conversation_source,
                    content, message_status, metadata, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, 'channel', $5, $6, $7, $8, $8)
                "#,
            )
            .bind(msg_id)
            .bind(ch_id)
            .bind(MessageSenderKind::Agent.as_str())
            .bind(bot_id)
            .bind(content)
            .bind(MessageStatus::Completed.as_str())
            .bind(card_meta)
            .bind(now)
            .execute(&state.pool)
            .await;
            if inserted.is_ok() {
                card_message_id = Some(msg_id);
            }
        }
    }

    let approval = ApprovalRequest {
        id: approval_id,
        kind: ApprovalKind::BitwardenRead,
        owner_user_id: auth.user_id.clone(),
        bot_id: req.bot_id,
        run_id: req.run_id,
        channel_id: card_channel_id,
        message_id: card_message_id,
        source_call_id: req.source_call_id,
        status: ApprovalStatus::ApprovalPending,
        policy_version: Some(1),
        read_lease_digest: None,
        request_payload: json!({
            "provider": conn.plugin_key,
            "connectionId": conn.id.to_string(),
            "accountLabel": conn.account_label,
            "itemId": req.item_id,
            "vaultId": req.vault_id,
            "itemTitle": req.item_title,
            "targetHostname": target_hostname,
            "fields": req.fields,
            "taskScopeId": task_scope_id,
            "originChannelId": card_channel_id.map(|id| id.to_string()),
            "subagentId": run_subagent_id.map(|id| id.to_string()),
            "taskId": run_task_id.map(|id| id.to_string()),
            "generation": run_task_gen,
        }),
        decision_payload: None,
        expires_at: Some(now + Duration::seconds(ttl)),
        decided_at: None,
        consumed_at: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_approval(&approval).await?;
    state.wakeup.notify();

    Ok(json!({
        "ok": true,
        "approvalId": approval.id,
        "status": approval.status,
        "provider": conn.plugin_key,
        "accountLabel": conn.account_label,
        "itemTitle": req.item_title,
        "targetHostname": target_hostname,
        "fields": req.fields,
        "taskScopeId": task_scope_id,
        "expiresAt": approval.expires_at,
    }))
}

/// `POST /api/bitwarden/request-approval` (`RequestBitwardenReadApproval`)
pub async fn request_bitwarden_approval(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BitwardenApprovalRequestBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let out = request_credential_approval_core(&state, &auth, req).await?;
    Ok((StatusCode::CREATED, Json(out)))
}

/// `POST /api/credentials/request-approval`
pub async fn request_credential_approval(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BitwardenApprovalRequestBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let out = request_credential_approval_core(&state, &auth, req).await?;
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenReadRequest {
    pub connection_id: Uuid,
    pub item_id: String,
    #[serde(default)]
    pub vault_id: Option<String>,
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(default)]
    pub approval_id: Option<Uuid>,
    #[serde(default)]
    pub task_scope_id: String,
    #[serde(default)]
    pub read_lease_digest: String,
    #[serde(default)]
    pub target_hostname: Option<String>,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
}

struct IssuedSecureFillBatch {
    first_ref: String,
    first_handle: String,
    references_map: serde_json::Map<String, Value>,
}

/// Shared zero-plaintext vault decryption helper for both interactive per-read approvals
/// and pre-authorized routine credential grants (`Spec 010.4` / `Spec 010.4.1`).
#[allow(clippy::too_many_arguments)]
async fn decrypt_fields_into_secure_fill(
    state: &AppState,
    repo: &Spec010PluginRepo,
    conn: &PluginConnection,
    owner_user_id: &str,
    bot_id: Option<Uuid>,
    run_id: Option<Uuid>,
    approval_id: Option<Uuid>,
    item_id: &str,
    approved_vault_id: &str,
    target_hostname: &str,
    requested_fields: &[String],
) -> ApiResult<IssuedSecureFillBatch> {
    let secrets = repo
        .decrypt_connection_secrets(conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));

    let now = Utc::now();
    let mut references_map = serde_json::Map::new();
    let mut first_ref = String::new();
    let mut first_handle = String::new();

    match conn.plugin_key.as_str() {
        "bitwarden" => {
            let vault_client = build_bitwarden_client_for_connection(conn, &secrets)?;
            for f in requested_fields {
                let fetched = vault_client.fetch_approved_login_field(item_id, f).await?;
                let suffix = &Uuid::new_v4().simple().to_string()[..16];
                let reference = format!("$BOTSEAT_CREDENTIAL_{}_{suffix}", f.to_ascii_uppercase());
                let handle = format!("bwfill_{}", Uuid::new_v4().simple());
                state.plugins.insert_secure_fill_lease(SecureFillLease {
                    reference: reference.clone(),
                    handle: handle.clone(),
                    owner_user_id: owner_user_id.to_owned(),
                    bot_id,
                    run_id,
                    approval_id,
                    provider: "bitwarden".to_owned(),
                    connection_id: conn.id,
                    item_id: fetched.item_id.clone(),
                    target_hostname: target_hostname.to_owned(),
                    field: fetched.field.clone(),
                    value: fetched.value.clone(),
                    expires_at: now + Duration::seconds(DEFAULT_SECURE_FILL_TTL_SECS),
                });
                if first_ref.is_empty() {
                    first_ref = reference.clone();
                    first_handle = handle.clone();
                }
                references_map.insert(
                    f.clone(),
                    json!({
                        "browserReference": reference,
                        "secureFillHandle": handle,
                    }),
                );
            }
        }
        "1password" => {
            let op_client = build_onepassword_client_for_connection(conn, &secrets)?;
            for f in requested_fields {
                let fetched = op_client
                    .fetch_approved_login_field(approved_vault_id, item_id, f)
                    .await?;
                let suffix = &Uuid::new_v4().simple().to_string()[..16];
                let reference = format!("$BOTSEAT_CREDENTIAL_{}_{suffix}", f.to_ascii_uppercase());
                let handle = format!("opfill_{}", Uuid::new_v4().simple());
                state.plugins.insert_secure_fill_lease(SecureFillLease {
                    reference: reference.clone(),
                    handle: handle.clone(),
                    owner_user_id: owner_user_id.to_owned(),
                    bot_id,
                    run_id,
                    approval_id,
                    provider: "1password".to_owned(),
                    connection_id: conn.id,
                    item_id: fetched.item_id.clone(),
                    target_hostname: target_hostname.to_owned(),
                    field: fetched.field.clone(),
                    value: fetched.value.clone(),
                    expires_at: now + Duration::seconds(DEFAULT_SECURE_FILL_TTL_SECS),
                });
                if first_ref.is_empty() {
                    first_ref = reference.clone();
                    first_handle = handle.clone();
                }
                references_map.insert(
                    f.clone(),
                    json!({
                        "browserReference": reference,
                        "secureFillHandle": handle,
                    }),
                );
            }
        }
        _ => {
            return Err(ApiError::bad_request(
                "invalid_credential_provider",
                "Unsupported credential provider",
            ));
        }
    }

    Ok(IssuedSecureFillBatch {
        first_ref,
        first_handle,
        references_map,
    })
}

/// Routine-scoped `ListCredentials` (`Spec 010.4.1`): returns ONLY non-secret metadata for
/// pre-authorized `routine_credential_grants` belonging to `bot_id` whose backing connection is
/// `ready`. Fails closed (`403`) if the bot has no active routine grants.
pub async fn list_routine_granted_credentials_core(
    state: &AppState,
    auth: &AuthContext,
    bot_id: Uuid,
    site: Option<&str>,
    query: Option<&str>,
    provider_filter: Option<&str>,
) -> ApiResult<Value> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let raw_grants = repo
        .list_routine_credential_grants(&auth.user_id, Some(bot_id), None)
        .await?;
    let mut grants = Vec::new();
    for g in raw_grants {
        if !g.allow_in_routines
            || g.connection_status.as_deref() != Some("ready")
            || g.allowed_fields.is_empty()
        {
            continue;
        }
        let Ok(Some(conn)) = repo.get_connection(g.connection_id).await else {
            continue;
        };
        if ensure_connection_owner(&conn, auth).is_err()
            || !is_credential_provider_key(&conn.plugin_key)
            || conn.status != PluginConnectionStatus::Ready
        {
            continue;
        }
        if state
            .plugins
            .check_policy(auth, Some(&g.provider), PluginPolicyAction::InvokeTool)
            .is_err()
        {
            continue;
        }
        grants.push(g);
    }

    if grants.is_empty() {
        return Err(ApiError::forbidden(
            "credential_tool_forbidden",
            "Background automation runs cannot list saved credentials without pre-authorized routine grants",
        ));
    }

    let site_host = site.and_then(extract_normalized_hostname);
    let query_lower = query
        .map(|q| q.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let provider_lower = provider_filter
        .map(|p| p.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut items = Vec::new();
    for g in grants {
        if let Some(ref pf) = provider_lower
            && g.provider != *pf
        {
            continue;
        }
        if let Some(ref sh) = site_host {
            let gh = g.target_hostname.to_ascii_lowercase();
            let host_matches =
                gh == *sh || gh.ends_with(&format!(".{sh}")) || sh.ends_with(&format!(".{gh}"));
            if !host_matches {
                continue;
            }
        }
        if let Some(ref ql) = query_lower {
            let matched = g.item_title.to_ascii_lowercase().contains(ql)
                || g.target_hostname.to_ascii_lowercase().contains(ql)
                || g.account_label.to_ascii_lowercase().contains(ql)
                || g.provider.contains(ql);
            if !matched {
                continue;
            }
        }
        let mut entry = json!({
            "provider": g.provider,
            "connectionId": g.connection_id,
            "accountLabel": g.account_label,
            "itemId": g.item_id,
            "title": g.item_title,
            "uris": [format!("https://{}", g.target_hostname)],
            "hostnames": [g.target_hostname],
            "allowedFields": g.allowed_fields,
            "routineGrantId": g.id,
            "routinePreAuthorized": true,
        });
        if !g.vault_id.is_empty()
            && let Some(obj) = entry.as_object_mut()
        {
            obj.insert("vaultId".to_owned(), Value::String(g.vault_id));
        }
        items.push(entry);
    }

    Ok(json!({
        "ok": true,
        "items": items,
        "requiresUserChoice": false,
        "routinePreAuthorized": true,
    }))
}

/// Pre-authorized `ReadCredential` (`Spec 010.4.1`): strictly verifies a persisted
/// `routine_credential_grants` record matching `(owner, bot_id, connection_id, item_id, vault_id,
/// target_hostname?, requested_fields ⊆ allowed_fields)` on a `ready` connection (and matching
/// `for_routine` scope + non-expired `expires_at`), then decrypts directly into an ephemeral
/// `SecureFillLease` bound to `grant.target_hostname` (ZERO plaintext).
pub async fn read_credential_via_grant_core(
    state: &AppState,
    auth: &AuthContext,
    bot_id: Uuid,
    req: BitwardenReadRequest,
    lease_run_id: Option<Uuid>,
    for_routine: bool,
) -> ApiResult<Value> {
    let mut requested_fields: Vec<String> = Vec::new();
    if let Some(ref single) = req.field {
        let trimmed = single.trim();
        if !trimmed.is_empty() {
            requested_fields.push(trimmed.to_owned());
        }
    }
    for f in &req.fields {
        let trimmed = f.trim();
        if !trimmed.is_empty() && !requested_fields.iter().any(|x| x == trimmed) {
            requested_fields.push(trimmed.to_owned());
        }
    }
    if requested_fields.is_empty() {
        return Err(ApiError::forbidden(
            "bitwarden_action_forbidden",
            "At least one read-only Login field (username, password, totp) is required",
        ));
    }
    for f in &requested_fields {
        if !matches!(f.as_str(), "username" | "password" | "totp") {
            return Err(ApiError::forbidden(
                "bitwarden_action_forbidden",
                "Only read-only Login fields (username, password, totp) are permitted",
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
                "Credential provider instance connection not found",
            )
        })?;
    ensure_connection_owner(&conn, auth)?;
    if !is_credential_provider_key(&conn.plugin_key) || conn.status != PluginConnectionStatus::Ready
    {
        return Err(ApiError::conflict(
            "plugin_connection_not_ready",
            "Credential provider instance must be a ready Bitwarden or 1Password connection",
        ));
    }
    state
        .plugins
        .check_policy(auth, Some(&conn.plugin_key), PluginPolicyAction::InvokeTool)?;

    let req_host = match req
        .target_hostname
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(extract_normalized_hostname(raw).ok_or_else(|| {
            ApiError::forbidden(
                "credential_tool_forbidden",
                "Invalid targetHostname for pre-authorized credential read",
            )
        })?),
        None => None,
    };

    let grant = repo
        .find_matching_credential_grant(
            &auth.user_id,
            bot_id,
            req.connection_id,
            &req.item_id,
            req.vault_id.as_deref(),
            req_host.as_deref(),
            &requested_fields,
            for_routine,
            true,
        )
        .await?
        .ok_or_else(|| {
            ApiError::forbidden(
                if for_routine {
                    "credential_tool_forbidden"
                } else {
                    "bitwarden_approval_required"
                },
                "Credential read requires an active approval or matching pre-authorized grant for this bot, connection, item, vault, hostname, and field(s)",
            )
        })?;

    let issued = decrypt_fields_into_secure_fill(
        state,
        &repo,
        &conn,
        &auth.user_id,
        Some(bot_id),
        lease_run_id.or(req.run_id),
        grant.source_approval_id,
        &req.item_id,
        &grant.vault_id,
        &grant.target_hostname,
        &requested_fields,
    )
    .await?;

    let primary_field = requested_fields.first().cloned().unwrap_or_default();
    Ok(json!({
        "ok": true,
        "provider": conn.plugin_key,
        "deliveredToSecureFill": true,
        "browserReference": issued.first_ref,
        "secureFillHandle": issued.first_handle,
        "references": Value::Object(issued.references_map),
        "ttlSeconds": DEFAULT_SECURE_FILL_TTL_SECS,
        "expiresInSeconds": DEFAULT_SECURE_FILL_TTL_SECS,
        "field": primary_field,
        "fields": requested_fields,
        "targetHostname": grant.target_hostname,
        "vaultVerified": true,
        "preAuthorized": true,
        "routinePreAuthorized": for_routine,
        "routineGrantId": grant.id,
        "grantExpiresAt": grant.expires_at,
    }))
}

/// Routine-scoped wrapper for [`read_credential_via_grant_core`].
pub async fn read_credential_via_routine_grant_core(
    state: &AppState,
    auth: &AuthContext,
    bot_id: Uuid,
    req: BitwardenReadRequest,
    lease_run_id: Option<Uuid>,
) -> ApiResult<Value> {
    read_credential_via_grant_core(state, auth, bot_id, req, lease_run_id, true).await
}

/// Core approved credential reader for both Bitwarden (pure-Rust EncString decryption + TOTP)
/// and 1Password (`op` CLI Service Account / Connect Server + TOTP).
/// Stores decrypted plaintext ONLY in ephemeral `SecureFillLease` and returns ONLY opaque
/// `$BOTSEAT_CREDENTIAL_<FIELD>_<HEX>` references.
pub async fn read_credential_core(
    state: &AppState,
    auth: &AuthContext,
    req: BitwardenReadRequest,
    require_digest: bool,
    consume_entire_approval: bool,
    lease_run_id: Option<Uuid>,
) -> ApiResult<Value> {
    let mut requested_fields: Vec<String> = Vec::new();
    if let Some(ref single) = req.field {
        let trimmed = single.trim();
        if !trimmed.is_empty() {
            requested_fields.push(trimmed.to_owned());
        }
    }
    for f in &req.fields {
        let trimmed = f.trim();
        if !trimmed.is_empty() && !requested_fields.iter().any(|x| x == trimmed) {
            requested_fields.push(trimmed.to_owned());
        }
    }
    if requested_fields.is_empty() {
        return Err(ApiError::forbidden(
            "bitwarden_action_forbidden",
            "At least one read-only Login field (username, password, totp) is required",
        ));
    }
    for f in &requested_fields {
        if !matches!(f.as_str(), "username" | "password" | "totp") {
            return Err(ApiError::forbidden(
                "bitwarden_action_forbidden",
                "Only read-only Login fields (username, password, totp) are permitted",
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
                "Credential provider instance connection not found",
            )
        })?;
    ensure_connection_owner(&conn, auth)?;
    if !is_credential_provider_key(&conn.plugin_key) || conn.status != PluginConnectionStatus::Ready
    {
        return Err(ApiError::conflict(
            "plugin_connection_not_ready",
            "Credential provider instance must be a ready Bitwarden or 1Password connection",
        ));
    }
    state
        .plugins
        .check_policy(auth, Some(&conn.plugin_key), PluginPolicyAction::InvokeTool)?;

    if let Err(err) = repo.expire_overdue_approvals().await {
        tracing::warn!(error = %err, "Failed expiring overdue credential approvals");
    }

    let expected_digest = if require_digest {
        if req.read_lease_digest.trim().is_empty() {
            return Err(ApiError::forbidden(
                "bitwarden_approval_required",
                "readLeaseDigest is required to consume a credential read approval",
            ));
        }
        Some(req.read_lease_digest.trim())
    } else if !req.read_lease_digest.trim().is_empty() {
        Some(req.read_lease_digest.trim())
    } else {
        None
    };

    let task_scope_opt = if req.task_scope_id.trim().is_empty() {
        None
    } else {
        Some(req.task_scope_id.trim())
    };

    let outcome = repo
        .consume_credential_approval_fields(
            &auth.user_id,
            req.connection_id,
            &req.item_id,
            req.vault_id.as_deref(),
            &requested_fields,
            req.approval_id,
            task_scope_opt,
            expected_digest,
            req.bot_id,
            req.run_id,
            consume_entire_approval,
        )
        .await?;

    let approval = match outcome {
        ConsumeCredentialApprovalOutcome::Consumed(a) => a,
        ConsumeCredentialApprovalOutcome::FieldNotApproved(f) => {
            return Err(ApiError::forbidden(
                "bitwarden_approval_required",
                format!("Field '{f}' was not approved in this credential approval"),
            ));
        }
        ConsumeCredentialApprovalOutcome::FieldAlreadyConsumed(f) => {
            return Err(ApiError::forbidden(
                "bitwarden_approval_required",
                format!(
                    "Field '{f}' was already consumed from this approval; request fresh owner approval"
                ),
            ));
        }
        ConsumeCredentialApprovalOutcome::NotFound => {
            let has_expired: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS(
                    SELECT 1 FROM approval_requests
                    WHERE kind = 'bitwarden_read'
                      AND owner_user_id = $1
                      AND status = 'expired'
                      AND request_payload->>'connectionId' = $2
                      AND request_payload->>'itemId' = $3
                      AND ($4::text IS NULL OR request_payload->>'taskScopeId' = $4)
                )
                "#,
            )
            .bind(&auth.user_id)
            .bind(req.connection_id.to_string())
            .bind(&req.item_id)
            .bind(task_scope_opt)
            .fetch_one(&state.pool)
            .await?;

            if has_expired {
                return Err(ApiError::forbidden(
                    "bitwarden_approval_expired",
                    "Credential read approval has expired; request fresh owner approval",
                ));
            }
            return Err(ApiError::forbidden(
                "bitwarden_approval_required",
                "Reading credentials requires an approved, unconsumed owner approval matching instance, item, scope, and bot/run",
            ));
        }
    };

    let raw_target_hostname = approval
        .request_payload
        .get("targetHostname")
        .and_then(Value::as_str)
        .unwrap_or("");
    let target_hostname = extract_normalized_hostname(raw_target_hostname).ok_or_else(|| {
        ApiError::forbidden(
            "invalid_target_hostname",
            "Approved credential request is missing a valid targetHostname",
        )
    })?;
    // Strictly bind vaultId from the approved row; NEVER let req.vault_id override it.
    let approved_vault_id = approval
        .request_payload
        .get("vaultId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    if let Some(req_vid) = req
        .vault_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !approved_vault_id.is_empty()
        && req_vid != approved_vault_id
    {
        return Err(ApiError::forbidden(
            "bitwarden_approval_required",
            "Requested vaultId does not match the approved credential vaultId",
        ));
    }

    let issued = decrypt_fields_into_secure_fill(
        state,
        &repo,
        &conn,
        &auth.user_id,
        req.bot_id.or(approval.bot_id),
        lease_run_id.or(req.run_id),
        Some(approval.id),
        &req.item_id,
        &approved_vault_id,
        &target_hostname,
        &requested_fields,
    )
    .await?;

    let primary_field = requested_fields.first().cloned().unwrap_or_default();
    Ok(json!({
        "ok": true,
        "provider": conn.plugin_key,
        "deliveredToSecureFill": true,
        "browserReference": issued.first_ref,
        "secureFillHandle": issued.first_handle,
        "references": Value::Object(issued.references_map),
        "ttlSeconds": DEFAULT_SECURE_FILL_TTL_SECS,
        "expiresInSeconds": DEFAULT_SECURE_FILL_TTL_SECS,
        "approvalId": approval.id,
        "consumedAt": approval.consumed_at,
        "field": primary_field,
        "fields": requested_fields,
        "targetHostname": target_hostname,
        "vaultVerified": true,
    }))
}

/// `POST /api/bitwarden/read` (`ReadBitwardenCredential`):
/// Preserves strict `readLeaseDigest` + single-use consumption on HTTP API while upgrading to
/// pure-Rust KDF + EncString decryption and returning both `browserReference` and `secureFillHandle`.
pub async fn read_bitwarden_credential(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BitwardenReadRequest>,
) -> ApiResult<Json<Value>> {
    let out = read_credential_core(&state, &auth, req, true, true, None).await?;
    Ok(Json(out))
}

/// `POST /api/credentials/read`
pub async fn read_credential(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<BitwardenReadRequest>,
) -> ApiResult<Json<Value>> {
    let out = read_credential_core(&state, &auth, req, true, false, None).await?;
    Ok(Json(out))
}

fn default_consume_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveSecureFillRequest {
    pub bot_id: Uuid,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    pub references: Vec<String>,
    #[serde(default = "default_consume_true")]
    pub consume: bool,
}

/// `POST /api/internal/secure-fill/resolve` (protected by `BOTSEAT_CONTROL_TOKEN`).
/// Resolves ephemeral opaque `$BOTSEAT_CREDENTIAL_*` references strictly for in-memory delivery
/// from `botseat-worker` into `botseat-computer` browser CDP fill; enforces single-use consumption
/// by default plus owner/bot/run scope binding; never logs plaintext.
pub async fn post_internal_secure_fill_resolve(
    State(state): State<AppState>,
    Json(req): Json<ResolveSecureFillRequest>,
) -> ApiResult<Json<Value>> {
    if req.references.is_empty() || req.references.len() > 16 {
        return Err(ApiError::bad_request(
            "invalid_secure_fill_request",
            "references must contain between 1 and 16 opaque handles",
        ));
    }
    let bot = botseat_db::Spec005BotRepo::new(state.pool.clone())
        .get_bot(req.bot_id)
        .await?
        .ok_or_else(|| {
            ApiError::forbidden(
                "secure_fill_bot_unknown",
                "Resolving bot does not exist or cannot claim secure-fill leases",
            )
        })?;
    let resolved = state.plugins.resolve_secure_fill_references(
        req.bot_id,
        &bot.owner_user_id,
        req.run_id,
        &req.references,
        req.consume,
    );
    Ok(Json(json!({
        "ok": true,
        "resolved": resolved,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeSecureFillRequest {
    pub bot_id: Uuid,
    #[serde(default)]
    pub run_id: Option<Uuid>,
}

/// `POST /api/internal/secure-fill/purge` (protected by `BOTSEAT_CONTROL_TOKEN`).
/// Purges any remaining turn/bot-scoped `SecureFillLease`s when a turn finishes or cancels.
pub async fn post_internal_secure_fill_purge(
    State(state): State<AppState>,
    Json(req): Json<PurgeSecureFillRequest>,
) -> ApiResult<Json<Value>> {
    let purged = state.plugins.purge_run_leases(req.bot_id, req.run_id);
    Ok(Json(json!({
        "ok": true,
        "purged": purged,
    })))
}

/// Allowed short-term credential grant durations (30m / 1h / 8h / 24h).
const ALLOWED_TEMP_GRANT_DURATION_SECS: &[i64] = &[1800, 3600, 28_800, 86_400];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecisionBody {
    #[serde(default)]
    pub always_allow_tool: bool,
    #[serde(default)]
    pub always_allow_plugin: bool,
    #[serde(default)]
    pub allow_in_routines: bool,
    #[serde(default)]
    pub grant_mode: Option<String>,
    #[serde(default)]
    pub grant_duration_seconds: Option<i64>,
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListRoutineCredentialGrantsQuery {
    pub bot_id: Option<Uuid>,
    pub connection_id: Option<Uuid>,
}

/// `GET /api/credentials/routine-grants` (`Spec 010.4.1`)
/// Lists non-secret metadata for the owner's remembered routine credential grants.
pub async fn list_routine_credential_grants(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ListRoutineCredentialGrantsQuery>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let grants = repo
        .list_routine_credential_grants(&auth.user_id, query.bot_id, query.connection_id)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "grants": grants,
    })))
}

/// `DELETE /api/credentials/routine-grants/{id}` (`Spec 010.4.1`)
/// Revokes a remembered routine credential grant and immediately purges active secure-fill leases
/// for the associated credential connection.
pub async fn revoke_routine_credential_grant(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let removed = repo
        .delete_routine_credential_grant(&auth.user_id, id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "routine_credential_grant_not_found",
                "Routine credential grant not found or not owned by user",
            )
        })?;
    state.plugins.purge_connection_leases(removed.connection_id);
    state.wakeup.notify();
    Ok(Json(json!({
        "ok": true,
        "revoked": true,
        "id": removed.id,
        "botId": removed.bot_id,
        "connectionId": removed.connection_id,
    })))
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
    let resolved_grant_mode = match body
        .as_ref()
        .and_then(|b| b.grant_mode.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("once") => "once",
        Some("temporary") => "temporary",
        Some("permanent") => "permanent",
        Some(other) => {
            return Err(ApiError::bad_request(
                "invalid_grant_mode",
                format!(
                    "Unsupported grantMode '{other}'; expected 'once', 'temporary', or 'permanent'"
                ),
            ));
        }
        None => {
            if body.as_ref().is_some_and(|b| b.allow_in_routines) {
                "permanent"
            } else {
                "once"
            }
        }
    };
    let temp_duration_secs = if resolved_grant_mode == "temporary" {
        let dur = body
            .as_ref()
            .and_then(|b| b.grant_duration_seconds)
            .unwrap_or(3600);
        if !ALLOWED_TEMP_GRANT_DURATION_SECS.contains(&dur) {
            return Err(ApiError::bad_request(
                "invalid_grant_duration",
                "grantDurationSeconds must be one of 1800 (30m), 3600 (1h), 28800 (8h), or 86400 (24h)",
            ));
        }
        Some(dur)
    } else {
        None
    };
    // Spec 017: For credential approval requests, resolve the real provider key from the bound
    // plugin connection and enforce `credentials.*` across ALL grant modes (`once`/`temporary`/`permanent`).
    let mut temp_duration_secs = temp_duration_secs;
    if state.config.is_enterprise() {
        let pending_meta = sqlx::query(
            "SELECT kind, request_payload FROM approval_requests WHERE id = $1 AND owner_user_id = $2",
        )
        .bind(id)
        .bind(&auth.user_id)
        .fetch_optional(&state.pool)
        .await?;
        if let Some(row) = pending_meta {
            let kind_str: String = sqlx::Row::try_get(&row, "kind").unwrap_or_default();
            let req_payload: Value =
                sqlx::Row::try_get(&row, "request_payload").unwrap_or_else(|_| json!({}));
            let is_cred_approval = matches!(
                kind_str.as_str(),
                "bitwarden_read" | "credential_read" | "vault_read"
            ) || req_payload.get("itemId").is_some();
            if is_cred_approval {
                let conn_id_opt = req_payload
                    .get("connectionId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let resolved_provider = if let Some(cid) = conn_id_opt {
                    sqlx::query_scalar::<_, String>(
                        "SELECT plugin_key FROM plugin_connections WHERE id = $1",
                    )
                    .bind(cid)
                    .fetch_optional(&state.pool)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "bitwarden".to_owned())
                } else {
                    req_payload
                        .get("provider")
                        .and_then(Value::as_str)
                        .unwrap_or("bitwarden")
                        .to_owned()
                };
                let max_temp_hours = state.enterprise_policy.check_credentials(
                    true,
                    botseat_core::enterprise::CredentialOp::CreateGrant {
                        provider: &resolved_provider,
                        grant_mode: resolved_grant_mode,
                    },
                )?;
                if let (Some(dur), Some(max_h)) = (temp_duration_secs, max_temp_hours) {
                    let max_secs = i64::from(max_h) * 3600;
                    if dur > max_secs {
                        temp_duration_secs = Some(max_secs);
                    }
                }
            }
        }
    }
    let allow_in_routines = resolved_grant_mode == "permanent";
    let decision = body.as_ref().map(|b| {
        json!({
            "alwaysAllowTool": b.always_allow_tool || b.always_allow_plugin,
            "alwaysAllowPlugin": b.always_allow_plugin,
            "allowInRoutines": allow_in_routines,
            "grantMode": resolved_grant_mode,
            "grantDurationSeconds": temp_duration_secs,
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
    let allow_persistent = state
        .enterprise_policy
        .allow_persistent_always_allow(state.config.is_enterprise());
    if is_storage_approval {
        let always_allow = body.as_ref().is_some_and(|b| b.always_allow_tool) && allow_persistent;
        let note_str = body.as_ref().and_then(|b| b.note.as_deref());
        let exec_res = crate::plugins::storage_service::execute_approved_storage_bot_write(
            &state,
            &auth,
            &approved,
            always_allow,
        )
        .await;
        match exec_res {
            Ok(execution_result) => {
                let card_state = if always_allow {
                    "approved_always"
                } else {
                    "approved_once"
                };
                if let (Some(ch_id), Some(msg_id)) = (approved.channel_id, approved.message_id) {
                    emit_card_state_event(&state.pool, ch_id, msg_id, card_state).await;
                }
                let _ = enqueue_approval_decision_wake(
                    &state.pool,
                    ApprovalWakeContext {
                        approval: &approved,
                        decision: "approved",
                        note: note_str,
                        always_allow,
                        storage_exec_outcome: Some(Ok(&execution_result)),
                        dedupe_key_override: None,
                        extra_payload: None,
                    },
                )
                .await;
                state.wakeup.notify();
                return Ok(Json(json!({
                    "approval": approved,
                    "readLeaseDigest": lease_digest,
                    "executionResult": execution_result,
                })));
            }
            Err(err) => {
                if let (Some(ch_id), Some(msg_id)) = (approved.channel_id, approved.message_id) {
                    emit_card_state_event(&state.pool, ch_id, msg_id, "failed").await;
                }
                let (err_code, err_msg) = match &err {
                    ApiError::Core(c) => (c.code().to_owned(), c.message().to_owned()),
                    ApiError::Custom { code, message, .. } => (code.clone(), message.clone()),
                    ApiError::RangeNotSatisfiable { .. } => (
                        "range_not_satisfiable".to_owned(),
                        "Range not satisfiable".to_owned(),
                    ),
                };
                let _ = enqueue_approval_decision_wake(
                    &state.pool,
                    ApprovalWakeContext {
                        approval: &approved,
                        decision: "approved",
                        note: note_str,
                        always_allow,
                        storage_exec_outcome: Some(Err((&err_code, &err_msg))),
                        dedupe_key_override: None,
                        extra_payload: None,
                    },
                )
                .await;
                state.wakeup.notify();
                return Err(err);
            }
        }
    }

    let always_allow_plugin =
        body.as_ref().is_some_and(|b| b.always_allow_plugin) && allow_persistent;
    let always_allow = (body.as_ref().is_some_and(|b| b.always_allow_tool) || always_allow_plugin)
        && allow_persistent;
    let note_str = body.as_ref().and_then(|b| b.note.as_deref());
    let is_plugin_tool_write = approved
        .request_payload
        .get("approvalType")
        .and_then(Value::as_str)
        == Some("plugin_tool_write");

    // If user selected "always allow" on a non-storage plugin_tool_write approval card,
    // persist Allow mode in PG17 (`P1-2`) — either for this tool or all tools of this plugin —
    // and settle any sibling pending cards in the same scope.
    let mut auto_approved_siblings: Vec<ApprovalRequest> = Vec::new();
    let mut always_allow_scope: Option<&'static str> = None;
    if always_allow_plugin && is_plugin_tool_write {
        let plugin_key = approved
            .request_payload
            .get("pluginKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                approved
                    .request_payload
                    .get("toolId")
                    .and_then(Value::as_str)
                    .and_then(|tid| tid.split_once(':').map(|(pk, _)| pk.trim()))
                    .filter(|s| !s.is_empty())
            });
        if let Some(pk) = plugin_key {
            save_owner_plugin_allow_all(&state.pool, &auth.user_id, pk).await?;
            always_allow_scope = Some("plugin");
            auto_approved_siblings = repo
                .approve_pending_plugin_tool_writes_for_plugin(
                    &auth.user_id,
                    pk,
                    approved.id,
                    decision.as_ref(),
                )
                .await?;
        }
    }
    if always_allow_scope.is_none()
        && always_allow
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
        always_allow_scope = Some("tool");
        if is_plugin_tool_write {
            auto_approved_siblings = repo
                .approve_pending_plugin_tool_writes_for_tool(
                    &auth.user_id,
                    tool_id,
                    approved.id,
                    decision.as_ref(),
                )
                .await?;
        }
    }

    // Spec 010.4.1+: Persist a strictly-scoped credential grant when owner selects
    // `temporary` (short-term interactive chat grant with explicit TTL) or `permanent`
    // (long-term interactive chat + unattended routine grant).
    let mut routine_grant = None;
    if approved.kind == ApprovalKind::BitwardenRead
        && resolved_grant_mode != "once"
        && let Some(bot_id) = approved.bot_id
    {
        let provider = approved
            .request_payload
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("bitwarden")
            .trim()
            .to_ascii_lowercase();
        let conn_id_opt = approved
            .request_payload
            .get("connectionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let item_id = approved
            .request_payload
            .get("itemId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let vault_id = approved
            .request_payload
            .get("vaultId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let item_title = approved
            .request_payload
            .get("itemTitle")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let account_label = approved
            .request_payload
            .get("accountLabel")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let target_hostname = approved
            .request_payload
            .get("targetHostname")
            .and_then(Value::as_str)
            .and_then(extract_normalized_hostname);
        let fields: Vec<String> = approved
            .request_payload
            .get("fields")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| matches!(s.as_str(), "username" | "password" | "totp"))
                    .collect()
            })
            .unwrap_or_default();

        if let (Some(connection_id), Some(target_hostname)) = (conn_id_opt, target_hostname)
            && is_credential_provider_key(&provider)
            && !item_id.is_empty()
            && !fields.is_empty()
        {
            let expires_at = temp_duration_secs.map(|secs| Utc::now() + Duration::seconds(secs));
            let grant = repo
                .upsert_routine_credential_grant(&botseat_db::UpsertRoutineCredentialGrantInput {
                    owner_user_id: auth.user_id.clone(),
                    bot_id,
                    connection_id,
                    provider,
                    item_id,
                    vault_id,
                    item_title,
                    account_label,
                    target_hostname,
                    allowed_fields: fields,
                    allow_in_chat: true,
                    allow_in_routines: resolved_grant_mode == "permanent",
                    expires_at,
                    source_approval_id: Some(approved.id),
                })
                .await?;
            routine_grant = Some(grant);
        }
    }

    let primary_card_state = if is_plugin_tool_write && always_allow {
        "approved_always"
    } else {
        "approved"
    };
    if let Some(msg_id) = approved.message_id {
        let patch = if let Some(ref grant) = routine_grant {
            json!({
                "cardState": "approved",
                "grantMode": resolved_grant_mode,
                "allowInRoutines": grant.allow_in_routines,
                "grantExpiresAt": grant.expires_at,
                "routineGrantId": grant.id,
            })
        } else if is_plugin_tool_write {
            json!({
                "cardState": primary_card_state,
                "alwaysAllow": always_allow,
                "alwaysAllowScope": always_allow_scope,
            })
        } else {
            json!({
                "cardState": "approved",
                "grantMode": "once",
                "allowInRoutines": false,
            })
        };
        let _ = sqlx::query(
            r#"
            UPDATE channel_messages
            SET metadata = COALESCE(metadata, '{}'::jsonb) || $2::jsonb,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(msg_id)
        .bind(patch)
        .execute(&state.pool)
        .await;
        if let Some(ch_id) = approved.channel_id {
            emit_card_state_event(&state.pool, ch_id, msg_id, primary_card_state).await;
        }
    }
    let _ = enqueue_approval_decision_wake(
        &state.pool,
        ApprovalWakeContext {
            approval: &approved,
            decision: "approved",
            note: note_str,
            always_allow,
            storage_exec_outcome: None,
            dedupe_key_override: None,
            extra_payload: None,
        },
    )
    .await;

    // Synchronize UI card state for sibling pending cards settled by "always allow",
    // and wake distinct channels/tasks without duplicating wakes for the primary target.
    if !auto_approved_siblings.is_empty() {
        let primary_task_id = approved
            .request_payload
            .get("taskId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut woken_targets: std::collections::HashSet<(
            Option<String>,
            Option<Uuid>,
            Option<Uuid>,
        )> = std::collections::HashSet::new();
        woken_targets.insert((primary_task_id, approved.bot_id, approved.channel_id));

        for sibling in &auto_approved_siblings {
            if let Some(msg_id) = sibling.message_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE channel_messages
                    SET metadata = COALESCE(metadata, '{}'::jsonb) || $2::jsonb,
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(msg_id)
                .bind(json!({
                    "cardState": "approved_always",
                    "alwaysAllow": true,
                    "alwaysAllowScope": always_allow_scope,
                }))
                .execute(&state.pool)
                .await;
                if let Some(ch_id) = sibling.channel_id {
                    emit_card_state_event(&state.pool, ch_id, msg_id, "approved_always").await;
                }
            }
            let sibling_task_id = sibling
                .request_payload
                .get("taskId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let target_key = (sibling_task_id, sibling.bot_id, sibling.channel_id);
            if woken_targets.insert(target_key) {
                let _ = enqueue_approval_decision_wake(
                    &state.pool,
                    ApprovalWakeContext {
                        approval: sibling,
                        decision: "approved",
                        note: note_str,
                        always_allow: true,
                        storage_exec_outcome: None,
                        dedupe_key_override: None,
                        extra_payload: None,
                    },
                )
                .await;
            }
        }
    }
    state.wakeup.notify();

    let mut resp = json!({
        "approval": approved,
        "readLeaseDigest": lease_digest,
    });
    if !auto_approved_siblings.is_empty()
        && let Some(obj) = resp.as_object_mut()
    {
        let sibling_ids: Vec<Uuid> = auto_approved_siblings.iter().map(|s| s.id).collect();
        obj.insert("autoApprovedSiblingIds".to_owned(), json!(sibling_ids));
    }
    if let Some(grant) = routine_grant
        && let Some(obj) = resp.as_object_mut()
    {
        obj.insert(
            "routineGrant".to_owned(),
            serde_json::to_value(grant).unwrap_or(Value::Null),
        );
    }
    Ok(Json(resp))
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
    let note_owned = body.as_ref().and_then(|b| b.note.clone());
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
    state.plugins.purge_approval_leases(id);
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
        if let Some(ch_id) = denied.channel_id {
            emit_card_state_event(&state.pool, ch_id, msg_id, "rejected").await;
        }
    }
    let _ = enqueue_approval_decision_wake(
        &state.pool,
        ApprovalWakeContext {
            approval: &denied,
            decision: "denied",
            note: note_owned.as_deref(),
            always_allow: false,
            storage_exec_outcome: None,
            dedupe_key_override: None,
            extra_payload: None,
        },
    )
    .await;
    state.wakeup.notify();
    Ok(Json(json!({ "approval": denied })))
}

// =============================================================================
// Unified Approval & External Draft Bot Wakeup Helpers (Zero Plaintext)
// =============================================================================

pub(crate) struct ApprovalWakeContext<'a> {
    pub approval: &'a ApprovalRequest,
    pub decision: &'a str,
    pub note: Option<&'a str>,
    pub always_allow: bool,
    pub storage_exec_outcome: Option<Result<&'a Value, (&'a str, &'a str)>>,
    pub dedupe_key_override: Option<String>,
    pub extra_payload: Option<serde_json::Map<String, Value>>,
}

pub(crate) struct ApprovalPromptInput<'a> {
    pub approval_id: Uuid,
    pub kind: ApprovalKind,
    pub request_payload: &'a Value,
    pub source_call_id: Option<&'a str>,
    pub decision: &'a str,
    pub note: Option<&'a str>,
    pub always_allow: bool,
    pub storage_exec_outcome: Option<Result<&'a Value, (&'a str, &'a str)>>,
}

/// Build a zero-plaintext `<system_reminder>` wake prompt for any decided approval card
/// (`BitwardenRead`, `storage_bot_write`, `plugin_tool_write`, `host_action`, etc.).
pub(crate) fn build_approval_decision_prompt(input: &ApprovalPromptInput<'_>) -> String {
    let approval_id = input.approval_id;
    let kind = input.kind;
    let request_payload = input.request_payload;
    let source_call_id = input.source_call_id;
    let decision = input.decision;
    let note = input.note;
    let always_allow = input.always_allow;
    let storage_exec_outcome = input.storage_exec_outcome;
    let approved = decision == "approved";
    let note_part = note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|n| format!(" Owner note: {n}."))
        .unwrap_or_default();
    let always_part = if always_allow {
        " (alwaysAllow: true)"
    } else {
        ""
    };

    if kind == ApprovalKind::RoutineWebhookSecret {
        let routine_id = request_payload
            .get("routineId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let routine_name = request_payload
            .get("routineName")
            .and_then(Value::as_str)
            .unwrap_or("routine");
        let reason = request_payload
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("");
        if approved {
            return format!(
                "<system_reminder>\nThe owner has APPROVED your webhook secret request (approvalId: \"{approval_id}\", routineId: \"{routine_id}\", routineName: \"{routine_name}\", reason: \"{reason}\").{note_part} Call `RequestRoutineWebhookSecret` now with `routineId: \"{routine_id}\"` and `approvalId: \"{approval_id}\"` to consume this single-use approval and obtain the webhook callback URL and bearer token so you can complete the configuration. Never echo the raw bearer token in ordinary chat replies.\n</system_reminder>"
            );
        }
        return format!(
            "<system_reminder>\nThe owner has DENIED your webhook secret request (approvalId: \"{approval_id}\", routineId: \"{routine_id}\", routineName: \"{routine_name}\").{note_part} Do not attempt to retrieve this webhook secret or re-request approval unless the user asks; acknowledge briefly and ask how the user prefers to configure it.\n</system_reminder>"
        );
    }

    if kind == ApprovalKind::BitwardenRead {
        let provider = request_payload
            .get("provider")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("bitwarden");
        let conn_id = request_payload
            .get("connectionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let item_id = request_payload
            .get("itemId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let vault_id = request_payload
            .get("vaultId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let item_title = request_payload
            .get("itemTitle")
            .and_then(Value::as_str)
            .unwrap_or("");
        let target_hostname = request_payload
            .get("targetHostname")
            .and_then(Value::as_str)
            .unwrap_or("");
        let task_scope_id = request_payload
            .get("taskScopeId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let fields: Vec<&str> = request_payload
            .get("fields")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let vault_part = if vault_id.is_empty() {
            String::new()
        } else {
            format!(", vaultId: \"{vault_id}\"")
        };
        let scope_part = if task_scope_id.is_empty() {
            String::new()
        } else {
            format!(", taskScopeId: \"{task_scope_id}\"")
        };
        if approved {
            return format!(
                "<system_reminder>\nThe owner has APPROVED your credential read request (approvalId: \"{approval_id}\", provider: \"{provider}\", item: \"{item_title}\", connectionId: \"{conn_id}\", itemId: \"{item_id}\"{vault_part}, targetHostname: \"{target_hostname}\", fields: [{}]{scope_part}).{note_part} Call `ReadCredential` now with this `approvalId`, `connectionId`, `itemId`, and requested `fields` to obtain opaque `$BOTSEAT_CREDENTIAL_*` browserReference handle(s) and continue your task on `{target_hostname}`. Do not ask the user to approve again and never expose or echo plaintext credentials.\n</system_reminder>",
                fields.join(", ")
            );
        }
        return format!(
            "<system_reminder>\nThe owner has DENIED your credential read request (approvalId: \"{approval_id}\", provider: \"{provider}\", item: \"{item_title}\", targetHostname: \"{target_hostname}\", fields: [{}]).{note_part} Do not attempt to read this credential or re-request approval unless the user asks; acknowledge briefly and continue or ask how the user prefers to proceed.\n</system_reminder>",
            fields.join(", ")
        );
    }

    let approval_type = request_payload
        .get("approvalType")
        .and_then(Value::as_str)
        .unwrap_or_default();

    if approval_type == "storage_bot_write" {
        let tool_name = request_payload
            .get("toolName")
            .and_then(Value::as_str)
            .unwrap_or("storage_write");
        let summary = request_payload
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("");
        if approved {
            return match storage_exec_outcome {
                Some(Ok(_)) => format!(
                    "<system_reminder>\nThe owner has APPROVED your cloud storage write request (approvalId: \"{approval_id}\", tool: \"{tool_name}\", summary: \"{summary}\"){always_part}, and the server has ALREADY executed the write successfully.{note_part} Do NOT re-execute the same write; report completion or continue with your remaining steps.\n</system_reminder>"
                ),
                Some(Err((code, msg))) => format!(
                    "<system_reminder>\nThe owner has APPROVED your cloud storage write request (approvalId: \"{approval_id}\", tool: \"{tool_name}\", summary: \"{summary}\"){always_part}, and the server attempted to execute it immediately, but execution failed ({code}: {msg}).{note_part} Inform the user honestly about the failure and do not silently retry destructive writes.\n</system_reminder>"
                ),
                None => format!(
                    "<system_reminder>\nThe owner has APPROVED your cloud storage write request (approvalId: \"{approval_id}\", tool: \"{tool_name}\", summary: \"{summary}\"){always_part}.{note_part} Continue your task accordingly.\n</system_reminder>"
                ),
            };
        }
        return format!(
            "<system_reminder>\nThe owner has DENIED your cloud storage write request (approvalId: \"{approval_id}\", tool: \"{tool_name}\", summary: \"{summary}\").{note_part} Do NOT retry this write; acknowledge briefly and ask how the user wants to proceed.\n</system_reminder>"
        );
    }

    if approval_type == "plugin_tool_write" {
        let tool_id = request_payload
            .get("toolId")
            .or_else(|| request_payload.get("toolName"))
            .and_then(Value::as_str)
            .unwrap_or("plugin_tool");
        let conn_id = request_payload
            .get("connectionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let call_part = source_call_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|c| format!(", callId: \"{c}\""))
            .unwrap_or_default();
        if approved {
            return format!(
                "<system_reminder>\nThe owner has APPROVED your plugin write tool request (approvalId: \"{approval_id}\", tool: \"{tool_id}\", connectionId: \"{conn_id}\"{call_part}){always_part}.{note_part} Invoke `{tool_id}` now to execute the approved write (the server will automatically consume this approval on your next call) and continue your task without asking for approval again.\n</system_reminder>"
            );
        }
        return format!(
            "<system_reminder>\nThe owner has DENIED your plugin write tool request (approvalId: \"{approval_id}\", tool: \"{tool_id}\").{note_part} Do NOT retry this write tool call; acknowledge briefly and ask how the user wants to proceed.\n</system_reminder>"
        );
    }

    if kind == ApprovalKind::HostAction
        && let Some(capability) = request_payload.get("capability").and_then(Value::as_str)
    {
        let target_summary = request_payload
            .get("targetSummary")
            .and_then(Value::as_str)
            .unwrap_or("");
        if approved {
            return format!(
                "<system_reminder>\nThe owner has APPROVED your host machine action request (approvalId: \"{approval_id}\", capability: \"{capability}\", target: \"{target_summary}\").{note_part} Proceed with the approved host action and continue your task.\n</system_reminder>"
            );
        }
        return format!(
            "<system_reminder>\nThe owner has DENIED your host machine action request (approvalId: \"{approval_id}\", capability: \"{capability}\", target: \"{target_summary}\").{note_part} Do NOT retry this host action; acknowledge briefly and ask how the user wants to proceed.\n</system_reminder>"
        );
    }

    if approved {
        format!(
            "<system_reminder>\nThe owner has APPROVED your approval request (approvalId: \"{approval_id}\", kind: \"{}\"){always_part}.{note_part} Continue your task accordingly.\n</system_reminder>",
            kind.as_str()
        )
    } else {
        format!(
            "<system_reminder>\nThe owner has DENIED your approval request (approvalId: \"{approval_id}\", kind: \"{}\").{note_part} Do not retry the denied action; acknowledge briefly and ask how the user wants to proceed.\n</system_reminder>",
            kind.as_str()
        )
    }
}

/// Resolve the target `(bot_id, channel_id)` for a decided `ApprovalRequest` and enqueue
/// a deduplicated, zero-plaintext `BotWake` job (`kind = "approval_decided"`).
pub(crate) async fn enqueue_approval_decision_wake(
    pool: &sqlx::PgPool,
    ctx: ApprovalWakeContext<'_>,
) -> Option<Uuid> {
    let mut bot_id = ctx.approval.bot_id;
    let mut channel_id = ctx.approval.channel_id.or_else(|| {
        ctx.approval
            .request_payload
            .get("originChannelId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
    });

    // Spec 023 §2.3.2: If this approval belongs to a background `bot_tasks` execution,
    // resume or fail the task directly under its existing `task_id` and `subagent_id`!
    let linked_task_id = ctx
        .approval
        .request_payload
        .get("taskId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let linked_generation = ctx
        .approval
        .request_payload
        .get("generation")
        .and_then(Value::as_i64);
    if let (Some(tid), Some(task_gen)) = (linked_task_id, linked_generation) {
        let prompt = build_approval_decision_prompt(&ApprovalPromptInput {
            approval_id: ctx.approval.id,
            kind: ctx.approval.kind,
            request_payload: &ctx.approval.request_payload,
            source_call_id: ctx.approval.source_call_id.as_deref(),
            decision: ctx.decision,
            note: ctx.note,
            always_allow: ctx.always_allow,
            storage_exec_outcome: ctx.storage_exec_outcome,
        });
        let spec023 = botseat_db::Spec023Repo::new(pool.clone());
        if ctx.decision == "approved" {
            let _ = spec023
                .resume_task_after_approval(tid, task_gen, ctx.approval.id, Some(&prompt))
                .await;
            return Some(ctx.approval.id);
        } else {
            let epoch: i32 = if let Some(bid) = bot_id {
                sqlx::query_scalar("SELECT ownership_epoch FROM bots WHERE id = $1")
                    .bind(bid)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(1)
            } else {
                1
            };
            let _ = spec023
                .transition_task_fenced(
                    tid,
                    task_gen,
                    epoch,
                    botseat_core::enums::BotTaskStatus::Failed,
                    None,
                    None,
                    None,
                    Some(ctx.decision),
                )
                .await;
            return Some(ctx.approval.id);
        }
    }

    if (bot_id.is_none() || channel_id.is_none())
        && let Some(msg_id) = ctx.approval.message_id
        && let Ok(Some(row)) =
            sqlx::query("SELECT channel_id, sender_bot_id FROM channel_messages WHERE id = $1")
                .bind(msg_id)
                .fetch_optional(pool)
                .await
    {
        if channel_id.is_none() {
            channel_id = row.try_get("channel_id").ok();
        }
        if bot_id.is_none() {
            bot_id = row
                .try_get::<Option<Uuid>, _>("sender_bot_id")
                .ok()
                .flatten();
        }
    }

    if bot_id.is_none()
        && let Some(cid) = channel_id
    {
        bot_id = sqlx::query_scalar::<_, Uuid>(
            "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
        )
        .bind(cid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    }

    // For host_action approvals created without an explicit card channel_id, look up an existing
    // owner DM channel for the bot (never creates a new channel).
    if channel_id.is_none()
        && let Some(bid) = bot_id
    {
        channel_id = sqlx::query_scalar::<_, Uuid>(
            r#"
            SELECT c.id
            FROM channels c
            INNER JOIN channel_members cm ON cm.channel_id = c.id AND cm.bot_id = $1
            WHERE c.kind = 'bot_dm'
            ORDER BY c.created_at ASC
            LIMIT 1
            "#,
        )
        .bind(bid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    }

    let (Some(bid), Some(cid)) = (bot_id, channel_id) else {
        return None;
    };

    let prompt = build_approval_decision_prompt(&ApprovalPromptInput {
        approval_id: ctx.approval.id,
        kind: ctx.approval.kind,
        request_payload: &ctx.approval.request_payload,
        source_call_id: ctx.approval.source_call_id.as_deref(),
        decision: ctx.decision,
        note: ctx.note,
        always_allow: ctx.always_allow,
        storage_exec_outcome: ctx.storage_exec_outcome,
    });

    let mut payload = json!({
        "kind": "approval_decided",
        "decision": ctx.decision,
        "approvalId": ctx.approval.id,
        "approvalKind": ctx.approval.kind.as_str(),
        "botId": bid,
        "channelId": cid,
        "messageId": ctx.approval.message_id,
        "alwaysAllow": ctx.always_allow,
        "replacePrompt": true,
        "prompt": prompt,
    });
    if let Some(extra) = ctx.extra_payload
        && let Some(obj) = payload.as_object_mut()
    {
        for (k, v) in extra {
            obj.insert(k, v);
        }
    }

    let mut wake_job = EnqueueJob::new(JobQueueName::BotWake, payload);
    wake_job.dedupe_key = Some(
        ctx.dedupe_key_override
            .unwrap_or_else(|| format!("approval-decided:{}:{}", ctx.approval.id, ctx.decision)),
    );
    match JobQueueRepo::new(pool.clone())
        .enqueue_deduped(&wake_job)
        .await
    {
        Ok(Some(enq)) => Some(enq.id),
        Ok(None) => None,
        Err(err) => {
            tracing::warn!(
                approval_id = %ctx.approval.id,
                error = %err,
                "Failed enqueueing BotWake job for approval decision"
            );
            None
        }
    }
}

pub(crate) async fn emit_card_state_event(
    pool: &sqlx::PgPool,
    channel_id: Uuid,
    message_id: Uuid,
    card_state: &str,
) {
    let _ = EventLogRepo::new(pool.clone())
        .append(&NewEvent {
            topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
            entity_id: Some(channel_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "messageId": message_id,
                "cardState": card_state,
            }),
        })
        .await;
}

async fn enqueue_external_draft_wake(
    pool: &sqlx::PgPool,
    channel_id: Uuid,
    message_id: Uuid,
    sender_bot_id: Option<Uuid>,
    metadata: &Value,
    card_state: &str,
    error_detail: Option<&str>,
) {
    let bot_id = match sender_bot_id {
        Some(bid) => Some(bid),
        None => sqlx::query_scalar::<_, Uuid>(
            "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
        )
        .bind(channel_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten(),
    };
    let Some(bid) = bot_id else {
        return;
    };

    let subject = metadata
        .get("draft")
        .and_then(|d| d.get("subject"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let recipients: Vec<&str> = metadata
        .get("draft")
        .and_then(|d| d.get("to"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let draft_desc = format!("(subject: \"{subject}\", to: [{}])", recipients.join(", "));

    let prompt = match card_state {
        "sent" => format!(
            "<system_reminder>\nThe owner approved and SENT your external email draft {draft_desc} (cardState: sent). Do NOT send this email again; confirm completion or continue your task.\n</system_reminder>"
        ),
        "dismissed" => format!(
            "<system_reminder>\nThe owner CANCELLED/DISMISSED your external email draft {draft_desc} (cardState: dismissed). Do NOT send this email; acknowledge briefly and ask how the user would like to proceed.\n</system_reminder>"
        ),
        "unknown" => format!(
            "<system_reminder>\nYour external email draft {draft_desc} settled in state `unknown` (delivery status unconfirmed after timeout/transport error). Do NOT blindly resend to avoid duplicate emails; inform the user and verify delivery before taking further action.\n</system_reminder>"
        ),
        other => {
            let err_part = error_detail
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|e| format!(" Error: {e}."))
                .unwrap_or_default();
            format!(
                "<system_reminder>\nThe owner approved your external email draft {draft_desc}, but sending ended with status `{other}`.{err_part} Do NOT silently resend; inform the user and decide next steps.\n</system_reminder>"
            )
        }
    };

    let mut wake_job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "external_draft_decided",
            "botId": bid,
            "channelId": channel_id,
            "messageId": message_id,
            "cardState": card_state,
            "replacePrompt": true,
            "prompt": prompt,
        }),
    );
    wake_job.dedupe_key = Some(format!("external-draft-decided:{message_id}:{card_state}"));
    if let Err(err) = JobQueueRepo::new(pool.clone())
        .enqueue_deduped(&wake_job)
        .await
    {
        tracing::warn!(
            message_id = %message_id,
            error = %err,
            "Failed enqueueing BotWake job for external draft decision"
        );
    }
}

#[cfg(test)]
mod wake_prompt_tests {
    use super::*;

    #[test]
    fn builds_clear_zero_plaintext_prompts_for_every_approval_type() {
        let approval_id = Uuid::nil();

        // 1. BitwardenRead approved & denied
        let bw_req = json!({
            "provider": "bitwarden",
            "connectionId": "conn-1",
            "itemId": "item-42",
            "vaultId": "vault-7",
            "itemTitle": "Unraid Root",
            "targetHostname": "10.255.0.75",
            "fields": ["username", "password"],
            "taskScopeId": "scope-1"
        });
        let bw_ok = build_approval_decision_prompt(&ApprovalPromptInput {
            approval_id,
            kind: ApprovalKind::BitwardenRead,
            request_payload: &bw_req,
            source_call_id: None,
            decision: "approved",
            note: None,
            always_allow: false,
            storage_exec_outcome: None,
        });
        assert!(bw_ok.contains("APPROVED"));
        assert!(bw_ok.contains("ReadCredential"));
        assert!(bw_ok.contains("item-42"));
        assert!(bw_ok.contains("vault-7"));
        assert!(bw_ok.contains("10.255.0.75"));

        let bw_deny = build_approval_decision_prompt(&ApprovalPromptInput {
            approval_id,
            kind: ApprovalKind::BitwardenRead,
            request_payload: &bw_req,
            source_call_id: None,
            decision: "denied",
            note: Some("use staging instead"),
            always_allow: false,
            storage_exec_outcome: None,
        });
        assert!(bw_deny.contains("DENIED"));
        assert!(bw_deny.contains("use staging instead"));

        // 2. storage_bot_write approved (already executed) & failed & denied
        let st_req = json!({
            "approvalType": "storage_bot_write",
            "toolName": "storage_write",
            "summary": "Write /team/report.md"
        });
        let ok_val = json!({"ok": true});
        let st_ok = build_approval_decision_prompt(&ApprovalPromptInput {
            approval_id,
            kind: ApprovalKind::HostAction,
            request_payload: &st_req,
            source_call_id: None,
            decision: "approved",
            note: None,
            always_allow: true,
            storage_exec_outcome: Some(Ok(&ok_val)),
        });
        assert!(st_ok.contains("ALREADY executed"));
        assert!(st_ok.contains("Do NOT re-execute"));
        assert!(st_ok.contains("alwaysAllow: true"));

        let st_err = build_approval_decision_prompt(&ApprovalPromptInput {
            approval_id,
            kind: ApprovalKind::HostAction,
            request_payload: &st_req,
            source_call_id: None,
            decision: "approved",
            note: None,
            always_allow: false,
            storage_exec_outcome: Some(Err(("storage_quota", "quota exceeded"))),
        });
        assert!(st_err.contains("execution failed"));
        assert!(st_err.contains("storage_quota"));

        // 3. plugin_tool_write approved
        let pt_req = json!({
            "approvalType": "plugin_tool_write",
            "toolId": "github:create_issue",
            "connectionId": "conn-gh"
        });
        let pt_ok = build_approval_decision_prompt(&ApprovalPromptInput {
            approval_id,
            kind: ApprovalKind::HostAction,
            request_payload: &pt_req,
            source_call_id: Some("call-123"),
            decision: "approved",
            note: None,
            always_allow: false,
            storage_exec_outcome: None,
        });
        assert!(pt_ok.contains("github:create_issue"));
        assert!(pt_ok.contains("call-123"));

        // 4. host_action approved
        let ha_req = json!({
            "capability": "screen.click",
            "targetSummary": "Click Submit button"
        });
        let ha_ok = build_approval_decision_prompt(&ApprovalPromptInput {
            approval_id,
            kind: ApprovalKind::HostAction,
            request_payload: &ha_req,
            source_call_id: None,
            decision: "approved",
            note: None,
            always_allow: false,
            storage_exec_outcome: None,
        });
        assert!(ha_ok.contains("screen.click"));
        assert!(ha_ok.contains("Click Submit button"));
    }
}

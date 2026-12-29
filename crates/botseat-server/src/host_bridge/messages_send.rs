//! Server-side macOS Messages & Contacts routing, `SendIMessage` approval-card service,
//! frozen deliverable snapshotting (SHA-256 verified), duplicate acknowledgement,
//! per-recipient / all-sends allowlists, and `HostMachineGrant` revocation enforcement (`FP-093`/`FP-094`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, ChannelKind, HostDeviceKind, JobQueueName, MessageSenderKind,
    MessageStatus, SpaceType,
};
use botseat_core::host_bridge::{
    FrozenMessageAttachment, HostMachineCapabilities, MESSAGES_SEND_FILES_TOOL,
    MESSAGES_SEND_MAX_BYTES, MessagesSend, is_deterministic_pre_send_rejection_code,
    messages_send_recipient, validate_message_send, validate_messages_send_files,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{ApprovalRequest, Bot, EnqueueJob, HostMachine, NewEvent};
use botseat_core::sha256_hex;
use botseat_db::{
    EventLogRepo, HostMachineGrantsRepo, JobQueueRepo, Spec005ChatRepo, Spec010PluginRepo,
};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::host_bridge::grants::{GrantAuthRequest, HostMachineGrantService};
use crate::host_bridge::relay::RelayForwardRequest;
use crate::host_bridge::routes::forward_to_host_machine;
use crate::state::AppState;

pub const IMESSAGE_SEND_UNKNOWN_TIMEOUT_SECS: i64 = 180;

const DISCARDED_OUTCOME: &str = "The owner cancelled this message request without sending. Treat the delivery as declined and do not attempt another channel unless explicitly instructed.";
const UNCONFIRMED_OUTCOME: &str = "Messages delivery began on the Mac, but final confirmation did not arrive. Inspect the thread using ChatItems before proposing a retry, and never resend automatically.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredIMessageSend {
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<FrozenMessageAttachment>,
    pub machine_id: Uuid,
    pub machine_label: String,
    pub recipient_label: String,
    pub allowable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<Uuid>,
}

impl StoredIMessageSend {
    fn describe(&self) -> String {
        let mut out = format!("From: {}\nTo: {}", self.machine_label, self.recipient_label);
        if let (Some(to), Some(_)) = (&self.to, &self.recipient_name) {
            out.push_str(&format!(" ({to})"));
        } else if let Some(ref cid) = self.chat_id {
            out.push_str(&format!(" ({cid})"));
        }
        out.push_str("\n\n");
        out.push_str(&self.text);
        if !self.attachments.is_empty() {
            let list = self
                .attachments
                .iter()
                .map(|a| format!("{} ({} bytes)", a.file_name, a.byte_size))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("\nAttachments: {list}"));
        }
        out
    }

    fn send_args_json(&self, attachments: Option<Vec<Value>>) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("text".to_owned(), json!(self.text));
        if let Some(ref to) = self.to {
            map.insert("to".to_owned(), json!(to));
        }
        if let Some(ref cid) = self.chat_id {
            map.insert("chatId".to_owned(), json!(cid));
        }
        if let Some(ref svc) = self.service {
            map.insert("service".to_owned(), json!(svc));
        }
        if let Some(ref rn) = self.recipient_name {
            map.insert("recipientName".to_owned(), json!(rn));
        }
        if let Some(atts) = attachments
            && !atts.is_empty()
        {
            map.insert("attachments".to_owned(), Value::Array(atts));
        }
        Value::Object(map)
    }
}

/// Select the target macOS host machine for a Messages/Contacts capability and enforce
/// `HostMachineGrant` authorization (revocation stops access immediately).
pub async fn select_and_authorize_messages_machine(
    state: &AppState,
    bot: &Bot,
    explicit_machine_id: Option<Uuid>,
    tool_name: &str,
) -> ApiResult<HostMachine> {
    if state.config.is_enterprise() || bot.space_type == SpaceType::Enterprise {
        return Err(ApiError::forbidden(
            "enterprise_messages_forbidden",
            "Personal macOS Messages and Contacts integration is disabled in enterprise spaces.",
        ));
    }
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let online_set = state.host_bridge.relay.online_machine_ids().await;
    let machines = repo.list_host_machines(&bot.owner_user_id).await?;

    let is_online = |m: &HostMachine| -> bool {
        m.enabled && (m.transport == "bridge" || online_set.contains(&m.machine_id))
    };

    let machine = if let Some(mid) = explicit_machine_id {
        machines
            .into_iter()
            .find(|m| m.machine_id == mid || m.id == mid)
            .ok_or_else(|| {
                ApiError::not_found("messages_machine_unknown", "Target host machine not found")
            })?
    } else {
        let online_desktops: Vec<HostMachine> = machines
            .into_iter()
            .filter(|m| m.device_kind == HostDeviceKind::Desktop && is_online(m))
            .collect();

        if online_desktops.is_empty() {
            return Err(ApiError::conflict(
                "messages_machine_offline",
                "No connected Mac is available for Messages or Contacts. Open BotSeat on your Mac first.",
            ));
        }

        let enabled_macs: Vec<HostMachine> = online_desktops
            .iter()
            .filter(|m| {
                let caps: HostMachineCapabilities =
                    serde_json::from_value(m.capabilities.clone()).unwrap_or_default();
                caps.messages().is_some_and(|mc| mc.supported && mc.enabled)
            })
            .cloned()
            .collect();

        match enabled_macs.len() {
            1 => enabled_macs.into_iter().next().expect("1 candidate"),
            n if n > 1 => {
                return Err(ApiError::conflict(
                    "messages_machine_ambiguous",
                    "Multiple Macs have Messages enabled; pass machineId explicitly.",
                ));
            }
            _ => {
                // Distinguish clearly between unsupported non-macOS hosts vs macOS with Messages off
                let any_supported_mac = online_desktops.iter().any(|m| {
                    let caps: HostMachineCapabilities =
                        serde_json::from_value(m.capabilities.clone()).unwrap_or_default();
                    caps.messages().is_some_and(|mc| mc.supported)
                });
                if any_supported_mac {
                    return Err(ApiError::conflict(
                        "messages_off",
                        "Messages integration is disabled on the connected Mac; turn it on in BotSeat desktop settings.",
                    ));
                }
                let any_explicit_unsupported = online_desktops.iter().any(|m| {
                    let caps: HostMachineCapabilities =
                        serde_json::from_value(m.capabilities.clone()).unwrap_or_default();
                    caps.messages().is_some_and(|mc| !mc.supported)
                });
                if any_explicit_unsupported {
                    return Err(ApiError::forbidden(
                        "messages_platform_unsupported",
                        "Messages and Contacts require a connected Mac; the connected host is not macOS.",
                    ));
                }
                // Fallback for direct manual bridge machines that haven't pushed a heartbeat yet
                if online_desktops.len() == 1 && online_desktops[0].transport == "bridge" {
                    online_desktops.into_iter().next().expect("1 bridge")
                } else {
                    return Err(ApiError::forbidden(
                        "messages_platform_unsupported",
                        "Messages and Contacts require a connected Mac with Messages enabled.",
                    ));
                }
            }
        }
    };

    if !machine.enabled {
        return Err(ApiError::forbidden(
            "machine_disabled",
            "Host machine is disabled",
        ));
    }
    if machine.transport != "bridge" && !online_set.contains(&machine.machine_id) {
        return Err(ApiError::conflict(
            "messages_machine_offline",
            format!(
                "{} is currently disconnected; launch the BotSeat desktop client on that Mac first.",
                machine.display_name
            ),
        ));
    }

    let caps: HostMachineCapabilities =
        serde_json::from_value(machine.capabilities.clone()).unwrap_or_default();
    if let Some(mc) = caps.messages()
        && !mc.supported
    {
        return Err(ApiError::forbidden(
            "messages_platform_unsupported",
            "Messages and Contacts require a connected Mac; this host is not macOS.",
        ));
    }

    // Enforce HostMachineGrant: whenever enterprise OR any grant history exists for this machine,
    // a matching active (unrevoked, non-expired) grant is mandatory so revoking stops access immediately!
    let enforce_grant =
        state.config.is_enterprise() || repo.has_any_grant_for_machine(machine.id).await?;
    let scope_id = bot.id.to_string();
    HostMachineGrantService::assert_authorized(
        &state.pool,
        state.config.is_enterprise(),
        &machine,
        &GrantAuthRequest {
            owner_user_id: &bot.owner_user_id,
            scope_type: if enforce_grant { Some("bot") } else { None },
            scope_id: if enforce_grant {
                Some(scope_id.as_str())
            } else {
                None
            },
            capability: Some(tool_name),
            require_browser_egress: false,
            require_host_shell: false,
            require_file_transfer: false,
            enforce_grant,
        },
    )
    .await?;

    Ok(machine)
}

/// Forward a Messages / Contacts capability call to `machine` via `/v1/capabilities`.
pub async fn forward_messages_capability(
    state: &AppState,
    machine: &HostMachine,
    bot_id: Uuid,
    tool: &str,
    call_id: String,
    arguments: Value,
    timeout: Duration,
) -> ApiResult<Value> {
    let payload = json!({
        "tool": tool,
        "botId": bot_id.to_string(),
        "callId": call_id,
        "machineId": machine.machine_id.to_string(),
        "arguments": arguments,
    });
    let resp = forward_to_host_machine(
        state,
        machine,
        RelayForwardRequest {
            method: "POST".to_owned(),
            path: "/v1/capabilities".to_owned(),
            headers: HashMap::from([("content-type".to_owned(), "application/json".to_owned())]),
            body: Bytes::from(serde_json::to_vec(&payload).unwrap_or_default()),
            timeout,
        },
    )
    .await?;

    if resp.status >= 400 {
        let err_val: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| json!({}));
        let code = err_val["error"]["code"]
            .as_str()
            .unwrap_or("messages_operation_failed")
            .to_owned();
        let message = err_val["error"]["message"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| String::from_utf8_lossy(&resp.body).into_owned());
        return Err(ApiError::custom(
            StatusCode::from_u16(resp.status).unwrap_or(StatusCode::BAD_GATEWAY),
            code,
            message,
            false,
        ));
    }

    serde_json::from_slice(&resp.body).map_err(|e| {
        ApiError::custom(
            StatusCode::BAD_GATEWAY,
            "messages_response_invalid",
            format!("Invalid JSON response from host machine: {e}"),
            false,
        )
    })
}

fn frozen_assets_dir(state: &AppState) -> PathBuf {
    state.config.asset_root.join("imessage-assets")
}

fn api_error_parts(err: &ApiError) -> (&str, &str) {
    match err {
        ApiError::Core(c) => (c.code(), c.message()),
        ApiError::Custom { code, message, .. } => (code.as_str(), message.as_str()),
        ApiError::RangeNotSatisfiable { .. } => ("range_not_satisfiable", "Range not satisfiable"),
    }
}

/// Snapshot raw attachment payloads to server disk keyed by SHA-256 before creating the approval card.
async fn freeze_attachments(
    state: &AppState,
    raw_files: Option<&Value>,
) -> ApiResult<Vec<FrozenMessageAttachment>> {
    let files = validate_messages_send_files(raw_files).map_err(|e| {
        if e.code() == "imessage_attachments_too_large" {
            ApiError::custom(
                StatusCode::PAYLOAD_TOO_LARGE,
                "imessage_attachments_too_large",
                e.message(),
                false,
            )
        } else {
            ApiError::bad_request(e.code(), e.message())
        }
    })?;
    if files.is_empty() {
        return Ok(Vec::new());
    }

    let dir = frozen_assets_dir(state);
    tokio::fs::create_dir_all(&dir).await.map_err(|e| {
        ApiError::unavailable(
            "imessage_asset_store_failed",
            format!("Failed to initialize frozen attachment directory: {e}"),
        )
    })?;

    let mut total_bytes: usize = 0;
    let mut frozen = Vec::with_capacity(files.len());
    for file in files {
        let bytes = B64.decode(&file.bytes_base64).map_err(|e| {
            ApiError::bad_request(
                "imessage_send_invalid",
                format!("Invalid base64 attachment data: {e}"),
            )
        })?;
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MESSAGES_SEND_MAX_BYTES {
            return Err(ApiError::custom(
                StatusCode::PAYLOAD_TOO_LARGE,
                "imessage_attachments_too_large",
                "Combined attachment payload exceeds the 25 MiB delivery ceiling.",
                false,
            ));
        }
        let digest = sha256_hex(&bytes);
        let asset_path = dir.join(&digest);
        if !asset_path.exists() {
            let tmp_path = dir.join(format!("{digest}.{}.tmp", Uuid::now_v7().simple()));
            tokio::fs::write(&tmp_path, &bytes).await.map_err(|e| {
                ApiError::unavailable(
                    "imessage_asset_store_failed",
                    format!("Failed writing frozen attachment: {e}"),
                )
            })?;
            let _ = tokio::fs::rename(&tmp_path, &asset_path).await;
        }
        frozen.push(FrozenMessageAttachment {
            asset_id: digest,
            file_name: file.file_name,
            byte_size: bytes.len() as u64,
            mime_type: None,
        });
    }
    Ok(frozen)
}

async fn resolve_owner_dm_channel(
    state: &AppState,
    bot_id: Uuid,
    source_channel_id: Option<Uuid>,
) -> ApiResult<(Uuid, bool)> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let source_kind = match source_channel_id {
        Some(cid) => chat_repo.get_channel(cid).await?.map(|c| c.kind),
        None => None,
    };
    let routed_to_dm = matches!(
        source_kind,
        Some(ChannelKind::Group | ChannelKind::ExternalDm) | None
    );
    if !routed_to_dm && let Some(cid) = source_channel_id {
        return Ok((cid, false));
    }

    let dm_id: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT c.id
        FROM channels c
        INNER JOIN channel_members cm ON cm.channel_id = c.id
        WHERE c.kind = 'bot_dm' AND c.archived_at IS NULL AND cm.bot_id = $1
        ORDER BY c.created_at ASC
        LIMIT 1
        "#,
    )
    .bind(bot_id)
    .fetch_optional(&state.pool)
    .await?;

    if let Some(id) = dm_id {
        return Ok((id, routed_to_dm));
    }
    if let Some(cid) = source_channel_id {
        return Ok((cid, false));
    }
    Err(ApiError::conflict(
        "imessage_send_unavailable",
        "No owner DM channel found for this bot",
    ))
}

fn compute_send_digest(
    machine_id: Uuid,
    send: &MessagesSend,
    attachments: &[FrozenMessageAttachment],
) -> String {
    let canonical = json!({
        "machineId": machine_id,
        "text": send.text,
        "to": send.to,
        "chatId": send.chat_id,
        "service": send.service,
        "attachments": attachments.iter().map(|a| (&a.asset_id, &a.file_name)).collect::<Vec<_>>(),
    });
    sha256_hex(canonical.to_string().as_bytes())
}

/// Core entry point for `SendIMessage` built-in tool:
/// 1. Validates payload & freezes attachments (SHA-256) before approval
/// 2. Enforces machine selection & `HostMachineGrant` authorization
/// 3. Deduplicates identical sends within the same run (`duplicate: true`)
/// 4. Routes group/external_dm approvals to owner's `bot_dm`
/// 5. Auto-sends when per-recipient or global `sendWithoutAsking` allowlist matches
pub async fn create_imessage_send(
    state: &AppState,
    bot: &Bot,
    source_channel_id: Option<Uuid>,
    source_run_id: Option<Uuid>,
    raw_args: &Value,
) -> ApiResult<Value> {
    if state.config.is_enterprise() || bot.space_type == SpaceType::Enterprise {
        return Err(ApiError::forbidden(
            "enterprise_messages_forbidden",
            "Personal macOS Messages delivery is disabled in enterprise spaces.",
        ));
    }
    let frozen_attachments = freeze_attachments(state, raw_args.get("attachments")).await?;
    let send = validate_message_send(raw_args, !frozen_attachments.is_empty())
        .map_err(|e| ApiError::bad_request("imessage_send_invalid", e.message()))?;

    // If caller passed `attachmentPaths` without worker staging them into frozen `attachments`, reject clearly
    if send.attachment_paths.is_some() && frozen_attachments.is_empty() {
        return Err(ApiError::bad_request(
            "imessage_send_invalid",
            "attachmentPaths must be snapshotted before approval; provide staged attachment bytes or invoke from an active sandbox.",
        ));
    }

    let explicit_mid = raw_args
        .get("machineId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let machine =
        select_and_authorize_messages_machine(state, bot, explicit_mid, "SendIMessage").await?;

    let (target_channel_id, in_dm) =
        resolve_owner_dm_channel(state, bot.id, source_channel_id).await?;
    let recipient = messages_send_recipient(&send);
    let send_digest = compute_send_digest(machine.machine_id, &send, &frozen_attachments);

    // Duplicate acknowledgement check within the same run (or matching sourceCallId)
    if let Some(rid) = source_run_id {
        let existing = sqlx::query(
            r#"
            SELECT id, channel_id, metadata
            FROM channel_messages
            WHERE sender_bot_id = $1
              AND metadata->>'type' = 'imessage-send'
              AND metadata->>'sendDigest' = $2
              AND metadata->>'sourceRunId' = $3
              AND COALESCE(metadata->>'cardState', 'pending') IN ('pending', 'sending', 'sent', 'unknown')
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(bot.id)
        .bind(&send_digest)
        .bind(rid.to_string())
        .fetch_optional(&state.pool)
        .await?;

        if let Some(row) = existing {
            let existing_id: Uuid = row.try_get("id")?;
            let existing_ch: Uuid = row.try_get("channel_id")?;
            let meta: Value = row.try_get("metadata")?;
            let card_state = meta
                .get("cardState")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            let delivery = if card_state == "pending" {
                "awaiting_approval"
            } else {
                card_state
            };
            let mut ack = json!({
                "message_id": existing_id,
                "messageId": existing_id,
                "channelId": existing_ch,
                "approvalId": meta.get("approvalId"),
                "machine": machine.display_name,
                "duplicate": true,
                "delivery": delivery,
            });
            if in_dm {
                ack["in_dm"] = json!(true);
            }
            if card_state == "unknown" {
                ack["warning"] = json!(UNCONFIRMED_OUTCOME);
                ack["outcomeText"] = json!(
                    meta.get("outcomeText")
                        .and_then(Value::as_str)
                        .unwrap_or(UNCONFIRMED_OUTCOME)
                );
            }
            return Ok(ack);
        }
    }

    let grants_repo = HostMachineGrantsRepo::new(state.pool.clone());
    let allowed = grants_repo
        .is_messages_send_allowed(
            machine.machine_id,
            if recipient.allowable {
                send.to.as_deref()
            } else {
                None
            },
        )
        .await?;

    let stored = StoredIMessageSend {
        text: send.text.clone(),
        to: send.to.clone(),
        chat_id: send.chat_id.clone(),
        service: send.service.clone(),
        recipient_name: send.recipient_name.clone(),
        attachments: frozen_attachments,
        machine_id: machine.machine_id,
        machine_label: machine.display_name.clone(),
        recipient_label: recipient.label.clone(),
        allowable: recipient.allowable,
        run_id: source_run_id,
    };

    let now = Utc::now();
    let msg_id = new_uuid_v7();
    let approval_id = new_uuid_v7();
    let card_state = if allowed { "sending" } else { "pending" };

    let mut metadata = json!({
        "type": "imessage-send",
        "cardType": "imessage-send",
        "ownerUserId": bot.owner_user_id,
        "botId": bot.id,
        "approvalId": approval_id,
        "cardState": card_state,
        "sendDigest": send_digest,
        "imessage": stored,
    });
    if let Some(rid) = source_run_id {
        metadata["sourceRunId"] = json!(rid.to_string());
    }
    if allowed {
        metadata["sendStartedAt"] = json!(now.to_rfc3339());
        metadata["sentUnder"] = json!(true);
    }

    let mut tx = state.pool.begin().await?;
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
    .bind(bot.id)
    .bind("Send this message?")
    .bind(MessageStatus::Completed.as_str())
    .bind(&metadata)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let _ = EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: "channel.message.created".to_owned(),
            entity_id: Some(msg_id.to_string()),
            payload: json!({
                "channelId": target_channel_id,
                "messageId": msg_id,
                "type": "imessage-send",
            }),
        },
    )
    .await;
    tx.commit().await?;

    let plugin_repo = Spec010PluginRepo::new(state.pool.clone());
    let approval = ApprovalRequest {
        id: approval_id,
        kind: ApprovalKind::ImessageSend,
        owner_user_id: bot.owner_user_id.clone(),
        bot_id: Some(bot.id),
        run_id: source_run_id,
        channel_id: Some(target_channel_id),
        message_id: Some(msg_id),
        source_call_id: Some(format!("imessage-send:{msg_id}")),
        status: if allowed {
            ApprovalStatus::Approved
        } else {
            ApprovalStatus::Pending
        },
        policy_version: Some(1),
        read_lease_digest: None,
        request_payload: json!({
            "title": format!("Review text message · {}", stored.recipient_label),
            "detail": stored.machine_label,
            "preview": stored.text,
            "recipient": stored.recipient_label,
            "machineId": stored.machine_id,
            "machineLabel": stored.machine_label,
            "messageId": msg_id,
            "channelId": target_channel_id,
            "allowable": stored.allowable,
        }),
        decision_payload: None,
        expires_at: None,
        decided_at: if allowed { Some(now) } else { None },
        consumed_at: None,
        created_at: now,
        updated_at: now,
    };
    plugin_repo.insert_approval(&approval).await?;
    state.wakeup.notify();

    if !allowed {
        let mut out = json!({
            "message_id": msg_id,
            "messageId": msg_id,
            "channelId": target_channel_id,
            "approvalId": approval_id,
            "machine": machine.display_name,
            "delivery": "awaiting_approval",
        });
        if in_dm {
            out["in_dm"] = json!(true);
        }
        return Ok(out);
    }

    // Allowed via per-recipient or global allowlist: deliver immediately without waking a second turn
    let delivered = deliver_imessage_send(state, msg_id, false).await?;
    let meta = delivered
        .get("message")
        .and_then(|m| m.get("metadata"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let final_state = meta
        .get("cardState")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut out = json!({
        "message_id": msg_id,
        "messageId": msg_id,
        "channelId": target_channel_id,
        "approvalId": approval_id,
        "machine": machine.display_name,
        "delivery": final_state,
    });
    if in_dm {
        out["in_dm"] = json!(true);
    }
    if let Some(res) = meta.get("sendResult") {
        out["result"] = res.clone();
    }
    if let Some(err) = meta.get("sendError") {
        out["error"] = err.clone();
    }
    if final_state == "unknown" {
        out["warning"] = json!(UNCONFIRMED_OUTCOME);
        out["outcomeText"] = json!(
            meta.get("outcomeText")
                .and_then(Value::as_str)
                .unwrap_or(UNCONFIRMED_OUTCOME)
        );
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutateIMessageSendRequest {
    pub action: String, // "send" | "allow" | "cancel" | "refresh"
}

/// HTTP handler: `POST /api/channel-messages/{message_id}/imessage-send`
pub async fn post_mutate_imessage_send(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
    Json(req): Json<MutateIMessageSendRequest>,
) -> ApiResult<Json<Value>> {
    let result = mutate_imessage_send_core(&state, &auth, message_id, &req.action).await?;
    Ok(Json(result))
}

/// Core state-machine mutation for an `imessage-send` approval card (shared by chat card & Activity Panel).
pub async fn mutate_imessage_send_core(
    state: &AppState,
    auth: &AuthContext,
    message_id: Uuid,
    action: &str,
) -> ApiResult<Value> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_messages_forbidden",
            "Personal macOS Messages approval actions are disabled in enterprise spaces.",
        ));
    }
    if !matches!(action, "send" | "cancel" | "allow" | "refresh") {
        return Err(ApiError::conflict(
            "imessage_send_unavailable",
            "Action must be one of send, allow, cancel, or refresh.",
        ));
    }

    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("rich-message:{message_id}"))
        .execute(&mut *tx)
        .await?;

    let row = sqlx::query(
        r#"
        SELECT m.id, m.channel_id, m.sender_bot_id, m.content, m.metadata, m.created_at, m.updated_at,
               c.archived_at
        FROM channel_messages m
        INNER JOIN channels c ON c.id = m.channel_id
        WHERE m.id = $1
        "#,
    )
    .bind(message_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        return Err(ApiError::conflict(
            "imessage_send_unavailable",
            "Approval card for this Messages delivery could not be located.",
        ));
    };
    let archived_at: Option<DateTime<Utc>> = row.try_get("archived_at")?;
    let sender_bot_id: Option<Uuid> = row.try_get("sender_bot_id")?;
    let channel_id: Uuid = row.try_get("channel_id")?;
    let mut metadata: Value = row.try_get("metadata")?;

    if sender_bot_id.is_none()
        || archived_at.is_some()
        || metadata.get("type").and_then(Value::as_str) != Some("imessage-send")
    {
        return Err(ApiError::conflict(
            "imessage_send_unavailable",
            "Approval card for this Messages delivery is no longer active.",
        ));
    }

    if let Some(card_owner) = metadata.get("ownerUserId").and_then(Value::as_str)
        && !card_owner.is_empty()
        && card_owner != auth.user_id
    {
        return Err(ApiError::forbidden(
            "imessage_send_forbidden",
            "Text approval card belongs to another user",
        ));
    }

    let current_state = metadata
        .get("cardState")
        .and_then(Value::as_str)
        .unwrap_or("pending")
        .to_owned();

    if action == "refresh" || current_state != "pending" {
        tx.commit().await?;
        if current_state == "sending"
            && let Some(started_str) = metadata.get("sendStartedAt").and_then(Value::as_str)
            && let Ok(started_at) = DateTime::parse_from_rfc3339(started_str)
            && (Utc::now() - started_at.with_timezone(&Utc)).num_seconds()
                > IMESSAGE_SEND_UNKNOWN_TIMEOUT_SECS
        {
            return settle_imessage_send(
                state,
                message_id,
                "unknown",
                UNCONFIRMED_OUTCOME,
                false,
                false,
                None,
            )
            .await;
        }
        let view = load_message_view(state, message_id).await?;
        return Ok(json!({
            "accepted": false,
            "message": view,
            "runId": null,
        }));
    }

    let stored: StoredIMessageSend = serde_json::from_value(
        metadata
            .get("imessage")
            .cloned()
            .unwrap_or_else(|| json!({})),
    )
    .map_err(|e| {
        ApiError::conflict(
            "imessage_send_unavailable",
            format!("Invalid card data: {e}"),
        )
    })?;

    if action == "allow" {
        if !stored.allowable || stored.to.is_none() {
            return Err(ApiError::conflict(
                "imessage_send_unavailable",
                "Per-recipient allowlisting applies only to single-recipient deliveries.",
            ));
        }
        let grants_repo = HostMachineGrantsRepo::new(state.pool.clone());
        let settings = grants_repo.get_messages_settings(stored.machine_id).await?;
        if !settings.is_some_and(|s| s.messages_enabled) {
            return Err(ApiError::conflict(
                "messages_off",
                "Messages integration is currently turned off on that Mac.",
            ));
        }
        grants_repo
            .allow_messages_recipient(
                stored.machine_id,
                stored.to.as_deref().unwrap_or(""),
                stored.recipient_name.as_deref(),
            )
            .await?;
    }

    let next_state = if action == "cancel" {
        "dismissed"
    } else {
        "sending"
    };
    if let Some(obj) = metadata.as_object_mut() {
        obj.remove("sendError");
        obj.insert("cardState".to_owned(), json!(next_state));
        if next_state == "sending" {
            obj.insert("sendStartedAt".to_owned(), json!(Utc::now().to_rfc3339()));
        }
        if action == "allow"
            && let Some(ref to) = stored.to
        {
            obj.insert("allowedRecipient".to_owned(), json!(to));
        }
    }

    sqlx::query("UPDATE channel_messages SET metadata = $2, updated_at = now() WHERE id = $1")
        .bind(message_id)
        .bind(&metadata)
        .execute(&mut *tx)
        .await?;

    let _ = EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: "channel.message.updated".to_owned(),
            entity_id: Some(message_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "messageId": message_id,
            }),
        },
    )
    .await;
    tx.commit().await?;
    state.wakeup.notify();

    if next_state == "dismissed" {
        return settle_imessage_send(
            state,
            message_id,
            "dismissed",
            DISCARDED_OUTCOME,
            true,
            false,
            None,
        )
        .await;
    }

    deliver_imessage_send(state, message_id, true).await
}

async fn deliver_imessage_send(state: &AppState, message_id: Uuid, wake: bool) -> ApiResult<Value> {
    let row = sqlx::query("SELECT sender_bot_id, metadata FROM channel_messages WHERE id = $1")
        .bind(message_id)
        .fetch_one(&state.pool)
        .await?;
    let bot_id: Uuid = row
        .try_get::<Option<Uuid>, _>("sender_bot_id")?
        .ok_or_else(|| ApiError::conflict("imessage_send_unavailable", "Missing sender bot"))?;
    let metadata: Value = row.try_get("metadata")?;
    let stored: StoredIMessageSend = serde_json::from_value(
        metadata
            .get("imessage")
            .cloned()
            .unwrap_or_else(|| json!({})),
    )
    .map_err(|e| ApiError::conflict("imessage_send_unavailable", e.to_string()))?;

    let grants_repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine_opt = grants_repo
        .get_host_machine_by_machine_id(stored.machine_id)
        .await?;
    let Some(machine) = machine_opt else {
        return reopen_imessage_send(
            state,
            message_id,
            &format!(
                "{} is no longer connected. Reconnect that Mac and retry approval.",
                stored.machine_label
            ),
        )
        .await;
    };

    let online_set = state.host_bridge.relay.online_machine_ids().await;
    if !machine.enabled
        || (machine.transport != "bridge" && !online_set.contains(&machine.machine_id))
    {
        return reopen_imessage_send(
            state,
            message_id,
            &format!(
                "{} is currently disconnected. Start BotSeat on that Mac and retry approval.",
                stored.machine_label
            ),
        )
        .await;
    }

    // Re-check HostMachineGrant immediately before sending (revocation stops delivery!)
    let bot_owner = metadata
        .get("ownerUserId")
        .and_then(Value::as_str)
        .unwrap_or(&machine.owner_user_id);
    let enforce_grant =
        state.config.is_enterprise() || grants_repo.has_any_grant_for_machine(machine.id).await?;
    let scope_id = bot_id.to_string();
    if let Err(err) = HostMachineGrantService::assert_authorized(
        &state.pool,
        state.config.is_enterprise(),
        &machine,
        &GrantAuthRequest {
            owner_user_id: bot_owner,
            scope_type: if enforce_grant { Some("bot") } else { None },
            scope_id: if enforce_grant {
                Some(scope_id.as_str())
            } else {
                None
            },
            capability: Some("SendIMessage"),
            require_browser_egress: false,
            require_host_shell: false,
            require_file_transfer: false,
            enforce_grant,
        },
    )
    .await
    {
        let (_, msg) = api_error_parts(&err);
        return settle_imessage_send(
            state,
            message_id,
            "failed",
            &format!("Nothing was sent: {msg}"),
            wake,
            !wake,
            Some(json!({ "sendError": msg.chars().take(500).collect::<String>() })),
        )
        .await;
    }

    // Read & verify SHA-256 of frozen attachments before forwarding to Mac
    let mut wire_attachments = Vec::with_capacity(stored.attachments.len());
    let mut total_bytes: usize = 0;
    let assets_dir = frozen_assets_dir(state);
    for att in &stored.attachments {
        let path = assets_dir.join(&att.asset_id);
        let bytes = match tokio::fs::read(&path).await {
            Ok(b) => b,
            Err(_) => {
                return settle_imessage_send(
                    state,
                    message_id,
                    "failed",
                    "Delivery aborted prior to sending: frozen attachment snapshot is missing.",
                    wake,
                    !wake,
                    Some(json!({ "sendError": "Frozen attachment snapshot could not be loaded" })),
                )
                .await;
            }
        };
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MESSAGES_SEND_MAX_BYTES || sha256_hex(&bytes) != att.asset_id {
            return settle_imessage_send(
                state,
                message_id,
                "failed",
                "Delivery aborted prior to sending: frozen attachment SHA-256 verification failed.",
                wake,
                !wake,
                Some(json!({ "sendError": "Frozen attachment digest mismatch" })),
            )
            .await;
        }
        wire_attachments.push(json!({
            "fileName": att.file_name,
            "bytesBase64": B64.encode(&bytes),
        }));
    }

    let wire_tool = if wire_attachments.is_empty() {
        "SendIMessage"
    } else {
        MESSAGES_SEND_FILES_TOOL
    };
    let send_args = stored.send_args_json(if wire_attachments.is_empty() {
        None
    } else {
        Some(wire_attachments)
    });

    match forward_messages_capability(
        state,
        &machine,
        bot_id,
        wire_tool,
        format!("imessage-send:{message_id}"),
        send_args,
        Duration::from_secs(90),
    )
    .await
    {
        Ok(result) => {
            let how = if metadata.get("sentUnder").and_then(Value::as_bool) == Some(true) {
                "Delivered automatically under the Mac's standing allowlist rules.".to_owned()
            } else if let Some(ar) = metadata.get("allowedRecipient").and_then(Value::as_str) {
                format!("Approved by the owner and added {ar} to the Mac allowlist.")
            } else {
                "Approved and dispatched by the owner.".to_owned()
            };
            let seen = if result.get("verified").and_then(Value::as_bool) == Some(true) {
                "Observed in the local Messages log."
            } else {
                "Not yet observed in the local Messages log; avoid retrying automatically."
            };
            let outcome = format!("{how} {seen}\n{result}");
            settle_imessage_send(
                state,
                message_id,
                "sent",
                &outcome,
                wake,
                !wake,
                Some(json!({ "sendResult": result })),
            )
            .await
        }
        Err(err) => {
            let (code, reason_str) = api_error_parts(&err);
            match classify_imessage_send_error(
                code,
                reason_str,
                &stored.machine_label,
                !stored.attachments.is_empty(),
            ) {
                IMessageSendErrorDisposition::Reopen(msg) => {
                    reopen_imessage_send(state, message_id, &msg).await
                }
                IMessageSendErrorDisposition::Failed(detail) => {
                    let bounded_err: String = detail.chars().take(500).collect();
                    settle_imessage_send(
                        state,
                        message_id,
                        "failed",
                        &format!(
                            "Delivery failed before sending: {} rejected the request ({detail}).",
                            stored.machine_label
                        ),
                        wake,
                        !wake,
                        Some(json!({ "sendError": bounded_err })),
                    )
                    .await
                }
                IMessageSendErrorDisposition::Unknown => {
                    settle_imessage_send(
                        state,
                        message_id,
                        "unknown",
                        UNCONFIRMED_OUTCOME,
                        wake,
                        !wake,
                        None,
                    )
                    .await
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IMessageSendErrorDisposition {
    Reopen(String),
    Failed(String),
    Unknown,
}

/// Fail-safe error disposition for `deliver_imessage_send` (`M1`):
/// - `messages_off` / `automation_denied`: reopen approval card to `pending` so user can fix and retry.
/// - Explicit deterministic pre-send rejections (synced with `botseat-core`): settle as `failed`.
/// - EVERYTHING ELSE (relay timeout/cancel, invalid response, in-flight/uncertain receipt,
///   native command timeout, disconnect, unknown 5xx): settle as `unknown` (`UNCONFIRMED_OUTCOME`)
///   so neither the UI nor the bot ever retries a possibly-delivered message.
pub(crate) fn classify_imessage_send_error(
    code: &str,
    reason: &str,
    machine_label: &str,
    has_attachments: bool,
) -> IMessageSendErrorDisposition {
    if code == "messages_off" {
        return IMessageSendErrorDisposition::Reopen(format!(
            "Messages integration is disabled on {machine_label}. Enable it under BotSeat Settings -> Computer -> Messages on that Mac, then retry."
        ));
    }
    if code == "automation_denied" {
        return IMessageSendErrorDisposition::Reopen(format!(
            "{machine_label} requires macOS Automation permission for Messages. Grant it in BotSeat Settings -> Computer -> Messages on that Mac, then retry."
        ));
    }
    if is_deterministic_pre_send_rejection_code(code) {
        let detail = if has_attachments && code == "capability_unsupported" {
            format!(
                "Upgrade the BotSeat desktop client on {machine_label} to support attachment delivery."
            )
        } else {
            reason.to_owned()
        };
        return IMessageSendErrorDisposition::Failed(detail);
    }
    IMessageSendErrorDisposition::Unknown
}

async fn reopen_imessage_send(
    state: &AppState,
    message_id: Uuid,
    reason: &str,
) -> ApiResult<Value> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("rich-message:{message_id}"))
        .execute(&mut *tx)
        .await?;

    let row = sqlx::query("SELECT channel_id, metadata FROM channel_messages WHERE id = $1")
        .bind(message_id)
        .fetch_one(&mut *tx)
        .await?;
    let channel_id: Uuid = row.try_get("channel_id")?;
    let mut metadata: Value = row.try_get("metadata")?;

    let bounded_reason: String = reason.chars().take(500).collect();
    if let Some(obj) = metadata.as_object_mut() {
        obj.remove("sendStartedAt");
        obj.remove("sentUnder");
        obj.insert("cardState".to_owned(), json!("pending"));
        obj.insert("sendError".to_owned(), json!(bounded_reason));
    }

    sqlx::query("UPDATE channel_messages SET metadata = $2, updated_at = now() WHERE id = $1")
        .bind(message_id)
        .bind(&metadata)
        .execute(&mut *tx)
        .await?;

    if let Some(aid) = metadata
        .get("approvalId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
    {
        let _ = sqlx::query(
            "UPDATE approval_requests SET status = 'pending', decided_at = NULL, updated_at = now() WHERE id = $1",
        )
        .bind(aid)
        .execute(&mut *tx)
        .await;
    }

    let _ = EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: "channel.message.updated".to_owned(),
            entity_id: Some(message_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "messageId": message_id,
            }),
        },
    )
    .await;
    tx.commit().await?;
    state.wakeup.notify();

    let view = load_message_view(state, message_id).await?;
    Ok(json!({
        "accepted": false,
        "message": view,
        "runId": null,
    }))
}

async fn settle_imessage_send(
    state: &AppState,
    message_id: Uuid,
    card_state: &str,
    outcome: &str,
    wake: bool,
    echoed: bool,
    extra: Option<Value>,
) -> ApiResult<Value> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("rich-message:{message_id}"))
        .execute(&mut *tx)
        .await?;

    let row = sqlx::query(
        "SELECT channel_id, sender_bot_id, metadata FROM channel_messages WHERE id = $1",
    )
    .bind(message_id)
    .fetch_one(&mut *tx)
    .await?;
    let channel_id: Uuid = row.try_get("channel_id")?;
    let sender_bot_id: Option<Uuid> = row.try_get("sender_bot_id")?;
    let mut metadata: Value = row.try_get("metadata")?;

    if metadata.get("outcomeId").is_some() {
        tx.commit().await?;
        let view = load_message_view(state, message_id).await?;
        return Ok(json!({
            "accepted": false,
            "message": view,
            "runId": null,
        }));
    }

    let stored: StoredIMessageSend = serde_json::from_value(
        metadata
            .get("imessage")
            .cloned()
            .unwrap_or_else(|| json!({})),
    )
    .unwrap_or(StoredIMessageSend {
        text: String::new(),
        to: None,
        chat_id: None,
        service: None,
        recipient_name: None,
        attachments: Vec::new(),
        machine_id: Uuid::nil(),
        machine_label: String::new(),
        recipient_label: String::new(),
        allowable: false,
        run_id: None,
    });

    let outcome_id = sha256_hex(format!("{message_id}:{card_state}").as_bytes());
    let outcome_text: String = format!("{outcome}\n\n{}", stored.describe())
        .chars()
        .take(10_000)
        .collect();

    if let Some(obj) = metadata.as_object_mut() {
        if let Some(Value::Object(ext)) = extra {
            for (k, v) in ext {
                obj.insert(k, v);
            }
        }
        obj.insert("cardState".to_owned(), json!(card_state));
        obj.insert("outcomeId".to_owned(), json!(outcome_id));
        obj.insert("outcomeText".to_owned(), json!(outcome_text));
        obj.insert("outcomeEchoed".to_owned(), json!(echoed));
    }

    sqlx::query("UPDATE channel_messages SET metadata = $2, updated_at = now() WHERE id = $1")
        .bind(message_id)
        .bind(&metadata)
        .execute(&mut *tx)
        .await?;

    if let Some(aid) = metadata
        .get("approvalId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
    {
        let approval_status = match card_state {
            "sent" => ApprovalStatus::Consumed.as_str(),
            "dismissed" => ApprovalStatus::Denied.as_str(),
            _ => ApprovalStatus::Approved.as_str(),
        };
        let _ = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = $2,
                decision_payload = $3,
                decided_at = COALESCE(decided_at, now()),
                consumed_at = CASE WHEN $2 = 'consumed' THEN now() ELSE consumed_at END,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(aid)
        .bind(approval_status)
        .bind(json!({ "cardState": card_state, "outcomeId": outcome_id }))
        .execute(&mut *tx)
        .await;
    }

    let _ = EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: "channel.message.updated".to_owned(),
            entity_id: Some(message_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "messageId": message_id,
                "cardState": card_state,
            }),
        },
    )
    .await;
    tx.commit().await?;
    state.wakeup.notify();

    let mut run_id: Option<Uuid> = None;
    if wake && let Some(bid) = sender_bot_id {
        let recipient_part = metadata
            .get("recipientDisplay")
            .or_else(|| metadata.get("recipient"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|r| format!(" (recipient: {r})"))
            .unwrap_or_default();
        let prompt = match card_state {
            "sent" => format!(
                "<system_reminder>\nThe owner approved and sent your iMessage card{recipient_part} (cardState: sent). Do NOT send this message again; confirm completion or continue your task.\n</system_reminder>"
            ),
            "dismissed" => format!(
                "<system_reminder>\nThe owner cancelled/dismissed your iMessage card{recipient_part} (cardState: dismissed). Do NOT resend this message; acknowledge briefly and ask how the user would like to proceed.\n</system_reminder>"
            ),
            "unknown" => format!(
                "<system_reminder>\nYour iMessage send card{recipient_part} settled in state `unknown` (delivery status unconfirmed). Do NOT blindly resend to avoid duplicate messages; inform the user and verify if needed.\n</system_reminder>"
            ),
            other => format!(
                "<system_reminder>\nYour iMessage send card{recipient_part} settled with status `{other}`. Do NOT automatically resend; inform the user of the outcome and continue accordingly.\n</system_reminder>"
            ),
        };
        let queue = JobQueueRepo::new(state.pool.clone());
        let mut job = EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "imessage_send_settled",
                "botId": bid,
                "channelId": channel_id,
                "messageId": message_id,
                "cardState": card_state,
                "replacePrompt": true,
                "prompt": prompt,
            }),
        );
        job.dedupe_key = Some(format!("imessage-send:{message_id}:outcome"));
        if let Ok(Some(enq)) = queue.enqueue_deduped(&job).await {
            run_id = Some(enq.id);
            state.wakeup.notify();
        }
    }

    let view = load_message_view(state, message_id).await?;
    Ok(json!({
        "accepted": true,
        "message": view,
        "runId": run_id,
    }))
}

async fn load_message_view(state: &AppState, message_id: Uuid) -> ApiResult<Value> {
    let row = sqlx::query(
        r#"
        SELECT id, channel_id, sender_kind, sender_bot_id, content, message_status, metadata, created_at, updated_at
        FROM channel_messages
        WHERE id = $1
        "#,
    )
    .bind(message_id)
    .fetch_one(&state.pool)
    .await?;

    Ok(json!({
        "id": row.try_get::<Uuid, _>("id")?,
        "channelId": row.try_get::<Uuid, _>("channel_id")?,
        "senderKind": row.try_get::<String, _>("sender_kind")?,
        "senderBotId": row.try_get::<Option<Uuid>, _>("sender_bot_id")?,
        "content": row.try_get::<String, _>("content")?,
        "messageStatus": row.try_get::<String, _>("message_status")?,
        "metadata": row.try_get::<Value, _>("metadata")?,
        "createdAt": row.try_get::<DateTime<Utc>, _>("created_at")?,
        "updatedAt": row.try_get::<DateTime<Utc>, _>("updated_at")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_core::host_bridge::PREFLIGHT_DETERMINISTIC_FAILURE_CODES;

    #[test]
    fn classify_imessage_send_error_defaults_ambiguous_errors_to_unknown() {
        for ambiguous in [
            "machine_request_timeout",
            "machine_request_cancelled",
            "messages_response_invalid",
            "action_receipt_in_flight",
            "action_receipt_uncertain",
            "send_uncertain",
            "native_command_timeout",
            "machine_disconnected",
            "internal_error",
            "unknown_5xx_code",
        ] {
            assert_eq!(
                classify_imessage_send_error(ambiguous, "transport glitch", "Studio Mac", false),
                IMessageSendErrorDisposition::Unknown,
                "ambiguous error '{ambiguous}' must settle as unknown to prevent double-send"
            );
        }

        for deterministic in PREFLIGHT_DETERMINISTIC_FAILURE_CODES {
            assert!(
                matches!(
                    classify_imessage_send_error(deterministic, "rejected", "Studio Mac", false),
                    IMessageSendErrorDisposition::Failed(_)
                ),
                "deterministic pre-send rejection '{deterministic}' must settle as failed"
            );
        }

        assert!(matches!(
            classify_imessage_send_error("messages_off", "off", "Studio Mac", false),
            IMessageSendErrorDisposition::Reopen(_)
        ));
        assert!(matches!(
            classify_imessage_send_error("automation_denied", "-1743", "Studio Mac", false),
            IMessageSendErrorDisposition::Reopen(_)
        ));
    }
}

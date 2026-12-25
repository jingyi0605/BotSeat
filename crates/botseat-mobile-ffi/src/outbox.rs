//! Durable offline outbox with UUIDv7 `clientId` delivery nonces and server delivery
//! reconciliation (`POST /api/v0/channels/{id}/messages` + `GET .../message-deliveries/{clientId}`).

use std::time::Duration;

use botseat_core::ids::new_id_string;
use chrono::Utc;
use reqwest::Method;
use serde_json::{Value, json};

use crate::error::MobileError;
use crate::http_client::MobileHttpClient;
use crate::space_guard::EnterpriseFailClosedGuard;
use crate::storage::StorageManager;
use crate::types::{MobileSpaceSession, OutboxMessageEntry, OutboxStatus, SendMessageRequest};

const SEND_TIMEOUT: Duration = Duration::from_secs(20);
const RECONCILE_TIMEOUT: Duration = Duration::from_secs(15);

/// Persist an optimistic outbox entry (`status = Pending`) using a UUIDv7 `clientId`.
pub fn enqueue_optimistic(
    storage: &StorageManager,
    partition_key: &str,
    req: &SendMessageRequest,
) -> Result<OutboxMessageEntry, MobileError> {
    if req.channel_id.trim().is_empty() {
        return Err(MobileError::validation(
            "invalid_channel_id",
            "目标会话 ID 不能为空。",
            "Channel ID must not be empty",
        ));
    }
    if req.content.trim().is_empty() && req.attachment_refs.is_empty() {
        return Err(MobileError::validation(
            "empty_message",
            "消息内容和附件不能同时为空。",
            "Message content and attachments cannot both be empty",
        ));
    }

    let now = Utc::now().timestamp_millis();
    let client_id = req
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(new_id_string);

    let entry = OutboxMessageEntry {
        client_id,
        space_id: partition_key.to_owned(),
        channel_id: req.channel_id.trim().to_owned(),
        content: req.content.clone(),
        attachment_refs: req.attachment_refs.clone(),
        reply_to_message_id: req.reply_to_message_id.clone(),
        status: OutboxStatus::Pending,
        delivery_unconfirmed: false,
        uploaded_file_ids_json: None,
        draft_key: None,
        failure_reason: None,
        server_message_id: None,
        server_sequence: None,
        created_at_ms: now,
        updated_at_ms: now,
    };

    let part = storage.open_partition(partition_key)?;
    part.upsert_outbox_item(&entry)?;
    Ok(entry)
}

/// Check `GET /api/v0/channels/{id}/message-deliveries/{clientId}` before retrying an ambiguous
/// or migrated `delivery_unconfirmed` send, preventing duplicate delivery.
pub async fn check_delivery_status(
    http: &MobileHttpClient,
    session: &MobileSpaceSession,
    token: Option<&str>,
    channel_id: &str,
    client_id: &str,
) -> Result<Option<(Option<String>, Option<i64>)>, MobileError> {
    let path = format!("/api/v0/channels/{channel_id}/message-deliveries/{client_id}");
    let (_status, val) = http
        .request_json(session, token, Method::GET, &path, None, RECONCILE_TIMEOUT)
        .await?;

    let delivered = val
        .get("delivered")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !delivered {
        return Ok(None);
    }
    let msg_id = val
        .get("messageId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let seq = val.get("sequence").and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    });
    Ok(Some((msg_id, seq)))
}

/// Send or reconcile a single outbox entry by `client_id`.
///
/// Guarantees:
/// - If `delivery_unconfirmed == true`, reconciles via `GET .../message-deliveries/{clientId}` first.
/// - Commits `delivery_unconfirmed = true` BEFORE the HTTP POST so any crash mid-request triggers
///   reconciliation instead of blind duplicate sending.
/// - On `401`, stops immediately without losing the outbox item and propagates `AuthRequired`.
pub async fn flush_outbox_item(
    http: &MobileHttpClient,
    storage: &StorageManager,
    session: &MobileSpaceSession,
    client_id: &str,
) -> Result<OutboxMessageEntry, MobileError> {
    EnterpriseFailClosedGuard::from_session(session).ensure_dispatch_allowed()?;

    let part = storage.open_partition(&session.space_partition_key)?;
    let mut entry = part.get_outbox_item(client_id)?.ok_or_else(|| {
        MobileError::validation(
            "outbox_item_not_found",
            "发件箱中未找到该消息。",
            format!("Outbox item '{client_id}' not found"),
        )
    })?;

    if entry.status == OutboxStatus::Reconciled {
        return Ok(entry);
    }

    let token = storage.load_session_token(&session.space_partition_key)?;

    // 1. Reconcile first if delivery status is ambiguous (migrated iOS item or prior network drop)
    if entry.delivery_unconfirmed {
        match check_delivery_status(
            http,
            session,
            token.as_deref(),
            &entry.channel_id,
            &entry.client_id,
        )
        .await
        {
            Ok(Some((msg_id, seq))) => {
                entry.status = OutboxStatus::Reconciled;
                entry.delivery_unconfirmed = false;
                entry.failure_reason = None;
                entry.server_message_id = msg_id;
                entry.server_sequence = seq;
                entry.updated_at_ms = Utc::now().timestamp_millis();
                part.upsert_outbox_item(&entry)?;
                return Ok(entry);
            }
            Ok(None) => {
                // Server confirmed not delivered yet -> safe to POST below
            }
            Err(err) if err.http_status == Some(401) => {
                return Err(err);
            }
            Err(err) => {
                entry.status = OutboxStatus::FailedRetryable;
                entry.failure_reason = Some(err.code.clone());
                entry.updated_at_ms = Utc::now().timestamp_millis();
                part.upsert_outbox_item(&entry)?;
                return Err(err);
            }
        }
    }

    // 2. Mark Sending + delivery_unconfirmed BEFORE network transmission
    entry.status = OutboxStatus::Sending;
    entry.delivery_unconfirmed = true;
    entry.updated_at_ms = Utc::now().timestamp_millis();
    part.upsert_outbox_item(&entry)?;

    let mut payload = json!({
        "content": entry.content,
        "clientId": entry.client_id,
    });
    if let Some(root_id) = entry.reply_to_message_id.as_deref() {
        payload["rootMessageId"] = json!(root_id);
    }
    if !entry.attachment_refs.is_empty() {
        let atts: Vec<Value> = entry
            .attachment_refs
            .iter()
            .filter_map(|a| {
                a.sha256.as_deref().map(|sha| {
                    json!({
                        "sha256": sha,
                        "fileName": a.file_name,
                        "mimeType": a.mime_type,
                        "size": a.byte_size,
                    })
                })
            })
            .collect();
        if !atts.is_empty() {
            payload["metadata"] = json!({ "attachments": atts });
        }
    }

    let path = format!("/api/v0/channels/{}/messages", entry.channel_id);
    match http
        .request_json(
            session,
            token.as_deref(),
            Method::POST,
            &path,
            Some(&payload),
            SEND_TIMEOUT,
        )
        .await
    {
        Ok((_status, val)) => {
            let msg_id = val
                .get("messageId")
                .or_else(|| val.get("id"))
                .or_else(|| val.get("message").and_then(|m| m.get("id")))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let seq = val
                .get("sequence")
                .or_else(|| val.get("message").and_then(|m| m.get("sequence")))
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                });

            entry.status = OutboxStatus::Reconciled;
            entry.delivery_unconfirmed = false;
            entry.failure_reason = None;
            entry.server_message_id = msg_id;
            entry.server_sequence = seq;
            entry.updated_at_ms = Utc::now().timestamp_millis();
            part.upsert_outbox_item(&entry)?;
            Ok(entry)
        }
        Err(err) if err.http_status == Some(401) => {
            // Preserve as Pending so re-auth can resume cleanly without data loss
            entry.status = OutboxStatus::Pending;
            entry.failure_reason = Some(err.code.clone());
            entry.updated_at_ms = Utc::now().timestamp_millis();
            part.upsert_outbox_item(&entry)?;
            Err(err)
        }
        Err(err) => {
            if err.retryable {
                entry.status = OutboxStatus::FailedRetryable;
                // Keep delivery_unconfirmed = true so next retry checks message-deliveries first
            } else {
                entry.status = OutboxStatus::FailedTerminal;
                entry.delivery_unconfirmed = false;
            }
            entry.failure_reason = Some(err.code.clone());
            entry.updated_at_ms = Utc::now().timestamp_millis();
            part.upsert_outbox_item(&entry)?;
            Err(err)
        }
    }
}

/// Flush all pending / retryable outbox items for the active space partition in FIFO order.
/// Stops immediately on `401` (`AuthRequired`) without touching remaining items.
pub async fn flush_pending_outbox(
    http: &MobileHttpClient,
    storage: &StorageManager,
    session: &MobileSpaceSession,
) -> Result<Vec<OutboxMessageEntry>, MobileError> {
    let part = storage.open_partition(&session.space_partition_key)?;
    let items = part.list_outbox_items(None)?;
    let mut updated = Vec::new();
    for item in items {
        if !matches!(
            item.status,
            OutboxStatus::Pending | OutboxStatus::FailedRetryable | OutboxStatus::Sending
        ) {
            continue;
        }
        match flush_outbox_item(http, storage, session, &item.client_id).await {
            Ok(entry) => updated.push(entry),
            Err(err) if err.http_status == Some(401) => return Err(err),
            Err(_) => {
                if let Ok(Some(latest)) = part.get_outbox_item(&item.client_id) {
                    updated.push(latest);
                }
            }
        }
    }
    Ok(updated)
}

/// Reconcile an outbox item when a matching `clientId` arrives via SSE or Long-Poll event stream.
pub fn reconcile_outbox_from_event(
    storage: &StorageManager,
    partition_key: &str,
    client_id: &str,
    server_message_id: Option<String>,
    server_sequence: Option<i64>,
) -> Result<Option<OutboxMessageEntry>, MobileError> {
    let part = storage.open_partition(partition_key)?;
    let Some(mut entry) = part.get_outbox_item(client_id)? else {
        return Ok(None);
    };
    entry.status = OutboxStatus::Reconciled;
    entry.delivery_unconfirmed = false;
    entry.failure_reason = None;
    if server_message_id.is_some() {
        entry.server_message_id = server_message_id;
    }
    if server_sequence.is_some() {
        entry.server_sequence = server_sequence;
    }
    entry.updated_at_ms = Utc::now().timestamp_millis();
    part.upsert_outbox_item(&entry)?;
    Ok(Some(entry))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use axum::{Json, Router};

    use super::*;
    use crate::types::{EnterpriseConnectionState, MobileSpaceKind, SpaceModelPolicy};

    struct MockOutboxState {
        post_calls: AtomicUsize,
        delivery_calls: AtomicUsize,
        already_delivered: bool,
    }

    async fn mock_post_message(
        State(st): State<Arc<MockOutboxState>>,
        Path(_ch): Path<String>,
        Json(body): Json<Value>,
    ) -> (StatusCode, Json<Value>) {
        st.post_calls.fetch_add(1, Ordering::SeqCst);
        let cid = body["clientId"].as_str().unwrap_or("");
        (
            StatusCode::ACCEPTED,
            Json(json!({
                "messageId": format!("msg-for-{cid}"),
                "sequence": 42,
            })),
        )
    }

    async fn mock_get_delivery(
        State(st): State<Arc<MockOutboxState>>,
        Path((_ch, cid)): Path<(String, String)>,
    ) -> Json<Value> {
        st.delivery_calls.fetch_add(1, Ordering::SeqCst);
        if st.already_delivered {
            Json(json!({
                "delivered": true,
                "clientId": cid,
                "messageId": "msg-existing-99",
                "sequence": 99,
            }))
        } else {
            Json(json!({
                "delivered": false,
                "clientId": cid,
            }))
        }
    }

    #[tokio::test]
    async fn offline_send_then_online_flush_and_unconfirmed_reconcile_without_duplicate() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = StorageManager::new(tmp.path(), &[0x77u8; 32]).unwrap();
        let http = MobileHttpClient::new("ios", "1.0.0").unwrap();

        let state = Arc::new(MockOutboxState {
            post_calls: AtomicUsize::new(0),
            delivery_calls: AtomicUsize::new(0),
            already_delivered: true,
        });
        let app = Router::new()
            .route("/api/v0/channels/{id}/messages", post(mock_post_message))
            .route(
                "/api/v0/channels/{id}/message-deliveries/{cid}",
                get(mock_get_delivery),
            )
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let pk = "c".repeat(64);
        let session = MobileSpaceSession {
            space_partition_key: pk.clone(),
            server_url: format!("http://{addr}"),
            space_kind: MobileSpaceKind::Personal,
            user_id: "u1".to_owned(),
            username: Some("u1".to_owned()),
            display_name: None,
            enterprise_id: None,
            enterprise_name: None,
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy: SpaceModelPolicy::personal(),
            has_token: true,
        };
        storage.save_session(&session, Some("tok"), true).unwrap();

        // 1. Normal optimistic enqueue + flush -> posts once and reconciles
        let entry = enqueue_optimistic(
            &storage,
            &pk,
            &SendMessageRequest {
                channel_id: "ch-1".to_owned(),
                content: "hello offline".to_owned(),
                attachment_refs: vec![],
                reply_to_message_id: None,
                client_id: None,
            },
        )
        .unwrap();
        assert_eq!(entry.status, OutboxStatus::Pending);
        let flushed = flush_outbox_item(&http, &storage, &session, &entry.client_id)
            .await
            .unwrap();
        assert_eq!(flushed.status, OutboxStatus::Reconciled);
        assert_eq!(flushed.server_sequence, Some(42));
        assert_eq!(state.post_calls.load(Ordering::SeqCst), 1);

        // 2. Migrated / ambiguous item with delivery_unconfirmed=true -> reconciles via GET without re-POST!
        let part = storage.open_partition(&pk).unwrap();
        let mut ambiguous = enqueue_optimistic(
            &storage,
            &pk,
            &SendMessageRequest {
                channel_id: "ch-1".to_owned(),
                content: "already delivered before crash".to_owned(),
                attachment_refs: vec![],
                reply_to_message_id: None,
                client_id: Some("cid-ambiguous-1".to_owned()),
            },
        )
        .unwrap();
        ambiguous.delivery_unconfirmed = true;
        part.upsert_outbox_item(&ambiguous).unwrap();

        let reconciled = flush_outbox_item(&http, &storage, &session, "cid-ambiguous-1")
            .await
            .unwrap();
        assert_eq!(reconciled.status, OutboxStatus::Reconciled);
        assert_eq!(
            reconciled.server_message_id.as_deref(),
            Some("msg-existing-99")
        );
        assert_eq!(state.delivery_calls.load(Ordering::SeqCst), 1);
        // Crucial: POST count did NOT increase!
        assert_eq!(state.post_calls.load(Ordering::SeqCst), 1);
    }
}

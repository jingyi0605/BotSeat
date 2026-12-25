//! Private per-account WhatsApp inbound event loopback HMAC webhook receiver and durable outbox
//! (`Spec 010.5`, matching `OutcomeGo/packages/plugins/whatsapp/connector/inbound-events.ts`).
//!
//! - Binds strictly to `127.0.0.1:0` with a random 32-byte per-process HMAC secret
//! - Verifies `X-Wacli-Signature: sha256=<64hex>` in constant time (512 KiB body cap)
//! - Filters out history sync/non-message events, `FromMe != false`, edits, revokes, reactions, poll votes
//! - Computes stable event ID `SHA-256(JSON.stringify([Chat, ID]))`
//! - Persists atomically to `<store>/inbound-events.json` (`0600`, monotonic `lastSeq`, max 5,000, 24h TTL)
//! - Supports cancellable long-poll (`waitMs` up to 20s) woken immediately via `tokio::sync::Notify`

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use botseat_core::plugin_triggers::{is_valid_whatsapp_chat_jid, is_valid_whatsapp_direct_jid};
use botseat_core::{CoreError, sha256_hex};
use chrono::{DateTime, Utc};
use rand::RngCore;
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, oneshot};
use uuid::Uuid;

pub const INBOUND_RETENTION_MS: i64 = 24 * 60 * 60 * 1000;
pub const INBOUND_MAX_PENDING: usize = 5_000;
pub const INBOUND_BATCH_SIZE: usize = 50;
pub const MAX_WEBHOOK_BODY_BYTES: usize = 512 * 1024;
const MAX_TEXT_CHARS: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingWhatsAppEvent {
    pub id: String,
    pub kind: String,
    pub resource_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    pub message_id: String,
    pub text: String,
    pub occurred_at: String,
    pub received_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutboxEntry {
    seq: u64,
    event_id: String,
    received_ms: i64,
    body: IncomingWhatsAppEvent,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedOutbox {
    last_seq: u64,
    entries: Vec<OutboxEntry>,
}

/// Convert a raw `wacli v0.26` webhook payload into a normalized `IncomingWhatsAppEvent`.
/// Returns `None` for non-message events, outgoing (`FromMe != false`), edited, revoked,
/// reactions, poll votes/adds, or malformed JIDs/timestamps.
pub fn parse_incoming_event(raw: &Value, now: DateTime<Utc>) -> Option<IncomingWhatsAppEvent> {
    let msg = raw.as_object()?;
    if msg.get("EventType").is_some_and(|v| !v.is_null())
        || msg.get("FromMe") != Some(&Value::Bool(false))
        || is_truthy(msg.get("Edited"))
        || is_truthy(msg.get("Revoked"))
        || is_truthy(msg.get("ReactionToID"))
        || is_truthy(msg.get("ReactionEmoji"))
        || is_truthy(msg.get("PollVote"))
        || is_truthy(msg.get("PollAdd"))
    {
        return None;
    }

    let chat = msg.get("Chat")?.as_str()?;
    let id = msg.get("ID")?.as_str()?;
    let timestamp = msg.get("Timestamp")?.as_str()?;
    if !is_valid_whatsapp_chat_jid(chat)
        || id.is_empty()
        || id.len() > 200
        || DateTime::parse_from_rfc3339(timestamp).is_err()
    {
        return None;
    }

    let media = msg.get("Media").and_then(Value::as_object);
    let text_opt = msg
        .get("Text")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            media
                .and_then(|m| m.get("Caption"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            media
                .and_then(|m| m.get("Type"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|t| format!("[{}]", t.chars().take(40).collect::<String>()))
        })
        .or_else(|| {
            if is_truthy(msg.get("Location")) {
                Some("[location]".to_owned())
            } else if is_truthy(msg.get("Poll")) {
                Some("[poll]".to_owned())
            } else if is_truthy(msg.get("Call")) {
                Some("[call message]".to_owned())
            } else if msg
                .get("Buttons")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                Some("[interactive message]".to_owned())
            } else {
                None
            }
        });
    let text: String = text_opt?.chars().take(MAX_TEXT_CHARS).collect();

    let actor = msg
        .get("SenderJID")
        .and_then(Value::as_str)
        .filter(|s| is_valid_whatsapp_direct_jid(s))
        .map(str::to_owned)
        .or_else(|| {
            if is_valid_whatsapp_direct_jid(chat) {
                Some(chat.to_owned())
            } else {
                None
            }
        });

    let id_input = serde_json::to_string(&json!([chat, id])).ok()?;
    let event_id = sha256_hex(id_input.as_bytes());

    Some(IncomingWhatsAppEvent {
        id: event_id,
        kind: "message.received".to_owned(),
        resource_id: chat.to_owned(),
        actor,
        message_id: id.to_owned(),
        text,
        occurred_at: timestamp.to_owned(),
        received_at: now.to_rfc3339(),
    })
}

fn is_truthy(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

struct OutboxState {
    path: PathBuf,
    last_seq: u64,
    entries: BTreeMap<u64, OutboxEntry>,
    seen_event_ids: HashSet<String>,
}

impl OutboxState {
    fn open(store: &Path) -> Result<Self, CoreError> {
        let path = store.join("inbound-events.json");
        let mut last_seq = 0u64;
        let mut entries = BTreeMap::new();
        let mut seen_event_ids = HashSet::new();

        if path.is_file() {
            let bytes = fs::read(&path)
                .map_err(|e| CoreError::unavailable("whatsapp_outbox_read_error", e.to_string()))?;
            if let Ok(persisted) = serde_json::from_slice::<PersistedOutbox>(&bytes) {
                last_seq = persisted.last_seq;
                for entry in persisted.entries {
                    last_seq = last_seq.max(entry.seq);
                    seen_event_ids.insert(entry.event_id.clone());
                    entries.insert(entry.seq, entry);
                }
            }
        }
        Ok(Self {
            path,
            last_seq,
            entries,
            seen_event_ids,
        })
    }

    fn prune(&mut self, now_ms: i64) -> bool {
        let cutoff = now_ms - INBOUND_RETENTION_MS;
        let before = self.entries.len();
        self.entries.retain(|_, e| e.received_ms >= cutoff);
        while self.entries.len() > INBOUND_MAX_PENDING {
            if let Some((&oldest_seq, _)) = self.entries.iter().next() {
                self.entries.remove(&oldest_seq);
            } else {
                break;
            }
        }
        let changed = self.entries.len() != before;
        if changed {
            self.seen_event_ids = self.entries.values().map(|e| e.event_id.clone()).collect();
        }
        changed
    }

    fn insert(&mut self, event: IncomingWhatsAppEvent, now_ms: i64) -> Result<bool, CoreError> {
        if self.seen_event_ids.contains(&event.id) {
            return Ok(false);
        }
        self.last_seq = self.last_seq.saturating_add(1);
        let seq = self.last_seq;
        self.seen_event_ids.insert(event.id.clone());
        self.entries.insert(
            seq,
            OutboxEntry {
                seq,
                event_id: event.id.clone(),
                received_ms: now_ms,
                body: event,
            },
        );
        self.prune(now_ms);
        self.persist()?;
        Ok(true)
    }

    fn ack_up_to(&mut self, cursor: u64, now_ms: i64) -> Result<(), CoreError> {
        let mut changed = self.prune(now_ms);
        if cursor > 0 {
            let before = self.entries.len();
            self.entries.retain(|&seq, _| seq > cursor);
            if self.entries.len() != before {
                changed = true;
                self.seen_event_ids = self.entries.values().map(|e| e.event_id.clone()).collect();
            }
        }
        if changed {
            self.persist()?;
        }
        Ok(())
    }

    fn batch_after(
        &self,
        after: u64,
        original_cursor: Option<u64>,
    ) -> (Vec<IncomingWhatsAppEvent>, Option<u64>) {
        let rows: Vec<&OutboxEntry> = self
            .entries
            .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
            .take(INBOUND_BATCH_SIZE)
            .map(|(_, e)| e)
            .collect();
        let next_cursor = rows.last().map(|r| r.seq).or(original_cursor);
        let events = rows.into_iter().map(|r| r.body.clone()).collect();
        (events, next_cursor)
    }

    fn persist(&self) -> Result<(), CoreError> {
        let persisted = PersistedOutbox {
            last_seq: self.last_seq,
            entries: self.entries.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec(&persisted)
            .map_err(|e| CoreError::unavailable("whatsapp_outbox_write_error", e.to_string()))?;
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        let tmp = dir.join(format!(".inbound-events-{}.tmp", Uuid::new_v4()));
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp).map_err(|e| {
                CoreError::unavailable("whatsapp_outbox_write_error", e.to_string())
            })?;
            f.write_all(&bytes).map_err(|e| {
                CoreError::unavailable("whatsapp_outbox_write_error", e.to_string())
            })?;
            let _ = f.sync_all();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            CoreError::unavailable("whatsapp_outbox_write_error", e.to_string())
        })?;
        Ok(())
    }
}

#[derive(Clone)]
struct WebhookState {
    secret: String,
    outbox: Arc<Mutex<OutboxState>>,
    notify: Arc<Notify>,
    closed: Arc<AtomicBool>,
}

/// Per-account WhatsApp loopback webhook server + durable event outbox.
pub struct WhatsAppInboundEvents {
    addr: SocketAddr,
    secret: String,
    outbox: Arc<Mutex<OutboxState>>,
    notify: Arc<Notify>,
    closed: Arc<AtomicBool>,
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl WhatsAppInboundEvents {
    pub async fn start(store: &Path) -> Result<Self, CoreError> {
        let outbox = Arc::new(Mutex::new(OutboxState::open(store)?));
        let notify = Arc::new(Notify::new());
        let closed = Arc::new(AtomicBool::new(false));

        let mut raw_secret = [0u8; 32];
        rand::rng().fill_bytes(&mut raw_secret);
        let secret = hex::encode(raw_secret);

        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| {
            CoreError::unavailable(
                "whatsapp_webhook_bind_failed",
                format!("Failed binding WhatsApp loopback webhook: {e}"),
            )
        })?;
        let addr = listener
            .local_addr()
            .map_err(|e| CoreError::unavailable("whatsapp_webhook_bind_failed", e.to_string()))?;

        let wh_state = WebhookState {
            secret: secret.clone(),
            outbox: Arc::clone(&outbox),
            notify: Arc::clone(&notify),
            closed: Arc::clone(&closed),
        };
        let app = Router::new()
            .route("/incoming", post(handle_incoming_webhook))
            .layer(DefaultBodyLimit::max(MAX_WEBHOOK_BODY_BYTES))
            .with_state(wh_state);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Ok(Self {
            addr,
            secret,
            outbox,
            notify,
            closed,
            shutdown_tx: Mutex::new(Some(shutdown_tx)),
        })
    }

    pub fn webhook_url(&self) -> String {
        format!("http://{}/incoming", self.addr)
    }

    pub fn webhook_secret(&self) -> &str {
        &self.secret
    }

    pub fn sync_args(&self) -> Vec<String> {
        vec![
            "--webhook".to_owned(),
            self.webhook_url(),
            "--webhook-allow-private".to_owned(),
            "--webhook-events".to_owned(),
            "message".to_owned(),
            "--webhook-secret".to_owned(),
            self.secret.clone(),
        ]
    }

    /// Acknowledge committed `cursor`, return up to 50 events after `cursor`, or long-poll up to `wait_ms`.
    pub async fn poll(&self, cursor: Option<u64>, wait_ms: u64) -> Result<Value, CoreError> {
        let after = cursor.unwrap_or(0);
        let now_ms = Utc::now().timestamp_millis();

        {
            let mut guard = self.outbox.lock().await;
            if !self.closed.load(Ordering::SeqCst) {
                guard.ack_up_to(after, now_ms)?;
            }
            let (events, next_cur) = if self.closed.load(Ordering::SeqCst) {
                (Vec::new(), cursor)
            } else {
                guard.batch_after(after, cursor)
            };
            if !events.is_empty() || self.closed.load(Ordering::SeqCst) || wait_ms == 0 {
                return Ok(json!({
                    "events": events,
                    "cursor": next_cur,
                }));
            }
        }

        // Wait until either a new webhook arrives, connector closes, or wait_ms elapses.
        let notified = self.notify.notified();
        tokio::pin!(notified);
        // Re-check after registering waiter to eliminate lost-wakeup race.
        {
            let guard = self.outbox.lock().await;
            if !self.closed.load(Ordering::SeqCst) {
                let (events, next_cur) = guard.batch_after(after, cursor);
                if !events.is_empty() {
                    return Ok(json!({
                        "events": events,
                        "cursor": next_cur,
                    }));
                }
            }
        }

        if !self.closed.load(Ordering::SeqCst) {
            let capped = wait_ms.min(20_000);
            let _ = tokio::time::timeout(Duration::from_millis(capped), notified).await;
        }

        let guard = self.outbox.lock().await;
        let (events, next_cur) = if self.closed.load(Ordering::SeqCst) {
            (Vec::new(), cursor)
        } else {
            guard.batch_after(after, cursor)
        };
        Ok(json!({
            "events": events,
            "cursor": next_cur,
        }))
    }

    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.notify.notify_waiters();
        if let Some(tx) = self.shutdown_tx.lock().await.take() {
            let _ = tx.send(());
        }
    }
}

async fn handle_incoming_webhook(
    State(state): State<WebhookState>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let Some(sig_hdr) = headers
        .get("x-wacli-signature")
        .and_then(|v| v.to_str().ok())
    else {
        return StatusCode::UNAUTHORIZED;
    };
    let Some(sig_hex) = sig_hdr.strip_prefix("sha256=") else {
        return StatusCode::UNAUTHORIZED;
    };
    if sig_hex.len() != 64
        || !sig_hex
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return StatusCode::UNAUTHORIZED;
    }
    let Ok(provided_sig) = hex::decode(sig_hex) else {
        return StatusCode::UNAUTHORIZED;
    };

    let key = hmac::Key::new(hmac::HMAC_SHA256, state.secret.as_bytes());
    let expected = hmac::sign(&key, &body);
    if expected.as_ref().ct_eq(&provided_sig).unwrap_u8() != 1 {
        return StatusCode::UNAUTHORIZED;
    }

    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    if state.closed.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }

    let now = Utc::now();
    if let Some(ev) = parse_incoming_event(&parsed, now) {
        let mut guard = state.outbox.lock().await;
        if let Ok(true) = guard.insert(ev, now.timestamp_millis()) {
            state.notify.notify_waiters();
        }
    }
    StatusCode::NO_CONTENT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_incoming_event_filters_and_normalizes_matching_OutcomeGo() {
        let now = Utc::now();
        // Valid direct text message
        let valid = json!({
            "Chat": "8613800138000@s.whatsapp.net",
            "ID": "MSG123",
            "Timestamp": "2026-12-25T01:00:00Z",
            "FromMe": false,
            "Text": "Hello bot"
        });
        let ev = parse_incoming_event(&valid, now).unwrap();
        assert_eq!(ev.kind, "message.received");
        assert_eq!(ev.resource_id, "8613800138000@s.whatsapp.net");
        assert_eq!(ev.actor.as_deref(), Some("8613800138000@s.whatsapp.net"));
        assert_eq!(ev.message_id, "MSG123");
        assert_eq!(ev.text, "Hello bot");
        assert_eq!(ev.id.len(), 64);

        // FromMe=true skipped
        let from_me = json!({
            "Chat": "8613800138000@s.whatsapp.net",
            "ID": "MSG124",
            "Timestamp": "2026-12-25T01:00:00Z",
            "FromMe": true,
            "Text": "Self"
        });
        assert!(parse_incoming_event(&from_me, now).is_none());

        // Edited / Revoked / Reaction skipped
        let edited = json!({
            "Chat": "8613800138000@s.whatsapp.net",
            "ID": "MSG125",
            "Timestamp": "2026-12-25T01:00:00Z",
            "FromMe": false,
            "Edited": true,
            "Text": "Edited"
        });
        assert!(parse_incoming_event(&edited, now).is_none());

        // Group message with media caption uses SenderJID as actor
        let group_media = json!({
            "Chat": "120363012345678901@g.us",
            "SenderJID": "8613900139000@s.whatsapp.net",
            "ID": "GRP1",
            "Timestamp": "2026-12-25T01:00:00Z",
            "FromMe": false,
            "Media": { "Type": "image", "Caption": "Check this photo" }
        });
        let gev = parse_incoming_event(&group_media, now).unwrap();
        assert_eq!(gev.resource_id, "120363012345678901@g.us");
        assert_eq!(gev.actor.as_deref(), Some("8613900139000@s.whatsapp.net"));
        assert_eq!(gev.text, "Check this photo");
    }

    #[tokio::test]
    async fn webhook_hmac_persists_deduplicates_wakes_long_poll_and_survives_restart() {
        let td = tempfile::tempdir().unwrap();
        let events = Arc::new(WhatsAppInboundEvents::start(td.path()).await.unwrap());

        let payload = serde_json::to_vec(&json!({
            "Chat": "8613800138000@s.whatsapp.net",
            "ID": "LIVE-1",
            "Timestamp": "2026-12-25T01:00:00Z",
            "FromMe": false,
            "Text": "Wake up!"
        }))
        .unwrap();

        let client = reqwest::Client::new();
        // Unsigned request rejected with 401
        let unauth = client
            .post(events.webhook_url())
            .body(payload.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Start a 5s long-poll in background, then deliver signed webhook and verify immediate wake
        let events_poll = Arc::clone(&events);
        let poll_handle = tokio::spawn(async move { events_poll.poll(None, 5_000).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(50)).await;

        let key = hmac::Key::new(hmac::HMAC_SHA256, events.webhook_secret().as_bytes());
        let sig = format!(
            "sha256={}",
            hex::encode(hmac::sign(&key, &payload).as_ref())
        );

        let ok1 = client
            .post(events.webhook_url())
            .header("x-wacli-signature", &sig)
            .body(payload.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(ok1.status(), StatusCode::NO_CONTENT);

        // Duplicate delivery is ignored
        let ok2 = client
            .post(events.webhook_url())
            .header("x-wacli-signature", &sig)
            .body(payload)
            .send()
            .await
            .unwrap();
        assert_eq!(ok2.status(), StatusCode::NO_CONTENT);

        let batch = poll_handle.await.unwrap();
        assert_eq!(batch["events"].as_array().unwrap().len(), 1);
        assert_eq!(batch["events"][0]["messageId"], "LIVE-1");
        let cur1 = batch["cursor"].as_u64().unwrap();
        assert_eq!(cur1, 1);

        // Restart without acknowledging cursor -> event is still persisted and returned again!
        events.close().await;
        let events2 = WhatsAppInboundEvents::start(td.path()).await.unwrap();
        let replay = events2.poll(None, 0).await.unwrap();
        assert_eq!(replay["events"].as_array().unwrap().len(), 1);
        assert_eq!(replay["cursor"].as_u64(), Some(1));

        // Acknowledge cursor 1 -> drained
        let acked = events2.poll(Some(1), 0).await.unwrap();
        assert!(acked["events"].as_array().unwrap().is_empty());
        assert_eq!(acked["cursor"].as_u64(), Some(1));
        events2.close().await;
    }
}

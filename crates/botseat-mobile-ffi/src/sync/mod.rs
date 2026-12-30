//! Strictly ordered event synchronization engine:
//! SSE (`GET /api/v0/events?after=<cursor>`) with automatic fallback to Long-Polling
//! (`GET /api/v0/events/poll?after=<cursor>&waitMs=25000`) after 2 consecutive SSE failures,
//! exponential backoff promotion back to SSE, `snapshot.required` gap recovery (preserving
//! local drafts & outbox), and immediate `401` `AuthRequired` halt (`design.md` §2.3.2, §4.2.1, §6.2).

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use rand::Rng;
use reqwest::Method;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::auth::fetch_bootstrap;
use crate::error::MobileError;
use crate::http_client::MobileHttpClient;
use crate::outbox::reconcile_outbox_from_event;
use crate::storage::StorageManager;
use crate::types::{
    ChannelFeedDelta, MobileSpaceSession, OutboxStatus, ProjectionDelta, SyncState,
};

pub const SNAPSHOT_REQUIRED_TOPIC: &str = "snapshot.required";

/// Configurable timing parameters (production defaults match `design.md` §2.3.2).
#[derive(Debug, Clone)]
pub struct SyncConfig {
    pub sse_failures_before_poll: u32,
    pub poll_wait_ms: u64,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub max_jitter_ms: u64,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            sse_failures_before_poll: 2,
            poll_wait_ms: 25_000,
            base_backoff_ms: 1_000,
            max_backoff_ms: 30_000,
            max_jitter_ms: 300,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEvent {
    #[serde(default)]
    sequence: Value,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    entity_id: Option<String>,
    #[serde(default)]
    payload: Value,
}

impl WireEvent {
    fn sequence_i64(&self) -> i64 {
        match &self.sequence {
            Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
            Value::Number(n) => n.as_i64().unwrap_or(0),
            _ => 0,
        }
    }
}

/// Outcome of a single SSE or Long-Poll transport step.
enum StepOutcome {
    Continue,
    SnapshotRequired,
    AuthRequired,
    TransportFailed,
}

/// Runs the per-space synchronization loop until cancelled or `401 AuthRequired`.
pub struct SyncEngine {
    http: MobileHttpClient,
    storage: Arc<StorageManager>,
    session: MobileSpaceSession,
    config: SyncConfig,
    proj_tx: broadcast::Sender<ProjectionDelta>,
    feed_tx: broadcast::Sender<ChannelFeedDelta>,
}

impl SyncEngine {
    pub fn new(
        http: MobileHttpClient,
        storage: Arc<StorageManager>,
        session: MobileSpaceSession,
        config: SyncConfig,
        proj_tx: broadcast::Sender<ProjectionDelta>,
        feed_tx: broadcast::Sender<ChannelFeedDelta>,
    ) -> Self {
        Self {
            http,
            storage,
            session,
            config,
            proj_tx,
            feed_tx,
        }
    }

    /// Execute the sync state machine until `cancel` is triggered or `401 AuthRequired` halts it.
    pub async fn run(self, cancel: CancellationToken) {
        let pk = self.session.space_partition_key.clone();
        let initial_cursor = self
            .storage
            .open_partition(&pk)
            .and_then(|p| p.get_cursor("events"))
            .unwrap_or(0);

        self.emit_state(SyncState::HydratingCache, initial_cursor, "sync.hydrating");

        let mut needs_bootstrap = initial_cursor == 0;
        let mut consecutive_sse_failures: u32 = 0;
        let mut transport_backoff_attempt: u32 = 0;
        let mut sse_probe_backoff_attempt: u32 = 0;
        let mut in_poll_mode = false;
        let mut next_sse_probe = tokio::time::Instant::now();

        loop {
            if cancel.is_cancelled() {
                return;
            }

            if needs_bootstrap {
                match self.run_bootstrap(false).await {
                    Ok(_) => {
                        needs_bootstrap = false;
                        transport_backoff_attempt = 0;
                    }
                    Err(err) if err.http_status == Some(401) => {
                        let cur = self.current_cursor();
                        self.emit_state(SyncState::AuthRequired, cur, "auth.required");
                        return;
                    }
                    Err(_) => {
                        let cur = self.current_cursor();
                        self.emit_state(SyncState::OfflineCached, cur, "sync.offline");
                        self.sleep_backoff(&cancel, transport_backoff_attempt).await;
                        transport_backoff_attempt = transport_backoff_attempt.saturating_add(1);
                        continue;
                    }
                }
            }

            let outcome = if !in_poll_mode {
                self.run_sse_once(&cancel).await
            } else {
                // Attempt bounded exponential-backoff promotion back to SSE (independent of poll successes)
                if tokio::time::Instant::now() >= next_sse_probe {
                    match self.run_sse_once(&cancel).await {
                        StepOutcome::Continue => {
                            in_poll_mode = false;
                            consecutive_sse_failures = 0;
                            sse_probe_backoff_attempt = 0;
                            transport_backoff_attempt = 0;
                            StepOutcome::Continue
                        }
                        StepOutcome::SnapshotRequired => {
                            in_poll_mode = false;
                            consecutive_sse_failures = 0;
                            sse_probe_backoff_attempt = 0;
                            transport_backoff_attempt = 0;
                            StepOutcome::SnapshotRequired
                        }
                        StepOutcome::AuthRequired => StepOutcome::AuthRequired,
                        StepOutcome::TransportFailed => {
                            sse_probe_backoff_attempt = sse_probe_backoff_attempt.saturating_add(1);
                            let delay = self.compute_backoff(sse_probe_backoff_attempt);
                            next_sse_probe = tokio::time::Instant::now() + delay;
                            self.run_poll_once(&cancel).await
                        }
                    }
                } else {
                    self.run_poll_once(&cancel).await
                }
            };

            match outcome {
                StepOutcome::AuthRequired => {
                    let cur = self.current_cursor();
                    self.emit_state(SyncState::AuthRequired, cur, "auth.required");
                    // CRITICAL INVARIANT (`tasks.md` 1.5): Stop ALL background retries immediately on 401!
                    return;
                }
                StepOutcome::SnapshotRequired => match self.run_bootstrap(true).await {
                    Ok(_) => {
                        needs_bootstrap = false;
                        transport_backoff_attempt = 0;
                    }
                    Err(err) if err.http_status == Some(401) => {
                        let cur = self.current_cursor();
                        self.emit_state(SyncState::AuthRequired, cur, "auth.required");
                        return;
                    }
                    Err(_) => {
                        needs_bootstrap = true;
                        let cur = self.current_cursor();
                        self.emit_state(SyncState::OfflineCached, cur, "sync.offline");
                        self.sleep_backoff(&cancel, transport_backoff_attempt).await;
                        transport_backoff_attempt = transport_backoff_attempt.saturating_add(1);
                    }
                },
                StepOutcome::Continue => {
                    if !in_poll_mode {
                        consecutive_sse_failures = 0;
                    }
                    transport_backoff_attempt = 0;
                }
                StepOutcome::TransportFailed => {
                    if !in_poll_mode {
                        consecutive_sse_failures = consecutive_sse_failures.saturating_add(1);
                        if consecutive_sse_failures >= self.config.sse_failures_before_poll {
                            in_poll_mode = true;
                            sse_probe_backoff_attempt = 1;
                            transport_backoff_attempt = 0;
                            next_sse_probe = tokio::time::Instant::now()
                                + self.compute_backoff(sse_probe_backoff_attempt);
                            let cur = self.current_cursor();
                            self.emit_state(
                                SyncState::LongPollingFallback,
                                cur,
                                "sync.fallback_poll",
                            );
                            continue;
                        }
                    }
                    let cur = self.current_cursor();
                    self.emit_state(SyncState::OfflineCached, cur, "sync.offline");
                    self.sleep_backoff(&cancel, transport_backoff_attempt).await;
                    transport_backoff_attempt = transport_backoff_attempt.saturating_add(1);
                }
            }
        }
    }

    async fn run_bootstrap(&self, clear_volatile: bool) -> Result<i64, MobileError> {
        let cur = self.current_cursor();
        self.emit_state(SyncState::Bootstrapping, cur, "sync.bootstrapping");
        if clear_volatile {
            let part = self
                .storage
                .open_partition(&self.session.space_partition_key)?;
            // Clears volatile projections ONLY — preserves drafts & outbox_items!
            part.clear_volatile_projections()?;
        }
        let snap = fetch_bootstrap(&self.http, &self.storage, &self.session).await?;
        self.emit_state(SyncState::Bootstrapping, snap.cursor, "sync.bootstrapped");
        Ok(snap.cursor)
    }

    async fn run_sse_once(&self, cancel: &CancellationToken) -> StepOutcome {
        let cursor = self.current_cursor();
        let token = match self
            .storage
            .load_session_token(&self.session.space_partition_key)
        {
            Ok(t) => t,
            Err(_) => return StepOutcome::TransportFailed,
        };
        let url = MobileHttpClient::build_url(
            &self.session.server_url,
            &format!("/api/v0/events?after={cursor}&capabilities=parallelTasksV1"),
        );
        let Ok(headers) = self
            .http
            .headers_for(self.session.space_kind, token.as_deref())
        else {
            return StepOutcome::TransportFailed;
        };

        let resp = tokio::select! {
            _ = cancel.cancelled() => return StepOutcome::Continue,
            r = self.http.raw().get(&url).headers(headers).header("Accept", "text/event-stream").send() => {
                match r {
                    Ok(resp) => resp,
                    Err(_) => return StepOutcome::TransportFailed,
                }
            }
        };

        let status = resp.status().as_u16();
        if status == 401 {
            return StepOutcome::AuthRequired;
        }
        if !(200..300).contains(&status) {
            return StepOutcome::TransportFailed;
        }

        self.emit_state(SyncState::StreamingSse, cursor, "sync.sse_connected");

        let mut stream = resp.bytes_stream();
        // Raw byte buffer avoids corrupting multi-byte UTF-8 or `\r\n` split across HTTP chunks
        let mut raw_buf: Vec<u8> = Vec::new();
        let mut saw_data_frame = false;

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return StepOutcome::Continue,
                item = stream.next() => item,
            };
            let Some(chunk_res) = next else {
                // Only treat stream EOF as healthy progress if real product data frames arrived;
                // immediate proxy close after `: connected\n\n` triggers Long-Poll fallback.
                return if saw_data_frame {
                    StepOutcome::Continue
                } else {
                    StepOutcome::TransportFailed
                };
            };
            let Ok(chunk) = chunk_res else {
                return StepOutcome::TransportFailed;
            };
            raw_buf.extend_from_slice(&chunk);

            while let Some((frame_end, sep_len)) = find_sse_frame_boundary(&raw_buf) {
                let frame_bytes: Vec<u8> = raw_buf.drain(..frame_end + sep_len).collect();
                let frame_text = String::from_utf8_lossy(&frame_bytes[..frame_end]);
                let (had_data, outcome) = self.handle_sse_frame(&frame_text);
                if had_data {
                    saw_data_frame = true;
                }
                match outcome {
                    StepOutcome::Continue => {}
                    other => return other,
                }
            }
        }
    }

    fn handle_sse_frame(&self, raw_frame: &str) -> (bool, StepOutcome) {
        let mut event_name: Option<String> = None;
        let mut data_lines: Vec<&str> = Vec::new();
        for line in raw_frame.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.starts_with(':') || line.is_empty() {
                continue;
            }
            if let Some(ev) = line.strip_prefix("event:") {
                event_name = Some(ev.trim().to_owned());
            } else if let Some(d) = line.strip_prefix("data:") {
                data_lines.push(d.trim_start());
            }
        }
        if data_lines.is_empty() {
            return (false, StepOutcome::Continue);
        }
        if event_name.as_deref() == Some("stream-error") {
            return (false, StepOutcome::TransportFailed);
        }
        if event_name.as_deref() == Some("connected") {
            return (false, StepOutcome::Continue);
        }
        let data = data_lines.join("\n");
        let Ok(ev) = serde_json::from_str::<WireEvent>(&data) else {
            return (false, StepOutcome::Continue);
        };
        (true, self.apply_wire_event(ev, SyncState::StreamingSse))
    }

    async fn run_poll_once(&self, cancel: &CancellationToken) -> StepOutcome {
        let cursor = self.current_cursor();
        let token = match self
            .storage
            .load_session_token(&self.session.space_partition_key)
        {
            Ok(t) => t,
            Err(_) => return StepOutcome::TransportFailed,
        };
        let path = format!(
            "/api/v0/events/poll?after={cursor}&waitMs={}&capabilities=parallelTasksV1",
            self.config.poll_wait_ms
        );
        let timeout = Duration::from_millis(self.config.poll_wait_ms + 10_000);

        let res = tokio::select! {
            _ = cancel.cancelled() => return StepOutcome::Continue,
            r = self.http.request_json(&self.session, token.as_deref(), Method::GET, &path, None, timeout) => r,
        };

        let (_status, val) = match res {
            Ok(pair) => pair,
            Err(err) if err.http_status == Some(401) => return StepOutcome::AuthRequired,
            Err(_) => return StepOutcome::TransportFailed,
        };

        self.emit_state(SyncState::LongPollingFallback, cursor, "sync.poll_active");

        let events = val
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for item in events {
            if let Ok(ev) = serde_json::from_value::<WireEvent>(item) {
                match self.apply_wire_event(ev, SyncState::LongPollingFallback) {
                    StepOutcome::Continue => {}
                    other => return other,
                }
            }
        }
        StepOutcome::Continue
    }

    fn apply_wire_event(&self, ev: WireEvent, state: SyncState) -> StepOutcome {
        if ev.topic == SNAPSHOT_REQUIRED_TOPIC {
            let _ = self.proj_tx.send(ProjectionDelta {
                sync_state: SyncState::Bootstrapping,
                cursor: ev.sequence_i64(),
                topic: ev.topic,
                entity_id: ev.entity_id,
                payload_json: ev.payload.to_string(),
            });
            return StepOutcome::SnapshotRequired;
        }

        let seq = ev.sequence_i64();
        let cur = self.current_cursor();
        // Idempotent monotonic cursor deduplication: ignore already-applied duplicate events
        if seq > 0 && seq <= cur {
            return StepOutcome::Continue;
        }

        if let Ok(mut part) = self
            .storage
            .open_partition(&self.session.space_partition_key)
        {
            let _ = part.apply_event_atomic(seq, &ev.topic, ev.entity_id.as_deref(), &ev.payload);
        }

        // Reconcile optimistic outbox item if `clientId` matches
        if let Some(cid) = ev.payload.get("clientId").and_then(Value::as_str) {
            let msg_id = ev
                .payload
                .get("id")
                .or_else(|| ev.payload.get("messageId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let _ = reconcile_outbox_from_event(
                &self.storage,
                &self.session.space_partition_key,
                cid,
                msg_id.clone(),
                Some(seq),
            );
            if let Some(ch_id) = ev.payload.get("channelId").and_then(Value::as_str) {
                let _ = self.feed_tx.send(ChannelFeedDelta {
                    channel_id: ch_id.to_owned(),
                    client_id: Some(cid.to_owned()),
                    server_message_id: msg_id,
                    sequence: Some(seq),
                    content: ev
                        .payload
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    outbox_status: Some(OutboxStatus::Reconciled),
                    is_local_echo: false,
                    topic: ev.topic.clone(),
                });
            }
        } else if (ev.topic.starts_with("message.") || ev.topic.starts_with("channel.message"))
            && let Some(ch_id) = ev.payload.get("channelId").and_then(Value::as_str)
        {
            let _ = self.feed_tx.send(ChannelFeedDelta {
                channel_id: ch_id.to_owned(),
                client_id: None,
                server_message_id: ev
                    .payload
                    .get("id")
                    .or_else(|| ev.payload.get("messageId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                sequence: Some(seq),
                content: ev
                    .payload
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                outbox_status: None,
                is_local_echo: false,
                topic: ev.topic.clone(),
            });
        }

        let _ = self.proj_tx.send(ProjectionDelta {
            sync_state: state,
            cursor: seq.max(cur),
            topic: ev.topic,
            entity_id: ev.entity_id,
            payload_json: ev.payload.to_string(),
        });

        StepOutcome::Continue
    }

    fn current_cursor(&self) -> i64 {
        self.storage
            .open_partition(&self.session.space_partition_key)
            .and_then(|p| p.get_cursor("events"))
            .unwrap_or(0)
    }

    fn emit_state(&self, sync_state: SyncState, cursor: i64, topic: &str) {
        let _ = self.proj_tx.send(ProjectionDelta {
            sync_state,
            cursor,
            topic: topic.to_owned(),
            entity_id: None,
            payload_json: "{}".to_owned(),
        });
    }

    fn compute_backoff(&self, attempt: u32) -> Duration {
        let exp = 1u64.checked_shl(attempt.min(10)).unwrap_or(u64::MAX);
        let base = self
            .config
            .base_backoff_ms
            .saturating_mul(exp)
            .min(self.config.max_backoff_ms);
        let jitter = if self.config.max_jitter_ms > 0 {
            rand::rng().random_range(0..=self.config.max_jitter_ms)
        } else {
            0
        };
        Duration::from_millis(base.saturating_add(jitter))
    }

    async fn sleep_backoff(&self, cancel: &CancellationToken, attempt: u32) {
        let d = self.compute_backoff(attempt);
        tokio::select! {
            _ = cancel.cancelled() => {},
            _ = tokio::time::sleep(d) => {},
        }
    }
}

/// Find the earliest SSE frame delimiter (`\n\n` or `\r\n\r\n`) in raw bytes without
/// decoding partial UTF-8 sequences across chunk boundaries.
fn find_sse_frame_boundary(buf: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some((i, 2));
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            return Some((i, 4));
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;

    use super::*;
    use crate::outbox::enqueue_optimistic;
    use crate::types::{
        DraftPayload, EnterpriseConnectionState, MobileSpaceKind, SendMessageRequest,
        SpaceModelPolicy,
    };

    fn fast_config() -> SyncConfig {
        SyncConfig {
            sse_failures_before_poll: 2,
            poll_wait_ms: 50,
            base_backoff_ms: 15,
            max_backoff_ms: 60,
            max_jitter_ms: 5,
        }
    }

    #[tokio::test]
    async fn sse_fails_twice_degrades_to_poll_and_promotes_back_to_sse() {
        struct MockState {
            sse_calls: AtomicUsize,
            poll_calls: AtomicUsize,
        }

        async fn bootstrap() -> Json<Value> {
            Json(json!({
                "cursor": "10",
                "workspace": { "userId": "u1", "username": "u1" },
                "bots": [],
                "channels": [{ "id": "ch-1", "name": "General", "kind": "bot_dm" }],
                "spaceContext": { "spaceKind": "personal" }
            }))
        }

        async fn sse(State(st): State<Arc<MockState>>) -> Response {
            let n = st.sse_calls.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                return (StatusCode::BAD_GATEWAY, "proxy blocks sse").into_response();
            }
            let body = "event: message.created\ndata: {\"sequence\":\"12\",\"topic\":\"message.created\",\"entityId\":\"m12\",\"payload\":{\"id\":\"m12\",\"channelId\":\"ch-1\",\"content\":\"via-sse\"}}\n\n";
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(body))
                .unwrap()
        }

        async fn poll(State(st): State<Arc<MockState>>) -> Json<Value> {
            let n = st.poll_calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Deliver event 11 (and a duplicate 11 to test deduplication!)
                Json(json!({
                    "events": [
                        { "sequence": "11", "topic": "message.created", "entityId": "m11", "payload": { "id": "m11", "channelId": "ch-1", "content": "via-poll" } },
                        { "sequence": "11", "topic": "message.created", "entityId": "m11", "payload": { "id": "m11", "channelId": "ch-1", "content": "via-poll-dup" } }
                    ]
                }))
            } else {
                Json(json!({ "events": [] }))
            }
        }

        let st = Arc::new(MockState {
            sse_calls: AtomicUsize::new(0),
            poll_calls: AtomicUsize::new(0),
        });
        let app = Router::new()
            .route("/api/v0/client-bootstrap", get(bootstrap))
            .route("/api/v0/events", get(sse))
            .route("/api/v0/events/poll", get(poll))
            .with_state(Arc::clone(&st));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let storage = Arc::new(StorageManager::new(tmp.path(), &[0x33u8; 32]).unwrap());
        let pk = "d".repeat(64);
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

        let (proj_tx, mut proj_rx) = broadcast::channel(64);
        let (feed_tx, _feed_rx) = broadcast::channel(64);
        let cancel = CancellationToken::new();
        let engine = SyncEngine::new(
            MobileHttpClient::new("ios", "1.0.0").unwrap(),
            Arc::clone(&storage),
            session,
            fast_config(),
            proj_tx,
            feed_tx,
        );
        let handle = tokio::spawn(engine.run(cancel.clone()));

        let mut saw_poll_fallback = false;
        let mut saw_sse_promoted = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(delta)) =
                tokio::time::timeout(Duration::from_millis(200), proj_rx.recv()).await
            {
                if delta.sync_state == SyncState::LongPollingFallback {
                    saw_poll_fallback = true;
                }
                if delta.sync_state == SyncState::StreamingSse && delta.cursor >= 12 {
                    saw_sse_promoted = true;
                    break;
                }
            }
        }
        cancel.cancel();
        let _ = handle.await;

        assert!(
            saw_poll_fallback,
            "expected fallback to long polling after 2 SSE failures"
        );
        assert!(
            saw_sse_promoted,
            "expected promotion back to SSE and receiving seq 12"
        );
        assert!(st.poll_calls.load(Ordering::SeqCst) >= 1);

        // Verify cursor reached 12 and duplicate seq 11 was not stored twice
        let part = storage.open_partition(&pk).unwrap();
        assert_eq!(part.get_cursor("events").unwrap(), 12);
        let msgs = part.list_channel_messages("ch-1").unwrap();
        assert_eq!(msgs.len(), 2);
    }

    #[tokio::test]
    async fn snapshot_required_rebuilds_cursor_while_preserving_drafts_and_outbox() {
        struct GapState {
            bootstraps: AtomicUsize,
            sent_gap: AtomicBool,
        }

        async fn bootstrap(State(st): State<Arc<GapState>>) -> Json<Value> {
            let n = st.bootstraps.fetch_add(1, Ordering::SeqCst);
            let cursor = if n == 0 { "5" } else { "500" };
            Json(json!({
                "cursor": cursor,
                "workspace": { "userId": "u1" },
                "bots": [],
                "channels": [{ "id": "ch-1", "name": "DM", "kind": "bot_dm" }],
                "spaceContext": { "spaceKind": "personal" }
            }))
        }

        async fn sse(State(st): State<Arc<GapState>>) -> Response {
            let body = if !st.sent_gap.swap(true, Ordering::SeqCst) {
                "event: snapshot.required\ndata: {\"sequence\":\"500\",\"topic\":\"snapshot.required\",\"payload\":{\"reason\":\"cursor_expired\"}}\n\n"
            } else {
                "event: message.created\ndata: {\"sequence\":\"501\",\"topic\":\"message.created\",\"entityId\":\"m501\",\"payload\":{\"id\":\"m501\",\"channelId\":\"ch-1\",\"content\":\"after-gap\"}}\n\n"
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(body))
                .unwrap()
        }

        let st = Arc::new(GapState {
            bootstraps: AtomicUsize::new(0),
            sent_gap: AtomicBool::new(false),
        });
        let app = Router::new()
            .route("/api/v0/client-bootstrap", get(bootstrap))
            .route("/api/v0/events", get(sse))
            .with_state(Arc::clone(&st));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let storage = Arc::new(StorageManager::new(tmp.path(), &[0x44u8; 32]).unwrap());
        let pk = "e".repeat(64);
        let session = MobileSpaceSession {
            space_partition_key: pk.clone(),
            server_url: format!("http://{addr}"),
            space_kind: MobileSpaceKind::Personal,
            user_id: "u1".to_owned(),
            username: None,
            display_name: None,
            enterprise_id: None,
            enterprise_name: None,
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy: SpaceModelPolicy::personal(),
            has_token: true,
        };
        storage.save_session(&session, Some("tok"), true).unwrap();

        // Seed local draft & pending outbox BEFORE snapshot.required
        let part = storage.open_partition(&pk).unwrap();
        part.save_draft(
            "ch-1",
            &DraftPayload {
                text: "unsent draft must survive".to_owned(),
                attachments: vec![],
                reply_to_message_id: None,
                is_fork: false,
                updated_at_ms: 1,
                extra_json: None,
            },
        )
        .unwrap();
        enqueue_optimistic(
            &storage,
            &pk,
            &SendMessageRequest {
                channel_id: "ch-1".to_owned(),
                content: "pending outbox must survive".to_owned(),
                attachment_refs: vec![],
                reply_to_message_id: None,
                client_id: Some("cid-survive".to_owned()),
            },
        )
        .unwrap();

        let (proj_tx, mut proj_rx) = broadcast::channel(64);
        let (feed_tx, _feed_rx) = broadcast::channel(64);
        let cancel = CancellationToken::new();
        let engine = SyncEngine::new(
            MobileHttpClient::new("android", "1.0.0").unwrap(),
            Arc::clone(&storage),
            session,
            fast_config(),
            proj_tx,
            feed_tx,
        );
        let handle = tokio::spawn(engine.run(cancel.clone()));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(delta)) =
                tokio::time::timeout(Duration::from_millis(200), proj_rx.recv()).await
                && delta.cursor >= 501
            {
                break;
            }
        }
        cancel.cancel();
        let _ = handle.await;

        assert!(st.bootstraps.load(Ordering::SeqCst) >= 2);
        assert_eq!(part.get_cursor("events").unwrap(), 501);
        assert_eq!(
            part.load_draft("ch-1").unwrap().unwrap().text,
            "unsent draft must survive"
        );
        assert!(part.get_outbox_item("cid-survive").unwrap().is_some());
    }

    #[tokio::test]
    async fn unauthorized_401_immediately_halts_background_retries_and_emits_auth_required() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);

        let app = Router::new().route(
            "/api/v0/client-bootstrap",
            get(move || {
                let c = Arc::clone(&calls_ref);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::UNAUTHORIZED,
                        "{\"error\":{\"code\":\"unauthorized\"}}",
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let storage = Arc::new(StorageManager::new(tmp.path(), &[0x66u8; 32]).unwrap());
        let pk = "f".repeat(64);
        let session = MobileSpaceSession {
            space_partition_key: pk.clone(),
            server_url: format!("http://{addr}"),
            space_kind: MobileSpaceKind::Personal,
            user_id: "u1".to_owned(),
            username: None,
            display_name: None,
            enterprise_id: None,
            enterprise_name: None,
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy: SpaceModelPolicy::personal(),
            has_token: true,
        };
        storage
            .save_session(&session, Some("expired-tok"), true)
            .unwrap();

        let (proj_tx, mut proj_rx) = broadcast::channel(16);
        let (feed_tx, _feed_rx) = broadcast::channel(16);
        let cancel = CancellationToken::new();
        let engine = SyncEngine::new(
            MobileHttpClient::new("ios", "1.0.0").unwrap(),
            Arc::clone(&storage),
            session,
            fast_config(),
            proj_tx,
            feed_tx,
        );
        // Must terminate on its own without needing cancel!
        tokio::time::timeout(Duration::from_secs(2), engine.run(cancel))
            .await
            .expect("sync engine must halt immediately on 401");

        let mut saw_auth_required = false;
        while let Ok(delta) = proj_rx.try_recv() {
            if delta.sync_state == SyncState::AuthRequired {
                saw_auth_required = true;
            }
        }
        assert!(saw_auth_required);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "must NOT retry after 401");
    }

    #[tokio::test]
    async fn sse_preserves_split_utf8_chunks_and_falls_back_after_comment_only_eof() {
        // Test 1: Split multi-byte Chinese UTF-8 across two HTTP chunks -> decoded intact
        let msg_json = r#"{"sequence":"21","topic":"message.created","entityId":"m21","payload":{"id":"m21","channelId":"ch-utf8","content":"你好世界液态玻璃"}}"#;
        let full_frame = format!("event: message.created\r\ndata: {msg_json}\r\n\r\n");
        let full_bytes = full_frame.into_bytes();
        // Split right in the middle of a 3-byte UTF-8 Chinese character!
        let split_at = full_bytes
            .windows(3)
            .position(|w| w == "世".as_bytes())
            .unwrap()
            + 1;
        let part1 = full_bytes[..split_at].to_vec();
        let part2 = full_bytes[split_at..].to_vec();

        let sse_calls = Arc::new(AtomicUsize::new(0));
        let poll_calls = Arc::new(AtomicUsize::new(0));
        let sse_calls_ref = Arc::clone(&sse_calls);
        let poll_calls_ref = Arc::clone(&poll_calls);

        let app = Router::new()
            .route(
                "/api/v0/client-bootstrap",
                get(|| async {
                    Json(json!({
                        "cursor": "20",
                        "workspace": { "userId": "u1" },
                        "bots": [],
                        "channels": [{ "id": "ch-utf8", "name": "UTF8", "kind": "bot_dm" }],
                        "spaceContext": { "spaceKind": "personal" }
                    }))
                }),
            )
            .route(
                "/api/v0/events",
                get(move || {
                    let n = sse_calls_ref.fetch_add(1, Ordering::SeqCst);
                    let p1 = part1.clone();
                    let p2 = part2.clone();
                    async move {
                        if n < 2 {
                            // Proxy closes immediately after `: connected\n\n` comment -> MUST count as failure!
                            return Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "text/event-stream")
                                .body(Body::from(": connected\n\n"))
                                .unwrap();
                        }
                        let stream = futures_util::stream::iter(vec![
                            Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(p1)),
                            Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(p2)),
                        ]);
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "text/event-stream")
                            .body(Body::from_stream(stream))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/api/v0/events/poll",
                get(move || {
                    poll_calls_ref.fetch_add(1, Ordering::SeqCst);
                    async { Json(json!({ "events": [] })) }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let storage = Arc::new(StorageManager::new(tmp.path(), &[0x88u8; 32]).unwrap());
        let pk = "9".repeat(64);
        let session = MobileSpaceSession {
            space_partition_key: pk.clone(),
            server_url: format!("http://{addr}"),
            space_kind: MobileSpaceKind::Personal,
            user_id: "u1".to_owned(),
            username: None,
            display_name: None,
            enterprise_id: None,
            enterprise_name: None,
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy: SpaceModelPolicy::personal(),
            has_token: true,
        };
        storage.save_session(&session, Some("tok"), true).unwrap();

        let (proj_tx, mut proj_rx) = broadcast::channel(64);
        let (feed_tx, _feed_rx) = broadcast::channel(64);
        let cancel = CancellationToken::new();
        let engine = SyncEngine::new(
            MobileHttpClient::new("ios", "1.0.0").unwrap(),
            Arc::clone(&storage),
            session,
            fast_config(),
            proj_tx,
            feed_tx,
        );
        let handle = tokio::spawn(engine.run(cancel.clone()));

        let mut saw_poll = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(delta)) =
                tokio::time::timeout(Duration::from_millis(200), proj_rx.recv()).await
            {
                if delta.sync_state == SyncState::LongPollingFallback {
                    saw_poll = true;
                }
                if delta.cursor >= 21 {
                    break;
                }
            }
        }
        cancel.cancel();
        let _ = handle.await;

        assert!(saw_poll, "comment-only EOF must trigger long-poll fallback");
        assert!(poll_calls.load(Ordering::SeqCst) >= 1);
        let part = storage.open_partition(&pk).unwrap();
        let msgs = part.list_channel_messages("ch-utf8").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["content"], "你好世界液态玻璃");
    }
}

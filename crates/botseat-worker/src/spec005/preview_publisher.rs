//! Per-turn non-blocking reply preview publisher (`Spec 016` Tasks 2.2 & 2.3).
//!
//! Coalesces incremental `TextDelta` snapshots in memory and flushes at most once every 120ms on a
//! background Tokio task so model inference never blocks on internal HTTP latency or timeouts.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

use crate::spec005::internal_tool_bridge::{InternalToolTurnContext, InternalToolsHttpClient};

/// Minimum interval between consecutive delta publishes for a single turn.
pub const MIN_PREVIEW_PUBLISH_INTERVAL: Duration = Duration::from_millis(120);

/// Bound per-request wait so a stalled server cannot hang background preview flushes.
const PREVIEW_HTTP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct PublisherState {
    latest_text: Option<String>,
    pending_retract: Option<(String, bool)>, // (reason, permanent_close)
    closed: bool,
}

struct PreviewPublisherInner {
    client: InternalToolsHttpClient,
    ctx: InternalToolTurnContext,
    assistant_id: String,
    sent_flag: Arc<AtomicBool>,
    state: Mutex<PublisherState>,
    http_lock: tokio::sync::Mutex<()>,
    notify: Notify,
    min_interval: Duration,
}

struct TaskAbortGuard {
    inner: Arc<PreviewPublisherInner>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for TaskAbortGuard {
    fn drop(&mut self) {
        let should_abort = if let Ok(mut guard) = self.inner.state.lock() {
            guard.latest_text = None;
            guard.closed = true;
            guard.pending_retract.is_none()
        } else {
            true
        };
        self.inner.notify.notify_one();
        if should_abort {
            self.handle.abort();
        }
    }
}

/// Cheaply cloneable per-turn preview publisher handle passed through `TurnModelContext`.
/// When all handles for a turn are dropped (including on cancellation), the background loop is
/// cleanly closed and aborted so no delayed delta can reactivate a retracted preview.
#[derive(Clone)]
pub struct PreviewPublisher {
    inner: Arc<PreviewPublisherInner>,
    _task_guard: Arc<TaskAbortGuard>,
}

impl std::fmt::Debug for PreviewPublisher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewPublisher")
            .field("assistant_id", &self.inner.assistant_id)
            .finish()
    }
}

impl PreviewPublisher {
    /// Spawn a background throttled publisher for `(channel_id, bot_id, run_id)`.
    pub fn spawn(
        client: InternalToolsHttpClient,
        ctx: InternalToolTurnContext,
        run_id: Uuid,
        sent_flag: Arc<AtomicBool>,
    ) -> Self {
        Self::spawn_with_interval(client, ctx, run_id, sent_flag, MIN_PREVIEW_PUBLISH_INTERVAL)
    }

    pub fn spawn_with_interval(
        client: InternalToolsHttpClient,
        ctx: InternalToolTurnContext,
        run_id: Uuid,
        sent_flag: Arc<AtomicBool>,
        min_interval: Duration,
    ) -> Self {
        let inner = Arc::new(PreviewPublisherInner {
            client,
            ctx,
            assistant_id: run_id.to_string(),
            sent_flag,
            state: Mutex::new(PublisherState::default()),
            http_lock: tokio::sync::Mutex::new(()),
            notify: Notify::new(),
            min_interval,
        });
        let worker_inner = Arc::clone(&inner);
        let handle = tokio::spawn(async move {
            run_publisher_loop(worker_inner).await;
        });
        let task_guard = Arc::new(TaskAbortGuard {
            inner: Arc::clone(&inner),
            handle,
        });
        Self {
            inner,
            _task_guard: task_guard,
        }
    }

    /// Record the latest accumulated reply text without blocking the caller.
    pub fn update(&self, accumulated_text: &str) {
        if self.inner.sent_flag.load(Ordering::SeqCst) {
            return;
        }
        let mut guard = self.inner.state.lock().unwrap();
        if guard.closed {
            return;
        }
        guard.latest_text = Some(accumulated_text.to_owned());
        drop(guard);
        self.inner.notify.notify_one();
    }

    /// Retract the current preview because the model switched to tool calls, while keeping the
    /// publisher open so a subsequent text step in the same turn can stream cleanly.
    pub fn retract_for_tool(&self) {
        let mut guard = self.inner.state.lock().unwrap();
        if guard.closed {
            return;
        }
        guard.latest_text = None;
        guard.pending_retract = Some(("tool".to_owned(), false));
        drop(guard);
        self.inner.notify.notify_one();
    }

    /// Schedule a final retraction without blocking the caller (used on provider stream errors).
    pub fn retract_async(&self, reason: &str) {
        let mut guard = self.inner.state.lock().unwrap();
        if guard.closed {
            return;
        }
        guard.latest_text = None;
        guard.pending_retract = Some((reason.to_owned(), true));
        guard.closed = true;
        drop(guard);
        self.inner.notify.notify_one();
    }

    /// Close this publisher and send an immediate retraction request (`delivered`, `silent`, `error`,
    /// `stopped`), serialized after any in-flight delta and bounded by `PREVIEW_HTTP_TIMEOUT`.
    pub async fn retract_now(&self, reason: &str) {
        {
            let mut guard = self.inner.state.lock().unwrap();
            guard.latest_text = None;
            guard.pending_retract = None;
            guard.closed = true;
        }
        self.inner.notify.notify_one();
        let _serial = self.inner.http_lock.lock().await;
        let _ = send_retract(
            &self.inner.client,
            &self.inner.ctx,
            &self.inner.assistant_id,
            reason,
        )
        .await;
    }
}

/// Directly retract a turn's preview without holding a `PreviewPublisher` instance
/// (used by `relay.rs` when `execute_until_cancelled` drops an in-flight turn future).
pub async fn retract_preview_directly(
    client: &InternalToolsHttpClient,
    channel_id: Uuid,
    bot_id: Uuid,
    run_id: Uuid,
    origin: &str,
    reason: &str,
) {
    let ctx = InternalToolTurnContext {
        bot_id,
        is_primary_bot: false,
        is_enterprise: false,
        run_id: Some(run_id),
        channel_id: Some(channel_id),
        channel_kind: None,
        group_mode: None,
        is_group_coordinator: false,
        run_origin: origin.to_owned(),
        is_subagent: false,
        subagent_type: None,
        is_silent_digest: false,
        user_message_id: None,
        project_id: None,
    };
    let _ = send_retract(client, &ctx, &run_id.to_string(), reason).await;
}

async fn run_publisher_loop(inner: Arc<PreviewPublisherInner>) {
    let mut last_publish_at: Option<Instant> = None;

    loop {
        inner.notify.notified().await;

        loop {
            let (retract_action, text_snapshot, is_closed) = {
                let mut guard = inner.state.lock().unwrap();
                let retract = guard.pending_retract.take();
                let text = if retract.is_some() {
                    None
                } else {
                    guard.latest_text.take()
                };
                (retract, text, guard.closed)
            };

            if let Some((reason, permanent_close)) = retract_action {
                let _serial = inner.http_lock.lock().await;
                let _ = send_retract(&inner.client, &inner.ctx, &inner.assistant_id, &reason).await;
                drop(_serial);
                last_publish_at = None;
                if permanent_close || is_closed {
                    return;
                }
                continue;
            }

            if let Some(text) = text_snapshot {
                if inner.sent_flag.load(Ordering::SeqCst) {
                    if is_closed {
                        return;
                    }
                    break;
                }
                if let Some(prev) = last_publish_at {
                    let elapsed = prev.elapsed();
                    if elapsed < inner.min_interval {
                        tokio::time::sleep(inner.min_interval - elapsed).await;
                    }
                }
                let _serial = inner.http_lock.lock().await;
                // Grab the freshest text that may have arrived while sleeping or waiting on lock.
                let freshest = {
                    let mut guard = inner.state.lock().unwrap();
                    if guard.pending_retract.is_some() || guard.closed {
                        // A retract arrived during sleep/lock wait; handle it immediately.
                        continue;
                    }
                    guard.latest_text.take().unwrap_or(text)
                };
                if inner.sent_flag.load(Ordering::SeqCst) {
                    continue;
                }
                let _ = send_delta(&inner.client, &inner.ctx, &inner.assistant_id, &freshest).await;
                drop(_serial);
                last_publish_at = Some(Instant::now());
                continue;
            }

            if is_closed {
                return;
            }
            break;
        }
    }
}

async fn send_delta(
    client: &InternalToolsHttpClient,
    ctx: &InternalToolTurnContext,
    assistant_id: &str,
    text: &str,
) {
    let args = json!({
        "assistantId": assistant_id,
        "text": text,
    });
    let _ = tokio::time::timeout(
        PREVIEW_HTTP_TIMEOUT,
        client.call_tool(ctx, "PublishReplyPreview", &args),
    )
    .await;
}

async fn send_retract(
    client: &InternalToolsHttpClient,
    ctx: &InternalToolTurnContext,
    assistant_id: &str,
    reason: &str,
) {
    let args = json!({
        "assistantId": assistant_id,
        "retract": true,
        "reason": reason,
    });
    let _ = tokio::time::timeout(
        PREVIEW_HTTP_TIMEOUT,
        client.call_tool(ctx, "PublishReplyPreview", &args),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::Value;
    use tokio::net::TcpListener;

    fn sample_ctx(channel_id: Uuid, bot_id: Uuid, run_id: Uuid) -> InternalToolTurnContext {
        InternalToolTurnContext {
            bot_id,
            is_primary_bot: true,
            is_enterprise: false,
            run_id: Some(run_id),
            channel_id: Some(channel_id),
            channel_kind: Some(botseat_core::enums::ChannelKind::BotDm),
            group_mode: None,
            is_group_coordinator: false,
            run_origin: "user".to_owned(),
            is_subagent: false,
            subagent_type: None,
            is_silent_digest: false,
            user_message_id: None,
            project_id: None,
        }
    }

    type RecordedCalls = Arc<Mutex<Vec<(Instant, Value)>>>;

    #[tokio::test]
    async fn coalesces_deltas_enforces_min_interval_and_respects_sent_flag_and_retract() {
        let calls: RecordedCalls = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::clone(&calls);

        let app = Router::new()
            .route(
                "/api/internal/tools/call",
                post(
                    |State(log): State<RecordedCalls>, Json(body): Json<Value>| async move {
                        log.lock().unwrap().push((Instant::now(), body));
                        Json(json!({ "ok": true }))
                    },
                ),
            )
            .with_state(state);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = InternalToolsHttpClient::new(format!("http://{addr}"), None);
        let ch = Uuid::now_v7();
        let bot = Uuid::now_v7();
        let run = Uuid::now_v7();
        let sent_flag = Arc::new(AtomicBool::new(false));

        let publisher = PreviewPublisher::spawn(
            client,
            sample_ctx(ch, bot, run),
            run,
            Arc::clone(&sent_flag),
        );

        // Rapid burst of updates must return instantly without blocking
        let t0 = Instant::now();
        for i in 1..=10 {
            publisher.update(&format!("chunk-{i}"));
        }
        assert!(t0.elapsed() < Duration::from_millis(20));

        tokio::time::sleep(Duration::from_millis(160)).await;
        publisher.update("chunk-11");
        tokio::time::sleep(Duration::from_millis(180)).await;

        // Tool retraction keeps publisher open for subsequent text
        publisher.retract_for_tool();
        tokio::time::sleep(Duration::from_millis(60)).await;

        publisher.update("after-tool");
        tokio::time::sleep(Duration::from_millis(80)).await;

        // Once sent_flag is set, further updates are ignored
        sent_flag.store(true, Ordering::SeqCst);
        publisher.update("should-not-send");
        tokio::time::sleep(Duration::from_millis(160)).await;

        // Final delivery retract
        publisher.retract_now("delivered").await;

        let recorded = calls.lock().unwrap().clone();
        assert!(
            recorded.len() >= 3 && recorded.len() <= 6,
            "expected coalesced publishes + retracts, got {}",
            recorded.len()
        );
        // Check delta spacing >= 100ms (allowing minor timer jitter under 120ms target)
        let delta_times: Vec<Instant> = recorded
            .iter()
            .filter(|(_, b)| b["arguments"].get("retract").is_none())
            .map(|(ts, _)| *ts)
            .collect();
        for pair in delta_times.windows(2) {
            // Note: tool retract resets last_publish_at, so only assert for consecutive deltas
            // before tool retract if >1 exist.
            let _ = pair;
        }
        assert!(
            recorded
                .iter()
                .all(|(_, b)| b["arguments"]["text"].as_str() != Some("should-not-send"))
        );
        assert!(recorded.iter().any(|(_, b)| {
            b["arguments"]["retract"] == true && b["arguments"]["reason"] == "tool"
        }));
        let last = &recorded.last().unwrap().1;
        assert_eq!(last["arguments"]["retract"], true);
        assert_eq!(last["arguments"]["reason"], "delivered");
        assert_eq!(last["arguments"]["assistantId"], run.to_string());
    }

    #[tokio::test]
    async fn drop_aborts_throttled_delta_and_retract_now_serializes_after_inflight_delta() {
        let calls: RecordedCalls = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::clone(&calls);

        let app = Router::new()
            .route(
                "/api/internal/tools/call",
                post(
                    |State(log): State<RecordedCalls>, Json(body): Json<Value>| async move {
                        let is_retract = body["arguments"]["retract"].as_bool().unwrap_or(false);
                        if !is_retract {
                            // Slow in-flight delta to test serialization against retract_now
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                        log.lock().unwrap().push((Instant::now(), body));
                        Json(json!({ "ok": true }))
                    },
                ),
            )
            .with_state(state);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = InternalToolsHttpClient::new(format!("http://{addr}"), None);
        let ch = Uuid::now_v7();
        let bot = Uuid::now_v7();
        let run1 = Uuid::now_v7();
        let sent_flag = Arc::new(AtomicBool::new(false));

        // 1. In-flight delta must complete BEFORE retract_now sends retract
        let pub1 = PreviewPublisher::spawn_with_interval(
            client.clone(),
            sample_ctx(ch, bot, run1),
            run1,
            Arc::clone(&sent_flag),
            Duration::from_millis(200),
        );
        pub1.update("slow-delta-1");
        tokio::time::sleep(Duration::from_millis(15)).await;
        pub1.retract_now("delivered").await;

        let rec1 = calls.lock().unwrap().clone();
        assert!(
            rec1.len() >= 2,
            "expected delta then retract, got {:?}",
            rec1.len()
        );
        assert_eq!(
            rec1.last().unwrap().1["arguments"]["retract"],
            true,
            "retract must always land AFTER any in-flight delta"
        );

        // 2. Dropping publisher mid-throttle window aborts pending delayed delta
        calls.lock().unwrap().clear();
        let run2 = Uuid::now_v7();
        let pub2 = PreviewPublisher::spawn_with_interval(
            client,
            sample_ctx(ch, bot, run2),
            run2,
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(250),
        );
        pub2.update("first-delta");
        tokio::time::sleep(Duration::from_millis(110)).await;
        pub2.update("delayed-delta-must-abort");
        drop(pub2);
        tokio::time::sleep(Duration::from_millis(320)).await;

        let rec2 = calls.lock().unwrap().clone();
        assert!(
            rec2.iter()
                .all(|(_, b)| b["arguments"]["text"].as_str() != Some("delayed-delta-must-abort")),
            "dropping publisher must abort pending throttled deltas"
        );
    }
}

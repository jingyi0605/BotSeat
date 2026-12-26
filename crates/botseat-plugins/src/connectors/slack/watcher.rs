//! Dual-mode background Slack new-message watcher (`Spec 010.8`):
//! 1. Primary: Slack RTM WebSocket (`rtm.connect` + `tokio-tungstenite` with wire-encoded
//!    `Cookie: d=<xoxd>`). Updates `watch-watermarks.json` on every message so reconnects or
//!    polling fallback never replay or lose messages. Transient RTM errors retry with capped
//!    exponential backoff; ONLY explicit unsupported RTM error codes switch permanently to polling.
//! 2. Automatic Fallback: Bounded Web API cursor polling (`users.conversations` paginated +
//!    paginated `conversations.history` + `conversations.replies` for advancing threads) with:
//!    - Routine-watched `priority_channels` polled FIRST on every tick (never starved behind noisy channels)
//!    - Global token-bucket rate pacing (`<= 40 req/min` default across discovery + history + replies)
//!    - First-sight cold seeding for newly discovered channels beyond the initial batch so early
//!      messages arriving after discovery are never swallowed
//!    - Persisted secret-free per-channel & per-thread watermarks (`watch-watermarks.json`).
//! 3. Immediate expired-session detection: stops futile retries and signals `SlackInboundEvents`
//!    so Worker transitions the connection to `needs_auth`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use zeroize::Zeroizing;

use crate::connectors::slack::client::{
    SlackApiClient, SlackApiError, SlackWorkspaceInfo, decode_d_cookie_value,
};
use crate::connectors::slack::inbound_events::{
    SlackInboundEvents, SlackIncomingEvent, slack_message_event_id,
};

const IGNORED_MESSAGE_SUBTYPES: &[&str] = &[
    "message_changed",
    "message_deleted",
    "message_replied",
    "tombstone",
    "channel_posting_permissions",
    "channel_join",
    "channel_leave",
    "channel_topic",
    "channel_purpose",
    "channel_name",
    "channel_archive",
    "channel_unarchive",
    "group_join",
    "group_leave",
    "group_topic",
    "group_purpose",
    "group_name",
    "pinned_item",
    "unpinned_item",
    "ekm_access_denied",
];

/// Default global API call budget across all polling endpoints (discovery + history + replies)
/// to stay comfortably inside Slack Tier-3 (~50 req/min) limits.
pub const DEFAULT_POLL_MAX_REQ_PER_MIN: u32 = 40;

const MAX_DISCOVERY_PAGES: usize = 10;
const MAX_HISTORY_PAGES_PER_TICK: usize = 10;
const MAX_REPLIES_PAGES_PER_TICK: usize = 5;
const MAX_CHANNELS_PER_POLL_TICK: usize = 8;
const MAX_RECENT_NON_PRIORITY_PER_TICK: usize = 4;
const MIN_ROUND_ROBIN_SLOTS_PER_TICK: usize = 2;
const MAX_TOTAL_TRACKED_THREADS: usize = 500;
const CHANNEL_REFRESH_EVERY_TICKS: u64 = 8;
const THREAD_RECHECK_EVERY_TICKS: u64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlackWatcherMode {
    Starting,
    RtmWebSocket,
    Polling,
    SessionExpired,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackWatcherStatus {
    pub mode: SlackWatcherMode,
    pub session_health: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expired_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<SlackWorkspaceInfo>,
    pub watched_channels: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_event_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl Default for SlackWatcherStatus {
    fn default() -> Self {
        Self {
            mode: SlackWatcherMode::Starting,
            session_health: "starting".to_owned(),
            expired_reason: None,
            workspace: None,
            watched_channels: 0,
            last_event_at: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WatchWatermarks {
    /// Map of `channel_id -> latest_seen_ts` (no secrets, no message bodies).
    channels: BTreeMap<String, String>,
    /// Map of `"channel_id:thread_ts" -> latest_reply_ts` (no secrets, no message bodies).
    #[serde(default)]
    threads: BTreeMap<String, String>,
}

impl WatchWatermarks {
    fn record_channel_ts(&mut self, channel_id: &str, ts: &str) -> bool {
        if channel_id.is_empty() || ts.is_empty() {
            return false;
        }
        let update = self
            .channels
            .get(channel_id)
            .is_none_or(|prev| slack_ts_cmp(ts, prev).is_gt());
        if update {
            self.channels.insert(channel_id.to_owned(), ts.to_owned());
        }
        update
    }

    fn record_thread_ts(&mut self, channel_id: &str, thread_ts: &str, reply_ts: &str) -> bool {
        if channel_id.is_empty() || thread_ts.is_empty() || reply_ts.is_empty() {
            return false;
        }
        let key = format!("{channel_id}:{thread_ts}");
        let update = self
            .threads
            .get(&key)
            .is_none_or(|prev| slack_ts_cmp(reply_ts, prev).is_gt());
        if update {
            self.threads.insert(key, reply_ts.to_owned());
            if self.threads.len() > MAX_TOTAL_TRACKED_THREADS
                && let Some(oldest_key) = self
                    .threads
                    .iter()
                    .min_by(|a, b| slack_ts_cmp(a.1, b.1))
                    .map(|(k, _)| k.clone())
            {
                self.threads.remove(&oldest_key);
            }
        }
        update
    }
}

/// Global token-bucket rate pacer shared across all polling Slack Web API calls
/// (`users.conversations`, `conversations.history`, `conversations.replies`) so sustained
/// throughput never exceeds `max_req_per_min` (default 40 req/min).
struct SlackRatePacer {
    max_tokens: f64,
    tokens: f64,
    refill_per_sec: f64,
    last_refill: Instant,
    unlimited: bool,
}

impl SlackRatePacer {
    fn new(max_req_per_min: u32) -> Self {
        if max_req_per_min == 0 {
            return Self {
                max_tokens: 1.0,
                tokens: 1.0,
                refill_per_sec: 1.0,
                last_refill: Instant::now(),
                unlimited: true,
            };
        }
        let burst = (max_req_per_min / 6).clamp(2, 8) as f64;
        Self {
            max_tokens: burst,
            tokens: burst,
            refill_per_sec: (max_req_per_min as f64) / 60.0,
            last_refill: Instant::now(),
            unlimited: false,
        }
    }

    async fn acquire(&mut self, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
        if self.unlimited {
            return !*shutdown_rx.borrow();
        }
        loop {
            if *shutdown_rx.borrow() {
                return false;
            }
            let now = Instant::now();
            let elapsed = now.duration_since(self.last_refill).as_secs_f64();
            self.last_refill = now;
            self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.max_tokens);
            if self.tokens >= 1.0 {
                self.tokens -= 1.0;
                return true;
            }
            let needed = 1.0 - self.tokens;
            let wait_secs = (needed / self.refill_per_sec).max(0.01);
            if sleep_or_shutdown(Duration::from_secs_f64(wait_secs), shutdown_rx).await {
                return false;
            }
        }
    }
}

/// Returns true ONLY when a Slack `rtm.connect` error code explicitly indicates RTM is disabled or
/// unsupported for this workspace/token type. Transient network/5xx errors return false so RTM
/// retries with exponential backoff.
pub fn is_rtm_permanently_unsupported_code(code: &str) -> bool {
    matches!(
        code.trim().to_ascii_lowercase().as_str(),
        "not_allowed_token_type"
            | "rtm_not_allowed"
            | "method_deprecated"
            | "enterprise_is_restricted"
            | "feature_not_enabled"
    )
}

pub struct SlackWatcherHandle {
    pub status: Arc<RwLock<SlackWatcherStatus>>,
    priority_channels: Arc<RwLock<Vec<String>>>,
    shutdown_tx: watch::Sender<bool>,
}

impl SlackWatcherHandle {
    pub fn snapshot(&self) -> SlackWatcherStatus {
        self.status.read().expect("watcher status").clone()
    }

    /// Update the list of routine-watched Slack channel/DM IDs prioritized in polling fallback.
    pub fn set_priority_channels(&self, channels: Vec<String>) {
        let mut seen = BTreeSet::new();
        let deduped: Vec<String> = channels
            .into_iter()
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty() && seen.insert(c.clone()))
            .take(50)
            .collect();
        *self.priority_channels.write().expect("priority channels") = deduped;
    }

    pub fn mark_session_expired(&self, reason: &str, inbound: &SlackInboundEvents) {
        {
            let mut st = self.status.write().expect("watcher status");
            st.mode = SlackWatcherMode::SessionExpired;
            st.session_health = "expired".to_owned();
            st.expired_reason = Some(reason.to_owned());
            st.last_error = Some(format!("slack_session_expired:{reason}"));
        }
        inbound.mark_session_expired(reason.to_owned());
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

pub fn spawn_slack_watcher(
    client: SlackApiClient,
    inbound: Arc<SlackInboundEvents>,
    state_dir: PathBuf,
    poll_interval: Duration,
) -> SlackWatcherHandle {
    // Production poll intervals (>= 1s) enforce the global 40 req/min Tier-3 budget;
    // sub-second poll intervals used in fast mock tests default to unlimited unless explicitly
    // tested via `spawn_slack_watcher_with_budget`.
    let max_req_per_min = if poll_interval >= Duration::from_secs(1) {
        DEFAULT_POLL_MAX_REQ_PER_MIN
    } else {
        0
    };
    spawn_slack_watcher_with_budget(client, inbound, state_dir, poll_interval, max_req_per_min)
}

pub fn spawn_slack_watcher_with_budget(
    client: SlackApiClient,
    inbound: Arc<SlackInboundEvents>,
    state_dir: PathBuf,
    poll_interval: Duration,
    max_req_per_min: u32,
) -> SlackWatcherHandle {
    let status = Arc::new(RwLock::new(SlackWatcherStatus::default()));
    let priority_channels = Arc::new(RwLock::new(Vec::new()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let st_clone = Arc::clone(&status);
    let prio_clone = Arc::clone(&priority_channels);
    tokio::spawn(async move {
        run_watcher_loop(
            client,
            inbound,
            state_dir,
            poll_interval,
            max_req_per_min,
            prio_clone,
            st_clone,
            shutdown_rx,
        )
        .await;
    });

    SlackWatcherHandle {
        status,
        priority_channels,
        shutdown_tx,
    }
}

struct PollingState {
    watched_ids: Vec<String>,
    channel_types: BTreeMap<String, String>,
    channel_latest_hints: BTreeMap<String, String>,
    recently_active: BTreeMap<String, i64>,
    priority_cursor: usize,
    rotation_cursor: usize,
    tick_count: u64,
}

impl PollingState {
    fn new() -> Self {
        Self {
            watched_ids: Vec::new(),
            channel_types: BTreeMap::new(),
            channel_latest_hints: BTreeMap::new(),
            recently_active: BTreeMap::new(),
            priority_cursor: 0,
            rotation_cursor: 0,
            tick_count: 0,
        }
    }

    /// Prioritize routine-configured priority channels first so quiet watched channels
    /// (e.g. `#incidents`) are NEVER starved behind noisy channels, while reserving at least
    /// `MIN_ROUND_ROBIN_SLOTS_PER_TICK` round-robin slots when non-priority channels exist so
    /// remaining channels are never starved even with `>= MAX_CHANNELS_PER_POLL_TICK` priority
    /// channels, keeping each tick bounded by `MAX_CHANNELS_PER_POLL_TICK`.
    fn select_channels_for_tick(&mut self, priority_channels: &[String]) -> Vec<String> {
        let mut selected = Vec::new();
        let mut selected_set = BTreeSet::new();

        let mut deduped_prio = Vec::new();
        let mut prio_set = BTreeSet::new();
        for cid in priority_channels {
            if prio_set.insert(cid.as_str()) {
                deduped_prio.push(cid.clone());
            }
        }

        let non_priority_count = self
            .watched_ids
            .iter()
            .filter(|cid| !prio_set.contains(cid.as_str()))
            .count();

        if deduped_prio.len() + non_priority_count <= MAX_CHANNELS_PER_POLL_TICK {
            for cid in deduped_prio {
                if selected_set.insert(cid.clone()) {
                    selected.push(cid);
                }
            }
            for cid in &self.watched_ids {
                if selected_set.insert(cid.clone()) {
                    selected.push(cid.clone());
                }
            }
            return selected;
        }

        // Reserve 1-2 round-robin slots per tick whenever non-priority channels exist.
        let rr_reserve = non_priority_count.min(MIN_ROUND_ROBIN_SLOTS_PER_TICK);
        let priority_budget = MAX_CHANNELS_PER_POLL_TICK.saturating_sub(rr_reserve);

        // 1. Poll routine-configured priority channels first (all of them if within budget;
        //    otherwise rotate fairly across ticks while keeping per-tick requests bounded).
        if deduped_prio.len() <= priority_budget {
            for cid in deduped_prio {
                if selected_set.insert(cid.clone()) {
                    selected.push(cid);
                }
            }
        } else if priority_budget > 0 {
            let ptotal = deduped_prio.len();
            let start = self.priority_cursor % ptotal;
            for i in 0..priority_budget {
                let cid = &deduped_prio[(start + i) % ptotal];
                if selected_set.insert(cid.clone()) {
                    selected.push(cid.clone());
                }
            }
            self.priority_cursor = (start + priority_budget) % ptotal;
        }

        // 2. Fill remaining slots before the round-robin reserve with recently active channels
        let recent_cap_target = MAX_CHANNELS_PER_POLL_TICK.saturating_sub(rr_reserve);
        let mut active_pairs: Vec<(&String, i64)> = self
            .recently_active
            .iter()
            .filter(|(cid, _)| {
                self.channel_types.contains_key(*cid)
                    && !selected_set.contains(*cid)
                    && !prio_set.contains(cid.as_str())
            })
            .map(|(cid, &ts)| (cid, ts))
            .collect();
        active_pairs.sort_by(|a, b| b.1.cmp(&a.1));
        for (cid, _) in active_pairs
            .into_iter()
            .take(MAX_RECENT_NON_PRIORITY_PER_TICK)
        {
            if selected.len() >= recent_cap_target {
                break;
            }
            if selected_set.insert(cid.clone()) {
                selected.push(cid.clone());
            }
        }

        // 3. Round-robin rotate remaining non-priority joined channels across ticks
        let total = self.watched_ids.len();
        if total > 0 {
            let mut scanned = 0usize;
            while selected.len() < MAX_CHANNELS_PER_POLL_TICK && scanned < total {
                let idx = (self.rotation_cursor + scanned) % total;
                let cid = &self.watched_ids[idx];
                if !prio_set.contains(cid.as_str()) && selected_set.insert(cid.clone()) {
                    selected.push(cid.clone());
                }
                scanned += 1;
            }
            self.rotation_cursor = (self.rotation_cursor + scanned) % total;
        }
        selected
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_watcher_loop(
    client: SlackApiClient,
    inbound: Arc<SlackInboundEvents>,
    state_dir: PathBuf,
    poll_interval: Duration,
    max_req_per_min: u32,
    priority_channels: Arc<RwLock<Vec<String>>>,
    status: Arc<RwLock<SlackWatcherStatus>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    // 1. Authenticate and discover self user_id + team metadata
    let workspace = loop {
        if *shutdown_rx.borrow() {
            set_mode(&status, SlackWatcherMode::Stopped);
            return;
        }
        match client.auth_test().await {
            Ok(ws) => {
                let mut st = status.write().expect("watcher status");
                st.workspace = Some(ws.clone());
                st.session_health = "valid".to_owned();
                st.last_error = None;
                break ws;
            }
            Err(SlackApiError::SessionExpired { reason }) => {
                mark_expired(&status, &inbound, &reason);
                return;
            }
            Err(SlackApiError::RateLimited { retry_after_secs }) => {
                if sleep_or_shutdown(
                    Duration::from_secs(retry_after_secs.max(1)),
                    &mut shutdown_rx,
                )
                .await
                {
                    set_mode(&status, SlackWatcherMode::Stopped);
                    return;
                }
            }
            Err(err) => {
                {
                    let mut st = status.write().expect("watcher status");
                    st.last_error = Some(err.to_core_error().message().to_owned());
                }
                if sleep_or_shutdown(Duration::from_secs(5), &mut shutdown_rx).await {
                    set_mode(&status, SlackWatcherMode::Stopped);
                    return;
                }
            }
        }
    };

    let wm_path = state_dir.join("watch-watermarks.json");
    let mut watermarks = load_watermarks(&wm_path);
    let mut poll_state = PollingState::new();
    let mut pacer = SlackRatePacer::new(max_req_per_min);
    let team_id_opt = if workspace.team_id.is_empty() {
        None
    } else {
        Some(workspace.team_id.as_str())
    };

    if let Ok((ids, types, hints)) =
        discover_joined_channels(&client, team_id_opt, &mut pacer, &mut shutdown_rx).await
    {
        poll_state.watched_ids = ids;
        poll_state.channel_types = types;
        poll_state.channel_latest_hints = hints;
        let mut st = status.write().expect("watcher status");
        st.watched_channels = poll_state.watched_ids.len();
    }
    if inbound.session_expired_reason().is_some() {
        return;
    }

    // 2. Try RTM WebSocket first; ONLY switch permanently to polling on explicit unsupported codes.
    let mut rtm_consecutive_failures = 0u32;
    let mut permanent_polling = false;

    while !*shutdown_rx.borrow() {
        if inbound.session_expired_reason().is_some() {
            return;
        }
        if !permanent_polling {
            match client.rtm_connect().await {
                Ok(rtm) => {
                    set_mode(&status, SlackWatcherMode::RtmWebSocket);
                    match run_rtm_session(
                        &rtm.url,
                        &client,
                        &workspace,
                        &mut poll_state.channel_types,
                        &mut watermarks,
                        &wm_path,
                        &inbound,
                        &status,
                        &mut shutdown_rx,
                    )
                    .await
                    {
                        RtmExit::Shutdown => {
                            set_mode(&status, SlackWatcherMode::Stopped);
                            return;
                        }
                        RtmExit::SessionExpired(reason) => {
                            mark_expired(&status, &inbound, &reason);
                            return;
                        }
                        RtmExit::Disconnected {
                            err_msg,
                            received_any_frame,
                        } => {
                            if received_any_frame {
                                rtm_consecutive_failures = 0;
                            } else {
                                rtm_consecutive_failures =
                                    rtm_consecutive_failures.saturating_add(1);
                            }
                            {
                                let mut st = status.write().expect("watcher status");
                                st.last_error = err_msg;
                            }
                            let backoff =
                                rtm_retry_backoff(rtm_consecutive_failures, poll_interval);
                            if sleep_or_shutdown(backoff, &mut shutdown_rx).await {
                                set_mode(&status, SlackWatcherMode::Stopped);
                                return;
                            }
                        }
                    }
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    mark_expired(&status, &inbound, &reason);
                    return;
                }
                Err(SlackApiError::RateLimited { retry_after_secs }) => {
                    if sleep_or_shutdown(
                        Duration::from_secs(retry_after_secs.max(1)),
                        &mut shutdown_rx,
                    )
                    .await
                    {
                        set_mode(&status, SlackWatcherMode::Stopped);
                        return;
                    }
                }
                Err(SlackApiError::ApiError { code, .. })
                    if is_rtm_permanently_unsupported_code(&code) =>
                {
                    permanent_polling = true;
                }
                Err(err) => {
                    rtm_consecutive_failures = rtm_consecutive_failures.saturating_add(1);
                    {
                        let mut st = status.write().expect("watcher status");
                        st.last_error = Some(err.to_core_error().message().to_owned());
                    }
                    let backoff = rtm_retry_backoff(rtm_consecutive_failures, poll_interval);
                    if sleep_or_shutdown(backoff, &mut shutdown_rx).await {
                        set_mode(&status, SlackWatcherMode::Stopped);
                        return;
                    }
                }
            }
        }

        if permanent_polling {
            set_mode(&status, SlackWatcherMode::Polling);
            run_polling_loop(
                &client,
                &workspace,
                &wm_path,
                &mut watermarks,
                &mut poll_state,
                &mut pacer,
                &priority_channels,
                poll_interval,
                &inbound,
                &status,
                &mut shutdown_rx,
            )
            .await;
            return;
        }
    }

    set_mode(&status, SlackWatcherMode::Stopped);
}

fn rtm_retry_backoff(failures: u32, poll_interval: Duration) -> Duration {
    let base = match failures {
        0 | 1 => Duration::from_secs(1),
        2 => Duration::from_secs(2),
        3 => Duration::from_secs(5),
        4 => Duration::from_secs(10),
        _ => Duration::from_secs(30),
    };
    if poll_interval < Duration::from_secs(1) {
        poll_interval.max(Duration::from_millis(25))
    } else {
        base
    }
}

enum RtmExit {
    Shutdown,
    SessionExpired(String),
    Disconnected {
        err_msg: Option<String>,
        received_any_frame: bool,
    },
}

#[allow(clippy::too_many_arguments)]
async fn run_rtm_session(
    ws_url: &str,
    client: &SlackApiClient,
    workspace: &SlackWorkspaceInfo,
    channel_types: &mut BTreeMap<String, String>,
    watermarks: &mut WatchWatermarks,
    wm_path: &Path,
    inbound: &Arc<SlackInboundEvents>,
    status: &Arc<RwLock<SlackWatcherStatus>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> RtmExit {
    let mut req = match ws_url.into_client_request() {
        Ok(r) => r,
        Err(e) => {
            return RtmExit::Disconnected {
                err_msg: Some(format!("Invalid RTM URL: {e}")),
                received_any_frame: false,
            };
        }
    };
    if let Ok(cookie_hdr) =
        HeaderValue::from_str(&format!("d={}", client.credentials().xoxd.as_str()))
    {
        req.headers_mut().insert("Cookie", cookie_hdr);
    }
    let (mut ws_stream, _) = match tokio_tungstenite::connect_async(req).await {
        Ok(pair) => pair,
        Err(e) => {
            return RtmExit::Disconnected {
                err_msg: Some(format!("RTM WebSocket connect failed: {e}")),
                received_any_frame: false,
            };
        }
    };

    let mut ping_interval = tokio::time::interval(Duration::from_secs(25));
    let mut ping_id = 1u64;
    let mut received_any_frame = false;

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                let _ = ws_stream.close(None).await;
                return RtmExit::Shutdown;
            }
            _ = ping_interval.tick() => {
                ping_id = ping_id.saturating_add(1);
                let ping = json!({"id": ping_id, "type": "ping"}).to_string();
                if ws_stream.send(WsMessage::Text(ping.into())).await.is_err() {
                    return RtmExit::Disconnected {
                        err_msg: Some("RTM ping send failed".to_owned()),
                        received_any_frame,
                    };
                }
            }
            frame = ws_stream.next() => {
                match frame {
                    Some(Ok(WsMessage::Text(txt))) => {
                        received_any_frame = true;
                        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
                            continue;
                        };
                        let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
                        match ev_type {
                            "error" => {
                                let code = val
                                    .get("error")
                                    .and_then(|e| e.get("msg").or_else(|| e.get("code")))
                                    .and_then(|v| v.as_str().map(str::to_owned).or_else(|| v.as_i64().map(|n| n.to_string())))
                                    .unwrap_or_else(|| "rtm_error".to_owned());
                                if crate::connectors::slack::client::is_slack_session_expired_code(&code) {
                                    return RtmExit::SessionExpired(code);
                                }
                            }
                            "goodbye" => {
                                return RtmExit::Disconnected {
                                    err_msg: None,
                                    received_any_frame,
                                };
                            }
                            "message" => {
                                let mut wm_changed = false;
                                if let (Some(cid), Some(ts)) = (
                                    val.get("channel").and_then(Value::as_str),
                                    val.get("ts").and_then(Value::as_str),
                                ) {
                                    if watermarks.record_channel_ts(cid, ts) {
                                        wm_changed = true;
                                    }
                                    if let Some(tts) = val.get("thread_ts").and_then(Value::as_str)
                                        && tts != ts
                                        && watermarks.record_thread_ts(cid, tts, ts)
                                    {
                                        wm_changed = true;
                                    }
                                }
                                if wm_changed {
                                    save_watermarks_async(wm_path.to_path_buf(), watermarks.clone()).await;
                                }
                                if let Some(ev) = normalize_slack_message(
                                    &val,
                                    workspace,
                                    channel_types,
                                ) {
                                    let creds = client.credentials();
                                    let decoded_d = Zeroizing::new(decode_d_cookie_value(creds.xoxd.as_str()));
                                    let pushed = inbound.push(
                                        ev,
                                        &[creds.xoxc.as_str(), creds.xoxd.as_str(), decoded_d.as_str()],
                                    );
                                    if pushed {
                                        let mut st = status.write().expect("watcher status");
                                        st.last_event_at = Some(Utc::now().to_rfc3339());
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(WsMessage::Ping(payload))) => {
                        received_any_frame = true;
                        let _ = ws_stream.send(WsMessage::Pong(payload)).await;
                    }
                    Some(Ok(WsMessage::Close(_))) | None => {
                        return RtmExit::Disconnected {
                            err_msg: None,
                            received_any_frame,
                        };
                    }
                    Some(Err(e)) => {
                        return RtmExit::Disconnected {
                            err_msg: Some(format!("RTM stream error: {e}")),
                            received_any_frame,
                        };
                    }
                    _ => {}
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_polling_loop(
    client: &SlackApiClient,
    workspace: &SlackWorkspaceInfo,
    wm_path: &Path,
    watermarks: &mut WatchWatermarks,
    poll_state: &mut PollingState,
    pacer: &mut SlackRatePacer,
    priority_channels: &Arc<RwLock<Vec<String>>>,
    poll_interval: Duration,
    inbound: &Arc<SlackInboundEvents>,
    status: &Arc<RwLock<SlackWatcherStatus>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    let team_id_opt = if workspace.team_id.is_empty() {
        None
    } else {
        Some(workspace.team_id.as_str())
    };

    loop {
        if *shutdown_rx.borrow() {
            set_mode(status, SlackWatcherMode::Stopped);
            return;
        }
        if inbound.session_expired_reason().is_some() {
            return;
        }

        // Refresh joined channels periodically via paginated `users.conversations`
        let mut wm_dirty = false;
        if poll_state.watched_ids.is_empty()
            || poll_state.tick_count % CHANNEL_REFRESH_EVERY_TICKS == 0
        {
            match discover_joined_channels(client, team_id_opt, pacer, shutdown_rx).await {
                Ok((ids, types, hints)) => {
                    poll_state.watched_ids = ids;
                    poll_state.channel_types = types;
                    poll_state.channel_latest_hints = hints;
                    let mut st = status.write().expect("watcher status");
                    st.watched_channels = poll_state.watched_ids.len();
                    st.last_error = None;
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    mark_expired(status, inbound, &reason);
                    return;
                }
                Err(SlackApiError::RateLimited { retry_after_secs }) => {
                    if sleep_or_shutdown(Duration::from_secs(retry_after_secs.max(1)), shutdown_rx)
                        .await
                    {
                        set_mode(status, SlackWatcherMode::Stopped);
                        return;
                    }
                    continue;
                }
                Err(err) => {
                    {
                        let mut st = status.write().expect("watcher status");
                        st.last_error = Some(err.to_core_error().message().to_owned());
                    }
                    if sleep_or_shutdown(poll_interval, shutdown_rx).await {
                        set_mode(status, SlackWatcherMode::Stopped);
                        return;
                    }
                    continue;
                }
            }
        }

        let prio_snapshot = priority_channels.read().expect("priority channels").clone();
        let batch_channels = poll_state.select_channels_for_tick(&prio_snapshot);

        // First-sight cold seeding for newly discovered channels that will NOT be polled on this
        // tick: seed their watermark immediately at discovery time so early messages arriving after
        // discovery are NEVER dropped when their rotation turn arrives later!
        let batch_set: BTreeSet<&str> = batch_channels.iter().map(String::as_str).collect();
        let discovery_now_ts = format!("{}.000000", Utc::now().timestamp());
        for cid in &poll_state.watched_ids {
            if !batch_set.contains(cid.as_str()) && !watermarks.channels.contains_key(cid) {
                let seed_ts = poll_state
                    .channel_latest_hints
                    .get(cid)
                    .cloned()
                    .unwrap_or_else(|| discovery_now_ts.clone());
                watermarks.channels.insert(cid.clone(), seed_ts);
                wm_dirty = true;
            }
        }

        let recheck_tracked_threads = poll_interval < Duration::from_secs(1)
            || poll_state.tick_count % THREAD_RECHECK_EVERY_TICKS == 0;
        poll_state.tick_count = poll_state.tick_count.saturating_add(1);

        for cid in batch_channels {
            if *shutdown_rx.borrow() {
                set_mode(status, SlackWatcherMode::Stopped);
                return;
            }

            let existing_wm = watermarks.channels.get(&cid).cloned();
            if let Some(prev_ts) = existing_wm {
                // Paginate conversations.history while has_more == true before advancing watermark!
                let mut cursor: Option<String> = None;
                let mut all_msgs: Vec<Value> = Vec::new();
                let mut fetch_ok = true;

                for _ in 0..MAX_HISTORY_PAGES_PER_TICK {
                    if !pacer.acquire(shutdown_rx).await {
                        set_mode(status, SlackWatcherMode::Stopped);
                        return;
                    }
                    match client
                        .conversations_history(&cid, 50, cursor.as_deref(), Some(&prev_ts), None)
                        .await
                    {
                        Ok(hist) => {
                            if let Some(arr) = hist.get("messages").and_then(Value::as_array) {
                                all_msgs.extend(arr.iter().cloned());
                            }
                            let has_more = hist
                                .get("has_more")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            let next_cur = hist
                                .get("response_metadata")
                                .and_then(|m| m.get("next_cursor"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned);
                            if has_more && let Some(nc) = next_cur {
                                cursor = Some(nc);
                            } else {
                                break;
                            }
                        }
                        Err(SlackApiError::SessionExpired { reason }) => {
                            mark_expired(status, inbound, &reason);
                            return;
                        }
                        Err(SlackApiError::RateLimited { retry_after_secs }) => {
                            fetch_ok = false;
                            if sleep_or_shutdown(
                                Duration::from_secs(retry_after_secs.max(1)),
                                shutdown_rx,
                            )
                            .await
                            {
                                set_mode(status, SlackWatcherMode::Stopped);
                                return;
                            }
                            break;
                        }
                        Err(_) => {
                            fetch_ok = false;
                            break;
                        }
                    }
                }

                if !fetch_ok {
                    continue;
                }

                all_msgs.sort_by(|a, b| {
                    let ta = a.get("ts").and_then(Value::as_str).unwrap_or("");
                    let tb = b.get("ts").and_then(Value::as_str).unwrap_or("");
                    slack_ts_cmp(ta, tb)
                });

                let mut max_ts = prev_ts.clone();
                let mut threads_to_check: BTreeSet<String> = BTreeSet::new();

                for mut msg in all_msgs {
                    let ts = msg
                        .get("ts")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    if ts.is_empty() {
                        continue;
                    }
                    // Poll threads immediately whenever reply_count/latest_reply advanced
                    let reply_count = msg.get("reply_count").and_then(Value::as_u64).unwrap_or(0);
                    if reply_count > 0 {
                        let parent_ts = msg
                            .get("thread_ts")
                            .and_then(Value::as_str)
                            .unwrap_or(&ts)
                            .to_owned();
                        let latest_reply = msg
                            .get("latest_reply")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let key = format!("{cid}:{parent_ts}");
                        let needs_check = watermarks.threads.get(&key).is_none_or(|prev| {
                            latest_reply.is_empty() || slack_ts_cmp(latest_reply, prev).is_gt()
                        });
                        if needs_check {
                            threads_to_check.insert(parent_ts);
                        }
                    }

                    if slack_ts_cmp(&ts, &prev_ts).is_le() {
                        continue;
                    }
                    if slack_ts_cmp(&ts, &max_ts).is_gt() {
                        max_ts = ts.clone();
                    }
                    if let Some(obj) = msg.as_object_mut() {
                        obj.insert("channel".to_owned(), json!(cid));
                    }
                    if let Some(ev) =
                        normalize_slack_message(&msg, workspace, &poll_state.channel_types)
                    {
                        let creds = client.credentials();
                        let decoded_d = Zeroizing::new(decode_d_cookie_value(creds.xoxd.as_str()));
                        if inbound.push(
                            ev,
                            &[creds.xoxc.as_str(), creds.xoxd.as_str(), decoded_d.as_str()],
                        ) {
                            poll_state
                                .recently_active
                                .insert(cid.clone(), Utc::now().timestamp());
                            let mut st = status.write().expect("watcher status");
                            st.last_event_at = Some(Utc::now().to_rfc3339());
                        }
                    }
                }

                // Recheck at most 1 older tracked thread per channel on a slower cadence (~60s)
                // so old threads still catch replies without multiplying API traffic.
                if recheck_tracked_threads {
                    let prefix = format!("{cid}:");
                    if let Some((latest_tts, _)) = watermarks
                        .threads
                        .iter()
                        .filter_map(|(k, v)| {
                            k.strip_prefix(&prefix)
                                .map(|tts| (tts.to_owned(), v.clone()))
                        })
                        .max_by(|a, b| slack_ts_cmp(&a.1, &b.1))
                    {
                        threads_to_check.insert(latest_tts);
                    }
                }

                for thread_ts in threads_to_check {
                    match poll_thread_replies(
                        client,
                        workspace,
                        &cid,
                        &thread_ts,
                        watermarks,
                        &poll_state.channel_types,
                        pacer,
                        shutdown_rx,
                        inbound,
                        status,
                    )
                    .await
                    {
                        Ok(changed) => {
                            if changed {
                                wm_dirty = true;
                                poll_state
                                    .recently_active
                                    .insert(cid.clone(), Utc::now().timestamp());
                            }
                        }
                        Err(SlackApiError::SessionExpired { reason }) => {
                            mark_expired(status, inbound, &reason);
                            return;
                        }
                        Err(SlackApiError::RateLimited { retry_after_secs }) => {
                            if sleep_or_shutdown(
                                Duration::from_secs(retry_after_secs.max(1)),
                                shutdown_rx,
                            )
                            .await
                            {
                                set_mode(status, SlackWatcherMode::Stopped);
                                return;
                            }
                            break;
                        }
                        Err(_) => {}
                    }
                }

                // Advance channel watermark ONLY after full paginated history processing
                if max_ts != prev_ts {
                    watermarks.channels.insert(cid, max_ts);
                    wm_dirty = true;
                }
            } else {
                // Cold discovery for channels in the initial batch: seed exact watermark + recent
                // thread watermarks without replaying old history.
                if !pacer.acquire(shutdown_rx).await {
                    set_mode(status, SlackWatcherMode::Stopped);
                    return;
                }
                match client
                    .conversations_history(&cid, 10, None, None, None)
                    .await
                {
                    Ok(hist) => {
                        let mut msgs = hist
                            .get("messages")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        msgs.sort_by(|a, b| {
                            let ta = a.get("ts").and_then(Value::as_str).unwrap_or("");
                            let tb = b.get("ts").and_then(Value::as_str).unwrap_or("");
                            slack_ts_cmp(ta, tb)
                        });
                        for m in &msgs {
                            if m.get("reply_count").and_then(Value::as_u64).unwrap_or(0) > 0
                                && let Some(tts) = m
                                    .get("thread_ts")
                                    .or_else(|| m.get("ts"))
                                    .and_then(Value::as_str)
                                && let Some(lr) = m.get("latest_reply").and_then(Value::as_str)
                            {
                                watermarks.record_thread_ts(&cid, tts, lr);
                            }
                        }
                        let seed_ts = msgs
                            .last()
                            .and_then(|m| m.get("ts"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{}.000000", Utc::now().timestamp()));
                        watermarks.channels.insert(cid, seed_ts);
                        wm_dirty = true;
                    }
                    Err(SlackApiError::SessionExpired { reason }) => {
                        mark_expired(status, inbound, &reason);
                        return;
                    }
                    Err(SlackApiError::RateLimited { retry_after_secs }) => {
                        if sleep_or_shutdown(
                            Duration::from_secs(retry_after_secs.max(1)),
                            shutdown_rx,
                        )
                        .await
                        {
                            set_mode(status, SlackWatcherMode::Stopped);
                            return;
                        }
                    }
                    Err(_) => {}
                }
            }
        }

        if wm_dirty {
            save_watermarks_async(wm_path.to_path_buf(), watermarks.clone()).await;
        }

        if sleep_or_shutdown(poll_interval, shutdown_rx).await {
            set_mode(status, SlackWatcherMode::Stopped);
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn poll_thread_replies(
    client: &SlackApiClient,
    workspace: &SlackWorkspaceInfo,
    channel_id: &str,
    thread_ts: &str,
    watermarks: &mut WatchWatermarks,
    channel_types: &BTreeMap<String, String>,
    pacer: &mut SlackRatePacer,
    shutdown_rx: &mut watch::Receiver<bool>,
    inbound: &Arc<SlackInboundEvents>,
    status: &Arc<RwLock<SlackWatcherStatus>>,
) -> Result<bool, SlackApiError> {
    let key = format!("{channel_id}:{thread_ts}");
    let prev_reply_ts = watermarks.threads.get(&key).cloned();

    let mut cursor: Option<String> = None;
    let mut all_replies: Vec<Value> = Vec::new();
    for _ in 0..MAX_REPLIES_PAGES_PER_TICK {
        if !pacer.acquire(shutdown_rx).await {
            return Ok(false);
        }
        let resp = client
            .conversations_replies(channel_id, thread_ts, 50, cursor.as_deref())
            .await?;
        if let Some(arr) = resp.get("messages").and_then(Value::as_array) {
            all_replies.extend(arr.iter().cloned());
        }
        let has_more = resp
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next_cur = resp
            .get("response_metadata")
            .and_then(|m| m.get("next_cursor"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if has_more && let Some(nc) = next_cur {
            cursor = Some(nc);
        } else {
            break;
        }
    }

    all_replies.sort_by(|a, b| {
        let ta = a.get("ts").and_then(Value::as_str).unwrap_or("");
        let tb = b.get("ts").and_then(Value::as_str).unwrap_or("");
        slack_ts_cmp(ta, tb)
    });

    let mut max_reply_ts = prev_reply_ts
        .clone()
        .unwrap_or_else(|| thread_ts.to_owned());
    let mut changed = false;

    for mut reply in all_replies {
        let ts = reply
            .get("ts")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if ts.is_empty() || ts == thread_ts {
            continue;
        }
        if let Some(ref prev) = prev_reply_ts
            && slack_ts_cmp(&ts, prev).is_le()
        {
            continue;
        }
        if slack_ts_cmp(&ts, &max_reply_ts).is_gt() {
            max_reply_ts = ts.clone();
        }
        if let Some(obj) = reply.as_object_mut() {
            obj.insert("channel".to_owned(), json!(channel_id));
            obj.entry("thread_ts".to_owned())
                .or_insert_with(|| json!(thread_ts));
        }
        if let Some(ev) = normalize_slack_message(&reply, workspace, channel_types) {
            let creds = client.credentials();
            let decoded_d = Zeroizing::new(decode_d_cookie_value(creds.xoxd.as_str()));
            if inbound.push(
                ev,
                &[creds.xoxc.as_str(), creds.xoxd.as_str(), decoded_d.as_str()],
            ) {
                let mut st = status.write().expect("watcher status");
                st.last_event_at = Some(Utc::now().to_rfc3339());
            }
        }
    }

    if watermarks.record_thread_ts(channel_id, thread_ts, &max_reply_ts) {
        changed = true;
    }
    Ok(changed)
}

type DiscoveredChannels = (
    Vec<String>,
    BTreeMap<String, String>,
    BTreeMap<String, String>,
);

async fn discover_joined_channels(
    client: &SlackApiClient,
    team_id: Option<&str>,
    pacer: &mut SlackRatePacer,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<DiscoveredChannels, SlackApiError> {
    let mut ids = Vec::new();
    let mut types = BTreeMap::new();
    let mut latest_hints = BTreeMap::new();
    let mut cursor: Option<String> = None;

    for _ in 0..MAX_DISCOVERY_PAGES {
        if !pacer.acquire(shutdown_rx).await {
            break;
        }
        let resp = client
            .users_conversations(
                "public_channel,private_channel,im,mpim",
                cursor.as_deref(),
                200,
                true,
                team_id,
            )
            .await?;
        if let Some(arr) = resp.get("channels").and_then(Value::as_array) {
            for ch in arr {
                let Some(cid) = ch.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if !types.contains_key(cid) {
                    types.insert(cid.to_owned(), classify_channel_kind(ch, cid));
                    if let Some(latest_ts) = ch
                        .get("latest")
                        .and_then(|l| l.get("ts"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        latest_hints.insert(cid.to_owned(), latest_ts.to_owned());
                    }
                    ids.push(cid.to_owned());
                }
            }
        }
        let next = resp
            .get("response_metadata")
            .and_then(|m| m.get("next_cursor"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        match next {
            Some(nc) => cursor = Some(nc),
            None => break,
        }
    }
    Ok((ids, types, latest_hints))
}

fn classify_channel_kind(ch: &Value, cid: &str) -> String {
    if ch.get("is_im").and_then(Value::as_bool) == Some(true) || cid.starts_with('D') {
        "im".to_owned()
    } else if ch.get("is_mpim").and_then(Value::as_bool) == Some(true) {
        "mpim".to_owned()
    } else if ch.get("is_private").and_then(Value::as_bool) == Some(true) || cid.starts_with('G') {
        "private_channel".to_owned()
    } else {
        "public_channel".to_owned()
    }
}

/// Normalize a raw Slack message object (from RTM, `conversations.history`, or
/// `conversations.replies`) into a `SlackIncomingEvent`, filtering self-authored messages,
/// hidden events (`hidden: true`), and non-message noise subtypes (`message_replied`, `tombstone`,
/// `channel_posting_permissions`, etc.).
pub fn normalize_slack_message(
    msg: &Value,
    workspace: &SlackWorkspaceInfo,
    channel_types: &BTreeMap<String, String>,
) -> Option<SlackIncomingEvent> {
    if msg.get("hidden").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    if let Some(subtype) = msg.get("subtype").and_then(Value::as_str)
        && IGNORED_MESSAGE_SUBTYPES.contains(&subtype)
    {
        return None;
    }
    let channel_id = msg.get("channel").and_then(Value::as_str)?.trim();
    let ts = msg.get("ts").and_then(Value::as_str)?.trim();
    if channel_id.is_empty() || ts.is_empty() {
        return None;
    }
    let sender_id = msg
        .get("user")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Prevent self-wake loops: skip messages authored by the connected personal account itself
    if let Some(uid) = sender_id
        && !workspace.user_id.is_empty()
        && uid == workspace.user_id
    {
        return None;
    }

    let text = msg
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let thread_ts = msg
        .get("thread_ts")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let channel_type = channel_types.get(channel_id).cloned().unwrap_or_else(|| {
        if channel_id.starts_with('D') {
            "im".to_owned()
        } else if channel_id.starts_with('G') {
            "private_channel".to_owned()
        } else {
            "public_channel".to_owned()
        }
    });

    let occurred_at = slack_ts_to_rfc3339(ts).unwrap_or_else(|| Utc::now().to_rfc3339());
    let received_at = Utc::now().to_rfc3339();
    let event_id = slack_message_event_id(&workspace.team_id, channel_id, ts);

    Some(SlackIncomingEvent {
        id: event_id,
        event_type: "message.received".to_owned(),
        resource_id: channel_id.to_owned(),
        channel: channel_id.to_owned(),
        actor: sender_id.map(str::to_owned),
        message_id: ts.to_owned(),
        text,
        occurred_at,
        received_at,
        payload: json!({
            "teamId": workspace.team_id,
            "workspaceName": workspace.team_name,
            "channelId": channel_id,
            "channelType": channel_type,
            "isDm": channel_type == "im",
            "threadTs": thread_ts,
            "ts": ts,
            "userId": sender_id,
        }),
    })
}

fn slack_ts_to_rfc3339(ts: &str) -> Option<String> {
    let (secs_str, micros_str) = ts.split_once('.').unwrap_or((ts, "0"));
    let secs: i64 = secs_str.parse().ok()?;
    let nanos: u32 = micros_str
        .chars()
        .take(6)
        .collect::<String>()
        .parse::<u32>()
        .unwrap_or(0)
        * 1_000;
    DateTime::<Utc>::from_timestamp(secs, nanos).map(|dt| dt.to_rfc3339())
}

fn slack_ts_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let parse_pair = |s: &str| -> (u64, u64) {
        let (l, r) = s.split_once('.').unwrap_or((s, "0"));
        (l.parse().unwrap_or(0), r.parse().unwrap_or(0))
    };
    parse_pair(a).cmp(&parse_pair(b))
}

fn set_mode(status: &Arc<RwLock<SlackWatcherStatus>>, mode: SlackWatcherMode) {
    let mut st = status.write().expect("watcher status");
    st.mode = mode;
}

fn mark_expired(
    status: &Arc<RwLock<SlackWatcherStatus>>,
    inbound: &SlackInboundEvents,
    reason: &str,
) {
    {
        let mut st = status.write().expect("watcher status");
        st.mode = SlackWatcherMode::SessionExpired;
        st.session_health = "expired".to_owned();
        st.expired_reason = Some(reason.to_owned());
        st.last_error = Some(format!("slack_session_expired:{reason}"));
    }
    inbound.mark_session_expired(reason.to_owned());
}

async fn sleep_or_shutdown(dur: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = shutdown_rx.changed() => true,
        _ = tokio::time::sleep(dur) => *shutdown_rx.borrow(),
    }
}

fn load_watermarks(path: &Path) -> WatchWatermarks {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<WatchWatermarks>(&raw).ok())
        .unwrap_or_default()
}

async fn save_watermarks_async(path: PathBuf, wm: WatchWatermarks) {
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(bytes) = serde_json::to_vec(&wm) else {
            return;
        };
        let tmp = path.with_extension(format!("tmp-{}", botseat_core::new_uuid_v7().simple()));
        if fs::write(&tmp, bytes).is_err() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        let _ = fs::rename(&tmp, &path);
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_hidden_and_noise_subtypes() {
        let ws = SlackWorkspaceInfo {
            team_id: "T123".to_owned(),
            team_name: "Acme".to_owned(),
            user_id: "U_SELF".to_owned(),
            user_name: "me".to_owned(),
            url: None,
        };
        let ch_types = BTreeMap::new();

        for sub in [
            "message_replied",
            "tombstone",
            "channel_posting_permissions",
        ] {
            let msg = json!({
                "type": "message",
                "subtype": sub,
                "channel": "C111",
                "ts": "1700000001.000100",
                "user": "U_OTHER",
                "text": "",
            });
            assert!(
                normalize_slack_message(&msg, &ws, &ch_types).is_none(),
                "subtype {sub} must be ignored"
            );
        }

        let hidden_msg = json!({
            "type": "message",
            "hidden": true,
            "channel": "C111",
            "ts": "1700000002.000100",
            "user": "U_OTHER",
            "text": "ghost",
        });
        assert!(normalize_slack_message(&hidden_msg, &ws, &ch_types).is_none());

        let normal_msg = json!({
            "type": "message",
            "channel": "C111",
            "ts": "1700000003.000100",
            "user": "U_OTHER",
            "text": "real alert",
        });
        assert!(normalize_slack_message(&normal_msg, &ws, &ch_types).is_some());
    }

    #[test]
    fn priority_channel_selected_every_tick_among_100_channels() {
        let mut ps = PollingState::new();
        for i in 0..100 {
            let cid = format!("C000000{:03}", i);
            ps.watched_ids.push(cid.clone());
            ps.channel_types.insert(cid, "public_channel".to_owned());
        }
        // Make channels 0..10 noisy/recently active, while quiet #incidents is C000000099
        for i in 0..10 {
            ps.recently_active
                .insert(format!("C000000{:03}", i), 1_700_000_000 + i as i64);
        }
        let prio = vec!["C000000099".to_owned()];
        for tick in 0..15 {
            let batch = ps.select_channels_for_tick(&prio);
            assert_eq!(
                batch[0], "C000000099",
                "priority channel must be polled first on tick {tick}"
            );
            assert!(batch.len() <= MAX_CHANNELS_PER_POLL_TICK);
        }
    }

    #[test]
    fn reserves_round_robin_slots_when_many_priority_channels_exist() {
        let mut ps = PollingState::new();
        let mut prio = Vec::new();
        for i in 0..10 {
            let cid = format!("CPRI000{:03}", i);
            ps.watched_ids.push(cid.clone());
            ps.channel_types
                .insert(cid.clone(), "public_channel".to_owned());
            prio.push(cid);
        }
        let mut non_prio = Vec::new();
        for i in 0..6 {
            let cid = format!("COTH000{:03}", i);
            ps.watched_ids.push(cid.clone());
            ps.channel_types
                .insert(cid.clone(), "public_channel".to_owned());
            non_prio.push(cid);
        }

        let mut seen_prio = BTreeSet::new();
        let mut seen_non_prio = BTreeSet::new();
        for tick in 0..3 {
            let batch = ps.select_channels_for_tick(&prio);
            assert_eq!(
                batch.len(),
                MAX_CHANNELS_PER_POLL_TICK,
                "tick {tick} must stay bounded by MAX_CHANNELS_PER_POLL_TICK"
            );
            let non_prio_in_tick = batch.iter().filter(|c| c.starts_with("COTH")).count();
            assert!(
                non_prio_in_tick >= MIN_ROUND_ROBIN_SLOTS_PER_TICK,
                "tick {tick} must reserve at least {MIN_ROUND_ROBIN_SLOTS_PER_TICK} round-robin slots, got {non_prio_in_tick}"
            );
            for c in batch {
                if c.starts_with("CPRI") {
                    seen_prio.insert(c);
                } else {
                    seen_non_prio.insert(c);
                }
            }
        }
        // Over 3 ticks: all 10 priority channels AND all 6 non-priority channels have been polled!
        assert_eq!(seen_prio.len(), prio.len());
        assert_eq!(seen_non_prio.len(), non_prio.len());
    }

    #[tokio::test]
    async fn token_bucket_pacer_bounds_requests_per_minute() {
        let (_tx, mut rx) = watch::channel(false);
        let mut pacer = SlackRatePacer::new(40);
        let start = Instant::now();
        // Initial burst of 6 acquires immediately, 7th must wait ~1.5s (60/40)
        for _ in 0..6 {
            assert!(pacer.acquire(&mut rx).await);
        }
        assert!(start.elapsed() < Duration::from_millis(200));
        assert!(pacer.acquire(&mut rx).await);
        assert!(
            start.elapsed() >= Duration::from_millis(1200),
            "7th request must be paced to enforce <= 40 req/min, elapsed={:?}",
            start.elapsed()
        );
    }
}

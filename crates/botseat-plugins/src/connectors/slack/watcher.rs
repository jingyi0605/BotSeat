//! Dual-mode background Slack new-message watcher (`Spec 010.8`):
//! 1. Primary: Slack RTM WebSocket (`rtm.connect` + `tokio-tungstenite` with `Cookie: d=<xoxd>`)
//! 2. Automatic Fallback: Adaptive Web API cursor polling (`conversations.list` + `conversations.history`)
//!    with persisted secret-free per-channel watermarks (`watch-watermarks.json`) so cold starts
//!    never flood routines with historical messages.
//! 3. Immediate expired-session detection: stops futile retries and signals `SlackInboundEvents`
//!    so Worker transitions the connection to `needs_auth`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

use crate::connectors::slack::client::{SlackApiClient, SlackApiError, SlackWorkspaceInfo};
use crate::connectors::slack::inbound_events::{
    SlackInboundEvents, SlackIncomingEvent, slack_message_event_id,
};

const IGNORED_MESSAGE_SUBTYPES: &[&str] = &[
    "message_changed",
    "message_deleted",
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

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WatchWatermarks {
    /// Map of `channel_id -> latest_seen_ts` (no secrets, no message bodies).
    channels: BTreeMap<String, String>,
}

pub struct SlackWatcherHandle {
    pub status: Arc<RwLock<SlackWatcherStatus>>,
    shutdown_tx: watch::Sender<bool>,
}

impl SlackWatcherHandle {
    pub fn snapshot(&self) -> SlackWatcherStatus {
        self.status.read().expect("watcher status").clone()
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
    let status = Arc::new(RwLock::new(SlackWatcherStatus::default()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let st_clone = Arc::clone(&status);
    tokio::spawn(async move {
        run_watcher_loop(
            client,
            inbound,
            state_dir,
            poll_interval,
            st_clone,
            shutdown_rx,
        )
        .await;
    });

    SlackWatcherHandle {
        status,
        shutdown_tx,
    }
}

async fn run_watcher_loop(
    client: SlackApiClient,
    inbound: Arc<SlackInboundEvents>,
    state_dir: PathBuf,
    poll_interval: Duration,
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
                if sleep_or_shutdown(Duration::from_secs(retry_after_secs), &mut shutdown_rx).await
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

    let mut channel_types = load_channel_types(&client, &status, &inbound).await;
    if inbound.session_expired_reason().is_some() {
        return;
    }

    // 2. Try RTM WebSocket first; fall back to Web API cursor polling if RTM is unsupported
    let mut rtm_consecutive_failures = 0u32;
    let mut use_polling = false;

    while !*shutdown_rx.borrow() {
        if inbound.session_expired_reason().is_some() {
            return;
        }
        if !use_polling {
            match client.rtm_connect().await {
                Ok(rtm) => {
                    set_mode(&status, SlackWatcherMode::RtmWebSocket);
                    match run_rtm_session(
                        &rtm.url,
                        &client,
                        &workspace,
                        &mut channel_types,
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
                        RtmExit::Disconnected(err_msg) => {
                            rtm_consecutive_failures += 1;
                            {
                                let mut st = status.write().expect("watcher status");
                                st.last_error = err_msg;
                            }
                            if rtm_consecutive_failures >= 3 {
                                use_polling = true;
                            } else if sleep_or_shutdown(
                                Duration::from_secs(2u64.pow(rtm_consecutive_failures.min(4))),
                                &mut shutdown_rx,
                            )
                            .await
                            {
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
                    if sleep_or_shutdown(Duration::from_secs(retry_after_secs), &mut shutdown_rx)
                        .await
                    {
                        set_mode(&status, SlackWatcherMode::Stopped);
                        return;
                    }
                }
                Err(_) => {
                    // Workspace likely disabled legacy RTM (e.g. `not_allowed_token_type` / Enterprise Grid)
                    use_polling = true;
                }
            }
        }

        if use_polling {
            set_mode(&status, SlackWatcherMode::Polling);
            run_polling_loop(
                &client,
                &workspace,
                &state_dir,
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

enum RtmExit {
    Shutdown,
    SessionExpired(String),
    Disconnected(Option<String>),
}

async fn run_rtm_session(
    ws_url: &str,
    client: &SlackApiClient,
    workspace: &SlackWorkspaceInfo,
    channel_types: &mut BTreeMap<String, String>,
    inbound: &Arc<SlackInboundEvents>,
    status: &Arc<RwLock<SlackWatcherStatus>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> RtmExit {
    let mut req = match ws_url.into_client_request() {
        Ok(r) => r,
        Err(e) => return RtmExit::Disconnected(Some(format!("Invalid RTM URL: {e}"))),
    };
    if let Ok(cookie_hdr) = HeaderValue::from_str(&format!("d={}", client.credentials().xoxd)) {
        req.headers_mut().insert("Cookie", cookie_hdr);
    }
    let (mut ws_stream, _) = match tokio_tungstenite::connect_async(req).await {
        Ok(pair) => pair,
        Err(e) => return RtmExit::Disconnected(Some(format!("RTM WebSocket connect failed: {e}"))),
    };

    let mut ping_interval = tokio::time::interval(Duration::from_secs(25));
    let mut ping_id = 1u64;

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
                    return RtmExit::Disconnected(Some("RTM ping send failed".to_owned()));
                }
            }
            frame = ws_stream.next() => {
                match frame {
                    Some(Ok(WsMessage::Text(txt))) => {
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
                                return RtmExit::Disconnected(None);
                            }
                            "message" => {
                                if let Some(ev) = normalize_slack_message(
                                    &val,
                                    workspace,
                                    channel_types,
                                ) {
                                    let creds = client.credentials();
                                    let pushed = inbound.push(ev, &[&creds.xoxc, &creds.xoxd]);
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
                        let _ = ws_stream.send(WsMessage::Pong(payload)).await;
                    }
                    Some(Ok(WsMessage::Close(_))) | None => {
                        return RtmExit::Disconnected(None);
                    }
                    Some(Err(e)) => {
                        return RtmExit::Disconnected(Some(format!("RTM stream error: {e}")));
                    }
                    _ => {}
                }
            }
        }
    }
}

async fn run_polling_loop(
    client: &SlackApiClient,
    workspace: &SlackWorkspaceInfo,
    state_dir: &Path,
    poll_interval: Duration,
    inbound: &Arc<SlackInboundEvents>,
    status: &Arc<RwLock<SlackWatcherStatus>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    let wm_path = state_dir.join("watch-watermarks.json");
    let mut watermarks = load_watermarks(&wm_path);

    loop {
        if *shutdown_rx.borrow() {
            set_mode(status, SlackWatcherMode::Stopped);
            return;
        }
        if inbound.session_expired_reason().is_some() {
            return;
        }

        let channels_resp = match client
            .conversations_list("public_channel,private_channel,im,mpim", None, 200, true)
            .await
        {
            Ok(v) => v,
            Err(SlackApiError::SessionExpired { reason }) => {
                mark_expired(status, inbound, &reason);
                return;
            }
            Err(SlackApiError::RateLimited { retry_after_secs }) => {
                if sleep_or_shutdown(Duration::from_secs(retry_after_secs), shutdown_rx).await {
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
        };

        let channels = channels_resp
            .get("channels")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut channel_types = BTreeMap::new();
        let mut watched_ids = Vec::new();
        for ch in &channels {
            let Some(cid) = ch.get("id").and_then(Value::as_str) else {
                continue;
            };
            let is_member = ch
                .get("is_member")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_im = ch.get("is_im").and_then(Value::as_bool).unwrap_or(false);
            let is_mpim = ch.get("is_mpim").and_then(Value::as_bool).unwrap_or(false);
            if !is_member && !is_im && !is_mpim {
                continue;
            }
            channel_types.insert(cid.to_owned(), classify_channel_kind(ch, cid));
            watched_ids.push(cid.to_owned());
        }
        {
            let mut st = status.write().expect("watcher status");
            st.watched_channels = watched_ids.len();
            st.last_error = None;
        }

        let mut wm_dirty = false;
        for cid in watched_ids {
            if *shutdown_rx.borrow() {
                set_mode(status, SlackWatcherMode::Stopped);
                return;
            }
            let existing_wm = watermarks.channels.get(&cid).cloned();
            let limit = if existing_wm.is_some() { 50 } else { 1 };
            match client
                .conversations_history(&cid, limit, None, existing_wm.as_deref(), None)
                .await
            {
                Ok(hist) => {
                    let mut msgs = hist
                        .get("messages")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    // Sort chronologically (oldest -> newest)
                    msgs.sort_by(|a, b| {
                        let ta = a.get("ts").and_then(Value::as_str).unwrap_or("");
                        let tb = b.get("ts").and_then(Value::as_str).unwrap_or("");
                        slack_ts_cmp(ta, tb)
                    });

                    if let Some(prev_ts) = existing_wm {
                        let mut max_ts = prev_ts.clone();
                        for mut msg in msgs {
                            let ts = msg
                                .get("ts")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            if ts.is_empty() || slack_ts_cmp(&ts, &prev_ts).is_le() {
                                continue;
                            }
                            if slack_ts_cmp(&ts, &max_ts).is_gt() {
                                max_ts = ts.clone();
                            }
                            if let Some(obj) = msg.as_object_mut() {
                                obj.insert("channel".to_owned(), json!(cid));
                            }
                            if let Some(ev) =
                                normalize_slack_message(&msg, workspace, &channel_types)
                            {
                                let creds = client.credentials();
                                if inbound.push(ev, &[&creds.xoxc, &creds.xoxd]) {
                                    let mut st = status.write().expect("watcher status");
                                    st.last_event_at = Some(Utc::now().to_rfc3339());
                                }
                            }
                        }
                        if max_ts != prev_ts {
                            watermarks.channels.insert(cid, max_ts);
                            wm_dirty = true;
                        }
                    } else {
                        // Cold discovery: seed watermark ONLY, NEVER replay old history!
                        let seed_ts = msgs
                            .last()
                            .and_then(|m| m.get("ts"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{}.000000", Utc::now().timestamp()));
                        watermarks.channels.insert(cid, seed_ts);
                        wm_dirty = true;
                    }
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    mark_expired(status, inbound, &reason);
                    return;
                }
                Err(SlackApiError::RateLimited { retry_after_secs }) => {
                    if sleep_or_shutdown(Duration::from_secs(retry_after_secs), shutdown_rx).await {
                        set_mode(status, SlackWatcherMode::Stopped);
                        return;
                    }
                }
                Err(_) => {
                    // Individual channel error (e.g. not_in_channel) does not stall other channels
                }
            }
        }
        if wm_dirty {
            let _ = save_watermarks(&wm_path, &watermarks);
        }

        if sleep_or_shutdown(poll_interval, shutdown_rx).await {
            set_mode(status, SlackWatcherMode::Stopped);
            return;
        }
    }
}

async fn load_channel_types(
    client: &SlackApiClient,
    status: &Arc<RwLock<SlackWatcherStatus>>,
    inbound: &SlackInboundEvents,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    match client
        .conversations_list("public_channel,private_channel,im,mpim", None, 200, true)
        .await
    {
        Ok(resp) => {
            if let Some(arr) = resp.get("channels").and_then(Value::as_array) {
                for ch in arr {
                    if let Some(cid) = ch.get("id").and_then(Value::as_str) {
                        map.insert(cid.to_owned(), classify_channel_kind(ch, cid));
                    }
                }
            }
            let mut st = status.write().expect("watcher status");
            st.watched_channels = map.len();
        }
        Err(SlackApiError::SessionExpired { reason }) => {
            mark_expired(status, inbound, &reason);
        }
        Err(_) => {}
    }
    map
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

/// Normalize a raw Slack message object (from RTM or `conversations.history`) into a
/// `SlackIncomingEvent`, filtering self-authored messages and non-message noise subtypes.
pub fn normalize_slack_message(
    msg: &Value,
    workspace: &SlackWorkspaceInfo,
    channel_types: &BTreeMap<String, String>,
) -> Option<SlackIncomingEvent> {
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

fn save_watermarks(path: &Path, wm: &WatchWatermarks) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(wm).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("tmp-{}", botseat_core::new_uuid_v7().simple()));
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

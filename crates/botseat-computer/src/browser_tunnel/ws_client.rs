//! WebSocket client for `botseat-browser-network.v1` 12-byte big-endian binary mux frames
//! (`Spec 007 FP-054` <-> `Spec 013 FP-092`).
//!
//! Handles:
//! - Authenticated internal WS connection (`Authorization: Bearer <token>`,
//!   `Sec-WebSocket-Protocol: botseat-browser-network.v1`, no `Origin` header)
//! - `SO_MARK = 0x4f54` outbound socket marking on Linux
//! - `Control::Route` / `Control::Invalidate` / `Control::Applied` epoch fencing
//! - Bidirectional stream multiplexing (`Open`, `Ready`, `Error`, `Data`, `Window`, `Fin`, `Reset`)
//! - Flow-controlled send credit accounting and receive window replenishment
//! - Fail-Closed stream fencing on WS drop / invalidation + exponential backoff reconnect

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use botseat_core::CoreError;
#[cfg(target_os = "linux")]
use botseat_core::host_bridge::TCP_DIAL_TIMEOUT_MS;
use botseat_core::host_bridge::{
    ControlMessage, DEFAULT_STREAM_WINDOW, MAX_DATA_BYTES, MAX_STREAM_WINDOW, MAX_STREAMS,
    MuxFrame, MuxFrameType, NETWORK_PROTOCOL, OpenTarget,
};
use botseat_core::network_policy::ComputerNetworkPolicy;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
#[cfg(target_os = "linux")]
use url::Url;

#[cfg(target_os = "linux")]
use crate::browser_tunnel::connect_tcp_marked;
use crate::browser_tunnel::{BrowserTunnelConfig, BrowserTunnelStatus, DirectEgressDialer};
use crate::network::browser_tunnel::BrowserNetworkState;

const STREAM_INBOUND_QUEUE_CAP: usize = 128;
const WS_CTRL_QUEUE_CAP: usize = 256;
const WS_OUTBOUND_QUEUE_CAP: usize = 256;
const CTRL_SEND_TIMEOUT: Duration = Duration::from_secs(2);

/// Split outbound WS queues so high-priority control/lifecycle frames (`Applied`, `Fin`, `Reset`,
/// `Window`) are never starved behind bulk `Data` frames (`P1-3`).
#[derive(Clone)]
struct WsOutChannels {
    ctrl_tx: mpsc::Sender<MuxFrame>,
    data_tx: mpsc::Sender<MuxFrame>,
}

impl WsOutChannels {
    async fn send_ctrl_reliable(&self, frame: MuxFrame) -> bool {
        matches!(
            tokio::time::timeout(CTRL_SEND_TIMEOUT, self.ctrl_tx.send(frame)).await,
            Ok(Ok(()))
        )
    }
}

/// Authoritative route decision synced from `botseat-server` `ControlMessage::Route`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteDecision {
    /// Fail-Closed state: disconnected, invalidated, or awaiting initial authoritative `Route`.
    Unavailable { reason: String },
    /// Route traffic through the active host machine provider via WS mux tunnel.
    Machine {
        machine_id: String,
        epoch: String,
        stream_window: u32,
        revision: i64,
    },
    /// Route traffic directly through container egress (subject to Public-Only / `NetworkPolicy`).
    Server { epoch: String, revision: i64 },
}

/// Inbound event delivered to an active tunneled SOCKS5 stream.
#[derive(Debug)]
pub enum StreamEvent {
    Data(Vec<u8>),
    Fin,
    Reset(Option<String>),
}

struct ActiveStreamEntry {
    cancel: CancellationToken,
    ready_tx: Option<oneshot::Sender<Result<(), String>>>,
    inbound_tx: mpsc::Sender<StreamEvent>,
    send_credit: Arc<AtomicU32>,
    credit_notify: Arc<Notify>,
}

/// Active multiplexed stream handle owned by a SOCKS5 `CONNECT` session.
pub struct StreamHandle {
    pub stream_id: u32,
    pub epoch: String,
    pub cancel: CancellationToken,
    pub ready_rx: Option<oneshot::Receiver<Result<(), String>>>,
    pub inbound_rx: Option<mpsc::Receiver<StreamEvent>>,
    send_credit: Arc<AtomicU32>,
    credit_notify: Arc<Notify>,
    ws_out: WsOutChannels,
    core: Arc<TunnelCore>,
}

impl StreamHandle {
    /// Send `buf` over the mux tunnel, honoring per-stream `Window` flow-control credit.
    pub async fn send_data(&self, buf: &[u8]) -> Result<(), String> {
        let mut offset = 0usize;
        while offset < buf.len() {
            if self.cancel.is_cancelled() {
                return Err("stream_cancelled".to_owned());
            }
            let remaining = buf.len() - offset;
            let want = remaining.min(MAX_DATA_BYTES) as u32;

            let taken = loop {
                if self.cancel.is_cancelled() {
                    return Err("stream_cancelled".to_owned());
                }
                let notified = self.credit_notify.notified();
                let mut granted = 0u32;
                let _ = self
                    .send_credit
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                        if cur == 0 {
                            None
                        } else {
                            let take = cur.min(want);
                            granted = take;
                            Some(cur - take)
                        }
                    });
                if granted > 0 {
                    break granted as usize;
                }
                tokio::select! {
                    biased;
                    _ = self.cancel.cancelled() => return Err("stream_cancelled".to_owned()),
                    _ = notified => {}
                }
            };

            let frame = MuxFrame::data(self.stream_id, buf[offset..offset + taken].to_vec())
                .map_err(|e| e.to_string())?;
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Err("stream_cancelled".to_owned()),
                res = self.ws_out.data_tx.send(frame) => {
                    res.map_err(|_| "tunnel_ws_closed".to_owned())?;
                }
            }
            offset += taken;
        }
        Ok(())
    }

    /// Replenish peer send window after forwarding `bytes` to the local SOCKS5 client.
    pub async fn send_window(&self, bytes: u32) -> Result<(), String> {
        if bytes == 0 || self.cancel.is_cancelled() {
            return Ok(());
        }
        let frame = MuxFrame::window(self.stream_id, bytes).map_err(|e| e.to_string())?;
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Ok(()),
            res = self.ws_out.ctrl_tx.send(frame) => res.map_err(|_| "tunnel_ws_closed".to_owned()),
        }
    }

    /// Reliably send half-close `Fin` in FIFO order after all preceding `Data` frames (`P1-3`).
    /// Must share the data queue so `Fin` never overtakes queued `Data` on the same stream;
    /// if delivery fails or times out, locally resets (via high-priority `ctrl_tx`) & cleans up.
    pub async fn send_fin(&self) {
        if self.cancel.is_cancelled() {
            return;
        }
        if let Ok(fin) = MuxFrame::fin(self.stream_id) {
            let sent = matches!(
                tokio::time::timeout(CTRL_SEND_TIMEOUT, self.ws_out.data_tx.send(fin)).await,
                Ok(Ok(()))
            );
            if !sent {
                warn!(
                    stream_id = self.stream_id,
                    "Reliable Fin send failed; resetting and cleaning up local stream"
                );
                self.send_reset().await;
                self.cancel.cancel();
                self.core.remove_stream(self.stream_id).await;
            }
        }
    }

    /// Reliably send immediate `Reset` over the high-priority control channel (`P1-3`).
    pub async fn send_reset(&self) {
        if let Ok(rst) = MuxFrame::reset(self.stream_id) {
            let _ = self.ws_out.send_ctrl_reliable(rst).await;
        }
    }

    /// Unregister this stream from [`TunnelCore`] and update active connection metrics.
    pub async fn finish(self) {
        self.core.remove_stream(self.stream_id).await;
    }
}

/// Active direct-egress guard (`mode == "server"`) so direct connections are also fenced on
/// `Invalidate`, epoch switch, or WS drop when Fail-Closed is active.
pub struct DirectGuard {
    id: u64,
    pub cancel: CancellationToken,
    core: Arc<TunnelCore>,
}

impl DirectGuard {
    pub async fn finish(self) {
        self.core.remove_direct(self.id).await;
    }
}

/// Shared runtime core coordinating the WS mux loop and local SOCKS5 sessions.
pub struct TunnelCore {
    config: BrowserTunnelConfig,
    socks5_addr: SocketAddr,
    shared_state: Arc<Mutex<BrowserNetworkState>>,
    direct_dialer: Arc<dyn DirectEgressDialer>,
    route: RwLock<RouteDecision>,
    ws_connected: AtomicBool,
    ws_out: RwLock<Option<WsOutChannels>>,
    streams: AsyncMutex<HashMap<u32, ActiveStreamEntry>>,
    direct_cancels: AsyncMutex<HashMap<u64, CancellationToken>>,
    next_stream_id: AtomicU32,
    next_direct_id: AtomicU64,
    control_seq: AtomicU64,
    stale_frames_dropped: AtomicU64,
    rejected_connections: AtomicU64,
    reconnect_attempts: AtomicU64,
    last_error: Mutex<Option<String>>,
    route_notify: Notify,
}

impl TunnelCore {
    pub fn new(
        config: BrowserTunnelConfig,
        socks5_addr: SocketAddr,
        shared_state: Arc<Mutex<BrowserNetworkState>>,
        direct_dialer: Arc<dyn DirectEgressDialer>,
    ) -> Self {
        let initial_route = if config.fail_closed_on_tunnel_drop {
            RouteDecision::Unavailable {
                reason: "awaiting_initial_route".to_owned(),
            }
        } else {
            RouteDecision::Server {
                epoch: "local-bootstrap".to_owned(),
                revision: 0,
            }
        };

        Self {
            config,
            socks5_addr,
            shared_state,
            direct_dialer,
            route: RwLock::new(initial_route),
            ws_connected: AtomicBool::new(false),
            ws_out: RwLock::new(None),
            streams: AsyncMutex::new(HashMap::new()),
            direct_cancels: AsyncMutex::new(HashMap::new()),
            next_stream_id: AtomicU32::new(1),
            next_direct_id: AtomicU64::new(1),
            control_seq: AtomicU64::new(1),
            stale_frames_dropped: AtomicU64::new(0),
            rejected_connections: AtomicU64::new(0),
            reconnect_attempts: AtomicU64::new(0),
            last_error: Mutex::new(None),
            route_notify: Notify::new(),
        }
    }

    pub fn config(&self) -> &BrowserTunnelConfig {
        &self.config
    }

    pub fn route_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.route_notify.notified()
    }

    pub async fn route_decision(&self) -> RouteDecision {
        self.route.read().await.clone()
    }

    pub fn is_ws_connected(&self) -> bool {
        self.ws_connected.load(Ordering::Acquire)
    }

    pub fn record_rejection(&self) {
        self.rejected_connections.fetch_add(1, Ordering::Relaxed);
    }

    pub async fn status(&self) -> BrowserTunnelStatus {
        let route = self.route.read().await.clone();
        let active_connections =
            self.streams.lock().await.len() + self.direct_cancels.lock().await.len();
        let ws_connected = self.ws_connected.load(Ordering::Acquire);
        let (ready, mode, active_source, route_epoch, fail_closed) = match route {
            RouteDecision::Machine {
                machine_id, epoch, ..
            } => (
                ws_connected,
                "device".to_owned(),
                Some(machine_id),
                Some(epoch),
                !ws_connected && self.config.fail_closed_on_tunnel_drop,
            ),
            RouteDecision::Server { epoch, .. } => (
                !self.config.fail_closed_on_tunnel_drop || ws_connected,
                "server".to_owned(),
                Some("server".to_owned()),
                Some(epoch),
                !ws_connected && self.config.fail_closed_on_tunnel_drop,
            ),
            RouteDecision::Unavailable { .. } => (
                false,
                "fail_closed".to_owned(),
                None,
                None,
                self.config.fail_closed_on_tunnel_drop,
            ),
        };
        BrowserTunnelStatus {
            ready,
            ws_connected,
            mode,
            active_source,
            route_epoch,
            active_connections,
            fail_closed,
            socks5_listen_addr: self.socks5_addr.to_string(),
            stale_frames_dropped: self.stale_frames_dropped.load(Ordering::Relaxed),
            rejected_connections: self.rejected_connections.load(Ordering::Relaxed),
            reconnect_attempts: self.reconnect_attempts.load(Ordering::Relaxed),
            last_error: self.last_error.lock().expect("last_error").clone(),
        }
    }

    /// Synchronize live tunnel telemetry into `ComputerAppState.browser_network_state`.
    pub async fn sync_shared_state(&self) {
        let st = self.status().await;
        if let Ok(mut guard) = self.shared_state.lock() {
            guard.ready = st.ready;
            guard.mode = st.mode;
            guard.active_source = st.active_source;
            guard.active_connections = st.active_connections;
            guard.verify_failed = st.fail_closed;
            guard.socks5_port = self.socks5_addr.port();
            guard.ws_connected = st.ws_connected;
            guard.route_epoch = st.route_epoch;
            guard.fail_closed = st.fail_closed;
            guard.stale_frames_dropped = st.stale_frames_dropped;
            guard.rejected_connections = st.rejected_connections;
            guard.socks5_listen_addr = Some(st.socks5_listen_addr);
        }
    }

    /// Open a new multiplexed stream through the active host machine provider.
    ///
    /// Acquires `route.read()` -> `ws_out.read()` -> `streams.lock()` in strict order (`P2-5`)
    /// so any concurrent `Route` / `Invalidate` / WS disconnect fence cannot race past the
    /// newly inserted stream.
    pub async fn open_tunneled_stream(
        self: &Arc<Self>,
        host: String,
        port: u16,
    ) -> Result<StreamHandle, CoreError> {
        let (ready_tx, ready_rx) = oneshot::channel();
        let (inbound_tx, inbound_rx) = mpsc::channel(STREAM_INBOUND_QUEUE_CAP);
        let cancel = CancellationToken::new();

        let (stream_id, epoch, send_credit, credit_notify, ws_out) = {
            let route_guard = self.route.read().await;
            let (epoch, stream_window) = match &*route_guard {
                RouteDecision::Machine {
                    epoch,
                    stream_window,
                    ..
                } => (epoch.clone(), *stream_window),
                RouteDecision::Server { .. } => {
                    return Err(CoreError::conflict(
                        "route_changed_to_server",
                        "Active route switched to server direct egress",
                    ));
                }
                RouteDecision::Unavailable { reason } => {
                    self.record_rejection();
                    return Err(CoreError::unavailable("tunnel_fail_closed", reason.clone()));
                }
            };

            if !self.is_ws_connected() {
                self.record_rejection();
                return Err(CoreError::unavailable(
                    "tunnel_fail_closed",
                    "Browser network WebSocket tunnel is disconnected",
                ));
            }

            let ws_out = self.ws_out.read().await.clone().ok_or_else(|| {
                self.record_rejection();
                CoreError::unavailable("tunnel_fail_closed", "WS sender unavailable")
            })?;

            let send_credit = Arc::new(AtomicU32::new(stream_window));
            let credit_notify = Arc::new(Notify::new());

            let mut map = self.streams.lock().await;
            if map.len() >= MAX_STREAMS {
                self.record_rejection();
                return Err(CoreError::unavailable(
                    "stream_capacity_exceeded",
                    format!("Reached maximum {MAX_STREAMS} concurrent browser tunnel streams"),
                ));
            }
            let sid = loop {
                let cand = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                if cand != 0 && !map.contains_key(&cand) {
                    break cand;
                }
            };
            map.insert(
                sid,
                ActiveStreamEntry {
                    cancel: cancel.clone(),
                    ready_tx: Some(ready_tx),
                    inbound_tx,
                    send_credit: Arc::clone(&send_credit),
                    credit_notify: Arc::clone(&credit_notify),
                },
            );
            (sid, epoch, send_credit, credit_notify, ws_out)
        };

        let open_frame = MuxFrame::open(
            stream_id,
            &OpenTarget {
                host,
                port,
                epoch: epoch.clone(),
            },
        )?;

        if !ws_out.send_ctrl_reliable(open_frame).await {
            self.remove_stream(stream_id).await;
            self.record_rejection();
            return Err(CoreError::unavailable(
                "tunnel_fail_closed",
                "Failed to enqueue Open frame onto browser network WebSocket",
            ));
        }

        self.sync_shared_state().await;

        Ok(StreamHandle {
            stream_id,
            epoch,
            cancel,
            ready_rx: Some(ready_rx),
            inbound_rx: Some(inbound_rx),
            send_credit,
            credit_notify,
            ws_out,
            core: Arc::clone(self),
        })
    }

    /// Dial a direct outbound TCP stream when `RouteDecision::Server` is active.
    pub async fn open_direct_stream(
        self: &Arc<Self>,
        host: &str,
        port: u16,
    ) -> Result<(TcpStream, DirectGuard), CoreError> {
        let route = self.route.read().await.clone();
        match route {
            RouteDecision::Server { .. } => {}
            RouteDecision::Unavailable { reason } => {
                self.record_rejection();
                return Err(CoreError::unavailable("tunnel_fail_closed", reason));
            }
            RouteDecision::Machine { .. } => {
                return Err(CoreError::conflict(
                    "route_changed_to_machine",
                    "Active route requires host machine tunnel",
                ));
            }
        }
        if self.config.fail_closed_on_tunnel_drop && !self.is_ws_connected() {
            self.record_rejection();
            return Err(CoreError::unavailable(
                "tunnel_fail_closed",
                "Cannot dial direct while browser tunnel control WS is disconnected",
            ));
        }

        let cancel = CancellationToken::new();
        let id = self.next_direct_id.fetch_add(1, Ordering::Relaxed);
        self.direct_cancels.lock().await.insert(id, cancel.clone());
        self.sync_shared_state().await;

        let policy = self.current_network_policy();
        let dial_res = self
            .direct_dialer
            .connect(host, port, &policy, &cancel)
            .await;

        match dial_res {
            Ok(stream) => Ok((
                stream,
                DirectGuard {
                    id,
                    cancel,
                    core: Arc::clone(self),
                },
            )),
            Err(e) => {
                self.remove_direct(id).await;
                self.record_rejection();
                Err(e)
            }
        }
    }

    fn current_network_policy(&self) -> ComputerNetworkPolicy {
        // Fallback policy is enforced when no live reconciler policy override is set.
        if let Some(ref rec) = self.config.network_reconciler
            && let Some(applied) = rec.last_applied_policy()
        {
            return applied;
        }
        self.config.fallback_network_policy.clone()
    }

    async fn remove_stream(&self, stream_id: u32) {
        if let Some(entry) = self.streams.lock().await.remove(&stream_id) {
            entry.cancel.cancel();
        }
        self.sync_shared_state().await;
    }

    async fn remove_direct(&self, id: u64) {
        if let Some(tok) = self.direct_cancels.lock().await.remove(&id) {
            tok.cancel();
        }
        self.sync_shared_state().await;
    }

    /// Immediately cancel & clear EVERY in-flight tunneled and direct stream.
    pub async fn fence_all(&self, reason: &str) {
        {
            let mut map = self.streams.lock().await;
            for (_, mut entry) in map.drain() {
                if let Some(rtx) = entry.ready_tx.take() {
                    let _ = rtx.send(Err(reason.to_owned()));
                }
                let _ = entry
                    .inbound_tx
                    .try_send(StreamEvent::Reset(Some(reason.to_owned())));
                entry.cancel.cancel();
            }
        }
        {
            let mut directs = self.direct_cancels.lock().await;
            for (_, tok) in directs.drain() {
                tok.cancel();
            }
        }
        self.sync_shared_state().await;
    }

    async fn on_ws_disconnected(&self, reason: &str) {
        self.ws_connected.store(false, Ordering::Release);
        *self.ws_out.write().await = None;
        if self.config.fail_closed_on_tunnel_drop {
            *self.route.write().await = RouteDecision::Unavailable {
                reason: reason.to_owned(),
            };
        }
        *self.last_error.lock().expect("last_error") = Some(reason.to_owned());
        self.fence_all(reason).await;
        self.route_notify.notify_waiters();
    }

    async fn handle_inbound_frame(&self, frame: MuxFrame, ws_out: &WsOutChannels) {
        match frame.frame_type {
            MuxFrameType::Control => {
                let Ok(ctrl) = frame.parse_control() else {
                    self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                match ctrl {
                    ControlMessage::Route {
                        mode,
                        machine_id,
                        revision,
                        epoch,
                        stream_window,
                        available,
                        ..
                    } => {
                        let new_route = if !available {
                            RouteDecision::Unavailable {
                                reason: "route_unavailable".to_owned(),
                            }
                        } else if mode.eq_ignore_ascii_case("server") {
                            RouteDecision::Server {
                                epoch: epoch.clone(),
                                revision,
                            }
                        } else if mode.eq_ignore_ascii_case("device")
                            || mode.eq_ignore_ascii_case("machine")
                        {
                            match machine_id.filter(|s| !s.trim().is_empty()) {
                                Some(mid) => RouteDecision::Machine {
                                    machine_id: mid,
                                    epoch: epoch.clone(),
                                    stream_window: clamp_stream_window(stream_window),
                                    revision,
                                },
                                None => RouteDecision::Unavailable {
                                    reason: "missing_route_machine_id".to_owned(),
                                },
                            }
                        } else {
                            RouteDecision::Unavailable {
                                reason: format!("unsupported_route_mode:{mode}"),
                            }
                        };

                        let changed = {
                            let mut rg = self.route.write().await;
                            let prev_changed = *rg != new_route;
                            *rg = new_route.clone();
                            prev_changed
                        };

                        if changed {
                            self.fence_all("route_epoch_changed").await;
                        }

                        // Only acknowledge Applied back to server when the route is valid & usable (`P2-6`),
                        // and deliver reliably over the high-priority control channel (`P1-3`).
                        match &new_route {
                            RouteDecision::Machine { .. } | RouteDecision::Server { .. } => {
                                let seq = self.control_seq.fetch_add(1, Ordering::Relaxed);
                                if let Ok(ack) = MuxFrame::control_json(&ControlMessage::Applied {
                                    sequence: seq,
                                    epoch,
                                }) && !ws_out.send_ctrl_reliable(ack).await
                                {
                                    warn!("Failed to send Control::Applied over browser tunnel WS");
                                }
                                *self.last_error.lock().expect("last_error") = None;
                            }
                            RouteDecision::Unavailable { reason } => {
                                *self.last_error.lock().expect("last_error") = Some(reason.clone());
                            }
                        }

                        self.sync_shared_state().await;
                        self.route_notify.notify_waiters();
                    }
                    ControlMessage::Invalidate { .. } => {
                        *self.route.write().await = RouteDecision::Unavailable {
                            reason: "route_invalidated".to_owned(),
                        };
                        self.fence_all("route_invalidated").await;
                        self.route_notify.notify_waiters();
                    }
                    _ => {}
                }
            }
            MuxFrameType::Ready => {
                let sid = frame.stream_id;
                let mut map = self.streams.lock().await;
                if let Some(entry) = map.get_mut(&sid) {
                    if let Some(rtx) = entry.ready_tx.take() {
                        let _ = rtx.send(Ok(()));
                    }
                } else {
                    self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            MuxFrameType::Error => {
                let sid = frame.stream_id;
                let code = frame
                    .parse_error()
                    .map(|p| p.code)
                    .unwrap_or_else(|_| "stream_error".to_owned());
                let removed = self.streams.lock().await.remove(&sid);
                if let Some(mut entry) = removed {
                    if let Some(rtx) = entry.ready_tx.take() {
                        let _ = rtx.send(Err(code.clone()));
                    }
                    let _ = entry.inbound_tx.try_send(StreamEvent::Reset(Some(code)));
                    entry.cancel.cancel();
                    self.sync_shared_state().await;
                } else {
                    self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            MuxFrameType::Data => {
                let sid = frame.stream_id;
                let target = {
                    let map = self.streams.lock().await;
                    map.get(&sid)
                        .map(|e| (e.inbound_tx.clone(), e.cancel.clone()))
                };
                if let Some((tx, cancel)) = target {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {}
                        res = tx.send(StreamEvent::Data(frame.payload)) => {
                            if res.is_err() {
                                self.remove_stream(sid).await;
                            }
                        }
                    }
                } else {
                    self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            MuxFrameType::Window => {
                let sid = frame.stream_id;
                let Ok(inc) = frame.parse_window_increment() else {
                    self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                let target = {
                    let map = self.streams.lock().await;
                    map.get(&sid)
                        .map(|e| (Arc::clone(&e.send_credit), Arc::clone(&e.credit_notify)))
                };
                if let Some((credit, notify)) = target {
                    let _ = credit.fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                        Some(cur.saturating_add(inc))
                    });
                    notify.notify_waiters();
                } else {
                    self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            MuxFrameType::Fin => {
                let sid = frame.stream_id;
                let target = {
                    let map = self.streams.lock().await;
                    map.get(&sid)
                        .map(|e| (e.inbound_tx.clone(), e.cancel.clone()))
                };
                if let Some((tx, cancel)) = target {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {}
                        _ = tx.send(StreamEvent::Fin) => {}
                    }
                } else {
                    self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            MuxFrameType::Reset => {
                let sid = frame.stream_id;
                let removed = self.streams.lock().await.remove(&sid);
                if let Some(mut entry) = removed {
                    if let Some(rtx) = entry.ready_tx.take() {
                        let _ = rtx.send(Err("stream_reset".to_owned()));
                    }
                    let _ = entry.inbound_tx.try_send(StreamEvent::Reset(None));
                    entry.cancel.cancel();
                    self.sync_shared_state().await;
                } else {
                    self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            MuxFrameType::Open => {
                self.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn clamp_stream_window(window: u32) -> u32 {
    if window == 0 {
        DEFAULT_STREAM_WINDOW
    } else {
        window.clamp(16 * 1024, MAX_STREAM_WINDOW)
    }
}

/// Persistent WS reconnect loop with exponential backoff and Fail-Closed fencing on drop.
pub async fn run_ws_reconnect_loop(core: Arc<TunnelCore>, cancel: CancellationToken) {
    let initial_ms = core.config.reconnect_initial_ms.max(25);
    let max_ms = core.config.reconnect_max_ms.max(initial_ms);
    let mut backoff_ms = initial_ms;

    loop {
        if cancel.is_cancelled() {
            break;
        }

        match run_single_ws_session(&core, &cancel).await {
            Ok(()) => {
                if cancel.is_cancelled() {
                    break;
                }
                backoff_ms = initial_ms;
                core.on_ws_disconnected("ws_closed").await;
            }
            Err(err) => {
                if cancel.is_cancelled() {
                    break;
                }
                warn!(error = %err, backoff_ms, "Browser tunnel WS disconnected; fail-closed and scheduling reconnect");
                core.on_ws_disconnected(&err).await;
            }
        }

        core.reconnect_attempts.fetch_add(1, Ordering::Relaxed);
        core.sync_shared_state().await;

        let sleep_dur = Duration::from_millis(backoff_ms);
        backoff_ms = backoff_ms.saturating_mul(2).min(max_ms);

        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(sleep_dur) => {}
        }
    }

    core.on_ws_disconnected("tunnel_stopped").await;
}

async fn run_single_ws_session(
    core: &Arc<TunnelCore>,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let ws_url = core.config.resolved_ws_url().map_err(|e| e.to_string())?;
    let mut req = ws_url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("Invalid WS request: {e}"))?;

    {
        let headers = req.headers_mut();
        headers.insert(
            "Sec-WebSocket-Protocol",
            NETWORK_PROTOCOL.parse().expect("valid protocol header"),
        );
        headers.insert(
            "Authorization",
            format!("Bearer {}", core.config.control_token)
                .parse()
                .map_err(|_| "Invalid control token header".to_owned())?,
        );
        if let Some(cid) = core.config.computer_id {
            headers.insert(
                "x-botseat-computer-id",
                cid.to_string().parse().expect("valid uuid header"),
            );
        }
        // Internal WS endpoints strictly reject Origin headers.
        headers.remove("Origin");
    }

    let ws_stream = connect_ws_with_optional_fwmark(req, &ws_url, core.config.use_fwmark).await?;
    let (mut ws_sink, mut ws_reader) = ws_stream.split();
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<MuxFrame>(WS_CTRL_QUEUE_CAP);
    let (data_tx, mut data_rx) = mpsc::channel::<MuxFrame>(WS_OUTBOUND_QUEUE_CAP);
    let ws_out = WsOutChannels { ctrl_tx, data_tx };

    core.ws_connected.store(true, Ordering::Release);
    *core.ws_out.write().await = Some(ws_out.clone());
    core.sync_shared_state().await;
    core.route_notify.notify_waiters();
    info!(url = %ws_url, "BrowserTunnelClient connected to botseat-server");

    let session_cancel = cancel.child_token();
    let writer_cancel = session_cancel.clone();
    let writer_task = tokio::spawn(async move {
        loop {
            let next_frame = tokio::select! {
                biased;
                _ = writer_cancel.cancelled() => {
                    let _ = ws_sink.send(WsMessage::Close(None)).await;
                    break;
                }
                maybe_ctrl = ctrl_rx.recv() => maybe_ctrl,
                maybe_data = data_rx.recv() => maybe_data,
            };
            let Some(frame) = next_frame else { break };
            match frame.encode() {
                Ok(encoded) => {
                    if ws_sink
                        .send(WsMessage::Binary(encoded.into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(e) => {
                    debug!(error = %e, "Skipping invalid outbound mux frame");
                }
            }
        }
    });

    let mut disconnect_err: Option<String> = None;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            next_msg = ws_reader.next() => {
                match next_msg {
                    Some(Ok(WsMessage::Binary(raw))) => {
                        match MuxFrame::decode(&raw) {
                            Ok(frame) => {
                                core.handle_inbound_frame(frame, &ws_out).await;
                            }
                            Err(e) => {
                                debug!(error = %e, "Dropping malformed inbound mux frame");
                                core.stale_frames_dropped.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None => {
                        break;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        disconnect_err = Some(format!("ws_read_error: {e}"));
                        break;
                    }
                }
            }
        }
    }

    session_cancel.cancel();
    let _ = writer_task.await;

    match disconnect_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

async fn connect_ws_with_optional_fwmark(
    req: tokio_tungstenite::tungstenite::handshake::client::Request,
    ws_url: &str,
    use_fwmark: bool,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>, String>
{
    #[cfg(target_os = "linux")]
    if use_fwmark {
        let parsed = Url::parse(ws_url).map_err(|e| format!("Invalid WS URL: {e}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "WS URL missing host".to_owned())?;
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| "WS URL missing port".to_owned())?;
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("WS DNS resolve failed: {e}"))?
            .collect();
        let mut connected_tcp = None;
        let mut last_err = "WS TCP connect failed".to_owned();
        for addr in addrs {
            match connect_tcp_marked(addr, true, Duration::from_millis(TCP_DIAL_TIMEOUT_MS)).await {
                Ok(tcp) => {
                    connected_tcp = Some(tcp);
                    break;
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        let tcp = connected_tcp.ok_or(last_err)?;
        let (ws, _) = tokio_tungstenite::client_async_tls_with_config(req, tcp, None, None)
            .await
            .map_err(|e| format!("WS handshake failed: {e}"))?;
        return Ok(ws);
    }

    let _ = (ws_url, use_fwmark);
    let (ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .map_err(|e| format!("WS connect failed: {e}"))?;
    Ok(ws)
}

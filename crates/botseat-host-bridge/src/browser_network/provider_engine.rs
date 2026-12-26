//! Pure Rust `BrowserNetworkProviderEngine` implementing `botseat-browser-network.v1`
//! 12-byte binary frame multiplexing, 2s lease renewal, epoch fencing, strict Public-Only
//! DNS & IP filtering, and RFC 8305 Happy Eyeballs staggered TCP dialing (`FP-092`).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    ControlMessage, DEFAULT_STREAM_WINDOW, DNS_TIMEOUT_MS, HAPPY_EYEBALLS_DELAY_MS, MAX_DATA_BYTES,
    MAX_DIAL_ADDRESSES, MAX_STREAM_WINDOW, MuxFrame, MuxFrameType, NETWORK_PROTOCOL, OpenTarget,
    RENEW_MS, TCP_DIAL_TIMEOUT_MS, TOTAL_DIAL_TIMEOUT_MS, canonicalize_public_host,
    interleave_happy_eyeballs, validate_public_dns_results,
};
use futures_util::{SinkExt, StreamExt};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::browser_network::consent_store::NetworkConsentStore;
use crate::browser_network::mux::MuxStreamTable;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSharingStatus {
    pub connected: bool,
    pub active_epoch: Option<String>,
    pub active_streams: usize,
    pub last_error: Option<String>,
}

/// Injectable DNS resolver for strict Public-Only testing and production system lookups.
#[async_trait]
pub trait DnsResolver: Send + Sync {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, CoreError>;
}

/// Production Tokio system DNS resolver (`5 s` timeout).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemDnsResolver;

#[async_trait]
impl DnsResolver for SystemDnsResolver {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, CoreError> {
        let lookup = tokio::time::timeout(
            Duration::from_millis(DNS_TIMEOUT_MS),
            tokio::net::lookup_host((host, port)),
        )
        .await
        .map_err(|_| CoreError::unavailable("dns_failed", "DNS lookup timed out"))?
        .map_err(|e| CoreError::unavailable("dns_failed", format!("DNS lookup failed: {e}")))?;

        let ips: Vec<IpAddr> = lookup.map(|sa| sa.ip()).collect();
        Ok(ips)
    }
}

/// Injectable TCP dialer enabling both real production TCP streams and loopback/chaos tests.
#[async_trait]
pub trait TcpDialer: Send + Sync {
    async fn connect(&self, addr: SocketAddr) -> Result<TcpStream, CoreError>;
}

/// Production Public-Only TCP dialer with `3 s` per-address timeout.
#[derive(Debug, Default, Clone, Copy)]
pub struct PublicOnlyTcpDialer;

#[async_trait]
impl TcpDialer for PublicOnlyTcpDialer {
    async fn connect(&self, addr: SocketAddr) -> Result<TcpStream, CoreError> {
        let stream = tokio::time::timeout(
            Duration::from_millis(TCP_DIAL_TIMEOUT_MS),
            TcpStream::connect(addr),
        )
        .await
        .map_err(|_| CoreError::unavailable("connect_timeout", "TCP connect timed out"))?
        .map_err(|e| {
            CoreError::unavailable("connect_failed", format!("TCP connect failed: {e}"))
        })?;
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }
}

/// Validate target host & DNS answers under strict Public-Only rules, then dial via staggered
/// Happy Eyeballs (`250 ms` stagger, `3 s` per attempt, `15 s` total, max `8` addresses).
pub async fn dial_public_target(
    target: &OpenTarget,
    resolver: &dyn DnsResolver,
    dialer: &dyn TcpDialer,
    cancel: &CancellationToken,
) -> Result<TcpStream, CoreError> {
    target.validate()?;
    let canonical = canonicalize_public_host(&target.host)?;

    let resolved_ips = if let Ok(ip) = canonical.parse::<IpAddr>() {
        validate_public_dns_results(&[ip])?
    } else {
        let raw_ips = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(CoreError::conflict("network_epoch_stale", "Dial cancelled by epoch fence"));
            }
            res = resolver.resolve(&canonical, target.port) => res?,
        };
        validate_public_dns_results(&raw_ips)?
    };

    let candidates = interleave_happy_eyeballs(&resolved_ips, MAX_DIAL_ADDRESSES);
    if candidates.is_empty() {
        return Err(CoreError::unavailable("dns_failed", "No usable public IPs"));
    }

    let deadline = tokio::time::Instant::now() + Duration::from_millis(TOTAL_DIAL_TIMEOUT_MS);
    let mut last_err = CoreError::unavailable("connect_failed", "All dial attempts failed");

    for (idx, ip) in candidates.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(CoreError::conflict(
                "network_epoch_stale",
                "Dial cancelled by epoch fence",
            ));
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(CoreError::unavailable(
                "connect_timeout",
                "Happy Eyeballs total dial timeout (15s) exceeded",
            ));
        }
        if idx > 0 {
            let wait = Duration::from_millis(HAPPY_EYEBALLS_DELAY_MS).min(deadline - now);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(CoreError::conflict("network_epoch_stale", "Dial cancelled"));
                }
                _ = tokio::time::sleep(wait) => {}
            }
        }
        let addr = SocketAddr::new(ip, target.port);
        let attempt = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(CoreError::conflict("network_epoch_stale", "Dial cancelled"));
            }
            res = dialer.connect(addr) => res,
        };
        match attempt {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = e,
        }
    }

    Err(last_err)
}

#[derive(Debug, Clone)]
pub struct BrowserNetworkProviderConfig {
    pub server_url: String,
    pub machine_id: Uuid,
    pub credential: String,
    pub connection_id: Uuid,
    pub deployment_id: Uuid,
    pub max_window: u32,
}

impl BrowserNetworkProviderConfig {
    pub fn ws_url(&self) -> Result<String, CoreError> {
        let trimmed = self.server_url.trim_end_matches('/');
        let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = trimmed.strip_prefix("http://") {
            format!("ws://{rest}")
        } else if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
            trimmed.to_owned()
        } else {
            return Err(CoreError::validation(
                "invalid_server_url",
                "server_url must start with http://, https://, ws://, or wss://",
            ));
        };
        Ok(format!("{ws_base}/api/v0/machines/channel/browser-network"))
    }
}

/// Shared pure Rust browser network provider engine for Desktop & Mobile hosts.
pub struct BrowserNetworkProviderEngine {
    config: BrowserNetworkProviderConfig,
    resolver: Arc<dyn DnsResolver>,
    dialer: Arc<dyn TcpDialer>,
    mux: Arc<Mutex<MuxStreamTable>>,
    seq: AtomicU64,
    status: Arc<Mutex<NetworkSharingStatus>>,
}

impl BrowserNetworkProviderEngine {
    pub fn new(config: BrowserNetworkProviderConfig) -> Self {
        Self::with_network(
            config,
            Arc::new(SystemDnsResolver),
            Arc::new(PublicOnlyTcpDialer),
        )
    }

    pub fn with_network(
        mut config: BrowserNetworkProviderConfig,
        resolver: Arc<dyn DnsResolver>,
        dialer: Arc<dyn TcpDialer>,
    ) -> Self {
        if config.max_window != DEFAULT_STREAM_WINDOW && config.max_window != MAX_STREAM_WINDOW {
            config.max_window = DEFAULT_STREAM_WINDOW;
        }
        Self {
            mux: Arc::new(Mutex::new(MuxStreamTable::new(config.max_window))),
            config,
            resolver,
            dialer,
            seq: AtomicU64::new(1),
            status: Arc::new(Mutex::new(NetworkSharingStatus {
                connected: false,
                active_epoch: None,
                active_streams: 0,
                last_error: None,
            })),
        }
    }

    pub async fn status(&self) -> NetworkSharingStatus {
        let mux = self.mux.lock().await;
        let mut st = self.status.lock().await.clone();
        st.active_epoch = mux.current_epoch().map(str::to_owned);
        st.active_streams = mux.active_count();
        st
    }

    /// Verify local consent for `<serverUrl>#<deploymentId>` BEFORE opening the egress WS tunnel.
    pub fn assert_local_consent(&self, consent: &NetworkConsentStore) -> Result<(), CoreError> {
        if !consent.is_consented(&self.config.server_url, self.config.deployment_id)? {
            return Err(CoreError::forbidden(
                "network_consent_required",
                "User has not consented to browser network sharing for this server deployment",
            ));
        }
        Ok(())
    }

    /// Run the outbound `botseat-browser-network.v1` provider loop until `cancel` is triggered
    /// or the WebSocket terminates. On exit (or on `invalidate`), EVERY active stream is fenced
    /// and destroyed immediately.
    pub async fn run_session(
        &self,
        consent: Option<&NetworkConsentStore>,
        cancel: CancellationToken,
    ) -> Result<(), CoreError> {
        self.run_session_with_ready(consent, cancel, None).await
    }

    /// Same as [`Self::run_session`], optionally signaling `on_connected` ONLY after the
    /// WebSocket handshake succeeds and the initial lease frame is queued.
    pub async fn run_session_with_ready(
        &self,
        consent: Option<&NetworkConsentStore>,
        cancel: CancellationToken,
        on_connected: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Result<(), CoreError> {
        if let Some(store) = consent {
            self.assert_local_consent(store)?;
        }

        let ws_url = self.config.ws_url()?;
        let mut req = ws_url
            .into_client_request()
            .map_err(|e| CoreError::validation("invalid_ws_url", e.to_string()))?;
        let headers = req.headers_mut();
        headers.insert(
            "Sec-WebSocket-Protocol",
            NETWORK_PROTOCOL.parse().expect("valid subprotocol"),
        );
        headers.insert(
            "Authorization",
            format!("Bearer {}", self.config.credential)
                .parse()
                .map_err(|_| {
                    CoreError::validation("invalid_credential", "Bad credential header")
                })?,
        );
        headers.insert(
            "x-botseat-machine-id",
            self.config
                .machine_id
                .to_string()
                .parse()
                .expect("valid uuid header"),
        );
        headers.insert(
            "x-botseat-connection-id",
            self.config
                .connection_id
                .to_string()
                .parse()
                .expect("valid uuid header"),
        );
        // Explicitly ensure NO `Origin` header is sent on native provider WS connections!
        headers.remove("Origin");

        let (ws_stream, _resp) = tokio_tungstenite::connect_async(req)
            .await
            .map_err(|e| CoreError::unavailable("network_ws_connect_failed", e.to_string()))?;

        {
            let mut st = self.status.lock().await;
            st.connected = true;
            st.last_error = None;
        }

        let (mut ws_sink, mut ws_reader) = ws_stream.split();
        let (out_tx, mut out_rx) = mpsc::channel::<MuxFrame>(256);

        // Writer task
        let writer_cancel = cancel.clone();
        let writer_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = writer_cancel.cancelled() => {
                        let _ = ws_sink.send(WsMessage::Close(None)).await;
                        break;
                    }
                    maybe_frame = out_rx.recv() => {
                        let Some(frame) = maybe_frame else { break };
                        if let Ok(encoded) = frame.encode()
                            && ws_sink.send(WsMessage::Binary(encoded.into())).await.is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });

        // Send initial lease immediately, then renew every `RENEW_MS` (2s)
        let send_lease = |tx: &mpsc::Sender<MuxFrame>, seq: &AtomicU64, dep: Uuid, win: u32| {
            let n = seq.fetch_add(1, Ordering::Relaxed);
            let msg = ControlMessage::Lease {
                sequence: n,
                nonce: generate_nonce_43(),
                deployment_id: dep.to_string(),
                max_window: win,
            };
            if let Ok(frame) = MuxFrame::control_json(&msg) {
                let _ = tx.try_send(frame);
            }
        };
        send_lease(
            &out_tx,
            &self.seq,
            self.config.deployment_id,
            self.config.max_window,
        );
        if let Some(tx) = on_connected {
            let _ = tx.send(());
        }

        let mut renew_interval = tokio::time::interval(Duration::from_millis(RENEW_MS));
        renew_interval.tick().await; // consume initial immediate tick

        // Per-stream ingress data channels (from WS -> TCP socket)
        let stream_writers: Arc<Mutex<HashMap<u32, mpsc::Sender<StreamInbound>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    break;
                }
                _ = renew_interval.tick() => {
                    send_lease(
                        &out_tx,
                        &self.seq,
                        self.config.deployment_id,
                        self.config.max_window,
                    );
                }
                next_msg = ws_reader.next() => {
                    let Some(msg_res) = next_msg else { break };
                    let Ok(msg) = msg_res else { break };
                    match msg {
                        WsMessage::Binary(raw) => {
                            let Ok(frame) = MuxFrame::decode(&raw) else {
                                continue;
                            };
                            self.handle_inbound_frame(frame, &out_tx, &stream_writers).await;
                        }
                        WsMessage::Close(_) => break,
                        _ => {}
                    }
                }
            }
        }

        // Fence & destroy ALL active streams on exit so no stale socket survives!
        self.mux.lock().await.fence_all();
        stream_writers.lock().await.clear();
        writer_task.abort();
        {
            let mut st = self.status.lock().await;
            st.connected = false;
        }
        Ok(())
    }

    async fn handle_inbound_frame(
        &self,
        frame: MuxFrame,
        out_tx: &mpsc::Sender<MuxFrame>,
        stream_writers: &Arc<Mutex<HashMap<u32, mpsc::Sender<StreamInbound>>>>,
    ) {
        match frame.frame_type {
            MuxFrameType::Control => {
                let Ok(ctrl) = frame.parse_control() else {
                    return;
                };
                match ctrl {
                    ControlMessage::Route {
                        epoch,
                        stream_window,
                        ..
                    } => {
                        let fenced = self
                            .mux
                            .lock()
                            .await
                            .set_epoch(epoch.clone(), stream_window);
                        if !fenced.is_empty() {
                            let mut map = stream_writers.lock().await;
                            for sid in fenced {
                                map.remove(&sid);
                            }
                        }
                        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                        if let Ok(ack) = MuxFrame::control_json(&ControlMessage::Applied {
                            sequence: seq,
                            epoch,
                        }) {
                            let _ = out_tx.send(ack).await;
                        }
                    }
                    ControlMessage::Invalidate { .. } => {
                        let fenced = self.mux.lock().await.fence_all();
                        let mut map = stream_writers.lock().await;
                        for sid in fenced {
                            map.remove(&sid);
                        }
                    }
                    _ => {}
                }
            }
            MuxFrameType::Open => {
                let sid = frame.stream_id;
                let target = match frame.parse_open() {
                    Ok(t) => t,
                    Err(e) => {
                        if let Ok(err_f) = MuxFrame::stream_error(sid, e.code()) {
                            let _ = out_tx.send(err_f).await;
                        }
                        return;
                    }
                };
                let stream_cancel = match self.mux.lock().await.open_stream(sid, &target.epoch) {
                    Ok(tok) => tok,
                    Err(e) => {
                        if let Ok(err_f) = MuxFrame::stream_error(sid, e.code()) {
                            let _ = out_tx.send(err_f).await;
                        }
                        return;
                    }
                };

                let (in_tx, in_rx) = mpsc::channel::<StreamInbound>(64);
                stream_writers.lock().await.insert(sid, in_tx);

                let resolver = Arc::clone(&self.resolver);
                let dialer = Arc::clone(&self.dialer);
                let mux = Arc::clone(&self.mux);
                let out_tx_c = out_tx.clone();
                let writers_c = Arc::clone(stream_writers);

                tokio::spawn(async move {
                    run_proxied_stream(
                        sid,
                        target,
                        resolver,
                        dialer,
                        mux,
                        out_tx_c,
                        in_rx,
                        writers_c,
                        stream_cancel,
                    )
                    .await;
                });
            }
            MuxFrameType::Data => {
                let sid = frame.stream_id;
                if let Some(tx) = stream_writers.lock().await.get(&sid).cloned() {
                    let _ = tx.send(StreamInbound::Data(frame.payload)).await;
                }
            }
            MuxFrameType::Window => {
                if let Ok(inc) = frame.parse_window_increment() {
                    let _ = self.mux.lock().await.add_send_credit(frame.stream_id, inc);
                }
            }
            MuxFrameType::Fin => {
                let sid = frame.stream_id;
                if let Some(tx) = stream_writers.lock().await.get(&sid).cloned() {
                    let _ = tx.send(StreamInbound::Fin).await;
                }
                let _ = self.mux.lock().await.mark_peer_fin(sid);
            }
            MuxFrameType::Reset => {
                let sid = frame.stream_id;
                self.mux.lock().await.close_stream(sid);
                stream_writers.lock().await.remove(&sid);
            }
            MuxFrameType::Ready | MuxFrameType::Error => {}
        }
    }
}

enum StreamInbound {
    Data(Vec<u8>),
    Fin,
}

#[allow(clippy::too_many_arguments)]
async fn run_proxied_stream(
    stream_id: u32,
    target: OpenTarget,
    resolver: Arc<dyn DnsResolver>,
    dialer: Arc<dyn TcpDialer>,
    mux: Arc<Mutex<MuxStreamTable>>,
    out_tx: mpsc::Sender<MuxFrame>,
    mut in_rx: mpsc::Receiver<StreamInbound>,
    writers: Arc<Mutex<HashMap<u32, mpsc::Sender<StreamInbound>>>>,
    cancel: CancellationToken,
) {
    let tcp = match dial_public_target(&target, resolver.as_ref(), dialer.as_ref(), &cancel).await {
        Ok(s) => s,
        Err(e) => {
            if !cancel.is_cancelled()
                && let Ok(err_f) = MuxFrame::stream_error(stream_id, e.code())
            {
                let _ = out_tx.send(err_f).await;
            }
            mux.lock().await.close_stream(stream_id);
            writers.lock().await.remove(&stream_id);
            return;
        }
    };

    if cancel.is_cancelled() {
        drop(tcp);
        mux.lock().await.close_stream(stream_id);
        writers.lock().await.remove(&stream_id);
        return;
    }

    if let Ok(ready) = MuxFrame::ready(stream_id)
        && out_tx.send(ready).await.is_err()
    {
        mux.lock().await.close_stream(stream_id);
        writers.lock().await.remove(&stream_id);
        return;
    }

    let (mut tcp_r, mut tcp_w) = tcp.into_split();

    // Pump WS -> TCP
    let cancel_w = cancel.clone();
    let out_tx_w = out_tx.clone();
    let write_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel_w.cancelled() => break,
                item = in_rx.recv() => {
                    let Some(msg) = item else { break };
                    match msg {
                        StreamInbound::Data(buf) => {
                            let len = buf.len() as u32;
                            if tcp_w.write_all(&buf).await.is_err() {
                                break;
                            }
                            if len > 0 && let Ok(wf) = MuxFrame::window(stream_id, len) {
                                let _ = out_tx_w.send(wf).await;
                            }
                        }
                        StreamInbound::Fin => {
                            let _ = tcp_w.shutdown().await;
                            break;
                        }
                    }
                }
            }
        }
    });

    // Pump TCP -> WS
    let mut buf = vec![0u8; MAX_DATA_BYTES.min(32 * 1024)];
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                break;
            }
            read_res = tcp_r.read(&mut buf) => {
                match read_res {
                    Ok(0) => {
                        if let Ok(fin) = MuxFrame::fin(stream_id) {
                            let _ = out_tx.send(fin).await;
                        }
                        let _ = mux.lock().await.mark_local_fin(stream_id);
                        break;
                    }
                    Ok(n) => {
                        if let Ok(df) = MuxFrame::data(stream_id, buf[..n].to_vec())
                            && out_tx.send(df).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(_) => {
                        if let Ok(rst) = MuxFrame::reset(stream_id) {
                            let _ = out_tx.send(rst).await;
                        }
                        break;
                    }
                }
            }
        }
    }

    write_task.abort();
    mux.lock().await.close_stream(stream_id);
    writers.lock().await.remove(&stream_id);
}

fn generate_nonce_43() -> String {
    let mut raw = [0u8; 32];
    let _ = SystemRandom::new().fill(&mut raw);
    URL_SAFE_NO_PAD.encode(raw)
}

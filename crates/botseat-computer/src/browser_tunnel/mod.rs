//! Real `botseat-browser-network.v1` tunnel client + local SOCKS5 (`:18791`) data plane
//! for `botseat-computer` (`Spec 007 FP-054` <-> `Spec 013 FP-092`).
//!
//! Architecture:
//! - [`ws_client`] maintains the authenticated WebSocket connection to `botseat-server`
//!   (`/api/internal/browser-network/channel?computerId=<id>` or `/api/internal/browser-network/ws`),
//!   processes 12-byte big-endian binary mux frames (`Control::Route`, `Control::Invalidate`,
//!   `Open`, `Ready`, `Error`, `Data`, `Window`, `Fin`, `Reset`), enforces epoch fencing and
//!   Fail-Closed semantics on tunnel drop, and reconnects with exponential backoff.
//! - [`socks5`] runs the local RFC 1928 SOCKS5 server (default `127.0.0.1:18791`, `127.0.0.1:0`
//!   in tests) routing `CONNECT` streams through the WS mux tunnel in `"device"` / `"machine"`
//!   mode, through Public-Only + `ComputerNetworkPolicy`-checked direct egress in `"server"` mode,
//!   or rejecting Fail-Closed when no valid authoritative route is active.

pub mod socks5;
pub mod ws_client;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    DNS_TIMEOUT_MS, HAPPY_EYEBALLS_DELAY_MS, MAX_DIAL_ADDRESSES, RECONNECT_MAX_MS,
    TCP_DIAL_TIMEOUT_MS, TOTAL_DIAL_TIMEOUT_MS, canonicalize_public_host,
    interleave_happy_eyeballs, validate_public_dns_results,
};
use botseat_core::network_policy::{ComputerNetworkPolicy, ComputerNetworkPolicyMode};
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
#[cfg(target_os = "linux")]
use tracing::debug;
use tracing::info;
use url::Url;
use uuid::Uuid;

use crate::network::browser_tunnel::{BrowserNetworkState, DEFAULT_SOCKS5_PORT};
use crate::network::policy_reconciler::NetworkPolicyReconciler;
use crate::routes::ComputerAppState;

/// Unreachable blackhole SOCKS5 proxy pinned onto Chromium whenever tunnel startup fails under
/// Fail-Closed mode (`P1-1`), guaranteeing Chromium can NEVER silently fall back to direct egress.
pub const FAIL_CLOSED_BLACKHOLE_PROXY: &str = "socks5://127.0.0.1:1";

pub use ws_client::{RouteDecision, StreamEvent, StreamHandle, TunnelCore};

/// Configuration for [`BrowserTunnelClient`] and its local SOCKS5 proxy.
#[derive(Clone)]
pub struct BrowserTunnelConfig {
    /// Server base URL or explicit internal browser-network WebSocket URL.
    pub server_ws_url: String,
    /// Optional virtual computer UUID forwarded via `?computerId=<id>` and `x-botseat-computer-id`.
    pub computer_id: Option<Uuid>,
    /// Internal control token sent in `Authorization: Bearer <token>`.
    pub control_token: String,
    /// Local SOCKS5 bind address (default `127.0.0.1:18791`; tests may bind `127.0.0.1:0`).
    pub socks5_bind_addr: SocketAddr,
    /// Fail-Closed when WS tunnel drops, is invalidated, or before a valid `Route` arrives.
    pub fail_closed_on_tunnel_drop: bool,
    /// Tag outbound sockets with `SO_MARK = 0x4f54` on Linux so tunnel traffic bypasses `botseat0`.
    pub use_fwmark: bool,
    /// Initial exponential backoff delay on WS disconnect.
    pub reconnect_initial_ms: u64,
    /// Maximum exponential backoff delay on WS disconnect (defaults to `RECONNECT_MAX_MS = 4000ms`).
    pub reconnect_max_ms: u64,
    /// Optional `NetworkPolicyReconciler` supplying the active `ComputerNetworkPolicy`.
    pub network_reconciler: Option<Arc<NetworkPolicyReconciler>>,
    /// Explicit fallback `ComputerNetworkPolicy` used when no reconciler is attached.
    pub fallback_network_policy: ComputerNetworkPolicy,
}

impl std::fmt::Debug for BrowserTunnelConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserTunnelConfig")
            .field("server_ws_url", &self.server_ws_url)
            .field("computer_id", &self.computer_id)
            .field("socks5_bind_addr", &self.socks5_bind_addr)
            .field(
                "fail_closed_on_tunnel_drop",
                &self.fail_closed_on_tunnel_drop,
            )
            .field("use_fwmark", &self.use_fwmark)
            .field("reconnect_initial_ms", &self.reconnect_initial_ms)
            .field("reconnect_max_ms", &self.reconnect_max_ms)
            .finish_non_exhaustive()
    }
}

impl BrowserTunnelConfig {
    pub fn new(server_ws_url: impl Into<String>, control_token: impl Into<String>) -> Self {
        Self {
            server_ws_url: server_ws_url.into(),
            computer_id: None,
            control_token: control_token.into(),
            socks5_bind_addr: SocketAddr::from(([127, 0, 0, 1], DEFAULT_SOCKS5_PORT)),
            fail_closed_on_tunnel_drop: true,
            use_fwmark: cfg!(target_os = "linux"),
            reconnect_initial_ms: 200,
            reconnect_max_ms: RECONNECT_MAX_MS,
            network_reconciler: None,
            fallback_network_policy: default_strict_browser_network_policy(),
        }
    }

    /// Build configuration from `botseat-computer` production environment variables when
    /// `BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL` is configured.
    pub fn from_env(
        fallback_control_token: &str,
        network_reconciler: Option<Arc<NetworkPolicyReconciler>>,
    ) -> Option<Self> {
        let server_ws_url = std::env::var("BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())?;

        let computer_id = std::env::var("BOTSEAT_COMPUTER_ID")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .and_then(|s| Uuid::parse_str(&s).ok());

        let control_token = std::env::var("BOTSEAT_COMPUTER_CONTROL_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("BOTSEAT_CONTROL_TOKEN")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| fallback_control_token.to_owned());

        let socks5_bind_addr = std::env::var("BOTSEAT_BROWSER_SOCKS5_ADDR")
            .ok()
            .and_then(|s| s.trim().parse::<SocketAddr>().ok())
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], DEFAULT_SOCKS5_PORT)));

        let fail_closed_on_tunnel_drop = std::env::var("BOTSEAT_BROWSER_TUNNEL_FAIL_CLOSED")
            .ok()
            .map(|v| {
                !matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off"
                )
            })
            .unwrap_or(true);

        Some(Self {
            server_ws_url,
            computer_id,
            control_token,
            socks5_bind_addr,
            fail_closed_on_tunnel_drop,
            use_fwmark: cfg!(target_os = "linux"),
            reconnect_initial_ms: 200,
            reconnect_max_ms: RECONNECT_MAX_MS,
            network_reconciler,
            fallback_network_policy: default_strict_browser_network_policy(),
        })
    }

    /// Resolve the concrete WebSocket URL (normalizing `http(s)://` -> `ws(s)://`, defaulting
    /// bare host URLs to `/api/internal/browser-network/channel`, and attaching `?computerId=`).
    pub fn resolved_ws_url(&self) -> Result<String, CoreError> {
        let raw = self.server_ws_url.trim();
        let converted = if let Some(rest) = raw.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = raw.strip_prefix("http://") {
            format!("ws://{rest}")
        } else if raw.starts_with("ws://") || raw.starts_with("wss://") {
            raw.to_owned()
        } else {
            return Err(CoreError::validation(
                "invalid_ws_url",
                "server_ws_url must start with ws://, wss://, http://, or https://",
            ));
        };

        let mut parsed = Url::parse(&converted)
            .map_err(|e| CoreError::validation("invalid_ws_url", format!("Invalid URL: {e}")))?;

        if parsed.path().is_empty() || parsed.path() == "/" {
            parsed.set_path("/api/internal/browser-network/channel");
        }

        if let Some(cid) = self.computer_id {
            let has_cid = parsed
                .query_pairs()
                .any(|(k, _)| k.eq_ignore_ascii_case("computerId") || k == "computer_id");
            if !has_cid {
                parsed
                    .query_pairs_mut()
                    .append_pair("computerId", &cid.to_string());
            }
        }

        Ok(parsed.into())
    }
}

/// Runtime observability snapshot of the browser tunnel client & local SOCKS5 proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTunnelStatus {
    pub ready: bool,
    pub ws_connected: bool,
    pub mode: String,
    pub active_source: Option<String>,
    pub route_epoch: Option<String>,
    pub active_connections: usize,
    pub fail_closed: bool,
    pub socks5_listen_addr: String,
    pub stale_frames_dropped: u64,
    pub rejected_connections: u64,
    pub reconnect_attempts: u64,
    pub last_error: Option<String>,
}

/// Injectable direct-egress dialer used when `ControlMessage::Route` selects `mode == "server"`.
#[async_trait]
pub trait DirectEgressDialer: Send + Sync {
    async fn connect(
        &self,
        host: &str,
        port: u16,
        policy: &ComputerNetworkPolicy,
        cancel: &CancellationToken,
    ) -> Result<TcpStream, CoreError>;
}

/// Production direct-egress dialer enforcing Public-Only + `ComputerNetworkPolicy` validation,
/// RFC 8305 Happy Eyeballs dialing, and `SO_MARK = 0x4f54` on Linux.
#[derive(Debug, Clone)]
pub struct PublicOnlyDirectDialer {
    pub use_fwmark: bool,
}

#[allow(clippy::derivable_impls)]
impl Default for PublicOnlyDirectDialer {
    fn default() -> Self {
        Self {
            use_fwmark: cfg!(target_os = "linux"),
        }
    }
}

#[async_trait]
impl DirectEgressDialer for PublicOnlyDirectDialer {
    async fn connect(
        &self,
        host: &str,
        port: u16,
        policy: &ComputerNetworkPolicy,
        cancel: &CancellationToken,
    ) -> Result<TcpStream, CoreError> {
        if port == 0 {
            return Err(CoreError::forbidden(
                "destination_blocked",
                "Target port must be 1..=65535",
            ));
        }
        let trimmed = host.trim();
        let unbracketed = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(trimmed);

        let candidates: Vec<IpAddr> = match canonicalize_public_host(trimmed) {
            Ok(canonical) => {
                if let Ok(ip) = canonical.parse::<IpAddr>() {
                    validate_public_dns_results(&[ip])?
                } else {
                    let lookup = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            return Err(CoreError::conflict("network_epoch_stale", "Direct dial cancelled"));
                        }
                        res = tokio::time::timeout(
                            Duration::from_millis(DNS_TIMEOUT_MS),
                            tokio::net::lookup_host((canonical.as_str(), port)),
                        ) => res,
                    };
                    let addrs = lookup
                        .map_err(|_| CoreError::unavailable("dns_failed", "DNS lookup timed out"))?
                        .map_err(|e| {
                            CoreError::unavailable("dns_failed", format!("DNS lookup failed: {e}"))
                        })?;
                    let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
                    validate_public_dns_results(&ips)?
                }
            }
            Err(public_err) => {
                // Only allow a non-public literal IP if it is a non-loopback RFC1918/ULA private IP
                // explicitly permitted by `ComputerNetworkPolicy`.
                if let Ok(ip) = unbracketed.parse::<IpAddr>()
                    && is_private_allowed_by_policy(ip, port, policy)
                {
                    vec![ip]
                } else {
                    return Err(public_err);
                }
            }
        };

        let ordered = interleave_happy_eyeballs(&candidates, MAX_DIAL_ADDRESSES);
        if ordered.is_empty() {
            return Err(CoreError::unavailable("dns_failed", "No usable target IPs"));
        }

        let deadline = tokio::time::Instant::now() + Duration::from_millis(TOTAL_DIAL_TIMEOUT_MS);
        let mut last_err = CoreError::unavailable("connect_failed", "All direct connects failed");

        for (idx, ip) in ordered.into_iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(CoreError::conflict(
                    "network_epoch_stale",
                    "Direct dial cancelled",
                ));
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(CoreError::unavailable(
                    "connect_timeout",
                    "Direct dial total timeout (15s) exceeded",
                ));
            }
            if idx > 0 {
                let wait = Duration::from_millis(HAPPY_EYEBALLS_DELAY_MS).min(deadline - now);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        return Err(CoreError::conflict("network_epoch_stale", "Direct dial cancelled"));
                    }
                    _ = tokio::time::sleep(wait) => {}
                }
            }
            let target_addr = SocketAddr::new(ip, port);
            let attempt = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(CoreError::conflict("network_epoch_stale", "Direct dial cancelled"));
                }
                res = connect_tcp_marked(
                    target_addr,
                    self.use_fwmark,
                    Duration::from_millis(TCP_DIAL_TIMEOUT_MS),
                ) => res,
            };
            match attempt {
                Ok(stream) => return Ok(stream),
                Err(e) => last_err = e,
            }
        }

        Err(last_err)
    }
}

/// Verify whether a non-public literal IP is explicitly allowed by `ComputerNetworkPolicy`.
/// Loopback, unspecified, multicast, broadcast, and link-local addresses are ALWAYS forbidden.
pub fn is_private_allowed_by_policy(ip: IpAddr, port: u16, policy: &ComputerNetworkPolicy) -> bool {
    let is_rfc1918_or_ula = match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
            {
                return false;
            }
            let o = v4.octets();
            v4.is_private() || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            let seg = v6.segments();
            (seg[0] & 0xfe00) == 0xfc00
        }
    };
    if !is_rfc1918_or_ula {
        return false;
    }

    match policy.mode {
        ComputerNetworkPolicyMode::Lan => true,
        ComputerNetworkPolicyMode::Allowlist => policy.rules.iter().any(|rule| {
            port >= rule.port_start && port <= rule.port_end && ip_in_cidr(ip, &rule.cidr)
        }),
    }
}

fn ip_in_cidr(ip: IpAddr, cidr: &str) -> bool {
    let Some((net_str, prefix_str)) = cidr.split_once('/') else {
        return false;
    };
    let Ok(prefix_len) = prefix_str.parse::<u32>() else {
        return false;
    };
    match (ip, net_str.parse::<IpAddr>()) {
        (IpAddr::V4(v4), Ok(IpAddr::V4(net))) if prefix_len <= 32 => {
            let mask = if prefix_len == 0 {
                0u32
            } else {
                u32::MAX << (32 - prefix_len)
            };
            (u32::from(v4) & mask) == (u32::from(net) & mask)
        }
        (IpAddr::V6(v6), Ok(IpAddr::V6(net))) if prefix_len <= 128 => {
            let mask = if prefix_len == 0 {
                0u128
            } else {
                u128::MAX << (128 - prefix_len)
            };
            (u128::from(v6) & mask) == (u128::from(net) & mask)
        }
        _ => false,
    }
}

/// Connect a TCP stream, tagging it with `SO_MARK = 0x4f54` on Linux when `use_fwmark` is enabled
/// (falling back gracefully when the process lacks `CAP_NET_ADMIN`).
pub async fn connect_tcp_marked(
    target: SocketAddr,
    use_fwmark: bool,
    timeout: Duration,
) -> Result<TcpStream, CoreError> {
    let sock = match target {
        SocketAddr::V4(_) => TcpSocket::new_v4(),
        SocketAddr::V6(_) => TcpSocket::new_v6(),
    }
    .map_err(|e| CoreError::unavailable("connect_failed", format!("Socket create failed: {e}")))?;

    #[cfg(target_os = "linux")]
    if use_fwmark {
        let sock_ref = socket2::SockRef::from(&sock);
        if let Err(e) = sock_ref.set_mark(crate::network::BOTSEAT_FWMARK) {
            debug!(
                target = %target,
                error = %e,
                "SO_MARK=0x4f54 unavailable for outbound socket; continuing unmarked"
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = use_fwmark;

    let stream = tokio::time::timeout(timeout, sock.connect(target))
        .await
        .map_err(|_| CoreError::unavailable("connect_timeout", "TCP connect timed out"))?
        .map_err(|e| {
            CoreError::unavailable("connect_failed", format!("TCP connect failed: {e}"))
        })?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Live handle to the running [`BrowserTunnelClient`] + local SOCKS5 proxy.
pub struct BrowserTunnelHandle {
    socks5_addr: SocketAddr,
    core: Arc<TunnelCore>,
    cancel: CancellationToken,
    ws_task: JoinHandle<()>,
    socks5_task: JoinHandle<()>,
}

impl BrowserTunnelHandle {
    pub fn socks5_addr(&self) -> SocketAddr {
        self.socks5_addr
    }

    pub fn socks5_proxy_url(&self) -> String {
        format!("socks5://{}", self.socks5_addr)
    }

    pub fn core(&self) -> &Arc<TunnelCore> {
        &self.core
    }

    pub async fn status(&self) -> BrowserTunnelStatus {
        self.core.status().await
    }

    pub async fn route_decision(&self) -> RouteDecision {
        self.core.route_decision().await
    }

    /// Wait up to `timeout` until the active route satisfies `predicate`.
    pub async fn wait_for_route<F>(
        &self,
        timeout: Duration,
        mut predicate: F,
    ) -> Result<RouteDecision, String>
    where
        F: FnMut(&RouteDecision) -> bool,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.core.route_notified();
            let current = self.core.route_decision().await;
            if predicate(&current) {
                return Ok(current);
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "Timed out waiting for browser tunnel route (last: {current:?})"
                ));
            }
            let _ = tokio::time::timeout(remaining, notified).await;
        }
    }

    /// Gracefully stop both the SOCKS5 listener and the outbound WS mux tunnel,
    /// immediately fencing all in-flight streams.
    pub async fn shutdown(self) {
        self.cancel.cancel();
        self.core.fence_all("shutdown").await;
        let _ = self.ws_task.await;
        let _ = self.socks5_task.await;
    }
}

/// Start a configured `BrowserTunnelClient` + local SOCKS5 proxy and wire it into
/// `ComputerAppState` (`browser_runtime`, `network_probes`, `browser_network_state`) (`P1-1`).
///
/// Fail-Closed startup guarantee: when `config.fail_closed_on_tunnel_drop` is `true` (default)
/// and startup/bind fails, marks `browser_network_state` as fail-closed, pins Chromium to
/// [`FAIL_CLOSED_BLACKHOLE_PROXY`] so direct egress is impossible, and returns `Err` so the
/// daemon exits instead of running fail-open.
pub async fn start_configured_browser_tunnel(
    config: BrowserTunnelConfig,
    state: &ComputerAppState,
    cancel: CancellationToken,
) -> Result<Option<BrowserTunnelHandle>, String> {
    let fail_closed = config.fail_closed_on_tunnel_drop;
    match spawn_browser_tunnel(config, Arc::clone(&state.browser_network_state), cancel).await {
        Ok(handle) => {
            let socks_addr = handle.socks5_addr();
            state
                .browser_runtime
                .set_socks5_proxy(Some(handle.socks5_proxy_url()));
            state.network_probes.set_socks5_proxy(Some(socks_addr));
            info!(
                socks5 = %socks_addr,
                "BrowserTunnelClient + local SOCKS5 proxy started and wired to Chromium & probes"
            );
            Ok(Some(handle))
        }
        Err(err) => {
            if fail_closed {
                if let Ok(mut guard) = state.browser_network_state.lock() {
                    guard.ready = false;
                    guard.mode = "fail_closed".to_owned();
                    guard.active_source = None;
                    guard.verify_failed = true;
                    guard.ws_connected = false;
                    guard.route_epoch = None;
                    guard.fail_closed = true;
                }
                state
                    .browser_runtime
                    .set_socks5_proxy(Some(FAIL_CLOSED_BLACKHOLE_PROXY.to_owned()));
                state
                    .network_probes
                    .set_socks5_proxy(Some(SocketAddr::from(([127, 0, 0, 1], 1))));
                return Err(format!(
                    "BrowserTunnelClient startup failed under fail-closed policy (refusing fail-open direct egress): {err}"
                ));
            }
            Ok(None)
        }
    }
}

/// Spawn the real `BrowserTunnelClient` (WS mux client) and local SOCKS5 proxy server.
pub async fn spawn_browser_tunnel(
    config: BrowserTunnelConfig,
    shared_state: Arc<Mutex<BrowserNetworkState>>,
    cancel: CancellationToken,
) -> Result<BrowserTunnelHandle, String> {
    let dialer: Arc<dyn DirectEgressDialer> = Arc::new(PublicOnlyDirectDialer {
        use_fwmark: config.use_fwmark,
    });
    spawn_browser_tunnel_with_dialer(config, shared_state, dialer, cancel).await
}

/// Spawn the real `BrowserTunnelClient` + local SOCKS5 proxy with a custom [`DirectEgressDialer`].
pub async fn spawn_browser_tunnel_with_dialer(
    config: BrowserTunnelConfig,
    shared_state: Arc<Mutex<BrowserNetworkState>>,
    direct_dialer: Arc<dyn DirectEgressDialer>,
    cancel: CancellationToken,
) -> Result<BrowserTunnelHandle, String> {
    // Validate WS URL up front so configuration errors surface immediately.
    let _ = config.resolved_ws_url().map_err(|e| e.to_string())?;

    let listener = TcpListener::bind(config.socks5_bind_addr)
        .await
        .map_err(|e| {
            format!(
                "Failed to bind browser tunnel SOCKS5 listener on {}: {e}",
                config.socks5_bind_addr
            )
        })?;
    let socks5_addr = listener
        .local_addr()
        .map_err(|e| format!("Failed to read SOCKS5 local_addr: {e}"))?;

    let core = Arc::new(TunnelCore::new(
        config,
        socks5_addr,
        shared_state,
        direct_dialer,
    ));
    core.sync_shared_state().await;

    info!(
        socks5 = %socks5_addr,
        "BrowserTunnelClient local SOCKS5 proxy listening"
    );

    let ws_core = Arc::clone(&core);
    let ws_cancel = cancel.clone();
    let ws_task = tokio::spawn(async move {
        ws_client::run_ws_reconnect_loop(ws_core, ws_cancel).await;
    });

    let socks_core = Arc::clone(&core);
    let socks_cancel = cancel.clone();
    let socks5_task = tokio::spawn(async move {
        socks5::run_socks5_server(listener, socks_core, socks_cancel).await;
    });

    Ok(BrowserTunnelHandle {
        socks5_addr,
        core,
        cancel,
        ws_task,
        socks5_task,
    })
}

/// Default fail-closed `ComputerNetworkPolicy` for browser egress (`Allowlist` with zero rules)
/// so private RFC1918/ULA targets remain blocked until an explicit policy is applied.
pub fn default_strict_browser_network_policy() -> ComputerNetworkPolicy {
    ComputerNetworkPolicy {
        mode: ComputerNetworkPolicyMode::Allowlist,
        rules: Vec::new(),
        revision: 0,
    }
}

/// Helper for validating whether an IPv4/IPv6 address is strictly loopback.
#[allow(dead_code)]
pub(crate) fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4 == Ipv4Addr::LOCALHOST || v4.is_loopback(),
        IpAddr::V6(v6) => v6 == Ipv6Addr::LOCALHOST || v6.is_loopback(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_core::network_policy::ComputerNetworkPolicyRule;

    #[test]
    fn resolves_ws_url_for_base_and_explicit_paths() {
        let mut cfg = BrowserTunnelConfig::new("http://127.0.0.1:8787", "tok");
        let cid = Uuid::now_v7();
        cfg.computer_id = Some(cid);
        let url = cfg.resolved_ws_url().unwrap();
        assert_eq!(
            url,
            format!("ws://127.0.0.1:8787/api/internal/browser-network/channel?computerId={cid}")
        );

        let mut cfg2 =
            BrowserTunnelConfig::new("wss://srv.example.com/api/internal/browser-network/ws", "t");
        cfg2.computer_id = Some(cid);
        assert_eq!(
            cfg2.resolved_ws_url().unwrap(),
            format!("wss://srv.example.com/api/internal/browser-network/ws?computerId={cid}")
        );
    }

    #[test]
    fn direct_policy_blocks_loopback_and_unlisted_private_but_allows_allowlisted_rfc1918() {
        let strict_pol = default_strict_browser_network_policy();
        assert!(!is_private_allowed_by_policy(
            "127.0.0.1".parse().unwrap(),
            80,
            &strict_pol
        ));
        assert!(!is_private_allowed_by_policy(
            "10.0.0.5".parse().unwrap(),
            80,
            &strict_pol
        ));

        let allow_pol = ComputerNetworkPolicy {
            mode: ComputerNetworkPolicyMode::Allowlist,
            rules: vec![ComputerNetworkPolicyRule {
                cidr: "10.20.0.0/16".into(),
                port_start: 8000,
                port_end: 8100,
                description: None,
            }],
            revision: 2,
        };
        assert!(is_private_allowed_by_policy(
            "10.20.1.5".parse().unwrap(),
            8080,
            &allow_pol
        ));
        assert!(!is_private_allowed_by_policy(
            "10.20.1.5".parse().unwrap(),
            9000,
            &allow_pol
        ));
        assert!(!is_private_allowed_by_policy(
            "127.0.0.1".parse().unwrap(),
            8080,
            &allow_pol
        ));
    }
}

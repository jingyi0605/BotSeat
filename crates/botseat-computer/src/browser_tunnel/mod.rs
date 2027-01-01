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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
    /// Optional Hub Gateway upstream SOCKS5 URL (`BOTSEAT_EGRESS_SOCKS5_URL`, e.g.
    /// `socks5h://user:pass@gateway:1080`). When set, `mode == "server"` routes through
    /// this authenticated upstream SOCKS5 proxy instead of dialing destinations directly.
    pub egress_socks5_url: Option<String>,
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
            .field(
                "egress_socks5_configured",
                &self.egress_socks5_url.is_some(),
            )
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
            egress_socks5_url: None,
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

        let egress_socks5_url = std::env::var("BOTSEAT_EGRESS_SOCKS5_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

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
            egress_socks5_url,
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

/// Parsed upstream SOCKS5 proxy endpoint (`socks5://` or `socks5h://`) with optional
/// RFC 1929 username/password credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedUpstreamSocks5 {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for ParsedUpstreamSocks5 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedUpstreamSocks5")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("has_auth", &self.username.is_some())
            .finish()
    }
}

fn percent_decode_utf8(input: &str) -> Result<String, CoreError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(CoreError::validation(
                    "invalid_egress_socks5_url",
                    "Truncated percent-encoding in upstream SOCKS5 credentials",
                ));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| {
                CoreError::validation(
                    "invalid_egress_socks5_url",
                    "Non-UTF8 percent-encoding in upstream SOCKS5 credentials",
                )
            })?;
            let val = u8::from_str_radix(hex, 16).map_err(|_| {
                CoreError::validation(
                    "invalid_egress_socks5_url",
                    "Invalid hex escape in upstream SOCKS5 credentials",
                )
            })?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| {
        CoreError::validation(
            "invalid_egress_socks5_url",
            "Percent-decoded upstream SOCKS5 credential is not valid UTF-8",
        )
    })
}

/// Parse and validate `BOTSEAT_EGRESS_SOCKS5_URL` (`socks5://` or `socks5h://`).
pub fn parse_upstream_socks5_url(raw: &str) -> Result<ParsedUpstreamSocks5, CoreError> {
    let parsed = Url::parse(raw.trim()).map_err(|e| {
        CoreError::validation(
            "invalid_egress_socks5_url",
            format!("Invalid BOTSEAT_EGRESS_SOCKS5_URL: {e}"),
        )
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "socks5" && scheme != "socks5h" {
        return Err(CoreError::validation(
            "invalid_egress_socks5_url",
            format!("Unsupported scheme '{scheme}'; expected socks5:// or socks5h://"),
        ));
    }
    let host_raw = parsed.host_str().ok_or_else(|| {
        CoreError::validation(
            "invalid_egress_socks5_url",
            "BOTSEAT_EGRESS_SOCKS5_URL missing host",
        )
    })?;
    let host = host_raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host_raw)
        .to_owned();
    let port = parsed.port().unwrap_or(1080);
    if port == 0 {
        return Err(CoreError::validation(
            "invalid_egress_socks5_url",
            "BOTSEAT_EGRESS_SOCKS5_URL port must be 1..=65535",
        ));
    }

    let raw_user = parsed.username();
    let raw_pass = parsed.password();
    let (username, password) = if !raw_user.is_empty() || raw_pass.is_some() {
        let u = percent_decode_utf8(raw_user)?;
        let p = match raw_pass {
            Some(v) => percent_decode_utf8(v)?,
            None => String::new(),
        };
        if u.len() > 255 || p.len() > 255 {
            return Err(CoreError::validation(
                "invalid_egress_socks5_url",
                "RFC 1929 SOCKS5 username and password must each be <= 255 bytes",
            ));
        }
        (Some(u), Some(p))
    } else {
        (None, None)
    };

    Ok(ParsedUpstreamSocks5 {
        host,
        port,
        username,
        password,
    })
}

/// Upstream SOCKS5 dialer forwarding `"server"` mode traffic through Hub Gateway (`Spec 020`).
///
/// Sends domain targets using `ATYP = 0x03` so DNS resolution and egress policy enforcement happen
/// centrally on Hub Gateway, and propagates SOCKS5 `REP = 0x02` as `destination_blocked`.
#[derive(Debug, Clone)]
pub struct UpstreamSocks5Dialer {
    upstream: ParsedUpstreamSocks5,
    use_fwmark: bool,
}

impl UpstreamSocks5Dialer {
    pub fn from_url(raw_url: &str, use_fwmark: bool) -> Result<Self, CoreError> {
        let upstream = parse_upstream_socks5_url(raw_url)?;
        Ok(Self {
            upstream,
            use_fwmark,
        })
    }

    async fn connect_upstream_tcp(
        &self,
        cancel: &CancellationToken,
    ) -> Result<TcpStream, CoreError> {
        let addrs: Vec<SocketAddr> = if let Ok(ip) = self.upstream.host.parse::<IpAddr>() {
            vec![SocketAddr::new(ip, self.upstream.port)]
        } else {
            let lookup = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(CoreError::conflict("network_epoch_stale", "Upstream SOCKS5 dial cancelled"));
                }
                res = tokio::time::timeout(
                    Duration::from_millis(DNS_TIMEOUT_MS),
                    tokio::net::lookup_host((self.upstream.host.as_str(), self.upstream.port)),
                ) => res,
            };
            let iter = lookup
                .map_err(|_| {
                    CoreError::unavailable("dns_failed", "Upstream SOCKS5 DNS lookup timed out")
                })?
                .map_err(|e| {
                    CoreError::unavailable(
                        "dns_failed",
                        format!("Upstream SOCKS5 DNS lookup failed: {e}"),
                    )
                })?;
            iter.collect()
        };

        if addrs.is_empty() {
            return Err(CoreError::unavailable(
                "dns_failed",
                "Upstream SOCKS5 host resolved to no addresses",
            ));
        }

        let mut last_err = CoreError::unavailable(
            "connect_failed",
            "Failed to connect to upstream SOCKS5 proxy",
        );
        for addr in addrs {
            if cancel.is_cancelled() {
                return Err(CoreError::conflict(
                    "network_epoch_stale",
                    "Upstream SOCKS5 dial cancelled",
                ));
            }
            let res = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(CoreError::conflict("network_epoch_stale", "Upstream SOCKS5 dial cancelled"));
                }
                r = connect_tcp_marked(addr, self.use_fwmark, Duration::from_millis(TCP_DIAL_TIMEOUT_MS)) => r,
            };
            match res {
                Ok(stream) => return Ok(stream),
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    async fn handshake_and_connect(
        &self,
        stream: &mut TcpStream,
        target_host: &str,
        target_port: u16,
    ) -> Result<(), CoreError> {
        let has_auth = self.upstream.username.is_some();
        if has_auth {
            stream
                .write_all(&[0x05, 0x01, 0x02])
                .await
                .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
        } else {
            stream
                .write_all(&[0x05, 0x01, 0x00])
                .await
                .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
        }

        let mut method_resp = [0u8; 2];
        stream
            .read_exact(&mut method_resp)
            .await
            .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
        if method_resp[0] != 0x05 {
            return Err(CoreError::unavailable(
                "connect_failed",
                "Invalid SOCKS5 version in upstream method response",
            ));
        }

        match method_resp[1] {
            0x00 if !has_auth => {}
            0x02 if has_auth => {
                let user = self
                    .upstream
                    .username
                    .as_deref()
                    .unwrap_or_default()
                    .as_bytes();
                let pass = self
                    .upstream
                    .password
                    .as_deref()
                    .unwrap_or_default()
                    .as_bytes();
                let mut auth_req = Vec::with_capacity(3 + user.len() + pass.len());
                auth_req.push(0x01);
                auth_req.push(user.len() as u8);
                auth_req.extend_from_slice(user);
                auth_req.push(pass.len() as u8);
                auth_req.extend_from_slice(pass);
                stream
                    .write_all(&auth_req)
                    .await
                    .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;

                let mut auth_resp = [0u8; 2];
                stream
                    .read_exact(&mut auth_resp)
                    .await
                    .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
                if auth_resp[0] != 0x01 || auth_resp[1] != 0x00 {
                    return Err(CoreError::forbidden(
                        "destination_blocked",
                        "Upstream Gateway SOCKS5 authentication rejected",
                    ));
                }
            }
            0xFF => {
                return Err(CoreError::forbidden(
                    "destination_blocked",
                    "Upstream Gateway SOCKS5 rejected authentication methods",
                ));
            }
            other => {
                return Err(CoreError::unavailable(
                    "connect_failed",
                    format!("Unexpected upstream SOCKS5 auth method 0x{other:02x}"),
                ));
            }
        }

        let trimmed = target_host.trim();
        let unbracketed = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(trimmed);

        let mut req = Vec::with_capacity(8 + unbracketed.len());
        req.extend_from_slice(&[0x05, 0x01, 0x00]);
        if let Ok(v4) = unbracketed.parse::<Ipv4Addr>() {
            req.push(0x01);
            req.extend_from_slice(&v4.octets());
        } else if let Ok(v6) = unbracketed.parse::<Ipv6Addr>() {
            req.push(0x04);
            req.extend_from_slice(&v6.octets());
        } else {
            let domain_bytes = unbracketed.as_bytes();
            if domain_bytes.is_empty() || domain_bytes.len() > 255 {
                return Err(CoreError::forbidden(
                    "destination_blocked",
                    "Invalid target domain length for SOCKS5 ATYP=0x03",
                ));
            }
            req.push(0x03);
            req.push(domain_bytes.len() as u8);
            req.extend_from_slice(domain_bytes);
        }
        req.extend_from_slice(&target_port.to_be_bytes());
        stream
            .write_all(&req)
            .await
            .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;

        let mut hdr = [0u8; 4];
        stream
            .read_exact(&mut hdr)
            .await
            .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
        if hdr[0] != 0x05 {
            return Err(CoreError::unavailable(
                "connect_failed",
                "Invalid SOCKS5 version in upstream CONNECT reply",
            ));
        }
        let rep = hdr[1];
        match hdr[3] {
            0x01 => {
                let mut skip = [0u8; 6];
                stream
                    .read_exact(&mut skip)
                    .await
                    .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
            }
            0x03 => {
                let mut len_b = [0u8; 1];
                stream
                    .read_exact(&mut len_b)
                    .await
                    .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
                let mut skip = vec![0u8; len_b[0] as usize + 2];
                stream
                    .read_exact(&mut skip)
                    .await
                    .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
            }
            0x04 => {
                let mut skip = [0u8; 18];
                stream
                    .read_exact(&mut skip)
                    .await
                    .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
            }
            _ => {
                return Err(CoreError::unavailable(
                    "connect_failed",
                    "Unsupported ATYP in upstream SOCKS5 reply",
                ));
            }
        }

        match rep {
            0x00 => Ok(()),
            0x02 => Err(CoreError::forbidden(
                "destination_blocked",
                "Blocked by Hub Gateway egress policy",
            )),
            0x04 => Err(CoreError::unavailable(
                "dns_failed",
                "Upstream Gateway reported host unreachable",
            )),
            0x05 => Err(CoreError::unavailable(
                "connect_failed",
                "Upstream Gateway reported connection refused",
            )),
            other => Err(CoreError::unavailable(
                "connect_failed",
                format!("Upstream Gateway SOCKS5 CONNECT failed with rep=0x{other:02x}"),
            )),
        }
    }
}

#[async_trait]
impl DirectEgressDialer for UpstreamSocks5Dialer {
    async fn connect(
        &self,
        host: &str,
        port: u16,
        _policy: &ComputerNetworkPolicy,
        cancel: &CancellationToken,
    ) -> Result<TcpStream, CoreError> {
        if port == 0 {
            return Err(CoreError::forbidden(
                "destination_blocked",
                "Target port must be 1..=65535",
            ));
        }

        let mut stream = self.connect_upstream_tcp(cancel).await?;
        let handshake = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(CoreError::conflict("network_epoch_stale", "Upstream SOCKS5 handshake cancelled"));
            }
            res = tokio::time::timeout(
                Duration::from_millis(TOTAL_DIAL_TIMEOUT_MS),
                self.handshake_and_connect(&mut stream, host, port),
            ) => res,
        };
        match handshake {
            Ok(Ok(())) => Ok(stream),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(CoreError::unavailable(
                "connect_timeout",
                "Upstream Gateway SOCKS5 handshake timed out",
            )),
        }
    }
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
///
/// When `config.egress_socks5_url` (`BOTSEAT_EGRESS_SOCKS5_URL`) is configured, `"server"` mode
/// routes exclusively through [`UpstreamSocks5Dialer`] to Hub Gateway (failing closed if the URL
/// is invalid rather than falling back to direct egress).
pub async fn spawn_browser_tunnel(
    config: BrowserTunnelConfig,
    shared_state: Arc<Mutex<BrowserNetworkState>>,
    cancel: CancellationToken,
) -> Result<BrowserTunnelHandle, String> {
    let dialer: Arc<dyn DirectEgressDialer> =
        if let Some(raw_url) = config.egress_socks5_url.as_deref() {
            let upstream = UpstreamSocks5Dialer::from_url(raw_url, config.use_fwmark)
                .map_err(|e| format!("Invalid BOTSEAT_EGRESS_SOCKS5_URL: {e}"))?;
            info!(
                upstream_host = %upstream.upstream.host,
                upstream_port = upstream.upstream.port,
                "BrowserTunnelClient server-mode egress wired to Hub Gateway upstream SOCKS5"
            );
            Arc::new(upstream)
        } else {
            Arc::new(PublicOnlyDirectDialer {
                use_fwmark: config.use_fwmark,
            })
        };
    spawn_browser_tunnel_with_dialer(config, shared_state, dialer, cancel).await
}

/// Handle for a standalone local unauthenticated SOCKS5 bridge (`127.0.0.1:18791`) forwarding
/// Chromium & probe traffic to Hub Gateway `BOTSEAT_EGRESS_SOCKS5_URL` when no WS tunnel is used.
pub struct StandaloneEgressBridgeHandle {
    socks5_addr: SocketAddr,
    cancel: CancellationToken,
    socks5_task: JoinHandle<()>,
}

impl StandaloneEgressBridgeHandle {
    pub fn socks5_addr(&self) -> SocketAddr {
        self.socks5_addr
    }

    pub fn socks5_proxy_url(&self) -> String {
        format!("socks5://{}", self.socks5_addr)
    }

    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.socks5_task.await;
    }
}

/// Start a standalone local SOCKS5 bridge for `BOTSEAT_EGRESS_SOCKS5_URL` (used when
/// `BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL` is unset) and wire it into `ComputerAppState`.
pub async fn start_configured_egress_socks5_bridge(
    raw_egress_socks5_url: &str,
    socks5_bind_addr: SocketAddr,
    fail_closed: bool,
    state: &ComputerAppState,
    cancel: CancellationToken,
) -> Result<Option<StandaloneEgressBridgeHandle>, String> {
    let start_res: Result<StandaloneEgressBridgeHandle, String> = async {
        let dialer =
            UpstreamSocks5Dialer::from_url(raw_egress_socks5_url, cfg!(target_os = "linux"))
                .map_err(|e| format!("Invalid BOTSEAT_EGRESS_SOCKS5_URL: {e}"))?;
        let listener = TcpListener::bind(socks5_bind_addr).await.map_err(|e| {
            format!("Failed to bind standalone egress SOCKS5 bridge on {socks5_bind_addr}: {e}")
        })?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("Failed to read standalone SOCKS5 local_addr: {e}"))?;
        let bridge_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            socks5::run_direct_bridge_socks5_server(
                listener,
                Arc::new(dialer),
                default_strict_browser_network_policy(),
                bridge_cancel,
            )
            .await;
        });
        Ok(StandaloneEgressBridgeHandle {
            socks5_addr: addr,
            cancel,
            socks5_task: task,
        })
    }
    .await;

    match start_res {
        Ok(handle) => {
            let socks_addr = handle.socks5_addr();
            state
                .browser_runtime
                .set_socks5_proxy(Some(handle.socks5_proxy_url()));
            state.network_probes.set_socks5_proxy(Some(socks_addr));
            if let Ok(mut guard) = state.browser_network_state.lock() {
                guard.ready = true;
                guard.mode = "server".to_owned();
                guard.active_source = Some("hub_gateway_egress".to_owned());
                guard.verify_failed = false;
                guard.socks5_port = socks_addr.port();
                guard.fail_closed = false;
                guard.socks5_listen_addr = Some(socks_addr.to_string());
            }
            info!(
                socks5 = %socks_addr,
                "Standalone Hub Gateway SOCKS5 bridge started and wired to Chromium & probes"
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
                    guard.fail_closed = true;
                }
                state
                    .browser_runtime
                    .set_socks5_proxy(Some(FAIL_CLOSED_BLACKHOLE_PROXY.to_owned()));
                state
                    .network_probes
                    .set_socks5_proxy(Some(SocketAddr::from(([127, 0, 0, 1], 1))));
                return Err(format!(
                    "Standalone Hub Gateway SOCKS5 bridge startup failed under fail-closed policy: {err}"
                ));
            }
            Ok(None)
        }
    }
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

    #[test]
    fn parses_upstream_socks5_url_and_percent_decodes_credentials() {
        let parsed = parse_upstream_socks5_url(
            "socks5h://inst-1%3Acomputer:bspx1.abc%2Bdef@gateway.internal:1080",
        )
        .unwrap();
        assert_eq!(parsed.host, "gateway.internal");
        assert_eq!(parsed.port, 1080);
        assert_eq!(parsed.username.as_deref(), Some("inst-1:computer"));
        assert_eq!(parsed.password.as_deref(), Some("bspx1.abc+def"));

        assert!(parse_upstream_socks5_url("http://gateway.internal:8991").is_err());
    }

    #[tokio::test]
    async fn upstream_socks5_dialer_authenticates_forwards_domain_and_propagates_policy_denial() {
        let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = mock_listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = mock_listener.accept().await.unwrap();
                let mut greeting = [0u8; 3];
                sock.read_exact(&mut greeting).await.unwrap();
                assert_eq!(greeting, [0x05, 0x01, 0x02]);
                sock.write_all(&[0x05, 0x02]).await.unwrap();

                let mut auth_ver_ulen = [0u8; 2];
                sock.read_exact(&mut auth_ver_ulen).await.unwrap();
                assert_eq!(auth_ver_ulen[0], 0x01);
                let mut user = vec![0u8; auth_ver_ulen[1] as usize];
                sock.read_exact(&mut user).await.unwrap();
                let mut plen = [0u8; 1];
                sock.read_exact(&mut plen).await.unwrap();
                let mut pass = vec![0u8; plen[0] as usize];
                sock.read_exact(&mut pass).await.unwrap();
                assert_eq!(user, b"inst-1:computer");
                assert_eq!(pass, b"bspx1.token");
                sock.write_all(&[0x01, 0x00]).await.unwrap();

                let mut req_hdr = [0u8; 4];
                sock.read_exact(&mut req_hdr).await.unwrap();
                assert_eq!(req_hdr, [0x05, 0x01, 0x00, 0x03]);
                let mut dlen = [0u8; 1];
                sock.read_exact(&mut dlen).await.unwrap();
                let mut domain = vec![0u8; dlen[0] as usize];
                sock.read_exact(&mut domain).await.unwrap();
                let mut port_b = [0u8; 2];
                sock.read_exact(&mut port_b).await.unwrap();
                let domain_str = String::from_utf8(domain).unwrap();

                if domain_str == "allowed.example" {
                    sock.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await
                        .unwrap();
                    let mut ping = [0u8; 4];
                    sock.read_exact(&mut ping).await.unwrap();
                    assert_eq!(&ping, b"ping");
                    sock.write_all(b"pong").await.unwrap();
                } else {
                    sock.write_all(&[0x05, 0x02, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await
                        .unwrap();
                }
            }
        });

        let url = format!("socks5h://inst-1%3Acomputer:bspx1.token@{mock_addr}");
        let dialer = UpstreamSocks5Dialer::from_url(&url, false).unwrap();
        let pol = default_strict_browser_network_policy();
        let cancel = CancellationToken::new();

        let mut stream = dialer
            .connect("allowed.example", 443, &pol, &cancel)
            .await
            .unwrap();
        stream.write_all(b"ping").await.unwrap();
        let mut pong = [0u8; 4];
        stream.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"pong");

        let denied = dialer
            .connect("blocked.example", 443, &pol, &cancel)
            .await
            .unwrap_err();
        assert_eq!(denied.code(), "destination_blocked");

        server_task.await.unwrap();
    }
}

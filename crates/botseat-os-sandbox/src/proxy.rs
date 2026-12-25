//! On-demand pure-Rust local HTTP/HTTPS `CONNECT` and SOCKS5 (RFC 1928) egress proxy enforcing
//! `OsSandboxNetworkPolicy` domain allowlists and SSRF private-IP guards (`Spec 007.2`).
//!
//! Zero ports or background tasks are created when `mode == OsSandboxNetworkMode::Unrestricted`.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::os_sandbox::{
    LocalProxyPorts, NetworkTargetDecision, OsSandboxNetworkMode, OsSandboxNetworkPolicy,
    evaluate_network_target, evaluate_resolved_ips,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);

/// Running local proxy handle. Dropping this handle gracefully shuts down listeners and cancels
/// accept loops without leaking ports or Tokio tasks.
pub struct ProxyHandle {
    http_addr: SocketAddr,
    socks5_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl ProxyHandle {
    pub fn http_addr(&self) -> SocketAddr {
        self.http_addr
    }

    pub fn socks5_addr(&self) -> SocketAddr {
        self.socks5_addr
    }

    pub fn ports(&self) -> LocalProxyPorts {
        LocalProxyPorts {
            http_port: self.http_addr.port(),
            socks5_port: self.socks5_addr.port(),
        }
    }

    pub fn http_proxy_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.http_addr.port())
    }

    pub fn socks5_proxy_url(&self) -> String {
        format!("socks5h://127.0.0.1:{}", self.socks5_addr.port())
    }

    /// Explicitly shut down proxy listeners and abort accept loops.
    pub fn shutdown(&mut self) {
        let _ = self.shutdown_tx.send(true);
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Entrypoint for starting the optional pure-Rust local outbound proxy.
pub struct OsSandboxNetworkProxy;

impl OsSandboxNetworkProxy {
    /// Start HTTP/HTTPS + SOCKS5 listeners on `127.0.0.1:0` when required by `policy`.
    ///
    /// Returns `Ok(None)` when `policy.mode == OsSandboxNetworkMode::Unrestricted` (zero ports,
    /// zero background tasks).
    pub async fn start_if_needed(
        policy: &OsSandboxNetworkPolicy,
        start_for_deny_all: bool,
    ) -> Result<Option<ProxyHandle>, CoreError> {
        match policy.mode {
            OsSandboxNetworkMode::Unrestricted => Ok(None),
            OsSandboxNetworkMode::DenyAll if !start_for_deny_all => Ok(None),
            OsSandboxNetworkMode::Allowlist | OsSandboxNetworkMode::DenyAll => {
                let handle = Self::start(policy.clone()).await?;
                Ok(Some(handle))
            }
        }
    }

    /// Unconditionally bind HTTP/HTTPS and SOCKS5 listeners on `127.0.0.1:0`.
    pub async fn start(policy: OsSandboxNetworkPolicy) -> Result<ProxyHandle, CoreError> {
        let http_listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_proxy_failed",
                format!("Failed to bind local HTTP sandbox proxy: {e}"),
            )
        })?;
        let http_addr = http_listener.local_addr().map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_proxy_failed",
                format!("Failed to inspect HTTP sandbox proxy address: {e}"),
            )
        })?;

        let socks5_listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_proxy_failed",
                format!("Failed to bind local SOCKS5 sandbox proxy: {e}"),
            )
        })?;
        let socks5_addr = socks5_listener.local_addr().map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_proxy_failed",
                format!("Failed to inspect SOCKS5 sandbox proxy address: {e}"),
            )
        })?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shared_policy = Arc::new(policy);

        let http_policy = Arc::clone(&shared_policy);
        let mut http_rx = shutdown_rx.clone();
        let http_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = http_rx.changed() => {
                        if *http_rx.borrow() {
                            break;
                        }
                    }
                    accepted = http_listener.accept() => {
                        match accepted {
                            Ok((stream, _peer)) => {
                                let pol = Arc::clone(&http_policy);
                                let conn_rx = http_rx.clone();
                                tokio::spawn(async move {
                                    if let Err(err) = handle_http_client(stream, pol, conn_rx).await {
                                        debug!(error = %err, "os-sandbox HTTP proxy connection ended");
                                    }
                                });
                            }
                            Err(err) => {
                                warn!(error = %err, "os-sandbox HTTP proxy accept error");
                                break;
                            }
                        }
                    }
                }
            }
        });

        let socks_policy = Arc::clone(&shared_policy);
        let mut socks_rx = shutdown_rx;
        let socks_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = socks_rx.changed() => {
                        if *socks_rx.borrow() {
                            break;
                        }
                    }
                    accepted = socks5_listener.accept() => {
                        match accepted {
                            Ok((stream, _peer)) => {
                                let pol = Arc::clone(&socks_policy);
                                let conn_rx = socks_rx.clone();
                                tokio::spawn(async move {
                                    if let Err(err) = handle_socks5_client(stream, pol, conn_rx).await {
                                        debug!(error = %err, "os-sandbox SOCKS5 proxy connection ended");
                                    }
                                });
                            }
                            Err(err) => {
                                warn!(error = %err, "os-sandbox SOCKS5 proxy accept error");
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(ProxyHandle {
            http_addr,
            socks5_addr,
            shutdown_tx,
            tasks: vec![http_task, socks_task],
        })
    }
}

async fn resolve_and_dial(
    policy: &OsSandboxNetworkPolicy,
    host: &str,
    port: u16,
) -> Result<TcpStream, String> {
    if let NetworkTargetDecision::Deny { reason } = evaluate_network_target(policy, host, port) {
        return Err(reason);
    }

    let addrs: Vec<SocketAddr> = if let Ok(ip) = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
    {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::time::timeout(DIAL_TIMEOUT, lookup_host((host, port)))
            .await
            .map_err(|_| format!("DNS lookup timed out for {host}:{port}"))?
            .map_err(|e| format!("DNS lookup failed for {host}:{port}: {e}"))?
            .collect()
    };

    let ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).collect();
    if let NetworkTargetDecision::Deny { reason } = evaluate_resolved_ips(policy, &ips) {
        return Err(reason);
    }

    let mut last_err = String::from("no reachable addresses");
    for addr in addrs {
        match tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => last_err = e.to_string(),
            Err(_) => last_err = "connection timed out".to_owned(),
        }
    }
    Err(format!(
        "upstream connect failed for {host}:{port}: {last_err}"
    ))
}

async fn handle_http_client(
    mut client: TcpStream,
    policy: Arc<OsSandboxNetworkPolicy>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut buf = Vec::with_capacity(2048);
    let header_end = loop {
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            let _ = client
                .write_all(
                    b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n",
                )
                .await;
            return Err("HTTP proxy header too large".to_owned());
        }
        let mut chunk = [0u8; 1024];
        let n = client
            .read(&mut chunk)
            .await
            .map_err(|e| format!("client read failed: {e}"))?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = header_text.lines();
    let request_line = lines
        .next()
        .ok_or_else(|| "empty HTTP request".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing HTTP method".to_owned())?;
    let target = parts
        .next()
        .ok_or_else(|| "missing HTTP target".to_owned())?;
    let version = parts.next().unwrap_or("HTTP/1.1");

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = parse_host_port(target, 443)?;
        match resolve_and_dial(&policy, &host, port).await {
            Ok(mut upstream) => {
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .map_err(|e| format!("client write failed: {e}"))?;
                let trailing = &buf[header_end + 4..];
                if !trailing.is_empty() {
                    upstream
                        .write_all(trailing)
                        .await
                        .map_err(|e| format!("upstream write failed: {e}"))?;
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => {}
                    _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}
                }
                Ok(())
            }
            Err(reason) => {
                debug!(host = %host, port, reason = %reason, "os-sandbox HTTP CONNECT denied");
                let body = format!("Blocked by BotSeat OS sandbox network policy: {reason}\n");
                let resp = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = client.write_all(resp.as_bytes()).await;
                Ok(())
            }
        }
    } else {
        // Plain HTTP proxy request: `GET http://example.com/path HTTP/1.1`
        let (host, port, path_and_query) = parse_http_proxy_target(target, &header_text)?;
        match resolve_and_dial(&policy, &host, port).await {
            Ok(mut upstream) => {
                let mut rebuilt = format!("{method} {path_and_query} {version}\r\n");
                for line in header_text.lines().skip(1) {
                    let lower = line.to_ascii_lowercase();
                    if lower.starts_with("proxy-connection:")
                        || lower.starts_with("proxy-authorization:")
                    {
                        continue;
                    }
                    rebuilt.push_str(line);
                    rebuilt.push_str("\r\n");
                }
                rebuilt.push_str("\r\n");
                upstream
                    .write_all(rebuilt.as_bytes())
                    .await
                    .map_err(|e| format!("upstream write failed: {e}"))?;
                let trailing = &buf[header_end + 4..];
                if !trailing.is_empty() {
                    upstream
                        .write_all(trailing)
                        .await
                        .map_err(|e| format!("upstream body write failed: {e}"))?;
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => {}
                    _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}
                }
                Ok(())
            }
            Err(reason) => {
                debug!(host = %host, port, reason = %reason, "os-sandbox HTTP request denied");
                let body = format!("Blocked by BotSeat OS sandbox network policy: {reason}\n");
                let resp = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = client.write_all(resp.as_bytes()).await;
                Ok(())
            }
        }
    }
}

async fn handle_socks5_client(
    mut client: TcpStream,
    policy: Arc<OsSandboxNetworkPolicy>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut greeting = [0u8; 2];
    client
        .read_exact(&mut greeting)
        .await
        .map_err(|e| format!("SOCKS5 greeting read failed: {e}"))?;
    if greeting[0] != 0x05 {
        return Err("unsupported SOCKS version".to_owned());
    }
    let nmethods = greeting[1] as usize;
    let mut methods = vec![0u8; nmethods];
    client
        .read_exact(&mut methods)
        .await
        .map_err(|e| format!("SOCKS5 methods read failed: {e}"))?;

    if !methods.contains(&0x00) {
        let _ = client.write_all(&[0x05, 0xff]).await;
        return Err("SOCKS5 client does not support NO AUTH".to_owned());
    }
    client
        .write_all(&[0x05, 0x00])
        .await
        .map_err(|e| format!("SOCKS5 auth reply failed: {e}"))?;

    let mut req_hdr = [0u8; 4];
    client
        .read_exact(&mut req_hdr)
        .await
        .map_err(|e| format!("SOCKS5 request header read failed: {e}"))?;
    if req_hdr[0] != 0x05 || req_hdr[1] != 0x01 {
        let _ = write_socks5_reply(&mut client, 0x07).await;
        return Err("SOCKS5 only supports CONNECT".to_owned());
    }

    let host = match req_hdr[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            client
                .read_exact(&mut ip)
                .await
                .map_err(|e| format!("SOCKS5 IPv4 read failed: {e}"))?;
            IpAddr::from(ip).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            client
                .read_exact(&mut len)
                .await
                .map_err(|e| format!("SOCKS5 domain len read failed: {e}"))?;
            let mut domain = vec![0u8; len[0] as usize];
            client
                .read_exact(&mut domain)
                .await
                .map_err(|e| format!("SOCKS5 domain read failed: {e}"))?;
            String::from_utf8(domain).map_err(|_| "invalid UTF-8 SOCKS5 domain".to_owned())?
        }
        0x04 => {
            let mut ip = [0u8; 16];
            client
                .read_exact(&mut ip)
                .await
                .map_err(|e| format!("SOCKS5 IPv6 read failed: {e}"))?;
            IpAddr::from(ip).to_string()
        }
        _ => {
            let _ = write_socks5_reply(&mut client, 0x08).await;
            return Err("unsupported SOCKS5 ATYP".to_owned());
        }
    };

    let mut port_bytes = [0u8; 2];
    client
        .read_exact(&mut port_bytes)
        .await
        .map_err(|e| format!("SOCKS5 port read failed: {e}"))?;
    let port = u16::from_be_bytes(port_bytes);

    match resolve_and_dial(&policy, &host, port).await {
        Ok(mut upstream) => {
            write_socks5_reply(&mut client, 0x00)
                .await
                .map_err(|e| format!("SOCKS5 success reply failed: {e}"))?;
            tokio::select! {
                _ = shutdown_rx.changed() => {}
                _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}
            }
            Ok(())
        }
        Err(reason) => {
            debug!(host = %host, port, reason = %reason, "os-sandbox SOCKS5 CONNECT denied");
            // RFC 1928: 0x02 = connection not allowed by ruleset
            let _ = write_socks5_reply(&mut client, 0x02).await;
            Ok(())
        }
    }
}

async fn write_socks5_reply(stream: &mut TcpStream, rep: u8) -> std::io::Result<()> {
    stream
        .write_all(&[0x05, rep, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_host_port(authority: &str, default_port: u16) -> Result<(String, u16), String> {
    let trimmed = authority.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| format!("malformed IPv6 authority '{authority}'"))?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>()
                .map_err(|_| format!("invalid port in '{authority}'"))?
        } else {
            default_port
        };
        return Ok((host.to_owned(), port));
    }

    if let Some((h, p)) = trimmed.rsplit_once(':')
        && !h.contains(':')
    {
        let port = p
            .parse::<u16>()
            .map_err(|_| format!("invalid port in '{authority}'"))?;
        return Ok((h.to_owned(), port));
    }
    Ok((trimmed.to_owned(), default_port))
}

fn parse_http_proxy_target(
    target: &str,
    header_text: &str,
) -> Result<(String, u16, String), String> {
    if let Some(rest) = target
        .strip_prefix("http://")
        .or_else(|| target.strip_prefix("HTTP://"))
    {
        let (authority, path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, "/"),
        };
        let (host, port) = parse_host_port(authority, 80)?;
        return Ok((host, port, path.to_owned()));
    }

    // Fallback to Host header for origin-form requests.
    for line in header_text.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("host")
        {
            let (host, port) = parse_host_port(v.trim(), 80)?;
            let path = if target.starts_with('/') {
                target.to_owned()
            } else {
                "/".to_owned()
            };
            return Ok((host, port, path));
        }
    }
    Err(format!("cannot determine target host for '{target}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn spawn_echo_http_server() -> (SocketAddr, JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf).await;
                    let _ = s
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\npong")
                        .await;
                });
            }
        });
        (addr, task)
    }

    #[tokio::test]
    async fn unrestricted_mode_starts_no_proxy() {
        let policy = OsSandboxNetworkPolicy::default();
        let handle = OsSandboxNetworkProxy::start_if_needed(&policy, false)
            .await
            .unwrap();
        assert!(handle.is_none());
    }

    #[tokio::test]
    async fn http_connect_and_plain_http_enforce_allowlist_and_ssrf_guard() {
        let (upstream_addr, upstream_task) = spawn_echo_http_server().await;

        // 1. Default allow_private_networks=false blocks loopback even if 127.0.0.1 is allowlisted.
        let strict_policy = OsSandboxNetworkPolicy {
            mode: OsSandboxNetworkMode::Allowlist,
            allowed_domains: vec!["127.0.0.1".to_owned(), "allowed.example".to_owned()],
            denied_domains: vec![],
            allow_private_networks: false,
        };
        let strict_proxy = OsSandboxNetworkProxy::start(strict_policy).await.unwrap();

        let mut s = TcpStream::connect(strict_proxy.http_addr()).await.unwrap();
        s.write_all(
            format!(
                "CONNECT 127.0.0.1:{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                upstream_addr.port(),
                upstream_addr.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(
            resp_str.starts_with("HTTP/1.1 403 Forbidden"),
            "got: {resp_str}"
        );

        // Non-allowlisted domain returns 403
        let mut s2 = TcpStream::connect(strict_proxy.http_addr()).await.unwrap();
        s2.write_all(b"CONNECT blocked.example:443 HTTP/1.1\r\nHost: blocked.example:443\r\n\r\n")
            .await
            .unwrap();
        let mut resp2 = Vec::new();
        s2.read_to_end(&mut resp2).await.unwrap();
        assert!(String::from_utf8_lossy(&resp2).starts_with("HTTP/1.1 403 Forbidden"));

        // 2. When allow_private_networks=true and 127.0.0.1 is allowlisted, both CONNECT and plain HTTP succeed.
        let local_allow = OsSandboxNetworkPolicy {
            mode: OsSandboxNetworkMode::Allowlist,
            allowed_domains: vec!["127.0.0.1".to_owned()],
            denied_domains: vec![],
            allow_private_networks: true,
        };
        let mut allow_proxy = OsSandboxNetworkProxy::start(local_allow).await.unwrap();

        let mut c = TcpStream::connect(allow_proxy.http_addr()).await.unwrap();
        c.write_all(
            format!(
                "GET http://127.0.0.1:{}/ping HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
                upstream_addr.port(),
                upstream_addr.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut body = Vec::new();
        c.read_to_end(&mut body).await.unwrap();
        let body_str = String::from_utf8_lossy(&body);
        assert!(
            body_str.contains("200 OK") && body_str.ends_with("pong"),
            "got: {body_str}"
        );

        allow_proxy.shutdown();
        upstream_task.abort();
    }

    #[tokio::test]
    async fn socks5_enforces_allowlist_and_allows_permitted_target() {
        let (upstream_addr, upstream_task) = spawn_echo_http_server().await;

        let policy = OsSandboxNetworkPolicy {
            mode: OsSandboxNetworkMode::Allowlist,
            allowed_domains: vec!["127.0.0.1".to_owned()],
            denied_domains: vec!["blocked.example".to_owned()],
            allow_private_networks: true,
        };
        let mut proxy = OsSandboxNetworkProxy::start(policy).await.unwrap();

        // Denied domain returns 0x02
        let mut s = TcpStream::connect(proxy.socks5_addr()).await.unwrap();
        s.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        let mut auth = [0u8; 2];
        s.read_exact(&mut auth).await.unwrap();
        assert_eq!(auth, [0x05, 0x00]);
        let host = b"blocked.example";
        let mut req = vec![0x05, 0x01, 0x00, 0x03, host.len() as u8];
        req.extend_from_slice(host);
        req.extend_from_slice(&443u16.to_be_bytes());
        s.write_all(&req).await.unwrap();
        let mut rep = [0u8; 10];
        s.read_exact(&mut rep).await.unwrap();
        assert_eq!(rep[1], 0x02);

        // Allowed target succeeds (0x00) and forwards HTTP traffic
        let mut s2 = TcpStream::connect(proxy.socks5_addr()).await.unwrap();
        s2.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        s2.read_exact(&mut auth).await.unwrap();
        let mut req2 = vec![0x05, 0x01, 0x00, 0x01, 127, 0, 0, 1];
        req2.extend_from_slice(&upstream_addr.port().to_be_bytes());
        s2.write_all(&req2).await.unwrap();
        s2.read_exact(&mut rep).await.unwrap();
        assert_eq!(rep[1], 0x00);
        s2.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut out = Vec::new();
        s2.read_to_end(&mut out).await.unwrap();
        assert!(String::from_utf8_lossy(&out).ends_with("pong"));

        proxy.shutdown();
        upstream_task.abort();
    }
}

//! Local `:5353` DNS-over-HTTPS (DoH) forwarder (`FP-054`) with live UDP listener wired into
//! `botseat-computer` startup.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

pub const DEFAULT_DOH_PORT: u16 = 5353;
pub const DEFAULT_DOH_UPSTREAM: &str = "https://cloudflare-dns.com/dns-query";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DohProxyConfig {
    pub listen_addr: String,
    pub upstream_url: String,
    pub timeout_ms: u64,
}

impl Default for DohProxyConfig {
    fn default() -> Self {
        let port = std::env::var("BOTSEAT_DOH_PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(DEFAULT_DOH_PORT);
        let upstream_url = std::env::var("BOTSEAT_DOH_UPSTREAM")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_DOH_UPSTREAM.to_owned());
        Self {
            listen_addr: format!("127.0.0.1:{port}"),
            upstream_url,
            timeout_ms: 5_000,
        }
    }
}

/// Forward a raw RFC 1035 DNS wire query to the configured DoH upstream (`application/dns-message`).
pub async fn resolve_doh_wire(
    client: &reqwest::Client,
    upstream_url: &str,
    wire_query: &[u8],
) -> Result<Vec<u8>, String> {
    let resp = client
        .post(upstream_url)
        .header("content-type", "application/dns-message")
        .header("accept", "application/dns-message")
        .body(wire_query.to_vec())
        .send()
        .await
        .map_err(|e| format!("DoH request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("DoH upstream returned HTTP {}", resp.status()));
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| format!("Failed to read DoH response: {e}"))
}

/// Spawn a live local UDP DNS-over-HTTPS forwarder on `cfg.listen_addr` (default `127.0.0.1:5353`).
pub fn spawn_doh_udp_proxy(cfg: DohProxyConfig, cancel: CancellationToken) {
    tokio::spawn(async move {
        let socket = match UdpSocket::bind(&cfg.listen_addr).await {
            Ok(s) => std::sync::Arc::new(s),
            Err(e) => {
                warn!(addr = %cfg.listen_addr, error = %e, "Failed to bind local DoH UDP proxy");
                return;
            }
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(cfg.timeout_ms.max(500)))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        info!(addr = %cfg.listen_addr, upstream = %cfg.upstream_url, "Local DoH UDP proxy listening");

        let mut buf = vec![0u8; 4096];
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                res = socket.recv_from(&mut buf) => {
                    match res {
                        Ok((n, peer)) => {
                            let query = buf[..n].to_vec();
                            let sock_tx = std::sync::Arc::clone(&socket);
                            let cli = client.clone();
                            let up = cfg.upstream_url.clone();
                            tokio::spawn(async move {
                                match resolve_doh_wire(&cli, &up, &query).await {
                                    Ok(reply) => {
                                        let _ = sock_tx.send_to(&reply, peer).await;
                                    }
                                    Err(e) => {
                                        debug!(%peer, error = %e, "DoH wire query failed");
                                    }
                                }
                            });
                        }
                        Err(e) => {
                            debug!(error = %e, "DoH UDP recv error");
                        }
                    }
                }
            }
        }
    });
}

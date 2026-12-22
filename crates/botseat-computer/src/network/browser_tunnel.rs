//! Native `SO_MARK = 0x4f54` egress tunnel socket helper and 6s-failover / 30s-failback
//! egress lease state machine (`FP-054`, zero `LD_PRELOAD` C wrapper).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};

pub const BOTSEAT_TUN_NAME: &str = "botseat0";
pub const BOTSEAT_TUN_IPV4: &str = "198.18.0.1/32";
pub const BOTSEAT_TUN_IPV6: &str = "fdfe:6f70:656e::1/128";
pub const BOTSEAT_TUN_MTU: u16 = 1500;
pub const DEFAULT_SOCKS5_PORT: u16 = 18791;
pub const BOTSEAT_FWMARK: u32 = 0x4f54;

/// Unresponsive egress expires after 6 seconds.
pub const EGRESS_LEASE_EXPIRY: Duration = Duration::from_secs(6);
/// Higher-priority egress must stay stably online for 30 seconds before failback.
pub const EGRESS_FAILBACK_STABILITY: Duration = Duration::from_secs(30);

/// Create a native TCP socket tagged with `SO_MARK = 0x4f54` on Linux so tunnel/control
/// connections bypass `botseat0` without `LD_PRELOAD`.
pub fn build_marked_tcp_socket(target: SocketAddr) -> Result<Socket, String> {
    let domain = if target.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))
        .map_err(|e| format!("Failed to create TCP socket: {e}"))?;
    #[cfg(target_os = "linux")]
    {
        sock.set_mark(BOTSEAT_FWMARK)
            .map_err(|e| format!("Failed to set SO_MARK 0x{BOTSEAT_FWMARK:x}: {e}"))?;
    }
    Ok(sock)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkState {
    pub ready: bool,
    pub mode: String,
    pub active_source: Option<String>,
    pub active_connections: usize,
    pub verify_failed: bool,
    pub socks5_port: u16,
    pub doh_port: u16,
    #[serde(default)]
    pub ws_connected: bool,
    #[serde(default)]
    pub route_epoch: Option<String>,
    #[serde(default)]
    pub fail_closed: bool,
    #[serde(default)]
    pub stale_frames_dropped: u64,
    #[serde(default)]
    pub rejected_connections: u64,
    #[serde(default)]
    pub socks5_listen_addr: Option<String>,
}

impl Default for BrowserNetworkState {
    fn default() -> Self {
        Self {
            ready: true,
            mode: "server".to_owned(),
            active_source: Some("server".to_owned()),
            active_connections: 0,
            verify_failed: false,
            socks5_port: DEFAULT_SOCKS5_PORT,
            doh_port: crate::network::doh_proxy::DEFAULT_DOH_PORT,
            ws_connected: false,
            route_epoch: None,
            fail_closed: false,
            stale_frames_dropped: 0,
            rejected_connections: 0,
            socks5_listen_addr: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SourceHealth {
    pub id: String,
    pub online: bool,
    pub online_since: Option<Instant>,
    pub last_heartbeat: Instant,
}

/// Deterministic failover (6s expiry) + anti-flap failback (30s stability) selector (`FP-054`).
#[derive(Debug, Clone)]
pub struct EgressFailoverState {
    pub source_order: Vec<String>,
    pub active_source: Option<String>,
    pub verify_failed: bool,
}

impl EgressFailoverState {
    pub fn new(source_order: Vec<String>) -> Self {
        let active_source = source_order.first().cloned();
        Self {
            source_order,
            active_source,
            verify_failed: false,
        }
    }

    /// Evaluate current source health at `now` and return the chosen active egress source.
    pub fn select(&mut self, health: &[SourceHealth], now: Instant) -> Option<String> {
        let is_alive = |id: &str| -> Option<&SourceHealth> {
            health.iter().find(|h| {
                h.id == id
                    && h.online
                    && now.saturating_duration_since(h.last_heartbeat) < EGRESS_LEASE_EXPIRY
            })
        };

        // Check if current active source is still alive.
        let current_alive = self
            .active_source
            .as_deref()
            .is_some_and(|id| is_alive(id).is_some());

        if !current_alive {
            // Immediate failover to the highest-priority alive source.
            self.active_source = self
                .source_order
                .iter()
                .find(|id| is_alive(id).is_some())
                .cloned();
            return self.active_source.clone();
        }

        // Current source is alive: only fail back to a strictly higher-priority source once
        // it has been continuously online for >= 30 seconds.
        let cur_idx = self
            .active_source
            .as_deref()
            .and_then(|c| self.source_order.iter().position(|id| id == c))
            .unwrap_or(self.source_order.len());

        for candidate_id in self.source_order.iter().take(cur_idx) {
            if let Some(h) = is_alive(candidate_id)
                && let Some(since) = h.online_since
                && now.saturating_duration_since(since) >= EGRESS_FAILBACK_STABILITY
            {
                self.active_source = Some(candidate_id.clone());
                break;
            }
        }
        self.active_source.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fails_over_after_6s_and_fails_back_only_after_30s_stability() {
        let t0 = Instant::now();
        let mut fsm = EgressFailoverState::new(vec!["host-a".into(), "server".into()]);

        // host-a heartbeat expired (7s ago) -> fails over to server
        let h_fail = vec![
            SourceHealth {
                id: "host-a".into(),
                online: true,
                online_since: Some(t0),
                last_heartbeat: t0,
            },
            SourceHealth {
                id: "server".into(),
                online: true,
                online_since: Some(t0),
                last_heartbeat: t0 + Duration::from_secs(7),
            },
        ];
        assert_eq!(
            fsm.select(&h_fail, t0 + Duration::from_secs(7)).as_deref(),
            Some("server")
        );

        // host-a comes back online for only 10s -> MUST NOT fail back yet
        let t_back = t0 + Duration::from_secs(10);
        let h_10s = vec![
            SourceHealth {
                id: "host-a".into(),
                online: true,
                online_since: Some(t_back),
                last_heartbeat: t_back + Duration::from_secs(10),
            },
            SourceHealth {
                id: "server".into(),
                online: true,
                online_since: Some(t0),
                last_heartbeat: t_back + Duration::from_secs(10),
            },
        ];
        assert_eq!(
            fsm.select(&h_10s, t_back + Duration::from_secs(10))
                .as_deref(),
            Some("server")
        );

        // After 31s continuously online -> fails back to host-a
        let h_31s = vec![
            SourceHealth {
                id: "host-a".into(),
                online: true,
                online_since: Some(t_back),
                last_heartbeat: t_back + Duration::from_secs(31),
            },
            SourceHealth {
                id: "server".into(),
                online: true,
                online_since: Some(t0),
                last_heartbeat: t_back + Duration::from_secs(31),
            },
        ];
        assert_eq!(
            fsm.select(&h_31s, t_back + Duration::from_secs(31))
                .as_deref(),
            Some("host-a")
        );
    }
}

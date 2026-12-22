//! Virtual computer private-network firewall (`nftables` + policy routing) and
//! host browser-network egress tunnel (`SO_MARK`, DoH `:5353`, `egress`/`quality` probes)
//! (`FP-053`, `FP-054`).

pub mod browser_tunnel;
pub mod doh_proxy;
pub mod linux_executor;
pub mod nft_rules;
pub mod policy_reconciler;
pub mod probes;

pub use browser_tunnel::{
    BOTSEAT_FWMARK, BOTSEAT_TUN_IPV4, BOTSEAT_TUN_IPV6, BOTSEAT_TUN_MTU, BOTSEAT_TUN_NAME,
    BrowserNetworkState, DEFAULT_SOCKS5_PORT, EgressFailoverState, build_marked_tcp_socket,
};
pub use doh_proxy::{DEFAULT_DOH_PORT, DohProxyConfig, resolve_doh_wire, spawn_doh_udp_proxy};
pub use linux_executor::{
    LinuxNetworkStageExecutor, apply_nftables_plan_linux, discover_connected_ipv4_prefixes,
    render_atomic_nft_script,
};
pub use nft_rules::{
    NftRulePlan, PolicyRoutingPlan, render_nftables_ruleset, render_policy_routing_plan,
};
pub use policy_reconciler::{NetworkPolicyReconciler, PolicyApplyStatus};
pub use probes::{EgressProbeResult, NetworkProbeRunner, QualityProbeResult};

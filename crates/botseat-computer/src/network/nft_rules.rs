//! Pure `nftables` (`table inet botseat_network`) and Linux policy-routing rule generator
//! (`Spec 007` §4.2 / `FP-053` / `FP-054`).
//!
//! Honest engineering-isolation note: when the container `box` user has `NOPASSWD: ALL`,
//! these rules provide misuse prevention and engineering isolation rather than a root-hostile boundary.

use std::net::IpAddr;

use botseat_core::network_policy::{
    ComputerNetworkPolicy, ComputerNetworkPolicyMode, PrivateModelEndpoint,
};

use crate::network::browser_tunnel::BOTSEAT_FWMARK;

pub const POLICY_ROUTE_TABLE_ID: u32 = 18791;
pub const UNREACHABLE_DEFAULT_METRIC: u32 = 42760;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NftRulePlan {
    pub ruleset: String,
    pub model_endpoint_count: usize,
    pub allowlist_rule_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRoutingPlan {
    pub rules: Vec<String>,
    pub table_routes: Vec<String>,
    pub sysctls: Vec<(&'static str, &'static str)>,
}

/// Render complete `table inet botseat_network` ruleset matching `docs/computer-control-protocol.md` §4.2.
pub fn render_nftables_ruleset(
    policy: &ComputerNetworkPolicy,
    private_model_endpoints: &[PrivateModelEndpoint],
    management_ip: Option<IpAddr>,
    management_port: u16,
    host_proxy_target: Option<(IpAddr, u16)>,
) -> NftRulePlan {
    let mut out = String::new();
    out.push_str("table inet botseat_network {\n");

    // Chain 1: transport (route output prio -150)
    out.push_str("  chain transport {\n");
    out.push_str("    type route hook output priority -150; policy accept;\n");
    out.push_str(
        "    # Clear inherited fwmark for private destinations before selective marking\n",
    );
    out.push_str("    ip daddr { 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, 100.64.0.0/10 } meta mark set 0\n");
    out.push_str("    ip6 daddr { fc00::/7, fe80::/10 } meta mark set 0\n");
    out.push_str(&format!(
        "    tcp sport {{ 8790, 6200-6299 }} meta mark set 0x{BOTSEAT_FWMARK:x}\n"
    ));
    if let Some(mgmt) = management_ip {
        let family = if mgmt.is_ipv4() { "ip" } else { "ip6" };
        out.push_str(&format!(
            "    {family} daddr {mgmt} tcp dport {management_port} meta mark set 0x{BOTSEAT_FWMARK:x}\n"
        ));
    }
    if let Some((hp_ip, hp_port)) = host_proxy_target {
        let family = if hp_ip.is_ipv4() { "ip" } else { "ip6" };
        out.push_str(&format!(
            "    {family} daddr {hp_ip} tcp dport {hp_port} meta mark set 0x{BOTSEAT_FWMARK:x}\n"
        ));
    }
    for ep in private_model_endpoints {
        let family = if ep.ip.is_ipv4() { "ip" } else { "ip6" };
        out.push_str(&format!(
            "    {family} daddr {} tcp dport {} meta mark set 0x{BOTSEAT_FWMARK:x}\n",
            ep.ip, ep.port
        ));
    }
    match policy.mode {
        ComputerNetworkPolicyMode::Lan => {
            out.push_str(&format!(
                "    ip daddr {{ 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, 100.64.0.0/10 }} tcp dport 1-65535 meta mark set 0x{BOTSEAT_FWMARK:x}\n"
            ));
            out.push_str(&format!(
                "    ip6 daddr {{ fc00::/7, fe80::/10 }} tcp dport 1-65535 meta mark set 0x{BOTSEAT_FWMARK:x}\n"
            ));
        }
        ComputerNetworkPolicyMode::Allowlist => {
            for r in &policy.rules {
                let family = if r.cidr.contains(':') { "ip6" } else { "ip" };
                let port_expr = if r.port_start == r.port_end {
                    format!("{}", r.port_start)
                } else {
                    format!("{}-{}", r.port_start, r.port_end)
                };
                out.push_str(&format!(
                    "    {family} daddr {} tcp dport {port_expr} meta mark set 0x{BOTSEAT_FWMARK:x}\n",
                    r.cidr
                ));
            }
        }
    }
    out.push_str("  }\n\n");

    // Chain 2: dns (nat output prio -110)
    out.push_str("  chain dns {\n");
    out.push_str("    type nat hook output priority -110; policy accept;\n");
    out.push_str(&format!(
        "    meta mark != 0x{BOTSEAT_FWMARK:x} udp dport 53 redirect to :5353\n"
    ));
    out.push_str(&format!(
        "    meta mark != 0x{BOTSEAT_FWMARK:x} tcp dport 53 redirect to :5353\n"
    ));
    out.push_str("  }\n\n");

    // Chain 3: enforce (filter output prio 0, policy drop)
    out.push_str("  chain enforce {\n");
    out.push_str("    type filter hook output priority 0; policy drop;\n");
    out.push_str("    oifname \"lo\" accept\n");
    out.push_str("    udp dport 5353 accept\n");
    out.push_str("    tcp dport 5353 accept\n");
    out.push_str(&format!("    meta mark 0x{BOTSEAT_FWMARK:x} accept\n"));
    if let Some(mgmt) = management_ip {
        let family = if mgmt.is_ipv4() { "ip" } else { "ip6" };
        out.push_str(&format!(
            "    {family} daddr {mgmt} tcp dport {management_port} accept\n"
        ));
    }
    out.push_str("    oifname \"botseat0\" tcp dport 1-65535 accept\n");
    out.push_str("    reject with icmpx type admin-prohibited\n");
    out.push_str("  }\n\n");

    // Chain 4: rpf (filter prerouting prio -150)
    out.push_str("  chain rpf {\n");
    out.push_str("    type filter hook prerouting priority -150; policy accept;\n");
    out.push_str(&format!(
        "    iifname \"eth0\" meta mark set 0x{BOTSEAT_FWMARK:x}\n"
    ));
    out.push_str("  }\n\n");

    // Chain 5: forwarding (filter forward prio 0, policy drop)
    out.push_str("  chain forwarding {\n");
    out.push_str("    type filter hook forward priority 0; policy drop;\n");
    out.push_str("    ct state established,related accept\n");
    out.push_str("    iifname \"eth0\" tcp dport { 8790, 6200-6299 } accept\n");
    out.push_str("  }\n");
    out.push_str("}\n");

    NftRulePlan {
        ruleset: out,
        model_endpoint_count: private_model_endpoints.len(),
        allowlist_rule_count: policy.rules.len(),
    }
}

/// Render policy routing rules (`pref 94/95/96/97/98/100/101/110`), `table 18791` fail-closed
/// unreachable default, and `rp_filter=0` / `src_valid_mark=1` sysctl requirements.
pub fn render_policy_routing_plan(
    policy: &ComputerNetworkPolicy,
    connected_prefixes: &[String],
    management_ip: Option<IpAddr>,
    management_port: u16,
    private_model_endpoints: &[PrivateModelEndpoint],
    tunnel_active: bool,
) -> PolicyRoutingPlan {
    let mut rules = Vec::new();
    for pfx in connected_prefixes {
        rules.push(format!("pref 94 to {pfx} lookup main"));
    }
    if let Some(mgmt) = management_ip {
        rules.push(format!(
            "pref 95 to {mgmt} ipproto tcp dport {management_port} lookup main"
        ));
    }
    rules.push("pref 96 ipproto tcp sport 8790 lookup main".to_owned());
    rules.push("pref 97 ipproto tcp sport 6200-6299 lookup main".to_owned());

    match policy.mode {
        ComputerNetworkPolicyMode::Lan => {
            for net in [
                "10.0.0.0/8",
                "172.16.0.0/12",
                "192.168.0.0/16",
                "169.254.0.0/16",
                "100.64.0.0/10",
            ] {
                rules.push(format!("pref 98 to {net} lookup main"));
            }
        }
        ComputerNetworkPolicyMode::Allowlist => {
            for r in &policy.rules {
                rules.push(format!("pref 98 to {} lookup main", r.cidr));
            }
        }
    }
    for ep in private_model_endpoints {
        rules.push(format!("pref 98 to {} lookup main", ep.ip));
    }

    rules.push(format!(
        "pref 100 fwmark 0x{BOTSEAT_FWMARK:x}/0xffff lookup main"
    ));
    rules.push(format!(
        "pref 101 fwmark 0x{BOTSEAT_FWMARK:x}/0xffff prohibit"
    ));
    rules.push(format!("pref 110 lookup {POLICY_ROUTE_TABLE_ID}"));

    let mut table_routes = Vec::new();
    if tunnel_active {
        table_routes.push(format!(
            "default dev botseat0 metric 10 table {POLICY_ROUTE_TABLE_ID}"
        ));
    }
    table_routes.push(format!(
        "unreachable default metric {UNREACHABLE_DEFAULT_METRIC} table {POLICY_ROUTE_TABLE_ID}"
    ));

    PolicyRoutingPlan {
        rules,
        table_routes,
        sysctls: vec![("rp_filter", "0"), ("src_valid_mark", "1")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_core::network_policy::ComputerNetworkPolicyRule;

    #[test]
    fn renders_all_five_nftables_chains_and_fail_closed_unreachable_route() {
        let policy = ComputerNetworkPolicy {
            mode: ComputerNetworkPolicyMode::Allowlist,
            rules: vec![ComputerNetworkPolicyRule {
                cidr: "192.168.10.0/24".into(),
                port_start: 8000,
                port_end: 8010,
                description: None,
            }],
            revision: 4,
        };
        let eps = vec![PrivateModelEndpoint {
            ip: "192.168.1.50".parse().unwrap(),
            port: 11434,
        }];
        let plan = render_nftables_ruleset(
            &policy,
            &eps,
            Some("172.18.0.2".parse().unwrap()),
            8787,
            None,
        );
        for expected in [
            "table inet botseat_network",
            "chain transport",
            "chain dns",
            "chain enforce",
            "chain rpf",
            "chain forwarding",
            "192.168.10.0/24 tcp dport 8000-8010 meta mark set 0x4f54",
            "192.168.1.50 tcp dport 11434 meta mark set 0x4f54",
            "redirect to :5353",
            "policy drop",
        ] {
            assert!(
                plan.ruleset.contains(expected),
                "missing '{expected}' in:\n{}",
                plan.ruleset
            );
        }

        let routes = render_policy_routing_plan(
            &policy,
            &["172.18.0.0/16".into()],
            Some("172.18.0.2".parse().unwrap()),
            8787,
            &eps,
            false,
        );
        assert!(routes.rules.iter().any(|r| r.starts_with("pref 94 ")));
        assert!(routes.rules.iter().any(|r| r.starts_with("pref 95 ")));
        assert!(
            routes
                .rules
                .iter()
                .any(|r| r.starts_with("pref 98 to 192.168.10.0/24"))
        );
        assert!(
            routes
                .rules
                .iter()
                .any(|r| r.starts_with("pref 100 fwmark 0x4f54"))
        );
        assert!(
            routes
                .rules
                .iter()
                .any(|r| r.starts_with("pref 110 lookup 18791"))
        );
        assert!(
            routes
                .table_routes
                .iter()
                .any(|r| r.contains("unreachable default metric 42760"))
        );
    }
}

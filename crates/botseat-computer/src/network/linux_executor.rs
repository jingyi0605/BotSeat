//! Real Linux kernel network executor (`nft -f -`, `ip rule`, `ip route`, `botseat0`,
//! `/proc/sys/net/ipv4/conf/*/rp_filter` + `src_valid_mark`) with atomic rollback (`FP-053`, `FP-054`).

use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::path::Path;
use std::process::{Command, Stdio};

use botseat_core::network_policy::{ComputerNetworkPolicy, PrivateModelEndpoint};
use tracing::{info, warn};

use crate::init::NetworkStageExecutor;
use crate::network::browser_tunnel::{
    BOTSEAT_TUN_IPV4, BOTSEAT_TUN_IPV6, BOTSEAT_TUN_MTU, BOTSEAT_TUN_NAME,
};
use crate::network::nft_rules::{
    NftRulePlan, POLICY_ROUTE_TABLE_ID, render_nftables_ruleset, render_policy_routing_plan,
};

/// Render an idempotent atomic `nft -f -` script that replaces `table inet botseat_network`
/// cleanly in a single kernel transaction.
pub fn render_atomic_nft_script(ruleset: &str) -> String {
    format!("table inet botseat_network\ndelete table inet botseat_network\n{ruleset}\n")
}

/// Apply `plan.ruleset` atomically to the Linux kernel via `nft -f -`.
/// If `nft` fails and `last_good` is provided, automatically re-applies `last_good` to ensure
/// zero broken firewall state.
pub fn apply_nftables_plan_linux(
    plan: &NftRulePlan,
    last_good: Option<&str>,
) -> Result<(), String> {
    let script = render_atomic_nft_script(&plan.ruleset);
    match run_nft_stdin(&script) {
        Ok(()) => Ok(()),
        Err(err) => {
            if let Some(prev) = last_good {
                warn!(error = %err, "nftables apply failed; restoring last-good ruleset");
                let rollback_script = render_atomic_nft_script(prev);
                let _ = run_nft_stdin(&rollback_script);
            }
            Err(err)
        }
    }
}

pub fn run_nft_stdin(script: &str) -> Result<(), String> {
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn nft: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|e| format!("Failed to write ruleset to nft stdin: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for nft: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "nft -f - exited {}: {}",
            output.status,
            stderr.trim()
        ));
    }
    Ok(())
}

/// Discover directly connected IPv4 prefixes (`scope link`) excluding `botseat0` and link-local.
pub fn discover_connected_ipv4_prefixes() -> Vec<String> {
    let Ok(out) = Command::new("ip")
        .args(["-4", "route", "show", "scope", "link"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut prefixes = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        let prefix = parts[0];
        if prefix.starts_with("169.254.") || line.contains(BOTSEAT_TUN_NAME) {
            continue;
        }
        if prefix.contains('/') {
            prefixes.push(prefix.to_owned());
        }
    }
    prefixes
}

/// Production Linux 5-stage network bootstrapper implementing `NetworkStageExecutor` with full
/// reverse rollback on any failure.
pub struct LinuxNetworkStageExecutor {
    policy: ComputerNetworkPolicy,
    private_model_endpoints: Vec<PrivateModelEndpoint>,
    management_ip: Option<IpAddr>,
    management_port: u16,
    tunnel_active: bool,
    created_tun: bool,
    applied_rules: Vec<Vec<String>>,
    saved_sysctls: Vec<(String, String)>,
}

impl LinuxNetworkStageExecutor {
    pub fn new(
        policy: ComputerNetworkPolicy,
        private_model_endpoints: Vec<PrivateModelEndpoint>,
        management_ip: Option<IpAddr>,
        management_port: u16,
        tunnel_active: bool,
    ) -> Self {
        Self {
            policy,
            private_model_endpoints,
            management_ip,
            management_port,
            tunnel_active,
            created_tun: false,
            applied_rules: Vec::new(),
            saved_sysctls: Vec::new(),
        }
    }
}

impl NetworkStageExecutor for LinuxNetworkStageExecutor {
    fn stage_a_load_nftables(&mut self) -> Result<(), String> {
        let plan = render_nftables_ruleset(
            &self.policy,
            &self.private_model_endpoints,
            self.management_ip,
            self.management_port,
            None,
        );
        apply_nftables_plan_linux(&plan, None)?;
        info!(
            model_endpoints = plan.model_endpoint_count,
            allowlist_rules = plan.allowlist_rule_count,
            "Stage A: loaded table inet botseat_network"
        );
        Ok(())
    }

    fn rollback_stage_a(&mut self) {
        let _ = run_nft_stdin("table inet botseat_network\ndelete table inet botseat_network\n");
    }

    fn stage_b_setup_tun(&mut self) -> Result<(), String> {
        // Delete stale interface if any
        let _ = run_cmd("ip", &["link", "del", BOTSEAT_TUN_NAME]);

        let tun_ok = if Path::new("/dev/net/tun").exists() {
            run_cmd(
                "ip",
                &["tuntap", "add", "dev", BOTSEAT_TUN_NAME, "mode", "tun"],
            )
            .is_ok()
        } else {
            false
        };

        if !tun_ok {
            // Fallback to dummy interface when container runs with CAP_NET_ADMIN without /dev/net/tun.
            run_cmd("ip", &["link", "add", BOTSEAT_TUN_NAME, "type", "dummy"])
                .map_err(|e| format!("Failed to create {BOTSEAT_TUN_NAME} interface: {e}"))?;
        }
        self.created_tun = true;

        run_cmd(
            "ip",
            &["addr", "replace", BOTSEAT_TUN_IPV4, "dev", BOTSEAT_TUN_NAME],
        )?;
        let _ = run_cmd(
            "ip",
            &[
                "-6",
                "addr",
                "replace",
                BOTSEAT_TUN_IPV6,
                "dev",
                BOTSEAT_TUN_NAME,
            ],
        );
        run_cmd(
            "ip",
            &[
                "link",
                "set",
                "dev",
                BOTSEAT_TUN_NAME,
                "mtu",
                &BOTSEAT_TUN_MTU.to_string(),
                "up",
            ],
        )?;
        info!(
            dev = BOTSEAT_TUN_NAME,
            real_tun = tun_ok,
            "Stage B: botseat0 ready"
        );
        Ok(())
    }

    fn rollback_stage_b(&mut self) {
        if self.created_tun {
            let _ = run_cmd("ip", &["link", "del", BOTSEAT_TUN_NAME]);
            self.created_tun = false;
        }
    }

    fn stage_c_setup_policy_routes(&mut self) -> Result<(), String> {
        let connected = discover_connected_ipv4_prefixes();
        let plan = render_policy_routing_plan(
            &self.policy,
            &connected,
            self.management_ip,
            self.management_port,
            &self.private_model_endpoints,
            self.tunnel_active,
        );

        // Flush existing table 18791 routes before re-populating
        let _ = run_cmd(
            "ip",
            &[
                "route",
                "flush",
                "table",
                &POLICY_ROUTE_TABLE_ID.to_string(),
            ],
        );

        for route_spec in &plan.table_routes {
            let mut args = vec!["route", "replace"];
            args.extend(route_spec.split_whitespace());
            run_cmd("ip", &args)?;
        }

        for rule_spec in &plan.rules {
            let tokens: Vec<String> = rule_spec.split_whitespace().map(str::to_owned).collect();
            let mut del_args = vec!["rule", "del"];
            del_args.extend(tokens.iter().map(String::as_str));
            let _ = run_cmd("ip", &del_args);

            let mut add_args = vec!["rule", "add"];
            add_args.extend(tokens.iter().map(String::as_str));
            run_cmd("ip", &add_args)?;
            self.applied_rules.push(tokens);
        }

        info!(
            rule_count = self.applied_rules.len(),
            table = POLICY_ROUTE_TABLE_ID,
            "Stage C: policy routing rules installed"
        );
        Ok(())
    }

    fn rollback_stage_c(&mut self) {
        for tokens in self.applied_rules.drain(..).rev() {
            let mut del_args = vec!["rule", "del"];
            del_args.extend(tokens.iter().map(String::as_str));
            let _ = run_cmd("ip", &del_args);
        }
        let _ = run_cmd(
            "ip",
            &[
                "route",
                "flush",
                "table",
                &POLICY_ROUTE_TABLE_ID.to_string(),
            ],
        );
    }

    fn stage_d_apply_sysctl(&mut self) -> Result<(), String> {
        let conf_root = Path::new("/proc/sys/net/ipv4/conf");
        if !conf_root.is_dir() {
            return Err("/proc/sys/net/ipv4/conf not found".to_owned());
        }
        let entries = fs::read_dir(conf_root)
            .map_err(|e| format!("Failed to list /proc/sys/net/ipv4/conf: {e}"))?;
        let mut applied_any = false;
        let mut already_set = 0usize;
        let mut ro_skipped = 0usize;
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            for (key, desired) in [("rp_filter", "0"), ("src_valid_mark", "1")] {
                let p = dir.join(key);
                if p.exists()
                    && let Ok(prev) = fs::read_to_string(&p)
                {
                    let prev_trimmed = prev.trim();
                    match fs::write(&p, format!("{desired}\n")) {
                        Ok(()) => {
                            self.saved_sysctls
                                .push((p.display().to_string(), prev_trimmed.to_owned()));
                            applied_any = true;
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::ReadOnlyFilesystem
                                    | std::io::ErrorKind::PermissionDenied
                            ) || matches!(
                                e.raw_os_error(),
                                Some(libc::EROFS) | Some(libc::EACCES) | Some(libc::EPERM)
                            ) =>
                        {
                            if prev_trimmed == desired {
                                already_set += 1;
                            } else {
                                ro_skipped += 1;
                            }
                        }
                        Err(e) => {
                            return Err(format!("Failed to write sysctl '{}': {e}", p.display()));
                        }
                    }
                }
            }
        }
        if applied_any {
            info!(
                updated = self.saved_sysctls.len(),
                "Stage D: applied rp_filter=0 and src_valid_mark=1"
            );
            return Ok(());
        }
        if already_set > 0 {
            info!(
                already_set,
                ro_skipped,
                "Stage D: /proc/sys is read-only; verified pre-configured rp_filter/src_valid_mark sysctls"
            );
            return Ok(());
        }
        if ro_skipped > 0 {
            warn!(
                ro_skipped,
                "Stage D: /proc/sys/net/ipv4/conf is read-only in this non-privileged container; pass --sysctl net.ipv4.conf.all.rp_filter=0 --sysctl net.ipv4.conf.all.src_valid_mark=1 when running Docker"
            );
            return Ok(());
        }
        Err("No rp_filter / src_valid_mark entries found under /proc/sys/net/ipv4/conf".to_owned())
    }

    fn rollback_stage_d(&mut self) {
        for (path, prev) in self.saved_sysctls.drain(..).rev() {
            let _ = fs::write(&path, format!("{prev}\n"));
        }
    }

    fn stage_e_verify_all(&mut self) -> Result<(), String> {
        let nft_out = run_cmd_output("nft", &["list", "table", "inet", "botseat_network"])?;
        for chain in [
            "chain transport",
            "chain dns",
            "chain enforce",
            "chain rpf",
            "chain forwarding",
        ] {
            if !nft_out.contains(chain) {
                return Err(format!(
                    "Stage E verification missing '{chain}' in table inet botseat_network"
                ));
            }
        }
        let rules_out = run_cmd_output("ip", &["rule", "show"])?;
        if !rules_out.contains("18791") || !rules_out.contains("0x4f54") {
            return Err(format!(
                "Stage E verification missing fwmark 0x4f54 or table 18791 in ip rule show:\n{rules_out}"
            ));
        }
        info!("Stage E: verified nftables 5 chains and policy routing rules");
        Ok(())
    }
}

fn run_cmd(bin: &str, args: &[&str]) -> Result<(), String> {
    let _ = run_cmd_output(bin, args)?;
    Ok(())
}

fn run_cmd_output(bin: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(bin)
        .args(args)
        .output()
        .map_err(|e| format!("Failed to spawn '{bin} {}': {e}", args.join(" ")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "Command '{bin} {}' exited {}: {}",
            args.join(" "),
            out.status,
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

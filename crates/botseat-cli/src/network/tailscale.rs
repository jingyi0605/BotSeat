//! Tailscale private Serve HTTPS orchestration (`tailscale-routes.json`).
//!
//! Security & reliability invariants (Spec 003 Requirement 9):
//! - External engine only, owner onboarding completed.
//! - STRICTLY FORBIDS Tailscale Funnel (`AllowFunnel` / `Foreground` / conflicting routes are rejected).
//! - Records BotSeat-managed routes in `tailscale-routes.json` and only removes unmodified self-managed routes.
//! - On verification failure during `enable`, rolls back newly created route, `.env`, and stack (never silently downgrades to HTTP).

use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::atomic::write_atomic_0600;
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandRunner, CommandSpec};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedTailscaleRoute {
    pub dns_name: String,
    pub https_port: u16,
    pub target_url: String,
    pub created_by_botseat: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleRoutesLedger {
    pub schema_version: u32,
    pub routes: Vec<ManagedTailscaleRoute>,
}

impl TailscaleRoutesLedger {
    pub fn read_optional(path: &Path) -> CliResult<Self> {
        if !path.is_file() {
            return Ok(Self {
                schema_version: 1,
                routes: Vec::new(),
            });
        }
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw).unwrap_or(Self {
            schema_version: 1,
            routes: Vec::new(),
        }))
    }

    pub fn write(&self, path: &Path) -> CliResult<()> {
        write_atomic_0600(path, &serde_json::to_vec_pretty(self)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleNodeInfo {
    pub online: bool,
    pub dns_name: String,
    pub https_cert_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouteOwnership {
    Botseat,
    External,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeInspection {
    pub funnel_enabled: bool,
    pub foreground_active: bool,
    pub existing_target: Option<String>,
    pub has_conflict: bool,
}

/// Query `tailscale status --json` and parse online status, MagicDNS name, and HTTPS cert support.
pub fn query_tailscale_node(runner: &dyn CommandRunner) -> CliResult<TailscaleNodeInfo> {
    let out = runner.run(&CommandSpec::new("tailscale").args(["status", "--json"]))?;
    if !out.success() {
        return Err(CliError::new(
            DeployErrorCode::TailscaleError,
            format!("`tailscale status --json` failed: {}", out.stderr.trim()),
        ));
    }
    let val: Value = serde_json::from_str(&out.stdout).map_err(|e| {
        CliError::new(
            DeployErrorCode::TailscaleError,
            format!("Invalid `tailscale status --json` output: {e}"),
        )
    })?;

    let backend_state = val
        .get("BackendState")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let self_node = val.get("Self").unwrap_or(&Value::Null);
    let online = backend_state.eq_ignore_ascii_case("Running")
        && self_node
            .get("Online")
            .and_then(Value::as_bool)
            .unwrap_or(true);
    let dns_name = self_node
        .get("DNSName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_owned();
    let cert_domains = val
        .get("CertDomains")
        .and_then(Value::as_array)
        .map(|a| !a.is_empty())
        .unwrap_or(false);

    if dns_name.is_empty() {
        return Err(CliError::new(
            DeployErrorCode::TailscaleError,
            "Tailscale MagicDNS hostname is unavailable; enable MagicDNS in your Tailscale admin console.",
        ));
    }

    Ok(TailscaleNodeInfo {
        online,
        dns_name,
        https_cert_enabled: cert_domains,
    })
}

/// Inspect `tailscale serve status --json` for Funnel (`AllowFunnel`), Foreground serve,
/// and existing route bindings on `dns_name:https_port`.
pub fn inspect_tailscale_serve(
    runner: &dyn CommandRunner,
    dns_name: &str,
    https_port: u16,
    expected_target: &str,
) -> CliResult<ServeInspection> {
    let out = runner.run(&CommandSpec::new("tailscale").args(["serve", "status", "--json"]))?;
    if !out.success() {
        // Empty/unconfigured serve returns non-zero or empty JSON on some versions; treat empty as none.
        if out.stdout.trim().is_empty() || out.stdout.trim() == "{}" {
            return Ok(ServeInspection {
                funnel_enabled: false,
                foreground_active: false,
                existing_target: None,
                has_conflict: false,
            });
        }
        return Err(CliError::new(
            DeployErrorCode::TailscaleError,
            format!(
                "`tailscale serve status --json` failed: {}",
                out.stderr.trim()
            ),
        ));
    }

    let trimmed = out.stdout.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(ServeInspection {
            funnel_enabled: false,
            foreground_active: false,
            existing_target: None,
            has_conflict: false,
        });
    }

    let val: Value = serde_json::from_str(trimmed).map_err(|e| {
        CliError::new(
            DeployErrorCode::TailscaleError,
            format!("Invalid `tailscale serve status --json` output: {e}"),
        )
    })?;

    let host_port = format!("{dns_name}:{https_port}");
    let funnel_enabled = val
        .get("AllowFunnel")
        .and_then(Value::as_object)
        .is_some_and(|obj| {
            obj.get(&host_port).and_then(Value::as_bool) == Some(true)
                || obj.values().any(|v| v.as_bool() == Some(true))
        });

    let foreground_active = val
        .get("Foreground")
        .and_then(Value::as_object)
        .is_some_and(|obj| !obj.is_empty());

    let existing_target = val
        .get("Web")
        .and_then(Value::as_object)
        .and_then(|web| web.get(&host_port))
        .and_then(|entry| entry.get("Handlers"))
        .and_then(|h| h.get("/"))
        .and_then(|root| root.get("Proxy"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    let has_conflict = existing_target
        .as_deref()
        .is_some_and(|t| t.trim_end_matches('/') != expected_target.trim_end_matches('/'));

    Ok(ServeInspection {
        funnel_enabled,
        foreground_active,
        existing_target,
        has_conflict,
    })
}

/// Enable private Tailscale Serve HTTPS route (NEVER Funnel).
pub fn create_private_serve_route(
    runner: &dyn CommandRunner,
    https_port: u16,
    target_url: &str,
) -> CliResult<()> {
    let out = runner.run(&CommandSpec::new("tailscale").args([
        "serve",
        "--bg",
        &format!("--https={https_port}"),
        target_url,
    ]))?;
    if !out.success() {
        return Err(CliError::new(
            DeployErrorCode::TailscaleError,
            format!(
                "Failed to create Tailscale Serve route: {}",
                out.stderr.trim()
            ),
        ));
    }
    Ok(())
}

/// Remove a Tailscale Serve HTTPS route for `https_port`.
pub fn remove_private_serve_route(runner: &dyn CommandRunner, https_port: u16) -> CliResult<()> {
    let out = runner.run(&CommandSpec::new("tailscale").args([
        "serve",
        &format!("--https={https_port}"),
        "off",
    ]))?;
    if !out.success() {
        return Err(CliError::new(
            DeployErrorCode::TailscaleError,
            format!(
                "Failed to remove Tailscale Serve route: {}",
                out.stderr.trim()
            ),
        ));
    }
    Ok(())
}

/// Helper to create a new ledger entry.
pub fn new_managed_route(
    dns_name: &str,
    https_port: u16,
    target_url: &str,
    created_by_botseat: bool,
) -> ManagedTailscaleRoute {
    ManagedTailscaleRoute {
        dns_name: dns_name.to_owned(),
        https_port,
        target_url: target_url.to_owned(),
        created_by_botseat,
        created_at: Utc::now().to_rfc3339(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{CommandOutput, MockCommandRunner};

    #[test]
    fn detects_funnel_foreground_and_route_conflicts() {
        let runner = MockCommandRunner::new();
        runner.push_output(CommandOutput::ok(
            r#"{
                "AllowFunnel": {"node.ts.net:443": true},
                "Foreground": {"abc": {}},
                "Web": {"node.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:9999"}}}}
            }"#,
        ));
        let insp =
            inspect_tailscale_serve(&runner, "node.ts.net", 443, "http://127.0.0.1:8787").unwrap();
        assert!(insp.funnel_enabled);
        assert!(insp.foreground_active);
        assert!(insp.has_conflict);
    }
}

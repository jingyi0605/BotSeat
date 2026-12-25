//! Network proxy governance (`botseat proxy status|set|test`, `FP-014`).
//!
//! Features:
//! - Reads `LocalProxyUpdate` strictly from stdin (`--config-stdin`)
//! - Merges mandatory `NO_PROXY` entries automatically
//! - Maps container-side loopback proxy host (`127.0.0.1`/`localhost`) to engine host address
//! - Applies managed-engine Docker daemon drop-in when requested
//! - Rolls back `proxy.json`, `.env`, drop-in, and stack on any failure
//! - `proxy test` runs 4 probes (`proxy-tcp`, `model-api`, `github`, `registry`) supporting HTTP/HTTPS/SOCKS5.

use std::collections::BTreeSet;
use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;

use crate::args::{ProxyCommand, ProxySubcommand};
use crate::commands::CommandContext;
use crate::compose::{ComposeProject, expected_services};
use crate::config::atomic::write_atomic_0600;
use crate::config::env::{read_env_file, write_env_file};
use crate::config::manifest::InstallationManifest;
use crate::engine::provider_for_kind;
use crate::errors::{CliError, CliResult};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};
use crate::redaction::SensitiveRedactor;

/// Mandatory NO_PROXY list merged in front of user-supplied entries.
pub const MANDATORY_NO_PROXY: &[&str] = &[
    "127.0.0.1",
    "localhost",
    "::1",
    "worker",
    "computer",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "host.docker.internal",
    "postgres",
    "server",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalProxyUpdate {
    pub schema_version: u32,
    pub mode: String, // "off" | "manual" | "system"
    #[serde(default = "default_protocol")]
    pub protocol: String, // "http" | "https" | "socks5"
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub clear_password: bool,
    #[serde(default)]
    pub no_proxy: Option<String>,
    #[serde(default = "default_true")]
    pub apply_to_containers: bool,
    #[serde(default = "default_true")]
    pub apply_to_docker_daemon: bool,
}

fn default_protocol() -> String {
    "http".to_owned()
}
fn default_true() -> bool {
    true
}

/// Redacted proxy status payload returned by `proxy status --json` (never echoes plaintext password).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactedProxyStatus {
    pub schema_version: u32,
    pub mode: String,
    pub protocol: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub has_password: bool,
    pub no_proxy: String,
    pub apply_to_containers: bool,
    pub apply_to_docker_daemon: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyProbeResult {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

pub fn merge_mandatory_no_proxy(extra: Option<&str>) -> String {
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::new();
    for item in MANDATORY_NO_PROXY {
        if seen.insert((*item).to_owned()) {
            ordered.push((*item).to_owned());
        }
    }
    if let Some(raw) = extra {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                ordered.push(trimmed.to_owned());
            }
        }
    }
    ordered.join(",")
}

/// Map loopback proxy host (`127.0.0.1`, `localhost`, `::1`) to the container-reachable host alias.
pub fn map_container_proxy_host(host: &str, engine_loopback_host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    if matches!(h.as_str(), "127.0.0.1" | "localhost" | "::1") {
        engine_loopback_host.to_owned()
    } else {
        host.trim().to_owned()
    }
}

fn build_proxy_url(
    protocol: &str,
    host: &str,
    port: u16,
    username: Option<&str>,
    password: Option<&str>,
) -> String {
    match (
        username.filter(|u| !u.is_empty()),
        password.filter(|p| !p.is_empty()),
    ) {
        (Some(u), Some(p)) => format!("{protocol}://{u}:{p}@{host}:{port}"),
        (Some(u), None) => format!("{protocol}://{u}@{host}:{port}"),
        _ => format!("{protocol}://{host}:{port}"),
    }
}

pub async fn run(ctx: &CommandContext, cmd: &ProxyCommand) -> CliResult<String> {
    match &cmd.action {
        ProxySubcommand::Status { json } => {
            let status = read_redacted_proxy_status(ctx)?;
            if *json {
                Ok(serde_json::to_string_pretty(&status)?)
            } else {
                Ok(format!(
                    "Proxy mode: {} | Endpoint: {:?}:{:?} | hasPassword: {} | NO_PROXY: {}",
                    status.mode, status.host, status.port, status.has_password, status.no_proxy
                ))
            }
        }
        ProxySubcommand::Set {
            config_stdin,
            yes: _,
            json,
        } => {
            if !*config_stdin {
                return Err(CliError::invalid_input(
                    "`botseat proxy set` requires `--config-stdin` to pass proxy configuration JSON via stdin.",
                ));
            }
            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let _lock = OperationLockGuard::acquire(&ctx.paths, "proxy-set")?;

            let raw = ctx.read_stdin_bounded(8192, Duration::from_secs(5))?;
            let mut update: LocalProxyUpdate = serde_json::from_slice(&raw)?;
            validate_proxy_update(&update)?;

            // Preserve previous password if omitted and `clearPassword` is false.
            let prev_saved = read_raw_proxy(ctx);
            if update.password.is_none()
                && !update.clear_password
                && let Some(prev) = &prev_saved
            {
                update.password = prev.password.clone();
            }

            let mut redactor = SensitiveRedactor::new();
            if let Some(pw) = &update.password {
                redactor.register_secret(pw);
            }

            let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
            let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
            let old_proxy_bytes = std::fs::read(ctx.paths.proxy_file()).ok();
            let old_env_bytes = std::fs::read(ctx.paths.env_file()).ok();
            let mut file_env = read_env_file(&ctx.paths.env_file())?;

            let no_proxy = merge_mandatory_no_proxy(update.no_proxy.as_deref());
            let (container_proxy_url, daemon_proxy_url) = if update.mode == "off" {
                (None, None)
            } else {
                let host = update.host.as_deref().unwrap_or("127.0.0.1");
                let port = update.port.unwrap_or(7890);
                let container_host = map_container_proxy_host(
                    host,
                    &provider.loopback_proxy_host(ctx.runner.as_ref()),
                );
                let c_url = build_proxy_url(
                    &update.protocol,
                    &container_host,
                    port,
                    update.username.as_deref(),
                    update.password.as_deref(),
                );
                let d_url = build_proxy_url(
                    &update.protocol,
                    &container_host,
                    port,
                    update.username.as_deref(),
                    update.password.as_deref(),
                );
                (Some(c_url), Some(d_url))
            };

            let apply_res: CliResult<()> = (|| {
                write_atomic_0600(
                    &ctx.paths.proxy_file(),
                    &serde_json::to_vec_pretty(&update)?,
                )?;

                if update.apply_to_containers && container_proxy_url.is_some() {
                    let u = container_proxy_url.as_deref().unwrap();
                    file_env.insert("HTTP_PROXY".to_owned(), u.to_owned());
                    file_env.insert("HTTPS_PROXY".to_owned(), u.to_owned());
                    file_env.insert("NO_PROXY".to_owned(), no_proxy.clone());
                } else {
                    file_env.remove("HTTP_PROXY");
                    file_env.remove("HTTPS_PROXY");
                    file_env.insert("NO_PROXY".to_owned(), no_proxy.clone());
                }
                write_env_file(&ctx.paths.env_file(), &file_env)?;

                if update.apply_to_docker_daemon && manifest.engine.kind.is_managed() {
                    provider.apply_docker_proxy_drop_in(
                        ctx.runner.as_ref(),
                        daemon_proxy_url.as_deref(),
                        daemon_proxy_url.as_deref(),
                        &no_proxy,
                    )?;
                }

                let project = ComposeProject::from_installation(&ctx.paths, &manifest);
                let mut up_args = vec![
                    "up".to_owned(),
                    "--detach".to_owned(),
                    "--no-deps".to_owned(),
                ];
                let core_targets: Vec<String> = expected_services(&file_env)
                    .into_iter()
                    .filter(|s| s == "worker" || s == "computer")
                    .collect();
                up_args.extend(core_targets);
                let up_out = project.run(provider.as_ref(), ctx.runner.as_ref(), &up_args)?;
                if !up_out.success() {
                    return Err(CliError::unknown(format!(
                        "Failed to rebuild containers with proxy settings: {}",
                        redactor.redact(up_out.stderr.trim())
                    )));
                }
                Ok(())
            })();

            if let Err(err) = apply_res {
                // Full rollback: restore `proxy.json`, `.env`, Docker drop-in, and container stack.
                match old_proxy_bytes {
                    Some(b) => {
                        let _ = write_atomic_0600(&ctx.paths.proxy_file(), &b);
                    }
                    None => {
                        let _ = std::fs::remove_file(ctx.paths.proxy_file());
                    }
                }
                if let Some(b) = old_env_bytes {
                    let _ = write_atomic_0600(&ctx.paths.env_file(), &b);
                }
                if manifest.engine.kind.is_managed() {
                    let prev_no_proxy = merge_mandatory_no_proxy(
                        prev_saved.as_ref().and_then(|p| p.no_proxy.as_deref()),
                    );
                    let prev_daemon_url = prev_saved
                        .as_ref()
                        .filter(|p| p.mode != "off" && p.apply_to_docker_daemon)
                        .map(|p| {
                            let h = map_container_proxy_host(
                                p.host.as_deref().unwrap_or("127.0.0.1"),
                                &provider.loopback_proxy_host(ctx.runner.as_ref()),
                            );
                            build_proxy_url(
                                &p.protocol,
                                &h,
                                p.port.unwrap_or(7890),
                                p.username.as_deref(),
                                p.password.as_deref(),
                            )
                        });
                    let _ = provider.apply_docker_proxy_drop_in(
                        ctx.runner.as_ref(),
                        prev_daemon_url.as_deref(),
                        prev_daemon_url.as_deref(),
                        &prev_no_proxy,
                    );
                }
                let project = ComposeProject::from_installation(&ctx.paths, &manifest);
                let mut rb_args = vec![
                    "up".to_owned(),
                    "--detach".to_owned(),
                    "--no-deps".to_owned(),
                ];
                let rb_targets: Vec<String> = expected_services(&file_env)
                    .into_iter()
                    .filter(|s| s == "worker" || s == "computer")
                    .collect();
                rb_args.extend(rb_targets);
                let _ = project.run_with_timeout(
                    provider.as_ref(),
                    ctx.runner.as_ref(),
                    &rb_args,
                    Some(crate::process::TIMEOUT_COMPOSE_UP_WAIT),
                );
                return Err(CliError::unknown(redactor.redact(&err.message)));
            }

            let redacted = read_redacted_proxy_status(ctx)?;
            if *json {
                Ok(serde_json::to_string_pretty(&redacted)?)
            } else {
                Ok(format!(
                    "Proxy settings applied (mode={}, NO_PROXY merged).",
                    redacted.mode
                ))
            }
        }
        ProxySubcommand::Test { config_stdin, json } => {
            if !*config_stdin {
                return Err(CliError::invalid_input(
                    "`botseat proxy test` requires `--config-stdin`.",
                ));
            }
            let raw = ctx.read_stdin_bounded(8192, Duration::from_secs(5))?;
            let update: LocalProxyUpdate = serde_json::from_slice(&raw)?;
            validate_proxy_update(&update)?;

            let mut redactor = SensitiveRedactor::new();
            if let Some(pw) = &update.password {
                redactor.register_secret(pw);
            }

            let probes = run_four_proxy_probes(&update, &redactor, &ctx.env).await;
            let all_ok = probes.iter().all(|p| p.ok);
            let payload = serde_json::json!({
                "schemaVersion": 1,
                "ok": all_ok,
                "probes": probes,
            });
            if *json {
                Ok(serde_json::to_string_pretty(&payload)?)
            } else {
                let lines: Vec<String> = probes
                    .iter()
                    .map(|p| {
                        format!(
                            "[{}] {}: {}",
                            if p.ok { "OK" } else { "FAIL" },
                            p.name,
                            p.detail
                        )
                    })
                    .collect();
                Ok(lines.join("\n"))
            }
        }
    }
}

async fn run_four_proxy_probes(
    cfg: &LocalProxyUpdate,
    redactor: &SensitiveRedactor,
    env: &std::collections::BTreeMap<String, String>,
) -> Vec<ProxyProbeResult> {
    let mut results = Vec::with_capacity(4);
    let timeout = Duration::from_secs(5);

    // 1. `proxy-tcp`
    let (proxy_url, tcp_ok, tcp_detail) = if cfg.mode == "off" {
        (None, true, "Direct mode (proxy disabled)".to_owned())
    } else {
        let host = cfg.host.as_deref().unwrap_or("127.0.0.1");
        let port = cfg.port.unwrap_or(7890);
        let url = build_proxy_url(
            &cfg.protocol,
            host,
            port,
            cfg.username.as_deref(),
            cfg.password.as_deref(),
        );
        match tokio::time::timeout(timeout, TcpStream::connect((host, port))).await {
            Ok(Ok(_)) => (Some(url), true, format!("Connected to {host}:{port}")),
            Ok(Err(e)) => (
                Some(url),
                false,
                redactor.redact(&format!("TCP error: {e}")),
            ),
            Err(_) => (Some(url), false, format!("TCP timeout to {host}:{port}")),
        }
    };
    results.push(ProxyProbeResult {
        name: "proxy-tcp".to_owned(),
        ok: tcp_ok,
        detail: tcp_detail,
    });

    let mut builder = Client::builder().timeout(timeout);
    if let Some(pu) = &proxy_url
        && let Ok(proxy) = reqwest::Proxy::all(pu)
    {
        builder = builder.proxy(proxy);
    }
    let client = builder.build().ok();

    let model_url = env
        .get("BOTSEAT_PROXY_PROBE_MODEL_URL")
        .cloned()
        .unwrap_or_else(|| "https://api.openai.com/v1/models".to_owned());
    let github_url = env
        .get("BOTSEAT_PROXY_PROBE_GITHUB_URL")
        .cloned()
        .unwrap_or_else(|| "https://api.github.com/zen".to_owned());
    let registry_url = env
        .get("BOTSEAT_PROXY_PROBE_REGISTRY_URL")
        .cloned()
        .unwrap_or_else(|| "https://ghcr.io/v2/".to_owned());

    for (name, url) in [
        ("model-api", model_url),
        ("github", github_url),
        ("registry", registry_url),
    ] {
        let (ok, detail) = match &client {
            Some(c) if tcp_ok => match c.get(&url).send().await {
                Ok(resp) if resp.status().as_u16() < 500 => (
                    true,
                    format!(
                        "HTTP {} via {}",
                        resp.status().as_u16(),
                        redactor.redact(&url)
                    ),
                ),
                Ok(resp) => (false, format!("HTTP {}", resp.status().as_u16())),
                Err(e) => (false, redactor.redact(&e.to_string())),
            },
            _ => (false, "Skipped because proxy-tcp failed".to_owned()),
        };
        results.push(ProxyProbeResult {
            name: name.to_owned(),
            ok,
            detail,
        });
    }

    results
}

fn validate_proxy_update(u: &LocalProxyUpdate) -> CliResult<()> {
    if u.schema_version != 1 {
        return Err(CliError::invalid_input(
            "Unsupported proxy schemaVersion (expected 1).",
        ));
    }
    if !matches!(u.mode.as_str(), "off" | "manual" | "system") {
        return Err(CliError::invalid_input(format!(
            "Invalid proxy mode `{}` (expected off|manual|system).",
            u.mode
        )));
    }
    if u.mode != "off" {
        if !matches!(u.protocol.as_str(), "http" | "https" | "socks5") {
            return Err(CliError::invalid_input(format!(
                "Invalid proxy protocol `{}` (expected http|https|socks5).",
                u.protocol
            )));
        }
        if u.host.as_deref().is_none_or(|h| h.trim().is_empty()) {
            return Err(CliError::invalid_input(
                "Proxy host is required when mode is enabled.",
            ));
        }
        if u.port.is_none_or(|p| p == 0) {
            return Err(CliError::invalid_input(
                "Proxy port (1..65535) is required.",
            ));
        }
    }
    Ok(())
}

fn read_raw_proxy(ctx: &CommandContext) -> Option<LocalProxyUpdate> {
    std::fs::read_to_string(ctx.paths.proxy_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

fn read_redacted_proxy_status(ctx: &CommandContext) -> CliResult<RedactedProxyStatus> {
    if let Some(saved) = read_raw_proxy(ctx) {
        return Ok(RedactedProxyStatus {
            schema_version: 1,
            mode: saved.mode,
            protocol: saved.protocol,
            host: saved.host,
            port: saved.port,
            username: saved.username,
            has_password: saved.password.as_deref().is_some_and(|p| !p.is_empty()),
            no_proxy: merge_mandatory_no_proxy(saved.no_proxy.as_deref()),
            apply_to_containers: saved.apply_to_containers,
            apply_to_docker_daemon: saved.apply_to_docker_daemon,
        });
    }
    Ok(RedactedProxyStatus {
        schema_version: 1,
        mode: "off".to_owned(),
        protocol: "http".to_owned(),
        host: None,
        port: None,
        username: None,
        has_password: false,
        no_proxy: merge_mandatory_no_proxy(None),
        apply_to_containers: true,
        apply_to_docker_daemon: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_mandatory_no_proxy_and_maps_loopback_hosts() {
        let merged = merge_mandatory_no_proxy(Some("internal.corp,worker,custom.local"));
        assert!(merged.contains("127.0.0.1"));
        assert!(merged.contains("worker"));
        assert!(merged.contains("computer"));
        assert!(merged.contains("host.docker.internal"));
        assert!(merged.contains("internal.corp"));
        assert_eq!(merged.matches("worker").count(), 1);

        assert_eq!(
            map_container_proxy_host("127.0.0.1", "host.lima.internal"),
            "host.lima.internal"
        );
        assert_eq!(
            map_container_proxy_host("proxy.corp", "host.docker.internal"),
            "proxy.corp"
        );
    }
}

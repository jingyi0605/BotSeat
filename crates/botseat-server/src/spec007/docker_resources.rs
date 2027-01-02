//! Live Docker container resource inspection, `docker update`, and Docker Compose YAML
//! persistence for personal cloud computers (`GET`/`PUT /api/execution-environments/{id}/resources`).
//!
//! Supports both:
//! - Local Docker engines (`dockerHost` empty or `unix://...`)
//! - Remote Docker hosts over SSH (`dockerHost = "ssh://user@host[:port]"`) or TCP (`tcp://...`)
//!
//! Design principles:
//! - Zero shell string interpolation on user inputs: all subprocesses use explicit argv arrays and `--`
//!   argument terminators.
//! - Every subprocess is strictly time-bounded (`DOCKER_CMD_TIMEOUT`) so unreachable hosts never stall API handlers.
//! - Compose YAML updates are performed in pure Rust (preserving comments, formatting, and sibling services,
//!   while keeping both top-level `mem_limit`/`memswap_limit`/`cpus` and any existing `deploy.resources.limits`
//!   synchronized) and written atomically (temp file + rename), locally or via SSH stdin.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const DOCKER_CMD_TIMEOUT: Duration = Duration::from_secs(15);
const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;

/// Persisted Docker connection metadata for a personal cloud computer (`computers.capabilities.dockerConfig`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredDockerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose_service: Option<String>,
}

impl StoredDockerConfig {
    pub fn normalized(self) -> Self {
        let clean = |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        Self {
            docker_host: clean(self.docker_host),
            container_name: clean(self.container_name),
            compose_file: clean(self.compose_file),
            compose_service: clean(self.compose_service),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.docker_host.is_none()
            && self.container_name.is_none()
            && self.compose_file.is_none()
            && self.compose_service.is_none()
    }
}

/// Live Docker inspection and update result returned to the desktop client.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DockerResourcesRuntimeView {
    pub configured: bool,
    pub available: bool,
    pub applied: bool,
    pub compose_updated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compose_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compose_service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_swap_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
struct InspectedContainer {
    id: String,
    name: String,
    memory_bytes: Option<u64>,
    memory_swap_bytes: Option<u64>,
    cpu_cores: Option<f64>,
    has_nano_cpus: bool,
    compose_file: Option<String>,
    compose_service: Option<String>,
}

/// Validate user-supplied `StoredDockerConfig` fields before persisting or invoking `docker`/`ssh`.
pub fn validate_docker_config(cfg: &StoredDockerConfig) -> Result<(), String> {
    if let Some(host) = cfg.docker_host.as_deref() {
        if host.len() > 256 || host.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("dockerHost must not contain whitespace or control characters".to_owned());
        }
        if !(host.starts_with("ssh://")
            || host.starts_with("unix://")
            || host.starts_with("tcp://")
            || host.starts_with("npipe://"))
        {
            return Err(
                "dockerHost must start with ssh://, unix://, tcp://, or npipe:// (or leave blank for local Docker)"
                    .to_owned(),
            );
        }
        if host.starts_with("ssh://") {
            let _ = parse_ssh_target(host)?;
        }
    }
    if let Some(name) = cfg.container_name.as_deref()
        && (name.is_empty()
            || name.len() > 128
            || !name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    {
        return Err(
            "containerName must start with an ASCII letter or digit and only contain letters, digits, '.', '_', or '-'"
                .to_owned(),
        );
    }
    if let Some(file) = cfg.compose_file.as_deref()
        && (file.is_empty()
            || file.len() > 512
            || file.starts_with('-')
            || file
                .chars()
                .any(|c| c.is_control() || matches!(c, ';' | '|' | '&' | '$' | '`' | '\n' | '\r')))
    {
        return Err("composeFile contains invalid characters".to_owned());
    }
    if let Some(svc) = cfg.compose_service.as_deref()
        && (svc.is_empty()
            || svc.len() > 128
            || !svc
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            || !svc
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    {
        return Err(
            "composeService must start with an ASCII letter or digit and only contain letters, digits, '.', '_', or '-'"
                .to_owned(),
        );
    }
    Ok(())
}

/// Returns true when a cloud computer's `base_url` points to a local/loopback host where local
/// Docker auto-discovery makes sense even if `dockerHost` is unset.
pub fn is_local_computer_url(base_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(base_url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1" | "computer" | "botseat-computer"
    )
}

fn find_docker_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("BOTSEAT_DOCKER_BIN") {
        let p = PathBuf::from(explicit.trim());
        if !explicit.trim().is_empty() && p.is_file() {
            return Some(p);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("docker");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for fallback in [
        "/usr/local/bin/docker",
        "/opt/homebrew/bin/docker",
        "/usr/bin/docker",
    ] {
        let p = Path::new(fallback);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SshTarget {
    user_host: String,
    port: Option<u16>,
}

fn parse_ssh_target(docker_host: &str) -> Result<SshTarget, String> {
    let rest = docker_host
        .strip_prefix("ssh://")
        .ok_or_else(|| "Expected ssh:// Docker host URL".to_owned())?;
    let trimmed = rest.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.contains('/') {
        return Err("Invalid ssh:// Docker host URL".to_owned());
    }
    let (user_part, host_port) = match trimmed.rsplit_once('@') {
        Some((u, hp)) => {
            if u.is_empty()
                || u.starts_with('-')
                || !u
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                return Err("Invalid SSH username in dockerHost".to_owned());
            }
            (Some(u), hp)
        }
        None => (None, trimmed),
    };
    let (host, port) = if let Some(after_open) = host_port.strip_prefix('[') {
        let Some((ipv6, rest)) = after_open.split_once(']') else {
            return Err("Unclosed IPv6 bracket in dockerHost".to_owned());
        };
        if ipv6.is_empty() || !ipv6.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
            return Err("Invalid IPv6 host in dockerHost".to_owned());
        }
        let port = if rest.is_empty() {
            None
        } else if let Some(p_str) = rest.strip_prefix(':') {
            let p = p_str
                .parse::<u16>()
                .ok()
                .filter(|&v| v > 0)
                .ok_or_else(|| "Invalid SSH port in dockerHost".to_owned())?;
            Some(p)
        } else {
            return Err("Invalid IPv6 host/port in dockerHost".to_owned());
        };
        (ipv6, port)
    } else {
        match host_port.rsplit_once(':') {
            Some((h, p_str)) if !h.contains(':') => {
                let p = p_str
                    .parse::<u16>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| "Invalid SSH port in dockerHost".to_owned())?;
                (h, Some(p))
            }
            _ => (host_port, None),
        }
    };
    if host.is_empty()
        || host.starts_with('-')
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
    {
        return Err("Invalid SSH hostname in dockerHost".to_owned());
    }
    let user_host = match user_part {
        Some(u) => format!("{u}@{host}"),
        None => host.to_owned(),
    };
    Ok(SshTarget { user_host, port })
}

async fn run_cmd_with_timeout_raw(
    mut cmd: Command,
    stdin_bytes: Option<&[u8]>,
) -> Result<(bool, String, String), String> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn subprocess: {e}"))?;

    if let Some(payload) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin
            .write_all(payload)
            .await
            .map_err(|e| format!("Failed writing stdin: {e}"))?;
        let _ = stdin.shutdown().await;
    }

    let output = tokio::time::timeout(DOCKER_CMD_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| {
            format!(
                "Docker/SSH command timed out after {}s",
                DOCKER_CMD_TIMEOUT.as_secs()
            )
        })?
        .map_err(|e| format!("Subprocess wait failed: {e}"))?;

    Ok((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    ))
}

async fn run_cmd_with_timeout(
    cmd: Command,
    stdin_bytes: Option<&[u8]>,
) -> Result<(bool, String, String), String> {
    let (ok, stdout, stderr) = run_cmd_with_timeout_raw(cmd, stdin_bytes).await?;
    Ok((ok, stdout.trim().to_owned(), stderr))
}

fn docker_command(docker_bin: &Path, docker_host: Option<&str>) -> Command {
    let mut cmd = Command::new(docker_bin);
    if let Some(host) = docker_host.filter(|s| !s.trim().is_empty()) {
        cmd.arg("-H").arg(host.trim());
    }
    cmd
}

async fn inspect_container(
    docker_bin: &Path,
    docker_host: Option<&str>,
    target: &str,
) -> Result<InspectedContainer, String> {
    if target.is_empty() || target.starts_with('-') {
        return Err(format!("Invalid Docker container target '{target}'"));
    }
    let mut cmd = docker_command(docker_bin, docker_host);
    cmd.args(["inspect", "--type=container", "--", target]);
    let (ok, stdout, stderr) = run_cmd_with_timeout(cmd, None).await?;
    if !ok {
        return Err(if stderr.is_empty() {
            format!("docker inspect failed for container '{target}'")
        } else {
            stderr
        });
    }
    let arr: Vec<Value> = serde_json::from_str(&stdout)
        .map_err(|e| format!("Failed to parse docker inspect JSON: {e}"))?;
    let item = arr
        .first()
        .ok_or_else(|| format!("Docker container '{target}' not found"))?;
    let id = item
        .get("Id")
        .and_then(Value::as_str)
        .unwrap_or(target)
        .to_owned();
    let name = item
        .get("Name")
        .and_then(Value::as_str)
        .map(|s| s.trim_start_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| target.to_owned());
    let host_cfg = item.get("HostConfig");
    let memory_bytes = host_cfg
        .and_then(|h| h.get("Memory"))
        .and_then(Value::as_u64)
        .filter(|&v| v > 0);
    let memory_swap_bytes = host_cfg
        .and_then(|h| h.get("MemorySwap"))
        .and_then(Value::as_i64)
        .and_then(|v| if v > 0 { Some(v as u64) } else { None });
    let nano_cpus = host_cfg
        .and_then(|h| h.get("NanoCpus"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let quota = host_cfg
        .and_then(|h| h.get("CpuQuota"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let period = host_cfg
        .and_then(|h| h.get("CpuPeriod"))
        .and_then(Value::as_i64)
        .unwrap_or(100_000);
    let cpu_cores = if quota > 0 && period > 0 {
        Some(((quota as f64 / period as f64) * 100.0).round() / 100.0)
    } else if nano_cpus > 0 && quota >= 0 {
        Some(((nano_cpus as f64 / 1_000_000_000.0) * 100.0).round() / 100.0)
    } else {
        None
    };

    let labels = item.get("Config").and_then(|c| c.get("Labels"));
    let compose_file = labels
        .and_then(|l| l.get("com.docker.compose.project.config_files"))
        .and_then(Value::as_str)
        .and_then(|raw| {
            // Multiple compose files are comma-separated; the last file is the highest-priority override.
            raw.split(',')
                .map(str::trim)
                .rfind(|s| !s.is_empty())
                .map(str::to_owned)
        });
    let compose_service = labels
        .and_then(|l| l.get("com.docker.compose.service"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Ok(InspectedContainer {
        id,
        name,
        memory_bytes,
        memory_swap_bytes,
        cpu_cores,
        has_nano_cpus: nano_cpus > 0,
        compose_file,
        compose_service,
    })
}

/// Discover and inspect the target container:
/// 1. Explicit `docker_cfg.container_name`
/// 2. Runtime `containerId` reported by `botseat-computer`'s `/v1/system/resources`
/// 3. Fallback `docker ps` search matching published control port from `base_url` (handles custom `hostname:`)
async fn find_and_inspect_container(
    docker_bin: &Path,
    docker_host: Option<&str>,
    docker_cfg: &StoredDockerConfig,
    runtime_container_id: Option<&str>,
    base_url: &str,
) -> Result<InspectedContainer, String> {
    if let Some(explicit) = docker_cfg.container_name.as_deref() {
        return inspect_container(docker_bin, docker_host, explicit).await;
    }

    let mut first_err: Option<String> = None;
    if let Some(cid) = runtime_container_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('-'))
    {
        match inspect_container(docker_bin, docker_host, cid).await {
            Ok(info) => return Ok(info),
            Err(err) => first_err = Some(err),
        }
    }

    if let Ok(parsed) = url::Url::parse(base_url)
        && let Some(port) = parsed.port()
    {
        let mut cmd = docker_command(docker_bin, docker_host);
        cmd.args(["ps", "--format", "{{.ID}}\t{{.Ports}}"]);
        if let Ok((true, stdout, _)) = run_cmd_with_timeout(cmd, None).await {
            let needle = format!(":{port}->");
            for line in stdout.lines() {
                if line.contains(&needle)
                    && let Some(id) = line
                        .split('\t')
                        .next()
                        .filter(|s| !s.is_empty() && !s.starts_with('-'))
                {
                    return inspect_container(docker_bin, docker_host, id).await;
                }
            }
        }
    }

    Err(first_err.unwrap_or_else(|| {
        "Could not determine target Docker container; please specify Container Name or ID"
            .to_owned()
    }))
}

fn should_attempt_docker(docker_cfg: &StoredDockerConfig, base_url: &str) -> bool {
    docker_cfg.docker_host.is_some()
        || docker_cfg.container_name.is_some()
        || docker_cfg.compose_file.is_some()
        || is_local_computer_url(base_url)
}

/// Read-only inspection of the cloud computer's Docker container configuration.
pub async fn inspect_docker_resources(
    docker_cfg: Option<&StoredDockerConfig>,
    runtime_container_id: Option<&str>,
    base_url: &str,
) -> DockerResourcesRuntimeView {
    let cfg = docker_cfg.cloned().unwrap_or_default().normalized();
    let configured =
        cfg.docker_host.is_some() || cfg.container_name.is_some() || cfg.compose_file.is_some();
    if !should_attempt_docker(&cfg, base_url) {
        return DockerResourcesRuntimeView {
            configured: false,
            available: false,
            ..Default::default()
        };
    }
    if let Err(err) = validate_docker_config(&cfg) {
        return DockerResourcesRuntimeView {
            configured,
            available: false,
            docker_host: cfg.docker_host,
            container_name: cfg.container_name,
            compose_file: cfg.compose_file,
            compose_service: cfg.compose_service,
            error: Some(err),
            ..Default::default()
        };
    }

    let Some(docker_bin) = find_docker_binary() else {
        return DockerResourcesRuntimeView {
            configured,
            available: false,
            docker_host: cfg.docker_host,
            container_name: cfg.container_name,
            compose_file: cfg.compose_file,
            compose_service: cfg.compose_service,
            error: if configured {
                Some("Docker CLI not found on server host PATH".to_owned())
            } else {
                None
            },
            ..Default::default()
        };
    };

    match find_and_inspect_container(
        &docker_bin,
        cfg.docker_host.as_deref(),
        &cfg,
        runtime_container_id,
        base_url,
    )
    .await
    {
        Ok(info) => DockerResourcesRuntimeView {
            configured: true,
            available: true,
            applied: false,
            compose_updated: false,
            docker_host: cfg.docker_host,
            container_id: Some(info.id),
            container_name: Some(info.name),
            compose_file: cfg.compose_file.or(info.compose_file),
            compose_service: cfg.compose_service.or(info.compose_service),
            memory_bytes: info.memory_bytes,
            memory_swap_bytes: info.memory_swap_bytes,
            cpu_cores: info.cpu_cores,
            error: None,
        },
        Err(err) => DockerResourcesRuntimeView {
            configured,
            available: false,
            docker_host: cfg.docker_host,
            container_name: cfg.container_name,
            compose_file: cfg.compose_file,
            compose_service: cfg.compose_service,
            error: if configured { Some(err) } else { None },
            ..Default::default()
        },
    }
}

/// Apply CPU & memory limits live to the target Docker container via `docker update`,
/// sync the Compose YAML file (when discovered or configured), and re-inspect the container.
pub async fn apply_docker_resource_limits(
    docker_cfg: Option<&StoredDockerConfig>,
    runtime_container_id: Option<&str>,
    base_url: &str,
    cpu_limit_cores: Option<f64>,
    memory_limit_bytes: Option<u64>,
) -> DockerResourcesRuntimeView {
    let cfg = docker_cfg.cloned().unwrap_or_default().normalized();
    let configured =
        cfg.docker_host.is_some() || cfg.container_name.is_some() || cfg.compose_file.is_some();
    if !should_attempt_docker(&cfg, base_url) {
        return DockerResourcesRuntimeView {
            configured: false,
            available: false,
            ..Default::default()
        };
    }
    if let Err(err) = validate_docker_config(&cfg) {
        return DockerResourcesRuntimeView {
            configured,
            available: false,
            docker_host: cfg.docker_host,
            container_name: cfg.container_name,
            compose_file: cfg.compose_file,
            compose_service: cfg.compose_service,
            error: Some(err),
            ..Default::default()
        };
    }

    let Some(docker_bin) = find_docker_binary() else {
        return DockerResourcesRuntimeView {
            configured,
            available: false,
            docker_host: cfg.docker_host,
            container_name: cfg.container_name,
            compose_file: cfg.compose_file,
            compose_service: cfg.compose_service,
            error: if configured {
                Some("Docker CLI not found on server host PATH".to_owned())
            } else {
                None
            },
            ..Default::default()
        };
    };

    let before = match find_and_inspect_container(
        &docker_bin,
        cfg.docker_host.as_deref(),
        &cfg,
        runtime_container_id,
        base_url,
    )
    .await
    {
        Ok(info) => info,
        Err(err) => {
            return DockerResourcesRuntimeView {
                configured,
                available: false,
                docker_host: cfg.docker_host,
                container_name: cfg.container_name,
                compose_file: cfg.compose_file,
                compose_service: cfg.compose_service,
                error: if configured { Some(err) } else { None },
                ..Default::default()
            };
        }
    };

    let effective_compose_file = cfg
        .compose_file
        .clone()
        .or_else(|| before.compose_file.clone());
    let effective_compose_service = cfg
        .compose_service
        .clone()
        .or_else(|| before.compose_service.clone())
        .unwrap_or_else(|| "computer".to_owned());

    // 1. Live-update the running container via `docker update`.
    //    NOTE: When `memory_limit_bytes` is `None`, we intentionally preserve the existing finite
    //    Docker memory limit rather than unsetting it to unbounded `"max"`, because `botseat-box-init`
    //    requires a finite root `memory.max` on container restart.
    let mut update_args: Vec<String> = vec!["update".to_owned()];
    if let Some(mem) = memory_limit_bytes {
        let mem_s = mem.to_string();
        update_args.push("--memory".to_owned());
        update_args.push(mem_s.clone());
        update_args.push("--memory-swap".to_owned());
        update_args.push(mem_s);
    }
    append_cpu_update_args(&mut update_args, before.has_nano_cpus, cpu_limit_cores);
    update_args.push("--".to_owned());
    update_args.push(before.id.clone());

    let mut update_cmd = docker_command(&docker_bin, cfg.docker_host.as_deref());
    update_cmd.args(&update_args);
    let update_res = run_cmd_with_timeout(update_cmd, None).await;
    let update_err = match update_res {
        Ok((true, _, _)) => None,
        Ok((false, _, stderr))
            if memory_limit_bytes.is_some() && stderr.to_ascii_lowercase().contains("swap") =>
        {
            // Fallback for kernels without cgroup swap accounting enabled: retry with `--memory` only.
            let mut retry_args = vec!["update".to_owned()];
            if let Some(mem) = memory_limit_bytes {
                retry_args.push("--memory".to_owned());
                retry_args.push(mem.to_string());
            }
            append_cpu_update_args(&mut retry_args, before.has_nano_cpus, cpu_limit_cores);
            retry_args.push("--".to_owned());
            retry_args.push(before.id.clone());
            let mut retry_cmd = docker_command(&docker_bin, cfg.docker_host.as_deref());
            retry_cmd.args(&retry_args);
            match run_cmd_with_timeout(retry_cmd, None).await {
                Ok((true, _, _)) => None,
                Ok((false, _, err2)) => Some(err2),
                Err(e) => Some(e),
            }
        }
        Ok((false, _, stderr)) => Some(if stderr.is_empty() {
            "docker update failed".to_owned()
        } else {
            stderr
        }),
        Err(e) => Some(e),
    };

    if let Some(err) = update_err {
        return DockerResourcesRuntimeView {
            configured: true,
            available: true,
            applied: false,
            compose_updated: false,
            docker_host: cfg.docker_host,
            container_id: Some(before.id),
            container_name: Some(before.name),
            compose_file: effective_compose_file,
            compose_service: Some(effective_compose_service),
            memory_bytes: before.memory_bytes,
            memory_swap_bytes: before.memory_swap_bytes,
            cpu_cores: before.cpu_cores,
            error: Some(err),
        };
    }

    // 2. Persist updated limits to Docker Compose YAML (best-effort; reports warning if write fails).
    let mut compose_updated = false;
    let mut compose_error: Option<String> = None;
    if let Some(compose_path) = effective_compose_file.as_deref() {
        match persist_compose_file_limits(
            cfg.docker_host.as_deref(),
            compose_path,
            &effective_compose_service,
            memory_limit_bytes,
            cpu_limit_cores,
        )
        .await
        {
            Ok(()) => compose_updated = true,
            Err(err) => compose_error = Some(err),
        }
    }

    // 3. Re-inspect container to return verified live Docker limits.
    let after = inspect_container(&docker_bin, cfg.docker_host.as_deref(), &before.id)
        .await
        .unwrap_or(before);

    let reported_cpu = if cpu_limit_cores.is_none() {
        None
    } else {
        after.cpu_cores.or(cpu_limit_cores)
    };

    DockerResourcesRuntimeView {
        configured: true,
        available: true,
        applied: true,
        compose_updated,
        docker_host: cfg.docker_host,
        container_id: Some(after.id),
        container_name: Some(after.name),
        compose_file: effective_compose_file,
        compose_service: Some(effective_compose_service),
        memory_bytes: after.memory_bytes,
        memory_swap_bytes: after.memory_swap_bytes,
        cpu_cores: reported_cpu,
        error: compose_error,
    }
}

fn append_cpu_update_args(
    args: &mut Vec<String>,
    has_nano_cpus: bool,
    cpu_limit_cores: Option<f64>,
) {
    match cpu_limit_cores {
        Some(cores) if cores.is_finite() && cores > 0.0 => {
            if has_nano_cpus {
                // Containers created with `cpus:` / `NanoCpus` reject `--cpu-period`/`--cpu-quota`
                // updates in Docker Engine, so update them via `--cpus`.
                args.push("--cpus".to_owned());
                args.push(format_cpu_decimal(cores));
            } else {
                // Prefer `--cpu-period` + `--cpu-quota` when `NanoCpus == 0` so toggling between
                // finite quotas and unlimited (`--cpu-quota -1`) keeps `HostConfig` unambiguous.
                let period_us: u64 = 100_000;
                let quota_us = ((cores * period_us as f64).round() as u64).max(1_000);
                args.push("--cpu-period".to_owned());
                args.push(period_us.to_string());
                args.push("--cpu-quota".to_owned());
                args.push(quota_us.to_string());
            }
        }
        _ => {
            // `--cpus 0` is a no-op in Docker CLI; `--cpu-quota -1` reliably resets cgroup v2
            // `cpu.max` back to `max 100000` (unlimited) on Docker Engine.
            args.push("--cpu-quota".to_owned());
            args.push("-1".to_owned());
        }
    }
}

fn format_cpu_decimal(cores: f64) -> String {
    let rounded = (cores * 100.0).round() / 100.0;
    if (rounded.fract()).abs() < 1e-9 {
        format!("{}", rounded as u64)
    } else {
        let s = format!("{rounded:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

#[allow(clippy::manual_is_multiple_of)]
fn format_bytes_compose(bytes: u64) -> String {
    if bytes % GIB == 0 {
        format!("{}g", bytes / GIB)
    } else {
        format!("{}m", (bytes / MIB).max(512))
    }
}

async fn persist_compose_file_limits(
    docker_host: Option<&str>,
    compose_path: &str,
    service_name: &str,
    memory_limit_bytes: Option<u64>,
    cpu_limit_cores: Option<f64>,
) -> Result<(), String> {
    match docker_host {
        None => persist_local_compose_file(
            Path::new(compose_path),
            service_name,
            memory_limit_bytes,
            cpu_limit_cores,
        ),
        Some(h) if h.starts_with("unix://") => persist_local_compose_file(
            Path::new(compose_path),
            service_name,
            memory_limit_bytes,
            cpu_limit_cores,
        ),
        Some(h) if h.starts_with("ssh://") => {
            let target = parse_ssh_target(h)?;
            persist_ssh_compose_file(
                &target,
                compose_path,
                service_name,
                memory_limit_bytes,
                cpu_limit_cores,
            )
            .await
        }
        Some(_) => Err(
            "Compose file persistence is only supported for local or ssh:// Docker hosts; live container limits were updated via docker update."
                .to_owned(),
        ),
    }
}

fn persist_local_compose_file(
    compose_path: &Path,
    service_name: &str,
    memory_limit_bytes: Option<u64>,
    cpu_limit_cores: Option<f64>,
) -> Result<(), String> {
    let original = std::fs::read_to_string(compose_path).map_err(|e| {
        format!(
            "Failed reading compose file '{}': {e}",
            compose_path.display()
        )
    })?;
    let updated =
        update_compose_yaml_limits(&original, service_name, memory_limit_bytes, cpu_limit_cores)?;
    if updated == original {
        return Ok(());
    }
    let tmp = compose_path.with_extension(format!("botseat-{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, &updated)
        .map_err(|e| format!("Failed writing temp compose file '{}': {e}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, compose_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "Failed replacing compose file '{}': {e}",
            compose_path.display()
        ));
    }
    Ok(())
}

async fn persist_ssh_compose_file(
    target: &SshTarget,
    compose_path: &str,
    service_name: &str,
    memory_limit_bytes: Option<u64>,
    cpu_limit_cores: Option<f64>,
) -> Result<(), String> {
    if compose_path.is_empty() || compose_path.starts_with('-') {
        return Err("Invalid composeFile path".to_owned());
    }
    // 1. Read remote compose file verbatim over SSH (`cat -- <quoted>`), preserving whitespace.
    let quoted_path = shell_single_quote(compose_path);
    let mut read_cmd = Command::new("ssh");
    read_cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=5",
        "-o",
        "StrictHostKeyChecking=accept-new",
    ]);
    if let Some(port) = target.port {
        read_cmd.arg("-p").arg(port.to_string());
    }
    read_cmd
        .arg("--")
        .arg(&target.user_host)
        .arg(format!("cat -- {quoted_path}"));

    let (ok, original, stderr) = run_cmd_with_timeout_raw(read_cmd, None).await?;
    if !ok {
        return Err(format!(
            "Failed reading remote compose file '{compose_path}': {stderr}"
        ));
    }

    let updated =
        update_compose_yaml_limits(&original, service_name, memory_limit_bytes, cpu_limit_cores)?;
    if updated == original {
        return Ok(());
    }

    // 2. Write updated YAML back atomically via stdin -> temp file -> mv.
    let tmp_path = format!("{compose_path}.botseat-{}.tmp", uuid::Uuid::new_v4());
    let quoted_tmp = shell_single_quote(&tmp_path);
    let write_script = format!(
        "set -e; cat > {quoted_tmp}; chmod --reference={quoted_path} -- {quoted_tmp} 2>/dev/null || true; mv -f -- {quoted_tmp} {quoted_path}"
    );
    let mut write_cmd = Command::new("ssh");
    write_cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=5",
        "-o",
        "StrictHostKeyChecking=accept-new",
    ]);
    if let Some(port) = target.port {
        write_cmd.arg("-p").arg(port.to_string());
    }
    write_cmd.arg("--").arg(&target.user_host).arg(write_script);

    let (ok, _, stderr) = run_cmd_with_timeout(write_cmd, Some(updated.as_bytes())).await?;
    if !ok {
        return Err(format!(
            "Failed writing remote compose file '{compose_path}': {stderr}"
        ));
    }
    Ok(())
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn yaml_key_name(trimmed: &str) -> Option<&str> {
    let before_comment = trimmed.split('#').next().unwrap_or("").trim();
    let colon = before_comment.find(':')?;
    let after = before_comment[colon + 1..].trim();
    if !after.is_empty() {
        return None;
    }
    let raw_key = before_comment[..colon].trim();
    let unquoted = raw_key
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            raw_key
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(raw_key);
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted)
    }
}

/// Update `mem_limit`, `memswap_limit`, and `cpus` (and any existing `deploy.resources.limits`
/// keys) under `services.<service_name>` in a Docker Compose YAML file while preserving comments,
/// key order, and all sibling services.
pub fn update_compose_yaml_limits(
    yaml: &str,
    service_name: &str,
    memory_limit_bytes: Option<u64>,
    cpu_limit_cores: Option<f64>,
) -> Result<String, String> {
    let lines: Vec<String> = yaml.lines().map(str::to_owned).collect();
    let trailing_newline = yaml.ends_with('\n');

    // Locate top-level `services:` block and direct child `<service_name>:` block inside it.
    let mut in_services = false;
    let mut services_indent: usize = 0;
    let mut direct_service_indent: Option<usize> = None;
    let mut service_start: Option<usize> = None;
    let mut service_indent: usize = 0;
    let mut service_end: usize = lines.len();

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();

        if !in_services {
            if indent == 0 && yaml_key_name(trimmed) == Some("services") {
                in_services = true;
                services_indent = indent;
            }
            continue;
        }

        if indent <= services_indent {
            if service_start.is_some() {
                service_end = idx;
                break;
            }
            in_services = false;
            continue;
        }

        let expected_svc_indent = *direct_service_indent.get_or_insert(indent);

        if service_start.is_some() {
            if indent <= service_indent {
                service_end = idx;
                break;
            }
        } else if indent == expected_svc_indent && yaml_key_name(trimmed) == Some(service_name) {
            service_start = Some(idx);
            service_indent = indent;
        }
    }

    let start_idx = service_start.ok_or_else(|| {
        format!("Compose file does not contain service '{service_name}' under 'services:'")
    })?;

    // Determine the indentation used for properties inside this service block.
    let mut prop_indent = service_indent + 2;
    for line in &lines[start_idx + 1..service_end] {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent > service_indent {
            prop_indent = indent;
            break;
        }
    }
    let indent_str = " ".repeat(prop_indent);

    let mem_str = memory_limit_bytes.map(format_bytes_compose);
    let cpu_str = cpu_limit_cores
        .filter(|c| c.is_finite() && *c > 0.0)
        .map(format_cpu_decimal);

    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 3);
    out.extend_from_slice(&lines[..=start_idx]);

    let mut saw_mem = false;
    let mut saw_memswap = false;
    let mut saw_cpus = false;
    let mut insert_after_pos = out.len();

    // Also track `deploy -> resources -> limits` inside this service so existing Compose Spec
    // limits stay synchronized instead of conflicting with top-level `mem_limit`/`cpus`.
    let mut deploy_indent: Option<usize> = None;
    let mut resources_indent: Option<usize> = None;
    let mut limits_indent: Option<usize> = None;

    for line in &lines[start_idx + 1..service_end] {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start_matches(' ').len();

        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            if let Some(li) = limits_indent
                && indent <= li
            {
                limits_indent = None;
            }
            if let Some(ri) = resources_indent
                && indent <= ri
            {
                resources_indent = None;
                limits_indent = None;
            }
            if let Some(di) = deploy_indent
                && indent <= di
            {
                deploy_indent = None;
                resources_indent = None;
                limits_indent = None;
            }

            if indent == prop_indent && yaml_key_name(trimmed) == Some("deploy") {
                deploy_indent = Some(indent);
            } else if deploy_indent.is_some()
                && resources_indent.is_none()
                && yaml_key_name(trimmed) == Some("resources")
            {
                resources_indent = Some(indent);
            } else if resources_indent.is_some()
                && limits_indent.is_none()
                && yaml_key_name(trimmed) == Some("limits")
            {
                limits_indent = Some(indent);
            }
        }

        if let Some(li) = limits_indent
            && indent > li
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
        {
            let nested_indent = " ".repeat(indent);
            if trimmed.starts_with("memory:") {
                if let Some(ref m) = mem_str {
                    out.push(format!("{nested_indent}memory: {m}"));
                } else {
                    out.push(line.clone());
                }
                continue;
            }
            if trimmed.starts_with("cpus:") {
                if let Some(ref c) = cpu_str {
                    out.push(format!("{nested_indent}cpus: \"{c}\""));
                }
                continue;
            }
        }

        if indent == prop_indent && !trimmed.starts_with('#') {
            if trimmed.starts_with("mem_limit:") {
                saw_mem = true;
                if let Some(ref m) = mem_str {
                    out.push(format!("{indent_str}mem_limit: {m}"));
                } else {
                    out.push(line.clone());
                }
                insert_after_pos = out.len();
                continue;
            }
            if trimmed.starts_with("memswap_limit:") {
                saw_memswap = true;
                if let Some(ref m) = mem_str {
                    out.push(format!("{indent_str}memswap_limit: {m}"));
                } else {
                    out.push(line.clone());
                }
                insert_after_pos = out.len();
                continue;
            }
            if trimmed.starts_with("cpus:") {
                saw_cpus = true;
                if let Some(ref c) = cpu_str {
                    out.push(format!("{indent_str}cpus: {c}"));
                    insert_after_pos = out.len();
                }
                // When `cpu_str` is None (unlimited), omit the `cpus:` line completely.
                continue;
            }
        }
        out.push(line.clone());
    }

    // Insert any missing keys right after existing limit lines (or at the start of the service).
    let mut to_insert = Vec::new();
    if let Some(ref m) = mem_str {
        if !saw_mem {
            to_insert.push(format!("{indent_str}mem_limit: {m}"));
        }
        if !saw_memswap {
            to_insert.push(format!("{indent_str}memswap_limit: {m}"));
        }
    }
    if let Some(ref c) = cpu_str
        && !saw_cpus
    {
        to_insert.push(format!("{indent_str}cpus: {c}"));
    }
    if !to_insert.is_empty() {
        out.splice(insert_after_pos..insert_after_pos, to_insert);
    }

    out.extend_from_slice(&lines[service_end..]);

    let mut joined = out.join("\n");
    if trailing_newline || !joined.ends_with('\n') {
        joined.push('\n');
    }
    Ok(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_and_inserts_compose_mem_and_cpu_limits_preserving_siblings() {
        let sample = r#"services: # debug stack
  worker:
    image: botseat-worker:local
    depends_on:
      computer:
        condition: service_healthy
    mem_limit: 2g
  "computer": # sandbox container
    image: botseat-debug-computer:local
    mem_limit: 2g
    memswap_limit: 2g
    deploy:
      resources:
        limits:
          memory: 2g
          cpus: "2"
    ports:
      - "28790:8790"
    restart: unless-stopped
"#;
        let updated =
            update_compose_yaml_limits(sample, "computer", Some(6 * GIB), Some(3.5)).unwrap();
        assert!(updated.contains(
            "    depends_on:\n      computer:\n        condition: service_healthy\n    mem_limit: 2g"
        ));
        assert!(updated.contains("    mem_limit: 6g\n    memswap_limit: 6g\n    cpus: 3.5\n"));
        assert!(updated.contains("          memory: 6g\n          cpus: \"3.5\"\n"));

        // Clearing CPU removes `cpus:` in both top-level and deploy.resources.limits while preserving memory.
        let cleared_cpu = update_compose_yaml_limits(&updated, "computer", None, None).unwrap();
        assert!(!cleared_cpu.contains("cpus:"));
        assert!(cleared_cpu.contains("    mem_limit: 6g\n    memswap_limit: 6g\n"));
        assert!(cleared_cpu.contains("          memory: 6g\n"));
    }

    #[test]
    fn validates_docker_config_inputs() {
        let valid = StoredDockerConfig {
            docker_host: Some("ssh://user@docker-host.example".to_owned()),
            container_name: Some("botseat-computer-1".to_owned()),
            compose_file: Some("/srv/botseat/docker-compose.yml".to_owned()),
            compose_service: Some("computer".to_owned()),
        };
        assert!(validate_docker_config(&valid).is_ok());

        let valid_ipv6 = StoredDockerConfig {
            docker_host: Some("ssh://user@[::1]:2222".to_owned()),
            ..Default::default()
        };
        assert!(validate_docker_config(&valid_ipv6).is_ok());

        // Reject option injection via leading `-`
        for bad_host in [
            "http://docker-host.example:2375",
            "ssh://-Jattacker",
            "ssh://-lroot@docker-host.example",
            "ssh://user@docker-host.example:0",
        ] {
            let cfg = StoredDockerConfig {
                docker_host: Some(bad_host.to_owned()),
                ..Default::default()
            };
            assert!(
                validate_docker_config(&cfg).is_err(),
                "expected {bad_host} to fail"
            );
        }

        let bad_container = StoredDockerConfig {
            container_name: Some("--format=json".to_owned()),
            ..Default::default()
        };
        assert!(validate_docker_config(&bad_container).is_err());

        let bad_file = StoredDockerConfig {
            compose_file: Some("-rf".to_owned()),
            ..Default::default()
        };
        assert!(validate_docker_config(&bad_file).is_err());
    }
}

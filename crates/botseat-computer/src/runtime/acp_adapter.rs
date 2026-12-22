//! Controlled `AcpRuntimeAdapter` with strict environment scrubbing, isolated temporary
//! `HOME`/`XDG_*`/`TMPDIR`, worker `/api/internal/acp-model-proxy/*` short-lived turn token
//! routing, honest usage accounting (`known`/`unknown`/`not_applicable`), live streaming NDJSON
//! events with `CancellationToken`, and `SIGTERM -> SIGKILL` process-group teardown
//! (`FP-057`, 2026-12-22 security revision).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::{AccountingStatus, SpaceType};
use botseat_core::execution_env::{AcpAdmissionRequest, RuntimeEngineKind, validate_acp_admission};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::runtime::adapter::{AgentRuntimeAdapter, ComputerTurnEvent, ComputerTurnRequest};

/// Environment variable prefixes strictly scrubbed from every ACP child process (`§5.1`).
pub const SCRUBBED_ENV_PREFIXES: &[&str] = &[
    "OPENAI_",
    "ANTHROPIC_",
    "GOOGLE_",
    "GEMINI_",
    "OPENROUTER_",
    "GITHUB_",
    "GH_",
    "CODEX_",
    "PI_",
    "NPM_CONFIG_",
    "CLAUDE_",
    "CURSOR_",
    "AWS_",
    "AZURE_",
];

/// Exact environment variable names strictly scrubbed from every ACP child process (`§5.1`).
pub const SCRUBBED_ENV_EXACT: &[&str] = &[
    "DATABASE_URL",
    "BOTSEAT_CONTROL_TOKEN",
    "BOTSEAT_AGENT_DATA_ROOT",
    "BOTSEAT_HUB_INSTANCE_TOKEN",
    "BOTSEAT_AUTH_SECRET",
    "SSH_AUTH_SOCK",
    "XDG_CONFIG_DIRS",
    "XDG_DATA_DIRS",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpAdapterHealth {
    pub adapter_id: String,
    pub available: bool,
    pub binary_path: Option<String>,
    pub model_proxy_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpTurnOutput {
    pub events: Vec<ComputerTurnEvent>,
    pub pause_reason_code: Option<String>,
}

/// Build a thoroughly scrubbed environment map for an ACP subprocess (`§5.1`).
pub fn build_scrubbed_acp_env(
    inherited: &[(String, String)],
    isolated_root: &Path,
    req: &ComputerTurnRequest,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();

    for (k, v) in inherited {
        if SCRUBBED_ENV_EXACT.iter().any(|exact| k == exact) {
            continue;
        }
        if SCRUBBED_ENV_PREFIXES.iter().any(|pfx| k.starts_with(pfx)) {
            continue;
        }
        if matches!(
            k.as_str(),
            "PATH" | "LANG" | "LC_ALL" | "TZ" | "TERM" | "SSL_CERT_FILE" | "SSL_CERT_DIR"
        ) {
            env.insert(k.clone(), v.clone());
        }
    }

    let home = isolated_root.join("home");
    let xdg_cfg = isolated_root.join("xdg-config");
    let xdg_cache = isolated_root.join("xdg-cache");
    let xdg_data = isolated_root.join("xdg-data");
    let tmpdir = isolated_root.join("tmp");
    for d in [&home, &xdg_cfg, &xdg_cache, &xdg_data, &tmpdir] {
        let _ = std::fs::create_dir_all(d);
    }

    env.insert("HOME".into(), home.display().to_string());
    env.insert("XDG_CONFIG_HOME".into(), xdg_cfg.display().to_string());
    env.insert("XDG_CACHE_HOME".into(), xdg_cache.display().to_string());
    env.insert("XDG_DATA_HOME".into(), xdg_data.display().to_string());
    env.insert("TMPDIR".into(), tmpdir.display().to_string());

    let space_mode = req.space_type.unwrap_or(SpaceType::Personal);
    let canonical_invocation_id = req
        .invocation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("acp-{}", req.run_id));
    env.insert("BOTSEAT_ACP_RUN_ID".into(), req.run_id.clone());
    env.insert("BOTSEAT_ACP_BOT_ID".into(), req.bot_id.clone());
    env.insert("BOTSEAT_ACP_INVOCATION_ID".into(), canonical_invocation_id);
    if let Some(cid) = &req.computer_id {
        env.insert("BOTSEAT_ACP_COMPUTER_ID".into(), cid.clone());
    }
    if let Some(aid) = &req.adapter_id {
        env.insert("BOTSEAT_ACP_ADAPTER_ID".into(), aid.clone());
    }
    env.insert(
        "BOTSEAT_ACP_SPACE_MODE".into(),
        space_mode.as_str().to_owned(),
    );

    if let Some(proxy_url) = &req.acp_model_proxy_url {
        env.insert("BOTSEAT_ACP_MODEL_PROXY_URL".into(), proxy_url.clone());
        if space_mode == SpaceType::Enterprise {
            env.insert("BOTSEAT_HUB_GATEWAY_URL".into(), proxy_url.clone());
        }
    }
    if let Some(turn_tok) = &req.acp_turn_token {
        env.insert("BOTSEAT_ACP_ROUTE_HANDLE".into(), turn_tok.clone());
    }
    if space_mode == SpaceType::Enterprise {
        env.insert("BOTSEAT_ACP_MODEL_SOURCE".into(), "hub_managed".into());
        env.insert("BOTSEAT_ACP_DISABLE_PERSONAL_LOGIN".into(), "1".into());
    }

    env
}

pub struct AcpRuntimeAdapter {
    adapters: BTreeMap<String, PathBuf>,
    active_pids: Arc<Mutex<BTreeMap<String, u32>>>,
    isolated_base: PathBuf,
}

impl AcpRuntimeAdapter {
    pub fn new(isolated_base: PathBuf) -> Self {
        Self {
            adapters: BTreeMap::new(),
            active_pids: Arc::new(Mutex::new(BTreeMap::new())),
            isolated_base,
        }
    }

    pub fn register_binary(&mut self, adapter_id: impl Into<String>, binary: PathBuf) {
        self.adapters.insert(adapter_id.into(), binary);
    }

    pub fn health(&self) -> Vec<AcpAdapterHealth> {
        self.adapters
            .iter()
            .map(|(id, bin)| AcpAdapterHealth {
                adapter_id: id.clone(),
                available: bin.is_file(),
                binary_path: Some(bin.display().to_string()),
                model_proxy_mode: "worker_short_lived_token".to_owned(),
            })
            .collect()
    }

    /// Terminate an active ACP child process group with graceful `SIGTERM` -> `SIGKILL` escalation.
    pub async fn terminate_run_pgroup(&self, run_id: &str) -> bool {
        let pid = self.active_pids.lock().await.remove(run_id);
        let Some(pid) = pid else {
            return false;
        };
        terminate_pgroup_pid(pid).await;
        true
    }

    /// Launch an ACP turn and return a live `mpsc::Receiver<ComputerTurnEvent>` for true
    /// streaming NDJSON delivery, wired to `cancel: CancellationToken` for immediate
    /// process-group teardown (`SIGTERM -> SIGKILL`).
    pub async fn execute_turn_stream(
        &self,
        req: ComputerTurnRequest,
        cancel: CancellationToken,
    ) -> Result<mpsc::Receiver<ComputerTurnEvent>, CoreError> {
        let space_type = req.space_type.unwrap_or(SpaceType::Personal);
        let adapter_id = req.adapter_id.clone().unwrap_or_default();
        let admission = AcpAdmissionRequest {
            space_type,
            adapter_id: adapter_id.clone(),
            adapter_version: req
                .adapter_version
                .clone()
                .unwrap_or_else(|| "1.0.0".to_owned()),
            model_source_mode: req
                .model_source_mode
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
            requires_personal_login: req.requires_personal_login,
        };
        validate_acp_admission(&admission, req.enterprise_policy.as_ref())?;

        let bin = self
            .adapters
            .get(&adapter_id)
            .ok_or_else(|| {
                CoreError::not_found(
                    "acp_adapter_not_found",
                    format!("ACP adapter '{adapter_id}' is not registered on this computer"),
                )
            })?
            .clone();

        let isolated_dir = self.isolated_base.join(format!("acp-run-{}", req.run_id));
        let inherited: Vec<(String, String)> = std::env::vars().collect();
        let scrubbed_env = build_scrubbed_acp_env(&inherited, &isolated_dir, &req);

        let mut cmd = Command::new(&bin);
        cmd.env_clear()
            .envs(&scrubbed_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &req.cwd {
            cmd.current_dir(cwd);
        }

        // Launch ACP child in its own detached process group so cancellation kills all descendants.
        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|e| {
            CoreError::unavailable(
                "acp_spawn_failed",
                format!("Failed to spawn ACP adapter '{adapter_id}': {e}"),
            )
        })?;

        let pid_opt = child.id();
        if let Some(pid) = pid_opt {
            self.active_pids
                .lock()
                .await
                .insert(req.run_id.clone(), pid);
        }

        if let Some(mut stdin) = child.stdin.take() {
            let input_line = serde_json::to_string(&json!({
                "runId": req.run_id,
                "botId": req.bot_id,
                "prompt": req.prompt,
            }))
            .unwrap_or_default();
            let _ = stdin.write_all(input_line.as_bytes()).await;
            let _ = stdin.write_all(b"\n").await;
            let _ = stdin.shutdown().await;
        }

        let (tx, rx) = mpsc::channel::<ComputerTurnEvent>(64);
        let active_pids = Arc::clone(&self.active_pids);
        tokio::spawn(async move {
            let mut saw_usage = false;
            let mut pending_side_effects: Vec<Value> = Vec::new();
            let mut hard_budget_hit = false;
            let mut cancelled = false;

            if let Some(stdout) = child.stdout.take() {
                let mut lines = BufReader::new(stdout).lines();
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            cancelled = true;
                            if let Some(pid) = pid_opt {
                                terminate_pgroup_pid(pid).await;
                            } else {
                                let _ = child.kill().await;
                            }
                            break;
                        }
                        line_res = lines.next_line() => {
                            match line_res {
                                Ok(Some(line)) => {
                                    let trimmed = line.trim();
                                    if trimmed.is_empty() {
                                        continue;
                                    }
                                    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                                        let ev_type = parsed
                                            .get("type")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("agent_message")
                                            .to_owned();
                                        if ev_type == "usage.reported" {
                                            saw_usage = true;
                                        } else if ev_type == "side_effect.recorded"
                                            && parsed.get("classification").and_then(|v| v.as_str())
                                                == Some("external_side_effect")
                                            && parsed.get("state").and_then(|v| v.as_str()) != Some("confirmed")
                                        {
                                            pending_side_effects.push(parsed.clone());
                                        } else if ev_type == "budget.exceeded" {
                                            hard_budget_hit = true;
                                        }
                                        if tx.send(ComputerTurnEvent {
                                            event_type: ev_type,
                                            payload: parsed,
                                        }).await.is_err() {
                                            // Downstream HTTP stream closed -> terminate child cleanly.
                                            cancelled = true;
                                            if let Some(pid) = pid_opt {
                                                terminate_pgroup_pid(pid).await;
                                            }
                                            break;
                                        }
                                    }
                                }
                                Ok(None) | Err(_) => break,
                            }
                        }
                    }
                }
            }

            let status_code = child.wait().await.ok().and_then(|s| s.code());
            active_pids.lock().await.remove(&req.run_id);
            let _ = std::fs::remove_dir_all(&isolated_dir);

            // Honest accounting: if adapter emitted no usage report, emit `unknown` (NEVER fake 0)
            // using the canonical per-turn `invocationId` so proxy + projector remain idempotent (`P1-4`).
            if !saw_usage {
                let fallback_invocation_id = req
                    .invocation_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("acp-{}", req.run_id));
                let _ = tx
                    .send(ComputerTurnEvent {
                        event_type: "usage.reported".to_owned(),
                        payload: json!({
                            "invocationId": fallback_invocation_id,
                            "runId": req.run_id,
                            "botId": req.bot_id,
                            "ownershipEpoch": req.ownership_epoch.max(1),
                            "runtimeEngine": "acp",
                            "adapterId": adapter_id,
                            "usageStatus": AccountingStatus::Unknown.as_str(),
                            "reportedAt": Utc::now(),
                        }),
                    })
                    .await;
            }

            let exited_ok = !cancelled && status_code == Some(0);
            let (pause_reason_code, side_effect_state) = if hard_budget_hit {
                (Some("paused_budget"), "none")
            } else if cancelled {
                if !pending_side_effects.is_empty() {
                    (Some("paused_needs_verification"), "pending_verify")
                } else {
                    (Some("cancelled"), "none")
                }
            } else if !exited_ok && !pending_side_effects.is_empty() {
                (Some("paused_needs_verification"), "pending_verify")
            } else if !pending_side_effects.is_empty() {
                (None, "confirmed")
            } else {
                (None, "none")
            };

            let _ = tx
                .send(ComputerTurnEvent {
                    event_type: "turn.completed".to_owned(),
                    payload: json!({
                        "runId": req.run_id,
                        "exitCode": status_code,
                        "cancelled": cancelled,
                        "pauseReasonCode": pause_reason_code,
                        "externalSideEffectState": side_effect_state,
                        "pendingSideEffects": pending_side_effects,
                    }),
                })
                .await;
        });

        Ok(rx)
    }
}

async fn terminate_pgroup_pid(pid: u32) {
    #[cfg(unix)]
    {
        let pgid = -(pid as libc::pid_t);
        unsafe {
            libc::kill(pgid, libc::SIGTERM);
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        unsafe {
            libc::kill(pgid, libc::SIGKILL);
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

#[async_trait]
impl AgentRuntimeAdapter for AcpRuntimeAdapter {
    fn engine_kind(&self) -> RuntimeEngineKind {
        RuntimeEngineKind::Acp
    }

    async fn execute_turn(
        &self,
        req: &ComputerTurnRequest,
    ) -> Result<Vec<ComputerTurnEvent>, CoreError> {
        let mut rx = self
            .execute_turn_stream(req.clone(), CancellationToken::new())
            .await?;
        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev);
        }
        Ok(events)
    }

    async fn cancel_turn(&self, run_id: &str) -> bool {
        self.terminate_run_pgroup(run_id).await
    }
}

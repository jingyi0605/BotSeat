//! Local Docker `botseat-computer` (`:8790`) sandbox driver (`BOTSEAT_SANDBOX_PROVIDER=docker`).
//!
//! Strictly sends ONLY sandbox primitives (`Authorization: Bearer <control_token>`,
//! `X-BotSeat-Control-Epoch`) — NEVER forwards any LLM API keys or OAuth tokens!

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::sandbox::{
    DEFAULT_AWAIT_SHELL_BLOCK_MS, SandboxAwaitShellRequest, SandboxAwaitShellResponse,
    SandboxExecRequest, SandboxExecResponse, SandboxFsOp, SandboxFsResult, SandboxShellCompletion,
    WorkspaceCheckpoint,
};
use botseat_core::space_env::SandboxProviderKind;
use serde_json::{Value, json};

use crate::sandbox::{AgentHomeStore, SandboxExecutionDriver, SandboxInstanceHandle};

#[derive(Debug, Clone)]
pub struct DockerComputerConfig {
    pub base_url: String,
    pub control_token: String,
    pub control_epoch: Option<u64>,
}

pub struct DockerComputerDriver {
    config: DockerComputerConfig,
    http: reqwest::Client,
}

impl DockerComputerDriver {
    pub fn new(config: DockerComputerConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, http }
    }

    fn apply_headers(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if !self.config.control_token.is_empty() {
            req = req.bearer_auth(&self.config.control_token);
        }
        if let Some(ep) = self.config.control_epoch {
            req = req.header("X-BotSeat-Control-Epoch", ep.to_string());
        }
        req
    }
}

#[async_trait]
impl SandboxExecutionDriver for DockerComputerDriver {
    fn provider_kind(&self) -> SandboxProviderKind {
        SandboxProviderKind::Docker
    }

    async fn health_status(&self) -> String {
        let url = format!("{}/health/live", self.config.base_url.trim_end_matches('/'));
        match self.http.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => "ready".to_owned(),
            _ => "unavailable".to_owned(),
        }
    }

    async fn provision(
        &self,
        bot_id: &str,
        workspace_revision: u64,
    ) -> Result<SandboxInstanceHandle, CoreError> {
        let url = format!(
            "{}/v1/workspaces/{bot_id}",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_headers(self.http.put(&url))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_computer_unreachable", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "docker_computer_provision_failed",
                format!(
                    "PUT /v1/workspaces/{bot_id} returned HTTP {}",
                    resp.status()
                ),
            ));
        }
        Ok(SandboxInstanceHandle {
            provider_kind: SandboxProviderKind::Docker,
            provider_ref: format!("docker:{bot_id}"),
            bot_id: bot_id.to_owned(),
            endpoint_url: Some(self.config.base_url.clone()),
            workspace_revision,
        })
    }

    async fn wake(&self, _handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        Ok(())
    }

    async fn execute_command(
        &self,
        _handle: &SandboxInstanceHandle,
        req: &SandboxExecRequest,
    ) -> Result<SandboxExecResponse, CoreError> {
        let url = format!(
            "{}/v1/sandbox/exec",
            self.config.base_url.trim_end_matches('/')
        );
        let req_timeout =
            Duration::from_millis(req.timeout_ms.unwrap_or(10_000).saturating_add(30_000));
        let resp = self
            .apply_headers(self.http.post(&url).timeout(req_timeout).json(req))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_exec_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "docker_exec_failed",
                format!("POST /v1/sandbox/exec returned HTTP {}", resp.status()),
            ));
        }
        resp.json::<SandboxExecResponse>()
            .await
            .map_err(|e| CoreError::unavailable("docker_exec_decode", e.to_string()))
    }

    async fn await_shell(
        &self,
        _handle: &SandboxInstanceHandle,
        req: &SandboxAwaitShellRequest,
    ) -> Result<SandboxAwaitShellResponse, CoreError> {
        let url = format!(
            "{}/v1/sandbox/await-shell",
            self.config.base_url.trim_end_matches('/')
        );
        let block_ms = req.block_until_ms.unwrap_or(DEFAULT_AWAIT_SHELL_BLOCK_MS);
        let req_timeout = Duration::from_millis(block_ms.saturating_add(30_000));
        let resp = self
            .apply_headers(self.http.post(&url).timeout(req_timeout).json(req))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_await_shell_failed", e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| {
                    format!("POST /v1/sandbox/await-shell returned HTTP {status}: {body}")
                });
            return Err(match status.as_u16() {
                400 => CoreError::validation("invalid_await_shell_request", msg),
                404 => CoreError::not_found("shell_not_found", msg),
                _ => CoreError::unavailable("docker_await_shell_failed", msg),
            });
        }
        resp.json::<SandboxAwaitShellResponse>()
            .await
            .map_err(|e| CoreError::unavailable("docker_await_shell_decode", e.to_string()))
    }

    async fn poll_shell_completions(
        &self,
        handle: &SandboxInstanceHandle,
    ) -> Result<Vec<SandboxShellCompletion>, CoreError> {
        let url = format!(
            "{}/v1/sandbox/shell-completions?botId={}",
            self.config.base_url.trim_end_matches('/'),
            handle.bot_id
        );
        let resp = self
            .apply_headers(self.http.get(&url))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable("docker_shell_completions_failed", e.to_string())
            })?;
        if resp.status().as_u16() == 404 {
            return Ok(Vec::new());
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "docker_shell_completions_failed",
                format!(
                    "GET /v1/sandbox/shell-completions returned HTTP {}",
                    resp.status()
                ),
            ));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable("docker_shell_completions_decode", e.to_string())
        })?;
        let list = body
            .get("completions")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(list)
            .map_err(|e| CoreError::unavailable("docker_shell_completions_decode", e.to_string()))
    }

    async fn ack_shell_completions(
        &self,
        _handle: &SandboxInstanceHandle,
        shell_ids: &[String],
    ) -> Result<(), CoreError> {
        if shell_ids.is_empty() {
            return Ok(());
        }
        let url = format!(
            "{}/v1/sandbox/shell-completions/ack",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_headers(self.http.post(&url).json(&json!({ "shellIds": shell_ids })))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable("docker_shell_completions_ack_failed", e.to_string())
            })?;
        if resp.status().is_success() || resp.status().as_u16() == 404 {
            Ok(())
        } else {
            Err(CoreError::unavailable(
                "docker_shell_completions_ack_failed",
                format!(
                    "POST /v1/sandbox/shell-completions/ack returned HTTP {}",
                    resp.status()
                ),
            ))
        }
    }

    async fn stop_background_shells(
        &self,
        handle: &SandboxInstanceHandle,
        run_ids: &[String],
    ) -> Result<usize, CoreError> {
        let base = self.config.base_url.trim_end_matches('/');
        let req = if run_ids.is_empty() {
            self.http.post(format!(
                "{base}/v1/bots/{}/background-shells/stop",
                handle.bot_id
            ))
        } else {
            self.http
                .post(format!(
                    "{base}/v1/bots/{}/background-shells/stop-runs",
                    handle.bot_id
                ))
                .json(&json!({ "runIds": run_ids }))
        };
        let resp = self
            .apply_headers(req)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_stop_shells_failed", e.to_string()))?;
        if resp.status().as_u16() == 404 {
            return Ok(0);
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "docker_stop_shells_failed",
                format!("background-shells stop returned HTTP {}", resp.status()),
            ));
        }
        let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        Ok(body.get("stopped").and_then(Value::as_u64).unwrap_or(0) as usize)
    }

    async fn fs_op(
        &self,
        _handle: &SandboxInstanceHandle,
        op: &SandboxFsOp,
    ) -> Result<SandboxFsResult, CoreError> {
        let url = format!(
            "{}/v1/sandbox/fs",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_headers(self.http.post(&url).json(op))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_fs_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "docker_fs_failed",
                format!("POST /v1/sandbox/fs returned HTTP {}", resp.status()),
            ));
        }
        resp.json::<SandboxFsResult>()
            .await
            .map_err(|e| CoreError::unavailable("docker_fs_decode", e.to_string()))
    }

    async fn read_file_bytes(
        &self,
        handle: &SandboxInstanceHandle,
        path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, CoreError> {
        let url = format!(
            "{}/v1/sandbox/file",
            self.config.base_url.trim_end_matches('/')
        );
        let max_bytes_str = max_bytes.to_string();
        let resp = self
            .apply_headers(
                self.http
                    .get(&url)
                    .query(&[("path", path), ("maxBytes", max_bytes_str.as_str())]),
            )
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_file_read_failed", e.to_string()))?;
        let status = resp.status();
        if status.is_success() {
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| CoreError::unavailable("docker_file_read_decode", e.to_string()))?;
            if bytes.len() as u64 > max_bytes {
                return Err(CoreError::validation(
                    "file_too_large",
                    format!(
                        "File '{path}' ({} bytes) exceeds the {max_bytes} byte limit",
                        bytes.len()
                    ),
                ));
            }
            return Ok(bytes.to_vec());
        }
        let body_text = resp.text().await.unwrap_or_default();
        // Legacy `botseat-computer` container without `/v1/sandbox/file` returns an empty 404.
        if status.as_u16() == 404 && !body_text.contains("\"error\"") {
            return super::read_binary_via_shell_fallback(self, handle, path, max_bytes).await;
        }
        let err_msg = serde_json::from_str::<Value>(&body_text)
            .ok()
            .and_then(|v| {
                v.get("message")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        v.get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                    })
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                if body_text.trim().is_empty() {
                    format!("GET /v1/sandbox/file returned HTTP {status}")
                } else {
                    body_text
                }
            });
        match status.as_u16() {
            404 => Err(CoreError::not_found("file_not_found", err_msg)),
            413 => Err(CoreError::validation("file_too_large", err_msg)),
            400 => Err(CoreError::validation("invalid_sandbox_file", err_msg)),
            _ => Err(CoreError::unavailable("docker_file_read_failed", err_msg)),
        }
    }

    async fn write_file_bytes(
        &self,
        handle: &SandboxInstanceHandle,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), CoreError> {
        let url = format!(
            "{}/v1/sandbox/file",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_headers(
                self.http
                    .put(&url)
                    .query(&[("path", path)])
                    .header("content-type", "application/octet-stream")
                    .body(bytes.to_vec()),
            )
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_file_write_failed", e.to_string()))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body_text = resp.text().await.unwrap_or_default();
        if status.as_u16() == 404 && !body_text.contains("\"error\"") {
            if let Ok(text) = std::str::from_utf8(bytes) {
                let res = self
                    .fs_op(
                        handle,
                        &SandboxFsOp::WriteFile {
                            path: path.to_owned(),
                            content: text.to_owned(),
                        },
                    )
                    .await?;
                if res.ok {
                    return Ok(());
                }
                return Err(CoreError::unavailable(
                    "docker_file_write_failed",
                    res.error
                        .unwrap_or_else(|| format!("Failed writing '{path}'")),
                ));
            }
            return super::write_binary_via_shell_fallback(self, handle, path, bytes).await;
        }
        let err_msg = serde_json::from_str::<Value>(&body_text)
            .ok()
            .and_then(|v| {
                v.get("message")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        v.get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                    })
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                if body_text.trim().is_empty() {
                    format!("PUT /v1/sandbox/file returned HTTP {status}")
                } else {
                    body_text
                }
            });
        match status.as_u16() {
            413 => Err(CoreError::validation("file_too_large", err_msg)),
            400 => Err(CoreError::validation("invalid_sandbox_file", err_msg)),
            _ => Err(CoreError::unavailable("docker_file_write_failed", err_msg)),
        }
    }

    /// Forward `browser_*` tools directly to `:8790` `POST /v1/browser/call` (`P0-2`).
    async fn browser_call(
        &self,
        handle: &SandboxInstanceHandle,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, CoreError> {
        let url = format!(
            "{}/v1/browser/call",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_headers(self.http.post(&url).json(&json!({
                "botId": handle.bot_id,
                "tool": tool_name,
                "args": args,
            })))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_browser_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            return Err(CoreError::unavailable(
                "docker_browser_failed",
                format!("POST /v1/browser/call returned HTTP {status}: {err_body}"),
            ));
        }
        resp.json::<Value>()
            .await
            .map_err(|e| CoreError::unavailable("docker_browser_decode", e.to_string()))
    }

    async fn screen_screenshot(
        &self,
        handle: &SandboxInstanceHandle,
    ) -> Result<Vec<u8>, CoreError> {
        let url = format!(
            "{}/v1/screens/{}/frame",
            self.config.base_url.trim_end_matches('/'),
            handle.bot_id
        );
        let resp = self
            .apply_headers(self.http.get(&url))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_screen_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            return Err(CoreError::unavailable(
                "docker_screen_failed",
                format!(
                    "GET /v1/screens/{}/frame returned HTTP {status}: {err_body}",
                    handle.bot_id
                ),
            ));
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| CoreError::unavailable("docker_screen_decode", e.to_string()))
    }

    async fn screen_actions(
        &self,
        handle: &SandboxInstanceHandle,
        payload: &Value,
    ) -> Result<Value, CoreError> {
        let url = format!(
            "{}/v1/screens/{}/actions",
            self.config.base_url.trim_end_matches('/'),
            handle.bot_id
        );
        let resp = self
            .apply_headers(self.http.post(&url).json(payload))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_screen_action_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            return Err(CoreError::unavailable(
                "docker_screen_action_failed",
                format!(
                    "POST /v1/screens/{}/actions returned HTTP {status}: {err_body}",
                    handle.bot_id
                ),
            ));
        }
        resp.json::<Value>()
            .await
            .map_err(|e| CoreError::unavailable("docker_screen_action_decode", e.to_string()))
    }

    /// Pull a filtered `.tar.gz` archive from remote `:8790` `GET /v1/workspace/archive/{bot_id}`
    /// and persist it into `AgentHomeStore` (`P0-4`).
    async fn export_workspace(
        &self,
        handle: &SandboxInstanceHandle,
        _local_workspace_dir: &Path,
        home_store: &AgentHomeStore,
    ) -> Result<WorkspaceCheckpoint, CoreError> {
        let url = format!(
            "{}/v1/workspace/archive/{}",
            self.config.base_url.trim_end_matches('/'),
            handle.bot_id
        );
        let resp = self
            .apply_headers(self.http.get(&url))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_archive_export_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "docker_archive_export_failed",
                format!(
                    "GET /v1/workspace/archive/{} returned HTTP {}",
                    handle.bot_id,
                    resp.status()
                ),
            ));
        }
        let file_count = resp
            .headers()
            .get("x-botseat-archive-files")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let gz_bytes = resp
            .bytes()
            .await
            .map_err(|e| CoreError::unavailable("docker_archive_read_failed", e.to_string()))?;
        home_store.save_archive_bytes(&handle.bot_id, &gz_bytes, file_count)
    }

    /// Push the latest verified `.tar.gz` archive from `AgentHomeStore` into remote `:8790`
    /// `PUT /v1/workspace/archive/{bot_id}` (`P0-4`).
    async fn import_workspace(
        &self,
        handle: &SandboxInstanceHandle,
        _local_workspace_dir: &Path,
        home_store: &AgentHomeStore,
    ) -> Result<Option<WorkspaceCheckpoint>, CoreError> {
        let Some((cp, gz_bytes)) = home_store.load_latest_archive_bytes(&handle.bot_id)? else {
            return Ok(None);
        };
        let url = format!(
            "{}/v1/workspace/archive/{}",
            self.config.base_url.trim_end_matches('/'),
            handle.bot_id
        );
        let resp = self
            .apply_headers(
                self.http
                    .put(&url)
                    .header("content-type", "application/gzip")
                    .body(gz_bytes),
            )
            .send()
            .await
            .map_err(|e| CoreError::unavailable("docker_archive_import_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "docker_archive_import_failed",
                format!(
                    "PUT /v1/workspace/archive/{} returned HTTP {}",
                    handle.bot_id,
                    resp.status()
                ),
            ));
        }
        Ok(Some(cp))
    }

    async fn suspend(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let url = format!(
            "{}/v1/bots/{}/background-shells/stop",
            self.config.base_url.trim_end_matches('/'),
            handle.bot_id
        );
        let _ = self.apply_headers(self.http.post(&url)).send().await;
        Ok(())
    }

    async fn destroy(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let url = format!(
            "{}/v1/runtime/wipe-user-state",
            self.config.base_url.trim_end_matches('/')
        );
        let _ = self
            .apply_headers(self.http.post(&url).json(&json!({
                "mode": "wipe_bot",
                "botIds": [handle.bot_id],
            })))
            .send()
            .await;
        Ok(())
    }
}

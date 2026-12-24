//! Local Docker `botseat-computer` (`:8790`) sandbox driver (`BOTSEAT_SANDBOX_PROVIDER=docker`).
//!
//! Strictly sends ONLY sandbox primitives (`Authorization: Bearer <control_token>`,
//! `X-BotSeat-Control-Epoch`) — NEVER forwards any LLM API keys or OAuth tokens!

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::sandbox::{
    SandboxExecRequest, SandboxExecResponse, SandboxFsOp, SandboxFsResult, WorkspaceCheckpoint,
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
        let resp = self
            .apply_headers(self.http.post(&url).json(req))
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

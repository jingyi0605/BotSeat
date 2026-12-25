//! Alibaba Cloud Wuying (阿里云无影云电脑/云沙箱) BYO `SandboxExecutionDriver` (`FP-056-BYO`).

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::sandbox::{
    DEFAULT_AWAIT_SHELL_BLOCK_MS, SandboxAwaitShellRequest, SandboxAwaitShellResponse,
    SandboxExecRequest, SandboxExecResponse, SandboxFsOp, SandboxFsResult, SandboxShellCompletion,
};
use botseat_core::space_env::SandboxProviderKind;
use serde_json::{Value, json};

use crate::sandbox::{SandboxExecutionDriver, SandboxInstanceHandle};

#[derive(Debug, Clone)]
pub struct WuyingConfig {
    pub api_base_url: String,
    pub api_token: String,
    pub region_id: String,
    pub idle_timeout_ms: u64,
    pub max_active_ms: u64,
}

pub struct WuyingDriver {
    config: WuyingConfig,
    http: reqwest::Client,
}

impl WuyingDriver {
    pub fn new(config: WuyingConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, http }
    }

    pub fn idle_timeout_ms(&self) -> u64 {
        self.config.idle_timeout_ms
    }

    pub fn max_active_ms(&self) -> u64 {
        self.config.max_active_ms
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req.bearer_auth(&self.config.api_token)
    }
}

#[async_trait]
impl SandboxExecutionDriver for WuyingDriver {
    fn provider_kind(&self) -> SandboxProviderKind {
        SandboxProviderKind::Wuying
    }

    async fn health_status(&self) -> String {
        let url = format!("{}/health", self.config.api_base_url.trim_end_matches('/'));
        match self.auth(self.http.get(&url)).send().await {
            Ok(r) if r.status().is_success() => "ready".to_owned(),
            _ => "on_demand".to_owned(),
        }
    }

    async fn provision(
        &self,
        bot_id: &str,
        workspace_revision: u64,
    ) -> Result<SandboxInstanceHandle, CoreError> {
        let url = format!(
            "{}/sandboxes",
            self.config.api_base_url.trim_end_matches('/')
        );
        let resp = self
            .auth(self.http.post(&url).json(&json!({
                "provider": "wuying",
                "regionId": self.config.region_id,
                "botId": bot_id,
                "idleTimeoutMs": self.config.idle_timeout_ms,
                "maxActiveMs": self.config.max_active_ms,
            })))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_provision_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "wuying_provision_failed",
                format!("Wuying provision returned HTTP {}", resp.status()),
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("wuying_decode_failed", e.to_string()))?;
        let provider_ref = body
            .get("sandboxId")
            .or_else(|| body.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or(bot_id)
            .to_owned();
        Ok(SandboxInstanceHandle {
            provider_kind: SandboxProviderKind::Wuying,
            provider_ref,
            bot_id: bot_id.to_owned(),
            endpoint_url: body
                .get("endpointUrl")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            workspace_revision,
        })
    }

    async fn wake(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let url = format!(
            "{}/sandboxes/{}/wake",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let resp = self
            .auth(self.http.post(&url))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_wake_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "wuying_wake_failed",
                format!("Wuying wake returned HTTP {}", resp.status()),
            ));
        }
        Ok(())
    }

    async fn execute_command(
        &self,
        handle: &SandboxInstanceHandle,
        req: &SandboxExecRequest,
    ) -> Result<SandboxExecResponse, CoreError> {
        let url = format!(
            "{}/sandboxes/{}/exec",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let resp = self
            .auth(self.http.post(&url).json(req))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_exec_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "wuying_exec_failed",
                format!("Wuying exec returned HTTP {}", resp.status()),
            ));
        }
        resp.json::<SandboxExecResponse>()
            .await
            .map_err(|e| CoreError::unavailable("wuying_exec_decode", e.to_string()))
    }

    async fn await_shell(
        &self,
        handle: &SandboxInstanceHandle,
        req: &SandboxAwaitShellRequest,
    ) -> Result<SandboxAwaitShellResponse, CoreError> {
        let url = format!(
            "{}/sandboxes/{}/await-shell",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let timeout = Duration::from_millis(
            req.block_until_ms
                .unwrap_or(DEFAULT_AWAIT_SHELL_BLOCK_MS)
                .saturating_add(30_000),
        );
        let resp = self
            .auth(self.http.post(&url).timeout(timeout).json(req))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_await_shell_failed", e.to_string()))?;
        if resp.status().as_u16() == 400 {
            let body = resp.text().await.unwrap_or_default();
            return Err(CoreError::validation(
                "invalid_await_shell_request",
                format!("Wuying await-shell rejected arguments: {body}"),
            ));
        }
        if resp.status().as_u16() == 404 {
            return Err(CoreError::not_found(
                "shell_not_found",
                format!("Background shell '{}' not found", req.shell_id),
            ));
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "wuying_await_shell_failed",
                format!("Wuying await-shell returned HTTP {}", resp.status()),
            ));
        }
        resp.json::<SandboxAwaitShellResponse>()
            .await
            .map_err(|e| CoreError::unavailable("wuying_await_shell_decode", e.to_string()))
    }

    async fn poll_shell_completions(
        &self,
        handle: &SandboxInstanceHandle,
    ) -> Result<Vec<SandboxShellCompletion>, CoreError> {
        let url = format!(
            "{}/sandboxes/{}/shell-completions",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let resp = self
            .auth(self.http.get(&url))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_completions_failed", e.to_string()))?;
        if resp.status().as_u16() == 400 {
            let body = resp.text().await.unwrap_or_default();
            return Err(CoreError::validation(
                "invalid_await_shell_request",
                format!("Wuying await-shell rejected arguments: {body}"),
            ));
        }
        if resp.status().as_u16() == 404 {
            return Ok(Vec::new());
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "wuying_completions_failed",
                format!("Wuying shell-completions returned HTTP {}", resp.status()),
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("wuying_completions_decode", e.to_string()))?;
        serde_json::from_value(
            body.get("completions")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        )
        .map_err(|e| CoreError::unavailable("wuying_completions_decode", e.to_string()))
    }

    async fn ack_shell_completions(
        &self,
        handle: &SandboxInstanceHandle,
        shell_ids: &[String],
    ) -> Result<(), CoreError> {
        if shell_ids.is_empty() {
            return Ok(());
        }
        let url = format!(
            "{}/sandboxes/{}/shell-completions/ack",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let _ = self
            .auth(self.http.post(&url).json(&json!({ "shellIds": shell_ids })))
            .send()
            .await;
        Ok(())
    }

    async fn stop_background_shells(
        &self,
        handle: &SandboxInstanceHandle,
        run_ids: &[String],
    ) -> Result<usize, CoreError> {
        let url = format!(
            "{}/sandboxes/{}/background-shells/stop",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let resp = self
            .auth(self.http.post(&url).json(&json!({ "runIds": run_ids })))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_stop_shells_failed", e.to_string()))?;
        if resp.status().as_u16() == 404 {
            return Ok(0);
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "wuying_stop_shells_failed",
                format!("Wuying stop shells returned HTTP {}", resp.status()),
            ));
        }
        let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        Ok(body.get("stopped").and_then(Value::as_u64).unwrap_or(0) as usize)
    }

    async fn fs_op(
        &self,
        handle: &SandboxInstanceHandle,
        op: &SandboxFsOp,
    ) -> Result<SandboxFsResult, CoreError> {
        let url = format!(
            "{}/sandboxes/{}/fs",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let resp = self
            .auth(self.http.post(&url).json(op))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_fs_failed", e.to_string()))?;
        resp.json::<SandboxFsResult>()
            .await
            .map_err(|e| CoreError::unavailable("wuying_fs_decode", e.to_string()))
    }

    async fn browser_call(
        &self,
        handle: &SandboxInstanceHandle,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, CoreError> {
        let url = format!(
            "{}/sandboxes/{}/browser",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let resp = self
            .auth(
                self.http
                    .post(&url)
                    .json(&json!({ "tool": tool_name, "args": args })),
            )
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_browser_failed", e.to_string()))?;
        resp.json::<Value>()
            .await
            .map_err(|e| CoreError::unavailable("wuying_browser_decode", e.to_string()))
    }

    async fn suspend(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let url = format!(
            "{}/sandboxes/{}/suspend",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let resp = self
            .auth(self.http.post(&url))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wuying_suspend_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "wuying_suspend_failed",
                format!("Wuying suspend returned HTTP {}", resp.status()),
            ));
        }
        Ok(())
    }

    async fn destroy(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let url = format!(
            "{}/sandboxes/{}",
            self.config.api_base_url.trim_end_matches('/'),
            handle.provider_ref
        );
        let _ = self.auth(self.http.delete(&url)).send().await;
        Ok(())
    }
}

//! Alibaba Cloud Wuying (阿里云无影云电脑/云沙箱) BYO `SandboxExecutionDriver` (`FP-056-BYO`).

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::sandbox::{
    SandboxExecRequest, SandboxExecResponse, SandboxFsOp, SandboxFsResult,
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

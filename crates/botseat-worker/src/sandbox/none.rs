//! Zero-sandbox `NoneDriver` (`BOTSEAT_SANDBOX_PROVIDER=none`, 2026-12-22 architecture).
//!
//! Automatically hides sandbox tools while allowing pure chat, MCP/OpenAPI/Composio/Pipedream,
//! image generation, web tools, and Outcome planning to run with zero computer container.

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::sandbox::{
    SandboxExecRequest, SandboxExecResponse, SandboxFsOp, SandboxFsResult,
};
use botseat_core::space_env::SandboxProviderKind;
use serde_json::Value;

use crate::sandbox::{SandboxExecutionDriver, SandboxInstanceHandle};

#[derive(Debug, Default, Clone)]
pub struct NoneDriver;

#[async_trait]
impl SandboxExecutionDriver for NoneDriver {
    fn provider_kind(&self) -> SandboxProviderKind {
        SandboxProviderKind::None
    }

    async fn health_status(&self) -> String {
        "disabled".to_owned()
    }

    async fn provision(
        &self,
        bot_id: &str,
        workspace_revision: u64,
    ) -> Result<SandboxInstanceHandle, CoreError> {
        Ok(SandboxInstanceHandle {
            provider_kind: SandboxProviderKind::None,
            provider_ref: format!("none:{bot_id}"),
            bot_id: bot_id.to_owned(),
            endpoint_url: None,
            workspace_revision,
        })
    }

    async fn wake(&self, _handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        Ok(())
    }

    async fn execute_command(
        &self,
        _handle: &SandboxInstanceHandle,
        _req: &SandboxExecRequest,
    ) -> Result<SandboxExecResponse, CoreError> {
        Err(CoreError::forbidden(
            "sandbox_disabled",
            "Shell execution is unavailable when BOTSEAT_SANDBOX_PROVIDER=none",
        ))
    }

    async fn fs_op(
        &self,
        _handle: &SandboxInstanceHandle,
        _op: &SandboxFsOp,
    ) -> Result<SandboxFsResult, CoreError> {
        Err(CoreError::forbidden(
            "sandbox_disabled",
            "Sandbox filesystem operations are unavailable when BOTSEAT_SANDBOX_PROVIDER=none",
        ))
    }

    async fn browser_call(
        &self,
        _handle: &SandboxInstanceHandle,
        _tool_name: &str,
        _args: &Value,
    ) -> Result<Value, CoreError> {
        Err(CoreError::forbidden(
            "sandbox_disabled",
            "Sandbox browser automation is unavailable when BOTSEAT_SANDBOX_PROVIDER=none",
        ))
    }

    async fn suspend(&self, _handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        Ok(())
    }

    async fn destroy(&self, _handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        Ok(())
    }
}

//! Unified BYO `SandboxExecutionDriver` trait, `SandboxDriverRegistry`, `AgentHomeStore`,
//! and the first 7 sandbox drivers (`none`, `docker`, `local-vm`, `wuying`, `e2b`, `daytona`, `boat`)
//! (2026-12-22 architecture revision: `FP-048` + `FP-056-BYO`).

pub mod boat;
pub mod daytona;
pub mod docker;
pub mod e2b;
pub mod home_store;
pub mod local_vm;
pub mod none;
pub mod os_sandbox;
pub mod wuying;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::models::Computer;
use botseat_core::sandbox::{
    DEFAULT_COMPUTER_MAX_ACTIVE_MS, DEFAULT_SANDBOX_IDLE_MS, SandboxAwaitShellRequest,
    SandboxAwaitShellResponse, SandboxCapabilitiesMetadata, SandboxExecRequest,
    SandboxExecResponse, SandboxFsOp, SandboxFsResult, SandboxShellCompletion, WorkspaceCheckpoint,
};
use botseat_core::space_env::SandboxProviderKind;
use botseat_db::decrypt_secret;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use boat::{BoatConfig, BoatDriver};
pub use daytona::{DaytonaConfig, DaytonaDriver};
pub use docker::{DockerComputerConfig, DockerComputerDriver};
pub use e2b::{E2bConfig, E2bDriver};
pub use home_store::{AgentHomeStore, HomeStoreBackend, LocalVolumeHomeBackend};
pub use local_vm::{LocalVmConfig, LocalVmDriver};
pub use none::NoneDriver;
pub use os_sandbox::{OsSandboxConfig, OsSandboxDriver};
pub use wuying::{WuyingConfig, WuyingDriver};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxInstanceHandle {
    pub provider_kind: SandboxProviderKind,
    pub provider_ref: String,
    pub bot_id: String,
    pub endpoint_url: Option<String>,
    pub workspace_revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingGuardrailAction {
    Continue,
    AutoSuspendIdle,
    AutoClosePassiveView,
}

/// Evaluate metered cloud sandbox cost guardrails (`SANDBOX_IDLE_MS` & `COMPUTER_MAX_ACTIVE_MS`).
pub fn evaluate_billing_guardrails(
    provider: SandboxProviderKind,
    idle_duration: Duration,
    active_view_duration: Duration,
    idle_timeout_ms: u64,
    max_active_ms: u64,
) -> BillingGuardrailAction {
    if !provider.is_cloud_provider() {
        return BillingGuardrailAction::Continue;
    }
    let eff_idle = if idle_timeout_ms == 0 {
        DEFAULT_SANDBOX_IDLE_MS
    } else {
        idle_timeout_ms
    };
    let eff_max_active = if max_active_ms == 0 {
        DEFAULT_COMPUTER_MAX_ACTIVE_MS
    } else {
        max_active_ms
    };

    if active_view_duration.as_millis() as u64 >= eff_max_active {
        return BillingGuardrailAction::AutoClosePassiveView;
    }
    if idle_duration.as_millis() as u64 >= eff_idle {
        return BillingGuardrailAction::AutoSuspendIdle;
    }
    BillingGuardrailAction::Continue
}

/// Unified async sandbox driver abstraction invoked by worker-side `NativeAgentLoop`.
///
/// Security boundary: NEVER accepts or forwards LLM API keys, OAuth refresh tokens, or
/// web-search provider secrets!
#[async_trait]
pub trait SandboxExecutionDriver: Send + Sync {
    fn provider_kind(&self) -> SandboxProviderKind;

    /// Whether sandbox tools (`Shell`, `ReadFile`, `WriteFile`, `ListDir`, `AwaitShell`)
    /// should be exposed in the `NativeAgentLoop` tool catalog.
    fn exposes_sandbox_tools(&self) -> bool {
        self.provider_kind() != SandboxProviderKind::None
    }

    /// Whether this sandbox provides a managed cloud/virtual browser (`browser_*` tools).
    /// `NoneDriver` and `OsSandboxDriver` return `false` so browser tools are statically hidden.
    fn supports_browser(&self) -> bool {
        self.exposes_sandbox_tools() && self.provider_kind() != SandboxProviderKind::OsSandbox
    }

    /// Whether this sandbox provides a managed graphical desktop (`Screenshot`, `Computer` tools).
    /// `NoneDriver` and `OsSandboxDriver` return `false` so desktop tools are statically hidden.
    fn supports_screen(&self) -> bool {
        self.exposes_sandbox_tools() && self.provider_kind() != SandboxProviderKind::OsSandbox
    }

    async fn health_status(&self) -> String;

    async fn provision(
        &self,
        bot_id: &str,
        workspace_revision: u64,
    ) -> Result<SandboxInstanceHandle, CoreError>;

    async fn wake(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError>;

    async fn execute_command(
        &self,
        handle: &SandboxInstanceHandle,
        req: &SandboxExecRequest,
    ) -> Result<SandboxExecResponse, CoreError>;

    async fn await_shell(
        &self,
        _handle: &SandboxInstanceHandle,
        _req: &SandboxAwaitShellRequest,
    ) -> Result<SandboxAwaitShellResponse, CoreError> {
        Err(CoreError::unavailable(
            "await_shell_not_supported",
            format!(
                "Sandbox provider '{}' does not support background AwaitShell",
                self.provider_kind().as_str()
            ),
        ))
    }

    async fn poll_shell_completions(
        &self,
        _handle: &SandboxInstanceHandle,
    ) -> Result<Vec<SandboxShellCompletion>, CoreError> {
        Ok(Vec::new())
    }

    async fn ack_shell_completions(
        &self,
        _handle: &SandboxInstanceHandle,
        _shell_ids: &[String],
    ) -> Result<(), CoreError> {
        Ok(())
    }

    async fn stop_background_shells(
        &self,
        _handle: &SandboxInstanceHandle,
        _run_ids: &[String],
    ) -> Result<usize, CoreError> {
        Ok(0)
    }

    async fn fs_op(
        &self,
        handle: &SandboxInstanceHandle,
        op: &SandboxFsOp,
    ) -> Result<SandboxFsResult, CoreError>;

    async fn browser_call(
        &self,
        handle: &SandboxInstanceHandle,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, CoreError>;

    async fn screen_screenshot(
        &self,
        _handle: &SandboxInstanceHandle,
    ) -> Result<Vec<u8>, CoreError> {
        Err(CoreError::unavailable(
            "screen_not_supported",
            format!(
                "Sandbox provider '{}' does not support graphical desktop screenshots",
                self.provider_kind().as_str()
            ),
        ))
    }

    async fn screen_actions(
        &self,
        _handle: &SandboxInstanceHandle,
        _payload: &Value,
    ) -> Result<Value, CoreError> {
        Err(CoreError::unavailable(
            "screen_not_supported",
            format!(
                "Sandbox provider '{}' does not support graphical desktop actions",
                self.provider_kind().as_str()
            ),
        ))
    }

    async fn export_workspace(
        &self,
        handle: &SandboxInstanceHandle,
        local_workspace_dir: &Path,
        home_store: &AgentHomeStore,
    ) -> Result<WorkspaceCheckpoint, CoreError> {
        home_store.save_checkpoint(&handle.bot_id, local_workspace_dir)
    }

    async fn import_workspace(
        &self,
        handle: &SandboxInstanceHandle,
        local_workspace_dir: &Path,
        home_store: &AgentHomeStore,
    ) -> Result<Option<WorkspaceCheckpoint>, CoreError> {
        home_store.restore_latest(&handle.bot_id, local_workspace_dir)
    }

    async fn suspend(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError>;

    async fn destroy(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError>;
}

/// Registry holding all configured BYO sandbox drivers keyed by `SandboxProviderKind`.
#[derive(Default)]
pub struct SandboxDriverRegistry {
    drivers: HashMap<SandboxProviderKind, Arc<dyn SandboxExecutionDriver>>,
}

impl SandboxDriverRegistry {
    pub fn new() -> Self {
        let mut reg = Self::default();
        reg.register(Arc::new(NoneDriver));
        reg
    }

    pub fn register(&mut self, driver: Arc<dyn SandboxExecutionDriver>) {
        self.drivers.insert(driver.provider_kind(), driver);
    }

    pub fn get(&self, kind: SandboxProviderKind) -> Option<Arc<dyn SandboxExecutionDriver>> {
        self.drivers.get(&kind).cloned()
    }

    pub fn registered_kinds(&self) -> Vec<SandboxProviderKind> {
        self.drivers.keys().copied().collect()
    }
}

/// Instantiate a concrete `SandboxExecutionDriver` on demand from a persisted `computers` row
/// (`computers.capabilities` JSONB + AES-256-GCM decrypted `control_token_enc`) (`P0-3`).
pub fn build_driver_from_computer(
    computer: &Computer,
    auth_secret: &[u8],
) -> Result<Arc<dyn SandboxExecutionDriver>, CoreError> {
    let meta: SandboxCapabilitiesMetadata =
        serde_json::from_value(computer.capabilities.clone()).unwrap_or_default();
    let provider = meta.provider_kind;

    let secret_token = if let Some(enc) = computer.control_token_enc.as_deref()
        && !enc.is_empty()
    {
        let plain = decrypt_secret(auth_secret, enc).map_err(|e| {
            CoreError::unavailable(
                "computer_token_decrypt_failed",
                format!(
                    "Failed to decrypt control_token_enc for computer '{}': {e}",
                    computer.id
                ),
            )
        })?;
        String::from_utf8(plain).map_err(|e| {
            CoreError::unavailable(
                "computer_token_invalid_utf8",
                format!(
                    "Invalid UTF-8 control token for computer '{}': {e}",
                    computer.id
                ),
            )
        })?
    } else {
        String::new()
    };

    let idle_timeout_ms = meta.idle_timeout_ms;
    let max_active_ms = meta.max_active_ms;

    let driver: Arc<dyn SandboxExecutionDriver> = match provider {
        SandboxProviderKind::None => Arc::new(NoneDriver),
        SandboxProviderKind::Docker => Arc::new(DockerComputerDriver::new(DockerComputerConfig {
            base_url: computer.base_url.clone(),
            control_token: secret_token,
            control_epoch: Some(computer.control_epoch.max(0) as u64),
        })),
        SandboxProviderKind::OsSandbox => Arc::new(OsSandboxDriver::from_env()),
        SandboxProviderKind::LocalVm => Arc::new(LocalVmDriver::new(LocalVmConfig::default())),
        SandboxProviderKind::E2b => Arc::new(E2bDriver::new(E2bConfig {
            api_base_url: computer.base_url.clone(),
            api_key: secret_token,
            template: computer
                .capabilities
                .get("template")
                .and_then(|v| v.as_str())
                .unwrap_or("base")
                .to_owned(),
            idle_timeout_ms,
            max_active_ms,
        })),
        SandboxProviderKind::Daytona => Arc::new(DaytonaDriver::new(DaytonaConfig {
            api_base_url: computer.base_url.clone(),
            api_key: secret_token,
            target: computer
                .capabilities
                .get("target")
                .and_then(|v| v.as_str())
                .unwrap_or("us")
                .to_owned(),
            idle_timeout_ms,
            max_active_ms,
        })),
        SandboxProviderKind::Wuying => Arc::new(WuyingDriver::new(WuyingConfig {
            api_base_url: computer.base_url.clone(),
            api_token: secret_token,
            region_id: computer
                .capabilities
                .get("regionId")
                .and_then(|v| v.as_str())
                .unwrap_or("cn-hangzhou")
                .to_owned(),
            idle_timeout_ms,
            max_active_ms,
        })),
        SandboxProviderKind::Boat => Arc::new(BoatDriver::new(BoatConfig {
            api_base_url: computer.base_url.clone(),
            api_key: secret_token,
            profile: computer
                .capabilities
                .get("profile")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
                .to_owned(),
            idle_timeout_ms,
            max_active_ms,
        })),
    };
    Ok(driver)
}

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

    /// Read raw binary bytes of a confined workspace file (up to `max_bytes`).
    ///
    /// Concrete local/Docker drivers override this with zero-base64 streaming I/O; the default
    /// implementation supports text/image `fs_op(ReadFile)` plus a small-file base64 shell
    /// fallback for remote providers without a dedicated binary endpoint.
    async fn read_file_bytes(
        &self,
        handle: &SandboxInstanceHandle,
        path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, CoreError> {
        let res = self
            .fs_op(
                handle,
                &SandboxFsOp::ReadFile {
                    path: path.to_owned(),
                },
            )
            .await?;
        if res.ok {
            let bytes = if let Some(b64) = res.content_base64.as_deref() {
                use base64::Engine as _;
                base64::engine::general_purpose::STANDARD
                    .decode(b64.trim())
                    .map_err(|e| {
                        CoreError::unavailable(
                            "sandbox_file_decode_failed",
                            format!("Invalid base64 returned for '{path}': {e}"),
                        )
                    })?
            } else {
                res.content.unwrap_or_default().into_bytes()
            };
            if bytes.len() as u64 > max_bytes {
                return Err(CoreError::validation(
                    "file_too_large",
                    format!(
                        "File '{path}' ({} bytes) exceeds the {max_bytes} byte limit",
                        bytes.len()
                    ),
                ));
            }
            return Ok(bytes);
        }
        let err_text = res.error.unwrap_or_else(|| "ReadFile failed".to_owned());
        if err_text.contains("valid UTF-8") {
            return read_binary_via_shell_fallback(self, handle, path, max_bytes).await;
        }
        if err_text.contains("No such file") || err_text.contains("not found") {
            return Err(CoreError::not_found(
                "file_not_found",
                format!("File '{path}' does not exist in sandbox"),
            ));
        }
        Err(CoreError::validation(
            "sandbox_file_read_failed",
            format!("Could not read '{path}' from sandbox: {err_text}"),
        ))
    }

    /// Write raw binary bytes to a confined workspace file.
    async fn write_file_bytes(
        &self,
        handle: &SandboxInstanceHandle,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), CoreError> {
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
                "sandbox_file_write_failed",
                res.error
                    .unwrap_or_else(|| format!("Failed writing '{path}' to sandbox")),
            ));
        }
        write_binary_via_shell_fallback(self, handle, path, bytes).await
    }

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

fn shell_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

/// Legacy small-file base64 fallback when talking to an older `botseat-computer` container
/// or remote sandbox provider that does not expose `/v1/sandbox/file`.
pub(crate) async fn read_binary_via_shell_fallback<D: SandboxExecutionDriver + ?Sized>(
    driver: &D,
    handle: &SandboxInstanceHandle,
    path: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, CoreError> {
    // Legacy `botseat-computer` PTY output is capped at 2 MiB; base64 expands bytes by 4/3.
    const SHELL_FALLBACK_MAX_BYTES: u64 = 1_400_000;
    let limit = max_bytes.min(SHELL_FALLBACK_MAX_BYTES);
    let quoted = shell_single_quote(path);
    let cmd = format!(
        "if [ ! -f {quoted} ]; then echo 'file_not_found' >&2; exit 4; fi && \
         size=$(wc -c < {quoted}) && \
         if [ \"$size\" -gt {limit} ]; then echo 'exceeds_legacy_shell_limit' >&2; exit 3; fi && \
         base64 < {quoted} | tr -d '\\r\\n'"
    );
    let resp = driver
        .execute_command(
            handle,
            &SandboxExecRequest {
                bot_id: handle.bot_id.clone(),
                run_id: None,
                command: cmd,
                cwd: None,
                timeout_ms: Some(20_000),
                channel_id: None,
                title: None,
            },
        )
        .await?;
    if resp.exit_code.unwrap_or(-1) != 0 {
        let stderr = resp.stderr.trim();
        if stderr.contains("file_not_found") {
            return Err(CoreError::not_found(
                "file_not_found",
                format!("File '{path}' does not exist in sandbox"),
            ));
        }
        if stderr.contains("exceeds_legacy_shell_limit") {
            return Err(CoreError::validation(
                "file_too_large",
                format!(
                    "File '{path}' exceeds the 1.4 MiB legacy shell transfer fallback; rebuild/update botseat-computer to transfer up to 100 MiB natively"
                ),
            ));
        }
        return Err(CoreError::unavailable(
            "sandbox_file_read_failed",
            if stderr.is_empty() {
                format!("Failed reading '{path}' from sandbox")
            } else {
                stderr.to_owned()
            },
        ));
    }
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(resp.stdout.trim())
        .map_err(|e| {
            CoreError::unavailable(
                "sandbox_file_decode_failed",
                format!("Failed decoding base64 for '{path}': {e}"),
            )
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(CoreError::validation(
            "file_too_large",
            format!(
                "File '{path}' ({} bytes) exceeds the {max_bytes} byte limit",
                bytes.len()
            ),
        ));
    }
    Ok(bytes)
}

/// Legacy small-file base64 write fallback for older `botseat-computer` containers or remote
/// sandbox providers that do not expose `PUT /v1/sandbox/file`.
pub(crate) async fn write_binary_via_shell_fallback<D: SandboxExecutionDriver + ?Sized>(
    driver: &D,
    handle: &SandboxInstanceHandle,
    path: &str,
    bytes: &[u8],
) -> Result<(), CoreError> {
    const SHELL_WRITE_FALLBACK_MAX_BYTES: usize = 512 * 1024;
    if bytes.len() > SHELL_WRITE_FALLBACK_MAX_BYTES {
        return Err(CoreError::validation(
            "file_too_large",
            format!(
                "Binary file '{path}' ({} bytes) exceeds legacy shell write fallback; rebuild/update botseat-computer to transfer up to 100 MiB natively",
                bytes.len()
            ),
        ));
    }
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    let quoted = shell_single_quote(path);
    let cmd =
        format!("mkdir -p \"$(dirname {quoted})\" && printf '%s' '{b64}' | base64 -d > {quoted}");
    let resp = driver
        .execute_command(
            handle,
            &SandboxExecRequest {
                bot_id: handle.bot_id.clone(),
                run_id: None,
                command: cmd,
                cwd: None,
                timeout_ms: Some(20_000),
                channel_id: None,
                title: None,
            },
        )
        .await?;
    if resp.exit_code.unwrap_or(-1) != 0 {
        return Err(CoreError::unavailable(
            "sandbox_file_write_failed",
            if resp.stderr.trim().is_empty() {
                format!("Failed writing '{path}' in sandbox")
            } else {
                resp.stderr.trim().to_owned()
            },
        ));
    }
    Ok(())
}

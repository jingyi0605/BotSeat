//! Unified BYO `SandboxExecutionDriver` trait, `SandboxDriverRegistry`, `AgentHomeStore`,
//! and the first 7 sandbox drivers (`none`, `docker`, `local-vm`, `wuying`, `e2b`, `daytona`, `boat`)
//! (2026-12-22 architecture revision: `FP-048` + `FP-056-BYO`).

pub mod boat;
pub mod concurrency;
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
pub use concurrency::{
    GUI_RESOURCE_LOCK_NS, PgAdvisoryResourceGuard, SHARED_FILE_WRITE_LOCK_NS,
    WORKSPACE_ARCHIVE_LOCK_NS, clear_workspace_hydrated, is_workspace_hydrated, lock_subkey,
    mark_workspace_hydrated, normalize_lexical_path, resolve_task_scoped_path,
};
pub use daytona::{DaytonaConfig, DaytonaDriver};
pub use docker::{DockerComputerConfig, DockerComputerDriver, HubComputerWakeConfig};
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
                env: std::collections::BTreeMap::new(),
            },
        )
        .await?;
    if resp.exit_code.unwrap_or(-1) != 0 {
        // PTY-backed drivers (e.g. `botseat-computer`) merge stderr into `stdout`.
        let err_out = if !resp.stderr.trim().is_empty() {
            resp.stderr.trim()
        } else {
            resp.stdout.trim()
        };
        if err_out.contains("file_not_found") {
            return Err(CoreError::not_found(
                "file_not_found",
                format!("File '{path}' does not exist in sandbox"),
            ));
        }
        if err_out.contains("exceeds_legacy_shell_limit") {
            return Err(CoreError::validation(
                "file_too_large",
                format!(
                    "File '{path}' exceeds the 1.4 MiB legacy shell transfer fallback; rebuild/update botseat-computer to transfer up to 100 MiB natively"
                ),
            ));
        }
        return Err(CoreError::unavailable(
            "sandbox_file_read_failed",
            if err_out.is_empty() {
                format!("Failed reading '{path}' from sandbox")
            } else {
                err_out.to_owned()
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
///
/// Chunks writes at 48 KiB raw (64 KiB base64) so each `/bin/sh -c <command>` argument stays well
/// below Linux's 128 KiB `MAX_ARG_STRLEN` limit (`E2BIG`).
pub(crate) async fn write_binary_via_shell_fallback<D: SandboxExecutionDriver + ?Sized>(
    driver: &D,
    handle: &SandboxInstanceHandle,
    path: &str,
    bytes: &[u8],
) -> Result<(), CoreError> {
    const SHELL_WRITE_FALLBACK_MAX_BYTES: usize = 512 * 1024;
    // Exact multiple of 3 (49,152 bytes) -> 65,536 base64 chars, safely under Linux MAX_ARG_STRLEN.
    const SHELL_WRITE_CHUNK_RAW_BYTES: usize = 48 * 1024;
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
    let quoted = shell_single_quote(path);
    let commands: Vec<String> = if bytes.is_empty() {
        vec![format!("mkdir -p \"$(dirname {quoted})\" && : > {quoted}")]
    } else {
        bytes
            .chunks(SHELL_WRITE_CHUNK_RAW_BYTES)
            .enumerate()
            .map(|(idx, chunk)| {
                let b64 = base64::engine::general_purpose::STANDARD.encode(chunk);
                if idx == 0 {
                    format!(
                        "mkdir -p \"$(dirname {quoted})\" && printf '%s' '{b64}' | base64 -d > {quoted}"
                    )
                } else {
                    format!("printf '%s' '{b64}' | base64 -d >> {quoted}")
                }
            })
            .collect()
    };

    for cmd in commands {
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
                    env: std::collections::BTreeMap::new(),
                },
            )
            .await?;
        if resp.exit_code.unwrap_or(-1) != 0 {
            let err_out = if !resp.stderr.trim().is_empty() {
                resp.stderr.trim()
            } else {
                resp.stdout.trim()
            };
            return Err(CoreError::unavailable(
                "sandbox_file_write_failed",
                if err_out.is_empty() {
                    format!("Failed writing '{path}' in sandbox")
                } else {
                    err_out.to_owned()
                },
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingExecDriver {
        commands: Mutex<Vec<String>>,
        next_response: Mutex<SandboxExecResponse>,
    }

    impl RecordingExecDriver {
        fn ok() -> Self {
            Self {
                commands: Mutex::new(Vec::new()),
                next_response: Mutex::new(SandboxExecResponse {
                    status: "completed".to_owned(),
                    shell_id: None,
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                }),
            }
        }

        fn failing(exit_code: i32, stdout: &str, stderr: &str) -> Self {
            Self {
                commands: Mutex::new(Vec::new()),
                next_response: Mutex::new(SandboxExecResponse {
                    status: "completed".to_owned(),
                    shell_id: None,
                    exit_code: Some(exit_code),
                    stdout: stdout.to_owned(),
                    stderr: stderr.to_owned(),
                }),
            }
        }
    }

    #[async_trait]
    impl SandboxExecutionDriver for RecordingExecDriver {
        fn provider_kind(&self) -> SandboxProviderKind {
            SandboxProviderKind::Docker
        }

        async fn health_status(&self) -> String {
            "ready".to_owned()
        }

        async fn provision(
            &self,
            bot_id: &str,
            workspace_revision: u64,
        ) -> Result<SandboxInstanceHandle, CoreError> {
            Ok(SandboxInstanceHandle {
                provider_kind: SandboxProviderKind::Docker,
                provider_ref: format!("mock:{bot_id}"),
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
            req: &SandboxExecRequest,
        ) -> Result<SandboxExecResponse, CoreError> {
            self.commands.lock().unwrap().push(req.command.clone());
            Ok(self.next_response.lock().unwrap().clone())
        }

        async fn fs_op(
            &self,
            _handle: &SandboxInstanceHandle,
            _op: &SandboxFsOp,
        ) -> Result<SandboxFsResult, CoreError> {
            Err(CoreError::unavailable("unused", "unused"))
        }

        async fn browser_call(
            &self,
            _handle: &SandboxInstanceHandle,
            _tool_name: &str,
            _args: &Value,
        ) -> Result<Value, CoreError> {
            Err(CoreError::unavailable("unused", "unused"))
        }

        async fn suspend(&self, _handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
            Ok(())
        }

        async fn destroy(&self, _handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
            Ok(())
        }
    }

    fn sample_handle() -> SandboxInstanceHandle {
        SandboxInstanceHandle {
            provider_kind: SandboxProviderKind::Docker,
            provider_ref: "mock:bot-1".to_owned(),
            bot_id: "bot-1".to_owned(),
            endpoint_url: None,
            workspace_revision: 1,
        }
    }

    #[tokio::test]
    async fn write_binary_via_shell_fallback_chunks_payloads_below_max_arg_strlen() {
        let driver = RecordingExecDriver::ok();
        let handle = sample_handle();
        let payload: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 251) as u8).collect();

        write_binary_via_shell_fallback(&driver, &handle, "/workspace/img.png", &payload)
            .await
            .expect("chunked shell fallback write should succeed");

        let cmds = driver.commands.lock().unwrap().clone();
        assert_eq!(
            cmds.len(),
            4,
            "150 KiB should split into four 48 KiB chunks"
        );
        assert!(cmds[0].contains("mkdir -p") && cmds[0].contains(" > '/workspace/img.png'"));
        for cmd in &cmds[1..] {
            assert!(cmd.contains(" >> '/workspace/img.png'"));
        }
        // Every individual `/bin/sh -c <cmd>` argument must stay well under Linux's 128 KiB limit.
        for cmd in &cmds {
            assert!(
                cmd.len() < 100 * 1024,
                "command length {} exceeds safe MAX_ARG_STRLEN margin",
                cmd.len()
            );
        }

        // Reconstruct decoded bytes from each `printf '%s' '<b64>'` chunk to prove exact fidelity.
        use base64::Engine as _;
        let mut decoded = Vec::new();
        for cmd in &cmds {
            let start = cmd.find("printf '%s' '").unwrap() + "printf '%s' '".len();
            let rest = &cmd[start..];
            let end = rest.find('\'').unwrap();
            let chunk = base64::engine::general_purpose::STANDARD
                .decode(&rest[..end])
                .expect("valid base64 chunk");
            decoded.extend_from_slice(&chunk);
        }
        assert_eq!(decoded, payload);
    }

    #[tokio::test]
    async fn write_binary_via_shell_fallback_surfaces_pty_stdout_on_error() {
        let driver = RecordingExecDriver::failing(1, "Permission denied\r\n", "");
        let handle = sample_handle();

        let err = write_binary_via_shell_fallback(&driver, &handle, "/workspace/a.bin", b"abc")
            .await
            .expect_err("non-zero exit should fail");
        assert_eq!(err.code(), "sandbox_file_write_failed");
        assert!(
            err.message().contains("Permission denied"),
            "expected PTY stdout error to be surfaced, got: {}",
            err.message()
        );
    }

    #[tokio::test]
    async fn read_binary_via_shell_fallback_detects_pty_stdout_markers() {
        let missing = RecordingExecDriver::failing(4, "file_not_found\r\n", "");
        let handle = sample_handle();
        let err = read_binary_via_shell_fallback(&missing, &handle, "/workspace/missing.png", 1024)
            .await
            .expect_err("missing file should fail");
        assert_eq!(err.code(), "file_not_found");

        let oversize = RecordingExecDriver::failing(3, "exceeds_legacy_shell_limit\r\n", "");
        let err =
            read_binary_via_shell_fallback(&oversize, &handle, "/workspace/huge.png", 10_000_000)
                .await
                .expect_err("oversized file should fail");
        assert_eq!(err.code(), "file_too_large");
    }
}

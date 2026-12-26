//! macOS 26+ Apple Silicon native `container` lightweight VM sandbox driver
//! (`BOTSEAT_SANDBOX_PROVIDER=local-vm`, 2026-12-22 architecture).

use std::path::PathBuf;
use std::process::Stdio;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::CoreError;
use botseat_core::bot::{MAX_AVATAR_BYTES, sniff_avatar_image};
use botseat_core::sandbox::{
    SandboxExecRequest, SandboxExecResponse, SandboxFsOp, SandboxFsResult,
};
use botseat_core::space_env::SandboxProviderKind;
use serde_json::{Value, json};
use tokio::process::Command;

use crate::sandbox::{SandboxExecutionDriver, SandboxInstanceHandle};

#[derive(Debug, Clone)]
pub struct LocalVmConfig {
    pub container_cli_bin: PathBuf,
    pub image_ref: String,
    pub workspace_root: PathBuf,
}

impl Default for LocalVmConfig {
    fn default() -> Self {
        Self {
            container_cli_bin: PathBuf::from("container"),
            image_ref: "ghcr.io/botseat/botseat-computer:latest".to_owned(),
            workspace_root: PathBuf::from("/tmp/botseat-local-vm"),
        }
    }
}

pub struct LocalVmDriver {
    config: LocalVmConfig,
}

impl LocalVmDriver {
    pub fn new(config: LocalVmConfig) -> Self {
        Self { config }
    }

    fn container_name(bot_id: &str) -> String {
        format!("botseat-vm-{bot_id}")
    }
}

#[async_trait]
impl SandboxExecutionDriver for LocalVmDriver {
    fn provider_kind(&self) -> SandboxProviderKind {
        SandboxProviderKind::LocalVm
    }

    async fn health_status(&self) -> String {
        let ok = Command::new(&self.config.container_cli_bin)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|s| s.success());
        if ok {
            "ready".to_owned()
        } else {
            "unavailable".to_owned()
        }
    }

    async fn provision(
        &self,
        bot_id: &str,
        workspace_revision: u64,
    ) -> Result<SandboxInstanceHandle, CoreError> {
        let ws = self.config.workspace_root.join(bot_id);
        std::fs::create_dir_all(&ws)
            .map_err(|e| CoreError::unavailable("local_vm_workspace_failed", e.to_string()))?;
        let name = Self::container_name(bot_id);
        let output = Command::new(&self.config.container_cli_bin)
            .args([
                "run",
                "-d",
                "--name",
                &name,
                "--volume",
                &format!("{}:/workspace", ws.display()),
                &self.config.image_ref,
            ])
            .output()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "local_vm_cli_unavailable",
                    format!(
                        "Apple Silicon macOS 26 `container` CLI ('{}') failed: {e}",
                        self.config.container_cli_bin.display()
                    ),
                )
            })?;
        if !output.status.success() {
            return Err(CoreError::unavailable(
                "local_vm_provision_failed",
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        Ok(SandboxInstanceHandle {
            provider_kind: SandboxProviderKind::LocalVm,
            provider_ref: name,
            bot_id: bot_id.to_owned(),
            endpoint_url: None,
            workspace_revision,
        })
    }

    async fn wake(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let status = Command::new(&self.config.container_cli_bin)
            .args(["start", &handle.provider_ref])
            .status()
            .await
            .map_err(|e| CoreError::unavailable("local_vm_wake_failed", e.to_string()))?;
        if !status.success() {
            return Err(CoreError::unavailable(
                "local_vm_wake_failed",
                format!(
                    "container start '{}' exited with {status}",
                    handle.provider_ref
                ),
            ));
        }
        Ok(())
    }

    async fn execute_command(
        &self,
        handle: &SandboxInstanceHandle,
        req: &SandboxExecRequest,
    ) -> Result<SandboxExecResponse, CoreError> {
        let out = Command::new(&self.config.container_cli_bin)
            .args(["exec", &handle.provider_ref, "/bin/sh", "-c", &req.command])
            .output()
            .await
            .map_err(|e| CoreError::unavailable("local_vm_exec_failed", e.to_string()))?;
        Ok(SandboxExecResponse {
            status: if out.status.success() {
                "completed".to_owned()
            } else {
                "failed".to_owned()
            },
            shell_id: None,
            exit_code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        })
    }

    async fn fs_op(
        &self,
        handle: &SandboxInstanceHandle,
        op: &SandboxFsOp,
    ) -> Result<SandboxFsResult, CoreError> {
        let base = self.config.workspace_root.join(&handle.bot_id);
        std::fs::create_dir_all(&base)
            .map_err(|e| CoreError::unavailable("local_vm_fs_failed", e.to_string()))?;
        match op {
            SandboxFsOp::ReadFile { path } => {
                let target = safe_join(&base, path)?;
                match std::fs::read(&target) {
                    Ok(bytes) => {
                        if bytes.len() <= MAX_AVATAR_BYTES
                            && let Some(fmt) = sniff_avatar_image(&bytes)
                            && fmt.is_raster()
                        {
                            Ok(SandboxFsResult {
                                ok: true,
                                content: None,
                                content_base64: Some(B64.encode(&bytes)),
                                mime_type: Some(fmt.mime_type().to_owned()),
                                entries: Vec::new(),
                                error: None,
                            })
                        } else {
                            match String::from_utf8(bytes) {
                                Ok(content) => Ok(SandboxFsResult {
                                    ok: true,
                                    content: Some(content),
                                    content_base64: None,
                                    mime_type: None,
                                    entries: Vec::new(),
                                    error: None,
                                }),
                                Err(e) => Ok(SandboxFsResult {
                                    ok: false,
                                    content: None,
                                    content_base64: None,
                                    mime_type: None,
                                    entries: Vec::new(),
                                    error: Some(e.to_string()),
                                }),
                            }
                        }
                    }
                    Err(e) => Ok(SandboxFsResult {
                        ok: false,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: Some(e.to_string()),
                    }),
                }
            }
            SandboxFsOp::WriteFile { path, content } => {
                let target = safe_join(&base, path)?;
                if let Some(p) = target.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                match std::fs::write(&target, content) {
                    Ok(()) => Ok(SandboxFsResult {
                        ok: true,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: None,
                    }),
                    Err(e) => Ok(SandboxFsResult {
                        ok: false,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: Some(e.to_string()),
                    }),
                }
            }
            SandboxFsOp::ListDir { path } => {
                let target = safe_join(&base, path)?;
                let mut entries: Vec<String> = std::fs::read_dir(&target)
                    .map_err(|e| CoreError::unavailable("local_vm_fs_failed", e.to_string()))?
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect();
                entries.sort();
                Ok(SandboxFsResult {
                    ok: true,
                    content: None,
                    content_base64: None,
                    mime_type: None,
                    entries,
                    error: None,
                })
            }
            SandboxFsOp::Mkdir { path } => {
                let target = safe_join(&base, path)?;
                std::fs::create_dir_all(&target)
                    .map_err(|e| CoreError::unavailable("local_vm_fs_failed", e.to_string()))?;
                Ok(SandboxFsResult {
                    ok: true,
                    content: None,
                    content_base64: None,
                    mime_type: None,
                    entries: Vec::new(),
                    error: None,
                })
            }
        }
    }

    async fn read_file_bytes(
        &self,
        handle: &SandboxInstanceHandle,
        path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, CoreError> {
        let base = self.config.workspace_root.join(&handle.bot_id);
        std::fs::create_dir_all(&base)
            .map_err(|e| CoreError::unavailable("local_vm_fs_failed", e.to_string()))?;
        let target = safe_join(&base, path)?;
        let meta = tokio::fs::metadata(&target).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CoreError::not_found(
                    "file_not_found",
                    format!("File '{path}' does not exist in sandbox workspace"),
                )
            } else {
                CoreError::unavailable("local_vm_fs_failed", e.to_string())
            }
        })?;
        if !meta.is_file() {
            return Err(CoreError::validation(
                "invalid_sandbox_file",
                format!("Path '{path}' is not a regular file"),
            ));
        }
        if meta.len() > max_bytes {
            return Err(CoreError::validation(
                "file_too_large",
                format!(
                    "File '{path}' ({} bytes) exceeds the {max_bytes} byte limit",
                    meta.len()
                ),
            ));
        }
        tokio::fs::read(&target)
            .await
            .map_err(|e| CoreError::unavailable("local_vm_fs_failed", e.to_string()))
    }

    async fn write_file_bytes(
        &self,
        handle: &SandboxInstanceHandle,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), CoreError> {
        let base = self.config.workspace_root.join(&handle.bot_id);
        std::fs::create_dir_all(&base)
            .map_err(|e| CoreError::unavailable("local_vm_fs_failed", e.to_string()))?;
        let target = safe_join(&base, path)?;
        if let Some(p) = target.parent() {
            tokio::fs::create_dir_all(p)
                .await
                .map_err(|e| CoreError::unavailable("local_vm_fs_failed", e.to_string()))?;
        }
        tokio::fs::write(&target, bytes)
            .await
            .map_err(|e| CoreError::unavailable("local_vm_fs_failed", e.to_string()))
    }

    async fn browser_call(
        &self,
        handle: &SandboxInstanceHandle,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, CoreError> {
        Ok(json!({
            "provider": "local-vm",
            "vm": handle.provider_ref,
            "tool": tool_name,
            "args": args,
        }))
    }

    async fn suspend(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let _ = Command::new(&self.config.container_cli_bin)
            .args(["stop", &handle.provider_ref])
            .status()
            .await;
        Ok(())
    }

    async fn destroy(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let _ = Command::new(&self.config.container_cli_bin)
            .args(["rm", "-f", &handle.provider_ref])
            .status()
            .await;
        Ok(())
    }
}

fn safe_join(base: &std::path::Path, rel: &str) -> Result<PathBuf, CoreError> {
    // Allow `/workspace` and `/workspace/...` paths because LocalVm mounts the workspace at
    // `/workspace`, matching `botseat-computer` and tool schema examples.
    let normalized = if rel == "/workspace" {
        "."
    } else if let Some(stripped) = rel.strip_prefix("/workspace/") {
        stripped
    } else {
        rel
    };
    let p = std::path::Path::new(normalized);
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(CoreError::validation(
            "path_traversal_denied",
            format!("Unsafe relative path '{rel}'"),
        ));
    }
    Ok(base.join(p))
}

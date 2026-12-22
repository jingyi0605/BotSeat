//! Production reusable outbound relay worker (`HostBridgeWorker`) for Desktop/Mobile hosts.
//!
//! Continuously long-polls `/api/v0/machines/channel/poll`, enforces the `HOST_BRIDGE_PATHS`
//! whitelist via `HostBridgeDispatcher`, executes `/health`, `/v1/capabilities`, `/v1/shell`,
//! `/v1/await-shell`, and `/v1/file-transfer` (streaming `CopyToBox` & `CopyFromBox` with
//! `O_NOFOLLOW` and `256 MiB` limit), and immediately terminates all active shell process trees
//! and in-flight file transfers whenever the relay disconnects or is revoked.
//!
//! Note: Host-side relay dispatch for `/v1/screen/*` (`voice-session`, `sync-frame`, `ax-list`)
//! is intentionally deferred to Task `4.3` when mounting the native desktop shell (`Spec 012`).

use std::path::PathBuf;
use std::sync::Arc;

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    FileTransferDirection, HostScreenCapability, HostShellJobRequest, MAX_HOST_FILE_TRANSFER_BYTES,
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::bridge::{CapabilityDispatchRequest, HostBridgeDispatcher};
use crate::enrollment::{MachineEnrollmentClient, RelayRequestDescriptor};
use crate::file_transfer::{
    HostFileTransferClient, open_read_no_follow, validate_host_transfer_path,
};
use crate::shell_jobs::HostShellJobManager;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileTransferRelayCommand {
    transfer_id: Uuid,
    direction: FileTransferDirection,
    host_path: String,
    #[serde(default)]
    sha256: Option<String>,
}

/// Reusable production host-side relay worker loop that ties together:
/// - `MachineEnrollmentClient` (pure outbound long-poll + body/response + machine-channel file transfer)
/// - `HostBridgeDispatcher` (`HOST_BRIDGE_PATHS` whitelist + capability registry + `NativeActionReceipts`)
/// - `HostShellJobManager` (`setsid` OS process-group shell jobs with revocation kill-tree)
/// - `HostFileTransferClient` (`O_NOFOLLOW` + `256 MiB` streaming `CopyToBox` / `CopyFromBox`)
pub struct HostBridgeWorker {
    client: MachineEnrollmentClient,
    label: String,
    dispatcher: Arc<HostBridgeDispatcher>,
    shell_jobs: HostShellJobManager,
    file_transfer: HostFileTransferClient,
    confined_root: Option<PathBuf>,
    screen_capability: Arc<RwLock<Option<HostScreenCapability>>>,
}

impl HostBridgeWorker {
    pub fn new(
        client: MachineEnrollmentClient,
        machine_id: Uuid,
        label: impl Into<String>,
        dispatcher: Arc<HostBridgeDispatcher>,
    ) -> Self {
        Self {
            client,
            label: label.into(),
            dispatcher,
            shell_jobs: HostShellJobManager::new(machine_id),
            file_transfer: HostFileTransferClient::default(),
            confined_root: None,
            screen_capability: Arc::new(RwLock::new(None)),
        }
    }

    pub fn with_shell_jobs(mut self, shell_jobs: HostShellJobManager) -> Self {
        self.shell_jobs = shell_jobs;
        self
    }

    pub fn with_confined_root(mut self, root: PathBuf) -> Self {
        self.confined_root = Some(root.clone());
        self.file_transfer = HostFileTransferClient::new(Some(root));
        self
    }

    pub fn with_screen_capability(mut self, cap: HostScreenCapability) -> Self {
        self.screen_capability = Arc::new(RwLock::new(Some(cap)));
        self
    }

    pub fn shell_jobs(&self) -> &HostShellJobManager {
        &self.shell_jobs
    }

    /// Run the outbound long-poll loop until `cancel` triggers or the relay disconnects/revokes.
    /// On ANY exit (including auth/revocation error), immediately aborts all active shell jobs and
    /// in-flight file transfer tasks!
    pub async fn run(&self, cancel: CancellationToken) -> Result<(), CoreError> {
        let worker_cancel = cancel.child_token();

        let exit_res: Result<(), CoreError> = loop {
            if worker_cancel.is_cancelled() {
                break Ok(());
            }
            let screen_snap = self.screen_capability.read().await.clone();
            let poll_res = tokio::select! {
                biased;
                _ = worker_cancel.cancelled() => break Ok(()),
                res = self.client.poll(&self.label, screen_snap.as_ref()) => res,
            };

            let batch = match poll_res {
                Ok(b) => b,
                Err(e) => break Err(e),
            };

            for req in batch.requests {
                let req_cancel = self.client.register_active_request(req.id).await;
                let linked_cancel = worker_cancel.child_token();
                // Cancel this task if either server explicitly cancelled it OR worker exits
                let req_cancel_watch = req_cancel.clone();
                let linked_watch = linked_cancel.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = req_cancel_watch.cancelled() => linked_watch.cancel(),
                        _ = linked_watch.cancelled() => {}
                    }
                });

                let client = self.client.clone();
                let dispatcher = Arc::clone(&self.dispatcher);
                let shell_jobs = self.shell_jobs.clone();
                let file_transfer = self.file_transfer.clone();
                let confined_root = self.confined_root.clone();

                tokio::spawn(async move {
                    let outcome = handle_relay_request(
                        &client,
                        &dispatcher,
                        &shell_jobs,
                        &file_transfer,
                        confined_root.as_deref(),
                        &req,
                        linked_cancel,
                    )
                    .await;

                    match outcome {
                        Ok((status, body)) => {
                            let _ = client
                                .submit_response(req.id, status, "application/json", body)
                                .await;
                        }
                        Err(err) => {
                            let status = core_error_to_http_status(&err);
                            let err_body = json!({
                                "error": {
                                    "code": err.code(),
                                    "message": err.message(),
                                }
                            });
                            let _ = client
                                .submit_response(
                                    req.id,
                                    status,
                                    "application/json",
                                    Bytes::from(serde_json::to_vec(&err_body).unwrap_or_default()),
                                )
                                .await;
                        }
                    }
                    client.finish_active_request(req.id).await;
                });
            }
        };

        // Always abort all active host shell process trees & in-flight transfers on exit!
        worker_cancel.cancel();
        let revoked = exit_res.is_err();
        self.shell_jobs.abort_all(revoked).await;
        exit_res
    }
}

async fn handle_relay_request(
    client: &MachineEnrollmentClient,
    dispatcher: &HostBridgeDispatcher,
    shell_jobs: &HostShellJobManager,
    file_transfer: &HostFileTransferClient,
    confined_root: Option<&std::path::Path>,
    req: &RelayRequestDescriptor,
    cancel: CancellationToken,
) -> Result<(u16, Bytes), CoreError> {
    dispatcher.check_path(&req.method, &req.path)?;

    let body_bytes = if req.has_body {
        client.claim_request_body(req.id).await?
    } else {
        Bytes::new()
    };

    let clean_path = req.path.split('?').next().unwrap_or(&req.path);
    match (req.method.to_ascii_uppercase().as_str(), clean_path) {
        ("GET", "/health") => {
            let val = dispatcher.health_payload();
            Ok((
                200,
                Bytes::from(serde_json::to_vec(&val).unwrap_or_default()),
            ))
        }
        ("POST", "/v1/capabilities") => {
            let cap_req: CapabilityDispatchRequest = serde_json::from_slice(&body_bytes)
                .map_err(|e| CoreError::validation("invalid_capability_request", e.to_string()))?;
            let out = dispatcher.dispatch_capability(&cap_req, cancel).await?;
            Ok((
                200,
                Bytes::from(serde_json::to_vec(&out).unwrap_or_default()),
            ))
        }
        ("POST", "/v1/shell") => {
            let v: Value = serde_json::from_slice(&body_bytes)
                .map_err(|e| CoreError::validation("invalid_shell_request", e.to_string()))?;
            let job_id = v["jobId"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .unwrap_or_else(Uuid::now_v7);
            let job_req: HostShellJobRequest = serde_json::from_value(v)
                .map_err(|e| CoreError::validation("invalid_shell_request", e.to_string()))?;
            let view = shell_jobs.spawn_job(job_id, &job_req).await?;
            Ok((
                200,
                Bytes::from(serde_json::to_vec(&view).unwrap_or_default()),
            ))
        }
        ("POST", "/v1/await-shell") => {
            let v: Value = serde_json::from_slice(&body_bytes)
                .map_err(|e| CoreError::validation("invalid_await_shell", e.to_string()))?;
            let job_id = v["jobId"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| {
                    CoreError::validation("invalid_await_shell", "Missing valid jobId")
                })?;
            if v["cancel"].as_bool().unwrap_or(false) {
                let revoked = v["revoked"].as_bool().unwrap_or(false);
                let _ = shell_jobs.cancel_job(job_id, revoked).await?;
                return Ok((
                    200,
                    Bytes::from(
                        serde_json::to_vec(&json!({ "cancelled": true, "jobId": job_id }))
                            .unwrap_or_default(),
                    ),
                ));
            }
            let wait_ms = v["waitMs"].as_u64().unwrap_or(5_000);
            let view = shell_jobs.await_job(job_id, wait_ms).await?;
            Ok((
                200,
                Bytes::from(serde_json::to_vec(&view).unwrap_or_default()),
            ))
        }
        ("POST", "/v1/file-transfer") => {
            let cmd: FileTransferRelayCommand = serde_json::from_slice(&body_bytes)
                .map_err(|e| CoreError::validation("invalid_file_transfer", e.to_string()))?;
            match cmd.direction {
                FileTransferDirection::CopyToBox => {
                    let safe_path = validate_host_transfer_path(
                        std::path::Path::new(&cmd.host_path),
                        confined_root,
                    )?;
                    let (std_file, _len) =
                        open_read_no_follow(&safe_path, MAX_HOST_FILE_TRANSFER_BYTES)?;
                    let completed = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            return Err(CoreError::conflict(
                                "file_transfer_cancelled",
                                "Host upload cancelled or revoked",
                            ));
                        }
                        res = client.upload_file_transfer_stream(cmd.transfer_id, std_file) => res?,
                    };
                    Ok((
                        200,
                        Bytes::from(serde_json::to_vec(&completed).unwrap_or_default()),
                    ))
                }
                FileTransferDirection::CopyFromBox => {
                    let (resp, header_sha) = client
                        .download_file_transfer_response(cmd.transfer_id)
                        .await?;
                    let expected_sha = cmd.sha256.as_deref().or(header_sha.as_deref());
                    let summary = file_transfer
                        .stream_write_to_host(
                            std::path::Path::new(&cmd.host_path),
                            resp.bytes_stream(),
                            expected_sha,
                            &cancel,
                        )
                        .await?;
                    let out = json!({
                        "transferId": cmd.transfer_id,
                        "byteSize": summary.byte_size,
                        "sha256": summary.sha256,
                    });
                    Ok((
                        200,
                        Bytes::from(serde_json::to_vec(&out).unwrap_or_default()),
                    ))
                }
            }
        }
        _ => Err(CoreError::not_found(
            "host_bridge_route_unhandled",
            format!(
                "Route '{} {}' has no handler registered",
                req.method, clean_path
            ),
        )),
    }
}

fn core_error_to_http_status(err: &CoreError) -> u16 {
    match err {
        CoreError::Validation { code, .. } if code == "file_transfer_too_large" => 413,
        CoreError::Validation { .. } => 400,
        CoreError::Unauthorized { .. } => 401,
        CoreError::Forbidden { .. } => 403,
        CoreError::NotFound { .. } => 404,
        CoreError::Conflict { .. } => 409,
        CoreError::Unavailable { .. } => 503,
        _ => 500,
    }
}

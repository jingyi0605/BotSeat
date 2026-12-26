//! Production reusable outbound relay worker (`HostBridgeWorker`) for Desktop/Mobile hosts.
//!
//! Continuously long-polls `/api/v0/machines/channel/poll`, enforces the `HOST_BRIDGE_PATHS`
//! whitelist via `HostBridgeDispatcher`, executes `/health`, `/v1/capabilities`, `/v1/shell`,
//! `/v1/await-shell`, `/v1/file-transfer` (streaming `CopyToBox` & `CopyFromBox` with
//! `O_NOFOLLOW` and `256 MiB` limit), and `/v1/screen/{voice-session,sync-frame,ax-list}` when a
//! `ScreenController` is attached, and immediately terminates all active shell process trees,
//! in-flight file transfers, and screen control sessions whenever the relay disconnects or is revoked.

use std::path::PathBuf;
use std::sync::Arc;

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    FileTransferDirection, HostMessagesCapability, HostScreenCapability, HostShellJobRequest,
    MAX_HOST_FILE_TRANSFER_BYTES,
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
use crate::screen::{AxListRequest, ScreenController, SyncFrameRequest, VoiceSessionRequest};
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
/// - Optional `ScreenController` (`/v1/screen/{voice-session,sync-frame,ax-list}` & disconnect cleanup)
pub struct HostBridgeWorker {
    client: MachineEnrollmentClient,
    label: String,
    dispatcher: Arc<HostBridgeDispatcher>,
    shell_jobs: HostShellJobManager,
    file_transfer: HostFileTransferClient,
    confined_root: Option<PathBuf>,
    screen_capability: Arc<RwLock<Option<HostScreenCapability>>>,
    messages_capability: Arc<RwLock<Option<HostMessagesCapability>>>,
    screen_controller: Option<Arc<ScreenController>>,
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
            messages_capability: Arc::new(RwLock::new(None)),
            screen_controller: None,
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

    pub fn with_screen_capability_handle(
        mut self,
        handle: Arc<RwLock<Option<HostScreenCapability>>>,
    ) -> Self {
        self.screen_capability = handle;
        self
    }

    pub fn with_messages_capability(mut self, cap: HostMessagesCapability) -> Self {
        self.messages_capability = Arc::new(RwLock::new(Some(cap)));
        self
    }

    pub fn with_messages_capability_handle(
        mut self,
        handle: Arc<RwLock<Option<HostMessagesCapability>>>,
    ) -> Self {
        self.messages_capability = handle;
        self
    }

    pub fn with_screen_controller(mut self, controller: Arc<ScreenController>) -> Self {
        self.screen_controller = Some(controller);
        self
    }

    pub fn shell_jobs(&self) -> &HostShellJobManager {
        &self.shell_jobs
    }

    pub fn dispatcher(&self) -> &Arc<HostBridgeDispatcher> {
        &self.dispatcher
    }

    pub fn screen_controller(&self) -> Option<&Arc<ScreenController>> {
        self.screen_controller.as_ref()
    }

    /// Update the live screen capability snapshot reported on polls and heartbeats.
    pub async fn set_screen_capability(&self, cap: Option<HostScreenCapability>) {
        *self.screen_capability.write().await = cap;
    }

    /// Update the live macOS Messages capability snapshot reported on polls and heartbeats.
    pub async fn set_messages_capability(&self, cap: Option<HostMessagesCapability>) {
        *self.messages_capability.write().await = cap;
    }

    /// Immediately send a heartbeat carrying the latest label, screen, and Messages capability state.
    pub async fn report_heartbeat(&self) -> Result<(), CoreError> {
        let screen_snap = self.screen_capability.read().await.clone();
        let messages_snap = self.messages_capability.read().await.clone();
        self.client
            .heartbeat_with_capabilities(&self.label, screen_snap.as_ref(), messages_snap.as_ref())
            .await
    }

    /// Dispatch a single whitelisted host-bridge HTTP operation (shared by both outbound relay
    /// and direct/manual HTTP bridge listeners).
    pub async fn dispatch_http_request(
        &self,
        method: &str,
        path: &str,
        body_bytes: Bytes,
        cancel: CancellationToken,
    ) -> Result<(u16, Bytes), CoreError> {
        dispatch_bridge_operation(
            &self.client,
            &self.dispatcher,
            &self.shell_jobs,
            &self.file_transfer,
            self.screen_controller.as_deref(),
            self.confined_root.as_deref(),
            method,
            path,
            body_bytes,
            cancel,
        )
        .await
    }

    /// Run the outbound long-poll loop until `cancel` triggers or the relay disconnects/revokes.
    /// On ANY exit (including auth/revocation error), immediately aborts all active shell jobs,
    /// in-flight file transfer tasks, and local screen control sessions!
    pub async fn run(&self, cancel: CancellationToken) -> Result<(), CoreError> {
        let worker_cancel = cancel.child_token();

        let exit_res: Result<(), CoreError> = loop {
            if worker_cancel.is_cancelled() {
                break Ok(());
            }
            let screen_snap = self.screen_capability.read().await.clone();
            let messages_snap = self.messages_capability.read().await.clone();
            let poll_res = tokio::select! {
                biased;
                _ = worker_cancel.cancelled() => break Ok(()),
                res = self.client.poll_with_capabilities(
                    &self.label,
                    screen_snap.as_ref(),
                    messages_snap.as_ref(),
                ) => res,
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
                let screen_controller = self.screen_controller.clone();
                let confined_root = self.confined_root.clone();

                tokio::spawn(async move {
                    let outcome = handle_relay_request(
                        &client,
                        &dispatcher,
                        &shell_jobs,
                        &file_transfer,
                        screen_controller.as_deref(),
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

        // Always abort all active host shell process trees, in-flight transfers, and screen sessions on exit!
        worker_cancel.cancel();
        let revoked = exit_res.is_err();
        self.shell_jobs.abort_all(revoked).await;
        if let Some(screen) = &self.screen_controller {
            screen.on_relay_disconnected().await;
        }
        exit_res
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_relay_request(
    client: &MachineEnrollmentClient,
    dispatcher: &HostBridgeDispatcher,
    shell_jobs: &HostShellJobManager,
    file_transfer: &HostFileTransferClient,
    screen_controller: Option<&ScreenController>,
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

    dispatch_bridge_operation(
        client,
        dispatcher,
        shell_jobs,
        file_transfer,
        screen_controller,
        confined_root,
        &req.method,
        &req.path,
        body_bytes,
        cancel,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_bridge_operation(
    client: &MachineEnrollmentClient,
    dispatcher: &HostBridgeDispatcher,
    shell_jobs: &HostShellJobManager,
    file_transfer: &HostFileTransferClient,
    screen_controller: Option<&ScreenController>,
    confined_root: Option<&std::path::Path>,
    method: &str,
    path: &str,
    body_bytes: Bytes,
    cancel: CancellationToken,
) -> Result<(u16, Bytes), CoreError> {
    dispatcher.check_path(method, path)?;

    let clean_path = path.split('?').next().unwrap_or(path);
    match (method.to_ascii_uppercase().as_str(), clean_path) {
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
        (
            "GET" | "POST",
            p @ ("/v1/imessage/permissions"
            | "/v1/imessage/chats"
            | "/v1/imessage/items"
            | "/v1/imessage/search"
            | "/v1/imessage/activity"
            | "/v1/imessage/attachment"
            | "/v1/imessage/send"
            | "/v1/contacts/find"),
        ) => {
            let tool = match p {
                "/v1/imessage/permissions" => "CheckIMessagePermissions",
                "/v1/imessage/chats" => "FindIMessageChats",
                "/v1/imessage/items" => "ChatItems",
                "/v1/imessage/search" => "SearchIMessages",
                "/v1/imessage/activity" => "IMessageActivity",
                "/v1/imessage/attachment" => "FetchIMessageAttachment",
                "/v1/imessage/send" => "SendIMessage",
                "/v1/contacts/find" => "FindContacts",
                _ => unreachable!(),
            };
            let arguments: Value = if body_bytes.is_empty() {
                json!({})
            } else {
                serde_json::from_slice(&body_bytes).map_err(|e| {
                    CoreError::validation("invalid_capability_request", e.to_string())
                })?
            };
            let call_id = arguments
                .get("callId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("bridge-{}", Uuid::now_v7().simple()));
            let bot_id = arguments
                .get("botId")
                .and_then(Value::as_str)
                .unwrap_or("direct-bridge")
                .to_owned();
            let cap_req = CapabilityDispatchRequest {
                tool: tool.to_owned(),
                bot_id,
                call_id,
                machine_id: None,
                arguments,
                idempotent_side_effect: false,
            };
            let out = dispatcher.dispatch_capability(&cap_req, cancel).await?;
            Ok((
                200,
                Bytes::from(serde_json::to_vec(&out).unwrap_or_default()),
            ))
        }
        ("POST", "/v1/screen/voice-session") => {
            let screen = screen_controller.ok_or_else(|| {
                CoreError::forbidden(
                    "screen_space_unsupported",
                    "Local screen control is unavailable on this host session",
                )
            })?;
            let req: VoiceSessionRequest = serde_json::from_slice(&body_bytes)
                .map_err(|e| CoreError::validation("invalid_arguments", e.to_string()))?;
            let out = screen.handle_voice_session(&req).await?;
            Ok((
                200,
                Bytes::from(serde_json::to_vec(&out).unwrap_or_default()),
            ))
        }
        ("POST", "/v1/screen/sync-frame") => {
            let screen = screen_controller.ok_or_else(|| {
                CoreError::forbidden(
                    "screen_space_unsupported",
                    "Local screen control is unavailable on this host session",
                )
            })?;
            let req: SyncFrameRequest = serde_json::from_slice(&body_bytes)
                .map_err(|e| CoreError::validation("invalid_arguments", e.to_string()))?;
            let out = screen.handle_sync_frame(&req).await?;
            Ok((
                200,
                Bytes::from(serde_json::to_vec(&out).unwrap_or_default()),
            ))
        }
        ("POST", "/v1/screen/ax-list") => {
            let screen = screen_controller.ok_or_else(|| {
                CoreError::forbidden(
                    "screen_space_unsupported",
                    "Local screen control is unavailable on this host session",
                )
            })?;
            let req: AxListRequest = serde_json::from_slice(&body_bytes)
                .map_err(|e| CoreError::validation("invalid_arguments", e.to_string()))?;
            let out = screen.handle_ax_list(&req).await?;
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
                method, clean_path
            ),
        )),
    }
}

pub fn core_error_to_http_status(err: &CoreError) -> u16 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{FakeHostScreenPlatform, ScreenControllerConfig};
    use botseat_core::host_bridge::ScreenSessionState;

    #[tokio::test]
    async fn worker_dispatches_screen_voice_sync_and_ax_list_routes() {
        let fake = Arc::new(FakeHostScreenPlatform::default());
        let controller = Arc::new(ScreenController::new(
            ScreenControllerConfig::new("machine-1", "Test Mac"),
            fake.clone(),
        ));
        controller.set_screen_enabled(true).await;

        let mut dispatcher = HostBridgeDispatcher::new();
        dispatcher.register_capability("HostScreen", controller.clone());

        let client = MachineEnrollmentClient::new("http://127.0.0.1:9").unwrap();
        let worker =
            HostBridgeWorker::new(client, Uuid::now_v7(), "Test Mac", Arc::new(dispatcher))
                .with_screen_controller(controller.clone());

        let (status, body) = worker
            .dispatch_http_request(
                "POST",
                "/v1/screen/voice-session",
                Bytes::from(
                    serde_json::to_vec(&json!({
                        "voiceSessionId": "vs-1",
                        "action": "start"
                    }))
                    .unwrap(),
                ),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(status, 200);
        let vs: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(vs["ok"], true);
        let auth_epoch = vs["authEpoch"].as_u64().unwrap();
        assert_eq!(controller.session_state().await, ScreenSessionState::Active);

        use crate::screen::HostScreenPlatform;
        let display_id = fake.list_displays().await.unwrap()[0].id.clone();

        let (status, sync_body) = worker
            .dispatch_http_request(
                "POST",
                "/v1/screen/sync-frame",
                Bytes::from(
                    serde_json::to_vec(&json!({
                        "botId": "bot-1",
                        "frameSeq": 7,
                        "display": display_id,
                        "width": 1280,
                        "height": 800,
                        "voiceSessionId": "vs-1",
                        "voiceAuthEpoch": auth_epoch
                    }))
                    .unwrap(),
                ),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(status, 200);
        let synced: Value = serde_json::from_slice(&sync_body).unwrap();
        assert_eq!(synced["ok"], true);

        let (status, ax_body) = worker
            .dispatch_http_request(
                "POST",
                "/v1/screen/ax-list",
                Bytes::from(
                    serde_json::to_vec(&json!({
                        "voiceSessionId": "vs-1",
                        "voiceAuthEpoch": auth_epoch,
                        "maxItems": 20
                    }))
                    .unwrap(),
                ),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(status, 200);
        let ax: Value = serde_json::from_slice(&ax_body).unwrap();
        assert!(ax["items"].is_array());
        assert!(ax["runningApps"].is_array());
    }
}

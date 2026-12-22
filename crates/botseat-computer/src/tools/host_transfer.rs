//! Virtual computer client helpers for `FP-098`:
//! - `ListMachines` (`GET /api/internal/machines/observe`)
//! - `host/jobs` (`POST/GET/DELETE /api/internal/machines/:id/host/jobs`)
//! - `CopyToBox` & `CopyFromBox` streaming transfers enforcing `256 MiB` single-file cap.

use std::path::Path;
use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    FileTransferCompleteResponse, FileTransferInitRequest, FileTransferInitResponse,
    HostMachineObserveItem, HostShellJobRequest, HostShellJobView, MAX_HOST_FILE_TRANSFER_BYTES,
};
use reqwest::Client;
use serde_json::Value;
use uuid::Uuid;

/// Client used by `botseat-computer` tools to interact with the server's internal host bridge APIs.
#[derive(Clone)]
pub struct HostBridgeInternalClient {
    server_url: String,
    control_token: String,
    http: Client,
    /// Dedicated streaming HTTP client for `<= 256 MiB` transfers (connect + per-read timeouts,
    /// decoupled from control-plane request timeout so large transfers never hit a 60s total cap).
    transfer_http: Client,
}

impl HostBridgeInternalClient {
    pub fn new(server_url: impl Into<String>, control_token: impl Into<String>) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| Client::new());
        let transfer_http = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            server_url: server_url.into().trim_end_matches('/').to_owned(),
            control_token: control_token.into(),
            http,
            transfer_http,
        }
    }

    /// `ListMachines`: fetch visible host machines and their `allowHostShell`/`allowFileTransfer`/`allowBrowserEgress` flags.
    pub async fn list_machines(
        &self,
        owner_user_id: Option<&str>,
        scope_type: Option<&str>,
        scope_id: Option<&str>,
    ) -> Result<Vec<HostMachineObserveItem>, CoreError> {
        let mut url = format!("{}/api/internal/machines/observe", self.server_url);
        let mut qs = Vec::new();
        if let Some(u) = owner_user_id {
            qs.push(format!("ownerUserId={u}"));
        }
        if let Some(st) = scope_type {
            qs.push(format!("scopeType={st}"));
        }
        if let Some(sid) = scope_id {
            qs.push(format!("scopeId={sid}"));
        }
        if !qs.is_empty() {
            url.push('?');
            url.push_str(&qs.join("&"));
        }
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.control_token)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("list_machines_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::forbidden(
                "list_machines_rejected",
                format!("ListMachines returned {}", resp.status()),
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("list_machines_parse", e.to_string()))?;
        serde_json::from_value(body["machines"].clone())
            .map_err(|e| CoreError::unavailable("list_machines_parse", e.to_string()))
    }

    pub async fn start_host_shell(
        &self,
        machine_id: Uuid,
        req: &HostShellJobRequest,
    ) -> Result<HostShellJobView, CoreError> {
        let url = format!(
            "{}/api/internal/machines/{machine_id}/host/jobs",
            self.server_url
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.control_token)
            .json(req)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("host_shell_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::forbidden(
                "env_host_machine_unauthorized",
                format!("Host shell rejected ({status}): {text}"),
            ));
        }
        resp.json::<HostShellJobView>()
            .await
            .map_err(|e| CoreError::unavailable("host_shell_parse", e.to_string()))
    }

    pub async fn await_host_shell(
        &self,
        machine_id: Uuid,
        job_id: Uuid,
        wait_ms: u64,
    ) -> Result<HostShellJobView, CoreError> {
        let url = format!(
            "{}/api/internal/machines/{machine_id}/host/jobs/{job_id}?waitMs={wait_ms}",
            self.server_url
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.control_token)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("await_shell_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::unavailable(
                "await_shell_failed",
                format!("Await shell failed ({status}): {text}"),
            ));
        }
        resp.json::<HostShellJobView>()
            .await
            .map_err(|e| CoreError::unavailable("await_shell_parse", e.to_string()))
    }

    /// Initiate a `CopyToBox` or `CopyFromBox` transfer, pre-checking the `256 MiB` hard ceiling.
    pub async fn init_file_transfer(
        &self,
        machine_id: Uuid,
        req: &FileTransferInitRequest,
    ) -> Result<FileTransferInitResponse, CoreError> {
        if req.byte_size > MAX_HOST_FILE_TRANSFER_BYTES {
            return Err(CoreError::validation(
                "file_transfer_too_large",
                format!("File size {} exceeds 256 MiB limit", req.byte_size),
            ));
        }
        req.validate()?;
        let url = format!(
            "{}/api/internal/machines/{machine_id}/bridge/v1/file-transfer",
            self.server_url
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.control_token)
            .json(req)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_init_failed", e.to_string()))?;
        if resp.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
            return Err(CoreError::validation(
                "file_transfer_too_large",
                "Server rejected transfer: exceeds 256 MiB hard limit",
            ));
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::forbidden(
                "env_host_machine_unauthorized",
                format!("File transfer init rejected ({status}): {text}"),
            ));
        }
        resp.json::<FileTransferInitResponse>()
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_parse", e.to_string()))
    }

    /// Stream a local box file (`<= 256 MiB`) up to the server's staging endpoint (`CopyFromBox`).
    pub async fn upload_box_file_streaming(
        &self,
        machine_id: Uuid,
        transfer_id: Uuid,
        box_file_path: &Path,
    ) -> Result<FileTransferCompleteResponse, CoreError> {
        let meta = tokio::fs::metadata(box_file_path)
            .await
            .map_err(|e| CoreError::validation("file_transfer_path_invalid", e.to_string()))?;
        if meta.len() > MAX_HOST_FILE_TRANSFER_BYTES {
            return Err(CoreError::validation(
                "file_transfer_too_large",
                format!("Box file exceeds 256 MiB limit ({} bytes)", meta.len()),
            ));
        }
        let file = tokio::fs::File::open(box_file_path)
            .await
            .map_err(|e| CoreError::validation("file_transfer_path_invalid", e.to_string()))?;
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(
            file,
            64 * 1024,
        ));
        let url = format!(
            "{}/api/internal/machines/{machine_id}/bridge/v1/file-transfer/{transfer_id}",
            self.server_url
        );
        let resp = self
            .transfer_http
            .put(&url)
            .bearer_auth(&self.control_token)
            .body(body)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_upload_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::conflict(
                "file_transfer_failed",
                format!("Upload failed ({status}): {text}"),
            ));
        }
        resp.json::<FileTransferCompleteResponse>()
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_parse", e.to_string()))
    }

    /// Stream a staged host file (`<= 256 MiB`) down from the server into a local box path
    /// (`CopyToBox`), verifying `x-botseat-sha256` and atomically renaming from `.part`.
    pub async fn download_box_file_streaming(
        &self,
        machine_id: Uuid,
        transfer_id: Uuid,
        box_dest_path: &Path,
    ) -> Result<FileTransferCompleteResponse, CoreError> {
        use futures_util::StreamExt;
        use sha2::{Digest, Sha256};
        use tokio::io::AsyncWriteExt;

        let parent = box_dest_path.parent().ok_or_else(|| {
            CoreError::validation("file_transfer_path_invalid", "Box path has no parent")
        })?;
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_io", e.to_string()))?;

        let url = format!(
            "{}/api/internal/machines/{machine_id}/bridge/v1/file-transfer/{transfer_id}",
            self.server_url
        );
        let resp = self
            .transfer_http
            .get(&url)
            .bearer_auth(&self.control_token)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_download_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::conflict(
                "file_transfer_failed",
                format!("Download failed ({status}): {text}"),
            ));
        }

        let expected_sha = resp
            .headers()
            .get("x-botseat-sha256")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        let part_path = parent.join(format!(".botseat-box-{}.part", Uuid::new_v4()));
        let mut file = tokio::fs::File::create(&part_path)
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_io", e.to_string()))?;

        let mut stream = resp.bytes_stream();
        let mut hasher = Sha256::new();
        let mut total = 0u64;

        let write_res: Result<(), CoreError> = async {
            while let Some(chunk_res) = stream.next().await {
                let chunk = chunk_res.map_err(|e| {
                    CoreError::unavailable("file_transfer_io", format!("Download stream: {e}"))
                })?;
                total = total.saturating_add(chunk.len() as u64);
                if total > MAX_HOST_FILE_TRANSFER_BYTES {
                    return Err(CoreError::validation(
                        "file_transfer_too_large",
                        format!(
                            "Download exceeded {} bytes (256 MiB)",
                            MAX_HOST_FILE_TRANSFER_BYTES
                        ),
                    ));
                }
                hasher.update(&chunk);
                file.write_all(&chunk)
                    .await
                    .map_err(|e| CoreError::unavailable("file_transfer_io", e.to_string()))?;
            }
            file.flush()
                .await
                .map_err(|e| CoreError::unavailable("file_transfer_io", e.to_string()))?;
            Ok(())
        }
        .await;

        drop(file);
        if let Err(err) = write_res {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(err);
        }

        let actual_sha = hex::encode(hasher.finalize());
        if let Some(exp) = expected_sha
            && !exp.eq_ignore_ascii_case(&actual_sha)
        {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(CoreError::validation(
                "file_transfer_checksum_mismatch",
                format!("SHA-256 mismatch: expected {exp}, got {actual_sha}"),
            ));
        }

        if let Err(e) = tokio::fs::rename(&part_path, box_dest_path).await {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(CoreError::unavailable("file_transfer_io", e.to_string()));
        }

        Ok(FileTransferCompleteResponse {
            transfer_id,
            byte_size: total,
            sha256: actual_sha,
        })
    }
}

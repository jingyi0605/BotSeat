//! Server-side tracker for `FP-098` host Shell jobs (`host/jobs`) and `256 MiB` streaming
//! file transfers (`CopyToBox` / `CopyFromBox`), ensuring immediate cascade revocation kills
//! running jobs via relay cancellation and cleans up in-flight staged `.part` files with zero
//! whole-file memory buffering.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::host_bridge::{FileTransferDirection, MAX_HOST_FILE_TRANSFER_BYTES};
use futures_util::{Stream, StreamExt};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, Notify};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::host_bridge::relay::MachineRelay;

#[derive(Debug, Clone)]
pub struct TrackedHostJob {
    pub job_id: Uuid,
    pub machine_id: Uuid,
    pub relay_request_id: Option<Uuid>,
    pub revoked: bool,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
pub struct CreateTransferInput {
    pub machine_id: Uuid,
    pub direction: FileTransferDirection,
    pub host_path: String,
    pub box_path: String,
    pub declared_bytes: u64,
    pub expected_sha256: Option<String>,
    pub scope_type: Option<String>,
    pub scope_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TransferMeta {
    pub transfer_id: Uuid,
    pub machine_id: Uuid,
    pub direction: FileTransferDirection,
    pub host_path: String,
    pub box_path: String,
    pub declared_bytes: u64,
    pub expected_sha256: Option<String>,
    pub scope_type: Option<String>,
    pub scope_id: Option<String>,
}

#[derive(Debug)]
pub struct StagedFileTransfer {
    pub transfer_id: Uuid,
    pub machine_id: Uuid,
    pub direction: FileTransferDirection,
    pub host_path: String,
    pub box_path: String,
    pub declared_bytes: u64,
    pub expected_sha256: Option<String>,
    pub scope_type: Option<String>,
    pub scope_id: Option<String>,
    pub relay_request_id: Option<Uuid>,
    pub actual_bytes: u64,
    pub sha256: Option<String>,
    pub staging_path: PathBuf,
    pub completed: bool,
    pub cancel: CancellationToken,
    pub ready_notify: Arc<Notify>,
}

impl Drop for StagedFileTransfer {
    fn drop(&mut self) {
        if !self.staging_path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.staging_path);
        }
    }
}

/// Coordinates active `FP-098` host Shell jobs and 256 MiB disk-staged file transfers.
pub struct HostJobsAndTransferTracker {
    jobs: Mutex<HashMap<Uuid, TrackedHostJob>>,
    transfers: Mutex<HashMap<Uuid, StagedFileTransfer>>,
}

impl Default for HostJobsAndTransferTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl HostJobsAndTransferTracker {
    pub fn new() -> Self {
        Self {
            jobs: Mutex::new(HashMap::new()),
            transfers: Mutex::new(HashMap::new()),
        }
    }

    pub async fn register_job(
        &self,
        job_id: Uuid,
        machine_id: Uuid,
        relay_request_id: Option<Uuid>,
    ) {
        self.jobs.lock().await.insert(
            job_id,
            TrackedHostJob {
                job_id,
                machine_id,
                relay_request_id,
                revoked: false,
                cancelled: false,
            },
        );
    }

    pub async fn set_job_relay_request_id(&self, job_id: Uuid, relay_request_id: Uuid) {
        if let Some(j) = self.jobs.lock().await.get_mut(&job_id) {
            j.relay_request_id = Some(relay_request_id);
        }
    }

    pub async fn get_job(&self, job_id: Uuid) -> Option<TrackedHostJob> {
        self.jobs.lock().await.get(&job_id).cloned()
    }

    pub async fn mark_job_cancelled(
        &self,
        machine_id: Uuid,
        job_id: Uuid,
        revoked: bool,
    ) -> Option<TrackedHostJob> {
        let mut map = self.jobs.lock().await;
        if let Some(j) = map.get_mut(&job_id) {
            if j.machine_id != machine_id {
                return None;
            }
            j.cancelled = true;
            if revoked {
                j.revoked = true;
            }
            return Some(j.clone());
        }
        None
    }

    /// Initialize a `<= 256 MiB` streaming file transfer slot with a private staging file path.
    pub async fn create_transfer(&self, input: CreateTransferInput) -> Result<Uuid, CoreError> {
        if input.declared_bytes > MAX_HOST_FILE_TRANSFER_BYTES {
            return Err(CoreError::validation(
                "file_transfer_too_large",
                format!(
                    "Declared size {} exceeds maximum {} bytes (256 MiB)",
                    input.declared_bytes, MAX_HOST_FILE_TRANSFER_BYTES
                ),
            ));
        }

        let staging_dir = std::env::temp_dir().join("botseat-host-transfers");
        fs::create_dir_all(&staging_dir).map_err(|e| {
            CoreError::unavailable("file_transfer_io", format!("Create staging dir: {e}"))
        })?;
        let transfer_id = Uuid::now_v7();
        let staging_path = staging_dir.join(format!("{transfer_id}.part"));

        let slot = StagedFileTransfer {
            transfer_id,
            machine_id: input.machine_id,
            direction: input.direction,
            host_path: input.host_path,
            box_path: input.box_path,
            declared_bytes: input.declared_bytes,
            expected_sha256: input.expected_sha256,
            scope_type: input.scope_type,
            scope_id: input.scope_id,
            relay_request_id: None,
            actual_bytes: 0,
            sha256: None,
            staging_path,
            completed: false,
            cancel: CancellationToken::new(),
            ready_notify: Arc::new(Notify::new()),
        };
        self.transfers.lock().await.insert(transfer_id, slot);
        Ok(transfer_id)
    }

    pub async fn get_transfer_meta(&self, transfer_id: Uuid) -> Option<TransferMeta> {
        let map = self.transfers.lock().await;
        map.get(&transfer_id).map(|s| TransferMeta {
            transfer_id: s.transfer_id,
            machine_id: s.machine_id,
            direction: s.direction,
            host_path: s.host_path.clone(),
            box_path: s.box_path.clone(),
            declared_bytes: s.declared_bytes,
            expected_sha256: s.expected_sha256.clone(),
            scope_type: s.scope_type.clone(),
            scope_id: s.scope_id.clone(),
        })
    }

    pub async fn set_transfer_relay_request_id(&self, transfer_id: Uuid, relay_request_id: Uuid) {
        if let Some(slot) = self.transfers.lock().await.get_mut(&transfer_id) {
            slot.relay_request_id = Some(relay_request_id);
        }
    }

    /// Mark an in-flight transfer as failed/cancelled and immediately wake any waiting downloader.
    pub async fn fail_transfer(&self, transfer_id: Uuid) {
        if let Some(slot) = self.transfers.lock().await.remove(&transfer_id) {
            slot.cancel.cancel();
            slot.ready_notify.notify_waiters();
        }
    }

    /// Stream incoming HTTP body chunks straight to private `.part` staging disk without ever
    /// buffering the entire file in memory. Enforces the `256 MiB` hard cap and aborts immediately
    /// (deleting `.part`) on revocation or size overflow.
    pub async fn write_transfer_stream<S, E>(
        &self,
        machine_id: Uuid,
        transfer_id: Uuid,
        mut stream: S,
    ) -> Result<(u64, String), CoreError>
    where
        S: Stream<Item = Result<bytes::Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        let (staging_path, cancel) = {
            let map = self.transfers.lock().await;
            let slot = map.get(&transfer_id).ok_or_else(|| {
                CoreError::not_found("file_transfer_not_found", "File transfer slot not found")
            })?;
            if slot.machine_id != machine_id {
                return Err(CoreError::forbidden(
                    "file_transfer_not_allowed",
                    "Transfer belongs to a different machine",
                ));
            }
            if slot.cancel.is_cancelled() {
                return Err(CoreError::conflict(
                    "file_transfer_cancelled",
                    "File transfer was revoked or cancelled",
                ));
            }
            (slot.staging_path.clone(), slot.cancel.clone())
        };

        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let std_file = opts.open(&staging_path).map_err(|e| {
            CoreError::unavailable("file_transfer_io", format!("Open staging file: {e}"))
        })?;
        let mut file = tokio::fs::File::from_std(std_file);
        let mut hasher = Sha256::new();
        let mut total = 0u64;

        let res: Result<(), CoreError> = async {
            loop {
                let next_chunk = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        return Err(CoreError::conflict(
                            "file_transfer_cancelled",
                            "File transfer aborted due to grant revocation or cancellation",
                        ));
                    }
                    item = stream.next() => item,
                };
                let Some(chunk_res) = next_chunk else {
                    break;
                };
                let chunk = chunk_res.map_err(|e| {
                    CoreError::unavailable("file_transfer_io", format!("Stream read error: {e}"))
                })?;
                total = total.saturating_add(chunk.len() as u64);
                if total > MAX_HOST_FILE_TRANSFER_BYTES {
                    return Err(CoreError::validation(
                        "file_transfer_too_large",
                        format!(
                            "Upload stream exceeded {} bytes (256 MiB) hard limit",
                            MAX_HOST_FILE_TRANSFER_BYTES
                        ),
                    ));
                }
                hasher.update(&chunk);
                file.write_all(&chunk).await.map_err(|e| {
                    CoreError::unavailable("file_transfer_io", format!("Write staging file: {e}"))
                })?;
            }
            file.flush().await.map_err(|e| {
                CoreError::unavailable("file_transfer_io", format!("Flush staging file: {e}"))
            })?;
            Ok(())
        }
        .await;

        drop(file);

        if let Err(err) = res {
            let _ = fs::remove_file(&staging_path);
            if let Some(removed) = self.transfers.lock().await.remove(&transfer_id) {
                removed.cancel.cancel();
                removed.ready_notify.notify_waiters();
            }
            return Err(err);
        }

        let sha256 = hex::encode(hasher.finalize());
        let mut map = self.transfers.lock().await;
        let Some(slot) = map.get_mut(&transfer_id) else {
            let _ = fs::remove_file(&staging_path);
            return Err(CoreError::conflict(
                "file_transfer_cancelled",
                "Transfer slot removed due to revocation",
            ));
        };
        if slot.cancel.is_cancelled() {
            if let Some(removed) = map.remove(&transfer_id) {
                removed.ready_notify.notify_waiters();
            }
            return Err(CoreError::conflict(
                "file_transfer_cancelled",
                "Transfer revoked before completion",
            ));
        }
        slot.actual_bytes = total;
        slot.sha256 = Some(sha256.clone());
        slot.completed = true;
        slot.ready_notify.notify_waiters();
        Ok((total, sha256))
    }

    /// Wait up to `wait_timeout` for an in-flight upload (e.g., host `CopyToBox`) to finish
    /// staging, then take ownership of the staged file for streaming download.
    pub async fn wait_and_take_completed_transfer(
        &self,
        machine_id: Uuid,
        transfer_id: Uuid,
        wait_timeout: Duration,
    ) -> Result<(PathBuf, u64, String), CoreError> {
        let deadline = tokio::time::Instant::now() + wait_timeout;
        loop {
            let (notify, cancel) = {
                let mut map = self.transfers.lock().await;
                let Some(slot) = map.get(&transfer_id) else {
                    return Err(CoreError::not_found(
                        "file_transfer_not_found",
                        "File transfer not found",
                    ));
                };
                if slot.machine_id != machine_id {
                    return Err(CoreError::forbidden(
                        "file_transfer_not_allowed",
                        "Transfer belongs to a different machine",
                    ));
                }
                if slot.cancel.is_cancelled() {
                    return Err(CoreError::conflict(
                        "file_transfer_cancelled",
                        "Transfer was revoked or cancelled",
                    ));
                }
                if slot.completed {
                    let path = slot.staging_path.clone();
                    let size = slot.actual_bytes;
                    let sha = slot.sha256.clone().unwrap_or_default();
                    if let Some(mut removed) = map.remove(&transfer_id) {
                        removed.staging_path = PathBuf::new();
                    }
                    return Ok((path, size, sha));
                }
                (Arc::clone(&slot.ready_notify), slot.cancel.clone())
            };

            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(CoreError::conflict(
                    "file_transfer_not_ready",
                    "Timed out waiting for file transfer upload to complete",
                ));
            }
            let remaining = deadline - now;
            let notified = notify.notified();
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(CoreError::conflict(
                        "file_transfer_cancelled",
                        "Transfer was revoked or cancelled while waiting",
                    ));
                }
                _ = tokio::time::timeout(remaining, notified) => {}
            }
        }
    }

    /// Take the staged file path and metadata for streaming download (caller cleans up file after
    /// streaming completes).
    pub async fn take_completed_transfer(
        &self,
        machine_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<(PathBuf, u64, String), CoreError> {
        let mut map = self.transfers.lock().await;
        let Some(slot) = map.get(&transfer_id) else {
            return Err(CoreError::not_found(
                "file_transfer_not_found",
                "File transfer not found",
            ));
        };
        if slot.machine_id != machine_id {
            return Err(CoreError::forbidden(
                "file_transfer_not_allowed",
                "Transfer belongs to a different machine",
            ));
        }
        if !slot.completed || slot.cancel.is_cancelled() {
            return Err(CoreError::conflict(
                "file_transfer_not_ready",
                "Transfer is not completed or has been cancelled",
            ));
        }
        let path = slot.staging_path.clone();
        let size = slot.actual_bytes;
        let sha = slot.sha256.clone().unwrap_or_default();
        // Move ownership of the file out by replacing staging_path with a non-existent path before
        // dropping `slot` so caller can stream-read and unlink cleanly afterwards.
        if let Some(mut removed) = map.remove(&transfer_id) {
            removed.staging_path = PathBuf::new();
        }
        Ok((path, size, sha))
    }

    /// Immediately abort EVERY active host Shell job and in-flight file transfer for `machine_id`,
    /// signalling the host relay to kill child process trees and unlinking all `.part` files!
    pub async fn abort_all_for_machine(&self, machine_id: Uuid, relay: &MachineRelay) {
        let job_relay_ids: Vec<Uuid> = {
            let mut jobs = self.jobs.lock().await;
            let mut ids = Vec::new();
            for j in jobs.values_mut() {
                if j.machine_id == machine_id {
                    j.revoked = true;
                    j.cancelled = true;
                    if let Some(rid) = j.relay_request_id {
                        ids.push(rid);
                    }
                }
            }
            ids
        };
        for rid in job_relay_ids {
            relay.cancel_request(machine_id, rid).await;
        }

        let transfer_relay_ids: Vec<Uuid> = {
            let mut transfers = self.transfers.lock().await;
            let target_ids: Vec<Uuid> = transfers
                .iter()
                .filter(|(_, t)| t.machine_id == machine_id)
                .map(|(id, _)| *id)
                .collect();
            let mut relay_ids = Vec::new();
            for tid in target_ids {
                if let Some(t) = transfers.remove(&tid) {
                    if let Some(rid) = t.relay_request_id {
                        relay_ids.push(rid);
                    }
                    t.cancel.cancel();
                    t.ready_notify.notify_waiters();
                    // Drop removes `.part` staging file immediately!
                }
            }
            relay_ids
        };
        for rid in transfer_relay_ids {
            relay.cancel_request(machine_id, rid).await;
        }
    }

    pub async fn active_transfer_count(&self, machine_id: Uuid) -> usize {
        self.transfers
            .lock()
            .await
            .values()
            .filter(|t| t.machine_id == machine_id)
            .count()
    }
}

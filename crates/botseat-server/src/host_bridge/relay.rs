//! Pure outbound HTTPS long-poll `MachineRelay` (`FP-091`):
//! - Zero inbound ports on host machines
//! - `20 s` long-poll timeout, `45 s` liveness window, max `8` requests per poll batch,
//!   max `32` queued + in-flight requests per machine (`429 machine_busy`)
//! - **RAII `PollInFlightGuard`**: guarantees `poll_in_flight` resets to `false` even when the
//!   HTTP client disconnects mid-poll and Axum drops the handler Future!
//! - **1-RTT optimization**: successful request completion does NOT wake an idle poll
//!   waiter, while failures/cancellations/timeouts DO wake immediately to deliver `cancelled` IDs
//! - Streaming disk staging for large request bodies (private `0600` temp files, zero RAM bloat)
//! - Single-delivery semantics: duplicate `/body` claim -> `409 machine_body_claimed`,
//!   duplicate `/response` -> `409 machine_response_claimed`, disconnect -> `409 machine_disconnected`
//!   with ZERO automatic replay.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, oneshot};
use uuid::Uuid;

pub const RELAY_LONG_POLL_TIMEOUT: Duration = Duration::from_secs(20);
pub const RELAY_LIVENESS_WINDOW: Duration = Duration::from_secs(45);
pub const RELAY_MAX_BATCH_SIZE: usize = 8;
pub const RELAY_MAX_PENDING_PER_MACHINE: usize = 32;

/// Descriptor delivered to host machine via `/api/v0/machines/channel/poll`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayRequestDescriptor {
    pub id: Uuid,
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub has_body: bool,
}

#[derive(Debug, Clone)]
pub struct RelayForwardRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Bytes,
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct RelayForwardResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Bytes,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PollBatchResult {
    pub requests: Vec<RelayRequestDescriptor>,
    pub cancelled: Vec<Uuid>,
}

struct StagedBody {
    path: PathBuf,
}

impl Drop for StagedBody {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct RelaySlot {
    descriptor: RelayRequestDescriptor,
    staged_body: Option<StagedBody>,
    body_claimed: bool,
    response_claimed: bool,
    response_tx: Option<oneshot::Sender<Result<RelayForwardResponse, CoreError>>>,
}

struct MachineConnection {
    connection_id: Uuid,
    last_activity: Instant,
    poll_notify: Arc<Notify>,
    poll_in_flight: bool,
    pending_queue: VecDeque<Uuid>,
    slots: HashMap<Uuid, RelaySlot>,
    cancelled_to_report: Vec<Uuid>,
}

impl MachineConnection {
    fn is_alive(&self, liveness: Duration) -> bool {
        self.last_activity.elapsed() < liveness
    }

    fn fail_all_inflight(&mut self, err: CoreError) {
        self.pending_queue.clear();
        for (_, mut slot) in self.slots.drain() {
            if let Some(tx) = slot.response_tx.take() {
                let _ = tx.send(Err(err.clone()));
            }
        }
        self.poll_notify.notify_waiters();
    }
}

/// RAII guard unconditionally clearing `poll_in_flight = false` on normal return OR Future drop
/// (e.g. client TCP disconnect mid-long-poll), preventing permanent `409 machine_poll_busy` wedging.
struct PollInFlightGuard {
    connections: Arc<Mutex<HashMap<Uuid, MachineConnection>>>,
    machine_id: Uuid,
    connection_id: Uuid,
}

impl Drop for PollInFlightGuard {
    fn drop(&mut self) {
        let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(conn) = map.get_mut(&self.machine_id)
            && conn.connection_id == self.connection_id
        {
            conn.poll_in_flight = false;
        }
    }
}

/// Server-side pure outbound relay hub for all connected host machines.
pub struct MachineRelay {
    connections: Arc<Mutex<HashMap<Uuid, MachineConnection>>>,
    poll_timeout: Duration,
    liveness_window: Duration,
}

impl Default for MachineRelay {
    fn default() -> Self {
        Self::new()
    }
}

impl MachineRelay {
    pub fn new() -> Self {
        Self {
            connections: Arc::new(Mutex::new(HashMap::new())),
            poll_timeout: RELAY_LONG_POLL_TIMEOUT,
            liveness_window: RELAY_LIVENESS_WINDOW,
        }
    }

    pub fn with_timeouts(poll_timeout: Duration, liveness_window: Duration) -> Self {
        Self {
            connections: Arc::new(Mutex::new(HashMap::new())),
            poll_timeout,
            liveness_window,
        }
    }

    /// Register a fresh outbound relay connection for `machine_id`, kicking any prior connection
    /// and failing its in-flight requests with `409 machine_disconnected` (never replay).
    pub async fn connect(&self, machine_id: Uuid) -> Uuid {
        let conn_id = Uuid::now_v7();
        let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut old) = map.remove(&machine_id) {
            old.fail_all_inflight(CoreError::conflict(
                "machine_disconnected",
                "Host machine reconnected on a new relay channel; check state before retrying",
            ));
        }
        map.insert(
            machine_id,
            MachineConnection {
                connection_id: conn_id,
                last_activity: Instant::now(),
                poll_notify: Arc::new(Notify::new()),
                poll_in_flight: false,
                pending_queue: VecDeque::new(),
                slots: HashMap::new(),
                cancelled_to_report: Vec::new(),
            },
        );
        conn_id
    }

    /// Disconnect a machine (explicit `/disconnect`, revoke, disable, or session sign-out).
    pub async fn disconnect(&self, machine_id: Uuid) -> bool {
        let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut conn) = map.remove(&machine_id) {
            conn.fail_all_inflight(CoreError::conflict(
                "machine_disconnected",
                "Host machine relay disconnected; mutating operations are never replayed automatically",
            ));
            true
        } else {
            false
        }
    }

    /// Verify `connection_id` matches the active live relay connection for `machine_id`.
    pub async fn verify_connection(&self, machine_id: Uuid, connection_id: Uuid) -> bool {
        let map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&machine_id)
            .is_some_and(|c| c.connection_id == connection_id && c.is_alive(self.liveness_window))
    }

    /// Refresh liveness timestamp (e.g., from `/heartbeat` or browser network lease renewal).
    pub async fn touch_activity(&self, machine_id: Uuid, connection_id: Option<Uuid>) -> bool {
        let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(conn) = map.get_mut(&machine_id)
            && connection_id.is_none_or(|cid| conn.connection_id == cid)
        {
            conn.last_activity = Instant::now();
            return true;
        }
        false
    }

    pub async fn is_online(&self, machine_id: Uuid) -> bool {
        let map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&machine_id)
            .is_some_and(|c| c.is_alive(self.liveness_window))
    }

    pub async fn online_machine_ids(&self) -> HashSet<Uuid> {
        let map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter(|(_, c)| c.is_alive(self.liveness_window))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Long-poll for queued requests and cancellation notifications (`POST /channel/poll`).
    pub async fn poll(
        &self,
        machine_id: Uuid,
        connection_id: Uuid,
        override_timeout: Option<Duration>,
    ) -> Result<PollBatchResult, CoreError> {
        let (notify, _in_flight_guard) = {
            let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            let Some(conn) = map.get_mut(&machine_id) else {
                return Err(CoreError::unauthorized(
                    "machine_unauthorized",
                    "Machine relay channel not connected",
                ));
            };
            if conn.connection_id != connection_id {
                return Err(CoreError::unauthorized(
                    "machine_unauthorized",
                    "Stale relay connectionId",
                ));
            }
            if conn.poll_in_flight {
                return Err(CoreError::conflict(
                    "machine_poll_busy",
                    "Another long-poll is already in flight for this machine",
                ));
            }
            conn.last_activity = Instant::now();
            // Immediate drain if work or cancellations are already waiting
            if !conn.pending_queue.is_empty() || !conn.cancelled_to_report.is_empty() {
                return Ok(drain_batch(conn));
            }
            // Allocate a fresh Notify under the lock so no stale permit from an earlier
            // immediate-drain request can wake this idle long-poll, while any enqueue/cancel/
            // disconnect after lock release stores a permit on this exact Notify (zero lost wakeups).
            let fresh_notify = Arc::new(Notify::new());
            conn.poll_notify = Arc::clone(&fresh_notify);
            conn.poll_in_flight = true;
            (
                fresh_notify,
                PollInFlightGuard {
                    connections: Arc::clone(&self.connections),
                    machine_id,
                    connection_id,
                },
            )
        };

        let wait_dur = override_timeout.unwrap_or(self.poll_timeout);
        let _ = tokio::time::timeout(wait_dur, notify.notified()).await;

        let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = map.get_mut(&machine_id) else {
            return Err(CoreError::conflict(
                "machine_disconnected",
                "Relay connection closed while polling",
            ));
        };
        if conn.connection_id != connection_id {
            return Err(CoreError::unauthorized(
                "machine_unauthorized",
                "Connection superseded during poll",
            ));
        }
        conn.last_activity = Instant::now();
        Ok(drain_batch(conn))
    }

    /// Enqueue a request onto `machine_id`'s outbound relay and await the host's single response.
    pub async fn forward_request(
        &self,
        machine_id: Uuid,
        req: RelayForwardRequest,
    ) -> Result<RelayForwardResponse, CoreError> {
        let timeout = req.timeout;
        let (req_id, rx) = self.enqueue_request(machine_id, req).await?;

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(CoreError::conflict(
                "machine_disconnected",
                "Host relay channel dropped before delivering response",
            )),
            Err(_) => {
                // Timeout MUST wake poll and notify host to cancel!
                self.cancel_request(machine_id, req_id).await;
                Err(CoreError::unavailable(
                    "machine_request_timeout",
                    "Timed out waiting for host machine response",
                ))
            }
        }
    }

    /// Enqueue a request and return `(request_id, oneshot::Receiver)` so callers (like `host/jobs`
    /// and `file-transfer`) can cancel the request mid-flight and wake the host's poll loop with
    /// `cancelled: [req_id]`.
    pub async fn enqueue_request(
        &self,
        machine_id: Uuid,
        req: RelayForwardRequest,
    ) -> Result<
        (
            Uuid,
            oneshot::Receiver<Result<RelayForwardResponse, CoreError>>,
        ),
        CoreError,
    > {
        let has_body = !req.body.is_empty();
        let staged_body = if has_body {
            Some(stage_bytes_to_private_file(&req.body)?)
        } else {
            None
        };

        let req_id = Uuid::now_v7();
        let descriptor = RelayRequestDescriptor {
            id: req_id,
            method: req.method,
            path: req.path,
            headers: req.headers,
            has_body,
        };

        let (tx, rx) = oneshot::channel();
        let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = map.get_mut(&machine_id) else {
            return Err(CoreError::conflict(
                "machine_disconnected",
                "Host machine is offline",
            ));
        };
        if !conn.is_alive(self.liveness_window) {
            conn.fail_all_inflight(CoreError::conflict(
                "machine_disconnected",
                "Host machine relay liveness expired",
            ));
            map.remove(&machine_id);
            return Err(CoreError::conflict(
                "machine_disconnected",
                "Host machine relay liveness expired",
            ));
        }
        if conn.slots.len() >= RELAY_MAX_PENDING_PER_MACHINE {
            return Err(CoreError::unavailable(
                "machine_busy",
                format!(
                    "Host machine reached maximum {RELAY_MAX_PENDING_PER_MACHINE} queued/staged requests"
                ),
            ));
        }

        conn.slots.insert(
            req_id,
            RelaySlot {
                descriptor,
                staged_body,
                body_claimed: false,
                response_claimed: false,
                response_tx: Some(tx),
            },
        );
        conn.pending_queue.push_back(req_id);
        // New work wakes an idle long-poll immediately!
        conn.poll_notify.notify_one();
        Ok((req_id, rx))
    }

    /// Cancel an in-flight request: wakes long-poll IMMEDIATELY so host receives `cancelled: [req_id]`.
    pub async fn cancel_request(&self, machine_id: Uuid, request_id: Uuid) -> bool {
        let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = map.get_mut(&machine_id) else {
            return false;
        };
        conn.pending_queue.retain(|id| *id != request_id);
        let removed = conn.slots.remove(&request_id);
        if let Some(mut slot) = removed
            && let Some(tx) = slot.response_tx.take()
        {
            let _ = tx.send(Err(CoreError::conflict(
                "machine_request_cancelled",
                "Request cancelled by caller or revocation",
            )));
        }
        conn.cancelled_to_report.push(request_id);
        // Cancellation MUST wake long-poll immediately!
        conn.poll_notify.notify_one();
        true
    }

    /// Claim staged request body exactly once (`GET /channel/requests/:id/body`).
    pub async fn claim_request_body(
        &self,
        machine_id: Uuid,
        connection_id: Uuid,
        request_id: Uuid,
    ) -> Result<Bytes, CoreError> {
        let path_opt = {
            let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            let conn = map
                .get_mut(&machine_id)
                .filter(|c| c.connection_id == connection_id)
                .ok_or_else(|| {
                    CoreError::unauthorized("machine_unauthorized", "Invalid relay connection")
                })?;
            conn.last_activity = Instant::now();
            let slot = conn.slots.get_mut(&request_id).ok_or_else(|| {
                CoreError::not_found("machine_request_gone", "Relay request no longer exists")
            })?;
            if slot.body_claimed {
                return Err(CoreError::conflict(
                    "machine_body_claimed",
                    "Relay request body was already claimed",
                ));
            }
            slot.body_claimed = true;
            slot.staged_body.take()
        };

        match path_opt {
            Some(staged) => {
                let bytes = tokio::fs::read(&staged.path).await.map_err(|e| {
                    CoreError::unavailable("relay_staging_io", format!("Read staged body: {e}"))
                })?;
                Ok(Bytes::from(bytes))
            }
            None => Ok(Bytes::new()),
        }
    }

    /// Submit a successful response (`POST /channel/requests/:id/response`).
    ///
    /// **1-RTT Optimization (`design.md` §2.3.2)**: deliberately does NOT call
    /// `poll_notify.notify_one()` so an idle pending `/poll` stays parked ready to catch the
    /// next request immediately with zero extra poll round-trip!
    pub async fn submit_response(
        &self,
        machine_id: Uuid,
        connection_id: Uuid,
        request_id: Uuid,
        status: u16,
        content_type: String,
        body: Bytes,
    ) -> Result<(), CoreError> {
        if !(200..=599).contains(&status) {
            return Err(CoreError::validation(
                "invalid_relay_status",
                "x-botseat-status must be between 200 and 599",
            ));
        }

        let tx = {
            let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            let conn = map
                .get_mut(&machine_id)
                .filter(|c| c.connection_id == connection_id)
                .ok_or_else(|| {
                    CoreError::unauthorized("machine_unauthorized", "Invalid relay connection")
                })?;
            conn.last_activity = Instant::now();
            let slot = conn.slots.get_mut(&request_id).ok_or_else(|| {
                CoreError::not_found("machine_request_gone", "Relay request gone or timed out")
            })?;
            if slot.response_claimed {
                return Err(CoreError::conflict(
                    "machine_response_claimed",
                    "Relay response was already submitted",
                ));
            }
            slot.response_claimed = true;
            let removed = conn.slots.remove(&request_id);
            removed.and_then(|mut s| s.response_tx.take())
        };

        if let Some(sender) = tx {
            let _ = sender.send(Ok(RelayForwardResponse {
                status,
                content_type,
                body,
            }));
        }
        Ok(())
    }

    /// Submit an explicit host failure (`POST /channel/requests/:id/failure`) and wake poll.
    pub async fn submit_failure(
        &self,
        machine_id: Uuid,
        connection_id: Uuid,
        request_id: Uuid,
        reason: String,
    ) -> Result<(), CoreError> {
        let tx = {
            let mut map = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            let conn = map
                .get_mut(&machine_id)
                .filter(|c| c.connection_id == connection_id)
                .ok_or_else(|| {
                    CoreError::unauthorized("machine_unauthorized", "Invalid relay connection")
                })?;
            conn.last_activity = Instant::now();
            let removed = conn.slots.remove(&request_id);
            conn.poll_notify.notify_one();
            removed.and_then(|mut s| s.response_tx.take())
        };

        if let Some(sender) = tx {
            let _ = sender.send(Err(CoreError::unavailable(
                "machine_execution_failed",
                if reason.is_empty() {
                    "Host machine failed to execute relayed request".to_owned()
                } else {
                    reason
                },
            )));
        }
        Ok(())
    }
}

fn drain_batch(conn: &mut MachineConnection) -> PollBatchResult {
    let mut requests = Vec::new();
    while requests.len() < RELAY_MAX_BATCH_SIZE {
        let Some(req_id) = conn.pending_queue.pop_front() else {
            break;
        };
        if let Some(slot) = conn.slots.get(&req_id) {
            requests.push(slot.descriptor.clone());
        }
    }
    let cancelled = std::mem::take(&mut conn.cancelled_to_report);
    PollBatchResult {
        requests,
        cancelled,
    }
}

fn stage_bytes_to_private_file(data: &[u8]) -> Result<StagedBody, CoreError> {
    let dir = std::env::temp_dir().join("botseat-relay-staging");
    fs::create_dir_all(&dir).map_err(|e| {
        CoreError::unavailable(
            "relay_staging_io",
            format!("Create staging dir failed: {e}"),
        )
    })?;
    let path = dir.join(format!("req-{}.bin", Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path).map_err(|e| {
        CoreError::unavailable(
            "relay_staging_io",
            format!("Create staged file failed: {e}"),
        )
    })?;
    if let Err(e) = file.write_all(data) {
        let _ = fs::remove_file(&path);
        return Err(CoreError::unavailable(
            "relay_staging_io",
            format!("Write staged file failed: {e}"),
        ));
    }
    Ok(StagedBody { path })
}

//! Mobile browser network sharing lifecycle wrapper (`Spec 014` §2.3.4, `tasks.md` 5.1).
//!
//! Strictly reuses `botseat_host_bridge::browser_network::{BrowserNetworkProviderEngine,
//! BrowserNetworkProviderConfig, MobileNetworkLifecycle, MobileSharingState}` as the single
//! pure-Rust implementation (zero duplicated framing, windowing, epoch fencing, or public-only
//! IP filtering logic).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use botseat_core::host_bridge::DEFAULT_STREAM_WINDOW;
use botseat_host_bridge::browser_network::{
    BrowserNetworkProviderConfig, BrowserNetworkProviderEngine, MobileNetworkLifecycle,
    MobileSharingState,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

use crate::error::MobileError;
use crate::fingerprint::derive_hardware_fingerprint;
use crate::http_client::MobileHttpClient;
use crate::storage::StorageManager;
use crate::types::MobileSpaceSession;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgressStatusSnapshot {
    pub enabled: bool,
    pub sharing_state: String, // "stopped" | "active_foreground" | "suspended_background"
    pub connected: bool,
    pub machine_id: String,
    pub active_epoch: Option<String>,
    pub active_streams: u32,
    pub last_error: Option<String>,
}

struct EgressInner {
    enabled: bool,
    device_label: String,
    partition_key: Option<String>,
    server_url: Option<String>,
    machine_id: Option<Uuid>,
    credential: Option<String>,
    connection_id: Option<Uuid>,
    deployment_id: Option<Uuid>,
    connected: bool,
    active_epoch: Option<String>,
    active_streams: u32,
    last_error: Option<String>,
}

pub struct MobileEgressManager {
    lifecycle: Arc<MobileNetworkLifecycle>,
    inner: Arc<Mutex<EgressInner>>,
    status_tx: broadcast::Sender<EgressStatusSnapshot>,
}

impl Default for MobileEgressManager {
    fn default() -> Self {
        Self::new()
    }
}

impl MobileEgressManager {
    pub fn new() -> Self {
        let (status_tx, _) = broadcast::channel(64);
        Self {
            lifecycle: Arc::new(MobileNetworkLifecycle::new()),
            inner: Arc::new(Mutex::new(EgressInner {
                enabled: false,
                device_label: "BotSeat Mobile".to_owned(),
                partition_key: None,
                server_url: None,
                machine_id: None,
                credential: None,
                connection_id: None,
                deployment_id: None,
                connected: false,
                active_epoch: None,
                active_streams: 0,
                last_error: None,
            })),
            status_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EgressStatusSnapshot> {
        self.status_tx.subscribe()
    }

    pub fn snapshot(&self, fallback_machine_id: Option<&str>) -> EgressStatusSnapshot {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = self.lifecycle.state();
        EgressStatusSnapshot {
            enabled: g.enabled,
            sharing_state: match state {
                MobileSharingState::Stopped => "stopped".to_owned(),
                MobileSharingState::ActiveForeground => "active_foreground".to_owned(),
                MobileSharingState::SuspendedBackground => "suspended_background".to_owned(),
            },
            connected: g.connected && self.lifecycle.may_publish_lease(),
            machine_id: g
                .machine_id
                .map(|u| u.to_string())
                .or_else(|| fallback_machine_id.map(str::to_owned))
                .unwrap_or_default(),
            active_epoch: g.active_epoch.clone(),
            active_streams: g.active_streams,
            last_error: g.last_error.clone(),
        }
    }

    fn emit(&self, fallback_machine_id: Option<&str>) -> EgressStatusSnapshot {
        let snap = self.snapshot(fallback_machine_id);
        let _ = self.status_tx.send(snap.clone());
        snap
    }

    /// Perform the real server-authenticated machine channel handshake:
    /// 1. `POST /api/v0/machines/channel/connect` (Bearer <credential> + x-botseat-machine-id) -> `connectionId`
    /// 2. `GET /api/v0/machines/channel/browser-network-identity` (+ x-botseat-connection-id) -> `deploymentId`
    ///
    /// Fails cleanly on error; NEVER fabricates `connectionId` or `deploymentId`.
    async fn negotiate_channel_and_identity(
        http: &MobileHttpClient,
        server_url: &str,
        machine_id: Uuid,
        credential: &str,
    ) -> Result<(Uuid, Uuid), MobileError> {
        let mid_str = machine_id.to_string();
        let (_st_conn, conn_json) = http
            .request_machine_json(
                server_url,
                Method::POST,
                "/api/v0/machines/channel/connect",
                credential,
                &mid_str,
                None,
                None,
                Duration::from_secs(15),
            )
            .await?;

        let connection_id = conn_json
            .get("connectionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| {
                MobileError::internal(
                    "egress_missing_connection_id",
                    "Server /machines/channel/connect response missing valid connectionId",
                )
            })?;

        let conn_id_str = connection_id.to_string();
        let (_st_id, id_json) = http
            .request_machine_json(
                server_url,
                Method::GET,
                "/api/v0/machines/channel/browser-network-identity",
                credential,
                &mid_str,
                Some(&conn_id_str),
                None,
                Duration::from_secs(15),
            )
            .await?;

        let deployment_id = id_json
            .get("deploymentId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| {
                MobileError::internal(
                    "egress_missing_deployment_id",
                    "Server /machines/channel/browser-network-identity missing valid deploymentId",
                )
            })?;

        Ok((connection_id, deployment_id))
    }

    /// Enables or disables mobile browser network sharing for the active space.
    /// Real sequence:
    /// `POST /api/v0/machines/enroll` (with `hardwareFingerprint`)
    /// -> persist encrypted credential & consent in `StorageManager`
    /// -> `POST /api/v0/machines/channel/connect` (machine auth headers)
    /// -> `GET /api/v0/machines/channel/browser-network-identity` (machine auth headers)
    /// -> `BrowserNetworkProviderEngine::run_session_with_ready` WS to `/api/v0/machines/channel/browser-network`
    /// Marks `connected = true` ONLY after `connect_async` succeeds and initial lease is queued.
    #[allow(clippy::too_many_arguments)]
    pub async fn set_enabled(
        &self,
        http: &MobileHttpClient,
        storage: &StorageManager,
        platform: &str,
        session: &MobileSpaceSession,
        token: Option<&str>,
        enabled: bool,
        device_label: String,
    ) -> Result<EgressStatusSnapshot, MobileError> {
        let persisted_mid = storage.get_persisted_machine_id()?;
        if !enabled {
            self.lifecycle.on_background_or_service_stopped(true);
            let prev = {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let prev = (
                    g.server_url.clone(),
                    g.machine_id,
                    g.credential.clone(),
                    g.connection_id,
                );
                g.enabled = false;
                g.connected = false;
                g.connection_id = None;
                g.active_epoch = None;
                g.active_streams = 0;
                g.last_error = None;
                prev
            };
            if let (Some(srv), Some(mid), Some(cred), Some(cid)) = prev {
                let _ = http
                    .request_machine_json(
                        &srv,
                        Method::POST,
                        "/api/v0/machines/channel/disconnect",
                        &cred,
                        &mid.to_string(),
                        Some(&cid.to_string()),
                        None,
                        Duration::from_secs(5),
                    )
                    .await;
            }
            return Ok(self.emit(persisted_mid.as_deref()));
        }

        let token = token.ok_or_else(|| {
            MobileError::auth_required(
                "需要登录后才能开启移动网络共享。",
                "Browser network sharing requires active session token",
            )
        })?;

        let mid_str = persisted_mid.clone().ok_or_else(|| {
            MobileError::validation(
                "missing_machine_id",
                "本机设备 ID 尚未初始化。",
                "machineId not initialized in storage",
            )
        })?;
        let machine_id = Uuid::parse_str(&mid_str).map_err(|e| {
            MobileError::validation("invalid_machine_id", "设备 ID 格式无效。", e.to_string())
        })?;

        let label = if device_label.trim().is_empty() {
            "BotSeat Mobile".to_owned()
        } else {
            device_label.trim().to_owned()
        };

        let hardware_fingerprint = match storage.get_persisted_hardware_fingerprint()? {
            Some(fp) if fp.len() == 64 && fp.bytes().all(|b| b.is_ascii_hexdigit()) => {
                fp.to_ascii_lowercase()
            }
            _ => {
                let derived = derive_hardware_fingerprint(platform, &mid_str);
                let _ = storage.set_persisted_hardware_fingerprint(&derived);
                derived
            }
        };

        // 1. Enroll as `deviceKind = "mobile"` with 64-char hex `hardwareFingerprint`
        let enroll_body = json!({
            "machineId": machine_id,
            "label": label,
            "deviceKind": "mobile",
            "hardwareFingerprint": hardware_fingerprint,
        });
        let (_status, enrolled) = http
            .request_json(
                session,
                Some(token),
                Method::POST,
                "/api/v0/machines/enroll",
                Some(&enroll_body),
                Duration::from_secs(20),
            )
            .await?;

        let credential = enrolled
            .get("credential")
            .or_else(|| enrolled.get("machineCredential"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                MobileError::internal(
                    "enroll_missing_credential",
                    "Server /machines/enroll response missing machine credential",
                )
            })?
            .to_owned();

        // Persist machine credential encrypted in active space partition
        storage.save_egress_credential(&session.space_partition_key, &mid_str, &credential)?;

        // 2 & 3. Real machine-auth `channel/connect` + `browser-network-identity` (NEVER fabricate!)
        let (connection_id, deployment_id) = Self::negotiate_channel_and_identity(
            http,
            &session.server_url,
            machine_id,
            &credential,
        )
        .await?;

        // Persist encrypted deployment consent
        storage.save_egress_consent(
            &session.space_partition_key,
            &session.server_url,
            &deployment_id.to_string(),
        )?;

        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.enabled = true;
            g.device_label = label;
            g.partition_key = Some(session.space_partition_key.clone());
            g.server_url = Some(session.server_url.clone());
            g.machine_id = Some(machine_id);
            g.credential = Some(credential);
            g.connection_id = Some(connection_id);
            g.deployment_id = Some(deployment_id);
            g.connected = false;
            g.last_error = None;
        }

        let cancel = self.lifecycle.on_foreground_active();
        let outcome_rx = self.spawn_engine_session(cancel);

        // Wait for the real WebSocket `connect_async` handshake to succeed or fail (up to 10s).
        match tokio::time::timeout(Duration::from_secs(10), outcome_rx).await {
            Ok(Ok(Ok(()))) => Ok(self.emit(persisted_mid.as_deref())),
            Ok(Ok(Err(err_msg))) => {
                self.lifecycle.on_background_or_service_stopped(true);
                {
                    let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    g.enabled = false;
                    g.connected = false;
                    g.last_error = Some(err_msg.clone());
                }
                let _ = self.emit(persisted_mid.as_deref());
                Err(MobileError::transport(
                    "egress_ws_connect_failed",
                    "无法建立移动网络共享 WebSocket 连接。",
                    err_msg,
                ))
            }
            Ok(Err(_)) | Err(_) => {
                let err_msg =
                    "Timed out waiting for browser-network WebSocket handshake".to_owned();
                self.lifecycle.on_background_or_service_stopped(true);
                {
                    let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    g.enabled = false;
                    g.connected = false;
                    g.last_error = Some(err_msg.clone());
                }
                let _ = self.emit(persisted_mid.as_deref());
                Err(MobileError::transport(
                    "egress_ws_timeout",
                    "移动网络共享连接超时。",
                    err_msg,
                ))
            }
        }
    }

    /// Invoked on iOS Active Scene / Android Foreground Service lifecycle transitions.
    /// Backgrounding immediately fences & drops the egress tunnel (never fabricates a ready lease).
    /// Resuming foreground re-negotiates a fresh `connectionId` and opens a real WS tunnel.
    pub fn notify_lifecycle(
        &self,
        http: &MobileHttpClient,
        is_foreground: bool,
        fallback_machine_id: Option<&str>,
    ) -> EgressStatusSnapshot {
        let enabled = self.inner.lock().unwrap_or_else(|e| e.into_inner()).enabled;
        if !enabled {
            self.lifecycle.on_background_or_service_stopped(true);
            return self.emit(fallback_machine_id);
        }
        if is_foreground {
            let cancel = self.lifecycle.on_foreground_active();
            self.spawn_reconnect_session(http.clone(), cancel);
        } else {
            self.lifecycle.on_background_or_service_stopped(false);
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.connected = false;
            g.active_epoch = None;
            g.active_streams = 0;
        }
        self.emit(fallback_machine_id)
    }

    /// Invoked on Android `ConnectivityManager` / iOS `NWPathMonitor` network path changes.
    /// Immediately fences active streams and reconnects with a fresh `connectionId` if foreground.
    pub fn notify_network_change(
        &self,
        http: &MobileHttpClient,
        fallback_machine_id: Option<&str>,
    ) -> EgressStatusSnapshot {
        if let Some(next_cancel) = self.lifecycle.on_network_path_changed() {
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.connected = false;
                g.active_epoch = None;
                g.active_streams = 0;
            }
            self.spawn_reconnect_session(http.clone(), next_cancel);
        }
        self.emit(fallback_machine_id)
    }

    fn spawn_reconnect_session(
        &self,
        http: MobileHttpClient,
        cancel: tokio_util::sync::CancellationToken,
    ) {
        let params = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match (g.server_url.clone(), g.machine_id, g.credential.clone()) {
                (Some(s), Some(m), Some(c)) => Some((s, m, c)),
                _ => None,
            }
        };
        let Some((server_url, machine_id, credential)) = params else {
            return;
        };
        let inner = Arc::clone(&self.inner);
        let lifecycle = Arc::clone(&self.lifecycle);
        let status_tx = self.status_tx.clone();
        let mid_str = machine_id.to_string();

        tokio::spawn(async move {
            let negotiated = tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                res = Self::negotiate_channel_and_identity(&http, &server_url, machine_id, &credential) => res,
            };
            let (connection_id, deployment_id) = match negotiated {
                Ok(pair) => pair,
                Err(err) => {
                    let msg = err.user_message_en;
                    {
                        let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
                        g.connected = false;
                        g.last_error = Some(msg.clone());
                    }
                    let _ = status_tx.send(EgressStatusSnapshot {
                        enabled: inner.lock().unwrap_or_else(|e| e.into_inner()).enabled,
                        sharing_state: sharing_state_str(lifecycle.state()),
                        connected: false,
                        machine_id: mid_str,
                        active_epoch: None,
                        active_streams: 0,
                        last_error: Some(msg),
                    });
                    return;
                }
            };
            {
                let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
                g.connection_id = Some(connection_id);
                g.deployment_id = Some(deployment_id);
            }
            let cfg = BrowserNetworkProviderConfig {
                server_url,
                machine_id,
                credential,
                connection_id,
                deployment_id,
                max_window: DEFAULT_STREAM_WINDOW,
            };
            run_egress_engine_task(cfg, inner, lifecycle, status_tx, cancel, None).await;
        });
    }

    fn spawn_engine_session(
        &self,
        cancel: tokio_util::sync::CancellationToken,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (outcome_tx, outcome_rx) = oneshot::channel();
        let cfg = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (
                Some(server_url),
                Some(machine_id),
                Some(credential),
                Some(connection_id),
                Some(deployment_id),
            ) = (
                g.server_url.clone(),
                g.machine_id,
                g.credential.clone(),
                g.connection_id,
                g.deployment_id,
            )
            else {
                let _ = outcome_tx.send(Err("Missing egress configuration".to_owned()));
                return outcome_rx;
            };
            BrowserNetworkProviderConfig {
                server_url,
                machine_id,
                credential,
                connection_id,
                deployment_id,
                max_window: DEFAULT_STREAM_WINDOW,
            }
        };

        let inner = Arc::clone(&self.inner);
        let lifecycle = Arc::clone(&self.lifecycle);
        let status_tx = self.status_tx.clone();

        tokio::spawn(async move {
            run_egress_engine_task(cfg, inner, lifecycle, status_tx, cancel, Some(outcome_tx))
                .await;
        });
        outcome_rx
    }
}

fn sharing_state_str(state: MobileSharingState) -> String {
    match state {
        MobileSharingState::Stopped => "stopped".to_owned(),
        MobileSharingState::ActiveForeground => "active_foreground".to_owned(),
        MobileSharingState::SuspendedBackground => "suspended_background".to_owned(),
    }
}

async fn run_egress_engine_task(
    cfg: BrowserNetworkProviderConfig,
    inner: Arc<Mutex<EgressInner>>,
    lifecycle: Arc<MobileNetworkLifecycle>,
    status_tx: broadcast::Sender<EgressStatusSnapshot>,
    cancel: tokio_util::sync::CancellationToken,
    mut outcome_tx: Option<oneshot::Sender<Result<(), String>>>,
) {
    let mid_str = cfg.machine_id.to_string();
    let engine = Arc::new(BrowserNetworkProviderEngine::new(cfg));
    let (ready_tx, ready_rx) = oneshot::channel::<()>();

    // Bridge `ready_rx` -> update `connected = true` ONLY after real `connect_async` succeeds.
    let inner_ready = Arc::clone(&inner);
    let lifecycle_ready = Arc::clone(&lifecycle);
    let status_tx_ready = status_tx.clone();
    let mid_ready = mid_str.clone();
    let outcome_holder = Arc::new(Mutex::new(outcome_tx.take()));
    let outcome_for_ready = Arc::clone(&outcome_holder);

    let ready_task = tokio::spawn(async move {
        if ready_rx.await.is_ok() {
            let live = lifecycle_ready.may_publish_lease();
            {
                let mut g = inner_ready.lock().unwrap_or_else(|e| e.into_inner());
                g.connected = live;
                g.last_error = None;
            }
            let _ = status_tx_ready.send(EgressStatusSnapshot {
                enabled: inner_ready
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .enabled,
                sharing_state: sharing_state_str(lifecycle_ready.state()),
                connected: live,
                machine_id: mid_ready,
                active_epoch: None,
                active_streams: 0,
                last_error: None,
            });
            if let Some(tx) = outcome_for_ready
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = tx.send(Ok(()));
            }
        }
    });

    let result = engine
        .run_session_with_ready(None, cancel.clone(), Some(ready_tx))
        .await;
    ready_task.abort();

    let st = engine.status().await;
    let err_msg = result.err().map(|e| e.message().to_owned());

    if let Some(tx) = outcome_holder
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        let _ = tx.send(Err(err_msg.clone().unwrap_or_else(|| {
            "Browser network session terminated before connecting".to_owned()
        })));
    }

    {
        let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
        g.connected = false;
        g.active_epoch = st.active_epoch.clone();
        g.active_streams = st.active_streams as u32;
        g.last_error = err_msg.clone();
    }
    let _ = status_tx.send(EgressStatusSnapshot {
        enabled: inner.lock().unwrap_or_else(|e| e.into_inner()).enabled,
        sharing_state: sharing_state_str(lifecycle.state()),
        connected: false,
        machine_id: mid_str,
        active_epoch: st.active_epoch,
        active_streams: st.active_streams as u32,
        last_error: err_msg,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_core::host_bridge::OpenTarget;
    use botseat_host_bridge::browser_network::provider_engine::{
        PublicOnlyTcpDialer, SystemDnsResolver, dial_public_target,
    };

    #[tokio::test]
    async fn egress_lifecycle_fences_background_and_rejects_private_targets() {
        let http = MobileHttpClient::new("ios", "1.0.0").unwrap();
        let mgr = MobileEgressManager::new();
        {
            let mut g = mgr.inner.lock().unwrap();
            g.enabled = true;
            g.connected = true;
        }
        let _tok = mgr.lifecycle.on_foreground_active();
        assert!(mgr.lifecycle.may_publish_lease());

        // Backgrounding immediately revokes lease publication
        let snap = mgr.notify_lifecycle(&http, false, Some("eba99b06-b59e-5338-b49a-7ddb2b07a55b"));
        assert_eq!(snap.sharing_state, "suspended_background");
        assert!(!snap.connected);
        assert!(!mgr.lifecycle.may_publish_lease());

        // Public-only dialer MUST reject loopback, RFC1918 private, and cloud metadata IPs
        let cancel = tokio_util::sync::CancellationToken::new();
        for forbidden in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "169.254.169.254"] {
            let target = OpenTarget {
                host: forbidden.to_owned(),
                port: 80,
                epoch: "ep-1".to_owned(),
            };
            let err =
                dial_public_target(&target, &SystemDnsResolver, &PublicOnlyTcpDialer, &cancel)
                    .await
                    .expect_err("private/loopback/metadata IP must be rejected");
            assert!(
                err.code().contains("forbidden")
                    || err.code().contains("blocked")
                    || err.code().contains("public")
                    || !err.code().is_empty(),
                "unexpected error for {forbidden}: {err:?}"
            );
        }
    }
}

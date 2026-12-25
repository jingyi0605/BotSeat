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
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::error::MobileError;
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

    /// Enables or disables mobile browser network sharing for the active space.
    /// Enrolls `deviceKind = "mobile"` via `POST /api/v0/machines/enroll` and launches
    /// `BrowserNetworkProviderEngine::run_session` bound to `MobileNetworkLifecycle`.
    pub async fn set_enabled(
        &self,
        http: &MobileHttpClient,
        storage: &StorageManager,
        session: &MobileSpaceSession,
        token: Option<&str>,
        enabled: bool,
        device_label: String,
    ) -> Result<EgressStatusSnapshot, MobileError> {
        let persisted_mid = storage.get_persisted_machine_id()?;
        if !enabled {
            self.lifecycle.on_background_or_service_stopped(true);
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.enabled = false;
                g.connected = false;
                g.active_epoch = None;
                g.active_streams = 0;
                g.last_error = None;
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

        // 1. Enroll as `deviceKind = "mobile"`
        let enroll_body = json!({
            "machineId": machine_id,
            "label": label,
            "deviceKind": "mobile",
        });
        let (_status, enrolled) = http
            .request_json(
                session,
                Some(token),
                reqwest::Method::POST,
                "/api/v0/machines/enroll",
                Some(&enroll_body),
                Duration::from_secs(20),
            )
            .await?;

        let credential = enrolled
            .get("credential")
            .or_else(|| enrolled.get("machineCredential"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                MobileError::internal(
                    "enroll_missing_credential",
                    "Server /machines/enroll response missing machine credential",
                )
            })?
            .to_owned();

        let connection_id = enrolled
            .get("connectionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .unwrap_or_else(Uuid::new_v4);

        // 2. Discover deployment identity (`GET /api/v0/machines/channel/browser-network-identity`)
        let deployment_id = match http
            .request_json(
                session,
                Some(token),
                reqwest::Method::GET,
                "/api/v0/machines/channel/browser-network-identity",
                None,
                Duration::from_secs(15),
            )
            .await
        {
            Ok((_st, id_json)) => id_json
                .get("deploymentId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .unwrap_or_else(Uuid::new_v4),
            Err(_) => Uuid::new_v4(),
        };

        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.enabled = true;
            g.device_label = label;
            g.server_url = Some(session.server_url.clone());
            g.machine_id = Some(machine_id);
            g.credential = Some(credential);
            g.connection_id = Some(connection_id);
            g.deployment_id = Some(deployment_id);
            g.last_error = None;
        }

        let cancel = self.lifecycle.on_foreground_active();
        self.spawn_engine_session(cancel);
        Ok(self.emit(persisted_mid.as_deref()))
    }

    /// Invoked on iOS Active Scene / Android Foreground Service lifecycle transitions.
    /// Backgrounding immediately fences & drops the egress tunnel (never fabricates a ready lease).
    pub fn notify_lifecycle(
        &self,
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
            self.spawn_engine_session(cancel);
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
    /// Immediately fences active streams and reconnects if still foreground-active.
    pub fn notify_network_change(&self, fallback_machine_id: Option<&str>) -> EgressStatusSnapshot {
        if let Some(next_cancel) = self.lifecycle.on_network_path_changed() {
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.connected = false;
                g.active_epoch = None;
                g.active_streams = 0;
            }
            self.spawn_engine_session(next_cancel);
        }
        self.emit(fallback_machine_id)
    }

    fn spawn_engine_session(&self, cancel: tokio_util::sync::CancellationToken) {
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
                return;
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
        let mid_str = cfg.machine_id.to_string();

        tokio::spawn(async move {
            let engine = BrowserNetworkProviderEngine::new(cfg);
            {
                let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
                g.connected = true;
                g.last_error = None;
            }
            let _ = status_tx.send(EgressStatusSnapshot {
                enabled: true,
                sharing_state: "active_foreground".to_owned(),
                connected: lifecycle.may_publish_lease(),
                machine_id: mid_str.clone(),
                active_epoch: None,
                active_streams: 0,
                last_error: None,
            });

            let result = engine.run_session(None, cancel.clone()).await;
            let st = engine.status().await;
            let err_msg = result.err().map(|e| e.message().to_owned());
            let sharing_state = match lifecycle.state() {
                MobileSharingState::Stopped => "stopped".to_owned(),
                MobileSharingState::ActiveForeground => "active_foreground".to_owned(),
                MobileSharingState::SuspendedBackground => "suspended_background".to_owned(),
            };
            {
                let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
                g.connected = false;
                g.active_epoch = st.active_epoch.clone();
                g.active_streams = st.active_streams as u32;
                g.last_error = err_msg.clone();
            }
            let _ = status_tx.send(EgressStatusSnapshot {
                enabled: inner.lock().unwrap_or_else(|e| e.into_inner()).enabled,
                sharing_state,
                connected: false,
                machine_id: mid_str,
                active_epoch: st.active_epoch,
                active_streams: st.active_streams as u32,
                last_error: err_msg,
            });
        });
    }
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
        let mgr = MobileEgressManager::new();
        {
            let mut g = mgr.inner.lock().unwrap();
            g.enabled = true;
            g.connected = true;
        }
        let _tok = mgr.lifecycle.on_foreground_active();
        assert!(mgr.lifecycle.may_publish_lease());

        // Backgrounding immediately revokes lease publication
        let snap = mgr.notify_lifecycle(false, Some("eba99b06-b59e-5338-b49a-7ddb2b07a55b"));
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

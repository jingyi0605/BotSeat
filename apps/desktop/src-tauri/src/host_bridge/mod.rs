//! Production Tauri v2 host bridge runtime manager (`Spec 013.1`, `FP-090`/`091`/`092`/`095`/`098`):
//! - Resolves/persists hardware-fingerprint stable `machineId` (`0600` atomic file)
//! - Auto-enrolls on live sign-in, runs `HostBridgeWorker` outbound long-poll with reconnect backoff
//! - Wires `ChromeCookieCollector` (macOS Keychain / Windows DPAPI / Linux Secret Service)
//! - Wires `ScreenController` + native `DesktopHostScreenPlatform` + capture-proof overlays/confirm
//! - Runs `BrowserNetworkProviderEngine` + `NetworkConsentStore` + 5s `DesktopNetworkWatcher`
//! - Immediately aborts shell process trees, file transfers, browser tunnel & screen control on sign-out/revoke/quit.

pub mod cookies;

use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use botseat_core::enums::HostDeviceKind;
use botseat_core::host_bridge::{
    DEFAULT_STREAM_WINDOW, HostMessagesCapability, HostMessagesPermissions, HostScreenCapability,
    HostScreenPermissions, ScreenSessionState,
};
use botseat_host_bridge::browser_network::{
    BrowserNetworkProviderConfig, BrowserNetworkProviderEngine, DesktopNetworkWatcher,
    NetworkConsentStore,
};
use botseat_host_bridge::chrome_cookies::ChromeCookieCollector;
use botseat_host_bridge::enrollment::EnrollRequestPayload;
use botseat_host_bridge::screen::{
    HostScreenFrameStream, ScreenController, ScreenControllerConfig, ScreenStreamPublishConfig,
    UserInputEvent,
};
use botseat_host_bridge::{
    HostBridgeDispatcher, HostBridgeWorker, HostCapabilityHandler, IdentityResolveOptions,
    MacMessagesCapabilityHandler, MachineEnrollmentClient, NativeActionReceipts,
    ResolvedMachineIdentity, SystemHardwareIdProvider, resolve_or_persist_machine_identity,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tokio::sync::{Mutex, Notify, RwLock};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use self::cookies::DesktopCookieKeyProvider;
use crate::error::{DesktopError, DesktopResult};
use crate::host_screen::DesktopHostScreenPlatform;
use crate::prefs::{DesktopPrefsPatch, PrefsStore};
use crate::window::{
    HOST_SCREEN_BORDER_LABEL, HOST_SCREEN_CONFIRM_LABEL, HOST_SCREEN_OVERLAY_LABEL,
    MAIN_WINDOW_LABEL, ensure_main_window, ensure_window_in,
};

pub const EVENT_HOST_BRIDGE_STATUS_CHANGED: &str = "host-bridge:status-changed";

#[cfg(any(target_os = "macos", test))]
const PERM_WATCH_FAST_INTERVAL: Duration = Duration::from_millis(500);
#[cfg(any(target_os = "macos", test))]
const PERM_WATCH_IDLE_INTERVAL: Duration = Duration::from_secs(2);
const PERM_WATCH_FAST_WINDOW: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenPermissionsView {
    pub screen_recording: bool,
    pub accessibility: bool,
}

#[derive(Debug, Clone)]
struct ScreenPermissionWatchState {
    last_observed: ScreenPermissionsView,
    fast_until: Option<Instant>,
}

impl ScreenPermissionWatchState {
    fn new(initial: ScreenPermissionsView) -> Self {
        Self {
            last_observed: initial,
            fast_until: None,
        }
    }

    fn boost_at(&mut self, now: Instant) {
        self.fast_until = Some(now + PERM_WATCH_FAST_WINDOW);
    }

    fn observe(&mut self, next: ScreenPermissionsView) -> bool {
        if self.last_observed == next {
            return false;
        }
        self.last_observed = next;
        true
    }

    #[cfg(any(target_os = "macos", test))]
    fn poll_interval_at(&mut self, now: Instant) -> Duration {
        if self.fast_until.is_some_and(|deadline| now < deadline) {
            PERM_WATCH_FAST_INTERVAL
        } else {
            self.fast_until = None;
            PERM_WATCH_IDLE_INTERVAL
        }
    }
}

fn current_screen_permissions_view() -> ScreenPermissionsView {
    let perms = DesktopHostScreenPlatform::permissions_snapshot_sync();
    ScreenPermissionsView {
        screen_recording: perms.screen_recording,
        accessibility: perms.accessibility,
    }
}

async fn probe_screen_permissions_async() -> ScreenPermissionsView {
    tokio::task::spawn_blocking(current_screen_permissions_view)
        .await
        .unwrap_or_else(|_| current_screen_permissions_view())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkSharingView {
    pub supported: bool,
    pub connected: bool,
    pub sharing_allowed: bool,
    pub providing: bool,
    pub server_url: Option<String>,
    pub deployment_id: Option<String>,
    pub active_streams: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopHostBridgeStatusView {
    pub machine_id: String,
    pub label: String,
    pub configured: bool,
    pub connected: bool,
    pub space_kind: Option<String>,
    pub error: Option<String>,
    pub screen_supported: bool,
    pub screen_enabled: bool,
    pub screen_session_state: String,
    pub screen_permissions: ScreenPermissionsView,
    pub messages_supported: bool,
    pub messages_enabled: bool,
    pub messages_permissions: HostMessagesPermissions,
    pub browser_network: BrowserNetworkSharingView,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostBridgeConfigureRequest {
    pub server_url: String,
    pub space_kind: String, // "personal" | "enterprise"
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone)]
struct SessionConfig {
    server_url: String,
    is_enterprise: bool,
    token: Option<String>,
    label: String,
}

struct ActiveConnectionRuntime {
    server_url: String,
    client: MachineEnrollmentClient,
    deployment_id: Option<Uuid>,
    bn_cancel: Option<CancellationToken>,
    bn_engine: Option<Arc<BrowserNetworkProviderEngine>>,
    screen_stream_handle: Option<tokio::task::JoinHandle<()>>,
}

struct ManagerState {
    generation: u64,
    session: Option<SessionConfig>,
    loop_cancel: Option<CancellationToken>,
    connected: bool,
    last_error: Option<String>,
    active_conn: Option<ActiveConnectionRuntime>,
    screen_enabled: bool,
}

pub struct DesktopHostBridgeManager {
    app: AppHandle,
    identity: ResolvedMachineIdentity,
    default_label: String,
    consent_store: Arc<NetworkConsentStore>,
    receipts: Arc<NativeActionReceipts>,
    screen_platform: Arc<DesktopHostScreenPlatform>,
    screen_controller: Arc<ScreenController>,
    screen_cap_slot: Arc<RwLock<Option<HostScreenCapability>>>,
    messages_handler: Arc<MacMessagesCapabilityHandler>,
    messages_cap_slot: Arc<RwLock<Option<HostMessagesCapability>>>,
    perm_watch: StdMutex<ScreenPermissionWatchState>,
    perm_watch_notify: Arc<Notify>,
    state: Arc<Mutex<ManagerState>>,
}

impl DesktopHostBridgeManager {
    pub fn from_app(app: &AppHandle, prefs: &PrefsStore) -> Self {
        let app_data = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        let isolated = std::env::args().any(|a| a.starts_with("--user-data-dir"));
        let opts = IdentityResolveOptions {
            app_data_path: Some(app_data.clone()),
            user_data_path: if isolated {
                app_data.join("isolated-identity")
            } else {
                app_data.clone()
            },
            explicit_user_data_dir_flag: isolated,
        };
        let identity = resolve_or_persist_machine_identity(&opts, &SystemHardwareIdProvider)
            .unwrap_or_else(|err| {
                tracing::warn!("Fallback machine identity after error: {err}");
                ResolvedMachineIdentity {
                    machine_id: Uuid::now_v7(),
                    hardware_fingerprint: None,
                    is_isolated: true,
                    identity_path: app_data.join("machine-id"),
                }
            });

        let default_label = detect_host_label();
        let consent_store = Arc::new(
            NetworkConsentStore::open(app_data.join("browser-network-consent.json"))
                .expect("consent store path must initialize"),
        );
        let receipts = Arc::new(
            NativeActionReceipts::open(app_data.join("host-action-receipts.json"))
                .expect("receipts store path must initialize"),
        );

        let screen_platform = Arc::new(DesktopHostScreenPlatform::new(app.clone()));
        let screen_frame_stream = Arc::new(HostScreenFrameStream::new(false));
        let screen_cfg =
            ScreenControllerConfig::new(identity.machine_id.to_string(), default_label.clone());
        let screen_controller = Arc::new(
            ScreenController::new(screen_cfg, screen_platform.clone())
                .with_confirm_responder(screen_platform.confirm_responder().clone())
                .with_frame_stream(screen_frame_stream),
        );
        screen_platform.attach_controller(&screen_controller);

        let initial_prefs = prefs.get();
        let screen_supported = DesktopHostScreenPlatform::is_screen_supported_sync();
        let initial_screen_enabled = screen_supported && initial_prefs.host_screen_enabled;
        let initial_messages_enabled = initial_prefs.host_messages_enabled;
        let bundle_id = app.config().identifier.clone();
        let mut bundle_ids = vec![bundle_id];
        if !bundle_ids.iter().any(|b| b == "com.botseat.desktop") {
            bundle_ids.push("com.botseat.desktop".to_owned());
        }
        let messages_handler = Arc::new(MacMessagesCapabilityHandler::system_default(
            initial_messages_enabled,
            bundle_ids,
            Some(Arc::clone(&receipts)),
        ));
        let messages_cap_slot = Arc::new(RwLock::new(Some(HostMessagesCapability {
            supported: messages_handler.is_platform_supported(),
            enabled: messages_handler.is_enabled(),
            permissions: Default::default(),
        })));
        let ctrl_init = Arc::clone(&screen_controller);
        let msg_init = Arc::clone(&messages_handler);
        let msg_slot_init = Arc::clone(&messages_cap_slot);
        tauri::async_runtime::spawn(async move {
            ctrl_init.set_screen_enabled(initial_screen_enabled).await;
            let snap = msg_init
                .capability_snapshot(&CancellationToken::new())
                .await;
            *msg_slot_init.write().await = Some(snap);
        });

        Self {
            app: app.clone(),
            identity,
            default_label,
            consent_store,
            receipts,
            screen_platform,
            screen_controller,
            screen_cap_slot: Arc::new(RwLock::new(None)),
            messages_handler,
            messages_cap_slot,
            perm_watch: StdMutex::new(ScreenPermissionWatchState::new(
                current_screen_permissions_view(),
            )),
            perm_watch_notify: Arc::new(Notify::new()),
            state: Arc::new(Mutex::new(ManagerState {
                generation: 0,
                session: None,
                loop_cancel: None,
                connected: false,
                last_error: None,
                active_conn: None,
                screen_enabled: initial_screen_enabled,
            })),
        }
    }

    pub fn machine_id(&self) -> Uuid {
        self.identity.machine_id
    }

    pub fn screen_platform(&self) -> &Arc<DesktopHostScreenPlatform> {
        &self.screen_platform
    }

    pub fn screen_controller(&self) -> &Arc<ScreenController> {
        &self.screen_controller
    }

    fn build_dispatcher(&self, is_enterprise: bool) -> Arc<HostBridgeDispatcher> {
        let mut dispatcher = HostBridgeDispatcher::new().with_receipts(Arc::clone(&self.receipts));

        if !is_enterprise {
            if let Some(chrome_root) = ChromeCookieCollector::default_chrome_root() {
                let collector = Arc::new(ChromeCookieCollector::new(
                    chrome_root,
                    Arc::new(DesktopCookieKeyProvider),
                ));
                dispatcher.register_capability("RequestCookieOriginApproval", collector);
            }

            let screen_handler: Arc<dyn HostCapabilityHandler> =
                Arc::clone(&self.screen_controller) as Arc<dyn HostCapabilityHandler>;
            dispatcher.register_capability("HostScreen", screen_handler);

            // Register all 8 macOS Messages/Contacts tools (+ SendIMessageWithAttachments) in personal spaces only.
            // On non-macOS platforms the handler explicitly returns `messages_platform_unsupported`.
            self.messages_handler.register_all(&mut dispatcher);
        }

        Arc::new(dispatcher)
    }

    async fn compute_screen_capability(
        &self,
        is_enterprise: bool,
        screen_enabled: bool,
    ) -> Option<HostScreenCapability> {
        if is_enterprise {
            return None;
        }
        let supported = DesktopHostScreenPlatform::is_screen_supported_sync();
        let perms = DesktopHostScreenPlatform::permissions_snapshot_sync();
        Some(HostScreenCapability {
            supported: Some(supported),
            enabled: supported && screen_enabled,
            permissions: HostScreenPermissions {
                screen_recording: perms.screen_recording,
                accessibility: perms.accessibility,
            },
            routes_ready: Some(supported),
        })
    }

    /// Start or reconfigure the outbound host bridge loop for an authenticated live server session.
    pub async fn configure(
        &self,
        req: HostBridgeConfigureRequest,
    ) -> DesktopResult<DesktopHostBridgeStatusView> {
        let normalized_url = normalize_http_origin(&req.server_url)?;
        let is_enterprise = req.space_kind.eq_ignore_ascii_case("enterprise");
        let label = req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.default_label.clone());

        let (gen_id, cancel_token, screen_enabled) = {
            let mut st = self.state.lock().await;
            let same_session = st.session.as_ref().is_some_and(|s| {
                s.server_url == normalized_url
                    && s.is_enterprise == is_enterprise
                    && s.token == req.token
                    && s.label == label
            });
            if same_session && st.loop_cancel.as_ref().is_some_and(|c| !c.is_cancelled()) {
                drop(st);
                return Ok(self.status().await);
            }

            // Tear down any previous connection cleanly
            if let Some(prev_cancel) = st.loop_cancel.take() {
                prev_cancel.cancel();
            }
            if let Some(mut active) = st.active_conn.take() {
                if let Some(bn) = active.bn_cancel.take() {
                    bn.cancel();
                }
                if let Some(h) = active.screen_stream_handle.take() {
                    h.abort();
                }
                let client = active.client;
                tauri::async_runtime::spawn(async move {
                    let _ = client.disconnect().await;
                });
            }

            st.generation += 1;
            st.connected = false;
            st.last_error = None;
            st.session = Some(SessionConfig {
                server_url: normalized_url.clone(),
                is_enterprise,
                token: req.token.clone(),
                label: label.clone(),
            });
            let tok = CancellationToken::new();
            st.loop_cancel = Some(tok.clone());
            (st.generation, tok, st.screen_enabled)
        };

        let cap = self
            .compute_screen_capability(is_enterprise, screen_enabled)
            .await;
        *self.screen_cap_slot.write().await = cap;
        let msg_cap = if is_enterprise {
            None
        } else {
            Some(
                self.messages_handler
                    .capability_snapshot(&CancellationToken::new())
                    .await,
            )
        };
        *self.messages_cap_slot.write().await = msg_cap;
        self.screen_controller
            .set_screen_enabled(!is_enterprise && screen_enabled)
            .await;

        let runner = HostBridgeRunnerContext {
            app: self.app.clone(),
            identity: self.identity.clone(),
            consent_store: Arc::clone(&self.consent_store),
            screen_controller: Arc::clone(&self.screen_controller),
            screen_cap_slot: Arc::clone(&self.screen_cap_slot),
            messages_cap_slot: Arc::clone(&self.messages_cap_slot),
            dispatcher: self.build_dispatcher(is_enterprise),
            state: Arc::clone(&self.state),
        };
        let cfg = SessionConfig {
            server_url: normalized_url,
            is_enterprise,
            token: req.token,
            label,
        };

        tauri::async_runtime::spawn(async move {
            runner.run_reconnect_loop(gen_id, cfg, cancel_token).await;
        });

        let status = self.status().await;
        self.emit_status(&status);
        Ok(status)
    }

    /// Stop all host bridge activity (on sign-out, server switch, or app quit).
    pub async fn stop(&self) {
        let active_client = {
            let mut st = self.state.lock().await;
            st.generation += 1;
            st.session = None;
            st.connected = false;
            st.last_error = None;
            if let Some(c) = st.loop_cancel.take() {
                c.cancel();
            }
            if let Some(mut active) = st.active_conn.take() {
                if let Some(bn) = active.bn_cancel.take() {
                    bn.cancel();
                }
                if let Some(h) = active.screen_stream_handle.take() {
                    h.abort();
                }
                Some(active.client)
            } else {
                None
            }
        };

        self.screen_controller.on_relay_disconnected().await;
        self.screen_platform.overlay().hide_all();
        self.screen_platform.confirm_responder().cancel_active();

        if let Some(client) = active_client {
            let _ = tokio::time::timeout(Duration::from_secs(2), client.disconnect()).await;
        }
        let status = self.status().await;
        self.emit_status(&status);
    }

    /// Toggle "Share this computer's network connection" (`FP-092`) for the currently connected server.
    pub async fn set_browser_network_sharing(
        &self,
        enabled: bool,
    ) -> DesktopResult<BrowserNetworkSharingView> {
        let (server_url, deployment_id, client, was_running_cancel) = {
            let mut st = self.state.lock().await;
            let Some(ref mut active) = st.active_conn else {
                return Err(DesktopError::invalid_input(
                    "Connect this computer to a BotSeat server first.",
                ));
            };
            let Some(dep_id) = active.deployment_id else {
                return Err(DesktopError::invalid_input(
                    "Server browser-network deployment identity is not ready yet.",
                ));
            };
            let prev_cancel = if !enabled {
                active.bn_engine = None;
                active.bn_cancel.take()
            } else {
                None
            };
            (
                active.server_url.clone(),
                dep_id,
                active.client.clone(),
                prev_cancel,
            )
        };

        if let Some(c) = was_running_cancel {
            c.cancel();
        }

        self.consent_store
            .set_consent(&server_url, deployment_id, enabled)
            .map_err(|e| DesktopError::storage(e.to_string()))?;

        if enabled
            && let Some(creds) = client.credentials().await
            && let Some(conn_id) = creds.connection_id
        {
            let mut st = self.state.lock().await;
            if let Some(ref mut active) = st.active_conn
                && active.server_url == server_url
                && active.deployment_id == Some(deployment_id)
            {
                if let Some(old) = active.bn_cancel.take() {
                    old.cancel();
                }
                let (bn_cancel, bn_engine) = spawn_browser_network_provider(
                    BrowserNetworkProviderConfig {
                        server_url: server_url.clone(),
                        machine_id: creds.machine_id,
                        credential: creds.credential,
                        connection_id: conn_id,
                        deployment_id,
                        max_window: DEFAULT_STREAM_WINDOW,
                    },
                    Arc::clone(&self.consent_store),
                );
                active.bn_cancel = Some(bn_cancel);
                active.bn_engine = Some(bn_engine);
            }
        }

        let status = self.status().await;
        self.emit_status(&status);
        Ok(status.browser_network)
    }

    pub fn cancel_active_screen_confirm(&self) {
        self.screen_platform.confirm_responder().cancel_active();
    }

    /// Toggle local screen control (`FP-090`) and immediately report a heartbeat.
    pub async fn set_host_screen_enabled(
        &self,
        prefs: &PrefsStore,
        enabled: bool,
    ) -> DesktopResult<DesktopHostBridgeStatusView> {
        let supported = DesktopHostScreenPlatform::is_screen_supported_sync();
        if enabled && !supported {
            return Err(DesktopError::invalid_input(
                "Local screen control is not available in this desktop session (on Linux, switch to an X11 session).",
            ));
        }

        let _ = prefs.update(DesktopPrefsPatch {
            host_screen_enabled: Some(enabled),
            ..Default::default()
        })?;

        let (is_enterprise, client_opt, server_url_opt, label, need_stream_start) = {
            let mut st = self.state.lock().await;
            st.screen_enabled = enabled;
            let is_ent = st
                .session
                .as_ref()
                .map(|s| s.is_enterprise)
                .unwrap_or(false);
            let lbl = st
                .session
                .as_ref()
                .map(|s| s.label.clone())
                .unwrap_or_else(|| self.default_label.clone());
            let mut need_start = false;
            let mut srv_url = None;
            let mut cli = None;
            if let Some(ref mut active) = st.active_conn {
                cli = Some(active.client.clone());
                srv_url = Some(active.server_url.clone());
                if is_ent || !enabled {
                    if let Some(handle) = active.screen_stream_handle.take() {
                        handle.abort();
                    }
                } else if active.screen_stream_handle.is_none() {
                    need_start = true;
                }
            }
            (is_ent, cli, srv_url, lbl, need_start)
        };

        self.screen_controller
            .set_screen_enabled(!is_enterprise && enabled)
            .await;
        let cap = self.compute_screen_capability(is_enterprise, enabled).await;
        *self.screen_cap_slot.write().await = cap.clone();

        if need_stream_start
            && let (Some(client), Some(server_url)) = (&client_opt, &server_url_opt)
            && let Some(creds) = client.credentials().await
            && let Some(conn_id) = creds.connection_id
        {
            let publish_cfg = ScreenStreamPublishConfig {
                server_url: server_url.clone(),
                machine_id: creds.machine_id,
                credential: creds.credential,
                connection_id: conn_id,
            };
            if let Ok(handle) = self
                .screen_controller
                .frame_stream()
                .connect_outbound(&publish_cfg)
                .await
            {
                let mut st = self.state.lock().await;
                if st.screen_enabled
                    && !is_enterprise
                    && let Some(ref mut active) = st.active_conn
                    && active.server_url == *server_url
                {
                    if let Some(prev) = active.screen_stream_handle.replace(handle) {
                        prev.abort();
                    }
                } else {
                    handle.abort();
                }
            }
        }

        if let Some(client) = client_opt {
            let msg_snap = self.messages_cap_slot.read().await.clone();
            let _ = client
                .heartbeat_with_capabilities(&label, cap.as_ref(), msg_snap.as_ref())
                .await;
        }

        let status = self.status().await;
        self.emit_status(&status);
        Ok(status)
    }

    /// Toggle macOS Messages bridge (`FP-093`/`FP-094`) and immediately report a heartbeat.
    pub async fn set_host_messages_enabled(
        &self,
        prefs: &PrefsStore,
        enabled: bool,
    ) -> DesktopResult<DesktopHostBridgeStatusView> {
        let (is_enterprise, client_opt, label) = {
            let st = self.state.lock().await;
            (
                st.session.as_ref().is_some_and(|s| s.is_enterprise),
                st.active_conn.as_ref().map(|a| a.client.clone()),
                st.session
                    .as_ref()
                    .map(|s| s.label.clone())
                    .unwrap_or_else(|| self.default_label.clone()),
            )
        };
        if is_enterprise {
            return Err(DesktopError::invalid_input(
                "Personal macOS Messages and Contacts integration is unavailable in enterprise spaces.",
            ));
        }
        if !self.messages_handler.is_platform_supported() {
            return Err(DesktopError::invalid_input(
                "Messages and Contacts are only supported on macOS.",
            ));
        }
        let _ = prefs.update(DesktopPrefsPatch {
            host_messages_enabled: Some(enabled),
            ..Default::default()
        })?;
        self.messages_handler.set_enabled(enabled);
        let msg_cap = self
            .messages_handler
            .capability_snapshot(&CancellationToken::new())
            .await;
        *self.messages_cap_slot.write().await = Some(msg_cap.clone());

        if let Some(client) = client_opt {
            let scr_snap = self.screen_cap_slot.read().await.clone();
            let _ = client
                .heartbeat_with_capabilities(&label, scr_snap.as_ref(), Some(&msg_cap))
                .await;
        }

        let status = self.status().await;
        self.emit_status(&status);
        Ok(status)
    }

    /// Prompt-free macOS Messages/Contacts permission snapshot (`fullDiskAccess`, `automation`, `contacts`).
    pub async fn messages_permissions(&self) -> HostMessagesPermissions {
        let is_enterprise = {
            let st = self.state.lock().await;
            st.session.as_ref().is_some_and(|s| s.is_enterprise)
        };
        if is_enterprise {
            *self.messages_cap_slot.write().await = None;
            return HostMessagesPermissions::default();
        }
        let perms = self
            .messages_handler
            .access()
            .permissions(Duration::ZERO, &CancellationToken::new())
            .await;
        let msg_cap = HostMessagesCapability {
            supported: self.messages_handler.is_platform_supported(),
            enabled: self.messages_handler.is_enabled(),
            permissions: perms.clone(),
        };
        *self.messages_cap_slot.write().await = Some(msg_cap);
        perms
    }

    /// Explicit user-initiated permission request or System Settings deep link for Messages grants.
    pub async fn request_messages_permission(
        &self,
        grant: &str,
    ) -> DesktopResult<HostMessagesPermissions> {
        let (is_enterprise, client_opt, label) = {
            let st = self.state.lock().await;
            (
                st.session.as_ref().is_some_and(|s| s.is_enterprise),
                st.active_conn.as_ref().map(|a| a.client.clone()),
                st.session
                    .as_ref()
                    .map(|s| s.label.clone())
                    .unwrap_or_else(|| self.default_label.clone()),
            )
        };
        if is_enterprise {
            return Err(DesktopError::invalid_input(
                "Personal macOS Messages and Contacts permissions are unavailable in enterprise spaces.",
            ));
        }
        let perms = self
            .messages_handler
            .access()
            .request_grant(grant, &CancellationToken::new())
            .await
            .map_err(|e| DesktopError::invalid_input(e.message().to_owned()))?;
        let msg_cap = HostMessagesCapability {
            supported: self.messages_handler.is_platform_supported(),
            enabled: self.messages_handler.is_enabled(),
            permissions: perms.clone(),
        };
        *self.messages_cap_slot.write().await = Some(msg_cap.clone());

        if let Some(client) = client_opt {
            let scr_snap = self.screen_cap_slot.read().await.clone();
            let _ = client
                .heartbeat_with_capabilities(&label, scr_snap.as_ref(), Some(&msg_cap))
                .await;
        }

        let status = self.status().await;
        self.emit_status(&status);
        Ok(perms)
    }

    pub fn boost_permission_watch(&self) {
        if let Ok(mut guard) = self.perm_watch.lock() {
            guard.boost_at(Instant::now());
        }
        self.perm_watch_notify.notify_one();
    }

    #[cfg(target_os = "macos")]
    pub fn wake_permission_watcher(&self) {
        self.perm_watch_notify.notify_one();
    }

    #[cfg(target_os = "macos")]
    fn next_permission_poll_interval(&self) -> Duration {
        self.perm_watch
            .lock()
            .map(|mut guard| guard.poll_interval_at(Instant::now()))
            .unwrap_or(PERM_WATCH_IDLE_INTERVAL)
    }

    #[cfg(target_os = "macos")]
    fn permission_watch_notify(&self) -> Arc<Notify> {
        Arc::clone(&self.perm_watch_notify)
    }

    fn observe_screen_permissions(&self, perms: ScreenPermissionsView) -> bool {
        self.perm_watch
            .lock()
            .map(|mut guard| guard.observe(perms))
            .unwrap_or(false)
    }

    async fn apply_screen_permissions_change(
        &self,
        perms: ScreenPermissionsView,
        emit_event: bool,
    ) -> DesktopHostBridgeStatusView {
        let (is_enterprise, screen_enabled, client_opt, label) = {
            let st = self.state.lock().await;
            (
                st.session
                    .as_ref()
                    .map(|s| s.is_enterprise)
                    .unwrap_or(false),
                st.screen_enabled,
                st.active_conn.as_ref().map(|a| a.client.clone()),
                st.session
                    .as_ref()
                    .map(|s| s.label.clone())
                    .unwrap_or_else(|| self.default_label.clone()),
            )
        };
        let cap = if is_enterprise {
            None
        } else {
            let screen_supported = DesktopHostScreenPlatform::is_screen_supported_sync();
            Some(HostScreenCapability {
                supported: Some(screen_supported),
                enabled: screen_supported && screen_enabled,
                permissions: HostScreenPermissions {
                    screen_recording: perms.screen_recording,
                    accessibility: perms.accessibility,
                },
                routes_ready: Some(screen_supported),
            })
        };
        *self.screen_cap_slot.write().await = cap.clone();

        let status = self.status_with_perms(perms).await;
        if emit_event {
            self.emit_status(&status);
        }

        if let Some(client) = client_opt {
            let msg_snap = self.messages_cap_slot.read().await.clone();
            tauri::async_runtime::spawn(async move {
                let _ = client
                    .heartbeat_with_capabilities(&label, cap.as_ref(), msg_snap.as_ref())
                    .await;
            });
        }

        status
    }

    /// Re-probe macOS TCC screen/accessibility permissions and immediately emit UI + server updates
    /// whenever a grant or revocation is observed.
    #[cfg(target_os = "macos")]
    pub async fn sync_screen_permissions_if_changed(&self) -> bool {
        let perms = probe_screen_permissions_async().await;
        if !self.observe_screen_permissions(perms) {
            return false;
        }
        let _ = self.apply_screen_permissions_change(perms, true).await;
        true
    }

    /// Fetch the latest host bridge status, syncing capability slots and pushing a heartbeat if OS
    /// screen/accessibility permissions changed since the last observation.
    pub async fn refresh_screen_permissions_and_status(&self) -> DesktopHostBridgeStatusView {
        let perms = probe_screen_permissions_async().await;
        if self.observe_screen_permissions(perms) {
            self.apply_screen_permissions_change(perms, true).await
        } else {
            self.status_with_perms(perms).await
        }
    }

    /// Trigger macOS TCC permission guidance and immediately push updated capabilities via heartbeat.
    pub async fn request_host_screen_permission(
        &self,
        permission: &str,
    ) -> DesktopResult<DesktopHostBridgeStatusView> {
        let perm = permission.to_owned();
        let perms = tokio::task::spawn_blocking(move || {
            let snap = DesktopHostScreenPlatform::request_permission_sync(&perm);
            ScreenPermissionsView {
                screen_recording: snap.screen_recording,
                accessibility: snap.accessibility,
            }
        })
        .await
        .unwrap_or_else(|_| current_screen_permissions_view());

        self.boost_permission_watch();
        self.observe_screen_permissions(perms);
        Ok(self.apply_screen_permissions_change(perms, true).await)
    }

    pub async fn status(&self) -> DesktopHostBridgeStatusView {
        let perms = current_screen_permissions_view();
        self.status_with_perms(perms).await
    }

    async fn status_with_perms(&self, perms: ScreenPermissionsView) -> DesktopHostBridgeStatusView {
        let screen_supported = DesktopHostScreenPlatform::is_screen_supported_sync();
        let screen_state = self.screen_controller.session_state().await;
        let (configured, connected, space_kind, label, error, screen_enabled, bn_info) = {
            let st = self.state.lock().await;
            let configured = st.session.is_some();
            let space_kind = st.session.as_ref().map(|s| {
                if s.is_enterprise {
                    "enterprise"
                } else {
                    "personal"
                }
                .to_owned()
            });
            let label = st
                .session
                .as_ref()
                .map(|s| s.label.clone())
                .unwrap_or_else(|| self.default_label.clone());
            let bn = st
                .active_conn
                .as_ref()
                .map(|a| (a.server_url.clone(), a.deployment_id, a.bn_engine.clone()));
            (
                configured,
                st.connected,
                space_kind,
                label,
                st.last_error.clone(),
                st.screen_enabled,
                bn,
            )
        };

        let browser_network = if let Some((srv_url, dep_id, engine_opt)) = bn_info {
            let allowed = dep_id
                .and_then(|d| self.consent_store.is_consented(&srv_url, d).ok())
                .unwrap_or(false);
            let (providing, active_streams, bn_err) = if let Some(eng) = engine_opt {
                let s = eng.status().await;
                (s.connected, s.active_streams, s.last_error)
            } else {
                (false, 0, None)
            };
            BrowserNetworkSharingView {
                supported: true,
                connected: connected && dep_id.is_some(),
                sharing_allowed: allowed,
                providing,
                server_url: Some(srv_url),
                deployment_id: dep_id.map(|d| d.to_string()),
                active_streams,
                last_error: bn_err,
            }
        } else {
            BrowserNetworkSharingView {
                supported: true,
                connected: false,
                sharing_allowed: false,
                providing: false,
                server_url: None,
                deployment_id: None,
                active_streams: 0,
                last_error: None,
            }
        };

        let is_ent_session = space_kind.as_deref() == Some("enterprise");
        let msg_snap = if is_ent_session {
            HostMessagesCapability {
                supported: false,
                enabled: false,
                permissions: Default::default(),
            }
        } else {
            self.messages_cap_slot
                .read()
                .await
                .clone()
                .unwrap_or(HostMessagesCapability {
                    supported: self.messages_handler.is_platform_supported(),
                    enabled: self.messages_handler.is_enabled(),
                    permissions: Default::default(),
                })
        };

        DesktopHostBridgeStatusView {
            machine_id: self.identity.machine_id.to_string(),
            label,
            configured,
            connected,
            space_kind,
            error,
            screen_supported,
            screen_enabled: screen_supported && screen_enabled,
            screen_session_state: match screen_state {
                ScreenSessionState::Idle => "idle".to_owned(),
                ScreenSessionState::Active => "active".to_owned(),
                ScreenSessionState::Stopped => "stopped".to_owned(),
            },
            screen_permissions: ScreenPermissionsView {
                screen_recording: perms.screen_recording,
                accessibility: perms.accessibility,
            },
            messages_supported: msg_snap.supported,
            messages_enabled: msg_snap.enabled,
            messages_permissions: msg_snap.permissions,
            browser_network,
        }
    }

    fn emit_status(&self, status: &DesktopHostBridgeStatusView) {
        if let Some(main_win) = self.app.get_webview_window(MAIN_WINDOW_LABEL) {
            let _ = main_win.emit(EVENT_HOST_BRIDGE_STATUS_CHANGED, status);
        }
    }
}

struct HostBridgeRunnerContext {
    app: AppHandle,
    identity: ResolvedMachineIdentity,
    consent_store: Arc<NetworkConsentStore>,
    screen_controller: Arc<ScreenController>,
    screen_cap_slot: Arc<RwLock<Option<HostScreenCapability>>>,
    messages_cap_slot: Arc<RwLock<Option<HostMessagesCapability>>>,
    dispatcher: Arc<HostBridgeDispatcher>,
    state: Arc<Mutex<ManagerState>>,
}

impl HostBridgeRunnerContext {
    async fn run_reconnect_loop(self, gen_id: u64, cfg: SessionConfig, cancel: CancellationToken) {
        let mut backoff_secs = 2u64;

        while !cancel.is_cancelled() {
            let res = self.run_single_session(gen_id, &cfg, cancel.clone()).await;
            if cancel.is_cancelled() {
                break;
            }
            let err_msg = res.err().map(|e| e.message().to_owned());
            {
                let mut st = self.state.lock().await;
                if st.generation != gen_id {
                    break;
                }
                st.connected = false;
                st.last_error = err_msg;
                if let Some(mut active) = st.active_conn.take() {
                    if let Some(bn) = active.bn_cancel.take() {
                        bn.cancel();
                    }
                    if let Some(h) = active.screen_stream_handle.take() {
                        h.abort();
                    }
                }
            }
            self.emit_main_status_hint().await;

            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
            }
            backoff_secs = (backoff_secs * 2).min(15);
        }
    }

    async fn run_single_session(
        &self,
        gen_id: u64,
        cfg: &SessionConfig,
        cancel: CancellationToken,
    ) -> Result<(), botseat_core::CoreError> {
        let client = MachineEnrollmentClient::new(&cfg.server_url)?;
        let owner_token = cfg.token.as_deref().unwrap_or("");
        let creds = client
            .enroll(
                owner_token,
                &EnrollRequestPayload {
                    machine_id: self.identity.machine_id,
                    label: cfg.label.clone(),
                    device_kind: HostDeviceKind::Desktop,
                    hardware_fingerprint: self.identity.hardware_fingerprint.clone(),
                },
            )
            .await?;

        let conn_id = client.connect().await?;
        let dep_id = client.fetch_browser_network_identity().await.ok();

        // Start BrowserNetworkProviderEngine automatically if user previously consented for (serverUrl, deploymentId)
        let mut bn_cancel = None;
        let mut bn_engine = None;
        if let Some(did) = dep_id
            && self
                .consent_store
                .is_consented(&cfg.server_url, did)
                .unwrap_or(false)
        {
            let (c, eng) = spawn_browser_network_provider(
                BrowserNetworkProviderConfig {
                    server_url: cfg.server_url.clone(),
                    machine_id: creds.machine_id,
                    credential: creds.credential.clone(),
                    connection_id: conn_id,
                    deployment_id: did,
                    max_window: DEFAULT_STREAM_WINDOW,
                },
                Arc::clone(&self.consent_store),
            );
            bn_cancel = Some(c);
            bn_engine = Some(eng);
        }

        // Start outbound screen stream publisher in personal space when screen control is enabled
        let mut screen_stream_handle = None;
        if !cfg.is_enterprise {
            let cap_enabled = self
                .screen_cap_slot
                .read()
                .await
                .as_ref()
                .is_some_and(|c| c.enabled);
            if cap_enabled {
                let publish_cfg = ScreenStreamPublishConfig {
                    server_url: cfg.server_url.clone(),
                    machine_id: creds.machine_id,
                    credential: creds.credential.clone(),
                    connection_id: conn_id,
                };
                if let Ok(handle) = self
                    .screen_controller
                    .frame_stream()
                    .connect_outbound(&publish_cfg)
                    .await
                {
                    screen_stream_handle = Some(handle);
                }
            }
        }

        {
            let mut st = self.state.lock().await;
            if st.generation != gen_id {
                if let Some(c) = bn_cancel {
                    c.cancel();
                }
                if let Some(h) = screen_stream_handle {
                    h.abort();
                }
                let _ = client.disconnect().await;
                return Ok(());
            }
            st.connected = true;
            st.last_error = None;
            st.active_conn = Some(ActiveConnectionRuntime {
                server_url: cfg.server_url.clone(),
                client: client.clone(),
                deployment_id: dep_id,
                bn_cancel,
                bn_engine,
                screen_stream_handle,
            });
        }

        self.emit_main_status_hint().await;

        let mut worker = HostBridgeWorker::new(
            client.clone(),
            creds.machine_id,
            cfg.label.clone(),
            Arc::clone(&self.dispatcher),
        )
        .with_screen_capability_handle(Arc::clone(&self.screen_cap_slot));

        if !cfg.is_enterprise {
            worker = worker
                .with_messages_capability_handle(Arc::clone(&self.messages_cap_slot))
                .with_screen_controller(Arc::clone(&self.screen_controller));
        }

        let res = worker.run(cancel).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), client.disconnect()).await;
        res
    }

    async fn emit_main_status_hint(&self) {
        if let Some(mgr) = self.app.try_state::<DesktopHostBridgeManager>() {
            let status = mgr.status().await;
            mgr.emit_status(&status);
        }
    }
}

fn spawn_browser_network_provider(
    cfg: BrowserNetworkProviderConfig,
    consent_store: Arc<NetworkConsentStore>,
) -> (CancellationToken, Arc<BrowserNetworkProviderEngine>) {
    let cancel = CancellationToken::new();
    let engine = Arc::new(BrowserNetworkProviderEngine::new(cfg));

    // Main reconnect loop + 5-second desktop network interface change watcher (`FP-092`)
    let eng_run = Arc::clone(&engine);
    let cancel_run = cancel.clone();
    tauri::async_runtime::spawn(async move {
        let mut backoff = 2u64;
        while !cancel_run.is_cancelled() {
            let session_cancel = cancel_run.child_token();
            let watch_cancel = session_cancel.clone();
            let watcher_task = tauri::async_runtime::spawn(async move {
                let watcher = DesktopNetworkWatcher::new(Duration::from_secs(5));
                watcher.watch(sample_non_loopback_addrs, watch_cancel).await;
            });

            let _ = eng_run
                .run_session(Some(&consent_store), session_cancel.clone())
                .await;
            session_cancel.cancel();
            watcher_task.abort();

            if cancel_run.is_cancelled() {
                break;
            }
            tokio::select! {
                biased;
                _ = cancel_run.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
            }
            backoff = (backoff * 2).min(15);
        }
    });

    (cancel, engine)
}

fn sample_non_loopback_addrs() -> Vec<String> {
    let mut addrs = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
        && sock.connect("1.1.1.1:80").is_ok()
        && let Ok(local) = sock.local_addr()
        && !local.ip().is_loopback()
    {
        addrs.push(local.ip().to_string());
    }
    if let Ok(sock) = std::net::UdpSocket::bind("[::]:0")
        && sock.connect("[2606:4700:4700::1111]:80").is_ok()
        && let Ok(local) = sock.local_addr()
        && !local.ip().is_loopback()
    {
        addrs.push(local.ip().to_string());
    }
    addrs
}

fn normalize_http_origin(raw: &str) -> DesktopResult<String> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| DesktopError::invalid_input("Invalid server URL for host bridge"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(DesktopError::invalid_input(
            "Host bridge server URL must use http:// or https://",
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| DesktopError::invalid_input("Host bridge server URL missing host"))?;
    let origin = match parsed.port() {
        Some(p) => format!("{}://{}:{}", parsed.scheme(), host, p),
        None => format!("{}://{}", parsed.scheme(), host),
    };
    Ok(origin)
}

fn detect_host_label() -> String {
    if let Ok(env_name) = std::env::var("BOTSEAT_HOST_LABEL")
        && !env_name.trim().is_empty()
    {
        return env_name.trim().to_owned();
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("scutil")
            .args(["--get", "ComputerName"])
            .output()
            && out.status.success()
        {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !name.is_empty() {
                return name;
            }
        }
    }
    if let Ok(out) = std::process::Command::new("hostname").output()
        && out.status.success()
    {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !name.is_empty() {
            return name;
        }
    }
    "BotSeat Desktop".to_owned()
}

// ---------------------------------------------------------------------------
// Tauri IPC commands (strict window-label isolation via `window.rs`)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn host_bridge_configure(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
    req: HostBridgeConfigureRequest,
) -> DesktopResult<DesktopHostBridgeStatusView> {
    ensure_main_window(&window, "host_bridge_configure")?;
    mgr.configure(req).await
}

#[tauri::command]
pub async fn host_bridge_stop(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
) -> DesktopResult<()> {
    ensure_main_window(&window, "host_bridge_stop")?;
    mgr.stop().await;
    Ok(())
}

/// Starts a lightweight background watcher on macOS that detects Screen Recording and Accessibility
/// permission grants/revocations in real time and pushes `host-bridge:status-changed` + heartbeats.
pub fn start_macos_permission_watcher(app: AppHandle) {
    #[cfg(target_os = "macos")]
    {
        tauri::async_runtime::spawn(async move {
            loop {
                let Some(mgr) = app.try_state::<DesktopHostBridgeManager>() else {
                    return;
                };
                let interval = mgr.next_permission_poll_interval();
                let notify = mgr.permission_watch_notify();
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = notify.notified() => {}
                }
                if let Some(mgr) = app.try_state::<DesktopHostBridgeManager>() {
                    let _ = mgr.sync_screen_permissions_if_changed().await;
                }
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
    }
}

#[tauri::command]
pub async fn host_bridge_status(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
) -> DesktopResult<DesktopHostBridgeStatusView> {
    ensure_main_window(&window, "host_bridge_status")?;
    Ok(mgr.refresh_screen_permissions_and_status().await)
}

#[tauri::command]
pub async fn browser_network_sharing_status(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
) -> DesktopResult<BrowserNetworkSharingView> {
    ensure_main_window(&window, "browser_network_sharing_status")?;
    Ok(mgr.status().await.browser_network)
}

#[tauri::command]
pub async fn browser_network_set_sharing(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
    enabled: bool,
) -> DesktopResult<BrowserNetworkSharingView> {
    ensure_main_window(&window, "browser_network_set_sharing")?;
    mgr.set_browser_network_sharing(enabled).await
}

#[tauri::command]
pub async fn host_screen_set_enabled(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
    prefs: State<'_, PrefsStore>,
    enabled: bool,
) -> DesktopResult<DesktopHostBridgeStatusView> {
    ensure_main_window(&window, "host_screen_set_enabled")?;
    mgr.set_host_screen_enabled(&prefs, enabled).await
}

#[tauri::command]
pub async fn host_screen_request_permission(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
    permission: String,
) -> DesktopResult<DesktopHostBridgeStatusView> {
    ensure_main_window(&window, "host_screen_request_permission")?;
    mgr.request_host_screen_permission(&permission).await
}

#[tauri::command]
pub async fn host_messages_set_enabled(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
    prefs: State<'_, PrefsStore>,
    enabled: bool,
) -> DesktopResult<DesktopHostBridgeStatusView> {
    ensure_main_window(&window, "host_messages_set_enabled")?;
    mgr.set_host_messages_enabled(&prefs, enabled).await
}

#[tauri::command]
pub async fn host_messages_permissions(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
) -> DesktopResult<HostMessagesPermissions> {
    ensure_main_window(&window, "host_messages_permissions")?;
    Ok(mgr.messages_permissions().await)
}

#[tauri::command]
pub async fn host_messages_request_permission(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
    grant: String,
) -> DesktopResult<HostMessagesPermissions> {
    ensure_main_window(&window, "host_messages_request_permission")?;
    mgr.request_messages_permission(&grant).await
}

#[tauri::command]
pub fn host_screen_overlay_ready(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
) -> DesktopResult<()> {
    ensure_window_in(
        &window,
        &[
            MAIN_WINDOW_LABEL,
            HOST_SCREEN_OVERLAY_LABEL,
            HOST_SCREEN_BORDER_LABEL,
        ],
        "host_screen_overlay_ready",
    )?;
    mgr.screen_platform().overlay().on_overlay_ready();
    Ok(())
}

#[tauri::command]
pub async fn host_screen_stop(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
) -> DesktopResult<()> {
    ensure_window_in(
        &window,
        &[MAIN_WINDOW_LABEL, HOST_SCREEN_OVERLAY_LABEL],
        "host_screen_stop",
    )?;
    mgr.screen_controller()
        .handle_user_input_event(UserInputEvent::OverlayStopClicked)
        .await;
    let status = mgr.status().await;
    mgr.emit_status(&status);
    Ok(())
}

#[tauri::command]
pub async fn host_screen_resume(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
) -> DesktopResult<()> {
    ensure_window_in(
        &window,
        &[MAIN_WINDOW_LABEL, HOST_SCREEN_OVERLAY_LABEL],
        "host_screen_resume",
    )?;
    mgr.screen_controller().resume_from_stopped().await;
    let status = mgr.status().await;
    mgr.emit_status(&status);
    Ok(())
}

#[tauri::command]
pub fn host_screen_confirm_ready(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
) -> DesktopResult<()> {
    ensure_window_in(
        &window,
        &[MAIN_WINDOW_LABEL, HOST_SCREEN_CONFIRM_LABEL],
        "host_screen_confirm_ready",
    )?;
    mgr.screen_platform().confirm_responder().on_window_ready();
    Ok(())
}

#[tauri::command]
pub fn host_screen_confirm_respond(
    window: WebviewWindow,
    mgr: State<'_, DesktopHostBridgeManager>,
    request_id: String,
    confirmed: bool,
) -> DesktopResult<bool> {
    ensure_window_in(
        &window,
        &[MAIN_WINDOW_LABEL, HOST_SCREEN_CONFIRM_LABEL],
        "host_screen_confirm_respond",
    )?;
    Ok(mgr
        .screen_platform()
        .confirm_responder()
        .respond(&request_id, confirmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_valid_http_and_https_origins() {
        assert_eq!(
            normalize_http_origin("http://127.0.0.1:8787/api/v0").unwrap(),
            "http://127.0.0.1:8787"
        );
        assert_eq!(
            normalize_http_origin("https://botseat.example.com/").unwrap(),
            "https://botseat.example.com"
        );
        assert!(normalize_http_origin("ftp://example.com").is_err());
        assert!(normalize_http_origin("not-a-url").is_err());
    }

    #[test]
    fn screen_permission_watch_state_detects_changes_and_boost_window() {
        let initial = ScreenPermissionsView {
            screen_recording: false,
            accessibility: false,
        };
        let mut watch = ScreenPermissionWatchState::new(initial);
        let t0 = Instant::now();

        assert_eq!(watch.poll_interval_at(t0), PERM_WATCH_IDLE_INTERVAL);
        assert!(!watch.observe(initial));

        watch.boost_at(t0);
        assert_eq!(
            watch.poll_interval_at(t0 + Duration::from_secs(1)),
            PERM_WATCH_FAST_INTERVAL
        );
        assert_eq!(
            watch.poll_interval_at(t0 + PERM_WATCH_FAST_WINDOW + Duration::from_millis(1)),
            PERM_WATCH_IDLE_INTERVAL
        );

        let granted_screen = ScreenPermissionsView {
            screen_recording: true,
            accessibility: false,
        };
        assert!(watch.observe(granted_screen));
        assert!(!watch.observe(granted_screen));

        let revoked_screen = ScreenPermissionsView {
            screen_recording: false,
            accessibility: false,
        };
        assert!(watch.observe(revoked_screen));
    }
}

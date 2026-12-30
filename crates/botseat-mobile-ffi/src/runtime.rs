//! Global `MobileCoreRuntime` coordinating per-space storage, HTTP, SyncEngine, Outbox, and broadcast streams.

use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use chrono::Utc;
use reqwest::Method;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::auth;
use crate::egress::{EgressStatusSnapshot, MobileEgressManager};
use crate::error::MobileError;
use crate::fingerprint::{derive_hardware_fingerprint, derive_mobile_machine_id};
use crate::http_client::MobileHttpClient;
use crate::migration::{
    LegacyAndroidMigrationPayload, LegacyIosMigrationPayload, MigrationReport,
    claim_unmatched_migrations, migrate_legacy_android, migrate_legacy_ios,
};
use crate::outbox::{enqueue_optimistic, flush_outbox_item, flush_pending_outbox};
use crate::space_guard::{EnterpriseFailClosedGuard, check_enterprise_write_allowed};
use crate::storage::StorageManager;
use crate::sync::{SyncConfig, SyncEngine};
use crate::types::{
    BootstrapSnapshot, ChannelFeedDelta, DraftPayload, HeartbeatEvent, LocalAttachmentRef,
    MobileHandshake, MobileInitConfig, MobileSpaceSession, NativeHeader, NativePushCredentials,
    OutboxMessageEntry, ProjectionDelta, SendMessageRequest, SignInRequest, SpacePolicySnapshot,
};
use crate::voice::{
    LiveVoiceEvent, MobileVoiceManager, StartLiveVoiceRequest, VoiceSessionHandleDto,
};

pub const MOBILE_CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MOBILE_PROTOCOL_VERSION: u32 = 2;

static RUNTIME: OnceLock<RwLock<Option<Arc<MobileCoreRuntime>>>> = OnceLock::new();

fn runtime_slot() -> &'static RwLock<Option<Arc<MobileCoreRuntime>>> {
    RUNTIME.get_or_init(|| RwLock::new(None))
}

/// Access the currently initialized global runtime.
pub fn current_runtime() -> Result<Arc<MobileCoreRuntime>, MobileError> {
    let guard = runtime_slot().read().unwrap_or_else(|e| e.into_inner());
    guard.clone().ok_or_else(|| {
        MobileError::validation(
            "mobile_core_not_initialized",
            "移动端内核尚未初始化，请先调用 mobile_init。",
            "MobileCoreRuntime is not initialized; call mobile_init first",
        )
    })
}

/// Initialize (or re-initialize in tests) the global `MobileCoreRuntime`.
pub fn init_global_runtime(
    config: MobileInitConfig,
) -> Result<(Arc<MobileCoreRuntime>, MobileHandshake), MobileError> {
    let rt = Arc::new(MobileCoreRuntime::new(config)?);
    let handshake = rt.handshake()?;
    {
        let mut guard = runtime_slot().write().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = guard.take() {
            prev.stop_sync();
        }
        *guard = Some(Arc::clone(&rt));
    }
    Ok((rt, handshake))
}

pub struct MobileCoreRuntime {
    storage: Arc<StorageManager>,
    http: MobileHttpClient,
    platform: String,
    proj_tx: broadcast::Sender<ProjectionDelta>,
    feed_tx: broadcast::Sender<ChannelFeedDelta>,
    policy_tx: broadcast::Sender<SpacePolicySnapshot>,
    sync_cancel: RwLock<Option<CancellationToken>>,
    voice: MobileVoiceManager,
    egress: MobileEgressManager,
}

impl MobileCoreRuntime {
    pub fn new(config: MobileInitConfig) -> Result<Self, MobileError> {
        let storage = Arc::new(StorageManager::new(&config.data_dir, &config.master_key)?);
        let http = MobileHttpClient::new(&config.platform, &config.client_version)?;

        // Derive and persist machine_id & hardware_fingerprint ONLY if not yet persisted
        if let Some(raw_hw) = config
            .raw_hardware_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if storage.get_persisted_machine_id()?.is_none() {
                let derived = derive_mobile_machine_id(&config.platform, raw_hw);
                storage.set_persisted_machine_id(&derived)?;
            }
            if storage.get_persisted_hardware_fingerprint()?.is_none() {
                let fp = derive_hardware_fingerprint(&config.platform, raw_hw);
                storage.set_persisted_hardware_fingerprint(&fp)?;
            }
        }

        let (proj_tx, _) = broadcast::channel(256);
        let (feed_tx, _) = broadcast::channel(256);
        let (policy_tx, _) = broadcast::channel(64);

        Ok(Self {
            storage,
            http,
            platform: config.platform,
            proj_tx,
            feed_tx,
            policy_tx,
            sync_cancel: RwLock::new(None),
            voice: MobileVoiceManager::new(),
            egress: MobileEgressManager::new(),
        })
    }

    pub fn handshake(&self) -> Result<MobileHandshake, MobileError> {
        Ok(MobileHandshake {
            core_version: MOBILE_CORE_VERSION.to_owned(),
            protocol_version: MOBILE_PROTOCOL_VERSION,
            platform: self.platform.clone(),
            machine_id: self.storage.get_persisted_machine_id()?,
            active_space_partition_key: self.storage.get_active_partition()?,
        })
    }

    pub fn heartbeat_sample(seq: u64) -> HeartbeatEvent {
        HeartbeatEvent {
            seq,
            timestamp_ms: Utc::now().timestamp_millis(),
            core_version: MOBILE_CORE_VERSION.to_owned(),
        }
    }

    pub fn subscribe_projections(&self) -> broadcast::Receiver<ProjectionDelta> {
        self.proj_tx.subscribe()
    }

    pub fn subscribe_channel_feed(&self) -> broadcast::Receiver<ChannelFeedDelta> {
        self.feed_tx.subscribe()
    }

    pub fn subscribe_space_policy(&self) -> broadcast::Receiver<SpacePolicySnapshot> {
        self.policy_tx.subscribe()
    }

    pub fn active_session(&self) -> Result<MobileSpaceSession, MobileError> {
        let pk = self.storage.get_active_partition()?.ok_or_else(|| {
            MobileError::auth_required(
                "当前没有已登录的活动空间。",
                "No active signed-in space partition",
            )
        })?;
        self.storage
            .open_meta()?
            .get_saved_space(&pk)?
            .ok_or_else(|| {
                MobileError::auth_required(
                    "未找到当前空间的会话记录。",
                    "Active space session record not found",
                )
            })
    }

    pub fn list_saved_spaces(&self) -> Result<Vec<MobileSpaceSession>, MobileError> {
        self.storage.open_meta()?.list_saved_spaces()
    }

    pub async fn sign_in(&self, req: SignInRequest) -> Result<MobileSpaceSession, MobileError> {
        self.stop_sync();
        let session = auth::sign_in(&self.http, &self.storage, &req).await?;
        let _ = claim_unmatched_migrations(&self.storage, &session);
        let snap = EnterpriseFailClosedGuard::from_session(&session).snapshot();
        let _ = self.policy_tx.send(snap);
        Ok(session)
    }

    fn handle_auth_error_if_401(&self, err: &MobileError) {
        if err.http_status == Some(401) {
            self.stop_sync();
            let _ = self.proj_tx.send(ProjectionDelta {
                sync_state: crate::types::SyncState::AuthRequired,
                cursor: 0,
                topic: "auth.required".to_owned(),
                entity_id: None,
                payload_json: "{}".to_owned(),
            });
        }
    }

    pub async fn bootstrap_active_space(&self) -> Result<BootstrapSnapshot, MobileError> {
        let session = self.active_session()?;
        match auth::fetch_bootstrap(&self.http, &self.storage, &session).await {
            Ok(snap) => Ok(snap),
            Err(err) => {
                self.handle_auth_error_if_401(&err);
                if session.space_kind == crate::types::MobileSpaceKind::Enterprise
                    && err.kind == crate::error::MobileErrorKind::Transport
                {
                    let mut guard = EnterpriseFailClosedGuard::from_session(&session);
                    let _ = guard
                        .apply_hub_status(false, botseat_core::enums::SpacePolicyState::Active);
                    let mut updated = session;
                    updated.connection_state = guard.state();
                    let _ = self
                        .storage
                        .open_meta()
                        .and_then(|m| m.upsert_saved_space(&updated));
                    let _ = self.policy_tx.send(guard.snapshot());
                }
                Err(err)
            }
        }
    }

    pub fn switch_saved_space(
        &self,
        partition_key: &str,
    ) -> Result<MobileSpaceSession, MobileError> {
        self.stop_sync();
        let session = self
            .storage
            .open_meta()?
            .get_saved_space(partition_key)?
            .ok_or_else(|| {
                MobileError::validation(
                    "space_not_found",
                    "未找到目标已保存空间。",
                    format!("Saved space '{partition_key}' not found"),
                )
            })?;
        self.storage.set_active_partition(Some(partition_key))?;
        let snap = EnterpriseFailClosedGuard::from_session(&session).snapshot();
        let _ = self.policy_tx.send(snap);
        Ok(session)
    }

    pub async fn sign_out(&self, partition_key: &str, wipe_local: bool) -> Result<(), MobileError> {
        self.stop_sync();
        auth::sign_out(&self.http, &self.storage, partition_key, wipe_local).await
    }

    pub fn save_draft(&self, channel_id: &str, draft: &DraftPayload) -> Result<(), MobileError> {
        let session = self.active_session()?;
        let part = self.storage.open_partition(&session.space_partition_key)?;
        part.save_draft(channel_id, draft)
    }

    pub fn load_draft(&self, channel_id: &str) -> Result<Option<DraftPayload>, MobileError> {
        let session = self.active_session()?;
        let part = self.storage.open_partition(&session.space_partition_key)?;
        part.load_draft(channel_id)
    }

    pub async fn send_message_optimistic(
        &self,
        req: SendMessageRequest,
        attempt_immediate_send: bool,
    ) -> Result<OutboxMessageEntry, MobileError> {
        let session = self.active_session()?;
        let entry = enqueue_optimistic(&self.storage, &session.space_partition_key, &req)?;

        // Immediate local echo on ChannelFeedDelta
        let _ = self.feed_tx.send(ChannelFeedDelta {
            channel_id: entry.channel_id.clone(),
            client_id: Some(entry.client_id.clone()),
            server_message_id: None,
            sequence: None,
            content: entry.content.clone(),
            outbox_status: Some(entry.status),
            is_local_echo: true,
            topic: "outbox.enqueued".to_owned(),
        });

        if !attempt_immediate_send {
            return Ok(entry);
        }

        match flush_outbox_item(&self.http, &self.storage, &session, &entry.client_id).await {
            Ok(updated) => {
                let _ = self.feed_tx.send(ChannelFeedDelta {
                    channel_id: updated.channel_id.clone(),
                    client_id: Some(updated.client_id.clone()),
                    server_message_id: updated.server_message_id.clone(),
                    sequence: updated.server_sequence,
                    content: updated.content.clone(),
                    outbox_status: Some(updated.status),
                    is_local_echo: false,
                    topic: "outbox.reconciled".to_owned(),
                });
                Ok(updated)
            }
            Err(err) if err.retryable => {
                // Offline / transient network error: keep safely in outbox and return updated entry
                let part = self.storage.open_partition(&session.space_partition_key)?;
                Ok(part.get_outbox_item(&entry.client_id)?.unwrap_or(entry))
            }
            Err(err) => {
                self.handle_auth_error_if_401(&err);
                Err(err)
            }
        }
    }

    pub fn list_outbox(
        &self,
        channel_id: Option<&str>,
    ) -> Result<Vec<OutboxMessageEntry>, MobileError> {
        let session = self.active_session()?;
        let part = self.storage.open_partition(&session.space_partition_key)?;
        part.list_outbox_items(channel_id)
    }

    pub async fn retry_outbox_item(
        &self,
        client_id: &str,
    ) -> Result<OutboxMessageEntry, MobileError> {
        let session = self.active_session()?;
        match flush_outbox_item(&self.http, &self.storage, &session, client_id).await {
            Ok(entry) => Ok(entry),
            Err(err) => {
                self.handle_auth_error_if_401(&err);
                Err(err)
            }
        }
    }

    pub async fn flush_outbox(&self) -> Result<Vec<OutboxMessageEntry>, MobileError> {
        let session = self.active_session()?;
        match flush_pending_outbox(&self.http, &self.storage, &session).await {
            Ok(entries) => Ok(entries),
            Err(err) => {
                self.handle_auth_error_if_401(&err);
                Err(err)
            }
        }
    }

    pub fn start_sync(&self) -> Result<(), MobileError> {
        let session = self.active_session()?;
        self.stop_sync();

        let cancel = CancellationToken::new();
        {
            let mut guard = self.sync_cancel.write().unwrap_or_else(|e| e.into_inner());
            *guard = Some(cancel.clone());
        }

        let engine = SyncEngine::new(
            self.http.clone(),
            Arc::clone(&self.storage),
            session,
            SyncConfig::default(),
            self.proj_tx.clone(),
            self.feed_tx.clone(),
        );
        tokio::spawn(engine.run(cancel));
        Ok(())
    }

    pub fn stop_sync(&self) {
        let mut guard = self.sync_cancel.write().unwrap_or_else(|e| e.into_inner());
        if let Some(cancel) = guard.take() {
            cancel.cancel();
        }
    }

    pub async fn probe_server(
        &self,
        server_url: &str,
        space_kind: crate::types::MobileSpaceKind,
    ) -> Result<String, MobileError> {
        let trimmed = server_url.trim();
        if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
            return Err(MobileError::validation(
                "invalid_server_url",
                "服务器地址必须以 http:// 或 https:// 开头。",
                format!("Invalid server URL: {trimmed}"),
            ));
        }
        let (_status, val) = self
            .http
            .request_public_json(
                trimmed,
                space_kind,
                Method::GET,
                "/api/v0/auth/config",
                None,
                Duration::from_secs(10),
            )
            .await?;
        serde_json::to_string(&val).map_err(|e| {
            MobileError::transport(
                "json_serialize_failed",
                "序列化服务端响应失败。",
                e.to_string(),
            )
        })
    }

    /// Server URL, session token and required headers of the active space for native
    /// background push code. `None` when no token is stored (auth-disabled servers).
    pub fn native_push_credentials(&self) -> Result<Option<NativePushCredentials>, MobileError> {
        let session = self.active_session()?;
        let Some(token) = self
            .storage
            .load_session_token(&session.space_partition_key)?
            .filter(|t| !t.trim().is_empty())
        else {
            return Ok(None);
        };
        Ok(Some(NativePushCredentials {
            server_url: session.server_url.trim_end_matches('/').to_owned(),
            token,
            headers: self
                .http
                .space_header_pairs(session.space_kind)
                .into_iter()
                .map(|(name, value)| NativeHeader { name, value })
                .collect(),
        }))
    }

    pub async fn api_request(
        &self,
        method: &str,
        api_path: &str,
        body_json: Option<&str>,
    ) -> Result<String, MobileError> {
        let req_method = Method::from_bytes(method.trim().to_ascii_uppercase().as_bytes())
            .map_err(|e| {
                MobileError::validation(
                    "invalid_http_method",
                    "不支持的 HTTP 请求方法。",
                    format!("Invalid HTTP method '{method}': {e}"),
                )
            })?;
        let body_val = match body_json.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(serde_json::from_str::<serde_json::Value>(raw).map_err(|e| {
                MobileError::validation(
                    "invalid_json_body",
                    "请求体 JSON 格式无效。",
                    format!("Invalid JSON body: {e}"),
                )
            })?),
            None => None,
        };
        let session = self.active_session()?;
        let token = self
            .storage
            .load_session_token(&session.space_partition_key)?;
        match self
            .http
            .request_json(
                &session,
                token.as_deref(),
                req_method,
                api_path,
                body_val.as_ref(),
                Duration::from_secs(20),
            )
            .await
        {
            Ok((_status, val)) => serde_json::to_string(&val).map_err(|e| {
                MobileError::transport(
                    "json_serialize_failed",
                    "序列化服务端响应失败。",
                    e.to_string(),
                )
            }),
            Err(err) => {
                self.handle_auth_error_if_401(&err);
                if session.space_kind == crate::types::MobileSpaceKind::Enterprise
                    && err.kind == crate::error::MobileErrorKind::Transport
                {
                    let mut guard = EnterpriseFailClosedGuard::from_session(&session);
                    let _ = guard
                        .apply_hub_status(false, botseat_core::enums::SpacePolicyState::Active);
                    let mut updated = session;
                    updated.connection_state = guard.state();
                    let _ = self
                        .storage
                        .open_meta()
                        .and_then(|m| m.upsert_saved_space(&updated));
                    let _ = self.policy_tx.send(guard.snapshot());
                }
                Err(err)
            }
        }
    }

    /// Authenticated request with a raw binary body; returns the JSON response as a string.
    pub async fn api_upload_bytes(
        &self,
        method: &str,
        api_path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<String, MobileError> {
        let req_method = Method::from_bytes(method.trim().to_ascii_uppercase().as_bytes())
            .map_err(|e| {
                MobileError::validation(
                    "invalid_http_method",
                    "不支持的 HTTP 请求方法。",
                    format!("Invalid HTTP method '{method}': {e}"),
                )
            })?;
        let session = self.active_session()?;
        let token = self
            .storage
            .load_session_token(&session.space_partition_key)?;
        match self
            .http
            .request_upload(
                &session,
                token.as_deref(),
                req_method,
                api_path,
                content_type,
                body,
                Duration::from_secs(60),
            )
            .await
        {
            Ok((_status, val)) => serde_json::to_string(&val).map_err(|e| {
                MobileError::transport(
                    "json_serialize_failed",
                    "序列化服务端响应失败。",
                    e.to_string(),
                )
            }),
            Err(err) => {
                self.handle_auth_error_if_401(&err);
                Err(err)
            }
        }
    }

    pub async fn api_get_bytes(&self, api_path: &str) -> Result<Vec<u8>, MobileError> {
        let session = self.active_session()?;
        let token = self
            .storage
            .load_session_token(&session.space_partition_key)?;
        match self
            .http
            .request_bytes(
                &session,
                token.as_deref(),
                api_path,
                Duration::from_secs(15),
            )
            .await
        {
            Ok(bytes) => Ok(bytes),
            Err(err) => {
                self.handle_auth_error_if_401(&err);
                Err(err)
            }
        }
    }

    pub async fn upload_asset_file(
        &self,
        file_path: &str,
        file_name: &str,
        mime_type: &str,
    ) -> Result<LocalAttachmentRef, MobileError> {
        let session = self.active_session()?;
        let token = self
            .storage
            .load_session_token(&session.space_partition_key)?;
        match self
            .http
            .upload_asset_file(
                &session,
                token.as_deref(),
                std::path::Path::new(file_path),
                file_name,
                mime_type,
                Duration::from_secs(120),
            )
            .await
        {
            Ok(att) => Ok(att),
            Err(err) => {
                self.handle_auth_error_if_401(&err);
                Err(err)
            }
        }
    }

    pub fn next_presence_seq(&self) -> Result<i64, MobileError> {
        let session = self.active_session()?;
        self.storage
            .next_presence_seq(&session.space_partition_key, Utc::now().timestamp_millis())
    }

    pub fn secure_kv_put(&self, key: &str, value: &str) -> Result<(), MobileError> {
        let session = self.active_session()?;
        self.storage
            .put_client_kv(&session.space_partition_key, key, value)
    }

    pub fn secure_kv_get(&self, key: &str) -> Result<Option<String>, MobileError> {
        let session = self.active_session()?;
        self.storage
            .get_client_kv(&session.space_partition_key, key)
    }

    pub fn secure_kv_delete(&self, key: &str) -> Result<(), MobileError> {
        let session = self.active_session()?;
        self.storage
            .delete_client_kv(&session.space_partition_key, key)
    }

    pub fn guard_enterprise_write_path(
        &self,
        http_method: &str,
        api_path: &str,
    ) -> Result<(), MobileError> {
        let session = self.active_session()?;
        check_enterprise_write_allowed(&session, http_method, api_path)
    }

    pub fn migrate_legacy_android(
        &self,
        payload: &LegacyAndroidMigrationPayload,
    ) -> Result<MigrationReport, MobileError> {
        migrate_legacy_android(&self.storage, payload)
    }

    pub fn migrate_legacy_ios(
        &self,
        payload: &LegacyIosMigrationPayload,
    ) -> Result<MigrationReport, MobileError> {
        migrate_legacy_ios(&self.storage, payload)
    }

    // --- Real-Time Voice (Opus + SPSC Ring + `botseat-voice.v1`) ---

    pub fn subscribe_live_voice(&self) -> broadcast::Receiver<LiveVoiceEvent> {
        self.voice.subscribe()
    }

    pub async fn voice_start_session(
        &self,
        req: StartLiveVoiceRequest,
    ) -> Result<VoiceSessionHandleDto, MobileError> {
        let session = self.active_session()?;
        let token = self
            .storage
            .load_session_token(&session.space_partition_key)?;
        let instance_id = self
            .storage
            .get_persisted_machine_id()?
            .unwrap_or_else(|| "mobile-client".to_owned());
        self.voice
            .start_session(
                &self.http,
                &session,
                token.as_deref(),
                &self.platform,
                &instance_id,
                req,
            )
            .await
    }

    pub async fn voice_stop_session(&self, session_id: &str) -> Result<(), MobileError> {
        let session = self.active_session()?;
        let token = self
            .storage
            .load_session_token(&session.space_partition_key)?;
        self.voice
            .stop_session(&self.http, &session, token.as_deref(), session_id)
            .await
    }

    pub fn voice_control_action(
        &self,
        action: &str,
        value_u32: Option<u32>,
    ) -> Result<(), MobileError> {
        self.voice.control_action(action, value_u32)
    }

    pub fn voice_notify_audio_interruption(&self, kind: &str) -> Result<(), MobileError> {
        self.voice.notify_audio_interruption(kind)
    }

    // --- Browser Network Sharing (`botseat-host-bridge::browser_network`) ---

    pub fn subscribe_network_egress(&self) -> broadcast::Receiver<EgressStatusSnapshot> {
        self.egress.subscribe()
    }

    pub async fn egress_set_enabled(
        &self,
        enabled: bool,
        device_label: String,
    ) -> Result<EgressStatusSnapshot, MobileError> {
        let session = self.active_session()?;
        let token = self
            .storage
            .load_session_token(&session.space_partition_key)?;
        self.egress
            .set_enabled(
                &self.http,
                &self.storage,
                &self.platform,
                &session,
                token.as_deref(),
                enabled,
                device_label,
            )
            .await
    }

    pub fn egress_status(&self) -> Result<EgressStatusSnapshot, MobileError> {
        let mid = self.storage.get_persisted_machine_id()?;
        Ok(self.egress.snapshot(mid.as_deref()))
    }

    pub fn egress_notify_lifecycle(
        &self,
        is_foreground: bool,
    ) -> Result<EgressStatusSnapshot, MobileError> {
        let mid = self.storage.get_persisted_machine_id()?;
        Ok(self
            .egress
            .notify_lifecycle(&self.http, is_foreground, mid.as_deref()))
    }

    pub fn egress_notify_network_change(&self) -> Result<EgressStatusSnapshot, MobileError> {
        let mid = self.storage.get_persisted_machine_id()?;
        Ok(self
            .egress
            .notify_network_change(&self.http, mid.as_deref()))
    }
}

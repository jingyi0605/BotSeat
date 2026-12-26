//! Central `VoiceService` orchestrating voice session CRUD, concurrency & participant guards,
//! single-use WS tickets, Origin verification, serialized settings hot-switching revocation,
//! group voice turn commitment / streaming speech / settlement, and dual-brain assembly
//! (`Spec 009`, `FP-067` .. `FP-070`).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::OwnershipGuard;
use botseat_core::enums::{ChannelKind, JobQueueName, VoiceSessionStatus};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{EnqueueJob, VoiceSession, VoiceTurn};
use botseat_core::voice::{
    CreateVoiceSessionRequest, GEMINI_VOICE_NAMES, LiveVoiceSeedContext, LiveVoiceSeedInput,
    MAX_GROUP_VOICE_PARTICIPANTS, VOICE_MAX_CONCURRENT_SESSIONS, VOICE_MAX_SESSION_MS,
    VOICE_SUBPROTOCOL, VOICE_TICKET_PREFIX, VoiceAudioConfig, VoiceCapabilitiesView,
    VoiceDataLocation, VoiceFeature, VoiceParticipant, VoiceProviderKind, VoiceRouteSummary,
    VoiceSessionLimits, VoiceSessionTicketView, build_live_voice_seed_context,
    resolve_coordinated_voice_responders, resolve_effective_realtime_engine,
    resolve_voice_for_tts_route, resolve_voice_responders, voice_turn_client_id,
};
use botseat_db::{JobQueueRepo, Spec005BotRepo, Spec005ChatRepo, Spec005GroupRepo, VoiceRepo};
use botseat_messaging::voice::{
    ResolvedVoiceStageConfig, VoiceProviderRegistry, VoiceSttFactory, VoiceTtsFactory,
};
use chrono::{DateTime, Utc};
use rand::RngCore;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};
use crate::host_bridge::HostBridgeState;
use crate::model_gateway::hub_client::HubModelClient;
use crate::screen_vnc::normalize_vnc_origin;
use crate::voice::brain::{HttpStreamInferClient, RealtimeVoiceBrain, StreamInferClient};
use crate::voice::cascaded_brain::CascadedVoiceBrain;
use crate::voice::check::{VoiceCheckRequest, run_voice_check};
use crate::voice::connection::{
    ActiveVoiceConnHandle, LiveBrainWiring, VoiceConnectionRuntime, VoiceTurnCommitHandler,
};
use crate::voice::coordinator::{
    BackgroundTaskDispatcher, PgBackgroundTaskDispatcher, PgLiveTurnPersistenceSink,
};
use crate::voice::digest::{LiveVoiceDigestService, PgVoiceDigestQueueSink};
use crate::voice::enterprise_gateway::{
    authorize_enterprise_voice_session, build_enterprise_voice_settings_view,
    require_personal_voice_surface,
};
use crate::voice::gemini_live_session::{GeminiLiveConfig, GeminiLiveSession};
use crate::voice::host_bridge_adapter::HostBridgeLiveScreenBridge;
use crate::voice::live_screen::{DisconnectedScreenBridge, LiveScreenBridge, LiveVoiceScreen};
use crate::voice::local_client::VoiceLocalClient;
use crate::voice::settings::{EffectiveVoiceRuntimePlan, VoiceSettingsService};

const VOICE_TICKET_TTL: Duration = Duration::from_secs(60);
const VOICE_MAX_PENDING_TICKETS: usize = 256;
const DEFAULT_WS_CLOSE_GRACE_MS: u64 = 15_000;
const EXPIRY_SWEEP_INTERVAL: Duration = Duration::from_secs(25);

/// In-memory session snapshot (holds resolved runtime keys & leases; NEVER written to DB).
#[derive(Clone)]
pub struct VoiceSessionSnapshot {
    pub session_id: Uuid,
    pub owner_user_id: String,
    pub owner_session_id: Option<String>,
    pub bot_id: Uuid,
    pub channel_id: Uuid,
    pub is_group: bool,
    pub is_enterprise: bool,
    pub participants: Vec<VoiceParticipant>,
    pub engine: String,
    pub uses_cloud_or_compat: bool,
    pub settings_epoch: u64,
    pub expires_at: DateTime<Utc>,
    pub stt_stage: ResolvedVoiceStageConfig,
    pub tts_stage: ResolvedVoiceStageConfig,
    pub gemini_api_key: Option<String>,
    pub gemini_base_url: String,
    pub narration_model: Option<String>,
    pub interaction: botseat_core::voice::VoiceInteractionConfig,
    /// `(model_id, lease_id)` pairs acquired from `voice-local`.
    pub managed_model_leases: Vec<(String, String)>,
    pub connected_once: bool,
}

#[derive(Clone)]
pub struct PendingVoiceTicket {
    pub token: String,
    pub session_id: Uuid,
    pub owner_session_id: Option<String>,
    pub expected_origin: Option<String>,
    pub settings_epoch: u64,
    pub issued_at: Instant,
}

/// Optional test/runtime overrides for STT/TTS/StreamInfer/ScreenBridge/Classic turn execution.
#[derive(Clone, Default)]
pub struct VoiceRuntimeOverrides {
    pub stt_factory: Option<Arc<dyn VoiceSttFactory>>,
    pub tts_factory: Option<Arc<dyn VoiceTtsFactory>>,
    pub stream_infer_client: Option<Arc<dyn StreamInferClient>>,
    pub screen_bridge: Option<Arc<dyn LiveScreenBridge>>,
    pub bg_dispatcher: Option<Arc<dyn BackgroundTaskDispatcher>>,
    pub classic_turn_handler: Option<Arc<dyn VoiceTurnCommitHandler>>,
}

pub struct VoiceService {
    pool: PgPool,
    config: Arc<ServerConfig>,
    hub_client: Arc<HubModelClient>,
    host_bridge: Option<Arc<HostBridgeState>>,
    settings: Arc<VoiceSettingsService>,
    snapshots: Mutex<HashMap<Uuid, VoiceSessionSnapshot>>,
    tickets: Mutex<HashMap<String, PendingVoiceTicket>>,
    active_conns: Mutex<HashMap<Uuid, Arc<ActiveVoiceConnHandle>>>,
    probe_cancel: Mutex<CancellationToken>,
    overrides: Mutex<VoiceRuntimeOverrides>,
}

impl VoiceService {
    pub fn new(pool: PgPool, config: Arc<ServerConfig>, hub_client: Arc<HubModelClient>) -> Self {
        let local_client = Arc::new(VoiceLocalClient::from_config(&config));
        let settings = Arc::new(VoiceSettingsService::new(
            pool.clone(),
            Arc::clone(&config),
            local_client,
        ));
        Self {
            pool,
            config,
            hub_client,
            host_bridge: None,
            settings,
            snapshots: Mutex::new(HashMap::new()),
            tickets: Mutex::new(HashMap::new()),
            active_conns: Mutex::new(HashMap::new()),
            probe_cancel: Mutex::new(CancellationToken::new()),
            overrides: Mutex::new(VoiceRuntimeOverrides::default()),
        }
    }

    pub fn with_host_bridge(
        pool: PgPool,
        config: Arc<ServerConfig>,
        hub_client: Arc<HubModelClient>,
        host_bridge: Arc<HostBridgeState>,
    ) -> Self {
        let mut svc = Self::new(pool, config, hub_client);
        svc.host_bridge = Some(host_bridge);
        svc
    }

    pub fn with_local_client(
        pool: PgPool,
        config: Arc<ServerConfig>,
        hub_client: Arc<HubModelClient>,
        local_client: Arc<VoiceLocalClient>,
    ) -> Self {
        let settings = Arc::new(VoiceSettingsService::new(
            pool.clone(),
            Arc::clone(&config),
            local_client,
        ));
        Self {
            pool,
            config,
            hub_client,
            host_bridge: None,
            settings,
            snapshots: Mutex::new(HashMap::new()),
            tickets: Mutex::new(HashMap::new()),
            active_conns: Mutex::new(HashMap::new()),
            probe_cancel: Mutex::new(CancellationToken::new()),
            overrides: Mutex::new(VoiceRuntimeOverrides::default()),
        }
    }

    pub async fn set_overrides(&self, overrides: VoiceRuntimeOverrides) {
        *self.overrides.lock().await = overrides;
    }

    pub fn settings(&self) -> &Arc<VoiceSettingsService> {
        &self.settings
    }

    pub async fn is_stream_infer_available(&self) -> bool {
        if self.config.is_enterprise() {
            return false;
        }
        if self.overrides.lock().await.stream_infer_client.is_some() {
            return true;
        }
        self.config
            .computer_base_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
    }

    pub async fn is_screen_bridge_connected(&self) -> bool {
        self.is_screen_bridge_available(None, None).await
    }

    pub async fn is_screen_bridge_available(
        &self,
        owner_user_id: Option<&str>,
        bot_id: Option<Uuid>,
    ) -> bool {
        if self.config.is_enterprise() {
            return false;
        }
        if let Some(override_bridge) = self.overrides.lock().await.screen_bridge.clone() {
            return override_bridge
                .is_available_for_context(owner_user_id, bot_id)
                .await;
        }
        if let Some(hb) = &self.host_bridge {
            let adapter = HostBridgeLiveScreenBridge::new(self.pool.clone(), Arc::clone(hb), false);
            return adapter
                .is_available_for_context(owner_user_id, bot_id)
                .await;
        }
        false
    }

    /// Spawn background 60-second sweeper reclaiming expired voice sessions & `voice-local` leases (`P1-3`),
    /// plus the dynamic `voice-local` idle reaper when managed local voice is active.
    pub fn spawn_expiry_sweeper(self: &Arc<Self>, shutdown: CancellationToken) {
        let _ = self
            .settings
            .local_client()
            .spawn_lifecycle_task(shutdown.clone());
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(EXPIRY_SWEEP_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await; // consume initial tick
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = interval.tick() => {
                        let _ = svc.sweep_expired_sessions_once().await;
                    }
                }
            }
        });
    }

    /// Synchronously shut down the dynamic managed `voice-local` runtime (if started).
    pub async fn shutdown(&self) {
        self.settings.local_client().shutdown().await;
    }

    /// Reclaim all expired in-memory snapshots and expired DB `voice_sessions` immediately (`P1-3`).
    pub async fn sweep_expired_sessions_once(&self) -> usize {
        let now = Utc::now();
        let expired_ids: Vec<Uuid> = {
            let snaps = self.snapshots.lock().await;
            snaps
                .iter()
                .filter(|(_, snap)| now >= snap.expires_at)
                .map(|(sid, _)| *sid)
                .collect()
        };
        let mut reclaimed = 0usize;
        for sid in expired_ids {
            self.close_session_internal(sid, "session_expired").await;
            reclaimed += 1;
        }

        // Also sweep expired DB rows (e.g. from prior process crashes) so concurrency quota never leaks.
        let cutoff = now - chrono::Duration::milliseconds(VOICE_MAX_SESSION_MS as i64);
        if let Ok(res) = sqlx::query(
            r#"
            UPDATE voice_sessions
            SET status = 'ended',
                ended_at = COALESCE(ended_at, now()),
                provider_metadata = provider_metadata || jsonb_build_object('endReason', 'session_expired'),
                updated_at = now()
            WHERE status IN ('created', 'active', 'paused')
              AND (
                    (provider_metadata ? 'expiresAt' AND (provider_metadata->>'expiresAt')::timestamptz <= $1)
                 OR (NOT (provider_metadata ? 'expiresAt') AND created_at <= $2)
              )
            "#,
        )
        .bind(now)
        .bind(cutoff)
        .execute(&self.pool)
        .await
        {
            reclaimed += res.rows_affected() as usize;
        }

        // Renew active `voice-local` leases so 60s TTL leases never expire mid-call
        let active_leases: Vec<(String, String)> = {
            let snaps = self.snapshots.lock().await;
            snaps
                .values()
                .flat_map(|s| s.managed_model_leases.iter().cloned())
                .collect()
        };
        for (model_id, lease_id) in active_leases {
            if lease_id != model_id {
                let _ = self.settings.local_client().renew_lease(&lease_id).await;
            }
        }

        // Prune expired single-use tickets
        let t_now = Instant::now();
        self.tickets
            .lock()
            .await
            .retain(|_, t| t_now.saturating_duration_since(t.issued_at) < VOICE_TICKET_TTL);

        reclaimed
    }

    // ------------------------------------------------------------------------
    // Voice Settings, Check & Managed Models
    // ------------------------------------------------------------------------

    pub async fn get_settings_view(&self) -> ApiResult<Value> {
        self.get_settings_view_for_user(None).await
    }

    pub async fn get_settings_view_for_user(
        &self,
        owner_user_id: Option<&str>,
    ) -> ApiResult<Value> {
        if self.config.is_enterprise() {
            return Ok(build_enterprise_voice_settings_view(&self.hub_client, &self.config).await);
        }
        let stream_ok = self.is_stream_infer_available().await;
        let screen_ok = self.is_screen_bridge_available(owner_user_id, None).await;
        self.settings.get_public_view(stream_ok, screen_ok).await
    }

    pub async fn put_settings(&self, body: &Value) -> ApiResult<Value> {
        self.put_settings_for_user(body, None).await
    }

    pub async fn put_settings_for_user(
        &self,
        body: &Value,
        owner_user_id: Option<&str>,
    ) -> ApiResult<Value> {
        require_personal_voice_surface(&self.config, "voice_settings")?;
        let stream_ok = self.is_stream_infer_available().await;
        let screen_ok = self.is_screen_bridge_available(owner_user_id, None).await;

        self.settings
            .save_settings(
                body,
                stream_ok,
                screen_ok,
                |new_plan, new_epoch| async move {
                    // 1. Cancel all in-flight probes & prewarms
                    {
                        let mut pc = self.probe_cancel.lock().await;
                        pc.cancel();
                        *pc = CancellationToken::new();
                    }

                    // 2. Identify & revoke non-compliant snapshots, tickets, and active WS connections
                    let mut revoked_sessions = Vec::new();
                    {
                        let mut snaps = self.snapshots.lock().await;
                        snaps.retain(|sid, snap| {
                            let keep = session_complies_with_plan(snap, &new_plan);
                            if !keep {
                                revoked_sessions.push((*sid, snap.managed_model_leases.clone()));
                            } else {
                                snap.settings_epoch = new_epoch;
                            }
                            keep
                        });
                    }

                    if !revoked_sessions.is_empty() {
                        let revoked_ids: BTreeSet<Uuid> =
                            revoked_sessions.iter().map(|(id, _)| *id).collect();
                        {
                            let mut tickets = self.tickets.lock().await;
                            tickets.retain(|_, t| !revoked_ids.contains(&t.session_id));
                        }
                        let conns_to_close: Vec<Arc<ActiveVoiceConnHandle>> = {
                            let mut conns = self.active_conns.lock().await;
                            revoked_ids
                                .iter()
                                .filter_map(|sid| conns.remove(sid))
                                .collect()
                        };
                        for conn in conns_to_close {
                            conn.request_close(1008, "voice_settings_revoked").await;
                        }
                        let repo = VoiceRepo::new(self.pool.clone());
                        for (sid, leases) in revoked_sessions {
                            for (model_id, lease_id) in leases {
                                if lease_id != model_id {
                                    self.settings
                                        .local_client()
                                        .release_lease_by_id(&lease_id)
                                        .await;
                                } else {
                                    self.settings.local_client().release_lease(&model_id).await;
                                }
                            }
                            let _ = repo
                                .update_session_status(
                                    sid,
                                    VoiceSessionStatus::Ended,
                                    Some("settings_revoked"),
                                )
                                .await;
                        }
                    }
                    Ok(())
                },
            )
            .await
    }

    pub async fn check_settings(
        &self,
        req: &VoiceCheckRequest,
    ) -> ApiResult<axum::response::Response> {
        require_personal_voice_surface(&self.config, "voice_check")?;
        if self.settings.is_switching() {
            return Err(ApiError::conflict(
                "voice_settings_switching",
                "Voice settings are currently switching; retry shortly",
            ));
        }
        let stored = self.settings.load_stored().await?;
        let mut plan = self.settings.resolve_effective_route(&stored);
        self.settings.prepare_managed_plan(&mut plan).await?;
        let cancel = self.probe_cancel.lock().await.child_token();
        run_voice_check(&plan, req, cancel).await
    }

    /// Returns `None` when the owner has not switched to unified voice transcription (keeps
    /// legacy independent transcription settings active), `Some(false)` when unified mode is
    /// disabled or STT route is unavailable, or `Some(true)` when ready to transcribe voice notes.
    pub async fn note_transcription_state(&self) -> ApiResult<Option<bool>> {
        if self.config.is_enterprise() {
            return Ok(None);
        }
        let stored = self.settings.load_stored().await?;
        let Some(flag) = stored.routing.as_ref().and_then(|r| r.transcribe_notes) else {
            return Ok(None);
        };
        if !flag {
            return Ok(Some(false));
        }
        let plan = self.settings.resolve_effective_route(&stored);
        Ok(Some(plan.effective_route.stt.available))
    }

    /// Lightweight STT readiness check used by `POST /api/v0/server-settings/transcription/check`
    /// when unified voice transcription is active.
    pub async fn check_stt_ready_for_notes(&self) -> ApiResult<bool> {
        let stored = self.settings.load_stored().await?;
        let mut plan = self.settings.resolve_effective_route(&stored);
        if self.settings.prepare_managed_plan(&mut plan).await.is_err() {
            return Ok(false);
        }
        let Some(stt_cfg) = &plan.stt_stage else {
            return Ok(false);
        };
        let factory = match VoiceProviderRegistry::build_stt(stt_cfg) {
            Ok(f) => f,
            Err(_) => return Ok(false),
        };
        let cancel = self.probe_cancel.lock().await.child_token();
        Ok(
            tokio::time::timeout(Duration::from_secs(10), factory.check_connection(cancel))
                .await
                .is_ok_and(|res| res.is_ok()),
        )
    }

    /// Transcribe an uploaded voice note using the configured Voice STT engine (`routing.transcribeNotes`).
    pub async fn transcribe_note(&self, audio_bytes: &[u8], mime: &str) -> ApiResult<String> {
        if self.config.is_enterprise() || self.settings.is_switching() {
            return Err(ApiError::conflict(
                "voice_settings_changed",
                "Voice settings changed. Retry the recording.",
            ));
        }
        let stored = self.settings.load_stored().await?;
        if stored.routing.as_ref().and_then(|r| r.transcribe_notes) != Some(true) {
            return Err(ApiError::unavailable(
                "transcription_not_configured",
                "Enable transcription in Voice settings.",
            ));
        }
        let mut plan = self.settings.resolve_effective_route(&stored);
        self.settings.prepare_managed_plan(&mut plan).await?;
        let Some(stt_cfg) = &plan.stt_stage else {
            return Err(ApiError::unavailable(
                "transcription_not_configured",
                "Check the recognition provider in Voice settings.",
            ));
        };
        let overrides = self.overrides.lock().await.clone();
        let factory = match overrides.stt_factory {
            Some(f) => f,
            None => VoiceProviderRegistry::build_stt(stt_cfg)
                .map_err(|e| ApiError::unavailable(e.code, e.message))?,
        };
        let pcm_chunks =
            crate::model_gateway::transcription::decode_audio_to_pcm_chunks_whitelisted(
                audio_bytes,
                mime,
            )
            .await
            .map_err(|e| {
                ApiError::custom(
                    axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "unsupported_audio",
                    e,
                    false,
                )
            })?;
        let cancel = self.probe_cancel.lock().await.child_token();
        let language = stt_cfg.language.as_deref();
        let partial_capable = factory.capabilities().partial;
        let mut parts = Vec::with_capacity(pcm_chunks.len());

        for pcm in pcm_chunks {
            if cancel.is_cancelled() {
                return Err(ApiError::conflict(
                    "voice_settings_changed",
                    "Voice settings changed. Retry the recording.",
                ));
            }
            let (sess, mut rx) = factory
                .open_session(language, cancel.child_token())
                .await
                .map_err(|e| ApiError::unavailable(e.code, e.message))?;
            // 200ms frames (6,400 bytes @ 16kHz s16le) for streaming adapters, whole <=60s chunk for batch adapters
            let step = if partial_capable {
                6_400
            } else {
                pcm.len().max(1)
            };
            for slice in pcm.chunks(step) {
                if let Err(err) = sess.send_pcm16_16k(slice).await {
                    sess.abort().await;
                    return Err(ApiError::unavailable(err.code, err.message));
                }
            }
            if let Err(err) = sess.finish().await {
                sess.abort().await;
                return Err(ApiError::unavailable(err.code, err.message));
            }
            let mut latest_partial = String::new();
            let mut final_piece = String::new();
            while let Some(ev) = tokio::select! {
                _ = cancel.cancelled() => None,
                item = rx.recv() => item,
            } {
                match ev {
                    botseat_messaging::voice::SttEvent::Partial(t) => {
                        if !t.trim().is_empty() {
                            latest_partial = t;
                        }
                    }
                    botseat_messaging::voice::SttEvent::Final(t) => {
                        final_piece = t;
                        break;
                    }
                    botseat_messaging::voice::SttEvent::Error(err) => {
                        sess.abort().await;
                        return Err(ApiError::unavailable(err.code, err.message));
                    }
                }
            }
            sess.abort().await;
            let chosen = if !final_piece.trim().is_empty() {
                final_piece
            } else {
                latest_partial
            };
            let trimmed = chosen.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_owned());
            }
        }
        Ok(parts.join(" "))
    }

    pub async fn list_local_models(&self) -> ApiResult<Value> {
        require_personal_voice_surface(&self.config, "voice_local_models")?;
        let stored = self.settings.load_stored().await?;
        let retention = stored
            .routing
            .as_ref()
            .map(|r| r.retention)
            .unwrap_or_default();
        let resp = self.settings.local_client().list_models(retention).await;
        Ok(serde_json::to_value(resp).unwrap_or_else(|_| json!({})))
    }

    pub async fn run_local_model_action(&self, body: &Value) -> ApiResult<Value> {
        require_personal_voice_surface(&self.config, "voice_local_models")?;
        let stored = self.settings.load_stored().await?;
        let retention = stored
            .routing
            .as_ref()
            .map(|r| r.retention)
            .unwrap_or_default();
        self.settings
            .local_client()
            .run_model_action(body, retention)
            .await
    }

    // ------------------------------------------------------------------------
    // Voice Sessions CRUD & Single-Use Tickets
    // ------------------------------------------------------------------------

    pub async fn create_session(
        &self,
        auth: &AuthContext,
        req: &CreateVoiceSessionRequest,
        request_origin: Option<&str>,
    ) -> ApiResult<VoiceSessionTicketView> {
        let opening_started = Instant::now();
        if self.settings.is_switching() {
            return Err(ApiError::conflict(
                "voice_settings_switching",
                "Voice settings are currently switching; retry shortly",
            ));
        }

        if !matches!(
            req.client_platform.as_str(),
            "macos" | "windows" | "linux" | "ios" | "android" | "web"
        ) {
            return Err(ApiError::bad_request(
                "invalid_request",
                "Unsupported clientPlatform",
            ));
        }
        if req.client_instance_id.trim().len() < 8 || req.client_instance_id.trim().len() > 200 {
            return Err(ApiError::bad_request(
                "invalid_request",
                "clientInstanceId must be 8..=200 characters",
            ));
        }

        // Enterprise space forbids custom provider override
        if self.config.is_enterprise() && req.provider.is_some() {
            return Err(ApiError::forbidden(
                "enterprise_model_managed_by_hub",
                "Custom voice provider override is forbidden in enterprise space",
            ));
        }

        // 1. Validate bot & ownership
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let bot = bot_repo
            .get_bot(req.bot_id)
            .await?
            .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
        OwnershipGuard::check_bot_owner(
            &auth.user_id,
            &bot.owner_user_id,
            auth.actor_ownership_epoch.unwrap_or(bot.ownership_epoch),
            bot.ownership_epoch,
            bot.enterprise_lifecycle,
        )?;
        if bot.status.as_str() != "active" {
            return Err(ApiError::conflict(
                "bot_not_active",
                "Bot must be active to start a realtime voice session",
            ));
        }

        // 2. Validate channel (`bot_dm` or `group`; reject `external_dm` with 409)
        //    and enforce strict owner & channel membership boundaries (`P1-1`).
        let ch_row = sqlx::query(
            "SELECT id, kind, group_mode, metadata, archived_at FROM channels WHERE id = $1",
        )
        .bind(req.channel_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("channel_not_found", "Channel not found"))?;
        let kind_str: String = ch_row.try_get("kind")?;
        let ch_meta: Value = ch_row.try_get("metadata")?;
        let archived: Option<DateTime<Utc>> = ch_row.try_get("archived_at")?;
        if archived.is_some() {
            return Err(ApiError::conflict(
                "channel_archived",
                "Channel is archived",
            ));
        }
        if kind_str == ChannelKind::ExternalDm.as_str() {
            return Err(ApiError::conflict(
                "external_channel_read_only",
                "External channels do not support realtime voice sessions",
            ));
        }
        let is_group = kind_str == ChannelKind::Group.as_str();
        if !is_group && kind_str != ChannelKind::BotDm.as_str() {
            return Err(ApiError::bad_request(
                "invalid_channel_kind",
                "Voice sessions are only supported on bot_dm and group channels",
            ));
        }

        // Enforce channel owner boundary whenever `metadata.ownerUserId` is recorded
        if let Some(ch_owner) = ch_meta
            .get("ownerUserId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && ch_owner != auth.user_id
        {
            return Err(ApiError::forbidden(
                "forbidden",
                "Channel belongs to another owner",
            ));
        }

        // 3. Validate membership & ownership:
        //    - `bot_dm`: `req.bot_id` MUST exist in `channel_members` for `req.channel_id`
        //    - `group`: caller MUST own channel AND every participating bot (`OwnershipGuard`)
        let participants: Vec<VoiceParticipant> = if is_group {
            let requested_ids = req.participant_bot_ids.as_deref().unwrap_or(&[]);
            let mut dedup = Vec::new();
            for &id in requested_ids {
                if !dedup.contains(&id) {
                    dedup.push(id);
                }
            }
            if dedup.is_empty()
                || dedup.len() > MAX_GROUP_VOICE_PARTICIPANTS
                || !dedup.contains(&req.bot_id)
            {
                return Err(ApiError::bad_request(
                    "voice_invalid_participants",
                    "Group voice requires 1..=6 active member bots including default botId",
                ));
            }
            let group_repo = Spec005GroupRepo::new(self.pool.clone());
            let members = group_repo.list_channel_members(req.channel_id).await?;
            let mut valid = Vec::new();
            for m in members {
                if dedup.contains(&m.bot_id) {
                    let b = bot_repo.get_bot(m.bot_id).await?.ok_or_else(|| {
                        ApiError::not_found("bot_not_found", "Participant bot not found")
                    })?;
                    OwnershipGuard::check_bot_owner(
                        &auth.user_id,
                        &b.owner_user_id,
                        auth.actor_ownership_epoch.unwrap_or(b.ownership_epoch),
                        b.ownership_epoch,
                        b.enterprise_lifecycle,
                    )?;
                    if b.status.as_str() != "active" {
                        return Err(ApiError::bad_request(
                            "voice_invalid_participants",
                            "All group voice participants must be active bots",
                        ));
                    }
                    valid.push(VoiceParticipant {
                        bot_id: m.bot_id,
                        name: m.name,
                        ordinal: m.ordinal,
                    });
                }
            }
            if valid.len() != dedup.len() {
                return Err(ApiError::bad_request(
                    "voice_invalid_participants",
                    "All participantBotIds must belong to the target group channel",
                ));
            }
            valid.sort_by_key(|p| (p.ordinal, p.bot_id));
            valid
        } else {
            let is_member: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS(
                    SELECT 1
                    FROM channel_members
                    WHERE channel_id = $1
                      AND bot_id = $2
                )
                "#,
            )
            .bind(req.channel_id)
            .bind(req.bot_id)
            .fetch_one(&self.pool)
            .await?;
            if !is_member {
                return Err(ApiError::forbidden(
                    "channel_bot_mismatch",
                    "Bot is not a member of the target bot_dm channel",
                ));
            }
            vec![VoiceParticipant {
                bot_id: bot.id,
                name: bot.name.clone(),
                ordinal: 0,
            }]
        };

        // 4. Enforce concurrency limit: max 3 active non-expired sessions per auth session
        let voice_repo = VoiceRepo::new(self.pool.clone());
        let now = Utc::now();
        let active_count = voice_repo
            .count_active_sessions(&auth.user_id, auth.session_id.as_deref(), now)
            .await?;
        if active_count >= VOICE_MAX_CONCURRENT_SESSIONS as i64 {
            return Err(ApiError::custom(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "voice_concurrency_limit",
                "Maximum 3 concurrent active voice sessions reached",
                true,
            ));
        }

        let session_id = new_uuid_v7();
        let expires_at = now + chrono::Duration::milliseconds(VOICE_MAX_SESSION_MS as i64);

        // 5. Resolve route (enterprise Hub lease vs personal effective route)
        let (
            stt_stage,
            tts_stage,
            engine,
            engine_supports_screen,
            uses_cloud_or_compat,
            provider_label,
            route_summary,
            gemini_api_key,
            gemini_base_url,
            narration_model,
            interaction,
            managed_leases,
        ) = if self.config.is_enterprise() {
            let bundle = authorize_enterprise_voice_session(
                &self.hub_client,
                &self.config,
                &bot.owner_user_id,
                bot.ownership_epoch,
                &session_id.to_string(),
            )
            .await?;
            let summary = VoiceRouteSummary {
                stt_kind: VoiceProviderKind::Compatible,
                stt_model: "hub_managed".to_owned(),
                tts_kind: VoiceProviderKind::Compatible,
                tts_model: "hub_managed".to_owned(),
                data_location: VoiceDataLocation::Cloud,
                engine: "classic".to_owned(),
            };
            (
                bundle.stt,
                bundle.tts,
                "classic".to_owned(),
                false,
                true,
                "hub_managed".to_owned(),
                summary,
                None,
                String::new(),
                None,
                botseat_core::voice::VoiceInteractionConfig::default(),
                Vec::<(String, String)>::new(),
            )
        } else {
            let stored = self.settings.load_stored().await?;
            if !stored.enabled {
                return Err(ApiError::not_found(
                    "voice_unavailable",
                    "Realtime voice is disabled in voice settings",
                ));
            }
            let mut plan = self.settings.resolve_effective_route(&stored);
            self.settings.prepare_managed_plan(&mut plan).await?;

            // Detect conflicting legacy `provider` override when explicit independent routing is set
            if let Some(legacy_prov) = req
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && plan.has_explicit_routing
                && (legacy_prov != plan.effective_route.stt.kind.as_str()
                    || legacy_prov != plan.effective_route.tts.kind.as_str())
            {
                return Err(ApiError::conflict(
                    "voice_route_conflict",
                    "Explicit independent STT/TTS routing conflicts with legacy provider override",
                ));
            }

            let stream_ok = self.is_stream_infer_available().await;
            let (engine_str, screen_ok) = resolve_effective_realtime_engine(
                plan.realtime_mode,
                false,
                is_group,
                plan.local_only,
                plan.gemini_api_key.is_some(),
                stream_ok,
                plan.effective_route.available,
            );

            if !plan.effective_route.available && engine_str != "gemini_live" {
                return Err(ApiError::conflict(
                    "voice_provider_unconfigured",
                    "Effective STT/TTS voice route is not fully configured",
                ));
            }

            let stt_stage = plan
                .stt_stage
                .clone()
                .unwrap_or_else(|| ResolvedVoiceStageConfig {
                    kind: VoiceProviderKind::Gemini,
                    base_url: plan.gemini_base_url.clone(),
                    api_key: plan.gemini_api_key.clone(),
                    resource_id: None,
                    model: "gemini-transcribe-live-1".to_owned(),
                    voice: None,
                    language: Some("zh-CN".to_owned()),
                    format: None,
                });
            let mut tts_stage =
                plan.tts_stage
                    .clone()
                    .unwrap_or_else(|| ResolvedVoiceStageConfig {
                        kind: VoiceProviderKind::Gemini,
                        base_url: plan.gemini_base_url.clone(),
                        api_key: plan.gemini_api_key.clone(),
                        resource_id: None,
                        model: "gemini-3.8-flash-tts".to_owned(),
                        voice: Some("Kore".to_owned()),
                        language: Some("zh-CN".to_owned()),
                        format: Some("pcm".to_owned()),
                    });
            // Resolve bot-specific voice safely against the active TTS route
            let route_default_voice = tts_stage.voice.clone().unwrap_or_default();
            let resolved_bot_voice = resolve_voice_for_tts_route(
                bot.voice.as_deref(),
                tts_stage.kind,
                &route_default_voice,
            );
            if !resolved_bot_voice.is_empty() {
                tts_stage.voice = Some(resolved_bot_voice);
            }

            // Acquire `voice-local` leases for managed models on session creation
            let mut leases: Vec<(String, String)> = Vec::new();
            for stage in [&stt_stage, &tts_stage] {
                if stage.kind == VoiceProviderKind::Managed {
                    match self
                        .settings
                        .local_client()
                        .acquire_lease(&stage.model)
                        .await
                    {
                        Ok(lease_id) => leases.push((stage.model.clone(), lease_id)),
                        Err(err) => {
                            for (acquired_model, acquired_id) in leases {
                                if acquired_id != acquired_model {
                                    self.settings
                                        .local_client()
                                        .release_lease_by_id(&acquired_id)
                                        .await;
                                } else {
                                    self.settings
                                        .local_client()
                                        .release_lease(&acquired_model)
                                        .await;
                                }
                            }
                            return Err(err);
                        }
                    }
                }
            }

            let uses_cloud_or_compat = stt_stage.kind != VoiceProviderKind::Managed
                || tts_stage.kind != VoiceProviderKind::Managed
                || engine_str == "gemini_live";
            let summary = VoiceRouteSummary {
                stt_kind: stt_stage.kind,
                stt_model: stt_stage.model.clone(),
                tts_kind: tts_stage.kind,
                tts_model: tts_stage.model.clone(),
                data_location: plan.effective_route.data_location,
                engine: engine_str.to_owned(),
            };
            (
                stt_stage,
                tts_stage,
                engine_str.to_owned(),
                screen_ok,
                uses_cloud_or_compat,
                summary.stt_kind.as_str().to_owned(),
                summary,
                plan.gemini_api_key,
                plan.gemini_base_url,
                plan.narration_model,
                plan.interaction,
                leases,
            )
        };

        let participant_uuids: Vec<Uuid> = participants.iter().map(|p| p.bot_id).collect();
        let mode_str = if is_group {
            "group".to_owned()
        } else {
            engine.clone()
        };
        let meta = json!({
            "ownerSessionId": auth.session_id,
            "clientPlatform": req.client_platform,
            "clientInstanceId": req.client_instance_id,
            "timeZone": req.time_zone,
            "expiresAt": expires_at.to_rfc3339(),
            "routeSummary": route_summary,
        });

        let session_row = VoiceSession {
            id: session_id,
            owner_user_id: auth.user_id.clone(),
            channel_id: req.channel_id,
            bot_id: Some(req.bot_id),
            participant_bot_ids: json!(participant_uuids),
            mode: mode_str,
            provider_id: provider_label.clone(),
            provider_metadata: meta,
            status: VoiceSessionStatus::Created,
            started_at: None,
            ended_at: None,
            created_at: now,
            updated_at: now,
        };
        voice_repo.create_session(&session_row).await?;

        let screen_control_ok =
            if !self.config.is_enterprise() && !is_group && engine_supports_screen {
                self.is_screen_bridge_available(Some(&auth.user_id), Some(req.bot_id))
                    .await
            } else {
                false
            };
        let session_capabilities = VoiceCapabilitiesView {
            realtime_voice: true,
            screen_control: screen_control_ok,
            voice_transcription: !self.config.is_enterprise(),
            managed_models: !self.config.is_enterprise(),
            push_to_talk: true,
            pause_output: true,
            split_speech: true,
            effective_engine: engine.clone(),
        };

        let settings_epoch = self.settings.current_epoch();
        let snapshot = VoiceSessionSnapshot {
            session_id,
            owner_user_id: auth.user_id.clone(),
            owner_session_id: auth.session_id.clone(),
            bot_id: req.bot_id,
            channel_id: req.channel_id,
            is_group,
            is_enterprise: self.config.is_enterprise(),
            participants,
            engine,
            uses_cloud_or_compat,
            settings_epoch,
            expires_at,
            stt_stage,
            tts_stage,
            gemini_api_key,
            gemini_base_url,
            narration_model,
            interaction,
            managed_model_leases: managed_leases,
            connected_once: false,
        };
        self.snapshots.lock().await.insert(session_id, snapshot);

        let token = self
            .issue_ticket_internal(
                session_id,
                auth.session_id.clone(),
                request_origin,
                settings_epoch,
            )
            .await?;

        let opening_ms = opening_started.elapsed().as_millis() as u64;
        tracing::info!(
            session_id = %session_id,
            opening_ms,
            reason_code = "created",
            "Voice session created"
        );

        Ok(VoiceSessionTicketView {
            id: session_id,
            bot_id: req.bot_id,
            channel_id: req.channel_id,
            participant_bot_ids: is_group.then_some(participant_uuids),
            provider: provider_label,
            status: VoiceSessionStatus::Created,
            expires_at,
            input: VoiceAudioConfig::default_input(),
            output: VoiceAudioConfig::default_output(),
            limits: VoiceSessionLimits::default(),
            route_summary: Some(route_summary),
            capabilities: Some(session_capabilities),
            path: format!("/api/v0/voice/sessions/{session_id}/stream"),
            protocols: vec![
                VOICE_SUBPROTOCOL.to_owned(),
                format!("{VOICE_TICKET_PREFIX}{token}"),
            ],
        })
    }

    pub async fn get_session(
        &self,
        auth: &AuthContext,
        session_id: Uuid,
    ) -> ApiResult<(VoiceSession, Vec<VoiceTurn>)> {
        let repo = VoiceRepo::new(self.pool.clone());
        let session = repo.get_session(session_id).await?.ok_or_else(|| {
            ApiError::not_found("voice_session_not_found", "Voice session not found")
        })?;
        self.verify_session_ownership(auth, &session).await?;
        let turns = repo.list_turns(session_id).await?;
        Ok((session, turns))
    }

    pub async fn delete_session(&self, auth: &AuthContext, session_id: Uuid) -> ApiResult<()> {
        let repo = VoiceRepo::new(self.pool.clone());
        let session = repo.get_session(session_id).await?.ok_or_else(|| {
            ApiError::not_found("voice_session_not_found", "Voice session not found")
        })?;
        self.verify_session_ownership(auth, &session).await?;

        self.close_session_internal(session_id, "client_delete")
            .await;
        Ok(())
    }

    pub async fn issue_reconnect_ticket(
        &self,
        auth: &AuthContext,
        session_id: Uuid,
        request_origin: Option<&str>,
    ) -> ApiResult<VoiceSessionTicketView> {
        let repo = VoiceRepo::new(self.pool.clone());
        let session = repo.get_session(session_id).await?.ok_or_else(|| {
            ApiError::not_found("voice_session_not_found", "Voice session not found")
        })?;
        self.verify_session_ownership(auth, &session).await?;

        if matches!(
            session.status,
            VoiceSessionStatus::Ended | VoiceSessionStatus::Failed
        ) {
            return Err(ApiError::conflict(
                "voice_session_ended",
                "Voice session has already ended",
            ));
        }

        let snap = self
            .snapshots
            .lock()
            .await
            .get(&session_id)
            .cloned()
            .ok_or_else(|| {
                ApiError::conflict(
                    "voice_session_expired",
                    "Voice session runtime snapshot has expired or been revoked",
                )
            })?;

        if Utc::now() >= snap.expires_at {
            return Err(ApiError::conflict(
                "voice_session_expired",
                "Voice session has expired",
            ));
        }

        let token = self
            .issue_ticket_internal(
                session_id,
                auth.session_id.clone(),
                request_origin,
                snap.settings_epoch,
            )
            .await?;

        let participant_ids: Vec<Uuid> = snap.participants.iter().map(|p| p.bot_id).collect();
        let route_summary = session
            .provider_metadata
            .get("routeSummary")
            .and_then(|v| serde_json::from_value::<VoiceRouteSummary>(v.clone()).ok());

        let screen_control_ok = if !snap.is_enterprise && !snap.is_group && snap.engine != "classic"
        {
            self.is_screen_bridge_available(Some(&auth.user_id), Some(snap.bot_id))
                .await
        } else {
            false
        };
        let reconnect_capabilities = VoiceCapabilitiesView {
            realtime_voice: true,
            screen_control: screen_control_ok,
            voice_transcription: !snap.is_enterprise,
            managed_models: !snap.is_enterprise,
            push_to_talk: true,
            pause_output: true,
            split_speech: true,
            effective_engine: snap.engine.clone(),
        };

        Ok(VoiceSessionTicketView {
            id: session_id,
            bot_id: snap.bot_id,
            channel_id: snap.channel_id,
            participant_bot_ids: snap.is_group.then_some(participant_ids),
            provider: session.provider_id,
            status: session.status,
            expires_at: snap.expires_at,
            input: VoiceAudioConfig::default_input(),
            output: VoiceAudioConfig::default_output(),
            limits: VoiceSessionLimits::default(),
            route_summary,
            capabilities: Some(reconnect_capabilities),
            path: format!("/api/v0/voice/sessions/{session_id}/stream"),
            protocols: vec![
                VOICE_SUBPROTOCOL.to_owned(),
                format!("{VOICE_TICKET_PREFIX}{token}"),
            ],
        })
    }

    /// Atomically consume a single-use WS ticket, verify `Origin`, and build the WS connection runtime.
    pub async fn prepare_ws_upgrade(
        self: &Arc<Self>,
        session_id: Uuid,
        sec_ws_protocol: Option<&str>,
        request_origin: Option<&str>,
    ) -> ApiResult<VoiceConnectionRuntime> {
        if self.settings.is_switching() {
            return Err(ApiError::conflict(
                "voice_settings_switching",
                "Voice settings are currently switching",
            ));
        }

        let raw_protos = sec_ws_protocol.ok_or_else(|| {
            ApiError::forbidden("invalid_voice_protocol", "Missing Sec-WebSocket-Protocol")
        })?;

        let mut has_subproto = false;
        let mut ticket_token: Option<String> = None;
        for part in raw_protos.split(',').map(str::trim) {
            if part == VOICE_SUBPROTOCOL {
                has_subproto = true;
            } else if let Some(tok) = part.strip_prefix(VOICE_TICKET_PREFIX)
                && !tok.is_empty()
            {
                ticket_token = Some(tok.to_owned());
            }
        }
        if !has_subproto {
            return Err(ApiError::forbidden(
                "invalid_voice_protocol",
                "Missing botseat-voice.v1 subprotocol",
            ));
        }
        let tok = ticket_token.ok_or_else(|| {
            ApiError::forbidden("invalid_voice_ticket", "Missing one-time voice ticket")
        })?;

        // Atomic single-use removal BEFORE any async work
        let ticket = self.tickets.lock().await.remove(&tok).ok_or_else(|| {
            ApiError::forbidden(
                "invalid_voice_ticket",
                "Voice ticket invalid or already used",
            )
        })?;

        if ticket.session_id != session_id || ticket.issued_at.elapsed() >= VOICE_TICKET_TTL {
            return Err(ApiError::forbidden(
                "invalid_voice_ticket",
                "Voice ticket expired or mismatched session",
            ));
        }

        let actual_origin = normalize_vnc_origin(request_origin);
        if ticket.expected_origin != actual_origin {
            return Err(ApiError::forbidden(
                "invalid_origin",
                "WebSocket Origin does not match ticket Origin",
            ));
        }

        let (snap, is_reconnect) = {
            let mut snaps = self.snapshots.lock().await;
            let s = snaps.get_mut(&session_id).ok_or_else(|| {
                ApiError::conflict(
                    "voice_session_expired",
                    "Voice session snapshot is no longer active",
                )
            })?;
            let reconnected = s.connected_once;
            s.connected_once = true;
            (s.clone(), reconnected)
        };

        let now = Utc::now();
        if now >= snap.expires_at {
            return Err(ApiError::conflict(
                "voice_session_expired",
                "Voice session lease has expired",
            ));
        }
        let remaining = (snap.expires_at - now)
            .to_std()
            .unwrap_or(Duration::from_secs(1));

        // Build STT & TTS factories (honoring test overrides if present)
        let overrides = self.overrides.lock().await.clone();
        let stt_factory = match overrides.stt_factory {
            Some(f) => f,
            None => VoiceProviderRegistry::build_stt(&snap.stt_stage)
                .map_err(|e| ApiError::conflict(e.code, e.message))?,
        };
        let tts_factory = match overrides.tts_factory {
            Some(f) => f,
            None => VoiceProviderRegistry::build_tts(&snap.tts_stage)
                .map_err(|e| ApiError::conflict(e.code, e.message))?,
        };

        let mut server_features = vec![
            VoiceFeature::SplitSpeech,
            VoiceFeature::PauseOutput,
            VoiceFeature::PushToTalk,
        ];
        if !snap.is_enterprise {
            server_features.push(VoiceFeature::ManagedModels);
        }

        // Build dual-brain (`GeminiLiveSession` or `CascadedVoiceBrain`) for personal `bot_dm`
        let (live_wiring, seed_context) =
            if !snap.is_enterprise && !snap.is_group && snap.engine != "classic" {
                let seed = self.build_seed_context(snap.bot_id, snap.channel_id).await;
                let screen_bridge: Arc<dyn LiveScreenBridge> = match overrides.screen_bridge {
                    Some(b) => b,
                    None => match &self.host_bridge {
                        Some(hb) => Arc::new(HostBridgeLiveScreenBridge::for_session(
                            self.pool.clone(),
                            Arc::clone(hb),
                            snap.is_enterprise,
                            snap.owner_user_id.clone(),
                            snap.bot_id,
                            session_id,
                        )),
                        None => Arc::new(DisconnectedScreenBridge),
                    },
                };
                let screen_bridge_connected = screen_bridge
                    .is_available_for_context(Some(&snap.owner_user_id), Some(snap.bot_id))
                    .await;
                let screen = Arc::new(LiveVoiceScreen::new(
                    session_id.to_string(),
                    snap.is_enterprise,
                    screen_bridge,
                ));
                let digest_sink = Arc::new(PgVoiceDigestQueueSink::new(self.pool.clone()));
                let digest = Arc::new(LiveVoiceDigestService::new(
                    snap.bot_id,
                    snap.channel_id,
                    session_id,
                    digest_sink,
                ));
                let bg_dispatcher: Arc<dyn BackgroundTaskDispatcher> =
                    overrides.bg_dispatcher.unwrap_or_else(|| {
                        Arc::new(PgBackgroundTaskDispatcher::new(
                            self.pool.clone(),
                            snap.bot_id,
                            snap.channel_id,
                        ))
                    });
                let turn_persistence = Arc::new(PgLiveTurnPersistenceSink::new(
                    self.pool.clone(),
                    snap.bot_id,
                    snap.channel_id,
                    snap.engine.clone(),
                ));

                if snap.engine == "gemini_live"
                    && let Some(gem_key) = snap.gemini_api_key.clone()
                {
                    let live_model = std::env::var("BOTSEAT_GEMINI_LIVE_MODEL")
                        .ok()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "gemini-4-live".to_owned());
                    let live_voice = snap
                        .tts_stage
                        .voice
                        .as_deref()
                        .filter(|v| GEMINI_VOICE_NAMES.contains(v))
                        .unwrap_or("Kore")
                        .to_owned();
                    let live = Arc::new(GeminiLiveSession::new(GeminiLiveConfig {
                        base_url: snap.gemini_base_url.clone(),
                        api_key: gem_key,
                        model: live_model,
                        voice: live_voice,
                    }));
                    if screen_bridge_connected {
                        server_features.push(VoiceFeature::ScreenControl);
                    }
                    let brain_dyn: Arc<dyn RealtimeVoiceBrain> = live;
                    (
                        Some(LiveBrainWiring {
                            brain: Arc::clone(&brain_dyn),
                            screen,
                            digest,
                            bg_dispatcher: Some(bg_dispatcher),
                            turn_persistence: Some(turn_persistence),
                            cascaded_brain: None,
                            direct_live_brain: Some(brain_dyn),
                        }),
                        seed,
                    )
                } else if snap.engine == "cascaded" {
                    let infer_client: Option<Arc<dyn StreamInferClient>> =
                        overrides.stream_infer_client.or_else(|| {
                            self.config.computer_base_url.clone().map(|url| {
                                Arc::new(HttpStreamInferClient::new(
                                    url,
                                    self.config.computer_control_token.clone(),
                                )) as Arc<dyn StreamInferClient>
                            })
                        });
                    if let Some(client) = infer_client {
                        let cascaded = Arc::new(CascadedVoiceBrain::new(
                            client,
                            Arc::clone(&tts_factory),
                            None,
                        ));
                        if screen_bridge_connected {
                            server_features.push(VoiceFeature::ScreenControl);
                        }
                        (
                            Some(LiveBrainWiring {
                                brain: cascaded.clone(),
                                screen,
                                digest,
                                bg_dispatcher: Some(bg_dispatcher),
                                turn_persistence: Some(turn_persistence),
                                cascaded_brain: Some(cascaded),
                                direct_live_brain: None,
                            }),
                            seed,
                        )
                    } else {
                        (None, seed)
                    }
                } else {
                    (None, seed)
                }
            } else {
                (
                    None,
                    LiveVoiceSeedContext {
                        system_instruction: String::new(),
                        turns: Vec::new(),
                    },
                )
            };

        let commit_handler: Arc<dyn VoiceTurnCommitHandler> =
            overrides.classic_turn_handler.unwrap_or_else(|| {
                Arc::new(DefaultVoiceTurnCommitHandler {
                    service: Arc::clone(self),
                })
            });

        let repo = VoiceRepo::new(self.pool.clone());
        let _ = repo
            .update_session_status(session_id, VoiceSessionStatus::Active, None)
            .await;

        Ok(VoiceConnectionRuntime {
            session_id,
            channel_id: snap.channel_id,
            bot_id: snap.bot_id,
            is_group: snap.is_group,
            is_enterprise: snap.is_enterprise,
            is_reconnect,
            uses_cloud_or_compat: snap.uses_cloud_or_compat,
            settings_epoch: snap.settings_epoch,
            interaction: snap.interaction,
            language: snap.stt_stage.language,
            participant_names: snap.participants.iter().map(|p| p.name.clone()).collect(),
            server_features,
            stt_factory,
            tts_factory,
            commit_handler,
            live_wiring,
            seed_context,
            max_session_remaining: remaining,
        })
    }

    /// Register active WS connection, gracefully replacing any previous connection with code `1000`.
    pub async fn register_active_connection(&self, handle: Arc<ActiveVoiceConnHandle>) {
        let prev = self
            .active_conns
            .lock()
            .await
            .insert(handle.session_id, handle);
        if let Some(old) = prev {
            old.request_close(1000, "replaced_by_reconnect").await;
        }
    }

    pub async fn unregister_connection_if_same(&self, session_id: Uuid, conn_id: Uuid) -> bool {
        let mut map = self.active_conns.lock().await;
        if let Some(cur) = map.get(&session_id)
            && cur.conn_id == conn_id
        {
            map.remove(&session_id);
            return true;
        }
        false
    }

    /// Handle WS connection close with grace-period finalization (`P1-3`):
    /// - If replaced by a reconnect (`replaced_by_reconnect`), leave session alive;
    /// - If terminal (`session_ended` / `settings_revoked` / `session_expired`), close immediately;
    /// - Otherwise wait for `VOICE_WS_CLOSE_GRACE_MS` (default 15s) and if no client re-attaches,
    ///   finalize `voice_sessions`, release `voice-local` leases, and remove `snapshots` to free quota.
    pub async fn on_ws_connection_closed(
        self: &Arc<Self>,
        session_id: Uuid,
        conn_id: Uuid,
        reason: String,
    ) {
        let removed = self
            .unregister_connection_if_same(session_id, conn_id)
            .await;
        if !removed || reason == "replaced_by_reconnect" {
            return;
        }
        let terminal = matches!(
            reason.as_str(),
            "session_ended" | "voice_settings_revoked" | "session_expired"
        );
        if terminal {
            self.close_session_internal(session_id, &reason).await;
            return;
        }
        let grace_ms = std::env::var("VOICE_WS_CLOSE_GRACE_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_WS_CLOSE_GRACE_MS);
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            if grace_ms > 0 {
                tokio::time::sleep(Duration::from_millis(grace_ms)).await;
            }
            // Only finalize if no new connection re-attached during grace window
            if svc.get_active_connection(session_id).await.is_none()
                && svc.snapshots.lock().await.contains_key(&session_id)
            {
                svc.close_session_internal(session_id, &reason).await;
            }
        });
    }

    pub async fn get_active_connection(
        &self,
        session_id: Uuid,
    ) -> Option<Arc<ActiveVoiceConnHandle>> {
        self.active_conns.lock().await.get(&session_id).cloned()
    }

    /// Production single-chat assistant reply callback (`P0-3`):
    /// Locates the active WS voice connection by `session_id` (or by `(channel_id, bot_id)`),
    /// triggers TTS audio synthesis + `reply.message` + `audio.started`, updates `voice_turns`,
    /// and emits `turn.completed` with `assistant_message_ids`.
    #[allow(clippy::too_many_arguments)]
    pub async fn on_assistant_reply_ready(
        &self,
        session_id: Option<Uuid>,
        channel_id: Uuid,
        bot_id: Uuid,
        turn_id: Option<&str>,
        message_id: &str,
        full_text: &str,
        voice_override: Option<&str>,
    ) -> ApiResult<bool> {
        self.on_assistant_reply_ready_with_run(
            session_id,
            channel_id,
            bot_id,
            turn_id,
            None,
            message_id,
            full_text,
            voice_override,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn on_assistant_reply_ready_with_run(
        &self,
        session_id: Option<Uuid>,
        channel_id: Uuid,
        bot_id: Uuid,
        turn_id: Option<&str>,
        run_id: Option<&str>,
        message_id: &str,
        full_text: &str,
        voice_override: Option<&str>,
    ) -> ApiResult<bool> {
        if full_text.trim().is_empty() {
            return Ok(false);
        }
        let conn = if let Some(sid) = session_id {
            self.get_active_connection(sid).await
        } else {
            let map = self.active_conns.lock().await;
            map.values()
                .find(|c| !c.is_group && c.channel_id == channel_id && c.bot_id == bot_id)
                .cloned()
        };
        let Some(conn) = conn else {
            return Ok(false);
        };

        let effective_turn_id = turn_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| new_uuid_v7().to_string());

        let safe_voice = self
            .resolve_safe_speaker_voice(conn.session_id, bot_id, voice_override)
            .await;

        if let Some(rid) = run_id.map(str::trim).filter(|s| !s.is_empty()) {
            let call_id = format!("fallback:{rid}");
            if conn.has_stream_track(rid, &call_id).await {
                conn.on_group_delivery_settled(
                    &effective_turn_id,
                    rid,
                    &call_id,
                    message_id,
                    bot_id,
                    full_text,
                    safe_voice.as_deref(),
                )
                .await
                .map_err(|e| ApiError::unavailable("voice_tts_failed", e))?;
            } else {
                conn.speak_reply(
                    &effective_turn_id,
                    message_id,
                    full_text,
                    Some(bot_id),
                    safe_voice.as_deref(),
                    None,
                )
                .await
                .map_err(|e| ApiError::unavailable("voice_tts_failed", e))?;
            }
        } else {
            conn.speak_reply(
                &effective_turn_id,
                message_id,
                full_text,
                Some(bot_id),
                safe_voice.as_deref(),
                None,
            )
            .await
            .map_err(|e| ApiError::unavailable("voice_tts_failed", e))?;
        }

        let gen_id = conn.media().current_generation().await;
        if let Ok(turn_uuid) = Uuid::parse_str(&effective_turn_id) {
            let repo = VoiceRepo::new(self.pool.clone());
            let _ = repo
                .update_turn(
                    turn_uuid,
                    "completed",
                    Some(gen_id as i64),
                    Some(bot_id),
                    None,
                    Some(full_text),
                    Some(&json!({ "assistantMessageId": message_id })),
                    true,
                )
                .await;
        }

        conn.send_control(botseat_core::voice::VoiceServerPayload::TurnCompleted {
            turn_id: effective_turn_id,
            user_message_id: None,
            run_id: None,
            assistant_message_ids: vec![message_id.to_owned()],
            status: "completed".to_owned(),
        });

        Ok(true)
    }

    /// Group streaming speech push endpoint callback (`SendToUserSpeech(to_room=true)`).
    #[allow(clippy::too_many_arguments)]
    pub async fn speak_group_chunk(
        &self,
        session_id: Uuid,
        turn_id: &str,
        run_id: &str,
        call_id: &str,
        speaker_bot_id: Uuid,
        chunk: &str,
        voice_override: Option<&str>,
    ) -> ApiResult<()> {
        if let Some(conn) = self.get_active_connection(session_id).await {
            let safe_voice = self
                .resolve_safe_speaker_voice(session_id, speaker_bot_id, voice_override)
                .await;
            conn.speak_group_chunk(
                turn_id,
                run_id,
                call_id,
                speaker_bot_id,
                chunk,
                safe_voice.as_deref(),
            )
            .await
            .map_err(|e| ApiError::unavailable("voice_tts_failed", e))?;
        }
        Ok(())
    }

    /// Group delivery settled callback (`on_group_delivery_settled`, `FP-069`).
    #[allow(clippy::too_many_arguments)]
    pub async fn on_group_delivery_settled(
        &self,
        session_id: Uuid,
        turn_id: &str,
        run_id: &str,
        call_id: &str,
        persisted_message_id: &str,
        speaker_bot_id: Uuid,
        full_text: &str,
        voice_override: Option<&str>,
    ) -> ApiResult<Option<String>> {
        if let Some(conn) = self.get_active_connection(session_id).await {
            let safe_voice = self
                .resolve_safe_speaker_voice(session_id, speaker_bot_id, voice_override)
                .await;
            return conn
                .on_group_delivery_settled(
                    turn_id,
                    run_id,
                    call_id,
                    persisted_message_id,
                    speaker_bot_id,
                    full_text,
                    safe_voice.as_deref(),
                )
                .await
                .map_err(|e| ApiError::unavailable("voice_tts_failed", e));
        }
        Ok(None)
    }

    async fn resolve_safe_speaker_voice(
        &self,
        session_id: Uuid,
        speaker_bot_id: Uuid,
        voice_override: Option<&str>,
    ) -> Option<String> {
        let snap = self.snapshots.lock().await.get(&session_id).cloned()?;
        let route_default = snap.tts_stage.voice.as_deref().unwrap_or_default();
        let candidate = match voice_override.map(str::trim).filter(|s| !s.is_empty()) {
            Some(v) => Some(v.to_owned()),
            None => Spec005BotRepo::new(self.pool.clone())
                .get_bot(speaker_bot_id)
                .await
                .ok()
                .flatten()
                .and_then(|b| b.voice),
        };
        let resolved =
            resolve_voice_for_tts_route(candidate.as_deref(), snap.tts_stage.kind, route_default);
        (!resolved.trim().is_empty()).then_some(resolved)
    }

    async fn close_session_internal(&self, session_id: Uuid, reason: &str) {
        let conn = self.active_conns.lock().await.remove(&session_id);
        if let Some(c) = conn {
            c.request_close(1000, "session_ended").await;
        }
        let snap = self.snapshots.lock().await.remove(&session_id);
        if let Some(s) = snap {
            for (model_id, lease_id) in s.managed_model_leases {
                if lease_id != model_id {
                    self.settings
                        .local_client()
                        .release_lease_by_id(&lease_id)
                        .await;
                } else {
                    self.settings.local_client().release_lease(&model_id).await;
                }
            }
        }
        self.tickets
            .lock()
            .await
            .retain(|_, t| t.session_id != session_id);
        let repo = VoiceRepo::new(self.pool.clone());
        let _ = repo
            .update_session_status(session_id, VoiceSessionStatus::Ended, Some(reason))
            .await;
    }

    async fn issue_ticket_internal(
        &self,
        session_id: Uuid,
        owner_session_id: Option<String>,
        request_origin: Option<&str>,
        settings_epoch: u64,
    ) -> ApiResult<String> {
        let mut tickets = self.tickets.lock().await;
        let now = Instant::now();
        tickets.retain(|_, t| now.saturating_duration_since(t.issued_at) < VOICE_TICKET_TTL);
        if tickets.len() >= VOICE_MAX_PENDING_TICKETS {
            return Err(ApiError::custom(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "voice_ticket_limit",
                "Too many pending voice tickets",
                true,
            ));
        }
        let mut raw = [0u8; 32];
        rand::rng().fill_bytes(&mut raw);
        let token = URL_SAFE_NO_PAD.encode(raw);
        tickets.insert(
            token.clone(),
            PendingVoiceTicket {
                token: token.clone(),
                session_id,
                owner_session_id,
                expected_origin: normalize_vnc_origin(request_origin),
                settings_epoch,
                issued_at: now,
            },
        );
        Ok(token)
    }

    async fn verify_session_ownership(
        &self,
        auth: &AuthContext,
        session: &VoiceSession,
    ) -> ApiResult<()> {
        if session.owner_user_id != auth.user_id {
            return Err(ApiError::forbidden(
                "forbidden",
                "Voice session belongs to another owner",
            ));
        }
        if let Some(bot_id) = session.bot_id {
            let bot_repo = Spec005BotRepo::new(self.pool.clone());
            if let Some(bot) = bot_repo.get_bot(bot_id).await? {
                OwnershipGuard::check_bot_owner(
                    &auth.user_id,
                    &bot.owner_user_id,
                    auth.actor_ownership_epoch.unwrap_or(bot.ownership_epoch),
                    bot.ownership_epoch,
                    bot.enterprise_lifecycle,
                )?;
            }
        }
        Ok(())
    }

    async fn build_seed_context(&self, bot_id: Uuid, channel_id: Uuid) -> LiveVoiceSeedContext {
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let persona = bot_repo
            .get_bot(bot_id)
            .await
            .ok()
            .flatten()
            .map(|b| b.instructions)
            .unwrap_or_default();

        let recent_rows = sqlx::query(
            r#"
            SELECT sender_kind, content
            FROM channel_messages
            WHERE channel_id = $1 AND deleted_at IS NULL
            ORDER BY sequence DESC
            LIMIT 30
            "#,
        )
        .bind(channel_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let mut recent = Vec::with_capacity(recent_rows.len());
        for r in recent_rows.into_iter().rev() {
            let kind: String = r.try_get("sender_kind").unwrap_or_default();
            let content: String = r.try_get("content").unwrap_or_default();
            recent.push(botseat_core::voice::LiveVoiceSeedMessage {
                role: if kind == "user" {
                    "user".to_owned()
                } else {
                    "assistant".to_owned()
                },
                text: content,
            });
        }

        let memory_rows = sqlx::query(
            r#"
            SELECT fact
            FROM memory_facts
            WHERE bot_id = $1 AND deleted_at IS NULL
            ORDER BY importance DESC, updated_at DESC
            LIMIT 20
            "#,
        )
        .bind(bot_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let memory_items: Vec<String> = memory_rows
            .into_iter()
            .filter_map(|r| r.try_get::<String, _>("fact").ok())
            .filter(|s| !s.trim().is_empty())
            .collect();

        build_live_voice_seed_context(&LiveVoiceSeedInput {
            persona,
            capabilities_summary: "Realtime voice assistant with optional host screen control"
                .to_owned(),
            memory_items,
            rules: "Keep spoken responses concise and clear.".to_owned(),
            recent_messages: recent,
            prefer_zh: true,
        })
    }
}

struct DefaultVoiceTurnCommitHandler {
    service: Arc<VoiceService>,
}

#[async_trait]
impl VoiceTurnCommitHandler for DefaultVoiceTurnCommitHandler {
    async fn handle_classic_turn(
        &self,
        session_id: Uuid,
        turn_id: String,
        text: String,
        duration_ms: u64,
        conn: Arc<ActiveVoiceConnHandle>,
    ) {
        let Some(snap) = self
            .service
            .snapshots
            .lock()
            .await
            .get(&session_id)
            .cloned()
        else {
            return;
        };

        let voice_repo = VoiceRepo::new(self.service.pool.clone());
        let turn_uuid = Uuid::parse_str(&turn_id).unwrap_or_else(|_| new_uuid_v7());
        let seq = voice_repo.next_turn_sequence(session_id).await.unwrap_or(1);
        let gen_id = conn.media().current_generation().await;

        let _ = voice_repo
            .create_turn(&VoiceTurn {
                id: turn_uuid,
                session_id,
                sequence: seq,
                generation: gen_id as i64,
                speaker_bot_id: Some(snap.bot_id),
                status: "processing".to_owned(),
                transcript_user: Some(text.clone()),
                transcript_assistant: None,
                screen_control_meta: Some(json!({ "durationMs": duration_ms })),
                started_at: Some(Utc::now()),
                completed_at: None,
                created_at: Utc::now(),
            })
            .await;

        let client_id = voice_turn_client_id(session_id, &turn_id);
        let voice_meta = json!({
            "voice": {
                "sessionId": session_id,
                "turnId": turn_id,
                "durationMs": duration_ms,
                "provider": snap.stt_stage.kind.as_str(),
                "language": snap.stt_stage.language,
            }
        });

        let chat_repo = Spec005ChatRepo::new(self.service.pool.clone());
        let msg_res = chat_repo
            .send_user_message_atomic(
                snap.channel_id,
                &text,
                Some(&client_id),
                None,
                Some(voice_meta),
            )
            .await;

        let sent = match msg_res {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!(session_id = %session_id, turn_id = %turn_id, error = %err, "Failed persisting voice user message");
                return;
            }
        };
        let user_msg_id = sent.message.id;
        if sent.was_duplicate {
            return;
        }

        if snap.is_group {
            // Resolve group responders (supports `coordinated` group wakePolicy & coordinatorBotId)
            let ch_coord = sqlx::query("SELECT group_mode, metadata FROM channels WHERE id = $1")
                .bind(snap.channel_id)
                .fetch_optional(&self.service.pool)
                .await
                .ok()
                .flatten();
            let responder_ids = if let Some(row) = ch_coord
                && row
                    .try_get::<Option<String>, _>("group_mode")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("coordinated")
            {
                let meta: Value = row
                    .try_get::<Value, _>("metadata")
                    .unwrap_or_else(|_| json!({}));
                let coord_id = meta
                    .get("coordinatorBotId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let wake_policy = meta
                    .get("wakePolicy")
                    .and_then(Value::as_str)
                    .unwrap_or("chief_first");
                resolve_coordinated_voice_responders(
                    &text,
                    &snap.participants,
                    coord_id,
                    wake_policy,
                    snap.bot_id,
                )
            } else {
                resolve_voice_responders(&text, &snap.participants, snap.bot_id)
            };
            let _ = sqlx::query(
                "UPDATE channel_rounds SET status = 'completed', completed_at = now(), updated_at = now() WHERE channel_id = $1 AND status IN ('queued', 'running')",
            )
            .bind(snap.channel_id)
            .execute(&self.service.pool)
            .await;

            let group_repo = Spec005GroupRepo::new(self.service.pool.clone());
            if let Err(err) = group_repo
                .create_round_with_deliveries(
                    snap.channel_id,
                    user_msg_id,
                    Some(user_msg_id),
                    None,
                    &responder_ids,
                )
                .await
            {
                tracing::warn!(session_id = %session_id, turn_id = %turn_id, error = %err, "Failed creating voice group round");
                conn.send_control(botseat_core::voice::VoiceServerPayload::Error {
                    code: "voice_turn_commit_failed".to_owned(),
                    message: "Failed scheduling group voice round".to_owned(),
                    retryable: true,
                });
                return;
            }
        } else {
            // Single DM: enqueue high-priority user turn with write-while-speaking + slow-tool narrator
            let queue = JobQueueRepo::new(self.service.pool.clone());
            let mut job = EnqueueJob::new(
                JobQueueName::BotWake,
                json!({
                    "kind": "user_turn",
                    "botId": snap.bot_id,
                    "channelId": snap.channel_id,
                    "messageId": user_msg_id,
                    "voiceSessionId": session_id,
                    "voiceTurnId": turn_id,
                    "voiceSpeech": true,
                    "voiceNarration": true,
                    "narrationModel": snap.narration_model,
                }),
            );
            job.dedupe_key = Some(format!("voice-turn:{session_id}:{turn_id}"));
            job.priority = 10;
            if let Err(err) = queue.enqueue(&job).await {
                tracing::warn!(session_id = %session_id, turn_id = %turn_id, error = %err, "Failed enqueuing voice user turn");
                conn.send_control(botseat_core::voice::VoiceServerPayload::Error {
                    code: "voice_turn_commit_failed".to_owned(),
                    message: "Failed enqueuing voice turn".to_owned(),
                    retryable: true,
                });
                return;
            }
        }

        let _ = voice_repo
            .update_turn(
                turn_uuid,
                "completed",
                Some(gen_id as i64),
                Some(snap.bot_id),
                None,
                None,
                Some(&json!({ "userMessageId": user_msg_id })),
                true,
            )
            .await;

        conn.send_control(botseat_core::voice::VoiceServerPayload::TurnCompleted {
            turn_id,
            user_message_id: Some(user_msg_id.to_string()),
            run_id: None,
            assistant_message_ids: Vec::new(),
            status: "completed".to_owned(),
        });
    }
}

fn session_complies_with_plan(
    snap: &VoiceSessionSnapshot,
    plan: &EffectiveVoiceRuntimePlan,
) -> bool {
    if !plan.enabled {
        return false;
    }
    if plan.local_only && snap.uses_cloud_or_compat {
        return false;
    }
    // If provider credentials were revoked so effective route is no longer available, terminate!
    if !plan.effective_route.available && snap.engine != "gemini_live" {
        return false;
    }
    if snap.engine == "gemini_live" && plan.gemini_api_key.is_none() {
        return false;
    }
    true
}

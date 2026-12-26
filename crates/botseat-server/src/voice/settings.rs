//! Encrypted voice settings storage (`system_settings(namespace='voice')`), single-source-of-truth
//! `resolve_effective_route`, `localOnly` hard isolation, and serialized atomic settings switching
//! (`Spec 009`, Task 2.2 / `FP-068`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use botseat_core::voice::{
    MAX_END_SILENCE_MS, MIN_END_SILENCE_MS, RealtimeVoiceMode, VoiceCapabilitiesView,
    VoiceDataLocation, VoiceEffectiveRoute, VoiceInteractionConfig, VoiceProviderKind,
    VoiceRetentionPolicy, VoiceRoutingConfig, VoiceStageEffectiveRoute, VoiceStageRouteConfig,
    resolve_effective_realtime_engine,
};
use botseat_db::{VoiceRepo, decrypt_voice_secret, encrypt_voice_secret};
use botseat_messaging::voice::ResolvedVoiceStageConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::Mutex;

use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};
use crate::voice::local_client::{
    VoiceLocalClient, is_allowed_catalog_model, is_allowed_kokoro_voice,
};

pub const DEFAULT_VOLCENGINE_BASE_URL: &str = "https://openspeech.bytedance.com";
pub const DEFAULT_DEEPGRAM_BASE_URL: &str = "https://api.deepgram.com";
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredProviderSecretBlock {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub stt_url: String,
    #[serde(default)]
    pub tts_url: String,
    #[serde(default)]
    pub resource_id: String,
    #[serde(default)]
    pub tts_resource_id: String,
    #[serde(default)]
    pub encrypted_api_key: Option<String>,
}

/// Complete JSONB payload stored inside `system_settings(namespace = 'voice')`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredVoiceSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub realtime_mode: RealtimeVoiceMode,
    #[serde(default = "default_provider_str")]
    pub default_provider: String,
    #[serde(default)]
    pub volcengine: StoredProviderSecretBlock,
    #[serde(default)]
    pub deepgram: StoredProviderSecretBlock,
    #[serde(default)]
    pub gemini: StoredProviderSecretBlock,
    #[serde(default)]
    pub stt_model: String,
    #[serde(default)]
    pub tts_model: String,
    #[serde(default)]
    pub voice: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub narration_model: String,
    #[serde(default)]
    pub interaction: VoiceInteractionConfig,
    #[serde(default)]
    pub routing: Option<VoiceRoutingConfig>,
    #[serde(default)]
    pub compat_stt_key_enc: Option<String>,
    #[serde(default)]
    pub compat_tts_key_enc: Option<String>,
}

fn default_provider_str() -> String {
    "volcengine".to_owned()
}

impl Default for StoredVoiceSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            realtime_mode: RealtimeVoiceMode::Auto,
            default_provider: "volcengine".to_owned(),
            volcengine: StoredProviderSecretBlock {
                base_url: DEFAULT_VOLCENGINE_BASE_URL.to_owned(),
                stt_url: String::new(),
                tts_url: String::new(),
                resource_id: "volc.seedasr.sauc.duration".to_owned(),
                tts_resource_id: "seed-tts-2.0".to_owned(),
                encrypted_api_key: None,
            },
            deepgram: StoredProviderSecretBlock {
                base_url: DEFAULT_DEEPGRAM_BASE_URL.to_owned(),
                stt_url: String::new(),
                tts_url: String::new(),
                resource_id: String::new(),
                tts_resource_id: String::new(),
                encrypted_api_key: None,
            },
            gemini: StoredProviderSecretBlock {
                base_url: DEFAULT_GEMINI_BASE_URL.to_owned(),
                stt_url: String::new(),
                tts_url: String::new(),
                resource_id: String::new(),
                tts_resource_id: String::new(),
                encrypted_api_key: None,
            },
            stt_model: String::new(),
            tts_model: String::new(),
            voice: String::new(),
            language: "zh-CN".to_owned(),
            narration_model: String::new(),
            interaction: VoiceInteractionConfig::default(),
            routing: None,
            compat_stt_key_enc: None,
            compat_tts_key_enc: None,
        }
    }
}

/// Resolved runtime voice configuration (kept strictly in memory, NEVER serialized to HTTP or DB).
#[derive(Debug, Clone)]
pub struct EffectiveVoiceRuntimePlan {
    pub enabled: bool,
    pub realtime_mode: RealtimeVoiceMode,
    pub transcribe_notes: Option<bool>,
    pub narration_model: Option<String>,
    pub local_only: bool,
    pub retention: VoiceRetentionPolicy,
    pub interaction: VoiceInteractionConfig,
    pub effective_route: VoiceEffectiveRoute,
    pub stt_stage: Option<ResolvedVoiceStageConfig>,
    pub tts_stage: Option<ResolvedVoiceStageConfig>,
    pub gemini_api_key: Option<String>,
    pub gemini_base_url: String,
    pub has_explicit_routing: bool,
    pub default_provider: String,
}

impl EffectiveVoiceRuntimePlan {
    /// Returns `true` when Gemini is selected as the unified voice provider (both STT and TTS).
    pub fn gemini_route_selected(&self) -> bool {
        self.effective_route.stt.kind == VoiceProviderKind::Gemini
            && self.effective_route.tts.kind == VoiceProviderKind::Gemini
    }

    /// Returns `true` when Gemini Live full-duplex mode is eligible and configured:
    /// requires `!local_only`, a configured Gemini API key, and either Gemini selected as the
    /// active voice provider or an explicit `realtimeMode = "live"`.
    pub fn gemini_live_ready(&self) -> bool {
        !self.local_only
            && self.gemini_api_key.is_some()
            && (self.gemini_route_selected() || self.realtime_mode == RealtimeVoiceMode::Live)
    }
}

/// Public redacted `GET /api/v0/server-settings/voice` view (NEVER leaks plaintext API keys).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicProviderSecretView {
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stt_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tts_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resource_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stt_resource_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tts_resource_id: String,
    pub configured: bool,
    pub stt: bool,
    pub tts: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_suffix: Option<String>,
}

/// Single-source-of-truth voice settings service with serialized switching guard.
pub struct VoiceSettingsService {
    pool: PgPool,
    config: Arc<ServerConfig>,
    local_client: Arc<VoiceLocalClient>,
    save_lock: Mutex<()>,
    switching: AtomicBool,
    epoch: AtomicU64,
}

impl VoiceSettingsService {
    pub fn new(
        pool: PgPool,
        config: Arc<ServerConfig>,
        local_client: Arc<VoiceLocalClient>,
    ) -> Self {
        Self {
            pool,
            config,
            local_client,
            save_lock: Mutex::new(()),
            switching: AtomicBool::new(false),
            epoch: AtomicU64::new(1),
        }
    }

    pub fn is_switching(&self) -> bool {
        self.switching.load(Ordering::SeqCst)
    }

    pub fn current_epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    pub fn local_client(&self) -> &Arc<VoiceLocalClient> {
        &self.local_client
    }

    /// Ensure any `Managed` STT/TTS stage in `plan` has an active loopback `voice-local` endpoint
    /// (lazily bootstrapping and starting the dynamic runtime on first use).
    pub async fn prepare_managed_plan(
        &self,
        plan: &mut EffectiveVoiceRuntimePlan,
    ) -> ApiResult<()> {
        let needs_stt = plan
            .stt_stage
            .as_ref()
            .is_some_and(|s| s.kind == VoiceProviderKind::Managed);
        let needs_tts = plan
            .tts_stage
            .as_ref()
            .is_some_and(|s| s.kind == VoiceProviderKind::Managed);
        if !needs_stt && !needs_tts {
            return Ok(());
        }
        let ep = self.local_client.ensure_endpoint().await?;
        // Ensure a freshly spawned managed runtime honors the saved retention policy (`resident`/`release`/`balanced`).
        self.local_client.sync_retention(plan.retention).await;
        let v1 = ep.v1_base_url();
        if needs_stt && let Some(stt) = plan.stt_stage.as_mut() {
            stt.base_url = v1.clone();
            stt.api_key = ep.token.clone();
        }
        if needs_tts && let Some(tts) = plan.tts_stage.as_mut() {
            tts.base_url = v1;
            tts.api_key = ep.token;
        }
        Ok(())
    }

    pub async fn load_stored(&self) -> ApiResult<StoredVoiceSettings> {
        let repo = VoiceRepo::new(self.pool.clone());
        match repo.get_voice_settings_raw().await? {
            Some((val, _)) => serde_json::from_value(val).map_err(|e| {
                ApiError::unavailable(
                    "voice_settings_corrupted",
                    format!("Invalid stored voice settings: {e}"),
                )
            }),
            None => Ok(StoredVoiceSettings::default()),
        }
    }

    /// Single source of truth for resolving effective STT/TTS routes across session creation,
    /// `/check`, TTS preview, narration, and `localOnly` enforcement (`Requirement 2.3`).
    pub fn resolve_effective_route(
        &self,
        stored: &StoredVoiceSettings,
    ) -> EffectiveVoiceRuntimePlan {
        let secret = &self.config.auth_secret;
        let volc_key = decrypt_opt(secret, stored.volcengine.encrypted_api_key.as_deref());
        let dg_key = decrypt_opt(secret, stored.deepgram.encrypted_api_key.as_deref());
        let gem_key = decrypt_opt(secret, stored.gemini.encrypted_api_key.as_deref());
        let compat_stt_key = decrypt_opt(secret, stored.compat_stt_key_enc.as_deref());
        let compat_tts_key = decrypt_opt(secret, stored.compat_tts_key_enc.as_deref());

        let (local_only, retention, stt_cfg, tts_cfg) = if let Some(r) = &stored.routing {
            (r.local_only, r.retention, r.stt.clone(), r.tts.clone())
        } else {
            let legacy_kind = if stored.default_provider.eq_ignore_ascii_case("deepgram") {
                VoiceProviderKind::Deepgram
            } else {
                VoiceProviderKind::Volcengine
            };
            (
                false,
                VoiceRetentionPolicy::Balanced,
                VoiceStageRouteConfig {
                    kind: legacy_kind,
                    base_url: None,
                    model: non_empty_opt(&stored.stt_model),
                    voice: None,
                    language: non_empty_opt(&stored.language),
                    format: None,
                },
                VoiceStageRouteConfig {
                    kind: legacy_kind,
                    base_url: None,
                    model: non_empty_opt(&stored.tts_model),
                    voice: non_empty_opt(&stored.voice),
                    language: non_empty_opt(&stored.language),
                    format: None,
                },
            )
        };

        let (stt_view, stt_stage) = self.resolve_stage(
            true,
            &stt_cfg,
            local_only,
            stored,
            volc_key.as_deref(),
            dg_key.as_deref(),
            gem_key.as_deref(),
            compat_stt_key.as_deref(),
        );
        let (tts_view, tts_stage) = self.resolve_stage(
            false,
            &tts_cfg,
            local_only,
            stored,
            volc_key.as_deref(),
            dg_key.as_deref(),
            gem_key.as_deref(),
            compat_tts_key.as_deref(),
        );

        let combined_loc = if stt_view.data_location == VoiceDataLocation::Cloud
            || tts_view.data_location == VoiceDataLocation::Cloud
        {
            VoiceDataLocation::Cloud
        } else if stt_view.data_location == VoiceDataLocation::CustomCompatible
            || tts_view.data_location == VoiceDataLocation::CustomCompatible
        {
            VoiceDataLocation::CustomCompatible
        } else {
            VoiceDataLocation::LocalManaged
        };

        let available = stt_view.available && tts_view.available;
        let effective_route = VoiceEffectiveRoute {
            available,
            local_only,
            stt: stt_view,
            tts: tts_view,
            data_location: combined_loc,
        };

        EffectiveVoiceRuntimePlan {
            enabled: stored.enabled,
            realtime_mode: stored.realtime_mode,
            transcribe_notes: stored.routing.as_ref().and_then(|r| r.transcribe_notes),
            narration_model: non_empty_opt(&stored.narration_model),
            local_only,
            retention,
            interaction: stored.interaction.clone(),
            effective_route,
            stt_stage,
            tts_stage,
            gemini_api_key: if local_only { None } else { gem_key },
            gemini_base_url: non_empty_or(&stored.gemini.base_url, DEFAULT_GEMINI_BASE_URL),
            has_explicit_routing: stored.routing.is_some(),
            default_provider: stored.default_provider.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_stage(
        &self,
        is_stt: bool,
        cfg: &VoiceStageRouteConfig,
        local_only: bool,
        stored: &StoredVoiceSettings,
        volc_key: Option<&str>,
        dg_key: Option<&str>,
        gem_key: Option<&str>,
        compat_key: Option<&str>,
    ) -> (VoiceStageEffectiveRoute, Option<ResolvedVoiceStageConfig>) {
        // Hard privacy invariant: when `localOnly = true`, ANY non-managed stage is rejected!
        if local_only && cfg.kind != VoiceProviderKind::Managed {
            return (
                VoiceStageEffectiveRoute {
                    kind: cfg.kind,
                    model: cfg.model.clone().unwrap_or_default(),
                    voice: cfg.voice.clone(),
                    language: cfg.language.clone(),
                    available: false,
                    reason: Some("local_only_requires_managed".to_owned()),
                    data_location: VoiceDataLocation::Cloud,
                },
                None,
            );
        }

        let cfg_model = cfg
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let cfg_voice = cfg
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let cfg_language = cfg
            .language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let cfg_format = cfg
            .format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        match cfg.kind {
            VoiceProviderKind::Volcengine => {
                let model = cfg_model
                    .or_else(|| {
                        if is_stt {
                            non_empty_opt(&stored.stt_model)
                        } else {
                            non_empty_opt(&stored.tts_model)
                        }
                    })
                    .unwrap_or_else(|| {
                        if is_stt {
                            "bigmodel".to_owned()
                        } else {
                            "seed-tts-2.0".to_owned()
                        }
                    });
                let voice = if is_stt {
                    None
                } else {
                    Some(
                        cfg_voice
                            .or_else(|| non_empty_opt(&stored.voice))
                            .unwrap_or_else(|| "zh_female_vv_uranus_bigtts".to_owned()),
                    )
                };
                let language = cfg_language
                    .or_else(|| non_empty_opt(&stored.language))
                    .or_else(|| Some("zh-CN".to_owned()));
                let ok = volc_key.is_some();
                let view = VoiceStageEffectiveRoute {
                    kind: VoiceProviderKind::Volcengine,
                    model: model.clone(),
                    voice: voice.clone(),
                    language: language.clone(),
                    available: ok,
                    reason: (!ok).then(|| "volcengine_api_key_missing".to_owned()),
                    data_location: VoiceDataLocation::Cloud,
                };
                let custom_ws_url = if is_stt {
                    non_empty_opt(&stored.volcengine.stt_url)
                } else {
                    non_empty_opt(&stored.volcengine.tts_url)
                };
                let stage = ok.then(|| ResolvedVoiceStageConfig {
                    kind: VoiceProviderKind::Volcengine,
                    base_url: custom_ws_url.unwrap_or_else(|| {
                        non_empty_or(&stored.volcengine.base_url, DEFAULT_VOLCENGINE_BASE_URL)
                    }),
                    api_key: volc_key.map(str::to_owned),
                    resource_id: Some(if is_stt {
                        non_empty_or(&stored.volcengine.resource_id, "volc.seedasr.sauc.duration")
                    } else {
                        non_empty_or(&stored.volcengine.tts_resource_id, "seed-tts-2.0")
                    }),
                    model,
                    voice,
                    language,
                    format: Some("pcm".to_owned()),
                });
                (view, stage)
            }
            VoiceProviderKind::Deepgram => {
                let model = cfg_model.unwrap_or_else(|| {
                    if is_stt {
                        "nova-3".to_owned()
                    } else {
                        "aura-2-thalia-en".to_owned()
                    }
                });
                let voice = if is_stt {
                    None
                } else {
                    Some(
                        cfg_voice
                            .or_else(|| non_empty_opt(&stored.voice))
                            .unwrap_or_else(|| "aura-2-thalia-en".to_owned()),
                    )
                };
                let language = cfg_language
                    .or_else(|| non_empty_opt(&stored.language))
                    .or_else(|| Some("en-US".to_owned()));
                let ok = dg_key.is_some();
                let view = VoiceStageEffectiveRoute {
                    kind: VoiceProviderKind::Deepgram,
                    model: model.clone(),
                    voice: voice.clone(),
                    language: language.clone(),
                    available: ok,
                    reason: (!ok).then(|| "deepgram_api_key_missing".to_owned()),
                    data_location: VoiceDataLocation::Cloud,
                };
                let stage = ok.then(|| ResolvedVoiceStageConfig {
                    kind: VoiceProviderKind::Deepgram,
                    base_url: non_empty_or(&stored.deepgram.base_url, DEFAULT_DEEPGRAM_BASE_URL),
                    api_key: dg_key.map(str::to_owned),
                    resource_id: None,
                    model,
                    voice,
                    language,
                    format: Some("pcm".to_owned()),
                });
                (view, stage)
            }
            VoiceProviderKind::Gemini => {
                let model = cfg_model.unwrap_or_else(|| {
                    if is_stt {
                        "gemini-transcribe-live-1".to_owned()
                    } else {
                        "gemini-3.8-flash-tts".to_owned()
                    }
                });
                let voice = if is_stt {
                    None
                } else {
                    Some(cfg_voice.unwrap_or_else(|| "Kore".to_owned()))
                };
                let language = cfg_language;
                let ok = gem_key.is_some();
                let view = VoiceStageEffectiveRoute {
                    kind: VoiceProviderKind::Gemini,
                    model: model.clone(),
                    voice: voice.clone(),
                    language: language.clone(),
                    available: ok,
                    reason: (!ok).then(|| "gemini_api_key_missing".to_owned()),
                    data_location: VoiceDataLocation::Cloud,
                };
                let stage = ok.then(|| ResolvedVoiceStageConfig {
                    kind: VoiceProviderKind::Gemini,
                    base_url: non_empty_or(&stored.gemini.base_url, DEFAULT_GEMINI_BASE_URL),
                    api_key: gem_key.map(str::to_owned),
                    resource_id: None,
                    model,
                    voice,
                    language,
                    format: Some("pcm".to_owned()),
                });
                (view, stage)
            }
            VoiceProviderKind::Compatible => {
                let base_url = cfg.base_url.clone().unwrap_or_default().trim().to_owned();
                let model = cfg_model.unwrap_or_default();
                let voice = if is_stt {
                    None
                } else {
                    Some(cfg_voice.unwrap_or_else(|| "alloy".to_owned()))
                };
                let language = cfg_language.or_else(|| non_empty_opt(&stored.language));
                let ok = !base_url.is_empty() && !model.is_empty();
                let reason = if base_url.is_empty() {
                    Some("compatible_base_url_missing".to_owned())
                } else if model.is_empty() {
                    Some("compatible_model_missing".to_owned())
                } else {
                    None
                };
                let view = VoiceStageEffectiveRoute {
                    kind: VoiceProviderKind::Compatible,
                    model: model.clone(),
                    voice: voice.clone(),
                    language: language.clone(),
                    available: ok,
                    reason,
                    data_location: VoiceDataLocation::CustomCompatible,
                };
                let stage = ok.then(|| ResolvedVoiceStageConfig {
                    kind: VoiceProviderKind::Compatible,
                    base_url,
                    api_key: compat_key.map(str::to_owned),
                    resource_id: None,
                    model,
                    voice,
                    language,
                    format: Some(cfg_format.unwrap_or_else(|| "pcm".to_owned())),
                });
                (view, stage)
            }
            VoiceProviderKind::Managed => {
                let model = cfg_model.unwrap_or_else(|| {
                    if is_stt {
                        "sensevoice-small-int8".to_owned()
                    } else {
                        "kokoro-multi-lang-v1_1".to_owned()
                    }
                });
                let voice = if is_stt {
                    None
                } else {
                    Some(cfg_voice.unwrap_or_else(|| "zf_001".to_owned()))
                };
                let language = cfg_language
                    .or_else(|| non_empty_opt(&stored.language))
                    .or_else(|| {
                        Some(if is_stt {
                            "zh".to_owned()
                        } else {
                            "zh-CN".to_owned()
                        })
                    });
                let model_valid = is_allowed_catalog_model(&model);
                let voice_valid = voice.as_deref().is_none_or(is_allowed_kokoro_voice);
                let ok = model_valid && voice_valid;
                let reason = if !model_valid {
                    Some("invalid_managed_model".to_owned())
                } else if !voice_valid {
                    Some("invalid_managed_voice".to_owned())
                } else {
                    None
                };
                let view = VoiceStageEffectiveRoute {
                    kind: VoiceProviderKind::Managed,
                    model: model.clone(),
                    voice: voice.clone(),
                    language: language.clone(),
                    available: ok,
                    reason,
                    data_location: VoiceDataLocation::LocalManaged,
                };
                let stage = ok.then(|| ResolvedVoiceStageConfig {
                    kind: VoiceProviderKind::Managed,
                    base_url: self.local_client.v1_base_url(),
                    api_key: self.local_client.bearer_token().map(str::to_owned),
                    resource_id: None,
                    model,
                    voice,
                    language,
                    format: Some(cfg_format.unwrap_or_else(|| "pcm".to_owned())),
                });
                (view, stage)
            }
        }
    }

    /// Build the redacted personal-space JSON response for `GET /api/v0/server-settings/voice`.
    pub async fn get_public_view(
        &self,
        stream_infer_available: bool,
        screen_bridge_connected: bool,
    ) -> ApiResult<Value> {
        let stored = self.load_stored().await?;
        let plan = self.resolve_effective_route(&stored);
        let secret = &self.config.auth_secret;

        let gemini_live_ready = plan.gemini_live_ready();
        let (engine, screen_control) = resolve_effective_realtime_engine(
            stored.realtime_mode,
            false,
            false,
            plan.local_only,
            gemini_live_ready,
            stream_infer_available,
            plan.effective_route.available,
        );

        let capabilities = VoiceCapabilitiesView {
            realtime_voice: stored.enabled && (plan.effective_route.available || gemini_live_ready),
            screen_control: stored.enabled && screen_control && screen_bridge_connected,
            voice_transcription: true,
            managed_models: true,
            push_to_talk: true,
            pause_output: true,
            split_speech: true,
            effective_engine: engine.to_owned(),
        };

        let compat_stt_plain = decrypt_opt(secret, stored.compat_stt_key_enc.as_deref());
        let compat_tts_plain = decrypt_opt(secret, stored.compat_tts_key_enc.as_deref());
        let providers = json!({
            "volcengine": redact_provider(secret, &stored.volcengine),
            "deepgram": redact_provider(secret, &stored.deepgram),
            "gemini": redact_provider(secret, &stored.gemini),
            "compatible": {
                "stt": redact_key_only(secret, stored.compat_stt_key_enc.as_deref()),
                "tts": redact_key_only(secret, stored.compat_tts_key_enc.as_deref()),
            }
        });

        let routing_view = stored.routing.as_ref().map(|r| {
            let mut val = serde_json::to_value(r).unwrap_or(Value::Null);
            if let Some(stt_obj) = val.get_mut("stt").and_then(Value::as_object_mut) {
                stt_obj.insert(
                    "apiKeyConfigured".to_owned(),
                    Value::Bool(compat_stt_plain.is_some()),
                );
                stt_obj.insert(
                    "apiKeySuffix".to_owned(),
                    compat_stt_plain
                        .as_deref()
                        .map(|k| Value::String(mask_suffix_4(k)))
                        .unwrap_or(Value::Null),
                );
            }
            if let Some(tts_obj) = val.get_mut("tts").and_then(Value::as_object_mut) {
                tts_obj.insert(
                    "apiKeyConfigured".to_owned(),
                    Value::Bool(compat_tts_plain.is_some()),
                );
                tts_obj.insert(
                    "apiKeySuffix".to_owned(),
                    compat_tts_plain
                        .as_deref()
                        .map(|k| Value::String(mask_suffix_4(k)))
                        .unwrap_or(Value::Null),
                );
            }
            val
        });

        Ok(json!({
            "enabled": stored.enabled,
            "realtimeMode": stored.realtime_mode,
            "defaultProvider": stored.default_provider,
            "providers": providers,
            "sttModel": stored.stt_model,
            "ttsModel": stored.tts_model,
            "voice": stored.voice,
            "language": stored.language,
            "narrationModel": stored.narration_model,
            "capabilities": capabilities,
            "interaction": stored.interaction,
            "routing": routing_view,
            "effectiveRoute": plan.effective_route,
            "workspaceScope": "personal",
        }))
    }

    /// Serialized settings update with validation, encryption, epoch bump, and caller-provided
    /// cleanup hook (to abort probes/prewarms and close non-compliant sessions with WS `1008`).
    pub async fn save_settings<F, Fut>(
        &self,
        body: &Value,
        stream_infer_available: bool,
        screen_bridge_connected: bool,
        on_switched: F,
    ) -> ApiResult<Value>
    where
        F: FnOnce(EffectiveVoiceRuntimePlan, u64) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        let _lock = self.save_lock.lock().await;
        self.switching.store(true, Ordering::SeqCst);
        let res = self
            .save_settings_inner(
                body,
                stream_infer_available,
                screen_bridge_connected,
                on_switched,
            )
            .await;
        self.switching.store(false, Ordering::SeqCst);
        res
    }

    async fn save_settings_inner<F, Fut>(
        &self,
        body: &Value,
        stream_infer_available: bool,
        screen_bridge_connected: bool,
        on_switched: F,
    ) -> ApiResult<Value>
    where
        F: FnOnce(EffectiveVoiceRuntimePlan, u64) -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        let obj = body.as_object().ok_or_else(|| {
            ApiError::bad_request(
                "invalid_voice_settings",
                "Voice settings must be a JSON object",
            )
        })?;
        let mut next = self.load_stored().await?;
        let secret = &self.config.auth_secret;

        if let Some(v) = obj.get("enabled").and_then(Value::as_bool) {
            next.enabled = v;
        }
        if let Some(v) = obj.get("realtimeMode") {
            next.realtime_mode = serde_json::from_value(v.clone()).map_err(|_| {
                ApiError::bad_request(
                    "invalid_voice_settings",
                    "realtimeMode must be auto, live, cascaded, or classic",
                )
            })?;
        }
        if let Some(v) = obj.get("defaultProvider").and_then(Value::as_str) {
            if !matches!(v, "volcengine" | "deepgram") {
                return Err(ApiError::bad_request(
                    "invalid_voice_settings",
                    "defaultProvider must be volcengine or deepgram",
                ));
            }
            next.default_provider = v.to_owned();
        }
        for (field, target) in [
            ("sttModel", &mut next.stt_model),
            ("ttsModel", &mut next.tts_model),
            ("voice", &mut next.voice),
            ("language", &mut next.language),
            ("narrationModel", &mut next.narration_model),
        ] {
            if let Some(v) = obj.get(field).and_then(Value::as_str) {
                if v.chars().count() > 200 {
                    return Err(ApiError::bad_request(
                        "invalid_voice_settings",
                        format!("{field} must be <= 200 characters"),
                    ));
                }
                *target = v.trim().to_owned();
            }
        }

        // Interaction settings (`null` restores defaults)
        if let Some(inter_val) = obj.get("interaction") {
            if inter_val.is_null() {
                next.interaction = VoiceInteractionConfig::default();
            } else {
                let parsed: VoiceInteractionConfig = serde_json::from_value(inter_val.clone())
                    .map_err(|_| {
                        ApiError::bad_request(
                            "invalid_voice_settings",
                            "Invalid interaction configuration",
                        )
                    })?;
                if !(MIN_END_SILENCE_MS..=MAX_END_SILENCE_MS).contains(&parsed.end_silence_ms) {
                    return Err(ApiError::bad_request(
                        "invalid_voice_settings",
                        format!(
                            "endSilenceMs must be between {MIN_END_SILENCE_MS} and {MAX_END_SILENCE_MS}"
                        ),
                    ));
                }
                next.interaction = parsed;
            }
        }

        // Provider secret updates (nested `providers.*` and flat top-level fields)
        if let Some(provs) = obj.get("providers").and_then(Value::as_object) {
            apply_provider_update(secret, provs.get("volcengine"), &mut next.volcengine)?;
            apply_provider_update(secret, provs.get("deepgram"), &mut next.deepgram)?;
            apply_provider_update(secret, provs.get("gemini"), &mut next.gemini)?;
            if let Some(compat) = provs.get("compatible").and_then(Value::as_object) {
                if let Some(stt_obj) = compat.get("stt").and_then(Value::as_object)
                    && let Some(key_val) = stt_obj.get("apiKey")
                {
                    apply_key_mutation(secret, key_val, &mut next.compat_stt_key_enc)?;
                }
                if let Some(tts_obj) = compat.get("tts").and_then(Value::as_object)
                    && let Some(key_val) = tts_obj.get("apiKey")
                {
                    apply_key_mutation(secret, key_val, &mut next.compat_tts_key_enc)?;
                }
            }
        }
        // Flat top-level provider fields (omit = keep, null = delete, string = update)
        if let Some(v) = obj.get("volcengineApiKey") {
            apply_key_mutation(secret, v, &mut next.volcengine.encrypted_api_key)?;
        }
        if let Some(v) = obj.get("geminiApiKey") {
            apply_key_mutation(secret, v, &mut next.gemini.encrypted_api_key)?;
        }
        if let Some(v) = obj.get("deepgramApiKey") {
            apply_key_mutation(secret, v, &mut next.deepgram.encrypted_api_key)?;
        }
        if let Some(v) = obj.get("volcengineBaseUrl").and_then(Value::as_str) {
            next.volcengine.base_url = v.trim().to_owned();
        }
        if let Some(v) = obj.get("volcengineSttUrl").and_then(Value::as_str) {
            next.volcengine.stt_url = v.trim().to_owned();
        }
        if let Some(v) = obj.get("volcengineTtsUrl").and_then(Value::as_str) {
            next.volcengine.tts_url = v.trim().to_owned();
        }
        if let Some(v) = obj.get("volcengineSttResourceId").and_then(Value::as_str) {
            next.volcengine.resource_id = v.trim().to_owned();
        }
        if let Some(v) = obj.get("volcengineTtsResourceId").and_then(Value::as_str) {
            next.volcengine.tts_resource_id = v.trim().to_owned();
        }
        if let Some(v) = obj.get("deepgramBaseUrl").and_then(Value::as_str) {
            next.deepgram.base_url = v.trim().to_owned();
        }

        // Routing block (`null` restores legacy combination & clears compatible keys)
        if let Some(routing_val) = obj.get("routing") {
            if routing_val.is_null() {
                next.routing = None;
                next.compat_stt_key_enc = None;
                next.compat_tts_key_enc = None;
            } else {
                let parsed: VoiceRoutingConfig = serde_json::from_value(routing_val.clone())
                    .map_err(|_| {
                        ApiError::bad_request(
                            "invalid_voice_settings",
                            "Invalid independent STT/TTS routing configuration",
                        )
                    })?;

                // Changing a compatible base URL clears the saved key unless a new key is provided.
                let prev_stt_url = next
                    .routing
                    .as_ref()
                    .and_then(|r| r.stt.base_url.as_deref())
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let prev_tts_url = next
                    .routing
                    .as_ref()
                    .and_then(|r| r.tts.base_url.as_deref())
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let next_stt_url = parsed
                    .stt
                    .base_url
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let next_tts_url = parsed
                    .tts
                    .base_url
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                if parsed.stt.kind != VoiceProviderKind::Compatible || next_stt_url != prev_stt_url
                {
                    next.compat_stt_key_enc = None;
                }
                if parsed.tts.kind != VoiceProviderKind::Compatible || next_tts_url != prev_tts_url
                {
                    next.compat_tts_key_enc = None;
                }
                // Also support inline `stt.apiKey` / `tts.apiKey` inside `routing`
                if let Some(r_obj) = routing_val.as_object() {
                    if let Some(k) = r_obj.get("stt").and_then(|s| s.get("apiKey")) {
                        apply_key_mutation(secret, k, &mut next.compat_stt_key_enc)?;
                    }
                    if let Some(k) = r_obj.get("tts").and_then(|s| s.get("apiKey")) {
                        apply_key_mutation(secret, k, &mut next.compat_tts_key_enc)?;
                    }
                }

                // Hard privacy invariant: `localOnly = true` requires BOTH sides `managed`!
                if parsed.local_only
                    && (parsed.stt.kind != VoiceProviderKind::Managed
                        || parsed.tts.kind != VoiceProviderKind::Managed)
                {
                    return Err(ApiError::bad_request(
                        "invalid_voice_settings",
                        "localOnly requires both STT and TTS routes to use managed local models",
                    ));
                }

                // Validate managed catalog model IDs & voices (ignoring empty strings that fall back to defaults)
                if parsed.stt.kind == VoiceProviderKind::Managed
                    && let Some(m) = parsed
                        .stt
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    && !is_allowed_catalog_model(m)
                {
                    return Err(ApiError::bad_request(
                        "invalid_voice_settings",
                        format!("Unsupported managed STT model '{m}'"),
                    ));
                }
                if parsed.tts.kind == VoiceProviderKind::Managed {
                    if let Some(m) = parsed
                        .tts
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        && !is_allowed_catalog_model(m)
                    {
                        return Err(ApiError::bad_request(
                            "invalid_voice_settings",
                            format!("Unsupported managed TTS model '{m}'"),
                        ));
                    }
                    if let Some(v) = parsed
                        .tts
                        .voice
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        && !is_allowed_kokoro_voice(v)
                    {
                        return Err(ApiError::bad_request(
                            "invalid_voice_settings",
                            format!("Unsupported managed TTS voice '{v}'"),
                        ));
                    }
                }

                next.routing = Some(parsed);
            }
        }

        let repo = VoiceRepo::new(self.pool.clone());
        let serialized = serde_json::to_value(&next)
            .map_err(|e| ApiError::unavailable("voice_settings_serialize_failed", e.to_string()))?;
        repo.save_voice_settings_raw(&serialized).await?;

        let new_epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let plan = self.resolve_effective_route(&next);

        if let Some(r) = &next.routing {
            self.local_client.sync_retention(r.retention).await;
        }

        if let Err(cleanup_err) = on_switched(plan, new_epoch).await {
            return Err(ApiError::custom(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "voice_settings_cleanup_failed",
                format!("Settings saved, but active session cleanup failed: {cleanup_err}"),
                false,
            ));
        }

        self.get_public_view(stream_infer_available, screen_bridge_connected)
            .await
    }
}

fn apply_provider_update(
    secret: &[u8],
    val: Option<&Value>,
    target: &mut StoredProviderSecretBlock,
) -> ApiResult<()> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Ok(());
    };
    if let Some(u) = obj.get("baseUrl").and_then(Value::as_str) {
        target.base_url = u.trim().to_owned();
    }
    if let Some(u) = obj.get("sttUrl").and_then(Value::as_str) {
        target.stt_url = u.trim().to_owned();
    }
    if let Some(u) = obj.get("ttsUrl").and_then(Value::as_str) {
        target.tts_url = u.trim().to_owned();
    }
    if let Some(r) = obj
        .get("sttResourceId")
        .or_else(|| obj.get("resourceId"))
        .and_then(Value::as_str)
    {
        target.resource_id = r.trim().to_owned();
    }
    if let Some(r) = obj.get("ttsResourceId").and_then(Value::as_str) {
        target.tts_resource_id = r.trim().to_owned();
    }
    if let Some(key_val) = obj.get("apiKey") {
        apply_key_mutation(secret, key_val, &mut target.encrypted_api_key)?;
    }
    Ok(())
}

fn apply_key_mutation(secret: &[u8], key_val: &Value, dest: &mut Option<String>) -> ApiResult<()> {
    if key_val.is_null() {
        *dest = None;
        return Ok(());
    }
    if let Some(s) = key_val.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            *dest = None;
        } else {
            let enc = encrypt_voice_secret(secret, trimmed)?;
            *dest = Some(enc);
        }
        return Ok(());
    }
    Err(ApiError::bad_request(
        "invalid_voice_settings",
        "apiKey must be a string or null",
    ))
}

fn redact_provider(secret: &[u8], block: &StoredProviderSecretBlock) -> PublicProviderSecretView {
    let plain = decrypt_opt(secret, block.encrypted_api_key.as_deref());
    let configured = plain.is_some();
    PublicProviderSecretView {
        base_url: block.base_url.clone(),
        stt_url: block.stt_url.clone(),
        tts_url: block.tts_url.clone(),
        resource_id: block.resource_id.clone(),
        stt_resource_id: block.resource_id.clone(),
        tts_resource_id: block.tts_resource_id.clone(),
        configured,
        stt: configured,
        tts: configured,
        api_key_suffix: plain.as_deref().map(mask_suffix_4),
    }
}

fn redact_key_only(secret: &[u8], enc: Option<&str>) -> Value {
    let plain = decrypt_opt(secret, enc);
    json!({
        "configured": plain.is_some(),
        "apiKeySuffix": plain.as_deref().map(mask_suffix_4),
    })
}

fn mask_suffix_4(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let keep = chars.len().min(4);
    chars[chars.len() - keep..].iter().collect()
}

fn decrypt_opt(secret: &[u8], enc: Option<&str>) -> Option<String> {
    enc.and_then(|e| decrypt_voice_secret(secret, e).ok())
        .filter(|s| !s.trim().is_empty())
}

fn non_empty_opt(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn non_empty_or(s: &str, default: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        default.to_owned()
    } else {
        t.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_plan(
        stt_kind: VoiceProviderKind,
        tts_kind: VoiceProviderKind,
        realtime_mode: RealtimeVoiceMode,
        local_only: bool,
        has_gemini_key: bool,
    ) -> EffectiveVoiceRuntimePlan {
        let mk_stage = |kind: VoiceProviderKind| VoiceStageEffectiveRoute {
            kind,
            model: String::new(),
            voice: None,
            language: None,
            available: true,
            reason: None,
            data_location: if kind == VoiceProviderKind::Managed {
                VoiceDataLocation::LocalManaged
            } else {
                VoiceDataLocation::Cloud
            },
        };
        EffectiveVoiceRuntimePlan {
            enabled: true,
            realtime_mode,
            transcribe_notes: None,
            narration_model: None,
            local_only,
            retention: VoiceRetentionPolicy::Balanced,
            interaction: VoiceInteractionConfig::default(),
            effective_route: VoiceEffectiveRoute {
                available: true,
                local_only,
                stt: mk_stage(stt_kind),
                tts: mk_stage(tts_kind),
                data_location: VoiceDataLocation::Cloud,
            },
            stt_stage: None,
            tts_stage: None,
            gemini_api_key: has_gemini_key.then(|| "AIzaTestKey".to_owned()),
            gemini_base_url: DEFAULT_GEMINI_BASE_URL.to_owned(),
            has_explicit_routing: true,
            default_provider: "volcengine".to_owned(),
        }
    }

    #[test]
    fn gemini_live_auto_enables_only_when_gemini_is_selected() {
        // Unified Gemini + key + auto -> Gemini Live auto-enabled
        let gemini_plan = make_plan(
            VoiceProviderKind::Gemini,
            VoiceProviderKind::Gemini,
            RealtimeVoiceMode::Auto,
            false,
            true,
        );
        assert!(gemini_plan.gemini_route_selected());
        assert!(gemini_plan.gemini_live_ready());
        assert_eq!(
            resolve_effective_realtime_engine(
                gemini_plan.realtime_mode,
                false,
                false,
                gemini_plan.local_only,
                gemini_plan.gemini_live_ready(),
                true,
                true,
            ),
            ("gemini_live", true)
        );

        // Volcengine selected + leftover Gemini key + auto -> stays on Volcengine (cascaded), NOT hijacked by Gemini Live
        let volc_plan = make_plan(
            VoiceProviderKind::Volcengine,
            VoiceProviderKind::Volcengine,
            RealtimeVoiceMode::Auto,
            false,
            true,
        );
        assert!(!volc_plan.gemini_route_selected());
        assert!(!volc_plan.gemini_live_ready());
        assert_eq!(
            resolve_effective_realtime_engine(
                volc_plan.realtime_mode,
                false,
                false,
                volc_plan.local_only,
                volc_plan.gemini_live_ready(),
                true,
                true,
            ),
            ("cascaded", true)
        );

        // Local-only never enables Gemini Live even with explicit live mode
        let local_plan = make_plan(
            VoiceProviderKind::Managed,
            VoiceProviderKind::Managed,
            RealtimeVoiceMode::Live,
            true,
            true,
        );
        assert!(!local_plan.gemini_live_ready());
    }
}

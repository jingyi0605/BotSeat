//! Enterprise space realtime voice governance guard & Hub voice lease client (`Requirement 5.1`).
//!
//! Hard boundaries:
//! - Enterprise spaces NEVER allow custom voice models, keys, `/check`, `/models`, or local host
//!   screen control (`screen_space_unsupported`).
//! - Enterprise voice sessions MUST verify workspace voice policy via Hub (else `403 enterprise_voice_unauthorized`)
//!   and request `realtime_stt` + `realtime_tts` execution leases bound to real `bot.owner_user_id`
//!   and `bot.ownership_epoch`, NEVER falling back to personal settings or `voice-local`.

use botseat_core::voice::VoiceProviderKind;
use botseat_messaging::voice::ResolvedVoiceStageConfig;
use serde_json::json;

use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};
use crate::model_gateway::hub_client::HubModelClient;

/// Resolved Hub-managed enterprise voice stages returned for a single authorized session.
#[derive(Debug, Clone)]
pub struct EnterpriseVoiceLeaseBundle {
    pub stt: ResolvedVoiceStageConfig,
    pub tts: ResolvedVoiceStageConfig,
    pub lease_ids: Vec<String>,
}

/// Reject personal-only voice settings/model surfaces when running in enterprise space.
pub fn require_personal_voice_surface(config: &ServerConfig, surface: &str) -> ApiResult<()> {
    if config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_model_managed_by_hub",
            format!("Voice surface '{surface}' is centrally managed by Enterprise Hub"),
        ));
    }
    Ok(())
}

/// Authorize enterprise realtime voice via Hub workspace policy and issue `realtime_stt` &
/// `realtime_tts` execution leases for the bot's authoritative owner & ownership epoch.
pub async fn authorize_enterprise_voice_session(
    hub: &HubModelClient,
    config: &ServerConfig,
    bot_owner_user_id: &str,
    bot_ownership_epoch: i32,
    session_id: &str,
) -> ApiResult<EnterpriseVoiceLeaseBundle> {
    let policy = hub.get_workspace_policy(config, false).await;
    let voice_allowed = policy.policy_confirmed
        && policy
            .enabled_capabilities
            .iter()
            .any(|c| matches!(c.as_str(), "realtime_voice" | "realtime_stt" | "voice"));
    if !voice_allowed {
        return Err(ApiError::forbidden(
            "enterprise_voice_unauthorized",
            "Enterprise Hub voice policy is not confirmed or realtime voice is disabled",
        ));
    }

    let stt_inv = format!("voice-stt-{session_id}-ep{bot_ownership_epoch}");
    let tts_inv = format!("voice-tts-{session_id}-ep{bot_ownership_epoch}");

    let stt_lease = hub
        .authorize_invocation(config, "realtime_stt", bot_owner_user_id, &stt_inv)
        .await
        .map_err(|_| {
            ApiError::forbidden(
                "enterprise_voice_unauthorized",
                "Enterprise Hub denied realtime_stt voice lease",
            )
        })?;
    let tts_lease = hub
        .authorize_invocation(config, "realtime_tts", bot_owner_user_id, &tts_inv)
        .await
        .map_err(|_| {
            ApiError::forbidden(
                "enterprise_voice_unauthorized",
                "Enterprise Hub denied realtime_tts voice lease",
            )
        })?;

    let stt_base = format!("{}/v1", stt_lease.gateway_url.trim_end_matches('/'));
    let tts_base = format!("{}/v1", tts_lease.gateway_url.trim_end_matches('/'));

    let stt = ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Compatible,
        base_url: stt_base,
        api_key: stt_lease
            .invocation_token
            .clone()
            .or_else(|| Some(stt_lease.execution_lease.clone())),
        resource_id: None,
        model: "hub-managed-stt".to_owned(),
        voice: None,
        language: None,
        format: None,
    };
    let tts = ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Compatible,
        base_url: tts_base,
        api_key: tts_lease
            .invocation_token
            .clone()
            .or_else(|| Some(tts_lease.execution_lease.clone())),
        resource_id: None,
        model: "hub-managed-tts".to_owned(),
        voice: Some("hub-default".to_owned()),
        language: None,
        format: Some("pcm".to_owned()),
    };

    Ok(EnterpriseVoiceLeaseBundle {
        stt,
        tts,
        lease_ids: vec![stt_lease.execution_lease, tts_lease.execution_lease],
    })
}

/// Build the strictly redacted `GET /api/v0/server-settings/voice` response for enterprise spaces.
pub async fn build_enterprise_voice_settings_view(
    hub: &HubModelClient,
    config: &ServerConfig,
) -> serde_json::Value {
    let policy = hub.get_workspace_policy(config, false).await;
    let enabled = policy.policy_confirmed
        && policy
            .enabled_capabilities
            .iter()
            .any(|c| matches!(c.as_str(), "realtime_voice" | "realtime_stt" | "voice"));

    json!({
        "enabled": enabled,
        "realtimeMode": "classic",
        "defaultProvider": "hub_managed",
        "providers": {},
        "sttModel": "",
        "ttsModel": "",
        "voice": "",
        "language": "",
        "narrationModel": "",
        "capabilities": {
            "realtimeVoice": enabled,
            "screenControl": false,
            "voiceTranscription": false,
            "managedModels": false,
            "pushToTalk": true,
            "pauseOutput": true,
            "splitSpeech": true,
            "effectiveEngine": "classic"
        },
        "interaction": {
            "endSilenceMs": 650,
            "vad": "energy",
            "allowInterrupt": true,
            "recoverNoise": true
        },
        "routing": null,
        "effectiveRoute": {
            "available": enabled,
            "localOnly": false,
            "stt": {
                "kind": "compatible",
                "model": "hub_managed",
                "available": enabled,
                "dataLocation": "cloud"
            },
            "tts": {
                "kind": "compatible",
                "model": "hub_managed",
                "available": enabled,
                "dataLocation": "cloud"
            },
            "dataLocation": "cloud"
        },
        "workspaceScope": "enterprise"
    })
}

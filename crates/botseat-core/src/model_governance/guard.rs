//! Enterprise space model governance pure guard (`403 enterprise_model_managed_by_hub`),
//! view desensitization, and strict 8-field employee read-only token usage whitelist.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::enums::SpaceType;
use crate::error::CoreError;
use crate::subagent::TaskConfiguration;

/// Exact 8 JSON keys permitted in `PersonalEnterpriseTokenUsageView`.
pub const ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS: [&str; 8] = [
    "spaceMode",
    "spaceId",
    "status",
    "totalTokens",
    "inputTokens",
    "outputTokens",
    "windowLabel",
    "updatedAt",
];

/// Strictly typed 8-field employee read-only token usage view.
/// By construction, NEVER contains providerId, modelId, account, cost, budget, quota, or peer data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalEnterpriseTokenUsageView {
    pub space_mode: String,
    pub space_id: String,
    pub status: String,
    pub total_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub window_label: String,
    pub updated_at: Option<String>,
}

/// Sanitize arbitrary upstream Hub or local JSON into the strict 8-field whitelist struct.
pub fn sanitize_personal_enterprise_token_usage_view(
    raw: &Value,
    space_id: &str,
    default_window_label: &str,
) -> PersonalEnterpriseTokenUsageView {
    let raw_status = raw
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let status = match raw_status {
        "empty" | "ready" | "partial" | "unknown" => raw_status.to_owned(),
        _ => "unknown".to_owned(),
    };

    // Never forge 0 when status is unknown
    let (total_tokens, input_tokens, output_tokens) = if status == "unknown" {
        (None, None, None)
    } else {
        (
            raw.get("totalTokens").and_then(Value::as_i64),
            raw.get("inputTokens").and_then(Value::as_i64),
            raw.get("outputTokens").and_then(Value::as_i64),
        )
    };

    let window_label = raw
        .get("windowLabel")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_window_label)
        .to_owned();

    let updated_at = raw
        .get("updatedAt")
        .and_then(Value::as_str)
        .map(str::to_owned);

    PersonalEnterpriseTokenUsageView {
        space_mode: "enterprise".to_owned(),
        space_id: space_id.to_owned(),
        status,
        total_tokens,
        input_tokens,
        output_tokens,
        window_label,
        updated_at,
    }
}

/// Workspace model policy returned by `GET /api/v0/workspace/model-policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceModelPolicyView {
    pub space_mode: String,
    pub model_source_mode: String,
    pub allow_model_configuration: bool,
    pub hide_model_settings: bool,
    pub policy_confirmed: bool,
    pub enabled_capabilities: Vec<String>,
}

/// Desensitized `GET /api/v0/server-settings` view for enterprise spaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseServerSettingsView {
    pub inference: Value,
    pub providers: Vec<Value>,
    pub models: Vec<Value>,
    pub model_provider_id: String,
}

/// Desensitized `GET /api/v0/server-settings/image-generation` view for enterprise spaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseImageGenerationView {
    pub enterprise_managed: bool,
    pub image_generate_enabled: bool,
    pub image_edit_enabled: bool,
    pub model: Option<Value>,
    pub edit_model: Option<Value>,
    pub effective_edit_model: Option<Value>,
    pub providers: Vec<Value>,
}

/// Desensitized `GET /api/v0/server-settings/transcription` view for enterprise spaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseTranscriptionView {
    pub enterprise_managed: bool,
    pub enabled: bool,
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub language: Option<String>,
    pub has_api_key: bool,
    pub api_key_suffix: Option<String>,
}

/// Pure guard enforcing Spec 008 enterprise model isolation across Server and Worker/Computer layers.
pub struct WorkspaceModelGuard;

impl WorkspaceModelGuard {
    /// Reject any model/provider/web-provider/image-gen/transcription write, test, auth session,
    /// or personal token usage details endpoint when in enterprise mode.
    pub fn require_personal_surface(space_type: SpaceType, surface: &str) -> Result<(), CoreError> {
        if space_type == SpaceType::Enterprise {
            return Err(CoreError::forbidden(
                "enterprise_model_managed_by_hub",
                "Models, providers, and credentials are centrally managed by your enterprise Hub.",
            )
            .with_details(json!({
                "spaceMode": "enterprise",
                "surface": surface,
            })));
        }
        Ok(())
    }

    /// Reject `executorProfiles` / `defaultExecutorProfile` writes in enterprise mode while still
    /// permitting non-model task settings (`graphicalAvailable`, `disabledToolIdentifiers`),
    /// matching `OutcomeGo`'s `assertTaskSettingsWritable` semantics 1:1 (`Spec 005.3`).
    pub fn assert_task_settings_writable(
        space_type: SpaceType,
        input: &Value,
    ) -> Result<(), CoreError> {
        if space_type != SpaceType::Enterprise {
            return Ok(());
        }
        let Some(obj) = input.as_object() else {
            return Err(CoreError::forbidden(
                "enterprise_model_managed_by_hub",
                "Task executor profiles are managed by your enterprise Hub.",
            )
            .with_details(json!({
                "spaceMode": "enterprise",
                "surface": "task_settings",
            })));
        };
        let has_executor_profiles = obj
            .get("executorProfiles")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        let has_default_profile = obj.contains_key("defaultExecutorProfile");
        let has_non_model_field =
            obj.contains_key("graphicalAvailable") || obj.contains_key("disabledToolIdentifiers");
        if has_executor_profiles
            || has_default_profile
            || (!has_non_model_field && obj.contains_key("executorProfiles"))
        {
            return Err(CoreError::forbidden(
                "enterprise_model_managed_by_hub",
                "Task executor profiles are managed by your enterprise Hub.",
            )
            .with_details(json!({
                "spaceMode": "enterprise",
                "surface": "task_settings",
            })));
        }
        Ok(())
    }

    /// Strip `executorProfiles` and `defaultExecutorProfile` from `TaskConfiguration` in
    /// enterprise mode while preserving `graphicalAvailable` and `disabledToolIdentifiers`.
    pub fn sanitize_task_configuration_view(
        space_type: SpaceType,
        config: &TaskConfiguration,
    ) -> TaskConfiguration {
        if space_type != SpaceType::Enterprise {
            return config.clone();
        }
        TaskConfiguration {
            executor_profiles: Vec::new(),
            default_executor_profile: None,
            graphical_available: config.graphical_available,
            disabled_tool_identifiers: config.disabled_tool_identifiers.clone(),
        }
    }

    pub fn enterprise_server_settings_view() -> EnterpriseServerSettingsView {
        EnterpriseServerSettingsView {
            inference: json!({
                "providerId": "hub-managed",
                "modelId": "",
                "reasoning": "medium",
            }),
            providers: Vec::new(),
            models: Vec::new(),
            model_provider_id: String::new(),
        }
    }

    pub fn enterprise_image_generation_view(
        image_generate_enabled: bool,
        image_edit_enabled: bool,
    ) -> EnterpriseImageGenerationView {
        EnterpriseImageGenerationView {
            enterprise_managed: true,
            image_generate_enabled,
            image_edit_enabled,
            model: None,
            edit_model: None,
            effective_edit_model: None,
            providers: Vec::new(),
        }
    }

    pub fn enterprise_transcription_view(enabled: bool) -> EnterpriseTranscriptionView {
        EnterpriseTranscriptionView {
            enterprise_managed: true,
            enabled,
            provider: None,
            base_url: None,
            model: None,
            language: None,
            has_api_key: false,
            api_key_suffix: None,
        }
    }

    pub fn personal_policy_view() -> WorkspaceModelPolicyView {
        WorkspaceModelPolicyView {
            space_mode: "personal".to_owned(),
            model_source_mode: "local_managed".to_owned(),
            allow_model_configuration: true,
            hide_model_settings: false,
            policy_confirmed: true,
            enabled_capabilities: crate::inference::ModelCapabilitySlot::ALL
                .iter()
                .map(|c| c.as_str().to_owned())
                .collect(),
        }
    }

    pub fn enterprise_fail_closed_policy_view() -> WorkspaceModelPolicyView {
        WorkspaceModelPolicyView {
            space_mode: "enterprise".to_owned(),
            model_source_mode: "hub_managed".to_owned(),
            allow_model_configuration: false,
            hide_model_settings: true,
            policy_confirmed: false,
            enabled_capabilities: Vec::new(),
        }
    }

    pub fn enterprise_unknown_token_usage(
        space_id: &str,
        window_label: &str,
    ) -> PersonalEnterpriseTokenUsageView {
        PersonalEnterpriseTokenUsageView {
            space_mode: "enterprise".to_owned(),
            space_id: space_id.to_owned(),
            status: "unknown".to_owned(),
            total_tokens: None,
            input_tokens: None,
            output_tokens: None,
            window_label: window_label.to_owned(),
            updated_at: None,
        }
    }

    /// Strip all custom model / provider / inference override keys from a Bot, Routine,
    /// OutcomeThread, or sidebar JSON payload when running in enterprise space (`Spec 008` Req 8.2).
    pub fn sanitize_bot_view_for_space(view: &mut Value, is_enterprise: bool) {
        if !is_enterprise {
            return;
        }
        if let Some(obj) = view.as_object_mut() {
            for key in [
                "inferenceConfig",
                "inference_config",
                "inference",
                "modelOverride",
                "model_override",
                "customModel",
                "custom_model",
                "providerId",
                "provider_id",
                "modelId",
                "model_id",
                "providers",
                "models",
            ] {
                obj.remove(key);
            }
            if let Some(prefs) = obj.get_mut("preferences") {
                Self::sanitize_bot_view_for_space(prefs, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn enterprise_bot_view_desensitization_strips_all_model_fields() {
        let mut bot = json!({
            "id": "bot-1",
            "name": "EntBot",
            "inferenceConfig": { "providerId": "openai", "modelId": "gpt-5" },
            "providerId": "openai",
            "modelId": "gpt-5",
            "preferences": {
                "theme": "dark",
                "customModel": "claude-sonnet-4-5"
            }
        });
        WorkspaceModelGuard::sanitize_bot_view_for_space(&mut bot, true);
        assert!(bot.get("inferenceConfig").is_none());
        assert!(bot.get("providerId").is_none());
        assert!(bot.get("modelId").is_none());
        assert!(bot["preferences"].get("customModel").is_none());
        assert_eq!(bot["preferences"]["theme"], "dark");
        assert_eq!(bot["name"], "EntBot");
    }

    #[test]
    fn enterprise_token_usage_whitelist_strips_all_sensitive_fields() {
        let noisy_hub_payload = json!({
            "spaceMode": "enterprise",
            "spaceId": "ent-1",
            "status": "ready",
            "totalTokens": 12345,
            "inputTokens": 10000,
            "outputTokens": 2345,
            "windowLabel": "30d",
            "updatedAt": "2026-12-22T00:00:00Z",
            "providerId": "openai",
            "modelId": "gpt-5",
            "account": "corp-key-1",
            "cost": 12.34,
            "costMicros": 12340000,
            "budget": 1000,
            "quota": 500000,
            "peerUserId": "other-emp"
        });

        let view =
            sanitize_personal_enterprise_token_usage_view(&noisy_hub_payload, "ent-1", "30d");
        let serialized = serde_json::to_value(&view).unwrap();
        let obj = serialized.as_object().unwrap();
        let keys: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
        let allowed: BTreeSet<&str> = ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS.into_iter().collect();
        assert_eq!(keys, allowed);
        assert_eq!(obj["totalTokens"], 12345);

        // Unknown status never forges 0
        let unknown = sanitize_personal_enterprise_token_usage_view(
            &json!({ "status": "unknown", "totalTokens": 0, "inputTokens": 0 }),
            "ent-1",
            "30d",
        );
        assert_eq!(unknown.status, "unknown");
        assert_eq!(unknown.total_tokens, None);
        assert_eq!(unknown.input_tokens, None);
        assert_eq!(unknown.output_tokens, None);
    }

    #[test]
    fn enterprise_guard_blocks_all_model_surfaces() {
        assert!(
            WorkspaceModelGuard::require_personal_surface(SpaceType::Personal, "inference").is_ok()
        );
        let err = WorkspaceModelGuard::require_personal_surface(SpaceType::Enterprise, "inference")
            .unwrap_err();
        assert_eq!(err.http_status(), 403);
        assert_eq!(err.code(), "enterprise_model_managed_by_hub");
    }

    #[test]
    fn enterprise_task_settings_guard_blocks_profiles_and_permits_non_model_fields() {
        let profile_write = json!({
            "executorProfiles": [
                {
                    "name": "quick",
                    "description": "Fast",
                    "providerId": "openai",
                    "modelId": "gpt-5-mini",
                    "reasoning": "low"
                }
            ]
        });
        assert!(
            WorkspaceModelGuard::assert_task_settings_writable(SpaceType::Personal, &profile_write)
                .is_ok()
        );
        let err = WorkspaceModelGuard::assert_task_settings_writable(
            SpaceType::Enterprise,
            &profile_write,
        )
        .unwrap_err();
        assert_eq!(err.http_status(), 403);
        assert_eq!(err.code(), "enterprise_model_managed_by_hub");

        // Writing empty executorProfiles alone or explicit defaultExecutorProfile: null is blocked in enterprise
        assert!(
            WorkspaceModelGuard::assert_task_settings_writable(
                SpaceType::Enterprise,
                &json!({ "executorProfiles": [] })
            )
            .is_err()
        );
        assert!(
            WorkspaceModelGuard::assert_task_settings_writable(
                SpaceType::Enterprise,
                &json!({
                    "executorProfiles": [],
                    "defaultExecutorProfile": null,
                    "graphicalAvailable": false
                })
            )
            .is_err()
        );

        // Non-model settings with empty executorProfiles are permitted in enterprise
        assert!(
            WorkspaceModelGuard::assert_task_settings_writable(
                SpaceType::Enterprise,
                &json!({
                    "executorProfiles": [],
                    "graphicalAvailable": false,
                    "disabledToolIdentifiers": ["SHELL"]
                })
            )
            .is_ok()
        );

        let full = crate::subagent::parse_task_configuration(&json!({
            "executorProfiles": [
                {
                    "name": "quick",
                    "description": "Fast",
                    "providerId": "openai",
                    "modelId": "gpt-5-mini",
                    "reasoning": "low"
                }
            ],
            "defaultExecutorProfile": "quick",
            "graphicalAvailable": false,
            "disabledToolIdentifiers": ["SHELL"]
        }))
        .unwrap();
        let sanitized =
            WorkspaceModelGuard::sanitize_task_configuration_view(SpaceType::Enterprise, &full);
        assert!(sanitized.executor_profiles.is_empty());
        assert_eq!(sanitized.default_executor_profile, None);
        assert_eq!(sanitized.graphical_available, Some(false));
        assert_eq!(
            sanitized.disabled_tool_identifiers,
            Some(vec!["SHELL".to_owned()])
        );
    }
}

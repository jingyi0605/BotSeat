//! Extractors for OutcomeGo file-backed personal configuration that did not live in PG17:
//! - `/home/box/.pi/agent/{auth.json, models.json, account-credentials.json}` -> `inference_providers`
//!   and `system_settings(namespace = 'inference')`
//! - `<agent-data>/transcription.json` -> `system_settings(namespace = 'transcription')`

use std::collections::BTreeMap;
use std::path::Path;

use botseat_core::inference::{InferenceApiFormat, find_builtin_provider};
use chrono::Utc;
use serde_json::{Map, Value, json};

use crate::archive::encode_pg_bytea_hex;
use crate::archive::legacy_crypto::{decrypt_legacy_transcription_secret, encrypt_jsonb_secret};
use crate::crypto::encrypt_secret;
use crate::error::DbError;

const KEYLESS_SENTINEL: &str = "botseat-no-auth";

struct BuiltinProviderMeta {
    display_name: &'static str,
    api_format: &'static str,
    base_url: &'static str,
}

fn builtin_provider_meta(id: &str) -> Option<BuiltinProviderMeta> {
    if let Some(spec) = find_builtin_provider(id) {
        return Some(BuiltinProviderMeta {
            display_name: spec.display_name,
            api_format: spec.default_api.as_str(),
            base_url: spec.base_url,
        });
    }
    match id {
        "google" | "gemini" => Some(BuiltinProviderMeta {
            display_name: "Google Gemini",
            api_format: "google-generative-ai",
            base_url: "https://generativelanguage.googleapis.com/v1beta",
        }),
        "deepseek" => Some(BuiltinProviderMeta {
            display_name: "DeepSeek",
            api_format: "openai-completions",
            base_url: "https://api.deepseek.com/v1",
        }),
        "groq" => Some(BuiltinProviderMeta {
            display_name: "Groq",
            api_format: "openai-completions",
            base_url: "https://api.groq.com/openai/v1",
        }),
        "mistral" => Some(BuiltinProviderMeta {
            display_name: "Mistral",
            api_format: "openai-completions",
            base_url: "https://api.mistral.ai/v1",
        }),
        "xai" => Some(BuiltinProviderMeta {
            display_name: "xAI",
            api_format: "openai-completions",
            base_url: "https://api.x.ai/v1",
        }),
        "qwen" | "dashscope" => Some(BuiltinProviderMeta {
            display_name: "Qwen",
            api_format: "openai-completions",
            base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        }),
        "kimi" | "moonshot" => Some(BuiltinProviderMeta {
            display_name: "Kimi",
            api_format: "openai-completions",
            base_url: "https://api.moonshot.cn/v1",
        }),
        "minimax" => Some(BuiltinProviderMeta {
            display_name: "MiniMax",
            api_format: "openai-completions",
            base_url: "https://api.minimax.chat/v1",
        }),
        "siliconcloud" | "siliconflow" => Some(BuiltinProviderMeta {
            display_name: "SiliconFlow",
            api_format: "openai-completions",
            base_url: "https://api.siliconflow.cn/v1",
        }),
        "ollama" => Some(BuiltinProviderMeta {
            display_name: "Ollama",
            api_format: "openai-completions",
            base_url: "http://127.0.0.1:11434/v1",
        }),
        "lmstudio" => Some(BuiltinProviderMeta {
            display_name: "LM Studio",
            api_format: "openai-completions",
            base_url: "http://127.0.0.1:1234/v1",
        }),
        _ => None,
    }
}

fn first_model_string_field<'a>(models_arr: &'a Value, key: &str) -> Option<&'a str> {
    models_arr.as_array()?.iter().find_map(|m| {
        m.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

fn read_optional_json(path: &Path) -> Result<Option<Value>, DbError> {
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(path)?;
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(None);
    }
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|e| {
        DbError::archive(
            "invalid_legacy_config_json",
            format!("Failed to parse {}: {e}", path.display()),
        )
    })?;
    Ok(Some(parsed))
}

fn normalize_auth_entry(entry: &Value) -> Option<(String, Map<String, Value>)> {
    match entry {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let mut m = Map::new();
            m.insert("apiKey".to_owned(), Value::String(trimmed.to_owned()));
            Some(("api_key".to_owned(), m))
        }
        Value::Object(obj) => {
            let mut m = Map::new();
            let kind = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if kind == "oauth" || obj.get("access").is_some() || obj.get("refresh").is_some() {
                for k in [
                    "access",
                    "refresh",
                    "expires",
                    "expiresAt",
                    "accountId",
                    "chatgptAccountId",
                    "email",
                    "dpopKey",
                    "dpopNonce",
                    "tokenType",
                ] {
                    if let Some(v) = obj.get(k)
                        && !v.is_null()
                    {
                        m.insert(k.to_owned(), v.clone());
                    }
                }
                if m.is_empty() {
                    return None;
                }
                Some(("oauth".to_owned(), m))
            } else {
                let key = obj
                    .get("key")
                    .or_else(|| obj.get("apiKey"))
                    .or_else(|| obj.get("token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                m.insert("apiKey".to_owned(), Value::String(key.to_owned()));
                Some(("api_key".to_owned(), m))
            }
        }
        _ => None,
    }
}

/// Extract OutcomeGo's `/home/box/.pi/agent/{auth.json, models.json, account-credentials.json}`
/// into BotSeat `inference_providers` rows (encrypted with `auth_secret`) and an optional
/// `system_settings(namespace = 'inference')` selection object.
pub fn extract_legacy_inference_providers(
    pi_agent_dir: &Path,
    auth_secret: &[u8],
) -> Result<(Vec<Value>, Option<Value>), DbError> {
    if !pi_agent_dir.is_dir() {
        return Ok((Vec::new(), None));
    }

    let auth_json = read_optional_json(&pi_agent_dir.join("auth.json"))?;
    let models_json = read_optional_json(&pi_agent_dir.join("models.json"))?;
    let account_creds_json = read_optional_json(&pi_agent_dir.join("account-credentials.json"))?;
    let settings_json = read_optional_json(&pi_agent_dir.join("settings.json"))?;

    let mut provider_ids: BTreeMap<String, ()> = BTreeMap::new();
    let models_providers = models_json
        .as_ref()
        .and_then(|v| v.get("providers").and_then(Value::as_object));
    if let Some(mp) = models_providers {
        for id in mp.keys() {
            if !id.trim().is_empty() {
                provider_ids.insert(id.clone(), ());
            }
        }
    }
    let auth_map = auth_json.as_ref().and_then(Value::as_object);
    if let Some(am) = auth_map {
        for id in am.keys() {
            if !id.trim().is_empty() {
                provider_ids.insert(id.clone(), ());
            }
        }
    }

    // Collect multi-account pool slots grouped by provider id if `account-credentials.json` exists.
    let mut slots_by_provider: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if let Some(ac) = account_creds_json.as_ref() {
        if let Some(slots) = ac.get("slots").and_then(Value::as_array) {
            for slot in slots {
                if let Some(pid) = slot
                    .get("provider")
                    .or_else(|| slot.get("providerId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    provider_ids.insert(pid.to_owned(), ());
                    slots_by_provider
                        .entry(pid.to_owned())
                        .or_default()
                        .push(slot.clone());
                }
            }
        } else if let Some(obj) = ac.as_object() {
            for (pid, v) in obj {
                if let Some(arr) = v.as_array()
                    && !arr.is_empty()
                {
                    provider_ids.insert(pid.clone(), ());
                    slots_by_provider.insert(pid.clone(), arr.clone());
                }
            }
        }
    }

    let now_val = json!(Utc::now());
    let mut rows = Vec::new();
    let mut first_provider_model: Option<(String, String)> = None;

    for id in provider_ids.keys() {
        let model_cfg = models_providers
            .and_then(|mp| mp.get(id))
            .and_then(Value::as_object);
        let auth_entry = auth_map.and_then(|am| am.get(id));
        let builtin = builtin_provider_meta(id);

        let models_arr = model_cfg
            .and_then(|m| m.get("models"))
            .filter(|v| v.is_array())
            .cloned()
            .unwrap_or_else(|| json!([]));
        let model_level_api = first_model_string_field(&models_arr, "api")
            .filter(|s| InferenceApiFormat::parse(s).is_ok());
        let model_level_base_url = first_model_string_field(&models_arr, "baseUrl");

        let is_custom = builtin.is_none();
        let display_name = model_cfg
            .and_then(|m| m.get("name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| builtin.as_ref().map(|b| b.display_name))
            .unwrap_or(id.as_str())
            .to_owned();
        let api_format = model_cfg
            .and_then(|m| m.get("api").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(model_level_api)
            .or_else(|| builtin.as_ref().map(|b| b.api_format))
            .unwrap_or("openai-completions")
            .to_owned();
        let base_url = model_cfg
            .and_then(|m| m.get("baseUrl").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(model_level_base_url)
            .or_else(|| builtin.as_ref().map(|b| b.base_url))
            .unwrap_or("")
            .to_owned();

        if first_provider_model.is_none()
            && let Some(first_mid) = models_arr
                .as_array()
                .and_then(|a| a.first())
                .and_then(|m| m.get("id").and_then(Value::as_str))
                .filter(|s| !s.trim().is_empty())
        {
            first_provider_model = Some((id.clone(), first_mid.to_owned()));
        }

        let mut creds_bundle = Map::new();
        let mut auth_kind = "none".to_owned();

        if let Some((ak, map)) = auth_entry.and_then(normalize_auth_entry) {
            auth_kind = ak;
            creds_bundle.extend(map);
        } else if let Some(inline_key) = model_cfg
            .and_then(|m| m.get("apiKey").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if inline_key == KEYLESS_SENTINEL {
                auth_kind = "none".to_owned();
            } else if let Some(ref_key) = inline_key.strip_prefix("auth:") {
                if let Some((ak, map)) = auth_map
                    .and_then(|am| am.get(ref_key))
                    .and_then(normalize_auth_entry)
                {
                    auth_kind = ak;
                    creds_bundle.extend(map);
                }
            } else {
                auth_kind = "api_key".to_owned();
                creds_bundle.insert("apiKey".to_owned(), Value::String(inline_key.to_owned()));
            }
        }

        if let Some(slots) = slots_by_provider.remove(id) {
            if auth_kind == "none" {
                auth_kind = "api_key".to_owned();
            }
            creds_bundle.insert("accountSlots".to_owned(), Value::Array(slots));
        }

        let credentials_enc = if creds_bundle.is_empty() {
            Value::Null
        } else {
            let plain = serde_json::to_vec(&Value::Object(creds_bundle))?;
            let enc = encrypt_secret(auth_secret, &plain)?;
            Value::String(encode_pg_bytea_hex(&enc))
        };

        rows.push(json!({
            "id": id,
            "display_name": display_name,
            "api_format": api_format,
            "base_url": base_url,
            "auth_kind": auth_kind,
            "credentials_enc": credentials_enc,
            "models_json": models_arr,
            "is_custom": is_custom,
            "enabled": true,
            "created_at": now_val,
            "updated_at": now_val,
        }));
    }

    // Extract default inference selection if recorded in `settings.json` or `models.json`.
    let default_selection = settings_json
        .as_ref()
        .or(models_json.as_ref())
        .and_then(|src| {
            let provider_id = src
                .get("defaultProvider")
                .or_else(|| src.get("providerId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let model_id = src
                .get("defaultModel")
                .or_else(|| src.get("modelId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let reasoning = src
                .get("defaultThinkingLevel")
                .or_else(|| src.get("reasoning"))
                .and_then(Value::as_str)
                .unwrap_or("medium");
            Some(json!({
                "providerId": provider_id,
                "modelId": model_id,
                "reasoning": reasoning,
            }))
        })
        .or_else(|| {
            first_provider_model.map(|(pid, mid)| {
                json!({
                    "providerId": pid,
                    "modelId": mid,
                    "reasoning": "medium",
                })
            })
        });

    Ok((rows, default_selection))
}

/// Extract OutcomeGo `<agent_data_root>/transcription.json`, decrypt its legacy API key under
/// `auth_secret`, and re-encrypt it into BotSeat's `StoredTranscriptionSettings` JSONB shape.
pub fn extract_legacy_transcription_setting(
    agent_data_root: &Path,
    auth_secret: &[u8],
) -> Result<Option<Value>, DbError> {
    export_transcription_setting(agent_data_root, auth_secret, auth_secret)
}

pub(super) fn export_transcription_setting(
    agent_data_root: &Path,
    auth_secret: &[u8],
    archive_key: &[u8],
) -> Result<Option<Value>, DbError> {
    let path = agent_data_root.join("transcription.json");
    let Some(raw) = read_optional_json(&path)? else {
        return Ok(None);
    };
    let Some(obj) = raw.as_object() else {
        return Ok(None);
    };

    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let provider = obj
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("openai")
        .to_owned();
    let base_url = obj
        .get("baseUrl")
        .or_else(|| obj.get("base_url"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let language = obj
        .get("language")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    let encrypted_api_key = if let Some(legacy_enc) = obj
        .get("encryptedApiKey")
        .or_else(|| obj.get("encrypted_api_key"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        match decrypt_legacy_transcription_secret(auth_secret, legacy_enc) {
            Ok(plain) if !plain.is_empty() => Some(encrypt_jsonb_secret(archive_key, &plain)?),
            _ => None,
        }
    } else {
        None
    };

    Ok(Some(json!({
        "enabled": enabled,
        "provider": provider,
        "baseUrl": base_url,
        "model": model,
        "language": language,
        "encryptedApiKey": encrypted_api_key,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::decode_pg_bytea_hex;
    use crate::archive::legacy_crypto::{decrypt_jsonb_secret, encrypt_node_gcm_for_test};
    use crate::crypto::decrypt_secret;

    #[test]
    fn extracts_builtin_custom_and_oauth_providers_from_pi_agent_dir() {
        let dir = tempfile::tempdir().unwrap();
        let secret = b"legacy-auth-secret-0123456789abcdef";

        std::fs::write(
            dir.path().join("auth.json"),
            serde_json::to_vec_pretty(&json!({
                "openai": { "type": "api_key", "key": "sk-openai-live" },
                "anthropic": { "type": "oauth", "access": "oa-acc", "refresh": "oa-ref", "expires": 1999999999 },
                "my-proxy": "sk-proxy-77"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            serde_json::to_vec_pretty(&json!({
                "providers": {
                    "my-proxy": {
                        "name": "My Proxy",
                        "baseUrl": "https://proxy.example.com/v1",
                        "api": "openai-completions",
                        "models": [{ "id": "gpt-4.1", "name": "GPT 4.1", "reasoning": true }]
                    },
                    "local-ollama": {
                        "name": "Local Ollama",
                        "baseUrl": "http://127.0.0.1:11434/v1",
                        "api": "openai-completions",
                        "apiKey": "botseat-no-auth",
                        "models": [{ "id": "qwen2.5:14b", "name": "Qwen 2.5" }]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_vec_pretty(&json!({
                "defaultProvider": "openai",
                "defaultModel": "gpt-5",
                "defaultThinkingLevel": "high"
            }))
            .unwrap(),
        )
        .unwrap();

        let (rows, selection) = extract_legacy_inference_providers(dir.path(), secret).unwrap();
        assert_eq!(rows.len(), 4);

        let openai = rows.iter().find(|r| r["id"] == "openai").unwrap();
        assert_eq!(openai["auth_kind"], "api_key");
        assert_eq!(openai["is_custom"], false);
        let openai_plain: Value = serde_json::from_slice(
            &decrypt_secret(
                secret,
                &decode_pg_bytea_hex(openai["credentials_enc"].as_str().unwrap()).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(openai_plain["apiKey"], "sk-openai-live");

        let anth = rows.iter().find(|r| r["id"] == "anthropic").unwrap();
        assert_eq!(anth["auth_kind"], "oauth");
        let anth_plain: Value = serde_json::from_slice(
            &decrypt_secret(
                secret,
                &decode_pg_bytea_hex(anth["credentials_enc"].as_str().unwrap()).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(anth_plain["access"], "oa-acc");
        assert_eq!(anth_plain["refresh"], "oa-ref");

        let proxy = rows.iter().find(|r| r["id"] == "my-proxy").unwrap();
        assert_eq!(proxy["display_name"], "My Proxy");
        assert_eq!(proxy["is_custom"], true);
        assert_eq!(proxy["base_url"], "https://proxy.example.com/v1");

        let ollama = rows.iter().find(|r| r["id"] == "local-ollama").unwrap();
        assert_eq!(ollama["auth_kind"], "none");
        assert!(ollama["credentials_enc"].is_null());

        let sel = selection.unwrap();
        assert_eq!(sel["providerId"], "openai");
        assert_eq!(sel["modelId"], "gpt-5");
        assert_eq!(sel["reasoning"], "high");
    }

    #[test]
    fn extracts_and_reencrypts_legacy_transcription_json() {
        let dir = tempfile::tempdir().unwrap();
        let secret = b"legacy-auth-secret-0123456789abcdef";
        let legacy_enc = encrypt_node_gcm_for_test(
            "openteam-transcription-v1:",
            secret,
            "sk-deepgram-999",
            None,
        );
        std::fs::write(
            dir.path().join("transcription.json"),
            serde_json::to_vec_pretty(&json!({
                "version": 1,
                "enabled": true,
                "provider": "deepgram",
                "baseUrl": "https://api.deepgram.com/v1",
                "model": "nova-3",
                "language": "zh",
                "encryptedApiKey": legacy_enc
            }))
            .unwrap(),
        )
        .unwrap();

        let setting = extract_legacy_transcription_setting(dir.path(), secret)
            .unwrap()
            .unwrap();
        assert_eq!(setting["enabled"], true);
        assert_eq!(setting["provider"], "deepgram");
        assert_eq!(setting["model"], "nova-3");
        let reenc = setting["encryptedApiKey"].as_str().unwrap();
        assert_eq!(
            decrypt_jsonb_secret(secret, reenc).unwrap(),
            "sk-deepgram-999"
        );
    }

    #[test]
    fn extracts_subscription_builtins_and_model_level_api_and_base_url_fallbacks() {
        let dir = tempfile::tempdir().unwrap();
        let secret = b"legacy-auth-secret-0123456789abcdef";

        std::fs::write(
            dir.path().join("auth.json"),
            serde_json::to_vec_pretty(&json!({
                "google-ai-ultra": {
                    "type": "oauth",
                    "access": "ya29.ultra-access",
                    "refresh": "1//ultra-refresh",
                    "expires": 1798500000000_i64,
                    "dpopKey": { "kty": "EC", "crv": "P-256", "x": "x", "y": "y", "d": "d" }
                },
                "claude-code": {
                    "type": "oauth",
                    "access": "cc-access",
                    "refresh": "cc-refresh"
                },
                "openai-codex": {
                    "type": "oauth",
                    "access": "codex-access",
                    "refresh": "codex-refresh"
                },
                "custom-model-only": "sk-custom"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            serde_json::to_vec_pretty(&json!({
                "providers": {
                    "google-ai-ultra": {
                        "models": [{
                            "id": "gemini-4-hydrogen",
                            "name": "Gemini 4 Hydrogen",
                            "api": "google-interactions",
                            "baseUrl": "https://generativelanguage.googleapis.com/v1beta"
                        }]
                    },
                    "custom-model-only": {
                        "models": [{
                            "id": "claude-custom",
                            "api": "anthropic-messages",
                            "baseUrl": "https://proxy.internal/anthropic"
                        }]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let (rows, _) = extract_legacy_inference_providers(dir.path(), secret).unwrap();

        let ultra = rows.iter().find(|r| r["id"] == "google-ai-ultra").unwrap();
        assert_eq!(ultra["display_name"], "Google AI Ultra");
        assert_eq!(ultra["api_format"], "google-interactions");
        assert_eq!(
            ultra["base_url"],
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(ultra["is_custom"], false);
        assert_eq!(ultra["auth_kind"], "oauth");

        let claude = rows.iter().find(|r| r["id"] == "claude-code").unwrap();
        assert_eq!(claude["display_name"], "Claude Code");
        assert_eq!(claude["api_format"], "anthropic-messages");
        assert_eq!(claude["base_url"], "https://api.anthropic.com");
        assert_eq!(claude["is_custom"], false);

        let codex = rows.iter().find(|r| r["id"] == "openai-codex").unwrap();
        assert_eq!(codex["display_name"], "Codex");
        assert_eq!(codex["api_format"], "openai-codex-responses");
        assert_eq!(codex["base_url"], "https://chatgpt.com/backend-api/codex");
        assert_eq!(codex["is_custom"], false);

        let custom = rows
            .iter()
            .find(|r| r["id"] == "custom-model-only")
            .unwrap();
        assert_eq!(custom["is_custom"], true);
        assert_eq!(custom["api_format"], "anthropic-messages");
        assert_eq!(custom["base_url"], "https://proxy.internal/anthropic");
    }
}

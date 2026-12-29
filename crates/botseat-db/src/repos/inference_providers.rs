//! Repository for `inference_providers` with AES-256-GCM credentials and active-provider delete guard.

use botseat_core::enums::SettingsNamespace;
use botseat_core::inference::{InferenceApiFormat, find_builtin_provider, provider_template_id};
use botseat_core::models::InferenceProvider;
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::crypto::{decrypt_secret, encrypt_secret};
use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct InferenceProviderRepo {
    pool: PgPool,
}

impl InferenceProviderRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list(&self) -> Result<Vec<InferenceProvider>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, display_name, api_format, base_url, auth_kind,
                   credentials_enc, models_json, is_custom, enabled, created_at, updated_at
            FROM inference_providers
            ORDER BY is_custom ASC, id ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        rows.iter().map(row_to_provider).collect()
    }

    pub async fn get(&self, id: &str) -> Result<Option<InferenceProvider>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, display_name, api_format, base_url, auth_kind,
                   credentials_enc, models_json, is_custom, enabled, created_at, updated_at
            FROM inference_providers
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;

        row.as_ref().map(row_to_provider).transpose()
    }

    pub async fn upsert(&self, provider: &InferenceProvider) -> Result<InferenceProvider, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO inference_providers (
                id, display_name, api_format, base_url, auth_kind,
                credentials_enc, models_json, is_custom, enabled, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            ON CONFLICT (id) DO UPDATE SET
                display_name = EXCLUDED.display_name,
                api_format = EXCLUDED.api_format,
                base_url = EXCLUDED.base_url,
                auth_kind = EXCLUDED.auth_kind,
                credentials_enc = EXCLUDED.credentials_enc,
                models_json = EXCLUDED.models_json,
                is_custom = EXCLUDED.is_custom,
                enabled = EXCLUDED.enabled,
                updated_at = now()
            RETURNING id, display_name, api_format, base_url, auth_kind,
                      credentials_enc, models_json, is_custom, enabled, created_at, updated_at
            "#,
        )
        .bind(&provider.id)
        .bind(&provider.display_name)
        .bind(&provider.api_format)
        .bind(&provider.base_url)
        .bind(&provider.auth_kind)
        .bind(&provider.credentials_enc)
        .bind(&provider.models_json)
        .bind(provider.is_custom)
        .bind(provider.enabled)
        .bind(provider.created_at)
        .bind(provider.updated_at)
        .fetch_one(&self.pool)
        .await?;

        row_to_provider(&row)
    }

    pub async fn save_credentials_json(
        &self,
        provider_id: &str,
        auth_secret: &[u8],
        creds: &Value,
    ) -> Result<InferenceProvider, DbError> {
        let plaintext = serde_json::to_vec(creds)?;
        let enc = encrypt_secret(auth_secret, &plaintext)?;

        let row = sqlx::query(
            r#"
            UPDATE inference_providers
            SET credentials_enc = $2, enabled = true, updated_at = now()
            WHERE id = $1
            RETURNING id, display_name, api_format, base_url, auth_kind,
                      credentials_enc, models_json, is_custom, enabled, created_at, updated_at
            "#,
        )
        .bind(provider_id)
        .bind(enc)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| {
            DbError::Core(botseat_core::CoreError::not_found(
                "provider_not_found",
                format!("Inference provider '{provider_id}' not found"),
            ))
        })?;

        row_to_provider(&row)
    }

    pub fn decrypt_credentials_json(
        auth_secret: &[u8],
        provider: &InferenceProvider,
    ) -> Result<Option<Value>, DbError> {
        let Some(blob) = provider.credentials_enc.as_deref() else {
            return Ok(None);
        };
        let plain = decrypt_secret(auth_secret, blob)?;
        let val = serde_json::from_slice(&plain)?;
        Ok(Some(val))
    }

    /// Persist `accountSlots` (personal-space multi-account pool with health & cooldown metadata)
    /// inside the existing AES-256-GCM encrypted `inference_providers.credentials_enc` JSON bundle
    /// (zero schema changes), preserving all other top-level credential fields (`apiKey`, `access`,
    /// `refresh`, `dpopKey`, etc.).
    pub async fn save_account_slots_json(
        &self,
        provider_id: &str,
        auth_secret: &[u8],
        slots_json: Value,
    ) -> Result<InferenceProvider, DbError> {
        let existing = self.get(provider_id).await?.ok_or_else(|| {
            DbError::Core(botseat_core::CoreError::not_found(
                "provider_not_found",
                format!("Inference provider '{provider_id}' not found"),
            ))
        })?;
        let mut bundle = Self::decrypt_credentials_json(auth_secret, &existing)?
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        bundle.insert("accountSlots".to_owned(), slots_json);
        self.save_credentials_json(provider_id, auth_secret, &Value::Object(bundle))
            .await
    }

    /// Extract persisted `accountSlots` array from an encrypted `inference_providers` row.
    pub fn decrypt_account_slots_json(
        auth_secret: &[u8],
        provider: &InferenceProvider,
    ) -> Result<Option<Value>, DbError> {
        let Some(val) = Self::decrypt_credentials_json(auth_secret, provider)? else {
            return Ok(None);
        };
        Ok(val.get("accountSlots").cloned())
    }

    pub async fn update_models_json(
        &self,
        provider_id: &str,
        models_json: &Value,
    ) -> Result<InferenceProvider, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE inference_providers
            SET models_json = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, display_name, api_format, base_url, auth_kind,
                      credentials_enc, models_json, is_custom, enabled, created_at, updated_at
            "#,
        )
        .bind(provider_id)
        .bind(models_json)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| {
            DbError::Core(botseat_core::CoreError::not_found(
                "provider_not_found",
                format!("Inference provider '{provider_id}' not found"),
            ))
        })?;

        row_to_provider(&row)
    }

    /// Check whether `provider_id` is currently active in `system_settings(namespace = 'inference')`.
    pub async fn is_active_default_provider(&self, provider_id: &str) -> Result<bool, DbError> {
        let active: Option<String> = sqlx::query_scalar(
            "SELECT value->>'providerId' FROM system_settings WHERE namespace = $1",
        )
        .bind(SettingsNamespace::Inference.as_str())
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        Ok(active.as_deref() == Some(provider_id))
    }

    /// Delete a custom inference provider; rejects with `409 provider_in_use` if active.
    pub async fn delete_custom(&self, provider_id: &str) -> Result<bool, DbError> {
        if self.is_active_default_provider(provider_id).await? {
            return Err(DbError::Core(botseat_core::CoreError::conflict(
                "provider_in_use",
                format!("Cannot delete active inference provider '{provider_id}'"),
            )));
        }
        let res = sqlx::query("DELETE FROM inference_providers WHERE id = $1 AND is_custom = true")
            .bind(provider_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Disconnect a provider (clear encrypted credentials & disable, or delete if custom).
    /// Rejects with `409 provider_in_use` if currently active in global inference settings.
    pub async fn disconnect(&self, provider_id: &str) -> Result<bool, DbError> {
        if self.is_active_default_provider(provider_id).await? {
            return Err(DbError::Core(botseat_core::CoreError::conflict(
                "provider_in_use",
                format!("Cannot disconnect active inference provider '{provider_id}'"),
            )));
        }
        let existing = self.get(provider_id).await?;
        let Some(p) = existing else {
            return Ok(false);
        };
        if p.is_custom {
            let res = sqlx::query("DELETE FROM inference_providers WHERE id = $1")
                .bind(provider_id)
                .execute(&self.pool)
                .await?;
            Ok(res.rows_affected() > 0)
        } else {
            let res = sqlx::query(
                r#"
                UPDATE inference_providers
                SET credentials_enc = NULL, enabled = false, updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(provider_id)
            .execute(&self.pool)
            .await?;
            Ok(res.rows_affected() > 0)
        }
    }
}

fn row_to_provider(row: &sqlx::postgres::PgRow) -> Result<InferenceProvider, DbError> {
    let mut provider = InferenceProvider {
        id: row.try_get("id")?,
        display_name: row.try_get("display_name")?,
        api_format: row.try_get("api_format")?,
        base_url: row.try_get("base_url")?,
        auth_kind: row.try_get("auth_kind")?,
        credentials_enc: row.try_get("credentials_enc")?,
        models_json: row.try_get("models_json")?,
        is_custom: row.try_get("is_custom")?,
        enabled: row.try_get("enabled")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    };
    repair_legacy_provider_routing(&mut provider);
    Ok(provider)
}

fn first_model_string_field<'a>(models_json: &'a Value, key: &str) -> Option<&'a str> {
    models_json.as_array()?.iter().find_map(|m| {
        m.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

/// Normalize legacy PI Agent migrated provider rows whose `api_format` or `base_url` were left
/// defaulted (`openai-completions` / empty `base_url`, or `openai-codex` with `openai-responses`).
fn repair_legacy_provider_routing(provider: &mut InferenceProvider) {
    let template_id = provider_template_id(&provider.id);
    let builtin = find_builtin_provider(template_id);
    let empty_base_url = provider.base_url.trim().is_empty();

    if empty_base_url
        && let Some(url) = builtin
            .map(|b| b.base_url)
            .or_else(|| first_model_string_field(&provider.models_json, "baseUrl"))
    {
        provider.base_url = url.to_owned();
    }

    if let Some(spec) = builtin {
        let default_api = spec.default_api.as_str();
        let broken_google_ultra =
            spec.id == "google-ai-ultra" && provider.api_format == "openai-completions";
        let broken_codex = spec.id == "openai-codex"
            && (provider.api_format == "openai-responses"
                || (empty_base_url && provider.api_format == "openai-completions"));
        let broken_empty_builtin = empty_base_url
            && provider.api_format == "openai-completions"
            && default_api != "openai-completions";

        if broken_google_ultra || broken_codex || broken_empty_builtin {
            provider.api_format = default_api.to_owned();
        }

        if provider.id == spec.id
            && provider.is_custom
            && (empty_base_url || broken_google_ultra || broken_codex)
        {
            provider.is_custom = false;
            if provider.display_name == provider.id {
                provider.display_name = spec.display_name.to_owned();
            }
        }
    } else if empty_base_url
        && provider.api_format == "openai-completions"
        && let Some(model_api) = first_model_string_field(&provider.models_json, "api")
        && InferenceApiFormat::parse(model_api).is_ok()
    {
        provider.api_format = model_api.to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    #[test]
    fn repairs_legacy_migrated_google_ai_ultra_and_codex_rows() {
        let now = Utc::now();
        let mut ultra = InferenceProvider {
            id: "google-ai-ultra".to_owned(),
            display_name: "google-ai-ultra".to_owned(),
            api_format: "openai-completions".to_owned(),
            base_url: String::new(),
            auth_kind: "oauth".to_owned(),
            credentials_enc: None,
            models_json: json!([{
                "id": "gemini-4-hydrogen",
                "api": "google-interactions",
                "baseUrl": "https://generativelanguage.googleapis.com/v1beta"
            }]),
            is_custom: true,
            enabled: true,
            created_at: now,
            updated_at: now,
        };
        repair_legacy_provider_routing(&mut ultra);
        assert_eq!(ultra.display_name, "Google AI Ultra");
        assert_eq!(ultra.api_format, "google-interactions");
        assert_eq!(ultra.base_url, "https://generativelanguage.googleapis.com");
        assert!(!ultra.is_custom);

        let mut codex = InferenceProvider {
            id: "openai-codex".to_owned(),
            display_name: "OpenAI Codex".to_owned(),
            api_format: "openai-responses".to_owned(),
            base_url: "https://chatgpt.com/backend-api/codex".to_owned(),
            auth_kind: "oauth".to_owned(),
            credentials_enc: None,
            models_json: json!([]),
            is_custom: false,
            enabled: true,
            created_at: now,
            updated_at: now,
        };
        repair_legacy_provider_routing(&mut codex);
        assert_eq!(codex.api_format, "openai-codex-responses");
        assert_eq!(codex.base_url, "https://chatgpt.com/backend-api/codex");

        let mut custom = InferenceProvider {
            id: "my-custom".to_owned(),
            display_name: "My Custom".to_owned(),
            api_format: "openai-completions".to_owned(),
            base_url: String::new(),
            auth_kind: "api_key".to_owned(),
            credentials_enc: None,
            models_json: json!([{
                "id": "m1",
                "api": "anthropic-messages",
                "baseUrl": "https://custom.example/anthropic"
            }]),
            is_custom: true,
            enabled: true,
            created_at: now,
            updated_at: now,
        };
        repair_legacy_provider_routing(&mut custom);
        assert_eq!(custom.api_format, "anthropic-messages");
        assert_eq!(custom.base_url, "https://custom.example/anthropic");
        assert!(custom.is_custom);
    }
}

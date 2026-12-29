//! Strongly-typed PG17 repository for the 6 Spec 008 `system_settings` namespaces:
//! `inference`, `image_generation`, `transcription`, `web_search`, `web_fetch`, `web_tool_providers`.
//!
//! Uses `pg_advisory_xact_lock(742310, 1)` for race-free web provider updates, atomic
//! `round_robin` cursor rotation, and stale-check discarding when secrets change concurrently.

use std::collections::{BTreeMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::enums::SettingsNamespace;
use botseat_core::ids::sha256_hex;
use botseat_core::image_generation::ImageGenerationSettings;
use botseat_core::transcription::{
    TranscriptionProviderKind, api_key_suffix, enforce_endpoint_change_secret_isolation,
    resolve_transcription_base_url, validate_transcription_language,
};
use botseat_core::web_tools::{
    WebScheduleStrategy, WebToolKind, WebToolSchedule, validate_web_schedule,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};

use crate::crypto::{decrypt_secret, encrypt_secret};
use crate::error::DbError;

pub const WEB_PROVIDER_ADVISORY_LOCK_KEY1: i32 = 742_310;
pub const WEB_PROVIDER_ADVISORY_LOCK_KEY2: i32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InferenceSelectionSettings {
    pub provider_id: String,
    pub model_id: String,
    pub reasoning: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window_limit: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction_threshold_percent: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebProviderCheckRecord {
    pub status: String,
    pub message: String,
    #[serde(deserialize_with = "deserialize_lenient_utc")]
    pub checked_at: DateTime<Utc>,
}

/// Accepts RFC 3339 timestamps as well as legacy timezone-less values
/// (e.g. `2026-10-30T02:45:21.025`), which are interpreted as UTC.
fn deserialize_lenient_utc<'de, D>(deserializer: D) -> Result<DateTime<Utc>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    if let Ok(dt) = DateTime::parse_from_rfc3339(&raw) {
        return Ok(dt.with_timezone(&Utc));
    }
    chrono::NaiveDateTime::parse_from_str(&raw, "%Y-%m-%dT%H:%M:%S%.f")
        .map(|naive| naive.and_utc())
        .map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredWebProviderEntry {
    #[serde(default)]
    pub encrypted_secret: Option<String>,
    #[serde(default)]
    pub secret_fingerprint: Option<String>,
    #[serde(default)]
    pub check: Option<WebProviderCheckRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicWebProviderState {
    pub provider: String,
    pub has_api_key: bool,
    pub check: Option<WebProviderCheckRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicWebProvidersView {
    pub search: WebToolSchedule,
    pub fetch: WebToolSchedule,
    pub search_providers: Vec<PublicWebProviderState>,
    pub fetch_providers: Vec<PublicWebProviderState>,
}

#[derive(Debug, Clone)]
pub struct WebProviderSecretMutation {
    pub tool: WebToolKind,
    pub provider: String,
    /// `Some(new_key)` replaces key; `None` deletes key.
    pub api_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedWebRuntimeProvider {
    pub provider: String,
    pub api_key: Option<String>,
    pub secret_fingerprint: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WebRuntimeDispatchPlan {
    pub strategy: WebScheduleStrategy,
    pub providers: Vec<ResolvedWebRuntimeProvider>,
    pub cursor_after: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredTranscriptionSettings {
    pub enabled: bool,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub language: String,
    pub encrypted_api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicTranscriptionSettings {
    pub enabled: bool,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub language: String,
    pub has_api_key: bool,
    pub api_key_suffix: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TranscriptionSettingsUpdate {
    pub enabled: bool,
    pub provider: TranscriptionProviderKind,
    pub base_url: Option<String>,
    pub model: String,
    pub language: String,
    pub api_key: Option<String>,
    pub clear_api_key: bool,
}

#[derive(Debug, Clone)]
pub struct ModelSettingsRepo {
    pool: PgPool,
}

impl ModelSettingsRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ---- Inference Selection (`namespace = 'inference'`) ----

    pub async fn get_inference_selection(
        &self,
    ) -> Result<Option<InferenceSelectionSettings>, DbError> {
        let val = self.get_raw_setting(SettingsNamespace::Inference).await?;
        val.map(serde_json::from_value)
            .transpose()
            .map_err(DbError::from)
    }

    pub async fn save_inference_selection(
        &self,
        settings: &InferenceSelectionSettings,
    ) -> Result<(), DbError> {
        let val = serde_json::to_value(settings)?;
        self.upsert_raw_setting(SettingsNamespace::Inference, &val)
            .await
    }

    // ---- Image Generation (`namespace = 'image_generation'`) ----

    pub async fn get_image_generation(&self) -> Result<ImageGenerationSettings, DbError> {
        let val = self
            .get_raw_setting(SettingsNamespace::ImageGeneration)
            .await?;
        match val {
            Some(v) => Ok(serde_json::from_value(v)?),
            None => Ok(ImageGenerationSettings::default()),
        }
    }

    pub async fn save_image_generation(
        &self,
        settings: &ImageGenerationSettings,
    ) -> Result<ImageGenerationSettings, DbError> {
        settings.validate()?;
        let val = serde_json::to_value(settings)?;
        self.upsert_raw_setting(SettingsNamespace::ImageGeneration, &val)
            .await?;
        Ok(settings.clone())
    }

    // ---- Web Providers (`web_search`, `web_fetch`, `web_tool_providers`) ----

    pub async fn get_web_providers_public(&self) -> Result<PublicWebProvidersView, DbError> {
        let mut tx = self.pool.begin().await?;
        acquire_web_lock(&mut tx).await?;
        let search = load_schedule_tx(&mut tx, WebToolKind::Search).await?;
        let fetch = load_schedule_tx(&mut tx, WebToolKind::Fetch).await?;
        let secrets = load_provider_entries_tx(&mut tx).await?;
        tx.commit().await?;

        Ok(build_public_web_view(search, fetch, &secrets))
    }

    /// Atomically update search/fetch schedules and provider secrets under `pg_advisory_xact_lock(742310, 1)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn patch_web_providers_atomic(
        &self,
        auth_secret: &[u8],
        new_search: Option<(WebToolSchedule, Option<Option<String>>)>,
        new_fetch: Option<(WebToolSchedule, Option<Option<String>>)>,
        secret_mutations: &[WebProviderSecretMutation],
    ) -> Result<PublicWebProvidersView, DbError> {
        let mut tx = self.pool.begin().await?;
        acquire_web_lock(&mut tx).await?;

        let mut search = load_schedule_tx(&mut tx, WebToolKind::Search).await?;
        let mut fetch = load_schedule_tx(&mut tx, WebToolKind::Fetch).await?;
        let mut entries = load_provider_entries_tx(&mut tx).await?;

        let mut deleting_search = HashSet::new();
        let mut deleting_fetch = HashSet::new();

        for mut_op in secret_mutations {
            let allowed = mut_op.tool.valid_providers();
            if !allowed.contains(&mut_op.provider.as_str()) {
                return Err(DbError::Core(botseat_core::CoreError::validation(
                    "invalid_web_provider_settings",
                    format!(
                        "Unknown {} provider '{}'",
                        mut_op.tool.as_str(),
                        mut_op.provider
                    ),
                )));
            }
            let key = provider_entry_key(mut_op.tool, &mut_op.provider);
            match mut_op.api_key.as_deref().map(str::trim) {
                Some(plain) if !plain.is_empty() => {
                    let enc = encrypt_secret(auth_secret, plain.as_bytes())?;
                    let fp = sha256_hex(plain.as_bytes());
                    let entry = entries.entry(key).or_default();
                    let changed = entry.secret_fingerprint.as_deref() != Some(fp.as_str());
                    entry.encrypted_secret = Some(STANDARD.encode(enc));
                    entry.secret_fingerprint = Some(fp);
                    if changed {
                        // Spec 008: modifying API key clears historical check result
                        entry.check = None;
                    }
                }
                _ => {
                    match mut_op.tool {
                        WebToolKind::Search => {
                            deleting_search.insert(mut_op.provider.clone());
                        }
                        WebToolKind::Fetch => {
                            deleting_fetch.insert(mut_op.provider.clone());
                        }
                    }
                    if let Some(entry) = entries.get_mut(&key) {
                        entry.encrypted_secret = None;
                        entry.secret_fingerprint = None;
                        entry.check = None;
                    }
                }
            }
        }

        let search_legacy = if let Some((s, legacy)) = new_search {
            search = s;
            legacy
        } else {
            None
        };
        let fetch_legacy = if let Some((f, legacy)) = new_fetch {
            fetch = f;
            legacy
        } else {
            None
        };

        validate_web_schedule(
            WebToolKind::Search,
            &search,
            search_legacy.as_ref().map(|o| o.as_deref()),
            |p| {
                entries
                    .get(&provider_entry_key(WebToolKind::Search, p))
                    .and_then(|e| e.encrypted_secret.as_ref())
                    .is_some()
            },
            &deleting_search,
        )?;
        validate_web_schedule(
            WebToolKind::Fetch,
            &fetch,
            fetch_legacy.as_ref().map(|o| o.as_deref()),
            |p| {
                entries
                    .get(&provider_entry_key(WebToolKind::Fetch, p))
                    .and_then(|e| e.encrypted_secret.as_ref())
                    .is_some()
            },
            &deleting_fetch,
        )?;

        if !search.providers.is_empty() {
            search.cursor = search.cursor.rem_euclid(search.providers.len() as i64);
        } else {
            search.cursor = 0;
        }
        if !fetch.providers.is_empty() {
            fetch.cursor = fetch.cursor.rem_euclid(fetch.providers.len() as i64);
        } else {
            fetch.cursor = 0;
        }

        upsert_setting_tx(
            &mut tx,
            SettingsNamespace::WebSearch,
            &serde_json::to_value(&search).unwrap_or_else(|_| json!({})),
        )
        .await?;
        upsert_setting_tx(
            &mut tx,
            SettingsNamespace::WebFetch,
            &serde_json::to_value(&fetch).unwrap_or_else(|_| json!({})),
        )
        .await?;
        upsert_setting_tx(
            &mut tx,
            SettingsNamespace::WebToolProviders,
            &serde_json::to_value(&entries).unwrap_or_else(|_| json!({})),
        )
        .await?;

        tx.commit().await?;
        Ok(build_public_web_view(search, fetch, &entries))
    }

    /// Acquire runtime web provider dispatch plan under `pg_advisory_xact_lock(742310, 1)`.
    /// - `failover`: returns all configured providers in exact order.
    /// - `round_robin`: atomically rotates `cursor = (cursor + 1) % len` and returns ONLY the 1 selected provider.
    pub async fn acquire_web_runtime_plan(
        &self,
        tool: WebToolKind,
        auth_secret: &[u8],
    ) -> Result<WebRuntimeDispatchPlan, DbError> {
        let mut tx = self.pool.begin().await?;
        acquire_web_lock(&mut tx).await?;

        let mut schedule = load_schedule_tx(&mut tx, tool).await?;
        let entries = load_provider_entries_tx(&mut tx).await?;

        if schedule.providers.is_empty() {
            tx.commit().await?;
            return Ok(WebRuntimeDispatchPlan {
                strategy: schedule.strategy,
                providers: Vec::new(),
                cursor_after: 0,
            });
        }

        let selected_names: Vec<String> = match schedule.strategy {
            WebScheduleStrategy::Failover => schedule.providers.clone(),
            WebScheduleStrategy::RoundRobin => {
                let len = schedule.providers.len() as i64;
                let idx = schedule.cursor.rem_euclid(len) as usize;
                let chosen = schedule.providers[idx].clone();
                schedule.cursor = (idx as i64 + 1) % len;
                let ns = match tool {
                    WebToolKind::Search => SettingsNamespace::WebSearch,
                    WebToolKind::Fetch => SettingsNamespace::WebFetch,
                };
                upsert_setting_tx(
                    &mut tx,
                    ns,
                    &serde_json::to_value(&schedule).unwrap_or_else(|_| json!({})),
                )
                .await?;
                vec![chosen]
            }
        };

        tx.commit().await?;

        let mut resolved = Vec::with_capacity(selected_names.len());
        for provider in selected_names {
            let entry = entries.get(&provider_entry_key(tool, &provider));
            let (api_key, secret_fingerprint) = decrypt_web_entry(entry, auth_secret)?;
            resolved.push(ResolvedWebRuntimeProvider {
                provider,
                api_key,
                secret_fingerprint,
            });
        }

        Ok(WebRuntimeDispatchPlan {
            strategy: schedule.strategy,
            providers: resolved,
            cursor_after: schedule.cursor,
        })
    }

    /// Read a single web provider's stored credential and fingerprint for live connectivity check.
    pub async fn get_web_provider_credential(
        &self,
        tool: WebToolKind,
        provider: &str,
        auth_secret: &[u8],
    ) -> Result<(Option<String>, Option<String>), DbError> {
        let mut tx = self.pool.begin().await?;
        acquire_web_lock(&mut tx).await?;
        let entries = load_provider_entries_tx(&mut tx).await?;
        tx.commit().await?;
        decrypt_web_entry(
            entries.get(&provider_entry_key(tool, provider)),
            auth_secret,
        )
    }

    /// Persist a web provider connectivity check result ONLY if the provider's secret fingerprint
    /// has not changed concurrently (`Spec 008` §5.3). Returns `true` if persisted, `false` if discarded as stale.
    pub async fn record_web_provider_check_if_fresh(
        &self,
        tool: WebToolKind,
        provider: &str,
        expected_fingerprint: Option<&str>,
        check: WebProviderCheckRecord,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        acquire_web_lock(&mut tx).await?;
        let mut entries = load_provider_entries_tx(&mut tx).await?;
        let key = provider_entry_key(tool, provider);
        let current_fp = entries
            .get(&key)
            .and_then(|e| e.secret_fingerprint.as_deref());
        if current_fp != expected_fingerprint {
            tx.commit().await?;
            return Ok(false);
        }
        let entry = entries.entry(key).or_default();
        entry.check = Some(check);
        upsert_setting_tx(
            &mut tx,
            SettingsNamespace::WebToolProviders,
            &serde_json::to_value(&entries).unwrap_or_else(|_| json!({})),
        )
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    // ---- Transcription (`namespace = 'transcription'`) ----

    pub async fn get_transcription_stored(
        &self,
    ) -> Result<Option<StoredTranscriptionSettings>, DbError> {
        let val = self
            .get_raw_setting(SettingsNamespace::Transcription)
            .await?;
        val.map(serde_json::from_value)
            .transpose()
            .map_err(DbError::from)
    }

    pub async fn get_transcription_public(
        &self,
        auth_secret: &[u8],
    ) -> Result<PublicTranscriptionSettings, DbError> {
        let stored = self.get_transcription_stored().await?;
        match stored {
            None => Ok(PublicTranscriptionSettings {
                enabled: false,
                provider: "openai".to_owned(),
                base_url: botseat_core::transcription::OPENAI_TRANSCRIPTION_BASE_URL.to_owned(),
                model: "whisper-1".to_owned(),
                language: String::new(),
                has_api_key: false,
                api_key_suffix: None,
            }),
            Some(s) => {
                let plain = decrypt_optional_b64(auth_secret, s.encrypted_api_key.as_deref())?;
                Ok(PublicTranscriptionSettings {
                    enabled: s.enabled,
                    provider: s.provider,
                    base_url: s.base_url,
                    model: s.model,
                    language: s.language,
                    has_api_key: plain.is_some(),
                    api_key_suffix: plain.as_deref().and_then(api_key_suffix),
                })
            }
        }
    }

    pub async fn get_transcription_decrypted_key(
        &self,
        auth_secret: &[u8],
    ) -> Result<(Option<StoredTranscriptionSettings>, Option<String>), DbError> {
        let stored = self.get_transcription_stored().await?;
        let key = match stored.as_ref() {
            Some(s) => decrypt_optional_b64(auth_secret, s.encrypted_api_key.as_deref())?,
            None => None,
        };
        Ok((stored, key))
    }

    /// Save transcription settings with strict endpoint-change secret isolation (`FP-065`).
    pub async fn save_transcription_settings(
        &self,
        auth_secret: &[u8],
        update: &TranscriptionSettingsUpdate,
    ) -> Result<PublicTranscriptionSettings, DbError> {
        let resolved_base_url =
            resolve_transcription_base_url(update.provider, update.base_url.as_deref())?;
        let language = validate_transcription_language(update.provider, &update.language)?;
        let model = update.model.trim().to_owned();
        if update.enabled && model.is_empty() {
            return Err(DbError::Core(botseat_core::CoreError::validation(
                "invalid_transcription_settings",
                "Transcription model must be specified when enabled",
            )));
        }

        let mut tx = self.pool.begin().await?;
        // Serialize transcription setting writes under a dedicated advisory lock
        sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
            .bind(WEB_PROVIDER_ADVISORY_LOCK_KEY1)
            .bind(2_i32)
            .execute(&mut *tx)
            .await?;

        let prev_val: Option<Value> =
            sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1")
                .bind(SettingsNamespace::Transcription.as_str())
                .fetch_optional(&mut *tx)
                .await?;
        let prev: Option<StoredTranscriptionSettings> =
            prev_val.map(serde_json::from_value).transpose()?;

        let prev_provider = prev
            .as_ref()
            .and_then(|p| TranscriptionProviderKind::parse(&p.provider).ok());
        let prev_base_url = prev.as_ref().map(|p| p.base_url.as_str());
        let prev_has_key = prev
            .as_ref()
            .and_then(|p| p.encrypted_api_key.as_ref())
            .is_some();

        enforce_endpoint_change_secret_isolation(
            prev_provider,
            prev_base_url,
            prev_has_key,
            update.provider,
            &resolved_base_url,
            update.api_key.as_deref(),
            update.clear_api_key,
        )?;

        let new_encrypted_key = if update.clear_api_key {
            None
        } else if let Some(plain) = update
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let enc = encrypt_secret(auth_secret, plain.as_bytes())?;
            Some(STANDARD.encode(enc))
        } else {
            prev.and_then(|p| p.encrypted_api_key)
        };

        let next = StoredTranscriptionSettings {
            enabled: update.enabled,
            provider: update.provider.as_str().to_owned(),
            base_url: resolved_base_url,
            model,
            language,
            encrypted_api_key: new_encrypted_key,
        };

        let val = serde_json::to_value(&next)?;
        upsert_setting_tx(&mut tx, SettingsNamespace::Transcription, &val).await?;
        tx.commit().await?;

        let plain = decrypt_optional_b64(auth_secret, next.encrypted_api_key.as_deref())?;
        Ok(PublicTranscriptionSettings {
            enabled: next.enabled,
            provider: next.provider,
            base_url: next.base_url,
            model: next.model,
            language: next.language,
            has_api_key: plain.is_some(),
            api_key_suffix: plain.as_deref().and_then(api_key_suffix),
        })
    }

    async fn get_raw_setting(&self, ns: SettingsNamespace) -> Result<Option<Value>, DbError> {
        let row: Option<Value> =
            sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1")
                .bind(ns.as_str())
                .fetch_optional(&self.pool)
                .await?;
        Ok(row)
    }

    async fn upsert_raw_setting(&self, ns: SettingsNamespace, val: &Value) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO system_settings (namespace, value, version, updated_at)
            VALUES ($1, $2, 1, now())
            ON CONFLICT (namespace) DO UPDATE SET
                value = EXCLUDED.value,
                version = system_settings.version + 1,
                updated_at = now()
            "#,
        )
        .bind(ns.as_str())
        .bind(val)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn provider_entry_key(tool: WebToolKind, provider: &str) -> String {
    format!("{}:{}", tool.as_str(), provider)
}

async fn acquire_web_lock(tx: &mut Transaction<'_, Postgres>) -> Result<(), DbError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(WEB_PROVIDER_ADVISORY_LOCK_KEY1)
        .bind(WEB_PROVIDER_ADVISORY_LOCK_KEY2)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn load_schedule_tx(
    tx: &mut Transaction<'_, Postgres>,
    tool: WebToolKind,
) -> Result<WebToolSchedule, DbError> {
    let ns = match tool {
        WebToolKind::Search => SettingsNamespace::WebSearch,
        WebToolKind::Fetch => SettingsNamespace::WebFetch,
    };
    let val: Option<Value> =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1")
            .bind(ns.as_str())
            .fetch_optional(&mut **tx)
            .await?;
    match val {
        Some(v) => Ok(serde_json::from_value(v)?),
        None => Ok(match tool {
            WebToolKind::Search => WebToolSchedule::default_search(),
            WebToolKind::Fetch => WebToolSchedule::default_fetch(),
        }),
    }
}

async fn load_provider_entries_tx(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<BTreeMap<String, StoredWebProviderEntry>, DbError> {
    let val: Option<Value> =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1")
            .bind(SettingsNamespace::WebToolProviders.as_str())
            .fetch_optional(&mut **tx)
            .await?;
    match val {
        Some(v) => Ok(serde_json::from_value(v)?),
        None => Ok(BTreeMap::new()),
    }
}

async fn upsert_setting_tx(
    tx: &mut Transaction<'_, Postgres>,
    ns: SettingsNamespace,
    val: &Value,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, version, updated_at)
        VALUES ($1, $2, 1, now())
        ON CONFLICT (namespace) DO UPDATE SET
            value = EXCLUDED.value,
            version = system_settings.version + 1,
            updated_at = now()
        "#,
    )
    .bind(ns.as_str())
    .bind(val)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn decrypt_optional_b64(auth_secret: &[u8], b64: Option<&str>) -> Result<Option<String>, DbError> {
    let Some(raw) = b64 else {
        return Ok(None);
    };
    let enc = STANDARD
        .decode(raw.as_bytes())
        .map_err(|e| DbError::Crypto(format!("Invalid base64 encrypted secret: {e}")))?;
    let plain = decrypt_secret(auth_secret, &enc)?;
    let s = String::from_utf8(plain)
        .map_err(|e| DbError::Crypto(format!("Invalid UTF-8 secret: {e}")))?;
    Ok(Some(s))
}

fn decrypt_web_entry(
    entry: Option<&StoredWebProviderEntry>,
    auth_secret: &[u8],
) -> Result<(Option<String>, Option<String>), DbError> {
    let Some(e) = entry else {
        return Ok((None, None));
    };
    let plain = decrypt_optional_b64(auth_secret, e.encrypted_secret.as_deref())?;
    Ok((plain, e.secret_fingerprint.clone()))
}

fn build_public_web_view(
    search: WebToolSchedule,
    fetch: WebToolSchedule,
    entries: &BTreeMap<String, StoredWebProviderEntry>,
) -> PublicWebProvidersView {
    let search_providers = WebToolKind::Search
        .valid_providers()
        .iter()
        .map(|p| {
            let entry = entries.get(&provider_entry_key(WebToolKind::Search, p));
            PublicWebProviderState {
                provider: (*p).to_owned(),
                has_api_key: entry.and_then(|e| e.encrypted_secret.as_ref()).is_some(),
                check: entry.and_then(|e| e.check.clone()),
            }
        })
        .collect();
    let fetch_providers = WebToolKind::Fetch
        .valid_providers()
        .iter()
        .map(|p| {
            let entry = entries.get(&provider_entry_key(WebToolKind::Fetch, p));
            PublicWebProviderState {
                provider: (*p).to_owned(),
                has_api_key: if *p == "builtin" {
                    false
                } else {
                    entry.and_then(|e| e.encrypted_secret.as_ref()).is_some()
                },
                check: entry.and_then(|e| e.check.clone()),
            }
        })
        .collect();
    PublicWebProvidersView {
        search,
        fetch,
        search_providers,
        fetch_providers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_provider_entries_accept_legacy_naive_checked_at() {
        let raw = json!({
            "search:exa": {
                "check": { "status": "passed", "message": "ok", "checkedAt": "2026-11-11T13:38:16.846" },
                "encryptedSecret": "x",
                "secretFingerprint": "y"
            },
            "fetch:exa": {
                "check": { "status": "passed", "message": "ok", "checkedAt": "2026-10-30T02:45:21.025Z" }
            }
        });
        let entries: BTreeMap<String, StoredWebProviderEntry> =
            serde_json::from_value(raw).unwrap();
        let legacy = entries["search:exa"].check.as_ref().unwrap().checked_at;
        assert_eq!(legacy.to_rfc3339(), "2026-11-11T13:38:16.846+00:00");
        let modern = entries["fetch:exa"].check.as_ref().unwrap().checked_at;
        assert_eq!(modern.to_rfc3339(), "2026-10-30T02:45:21.025+00:00");
    }
}

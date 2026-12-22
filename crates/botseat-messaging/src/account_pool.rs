//! Personal-space multi-account `AccountPool` with priority selection, 4-state health tracking,
//! cooldown auto-recovery, 5 `credentialRef` schemes, and failover slot rotation (`FP-062`).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use botseat_core::inference::ModelErrorCategory;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

pub const DEFAULT_RATE_LIMIT_COOLDOWN_SECS: i64 = 60;
pub const DEFAULT_QUOTA_EXHAUSTED_COOLDOWN_SECS: i64 = 30 * 60;

/// 4-state health tracking for an account slot (`Spec 008` §4.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountHealthState {
    Healthy,
    RateLimited,
    QuotaExhausted,
    AuthInvalid,
}

/// One credential slot belonging to a personal-space provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSlot {
    pub profile_id: String,
    pub provider_id: String,
    pub priority: i32,
    pub enabled: bool,
    pub credential_ref: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default = "default_true")]
    pub supports_image_input: bool,
    pub health_state: AccountHealthState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

fn default_true() -> bool {
    true
}

impl AccountSlot {
    /// Wrap a traditional single-account provider credential as a `priority = 0` default slot.
    pub fn legacy_default(
        provider_id: impl Into<String>,
        credential_ref: impl Into<String>,
    ) -> Self {
        Self {
            profile_id: "default".to_owned(),
            provider_id: provider_id.into(),
            priority: 0,
            enabled: true,
            credential_ref: credential_ref.into(),
            capabilities: Vec::new(),
            supports_image_input: true,
            health_state: AccountHealthState::Healthy,
            cooldown_until: None,
            last_error: None,
        }
    }

    /// Auto-recover expired `rate_limited` / `quota_exhausted` cooldowns to `healthy`.
    /// `auth_invalid` NEVER auto-recovers until explicit re-auth.
    pub fn refresh_cooldown(&mut self, now: DateTime<Utc>) {
        if matches!(
            self.health_state,
            AccountHealthState::RateLimited | AccountHealthState::QuotaExhausted
        ) && self.cooldown_until.is_some_and(|until| now >= until)
        {
            self.health_state = AccountHealthState::Healthy;
            self.cooldown_until = None;
            self.last_error = None;
        }
    }

    pub fn matches_requirements(
        &self,
        capability: Option<&str>,
        requires_image_input: bool,
    ) -> bool {
        if !self.enabled || self.health_state != AccountHealthState::Healthy {
            return false;
        }
        if requires_image_input && !self.supports_image_input {
            return false;
        }
        if let Some(cap) = capability
            && !self.capabilities.is_empty()
            && !self.capabilities.iter().any(|c| c == cap)
        {
            return false;
        }
        true
    }
}

/// Resolved credential value from one of the 5 `credentialRef` schemes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedCredential {
    ApiKey(String),
    OAuthToken(String),
}

/// Resolve the 5 supported `credentialRef` schemes (`FP-062` Requirement 3.4):
/// 1. `default` (or raw legacy credential input)
/// 2. `env:<VAR>`
/// 3. `auth:<key>`
/// 4. `file:<path>`
/// 5. `inline:<val>` / `api_key:<val>` / `oauth:<val>`
pub fn resolve_credential_ref(
    credential_ref: &str,
    default_secret: Option<&str>,
    auth_store: &HashMap<String, String>,
) -> Result<ResolvedCredential, String> {
    let trimmed = credential_ref.trim();
    if trimmed.is_empty() || trimmed == "default" {
        return default_secret
            .filter(|s| !s.trim().is_empty())
            .map(|s| ResolvedCredential::ApiKey(s.to_owned()))
            .ok_or_else(|| "Default provider credential is not configured".to_owned());
    }
    if let Some(var_name) = trimmed.strip_prefix("env:") {
        let key = var_name.trim();
        let val = std::env::var(key)
            .map_err(|_| format!("Environment variable '{key}' not found for credentialRef"))?;
        if val.trim().is_empty() {
            return Err(format!("Environment variable '{key}' is empty"));
        }
        return Ok(ResolvedCredential::ApiKey(val.trim().to_owned()));
    }
    if let Some(auth_key) = trimmed.strip_prefix("auth:") {
        let key = auth_key.trim();
        let val = auth_store
            .get(key)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("Auth store key '{key}' not found"))?;
        return Ok(ResolvedCredential::ApiKey(val.trim().to_owned()));
    }
    if let Some(path_str) = trimmed.strip_prefix("file:") {
        let path = Path::new(path_str.trim());
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("Failed reading credential file '{}': {e}", path.display()))?;
        let val = raw.trim();
        if val.is_empty() {
            return Err(format!("Credential file '{}' is empty", path.display()));
        }
        return Ok(ResolvedCredential::ApiKey(val.to_owned()));
    }
    if let Some(tok) = trimmed.strip_prefix("oauth:") {
        let val = tok.trim();
        if val.is_empty() {
            return Err("Empty oauth: credentialRef".to_owned());
        }
        return Ok(ResolvedCredential::OAuthToken(val.to_owned()));
    }
    if let Some(val) = trimmed
        .strip_prefix("inline:")
        .or_else(|| trimmed.strip_prefix("api_key:"))
    {
        let k = val.trim();
        if k.is_empty() {
            return Err("Empty inline/api_key credentialRef".to_owned());
        }
        return Ok(ResolvedCredential::ApiKey(k.to_owned()));
    }
    // Backwards-compatible fallback for legacy raw single-account key strings
    Ok(ResolvedCredential::ApiKey(trimmed.to_owned()))
}

/// Personal-space multi-account pool managing per-provider slots, health transitions, and failover.
#[derive(Debug, Default, Clone)]
pub struct AccountPool {
    slots: Vec<AccountSlot>,
}

impl AccountPool {
    pub fn new(slots: Vec<AccountSlot>) -> Self {
        Self { slots }
    }

    pub fn from_legacy_single(
        provider_id: impl Into<String>,
        credential_ref: impl Into<String>,
    ) -> Self {
        Self {
            slots: vec![AccountSlot::legacy_default(provider_id, credential_ref)],
        }
    }

    pub fn add_slot(&mut self, slot: AccountSlot) {
        self.slots.push(slot);
    }

    pub fn slots(&self) -> &[AccountSlot] {
        &self.slots
    }

    /// Select the next eligible healthy slot for `provider_id`, ordered by `(priority ASC, profile_id ASC)`,
    /// skipping any profile IDs in `excluded_profiles`. Automatically recovers expired cooldowns first.
    pub fn select_slot(
        &mut self,
        provider_id: &str,
        capability: Option<&str>,
        requires_image_input: bool,
        excluded_profiles: &HashSet<String>,
        now: DateTime<Utc>,
    ) -> Option<AccountSlot> {
        for slot in &mut self.slots {
            if slot.provider_id == provider_id {
                slot.refresh_cooldown(now);
            }
        }

        let mut candidates: Vec<&AccountSlot> = self
            .slots
            .iter()
            .filter(|s| {
                s.provider_id == provider_id
                    && !excluded_profiles.contains(&s.profile_id)
                    && s.matches_requirements(capability, requires_image_input)
            })
            .collect();

        candidates.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.profile_id.cmp(&b.profile_id))
        });

        candidates.first().map(|s| (*s).clone())
    }

    /// Record an upstream failure against `(provider_id, profile_id)` and transition its health state:
    /// - `RateLimited` (HTTP 429): `rate_limited`, cooldown = `retry_after_secs` or 60s
    /// - `AccountQuotaExhausted` (HTTP 402): `quota_exhausted`, cooldown = 30m
    /// - `AuthInvalid` (HTTP 401/403): `auth_invalid`, disabled until explicit re-auth
    pub fn record_failure(
        &mut self,
        provider_id: &str,
        profile_id: &str,
        category: ModelErrorCategory,
        retry_after_secs: Option<u64>,
        error_msg: impl Into<String>,
        now: DateTime<Utc>,
    ) {
        let msg = error_msg.into();
        for slot in &mut self.slots {
            if slot.provider_id == provider_id && slot.profile_id == profile_id {
                match category {
                    ModelErrorCategory::RateLimited => {
                        let secs = retry_after_secs
                            .map(|s| s.min(3600) as i64)
                            .unwrap_or(DEFAULT_RATE_LIMIT_COOLDOWN_SECS);
                        slot.health_state = AccountHealthState::RateLimited;
                        slot.cooldown_until = Some(now + Duration::seconds(secs));
                        slot.last_error = Some(msg);
                    }
                    ModelErrorCategory::AccountQuotaExhausted => {
                        slot.health_state = AccountHealthState::QuotaExhausted;
                        slot.cooldown_until =
                            Some(now + Duration::seconds(DEFAULT_QUOTA_EXHAUSTED_COOLDOWN_SECS));
                        slot.last_error = Some(msg);
                    }
                    ModelErrorCategory::AuthInvalid => {
                        slot.health_state = AccountHealthState::AuthInvalid;
                        slot.cooldown_until = None;
                        slot.last_error = Some(msg);
                    }
                    _ => {
                        slot.last_error = Some(msg);
                    }
                }
                break;
            }
        }
    }

    /// Explicitly mark a slot healthy after re-authentication.
    pub fn mark_reauthenticated(&mut self, provider_id: &str, profile_id: &str) {
        for slot in &mut self.slots {
            if slot.provider_id == provider_id && slot.profile_id == profile_id {
                slot.health_state = AccountHealthState::Healthy;
                slot.cooldown_until = None;
                slot.last_error = None;
                slot.enabled = true;
            }
        }
    }
}

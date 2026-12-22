//! Domain 1 models: Identity, system settings, inference providers, idempotency, presence.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{IdempotencyStatus, PasswordAlgo, SessionSource, SettingsNamespace};
use crate::ids::{SessionId, UserId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct User {
    pub id: UserId,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub email: Option<String>,
    pub account_source: String,
    #[serde(skip_serializing)]
    pub password_hash: Option<String>,
    pub password_algo: PasswordAlgo,
    pub is_shadow: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Session {
    pub id: SessionId,
    pub user_id: UserId,
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub source: SessionSource,
    pub refreshed_at: Option<DateTime<Utc>>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SystemSetting {
    pub namespace: SettingsNamespace,
    pub value: Value,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InferenceProvider {
    pub id: String,
    pub display_name: String,
    pub api_format: String,
    pub base_url: String,
    pub auth_kind: String,
    #[serde(skip_serializing)]
    pub credentials_enc: Option<Vec<u8>>,
    pub models_json: Value,
    pub is_custom: bool,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IdempotencyKey {
    pub scope: String,
    pub key: String,
    pub status: IdempotencyStatus,
    pub request_hash: Option<String>,
    pub response_status: Option<i32>,
    pub response_body: Option<Value>,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotificationPresence {
    pub client_id: String,
    pub user_id: UserId,
    pub platform: String,
    pub channel_id: Option<Uuid>,
    pub client_seq: i64,
    pub active: bool,
    pub expires_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

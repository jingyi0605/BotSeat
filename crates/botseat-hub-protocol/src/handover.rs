//! Two-phase bot handover & ownership authority wire DTOs (`FP-080`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Request sent to Hub `POST /api/v1/internal/handovers/bots/register` on enterprise bot creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegisterBotRequest {
    pub enterprise_id: String,
    pub bot_id: String,
    pub owner_user_id: String,
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
}

/// Response returned by Hub `POST /api/v1/internal/handovers/bots/register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegisterBotResponse {
    pub bot_id: String,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
}

/// Single local bot ownership state reported during startup reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocalBotOwnershipSnapshot {
    pub bot_id: String,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
    pub enterprise_lifecycle: String,
}

/// Request sent to Hub `POST /api/v1/internal/handovers/reconcile-ownership`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileOwnershipRequest {
    pub enterprise_id: String,
    #[serde(default)]
    pub instance_id: Option<String>,
    pub bots: Vec<LocalBotOwnershipSnapshot>,
}

/// Hub authoritative directive for a single reconciled bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReconciledBotAuthority {
    pub bot_id: String,
    pub authoritative_owner_user_id: String,
    pub authoritative_epoch: i32,
    /// `"active"` | `"frozen"` | `"transferred"` | `"revoked"`
    pub authoritative_lifecycle: String,
}

/// Response returned by Hub `POST /api/v1/internal/handovers/reconcile-ownership`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileOwnershipResponse {
    pub reconciled: bool,
    #[serde(default)]
    pub authorities: Vec<ReconciledBotAuthority>,
}

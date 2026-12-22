//! Worker-side model usage event projection (`usage.reported`), non-blocking background
//! auxiliary inference metering (`task_kind = "other"`), and enterprise Hub batch reporting (`FP-066`).

use std::time::Duration;

use botseat_core::enums::{AccountingStatus, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::model_governance::{UsageClassificationInput, classify_usage_task_type};
use botseat_core::models::ModelUsageRecord;
use botseat_db::{DbError, ModelUsageRepo};
use botseat_messaging::post_hub_usage_reports;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use tracing::warn;
use uuid::Uuid;

/// Structured payload emitted by runtime turns (`usage.reported`) for worker projection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportedEvent {
    pub invocation_id: String,
    pub space_mode: SpaceType,
    pub space_id: String,
    pub owner_user_id: String,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub subagent_id: Option<Uuid>,
    pub capability: String,
    #[serde(default)]
    pub run_origin: Option<String>,
    #[serde(default)]
    pub has_routine_origin: bool,
    #[serde(default)]
    pub used_cloud_computer_tool: bool,
    #[serde(default = "default_runtime_engine")]
    pub runtime_engine: String,
    pub adapter_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub accounting_status: AccountingStatus,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub cost_micros: Option<i64>,
    pub created_at: Option<DateTime<Utc>>,
}

fn default_runtime_engine() -> String {
    "native".to_owned()
}

/// Projects `usage.reported` events into `model_usage_records` and flushes pending enterprise reports.
#[derive(Debug, Clone)]
pub struct UsageProjectionService {
    pool: PgPool,
    repo: ModelUsageRepo,
    http: reqwest::Client,
}

impl UsageProjectionService {
    pub fn new(pool: PgPool) -> Self {
        let repo = ModelUsageRepo::new(pool.clone());
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .expect("build usage projection reqwest client");
        Self { pool, repo, http }
    }

    /// Project a `usage.reported` event idempotently, enriching `ownership_epoch` and `run_origin`
    /// from PostgreSQL when available, and normalizing mutually exclusive `task_kind`.
    pub async fn project_usage_event(&self, ev: &UsageReportedEvent) -> Result<bool, DbError> {
        let mut bot_id = ev.bot_id;
        let mut run_origin = ev.run_origin.clone();
        let mut ownership_epoch = 1_i32;

        if let Some(run_id) = ev.run_id
            && let Some(row) =
                sqlx::query("SELECT bot_id, origin, ownership_epoch FROM runs WHERE id = $1")
                    .bind(run_id)
                    .fetch_optional(&self.pool)
                    .await?
        {
            if bot_id.is_none() {
                bot_id = row.try_get("bot_id")?;
            }
            if run_origin.is_none() {
                run_origin = row.try_get("origin")?;
            }
            ownership_epoch = row.try_get("ownership_epoch")?;
        } else if let Some(bid) = bot_id
            && let Some(epoch) =
                sqlx::query_scalar::<_, i32>("SELECT ownership_epoch FROM bots WHERE id = $1")
                    .bind(bid)
                    .fetch_optional(&self.pool)
                    .await?
        {
            ownership_epoch = epoch;
        }

        let task_kind = classify_usage_task_type(&UsageClassificationInput {
            capability: &ev.capability,
            run_origin: run_origin.as_deref(),
            has_routine_origin: ev.has_routine_origin,
            used_cloud_computer_tool: ev.used_cloud_computer_tool,
            has_chat_channel_or_bot: bot_id.is_some(),
        });

        let (provider_id, model_id) = if ev.space_mode == SpaceType::Enterprise {
            ("hub-managed".to_owned(), String::new())
        } else {
            (ev.provider_id.clone(), ev.model_id.clone())
        };

        let record = ModelUsageRecord {
            id: new_uuid_v7(),
            invocation_id: ev.invocation_id.clone(),
            space_mode: ev.space_mode,
            space_id: ev.space_id.clone(),
            owner_user_id: ev.owner_user_id.clone(),
            bot_id,
            ownership_epoch,
            run_id: ev.run_id,
            subagent_id: ev.subagent_id,
            capability: ev.capability.clone(),
            task_kind: task_kind.as_str().to_owned(),
            runtime_engine: if ev.runtime_engine.trim().is_empty() {
                "native".to_owned()
            } else {
                ev.runtime_engine.clone()
            },
            adapter_id: ev.adapter_id.clone(),
            provider_id,
            model_id,
            accounting_status: ev.accounting_status,
            input_tokens: ev.input_tokens,
            output_tokens: ev.output_tokens,
            cache_read_tokens: ev.cache_read_tokens,
            cache_write_tokens: ev.cache_write_tokens,
            reasoning_tokens: ev.reasoning_tokens,
            cost_micros: ev.cost_micros,
            reported_to_hub_at: None,
            created_at: ev.created_at.unwrap_or_else(Utc::now),
        };

        self.repo.record_usage_idempotent(&record).await
    }

    /// Record a background auxiliary inference call (`task_kind = "other"`).
    /// Non-blocking by design (`FP-066` Requirement 7.2): logs structured warning on DB error and NEVER fails caller.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_background_auxiliary_non_blocking(
        &self,
        space_mode: SpaceType,
        space_id: &str,
        owner_user_id: &str,
        capability: &str,
        provider_id: &str,
        model_id: &str,
        input_tokens: Option<i64>,
        output_tokens: Option<i64>,
    ) {
        let status = if input_tokens.is_some() || output_tokens.is_some() {
            AccountingStatus::Known
        } else {
            AccountingStatus::Unknown
        };
        let ev = UsageReportedEvent {
            invocation_id: format!("bg-{}", new_uuid_v7()),
            space_mode,
            space_id: space_id.to_owned(),
            owner_user_id: owner_user_id.to_owned(),
            bot_id: None,
            run_id: None,
            subagent_id: None,
            capability: capability.to_owned(),
            run_origin: Some("background".to_owned()),
            has_routine_origin: false,
            used_cloud_computer_tool: false,
            runtime_engine: "native".to_owned(),
            adapter_id: Some("worker-background".to_owned()),
            provider_id: provider_id.to_owned(),
            model_id: model_id.to_owned(),
            accounting_status: status,
            input_tokens,
            output_tokens,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_micros: None,
            created_at: Some(Utc::now()),
        };
        if let Err(err) = self.project_usage_event(&ev).await {
            warn!(error = %err, capability, "Failed recording background auxiliary model usage; continuing");
        }
    }

    /// Flush unreported enterprise usage records to Hub `POST /api/v1/models/usage-reports`.
    /// Delegates to the single canonical `botseat_messaging::post_hub_usage_reports` implementation.
    pub async fn flush_pending_reports_to_hub(
        &self,
        hub_url: &str,
        hub_instance_token: Option<&str>,
        batch_limit: i64,
    ) -> Result<usize, String> {
        let pending = self
            .repo
            .list_unreported_enterprise_usage(batch_limit)
            .await
            .map_err(|e| e.to_string())?;
        if pending.is_empty() {
            return Ok(0);
        }

        let _ = post_hub_usage_reports(&self.http, hub_url, hub_instance_token, &pending).await?;

        let ids: Vec<String> = pending.into_iter().map(|r| r.invocation_id).collect();
        self.repo
            .mark_reported_to_hub(&ids)
            .await
            .map_err(|e| e.to_string())?;
        Ok(ids.len())
    }
}

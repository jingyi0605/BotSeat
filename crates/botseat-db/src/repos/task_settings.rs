//! Strongly-typed PG17 repository for `03 system_settings(namespace = 'tasks')` (`Spec 005.3`).
//!
//! Preserves unrelated legacy archive keys (e.g. `activity_digests` folded by `legacy_v1.rs`)
//! and atomically advances `context_sessions.compaction_epoch` (stripping stale `prefixFreeze`)
//! whenever `disabledToolIdentifiers` or `graphicalAvailable` changes so the next turn builds
//! a fresh Epoch catalog without ever mutating top-level `tools` mid-turn or mid-epoch.

use botseat_core::enums::SettingsNamespace;
use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_core::subagent::{TaskConfiguration, parse_stored_task_configuration};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::error::DbError;
use crate::events::EventLogRepo;

const TASK_CONFIG_KEYS: &[&str] = &[
    "executorProfiles",
    "defaultExecutorProfile",
    "graphicalAvailable",
    "disabledToolIdentifiers",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveTaskConfigurationOutcome {
    pub configuration: TaskConfiguration,
    pub tool_catalog_changed: bool,
    pub sessions_bumped: u64,
}

#[derive(Debug, Clone)]
pub struct TaskSettingsRepo {
    pool: PgPool,
}

impl TaskSettingsRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Load global `TaskConfiguration` from `system_settings(namespace = 'tasks')`.
    /// Returns `TaskConfiguration::default()` (`{"executorProfiles":[]}`) when unset.
    pub async fn get_task_configuration(&self) -> Result<TaskConfiguration, DbError> {
        let raw: Option<Value> =
            sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1")
                .bind(SettingsNamespace::Tasks.as_str())
                .fetch_optional(&self.pool)
                .await?;
        Ok(raw
            .as_ref()
            .map(parse_stored_task_configuration)
            .unwrap_or_default())
    }

    /// Atomically persist `TaskConfiguration` into `system_settings(namespace = 'tasks')`,
    /// preserving any unrelated legacy keys (e.g., `activity_digests`), advancing
    /// `context_sessions.compaction_epoch` when tool visibility changes, and appending
    /// `settings.tasks.updated` to the commit-ordered event log.
    pub async fn save_task_configuration(
        &self,
        config: &TaskConfiguration,
    ) -> Result<SaveTaskConfigurationOutcome, DbError> {
        let mut tx = self.pool.begin().await?;
        let ns = SettingsNamespace::Tasks.as_str();

        let existing: Option<Value> =
            sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1 FOR UPDATE")
                .bind(ns)
                .fetch_optional(&mut *tx)
                .await?;

        let prev_config = existing
            .as_ref()
            .map(parse_stored_task_configuration)
            .unwrap_or_default();

        let mut merged = existing
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        for key in TASK_CONFIG_KEYS {
            merged.remove(*key);
        }
        let serialized = serde_json::to_value(config).unwrap_or_else(|_| json!({}));
        if let Some(cfg_obj) = serialized.as_object() {
            for (k, v) in cfg_obj {
                merged.insert(k.clone(), v.clone());
            }
        }
        let next_value = Value::Object(merged);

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
        .bind(ns)
        .bind(&next_value)
        .execute(&mut *tx)
        .await?;

        let tool_catalog_changed = prev_config.disabled_tool_set() != config.disabled_tool_set()
            || prev_config.is_graphical_available() != config.is_graphical_available();

        let sessions_bumped = if tool_catalog_changed {
            // Advance compaction_epoch and strip stale `prefixFreeze` so the very next turn starts
            // a clean Epoch with the updated tool catalog while preserving `compactionSummary`,
            // `archiveId`, `throughSequence`, and all `channel_messages`.
            sqlx::query(
                r#"
                UPDATE context_sessions
                SET compaction_epoch = compaction_epoch + 1,
                    prompt_snapshot = CASE
                        WHEN jsonb_typeof(prompt_snapshot) = 'object'
                        THEN prompt_snapshot - 'prefixFreeze'
                        ELSE '{}'::jsonb
                    END,
                    updated_at = now()
                "#,
            )
            .execute(&mut *tx)
            .await?
            .rows_affected()
        } else {
            0
        };

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::SETTINGS_TASKS_UPDATED.to_owned(),
                entity_id: Some("tasks".to_owned()),
                payload: json!({
                    "profileCount": config.executor_profiles.len(),
                    "defaultExecutorProfile": config.default_executor_profile,
                    "graphicalAvailable": config.is_graphical_available(),
                    "disabledToolCount": config.disabled_tool_identifiers.as_ref().map_or(0, Vec::len),
                    "toolCatalogChanged": tool_catalog_changed,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(SaveTaskConfigurationOutcome {
            configuration: config.clone(),
            tool_catalog_changed,
            sessions_bumped,
        })
    }
}

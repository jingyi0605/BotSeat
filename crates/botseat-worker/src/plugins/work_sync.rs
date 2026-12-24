//! Declarative Plugin Work Item Syncer (`FP-074`, Requirement 7):
//! Reduces raw sessions from DSH-WEB / CodexHost into the 7 universal states + 3 attention reasons,
//! folds Bot-initiated sessions via local `plugin_invocations`, and emits `plugin_work.changed` events.

use botseat_core::CoreError;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::PluginWorkItem;
use botseat_db::Spec010PluginRepo;
use botseat_plugins::work_tracking::{
    RawExternalWorkSession, WorkAttribution, reduce_external_work_session,
    should_surface_in_needs_me,
};
use chrono::Utc;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorkSyncReport {
    pub synced: usize,
    pub skipped: usize,
    pub events_emitted: usize,
    pub needs_me_surfaced: usize,
}

pub struct PluginWorkSyncer {
    pool: PgPool,
}

impl PluginWorkSyncer {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Synchronize a batch of raw sessions for `connection_id` into `64 plugin_work_items`,
    /// folding Bot attribution strictly from `63 plugin_invocations` and emitting `plugin_work.changed`.
    #[allow(clippy::too_many_arguments)]
    pub async fn sync_sessions(
        &self,
        connection_id: Uuid,
        plugin_key: &str,
        created_by_tool: Option<&str>,
        bot_subscribed_to_events: bool,
        handover_window_secs: i64,
        raw_sessions: Vec<RawExternalWorkSession>,
    ) -> Result<WorkSyncReport, CoreError> {
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let mut report = WorkSyncReport::default();
        let now = Utc::now();

        for raw in raw_sessions {
            let Some(reduced) = reduce_external_work_session(&raw) else {
                report.skipped += 1;
                continue;
            };

            let bot_attr = if let Some(tool) = created_by_tool {
                let call_hint = raw.extra.get("sourceCallId").and_then(|v| v.as_str());
                repo.find_bot_attribution(connection_id, tool, call_hint)
                    .await
                    .map_err(|e| e.to_core_error())?
            } else {
                None
            };

            let attribution = if bot_attr.is_some() {
                WorkAttribution::Bot
            } else {
                WorkAttribution::External
            };

            let surface = should_surface_in_needs_me(
                reduced.attention,
                reduced.revision,
                0,
                attribution,
                bot_subscribed_to_events,
                0,
                handover_window_secs,
            );
            if surface {
                report.needs_me_surfaced += 1;
            }

            let wi = PluginWorkItem {
                id: new_uuid_v7(),
                connection_id,
                external_id: reduced.external_id.clone(),
                agent_type: reduced.agent_type.clone(),
                bot_id: bot_attr.map(|(b, _)| b),
                state: reduced.state.as_str().to_owned(),
                attention: reduced.attention.map(|a| a.as_str().to_owned()),
                summary: json!({
                    "title": raw.title,
                    "scopeId": raw.scope_id,
                    "workspace": raw.extra.get("workspaceName").and_then(|v| v.as_str()),
                    "detail": raw.extra.get("summary").and_then(|v| v.as_str()),
                    "requestRunId":bot_attr.and_then(|(_,run)|run),
                    "revision": reduced.revision,
                    "attribution": attribution,
                    "needsMeVisible": surface,
                    "agentIconDataUrl": reduced.agent_icon_data_url,
                }),
                updated_at: now,
                created_at: now,
            };

            let (_, changed) = repo
                .upsert_work_item_and_emit_event(&wi, plugin_key, reduced.revision)
                .await
                .map_err(|e| e.to_core_error())?;

            report.synced += 1;
            if changed {
                report.events_emitted += 1;
            }
        }

        Ok(report)
    }
}

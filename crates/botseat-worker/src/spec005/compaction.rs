//! Context compaction orchestration for long conversations with mixed history
//! (`SendToUser` tool messages + `directTextReply` plain replies) (`FP-028`).

use botseat_core::chat::{
    CompactionConfig, CompactionTurnInput, build_compaction_summary, estimate_tokens,
    should_trigger_compaction,
};
use botseat_core::enums::ContextContinuity;
use botseat_core::models::ContextSession;
use botseat_db::{DbError, Spec005ChatRepo};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct CompactionOutcome {
    pub compacted: bool,
    pub session: ContextSession,
    pub estimated_tokens: usize,
}

/// Inspect a channel's full mixed history (`channel_messages`), trigger lossless compaction
/// when estimated tokens reach `cfg.threshold_percent` (50–95%, default 90%), and persist
/// to `context_sessions` + `run_items(kind='compaction')` WITHOUT modifying `channel_messages`.
pub async fn maybe_compact_channel_context(
    pool: &PgPool,
    bot_id: Uuid,
    channel_id: Uuid,
    run_id: Option<Uuid>,
    cfg: CompactionConfig,
    simulate_failure: bool,
) -> Result<CompactionOutcome, DbError> {
    maybe_compact_channel_context_up_to(
        pool,
        bot_id,
        channel_id,
        run_id,
        cfg,
        simulate_failure,
        None,
    )
    .await
}

/// Sequence-bounded variant (`Spec 023` §2.3.1): when `max_sequence` is provided, compaction
/// only summarizes messages at or below `max_sequence` so queued later user turns are never
/// swallowed into an earlier turn's compaction summary.
pub async fn maybe_compact_channel_context_up_to(
    pool: &PgPool,
    bot_id: Uuid,
    channel_id: Uuid,
    run_id: Option<Uuid>,
    cfg: CompactionConfig,
    simulate_failure: bool,
    max_sequence: Option<i64>,
) -> Result<CompactionOutcome, DbError> {
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let scope_id = channel_id.to_string();
    let session = chat_repo
        .get_or_create_context_session(bot_id, "channel", &scope_id)
        .await?;

    let before_seq = max_sequence.map(|s| s.saturating_add(1));
    let messages = chat_repo.list_history(channel_id, before_seq, 200).await?;
    let prev_summary = session
        .prompt_snapshot
        .get("compactionSummary")
        .and_then(Value::as_str);

    let mut total_tokens = prev_summary.map(estimate_tokens).unwrap_or(0);
    let mut turns = Vec::with_capacity(messages.len());
    for m in &messages {
        total_tokens += estimate_tokens(&m.content);
        let delivery_mode = m
            .metadata
            .get("deliveryMode")
            .and_then(Value::as_str)
            .unwrap_or(if m.sender_kind.as_str() == "agent" {
                "direct_text_reply"
            } else {
                "channel"
            })
            .to_owned();
        turns.push(CompactionTurnInput {
            sequence: m.sequence,
            sender: m.sender_kind.as_str().to_owned(),
            delivery_mode,
            content: m.content.clone(),
        });
    }

    if !should_trigger_compaction(total_tokens, cfg) {
        return Ok(CompactionOutcome {
            compacted: false,
            session,
            estimated_tokens: total_tokens,
        });
    }

    // Failure safety (`Spec 005` §3.4): preserve previous compaction_epoch and session state untouched
    if simulate_failure {
        return Err(DbError::Core(botseat_core::CoreError::unavailable(
            "compaction_model_timeout",
            "Simulated compaction model failure; prior epoch preserved intact",
        )));
    }

    let next_epoch = session.compaction_epoch + 1;
    let entry = build_compaction_summary(prev_summary, &turns, next_epoch, Utc::now());
    let prompt_snapshot = json!({
        "compactionEpoch": next_epoch,
        "archiveId": entry.archive_id,
        "compactionSummary": entry.summary,
        "throughSequence": entry.through_sequence,
    });

    let updated = chat_repo
        .record_compaction(
            session.id,
            run_id,
            &entry,
            &prompt_snapshot,
            ContextContinuity::Attached,
        )
        .await?;

    Ok(CompactionOutcome {
        compacted: true,
        session: updated,
        estimated_tokens: total_tokens,
    })
}

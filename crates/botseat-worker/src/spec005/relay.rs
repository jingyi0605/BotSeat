//! Group relay & coordinated delegation execution, scoped `bot_run_leases(bot_id, scope)` fencing
//! with periodic lease heartbeat renewal, real `runs` lifecycle tracking, bot provisioning retry
//! completion, and subagent job handling (`FP-026`, `FP-033`, `FP-034`, `FP-035`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::{BotTaskStatus, ChannelDeliveryStatus, ChannelKind, JobQueueName};
use botseat_core::event_topics;
use botseat_core::group::BotLeaseScope;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{EnqueueJob, JobRecord, NewEvent, Subagent};
use botseat_core::voice::{VOICE_DIGEST_SILENT_SOURCE, apply_voice_digest_isolation};
use botseat_db::{
    DbError, EventLogRepo, JobQueueRepo, RuntimeRepo, Spec005BotRepo, Spec005GroupRepo, Spec023Repo,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::runtime::JobHandler;
use crate::spec005::curation::run_curation_for_bot;
use crate::spec005::executor::{
    BotRunExecutor, BotTurnOutcome, BotTurnRequest, SubagentTurnRequest, build_running_run,
    spawn_lease_heartbeat, spawn_lease_heartbeat_fenced,
};
use crate::spec005::introduction;
use crate::voice::{
    GroupVoiceSettlementNotifier, HttpGroupVoiceSettlementNotifier, HttpVoiceReplyReadyNotifier,
    VoiceReplyReadyNotifier, build_group_voice_prompt_hint, resolve_group_voice_round_context,
    settle_group_voice_delivery,
};

const FOREGROUND_LEASE_SECS: i64 = 60;
const LEASE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Drop the native model/tool future promptly when another process cancels the run
/// OR when the worker's lease heartbeat detects lost lease ownership.
async fn execute_until_cancelled(
    pool: &PgPool,
    run_id: Uuid,
    lease_cancel: Option<CancellationToken>,
    turn: impl Future<Output = Result<BotTurnOutcome, DbError>>,
) -> Result<Option<BotTurnOutcome>, DbError> {
    let cancelled = async {
        loop {
            tokio::select! {
                _ = async {
                    if let Some(ref tok) = lease_cancel {
                        tok.cancelled().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => return,
                _ = tokio::time::sleep(Duration::from_millis(200)) => {
                    if let Ok(Some(true)) =
                        sqlx::query_scalar::<_, bool>("SELECT status = 'cancelled' FROM runs WHERE id = $1")
                            .bind(run_id)
                            .fetch_optional(pool)
                            .await
                    {
                        return;
                    }
                }
            }
        }
    };
    let result = tokio::select! {
        _ = cancelled => return Ok(None),
        result = turn => result,
    };
    if lease_cancel
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        return Ok(None);
    }
    let (status, summary, error) = match &result {
        Ok(outcome) => ("completed", outcome.result_summary.clone(), None),
        Err(err) => ("failed", None, Some(err.to_string())),
    };
    if !RuntimeRepo::new(pool.clone())
        .update_run_status(run_id, status, summary, error.as_deref())
        .await?
    {
        return Ok(None);
    }
    result.map(Some)
}

pub struct BotWakeQueueHandler {
    pool: PgPool,
    worker_id: String,
    executor: Option<Arc<dyn BotRunExecutor>>,
    voice_settlement: Option<Arc<dyn GroupVoiceSettlementNotifier>>,
    voice_reply_notifier: Option<Arc<dyn VoiceReplyReadyNotifier>>,
    voice_callback_url: Option<String>,
    voice_callback_token: Option<String>,
    external_outbound_transport: Option<Arc<dyn crate::plugins::OutboundTransport>>,
    project_reply_relay: Option<Arc<dyn ProjectReplyRelay>>,
}

/// Relay hook forwarding a primary bot's completed reply in a local project-space channel
/// to Hub `POST /api/v1/projects/{id}/messages` (`Hub Spec 014` §2.3.3).
#[async_trait]
pub trait ProjectReplyRelay: Send + Sync {
    async fn relay_primary_bot_reply(
        &self,
        project_id: &str,
        bot_id: Uuid,
        channel_id: Uuid,
        local_message_id: Option<Uuid>,
        run_id: Uuid,
        content: &str,
    ) -> Result<(), String>;
}

/// Default HTTP relay calling local `botseat-server` `POST /api/internal/enterprise/projects/{id}/relay-reply`.
#[derive(Debug, Clone)]
pub struct HttpProjectReplyRelay {
    internal_server_url: String,
    control_token: Option<String>,
    http: reqwest::Client,
}

impl HttpProjectReplyRelay {
    pub fn new(internal_server_url: String, control_token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            internal_server_url,
            control_token,
            http,
        }
    }
}

#[async_trait]
impl ProjectReplyRelay for HttpProjectReplyRelay {
    async fn relay_primary_bot_reply(
        &self,
        project_id: &str,
        bot_id: Uuid,
        channel_id: Uuid,
        local_message_id: Option<Uuid>,
        run_id: Uuid,
        content: &str,
    ) -> Result<(), String> {
        let base = self.internal_server_url.trim_end_matches('/');
        let url = format!("{base}/api/internal/enterprise/projects/{project_id}/relay-reply");
        let client_request_id = match local_message_id {
            Some(mid) => format!("run:{run_id}:{mid}"),
            None => format!("run:{run_id}"),
        };
        let mut req = self.http.post(&url).json(&json!({
            "botId": bot_id,
            "channelId": channel_id,
            "localMessageId": local_message_id,
            "runId": run_id,
            "content": content,
            "clientRequestId": client_request_id,
        }));
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("project reply relay HTTP error: {e}"))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            Err(format!("project reply relay HTTP {status}: {text}"))
        }
    }
}

impl BotWakeQueueHandler {
    pub fn new(pool: PgPool, worker_id: String, executor: Option<Arc<dyn BotRunExecutor>>) -> Self {
        Self {
            pool,
            worker_id,
            executor,
            voice_settlement: None,
            voice_reply_notifier: None,
            voice_callback_url: None,
            voice_callback_token: None,
            external_outbound_transport: None,
            project_reply_relay: None,
        }
    }

    pub fn with_project_reply_relay(mut self, relay: Arc<dyn ProjectReplyRelay>) -> Self {
        self.project_reply_relay = Some(relay);
        self
    }

    pub fn with_external_outbound_transport(
        mut self,
        transport: Arc<dyn crate::plugins::OutboundTransport>,
    ) -> Self {
        self.external_outbound_transport = Some(transport);
        self
    }

    pub fn with_voice_settlement_notifier(
        mut self,
        notifier: Arc<dyn GroupVoiceSettlementNotifier>,
    ) -> Self {
        self.voice_settlement = Some(notifier);
        self
    }

    pub fn with_voice_reply_notifier(mut self, notifier: Arc<dyn VoiceReplyReadyNotifier>) -> Self {
        self.voice_reply_notifier = Some(notifier);
        self
    }

    pub fn with_voice_callback_target(
        mut self,
        callback_url: String,
        callback_token: Option<String>,
    ) -> Self {
        self.voice_callback_url = Some(callback_url);
        self.voice_callback_token = callback_token;
        self
    }

    fn require_executor(&self) -> Result<&Arc<dyn BotRunExecutor>, DbError> {
        self.executor.as_ref().ok_or_else(|| {
            DbError::Core(CoreError::unavailable(
                "bot_run_executor_unconfigured",
                "BotRunExecutor is not configured yet; deferring job for retry without fabricating completion",
            ))
        })
    }

    /// Process a queued `channel_round` by iterating its pending `channel_deliveries`
    /// while holding each bot's `foreground` lease (`bot_run_leases(bot_id, 'foreground')`),
    /// creating real `runs` rows and renewing leases while the injected `BotRunExecutor` runs.
    pub async fn process_channel_round(&self, round_id: Uuid) -> Result<usize, DbError> {
        let executor = self.require_executor()?;

        let round_row = sqlx::query("SELECT channel_id FROM channel_rounds WHERE id = $1")
            .bind(round_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(round_row) = round_row else {
            return Ok(0);
        };
        let channel_id: Uuid = round_row.try_get("channel_id")?;

        let deliveries = sqlx::query(
            r#"
            SELECT id, bot_id
            FROM channel_deliveries
            WHERE round_id = $1 AND status IN ('pending', 'queued')
            ORDER BY ordinal ASC
            "#,
        )
        .bind(round_id)
        .fetch_all(&self.pool)
        .await?;

        sqlx::query(
            "UPDATE channel_rounds SET status = 'running', updated_at = now() WHERE id = $1 AND status = 'queued'",
        )
        .bind(round_id)
        .execute(&self.pool)
        .await?;

        let runtime_repo = RuntimeRepo::new(self.pool.clone());
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let group_repo = Spec005GroupRepo::new(self.pool.clone());
        let voice_ctx = resolve_group_voice_round_context(&self.pool, round_id).await?;
        let mut completed = 0usize;

        for row in deliveries {
            let delivery_id: Uuid = row.try_get("id")?;
            let bot_id: Uuid = row.try_get("bot_id")?;
            let run_id = new_uuid_v7();
            let scope = BotLeaseScope::Foreground.as_scope_key();

            let Some(lease) = runtime_repo
                .acquire_bot_lease(
                    bot_id,
                    &scope,
                    run_id,
                    &self.worker_id,
                    FOREGROUND_LEASE_SECS,
                )
                .await?
            else {
                // Bot foreground scope is busy; let retry requeue cleanly
                return Err(DbError::Core(CoreError::unavailable(
                    "bot_foreground_busy",
                    format!("Bot {bot_id} foreground lease is currently held"),
                )));
            };

            let ownership_epoch = bot_repo
                .get_bot(bot_id)
                .await?
                .map(|b| b.ownership_epoch)
                .unwrap_or(1);

            let run = build_running_run(
                run_id,
                bot_id,
                ownership_epoch,
                "group",
                Some(channel_id),
                Some(delivery_id),
                None,
            );
            let claim = runtime_repo.claim_delivery(delivery_id, &run).await;
            if !matches!(claim, Ok(true)) {
                let _ = runtime_repo
                    .release_bot_lease(bot_id, &scope, lease.lease_token)
                    .await;
                claim?;
                break;
            }

            let hb_stop = CancellationToken::new();
            let hb_task = spawn_lease_heartbeat(
                self.pool.clone(),
                bot_id,
                scope.clone(),
                lease.lease_token,
                FOREGROUND_LEASE_SECS,
                LEASE_HEARTBEAT_INTERVAL,
                hb_stop.clone(),
            );

            let mut turn_payload = json!({
                "kind": "channel_round",
                "roundId": round_id,
                "deliveryId": delivery_id,
            });
            if let Some(ref vctx) = voice_ctx
                && let Some(obj) = turn_payload.as_object_mut()
                && let Some(hint_map) = build_group_voice_prompt_hint(vctx, bot_id).as_object()
            {
                for (k, v) in hint_map {
                    obj.insert(k.clone(), v.clone());
                }
                if let Some(ref cb_url) = self.voice_callback_url {
                    obj.entry("voiceCallbackUrl".to_owned())
                        .or_insert_with(|| json!(cb_url));
                }
                if let Some(ref cb_tok) = self.voice_callback_token {
                    obj.entry("voiceCallbackToken".to_owned())
                        .or_insert_with(|| json!(cb_tok));
                }
            }

            let trigger_project_id: Option<String> = sqlx::query_scalar(
                r#"
                SELECT m.metadata->>'projectId'
                FROM channel_rounds r
                JOIN channel_messages m ON m.id = r.trigger_message_id
                WHERE r.id = $1
                "#,
            )
            .bind(round_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .filter(|s: &String| !s.trim().is_empty());
            if let Some(pid) = trigger_project_id
                && let Some(obj) = turn_payload.as_object_mut()
            {
                obj.insert("projectId".to_owned(), json!(pid));
            }

            let exec_res = execute_until_cancelled(
                &self.pool,
                run_id,
                None,
                executor.execute_bot_turn(BotTurnRequest {
                    run_id,
                    bot_id,
                    channel_id,
                    origin: "group".to_owned(),
                    delivery_id: Some(delivery_id),
                    user_message_id: None,
                    payload: turn_payload,
                }),
            )
            .await;

            hb_stop.cancel();
            let _ = hb_task.await;

            match exec_res {
                Ok(None) => {
                    executor.purge_run_secure_fill(bot_id, run_id).await;
                    executor
                        .retract_reply_preview(channel_id, bot_id, run_id, "group", "stopped")
                        .await;
                    let _ = runtime_repo
                        .release_bot_lease(bot_id, &scope, lease.lease_token)
                        .await;
                    break;
                }
                Ok(Some(outcome)) => {
                    let result_summary = outcome.result_summary;
                    // Complete delivery (also evaluates coordinated unreported-subtask auto-block & barrier)
                    let _ = group_repo
                        .complete_delivery(delivery_id, ChannelDeliveryStatus::Completed, None)
                        .await?;
                    if let Some(ref vctx) = voice_ctx {
                        // Resolve optional custom callback target stored on root message metadata.voice
                        let custom_settlement: Option<Arc<dyn GroupVoiceSettlementNotifier>> =
                            sqlx::query_scalar::<_, Value>(
                                "SELECT metadata FROM channel_messages WHERE id = $1",
                            )
                            .bind(vctx.root_message_id)
                            .fetch_optional(&self.pool)
                            .await?
                            .and_then(|meta| {
                                let cb = meta
                                    .get("voice")
                                    .and_then(|v| {
                                        v.get("callbackUrl").or_else(|| v.get("voiceCallbackUrl"))
                                    })
                                    .and_then(Value::as_str)?
                                    .to_owned();
                                let tok = meta
                                    .get("voice")
                                    .and_then(|v| {
                                        v.get("callbackToken")
                                            .or_else(|| v.get("voiceCallbackToken"))
                                    })
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .or_else(|| self.voice_callback_token.clone());
                                Some(Arc::new(HttpGroupVoiceSettlementNotifier::new(cb, tok))
                                    as Arc<dyn GroupVoiceSettlementNotifier>)
                            });
                        let settlement_notifier = custom_settlement
                            .as_ref()
                            .or(self.voice_settlement.as_ref());

                        // Look up any SendToUser message published by this run
                        let pub_row = sqlx::query(
                            "SELECT id, client_id, content FROM channel_messages WHERE source_run_id = $1 ORDER BY created_at DESC LIMIT 1",
                        )
                        .bind(run_id)
                        .fetch_optional(&self.pool)
                        .await?;
                        let (send_called, published_msg) = match pub_row {
                            Some(r) => {
                                let mid: Uuid = r.try_get("id")?;
                                let cid: String = r
                                    .try_get::<Option<String>, _>("client_id")?
                                    .unwrap_or_else(|| format!("msg:{mid}"));
                                let content: String = r.try_get("content")?;
                                (true, Some((mid, cid, content)))
                            }
                            None => (false, None),
                        };
                        let fallback_text = extract_agent_reply_text(result_summary.as_ref());
                        let _ = settle_group_voice_delivery(
                            &self.pool,
                            vctx,
                            bot_id,
                            run_id,
                            true,
                            send_called,
                            published_msg,
                            fallback_text,
                            settlement_notifier,
                        )
                        .await?;
                    }
                    let _ = runtime_repo
                        .release_bot_lease(bot_id, &scope, lease.lease_token)
                        .await?;
                    completed += 1;
                }
                Err(err) => {
                    let err_msg = err.to_string();
                    let _ = group_repo
                        .complete_delivery(
                            delivery_id,
                            ChannelDeliveryStatus::Failed,
                            Some(&err_msg),
                        )
                        .await;
                    let _ = runtime_repo
                        .release_bot_lease(bot_id, &scope, lease.lease_token)
                        .await;
                    return Err(err);
                }
            }
        }

        Ok(completed)
    }

    /// Resolve the session-level foreground lease scope for `channel_id`:
    /// primary DM (`bot_dm`) preserves `"foreground"`, temporary sessions (`bot_side_chat`)
    /// use `"side-chat:{channel_id}"`.
    async fn resolve_session_lease_scope(&self, channel_id: Uuid) -> Result<String, DbError> {
        let kind_str: Option<String> =
            sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
                .bind(channel_id)
                .fetch_optional(&self.pool)
                .await?;
        let kind = kind_str
            .as_deref()
            .and_then(|s| s.parse::<ChannelKind>().ok())
            .unwrap_or(ChannelKind::BotDm);
        Ok(BotLeaseScope::for_channel(kind, channel_id).as_scope_key())
    }

    /// Check whether an earlier `user_turn` wake for `channel_id` (lower `channel_messages.sequence`)
    /// is still queued or running in `job_queue`. Guarantees strict FIFO processing per channel.
    async fn has_earlier_pending_user_turn(
        &self,
        channel_id: Uuid,
        message_id: Uuid,
    ) -> Result<bool, DbError> {
        let exists: bool = sqlx::query_scalar(
            r#"
            WITH target_msg AS (
                SELECT sequence FROM channel_messages WHERE channel_id = $1 AND id = $2
            )
            SELECT EXISTS(
                SELECT 1
                FROM job_queue jq
                JOIN channel_messages m
                  ON m.channel_id = $1
                 AND m.id::text = jq.payload->>'messageId'
                CROSS JOIN target_msg tm
                WHERE jq.queue_name = 'bot-wake'
                  AND jq.status IN ('queued', 'running')
                  AND jq.payload->>'kind' = 'user_turn'
                  AND jq.payload->>'channelId' = $3
                  AND m.sequence < tm.sequence
            )
            "#,
        )
        .bind(channel_id)
        .bind(message_id)
        .bind(channel_id.to_string())
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Process a direct foreground DM or temporary-session turn (`user_turn` or interactive callback).
    pub async fn process_direct_bot_turn(
        &self,
        bot_id: Uuid,
        channel_id: Uuid,
        user_message_id: Option<Uuid>,
        payload: Value,
    ) -> Result<Uuid, DbError> {
        let scope = self.resolve_session_lease_scope(channel_id).await?;
        self.process_scoped_bot_turn(bot_id, channel_id, user_message_id, scope, "user", payload)
            .await
    }

    /// Process a bot turn under an explicit lease scope (`foreground`, `side-chat:<id>`,
    /// `voice-digest:<id>`, `voice-bg:<id>`). For foreground `user_turn`s with `voiceSessionId`,
    /// notifies Server `/api/internal/voice/reply-ready` so active voice calls speak the reply automatically (`P0-3`).
    pub async fn process_scoped_bot_turn(
        &self,
        bot_id: Uuid,
        channel_id: Uuid,
        user_message_id: Option<Uuid>,
        scope: String,
        origin: &str,
        payload: Value,
    ) -> Result<Uuid, DbError> {
        let executor = self.require_executor()?;
        let runtime_repo = RuntimeRepo::new(self.pool.clone());
        let bot_repo = Spec005BotRepo::new(self.pool.clone());

        // Guard channel writability (never run against deleting or archived temporary sessions)
        let ch_state = sqlx::query(
            "SELECT archived_at, metadata->'sideChat'->>'deletingAt' AS deleting_at FROM channels WHERE id = $1",
        )
        .bind(channel_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(ch_row) = ch_state else {
            return Ok(Uuid::nil());
        };
        let ch_archived: Option<chrono::DateTime<chrono::Utc>> = ch_row.try_get("archived_at")?;
        let ch_deleting: Option<String> = ch_row.try_get("deleting_at")?;
        if ch_archived.is_some() || ch_deleting.is_some() {
            return Ok(Uuid::nil());
        }

        // Idempotent retry + stale failed-run detach for any turn bound to `user_message_id`
        // (`runs.user_message_id` has a UNIQUE constraint across all origins, including
        // `user` and `enterprise_project`).
        if let Some(umid) = user_message_id {
            if let Some(existing_run) =
                sqlx::query("SELECT id, status FROM runs WHERE user_message_id = $1 LIMIT 1")
                    .bind(umid)
                    .fetch_optional(&self.pool)
                    .await?
            {
                let existing_id: Uuid = existing_run.try_get("id")?;
                let existing_status: String = existing_run.try_get("status")?;
                if existing_status == "completed" {
                    return Ok(existing_id);
                }
                if existing_status == "running" {
                    return Err(DbError::Core(CoreError::unavailable(
                        "bot_foreground_busy",
                        format!("Run {existing_id} for message {umid} is already running"),
                    )));
                }
                // Prior attempt failed/interrupted; detach user_message_id from dead row so retry can proceed cleanly.
                sqlx::query("UPDATE runs SET user_message_id = NULL WHERE id = $1")
                    .bind(existing_id)
                    .execute(&self.pool)
                    .await?;
            }

            // Strict FIFO per-channel ordering for `user_turn` (`Spec 023` §2.3.1)
            if origin == "user" && self.has_earlier_pending_user_turn(channel_id, umid).await? {
                return Err(DbError::Core(CoreError::unavailable(
                    "channel_turn_ordered_wait",
                    format!(
                        "Earlier user_turn message is still pending in channel {channel_id}; deferring {umid}"
                    ),
                )));
            }
        }

        let run_id = new_uuid_v7();

        let Some(lease) = runtime_repo
            .acquire_bot_lease(
                bot_id,
                &scope,
                run_id,
                &self.worker_id,
                FOREGROUND_LEASE_SECS,
            )
            .await?
        else {
            return Err(DbError::Core(CoreError::unavailable(
                "bot_foreground_busy",
                format!("Bot {bot_id} lease scope '{scope}' is currently held"),
            )));
        };

        // Re-check FIFO ordering INSIDE the held channel lease to eliminate concurrent claim races
        if origin == "user"
            && let Some(umid) = user_message_id
            && self.has_earlier_pending_user_turn(channel_id, umid).await?
        {
            let _ = runtime_repo
                .release_bot_lease(bot_id, &scope, lease.lease_token)
                .await;
            return Err(DbError::Core(CoreError::unavailable(
                "channel_turn_ordered_wait",
                format!(
                    "Earlier user_turn message claimed concurrently in channel {channel_id}; deferring {umid}"
                ),
            )));
        }

        let ownership_epoch = bot_repo
            .get_bot(bot_id)
            .await?
            .map(|b| b.ownership_epoch)
            .unwrap_or(1);

        let run = build_running_run(
            run_id,
            bot_id,
            ownership_epoch,
            origin,
            Some(channel_id),
            None,
            user_message_id,
        );
        if let Err(err) = runtime_repo.insert_run(&run).await {
            let _ = runtime_repo
                .release_bot_lease(bot_id, &scope, lease.lease_token)
                .await;
            return Err(err);
        }

        let hb_stop = CancellationToken::new();
        let lease_lost = Arc::new(AtomicBool::new(false));
        let lease_cancel = CancellationToken::new();
        let hb_task = spawn_lease_heartbeat_fenced(
            self.pool.clone(),
            bot_id,
            scope.clone(),
            lease.lease_token,
            FOREGROUND_LEASE_SECS,
            LEASE_HEARTBEAT_INTERVAL,
            hb_stop.clone(),
            Some(Arc::clone(&lease_lost)),
            Some(lease_cancel.clone()),
        );

        let voice_session_id = payload
            .get("voiceSessionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let voice_turn_id = payload
            .get("voiceTurnId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let payload_voice_cb_url = payload
            .get("voiceCallbackUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let payload_voice_cb_token = payload
            .get("voiceCallbackToken")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.voice_callback_token.clone());
        let is_silent_digest = payload
            .get("requestSource")
            .and_then(Value::as_str)
            .is_some_and(|s| s == VOICE_DIGEST_SILENT_SOURCE);
        let external_reply_target = if origin == "external_inbound_wake" {
            let conn_id = payload
                .get("connectionId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let map_id = payload
                .get("mappingId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let peer_id = payload
                .get("peerId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let platform = payload
                .get("platform")
                .and_then(Value::as_str)
                .unwrap_or("external")
                .to_owned();
            match (conn_id, map_id, peer_id) {
                (Some(cid), Some(mid), Some(pid)) => Some((cid, mid, pid, platform)),
                _ => None,
            }
        } else {
            None
        };

        let project_reply_id = if origin == "enterprise_project" {
            payload
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            None
        };

        let exec_res = execute_until_cancelled(
            &self.pool,
            run_id,
            Some(lease_cancel.clone()),
            executor.execute_bot_turn(BotTurnRequest {
                run_id,
                bot_id,
                channel_id,
                origin: origin.to_owned(),
                delivery_id: None,
                user_message_id,
                payload,
            }),
        )
        .await;

        hb_stop.cancel();
        let _ = hb_task.await;

        match exec_res {
            Ok(None) => {
                executor.purge_run_secure_fill(bot_id, run_id).await;
                executor
                    .retract_reply_preview(channel_id, bot_id, run_id, origin, "stopped")
                    .await;
                let _ = runtime_repo
                    .release_bot_lease(bot_id, &scope, lease.lease_token)
                    .await;
                let _ = JobQueueRepo::new(self.pool.clone())
                    .notify_queue(JobQueueName::BotWake)
                    .await;
                Ok(run_id)
            }
            Ok(Some(outcome)) => {
                let result_summary = outcome.result_summary;
                let _ = runtime_repo
                    .release_bot_lease(bot_id, &scope, lease.lease_token)
                    .await?;
                let _ = JobQueueRepo::new(self.pool.clone())
                    .notify_queue(JobQueueName::BotWake)
                    .await;

                // Single-chat voice auto-TTS callback (`P0-3`): NEVER fires for silent digest!
                let override_notifier: Option<Arc<dyn VoiceReplyReadyNotifier>> =
                    payload_voice_cb_url.map(|url| {
                        Arc::new(HttpVoiceReplyReadyNotifier::new(
                            url,
                            payload_voice_cb_token,
                        )) as Arc<dyn VoiceReplyReadyNotifier>
                    });
                let effective_reply_notifier = override_notifier
                    .as_ref()
                    .or(self.voice_reply_notifier.as_ref());
                if !is_silent_digest
                    && origin == "user"
                    && let Some(notifier) = effective_reply_notifier
                {
                    let pub_row = sqlx::query(
                        "SELECT id, content FROM channel_messages WHERE source_run_id = $1 AND sender_kind = 'agent' ORDER BY created_at DESC LIMIT 1",
                    )
                    .bind(run_id)
                    .fetch_optional(&self.pool)
                    .await?;
                    let (msg_id_opt, text_opt) = match pub_row {
                        Some(r) => (
                            Some(r.try_get::<Uuid, _>("id")?.to_string()),
                            Some(r.try_get::<String, _>("content")?),
                        ),
                        None => (
                            None,
                            extract_agent_reply_text(result_summary.as_ref()).map(str::to_owned),
                        ),
                    };
                    if let Some(reply_text) = text_opt.filter(|t| !t.trim().is_empty()) {
                        let msg_id = msg_id_opt.unwrap_or_else(|| new_uuid_v7().to_string());
                        notifier
                            .on_reply_ready_with_run(
                                voice_session_id,
                                channel_id,
                                bot_id,
                                voice_turn_id.as_deref(),
                                Some(run_id),
                                &msg_id,
                                &reply_text,
                            )
                            .await;
                    }
                }

                // External messaging auto-reply delivery (e.g. WeChat / Feishu / DingTalk):
                // automatically deliver the Bot's final reply back to the originating external peer.
                if let Some((ext_conn_id, ext_mapping_id, ext_peer_id, ext_platform)) =
                    external_reply_target
                    && let Some(transport) = self.external_outbound_transport.as_ref()
                {
                    let pub_row = sqlx::query(
                        "SELECT id, content FROM channel_messages WHERE source_run_id = $1 AND sender_kind = 'agent' ORDER BY created_at DESC LIMIT 1",
                    )
                    .bind(run_id)
                    .fetch_optional(&self.pool)
                    .await?;
                    let (msg_uuid_opt, text_opt) = match pub_row {
                        Some(r) => (
                            Some(r.try_get::<Uuid, _>("id")?),
                            Some(r.try_get::<String, _>("content")?),
                        ),
                        None => (
                            None,
                            extract_agent_reply_text(result_summary.as_ref()).map(str::to_owned),
                        ),
                    };
                    if let Some(reply_text) = text_opt.filter(|t| !t.trim().is_empty()) {
                        let del_svc = crate::plugins::ExternalDeliveryService::new(
                            self.pool.clone(),
                            self.worker_id.clone(),
                        );
                        let delivery_key = format!("ext-reply:{run_id}");
                        match del_svc
                            .send_once(
                                ext_conn_id,
                                ext_mapping_id,
                                &ext_peer_id,
                                &delivery_key,
                                msg_uuid_opt,
                                json!({ "text": reply_text }),
                                transport.as_ref(),
                            )
                            .await
                        {
                            Ok(delivery) => {
                                if let Some(mid) = msg_uuid_opt {
                                    let status_str = delivery.status.as_str();
                                    let del_meta = json!({
                                        "id": delivery.id,
                                        "platform": ext_platform,
                                        "status": status_str,
                                        "error": delivery.last_error,
                                    });
                                    let _ = sqlx::query(
                                        r#"
                                        UPDATE channel_messages
                                        SET metadata = jsonb_set(
                                                COALESCE(metadata, '{}'::jsonb),
                                                '{externalDelivery}',
                                                $2::jsonb,
                                                true
                                            ),
                                            updated_at = now()
                                        WHERE id = $1
                                        "#,
                                    )
                                    .bind(mid)
                                    .bind(&del_meta)
                                    .execute(&self.pool)
                                    .await;
                                    if let Ok(mut tx) = self.pool.begin().await {
                                        let _ = EventLogRepo::append_in_tx(
                                            &mut tx,
                                            &NewEvent {
                                                topic: event_topics::CHANNEL_MESSAGE_UPDATED
                                                    .to_owned(),
                                                entity_id: Some(mid.to_string()),
                                                payload: json!({
                                                    "channelId": channel_id,
                                                    "messageId": mid,
                                                    "externalDelivery": del_meta,
                                                }),
                                            },
                                        )
                                        .await;
                                        let _ = tx.commit().await;
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(
                                    run_id = %run_id,
                                    connection_id = %ext_conn_id,
                                    platform = %ext_platform,
                                    error = %err,
                                    "Failed delivering Bot reply back to external messaging peer"
                                );
                            }
                        }
                    }
                }

                // Enterprise Project Space primary-bot reply relay (`Hub Spec 014` §2.3.3):
                // forward the primary bot's non-empty text reply to Hub `POST /api/v1/projects/{id}/messages`.
                if origin == "enterprise_project" {
                    let effective_project_id = match project_reply_id {
                        Some(pid) => Some(pid),
                        None => sqlx::query_scalar::<_, Option<String>>(
                            "SELECT project_id FROM enterprise_channel_bindings WHERE channel_id = $1 LIMIT 1",
                        )
                        .bind(channel_id)
                        .fetch_optional(&self.pool)
                        .await
                        .ok()
                        .flatten()
                        .flatten(),
                    };
                    let relay_impl: Option<Arc<dyn ProjectReplyRelay>> =
                        self.project_reply_relay.clone().or_else(|| {
                            self.voice_callback_url.as_ref().map(|url| {
                                Arc::new(HttpProjectReplyRelay::new(
                                    url.clone(),
                                    self.voice_callback_token.clone(),
                                )) as Arc<dyn ProjectReplyRelay>
                            })
                        });
                    if let (Some(pid), Some(relay)) = (effective_project_id, relay_impl) {
                        let pub_row = sqlx::query(
                            "SELECT id, content FROM channel_messages WHERE source_run_id = $1 AND sender_kind = 'agent' ORDER BY created_at DESC LIMIT 1",
                        )
                        .bind(run_id)
                        .fetch_optional(&self.pool)
                        .await?;
                        let (msg_uuid_opt, text_opt) = match pub_row {
                            Some(r) => (
                                Some(r.try_get::<Uuid, _>("id")?),
                                Some(r.try_get::<String, _>("content")?),
                            ),
                            None => (
                                None,
                                extract_agent_reply_text(result_summary.as_ref())
                                    .map(str::to_owned),
                            ),
                        };
                        if let Some(reply_text) = text_opt
                            .map(|t| t.trim().to_owned())
                            .filter(|t| !t.is_empty() && t != "(pass)")
                            && let Err(err) = relay
                                .relay_primary_bot_reply(
                                    &pid,
                                    bot_id,
                                    channel_id,
                                    msg_uuid_opt,
                                    run_id,
                                    &reply_text,
                                )
                                .await
                        {
                            tracing::warn!(
                                run_id = %run_id,
                                project_id = %pid,
                                bot_id = %bot_id,
                                error = %err,
                                "Failed relaying primary bot reply to Hub project space (fail-closed)"
                            );
                        }
                    }
                }
                Ok(run_id)
            }
            Err(err) => {
                let _ = runtime_repo
                    .release_bot_lease(bot_id, &scope, lease.lease_token)
                    .await;
                Err(err)
            }
        }
    }

    pub async fn process_subagent_job(&self, subagent_id: Uuid) -> Result<(), DbError> {
        let executor = self.require_executor()?;
        let group_repo = Spec005GroupRepo::new(self.pool.clone());
        let Some(sub) = group_repo.get_subagent(subagent_id).await? else {
            return Ok(());
        };
        if !matches!(sub.status.as_str(), "queued" | "running") {
            return Ok(());
        }

        let runtime_repo = RuntimeRepo::new(self.pool.clone());
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let spec023 = Spec023Repo::new(self.pool.clone());
        let linked_task = if let Some(tid) = sub.task_id {
            spec023.get_task(tid).await?
        } else {
            None
        };
        if let Some(ref task) = linked_task
            && (task.status == BotTaskStatus::Cancelled
                || sub.task_generation.is_some_and(|g| g != task.generation))
        {
            return Ok(());
        }
        let run_id = new_uuid_v7();
        let scope = BotLeaseScope::Subagent(subagent_id).as_scope_key();

        let Some(lease) = runtime_repo
            .acquire_bot_lease(
                sub.parent_bot_id,
                &scope,
                run_id,
                &self.worker_id,
                FOREGROUND_LEASE_SECS,
            )
            .await?
        else {
            return Err(DbError::Core(CoreError::unavailable(
                "subagent_lease_busy",
                format!("Subagent {subagent_id} lease is currently held"),
            )));
        };

        let ownership_epoch = bot_repo
            .get_bot(sub.parent_bot_id)
            .await?
            .map(|b| b.ownership_epoch)
            .unwrap_or(1);
        let run = build_running_run(
            run_id,
            sub.parent_bot_id,
            ownership_epoch,
            "subagent",
            sub.parent_channel_id,
            None,
            None,
        );
        if let Err(err) = runtime_repo.insert_run(&run).await {
            let _ = runtime_repo
                .release_bot_lease(sub.parent_bot_id, &scope, lease.lease_token)
                .await;
            return Err(err);
        }

        sqlx::query("UPDATE subagents SET current_run_id = $2, updated_at = now() WHERE id = $1")
            .bind(subagent_id)
            .bind(run_id)
            .execute(&self.pool)
            .await?;
        let _ = group_repo
            .update_subagent_status(subagent_id, "running", None, None)
            .await?;
        if let Some(ref task) = linked_task {
            let _ = spec023
                .transition_task_fenced(
                    task.id,
                    task.generation,
                    ownership_epoch,
                    BotTaskStatus::Running,
                    Some(run_id),
                    None,
                    None,
                    None,
                )
                .await?;
        }

        let hb_stop = CancellationToken::new();
        let lease_lost = Arc::new(AtomicBool::new(false));
        let lease_cancel = CancellationToken::new();
        let hb_task = spawn_lease_heartbeat_fenced(
            self.pool.clone(),
            sub.parent_bot_id,
            scope.clone(),
            lease.lease_token,
            FOREGROUND_LEASE_SECS,
            LEASE_HEARTBEAT_INTERVAL,
            hb_stop.clone(),
            Some(Arc::clone(&lease_lost)),
            Some(lease_cancel.clone()),
        );

        let exec_res = execute_until_cancelled(
            &self.pool,
            run_id,
            Some(lease_cancel.clone()),
            executor.execute_subagent_turn(SubagentTurnRequest {
                run_id,
                subagent_id,
                parent_bot_id: sub.parent_bot_id,
                parent_channel_id: sub.parent_channel_id,
                subagent_type: sub.subagent_type.clone(),
                prompt: sub.prompt.clone(),
                model: sub.model.clone(),
                executor_profile: sub.executor_profile.clone(),
                inference_provider: sub.inference_provider.clone(),
                inference_reasoning: sub.inference_reasoning.clone(),
                task_id: linked_task.as_ref().map(|t| t.id).or(sub.task_id),
                task_generation: linked_task
                    .as_ref()
                    .map(|t| t.generation)
                    .or(sub.task_generation),
                workspace_subdir: linked_task.as_ref().map(|t| t.workspace_subdir.clone()),
            }),
        )
        .await;

        hb_stop.cancel();
        let _ = hb_task.await;

        if lease_lost.load(Ordering::Acquire) {
            return Ok(());
        }

        match exec_res {
            Ok(None) => {
                executor
                    .purge_run_secure_fill(sub.parent_bot_id, run_id)
                    .await;
                let _ = runtime_repo
                    .release_bot_lease(sub.parent_bot_id, &scope, lease.lease_token)
                    .await;
                Ok(())
            }
            Ok(Some(outcome)) => {
                let waiting_approval = outcome
                    .result_summary
                    .as_ref()
                    .and_then(|v| v.get("waitingApproval"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if waiting_approval {
                    sqlx::query(
                        "UPDATE subagents SET status = 'waiting', updated_at = now() WHERE id = $1 AND status IN ('queued', 'running')",
                    )
                    .bind(subagent_id)
                    .execute(&self.pool)
                    .await?;
                    if let Some(ref task) = linked_task {
                        let summary_text =
                            extract_agent_reply_text(outcome.result_summary.as_ref());
                        let _ = spec023
                            .transition_task_fenced(
                                task.id,
                                task.generation,
                                ownership_epoch,
                                BotTaskStatus::WaitingApproval,
                                Some(run_id),
                                summary_text,
                                None,
                                None,
                            )
                            .await?;
                    }
                    let _ = runtime_repo
                        .release_bot_lease(sub.parent_bot_id, &scope, lease.lease_token)
                        .await?;
                    return Ok(());
                }

                let result_text =
                    extract_agent_reply_text(outcome.result_summary.as_ref()).map(str::to_owned);
                let transitioned = sqlx::query(
                    r#"
                    UPDATE subagents
                    SET status = 'completed',
                        result = COALESCE($2, result),
                        error = NULL,
                        updated_at = now()
                    WHERE id = $1
                      AND status IN ('queued', 'running')
                    "#,
                )
                .bind(subagent_id)
                .bind(&outcome.result_summary)
                .execute(&self.pool)
                .await?
                .rows_affected()
                    > 0;
                let _ = runtime_repo
                    .release_bot_lease(sub.parent_bot_id, &scope, lease.lease_token)
                    .await?;
                if transitioned {
                    let mut should_revive_foreground = true;
                    if let Some(ref task) = linked_task {
                        let updated_task = spec023
                            .transition_task_fenced(
                                task.id,
                                task.generation,
                                ownership_epoch,
                                BotTaskStatus::Completed,
                                Some(run_id),
                                result_text.as_deref(),
                                outcome.result_summary.clone(),
                                None,
                            )
                            .await?;
                        // Only suppress foreground revival if the fenced task update lost the race
                        // (e.g. task was already cancelled or superseded by a newer generation).
                        if updated_task.is_none() {
                            should_revive_foreground = false;
                        }
                    }
                    if should_revive_foreground {
                        let _ = self
                            .enqueue_subagent_completion_wake(
                                &sub,
                                run_id,
                                "completed",
                                result_text.as_deref(),
                                None,
                            )
                            .await;
                    }
                }
                Ok(())
            }
            Err(err) => {
                let err_msg = err.to_string();
                let transitioned = sqlx::query(
                    r#"
                    UPDATE subagents
                    SET status = 'failed',
                        error = $2,
                        updated_at = now()
                    WHERE id = $1
                      AND status IN ('queued', 'running')
                    "#,
                )
                .bind(subagent_id)
                .bind(&err_msg)
                .execute(&self.pool)
                .await
                .map(|r| r.rows_affected() > 0)
                .unwrap_or(false);
                let _ = runtime_repo
                    .release_bot_lease(sub.parent_bot_id, &scope, lease.lease_token)
                    .await;
                if transitioned {
                    let mut should_revive_foreground = true;
                    if let Some(ref task) = linked_task {
                        let updated_task = spec023
                            .transition_task_fenced(
                                task.id,
                                task.generation,
                                ownership_epoch,
                                BotTaskStatus::Failed,
                                Some(run_id),
                                None,
                                None,
                                Some(&err_msg),
                            )
                            .await
                            .ok()
                            .flatten();
                        if updated_task.is_none() {
                            should_revive_foreground = false;
                        }
                    }
                    if should_revive_foreground {
                        let _ = self
                            .enqueue_subagent_completion_wake(
                                &sub,
                                run_id,
                                "failed",
                                None,
                                Some(&err_msg),
                            )
                            .await;
                    }
                }
                Err(err)
            }
        }
    }

    async fn resolve_active_bot_dm_channel(&self, bot_id: Uuid) -> Result<Option<Uuid>, DbError> {
        sqlx::query_scalar(
            r#"
            SELECT c.id
            FROM channels c
            INNER JOIN channel_members cm ON cm.channel_id = c.id
            WHERE c.kind = 'bot_dm'
              AND c.archived_at IS NULL
              AND cm.bot_id = $1
            ORDER BY c.created_at ASC
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(DbError::from)
    }

    async fn enqueue_subagent_completion_wake(
        &self,
        sub: &Subagent,
        run_id: Uuid,
        status: &str,
        result_text: Option<&str>,
        error_text: Option<&str>,
    ) -> Result<(), DbError> {
        let channel_id = match sub.parent_channel_id {
            Some(cid) => {
                let row = sqlx::query(
                    "SELECT kind, archived_at, metadata->'sideChat'->>'deletingAt' AS deleting_at FROM channels WHERE id = $1",
                )
                .bind(cid)
                .fetch_optional(&self.pool)
                .await?;
                match row {
                    Some(r) => {
                        let kind: String = r.try_get("kind")?;
                        let archived: Option<chrono::DateTime<chrono::Utc>> =
                            r.try_get("archived_at")?;
                        let deleting: Option<String> = r.try_get("deleting_at")?;
                        if archived.is_none() && deleting.is_none() && kind != "agent_dm" {
                            Some(cid)
                        } else if kind == "bot_side_chat" {
                            // Spec 023 §2.3.2: NEVER fall back a deleted/archived temporary session to bot_dm
                            None
                        } else {
                            self.resolve_active_bot_dm_channel(sub.parent_bot_id)
                                .await?
                        }
                    }
                    None => {
                        // Missing channel (e.g. already physically deleted side chat): do NOT route to bot_dm
                        None
                    }
                }
            }
            None => {
                self.resolve_active_bot_dm_channel(sub.parent_bot_id)
                    .await?
            }
        };
        let Some(channel_id) = channel_id else {
            return Ok(());
        };
        let prompt = render_subagent_revival_prompt(
            sub.id,
            &sub.subagent_type,
            sub.description.as_deref(),
            status,
            result_text,
            error_text,
        );
        let mut job = EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "subagent_completion",
                "botId": sub.parent_bot_id,
                "channelId": channel_id,
                "sourceRunId": sub.parent_run_id,
                "subagentId": sub.id,
                "subagentRunId": run_id,
                "taskId": sub.task_id,
                "taskGeneration": sub.task_generation,
                "subagentType": sub.subagent_type,
                "status": status,
                "prompt": prompt,
                "replacePrompt": true,
            }),
        );
        job.dedupe_key = Some(format!("subagent-completion:{}:{run_id}", sub.id));
        let _ = JobQueueRepo::new(self.pool.clone())
            .enqueue_deduped(&job)
            .await?;
        Ok(())
    }
}

impl BotWakeQueueHandler {
    /// Runs a proactive introduction turn (`bot_greeting` / `bot_a2a_reply`), see
    /// [`introduction`] for the payload contract.
    async fn process_bot_introduction(&self, kind: &str, payload: &Value) -> Result<(), DbError> {
        let parse_id = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        };
        let (Some(bot_id), Some(channel_id)) = (parse_id("botId"), parse_id("channelId")) else {
            return Ok(());
        };
        let foreground = BotLeaseScope::Foreground.as_scope_key();

        if kind == introduction::KIND_BOT_A2A_REPLY {
            let Some(peer_id) = parse_id("replyToBotId") else {
                return Ok(());
            };
            let turn_payload = json!({
                "kind": kind,
                "allowedTools": [],
                "turnHint": introduction::a2a_reply_turn_hint(payload),
                "a2aReplyToBotId": peer_id,
            });
            self.process_scoped_bot_turn(bot_id, channel_id, None, foreground, "a2a", turn_payload)
                .await?;
            if let Some(job) = introduction::greeting_job_after_a2a(bot_id, payload) {
                let _ = JobQueueRepo::new(self.pool.clone())
                    .enqueue_deduped(&job)
                    .await?;
            }
            return Ok(());
        }

        // The owner already started talking: their own message wakes the bot, so skip the opener.
        let has_conversation: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM channel_messages WHERE channel_id = $1 AND sender_kind IN ('user', 'agent'))",
        )
        .bind(channel_id)
        .fetch_one(&self.pool)
        .await?;
        if has_conversation {
            return Ok(());
        }
        let turn_payload = json!({
            "kind": kind,
            "allowedTools": [],
            "turnHint": introduction::greeting_turn_hint(payload),
            "prompt": introduction::GREETING_TURN_PROMPT,
        });
        self.process_scoped_bot_turn(
            bot_id,
            channel_id,
            None,
            foreground,
            "greeting",
            turn_payload,
        )
        .await?;
        Ok(())
    }

    /// Runs one step of a newly created group's kickoff sequence (`group_kickoff`):
    /// the group owner announces the group's purpose first, then each remaining member reads the
    /// group context and introduces themselves once in order.
    async fn process_group_kickoff(&self, payload: &Value) -> Result<(), DbError> {
        let parse_id = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        };
        let (Some(bot_id), Some(channel_id)) = (parse_id("botId"), parse_id("channelId")) else {
            return Ok(());
        };
        let stage = payload
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or(introduction::GROUP_KICKOFF_STAGE_MEMBER);

        // Stop if the channel was deleted or archived.
        let channel_active: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM channels WHERE id = $1 AND kind = 'group' AND archived_at IS NULL)",
        )
        .bind(channel_id)
        .fetch_one(&self.pool)
        .await?;
        if !channel_active {
            return Ok(());
        }

        // If the user has already started talking in this group, yield immediately to normal rounds.
        let has_user_message: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'user')",
        )
        .bind(channel_id)
        .fetch_one(&self.pool)
        .await?;
        if has_user_message {
            return Ok(());
        }

        // Prevent duplicate owner announcement if kickoff already started.
        if stage == introduction::GROUP_KICKOFF_STAGE_OWNER {
            let has_agent_message: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent')",
            )
            .bind(channel_id)
            .fetch_one(&self.pool)
            .await?;
            if has_agent_message {
                return Ok(());
            }
        }

        // Load live member profiles so every speaker sees accurate names and roles.
        let member_rows = sqlx::query(
            r#"
            SELECT cm.bot_id, b.name, b.title, b.description, b.status, b.enterprise_lifecycle
            FROM channel_members cm
            INNER JOIN bots b ON b.id = cm.bot_id
            WHERE cm.channel_id = $1
            ORDER BY cm.ordinal ASC, cm.bot_id ASC
            "#,
        )
        .bind(channel_id)
        .fetch_all(&self.pool)
        .await?;

        let mut profiles = Vec::with_capacity(member_rows.len());
        let mut current_bot_eligible = false;
        for row in member_rows {
            let mid: Uuid = row.try_get("bot_id")?;
            let status: String = row.try_get("status")?;
            let lifecycle: String = row.try_get("enterprise_lifecycle")?;
            if mid == bot_id && status == "active" && lifecycle == "active" {
                current_bot_eligible = true;
            }
            profiles.push(introduction::GroupMemberProfile {
                bot_id: mid,
                name: row.try_get("name")?,
                title: row.try_get("title")?,
                description: row.try_get("description")?,
            });
        }

        if !current_bot_eligible {
            if let Some(next_job) = introduction::next_group_kickoff_job(payload) {
                let _ = JobQueueRepo::new(self.pool.clone())
                    .enqueue_deduped(&next_job)
                    .await?;
            }
            return Ok(());
        }

        let foreground = BotLeaseScope::Foreground.as_scope_key();
        let turn_payload = json!({
            "kind": introduction::KIND_GROUP_KICKOFF,
            "stage": stage,
            "allowedTools": [],
            "turnHint": introduction::group_kickoff_turn_hint(payload, &profiles, bot_id),
            "prompt": introduction::group_kickoff_turn_prompt(payload),
            "forcePrompt": true,
        });
        let run_id = self
            .process_scoped_bot_turn(
                bot_id,
                channel_id,
                None,
                foreground,
                "greeting",
                turn_payload,
            )
            .await?;

        // Do not chain remaining members if the user stopped this turn or sent a message meanwhile.
        let was_cancelled: bool = sqlx::query_scalar(
            "SELECT COALESCE((SELECT status = 'cancelled' FROM runs WHERE id = $1), FALSE)",
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await?;
        if was_cancelled {
            return Ok(());
        }
        let user_interjected: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'user')",
        )
        .bind(channel_id)
        .fetch_one(&self.pool)
        .await?;
        if user_interjected {
            return Ok(());
        }

        if let Some(next_job) = introduction::next_group_kickoff_job(payload) {
            let _ = JobQueueRepo::new(self.pool.clone())
                .enqueue_deduped(&next_job)
                .await?;
        }
        Ok(())
    }

    /// Returns `true` when `kind` is a Spec 005 / enterprise project `BotWake` job handled by
    /// `BotWakeQueueHandler::handle`. Shared by `BotWakeMultiplexHandler` as the single source of
    /// truth so newly added wake kinds cannot silently fall through into `AgentTurnJobHandler`.
    pub fn handles_kind(kind: &str) -> bool {
        matches!(
            kind,
            "channel_round"
                | "subagent_run"
                | "subagent_completion"
                | "project_mention"
                | "agent_dm_message"
                | "agent_dm_reply"
                | "user_turn"
                | "question_answered"
                | "secret_submitted"
                | "user_form_submitted"
                | "approval_decided"
                | "credential_approval_decided"
                | "external_draft_decided"
                | "enterprise_project_turn"
                | "external_inbound_wake"
                | "imessage_send_settled"
                | introduction::KIND_BOT_GREETING
                | introduction::KIND_BOT_A2A_REPLY
                | introduction::KIND_GROUP_KICKOFF
                | "shell_completion"
                | "voice_digest_silent"
                | "voice_background_task"
                | "memory_curation"
        )
    }
}

#[async_trait]
impl JobHandler for BotWakeQueueHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let kind = job
            .payload
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "channel_round" => {
                if let Some(rid) = job
                    .payload
                    .get("roundId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    let _ = self.process_channel_round(rid).await?;
                }
            }
            "subagent_run" => {
                if let Some(sid) = job
                    .payload
                    .get("subagentId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    self.process_subagent_job(sid).await?;
                }
            }
            "subagent_completion" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .or_else(|| job.payload.get("parentBotId"))
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let channel_id = job
                    .payload
                    .get("channelId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let source_run_id = job
                    .payload
                    .get("sourceRunId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let subagent_id = job
                    .payload
                    .get("subagentId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let task_id = job
                    .payload
                    .get("taskId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                if let (Some(bid), Some(cid)) = (bot_id, channel_id) {
                    // For legacy non-task subagents, cancelling the source run suppresses revival.
                    // Independent `bot_tasks` survive ordinary foreground Stop and are guarded by
                    // their own task status + generation below.
                    if task_id.is_none()
                        && let Some(src_rid) = source_run_id
                    {
                        let source_cancelled: bool = sqlx::query_scalar(
                            "SELECT COALESCE((SELECT status = 'cancelled' FROM runs WHERE id = $1), false)",
                        )
                        .bind(src_rid)
                        .fetch_one(&self.pool)
                        .await?;
                        if source_cancelled {
                            return Ok(());
                        }
                    }
                    if let Some(sid) = subagent_id {
                        let stopped: bool = sqlx::query_scalar(
                            "SELECT COALESCE((SELECT status IN ('stopped', 'cancelled') FROM subagents WHERE id = $1), false)",
                        )
                        .bind(sid)
                        .fetch_one(&self.pool)
                        .await?;
                        if stopped {
                            return Ok(());
                        }
                    }
                    // Fence late/stale wakes if the task was cancelled or moved to a newer generation.
                    if let Some(tid) = task_id {
                        if let Some(task) =
                            Spec023Repo::new(self.pool.clone()).get_task(tid).await?
                        {
                            let expected_gen =
                                job.payload.get("taskGeneration").and_then(Value::as_i64);
                            if task.status == BotTaskStatus::Cancelled
                                || expected_gen.is_some_and(|g| g != task.generation)
                            {
                                return Ok(());
                            }
                        }
                    }
                    let active: bool = sqlx::query_scalar(
                        r#"
                        SELECT EXISTS(
                            SELECT 1
                            FROM bots b
                            INNER JOIN channels c ON c.id = $2
                            WHERE b.id = $1
                              AND b.status = 'active'
                              AND b.enterprise_lifecycle = 'active'
                              AND b.archived_at IS NULL
                              AND c.archived_at IS NULL
                              AND c.metadata->'sideChat'->>'deletingAt' IS NULL
                        )
                        "#,
                    )
                    .bind(bid)
                    .bind(cid)
                    .fetch_one(&self.pool)
                    .await?;
                    if !active {
                        return Ok(());
                    }
                    let mut revival_payload = job.payload.clone();
                    if let Some(obj) = revival_payload.as_object_mut() {
                        obj.entry("replacePrompt".to_owned())
                            .or_insert_with(|| json!(true));
                    }
                    let session_scope = self.resolve_session_lease_scope(cid).await?;
                    let _ = self
                        .process_scoped_bot_turn(
                            bid,
                            cid,
                            None,
                            session_scope,
                            "background_revival",
                            revival_payload,
                        )
                        .await?;
                }
            }
            "project_mention" => {
                let id = |k: &str| {
                    job.payload[k]
                        .as_str()
                        .and_then(|s| Uuid::parse_str(s).ok())
                };
                let (Some(bid), Some(cid)) = (id("botId"), id("channelId")) else {
                    return Ok(());
                };
                let Some(bot) = Spec005BotRepo::new(self.pool.clone()).get_bot(bid).await? else {
                    return Ok(());
                };
                if !bot.is_primary
                    || !bot.is_active()
                    || job.payload["ownershipEpoch"] != bot.ownership_epoch
                    || bot.space_type != botseat_core::enums::SpaceType::Enterprise
                {
                    return Ok(());
                }
                self.process_scoped_bot_turn(
                    bid,
                    cid,
                    None,
                    BotLeaseScope::Foreground.as_scope_key(),
                    "a2a",
                    job.payload.clone(),
                )
                .await?;
            }
            "agent_dm_message" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let channel_id = job
                    .payload
                    .get("channelId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let from_bot_id = job
                    .payload
                    .get("fromBotId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                if let (Some(bid), Some(cid), Some(from_id)) = (bot_id, channel_id, from_bot_id)
                    && bid != from_id
                {
                    let active: bool = sqlx::query_scalar(
                        r#"
                        SELECT EXISTS(
                            SELECT 1
                            FROM bots b
                            INNER JOIN channels c ON c.id = $2
                            WHERE b.id = $1
                              AND b.status = 'active'
                              AND b.enterprise_lifecycle = 'active'
                              AND b.archived_at IS NULL
                              AND c.archived_at IS NULL
                        )
                        "#,
                    )
                    .bind(bid)
                    .bind(cid)
                    .fetch_one(&self.pool)
                    .await?;
                    if !active {
                        return Ok(());
                    }
                    let from_name = job
                        .payload
                        .get("fromBotName")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("colleague bot");
                    let content = job
                        .payload
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let workspace_refs: Vec<&str> = job
                        .payload
                        .get("workspaceRefs")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    let prompt = render_agent_dm_incoming_prompt(
                        from_name,
                        from_id,
                        content,
                        &workspace_refs,
                    );
                    let mut turn_payload = job.payload.clone();
                    if let Some(obj) = turn_payload.as_object_mut() {
                        obj.insert("a2aReplyToBotId".to_owned(), json!(from_id));
                        obj.insert("prompt".to_owned(), json!(prompt));
                        obj.insert("replacePrompt".to_owned(), json!(true));
                    }
                    let _ = self
                        .process_scoped_bot_turn(
                            bid,
                            cid,
                            None,
                            BotLeaseScope::Foreground.as_scope_key(),
                            "a2a",
                            turn_payload,
                        )
                        .await?;
                }
            }
            "agent_dm_reply" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let from_bot_id = job
                    .payload
                    .get("fromBotId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                if let (Some(bid), Some(from_id)) = (bot_id, from_bot_id)
                    && bid != from_id
                {
                    let explicit_cid = job
                        .payload
                        .get("channelId")
                        .or_else(|| job.payload.get("originChannelId"))
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok());
                    let resolved_cid = match explicit_cid {
                        Some(cid) => {
                            let valid: bool = sqlx::query_scalar(
                                "SELECT EXISTS(SELECT 1 FROM channels WHERE id = $1 AND archived_at IS NULL AND kind <> 'agent_dm')",
                            )
                            .bind(cid)
                            .fetch_one(&self.pool)
                            .await?;
                            if valid {
                                Some(cid)
                            } else {
                                self.resolve_active_bot_dm_channel(bid).await?
                            }
                        }
                        None => self.resolve_active_bot_dm_channel(bid).await?,
                    };
                    if let Some(cid) = resolved_cid {
                        let active: bool = sqlx::query_scalar(
                            r#"
                            SELECT EXISTS(
                                SELECT 1
                                FROM bots b
                                INNER JOIN channels c ON c.id = $2
                                WHERE b.id = $1
                                  AND b.status = 'active'
                                  AND b.enterprise_lifecycle = 'active'
                                  AND b.archived_at IS NULL
                                  AND c.archived_at IS NULL
                            )
                            "#,
                        )
                        .bind(bid)
                        .bind(cid)
                        .fetch_one(&self.pool)
                        .await?;
                        if !active {
                            return Ok(());
                        }
                        let from_name = job
                            .payload
                            .get("fromBotName")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("colleague bot");
                        let content = job
                            .payload
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let workspace_refs: Vec<&str> = job
                            .payload
                            .get("workspaceRefs")
                            .and_then(Value::as_array)
                            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                            .unwrap_or_default();
                        let prompt = render_agent_dm_reply_prompt(
                            from_name,
                            from_id,
                            content,
                            &workspace_refs,
                        );
                        let mut revival_payload = job.payload.clone();
                        if let Some(obj) = revival_payload.as_object_mut() {
                            obj.insert("prompt".to_owned(), json!(prompt));
                            obj.insert("replacePrompt".to_owned(), json!(true));
                        }
                        let session_scope = self.resolve_session_lease_scope(cid).await?;
                        let _ = self
                            .process_scoped_bot_turn(
                                bid,
                                cid,
                                None,
                                session_scope,
                                "background_revival",
                                revival_payload,
                            )
                            .await?;
                    }
                }
            }
            "user_turn"
            | "question_answered"
            | "secret_submitted"
            | "user_form_submitted"
            | "approval_decided"
            | "credential_approval_decided"
            | "external_draft_decided" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let channel_id = job
                    .payload
                    .get("channelId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let user_msg_id = if kind == "user_turn" {
                    job.payload
                        .get("messageId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok())
                } else {
                    None
                };
                if let (Some(bid), Some(cid)) = (bot_id, channel_id) {
                    let _ = self
                        .process_direct_bot_turn(bid, cid, user_msg_id, job.payload.clone())
                        .await?;
                }
            }
            "enterprise_project_turn" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let channel_id = job
                    .payload
                    .get("channelId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let user_msg_id = job
                    .payload
                    .get("messageId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                if let (Some(bid), Some(cid)) = (bot_id, channel_id) {
                    let project_scope = format!("enterprise-project:{cid}");
                    let _ = self
                        .process_scoped_bot_turn(
                            bid,
                            cid,
                            user_msg_id,
                            project_scope,
                            "enterprise_project",
                            job.payload.clone(),
                        )
                        .await?;
                }
            }
            "external_inbound_wake" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let channel_id = job
                    .payload
                    .get("channelId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let user_msg_id = job
                    .payload
                    .get("channelMessageId")
                    .or_else(|| job.payload.get("messageId"))
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                if let (Some(bid), Some(cid)) = (bot_id, channel_id) {
                    let platform = job
                        .payload
                        .get("platform")
                        .and_then(Value::as_str)
                        .unwrap_or("external");
                    let platform_label = match platform {
                        "wechat" => "WeChat",
                        "feishu" | "feishu-bot" => "Feishu",
                        "dingtalk" | "dingtalk-bot" => "DingTalk",
                        "whatsapp" => "WhatsApp",
                        other => other,
                    };
                    let mut wake_payload = job.payload.clone();
                    if let Some(obj) = wake_payload.as_object_mut() {
                        obj.insert(
                            "prompt".to_owned(),
                            json!(format!(
                                "[Sent from {platform_label}]\nReply concisely in plain text; your response will automatically be delivered back to the user on {platform_label}."
                            )),
                        );
                        obj.insert("forcePrompt".to_owned(), json!(true));
                    }
                    let _ = self
                        .process_scoped_bot_turn(
                            bid,
                            cid,
                            user_msg_id,
                            BotLeaseScope::Foreground.as_scope_key(),
                            "external_inbound_wake",
                            wake_payload,
                        )
                        .await?;
                }
            }
            "imessage_send_settled" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let channel_id = job
                    .payload
                    .get("channelId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                if let (Some(bid), Some(cid)) = (bot_id, channel_id) {
                    let _ = self
                        .process_scoped_bot_turn(
                            bid,
                            cid,
                            None,
                            BotLeaseScope::Foreground.as_scope_key(),
                            "imessage_send_settled",
                            job.payload.clone(),
                        )
                        .await?;
                }
            }
            introduction::KIND_BOT_GREETING | introduction::KIND_BOT_A2A_REPLY => {
                self.process_bot_introduction(kind, &job.payload).await?;
            }
            introduction::KIND_GROUP_KICKOFF => {
                self.process_group_kickoff(&job.payload).await?;
            }
            "shell_completion" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let channel_id = job
                    .payload
                    .get("channelId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let source_run_id = job
                    .payload
                    .get("sourceRunId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                if let (Some(bid), Some(cid)) = (bot_id, channel_id) {
                    // Guard against stop / branch-stop races: never execute a revival wake whose
                    // originating run was cancelled or whose bot/channel is no longer active.
                    if let Some(src_rid) = source_run_id {
                        let source_cancelled: bool = sqlx::query_scalar(
                            "SELECT COALESCE((SELECT status = 'cancelled' FROM runs WHERE id = $1), false)",
                        )
                        .bind(src_rid)
                        .fetch_one(&self.pool)
                        .await?;
                        if source_cancelled {
                            return Ok(());
                        }
                    }
                    let shell_id_opt = job
                        .payload
                        .get("shellId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let Some(sid) = shell_id_opt {
                        let suppressed: bool = sqlx::query_scalar(
                            r#"
                            SELECT EXISTS(
                                SELECT 1
                                FROM run_items ri
                                INNER JOIN runs r ON r.id = ri.run_id
                                WHERE r.bot_id = $1
                                  AND ri.payload->>'shellId' = $2
                                  AND (
                                      r.status = 'cancelled'
                                      OR COALESCE((ri.payload->>'awaited')::boolean, false) = true
                                      OR COALESCE((ri.payload->>'revivalSuppressed')::boolean, false) = true
                                  )
                            )
                            "#,
                        )
                        .bind(bid)
                        .bind(sid)
                        .fetch_one(&self.pool)
                        .await?;
                        if suppressed {
                            return Ok(());
                        }
                    }
                    let active: bool = sqlx::query_scalar(
                        r#"
                        SELECT EXISTS(
                            SELECT 1
                            FROM bots b
                            INNER JOIN channels c ON c.id = $2
                            WHERE b.id = $1
                              AND b.status = 'active'
                              AND b.archived_at IS NULL
                              AND c.archived_at IS NULL
                              AND c.metadata->'sideChat'->>'deletingAt' IS NULL
                        )
                        "#,
                    )
                    .bind(bid)
                    .bind(cid)
                    .fetch_one(&self.pool)
                    .await?;
                    if !active {
                        return Ok(());
                    }
                    let mut revival_payload = job.payload.clone();
                    if let Some(obj) = revival_payload.as_object_mut() {
                        obj.entry("replacePrompt".to_owned())
                            .or_insert_with(|| json!(true));
                    }
                    let session_scope = self.resolve_session_lease_scope(cid).await?;
                    let _ = self
                        .process_scoped_bot_turn(
                            bid,
                            cid,
                            None,
                            session_scope,
                            "background_revival",
                            revival_payload,
                        )
                        .await?;
                }
            }
            "voice_digest_silent" => {
                // Silent voice memory digest (`P1-2`): enforce `apply_voice_digest_isolation`,
                // strip `SendToUser` & host screen tools, and run under a dedicated background
                // lease scope so it never blocks foreground conversation.
                if let (Some(bid), Some(cid)) = (
                    job.payload
                        .get("botId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok()),
                    job.payload
                        .get("channelId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok()),
                ) {
                    let candidate_tools: Vec<String> = job
                        .payload
                        .get("candidateTools")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_else(|| {
                            vec![
                                "SendToUser".to_owned(),
                                "host_screen".to_owned(),
                                "enable_screen_control".to_owned(),
                                "RecallMemory".to_owned(),
                                "UpdateMemory".to_owned(),
                                "FindTools".to_owned(),
                                "CallTool".to_owned(),
                                "memory_write".to_owned(),
                                "memory_search".to_owned(),
                            ]
                        });
                    let policy = apply_voice_digest_isolation(
                        Some(VOICE_DIGEST_SILENT_SOURCE),
                        &candidate_tools,
                    );
                    let mut digest_payload = job.payload.clone();
                    if let Some(obj) = digest_payload.as_object_mut() {
                        obj.insert(
                            "requestSource".to_owned(),
                            json!(VOICE_DIGEST_SILENT_SOURCE),
                        );
                        obj.insert("isDeliveryOwed".to_owned(), json!(policy.is_delivery_owed));
                        obj.insert("disableHostScreen".to_owned(), json!(true));
                        obj.insert("allowedTools".to_owned(), json!(policy.allowed_tools));
                    }
                    let digest_scope = format!("voice-digest:{}", job.id);
                    let _ = self
                        .process_scoped_bot_turn(
                            bid,
                            cid,
                            None,
                            digest_scope,
                            "voice_digest_silent",
                            digest_payload,
                        )
                        .await?;
                }
            }
            "voice_background_task" => {
                // Non-blocking background task delegated during live voice (`P1-2`):
                // isolated lease scope + `disableHostScreen = true`.
                if let (Some(bid), Some(cid)) = (
                    job.payload
                        .get("botId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok()),
                    job.payload
                        .get("channelId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok()),
                ) {
                    let mut bg_payload = job.payload.clone();
                    if let Some(obj) = bg_payload.as_object_mut() {
                        obj.insert("disableHostScreen".to_owned(), json!(true));
                    }
                    let task_id = job
                        .payload
                        .get("taskId")
                        .and_then(Value::as_str)
                        .unwrap_or("bg");
                    let bg_scope = format!("voice-bg:{task_id}");
                    let _ = self
                        .process_scoped_bot_turn(
                            bid,
                            cid,
                            None,
                            bg_scope,
                            "voice_background",
                            bg_payload,
                        )
                        .await?;
                }
            }
            "memory_curation" => {
                if let Some(bid) = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    let exec_ref = self.require_executor()?;
                    let _ = run_curation_for_bot(
                        &self.pool,
                        bid,
                        &self.worker_id,
                        Some(exec_ref.as_ref()),
                    )
                    .await?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub struct BotProvisionQueueHandler {
    pool: PgPool,
}

impl BotProvisionQueueHandler {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl JobHandler for BotProvisionQueueHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let Some(bot_id) = job
            .payload
            .get("botId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE bots SET status = 'active', updated_at = now() WHERE id = $1 AND status = 'provisioning'",
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_READY.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({ "botId": bot_id, "status": "active" }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Extract assistant reply text from a `BotTurnOutcome.result_summary` JSON value (`P2`).
fn extract_agent_reply_text(summary: Option<&Value>) -> Option<&str> {
    let val = summary?;
    if let Some(s) = val.as_str() {
        return Some(s);
    }
    for key in ["lastAgentMessage", "text", "summary", "content", "message"] {
        if let Some(s) = val.get(key).and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return Some(s);
        }
    }
    None
}

fn truncate_utf8_chars(input: &str, max_chars: usize) -> String {
    let mut iter = input.chars();
    let prefix: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{prefix}\n...(truncated)")
    } else {
        prefix
    }
}

fn render_subagent_revival_prompt(
    subagent_id: Uuid,
    subagent_type: &str,
    description: Option<&str>,
    status: &str,
    result_text: Option<&str>,
    error_text: Option<&str>,
) -> String {
    const MAX_RESULT_CHARS: usize = 16_000;
    let mut lines = vec![
        "<system_reminder>".to_owned(),
        format!("Subagent finished (id={subagent_id}, type={subagent_type}, status={status})."),
    ];
    if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("Task description: {desc}"));
    }
    if let Some(res) = result_text.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push("Subagent result:".to_owned());
        lines.push(truncate_utf8_chars(res, MAX_RESULT_CHARS));
    } else if let Some(err) = error_text.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!(
            "Subagent error: {}",
            truncate_utf8_chars(err, 4_000)
        ));
    } else {
        lines.push("Subagent finished without a text payload.".to_owned());
    }
    lines.push(
        "Review this subagent output, continue any remaining steps if needed, and report the outcome clearly to the user."
            .to_owned(),
    );
    lines.push("</system_reminder>".to_owned());
    lines.join("\n")
}

fn render_agent_dm_incoming_prompt(
    from_name: &str,
    from_bot_id: Uuid,
    content: &str,
    workspace_refs: &[&str],
) -> String {
    let mut lines = vec![
        "<system_reminder>".to_owned(),
        format!("Direct colleague message (A2A) from bot \"{from_name}\" (id={from_bot_id}):"),
        truncate_utf8_chars(content.trim(), 16_000),
    ];
    if !workspace_refs.is_empty() {
        lines.push(format!(
            "Workspace references: {}",
            workspace_refs.join(", ")
        ));
    }
    lines.push(
        "Use your tools if needed to gather accurate facts, then reply directly in your final response. Your final text reply will be delivered back to this colleague bot automatically (do not call SendToAgent to the same sender unless handing off to a third bot). Output `(pass)` only if no response is needed."
            .to_owned(),
    );
    lines.push("</system_reminder>".to_owned());
    lines.join("\n")
}

fn render_agent_dm_reply_prompt(
    from_name: &str,
    from_bot_id: Uuid,
    content: &str,
    workspace_refs: &[&str],
) -> String {
    let mut lines = vec![
        "<system_reminder>".to_owned(),
        format!(
            "Colleague bot \"{from_name}\" (id={from_bot_id}) replied to your direct A2A message:"
        ),
        truncate_utf8_chars(content.trim(), 16_000),
    ];
    if !workspace_refs.is_empty() {
        lines.push(format!(
            "Workspace references: {}",
            workspace_refs.join(", ")
        ));
    }
    lines.push(
        "Incorporate this reply into your ongoing work and report the update to the user if they are waiting on it. Do not send a courtesy acknowledgment back via SendToAgent unless you genuinely need additional information."
            .to_owned(),
    );
    lines.push("</system_reminder>".to_owned());
    lines.join("\n")
}

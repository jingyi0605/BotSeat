//! Background shell completion persistence, permanent PG17 idempotency, and active
//! worker-side monitor polling default, remote, dedicated, and BYO computer drivers (`FP-049`).

use std::sync::Arc;
use std::time::Duration;

use botseat_core::enums::JobQueueName;
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{EnqueueJob, NewEvent};
use botseat_core::sandbox::{
    SandboxAwaitShellRequest, SandboxShellCompletion, render_shell_revival_prompt,
};
use botseat_core::space_env::SandboxProviderKind;
use botseat_db::{ComputersRepo, DbError, EventLogRepo, JobQueueRepo};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::runtime::WakeupCallback;
use crate::sandbox::{
    SandboxDriverRegistry, SandboxExecutionDriver, SandboxInstanceHandle,
    build_driver_from_computer,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellRevivalOutcome {
    pub deferred: bool,
    pub enqueued: bool,
    pub duplicate: bool,
    pub ignored: bool,
}

#[derive(Debug, Clone)]
pub struct ShellCompletionRecordInput {
    pub bot_id: Uuid,
    pub run_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub shell_id: String,
    pub command: Option<String>,
    pub status: String,
    pub exit_code: Option<i32>,
    pub output_tail: String,
    pub elapsed_ms: u64,
    pub wake_bot: bool,
}

/// Atomically persist a finished background shell and enqueue at most ONE `bot_wake`
/// (`kind = "shell_completion"`) job across all concurrent push/pull callers and restarts.
pub async fn record_shell_completion_and_enqueue_revival(
    pool: &PgPool,
    wakeup: Option<&WakeupCallback>,
    input: ShellCompletionRecordInput,
) -> Result<ShellRevivalOutcome, DbError> {
    let dedupe_key = format!("shell-completion:{}:{}", input.bot_id, input.shell_id);
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(&dedupe_key)
        .execute(&mut *tx)
        .await?;

    let mut run_status_opt: Option<String> = None;
    let mut run_origin_opt: Option<String> = None;
    let mut run_channel_id: Option<Uuid> = None;
    let mut suppressed_or_awaited = false;

    if let Some(run_id) = input.run_id {
        if let Some(run_row) =
            sqlx::query("SELECT status, origin, channel_id FROM runs WHERE id = $1")
                .bind(run_id)
                .fetch_optional(&mut *tx)
                .await?
        {
            let r_status: String = run_row.try_get("status")?;
            let r_origin: String = run_row.try_get("origin")?;
            let r_channel: Option<Uuid> = run_row.try_get("channel_id")?;
            if input.wake_bot && r_status == "running" {
                tx.rollback().await?;
                return Ok(ShellRevivalOutcome {
                    deferred: true,
                    enqueued: false,
                    duplicate: false,
                    ignored: false,
                });
            }
            run_status_opt = Some(r_status);
            run_origin_opt = Some(r_origin);
            run_channel_id = r_channel;
        }

        let item_suppressed: Option<bool> = sqlx::query_scalar(
            r#"
            SELECT COALESCE((payload->>'revivalSuppressed')::boolean, false)
                OR COALESCE((payload->>'awaited')::boolean, false)
            FROM run_items
            WHERE run_id = $1
              AND payload->>'shellId' = $2
            ORDER BY sequence DESC
            LIMIT 1
            "#,
        )
        .bind(run_id)
        .bind(&input.shell_id)
        .fetch_optional(&mut *tx)
        .await?;

        suppressed_or_awaited = item_suppressed.unwrap_or(false)
            || run_status_opt.as_deref() == Some("cancelled")
            || input.status == "stopped";

        let item_status =
            if run_status_opt.as_deref() == Some("cancelled") || input.status == "stopped" {
                "cancelled"
            } else {
                "completed"
            };
        let item_payload = json!({
            "shellId": input.shell_id,
            "exitCode": input.exit_code,
            "summary": input.output_tail,
            "outputTail": input.output_tail,
            "status": input.status,
            "background": true,
        });

        let updated = sqlx::query(
            r#"
            UPDATE run_items
            SET status = $4,
                payload = COALESCE(payload, '{}'::jsonb) || $3::jsonb,
                updated_at = now()
            WHERE run_id = $1
              AND kind IN ('command', 'tool')
              AND status IN ('queued', 'running')
              AND payload->>'shellId' = $2
            "#,
        )
        .bind(run_id)
        .bind(&input.shell_id)
        .bind(&item_payload)
        .bind(item_status)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM run_items WHERE run_id = $1 AND payload->>'shellId' = $2)",
            )
            .bind(run_id)
            .bind(&input.shell_id)
            .fetch_one(&mut *tx)
            .await?;
            if !exists {
                let next_seq: i32 = sqlx::query_scalar(
                    "SELECT COALESCE(MAX(sequence), 0) + 1 FROM run_items WHERE run_id = $1",
                )
                .bind(run_id)
                .fetch_one(&mut *tx)
                .await?;
                sqlx::query(
                    r#"
                    INSERT INTO run_items (id, run_id, sequence, kind, status, payload, created_at, updated_at)
                    VALUES ($1, $2, $3, 'command', $4, $5, now(), now())
                    "#,
                )
                .bind(new_uuid_v7())
                .bind(run_id)
                .bind(next_seq)
                .bind(item_status)
                .bind(&item_payload)
                .execute(&mut *tx)
                .await?;
            }
        }

        let any_bg_remaining: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1
                FROM run_items
                WHERE run_id = $1
                  AND kind IN ('command', 'tool')
                  AND status IN ('queued', 'running')
                  AND (
                      COALESCE((payload->>'background')::boolean, false) = true
                      OR payload ? 'shellId'
                  )
            )
            "#,
        )
        .bind(run_id)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE runs SET background_work_pending = $2, updated_at = now() WHERE id = $1",
        )
        .bind(run_id)
        .bind(any_bg_remaining)
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::RUN_ITEM_COMPLETED.to_owned(),
                entity_id: Some(run_id.to_string()),
                payload: json!({
                    "runId": run_id,
                    "botId": input.bot_id,
                    "shellId": input.shell_id,
                    "exitCode": input.exit_code,
                    "status": input.status,
                }),
            },
        )
        .await?;
    }

    let mut enqueued = false;
    let mut duplicate = false;
    let mut ignored = false;

    if input.wake_bot {
        if !suppressed_or_awaited {
            let bot_item_suppressed: Option<bool> = sqlx::query_scalar(
                r#"
                SELECT EXISTS(
                    SELECT 1
                    FROM run_items ri
                    INNER JOIN runs r ON r.id = ri.run_id
                    WHERE r.bot_id = $1
                      AND ri.payload->>'shellId' = $2
                      AND (
                          r.status = 'cancelled'
                          OR COALESCE((ri.payload->>'revivalSuppressed')::boolean, false) = true
                          OR COALESCE((ri.payload->>'awaited')::boolean, false) = true
                      )
                )
                "#,
            )
            .bind(input.bot_id)
            .bind(&input.shell_id)
            .fetch_optional(&mut *tx)
            .await?;
            suppressed_or_awaited =
                bot_item_suppressed.unwrap_or(false) || input.status == "stopped";
        }

        if suppressed_or_awaited {
            ignored = true;
        } else {
            let already_enqueued: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1)",
            )
            .bind(&dedupe_key)
            .fetch_one(&mut *tx)
            .await?;
            if already_enqueued {
                duplicate = true;
            } else {
                let bot_active: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM bots WHERE id = $1 AND status = 'active' AND archived_at IS NULL)",
                )
                .bind(input.bot_id)
                .fetch_one(&mut *tx)
                .await?;
                let target_channel_id: Option<Uuid> =
                    if let Some(cid) = input.channel_id.or(run_channel_id) {
                        sqlx::query_scalar(
                            "SELECT id FROM channels WHERE id = $1 AND archived_at IS NULL",
                        )
                        .bind(cid)
                        .fetch_optional(&mut *tx)
                        .await?
                    } else {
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
                        .bind(input.bot_id)
                        .fetch_optional(&mut *tx)
                        .await?
                    };

                let Some(channel_id) = target_channel_id.filter(|_| bot_active) else {
                    tx.commit().await?;
                    if let Some(cb) = wakeup {
                        cb();
                    }
                    return Ok(ShellRevivalOutcome {
                        deferred: false,
                        enqueued: false,
                        duplicate: false,
                        ignored: true,
                    });
                };
                {
                    let routine_info: Option<(String, String)> =
                        if matches!(run_origin_opt.as_deref(), Some("routine" | "automation"))
                            && let Some(rid) = input.run_id
                        {
                            sqlx::query(
                                r#"
                            SELECT rt.name, rt.slug
                            FROM routine_executions re
                            INNER JOIN routines rt ON rt.id = re.routine_id
                            WHERE re.run_id = $1
                            LIMIT 1
                            "#,
                            )
                            .bind(rid)
                            .fetch_optional(&mut *tx)
                            .await?
                            .and_then(|r| Some((r.try_get("name").ok()?, r.try_get("slug").ok()?)))
                        } else {
                            None
                        };

                    let prompt = render_shell_revival_prompt(
                        input.command.as_deref(),
                        &input.status,
                        input.exit_code,
                        input.elapsed_ms,
                        &input.output_tail,
                        routine_info.as_ref().map(|(n, s)| (n.as_str(), s.as_str())),
                    );

                    let mut job = EnqueueJob::new(
                        JobQueueName::BotWake,
                        json!({
                            "kind": "shell_completion",
                            "botId": input.bot_id,
                            "channelId": channel_id,
                            "sourceRunId": input.run_id,
                            "shellId": input.shell_id,
                            "command": input.command,
                            "status": input.status,
                            "exitCode": input.exit_code,
                            "outputTail": input.output_tail,
                            "elapsedMs": input.elapsed_ms,
                            "routineOrigin": routine_info.is_some(),
                            "prompt": prompt,
                            "replacePrompt": true,
                        }),
                    );
                    job.dedupe_key = Some(dedupe_key);
                    let inserted = JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
                    enqueued = inserted.is_some();
                    duplicate = inserted.is_none();

                    if enqueued && let Some(run_id) = input.run_id {
                        let _ = sqlx::query(
                            r#"
                            UPDATE run_items
                            SET payload = COALESCE(payload, '{}'::jsonb) || '{"revivalEnqueued": true}'::jsonb,
                                updated_at = now()
                            WHERE run_id = $1
                              AND payload->>'shellId' = $2
                            "#,
                        )
                        .bind(run_id)
                        .bind(&input.shell_id)
                        .execute(&mut *tx)
                        .await;
                    }
                }
            }
        }
    }

    tx.commit().await?;
    if let Some(cb) = wakeup {
        cb();
    }

    Ok(ShellRevivalOutcome {
        deferred: false,
        enqueued,
        duplicate,
        ignored,
    })
}

/// Active worker-side monitor polling tracked background shells across ALL computer topologies
/// (default container, remote `botseat-computer` without callback connectivity, dedicated
/// isolated computers with per-computer encrypted tokens, and BYO cloud sandbox drivers).
pub struct BackgroundShellMonitor {
    pool: PgPool,
    auth_secret: Vec<u8>,
    default_provider: SandboxProviderKind,
    registry: Arc<SandboxDriverRegistry>,
    wakeup: Option<WakeupCallback>,
}

impl BackgroundShellMonitor {
    pub fn new(
        pool: PgPool,
        auth_secret: Vec<u8>,
        default_provider: SandboxProviderKind,
        registry: Arc<SandboxDriverRegistry>,
        wakeup: Option<WakeupCallback>,
    ) -> Self {
        Self {
            pool,
            auth_secret,
            default_provider,
            registry,
            wakeup,
        }
    }

    pub fn spawn(
        self: Arc<Self>,
        interval: Duration,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        if let Err(err) = self.poll_once().await {
                            warn!(error = %err, "BackgroundShellMonitor sweep failed");
                        }
                    }
                }
            }
        })
    }

    async fn resolve_driver_and_handle(
        &self,
        bot_id: Uuid,
        computer_id: Option<Uuid>,
        payload: &Value,
    ) -> Option<(Arc<dyn SandboxExecutionDriver>, SandboxInstanceHandle)> {
        let comp_repo = ComputersRepo::new(self.pool.clone());
        let driver: Arc<dyn SandboxExecutionDriver> = if let Some(cid) = computer_id
            && let Ok(Some(comp)) = comp_repo.get_by_id(cid).await
        {
            match build_driver_from_computer(&comp, &self.auth_secret) {
                Ok(d) => d,
                Err(err) => {
                    warn!(computer_id = %cid, error = %err, "Failed building computer driver for background shell poll");
                    return None;
                }
            }
        } else {
            self.registry.get(self.default_provider)?
        };

        if !driver.exposes_sandbox_tools() {
            return None;
        }

        let provider_ref = payload
            .get("providerRef")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}:{bot_id}", driver.provider_kind().as_str()));
        let endpoint_url = payload
            .get("endpointUrl")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let handle = SandboxInstanceHandle {
            provider_kind: driver.provider_kind(),
            provider_ref,
            bot_id: bot_id.to_string(),
            endpoint_url,
            workspace_revision: 0,
        };
        Some((driver, handle))
    }

    async fn settle_orphaned_or_suppressed_item(
        &self,
        item_id: Uuid,
        run_id: Uuid,
        status: &str,
        reason: &str,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE run_items
            SET status = $2,
                payload = COALESCE(payload, '{}'::jsonb) || $3::jsonb,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(item_id)
        .bind(status)
        .bind(json!({ "revivalSuppressed": true, "settlementReason": reason }))
        .execute(&self.pool)
        .await?;

        let any_remaining: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1
                FROM run_items
                WHERE run_id = $1
                  AND kind IN ('command', 'tool')
                  AND status IN ('queued', 'running')
                  AND (
                      COALESCE((payload->>'background')::boolean, false) = true
                      OR payload ? 'shellId'
                  )
            )
            "#,
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await?;

        sqlx::query(
            "UPDATE runs SET background_work_pending = $2, updated_at = now() WHERE id = $1",
        )
        .bind(run_id)
        .bind(any_remaining)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Execute one sweep over active tracked background shells. Returns the number of
    /// newly enqueued quiet-revival wakes.
    pub async fn poll_once(&self) -> Result<usize, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT ri.id AS item_id,
                   ri.run_id,
                   ri.payload,
                   r.bot_id,
                   r.channel_id,
                   r.status AS run_status,
                   r.target_computer_id,
                   b.target_computer_id AS bot_target_computer_id
            FROM run_items ri
            INNER JOIN runs r ON r.id = ri.run_id
            INNER JOIN bots b ON b.id = r.bot_id
            WHERE ri.kind IN ('command', 'tool')
              AND ri.status IN ('queued', 'running')
              AND ri.payload ? 'shellId'
            ORDER BY ri.created_at ASC
            LIMIT 100
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        if rows.is_empty() {
            return Ok(0);
        }

        let mut enqueued_count = 0usize;

        for row in rows {
            let item_id: Uuid = row.try_get("item_id")?;
            let run_id: Uuid = row.try_get("run_id")?;
            let payload: Value = row.try_get("payload")?;
            let bot_id: Uuid = row.try_get("bot_id")?;
            let run_channel_id: Option<Uuid> = row.try_get("channel_id")?;
            let run_status: String = row.try_get("run_status")?;
            let run_computer_id: Option<Uuid> = row.try_get("target_computer_id")?;
            let bot_computer_id: Option<Uuid> = row.try_get("bot_target_computer_id")?;

            let Some(shell_id) = payload
                .get("shellId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
            else {
                continue;
            };

            let suppressed = payload
                .get("revivalSuppressed")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || payload
                    .get("awaited")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

            if run_status == "cancelled" || suppressed {
                let target_status = if payload
                    .get("awaited")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    "completed"
                } else {
                    "cancelled"
                };
                self.settle_orphaned_or_suppressed_item(
                    item_id,
                    run_id,
                    target_status,
                    "run_cancelled_or_suppressed",
                )
                .await?;
                continue;
            }

            // Defer while the originating turn is still actively executing so `AwaitShell` wins.
            if run_status == "running" {
                continue;
            }

            let payload_computer_id = payload
                .get("computerId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let effective_computer_id = payload_computer_id.or(run_computer_id).or(bot_computer_id);

            let Some((driver, handle)) = self
                .resolve_driver_and_handle(bot_id, effective_computer_id, &payload)
                .await
            else {
                continue;
            };

            let payload_channel_id = payload
                .get("channelId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .or(run_channel_id);
            let command_opt = payload
                .get("title")
                .or_else(|| payload.get("command"))
                .and_then(Value::as_str)
                .map(str::to_owned);

            // 1. First poll unnotified completions non-destructively (atomic ack after DB commit).
            let polled: Option<SandboxShellCompletion> =
                match driver.poll_shell_completions(&handle).await {
                    Ok(list) => list.into_iter().find(|c| c.shell_id == shell_id),
                    Err(err) => {
                        debug!(
                            bot_id = %bot_id,
                            shell_id = %shell_id,
                            error = %err,
                            "poll_shell_completions transient failure"
                        );
                        continue;
                    }
                };

            if let Some(comp) = polled {
                let out = record_shell_completion_and_enqueue_revival(
                    &self.pool,
                    self.wakeup.as_ref(),
                    ShellCompletionRecordInput {
                        bot_id,
                        run_id: Some(run_id),
                        channel_id: comp
                            .channel_id
                            .as_deref()
                            .and_then(|s| Uuid::parse_str(s).ok())
                            .or(payload_channel_id),
                        shell_id: shell_id.clone(),
                        command: comp.command.or(command_opt),
                        status: comp.status,
                        exit_code: comp.exit_code,
                        output_tail: comp.output_tail,
                        elapsed_ms: comp.elapsed_ms,
                        wake_bot: true,
                    },
                )
                .await?;
                if !out.deferred {
                    let _ = driver
                        .ack_shell_completions(&handle, std::slice::from_ref(&shell_id))
                        .await;
                }
                if out.enqueued {
                    enqueued_count += 1;
                }
                continue;
            }

            // 2. Probe non-blocking `await_shell(block_until_ms = 0)` ONLY when this bot has NO
            //    currently running turn (so we never race a cross-turn `AwaitShell` or mutate
            //    `notified` prematurely).
            //    - For `SandboxProviderKind::Docker` (`botseat-computer`), Step 1
            //      (`poll_shell_completions`) is authoritative for eligible revivals; therefore
            //      Step 2 NEVER enqueues a revival on Docker — it only settles stopped/missing/
            //      already-consumed items silently (preventing duplicate wakes).
            //    - For BYO cloud drivers that do not expose `/shell-completions`, Step 2 still
            //      captures terminal completion and enqueues via the permanent PG17 dedupe lock.
            let bot_has_running_turn: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE bot_id = $1 AND status = 'running')",
            )
            .bind(bot_id)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(false);
            if bot_has_running_turn {
                continue;
            }

            match driver
                .await_shell(
                    &handle,
                    &SandboxAwaitShellRequest {
                        bot_id: bot_id.to_string(),
                        shell_id: shell_id.clone(),
                        block_until_ms: Some(0),
                        pattern: None,
                    },
                )
                .await
            {
                Ok(resp) if resp.status == "running" => {}
                Ok(resp) if resp.status == "stopped" => {
                    self.settle_orphaned_or_suppressed_item(
                        item_id,
                        run_id,
                        "cancelled",
                        "computer_restarted_or_stopped",
                    )
                    .await?;
                }
                Ok(resp) if matches!(resp.status.as_str(), "completed" | "failed") => {
                    if driver.provider_kind() == SandboxProviderKind::Docker {
                        // Step 1 (`poll_shell_completions`) already omits items that were consumed
                        // by `AwaitShell` or already acknowledged; settle the stale run_item
                        // silently without enqueuing a duplicate wake.
                        self.settle_orphaned_or_suppressed_item(
                            item_id,
                            run_id,
                            "completed",
                            "already_consumed_or_notified",
                        )
                        .await?;
                    } else {
                        let tail_start = resp.output.len().saturating_sub(4096);
                        let mut valid_start = tail_start;
                        while valid_start < resp.output.len()
                            && !resp.output.is_char_boundary(valid_start)
                        {
                            valid_start += 1;
                        }
                        let out = record_shell_completion_and_enqueue_revival(
                            &self.pool,
                            self.wakeup.as_ref(),
                            ShellCompletionRecordInput {
                                bot_id,
                                run_id: Some(run_id),
                                channel_id: payload_channel_id,
                                shell_id: shell_id.clone(),
                                command: command_opt,
                                status: resp.status,
                                exit_code: resp.exit_code,
                                output_tail: resp.output[valid_start..].to_owned(),
                                elapsed_ms: resp.elapsed_ms,
                                wake_bot: true,
                            },
                        )
                        .await?;
                        if out.enqueued {
                            enqueued_count += 1;
                        }
                    }
                }
                Err(err) if err.code() == "shell_not_found" => {
                    self.settle_orphaned_or_suppressed_item(
                        item_id,
                        run_id,
                        "cancelled",
                        "shell_missing_after_restart",
                    )
                    .await?;
                }
                Err(err) => {
                    debug!(
                        bot_id = %bot_id,
                        shell_id = %shell_id,
                        error = %err,
                        "Non-blocking await_shell probe skipped on transient error"
                    );
                }
                _ => {}
            }
        }

        Ok(enqueued_count)
    }
}

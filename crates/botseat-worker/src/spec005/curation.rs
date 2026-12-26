//! Dreaming scheduler (`Spec 005.2`, evolved from daily memory curation `FP-027`): atomic leasing,
//! material-driven eligibility (new owner messages or external memory changes), owner-timezone
//! next-run scheduling, transcript cursor advancement, and honest `BotRunExecutor` integration.

use std::time::Duration as StdDuration;

use botseat_core::ids::new_uuid_v7;
use botseat_core::memory::DreamRecord;
use botseat_db::{
    DbError, RuntimeRepo, Spec005BotRepo, Spec005CalendarRepo, Spec005DreamRepo, Spec005MemoryRepo,
};
use chrono::{Duration, NaiveTime, Utc};
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::spec005::executor::{
    BotRunExecutor, CurationTurnRequest, build_running_run, spawn_lease_heartbeat,
};

const CURATION_LEASE_SECS: i64 = 300;
const MANUAL_CURATION_LEASE_SECS: i64 = 120;
const CURATION_HEARTBEAT_INTERVAL: StdDuration = StdDuration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurationPassSummary {
    pub processed: usize,
    pub skipped: usize,
    pub completed: usize,
    pub partial: usize,
    pub deferred: usize,
    pub failed: usize,
}

/// Scan `memory_curations` for due bots and let each one dream (or skip / defer honestly).
pub async fn run_due_memory_curations(
    pool: &PgPool,
    worker_id: &str,
    executor: Option<&dyn BotRunExecutor>,
) -> Result<CurationPassSummary, DbError> {
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let cal_repo = Spec005CalendarRepo::new(pool.clone());

    let due_bots = mem_repo.list_due_curations().await?;

    let mut summary = CurationPassSummary {
        processed: 0,
        skipped: 0,
        completed: 0,
        partial: 0,
        deferred: 0,
        failed: 0,
    };

    for bot_id in due_bots {
        let owner = sqlx::query_scalar::<_, String>("SELECT owner_user_id FROM bots WHERE id = $1")
            .bind(bot_id)
            .fetch_one(pool)
            .await?;
        let owner_tz = cal_repo.effective_owner_time_zone(&owner).await?;
        let schedule_time = mem_repo
            .get_or_default_curation(bot_id)
            .await?
            .schedule_time;
        let next_run = compute_next_curation_time(&cal_repo, &owner_tz, schedule_time.as_deref())
            .await
            .ok();
        let Some(status) = dream_once(
            pool,
            bot_id,
            worker_id,
            CURATION_LEASE_SECS,
            next_run,
            "scheduled",
            executor,
        )
        .await?
        else {
            continue;
        };
        summary.processed += 1;
        match status {
            "skipped" => summary.skipped += 1,
            "deferred" => summary.deferred += 1,
            "completed" => summary.completed += 1,
            "partial" => summary.partial += 1,
            _ => summary.failed += 1,
        }
    }

    Ok(summary)
}

/// Run one dream for `bot_id`. Returns `None` when another worker holds the lease.
async fn dream_once(
    pool: &PgPool,
    bot_id: Uuid,
    worker_id: &str,
    lease_secs: i64,
    next_run: Option<chrono::DateTime<Utc>>,
    trigger: &str,
    executor: Option<&dyn BotRunExecutor>,
) -> Result<Option<&'static str>, DbError> {
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let dream_repo = Spec005DreamRepo::new(pool.clone());
    let run_id = new_uuid_v7();
    let lease_owner = format!("{worker_id}:{run_id}");
    if mem_repo
        .claim_curation_lease(bot_id, &lease_owner, lease_secs, run_id)
        .await?
        .is_none()
    {
        return Ok(None);
    }

    let eligibility = dream_repo.check_dream_eligibility(bot_id).await?;
    if let Some(reason) = eligibility.skip_reason() {
        let _ = mem_repo
            .finish_curation_run(
                bot_id,
                &lease_owner,
                run_id,
                "skipped",
                Some(reason),
                None,
                next_run,
            )
            .await?;
        return Ok(Some("skipped"));
    }

    // Honest handling when no `BotRunExecutor` is configured yet (`P0-1`):
    // NEVER fabricate `completed` and NEVER advance `last_run_at`, `next_run_at` or the cursor.
    let Some(exec) = executor else {
        let _ = mem_repo
            .release_curation_lease_deferred(bot_id, &lease_owner, "bot_run_executor_unconfigured")
            .await?;
        return Ok(Some("deferred"));
    };

    let request = CurationTurnRequest {
        run_id,
        bot_id,
        active_fact_count: eligibility.active_count,
        apply_mode: eligibility.apply_mode,
        message_cursor: eligibility.message_cursor,
        trigger: trigger.to_owned(),
    };
    let status = execute_curation_with_run(
        pool,
        &lease_owner,
        next_run,
        eligibility.latest_sequence,
        request,
        exec,
    )
    .await?;
    Ok(Some(status))
}

async fn execute_curation_with_run(
    pool: &PgPool,
    lease_owner: &str,
    next_run: Option<chrono::DateTime<Utc>>,
    fallback_cursor: i64,
    req: CurationTurnRequest,
    exec: &dyn BotRunExecutor,
) -> Result<&'static str, DbError> {
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let dream_repo = Spec005DreamRepo::new(pool.clone());
    let runtime_repo = RuntimeRepo::new(pool.clone());
    let bot_repo = Spec005BotRepo::new(pool.clone());
    let bot_id = req.bot_id;
    let run_id = req.run_id;

    let ownership_epoch = bot_repo
        .get_bot(bot_id)
        .await?
        .map(|b| b.ownership_epoch)
        .unwrap_or(1);
    let mut run = build_running_run(
        run_id,
        bot_id,
        ownership_epoch,
        "curation",
        None,
        None,
        None,
    );
    // Seed the dream journal so even failed dreams keep their trigger and apply mode.
    let seed = DreamRecord::new(&req.trigger, req.apply_mode, req.active_fact_count);
    run.result_summary = Some(json!({ "dream": seed }));
    runtime_repo.insert_run(&run).await?;

    let scope = "curation".to_owned();
    let bot_lease = runtime_repo
        .acquire_bot_lease(bot_id, &scope, run_id, lease_owner, CURATION_LEASE_SECS)
        .await?;

    let hb_stop = CancellationToken::new();
    let hb_task = bot_lease.as_ref().map(|l| {
        spawn_lease_heartbeat(
            pool.clone(),
            bot_id,
            scope.clone(),
            l.lease_token,
            CURATION_LEASE_SECS,
            CURATION_HEARTBEAT_INTERVAL,
            hb_stop.clone(),
        )
    });

    let exec_res = exec.execute_curation_turn(req).await;

    hb_stop.cancel();
    if let Some(t) = hb_task {
        let _ = t.await;
    }
    if let Some(l) = bot_lease {
        let _ = runtime_repo
            .release_bot_lease(bot_id, &scope, l.lease_token)
            .await;
    }

    match exec_res {
        Ok(outcome) => {
            let mut result_summary = outcome.result_summary.unwrap_or_else(|| json!({}));
            let mut record =
                DreamRecord::from_result_summary(Some(&result_summary)).unwrap_or(seed.clone());
            if record.message_cursor == 0 {
                record.message_cursor = fallback_cursor;
            }
            record.partial = record.partial || outcome.partial;
            if record.review.is_none()
                && record.apply_mode == botseat_core::memory::DreamApplyMode::Review
                && record.has_proposals()
            {
                record.review = Some("pending".to_owned());
            }
            let pending = (record.review.as_deref() == Some("pending")).then_some(run_id);
            if let Some(obj) = result_summary.as_object_mut() {
                obj.insert("dream".to_owned(), json!(record));
            }
            let status = if record.partial {
                "partial"
            } else {
                "completed"
            };
            let _ = runtime_repo
                .update_run_status(run_id, "completed", Some(result_summary), None)
                .await?;
            dream_repo
                .record_dream_outcome(bot_id, record.message_cursor, pending)
                .await?;
            let _ = mem_repo
                .finish_curation_run(bot_id, lease_owner, run_id, status, None, None, next_run)
                .await?;
            Ok(status)
        }
        Err(err) => {
            let err_msg = err.to_string();
            let _ = runtime_repo
                .update_run_status(run_id, "failed", None, Some(&err_msg))
                .await;
            let _ = mem_repo
                .finish_curation_run(
                    bot_id,
                    lease_owner,
                    run_id,
                    "failed",
                    None,
                    Some(&err_msg),
                    next_run,
                )
                .await?;
            Ok("failed")
        }
    }
}

async fn compute_next_curation_time(
    cal_repo: &Spec005CalendarRepo,
    owner_tz: &str,
    schedule_time: Option<&str>,
) -> Result<chrono::DateTime<Utc>, DbError> {
    let hhmm = schedule_time.unwrap_or("03:00");
    let (h, m) = hhmm
        .split_once(':')
        .and_then(|(hs, ms)| Some((hs.parse::<u32>().ok()?, ms.parse::<u32>().ok()?)))
        .filter(|&(h, m)| h < 24 && m < 60)
        .unwrap_or((3, 0));

    let now_local = cal_repo.utc_to_local_naive(Utc::now(), owner_tz).await?;
    let tomorrow = now_local.date() + Duration::days(1);
    let next_local = tomorrow.and_time(NaiveTime::from_hms_opt(h, m, 0).unwrap());
    cal_repo.local_naive_to_utc(next_local, owner_tz).await
}

/// Let a single bot dream right now (manual trigger and deterministic tests).
pub async fn run_curation_for_bot(
    pool: &PgPool,
    bot_id: Uuid,
    worker_id: &str,
    executor: Option<&dyn BotRunExecutor>,
) -> Result<Option<String>, DbError> {
    Ok(dream_once(
        pool,
        bot_id,
        worker_id,
        MANUAL_CURATION_LEASE_SECS,
        None,
        "manual",
        executor,
    )
    .await?
    .map(str::to_owned))
}

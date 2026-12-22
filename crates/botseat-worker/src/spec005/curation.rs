//! Daily memory curation scheduler with atomic leasing, skip-if-unchanged optimization,
//! owner-timezone next-run scheduling, and honest `BotRunExecutor` integration (`FP-027`, `P0-1`).

use std::time::Duration as StdDuration;

use botseat_core::ids::new_uuid_v7;
use botseat_db::{DbError, RuntimeRepo, Spec005BotRepo, Spec005CalendarRepo, Spec005MemoryRepo};
use chrono::{Duration, NaiveTime, Utc};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::spec005::executor::{
    BotRunExecutor, CurationTurnRequest, build_running_run, spawn_lease_heartbeat,
};

const CURATION_LEASE_SECS: i64 = 300;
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

/// Scan `memory_curations` for due bots, acquire atomic leases, skip bots without external changes,
/// and either execute curation via `executor` (creating a real `runs` row with `origin='curation'`)
/// OR release the lease as `deferred` without advancing `last_run_at` when `executor` is `None`.
pub async fn run_due_memory_curations(
    pool: &PgPool,
    worker_id: &str,
    executor: Option<&dyn BotRunExecutor>,
) -> Result<CurationPassSummary, DbError> {
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let cal_repo = Spec005CalendarRepo::new(pool.clone());
    let owner_tz = cal_repo.effective_owner_time_zone().await?;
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
        let run_id = new_uuid_v7();
        let lease_owner = format!("{worker_id}:{run_id}");
        let Some(cfg) = mem_repo
            .claim_curation_lease(bot_id, &lease_owner, CURATION_LEASE_SECS, run_id)
            .await?
        else {
            continue;
        };

        summary.processed += 1;
        let next_run =
            compute_next_curation_time(&cal_repo, &owner_tz, cfg.schedule_time.as_deref())
                .await
                .ok();

        let (active_count, has_external_changes) =
            mem_repo.check_curation_eligibility(bot_id).await?;
        if active_count == 0 || !has_external_changes {
            let reason = if active_count == 0 {
                "no_active_facts"
            } else {
                "no_changes_since_last_curation"
            };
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
            summary.skipped += 1;
            continue;
        }

        // Honest handling when no `BotRunExecutor` is configured yet (`P0-1`):
        // NEVER fabricate `completed` and NEVER advance `last_run_at` or `next_run_at`!
        let Some(exec) = executor else {
            let _ = mem_repo
                .release_curation_lease_deferred(
                    bot_id,
                    &lease_owner,
                    "bot_run_executor_unconfigured",
                )
                .await?;
            summary.deferred += 1;
            continue;
        };

        match execute_curation_with_run(
            pool,
            bot_id,
            run_id,
            &lease_owner,
            active_count,
            next_run,
            exec,
        )
        .await?
        {
            "completed" => summary.completed += 1,
            "partial" => summary.partial += 1,
            _ => summary.failed += 1,
        }
    }

    Ok(summary)
}

async fn execute_curation_with_run(
    pool: &PgPool,
    bot_id: Uuid,
    run_id: Uuid,
    lease_owner: &str,
    active_count: i64,
    next_run: Option<chrono::DateTime<Utc>>,
    exec: &dyn BotRunExecutor,
) -> Result<&'static str, DbError> {
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let runtime_repo = RuntimeRepo::new(pool.clone());
    let bot_repo = Spec005BotRepo::new(pool.clone());

    let ownership_epoch = bot_repo
        .get_bot(bot_id)
        .await?
        .map(|b| b.ownership_epoch)
        .unwrap_or(1);
    let run = build_running_run(
        run_id,
        bot_id,
        ownership_epoch,
        "curation",
        None,
        None,
        None,
    );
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

    let exec_res = exec
        .execute_curation_turn(CurationTurnRequest {
            run_id,
            bot_id,
            active_fact_count: active_count,
        })
        .await;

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
            let status = if outcome.partial {
                "partial"
            } else {
                "completed"
            };
            let _ = runtime_repo
                .update_run_status(run_id, "completed", outcome.result_summary, None)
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

/// Expose helper to run curation for a single bot (useful for deterministic tests and manual triggers).
pub async fn run_curation_for_bot(
    pool: &PgPool,
    bot_id: Uuid,
    worker_id: &str,
    executor: Option<&dyn BotRunExecutor>,
) -> Result<Option<String>, DbError> {
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let run_id = new_uuid_v7();
    let lease_owner = format!("{worker_id}:{run_id}");
    if mem_repo
        .claim_curation_lease(bot_id, &lease_owner, 120, run_id)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let (active_count, has_changes) = mem_repo.check_curation_eligibility(bot_id).await?;
    if active_count == 0 || !has_changes {
        let reason = if active_count == 0 {
            "no_active_facts"
        } else {
            "no_changes_since_last_curation"
        };
        let _ = mem_repo
            .finish_curation_run(
                bot_id,
                &lease_owner,
                run_id,
                "skipped",
                Some(reason),
                None,
                None,
            )
            .await?;
        return Ok(Some("skipped".to_owned()));
    }
    let Some(exec) = executor else {
        let _ = mem_repo
            .release_curation_lease_deferred(bot_id, &lease_owner, "bot_run_executor_unconfigured")
            .await?;
        return Ok(Some("deferred".to_owned()));
    };
    let status =
        execute_curation_with_run(pool, bot_id, run_id, &lease_owner, active_count, None, exec)
            .await?;
    Ok(Some(status.to_owned()))
}

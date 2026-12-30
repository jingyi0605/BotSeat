//! Native PostgreSQL 17 `FOR UPDATE SKIP LOCKED` job queue with `lease_token` fencing and dead-lettering.

use botseat_core::enums::{JobQueueName, JobStatus};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{EnqueueJob, JobRecord};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;

/// Notification channel name signaled when jobs are enqueued.
pub const JOBS_NOTIFY_CHANNEL: &str = "botseat_jobs";

/// Outcome of reporting a job failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobFailOutcome {
    /// Re-queued for retry with exponential backoff.
    Requeued,
    /// Attempts exhausted; moved to `dead_letter`.
    DeadLettered,
    /// Provided `lease_token` no longer matches active lease (late worker fenced out).
    StaleLease,
}

#[derive(Debug, Clone)]
pub struct JobQueueRepo {
    pool: PgPool,
}

impl JobQueueRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Enqueue a new persistent job inside an caller-owned transaction (`P1-8` atomic outbox/enqueue).
    /// Returns `Ok(None)` if an active (`queued` or `running`) job with the same `(queue_name, dedupe_key)`
    /// already exists, without aborting the surrounding transaction.
    pub async fn enqueue_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        job: &EnqueueJob,
    ) -> Result<Option<JobRecord>, DbError> {
        let id = new_uuid_v7();
        let max_attempts = job.max_attempts.max(1);

        let row = sqlx::query(
            r#"
            INSERT INTO job_queue (
                id, queue_name, dedupe_key, status, priority, payload, run_at, attempts, max_attempts
            )
            VALUES ($1, $2, $3, 'queued', $4, $5, COALESCE($6, now()), 0, $7)
            ON CONFLICT (queue_name, dedupe_key)
                WHERE dedupe_key IS NOT NULL AND status IN ('queued', 'running')
                DO NOTHING
            RETURNING id, queue_name, dedupe_key, status, priority, payload, run_at,
                      attempts, max_attempts, lease_token, locked_by, lease_expires_at,
                      last_error, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(job.queue_name.as_str())
        .bind(&job.dedupe_key)
        .bind(job.priority)
        .bind(&job.payload)
        .bind(job.run_at)
        .bind(max_attempts)
        .fetch_optional(&mut **tx)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };

        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(JOBS_NOTIFY_CHANNEL)
            .bind(job.queue_name.as_str())
            .execute(&mut **tx)
            .await?;

        Ok(Some(row_to_job(&row)?))
    }

    /// Enqueue a new persistent job and trigger `NOTIFY botseat_jobs`.
    pub async fn enqueue(&self, job: &EnqueueJob) -> Result<JobRecord, DbError> {
        let id = new_uuid_v7();
        let max_attempts = job.max_attempts.max(1);

        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            INSERT INTO job_queue (
                id, queue_name, dedupe_key, status, priority, payload, run_at, attempts, max_attempts
            )
            VALUES ($1, $2, $3, 'queued', $4, $5, COALESCE($6, now()), 0, $7)
            RETURNING id, queue_name, dedupe_key, status, priority, payload, run_at,
                      attempts, max_attempts, lease_token, locked_by, lease_expires_at,
                      last_error, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(job.queue_name.as_str())
        .bind(&job.dedupe_key)
        .bind(job.priority)
        .bind(&job.payload)
        .bind(job.run_at)
        .bind(max_attempts)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "job_dedupe_conflict",
                "An active job with the same (queue_name, dedupe_key) already exists",
            )
        })?;

        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(JOBS_NOTIFY_CHANNEL)
            .bind(job.queue_name.as_str())
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        row_to_job(&row)
    }

    /// Enqueue a persistent job inside an existing business transaction with safe dedupe handling:
    /// if an active `(queue_name, dedupe_key)` job already exists, returns `Ok(None)` without
    /// aborting the outer PostgreSQL transaction.
    pub async fn enqueue_deduped_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        job: &EnqueueJob,
    ) -> Result<Option<JobRecord>, DbError> {
        let id = new_uuid_v7();
        let max_attempts = job.max_attempts.max(1);

        let row = sqlx::query(
            r#"
            INSERT INTO job_queue (
                id, queue_name, dedupe_key, status, priority, payload, run_at, attempts, max_attempts
            )
            VALUES ($1, $2, $3, 'queued', $4, $5, COALESCE($6, now()), 0, $7)
            ON CONFLICT (queue_name, dedupe_key)
                WHERE dedupe_key IS NOT NULL AND status IN ('queued', 'running')
                DO NOTHING
            RETURNING id, queue_name, dedupe_key, status, priority, payload, run_at,
                      attempts, max_attempts, lease_token, locked_by, lease_expires_at,
                      last_error, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(job.queue_name.as_str())
        .bind(&job.dedupe_key)
        .bind(job.priority)
        .bind(&job.payload)
        .bind(job.run_at)
        .bind(max_attempts)
        .fetch_optional(&mut **tx)
        .await?;

        if let Some(ref r) = row {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(JOBS_NOTIFY_CHANNEL)
                .bind(job.queue_name.as_str())
                .execute(&mut **tx)
                .await?;
            return Ok(Some(row_to_job(r)?));
        }

        Ok(None)
    }

    /// Enqueue a job with safe dedupe handling in its own transaction (returns `Ok(None)` if active duplicate exists).
    pub async fn enqueue_deduped(&self, job: &EnqueueJob) -> Result<Option<JobRecord>, DbError> {
        let mut tx = self.pool.begin().await?;
        let rec = Self::enqueue_deduped_in_tx(&mut tx, job).await?;
        tx.commit().await?;
        Ok(rec)
    }

    /// Enqueue a batch of jobs inside a single transaction (fast bulk insertion).
    pub async fn enqueue_batch(&self, jobs: &[EnqueueJob]) -> Result<Vec<Uuid>, DbError> {
        if jobs.is_empty() {
            return Ok(Vec::new());
        }
        let mut tx = self.pool.begin().await?;
        let mut ids = Vec::with_capacity(jobs.len());

        for job in jobs {
            let id = new_uuid_v7();
            let max_attempts = job.max_attempts.max(1);
            sqlx::query(
                r#"
                INSERT INTO job_queue (
                    id, queue_name, dedupe_key, status, priority, payload, run_at, attempts, max_attempts
                )
                VALUES ($1, $2, $3, 'queued', $4, $5, COALESCE($6, now()), 0, $7)
                "#,
            )
            .bind(id)
            .bind(job.queue_name.as_str())
            .bind(&job.dedupe_key)
            .bind(job.priority)
            .bind(&job.payload)
            .bind(job.run_at)
            .bind(max_attempts)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                DbError::from_sqlx_unique(
                    e,
                    "job_dedupe_conflict",
                    "An active job with the same (queue_name, dedupe_key) already exists",
                )
            })?;
            ids.push(id);
        }

        sqlx::query("SELECT pg_notify($1, 'batch')")
            .bind(JOBS_NOTIFY_CHANNEL)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(ids)
    }

    /// Atomically dead-letter exhausted expired running jobs, then claim up to `limit` (clamped `1..=64`)
    /// queued or expired-retriable jobs using `FOR UPDATE SKIP LOCKED` and assign fresh `lease_token`s.
    pub async fn claim_batch(
        &self,
        queues: &[JobQueueName],
        worker_id: &str,
        lease_secs: i64,
        limit: i64,
    ) -> Result<Vec<JobRecord>, DbError> {
        if queues.is_empty() {
            return Ok(Vec::new());
        }
        let clamped_limit = limit.clamp(1, 64);
        let clamped_lease_secs = lease_secs.max(10) as f64;
        let queue_names: Vec<String> = queues.iter().map(|q| q.as_str().to_owned()).collect();

        let mut tx = self.pool.begin().await?;

        // Step 1: Move expired running jobs that have exhausted max_attempts into dead_letter.
        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'dead_letter',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                last_error = COALESCE(last_error, 'lease expired after reaching max_attempts'),
                updated_at = now()
            WHERE id IN (
                SELECT id
                FROM job_queue
                WHERE queue_name = ANY($1)
                  AND status = 'running'
                  AND lease_expires_at < now()
                  AND attempts >= max_attempts
                FOR UPDATE SKIP LOCKED
            )
            "#,
        )
        .bind(&queue_names)
        .execute(&mut *tx)
        .await?;

        // Step 2: Select eligible queued or expired-retriable rows with FOR UPDATE SKIP LOCKED.
        let candidate_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM job_queue
            WHERE queue_name = ANY($1)
              AND (
                  (status = 'queued' AND run_at <= now())
                  OR (status = 'running' AND lease_expires_at < now() AND attempts < max_attempts)
              )
            ORDER BY priority DESC, run_at ASC, id ASC
            LIMIT $2
            FOR UPDATE SKIP LOCKED
            "#,
        )
        .bind(&queue_names)
        .bind(clamped_limit)
        .fetch_all(&mut *tx)
        .await?;

        if candidate_ids.is_empty() {
            tx.commit().await?;
            return Ok(Vec::new());
        }

        let tokens: Vec<Uuid> = (0..candidate_ids.len()).map(|_| new_uuid_v7()).collect();

        let rows = sqlx::query(
            r#"
            UPDATE job_queue AS j
            SET status = 'running',
                locked_by = $3,
                lease_token = batch.new_token,
                lease_expires_at = now() + make_interval(secs => $4),
                attempts = j.attempts + 1,
                updated_at = now()
            FROM unnest($1::uuid[], $2::uuid[]) AS batch(job_id, new_token)
            WHERE j.id = batch.job_id
            RETURNING j.id, j.queue_name, j.dedupe_key, j.status, j.priority, j.payload, j.run_at,
                      j.attempts, j.max_attempts, j.lease_token, j.locked_by, j.lease_expires_at,
                      j.last_error, j.created_at, j.updated_at
            "#,
        )
        .bind(&candidate_ids)
        .bind(&tokens)
        .bind(worker_id)
        .bind(clamped_lease_secs)
        .fetch_all(&mut *tx)
        .await?;

        tx.commit().await?;
        rows.iter().map(row_to_job).collect()
    }

    /// Extend a running job's lease ONLY if `lease_token` still matches.
    pub async fn heartbeat(
        &self,
        job_id: Uuid,
        lease_token: Uuid,
        extend_secs: i64,
    ) -> Result<bool, DbError> {
        let secs = extend_secs.max(10) as f64;
        let res = sqlx::query(
            r#"
            UPDATE job_queue
            SET lease_expires_at = now() + make_interval(secs => $3),
                updated_at = now()
            WHERE id = $1
              AND lease_token = $2
              AND status = 'running'
            "#,
        )
        .bind(job_id)
        .bind(lease_token)
        .bind(secs)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Mark a job completed ONLY if `lease_token` matches (prevents stale workers from overwriting).
    pub async fn complete(&self, job_id: Uuid, lease_token: Uuid) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'completed',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE id = $1
              AND lease_token = $2
              AND status = 'running'
            "#,
        )
        .bind(job_id)
        .bind(lease_token)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Record a job failure fenced by `lease_token`. Re-queues with backoff if `attempts < max_attempts`,
    /// otherwise transitions directly to `dead_letter`.
    pub async fn fail(
        &self,
        job_id: Uuid,
        lease_token: Uuid,
        error: &str,
        backoff_secs: i64,
    ) -> Result<JobFailOutcome, DbError> {
        let backoff = backoff_secs.max(0) as f64;
        let new_status: Option<String> = sqlx::query_scalar(
            r#"
            UPDATE job_queue
            SET status = CASE WHEN attempts < max_attempts THEN 'queued' ELSE 'dead_letter' END,
                run_at = CASE WHEN attempts < max_attempts THEN now() + make_interval(secs => $4) ELSE run_at END,
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                last_error = $3,
                updated_at = now()
            WHERE id = $1
              AND lease_token = $2
              AND status = 'running'
            RETURNING status
            "#,
        )
        .bind(job_id)
        .bind(lease_token)
        .bind(error)
        .bind(backoff)
        .fetch_optional(&self.pool)
        .await?;

        match new_status.as_deref() {
            Some("queued") => Ok(JobFailOutcome::Requeued),
            Some("dead_letter") => Ok(JobFailOutcome::DeadLettered),
            _ => Ok(JobFailOutcome::StaleLease),
        }
    }

    /// Defer a running job back to `queued` WITHOUT consuming an attempt (refunding the +1
    /// increment performed by `claim_batch`), strictly fenced by `lease_token` (`Spec 023` §2.3.1).
    /// Returns `Ok(false)` if the caller already lost its lease token.
    pub async fn defer_without_attempt(
        &self,
        job_id: Uuid,
        lease_token: Uuid,
        delay_secs: i64,
        reason: Option<&str>,
    ) -> Result<bool, DbError> {
        let delay = delay_secs.max(0) as f64;
        let res = sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'queued',
                attempts = GREATEST(attempts - 1, 0),
                run_at = now() + make_interval(secs => $3),
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                last_error = COALESCE($4, last_error),
                updated_at = now()
            WHERE id = $1
              AND lease_token = $2
              AND status = 'running'
            "#,
        )
        .bind(job_id)
        .bind(lease_token)
        .bind(delay)
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Send an asynchronous `NOTIFY botseat_jobs` signal to wake idle consumers promptly.
    pub async fn notify_queue(&self, queue_name: JobQueueName) -> Result<(), DbError> {
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(JOBS_NOTIFY_CHANNEL)
            .bind(queue_name.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Fetch a job record by ID.
    pub async fn get(&self, job_id: Uuid) -> Result<Option<JobRecord>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, queue_name, dedupe_key, status, priority, payload, run_at,
                   attempts, max_attempts, lease_token, locked_by, lease_expires_at,
                   last_error, created_at, updated_at
            FROM job_queue
            WHERE id = $1
            "#,
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_job).transpose()
    }
}

fn row_to_job(row: &sqlx::postgres::PgRow) -> Result<JobRecord, DbError> {
    let status: JobStatus = row.try_get::<String, _>("status")?.parse()?;
    let queue_name: JobQueueName = row.try_get::<String, _>("queue_name")?.parse()?;
    Ok(JobRecord {
        id: row.try_get("id")?,
        queue_name,
        dedupe_key: row.try_get("dedupe_key")?,
        status,
        priority: row.try_get("priority")?,
        payload: row.try_get("payload")?,
        run_at: row.try_get("run_at")?,
        attempts: row.try_get("attempts")?,
        max_attempts: row.try_get("max_attempts")?,
        lease_token: row.try_get("lease_token")?,
        locked_by: row.try_get("locked_by")?,
        lease_expires_at: row.try_get("lease_expires_at")?,
        last_error: row.try_get("last_error")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

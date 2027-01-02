//! Background worker runtime: startup recovery (including stale `outbox_deliveries`
//! `'delivering'` crash recovery), explicit `JobHandler` registry (strictly claiming ONLY
//! registered queues so unregistered Spec 005..011 queues are never silently dropped),
//! 5 periodic maintenance/scheduling loops, and graceful `CancellationToken` drain.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::enterprise::EnterpriseRuntimePolicy;
use botseat_core::enums::JobQueueName;
use botseat_core::event_topics;
use botseat_core::models::{JobRecord, NewEvent};
use botseat_db::{DbError, EventLogRepo, JobQueueRepo, LibraryRepo};
use botseat_plugins::EnterprisePluginPolicyService;
use chrono::Utc;
use serde_json::json;
use sqlx::PgPool;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::plugins::Spec010BackgroundCoordinator;
use crate::push::{ApnsClient, FcmClient, PushNotificationDispatcher};
use crate::usage_projection::{UsageProjectionService, UsageReportedEvent};

/// Callback invoked after background transactions commit events, allowing zero-latency
/// in-process wakeup of SSE/Long-Poll subscribers when running in `--role=all`.
pub type WakeupCallback = Arc<dyn Fn() + Send + Sync>;

/// Lease window (seconds) after which a crashed `outbox_deliveries` `'delivering'` row is reclaimed.
pub const OUTBOX_DELIVERING_STALE_SECS: i64 = 60;

/// Explicit handler trait for a persistent `job_queue` queue name.
/// Only queues with a registered `JobHandler` are claimed by `WorkerRuntime`, preventing
/// unhandled domain queues (owned by Spec 005..011) from being claimed and silently dropped.
#[async_trait]
pub trait JobHandler: Send + Sync {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError>;
}

struct PushQueueHandler {
    dispatcher: PushNotificationDispatcher,
}

#[async_trait]
impl JobHandler for PushQueueHandler {
    async fn handle(&self, _job: &JobRecord) -> Result<(), DbError> {
        let _ = self.dispatcher.drain().await?;
        Ok(())
    }
}

struct MaintenanceQueueHandler {
    pool: PgPool,
    event_log: EventLogRepo,
    keep_latest: i64,
    asset_root: Option<PathBuf>,
}

#[async_trait]
impl JobHandler for MaintenanceQueueHandler {
    async fn handle(&self, _job: &JobRecord) -> Result<(), DbError> {
        let _ = self.event_log.prune_events(self.keep_latest).await?;
        sqlx::query(
            "DELETE FROM notification_presences WHERE expires_at < now() - interval '24 hours'",
        )
        .execute(&self.pool)
        .await?;
        let _ =
            purge_expired_trashed_library_entries(&self.pool, self.asset_root.as_deref()).await?;
        Ok(())
    }
}

/// Permanently delete trashed/archived library entries past their scheduled auto-purge deadline
/// (also applying the persisted `trashRetentionDays` policy to legacy trashed rows) and clean up
/// any resulting orphan blob files from `asset_root`.
pub async fn purge_expired_trashed_library_entries(
    pool: &PgPool,
    asset_root: Option<&Path>,
) -> Result<u64, DbError> {
    let (policy, _) = botseat_db::IdentityRepo::new(pool.clone())
        .load_storage_policy()
        .await
        .unwrap_or_default();
    let repo = LibraryRepo::new(pool.clone());
    let report = repo
        .purge_expired_trashed_entries_with_fallback(Utc::now(), policy.trash_retention_days)
        .await?;
    if report.deleted_entries > 0 {
        if let Some(root) = asset_root {
            for rel_path in &report.deleted_asset_paths {
                let candidate = root.join(rel_path);
                let _ = tokio::fs::remove_file(&candidate).await;
            }
        }
        info!(
            deleted_entries = report.deleted_entries,
            deleted_assets = report.deleted_asset_paths.len(),
            "Automatically purged expired trashed library entries"
        );
    }
    Ok(report.deleted_entries)
}

struct UsageReportedQueueHandler {
    projection: UsageProjectionService,
}

#[async_trait]
impl JobHandler for UsageReportedQueueHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let payload = if job.payload.get("event").and_then(|v| v.as_str()) == Some("usage.reported")
            && let Some(inner) = job.payload.get("payload")
        {
            inner.clone()
        } else {
            job.payload.clone()
        };
        let event: UsageReportedEvent = serde_json::from_value(payload)?;
        let _ = self.projection.project_usage_event(&event).await?;
        Ok(())
    }
}

/// Worker runtime configuration.
#[derive(Clone)]
pub struct WorkerConfig {
    pub worker_id: String,
    pub bot_wake_concurrency: usize,
    pub graceful_drain_timeout: Duration,
    pub job_lease_secs: i64,
    pub event_retention_keep_latest: i64,
    /// Enterprise Hub URL for periodic `model_usage_records` flush (`None` in personal space).
    pub hub_url: Option<String>,
    /// Enterprise Hub instance bearer token for `POST /api/v1/models/usage-reports`.
    pub hub_instance_token: Option<String>,
    /// Enterprise ID for periodic collab outbox flush & directive polling (`None` in personal space).
    pub enterprise_id: Option<String>,
    /// Enterprise instance ID.
    pub instance_id: Option<String>,
    /// Bound enterprise owner user ID.
    pub enterprise_owner_user_id: Option<String>,
    /// Interval for flushing unreported enterprise usage records to Hub.
    pub enterprise_usage_flush_interval: Duration,
    /// Shared secret for decrypting `plugin_connections.secrets_enc` inside Spec 010 loops.
    pub auth_secret: Vec<u8>,
    /// Periodic sweep interval for Spec 010 plugin notifications, event polling, external messaging, and work sync.
    pub plugin_poll_interval: Duration,
    /// Optional content-addressed asset root for removing orphaned blob files when expired trashed library entries are purged.
    pub asset_root: Option<PathBuf>,
    /// Optional external messaging plugin media root for scheduled storage policy auto-cleanup.
    pub plugin_media_root: Option<PathBuf>,
    /// Optional OS sandbox workspace root for scheduled artifact auto-cleanup.
    pub workspace_root: Option<PathBuf>,
    /// Additional server directories excluded from `workspace_root` artifact cleanup.
    pub workspace_exclude_dirs: Vec<PathBuf>,
    /// Interval between scheduled `storage_policy` auto-cleanup passes (default: 1 hour).
    pub storage_auto_cleanup_interval: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        let concurrency = std::env::var("BOTSEAT_WORKER_CONCURRENCY")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(8)
            .clamp(1, 64);
        let hub_url = std::env::var("BOTSEAT_HUB_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let hub_instance_token = std::env::var("BOTSEAT_HUB_INSTANCE_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let enterprise_id = std::env::var("BOTSEAT_ENTERPRISE_ID")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let instance_id = std::env::var("BOTSEAT_INSTANCE_ID")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let enterprise_owner_user_id = std::env::var("BOTSEAT_ENTERPRISE_OWNER_USER_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("BOTSEAT_MEMBER_ID")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        let auth_secret = std::env::var("BOTSEAT_AUTH_SECRET")
            .unwrap_or_else(|_| "dev-insecure-botseat-auth-secret-32b!".to_owned())
            .into_bytes();
        let asset_root = std::env::var("BOTSEAT_ASSET_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        Self {
            worker_id: format!("worker-{}", botseat_core::new_uuid_v7()),
            bot_wake_concurrency: concurrency,
            graceful_drain_timeout: Duration::from_secs(30),
            job_lease_secs: 60,
            event_retention_keep_latest: 100_000,
            hub_url,
            hub_instance_token,
            enterprise_id,
            instance_id,
            enterprise_owner_user_id,
            enterprise_usage_flush_interval: Duration::from_secs(5),
            auth_secret,
            plugin_poll_interval: Duration::from_secs(5),
            asset_root,
            plugin_media_root: None,
            workspace_root: None,
            workspace_exclude_dirs: Vec::new(),
            storage_auto_cleanup_interval: Duration::from_secs(3600),
        }
    }
}

/// Summary produced by startup recovery.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StartupRecoveryReport {
    pub recovered_rounds: u64,
    pub recovered_orphaned_runs: u64,
    pub recovered_durable_jobs: u64,
    pub recovered_stale_outbox: u64,
    pub recovered_request_progress: u64,
    pub recovered_routine_executions: u64,
    pub recovered_outcome_work_items: u64,
    pub recovered_memory_curations: u64,
    pub drained_push_deliveries: usize,
}

/// Handle to a running `WorkerRuntime` supporting bounded graceful drain.
pub struct WorkerHandle {
    tasks: JoinSet<()>,
}

impl WorkerHandle {
    /// Wait for all worker tasks to exit gracefully up to `timeout`, aborting any remaining
    /// tasks if the budget expires.
    pub async fn wait_drained(mut self, timeout: Duration) -> bool {
        let drained = tokio::time::timeout(timeout, async {
            while let Some(res) = self.tasks.join_next().await {
                if let Err(e) = res
                    && !e.is_cancelled()
                {
                    warn!(error = %e, "Worker background task ended with join error");
                }
            }
        })
        .await
        .is_ok();

        if !drained {
            warn!("Worker graceful drain timed out; aborting remaining tasks");
            self.tasks.abort_all();
            while self.tasks.join_next().await.is_some() {}
        }
        drained
    }
}

/// Core background scheduler and queue consumer runtime.
pub struct WorkerRuntime {
    pool: PgPool,
    config: WorkerConfig,
    job_queue: JobQueueRepo,
    event_log: EventLogRepo,
    push_dispatcher: PushNotificationDispatcher,
    usage_projection: UsageProjectionService,
    plugin_coordinator: Arc<Spec010BackgroundCoordinator>,
    handlers: HashMap<JobQueueName, (usize, Arc<dyn JobHandler>)>,
    bot_run_executor: Option<Arc<dyn crate::spec005::BotRunExecutor>>,
    enterprise_policy: Option<Arc<EnterpriseRuntimePolicy>>,
    enterprise_plugin_policy: Option<Arc<EnterprisePluginPolicyService>>,
    project_schedule_bridge: Option<Arc<dyn crate::spec005::routines::ProjectScheduleBridge>>,
    on_event_committed: Option<WakeupCallback>,
}

impl WorkerRuntime {
    /// Create a new `WorkerRuntime` with built-in handlers (`push`, `maintenance`, and
    /// `transcript_project` for `usage.reported` events) pre-registered.
    /// Subsequent specs register their own handlers via `register_handler`.
    pub fn new(
        pool: PgPool,
        config: WorkerConfig,
        apns: Option<Arc<ApnsClient>>,
        fcm: Option<Arc<FcmClient>>,
        on_event_committed: Option<WakeupCallback>,
    ) -> Self {
        let job_queue = JobQueueRepo::new(pool.clone());
        let event_log = EventLogRepo::new(pool.clone());
        let push_dispatcher = PushNotificationDispatcher::new(pool.clone(), apns, fcm)
            .with_auth_secret(config.auth_secret.clone())
            .with_wakeup(on_event_committed.clone());
        let usage_projection = UsageProjectionService::new(pool.clone());
        let plugin_coordinator = Arc::new(
            Spec010BackgroundCoordinator::new(
                pool.clone(),
                config.worker_id.clone(),
                config.auth_secret.clone(),
            )
            .with_wakeup(on_event_committed.clone()),
        );

        let mut handlers: HashMap<JobQueueName, (usize, Arc<dyn JobHandler>)> = HashMap::new();
        handlers.insert(
            JobQueueName::Push,
            (
                1,
                Arc::new(PushQueueHandler {
                    dispatcher: push_dispatcher.clone(),
                }),
            ),
        );
        handlers.insert(
            JobQueueName::Maintenance,
            (
                1,
                Arc::new(MaintenanceQueueHandler {
                    pool: pool.clone(),
                    event_log: event_log.clone(),
                    keep_latest: config.event_retention_keep_latest,
                    asset_root: config.asset_root.clone(),
                }),
            ),
        );
        handlers.insert(
            JobQueueName::TranscriptProject,
            (
                1,
                Arc::new(UsageReportedQueueHandler {
                    projection: usage_projection.clone(),
                }),
            ),
        );

        Self {
            pool,
            config,
            job_queue,
            event_log,
            push_dispatcher,
            usage_projection,
            plugin_coordinator,
            handlers,
            bot_run_executor: None,
            enterprise_policy: None,
            enterprise_plugin_policy: None,
            project_schedule_bridge: None,
            on_event_committed,
        }
    }

    pub fn set_project_schedule_bridge(
        &mut self,
        bridge: Arc<dyn crate::spec005::routines::ProjectScheduleBridge>,
    ) {
        self.project_schedule_bridge = Some(bridge);
    }

    /// Execute a single periodic routine dispatch/skip pass (used by the periodic loop and tests).
    pub async fn run_routine_pass_once(&self) -> Result<(), DbError> {
        self.periodic_routine_pass().await
    }

    /// Attach shared `EnterpriseRuntimePolicy` so Fail-Closed startup reconciliation or
    /// Hub disconnect (`paused_unverified`) blocks background job & routine execution (`P1-1`, `P1-6`).
    pub fn set_enterprise_policy(&mut self, policy: Arc<EnterpriseRuntimePolicy>) {
        let is_ent = self.config.enterprise_id.is_some();
        self.push_dispatcher = self
            .push_dispatcher
            .clone()
            .with_enterprise_policy(Arc::clone(&policy), is_ent);
        self.handlers.insert(
            JobQueueName::Push,
            (
                1,
                Arc::new(PushQueueHandler {
                    dispatcher: self.push_dispatcher.clone(),
                }),
            ),
        );
        self.enterprise_policy = Some(policy);
    }

    /// Attach shared `EnterprisePluginPolicyService` so directive polling invalidates the
    /// unified Server + Worker plugin policy cache immediately.
    pub fn set_enterprise_plugin_policy(&mut self, svc: Arc<EnterprisePluginPolicyService>) {
        if let Some(ref eid) = self.config.enterprise_id
            && let Some(ref hub_url) = self.config.hub_url
        {
            let hook = Arc::new(botseat_plugins::HubEnterprisePluginPolicyHook::new(
                Arc::clone(&svc),
                botseat_plugins::EnterprisePluginHubConfig {
                    is_enterprise: true,
                    hub_url: Some(hub_url.clone()),
                    enterprise_id: Some(eid.clone()),
                    hub_instance_token: self.config.hub_instance_token.clone(),
                    policy_ttl_ms: 60_000,
                },
            ));
            self.plugin_coordinator = Arc::new(
                Spec010BackgroundCoordinator::new(
                    self.pool.clone(),
                    self.config.worker_id.clone(),
                    self.config.auth_secret.clone(),
                )
                .with_wakeup(self.on_event_committed.clone())
                .with_enterprise_policy(Some(eid.clone()), hook),
            );
        }
        self.enterprise_plugin_policy = Some(svc);
    }

    fn is_background_consumption_allowed(&self) -> bool {
        let is_enterprise = self.config.hub_url.is_some() || self.config.enterprise_id.is_some();
        match &self.enterprise_policy {
            Some(policy) => policy.is_background_consumption_allowed(is_enterprise),
            None => true,
        }
    }

    /// Inject the optional `BotRunExecutor` used by periodic Spec 005 runners (e.g. memory curation).
    pub fn set_bot_run_executor(
        &mut self,
        executor: Option<Arc<dyn crate::spec005::BotRunExecutor>>,
    ) {
        self.bot_run_executor = executor;
    }

    /// Register a concrete `JobHandler` for `queue_name` with desired concurrency.
    pub fn register_handler(
        &mut self,
        queue_name: JobQueueName,
        concurrency: usize,
        handler: Arc<dyn JobHandler>,
    ) {
        let conc = concurrency.clamp(1, 64);
        self.handlers.insert(queue_name, (conc, handler));
    }

    /// Return the list of queue names currently registered for claiming.
    pub fn registered_queues(&self) -> Vec<JobQueueName> {
        self.handlers.keys().copied().collect()
    }

    pub fn push_dispatcher(&self) -> &PushNotificationDispatcher {
        &self.push_dispatcher
    }

    pub fn usage_projection(&self) -> &UsageProjectionService {
        &self.usage_projection
    }

    fn notify_wakeup(&self) {
        if let Some(cb) = &self.on_event_committed {
            cb();
        }
    }

    /// Execute deterministic startup recovery before opening queue consumers.
    pub async fn run_startup_recovery(&self) -> Result<StartupRecoveryReport, DbError> {
        let mut report = StartupRecoveryReport::default();

        // 1. recover_rounds: release expired bot_run_leases
        let expired_leases = sqlx::query("DELETE FROM bot_run_leases WHERE expires_at < now()")
            .execute(&self.pool)
            .await?
            .rows_affected();
        report.recovered_rounds = expired_leases;

        // 1b. recover_orphaned_runs: interrupt running runs whose lease expired/disappeared
        // (or non-lease outcome runs stale past 15 minutes) so stale runs do not stay active forever.
        report.recovered_orphaned_runs = sqlx::query(
            r#"
            UPDATE runs r
            SET status = 'interrupted',
                completed_at = COALESCE(completed_at, now()),
                error = COALESCE(error, 'recovered orphaned running run on worker startup'),
                updated_at = now()
            WHERE r.status = 'running'
              AND r.background_work_pending = false
              AND r.request_next_check_at IS NULL
              AND NOT EXISTS (
                  SELECT 1 FROM bot_run_leases l
                  WHERE l.run_id = r.id AND l.expires_at >= now()
              )
              AND (
                  (
                      r.origin <> 'outcome_work_item'
                      AND r.updated_at < now() - interval '60 seconds'
                  )
                  OR (
                      r.origin = 'outcome_work_item'
                      AND r.updated_at < now() - interval '15 minutes'
                  )
              )
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();

        // 2. recover_durable_work: reset expired running jobs back to queued (or dead_letter)
        let dead_lettered = sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'dead_letter',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                last_error = COALESCE(last_error, 'worker restart with exhausted attempts'),
                updated_at = now()
            WHERE status = 'running'
              AND lease_expires_at < now()
              AND attempts >= max_attempts
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        let requeued = sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'queued',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE status = 'running'
              AND lease_expires_at < now()
              AND attempts < max_attempts
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        report.recovered_durable_jobs = dead_lettered + requeued;

        // 3. recover_stale_outbox (P1-6): reclaim crashed `delivering` rows in `outbox_deliveries`
        report.recovered_stale_outbox = self
            .push_dispatcher
            .recover_stale_delivering(OUTBOX_DELIVERING_STALE_SECS)
            .await?;

        // 4. recover_request_progress: reschedule overdue request_next_check_at
        report.recovered_request_progress = sqlx::query(
            r#"
            UPDATE runs
            SET request_next_check_at = now(), updated_at = now()
            WHERE status = 'running'
              AND request_next_check_at IS NOT NULL
              AND request_next_check_at < now() - interval '5 minutes'
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();

        // 5. recover_routine_executions: mark stale orphaned 'running' executions without live runs
        report.recovered_routine_executions = sqlx::query(
            r#"
            UPDATE routine_executions re
            SET status = 'failed',
                completed_at = now(),
                error = COALESCE(error, 'recovered after worker restart')
            WHERE re.status = 'running'
              AND re.started_at < now() - interval '15 minutes'
              AND NOT EXISTS (
                  SELECT 1 FROM runs r WHERE r.id = re.run_id AND r.status IN ('queued', 'running')
              )
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();

        // 6. recover_outcome_work_items: reset orphaned in_progress work items with no active run
        report.recovered_outcome_work_items = sqlx::query(
            r#"
            UPDATE outcome_work_items owi
            SET status = 'queued',
                status_reason = COALESCE(status_reason, 'recovered_on_startup'),
                updated_at = now()
            WHERE owi.status = 'running'
              AND owi.updated_at < now() - interval '15 minutes'
              AND NOT EXISTS (
                  SELECT 1 FROM runs r
                  WHERE r.outcome_work_item_id = owi.id
                    AND r.status IN ('queued', 'running')
              )
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();

        // 7. recover_memory_curation: clear expired curation leases
        report.recovered_memory_curations = sqlx::query(
            r#"
            UPDATE memory_curations
            SET lease_owner_id = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE lease_expires_at IS NOT NULL
              AND lease_expires_at < now()
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();

        // 8. Initial push drain
        let drain = self.push_dispatcher.drain().await?;
        report.drained_push_deliveries = drain.claimed;

        if report.recovered_orphaned_runs > 0
            || report.recovered_durable_jobs > 0
            || report.recovered_stale_outbox > 0
            || report.recovered_routine_executions > 0
            || report.recovered_outcome_work_items > 0
        {
            let _ = self
                .event_log
                .append(&NewEvent {
                    topic: event_topics::RUNTIME_RECOVERED.to_owned(),
                    entity_id: None,
                    payload: json!({
                        "workerId": self.config.worker_id,
                        "recoveredOrphanedRuns": report.recovered_orphaned_runs,
                        "recoveredDurableJobs": report.recovered_durable_jobs,
                        "recoveredStaleOutbox": report.recovered_stale_outbox,
                        "recoveredRoutineExecutions": report.recovered_routine_executions,
                        "recoveredOutcomeWorkItems": report.recovered_outcome_work_items,
                    }),
                })
                .await;
            self.notify_wakeup();
        }

        info!(?report, "Worker startup recovery completed");
        Ok(report)
    }

    /// Spawn queue consumers ONLY for queues with registered `JobHandler`s, plus 5 periodic loops,
    /// bound to `cancel`.
    pub fn start(self: Arc<Self>, cancel: CancellationToken) -> WorkerHandle {
        let mut tasks = JoinSet::new();

        for (&queue_name, &(concurrency, _)) in &self.handlers {
            for slot in 0..concurrency {
                let runtime = Arc::clone(&self);
                let token = cancel.clone();
                tasks.spawn(async move {
                    runtime.run_queue_consumer(queue_name, slot, token).await;
                });
            }
        }

        // 5 periodic loops per Spec 004 §2.3.1:
        // 1. Routine pass (1s)
        {
            let runtime = Arc::clone(&self);
            let token = cancel.clone();
            tasks.spawn(async move {
                runtime
                    .run_periodic(
                        "routine-pass",
                        Duration::from_secs(1),
                        token,
                        |rt| async move { rt.periodic_routine_pass().await },
                    )
                    .await;
            });
        }

        // 2. Push drain (2s)
        {
            let runtime = Arc::clone(&self);
            let token = cancel.clone();
            tasks.spawn(async move {
                runtime
                    .run_periodic(
                        "push-drain",
                        Duration::from_secs(2),
                        token,
                        |rt| async move {
                            let _ = rt
                                .push_dispatcher
                                .recover_stale_delivering(OUTBOX_DELIVERING_STALE_SECS)
                                .await?;
                            let _ = rt.push_dispatcher.drain().await?;
                            Ok(())
                        },
                    )
                    .await;
            });
        }

        // 3. Agent-store reconcile (5s)
        {
            let runtime = Arc::clone(&self);
            let token = cancel.clone();
            tasks.spawn(async move {
                runtime
                    .run_periodic(
                        "agent-store-reconcile",
                        Duration::from_secs(5),
                        token,
                        |rt| async move { rt.periodic_agent_store_reconcile().await },
                    )
                    .await;
            });
        }

        // 4. Memory review pass (5s)
        {
            let runtime = Arc::clone(&self);
            let token = cancel.clone();
            tasks.spawn(async move {
                runtime
                    .run_periodic(
                        "memory-review",
                        Duration::from_secs(5),
                        token,
                        |rt| async move { rt.periodic_memory_review().await },
                    )
                    .await;
            });
        }

        // 5. Stalled wake + presence/event/outbox maintenance (30s)
        {
            let runtime = Arc::clone(&self);
            let token = cancel.clone();
            tasks.spawn(async move {
                runtime
                    .run_periodic(
                        "stalled-wake",
                        Duration::from_secs(30),
                        token,
                        |rt| async move { rt.periodic_stalled_wake_and_maintenance().await },
                    )
                    .await;
            });
        }

        // 6. Enterprise Hub usage report batch flush + collab outbox / retired cleanup / directives sync
        // (active ONLY when `hub_url` is configured — strictly zero calls in personal space)
        if self.config.hub_url.is_some() {
            let runtime = Arc::clone(&self);
            let token = cancel.clone();
            let interval = self.config.enterprise_usage_flush_interval;
            tasks.spawn(async move {
                runtime
                    .run_periodic("enterprise-usage-flush", interval, token, |rt| async move {
                        rt.periodic_enterprise_usage_flush().await
                    })
                    .await;
            });

            let runtime2 = Arc::clone(&self);
            let token2 = cancel.clone();
            tasks.spawn(async move {
                runtime2
                    .run_periodic(
                        "enterprise-collab-and-retired-sync",
                        Duration::from_secs(10),
                        token2,
                        |rt| async move { rt.periodic_enterprise_sync().await },
                    )
                    .await;
            });
        }

        // 7. Spec 010 plugin notifications, event polling, external messaging, reminders & work sync
        {
            let runtime = Arc::clone(&self);
            let token = cancel.clone();
            let interval = self.config.plugin_poll_interval;
            tasks.spawn(async move {
                runtime
                    .run_periodic("spec010-plugins", interval, token, |rt| async move {
                        rt.periodic_spec010_plugins_pass().await
                    })
                    .await;
            });
        }

        // 8. Spec 010.5 dedicated long-poll event supervisor for `events.longPoll == true`
        //    persistent stdio connectors (e.g. WhatsApp new-message wake)
        {
            let runtime = Arc::clone(&self);
            let coord = Arc::clone(&self.plugin_coordinator);
            let token = cancel.clone();
            let allow_bg = Arc::new(move || runtime.is_background_consumption_allowed());
            let lp_handle = coord.spawn_long_poll_supervisor(token, allow_bg);
            tasks.spawn(async move {
                let _ = lp_handle.await;
            });
        }

        // 9. Spec 022.1 periodic storage policy auto-cleanup (throttled hourly; delayed startup)
        {
            let runtime = Arc::clone(&self);
            let token = cancel.clone();
            let interval = self.config.storage_auto_cleanup_interval;
            tasks.spawn(async move {
                tokio::select! {
                    _ = token.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                }
                runtime
                    .run_periodic("storage-policy-cleanup", interval, token, |rt| async move {
                        rt.periodic_storage_policy_cleanup().await
                    })
                    .await;
            });
        }

        WorkerHandle { tasks }
    }

    async fn run_queue_consumer(
        &self,
        queue_name: JobQueueName,
        slot: usize,
        cancel: CancellationToken,
    ) {
        let Some((_, handler)) = self.handlers.get(&queue_name) else {
            return;
        };
        let consumer_id = format!("{}:{}:{}", self.config.worker_id, queue_name.as_str(), slot);
        let queues = [queue_name];
        // Spec 023 §2.3.1: `BotWake` consumers MUST claim 1 job per slot so long foreground or
        // subagent executions never head-of-line block other jobs sitting in a prefetched batch.
        let claim_limit = if queue_name == JobQueueName::BotWake {
            1
        } else {
            4
        };
        let job_hb_interval = Duration::from_secs(((self.config.job_lease_secs / 3).max(2)) as u64);

        loop {
            if cancel.is_cancelled() {
                break;
            }

            if !self.is_background_consumption_allowed() {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                }
                continue;
            }

            match self
                .job_queue
                .claim_batch(
                    &queues,
                    &consumer_id,
                    self.config.job_lease_secs,
                    claim_limit,
                )
                .await
            {
                Ok(jobs) if !jobs.is_empty() => {
                    for job in jobs {
                        if let Some(lease_token) = job.lease_token {
                            debug!(
                                job_id = %job.id,
                                queue = job.queue_name.as_str(),
                                "Executing registered queue job"
                            );
                            let hb_stop = CancellationToken::new();
                            let lease_lost = Arc::new(AtomicBool::new(false));
                            let hb_job_queue = self.job_queue.clone();
                            let hb_job_id = job.id;
                            let hb_lease_secs = self.config.job_lease_secs;
                            let hb_stop_clone = hb_stop.clone();
                            let hb_lost_clone = Arc::clone(&lease_lost);
                            let hb_task = tokio::spawn(async move {
                                let mut ticker = tokio::time::interval(job_hb_interval);
                                ticker.set_missed_tick_behavior(
                                    tokio::time::MissedTickBehavior::Delay,
                                );
                                ticker.tick().await;
                                loop {
                                    tokio::select! {
                                        _ = hb_stop_clone.cancelled() => break,
                                        _ = ticker.tick() => {
                                            match hb_job_queue
                                                .heartbeat(hb_job_id, lease_token, hb_lease_secs)
                                                .await
                                            {
                                                Ok(true) => {}
                                                Ok(false) => {
                                                    hb_lost_clone.store(true, Ordering::Release);
                                                    warn!(
                                                        job_id = %hb_job_id,
                                                        "Job queue lease lost during execution; fencing completion"
                                                    );
                                                    break;
                                                }
                                                Err(e) => {
                                                    warn!(
                                                        job_id = %hb_job_id,
                                                        error = %e,
                                                        "Job queue heartbeat error"
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            });

                            let outcome = handler.handle(&job).await;
                            hb_stop.cancel();
                            let _ = hb_task.await;

                            if lease_lost.load(Ordering::Acquire) {
                                warn!(
                                    job_id = %job.id,
                                    queue = job.queue_name.as_str(),
                                    "Skipping finalization for job whose lease token was lost"
                                );
                                continue;
                            }

                            match outcome {
                                Ok(()) => {
                                    let _ = self.job_queue.complete(job.id, lease_token).await;
                                }
                                Err(DbError::Core(ref core_err))
                                    if matches!(
                                        core_err.code(),
                                        "bot_foreground_busy"
                                            | "channel_turn_ordered_wait"
                                            | "gui_worker_busy"
                                            | "subagent_lease_busy"
                                    ) =>
                                {
                                    let _ = self
                                        .job_queue
                                        .defer_without_attempt(
                                            job.id,
                                            lease_token,
                                            1,
                                            Some(core_err.code()),
                                        )
                                        .await;
                                }
                                Err(err) => {
                                    let backoff = crate::push::retry_backoff_secs(job.attempts);
                                    let _ = self
                                        .job_queue
                                        .fail(job.id, lease_token, &err.to_string(), backoff)
                                        .await;
                                }
                            }
                        }
                    }
                    continue;
                }
                Ok(_) => {}
                Err(e) => {
                    warn!(queue = queue_name.as_str(), error = %e, "Job claim failed");
                }
            }

            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }

    async fn run_periodic<F, Fut>(
        self: &Arc<Self>,
        name: &'static str,
        interval: Duration,
        cancel: CancellationToken,
        f: F,
    ) where
        F: Fn(Arc<Self>) -> Fut,
        Fut: std::future::Future<Output = Result<(), DbError>>,
    {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => {
                    if cancel.is_cancelled() {
                        break;
                    }
                    if let Err(e) = f(Arc::clone(self)).await {
                        error!(loop_name = name, error = %e, "Periodic worker loop error");
                    }
                }
            }
        }
    }

    async fn periodic_routine_pass(&self) -> Result<(), DbError> {
        if !self.is_background_consumption_allowed() {
            let _ = crate::spec005::routines::skip_due_project_routines_while_paused(
                &self.pool,
                self.project_schedule_bridge.as_deref(),
            )
            .await?;
            return Ok(());
        }
        if let Some(bridge) = self.project_schedule_bridge.as_deref() {
            let _ = crate::spec005::routines::flush_pending_project_schedule_skip_reports(
                &self.pool, bridge,
            )
            .await?;
        }
        let _ = crate::spec005::routines::dispatch_due_routines(&self.pool).await?;
        Ok(())
    }

    async fn periodic_agent_store_reconcile(&self) -> Result<(), DbError> {
        let _ = sqlx::query("DELETE FROM bot_run_leases WHERE expires_at < now()")
            .execute(&self.pool)
            .await?;
        let _ = crate::spec005::subagents::reconcile_orphan_subagents(&self.pool, 300).await?;
        Ok(())
    }

    async fn periodic_memory_review(&self) -> Result<(), DbError> {
        if !self.is_background_consumption_allowed() {
            return Ok(());
        }
        let _ = sqlx::query(
            "UPDATE memory_curations SET lease_owner_id = NULL, lease_expires_at = NULL WHERE lease_expires_at < now()",
        )
        .execute(&self.pool)
        .await?;
        let _ = crate::spec005::curation::run_due_memory_curations(
            &self.pool,
            &self.config.worker_id,
            self.bot_run_executor.as_deref(),
        )
        .await?;
        Ok(())
    }

    async fn periodic_stalled_wake_and_maintenance(&self) -> Result<(), DbError> {
        let _ = self
            .push_dispatcher
            .recover_stale_delivering(OUTBOX_DELIVERING_STALE_SECS)
            .await?;
        self.cleanup_expired_presences().await?;
        let _ =
            purge_expired_trashed_library_entries(&self.pool, self.config.asset_root.as_deref())
                .await?;
        let _ = self
            .event_log
            .prune_events(self.config.event_retention_keep_latest)
            .await?;
        Ok(())
    }

    async fn periodic_storage_policy_cleanup(&self) -> Result<(), DbError> {
        let paths = crate::storage_policy::StorageAutoCleanupPaths {
            asset_root: self.config.asset_root.clone(),
            plugin_media_root: self.config.plugin_media_root.clone(),
            workspace_root: self.config.workspace_root.clone(),
            exclude_from_workspace: self.config.workspace_exclude_dirs.clone(),
        };
        let _ =
            crate::storage_policy::run_storage_auto_cleanup_once(&self.pool, &paths, Utc::now())
                .await?;
        Ok(())
    }

    async fn cleanup_expired_presences(&self) -> Result<(), DbError> {
        sqlx::query(
            "DELETE FROM notification_presences WHERE expires_at < now() - interval '24 hours'",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn periodic_enterprise_sync(&self) -> Result<(), DbError> {
        let Some(hub_url) = self.config.hub_url.as_deref() else {
            return Ok(());
        };
        if let Err(err) = crate::enterprise::retry_retired_agent_cleanups(&self.pool).await {
            warn!(error = %err, "Failed retrying retired_agents cleanups");
        }
        let Some(enterprise_id) = self.config.enterprise_id.as_deref() else {
            return Ok(());
        };
        let sync_cfg = crate::enterprise::EnterpriseSyncConfig {
            enterprise_id: enterprise_id.to_owned(),
            hub_url: hub_url.to_owned(),
            hub_instance_token: self.config.hub_instance_token.clone(),
            instance_id: self.config.instance_id.clone(),
            owner_user_id: self.config.enterprise_owner_user_id.clone(),
        };

        // Self-heal startup ownership reconciliation if previously blocked Fail-Closed
        if let Some(ref policy) = self.enterprise_policy
            && !policy.is_ownership_reconciled()
        {
            match crate::enterprise::reconcile_enterprise_ownership_on_startup(
                &self.pool, &sync_cfg,
            )
            .await
            {
                Ok(_) => {
                    policy.mark_ownership_reconciled();
                    info!(
                        enterprise_id,
                        "Enterprise ownership reconciliation recovered; resuming background consumption"
                    );
                }
                Err(err) => {
                    warn!(
                        enterprise_id,
                        error = %err,
                        "Enterprise ownership authority still unverified; keeping background consumption blocked"
                    );
                }
            }
        }

        if let Err(err) =
            crate::enterprise::flush_enterprise_collab_outbox(&self.pool, &sync_cfg, 50).await
        {
            warn!(
                enterprise_id,
                error = %err,
                "Periodic enterprise collab outbox flush failed; will retry on next tick"
            );
        }

        if let Err(err) = crate::enterprise::poll_enterprise_policy_directives_with_plugin_policy(
            &self.pool,
            &sync_cfg,
            self.enterprise_policy.as_deref(),
            self.enterprise_plugin_policy.as_deref(),
        )
        .await
        {
            warn!(
                enterprise_id,
                error = %err,
                "Periodic enterprise policy directive poll failed"
            );
        } else if self
            .enterprise_policy
            .as_ref()
            .is_some_and(|p| p.is_background_consumption_allowed(true))
        {
            if let Some(rp) = self.enterprise_policy.as_deref()
                && let Err(err) =
                    crate::enterprise::sync_enterprise_effective_policy(&sync_cfg, rp).await
            {
                warn!(
                    enterprise_id,
                    error = %err,
                    "Periodic enterprise effective policy sync failed; retaining cached snapshot"
                );
            }
            if let Err(err) =
                crate::enterprise::report_instance_presence(&self.pool, &sync_cfg).await
            {
                // Presence is advisory. Older Hubs may not expose the endpoint yet.
                tracing::debug!(error = %err, "Skipping instance presence update");
            }
        }
        Ok(())
    }

    async fn periodic_enterprise_usage_flush(&self) -> Result<(), DbError> {
        let Some(hub_url) = self.config.hub_url.as_deref() else {
            return Ok(());
        };
        match self
            .usage_projection
            .flush_pending_reports_to_hub(hub_url, self.config.hub_instance_token.as_deref(), 100)
            .await
        {
            Ok(flushed) if flushed > 0 => {
                info!(flushed, "Flushed enterprise model usage batch to Hub");
            }
            Ok(_) => {}
            Err(err) => {
                warn!(error = %err, "Enterprise Hub usage flush deferred; will retry on next tick");
            }
        }
        Ok(())
    }

    async fn periodic_spec010_plugins_pass(&self) -> Result<(), DbError> {
        if !self.is_background_consumption_allowed() {
            return Ok(());
        }
        match self.plugin_coordinator.run_periodic_pass().await {
            Ok(report) => {
                if report.notifications_delivered > 0
                    || report.event_routines_triggered > 0
                    || report.work_connections_synced > 0
                    || report.inbound_bindings_polled > 0
                {
                    self.notify_wakeup();
                }
            }
            Err(err) => {
                warn!(error = %err, "Spec 010 periodic plugins pass error");
            }
        }
        Ok(())
    }
}

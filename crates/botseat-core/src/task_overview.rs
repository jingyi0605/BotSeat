//! Pure read-time Task Overview derivations (`FP-044`).
//!
//! Strictly read-time only: derived states (`waiting_dependency`, `scheduled`, `deferred`,
//! `missed_schedule`, `overdue`, `today`, `snoozed`, `follow_up`) MUST NEVER be persisted back
//! into `outcomes.status` or `outcome_work_items.status`.

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::enums::{OutcomeKind, WorkItemExecutorType};

/// Configurable task overview thresholds loaded from `system_settings(namespace = 'tasks')`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskPolicy {
    /// Grace minutes before a scheduled `action` work item becomes `missed_schedule`.
    pub missed_schedule_grace_minutes: i64,
    /// Default hours to keep recently completed items visible in `/activity`.
    pub recent_completed_hours: i64,
    /// Min/max allowed `recentHours` query param.
    pub min_recent_hours: i64,
    pub max_recent_hours: i64,
    /// Lookahead days for upcoming todos (`due_soon`, `follow_up_soon`, `scheduled_soon`, `auto_run`).
    pub todo_lookahead_days: i64,
    /// Max agent defers per work item.
    pub max_defers: u32,
    /// Max defer horizon in hours.
    pub max_defer_hours: i64,
    /// Minutes an owner message reference stays valid for Bot `CreateTodo` authorization.
    pub todo_auth_window_minutes: i64,
}

impl Default for TaskPolicy {
    fn default() -> Self {
        Self {
            missed_schedule_grace_minutes: 30,
            recent_completed_hours: 24,
            min_recent_hours: 1,
            max_recent_hours: 720,
            todo_lookahead_days: 7,
            max_defers: 3,
            max_defer_hours: 168,
            todo_auth_window_minutes: 60,
        }
    }
}

impl TaskPolicy {
    /// Parse policy overrides from `system_settings(namespace = 'tasks').value` with safe defaults.
    pub fn from_setting_value(value: Option<&Value>) -> Self {
        let mut policy = Self::default();
        let Some(obj) = value.and_then(Value::as_object) else {
            return policy;
        };
        if let Some(v) = obj
            .get("missedScheduleGraceMinutes")
            .and_then(Value::as_i64)
        {
            policy.missed_schedule_grace_minutes = v.clamp(1, 1440);
        }
        if let Some(v) = obj.get("recentCompletedHours").and_then(Value::as_i64) {
            policy.recent_completed_hours = v.clamp(1, 720);
        }
        if let Some(v) = obj.get("minRecentHours").and_then(Value::as_i64) {
            policy.min_recent_hours = v.clamp(1, 720);
        }
        if let Some(v) = obj.get("maxRecentHours").and_then(Value::as_i64) {
            policy.max_recent_hours = v.clamp(policy.min_recent_hours, 2160);
        }
        if let Some(v) = obj.get("todoLookaheadDays").and_then(Value::as_i64) {
            policy.todo_lookahead_days = v.clamp(1, 90);
        }
        if let Some(v) = obj.get("maxDefers").and_then(Value::as_u64) {
            policy.max_defers = (v as u32).clamp(1, 20);
        }
        if let Some(v) = obj.get("maxDeferHours").and_then(Value::as_i64) {
            policy.max_defer_hours = v.clamp(1, 720);
        }
        if let Some(v) = obj.get("todoAuthWindowMinutes").and_then(Value::as_i64) {
            policy.todo_auth_window_minutes = v.clamp(1, 1440);
        }
        policy
    }
}

/// Read-time derived display state for an Outcome work item (`docs/api-and-state-machines.md` §5.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkItemDisplayState {
    Queued,
    Running,
    WaitingDecision,
    WaitingHuman,
    RetryPending,
    NeedsReview,
    Completed,
    Failed,
    Cancelled,
    // Derived-only display states (never persisted in outcome_work_items.status)
    MissedSchedule,
    Deferred,
    Scheduled,
    WaitingDependency,
    // Human persisted states passed through
    Pending,
    Ready,
    InProgress,
    Paused,
    Submitted,
    ReviewPending,
    Accepted,
    Rejected,
}

/// Pure read-time derivation of a work item's display state.
/// Human tasks wait for their start time and dependencies before becoming actionable.
/// Queued agent tasks use the following precedence:
/// 1. `status_reason == "missed_schedule"` -> `MissedSchedule`
/// 2. `scheduled_at > now` -> `Deferred` if `status_reason == "deferred_by_agent"`, else `Scheduled`
/// 3. `has_unfinished_dependency` -> `WaitingDependency`
/// 4. otherwise `Queued`
pub fn derive_work_item_display_state(
    executor_type: WorkItemExecutorType,
    persisted_status: &str,
    status_reason: Option<&str>,
    scheduled_at: Option<DateTime<Utc>>,
    has_unfinished_dependency: bool,
    now: DateTime<Utc>,
) -> WorkItemDisplayState {
    if executor_type == WorkItemExecutorType::Human
        && matches!(
            persisted_status,
            "pending" | "ready" | "queued" | "rejected"
        )
    {
        if scheduled_at.is_some_and(|start| start > now) {
            return WorkItemDisplayState::Scheduled;
        }
        if has_unfinished_dependency {
            return WorkItemDisplayState::WaitingDependency;
        }
        // Older plans persisted the agent's initial status for human tasks too.
        if persisted_status == "queued" {
            return WorkItemDisplayState::Ready;
        }
    }
    if executor_type == WorkItemExecutorType::Agent && persisted_status == "queued" {
        if status_reason == Some("missed_schedule") {
            return WorkItemDisplayState::MissedSchedule;
        }
        if scheduled_at.is_some_and(|s| s > now) {
            if status_reason == Some("deferred_by_agent") {
                return WorkItemDisplayState::Deferred;
            }
            return WorkItemDisplayState::Scheduled;
        }
        if has_unfinished_dependency {
            return WorkItemDisplayState::WaitingDependency;
        }
        return WorkItemDisplayState::Queued;
    }

    match persisted_status {
        "queued" => WorkItemDisplayState::Queued,
        "running" => WorkItemDisplayState::Running,
        "waiting_decision" => WorkItemDisplayState::WaitingDecision,
        "waiting_human" => WorkItemDisplayState::WaitingHuman,
        "retry_pending" => WorkItemDisplayState::RetryPending,
        "needs_review" => WorkItemDisplayState::NeedsReview,
        "completed" => WorkItemDisplayState::Completed,
        "failed" => WorkItemDisplayState::Failed,
        "cancelled" => WorkItemDisplayState::Cancelled,
        "pending" => WorkItemDisplayState::Pending,
        "ready" => WorkItemDisplayState::Ready,
        "in_progress" => WorkItemDisplayState::InProgress,
        "paused" => WorkItemDisplayState::Paused,
        "submitted" => WorkItemDisplayState::Submitted,
        "review_pending" => WorkItemDisplayState::ReviewPending,
        "accepted" => WorkItemDisplayState::Accepted,
        "rejected" => WorkItemDisplayState::Rejected,
        _ => WorkItemDisplayState::Queued,
    }
}

/// Read-time derived display state for a tracked foreground request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestDisplayState {
    Queued,
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Cancelled,
}

pub fn derive_request_display_state(
    run_status: &str,
    has_pending_approval: bool,
) -> RequestDisplayState {
    if has_pending_approval && run_status != "cancelled" {
        return RequestDisplayState::WaitingApproval;
    }
    match run_status {
        "queued" => RequestDisplayState::Queued,
        "running" => RequestDisplayState::Running,
        "completed" => RequestDisplayState::Completed,
        "failed" | "interrupted" => RequestDisplayState::Failed,
        "cancelled" => RequestDisplayState::Cancelled,
        _ => RequestDisplayState::Queued,
    }
}

/// Pure overdue overlay predicate: `due_at != None && !finished && due_at < now`.
/// Items without a `due_at` NEVER render as overdue.
pub fn is_overdue(due_at: Option<DateTime<Utc>>, finished: bool, now: DateTime<Utc>) -> bool {
    !finished && due_at.is_some_and(|d| d < now)
}

/// Compute local calendar date for `dt` given a fixed UTC offset in minutes (default 0 = UTC).
pub fn local_date_of(dt: DateTime<Utc>, utc_offset_minutes: i32) -> NaiveDate {
    let clamped = utc_offset_minutes.clamp(-14 * 60, 14 * 60);
    let offset = FixedOffset::east_opt(clamped * 60)
        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC offset"));
    dt.with_timezone(&offset).date_naive()
}

/// Read-time attention bucket for `kind = todo` in `/api/v0/needs-me`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeTodoAttention {
    Overdue,
    Today,
    FollowUp,
    Suggested,
}

impl OutcomeTodoAttention {
    /// Priority rank: `overdue(0) > today(1) / follow_up(1) > suggested(2)`.
    pub const fn priority_rank(&self) -> u8 {
        match self {
            Self::Overdue => 0,
            Self::Today | Self::FollowUp => 1,
            Self::Suggested => 2,
        }
    }
}

/// Derive immediate attention reason for a `todo` Outcome (`FP-044` §5.3).
pub fn derive_outcome_todo_attention(
    status: &str,
    due_at: Option<DateTime<Utc>>,
    follow_up_at: Option<DateTime<Utc>>,
    snooze_until: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    utc_offset_minutes: i32,
) -> Option<OutcomeTodoAttention> {
    if matches!(status, "accepted" | "cancelled") {
        return None;
    }
    if status == "suggested" {
        return Some(OutcomeTodoAttention::Suggested);
    }
    if status == "waiting" && snooze_until.is_some_and(|s| s > now) {
        return None;
    }
    if is_overdue(due_at, false, now) {
        return Some(OutcomeTodoAttention::Overdue);
    }
    let today = local_date_of(now, utc_offset_minutes);
    if due_at.is_some_and(|d| local_date_of(d, utc_offset_minutes) == today) {
        return Some(OutcomeTodoAttention::Today);
    }
    if follow_up_at.is_some_and(|f| f <= now || local_date_of(f, utc_offset_minutes) == today) {
        return Some(OutcomeTodoAttention::FollowUp);
    }
    None
}

/// Read-time upcoming reason for `todo` and `scheduled_once` Outcomes (`FP-044` §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeTodoUpcomingReason {
    PrepareNow,
    DueSoon,
    FollowUpSoon,
    ScheduledSoon,
    AutoRun,
}

impl OutcomeTodoUpcomingReason {
    /// Priority rank: `prepare_now(0)` pinned at top, then `due_soon(1) > follow_up_soon(2) > scheduled_soon(3) > auto_run(4)`.
    pub const fn priority_rank(&self) -> u8 {
        match self {
            Self::PrepareNow => 0,
            Self::DueSoon => 1,
            Self::FollowUpSoon => 2,
            Self::ScheduledSoon => 3,
            Self::AutoRun => 4,
        }
    }
}

/// Derived upcoming entry for `upcomingTodos`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutcomeTodoUpcoming {
    pub reason: OutcomeTodoUpcomingReason,
    pub target_at: DateTime<Utc>,
}

/// Schedule fields for deriving upcoming todo / `scheduled_once` projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TodoScheduleInput<'a> {
    pub kind: OutcomeKind,
    pub status: &'a str,
    pub due_at: Option<DateTime<Utc>>,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub prepare_at: Option<DateTime<Utc>>,
    pub follow_up_at: Option<DateTime<Utc>>,
}

/// Derive upcoming reason for a `todo` or `scheduled_once` Outcome within `policy.todo_lookahead_days`.
pub fn derive_outcome_todo_upcoming(
    input: &TodoScheduleInput<'_>,
    now: DateTime<Utc>,
    policy: TaskPolicy,
) -> Option<OutcomeTodoUpcoming> {
    if matches!(input.status, "accepted" | "cancelled") {
        return None;
    }
    let horizon = now + Duration::days(policy.todo_lookahead_days);

    if let Some(prep) = input.prepare_at
        && prep <= now
    {
        let target = input.scheduled_at.or(input.due_at).unwrap_or(prep);
        if target > now {
            return Some(OutcomeTodoUpcoming {
                reason: OutcomeTodoUpcomingReason::PrepareNow,
                target_at: target,
            });
        }
    }

    match input.kind {
        OutcomeKind::ScheduledOnce => {
            if let Some(sched) = input.scheduled_at
                && sched > now
                && sched <= horizon
            {
                return Some(OutcomeTodoUpcoming {
                    reason: OutcomeTodoUpcomingReason::AutoRun,
                    target_at: sched,
                });
            }
            None
        }
        OutcomeKind::Todo => {
            if let Some(due) = input.due_at
                && due > now
                && due <= horizon
            {
                return Some(OutcomeTodoUpcoming {
                    reason: OutcomeTodoUpcomingReason::DueSoon,
                    target_at: due,
                });
            }
            if let Some(fu) = input.follow_up_at
                && fu > now
                && fu <= horizon
            {
                return Some(OutcomeTodoUpcoming {
                    reason: OutcomeTodoUpcomingReason::FollowUpSoon,
                    target_at: fu,
                });
            }
            if let Some(sched) = input.scheduled_at
                && sched > now
                && sched <= horizon
            {
                return Some(OutcomeTodoUpcoming {
                    reason: OutcomeTodoUpcomingReason::ScheduledSoon,
                    target_at: sched,
                });
            }
            None
        }
        _ => None,
    }
}

/// Read-time display state for a `todo` Outcome (`FP-044`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeTodoDisplayState {
    Suggested,
    Overdue,
    Today,
    FollowUp,
    Snoozed,
    Open,
    Waiting,
    Accepted,
    Cancelled,
}

pub fn derive_outcome_todo_display_state(
    status: &str,
    due_at: Option<DateTime<Utc>>,
    follow_up_at: Option<DateTime<Utc>>,
    snooze_until: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    utc_offset_minutes: i32,
) -> OutcomeTodoDisplayState {
    match status {
        "accepted" => return OutcomeTodoDisplayState::Accepted,
        "cancelled" => return OutcomeTodoDisplayState::Cancelled,
        "suggested" => return OutcomeTodoDisplayState::Suggested,
        _ => {}
    }
    if status == "waiting" && snooze_until.is_some_and(|s| s > now) {
        return OutcomeTodoDisplayState::Snoozed;
    }
    if let Some(att) = derive_outcome_todo_attention(
        status,
        due_at,
        follow_up_at,
        snooze_until,
        now,
        utc_offset_minutes,
    ) {
        return match att {
            OutcomeTodoAttention::Overdue => OutcomeTodoDisplayState::Overdue,
            OutcomeTodoAttention::Today => OutcomeTodoDisplayState::Today,
            OutcomeTodoAttention::FollowUp => OutcomeTodoDisplayState::FollowUp,
            OutcomeTodoAttention::Suggested => OutcomeTodoDisplayState::Suggested,
        };
    }
    if status == "waiting" {
        OutcomeTodoDisplayState::Waiting
    } else {
        OutcomeTodoDisplayState::Open
    }
}

/// Urgency rank helper for stable todo sorting: `high(0) < normal(1) < low(2)`.
pub fn urgency_rank(urgency: &str) -> u8 {
    match urgency {
        "high" => 0,
        "normal" => 1,
        "low" => 2,
        _ => 1,
    }
}

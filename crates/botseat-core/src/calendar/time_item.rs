//! Unified `TimeItem` projection model shared across `/api/v0/schedule`, ICS feeds, and CalDAV (`FP-037`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const ICS_WINDOW_PAST_DAYS: i64 = 30;
pub const ICS_WINDOW_FUTURE_DAYS: i64 = 180;
pub const CALDAV_MAX_WINDOW_ITEMS: usize = 1_000;

/// All 10 unified schedule item categories (`Spec 005` §12.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeItemKind {
    GoalDue,
    WorkItem,
    HumanTask,
    Todo,
    FollowUp,
    RoutineRun,
    ScheduledOnce,
    Note,
    GroupTask,
    ExternalEvent,
}

impl TimeItemKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::GoalDue => "goal_due",
            Self::WorkItem => "work_item",
            Self::HumanTask => "human_task",
            Self::Todo => "todo",
            Self::FollowUp => "follow_up",
            Self::RoutineRun => "routine_run",
            Self::ScheduledOnce => "scheduled_once",
            Self::Note => "note",
            Self::GroupTask => "group_task",
            Self::ExternalEvent => "external_event",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "goal_due" => Some(Self::GoalDue),
            "work_item" => Some(Self::WorkItem),
            "human_task" => Some(Self::HumanTask),
            "todo" => Some(Self::Todo),
            "follow_up" => Some(Self::FollowUp),
            "routine_run" => Some(Self::RoutineRun),
            "scheduled_once" => Some(Self::ScheduledOnce),
            "note" => Some(Self::Note),
            "group_task" => Some(Self::GroupTask),
            "external_event" => Some(Self::ExternalEvent),
            _ => None,
        }
    }

    /// Whether this kind may be exposed in read-only ICS feeds or CalDAV collections.
    /// `external_event` and `group_task` are NEVER exported externally.
    pub const fn is_exposed_to_ics_or_caldav(&self) -> bool {
        !matches!(self, Self::ExternalEvent | Self::GroupTask)
    }
}

/// Read-only schedule projection item (`id` formatted as `<kind>:<sourceId>[:<suffix>]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeItem {
    pub id: String,
    pub kind: TimeItemKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub start_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_at: Option<DateTime<Utc>>,
    pub all_day: bool,
    pub editable: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deep_link: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Deterministic stable iCalendar UID shared identically between ICS feeds and CalDAV.
pub fn stable_ical_uid(item_id: &str) -> String {
    let sanitized: String = item_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("{sanitized}@botseat.local")
}

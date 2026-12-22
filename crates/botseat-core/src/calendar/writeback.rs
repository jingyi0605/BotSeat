//! Authoritative CalDAV write-back matrix (`Spec 005` §12.5, `docs/api-and-tools.md` §3.1).

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::calendar::icalendar::ParsedCalendarComponent;
use crate::calendar::time_item::{TimeItem, TimeItemKind};
use crate::error::CoreError;

pub const MIN_ESTIMATE_MINUTES: i32 = 1;
pub const MAX_ESTIMATE_MINUTES: i32 = 10_080;

/// Parsed target item pattern (`<kind>:<uuid>[:<suffix>]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalDavWriteBackTarget {
    GoalDue(Uuid),
    WorkItem(Uuid),
    WorkItemDue(Uuid),
    HumanTask(Uuid),
    HumanTaskDue(Uuid),
    Todo(Uuid),
    TodoDue(Uuid),
    ScheduledOnce(Uuid),
    ReadOnly(String),
}

impl CalDavWriteBackTarget {
    pub fn parse(item_id: &str) -> Self {
        let parts: Vec<&str> = item_id.split(':').collect();
        if parts.len() < 2 {
            return Self::ReadOnly(item_id.to_owned());
        }
        let Ok(uuid) = Uuid::parse_str(parts[1]) else {
            return Self::ReadOnly(item_id.to_owned());
        };
        let suffix = parts.get(2).copied();
        match (parts[0], suffix) {
            ("goal_due", None) => Self::GoalDue(uuid),
            ("work_item", None) => Self::WorkItem(uuid),
            ("work_item", Some("due")) => Self::WorkItemDue(uuid),
            ("human_task", None) => Self::HumanTask(uuid),
            ("human_task", Some("due")) => Self::HumanTaskDue(uuid),
            ("todo", None) => Self::Todo(uuid),
            ("todo", Some("due")) => Self::TodoDue(uuid),
            ("scheduled_once", None) => Self::ScheduledOnce(uuid),
            _ => Self::ReadOnly(item_id.to_owned()),
        }
    }
}

/// Concrete business mutation produced by `evaluate_caldav_put` / `evaluate_caldav_delete`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalDavWriteBackCommand {
    /// Update `outcomes.due_at` (`goal_due:<id>`).
    SetOutcomeDue {
        outcome_id: Uuid,
        due_at: Option<DateTime<Utc>>,
    },
    /// Update `outcome_work_items.scheduled_at` / `estimate_minutes` / `due_at`.
    SetWorkItemSchedule {
        work_item_id: Uuid,
        scheduled_at: Option<DateTime<Utc>>,
        estimate_minutes: Option<i32>,
        due_at: Option<DateTime<Utc>>,
    },
    /// Update owner's `todo` outcome (`scheduledAt` / `dueAt` / `title`).
    UpdateTodo {
        outcome_id: Uuid,
        title: Option<String>,
        scheduled_at: Option<DateTime<Utc>>,
        due_at: Option<DateTime<Utc>>,
        complete: bool,
    },
    /// Cancel owner's `todo` outcome (recoverable).
    CancelTodo { outcome_id: Uuid },
    /// Update `scheduled_once` outcome (`scheduledAt` / `title`).
    UpdateScheduledOnce {
        outcome_id: Uuid,
        title: Option<String>,
        scheduled_at: Option<DateTime<Utc>>,
    },
    /// Cancel unstarted `scheduled_once` outcome.
    CancelScheduledOnce { outcome_id: Uuid },
    /// Create a brand-new owner `todo` (NEVER creates goal/routine or wakes any Bot).
    CreateOwnerTodo {
        client_uid: String,
        title: String,
        scheduled_at: Option<DateTime<Utc>>,
        due_at: Option<DateTime<Utc>>,
    },
    /// No business table change needed (only client extras saved or ignored fields).
    NoOp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalDavWriteBackOutcome {
    pub command: CalDavWriteBackCommand,
    /// Per RFC 4791 §5.3.4: omit response `ETag` whenever fields were ignored, coerced (e.g.
    /// all-day on timed item), or a brand-new resource was normalized.
    pub omit_etag: bool,
    pub ignored_fields: Vec<String>,
}

/// Evaluate a CalDAV `PUT` request against an existing `TimeItem` (or `None` when UID is new).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_caldav_put(
    account_writable: bool,
    account_allows_todo: bool,
    in_tasks_collection: bool,
    existing: Option<&TimeItem>,
    parsed: &ParsedCalendarComponent,
    resolved_start: Option<DateTime<Utc>>,
    resolved_end: Option<DateTime<Utc>>,
    resolved_due: Option<DateTime<Utc>>,
    was_all_day_input: bool,
    now: DateTime<Utc>,
) -> Result<CalDavWriteBackOutcome, CoreError> {
    if !account_writable {
        return Err(CoreError::forbidden(
            "caldav_read_only",
            "This CalDAV sync account is read-only",
        ));
    }

    if parsed.has_unsupported_recurrence_or_attendees {
        return Err(CoreError::forbidden(
            "caldav_unsupported_property",
            parsed.unsupported_reason.clone().unwrap_or_else(|| {
                "Recurrence and attendee properties are not supported".to_owned()
            }),
        ));
    }

    // Creation path: UID does not exist yet -> ONLY creates an owner's Todo
    let Some(item) = existing else {
        if !account_allows_todo {
            return Err(CoreError::forbidden(
                "caldav_todo_disabled",
                "Creating new items via CalDAV requires the 'todo' kind to be enabled on this sync account",
            ));
        }
        let client_uid = parsed
            .uid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::validation("invalid_icalendar", "PUT resource requires a non-empty UID")
            })?
            .to_owned();
        let title = parsed
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled Todo")
            .to_owned();
        let (scheduled_at, due_at) = if in_tasks_collection {
            (None, resolved_due.or(resolved_start))
        } else {
            (resolved_start, resolved_due)
        };
        return Ok(CalDavWriteBackOutcome {
            command: CalDavWriteBackCommand::CreateOwnerTodo {
                client_uid,
                title,
                scheduled_at,
                due_at,
            },
            omit_etag: true,
            ignored_fields: Vec::new(),
        });
    };

    // Existing item update path: governed by `TimeItem.editable` master gate and mapping table
    let mut ignored_fields = Vec::new();
    let mut omit_etag = false;
    let target = CalDavWriteBackTarget::parse(&item.id);

    let summary_changed = parsed
        .summary
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty() && s != item.title);

    if !item.editable {
        if resolved_start.is_some() || resolved_end.is_some() || resolved_due.is_some() {
            ignored_fields.push("time".to_owned());
            omit_etag = true;
        }
        if summary_changed {
            ignored_fields.push("SUMMARY".to_owned());
            omit_etag = true;
        }
        return Ok(CalDavWriteBackOutcome {
            command: CalDavWriteBackCommand::NoOp,
            omit_etag,
            ignored_fields,
        });
    }

    match target {
        CalDavWriteBackTarget::GoalDue(outcome_id) => {
            if summary_changed {
                ignored_fields.push("SUMMARY".to_owned());
                omit_etag = true;
            }
            let due = resolved_due.or(resolved_start);
            Ok(CalDavWriteBackOutcome {
                command: CalDavWriteBackCommand::SetOutcomeDue {
                    outcome_id,
                    due_at: due,
                },
                omit_etag,
                ignored_fields,
            })
        }
        CalDavWriteBackTarget::WorkItem(work_item_id) => {
            if summary_changed {
                ignored_fields.push("SUMMARY".to_owned());
                omit_etag = true;
            }
            if parsed.status.as_deref() == Some("COMPLETED") {
                ignored_fields.push("STATUS".to_owned());
                omit_etag = true;
            }
            if was_all_day_input {
                omit_etag = true;
            }
            let estimate_minutes = match (resolved_start, resolved_end) {
                (Some(s), Some(e)) if e > s => {
                    let mins = (e - s).num_minutes().clamp(
                        i64::from(MIN_ESTIMATE_MINUTES),
                        i64::from(MAX_ESTIMATE_MINUTES),
                    ) as i32;
                    Some(mins)
                }
                _ => None,
            };
            Ok(CalDavWriteBackOutcome {
                command: CalDavWriteBackCommand::SetWorkItemSchedule {
                    work_item_id,
                    scheduled_at: resolved_start,
                    estimate_minutes,
                    due_at: None,
                },
                omit_etag,
                ignored_fields,
            })
        }
        CalDavWriteBackTarget::HumanTask(work_item_id) => {
            if summary_changed {
                ignored_fields.push("SUMMARY".to_owned());
                omit_etag = true;
            }
            if was_all_day_input {
                omit_etag = true;
            }
            let estimate_minutes = match (resolved_start, resolved_end) {
                (Some(s), Some(e)) if e > s => {
                    let mins = (e - s).num_minutes().clamp(
                        i64::from(MIN_ESTIMATE_MINUTES),
                        i64::from(MAX_ESTIMATE_MINUTES),
                    ) as i32;
                    Some(mins)
                }
                _ => None,
            };
            Ok(CalDavWriteBackOutcome {
                command: CalDavWriteBackCommand::SetWorkItemSchedule {
                    work_item_id,
                    scheduled_at: resolved_start,
                    estimate_minutes,
                    due_at: resolved_due,
                },
                omit_etag,
                ignored_fields,
            })
        }
        CalDavWriteBackTarget::HumanTaskDue(work_item_id) => {
            if summary_changed {
                ignored_fields.push("SUMMARY".to_owned());
                omit_etag = true;
            }
            Ok(CalDavWriteBackOutcome {
                command: CalDavWriteBackCommand::SetWorkItemSchedule {
                    work_item_id,
                    scheduled_at: None,
                    estimate_minutes: None,
                    due_at: resolved_due.or(resolved_start),
                },
                omit_etag,
                ignored_fields,
            })
        }
        CalDavWriteBackTarget::Todo(outcome_id) | CalDavWriteBackTarget::TodoDue(outcome_id) => {
            let is_due_variant = matches!(target, CalDavWriteBackTarget::TodoDue(_));
            if was_all_day_input && !is_due_variant {
                omit_etag = true;
            }
            let already_completed =
                matches!(item.status.as_str(), "completed" | "accepted" | "done");
            let wants_complete =
                in_tasks_collection && parsed.status.as_deref() == Some("COMPLETED");
            if in_tasks_collection
                && already_completed
                && parsed.status.as_deref() != Some("COMPLETED")
            {
                // Reopening a completed todo via CalDAV is ignored per Spec 005 §12.5
                ignored_fields.push("STATUS".to_owned());
                omit_etag = true;
            }
            let title = parsed
                .summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let (scheduled_at, due_at) = if is_due_variant {
                (None, resolved_due.or(resolved_start))
            } else {
                (resolved_start, resolved_due)
            };
            Ok(CalDavWriteBackOutcome {
                command: CalDavWriteBackCommand::UpdateTodo {
                    outcome_id,
                    title,
                    scheduled_at,
                    due_at,
                    complete: wants_complete && !already_completed,
                },
                omit_etag,
                ignored_fields,
            })
        }
        CalDavWriteBackTarget::ScheduledOnce(outcome_id) => {
            if was_all_day_input {
                omit_etag = true;
            }
            if let Some(sched) = resolved_start
                && sched <= now
            {
                return Err(CoreError::forbidden(
                    "caldav_past_schedule_forbidden",
                    "scheduled_once cannot be moved into the past",
                ));
            }
            let title = parsed
                .summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Ok(CalDavWriteBackOutcome {
                command: CalDavWriteBackCommand::UpdateScheduledOnce {
                    outcome_id,
                    title,
                    scheduled_at: resolved_start,
                },
                omit_etag,
                ignored_fields,
            })
        }
        CalDavWriteBackTarget::WorkItemDue(_) | CalDavWriteBackTarget::ReadOnly(_) => {
            if summary_changed {
                ignored_fields.push("SUMMARY".to_owned());
            }
            if resolved_start.is_some() || resolved_end.is_some() || resolved_due.is_some() {
                ignored_fields.push("time".to_owned());
            }
            Ok(CalDavWriteBackOutcome {
                command: CalDavWriteBackCommand::NoOp,
                omit_etag: true,
                ignored_fields,
            })
        }
    }
}

/// Evaluate a CalDAV `DELETE` request strictly per `Spec 005` §12.5:
/// - `todo` -> cancel todo (recoverable)
/// - unstarted `scheduled_once` -> cancel scheduled_once
/// - `goal_due` -> clear due date (do NOT cancel goal)
/// - all other types -> `403 Forbidden`
pub fn evaluate_caldav_delete(
    account_writable: bool,
    item: &TimeItem,
    now: DateTime<Utc>,
) -> Result<CalDavWriteBackCommand, CoreError> {
    if !account_writable {
        return Err(CoreError::forbidden(
            "caldav_read_only",
            "This CalDAV sync account is read-only",
        ));
    }

    match CalDavWriteBackTarget::parse(&item.id) {
        CalDavWriteBackTarget::Todo(outcome_id) | CalDavWriteBackTarget::TodoDue(outcome_id) => {
            Ok(CalDavWriteBackCommand::CancelTodo { outcome_id })
        }
        CalDavWriteBackTarget::ScheduledOnce(outcome_id) => {
            if item.start_at <= now
                || matches!(item.status.as_str(), "running" | "completed" | "accepted")
            {
                return Err(CoreError::forbidden(
                    "caldav_delete_forbidden",
                    "Only unstarted scheduled_once items can be deleted via CalDAV",
                ));
            }
            Ok(CalDavWriteBackCommand::CancelScheduledOnce { outcome_id })
        }
        CalDavWriteBackTarget::GoalDue(outcome_id) => Ok(CalDavWriteBackCommand::SetOutcomeDue {
            outcome_id,
            due_at: None,
        }),
        _ => {
            let kind_name = match item.kind {
                TimeItemKind::WorkItem => "work_item",
                TimeItemKind::HumanTask => "human_task",
                TimeItemKind::RoutineRun => "routine_run",
                TimeItemKind::FollowUp => "follow_up",
                TimeItemKind::Note => "note",
                _ => "this item type",
            };
            Err(CoreError::forbidden(
                "caldav_delete_forbidden",
                format!("Deleting {kind_name} via CalDAV is forbidden"),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use serde_json::json;

    use super::*;

    fn sample_parsed(uid: &str, summary: &str) -> ParsedCalendarComponent {
        ParsedCalendarComponent {
            component_type: "VEVENT".to_owned(),
            uid: Some(uid.to_owned()),
            summary: Some(summary.to_owned()),
            dtstart: None,
            dtend: None,
            due: None,
            status: None,
            has_unsupported_recurrence_or_attendees: false,
            unsupported_reason: None,
            client_extras: json!({}),
        }
    }

    #[test]
    fn enforces_writeback_matrix_for_put_and_delete() {
        let now = Utc::now();
        let future = now + Duration::hours(4);
        let id = Uuid::now_v7();

        // Read-only account rejected
        assert!(
            evaluate_caldav_put(
                false,
                true,
                false,
                None,
                &sample_parsed("new-uid", "Task"),
                Some(future),
                None,
                None,
                false,
                now
            )
            .is_err()
        );

        // New UID creates owner todo and omits ETag
        let created = evaluate_caldav_put(
            true,
            true,
            false,
            None,
            &sample_parsed("apple-uid-1", "Buy milk"),
            Some(future),
            None,
            None,
            false,
            now,
        )
        .unwrap();
        assert!(created.omit_etag);
        assert!(matches!(
            created.command,
            CalDavWriteBackCommand::CreateOwnerTodo { .. }
        ));

        // goal_due ignores SUMMARY, omits ETag, updates due_at
        let goal_item = TimeItem {
            id: format!("goal_due:{id}"),
            kind: TimeItemKind::GoalDue,
            title: "Original Goal".to_owned(),
            description: None,
            start_at: future,
            end_at: None,
            all_day: true,
            editable: true,
            status: "active".to_owned(),
            bot_id: None,
            outcome_id: Some(id),
            source_revision: Some(1),
            deep_link: None,
            updated_at: now,
        };
        let goal_put = evaluate_caldav_put(
            true,
            true,
            false,
            Some(&goal_item),
            &sample_parsed("g", "Renamed Goal"),
            Some(future + Duration::days(1)),
            None,
            None,
            true,
            now,
        )
        .unwrap();
        assert!(goal_put.omit_etag);
        assert!(goal_put.ignored_fields.contains(&"SUMMARY".to_owned()));
        assert!(matches!(
            goal_put.command,
            CalDavWriteBackCommand::SetOutcomeDue {
                due_at: Some(_),
                ..
            }
        ));

        // DELETE goal_due clears due_at
        assert_eq!(
            evaluate_caldav_delete(true, &goal_item, now).unwrap(),
            CalDavWriteBackCommand::SetOutcomeDue {
                outcome_id: id,
                due_at: None
            }
        );

        // DELETE work_item is 403 forbidden
        let wi_item = TimeItem {
            id: format!("work_item:{id}"),
            kind: TimeItemKind::WorkItem,
            ..goal_item
        };
        assert_eq!(
            evaluate_caldav_delete(true, &wi_item, now)
                .unwrap_err()
                .http_status(),
            403
        );
    }
}

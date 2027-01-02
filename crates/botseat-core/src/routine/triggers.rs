//! Unified automation event trigger validation, normalization, and event matching
//! (OutcomeGo `automation-trigger.ts` & `automation-events.ts` parity).
//!
//! Pure zero-IO logic shared by `botseat-server`, `botseat-worker`, and `botseat-db`.

use std::collections::BTreeSet;

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::CoreError;
use crate::plugin_triggers::{PluginEventTriggerConfig, validate_plugin_event_trigger};

pub const MAX_GROUP_TRIGGERS: usize = 8;

const GITHUB_EVENT_KINDS: &[&str] = &[
    "pr-opened",
    "pr-pushed",
    "pr-merged",
    "pr-closed",
    "review-requested",
    "review-approved",
    "review-changes-requested",
    "review-commented",
    "pr-comment",
    "inline-review-comment",
    "review-thread-resolved",
    "review-thread-unresolved",
    "issue-assigned",
    "ci-passed",
    "ci-failed",
];

const CI_EVENT_KINDS: &[&str] = &["ci-passed", "ci-failed"];

const ORIGIN_EXCLUSIONS: &[&str] = &[
    "microsoftTeams",
    "linear",
    "sentry",
    "pagerduty",
    "email",
    "plugin",
    "webhook",
];

const LINEAR_EVENT_CASES: &[&str] = &["issueCreated", "statusChanged", "endOfCycle"];

const SENTRY_EVENT_CASES: &[&str] = &[
    "issueCreated",
    "issueResolved",
    "issueAssigned",
    "issueArchived",
    "issueUnresolved",
    "issueAny",
];

const PAGERDUTY_EVENT_CASES: &[&str] = &[
    "incidentTriggered",
    "incidentAcknowledged",
    "incidentResolved",
    "incidentEscalated",
    "incidentAny",
];

const VALID_AUTOMATION_SOURCES: &[&str] = &[
    "slack",
    "github",
    "origin",
    "microsoftTeams",
    "linear",
    "sentry",
    "pagerduty",
    "email",
    "plugin",
    "webhook",
];

/// Normalized event contract for authenticated webhook, email, and plugin adapters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationEvent {
    pub id: String,
    pub source: String,
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mention: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_self: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authenticated_user: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
}

fn invalid_trigger(msg: impl Into<String>) -> CoreError {
    CoreError::validation("invalid_automation_trigger", msg)
}

fn required_line(
    map: &Map<String, Value>,
    key: &str,
    label: &str,
    max: usize,
) -> Result<String, CoreError> {
    let raw = map
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_trigger(format!("{label} must be a string")))?;
    let normalized = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect::<String>();
    if normalized.is_empty() {
        return Err(invalid_trigger(format!(
            "{label} must be a non-empty string"
        )));
    }
    Ok(normalized)
}

fn string_list(val: Option<&Value>, max_items: usize, max_len: usize) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(s) = item.as_str() else {
            continue;
        };
        let norm: String = s.trim().chars().take(max_len).collect();
        if norm.is_empty() || out.contains(&norm) {
            continue;
        }
        out.push(norm);
        if out.len() >= max_items {
            break;
        }
    }
    out
}

pub fn is_valid_email_address(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 320 {
        return false;
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '<' | '>' | ',' | ';' | '"'))
    {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

pub fn is_valid_email_domain_filter(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(domain) = trimmed.strip_prefix('@') else {
        return false;
    };
    !domain.is_empty()
        && domain.len() <= 319
        && !domain
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '@' | '<' | '>' | ',' | ';' | '"'))
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

fn valid_git_branch(value: &str) -> bool {
    !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
        && !value.contains("..")
        && !value.contains("@{")
        && !value.contains("//")
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.ends_with('.')
        && !value.ends_with(".lock")
}

fn parse_email_trigger(map: &Map<String, Value>) -> Result<Value, CoreError> {
    let inbox = required_line(map, "inbox", "trigger.inbox", 320)?.to_ascii_lowercase();
    if !is_valid_email_address(&inbox) {
        return Err(invalid_trigger(
            "email trigger inbox must be a valid email address",
        ));
    }
    if let Some(from_val) = map.get("from")
        && !from_val.is_null()
        && !from_val.is_array()
    {
        return Err(invalid_trigger(
            "email trigger from must be a list of addresses or @domains",
        ));
    }
    let mut from_list = Vec::new();
    for entry in string_list(map.get("from"), 50, 320) {
        let lower = entry.to_ascii_lowercase();
        if !is_valid_email_address(&lower) && !is_valid_email_domain_filter(&lower) {
            return Err(invalid_trigger(format!(
                "email trigger from entries must be email addresses or @domains: {entry}"
            )));
        }
        if !from_list.contains(&lower) {
            from_list.push(lower);
        }
    }
    if let Some(req_auth) = map.get("requireAuthPass")
        && !req_auth.is_null()
        && !req_auth.is_boolean()
    {
        return Err(invalid_trigger(
            "email trigger requireAuthPass must be a boolean",
        ));
    }
    let mut out = Map::new();
    out.insert("type".to_owned(), Value::String("email".to_owned()));
    out.insert("inbox".to_owned(), Value::String(inbox));
    if !from_list.is_empty() {
        out.insert("from".to_owned(), json!(from_list));
    }
    if map.get("requireAuthPass").and_then(Value::as_bool) == Some(false) {
        out.insert("requireAuthPass".to_owned(), Value::Bool(false));
    }
    Ok(Value::Object(out))
}

fn parse_slack_trigger(map: &Map<String, Value>) -> Result<Value, CoreError> {
    let channel = required_line(map, "channel", "trigger.channel", 80)?;
    let valid_chan = channel == "*"
        || crate::plugin_triggers::is_valid_slack_channel_id(&channel)
        || ((channel.starts_with('#') || channel.starts_with('@'))
            && channel.len() > 1
            && !channel[1..]
                .chars()
                .any(|c| c.is_whitespace() || c == '#' || c == '@'));
    if !valid_chan {
        return Err(invalid_trigger(
            "slack trigger channel must be *, #channel, @dm, or a Slack channel ID (C/G/D...)",
        ));
    }
    let match_obj = map
        .get("match")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid_trigger("trigger.match must be an object"))?;
    let kind = required_line(match_obj, "kind", "trigger.match.kind", 40)?;
    match kind.as_str() {
        "mention" | "message" => Ok(json!({
            "type": "slack",
            "channel": channel,
            "match": { "kind": kind },
        })),
        "keyword" => {
            let keyword = required_line(match_obj, "keyword", "trigger.match.keyword", 120)?;
            Ok(json!({
                "type": "slack",
                "channel": channel,
                "match": { "kind": "keyword", "keyword": keyword },
            }))
        }
        "reaction" => {
            let mut emojis = Vec::new();
            for entry in string_list(match_obj.get("emoji"), 8, 100) {
                let clean = entry
                    .trim_matches(':')
                    .split("::")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if !clean.is_empty()
                    && clean.bytes().all(|b| {
                        b.is_ascii_lowercase()
                            || b.is_ascii_digit()
                            || matches!(b, b'_' | b'+' | b'-')
                    })
                    && !emojis.contains(&clean)
                {
                    emojis.push(clean);
                }
            }
            let mut m = Map::new();
            m.insert("kind".to_owned(), Value::String("reaction".to_owned()));
            if !emojis.is_empty() {
                m.insert("emoji".to_owned(), json!(emojis));
            }
            if match_obj.get("bySelf").and_then(Value::as_bool) == Some(true) {
                m.insert("bySelf".to_owned(), Value::Bool(true));
            }
            Ok(json!({
                "type": "slack",
                "channel": channel,
                "match": Value::Object(m),
            }))
        }
        other => Err(invalid_trigger(format!(
            "unsupported slack match kind: {other}"
        ))),
    }
}

fn parse_github_like_trigger(map: &Map<String, Value>, kind: &str) -> Result<Value, CoreError> {
    let repo = required_line(map, "repo", "trigger.repo", 140)?;
    let valid_repo = repo.split_once('/').is_some_and(|(o, n)| {
        !o.is_empty() && !n.is_empty() && !n.contains('/') && !repo.chars().any(char::is_whitespace)
    });
    if !valid_repo {
        return Err(invalid_trigger(format!(
            "{kind} trigger repo must be owner/name"
        )));
    }
    let mut events: Vec<String> = string_list(map.get("events"), GITHUB_EVENT_KINDS.len(), 80)
        .into_iter()
        .filter(|e| {
            GITHUB_EVENT_KINDS.contains(&e.as_str())
                && (kind != "origin" || (e != "pr-closed" && e != "issue-assigned"))
        })
        .collect();
    if events.is_empty() {
        return Err(invalid_trigger(format!(
            "the {kind} trigger needs 'events' (at least one supported event kind)"
        )));
    }
    let pr = map.get("pr").and_then(Value::as_u64).filter(|&n| n > 0);
    let ci_branch = if kind == "github" {
        map.get("ciBranch")
            .and_then(Value::as_str)
            .map(|s| s.trim().chars().take(200).collect::<String>())
            .filter(|s| valid_git_branch(s))
    } else {
        None
    };
    if kind == "github" {
        events.retain(|e| {
            !CI_EVENT_KINDS.contains(&e.as_str()) || pr.is_some() || ci_branch.is_some()
        });
    } else {
        events.retain(|e| !CI_EVENT_KINDS.contains(&e.as_str()) || pr.is_some());
    }
    if events.is_empty() {
        return Err(invalid_trigger(if kind == "github" {
            "the github trigger needs 'ciBranch' or 'pr' when watching ci-passed / ci-failed"
        } else {
            "the origin trigger needs 'pr' when watching ci-passed / ci-failed"
        }));
    }
    let mut allowlist = Vec::new();
    let mut seen = BTreeSet::new();
    for cand in string_list(map.get("userAllowlist"), 50, 81) {
        let login: String = cand.trim_start_matches('@').chars().take(80).collect();
        let lower = login.to_ascii_lowercase();
        if !login.is_empty() && seen.insert(lower) {
            allowlist.push(login);
        }
    }
    let watches_ci = events.iter().any(|e| CI_EVENT_KINDS.contains(&e.as_str()));
    let mut out = Map::new();
    out.insert("type".to_owned(), Value::String(kind.to_owned()));
    out.insert("repo".to_owned(), Value::String(repo));
    out.insert("events".to_owned(), json!(events));
    if let Some(p) = pr {
        out.insert("pr".to_owned(), json!(p));
    }
    if !allowlist.is_empty() {
        out.insert("userAllowlist".to_owned(), json!(allowlist));
    }
    if kind == "github"
        && watches_ci
        && pr.is_none()
        && let Some(branch) = ci_branch
    {
        out.insert("ciBranch".to_owned(), Value::String(branch));
    }
    Ok(Value::Object(out))
}

fn parse_teams_trigger(map: &Map<String, Value>) -> Result<Value, CoreError> {
    let tenant_id = required_line(map, "tenantId", "trigger.tenantId", 200)?;
    let team_ids = if map.get("teamIds").is_some() {
        string_list(map.get("teamIds"), 50, 200)
    } else if let Some(single) = map.get("teamId").and_then(Value::as_str) {
        let trimmed = single.trim();
        if trimmed.is_empty() {
            Vec::new()
        } else {
            vec![trimmed.chars().take(200).collect()]
        }
    } else {
        Vec::new()
    };
    if team_ids.is_empty() {
        return Err(invalid_trigger(
            "microsoftTeams trigger requires a teamId or teamIds",
        ));
    }
    let is_regex = map
        .get("messageContainsIsRegex")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let msg_contains: String = map
        .get("messageContains")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(2_000)
        .collect();
    if is_regex && !msg_contains.is_empty() {
        RegexBuilder::new(&msg_contains)
            .case_insensitive(true)
            .size_limit(1 << 20)
            .build()
            .map_err(|_| {
                invalid_trigger(
                    "microsoftTeams trigger messageContains must be a valid regular expression",
                )
            })?;
    }
    Ok(json!({
        "type": "microsoftTeams",
        "tenantId": tenant_id,
        "teamIds": team_ids,
        "channelIds": string_list(map.get("channelIds"), 50, 200),
        "messageContains": msg_contains,
        "messageContainsIsRegex": is_regex,
        "blockUnauthenticatedTeamsUsers": map
            .get("blockUnauthenticatedTeamsUsers")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }))
}

fn parse_case_trigger(map: &Map<String, Value>, kind: &str) -> Result<Value, CoreError> {
    let event_obj = map
        .get("event")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid_trigger("trigger.event must be an object"))?;
    let event_case = required_line(event_obj, "case", "trigger.event.case", 80)?;
    match kind {
        "linear" => {
            if !LINEAR_EVENT_CASES.contains(&event_case.as_str()) {
                return Err(invalid_trigger(format!(
                    "unsupported linear event case: {event_case}"
                )));
            }
            let mut ev = Map::new();
            ev.insert("case".to_owned(), Value::String(event_case.clone()));
            if event_case == "statusChanged" {
                ev.insert(
                    "statusIds".to_owned(),
                    json!(string_list(event_obj.get("statusIds"), 50, 200)),
                );
            }
            if event_case == "endOfCycle" {
                ev.insert(
                    "cycleIds".to_owned(),
                    json!(string_list(event_obj.get("cycleIds"), 50, 200)),
                );
            }
            Ok(json!({
                "type": "linear",
                "event": Value::Object(ev),
                "projectIds": string_list(map.get("projectIds"), 50, 200),
                "teamIds": string_list(map.get("teamIds"), 50, 200),
            }))
        }
        "sentry" => {
            if !SENTRY_EVENT_CASES.contains(&event_case.as_str()) {
                return Err(invalid_trigger(format!(
                    "unsupported sentry event case: {event_case}"
                )));
            }
            Ok(json!({
                "type": "sentry",
                "event": { "case": event_case },
                "projectIds": string_list(map.get("projectIds"), 50, 200),
            }))
        }
        "pagerduty" => {
            if !PAGERDUTY_EVENT_CASES.contains(&event_case.as_str()) {
                return Err(invalid_trigger(format!(
                    "unsupported pagerduty event case: {event_case}"
                )));
            }
            Ok(json!({
                "type": "pagerduty",
                "event": { "case": event_case },
                "serviceIds": string_list(map.get("serviceIds"), 50, 200),
            }))
        }
        other => Err(invalid_trigger(format!(
            "unsupported case trigger type: {other}"
        ))),
    }
}

fn validate_group_listeners(listeners: Vec<Value>) -> Result<Value, CoreError> {
    if listeners.is_empty() {
        return Err(invalid_trigger(
            "group trigger must contain at least one listener",
        ));
    }
    if listeners.len() > MAX_GROUP_TRIGGERS {
        return Err(invalid_trigger(format!(
            "group trigger may contain at most {MAX_GROUP_TRIGGERS} listeners"
        )));
    }
    if listeners
        .iter()
        .any(|l| l.get("type").and_then(Value::as_str) == Some("group"))
    {
        return Err(invalid_trigger(
            "group triggers may not contain another group",
        ));
    }
    let has_origin = listeners
        .iter()
        .any(|l| l.get("type").and_then(Value::as_str) == Some("origin"));
    if has_origin
        && listeners.iter().any(|l| {
            l.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| ORIGIN_EXCLUSIONS.contains(&t))
        })
    {
        return Err(invalid_trigger(
            "origin cannot be grouped with Teams, Linear, Sentry, PagerDuty, email, plugin, or webhook triggers",
        ));
    }
    if listeners.len() == 1 {
        Ok(listeners.into_iter().next().unwrap())
    } else {
        Ok(json!({ "type": "group", "listeners": listeners }))
    }
}

/// Strictly parse and normalize an OutcomeGo-compatible automation trigger object or array.
pub fn parse_and_validate_automation_trigger(input: &Value) -> Result<Value, CoreError> {
    if let Some(arr) = input.as_array() {
        if arr.is_empty() {
            return Err(invalid_trigger(
                "group trigger must contain at least one listener",
            ));
        }
        if arr.len() > MAX_GROUP_TRIGGERS {
            return Err(invalid_trigger(format!(
                "group trigger may contain at most {MAX_GROUP_TRIGGERS} listeners"
            )));
        }
        let mut parsed = Vec::with_capacity(arr.len());
        for item in arr {
            parsed.push(parse_and_validate_automation_trigger(item)?);
        }
        return validate_group_listeners(parsed);
    }

    let map = input
        .as_object()
        .ok_or_else(|| invalid_trigger("trigger must be an object"))?;
    let t = required_line(map, "type", "trigger.type", 80)?;
    match t.as_str() {
        "group" => {
            let raw = map
                .get("listeners")
                .or_else(|| map.get("triggers"))
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    invalid_trigger("group trigger must contain at least one listener")
                })?;
            if raw.is_empty() {
                return Err(invalid_trigger(
                    "group trigger must contain at least one listener",
                ));
            }
            if raw.len() > MAX_GROUP_TRIGGERS {
                return Err(invalid_trigger(format!(
                    "group trigger may contain at most {MAX_GROUP_TRIGGERS} listeners"
                )));
            }
            let mut parsed = Vec::with_capacity(raw.len());
            for item in raw {
                parsed.push(parse_and_validate_automation_trigger(item)?);
            }
            validate_group_listeners(parsed)
        }
        "cron" => {
            let schedule = required_line(map, "schedule", "trigger.schedule", 256)?;
            Ok(json!({ "type": "cron", "schedule": schedule }))
        }
        "webhook" => {
            let mut out = Map::new();
            out.insert("type".to_owned(), Value::String("webhook".to_owned()));
            if let Some(provider) = map
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                const SUPPORTED_PROVIDERS: &[&str] = &[
                    "generic",
                    "github",
                    "slack",
                    "linear",
                    "sentry",
                    "pagerduty",
                    "microsoftTeams",
                ];
                if !SUPPORTED_PROVIDERS.contains(&provider) {
                    return Err(invalid_trigger(format!(
                        "unsupported webhook trigger provider: {provider}"
                    )));
                }
                out.insert("provider".to_owned(), Value::String(provider.to_owned()));
            }
            Ok(Value::Object(out))
        }
        "email" => parse_email_trigger(map),
        "slack" => parse_slack_trigger(map),
        "github" | "origin" => parse_github_like_trigger(map, t.as_str()),
        "microsoftTeams" => parse_teams_trigger(map),
        "linear" | "sentry" | "pagerduty" => parse_case_trigger(map, t.as_str()),
        "plugin" => {
            let parsed: PluginEventTriggerConfig =
                serde_json::from_value(input.clone()).map_err(|e| {
                    CoreError::validation(
                        "invalid_plugin_trigger",
                        format!("Invalid plugin trigger configuration: {e}"),
                    )
                })?;
            validate_plugin_event_trigger(&parsed)?;
            Ok(input.clone())
        }
        "custom" => Ok(input.clone()),
        other => Err(invalid_trigger(format!(
            "unsupported automation trigger type: {other}"
        ))),
    }
}

/// Validate a routine's `trigger_config` JSONB value.
/// Preserves compatibility with legacy metadata-only objects (`{}`, `{ "schedules": [...] }`,
/// `{ "projectId": "..." }`, `{ "model": ... }`) while strictly validating any typed trigger
/// (`type` field present) or bare array of triggers.
pub fn validate_routine_trigger_config(trigger_cfg: &Value) -> Result<(), CoreError> {
    if trigger_cfg.is_array() {
        let _ = parse_and_validate_automation_trigger(trigger_cfg)?;
        return Ok(());
    }
    if let Some(obj) = trigger_cfg.as_object()
        && obj.contains_key("type")
    {
        let _ = parse_and_validate_automation_trigger(trigger_cfg)?;
    }
    Ok(())
}

/// Extract all cron schedule strings embedded inside a trigger config (single `cron` or `group`).
pub fn extract_trigger_cron_schedules(trigger_cfg: &Value) -> Vec<String> {
    if let Some(arr) = trigger_cfg.as_array() {
        return arr
            .iter()
            .flat_map(extract_trigger_cron_schedules)
            .collect();
    }
    if trigger_cfg.get("type").and_then(Value::as_str) == Some("cron")
        && let Some(sched) = trigger_cfg.get("schedule").and_then(Value::as_str)
    {
        let trimmed = sched.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_owned()];
        }
    }
    if trigger_cfg.get("type").and_then(Value::as_str) == Some("group")
        && let Some(listeners) = trigger_cfg
            .get("listeners")
            .or_else(|| trigger_cfg.get("triggers"))
            .and_then(Value::as_array)
    {
        return listeners
            .iter()
            .flat_map(extract_trigger_cron_schedules)
            .collect();
    }
    Vec::new()
}

/// Check whether a trigger config contains a `webhook` listener (single, `group`, or array).
pub fn trigger_contains_webhook(trigger_cfg: &Value) -> bool {
    if let Some(arr) = trigger_cfg.as_array() {
        return arr.iter().any(trigger_contains_webhook);
    }
    if trigger_cfg.get("type").and_then(Value::as_str) == Some("webhook") {
        return true;
    }
    if trigger_cfg.get("type").and_then(Value::as_str) == Some("group")
        && let Some(listeners) = trigger_cfg
            .get("listeners")
            .or_else(|| trigger_cfg.get("triggers"))
            .and_then(Value::as_array)
    {
        return listeners.iter().any(trigger_contains_webhook);
    }
    false
}

/// Check whether a trigger config contains any non-cron event listener.
pub fn trigger_has_event_listener(trigger_cfg: &Value) -> bool {
    if let Some(arr) = trigger_cfg.as_array() {
        return arr.iter().any(trigger_has_event_listener);
    }
    if let Some(t) = trigger_cfg.get("type").and_then(Value::as_str) {
        if t == "group" {
            return trigger_cfg
                .get("listeners")
                .or_else(|| trigger_cfg.get("triggers"))
                .and_then(Value::as_array)
                .is_some_and(|ls| ls.iter().any(trigger_has_event_listener));
        }
        return t != "cron";
    }
    false
}

/// Check whether an email sender address matches an `email.from` filter entry
/// (exact address OR `@domain` suffix, case-insensitive).
pub fn email_sender_matches_filter(sender: &str, filter_entries: &[String]) -> bool {
    if filter_entries.is_empty() {
        return true;
    }
    let normalized_sender = sender.trim().to_ascii_lowercase();
    if normalized_sender.is_empty() {
        return false;
    }
    filter_entries.iter().any(|entry| {
        let f = entry.trim().to_ascii_lowercase();
        if f.starts_with('@') {
            normalized_sender.ends_with(&f)
        } else {
            f == normalized_sender
        }
    })
}

fn member(filter: Option<&Value>, value: Option<&str>) -> bool {
    let Some(arr) = filter.and_then(Value::as_array) else {
        return true;
    };
    if arr.is_empty() {
        return true;
    }
    let Some(v) = value else {
        return false;
    };
    arr.iter().filter_map(Value::as_str).any(|item| item == v)
}

fn github_allowlisted(filter: Option<&Value>, event: &AutomationEvent) -> bool {
    let Some(arr) = filter.and_then(Value::as_array) else {
        return true;
    };
    if arr.is_empty() || event.kind.starts_with("ci-") {
        return true;
    }
    let logins: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim_start_matches('@').to_ascii_lowercase())
        .collect();
    let named = |login: Option<&str>| {
        login.is_some_and(|l| logins.iter().any(|item| item == &l.to_ascii_lowercase()))
    };
    if event.kind == "issue-assigned" {
        return named(event.actor.as_deref());
    }
    if event.kind.starts_with("review-") {
        return named(event.actor.as_deref()) || named(event.pr_owner.as_deref());
    }
    named(event.pr_owner.as_deref())
}

/// Evaluate whether a stored `trigger_config` matches a normalized `AutomationEvent`
/// (OutcomeGo `matchesAutomationEvent` parity).
pub fn matches_automation_event(trigger: &Value, event: &AutomationEvent) -> bool {
    if !VALID_AUTOMATION_SOURCES.contains(&event.source.as_str()) {
        return false;
    }
    if let Some(arr) = trigger.as_array() {
        return arr.iter().any(|item| matches_automation_event(item, event));
    }
    let Some(map) = trigger.as_object() else {
        return false;
    };
    let Some(trigger_type) = map.get("type").and_then(Value::as_str) else {
        return false;
    };
    if trigger_type == "group" {
        return map
            .get("listeners")
            .or_else(|| map.get("triggers"))
            .and_then(Value::as_array)
            .is_some_and(|ls| ls.iter().any(|item| matches_automation_event(item, event)));
    }
    if trigger_type != event.source {
        return false;
    }
    match event.source.as_str() {
        "webhook" => true,
        "slack" => {
            let chan = map.get("channel").and_then(Value::as_str).unwrap_or("");
            if chan != "*" {
                let chan_stripped = chan.trim_start_matches(['#', '@']);
                let matches_channel = event.channel.as_deref().is_some_and(|c| {
                    c.eq_ignore_ascii_case(chan)
                        || c.trim_start_matches(['#', '@'])
                            .eq_ignore_ascii_case(chan_stripped)
                }) || event.channel_id.as_deref().is_some_and(|cid| {
                    cid.eq_ignore_ascii_case(chan) || cid.eq_ignore_ascii_case(chan_stripped)
                });
                if !matches_channel {
                    return false;
                }
            }
            let Some(m) = map.get("match").and_then(Value::as_object) else {
                return false;
            };
            match m.get("kind").and_then(Value::as_str) {
                Some("message") => event.kind == "message",
                Some("mention") => event.kind == "message" && event.mention == Some(true),
                Some("keyword") => {
                    let kw = m
                        .get("keyword")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    !kw.is_empty()
                        && event.kind == "message"
                        && event.text.to_ascii_lowercase().contains(&kw)
                }
                Some("reaction") => {
                    let ev_emoji = event
                        .emoji
                        .as_deref()
                        .map(|e| e.trim_matches(':').to_ascii_lowercase());
                    let by_self_ok = m.get("bySelf").and_then(Value::as_bool) != Some(true)
                        || event.by_self == Some(true);
                    event.kind == "reaction"
                        && member(m.get("emoji"), ev_emoji.as_deref())
                        && by_self_ok
                }
                _ => false,
            }
        }
        "github" | "origin" => {
            let repo = map.get("repo").and_then(Value::as_str).unwrap_or("");
            let repo_ok = event
                .repo
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(repo));
            let pr_ok = map
                .get("pr")
                .and_then(Value::as_u64)
                .is_none_or(|p| event.pr == Some(p));
            let branch_ok = map.get("ciBranch").and_then(Value::as_str).is_none_or(|b| {
                !event.kind.starts_with("ci-") || event.branch.as_deref() == Some(b)
            });
            repo_ok
                && member(map.get("events"), Some(event.kind.as_str()))
                && pr_ok
                && branch_ok
                && github_allowlisted(map.get("userAllowlist"), event)
        }
        "microsoftTeams" => {
            let tenant_ok =
                map.get("tenantId").and_then(Value::as_str) == event.tenant_id.as_deref();
            let auth_ok = map
                .get("blockUnauthenticatedTeamsUsers")
                .and_then(Value::as_bool)
                != Some(true)
                || event.authenticated_user == Some(true);
            if !tenant_ok
                || !member(map.get("teamIds"), event.team_id.as_deref())
                || !member(map.get("channelIds"), event.channel_id.as_deref())
                || !auth_ok
            {
                return false;
            }
            let pattern = map
                .get("messageContains")
                .and_then(Value::as_str)
                .unwrap_or("");
            if pattern.is_empty() {
                return true;
            }
            if map
                .get("messageContainsIsRegex")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                RegexBuilder::new(pattern)
                    .case_insensitive(true)
                    .size_limit(1 << 20)
                    .build()
                    .is_ok_and(|re| re.is_match(&event.text))
            } else {
                event
                    .text
                    .to_ascii_lowercase()
                    .contains(&pattern.to_ascii_lowercase())
            }
        }
        "linear" => {
            let Some(ev) = map.get("event").and_then(Value::as_object) else {
                return false;
            };
            ev.get("case").and_then(Value::as_str) == Some(event.kind.as_str())
                && member(map.get("projectIds"), event.project_id.as_deref())
                && member(map.get("teamIds"), event.team_id.as_deref())
                && member(ev.get("statusIds"), event.status_id.as_deref())
                && member(ev.get("cycleIds"), event.cycle_id.as_deref())
        }
        "sentry" => {
            let Some(ev) = map.get("event").and_then(Value::as_object) else {
                return false;
            };
            let ev_case = ev.get("case").and_then(Value::as_str).unwrap_or("");
            (ev_case == "issueAny" || ev_case == event.kind)
                && member(map.get("projectIds"), event.project_id.as_deref())
        }
        "pagerduty" => {
            let Some(ev) = map.get("event").and_then(Value::as_object) else {
                return false;
            };
            let ev_case = ev.get("case").and_then(Value::as_str).unwrap_or("");
            (ev_case == "incidentAny" || ev_case == event.kind)
                && member(map.get("serviceIds"), event.service_id.as_deref())
        }
        "email" => {
            let inbox = map.get("inbox").and_then(Value::as_str).unwrap_or("");
            if !event
                .channel
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(inbox))
            {
                return false;
            }
            let from_list = string_list(map.get("from"), 50, 320);
            if !email_sender_matches_filter(event.actor.as_deref().unwrap_or(""), &from_list) {
                return false;
            }
            map.get("requireAuthPass").and_then(Value::as_bool) == Some(false)
                || event.authenticated_user == Some(true)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_matches_email_with_domain_filters() {
        let trig = parse_and_validate_automation_trigger(&json!({
            "type": "email",
            "inbox": "Alerts@Example.COM",
            "from": ["Boss@Corp.com", "@alerts.vendor.io"],
            "requireAuthPass": true
        }))
        .expect("valid email trigger");
        assert_eq!(trig["inbox"], "alerts@example.com");

        let ev_domain = AutomationEvent {
            id: "e1".to_owned(),
            source: "email".to_owned(),
            kind: "received".to_owned(),
            text: "New outage".to_owned(),
            channel: Some("alerts@example.com".to_owned()),
            actor: Some("noreply@alerts.vendor.io".to_owned()),
            authenticated_user: Some(true),
            ..Default::default()
        };
        assert!(matches_automation_event(&trig, &ev_domain));

        let ev_unauth = AutomationEvent {
            authenticated_user: Some(false),
            ..ev_domain.clone()
        };
        assert!(!matches_automation_event(&trig, &ev_unauth));

        let ev_other_sender = AutomationEvent {
            actor: Some("random@spam.org".to_owned()),
            ..ev_domain
        };
        assert!(!matches_automation_event(&trig, &ev_other_sender));
    }

    #[test]
    fn validates_and_matches_hybrid_group_and_platforms() {
        let group = parse_and_validate_automation_trigger(&json!({
            "type": "group",
            "listeners": [
                { "type": "cron", "schedule": "0 9 * * 1-5" },
                { "type": "webhook" },
                {
                    "type": "github",
                    "repo": "acme/web",
                    "events": ["pr-opened", "ci-failed"],
                    "ciBranch": "main",
                    "userAllowlist": ["@alice"]
                }
            ]
        }))
        .expect("valid group trigger");

        assert!(trigger_contains_webhook(&group));
        assert_eq!(extract_trigger_cron_schedules(&group), vec!["0 9 * * 1-5"]);

        let gh_ev = AutomationEvent {
            id: "gh-1".to_owned(),
            source: "github".to_owned(),
            kind: "pr-opened".to_owned(),
            text: "PR opened".to_owned(),
            repo: Some("acme/web".to_owned()),
            pr_owner: Some("alice".to_owned()),
            ..Default::default()
        };
        assert!(matches_automation_event(&group, &gh_ev));

        let wh_ev = AutomationEvent {
            id: "wh-1".to_owned(),
            source: "webhook".to_owned(),
            kind: "received".to_owned(),
            text: "{}".to_owned(),
            ..Default::default()
        };
        assert!(matches_automation_event(&group, &wh_ev));
    }

    #[test]
    fn validates_teams_regex_and_rejects_bad_triggers() {
        let teams = parse_and_validate_automation_trigger(&json!({
            "type": "microsoftTeams",
            "tenantId": "t-1",
            "teamIds": ["team-1"],
            "messageContains": "sev[12]",
            "messageContainsIsRegex": true
        }))
        .expect("valid teams trigger");

        let ev = AutomationEvent {
            id: "tm-1".to_owned(),
            source: "microsoftTeams".to_owned(),
            kind: "message".to_owned(),
            text: "Alert SEV1 database down".to_owned(),
            tenant_id: Some("t-1".to_owned()),
            team_id: Some("team-1".to_owned()),
            authenticated_user: Some(true),
            ..Default::default()
        };
        assert!(matches_automation_event(&teams, &ev));

        assert!(
            parse_and_validate_automation_trigger(&json!({
                "type": "microsoftTeams",
                "tenantId": "t-1",
                "teamIds": ["team-1"],
                "messageContains": "[unclosed",
                "messageContainsIsRegex": true
            }))
            .is_err()
        );
        assert!(parse_and_validate_automation_trigger(&json!({ "type": "unknown" })).is_err());
    }
}

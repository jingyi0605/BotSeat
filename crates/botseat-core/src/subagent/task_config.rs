//! Global task configuration (`TaskConfiguration`), named `ExecutorProfile` contracts,
//! strict `OutcomeGo`-parity validation, tool identifier disabling, executor profile routing,
//! and deterministic Layer 1 prompt rendering (`Spec 005.3`).

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::CoreError;
use crate::inference::{
    ReasoningLevel, validate_compaction_threshold_percent, validate_context_window_limit,
};
use crate::subagent::SubagentType;

pub const MAX_EXECUTOR_PROFILES: usize = 20;
pub const MAX_EXECUTOR_DESCRIPTION_CHARS: usize = 500;
pub const MAX_DISABLED_TOOL_IDENTIFIERS: usize = 100;

/// Allowed top-level JSON keys for `PATCH /api/server-settings/tasks`.
const ALLOWED_TASK_CONFIG_KEYS: &[&str] = &[
    "executorProfiles",
    "defaultExecutorProfile",
    "graphicalAvailable",
    "disabledToolIdentifiers",
];

/// Named inference profile selectable for `executor` / `knowledgeWork` subagents in personal spaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorProfile {
    pub name: String,
    pub description: String,
    pub provider_id: String,
    pub model_id: String,
    pub reasoning: ReasoningLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_threshold_percent: Option<i32>,
}

/// Global task settings persisted in `system_settings(namespace = 'tasks')`.
/// Matches `OutcomeGo/packages/contracts/src/task-configuration.ts` JSON shape 1:1.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskConfiguration {
    #[serde(default)]
    pub executor_profiles: Vec<ExecutorProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_executor_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphical_available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_tool_identifiers: Option<Vec<String>>,
}

impl TaskConfiguration {
    pub fn default_config() -> Self {
        Self::default()
    }

    pub fn is_graphical_available(&self) -> bool {
        self.graphical_available.unwrap_or(true)
    }

    /// Return the deterministic sorted set of globally disabled tool identifiers.
    pub fn disabled_tool_set(&self) -> BTreeSet<String> {
        self.disabled_tool_identifiers
            .as_ref()
            .map(|list| list.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn find_profile(&self, name: &str) -> Option<&ExecutorProfile> {
        self.executor_profiles.iter().find(|p| p.name == name)
    }
}

/// Resolved inference routing target for a dispatched subagent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExecutorInference {
    pub profile_name: String,
    pub provider_id: String,
    pub model_id: String,
    pub reasoning: ReasoningLevel,
    pub context_window_limit: Option<i64>,
    pub compaction_threshold_percent: Option<i32>,
}

/// Check `^[a-z][a-z0-9_-]{0,63}$`.
pub fn is_valid_executor_profile_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Check `^[A-Z][A-Z0-9_]{0,63}$`.
pub fn is_valid_disabled_tool_identifier(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_uppercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

/// Check `^[a-z0-9][a-z0-9._-]{0,127}$` after trimming and lowercasing, matching
/// `OutcomeGo/packages/contracts/src/inference.ts::normalizeInferenceProviderId`.
pub fn normalize_task_provider_id(raw: &str) -> Result<String, CoreError> {
    let provider_id = raw.trim().to_ascii_lowercase();
    let bytes = provider_id.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= 128
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..].iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'.' || *b == b'_' || *b == b'-'
        });
    if !valid {
        return Err(invalid_task_settings(format!(
            "Invalid inference provider: {raw}"
        )));
    }
    Ok(provider_id)
}

/// Trim and validate a model ID, rejecting empty values and control characters (`\r`, `\n`, `\0`),
/// matching `OutcomeGo/packages/contracts/src/inference.ts::normalizeInferenceModelId`.
pub fn normalize_task_model_id(raw: &str) -> Result<String, CoreError> {
    let model_id = raw.trim();
    if model_id.is_empty() || model_id.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err(invalid_task_settings(format!(
            "Invalid inference model: {raw}"
        )));
    }
    Ok(model_id.to_owned())
}

fn invalid_task_settings(message: impl Into<String>) -> CoreError {
    CoreError::validation("invalid_task_settings", message)
}

/// Strictly parse and validate a `TaskConfiguration` JSON payload (used by `PATCH /api/server-settings/tasks`).
pub fn parse_task_configuration(input: &Value) -> Result<TaskConfiguration, CoreError> {
    let Some(obj) = input.as_object() else {
        return Err(invalid_task_settings("Task settings must be an object"));
    };

    if obj
        .keys()
        .any(|key| !ALLOWED_TASK_CONFIG_KEYS.contains(&key.as_str()))
    {
        return Err(invalid_task_settings("Unknown Task setting"));
    }

    let Some(raw_profiles) = obj.get("executorProfiles").and_then(Value::as_array) else {
        return Err(invalid_task_settings("Choose at most 20 executor profiles"));
    };
    if raw_profiles.len() > MAX_EXECUTOR_PROFILES {
        return Err(invalid_task_settings("Choose at most 20 executor profiles"));
    }

    let graphical_available = match obj.get("graphicalAvailable") {
        None => None,
        Some(v) => match v.as_bool() {
            Some(b) => Some(b),
            None => return Err(invalid_task_settings("Invalid graphical availability")),
        },
    };

    let disabled_tool_identifiers = match obj.get("disabledToolIdentifiers") {
        None => None,
        Some(v) => {
            let Some(arr) = v.as_array() else {
                return Err(invalid_task_settings("Invalid disabled tool identifiers"));
            };
            if arr.len() > MAX_DISABLED_TOOL_IDENTIFIERS {
                return Err(invalid_task_settings("Invalid disabled tool identifiers"));
            }
            let mut seen = BTreeSet::new();
            let mut deduped = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(id) = item.as_str() else {
                    return Err(invalid_task_settings("Invalid disabled tool identifiers"));
                };
                if !is_valid_disabled_tool_identifier(id) {
                    return Err(invalid_task_settings("Invalid disabled tool identifiers"));
                }
                if seen.insert(id.to_owned()) {
                    deduped.push(id.to_owned());
                }
            }
            Some(deduped)
        }
    };

    let mut names = BTreeSet::new();
    let mut executor_profiles = Vec::with_capacity(raw_profiles.len());
    for raw_profile in raw_profiles {
        let Some(pobj) = raw_profile.as_object() else {
            return Err(invalid_task_settings(
                "Executor profiles need unique names, descriptions, and a configured model",
            ));
        };
        let Some(name) = pobj.get("name").and_then(Value::as_str) else {
            return Err(invalid_task_settings(
                "Executor profiles need unique names, descriptions, and a configured model",
            ));
        };
        if !is_valid_executor_profile_name(name) || !names.insert(name.to_owned()) {
            return Err(invalid_task_settings(
                "Executor profiles need unique names, descriptions, and a configured model",
            ));
        }

        let Some(raw_desc) = pobj.get("description").and_then(Value::as_str) else {
            return Err(invalid_task_settings(
                "Executor profiles need unique names, descriptions, and a configured model",
            ));
        };
        let trimmed_desc = raw_desc.trim();
        if trimmed_desc.is_empty() || raw_desc.chars().count() > MAX_EXECUTOR_DESCRIPTION_CHARS {
            return Err(invalid_task_settings(
                "Executor profiles need unique names, descriptions, and a configured model",
            ));
        }

        let Some(raw_provider_id) = pobj.get("providerId").and_then(Value::as_str) else {
            return Err(invalid_task_settings(
                "Executor profiles need unique names, descriptions, and a configured model",
            ));
        };
        let provider_id = normalize_task_provider_id(raw_provider_id)?;

        let Some(raw_model_id) = pobj.get("modelId").and_then(Value::as_str) else {
            return Err(invalid_task_settings(
                "Executor profiles need unique names, descriptions, and a configured model",
            ));
        };
        let model_id = normalize_task_model_id(raw_model_id)?;

        let reasoning = match pobj.get("reasoning") {
            Some(Value::String(raw_r)) => ReasoningLevel::parse(raw_r)
                .map_err(|e| invalid_task_settings(e.message().to_owned()))?,
            None | Some(_) => return Err(invalid_task_settings("Unsupported reasoning level")),
        };

        let context_window_limit = match pobj.get("contextWindowLimit") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let lim = v
                    .as_i64()
                    .ok_or_else(|| invalid_task_settings("Invalid contextWindowLimit"))?;
                Some(
                    validate_context_window_limit(lim, None)
                        .map_err(|e| invalid_task_settings(e.message().to_owned()))?,
                )
            }
        };

        let compaction_threshold_percent = match pobj.get("compactionThresholdPercent") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let pct_i64 = v
                    .as_i64()
                    .ok_or_else(|| invalid_task_settings("Invalid compactionThresholdPercent"))?;
                let pct = i32::try_from(pct_i64)
                    .map_err(|_| invalid_task_settings("Invalid compactionThresholdPercent"))?;
                Some(
                    validate_compaction_threshold_percent(pct)
                        .map_err(|e| invalid_task_settings(e.message().to_owned()))?,
                )
            }
        };

        executor_profiles.push(ExecutorProfile {
            name: name.to_owned(),
            description: trimmed_desc.to_owned(),
            provider_id,
            model_id,
            reasoning,
            context_window_limit,
            compaction_threshold_percent,
        });
    }

    let default_executor_profile = match obj.get("defaultExecutorProfile") {
        None => None,
        Some(v) => {
            let Some(def) = v.as_str() else {
                return Err(invalid_task_settings(
                    "The default executor profile must name one of the configured profiles",
                ));
            };
            if !names.contains(def) {
                return Err(invalid_task_settings(
                    "The default executor profile must name one of the configured profiles",
                ));
            }
            Some(def.to_owned())
        }
    };

    Ok(TaskConfiguration {
        executor_profiles,
        default_executor_profile,
        graphical_available,
        disabled_tool_identifiers,
    })
}

/// Leniently extract `TaskConfiguration` from a persisted `system_settings(namespace = 'tasks')`
/// JSONB value, tolerating unrelated legacy archive fields (e.g., `activity_digests`) and
/// pre-existing stored profiles that omitted `reasoning`.
pub fn parse_stored_task_configuration(raw: &Value) -> TaskConfiguration {
    let Some(obj) = raw.as_object() else {
        return TaskConfiguration::default();
    };
    let mut filtered = serde_json::Map::new();
    for key in ALLOWED_TASK_CONFIG_KEYS {
        if let Some(val) = obj.get(*key) {
            filtered.insert((*key).to_owned(), val.clone());
        }
    }
    match filtered.get_mut("executorProfiles") {
        Some(Value::Array(profiles)) => {
            for item in profiles.iter_mut() {
                if let Some(pobj) = item.as_object_mut()
                    && !pobj.contains_key("reasoning")
                {
                    pobj.insert("reasoning".to_owned(), Value::String("medium".to_owned()));
                }
            }
        }
        None => {
            filtered.insert("executorProfiles".to_owned(), Value::Array(Vec::new()));
        }
        Some(_) => {}
    }
    parse_task_configuration(&Value::Object(filtered)).unwrap_or_default()
}

/// Convert a BotSeat tool name to its canonical uppercase identifier matching `OutcomeGo`:
/// `"Computer"` -> `"OPENAI_COMPUTER_USE"`, otherwise uppercased with non-alnum replaced by `_`.
pub fn canonical_tool_identifier(tool_name: &str) -> String {
    if tool_name == "Computer" {
        return "OPENAI_COMPUTER_USE".to_owned();
    }
    tool_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Convert a CamelCase or mixed tool name into `SCREAMING_SNAKE_CASE`
/// (e.g., `"WebSearch"` -> `"WEB_SEARCH"`, `"ReadFile"` -> `"READ_FILE"`, `"browser_click"` -> `"BROWSER_CLICK"`).
fn camel_to_screaming_snake(tool_name: &str) -> String {
    let mut out = String::with_capacity(tool_name.len() + 4);
    let chars: Vec<char> = tool_name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
            continue;
        }
        if c.is_ascii_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase());
            if (prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_is_lower))
                && !out.ends_with('_')
            {
                out.push('_');
            }
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

fn matches_disabled_single(disabled: &BTreeSet<String>, tool_name: &str) -> bool {
    if disabled.is_empty() {
        return false;
    }
    if tool_name == "Computer"
        && (disabled.contains("OPENAI_COMPUTER_USE") || disabled.contains("COMPUTER"))
    {
        return true;
    }
    let direct = canonical_tool_identifier(tool_name);
    if disabled.contains(&direct) {
        return true;
    }
    let snake = camel_to_screaming_snake(tool_name);
    if disabled.contains(&snake) {
        return true;
    }
    // MCP/plugin namespaced tools (e.g. `github:create_issue`) also match by bare tool name.
    if let Some((_, bare)) = tool_name.split_once(':') {
        let bare_direct = canonical_tool_identifier(bare);
        if disabled.contains(&bare_direct) {
            return true;
        }
        let bare_snake = camel_to_screaming_snake(bare);
        if disabled.contains(&bare_snake) {
            return true;
        }
    }
    false
}

/// Returns `true` when `tool_name` is permitted under `disabled_ids`.
/// Enforces `OutcomeGo` semantics: `"Computer"` maps to `"OPENAI_COMPUTER_USE"`, and `"AwaitShell"`
/// is automatically disabled whenever `"Shell"` is disabled.
pub fn is_task_tool_enabled(disabled_ids: &BTreeSet<String>, tool_name: &str) -> bool {
    if disabled_ids.is_empty() {
        return true;
    }
    if matches_disabled_single(disabled_ids, tool_name) {
        return false;
    }
    if tool_name == "AwaitShell" && matches_disabled_single(disabled_ids, "Shell") {
        return false;
    }
    true
}

/// Returns `true` when `tool_name` inside `namespace` is permitted under `disabled_ids`.
/// Checks both the bare `tool_name` and the namespace-qualified `"{namespace}:{tool_name}"`
/// form when `namespace` is non-empty and `tool_name` does not already contain `':'`.
pub fn is_task_tool_enabled_in_namespace(
    disabled_ids: &BTreeSet<String>,
    namespace: &str,
    tool_name: &str,
) -> bool {
    if disabled_ids.is_empty() {
        return true;
    }
    if !is_task_tool_enabled(disabled_ids, tool_name) {
        return false;
    }
    if !namespace.is_empty() && !tool_name.contains(':') {
        let qualified = format!("{namespace}:{tool_name}");
        if !is_task_tool_enabled(disabled_ids, &qualified) {
            return false;
        }
    }
    true
}

/// Resolve an executor profile for a personal-space `Task` dispatch.
///
/// Rules:
/// - Only applies to `SubagentType::Executor` and `SubagentType::KnowledgeWork`.
/// - If `explicit_profile` (`executorProfile` / `executor_profile`) is supplied, it MUST match a
///   configured profile or return `400 invalid_executor_profile`.
/// - Otherwise if `model_arg` (`model`) matches a configured profile name, resolve that profile.
/// - Otherwise if neither `explicit_profile` nor `model_arg` is provided and
///   `config.default_executor_profile` is configured, resolve the default profile.
/// - Otherwise returns `Ok(None)` (caller falls back to raw `model_arg` or inherited workspace model).
pub fn resolve_executor_profile(
    config: &TaskConfiguration,
    subagent_type: SubagentType,
    explicit_profile: Option<&str>,
    model_arg: Option<&str>,
) -> Result<Option<ResolvedExecutorInference>, CoreError> {
    if !matches!(
        subagent_type,
        SubagentType::Executor | SubagentType::KnowledgeWork
    ) {
        if let Some(ep) = explicit_profile.map(str::trim).filter(|s| !s.is_empty()) {
            return Err(CoreError::validation(
                "invalid_executor_profile",
                format!(
                    "Executor profile '{ep}' can only be used with executor or knowledgeWork subagents"
                ),
            ));
        }
        return Ok(None);
    }

    let to_resolved = |p: &ExecutorProfile| ResolvedExecutorInference {
        profile_name: p.name.clone(),
        provider_id: p.provider_id.clone(),
        model_id: p.model_id.clone(),
        reasoning: p.reasoning,
        context_window_limit: p.context_window_limit,
        compaction_threshold_percent: p.compaction_threshold_percent,
    };

    if let Some(ep) = explicit_profile.map(str::trim).filter(|s| !s.is_empty()) {
        return config
            .find_profile(ep)
            .map(|p| Some(to_resolved(p)))
            .ok_or_else(|| {
                CoreError::validation(
                    "invalid_executor_profile",
                    format!("Unknown executor profile '{ep}'"),
                )
            });
    }

    if let Some(m) = model_arg.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(p) = config.find_profile(m) {
            return Ok(Some(to_resolved(p)));
        }
        return Ok(None);
    }

    if let Some(def) = config
        .default_executor_profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(p) = config.find_profile(def)
    {
        return Ok(Some(to_resolved(p)));
    }

    Ok(None)
}

/// Render a deterministic Layer 1 prompt section describing configured executor profiles
/// (personal space only) and graphical worker unavailability (when `graphical_available == false`).
pub fn render_task_profiles_prompt_section(
    config: &TaskConfiguration,
    is_enterprise: bool,
) -> String {
    let mut blocks = Vec::new();

    if !is_enterprise && !config.executor_profiles.is_empty() {
        let mut lines = vec![
            "<available_subagent_profiles>".to_owned(),
            "Configured executor profiles for `Task` (`executor` and `knowledgeWork` subagents). Pass `model` (or `executorProfile`) set to a profile name below to run the subagent on that profile; omit it to use the default profile when one is marked:".to_owned(),
        ];
        for p in &config.executor_profiles {
            let is_default = config.default_executor_profile.as_deref() == Some(p.name.as_str());
            let suffix = if is_default { " (default)" } else { "" };
            lines.push(format!("- {}{}: {}", p.name, suffix, p.description));
        }
        lines.push("</available_subagent_profiles>".to_owned());
        blocks.push(lines.join("\n"));
    }

    if !config.is_graphical_available() {
        blocks.push(
            "<task_runtime_policy>\nBrowser and desktop workers (`computerUse`) are disabled by workspace task settings on this server. Do not dispatch `computerUse` subagents.\n</task_runtime_policy>"
                .to_owned(),
        );
    }

    blocks.join("\n\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_valid_task_configuration_and_dedups_disabled_tools() {
        let raw = json!({
            "executorProfiles": [
                {
                    "name": "quick",
                    "description": "  Small bounded tasks  ",
                    "providerId": "openai",
                    "modelId": "gpt-5-mini",
                    "reasoning": "low"
                },
                {
                    "name": "deep_reason-1",
                    "description": "Complex analysis",
                    "providerId": "anthropic",
                    "modelId": "claude-sonnet-4-5",
                    "reasoning": "high",
                    "contextWindowLimit": 64000,
                    "compactionThresholdPercent": 85
                }
            ],
            "defaultExecutorProfile": "quick",
            "graphicalAvailable": false,
            "disabledToolIdentifiers": ["SHELL", "BROWSER_CLICK", "SHELL", "OPENAI_COMPUTER_USE"]
        });

        let parsed = parse_task_configuration(&raw).expect("valid config must parse");
        assert_eq!(parsed.executor_profiles.len(), 2);
        assert_eq!(
            parsed.executor_profiles[0].description,
            "Small bounded tasks"
        );
        assert_eq!(parsed.default_executor_profile.as_deref(), Some("quick"));
        assert_eq!(parsed.graphical_available, Some(false));
        assert_eq!(
            parsed.disabled_tool_identifiers,
            Some(vec![
                "SHELL".to_owned(),
                "BROWSER_CLICK".to_owned(),
                "OPENAI_COMPUTER_USE".to_owned()
            ])
        );
    }

    #[test]
    fn rejects_invalid_task_configurations() {
        let valid_profile = json!({
            "name": "quick",
            "description": "Fast",
            "providerId": "openai",
            "modelId": "gpt-5-mini",
            "reasoning": "low"
        });

        // Non-object / unknown keys / missing executorProfiles
        for bad in [
            json!(null),
            json!([]),
            json!({}),
            json!({ "executorProfiles": [], "combinedComputerUse": true }),
            json!({ "executorProfiles": "nope" }),
            json!({ "executorProfiles": [], "graphicalAvailable": "yes" }),
            json!({ "executorProfiles": [valid_profile], "defaultExecutorProfile": "missing" }),
            json!({ "executorProfiles": [valid_profile, valid_profile] }),
            json!({ "executorProfiles": [{ "name": "BadName", "description": "x", "providerId": "openai", "modelId": "m", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "provider/model", "description": "x", "providerId": "openai", "modelId": "m", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "   ", "providerId": "openai", "modelId": "m", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "a".repeat(501), "providerId": "openai", "modelId": "m", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "x", "providerId": "openai", "modelId": "m", "reasoning": "imaginary" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "x", "providerId": "openai", "modelId": "m" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "x", "providerId": "bad/provider", "modelId": "m", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "x", "providerId": "-leading-dash", "modelId": "m", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "x", "providerId": "a".repeat(129), "modelId": "m", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "x", "providerId": "openai", "modelId": "gpt\n5", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "x", "providerId": "openai", "modelId": "gpt\r5", "reasoning": "low" }] }),
            json!({ "executorProfiles": [{ "name": "quick", "description": "x", "providerId": "openai", "modelId": "gpt\u{0}5", "reasoning": "low" }] }),
            json!({ "executorProfiles": [], "disabledToolIdentifiers": ["lowercase"] }),
            json!({ "executorProfiles": [], "disabledToolIdentifiers": ["1BAD"] }),
            json!({ "executorProfiles": [], "disabledToolIdentifiers": ["BAD-DASH"] }),
        ] {
            let err = parse_task_configuration(&bad).expect_err(&format!("must fail: {bad}"));
            assert_eq!(err.code(), "invalid_task_settings");
        }

        // > 20 profiles rejected
        let too_many: Vec<Value> = (0..21)
            .map(|i| {
                json!({
                    "name": format!("p{i}"),
                    "description": "desc",
                    "providerId": "openai",
                    "modelId": "gpt-5",
                    "reasoning": "low"
                })
            })
            .collect();
        assert!(parse_task_configuration(&json!({ "executorProfiles": too_many })).is_err());

        // > 100 disabled tool ids rejected
        let too_many_tools: Vec<String> = (0..101).map(|i| format!("TOOL_{i}")).collect();
        assert!(
            parse_task_configuration(&json!({
                "executorProfiles": [],
                "disabledToolIdentifiers": too_many_tools
            }))
            .is_err()
        );
    }

    #[test]
    fn disabled_tool_matching_handles_OutcomeGo_aliases_and_shell_coupling() {
        let mut disabled = BTreeSet::new();
        disabled.insert("OPENAI_COMPUTER_USE".to_owned());
        disabled.insert("BROWSER_CLICK".to_owned());
        disabled.insert("SHELL".to_owned());
        disabled.insert("WEB_SEARCH".to_owned());

        assert!(!is_task_tool_enabled(&disabled, "Computer"));
        assert!(!is_task_tool_enabled(&disabled, "browser_click"));
        assert!(!is_task_tool_enabled(&disabled, "Shell"));
        // AwaitShell couples to Shell
        assert!(!is_task_tool_enabled(&disabled, "AwaitShell"));
        // CamelCase -> SCREAMING_SNAKE_CASE matches WEB_SEARCH
        assert!(!is_task_tool_enabled(&disabled, "WebSearch"));
        // Unrelated tools stay enabled
        assert!(is_task_tool_enabled(&disabled, "WebFetch"));
        assert!(is_task_tool_enabled(&disabled, "ReadFile"));
        assert!(is_task_tool_enabled(&disabled, "browser_navigate"));

        // Namespace-qualified identifier matches bare descriptor tool name
        let mut ns_disabled = BTreeSet::new();
        ns_disabled.insert("GITHUB_CREATE_ISSUE".to_owned());
        assert!(is_task_tool_enabled(&ns_disabled, "create_issue"));
        assert!(!is_task_tool_enabled_in_namespace(
            &ns_disabled,
            "github",
            "create_issue"
        ));
        assert!(is_task_tool_enabled_in_namespace(
            &ns_disabled,
            "gitlab",
            "create_issue"
        ));
    }

    #[test]
    fn normalizes_provider_id_to_lowercase_and_lenient_reader_tolerates_missing_reasoning() {
        let strict = parse_task_configuration(&json!({
            "executorProfiles": [
                {
                    "name": "quick",
                    "description": "Fast",
                    "providerId": "  OpenAI.Custom_1-Prod ",
                    "modelId": " gpt-5-mini ",
                    "reasoning": "low"
                }
            ]
        }))
        .expect("mixed-case valid providerId should normalize to lowercase");
        assert_eq!(
            strict.executor_profiles[0].provider_id,
            "openai.custom_1-prod"
        );
        assert_eq!(strict.executor_profiles[0].model_id, "gpt-5-mini");

        // Lenient DB reader stays tolerant of legacy stored profiles without `reasoning`
        let stored_without_reasoning = json!({
            "executorProfiles": [
                {
                    "name": "legacy",
                    "description": "Stored without reasoning",
                    "providerId": "openai",
                    "modelId": "gpt-5-mini"
                }
            ]
        });
        let lenient = parse_stored_task_configuration(&stored_without_reasoning);
        assert_eq!(lenient.executor_profiles.len(), 1);
        assert_eq!(
            lenient.executor_profiles[0].reasoning,
            ReasoningLevel::Medium
        );
    }

    #[test]
    fn resolves_executor_profiles_for_executor_and_knowledge_work() {
        let cfg = parse_task_configuration(&json!({
            "executorProfiles": [
                {
                    "name": "quick",
                    "description": "Fast",
                    "providerId": "openai",
                    "modelId": "gpt-5-mini",
                    "reasoning": "low"
                },
                {
                    "name": "deep",
                    "description": "Deep",
                    "providerId": "anthropic",
                    "modelId": "claude-sonnet-4-5",
                    "reasoning": "high"
                }
            ],
            "defaultExecutorProfile": "quick"
        }))
        .unwrap();

        // Default profile used when no override passed
        let def = resolve_executor_profile(&cfg, SubagentType::Executor, None, None)
            .unwrap()
            .expect("must resolve default");
        assert_eq!(def.profile_name, "quick");
        assert_eq!(def.provider_id, "openai");
        assert_eq!(def.reasoning, ReasoningLevel::Low);

        // Explicit profile via model arg
        let via_model =
            resolve_executor_profile(&cfg, SubagentType::KnowledgeWork, None, Some("deep"))
                .unwrap()
                .expect("must resolve deep");
        assert_eq!(via_model.profile_name, "deep");
        assert_eq!(via_model.provider_id, "anthropic");
        assert_eq!(via_model.reasoning, ReasoningLevel::High);

        // Explicit profile via executorProfile arg
        let via_ep = resolve_executor_profile(&cfg, SubagentType::Executor, Some("deep"), None)
            .unwrap()
            .expect("must resolve deep");
        assert_eq!(via_ep.profile_name, "deep");

        // Unknown explicit profile rejected
        let err = resolve_executor_profile(&cfg, SubagentType::Executor, Some("missing"), None)
            .unwrap_err();
        assert_eq!(err.code(), "invalid_executor_profile");

        // Non-executor subagent does not auto-inherit default executor profile
        assert!(
            resolve_executor_profile(&cfg, SubagentType::ComputerUse, None, None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn lenient_stored_reader_tolerates_legacy_activity_digests() {
        let stored = json!({
            "activity_digests": { "legacy:1": { "summary": "ok" } },
            "staleThresholdMinutes": 45,
            "disabledToolIdentifiers": ["SHELL"]
        });
        let cfg = parse_stored_task_configuration(&stored);
        assert!(cfg.executor_profiles.is_empty());
        assert_eq!(
            cfg.disabled_tool_identifiers,
            Some(vec!["SHELL".to_owned()])
        );
    }

    #[test]
    fn prompt_section_hides_profiles_in_enterprise_and_notes_headless_mode() {
        let cfg = parse_task_configuration(&json!({
            "executorProfiles": [
                {
                    "name": "quick",
                    "description": "Fast tasks",
                    "providerId": "openai",
                    "modelId": "gpt-5-mini",
                    "reasoning": "low"
                }
            ],
            "defaultExecutorProfile": "quick",
            "graphicalAvailable": false
        }))
        .unwrap();

        let personal = render_task_profiles_prompt_section(&cfg, false);
        assert!(personal.contains("<available_subagent_profiles>"));
        assert!(personal.contains("- quick (default): Fast tasks"));
        assert!(personal.contains("<task_runtime_policy>"));

        let enterprise = render_task_profiles_prompt_section(&cfg, true);
        assert!(!enterprise.contains("<available_subagent_profiles>"));
        assert!(!enterprise.contains("quick"));
        assert!(enterprise.contains("<task_runtime_policy>"));
    }
}

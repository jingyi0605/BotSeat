//! Shared plugin event trigger validation/matching and persistent connector wire contracts
//! (`Spec 010.5`, `FP-072`, `FP-101`).
//!
//! Pure zero-IO logic shared by `botseat-server`, `botseat-worker`, `botseat-computer`,
//! `botseat-plugins`, and `botseat-db`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{CoreError, sha256_hex};

pub const MAX_PLUGIN_TRIGGER_LIST_ITEMS: usize = 50;
pub const MAX_PLUGIN_TRIGGER_ITEM_CHARS: usize = 200;
pub const WHATSAPP_MESSAGE_RECEIVED_EVENT: &str = "message.received";
pub const SIGNAL_MESSAGE_RECEIVED_EVENT: &str = "message.received";
pub const SLACK_STEALTH_PLUGIN_KEY: &str = "slack-stealth";
pub const SLACK_MESSAGE_RECEIVED_EVENT: &str = "message.received";

/// Compute the deterministic 24-hex-char account key (`SHA-256(connectionId)[..24]`)
/// used for private per-account state directories and WhatsApp routine `accountKey` binding.
pub fn plugin_account_key(connection_id: &str) -> String {
    let hex = sha256_hex(connection_id.as_bytes());
    hex[..24].to_owned()
}

/// Validate a 24-character lowercase hex WhatsApp `accountKey`.
pub fn is_valid_whatsapp_account_key(raw: &str) -> bool {
    raw.len() == 24 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Validate a WhatsApp chat JID (`^[0-9][0-9-]*@(s\.whatsapp\.net|g\.us|lid|newsletter)$`, ≤200 chars).
pub fn is_valid_whatsapp_chat_jid(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_PLUGIN_TRIGGER_ITEM_CHARS {
        return false;
    }
    let Some((local, domain)) = raw.split_once('@') else {
        return false;
    };
    if !matches!(domain, "s.whatsapp.net" | "g.us" | "lid" | "newsletter") {
        return false;
    }
    let bytes = local.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_digit()
        && bytes.iter().all(|b| b.is_ascii_digit() || *b == b'-')
}

/// Validate a WhatsApp direct contact JID (`^[0-9]+@(s\.whatsapp\.net|lid)$`, ≤200 chars).
pub fn is_valid_whatsapp_direct_jid(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_PLUGIN_TRIGGER_ITEM_CHARS {
        return false;
    }
    let Some((local, domain)) = raw.split_once('@') else {
        return false;
    };
    if !matches!(domain, "s.whatsapp.net" | "lid") {
        return false;
    }
    !local.is_empty() && local.bytes().all(|b| b.is_ascii_digit())
}

/// Validate a 24-character lowercase hex personal-account `accountKey` (WhatsApp / Signal / Slack).
pub fn is_valid_plugin_account_key(raw: &str) -> bool {
    is_valid_whatsapp_account_key(raw)
}

/// Validate a Signal chat identifier (`contact:<id>` or `group:<id>`, ≤200 chars, no whitespace/control chars).
pub fn is_valid_signal_chat_id(raw: &str) -> bool {
    if raw.is_empty() || raw.chars().count() > MAX_PLUGIN_TRIGGER_ITEM_CHARS {
        return false;
    }
    let Some(rest) = raw
        .strip_prefix("contact:")
        .or_else(|| raw.strip_prefix("group:"))
    else {
        return false;
    };
    !rest.is_empty() && !rest.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Normalize a Signal actor identifier by stripping an optional `contact:` prefix.
pub fn normalize_signal_actor(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix("contact:").unwrap_or(trimmed)
}

/// Validate a Signal contact sender identifier (ACI, E.164 phone number, or `contact:<id>`,
/// rejecting `group:` prefixes, whitespace, and control characters).
pub fn is_valid_signal_actor(raw: &str) -> bool {
    if raw.is_empty()
        || raw.chars().count() > MAX_PLUGIN_TRIGGER_ITEM_CHARS
        || raw.starts_with("group:")
    {
        return false;
    }
    let core = normalize_signal_actor(raw);
    !core.is_empty() && !core.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Validate a Slack channel or DM ID (`^[CGD][A-Z0-9]{7,20}$`):
/// `C...` public channel, `G...` private channel/mpim, `D...` direct message (DM).
pub fn is_valid_slack_channel_id(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    (8..=21).contains(&bytes.len())
        && matches!(bytes[0], b'C' | b'G' | b'D')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// Validate a Slack user ID (`^[UW][A-Z0-9]{7,20}$`).
pub fn is_valid_slack_user_id(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    (8..=21).contains(&bytes.len())
        && matches!(bytes[0], b'U' | b'W')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// Canonical `type = "plugin"` routine trigger configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEventTriggerConfig {
    #[serde(default)]
    pub plugin: Option<String>,
    #[serde(default)]
    pub account_key: Option<String>,
    #[serde(default)]
    pub resource_ids: Vec<String>,
    #[serde(default)]
    pub actors: Vec<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub all_messages: bool,
}

/// Input facts for matching an incoming host-sanitized plugin event against a routine trigger.
#[derive(Debug, Clone, Copy)]
pub struct PluginEventMatchInput<'a> {
    pub plugin_key: &'a str,
    pub account_key: Option<&'a str>,
    pub event_type: &'a str,
    pub resource_id: Option<&'a str>,
    pub actor: Option<&'a str>,
    /// Additional verified actor identifiers for the same sender (for example, a Signal
    /// sender's E.164 phone number alongside their primary ACI).
    pub actor_aliases: &'a [String],
}

/// Validate a `type = "plugin"` trigger configuration across both generic plugins and WhatsApp.
pub fn validate_plugin_event_trigger(cfg: &PluginEventTriggerConfig) -> Result<(), CoreError> {
    if cfg.resource_ids.len() > MAX_PLUGIN_TRIGGER_LIST_ITEMS
        || cfg.actors.len() > MAX_PLUGIN_TRIGGER_LIST_ITEMS
    {
        return Err(CoreError::validation(
            "invalid_plugin_trigger",
            format!(
                "resourceIds and actors each allow at most {MAX_PLUGIN_TRIGGER_LIST_ITEMS} items"
            ),
        ));
    }
    for item in cfg.resource_ids.iter().chain(cfg.actors.iter()) {
        if item.trim().is_empty() || item.chars().count() > MAX_PLUGIN_TRIGGER_ITEM_CHARS {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                format!(
                    "Each trigger filter item must be 1..={MAX_PLUGIN_TRIGGER_ITEM_CHARS} characters"
                ),
            ));
        }
    }

    let is_whatsapp = cfg
        .plugin
        .as_deref()
        .map(str::trim)
        .is_some_and(|p| p == "whatsapp");
    let is_signal = cfg
        .plugin
        .as_deref()
        .map(str::trim)
        .is_some_and(|p| p == "signal");

    if is_whatsapp {
        let Some(ak) = cfg.account_key.as_deref().map(str::trim) else {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "WhatsApp event trigger requires accountKey from connection_status.subscription_account_key",
            ));
        };
        if !is_valid_whatsapp_account_key(ak) {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "WhatsApp accountKey must be a 24-character lowercase hex identifier",
            ));
        }
        if cfg.events.is_empty()
            || !cfg
                .events
                .iter()
                .all(|e| e.trim() == WHATSAPP_MESSAGE_RECEIVED_EVENT)
        {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "WhatsApp event trigger requires events: [\"message.received\"]",
            ));
        }
        for rid in &cfg.resource_ids {
            if !is_valid_whatsapp_chat_jid(rid.trim()) {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    format!("Invalid WhatsApp chat JID '{rid}' in resourceIds"),
                ));
            }
        }
        for actor in &cfg.actors {
            if !is_valid_whatsapp_direct_jid(actor.trim()) {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    format!("Invalid WhatsApp contact JID '{actor}' in actors"),
                ));
            }
        }
        if cfg.all_messages {
            if !cfg.resource_ids.is_empty() || !cfg.actors.is_empty() {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    "WhatsApp allMessages: true cannot be combined with resourceIds or actors",
                ));
            }
        } else if cfg.resource_ids.is_empty() && cfg.actors.is_empty() {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "WhatsApp event trigger must specify resourceIds, actors, or allMessages: true",
            ));
        }
        return Ok(());
    }

    if is_signal {
        let Some(ak) = cfg.account_key.as_deref().map(str::trim) else {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "Signal event trigger requires accountKey from connection_status.subscriptionAccountKey",
            ));
        };
        if !is_valid_plugin_account_key(ak) {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "Signal accountKey must be a 24-character lowercase hex identifier",
            ));
        }
        if cfg.events.is_empty()
            || !cfg
                .events
                .iter()
                .all(|e| e.trim() == SIGNAL_MESSAGE_RECEIVED_EVENT)
        {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "Signal event trigger requires events: [\"message.received\"]",
            ));
        }
        for rid in &cfg.resource_ids {
            if !is_valid_signal_chat_id(rid.trim()) {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    format!(
                        "Invalid Signal chat ID '{rid}' in resourceIds (expected contact:<id> or group:<id>)"
                    ),
                ));
            }
        }
        for actor in &cfg.actors {
            if !is_valid_signal_actor(actor.trim()) {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    format!("Invalid Signal contact identifier '{actor}' in actors"),
                ));
            }
        }
        if cfg.all_messages {
            if !cfg.resource_ids.is_empty() || !cfg.actors.is_empty() {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    "Signal allMessages: true cannot be combined with resourceIds or actors",
                ));
            }
        } else if cfg.resource_ids.is_empty() && cfg.actors.is_empty() {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "Signal event trigger must specify resourceIds, actors, or allMessages: true",
            ));
        }
        return Ok(());
    }

    let is_slack = cfg
        .plugin
        .as_deref()
        .map(str::trim)
        .is_some_and(|p| p == SLACK_STEALTH_PLUGIN_KEY);

    if is_slack {
        let Some(ak) = cfg.account_key.as_deref().map(str::trim) else {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "Slack event trigger requires accountKey from connection_status.subscription_account_key",
            ));
        };
        if !is_valid_whatsapp_account_key(ak) {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "Slack accountKey must be a 24-character lowercase hex identifier",
            ));
        }
        if cfg.events.is_empty()
            || !cfg
                .events
                .iter()
                .all(|e| e.trim() == SLACK_MESSAGE_RECEIVED_EVENT)
        {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "Slack event trigger requires events: [\"message.received\"]",
            ));
        }
        for rid in &cfg.resource_ids {
            if !is_valid_slack_channel_id(rid.trim()) {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    format!(
                        "Invalid Slack channel or DM ID '{rid}' in resourceIds (expected C/G/D prefix)"
                    ),
                ));
            }
        }
        for actor in &cfg.actors {
            if !is_valid_slack_user_id(actor.trim()) {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    format!("Invalid Slack user ID '{actor}' in actors (expected U/W prefix)"),
                ));
            }
        }
        if cfg.all_messages {
            if !cfg.resource_ids.is_empty() || !cfg.actors.is_empty() {
                return Err(CoreError::validation(
                    "invalid_plugin_trigger",
                    "Slack allMessages: true cannot be combined with resourceIds or actors",
                ));
            }
        } else if cfg.resource_ids.is_empty() && cfg.actors.is_empty() {
            return Err(CoreError::validation(
                "invalid_plugin_trigger",
                "Slack event trigger must specify resourceIds, actors, or allMessages: true",
            ));
        }
        return Ok(());
    }

    if cfg.all_messages {
        return Err(CoreError::validation(
            "invalid_plugin_trigger",
            "allMessages is only supported for scoped WhatsApp, Signal, or Slack account triggers",
        ));
    }
    if cfg.resource_ids.is_empty() && cfg.actors.is_empty() {
        return Err(CoreError::validation(
            "invalid_plugin_trigger",
            "Plugin routine trigger must specify at least one of resourceIds or actors",
        ));
    }
    Ok(())
}

/// Recursively validate any `type = "plugin"` entries inside a routine's `trigger_config`
/// (single trigger, `{ "type": "group", "listeners": [...] }`, or bare JSON array).
pub fn validate_routine_trigger_value(trigger_cfg: &Value) -> Result<(), CoreError> {
    if let Some(arr) = trigger_cfg.as_array() {
        for item in arr {
            validate_routine_trigger_value(item)?;
        }
        return Ok(());
    }
    if trigger_cfg.get("type").and_then(Value::as_str) == Some("group")
        && let Some(listeners) = trigger_cfg.get("listeners").and_then(Value::as_array)
    {
        for item in listeners {
            validate_routine_trigger_value(item)?;
        }
        return Ok(());
    }
    if trigger_cfg.get("type").and_then(Value::as_str) == Some("plugin") {
        let parsed: PluginEventTriggerConfig = serde_json::from_value(trigger_cfg.clone())
            .map_err(|e| {
                CoreError::validation(
                    "invalid_plugin_trigger",
                    format!("Invalid plugin trigger configuration: {e}"),
                )
            })?;
        validate_plugin_event_trigger(&parsed)?;
    }
    Ok(())
}

/// Evaluate whether a validated `type = "plugin"` trigger matches an incoming plugin event.
pub fn matches_plugin_event_trigger(
    cfg: &PluginEventTriggerConfig,
    ev: &PluginEventMatchInput<'_>,
) -> bool {
    if validate_plugin_event_trigger(cfg).is_err() {
        return false;
    }

    let trigger_plugin = cfg
        .plugin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Personal-account messaging plugins (WhatsApp, Signal, Slack) strictly require explicit
    // `plugin` and matching `accountKey` so events never leak across accounts or generic triggers.
    if matches!(
        ev.plugin_key,
        "whatsapp" | "signal" | SLACK_STEALTH_PLUGIN_KEY
    ) {
        if trigger_plugin != Some(ev.plugin_key) {
            return false;
        }
        let Some(expected_ak) = cfg.account_key.as_deref().map(str::trim) else {
            return false;
        };
        if ev.account_key != Some(expected_ak) {
            return false;
        }
    } else {
        if let Some(p) = trigger_plugin
            && p != ev.plugin_key
        {
            return false;
        }
        if let Some(ak) = cfg
            .account_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && ev.account_key != Some(ak)
        {
            return false;
        }
    }

    if !cfg.events.is_empty()
        && !cfg
            .events
            .iter()
            .any(|t| t == ev.event_type || ev.event_type.ends_with(&format!(".{t}")))
    {
        return false;
    }

    if cfg.all_messages {
        return true;
    }

    // Spec 005.5 Req 2.2: when BOTH resourceIds and actors are configured, BOTH must match (AND).
    if !cfg.resource_ids.is_empty()
        && !ev
            .resource_id
            .is_some_and(|r| cfg.resource_ids.iter().any(|x| x.trim() == r))
    {
        return false;
    }
    if !cfg.actors.is_empty() {
        let actor_matches = if ev.plugin_key == "signal" {
            let candidates = ev
                .actor
                .into_iter()
                .chain(ev.actor_aliases.iter().map(String::as_str))
                .map(normalize_signal_actor)
                .filter(|s| !s.is_empty());
            candidates
                .into_iter()
                .any(|cand| cfg.actors.iter().any(|x| normalize_signal_actor(x) == cand))
        } else {
            ev.actor
                .is_some_and(|a| cfg.actors.iter().any(|x| x.trim() == a))
        };
        if !actor_matches {
            return false;
        }
    }

    true
}

/// Sanitize a routine's `trigger_config` for enterprise handover export (`FP-080`):
/// removes predecessor personal WhatsApp / Signal / Slack `accountKey` and marks
/// `requiresRebind = true` so personal-account bindings never cross handover boundaries.
pub fn sanitize_whatsapp_handover_trigger(trigger_cfg: &Value) -> Value {
    match trigger_cfg {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(sanitize_whatsapp_handover_trigger)
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = map.clone();
            if out.get("type").and_then(Value::as_str) == Some("group")
                && let Some(listeners) = out.get("listeners")
            {
                out.insert(
                    "listeners".to_owned(),
                    sanitize_whatsapp_handover_trigger(listeners),
                );
            }
            if out.get("type").and_then(Value::as_str) == Some("plugin")
                && matches!(
                    out.get("plugin").and_then(Value::as_str),
                    Some("whatsapp" | "signal" | SLACK_STEALTH_PLUGIN_KEY)
                )
            {
                out.remove("accountKey");
                out.insert("requiresRebind".to_owned(), Value::Bool(true));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Alias for `sanitize_whatsapp_handover_trigger` covering all personal-account connectors.
pub fn sanitize_personal_account_handover_trigger(trigger_cfg: &Value) -> Value {
    sanitize_whatsapp_handover_trigger(trigger_cfg)
}

/// Contract for supervising one persistent `stdio` MCP connector per connection inside
/// `botseat-worker` / `botseat-daemon` (zero `botseat-computer` dependency).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistentConnectorSpec {
    pub connection_id: String,
    pub plugin_key: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Ephemeral runtime secrets passed ONLY in-memory over the private stdio handshake
    /// (`initialize` private params) — NEVER serialized to `supervisor.json`, NEVER passed in
    /// child process `env` or `argv`, zeroized on drop, and redacted in `Debug` output.
    #[serde(skip)]
    pub secret_env: BTreeMap<String, Zeroizing<String>>,
    #[serde(default = "default_runtime_generation")]
    pub runtime_generation: u64,
    #[serde(default)]
    pub media_root: Option<String>,
    /// Whether `restore_persisted()` may auto-start this connector on daemon boot without
    /// database secret decryption (`true` for WhatsApp; `false` for secret-bearing connectors
    /// such as `slack-stealth` which are restored by `LongPollSupervisor` from PG17).
    #[serde(default = "default_persist_auto_start")]
    pub persist_auto_start: bool,
}

impl std::fmt::Debug for PersistentConnectorSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_keys: Vec<&str> = self.secret_env.keys().map(String::as_str).collect();
        f.debug_struct("PersistentConnectorSpec")
            .field("connection_id", &self.connection_id)
            .field("plugin_key", &self.plugin_key)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &self.env)
            .field("secret_env_keys", &redacted_keys)
            .field("runtime_generation", &self.runtime_generation)
            .field("media_root", &self.media_root)
            .field("persist_auto_start", &self.persist_auto_start)
            .finish()
    }
}

fn default_runtime_generation() -> u64 {
    1
}

fn default_persist_auto_start() -> bool {
    true
}

/// Request payload for `POST /v1/connectors/list-tools`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorListToolsRequest {
    pub spec: PersistentConnectorSpec,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Request payload for `POST /v1/connectors/invoke`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorInvokeRequest {
    pub spec: PersistentConnectorSpec,
    pub tool_name: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Request payload for `POST /v1/connectors/status` and `POST /v1/connectors/stop`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorIdentityRequest {
    pub connection_id: String,
    pub plugin_key: String,
}

/// Request payload for `POST /v1/connectors/remove-state`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorRemoveStateRequest {
    pub connection_id: String,
    pub plugin_key: String,
    #[serde(default)]
    pub remove_tool: Option<String>,
    #[serde(default)]
    pub spec: Option<PersistentConnectorSpec>,
}

/// Status snapshot returned by `POST /v1/connectors/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistentConnectorStatus {
    pub connection_id: String,
    pub plugin_key: String,
    pub account_key: String,
    pub running: bool,
    pub pid: Option<u32>,
    pub restart_count: u64,
    pub runtime_generation: u64,
    pub state_dir_exists: bool,
    pub last_exit_code: Option<i32>,
    pub last_error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn account_key_is_24_lowercase_hex_chars() {
        let key = plugin_account_key("01960000-0000-7000-8000-000000000001");
        assert_eq!(key.len(), 24);
        assert!(is_valid_whatsapp_account_key(&key));
    }

    #[test]
    fn whatsapp_trigger_validation_covers_chat_contact_and_all_messages() {
        let ak = plugin_account_key("conn-1");

        // 1. By chat/group JID
        let by_chat = PluginEventTriggerConfig {
            plugin: Some("whatsapp".to_owned()),
            account_key: Some(ak.clone()),
            resource_ids: vec!["120363012345678901@g.us".to_owned()],
            actors: vec![],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&by_chat).is_ok());

        // 2. By contact actor JID
        let by_actor = PluginEventTriggerConfig {
            plugin: Some("whatsapp".to_owned()),
            account_key: Some(ak.clone()),
            resource_ids: vec![],
            actors: vec!["8613800138000@s.whatsapp.net".to_owned()],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&by_actor).is_ok());

        // 3. Whole account explicit opt-in
        let all_msgs = PluginEventTriggerConfig {
            plugin: Some("whatsapp".to_owned()),
            account_key: Some(ak.clone()),
            resource_ids: vec![],
            actors: vec![],
            events: vec!["message.received".to_owned()],
            all_messages: true,
        };
        assert!(validate_plugin_event_trigger(&all_msgs).is_ok());

        // 4. Reject allMessages combined with resourceIds
        let invalid_combo = PluginEventTriggerConfig {
            plugin: Some("whatsapp".to_owned()),
            account_key: Some(ak.clone()),
            resource_ids: vec!["8613800138000@s.whatsapp.net".to_owned()],
            actors: vec![],
            events: vec!["message.received".to_owned()],
            all_messages: true,
        };
        assert!(validate_plugin_event_trigger(&invalid_combo).is_err());

        // 5. Reject missing accountKey
        let missing_ak = PluginEventTriggerConfig {
            plugin: Some("whatsapp".to_owned()),
            account_key: None,
            resource_ids: vec!["8613800138000@s.whatsapp.net".to_owned()],
            actors: vec![],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&missing_ak).is_err());

        // 6. Reject group JID in actors
        let bad_actor = PluginEventTriggerConfig {
            plugin: Some("whatsapp".to_owned()),
            account_key: Some(ak),
            resource_ids: vec![],
            actors: vec!["120363012345678901@g.us".to_owned()],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&bad_actor).is_err());
    }

    #[test]
    fn whatsapp_matching_enforces_and_semantics_and_account_isolation() {
        let ak1 = plugin_account_key("conn-1");
        let ak2 = plugin_account_key("conn-2");

        let both = PluginEventTriggerConfig {
            plugin: Some("whatsapp".to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec!["120363012345678901@g.us".to_owned()],
            actors: vec!["8613800138000@s.whatsapp.net".to_owned()],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };

        // Both chat and actor match -> true
        assert!(matches_plugin_event_trigger(
            &both,
            &PluginEventMatchInput {
                plugin_key: "whatsapp",
                account_key: Some(&ak1),
                event_type: "message.received",
                resource_id: Some("120363012345678901@g.us"),
                actor: Some("8613800138000@s.whatsapp.net"),
                actor_aliases: &[],
            }
        ));

        // Same group, different sender -> false (AND semantics)
        assert!(!matches_plugin_event_trigger(
            &both,
            &PluginEventMatchInput {
                plugin_key: "whatsapp",
                account_key: Some(&ak1),
                event_type: "message.received",
                resource_id: Some("120363012345678901@g.us"),
                actor: Some("8613900139000@s.whatsapp.net"),
                actor_aliases: &[],
            }
        ));

        // Different account -> false
        assert!(!matches_plugin_event_trigger(
            &both,
            &PluginEventMatchInput {
                plugin_key: "whatsapp",
                account_key: Some(&ak2),
                event_type: "message.received",
                resource_id: Some("120363012345678901@g.us"),
                actor: Some("8613800138000@s.whatsapp.net"),
                actor_aliases: &[],
            }
        ));

        // Generic trigger without plugin="whatsapp" never matches WhatsApp events
        let generic = PluginEventTriggerConfig {
            plugin: None,
            account_key: None,
            resource_ids: vec!["120363012345678901@g.us".to_owned()],
            actors: vec![],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(!matches_plugin_event_trigger(
            &generic,
            &PluginEventMatchInput {
                plugin_key: "whatsapp",
                account_key: Some(&ak1),
                event_type: "message.received",
                resource_id: Some("120363012345678901@g.us"),
                actor: Some("8613800138000@s.whatsapp.net"),
                actor_aliases: &[],
            }
        ));
    }

    #[test]
    fn handover_trigger_sanitization_strips_whatsapp_account_key() {
        let raw = json!({
            "type": "group",
            "listeners": [
                {
                    "type": "plugin",
                    "plugin": "whatsapp",
                    "accountKey": "0123456789abcdef01234567",
                    "events": ["message.received"],
                    "allMessages": true
                },
                {
                    "type": "plugin",
                    "plugin": "home-assistant",
                    "resourceIds": ["binary_sensor.door"]
                }
            ]
        });
        let sanitized = sanitize_whatsapp_handover_trigger(&raw);
        let listeners = sanitized["listeners"].as_array().unwrap();
        assert!(listeners[0].get("accountKey").is_none());
        assert_eq!(listeners[0]["requiresRebind"], json!(true));
        assert_eq!(listeners[1]["plugin"], json!("home-assistant"));
    }

    #[test]
    fn signal_trigger_validation_matching_and_handover_sanitization() {
        let ak1 = plugin_account_key("sig-conn-1");
        let ak2 = plugin_account_key("sig-conn-2");
        let alice_aci = "11111111-2222-3333-4444-555555555555";
        let grp_id = "group:abcDEF123==";

        let by_group = PluginEventTriggerConfig {
            plugin: Some("signal".to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec![grp_id.to_owned()],
            actors: vec![],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&by_group).is_ok());

        let by_contact = PluginEventTriggerConfig {
            plugin: Some("signal".to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec![],
            actors: vec![format!("contact:{alice_aci}")],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&by_contact).is_ok());

        let whole_account = PluginEventTriggerConfig {
            plugin: Some("signal".to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec![],
            actors: vec![],
            events: vec!["message.received".to_owned()],
            all_messages: true,
        };
        assert!(validate_plugin_event_trigger(&whole_account).is_ok());

        // Reject invalid resourceId without contact:/group: prefix
        let bad_res = PluginEventTriggerConfig {
            plugin: Some("signal".to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec![alice_aci.to_owned()],
            actors: vec![],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&bad_res).is_err());

        // Reject group: prefix in actors
        let bad_actor = PluginEventTriggerConfig {
            plugin: Some("signal".to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec![],
            actors: vec![grp_id.to_owned()],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&bad_actor).is_err());

        // Reject allMessages combined with actors
        let bad_combo = PluginEventTriggerConfig {
            plugin: Some("signal".to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec![],
            actors: vec![alice_aci.to_owned()],
            events: vec!["message.received".to_owned()],
            all_messages: true,
        };
        assert!(validate_plugin_event_trigger(&bad_combo).is_err());

        // Matching normalizes optional contact: prefix on actor & enforces account isolation
        let aliases = vec!["+15551234567".to_owned()];
        assert!(matches_plugin_event_trigger(
            &by_contact,
            &PluginEventMatchInput {
                plugin_key: "signal",
                account_key: Some(&ak1),
                event_type: "message.received",
                resource_id: Some(grp_id),
                actor: Some(alice_aci),
                actor_aliases: &aliases,
            }
        ));
        assert!(!matches_plugin_event_trigger(
            &by_contact,
            &PluginEventMatchInput {
                plugin_key: "signal",
                account_key: Some(&ak2),
                event_type: "message.received",
                resource_id: Some(grp_id),
                actor: Some(alice_aci),
                actor_aliases: &aliases,
            }
        ));

        // Phone-number actor trigger matches via actor_aliases (positive + negative)
        let by_phone = PluginEventTriggerConfig {
            plugin: Some("signal".to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec![],
            actors: vec!["+15551234567".to_owned()],
            events: vec!["message.received".to_owned()],
            all_messages: false,
        };
        assert!(matches_plugin_event_trigger(
            &by_phone,
            &PluginEventMatchInput {
                plugin_key: "signal",
                account_key: Some(&ak1),
                event_type: "message.received",
                resource_id: Some(grp_id),
                actor: Some(alice_aci),
                actor_aliases: &aliases,
            }
        ));
        let other_phone = vec!["+15559998888".to_owned()];
        assert!(!matches_plugin_event_trigger(
            &by_phone,
            &PluginEventMatchInput {
                plugin_key: "signal",
                account_key: Some(&ak1),
                event_type: "message.received",
                resource_id: Some(grp_id),
                actor: Some(alice_aci),
                actor_aliases: &other_phone,
            }
        ));

        // Handover sanitization strips Signal accountKey & marks requiresRebind
        let raw = json!({
            "type": "plugin",
            "plugin": "signal",
            "accountKey": ak1,
            "events": ["message.received"],
            "allMessages": true
        });
        let sanitized = sanitize_whatsapp_handover_trigger(&raw);
        assert!(sanitized.get("accountKey").is_none());
        assert_eq!(sanitized["requiresRebind"], json!(true));
    }

    #[test]
    fn slack_trigger_validation_matching_and_handover_sanitization() {
        let ak1 = plugin_account_key("slack-conn-1");
        let ak2 = plugin_account_key("slack-conn-2");

        // 1. Channel wake
        let by_channel = PluginEventTriggerConfig {
            plugin: Some(SLACK_STEALTH_PLUGIN_KEY.to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec!["C0123456789".to_owned()],
            actors: vec![],
            events: vec![SLACK_MESSAGE_RECEIVED_EVENT.to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&by_channel).is_ok());

        // 2. DM wake
        let by_dm = PluginEventTriggerConfig {
            plugin: Some(SLACK_STEALTH_PLUGIN_KEY.to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec!["D0987654321".to_owned()],
            actors: vec![],
            events: vec![SLACK_MESSAGE_RECEIVED_EVENT.to_owned()],
            all_messages: false,
        };
        assert!(validate_plugin_event_trigger(&by_dm).is_ok());

        // 3. Whole workspace wake
        let whole_ws = PluginEventTriggerConfig {
            plugin: Some(SLACK_STEALTH_PLUGIN_KEY.to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec![],
            actors: vec![],
            events: vec![SLACK_MESSAGE_RECEIVED_EVENT.to_owned()],
            all_messages: true,
        };
        assert!(validate_plugin_event_trigger(&whole_ws).is_ok());

        // 4. Reject invalid channel ID & invalid actor ID & combo with allMessages
        assert!(
            validate_plugin_event_trigger(&PluginEventTriggerConfig {
                plugin: Some(SLACK_STEALTH_PLUGIN_KEY.to_owned()),
                account_key: Some(ak1.clone()),
                resource_ids: vec!["not-a-channel".to_owned()],
                actors: vec![],
                events: vec![SLACK_MESSAGE_RECEIVED_EVENT.to_owned()],
                all_messages: false,
            })
            .is_err()
        );
        assert!(
            validate_plugin_event_trigger(&PluginEventTriggerConfig {
                plugin: Some(SLACK_STEALTH_PLUGIN_KEY.to_owned()),
                account_key: Some(ak1.clone()),
                resource_ids: vec![],
                actors: vec!["C0123456789".to_owned()],
                events: vec![SLACK_MESSAGE_RECEIVED_EVENT.to_owned()],
                all_messages: false,
            })
            .is_err()
        );
        assert!(
            validate_plugin_event_trigger(&PluginEventTriggerConfig {
                plugin: Some(SLACK_STEALTH_PLUGIN_KEY.to_owned()),
                account_key: Some(ak1.clone()),
                resource_ids: vec!["C0123456789".to_owned()],
                actors: vec![],
                events: vec![SLACK_MESSAGE_RECEIVED_EVENT.to_owned()],
                all_messages: true,
            })
            .is_err()
        );

        // 5. AND semantics + account isolation
        let channel_and_user = PluginEventTriggerConfig {
            plugin: Some(SLACK_STEALTH_PLUGIN_KEY.to_owned()),
            account_key: Some(ak1.clone()),
            resource_ids: vec!["C0123456789".to_owned()],
            actors: vec!["U0123456789".to_owned()],
            events: vec![SLACK_MESSAGE_RECEIVED_EVENT.to_owned()],
            all_messages: false,
        };
        assert!(matches_plugin_event_trigger(
            &channel_and_user,
            &PluginEventMatchInput {
                plugin_key: SLACK_STEALTH_PLUGIN_KEY,
                account_key: Some(&ak1),
                event_type: SLACK_MESSAGE_RECEIVED_EVENT,
                resource_id: Some("C0123456789"),
                actor: Some("U0123456789"),
                actor_aliases: &[],
            }
        ));
        assert!(!matches_plugin_event_trigger(
            &channel_and_user,
            &PluginEventMatchInput {
                plugin_key: SLACK_STEALTH_PLUGIN_KEY,
                account_key: Some(&ak2),
                event_type: SLACK_MESSAGE_RECEIVED_EVENT,
                resource_id: Some("C0123456789"),
                actor: Some("U0123456789"),
                actor_aliases: &[],
            }
        ));

        // 6. Handover strips slack-stealth accountKey
        let handover_raw = json!({
            "type": "plugin",
            "plugin": SLACK_STEALTH_PLUGIN_KEY,
            "accountKey": ak1,
            "events": ["message.received"],
            "allMessages": true
        });
        let sanitized = sanitize_personal_account_handover_trigger(&handover_raw);
        assert!(sanitized.get("accountKey").is_none());
        assert_eq!(sanitized["requiresRebind"], json!(true));
    }

    #[test]
    fn persistent_connector_spec_never_serializes_or_prints_secret_env() {
        let mut secret_env = BTreeMap::new();
        secret_env.insert(
            "SLACK_MCP_XOXC_TOKEN".to_owned(),
            Zeroizing::new("xoxc-super-secret-value".to_owned()),
        );
        secret_env.insert(
            "SLACK_MCP_XOXD_TOKEN".to_owned(),
            Zeroizing::new("xoxd-super-secret-cookie".to_owned()),
        );
        let spec = PersistentConnectorSpec {
            connection_id: "01960000-0000-7000-8000-000000000001".to_owned(),
            plugin_key: SLACK_STEALTH_PLUGIN_KEY.to_owned(),
            command: "botseat-connector".to_owned(),
            args: vec![SLACK_STEALTH_PLUGIN_KEY.to_owned()],
            env: BTreeMap::new(),
            secret_env,
            runtime_generation: 1,
            media_root: None,
            persist_auto_start: false,
        };
        let serialized = serde_json::to_string(&spec).unwrap();
        assert!(!serialized.contains("xoxc-super-secret-value"));
        assert!(!serialized.contains("xoxd-super-secret-cookie"));
        let debug_str = format!("{spec:?}");
        assert!(!debug_str.contains("xoxc-super-secret-value"));
        assert!(!debug_str.contains("xoxd-super-secret-cookie"));
        assert!(debug_str.contains("SLACK_MCP_XOXC_TOKEN"));
    }
}

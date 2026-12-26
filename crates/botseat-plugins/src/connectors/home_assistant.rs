//! Native Rust Home Assistant connector exposing 24 bot-facing tools and 1 host event poller.
//!
//! Covers:
//! - Read & diagnostics (12): `ha_system_info`, `ha_search_entities`, `ha_list_topology`,
//!   `ha_get_states`, `ha_list_services`, `ha_get_history`, `ha_get_logbook`,
//!   `ha_get_statistics`, `ha_get_traces`, `ha_get_error_log`, `ha_render_template`,
//!   `ha_get_camera_snapshot`
//! - Control & watch (3): `ha_control_device`, `ha_call_service`, `ha_watch_manage`
//! - Admin & dashboards (9): `ha_list_automations_scripts_scenes`, `ha_get_config_item`,
//!   `ha_save_automation`, `ha_save_script`, `ha_save_scene`, `ha_manage_helper`,
//!   `ha_manage_organization`, `ha_get_dashboard`, `ha_save_dashboard`
//! - Host-only event bridge (1): `_host_events_poll`

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::Engine as _;
use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const URI_COMPONENT_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use uuid::Uuid;

use crate::manifest::{PluginToolDef, ToolRisk};
use crate::redactor::redact_text;
use crate::url_guard::parse_service_url;

pub const DEFAULT_HIGH_RISK_DOMAINS: &[&str] = &["lock", "alarm_control_panel", "siren"];

pub const ADMIN_ONLY_SERVICE_DOMAINS: &[&str] = &[
    "homeassistant",
    "hassio",
    "recorder",
    "logger",
    "system_log",
    "backup",
    "update",
    "config",
    "shell_command",
    "python_script",
    "rest_command",
];

const DEVICE_CONTROL_ALLOWED_HA_SERVICES: &[&str] =
    &["turn_on", "turn_off", "toggle", "update_entity"];

const GENERIC_HA_ACTIONS: &[&str] = &["turn_on", "turn_off", "toggle", "update_entity"];

const HELPER_TYPES: &[&str] = &[
    "input_boolean",
    "input_number",
    "input_text",
    "input_select",
    "input_datetime",
    "timer",
    "counter",
];

const MAX_CAMERA_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
const MAX_EVENT_BUFFER_SIZE: usize = 500;
const MAX_WAIT_SECONDS: u64 = 25;
const MAX_POLL_LIMIT: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HaAccessProfile {
    ReadOnly = 0,
    DeviceControl = 1,
    Admin = 2,
}

impl HaAccessProfile {
    pub fn parse(raw: Option<&str>) -> Result<Self, CoreError> {
        let norm = raw.unwrap_or("").trim().to_ascii_lowercase();
        match norm.as_str() {
            "" | "device_control" => Ok(Self::DeviceControl),
            "read_only" => Ok(Self::ReadOnly),
            "admin" => Ok(Self::Admin),
            other => Err(CoreError::validation(
                "ha_config_error",
                format!(
                    "Invalid HA_ACCESS_PROFILE '{other}'. Expected one of: read_only, device_control, admin."
                ),
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::DeviceControl => "device_control",
            Self::Admin => "admin",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HaWatchRule {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domains: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_states: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_states: Option<Vec<String>>,
    #[serde(default = "default_state_changed")]
    pub event_type: String,
    #[serde(default = "default_cooldown_seconds")]
    pub cooldown_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn default_state_changed() -> String {
    "state_changed".to_owned()
}

fn default_cooldown_seconds() -> u64 {
    5
}

pub fn parse_domain_list(raw: Option<&str>) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for part in raw
        .unwrap_or("")
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
    {
        let domain = part.trim().trim_end_matches('.').to_ascii_lowercase();
        if !domain.is_empty()
            && domain
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            set.insert(domain);
        }
    }
    set
}

pub fn normalize_watch_rule(raw: &Value, fallback_id: &str) -> Result<HaWatchRule, CoreError> {
    let obj = raw.as_object().ok_or_else(|| {
        CoreError::validation("invalid_args", "Each watch rule must be a JSON object.")
    })?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect::<String>())
        .unwrap_or_else(|| fallback_id.to_owned());
    let event_type = if obj.get("eventType").and_then(Value::as_str) == Some("automation_triggered")
    {
        "automation_triggered".to_owned()
    } else {
        "state_changed".to_owned()
    };
    let str_list = |key: &str, lower: bool| -> Option<Vec<String>> {
        let arr = obj.get(key).and_then(Value::as_array)?;
        let cleaned: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                if lower {
                    s.to_ascii_lowercase()
                } else {
                    s.to_owned()
                }
            })
            .collect();
        if cleaned.is_empty() {
            None
        } else {
            Some(cleaned)
        }
    };
    let entity_ids = str_list("entityIds", true);
    let domains = str_list("domains", true);
    let to_states = str_list("toStates", false);
    let from_states = str_list("fromStates", false);
    if event_type == "state_changed" && entity_ids.is_none() && domains.is_none() {
        return Err(CoreError::validation(
            "invalid_args",
            format!(
                "Watch rule '{id}' for state_changed must specify at least one entityIds or domains filter."
            ),
        ));
    }
    let cooldown_seconds = obj
        .get("cooldownSeconds")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .min(3600);
    let label = obj
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(120).collect::<String>());
    Ok(HaWatchRule {
        id,
        entity_ids,
        domains,
        to_states,
        from_states,
        event_type,
        cooldown_seconds,
        label,
    })
}

pub fn parse_watch_rules(raw: Option<&str>) -> Result<Vec<HaWatchRule>, CoreError> {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('[') {
        let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
            CoreError::validation("ha_config_error", "HA_WATCH_RULES JSON is malformed.")
        })?;
        let arr = parsed.as_array().ok_or_else(|| {
            CoreError::validation(
                "ha_config_error",
                "HA_WATCH_RULES JSON must be an array of watch rules.",
            )
        })?;
        let mut out = Vec::with_capacity(arr.len());
        for (idx, item) in arr.iter().enumerate() {
            out.push(normalize_watch_rule(item, &format!("config-{}", idx + 1))?);
        }
        return Ok(out);
    }

    let mut rules = Vec::new();
    for (idx, raw_item) in trimmed
        .split(['\n', ',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        if raw_item == "automation_triggered" {
            rules.push(HaWatchRule {
                id: format!("config-{}", idx + 1),
                entity_ids: None,
                domains: None,
                to_states: None,
                from_states: None,
                event_type: "automation_triggered".to_owned(),
                cooldown_seconds: 5,
                label: None,
            });
            continue;
        }
        let (target_raw, state_filter) = match raw_item.split_once('=') {
            Some((lhs, rhs)) => (lhs.trim().to_ascii_lowercase(), rhs.trim()),
            None => (raw_item.to_ascii_lowercase(), ""),
        };
        if target_raw.is_empty() {
            continue;
        }
        let to_states: Option<Vec<String>> = if state_filter.is_empty() {
            None
        } else {
            let list: Vec<String> = state_filter
                .split('|')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if list.is_empty() { None } else { Some(list) }
        };
        if let Some(domain) = target_raw.strip_suffix(".*") {
            rules.push(HaWatchRule {
                id: format!("config-{}", idx + 1),
                entity_ids: None,
                domains: Some(vec![domain.to_owned()]),
                to_states,
                from_states: None,
                event_type: "state_changed".to_owned(),
                cooldown_seconds: 5,
                label: None,
            });
        } else if !target_raw.contains('.') {
            rules.push(HaWatchRule {
                id: format!("config-{}", idx + 1),
                entity_ids: None,
                domains: Some(vec![target_raw]),
                to_states,
                from_states: None,
                event_type: "state_changed".to_owned(),
                cooldown_seconds: 5,
                label: None,
            });
        } else {
            rules.push(HaWatchRule {
                id: format!("config-{}", idx + 1),
                entity_ids: Some(vec![target_raw]),
                domains: None,
                to_states,
                from_states: None,
                event_type: "state_changed".to_owned(),
                cooldown_seconds: 5,
                label: None,
            });
        }
    }
    Ok(rules)
}

#[derive(Debug, Clone)]
pub struct HaConfig {
    pub base_url: String,
    pub ws_url: String,
    pub access_token: String,
    pub access_profile: HaAccessProfile,
    pub allowed_high_risk_domains: BTreeSet<String>,
    pub watch_rules: Vec<HaWatchRule>,
    pub state_file_path: Option<PathBuf>,
}

impl HaConfig {
    pub fn new(
        base_url: &str,
        access_token: impl Into<String>,
        access_profile: Option<&str>,
        allowed_high_risk_domains: Option<&str>,
        watch_rules: Option<&str>,
        state_dir: Option<&str>,
    ) -> Result<Self, CoreError> {
        let parsed = parse_service_url(base_url)?;
        if parsed.query().is_some() || parsed.fragment().is_some() || base_url.contains('#') {
            return Err(CoreError::validation(
                "ha_config_error",
                "HA_BASE_URL must not contain query parameters or URL fragments.",
            ));
        }
        let token = access_token.into().trim().to_owned();
        if token.is_empty() {
            return Err(CoreError::validation(
                "ha_config_error",
                "HA_ACCESS_TOKEN is required.",
            ));
        }
        let norm_base = parsed.as_str().trim_end_matches('/').to_owned();
        let ws_url = if let Some(rest) = norm_base.strip_prefix("https://") {
            format!("wss://{rest}/api/websocket")
        } else if let Some(rest) = norm_base.strip_prefix("http://") {
            format!("ws://{rest}/api/websocket")
        } else {
            return Err(CoreError::validation(
                "ha_config_error",
                "HA_BASE_URL must use http:// or https://.",
            ));
        };
        // Runtime watch rules must survive restarts. Without an explicit state dir, fall back to a
        // per-instance folder under the user's home so rules are never silently memory-only.
        let state_file_path = state_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|dir| PathBuf::from(dir).join("ha-watch-rules.json"))
            .or_else(|| {
                let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
                let digest = hex::encode(Sha256::digest(norm_base.as_bytes()));
                Some(
                    PathBuf::from(home)
                        .join(".botseat")
                        .join("plugin-state")
                        .join("home-assistant")
                        .join(&digest[..16])
                        .join("ha-watch-rules.json"),
                )
            });
        Ok(Self {
            base_url: norm_base,
            ws_url,
            access_token: token,
            access_profile: HaAccessProfile::parse(access_profile)?,
            allowed_high_risk_domains: parse_domain_list(allowed_high_risk_domains),
            watch_rules: parse_watch_rules(watch_rules)?,
            state_file_path,
        })
    }

    pub fn bridge_key(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.base_url.as_bytes());
        hasher.update(b"|");
        hasher.update(self.access_token.as_bytes());
        hasher.update(b"|");
        hasher.update(
            self.state_file_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
                .as_bytes(),
        );
        hasher.update(b"|");
        hasher.update(
            serde_json::to_string(&self.watch_rules)
                .unwrap_or_default()
                .as_bytes(),
        );
        hex::encode(hasher.finalize())
    }
}

pub fn assert_tool_profile_allowed(
    tool_name: &str,
    min_profile: HaAccessProfile,
    cfg: &HaConfig,
) -> Result<(), CoreError> {
    if cfg.access_profile < min_profile {
        return Err(CoreError::forbidden(
            "ha_policy_denied",
            format!(
                "Tool '{tool_name}' requires HA_ACCESS_PROFILE='{}', but this account is configured as '{}'.",
                min_profile.as_str(),
                cfg.access_profile.as_str()
            ),
        ));
    }
    Ok(())
}

pub fn assert_service_call_allowed(
    domain: &str,
    service: &str,
    entity_ids: &[String],
    cfg: &HaConfig,
) -> Result<(), CoreError> {
    let norm_domain = domain.trim().to_ascii_lowercase();
    let norm_service = service.trim().to_ascii_lowercase();

    if cfg.access_profile == HaAccessProfile::ReadOnly {
        return Err(CoreError::forbidden(
            "ha_policy_denied",
            format!(
                "Service calls ({norm_domain}.{norm_service}) are blocked in read_only profile."
            ),
        ));
    }

    if cfg.access_profile == HaAccessProfile::DeviceControl
        && ADMIN_ONLY_SERVICE_DOMAINS.contains(&norm_domain.as_str())
        && !(norm_domain == "homeassistant"
            && DEVICE_CONTROL_ALLOWED_HA_SERVICES.contains(&norm_service.as_str()))
    {
        return Err(CoreError::forbidden(
            "ha_guardrail_blocked",
            format!("Service '{norm_domain}.{norm_service}' requires HA_ACCESS_PROFILE='admin'."),
        ));
    }

    let mut domains_to_check = BTreeSet::new();
    domains_to_check.insert(norm_domain);
    for eid in entity_ids {
        if let Some(dom) = eid.trim().to_ascii_lowercase().split('.').next()
            && !dom.is_empty()
        {
            domains_to_check.insert(dom.to_owned());
        }
    }

    for candidate in domains_to_check {
        if DEFAULT_HIGH_RISK_DOMAINS.contains(&candidate.as_str())
            && !cfg.allowed_high_risk_domains.contains(&candidate)
        {
            return Err(CoreError::forbidden(
                "ha_guardrail_blocked",
                format!(
                    "Control of high-risk domain '{candidate}' is blocked by default. Add '{candidate}' to HA_ALLOWED_HIGH_RISK_DOMAINS in account settings to allow it."
                ),
            ));
        }
    }
    Ok(())
}

fn matches_pattern(value: &str, pattern: &str) -> bool {
    let lv = value.to_ascii_lowercase();
    let lp = pattern.to_ascii_lowercase();
    if !lp.contains('*') {
        return lv == lp;
    }
    let parts: Vec<&str> = lp.split('*').collect();
    let mut rest = lv.as_str();
    if let Some(first) = parts.first()
        && !first.is_empty()
    {
        let Some(after) = rest.strip_prefix(first) else {
            return false;
        };
        rest = after;
    }
    for mid in &parts[1..parts.len().saturating_sub(1)] {
        if mid.is_empty() {
            continue;
        }
        let Some(idx) = rest.find(mid) else {
            return false;
        };
        rest = &rest[idx + mid.len()..];
    }
    if parts.len() > 1
        && let Some(last) = parts.last()
        && !last.is_empty()
    {
        return rest.ends_with(last);
    }
    true
}

fn matches_entity_or_domain(entity_id: &str, rule: &HaWatchRule) -> bool {
    let norm = entity_id.to_ascii_lowercase();
    let domain = norm.split('.').next().unwrap_or("");
    let has_entity = rule.entity_ids.as_ref().is_some_and(|v| !v.is_empty());
    let has_domain = rule.domains.as_ref().is_some_and(|v| !v.is_empty());
    if !has_entity && !has_domain {
        return rule.event_type == "automation_triggered";
    }
    let entity_hit = rule
        .entity_ids
        .as_ref()
        .is_some_and(|list| list.iter().any(|p| matches_pattern(&norm, p)));
    let domain_hit = rule
        .domains
        .as_ref()
        .is_some_and(|list| list.iter().any(|d| d.eq_ignore_ascii_case(domain)));
    entity_hit || domain_hit
}

fn includes_ci(list: Option<&Vec<String>>, value: Option<&str>) -> bool {
    let Some(items) = list else {
        return true;
    };
    if items.is_empty() {
        return true;
    }
    let Some(val) = value else {
        return false;
    };
    items.iter().any(|item| item.eq_ignore_ascii_case(val))
}

#[derive(Debug, Default)]
struct HaBridgeState {
    runtime_rules: Vec<HaWatchRule>,
    seq: u64,
    buffer: VecDeque<(u64, Value)>,
    cooldowns: BTreeMap<String, i64>,
}

/// Stateful in-process Home Assistant real-time WebSocket event bridge backing
/// `ha_watch_manage` and `_host_events_poll`.
pub struct HaEventBridge {
    boot_id: String,
    ws_url: String,
    access_token: String,
    static_rules: Vec<HaWatchRule>,
    state_file_path: Option<PathBuf>,
    state: Mutex<HaBridgeState>,
    notify: Arc<Notify>,
    ws_connected: AtomicBool,
    ws_task_started: AtomicBool,
}

static HA_BRIDGES: LazyLock<Mutex<BTreeMap<String, Arc<HaEventBridge>>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

impl HaEventBridge {
    pub fn get_or_create(cfg: &HaConfig) -> Arc<Self> {
        let key = cfg.bridge_key();
        let mut guard = HA_BRIDGES.lock().expect("ha_bridges");
        if let Some(existing) = guard.get(&key) {
            return Arc::clone(existing);
        }
        let created = Arc::new(Self::new(cfg, None));
        guard.insert(key, Arc::clone(&created));
        created
    }

    pub fn new(cfg: &HaConfig, boot_id: Option<String>) -> Self {
        let bid = boot_id.unwrap_or_else(|| {
            let u = Uuid::new_v4().simple().to_string();
            format!("ha-{}", &u[..10])
        });
        let mut runtime_rules = Vec::new();
        if let Some(ref path) = cfg.state_file_path
            && let Ok(content) = std::fs::read_to_string(path)
            && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&content)
        {
            for (idx, item) in items.iter().enumerate() {
                if let Ok(rule) = normalize_watch_rule(item, &format!("runtime-{}", idx + 1)) {
                    runtime_rules.push(rule);
                }
            }
        }
        Self {
            boot_id: bid,
            ws_url: cfg.ws_url.clone(),
            access_token: cfg.access_token.clone(),
            static_rules: cfg.watch_rules.clone(),
            state_file_path: cfg.state_file_path.clone(),
            state: Mutex::new(HaBridgeState {
                runtime_rules,
                ..Default::default()
            }),
            notify: Arc::new(Notify::new()),
            ws_connected: AtomicBool::new(false),
            ws_task_started: AtomicBool::new(false),
        }
    }

    pub fn is_ws_connected(&self) -> bool {
        self.ws_connected.load(Ordering::Relaxed)
    }

    pub fn ensure_ws_listener(self: &Arc<Self>) {
        if self.ws_task_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let bridge = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let res = bridge.run_ws_session().await;
                bridge.ws_connected.store(false, Ordering::Relaxed);
                if res.is_err() {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                } else {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        });
    }

    async fn run_ws_session(&self) -> Result<(), CoreError> {
        let (mut ws, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(&self.ws_url),
        )
        .await
        .map_err(|_| CoreError::unavailable("ha_ws_timeout", "HA WebSocket connect timed out"))?
        .map_err(|e| CoreError::unavailable("ha_ws_connect", e.to_string()))?;

        // Wait for auth_required
        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| CoreError::unavailable("ha_ws_io", e.to_string()))?;
            if let WsMessage::Text(txt) = msg
                && let Ok(v) = serde_json::from_str::<Value>(&txt)
                && v.get("type").and_then(Value::as_str) == Some("auth_required")
            {
                break;
            }
        }
        ws.send(WsMessage::Text(
            json!({ "type": "auth", "access_token": self.access_token })
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| CoreError::unavailable("ha_ws_io", e.to_string()))?;

        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| CoreError::unavailable("ha_ws_io", e.to_string()))?;
            if let WsMessage::Text(txt) = msg
                && let Ok(v) = serde_json::from_str::<Value>(&txt)
            {
                match v.get("type").and_then(Value::as_str) {
                    Some("auth_ok") => break,
                    Some("auth_invalid") => {
                        return Err(CoreError::unauthorized(
                            "ha_unauthorized",
                            "Home Assistant WebSocket rejected HA_ACCESS_TOKEN",
                        ));
                    }
                    _ => {}
                }
            }
        }

        self.ws_connected.store(true, Ordering::Relaxed);

        ws.send(WsMessage::Text(
            json!({ "id": 1, "type": "subscribe_events", "event_type": "state_changed" })
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| CoreError::unavailable("ha_ws_io", e.to_string()))?;
        ws.send(WsMessage::Text(
            json!({ "id": 2, "type": "subscribe_events", "event_type": "automation_triggered" })
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| CoreError::unavailable("ha_ws_io", e.to_string()))?;

        while let Some(frame) = ws.next().await {
            let frame = frame.map_err(|e| CoreError::unavailable("ha_ws_io", e.to_string()))?;
            match frame {
                WsMessage::Ping(payload) => {
                    let _ = ws.send(WsMessage::Pong(payload)).await;
                }
                WsMessage::Close(_) => break,
                WsMessage::Text(txt) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&txt)
                        && v.get("type").and_then(Value::as_str) == Some("event")
                        && let Some(ev) = v.get("event")
                    {
                        let ev_type = ev.get("event_type").and_then(Value::as_str).unwrap_or("");
                        let data = ev.get("data").unwrap_or(&Value::Null);
                        let now_ms = Utc::now().timestamp_millis();
                        match ev_type {
                            "state_changed" => self.handle_state_changed(data, now_ms),
                            "automation_triggered" => {
                                self.handle_automation_triggered(data, now_ms)
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn list_rules(&self) -> Vec<Value> {
        let guard = self.state.lock().expect("ha_bridge_state");
        let mut out = Vec::with_capacity(self.static_rules.len() + guard.runtime_rules.len());
        for r in &self.static_rules {
            out.push(json!({ "rule": r, "source": "config" }));
        }
        for r in &guard.runtime_rules {
            out.push(json!({ "rule": r, "source": "runtime" }));
        }
        out
    }

    pub fn add_runtime_rule(&self, raw_rule: &Value) -> Result<HaWatchRule, CoreError> {
        let fallback = format!("watch-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let normalized = normalize_watch_rule(raw_rule, &fallback)?;
        if self.static_rules.iter().any(|r| r.id == normalized.id) {
            return Err(CoreError::validation(
                "invalid_args",
                format!(
                    "Rule id '{}' conflicts with a static rule from HA_WATCH_RULES.",
                    normalized.id
                ),
            ));
        }
        let mut guard = self.state.lock().expect("ha_bridge_state");
        if let Some(pos) = guard
            .runtime_rules
            .iter()
            .position(|r| r.id == normalized.id)
        {
            guard.runtime_rules[pos] = normalized.clone();
        } else {
            guard.runtime_rules.push(normalized.clone());
        }
        self.save_runtime_rules_locked(&guard.runtime_rules);
        Ok(normalized)
    }

    pub fn remove_runtime_rule(&self, rule_id: &str) -> Result<bool, CoreError> {
        let trimmed = rule_id.trim();
        if self.static_rules.iter().any(|r| r.id == trimmed) {
            return Err(CoreError::validation(
                "invalid_args",
                format!(
                    "Rule '{trimmed}' is defined in HA_WATCH_RULES and cannot be removed at runtime."
                ),
            ));
        }
        let mut guard = self.state.lock().expect("ha_bridge_state");
        let before = guard.runtime_rules.len();
        guard.runtime_rules.retain(|r| r.id != trimmed);
        let removed = guard.runtime_rules.len() != before;
        if removed {
            self.save_runtime_rules_locked(&guard.runtime_rules);
        }
        Ok(removed)
    }

    fn save_runtime_rules_locked(&self, rules: &[HaWatchRule]) {
        if let Some(ref path) = self.state_file_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(json_str) = serde_json::to_string_pretty(rules) {
                let _ = std::fs::write(path, json_str);
            }
        }
    }

    fn check_cooldown_locked(
        state: &mut HaBridgeState,
        rule: &HaWatchRule,
        entity_id: &str,
        now_ms: i64,
    ) -> bool {
        let cooldown_ms = (rule.cooldown_seconds as i64) * 1000;
        if cooldown_ms <= 0 {
            return true;
        }
        let key = format!("{}::{}", rule.id, entity_id.to_ascii_lowercase());
        if let Some(&last) = state.cooldowns.get(&key)
            && now_ms - last < cooldown_ms
        {
            return false;
        }
        state.cooldowns.insert(key, now_ms);
        if state.cooldowns.len() > 2000 {
            let cutoff = now_ms - 3_600_000;
            state.cooldowns.retain(|_, ts| *ts >= cutoff);
        }
        true
    }

    pub fn handle_state_changed(&self, data: &Value, now_ms: i64) {
        let Some(entity_id) = data.get("entity_id").and_then(Value::as_str) else {
            return;
        };
        let Some(new_state) = data.get("new_state").filter(|v| v.is_object()) else {
            return;
        };
        let old_val = data
            .get("old_state")
            .and_then(|s| s.get("state"))
            .and_then(Value::as_str);
        let Some(new_val) = new_state.get("state").and_then(Value::as_str) else {
            return;
        };
        if old_val == Some(new_val) {
            return;
        }

        let mut guard = self.state.lock().expect("ha_bridge_state");
        let rules: Vec<HaWatchRule> = self
            .static_rules
            .iter()
            .chain(guard.runtime_rules.iter())
            .cloned()
            .collect();
        for rule in &rules {
            if rule.event_type != "state_changed" {
                continue;
            }
            if !matches_entity_or_domain(entity_id, rule) {
                continue;
            }
            if !includes_ci(rule.to_states.as_ref(), Some(new_val)) {
                continue;
            }
            if !includes_ci(rule.from_states.as_ref(), old_val) {
                continue;
            }
            if !Self::check_cooldown_locked(&mut guard, rule, entity_id, now_ms) {
                continue;
            }
            let friendly = new_state
                .get("attributes")
                .and_then(|a| a.get("friendly_name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(entity_id);
            let from_text = old_val.unwrap_or("unknown");
            let label_suffix = rule
                .label
                .as_deref()
                .map(|l| format!(" [{l}]"))
                .unwrap_or_default();
            let occurred_at = new_state
                .get("last_changed")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    DateTime::<Utc>::from_timestamp_millis(now_ms)
                        .unwrap_or_else(Utc::now)
                        .to_rfc3339()
                });
            guard.seq += 1;
            let seq = guard.seq;
            let raw_id = format!("ha:state:{}:{seq}:{entity_id}", self.boot_id);
            let id: String = raw_id.chars().take(150).collect();
            let ev = json!({
                "id": id,
                "kind": "ha.state_changed",
                "eventType": "ha.state_changed",
                "resourceId": entity_id,
                "occurredAt": occurred_at,
                "text": format!("[Home Assistant] {friendly} ({entity_id}) changed: {from_text} -> {new_val}{label_suffix}"),
                "payload": {
                    "entityId": entity_id,
                    "fromState": from_text,
                    "toState": new_val,
                    "friendlyName": friendly,
                    "ruleId": rule.id,
                }
            });
            guard.buffer.push_back((seq, ev));
            while guard.buffer.len() > MAX_EVENT_BUFFER_SIZE {
                guard.buffer.pop_front();
            }
            drop(guard);
            self.notify.notify_waiters();
            return;
        }
    }

    pub fn handle_automation_triggered(&self, data: &Value, now_ms: i64) {
        let entity_id = data
            .get("entity_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("automation.unknown");
        let name = data
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(entity_id);
        let source = data.get("source").and_then(Value::as_str).unwrap_or("");

        let mut guard = self.state.lock().expect("ha_bridge_state");
        let rules: Vec<HaWatchRule> = self
            .static_rules
            .iter()
            .chain(guard.runtime_rules.iter())
            .cloned()
            .collect();
        for rule in &rules {
            if rule.event_type != "automation_triggered" {
                continue;
            }
            if rule.entity_ids.as_ref().is_some_and(|v| !v.is_empty())
                && !matches_entity_or_domain(entity_id, rule)
            {
                continue;
            }
            if !Self::check_cooldown_locked(&mut guard, rule, entity_id, now_ms) {
                continue;
            }
            let label_suffix = rule
                .label
                .as_deref()
                .map(|l| format!(" [{l}]"))
                .unwrap_or_default();
            let source_suffix = if source.is_empty() {
                String::new()
            } else {
                format!(" via {source}")
            };
            let occurred_at = DateTime::<Utc>::from_timestamp_millis(now_ms)
                .unwrap_or_else(Utc::now)
                .to_rfc3339();
            guard.seq += 1;
            let seq = guard.seq;
            let raw_id = format!("ha:auto:{}:{seq}:{entity_id}", self.boot_id);
            let id: String = raw_id.chars().take(150).collect();
            let ev = json!({
                "id": id,
                "kind": "ha.automation_triggered",
                "eventType": "ha.automation_triggered",
                "resourceId": entity_id,
                "occurredAt": occurred_at,
                "text": format!("[Home Assistant] Automation triggered: {name} ({entity_id}){source_suffix}{label_suffix}"),
                "payload": {
                    "entityId": entity_id,
                    "name": name,
                    "source": source,
                    "ruleId": rule.id,
                }
            });
            guard.buffer.push_back((seq, ev));
            while guard.buffer.len() > MAX_EVENT_BUFFER_SIZE {
                guard.buffer.pop_front();
            }
            drop(guard);
            self.notify.notify_waiters();
            return;
        }
    }

    fn parse_cursor(raw: Option<&str>) -> Option<(String, u64)> {
        let s = raw?.trim();
        let (bid, seq_s) = s.rsplit_once(':')?;
        if bid.is_empty() {
            return None;
        }
        let seq = seq_s.parse::<u64>().ok()?;
        Some((bid.to_owned(), seq))
    }

    fn read_after(&self, after_seq: u64, limit: usize) -> (Vec<Value>, u64) {
        let guard = self.state.lock().expect("ha_bridge_state");
        let mut events = Vec::new();
        let mut last_seq = after_seq;
        for (seq, ev) in &guard.buffer {
            if *seq > after_seq {
                events.push(ev.clone());
                last_seq = *seq;
                if events.len() >= limit {
                    break;
                }
            }
        }
        (events, last_seq)
    }

    pub async fn poll(
        self: &Arc<Self>,
        cursor: Option<&str>,
        wait_seconds: u64,
        limit: usize,
    ) -> Value {
        if !self.list_rules().is_empty() || !self.is_ws_connected() {
            self.ensure_ws_listener();
        }
        let parsed = Self::parse_cursor(cursor);
        let Some((bid, after_seq)) = parsed else {
            let seq = self.state.lock().expect("ha_bridge_state").seq;
            let cur = format!("{}:{seq}", self.boot_id);
            return json!({ "events": [], "cursor": cur, "nextCursor": cur });
        };
        if bid != self.boot_id {
            let seq = self.state.lock().expect("ha_bridge_state").seq;
            let cur = format!("{}:{seq}", self.boot_id);
            return json!({ "events": [], "cursor": cur, "nextCursor": cur });
        }

        let capped_limit = limit.clamp(1, MAX_POLL_LIMIT);
        let wait_secs = wait_seconds.min(MAX_WAIT_SECONDS);
        if wait_secs > 0 {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let (immediate, last_seq) = self.read_after(after_seq, capped_limit);
            if !immediate.is_empty() {
                let cur = format!("{}:{last_seq}", self.boot_id);
                return json!({ "events": immediate, "cursor": cur, "nextCursor": cur });
            }

            let _ = tokio::time::timeout(Duration::from_secs(wait_secs), notified).await;
        } else {
            let (immediate, last_seq) = self.read_after(after_seq, capped_limit);
            if !immediate.is_empty() {
                let cur = format!("{}:{last_seq}", self.boot_id);
                return json!({ "events": immediate, "cursor": cur, "nextCursor": cur });
            }
        }

        let (after_wait, final_seq) = self.read_after(after_seq, capped_limit);
        let cur = format!("{}:{final_seq}", self.boot_id);
        json!({ "events": after_wait, "cursor": cur, "nextCursor": cur })
    }
}

fn ha_tool(
    name: &str,
    desc: &str,
    risk: ToolRisk,
    host_only: bool,
    input_schema: Value,
) -> PluginToolDef {
    PluginToolDef {
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        risk,
        input_schema,
        read_only_hint: Some(risk == ToolRisk::Read),
        host_only,
    }
}

/// Tool manifest definitions for the 24 Home Assistant bot tools and host-only `_host_events_poll`.
pub fn home_assistant_tool_defs() -> Vec<PluginToolDef> {
    vec![
        // Read & diagnostics (12)
        ha_tool(
            "ha_system_info",
            "Inspect Home Assistant server details including version, capabilities, WebSocket connection status, active access profile, and watch rule count.",
            ToolRisk::Read,
            false,
            json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        ),
        ha_tool(
            "ha_search_entities",
            "Search Home Assistant entities using indexed state and registry data. Filter by keyword, domain, area, or current state.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": { "type": "string", "description": "Optional keyword matching entity_id, friendly_name, device name, area name, or labels." },
                    "domain": { "type": "string", "description": "Optional Home Assistant domain filter (e.g. light, climate, binary_sensor, switch)." },
                    "area": { "type": "string", "description": "Optional area_id or area display name substring filter." },
                    "state": { "type": "string", "description": "Optional exact state value filter (e.g. on, off, unavailable, home)." },
                    "includeDisabled": { "type": "boolean", "description": "Include disabled registry entities (default false)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Maximum items to return (default 30, max 100)." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Pagination offset (default 0)." },
                    "forceRefresh": { "type": "boolean", "description": "Force refreshing cached states and registries from Home Assistant." }
                }
            }),
        ),
        ha_tool(
            "ha_list_topology",
            "Fetch Home Assistant floors, areas (including device and entity totals), and labels to map out the home structure.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "forceRefresh": { "type": "boolean", "description": "Force refreshing cached registries from Home Assistant." }
                }
            }),
        ),
        ha_tool(
            "ha_get_states",
            "Fetch exact current state and attributes for 1 to 50 specific entity IDs.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["entity_ids"],
                "properties": {
                    "entity_ids": { "type": "array", "minItems": 1, "maxItems": 50, "items": { "type": "string", "minLength": 3 }, "description": "Entity IDs to inspect (1-50)." },
                    "includeAttributes": { "type": "boolean", "description": "Include full attributes object (default true)." },
                    "fresh": { "type": "boolean", "description": "Fetch directly via REST (default false)." }
                }
            }),
        ),
        ha_tool(
            "ha_list_services",
            "Enumerate Home Assistant service domains, actions, and their input fields, optionally narrowed by domain or search keyword.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "domain": { "type": "string", "description": "Filter by exact domain (e.g. light, climate, media_player, notify)." },
                    "query": { "type": "string", "description": "Optional keyword matching domain, service name, or description." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Maximum service entries to return (default 40)." }
                }
            }),
        ),
        ha_tool(
            "ha_get_history",
            "Fetch state transitions for 1-10 entities across a requested time span, downsampling long series automatically.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["entity_ids"],
                "properties": {
                    "entity_ids": { "type": "array", "minItems": 1, "maxItems": 10, "items": { "type": "string", "minLength": 3 }, "description": "Entity IDs to query history for (1-10)." },
                    "hours": { "type": "number", "minimum": 0.1, "maximum": 168, "description": "Lookback window in hours (default 24, max 168)." },
                    "endTime": { "type": "string", "description": "Optional ISO-8601 end timestamp (defaults to now)." },
                    "includeAttributes": { "type": "boolean", "description": "Include attributes on history points (default false)." },
                    "maxPointsPerEntity": { "type": "integer", "minimum": 2, "maximum": 200, "description": "Maximum data points returned per entity (default 60)." }
                }
            }),
        ),
        ha_tool(
            "ha_get_logbook",
            "Fetch human-readable Home Assistant logbook entries for recent events and triggers.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "entity_id": { "type": "string", "description": "Optional entity_id to filter logbook entries." },
                    "hours": { "type": "number", "minimum": 0.1, "maximum": 168, "description": "Lookback window in hours (default 12, max 168)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum entries to return (default 50)." }
                }
            }),
        ),
        ha_tool(
            "ha_get_statistics",
            "Read aggregated recorder statistics from Home Assistant (such as energy, humidity, or temperature series) or enumerate available statistic IDs.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "action": { "type": "string", "enum": ["list_ids", "query"], "description": "'list_ids' lists available statistic IDs; 'query' fetches aggregated periods (default 'query')." },
                    "statistic_ids": { "type": "array", "items": { "type": "string" }, "description": "Statistic IDs to query when action='query'." },
                    "statistic_type": { "type": "string", "enum": ["mean", "sum", "state"], "description": "Optional filter for action='list_ids'." },
                    "hours": { "type": "number", "minimum": 1, "maximum": 8760, "description": "Lookback window in hours for action='query' (default 24)." },
                    "period": { "type": "string", "enum": ["5minute", "hour", "day", "week", "month"], "description": "Aggregation period (default 'hour')." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Limit returned statistic IDs for action='list_ids' (default 50)." }
                }
            }),
        ),
        ha_tool(
            "ha_get_traces",
            "Fetch execution trace summaries for scripts or automations, or drill into one run via item_id and run_id.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["domain"],
                "properties": {
                    "domain": { "type": "string", "enum": ["automation", "script"], "description": "Trace domain ('automation' or 'script')." },
                    "item_id": { "type": "string", "description": "Optional automation/script config ID." },
                    "run_id": { "type": "string", "description": "Optional run_id (requires item_id) to fetch full trace details." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Maximum trace summaries to return when listing (default 20)." }
                }
            }),
        ),
        ha_tool(
            "ha_get_error_log",
            "Inspect Home Assistant system error and warning logs via WebSocket system_log/list with automatic fallback to REST /api/error_log.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "level": { "type": "string", "enum": ["WARNING", "ERROR", "CRITICAL"], "description": "Optional log level filter." },
                    "query": { "type": "string", "description": "Optional substring filter on logger name or message." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Maximum log entries to return (default 30)." }
                }
            }),
        ),
        ha_tool(
            "ha_render_template",
            "Render a read-only Jinja2 template against Home Assistant state to verify conditions or build summaries.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["template"],
                "properties": {
                    "template": { "type": "string", "minLength": 1, "description": "Jinja2 template string to evaluate." }
                }
            }),
        ),
        ha_tool(
            "ha_get_camera_snapshot",
            "Grab a live still frame (up to 4MB) as an image content block from any camera.* entity in Home Assistant.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["entity_id"],
                "properties": {
                    "entity_id": { "type": "string", "pattern": "^camera\\.[a-z0-9_]+$", "description": "Camera entity ID starting with 'camera.'." }
                }
            }),
        ),
        // Control & Watch (3)
        ha_tool(
            "ha_control_device",
            "Control one or more Home Assistant devices/entities (e.g. turn_on, turn_off, set_temperature, open_cover) with high-risk domain safety guards and optional async state confirmation.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["entity_ids", "action"],
                "properties": {
                    "entity_ids": { "type": "array", "minItems": 1, "maxItems": 30, "items": { "type": "string", "minLength": 3 }, "description": "Target entity IDs (1-30)." },
                    "action": { "type": "string", "minLength": 1, "description": "Service action name (e.g. turn_on, turn_off, toggle, set_temperature)." },
                    "domain": { "type": "string", "description": "Optional service domain; inferred from entity_ids when omitted." },
                    "data": { "type": "object", "additionalProperties": true, "description": "Optional service parameters." },
                    "confirmWaitSeconds": { "type": "number", "minimum": 0, "maximum": 15, "description": "Optional seconds (0-15) to wait and confirm entity state updates." }
                }
            }),
        ),
        ha_tool(
            "ha_call_service",
            "Invoke an authorized Home Assistant service (domain.service) for entities, areas, or devices, optionally returning service data via returnResponse.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["domain", "service"],
                "properties": {
                    "domain": { "type": "string", "pattern": "^[a-z0-9_]+$", "description": "Service domain (e.g. notify, climate, light, script)." },
                    "service": { "type": "string", "pattern": "^[a-z0-9_]+$", "description": "Service name (e.g. mobile_app_phone, set_preset_mode)." },
                    "entity_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional target entity_ids." },
                    "area_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional target area_ids." },
                    "device_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional target device_ids." },
                    "data": { "type": "object", "additionalProperties": true, "description": "Optional additional service data payload." },
                    "returnResponse": { "type": "boolean", "description": "Request service response data (?return_response)." }
                }
            }),
        ),
        ha_tool(
            "ha_watch_manage",
            "Configure real-time Home Assistant watch rules so entity state updates or automation triggers wake BotSeat Routines.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "add", "remove"], "description": "Watch rule operation." },
                    "ruleId": { "type": "string", "description": "Rule ID to remove when action='remove'." },
                    "rule": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "id": { "type": "string" },
                            "entityIds": { "type": "array", "items": { "type": "string" } },
                            "domains": { "type": "array", "items": { "type": "string" } },
                            "toStates": { "type": "array", "items": { "type": "string" } },
                            "fromStates": { "type": "array", "items": { "type": "string" } },
                            "eventType": { "type": "string", "enum": ["state_changed", "automation_triggered"] },
                            "cooldownSeconds": { "type": "integer", "minimum": 0, "maximum": 3600 },
                            "label": { "type": "string" }
                        }
                    }
                }
            }),
        ),
        // Admin & Dashboards (9)
        ha_tool(
            "ha_list_automations_scripts_scenes",
            "Enumerate Home Assistant automations, scenes, and scripts along with config IDs, current states, and last-triggered times.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "kind": { "type": "string", "enum": ["all", "automation", "script", "scene"], "description": "Filter by type (default 'all')." },
                    "query": { "type": "string", "description": "Optional keyword matching entity_id, name, or config id." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum items to return (default 50)." }
                }
            }),
        ),
        ha_tool(
            "ha_get_config_item",
            "Fetch the raw JSON definition for a UI-configured Home Assistant automation, script, or scene given its config ID.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "id"],
                "properties": {
                    "kind": { "type": "string", "enum": ["automation", "script", "scene"], "description": "Configuration type." },
                    "id": { "type": "string", "minLength": 1, "description": "Config ID." }
                }
            }),
        ),
        ha_tool(
            "ha_save_automation",
            "Save or remove a Home Assistant automation (requires admin profile); records a pre-write previousConfig snapshot to support rollback.",
            ToolRisk::Destructive,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action", "id"],
                "properties": {
                    "action": { "type": "string", "enum": ["save", "delete"] },
                    "id": { "type": "string", "minLength": 1 },
                    "config": { "type": "object", "additionalProperties": true }
                }
            }),
        ),
        ha_tool(
            "ha_save_script",
            "Save or remove a Home Assistant script (requires admin profile); records a pre-write previousConfig snapshot to support rollback.",
            ToolRisk::Destructive,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action", "id"],
                "properties": {
                    "action": { "type": "string", "enum": ["save", "delete"] },
                    "id": { "type": "string", "minLength": 1 },
                    "config": { "type": "object", "additionalProperties": true }
                }
            }),
        ),
        ha_tool(
            "ha_save_scene",
            "Save or remove a Home Assistant scene (requires admin profile); records a pre-write previousConfig snapshot to support rollback.",
            ToolRisk::Destructive,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action", "id"],
                "properties": {
                    "action": { "type": "string", "enum": ["save", "delete"] },
                    "id": { "type": "string", "minLength": 1 },
                    "config": { "type": "object", "additionalProperties": true }
                }
            }),
        ),
        ha_tool(
            "ha_manage_helper",
            "Manage Home Assistant helper entities (input_*, timer, counter) via WebSocket—list, create, update, or delete (requires admin profile).",
            ToolRisk::Destructive,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["helperType", "action"],
                "properties": {
                    "helperType": { "type": "string", "enum": HELPER_TYPES },
                    "action": { "type": "string", "enum": ["list", "create", "update", "delete"] },
                    "id": { "type": "string" },
                    "data": { "type": "object", "additionalProperties": true }
                }
            }),
        ),
        ha_tool(
            "ha_manage_organization",
            "Manage Home Assistant organizational registries—create, edit, or remove floors, areas, and labels, or adjust entity/device assignments (requires admin profile).",
            ToolRisk::Destructive,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["target", "action"],
                "properties": {
                    "target": { "type": "string", "enum": ["area", "floor", "label", "entity", "device"] },
                    "action": { "type": "string", "enum": ["create", "update", "delete"] },
                    "id": { "type": "string" },
                    "data": { "type": "object", "additionalProperties": true }
                }
            }),
        ),
        ha_tool(
            "ha_get_dashboard",
            "Enumerate Lovelace dashboards or retrieve an outline or complete dashboard configuration over WebSocket.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "action": { "type": "string", "enum": ["list", "get"] },
                    "urlPath": { "type": "string" },
                    "mode": { "type": "string", "enum": ["outline", "full"] }
                }
            }),
        ),
        ha_tool(
            "ha_save_dashboard",
            "Update a Storage-mode Lovelace dashboard (requires admin profile). Captures the prior layout in previousConfig for rollback and rejects YAML-mode dashboards.",
            ToolRisk::Destructive,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["config"],
                "properties": {
                    "urlPath": { "type": "string" },
                    "config": { "type": "object", "additionalProperties": true }
                }
            }),
        ),
        // Host-only event poller (1)
        ha_tool(
            "_host_events_poll",
            "Host-only event bridge poller for Home Assistant watch rules, not exposed in model tool schemas.",
            ToolRisk::Read,
            true,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "cursor": { "type": ["string", "number", "null"] },
                    "waitSeconds": { "type": "number", "minimum": 0, "maximum": 25 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                }
            }),
        ),
    ]
}

fn downsample<T: Clone>(items: &[T], max_points: usize) -> Vec<T> {
    if items.len() <= max_points || max_points < 2 {
        return items.iter().take(max_points.max(1)).cloned().collect();
    }
    let mut out = Vec::with_capacity(max_points);
    let step = (items.len() - 1) as f64 / (max_points - 1) as f64;
    for i in 0..max_points {
        let idx = ((i as f64) * step).round() as usize;
        if let Some(item) = items.get(idx.min(items.len() - 1)) {
            out.push(item.clone());
        }
    }
    out
}

fn summarize_state(state: &Value, include_attributes: bool) -> Value {
    if include_attributes {
        json!({
            "entity_id": state.get("entity_id").cloned().unwrap_or(Value::Null),
            "state": state.get("state").cloned().unwrap_or(Value::Null),
            "attributes": state.get("attributes").cloned().unwrap_or_else(|| json!({})),
            "last_changed": state.get("last_changed").cloned().unwrap_or(Value::Null),
            "last_updated": state.get("last_updated").cloned().unwrap_or(Value::Null),
        })
    } else {
        let attrs = state.get("attributes").and_then(Value::as_object);
        json!({
            "entity_id": state.get("entity_id").cloned().unwrap_or(Value::Null),
            "state": state.get("state").cloned().unwrap_or(Value::Null),
            "friendly_name": attrs.and_then(|a| a.get("friendly_name")).cloned().unwrap_or(Value::Null),
            "unit_of_measurement": attrs.and_then(|a| a.get("unit_of_measurement")).cloned().unwrap_or(Value::Null),
            "device_class": attrs.and_then(|a| a.get("device_class")).cloned().unwrap_or(Value::Null),
            "last_changed": state.get("last_changed").cloned().unwrap_or(Value::Null),
        })
    }
}

fn build_dashboard_outline(config: &Value) -> Value {
    let views = config
        .get("views")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mapped: Vec<Value> = views
        .iter()
        .enumerate()
        .map(|(index, v)| {
            let cards = v.get("cards").and_then(Value::as_array).map_or(0, Vec::len);
            let sections = v.get("sections").and_then(Value::as_array);
            let section_count = sections.map_or(0, Vec::len);
            let section_card_count: usize = sections
                .map(|secs| {
                    secs.iter()
                        .map(|s| s.get("cards").and_then(Value::as_array).map_or(0, Vec::len))
                        .sum()
                })
                .unwrap_or(0);
            json!({
                "index": index,
                "title": v.get("title").cloned().unwrap_or(Value::Null),
                "path": v.get("path").cloned().unwrap_or(Value::Null),
                "type": v.get("type").cloned().unwrap_or_else(|| json!("masonry")),
                "cardCount": cards,
                "sectionCount": section_count,
                "sectionCardCount": section_card_count,
            })
        })
        .collect();
    json!({
        "title": config.get("title").cloned().unwrap_or(Value::Null),
        "viewCount": mapped.len(),
        "views": mapped,
    })
}

struct HaRegistries {
    entities: BTreeMap<String, Value>,
    devices: BTreeMap<String, Value>,
    areas: BTreeMap<String, Value>,
    floors: BTreeMap<String, Value>,
    labels: BTreeMap<String, Value>,
}

#[derive(Debug, Clone)]
pub struct HomeAssistantClient {
    config: HaConfig,
    client: reqwest::Client,
}

impl HomeAssistantClient {
    pub fn new(base_url: &str, access_token: impl Into<String>) -> Result<Self, CoreError> {
        let cfg = HaConfig::new(base_url, access_token, None, None, None, None)?;
        Self::from_config(cfg)
    }

    pub fn from_config(config: HaConfig) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("ha_client_init", e.to_string()))?;
        Ok(Self { config, client })
    }

    pub fn config(&self) -> &HaConfig {
        &self.config
    }

    fn redact(&self, text: &str) -> String {
        redact_text(text, &[&self.config.access_token])
    }

    async fn rest_request_raw(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        accept: &str,
    ) -> Result<reqwest::Response, CoreError> {
        let norm_path = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        let url = format!("{}{norm_path}", self.config.base_url);
        let mut req = self
            .client
            .request(method.clone(), &url)
            .bearer_auth(&self.config.access_token)
            .header("Accept", accept);
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| CoreError::unavailable("ha_api_error", self.redact(&e.to_string())))?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "ha_unauthorized",
                "Home Assistant rejected HA_ACCESS_TOKEN (HTTP 401).",
            ));
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            return Err(CoreError::forbidden(
                "ha_forbidden",
                "Home Assistant denied access (HTTP 403).",
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(CoreError::not_found(
                "ha_not_found",
                format!("Home Assistant endpoint not found: {norm_path}"),
            ));
        }
        if !status.is_success() {
            let txt = resp.text().await.unwrap_or_default();
            let detail = self.redact(txt.trim());
            return Err(CoreError::unavailable(
                "ha_api_error",
                format!(
                    "Home Assistant REST {method} {norm_path} failed (HTTP {}): {}",
                    status.as_u16(),
                    detail.chars().take(300).collect::<String>()
                ),
            ));
        }
        Ok(resp)
    }

    async fn rest_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, CoreError> {
        let resp = self
            .rest_request_raw(method, path, body, "application/json")
            .await?;
        let txt = resp
            .text()
            .await
            .map_err(|e| CoreError::unavailable("ha_api_error", self.redact(&e.to_string())))?;
        if txt.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&txt).map_err(|_| {
            CoreError::unavailable(
                "ha_api_error",
                format!(
                    "Home Assistant returned non-JSON response for {path}: {}",
                    self.redact(&txt).chars().take(160).collect::<String>()
                ),
            )
        })
    }

    async fn rest_text(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<String, CoreError> {
        let resp = self
            .rest_request_raw(method, path, body, "text/plain, */*")
            .await?;
        resp.text()
            .await
            .map_err(|e| CoreError::unavailable("ha_api_error", self.redact(&e.to_string())))
    }

    async fn ws_call_batch(
        &self,
        commands: &[Value],
    ) -> Result<Vec<Result<Value, CoreError>>, CoreError> {
        let (mut ws, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(&self.config.ws_url),
        )
        .await
        .map_err(|_| CoreError::unavailable("ha_ws_timeout", "HA WebSocket connect timed out"))?
        .map_err(|e| CoreError::unavailable("ha_ws_error", self.redact(&e.to_string())))?;

        // 1. Handshake
        let handshake_res = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(frame) = ws.next().await {
                let frame =
                    frame.map_err(|e| CoreError::unavailable("ha_ws_error", e.to_string()))?;
                if let WsMessage::Text(txt) = frame
                    && let Ok(v) = serde_json::from_str::<Value>(&txt)
                    && v.get("type").and_then(Value::as_str) == Some("auth_required")
                {
                    break;
                }
            }
            ws.send(WsMessage::Text(
                json!({ "type": "auth", "access_token": self.config.access_token })
                    .to_string()
                    .into(),
            ))
            .await
            .map_err(|e| CoreError::unavailable("ha_ws_error", e.to_string()))?;

            while let Some(frame) = ws.next().await {
                let frame =
                    frame.map_err(|e| CoreError::unavailable("ha_ws_error", e.to_string()))?;
                if let WsMessage::Text(txt) = frame
                    && let Ok(v) = serde_json::from_str::<Value>(&txt)
                {
                    match v.get("type").and_then(Value::as_str) {
                        Some("auth_ok") => return Ok(()),
                        Some("auth_invalid") => {
                            return Err(CoreError::unauthorized(
                                "ha_unauthorized",
                                "Home Assistant WebSocket rejected HA_ACCESS_TOKEN.",
                            ));
                        }
                        _ => {}
                    }
                }
            }
            Err(CoreError::unavailable(
                "ha_ws_error",
                "Home Assistant WebSocket closed during auth handshake.",
            ))
        })
        .await
        .map_err(|_| CoreError::unavailable("ha_ws_timeout", "HA WebSocket auth timed out"))?;
        handshake_res?;

        // 2. Send all commands
        let mut results: BTreeMap<u64, Result<Value, CoreError>> = BTreeMap::new();
        for (idx, cmd) in commands.iter().enumerate() {
            let id = (idx + 1) as u64;
            let mut payload = cmd.clone();
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("id".to_owned(), json!(id));
            }
            ws.send(WsMessage::Text(payload.to_string().into()))
                .await
                .map_err(|e| CoreError::unavailable("ha_ws_error", self.redact(&e.to_string())))?;
        }

        // 3. Collect all results
        let total = commands.len();
        let collect = tokio::time::timeout(Duration::from_secs(20), async {
            while results.len() < total {
                let Some(frame) = ws.next().await else {
                    break;
                };
                let frame =
                    frame.map_err(|e| CoreError::unavailable("ha_ws_error", e.to_string()))?;
                if let WsMessage::Text(txt) = frame
                    && let Ok(v) = serde_json::from_str::<Value>(&txt)
                    && v.get("type").and_then(Value::as_str) == Some("result")
                    && let Some(id) = v.get("id").and_then(Value::as_u64)
                {
                    if v.get("success").and_then(Value::as_bool) == Some(true) {
                        results.insert(id, Ok(v.get("result").cloned().unwrap_or(Value::Null)));
                    } else {
                        let err_obj = v.get("error");
                        let code = err_obj
                            .and_then(|e| e.get("code"))
                            .and_then(Value::as_str)
                            .unwrap_or("upstream_error")
                            .to_ascii_lowercase();
                        let msg = err_obj
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("Home Assistant WebSocket command failed");
                        let mapped = match code.as_str() {
                            "unauthorized" | "invalid_auth" => {
                                CoreError::unauthorized("ha_unauthorized", self.redact(msg))
                            }
                            "not_found" => CoreError::not_found("ha_not_found", self.redact(msg)),
                            "unknown_command" => {
                                CoreError::unavailable("ha_ws_unsupported", self.redact(msg))
                            }
                            "invalid_format" | "invalid_info" => {
                                CoreError::validation("invalid_args", self.redact(msg))
                            }
                            _ => CoreError::unavailable("ha_ws_error", self.redact(msg)),
                        };
                        results.insert(id, Err(mapped));
                    }
                }
            }
            Ok::<(), CoreError>(())
        })
        .await
        .map_err(|_| CoreError::unavailable("ha_ws_timeout", "HA WebSocket call timed out"))?;
        collect?;
        let _ = ws.close(None).await;

        let mut out = Vec::with_capacity(total);
        for idx in 0..total {
            let id = (idx + 1) as u64;
            out.push(results.remove(&id).unwrap_or_else(|| {
                Err(CoreError::unavailable(
                    "ha_ws_error",
                    "Missing WebSocket command response from Home Assistant.",
                ))
            }));
        }
        Ok(out)
    }

    async fn ws_call(&self, command: Value) -> Result<Value, CoreError> {
        let mut res = self.ws_call_batch(&[command]).await?;
        res.pop().unwrap_or_else(|| {
            Err(CoreError::unavailable(
                "ha_ws_error",
                "Empty WebSocket batch result",
            ))
        })
    }

    async fn fetch_registries_best_effort(&self) -> HaRegistries {
        let mut reg = HaRegistries {
            entities: BTreeMap::new(),
            devices: BTreeMap::new(),
            areas: BTreeMap::new(),
            floors: BTreeMap::new(),
            labels: BTreeMap::new(),
        };
        let cmds = [
            json!({ "type": "config/entity_registry/list" }),
            json!({ "type": "config/device_registry/list" }),
            json!({ "type": "config/area_registry/list" }),
            json!({ "type": "config/floor_registry/list" }),
            json!({ "type": "config/label_registry/list" }),
        ];
        let Ok(batch) = self.ws_call_batch(&cmds).await else {
            return reg;
        };
        if let Some(Ok(Value::Array(list))) = batch.first() {
            for item in list {
                if let Some(id) = item.get("entity_id").and_then(Value::as_str) {
                    reg.entities.insert(id.to_owned(), item.clone());
                }
            }
        }
        if let Some(Ok(Value::Array(list))) = batch.get(1) {
            for item in list {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    reg.devices.insert(id.to_owned(), item.clone());
                }
            }
        }
        if let Some(Ok(Value::Array(list))) = batch.get(2) {
            for item in list {
                if let Some(id) = item.get("area_id").and_then(Value::as_str) {
                    reg.areas.insert(id.to_owned(), item.clone());
                }
            }
        }
        if let Some(Ok(Value::Array(list))) = batch.get(3) {
            for item in list {
                if let Some(id) = item.get("floor_id").and_then(Value::as_str) {
                    reg.floors.insert(id.to_owned(), item.clone());
                }
            }
        }
        if let Some(Ok(Value::Array(list))) = batch.get(4) {
            for item in list {
                if let Some(id) = item.get("label_id").and_then(Value::as_str) {
                    reg.labels.insert(id.to_owned(), item.clone());
                }
            }
        }
        reg
    }

    /// Legacy helper returning raw `/api/states` JSON array.
    pub async fn list_states(&self) -> Result<Value, CoreError> {
        self.rest_json(reqwest::Method::GET, "/api/states", None)
            .await
    }

    /// Legacy helper invoking `/api/services/{domain}/{service}` with safety policy guard.
    pub async fn call_service(
        &self,
        domain: &str,
        service: &str,
        payload: Value,
    ) -> Result<Value, CoreError> {
        let mut entity_ids = Vec::new();
        if let Some(eid) = payload.get("entity_id") {
            if let Some(s) = eid.as_str() {
                entity_ids.push(s.to_owned());
            } else if let Some(arr) = eid.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        entity_ids.push(s.to_owned());
                    }
                }
            }
        }
        assert_service_call_allowed(domain, service, &entity_ids, &self.config)?;
        let dom = utf8_percent_encode(domain, URI_COMPONENT_SET);
        let svc = utf8_percent_encode(service, URI_COMPONENT_SET);
        self.rest_json(
            reqwest::Method::POST,
            &format!("/api/services/{dom}/{svc}"),
            Some(&payload),
        )
        .await
    }

    async fn get_single_state(&self, entity_id: &str) -> Result<Option<Value>, CoreError> {
        let norm = entity_id.trim().to_ascii_lowercase();
        let enc = utf8_percent_encode(&norm, URI_COMPONENT_SET);
        match self
            .rest_json(reqwest::Method::GET, &format!("/api/states/{enc}"), None)
            .await
        {
            Ok(v) if v.get("entity_id").and_then(Value::as_str).is_some() => Ok(Some(v)),
            Ok(_) => Ok(None),
            Err(e) if e.code() == "ha_not_found" => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn get_config_snapshot(&self, kind: &str, id: &str) -> Result<Option<Value>, CoreError> {
        let enc_id = utf8_percent_encode(id, URI_COMPONENT_SET);
        match self
            .rest_json(
                reqwest::Method::GET,
                &format!("/api/config/{kind}/config/{enc_id}"),
                None,
            )
            .await
        {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == "ha_not_found" => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn get_dashboard_snapshot(
        &self,
        url_path: Option<&str>,
    ) -> Result<Option<Value>, CoreError> {
        let mut payload = json!({ "type": "lovelace/config" });
        if let Some(up) = url_path {
            payload["url_path"] = json!(up);
        }
        match self.ws_call(payload).await {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == "ha_not_found" => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn mutate_config_item(
        &self,
        kind: &str,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, CoreError> {
        assert_tool_profile_allowed(tool_name, HaAccessProfile::Admin, &self.config)?;
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| CoreError::validation("invalid_args", "action is required"))?;
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CoreError::validation("invalid_args", "id must not be empty."))?;
        let prev = self.get_config_snapshot(kind, id).await?;
        let enc_id = utf8_percent_encode(id, URI_COMPONENT_SET);
        match action {
            "delete" => {
                self.rest_json(
                    reqwest::Method::DELETE,
                    &format!("/api/config/{kind}/config/{enc_id}"),
                    None,
                )
                .await?;
                Ok(json!({
                    "kind": kind,
                    "action": "delete",
                    "id": id,
                    "deleted": true,
                    "previousConfig": prev,
                }))
            }
            "save" => {
                let config = args
                    .get("config")
                    .filter(|v| v.is_object())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            "Field 'config' object is required when action='save'.",
                        )
                    })?;
                self.rest_json(
                    reqwest::Method::POST,
                    &format!("/api/config/{kind}/config/{enc_id}"),
                    Some(config),
                )
                .await?;
                let curr = self.get_config_snapshot(kind, id).await?;
                Ok(json!({
                    "kind": kind,
                    "action": "save",
                    "id": id,
                    "saved": true,
                    "previousConfig": prev,
                    "currentConfig": curr,
                }))
            }
            other => Err(CoreError::validation(
                "invalid_args",
                format!("Unsupported action '{other}'"),
            )),
        }
    }

    /// Execute any of the 24 Bot tools or `_host_events_poll`.
    pub async fn dispatch_tool(&self, tool_name: &str, args: &Value) -> Result<Value, CoreError> {
        let bridge = HaEventBridge::get_or_create(&self.config);
        match tool_name {
            // --- Read & diagnostics (12) ---
            "ha_system_info" => {
                let raw = self
                    .rest_json(reqwest::Method::GET, "/api/config", None)
                    .await?;
                let components: BTreeSet<String> = raw
                    .get("components")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let allowed_hr: Vec<String> = self
                    .config
                    .allowed_high_risk_domains
                    .iter()
                    .cloned()
                    .collect();
                Ok(json!({
                    "version": raw.get("version").and_then(Value::as_str).unwrap_or("unknown"),
                    "state": raw.get("state").and_then(Value::as_str).unwrap_or("UNKNOWN"),
                    "locationName": raw.get("location_name").and_then(Value::as_str).unwrap_or("Home"),
                    "timeZone": raw.get("time_zone").and_then(Value::as_str).unwrap_or("UTC"),
                    "componentCount": components.len(),
                    "capabilities": {
                        "recorder": components.contains("recorder"),
                        "lovelace": components.contains("lovelace"),
                        "automation": components.contains("automation"),
                        "script": components.contains("script"),
                        "scene": components.contains("scene"),
                        "camera": components.contains("camera"),
                        "hassio": components.contains("hassio"),
                    },
                    "connector": {
                        "accessProfile": self.config.access_profile.as_str(),
                        "allowedHighRiskDomains": allowed_hr,
                        "wsConnected": bridge.is_ws_connected(),
                        "activeWatchRules": bridge.list_rules().len(),
                    }
                }))
            }
            "ha_search_entities" => {
                let (states_val, regs) =
                    tokio::join!(self.list_states(), self.fetch_registries_best_effort());
                let states = states_val?.as_array().cloned().unwrap_or_default();
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let domain_filter = args
                    .get("domain")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let area_filter = args
                    .get("area")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let state_filter = args
                    .get("state")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let include_disabled = args
                    .get("includeDisabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(30)
                    .clamp(1, 100) as usize;
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;

                let mut matches = Vec::new();
                for st in states {
                    let Some(entity_id) = st.get("entity_id").and_then(Value::as_str) else {
                        continue;
                    };
                    let reg = regs.entities.get(entity_id);
                    if !include_disabled
                        && reg
                            .and_then(|r| r.get("disabled_by"))
                            .is_some_and(|v| !v.is_null())
                    {
                        continue;
                    }
                    let domain = entity_id.split('.').next().unwrap_or("");
                    if !domain_filter.is_empty() && domain != domain_filter {
                        continue;
                    }
                    let cur_state = st.get("state").and_then(Value::as_str).unwrap_or("");
                    if !state_filter.is_empty() && cur_state.to_ascii_lowercase() != state_filter {
                        continue;
                    }
                    let device = reg
                        .and_then(|r| r.get("device_id"))
                        .and_then(Value::as_str)
                        .and_then(|did| regs.devices.get(did));
                    let area_id = reg
                        .and_then(|r| r.get("area_id"))
                        .and_then(Value::as_str)
                        .or_else(|| {
                            device
                                .and_then(|d| d.get("area_id"))
                                .and_then(Value::as_str)
                        });
                    let area_name = area_id
                        .and_then(|aid| regs.areas.get(aid))
                        .and_then(|a| a.get("name"))
                        .and_then(Value::as_str);
                    if !area_filter.is_empty() {
                        let id_hit = area_id.is_some_and(|a| a.eq_ignore_ascii_case(&area_filter));
                        let name_hit = area_name
                            .is_some_and(|n| n.to_ascii_lowercase().contains(&area_filter));
                        if !id_hit && !name_hit {
                            continue;
                        }
                    }
                    let friendly = st
                        .get("attributes")
                        .and_then(|a| a.get("friendly_name"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| reg.and_then(|r| r.get("name")).and_then(Value::as_str))
                        .or_else(|| {
                            reg.and_then(|r| r.get("original_name"))
                                .and_then(Value::as_str)
                        })
                        .unwrap_or(entity_id);
                    let device_name = device
                        .and_then(|d| d.get("name_by_user").and_then(Value::as_str))
                        .or_else(|| device.and_then(|d| d.get("name").and_then(Value::as_str)));
                    let labels: Vec<String> = reg
                        .and_then(|r| r.get("labels"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    if !query.is_empty() {
                        let hay = format!(
                            "{entity_id} {friendly} {} {} {} {}",
                            area_id.unwrap_or(""),
                            area_name.unwrap_or(""),
                            device_name.unwrap_or(""),
                            labels.join(" ")
                        )
                        .to_ascii_lowercase();
                        if !hay.contains(&query) {
                            continue;
                        }
                    }
                    let attrs = st.get("attributes").and_then(Value::as_object);
                    matches.push(json!({
                        "entity_id": entity_id,
                        "name": friendly,
                        "domain": domain,
                        "state": cur_state,
                        "unit": attrs.and_then(|a| a.get("unit_of_measurement")).cloned().unwrap_or(Value::Null),
                        "device_class": attrs.and_then(|a| a.get("device_class")).cloned().unwrap_or(Value::Null),
                        "area_id": area_id,
                        "area_name": area_name,
                        "device_name": device_name,
                        "labels": labels,
                        "last_changed": st.get("last_changed").cloned().unwrap_or(Value::Null),
                    }));
                }
                matches.sort_by(|a, b| {
                    a.get("entity_id")
                        .and_then(Value::as_str)
                        .cmp(&b.get("entity_id").and_then(Value::as_str))
                });
                let total = matches.len();
                let items: Vec<Value> = matches.into_iter().skip(offset).take(limit).collect();
                Ok(json!({
                    "total": total,
                    "offset": offset,
                    "limit": limit,
                    "items": items,
                }))
            }
            "ha_list_topology" => {
                let (states_val, regs) =
                    tokio::join!(self.list_states(), self.fetch_registries_best_effort());
                let states = states_val?.as_array().cloned().unwrap_or_default();
                let mut area_entity_counts: BTreeMap<String, usize> = BTreeMap::new();
                let mut area_device_counts: BTreeMap<String, usize> = BTreeMap::new();
                for dev in regs.devices.values() {
                    if let Some(aid) = dev.get("area_id").and_then(Value::as_str) {
                        *area_device_counts.entry(aid.to_owned()).or_insert(0) += 1;
                    }
                }
                for st in &states {
                    if let Some(eid) = st.get("entity_id").and_then(Value::as_str) {
                        let reg = regs.entities.get(eid);
                        let dev = reg
                            .and_then(|r| r.get("device_id"))
                            .and_then(Value::as_str)
                            .and_then(|did| regs.devices.get(did));
                        if let Some(aid) = reg
                            .and_then(|r| r.get("area_id"))
                            .and_then(Value::as_str)
                            .or_else(|| dev.and_then(|d| d.get("area_id")).and_then(Value::as_str))
                        {
                            *area_entity_counts.entry(aid.to_owned()).or_insert(0) += 1;
                        }
                    }
                }
                let floors: Vec<Value> = regs
                    .floors
                    .values()
                    .map(|f| {
                        json!({
                            "floor_id": f.get("floor_id").cloned().unwrap_or(Value::Null),
                            "name": f.get("name").cloned().unwrap_or(Value::Null),
                            "level": f.get("level").cloned().unwrap_or(Value::Null),
                            "aliases": f.get("aliases").cloned().unwrap_or_else(|| json!([])),
                        })
                    })
                    .collect();
                let areas: Vec<Value> = regs
                    .areas
                    .values()
                    .map(|a| {
                        let aid = a.get("area_id").and_then(Value::as_str).unwrap_or("");
                        json!({
                            "area_id": aid,
                            "name": a.get("name").cloned().unwrap_or(Value::Null),
                            "floor_id": a.get("floor_id").cloned().unwrap_or(Value::Null),
                            "aliases": a.get("aliases").cloned().unwrap_or_else(|| json!([])),
                            "labels": a.get("labels").cloned().unwrap_or_else(|| json!([])),
                            "entityCount": area_entity_counts.get(aid).copied().unwrap_or(0),
                            "deviceCount": area_device_counts.get(aid).copied().unwrap_or(0),
                        })
                    })
                    .collect();
                let labels: Vec<Value> = regs
                    .labels
                    .values()
                    .map(|l| {
                        json!({
                            "label_id": l.get("label_id").cloned().unwrap_or(Value::Null),
                            "name": l.get("name").cloned().unwrap_or(Value::Null),
                            "color": l.get("color").cloned().unwrap_or(Value::Null),
                            "description": l.get("description").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect();
                Ok(json!({
                    "summary": {
                        "totalStates": states.len(),
                        "totalEntities": regs.entities.len(),
                        "totalDevices": regs.devices.len(),
                        "totalAreas": regs.areas.len(),
                        "totalFloors": regs.floors.len(),
                        "totalLabels": regs.labels.len(),
                    },
                    "floors": floors,
                    "areas": areas,
                    "labels": labels,
                }))
            }
            "ha_get_states" => {
                let ids: Vec<String> = args
                    .get("entity_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                if ids.is_empty() || ids.len() > 50 {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "entity_ids must contain 1 to 50 entity IDs.",
                    ));
                }
                let include_attrs = args
                    .get("includeAttributes")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let mut states = Vec::new();
                let mut missing = Vec::new();
                for id in ids {
                    match self.get_single_state(&id).await? {
                        Some(st) => states.push(summarize_state(&st, include_attrs)),
                        None => missing.push(id),
                    }
                }
                Ok(json!({ "states": states, "missing": missing }))
            }
            "ha_list_services" => {
                let list = self
                    .rest_json(reqwest::Method::GET, "/api/services", None)
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let domain_filter = args
                    .get("domain")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(40)
                    .clamp(1, 100) as usize;
                let mut items = Vec::new();
                for entry in list {
                    let Some(domain) = entry.get("domain").and_then(Value::as_str) else {
                        continue;
                    };
                    if !domain_filter.is_empty() && !domain.eq_ignore_ascii_case(&domain_filter) {
                        continue;
                    }
                    if let Some(services) = entry.get("services").and_then(Value::as_object) {
                        for (svc_name, def) in services {
                            let name = def.get("name").and_then(Value::as_str).unwrap_or(svc_name);
                            let desc = def.get("description").and_then(Value::as_str).unwrap_or("");
                            if !query.is_empty() {
                                let hay = format!("{domain}.{svc_name} {name} {desc}")
                                    .to_ascii_lowercase();
                                if !hay.contains(&query) {
                                    continue;
                                }
                            }
                            let fields: Vec<String> = def
                                .get("fields")
                                .and_then(Value::as_object)
                                .map(|f| f.keys().cloned().collect())
                                .unwrap_or_default();
                            items.push(json!({
                                "domain": domain,
                                "service": svc_name,
                                "name": name,
                                "description": desc,
                                "fields": fields,
                            }));
                        }
                    }
                }
                let total = items.len();
                items.truncate(limit);
                Ok(json!({ "total": total, "items": items }))
            }
            "ha_get_history" => {
                let entity_ids: Vec<String> = args
                    .get("entity_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                if entity_ids.is_empty() || entity_ids.len() > 10 {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "entity_ids must contain 1 to 10 entity IDs.",
                    ));
                }
                let hours = args
                    .get("hours")
                    .and_then(Value::as_f64)
                    .unwrap_or(24.0)
                    .clamp(0.1, 168.0);
                let end_dt = match args
                    .get("endTime")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(raw) => DateTime::parse_from_rfc3339(raw)
                        .map(|d| d.with_timezone(&Utc))
                        .map_err(|_| {
                            CoreError::validation(
                                "invalid_args",
                                "endTime must be a valid ISO-8601 timestamp.",
                            )
                        })?,
                    None => Utc::now(),
                };
                let start_dt =
                    end_dt - chrono::Duration::milliseconds((hours * 3_600_000.0) as i64);
                let start_iso = start_dt.to_rfc3339();
                let end_iso = end_dt.to_rfc3339();
                let include_attrs = args
                    .get("includeAttributes")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let max_points = args
                    .get("maxPointsPerEntity")
                    .and_then(Value::as_u64)
                    .unwrap_or(60)
                    .clamp(2, 200) as usize;
                let mut qs = format!(
                    "filter_entity_id={}&end_time={}",
                    utf8_percent_encode(&entity_ids.join(","), URI_COMPONENT_SET),
                    utf8_percent_encode(&end_iso, URI_COMPONENT_SET)
                );
                if !include_attrs {
                    qs.push_str("&minimal_response=1&no_attributes=1");
                }
                let raw = self
                    .rest_json(
                        reqwest::Method::GET,
                        &format!(
                            "/api/history/period/{}?{qs}",
                            utf8_percent_encode(&start_iso, URI_COMPONENT_SET)
                        ),
                        None,
                    )
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let series: Vec<Value> = raw
                    .into_iter()
                    .filter_map(|item| item.as_array().cloned())
                    .map(|points| {
                        let eid = points
                            .first()
                            .and_then(|p| p.get("entity_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let compact: Vec<Value> = points
                            .into_iter()
                            .map(|p| {
                                if include_attrs {
                                    json!({
                                        "state": p.get("state").cloned().unwrap_or(Value::Null),
                                        "last_changed": p.get("last_changed").cloned().unwrap_or(Value::Null),
                                        "attributes": p.get("attributes").cloned().unwrap_or(Value::Null),
                                    })
                                } else {
                                    json!({
                                        "state": p.get("state").cloned().unwrap_or(Value::Null),
                                        "last_changed": p.get("last_changed").cloned().unwrap_or(Value::Null),
                                    })
                                }
                            })
                            .collect();
                        let total_points = compact.len();
                        json!({
                            "entity_id": eid,
                            "totalPoints": total_points,
                            "points": downsample(&compact, max_points),
                        })
                    })
                    .collect();
                Ok(json!({ "startTime": start_iso, "endTime": end_iso, "series": series }))
            }
            "ha_get_logbook" => {
                let hours = args
                    .get("hours")
                    .and_then(Value::as_f64)
                    .unwrap_or(12.0)
                    .clamp(0.1, 168.0);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(50)
                    .clamp(1, 200) as usize;
                let start_iso = (Utc::now()
                    - chrono::Duration::milliseconds((hours * 3_600_000.0) as i64))
                .to_rfc3339();
                let mut path = format!(
                    "/api/logbook/{}",
                    utf8_percent_encode(&start_iso, URI_COMPONENT_SET)
                );
                if let Some(eid) = args
                    .get("entity_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    path.push_str(&format!(
                        "?entity={}",
                        utf8_percent_encode(&eid.to_ascii_lowercase(), URI_COMPONENT_SET)
                    ));
                }
                let list = self
                    .rest_json(reqwest::Method::GET, &path, None)
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let total = list.len();
                let skip = total.saturating_sub(limit);
                let entries: Vec<Value> = list.into_iter().skip(skip).collect();
                Ok(json!({ "startTime": start_iso, "total": total, "entries": entries }))
            }
            "ha_get_statistics" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("query");
                if action == "list_ids" {
                    let mut msg = json!({ "type": "recorder/list_statistic_ids" });
                    if let Some(st) = args.get("statistic_type").and_then(Value::as_str) {
                        msg["statistic_type"] = json!(st);
                    }
                    let list = self
                        .ws_call(msg)
                        .await?
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(50)
                        .clamp(1, 200) as usize;
                    let total = list.len();
                    let items: Vec<Value> = list.into_iter().take(limit).collect();
                    return Ok(json!({ "total": total, "items": items }));
                }
                let stat_ids: Vec<String> = args
                    .get("statistic_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                if stat_ids.is_empty() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "statistic_ids is required when action='query'.",
                    ));
                }
                let hours = args
                    .get("hours")
                    .and_then(Value::as_f64)
                    .unwrap_or(24.0)
                    .clamp(1.0, 8760.0);
                let period = args.get("period").and_then(Value::as_str).unwrap_or("hour");
                let end_dt = Utc::now();
                let start_dt =
                    end_dt - chrono::Duration::milliseconds((hours * 3_600_000.0) as i64);
                let start_iso = start_dt.to_rfc3339();
                let end_iso = end_dt.to_rfc3339();
                let data = self
                    .ws_call(json!({
                        "type": "recorder/statistics_during_period",
                        "start_time": start_iso,
                        "end_time": end_iso,
                        "statistic_ids": stat_ids,
                        "period": period,
                    }))
                    .await?;
                Ok(json!({
                    "startTime": start_iso,
                    "endTime": end_iso,
                    "period": period,
                    "statistics": data,
                }))
            }
            "ha_get_traces" => {
                let domain = args
                    .get("domain")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "automation" | "script"))
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            "domain must be 'automation' or 'script'",
                        )
                    })?;
                let item_id = args
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let run_id = args
                    .get("run_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(rid) = run_id {
                    let Some(iid) = item_id else {
                        return Err(CoreError::validation(
                            "invalid_args",
                            "item_id is required when requesting a specific run_id.",
                        ));
                    };
                    let trace = self
                        .ws_call(json!({
                            "type": "trace/get",
                            "domain": domain,
                            "item_id": iid,
                            "run_id": rid,
                        }))
                        .await?;
                    return Ok(json!({
                        "domain": domain,
                        "item_id": iid,
                        "run_id": rid,
                        "trace": trace,
                    }));
                }
                let mut msg = json!({ "type": "trace/list", "domain": domain });
                if let Some(iid) = item_id {
                    msg["item_id"] = json!(iid);
                }
                let list = self
                    .ws_call(msg)
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 50) as usize;
                let total = list.len();
                let traces: Vec<Value> = list.into_iter().take(limit).collect();
                Ok(json!({
                    "domain": domain,
                    "item_id": item_id,
                    "total": total,
                    "traces": traces,
                }))
            }
            "ha_get_error_log" => {
                let level = args
                    .get("level")
                    .and_then(Value::as_str)
                    .map(str::to_ascii_uppercase)
                    .unwrap_or_default();
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(30)
                    .clamp(1, 100) as usize;
                match self.ws_call(json!({ "type": "system_log/list" })).await {
                    Ok(val) => {
                        let mut list = val.as_array().cloned().unwrap_or_default();
                        if !level.is_empty() {
                            list.retain(|e| {
                                e.get("level")
                                    .and_then(Value::as_str)
                                    .is_some_and(|l| l.eq_ignore_ascii_case(&level))
                            });
                        }
                        if !query.is_empty() {
                            list.retain(|e| {
                                format!(
                                    "{} {} {}",
                                    e.get("name").and_then(Value::as_str).unwrap_or(""),
                                    e.get("message").map(Value::to_string).unwrap_or_default(),
                                    e.get("exception").and_then(Value::as_str).unwrap_or("")
                                )
                                .to_ascii_lowercase()
                                .contains(&query)
                            });
                        }
                        let total = list.len();
                        let entries: Vec<Value> = list
                            .into_iter()
                            .take(limit)
                            .map(|e| {
                                let msg = if let Some(arr) =
                                    e.get("message").and_then(Value::as_array)
                                {
                                    json!(
                                        arr.iter()
                                            .filter_map(Value::as_str)
                                            .collect::<Vec<_>>()
                                            .join("\n")
                                    )
                                } else {
                                    e.get("message").cloned().unwrap_or(Value::Null)
                                };
                                let exc = e.get("exception").and_then(Value::as_str).map(|s| {
                                    s.chars().take(1000).collect::<String>()
                                });
                                json!({
                                    "level": e.get("level").cloned().unwrap_or(Value::Null),
                                    "name": e.get("name").cloned().unwrap_or(Value::Null),
                                    "message": msg,
                                    "count": e.get("count").cloned().unwrap_or(Value::Null),
                                    "timestamp": e.get("timestamp").cloned().unwrap_or(Value::Null),
                                    "first_occurred": e.get("first_occurred").cloned().unwrap_or(Value::Null),
                                    "source": e.get("source").cloned().unwrap_or(Value::Null),
                                    "exception": exc,
                                })
                            })
                            .collect();
                        Ok(json!({
                            "source": "ws:system_log/list",
                            "total": total,
                            "entries": entries,
                        }))
                    }
                    Err(e)
                        if matches!(
                            e.code(),
                            "ha_ws_unsupported" | "ha_ws_error" | "ha_ws_timeout"
                        ) =>
                    {
                        let text = self
                            .rest_text(reqwest::Method::GET, "/api/error_log", None)
                            .await?;
                        let mut lines: Vec<String> = text
                            .lines()
                            .filter(|l| !l.is_empty())
                            .map(str::to_owned)
                            .collect();
                        if !level.is_empty() {
                            lines.retain(|l| l.to_ascii_uppercase().contains(&level));
                        }
                        if !query.is_empty() {
                            lines.retain(|l| l.to_ascii_lowercase().contains(&query));
                        }
                        let total = lines.len();
                        let skip = total.saturating_sub(limit);
                        let tail: Vec<String> = lines.into_iter().skip(skip).collect();
                        Ok(json!({
                            "source": "rest:/api/error_log",
                            "total": total,
                            "lines": tail,
                        }))
                    }
                    Err(other) => Err(other),
                }
            }
            "ha_render_template" => {
                let template = args
                    .get("template")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "template is required"))?;
                let rendered = self
                    .rest_text(
                        reqwest::Method::POST,
                        "/api/template",
                        Some(&json!({ "template": template })),
                    )
                    .await?;
                Ok(json!({ "rendered": rendered }))
            }
            "ha_get_camera_snapshot" => {
                let entity_id = args
                    .get("entity_id")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| s.starts_with("camera.") && s.len() > 7)
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "entity_id must start with 'camera.'")
                    })?;
                let enc = utf8_percent_encode(&entity_id, URI_COMPONENT_SET);
                let resp = self
                    .rest_request_raw(
                        reqwest::Method::GET,
                        &format!("/api/camera_proxy/{enc}"),
                        None,
                        "image/*, */*",
                    )
                    .await?;
                let content_type = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.split(';').next())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("image/jpeg")
                    .to_owned();
                if let Some(len) = resp.content_length()
                    && len as usize > MAX_CAMERA_SNAPSHOT_BYTES
                {
                    return Err(CoreError::validation(
                        "invalid_args",
                        format!(
                            "Binary payload ({len} bytes) exceeds maximum allowed size of 4MB."
                        ),
                    ));
                }
                let bytes = resp.bytes().await.map_err(|e| {
                    CoreError::unavailable("ha_api_error", self.redact(&e.to_string()))
                })?;
                if bytes.len() > MAX_CAMERA_SNAPSHOT_BYTES {
                    return Err(CoreError::validation(
                        "invalid_args",
                        format!(
                            "Binary payload ({} bytes) exceeds maximum allowed size of 4MB.",
                            bytes.len()
                        ),
                    ));
                }
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                Ok(json!({
                    "entity_id": entity_id,
                    "mimeType": content_type,
                    "bytes": bytes.len(),
                    "dataBase64": b64,
                }))
            }

            // --- Control & Watch (3) ---
            "ha_control_device" => {
                assert_tool_profile_allowed(
                    "ha_control_device",
                    HaAccessProfile::DeviceControl,
                    &self.config,
                )?;
                let entity_ids: Vec<String> = args
                    .get("entity_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                if entity_ids.is_empty() || entity_ids.len() > 30 {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "entity_ids must contain 1 to 30 entity IDs.",
                    ));
                }
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "action is required"))?;
                let domain = match args
                    .get("domain")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                {
                    Some(d) => d,
                    None => {
                        let doms: BTreeSet<&str> = entity_ids
                            .iter()
                            .filter_map(|e| e.split('.').next())
                            .filter(|s| !s.is_empty())
                            .collect();
                        if doms.len() == 1 {
                            (*doms.iter().next().unwrap()).to_owned()
                        } else if GENERIC_HA_ACTIONS.contains(&action.as_str()) {
                            "homeassistant".to_owned()
                        } else {
                            return Err(CoreError::validation(
                                "invalid_args",
                                format!(
                                    "Cannot infer a single domain for mixed entity_ids with action '{action}'. Specify 'domain' explicitly."
                                ),
                            ));
                        }
                    }
                };
                assert_service_call_allowed(&domain, &action, &entity_ids, &self.config)?;

                let mut before_states = Map::new();
                for id in &entity_ids {
                    let st = self
                        .get_single_state(id)
                        .await?
                        .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_owned));
                    before_states.insert(id.clone(), st.map_or(Value::Null, Value::String));
                }

                let mut payload = args
                    .get("data")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                payload.insert(
                    "entity_id".to_owned(),
                    if entity_ids.len() == 1 {
                        json!(entity_ids[0])
                    } else {
                        json!(entity_ids)
                    },
                );
                let dom_enc = utf8_percent_encode(&domain, URI_COMPONENT_SET);
                let act_enc = utf8_percent_encode(&action, URI_COMPONENT_SET);
                let changed = self
                    .rest_json(
                        reqwest::Method::POST,
                        &format!("/api/services/{dom_enc}/{act_enc}"),
                        Some(&Value::Object(payload)),
                    )
                    .await?;

                let wait_secs = args
                    .get("confirmWaitSeconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, 15.0);
                let mut after_states = Map::new();
                let mut confirmed = false;

                if wait_secs > 0.0 {
                    let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(wait_secs);
                    loop {
                        after_states.clear();
                        for id in &entity_ids {
                            let st = self.get_single_state(id).await?.and_then(|v| {
                                v.get("state").and_then(Value::as_str).map(str::to_owned)
                            });
                            after_states.insert(id.clone(), st.map_or(Value::Null, Value::String));
                        }
                        if entity_ids
                            .iter()
                            .all(|id| after_states.get(id) != before_states.get(id))
                        {
                            confirmed = true;
                            break;
                        }
                        if tokio::time::Instant::now() >= deadline {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                } else {
                    for id in &entity_ids {
                        let st = self.get_single_state(id).await?.and_then(|v| {
                            v.get("state").and_then(Value::as_str).map(str::to_owned)
                        });
                        after_states.insert(id.clone(), st.map_or(Value::Null, Value::String));
                    }
                    confirmed = changed.as_array().is_some_and(|a| !a.is_empty());
                }

                Ok(json!({
                    "domain": domain,
                    "service": action,
                    "entity_ids": entity_ids,
                    "beforeStates": before_states,
                    "afterStates": after_states,
                    "confirmed": confirmed,
                }))
            }
            "ha_call_service" => {
                assert_tool_profile_allowed(
                    "ha_call_service",
                    HaAccessProfile::DeviceControl,
                    &self.config,
                )?;
                let domain = args
                    .get("domain")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "domain is required"))?;
                let service = args
                    .get("service")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "service is required"))?;
                let str_vec = |k: &str, lower: bool| -> Vec<String> {
                    args.get(k)
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| {
                                    if lower {
                                        s.to_ascii_lowercase()
                                    } else {
                                        s.to_owned()
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let entity_ids = str_vec("entity_ids", true);
                let area_ids = str_vec("area_ids", false);
                let device_ids = str_vec("device_ids", false);
                assert_service_call_allowed(&domain, &service, &entity_ids, &self.config)?;

                let mut body = args
                    .get("data")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if !entity_ids.is_empty() {
                    body.insert(
                        "entity_id".to_owned(),
                        if entity_ids.len() == 1 {
                            json!(entity_ids[0])
                        } else {
                            json!(entity_ids)
                        },
                    );
                }
                if !area_ids.is_empty() {
                    body.insert(
                        "area_id".to_owned(),
                        if area_ids.len() == 1 {
                            json!(area_ids[0])
                        } else {
                            json!(area_ids)
                        },
                    );
                }
                if !device_ids.is_empty() {
                    body.insert(
                        "device_id".to_owned(),
                        if device_ids.len() == 1 {
                            json!(device_ids[0])
                        } else {
                            json!(device_ids)
                        },
                    );
                }
                let return_response = args
                    .get("returnResponse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let suffix = if return_response {
                    "?return_response"
                } else {
                    ""
                };
                let dom_enc = utf8_percent_encode(&domain, URI_COMPONENT_SET);
                let svc_enc = utf8_percent_encode(&service, URI_COMPONENT_SET);
                let result = self
                    .rest_json(
                        reqwest::Method::POST,
                        &format!("/api/services/{dom_enc}/{svc_enc}{suffix}"),
                        Some(&Value::Object(body)),
                    )
                    .await?;
                Ok(json!({
                    "domain": domain,
                    "service": service,
                    "returnResponse": return_response,
                    "result": result,
                }))
            }
            "ha_watch_manage" => {
                assert_tool_profile_allowed(
                    "ha_watch_manage",
                    HaAccessProfile::DeviceControl,
                    &self.config,
                )?;
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "action is required"))?;
                match action {
                    "list" => Ok(json!({
                        "wsConnected": bridge.is_ws_connected(),
                        "rules": bridge.list_rules(),
                    })),
                    "add" => {
                        let raw_rule =
                            args.get("rule").filter(|v| v.is_object()).ok_or_else(|| {
                                CoreError::validation(
                                    "invalid_args",
                                    "Field 'rule' is required when action='add'.",
                                )
                            })?;
                        let added = bridge.add_runtime_rule(raw_rule)?;
                        bridge.ensure_ws_listener();
                        Ok(json!({
                            "added": added,
                            "totalRules": bridge.list_rules().len(),
                        }))
                    }
                    "remove" => {
                        let rule_id = args
                            .get("ruleId")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                CoreError::validation(
                                    "invalid_args",
                                    "Field 'ruleId' is required when action='remove'.",
                                )
                            })?;
                        let removed = bridge.remove_runtime_rule(rule_id)?;
                        Ok(json!({
                            "ruleId": rule_id,
                            "removed": removed,
                            "totalRules": bridge.list_rules().len(),
                        }))
                    }
                    other => Err(CoreError::validation(
                        "invalid_args",
                        format!("Unknown ha_watch_manage action '{other}'"),
                    )),
                }
            }

            // --- Admin & Dashboards (9) ---
            "ha_list_automations_scripts_scenes" => {
                let states = self
                    .list_states()
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let kind = args.get("kind").and_then(Value::as_str).unwrap_or("all");
                let allowed: BTreeSet<&str> = if kind == "all" {
                    ["automation", "script", "scene"].into_iter().collect()
                } else {
                    [kind].into_iter().collect()
                };
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(50)
                    .clamp(1, 200) as usize;
                let mut items = Vec::new();
                for st in states {
                    let Some(eid) = st.get("entity_id").and_then(Value::as_str) else {
                        continue;
                    };
                    let domain = eid.split('.').next().unwrap_or("");
                    if !allowed.contains(domain) {
                        continue;
                    }
                    let attrs = st.get("attributes").and_then(Value::as_object);
                    let name = attrs
                        .and_then(|a| a.get("friendly_name"))
                        .and_then(Value::as_str)
                        .unwrap_or(eid);
                    let config_id = attrs
                        .and_then(|a| a.get("id"))
                        .and_then(|v| {
                            v.as_str()
                                .map(str::to_owned)
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                        })
                        .unwrap_or_else(|| eid.split('.').nth(1).unwrap_or("").to_owned());
                    if !query.is_empty()
                        && !format!("{eid} {name} {config_id}")
                            .to_ascii_lowercase()
                            .contains(&query)
                    {
                        continue;
                    }
                    items.push(json!({
                        "kind": domain,
                        "entity_id": eid,
                        "id": config_id,
                        "name": name,
                        "state": st.get("state").cloned().unwrap_or(Value::Null),
                        "last_triggered": attrs.and_then(|a| a.get("last_triggered")).cloned().unwrap_or(Value::Null),
                        "mode": attrs.and_then(|a| a.get("mode")).cloned().unwrap_or(Value::Null),
                    }));
                }
                items.sort_by(|a, b| {
                    a.get("entity_id")
                        .and_then(Value::as_str)
                        .cmp(&b.get("entity_id").and_then(Value::as_str))
                });
                let total = items.len();
                items.truncate(limit);
                Ok(json!({ "total": total, "items": items }))
            }
            "ha_get_config_item" => {
                let kind = args
                    .get("kind")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "automation" | "script" | "scene"))
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            "kind must be automation, script, or scene",
                        )
                    })?;
                let id = args
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "id is required"))?;
                let enc_id = utf8_percent_encode(id, URI_COMPONENT_SET);
                let config = self
                    .rest_json(
                        reqwest::Method::GET,
                        &format!("/api/config/{kind}/config/{enc_id}"),
                        None,
                    )
                    .await?;
                Ok(json!({ "kind": kind, "id": id, "config": config }))
            }
            "ha_save_automation" => {
                self.mutate_config_item("automation", "ha_save_automation", args)
                    .await
            }
            "ha_save_script" => {
                self.mutate_config_item("script", "ha_save_script", args)
                    .await
            }
            "ha_save_scene" => {
                self.mutate_config_item("scene", "ha_save_scene", args)
                    .await
            }
            "ha_manage_helper" => {
                assert_tool_profile_allowed(
                    "ha_manage_helper",
                    HaAccessProfile::Admin,
                    &self.config,
                )?;
                let helper_type = args
                    .get("helperType")
                    .and_then(Value::as_str)
                    .filter(|s| HELPER_TYPES.contains(s))
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "Valid helperType is required")
                    })?;
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "list" | "create" | "update" | "delete"))
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            "action must be list, create, update, or delete",
                        )
                    })?;
                let id = args
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut payload = Map::new();
                payload.insert("type".to_owned(), json!(format!("{helper_type}/{action}")));
                if matches!(action, "update" | "delete") {
                    let Some(id_val) = id else {
                        return Err(CoreError::validation(
                            "invalid_args",
                            format!("id is required for {helper_type}/{action}."),
                        ));
                    };
                    payload.insert(format!("{helper_type}_id"), json!(id_val));
                }
                if matches!(action, "create" | "update")
                    && let Some(data) = args.get("data").and_then(Value::as_object)
                {
                    for (k, v) in data {
                        payload.insert(k.clone(), v.clone());
                    }
                }
                let result = self.ws_call(Value::Object(payload)).await?;
                Ok(json!({
                    "helperType": helper_type,
                    "action": action,
                    "id": id,
                    "result": result,
                }))
            }
            "ha_manage_organization" => {
                assert_tool_profile_allowed(
                    "ha_manage_organization",
                    HaAccessProfile::Admin,
                    &self.config,
                )?;
                let target = args
                    .get("target")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "area" | "floor" | "label" | "entity" | "device"))
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "Valid target is required")
                    })?;
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "create" | "update" | "delete"))
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            "action must be create, update, or delete",
                        )
                    })?;
                if matches!(target, "entity" | "device") && action == "create" {
                    return Err(CoreError::validation(
                        "invalid_args",
                        format!("Registry '{target}' does not support action='create'."),
                    ));
                }
                if target == "device" && action == "delete" {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "Registry 'device' does not support action='delete'.",
                    ));
                }
                let id_key = match target {
                    "area" => "area_id",
                    "floor" => "floor_id",
                    "label" => "label_id",
                    "entity" => "entity_id",
                    "device" => "device_id",
                    _ => unreachable!(),
                };
                let ws_action = if target == "entity" && action == "delete" {
                    "remove"
                } else {
                    action
                };
                let id = args
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut payload = args
                    .get("data")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                payload.insert(
                    "type".to_owned(),
                    json!(format!("config/{target}_registry/{ws_action}")),
                );
                if matches!(action, "update" | "delete") {
                    let Some(id_val) = id else {
                        return Err(CoreError::validation(
                            "invalid_args",
                            format!("id is required for {target} {action}."),
                        ));
                    };
                    payload.insert(id_key.to_owned(), json!(id_val));
                }
                let result = self.ws_call(Value::Object(payload)).await?;
                Ok(json!({
                    "target": target,
                    "action": action,
                    "id": id,
                    "result": result,
                }))
            }
            "ha_get_dashboard" => {
                let action = args.get("action").and_then(Value::as_str).unwrap_or("get");
                if action == "list" {
                    let dashboards = self
                        .ws_call(json!({ "type": "lovelace/dashboards/list" }))
                        .await?
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    return Ok(json!({ "dashboards": dashboards }));
                }
                let url_path = args
                    .get("urlPath")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mode = if args.get("mode").and_then(Value::as_str) == Some("full") {
                    "full"
                } else {
                    "outline"
                };
                let mut payload = json!({ "type": "lovelace/config" });
                if let Some(up) = url_path {
                    payload["url_path"] = json!(up);
                }
                let config = self.ws_call(payload).await?;
                if mode == "outline" {
                    Ok(json!({
                        "urlPath": url_path,
                        "mode": "outline",
                        "outline": build_dashboard_outline(&config),
                    }))
                } else {
                    Ok(json!({
                        "urlPath": url_path,
                        "mode": "full",
                        "config": config,
                    }))
                }
            }
            "ha_save_dashboard" => {
                assert_tool_profile_allowed(
                    "ha_save_dashboard",
                    HaAccessProfile::Admin,
                    &self.config,
                )?;
                let url_path = args
                    .get("urlPath")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let config = args
                    .get("config")
                    .filter(|v| v.is_object())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            "Field 'config' must be a Lovelace configuration object.",
                        )
                    })?;
                if let Some(up) = url_path
                    && let Ok(Value::Array(dashboards)) = self
                        .ws_call(json!({ "type": "lovelace/dashboards/list" }))
                        .await
                    && dashboards.iter().any(|d| {
                        d.get("url_path").and_then(Value::as_str) == Some(up)
                            && d.get("mode")
                                .and_then(Value::as_str)
                                .is_some_and(|m| m.eq_ignore_ascii_case("yaml"))
                    })
                {
                    return Err(CoreError::unavailable(
                        "ha_dashboard_yaml_mode",
                        format!(
                            "Dashboard '{up}' is configured in YAML mode and cannot be modified via the Storage API."
                        ),
                    ));
                }
                let prev = self.get_dashboard_snapshot(url_path).await?;
                let mut payload = json!({
                    "type": "lovelace/config/save",
                    "config": config,
                });
                if let Some(up) = url_path {
                    payload["url_path"] = json!(up);
                }
                self.ws_call(payload).await?;
                Ok(json!({
                    "urlPath": url_path,
                    "saved": true,
                    "previousConfig": prev,
                }))
            }

            // --- Host-only event poller (1) ---
            "_host_events_poll" => {
                let cursor_owned = args.get("cursor").and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                });
                let wait_seconds = args
                    .get("waitSeconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(MAX_WAIT_SECONDS);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(MAX_POLL_LIMIT as u64) as usize;
                Ok(bridge
                    .poll(cursor_owned.as_deref(), wait_seconds, limit)
                    .await)
            }

            _ => Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("Home Assistant connector tool '{tool_name}' is not supported"),
            )),
        }
    }
}

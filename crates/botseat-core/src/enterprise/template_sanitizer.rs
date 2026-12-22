//! Deterministic enterprise template sanitizer and workflow DAG cycle detector (`FP-081`).
//!
//! Strips private chats, private memories, model URLs, historical outputs/reviews, credentials,
//! and device bindings; blocks hardcoded secrets, local/private network paths, PII, enterprise
//! sensitive terms, unauthorized plugins, and cyclic workflow task DAGs.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::enterprise::outbound_sanitizer::{
    has_bearer_token, has_token_with_prefix, normalize_key_alnum,
};
use crate::error::CoreError;
use crate::ids::sha256_hex;

/// Template category supported in Enterprise Template Center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TemplateKind {
    BotRole,
    OutcomeWorkflow,
}

impl TemplateKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::BotRole => "bot_role",
            Self::OutcomeWorkflow => "outcome_workflow",
        }
    }
}

/// Keys automatically stripped from draft templates prior to review/submission.
const AUTO_STRIP_KEYS: &[&str] = &[
    "privatechat",
    "botdm",
    "dmhistory",
    "personalprivate",
    "privatememory",
    "memorysnapshots",
    "modelurl",
    "baseurl",
    "inferenceprovider",
    "inferencemodel",
    "inferenceconfig",
    "providerid",
    "modelid",
    "executiontrace",
    "historicaloutputs",
    "evidencerecords",
    "reviewrecords",
    "credentials",
    "processsecrets",
    "deviceid",
    "instanceid",
    "computerid",
    "targetcomputerid",
    "defaultworkingdirectory",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSanitizationBlocker {
    pub path: String,
    pub rule: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowNodeSpec {
    pub plan_key: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSanitizationReport {
    pub clean: bool,
    pub stripped_fields: Vec<String>,
    pub blockers: Vec<TemplateSanitizationBlocker>,
    pub sanitized_payload: Value,
    pub digest: String,
}

/// Deterministic enterprise template sanitizer (`FP-081`).
pub struct TemplateSanitizer;

impl TemplateSanitizer {
    /// Strip prohibited metadata, scan for secrets/local paths/private IPs/PII/sensitive terms/
    /// unauthorized plugins/workflow DAG cycles, and compute canonical SHA-256 `digest`.
    pub fn sanitize_and_scan(
        raw_payload: &Value,
        kind: TemplateKind,
        sensitive_terms: &[String],
        allowed_plugins: Option<&BTreeSet<String>>,
    ) -> TemplateSanitizationReport {
        let mut stripped_fields = Vec::new();
        let sanitized_payload = strip_prohibited_fields(raw_payload, "$", &mut stripped_fields);

        let mut blockers = Vec::new();
        scan_value_for_blockers(&sanitized_payload, "$", sensitive_terms, &mut blockers);

        // Plugin allowlist check if template declares requiredPlugins
        if let Some(allowed) = allowed_plugins
            && let Some(req_plugins) = sanitized_payload
                .get("requiredPlugins")
                .and_then(Value::as_array)
        {
            for (idx, p) in req_plugins.iter().enumerate() {
                if let Some(key) = p.as_str() {
                    let norm = key.trim().to_ascii_lowercase();
                    if !norm.is_empty() && !allowed.contains(&norm) {
                        blockers.push(TemplateSanitizationBlocker {
                            path: format!("$.requiredPlugins[{idx}]"),
                            rule: "unauthorized_plugin".to_owned(),
                            message: format!("Plugin '{key}' is not authorized by enterprise Hub"),
                        });
                    }
                }
            }
        }

        // Workflow task DAG cycle check
        if kind == TemplateKind::OutcomeWorkflow
            && let Some(tasks_val) = sanitized_payload
                .get("tasks")
                .or_else(|| sanitized_payload.get("workItems"))
                .and_then(Value::as_array)
        {
            let mut nodes = Vec::with_capacity(tasks_val.len());
            for item in tasks_val {
                if let Some(plan_key) = item
                    .get("planKey")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                {
                    let deps = item
                        .get("dependsOn")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    nodes.push(WorkflowNodeSpec {
                        plan_key: plan_key.to_owned(),
                        depends_on: deps,
                    });
                }
            }
            if let Err(cycle_msg) = detect_workflow_dag_cycle(&nodes) {
                blockers.push(TemplateSanitizationBlocker {
                    path: "$.tasks".to_owned(),
                    rule: "workflow_dag_cycle".to_owned(),
                    message: cycle_msg,
                });
            }
        }

        let canonical_bytes =
            crate::enterprise::handover_bundle::canonical_json_bytes(&sanitized_payload);
        let digest = sha256_hex(&canonical_bytes);

        TemplateSanitizationReport {
            clean: blockers.is_empty(),
            stripped_fields,
            blockers,
            sanitized_payload,
            digest,
        }
    }

    /// Enforce clean sanitization prior to Hub submission (`400 template_sanitization_blocked`).
    pub fn require_clean(report: &TemplateSanitizationReport) -> Result<(), CoreError> {
        if !report.clean {
            return Err(CoreError::validation(
                "template_sanitization_blocked",
                format!(
                    "Template submission blocked by {} sanitization violation(s)",
                    report.blockers.len()
                ),
            )
            .with_details(serde_json::json!({ "blockers": report.blockers })));
        }
        Ok(())
    }
}

/// Kahn / DFS cycle detection for Outcome workflow template task DAGs.
pub fn detect_workflow_dag_cycle(nodes: &[WorkflowNodeSpec]) -> Result<(), String> {
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for node in nodes {
        adj.entry(node.plan_key.as_str()).or_default();
    }
    for node in nodes {
        let entry = adj.entry(node.plan_key.as_str()).or_default();
        for dep in &node.depends_on {
            if dep == &node.plan_key {
                return Err(format!("Task '{}' depends on itself", node.plan_key));
            }
            entry.push(dep.as_str());
        }
    }

    // 0 = unvisited, 1 = visiting, 2 = visited
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    for &key in adj.keys() {
        if state.get(key).copied().unwrap_or(0) == 0
            && let Some(cycle_node) = dfs_cycle(key, &adj, &mut state)
        {
            return Err(format!(
                "Cycle detected in workflow task DAG involving '{cycle_node}'"
            ));
        }
    }
    Ok(())
}

fn dfs_cycle<'a>(
    node: &'a str,
    adj: &BTreeMap<&'a str, Vec<&'a str>>,
    state: &mut BTreeMap<&'a str, u8>,
) -> Option<&'a str> {
    state.insert(node, 1);
    if let Some(deps) = adj.get(node) {
        for &dep in deps {
            match state.get(dep).copied().unwrap_or(0) {
                1 => return Some(dep),
                0 => {
                    if let Some(c) = dfs_cycle(dep, adj, state) {
                        return Some(c);
                    }
                }
                _ => {}
            }
        }
    }
    state.insert(node, 2);
    None
}

fn strip_prohibited_fields(value: &Value, path: &str, stripped: &mut Vec<String>) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let norm = normalize_key_alnum(k);
                if AUTO_STRIP_KEYS.iter().any(|bad| norm == *bad) {
                    stripped.push(format!("{path}.{k}"));
                    continue;
                }
                // Strip private memory objects inside arrays or nested blocks
                if let Some(obj) = v.as_object()
                    && (obj.get("visibilityClass").and_then(Value::as_str)
                        == Some("personal_private")
                        || obj.get("scope").and_then(Value::as_str) == Some("user"))
                {
                    stripped.push(format!("{path}.{k}"));
                    continue;
                }
                out.insert(
                    k.clone(),
                    strip_prohibited_fields(v, &format!("{path}.{k}"), stripped),
                );
            }
            Value::Object(out)
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for (i, item) in arr.iter().enumerate() {
                if let Some(obj) = item.as_object()
                    && (obj.get("visibilityClass").and_then(Value::as_str)
                        == Some("personal_private")
                        || obj.get("scope").and_then(Value::as_str) == Some("user"))
                {
                    stripped.push(format!("{path}[{i}]"));
                    continue;
                }
                out.push(strip_prohibited_fields(
                    item,
                    &format!("{path}[{i}]"),
                    stripped,
                ));
            }
            Value::Array(out)
        }
        other => other.clone(),
    }
}

fn scan_value_for_blockers(
    value: &Value,
    path: &str,
    sensitive_terms: &[String],
    blockers: &mut Vec<TemplateSanitizationBlocker>,
) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                scan_value_for_blockers(v, &format!("{path}.{k}"), sensitive_terms, blockers);
            }
        }
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                scan_value_for_blockers(item, &format!("{path}[{i}]"), sensitive_terms, blockers);
            }
        }
        Value::String(text) => {
            scan_string_for_blockers(text, path, sensitive_terms, blockers);
        }
        _ => {}
    }
}

fn scan_string_for_blockers(
    text: &str,
    path: &str,
    sensitive_terms: &[String],
    blockers: &mut Vec<TemplateSanitizationBlocker>,
) {
    // 1. Hardcoded secrets (API keys, JWT, PEM, Bearer, DB connection strings with password)
    if (text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----"))
        || has_bearer_token(text)
        || has_jwt_token(text)
        || has_connection_string_password(text)
        || [
            "sk-proj-",
            "sk-ant-",
            "sk-",
            "ghp_",
            "github_pat_",
            "AKIA",
            "AIza",
            "xoxb-",
        ]
        .iter()
        .any(|p| has_token_with_prefix(text, p, 12))
    {
        blockers.push(TemplateSanitizationBlocker {
            path: path.to_owned(),
            rule: "hardcoded_secret".to_owned(),
            message:
                "Hardcoded API key, JWT, PEM private key, Bearer token, or credential URL detected"
                    .to_owned(),
        });
    }

    // 2. Local filesystem paths & intranet IPv4 addresses
    if [
        "/Users/",
        "/home/",
        "/Volumes/",
        "/workspace/bots/",
        "/agent-data/",
        "C:\\Users\\",
    ]
    .iter()
    .any(|p| text.contains(p))
    {
        blockers.push(TemplateSanitizationBlocker {
            path: path.to_owned(),
            rule: "local_path".to_owned(),
            message: "Local absolute filesystem path detected".to_owned(),
        });
    }

    if contains_private_ipv4(text) {
        blockers.push(TemplateSanitizationBlocker {
            path: path.to_owned(),
            rule: "intranet_ip".to_owned(),
            message: "Internal/private RFC1918 IP address detected".to_owned(),
        });
    }

    // 3. PII: email, CN mobile phone (1[3-9]\d{9}), 18-digit CN ID card, 16-19 digit bank card
    if contains_email(text) {
        blockers.push(TemplateSanitizationBlocker {
            path: path.to_owned(),
            rule: "pii_email".to_owned(),
            message: "Email address (PII) detected".to_owned(),
        });
    }
    if contains_cn_mobile(text) {
        blockers.push(TemplateSanitizationBlocker {
            path: path.to_owned(),
            rule: "pii_phone".to_owned(),
            message: "Mobile phone number (PII) detected".to_owned(),
        });
    }
    if contains_cn_id_or_bank_card(text) {
        blockers.push(TemplateSanitizationBlocker {
            path: path.to_owned(),
            rule: "pii_id_or_card".to_owned(),
            message: "National ID or bank card number (PII) detected".to_owned(),
        });
    }

    // 4. Configured enterprise sensitive terms (len >= 2)
    let lower = text.to_ascii_lowercase();
    for term in sensitive_terms {
        let t = term.trim();
        if t.chars().count() >= 2 && lower.contains(&t.to_ascii_lowercase()) {
            blockers.push(TemplateSanitizationBlocker {
                path: path.to_owned(),
                rule: "enterprise_sensitive_term".to_owned(),
                message: format!("Enterprise sensitive term '{t}' detected"),
            });
        }
    }
}

fn has_jwt_token(text: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = text[start..].find("eyJ") {
        let idx = start + rel;
        let tok: String = text[idx..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .collect();
        let parts: Vec<&str> = tok.split('.').collect();
        if parts.len() == 3 && parts[0].len() >= 8 && parts[1].len() >= 8 && parts[2].len() >= 8 {
            return true;
        }
        start = idx + 3;
    }
    false
}

fn has_connection_string_password(text: &str) -> bool {
    for scheme in [
        "postgres://",
        "postgresql://",
        "mysql://",
        "redis://",
        "mongodb://",
    ] {
        if let Some(pos) = text.find(scheme) {
            let rest = &text[pos + scheme.len()..];
            let authority = rest
                .split(['/', ' ', '\n', '\t', '"', '\''])
                .next()
                .unwrap_or("");
            if let Some((userinfo, _host)) = authority.split_once('@')
                && userinfo.contains(':')
            {
                return true;
            }
        }
    }
    false
}

fn contains_private_ipv4(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let cand = &text[start..i];
            let parts: Vec<&str> = cand.split('.').collect();
            if parts.len() == 4
                && let (Ok(a), Ok(b), Ok(_c), Ok(_d)) = (
                    parts[0].parse::<u8>(),
                    parts[1].parse::<u8>(),
                    parts[2].parse::<u8>(),
                    parts[3].parse::<u8>(),
                )
            {
                let is_private =
                    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168);
                if is_private {
                    return true;
                }
            }
        } else {
            i += 1;
        }
    }
    false
}

fn contains_email(text: &str) -> bool {
    for token in text.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | '(' | ')' | '<' | '>')
    }) {
        if let Some((local, domain)) = token.split_once('@')
            && !local.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && local
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
            && domain
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return true;
        }
    }
    false
}

fn contains_cn_mobile(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let run = &bytes[start..i];
            if run.len() == 11 && run[0] == b'1' && (b'3'..=b'9').contains(&run[1]) {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn contains_cn_id_or_bank_card(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_digit()
                    || (i - start == 17 && matches!(bytes[i], b'X' | b'x')))
            {
                i += 1;
            }
            let len = i - start;
            if (16..=19).contains(&len) {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn strips_prohibited_fields_and_blocks_secrets_pii_paths_and_dag_cycles() {
        let clean_input = json!({
            "name": "Quarterly Review Role",
            "instructions": "Prepare executive summaries.",
            "inferenceModel": "gpt-5",
            "providerId": "openai",
            "memories": [
                { "visibilityClass": "personal_private", "fact": "secret" },
                { "visibilityClass": "business_approved", "scope": "agent", "fact": "Use IFRS standards" }
            ]
        });
        let report =
            TemplateSanitizer::sanitize_and_scan(&clean_input, TemplateKind::BotRole, &[], None);
        assert!(report.clean);
        assert_eq!(report.digest.len(), 64);
        assert!(report.sanitized_payload.get("inferenceModel").is_none());
        assert_eq!(
            report.sanitized_payload["memories"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // Dirty workflow with DAG cycle, secret, intranet IP, email, and unauthorized plugin
        let dirty_workflow = json!({
            "name": "Bad Workflow",
            "description": "Connect to 10.20.30.40 or email alice@corp.com using postgres://admin:pass@db/x",
            "requiredPlugins": ["unapproved-plugin"],
            "tasks": [
                { "planKey": "t1", "dependsOn": ["t2"] },
                { "planKey": "t2", "dependsOn": ["t1"] }
            ]
        });
        let allowed: BTreeSet<String> = ["feishu".to_owned()].into_iter().collect();
        let bad_report = TemplateSanitizer::sanitize_and_scan(
            &dirty_workflow,
            TemplateKind::OutcomeWorkflow,
            &[],
            Some(&allowed),
        );
        assert!(!bad_report.clean);
        let rules: BTreeSet<&str> = bad_report
            .blockers
            .iter()
            .map(|b| b.rule.as_str())
            .collect();
        assert!(rules.contains("hardcoded_secret"));
        assert!(rules.contains("intranet_ip"));
        assert!(rules.contains("pii_email"));
        assert!(rules.contains("unauthorized_plugin"));
        assert!(rules.contains("workflow_dag_cycle"));
        assert_eq!(
            TemplateSanitizer::require_clean(&bad_report)
                .unwrap_err()
                .code(),
            "template_sanitization_blocked"
        );
    }
}

//! Strict whitelist outbound collaboration sanitizer (`OutboundCollabSanitizer`, `FP-079`).
//!
//! Blocks any attempt to leak private DMs, `personal_private` memories, secrets/credentials,
//! raw local file paths, chain-of-thought tags, or model pricing metadata across employees.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::CoreError;

const MAX_SUMMARY_CHARS: usize = 12_000;
const MAX_GAP_CHARS: usize = 1_000;
const MAX_GAPS_COUNT: usize = 50;
const MAX_EVIDENCE_REFS: usize = 50;

/// Allowed top-level keys for delegation delivery/progress payloads.
pub const ALLOWED_DELIVERY_TOP_KEYS: &[&str] = &[
    "delegationId",
    "deliveryVersion",
    "summaryText",
    "authorizedEvidenceRefs",
    "evidenceRestricted",
    "uncoveredGaps",
    "pendingVerificationItems",
    "progressMilestone",
    "needsVerification",
];

/// Allowed keys inside each `authorizedEvidenceRefs[]` object.
pub const ALLOWED_EVIDENCE_REF_KEYS: &[&str] = &[
    "evidenceId",
    "title",
    "summary",
    "contentHash",
    "sourceType",
];

/// Forbidden evidence source types that must NEVER cross employee boundaries.
pub const FORBIDDEN_EVIDENCE_SOURCE_TYPES: &[&str] = &[
    "bot_dm",
    "bot_side_chat",
    "private_chat",
    "personal_private",
    "memory_fact",
    "private_memory",
    "process_secret",
    "bitwarden",
    "credential",
    "raw_file",
    "local_file",
    "browser_cookie",
    "chain_of_thought",
];

/// Normalized (lowercase alphanumeric only) key fragments forbidden anywhere in outbound payloads.
pub const FORBIDDEN_KEY_FRAGMENTS: &[&str] = &[
    "privatechat",
    "dmhistory",
    "botdm",
    "botsidechat",
    "memoryfact",
    "privatememory",
    "personalprivate",
    "transcript",
    "secret",
    "credential",
    "password",
    "apikey",
    "accesstoken",
    "refreshtoken",
    "cookie",
    "bitwarden",
    "privatekey",
    "rawfile",
    "localpath",
    "filepath",
    "reasoning",
    "thinking",
    "chainofthought",
    "rawprompt",
    "modelname",
    "modelpricing",
    "unitprice",
    "budget",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DelegationAuthorizedEvidenceRef {
    pub evidence_id: String,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    pub source_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingVerificationItem {
    pub item_id: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_system: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SanitizedDelegationDeliveryPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_version: Option<i32>,
    pub summary_text: String,
    #[serde(default)]
    pub authorized_evidence_refs: Vec<DelegationAuthorizedEvidenceRef>,
    #[serde(default)]
    pub evidence_restricted: bool,
    #[serde(default)]
    pub uncovered_gaps: Vec<String>,
    #[serde(default)]
    pub pending_verification_items: Vec<PendingVerificationItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_milestone: Option<String>,
    #[serde(default)]
    pub needs_verification: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MinimalHandoverManifestPayload {
    pub outcome_ref: String,
    pub summary_text: String,
    #[serde(default)]
    pub authorized_evidence_refs: Vec<DelegationAuthorizedEvidenceRef>,
    #[serde(default)]
    pub uncovered_gaps: Vec<String>,
    #[serde(default)]
    pub pending_verification_items: Vec<PendingVerificationItem>,
    #[serde(default)]
    pub open_delegation_ids: Vec<String>,
}

/// Pure, deterministic outbound collaboration sanitizer (`FP-079`).
pub struct OutboundCollabSanitizer;

impl OutboundCollabSanitizer {
    /// Validate and sanitize a raw JSON delegation delivery or progress payload.
    /// Rejects any non-whitelisted keys, forbidden key fragments, forbidden evidence source types,
    /// or sensitive text patterns with `400 outbound_privacy_violation`.
    pub fn sanitize_delivery_value(
        raw: &Value,
    ) -> Result<SanitizedDelegationDeliveryPayload, CoreError> {
        let obj = raw.as_object().ok_or_else(|| {
            privacy_violation("payload", "Delivery payload must be a JSON object")
        })?;

        // 1. Recursive forbidden key scan first (catches nested smuggling anywhere)
        scan_forbidden_keys(raw, "$")?;

        // 2. Strict top-level whitelist
        for key in obj.keys() {
            if !ALLOWED_DELIVERY_TOP_KEYS.contains(&key.as_str()) {
                return Err(privacy_violation(
                    key,
                    format!("Field '{key}' is not permitted in outbound collaboration payloads"),
                ));
            }
        }

        // 3. Strict evidence ref whitelist
        if let Some(refs) = obj.get("authorizedEvidenceRefs").and_then(Value::as_array) {
            if refs.len() > MAX_EVIDENCE_REFS {
                return Err(privacy_violation(
                    "authorizedEvidenceRefs",
                    "Too many authorizedEvidenceRefs entries",
                ));
            }
            for (idx, item) in refs.iter().enumerate() {
                let ref_obj = item.as_object().ok_or_else(|| {
                    privacy_violation(
                        &format!("authorizedEvidenceRefs[{idx}]"),
                        "Evidence ref must be an object",
                    )
                })?;
                for key in ref_obj.keys() {
                    if !ALLOWED_EVIDENCE_REF_KEYS.contains(&key.as_str()) {
                        return Err(privacy_violation(
                            &format!("authorizedEvidenceRefs[{idx}].{key}"),
                            format!("Evidence ref field '{key}' is not permitted"),
                        ));
                    }
                }
            }
        }

        let mut payload: SanitizedDelegationDeliveryPayload = serde_json::from_value(raw.clone())
            .map_err(|e| {
            privacy_violation("payload", format!("Invalid delivery schema: {e}"))
        })?;

        Self::validate_and_normalize(&mut payload)?;
        Ok(payload)
    }

    /// Validate and normalize a typed delivery payload.
    pub fn validate_and_normalize(
        payload: &mut SanitizedDelegationDeliveryPayload,
    ) -> Result<(), CoreError> {
        if payload.summary_text.trim().is_empty() {
            return Err(CoreError::validation(
                "invalid_request",
                "summaryText must not be empty",
            ));
        }
        if payload.summary_text.chars().count() > MAX_SUMMARY_CHARS {
            return Err(CoreError::validation(
                "invalid_request",
                format!("summaryText exceeds {MAX_SUMMARY_CHARS} characters"),
            ));
        }
        check_sensitive_text("summaryText", &payload.summary_text)?;

        if let Some(ref milestone) = payload.progress_milestone {
            check_sensitive_text("progressMilestone", milestone)?;
        }

        if payload.uncovered_gaps.len() > MAX_GAPS_COUNT {
            return Err(CoreError::validation(
                "invalid_request",
                format!("uncoveredGaps exceeds {MAX_GAPS_COUNT} items"),
            ));
        }
        for (idx, gap) in payload.uncovered_gaps.iter().enumerate() {
            if gap.chars().count() > MAX_GAP_CHARS {
                return Err(CoreError::validation(
                    "invalid_request",
                    format!("uncoveredGaps[{idx}] exceeds {MAX_GAP_CHARS} characters"),
                ));
            }
            check_sensitive_text(&format!("uncoveredGaps[{idx}]"), gap)?;
        }

        for (idx, item) in payload.pending_verification_items.iter().enumerate() {
            check_sensitive_text(
                &format!("pendingVerificationItems[{idx}].summary"),
                &item.summary,
            )?;
            if let Some(ref ext) = item.external_system {
                check_sensitive_text(
                    &format!("pendingVerificationItems[{idx}].externalSystem"),
                    ext,
                )?;
            }
        }

        // Enforce evidence_restricted = true => forced empty array
        if payload.evidence_restricted {
            payload.authorized_evidence_refs.clear();
        } else {
            for (idx, ev) in payload.authorized_evidence_refs.iter().enumerate() {
                validate_evidence_ref(idx, ev)?;
            }
        }

        if !payload.pending_verification_items.is_empty() {
            payload.needs_verification = true;
        }

        Ok(())
    }

    /// Validate a minimal handover manifest before outbound sync to Hub.
    pub fn sanitize_handover_manifest(
        raw: &Value,
    ) -> Result<MinimalHandoverManifestPayload, CoreError> {
        scan_forbidden_keys(raw, "$")?;
        let manifest: MinimalHandoverManifestPayload = serde_json::from_value(raw.clone())
            .map_err(|e| {
                privacy_violation("manifest", format!("Invalid handover manifest: {e}"))
            })?;

        if manifest.outcome_ref.trim().is_empty() {
            return Err(CoreError::validation(
                "invalid_request",
                "outcomeRef must not be empty",
            ));
        }
        if manifest.summary_text.chars().count() > MAX_SUMMARY_CHARS {
            return Err(CoreError::validation(
                "invalid_request",
                format!("summaryText exceeds {MAX_SUMMARY_CHARS} characters"),
            ));
        }
        check_sensitive_text("summaryText", &manifest.summary_text)?;

        for (idx, ev) in manifest.authorized_evidence_refs.iter().enumerate() {
            validate_evidence_ref(idx, ev)?;
        }
        for (idx, gap) in manifest.uncovered_gaps.iter().enumerate() {
            check_sensitive_text(&format!("uncoveredGaps[{idx}]"), gap)?;
        }
        for (idx, item) in manifest.pending_verification_items.iter().enumerate() {
            check_sensitive_text(
                &format!("pendingVerificationItems[{idx}].summary"),
                &item.summary,
            )?;
        }

        Ok(manifest)
    }

    /// Check arbitrary text string for prohibited secrets, local paths, CoT tags, or private context markers.
    pub fn scan_text(field: &str, text: &str) -> Result<(), CoreError> {
        check_sensitive_text(field, text)
    }
}

fn validate_evidence_ref(
    idx: usize,
    ev: &DelegationAuthorizedEvidenceRef,
) -> Result<(), CoreError> {
    let norm_src = ev.source_type.trim().to_ascii_lowercase();
    if FORBIDDEN_EVIDENCE_SOURCE_TYPES.contains(&norm_src.as_str()) {
        return Err(privacy_violation(
            &format!("authorizedEvidenceRefs[{idx}].sourceType"),
            format!(
                "Evidence sourceType '{}' is strictly forbidden outbound",
                ev.source_type
            ),
        ));
    }
    check_sensitive_text(&format!("authorizedEvidenceRefs[{idx}].title"), &ev.title)?;
    check_sensitive_text(
        &format!("authorizedEvidenceRefs[{idx}].summary"),
        &ev.summary,
    )?;
    Ok(())
}

pub(crate) fn normalize_key_alnum(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn scan_forbidden_keys(value: &Value, path: &str) -> Result<(), CoreError> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let norm = normalize_key_alnum(k);
                for frag in FORBIDDEN_KEY_FRAGMENTS {
                    if norm.contains(frag) {
                        return Err(privacy_violation(
                            &format!("{path}.{k}"),
                            format!("Key '{k}' matches forbidden outbound fragment '{frag}'"),
                        ));
                    }
                }
                scan_forbidden_keys(v, &format!("{path}.{k}"))?;
            }
        }
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                scan_forbidden_keys(item, &format!("{path}[{i}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Deterministic, zero-regex scanner for secrets, local paths, chain-of-thought tags,
/// and private context markers.
pub(crate) fn check_sensitive_text(field: &str, text: &str) -> Result<(), CoreError> {
    if let Some(reason) = detect_sensitive_text_reason(text) {
        return Err(privacy_violation(field, reason));
    }
    Ok(())
}

pub(crate) fn detect_sensitive_text_reason(text: &str) -> Option<&'static str> {
    // 1. PEM private keys
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
        return Some("PEM private key detected");
    }

    // 2. API key prefixes & cloud keys
    for prefix in [
        "sk-proj-",
        "sk-ant-",
        "sk-live-",
        "sk-",
        "ghp_",
        "gho_",
        "github_pat_",
        "AKIA",
        "AIza",
        "xoxb-",
        "xoxp-",
    ] {
        if has_token_with_prefix(text, prefix, 12) {
            return Some("API key or secret token detected");
        }
    }

    // 3. Bearer token
    if has_bearer_token(text) {
        return Some("Bearer credential token detected");
    }

    // 4. Inline password / secret assignment (e.g., `password=xxx` or `api_key: xxx`)
    let lower = text.to_ascii_lowercase();
    for marker in [
        "password=",
        "password:",
        "passwd=",
        "api_key=",
        "apikey=",
        "secret_key=",
        "access_token=",
        "private_key=",
    ] {
        if let Some(pos) = lower.find(marker) {
            let after = lower[pos + marker.len()..].trim_start();
            if after.len() >= 4
                && !after.starts_with("<redacted>")
                && !after.starts_with("null")
                && !after.starts_with("none")
            {
                return Some("Inline secret or password assignment detected");
            }
        }
    }

    // 5. Local absolute filesystem paths
    for path_marker in [
        "/Users/",
        "/home/",
        "/Volumes/",
        "/workspace/bots/",
        "/agent-data/",
        "/data/assets/",
        "C:\\Users\\",
        "c:\\users\\",
    ] {
        if text.contains(path_marker) {
            return Some("Local absolute file path detected");
        }
    }

    // 6. Chain-of-thought XML/markup tags
    for cot in [
        "<think>",
        "</think>",
        "<thinking>",
        "</thinking>",
        "<reasoning>",
        "</reasoning>",
        "<chain_of_thought>",
    ] {
        if lower.contains(cot) {
            return Some("Chain-of-thought markup detected");
        }
    }

    // 7. Private context / vault markers
    for private_marker in [
        "bot_dm",
        "personal_private",
        "process_secret",
        "bitwarden_vault",
        "private_memory",
    ] {
        if lower.contains(private_marker) {
            return Some("Private context marker detected");
        }
    }

    None
}

pub(crate) fn has_token_with_prefix(text: &str, prefix: &str, min_tail_len: usize) -> bool {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(prefix) {
        let idx = start + rel;
        let boundary_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        if boundary_ok {
            let tail = &text[idx + prefix.len()..];
            let token_len = tail
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                .count();
            if token_len >= min_tail_len {
                return true;
            }
        }
        start = idx + prefix.len();
    }
    false
}

pub(crate) fn has_bearer_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut start = 0;
    while let Some(rel) = lower[start..].find("bearer ") {
        let idx = start + rel + "bearer ".len();
        let tail = text[idx..].trim_start();
        let token_len = tail
            .bytes()
            .take_while(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'/' | b'=')
            })
            .count();
        if token_len >= 12 {
            return true;
        }
        start = idx;
    }
    false
}

fn privacy_violation(field: &str, reason: impl Into<String>) -> CoreError {
    let msg = reason.into();
    CoreError::validation("outbound_privacy_violation", msg.clone())
        .with_details(json!({ "field": field, "reason": msg }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_clean_delivery_and_clears_evidence_when_restricted() {
        let raw = json!({
            "delegationId": "del-1",
            "deliveryVersion": 1,
            "summaryText": "Completed Q4 financial reconciliation with zero discrepancies.",
            "authorizedEvidenceRefs": [{
                "evidenceId": "ev-1",
                "title": "Reconciliation Summary",
                "summary": "All 12 ledger checks passed.",
                "contentHash": "abc123",
                "sourceType": "deterministic_check"
            }],
            "evidenceRestricted": false,
            "uncoveredGaps": ["Pending legal sign-off"],
            "pendingVerificationItems": [{
                "itemId": "pv-1",
                "summary": "Confirm ERP invoice posting",
                "externalSystem": "SAP"
            }]
        });

        let sanitized = OutboundCollabSanitizer::sanitize_delivery_value(&raw).unwrap();
        assert!(sanitized.needs_verification);
        assert_eq!(sanitized.authorized_evidence_refs.len(), 1);

        let restricted = json!({
            "summaryText": "Summary only",
            "evidenceRestricted": true,
            "authorizedEvidenceRefs": [{
                "evidenceId": "ev-1",
                "title": "Should be stripped",
                "summary": "Stripped",
                "sourceType": "deterministic_check"
            }]
        });
        let s2 = OutboundCollabSanitizer::sanitize_delivery_value(&restricted).unwrap();
        assert!(s2.authorized_evidence_refs.is_empty());
    }

    #[test]
    fn blocks_secrets_private_memories_paths_cot_and_forbidden_keys() {
        let cases = [
            json!({ "summaryText": "Here is sk-proj-1234567890abcdef1234567890" }),
            json!({ "summaryText": "Use Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.abc.def" }),
            json!({ "summaryText": "-----BEGIN PRIVATE KEY-----\nMIIE...\n-----END PRIVATE KEY-----" }),
            json!({ "summaryText": "Found file at /Users/alice/secret.txt" }),
            json!({ "summaryText": "Check /workspace/bots/123/notes.md" }),
            json!({ "summaryText": "<think>internal reasoning</think> done" }),
            json!({ "summaryText": "Copied from personal_private memory" }),
            json!({ "summaryText": "ok", "privateChat": "leaked dm" }),
            json!({
                "summaryText": "ok",
                "authorizedEvidenceRefs": [{
                    "evidenceId": "ev-1",
                    "title": "DM",
                    "summary": "chat",
                    "sourceType": "bot_dm"
                }]
            }),
        ];

        for case in cases {
            let err = OutboundCollabSanitizer::sanitize_delivery_value(&case).unwrap_err();
            assert_eq!(err.code(), "outbound_privacy_violation");
            assert_eq!(err.http_status(), 400);
        }
    }
}

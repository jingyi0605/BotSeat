//! Two-phase enterprise bot handover sanitized bundle, canonical SHA-256 digest,
//! forbidden-key verification, and privacy-separation scanner (`FP-080`).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enterprise::outbound_sanitizer::detect_sensitive_text_reason;
use crate::error::CoreError;
use crate::ids::sha256_hex;

/// Forbidden top-level keys that MUST NEVER appear in a handover bundle (`hub-protocol-contract.md` §5.2).
pub const HANDOVER_BUNDLE_FORBIDDEN_TOP_KEYS: &[&str] = &[
    "conversation",
    "messages",
    "channelMessages",
    "memorySnapshots",
    "pendingMemoryExchanges",
    "processSecrets",
    "credentials",
    "browserProfile",
    "externalMessagingBindings",
    "identityRevisions",
];

/// Forbidden keys inside `profile` (`hub-protocol-contract.md` §5.2).
pub const HANDOVER_BUNDLE_FORBIDDEN_PROFILE_KEYS: &[&str] = &[
    "inferenceProvider",
    "inferenceModel",
    "inferenceReasoning",
    "draftAllowedRecipients",
    "draftingDisabled",
    "defaultDirectory",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HandoverProfile {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default = "default_notify_level")]
    pub notify_level: String,
}

fn default_notify_level() -> String {
    "every_message".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HandoverSavedSkill {
    pub slug: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub frontmatter: Value,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HandoverBusinessMemory {
    pub namespace: String,
    pub scope: String,
    pub tier: String,
    pub visibility_class: String,
    pub fact: String,
    pub logical_id: String,
    pub origin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HandoverPausedRoutine {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub prompt: String,
    pub trigger_kind: String,
    pub trigger_spec: Value,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UncertainSideEffect {
    pub run_id: Uuid,
    pub tool_name: String,
    pub call_id: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SanitizedBotHandoverBundle {
    pub schema_version: u32,
    pub handover_id: String,
    pub bot_id: Uuid,
    pub enterprise_id: String,
    pub source_owner_user_id: String,
    pub target_owner_user_id: String,
    pub source_epoch: i32,
    pub target_epoch: i32,
    pub profile: HandoverProfile,
    pub business_instructions: String,
    #[serde(default)]
    pub saved_skills: Vec<HandoverSavedSkill>,
    #[serde(default)]
    pub business_memories: Vec<HandoverBusinessMemory>,
    #[serde(default)]
    pub paused_routines: Vec<HandoverPausedRoutine>,
    #[serde(default)]
    pub uncertain_side_effects: Vec<UncertainSideEffect>,
    #[serde(default)]
    pub bundle_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HandoverAuthorityReceipt {
    pub handover_id: String,
    pub bot_id: Uuid,
    pub enterprise_id: String,
    pub status: String,
    pub authoritative_owner_user_id: String,
    pub authoritative_epoch: i32,
}

/// Produce deterministic key-sorted JSON bytes for canonical SHA-256 computation.
pub fn canonical_json_bytes(value: &Value) -> Vec<u8> {
    let sorted = sort_json_value(value);
    serde_json::to_vec(&sorted).unwrap_or_default()
}

fn sort_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut btree: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in map {
                btree.insert(k.clone(), sort_json_value(v));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in btree {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sort_json_value).collect()),
        other => other.clone(),
    }
}

/// Compute the canonical SHA-256 digest of a `SanitizedBotHandoverBundle` (excluding the
/// `bundleSha256` field itself).
pub fn compute_handover_bundle_sha256(bundle: &SanitizedBotHandoverBundle) -> String {
    let mut val = serde_json::to_value(bundle).unwrap_or(Value::Null);
    if let Some(obj) = val.as_object_mut() {
        obj.remove("bundleSha256");
    }
    sha256_hex(&canonical_json_bytes(&val))
}

/// Privacy separation scanner executed prior to handover export (`409 privacy_separation_uncertain`).
pub fn scan_handover_privacy_separation(
    bundle: &SanitizedBotHandoverBundle,
) -> Result<(), CoreError> {
    if let Some(reason) = detect_sensitive_text_reason(&bundle.business_instructions) {
        return Err(CoreError::conflict(
            "privacy_separation_uncertain",
            format!("Business instructions failed privacy separation check: {reason}"),
        ));
    }

    for (idx, mem) in bundle.business_memories.iter().enumerate() {
        if mem.visibility_class != "business_approved" {
            return Err(CoreError::conflict(
                "privacy_separation_uncertain",
                format!("businessMemories[{idx}] is not business_approved"),
            ));
        }
        if mem.scope == "user" {
            return Err(CoreError::conflict(
                "privacy_separation_uncertain",
                format!("businessMemories[{idx}] has personal user scope"),
            ));
        }
        if let Some(reason) = detect_sensitive_text_reason(&mem.fact) {
            return Err(CoreError::conflict(
                "privacy_separation_uncertain",
                format!("businessMemories[{idx}] failed privacy separation check: {reason}"),
            ));
        }
    }

    for (idx, skill) in bundle.saved_skills.iter().enumerate() {
        if let Some(reason) = detect_sensitive_text_reason(&skill.body) {
            return Err(CoreError::conflict(
                "privacy_separation_uncertain",
                format!("savedSkills[{idx}] failed privacy separation check: {reason}"),
            ));
        }
    }

    for (idx, routine) in bundle.paused_routines.iter().enumerate() {
        if routine.enabled {
            return Err(CoreError::conflict(
                "privacy_separation_uncertain",
                format!("pausedRoutines[{idx}] must have enabled=false"),
            ));
        }
        if let Some(reason) = detect_sensitive_text_reason(&routine.prompt) {
            return Err(CoreError::conflict(
                "privacy_separation_uncertain",
                format!("pausedRoutines[{idx}] failed privacy separation check: {reason}"),
            ));
        }
    }

    Ok(())
}

/// Validate a raw incoming JSON handover bundle on target `stage-import`.
pub fn validate_sanitized_bot_handover_bundle(
    raw: &Value,
    expected_enterprise_id: &str,
    expected_target_owner: &str,
) -> Result<SanitizedBotHandoverBundle, CoreError> {
    let obj = raw.as_object().ok_or_else(|| {
        CoreError::validation(
            "handover_bundle_invalid",
            "Handover bundle must be a JSON object",
        )
    })?;

    for forbidden in HANDOVER_BUNDLE_FORBIDDEN_TOP_KEYS {
        if obj.contains_key(*forbidden) {
            return Err(CoreError::validation(
                "handover_bundle_invalid",
                format!("Forbidden top-level key '{forbidden}' present in handover bundle"),
            ));
        }
    }

    if let Some(profile_obj) = obj.get("profile").and_then(Value::as_object) {
        for forbidden in HANDOVER_BUNDLE_FORBIDDEN_PROFILE_KEYS {
            if profile_obj.contains_key(*forbidden) {
                return Err(CoreError::validation(
                    "handover_bundle_invalid",
                    format!("Forbidden profile key '{forbidden}' present in handover bundle"),
                ));
            }
        }
    }

    let bundle: SanitizedBotHandoverBundle = serde_json::from_value(raw.clone()).map_err(|e| {
        CoreError::validation(
            "handover_bundle_invalid",
            format!("Invalid handover bundle schema: {e}"),
        )
    })?;

    if bundle.schema_version != 1 {
        return Err(CoreError::validation(
            "handover_bundle_invalid",
            format!(
                "Unsupported handover bundle schemaVersion {}",
                bundle.schema_version
            ),
        ));
    }
    if bundle.target_epoch < 2 || bundle.target_epoch != bundle.source_epoch + 1 {
        return Err(CoreError::conflict(
            "ownership_epoch_stale",
            "Handover targetEpoch must be >= 2 and equal to sourceEpoch + 1",
        ));
    }
    if bundle.enterprise_id != expected_enterprise_id {
        return Err(CoreError::forbidden(
            "hub_enterprise_mismatch",
            "Handover bundle enterpriseId does not match target instance",
        ));
    }
    if bundle.target_owner_user_id != expected_target_owner
        || bundle.target_owner_user_id == bundle.source_owner_user_id
    {
        return Err(CoreError::validation(
            "handover_assignee_invalid",
            "Handover targetOwnerUserId is invalid or matches sourceOwnerUserId",
        ));
    }
    if bundle.paused_routines.iter().any(|r| r.enabled) {
        return Err(CoreError::validation(
            "handover_bundle_invalid",
            "All imported handover routines must be paused (enabled=false)",
        ));
    }
    if bundle
        .business_memories
        .iter()
        .any(|m| m.visibility_class != "business_approved")
    {
        return Err(CoreError::validation(
            "handover_bundle_invalid",
            "Handover bundle may only contain business_approved memories",
        ));
    }

    let expected_sha = compute_handover_bundle_sha256(&bundle);
    if bundle.bundle_sha256.to_ascii_lowercase() != expected_sha {
        return Err(CoreError::validation(
            "handover_bundle_invalid",
            "Handover bundle SHA-256 digest mismatch",
        ));
    }

    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample_bundle() -> SanitizedBotHandoverBundle {
        let mut b = SanitizedBotHandoverBundle {
            schema_version: 1,
            handover_id: "ho-1".to_owned(),
            bot_id: Uuid::now_v7(),
            enterprise_id: "ent-1".to_owned(),
            source_owner_user_id: "emp-a".to_owned(),
            target_owner_user_id: "emp-b".to_owned(),
            source_epoch: 1,
            target_epoch: 2,
            profile: HandoverProfile {
                name: "FinanceBot".to_owned(),
                title: Some("Analyst".to_owned()),
                description: None,
                voice: None,
                icon: None,
                color: None,
                notify_level: "every_message".to_owned(),
            },
            business_instructions: "Follow enterprise accounting SOP.".to_owned(),
            saved_skills: vec![],
            business_memories: vec![HandoverBusinessMemory {
                namespace: "default".to_owned(),
                scope: "agent".to_owned(),
                tier: "note".to_owned(),
                visibility_class: "business_approved".to_owned(),
                fact: "Quarterly close happens on day 5.".to_owned(),
                logical_id: "close-day".to_owned(),
                origin: "owner".to_owned(),
            }],
            paused_routines: vec![HandoverPausedRoutine {
                name: "Weekly Report".to_owned(),
                description: None,
                prompt: "Draft weekly KPI table".to_owned(),
                trigger_kind: "cron".to_owned(),
                trigger_spec: json!({"cron": "0 9 * * 1"}),
                enabled: false,
            }],
            uncertain_side_effects: vec![],
            bundle_sha256: String::new(),
        };
        b.bundle_sha256 = compute_handover_bundle_sha256(&b);
        b
    }

    #[test]
    fn validates_canonical_bundle_and_rejects_tampering_and_forbidden_keys() {
        let bundle = sample_bundle();
        scan_handover_privacy_separation(&bundle).unwrap();
        let val = serde_json::to_value(&bundle).unwrap();
        validate_sanitized_bot_handover_bundle(&val, "ent-1", "emp-b").unwrap();

        // Tampered digest fails
        let mut bad_sha = val.clone();
        bad_sha["bundleSha256"] = json!("0".repeat(64));
        assert_eq!(
            validate_sanitized_bot_handover_bundle(&bad_sha, "ent-1", "emp-b")
                .unwrap_err()
                .code(),
            "handover_bundle_invalid"
        );

        // Forbidden top key fails
        let mut with_dm = val.clone();
        with_dm["messages"] = json!(["private dm"]);
        assert_eq!(
            validate_sanitized_bot_handover_bundle(&with_dm, "ent-1", "emp-b")
                .unwrap_err()
                .code(),
            "handover_bundle_invalid"
        );

        // Privacy separation fails when secret appears in memory
        let mut dirty = sample_bundle();
        dirty.business_memories[0].fact = "Use key sk-proj-1234567890abcdef1234".to_owned();
        assert_eq!(
            scan_handover_privacy_separation(&dirty).unwrap_err().code(),
            "privacy_separation_uncertain"
        );
    }
}

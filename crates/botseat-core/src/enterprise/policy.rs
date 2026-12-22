//! Enterprise policy directive taxonomy and Fail-Closed unknown mandatory policy detector (`FP-081`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical set of mandatory policy types recognized by this employee instance (`hub-protocol-contract.md` §6.2).
pub const KNOWN_MANDATORY_POLICY_TYPES: &[&str] = &[
    "plugin_disabled",
    "plugin_suspended",
    "asset_suspended",
    "approval_gate_required",
    "external_egress_restricted",
    "template_force_revoked",
    "reauth_required",
    "compliance_rule_updated",
    "app_plugin_policy_changed",
    "tool_suspended",
    "member_revoked",
    "pause_active",
    "block_new_import",
    "space_policy_state_changed",
    "client_capabilities_updated",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PolicyEnforcement {
    Advisory,
    Mandatory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnterprisePolicyDirective {
    pub directive_id: String,
    pub policy_type: String,
    #[serde(default = "default_enforcement")]
    pub enforcement: PolicyEnforcement,
    #[serde(default)]
    pub policy_version: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub target_asset_key: Option<String>,
    #[serde(default)]
    pub target_entity_type: Option<String>,
    #[serde(default)]
    pub target_entity_id: Option<String>,
    #[serde(default)]
    pub plugin_key: Option<String>,
    #[serde(default)]
    pub payload: Value,
}

fn default_enforcement() -> PolicyEnforcement {
    PolicyEnforcement::Mandatory
}

pub fn is_known_mandatory_policy_type(policy_type: &str) -> bool {
    let norm = policy_type.trim().to_ascii_lowercase();
    KNOWN_MANDATORY_POLICY_TYPES.contains(&norm.as_str())
}

/// Return all directives that declare `enforcement = mandatory` with an unrecognized `policy_type`.
/// Callers MUST Fail-Closed (`paused_by_policy` + block new imports) whenever this list is non-empty.
pub fn find_unknown_mandatory_policies(
    directives: &[EnterprisePolicyDirective],
) -> Vec<&EnterprisePolicyDirective> {
    directives
        .iter()
        .filter(|d| {
            d.enforcement == PolicyEnforcement::Mandatory
                && !is_known_mandatory_policy_type(&d.policy_type)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn flags_unknown_mandatory_policies_for_fail_closed() {
        let directives = vec![
            EnterprisePolicyDirective {
                directive_id: "d1".to_owned(),
                policy_type: "template_force_revoked".to_owned(),
                enforcement: PolicyEnforcement::Mandatory,
                policy_version: Some("v2".to_owned()),
                action: Some("pause_active".to_owned()),
                target_asset_key: Some("tpl-1".to_owned()),
                target_entity_type: None,
                target_entity_id: None,
                plugin_key: None,
                payload: json!({}),
            },
            EnterprisePolicyDirective {
                directive_id: "d2".to_owned(),
                policy_type: "future_quantum_dlp_gate".to_owned(),
                enforcement: PolicyEnforcement::Mandatory,
                policy_version: Some("v3".to_owned()),
                action: None,
                target_asset_key: Some("tpl-1".to_owned()),
                target_entity_type: None,
                target_entity_id: None,
                plugin_key: None,
                payload: json!({}),
            },
            EnterprisePolicyDirective {
                directive_id: "d3".to_owned(),
                policy_type: "future_advisory_hint".to_owned(),
                enforcement: PolicyEnforcement::Advisory,
                policy_version: None,
                action: None,
                target_asset_key: None,
                target_entity_type: None,
                target_entity_id: None,
                plugin_key: None,
                payload: json!({}),
            },
        ];

        let unknown = find_unknown_mandatory_policies(&directives);
        assert_eq!(unknown.len(), 1);
        assert_eq!(unknown[0].directive_id, "d2");
    }
}

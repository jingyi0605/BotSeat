//! Enterprise policy directive taxonomy and Fail-Closed unknown mandatory policy detector (`FP-081`).
//!
//! Canonical wire types and constants live in `botseat-hub-protocol::policy` and are re-exported
//! here for backwards compatibility.

pub use botseat_hub_protocol::policy::{
    EnterprisePolicyDirective, KNOWN_MANDATORY_POLICY_TYPES, PolicyEnforcement,
    find_unknown_mandatory_policies, is_known_mandatory_policy_type,
};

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

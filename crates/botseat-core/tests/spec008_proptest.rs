//! Property tests for Spec 008 pure contracts in `botseat-core`.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};

use botseat_core::inference::{
    INFERENCE_PROVIDER_PRESETS, ModelErrorCategory, classify_model_error, redact_secrets,
};
use botseat_core::model_governance::{
    ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS, UsageClassificationInput, UsageTaskType,
    classify_usage_task_type, sanitize_personal_enterprise_token_usage_view,
};
use botseat_core::web_tools::is_public_unicast_ip;
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #[test]
    fn enterprise_token_usage_whitelist_never_emits_extra_keys(
        extra_key in "[a-zA-Z_]{3,20}",
        extra_val in ".*",
        total in 0i64..1_000_000i64,
        status in prop_oneof!["empty", "ready", "partial", "unknown", "garbage"]
    ) {
        let mut obj = serde_json::Map::new();
        obj.insert("status".to_owned(), json!(status));
        obj.insert("totalTokens".to_owned(), json!(total));
        obj.insert("inputTokens".to_owned(), json!(total / 2));
        obj.insert("outputTokens".to_owned(), json!(total - total / 2));
        obj.insert(extra_key, json!(extra_val));

        let view = sanitize_personal_enterprise_token_usage_view(
            &serde_json::Value::Object(obj),
            "ent-prop",
            "30d",
        );
        let serialized = serde_json::to_value(&view).unwrap();
        let keys: BTreeSet<&str> = serialized
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let allowed: BTreeSet<&str> = ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS.into_iter().collect();
        prop_assert_eq!(keys, allowed);
        if view.status == "unknown" {
            prop_assert!(view.total_tokens.is_none());
            prop_assert!(view.input_tokens.is_none());
            prop_assert!(view.output_tokens.is_none());
        }
    }

    #[test]
    fn task_type_precedence_holds_for_arbitrary_flags(
        has_routine in any::<bool>(),
        used_cloud in any::<bool>(),
        has_chat in any::<bool>()
    ) {
        let out = classify_usage_task_type(&UsageClassificationInput {
            capability: "chat",
            run_origin: None,
            has_routine_origin: has_routine,
            used_cloud_computer_tool: used_cloud,
            has_chat_channel_or_bot: has_chat,
        });
        if has_routine {
            prop_assert_eq!(out, UsageTaskType::Routine);
        } else if used_cloud {
            prop_assert_eq!(out, UsageTaskType::CloudComputer);
        } else {
            prop_assert_eq!(out, UsageTaskType::Chat);
        }
    }

    #[test]
    fn rfc1918_and_loopback_ipv4_are_always_blocked(b in any::<u8>(), c in any::<u8>(), d in any::<u8>()) {
        prop_assert!(!is_public_unicast_ip(IpAddr::V4(Ipv4Addr::new(10, b, c, d))));
        prop_assert!(!is_public_unicast_ip(IpAddr::V4(Ipv4Addr::new(127, b, c, d))));
        prop_assert!(!is_public_unicast_ip(IpAddr::V4(Ipv4Addr::new(169, 254, c, d))));
        prop_assert!(!is_public_unicast_ip(IpAddr::V4(Ipv4Addr::new(192, 168, c, d))));
    }

    #[test]
    fn secret_redaction_removes_secret_substrings(
        prefix in "[a-z ]{0,20}",
        secret in "[A-Za-z0-9_-]{8,32}",
        suffix in "[a-z ]{0,20}"
    ) {
        let msg = format!("{prefix}{secret}{suffix}");
        let redacted = redact_secrets(&msg, &[secret.as_str()]);
        prop_assert!(!redacted.contains(&secret));
        prop_assert!(redacted.contains("[redacted]"));
    }

    #[test]
    fn http_402_never_maps_to_transient_rate_limit(msg in ".*") {
        let res = classify_model_error(Some(402), None, &msg, None);
        prop_assert_eq!(res.category, ModelErrorCategory::AccountQuotaExhausted);
        prop_assert!(!res.allow_bounded_transient_retry);
        prop_assert!(!res.retryable_by_queue);
    }
}

#[test]
fn all_38_presets_have_non_empty_names_and_icons() {
    assert_eq!(INFERENCE_PROVIDER_PRESETS.len(), 38);
    for p in INFERENCE_PROVIDER_PRESETS {
        assert!(!p.name.is_empty());
        assert!(!p.icon.is_empty());
    }
}

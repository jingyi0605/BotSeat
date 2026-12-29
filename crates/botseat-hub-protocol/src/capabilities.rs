//! Mandatory enterprise client capabilities enforced via HTTP `426`.

use std::collections::BTreeSet;

/// Baseline mandatory client capabilities enforced for all enterprise sessions.
pub const MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES: &[&str] = &[
    "space_isolation_v1",
    "hide_model_settings_v1",
    "enterprise_disconnect_fail_closed_v1",
    "bot_ownership_guard_v1",
];

/// Additional mandatory client capability when an enterprise space is expiring or exiting.
pub const ENTERPRISE_EXIT_NOTICE_CAPABILITY: &str = "enterprise_exit_notice_v1";

/// Compute the effective mandatory capability union for an enterprise space:
/// `baseline ∪ (requires_exit_notice ? { enterprise_exit_notice_v1 } : ∅) ∪ dynamic_hub_caps`.
pub fn effective_mandatory_capabilities(
    requires_exit_notice: bool,
    dynamic_hub_caps: &[String],
) -> Vec<String> {
    let mut set: BTreeSet<String> = MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    if requires_exit_notice {
        set.insert(ENTERPRISE_EXIT_NOTICE_CAPABILITY.to_owned());
    }
    for cap in dynamic_hub_caps {
        let trimmed = cap.trim();
        if !trimmed.is_empty() {
            set.insert(trimmed.to_owned());
        }
    }
    set.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_union_with_exit_notice_and_dynamic_caps() {
        let caps = effective_mandatory_capabilities(true, &["custom_dlp_v1".to_owned()]);
        assert!(caps.contains(&"space_isolation_v1".to_owned()));
        assert!(caps.contains(&"enterprise_exit_notice_v1".to_owned()));
        assert!(caps.contains(&"custom_dlp_v1".to_owned()));
    }
}

//! Enterprise space policy guard, mandatory capability headers, and Fail-Closed state machine
//! (`design.md` §2.3.5, §4.2.4, §6.1).

use botseat_core::enums::SpacePolicyState;
use botseat_core::space::{
    ENTERPRISE_EXIT_NOTICE_CAPABILITY, MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES, SpaceContext,
    SpacePolicyGuard,
};

use crate::error::MobileError;
use crate::types::{
    EnterpriseConnectionState, MobileSpaceKind, MobileSpaceSession, SpaceModelPolicy,
    SpacePolicySnapshot, WebProvidersPolicy,
};

pub const HEADER_SPACE_INTENT: &str = "X-BotSeat-Space-Intent";
pub const HEADER_CLIENT_CAPABILITIES: &str = "X-BotSeat-Client-Capabilities";
pub const HEADER_CLIENT_TYPE: &str = "X-BotSeat-Client-Type";
pub const HEADER_CLIENT_VERSION: &str = "X-BotSeat-Client-Version";

/// Full capability list declared by BotSeat mobile clients (`requirements.md` 需求 3.3).
pub fn mobile_client_capabilities() -> Vec<String> {
    let mut caps: Vec<String> = MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    caps.push(ENTERPRISE_EXIT_NOTICE_CAPABILITY.to_owned());
    caps.push("parallelTasksV1".to_owned());
    caps
}

/// Build standard space & client headers injected on every outbound request.
pub fn build_space_headers(
    space_kind: MobileSpaceKind,
    platform: &str,
    client_version: &str,
) -> Vec<(String, String)> {
    let client_type = match platform.trim().to_ascii_lowercase().as_str() {
        "ios" => "mobile-ios",
        "android" => "mobile-android",
        _ => "mobile-flutter",
    };
    vec![
        (
            HEADER_SPACE_INTENT.to_owned(),
            space_kind.as_str().to_owned(),
        ),
        (
            HEADER_CLIENT_CAPABILITIES.to_owned(),
            mobile_client_capabilities().join(","),
        ),
        (HEADER_CLIENT_TYPE.to_owned(), client_type.to_owned()),
        (HEADER_CLIENT_VERSION.to_owned(), client_version.to_owned()),
    ]
}

/// Normalize API path (strip `/api/v0` or `/api` prefix and query string) for policy checks.
fn normalize_api_path(path: &str) -> String {
    let no_query = path.split('?').next().unwrap_or(path).trim();
    let trimmed = no_query.trim_start_matches('/');
    let stripped = trimmed
        .strip_prefix("api/v0/")
        .or_else(|| trimmed.strip_prefix("api/"))
        .unwrap_or(trimmed);
    format!("/{}", stripped.trim_end_matches('/'))
}

/// Enforce enterprise per-entry write blocking before any network call is sent (`design.md` §2.3.5).
///
/// Blocks writes to:
/// - AI models & inference providers (`/inference-providers*`, `/inference-custom-providers*`,
///   `/server-settings/inference*`, `/providers*`)
/// - Image generation settings (`/server-settings/image-generation*`, `/image-generation*`)
/// - Enterprise-managed voice model/provider settings (`/server-settings/voice*`)
/// - Web search/fetch providers when policy is `Hidden` or `ReadOnly` (`/server-settings/web-providers*`, `/web-providers*`)
pub fn check_enterprise_write_allowed(
    session: &MobileSpaceSession,
    http_method: &str,
    api_path: &str,
) -> Result<(), MobileError> {
    if session.space_kind == MobileSpaceKind::Personal {
        return Ok(());
    }

    let method = http_method.trim().to_ascii_uppercase();
    let is_write = matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
    if !is_write {
        return Ok(());
    }

    let normalized = normalize_api_path(api_path);
    let core_ctx = SpaceContext::enterprise(
        session.enterprise_id.as_deref().unwrap_or("unknown"),
        session.user_id.as_str(),
        SpacePolicyState::Active,
    );

    let is_model_write = normalized.starts_with("/inference-providers")
        || normalized.starts_with("/inference-custom-providers")
        || normalized.starts_with("/inference-provider-auth-sessions")
        || normalized.starts_with("/server-settings/inference")
        || normalized.starts_with("/providers");

    let is_image_gen_write = normalized.starts_with("/server-settings/image-generation")
        || normalized.starts_with("/image-generation");

    let is_voice_model_write = normalized.starts_with("/server-settings/voice");

    let is_web_provider_write = normalized.starts_with("/server-settings/web-providers")
        || normalized.starts_with("/web-providers");

    if is_model_write || is_image_gen_write || is_voice_model_write {
        let _ = SpacePolicyGuard::check_model_config_write(&core_ctx);
        return Err(MobileError::enterprise_model_locked(&normalized));
    }

    if is_web_provider_write
        && matches!(
            session.model_policy.web_providers_policy,
            WebProvidersPolicy::Hidden | WebProvidersPolicy::ReadOnly
        )
    {
        return Err(MobileError::enterprise_model_locked(&normalized));
    }

    Ok(())
}

/// Fail-Closed state machine for Enterprise space connectivity & policy verification (`design.md` §4.2.4).
/// Never falls back to a personal server or personal model provider.
#[derive(Debug, Clone)]
pub struct EnterpriseFailClosedGuard {
    space_partition_key: String,
    space_kind: MobileSpaceKind,
    enterprise_id: Option<String>,
    user_id: String,
    state: EnterpriseConnectionState,
    model_policy: SpaceModelPolicy,
    last_reason: Option<String>,
}

impl EnterpriseFailClosedGuard {
    pub fn from_session(session: &MobileSpaceSession) -> Self {
        Self {
            space_partition_key: session.space_partition_key.clone(),
            space_kind: session.space_kind,
            enterprise_id: session.enterprise_id.clone(),
            user_id: session.user_id.clone(),
            state: session.connection_state,
            model_policy: session.model_policy.clone(),
            last_reason: None,
        }
    }

    pub fn state(&self) -> EnterpriseConnectionState {
        self.state
    }

    pub fn snapshot(&self) -> SpacePolicySnapshot {
        SpacePolicySnapshot {
            space_partition_key: self.space_partition_key.clone(),
            space_kind: self.space_kind,
            connection_state: self.state,
            model_policy: self.model_policy.clone(),
            reason_code: self.last_reason.clone(),
        }
    }

    /// Evaluate Hub connectivity & policy state. Transitions to `EnterprisePausedOffline` or
    /// `Blocked` without ever falling back to personal space.
    pub fn apply_hub_status(
        &mut self,
        hub_reachable: bool,
        policy_state: SpacePolicyState,
    ) -> Result<SpacePolicySnapshot, MobileError> {
        if self.space_kind == MobileSpaceKind::Personal {
            self.state = EnterpriseConnectionState::EnterpriseOnline;
            self.last_reason = None;
            return Ok(self.snapshot());
        }

        let ctx = SpaceContext::enterprise(
            self.enterprise_id.as_deref().unwrap_or("unknown"),
            self.user_id.as_str(),
            policy_state,
        );
        match SpacePolicyGuard::check_enterprise_hub_ready(&ctx, hub_reachable) {
            Ok(()) => {
                self.state = EnterpriseConnectionState::EnterpriseOnline;
                self.last_reason = None;
                Ok(self.snapshot())
            }
            Err(core_err) => {
                let code = core_err.code().to_owned();
                self.last_reason = Some(code.clone());
                if !hub_reachable || policy_state == SpacePolicyState::PausedUnverified {
                    self.state = EnterpriseConnectionState::EnterprisePausedOffline;
                    Err(MobileError::enterprise_fail_closed(
                        code,
                        Some(core_err.http_status()),
                        true,
                        "企业 Hub 暂不可达或策略未验证，当前任务已暂停，不会回退到个人空间。",
                        "Enterprise Hub is unreachable or unverified; tasks are paused without personal fallback.",
                    ))
                } else {
                    self.state = EnterpriseConnectionState::Blocked;
                    Err(MobileError::enterprise_fail_closed(
                        code,
                        Some(core_err.http_status()),
                        false,
                        "企业空间访问受限或会话已吊销，请重新认证或退出企业空间。",
                        "Enterprise workspace access is restricted or revoked.",
                    ))
                }
            }
        }
    }

    /// Check whether task/message dispatch is currently permitted under Fail-Closed invariant.
    pub fn ensure_dispatch_allowed(&self) -> Result<(), MobileError> {
        if self.space_kind == MobileSpaceKind::Personal {
            return Ok(());
        }
        match self.state {
            EnterpriseConnectionState::EnterpriseOnline => Ok(()),
            EnterpriseConnectionState::EnterprisePausedOffline => {
                Err(MobileError::enterprise_fail_closed(
                    self.last_reason
                        .clone()
                        .unwrap_or_else(|| "hub_unreachable_fail_closed".to_owned()),
                    Some(503),
                    true,
                    "企业连接中断，操作已冻结（Fail-Closed）。",
                    "Enterprise connection paused (fail-closed).",
                ))
            }
            EnterpriseConnectionState::Blocked => Err(MobileError::enterprise_fail_closed(
                self.last_reason
                    .clone()
                    .unwrap_or_else(|| "enterprise_session_revoked".to_owned()),
                Some(403),
                false,
                "企业策略已阻断当前访问。",
                "Enterprise policy blocks this action.",
            )),
            EnterpriseConnectionState::SignedOut | EnterpriseConnectionState::ProbingAndGating => {
                Err(MobileError::auth_required(
                    "企业会话尚未就绪，请先登录。",
                    "Enterprise session is not ready; please sign in.",
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_enterprise_session(web_policy: WebProvidersPolicy) -> MobileSpaceSession {
        MobileSpaceSession {
            space_partition_key: "a".repeat(64),
            server_url: "https://hub.corp.example".to_owned(),
            space_kind: MobileSpaceKind::Enterprise,
            user_id: "emp-1".to_owned(),
            username: Some("alice".to_owned()),
            display_name: Some("Alice".to_owned()),
            enterprise_id: Some("ent-1".to_owned()),
            enterprise_name: Some("Acme Corp".to_owned()),
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy: SpaceModelPolicy::enterprise(web_policy),
            has_token: true,
        }
    }

    fn sample_personal_session() -> MobileSpaceSession {
        MobileSpaceSession {
            space_partition_key: "b".repeat(64),
            server_url: "https://home.botseat.dev".to_owned(),
            space_kind: MobileSpaceKind::Personal,
            user_id: "u-1".to_owned(),
            username: Some("jackson".to_owned()),
            display_name: Some("Jackson".to_owned()),
            enterprise_id: None,
            enterprise_name: None,
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy: SpaceModelPolicy::personal(),
            has_token: true,
        }
    }

    #[test]
    fn enterprise_blocks_all_model_image_voice_and_web_provider_writes() {
        let ent = sample_enterprise_session(WebProvidersPolicy::ReadOnly);

        for (method, path) in [
            ("POST", "/api/v0/inference-providers"),
            ("PATCH", "/api/v0/server-settings/inference"),
            ("DELETE", "/api/v0/inference-providers/p1"),
            ("PUT", "/api/v0/server-settings/image-generation"),
            ("POST", "/api/v0/server-settings/image-generation/test"),
            ("PUT", "/api/v0/server-settings/voice"),
            ("POST", "/api/v0/server-settings/voice/models/actions"),
            ("PATCH", "/api/v0/server-settings/web-providers"),
            ("POST", "/api/v0/web-providers"),
        ] {
            let err = check_enterprise_write_allowed(&ent, method, path)
                .expect_err("enterprise write must be blocked");
            assert_eq!(err.code, "enterprise_model_managed_by_hub");
            assert_eq!(err.http_status, Some(403));
        }

        // Read-only token usage and normal chat writes remain allowed
        assert!(
            check_enterprise_write_allowed(&ent, "GET", "/api/v0/workspace/token-usage").is_ok()
        );
        assert!(
            check_enterprise_write_allowed(&ent, "POST", "/api/v0/channels/ch1/messages").is_ok()
        );

        // Personal space allows all model/image/voice/web writes
        let personal = sample_personal_session();
        assert!(
            check_enterprise_write_allowed(&personal, "PATCH", "/api/v0/server-settings/inference")
                .is_ok()
        );
        assert!(
            check_enterprise_write_allowed(
                &personal,
                "PUT",
                "/api/v0/server-settings/image-generation"
            )
            .is_ok()
        );
        assert!(
            check_enterprise_write_allowed(&personal, "PUT", "/api/v0/server-settings/voice")
                .is_ok()
        );
        assert!(
            check_enterprise_write_allowed(
                &personal,
                "PATCH",
                "/api/v0/server-settings/web-providers"
            )
            .is_ok()
        );
    }

    #[test]
    fn enterprise_fail_closed_transitions_without_personal_fallback() {
        let ent = sample_enterprise_session(WebProvidersPolicy::Hidden);
        let mut guard = EnterpriseFailClosedGuard::from_session(&ent);
        assert!(guard.ensure_dispatch_allowed().is_ok());

        // Hub disconnects -> EnterprisePausedOffline (503 retryable)
        let err = guard
            .apply_hub_status(false, SpacePolicyState::Active)
            .unwrap_err();
        assert_eq!(err.code, "hub_unreachable_fail_closed");
        assert_eq!(err.http_status, Some(503));
        assert!(err.retryable);
        assert_eq!(
            guard.state(),
            EnterpriseConnectionState::EnterprisePausedOffline
        );
        assert!(guard.ensure_dispatch_allowed().is_err());

        // Hub revokes membership -> Blocked (403 non-retryable)
        let err = guard
            .apply_hub_status(true, SpacePolicyState::Revoked)
            .unwrap_err();
        assert_eq!(err.code, "enterprise_session_revoked");
        assert_eq!(err.http_status, Some(403));
        assert!(!err.retryable);
        assert_eq!(guard.state(), EnterpriseConnectionState::Blocked);
        assert!(guard.ensure_dispatch_allowed().is_err());

        // Hub reconnects and re-verifies -> EnterpriseOnline
        let snap = guard
            .apply_hub_status(true, SpacePolicyState::Active)
            .unwrap();
        assert_eq!(
            snap.connection_state,
            EnterpriseConnectionState::EnterpriseOnline
        );
        assert!(guard.ensure_dispatch_allowed().is_ok());
    }

    #[test]
    fn headers_declare_all_mandatory_enterprise_capabilities() {
        let headers = build_space_headers(MobileSpaceKind::Enterprise, "ios", "1.0.0");
        let caps = headers
            .iter()
            .find(|(k, _)| k == HEADER_CLIENT_CAPABILITIES)
            .map(|(_, v)| v.as_str())
            .unwrap();
        for required in [
            "space_isolation_v1",
            "hide_model_settings_v1",
            "enterprise_disconnect_fail_closed_v1",
            "bot_ownership_guard_v1",
            "enterprise_exit_notice_v1",
        ] {
            assert!(caps.contains(required), "missing capability {required}");
        }
    }
}

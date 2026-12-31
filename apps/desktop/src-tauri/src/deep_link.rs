use std::collections::HashMap;
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use url::Url;

use crate::error::{DesktopError, DesktopResult};
use crate::window::{MAIN_WINDOW_LABEL, ensure_main_window, focus_main_window};

pub const DEEP_LINK_OPEN_EVENT: &str = "deep-link:open";

const ALLOWED_SETTINGS_SECTIONS: &[&str] = &[
    "general",
    "appearance",
    "shortcuts",
    "notifications",
    "server",
    "local-services",
    "remote-access",
    "updates",
    "about",
];

const ALLOWED_SETTINGS_PANELS: &[&str] = &["logs", "resources", "proxy", "deploy"];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "route"
)]
pub enum DeepLinkRoute {
    Settings {
        section: String,
        panel: Option<String>,
    },
    Chat {
        channel_id: Option<String>,
        message_id: Option<String>,
    },
    Outcomes {
        outcome_id: Option<String>,
    },
    OAuthCallback {
        flow_id: Option<String>,
        code: Option<String>,
        state: Option<String>,
        error: Option<String>,
        error_description: Option<String>,
        iss: Option<String>,
    },
    EnterpriseConnect {
        hub_url: String,
        enterprise_slug: Option<String>,
        enterprise_name: Option<String>,
    },
}

/// Buffers a cold-start deep link so the main renderer never misses events fired before
/// React mounts its `deep-link:open` listener.
#[derive(Default)]
pub struct DeepLinkState {
    pending: Mutex<Option<DeepLinkRoute>>,
}

impl DeepLinkState {
    pub fn store_pending(&self, route: DeepLinkRoute) {
        if let Ok(mut g) = self.pending.lock() {
            *g = Some(route);
        }
    }

    pub fn take_pending(&self) -> Option<DeepLinkRoute> {
        self.pending.lock().ok().and_then(|mut g| g.take())
    }
}

fn is_safe_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !value.contains("..")
}

/// Strictly validates and parses `botseat://app/v1/...` deep links against an explicit allowlist.
pub fn parse_deep_link(raw_url: &str) -> DesktopResult<DeepLinkRoute> {
    let trimmed = raw_url.trim();
    let max_len = if trimmed.starts_with("botseat://app/v1/oauth/callback") {
        16_384
    } else {
        2048
    };
    if trimmed.len() > max_len || trimmed.chars().any(|c| c.is_control()) {
        return Err(DesktopError::new(
            "INVALID_DEEP_LINK",
            "Deep link contains invalid control characters or exceeds length limit",
        ));
    }

    let parsed = Url::parse(trimmed)
        .map_err(|e| DesktopError::new("INVALID_DEEP_LINK", format!("Malformed deep link: {e}")))?;

    if parsed.scheme() != "botseat" || parsed.host_str() != Some("app") {
        return Err(DesktopError::new(
            "INVALID_DEEP_LINK",
            "Only botseat://app/v1/... deep links are permitted",
        ));
    }

    let mut param_counts: HashMap<String, usize> = HashMap::new();
    let mut params: HashMap<String, String> = HashMap::new();
    for (k, v) in parsed.query_pairs() {
        let key = k.into_owned();
        *param_counts.entry(key.clone()).or_insert(0) += 1;
        params.insert(key, v.into_owned());
    }

    match parsed.path() {
        "/v1/settings" => {
            let section = params
                .get("id")
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| "general".to_string());
            if !ALLOWED_SETTINGS_SECTIONS.contains(&section.as_str()) {
                return Err(DesktopError::new(
                    "INVALID_DEEP_LINK",
                    format!("Unsupported settings deep link section '{section}'"),
                ));
            }
            let panel = match params.get("panel") {
                Some(p) => {
                    let norm = p.trim().to_ascii_lowercase();
                    if !ALLOWED_SETTINGS_PANELS.contains(&norm.as_str()) {
                        return Err(DesktopError::new(
                            "INVALID_DEEP_LINK",
                            format!("Unsupported settings panel '{norm}'"),
                        ));
                    }
                    Some(norm)
                }
                None => None,
            };
            Ok(DeepLinkRoute::Settings { section, panel })
        }
        "/v1/chat" => {
            let channel_id = params.get("channelId").cloned();
            let message_id = params.get("messageId").cloned();
            if let Some(ref cid) = channel_id {
                if !is_safe_identifier(cid) {
                    return Err(DesktopError::new("INVALID_DEEP_LINK", "Invalid channelId"));
                }
            }
            if let Some(ref mid) = message_id {
                if !is_safe_identifier(mid) {
                    return Err(DesktopError::new("INVALID_DEEP_LINK", "Invalid messageId"));
                }
            }
            Ok(DeepLinkRoute::Chat {
                channel_id,
                message_id,
            })
        }
        "/v1/outcomes" => {
            let outcome_id = params.get("id").cloned();
            if let Some(ref oid) = outcome_id {
                if !is_safe_identifier(oid) {
                    return Err(DesktopError::new("INVALID_DEEP_LINK", "Invalid outcome id"));
                }
            }
            Ok(DeepLinkRoute::Outcomes { outcome_id })
        }
        "/v1/oauth/callback" => {
            if [
                "flowId",
                "code",
                "state",
                "error",
                "error_description",
                "iss",
            ]
            .iter()
            .any(|k| param_counts.get(*k).copied().unwrap_or(0) > 1)
            {
                return Err(DesktopError::new(
                    "INVALID_DEEP_LINK",
                    "Duplicate OAuth callback query parameters are not permitted",
                ));
            }
            let flow_id = params
                .get("flowId")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(ref fid) = flow_id {
                if !is_safe_identifier(fid) {
                    return Err(DesktopError::new("INVALID_DEEP_LINK", "Invalid flowId"));
                }
            }
            let state = params
                .get("state")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let code = params
                .get("code")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let error = params
                .get("error")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let error_description = params
                .get("error_description")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let iss = params
                .get("iss")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if state.is_none()
                || code.is_some() == error.is_some()
                || state.as_ref().is_some_and(|s| s.len() > 4096)
                || code.as_ref().is_some_and(|c| c.len() > 8192)
                || error.as_ref().is_some_and(|e| e.len() > 1000)
                || error_description.as_ref().is_some_and(|d| d.len() > 1000)
                || iss.as_ref().is_some_and(|i| i.len() > 2000)
            {
                return Err(DesktopError::new(
                    "INVALID_DEEP_LINK",
                    "OAuth callback deep link must contain state and either code or error",
                ));
            }
            Ok(DeepLinkRoute::OAuthCallback {
                flow_id,
                code,
                state,
                error,
                error_description,
                iss,
            })
        }
        "/v1/enterprise/connect" => {
            let raw_hub = params
                .get("hubUrl")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DesktopError::new(
                        "INVALID_DEEP_LINK",
                        "Enterprise connect deep link requires a hubUrl parameter",
                    )
                })?;
            if raw_hub.len() > 512 {
                return Err(DesktopError::new(
                    "INVALID_DEEP_LINK",
                    "Enterprise hubUrl exceeds length limit",
                ));
            }
            let parsed_hub = Url::parse(raw_hub).map_err(|e| {
                DesktopError::new("INVALID_DEEP_LINK", format!("Malformed hubUrl: {e}"))
            })?;
            if !matches!(parsed_hub.scheme(), "http" | "https") || parsed_hub.host_str().is_none() {
                return Err(DesktopError::new(
                    "INVALID_DEEP_LINK",
                    "Enterprise hubUrl must use http:// or https:// with a valid host",
                ));
            }
            if !parsed_hub.username().is_empty() || parsed_hub.password().is_some() {
                return Err(DesktopError::new(
                    "INVALID_DEEP_LINK",
                    "Enterprise hubUrl must not contain embedded credentials",
                ));
            }
            let hub_url = raw_hub.trim_end_matches('/').to_string();

            let enterprise_slug = params
                .get("enterpriseSlug")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(ref slug) = enterprise_slug {
                if !is_safe_identifier(slug) {
                    return Err(DesktopError::new(
                        "INVALID_DEEP_LINK",
                        "Invalid enterpriseSlug",
                    ));
                }
            }
            let enterprise_name = params
                .get("enterpriseName")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(ref name) = enterprise_name {
                if name.len() > 120 || name.chars().any(|c| c.is_control()) {
                    return Err(DesktopError::new(
                        "INVALID_DEEP_LINK",
                        "Invalid enterpriseName",
                    ));
                }
            }

            Ok(DeepLinkRoute::EnterpriseConnect {
                hub_url,
                enterprise_slug,
                enterprise_name,
            })
        }
        other => Err(DesktopError::new(
            "INVALID_DEEP_LINK",
            format!("Deep link route '{other}' is not allowlisted"),
        )),
    }
}

/// Stores a cold-start deep link so React can drain it once mounted via `deep_link_take_pending`.
pub fn buffer_cold_start_deep_link(app: &AppHandle, raw_url: &str) -> DesktopResult<DeepLinkRoute> {
    let route = parse_deep_link(raw_url)?;
    if let Some(state) = app.try_state::<DeepLinkState>() {
        state.store_pending(route.clone());
    }
    Ok(route)
}

/// Validates and dispatches a live runtime deep link strictly to the `main` window without
/// re-buffering into cold-start pending state (prevents duplicate replay on remount).
/// When an `OAuthCallback` deep link matches an active `DesktopPluginOAuth` flow, it resolves
/// that flow directly (emitting `plugin-oauth:result`) and suppresses redundant `deep-link:open`.
pub fn dispatch_deep_link(app: &AppHandle, raw_url: &str) -> DesktopResult<DeepLinkRoute> {
    let route = parse_deep_link(raw_url)?;
    focus_main_window(app);
    if let DeepLinkRoute::OAuthCallback {
        ref flow_id,
        ref code,
        ref state,
        ref error,
        ref error_description,
        ref iss,
    } = route
    {
        if let (Some(oauth), Some(st)) = (
            app.try_state::<crate::plugin_oauth::DesktopPluginOAuth>(),
            state.as_ref(),
        ) {
            let consumed =
                oauth.complete_from_deep_link(crate::plugin_oauth::DeepLinkOAuthDelivery {
                    flow_id: flow_id.clone(),
                    state: st.clone(),
                    code: code.clone(),
                    error: error.clone(),
                    error_description: error_description.clone(),
                    iss: iss.clone(),
                });
            if consumed {
                return Ok(route);
            }
        }
    }
    let _ = app.emit_to(MAIN_WINDOW_LABEL, DEEP_LINK_OPEN_EVENT, &route);
    Ok(route)
}

#[tauri::command]
pub fn deep_link_take_pending(
    window: WebviewWindow,
    state: State<'_, DeepLinkState>,
) -> DesktopResult<Option<DeepLinkRoute>> {
    ensure_main_window(&window, "deep_link_take_pending")?;
    Ok(state.take_pending())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_allowlisted_routes_and_serializes_camel_case_fields() {
        let chat =
            parse_deep_link("botseat://app/v1/chat?channelId=ch_01&messageId=msg-9").unwrap();
        let json = serde_json::to_value(&chat).unwrap();
        assert_eq!(json["route"], "chat");
        assert_eq!(json["channelId"], "ch_01");
        assert_eq!(json["messageId"], "msg-9");
        assert!(json.get("channel_id").is_none());

        assert_eq!(
            parse_deep_link("botseat://app/v1/settings?id=local-services&panel=logs").unwrap(),
            DeepLinkRoute::Settings {
                section: "local-services".into(),
                panel: Some("logs".into()),
            }
        );
    }

    #[test]
    fn rejects_non_allowlisted_and_malicious_deep_links() {
        for bad in [
            "https://evil.example/v1/settings",
            "botseat://other/v1/settings",
            "botseat://app/v2/settings",
            "botseat://app/v1/exec?cmd=rm",
            "botseat://app/v1/settings?id=../../etc/passwd",
            "botseat://app/v1/chat?channelId=../../secret",
            "botseat://app/v1/settings\r\nInjected",
            "botseat://app/v1/oauth/callback?state=s1",
            "botseat://app/v1/oauth/callback?state=s1&code=c1&error=access_denied",
            "botseat://app/v1/oauth/callback?state=s1&code=c1&code=c2",
            "botseat://app/v1/enterprise/connect",
            "botseat://app/v1/enterprise/connect?hubUrl=javascript:alert(1)",
            "botseat://app/v1/enterprise/connect?hubUrl=https://user:pass@hub.acme.local",
            "botseat://app/v1/enterprise/connect?hubUrl=https://hub.acme.local&enterpriseSlug=../bad",
        ] {
            let err = parse_deep_link(bad).unwrap_err();
            assert_eq!(err.code, "INVALID_DEEP_LINK");
        }
    }

    #[test]
    fn parses_valid_oauth_callback_deep_link() {
        let parsed = parse_deep_link(
            "botseat://app/v1/oauth/callback?code=abc123&state=state_0123456789abcdef&iss=https%3A%2F%2Fauth.example",
        )
        .unwrap();
        assert_eq!(
            parsed,
            DeepLinkRoute::OAuthCallback {
                flow_id: None,
                code: Some("abc123".into()),
                state: Some("state_0123456789abcdef".into()),
                error: None,
                error_description: None,
                iss: Some("https://auth.example".into()),
            }
        );
    }

    #[test]
    fn parses_valid_enterprise_connect_deep_link() {
        let parsed = parse_deep_link(
            "botseat://app/v1/enterprise/connect?hubUrl=https%3A%2F%2Fhub.acme.local%2F&enterpriseSlug=acme&enterpriseName=%E6%98%9F%E8%BE%B0%E7%A7%91%E6%8A%80",
        )
        .unwrap();
        assert_eq!(
            parsed,
            DeepLinkRoute::EnterpriseConnect {
                hub_url: "https://hub.acme.local".into(),
                enterprise_slug: Some("acme".into()),
                enterprise_name: Some("星辰科技".into()),
            }
        );
        let json = serde_json::to_value(&parsed).unwrap();
        assert_eq!(json["route"], "enterpriseConnect");
        assert_eq!(json["hubUrl"], "https://hub.acme.local");
        assert_eq!(json["enterpriseSlug"], "acme");
        assert_eq!(json["enterpriseName"], "星辰科技");
    }
}

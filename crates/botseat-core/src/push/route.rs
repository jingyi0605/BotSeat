//! Server-wide push route settings (`system_settings` namespace `push_route`).

use serde::{Deserialize, Serialize};

use crate::enums::{PushProvider, PushRouteMode};
use crate::push::relay::OFFICIAL_PUSH_RELAY_URL;

/// `managedBy` value used when the Hub controls the route of an enterprise instance.
pub const PUSH_ROUTE_MANAGED_BY_ENTERPRISE: &str = "enterprise";
/// `termsAcceptedBy` value for enterprise routes accepted by the enterprise admin in the Hub.
pub const PUSH_ROUTE_ENTERPRISE_ADMIN: &str = "enterprise-admin";

/// Persisted push route. Missing settings mean [`PushRouteMode::LocalOnly`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushRouteSettings {
    pub mode: PushRouteMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_token_enc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms_accepted_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms_accepted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms_accepted_by: Option<String>,
    #[serde(default)]
    pub terms_outdated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_by: Option<String>,
}

impl Default for PushRouteSettings {
    fn default() -> Self {
        Self {
            mode: PushRouteMode::LocalOnly,
            relay_url: None,
            instance_id: None,
            instance_token_enc: None,
            terms_accepted_version: None,
            terms_accepted_at: None,
            terms_accepted_by: None,
            terms_outdated: false,
            managed_by: None,
        }
    }
}

impl PushRouteSettings {
    /// Parse a stored JSON value; malformed values fall back to the local-only default.
    pub fn from_value(value: Option<&serde_json::Value>) -> Self {
        value
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    /// Relay URL in effect: stored value, else env override, else the official relay.
    pub fn effective_relay_url(&self, env_override: Option<&str>) -> String {
        resolve_relay_url(self.relay_url.as_deref(), env_override)
    }

    /// Whether the route targets the official BotSeat relay: no explicit URL (official default,
    /// possibly replaced by the `BOTSEAT_PUSH_RELAY_URL` staging override) or the official URL.
    /// The official relay always requires terms consent.
    pub fn uses_official_relay(&self) -> bool {
        self.relay_url.as_deref().is_none_or(is_official_relay_url)
    }

    pub fn is_managed_by_enterprise(&self) -> bool {
        self.managed_by.as_deref() == Some(PUSH_ROUTE_MANAGED_BY_ENTERPRISE)
    }

    /// Whether APNs/FCM devices may receive pushes under this route.
    pub fn vendor_delivery_enabled(&self) -> bool {
        match self.mode {
            PushRouteMode::LocalOnly => false,
            PushRouteMode::Relay => !self.terms_outdated,
            PushRouteMode::Direct => true,
        }
    }

    /// Whether a device on `provider` is reachable under this route.
    pub fn allows_provider(&self, provider: PushProvider) -> bool {
        !provider.needs_vendor_route() || self.vendor_delivery_enabled()
    }
}

/// Resolve a relay URL: explicit value, else env override, else the official relay.
pub fn resolve_relay_url(explicit: Option<&str>, env_override: Option<&str>) -> String {
    explicit
        .or(env_override)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(OFFICIAL_PUSH_RELAY_URL)
        .trim_end_matches('/')
        .to_owned()
}

/// Whether `url` points at the official BotSeat relay (which requires terms consent).
pub fn is_official_relay_url(url: &str) -> bool {
    url.trim().trim_end_matches('/') == OFFICIAL_PUSH_RELAY_URL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_local_only_and_blocks_vendor_channels() {
        let route = PushRouteSettings::from_value(None);
        assert_eq!(route.mode, PushRouteMode::LocalOnly);
        assert!(!route.allows_provider(PushProvider::Apns));
        assert!(!route.allows_provider(PushProvider::Fcm));
        assert!(route.allows_provider(PushProvider::UnifiedPush));
        assert!(route.allows_provider(PushProvider::LocalStream));
    }

    #[test]
    fn terms_outdated_pauses_relay_only() {
        let mut route = PushRouteSettings {
            mode: PushRouteMode::Relay,
            ..PushRouteSettings::default()
        };
        assert!(route.allows_provider(PushProvider::Fcm));
        route.terms_outdated = true;
        assert!(!route.allows_provider(PushProvider::Fcm));
        route.mode = PushRouteMode::Direct;
        assert!(route.allows_provider(PushProvider::Fcm));
    }

    #[test]
    fn official_relay_detection_ignores_staging_override() {
        let mut route = PushRouteSettings::default();
        assert!(route.uses_official_relay());
        route.relay_url = Some(format!("{OFFICIAL_PUSH_RELAY_URL}/"));
        assert!(route.uses_official_relay());
        route.relay_url = Some("https://relay.example.com".into());
        assert!(!route.uses_official_relay());
    }

    #[test]
    fn relay_url_resolution() {
        assert_eq!(resolve_relay_url(None, None), OFFICIAL_PUSH_RELAY_URL);
        assert_eq!(
            resolve_relay_url(None, Some("https://relay.example.com/")),
            "https://relay.example.com"
        );
        assert_eq!(
            resolve_relay_url(Some("https://a.example"), Some("https://b.example")),
            "https://a.example"
        );
        assert!(is_official_relay_url("https://push.botseat.cc/"));
        assert!(!is_official_relay_url("https://relay.example.com"));
    }

    #[test]
    fn parses_stored_camel_case() {
        let v = serde_json::json!({"mode":"relay","termsAcceptedVersion":1,"termsOutdated":true});
        let route = PushRouteSettings::from_value(Some(&v));
        assert_eq!(route.mode, PushRouteMode::Relay);
        assert_eq!(route.terms_accepted_version, Some(1));
        assert!(route.terms_outdated);
    }
}

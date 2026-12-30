//! Push relay wire protocol v1 shared by `botseat-worker` and mirrored by the
//! `services/push-relay` Cloudflare Worker. See `specs/014.1-*/design.md` §3.3.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Official BotSeat push relay base URL.
pub const OFFICIAL_PUSH_RELAY_URL: &str = "https://push.botseat.cc";
/// Env var that overrides the relay URL (treated as a custom relay, no terms consent needed).
pub const PUSH_RELAY_URL_ENV: &str = "BOTSEAT_PUSH_RELAY_URL";
/// Reason returned by the relay when the instance accepted an outdated terms version.
pub const RELAY_REASON_TERMS_OUTDATED: &str = "terms_outdated";
/// iOS localized alert key shown when the Notification Service Extension cannot decrypt.
pub const APNS_GENERIC_LOC_KEY: &str = "PUSH_GENERIC_BODY";
/// Official iOS app bundle id / APNs topic.
pub const OFFICIAL_APNS_TOPIC: &str = "dev.botseat.mobile";

/// `GET /v1/terms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayTermsInfo {
    pub version: u32,
    pub min_version: u32,
    /// Locale (`zh-CN`, `en-US`) to plain-text summary.
    #[serde(default)]
    pub summary: BTreeMap<String, String>,
    pub terms_url: String,
    pub privacy_url: String,
}

/// `POST /v1/instances` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayRegisterRequest {
    pub accepted_terms_version: u32,
    pub client: String,
    pub version: String,
}

/// `POST /v1/instances` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayRegisterResponse {
    pub instance_id: String,
    pub instance_token: String,
}

/// Upstream provider addressed by a relay push.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayPushProvider {
    Apns,
    Fcm,
}

/// `POST /v1/push` request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayPushRequest {
    pub provider: RelayPushProvider,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_environment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_push_type: Option<String>,
    /// `high` / `normal`.
    pub priority: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapse_id: Option<String>,
    pub ttl_seconds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_payload: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fcm_data: Option<BTreeMap<String, String>>,
}

/// Relay delivery classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayPushResult {
    Delivered,
    InvalidToken,
    Retry,
    Rejected,
}

/// `POST /v1/push` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayPushResponse {
    pub result: RelayPushResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
}

impl RelayPushResponse {
    pub fn is_terms_outdated(&self) -> bool {
        self.reason.as_deref() == Some(RELAY_REASON_TERMS_OUTDATED)
    }
}

/// `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayHealth {
    pub ok: bool,
    pub apns: bool,
    pub fcm: bool,
    pub terms_version: u32,
    pub version: String,
}

/// Encrypted envelope reference embedded in vendor payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeRef<'a> {
    pub scope: &'a str,
    pub key_version: u32,
    pub enc: &'a str,
}

/// Build the APNs payload carrying an encrypted envelope (`mutable-content` so the
/// Notification Service Extension can decrypt; generic alert as fallback).
pub fn apns_envelope_payload(
    envelope: &EnvelopeRef<'_>,
    badge: Option<i64>,
    thread_id: Option<&str>,
) -> serde_json::Value {
    let mut aps = serde_json::json!({
        "alert": { "loc-key": APNS_GENERIC_LOC_KEY },
        "mutable-content": 1,
        "sound": "default",
    });
    if let Some(badge) = badge {
        aps["badge"] = serde_json::json!(badge);
    }
    if let Some(thread_id) = thread_id {
        aps["thread-id"] = serde_json::json!(thread_id);
    }
    serde_json::json!({
        "aps": aps,
        "bs": {
            "v": crate::push::envelope::PUSH_ENVELOPE_VERSION,
            "sc": envelope.scope,
            "kv": envelope.key_version,
            "enc": envelope.enc,
        }
    })
}

/// Build the FCM data map carrying an encrypted envelope.
pub fn fcm_envelope_data(envelope: &EnvelopeRef<'_>) -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "bs_v".to_owned(),
            crate::push::envelope::PUSH_ENVELOPE_VERSION.to_string(),
        ),
        ("bs_sc".to_owned(), envelope.scope.to_owned()),
        ("bs_kv".to_owned(), envelope.key_version.to_string()),
        ("bs_enc".to_owned(), envelope.enc.to_owned()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_request_serializes_camel_case() {
        let req = RelayPushRequest {
            provider: RelayPushProvider::Fcm,
            token: "t".into(),
            apns_environment: None,
            apns_topic: None,
            apns_push_type: None,
            priority: "high".into(),
            collapse_id: None,
            ttl_seconds: 86400,
            apns_payload: None,
            fcm_data: Some(fcm_envelope_data(&EnvelopeRef {
                scope: "s",
                key_version: 1,
                enc: "e",
            })),
        };
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["provider"], "fcm");
        assert_eq!(json["ttlSeconds"], 86400);
        assert_eq!(json["fcmData"]["bs_enc"], "e");
        assert!(json.get("apnsPayload").is_none());
    }

    #[test]
    fn push_response_parses_terms_outdated() {
        let resp: RelayPushResponse =
            serde_json::from_str(r#"{"result":"rejected","reason":"terms_outdated"}"#).unwrap();
        assert_eq!(resp.result, RelayPushResult::Rejected);
        assert!(resp.is_terms_outdated());
    }
}

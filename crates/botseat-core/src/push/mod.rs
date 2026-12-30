//! Mobile push contracts: encrypted envelope and relay wire protocol (Spec 014.1).

pub mod envelope;
pub mod relay;
pub mod route;

pub use envelope::{
    PUSH_ENVELOPE_VERSION, PUSH_MAX_BODY_BYTES, PUSH_MAX_TITLE_BYTES, PUSH_NONCE_LEN,
    PUSH_PAYLOAD_KEY_LEN, PushEnvelopeError, PushEnvelopePlain, envelope_aad, open, seal,
    truncate_utf8,
};
pub use relay::{
    APNS_GENERIC_LOC_KEY, EnvelopeRef, OFFICIAL_APNS_TOPIC, OFFICIAL_PUSH_RELAY_URL,
    PUSH_RELAY_URL_ENV, RELAY_REASON_TERMS_OUTDATED, RelayHealth, RelayPushProvider,
    RelayPushRequest, RelayPushResponse, RelayPushResult, RelayRegisterRequest,
    RelayRegisterResponse, RelayTermsInfo, apns_envelope_payload, fcm_envelope_data,
};
pub use route::{
    PUSH_ROUTE_ENTERPRISE_ADMIN, PUSH_ROUTE_MANAGED_BY_ENTERPRISE, PushRouteSettings,
    is_official_relay_url, resolve_relay_url,
};

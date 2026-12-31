//! Canonical single-prefix HTTP headers and environment variable names for BotSeat ↔ Hub.

/// Canonical header prefix for Hub Ed25519 reverse-proxy authentication.
pub const HUB_PROXY_HEADER_PREFIX: &str = "x-botseat-hub";

/// Base64URL-encoded JSON payload of `HubProxyContext`.
pub const HEADER_HUB_CONTEXT: &str = "x-botseat-hub-context";
/// Base64URL-encoded Ed25519 signature over the raw bytes of `x-botseat-hub-context`.
pub const HEADER_HUB_SIGNATURE: &str = "x-botseat-hub-signature";
/// Key identifier used for smooth Hub signing public key rotation.
pub const HEADER_HUB_KEY_ID: &str = "x-botseat-hub-key-id";

/// Comma-separated client capability declaration enforced via HTTP `426`.
pub const HEADER_CLIENT_CAPABILITIES: &str = "x-botseat-client-capabilities";
/// Client platform identifier declared by client apps (`desktop` | `web` | `mobile` | `admin_web`).
pub const HEADER_CLIENT_TYPE: &str = "x-botseat-client-type";
/// Client semantic version declared by client apps.
pub const HEADER_CLIENT_VERSION: &str = "x-botseat-client-version";
/// Monotonic enterprise policy revision hint returned by Hub responses.
pub const HEADER_POLICY_REVISION: &str = "x-botseat-policy-revision";
/// Auxiliary enterprise identifier header checked for consistency with signed proxy context.
pub const HEADER_ENTERPRISE_ID: &str = "x-botseat-enterprise-id";
/// Auxiliary member identifier header checked for consistency with signed proxy context.
pub const HEADER_MEMBER_ID: &str = "x-botseat-member-id";
/// Positive integer bot ownership epoch header (`409 ownership_epoch_stale` on mismatch).
pub const HEADER_OWNERSHIP_EPOCH: &str = "x-botseat-ownership-epoch";
/// Employee instance identifier forwarded by an employee instance to Hub (`Hub Spec 014`).
pub const HEADER_INSTANCE_ID: &str = "x-botseat-instance-id";
/// Bot identifier forwarded by an employee instance to Hub (`Hub Spec 014`).
pub const HEADER_BOT_ID: &str = "x-botseat-bot-id";
/// Project space identifier forwarded to Hub model gateway for usage attribution & budget checks (`Hub Spec 014`).
pub const HEADER_PROJECT_ID: &str = "x-botseat-project-id";
/// URL-encoded filename header for project knowledge raw-body uploads (`Hub Spec 015`).
pub const HEADER_FILE_NAME: &str = "x-botseat-file-name";

/// Instance-level internal authentication token (`Employee Instance → Hub`).
pub const HEADER_HUB_INTERNAL_TOKEN: &str = "x-hub-internal-token";
/// Short-lived execution lease issued by Hub for enterprise model/web invocations.
pub const HEADER_HUB_EXECUTION_LEASE: &str = "x-hub-execution-lease";
/// Enterprise capability slot identifier forwarded to Hub model gateway.
pub const HEADER_CAPABILITY_SLOT: &str = "x-botseat-capability-slot";
/// Idempotency invocation identifier forwarded to Hub model gateway.
pub const HEADER_INVOCATION_ID: &str = "x-botseat-invocation-id";

// Canonical single-prefix environment variables (`Spec 011` §1)
pub const ENV_SERVER_KIND: &str = "BOTSEAT_SERVER_KIND";
pub const ENV_DB_MODE: &str = "BOTSEAT_DB_MODE";
pub const ENV_HUB_URL: &str = "BOTSEAT_HUB_URL";
pub const ENV_ENTERPRISE_ID: &str = "BOTSEAT_ENTERPRISE_ID";
pub const ENV_ENTERPRISE_NAME: &str = "BOTSEAT_ENTERPRISE_NAME";
pub const ENV_INSTANCE_ID: &str = "BOTSEAT_INSTANCE_ID";
pub const ENV_HUB_INSTANCE_TOKEN: &str = "BOTSEAT_HUB_INSTANCE_TOKEN";
pub const ENV_HUB_PUBLIC_KEY_PEM: &str = "BOTSEAT_HUB_PUBLIC_KEY_PEM";
pub const ENV_ENTERPRISE_OWNER_USER_ID: &str = "BOTSEAT_ENTERPRISE_OWNER_USER_ID";
pub const ENV_CONTROL_TOKEN: &str = "BOTSEAT_CONTROL_TOKEN";
pub const ENV_PUBLIC_URL: &str = "BOTSEAT_PUBLIC_URL";
pub const ENV_ENTERPRISE_PLUGIN_POLICY_TTL_MS: &str = "BOTSEAT_ENTERPRISE_PLUGIN_POLICY_TTL_MS";
pub const ENV_ENTERPRISE_SENSITIVE_TERMS: &str = "BOTSEAT_ENTERPRISE_SENSITIVE_TERMS";

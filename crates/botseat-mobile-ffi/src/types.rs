//! FFI-facing data transfer objects (`design.md` §3.3 & `screen-and-ffi-contract.md` §2).

use serde::{Deserialize, Serialize};

/// Mobile space kind mirrored from `botseat_core::enums::SpaceType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileSpaceKind {
    Personal,
    Enterprise,
}

impl MobileSpaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Enterprise => "enterprise",
        }
    }

    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "personal" => Some(Self::Personal),
            "enterprise" => Some(Self::Enterprise),
            _ => None,
        }
    }

    pub fn to_core(self) -> botseat_core::enums::SpaceType {
        match self {
            Self::Personal => botseat_core::enums::SpaceType::Personal,
            Self::Enterprise => botseat_core::enums::SpaceType::Enterprise,
        }
    }
}

/// Enterprise space connection & fail-closed state (`design.md` §4.2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnterpriseConnectionState {
    SignedOut,
    ProbingAndGating,
    Blocked,
    EnterpriseOnline,
    EnterprisePausedOffline,
}

/// Web providers access mode in enterprise spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebProvidersPolicy {
    Editable,
    ReadOnly,
    Hidden,
}

/// Per-entry model governance policy enforced by both UI and Rust Core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceModelPolicy {
    pub hide_model_settings: bool,
    pub can_edit_models: bool,
    pub can_edit_image_gen: bool,
    pub hide_voice_model_config: bool,
    pub web_providers_policy: WebProvidersPolicy,
    pub readonly_token_usage: bool,
}

impl SpaceModelPolicy {
    pub fn personal() -> Self {
        Self {
            hide_model_settings: false,
            can_edit_models: true,
            can_edit_image_gen: true,
            hide_voice_model_config: false,
            web_providers_policy: WebProvidersPolicy::Editable,
            readonly_token_usage: false,
        }
    }

    pub fn enterprise(web_providers_policy: WebProvidersPolicy) -> Self {
        let effective_web = match web_providers_policy {
            WebProvidersPolicy::Editable => WebProvidersPolicy::ReadOnly,
            other => other,
        };
        Self {
            hide_model_settings: true,
            can_edit_models: false,
            can_edit_image_gen: false,
            hide_voice_model_config: true,
            web_providers_policy: effective_web,
            readonly_token_usage: true,
        }
    }
}

/// Startup configuration passed from Flutter (`main.dart`) after reading hardware master key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MobileInitConfig {
    /// Application private data directory (contains `spaces/<partition_key>/`).
    pub data_dir: String,
    /// 32-byte hardware-wrapped master key retrieved from iOS Keychain / Android Keystore.
    pub master_key: Vec<u8>,
    /// Platform identifier: `"ios"`, `"android"`, or `"macos"` (for desktop harness tests).
    pub platform: String,
    /// App semantic version sent in `X-BotSeat-Client-Version`.
    pub client_version: String,
    /// Raw hardware identifier used to derive stable `machine_id` if no legacy ID exists.
    pub raw_hardware_id: Option<String>,
}

/// Handshake confirmation returned immediately by `mobile_init` / `mobile_handshake`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileHandshake {
    pub core_version: String,
    pub protocol_version: u32,
    pub platform: String,
    pub machine_id: Option<String>,
    pub active_space_partition_key: Option<String>,
}

/// Heartbeat event emitted over `StreamSink` to verify live FFI streaming in Stage 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatEvent {
    pub seq: u64,
    pub timestamp_ms: i64,
    pub core_version: String,
}

/// Space & authenticated session metadata stored per partition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileSpaceSession {
    pub space_partition_key: String,
    pub server_url: String,
    pub space_kind: MobileSpaceKind,
    pub user_id: String,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub enterprise_id: Option<String>,
    pub enterprise_name: Option<String>,
    pub connection_state: EnterpriseConnectionState,
    pub model_policy: SpaceModelPolicy,
    pub has_token: bool,
}

/// HTTP header name/value pair handed to native background code.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeHeader {
    pub name: String,
    pub value: String,
}

/// Credentials for native background push code (Android keep-connection service, FCM /
/// UnifiedPush re-registration) that must call the active space's server without Flutter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativePushCredentials {
    pub server_url: String,
    pub token: String,
    /// Space intent / client capability headers required by the server (excluding auth).
    pub headers: Vec<NativeHeader>,
}

/// Sign-in request for `POST /api/v0/auth/login`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignInRequest {
    pub server_url: String,
    pub username: String,
    pub password: String,
    pub space_kind: MobileSpaceKind,
    pub enterprise_id: Option<String>,
    pub enterprise_name: Option<String>,
}

/// Local attachment metadata attached to a draft or outbox entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalAttachmentRef {
    pub staged_id: Option<String>,
    pub sha256: Option<String>,
    pub file_name: String,
    pub mime_type: String,
    pub byte_size: i64,
}

/// Per-channel persisted draft payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPayload {
    pub text: String,
    pub attachments: Vec<LocalAttachmentRef>,
    pub reply_to_message_id: Option<String>,
    pub is_fork: bool,
    pub updated_at_ms: i64,
    pub extra_json: Option<String>,
}

/// Monotonic lifecycle of a durable outbox message (`design.md` §3.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    Pending,
    Uploading,
    Sending,
    FailedRetryable,
    FailedTerminal,
    Reconciled,
}

/// Durable offline outbox item persisted per space partition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxMessageEntry {
    pub client_id: String,
    pub space_id: String,
    pub channel_id: String,
    pub content: String,
    pub attachment_refs: Vec<LocalAttachmentRef>,
    pub reply_to_message_id: Option<String>,
    pub status: OutboxStatus,
    pub delivery_unconfirmed: bool,
    pub uploaded_file_ids_json: Option<String>,
    pub draft_key: Option<String>,
    pub failure_reason: Option<String>,
    pub server_message_id: Option<String>,
    pub server_sequence: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Request to optimistically enqueue and send a user message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMessageRequest {
    pub channel_id: String,
    pub content: String,
    pub attachment_refs: Vec<LocalAttachmentRef>,
    pub reply_to_message_id: Option<String>,
    /// Optional explicit client ID (tests/re-sends); auto-generates UUIDv7 when omitted.
    pub client_id: Option<String>,
}

/// Synchronization engine state (`design.md` §4.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    HydratingCache,
    Bootstrapping,
    StreamingSse,
    LongPollingFallback,
    OfflineCached,
    AuthRequired,
}

/// Lightweight summary returned from `GET /api/v0/client-bootstrap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootstrapSnapshot {
    pub space_partition_key: String,
    pub cursor: i64,
    pub user_id: String,
    pub username: Option<String>,
    pub space_kind: MobileSpaceKind,
    pub enterprise_id: Option<String>,
    pub enterprise_name: Option<String>,
    pub bot_count: u32,
    pub channel_count: u32,
    pub channels: Vec<ChannelSummary>,
    pub raw_json: String,
}

/// Minimal channel descriptor extracted from bootstrap for Stage 1 harness & directory hydration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSummary {
    pub id: String,
    pub name: String,
    pub kind: String,
}

/// Event pushed over `subscribe_projections`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionDelta {
    pub sync_state: SyncState,
    pub cursor: i64,
    pub topic: String,
    pub entity_id: Option<String>,
    pub payload_json: String,
}

/// Event pushed over `subscribe_channel_messages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelFeedDelta {
    pub channel_id: String,
    pub client_id: Option<String>,
    pub server_message_id: Option<String>,
    pub sequence: Option<i64>,
    pub content: String,
    pub outbox_status: Option<OutboxStatus>,
    pub is_local_echo: bool,
    pub topic: String,
}

/// Space policy / fail-closed notification pushed over `subscribe_space_policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpacePolicySnapshot {
    pub space_partition_key: String,
    pub space_kind: MobileSpaceKind,
    pub connection_state: EnterpriseConnectionState,
    pub model_policy: SpaceModelPolicy,
    pub reason_code: Option<String>,
}

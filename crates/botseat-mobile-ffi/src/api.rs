//! Public FFI entry points consumed by Flutter (`flutter_rust_bridge` v2).

use std::time::Duration;

use crate::error::MobileError;
use crate::fingerprint::{
    compute_legacy_kotlin_partition_hash, compute_space_partition_key, derive_hardware_fingerprint,
    derive_mobile_machine_id as derive_machine_id_impl,
};
use crate::migration::{LegacyAndroidMigrationPayload, LegacyIosMigrationPayload, MigrationReport};
use crate::runtime::{MobileCoreRuntime, current_runtime, init_global_runtime};
use crate::types::{
    BootstrapSnapshot, ChannelFeedDelta, DraftPayload, HeartbeatEvent, MobileHandshake,
    MobileInitConfig, MobileSpaceKind, MobileSpaceSession, OutboxMessageEntry, ProjectionDelta,
    SendMessageRequest, SignInRequest, SpacePolicySnapshot,
};

#[flutter_rust_bridge::frb(init)]
pub fn init_app() {
    flutter_rust_bridge::setup_default_user_utils();
}

/// Initialize Rust Core with data directory, 32-byte hardware master key, and device identity.
pub async fn mobile_init(config: MobileInitConfig) -> Result<MobileHandshake, MobileError> {
    let (_rt, handshake) = init_global_runtime(config)?;
    Ok(handshake)
}

/// Return current handshake metadata without re-initializing storage.
pub async fn mobile_handshake() -> Result<MobileHandshake, MobileError> {
    current_runtime()?.handshake()
}

/// Emit periodic heartbeat events over `StreamSink` (`tasks.md` 1.2 cold-start verification).
pub async fn subscribe_heartbeat(
    interval_ms: u64,
    max_ticks: u32,
    sink: crate::frb_generated::StreamSink<HeartbeatEvent>,
) -> Result<(), MobileError> {
    let clamped_ms = interval_ms.clamp(50, 10_000);
    let mut seq = 0u64;
    loop {
        seq += 1;
        let ev = MobileCoreRuntime::heartbeat_sample(seq);
        if sink.add(ev).is_err() {
            break;
        }
        if max_ticks > 0 && seq >= u64::from(max_ticks) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(clamped_ms)).await;
    }
    Ok(())
}

/// Sign in to a Personal server or Enterprise Hub (`POST /api/v0/auth/login`).
pub async fn sign_in(req: SignInRequest) -> Result<MobileSpaceSession, MobileError> {
    current_runtime()?.sign_in(req).await
}

/// Fetch `GET /api/v0/client-bootstrap` for the active space partition.
pub async fn bootstrap_active_space() -> Result<BootstrapSnapshot, MobileError> {
    current_runtime()?.bootstrap_active_space().await
}

/// List all saved spaces isolated under `spaces/<partition_key>/`.
pub async fn list_saved_spaces() -> Result<Vec<MobileSpaceSession>, MobileError> {
    current_runtime()?.list_saved_spaces()
}

/// Switch active space partition without deleting offline drafts of any space.
pub async fn switch_saved_space(partition_key: String) -> Result<MobileSpaceSession, MobileError> {
    current_runtime()?.switch_saved_space(&partition_key)
}

/// Sign out of a space partition, optionally wiping all local encrypted data (`wipe_local`).
pub async fn sign_out(partition_key: String, wipe_local: bool) -> Result<(), MobileError> {
    current_runtime()?
        .sign_out(&partition_key, wipe_local)
        .await
}

/// Start background SSE + Long-Poll event synchronization for the active space.
pub async fn start_sync() -> Result<(), MobileError> {
    current_runtime()?.start_sync()
}

/// Stop background event synchronization cleanly.
pub async fn stop_sync() -> Result<(), MobileError> {
    current_runtime()?.stop_sync();
    Ok(())
}

/// Subscribe to projection & sync state deltas (`StreamSink`).
pub async fn subscribe_projections(
    sink: crate::frb_generated::StreamSink<ProjectionDelta>,
) -> Result<(), MobileError> {
    let mut rx = current_runtime()?.subscribe_projections();
    loop {
        match rx.recv().await {
            Ok(delta) => {
                if sink.add(delta).is_err() {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
    Ok(())
}

/// Subscribe to channel message & outbox reconciliation deltas (`StreamSink`).
pub async fn subscribe_channel_messages(
    channel_id: String,
    sink: crate::frb_generated::StreamSink<ChannelFeedDelta>,
) -> Result<(), MobileError> {
    let mut rx = current_runtime()?.subscribe_channel_feed();
    loop {
        match rx.recv().await {
            Ok(delta) => {
                if delta.channel_id == channel_id && sink.add(delta).is_err() {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
    Ok(())
}

/// Subscribe to enterprise space policy / Fail-Closed state snapshots (`StreamSink`).
pub async fn subscribe_space_policy(
    sink: crate::frb_generated::StreamSink<SpacePolicySnapshot>,
) -> Result<(), MobileError> {
    let mut rx = current_runtime()?.subscribe_space_policy();
    loop {
        match rx.recv().await {
            Ok(snap) => {
                if sink.add(snap).is_err() {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
    Ok(())
}

/// Persist or clear a per-channel draft inside the active space partition.
pub async fn save_draft(channel_id: String, draft: DraftPayload) -> Result<(), MobileError> {
    current_runtime()?.save_draft(&channel_id, &draft)
}

/// Load a per-channel draft from the active space partition.
pub async fn load_draft(channel_id: String) -> Result<Option<DraftPayload>, MobileError> {
    current_runtime()?.load_draft(&channel_id)
}

/// Optimistically enqueue a UUIDv7 message into the encrypted outbox and optionally attempt immediate delivery.
pub async fn send_message_optimistic(
    req: SendMessageRequest,
    attempt_immediate_send: bool,
) -> Result<OutboxMessageEntry, MobileError> {
    current_runtime()?
        .send_message_optimistic(req, attempt_immediate_send)
        .await
}

/// List durable outbox items for the active space (optionally filtered by channel).
pub async fn list_outbox(
    channel_id: Option<String>,
) -> Result<Vec<OutboxMessageEntry>, MobileError> {
    current_runtime()?.list_outbox(channel_id.as_deref())
}

/// Retry or reconcile a specific outbox item by `client_id`.
pub async fn retry_outbox_item(client_id: String) -> Result<OutboxMessageEntry, MobileError> {
    current_runtime()?.retry_outbox_item(&client_id).await
}

/// Flush all pending/retryable outbox items for the active space partition.
pub async fn flush_outbox() -> Result<Vec<OutboxMessageEntry>, MobileError> {
    current_runtime()?.flush_outbox().await
}

/// Probe a Personal server or Enterprise Hub (`GET /api/v0/auth/config`) before sign-in.
pub async fn probe_server(
    server_url: String,
    space_kind: MobileSpaceKind,
) -> Result<String, MobileError> {
    current_runtime()?
        .probe_server(&server_url, space_kind)
        .await
}

/// Execute an authenticated JSON request against the active space via Rust Core,
/// enforcing enterprise write-path guards, capability headers, 401 halt, and secret redaction.
pub async fn api_request(
    method: String,
    api_path: String,
    body_json: Option<String>,
) -> Result<String, MobileError> {
    current_runtime()?
        .api_request(&method, &api_path, body_json.as_deref())
        .await
}

/// Execute an authenticated request with a raw binary body (e.g. bot avatar upload) and
/// return the JSON response. Enterprise write guards and 401 handling match `api_request`.
pub async fn api_upload_bytes(
    method: String,
    api_path: String,
    content_type: String,
    body: Vec<u8>,
) -> Result<String, MobileError> {
    current_runtime()?
        .api_upload_bytes(&method, &api_path, &content_type, body)
        .await
}

/// Execute an authenticated GET returning raw bytes (e.g. bot/channel avatars).
pub async fn api_get_bytes(api_path: String) -> Result<Vec<u8>, MobileError> {
    current_runtime()?.api_get_bytes(&api_path).await
}

/// Guard check for enterprise write endpoints (`enterprise_model_managed_by_hub`).
pub async fn guard_enterprise_write_path(
    http_method: String,
    api_path: String,
) -> Result<(), MobileError> {
    current_runtime()?.guard_enterprise_write_path(&http_method, &api_path)
}

/// Derive deterministic byte-exact `machineId` matching Kotlin / Rust / Swift fixed vectors.
#[flutter_rust_bridge::frb(sync)]
pub fn derive_mobile_machine_id(platform: String, raw_hardware_id: String) -> String {
    derive_machine_id_impl(&platform, &raw_hardware_id)
}

/// Derive 64-char hex hardware fingerprint matching `Spec 013` / `Spec 014` §2.3.
#[flutter_rust_bridge::frb(sync)]
pub fn derive_mobile_hardware_fingerprint(platform: String, raw_hardware_id: String) -> String {
    derive_hardware_fingerprint(&platform, &raw_hardware_id)
}

/// Compute canonical `botseat-core::SpacePartitionKey` SHA-256 hex digest.
#[flutter_rust_bridge::frb(sync)]
pub fn compute_partition_key_sha256(
    space_kind: MobileSpaceKind,
    server_url: String,
    enterprise_id: Option<String>,
    user_id: Option<String>,
) -> Result<String, MobileError> {
    compute_space_partition_key(
        space_kind,
        &server_url,
        enterprise_id.as_deref(),
        user_id.as_deref(),
    )
    .map(|pk| pk.sha256)
}

/// Compute legacy Kotlin `SpaceAccess.kt` partition hash (for migration & vector verification).
#[flutter_rust_bridge::frb(sync)]
pub fn compute_legacy_kotlin_partition_sha256(
    space_kind: MobileSpaceKind,
    server_url: String,
    enterprise_id: Option<String>,
    user_id: Option<String>,
) -> Result<String, MobileError> {
    compute_legacy_kotlin_partition_hash(
        space_kind,
        &server_url,
        enterprise_id.as_deref(),
        user_id.as_deref(),
    )
    .map(|(_, hash)| hash)
}

/// One-shot idempotent migration from legacy Android `EncryptedSharedPreferences`.
pub async fn migrate_legacy_android(
    payload: LegacyAndroidMigrationPayload,
) -> Result<MigrationReport, MobileError> {
    current_runtime()?.migrate_legacy_android(&payload)
}

/// One-shot idempotent migration from legacy iOS `DiskStore` + `.attachments/` + Keychain.
pub async fn migrate_legacy_ios(
    payload: LegacyIosMigrationPayload,
) -> Result<MigrationReport, MobileError> {
    current_runtime()?.migrate_legacy_ios(&payload)
}

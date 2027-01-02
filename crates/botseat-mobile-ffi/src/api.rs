//! Public FFI entry points consumed by Flutter (`flutter_rust_bridge` v2).

use std::time::Duration;

use crate::egress::EgressStatusSnapshot;
use crate::error::MobileError;
use crate::fingerprint::{
    compute_legacy_kotlin_partition_hash, compute_space_partition_key, derive_hardware_fingerprint,
    derive_mobile_machine_id as derive_machine_id_impl,
};
use crate::migration::{LegacyAndroidMigrationPayload, LegacyIosMigrationPayload, MigrationReport};
use crate::runtime::{MobileCoreRuntime, current_runtime, init_global_runtime};
use crate::types::{
    BootstrapSnapshot, ChannelFeedDelta, DraftPayload, HeartbeatEvent, LocalAttachmentRef,
    MobileHandshake, MobileInitConfig, MobileSpaceKind, MobileSpaceSession, NativePushCredentials,
    OutboxMessageEntry, ProjectionDelta, SendMessageRequest, SignInRequest, SpacePolicySnapshot,
};
use crate::vnc::{VncConnectRequest, VncStreamEvent};
use crate::voice::{LiveVoiceEvent, StartLiveVoiceRequest, VoiceSessionHandleDto};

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

/// Credentials of the active space for native background push code (Spec 014.1): the Android
/// keep-connection service and FCM / UnifiedPush re-registration run without Flutter.
pub async fn native_push_credentials() -> Result<Option<NativePushCredentials>, MobileError> {
    current_runtime()?.native_push_credentials()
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

/// Stream a local file to `POST /api/v0/assets` and return its content-addressed `LocalAttachmentRef`.
pub async fn upload_asset_file(
    file_path: String,
    file_name: String,
    mime_type: String,
) -> Result<LocalAttachmentRef, MobileError> {
    current_runtime()?
        .upload_asset_file(&file_path, &file_name, &mime_type)
        .await
}

/// Return a strictly monotonic persisted notification presence sequence for the active space.
pub async fn next_presence_seq() -> Result<i64, MobileError> {
    current_runtime()?.next_presence_seq()
}

/// Store an encrypted UTF-8 string value inside the active space partition's `secure_kv` store
/// (namespaced under `client_kv:`).
pub async fn secure_kv_put(key: String, value: String) -> Result<(), MobileError> {
    current_runtime()?.secure_kv_put(&key, &value)
}

/// Read an encrypted UTF-8 string value from the active space partition's `secure_kv` store.
pub async fn secure_kv_get(key: String) -> Result<Option<String>, MobileError> {
    current_runtime()?.secure_kv_get(&key)
}

/// Delete a key from the active space partition's `secure_kv` store.
pub async fn secure_kv_delete(key: String) -> Result<(), MobileError> {
    current_runtime()?.secure_kv_delete(&key)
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

/// Start a real-time Opus voice session (`POST /api/v0/voice/sessions` + `botseat-voice.v1` WS).
/// Audio PCM flows strictly between native OS audio callbacks and Rust C-ABI ring buffers.
pub async fn voice_start_session(
    req: StartLiveVoiceRequest,
) -> Result<VoiceSessionHandleDto, MobileError> {
    current_runtime()?.voice_start_session(req).await
}

/// Stop the active real-time voice session (`DELETE /api/v0/voice/sessions/{id}`).
pub async fn voice_stop_session(session_id: String) -> Result<(), MobileError> {
    current_runtime()?.voice_stop_session(&session_id).await
}

/// Send a voice control action (`mute` | `unmute` | `ptt_start` | `ptt_end` | `barge_in` | `set_end_silence_ms`).
pub async fn voice_control_action(
    action: String,
    value_u32: Option<u32>,
) -> Result<(), MobileError> {
    current_runtime()?.voice_control_action(&action, value_u32)
}

/// Notify Rust Core of OS audio interruption (`began` | `ended_resume` | `route_changed`).
pub async fn voice_notify_audio_interruption(kind: String) -> Result<(), MobileError> {
    current_runtime()?.voice_notify_audio_interruption(&kind)
}

/// Subscribe to low-frequency live voice state, RMS energy, and transcripts (`StreamSink`).
pub async fn subscribe_live_voice(
    sink: crate::frb_generated::StreamSink<LiveVoiceEvent>,
) -> Result<(), MobileError> {
    let mut rx = current_runtime()?.subscribe_live_voice();
    loop {
        match rx.recv().await {
            Ok(ev) => {
                if sink.add(ev).is_err() {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
    Ok(())
}

/// Enable or disable mobile browser network sharing (`POST /api/v0/machines/enroll` + `BrowserNetworkProviderEngine`).
pub async fn egress_set_enabled(
    enabled: bool,
    device_label: String,
) -> Result<EgressStatusSnapshot, MobileError> {
    current_runtime()?
        .egress_set_enabled(enabled, device_label)
        .await
}

/// Return current mobile browser network sharing status snapshot.
pub async fn egress_status() -> Result<EgressStatusSnapshot, MobileError> {
    current_runtime()?.egress_status()
}

/// Notify Rust Core of app foreground/background transition (fences egress immediately on background).
pub async fn egress_notify_lifecycle(
    is_foreground: bool,
) -> Result<EgressStatusSnapshot, MobileError> {
    current_runtime()?.egress_notify_lifecycle(is_foreground)
}

/// Notify Rust Core of OS network path change (fences & reconnects if foreground-active).
pub async fn egress_notify_network_change() -> Result<EgressStatusSnapshot, MobileError> {
    current_runtime()?.egress_notify_network_change()
}

/// Subscribe to browser network egress status updates (`StreamSink`).
pub async fn subscribe_network_egress(
    sink: crate::frb_generated::StreamSink<EgressStatusSnapshot>,
) -> Result<(), MobileError> {
    let mut rx = current_runtime()?.subscribe_network_egress();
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

/// Connect a native RFB 3.8 over WebSocket cloud computer session (`Spec 014.3`)
/// and stream decoded `RGBA8888` frames + lifecycle events over `StreamSink`.
pub async fn vnc_connect_session(
    session_id: String,
    req: VncConnectRequest,
    sink: crate::frb_generated::StreamSink<VncStreamEvent>,
) -> Result<(), MobileError> {
    crate::vnc::connect_session_with_emitter(session_id, req, move |ev| sink.add(ev).is_ok()).await
}

/// Send an RFB `PointerEvent (type=5)` over an active VNC session (non-blocking).
#[flutter_rust_bridge::frb(sync)]
pub fn vnc_send_pointer(
    session_id: String,
    x: u16,
    y: u16,
    button_mask: u8,
) -> Result<(), MobileError> {
    crate::vnc::send_pointer(&session_id, x, y, button_mask)
}

/// Send an RFB `KeyEvent (type=4)` over an active VNC session (non-blocking).
#[flutter_rust_bridge::frb(sync)]
pub fn vnc_send_key(session_id: String, keysym: u32, down: bool) -> Result<(), MobileError> {
    crate::vnc::send_key(&session_id, keysym, down)
}

/// Send an RFB `ClientCutText (type=6)` over an active VNC session.
#[flutter_rust_bridge::frb(sync)]
pub fn vnc_send_clipboard(session_id: String, text: String) -> Result<(), MobileError> {
    crate::vnc::send_clipboard(&session_id, text)
}

/// Gracefully cancel and disconnect an active VNC session.
#[flutter_rust_bridge::frb(sync)]
pub fn vnc_disconnect_session(session_id: String) -> Result<(), MobileError> {
    crate::vnc::disconnect_session(&session_id)
}

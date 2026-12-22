//! Zero-disk in-memory `ScreenFrameStreamService` (`FP-090`, `botseat-screen-stream-v1`):
//! - Keeps strictly ONLY the latest 1 frame per machine in RAM (NEVER writes to disk, DB, or logs)
//! - Max `16` concurrent publishers globally, max `5` viewers per machine (separated storage so
//!   viewer subscriptions on unpublished machines NEVER occupy publisher slots!)
//! - Viewer CSWSH strict `scheme://host:port` `Origin` validation (handles IPv6 `[::1]:port`,
//!   blocks `"null"` and cross-port/cross-site origins; allows absent Origin, Tauri host origins,
//!   and configured `trusted_origins`)
//! - `1 MB` viewer backpressure ceiling: drops stale frames instead of accumulating unbounded memory
//! - `session_end`, publisher disconnect, `screen.enabled = false`, or revocation immediately wipes
//!   cached RAM frame and closes publisher & viewer channels.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    MAX_STREAM_PUBLISHERS, MAX_STREAM_VIEWERS_PER_MACHINE, ScreenStreamMessage,
    VIEWER_BACKPRESSURE_BYTES,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostScreenLatestFrame {
    pub machine_id: Uuid,
    pub seq: u64,
    pub captured_at: String,
    pub display: String,
    pub width: u32,
    pub height: u32,
    pub mime_type: String,
    pub data: String,
    pub byte_length: usize,
    pub changed_tiles: u16,
    pub total_tiles: u16,
}

struct ViewerHandle {
    id: Uuid,
    tx: mpsc::Sender<String>,
    queued_bytes: Arc<AtomicUsize>,
    cancel: CancellationToken,
}

struct PublisherChannel {
    publisher_cancel: CancellationToken,
    latest_frame: Option<HostScreenLatestFrame>,
}

#[derive(Default)]
struct StreamHubInner {
    publishers: HashMap<Uuid, PublisherChannel>,
    viewers: HashMap<Uuid, Vec<ViewerHandle>>,
    internal_subscribers: HashMap<Uuid, Vec<(Uuid, mpsc::Sender<HostScreenLatestFrame>)>>,
}

/// Server-side in-memory screen frame stream relay (zero disk persistence).
pub struct ScreenFrameStreamService {
    inner: Mutex<StreamHubInner>,
}

impl Default for ScreenFrameStreamService {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenFrameStreamService {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(StreamHubInner::default()),
        }
    }

    /// Register a publisher for `machine_id`, enforcing the `16` global publisher cap.
    pub async fn register_publisher(
        &self,
        machine_id: Uuid,
    ) -> Result<CancellationToken, CoreError> {
        let mut hub = self.inner.lock().await;
        if !hub.publishers.contains_key(&machine_id)
            && hub.publishers.len() >= MAX_STREAM_PUBLISHERS
        {
            return Err(CoreError::unavailable(
                "screen_stream_publisher_limit",
                format!("Reached maximum {MAX_STREAM_PUBLISHERS} active screen publishers"),
            ));
        }

        let cancel = CancellationToken::new();
        if let Some(existing) = hub.publishers.get_mut(&machine_id) {
            existing.publisher_cancel.cancel();
            existing.publisher_cancel = cancel.clone();
            existing.latest_frame = None;
        } else {
            hub.publishers.insert(
                machine_id,
                PublisherChannel {
                    publisher_cancel: cancel.clone(),
                    latest_frame: None,
                },
            );
        }
        Ok(cancel)
    }

    pub async fn active_publisher_count(&self) -> usize {
        self.inner.lock().await.publishers.len()
    }

    /// Convenience method for publishing a single in-memory screen frame directly through the
    /// same validation, latest-1-frame cache, viewer fan-out, and internal subscriber pipeline.
    pub async fn publish_frame(&self, frame: HostScreenLatestFrame) -> Result<(), CoreError> {
        let machine_id = frame.machine_id;
        let msg = ScreenStreamMessage::Frame {
            seq: frame.seq,
            captured_at: frame.captured_at,
            display: frame.display,
            width: frame.width,
            height: frame.height,
            displays: Vec::new(),
            mime_type: frame.mime_type,
            data: frame.data,
            byte_length: frame.byte_length,
            changed_tiles: frame.changed_tiles,
            total_tiles: frame.total_tiles,
        };
        self.publish_message(machine_id, msg).await
    }

    /// Process a validated `ScreenStreamMessage` from a publisher, storing ONLY the latest 1 frame
    /// in RAM and fanning out to viewers with `1 MB` per-viewer backpressure dropping as well as
    /// in-process voice screen-control subscribers.
    pub async fn publish_message(
        &self,
        machine_id: Uuid,
        msg: ScreenStreamMessage,
    ) -> Result<(), CoreError> {
        msg.validate()?;
        let serialized = serde_json::to_string(&msg)
            .map_err(|e| CoreError::validation("invalid_screen_frame", e.to_string()))?;
        let msg_bytes = serialized.len();

        let incoming_frame = match &msg {
            ScreenStreamMessage::Frame {
                seq,
                captured_at,
                display,
                width,
                height,
                mime_type,
                data,
                byte_length,
                changed_tiles,
                total_tiles,
                ..
            } => Some(HostScreenLatestFrame {
                machine_id,
                seq: *seq,
                captured_at: captured_at.clone(),
                display: display.clone(),
                width: *width,
                height: *height,
                mime_type: mime_type.clone(),
                data: data.clone(),
                byte_length: *byte_length,
                changed_tiles: *changed_tiles,
                total_tiles: *total_tiles,
            }),
            _ => None,
        };

        let mut hub = self.inner.lock().await;
        if let Some(pub_ch) = hub.publishers.get_mut(&machine_id) {
            match &msg {
                ScreenStreamMessage::Frame { .. } => {
                    pub_ch.latest_frame = incoming_frame.clone();
                }
                ScreenStreamMessage::SessionEnd { .. } => {
                    pub_ch.latest_frame = None;
                }
                ScreenStreamMessage::VoiceConfirmation { .. } => {}
            }
        }

        if let Some(frame) = incoming_frame
            && let Some(subs) = hub.internal_subscribers.get_mut(&machine_id)
        {
            subs.retain(|(_, tx)| !tx.is_closed());
            for (_, tx) in subs.iter() {
                let _ = tx.try_send(frame.clone());
            }
        }

        let is_session_end = matches!(msg, ScreenStreamMessage::SessionEnd { .. });
        // NOTE (P1-3): Do NOT remove `internal_subscribers` on `SessionEnd`; active voice
        // sessions own their internal subscriptions and unsubscribe cleanly on shutdown or
        // revocation, allowing automatic recovery when the host restarts frame capture.
        if let Some(vlist) = hub.viewers.get_mut(&machine_id) {
            vlist.retain(|v| !v.tx.is_closed());
            for viewer in vlist.iter() {
                let current_q = viewer.queued_bytes.load(Ordering::Relaxed);
                if !is_session_end
                    && current_q.saturating_add(msg_bytes) > VIEWER_BACKPRESSURE_BYTES
                {
                    continue;
                }
                if viewer.tx.try_send(serialized.clone()).is_ok() {
                    viewer.queued_bytes.fetch_add(msg_bytes, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }

    /// Subscribe an in-process consumer (e.g. `LiveVoiceCoordinator`) to live in-memory frames
    /// for `machine_id` without occupying publisher or viewer slots. Delivers the latest cached
    /// frame immediately if one is present.
    pub async fn subscribe_internal_frames(
        &self,
        machine_id: Uuid,
    ) -> (Uuid, mpsc::Receiver<HostScreenLatestFrame>) {
        let mut hub = self.inner.lock().await;
        let latest = hub
            .publishers
            .get(&machine_id)
            .and_then(|p| p.latest_frame.clone());

        let sub_id = Uuid::now_v7();
        let (tx, rx) = mpsc::channel::<HostScreenLatestFrame>(4);
        if let Some(frame) = latest {
            let _ = tx.try_send(frame);
        }
        let subs = hub.internal_subscribers.entry(machine_id).or_default();
        subs.retain(|(_, s)| !s.is_closed());
        subs.push((sub_id, tx));
        (sub_id, rx)
    }

    pub async fn unsubscribe_internal_frames(&self, machine_id: Uuid, sub_id: Uuid) {
        let mut hub = self.inner.lock().await;
        if let Some(subs) = hub.internal_subscribers.get_mut(&machine_id) {
            subs.retain(|(id, _)| *id != sub_id);
            if subs.is_empty() {
                hub.internal_subscribers.remove(&machine_id);
            }
        }
    }

    /// Subscribe a viewer to `machine_id`, enforcing max `5` viewers per machine WITHOUT occupying
    /// any publisher slot when `machine_id` has no active publisher!
    pub async fn subscribe_viewer(
        &self,
        machine_id: Uuid,
    ) -> Result<
        (
            Uuid,
            mpsc::Receiver<String>,
            Arc<AtomicUsize>,
            CancellationToken,
        ),
        CoreError,
    > {
        let mut hub = self.inner.lock().await;
        let latest = hub
            .publishers
            .get(&machine_id)
            .and_then(|p| p.latest_frame.clone());

        let vlist = hub.viewers.entry(machine_id).or_default();
        vlist.retain(|v| !v.tx.is_closed());
        if vlist.len() >= MAX_STREAM_VIEWERS_PER_MACHINE {
            return Err(CoreError::unavailable(
                "screen_stream_viewer_limit",
                format!(
                    "Machine already has {MAX_STREAM_VIEWERS_PER_MACHINE} active screen viewers"
                ),
            ));
        }

        let viewer_id = Uuid::now_v7();
        let (tx, rx) = mpsc::channel::<String>(16);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let cancel = CancellationToken::new();

        if let Some(latest) = latest
            && let Ok(raw) = serde_json::to_string(&ScreenStreamMessage::Frame {
                seq: latest.seq,
                captured_at: latest.captured_at,
                display: latest.display,
                width: latest.width,
                height: latest.height,
                displays: Vec::new(),
                mime_type: latest.mime_type,
                data: latest.data,
                byte_length: latest.byte_length,
                changed_tiles: latest.changed_tiles,
                total_tiles: latest.total_tiles,
            })
        {
            let len = raw.len();
            if tx.try_send(raw).is_ok() {
                queued_bytes.fetch_add(len, Ordering::Relaxed);
            }
        }

        vlist.push(ViewerHandle {
            id: viewer_id,
            tx,
            queued_bytes: Arc::clone(&queued_bytes),
            cancel: cancel.clone(),
        });
        Ok((viewer_id, rx, queued_bytes, cancel))
    }

    pub async fn unsubscribe_viewer(&self, machine_id: Uuid, viewer_id: Uuid) {
        let mut hub = self.inner.lock().await;
        if let Some(vlist) = hub.viewers.get_mut(&machine_id) {
            vlist.retain(|v| v.id != viewer_id);
            if vlist.is_empty() {
                hub.viewers.remove(&machine_id);
            }
        }
    }

    /// Read latest cached in-memory frame (`GET /api/internal/machines/:id/screen-frame`).
    pub async fn latest_frame(&self, machine_id: Uuid) -> Option<HostScreenLatestFrame> {
        self.inner
            .lock()
            .await
            .publishers
            .get(&machine_id)
            .and_then(|c| c.latest_frame.clone())
    }

    /// Immediately clear cached frame, broadcast `session_end`, and close publisher + viewer streams.
    pub async fn revoke_machine(&self, machine_id: Uuid, reason: &str) {
        let end_msg = serde_json::to_string(&ScreenStreamMessage::SessionEnd {
            reason: Some(reason.to_owned()),
        })
        .unwrap_or_default();

        let mut hub = self.inner.lock().await;
        // NOTE (P1-3): Keep `internal_subscribers` registered across publisher teardown/restart
        // so active voice sessions recover automatically when the host resumes frame streaming.
        // Grant/machine revocations cancel the voice frame pump via `HostBridgeState::notify_screen_revoked`,
        // which calls `unsubscribe_internal_frames`.
        if let Some(pub_ch) = hub.publishers.remove(&machine_id) {
            pub_ch.publisher_cancel.cancel();
        }
        if let Some(vlist) = hub.viewers.remove(&machine_id) {
            for v in vlist {
                let _ = v.tx.try_send(end_msg.clone());
                v.cancel.cancel();
            }
        }
    }

    /// Strict CSWSH `Origin` validator comparing full `scheme://host:port` (including IPv6 `[::1]:port`):
    /// - Absent `Origin` -> allowed (native desktop / CLI / internal clients)
    /// - `"null"` -> REJECTED
    /// - `tauri://localhost`, `https://tauri.localhost`, `http://tauri.localhost` -> allowed
    /// - Normalized exact match in `trusted_origins` -> allowed
    /// - Exact `scheme + host + effective_port` match against `expected_scheme` & `host_header` -> allowed
    /// - Cross-port (e.g. `127.0.0.1:9999` vs `127.0.0.1:8787`), cross-scheme, or cross-site -> REJECTED (`403`)
    pub fn validate_viewer_origin(
        origin: Option<&str>,
        host_header: Option<&str>,
        expected_scheme: &str,
        trusted_origins: &[String],
    ) -> Result<(), CoreError> {
        let Some(raw_origin) = origin.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        if raw_origin.eq_ignore_ascii_case("null") {
            return Err(CoreError::forbidden(
                "screen_origin_forbidden",
                "Origin 'null' is forbidden for screen-stream WebSocket",
            ));
        }

        let origin_tuple = parse_origin_tuple(raw_origin).ok_or_else(|| {
            CoreError::forbidden(
                "screen_origin_forbidden",
                format!("Malformed Origin header '{raw_origin}'"),
            )
        })?;

        // Allow canonical Tauri desktop origins
        let lower = raw_origin.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "tauri://localhost" | "https://tauri.localhost" | "http://tauri.localhost"
        ) {
            return Ok(());
        }

        // Allow explicitly configured trusted origins (full scheme://host:port comparison)
        for trusted in trusted_origins {
            if let Some(trusted_tuple) = parse_origin_tuple(trusted.trim())
                && trusted_tuple == origin_tuple
            {
                return Ok(());
            }
        }

        // Strict same-origin check against request `(expected_scheme, Host header)`
        if let Some(host_raw) = host_header.map(str::trim).filter(|s| !s.is_empty()) {
            let req_scheme = expected_scheme.trim().to_ascii_lowercase();
            let candidate_url = format!("{req_scheme}://{host_raw}");
            if let Some(expected_tuple) = parse_origin_tuple(&candidate_url)
                && expected_tuple == origin_tuple
            {
                return Ok(());
            }
        }

        Err(CoreError::forbidden(
            "screen_origin_forbidden",
            format!("Origin '{raw_origin}' rejected by strict same-origin CSWSH policy"),
        ))
    }
}

/// Normalize an origin or `scheme://Host` string into `(scheme, lowercase_host, effective_port)`.
/// Rejects URLs with path/query/fragment/userinfo and handles bracketed IPv6 (`[::1]:8787`).
fn parse_origin_tuple(raw: &str) -> Option<(String, String, u16)> {
    let parsed = url::Url::parse(raw).ok()?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    if parsed.path() != "/" && !parsed.path().is_empty() {
        return None;
    }
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed
        .port_or_known_default()
        .or_else(|| if scheme == "tauri" { Some(0) } else { None })?;
    Some((scheme, host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cswsh_origin_enforces_exact_scheme_host_and_port_including_ipv6() {
        // Same host & port -> OK
        assert!(
            ScreenFrameStreamService::validate_viewer_origin(
                Some("http://127.0.0.1:8787"),
                Some("127.0.0.1:8787"),
                "http",
                &[]
            )
            .is_ok()
        );
        // Same host, DIFFERENT port -> MUST REJECT!
        assert!(
            ScreenFrameStreamService::validate_viewer_origin(
                Some("http://127.0.0.1:9999"),
                Some("127.0.0.1:8787"),
                "http",
                &[]
            )
            .is_err()
        );
        // Same host & port, DIFFERENT scheme -> MUST REJECT!
        assert!(
            ScreenFrameStreamService::validate_viewer_origin(
                Some("https://127.0.0.1:8787"),
                Some("127.0.0.1:8787"),
                "http",
                &[]
            )
            .is_err()
        );
        // IPv6 `[::1]:8787` exact match -> OK; different port -> REJECT!
        assert!(
            ScreenFrameStreamService::validate_viewer_origin(
                Some("http://[::1]:8787"),
                Some("[::1]:8787"),
                "http",
                &[]
            )
            .is_ok()
        );
        assert!(
            ScreenFrameStreamService::validate_viewer_origin(
                Some("http://[::1]:8788"),
                Some("[::1]:8787"),
                "http",
                &[]
            )
            .is_err()
        );
        // Implicit default port matching (`https://app.example` vs `app.example:443`) -> OK
        assert!(
            ScreenFrameStreamService::validate_viewer_origin(
                Some("https://app.example"),
                Some("app.example:443"),
                "https",
                &[]
            )
            .is_ok()
        );
        // Tauri & trusted origins -> OK; `null` -> REJECT
        assert!(
            ScreenFrameStreamService::validate_viewer_origin(
                Some("tauri://localhost"),
                Some("127.0.0.1:8787"),
                "http",
                &[]
            )
            .is_ok()
        );
        assert!(
            ScreenFrameStreamService::validate_viewer_origin(
                Some("null"),
                Some("127.0.0.1:8787"),
                "http",
                &[]
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn viewer_subscription_never_occupies_publisher_slots() {
        let svc = ScreenFrameStreamService::new();
        for _ in 0..20 {
            let fake_mid = Uuid::now_v7();
            let _ = svc.subscribe_viewer(fake_mid).await.unwrap();
        }
        assert_eq!(svc.active_publisher_count().await, 0);
        // All 16 real publisher slots remain available!
        for _ in 0..MAX_STREAM_PUBLISHERS {
            assert!(svc.register_publisher(Uuid::now_v7()).await.is_ok());
        }
        assert!(svc.register_publisher(Uuid::now_v7()).await.is_err());
    }
}

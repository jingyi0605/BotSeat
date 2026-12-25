//! WhatsApp account lifecycle state machine (`Spec 010.5`, matching `OutcomeGo/connector/account.ts`).
//!
//! Single owner for pairing, background sync, and serialized writes.
//! Reads (`read`, `status`) do NOT queue behind writes and never send read receipts.
//! Uncertain writes are NEVER automatically retried.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::connectors::whatsapp::inbound_events::WhatsAppInboundEvents;
use crate::connectors::whatsapp::process::{
    RunningProcess, WacliBackend, WacliEvent, WhatsAppSettings,
};
use crate::connectors::whatsapp::qr_png::pairing_png_data_url;

const PAIRING_SESSION_TTL_MS: i64 = 600_000; // Fixed 10-minute session deadline
const FIRST_QR_TTL_MS: i64 = 60_000;
const ROTATED_QR_TTL_MS: i64 = 20_000;
const PAIR_CODE_TTL_MS: i64 = 150_000;
const MAX_DIAGNOSTICS: usize = 40;
const MAX_SYNC_RETRIES: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Auth,
    Sync,
}

#[derive(Debug, Clone)]
struct PairingChallenge {
    kind: &'static str,
    code: String,
    expires_at_ms: i64,
    generated_at_ms: i64,
    generation: u64,
    rescan_required: bool,
}

#[derive(Debug, Clone)]
struct LinkSession {
    session_id: String,
    expires_at_ms: i64,
    completed: bool,
    cancelled: bool,
    expired: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiagnosticItem {
    event: String,
    at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
}

struct AccountState {
    running: Option<Arc<RunningProcess>>,
    mode: Option<RunMode>,
    pairing: Option<PairingChallenge>,
    link: Option<LinkSession>,
    retries: u32,
    retry_scheduled: bool,
    closed: bool,
    revoked: bool,
    connection: String,
    last_event_at: Option<String>,
    last_warning: Option<String>,
    last_error: Option<String>,
    terminal_error: bool,
    generation: u64,
    qr_codes: u32,
    attempt: u32,
    last_exit_code: Option<i32>,
    diagnostics: VecDeque<DiagnosticItem>,
}

impl Default for AccountState {
    fn default() -> Self {
        Self {
            running: None,
            mode: None,
            pairing: None,
            link: None,
            retries: 0,
            retry_scheduled: false,
            closed: false,
            revoked: false,
            connection: "not_started".to_owned(),
            last_event_at: None,
            last_warning: None,
            last_error: None,
            terminal_error: false,
            generation: 0,
            qr_codes: 0,
            attempt: 0,
            last_exit_code: None,
            diagnostics: VecDeque::new(),
        }
    }
}

impl AccountState {
    fn record(&mut self, event: impl Into<String>, code: Option<String>) {
        self.diagnostics.push_back(DiagnosticItem {
            event: event.into(),
            at: Utc::now().to_rfc3339(),
            code,
        });
        while self.diagnostics.len() > MAX_DIAGNOSTICS {
            self.diagnostics.pop_front();
        }
    }

    fn invalidate_challenge(&mut self) {
        if self.pairing.is_some() {
            self.pairing = None;
            self.generation += 1;
        }
    }

    fn challenge_payload(&self, now_ms: i64) -> Value {
        let qr_code_data_url = self
            .pairing
            .as_ref()
            .filter(|p| p.expires_at_ms > now_ms)
            .and_then(|p| pairing_png_data_url(&p.code).ok());
        let p_exp = self
            .pairing
            .as_ref()
            .map(|p| p.expires_at_ms)
            .unwrap_or(now_ms);
        let l_exp = self
            .link
            .as_ref()
            .map(|l| l.expires_at_ms)
            .unwrap_or(now_ms);
        json!({
            "qrCodeDataUrl": qr_code_data_url,
            "expiresAt": p_exp.min(l_exp),
        })
    }

    fn handle_event(&mut self, ev: WacliEvent) {
        let now_ms = Utc::now().timestamp_millis();
        self.last_event_at = Some(Utc::now().to_rfc3339());

        if matches!(
            ev.event.as_str(),
            "auth_starting"
                | "qr_code"
                | "pair_code"
                | "connected"
                | "disconnected"
                | "reconnecting"
                | "stream_replaced"
                | "stale"
                | "logged_out"
                | "error"
        ) {
            self.record(ev.event.clone(), None);
        }

        match ev.event.as_str() {
            "qr_code" | "pair_code" => {
                if let Some(code) = ev
                    .data
                    .as_ref()
                    .and_then(|d| d.get("code"))
                    .and_then(Value::as_str)
                    && code.len() <= 8192
                {
                    let is_qr = ev.event == "qr_code";
                    let secret_rotated = if is_qr
                        && let Some(prev) = self.pairing.as_ref()
                        && prev.kind == "qr"
                    {
                        let prev_fields: Vec<&str> = prev.code.split(',').collect();
                        let curr_fields: Vec<&str> = code.split(',').collect();
                        prev_fields.len() == 5
                            && curr_fields.len() == 5
                            && prev_fields[3] != curr_fields[3]
                    } else {
                        false
                    };
                    let rescan_required = is_qr
                        && (secret_rotated
                            || self.pairing.as_ref().is_some_and(|p| p.rescan_required));
                    if secret_rotated {
                        self.record("qr_secret_rotated", None);
                    }
                    self.generation += 1;
                    let ttl_ms = if is_qr {
                        let first = self.qr_codes == 0;
                        self.qr_codes = self.qr_codes.saturating_add(1);
                        if first {
                            FIRST_QR_TTL_MS
                        } else {
                            ROTATED_QR_TTL_MS
                        }
                    } else {
                        PAIR_CODE_TTL_MS
                    };
                    self.pairing = Some(PairingChallenge {
                        kind: if is_qr { "qr" } else { "phone" },
                        code: code.to_owned(),
                        generated_at_ms: now_ms,
                        expires_at_ms: now_ms + ttl_ms,
                        generation: self.generation,
                        rescan_required,
                    });
                    self.connection = "awaiting_pairing".to_owned();
                }
            }
            "connected" => {
                self.connection = if self.mode == Some(RunMode::Auth) {
                    "bootstrapping".to_owned()
                } else {
                    "connected".to_owned()
                };
                self.invalidate_challenge();
                self.revoked = false;
                self.retries = 0;
                self.last_error = None;
                self.terminal_error = false;
            }
            "disconnected" | "reconnecting" | "stream_replaced" | "stale" => {
                self.connection = ev.event;
            }
            "logged_out" => {
                self.connection = "logged_out".to_owned();
                self.revoked = true;
                self.invalidate_challenge();
            }
            "warning" => {
                let raw_code = ev
                    .data
                    .as_ref()
                    .and_then(|d| d.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let safe_code = if matches!(
                    raw_code,
                    "auth_connect_retry"
                        | "storage_limit"
                        | "sync_storage_uncapped"
                        | "refresh_contacts_failed"
                        | "refresh_groups_failed"
                        | "refresh_channels_failed"
                ) {
                    raw_code.to_owned()
                } else {
                    "sync_warning".to_owned()
                };
                self.last_warning = Some(safe_code.clone());
                self.record("warning", Some(safe_code.clone()));
                if safe_code == "auth_connect_retry" {
                    self.invalidate_challenge();
                    self.connection = "pairing_starting".to_owned();
                }
            }
            "error" => {
                let msg = ev
                    .data
                    .as_ref()
                    .and_then(|d| d.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let (sanitized, terminal) = sanitize_upstream_error(msg);
                self.last_error = Some(sanitized.to_owned());
                if terminal {
                    self.terminal_error = true;
                }
            }
            _ => {}
        }
    }
}

fn sanitize_upstream_error(message: &str) -> (&'static str, bool) {
    let lower = message.to_ascii_lowercase();
    if lower.contains("passkey")
        || (lower.contains("verification") && lower.contains("required"))
        || (lower.contains("confirmation") && lower.contains("required"))
    {
        return (
            "WhatsApp requires passkey verification or additional phone confirmation. This pairing flow is not supported by the bundled client.",
            true,
        );
    }
    if lower.contains("outdated") || (lower.contains("client") && lower.contains("405")) {
        return (
            "WhatsApp rejected this client version. Update the WhatsApp plugin before reconnecting.",
            true,
        );
    }
    if lower.contains("storage limit")
        || lower.contains("max messages")
        || lower.contains("maximum messages")
        || lower.contains("database size limit")
        || lower.contains("no space left")
    {
        return (
            "WhatsApp sync reached a storage limit or the BotSeat worker is out of disk space. Retained messages were not removed.",
            true,
        );
    }
    if lower.contains("temporar") && lower.contains("ban") {
        return (
            "WhatsApp reported a temporary account restriction. Inspect WhatsApp on your phone before trying again.",
            true,
        );
    }
    if lower.contains("lock") || lower.contains("another process") {
        return (
            "Another process owns this WhatsApp account store. Stop the duplicate connector before restarting sync.",
            true,
        );
    }
    if lower.contains("qr")
        && (lower.contains("timed out")
            || lower.contains("timeout")
            || lower.contains("channel closed"))
    {
        return (
            "The WhatsApp pairing challenge expired or its channel closed. Request a new pairing attempt.",
            false,
        );
    }
    if lower.contains("websocket")
        || lower.contains("connection reset")
        || lower.contains("broken pipe")
        || lower.contains("i/o timeout")
        || lower.contains("eof")
        || lower.contains("dns")
        || lower.contains("no such host")
        || lower.contains("tls handshake")
    {
        return (
            "The WhatsApp connection failed during transport setup or communication. Check the BotSeat worker's network and request a new pairing attempt.",
            false,
        );
    }
    (
        "WhatsApp reported an error. Check connection_status and reconnect if needed.",
        false,
    )
}

/// Thread-safe WhatsApp account owner.
pub struct WhatsAppAccount {
    pub backend: Arc<dyn WacliBackend>,
    pub settings: WhatsAppSettings,
    pub inbound_events: Option<Arc<WhatsAppInboundEvents>>,
    state: Arc<Mutex<AccountState>>,
    exclusive: Arc<Mutex<()>>,
    starting_link: Arc<Mutex<bool>>,
}

impl WhatsAppAccount {
    pub fn new(
        backend: Arc<dyn WacliBackend>,
        settings: WhatsAppSettings,
        inbound_events: Option<Arc<WhatsAppInboundEvents>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            backend,
            settings,
            inbound_events,
            state: Arc::new(Mutex::new(AccountState::default())),
            exclusive: Arc::new(Mutex::new(())),
            starting_link: Arc::new(Mutex::new(false)),
        })
    }

    /// Initialize on startup: if already authenticated, immediately launch `sync --follow`.
    pub fn initialize<'a>(
        self: &'a Arc<Self>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), CoreError>> + Send + 'a>>
    {
        Box::pin(async move {
            let _guard = self.exclusive.lock().await;
            {
                let st = self.state.lock().await;
                if st.closed {
                    return Err(CoreError::unavailable(
                        "whatsapp_closing",
                        "WhatsApp connector is shutting down.",
                    ));
                }
                if st.running.is_some()
                    || st.revoked
                    || st.link.as_ref().is_some_and(|l| l.cancelled || l.expired)
                {
                    return Ok(());
                }
            }
            let auth = self
                .backend
                .execute(
                    &["auth".to_owned(), "status".to_owned()],
                    true,
                    Duration::from_secs(20),
                )
                .await?;
            let authenticated = auth
                .get("data")
                .and_then(|d| d.get("authenticated"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if authenticated {
                self.start_locked(RunMode::Sync).await?;
            } else {
                self.state.lock().await.connection = "needs_pairing".to_owned();
            }
            Ok(())
        })
    }

    async fn start_locked(self: &Arc<Self>, mode: RunMode) -> Result<(), CoreError> {
        let now_ms = Utc::now().timestamp_millis();
        let (args, session_id_opt) = {
            let mut st = self.state.lock().await;
            if st.running.is_some() || st.closed {
                return Ok(());
            }
            st.retry_scheduled = false;
            st.mode = Some(mode);
            let sid_opt = if mode == RunMode::Auth {
                st.attempt = st.attempt.saturating_add(1);
                st.generation = 0;
                st.qr_codes = 0;
                let sid = Uuid::new_v4().to_string();
                st.link = Some(LinkSession {
                    session_id: sid.clone(),
                    expires_at_ms: now_ms + PAIRING_SESSION_TTL_MS,
                    completed: false,
                    cancelled: false,
                    expired: false,
                });
                st.diagnostics.clear();
                st.last_warning = None;
                Some(sid)
            } else {
                None
            };
            st.last_exit_code = None;
            st.record(
                match mode {
                    RunMode::Auth => "auth_process_started",
                    RunMode::Sync => "sync_process_started",
                },
                None,
            );
            st.connection = match mode {
                RunMode::Auth => "pairing_starting".to_owned(),
                RunMode::Sync => "connecting".to_owned(),
            };

            let mut cli = match mode {
                RunMode::Auth => vec!["auth".to_owned(), "--idle-exit".to_owned(), "3s".to_owned()],
                RunMode::Sync => vec![
                    "sync".to_owned(),
                    "--follow".to_owned(),
                    "--max-reconnect".to_owned(),
                    "0".to_owned(),
                    "--presence-mode".to_owned(),
                    "quiet".to_owned(),
                    "--stale-threshold".to_owned(),
                    "90s".to_owned(),
                ],
            };
            if mode == RunMode::Sync
                && let Some(ref inbound) = self.inbound_events
            {
                cli.extend(inbound.sync_args());
            }
            (cli, sid_opt)
        };

        let state_for_ev = Arc::clone(&self.state);
        let run_id_holder = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let run_id_ev = Arc::clone(&run_id_holder);

        let running = self.backend.follow(
            args,
            Arc::new(move |ev| {
                let state = Arc::clone(&state_for_ev);
                let expected_id = run_id_ev.load(std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut st = state.lock().await;
                    if st.running.as_ref().is_some_and(|r| r.id == expected_id) {
                        st.handle_event(ev);
                    }
                });
            }),
        )?;
        run_id_holder.store(running.id, std::sync::atomic::Ordering::SeqCst);
        let this_id = running.id;

        {
            let mut st = self.state.lock().await;
            st.running = Some(Arc::clone(&running));
        }

        // Fixed 10-minute pairing deadline timer
        if let Some(sid) = session_id_opt {
            let acct = Arc::clone(self);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(PAIRING_SESSION_TTL_MS as u64)).await;
                let _ex = acct.exclusive.lock().await;
                let should_expire = {
                    let mut st = acct.state.lock().await;
                    if let Some(ref mut l) = st.link
                        && l.session_id == sid
                        && !l.completed
                        && !l.cancelled
                    {
                        l.expired = true;
                        true
                    } else {
                        false
                    }
                };
                if should_expire {
                    acct.stop_locked().await;
                    acct.state.lock().await.connection = "pairing_expired".to_owned();
                }
            });
        }

        // Process exit monitor: transitions auth->sync on exit 0, retries sync up to 3x on unexpected crash
        let acct_exit = Arc::clone(self);
        tokio::spawn(async move {
            let code = running.wait_done().await;
            let action = {
                let mut st = acct_exit.state.lock().await;
                if st.running.as_ref().is_none_or(|r| r.id != this_id) {
                    return;
                }
                st.last_exit_code = code;
                st.record(
                    match mode {
                        RunMode::Auth => "auth_process_exited",
                        RunMode::Sync => "sync_process_exited",
                    },
                    None,
                );
                st.running = None;
                st.mode = None;
                st.invalidate_challenge();
                if st.closed || st.revoked {
                    None
                } else if mode == RunMode::Auth && code == Some(0) {
                    // Keep `recovering` / `syncing` active across the auth->sync handoff window
                    // so concurrent `whatsapp_link_status` polls never mistake the handoff for expiry.
                    st.connection = "bootstrapping".to_owned();
                    st.retry_scheduled = true;
                    Some((Duration::from_millis(0), true))
                } else {
                    st.connection = "stopped".to_owned();
                    if st.last_error.is_none() {
                        st.last_error = Some(if code == Some(0) {
                            "Sync stopped. Check storage limits and restart_sync.".to_owned()
                        } else {
                            "Sync exited unexpectedly. Check connection_status; writes are never automatically retried.".to_owned()
                        });
                    }
                    if mode == RunMode::Sync
                        && code != Some(0)
                        && !st.terminal_error
                        && st.retries < MAX_SYNC_RETRIES
                    {
                        st.retries += 1;
                        st.retry_scheduled = true;
                        Some((Duration::from_secs(5 * u64::from(st.retries)), false))
                    } else {
                        None
                    }
                }
            };

            if let Some((delay, after_auth)) = action {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if acct_exit.initialize().await.is_err() {
                    let mut st = acct_exit.state.lock().await;
                    st.last_error = Some(if after_auth {
                        "Pairing finished, but sync could not restart. Use restart_sync.".to_owned()
                    } else {
                        "WhatsApp recovery failed. Check connection status and reconnect."
                            .to_owned()
                    });
                }
            }
        });

        Ok(())
    }

    async fn stop_locked(&self) {
        let running = {
            let mut st = self.state.lock().await;
            st.mode = None;
            st.retry_scheduled = false;
            st.invalidate_challenge();
            st.running.take()
        };
        if let Some(r) = running {
            r.stop().await;
        }
    }

    /// Inspect account pairing, background sync, storage, and local history health (non-blocking read).
    pub async fn status(&self) -> Result<Value, CoreError> {
        let auth = self
            .backend
            .execute(
                &["auth".to_owned(), "status".to_owned()],
                true,
                Duration::from_secs(20),
            )
            .await?;
        let revoked = self.state.lock().await.revoked;
        let authenticated = auth
            .get("data")
            .and_then(|d| d.get("authenticated"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && !revoked;
        let linked_jid = auth
            .get("data")
            .and_then(|d| d.get("linked_jid"))
            .cloned()
            .unwrap_or(Value::Null);

        let doctor = if authenticated {
            self.backend
                .execute(&["doctor".to_owned()], true, Duration::from_secs(20))
                .await
                .ok()
                .and_then(|v| v.get("data").cloned())
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        };

        let st = self.state.lock().await;
        let now_ms = Utc::now().timestamp_millis();
        let pairing_json = st.pairing.as_ref().map(|p| {
            json!({
                "kind": p.kind,
                "generation": p.generation,
                "requires_rescan": p.rescan_required,
                "generated_at": DateTime::from_timestamp_millis(p.generated_at_ms).map(|d| d.to_rfc3339()),
                "expires_at": DateTime::from_timestamp_millis(p.expires_at_ms).map(|d| d.to_rfc3339()),
            })
        });

        Ok(json!({
            "account_id": self.settings.account_id,
            "subscription_account_key": self.settings.account_key,
            "incoming_message_events": self.inbound_events.is_some(),
            "authenticated": authenticated,
            "linked_jid": linked_jid,
            "connection_state": st.connection,
            "sync_running": st.running.is_some() && st.mode == Some(RunMode::Sync),
            "pairing_running": st.running.is_some() && st.mode == Some(RunMode::Auth),
            "pairing_available": st.pairing.as_ref().is_some_and(|p| p.expires_at_ms > now_ms),
            "pairing": pairing_json,
            "pairing_attempt": st.attempt,
            "last_exit_code": st.last_exit_code,
            "diagnostics": st.diagnostics.iter().cloned().collect::<Vec<_>>(),
            "read_only": self.settings.read_only,
            "last_event_at": st.last_event_at,
            "last_warning": st.last_warning,
            "last_error": st.last_error,
            "local_health": doctor,
            "history_scope": "retained_local_archive",
            "instructions": if authenticated {
                "Read results describe retained local history. A running process or local doctor result does not certify freshness or complete history."
            } else {
                "Open this account in BotSeat settings to link WhatsApp. Connector availability does not mean WhatsApp is paired."
            }
        }))
    }

    /// Host-only: start QR pairing in account settings (`whatsapp_start_link`).
    pub async fn start_link(self: &Arc<Self>) -> Result<Value, CoreError> {
        {
            let mut in_flight = self.starting_link.lock().await;
            if *in_flight {
                // Return current active challenge if already starting
                let st = self.state.lock().await;
                if let Some(ref l) = st.link {
                    let now_ms = Utc::now().timestamp_millis();
                    let ch = st.challenge_payload(now_ms);
                    return Ok(json!({
                        "sessionId": l.session_id,
                        "qrCodeDataUrl": ch["qrCodeDataUrl"],
                        "expiresAt": ch["expiresAt"],
                        "sessionExpiresAt": l.expires_at_ms,
                        "challengeGeneration": st.generation,
                    }));
                }
            }
            *in_flight = true;
        }

        let res = self.start_link_inner().await;
        *self.starting_link.lock().await = false;
        res
    }

    async fn start_link_inner(self: &Arc<Self>) -> Result<Value, CoreError> {
        if let Err(err) = self.pair().await {
            // Reconnecting a persisted account may need a moment to open its sync delegate.
            let auth = self
                .backend
                .execute(
                    &["auth".to_owned(), "status".to_owned()],
                    true,
                    Duration::from_secs(15),
                )
                .await
                .ok();
            let authenticated = auth
                .as_ref()
                .and_then(|v| v.get("data"))
                .and_then(|d| d.get("authenticated"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let revoked = self.state.lock().await.revoked;
            if authenticated && !revoked {
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    if self
                        .link_status()
                        .await
                        .ok()
                        .and_then(|v| v.get("linked").and_then(Value::as_bool))
                        == Some(true)
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            return Err(err);
        }

        let st = self.state.lock().await;
        let now_ms = Utc::now().timestamp_millis();
        let Some(ref session) = st.link else {
            return Err(CoreError::unavailable(
                "device_link_interrupted",
                "Device approval was interrupted. Connect again for a new code.",
            ));
        };
        if session.cancelled || session.expired || session.expires_at_ms <= now_ms {
            return Err(CoreError::unavailable(
                "device_link_interrupted",
                "Device approval was interrupted. Connect again for a new code.",
            ));
        }
        if st.running.is_none() {
            return Err(CoreError::unavailable(
                "device_link_stopped",
                st.last_error.clone().unwrap_or_else(|| {
                    "Device approval stopped. Connect again for a new code.".to_owned()
                }),
            ));
        }
        let ch = st.challenge_payload(now_ms);
        Ok(json!({
            "sessionId": session.session_id,
            "qrCodeDataUrl": ch["qrCodeDataUrl"],
            "expiresAt": ch["expiresAt"],
            "sessionExpiresAt": session.expires_at_ms,
            "challengeGeneration": st.generation,
        }))
    }

    async fn pair(self: &Arc<Self>) -> Result<(), CoreError> {
        {
            let _guard = self.exclusive.lock().await;
            let already_auth_mode = self.state.lock().await.mode == Some(RunMode::Auth);
            if !already_auth_mode {
                let auth = self
                    .backend
                    .execute(
                        &["auth".to_owned(), "status".to_owned()],
                        true,
                        Duration::from_secs(15),
                    )
                    .await?;
                let authenticated = auth
                    .get("data")
                    .and_then(|d| d.get("authenticated"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let revoked = self.state.lock().await.revoked;
                if authenticated && !revoked {
                    // Ensure sync is running so caller can transition to ready
                    if self.state.lock().await.running.is_none() {
                        let _ = self.start_locked(RunMode::Sync).await;
                    }
                    return Err(CoreError::conflict(
                        "whatsapp_already_linked",
                        "This account is already linked. Use connection_status or restart_sync.",
                    ));
                }
                self.stop_locked().await;
                self.backend.reset_revoked_session().await?;
                {
                    let mut st = self.state.lock().await;
                    st.revoked = false;
                    st.last_error = None;
                    st.terminal_error = false;
                }
                self.start_locked(RunMode::Auth).await?;
            }
        }

        // Wait up to 20s for the first QR challenge to arrive
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let done = {
                let st = self.state.lock().await;
                let now_ms = Utc::now().timestamp_millis();
                if st.running.is_none() {
                    if let Some(ref err) = st.last_error {
                        return Err(CoreError::unavailable("whatsapp_pair_failed", err.clone()));
                    }
                    true
                } else {
                    st.connection == "bootstrapping"
                        || st
                            .pairing
                            .as_ref()
                            .is_some_and(|p| p.expires_at_ms > now_ms)
                }
            };
            if done {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    /// Host-only: continue background device approval (`whatsapp_finish_link`).
    pub async fn finish_link(&self, session_id: &str) -> Result<Value, CoreError> {
        let _guard = self.exclusive.lock().await;
        let st = self.state.lock().await;
        let now_ms = Utc::now().timestamp_millis();
        let Some(ref session) = st.link else {
            return Err(CoreError::conflict(
                "device_link_inactive",
                "This device approval is no longer active.",
            ));
        };
        if session.session_id != session_id
            || session.cancelled
            || session.expired
            || session.expires_at_ms <= now_ms
        {
            return Err(CoreError::conflict(
                "device_link_inactive",
                "This device approval is no longer active.",
            ));
        }
        Ok(json!({
            "sessionId": session_id,
            "pending": !session.completed,
        }))
    }

    /// Host-only: inspect device approval & collector readiness (`whatsapp_link_status`).
    pub async fn link_status(&self) -> Result<Value, CoreError> {
        let _guard = self.exclusive.lock().await;
        let now_ms = Utc::now().timestamp_millis();
        let expired_now = {
            let mut st = self.state.lock().await;
            if let Some(ref mut session) = st.link
                && !session.completed
                && session.expires_at_ms <= now_ms
            {
                session.expired = true;
                true
            } else {
                false
            }
        };
        if expired_now {
            self.stop_locked().await;
            self.state.lock().await.connection = "pairing_expired".to_owned();
        }

        let (identity, cancelled_or_expired, revoked) = {
            let st = self.state.lock().await;
            let sid = st.link.as_ref().map(|l| l.session_id.clone());
            let ce = st.link.as_ref().is_some_and(|l| l.cancelled || l.expired);
            (sid, ce, st.revoked)
        };
        if cancelled_or_expired {
            let mut out = json!({ "linked": false, "linking": false });
            if let Some(sid) = identity {
                out["sessionId"] = json!(sid);
            }
            return Ok(out);
        }

        let auth = self
            .backend
            .execute(
                &["auth".to_owned(), "status".to_owned()],
                true,
                Duration::from_secs(15),
            )
            .await?;
        let authenticated = auth
            .get("data")
            .and_then(|d| d.get("authenticated"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && !revoked;
        let ready = authenticated && self.sync_ready().await;

        let now_ms = Utc::now().timestamp_millis();
        if ready {
            let mut st = self.state.lock().await;
            if let Some(ref mut l) = st.link {
                l.completed = true;
            }
            let mut out = json!({ "linked": true, "linking": false });
            if let Some(sid) = identity {
                out["sessionId"] = json!(sid);
            }
            return Ok(out);
        }

        let mut st = self.state.lock().await;
        if st
            .pairing
            .as_ref()
            .is_some_and(|p| p.expires_at_ms <= now_ms)
        {
            st.invalidate_challenge();
        }
        let linking = st
            .link
            .as_ref()
            .is_some_and(|l| !l.completed && !l.cancelled && !l.expired)
            && st.running.is_some()
            && !st.revoked
            && !st.terminal_error;

        let phase = if authenticated
            || st.connection == "bootstrapping"
            || (st.mode == Some(RunMode::Sync) && st.running.is_some())
        {
            "syncing"
        } else if st.pairing.is_some() {
            "awaiting_scan"
        } else {
            "starting"
        };

        let mut out = json!({
            "linked": false,
            "linking": linking,
            "phase": phase,
            "connectionState": st.connection,
        });
        if let Some(sid) = identity {
            out["sessionId"] = json!(sid);
        }
        if linking {
            let ch = st.challenge_payload(now_ms);
            out["challenge"] = json!({
                "generation": st.generation,
                "qrCodeDataUrl": ch["qrCodeDataUrl"],
                "expiresAt": ch["expiresAt"],
            });
        }
        if authenticated
            && !linking
            && !st.terminal_error
            && !st.revoked
            && (st.running.is_some()
                || st.retry_scheduled
                || st.connection == "bootstrapping"
                || st.connection == "connecting")
        {
            out["recovering"] = json!(true);
        }
        if let Some(ref err) = st.last_error
            && !linking
        {
            out["authorizationError"] = json!(err);
        }
        Ok(out)
    }

    /// Host-only: cancel matching device approval (`whatsapp_cancel_link`).
    pub async fn cancel_link(&self, session_id: &str) -> Result<Value, CoreError> {
        let _guard = self.exclusive.lock().await;
        let matched = {
            let mut st = self.state.lock().await;
            if let Some(ref mut l) = st.link
                && l.session_id == session_id
            {
                l.cancelled = true;
                true
            } else {
                false
            }
        };
        if !matched {
            return Ok(json!({ "cancelled": false }));
        }
        self.stop_locked().await;
        self.state.lock().await.connection = "needs_pairing".to_owned();
        Ok(json!({ "cancelled": true }))
    }

    /// Host-only: shut down account cleanly before private state removal (`whatsapp_remove_account`).
    pub async fn remove_account(&self) -> Result<Value, CoreError> {
        self.close().await;
        Ok(json!({ "removed": true }))
    }

    /// Restart background sync without pairing or sending messages.
    pub async fn restart(self: &Arc<Self>) -> Result<Value, CoreError> {
        let _guard = self.exclusive.lock().await;
        let auth = self
            .backend
            .execute(
                &["auth".to_owned(), "status".to_owned()],
                true,
                Duration::from_secs(15),
            )
            .await?;
        let authenticated = auth
            .get("data")
            .and_then(|d| d.get("authenticated"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let revoked = self.state.lock().await.revoked;
        if !authenticated || revoked {
            return Err(CoreError::conflict(
                "whatsapp_needs_pairing",
                "This account needs pairing. Link this account in BotSeat settings.",
            ));
        }
        self.stop_locked().await;
        {
            let mut st = self.state.lock().await;
            st.retries = 0;
            st.last_error = None;
            st.terminal_error = false;
        }
        self.start_locked(RunMode::Sync).await?;
        Ok(json!({ "restarting": true }))
    }

    /// Execute a read-only CLI query (`--read-only`; never sends read receipts; never queues behind writes).
    pub async fn read(&self, args: &[String]) -> Result<Value, CoreError> {
        self.backend
            .execute(args, true, Duration::from_secs(45))
            .await
    }

    async fn sync_ready(&self) -> bool {
        let running_id = {
            let st = self.state.lock().await;
            if st.mode != Some(RunMode::Sync) || st.connection != "connected" {
                return false;
            }
            match st.running.as_ref() {
                Some(r) => r.id,
                None => return false,
            }
        };
        if !self.backend.probe_send_socket().await {
            return false;
        }
        let st = self.state.lock().await;
        st.running.as_ref().is_some_and(|r| r.id == running_id) && st.connection == "connected"
    }

    async fn ready_to_write_locked(self: &Arc<Self>) -> Result<(), CoreError> {
        if self.settings.read_only {
            return Err(CoreError::forbidden(
                "whatsapp_read_only",
                "This WhatsApp account is configured for read-only access.",
            ));
        }
        {
            let st = self.state.lock().await;
            if st.closed {
                return Err(CoreError::unavailable(
                    "whatsapp_closing",
                    "WhatsApp connector is shutting down.",
                ));
            }
            if st.revoked {
                return Err(CoreError::conflict(
                    "whatsapp_logged_out",
                    "The linked device was logged out. Link this account in BotSeat settings.",
                ));
            }
            if st.mode == Some(RunMode::Auth) {
                return Err(CoreError::conflict(
                    "whatsapp_pairing_in_progress",
                    "Pairing or initial sync is still running. Check connection_status before sending.",
                ));
            }
        }
        let auth = self
            .backend
            .execute(
                &["auth".to_owned(), "status".to_owned()],
                true,
                Duration::from_secs(15),
            )
            .await?;
        let authenticated = auth
            .get("data")
            .and_then(|d| d.get("authenticated"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !authenticated {
            return Err(CoreError::conflict(
                "whatsapp_needs_pairing",
                "Link this account in BotSeat settings first.",
            ));
        }
        if self.state.lock().await.running.is_none() {
            self.start_locked(RunMode::Sync).await?;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if self.sync_ready().await {
                return Ok(());
            }
            if self.state.lock().await.running.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(CoreError::unavailable(
            "whatsapp_sync_not_ready",
            "WhatsApp sync is not ready to send yet. No send was attempted. Check connection_status and try after startup finishes.",
        ))
    }

    /// Execute a single write command serialized behind `exclusive`. NEVER automatically retried!
    pub async fn write(
        self: &Arc<Self>,
        args: &[String],
        timeout: Duration,
    ) -> Result<Value, CoreError> {
        let _guard = self.exclusive.lock().await;
        self.ready_to_write_locked().await?;
        self.backend.execute(args, false, timeout).await
    }

    /// Pause sync, run bounded history backfill (90s), and unconditionally resume sync afterwards.
    pub async fn backfill(self: &Arc<Self>, args: &[String]) -> Result<Value, CoreError> {
        let _guard = self.exclusive.lock().await;
        self.ready_to_write_locked().await?;
        self.stop_locked().await;
        let res = self
            .backend
            .execute(args, false, Duration::from_secs(90))
            .await;
        let should_resume = {
            let st = self.state.lock().await;
            !st.closed && !st.revoked
        };
        if should_resume {
            let _ = self.start_locked(RunMode::Sync).await;
        }
        res
    }

    /// Gracefully shut down background sync, child processes, and loopback webhook server.
    pub async fn close(&self) {
        self.state.lock().await.closed = true;
        self.stop_locked().await;
        self.backend.close().await;
        if let Some(ref inbound) = self.inbound_events {
            inbound.close().await;
        }
    }
}

//! Server-side VNC one-time ticket store, Origin validator, and pure-Rust RFB 3.8
//! frame-level read-only proxy (`Spec 007` §2 / `FP-051`).
//!
//! Security & Chaos invariants (`C-1` .. `C-6`, `P1-2` .. `P1-4`):
//! - 32-byte CSPRNG one-time ticket (`ticket.<43-char base64url>`), 30s TTL, max 256 pending.
//! - Atomic delete-on-upgrade BEFORE any async check (replay always fails 403).
//! - Max 3 concurrent viewers per bot (429).
//! - URL query carries ZERO session tokens and ZERO VNC passwords.
//! - `RfbClientMessages` splits arbitrary WS chunks into exact RFB frames; read-only viewers
//!   silently drop ALL input frames (`4/5/6/250/251/255`) without replay; unknown extensions
//!   or > 1 MiB frames trigger Fail-Closed WS `1003` close.
//! - Serialized async `mayInput` check buffers any client WS frames arriving while auth is in
//!   flight into a `VecDeque` (zero bytes dropped, exact order preserved), drops in-flight input
//!   if viewer disconnects (`C-4`), keeps framebuffer streaming alive on generation transfer (`C-5`),
//!   and Fail-Closed disconnects on auth channel network errors (`C-6`).
//! - Dedicated client writer task tracks TRUE cumulative queued+in-flight bytes; exceeding 4 MiB
//!   triggers orderly WS `1013` backpressure disconnect (`P1-4`).
//! - Periodic 15s PG `sessions` re-check & instant `revoke_session` / `revoke_bot` / `revoke_all` (WS `1008`).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::extract::ws::{CloseFrame, Message as AxumWsMsg, WebSocket};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::rfb::RfbClientMessages;
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::{connect_async, tungstenite::Message as TungMsg};
use tokio_util::sync::CancellationToken;

pub const VNC_SUBPROTOCOL: &str = "botseat-vnc";
pub const VNC_TICKET_PREFIX: &str = "ticket.";
pub const VNC_TICKET_TTL: Duration = Duration::from_secs(30);
pub const VNC_MAX_PENDING_TICKETS: usize = 256;
pub const VNC_MAX_VIEWERS_PER_BOT: usize = 3;
pub const VNC_SESSION_RECHECK_INTERVAL: Duration = Duration::from_secs(15);
pub const VNC_MAX_FRAME_BYTES: usize = 1_048_576;
pub const VNC_BACKPRESSURE_LIMIT_BYTES: usize = 4 * 1024 * 1024;
pub const VNC_UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedVncTicket {
    pub path: String,
    pub protocols: Vec<String>,
    pub password: String,
    pub expires_in_ms: u64,
}

#[derive(Debug, Clone)]
pub struct PendingVncTicket {
    pub token: String,
    pub bot_id: String,
    pub user_id: String,
    pub session_id: Option<String>,
    pub expected_origin: Option<String>,
    pub upstream_ws_url: String,
    pub control_check_url: String,
    pub control_token: Option<String>,
    pub control_id: Option<String>,
    pub generation: Option<u64>,
    pub issued_at: Instant,
}

/// Result of checking whether a VNC viewer is allowed to emit an RFB input frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAuthDecision {
    Allowed,
    DeniedReadOnly,
    AuthChannelError,
}

/// Pluggable async control-lease & session validator (HTTP+PG implementation + chaos-test mocks).
#[async_trait]
pub trait VncControlAuthorizer: Send + Sync {
    async fn check_may_input(
        &self,
        control_check_url: &str,
        control_token: Option<&str>,
        bot_id: &str,
        control_id: Option<&str>,
        generation: Option<u64>,
    ) -> ControlAuthDecision;

    async fn is_session_valid(&self, _session_id: Option<&str>) -> bool {
        true
    }
}

/// Production HTTP + PostgreSQL authorizer calling `POST /v1/screens/:botId/control` on
/// `botseat-computer` and verifying live `sessions` rows on periodic 15s re-checks (`P1-3`).
pub struct HttpVncControlAuthorizer {
    http: reqwest::Client,
    control_token: Option<String>,
    pool: Option<PgPool>,
}

impl HttpVncControlAuthorizer {
    pub fn new(control_token: Option<String>) -> Self {
        Self::with_pool(control_token, None)
    }

    pub fn with_pool(control_token: Option<String>, pool: Option<PgPool>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            control_token,
            pool,
        }
    }
}

#[async_trait]
impl VncControlAuthorizer for HttpVncControlAuthorizer {
    async fn check_may_input(
        &self,
        control_check_url: &str,
        control_token: Option<&str>,
        _bot_id: &str,
        control_id: Option<&str>,
        generation: Option<u64>,
    ) -> ControlAuthDecision {
        if control_id.is_none() {
            return ControlAuthDecision::DeniedReadOnly;
        }
        let mut req = self.http.post(control_check_url).json(&serde_json::json!({
            "controlId": control_id,
            "generation": generation,
        }));
        let effective_token = control_token
            .filter(|s| !s.is_empty())
            .or_else(|| self.control_token.as_deref().filter(|s| !s.is_empty()));
        if let Some(tok) = effective_token {
            req = req.bearer_auth(tok);
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<serde_json::Value>().await {
                    Ok(v) if v.get("allowed").and_then(|a| a.as_bool()) == Some(true) => {
                        ControlAuthDecision::Allowed
                    }
                    Ok(_) => ControlAuthDecision::DeniedReadOnly,
                    Err(err) => {
                        tracing::warn!(
                            url = %control_check_url,
                            error = %err,
                            "VNC control check returned invalid JSON"
                        );
                        ControlAuthDecision::AuthChannelError
                    }
                }
            }
            Ok(resp) => {
                tracing::warn!(
                    url = %control_check_url,
                    status = %resp.status(),
                    "VNC control check rejected by computer control plane"
                );
                ControlAuthDecision::AuthChannelError
            }
            Err(err) => {
                tracing::warn!(
                    url = %control_check_url,
                    error = %err,
                    "VNC control check request failed"
                );
                ControlAuthDecision::AuthChannelError
            }
        }
    }

    /// Real PG17 `sessions` validity check executed every 15 seconds while a VNC stream is open (`P1-3`).
    async fn is_session_valid(&self, session_id: Option<&str>) -> bool {
        let (Some(sid), Some(pool)) = (session_id, &self.pool) else {
            return true;
        };
        let res: Result<bool, sqlx::Error> = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = $1 AND revoked_at IS NULL AND expires_at > now())",
        )
        .bind(sid)
        .fetch_one(pool)
        .await;
        res.unwrap_or(false)
    }
}

struct ActiveViewerConn {
    conn_id: String,
    bot_id: String,
    session_id: Option<String>,
    cancel: CancellationToken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketError {
    TooManyTickets,
    TooManyViewers,
    InvalidProtocol,
    InvalidOrExpiredTicket,
    OriginMismatch,
}

/// Normalize transparent native desktop/mobile Origins (`file://`, `null`, `http://botseat-vnc.invalid`).
pub fn normalize_vnc_origin(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("null")
        || trimmed.starts_with("file://")
        || trimmed.eq_ignore_ascii_case("http://botseat-vnc.invalid")
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Central VNC ticket issuer, concurrency limiter, and live connection revocation registry.
pub struct ScreenVncProxy {
    pending_tickets: Mutex<HashMap<String, PendingVncTicket>>,
    active_conns: Mutex<Vec<ActiveViewerConn>>,
    authorizer: Arc<dyn VncControlAuthorizer>,
    recheck_interval: Duration,
    backpressure_limit_bytes: usize,
}

impl ScreenVncProxy {
    pub fn new(control_token: Option<String>) -> Self {
        Self::with_authorizer(Arc::new(HttpVncControlAuthorizer::new(control_token)))
    }

    pub fn new_with_pool(control_token: Option<String>, pool: PgPool) -> Self {
        Self::with_authorizer(Arc::new(HttpVncControlAuthorizer::with_pool(
            control_token,
            Some(pool),
        )))
    }

    pub fn with_authorizer(authorizer: Arc<dyn VncControlAuthorizer>) -> Self {
        Self {
            pending_tickets: Mutex::new(HashMap::new()),
            active_conns: Mutex::new(Vec::new()),
            authorizer,
            recheck_interval: VNC_SESSION_RECHECK_INTERVAL,
            backpressure_limit_bytes: VNC_BACKPRESSURE_LIMIT_BYTES,
        }
    }

    pub fn with_session_recheck_interval(mut self, interval: Duration) -> Self {
        self.recheck_interval = interval;
        self
    }

    pub fn with_backpressure_limit_bytes(mut self, limit_bytes: usize) -> Self {
        self.backpressure_limit_bytes = limit_bytes;
        self
    }

    pub fn authorizer(&self) -> &Arc<dyn VncControlAuthorizer> {
        &self.authorizer
    }

    /// Issue a 32-byte base64url (43-char) single-use ticket valid for 30s (max 256 pending).
    #[allow(clippy::too_many_arguments)]
    pub fn issue_ticket(
        &self,
        bot_id: String,
        user_id: String,
        session_id: Option<String>,
        request_origin: Option<&str>,
        upstream_ws_url: String,
        control_check_url: String,
        control_token: Option<String>,
        viewer_password: String,
        control_id: Option<String>,
        generation: Option<u64>,
    ) -> Result<IssuedVncTicket, TicketError> {
        let mut map = self.pending_tickets.lock().expect("vnc tickets mutex");
        let now = Instant::now();
        map.retain(|_, t| now.saturating_duration_since(t.issued_at) < VNC_TICKET_TTL);

        if map.len() >= VNC_MAX_PENDING_TICKETS {
            return Err(TicketError::TooManyTickets);
        }

        let mut rand_bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut rand_bytes);
        let token = URL_SAFE_NO_PAD.encode(rand_bytes);
        debug_assert_eq!(token.len(), 43);

        let entry = PendingVncTicket {
            token: token.clone(),
            bot_id: bot_id.clone(),
            user_id,
            session_id,
            expected_origin: normalize_vnc_origin(request_origin),
            upstream_ws_url,
            control_check_url,
            control_token,
            control_id,
            generation,
            issued_at: now,
        };
        map.insert(token.clone(), entry);

        Ok(IssuedVncTicket {
            path: format!("/api/v0/bots/{bot_id}/screen/vnc"),
            protocols: vec![
                VNC_SUBPROTOCOL.to_owned(),
                format!("{VNC_TICKET_PREFIX}{token}"),
            ],
            password: viewer_password,
            expires_in_ms: VNC_TICKET_TTL.as_millis() as u64,
        })
    }

    /// Atomically consume a ticket from `Sec-WebSocket-Protocol` BEFORE any async upgrade work,
    /// enforcing Origin equality and the 3-concurrent-viewer-per-bot cap.
    pub fn consume_ticket_and_reserve_slot(
        &self,
        bot_id: &str,
        sec_ws_protocol_header: Option<&str>,
        request_origin: Option<&str>,
    ) -> Result<(PendingVncTicket, ViewerSlotGuard), TicketError> {
        let raw_protos = sec_ws_protocol_header.ok_or(TicketError::InvalidProtocol)?;
        let mut has_vnc_proto = false;
        let mut ticket_token: Option<String> = None;

        for part in raw_protos.split(',').map(str::trim) {
            if part == VNC_SUBPROTOCOL {
                has_vnc_proto = true;
            } else if let Some(tok) = part.strip_prefix(VNC_TICKET_PREFIX)
                && tok.len() == 43
                && tok
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                ticket_token = Some(tok.to_owned());
            }
        }
        if !has_vnc_proto {
            return Err(TicketError::InvalidProtocol);
        }
        let token = ticket_token.ok_or(TicketError::InvalidOrExpiredTicket)?;

        // Atomic delete BEFORE checking anything else -> concurrent replay ALWAYS fails!
        let ticket = {
            let mut map = self.pending_tickets.lock().expect("vnc tickets mutex");
            map.remove(&token)
        }
        .ok_or(TicketError::InvalidOrExpiredTicket)?;

        if ticket.issued_at.elapsed() >= VNC_TICKET_TTL || ticket.bot_id != bot_id {
            return Err(TicketError::InvalidOrExpiredTicket);
        }

        let actual_origin = normalize_vnc_origin(request_origin);
        if ticket.expected_origin != actual_origin {
            return Err(TicketError::OriginMismatch);
        }

        let conn_id = uuid::Uuid::now_v7().to_string();
        let cancel = CancellationToken::new();
        {
            let mut conns = self.active_conns.lock().expect("vnc conns mutex");
            let bot_viewers = conns.iter().filter(|c| c.bot_id == bot_id).count();
            if bot_viewers >= VNC_MAX_VIEWERS_PER_BOT {
                return Err(TicketError::TooManyViewers);
            }
            conns.push(ActiveViewerConn {
                conn_id: conn_id.clone(),
                bot_id: bot_id.to_owned(),
                session_id: ticket.session_id.clone(),
                cancel: cancel.clone(),
            });
        }

        Ok((
            ticket,
            ViewerSlotGuard {
                conn_id,
                cancel,
                proxy_conns_removed: false,
            },
        ))
    }

    pub fn release_viewer_slot(&self, conn_id: &str) {
        self.active_conns
            .lock()
            .expect("vnc conns mutex")
            .retain(|c| c.conn_id != conn_id);
    }

    /// Immediately terminate all active VNC viewer connections belonging to `session_id` (WS `1008`).
    pub fn revoke_session(&self, session_id: &str) -> usize {
        let conns = self.active_conns.lock().expect("vnc conns mutex");
        let mut count = 0;
        for c in conns.iter() {
            if c.session_id.as_deref() == Some(session_id) {
                c.cancel.cancel();
                count += 1;
            }
        }
        count
    }

    /// Immediately terminate ALL active VNC viewer connections (e.g., owner credential reset).
    pub fn revoke_all(&self) -> usize {
        let conns = self.active_conns.lock().expect("vnc conns mutex");
        let count = conns.len();
        for c in conns.iter() {
            c.cancel.cancel();
        }
        count
    }

    /// Immediately terminate all active VNC viewer connections watching `bot_id` (WS `1008`).
    pub fn revoke_bot(&self, bot_id: &str) -> usize {
        let conns = self.active_conns.lock().expect("vnc conns mutex");
        let mut count = 0;
        for c in conns.iter() {
            if c.bot_id == bot_id {
                c.cancel.cancel();
                count += 1;
            }
        }
        count
    }

    pub fn active_viewer_count(&self, bot_id: &str) -> usize {
        self.active_conns
            .lock()
            .expect("vnc conns mutex")
            .iter()
            .filter(|c| c.bot_id == bot_id)
            .count()
    }

    /// Run the bidirectional RFB 3.8 filtered WebSocket bridge between viewer and upstream x11vnc.
    pub async fn run_bridge(
        self: Arc<Self>,
        client_ws: WebSocket,
        ticket: PendingVncTicket,
        mut slot: ViewerSlotGuard,
    ) {
        let cancel = slot.cancel.clone();
        let conn_id = slot.conn_id.clone();

        let connect_res = tokio::time::timeout(
            VNC_UPSTREAM_CONNECT_TIMEOUT,
            connect_async(&ticket.upstream_ws_url),
        )
        .await;

        let (upstream_ws, _) = match connect_res {
            Ok(Ok(pair)) => pair,
            _ => {
                let mut client_ws = client_ws;
                let _ = client_ws
                    .send(AxumWsMsg::Close(Some(CloseFrame {
                        code: 1011,
                        reason: "upstream VNC unavailable".into(),
                    })))
                    .await;
                self.release_viewer_slot(&conn_id);
                slot.proxy_conns_removed = true;
                return;
            }
        };

        let (mut client_sink, mut client_stream) = client_ws.split();
        let (mut up_sink, mut up_stream) = upstream_ws.split();

        let (close_tx, mut close_rx) = oneshot::channel::<(u16, &'static str)>();
        let mut close_tx_opt = Some(close_tx);

        // True cumulative backpressure (`P1-4`): dedicated client writer task decrements
        // `queued_bytes` ONLY after `client_sink.send` completes!
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(AxumWsMsg, usize)>();
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let backpressure_limit = self.backpressure_limit_bytes;

        let writer_cancel = cancel.clone();
        let writer_queued = Arc::clone(&queued_bytes);
        let mut client_writer_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = writer_cancel.cancelled() => {
                        let _ = client_sink.send(AxumWsMsg::Close(Some(CloseFrame {
                            code: 1008,
                            reason: "session or environment revoked".into(),
                        }))).await;
                        break;
                    }
                    res = &mut close_rx => {
                        if let Ok((code, reason)) = res {
                            let _ = client_sink.send(AxumWsMsg::Close(Some(CloseFrame {
                                code,
                                reason: reason.into(),
                            }))).await;
                        }
                        break;
                    }
                    item = out_rx.recv() => {
                        match item {
                            Some((msg, byte_len)) => {
                                let is_close = matches!(msg, AxumWsMsg::Close(_));
                                let send_res = client_sink.send(msg).await;
                                if byte_len > 0 {
                                    writer_queued.fetch_sub(byte_len, Ordering::SeqCst);
                                }
                                if send_res.is_err() || is_close {
                                    break;
                                }
                            }
                            None => {
                                let _ = client_sink.send(AxumWsMsg::Close(None)).await;
                                break;
                            }
                        }
                    }
                }
            }
        });

        // Task 1: upstream -> client writer queue (strictly enforcing 4 MiB cumulative backpressure)
        let cancel_u2c = cancel.clone();
        let reader_queued = Arc::clone(&queued_bytes);
        let u2c_reader_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel_u2c.cancelled() => break,
                    msg = up_stream.next() => {
                        match msg {
                            Some(Ok(TungMsg::Binary(b))) => {
                                let len = b.len();
                                let new_total = reader_queued.fetch_add(len, Ordering::SeqCst) + len;
                                if new_total > backpressure_limit {
                                    reader_queued.fetch_sub(len, Ordering::SeqCst);
                                    let _ = out_tx.send((
                                        AxumWsMsg::Close(Some(CloseFrame {
                                            code: 1013,
                                            reason: "output backpressure exceeded".into(),
                                        })),
                                        0,
                                    ));
                                    break;
                                }
                                if out_tx.send((AxumWsMsg::Binary(b), len)).is_err() {
                                    reader_queued.fetch_sub(len, Ordering::SeqCst);
                                    break;
                                }
                            }
                            Some(Ok(TungMsg::Ping(p))) => {
                                if out_tx.send((AxumWsMsg::Ping(p), 0)).is_err() {
                                    break;
                                }
                            }
                            Some(Ok(TungMsg::Close(_))) | None | Some(Err(_)) => {
                                let _ = out_tx.send((AxumWsMsg::Close(None), 0));
                                break;
                            }
                            Some(Ok(_)) => {}
                        }
                    }
                }
            }
        });

        // Task 2: client -> upstream (RFB 3.8 framing + serialized async `mayInput` with
        // lossless `VecDeque` buffering during auth wait (`P1-2`) + 15s session recheck (`P1-3`))
        let mut parser = RfbClientMessages::new();
        let mut buffered_client_msgs: VecDeque<AxumWsMsg> = VecDeque::new();
        let mut recheck_tick = tokio::time::interval(self.recheck_interval);
        recheck_tick.tick().await; // skip immediate first tick

        loop {
            let next_msg = if let Some(queued) = buffered_client_msgs.pop_front() {
                Some(Ok(queued))
            } else {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        break;
                    }
                    _ = recheck_tick.tick() => {
                        if !self.authorizer.is_session_valid(ticket.session_id.as_deref()).await {
                            cancel.cancel();
                            break;
                        }
                        continue;
                    }
                    m = client_stream.next() => m,
                }
            };

            match next_msg {
                Some(Ok(AxumWsMsg::Binary(bytes))) => {
                    if bytes.len() > VNC_MAX_FRAME_BYTES {
                        if let Some(tx) = close_tx_opt.take() {
                            let _ = tx.send((1003, "RFB frame exceeds 1 MiB"));
                        }
                        break;
                    }
                    let frames = match parser.push(&bytes) {
                        Ok(f) => f,
                        Err(_) => {
                            if let Some(tx) = close_tx_opt.take() {
                                let _ = tx.send((1003, "unsupported RFB protocol frame"));
                            }
                            break;
                        }
                    };

                    let mut fail_closed = false;
                    for frame in frames {
                        if !frame.is_input {
                            if up_sink
                                .send(TungMsg::Binary(frame.bytes.into()))
                                .await
                                .is_err()
                            {
                                fail_closed = true;
                                break;
                            }
                            continue;
                        }

                        if ticket.control_id.is_none() {
                            // Read-only viewer: silently drop, never replay.
                            continue;
                        }

                        // Strictly serialize async auth check while buffering any arriving client
                        // messages in `buffered_client_msgs` (`P1-2`), and immediately aborting
                        // if client disconnects (`C-4`).
                        let auth_fut = self.authorizer.check_may_input(
                            &ticket.control_check_url,
                            ticket.control_token.as_deref(),
                            &ticket.bot_id,
                            ticket.control_id.as_deref(),
                            ticket.generation,
                        );
                        tokio::pin!(auth_fut);

                        let decision = loop {
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    fail_closed = true;
                                    break ControlAuthDecision::DeniedReadOnly;
                                }
                                d = &mut auth_fut => {
                                    break d;
                                }
                                incoming = client_stream.next() => {
                                    match incoming {
                                        None | Some(Ok(AxumWsMsg::Close(_))) | Some(Err(_)) => {
                                            fail_closed = true;
                                            break ControlAuthDecision::DeniedReadOnly;
                                        }
                                        Some(Ok(other_msg)) => {
                                            buffered_client_msgs.push_back(other_msg);
                                        }
                                    }
                                }
                            }
                        };

                        if fail_closed {
                            break;
                        }

                        match decision {
                            ControlAuthDecision::Allowed => {
                                if up_sink
                                    .send(TungMsg::Binary(frame.bytes.into()))
                                    .await
                                    .is_err()
                                {
                                    fail_closed = true;
                                    break;
                                }
                            }
                            ControlAuthDecision::DeniedReadOnly => {
                                // Generation transferred or read-only: drop input, keep stream alive (`C-5`)!
                            }
                            ControlAuthDecision::AuthChannelError => {
                                if let Some(tx) = close_tx_opt.take() {
                                    let _ = tx.send((1011, "control authorization unavailable"));
                                }
                                fail_closed = true;
                                break;
                            }
                        }
                    }
                    if fail_closed {
                        break;
                    }
                }
                Some(Ok(AxumWsMsg::Ping(p))) => {
                    let _ = up_sink.send(TungMsg::Ping(p)).await;
                }
                Some(Ok(AxumWsMsg::Close(_))) | None | Some(Err(_)) => {
                    break;
                }
                Some(Ok(_)) => {}
            }
        }

        let _ = up_sink.send(TungMsg::Close(None)).await;
        u2c_reader_task.abort();
        if let Some(tx) = close_tx_opt.take() {
            let _ = tx.send((1000, "vnc proxy closed"));
        }
        if tokio::time::timeout(Duration::from_millis(500), &mut client_writer_task)
            .await
            .is_err()
        {
            client_writer_task.abort();
        }
        self.release_viewer_slot(&conn_id);
        slot.proxy_conns_removed = true;
    }
}

pub struct ViewerSlotGuard {
    pub conn_id: String,
    pub cancel: CancellationToken,
    pub proxy_conns_removed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn http_authorizer_prefers_per_ticket_control_token_over_global_none() {
        let app = Router::new().route(
            "/v1/screens/bot-1/control",
            post(|headers: HeaderMap| async move {
                let auth = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok());
                if auth == Some("Bearer per-computer-secret") {
                    (
                        StatusCode::OK,
                        axum::Json(serde_json::json!({ "allowed": true })),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(serde_json::json!({ "error": "unauthorized" })),
                    )
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let url = format!("http://{addr}/v1/screens/bot-1/control");
        let auth = HttpVncControlAuthorizer::new(None);

        assert_eq!(
            auth.check_may_input(
                &url,
                Some("per-computer-secret"),
                "bot-1",
                Some("ctrl-1"),
                Some(1)
            )
            .await,
            ControlAuthDecision::Allowed
        );
        assert_eq!(
            auth.check_may_input(&url, None, "bot-1", Some("ctrl-1"), Some(1))
                .await,
            ControlAuthDecision::AuthChannelError
        );
    }
}

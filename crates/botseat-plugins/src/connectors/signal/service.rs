//! Core Signal account state machine (`Spec 010.7`).
//!
//! Coordinates `signal-cli jsonRpc` connection supervision, single-flight QR device linking
//! (`start_link`, background `finish_link`, `signal_status`, `cancel_link`), account removal,
//! directory reads, ordered replayable message collection + wake event recording, idempotent text
//! sending (persisting `unknown` before RPC and never auto-retrying), and small attachment reads.

use std::sync::Arc;
use std::time::Duration;

use botseat_core::{CoreError, sha256_hex};
use chrono::Utc;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, Notify, mpsc, oneshot};
use tracing::warn;
use uuid::Uuid;

use crate::connectors::signal::directory::directory_page;
use crate::connectors::signal::inbound_events::SignalInboundEvents;
use crate::connectors::signal::release::RECOMMENDED_SIGNAL_CLI_VERSION;
use crate::connectors::signal::rpc::{SignalRpcBackend, SignalRpcFactory};
use crate::connectors::signal::store::{SendOutcome, SignalAccount, SignalStore};
use crate::connectors::whatsapp::qr_png::pairing_png_data_url;

const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(30);
const FINISH_LINK_TIMEOUT: Duration = Duration::from_secs(90);
/// Align QR challenge lifetime with the 90 s `finishLink` window so polling does not flicker.
const LINK_CHALLENGE_TTL_MS: i64 = 90_000;
const LINK_SESSION_TTL_MS: i64 = 600_000;
const MAX_RECONNECT_DELAY_MS: u64 = 30_000;
const MAX_SEND_MESSAGE_CHARS: usize = 16_000;

#[derive(Debug, Clone)]
struct ActiveLinkSession {
    id: String,
    uri: String,
    qr_code_data_url: String,
    expires_at_ms: i64,
    session_expires_at_ms: i64,
    generation: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SignalSendDestination {
    pub recipient: Option<String>,
    pub group_id: Option<String>,
    pub note_to_self: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CanonicalSendPayload<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    group_id: Option<&'a str>,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    note_to_self: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipient: Option<&'a str>,
}

enum InboundWork {
    Envelope(Value),
    Flush(oneshot::Sender<()>),
}

struct ServiceInner {
    rpc: Option<Arc<dyn SignalRpcBackend>>,
    account: Option<SignalAccount>,
    had_linked_account: bool,
    version: Option<String>,
    link: Option<ActiveLinkSession>,
    finishing_session_id: Option<String>,
    link_error: Option<String>,
    link_epoch: u64,
    stopped: bool,
    reconnect_delay_ms: u64,
    reconnect_scheduled: bool,
}

pub struct SignalService {
    store: Arc<SignalStore>,
    inbound: Arc<SignalInboundEvents>,
    account_key: String,
    rpc_factory: SignalRpcFactory,
    base_reconnect_ms: u64,
    inner: Mutex<ServiceInner>,
    connect_lock: Mutex<()>,
    start_link_lock: Mutex<()>,
    reconnect_cancel: Notify,
    inbound_tx: mpsc::UnboundedSender<InboundWork>,
}

impl SignalService {
    pub fn new(
        store: Arc<SignalStore>,
        inbound: Arc<SignalInboundEvents>,
        account_key: String,
        rpc_factory: SignalRpcFactory,
    ) -> Arc<Self> {
        Self::with_reconnect_ms(store, inbound, account_key, rpc_factory, 1_000)
    }

    pub fn with_reconnect_ms(
        store: Arc<SignalStore>,
        inbound: Arc<SignalInboundEvents>,
        account_key: String,
        rpc_factory: SignalRpcFactory,
        base_reconnect_ms: u64,
    ) -> Arc<Self> {
        let had_linked = store.has_bound_identity();
        let (inbound_tx, mut inbound_rx) = mpsc::unbounded_channel::<InboundWork>();

        // Single ordered FIFO consumer for all incoming `receive` notifications:
        // 1. Stage capture onto candidate store (no disk/memory mutation yet)
        // 2. Durably record any wake event into `SignalInboundEvents` first (idempotent by id)
        // 3. Commit staged `store.json` off-reactor — if step 2 fails, store is NOT marked
        //    captured so replay cleanly recovers both store and outbox.
        let worker_store = Arc::clone(&store);
        let worker_inbound = Arc::clone(&inbound);
        tokio::spawn(async move {
            while let Some(item) = inbound_rx.recv().await {
                match item {
                    InboundWork::Envelope(params) => match worker_store.stage_capture(&params) {
                        Ok(Some(mut staged)) => {
                            if let Some(ev) = staged.incoming.take() {
                                let ev_id = ev.id.clone();
                                if let Err(err) = worker_inbound.record(ev).await {
                                    warn!(
                                        event_id = %ev_id,
                                        error_code = %err.code(),
                                        "Failed recording Signal wake event; deferring store commit so replay remains recoverable"
                                    );
                                    continue;
                                }
                            }
                            if staged.changed
                                && let Err(err) = worker_store.commit_capture_async(&params).await
                            {
                                warn!(
                                    error_code = %err.code(),
                                    "Failed persisting Signal message store update"
                                );
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            warn!(
                                error_code = %err.code(),
                                "Failed staging Signal incoming envelope"
                            );
                        }
                    },
                    InboundWork::Flush(done_tx) => {
                        let _ = done_tx.send(());
                    }
                }
            }
        });

        Arc::new(Self {
            store,
            inbound,
            account_key,
            rpc_factory,
            base_reconnect_ms: base_reconnect_ms.max(50),
            inner: Mutex::new(ServiceInner {
                rpc: None,
                account: None,
                had_linked_account: had_linked,
                version: None,
                link: None,
                finishing_session_id: None,
                link_error: None,
                link_epoch: 0,
                stopped: false,
                reconnect_delay_ms: base_reconnect_ms.max(50),
                reconnect_scheduled: false,
            }),
            connect_lock: Mutex::new(()),
            start_link_lock: Mutex::new(()),
            reconnect_cancel: Notify::new(),
            inbound_tx,
        })
    }

    pub fn store(&self) -> &Arc<SignalStore> {
        &self.store
    }

    pub fn inbound(&self) -> &Arc<SignalInboundEvents> {
        &self.inbound
    }

    pub fn account_key(&self) -> &str {
        &self.account_key
    }

    /// Wait until all previously enqueued incoming `receive` envelopes have been processed in order.
    pub async fn flush_pending_inbound(&self) {
        let (tx, rx) = oneshot::channel();
        if self.inbound_tx.send(InboundWork::Flush(tx)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(5), rx).await;
        }
    }

    /// Establish a `signal-cli jsonRpc` connection, load any existing bound account, and subscribe
    /// to live incoming messages.
    pub async fn connect(self: &Arc<Self>) -> Result<(), CoreError> {
        let _guard = self.connect_lock.lock().await;
        {
            let inner = self.inner.lock().await;
            if inner.stopped {
                return Err(CoreError::unavailable(
                    "signal_stopped",
                    "Signal connector has been shut down.",
                ));
            }
            if inner.rpc.as_ref().is_some_and(|r| r.is_connected()) {
                return Ok(());
            }
        }

        let res = self.initialize_rpc().await;
        match res {
            Ok(()) => {
                let mut inner = self.inner.lock().await;
                inner.reconnect_delay_ms = self.base_reconnect_ms;
                Ok(())
            }
            Err(err) => {
                self.schedule_reconnect().await;
                Err(err)
            }
        }
    }

    async fn initialize_rpc(self: &Arc<Self>) -> Result<(), CoreError> {
        let inbound_tx = self.inbound_tx.clone();
        let on_receive: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |params| {
            if inbound_tx.send(InboundWork::Envelope(params)).is_err() {
                warn!("Dropping Signal receive notification after connector shutdown");
            }
        });

        let rpc = (self.rpc_factory)(on_receive)?;
        {
            let mut inner = self.inner.lock().await;
            inner.account = None;
            inner.rpc = Some(Arc::clone(&rpc));
        }

        // Watch child exit and schedule bounded exponential reconnect
        let svc_weak = Arc::downgrade(self);
        let rpc_watch = Arc::clone(&rpc);
        let mut exit_rx = rpc.exit_receiver();
        tokio::spawn(async move {
            while !*exit_rx.borrow() {
                if exit_rx.changed().await.is_err() {
                    break;
                }
            }
            if let Some(svc) = svc_weak.upgrade() {
                let should_reconnect = {
                    let mut inner = svc.inner.lock().await;
                    let is_same = inner
                        .rpc
                        .as_ref()
                        .is_some_and(|cur| Arc::ptr_eq(cur, &rpc_watch));
                    if !inner.stopped && is_same {
                        inner.account = None;
                        inner.link = None;
                        inner.rpc = None;
                        true
                    } else {
                        false
                    }
                };
                if should_reconnect {
                    svc.schedule_reconnect().await;
                }
            }
        });

        let init_result = async {
            let ver_val = rpc
                .request("version", json!({}), DEFAULT_RPC_TIMEOUT)
                .await?;
            let version = ver_val
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_owned);
            {
                let mut inner = self.inner.lock().await;
                inner.version = version;
            }
            self.load_account(&rpc).await
        }
        .await;

        if let Err(err) = init_result {
            rpc.close().await;
            let mut inner = self.inner.lock().await;
            if inner.rpc.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &rpc)) {
                inner.rpc = None;
            }
            return Err(err);
        }
        Ok(())
    }

    fn schedule_reconnect(
        self: &Arc<Self>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let delay_ms = {
                let mut inner = self.inner.lock().await;
                if inner.stopped || inner.reconnect_scheduled {
                    return;
                }
                inner.reconnect_scheduled = true;
                let delay = inner.reconnect_delay_ms;
                inner.reconnect_delay_ms = (delay.saturating_mul(2)).min(MAX_RECONNECT_DELAY_MS);
                delay
            };
            let svc_weak = Arc::downgrade(self);
            tokio::spawn(async move {
                if let Some(svc) = svc_weak.upgrade() {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {
                            {
                                let mut inner = svc.inner.lock().await;
                                inner.reconnect_scheduled = false;
                                if inner.stopped {
                                    return;
                                }
                            }
                            let _ = svc.connect().await;
                        }
                        _ = svc.reconnect_cancel.notified() => {
                            let mut inner = svc.inner.lock().await;
                            inner.reconnect_scheduled = false;
                        }
                    }
                }
            });
        })
    }

    async fn load_account(&self, rpc: &Arc<dyn SignalRpcBackend>) -> Result<(), CoreError> {
        {
            let mut inner = self.inner.lock().await;
            inner.account = None;
        }
        let accounts_val = rpc
            .request("listAccounts", json!({}), DEFAULT_RPC_TIMEOUT)
            .await?;
        let accounts = parse_accounts_list(&accounts_val)?;
        if accounts.len() > 1 {
            return Err(CoreError::validation(
                "signal_multiple_accounts",
                "Each Signal connection state directory may hold at most one account.",
            ));
        }

        let had_linked = self.inner.lock().await.had_linked_account;
        let Some(candidate) = accounts.into_iter().next() else {
            if had_linked {
                return Err(CoreError::unavailable(
                    "signal_account_unavailable",
                    "Linked Signal account is currently unavailable; reconnect or re-link this device if it was unlinked on your phone.",
                ));
            }
            return Ok(());
        };

        self.store.bind_async(&candidate).await?;
        let acct_id = candidate
            .number
            .as_deref()
            .unwrap_or(&candidate.aci)
            .to_owned();
        rpc.request(
            "subscribeReceive",
            json!({ "account": acct_id }),
            DEFAULT_RPC_TIMEOUT,
        )
        .await?;

        let mut inner = self.inner.lock().await;
        if !rpc.is_connected() || !inner.rpc.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, rpc)) {
            return Err(CoreError::unavailable(
                "signal_disconnected",
                "Signal runtime disconnected while activating the linked account.",
            ));
        }
        inner.account = Some(candidate);
        inner.had_linked_account = true;
        inner.link_error = None;
        Ok(())
    }

    /// Host-only device-link & runtime status (`signal_status`).
    pub async fn status(self: &Arc<Self>) -> Result<Value, CoreError> {
        if let Err(err) = self.connect().await {
            if err.code() == "signal_account_unavailable" {
                let mut inner = self.inner.lock().await;
                inner.link_error = Some(err.message().to_owned());
            } else {
                return Err(err);
            }
        }

        let (rpc_opt, selected_opt) = {
            let inner = self.inner.lock().await;
            (inner.rpc.clone(), inner.account.clone())
        };

        if let (Some(rpc), Some(selected)) = (rpc_opt.as_ref(), selected_opt.as_ref()) {
            let accounts_val = rpc
                .request("listAccounts", json!({}), DEFAULT_RPC_TIMEOUT)
                .await?;
            let accounts = parse_accounts_list(&accounts_val)?;
            let is_same = {
                let inner = self.inner.lock().await;
                inner.rpc.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, rpc))
                    && inner.account.as_ref() == Some(selected)
            };
            if is_same {
                if accounts.len() > 1
                    || accounts
                        .first()
                        .is_some_and(|first| first.aci != selected.aci)
                {
                    {
                        let mut inner = self.inner.lock().await;
                        inner.account = None;
                    }
                    rpc.close().await;
                    return Err(CoreError::conflict(
                        "signal_identity_changed",
                        "Signal account ACI changed unexpectedly; delete this account connection and pair again.",
                    ));
                }
                if let Some(first) = accounts.into_iter().next() {
                    self.store.bind_async(&first).await?;
                    let mut inner = self.inner.lock().await;
                    inner.account = Some(first);
                } else {
                    {
                        let mut inner = self.inner.lock().await;
                        inner.account = None;
                        inner.link_error = Some(
                            "Linked Signal account is currently unavailable; reconnect or re-link this device if it was unlinked on your phone.".to_owned(),
                        );
                    }
                    rpc.close().await;
                }
            }
        }

        let now_ms = Utc::now().timestamp_millis();
        let inner = self.inner.lock().await;
        let connected = inner.rpc.as_ref().is_some_and(|r| r.is_connected());
        let linked = inner.account.is_some();
        let active_link = inner
            .link
            .as_ref()
            .filter(|l| l.expires_at_ms > now_ms)
            .cloned();
        let linking = inner.finishing_session_id.is_some() || active_link.is_some();
        let recovering = inner.had_linked_account && !linked && !linking;

        let challenge = active_link.as_ref().map(|l| {
            json!({
                "generation": l.generation,
                "qrCodeDataUrl": l.qr_code_data_url,
                "expiresAt": l.expires_at_ms,
            })
        });
        let session_id = inner
            .finishing_session_id
            .clone()
            .or_else(|| active_link.as_ref().map(|l| l.id.clone()));

        Ok(json!({
            "connected": connected,
            "linked": linked,
            "linking": linking,
            "recovering": recovering,
            "sessionId": session_id,
            "challenge": challenge,
            "runtimeVersion": inner.version,
            "recommendedVersion": RECOMMENDED_SIGNAL_CLI_VERSION,
            "account": inner.account,
            "accountKey": self.account_key,
            "subscriptionAccountKey": self.account_key,
            "incomingMessageEvents": true,
            "authorizationError": inner.link_error,
        }))
    }

    /// Bot-visible read-only status (`connection_status`): exposes `subscriptionAccountKey` for
    /// wake routine setup without ever exposing QR challenges or host-only controls.
    pub async fn connection_status(self: &Arc<Self>) -> Result<Value, CoreError> {
        if let Err(err) = self.connect().await
            && err.code() != "signal_account_unavailable"
        {
            let inner = self.inner.lock().await;
            return Ok(json!({
                "connected": false,
                "linked": false,
                "accountKey": self.account_key,
                "subscriptionAccountKey": self.account_key,
                "incomingMessageEvents": true,
                "runtimeVersion": inner.version,
                "recommendedVersion": RECOMMENDED_SIGNAL_CLI_VERSION,
                "account": Value::Null,
                "error": err.message(),
            }));
        }
        let inner = self.inner.lock().await;
        let connected = inner.rpc.as_ref().is_some_and(|r| r.is_connected());
        let linked = inner.account.is_some();
        Ok(json!({
            "connected": connected,
            "linked": linked,
            "accountKey": self.account_key,
            "subscriptionAccountKey": self.account_key,
            "incomingMessageEvents": true,
            "runtimeVersion": inner.version,
            "recommendedVersion": RECOMMENDED_SIGNAL_CLI_VERSION,
            "account": inner.account,
        }))
    }

    /// Single-flight QR device linking (`start_link`). Coalesces concurrent calls and renders
    /// PNG Data URL locally.
    pub async fn start_link(self: &Arc<Self>) -> Result<Value, CoreError> {
        let _sf = self.start_link_lock.lock().await;
        let had_stored_identity = self.store.has_bound_identity();
        let epoch = self.inner.lock().await.link_epoch;
        let attempt = self.start_link_attempt().await;
        if let Err(err) = attempt {
            let should_recover = {
                let mut inner = self.inner.lock().await;
                let now_ms = Utc::now().timestamp_millis();
                if had_stored_identity
                    && inner.link_epoch == epoch
                    && !inner.stopped
                    && inner.account.is_none()
                    && inner.finishing_session_id.is_none()
                    && inner
                        .link
                        .as_ref()
                        .is_none_or(|l| l.expires_at_ms <= now_ms)
                {
                    inner.had_linked_account = true;
                    true
                } else {
                    false
                }
            };
            if should_recover {
                if let Some(rpc) = self.inner.lock().await.rpc.clone() {
                    rpc.close().await;
                }
                self.schedule_reconnect().await;
            }
            return Err(err);
        }
        attempt
    }

    async fn start_link_attempt(self: &Arc<Self>) -> Result<Value, CoreError> {
        {
            let mut inner = self.inner.lock().await;
            if inner.account.is_some() {
                return Err(CoreError::conflict(
                    "signal_already_linked",
                    "This Signal connection is already paired to an active account.",
                ));
            }
            let now_ms = Utc::now().timestamp_millis();
            if let Some(ref existing) = inner.link
                && existing.expires_at_ms > now_ms
            {
                return Ok(json!({
                    "sessionId": existing.id,
                    "expiresAt": existing.expires_at_ms,
                    "sessionExpiresAt": existing.session_expires_at_ms,
                    "challengeGeneration": existing.generation,
                    "qrCodeDataUrl": existing.qr_code_data_url,
                }));
            }
            if inner.finishing_session_id.is_some() {
                return Err(CoreError::conflict(
                    "signal_link_pending",
                    "A Signal pairing approval is already in progress; finish or cancel it before starting a new code.",
                ));
            }
            inner.had_linked_account = false;
            inner.link_error = None;
        }
        self.reconnect_cancel.notify_waiters();
        self.connect().await?;

        let rpc = {
            let inner = self.inner.lock().await;
            if inner.account.is_some() {
                return Err(CoreError::conflict(
                    "signal_already_linked",
                    "This Signal connection is already paired to an active account.",
                ));
            }
            inner.rpc.clone().ok_or_else(|| {
                CoreError::unavailable("signal_disconnected", "Signal runtime is not connected.")
            })?
        };

        let result = rpc
            .request("startLink", json!({}), DEFAULT_RPC_TIMEOUT)
            .await?;
        let uri = result
            .get("deviceLinkUri")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("sgnl://linkdevice?"))
            .ok_or_else(|| {
                CoreError::unavailable(
                    "signal_invalid_link_uri",
                    "Signal runtime returned an unexpected device-link URI.",
                )
            })?
            .to_owned();

        let qr_data_url = pairing_png_data_url(&uri)?;
        let now_ms = Utc::now().timestamp_millis();
        let session = ActiveLinkSession {
            id: Uuid::new_v4().to_string(),
            uri,
            qr_code_data_url: qr_data_url.clone(),
            expires_at_ms: now_ms + LINK_CHALLENGE_TTL_MS,
            session_expires_at_ms: now_ms + LINK_SESSION_TTL_MS,
            generation: 1,
        };
        let out = json!({
            "sessionId": session.id,
            "expiresAt": session.expires_at_ms,
            "sessionExpiresAt": session.session_expires_at_ms,
            "challengeGeneration": session.generation,
            "qrCodeDataUrl": qr_data_url,
        });
        let mut inner = self.inner.lock().await;
        inner.link = Some(session);
        Ok(out)
    }

    /// Begin awaiting mobile device approval in the background (`finish_link`).
    /// Idempotent when already waiting on the same `session_id`.
    pub async fn begin_finish_link(self: &Arc<Self>, session_id: &str) -> Result<Value, CoreError> {
        self.connect().await?;
        let (uri, rpc) = {
            let mut inner = self.inner.lock().await;
            if inner.finishing_session_id.as_deref() == Some(session_id) {
                return Ok(json!({ "pending": true }));
            }
            let now_ms = Utc::now().timestamp_millis();
            let Some(ref link) = inner.link else {
                return Err(CoreError::validation(
                    "signal_link_expired",
                    "Pairing session is no longer active; start QR linking again.",
                ));
            };
            if link.id != session_id || link.expires_at_ms <= now_ms {
                return Err(CoreError::validation(
                    "signal_link_expired",
                    "Pairing session expired or does not match the active QR code; start QR linking again.",
                ));
            }
            let uri = link.uri.clone();
            let Some(rpc) = inner.rpc.clone() else {
                return Err(CoreError::unavailable(
                    "signal_disconnected",
                    "Signal runtime is not connected.",
                ));
            };
            inner.finishing_session_id = Some(session_id.to_owned());
            (uri, rpc)
        };

        let svc = Arc::clone(self);
        let sid = session_id.to_owned();
        tokio::spawn(async move {
            let finish_res = async {
                rpc.request(
                    "finishLink",
                    json!({
                        "deviceLinkUri": uri,
                        "deviceName": "BotSeat Signal",
                    }),
                    FINISH_LINK_TIMEOUT,
                )
                .await?;
                svc.load_account(&rpc).await?;
                let has_acct = svc.inner.lock().await.account.is_some();
                if !has_acct {
                    return Err(CoreError::unavailable(
                        "signal_link_no_account",
                        "Device approval finished without registering a Signal account; start QR linking again.",
                    ));
                }
                Ok::<(), CoreError>(())
            }
            .await;

            if let Err(err) = finish_res {
                {
                    let mut inner = svc.inner.lock().await;
                    if inner.finishing_session_id.as_deref() == Some(sid.as_str()) {
                        inner.account = None;
                        inner.link_error = Some(err.message().to_owned());
                    }
                }
                rpc.close().await;
            }
            let mut inner = svc.inner.lock().await;
            if inner.finishing_session_id.as_deref() == Some(sid.as_str()) {
                inner.finishing_session_id = None;
                inner.link = None;
            }
        });

        Ok(json!({ "pending": true }))
    }

    /// Cancel an active device-link session (`cancel_link`).
    pub async fn cancel_link(&self, session_id: &str) -> Result<Value, CoreError> {
        let rpc_to_close = {
            let mut inner = self.inner.lock().await;
            if let Some(ref link) = inner.link
                && link.id != session_id
            {
                return Err(CoreError::conflict(
                    "signal_link_replaced",
                    "This QR code was superseded by a newer pairing session.",
                ));
            }
            inner.link_epoch = inner.link_epoch.saturating_add(1);
            inner.link = None;
            inner.finishing_session_id = None;
            inner.link_error = None;
            inner.rpc.take()
        };
        if let Some(rpc) = rpc_to_close {
            rpc.close().await;
        }
        Ok(json!({ "cancelled": true }))
    }

    /// Best-effort remote unregister + clean shutdown (`remove_account`).
    pub async fn remove_account(self: &Arc<Self>) -> Result<Value, CoreError> {
        let mut remote_stopped = false;
        if tokio::time::timeout(Duration::from_secs(10), self.connect())
            .await
            .is_ok_and(|r| r.is_ok())
        {
            let (rpc_opt, acct_opt) = {
                let inner = self.inner.lock().await;
                (inner.rpc.clone(), inner.account.clone())
            };
            if let (Some(rpc), Some(acct)) = (rpc_opt, acct_opt) {
                let acct_id = acct.number.as_deref().unwrap_or(&acct.aci);
                if rpc
                    .request(
                        "unregister",
                        json!({ "account": acct_id }),
                        Duration::from_secs(10),
                    )
                    .await
                    .is_ok()
                {
                    remote_stopped = true;
                }
            }
        }
        self.close().await;
        Ok(json!({
            "removed": true,
            "remoteStopped": remote_stopped,
            "instructions": "Remember to also unlink BotSeat Signal under Linked Devices on your phone.",
        }))
    }

    async fn account_request(
        self: &Arc<Self>,
        method: &str,
        mut params: Value,
    ) -> Result<Value, CoreError> {
        self.connect().await?;
        let (rpc, account) = {
            let inner = self.inner.lock().await;
            let Some(acct) = inner.account.clone() else {
                return Err(CoreError::validation(
                    "signal_not_linked",
                    "Pair a Signal account via QR code before invoking this tool.",
                ));
            };
            let Some(rpc) = inner.rpc.clone() else {
                return Err(CoreError::unavailable(
                    "signal_disconnected",
                    "Signal runtime is not connected.",
                ));
            };
            (rpc, acct)
        };
        let acct_id = account.number.as_deref().unwrap_or(&account.aci);
        if let Some(obj) = params.as_object_mut() {
            obj.insert("account".to_owned(), json!(acct_id));
        }
        rpc.request(method, params, DEFAULT_RPC_TIMEOUT).await
    }

    pub async fn list_contacts(
        self: &Arc<Self>,
        offset: Option<u64>,
        limit: Option<u64>,
        recipients: Option<Vec<String>>,
    ) -> Result<Value, CoreError> {
        let params = match recipients {
            Some(list) => json!({ "recipient": list }),
            None => json!({}),
        };
        let raw = self.account_request("listContacts", params).await?;
        directory_page("contacts", raw, offset, limit)
    }

    pub async fn list_groups(
        self: &Arc<Self>,
        offset: Option<u64>,
        limit: Option<u64>,
        group_ids: Option<Vec<String>>,
    ) -> Result<Value, CoreError> {
        let params = match group_ids {
            Some(list) => json!({ "groupId": list }),
            None => json!({}),
        };
        let raw = self.account_request("listGroups", params).await?;
        directory_page("groups", raw, offset, limit)
    }

    pub fn list_messages(
        &self,
        chat: Option<&str>,
        query: Option<&str>,
        before: Option<u64>,
        limit: Option<u64>,
    ) -> Result<Value, CoreError> {
        self.store.list(chat, query, before, limit)
    }

    /// Idempotent text send keyed by `request_id`.
    /// Persists `state = "unknown"` to disk off-reactor BEFORE invoking `signal-cli send`
    /// and NEVER auto-retries uncertain outcomes.
    pub async fn send(
        self: &Arc<Self>,
        request_id: &str,
        destination: SignalSendDestination,
        message: &str,
    ) -> Result<SendOutcome, CoreError> {
        if !is_valid_request_id(request_id) {
            return Err(CoreError::validation(
                "signal_invalid_request_id",
                "requestId must be 8 to 128 ASCII letters, digits, underscores, or hyphens.",
            ));
        }

        let recipient = destination.recipient.as_deref();
        let group_id = destination.group_id.as_deref();
        let note_to_self = destination.note_to_self.filter(|&b| b);

        let dest_count = usize::from(recipient.is_some())
            + usize::from(group_id.is_some())
            + usize::from(note_to_self.is_some());
        if dest_count != 1 {
            return Err(CoreError::validation(
                "signal_invalid_destination",
                "Provide exactly one target: recipient, groupId, or noteToSelf: true.",
            ));
        }
        if recipient.is_some_and(|s| s.trim().is_empty() || s.len() > 256)
            || group_id.is_some_and(|s| s.trim().is_empty() || s.len() > 256)
        {
            return Err(CoreError::validation(
                "signal_invalid_destination",
                "Target identifier must be a non-empty string of at most 256 characters.",
            ));
        }
        if message.trim().is_empty() || message.chars().count() > MAX_SEND_MESSAGE_CHARS {
            return Err(CoreError::validation(
                "signal_invalid_message",
                "message must be non-empty and at most 16,000 characters.",
            ));
        }

        let canonical = CanonicalSendPayload {
            group_id,
            message,
            note_to_self,
            recipient,
        };
        let fingerprint = sha256_hex(
            serde_json::to_string(&canonical)
                .unwrap_or_default()
                .as_bytes(),
        );

        if let Some(recorded) = self.store.previous_send(request_id, &fingerprint)? {
            return Ok(recorded);
        }

        self.connect().await?;
        let (rpc, account) = {
            let inner = self.inner.lock().await;
            let Some(acct) = inner.account.clone() else {
                return Err(CoreError::validation(
                    "signal_not_linked",
                    "Pair a Signal account via QR code before sending messages.",
                ));
            };
            let Some(rpc) = inner.rpc.clone() else {
                return Err(CoreError::unavailable(
                    "signal_disconnected",
                    "Signal runtime is not connected.",
                ));
            };
            (rpc, acct)
        };

        // Serialized off-reactor persist-before-mutate: concurrent identical requestIds coalesce cleanly.
        let begin = self
            .store
            .begin_send_async(request_id, &fingerprint)
            .await?;
        if begin.existing {
            return Ok(begin);
        }

        let acct_id = account.number.as_deref().unwrap_or(&account.aci);
        let mut params = json!({
            "message": message,
            "account": acct_id,
        });
        if let Some(r) = recipient {
            params["recipient"] = json!(r);
        }
        if let Some(g) = group_id {
            params["groupId"] = json!(g);
        }
        if note_to_self == Some(true) {
            params["noteToSelf"] = json!(true);
            params["notifySelf"] = json!(true);
        }

        let result = rpc.request("send", params, DEFAULT_RPC_TIMEOUT).await?;
        self.store
            .finish_send_async(request_id, result.clone())
            .await?;
        Ok(SendOutcome {
            existing: false,
            state: "sent".to_owned(),
            result: Some(result),
        })
    }

    /// Retrieve an already-downloaded small attachment belonging to a collected ordinary message.
    pub async fn attachment(
        self: &Arc<Self>,
        message_id: &str,
        attachment_id: &str,
    ) -> Result<Value, CoreError> {
        let known = self.store.attachment(message_id, attachment_id)?;
        let params = if let Some(group_id) = known.chat.strip_prefix("group:") {
            json!({ "id": attachment_id, "groupId": group_id })
        } else {
            json!({ "id": attachment_id, "recipient": known.sender })
        };
        let result = self.account_request("getAttachment", params).await?;
        self.store.attachment(message_id, attachment_id)?;
        Ok(result)
    }

    /// Long-poll inbound ordinary Signal messages for routine wakeups (`signal_poll_events`).
    pub async fn poll_events(
        &self,
        cursor: Option<u64>,
        wait_seconds: u64,
    ) -> Result<Value, CoreError> {
        self.inbound.poll(cursor, wait_seconds).await
    }

    /// Gracefully stop the RPC child, drain any in-flight ordered inbound writes, and close outbox.
    pub async fn close(&self) {
        let rpc_opt = {
            let mut inner = self.inner.lock().await;
            inner.stopped = true;
            inner.rpc.take()
        };
        self.reconnect_cancel.notify_waiters();
        if let Some(rpc) = rpc_opt {
            rpc.close().await;
        }
        self.flush_pending_inbound().await;
        self.inbound.close();
    }
}

fn is_valid_request_id(raw: &str) -> bool {
    (8..=128).contains(&raw.len())
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_accounts_list(val: &Value) -> Result<Vec<SignalAccount>, CoreError> {
    let Some(arr) = val.as_array() else {
        return Err(CoreError::unavailable(
            "signal_invalid_accounts",
            "Signal runtime returned an unexpected listAccounts payload.",
        ));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let aci = item
            .get("aci")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::unavailable(
                    "signal_missing_aci",
                    "Signal runtime returned an account record missing its ACI identifier.",
                )
            })?;
        let number = item
            .get("number")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        out.push(SignalAccount {
            aci: aci.to_owned(),
            number,
        });
    }
    Ok(out)
}

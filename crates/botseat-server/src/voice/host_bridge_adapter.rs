//! Production `LiveScreenBridge` adapter (`HostBridgeLiveScreenBridge`) connecting Spec 009
//! realtime voice screen control to Spec 013 `HostBridgeState` (`MachineRelay`,
//! `ScreenFrameStreamService`, and `host_machine_grants`).
//!
//! - Dynamic availability checks against `host_machines`, `host_machine_grants`, and
//!   `MachineRelay::is_online` (strictly `false` in enterprise space or without an active grant)
//! - Honest `/v1/screen/*` route readiness gating via `capabilities.screen.routesReady`
//!   (note: native desktop `/v1/screen/*` relay consumers are mounted on the host side when
//!   converging with Spec 012 Task 4.3; `routesReady: false` disables `screenControl`)
//! - Real outbound relay dispatch via `MachineRelay::enqueue_request` for `voice-session`,
//!   `sync-frame`, `ax-list` (with password/secure field redaction), `HostScreen` actions,
//!   and `<200ms` emergency stop with immediate in-flight request cancellation
//! - Zero-disk in-memory frame subscription and host revocation broadcasts.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::enums::HostDeviceKind;
use botseat_core::host_bridge::{AxListItem, HostMachineCapabilities};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{HostMachine, HostMachineGrant};
use botseat_db::HostMachineGrantsRepo;
use bytes::Bytes;
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::{Mutex, broadcast, mpsc};
use uuid::Uuid;

use crate::host_bridge::{HostBridgeState, HostScreenLatestFrame, RelayForwardRequest};
use crate::voice::live_screen::{LiveScreenBridge, RawAxControl, ScreenActionOutcome};

const VOICE_SESSION_TIMEOUT: Duration = Duration::from_secs(10);
const SYNC_FRAME_TIMEOUT: Duration = Duration::from_secs(10);
const AX_LIST_TIMEOUT: Duration = Duration::from_secs(10);
const ACTION_TIMEOUT: Duration = Duration::from_secs(20);
/// Bounded wait for host emergency-stop acknowledgement so total stop latency stays `<200ms`.
const EMERGENCY_STOP_ACK_BUDGET: Duration = Duration::from_millis(120);

#[derive(Default)]
struct AdapterSessionState {
    active_machine_id: Option<Uuid>,
    voice_auth_epoch: Option<u64>,
    inflight_requests: Vec<(Uuid, Uuid)>,
}

/// Production `LiveScreenBridge` backed by Spec 013 `HostBridgeState` and PG17 `HostMachineGrantsRepo`.
pub struct HostBridgeLiveScreenBridge {
    pool: PgPool,
    host_bridge: Arc<HostBridgeState>,
    is_enterprise: bool,
    owner_user_id: Option<String>,
    bot_id: Option<Uuid>,
    session_id: Option<Uuid>,
    session_state: Mutex<AdapterSessionState>,
}

impl HostBridgeLiveScreenBridge {
    /// Service-level bridge used for dynamic capability checks across the workspace.
    pub fn new(pool: PgPool, host_bridge: Arc<HostBridgeState>, is_enterprise: bool) -> Self {
        Self {
            pool,
            host_bridge,
            is_enterprise,
            owner_user_id: None,
            bot_id: None,
            session_id: None,
            session_state: Mutex::new(AdapterSessionState::default()),
        }
    }

    /// Session-scoped bridge bound to a specific personal voice session's owner and bot.
    pub fn for_session(
        pool: PgPool,
        host_bridge: Arc<HostBridgeState>,
        is_enterprise: bool,
        owner_user_id: String,
        bot_id: Uuid,
        session_id: Uuid,
    ) -> Self {
        Self {
            pool,
            host_bridge,
            is_enterprise,
            owner_user_id: Some(owner_user_id),
            bot_id: Some(bot_id),
            session_id: Some(session_id),
            session_state: Mutex::new(AdapterSessionState::default()),
        }
    }

    /// Check whether a `HostMachineGrant` authorizes screen control (`HostScreen` / `screen_control` / `*`).
    pub fn grant_allows_screen_control(grant: &HostMachineGrant) -> bool {
        grant.allowed_capabilities.iter().any(|c| {
            c == "*"
                || c.eq_ignore_ascii_case("HostScreen")
                || c.eq_ignore_ascii_case("screen_control")
                || c.eq_ignore_ascii_case("allow_screen_control")
        })
    }

    /// Check whether a single `HostMachine` is currently online, enabled, desktop, and authorized
    /// for screen control for `(owner_user_id, bot_id)`.
    async fn check_machine_eligible(
        &self,
        machine: &HostMachine,
        owner_user_id: Option<&str>,
        bot_id: Option<Uuid>,
    ) -> Result<(), (String, String)> {
        if self.is_enterprise {
            return Err((
                "screen_space_unsupported".to_owned(),
                "Screen control of the user's computer is not available in an enterprise space."
                    .to_owned(),
            ));
        }
        if let Some(uid) = owner_user_id
            && machine.owner_user_id != uid
        {
            return Err((
                "env_host_machine_unauthorized".to_owned(),
                "Host machine does not belong to the requesting user".to_owned(),
            ));
        }
        if !machine.enabled {
            return Err((
                "screen_machine_disabled".to_owned(),
                "Host machine is disabled".to_owned(),
            ));
        }
        if machine.device_kind != HostDeviceKind::Desktop {
            return Err((
                "screen_machine_unsupported".to_owned(),
                "Only desktop machines support HostScreen".to_owned(),
            ));
        }
        if !self.host_bridge.relay.is_online(machine.machine_id).await {
            return Err((
                "screen_machine_offline".to_owned(),
                "Host machine is offline".to_owned(),
            ));
        }

        let caps: HostMachineCapabilities =
            serde_json::from_value(machine.capabilities.clone()).unwrap_or_default();
        if caps.screen.as_ref().is_some_and(|s| !s.enabled) {
            return Err((
                "screen_machine_off".to_owned(),
                "Screen control is switched off on the target machine".to_owned(),
            ));
        }
        // P1-1: Honor explicit `capabilities.screen.routesReady == false` (native desktop
        // `/v1/screen/*` relay handlers are mounted in Spec 012 Task 4.3).
        if caps.screen.as_ref().is_some_and(|s| !s.are_routes_ready()) {
            return Err((
                "screen_routes_unavailable".to_owned(),
                "Host machine has not mounted /v1/screen/* routes yet".to_owned(),
            ));
        }

        // P1-2: Strictly require an active, non-revoked, non-expired `host_machine_grants`
        // record authorizing screen control (`HostScreen` / `screen_control` /
        // `allow_screen_control` / `*`). Never fall back to `host_screen_on` without a grant.
        let repo = HostMachineGrantsRepo::new(self.pool.clone());
        let active_grants = repo
            .list_active_grants_for_machine(machine.id)
            .await
            .map_err(|e| ("internal_error".to_owned(), e.to_string()))?;

        let now = Utc::now();
        let owner_grants: Vec<&HostMachineGrant> = active_grants
            .iter()
            .filter(|g| {
                g.owner_user_id == machine.owner_user_id
                    && g.revoked_at.is_none()
                    && g.expires_at.is_none_or(|exp| exp > now)
            })
            .collect();

        if let Some(bid) = bot_id {
            let bot_scope_id = bid.to_string();
            let has_bot_screen_grant = owner_grants.iter().any(|g| {
                g.scope_type == "bot"
                    && g.scope_id == bot_scope_id
                    && Self::grant_allows_screen_control(g)
            });
            if has_bot_screen_grant {
                return Ok(());
            }
            return Err((
                "env_host_machine_unauthorized".to_owned(),
                "Missing active host_machine_grant authorizing screen control for this bot"
                    .to_owned(),
            ));
        }

        if owner_grants
            .iter()
            .any(|g| Self::grant_allows_screen_control(g))
        {
            Ok(())
        } else {
            Err((
                "env_host_machine_unauthorized".to_owned(),
                "Missing active host_machine_grant authorizing screen control".to_owned(),
            ))
        }
    }

    /// Resolve and authorize the target host machine `Uuid` using explicit `requested_machine_id`,
    /// cached session `active_machine_id`, or Spec 013 deterministic unique-desktop selection.
    async fn resolve_authorized_machine(
        &self,
        requested_machine_id: Option<&str>,
    ) -> Result<Uuid, (String, String)> {
        if self.is_enterprise {
            return Err((
                "screen_space_unsupported".to_owned(),
                "Screen control of the user's computer is not available in an enterprise space."
                    .to_owned(),
            ));
        }

        let repo = HostMachineGrantsRepo::new(self.pool.clone());
        let owner_uid = self.owner_user_id.as_deref();

        // 1. Explicit machine ID requested by caller
        if let Some(raw) = requested_machine_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let target_uuid = Uuid::parse_str(raw).map_err(|_| {
                (
                    "screen_machine_unknown".to_owned(),
                    format!("Invalid machineId '{raw}'"),
                )
            })?;
            let machine = repo
                .get_host_machine_by_any_id(target_uuid)
                .await
                .map_err(|e| ("internal_error".to_owned(), e.to_string()))?
                .ok_or_else(|| {
                    (
                        "screen_machine_unknown".to_owned(),
                        "Target host machine not found".to_owned(),
                    )
                })?;
            self.check_machine_eligible(&machine, owner_uid, self.bot_id)
                .await?;
            return Ok(machine.machine_id);
        }

        // 2. Cached active machine for this voice session (re-verify online + grant every call!)
        if let Some(active_mid) = self.session_state.lock().await.active_machine_id {
            let machine = repo
                .get_host_machine_by_machine_id(active_mid)
                .await
                .map_err(|e| ("internal_error".to_owned(), e.to_string()))?
                .ok_or_else(|| {
                    (
                        "screen_machine_unknown".to_owned(),
                        "Bound host machine no longer exists".to_owned(),
                    )
                })?;
            if let Err(err) = self
                .check_machine_eligible(&machine, owner_uid, self.bot_id)
                .await
            {
                let mut st = self.session_state.lock().await;
                st.active_machine_id = None;
                st.voice_auth_epoch = None;
                return Err(err);
            }
            return Ok(machine.machine_id);
        }

        // 3. Deterministic unique-desktop selection for the session owner (`select_screen_machine`)
        let Some(uid) = owner_uid else {
            return Err((
                "screen_machine_offline".to_owned(),
                "No owner context available to select host machine".to_owned(),
            ));
        };
        let machines = repo
            .list_host_machines(uid)
            .await
            .map_err(|e| ("internal_error".to_owned(), e.to_string()))?;

        let mut eligible = Vec::new();
        for m in machines {
            if self
                .check_machine_eligible(&m, Some(uid), self.bot_id)
                .await
                .is_ok()
            {
                eligible.push(m.machine_id);
            }
        }

        match eligible.len() {
            0 => Err((
                "screen_machine_offline".to_owned(),
                "No online authorized desktop machine available for screen control".to_owned(),
            )),
            1 => Ok(eligible[0]),
            _ => Err((
                "screen_machine_ambiguous".to_owned(),
                "Multiple desktop machines are available; specify machineId explicitly".to_owned(),
            )),
        }
    }

    /// Dispatch a JSON `POST` request onto `MachineRelay::enqueue_request` and await the host's
    /// single response, optionally tracking the request ID for immediate cancellation on emergency stop.
    async fn dispatch_relay_json(
        &self,
        machine_id: Uuid,
        path: &str,
        payload: &Value,
        timeout: Duration,
        track_inflight: bool,
    ) -> Result<(u16, Bytes), (String, String)> {
        let body = Bytes::from(serde_json::to_vec(payload).unwrap_or_default());
        let (req_id, rx) = self
            .host_bridge
            .relay
            .enqueue_request(
                machine_id,
                RelayForwardRequest {
                    method: "POST".to_owned(),
                    path: path.to_owned(),
                    headers: HashMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body,
                    timeout,
                },
            )
            .await
            .map_err(|e| (e.code().to_owned(), e.message().to_owned()))?;

        if track_inflight {
            self.session_state
                .lock()
                .await
                .inflight_requests
                .push((machine_id, req_id));
        }

        let res = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(resp))) => Ok((resp.status, resp.body)),
            Ok(Ok(Err(e))) => Err((e.code().to_owned(), e.message().to_owned())),
            Ok(Err(_)) => Err((
                "machine_disconnected".to_owned(),
                "Host relay channel dropped before delivering response".to_owned(),
            )),
            Err(_) => {
                self.host_bridge
                    .relay
                    .cancel_request(machine_id, req_id)
                    .await;
                Err((
                    "machine_request_timeout".to_owned(),
                    "Timed out waiting for host machine response".to_owned(),
                ))
            }
        };

        if track_inflight {
            self.session_state
                .lock()
                .await
                .inflight_requests
                .retain(|(_, id)| *id != req_id);
        }

        res
    }
}

#[async_trait]
impl LiveScreenBridge for HostBridgeLiveScreenBridge {
    fn is_connected(&self) -> bool {
        !self.is_enterprise
    }

    async fn is_available_for_context(
        &self,
        owner_user_id: Option<&str>,
        bot_id: Option<Uuid>,
    ) -> bool {
        if self.is_enterprise {
            return false;
        }
        // P2-1: Never enumerate all users' online machines when owner context is absent.
        let Some(effective_owner) = owner_user_id
            .or(self.owner_user_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        let online_ids = self.host_bridge.relay.online_machine_ids().await;
        if online_ids.is_empty() {
            return false;
        }

        let effective_bot = bot_id.or(self.bot_id);
        let repo = HostMachineGrantsRepo::new(self.pool.clone());
        let candidates = repo
            .list_host_machines(effective_owner)
            .await
            .unwrap_or_default();

        for machine in candidates {
            if self
                .check_machine_eligible(&machine, Some(effective_owner), effective_bot)
                .await
                .is_ok()
            {
                return true;
            }
        }
        false
    }

    async fn resolve_machine_id(
        &self,
        requested_machine_id: Option<&str>,
    ) -> Result<Option<String>, String> {
        let mid = self
            .resolve_authorized_machine(requested_machine_id)
            .await
            .map_err(|(code, _)| code)?;
        Ok(Some(mid.to_string()))
    }

    async fn set_voice_session(
        &self,
        machine_id: Option<&str>,
        session_id: &str,
        enabled: bool,
    ) -> ScreenActionOutcome {
        if self.is_enterprise {
            return ScreenActionOutcome {
                ok: false,
                status: "screen_space_unsupported".to_owned(),
                reason_code: Some("screen_space_unsupported".to_owned()),
                message: Some("Host screen control is disabled in enterprise space".to_owned()),
            };
        }

        if !enabled {
            let (target_mid, epoch) = {
                let mut st = self.session_state.lock().await;
                let parsed = machine_id
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())
                    .or(st.active_machine_id);
                let ep = st.voice_auth_epoch.take();
                st.active_machine_id = None;
                (parsed, ep)
            };
            if let Some(mid) = target_mid
                && self.host_bridge.relay.is_online(mid).await
            {
                let payload = json!({
                    "voiceSessionId": session_id,
                    "action": "stop",
                    "voiceAuthEpoch": epoch,
                });
                let _ = self
                    .dispatch_relay_json(
                        mid,
                        "/v1/screen/voice-session",
                        &payload,
                        Duration::from_secs(3),
                        false,
                    )
                    .await;
            }
            return ScreenActionOutcome {
                ok: true,
                status: "screen_off".to_owned(),
                reason_code: Some("screen_off".to_owned()),
                message: None,
            };
        }

        let mid = match self.resolve_authorized_machine(machine_id).await {
            Ok(id) => id,
            Err((code, msg)) => {
                return ScreenActionOutcome {
                    ok: false,
                    status: code.clone(),
                    reason_code: Some(code),
                    message: Some(msg),
                };
            }
        };

        let payload = json!({
            "voiceSessionId": session_id,
            "action": "start",
        });

        match self
            .dispatch_relay_json(
                mid,
                "/v1/screen/voice-session",
                &payload,
                VOICE_SESSION_TIMEOUT,
                false,
            )
            .await
        {
            Ok((status, body)) if (200..300).contains(&status) => {
                let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let ok = parsed.get("ok").and_then(Value::as_bool).unwrap_or(true);
                if ok {
                    let epoch = parsed.get("authEpoch").and_then(Value::as_u64);
                    let mut st = self.session_state.lock().await;
                    st.active_machine_id = Some(mid);
                    st.voice_auth_epoch = epoch;
                    ScreenActionOutcome {
                        ok: true,
                        status: "active".to_owned(),
                        reason_code: None,
                        message: None,
                    }
                } else {
                    let code = extract_error_code(&parsed).unwrap_or_else(|| "screen_off".into());
                    ScreenActionOutcome {
                        ok: false,
                        status: code.clone(),
                        reason_code: Some(code),
                        message: extract_error_message(&parsed),
                    }
                }
            }
            Ok((_status, body)) => {
                let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let code = extract_error_code(&parsed).unwrap_or_else(|| "screen_off".into());
                ScreenActionOutcome {
                    ok: false,
                    status: code.clone(),
                    reason_code: Some(code),
                    message: extract_error_message(&parsed),
                }
            }
            Err((code, msg)) => ScreenActionOutcome {
                ok: false,
                status: code.clone(),
                reason_code: Some(code),
                message: Some(msg),
            },
        }
    }

    async fn sync_frame(
        &self,
        machine_id: Option<&str>,
        session_id: &str,
        frame_seq: u64,
        display: &str,
        width: u32,
        height: u32,
    ) -> ScreenActionOutcome {
        let mid = match self.resolve_authorized_machine(machine_id).await {
            Ok(id) => id,
            Err((code, msg)) => {
                return ScreenActionOutcome {
                    ok: false,
                    status: code.clone(),
                    reason_code: Some(code),
                    message: Some(msg),
                };
            }
        };

        let epoch = self.session_state.lock().await.voice_auth_epoch;
        let payload = json!({
            "botId": self.bot_id.map(|id| id.to_string()).unwrap_or_default(),
            "frameSeq": frame_seq,
            "display": display,
            "width": width,
            "height": height,
            "voiceSessionId": session_id,
            "voiceAuthEpoch": epoch,
        });

        match self
            .dispatch_relay_json(
                mid,
                "/v1/screen/sync-frame",
                &payload,
                SYNC_FRAME_TIMEOUT,
                false,
            )
            .await
        {
            Ok((status, body)) if (200..300).contains(&status) => {
                let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let ok = parsed.get("ok").and_then(Value::as_bool).unwrap_or(true);
                ScreenActionOutcome {
                    ok,
                    status: if ok {
                        "ok".to_owned()
                    } else {
                        extract_error_code(&parsed).unwrap_or_else(|| "sync_frame_failed".into())
                    },
                    reason_code: (!ok).then(|| {
                        extract_error_code(&parsed).unwrap_or_else(|| "sync_frame_failed".into())
                    }),
                    message: extract_error_message(&parsed),
                }
            }
            Ok((_status, body)) => {
                let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let code =
                    extract_error_code(&parsed).unwrap_or_else(|| "sync_frame_failed".into());
                ScreenActionOutcome {
                    ok: false,
                    status: code.clone(),
                    reason_code: Some(code),
                    message: extract_error_message(&parsed),
                }
            }
            Err((code, msg)) => ScreenActionOutcome {
                ok: false,
                status: code.clone(),
                reason_code: Some(code),
                message: Some(msg),
            },
        }
    }

    async fn fetch_ax_controls(
        &self,
        machine_id: Option<&str>,
    ) -> Result<Vec<RawAxControl>, String> {
        let mid = self
            .resolve_authorized_machine(machine_id)
            .await
            .map_err(|(code, _)| code)?;

        let epoch = self.session_state.lock().await.voice_auth_epoch;
        let payload = json!({
            "maxItems": 40,
            "voiceSessionId": self.session_id.map(|id| id.to_string()),
            "voiceAuthEpoch": epoch,
        });

        let (status, body) = self
            .dispatch_relay_json(mid, "/v1/screen/ax-list", &payload, AX_LIST_TIMEOUT, false)
            .await
            .map_err(|(code, _)| code)?;

        let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        if !(200..300).contains(&status) {
            return Err(extract_error_code(&parsed).unwrap_or_else(|| "ax_list_failed".into()));
        }

        Ok(parse_ax_controls_redacted(&parsed))
    }

    async fn execute_action(
        &self,
        machine_id: Option<&str>,
        action: &Value,
    ) -> ScreenActionOutcome {
        let mid = match self.resolve_authorized_machine(machine_id).await {
            Ok(id) => id,
            Err((code, msg)) => {
                return ScreenActionOutcome {
                    ok: false,
                    status: code.clone(),
                    reason_code: Some(code),
                    message: Some(msg),
                };
            }
        };

        let epoch = self.session_state.lock().await.voice_auth_epoch;
        let mut arguments = action.clone();
        if let Some(obj) = arguments.as_object_mut() {
            if let Some(sid) = self.session_id
                && !obj.contains_key("voiceSessionId")
            {
                obj.insert("voiceSessionId".to_owned(), json!(sid.to_string()));
            }
            if let Some(ep) = epoch
                && !obj.contains_key("voiceAuthEpoch")
            {
                obj.insert("voiceAuthEpoch".to_owned(), json!(ep));
            }
        }

        let payload = json!({
            "tool": "HostScreen",
            "botId": self.bot_id.map(|id| id.to_string()).unwrap_or_default(),
            "callId": new_uuid_v7().to_string(),
            "machineId": mid.to_string(),
            "arguments": arguments,
        });

        match self
            .dispatch_relay_json(mid, "/v1/capabilities", &payload, ACTION_TIMEOUT, true)
            .await
        {
            Ok((status, body)) if (200..300).contains(&status) => {
                let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let explicit_ok = parsed.get("ok").and_then(Value::as_bool);
                let parsed_status = parsed
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let reason_code = extract_error_code(&parsed);
                let message = extract_error_message(&parsed);

                if explicit_ok == Some(false)
                    || parsed_status.as_deref() == Some("awaiting_user_confirmation_on_mac")
                {
                    let st = parsed_status
                        .or_else(|| reason_code.clone())
                        .unwrap_or_else(|| "screen_action_failed".to_owned());
                    ScreenActionOutcome {
                        ok: false,
                        status: st.clone(),
                        reason_code: reason_code.or(Some(st)),
                        message,
                    }
                } else {
                    ScreenActionOutcome {
                        ok: true,
                        status: parsed_status.unwrap_or_else(|| "ok".to_owned()),
                        reason_code: None,
                        message,
                    }
                }
            }
            Ok((_status, body)) => {
                let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let code =
                    extract_error_code(&parsed).unwrap_or_else(|| "screen_action_failed".into());
                ScreenActionOutcome {
                    ok: false,
                    status: code.clone(),
                    reason_code: Some(code),
                    message: extract_error_message(&parsed),
                }
            }
            Err((code, msg)) => ScreenActionOutcome {
                ok: false,
                status: code.clone(),
                reason_code: Some(code),
                message: Some(msg),
            },
        }
    }

    async fn emergency_stop(&self, machine_id: Option<&str>, reason: &str) {
        let (target_mid, epoch, inflight) = {
            let mut st = self.session_state.lock().await;
            let mid = machine_id
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .or(st.active_machine_id);
            let inflight = std::mem::take(&mut st.inflight_requests);
            (mid, st.voice_auth_epoch, inflight)
        };

        // 1. Immediately cancel every in-flight relay request (wakes host poll loop with `cancelled`).
        for (req_mid, req_id) in inflight {
            self.host_bridge.relay.cancel_request(req_mid, req_id).await;
        }

        // 2. Immediately enqueue `POST /v1/screen/voice-session` (`action: "emergency_stop"`).
        //    Wait up to `EMERGENCY_STOP_ACK_BUDGET` (120ms) for a fast ack, but NEVER cancel
        //    the queued emergency-stop request on timeout (P2-2) so it is still delivered to
        //    the host on its next poll!
        if let Some(mid) = target_mid
            && self.host_bridge.relay.is_online(mid).await
        {
            let payload = json!({
                "voiceSessionId": self.session_id.map(|id| id.to_string()).unwrap_or_default(),
                "action": "emergency_stop",
                "reason": reason,
                "voiceAuthEpoch": epoch,
            });
            let body = Bytes::from(serde_json::to_vec(&payload).unwrap_or_default());
            if let Ok((_req_id, rx)) = self
                .host_bridge
                .relay
                .enqueue_request(
                    mid,
                    RelayForwardRequest {
                        method: "POST".to_owned(),
                        path: "/v1/screen/voice-session".to_owned(),
                        headers: HashMap::from([(
                            "content-type".to_owned(),
                            "application/json".to_owned(),
                        )]),
                        body,
                        timeout: Duration::from_secs(5),
                    },
                )
                .await
            {
                let _ = tokio::time::timeout(EMERGENCY_STOP_ACK_BUDGET, rx).await;
            }
        }
    }

    async fn subscribe_frames(
        &self,
        machine_id: Option<&str>,
    ) -> Option<(Uuid, Uuid, mpsc::Receiver<HostScreenLatestFrame>)> {
        if self.is_enterprise {
            return None;
        }
        let mid = match machine_id.and_then(|s| Uuid::parse_str(s.trim()).ok()) {
            Some(id) => id,
            None => self.session_state.lock().await.active_machine_id?,
        };
        let (sub_id, rx) = self
            .host_bridge
            .screen_stream
            .subscribe_internal_frames(mid)
            .await;
        Some((mid, sub_id, rx))
    }

    async fn unsubscribe_frames(&self, machine_id: Uuid, sub_id: Uuid) {
        self.host_bridge
            .screen_stream
            .unsubscribe_internal_frames(machine_id, sub_id)
            .await;
    }

    fn subscribe_revocations(&self) -> Option<broadcast::Receiver<(Uuid, String)>> {
        Some(self.host_bridge.subscribe_revocations())
    }
}

/// Parse `/v1/screen/ax-list` payloads (`AxListResponse` or `RawAxControl` array), strictly
/// redacting password / secure fields so plaintext values or titles never escape the adapter.
fn parse_ax_controls_redacted(val: &Value) -> Vec<RawAxControl> {
    let items_slice = val
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| val.as_array());
    let Some(items) = items_slice else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(items.len());
    for (fallback_idx, item) in items.iter().enumerate() {
        // First try canonical Spec 013 `AxListItem` (with `bounds: { x, y, width, height }`)
        if item.get("bounds").is_some()
            && let Ok(ax) = serde_json::from_value::<AxListItem>(item.clone())
        {
            let is_secure = ax.secure
                || ax.role.eq_ignore_ascii_case("AXSecureTextField")
                || ax.role.to_ascii_lowercase().contains("password");
            let cx = (ax.bounds.x + ax.bounds.width / 2.0).round() as i32;
            let cy = (ax.bounds.y + ax.bounds.height / 2.0).round() as i32;
            out.push(RawAxControl {
                idx: ax.idx,
                role: if is_secure {
                    "AXSecureTextField".to_owned()
                } else {
                    ax.role
                },
                title: if is_secure {
                    String::new()
                } else {
                    ax.title.unwrap_or_default()
                },
                value: None,
                x: if is_secure { 0 } else { cx },
                y: if is_secure { 0 } else { cy },
                secure: is_secure,
            });
            continue;
        }

        // Fallback: direct `RawAxControl` shape
        if let Ok(mut raw) = serde_json::from_value::<RawAxControl>(item.clone()) {
            let is_secure = raw.secure
                || raw.role.eq_ignore_ascii_case("AXSecureTextField")
                || raw.role.to_ascii_lowercase().contains("password");
            if is_secure {
                raw.secure = true;
                raw.title.clear();
                raw.value = None;
                raw.x = 0;
                raw.y = 0;
            }
            if raw.idx == 0 && fallback_idx > 0 {
                raw.idx = fallback_idx;
            }
            out.push(raw);
        }
    }
    out
}

fn extract_error_code(v: &Value) -> Option<String> {
    v.pointer("/error/code")
        .or_else(|| v.get("reasonCode"))
        .or_else(|| v.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn extract_error_message(v: &Value) -> Option<String> {
    v.pointer("/error/message")
        .or_else(|| v.get("message"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

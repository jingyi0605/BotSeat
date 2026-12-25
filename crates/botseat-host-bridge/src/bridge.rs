//! Host loopback bridge dispatcher enforcing the `HOST_BRIDGE_PATHS` whitelist and
//! extensible capability routing (explicitly rejecting deferred `FP-093`/`FP-094` or unknown tools
//! deterministically) (`FP-091`, `FP-095`, `FP-098`).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::validate_host_bridge_path;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::action_receipts::{NativeActionReceipts, ReceiptBeginOutcome};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityDispatchRequest {
    pub tool: String,
    pub bot_id: String,
    pub call_id: String,
    #[serde(default)]
    pub machine_id: Option<String>,
    #[serde(default)]
    pub arguments: Value,
    /// When `true`, wraps execution with `NativeActionReceipts` idempotency guard.
    #[serde(default)]
    pub idempotent_side_effect: bool,
}

#[async_trait]
pub trait HostCapabilityHandler: Send + Sync {
    async fn handle(
        &self,
        req: &CapabilityDispatchRequest,
        cancel: CancellationToken,
    ) -> Result<Value, CoreError>;
}

/// Whitelisted dispatcher for local bridge calls arriving from the outbound relay.
#[derive(Default)]
pub struct HostBridgeDispatcher {
    capabilities: HashMap<String, Arc<dyn HostCapabilityHandler>>,
    receipts: Option<Arc<NativeActionReceipts>>,
}

impl HostBridgeDispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_receipts(mut self, receipts: Arc<NativeActionReceipts>) -> Self {
        self.receipts = Some(receipts);
        self
    }

    /// Register a capability handler (e.g., `"HostScreen"`, `"RequestCookieOriginApproval"`).
    /// Deferred capabilities (`FP-093` iMessage, `FP-094` Contacts) are intentionally NOT registered
    /// in v1 while the registry cleanly supports future extension slots without protocol changes.
    pub fn register_capability(
        &mut self,
        tool_name: impl Into<String>,
        handler: Arc<dyn HostCapabilityHandler>,
    ) {
        self.capabilities.insert(tool_name.into(), handler);
    }

    pub fn check_path(&self, method: &str, path: &str) -> Result<(), CoreError> {
        validate_host_bridge_path(method, path)
    }

    pub async fn dispatch_capability(
        &self,
        req: &CapabilityDispatchRequest,
        cancel: CancellationToken,
    ) -> Result<Value, CoreError> {
        let handler = self.capabilities.get(&req.tool).ok_or_else(|| {
            CoreError::not_found(
                "capability_unsupported",
                format!(
                    "Host capability '{}' is not enabled or not supported on this host",
                    req.tool
                ),
            )
        })?;

        if req.idempotent_side_effect
            && let Some(receipts) = &self.receipts
        {
            match receipts.begin(&req.bot_id, &req.call_id, &req.arguments)? {
                ReceiptBeginOutcome::ReplayCached(val) => return Ok(val),
                ReceiptBeginOutcome::Execute => {}
            }
            let res = handler.handle(req, cancel.clone()).await;
            match &res {
                Ok(val) => {
                    let _ = receipts.mark_completed(&req.bot_id, &req.call_id, val.clone());
                }
                Err(err) => {
                    if is_preflight_no_side_effect_error(err) {
                        let _ = receipts.abort_if_running(&req.bot_id, &req.call_id);
                    } else {
                        let _ = receipts.mark_uncertain(&req.bot_id, &req.call_id);
                    }
                }
            }
            return res;
        }

        handler.handle(req, cancel).await
    }

    pub fn health_payload(&self) -> Value {
        let mut caps: Vec<&String> = self.capabilities.keys().collect();
        caps.sort();
        json!({
            "ok": true,
            "capabilities": caps,
        })
    }
}

/// Returns `true` only for deterministic pre-flight errors that guarantee no external side effect
/// was initiated, so the running receipt may be safely aborted and retried with the same `call_id`.
pub(crate) fn is_preflight_no_side_effect_error(err: &CoreError) -> bool {
    matches!(
        err.code(),
        "automation_denied"
            | "messages_off"
            | "messages_platform_unsupported"
            | "permission_denied"
            | "chat_not_found"
            | "imessage_send_invalid"
            | "imessage_attachments_too_large"
            | "outbox_failed"
            | "capability_unsupported"
            | "send_cancelled_before_dispatch"
    )
}

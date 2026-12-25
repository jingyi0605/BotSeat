//! Unified [`HostCapabilityHandler`] for macOS Messages (`FP-093`) and Contacts (`FP-094`)
//! enforcing platform gating, user Messages toggle, prompt-free permission snapshots,
//! Contacts `people` enrichment, and `NativeActionReceipts` idempotent sending.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    DESKTOP_MESSAGES_TOOLS, HostMessagesCapability, HostPlatform, MESSAGES_SEND_FILES_TOOL,
    MessagesGrantState, validate_messages_send_files,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::action_receipts::{NativeActionReceipts, ReceiptBeginOutcome};
use crate::bridge::{CapabilityDispatchRequest, HostBridgeDispatcher, HostCapabilityHandler};
use crate::messages::access::MessagesAccess;
use crate::messages::chat_db::MacMessages;
use crate::messages::contacts::MacContacts;

/// Configuration for [`MacMessagesCapabilityHandler`].
#[derive(Debug, Clone)]
pub struct MessagesBridgeConfig {
    /// Whether this host platform supports macOS Messages & Contacts (`true` on macOS only).
    pub platform_supported: bool,
}

impl Default for MessagesBridgeConfig {
    fn default() -> Self {
        Self {
            platform_supported: HostPlatform::current() == HostPlatform::Macos,
        }
    }
}

/// Host capability handler serving all 8 macOS Messages/Contacts tools plus
/// `SendIMessageWithAttachments`.
pub struct MacMessagesCapabilityHandler {
    config: MessagesBridgeConfig,
    enabled: Arc<AtomicBool>,
    access: Arc<MessagesAccess>,
    messages: Arc<MacMessages>,
    contacts: Arc<MacContacts>,
    receipts: Option<Arc<NativeActionReceipts>>,
}

impl MacMessagesCapabilityHandler {
    pub fn new(
        config: MessagesBridgeConfig,
        enabled: bool,
        access: Arc<MessagesAccess>,
        messages: Arc<MacMessages>,
        contacts: Arc<MacContacts>,
        receipts: Option<Arc<NativeActionReceipts>>,
    ) -> Self {
        Self {
            config,
            enabled: Arc::new(AtomicBool::new(enabled)),
            access,
            messages,
            contacts,
            receipts,
        }
    }

    pub fn system_default(
        enabled: bool,
        client_bundle_ids: Vec<String>,
        receipts: Option<Arc<NativeActionReceipts>>,
    ) -> Self {
        Self::new(
            MessagesBridgeConfig::default(),
            enabled,
            Arc::new(MessagesAccess::system_default(client_bundle_ids)),
            Arc::new(MacMessages::system_default()),
            Arc::new(MacContacts::system_default()),
            receipts,
        )
    }

    pub fn is_platform_supported(&self) -> bool {
        self.config.platform_supported
    }

    pub fn is_enabled(&self) -> bool {
        self.config.platform_supported && self.enabled.load(Ordering::SeqCst)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn access(&self) -> &Arc<MessagesAccess> {
        &self.access
    }

    /// Build the live `HostMessagesCapability` snapshot reported on heartbeats and polls
    /// (strictly prompt-free).
    pub async fn capability_snapshot(&self, cancel: &CancellationToken) -> HostMessagesCapability {
        if !self.config.platform_supported {
            return HostMessagesCapability {
                supported: false,
                enabled: false,
                permissions: Default::default(),
            };
        }
        let perms = self
            .access
            .permissions(Duration::from_secs(60), cancel)
            .await;
        HostMessagesCapability {
            supported: true,
            enabled: self.enabled.load(Ordering::SeqCst),
            permissions: perms,
        }
    }

    /// Register all 8 Messages/Contacts tools plus `SendIMessageWithAttachments` on `dispatcher`.
    pub fn register_all(self: &Arc<Self>, dispatcher: &mut HostBridgeDispatcher) {
        let handler: Arc<dyn HostCapabilityHandler> =
            Arc::clone(self) as Arc<dyn HostCapabilityHandler>;
        for &tool in DESKTOP_MESSAGES_TOOLS {
            dispatcher.register_capability(tool, Arc::clone(&handler));
        }
        dispatcher.register_capability(MESSAGES_SEND_FILES_TOOL, handler);
    }

    async fn enrich_people(&self, result: &mut Value, cancel: &CancellationToken) {
        if result.get("people").is_none() {
            return;
        }
        let mut handles = Vec::new();
        if let Some(chats) = result.get("chats").and_then(Value::as_array) {
            for chat in chats {
                if let Some(hs) = chat.get("handles").and_then(Value::as_array) {
                    for h in hs.iter().filter_map(Value::as_str) {
                        handles.push(h.to_owned());
                    }
                }
            }
        }
        if let Some(items) = result.get("items").and_then(Value::as_array) {
            for item in items {
                if let Some(h) = item.get("handle").and_then(Value::as_str) {
                    handles.push(h.to_owned());
                } else if let Some(hs) = item.get("handles").and_then(Value::as_array) {
                    for h in hs.iter().filter_map(Value::as_str) {
                        handles.push(h.to_owned());
                    }
                }
                if let Some(tbs) = item.get("tapbacks").and_then(Value::as_array) {
                    for tb in tbs {
                        if let Some(h) = tb.get("handle").and_then(Value::as_str) {
                            handles.push(h.to_owned());
                        }
                    }
                }
                if let Some(runs) = item
                    .get("body")
                    .and_then(|b| b.get("runs"))
                    .and_then(Value::as_array)
                {
                    for run in runs {
                        if let Some(m) = run.get("mention").and_then(Value::as_str) {
                            handles.push(m.to_owned());
                        }
                    }
                }
            }
        }

        let people = self.contacts.people(&handles, cancel).await;
        result["people"] = serde_json::to_value(people).unwrap_or_else(|_| json!({}));
    }
}

#[async_trait]
impl HostCapabilityHandler for MacMessagesCapabilityHandler {
    async fn handle(
        &self,
        req: &CapabilityDispatchRequest,
        cancel: CancellationToken,
    ) -> Result<Value, CoreError> {
        if !self.config.platform_supported {
            return Err(CoreError::forbidden(
                "messages_platform_unsupported",
                "Messages and Contacts require a connected Mac",
            ));
        }

        if !self.enabled.load(Ordering::SeqCst) {
            return Err(CoreError::conflict(
                "messages_off",
                "Messages is turned off in the user's settings on this Mac, so their Messages cannot be read or sent from here. Do not retry while it stays off. If the user wants this, ask them to turn it back on in BotSeat Settings → Computer → Messages on that Mac.",
            ));
        }

        match req.tool.as_str() {
            "CheckIMessagePermissions" => {
                let perms = self.access.permissions(Duration::ZERO, &cancel).await;
                let automation = match perms.automation {
                    MessagesGrantState::Granted => "granted",
                    MessagesGrantState::Denied => "denied",
                    MessagesGrantState::NotAsked | MessagesGrantState::Unknown => "notAsked",
                };
                let contacts = if perms.contacts == MessagesGrantState::Granted {
                    "granted"
                } else {
                    "denied"
                };
                Ok(json!({
                    "kind": "check-permissions",
                    "version": "botseat-messages-1",
                    "verbs": [
                        "find-contacts",
                        "find-chats",
                        "items",
                        "search",
                        "activity",
                        "fetch-attachment",
                        "send",
                        "check-permissions"
                    ],
                    "fullDiskAccess": perms.full_disk_access,
                    "automation": automation,
                    "contacts": contacts,
                }))
            }
            "FindContacts" => {
                let query = req
                    .arguments
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let res = self.contacts.find(query, &cancel).await?;
                serde_json::to_value(res).map_err(|e| {
                    CoreError::unavailable("serialize_error", format!("Serialize contacts: {e}"))
                })
            }
            "FindIMessageChats" => {
                let mut res = self.messages.find_chats(&req.arguments, &cancel).await?;
                self.enrich_people(&mut res, &cancel).await;
                Ok(res)
            }
            "ChatItems" => {
                let mut res = self.messages.chat_items(&req.arguments, &cancel).await?;
                self.enrich_people(&mut res, &cancel).await;
                Ok(res)
            }
            "SearchIMessages" => {
                let mut res = self.messages.search(&req.arguments, &cancel).await?;
                self.enrich_people(&mut res, &cancel).await;
                Ok(res)
            }
            "IMessageActivity" => {
                let mut res = self.messages.activity(&req.arguments, &cancel).await?;
                self.enrich_people(&mut res, &cancel).await;
                Ok(res)
            }
            "FetchIMessageAttachment" => {
                self.messages
                    .fetch_attachment(&req.arguments, &cancel)
                    .await
            }
            "SendIMessage" | MESSAGES_SEND_FILES_TOOL => {
                if req.tool == MESSAGES_SEND_FILES_TOOL {
                    let atts = validate_messages_send_files(req.arguments.get("attachments"))?;
                    if atts.is_empty() {
                        return Err(CoreError::validation(
                            "imessage_send_invalid",
                            "Attachments are required",
                        ));
                    }
                }

                // Durable per-callId idempotency guard (when dispatcher wasn't already wrapping it)
                let use_local_receipt = !req.idempotent_side_effect && self.receipts.is_some();
                if use_local_receipt
                    && let Some(ref receipts) = self.receipts
                    && let ReceiptBeginOutcome::ReplayCached(val) =
                        receipts.begin(&req.bot_id, &req.call_id, &req.arguments)?
                {
                    return Ok(val);
                }

                let send_res = self.messages.send_message(&req.arguments, &cancel).await;
                match send_res {
                    Ok(val) => {
                        self.access
                            .note_automation(MessagesGrantState::Granted)
                            .await;
                        if use_local_receipt && let Some(ref receipts) = self.receipts {
                            let _ = receipts.mark_completed(&req.bot_id, &req.call_id, val.clone());
                        }
                        Ok(val)
                    }
                    Err(err) => {
                        if err.code == "automation_denied" {
                            self.access
                                .note_automation(MessagesGrantState::Denied)
                                .await;
                            // Automation was refused before anything was sent; remove/abort receipt so retry works after grant.
                            return Err(CoreError::forbidden(
                                "automation_denied",
                                "This Mac has not granted BotSeat Automation for Messages.",
                            ));
                        }
                        if use_local_receipt && let Some(ref receipts) = self.receipts {
                            let _ = receipts.mark_uncertain(&req.bot_id, &req.call_id);
                        }
                        Err(err.into_core_error())
                    }
                }
            }
            other => Err(CoreError::not_found(
                "capability_unsupported",
                format!("Unknown Messages capability '{other}'"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{NativeCmdError, NativeCommandRunner};
    use std::sync::atomic::AtomicUsize;

    struct FakeSendRunner {
        response: String,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl NativeCommandRunner for FakeSendRunner {
        async fn run(
            &self,
            program: &str,
            _args: &[String],
            _stdin: Option<&[u8]>,
            _timeout: Duration,
            _cancel: &CancellationToken,
        ) -> Result<String, NativeCmdError> {
            if program == "/usr/bin/osascript" {
                self.calls.fetch_add(1, Ordering::SeqCst);
                return Ok(self.response.clone());
            }
            Ok("[]".to_owned())
        }
    }

    #[tokio::test]
    async fn non_macos_host_reports_messages_platform_unsupported() {
        let tmp = tempfile::tempdir().unwrap();
        let runner = Arc::new(FakeSendRunner {
            response: "submitted".to_owned(),
            calls: AtomicUsize::new(0),
        });
        let handler = MacMessagesCapabilityHandler::new(
            MessagesBridgeConfig {
                platform_supported: false,
            },
            true,
            Arc::new(MessagesAccess::new(
                runner.clone(),
                tmp.path().to_path_buf(),
                tmp.path().join("TCC.db"),
                vec![],
            )),
            Arc::new(MacMessages::new(
                runner.clone(),
                tmp.path().to_path_buf(),
                tmp.path().join("outbox"),
            )),
            Arc::new(MacContacts::new(runner)),
            None,
        );

        let err = handler
            .handle(
                &CapabilityDispatchRequest {
                    tool: "FindIMessageChats".to_owned(),
                    bot_id: "bot-1".to_owned(),
                    call_id: "c-1".to_owned(),
                    machine_id: None,
                    arguments: json!({}),
                    idempotent_side_effect: false,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "messages_platform_unsupported");
    }

    #[tokio::test]
    async fn send_imessage_uses_receipts_idempotency_and_handles_automation_denied() {
        let tmp = tempfile::tempdir().unwrap();
        let receipts =
            Arc::new(NativeActionReceipts::open(tmp.path().join("receipts.json")).unwrap());
        let runner = Arc::new(FakeSendRunner {
            response: "submitted".to_owned(),
            calls: AtomicUsize::new(0),
        });
        let handler = MacMessagesCapabilityHandler::new(
            MessagesBridgeConfig {
                platform_supported: true,
            },
            true,
            Arc::new(MessagesAccess::new(
                runner.clone(),
                tmp.path().to_path_buf(),
                tmp.path().join("TCC.db"),
                vec![],
            )),
            Arc::new(MacMessages::new(
                runner.clone(),
                tmp.path().to_path_buf(),
                tmp.path().join("outbox"),
            )),
            Arc::new(MacContacts::new(runner.clone())),
            Some(receipts),
        );

        let req = CapabilityDispatchRequest {
            tool: "SendIMessage".to_owned(),
            bot_id: "bot-1".to_owned(),
            call_id: "imessage-send:card-1".to_owned(),
            machine_id: None,
            arguments: json!({"to": "+15555550100", "text": "Hello once"}),
            idempotent_side_effect: false,
        };
        let r1 = handler
            .handle(&req, CancellationToken::new())
            .await
            .unwrap();
        let r2 = handler
            .handle(&req, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(r1["kind"], "send");
        assert_eq!(r1, r2);
        assert_eq!(
            runner.calls.load(Ordering::SeqCst),
            1,
            "Duplicate callId must replay cached receipt without invoking osascript twice"
        );

        // Automation denied (-1743) reports missing grant cleanly
        let denied_runner = Arc::new(FakeSendRunner {
            response: "automation_denied".to_owned(),
            calls: AtomicUsize::new(0),
        });
        let denied_handler = MacMessagesCapabilityHandler::new(
            MessagesBridgeConfig {
                platform_supported: true,
            },
            true,
            Arc::new(MessagesAccess::new(
                denied_runner.clone(),
                tmp.path().to_path_buf(),
                tmp.path().join("TCC.db"),
                vec![],
            )),
            Arc::new(MacMessages::new(
                denied_runner.clone(),
                tmp.path().to_path_buf(),
                tmp.path().join("outbox"),
            )),
            Arc::new(MacContacts::new(denied_runner)),
            None,
        );
        let err = denied_handler
            .handle(
                &CapabilityDispatchRequest {
                    tool: "SendIMessage".to_owned(),
                    bot_id: "bot-1".to_owned(),
                    call_id: "imessage-send:card-2".to_owned(),
                    machine_id: None,
                    arguments: json!({"to": "+15555550100", "text": "Blocked"}),
                    idempotent_side_effect: false,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "automation_denied");
    }
}

//! Unified [`HostCapabilityHandler`] for macOS Messages (`FP-093`) and Contacts (`FP-094`)
//! enforcing platform gating, user Messages toggle, prompt-free pre-flight TCC permission gates,
//! Contacts `people` enrichment, and retry-safe `NativeActionReceipts` idempotent sending.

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
use crate::bridge::{
    CapabilityDispatchRequest, HostBridgeDispatcher, HostCapabilityHandler,
    is_preflight_no_side_effect_error,
};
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

    async fn enrich_people(
        &self,
        result: &mut Value,
        contacts_granted: bool,
        cancel: &CancellationToken,
    ) {
        if !contacts_granted || result.get("people").is_none() {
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
                "Messages and Contacts integration requires a connected macOS desktop.",
            ));
        }

        if !self.enabled.load(Ordering::SeqCst) {
            return Err(CoreError::conflict(
                "messages_off",
                "Messages integration is disabled on this Mac. Ask the owner to enable it in BotSeat Settings -> Computer -> Messages before trying again.",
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
                let contacts = match perms.contacts {
                    MessagesGrantState::Granted => "granted",
                    MessagesGrantState::NotAsked => "notAsked",
                    MessagesGrantState::Denied | MessagesGrantState::Unknown => "denied",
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
                let perms = self.access.permissions(Duration::ZERO, &cancel).await;
                if perms.contacts != MessagesGrantState::Granted {
                    return Err(CoreError::forbidden(
                        "permission_denied",
                        "macOS Contacts permission is not granted (contacts). Ask the owner to grant Contacts access in BotSeat Settings -> Computer -> Messages.",
                    ));
                }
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
                let perms = self.access.permissions(Duration::ZERO, &cancel).await;
                if !perms.full_disk_access {
                    return Err(CoreError::forbidden(
                        "permission_denied",
                        "macOS Full Disk Access is required to read Messages (fullDiskAccess). Ask the owner to grant Full Disk Access in BotSeat Settings -> Computer -> Messages.",
                    ));
                }
                let mut res = self.messages.find_chats(&req.arguments, &cancel).await?;
                self.enrich_people(
                    &mut res,
                    perms.contacts == MessagesGrantState::Granted,
                    &cancel,
                )
                .await;
                Ok(res)
            }
            "ChatItems" => {
                let perms = self.access.permissions(Duration::ZERO, &cancel).await;
                if !perms.full_disk_access {
                    return Err(CoreError::forbidden(
                        "permission_denied",
                        "macOS Full Disk Access is required to read Messages (fullDiskAccess). Ask the owner to grant Full Disk Access in BotSeat Settings -> Computer -> Messages.",
                    ));
                }
                let mut res = self.messages.chat_items(&req.arguments, &cancel).await?;
                self.enrich_people(
                    &mut res,
                    perms.contacts == MessagesGrantState::Granted,
                    &cancel,
                )
                .await;
                Ok(res)
            }
            "SearchIMessages" => {
                let perms = self.access.permissions(Duration::ZERO, &cancel).await;
                if !perms.full_disk_access {
                    return Err(CoreError::forbidden(
                        "permission_denied",
                        "macOS Full Disk Access is required to search Messages (fullDiskAccess). Ask the owner to grant Full Disk Access in BotSeat Settings -> Computer -> Messages.",
                    ));
                }
                let mut res = self.messages.search(&req.arguments, &cancel).await?;
                self.enrich_people(
                    &mut res,
                    perms.contacts == MessagesGrantState::Granted,
                    &cancel,
                )
                .await;
                Ok(res)
            }
            "IMessageActivity" => {
                let perms = self.access.permissions(Duration::ZERO, &cancel).await;
                if !perms.full_disk_access {
                    return Err(CoreError::forbidden(
                        "permission_denied",
                        "macOS Full Disk Access is required to inspect Messages activity (fullDiskAccess). Ask the owner to grant Full Disk Access in BotSeat Settings -> Computer -> Messages.",
                    ));
                }
                let mut res = self.messages.activity(&req.arguments, &cancel).await?;
                self.enrich_people(
                    &mut res,
                    perms.contacts == MessagesGrantState::Granted,
                    &cancel,
                )
                .await;
                Ok(res)
            }
            "FetchIMessageAttachment" => {
                let perms = self.access.permissions(Duration::ZERO, &cancel).await;
                if !perms.full_disk_access {
                    return Err(CoreError::forbidden(
                        "permission_denied",
                        "macOS Full Disk Access is required to read Messages attachments (fullDiskAccess). Ask the owner to grant Full Disk Access in BotSeat Settings -> Computer -> Messages.",
                    ));
                }
                self.messages
                    .fetch_attachment(&req.arguments, &cancel)
                    .await
            }
            "SendIMessage" | MESSAGES_SEND_FILES_TOOL => {
                // Pre-flight validation and authoritative TCC.db Automation check before taking a receipt.
                // Never hard-block an explicit owner-approved send solely on a stale in-memory observation
                // when Full Disk Access is unavailable (`M2`): only hard-block when TCC.db itself reports Denied.
                if req.tool == MESSAGES_SEND_FILES_TOOL {
                    let atts = validate_messages_send_files(req.arguments.get("attachments"))?;
                    if atts.is_empty() {
                        return Err(CoreError::validation(
                            "imessage_send_invalid",
                            "At least one attachment is required for attachment delivery.",
                        ));
                    }
                }
                if self.access.tcc_recorded_automation(&cancel).await
                    == Some(MessagesGrantState::Denied)
                {
                    return Err(CoreError::forbidden(
                        "automation_denied",
                        "macOS Automation permission for Messages is denied on this Mac.",
                    ));
                }

                // Durable per-callId idempotency guard (when dispatcher wasn't already wrapping it).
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
                        }
                        let core_err = err.into_core_error();
                        if use_local_receipt && let Some(ref receipts) = self.receipts {
                            if is_preflight_no_side_effect_error(&core_err) {
                                let _ = receipts.abort_if_running(&req.bot_id, &req.call_id);
                            } else {
                                let _ = receipts.mark_uncertain(&req.bot_id, &req.call_id);
                            }
                        }
                        Err(core_err)
                    }
                }
            }
            other => Err(CoreError::not_found(
                "capability_unsupported",
                format!("Unknown Messages capability '{other}'."),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{NativeCmdError, NativeCommandRunner};
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    struct ScriptedRunner {
        contacts_auth: Mutex<String>,
        send_outcomes: Mutex<Vec<Result<String, NativeCmdError>>>,
        send_calls: AtomicUsize,
        contacts_query_calls: AtomicUsize,
        fail_on_contacts_query: AtomicBool,
    }

    impl ScriptedRunner {
        fn new(contacts_auth: &str, send_outcomes: Vec<Result<String, NativeCmdError>>) -> Self {
            Self {
                contacts_auth: Mutex::new(contacts_auth.to_owned()),
                send_outcomes: Mutex::new(send_outcomes),
                send_calls: AtomicUsize::new(0),
                contacts_query_calls: AtomicUsize::new(0),
                fail_on_contacts_query: AtomicBool::new(false),
            }
        }
    }

    #[async_trait]
    impl NativeCommandRunner for ScriptedRunner {
        async fn run(
            &self,
            program: &str,
            args: &[String],
            _stdin: Option<&[u8]>,
            _timeout: Duration,
            _cancel: &CancellationToken,
        ) -> Result<String, NativeCmdError> {
            if program == "/usr/bin/osascript" {
                let script = args
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
                if script.contains("authorizationStatusForEntityType")
                    && !script.contains("unifiedContactsMatchingPredicateKeysToFetchError")
                {
                    return Ok(self.contacts_auth.lock().unwrap().clone());
                }
                if script.contains("unifiedContactsMatchingPredicateKeysToFetchError") {
                    self.contacts_query_calls.fetch_add(1, Ordering::SeqCst);
                    if self.fail_on_contacts_query.load(Ordering::SeqCst) {
                        panic!(
                            "Contacts query script executed while contacts permission != granted!"
                        );
                    }
                    return Ok(
                        json!({"kind": "find-contacts", "region": "US", "contacts": [], "total": 0})
                            .to_string(),
                    );
                }
                self.send_calls.fetch_add(1, Ordering::SeqCst);
                let mut q = self.send_outcomes.lock().unwrap();
                if !q.is_empty() {
                    return q.remove(0);
                }
                return Ok("submitted".to_owned());
            }
            Ok("[]".to_owned())
        }
    }

    #[tokio::test]
    async fn non_macos_host_reports_messages_platform_unsupported() {
        let tmp = tempfile::tempdir().unwrap();
        let runner = Arc::new(ScriptedRunner::new("3", vec![Ok("submitted".to_owned())]));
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
                    bot_id: "bot-1".to_owned(),
                    call_id: "call-1".to_owned(),
                    machine_id: None,
                    tool: "FindIMessageChats".to_owned(),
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
    async fn find_contacts_blocks_without_invoking_query_when_not_asked() {
        let tmp = tempfile::tempdir().unwrap();
        let runner = Arc::new(ScriptedRunner::new("0", vec![]));
        runner.fail_on_contacts_query.store(true, Ordering::SeqCst);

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
            None,
        );

        let err = handler
            .handle(
                &CapabilityDispatchRequest {
                    bot_id: "bot-1".to_owned(),
                    call_id: "call-contacts-1".to_owned(),
                    machine_id: None,
                    tool: "FindContacts".to_owned(),
                    arguments: json!({"query": "Alice"}),
                    idempotent_side_effect: false,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "permission_denied");
        assert_eq!(runner.contacts_query_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn chat_db_tools_block_with_permission_denied_when_fda_missing() {
        let tmp = tempfile::tempdir().unwrap();
        // No chat.db exists -> full_disk_access == false
        let runner = Arc::new(ScriptedRunner::new("3", vec![]));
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
            Arc::new(MacContacts::new(runner)),
            None,
        );

        for tool in [
            "FindIMessageChats",
            "ChatItems",
            "SearchIMessages",
            "IMessageActivity",
            "FetchIMessageAttachment",
        ] {
            let err = handler
                .handle(
                    &CapabilityDispatchRequest {
                        bot_id: "bot-1".to_owned(),
                        call_id: format!("call-{tool}"),
                        machine_id: None,
                        tool: tool.to_owned(),
                        arguments: json!({"query": "hi", "since": "2024-01-01T00:00:00Z"}),
                        idempotent_side_effect: false,
                    },
                    CancellationToken::new(),
                )
                .await
                .unwrap_err();
            assert_eq!(
                err.code(),
                "permission_denied",
                "tool {tool} must fail with permission_denied"
            );
        }
    }

    #[tokio::test]
    async fn automation_denied_aborts_receipt_so_same_call_id_retries_after_grant() {
        let tmp = tempfile::tempdir().unwrap();
        let receipts =
            Arc::new(NativeActionReceipts::open(tmp.path().join("receipts.json")).unwrap());
        let runner = Arc::new(ScriptedRunner::new(
            "3",
            vec![
                Ok("automation_denied".to_owned()),
                Ok("submitted".to_owned()),
            ],
        ));
        let access = Arc::new(MessagesAccess::new(
            runner.clone(),
            tmp.path().to_path_buf(),
            tmp.path().join("TCC.db"),
            vec![],
        ));
        let handler = Arc::new(MacMessagesCapabilityHandler::new(
            MessagesBridgeConfig {
                platform_supported: true,
            },
            true,
            access.clone(),
            Arc::new(MacMessages::new(
                runner.clone(),
                tmp.path().to_path_buf(),
                tmp.path().join("outbox"),
            )),
            Arc::new(MacContacts::new(runner.clone())),
            Some(receipts.clone()),
        ));

        let mut dispatcher = HostBridgeDispatcher::new().with_receipts(receipts);
        handler.register_all(&mut dispatcher);

        let req = CapabilityDispatchRequest {
            bot_id: "bot-1".to_owned(),
            call_id: "imessage-send:msg-retry-1".to_owned(),
            machine_id: None,
            tool: "SendIMessage".to_owned(),
            arguments: json!({"to": "+15555550100", "text": "Hello retry"}),
            idempotent_side_effect: true,
        };

        // 1st attempt: -1743 automation_denied -> receipt MUST be aborted (not left Running/Uncertain)
        let first_err = dispatcher
            .dispatch_capability(&req, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(first_err.code(), "automation_denied");
        assert_eq!(runner.send_calls.load(Ordering::SeqCst), 1);

        // M2: Without FDA / readable TCC.db, a retry after the owner grants Automation in System Settings
        // MUST NOT be hard-blocked by the stale in-memory Denied observation: it runs osascript again,
        // succeeds on the SAME callId, and refreshes observed automation state to Granted!
        let ok = dispatcher
            .dispatch_capability(&req, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(ok["kind"], "send");
        assert_eq!(runner.send_calls.load(Ordering::SeqCst), 2);
        let refreshed_perms = access
            .permissions_macos(Duration::ZERO, &CancellationToken::new())
            .await;
        assert_eq!(refreshed_perms.automation, MessagesGrantState::Granted);

        // 3rd attempt with same callId replays cached result without re-sending
        let replay = dispatcher
            .dispatch_capability(&req, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(replay["kind"], "send");
        assert_eq!(runner.send_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn tcc_db_recorded_denial_blocks_preflight_without_calling_osascript() {
        let tmp = tempfile::tempdir().unwrap();
        let tcc_path = tmp.path().join("TCC.db");
        std::fs::write(&tcc_path, b"stub").unwrap();

        struct TccDeniedRunner {
            osascript_send_calls: AtomicUsize,
        }

        #[async_trait]
        impl NativeCommandRunner for TccDeniedRunner {
            async fn run(
                &self,
                program: &str,
                args: &[String],
                _stdin: Option<&[u8]>,
                _timeout: Duration,
                _cancel: &CancellationToken,
            ) -> Result<String, NativeCmdError> {
                if program.ends_with("sqlite3") {
                    return Ok(json!([{"auth_value": 0}]).to_string());
                }
                if program == "/usr/bin/osascript" && args.join(" ").contains("Messages") {
                    self.osascript_send_calls.fetch_add(1, Ordering::SeqCst);
                }
                Ok("submitted".to_owned())
            }
        }

        let runner = Arc::new(TccDeniedRunner {
            osascript_send_calls: AtomicUsize::new(0),
        });
        let access = Arc::new(MessagesAccess::new(
            runner.clone(),
            tmp.path().to_path_buf(),
            tcc_path,
            vec!["com.botseat.desktop".to_owned()],
        ));
        let handler = MacMessagesCapabilityHandler::new(
            MessagesBridgeConfig {
                platform_supported: true,
            },
            true,
            access,
            Arc::new(MacMessages::new(
                runner.clone(),
                tmp.path().to_path_buf(),
                tmp.path().join("outbox"),
            )),
            Arc::new(MacContacts::new(runner.clone())),
            None,
        );

        let err = handler
            .handle(
                &CapabilityDispatchRequest {
                    bot_id: "bot-1".to_owned(),
                    call_id: "imessage-send:tcc-blocked".to_owned(),
                    machine_id: None,
                    tool: "SendIMessage".to_owned(),
                    arguments: json!({"to": "+15555550100", "text": "Blocked by TCC"}),
                    idempotent_side_effect: false,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "automation_denied");
        assert_eq!(runner.osascript_send_calls.load(Ordering::SeqCst), 0);
    }
}

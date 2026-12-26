//! Zero-IO domain contracts, validation, capability metadata, and recipient allowlist types
//! for macOS Messages (`FP-093`) and Contacts (`FP-094`) host bridge integration.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

pub const MESSAGES_SEND_MAX_FILES: usize = 10;
pub const MESSAGES_SEND_MAX_BYTES: usize = 25 * 1024 * 1024;
pub const MESSAGES_ATTACHMENT_MAX_BYTES: usize = 100 * 1024 * 1024;
pub const MESSAGES_SEND_FILES_TOOL: &str = "SendIMessageWithAttachments";
pub const MESSAGES_RECIPIENT_NAME_MAX_CHARS: usize = 80;
pub const CONTACTS_MAX_RESULTS: usize = 200;

/// Pre-flight error codes where Messages delivery did not start and the approval card should
/// reopen to `pending` so the owner can fix settings/permissions and press Send again.
pub const PREFLIGHT_REOPEN_ERROR_CODES: &[&str] = &["messages_off", "automation_denied"];

/// Deterministic pre-send rejection codes guaranteeing no message or attachment was dispatched
/// to `Messages.app`, shared across host-bridge receipt abortion and server card settlement.
pub const PREFLIGHT_DETERMINISTIC_FAILURE_CODES: &[&str] = &[
    "chat_not_found",
    "imessage_send_invalid",
    "imessage_attachments_too_large",
    "messages_platform_unsupported",
    "capability_unsupported",
    "permission_denied",
    "outbox_failed",
    "send_cancelled_before_dispatch",
];

/// Returns `true` only when `code` guarantees no external Messages side effect was initiated,
/// so a `Running` action receipt may be safely aborted for retry with the same `call_id`.
pub fn is_preflight_no_side_effect_code(code: &str) -> bool {
    PREFLIGHT_REOPEN_ERROR_CODES.contains(&code)
        || PREFLIGHT_DETERMINISTIC_FAILURE_CODES.contains(&code)
}

/// Returns `true` only when `code` is a deterministic pre-send rejection that may settle an
/// `imessage-send` card as terminal `failed` rather than ambiguous `unknown`.
pub fn is_deterministic_pre_send_rejection_code(code: &str) -> bool {
    PREFLIGHT_DETERMINISTIC_FAILURE_CODES.contains(&code)
}

/// Authoritative list of the 8 macOS Messages & Contacts host-bridge tools.
pub const DESKTOP_MESSAGES_TOOLS: &[&str] = &[
    "ChatItems",
    "CheckIMessagePermissions",
    "FetchIMessageAttachment",
    "FindContacts",
    "FindIMessageChats",
    "IMessageActivity",
    "SearchIMessages",
    "SendIMessage",
];

/// Return true if `tool` is one of the 8 macOS Messages / Contacts bridge tools.
pub fn is_desktop_messages_tool(tool: &str) -> bool {
    DESKTOP_MESSAGES_TOOLS.contains(&tool.trim()) || tool.trim() == MESSAGES_SEND_FILES_TOOL
}

/// Permission status reported by macOS host for Automation / Contacts grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum MessagesGrantState {
    Granted,
    Denied,
    NotAsked,
    #[default]
    Unknown,
}

impl MessagesGrantState {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Denied => "denied",
            Self::NotAsked => "notAsked",
            Self::Unknown => "unknown",
        }
    }
}

/// Snapshot of macOS TCC grants relevant to Messages and Contacts (prompt-free).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostMessagesPermissions {
    #[serde(default)]
    pub full_disk_access: bool,
    #[serde(default)]
    pub automation: MessagesGrantState,
    #[serde(default)]
    pub contacts: MessagesGrantState,
}

/// Messages capability block stored under `host_machines.capabilities.extensions["messages"]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostMessagesCapability {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub permissions: HostMessagesPermissions,
}

impl HostMessagesCapability {
    /// Compute canonical availability label (`unsupported` | `off` | `needs_permission` | `ready`).
    pub fn effective_status(&self) -> &'static str {
        if !self.supported {
            return "unsupported";
        }
        if !self.enabled {
            return "off";
        }
        if !self.permissions.full_disk_access
            || self.permissions.automation != MessagesGrantState::Granted
            || self.permissions.contacts != MessagesGrantState::Granted
        {
            return "needs_permission";
        }
        "ready"
    }
}

/// Contacts capability summary stored under `host_machines.capabilities.extensions["contacts"]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostContactsCapability {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub permission: MessagesGrantState,
}

/// A normalized `SendIMessage` request; sandbox `attachmentPaths` are snapshotted before approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessagesSend {
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_name: Option<String>,
}

/// Server-to-Mac binary attachment transfer payload (bytes are never stored in approval-card metadata).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessagesSendFile {
    pub file_name: String,
    pub bytes_base64: String,
}

/// Frozen attachment descriptor persisted in approval-card metadata after SHA-256 snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FrozenMessageAttachment {
    pub asset_id: String,
    pub file_name: String,
    pub byte_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// Recipient metadata rendered on the approval card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessagesSendRecipientInfo {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    pub allowable: bool,
}

/// Single allowed-recipient entry persisted per host machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessagesAllowedRecipientView {
    pub recipient: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_name: Option<String>,
}

/// Wire view returned by `GET/PATCH /api/v0/machines/:machineId/messages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MachineMessagesSettingsView {
    pub machine_id: Uuid,
    pub messages_supported: bool,
    pub messages_enabled: bool,
    pub send_without_asking: bool,
    pub allowed_recipients: Vec<MessagesAllowedRecipientView>,
}

fn is_hidden_name_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
    )
}

/// Sanitize a display name for approval cards: strip invisible bidi/control characters,
/// collapse whitespace to single spaces, and bound to 80 Unicode scalar values.
pub fn bounded_recipient_name(raw: Option<&str>) -> Option<String> {
    let input = raw?;
    let mut cleaned = String::with_capacity(input.len().min(128));
    let mut prev_space = true;
    for ch in input.chars() {
        if is_hidden_name_char(ch) {
            continue;
        }
        if ch.is_whitespace() || ch.is_control() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        cleaned.push(ch);
        prev_space = false;
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed
        .chars()
        .take(MESSAGES_RECIPIENT_NAME_MAX_CHARS)
        .collect();
    if bounded.is_empty() {
        None
    } else {
        Some(bounded)
    }
}

/// Normalize a recipient handle for allowlist lookup (emails lowercased, phone trimmed).
pub fn normalize_messages_recipient_key(recipient: &str) -> String {
    let trimmed = recipient.trim();
    if trimmed.contains('@') {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

/// Validate strict E.164 format (`+[1-9][0-9]{6,14}`).
pub fn is_valid_e164(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 8 || bytes.len() > 16 || bytes[0] != b'+' {
        return false;
    }
    if !(b'1'..=b'9').contains(&bytes[1]) {
        return false;
    }
    bytes[2..].iter().all(|b| b.is_ascii_digit())
}

/// Validate strict sendable email address (`[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+`).
pub fn is_valid_sendable_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let local_ok = local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-'));
    let domain_ok = domain
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    local_ok && domain_ok
}

/// Validate a macOS Messages chat GUID (`^(?:any|iMessage|SMS|RCS);([+-]);[A-Za-z0-9._@;+-]+$`).
pub fn is_valid_chat_guid(value: &str) -> bool {
    if value.is_empty()
        || !value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b';' | b'+' | b'-')
        })
    {
        return false;
    }
    let Some((prefix, rest)) = value.split_once(';') else {
        return false;
    };
    if !matches!(prefix, "any" | "iMessage" | "SMS" | "RCS") {
        return false;
    }
    let Some((kind, identifier)) = rest.split_once(';') else {
        return false;
    };
    matches!(kind, "+" | "-") && !identifier.is_empty()
}

/// Validate a raw JSON `SendIMessage` argument object and normalize it into [`MessagesSend`].
pub fn validate_message_send(
    args: &serde_json::Value,
    has_attachments: bool,
) -> Result<MessagesSend, CoreError> {
    let Some(obj) = args.as_object() else {
        return Err(CoreError::validation(
            "imessage_send_invalid",
            "SendIMessage arguments must be a JSON object",
        ));
    };

    let attachment_paths = match obj.get("attachmentPaths") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(items)) => {
            if items.is_empty() || items.len() > MESSAGES_SEND_MAX_FILES {
                return Err(CoreError::validation(
                    "imessage_send_invalid",
                    format!(
                        "attachmentPaths accepts between 1 and {MESSAGES_SEND_MAX_FILES} absolute sandbox file paths."
                    ),
                ));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(path) = item.as_str() else {
                    return Err(CoreError::validation(
                        "imessage_send_invalid",
                        format!(
                            "attachmentPaths accepts between 1 and {MESSAGES_SEND_MAX_FILES} absolute sandbox file paths."
                        ),
                    ));
                };
                if !path.starts_with('/') || path.contains(['\0', '\r', '\n']) {
                    return Err(CoreError::validation(
                        "imessage_send_invalid",
                        format!(
                            "attachmentPaths accepts between 1 and {MESSAGES_SEND_MAX_FILES} absolute sandbox file paths."
                        ),
                    ));
                }
                out.push(path.to_owned());
            }
            Some(out)
        }
        Some(_) => {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                format!(
                    "attachmentPaths accepts between 1 and {MESSAGES_SEND_MAX_FILES} absolute sandbox file paths."
                ),
            ));
        }
    };

    let text = match obj.get("text") {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Message body text must be a string, or supply at least one attachment.",
            ));
        }
    };

    if text.is_empty() && attachment_paths.is_none() && !has_attachments {
        return Err(CoreError::validation(
            "imessage_send_invalid",
            "Provide non-empty text or at least one attachment to deliver.",
        ));
    }

    let to_val = obj.get("to").filter(|v| !v.is_null());
    let chat_id_val = obj.get("chatId").filter(|v| !v.is_null());

    if to_val.is_some() && chat_id_val.is_some() {
        return Err(CoreError::validation(
            "imessage_send_invalid",
            "Specify only one target: either `to` or `chatId`.",
        ));
    }
    if to_val.is_none() && chat_id_val.is_none() {
        return Err(CoreError::validation(
            "imessage_send_invalid",
            "A recipient target is required: supply `to` (E.164 phone or email) or `chatId` (conversation GUID).",
        ));
    }

    let to = match to_val {
        None => None,
        Some(serde_json::Value::String(s)) if is_valid_e164(s) || is_valid_sendable_email(s) => {
            Some(s.clone())
        }
        Some(_) => {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Target `to` must be a single E.164 phone number (e.g. +15555550100) or email address with no whitespace; look up contacts via FindContacts.",
            ));
        }
    };

    let chat_id = match chat_id_val {
        None => None,
        Some(serde_json::Value::String(s)) if is_valid_chat_guid(s) => Some(s.clone()),
        Some(_) => {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Target `chatId` must match the exact conversation GUID returned by FindIMessageChats.",
            ));
        }
    };

    let service = match obj.get("service") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) if matches!(s.as_str(), "auto" | "iMessage" | "SMS") => {
            Some(s.clone())
        }
        Some(_) => {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Invalid message service",
            ));
        }
    };

    let recipient_name = if to.is_some() {
        bounded_recipient_name(obj.get("recipientName").and_then(serde_json::Value::as_str))
    } else {
        None
    };

    Ok(MessagesSend {
        text,
        attachment_paths,
        to,
        chat_id,
        service,
        recipient_name,
    })
}

/// Validate a base64 attachment payload array (`1..=10` files, valid names, total decoded `<= 25 MiB`).
pub fn validate_messages_send_files(
    value: Option<&serde_json::Value>,
) -> Result<Vec<MessagesSendFile>, CoreError> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = val.as_array() else {
        return Err(CoreError::validation(
            "imessage_send_invalid",
            format!("Pass 1–{MESSAGES_SEND_MAX_FILES} attachments"),
        ));
    };
    if items.is_empty() || items.len() > MESSAGES_SEND_MAX_FILES {
        return Err(CoreError::validation(
            "imessage_send_invalid",
            format!("Pass 1–{MESSAGES_SEND_MAX_FILES} attachments"),
        ));
    }

    let max_b64_len = MESSAGES_SEND_MAX_BYTES.div_ceil(3) * 4;
    let mut total_bytes: usize = 0;
    let mut out = Vec::with_capacity(items.len());

    for item in items {
        let Some(obj) = item.as_object() else {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Attachment fileName must be a safe basename without path separators.",
            ));
        };
        let Some(file_name) = obj.get("fileName").and_then(serde_json::Value::as_str) else {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Attachment fileName must be a safe basename without path separators.",
            ));
        };
        if file_name.is_empty()
            || file_name.len() > 255
            || file_name == "."
            || file_name == ".."
            || file_name
                .chars()
                .any(|c| c == '/' || c == '\\' || c.is_control())
        {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Attachment fileName must be a safe basename without path separators.",
            ));
        }

        let Some(b64) = obj.get("bytesBase64").and_then(serde_json::Value::as_str) else {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Attachment bytesBase64 must be valid standard base64 within the 25 MiB ceiling.",
            ));
        };
        if b64.len() > max_b64_len || !is_valid_standard_base64(b64) {
            return Err(CoreError::validation(
                "imessage_send_invalid",
                "Attachment bytesBase64 must be valid standard base64 within the 25 MiB ceiling.",
            ));
        }
        let padding = if b64.ends_with("==") {
            2
        } else if b64.ends_with('=') {
            1
        } else {
            0
        };
        let decoded_len = (b64.len() / 4) * 3 - padding;
        total_bytes = total_bytes.saturating_add(decoded_len);
        if total_bytes > MESSAGES_SEND_MAX_BYTES {
            return Err(CoreError::validation(
                "imessage_attachments_too_large",
                "Combined attachment payload exceeds the 25 MiB delivery ceiling.",
            ));
        }

        out.push(MessagesSendFile {
            file_name: file_name.to_owned(),
            bytes_base64: b64.to_owned(),
        });
    }

    Ok(out)
}

fn is_valid_standard_base64(s: &str) -> bool {
    if s.len().rem_euclid(4) != 0 {
        return false;
    }
    if s.is_empty() {
        return true;
    }
    let bytes = s.as_bytes();
    if bytes[0] == b'=' {
        return false;
    }
    let pad_start = bytes.iter().position(|&b| b == b'=').unwrap_or(bytes.len());
    if bytes.len() - pad_start > 2 {
        return false;
    }
    let body_ok = bytes[..pad_start]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'));
    let pad_ok = bytes[pad_start..].iter().all(|&b| b == b'=');
    body_ok && pad_ok
}

/// Derive approval-card recipient display label, handle, and whether per-recipient allowlisting
/// is permitted (strictly `true` only for one-to-one `to` sends).
pub fn messages_send_recipient(send: &MessagesSend) -> MessagesSendRecipientInfo {
    if let Some(ref to) = send.to {
        let label = send
            .recipient_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(to)
            .to_owned();
        return MessagesSendRecipientInfo {
            label,
            handle: Some(to.clone()),
            allowable: true,
        };
    }
    if let Some(ref chat_id) = send.chat_id
        && let Some((_, rest)) = chat_id.split_once(";-;")
        && !rest.is_empty()
    {
        return MessagesSendRecipientInfo {
            label: rest.to_owned(),
            handle: Some(rest.to_owned()),
            allowable: false,
        };
    }
    MessagesSendRecipientInfo {
        label: "Group chat".to_owned(),
        handle: None,
        allowable: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_send_to_and_chat_id_and_rejects_bad_inputs() {
        let ok_to = validate_message_send(
            &json!({
                "to": "+15555550100",
                "text": "Hello!",
                "recipientName": "  \u{202E}Maya\t\nChen  ",
                "service": "auto"
            }),
            false,
        )
        .unwrap();
        assert_eq!(ok_to.to.as_deref(), Some("+15555550100"));
        assert_eq!(ok_to.recipient_name.as_deref(), Some("Maya Chen"));
        let info = messages_send_recipient(&ok_to);
        assert_eq!(info.label, "Maya Chen");
        assert_eq!(info.handle.as_deref(), Some("+15555550100"));
        assert!(info.allowable);

        let ok_group = validate_message_send(
            &json!({
                "chatId": "any;+;chat123456",
                "text": "Hi group",
                "recipientName": "Ignored"
            }),
            false,
        )
        .unwrap();
        assert!(ok_group.recipient_name.is_none());
        let ginfo = messages_send_recipient(&ok_group);
        assert_eq!(ginfo.label, "Group chat");
        assert!(!ginfo.allowable);

        let ok_dm_guid = validate_message_send(
            &json!({
                "chatId": "iMessage;-;alex@example.com",
                "attachmentPaths": ["/tmp/photo.jpg"]
            }),
            false,
        )
        .unwrap();
        let dinfo = messages_send_recipient(&ok_dm_guid);
        assert_eq!(dinfo.label, "alex@example.com");
        assert!(!dinfo.allowable);

        // Both to and chatId rejected
        assert!(
            validate_message_send(
                &json!({"to": "+15555550100", "chatId": "any;-;+15555550100", "text": "x"}),
                false
            )
            .is_err()
        );
        // National format rejected
        assert!(validate_message_send(&json!({"to": "555-0100", "text": "x"}), false).is_err());
        // Relative attachment path rejected
        assert!(
            validate_message_send(
                &json!({"to": "+15555550100", "attachmentPaths": ["relative.txt"]}),
                false
            )
            .is_err()
        );
        // Empty text without attachments rejected
        assert!(validate_message_send(&json!({"to": "+15555550100", "text": ""}), false).is_err());
    }

    #[test]
    fn validates_attachment_files_and_rejects_traversal_and_oversize() {
        let valid = validate_messages_send_files(Some(&json!([
            {"fileName": "report.pdf", "bytesBase64": "SGVsbG8="}
        ])))
        .unwrap();
        assert_eq!(valid.len(), 1);
        assert_eq!(valid[0].file_name, "report.pdf");

        assert!(
            validate_messages_send_files(Some(&json!([
                {"fileName": "../secret.txt", "bytesBase64": "SGVsbG8="}
            ])))
            .is_err()
        );
        assert!(
            validate_messages_send_files(Some(&json!([
                {"fileName": "bad.txt", "bytesBase64": "not-base64!"}
            ])))
            .is_err()
        );
    }

    #[test]
    fn normalizes_recipient_keys() {
        assert_eq!(
            normalize_messages_recipient_key("Alex@Example.COM "),
            "alex@example.com"
        );
        assert_eq!(
            normalize_messages_recipient_key(" +15555550100 "),
            "+15555550100"
        );
    }
}

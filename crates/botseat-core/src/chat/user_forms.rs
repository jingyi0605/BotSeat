//! User form card validation, strict receipt allowlisting (zero user values), and target remapping (`FP-031`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::CoreError;

pub const MAX_USER_FORM_FIELDS: usize = 8;
pub const MAX_USER_FORM_TITLE_CHARS: usize = 120;
pub const MAX_USER_FORM_INSTRUCTION_CHARS: usize = 400;
pub const MAX_USER_FORM_SELECT_OPTIONS: usize = 20;

const ALLOWED_DIAGNOSTIC_CODES: &[&str] = &[
    "ok",
    "pending_host_fill",
    "target_not_found",
    "target_not_editable",
    "target_not_visible",
    "domain_mismatch",
    "secret_held",
    "user_skipped",
    "driver_timeout",
    "submit_blocked",
];

/// Forbidden payment/ID keywords when `submitAfterFill` is enabled or for sensitive payment fields.
const FORBIDDEN_PAYMENT_OR_ID_KEYWORDS: &[&str] = &[
    "card_number",
    "cardnumber",
    "credit_card",
    "creditcard",
    "cvv",
    "cvc",
    "security_code",
    "pan",
    "iban",
    "routing_number",
    "ssn",
    "social_security",
    "passport",
    "id_number",
    "national_id",
    "身份证",
    "银行卡",
    "卡号",
    "安全码",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserFormFieldType {
    Text,
    Email,
    Tel,
    Password,
    Otp,
    Number,
    Date,
    Select,
    Textarea,
    Checkbox,
}

impl UserFormFieldType {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Email => "email",
            Self::Tel => "tel",
            Self::Password => "password",
            Self::Otp => "otp",
            Self::Number => "number",
            Self::Date => "date",
            Self::Select => "select",
            Self::Textarea => "textarea",
            Self::Checkbox => "checkbox",
        }
    }

    pub fn is_single_line(&self) -> bool {
        matches!(
            self,
            Self::Text
                | Self::Email
                | Self::Tel
                | Self::Password
                | Self::Otp
                | Self::Number
                | Self::Date
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFormField {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub field_type: UserFormFieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFormSpec {
    pub title: String,
    pub instruction: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    pub fields: Vec<UserFormField>,
    #[serde(default)]
    pub submit_after_fill: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserFormReceiptStatus {
    Pending,
    Filled,
    Held,
    Unfilled,
    Dropped,
    Unknown,
}

impl UserFormReceiptStatus {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Filled => "filled",
            Self::Held => "held",
            Self::Unfilled => "unfilled",
            Self::Dropped => "dropped",
            Self::Unknown => "unknown",
        }
    }
}

/// Format a strictly zero-plaintext summary of an allowlisted `UserFormReceipt`
/// for bot wakeups, recent history, and `ReadTranscript`.
pub fn format_user_form_receipt_summary(receipt: &UserFormReceipt) -> String {
    let field_parts: Vec<String> = receipt
        .fields
        .iter()
        .map(|f| match f.diagnostic.as_deref() {
            Some(diag) if !diag.is_empty() => {
                format!("{}: {} ({diag})", f.field_id, f.status.as_str())
            }
            _ => format!("{}: {}", f.field_id, f.status.as_str()),
        })
        .collect();
    if field_parts.is_empty() {
        format!("submitted={}", receipt.submitted)
    } else {
        format!(
            "submitted={}; {}",
            receipt.submitted,
            field_parts.join(", ")
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFormReceiptField {
    pub field_id: String,
    pub status: UserFormReceiptStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
}

/// Strictly allowlisted user form fill receipt. NEVER contains any user-supplied field values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFormReceipt {
    pub submitted: bool,
    pub fields: Vec<UserFormReceiptField>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserFormTargetKind {
    Ref,
    Selector,
    Label,
}

impl UserFormTargetKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Ref => "ref",
            Self::Selector => "selector",
            Self::Label => "label",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFormTargetLocator {
    pub kind: UserFormTargetKind,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFormTargetRemap {
    pub field_id: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_kind: Option<UserFormTargetKind>,
}

fn is_valid_domain(domain: &str) -> bool {
    let trimmed = domain.trim();
    if trimmed.is_empty() || trimmed.len() > 253 || trimmed.contains("://") || trimmed.contains('/')
    {
        return false;
    }
    if trimmed.contains('@') || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    trimmed.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn looks_like_payment_or_id_field(field: &UserFormField) -> bool {
    let haystack = format!("{} {}", field.id, field.label).to_lowercase();
    FORBIDDEN_PAYMENT_OR_ID_KEYWORDS
        .iter()
        .any(|kw| haystack.contains(kw))
}

/// Validate a `RequestUserForm` payload according to `Spec 005` §6.3 & `design.md` §3.2.3.
pub fn validate_user_form_spec(spec: &UserFormSpec) -> Result<(), CoreError> {
    let title_len = spec.title.trim().chars().count();
    if title_len == 0 || title_len > MAX_USER_FORM_TITLE_CHARS {
        return Err(CoreError::validation(
            "user_form_invalid",
            format!("title must be 1..={MAX_USER_FORM_TITLE_CHARS} characters"),
        ));
    }
    let inst_len = spec.instruction.trim().chars().count();
    if inst_len == 0 || inst_len > MAX_USER_FORM_INSTRUCTION_CHARS {
        return Err(CoreError::validation(
            "user_form_invalid",
            format!("instruction must be 1..={MAX_USER_FORM_INSTRUCTION_CHARS} characters"),
        ));
    }
    if spec.reason.trim().is_empty() {
        return Err(CoreError::validation(
            "user_form_invalid",
            "reason must not be empty",
        ));
    }
    if spec.fields.is_empty() || spec.fields.len() > MAX_USER_FORM_FIELDS {
        return Err(CoreError::validation(
            "user_form_invalid",
            format!("fields must contain 1..={MAX_USER_FORM_FIELDS} items"),
        ));
    }

    let domain_valid = spec.domain.as_deref().is_some_and(is_valid_domain);
    if spec.domain.is_some() && !domain_valid {
        return Err(CoreError::validation(
            "user_form_invalid",
            "domain must be a valid bare hostname without scheme, path, or credentials",
        ));
    }

    let mut seen_ids = BTreeSet::new();
    let mut needs_domain = false;

    for field in &spec.fields {
        let fid = field.id.trim();
        if fid.is_empty() || !seen_ids.insert(fid.to_owned()) {
            return Err(CoreError::validation(
                "user_form_invalid",
                format!("Duplicate or empty field id '{fid}'"),
            ));
        }
        if field.label.trim().is_empty() {
            return Err(CoreError::validation(
                "user_form_invalid",
                format!("Field '{fid}' label must not be empty"),
            ));
        }
        if looks_like_payment_or_id_field(field) {
            return Err(CoreError::validation(
                "user_form_invalid",
                format!(
                    "Field '{fid}' appears to request payment card/CVV or government ID data, which is forbidden"
                ),
            ));
        }
        if field
            .target
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
            || field.secret
        {
            needs_domain = true;
        }
        if field.field_type == UserFormFieldType::Select {
            let opts = field.options.as_deref().unwrap_or(&[]);
            if opts.is_empty() || opts.len() > MAX_USER_FORM_SELECT_OPTIONS {
                return Err(CoreError::validation(
                    "user_form_invalid",
                    format!(
                        "Select field '{fid}' must specify 1..={MAX_USER_FORM_SELECT_OPTIONS} options"
                    ),
                ));
            }
        }
    }

    if needs_domain && !domain_valid {
        return Err(CoreError::validation(
            "user_form_invalid",
            "A valid domain is required whenever any field has a target or secret=true",
        ));
    }

    if spec.submit_after_fill {
        if spec.fields.len() != 1 {
            return Err(CoreError::validation(
                "user_form_invalid",
                "submitAfterFill is only allowed for a single targeted single-line field",
            ));
        }
        let only = &spec.fields[0];
        if only
            .target
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .is_empty()
            || !only.field_type.is_single_line()
        {
            return Err(CoreError::validation(
                "user_form_invalid",
                "submitAfterFill requires a single targeted single-line input field",
            ));
        }
    }

    Ok(())
}

/// Strictly parse and allowlist a host/driver form-fill receipt, discarding any unknown keys
/// or user-supplied values so plaintext NEVER enters `channel_messages`, events, logs, or prompts.
pub fn parse_user_form_receipt(
    raw: &Value,
    declared_field_ids: &[String],
) -> Result<UserFormReceipt, CoreError> {
    let obj = raw.as_object().ok_or_else(|| {
        CoreError::validation("user_form_invalid", "Receipt must be a JSON object")
    })?;
    let submitted = obj
        .get("submitted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let raw_fields = obj.get("fields").and_then(Value::as_array).ok_or_else(|| {
        CoreError::validation("user_form_invalid", "Receipt missing fields array")
    })?;

    let allowed_ids: BTreeSet<&str> = declared_field_ids.iter().map(String::as_str).collect();
    let mut fields = Vec::with_capacity(raw_fields.len());

    for item in raw_fields {
        let Some(fobj) = item.as_object() else {
            continue;
        };
        let Some(fid) = fobj.get("fieldId").and_then(Value::as_str) else {
            continue;
        };
        if !allowed_ids.contains(fid) {
            continue;
        }
        let status = match fobj.get("status").and_then(Value::as_str) {
            Some("pending") => UserFormReceiptStatus::Pending,
            Some("filled") => UserFormReceiptStatus::Filled,
            Some("held") => UserFormReceiptStatus::Held,
            Some("unfilled") => UserFormReceiptStatus::Unfilled,
            Some("dropped") => UserFormReceiptStatus::Dropped,
            _ => UserFormReceiptStatus::Unknown,
        };
        let diagnostic = fobj
            .get("diagnostic")
            .and_then(Value::as_str)
            .filter(|code| ALLOWED_DIAGNOSTIC_CODES.contains(code))
            .map(str::to_owned);
        fields.push(UserFormReceiptField {
            field_id: fid.to_owned(),
            status,
            diagnostic,
        });
    }

    Ok(UserFormReceipt { submitted, fields })
}

/// Validate `RemapUserFormTargets` payload:
/// - Accepts canonical contract shape `{ "targets": [{ "fieldId": "...", "target": { "kind": "ref"|"selector"|"label", "value": "..." } }] }`
///   as well as legacy `{ "remaps": [{ "fieldId": "...", "target": "#selector" }] }` (or a bare array).
/// - Strictly rejects any extra keys (especially `value`/`values`/`secret`/`password`/`plaintext`),
///   duplicate `fieldId`s, or empty locators so user field values can NEVER pass through.
pub fn validate_user_form_remap(raw: &Value) -> Result<Vec<UserFormTargetRemap>, CoreError> {
    let arr = match raw {
        Value::Object(top) => {
            for key in top.keys() {
                if key != "targets" && key != "remaps" {
                    return Err(CoreError::validation(
                        "user_form_invalid",
                        "RemapUserFormTargets payload only accepts 'targets' (never field values or extra keys)",
                    ));
                }
            }
            if top.contains_key("targets") && top.contains_key("remaps") {
                return Err(CoreError::validation(
                    "user_form_invalid",
                    "RemapUserFormTargets payload cannot specify both 'targets' and 'remaps'",
                ));
            }
            top.get("targets")
                .or_else(|| top.get("remaps"))
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    CoreError::validation(
                        "user_form_invalid",
                        "RemapUserFormTargets payload must contain a 'targets' array",
                    )
                })?
        }
        Value::Array(items) => items,
        _ => {
            return Err(CoreError::validation(
                "user_form_invalid",
                "RemapUserFormTargets payload must contain a 'targets' array",
            ));
        }
    };

    if arr.is_empty() || arr.len() > MAX_USER_FORM_FIELDS {
        return Err(CoreError::validation(
            "user_form_invalid",
            format!("targets must contain 1..={MAX_USER_FORM_FIELDS} entries"),
        ));
    }

    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or_else(|| {
            CoreError::validation(
                "user_form_invalid",
                "Each remap entry must be a JSON object",
            )
        })?;
        for key in obj.keys() {
            if key != "fieldId" && key != "target" {
                return Err(CoreError::validation(
                    "user_form_invalid",
                    "RemapUserFormTargets must only specify 'fieldId' and 'target' locators, never field values",
                ));
            }
        }
        let field_id = obj
            .get("fieldId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 64)
            .ok_or_else(|| {
                CoreError::validation(
                    "user_form_invalid",
                    "remap.fieldId must be 1..=64 non-empty characters",
                )
            })?;
        if !seen_ids.insert(field_id.to_owned()) {
            return Err(CoreError::validation(
                "user_form_invalid",
                format!("Duplicate remap fieldId '{field_id}'"),
            ));
        }

        let (target_str, target_kind) = match obj.get("target") {
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return Err(CoreError::validation(
                        "user_form_invalid",
                        "remap.target must be non-empty",
                    ));
                }
                (trimmed.to_owned(), None)
            }
            Some(Value::Object(tobj)) => {
                for key in tobj.keys() {
                    if key != "kind" && key != "value" {
                        return Err(CoreError::validation(
                            "user_form_invalid",
                            "remap.target object only accepts 'kind' and 'value'",
                        ));
                    }
                }
                let kind = match tobj.get("kind").and_then(Value::as_str) {
                    Some("ref") => UserFormTargetKind::Ref,
                    Some("selector") => UserFormTargetKind::Selector,
                    Some("label") => UserFormTargetKind::Label,
                    _ => {
                        return Err(CoreError::validation(
                            "user_form_invalid",
                            "remap.target.kind must be one of 'ref', 'selector', or 'label'",
                        ));
                    }
                };
                let locator_val = tobj
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "user_form_invalid",
                            "remap.target.value must be non-empty",
                        )
                    })?;
                (locator_val.to_owned(), Some(kind))
            }
            _ => {
                return Err(CoreError::validation(
                    "user_form_invalid",
                    "remap.target must be a { kind, value } locator object or non-empty selector string",
                ));
            }
        };

        out.push(UserFormTargetRemap {
            field_id: field_id.to_owned(),
            target: target_str,
            target_kind,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn validates_form_spec_domain_submit_after_fill_and_blocks_payment_fields() {
        let valid = UserFormSpec {
            title: "Sign in".to_owned(),
            instruction: "Enter your OTP code".to_owned(),
            reason: "2FA required".to_owned(),
            domain: Some("app.example.com".to_owned()),
            fields: vec![UserFormField {
                id: "otp".to_owned(),
                label: "One-time code".to_owned(),
                field_type: UserFormFieldType::Otp,
                required: true,
                secret: true,
                target: Some("#otp-input".to_owned()),
                options: None,
            }],
            submit_after_fill: true,
        };
        assert!(validate_user_form_spec(&valid).is_ok());

        // Missing domain with secret field -> rejected
        let mut no_domain = valid.clone();
        no_domain.domain = None;
        assert!(validate_user_form_spec(&no_domain).is_err());

        // Payment card field -> rejected
        let mut payment = valid.clone();
        payment.fields[0].id = "cvv".to_owned();
        assert!(validate_user_form_spec(&payment).is_err());

        // submitAfterFill with textarea -> rejected
        let mut multi_line = valid;
        multi_line.fields[0].field_type = UserFormFieldType::Textarea;
        assert!(validate_user_form_spec(&multi_line).is_err());
    }

    #[test]
    fn receipt_allowlist_never_echoes_user_values_and_remap_rejects_values() {
        let raw_receipt = json!({
            "submitted": true,
            "fields": [
                {
                    "fieldId": "pwd",
                    "status": "filled",
                    "value": "SUPER_SECRET_PASSWORD",
                    "diagnostic": "ok"
                },
                {
                    "fieldId": "pwd",
                    "status": "unfilled",
                    "diagnostic": "raw secret leaked in diagnostic"
                }
            ]
        });
        let receipt = parse_user_form_receipt(&raw_receipt, &["pwd".to_owned()]).unwrap();
        let serialized = serde_json::to_string(&receipt).unwrap();
        assert!(!serialized.contains("SUPER_SECRET_PASSWORD"));
        assert!(!serialized.contains("raw secret leaked"));
        assert_eq!(receipt.fields[0].status, UserFormReceiptStatus::Filled);
        assert_eq!(receipt.fields[0].diagnostic.as_deref(), Some("ok"));
        assert_eq!(receipt.fields[1].diagnostic, None);
        let summary = format_user_form_receipt_summary(&receipt);
        assert_eq!(summary, "submitted=true; pwd: filled (ok), pwd: unfilled");
        assert!(!summary.contains("SUPER_SECRET_PASSWORD"));

        let dirty_remap = json!({
            "remaps": [{ "fieldId": "pwd", "target": "#new", "value": "oops" }]
        });
        assert!(validate_user_form_remap(&dirty_remap).is_err());

        // Canonical contract schema `{ targets: [{ fieldId, target: { kind, value } }] }`
        let canonical = json!({
            "targets": [
                { "fieldId": "otp", "target": { "kind": "ref", "value": "e12" } },
                { "fieldId": "pwd", "target": { "kind": "selector", "value": "#password-input" } }
            ]
        });
        let parsed = validate_user_form_remap(&canonical).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].field_id, "otp");
        assert_eq!(parsed[0].target, "e12");
        assert_eq!(parsed[0].target_kind, Some(UserFormTargetKind::Ref));
        assert_eq!(parsed[1].target_kind, Some(UserFormTargetKind::Selector));

        // Duplicate fieldId rejected
        let dup = json!({
            "targets": [
                { "fieldId": "otp", "target": { "kind": "ref", "value": "e1" } },
                { "fieldId": "otp", "target": { "kind": "label", "value": "OTP" } }
            ]
        });
        assert!(validate_user_form_remap(&dup).is_err());

        // Invalid kind rejected
        let bad_kind = json!({
            "targets": [
                { "fieldId": "otp", "target": { "kind": "xpath", "value": "//input" } }
            ]
        });
        assert!(validate_user_form_remap(&bad_kind).is_err());

        // Top-level extra/value keys rejected
        let top_level_values = json!({
            "targets": [
                { "fieldId": "otp", "target": { "kind": "ref", "value": "e1" } }
            ],
            "values": { "otp": "123456" }
        });
        assert!(validate_user_form_remap(&top_level_values).is_err());
    }
}

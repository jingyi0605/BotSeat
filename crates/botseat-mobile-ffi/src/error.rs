//! Strongly-typed FFI error model with automatic secret redaction (`design.md` §5.2).

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Coarse error category exposed to Flutter UI for consistent handling and retry policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MobileErrorKind {
    Transport,
    AuthAndSpace,
    ContractAndDomain,
    SecurityAndIntegrity,
    PlatformMedia,
    Storage,
    Internal,
}

/// FFI-safe, user-localized error payload returned from Rust Core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("[{code}] {user_message_en}")]
pub struct MobileError {
    pub kind: MobileErrorKind,
    pub code: String,
    pub http_status: Option<u16>,
    pub retryable: bool,
    pub user_message_zh: String,
    pub user_message_en: String,
    pub diagnostic_context: Option<String>,
}

impl MobileError {
    pub fn new(
        kind: MobileErrorKind,
        code: impl Into<String>,
        http_status: Option<u16>,
        retryable: bool,
        user_message_zh: impl Into<String>,
        user_message_en: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            code: code.into(),
            http_status,
            retryable,
            user_message_zh: user_message_zh.into(),
            user_message_en: user_message_en.into(),
            diagnostic_context: None,
        }
    }

    pub fn with_diagnostic(mut self, raw: impl AsRef<str>) -> Self {
        self.diagnostic_context = Some(redact_secrets(raw.as_ref()));
        self
    }

    pub fn transport(
        code: impl Into<String>,
        msg_zh: impl Into<String>,
        msg_en: impl Into<String>,
    ) -> Self {
        Self::new(MobileErrorKind::Transport, code, None, true, msg_zh, msg_en)
    }

    pub fn internal(code: impl Into<String>, msg_en: impl Into<String>) -> Self {
        let msg = msg_en.into();
        Self::new(
            MobileErrorKind::Internal,
            code,
            None,
            false,
            msg.clone(),
            msg,
        )
    }

    pub fn auth_required(msg_zh: impl Into<String>, msg_en: impl Into<String>) -> Self {
        Self::new(
            MobileErrorKind::AuthAndSpace,
            "unauthorized",
            Some(401),
            false,
            msg_zh,
            msg_en,
        )
    }

    pub fn enterprise_model_locked(entry_path: &str) -> Self {
        Self::new(
            MobileErrorKind::AuthAndSpace,
            "enterprise_model_managed_by_hub",
            Some(403),
            false,
            "当前为企业空间，模型与提供者配置由企业统一管理，不可修改。",
            "Custom model or provider configuration is managed by your enterprise Hub.",
        )
        .with_diagnostic(format!("blocked_path={entry_path}"))
    }

    pub fn enterprise_fail_closed(
        code: impl Into<String>,
        http_status: Option<u16>,
        retryable: bool,
        msg_zh: impl Into<String>,
        msg_en: impl Into<String>,
    ) -> Self {
        Self::new(
            MobileErrorKind::AuthAndSpace,
            code,
            http_status,
            retryable,
            msg_zh,
            msg_en,
        )
    }

    pub fn validation(
        code: impl Into<String>,
        msg_zh: impl Into<String>,
        msg_en: impl Into<String>,
    ) -> Self {
        Self::new(
            MobileErrorKind::ContractAndDomain,
            code,
            Some(400),
            false,
            msg_zh,
            msg_en,
        )
    }

    pub fn storage(
        code: impl Into<String>,
        msg_zh: impl Into<String>,
        msg_en: impl Into<String>,
    ) -> Self {
        Self::new(MobileErrorKind::Storage, code, None, false, msg_zh, msg_en)
    }

    pub fn security(
        code: impl Into<String>,
        msg_zh: impl Into<String>,
        msg_en: impl Into<String>,
    ) -> Self {
        Self::new(
            MobileErrorKind::SecurityAndIntegrity,
            code,
            None,
            false,
            msg_zh,
            msg_en,
        )
    }

    pub fn from_http_error(status: u16, body: &str) -> Self {
        if status == 401 {
            return Self::auth_required(
                "登录会话已失效，请重新登录。",
                "Your session has expired. Please sign in again.",
            );
        }

        if let Ok(val) = serde_json::from_str::<serde_json::Value>(body)
            && let Some(err) = val.get("error")
        {
            let code = err
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("http_error")
                .to_owned();
            let message = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Request failed")
                .to_owned();
            let retryable = err
                .get("retryable")
                .and_then(|v| v.as_bool())
                .unwrap_or(status >= 500 || status == 429);
            let kind = match status {
                401 | 403 | 426 => MobileErrorKind::AuthAndSpace,
                400..=499 => MobileErrorKind::ContractAndDomain,
                _ => MobileErrorKind::Transport,
            };
            return Self::new(
                kind,
                code,
                Some(status),
                retryable,
                message.clone(),
                message,
            )
            .with_diagnostic(body);
        }

        let retryable = status >= 500 || status == 429;
        let kind = if status >= 500 {
            MobileErrorKind::Transport
        } else {
            MobileErrorKind::ContractAndDomain
        };
        Self::new(
            kind,
            format!("http_{status}"),
            Some(status),
            retryable,
            format!("服务端返回错误（HTTP {status}）"),
            format!("Server returned HTTP {status}"),
        )
        .with_diagnostic(body)
    }
}

/// Scrub bearer tokens, cookies, passwords, API keys, and master keys from diagnostic logs.
pub fn redact_secrets(input: &str) -> String {
    let mut out = input.to_owned();
    for marker in [
        "Bearer ",
        "bearer ",
        "password=",
        "\"password\"",
        "\"token\"",
        "\"secret\"",
        "\"apiKey\"",
        "\"credential\"",
        "Cookie:",
        "cookie:",
        "Set-Cookie:",
    ] {
        if out.contains(marker) {
            out = redact_after_marker(&out, marker);
        }
    }
    if out.len() > 512 {
        let mut end = 512;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out
}

fn redact_after_marker(text: &str, marker: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find(marker) {
        result.push_str(&rest[..idx + marker.len()]);
        let tail = &rest[idx + marker.len()..];
        let skip = tail
            .find(['\n', '\r', ',', '}', ';', '&'])
            .unwrap_or(tail.len());
        result.push_str("[REDACTED]");
        rest = &tail[skip..];
    }
    result.push_str(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_tokens_and_passwords_from_diagnostics() {
        let raw = r#"Authorization: Bearer secret-tok-123, {"password":"my-pw","token":"abc"}"#;
        let scrubbed = redact_secrets(raw);
        assert!(!scrubbed.contains("secret-tok-123"));
        assert!(!scrubbed.contains("my-pw"));
        assert!(!scrubbed.contains("abc"));
        assert!(scrubbed.contains("[REDACTED]"));

        // > 512 bytes of multi-byte Chinese UTF-8 must truncate safely on char boundary
        let long_zh = "中文错误诊断信息测试".repeat(40);
        assert!(long_zh.len() > 512);
        let truncated = redact_secrets(&long_zh);
        assert!(truncated.len() <= 512);
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
    }
}

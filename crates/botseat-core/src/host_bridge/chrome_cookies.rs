//! Zero-IO Chrome cookie extraction contracts, profile/hostname validators,
//! and WebKit timestamp conversion (`FP-095`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

pub const MAX_COOKIE_ORIGINS_PER_REQUEST: usize = 32;
pub const MAX_ORIGINS_PER_PROFILE: usize = 10_000;
/// Difference in seconds between Windows/WebKit epoch (1601-01-01) and Unix epoch (1970-01-01).
pub const WEBKIT_TO_UNIX_EPOCH_SECS: i64 = 11_644_473_600;

/// Strict Chrome profile directory name check (`^(?:Default|Profile \d+)$`).
pub fn validate_chrome_profile_id(profile_id: &str) -> Result<(), CoreError> {
    if profile_id == "Default" {
        return Ok(());
    }
    if let Some(rest) = profile_id.strip_prefix("Profile ")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return Ok(());
    }
    Err(CoreError::validation(
        "invalid_chrome_profile_id",
        format!("Invalid Chrome profile ID '{profile_id}'"),
    ))
}

/// Strict cookie host/origin validation preventing SQL injection and malformed hostnames.
///
/// Matches `^\.?[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$` or `^\[[a-f0-9:]+\]$` (case-insensitive input).
pub fn validate_and_normalize_cookie_host(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 255 {
        return Err(CoreError::validation(
            "invalid_cookie_origin",
            "Cookie host must be 1..=255 bytes",
        ));
    }

    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return Ok(trimmed);
        }
        return Err(CoreError::validation(
            "invalid_cookie_origin",
            format!("Invalid bracketed IPv6 cookie host '{raw}'"),
        ));
    }

    let body = trimmed.strip_prefix('.').unwrap_or(&trimmed);
    if body.is_empty() || body.contains("..") {
        return Err(CoreError::validation(
            "invalid_cookie_origin",
            format!("Invalid cookie host '{raw}'"),
        ));
    }
    let bytes = body.as_bytes();
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    let last_ok =
        bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit();
    let all_ok = bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');

    if first_ok && last_ok && all_ok {
        Ok(trimmed)
    } else {
        Err(CoreError::validation(
            "invalid_cookie_origin",
            format!("Invalid cookie host '{raw}'"),
        ))
    }
}

/// Convert Chrome's WebKit microsecond timestamp (`expires_utc`) into Unix epoch seconds.
pub fn webkit_timestamp_to_unix_secs(expires_utc: i64) -> Option<i64> {
    if expires_utc <= 0 {
        return None;
    }
    Some(expires_utc / 1_000_000 - WEBKIT_TO_UNIX_EPOCH_SECS)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CookieOriginItem {
    pub origin: String,
    pub profile_id: String,
    pub profile_display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum CookieOriginSelector {
    Plain(String),
    Qualified {
        origin: String,
        #[serde(default, rename = "profileId")]
        profile_id: Option<String>,
    },
}

impl CookieOriginSelector {
    pub fn origin(&self) -> &str {
        match self {
            Self::Plain(s) => s,
            Self::Qualified { origin, .. } => origin,
        }
    }

    pub fn profile_id(&self) -> Option<&str> {
        match self {
            Self::Plain(_) => None,
            Self::Qualified { profile_id, .. } => profile_id.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestCookieOriginApprovalInput {
    #[serde(default)]
    pub origins: Vec<CookieOriginSelector>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChromeCookieItem {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ChromeCookieErrorClass {
    ChromeSafeStoragePermissionError,
    ChromeCookieImportPermissionError,
    ChromeCookieEncryptionUnsupported,
    ChromeCookieImportError,
}

impl ChromeCookieErrorClass {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::ChromeSafeStoragePermissionError => "ChromeSafeStoragePermissionError",
            Self::ChromeCookieImportPermissionError => "ChromeCookieImportPermissionError",
            Self::ChromeCookieEncryptionUnsupported => "ChromeCookieEncryptionUnsupported",
            Self::ChromeCookieImportError => "ChromeCookieImportError",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CookieApprovalResult {
    Listed {
        items: Vec<CookieOriginItem>,
    },
    Collected {
        decision: String,
        grants: Vec<CookieOriginItem>,
        cookies: Vec<ChromeCookieItem>,
    },
    Failed {
        stage: String,
        decision: String,
        grants: Vec<CookieOriginItem>,
        #[serde(rename = "errorClass")]
        error_class: ChromeCookieErrorClass,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_profiles_and_hosts_and_blocks_sql_injection() {
        assert!(validate_chrome_profile_id("Default").is_ok());
        assert!(validate_chrome_profile_id("Profile 1").is_ok());
        assert!(validate_chrome_profile_id("Profile 42").is_ok());
        assert!(validate_chrome_profile_id("../etc").is_err());
        assert!(validate_chrome_profile_id("Profile abc").is_err());
        assert!(validate_chrome_profile_id("Profile 1/../../x").is_err());

        assert_eq!(
            validate_and_normalize_cookie_host(".GitHub.COM").unwrap(),
            ".github.com"
        );
        assert_eq!(
            validate_and_normalize_cookie_host("[2001:db8::1]").unwrap(),
            "[2001:db8::1]"
        );
        assert!(validate_and_normalize_cookie_host("foo.com' OR '1'='1").is_err());
        assert!(validate_and_normalize_cookie_host("bad..host.com").is_err());
        assert!(validate_and_normalize_cookie_host("").is_err());
    }

    #[test]
    fn converts_webkit_timestamps_accurately() {
        // 2030-01-01T00:00:00Z = 1893456000 Unix secs
        let unix = 1_893_456_000i64;
        let webkit = (unix + WEBKIT_TO_UNIX_EPOCH_SECS) * 1_000_000;
        assert_eq!(webkit_timestamp_to_unix_secs(webkit), Some(unix));
        assert_eq!(webkit_timestamp_to_unix_secs(0), None);
    }
}

//! Deterministic hardware fingerprint hashing, RFC 4122 v5 `machineId` derivation,
//! host capability metadata (preserving extension slots for deferred `FP-093`/`FP-094`),
//! and `HOST_BRIDGE_PATHS` whitelist validation (`FP-091`).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::CoreError;
use crate::host_bridge::messages::{HostContactsCapability, HostMessagesCapability};

pub const FINGERPRINT_NAMESPACE: &str = "botseat:host-machine:fingerprint:v1";
pub const MACHINE_ID_NAMESPACE: &str = "botseat:host-machine:id:v1";

/// Supported desktop/mobile host operating systems for hardware fingerprint namespacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HostPlatform {
    Macos,
    Windows,
    Linux,
}

impl HostPlatform {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }

    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Macos
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }
}

/// Derive a one-way namespaced SHA-256 hardware fingerprint hex string from raw OS hardware ID.
///
/// Formula (`docs/host-bridge-and-screen-protocol.md` §1.4):
/// `hex(SHA-256("botseat:host-machine:fingerprint:v1:" + platform + ":" + trim(raw).to_lowercase()))`
pub fn derive_hardware_fingerprint(
    platform: HostPlatform,
    raw_hardware_id: &str,
) -> Result<String, CoreError> {
    let normalized = raw_hardware_id.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(CoreError::validation(
            "machine_identity_invalid",
            "Raw hardware identifier must not be empty",
        ));
    }
    let input = format!("{FINGERPRINT_NAMESPACE}:{}:{normalized}", platform.as_str());
    let digest = Sha256::digest(input.as_bytes());
    Ok(hex::encode(digest))
}

/// Derive a deterministic RFC 4122 version 5, variant 1 UUID (`machineId`) from a hardware fingerprint.
///
/// Formula (`docs/host-bridge-and-screen-protocol.md` §1.4):
/// `uuid_bytes = SHA-256("botseat:host-machine:id:v1:" + hardware_fingerprint)[0..16]`
/// with version bits set to 5 (`0x50`) and variant bits set to RFC 4122 (`0x80`).
pub fn derive_machine_id_v5(hardware_fingerprint: &str) -> Result<Uuid, CoreError> {
    let fp = hardware_fingerprint.trim();
    validate_hardware_fingerprint(fp)?;
    let input = format!("{MACHINE_ID_NAMESPACE}:{fp}");
    let digest = Sha256::digest(input.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(Uuid::from_bytes(bytes))
}

/// Validate client-supplied hardware fingerprint format (`^[a-z0-9:_-]{16,128}$`).
pub fn validate_hardware_fingerprint(fp: &str) -> Result<(), CoreError> {
    if !(16..=128).contains(&fp.len()) {
        return Err(CoreError::validation(
            "machine_identity_invalid",
            "hardwareFingerprint length must be between 16 and 128 characters",
        ));
    }
    let valid = fp
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b':' | b'_' | b'-'));
    if !valid {
        return Err(CoreError::validation(
            "machine_identity_invalid",
            "hardwareFingerprint contains invalid characters",
        ));
    }
    Ok(())
}

/// Validate and normalize host machine display label (`1..=200` chars after trim).
pub fn validate_machine_label(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if !(1..=200).contains(&len) {
        return Err(CoreError::validation(
            "machine_identity_invalid",
            "Machine label must be between 1 and 200 characters",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Screen control permission snapshot reported by a desktop host.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostScreenPermissions {
    #[serde(default)]
    pub screen_recording: bool,
    #[serde(default)]
    pub accessibility: bool,
}

/// Screen capability block persisted in `host_machines.capabilities.screen`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostScreenCapability {
    /// Optional platform/session support marker (`None` defaults to `true` for backward
    /// compatibility; explicit `Some(false)` marks local screen control unavailable, e.g. on
    /// Linux Wayland or headless sessions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported: Option<bool>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub permissions: HostScreenPermissions,
    /// Optional readiness marker indicating whether the host relay worker has mounted
    /// `/v1/screen/*` (`voice-session`, `sync-frame`, `ax-list`). `None` defaults to `true`
    /// for backward compatibility with existing desktop hosts; explicit `Some(false)` marks
    /// voice screen control unavailable until native `/v1/screen/*` routes are mounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes_ready: Option<bool>,
}

impl HostScreenCapability {
    /// Returns `false` only when the host explicitly reports `supported: false`.
    pub fn is_supported(&self) -> bool {
        self.supported.unwrap_or(true)
    }

    /// Returns `false` only when the host explicitly reports `routesReady: false`.
    pub fn are_routes_ready(&self) -> bool {
        self.routes_ready.unwrap_or(true)
    }

    /// Compute canonical screen availability state (`unavailable` | `ready` | `needs_permission` | `off`).
    pub fn effective_status(&self) -> &'static str {
        if !self.is_supported() {
            return "unavailable";
        }
        if !self.enabled {
            return "off";
        }
        if !self.permissions.screen_recording {
            return "needs_permission";
        }
        "ready"
    }
}

/// Canonical JSONB structure for `host_machines.capabilities` (`Spec 002` table 75).
///
/// Explicitly preserves `extensions` (`messages` for `FP-093`, `contacts` for `FP-094`, and future
/// plugins) and flattened unknown keys so capability payloads round-trip cleanly without breaking
/// older or newer desktop hosts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostMachineCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<HostScreenCapability>,
    #[serde(default)]
    pub extensions: BTreeMap<String, Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl HostMachineCapabilities {
    pub const MESSAGES_EXTENSION_KEY: &'static str = "messages";
    pub const CONTACTS_EXTENSION_KEY: &'static str = "contacts";

    /// Read the typed macOS Messages capability block from `extensions["messages"]`.
    pub fn messages(&self) -> Option<HostMessagesCapability> {
        self.extensions
            .get(Self::MESSAGES_EXTENSION_KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    /// Persist a typed macOS Messages capability block into `extensions["messages"]`
    /// and mirror Contacts readiness into `extensions["contacts"]`.
    pub fn set_messages(&mut self, cap: HostMessagesCapability) {
        let contacts = HostContactsCapability {
            supported: cap.supported,
            enabled: cap.enabled,
            permission: cap.permissions.contacts,
        };
        if let Ok(val) = serde_json::to_value(&cap) {
            self.extensions
                .insert(Self::MESSAGES_EXTENSION_KEY.to_owned(), val);
        }
        if let Ok(val) = serde_json::to_value(&contacts) {
            self.extensions
                .insert(Self::CONTACTS_EXTENSION_KEY.to_owned(), val);
        }
    }

    /// Read the typed macOS Contacts capability block from `extensions["contacts"]`.
    pub fn contacts(&self) -> Option<HostContactsCapability> {
        self.extensions
            .get(Self::CONTACTS_EXTENSION_KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }
}

/// Cleanup mode for `POST /api/v0/machines/cleanup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MachineCleanupMode {
    Offline,
    Duplicates,
}

impl MachineCleanupMode {
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim() {
            "offline" => Ok(Self::Offline),
            "duplicates" => Ok(Self::Duplicates),
            other => Err(CoreError::validation(
                "machine_cleanup_invalid",
                format!("Unsupported cleanup mode '{other}'; expected 'offline' or 'duplicates'"),
            )),
        }
    }
}

/// Strict whitelist validator for `HOST_BRIDGE_PATHS` (`docs/host-bridge-and-screen-protocol.md` §1.3).
pub fn validate_host_bridge_path(method: &str, path: &str) -> Result<(), CoreError> {
    let m = method.to_ascii_uppercase();
    let clean_path = path.split('?').next().unwrap_or(path);
    let allowed = match (m.as_str(), clean_path) {
        ("GET", "/health" | "/v1/imessage/permissions") => true,
        (
            "POST",
            "/v1/machines"
            | "/v1/capabilities"
            | "/v1/read"
            | "/v1/shell"
            | "/v1/await-shell"
            | "/v1/file-transfer"
            | "/v1/storage/roots"
            | "/v1/storage/list"
            | "/v1/storage/read"
            | "/v1/storage/write"
            | "/v1/storage/mkdir"
            | "/v1/storage/move"
            | "/v1/storage/delete"
            | "/v1/screen/voice-session"
            | "/v1/screen/sync-frame"
            | "/v1/screen/ax-list"
            | "/v1/imessage/permissions"
            | "/v1/imessage/chats"
            | "/v1/imessage/items"
            | "/v1/imessage/search"
            | "/v1/imessage/activity"
            | "/v1/imessage/attachment"
            | "/v1/imessage/send"
            | "/v1/contacts/find",
        ) => true,
        ("GET" | "PUT", p) if p.starts_with("/v1/file-transfer/") => {
            let id = &p["/v1/file-transfer/".len()..];
            !id.contains('/') && Uuid::parse_str(id).is_ok()
        }
        _ => false,
    };

    if !allowed {
        return Err(CoreError::forbidden(
            "host_bridge_path_forbidden",
            format!("Path '{method} {clean_path}' is not in HOST_BRIDGE_PATHS whitelist"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_fingerprint_and_uuid_v5_are_deterministic_and_rfc4122_compliant() {
        let fp1 = derive_hardware_fingerprint(
            HostPlatform::Macos,
            "  46972EE2-BF32-50F6-B9BF-E6CE997CE969 \n",
        )
        .unwrap();
        let fp2 = derive_hardware_fingerprint(
            HostPlatform::Macos,
            "46972ee2-bf32-50f6-b9bf-e6ce997ce969",
        )
        .unwrap();
        assert_eq!(fp1, fp2);
        assert_eq!(fp1.len(), 64);

        let id1 = derive_machine_id_v5(&fp1).unwrap();
        let id2 = derive_machine_id_v5(&fp2).unwrap();
        assert_eq!(id1, id2);
        let bytes = id1.as_bytes();
        assert_eq!(bytes[6] >> 4, 5, "UUID must be version 5");
        assert_eq!(bytes[8] >> 6, 0b10, "UUID must be RFC 4122 variant 1");

        // Different platform produces distinct fingerprint & machineId
        let fp_win = derive_hardware_fingerprint(
            HostPlatform::Windows,
            "46972ee2-bf32-50f6-b9bf-e6ce997ce969",
        )
        .unwrap();
        assert_ne!(fp1, fp_win);
        assert_ne!(id1, derive_machine_id_v5(&fp_win).unwrap());
    }

    #[test]
    fn capabilities_extensibility_round_trips_deferred_slots() {
        let raw = serde_json::json!({
            "screen": {
                "enabled": true,
                "permissions": { "screenRecording": true, "accessibility": false }
            },
            "extensions": {
                "imessage_bridge": { "deferred": true },
                "contacts": { "deferred": true }
            },
            "futurePluginV2": { "ready": false }
        });
        let parsed: HostMachineCapabilities = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(parsed.screen.as_ref().unwrap().effective_status(), "ready");
        assert!(parsed.extensions.contains_key("imessage_bridge"));
        assert!(parsed.extensions.contains_key("contacts"));
        assert!(parsed.extra.contains_key("futurePluginV2"));
        let round = serde_json::to_value(&parsed).unwrap();
        assert_eq!(round, raw);

        // Explicit `supported: false` MUST map to `unavailable` regardless of enabled/permissions.
        let unsupported = HostScreenCapability {
            supported: Some(false),
            enabled: true,
            permissions: HostScreenPermissions {
                screen_recording: false,
                accessibility: false,
            },
            routes_ready: Some(false),
        };
        assert!(!unsupported.is_supported());
        assert_eq!(unsupported.effective_status(), "unavailable");
    }

    #[test]
    fn host_bridge_paths_whitelist_blocks_unlisted_routes() {
        assert!(validate_host_bridge_path("GET", "/health").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/capabilities").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/shell").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/await-shell").is_ok());
        let tid = Uuid::now_v7();
        assert!(validate_host_bridge_path("PUT", &format!("/v1/file-transfer/{tid}")).is_ok());
        assert!(validate_host_bridge_path("GET", &format!("/v1/file-transfer/{tid}")).is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/screen/voice-session").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/screen/sync-frame").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/screen/ax-list").is_ok());
        assert!(validate_host_bridge_path("GET", "/v1/imessage/permissions").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/imessage/permissions").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/imessage/chats").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/imessage/items").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/imessage/search").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/imessage/activity").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/imessage/attachment").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/imessage/send").is_ok());
        assert!(validate_host_bridge_path("POST", "/v1/contacts/find").is_ok());

        // Rejected paths
        assert!(validate_host_bridge_path("DELETE", "/v1/capabilities").is_err());
        assert!(validate_host_bridge_path("GET", "/v1/file-transfer/not-a-uuid").is_err());
        assert!(validate_host_bridge_path("DELETE", "/v1/imessage/send").is_err());
        assert!(validate_host_bridge_path("GET", "/v1/contacts/find").is_err());
        assert!(validate_host_bridge_path("GET", "/etc/passwd").is_err());
    }
}

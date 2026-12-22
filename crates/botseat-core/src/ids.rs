//! Identifier helpers, UUID v7 generation, SHA-256 hashing, and partition keys.

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::enums::SpaceType;
use crate::error::CoreError;

/// Text-typed user identifier supporting both local UUID v7 strings and
/// external enterprise Hub non-UUID member identifiers.
pub type UserId = String;

/// Text-typed session identifier supporting both local UUID v7 strings and
/// external enterprise Hub shadow session identifiers.
pub type SessionId = String;

/// Generate a time-ordered UUID v7 identifier for new domain records.
#[inline]
pub fn new_uuid_v7() -> Uuid {
    Uuid::now_v7()
}

/// Generate a UUID v7 formatted as a lowercase hyphenated string for TEXT PKs.
#[inline]
pub fn new_id_string() -> String {
    Uuid::now_v7().to_string()
}

/// Compute lowercase hex-encoded SHA-256 digest of arbitrary bytes.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Validate a client request idempotency identifier (8..=200 visible ASCII chars).
pub fn validate_client_request_id(id: &str) -> Result<(), CoreError> {
    let len = id.len();
    if !(8..=200).contains(&len) || !id.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CoreError::validation(
            "invalid_client_request_id",
            "clientRequestId must be 8..=200 printable non-whitespace ASCII characters",
        ));
    }
    Ok(())
}

/// Validate a screen control session identifier (`^[a-zA-Z0-9:_-]{1,128}$`).
pub fn validate_control_id(id: &str) -> Result<(), CoreError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
    {
        return Err(CoreError::validation(
            "invalid_control_id",
            "controlId must match ^[a-zA-Z0-9:_-]{1,128}$",
        ));
    }
    Ok(())
}

/// Deterministic space isolation partition key shared across Desktop, Web, and Mobile.
pub fn space_partition_key_sha256(
    space_type: SpaceType,
    server_origin: &str,
    enterprise_id: Option<&str>,
    user_id: &str,
) -> String {
    let normalized_origin = server_origin
        .trim()
        .trim_end_matches('/')
        .to_ascii_lowercase();
    let scope = enterprise_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("personal");
    let raw = format!(
        "{}|{}|{}|{}",
        space_type.as_str(),
        normalized_origin,
        scope,
        user_id.trim()
    );
    sha256_hex(raw.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_uuid_v7_and_validates_ids() {
        let id = new_uuid_v7();
        assert_eq!(id.get_version_num(), 7);
        assert!(validate_client_request_id("req-12345678").is_ok());
        assert!(validate_client_request_id("short").is_err());
        assert!(validate_control_id("viewer:abc_123-def").is_ok());
        assert!(validate_control_id("bad id!").is_err());
    }

    #[test]
    fn space_partition_key_is_deterministic_and_isolated() {
        let k1 = space_partition_key_sha256(
            SpaceType::Personal,
            "https://Local.Example/",
            None,
            "user-1",
        );
        let k2 = space_partition_key_sha256(
            SpaceType::Personal,
            "https://local.example",
            None,
            "user-1",
        );
        let k3 = space_partition_key_sha256(
            SpaceType::Enterprise,
            "https://local.example",
            Some("ent-9"),
            "user-1",
        );
        assert_eq!(k1, k2);
        assert_eq!(k1.len(), 64);
        assert_ne!(k1, k3);
    }
}

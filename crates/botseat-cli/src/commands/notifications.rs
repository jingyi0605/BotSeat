//! APNs push notification credential configuration (`botseat notifications configure|status`, `FP-014`).
//!
//! Security & validation invariants:
//! - Enforces file size <= 32 KiB
//! - Validates PKCS#8 ECDSA P-256 `.p8` PEM private key locally via `ring`
//! - Hot-reloads via `PUT/GET/DELETE /api/internal/server-settings/notifications` without restarting containers
//! - Outputs ONLY whitelisted metadata (`source`, `topic`, `configured`, `issue`, `missing`), NEVER echoes private key.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::Method;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::args::{NotificationsCommand, NotificationsSubcommand};
use crate::commands::CommandContext;
use crate::commands::provider::build_control_client;
use crate::errors::{CliError, CliResult};

pub const MAX_NOTIFICATION_FILE_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApnsConfigJson {
    pub key_id: String,
    pub team_id: String,
    pub topic: String,
    pub private_key: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationsStatusWhitelist {
    pub configured: bool,
    pub source: Option<String>,
    pub topic: Option<String>,
    pub issue: Option<String>,
    pub missing: Vec<String>,
}

pub async fn run(ctx: &CommandContext, cmd: &NotificationsCommand) -> CliResult<String> {
    let client = build_control_client(ctx)?;

    match &cmd.action {
        NotificationsSubcommand::Status => {
            let raw = client
                .request_json(
                    Method::GET,
                    "/api/internal/server-settings/notifications",
                    None,
                )
                .await?;
            let wl = whitelist_notifications_status(&raw);
            Ok(serde_json::to_string_pretty(&wl)?)
        }
        NotificationsSubcommand::Configure {
            config,
            key_file,
            key_id,
            team_id,
            topic,
            clear,
        } => {
            if *clear {
                let _ = client
                    .request_json(
                        Method::DELETE,
                        "/api/internal/server-settings/notifications",
                        None,
                    )
                    .await?;
                return Ok("Cleared APNs push notification configuration.".to_owned());
            }

            let (eff_key_id, eff_team_id, eff_topic, pem_key) = if let Some(cfg_path) = config {
                let bytes = read_bounded_file(cfg_path, MAX_NOTIFICATION_FILE_BYTES)?;
                let parsed: ApnsConfigJson = serde_json::from_slice(&bytes)?;
                (
                    parsed.key_id,
                    parsed.team_id,
                    parsed.topic,
                    parsed.private_key,
                )
            } else if let Some(kf) = key_file {
                let bytes = read_bounded_file(kf, MAX_NOTIFICATION_FILE_BYTES)?;
                let pem = String::from_utf8(bytes).map_err(|_| {
                    CliError::invalid_input("APNs .p8 key file must be valid UTF-8 PEM.")
                })?;
                let kid = key_id.clone().ok_or_else(|| {
                    CliError::invalid_input("--key-id is required when using --key-file")
                })?;
                let tid = team_id.clone().ok_or_else(|| {
                    CliError::invalid_input("--team-id is required when using --key-file")
                })?;
                let tp = topic.clone().ok_or_else(|| {
                    CliError::invalid_input("--topic is required when using --key-file")
                })?;
                (kid, tid, tp, pem)
            } else {
                return Err(CliError::invalid_input(
                    "Provide either `--config <json>`, `--key-file <p8> --key-id --team-id --topic`, or `--clear`.",
                ));
            };

            validate_apns_fields(&eff_key_id, &eff_team_id, &eff_topic, &pem_key)?;

            let body = serde_json::json!({
                "apns": {
                    "keyId": eff_key_id.trim(),
                    "teamId": eff_team_id.trim(),
                    "topic": eff_topic.trim(),
                    "privateKey": pem_key,
                }
            });
            let resp = client
                .request_json(
                    Method::PUT,
                    "/api/internal/server-settings/notifications",
                    Some(&body),
                )
                .await?;
            let wl = whitelist_notifications_status(&resp);
            Ok(serde_json::to_string_pretty(&wl)?)
        }
    }
}

fn read_bounded_file(path: &std::path::Path, max_bytes: usize) -> CliResult<Vec<u8>> {
    let meta = std::fs::metadata(path).map_err(|e| {
        CliError::invalid_input(format!("Cannot read file {}: {e}", path.display()))
    })?;
    if meta.len() as usize > max_bytes {
        return Err(CliError::invalid_input(format!(
            "File {} exceeds maximum allowed size of {} KiB.",
            path.display(),
            max_bytes / 1024
        )));
    }
    Ok(std::fs::read(path)?)
}

/// Validate APNs metadata and verify the PKCS#8 `.p8` PEM parses as a valid ECDSA P-256 private key.
pub fn validate_apns_fields(key_id: &str, team_id: &str, topic: &str, pem: &str) -> CliResult<()> {
    let kid = key_id.trim();
    if kid.len() != 10 || !kid.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(CliError::invalid_input(
            "APNs --key-id must be a 10-character alphanumeric Apple Key ID.",
        ));
    }
    let tid = team_id.trim();
    if tid.len() != 10 || !tid.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(CliError::invalid_input(
            "APNs --team-id must be a 10-character alphanumeric Apple Team ID.",
        ));
    }
    let tp = topic.trim();
    if tp.is_empty() || !tp.contains('.') {
        return Err(CliError::invalid_input(
            "APNs --topic must be a valid bundle identifier (e.g. com.botseat.app).",
        ));
    }

    let der = parse_pkcs8_pem(pem)?;
    let rng = SystemRandom::new();
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &der, &rng).map_err(|_| {
        CliError::invalid_input(
            "Invalid APNs .p8 private key: expected a valid PKCS#8 ECDSA P-256 private key.",
        )
    })?;
    Ok(())
}

fn parse_pkcs8_pem(pem: &str) -> CliResult<Vec<u8>> {
    let begin = "-----BEGIN PRIVATE KEY-----";
    let end = "-----END PRIVATE KEY-----";
    let start_idx = pem.find(begin).ok_or_else(|| {
        CliError::invalid_input("APNs .p8 key missing `-----BEGIN PRIVATE KEY-----` header.")
    })? + begin.len();
    let end_idx = pem.find(end).ok_or_else(|| {
        CliError::invalid_input("APNs .p8 key missing `-----END PRIVATE KEY-----` footer.")
    })?;
    if end_idx <= start_idx {
        return Err(CliError::invalid_input("Malformed APNs PEM private key."));
    }
    let b64: String = pem[start_idx..end_idx]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    BASE64
        .decode(b64)
        .map_err(|e| CliError::invalid_input(format!("Invalid base64 in APNs .p8 key: {e}")))
}

/// Strictly project notifications response onto safe non-secret metadata fields.
pub fn whitelist_notifications_status(raw: &Value) -> NotificationsStatusWhitelist {
    NotificationsStatusWhitelist {
        configured: raw
            .get("configured")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        source: raw
            .get("source")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        topic: raw
            .get("topic")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        issue: raw
            .get("issue")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        missing: raw
            .get("missing")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_real_p256_pkcs8_p8_key_and_rejects_garbage() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64.encode(pkcs8.as_ref())
        );
        assert!(validate_apns_fields("ABC1234567", "TEAM123456", "com.botseat.ios", &pem).is_ok());

        // Reject invalid PEM content
        assert!(
            validate_apns_fields(
                "ABC1234567",
                "TEAM123456",
                "com.botseat.ios",
                "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----"
            )
            .is_err()
        );
    }
}

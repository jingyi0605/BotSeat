//! Real Bitwarden / Vaultwarden HTTP API client (`P1-1`).
//!
//! Fetches approved Login item credentials from a configured Bitwarden / Vaultwarden endpoint
//! (or local Mock Vaultwarden in tests) and NEVER fabricates credentials or fake fill handles
//! when the vault endpoint or credentials are missing.

use std::time::Duration;

use botseat_core::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::redactor::redact_text;
use crate::url_guard::{validate_bitwarden_server_origin, validate_self_hosted_endpoint};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenVaultConfig {
    pub server_url: String,
    pub email: String,
    pub client_id: String,
    pub client_secret: String,
    pub master_password: String,
    /// Allow loopback/LAN HTTP only for local mock testing (production strictly enforces HTTPS origin).
    #[serde(default)]
    pub allow_local_test_http: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitwardenFetchedCredential {
    pub item_id: String,
    pub field: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct BitwardenVaultClient {
    config: BitwardenVaultConfig,
    client: reqwest::Client,
}

impl BitwardenVaultClient {
    pub fn new(config: BitwardenVaultConfig) -> Result<Self, CoreError> {
        if config.allow_local_test_http {
            validate_self_hosted_endpoint(&config.server_url, true)?;
        } else {
            validate_bitwarden_server_origin(&config.server_url)?;
        }
        if config.email.trim().is_empty()
            || config.client_id.trim().is_empty()
            || config.client_secret.trim().is_empty()
            || config.master_password.trim().is_empty()
        {
            return Err(CoreError::validation(
                "bitwarden_vault_unconfigured",
                "Bitwarden instance is missing required credentials (email, clientId, clientSecret, masterPassword)",
            ));
        }

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("bitwarden_client_init", e.to_string()))?;
        Ok(Self { config, client })
    }

    fn secrets(&self) -> Vec<&str> {
        vec![
            self.config.client_secret.as_str(),
            self.config.master_password.as_str(),
        ]
    }

    /// Perform real API-key login + vault item fetch for a single approved Login item field.
    /// Enforces Login item type (`type == 1` or `"login"`) and redacts all secrets on errors.
    pub async fn fetch_approved_login_field(
        &self,
        item_id: &str,
        field: &str,
    ) -> Result<BitwardenFetchedCredential, CoreError> {
        if !matches!(field, "username" | "password" | "totp") {
            return Err(CoreError::forbidden(
                "bitwarden_action_forbidden",
                "Only read-only Login fields (username, password, totp) are permitted",
            ));
        }
        let secrets = self.secrets();
        let base = self.config.server_url.trim_end_matches('/');

        // Step 1: API key OAuth token exchange (`/identity/connect/token`)
        let token_url = format!("{base}/identity/connect/token");
        let token_resp = self
            .client
            .post(&token_url)
            .form(&[
                ("grant_type", "client_credentials"),
                ("scope", "api"),
                ("client_id", self.config.client_id.as_str()),
                ("client_secret", self.config.client_secret.as_str()),
            ])
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "bitwarden_upstream_error",
                    redact_text(&e.to_string(), &secrets),
                )
            })?;
        if !token_resp.status().is_success() {
            return Err(CoreError::unavailable(
                "bitwarden_auth_failed",
                format!(
                    "Bitwarden identity endpoint returned {}",
                    token_resp.status()
                ),
            ));
        }
        let token_body: Value = token_resp.json().await.map_err(|e| {
            CoreError::unavailable("bitwarden_auth_failed", format!("Invalid token JSON: {e}"))
        })?;
        let access_token = token_body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::unavailable("bitwarden_auth_failed", "Missing access_token from vault")
            })?;

        // Step 2: Fetch the exact Login cipher (`/api/ciphers/{item_id}`)
        const PATH_SEG_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
            .remove(b'-')
            .remove(b'_')
            .remove(b'.')
            .remove(b'~');
        let cipher_url = format!(
            "{base}/api/ciphers/{}",
            percent_encoding::utf8_percent_encode(item_id, PATH_SEG_SET)
        );
        let cipher_resp = self
            .client
            .get(&cipher_url)
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|e| {
                let mut all_sec = secrets.clone();
                all_sec.push(access_token);
                CoreError::unavailable(
                    "bitwarden_upstream_error",
                    redact_text(&e.to_string(), &all_sec),
                )
            })?;
        if !cipher_resp.status().is_success() {
            return Err(CoreError::not_found(
                "bitwarden_item_not_found",
                format!(
                    "Bitwarden item '{item_id}' returned {}",
                    cipher_resp.status()
                ),
            ));
        }
        let cipher: Value = cipher_resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "bitwarden_upstream_error",
                format!("Invalid cipher JSON: {e}"),
            )
        })?;

        // Verify item type is strictly Login (Bitwarden type == 1 or "login")
        let is_login = cipher.get("type").and_then(Value::as_u64) == Some(1)
            || cipher.get("itemType").and_then(Value::as_str) == Some("login");
        if !is_login {
            return Err(CoreError::forbidden(
                "bitwarden_not_login_item",
                "Target Bitwarden vault item is not a Login item",
            ));
        }

        let login = cipher.get("login").unwrap_or(&cipher);
        let value = login
            .get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::not_found(
                    "bitwarden_field_missing",
                    format!("Approved field '{field}' is not present on vault item '{item_id}'"),
                )
            })?
            .to_owned();

        Ok(BitwardenFetchedCredential {
            item_id: item_id.to_owned(),
            field: field.to_owned(),
            value,
        })
    }
}

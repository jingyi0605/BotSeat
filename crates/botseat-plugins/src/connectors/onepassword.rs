//! Native Rust 1Password connector client (`Spec 010.4`).
//!
//! Supports two production modes under a single unified read-only interface:
//! 1. **Service Account (`OP_SERVICE_ACCOUNT_TOKEN`)**: executes the official `op` CLI with an
//!    isolated process environment, private `0700` `OP_CONFIG_DIR`, strict read-only subcommand
//!    allowlist (`whoami`, `vault list`, `item list --categories Login`, `item get`), bounded
//!    output (8 MiB), transient transport retry (once after 2s), and complete secret redaction.
//! 2. **1Password Connect Server (`OP_CONNECT_HOST` + `OP_CONNECT_TOKEN`)**: pure-Rust HTTP REST
//!    client calling `/v1/vaults`, `/v1/vaults/{vaultId}/items`, and `/v1/vaults/{vaultId}/items/{itemId}`.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use botseat_core::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::connectors::bitwarden::{
    extract_normalized_hostname, generate_totp_code, zeroize_string,
};
use crate::redactor::redact_text;
use crate::url_guard::validate_self_hosted_endpoint;

const MAX_CLI_STDOUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_SEARCH_RESULTS: usize = 100;
const CLI_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnePasswordConfig {
    /// Official 1Password Service Account token (`ops_...`).
    #[serde(default)]
    pub service_account_token: Option<String>,
    /// Optional explicit path to the `op` CLI binary (defaults to local managed path / `PATH`).
    #[serde(default)]
    pub cli_path: Option<String>,
    /// Optional self-hosted 1Password Connect Server base URL (`https://connect.example.com`).
    #[serde(default)]
    pub connect_host: Option<String>,
    /// Optional 1Password Connect Server access token.
    #[serde(default)]
    pub connect_token: Option<String>,
    /// Allow loopback/LAN HTTP for Connect Server (required for self-hosted LAN & local tests).
    #[serde(default)]
    pub allow_local_test_http: bool,
}

impl Drop for OnePasswordConfig {
    fn drop(&mut self) {
        if let Some(ref mut tok) = self.service_account_token {
            zeroize_string(tok);
        }
        if let Some(ref mut tok) = self.connect_token {
            zeroize_string(tok);
        }
    }
}

impl std::fmt::Debug for OnePasswordConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnePasswordConfig")
            .field(
                "service_account_token",
                &self.service_account_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("cli_path", &self.cli_path)
            .field("connect_host", &self.connect_host)
            .field(
                "connect_token",
                &self.connect_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("allow_local_test_http", &self.allow_local_test_http)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnePasswordLoginItemMeta {
    pub item_id: String,
    pub vault_id: String,
    pub vault_name: String,
    pub title: String,
    pub uris: Vec<String>,
    pub hostnames: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnePasswordVerifyResult {
    pub mode: String,
    pub account_label: String,
    pub vault_count: usize,
    pub login_count: usize,
}

#[derive(Clone, PartialEq, Eq)]
pub struct OnePasswordFetchedCredential {
    pub vault_id: String,
    pub item_id: String,
    pub field: String,
    pub value: String,
}

impl Drop for OnePasswordFetchedCredential {
    fn drop(&mut self) {
        zeroize_string(&mut self.value);
    }
}

impl std::fmt::Debug for OnePasswordFetchedCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnePasswordFetchedCredential")
            .field("vault_id", &self.vault_id)
            .field("item_id", &self.item_id)
            .field("field", &self.field)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone)]
enum OnePasswordBackend {
    ServiceAccountCli {
        token: String,
        cli_path: PathBuf,
    },
    ConnectRest {
        host: String,
        token: String,
        http: reqwest::Client,
    },
}

impl Drop for OnePasswordBackend {
    fn drop(&mut self) {
        match self {
            OnePasswordBackend::ServiceAccountCli { token, .. }
            | OnePasswordBackend::ConnectRest { token, .. } => zeroize_string(token),
        }
    }
}

impl std::fmt::Debug for OnePasswordBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OnePasswordBackend::ServiceAccountCli { cli_path, .. } => f
                .debug_struct("ServiceAccountCli")
                .field("token", &"[REDACTED]")
                .field("cli_path", cli_path)
                .finish(),
            OnePasswordBackend::ConnectRest { host, .. } => f
                .debug_struct("ConnectRest")
                .field("host", host)
                .field("token", &"[REDACTED]")
                .finish(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OnePasswordClient {
    backend: OnePasswordBackend,
}

impl OnePasswordClient {
    pub fn new(config: OnePasswordConfig) -> Result<Self, CoreError> {
        let sa_token = config
            .service_account_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let connect_host = config
            .connect_host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_owned());
        let connect_token = config
            .connect_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        if let (Some(host), Some(token)) = (connect_host, connect_token) {
            validate_self_hosted_endpoint(&host, config.allow_local_test_http)?;
            let http = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| CoreError::unavailable("onepassword_client_init", e.to_string()))?;
            return Ok(Self {
                backend: OnePasswordBackend::ConnectRest { host, token, http },
            });
        }

        if let Some(token) = sa_token {
            let cli_path = resolve_op_cli_binary(config.cli_path.as_deref())?;
            return Ok(Self {
                backend: OnePasswordBackend::ServiceAccountCli { token, cli_path },
            });
        }

        Err(CoreError::validation(
            "onepassword_vault_unconfigured",
            "1Password connection requires OP_SERVICE_ACCOUNT_TOKEN (or OP_CONNECT_HOST + OP_CONNECT_TOKEN)",
        ))
    }

    /// Verify credentials and vault readability (`op whoami` + `op vault list`, or Connect `GET /v1/vaults`).
    pub async fn verify_connection(&self) -> Result<OnePasswordVerifyResult, CoreError> {
        match &self.backend {
            OnePasswordBackend::ServiceAccountCli { .. } => {
                let whoami = self.run_op_json(&["whoami", "--format", "json"]).await?;
                let vaults = self
                    .run_op_json(&["vault", "list", "--format", "json"])
                    .await?;
                let vault_count = vaults.as_array().map_or(0, Vec::len);
                let items = self
                    .run_op_json(&["item", "list", "--categories", "Login", "--format", "json"])
                    .await?;
                let login_count = items.as_array().map_or(0, Vec::len);
                let label = whoami
                    .get("email")
                    .or_else(|| whoami.get("url"))
                    .or_else(|| whoami.get("user_uuid"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("1Password Service Account")
                    .to_owned();
                Ok(OnePasswordVerifyResult {
                    mode: "service_account_cli".to_owned(),
                    account_label: label,
                    vault_count,
                    login_count,
                })
            }
            OnePasswordBackend::ConnectRest { host, token, http } => {
                let vaults = connect_get_json(http, host, token, "/v1/vaults").await?;
                let vault_arr = vaults.as_array().cloned().unwrap_or_default();
                let mut login_count = 0usize;
                for v in &vault_arr {
                    if let Some(vid) = v.get("id").and_then(Value::as_str)
                        && let Ok(items) = connect_get_json(
                            http,
                            host,
                            token,
                            &format!("/v1/vaults/{}/items", encode_path_seg(vid)),
                        )
                        .await
                        && let Some(arr) = items.as_array()
                    {
                        login_count += arr.iter().filter(|i| is_login_category(i)).count();
                    }
                }
                Ok(OnePasswordVerifyResult {
                    mode: "connect_rest".to_owned(),
                    account_label: host.clone(),
                    vault_count: vault_arr.len(),
                    login_count,
                })
            }
        }
    }

    /// Search Login items across all shared 1Password vaults. Returns ONLY non-secret metadata.
    pub async fn search_login_items(
        &self,
        hostname_filter: Option<&str>,
        title_or_query: Option<&str>,
    ) -> Result<Vec<OnePasswordLoginItemMeta>, CoreError> {
        let target_host = hostname_filter.and_then(extract_normalized_hostname);
        let query_lower = title_or_query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        let raw_items: Vec<(String, String, Value)> = match &self.backend {
            OnePasswordBackend::ServiceAccountCli { .. } => {
                let items = self
                    .run_op_json(&["item", "list", "--categories", "Login", "--format", "json"])
                    .await?;
                items
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|item| {
                        let vid = item
                            .get("vault")
                            .and_then(|v| v.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let vname = item
                            .get("vault")
                            .and_then(|v| v.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        (vid, vname, item)
                    })
                    .collect()
            }
            OnePasswordBackend::ConnectRest { host, token, http } => {
                let vaults = connect_get_json(http, host, token, "/v1/vaults").await?;
                let mut collected = Vec::new();
                for v in vaults.as_array().cloned().unwrap_or_default() {
                    let Some(vid) = v.get("id").and_then(Value::as_str).map(str::to_owned) else {
                        continue;
                    };
                    let vname = v
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let items = connect_get_json(
                        http,
                        host,
                        token,
                        &format!("/v1/vaults/{}/items", encode_path_seg(&vid)),
                    )
                    .await?;
                    for item in items.as_array().cloned().unwrap_or_default() {
                        if is_login_category(&item) {
                            collected.push((vid.clone(), vname.clone(), item));
                        }
                    }
                }
                collected
            }
        };

        let mut results = Vec::new();
        for (vault_id, vault_name, item) in raw_items {
            if !is_login_category(&item) {
                continue;
            }
            let Some(item_id) = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mut uris = Vec::new();
            let mut hostnames = Vec::new();
            if let Some(urls) = item.get("urls").and_then(Value::as_array) {
                for u in urls {
                    if let Some(href) = u
                        .get("href")
                        .or_else(|| u.get("url"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if let Some(h) = extract_normalized_hostname(href)
                            && !hostnames.contains(&h)
                        {
                            hostnames.push(h);
                        }
                        uris.push(href.to_owned());
                    }
                }
            }

            let matches_host = match target_host.as_deref() {
                Some(th) => hostnames.iter().any(|h| h == th),
                None => true,
            };
            let matches_query = match query_lower.as_deref() {
                Some(q) => {
                    title.to_ascii_lowercase().contains(q)
                        || hostnames.iter().any(|h| h.contains(q))
                        || uris.iter().any(|u| u.to_ascii_lowercase().contains(q))
                }
                None => true,
            };
            if matches_host && matches_query {
                results.push(OnePasswordLoginItemMeta {
                    item_id: item_id.to_owned(),
                    vault_id,
                    vault_name,
                    title,
                    uris,
                    hostnames,
                });
                if results.len() >= MAX_SEARCH_RESULTS {
                    break;
                }
            }
        }
        Ok(results)
    }

    /// Fetch non-secret metadata (`title`, `vault_id`, `vault_name`, `uris`, `hostnames`) for a
    /// single 1Password Login item. NEVER reads or returns any credential field values.
    pub async fn fetch_login_item_metadata(
        &self,
        vault_id: &str,
        item_id: &str,
    ) -> Result<OnePasswordLoginItemMeta, CoreError> {
        let item_id = item_id.trim();
        let vault_id = vault_id.trim();
        if item_id.is_empty()
            || item_id.starts_with('-')
            || item_id.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return Err(CoreError::validation(
                "onepassword_invalid_item",
                "1Password itemId must be a non-empty identifier and cannot start with '-'",
            ));
        }
        if !vault_id.is_empty()
            && (vault_id.starts_with('-') || vault_id.bytes().any(|b| b < 0x20 || b == 0x7f))
        {
            return Err(CoreError::validation(
                "onepassword_invalid_vault",
                "1Password vaultId cannot start with '-' or contain control characters",
            ));
        }

        let item = match &self.backend {
            OnePasswordBackend::ServiceAccountCli { .. } => {
                let mut args = vec!["item", "get", item_id, "--format", "json"];
                if !vault_id.is_empty() {
                    args.push("--vault");
                    args.push(vault_id);
                }
                self.run_op_json(&args).await?
            }
            OnePasswordBackend::ConnectRest { host, token, http } => {
                if vault_id.is_empty() {
                    return Err(CoreError::validation(
                        "onepassword_vault_required",
                        "1Password Connect requires vaultId",
                    ));
                }
                const PATH_SEG_SET: &percent_encoding::AsciiSet =
                    &percent_encoding::NON_ALPHANUMERIC
                        .remove(b'-')
                        .remove(b'_')
                        .remove(b'.')
                        .remove(b'~');
                let url = format!(
                    "{}/v1/vaults/{}/items/{}",
                    host.trim_end_matches('/'),
                    percent_encoding::utf8_percent_encode(vault_id, PATH_SEG_SET),
                    percent_encoding::utf8_percent_encode(item_id, PATH_SEG_SET)
                );
                let resp = http
                    .get(&url)
                    .bearer_auth(token)
                    .send()
                    .await
                    .map_err(|e| {
                        CoreError::unavailable(
                            "onepassword_upstream_error",
                            redact_text(&e.to_string(), &[token.as_str()]),
                        )
                    })?;
                if !resp.status().is_success() {
                    return Err(CoreError::not_found(
                        "onepassword_item_not_found",
                        format!("1Password item '{item_id}' returned {}", resp.status()),
                    ));
                }
                resp.json::<Value>().await.map_err(|e| {
                    CoreError::unavailable(
                        "onepassword_upstream_error",
                        format!("Invalid 1Password item JSON: {e}"),
                    )
                })?
            }
        };

        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let resolved_vault_id = item
            .get("vault")
            .and_then(|v| v.get("id"))
            .and_then(Value::as_str)
            .unwrap_or(vault_id)
            .to_owned();
        let vault_name = item
            .get("vault")
            .and_then(|v| v.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut uris = Vec::new();
        let mut hostnames = Vec::new();
        if let Some(urls) = item.get("urls").and_then(Value::as_array) {
            for u in urls {
                if let Some(href) = u
                    .get("href")
                    .or_else(|| u.get("url"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(h) = extract_normalized_hostname(href)
                        && !hostnames.contains(&h)
                    {
                        hostnames.push(h);
                    }
                    uris.push(href.to_owned());
                }
            }
        }

        Ok(OnePasswordLoginItemMeta {
            item_id: item_id.to_owned(),
            vault_id: resolved_vault_id,
            vault_name,
            title,
            uris,
            hostnames,
        })
    }

    /// Fetch a single approved Login field (`username`, `password`, or `totp`) from 1Password.
    pub async fn fetch_approved_login_field(
        &self,
        vault_id: &str,
        item_id: &str,
        field: &str,
    ) -> Result<OnePasswordFetchedCredential, CoreError> {
        if !matches!(field, "username" | "password" | "totp") {
            return Err(CoreError::forbidden(
                "onepassword_action_forbidden",
                "Only read-only Login fields (username, password, totp) are permitted",
            ));
        }
        let item_id = item_id.trim();
        let vault_id = vault_id.trim();
        if item_id.is_empty()
            || item_id.starts_with('-')
            || item_id.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return Err(CoreError::validation(
                "onepassword_invalid_item",
                "1Password itemId must be a non-empty identifier and cannot start with '-'",
            ));
        }
        if !vault_id.is_empty()
            && (vault_id.starts_with('-') || vault_id.bytes().any(|b| b < 0x20 || b == 0x7f))
        {
            return Err(CoreError::validation(
                "onepassword_invalid_vault",
                "1Password vaultId cannot start with '-' or contain control characters",
            ));
        }

        match &self.backend {
            OnePasswordBackend::ServiceAccountCli { .. } => {
                if field == "totp" {
                    let mut args = vec!["item", "get", item_id];
                    if !vault_id.trim().is_empty() {
                        args.push("--vault");
                        args.push(vault_id);
                    }
                    args.push("--otp");
                    if let Ok(code) = self.run_op_text(&args).await {
                        let cleaned = code.trim().to_owned();
                        if !cleaned.is_empty() {
                            return Ok(OnePasswordFetchedCredential {
                                vault_id: vault_id.to_owned(),
                                item_id: item_id.to_owned(),
                                field: field.to_owned(),
                                value: cleaned,
                            });
                        }
                    }
                }
                let mut args = vec!["item", "get", item_id, "--format", "json"];
                if !vault_id.trim().is_empty() {
                    args.push("--vault");
                    args.push(vault_id);
                }
                let item = self.run_op_json(&args).await?;
                extract_login_field_from_item(&item, vault_id, item_id, field)
            }
            OnePasswordBackend::ConnectRest { host, token, http } => {
                if vault_id.trim().is_empty() {
                    return Err(CoreError::validation(
                        "onepassword_vault_required",
                        "1Password Connect requires vaultId to fetch an item",
                    ));
                }
                let path = format!(
                    "/v1/vaults/{}/items/{}",
                    encode_path_seg(vault_id),
                    encode_path_seg(item_id)
                );
                let item = connect_get_json(http, host, token, &path).await?;
                extract_login_field_from_item(&item, vault_id, item_id, field)
            }
        }
    }

    async fn run_op_json(&self, args: &[&str]) -> Result<Value, CoreError> {
        let text = self.run_op_text(args).await?;
        serde_json::from_str(&text).map_err(|e| {
            CoreError::unavailable(
                "onepassword_invalid_response",
                format!("1Password CLI returned invalid JSON: {e}"),
            )
        })
    }

    async fn run_op_text(&self, args: &[&str]) -> Result<String, CoreError> {
        let OnePasswordBackend::ServiceAccountCli { token, cli_path } = &self.backend else {
            return Err(CoreError::unavailable(
                "onepassword_backend_mismatch",
                "CLI execution requested on non-CLI backend",
            ));
        };

        // Retry once after 2s ONLY on transient transport errors.
        for attempt in 0..2 {
            match run_op_once(cli_path, token, args).await {
                Ok(stdout) => return Ok(stdout),
                Err((err, transient)) if transient && attempt == 0 => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err((err, _)) => return Err(err),
            }
        }
        unreachable!()
    }
}

fn is_login_category(item: &Value) -> bool {
    item.get("category")
        .and_then(Value::as_str)
        .is_some_and(|c| c.eq_ignore_ascii_case("LOGIN"))
}

fn extract_login_field_from_item(
    item: &Value,
    vault_id: &str,
    item_id: &str,
    field: &str,
) -> Result<OnePasswordFetchedCredential, CoreError> {
    if !is_login_category(item) {
        return Err(CoreError::forbidden(
            "onepassword_not_login_item",
            "Target 1Password item is not a Login item",
        ));
    }
    let fields = item
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            CoreError::not_found(
                "onepassword_field_missing",
                format!("1Password item '{item_id}' has no fields"),
            )
        })?;

    let resolved_vault = item
        .get("vault")
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(vault_id)
        .to_owned();

    let value = match field {
        "username" => fields
            .iter()
            .find(|f| {
                f.get("purpose")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p.eq_ignore_ascii_case("USERNAME"))
                    || f.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.eq_ignore_ascii_case("username"))
            })
            .and_then(|f| f.get("value").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        "password" => fields
            .iter()
            .find(|f| {
                f.get("purpose")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p.eq_ignore_ascii_case("PASSWORD"))
                    || f.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.eq_ignore_ascii_case("password"))
            })
            .and_then(|f| f.get("value").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        "totp" => {
            let otp_field = fields.iter().find(|f| {
                f.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.eq_ignore_ascii_case("OTP"))
                    || f.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.eq_ignore_ascii_case("totp"))
            });
            if let Some(f) = otp_field {
                if let Some(code) = f
                    .get("totp")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(code.to_owned())
                } else if let Some(seed) = f
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(generate_totp_code(seed)?)
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    };

    let value = value.ok_or_else(|| {
        CoreError::not_found(
            "onepassword_field_missing",
            format!("Approved field '{field}' is not present on 1Password item '{item_id}'"),
        )
    })?;

    Ok(OnePasswordFetchedCredential {
        vault_id: resolved_vault,
        item_id: item_id.to_owned(),
        field: field.to_owned(),
        value,
    })
}

fn encode_path_seg(seg: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(seg, SET).to_string()
}

async fn connect_get_json(
    http: &reqwest::Client,
    host: &str,
    token: &str,
    path: &str,
) -> Result<Value, CoreError> {
    let url = format!("{}{path}", host.trim_end_matches('/'));
    let resp = http
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| {
            CoreError::unavailable(
                "onepassword_upstream_error",
                redact_text(&e.to_string(), &[token]),
            )
        })?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(CoreError::forbidden(
            "onepassword_auth_failed",
            format!(
                "1Password Connect rejected credentials (HTTP {})",
                status.as_u16()
            ),
        ));
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(CoreError::unavailable(
            "onepassword_rate_limited",
            "1Password Connect rate limit exceeded",
        ));
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(CoreError::not_found(
            "onepassword_item_not_found",
            "Target 1Password vault or item was not found",
        ));
    }
    if !status.is_success() {
        return Err(CoreError::unavailable(
            "onepassword_upstream_error",
            format!("1Password Connect returned HTTP {}", status.as_u16()),
        ));
    }
    let mut resp = resp;
    if let Some(len) = resp.content_length()
        && len > MAX_CLI_STDOUT_BYTES as u64
    {
        return Err(CoreError::unavailable(
            "onepassword_output_too_large",
            "1Password Connect response exceeded 8 MiB safety limit",
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        CoreError::unavailable(
            "onepassword_upstream_error",
            redact_text(&e.to_string(), &[token]),
        )
    })? {
        if buf.len() + chunk.len() > MAX_CLI_STDOUT_BYTES {
            return Err(CoreError::unavailable(
                "onepassword_output_too_large",
                "1Password Connect response exceeded 8 MiB safety limit",
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice::<Value>(&buf).map_err(|e| {
        CoreError::unavailable(
            "onepassword_invalid_response",
            format!("Invalid 1Password Connect JSON: {e}"),
        )
    })
}

fn resolve_op_cli_binary(explicit: Option<&str>) -> Result<PathBuf, CoreError> {
    if let Some(p) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Ok(pb);
        }
        return Err(CoreError::unavailable(
            "onepassword_cli_unavailable",
            format!(
                "Configured 1Password CLI path '{}' does not exist",
                pb.display()
            ),
        ));
    }
    if let Ok(env_p) = std::env::var("BOTSEAT_OP_CLI_PATH") {
        let pb = PathBuf::from(env_p.trim());
        if pb.is_file() {
            return Ok(pb);
        }
    }
    // Check BotSeat-managed local CLI installation directories
    if let Ok(cli_dir) = std::env::var("BOTSEAT_OP_CLI_DIR") {
        let managed = PathBuf::from(cli_dir.trim()).join("op");
        if managed.is_file() {
            return Ok(managed);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let managed = PathBuf::from(&home).join(".local/share/botseat/bin/op");
        if managed.is_file() {
            return Ok(managed);
        }
        let versioned = PathBuf::from(home).join(".local/share/botseat/1password-cli/2.40.0/op");
        if versioned.is_file() {
            return Ok(versioned);
        }
    }
    let workspace_managed =
        PathBuf::from("/workspace/.local/share/botseat/1password-cli/2.40.0/op");
    if workspace_managed.is_file() {
        return Ok(workspace_managed);
    }
    // Fall back to `op` on PATH
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("op");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(CoreError::unavailable(
        "onepassword_cli_unavailable",
        "1Password CLI (`op`) is not installed. Install `op` on PATH (or set BOTSEAT_OP_CLI_PATH), or configure 1Password Connect (OP_CONNECT_HOST + OP_CONNECT_TOKEN).",
    ))
}

async fn run_op_once(
    cli_path: &PathBuf,
    token: &str,
    args: &[&str],
) -> Result<String, (CoreError, bool)> {
    let config_dir = tempfile::Builder::new()
        .prefix("botseat-op-")
        .tempdir()
        .map_err(|e| {
            (
                CoreError::unavailable(
                    "onepassword_cli_error",
                    format!("Failed creating private OP_CONFIG_DIR: {e}"),
                ),
                false,
            )
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(config_dir.path(), std::fs::Permissions::from_mode(0o700));
    }

    let mut cmd = Command::new(cli_path);
    cmd.args(args)
        .env_clear()
        .env("OP_SERVICE_ACCOUNT_TOKEN", token)
        .env("OP_CONFIG_DIR", config_dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Ok(path) = std::env::var("PATH") {
        cmd.env("PATH", path);
    }
    if let Ok(home) = std::env::var("HOME") {
        cmd.env("HOME", home);
    }
    if let Ok(tmp) = std::env::var("TMPDIR") {
        cmd.env("TMPDIR", tmp);
    }

    let output = tokio::time::timeout(CLI_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            (
                CoreError::unavailable(
                    "onepassword_cli_timeout",
                    "1Password CLI invocation timed out",
                ),
                true,
            )
        })?
        .map_err(|e| {
            (
                CoreError::unavailable(
                    "onepassword_cli_unavailable",
                    format!("Failed executing 1Password CLI: {e}"),
                ),
                false,
            )
        })?;

    if output.stdout.len() > MAX_CLI_STDOUT_BYTES {
        return Err((
            CoreError::unavailable(
                "onepassword_output_too_large",
                "1Password CLI output exceeded 8 MiB safety limit",
            ),
            false,
        ));
    }

    if !output.status.success() {
        let stderr_raw = String::from_utf8_lossy(&output.stderr);
        let safe_err = redact_text(stderr_raw.trim(), &[token]);
        let lower = safe_err.to_ascii_lowercase();
        let transient = lower.contains("connection reset")
            || lower.contains("broken pipe")
            || lower.contains("timeout")
            || lower.contains("timed out");
        if lower.contains("rate limit") || lower.contains("429") {
            return Err((
                CoreError::unavailable(
                    "onepassword_rate_limited",
                    format!("1Password rate limit exceeded: {safe_err}"),
                ),
                false,
            ));
        }
        if lower.contains("unauthorized")
            || lower.contains("invalid")
            || lower.contains("authentication")
            || lower.contains("401")
        {
            return Err((
                CoreError::forbidden(
                    "onepassword_auth_failed",
                    format!("1Password authentication failed: {safe_err}"),
                ),
                false,
            ));
        }
        return Err((
            CoreError::unavailable(
                "onepassword_cli_error",
                if safe_err.is_empty() {
                    format!("1Password CLI exited with status {}", output.status)
                } else {
                    safe_err
                },
            ),
            transient,
        ));
    }

    String::from_utf8(output.stdout).map_err(|_| {
        (
            CoreError::unavailable(
                "onepassword_invalid_response",
                "1Password CLI stdout was not valid UTF-8",
            ),
            false,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;

    #[tokio::test]
    async fn connect_rest_verify_search_and_fetch_with_totp() {
        let app = Router::new()
            .route(
                "/v1/vaults",
                get(|| async {
                    Json(json!([
                        { "id": "vault-eng", "name": "Engineering" }
                    ]))
                }),
            )
            .route(
                "/v1/vaults/vault-eng/items",
                get(|| async {
                    Json(json!([
                        {
                            "id": "item-gh",
                            "title": "GitHub Bot",
                            "category": "LOGIN",
                            "vault": { "id": "vault-eng", "name": "Engineering" },
                            "urls": [{ "href": "https://github.com/login", "primary": true }]
                        },
                        {
                            "id": "item-note",
                            "title": "Secret Note",
                            "category": "SECURE_NOTE",
                            "vault": { "id": "vault-eng", "name": "Engineering" }
                        }
                    ]))
                }),
            )
            .route(
                "/v1/vaults/vault-eng/items/item-gh",
                get(|| async {
                    Json(json!({
                        "id": "item-gh",
                        "title": "GitHub Bot",
                        "category": "LOGIN",
                        "vault": { "id": "vault-eng", "name": "Engineering" },
                        "fields": [
                            { "id": "username", "purpose": "USERNAME", "value": "bot@corp.test" },
                            { "id": "password", "purpose": "PASSWORD", "value": "OP-S3cr3t-Pass!" },
                            { "id": "otp", "type": "OTP", "value": "otpauth://totp/GitHub:bot?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ" }
                        ]
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = OnePasswordClient::new(OnePasswordConfig {
            service_account_token: None,
            cli_path: None,
            connect_host: Some(format!("http://{addr}")),
            connect_token: Some("connect-test-token-123".to_owned()),
            allow_local_test_http: true,
        })
        .unwrap();

        let ver = client.verify_connection().await.unwrap();
        assert_eq!(ver.mode, "connect_rest");
        assert_eq!(ver.vault_count, 1);
        assert_eq!(ver.login_count, 1);

        let found = client
            .search_login_items(Some("https://github.com/settings"), None)
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].item_id, "item-gh");
        assert_eq!(found[0].vault_id, "vault-eng");

        let pw = client
            .fetch_approved_login_field("vault-eng", "item-gh", "password")
            .await
            .unwrap();
        assert_eq!(pw.value, "OP-S3cr3t-Pass!");

        let totp = client
            .fetch_approved_login_field("vault-eng", "item-gh", "totp")
            .await
            .unwrap();
        assert_eq!(totp.value.len(), 6);
        assert!(totp.value.chars().all(|c| c.is_ascii_digit()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn service_account_cli_executes_isolated_readonly_commands_and_redacts_token() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let fake_op = dir.path().join("op");
        let script = r#"#!/usr/bin/env bash
set -euo pipefail
if [[ "${OP_SERVICE_ACCOUNT_TOKEN:-}" != "ops_test_token_secret_999" ]]; then
  echo "unauthorized token: ${OP_SERVICE_ACCOUNT_TOKEN:-missing}" >&2
  exit 1
fi
case "$1 ${2:-}" in
  "whoami --format")
    echo '{"email":"sa@corp.test","user_uuid":"u-1"}'
    ;;
  "vault list")
    echo '[{"id":"v-1","name":"BotVault"}]'
    ;;
  "item list")
    echo '[{"id":"i-1","title":"Staging Portal","category":"LOGIN","vault":{"id":"v-1","name":"BotVault"},"urls":[{"href":"https://staging.example.test/login"}]}]'
    ;;
  "item get")
    if [[ "$*" == *"--otp"* ]]; then
      echo "654321"
    else
      echo '{"id":"i-1","title":"Staging Portal","category":"LOGIN","vault":{"id":"v-1"},"fields":[{"id":"username","purpose":"USERNAME","value":"staging-bot"},{"id":"password","purpose":"PASSWORD","value":"CliPass#42"}]}'
    fi
    ;;
  *)
    echo "unexpected args: $*" >&2
    exit 2
    ;;
esac
"#;
        std::fs::write(&fake_op, script).unwrap();
        std::fs::set_permissions(&fake_op, std::fs::Permissions::from_mode(0o755)).unwrap();

        let client = OnePasswordClient::new(OnePasswordConfig {
            service_account_token: Some("ops_test_token_secret_999".to_owned()),
            cli_path: Some(fake_op.to_string_lossy().into_owned()),
            connect_host: None,
            connect_token: None,
            allow_local_test_http: false,
        })
        .unwrap();

        let ver = client.verify_connection().await.unwrap();
        assert_eq!(ver.mode, "service_account_cli");
        assert_eq!(ver.vault_count, 1);
        assert_eq!(ver.login_count, 1);

        let items = client
            .search_login_items(Some("staging.example.test"), None)
            .await
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item_id, "i-1");

        let pw = client
            .fetch_approved_login_field("v-1", "i-1", "password")
            .await
            .unwrap();
        assert_eq!(pw.value, "CliPass#42");

        let otp = client
            .fetch_approved_login_field("v-1", "i-1", "totp")
            .await
            .unwrap();
        assert_eq!(otp.value, "654321");

        // Wrong token must fail and NEVER leak token into error message
        let bad_client = OnePasswordClient::new(OnePasswordConfig {
            service_account_token: Some("ops_wrong_secret_leak_check".to_owned()),
            cli_path: Some(fake_op.to_string_lossy().into_owned()),
            connect_host: None,
            connect_token: None,
            allow_local_test_http: false,
        })
        .unwrap();
        let err = bad_client.verify_connection().await.unwrap_err();
        assert_eq!(err.code(), "onepassword_auth_failed");
        assert!(!err.message().contains("ops_wrong_secret_leak_check"));

        // Leading '-' in item_id or vault_id must be rejected to prevent CLI flag injection
        let flag_item = client
            .fetch_approved_login_field("v-1", "--reveal", "password")
            .await
            .unwrap_err();
        assert_eq!(flag_item.code(), "onepassword_invalid_item");

        let flag_vault = client
            .fetch_approved_login_field("--account=evil", "i-1", "password")
            .await
            .unwrap_err();
        assert_eq!(flag_vault.code(), "onepassword_invalid_vault");

        // Secret-bearing structs must redact Debug output
        let cfg = OnePasswordConfig {
            service_account_token: Some("ops_super_secret_token".to_owned()),
            cli_path: None,
            connect_host: Some("https://connect.example.com".to_owned()),
            connect_token: Some("connect_secret_jwt".to_owned()),
            allow_local_test_http: false,
        };
        let cfg_dbg = format!("{cfg:?}");
        assert!(!cfg_dbg.contains("ops_super_secret_token"));
        assert!(!cfg_dbg.contains("connect_secret_jwt"));
        assert!(cfg_dbg.contains("[REDACTED]"));

        let cli_dbg = format!("{client:?}");
        assert!(!cli_dbg.contains("ops_test_token_secret_999"));
        assert!(cli_dbg.contains("[REDACTED]"));

        let pw_dbg = format!("{pw:?}");
        assert!(!pw_dbg.contains("CliPass#42"));
        assert!(pw_dbg.contains("[REDACTED]"));
    }
}

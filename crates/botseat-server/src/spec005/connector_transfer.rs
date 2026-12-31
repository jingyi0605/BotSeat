//! Connector file transfers (`UploadFile` & `DownloadFile`, `Spec 004.3`):
//! - Bridges files between the bot's sandbox (`/workspace/...`) and any authorized Spec 017
//!   `StorageProvider` connection (Google Drive, OneDrive, WebDAV NAS, Nextcloud, Alist, S3,
//!   Dropbox, Box, Baidu, Aliyun, Synology, fnOS, SMB/NFS, or external MCP storage).
//! - Exposes BOTH:
//!   1. `execute_upload_file_internal` / `execute_download_file_internal` for `POST /api/internal/tools/call`
//!   2. `post_internal_connector_transfer` (`POST /api/internal/connector-transfer`, protected by
//!      `BOTSEAT_CONTROL_TOKEN`) streaming raw bytes up to `CONNECTOR_TRANSFER_MAX_BYTES` (64 MiB)
//!      without Base64 inflation.
//! - Enforces Spec 017 `StorageBotGrant` (default-deny, Read/Write permissions, `allowed_scopes`),
//!   multi-account disambiguation, Google Docs/Sheets/Slides/Drawing automatic export to
//!   `.docx`/`.xlsx`/`.pptx`/`.png`, and Google Drive `convertToGoogleFormat` on upload.

use std::path::Path;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use botseat_core::enums::{PluginConnectionStatus, SpaceType};
use botseat_core::models::{Bot, PluginConnection};
use botseat_core::storage::{
    StorageAccessDecision, StorageAccessRequest, StorageBotGrant, StorageCapabilities,
    StorageEntryKind, StorageOperation, StoragePermission, StorageTargetRef,
    evaluate_storage_bot_access, normalize_storage_relative_path,
};
use botseat_core::subagent::{
    is_task_tool_enabled, normalize_subagent_type, parent_only_tools_for,
};
use botseat_core::tool_contracts::CONNECTOR_TRANSFER_MAX_BYTES;
use botseat_core::{PluginPolicyAction, PluginPolicyRequest};
use botseat_db::{RuntimeRepo, Spec005BotRepo, Spec010PluginRepo, TaskSettingsRepo};
use botseat_plugins::manifest::ConnectorStorageDef;
use botseat_plugins::storage::{
    StorageFetchParams, StorageFileTransferSource, StorageListParams, StorageProvider,
    StorageWriteParams,
};
use botseat_plugins::url_guard::validate_ssrf_safe_url_with_dns;
use futures_util::StreamExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::plugins::storage_service::{
    build_storage_provider, effective_connection_owner, resolve_effective_storage_def,
};
use crate::state::AppState;

const MAX_INLINE_DOWNLOAD_BASE64_BYTES: usize = 4 * 1024 * 1024;
const GOOGLE_DRIVE_DEFAULT_API_BASE: &str = "https://www.googleapis.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    Download,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectorTransferEnvelope {
    pub tool: String,
    pub bot_id: Uuid,
    pub run_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub run_origin: Option<String>,
    #[serde(default)]
    pub is_subagent: bool,
    pub subagent_type: Option<String>,
    #[serde(default)]
    pub arguments: Value,
}

struct ResolvedTransferTarget {
    connection: PluginConnection,
    storage_def: ConnectorStorageDef,
    caps: StorageCapabilities,
    grant: StorageBotGrant,
}

/// Format a byte count into a concise human-readable string.
pub fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} bytes")
    }
}

/// Convert an `UploadFile` result object into a concise summary for the model.
pub fn describe_upload_file_outcome(
    outcome: &Value,
    source_path: &str,
    connection: &str,
) -> String {
    let kind = outcome.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "uploaded" => {
            let name = outcome
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("file");
            let size_bytes = outcome
                .get("sizeBytes")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let mime = outcome
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("application/octet-stream");
            let id = outcome.get("id").and_then(Value::as_str).unwrap_or("");
            let mut lines = vec![
                format!(
                    "Upload succeeded: {source_path} -> {connection} as \"{name}\" ({}, {mime}).",
                    format_bytes(size_bytes)
                ),
                format!("id: {id}"),
            ];
            if let Some(link) = outcome
                .get("webUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                lines.push(format!("link: {link}"));
            }
            lines.push("File bytes were streamed out-of-band and omitted from chat context; pass the link along to the user if helpful.".to_owned());
            lines.join("\n")
        }
        "needs_auth" => format!(
            "Upload skipped: {connection} is configured but requires sign-in. Have the user reconnect {connection} (you can initiate this via AuthenticateMcpServer) and try again."
        ),
        "unknown_connection" => {
            let available: Vec<&str> = outcome
                .get("available")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if available.is_empty() {
                "Upload skipped: no connected storage service is authorized for uploads right now. Let the user know which service needs to be connected.".to_owned()
            } else {
                format!(
                    "Upload skipped: \"{connection}\" does not match a writable file connection. Choose from: {}.",
                    available.join(", ")
                )
            }
        }
        "ambiguous_connection" => {
            let service = outcome
                .get("service")
                .and_then(Value::as_str)
                .unwrap_or(connection);
            let candidates: Vec<&str> = outcome
                .get("candidates")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            format!(
                "Upload skipped: \"{connection}\" is ambiguous across multiple {service} accounts ({}). Specify an exact identifier in the `connection` argument (check GetMcpServerStatus to distinguish accounts) and retry.",
                candidates.join(", ")
            )
        }
        "source_missing" => format!(
            "Upload skipped: {source_path} was not found as a regular file in the sandbox. Verify the path via Shell (`ls -l`) before retrying."
        ),
        "too_large" => {
            let max_bytes = outcome
                .get("maxBytes")
                .and_then(Value::as_u64)
                .unwrap_or(CONNECTOR_TRANSFER_MAX_BYTES);
            format!(
                "Upload skipped: {source_path} exceeds the {} UploadFile size cap. Split or compress the file, or let the user know it exceeds the transfer limit.",
                format_bytes(max_bytes)
            )
        }
        "invalid_destination" => format!(
            "Upload skipped: {}",
            outcome
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Invalid destination")
        ),
        "rejected" => format!(
            "Upload rejected by {connection}: {}",
            outcome
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Access denied or rejected by provider")
        ),
        _ => format!(
            "Upload failed ({}). Retry shortly or inform the user.",
            outcome
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
        ),
    }
}

/// Convert a `DownloadFile` result object into a concise summary for the model.
pub fn describe_download_file_outcome(
    outcome: &Value,
    source_desc: &str,
    connection: &str,
) -> String {
    let kind = outcome.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "downloaded" => {
            let name = outcome
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("file");
            let size_bytes = outcome
                .get("sizeBytes")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let mime = outcome
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("application/octet-stream");
            let id = outcome.get("id").and_then(Value::as_str).unwrap_or("");
            let box_path = outcome
                .get("boxPath")
                .and_then(Value::as_str)
                .unwrap_or("(staged)");
            let mut lines = vec![
                format!(
                    "Download succeeded: {source_desc} from {connection} saved to {box_path} ({}, {mime}).",
                    format_bytes(size_bytes)
                ),
                format!("name: {name}"),
                format!("id: {id}"),
            ];
            if let Some(link) = outcome
                .get("webUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                lines.push(format!("link: {link}"));
            }
            lines.push("File bytes were written directly to your sandbox (not placed in chat context); inspect it using Shell or local file tools.".to_owned());
            lines.join("\n")
        }
        "needs_auth" => format!(
            "Download skipped: {connection} is configured but requires sign-in. Have the user reconnect {connection} (you can initiate this via AuthenticateMcpServer) and try again."
        ),
        "unknown_connection" => {
            let available: Vec<&str> = outcome
                .get("available")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if available.is_empty() {
                "Download skipped: no connected storage service is authorized for downloads right now. Let the user know which service needs to be connected.".to_owned()
            } else {
                format!(
                    "Download skipped: \"{connection}\" does not match a readable file connection. Choose from: {}.",
                    available.join(", ")
                )
            }
        }
        "ambiguous_connection" => {
            let service = outcome
                .get("service")
                .and_then(Value::as_str)
                .unwrap_or(connection);
            let candidates: Vec<&str> = outcome
                .get("candidates")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            format!(
                "Download skipped: \"{connection}\" is ambiguous across multiple {service} accounts ({}). Specify an exact identifier in the `connection` argument (check GetMcpServerStatus to distinguish accounts) and retry.",
                candidates.join(", ")
            )
        }
        "not_found" => format!(
            "Download skipped: {}",
            outcome
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("The requested file was not found.")
        ),
        "too_large" => {
            let max_bytes = outcome
                .get("maxBytes")
                .and_then(Value::as_u64)
                .unwrap_or(CONNECTOR_TRANSFER_MAX_BYTES);
            format!(
                "Download skipped: {source_desc} on {connection} exceeds the {} DownloadFile size cap. Inform the user that the file is too large for direct transfer.",
                format_bytes(max_bytes)
            )
        }
        "rejected" => format!(
            "Download rejected by {connection}: {}",
            outcome
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Access denied or rejected by provider")
        ),
        _ => format!(
            "Download failed ({}). Retry shortly or inform the user.",
            outcome
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
        ),
    }
}

fn infer_mime_type(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("txt") => "text/plain",
        Some("csv") => "text/csv",
        Some("tsv") => "text/tab-separated-values",
        Some("json") => "application/json",
        Some("html" | "htm") => "text/html",
        Some("md" | "markdown") => "text/markdown",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("doc") => "application/msword",
        Some("xls") => "application/vnd.ms-excel",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("odt") => "application/vnd.oasis.opendocument.text",
        Some("ods") => "application/vnd.oasis.opendocument.spreadsheet",
        Some("odp") => "application/vnd.oasis.opendocument.presentation",
        Some("rtf") => "application/rtf",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

fn google_native_import_mime(file_name: &str) -> Option<&'static str> {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("pptx" | "ppt" | "odp") => Some("application/vnd.google-apps.presentation"),
        Some("docx" | "doc" | "odt" | "rtf" | "html" | "md" | "txt") => {
            Some("application/vnd.google-apps.document")
        }
        Some("xlsx" | "xls" | "ods" | "csv" | "tsv") => {
            Some("application/vnd.google-apps.spreadsheet")
        }
        _ => None,
    }
}

fn google_native_export_spec(google_mime: &str) -> Option<(&'static str, &'static str)> {
    match google_mime {
        "application/vnd.google-apps.document" => Some((
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ".docx",
        )),
        "application/vnd.google-apps.spreadsheet" => Some((
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ".xlsx",
        )),
        "application/vnd.google-apps.presentation" => Some((
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ".pptx",
        )),
        "application/vnd.google-apps.drawing" => Some(("image/png", ".png")),
        _ => None,
    }
}

fn is_id_based_storage_plugin(plugin_key: &str) -> bool {
    matches!(plugin_key, "google-drive" | "box-drive" | "aliyun-drive")
}

fn connection_matches_selector(conn: &PluginConnection, raw_selector: &str) -> bool {
    let needle = raw_selector.trim();
    if needle.is_empty() {
        return false;
    }
    let id_str = conn.id.to_string();
    let qualified_label = format!("{}@{}", conn.plugin_key, conn.account_label);
    let qualified_id = format!("{}@{}", conn.plugin_key, id_str);
    let quoted_label = format!("{} (account=\"{}\")", conn.plugin_key, conn.account_label);
    let user_prefixed = format!("user-{}", conn.plugin_key);
    let user_prefixed_acct = format!("user-{}--{}", conn.plugin_key, conn.account_label);

    needle == id_str
        || needle.eq_ignore_ascii_case(&conn.plugin_key)
        || needle.eq_ignore_ascii_case(&qualified_label)
        || needle.eq_ignore_ascii_case(&qualified_id)
        || needle.eq_ignore_ascii_case(&quoted_label)
        || needle.eq_ignore_ascii_case(&user_prefixed)
        || needle.eq_ignore_ascii_case(&user_prefixed_acct)
}

async fn resolve_file_transfer_target(
    state: &AppState,
    bot: &Bot,
    selector: &str,
    direction: TransferDirection,
) -> ApiResult<Result<ResolvedTransferTarget, Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let grants = repo.list_storage_bot_grants_for_bot(bot.id).await?;
    let grant_by_conn: std::collections::BTreeMap<Uuid, StorageBotGrant> = grants
        .into_iter()
        .filter(|g| !g.is_empty() && g.owner_user_id == bot.owner_user_id)
        .map(|g| (g.connection_id, g))
        .collect();

    let connections = repo.list_connections(None).await?;
    let mut capable: Vec<ResolvedTransferTarget> = Vec::new();
    for conn in connections {
        let owner_ok = effective_connection_owner(&conn, &bot.owner_user_id, bot.space_type)
            .as_deref()
            == Some(bot.owner_user_id.as_str());
        if !owner_ok {
            continue;
        }
        let Some(grant) = grant_by_conn.get(&conn.id).cloned() else {
            continue;
        };
        let Some(storage_def) = resolve_effective_storage_def(&repo, &conn.plugin_key).await else {
            continue;
        };
        let caps = storage_def.effective_capabilities();
        let can_do = match direction {
            TransferDirection::Upload => grant.has(StoragePermission::Write) && caps.writable,
            TransferDirection::Download => grant.has(StoragePermission::Read),
        };
        if !can_do {
            continue;
        }
        capable.push(ResolvedTransferTarget {
            connection: conn,
            storage_def,
            caps,
            grant,
        });
    }

    let mut matched: Vec<ResolvedTransferTarget> = capable
        .iter()
        .filter(|t| connection_matches_selector(&t.connection, selector))
        .map(|t| ResolvedTransferTarget {
            connection: t.connection.clone(),
            storage_def: t.storage_def.clone(),
            caps: t.caps.clone(),
            grant: t.grant.clone(),
        })
        .collect();

    if matched.len() > 1 {
        let service = matched[0].connection.plugin_key.clone();
        let candidates: Vec<String> = matched
            .iter()
            .map(|t| format!("{}@{}", t.connection.plugin_key, t.connection.account_label))
            .collect();
        return Ok(Err(json!({
            "kind": "ambiguous_connection",
            "service": service,
            "candidates": candidates,
        })));
    }
    if matched.is_empty() {
        let available: Vec<String> = capable
            .iter()
            .map(|t| {
                format!(
                    "{} (account=\"{}\")",
                    t.connection.plugin_key, t.connection.account_label
                )
            })
            .collect();
        return Ok(Err(json!({
            "kind": "unknown_connection",
            "available": available,
        })));
    }

    let target = matched.remove(0);
    if target.connection.status != PluginConnectionStatus::Ready {
        return Ok(Err(json!({ "kind": "needs_auth" })));
    }
    Ok(Ok(target))
}

async fn resolve_google_drive_metadata(
    state: &AppState,
    conn: &PluginConnection,
    space_type: SpaceType,
    file_id: &str,
) -> Option<(Option<String>, Option<String>, Option<String>, Option<u64>)> {
    let token = crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id)
        .await
        .ok()?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let secrets = repo
        .decrypt_connection_secrets(conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    let custom_base = conn
        .config
        .get("values")
        .and_then(|v| v.get("GOOGLE_DRIVE_API_BASE"))
        .or_else(|| secrets.get("GOOGLE_DRIVE_API_BASE"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let api_base = match custom_base {
        Some(base) => {
            let allow_priv = space_type == SpaceType::Personal
                && conn
                    .config
                    .get("allowPrivateEndpoint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            validate_ssrf_safe_url_with_dns(base, allow_priv)
                .await
                .ok()?;
            base.trim_end_matches('/')
        }
        None => GOOGLE_DRIVE_DEFAULT_API_BASE,
    };

    let enc_id = utf8_percent_encode(file_id, NON_ALPHANUMERIC).to_string();
    let url = format!(
        "{api_base}/drive/v3/files/{enc_id}?fields=id,name,mimeType,size,webViewLink&supportsAllDrives=true"
    );
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .ok()?;
    let resp = client.get(&url).bearer_auth(&token).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: Value = resp.json().await.ok()?;
    let name = val.get("name").and_then(Value::as_str).map(str::to_owned);
    let mime = val
        .get("mimeType")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let web_url = val
        .get("webViewLink")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let declared_size = val.get("size").and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
    });
    Some((name, mime, web_url, declared_size))
}

/// Resolve an ID-based folder path (such as Google Drive `"Reports/2026"`) starting from `start_parent`.
async fn resolve_id_based_folder_path(
    provider: &dyn StorageProvider,
    root_id: Option<&str>,
    start_parent: &str,
    rel_path: &str,
) -> Result<String, Value> {
    let mut current = start_parent.to_owned();
    for raw_seg in rel_path.split('/') {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return Err(json!({
                "kind": "invalid_destination",
                "message": "Destination folder path cannot contain '.' or '..' segments",
            }));
        }
        let listing = provider
            .list_entries(StorageListParams {
                root_id: root_id.map(str::to_owned),
                parent_id: current.clone(),
                cursor: None,
                limit: Some(200),
                sort_by: None,
                sort_order: None,
            })
            .await
            .map_err(|e| {
                json!({
                    "kind": "invalid_destination",
                    "message": format!("Failed inspecting folder '{seg}': {}", e.message()),
                })
            })?;
        let matches: Vec<_> = listing
            .entries
            .into_iter()
            .filter(|e| e.kind == StorageEntryKind::Folder && e.name == seg)
            .collect();
        if matches.len() != 1 {
            return Err(json!({
                "kind": "invalid_destination",
                "message": format!("Destination folder '{seg}' is missing or ambiguous"),
            }));
        }
        current = matches[0].id.clone();
    }
    Ok(current)
}

async fn read_transfer_source_bounded(
    source: StorageFileTransferSource,
    allow_private_url: bool,
    max_bytes: u64,
) -> Result<(Vec<u8>, Option<String>, Option<String>), Value> {
    match source {
        StorageFileTransferSource::InlineBytes {
            bytes,
            mime_type,
            file_name,
        } => {
            if bytes.len() as u64 > max_bytes {
                return Err(json!({ "kind": "too_large", "maxBytes": max_bytes }));
            }
            Ok((bytes, mime_type, file_name))
        }
        StorageFileTransferSource::ByteStream {
            mut stream,
            content_length,
            mime_type,
            file_name,
        } => {
            if let Some(len) = content_length
                && len > max_bytes
            {
                return Err(json!({ "kind": "too_large", "maxBytes": max_bytes }));
            }
            let mut buf = Vec::new();
            while let Some(item) = stream.next().await {
                let chunk = item.map_err(|e| {
                    json!({
                        "kind": "unavailable",
                        "message": format!("Download stream interrupted: {}", e.message()),
                    })
                })?;
                if (buf.len() + chunk.len()) as u64 > max_bytes {
                    return Err(json!({ "kind": "too_large", "maxBytes": max_bytes }));
                }
                buf.extend_from_slice(&chunk);
            }
            Ok((buf, mime_type, file_name))
        }
        StorageFileTransferSource::DownloadUrl {
            url,
            headers,
            content_length,
            mime_type,
            file_name,
        } => {
            if let Some(len) = content_length
                && len > max_bytes
            {
                return Err(json!({ "kind": "too_large", "maxBytes": max_bytes }));
            }
            validate_ssrf_safe_url_with_dns(&url, allow_private_url)
                .await
                .map_err(|e| {
                    json!({
                        "kind": "rejected",
                        "message": e.message(),
                    })
                })?;
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .map_err(|e| {
                    json!({
                        "kind": "unavailable",
                        "message": format!("Failed building download HTTP client: {e}"),
                    })
                })?;
            let mut req = client.get(&url);
            for (k, v) in headers {
                req = req.header(k, v);
            }
            let resp = req.send().await.map_err(|e| {
                json!({
                    "kind": "unavailable",
                    "message": format!("Failed fetching download URL: {e}"),
                })
            })?;
            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                return Err(if status == 401 {
                    json!({ "kind": "needs_auth" })
                } else if status == 404 {
                    json!({ "kind": "not_found", "message": "Remote file was not found." })
                } else {
                    json!({ "kind": "rejected", "message": format!("Remote provider returned HTTP {status}") })
                });
            }
            if let Some(len) = resp.content_length()
                && len > max_bytes
            {
                return Err(json!({ "kind": "too_large", "maxBytes": max_bytes }));
            }
            let mut buf = Vec::new();
            let mut stream = resp.bytes_stream();
            while let Some(item) = stream.next().await {
                let chunk = item.map_err(|e| {
                    json!({
                        "kind": "unavailable",
                        "message": format!("Remote download stream error: {e}"),
                    })
                })?;
                if (buf.len() + chunk.len()) as u64 > max_bytes {
                    return Err(json!({ "kind": "too_large", "maxBytes": max_bytes }));
                }
                buf.extend_from_slice(&chunk);
            }
            Ok((buf, mime_type, file_name))
        }
    }
}

fn check_storage_grant_access(
    target: &ResolvedTransferTarget,
    bot: &Bot,
    operation: StorageOperation,
    target_ref: &StorageTargetRef,
    research_readonly: bool,
) -> Result<(), Value> {
    let conn_owner =
        effective_connection_owner(&target.connection, &bot.owner_user_id, bot.space_type);
    let access_req = StorageAccessRequest {
        connection_owner_user_id: conn_owner.as_deref(),
        bot_owner_user_id: &bot.owner_user_id,
        operation,
        target: target_ref,
        secondary_target: None,
        is_research_readonly: research_readonly,
        scoped_directory_grant_supported: target.caps.scoped_directory_grant,
    };
    match evaluate_storage_bot_access(Some(&target.grant), &access_req) {
        StorageAccessDecision::Allow => Ok(()),
        StorageAccessDecision::RequireApproval => Err(json!({
            "kind": "rejected",
            "message": "This storage connection requires explicit owner write approval (Spec 017 require_write_approval=true); request approval via the storage plugin write tool or disable write approval for this bot in Settings.",
        })),
        StorageAccessDecision::Deny { message, .. } => Err(json!({
            "kind": "rejected",
            "message": message,
        })),
    }
}

fn sanitize_file_name(raw: &str) -> Option<String> {
    let base = Path::new(raw.trim()).file_name()?.to_str()?.trim();
    if base.is_empty() || base == "." || base == ".." || base.contains('\0') {
        return None;
    }
    Some(base.replace(['/', '\\'], "_"))
}

async fn upload_file_core(
    state: &AppState,
    bot: &Bot,
    args: &Value,
    bytes: Vec<u8>,
    research_readonly: bool,
) -> ApiResult<Value> {
    let connection_sel = args
        .get("connection")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request("invalid_tool_args", "UploadFile requires 'connection'")
        })?;
    let source_path = args
        .get("sourcePath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request("invalid_tool_args", "UploadFile requires 'sourcePath'")
        })?;
    let dest = args
        .get("destination")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if bytes.len() as u64 > CONNECTOR_TRANSFER_MAX_BYTES {
        let outcome = json!({
            "kind": "too_large",
            "maxBytes": CONNECTOR_TRANSFER_MAX_BYTES,
        });
        return Ok(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
        }));
    }

    if dest
        .get("draftId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        let outcome = json!({
            "kind": "invalid_destination",
            "message": "Email draft attachment upload (draftId) is not supported by storage connections.",
        });
        return Ok(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
        }));
    }

    let target =
        match resolve_file_transfer_target(state, bot, connection_sel, TransferDirection::Upload)
            .await?
        {
            Ok(t) => t,
            Err(outcome) => {
                return Ok(json!({
                    "ok": false,
                    "outcome": outcome,
                    "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
                }));
            }
        };

    let policy_req = PluginPolicyRequest::new(
        bot.space_type,
        None,
        bot.owner_user_id.clone(),
        Some(target.connection.plugin_key.clone()),
        PluginPolicyAction::InvokeTool,
    );
    if let Err(err) = state.plugins.policy_hook.authorize(&policy_req) {
        let outcome = json!({ "kind": "rejected", "message": err.message() });
        return Ok(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
        }));
    }

    if target.connection.plugin_key == "google-drive"
        && dest.get("overwrite").and_then(Value::as_bool) == Some(true)
    {
        let outcome = json!({
            "kind": "invalid_destination",
            "message": "Google Drive always creates a new file; overwrite is not supported.",
        });
        return Ok(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
        }));
    }

    let file_name = dest
        .get("name")
        .and_then(Value::as_str)
        .and_then(sanitize_file_name)
        .or_else(|| sanitize_file_name(source_path))
        .ok_or_else(|| {
            ApiError::bad_request(
                "invalid_tool_args",
                "UploadFile could not determine a valid destination filename",
            )
        })?;
    let typed_name = if Path::new(&file_name).extension().is_some() {
        file_name.as_str()
    } else {
        source_path
    };
    let convert_google = dest
        .get("convertToGoogleFormat")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let base_mime = infer_mime_type(typed_name);
    let upload_mime = if target.connection.plugin_key == "google-drive" && convert_google {
        google_native_import_mime(typed_name).unwrap_or(base_mime)
    } else {
        base_mime
    };
    let overwrite = dest
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let root_id = dest
        .get("rootId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let folder_id = dest
        .get("folderId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let dest_path = dest
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let provider = match build_storage_provider(
        state,
        &target.connection,
        &target.storage_def,
        bot.space_type,
    )
    .await
    {
        Ok(p) => p,
        Err(err) => {
            let outcome = if err.status_code() == StatusCode::FAILED_DEPENDENCY {
                json!({ "kind": "needs_auth" })
            } else {
                json!({ "kind": "unavailable", "message": api_error_message(&err) })
            };
            return Ok(json!({
                "ok": false,
                "outcome": outcome,
                "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
            }));
        }
    };

    let parent_id = if is_id_based_storage_plugin(&target.connection.plugin_key) {
        let base_parent = folder_id.unwrap_or("root");
        match dest_path {
            Some(rel) => {
                match resolve_id_based_folder_path(
                    provider.as_ref(),
                    root_id.as_deref(),
                    base_parent,
                    rel,
                )
                .await
                {
                    Ok(resolved) => resolved,
                    Err(outcome) => {
                        return Ok(json!({
                            "ok": false,
                            "outcome": outcome,
                            "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
                        }));
                    }
                }
            }
            None => base_parent.to_owned(),
        }
    } else if let Some(fid) = folder_id {
        match dest_path {
            Some(rel) => {
                let joined = format!(
                    "{}/{}",
                    fid.trim_end_matches('/'),
                    rel.trim_start_matches('/')
                );
                match normalize_storage_relative_path(&joined) {
                    Ok(norm) => norm,
                    Err(e) => {
                        let outcome =
                            json!({ "kind": "invalid_destination", "message": e.message() });
                        return Ok(json!({
                            "ok": false,
                            "outcome": outcome,
                            "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
                        }));
                    }
                }
            }
            None => fid.to_owned(),
        }
    } else if let Some(rel) = dest_path {
        match normalize_storage_relative_path(rel) {
            Ok(norm) => norm,
            Err(e) => {
                let outcome = json!({ "kind": "invalid_destination", "message": e.message() });
                return Ok(json!({
                    "ok": false,
                    "outcome": outcome,
                    "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
                }));
            }
        }
    } else {
        "/".to_owned()
    };

    let mut target_ref = StorageTargetRef {
        root_id: root_id.clone(),
        item_id: Some(parent_id.clone()),
        path: if is_id_based_storage_plugin(&target.connection.plugin_key) {
            None
        } else {
            Some(parent_id.clone())
        },
        ancestor_folder_ids: Vec::new(),
        read_only_root: false,
    };
    if !target.grant.allowed_scopes.is_empty() && target.caps.scoped_directory_grant {
        if let Ok(anc) = provider
            .resolve_ancestors(root_id.as_deref(), &parent_id)
            .await
        {
            target_ref.root_id = Some(anc.root_id);
            target_ref.ancestor_folder_ids = anc.ancestor_folder_ids;
            if anc.path.is_some() {
                target_ref.path = anc.path;
            }
        }
    }
    if let Err(denial) = state.enterprise_policy.check_storage(
        state.config.is_enterprise(),
        botseat_core::enterprise::StoragePolicyOp::Operation {
            connector_key: &target.connection.plugin_key,
            operation: "write",
            is_unapproved_write: !target.grant.require_write_approval,
        },
    ) {
        let outcome = json!({
            "kind": "rejected",
            "code": denial.code,
            "policyKey": denial.policy_key,
            "message": denial.message,
        });
        return Ok(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
        }));
    }
    if let Err(outcome) = check_storage_grant_access(
        &target,
        bot,
        StorageOperation::Write { overwrite },
        &target_ref,
        research_readonly,
    ) {
        return Ok(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
        }));
    }

    let size_bytes = bytes.len() as u64;
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let entry = match provider
        .write_file(StorageWriteParams {
            root_id,
            parent_id,
            file_name: file_name.clone(),
            mime_type: Some(upload_mime.to_owned()),
            overwrite,
            bytes,
            source_url: None,
        })
        .await
    {
        Ok(e) => e,
        Err(err) => {
            let outcome = if err.code() == "storage_auth_expired" {
                json!({ "kind": "needs_auth" })
            } else if err.code() == "storage_item_not_found" {
                json!({ "kind": "invalid_destination", "message": err.message() })
            } else {
                json!({ "kind": "rejected", "message": err.message() })
            };
            return Ok(json!({
                "ok": false,
                "outcome": outcome,
                "result": describe_upload_file_outcome(&outcome, source_path, connection_sel),
            }));
        }
    };

    let web_url = if target.connection.plugin_key == "google-drive" {
        resolve_google_drive_metadata(state, &target.connection, bot.space_type, &entry.id)
            .await
            .and_then(|(_, _, link, _)| link)
    } else {
        None
    };

    let mut outcome = json!({
        "kind": "uploaded",
        "id": entry.id,
        "name": entry.name,
        "mimeType": entry.mime_type.as_deref().unwrap_or(upload_mime),
        "sizeBytes": entry.size_bytes.unwrap_or(size_bytes),
        "sha256": sha256,
        "connectionId": target.connection.id,
        "provider": target.connection.plugin_key,
    });
    if let Some(link) = web_url {
        outcome["webUrl"] = json!(link);
    }
    let summary = describe_upload_file_outcome(&outcome, source_path, connection_sel);
    Ok(json!({
        "ok": true,
        "outcome": outcome,
        "result": summary,
    }))
}

struct DownloadSuccessPayload {
    bytes: Vec<u8>,
    metadata: Value,
    source_desc: String,
    connection_sel: String,
}

async fn download_file_core(
    state: &AppState,
    bot: &Bot,
    args: &Value,
    research_readonly: bool,
) -> ApiResult<Result<DownloadSuccessPayload, Value>> {
    let connection_sel = args
        .get("connection")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request("invalid_tool_args", "DownloadFile requires 'connection'")
        })?;
    let source = args
        .get("source")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ApiError::bad_request("invalid_tool_args", "DownloadFile requires 'source' object")
        })?;
    let file_id = source
        .get("fileId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let src_path = source
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if file_id.is_some() == src_path.is_some() {
        return Err(ApiError::bad_request(
            "invalid_tool_args",
            "DownloadFile source requires exactly one of 'fileId' or 'path'",
        ));
    }
    let source_desc = file_id
        .map(|id| format!("file {id}"))
        .unwrap_or_else(|| format!("\"{}\"", src_path.unwrap_or_default()));

    let target = match resolve_file_transfer_target(
        state,
        bot,
        connection_sel,
        TransferDirection::Download,
    )
    .await?
    {
        Ok(t) => t,
        Err(outcome) => {
            return Ok(Err(json!({
                "ok": false,
                "outcome": outcome,
                "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
            })));
        }
    };

    let policy_req = PluginPolicyRequest::new(
        bot.space_type,
        None,
        bot.owner_user_id.clone(),
        Some(target.connection.plugin_key.clone()),
        PluginPolicyAction::InvokeTool,
    );
    if let Err(err) = state.plugins.policy_hook.authorize(&policy_req) {
        let outcome = json!({ "kind": "rejected", "message": err.message() });
        return Ok(Err(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
        })));
    }

    if target.connection.plugin_key == "google-drive" && file_id.is_none() {
        let outcome = json!({
            "kind": "rejected",
            "message": "Google Drive requires source.fileId (paths are not accepted).",
        });
        return Ok(Err(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
        })));
    }

    let item_id = if let Some(fid) = file_id {
        fid.to_owned()
    } else {
        match normalize_storage_relative_path(src_path.unwrap_or("/")) {
            Ok(norm) => norm,
            Err(e) => {
                let outcome = json!({ "kind": "rejected", "message": e.message() });
                return Ok(Err(json!({
                    "ok": false,
                    "outcome": outcome,
                    "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
                })));
            }
        }
    };
    let root_id = source
        .get("rootId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let provider = match build_storage_provider(
        state,
        &target.connection,
        &target.storage_def,
        bot.space_type,
    )
    .await
    {
        Ok(p) => p,
        Err(err) => {
            let outcome = if err.status_code() == StatusCode::FAILED_DEPENDENCY {
                json!({ "kind": "needs_auth" })
            } else {
                json!({ "kind": "unavailable", "message": api_error_message(&err) })
            };
            return Ok(Err(json!({
                "ok": false,
                "outcome": outcome,
                "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
            })));
        }
    };

    let mut target_ref = StorageTargetRef {
        root_id: root_id.clone(),
        item_id: Some(item_id.clone()),
        path: if src_path.is_some() {
            Some(item_id.clone())
        } else {
            None
        },
        ancestor_folder_ids: Vec::new(),
        read_only_root: false,
    };
    if !target.grant.allowed_scopes.is_empty() && target.caps.scoped_directory_grant {
        if let Ok(anc) = provider
            .resolve_ancestors(root_id.as_deref(), &item_id)
            .await
        {
            target_ref.root_id = Some(anc.root_id);
            target_ref.ancestor_folder_ids = anc.ancestor_folder_ids;
            if anc.path.is_some() {
                target_ref.path = anc.path;
            }
        }
    }
    if let Err(denial) = state
        .enterprise_policy
        .check_storage(
            state.config.is_enterprise(),
            botseat_core::enterprise::StoragePolicyOp::Operation {
                connector_key: &target.connection.plugin_key,
                operation: "read",
                is_unapproved_write: false,
            },
        )
        .and_then(|()| {
            state.enterprise_policy.check_storage(
                state.config.is_enterprise(),
                botseat_core::enterprise::StoragePolicyOp::ExternalImport,
            )
        })
    {
        let outcome = json!({
            "kind": "rejected",
            "code": denial.code,
            "policyKey": denial.policy_key,
            "message": denial.message,
        });
        return Ok(Err(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
        })));
    }
    if let Err(outcome) = check_storage_grant_access(
        &target,
        bot,
        StorageOperation::Read,
        &target_ref,
        research_readonly,
    ) {
        return Ok(Err(json!({
            "ok": false,
            "outcome": outcome,
            "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
        })));
    }

    // For Google Drive, auto-select Office export formats (Docs -> .docx, Sheets -> .xlsx,
    // Slides -> .pptx, Drawing -> .png) unless the caller specified an explicit exportMimeType.
    let mut export_mime_type = source
        .get("exportMimeType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut web_url: Option<String> = None;
    let mut google_export_ext: Option<&'static str> = None;
    let mut google_base_name: Option<String> = None;
    if target.connection.plugin_key == "google-drive"
        && let Some((g_name, g_mime, g_link, g_size)) =
            resolve_google_drive_metadata(state, &target.connection, bot.space_type, &item_id).await
    {
        if let Some(sz) = g_size
            && sz > CONNECTOR_TRANSFER_MAX_BYTES
        {
            let outcome = json!({
                "kind": "too_large",
                "maxBytes": CONNECTOR_TRANSFER_MAX_BYTES,
            });
            return Ok(Err(json!({
                "ok": false,
                "outcome": outcome,
                "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
            })));
        }
        google_base_name = g_name;
        web_url = g_link;
        if let Some(ref mime) = g_mime
            && mime.starts_with("application/vnd.google-apps.")
            && export_mime_type.is_none()
        {
            if let Some((exp_mime, exp_ext)) = google_native_export_spec(mime) {
                export_mime_type = Some(exp_mime.to_owned());
                google_export_ext = Some(exp_ext);
            } else {
                let outcome = json!({
                    "kind": "rejected",
                    "message": "This Google native file type cannot be exported.",
                });
                return Ok(Err(json!({
                    "ok": false,
                    "outcome": outcome,
                    "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
                })));
            }
        }
    }

    let transfer_source = match provider
        .fetch_file(StorageFetchParams {
            root_id,
            item_id: item_id.clone(),
            export_mime_type: export_mime_type.clone(),
            max_bytes: CONNECTOR_TRANSFER_MAX_BYTES,
        })
        .await
    {
        Ok(src) => src,
        Err(err) => {
            let outcome = if err.code() == "storage_auth_expired" {
                json!({ "kind": "needs_auth" })
            } else if err.code() == "storage_item_not_found" {
                json!({ "kind": "not_found", "message": err.message() })
            } else if err.code() == "asset_too_large" {
                json!({ "kind": "too_large", "maxBytes": CONNECTOR_TRANSFER_MAX_BYTES })
            } else {
                json!({ "kind": "rejected", "message": err.message() })
            };
            return Ok(Err(json!({
                "ok": false,
                "outcome": outcome,
                "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
            })));
        }
    };

    let allow_priv = bot.space_type == SpaceType::Personal
        && target
            .connection
            .config
            .get("allowPrivateEndpoint")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let (bytes, fetched_mime, fetched_name) = match read_transfer_source_bounded(
        transfer_source,
        allow_priv,
        CONNECTOR_TRANSFER_MAX_BYTES,
    )
    .await
    {
        Ok(res) => res,
        Err(outcome) => {
            return Ok(Err(json!({
                "ok": false,
                "outcome": outcome,
                "result": describe_download_file_outcome(&outcome, &source_desc, connection_sel),
            })));
        }
    };

    let mut final_name = fetched_name
        .or(google_base_name)
        .or_else(|| sanitize_file_name(&item_id))
        .unwrap_or_else(|| "download.bin".to_owned());
    if let Some(ext) = google_export_ext
        && !final_name.to_ascii_lowercase().ends_with(ext)
    {
        final_name.push_str(ext);
    }
    let final_mime = fetched_mime
        .or(export_mime_type)
        .unwrap_or_else(|| infer_mime_type(&final_name).to_owned());
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let mut metadata = json!({
        "kind": "downloaded",
        "id": item_id,
        "name": final_name,
        "mimeType": final_mime,
        "sizeBytes": bytes.len() as u64,
        "sha256": sha256,
        "connectionId": target.connection.id,
        "provider": target.connection.plugin_key,
    });
    if let Some(link) = web_url {
        metadata["webUrl"] = json!(link);
    }

    Ok(Ok(DownloadSuccessPayload {
        bytes,
        metadata,
        source_desc,
        connection_sel: connection_sel.to_owned(),
    }))
}

/// Server-side `POST /api/internal/tools/call` handler for `UploadFile`.
pub async fn execute_upload_file_internal(
    state: &AppState,
    bot: &Bot,
    args: &Value,
    research_readonly: bool,
) -> ApiResult<Value> {
    let bytes = if let Some(b64) = args.get("contentBase64").and_then(Value::as_str) {
        B64_STD.decode(b64.trim()).map_err(|e| {
            ApiError::bad_request("invalid_base64", format!("Invalid contentBase64: {e}"))
        })?
    } else {
        return Err(ApiError::bad_request(
            "sandbox_transfer_required",
            "UploadFile requires streaming file bytes from an active sandbox via /api/internal/connector-transfer or inline 'contentBase64'",
        ));
    };
    upload_file_core(state, bot, args, bytes, research_readonly).await
}

/// Server-side `POST /api/internal/tools/call` handler for `DownloadFile`.
pub async fn execute_download_file_internal(
    state: &AppState,
    bot: &Bot,
    args: &Value,
    research_readonly: bool,
) -> ApiResult<Value> {
    match download_file_core(state, bot, args, research_readonly).await? {
        Ok(mut payload) => {
            let dest_path = args
                .get("destination")
                .and_then(|d| d.get("path"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(p) = dest_path {
                payload.metadata["boxPath"] = json!(p);
            }
            let summary = describe_download_file_outcome(
                &payload.metadata,
                &payload.source_desc,
                &payload.connection_sel,
            );
            let mut out = json!({
                "ok": true,
                "outcome": payload.metadata,
                "result": summary,
            });
            if args
                .get("includeBase64")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                && payload.bytes.len() <= MAX_INLINE_DOWNLOAD_BASE64_BYTES
            {
                out["contentBase64"] = json!(B64_STD.encode(&payload.bytes));
            }
            Ok(out)
        }
        Err(err_json) => Ok(err_json),
    }
}

/// `POST /api/internal/connector-transfer` (protected by `BOTSEAT_CONTROL_TOKEN`).
/// Streams raw file bytes up to `CONNECTOR_TRANSFER_MAX_BYTES` (64 MiB) for `UploadFile` and
/// `DownloadFile` using the binary connector transfer protocol.
pub async fn post_internal_connector_transfer(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let raw_hdr = headers
        .get("x-botseat-transfer")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request(
                "missing_transfer_header",
                "Missing X-BotSeat-Transfer header",
            )
        })?;
    let decoded = B64_URL.decode(raw_hdr).map_err(|e| {
        ApiError::bad_request(
            "invalid_transfer_header",
            format!("Invalid base64url X-BotSeat-Transfer header: {e}"),
        )
    })?;
    let env: ConnectorTransferEnvelope = serde_json::from_slice(&decoded).map_err(|e| {
        ApiError::bad_request(
            "invalid_transfer_header",
            format!("Invalid JSON in X-BotSeat-Transfer header: {e}"),
        )
    })?;

    if env.tool != "UploadFile" && env.tool != "DownloadFile" {
        return Err(ApiError::bad_request(
            "invalid_transfer_tool",
            format!(
                "Connector transfer endpoint only supports UploadFile or DownloadFile, got '{}'",
                env.tool
            ),
        ));
    }

    let bot = Spec005BotRepo::new(state.pool.clone())
        .get_bot(env.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;

    // Authoritative run context check
    let (effective_is_subagent, effective_subagent_type) = if let Some(rid) = env.run_id {
        let auth_run = RuntimeRepo::new(state.pool.clone())
            .get_authoritative_run_context(rid)
            .await?
            .ok_or_else(|| {
                ApiError::forbidden("invalid_run_context", "Referenced runId does not exist")
            })?;
        if auth_run.bot_id != env.bot_id {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "runId does not belong to botId",
            ));
        }
        if let Some(ref claimed_origin) = env.run_origin
            && claimed_origin != &auth_run.origin
        {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "Claimed runOrigin mismatches authoritative run origin",
            ));
        }
        if let (Some(auth_cid), Some(claimed_cid)) = (auth_run.channel_id, env.channel_id)
            && auth_cid != claimed_cid
        {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "Claimed channelId mismatches authoritative run channelId",
            ));
        }
        if auth_run.is_subagent && !env.is_subagent {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "Subagent run cannot claim isSubagent=false",
            ));
        }
        if auth_run.is_subagent
            && let (Some(auth_st), Some(claimed_st)) = (
                auth_run.subagent_type.as_deref(),
                env.subagent_type.as_deref(),
            )
            && normalize_subagent_type(Some(auth_st)) != normalize_subagent_type(Some(claimed_st))
        {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "Claimed subagentType mismatches authoritative subagent type",
            ));
        }
        (
            auth_run.is_subagent || env.is_subagent,
            auth_run.subagent_type.or(env.subagent_type),
        )
    } else {
        (env.is_subagent, env.subagent_type)
    };

    // Enforce global disabled tool settings (`Spec 005.3`)
    let task_cfg = TaskSettingsRepo::new(state.pool.clone())
        .get_task_configuration()
        .await?;
    let disabled = task_cfg.disabled_tool_set();
    if !is_task_tool_enabled(&disabled, &env.tool) {
        return Err(ApiError::forbidden(
            "tool_disabled",
            format!("Tool '{}' is disabled by workspace task settings", env.tool),
        ));
    }

    // Enforce subagent isolation
    let mut research_readonly = false;
    if effective_is_subagent {
        let stype = normalize_subagent_type(effective_subagent_type.as_deref());
        let forbidden = parent_only_tools_for(stype);
        if stype.is_zero_tool() || forbidden.contains(&env.tool.as_str()) {
            return Err(ApiError::forbidden(
                "subagent_tool_forbidden",
                format!(
                    "Tool '{}' is forbidden for subagent type '{}'",
                    env.tool,
                    stype.as_str()
                ),
            ));
        }
        if effective_subagent_type
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("research_readonly"))
        {
            research_readonly = true;
        }
    }

    if env.tool == "UploadFile" {
        let result = upload_file_core(
            &state,
            &bot,
            &env.arguments,
            body.to_vec(),
            research_readonly,
        )
        .await?;
        return Ok((StatusCode::OK, Json(result)).into_response());
    }

    match download_file_core(&state, &bot, &env.arguments, research_readonly).await? {
        Ok(payload) => {
            let meta_bytes = serde_json::to_vec(&payload.metadata).unwrap_or_default();
            let meta_hdr = B64_URL.encode(meta_bytes);
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            if let Ok(hv) = HeaderValue::from_str(&meta_hdr) {
                resp_headers.insert("x-botseat-transfer-result", hv);
            }
            Ok((StatusCode::OK, resp_headers, payload.bytes).into_response())
        }
        Err(err_json) => Ok((StatusCode::OK, Json(err_json)).into_response()),
    }
}

fn api_error_message(err: &ApiError) -> String {
    match err {
        ApiError::Core(c) => c.message().to_owned(),
        ApiError::Custom { message, .. } => message.clone(),
        ApiError::RangeNotSatisfiable { .. } => "Range not satisfiable".to_owned(),
    }
}

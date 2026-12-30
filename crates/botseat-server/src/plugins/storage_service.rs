//! Unified server-side storage execution gateway (`Spec 017`):
//! Single enforcement point for:
//! - Effective `ConnectorStorageDef` resolution (merging upgraded built-in capabilities for legacy installs);
//! - Authoritative `bot_id` / `run_id` / `research_readonly` & triad ownership checks;
//! - Pure default-deny `evaluate_storage_bot_access` with structured cross-volume `allowed_scopes`;
//! - Scoped `storage_bot_write` approval creation, re-validation on approve, and immediate execution;
//! - Streaming download into `AssetStore` with chat-layer byte limits and filename preservation.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use axum::http::StatusCode;
use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, MessageSenderKind, MessageStatus, PluginConnectionStatus,
    PluginInvocationStatus, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{ApprovalRequest, PluginConnection, PluginInvocation};
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, STORAGE_TOOL_DELETE, STORAGE_TOOL_LIST, STORAGE_TOOL_MKDIR,
    STORAGE_TOOL_MOVE, STORAGE_TOOL_READ, STORAGE_TOOL_SEARCH, STORAGE_TOOL_WRITE,
    StorageAccessDecision, StorageAccessRequest, StorageBotGrant, StorageCapabilities,
    StorageDenyReason, StorageEntry, StorageOperation, StorageTargetRef,
    canonical_storage_tool_name, evaluate_storage_bot_access, is_storage_tool_name,
    normalize_storage_relative_path, storage_path_within_prefix,
};
use botseat_core::{CoreError, PluginPolicyAction, PluginPolicyRequest};
use botseat_db::{RuntimeRepo, Spec005BotRepo, Spec010PluginRepo};
use botseat_plugins::connectors::{WebDavClient, find_builtin_manifest};
use botseat_plugins::manifest::{ConnectorStorageDef, PluginManifest, sha256_hex_bytes};
use botseat_plugins::mcp_client::{DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, StdioMcpClient};
use botseat_plugins::storage::{
    AlistStorageProvider, AliyunDriveStorageProvider, BaiduNetdiskStorageProvider,
    BoxStorageProvider, DropboxStorageProvider, ExternalMcpStorageAdapter, FnosStorageProvider,
    GoogleDriveStorageProvider, NextcloudStorageProvider, NfsStorageProvider, NfsV3Config,
    OneDriveStorageProvider, S3ClientConfig, S3StorageProvider, Smb2ClientConfig,
    SmbStorageProvider, StorageDeleteParams, StorageFetchParams, StorageFileTransferSource,
    StorageListParams, StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageWriteParams, SynologyStorageProvider, WebDavStorageProvider,
};
use botseat_plugins::url_guard::validate_ssrf_safe_url_with_dns;
use bytes::Bytes;
use chrono::{Duration, Utc};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::assets::store::AssetMetadataView;
use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::canonical_json_string;
use crate::plugins::drafts_and_bitwarden::resolve_owner_bot_dm_channel;
use crate::state::AppState;

/// Maximum UTF-8 text returned inline to a bot from `storage_read` (64 KiB).
pub const MAX_STORAGE_BOT_INLINE_TEXT_BYTES: usize = 64 * 1024;
/// Maximum file size streamed into `AssetStore` from a bot `storage_read` call (200 MiB).
pub const MAX_STORAGE_BOT_READ_BYTES: u64 = 200 * 1024 * 1024;

/// Config keys that identify the upstream storage endpoint/share; changing any of them
/// automatically clears existing `plugin_storage_bot_grants` to prevent cross-drive inheritance.
pub const STORAGE_IDENTITY_CONFIG_KEYS: &[&str] = &[
    "WEBDAV_BASE_URL",
    "WEBDAV_ROOT_PATH",
    "SYNOLOGY_BASE_URL",
    "FNOS_BASE_URL",
    "FNOS_ROOT_PATH",
    "ALIST_BASE_URL",
    "ALIST_ROOT_PATH",
    "NEXTCLOUD_BASE_URL",
    "NEXTCLOUD_ROOT_PATH",
    "S3_ENDPOINT",
    "S3_BUCKET",
    "S3_PREFIX",
    "SMB_HOST",
    "SMB_SHARE",
    "SMB_MOUNT_ROOT",
    "NFS_HOST",
    "NFS_EXPORT",
    "NFS_MOUNT_ROOT",
    "MCP_URL",
];

/// Returns true if any storage-identifying config key changed between old and new `values` maps.
pub fn storage_identity_config_changed(
    old_values: Option<&Value>,
    new_values: &BTreeMap<String, Value>,
) -> bool {
    for &key in STORAGE_IDENTITY_CONFIG_KEYS {
        let old_v = old_values
            .and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let new_v = new_values
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if old_v != new_v {
            return true;
        }
    }
    false
}

/// Resolve the effective `ConnectorStorageDef` for `plugin_key`:
/// prefers installed manifest's storage definition, and falls back to the built-in catalog
/// so legacy `webdav-nas` installations seamlessly upgrade to standardized storage capabilities.
pub async fn resolve_effective_storage_def(
    repo: &Spec010PluginRepo,
    plugin_key: &str,
) -> Option<ConnectorStorageDef> {
    if let Ok(Some(inst)) = repo.get_installation(plugin_key).await
        && let Ok(manifest) = serde_json::from_value::<PluginManifest>(inst.manifest)
        && let Some(st) = manifest.connections.into_iter().find_map(|c| c.storage)
    {
        return Some(st);
    }
    find_builtin_manifest(plugin_key)
        .and_then(|m| m.connections.into_iter().find_map(|c| c.storage))
}

/// Resolve authoritative owner user ID of a connection.
/// In Enterprise space, missing `ownerUserId` fails closed (`None`).
/// In Personal space, missing legacy `ownerUserId` falls back to the caller's user ID.
pub fn effective_connection_owner(
    conn: &PluginConnection,
    caller_user_id: &str,
    space_type: SpaceType,
) -> Option<String> {
    match conn
        .config
        .get("ownerUserId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(owner) => Some(owner.to_owned()),
        None if space_type == SpaceType::Personal => Some(caller_user_id.to_owned()),
        None => None,
    }
}

/// Convert `CoreError` from storage providers into HTTP-accurate `ApiError`, ensuring upstream
/// OAuth expiration uses HTTP `424 Failed Dependency` (`storage_auth_expired`) and NEVER `401`
/// so desktop/web clients do not clear the BotSeat session.
pub fn map_storage_core_error(err: CoreError) -> ApiError {
    if err.code() == "storage_auth_expired" {
        return ApiError::custom(
            StatusCode::FAILED_DEPENDENCY,
            "storage_auth_expired",
            err.message(),
            false,
        );
    }
    if err.code() == "asset_too_large" {
        return ApiError::payload_too_large("asset_too_large", err.message());
    }
    ApiError::from(err)
}

/// Construct a `StorageProvider` for the given connection (built-in Rust provider or external MCP adapter).
pub async fn build_storage_provider(
    state: &AppState,
    conn: &PluginConnection,
    def: &ConnectorStorageDef,
    space_type: SpaceType,
) -> ApiResult<Box<dyn StorageProvider>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let secrets = repo
        .decrypt_connection_secrets(conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));

    // External HTTP MCP storage plugin
    if let Some(endpoint) = conn
        .config
        .get("url")
        .or_else(|| conn.config.get("values").and_then(|v| v.get("MCP_URL")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut headers = BTreeMap::new();
        if let Some(hdrs) = secrets.get("headers").and_then(Value::as_object) {
            for (k, v) in hdrs {
                if let Some(s) = v.as_str() {
                    headers.insert(k.clone(), s.to_owned());
                }
            }
        }
        if let Some(tok) = secrets
            .get("API_TOKEN")
            .or_else(|| secrets.get("access_token"))
            .or_else(|| {
                secrets
                    .get("oauth")
                    .and_then(|o| o.get("accessToken").or_else(|| o.get("access_token")))
            })
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            headers.insert("Authorization".to_owned(), format!("Bearer {tok}"));
        }
        let client = HttpMcpClient::new(endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
            .map_err(|e| ApiError::from(e.to_core_error()))?;
        let allow_priv = conn
            .config
            .get("allowPrivateEndpoint")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return Ok(Box::new(ExternalMcpStorageAdapter::new(
            Arc::new(client),
            def.clone(),
            allow_priv,
        )));
    }

    // External Stdio MCP storage plugin (strictly forbidden in Enterprise space)
    let explicit_cmd = conn
        .config
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_external_stdio_storage = explicit_cmd.is_some_and(|c| c != "botseat-connector")
        || (find_builtin_manifest(&conn.plugin_key).is_none()
            && repo
                .get_installation(&conn.plugin_key)
                .await
                .ok()
                .flatten()
                .and_then(|i| serde_json::from_value::<PluginManifest>(i.manifest).ok())
                .and_then(|m| m.connections.into_iter().next())
                .is_some_and(|c| {
                    c.transport == botseat_plugins::manifest::ConnectorTransport::Stdio
                }));
    if is_external_stdio_storage {
        if space_type == SpaceType::Enterprise {
            return Err(ApiError::forbidden(
                "enterprise_stdio_forbidden",
                "Enterprise space strictly forbids executing local stdio MCP subprocesses on the server",
            ));
        }
        let manifest_opt = repo
            .get_installation(&conn.plugin_key)
            .await
            .ok()
            .flatten()
            .and_then(|i| serde_json::from_value::<PluginManifest>(i.manifest).ok());
        let conn_def = manifest_opt.as_ref().and_then(|m| m.connections.first());
        let plugin_root =
            crate::plugins::resolve_installed_package_root(state, &repo, &conn.plugin_key).await;
        let runtime_env =
            crate::plugins::resolve_plugin_runtime_env(state, manifest_opt.as_ref()).await?;
        if let Some(launch) =
            botseat_plugins::package_cache::resolve_stdio_connector_launch_with_manifest(
                &conn.config,
                conn_def,
                manifest_opt.as_ref(),
                &secrets,
                plugin_root.as_deref(),
                &runtime_env,
            )
            && launch.command != "botseat-connector"
        {
            let client = StdioMcpClient::new(
                launch.command,
                launch.args,
                launch.env,
                DEFAULT_HTTP_MCP_TIMEOUT,
            )
            .with_cwd(launch.cwd);
            return Ok(Box::new(ExternalMcpStorageAdapter::new(
                Arc::new(client),
                def.clone(),
                true,
            )));
        }
    }

    let empty_vals = json!({});
    let values = conn.config.get("values").unwrap_or(&empty_vals);

    // Built-in native Rust storage providers
    match conn.plugin_key.as_str() {
        "webdav-nas" => {
            let base_url = get_str_cfg(values, &secrets, "WEBDAV_BASE_URL").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "WEBDAV_BASE_URL is required for webdav-nas",
                )
            })?;
            let user = get_str_cfg(values, &secrets, "WEBDAV_USERNAME").unwrap_or_default();
            let pass = get_str_cfg(values, &secrets, "WEBDAV_PASSWORD").unwrap_or_default();
            let root_path = get_str_cfg(values, &secrets, "WEBDAV_ROOT_PATH");
            let client = WebDavClient::new_with_root(&base_url, user, pass, root_path.as_deref())?;
            return Ok(Box::new(WebDavStorageProvider::new(client)));
        }
        "google-drive" => {
            let token =
                crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id)
                    .await?;
            let api_base = get_str_cfg(values, &secrets, "GOOGLE_DRIVE_API_BASE");
            let provider = match api_base {
                Some(base) => {
                    validate_storage_api_base_override(&base, conn, space_type).await?;
                    GoogleDriveStorageProvider::with_api_base(base, token)
                }
                None => GoogleDriveStorageProvider::new(token),
            }
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "onedrive" => {
            let token =
                crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id)
                    .await?;
            let api_base = get_str_cfg(values, &secrets, "ONEDRIVE_API_BASE");
            let provider = match api_base {
                Some(base) => {
                    validate_storage_api_base_override(&base, conn, space_type).await?;
                    OneDriveStorageProvider::with_api_base(base, token)
                }
                None => OneDriveStorageProvider::new(token),
            }
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "baidu-netdisk" => {
            let token =
                crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id)
                    .await?;
            let api_base = get_str_cfg(values, &secrets, "BAIDU_API_BASE");
            let upload_base = get_str_cfg(values, &secrets, "BAIDU_UPLOAD_BASE");
            let provider = match (api_base, upload_base) {
                (Some(api), up) => {
                    validate_storage_api_base_override(&api, conn, space_type).await?;
                    let upload = up.unwrap_or_else(|| api.clone());
                    validate_storage_api_base_override(&upload, conn, space_type).await?;
                    BaiduNetdiskStorageProvider::with_bases(api, upload, token)
                }
                _ => BaiduNetdiskStorageProvider::new(token),
            }
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "aliyun-drive" => {
            let token =
                crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id)
                    .await?;
            let api_base = get_str_cfg(values, &secrets, "ALIYUN_DRIVE_API_BASE");
            let provider = match api_base {
                Some(base) => {
                    validate_storage_api_base_override(&base, conn, space_type).await?;
                    AliyunDriveStorageProvider::with_api_base(base, token)
                }
                None => AliyunDriveStorageProvider::new(token),
            }
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "dropbox" => {
            let token =
                crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id)
                    .await?;
            let api_base = get_str_cfg(values, &secrets, "DROPBOX_API_BASE");
            let content_base = get_str_cfg(values, &secrets, "DROPBOX_CONTENT_BASE");
            let provider = match (api_base, content_base) {
                (Some(api), content) => {
                    validate_storage_api_base_override(&api, conn, space_type).await?;
                    let cont = content.unwrap_or_else(|| api.clone());
                    validate_storage_api_base_override(&cont, conn, space_type).await?;
                    DropboxStorageProvider::with_bases(api, cont, token)
                }
                _ => DropboxStorageProvider::new(token),
            }
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "box-drive" => {
            let token =
                crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id)
                    .await?;
            let api_base = get_str_cfg(values, &secrets, "BOX_API_BASE");
            let upload_base = get_str_cfg(values, &secrets, "BOX_UPLOAD_BASE");
            let provider = match (api_base, upload_base) {
                (Some(api), up) => {
                    validate_storage_api_base_override(&api, conn, space_type).await?;
                    let upload = up.unwrap_or_else(|| api.clone());
                    validate_storage_api_base_override(&upload, conn, space_type).await?;
                    BoxStorageProvider::with_bases(api, upload, token)
                }
                _ => BoxStorageProvider::new(token),
            }
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "alist-drive" => {
            let base_url = get_str_cfg(values, &secrets, "ALIST_BASE_URL").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "ALIST_BASE_URL is required for alist-drive",
                )
            })?;
            let token = get_str_cfg(values, &secrets, "ALIST_TOKEN");
            let user = get_str_cfg(values, &secrets, "ALIST_USERNAME");
            let pass = get_str_cfg(values, &secrets, "ALIST_PASSWORD");
            let root_path = get_str_cfg(values, &secrets, "ALIST_ROOT_PATH");
            let provider = AlistStorageProvider::new(
                &base_url,
                user.as_deref(),
                pass.as_deref(),
                token.as_deref(),
                root_path.as_deref(),
            )
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "nextcloud-nas" => {
            let base_url =
                get_str_cfg(values, &secrets, "NEXTCLOUD_BASE_URL").ok_or_else(|| {
                    ApiError::bad_request(
                        "connector_config_missing",
                        "NEXTCLOUD_BASE_URL is required for nextcloud-nas",
                    )
                })?;
            let user = get_str_cfg(values, &secrets, "NEXTCLOUD_USERNAME").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "NEXTCLOUD_USERNAME is required for nextcloud-nas",
                )
            })?;
            let pass = get_str_cfg(values, &secrets, "NEXTCLOUD_APP_PASSWORD").unwrap_or_default();
            let root_path = get_str_cfg(values, &secrets, "NEXTCLOUD_ROOT_PATH");
            let provider =
                NextcloudStorageProvider::new(&base_url, &user, &pass, root_path.as_deref())
                    .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "s3-storage" => {
            let endpoint = get_str_cfg(values, &secrets, "S3_ENDPOINT").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "S3_ENDPOINT is required for s3-storage",
                )
            })?;
            let bucket = get_str_cfg(values, &secrets, "S3_BUCKET").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "S3_BUCKET is required for s3-storage",
                )
            })?;
            let region = get_str_cfg(values, &secrets, "S3_REGION")
                .unwrap_or_else(|| "us-east-1".to_owned());
            let access_key_id =
                get_str_cfg(values, &secrets, "S3_ACCESS_KEY_ID").ok_or_else(|| {
                    ApiError::bad_request(
                        "connector_config_missing",
                        "S3_ACCESS_KEY_ID is required for s3-storage",
                    )
                })?;
            let secret_access_key = get_str_cfg(values, &secrets, "S3_SECRET_ACCESS_KEY")
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "connector_config_missing",
                        "S3_SECRET_ACCESS_KEY is required for s3-storage",
                    )
                })?;
            let prefix = get_str_cfg(values, &secrets, "S3_PREFIX");
            let provider = S3StorageProvider::new(S3ClientConfig {
                endpoint,
                region,
                bucket,
                access_key_id,
                secret_access_key,
                prefix,
            })
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "synology-nas" => {
            let base_url = get_str_cfg(values, &secrets, "SYNOLOGY_BASE_URL").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "SYNOLOGY_BASE_URL is required for synology-nas",
                )
            })?;
            let user = get_str_cfg(values, &secrets, "SYNOLOGY_USERNAME").unwrap_or_default();
            let pass = get_str_cfg(values, &secrets, "SYNOLOGY_PASSWORD").unwrap_or_default();
            let otp = get_str_cfg(values, &secrets, "SYNOLOGY_OTP_CODE");
            let provider = SynologyStorageProvider::new(&base_url, &user, &pass, otp)
                .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "fnos-nas" => {
            let base_url = get_str_cfg(values, &secrets, "FNOS_BASE_URL").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "FNOS_BASE_URL is required for fnos-nas",
                )
            })?;
            let user = get_str_cfg(values, &secrets, "FNOS_USERNAME").unwrap_or_default();
            let pass = get_str_cfg(values, &secrets, "FNOS_PASSWORD").unwrap_or_default();
            let root_path = get_str_cfg(values, &secrets, "FNOS_ROOT_PATH");
            let shares = get_str_cfg(values, &secrets, "FNOS_SHARES");
            let provider = FnosStorageProvider::new(
                &base_url,
                &user,
                &pass,
                root_path.as_deref(),
                shares.as_deref(),
            )
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "smb-nas" => {
            if let Some(mount_root) = get_str_cfg(values, &secrets, "SMB_MOUNT_ROOT") {
                let verified_root = validate_allowed_mount_root(&mount_root, space_type)?;
                let provider = SmbStorageProvider::from_mount_root(
                    verified_root,
                    conn.account_label.clone(),
                    false,
                )
                .map_err(map_storage_core_error)?;
                return Ok(Box::new(provider));
            }
            let host = get_str_cfg(values, &secrets, "SMB_HOST").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "Either SMB_MOUNT_ROOT or SMB_HOST + SMB_SHARE is required for smb-nas",
                )
            })?;
            let share = get_str_cfg(values, &secrets, "SMB_SHARE").ok_or_else(|| {
                ApiError::bad_request("connector_config_missing", "SMB_SHARE is required")
            })?;
            let port = get_str_cfg(values, &secrets, "SMB_PORT")
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(445);
            let username = get_str_cfg(values, &secrets, "SMB_USERNAME").unwrap_or_default();
            let password = get_str_cfg(values, &secrets, "SMB_PASSWORD").unwrap_or_default();
            let domain = get_str_cfg(values, &secrets, "SMB_DOMAIN")
                .unwrap_or_else(|| "WORKGROUP".to_owned());
            let provider = SmbStorageProvider::from_smb2(Smb2ClientConfig {
                host,
                port,
                share,
                username,
                password,
                domain,
            })
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        "nfs-nas" => {
            if let Some(mount_root) = get_str_cfg(values, &secrets, "NFS_MOUNT_ROOT") {
                let verified_root = validate_allowed_mount_root(&mount_root, space_type)?;
                let provider = NfsStorageProvider::from_mount_root(
                    verified_root,
                    conn.account_label.clone(),
                    false,
                )
                .map_err(map_storage_core_error)?;
                return Ok(Box::new(provider));
            }
            let host = get_str_cfg(values, &secrets, "NFS_HOST").ok_or_else(|| {
                ApiError::bad_request(
                    "connector_config_missing",
                    "Either NFS_MOUNT_ROOT or NFS_HOST + NFS_EXPORT is required for nfs-nas",
                )
            })?;
            let export_path = get_str_cfg(values, &secrets, "NFS_EXPORT").ok_or_else(|| {
                ApiError::bad_request("connector_config_missing", "NFS_EXPORT is required")
            })?;
            let nfs_port = get_str_cfg(values, &secrets, "NFS_PORT")
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(2049);
            let mount_port = get_str_cfg(values, &secrets, "NFS_MOUNT_PORT")
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(nfs_port);
            let provider = NfsStorageProvider::from_nfsv3(NfsV3Config {
                host,
                export_path,
                nfs_port,
                mount_port,
                uid: 1000,
                gid: 1000,
            })
            .map_err(map_storage_core_error)?;
            return Ok(Box::new(provider));
        }
        _ => {}
    }

    Err(ApiError::custom(
        StatusCode::NOT_IMPLEMENTED,
        "storage_provider_unavailable",
        format!(
            "Built-in storage provider for plugin '{}' is not yet registered",
            conn.plugin_key
        ),
        false,
    ))
}

fn get_str_cfg(values: &Value, secrets: &Value, key: &str) -> Option<String> {
    values
        .get(key)
        .or_else(|| secrets.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

async fn validate_storage_api_base_override(
    raw_url: &str,
    conn: &PluginConnection,
    space_type: SpaceType,
) -> ApiResult<()> {
    let allow_priv = space_type == SpaceType::Personal
        && conn
            .config
            .get("allowPrivateEndpoint")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    validate_ssrf_safe_url_with_dns(raw_url, allow_priv).await?;
    Ok(())
}

fn validate_allowed_mount_root(
    raw_root: &str,
    space_type: SpaceType,
) -> ApiResult<std::path::PathBuf> {
    if space_type == SpaceType::Enterprise {
        return Err(ApiError::forbidden(
            "enterprise_mount_root_forbidden",
            "Server-local SMB_MOUNT_ROOT / NFS_MOUNT_ROOT is forbidden in Enterprise space; use SMB2/NFSv3 network transport or Host Bridge",
        ));
    }
    let allowlist_raw = std::env::var("BOTSEAT_ALLOWED_STORAGE_MOUNT_ROOTS").unwrap_or_default();
    let allowed_roots: Vec<std::path::PathBuf> = allowlist_raw
        .split([':', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect();
    if allowed_roots.is_empty() {
        return Err(ApiError::forbidden(
            "storage_mount_root_not_allowed",
            "Server-local mount roots require configuring BOTSEAT_ALLOWED_STORAGE_MOUNT_ROOTS allowlist",
        ));
    }
    let canon = std::fs::canonicalize(raw_root).map_err(|_| {
        ApiError::forbidden(
            "storage_mount_root_not_allowed",
            "Configured mount root does not exist or is not accessible",
        )
    })?;
    if !canon.is_dir() {
        return Err(ApiError::bad_request(
            "storage_mount_root_invalid",
            "Configured mount root must be a directory",
        ));
    }
    if !allowed_roots.iter().any(|base| canon.starts_with(base)) {
        return Err(ApiError::forbidden(
            "storage_mount_root_not_allowed",
            "Configured mount root is outside BOTSEAT_ALLOWED_STORAGE_MOUNT_ROOTS",
        ));
    }
    Ok(canon)
}

/// Probe real upstream connectivity for built-in storage connections (`connect` / `test`).
pub async fn probe_storage_connection(
    state: &AppState,
    conn: &PluginConnection,
    space_type: SpaceType,
) -> ApiResult<()> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let Some(def) = resolve_effective_storage_def(&repo, &conn.plugin_key).await else {
        return Ok(());
    };
    if conn.plugin_key == "webdav-nas" {
        let empty_vals = json!({});
        let values = conn.config.get("values").unwrap_or(&empty_vals);
        let secrets = repo
            .decrypt_connection_secrets(conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        let base_url = get_str_cfg(values, &secrets, "WEBDAV_BASE_URL").ok_or_else(|| {
            ApiError::bad_request(
                "connector_config_missing",
                "WEBDAV_BASE_URL is required for webdav-nas",
            )
        })?;
        let user = get_str_cfg(values, &secrets, "WEBDAV_USERNAME").unwrap_or_default();
        let pass = get_str_cfg(values, &secrets, "WEBDAV_PASSWORD").unwrap_or_default();
        let root_path = get_str_cfg(values, &secrets, "WEBDAV_ROOT_PATH");
        let client = WebDavClient::new_with_root(&base_url, user, pass, root_path.as_deref())?;
        client.probe_root().await.map_err(map_storage_core_error)?;
        return Ok(());
    }
    let provider = build_storage_provider(state, conn, &def, space_type).await?;
    provider
        .list_roots()
        .await
        .map_err(map_storage_core_error)?;
    Ok(())
}

/// Stream any `StorageFileTransferSource` into `AssetStore` while enforcing `max_bytes_override`
/// and preserving the selected display `file_name` even when SHA-256 deduplication hits an older asset.
pub async fn stream_transfer_source_to_asset_store(
    state: &AppState,
    source: StorageFileTransferSource,
    preferred_file_name: Option<&str>,
    max_bytes_override: u64,
    allow_private_download_url: bool,
) -> ApiResult<AssetMetadataView> {
    let (mut meta, chosen_name) = match source {
        StorageFileTransferSource::ByteStream {
            stream: raw_stream,
            content_length,
            mime_type,
            file_name,
        } => {
            if let Some(len) = content_length
                && len > max_bytes_override
            {
                return Err(ApiError::payload_too_large(
                    "asset_too_large",
                    format!("Remote file size {len} exceeds limit of {max_bytes_override} bytes"),
                ));
            }
            let mime = mime_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("application/octet-stream");
            let chosen = preferred_file_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or(file_name);
            let bounded = bounded_byte_stream(raw_stream, max_bytes_override);
            let meta = state
                .assets
                .store_stream(&state.pool, bounded, mime, chosen.as_deref())
                .await
                .map_err(remap_bounded_size_error)?;
            (meta, chosen)
        }
        StorageFileTransferSource::DownloadUrl {
            url,
            headers,
            content_length,
            mime_type,
            file_name,
        } => {
            if let Some(len) = content_length
                && len > max_bytes_override
            {
                return Err(ApiError::payload_too_large(
                    "asset_too_large",
                    format!("Remote file size {len} exceeds limit of {max_bytes_override} bytes"),
                ));
            }
            // Validate DNS + SSRF; NEVER log `url` (may contain presigned credentials)
            let (validated, _) =
                validate_ssrf_safe_url_with_dns(&url, allow_private_download_url).await?;
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| {
                    ApiError::unavailable(
                        "storage_upstream_error",
                        "Failed creating streaming download client",
                    )
                })?;
            let mut req_builder = client.get(validated);
            for (k, v) in headers {
                req_builder = req_builder.header(k, v);
            }
            let resp = req_builder.send().await.map_err(|_| {
                ApiError::unavailable(
                    "storage_upstream_error",
                    "Failed streaming file from upstream storage download URL",
                )
            })?;
            let status = resp.status();
            if status == StatusCode::UNAUTHORIZED {
                return Err(ApiError::custom(
                    StatusCode::FAILED_DEPENDENCY,
                    "storage_auth_expired",
                    "Upstream storage rejected download authorization",
                    false,
                ));
            }
            if !status.is_success() {
                return Err(ApiError::unavailable(
                    "storage_upstream_error",
                    format!("Upstream storage download failed with HTTP {status}"),
                ));
            }
            if let Some(len) = resp.content_length()
                && len > max_bytes_override
            {
                return Err(ApiError::payload_too_large(
                    "asset_too_large",
                    format!("Remote file size {len} exceeds limit of {max_bytes_override} bytes"),
                ));
            }
            let resp_mime = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(';').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let mime = mime_type
                .or(resp_mime)
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            let chosen = preferred_file_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or(file_name);

            let byte_stream = Box::pin(resp.bytes_stream().map(|r| {
                r.map_err(|_| {
                    CoreError::unavailable(
                        "storage_upstream_error",
                        "Upstream download stream interrupted",
                    )
                })
            }));
            let bounded = bounded_byte_stream(byte_stream, max_bytes_override);
            let meta = state
                .assets
                .store_stream(&state.pool, bounded, &mime, chosen.as_deref())
                .await
                .map_err(remap_bounded_size_error)?;
            (meta, chosen)
        }
        StorageFileTransferSource::InlineBytes {
            bytes,
            mime_type,
            file_name,
        } => {
            if bytes.len() as u64 > max_bytes_override {
                return Err(ApiError::payload_too_large(
                    "asset_too_large",
                    format!(
                        "Remote file size {} exceeds limit of {max_bytes_override} bytes",
                        bytes.len()
                    ),
                ));
            }
            let mime = mime_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("application/octet-stream");
            let chosen = preferred_file_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or(file_name);
            let single = stream::iter(vec![Ok::<Bytes, String>(Bytes::from(bytes))]);
            let meta = state
                .assets
                .store_stream(&state.pool, single, mime, chosen.as_deref())
                .await?;
            (meta, chosen)
        }
    };

    // Always preserve the selected display file name even on content-addressed deduplication hits
    if let Some(name) = chosen_name {
        meta.file_name = Some(name);
    }
    Ok(meta)
}

fn bounded_byte_stream(
    inner: botseat_plugins::storage::StorageByteStream,
    max_bytes: u64,
) -> impl futures_util::Stream<Item = Result<Bytes, String>> + Unpin {
    let mut seen: u64 = 0;
    Box::pin(inner.map(move |item| match item {
        Ok(chunk) => {
            seen = seen.saturating_add(chunk.len() as u64);
            if seen > max_bytes {
                Err(format!("__ASSET_TOO_LARGE__:{max_bytes}"))
            } else {
                Ok(chunk)
            }
        }
        Err(e) => Err(e.message().to_owned()),
    }))
}

fn remap_bounded_size_error(err: ApiError) -> ApiError {
    if let ApiError::Core(ref c) = err
        && let Some(pos) = c.message().find("__ASSET_TOO_LARGE__:")
    {
        let limit = &c.message()[pos + "__ASSET_TOO_LARGE__:".len()..];
        return ApiError::payload_too_large(
            "asset_too_large",
            format!("Remote file exceeds maximum allowed size of {limit} bytes"),
        );
    }
    err
}

/// Request context for `execute_bot_storage_tool` shared across Worker internal calls,
/// personal HTTP `/api/plugin-connections/{id}/invoke`, and enterprise `/api/plugins/{plugin_key}/invoke`.
pub struct BotStorageToolCall<'a> {
    pub auth_user_id: &'a str,
    pub space_type: SpaceType,
    pub enterprise_id: Option<String>,
    pub connection_id: Uuid,
    pub tool_name: &'a str,
    pub arguments: &'a Value,
    pub call_id: &'a str,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub claimed_research_readonly: bool,
    /// Set true ONLY when immediately executing a storage write after owner approval has been atomically consumed.
    pub approval_already_consumed: bool,
}

fn deny_storage(reason_code: StorageDenyReason, message: impl Into<String>) -> ApiError {
    ApiError::forbidden("storage_access_denied", message).with_details(json!({
        "reasonCode": reason_code.as_str(),
    }))
}

/// Single authoritative enforcement & execution entrypoint for all Bot storage tool invocations.
pub async fn execute_bot_storage_tool(
    state: &AppState,
    req: BotStorageToolCall<'_>,
) -> ApiResult<Value> {
    let started = Instant::now();
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo
        .get_connection(req.connection_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "plugin_connection_unavailable",
                "Plugin connection not found",
            )
        })?;

    if let Some(owner) = conn.config.get("ownerUserId").and_then(Value::as_str)
        && !owner.is_empty()
        && owner != req.auth_user_id
    {
        return Err(ApiError::forbidden(
            "connection_owner_forbidden",
            "Plugin connection belongs to another user",
        ));
    }
    let policy_req = PluginPolicyRequest::new(
        req.space_type,
        req.enterprise_id.clone(),
        req.auth_user_id.to_owned(),
        Some(conn.plugin_key.clone()),
        PluginPolicyAction::InvokeTool,
    );
    state.plugins.policy_hook.authorize(&policy_req)?;

    if conn.status != PluginConnectionStatus::Ready {
        return Err(ApiError::conflict(
            "plugin_connection_not_ready",
            format!(
                "Connection '{}' is not ready (status: {})",
                conn.account_label, conn.status
            ),
        ));
    }

    let storage_def = resolve_effective_storage_def(&repo, &conn.plugin_key)
        .await
        .ok_or_else(|| {
            ApiError::bad_request(
                "storage_not_supported",
                format!(
                    "Plugin '{}' does not declare storage capabilities",
                    conn.plugin_key
                ),
            )
        })?;
    let caps = storage_def.effective_capabilities();

    // 1. Authoritative Bot & run context verification (never blindly trust caller claims!)
    let bot_id = req.bot_id.ok_or_else(|| {
        audit_storage_decision(
            conn.id,
            None,
            req.tool_name,
            "deny",
            StorageDenyReason::MissingBotContext.as_str(),
            started,
        );
        deny_storage(
            StorageDenyReason::MissingBotContext,
            "Storage bot tool invocations require an authoritative botId",
        )
    })?;

    let mut effective_research_readonly = req.claimed_research_readonly;
    let mut effective_channel_id: Option<Uuid> = None;
    if let Some(run_id) = req.run_id {
        let runtime_repo = RuntimeRepo::new(state.pool.clone());
        let auth_run = runtime_repo
            .get_authoritative_run_context(run_id)
            .await?
            .ok_or_else(|| {
                deny_storage(
                    StorageDenyReason::MissingBotContext,
                    "Referenced runId does not exist",
                )
            })?;
        if auth_run.bot_id != bot_id {
            return Err(deny_storage(
                StorageDenyReason::OwnershipMismatch,
                "runId does not belong to botId",
            ));
        }
        effective_channel_id = auth_run.channel_id;
        if auth_run.is_subagent
            && auth_run
                .subagent_type
                .as_deref()
                .is_some_and(|st| st.eq_ignore_ascii_case("research_readonly"))
        {
            effective_research_readonly = true;
        }
    }

    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let bot = bot_repo
        .get_bot(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Target bot not found"))?;

    // 2. Canonicalize tool name (maps both `storage_*` and legacy `webdav_*`)
    let canonical_tool = canonical_storage_tool_name(req.tool_name).ok_or_else(|| {
        deny_storage(
            StorageDenyReason::PermissionDenied,
            format!("Unsupported storage tool '{}'", req.tool_name),
        )
    })?;

    // 3. Load live grant from PG17 (default deny when absent)
    let grant = repo.get_storage_bot_grant(conn.id, bot_id).await?;
    let conn_owner = effective_connection_owner(&conn, req.auth_user_id, req.space_type);

    // Build provider only after grant exists so unauthorized bots trigger zero upstream I/O
    let Some(ref active_grant) = grant else {
        audit_storage_decision(
            conn.id,
            Some(bot_id),
            canonical_tool,
            "deny",
            StorageDenyReason::BotNotGranted.as_str(),
            started,
        );
        return Err(deny_storage(
            StorageDenyReason::BotNotGranted,
            "Bot is not authorized to access this storage connection (default deny)",
        ));
    };

    let (operation, mut primary_target, mut secondary_target) =
        extract_operation_and_targets(canonical_tool, req.arguments)?;

    // Quick pre-check before building provider / resolving ancestors (ownership, readonly, atomic perm)
    let pre_check_req = StorageAccessRequest {
        connection_owner_user_id: conn_owner.as_deref(),
        bot_owner_user_id: &bot.owner_user_id,
        operation,
        target: &primary_target,
        secondary_target: secondary_target.as_ref(),
        is_research_readonly: effective_research_readonly,
        scoped_directory_grant_supported: caps.scoped_directory_grant,
    };
    // If grant has no scopes, we can decide completely right now without any ancestor lookup!
    let provider_opt: Option<Box<dyn StorageProvider>> = if active_grant.allowed_scopes.is_empty() {
        match evaluate_storage_bot_access(Some(active_grant), &pre_check_req) {
            StorageAccessDecision::Deny {
                reason_code,
                message,
            } => {
                audit_storage_decision(
                    conn.id,
                    Some(bot_id),
                    canonical_tool,
                    "deny",
                    reason_code.as_str(),
                    started,
                );
                return Err(deny_storage(reason_code, message));
            }
            StorageAccessDecision::RequireApproval | StorageAccessDecision::Allow => None,
        }
    } else {
        // When scopes are configured, check non-scope denials first before upstream ancestor lookup
        if !caps.scoped_directory_grant {
            audit_storage_decision(
                conn.id,
                Some(bot_id),
                canonical_tool,
                "deny",
                StorageDenyReason::ScopeNotAllowed.as_str(),
                started,
            );
            return Err(deny_storage(
                StorageDenyReason::ScopeNotAllowed,
                "Storage provider cannot verify directory scope boundaries",
            ));
        }
        None
    };

    // Instantiate provider when needed (for ancestor resolution and/or real execution)
    let _ = provider_opt;
    let provider = build_storage_provider(state, &conn, &storage_def, req.space_type).await?;

    // Resolve ancestors ONLY when grant has non-empty allowed_scopes AND target lacks verified path
    if !active_grant.allowed_scopes.is_empty() {
        enrich_target_ancestors(provider.as_ref(), &mut primary_target).await;
        if let Some(ref mut sec) = secondary_target {
            enrich_target_ancestors(provider.as_ref(), sec).await;
        }
    }

    // Check read-only root metadata if multi-root
    if operation.is_mutating()
        && let Ok(roots) = provider.list_roots().await
    {
        let p_root = primary_target
            .root_id
            .as_deref()
            .unwrap_or(DEFAULT_STORAGE_ROOT_ID);
        if roots.iter().any(|r| r.id == p_root && r.read_only) {
            primary_target.read_only_root = true;
        }
        if let Some(ref mut sec) = secondary_target {
            let s_root = sec.root_id.as_deref().unwrap_or(DEFAULT_STORAGE_ROOT_ID);
            if roots.iter().any(|r| r.id == s_root && r.read_only) {
                sec.read_only_root = true;
            }
        }
    }

    // Final authoritative default-deny evaluation
    let final_req = StorageAccessRequest {
        connection_owner_user_id: conn_owner.as_deref(),
        bot_owner_user_id: &bot.owner_user_id,
        operation,
        target: &primary_target,
        secondary_target: secondary_target.as_ref(),
        is_research_readonly: effective_research_readonly,
        scoped_directory_grant_supported: caps.scoped_directory_grant,
    };

    match evaluate_storage_bot_access(Some(active_grant), &final_req) {
        StorageAccessDecision::Deny {
            reason_code,
            message,
        } => {
            audit_storage_decision(
                conn.id,
                Some(bot_id),
                canonical_tool,
                "deny",
                reason_code.as_str(),
                started,
            );
            return Err(deny_storage(reason_code, message));
        }
        StorageAccessDecision::RequireApproval if !req.approval_already_consumed => {
            let args_hash = sha256_hex_bytes(canonical_json_string(req.arguments).as_bytes());
            if let Err(err) = repo.expire_overdue_approvals().await {
                tracing::warn!(error = %err, "Failed expiring overdue storage approvals");
            }
            let consumed = repo
                .consume_storage_bot_write_approval(
                    req.auth_user_id,
                    bot_id,
                    req.call_id,
                    conn.id,
                    canonical_tool,
                    &args_hash,
                )
                .await?;

            if consumed.is_none() {
                if let Some(existing) = repo.get_approval_by_source_call_id(req.call_id).await? {
                    if existing.owner_user_id != req.auth_user_id {
                        return Err(ApiError::forbidden(
                            "approval_owner_forbidden",
                            "Storage write approval belongs to another user",
                        ));
                    }
                    match existing.status {
                        ApprovalStatus::Consumed => {
                            return Err(ApiError::forbidden(
                                "approval_already_consumed",
                                "Storage write approval was already consumed",
                            ));
                        }
                        ApprovalStatus::Denied => {
                            return Err(ApiError::forbidden(
                                "approval_denied",
                                "Storage write approval was denied by owner",
                            ));
                        }
                        ApprovalStatus::Expired => {
                            return Err(ApiError::forbidden(
                                "approval_expired",
                                "Storage write approval has expired",
                            ));
                        }
                        ApprovalStatus::Approved => {
                            return Err(ApiError::forbidden(
                                "approval_payload_mismatch",
                                "Approved callId does not match bot, connection, tool, or arguments",
                            ));
                        }
                        ApprovalStatus::Pending
                        | ApprovalStatus::ApprovalPending
                        | ApprovalStatus::VerificationPending => {
                            return Ok(json!({
                                "status": "approval_required",
                                "approvalId": existing.id,
                                "channelId": existing.channel_id,
                                "messageId": existing.message_id,
                                "reason": "Storage write/delete operation requires owner approval",
                            }));
                        }
                    }
                }

                let now = Utc::now();
                let approval_id = new_uuid_v7();
                let is_destructive = matches!(
                    operation,
                    StorageOperation::Delete
                        | StorageOperation::Move
                        | StorageOperation::Write { overwrite: true }
                );
                let summary = format_storage_approval_summary(
                    &conn.account_label,
                    canonical_tool,
                    req.arguments,
                );
                let (run_origin_cid, run_subagent_id, run_task_id, run_task_gen) =
                    crate::plugins::drafts_and_bitwarden::resolve_run_approval_context(
                        &state.pool,
                        req.run_id,
                    )
                    .await;
                let approval = ApprovalRequest {
                    id: approval_id,
                    kind: ApprovalKind::HostAction,
                    owner_user_id: req.auth_user_id.to_owned(),
                    bot_id: Some(bot_id),
                    run_id: req.run_id,
                    channel_id: None,
                    message_id: None,
                    source_call_id: Some(req.call_id.to_owned()),
                    status: ApprovalStatus::ApprovalPending,
                    policy_version: Some(1),
                    read_lease_digest: None,
                    request_payload: json!({
                        "approvalType": "storage_bot_write",
                        "connectionId": conn.id.to_string(),
                        "botId": bot_id.to_string(),
                        "pluginKey": conn.plugin_key,
                        "accountLabel": conn.account_label,
                        "toolId": format!("{}:{canonical_tool}", conn.plugin_key),
                        "toolName": canonical_tool,
                        "argsHash": args_hash,
                        "isDestructive": is_destructive,
                        "summary": summary,
                        "arguments": req.arguments,
                        "originChannelId": run_origin_cid.map(|id| id.to_string()),
                        "subagentId": run_subagent_id.map(|id| id.to_string()),
                        "taskId": run_task_id.map(|id| id.to_string()),
                        "generation": run_task_gen,
                    }),
                    decision_payload: None,
                    expires_at: Some(now + Duration::minutes(15)),
                    decided_at: None,
                    consumed_at: None,
                    created_at: now,
                    updated_at: now,
                };
                let (mut saved, _) = repo.insert_or_get_approval(&approval).await?;

                if saved.channel_id.is_none() {
                    let channel_id =
                        resolve_owner_bot_dm_channel(state, bot_id, run_origin_cid).await?;
                    let msg_id = new_uuid_v7();
                    let card_meta = json!({
                        "cardType": "plugin-tool-write",
                        "cardState": "pending",
                        "approvalType": "storage_bot_write",
                        "ownerUserId": req.auth_user_id,
                        "approvalId": saved.id,
                        "connectionId": conn.id,
                        "botId": bot_id,
                        "pluginKey": conn.plugin_key,
                        "accountLabel": conn.account_label,
                        "toolId": format!("{}:{canonical_tool}", conn.plugin_key),
                        "toolName": canonical_tool,
                        "isDestructive": is_destructive,
                        "summary": summary,
                    });
                    sqlx::query(
                        r#"
                        INSERT INTO channel_messages (
                            id, channel_id, sender_kind, sender_bot_id, conversation_source,
                            content, message_status, metadata, created_at, updated_at
                        )
                        VALUES ($1, $2, $3, $4, 'channel', $5, $6, $7, $8, $8)
                        "#,
                    )
                    .bind(msg_id)
                    .bind(channel_id)
                    .bind(MessageSenderKind::Agent.as_str())
                    .bind(bot_id)
                    .bind(&summary)
                    .bind(MessageStatus::Completed.as_str())
                    .bind(&card_meta)
                    .bind(now)
                    .execute(&state.pool)
                    .await?;
                    repo.link_approval_channel_message(saved.id, channel_id, msg_id)
                        .await?;
                    saved.channel_id = Some(channel_id);
                    saved.message_id = Some(msg_id);
                }

                audit_storage_decision(
                    conn.id,
                    Some(bot_id),
                    canonical_tool,
                    "require_approval",
                    "write_approval_required",
                    started,
                );
                return Ok(json!({
                    "status": "approval_required",
                    "approvalId": saved.id,
                    "channelId": saved.channel_id,
                    "messageId": saved.message_id,
                    "reason": "Storage write/delete operation requires owner approval",
                }));
            }
        }
        StorageAccessDecision::RequireApproval | StorageAccessDecision::Allow => {}
    }

    // Record idempotent invocation
    let now = Utc::now();
    let inv = PluginInvocation {
        id: new_uuid_v7(),
        call_id: req.call_id.to_owned(),
        connection_id: Some(conn.id),
        bot_id: Some(bot_id),
        run_id: req.run_id,
        tool_name: canonical_tool.to_owned(),
        status: PluginInvocationStatus::Running,
        duration_ms: None,
        error: None,
        created_at: now,
        completed_at: None,
    };
    let (existing_inv, created_new) = repo.begin_invocation(&inv).await?;
    if !created_new {
        if existing_inv.tool_name != canonical_tool || existing_inv.connection_id != Some(conn.id) {
            return Err(ApiError::conflict(
                "plugin_call_conflict",
                format!(
                    "callId '{}' was already used for a different tool",
                    req.call_id
                ),
            ));
        }
        return Ok(json!({
            "idempotentReplay": true,
            "invocation": existing_inv,
        }));
    }

    let exec_result = dispatch_provider_for_bot(
        state,
        provider.as_ref(),
        &conn,
        &bot.owner_user_id,
        bot_id,
        effective_channel_id,
        active_grant,
        &caps,
        &primary_target,
        canonical_tool,
        req.arguments,
    )
    .await;

    let elapsed_ms = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
    match exec_result {
        Ok(val) => {
            let finished = repo
                .finish_invocation(
                    req.call_id,
                    PluginInvocationStatus::Completed,
                    elapsed_ms,
                    None,
                )
                .await?;
            audit_storage_decision(
                conn.id,
                Some(bot_id),
                canonical_tool,
                "allow",
                "ok",
                started,
            );
            Ok(json!({ "result": val, "invocation": finished }))
        }
        Err(err) => {
            let _ = repo
                .finish_invocation(
                    req.call_id,
                    PluginInvocationStatus::Failed,
                    elapsed_ms,
                    Some("storage_execution_failed"),
                )
                .await;
            audit_storage_decision(
                conn.id,
                Some(bot_id),
                canonical_tool,
                "error",
                "execution_failed",
                started,
            );
            Err(err)
        }
    }
}

/// Handle `POST /api/approvals/{id}/approve` for `storage_bot_write` approvals:
/// 1. Re-validates live grant (fails closed if owner revoked access since card creation);
/// 2. Atomically consumes the approval bound to `(owner, bot_id)`;
/// 3. If `always_allow_for_bot` is ticked, updates ONLY `(connection_id, bot_id).require_write_approval = false` (NEVER global);
/// 4. Immediately executes the approved storage operation and updates the card metadata.
pub async fn execute_approved_storage_bot_write(
    state: &AppState,
    auth: &AuthContext,
    approval: &ApprovalRequest,
    always_allow_for_bot: bool,
) -> ApiResult<Value> {
    let payload = &approval.request_payload;
    let conn_id = payload
        .get("connectionId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| {
            ApiError::bad_request(
                "invalid_approval_payload",
                "Missing connectionId in approval",
            )
        })?;
    let bot_id = approval
        .bot_id
        .or_else(|| {
            payload
                .get("botId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .ok_or_else(|| {
            ApiError::bad_request("invalid_approval_payload", "Missing botId in approval")
        })?;
    let tool_name = payload
        .get("toolName")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ApiError::bad_request("invalid_approval_payload", "Missing toolName in approval")
        })?;
    let arguments = payload
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let repo = Spec010PluginRepo::new(state.pool.clone());

    // Re-check live grant before consuming/executing so revoked grants can NEVER run
    let grant = repo.get_storage_bot_grant(conn_id, bot_id).await?;
    if grant.as_ref().is_none_or(StorageBotGrant::is_empty) {
        return Err(deny_storage(
            StorageDenyReason::BotNotGranted,
            "Bot storage authorization was revoked before approval execution",
        ));
    }

    let consumed = repo
        .consume_storage_bot_write_approval_by_id(approval.id, &auth.user_id, bot_id)
        .await?
        .ok_or_else(|| {
            ApiError::conflict(
                "approval_already_consumed",
                "Storage write approval could not be consumed (already used or expired)",
            )
        })?;

    if always_allow_for_bot {
        let _ = repo
            .set_storage_bot_write_approval(conn_id, bot_id, false)
            .await?;
    }

    let call_id = consumed
        .source_call_id
        .clone()
        .unwrap_or_else(|| format!("appr-exec-{}", consumed.id));
    let exec_res = execute_bot_storage_tool(
        state,
        BotStorageToolCall {
            auth_user_id: &auth.user_id,
            space_type: auth.space_type,
            enterprise_id: auth.enterprise_id.clone(),
            connection_id: conn_id,
            tool_name,
            arguments: &arguments,
            call_id: &call_id,
            bot_id: Some(bot_id),
            run_id: consumed.run_id,
            claimed_research_readonly: false,
            approval_already_consumed: true,
        },
    )
    .await;

    let card_state = if exec_res.is_ok() {
        if always_allow_for_bot {
            "approved_always"
        } else {
            "approved_once"
        }
    } else {
        "failed"
    };

    if let Some(msg_id) = consumed.message_id {
        let _ = sqlx::query(
            r#"
            UPDATE channel_messages
            SET metadata = jsonb_set(metadata, '{cardState}', to_jsonb($2::text), true),
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(msg_id)
        .bind(card_state)
        .execute(&state.pool)
        .await;
    }

    exec_res
}

async fn enrich_target_ancestors(provider: &dyn StorageProvider, target: &mut StorageTargetRef) {
    let Some(ref item_id) = target.item_id else {
        return;
    };
    // For opaque non-path IDs, ALWAYS consult the authoritative upstream provider for ancestors/path
    // (never trust any caller-supplied path hint when an opaque ID is present).
    if item_id.starts_with('/') {
        if target.path.is_none()
            && let Ok(norm) = normalize_storage_relative_path(item_id)
        {
            target.path = Some(norm);
        }
        return;
    }
    if let Ok(anc) = provider
        .resolve_ancestors(target.root_id.as_deref(), item_id)
        .await
    {
        if !anc.root_id.is_empty() {
            target.root_id = Some(anc.root_id);
        }
        target.path = anc.path;
        target.ancestor_folder_ids = anc.ancestor_folder_ids;
    }
}

fn reject_conflicting_dual_target(
    primary_label: &str,
    primary_val: Option<&str>,
    path_label: &str,
    path_val: Option<&str>,
) -> ApiResult<()> {
    if let (Some(a), Some(b)) = (primary_val, path_val)
        && a != b
    {
        return Err(ApiError::bad_request(
            "invalid_tool_args",
            format!(
                "Conflicting '{primary_label}' and '{path_label}' arguments; specify only one target"
            ),
        ));
    }
    Ok(())
}

fn split_storage_path_parent_and_name(raw_path: &str) -> ApiResult<(String, String, String)> {
    let norm = normalize_storage_relative_path(raw_path)?;
    if norm == "/" {
        return Err(ApiError::bad_request(
            "invalid_tool_args",
            "Target path must include a file or directory name",
        ));
    }
    let idx = norm.rfind('/').unwrap_or(0);
    let parent = if idx == 0 {
        "/".to_owned()
    } else {
        norm[..idx].to_owned()
    };
    let name = norm[idx + 1..].to_owned();
    if name.is_empty() || name == "." || name == ".." {
        return Err(ApiError::bad_request(
            "invalid_tool_args",
            "Target name is invalid",
        ));
    }
    Ok((parent, name, norm))
}

fn resolve_write_parent_and_name(args: &Value) -> ApiResult<(String, String, Option<String>)> {
    let raw_parent = args
        .get("parentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_name = args
        .get("fileName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if raw_parent.is_some() && raw_path.is_some() {
        return Err(ApiError::bad_request(
            "invalid_tool_args",
            "Cannot pass both 'parentId' and 'path' to storage_write; specify either 'path' or 'parentId' + 'fileName'",
        ));
    }

    if let Some(p) = raw_path {
        if let Some(name) = raw_name {
            if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
                return Err(ApiError::bad_request(
                    "invalid_tool_args",
                    "storage_write fileName must be a single path segment",
                ));
            }
            let norm_parent = normalize_storage_relative_path(p)?;
            let full = if norm_parent == "/" {
                format!("/{name}")
            } else {
                format!("{norm_parent}/{name}")
            };
            return Ok((norm_parent, name.to_owned(), Some(full)));
        }
        let (parent, name, full) = split_storage_path_parent_and_name(p)?;
        return Ok((parent, name, Some(full)));
    }

    let name = raw_name.ok_or_else(|| {
        ApiError::bad_request(
            "invalid_tool_args",
            "storage_write requires fileName or path",
        )
    })?;
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(ApiError::bad_request(
            "invalid_tool_args",
            "storage_write fileName must be a single path segment",
        ));
    }
    let parent = raw_parent.unwrap_or("/");
    if parent.starts_with('/') {
        let norm_parent = normalize_storage_relative_path(parent)?;
        let full = if norm_parent == "/" {
            format!("/{name}")
        } else {
            format!("{norm_parent}/{name}")
        };
        Ok((norm_parent, name.to_owned(), Some(full)))
    } else {
        Ok((parent.to_owned(), name.to_owned(), None))
    }
}

fn resolve_mkdir_parent_and_name(args: &Value) -> ApiResult<(String, String, Option<String>)> {
    let raw_parent = args
        .get("parentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_name = args
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if raw_parent.is_some() && raw_path.is_some() {
        return Err(ApiError::bad_request(
            "invalid_tool_args",
            "Cannot pass both 'parentId' and 'path' to storage_mkdir",
        ));
    }

    if let Some(p) = raw_path {
        if let Some(name) = raw_name {
            if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
                return Err(ApiError::bad_request(
                    "invalid_tool_args",
                    "storage_mkdir name must be a single path segment",
                ));
            }
            let norm_parent = normalize_storage_relative_path(p)?;
            let full = if norm_parent == "/" {
                format!("/{name}")
            } else {
                format!("{norm_parent}/{name}")
            };
            return Ok((norm_parent, name.to_owned(), Some(full)));
        }
        let (parent, name, full) = split_storage_path_parent_and_name(p)?;
        return Ok((parent, name, Some(full)));
    }

    let name = raw_name.ok_or_else(|| {
        ApiError::bad_request("invalid_tool_args", "storage_mkdir requires name or path")
    })?;
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(ApiError::bad_request(
            "invalid_tool_args",
            "storage_mkdir name must be a single path segment",
        ));
    }
    let parent = raw_parent.unwrap_or("/");
    if parent.starts_with('/') {
        let norm_parent = normalize_storage_relative_path(parent)?;
        let full = if norm_parent == "/" {
            format!("/{name}")
        } else {
            format!("{norm_parent}/{name}")
        };
        Ok((norm_parent, name.to_owned(), Some(full)))
    } else {
        Ok((parent.to_owned(), name.to_owned(), None))
    }
}

fn extract_operation_and_targets(
    canonical_tool: &str,
    args: &Value,
) -> ApiResult<(StorageOperation, StorageTargetRef, Option<StorageTargetRef>)> {
    let root_id = args
        .get("rootId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    match canonical_tool {
        STORAGE_TOOL_LIST => {
            let explicit_parent = args
                .get("parentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            reject_conflicting_dual_target(
                "parentId",
                explicit_parent,
                "path",
                raw_path.as_deref(),
            )?;
            let parent_id = explicit_parent
                .map(str::to_owned)
                .or_else(|| raw_path.clone());
            let path = parent_id
                .as_deref()
                .filter(|p| p.starts_with('/'))
                .map(normalize_storage_relative_path)
                .transpose()?;
            Ok((
                StorageOperation::List,
                StorageTargetRef {
                    root_id,
                    item_id: parent_id,
                    path,
                    ancestor_folder_ids: Vec::new(),
                    read_only_root: false,
                },
                None,
            ))
        }
        STORAGE_TOOL_SEARCH => Ok((
            StorageOperation::Search,
            StorageTargetRef {
                root_id,
                item_id: None,
                path: raw_path
                    .map(|p| normalize_storage_relative_path(&p))
                    .transpose()?,
                ancestor_folder_ids: Vec::new(),
                read_only_root: false,
            },
            None,
        )),
        STORAGE_TOOL_READ => {
            let explicit_item = args
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            reject_conflicting_dual_target("itemId", explicit_item, "path", raw_path.as_deref())?;
            let item_id = explicit_item
                .map(str::to_owned)
                .or_else(|| raw_path.clone())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_tool_args",
                        "storage_read requires itemId or path",
                    )
                })?;
            let path = if item_id.starts_with('/') {
                Some(normalize_storage_relative_path(&item_id)?)
            } else {
                None
            };
            Ok((
                StorageOperation::Read,
                StorageTargetRef {
                    root_id,
                    item_id: Some(item_id),
                    path,
                    ancestor_folder_ids: Vec::new(),
                    read_only_root: false,
                },
                None,
            ))
        }
        STORAGE_TOOL_WRITE => {
            let overwrite = args
                .get("overwrite")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (parent_id, _file_name, full_path) = resolve_write_parent_and_name(args)?;
            Ok((
                StorageOperation::Write { overwrite },
                StorageTargetRef {
                    root_id,
                    item_id: Some(parent_id),
                    path: full_path,
                    ancestor_folder_ids: Vec::new(),
                    read_only_root: false,
                },
                None,
            ))
        }
        STORAGE_TOOL_MKDIR => {
            let (parent_id, _name, full_path) = resolve_mkdir_parent_and_name(args)?;
            Ok((
                StorageOperation::Mkdir,
                StorageTargetRef {
                    root_id,
                    item_id: Some(parent_id),
                    path: full_path,
                    ancestor_folder_ids: Vec::new(),
                    read_only_root: false,
                },
                None,
            ))
        }
        STORAGE_TOOL_MOVE => {
            let explicit_item = args
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let source_path = args
                .get("sourcePath")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            reject_conflicting_dual_target("itemId", explicit_item, "sourcePath", source_path)?;
            reject_conflicting_dual_target("itemId", explicit_item, "path", raw_path.as_deref())?;
            let item_id = explicit_item
                .or(source_path)
                .or(raw_path.as_deref())
                .map(str::to_owned)
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_tool_args", "storage_move requires itemId")
                })?;
            let target_root = args
                .get("targetRootId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| root_id.clone());
            let explicit_target_parent = args
                .get("targetParentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let dest_path = args
                .get("destinationPath")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            reject_conflicting_dual_target(
                "targetParentId",
                explicit_target_parent,
                "destinationPath",
                dest_path,
            )?;
            let target_parent = explicit_target_parent
                .or(dest_path)
                .map(str::to_owned)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_tool_args",
                        "storage_move requires targetParentId",
                    )
                })?;
            let src_path = if item_id.starts_with('/') {
                Some(normalize_storage_relative_path(&item_id)?)
            } else {
                None
            };
            let dst_path = if target_parent.starts_with('/') {
                Some(normalize_storage_relative_path(&target_parent)?)
            } else {
                None
            };
            Ok((
                StorageOperation::Move,
                StorageTargetRef {
                    root_id,
                    item_id: Some(item_id),
                    path: src_path,
                    ancestor_folder_ids: Vec::new(),
                    read_only_root: false,
                },
                Some(StorageTargetRef {
                    root_id: target_root,
                    item_id: Some(target_parent),
                    path: dst_path,
                    ancestor_folder_ids: Vec::new(),
                    read_only_root: false,
                }),
            ))
        }
        STORAGE_TOOL_DELETE => {
            let explicit_item = args
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            reject_conflicting_dual_target("itemId", explicit_item, "path", raw_path.as_deref())?;
            let item_id = explicit_item
                .map(str::to_owned)
                .or_else(|| raw_path.clone())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_tool_args", "storage_delete requires itemId")
                })?;
            let path = if item_id.starts_with('/') {
                Some(normalize_storage_relative_path(&item_id)?)
            } else {
                None
            };
            Ok((
                StorageOperation::Delete,
                StorageTargetRef {
                    root_id,
                    item_id: Some(item_id),
                    path,
                    ancestor_folder_ids: Vec::new(),
                    read_only_root: false,
                },
                None,
            ))
        }
        other => Err(ApiError::bad_request(
            "invalid_tool_name",
            format!("Unsupported storage tool '{other}'"),
        )),
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_provider_for_bot(
    state: &AppState,
    provider: &dyn StorageProvider,
    conn: &PluginConnection,
    owner_user_id: &str,
    bot_id: Uuid,
    channel_id: Option<Uuid>,
    grant: &StorageBotGrant,
    _caps: &StorageCapabilities,
    verified_primary_target: &StorageTargetRef,
    canonical_tool: &str,
    args: &Value,
) -> ApiResult<Value> {
    let root_id = args
        .get("rootId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    match canonical_tool {
        STORAGE_TOOL_LIST => {
            let parent_id = args
                .get("parentId")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("/")
                .to_owned();
            let mut res = provider
                .list_entries(StorageListParams {
                    root_id,
                    parent_id,
                    cursor: args
                        .get("cursor")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    limit: args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|v| v.clamp(1, 200) as usize),
                    sort_by: args
                        .get("sortBy")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    sort_order: args
                        .get("sortOrder")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .await
                .map_err(map_storage_core_error)?;
            if !grant.allowed_scopes.is_empty() {
                res.entries.retain(|e| {
                    entry_within_scopes_with_parent(
                        e,
                        verified_primary_target,
                        &grant.allowed_scopes,
                    )
                });
            }
            Ok(serde_json::to_value(res).unwrap_or_else(|_| json!({})))
        }
        STORAGE_TOOL_SEARCH => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_tool_args", "storage_search requires query")
                })?;
            let mut res = provider
                .search(StorageSearchParams {
                    query: query.to_owned(),
                    root_id,
                    cursor: args
                        .get("cursor")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    limit: args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|v| v.clamp(1, 100) as usize),
                })
                .await
                .map_err(map_storage_core_error)?;
            if !grant.allowed_scopes.is_empty() {
                let mut filtered = Vec::with_capacity(res.entries.len());
                for entry in res.entries {
                    if entry_within_scopes(&entry, &grant.allowed_scopes) {
                        filtered.push(entry);
                        continue;
                    }
                    // For ID-based providers (e.g. Google Drive / OneDrive) with `folder_id`
                    // scopes or omitted paths, verify authoritative ancestors against allowed_scopes.
                    let has_folder_id_scope = grant
                        .allowed_scopes
                        .iter()
                        .any(|s| s.folder_id.as_deref().is_some_and(|f| !f.trim().is_empty()));
                    if (entry.path.is_none() || has_folder_id_scope)
                        && let Ok(anc) = provider
                            .resolve_ancestors(entry.root_id.as_deref(), &entry.id)
                            .await
                        && ancestors_within_scopes(
                            &anc.root_id,
                            anc.path.as_deref(),
                            &anc.ancestor_folder_ids,
                            &grant.allowed_scopes,
                        )
                    {
                        filtered.push(entry);
                    }
                }
                res.entries = filtered;
            }
            Ok(serde_json::to_value(res).unwrap_or_else(|_| json!({})))
        }
        STORAGE_TOOL_READ => {
            let item_id = args
                .get("itemId")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_tool_args", "storage_read requires itemId")
                })?;
            let max_text = args
                .get("maxTextBytes")
                .and_then(Value::as_u64)
                .map(|v| (v as usize).min(MAX_STORAGE_BOT_INLINE_TEXT_BYTES))
                .unwrap_or(MAX_STORAGE_BOT_INLINE_TEXT_BYTES);
            let source = provider
                .fetch_file(StorageFetchParams {
                    root_id,
                    item_id: item_id.to_owned(),
                    export_mime_type: args
                        .get("exportMimeType")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    max_bytes: MAX_STORAGE_BOT_READ_BYTES,
                })
                .await
                .map_err(map_storage_core_error)?;

            let allow_priv = conn
                .config
                .get("allowPrivateEndpoint")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let asset = stream_transfer_source_to_asset_store(
                state,
                source,
                args.get("fileName").and_then(Value::as_str),
                MAX_STORAGE_BOT_READ_BYTES,
                allow_priv,
            )
            .await?;

            // If small text-like file, return inline text snippet for immediate model reasoning
            let is_text = is_text_mime_or_name(&asset.mime_type, asset.file_name.as_deref());
            if is_text && asset.byte_size <= (max_text as i64) {
                let blob_path = state.assets.blob_path(&asset.sha256);
                if let Ok(raw) = tokio::fs::read(&blob_path).await
                    && let Ok(text) = String::from_utf8(raw)
                {
                    return Ok(json!({
                        "kind": "text",
                        "assetSha256": asset.sha256,
                        "fileName": asset.file_name,
                        "mimeType": asset.mime_type,
                        "byteSize": asset.byte_size,
                        "text": text,
                        "truncated": false,
                    }));
                }
            }

            Ok(json!({
                "kind": "asset",
                "assetSha256": asset.sha256,
                "fileName": asset.file_name,
                "mimeType": asset.mime_type,
                "byteSize": asset.byte_size,
            }))
        }
        STORAGE_TOOL_WRITE => {
            let (parent_id, file_name, _full_path) = resolve_write_parent_and_name(args)?;
            let overwrite = args
                .get("overwrite")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let bytes = if let Some(text) = args.get("content").and_then(Value::as_str) {
                text.as_bytes().to_vec()
            } else if let Some(sha) = args.get("assetSha256").and_then(Value::as_str) {
                let sha_lower = sha.trim().to_ascii_lowercase();
                if sha_lower.len() != 64 || !sha_lower.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(ApiError::bad_request(
                        "invalid_asset_sha256",
                        "Invalid assetSha256",
                    ));
                }
                verify_bot_can_read_asset(state, owner_user_id, bot_id, channel_id, &sha_lower)
                    .await?;
                let blob_path = state.assets.blob_path(&sha_lower);
                tokio::fs::read(&blob_path).await.map_err(|_| {
                    ApiError::not_found("asset_not_found", "Referenced asset not found")
                })?
            } else {
                return Err(ApiError::bad_request(
                    "invalid_tool_args",
                    "storage_write requires content or assetSha256",
                ));
            };

            let entry = provider
                .write_file(StorageWriteParams {
                    root_id,
                    parent_id,
                    file_name,
                    mime_type: args
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    overwrite,
                    bytes,
                    source_url: None,
                })
                .await
                .map_err(map_storage_core_error)?;
            Ok(json!({ "entry": entry }))
        }
        STORAGE_TOOL_MKDIR => {
            let (parent_id, name, _full_path) = resolve_mkdir_parent_and_name(args)?;
            let entry = provider
                .mkdir(StorageMkdirParams {
                    root_id,
                    parent_id,
                    name,
                })
                .await
                .map_err(map_storage_core_error)?;
            Ok(json!({ "entry": entry }))
        }
        STORAGE_TOOL_MOVE => {
            let item_id = args
                .get("itemId")
                .or_else(|| args.get("sourcePath"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_tool_args", "storage_move requires itemId")
                })?;
            let target_parent_id = args
                .get("targetParentId")
                .or_else(|| args.get("destinationPath"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_tool_args",
                        "storage_move requires targetParentId",
                    )
                })?;
            let entry = provider
                .move_item(StorageMoveParams {
                    root_id,
                    item_id: item_id.to_owned(),
                    target_root_id: args
                        .get("targetRootId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    target_parent_id: target_parent_id.to_owned(),
                    new_name: args
                        .get("newName")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .await
                .map_err(map_storage_core_error)?;
            Ok(json!({ "entry": entry }))
        }
        STORAGE_TOOL_DELETE => {
            let item_id = args
                .get("itemId")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_tool_args", "storage_delete requires itemId")
                })?;
            provider
                .delete_item(StorageDeleteParams {
                    root_id,
                    item_id: item_id.to_owned(),
                })
                .await
                .map_err(map_storage_core_error)?;
            Ok(json!({ "deleted": true }))
        }
        other => Err(ApiError::bad_request(
            "invalid_tool_name",
            format!("Unsupported storage tool '{other}'"),
        )),
    }
}

async fn verify_bot_can_read_asset(
    state: &AppState,
    owner_user_id: &str,
    bot_id: Uuid,
    channel_id: Option<Uuid>,
    sha_lower: &str,
) -> ApiResult<()> {
    if let Some(cid) = channel_id {
        let in_channel: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM channel_messages m,
                     LATERAL jsonb_array_elements(
                         CASE WHEN jsonb_typeof(m.metadata->'attachments') = 'array'
                              THEN m.metadata->'attachments'
                              ELSE '[]'::jsonb END
                     ) AS att
                WHERE m.channel_id = $1
                  AND (
                      LOWER(COALESCE(att->>'sha256', '')) = $2
                      OR LOWER(COALESCE(att->>'assetRef', '')) = 'asset:' || $2
                  )
            )
            "#,
        )
        .bind(cid)
        .bind(sha_lower)
        .fetch_one(&state.pool)
        .await?;
        if in_channel {
            return Ok(());
        }
    }
    let in_library: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM library_entries
            WHERE owner_id = $1
              AND (
                  bot_id = $2
                  OR (bot_id IS NULL AND source_kind <> 'chat_attachment')
              )
              AND LOWER(COALESCE(asset_sha256, '')) = $3
              AND trashed_at IS NULL
        )
        "#,
    )
    .bind(owner_user_id)
    .bind(bot_id)
    .bind(sha_lower)
    .fetch_one(&state.pool)
    .await?;
    if in_library {
        return Ok(());
    }
    Err(ApiError::forbidden(
        "attachment_access_denied",
        "Asset is not attached to the current channel or this bot's library",
    ))
}

fn entry_within_scopes_with_parent(
    entry: &StorageEntry,
    verified_parent: &StorageTargetRef,
    scopes: &[botseat_core::storage::StorageScope],
) -> bool {
    if entry_within_scopes(entry, scopes) {
        return true;
    }
    // For ID-based providers (e.g. Google Drive / OneDrive), when listing an already-verified
    // subfolder under an authorized `folder_id` scope, every direct child inherits that scope
    // (even if the provider also populates `entry.path` or the authorized folder was renamed).
    let has_folder_id_scope = scopes
        .iter()
        .any(|s| s.folder_id.as_deref().is_some_and(|f| !f.trim().is_empty()));
    if entry.path.is_none() || has_folder_id_scope {
        let entry_root = entry
            .root_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_STORAGE_ROOT_ID);
        let parent_root = verified_parent
            .root_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_STORAGE_ROOT_ID);
        if entry_root == parent_root {
            for scope in scopes {
                let Ok(norm) = scope.normalized() else {
                    continue;
                };
                if norm.root_id != entry_root {
                    continue;
                }
                if let Some(ref fid) = norm.folder_id
                    && (verified_parent.item_id.as_deref() == Some(fid.as_str())
                        || verified_parent.ancestor_folder_ids.iter().any(|a| a == fid))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn ancestors_within_scopes(
    root_id: &str,
    path: Option<&str>,
    ancestor_folder_ids: &[String],
    scopes: &[botseat_core::storage::StorageScope],
) -> bool {
    let eff_root = if root_id.is_empty() {
        DEFAULT_STORAGE_ROOT_ID
    } else {
        root_id
    };
    for scope in scopes {
        let Ok(norm) = scope.normalized() else {
            continue;
        };
        if eff_root != norm.root_id {
            continue;
        }
        let has_folder = norm.folder_id.is_some();
        let has_sub_path = norm.path.as_deref().is_some_and(|p| p != "/");
        if !has_folder && !has_sub_path {
            return true;
        }
        if let Some(ref fid) = norm.folder_id
            && ancestor_folder_ids.iter().any(|a| a == fid)
        {
            return true;
        }
        if let Some(ref sp) = norm.path
            && let Some(ep) = path
            && storage_path_within_prefix(ep, sp).unwrap_or(false)
        {
            return true;
        }
    }
    false
}

fn entry_within_scopes(
    entry: &StorageEntry,
    scopes: &[botseat_core::storage::StorageScope],
) -> bool {
    let entry_root = entry
        .root_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_STORAGE_ROOT_ID);
    for scope in scopes {
        let Ok(norm) = scope.normalized() else {
            continue;
        };
        if entry_root != norm.root_id {
            continue;
        }
        let has_folder = norm.folder_id.is_some();
        let has_sub_path = norm.path.as_deref().is_some_and(|p| p != "/");
        if !has_folder && !has_sub_path {
            return true;
        }
        if let Some(ref fid) = norm.folder_id
            && (entry.id == *fid || entry.parent_id.as_deref() == Some(fid.as_str()))
        {
            return true;
        }
        if let Some(ref sp) = norm.path
            && let Some(ref ep) = entry.path
            && storage_path_within_prefix(ep, sp).unwrap_or(false)
        {
            return true;
        }
    }
    false
}

fn is_text_mime_or_name(mime: &str, name: Option<&str>) -> bool {
    let lower_mime = mime.to_ascii_lowercase();
    if lower_mime.starts_with("text/")
        || matches!(
            lower_mime.as_str(),
            "application/json"
                | "application/xml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/javascript"
                | "application/toml"
        )
    {
        return true;
    }
    if let Some(n) = name {
        let lower = n.to_ascii_lowercase();
        return lower.ends_with(".txt")
            || lower.ends_with(".md")
            || lower.ends_with(".json")
            || lower.ends_with(".csv")
            || lower.ends_with(".tsv")
            || lower.ends_with(".yaml")
            || lower.ends_with(".yml")
            || lower.ends_with(".toml")
            || lower.ends_with(".rs")
            || lower.ends_with(".ts")
            || lower.ends_with(".tsx")
            || lower.ends_with(".js")
            || lower.ends_with(".py")
            || lower.ends_with(".go")
            || lower.ends_with(".sql")
            || lower.ends_with(".sh")
            || lower.ends_with(".log")
            || lower.ends_with(".xml")
            || lower.ends_with(".html")
            || lower.ends_with(".css");
    }
    false
}

fn format_storage_approval_summary(account_label: &str, tool_name: &str, args: &Value) -> String {
    let target = args
        .get("path")
        .or_else(|| args.get("fileName"))
        .or_else(|| args.get("name"))
        .or_else(|| args.get("itemId"))
        .and_then(Value::as_str)
        .unwrap_or("(target)");
    format!("Storage approval required on '{account_label}': {tool_name} ({target})")
}

fn audit_storage_decision(
    connection_id: Uuid,
    bot_id: Option<Uuid>,
    operation: &str,
    decision: &str,
    reason_code: &str,
    started: Instant,
) {
    tracing::info!(
        target: "botseat.storage.audit",
        connection_id = %connection_id,
        bot_id = ?bot_id,
        operation = operation,
        decision = decision,
        reason_code = reason_code,
        duration_ms = started.elapsed().as_millis() as u64,
        "Storage bot access decision"
    );
}

/// Helper used by `connections.rs` and `enterprise/plugin_routes.rs` to detect whether an invocation
/// targets a storage connection or a storage/legacy-webdav tool name.
pub async fn is_storage_invocation(
    repo: &Spec010PluginRepo,
    plugin_key: &str,
    tool_name: &str,
) -> bool {
    is_storage_tool_name(tool_name)
        || resolve_effective_storage_def(repo, plugin_key)
            .await
            .is_some()
}

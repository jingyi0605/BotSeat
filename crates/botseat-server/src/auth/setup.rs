//! Short-lived, process-local authorization for initializing a personal server.
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::{ConnectInfo, Extension, State};
use axum::http::{HeaderMap, header};
use botseat_core::{AuthMode, enums::ArchiveSourceKind, models::PortableArchiveManifest};
use botseat_db::archive::{hash_directory_tree, restore::RestoredFiles};
use botseat_db::{ImportOptions, PortableArchive};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use super::AuthContext;
use super::routes::is_local_setup;
use crate::auth_request::validate_effective_origin;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Default)]
pub(crate) struct SetupCodes(Mutex<Option<Grant>>);

#[derive(PartialEq, Clone, Copy)]
enum Purpose {
    Setup,
    Upload,
    /// Owner-issued upload that replaces all data on an initialized server.
    Replace,
}

struct Grant {
    value: String,
    expires: Instant,
    purpose: Purpose,
}

impl SetupCodes {
    fn issue(&self, purpose: Purpose) -> String {
        let value = Uuid::new_v4().simple().to_string();
        let ttl = if purpose == Purpose::Setup { 900 } else { 3600 };
        *self.0.lock().unwrap() = Some(Grant {
            value: value.clone(),
            purpose,
            expires: Instant::now() + Duration::from_secs(ttl),
        });
        value
    }

    fn valid(grant: Option<&Grant>, purpose: Purpose, value: &str) -> bool {
        grant.is_some_and(|g| {
            g.purpose == purpose
                && g.expires > Instant::now()
                && bool::from(g.value.as_bytes().ct_eq(value.trim().as_bytes()))
        })
    }

    /// Check a grant without consuming it, so callers can pick the right precondition.
    fn holds(&self, purpose: Purpose, value: &str) -> bool {
        Self::valid(self.0.lock().unwrap().as_ref(), purpose, value)
    }

    fn consume(&self, purpose: Purpose, value: &str) -> ApiResult<()> {
        let mut slot = self.0.lock().unwrap();
        if !Self::valid(slot.as_ref(), purpose, value) {
            return Err(ApiError::forbidden(
                "invalid_setup_code",
                "Invalid or expired setup code",
            ));
        }
        *slot = None;
        Ok(())
    }
}

fn personal(state: &AppState) -> ApiResult<()> {
    if state.config.is_enterprise() || state.config.effective_auth_mode() != AuthMode::Required {
        return Err(ApiError::forbidden(
            "setup_unavailable",
            "Personal setup unavailable",
        ));
    }
    Ok(())
}

fn initialized() -> ApiError {
    ApiError::conflict("owner_already_exists", "This server is already initialized")
}

async fn require_empty(state: &AppState) -> ApiResult<()> {
    personal(state)?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&state.pool)
        .await?
    {
        return Err(initialized());
    }
    Ok(())
}

pub(super) fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    ip: Option<IpAddr>,
    code: Option<&str>,
) -> ApiResult<()> {
    personal(state)?;
    validate_effective_origin(headers, ip, &state.config)?;
    // One-time initialization is allowed from both local and remote clients (guarded atomically
    // by `require_empty` / `create_first_owner`). If a caller explicitly passes a setup code,
    // still validate and consume it for backward compatibility.
    if let Some(value) = code.map(str::trim).filter(|s| !s.is_empty()) {
        state.setup_codes.consume(Purpose::Setup, value)?;
    }
    Ok(())
}

type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

pub(crate) async fn issue_code(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    if headers.contains_key(header::ORIGIN) || !is_local_setup(&headers, peer.map(|p| p.0.0.ip())) {
        return Err(ApiError::forbidden(
            "local_setup_required",
            "Run on the server machine",
        ));
    }
    require_empty(&state).await?;
    Ok(Json(
        json!({"setupCode": state.setup_codes.issue(Purpose::Setup), "expiresIn":900}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Prepare {
    setup_code: Option<String>,
    copy_workspace: bool,
}

pub(crate) async fn prepare(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(input): Json<Prepare>,
) -> ApiResult<Json<Value>> {
    require_empty(&state).await?;
    authorize(
        &state,
        &headers,
        peer.map(|p| p.0.0.ip()),
        input.setup_code.as_deref(),
    )?;
    if input.copy_workspace {
        probe_workspace(&state)?;
    }
    Ok(Json(
        json!({"ticket":state.setup_codes.issue(Purpose::Upload)}),
    ))
}

fn probe_workspace(state: &AppState) -> ApiResult<()> {
    let root = &state.config.workspace_root;
    let probe = root.ancestors().find(|p| p.is_dir()).ok_or_else(storage)?;
    tempfile::tempfile_in(probe)
        .map_err(|_| ApiError::conflict("workspace_read_only", "Target workspace is read-only"))?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrepareReplace {
    copy_workspace: bool,
}

/// `POST /api/system/outcomego-import/prepare`: the signed-in owner of an initialized personal
/// server requests a one-time upload ticket. Importing with it replaces all server data.
pub(crate) async fn prepare_replace(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(input): Json<PrepareReplace>,
) -> ApiResult<Json<Value>> {
    personal(&state)?;
    if !auth.is_owner {
        return Err(ApiError::forbidden(
            "owner_required",
            "Only the server owner can replace server data",
        ));
    }
    if input.copy_workspace {
        probe_workspace(&state)?;
    }
    Ok(Json(
        json!({"ticket":state.setup_codes.issue(Purpose::Replace)}),
    ))
}

fn invalid() -> ApiError {
    ApiError::bad_request("invalid_archive", "Invalid or incomplete OutcomeGo archive")
}

fn storage() -> ApiError {
    ApiError::conflict(
        "migration_storage",
        "Check target storage permissions and file conflicts",
    )
}

// Extract only ordinary files into a newly created private directory. Never follow tar links.
fn unpack(path: &Path, root: &Path) -> ApiResult<PortableArchiveManifest> {
    let mut tar = tar::Archive::new(std::fs::File::open(path).map_err(|_| storage())?);
    for entry in tar.entries().map_err(|_| invalid())? {
        let mut item = entry.map_err(|_| invalid())?;
        let name = item.path().map_err(|_| invalid())?;
        if !["archive", "workspace", "agent-data"]
            .iter()
            .any(|dir| name.starts_with(dir))
            || !name.components().all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(invalid());
        }
        let dest = root.join(&name);
        let kind = item.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(dest).map_err(|_| storage())?;
        } else if kind.is_file() {
            std::fs::create_dir_all(dest.parent().ok_or_else(invalid)?).map_err(|_| storage())?;
            let mut file = std::fs::File::create_new(dest).map_err(|_| invalid())?;
            std::io::copy(&mut item, &mut file).map_err(|_| storage())?;
        } else {
            return Err(invalid());
        }
    }
    let manifest: PortableArchiveManifest = serde_json::from_reader(
        std::fs::File::open(root.join("archive/manifest.json")).map_err(|_| invalid())?,
    )
    .map_err(|_| invalid())?;
    if manifest.source_kind != ArchiveSourceKind::BotseatV1
        || manifest.jsonl_files.iter().any(|e| {
            !botseat_db::TOPOLOGICAL_TABLE_ORDER.contains(&e.table.as_str())
                || e.path != format!("data/{}.jsonl", e.table)
        })
        || manifest
            .assets
            .iter()
            .any(|e| e.sha256.len() != 64 || !e.sha256.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid());
    }
    Ok(manifest)
}

async fn verify_files(root: &Path, manifest: &PortableArchiveManifest) -> ApiResult<()> {
    let agent = manifest
        .companion_volumes
        .iter()
        .find(|c| c.name == "agent-data");
    for (name, expected) in [
        ("workspace", manifest.workspace_digest.as_deref()),
        ("agent-data", agent.and_then(|c| c.sha256.as_deref())),
    ] {
        let path = root.join(name);
        if path.is_dir() != expected.is_some() {
            return Err(invalid());
        }
        if let Some(expected) = expected
            && hash_directory_tree(&path).await.map_err(|_| invalid())? != expected
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(crate) async fn import(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    let ticket = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    // A replace ticket was issued to the signed-in owner; any other upload needs an empty server.
    let replace = state.setup_codes.holds(Purpose::Replace, ticket);
    if replace {
        personal(&state)?;
    } else {
        require_empty(&state).await?;
    }
    validate_effective_origin(&headers, peer.map(|p| p.0.0.ip()), &state.config)?;
    let purpose = if replace {
        Purpose::Replace
    } else {
        Purpose::Upload
    };
    state.setup_codes.consume(purpose, ticket)?;
    let temp = tempfile::tempdir().map_err(|_| storage())?;
    let root = temp.path().to_owned();
    let archive = root.join("transfer.tar");
    let mut file = tokio::fs::File::create(&archive)
        .await
        .map_err(|_| storage())?;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        file.write_all(&chunk.map_err(|_| invalid())?)
            .await
            .map_err(|_| storage())?;
    }
    file.flush().await.map_err(|_| storage())?;
    drop(file);
    let stage = root.clone();
    let manifest = tokio::task::spawn_blocking(move || unpack(&archive, &stage))
        .await
        .map_err(|_| invalid())??;
    verify_files(&root, &manifest).await?;
    // Once publication begins, a client disconnect must not drop the file guard during COMMIT.
    let key = ticket.as_bytes().to_vec();
    tokio::spawn(finish_import(state, temp, key, replace))
        .await
        .map_err(|_| storage())?
}

async fn finish_import(
    state: AppState,
    temp: tempfile::TempDir,
    key: Vec<u8>,
    replace: bool,
) -> ApiResult<Json<Value>> {
    let root = temp.path().to_owned();
    let mut tx = state.pool.begin().await?;
    super::credentials::lock_owner_setup(&mut tx).await?;
    if replace {
        // Fail instead of hanging when a still-running task holds row locks.
        sqlx::query("SET LOCAL lock_timeout = '30s'")
            .execute(&mut *tx)
            .await?;
        // The archive covers every business table, so truncating them all yields the same state
        // as a freshly migrated database before the import runs in this transaction.
        let tables = botseat_db::TOPOLOGICAL_TABLE_ORDER
            .iter()
            .map(|t| format!("public.{t}"))
            .collect::<Vec<_>>()
            .join(", ");
        sqlx::query(&format!("TRUNCATE {tables} RESTART IDENTITY CASCADE"))
            .execute(&mut *tx)
            .await
            .map_err(|err| match &err {
                sqlx::Error::Database(db) if db.code().as_deref() == Some("55P03") => {
                    ApiError::conflict("server_busy", "Stop running bots and retry")
                }
                _ => err.into(),
            })?;
    } else if sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(initialized());
    }
    let summary = PortableArchive::import_in_transaction(
        &mut tx,
        &root.join("archive"),
        &ImportOptions {
            target_auth_secret: state.config.auth_secret.clone(),
            source_auth_secret: Some(key),
            asset_root: root.join("assets"),
        },
    )
    .await
    .map_err(|_| invalid())?;
    let username = sqlx::query_scalar::<_,String>("SELECT username FROM users WHERE NOT is_shadow AND account_source='local' AND password_hash IS NOT NULL ORDER BY created_at LIMIT 1")
        .fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
    let providers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM inference_providers")
        .fetch_one(&mut *tx)
        .await?;
    let notice:Vec<String> = sqlx::query_scalar("SELECT concat(plugin_key, ' (', account_label, ')') FROM plugin_connections WHERE status='needs_auth' ORDER BY plugin_key")
        .fetch_all(&mut *tx).await?;
    let ws = state.config.workspace_root.clone();
    let assets = state.config.asset_root.clone();
    let agent = assets.parent().ok_or_else(storage)?.join("agent-data");
    // Bindings drop in reverse order: on failure restored files are removed before the stash
    // moves the previous server files back.
    let (stash, files, workspace_count, agent_count) = tokio::task::spawn_blocking(move || {
        let mut stash = StashedFiles::default();
        if replace {
            // Only content-addressed shards in the asset root: it also keeps the auth secret,
            // update state and caches that must survive the replace.
            stash.take(&assets, true)?;
            stash.take(&ws, false)?;
            stash.take(&agent, false)?;
        }
        let mut files = RestoredFiles::default();
        files.restore(&root.join("assets"), &assets)?;
        let w = files.restore(&root.join("workspace"), &ws)?;
        let a = files.restore(&root.join("agent-data"), &agent)?;
        Ok::<_, std::io::Error>((stash, files, w, a))
    })
    .await
    .map_err(|_| storage())?
    .map_err(|_| storage())?;
    tx.commit().await?;
    files.commit();
    if replace {
        tokio::task::spawn_blocking(move || stash.discard());
        // Old sign-ins and connectors belong to data that no longer exists.
        state.live_sessions.revoke_all();
        // Like a fresh server: drop old connector processes, autostart entries and state.
        if let Err(err) = state.connector_supervisor.stop_and_wipe_all().await {
            tracing::warn!(error = %err, "Failed to wipe connector state after replace import");
        }
    } else {
        stash.discard();
    }
    Ok(Json(json!({"migrationSummary":{
        "tablesImported":summary.tables_imported, "totalRecords":summary.total_records,
        "assetsImported":summary.assets_imported, "reencryptedFields":summary.reencrypted_fields,
        "providersImported":providers, "ownerUsername":username, "reauthNotice":notice,
        "workspaceFilesCopied":workspace_count, "agentDataFilesCopied":agent_count, "warnings":[]
    }, "username":username})))
}

const STASH_PREFIX: &str = ".outcomego-replaced-";

fn is_asset_shard(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|n| n.len() == 2 && n.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Moves the current contents of server data directories into a hidden folder inside each
/// directory, so a replace import can restore into empty directories on the same filesystem
/// (rename works even when the directory itself is a mounted volume). Dropping the guard
/// moves everything back; `discard` deletes the previous files after a successful commit.
#[derive(Default)]
struct StashedFiles {
    stashes: Vec<(PathBuf, PathBuf)>,
}

impl StashedFiles {
    fn take(&mut self, dir: &Path, shards_only: bool) -> std::io::Result<()> {
        if !dir.is_dir() {
            return Ok(());
        }
        let stash = dir.join(format!("{STASH_PREFIX}{}", Uuid::new_v4().simple()));
        std::fs::create_dir(&stash)?;
        self.stashes.push((dir.to_owned(), stash.clone()));
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let leftover = name.to_string_lossy().starts_with(STASH_PREFIX);
            if !leftover && (!shards_only || is_asset_shard(&name)) {
                std::fs::rename(entry.path(), stash.join(name))?;
            }
        }
        Ok(())
    }

    fn discard(mut self) {
        for (_, stash) in self.stashes.drain(..) {
            if let Err(err) = std::fs::remove_dir_all(&stash) {
                tracing::warn!(path = %stash.display(), error = %err, "Failed to remove replaced server files");
            }
        }
    }
}

impl Drop for StashedFiles {
    fn drop(&mut self) {
        for (dir, stash) in self.stashes.drain(..).rev() {
            if let Ok(entries) = std::fs::read_dir(&stash) {
                for entry in entries.flatten() {
                    let _ = std::fs::rename(entry.path(), dir.join(entry.file_name()));
                }
            }
            let _ = std::fs::remove_dir(&stash);
        }
    }
}

#[test]
fn stash_restores_previous_files_unless_discarded() {
    let tmp = tempfile::tempdir().unwrap();
    let assets = tmp.path().join("assets");
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(assets.join("ab")).unwrap();
    std::fs::create_dir_all(ws.join("bot")).unwrap();
    std::fs::write(assets.join("ab/abcd"), "blob").unwrap();
    std::fs::write(assets.join(".botseat_auth_secret"), "secret").unwrap();
    std::fs::write(ws.join("bot/a.txt"), "a").unwrap();
    let names = |dir: &Path| {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    {
        let mut stash = StashedFiles::default();
        stash.take(&assets, true).unwrap();
        stash.take(&ws, false).unwrap();
        stash.take(&tmp.path().join("missing"), false).unwrap();
        assert!(!assets.join("ab").exists());
        assert!(assets.join(".botseat_auth_secret").exists());
        assert!(!ws.join("bot").exists());
        std::fs::write(ws.join("new.txt"), "new").unwrap();
        std::fs::remove_file(ws.join("new.txt")).unwrap();
    }
    assert_eq!(names(&assets), [".botseat_auth_secret", "ab"]);
    assert_eq!(names(&ws), ["bot"]);
    let mut stash = StashedFiles::default();
    stash.take(&ws, false).unwrap();
    stash.discard();
    assert!(names(&ws).is_empty());
}

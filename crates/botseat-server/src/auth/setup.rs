//! Short-lived, process-local authorization for initializing a personal server.
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::{ConnectInfo, Extension, Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::ids::sha256_hex;
use botseat_core::{AuthMode, enums::ArchiveSourceKind, models::PortableArchiveManifest};
use botseat_db::archive::{hash_directory_tree_with_progress, restore::RestoredFiles};
use botseat_db::{ImportOptions, PortableArchive};
use chrono::Utc;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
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

fn storage_for_io(err: &std::io::Error) -> ApiError {
    if err.kind() == std::io::ErrorKind::StorageFull || err.raw_os_error() == Some(28) {
        return ApiError::conflict(
            "migration_storage",
            "Insufficient disk space on target server while staging migration archive",
        );
    }
    storage()
}

/// Prefer staging the uploaded migration archive inside the target server's data directory so
/// large multi-GB migrations share the data volume (instead of filling a small OS `/tmp` or
/// `/var/folders` root partition) and stay on the same filesystem as `assets` / `workspace`.
fn create_import_staging_dir(asset_root: &Path) -> std::io::Result<tempfile::TempDir> {
    if let Some(parent) = asset_root.parent()
        && parent.is_dir()
        && let Ok(dir) = tempfile::Builder::new()
            .prefix(".migration-staging-")
            .tempdir_in(parent)
    {
        return Ok(dir);
    }
    tempfile::Builder::new()
        .prefix(".migration-staging-")
        .tempdir()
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
            std::fs::create_dir_all(dest).map_err(|err| {
                tracing::warn!(error = %err, "Failed creating directory during archive unpack");
                storage_for_io(&err)
            })?;
        } else if kind.is_file() {
            std::fs::create_dir_all(dest.parent().ok_or_else(invalid)?).map_err(|err| {
                tracing::warn!(error = %err, "Failed creating parent directory during archive unpack");
                storage_for_io(&err)
            })?;
            let mut file = std::fs::File::create_new(dest).map_err(|_| invalid())?;
            std::io::copy(&mut item, &mut file).map_err(|err| {
                tracing::warn!(error = %err, "Failed extracting file during archive unpack");
                storage_for_io(&err)
            })?;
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

const IMPORT_JOBS_DIR: &str = ".migration-jobs";
const IMPORT_JOB_TTL_SECS: i64 = 3600;

fn server_process_instance_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| Uuid::new_v4().simple().to_string())
        .as_str()
}

fn import_jobs_root(asset_root: &Path) -> PathBuf {
    asset_root
        .parent()
        .filter(|p| p.is_dir())
        .unwrap_or(asset_root)
        .join(IMPORT_JOBS_DIR)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportJobError {
    code: String,
    message: String,
    status: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportJobRecord {
    job_id: String,
    ticket_sha256: String,
    server_process_id: String,
    status: String,
    stage: String,
    percent: f64,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ImportJobError>,
    updated_at: String,
}

#[derive(Clone)]
struct ImportJobTracker {
    path: PathBuf,
    state: Arc<Mutex<ImportJobRecord>>,
}

impl ImportJobTracker {
    fn create(asset_root: &Path, ticket: &str) -> std::io::Result<Self> {
        let dir = import_jobs_root(asset_root);
        std::fs::create_dir_all(&dir)?;
        prune_expired_job_files(&dir);
        let job_id = Uuid::new_v4().simple().to_string();
        let path = dir.join(format!("{job_id}.json"));
        let record = ImportJobRecord {
            job_id,
            ticket_sha256: sha256_hex(ticket.as_bytes()),
            server_process_id: server_process_instance_id().to_owned(),
            status: "running".to_owned(),
            stage: "import_db".to_owned(),
            percent: 5.0,
            message: "Upload complete; unpacking migration archive".to_owned(),
            result: None,
            error: None,
            updated_at: Utc::now().to_rfc3339(),
        };
        write_job_record_atomic(&path, &record)?;
        Ok(Self {
            path,
            state: Arc::new(Mutex::new(record)),
        })
    }

    fn job_id(&self) -> String {
        self.state.lock().unwrap().job_id.clone()
    }

    fn update_progress(&self, stage: &str, percent: f64, message: impl Into<String>) {
        let snapshot = {
            let mut guard = self.state.lock().unwrap();
            guard.status = "running".to_owned();
            guard.stage = stage.to_owned();
            guard.percent = percent.clamp(0.0, 100.0).round();
            guard.message = message.into();
            guard.updated_at = Utc::now().to_rfc3339();
            guard.clone()
        };
        let _ = write_job_record_atomic(&self.path, &snapshot);
    }

    fn mark_completed(&self, result: Value) {
        let snapshot = {
            let mut guard = self.state.lock().unwrap();
            guard.status = "completed".to_owned();
            guard.stage = "restore_files".to_owned();
            guard.percent = 100.0;
            guard.message = "Migration completed".to_owned();
            guard.result = Some(result);
            guard.error = None;
            guard.updated_at = Utc::now().to_rfc3339();
            guard.clone()
        };
        let _ = write_job_record_atomic(&self.path, &snapshot);
    }

    fn mark_failed(&self, err: &ApiError) {
        let (status, code, message) = api_error_summary(err);
        let snapshot = {
            let mut guard = self.state.lock().unwrap();
            guard.status = "failed".to_owned();
            guard.message = message.clone();
            guard.error = Some(ImportJobError {
                code,
                message,
                status,
            });
            guard.updated_at = Utc::now().to_rfc3339();
            guard.clone()
        };
        let _ = write_job_record_atomic(&self.path, &snapshot);
    }
}

fn api_error_summary(err: &ApiError) -> (u16, String, String) {
    match err {
        ApiError::Core(c) => (c.http_status(), c.code().to_owned(), c.message().to_owned()),
        ApiError::Custom {
            status,
            code,
            message,
            ..
        } => (status.as_u16(), code.clone(), message.clone()),
        ApiError::RangeNotSatisfiable { .. } => (
            StatusCode::RANGE_NOT_SATISFIABLE.as_u16(),
            "range_not_satisfiable".to_owned(),
            "Range not satisfiable".to_owned(),
        ),
    }
}

fn write_job_record_atomic(path: &Path, record: &ImportJobRecord) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(record)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension(format!("json.tmp.{}", Uuid::new_v4().simple()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn prune_expired_job_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let cutoff = Utc::now() - chrono::Duration::seconds(IMPORT_JOB_TTL_SECS);
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = std::fs::read(&path)
            && let Ok(rec) = serde_json::from_slice::<ImportJobRecord>(&raw)
            && rec.status != "running"
            && chrono::DateTime::parse_from_rfc3339(&rec.updated_at)
                .is_ok_and(|dt| dt.with_timezone(&Utc) < cutoff)
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

async fn verify_files(
    root: &Path,
    manifest: &PortableArchiveManifest,
    tracker: Option<&ImportJobTracker>,
) -> ApiResult<()> {
    let agent = manifest
        .companion_volumes
        .iter()
        .find(|c| c.name == "agent-data");
    let targets = [
        (
            "workspace",
            manifest.workspace_digest.as_deref(),
            15.0,
            22.0,
        ),
        (
            "agent-data",
            agent.and_then(|c| c.sha256.as_deref()),
            22.0,
            25.0,
        ),
    ];
    for (name, expected, pct_start, pct_end) in targets {
        let path = root.join(name);
        if path.is_dir() != expected.is_some() {
            return Err(invalid());
        }
        if let Some(expected) = expected {
            if let Some(tr) = tracker {
                tr.update_progress(
                    "import_db",
                    pct_start,
                    format!("Verifying {name} file digest"),
                );
            }
            let tr_clone = tracker.cloned();
            let label = name.to_owned();
            let actual = hash_directory_tree_with_progress(&path, move |done, total| {
                if let Some(ref tr) = tr_clone {
                    let frac = if total > 0 {
                        (done as f64 / total as f64).min(1.0)
                    } else {
                        1.0
                    };
                    let pct = pct_start + (pct_end - pct_start) * frac;
                    tr.update_progress(
                        "import_db",
                        pct,
                        format!(
                            "Verifying {label} ({:.0}%)",
                            (frac * 100.0).clamp(0.0, 100.0)
                        ),
                    );
                }
            })
            .await
            .map_err(|_| invalid())?;
            if actual != expected {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

pub(crate) async fn import(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let ticket = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned();
    let async_mode = headers
        .get("x-botseat-async-import")
        .and_then(|h| h.to_str().ok())
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
    // A replace ticket was issued to the signed-in owner; any other upload needs an empty server.
    let replace = state.setup_codes.holds(Purpose::Replace, &ticket);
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
    state.setup_codes.consume(purpose, &ticket)?;
    let temp = create_import_staging_dir(&state.config.asset_root).map_err(|err| {
        tracing::warn!(error = %err, "Failed creating migration staging directory");
        storage_for_io(&err)
    })?;
    let root = temp.path().to_owned();
    let archive = root.join("transfer.tar");
    let mut file = tokio::fs::File::create(&archive).await.map_err(|err| {
        tracing::warn!(error = %err, path = %archive.display(), "Failed creating migration temp file");
        storage_for_io(&err)
    })?;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|err| {
            tracing::warn!(error = %err, "Failed reading migration upload stream");
            invalid()
        })?;
        file.write_all(&bytes).await.map_err(|err| {
            tracing::warn!(error = %err, "Failed writing migration upload to temp file");
            storage_for_io(&err)
        })?;
    }
    file.flush().await.map_err(|err| {
        tracing::warn!(error = %err, "Failed flushing migration upload temp file");
        storage_for_io(&err)
    })?;
    drop(file);

    let key = ticket.as_bytes().to_vec();
    if async_mode {
        let tracker =
            ImportJobTracker::create(&state.config.asset_root, &ticket).map_err(|err| {
                tracing::warn!(error = %err, "Failed creating migration job status file");
                storage_for_io(&err)
            })?;
        let job_id = tracker.job_id();
        let bg_tracker = tracker.clone();
        tokio::spawn(async move {
            match run_staged_import(state, temp, archive, key, replace, Some(bg_tracker.clone()))
                .await
            {
                Ok(result) => bg_tracker.mark_completed(result),
                Err(err) => {
                    tracing::warn!(error = ?err, job_id = %bg_tracker.job_id(), "Async migration import failed");
                    bg_tracker.mark_failed(&err);
                }
            }
        });
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({
                "jobId": job_id,
                "status": "running",
                "stage": "import_db",
                "percent": 5,
            })),
        )
            .into_response());
    }

    // Legacy synchronous clients expect the final `200 OK` response once publication commits.
    let result = tokio::spawn(run_staged_import(state, temp, archive, key, replace, None))
        .await
        .map_err(|_| storage())??;
    Ok((StatusCode::OK, Json(result)).into_response())
}

pub(crate) async fn import_status(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    AxumPath(job_id): AxumPath<String>,
) -> ApiResult<Json<Value>> {
    personal(&state)?;
    validate_effective_origin(&headers, peer.map(|p| p.0.0.ip()), &state.config)?;
    if job_id.len() != 32 || !job_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::not_found(
            "migration_job_not_found",
            "Migration job not found",
        ));
    }
    let ticket = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default();
    if ticket.is_empty() {
        return Err(ApiError::forbidden(
            "invalid_setup_code",
            "Missing migration ticket",
        ));
    }
    let path = import_jobs_root(&state.config.asset_root).join(format!("{job_id}.json"));
    let raw = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("migration_job_not_found", "Migration job not found"))?;
    let mut record: ImportJobRecord = serde_json::from_slice(&raw)
        .map_err(|_| ApiError::not_found("migration_job_not_found", "Migration job not found"))?;
    let provided_sha = sha256_hex(ticket.as_bytes());
    if !bool::from(
        provided_sha
            .as_bytes()
            .ct_eq(record.ticket_sha256.as_bytes()),
    ) {
        return Err(ApiError::forbidden(
            "invalid_setup_code",
            "Invalid migration ticket",
        ));
    }
    if record.status == "running" && record.server_process_id != server_process_instance_id() {
        record.status = "failed".to_owned();
        record.message =
            "Destination server restarted while migration was still in progress; retry migration"
                .to_owned();
        record.error = Some(ImportJobError {
            code: "server_restarted".to_owned(),
            message: record.message.clone(),
            status: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
        });
        record.updated_at = Utc::now().to_rfc3339();
        let _ = write_job_record_atomic(&path, &record);
    }
    Ok(Json(json!({
        "jobId": record.job_id,
        "status": record.status,
        "stage": record.stage,
        "percent": record.percent,
        "message": record.message,
        "result": record.result,
        "error": record.error,
        "updatedAt": record.updated_at,
    })))
}

async fn run_staged_import(
    state: AppState,
    temp: tempfile::TempDir,
    archive: PathBuf,
    key: Vec<u8>,
    replace: bool,
    tracker: Option<ImportJobTracker>,
) -> ApiResult<Value> {
    let root = temp.path().to_owned();
    if let Some(ref tr) = tracker {
        tr.update_progress("import_db", 8.0, "Unpacking uploaded migration archive");
    }
    let stage = root.clone();
    let archive_for_unpack = archive.clone();
    let manifest = tokio::task::spawn_blocking(move || unpack(&archive_for_unpack, &stage))
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "Migration archive unpack task failed");
            invalid()
        })??;
    // Free the raw tar immediately after unpacking to halve peak staging disk usage.
    let _ = tokio::fs::remove_file(&archive).await;
    verify_files(&root, &manifest, tracker.as_ref())
        .await
        .map_err(|err| {
            tracing::warn!(error = ?err, "Migration archive file digest verification failed");
            err
        })?;
    finish_import(state, temp, key, replace, tracker).await
}

async fn finish_import(
    state: AppState,
    temp: tempfile::TempDir,
    key: Vec<u8>,
    replace: bool,
    tracker: Option<ImportJobTracker>,
) -> ApiResult<Value> {
    let root = temp.path().to_owned();
    let mut tx = state.pool.begin().await?;
    super::credentials::lock_owner_setup(&mut tx).await?;
    if replace {
        if let Some(ref tr) = tracker {
            tr.update_progress(
                "import_db",
                26.0,
                "Preparing target database for replacement import",
            );
        }
        // Fail instead of hanging when a still-running task holds row locks.
        sqlx::query("SET LOCAL lock_timeout = '30s'")
            .execute(&mut *tx)
            .await?;
        // Truncate all business tables EXCEPT `computers` so the target server keeps its own
        // cloud computer configuration (URL, control token, capabilities) across migration.
        let tables = botseat_db::TOPOLOGICAL_TABLE_ORDER
            .iter()
            .filter(|&&t| t != "computers")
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
    // Preserve target `computers` (skipping source `computers.jsonl` such as OutcomeGo's internal
    // `http://computer:8790`); if the target has no computers yet, `ensure_default_computer` will
    // seed the target's own configured cloud computer automatically on login/access.
    let progress_tracker = tracker.clone();
    let summary = PortableArchive::import_in_transaction_preserving_computers_with_progress(
        &mut tx,
        &root.join("archive"),
        &ImportOptions {
            target_auth_secret: state.config.auth_secret.clone(),
            source_auth_secret: Some(key),
            asset_root: root.join("assets"),
        },
        move |pct, _phase, msg| {
            if let Some(ref tr) = progress_tracker {
                // Map archive import 0..100 into import_db 28..96.
                let mapped = 28.0 + (pct.clamp(0.0, 100.0) / 100.0) * 68.0;
                tr.update_progress("import_db", mapped, msg);
            }
        },
    )
    .await
    .map_err(|err| {
        tracing::warn!(error = %err, "PortableArchive import_in_transaction failed");
        invalid()
    })?;
    let (owner_user_id, username): (String, String) = sqlx::query_as(
        "SELECT id, username FROM users WHERE NOT is_shadow AND account_source='local' AND password_hash IS NOT NULL ORDER BY created_at LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        tracing::warn!("Migration archive did not contain a local sign-in owner account");
        invalid()
    })?;
    // Re-own preserved personal target computers to the imported owner account and clear any
    // dangling `target_computer_id` pointers imported from the source instance.
    sqlx::query(
        "UPDATE computers SET owner_user_id = $1, updated_at = now() WHERE enterprise_id IS NULL",
    )
    .bind(&owner_user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE bots SET target_computer_id = NULL \
         WHERE target_computer_id IS NOT NULL \
           AND NOT EXISTS (SELECT 1 FROM computers c WHERE c.id = bots.target_computer_id)",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE routines SET target_computer_id = NULL \
         WHERE target_computer_id IS NOT NULL \
           AND NOT EXISTS (SELECT 1 FROM computers c WHERE c.id = routines.target_computer_id)",
    )
    .execute(&mut *tx)
    .await?;
    let providers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM inference_providers")
        .fetch_one(&mut *tx)
        .await?;
    let notice:Vec<String> = sqlx::query_scalar("SELECT concat(plugin_key, ' (', account_label, ')') FROM plugin_connections WHERE status='needs_auth' ORDER BY plugin_key")
        .fetch_all(&mut *tx).await?;
    let ws = state.config.workspace_root.clone();
    let assets = state.config.asset_root.clone();
    let agent = assets.parent().ok_or_else(storage)?.join("agent-data");
    if let Some(ref tr) = tracker {
        tr.update_progress(
            "restore_files",
            15.0,
            "Restoring assets, workspace, and agent-data files",
        );
    }
    let restore_tracker = tracker.clone();
    // Bindings drop in reverse order: on failure restored files are removed before the stash
    // moves the previous server files back.
    let (stash, files, workspace_count, agent_count) = tokio::task::spawn_blocking(move || {
        let mut stash = StashedFiles::default();
        let archive_has_workspace = root.join("workspace").try_exists()?;
        if replace {
            // Only content-addressed shards in the asset root: it also keeps the auth secret,
            // update state and caches that must survive the replace.
            stash.take(&assets, true)?;
            stash_workspace_for_replace(&mut stash, &ws, archive_has_workspace)?;
            stash.take(&agent, false)?;
        }
        let mut files = RestoredFiles::default();
        if let Some(ref tr) = restore_tracker {
            tr.update_progress("restore_files", 35.0, "Restoring asset blobs");
        }
        files.restore(&root.join("assets"), &assets)?;
        if let Some(ref tr) = restore_tracker {
            tr.update_progress("restore_files", 60.0, "Restoring workspace files");
        }
        let w = files.restore(&root.join("workspace"), &ws)?;
        if let Some(ref tr) = restore_tracker {
            tr.update_progress("restore_files", 82.0, "Restoring agent-data files");
        }
        let a = files.restore(&root.join("agent-data"), &agent)?;
        Ok::<_, std::io::Error>((stash, files, w, a))
    })
    .await
    .map_err(|_| storage())?
    .map_err(|err| {
        tracing::warn!(error = %err, "Failed restoring staged migration files into target directories");
        storage_for_io(&err)
    })?;
    if let Some(ref tr) = tracker {
        tr.update_progress("restore_files", 92.0, "Committing database transaction");
    }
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
    Ok(json!({"migrationSummary":{
        "tablesImported":summary.tables_imported, "totalRecords":summary.total_records,
        "assetsImported":summary.assets_imported, "reencryptedFields":summary.reencrypted_fields,
        "providersImported":providers, "ownerUsername":username, "reauthNotice":notice,
        "workspaceFilesCopied":workspace_count, "agentDataFilesCopied":agent_count, "warnings":[]
    }, "username":username}))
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

fn stash_workspace_for_replace(
    stash: &mut StashedFiles,
    ws: &Path,
    archive_has_workspace: bool,
) -> std::io::Result<()> {
    match stash.take(ws, false) {
        Ok(()) => Ok(()),
        Err(err)
            if !archive_has_workspace
                && matches!(
                    err.kind(),
                    std::io::ErrorKind::ReadOnlyFilesystem | std::io::ErrorKind::PermissionDenied
                ) =>
        {
            tracing::warn!(
                path = %ws.display(),
                error = %err,
                "Skipping workspace cleanup during replace import because destination workspace is read-only and archive contains no workspace files"
            );
            Ok(())
        }
        Err(err) => Err(err),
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

#[cfg(unix)]
#[test]
fn stash_workspace_for_replace_skips_read_only_when_archive_omits_workspace() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("keep.txt"), "keep").unwrap();
    std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(0o555)).unwrap();
    if tempfile::tempfile_in(&ws).is_ok() {
        // Running as root bypasses 0555 directory permissions.
        std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }

    let mut stash = StashedFiles::default();
    // Without workspace files in the archive, a read-only workspace must not abort replacement.
    stash_workspace_for_replace(&mut stash, &ws, false).unwrap();
    // When the archive DOES carry workspace files, a read-only workspace must still fail.
    let err = stash_workspace_for_replace(&mut stash, &ws, true).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

    std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        std::fs::read_to_string(ws.join("keep.txt")).unwrap(),
        "keep"
    );
}

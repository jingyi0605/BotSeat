//! Container-free native execution engine (`EngineKind::Native`, `Spec 007.2`).
//!
//! Runs `botseat-daemon` directly as a host OS process backed by either a host-native
//! PostgreSQL 17 cluster (`initdb` + `pg_ctl` on loopback) or an external `DATABASE_URL`,
//! requiring ZERO Docker, ZERO Lima VM, and ZERO WSL2 on both macOS and Windows.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Cursor;
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use tar::Archive;

use crate::config::atomic::{ensure_dir_0700, write_atomic_0600};
use crate::config::manifest::EngineKind;
use crate::config::paths::InstallationPaths;
use crate::engine::{EngineDetection, EngineProvider, EngineState, detect_host_resources};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandRunner, CommandSpec};
use crate::release::verify::{sha256_hex, verify_binary_release};
use crate::release::{
    WEB_BUNDLE_ASSET_NAME, checksums_release_urls_with_base, daemon_binary_release_urls_with_base,
    download_with_fallback, extract_web_bundle_to_dir, sums_contains_asset,
    web_bundle_release_urls_with_base,
};

pub const DEFAULT_NATIVE_PG_PORT_START: u16 = 55432;
pub const DEFAULT_NATIVE_PG_PORT_END: u16 = 55532;
const NATIVE_PG_USER: &str = "botseat";
const NATIVE_PG_DB: &str = "botseat";
pub const PORTABLE_PG17_VERSION: &str = "17.12.0";
const BOTSEAT_MANAGED_PG_CONF: &str = "botseat-managed.conf";

/// Pinned official portable PostgreSQL 17 `.tar.gz` release asset for Windows and macOS native installs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortablePostgresArtifact {
    pub version: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

/// Return the pinned portable PostgreSQL 17 archive for the current platform (macOS and Windows).
pub const fn portable_pg17_artifact_for_current_platform() -> Option<PortablePostgresArtifact> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Some(PortablePostgresArtifact {
            version: PORTABLE_PG17_VERSION,
            url: "https://github.com/theseus-rs/postgresql-binaries/releases/download/17.12.0/postgresql-17.12.0-aarch64-apple-darwin.tar.gz",
            sha256: "2f752033b208f9a6a12ef64a9ee23bf19149cff160841980db1e221bf7d24809",
        })
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        Some(PortablePostgresArtifact {
            version: PORTABLE_PG17_VERSION,
            url: "https://github.com/theseus-rs/postgresql-binaries/releases/download/17.12.0/postgresql-17.12.0-x86_64-apple-darwin.tar.gz",
            sha256: "34ba0eca0f15776b4ab9a07b2decc6fb0b1910a57870ad7d7dacb7399b43c9bd",
        })
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Some(PortablePostgresArtifact {
            version: PORTABLE_PG17_VERSION,
            url: "https://github.com/theseus-rs/postgresql-binaries/releases/download/17.12.0/postgresql-17.12.0-x86_64-pc-windows-msvc.tar.gz",
            sha256: "11c843939c303aceb70ad79d4c3c27da4b7dec2ffb2d5022ec8edd501517b21b",
        })
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        Some(PortablePostgresArtifact {
            version: PORTABLE_PG17_VERSION,
            url: "https://github.com/theseus-rs/postgresql-binaries/releases/download/17.12.0/postgresql-17.12.0-aarch64-pc-windows-msvc.tar.gz",
            sha256: "65de60f8b27d64266483f1f34d49ea69d207984f7485210f110a3f75abdbfda1",
        })
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
    )))]
    {
        None
    }
}

/// Low-memory PostgreSQL 17 configuration profile tuned for single-user native workstations
/// (~35-55 MiB RSS while preserving crash safety and full PG17 concurrency/GIN/JSONB support).
pub const LOW_MEMORY_PG17_CONF: &str = "\
# Managed by BotSeat native engine (low-memory personal workstation profile).
# Re-applied on startup; do not edit manually.
listen_addresses = '127.0.0.1'
max_connections = 30
shared_buffers = 32MB
effective_cache_size = 128MB
work_mem = 2MB
maintenance_work_mem = 16MB
temp_buffers = 4MB
wal_buffers = 1MB
min_wal_size = 32MB
max_wal_size = 128MB
checkpoint_completion_target = 0.9
synchronous_commit = on
max_worker_processes = 4
max_parallel_workers = 2
max_parallel_workers_per_gather = 1
autovacuum_max_workers = 1
autovacuum_naptime = 60s
";

/// Container-free native process engine (`engine.kind = "native"`).
#[derive(Debug, Clone)]
pub struct NativeEngine {
    pub paths: InstallationPaths,
}

impl NativeEngine {
    pub fn new(paths: InstallationPaths) -> Self {
        Self { paths }
    }
}

impl EngineProvider for NativeEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::Native
    }

    fn detect(&self, _runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let host = detect_host_resources(&self.paths.root);
        let daemon = resolve_native_daemon_bin(&self.paths, &BTreeMap::new());
        let pg = resolve_native_postgres_bin_dir(&self.paths, &BTreeMap::new());
        let sb = botseat_os_sandbox::probe_os_sandbox();

        let state = if daemon.is_some() {
            EngineState::Ready
        } else {
            EngineState::NeedsSetup
        };

        let detail = format!(
            "native-host (daemon={}, pg17={}, os_sandbox={})",
            daemon
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "missing".to_owned()),
            pg.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "external-or-not-found".to_owned()),
            if sb.available {
                sb.backend_name.as_str()
            } else {
                "unavailable"
            }
        );

        Ok(EngineDetection {
            kind: EngineKind::Native,
            state,
            code: None,
            name: Some("botseat-native".to_owned()),
            docker_version: None,
            compose_version: None,
            cgroup_version: None,
            memory_bytes: Some(host.memory_bytes),
            cpu_cores: Some(host.cpu_cores),
            detail: Some(detail),
        })
    }

    fn ensure_ready(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        ensure_dir_0700(&self.paths.root)?;
        ensure_dir_0700(&self.paths.runtime_dir())?;
        ensure_dir_0700(&self.paths.native_bin_dir())?;
        ensure_dir_0700(&self.paths.native_data_dir())?;
        ensure_dir_0700(&self.paths.native_assets_dir())?;
        ensure_dir_0700(&self.paths.native_os_sandbox_root())?;
        ensure_dir_0700(&self.paths.native_run_dir())?;
        ensure_dir_0700(&self.paths.logs_dir())?;
        self.detect(runner)
    }

    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        stop_native_stack(&self.paths, &BTreeMap::new(), &BTreeMap::new(), runner)
    }

    fn remove(&self, runner: &dyn CommandRunner, purge_data: bool) -> CliResult<()> {
        let _ = self.stop(runner);
        if purge_data {
            if self.paths.runtime_dir().is_dir() {
                let _ = std::fs::remove_dir_all(self.paths.runtime_dir());
            }
            if self.paths.native_data_dir().is_dir() {
                let _ = std::fs::remove_dir_all(self.paths.native_data_dir());
            }
        }
        Ok(())
    }

    fn docker_command(&self, args: &[String]) -> CommandSpec {
        // NativeEngine does not run Docker; kept only to satisfy the EngineProvider trait.
        CommandSpec::new("false").args(args.iter().cloned())
    }

    fn loopback_proxy_host(&self, _runner: &dyn CommandRunner) -> String {
        "127.0.0.1".to_owned()
    }
}

/// Resolve the native `botseat-daemon` executable path:
/// 1. Explicit `BOTSEAT_DAEMON_BIN` in process/CLI env
/// 2. Managed `<install_dir>/runtime/bin/botseat-daemon[.exe]` (takes precedence once installed/upgraded)
/// 3. Sibling of the currently running `botseat` binary (`botseat-daemon[.exe]`)
/// 4. System `PATH`
pub fn resolve_native_daemon_bin(
    paths: &InstallationPaths,
    env: &BTreeMap<String, String>,
) -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "botseat-daemon.exe"
    } else {
        "botseat-daemon"
    };

    if let Some(explicit) = env
        .get("BOTSEAT_DAEMON_BIN")
        .cloned()
        .or_else(|| std::env::var("BOTSEAT_DAEMON_BIN").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }

    let managed = paths.native_daemon_bin();
    if managed.is_file() {
        return Some(managed);
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    find_in_path(bin_name, env)
}

/// Set `0o755` executable permissions on Unix (no-op on Windows).
pub fn set_executable_permissions(path: &Path) -> CliResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Ensure a verified `botseat-daemon` binary is present for native installations.
/// If already resolved locally (`BOTSEAT_DAEMON_BIN`, `<install_dir>/runtime/bin/`, sibling, or `PATH`),
/// returns immediately; otherwise downloads and verifies `botseat-daemon-<os>-<arch>[.exe]` (and
/// optionally extracts `botseat-web.tar.gz` when listed in `SHA256SUMS`) from the release.
pub async fn ensure_native_daemon_installed(
    paths: &InstallationPaths,
    repository: &str,
    version: &str,
    release_base_override: Option<&str>,
    allow_unsigned: bool,
    force_download: bool,
    process_env: &BTreeMap<String, String>,
) -> CliResult<PathBuf> {
    if !force_download && let Some(existing) = resolve_native_daemon_bin(paths, process_env) {
        return Ok(existing);
    }

    ensure_dir_0700(&paths.native_bin_dir())?;
    let (daemon_asset, daemon_urls, daemon_sig_urls) =
        daemon_binary_release_urls_with_base(repository, version, release_base_override);
    let daemon_bytes = download_with_fallback(&daemon_urls, Duration::from_secs(120)).await?;
    let sums_urls = checksums_release_urls_with_base(repository, version, release_base_override);
    let sums_text = String::from_utf8_lossy(
        &download_with_fallback(&sums_urls, Duration::from_secs(20)).await?,
    )
    .into_owned();
    let sig_bytes = if allow_unsigned {
        None
    } else {
        Some(download_with_fallback(&daemon_sig_urls, Duration::from_secs(20)).await?)
    };
    verify_binary_release(
        &daemon_asset,
        &daemon_bytes,
        &sums_text,
        sig_bytes.as_deref(),
        repository,
        version,
        allow_unsigned,
    )?;

    let target_bin = paths.native_daemon_bin();
    write_atomic_0600(&target_bin, &daemon_bytes)?;
    set_executable_permissions(&target_bin)?;

    // Optional Hosted Web UI bundle: install into `<install_dir>/runtime/web` when published.
    if sums_contains_asset(&sums_text, WEB_BUNDLE_ASSET_NAME)
        && !paths.native_web_dir().join("index.html").is_file()
    {
        let (web_asset, web_urls, web_sig_urls) =
            web_bundle_release_urls_with_base(repository, version, release_base_override);
        if let Ok(web_bytes) = download_with_fallback(&web_urls, Duration::from_secs(60)).await {
            let web_sig = if allow_unsigned {
                None
            } else {
                download_with_fallback(&web_sig_urls, Duration::from_secs(20))
                    .await
                    .ok()
            };
            if verify_binary_release(
                &web_asset,
                &web_bytes,
                &sums_text,
                web_sig.as_deref(),
                repository,
                version,
                allow_unsigned,
            )
            .is_ok()
            {
                let staging = paths.runtime_dir().join("web.next");
                if extract_web_bundle_to_dir(&web_bytes, &staging).is_ok() {
                    let _ = std::fs::remove_dir_all(paths.native_web_dir());
                    let _ = std::fs::rename(&staging, paths.native_web_dir());
                }
            }
        }
    }

    Ok(target_bin)
}

/// Create a pre-update SQL dump of the host-managed native PostgreSQL 17 cluster (`--clean --if-exists`).
pub fn backup_native_postgres(
    paths: &InstallationPaths,
    file_env: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> CliResult<Vec<u8>> {
    let pg_bin = resolve_native_postgres_bin_dir(paths, process_env).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::EngineUnavailable,
            "Cannot back up native PostgreSQL 17: `pg_dump` not found in BOTSEAT_POSTGRES_BIN_DIR or system paths.",
        )
    })?;
    let pg_dump = pg_bin.join(if cfg!(windows) {
        "pg_dump.exe"
    } else {
        "pg_dump"
    });
    let pg_port = file_env
        .get("BOTSEAT_NATIVE_PG_PORT")
        .map(String::as_str)
        .unwrap_or("55432");
    let pg_password = file_env
        .get("POSTGRES_PASSWORD")
        .cloned()
        .unwrap_or_default();

    let out = runner.run(
        &CommandSpec::new(pg_dump.display().to_string())
            .args([
                "-h",
                "127.0.0.1",
                "-p",
                pg_port,
                "-U",
                NATIVE_PG_USER,
                "-d",
                NATIVE_PG_DB,
                "--clean",
                "--if-exists",
            ])
            .env("PGPASSWORD", pg_password)
            .timeout(Some(Duration::from_secs(300))),
    )?;
    if !out.success() || out.stdout.trim().is_empty() {
        return Err(CliError::unknown(format!(
            "Pre-update native PG17 backup failed: {}",
            out.stderr.trim()
        )));
    }
    Ok(out.stdout.into_bytes())
}

/// Restore a pre-update SQL backup into the host-managed native PostgreSQL 17 cluster.
pub fn restore_native_postgres(
    paths: &InstallationPaths,
    file_env: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
    sql_bytes: Vec<u8>,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    let pg_bin = resolve_native_postgres_bin_dir(paths, process_env).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::EngineUnavailable,
            "Cannot restore native PostgreSQL 17: `psql` not found in BOTSEAT_POSTGRES_BIN_DIR or system paths.",
        )
    })?;
    let psql = pg_bin.join(if cfg!(windows) { "psql.exe" } else { "psql" });
    let pg_port = file_env
        .get("BOTSEAT_NATIVE_PG_PORT")
        .map(String::as_str)
        .unwrap_or("55432");
    let pg_password = file_env
        .get("POSTGRES_PASSWORD")
        .cloned()
        .unwrap_or_default();

    let mut reset_and_sql =
        b"DROP SCHEMA IF EXISTS public CASCADE;\nCREATE SCHEMA public;\n".to_vec();
    reset_and_sql.extend_from_slice(&sql_bytes);

    let mut spec = CommandSpec::new(psql.display().to_string())
        .args([
            "-v",
            "ON_ERROR_STOP=1",
            "-h",
            "127.0.0.1",
            "-p",
            pg_port,
            "-U",
            NATIVE_PG_USER,
            "-d",
            NATIVE_PG_DB,
        ])
        .env("PGPASSWORD", pg_password)
        .timeout(Some(Duration::from_secs(300)));
    spec.stdin = Some(reset_and_sql);
    let out = runner.run(&spec)?;
    if !out.success() {
        return Err(CliError::unknown(format!(
            "Native PG17 restore failed: {}",
            out.stderr.trim()
        )));
    }
    Ok(())
}

fn has_pg17_tools(dir: &Path) -> bool {
    let pg_ctl_name = if cfg!(windows) {
        "pg_ctl.exe"
    } else {
        "pg_ctl"
    };
    let initdb_name = if cfg!(windows) {
        "initdb.exe"
    } else {
        "initdb"
    };
    dir.join(pg_ctl_name).is_file() && dir.join(initdb_name).is_file()
}

fn should_skip_portable_pg17_entry(rel: &Path) -> bool {
    let mut comps = rel.components();
    let Some(first) = comps.next().and_then(|c| c.as_os_str().to_str()) else {
        return true;
    };
    if matches!(first, "include" | "symbols" | "pgAdmin 4" | "StackBuilder") {
        return true;
    }
    if first == "share"
        && let Some(second) = comps.next().and_then(|c| c.as_os_str().to_str())
        && matches!(second, "doc" | "man")
    {
        return true;
    }
    false
}

fn strip_portable_pg17_wrapper(raw: &Path) -> PathBuf {
    let mut comps = raw.components();
    let Some(first) = comps.next() else {
        return PathBuf::new();
    };
    let first_str = first.as_os_str().to_string_lossy();
    let is_known_root = matches!(
        first_str.as_ref(),
        "bin" | "lib" | "share" | "include" | "LICENSE" | "COPYRIGHT" | "README.md"
    );
    if is_known_root {
        raw.to_path_buf()
    } else {
        comps.as_path().to_path_buf()
    }
}

fn validate_safe_relative_path(path: &Path) -> CliResult<()> {
    if path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!(
                "Portable PostgreSQL 17 archive contains unsafe path `{}`.",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Safely extract a portable PostgreSQL 17 `.tar.gz` archive into `dest_dir`, stripping any
/// top-level wrapper directory, trimming non-runtime files (`include/`, `share/doc/`, `share/man/`),
/// preserving safe intra-directory symlinks on Unix, and verifying `bin/initdb` + `bin/pg_ctl`.
pub fn extract_portable_pg17_archive(tar_gz_bytes: &[u8], dest_dir: &Path) -> CliResult<()> {
    if dest_dir.exists() {
        std::fs::remove_dir_all(dest_dir)?;
    }
    std::fs::create_dir_all(dest_dir)?;

    let decoder = GzDecoder::new(Cursor::new(tar_gz_bytes));
    let mut archive = Archive::new(decoder);
    let entries = archive.entries().map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid portable PostgreSQL 17 tar.gz archive: {e}"),
        )
    })?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Failed reading entry in portable PostgreSQL 17 archive: {e}"),
            )
        })?;
        let raw_path = entry
            .path()
            .map_err(|e| {
                CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!("Invalid path in portable PostgreSQL 17 archive: {e}"),
                )
            })?
            .into_owned();
        validate_safe_relative_path(&raw_path)?;

        let rel_path = strip_portable_pg17_wrapper(&raw_path);
        if rel_path.as_os_str().is_empty() || should_skip_portable_pg17_entry(&rel_path) {
            continue;
        }
        validate_safe_relative_path(&rel_path)?;

        let out_path = dest_dir.join(&rel_path);
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else if entry_type.is_file() {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            entry.unpack(&out_path).map_err(|e| {
                CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!(
                        "Failed extracting portable PostgreSQL 17 file `{}`: {e}",
                        rel_path.display()
                    ),
                )
            })?;
            #[cfg(unix)]
            if rel_path.starts_with("bin") {
                set_executable_permissions(&out_path)?;
            }
        } else if entry_type.is_symlink() {
            let link_target = entry
                .link_name()
                .map_err(|e| {
                    CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        format!("Invalid symlink in portable PostgreSQL 17 archive: {e}"),
                    )
                })?
                .ok_or_else(|| {
                    CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        "Portable PostgreSQL 17 archive contains symlink with missing target.",
                    )
                })?
                .into_owned();
            // Reject absolute symlinks or targets escaping `dest_dir`.
            if link_target.is_absolute()
                || link_target
                    .components()
                    .any(|c| matches!(c, Component::RootDir | Component::Prefix(_)))
            {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!(
                        "Portable PostgreSQL 17 archive contains unsafe absolute symlink `{}`.",
                        link_target.display()
                    ),
                ));
            }
            let parent_rel = rel_path.parent().unwrap_or_else(|| Path::new(""));
            let mut normalized_depth: isize = 0;
            for comp in parent_rel.components().chain(link_target.components()) {
                match comp {
                    Component::Normal(_) => normalized_depth += 1,
                    Component::CurDir => {}
                    Component::ParentDir => {
                        normalized_depth -= 1;
                        if normalized_depth < 0 {
                            return Err(CliError::new(
                                DeployErrorCode::AssetVerificationFailed,
                                format!(
                                    "Portable PostgreSQL 17 archive symlink `{}` escapes extraction root.",
                                    rel_path.display()
                                ),
                            ));
                        }
                    }
                    Component::RootDir | Component::Prefix(_) => {
                        return Err(CliError::new(
                            DeployErrorCode::AssetVerificationFailed,
                            "Portable PostgreSQL 17 archive contains unsafe symlink target.",
                        ));
                    }
                }
            }
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            #[cfg(unix)]
            {
                let _ = std::fs::remove_file(&out_path);
                std::os::unix::fs::symlink(&link_target, &out_path)?;
            }
            #[cfg(not(unix))]
            {
                let _ = link_target;
            }
        } else if entry_type.is_hard_link() {
            // PostgreSQL `share/timezone/` uses intra-archive hardlinks (e.g. UTC -> Etc/UTC).
            // Validate target strictly stays inside `dest_dir` and link (falling back to copy).
            let raw_target = entry
                .link_name()
                .map_err(|e| {
                    CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        format!("Invalid hardlink in portable PostgreSQL 17 archive: {e}"),
                    )
                })?
                .ok_or_else(|| {
                    CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        "Portable PostgreSQL 17 archive contains hardlink with missing target.",
                    )
                })?
                .into_owned();
            validate_safe_relative_path(&raw_target)?;
            let target_rel = strip_portable_pg17_wrapper(&raw_target);
            if target_rel.as_os_str().is_empty() || should_skip_portable_pg17_entry(&target_rel) {
                continue;
            }
            validate_safe_relative_path(&target_rel)?;
            let target_abs = dest_dir.join(&target_rel);
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let _ = std::fs::remove_file(&out_path);
            if std::fs::hard_link(&target_abs, &out_path).is_err() {
                std::fs::copy(&target_abs, &out_path)?;
            }
        }
    }

    let bin_dir = dest_dir.join("bin");
    if !has_pg17_tools(&bin_dir) {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!(
                "Extracted portable PostgreSQL 17 archive at `{}` is missing `initdb` or `pg_ctl`.",
                dest_dir.display()
            ),
        ));
    }
    Ok(())
}

/// Download, SHA-256 verify, and atomically install the trimmed portable PostgreSQL 17 runtime
/// into `<install_dir>/runtime/postgres` for Windows and macOS native installations.
pub async fn ensure_portable_postgres_installed(
    paths: &InstallationPaths,
    process_env: &BTreeMap<String, String>,
) -> CliResult<PathBuf> {
    let managed_bin = paths.native_postgres_bin_dir();
    if has_pg17_tools(&managed_bin) {
        return Ok(managed_bin);
    }

    let explicit_url = process_env
        .get("BOTSEAT_PG17_ARCHIVE_URL")
        .cloned()
        .or_else(|| std::env::var("BOTSEAT_PG17_ARCHIVE_URL").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let explicit_sha = process_env
        .get("BOTSEAT_PG17_ARCHIVE_SHA256")
        .cloned()
        .or_else(|| std::env::var("BOTSEAT_PG17_ARCHIVE_SHA256").ok())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let (download_url, expected_sha) = match (
        explicit_url,
        portable_pg17_artifact_for_current_platform(),
    ) {
        (Some(url), default_art) => {
            let sha = explicit_sha.or_else(|| default_art.map(|a| a.sha256.to_owned()));
            (url, sha)
        }
        (None, Some(art)) => (art.url.to_owned(), Some(art.sha256.to_owned())),
        (None, None) => {
            return Err(CliError::new(
                DeployErrorCode::EngineUnavailable,
                "No bundled portable PostgreSQL 17 archive is configured for this platform. Install PostgreSQL 17 or pass `BOTSEAT_POSTGRES_BIN_DIR` / `DATABASE_URL`.",
            ));
        }
    };

    ensure_dir_0700(&paths.runtime_dir())?;
    let archive_bytes = download_with_fallback(
        std::slice::from_ref(&download_url),
        Duration::from_secs(300),
    )
    .await?;
    if let Some(expected) = expected_sha {
        let actual = sha256_hex(&archive_bytes);
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "SHA-256 mismatch for portable PostgreSQL 17 archive `{download_url}`: expected {expected}, got {actual}"
                ),
            ));
        }
    }

    let staging_dir = paths.runtime_dir().join("postgres.next");
    let extract_res = extract_portable_pg17_archive(&archive_bytes, &staging_dir);
    if let Err(err) = extract_res {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    let target_dir = paths.native_postgres_dir();
    let prev_dir = paths.runtime_dir().join("postgres.prev");
    if prev_dir.exists() {
        let _ = std::fs::remove_dir_all(&prev_dir);
    }
    if target_dir.exists() {
        std::fs::rename(&target_dir, &prev_dir)?;
    }
    if let Err(err) = std::fs::rename(&staging_dir, &target_dir) {
        if prev_dir.exists() {
            let _ = std::fs::rename(&prev_dir, &target_dir);
        }
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(err.into());
    }
    if prev_dir.exists() {
        let _ = std::fs::remove_dir_all(&prev_dir);
    }

    Ok(paths.native_postgres_bin_dir())
}

/// Apply BotSeat's low-memory PostgreSQL 17 workstation tuning profile idempotently to `pgdata`.
pub fn apply_low_memory_postgres_config(pgdata: &Path) -> CliResult<()> {
    let pg_conf_path = pgdata.join("postgresql.conf");
    if !pg_conf_path.is_file() {
        return Ok(());
    }
    let managed_conf_path = pgdata.join(BOTSEAT_MANAGED_PG_CONF);
    write_atomic_0600(&managed_conf_path, LOW_MEMORY_PG17_CONF.as_bytes())?;

    let include_directive = format!("include_if_exists = '{BOTSEAT_MANAGED_PG_CONF}'");
    let current = std::fs::read_to_string(&pg_conf_path)?;
    if !current.lines().any(|line| line.trim() == include_directive) {
        let mut updated = current;
        if !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str("\n# BotSeat managed low-memory native workstation tuning\n");
        updated.push_str(&include_directive);
        updated.push('\n');
        write_atomic_0600(&pg_conf_path, updated.as_bytes())?;
    }
    Ok(())
}

/// Resolve a native PostgreSQL 17 `bin` directory containing `initdb` and `pg_ctl`:
/// 1. Explicit `BOTSEAT_POSTGRES_BIN_DIR`
/// 2. `<install_dir>/runtime/postgres/bin` (portable managed PG17)
/// 3. Standard platform PostgreSQL 17 installation paths (Homebrew / Postgres.app / Windows)
/// 4. System `PATH`
pub fn resolve_native_postgres_bin_dir(
    paths: &InstallationPaths,
    env: &BTreeMap<String, String>,
) -> Option<PathBuf> {
    let pg_ctl_name = if cfg!(windows) {
        "pg_ctl.exe"
    } else {
        "pg_ctl"
    };

    if let Some(explicit) = env
        .get("BOTSEAT_POSTGRES_BIN_DIR")
        .cloned()
        .or_else(|| std::env::var("BOTSEAT_POSTGRES_BIN_DIR").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(explicit);
        if has_pg17_tools(&p) {
            return Some(p);
        }
    }

    let managed = paths.native_postgres_bin_dir();
    if has_pg17_tools(&managed) {
        return Some(managed);
    }

    let standard_dirs: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/opt/homebrew/opt/postgresql@17/bin",
            "/usr/local/opt/postgresql@17/bin",
            "/Applications/Postgres.app/Contents/Versions/17/bin",
            "/Library/PostgreSQL/17/bin",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            r"C:\Program Files\PostgreSQL\17\bin",
            r"C:\Program Files\PostgreSQL\17\pgsql\bin",
        ]
    } else {
        &[
            "/usr/lib/postgresql/17/bin",
            "/usr/libexec/postgresql17",
            "/usr/pgsql-17/bin",
        ]
    };

    for dir in standard_dirs {
        let p = Path::new(dir);
        if has_pg17_tools(p) {
            return Some(p.to_path_buf());
        }
    }

    if let Some(pg_ctl_path) = find_in_path(pg_ctl_name, env)
        && let Some(parent) = pg_ctl_path.parent()
        && has_pg17_tools(parent)
    {
        return Some(parent.to_path_buf());
    }

    None
}

fn find_in_path(binary: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let raw_path = env
        .get("PATH")
        .cloned()
        .or_else(|| std::env::var("PATH").ok())?;
    for dir in std::env::split_paths(&raw_path) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn pick_free_loopback_port(preferred: Option<u16>) -> CliResult<u16> {
    if let Some(p) = preferred
        && p >= 1024
        && TcpListener::bind(("127.0.0.1", p)).is_ok()
    {
        return Ok(p);
    }
    for port in DEFAULT_NATIVE_PG_PORT_START..=DEFAULT_NATIVE_PG_PORT_END {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| {
        CliError::new(
            DeployErrorCode::PortInUse,
            format!("Unable to allocate a free loopback port for local PostgreSQL 17: {e}"),
        )
    })?;
    Ok(listener.local_addr()?.port())
}

/// Ensure PostgreSQL 17 is ready for a native installation, returning the effective `DATABASE_URL`
/// and updating `file_env` with `DATABASE_URL` / `BOTSEAT_NATIVE_PG_PORT` / `BOTSEAT_NATIVE_PG_MANAGED`.
///
/// On Windows and macOS, prefers BotSeat's self-contained portable PostgreSQL 17 runtime under
/// `<install_dir>/runtime/postgres` (auto-downloading and SHA-256 verifying it on first install)
/// and applies the low-memory workstation tuning profile (`botseat-managed.conf`).
pub async fn ensure_native_postgres_ready(
    paths: &InstallationPaths,
    file_env: &mut BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> CliResult<String> {
    // 1. External DATABASE_URL configured and NOT managed locally -> use directly without touching local PGDATA.
    let is_managed_pg = file_env
        .get("BOTSEAT_NATIVE_PG_MANAGED")
        .map(String::as_str)
        == Some("1");
    let explicit_external = file_env
        .get("DATABASE_URL")
        .or_else(|| process_env.get("DATABASE_URL"))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if !is_managed_pg && let Some(url) = explicit_external {
        file_env.insert("DATABASE_URL".to_owned(), url.clone());
        return Ok(url);
    }

    let explicit_pg_dir = process_env
        .get("BOTSEAT_POSTGRES_BIN_DIR")
        .cloned()
        .or_else(|| std::env::var("BOTSEAT_POSTGRES_BIN_DIR").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let explicit_archive_url = process_env
        .get("BOTSEAT_PG17_ARCHIVE_URL")
        .cloned()
        .or_else(|| std::env::var("BOTSEAT_PG17_ARCHIVE_URL").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    // On macOS and Windows, automatically provision BotSeat's isolated portable PG17 into
    // `<install_dir>/runtime/postgres` whenever neither an explicit `BOTSEAT_POSTGRES_BIN_DIR`
    // nor an existing managed runtime is present.
    let pg_bin = if explicit_pg_dir.is_none()
        && !has_pg17_tools(&paths.native_postgres_bin_dir())
        && (explicit_archive_url.is_some()
            || (runner.supports_detached_worker()
                && portable_pg17_artifact_for_current_platform().is_some()))
    {
        match ensure_portable_postgres_installed(paths, process_env).await {
            Ok(dir) => dir,
            Err(download_err) => {
                if let Some(fallback) = resolve_native_postgres_bin_dir(paths, process_env) {
                    fallback
                } else {
                    return Err(download_err);
                }
            }
        }
    } else {
        resolve_native_postgres_bin_dir(paths, process_env).ok_or_else(|| {
            CliError::new(
                DeployErrorCode::EngineUnavailable,
                "Native installation requires PostgreSQL 17 (`initdb`/`pg_ctl`) or an external `DATABASE_URL`. Install PostgreSQL 17 or pass `BOTSEAT_PG17_ARCHIVE_URL` / `BOTSEAT_POSTGRES_BIN_DIR` / `DATABASE_URL`.",
            )
        })?
    };

    ensure_dir_0700(&paths.native_data_dir())?;
    ensure_dir_0700(&paths.native_run_dir())?;
    ensure_dir_0700(&paths.native_pg_socket_dir())?;
    ensure_dir_0700(&paths.logs_dir())?;

    let pgdata = paths.native_pgdata_dir();
    let pg_password = file_env
        .get("POSTGRES_PASSWORD")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "botseat_native_local_pg17".to_owned());
    file_env.insert("POSTGRES_PASSWORD".to_owned(), pg_password.clone());

    let pg_port = if let Some(existing_port) = file_env
        .get("BOTSEAT_NATIVE_PG_PORT")
        .and_then(|s| s.parse::<u16>().ok())
    {
        existing_port
    } else {
        pick_free_loopback_port(Some(DEFAULT_NATIVE_PG_PORT_START))?
    };

    let initdb_bin = pg_bin.join(if cfg!(windows) {
        "initdb.exe"
    } else {
        "initdb"
    });
    let pg_ctl_bin = pg_bin.join(if cfg!(windows) {
        "pg_ctl.exe"
    } else {
        "pg_ctl"
    });
    let pg_isready_bin = pg_bin.join(if cfg!(windows) {
        "pg_isready.exe"
    } else {
        "pg_isready"
    });
    let createdb_bin = pg_bin.join(if cfg!(windows) {
        "createdb.exe"
    } else {
        "createdb"
    });

    // 2. Initialize PGDATA idempotently when `PG_VERSION` does not exist.
    if !pgdata.join("PG_VERSION").is_file() {
        ensure_dir_0700(&pgdata)?;
        let pwfile = paths.native_run_dir().join(".pg-init-pw");
        write_atomic_0600(&pwfile, format!("{pg_password}\n").as_bytes())?;
        let out = runner.run(
            &CommandSpec::new(initdb_bin.display().to_string())
                .args([
                    "-D",
                    &pgdata.display().to_string(),
                    "-U",
                    NATIVE_PG_USER,
                    "-A",
                    "scram-sha-256",
                    "--pwfile",
                    &pwfile.display().to_string(),
                    "--encoding=UTF8",
                    "--no-locale",
                ])
                .timeout(Some(Duration::from_secs(60))),
        );
        let _ = std::fs::remove_file(&pwfile);
        let out = out?;
        if !out.success() {
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!(
                    "Failed to initialize local PostgreSQL 17 cluster: {}",
                    out.stderr.trim()
                ),
            ));
        }
    }

    // Apply BotSeat's low-memory workstation tuning profile idempotently before starting PG17.
    apply_low_memory_postgres_config(&pgdata)?;

    // 3. Check if already running; otherwise start on loopback port.
    let status_out = runner.run(
        &CommandSpec::new(pg_ctl_bin.display().to_string())
            .args(["-D", &pgdata.display().to_string(), "status"])
            .timeout(Some(Duration::from_secs(10))),
    )?;
    if !status_out.success() {
        let mut pg_opts = format!("-h 127.0.0.1 -p {pg_port}");
        if cfg!(unix) {
            let sock_dir = safe_unix_pg_socket_dir(paths)?;
            let escaped = sock_dir.display().to_string().replace('\'', "'\\''");
            pg_opts.push_str(&format!(" -k '{escaped}'"));
        }
        let pg_log = paths.native_postgres_log_file();
        let pg_start_args = [
            "-D".to_owned(),
            pgdata.display().to_string(),
            "-l".to_owned(),
            pg_log.display().to_string(),
            "-w".to_owned(),
            "-t".to_owned(),
            "30".to_owned(),
            "-o".to_owned(),
            pg_opts,
            "start".to_owned(),
        ];
        if runner.supports_detached_worker() {
            // Avoid capturing stdout/stderr pipes when starting `pg_ctl`: on Windows the
            // background `postgres.exe` daemon inherits pipe handles and keeps them open after
            // `pg_ctl.exe` exits, causing piped `wait_with_output()` calls to hang indefinitely.
            let mut cmd = StdCommand::new(&pg_ctl_bin);
            cmd.args(&pg_start_args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let mut child = cmd.spawn().map_err(|e| {
                CliError::new(
                    DeployErrorCode::StackStartFailed,
                    format!("Failed spawning local PostgreSQL 17 (`pg_ctl start`): {e}"),
                )
            })?;
            let start_deadline = Instant::now() + Duration::from_secs(45);
            let status = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break st,
                    Ok(None) => {
                        if Instant::now() >= start_deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(CliError::new(
                                DeployErrorCode::StackStartFailed,
                                "Timed out after 45s waiting for `pg_ctl start` to launch local PostgreSQL 17.",
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Err(e) => {
                        return Err(CliError::new(
                            DeployErrorCode::StackStartFailed,
                            format!("Failed waiting on `pg_ctl start`: {e}"),
                        ));
                    }
                }
            };
            if !status.success() {
                let tail = std::fs::read_to_string(&pg_log)
                    .ok()
                    .map(|s| {
                        s.lines()
                            .rev()
                            .take(15)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                return Err(CliError::new(
                    DeployErrorCode::StackStartFailed,
                    format!(
                        "Failed to start local PostgreSQL 17 (exit {}): {}",
                        status.code().unwrap_or(-1),
                        tail.trim()
                    ),
                ));
            }
        } else {
            let start_out = runner.run(
                &CommandSpec::new(pg_ctl_bin.display().to_string())
                    .args(pg_start_args)
                    .timeout(Some(Duration::from_secs(45))),
            )?;
            if !start_out.success() {
                return Err(CliError::new(
                    DeployErrorCode::StackStartFailed,
                    format!(
                        "Failed to start local PostgreSQL 17: {}",
                        start_out.stderr.trim()
                    ),
                ));
            }
        }
    }

    // 4. Verify readiness and ensure database `botseat` exists.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let ready = runner.run(
            &CommandSpec::new(pg_isready_bin.display().to_string())
                .args([
                    "-h",
                    "127.0.0.1",
                    "-p",
                    &pg_port.to_string(),
                    "-U",
                    NATIVE_PG_USER,
                ])
                .timeout(Some(Duration::from_secs(5))),
        )?;
        if ready.success() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(CliError::new(
                DeployErrorCode::HealthTimeout,
                "Local PostgreSQL 17 started but did not become ready within 15s.",
            ));
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    // Idempotent `createdb` (ignores "already exists").
    let _ = runner.run(
        &CommandSpec::new(createdb_bin.display().to_string())
            .args([
                "-h",
                "127.0.0.1",
                "-p",
                &pg_port.to_string(),
                "-U",
                NATIVE_PG_USER,
                NATIVE_PG_DB,
            ])
            .env("PGPASSWORD", pg_password.clone())
            .timeout(Some(Duration::from_secs(15))),
    );

    let db_url =
        format!("postgres://{NATIVE_PG_USER}:{pg_password}@127.0.0.1:{pg_port}/{NATIVE_PG_DB}");
    file_env.insert("DATABASE_URL".to_owned(), db_url.clone());
    file_env.insert("BOTSEAT_NATIVE_PG_PORT".to_owned(), pg_port.to_string());
    file_env.insert("BOTSEAT_NATIVE_PG_MANAGED".to_owned(), "1".to_owned());
    Ok(db_url)
}

/// Start native `botseat-daemon` detached in the background and write its PID file.
pub fn start_native_daemon(
    paths: &InstallationPaths,
    file_env: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
) -> CliResult<u32> {
    if let Some(pid) = native_daemon_running_pid(paths) {
        return Ok(pid);
    }

    let daemon_bin = resolve_native_daemon_bin(paths, process_env).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::EngineUnavailable,
            "Native `botseat-daemon` binary not found next to `botseat`, under `<install_dir>/runtime/bin/`, or in PATH. Set `BOTSEAT_DAEMON_BIN` or place `botseat-daemon` alongside `botseat`.",
        )
    })?;

    ensure_dir_0700(&paths.native_run_dir())?;
    ensure_dir_0700(&paths.logs_dir())?;
    ensure_dir_0700(&paths.native_assets_dir())?;
    ensure_dir_0700(&paths.native_os_sandbox_root())?;

    let log_file = open_log_file_0600(&paths.native_daemon_log_file())?;
    let log_err = log_file.try_clone()?;

    let api_port = file_env
        .get("BOTSEAT_API_PORT")
        .or_else(|| file_env.get("BOTSEAT_PORT"))
        .map(String::as_str)
        .unwrap_or("8787");
    let bind_host = file_env
        .get("BOTSEAT_BIND_HOST")
        .or_else(|| file_env.get("BOTSEAT_SERVER_HOST"))
        .map(String::as_str)
        .unwrap_or("127.0.0.1");

    let mut cmd = StdCommand::new(&daemon_bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .current_dir(&paths.root);

    for (k, v) in file_env {
        cmd.env(k, v);
    }
    if let Some(ver) = file_env.get("BOTSEAT_VERSION") {
        cmd.env("BOTSEAT_RELEASE_VERSION", ver);
    }
    if !file_env.contains_key("BOTSEAT_WEB_ROOT")
        && paths.native_web_dir().join("index.html").is_file()
    {
        cmd.env(
            "BOTSEAT_WEB_ROOT",
            paths.native_web_dir().display().to_string(),
        );
    }
    #[cfg(unix)]
    if !file_env.contains_key("BOTSEAT_PI_BRIDGE_DIR")
        && file_env.get("BOTSEAT_SERVER_KIND").map(String::as_str)
            != Some("enterprise_employee_instance")
        && paths.native_pi_bridge_dir().join("index.ts").is_file()
    {
        cmd.env(
            "BOTSEAT_PI_BRIDGE_DIR",
            paths.native_pi_bridge_dir().display().to_string(),
        );
        if !file_env.contains_key("BOTSEAT_PI_BRIDGE_SOCKET") {
            cmd.env(
                "BOTSEAT_PI_BRIDGE_SOCKET",
                paths.native_pi_bridge_socket().display().to_string(),
            );
        }
    }
    if !file_env.contains_key("BOTSEAT_DB_MAX_CONNECTIONS")
        && !process_env.contains_key("BOTSEAT_DB_MAX_CONNECTIONS")
    {
        cmd.env("BOTSEAT_DB_MAX_CONNECTIONS", "10");
    }
    cmd.env("BOTSEAT_SERVER_HOST", bind_host)
        .env("BOTSEAT_PORT", api_port)
        .env(
            "BOTSEAT_ASSET_DIR",
            paths.native_assets_dir().display().to_string(),
        )
        .env(
            "BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT",
            file_env
                .get("BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT")
                .cloned()
                .unwrap_or_else(|| paths.native_os_sandbox_root().display().to_string()),
        )
        .env("BOTSEAT_DAEMON_ROLE", "all");

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid()` detaches daemon from CLI controlling terminal cleanly.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }

    let child = cmd.spawn().map_err(|e| {
        CliError::new(
            DeployErrorCode::StackStartFailed,
            format!(
                "Failed to spawn native botseat-daemon '{}': {e}",
                daemon_bin.display()
            ),
        )
    })?;
    let pid = child.id();
    write_atomic_0600(
        &paths.native_daemon_pid_file(),
        format!("{pid}\n").as_bytes(),
    )?;
    Ok(pid)
}

/// Run `botseat-daemon owner-credentials` natively (stdin-only, zero Docker).
pub fn run_native_owner_credentials(
    paths: &InstallationPaths,
    file_env: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
    stdin_bytes: Vec<u8>,
    runner: &dyn CommandRunner,
) -> CliResult<crate::process::CommandOutput> {
    let daemon_bin = resolve_native_daemon_bin(paths, process_env).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::OwnerCreateFailed,
            "Native `botseat-daemon` binary not found for owner-credentials setup.",
        )
    })?;

    let mut spec = CommandSpec::new(daemon_bin.display().to_string())
        .args(["owner-credentials"])
        .cwd(paths.root.clone())
        .timeout(Some(Duration::from_secs(30)));
    for (k, v) in file_env {
        spec = spec.env(k.clone(), v.clone());
    }
    spec.stdin = Some(stdin_bytes);
    runner.run(&spec)
}

/// Stop native `botseat-daemon` (graceful SIGTERM -> SIGKILL fallback) and managed local PG17.
pub fn stop_native_stack(
    paths: &InstallationPaths,
    file_env: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    stop_native_daemon_only(paths)?;

    let pgdata = paths.native_pgdata_dir();
    if pgdata.join("PG_VERSION").is_file()
        && let Some(pg_bin) = resolve_native_postgres_bin_dir(paths, process_env)
    {
        let pg_ctl = pg_bin.join(if cfg!(windows) {
            "pg_ctl.exe"
        } else {
            "pg_ctl"
        });
        let _ = runner.run(
            &CommandSpec::new(pg_ctl.display().to_string())
                .args(["-D", &pgdata.display().to_string(), "-m", "fast", "stop"])
                .timeout(Some(Duration::from_secs(30))),
        );
    }
    let _ = file_env;
    Ok(())
}

/// Gracefully stop ONLY the native `botseat-daemon` process (used by `restart`).
pub fn stop_native_daemon_only(paths: &InstallationPaths) -> CliResult<()> {
    let pid_file = paths.native_daemon_pid_file();
    if let Some(pid) = native_daemon_running_pid(paths) {
        terminate_pid_gracefully(pid, Duration::from_secs(15));
    }
    if pid_file.is_file() {
        let _ = std::fs::remove_file(&pid_file);
    }
    Ok(())
}

/// Check read-only whether the persisted native daemon PID is currently alive.
pub fn native_daemon_running_pid(paths: &InstallationPaths) -> Option<u32> {
    let raw = std::fs::read_to_string(paths.native_daemon_pid_file()).ok()?;
    let pid: u32 = raw.trim().parse().ok()?;
    if pid > 0 && is_pid_alive(pid) {
        Some(pid)
    } else {
        None
    }
}

/// Read the last `tail` lines from `<install_dir>/logs/daemon.log`.
pub fn read_native_daemon_logs(paths: &InstallationPaths, tail: usize) -> CliResult<String> {
    let log_path = paths.native_daemon_log_file();
    if !log_path.is_file() {
        return Ok(String::new());
    }
    let content = std::fs::read_to_string(&log_path)?;
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(tail);
    Ok(lines[start..].join("\n"))
}

fn open_log_file_0600(path: &Path) -> CliResult<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    Ok(opts.open(path)?)
}

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if let Ok(p) = i32::try_from(pid)
            && p > 0
        {
            // SAFETY: signal 0 checks process existence without sending a signal.
            let rc = unsafe { libc::kill(p, 0) };
            return rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        }
        false
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = StdCommand::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let s = String::from_utf8_lossy(&o.stdout);
                let needle = format!(",\"{pid}\",");
                s.lines().any(|line| line.contains(&needle))
            }
            _ => false,
        }
    }
}

fn safe_unix_pg_socket_dir(paths: &InstallationPaths) -> CliResult<PathBuf> {
    let preferred = paths.native_pg_socket_dir();
    let s = preferred.display().to_string();
    // macOS/Unix sun_path limit is ~104 bytes and `postgres -o` splits unquoted whitespace.
    if s.len() <= 90 && !s.chars().any(char::is_whitespace) {
        ensure_dir_0700(&preferred)?;
        return Ok(preferred);
    }
    use sha2::{Digest, Sha256};
    let hash = hex::encode(Sha256::digest(s.as_bytes()));
    let short_dir = std::env::temp_dir().join(format!("bs-pg-{}", &hash[..12]));
    ensure_dir_0700(&short_dir)?;
    Ok(short_dir)
}

fn terminate_pid_gracefully(pid: u32, grace: Duration) {
    #[cfg(unix)]
    {
        if let Ok(p) = i32::try_from(pid)
            && p > 0
        {
            unsafe {
                let _ = libc::kill(p, libc::SIGTERM);
            }
            let deadline = Instant::now() + grace;
            while Instant::now() < deadline {
                if !is_pid_alive(pid) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            unsafe {
                let _ = libc::kill(p, libc::SIGKILL);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = StdCommand::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if !is_pid_alive(pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn build_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz);
            for (name, data) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append_data(&mut header, *name, *data).unwrap();
            }
            builder.finish().unwrap();
        }
        gz.finish().unwrap()
    }

    #[test]
    fn native_paths_and_log_tail_work() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        std::fs::create_dir_all(paths.logs_dir()).unwrap();
        std::fs::write(
            paths.native_daemon_log_file(),
            "line1\nline2\nline3\nline4\n",
        )
        .unwrap();
        let tailed = read_native_daemon_logs(&paths, 2).unwrap();
        assert_eq!(tailed, "line3\nline4");
    }

    #[test]
    fn extracts_trimmed_portable_pg17_archive_and_rejects_traversal() {
        let initdb_name = if cfg!(windows) {
            "initdb.exe"
        } else {
            "initdb"
        };
        let pg_ctl_name = if cfg!(windows) {
            "pg_ctl.exe"
        } else {
            "pg_ctl"
        };
        let archive = build_tar_gz(&[
            (
                &format!("postgresql-17.12.0-test/bin/{initdb_name}"),
                b"fake-initdb",
            ),
            (
                &format!("postgresql-17.12.0-test/bin/{pg_ctl_name}"),
                b"fake-pg-ctl",
            ),
            ("postgresql-17.12.0-test/share/postgres.bki", b"bki-catalog"),
            ("postgresql-17.12.0-test/include/postgres.h", b"skip-header"),
            ("postgresql-17.12.0-test/share/doc/readme.txt", b"skip-doc"),
            ("postgresql-17.12.0-test/share/man/man1/psql.1", b"skip-man"),
        ]);

        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("postgres");
        extract_portable_pg17_archive(&archive, &dst).unwrap();
        assert!(dst.join("bin").join(initdb_name).is_file());
        assert!(dst.join("bin").join(pg_ctl_name).is_file());
        assert!(dst.join("share/postgres.bki").is_file());
        assert!(!dst.join("include").exists());
        assert!(!dst.join("share/doc").exists());
        assert!(!dst.join("share/man").exists());

        // Safe intra-archive hardlink (like PostgreSQL `share/timezone/UTC -> Etc/UTC`) succeeds.
        let mut gz_hl = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz_hl);
            for (name, data) in [
                (
                    format!("postgresql-17.12.0-test/bin/{initdb_name}"),
                    b"fake-initdb".as_slice(),
                ),
                (
                    format!("postgresql-17.12.0-test/bin/{pg_ctl_name}"),
                    b"fake-pg-ctl".as_slice(),
                ),
                (
                    "postgresql-17.12.0-test/share/timezone/Etc/UTC".to_owned(),
                    b"tzdata".as_slice(),
                ),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append_data(&mut header, name, data).unwrap();
            }
            let mut hl = tar::Header::new_gnu();
            hl.set_entry_type(tar::EntryType::Link);
            hl.set_size(0);
            hl.set_mode(0o644);
            builder
                .append_link(
                    &mut hl,
                    "postgresql-17.12.0-test/share/timezone/UTC",
                    "postgresql-17.12.0-test/share/timezone/Etc/UTC",
                )
                .unwrap();
            builder.finish().unwrap();
        }
        let hl_bytes = gz_hl.finish().unwrap();
        let hl_dst = tmp.path().join("pg-hl");
        extract_portable_pg17_archive(&hl_bytes, &hl_dst).unwrap();
        assert_eq!(
            std::fs::read(hl_dst.join("share/timezone/UTC")).unwrap(),
            b"tzdata"
        );

        // Traversal entry must fail closed.
        let mut gz_bad = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz_bad);
            let mut header = tar::Header::new_gnu();
            let data = b"evil";
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            let name = b"../escape.txt";
            header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name);
            header.set_cksum();
            builder.append(&header, &data[..]).unwrap();
            builder.finish().unwrap();
        }
        let bad = gz_bad.finish().unwrap();
        let err = extract_portable_pg17_archive(&bad, &tmp.path().join("bad")).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::AssetVerificationFailed);
    }

    #[test]
    fn applies_low_memory_postgres_config_idempotently() {
        let tmp = tempfile::tempdir().unwrap();
        let pgdata = tmp.path().join("pgdata");
        std::fs::create_dir_all(&pgdata).unwrap();
        std::fs::write(pgdata.join("postgresql.conf"), "# default pg conf\n").unwrap();

        apply_low_memory_postgres_config(&pgdata).unwrap();
        apply_low_memory_postgres_config(&pgdata).unwrap();

        let managed = std::fs::read_to_string(pgdata.join(BOTSEAT_MANAGED_PG_CONF)).unwrap();
        assert!(managed.contains("shared_buffers = 32MB"));
        assert!(managed.contains("max_connections = 30"));
        assert!(managed.contains("max_wal_size = 128MB"));
        assert!(managed.contains("synchronous_commit = on"));

        let main_conf = std::fs::read_to_string(pgdata.join("postgresql.conf")).unwrap();
        assert_eq!(
            main_conf
                .matches("include_if_exists = 'botseat-managed.conf'")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn provisions_portable_pg17_from_file_url_and_enforces_sha256() {
        let initdb_name = if cfg!(windows) {
            "initdb.exe"
        } else {
            "initdb"
        };
        let pg_ctl_name = if cfg!(windows) {
            "pg_ctl.exe"
        } else {
            "pg_ctl"
        };
        let archive = build_tar_gz(&[
            (
                &format!("postgresql-17.12.0-test/bin/{initdb_name}"),
                b"fake-initdb",
            ),
            (
                &format!("postgresql-17.12.0-test/bin/{pg_ctl_name}"),
                b"fake-pg-ctl",
            ),
            ("postgresql-17.12.0-test/share/postgres.bki", b"bki"),
        ]);
        let good_sha = sha256_hex(&archive);

        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("pg17.tar.gz");
        std::fs::write(&archive_path, &archive).unwrap();

        let paths = InstallationPaths::new(tmp.path().join("inst"));

        // Wrong SHA-256 must fail closed and leave no partial directory.
        let mut bad_env = BTreeMap::new();
        bad_env.insert(
            "BOTSEAT_PG17_ARCHIVE_URL".to_owned(),
            format!("file://{}", archive_path.display()),
        );
        bad_env.insert("BOTSEAT_PG17_ARCHIVE_SHA256".to_owned(), "0".repeat(64));
        let err = ensure_portable_postgres_installed(&paths, &bad_env)
            .await
            .unwrap_err();
        assert_eq!(err.code, DeployErrorCode::AssetVerificationFailed);
        assert!(!paths.native_postgres_bin_dir().exists());

        // Matching SHA-256 installs cleanly into `<install_dir>/runtime/postgres/bin`.
        let mut ok_env = BTreeMap::new();
        ok_env.insert(
            "BOTSEAT_PG17_ARCHIVE_URL".to_owned(),
            format!("file://{}", archive_path.display()),
        );
        ok_env.insert("BOTSEAT_PG17_ARCHIVE_SHA256".to_owned(), good_sha);
        let bin_dir = ensure_portable_postgres_installed(&paths, &ok_env)
            .await
            .unwrap();
        assert_eq!(bin_dir, paths.native_postgres_bin_dir());
        assert!(bin_dir.join(initdb_name).is_file());
        assert!(bin_dir.join(pg_ctl_name).is_file());
    }
}

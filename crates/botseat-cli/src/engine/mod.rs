//! Container engine provider abstraction (`ExternalEngine`, `ManagedLimaEngine`, `ManagedWslEngine`),
//! host resource detection, and engine selection (strictly locking `manifest.engine.kind`).

pub mod external;
pub mod managed;
pub mod native;
pub mod upgrade;

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::args::EngineSelector;
use crate::config::manifest::{EngineKind, InstallationManifest};
use crate::config::paths::InstallationPaths;
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandOutput, CommandRunner, CommandSpec};

pub const MIN_COMPOSE_MAJOR: u64 = 2;
pub const MIN_COMPOSE_MINOR: u64 = 20;

/// Runtime readiness state of a container engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EngineState {
    Ready,
    Stopped,
    NeedsSetup,
    Unsupported,
}

impl EngineState {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Stopped => "stopped",
            Self::NeedsSetup => "needs-setup",
            Self::Unsupported => "unsupported",
        }
    }
}

/// Snapshot returned by `botseat engine status --json` and `status --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineDetection {
    pub kind: EngineKind,
    pub state: EngineState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<DeployErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compose_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cgroup_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Unified container engine interface.
pub trait EngineProvider: Send + Sync {
    fn kind(&self) -> EngineKind;
    fn detect(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection>;
    fn ensure_ready(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection>;
    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()>;
    fn remove(&self, runner: &dyn CommandRunner, purge_data: bool) -> CliResult<()>;

    /// Build a `CommandSpec` for running `docker <args...>` inside this engine (stripping
    /// conflicting host `DOCKER_HOST` / `DOCKER_CONTEXT` for managed engines).
    fn docker_command(&self, args: &[String]) -> CommandSpec;

    /// Build a `CommandSpec` for `docker compose` with project name, `.env`, and compose files.
    fn compose_command(
        &self,
        paths: &InstallationPaths,
        project_name: &str,
        compose_files: &[String],
        extra_args: &[String],
    ) -> CommandSpec {
        let mut args = vec!["compose".to_owned()];
        args.push("--project-name".to_owned());
        args.push(project_name.to_owned());
        if paths.env_file().is_file() {
            args.push("--env-file".to_owned());
            args.push(paths.env_file().display().to_string());
        }
        for f in compose_files {
            args.push("-f".to_owned());
            args.push(f.clone());
        }
        args.extend(extra_args.iter().cloned());
        self.docker_command(&args).cwd(paths.root.clone())
    }

    /// Execute a docker command directly.
    fn run_docker(&self, runner: &dyn CommandRunner, args: &[String]) -> CliResult<CommandOutput> {
        runner.run(&self.docker_command(args))
    }

    /// Apply (or clear) Docker daemon HTTP/HTTPS/NO_PROXY systemd drop-in inside managed engine.
    fn apply_docker_proxy_drop_in(
        &self,
        _runner: &dyn CommandRunner,
        _http_proxy: Option<&str>,
        _https_proxy: Option<&str>,
        _no_proxy: &str,
    ) -> CliResult<()> {
        Ok(())
    }

    /// Map loopback proxy host (`127.0.0.1` / `localhost`) to the engine's host-reachable address.
    fn loopback_proxy_host(&self, runner: &dyn CommandRunner) -> String;
}

/// Resolve the active `EngineProvider` for an installation, locking `manifest.engine.kind` once set.
pub fn resolve_engine_provider(
    selector: EngineSelector,
    manifest: Option<&InstallationManifest>,
    paths: &InstallationPaths,
    runner: &dyn CommandRunner,
) -> CliResult<Arc<dyn EngineProvider>> {
    resolve_engine_provider_inner(selector, manifest, paths, None, runner)
}

/// Resolve the active `EngineProvider` with an explicit API port and target `SandboxProviderKind`.
///
/// Key rule (`Spec 007.2`): on a fresh installation, when `selector == EngineSelector::Auto` and
/// the user does NOT use a local Docker container computer (`!sandbox_provider.requires_local_computer_container()`),
/// default to `EngineKind::Native` (container-free native installation on macOS/Windows/Linux).
pub fn resolve_engine_provider_for_sandbox(
    selector: EngineSelector,
    sandbox_provider: botseat_core::SandboxProviderKind,
    manifest: Option<&InstallationManifest>,
    paths: &InstallationPaths,
    api_port: u16,
    runner: &dyn CommandRunner,
) -> CliResult<Arc<dyn EngineProvider>> {
    if let Some(m) = manifest {
        return resolve_engine_provider_with_port(selector, Some(m), paths, api_port, runner);
    }
    match selector {
        EngineSelector::Native => Ok(Arc::new(native::NativeEngine::new(paths.clone()))),
        EngineSelector::Auto if sandbox_provider.prefers_native_engine() => {
            Ok(Arc::new(native::NativeEngine::new(paths.clone())))
        }
        _ => resolve_engine_provider_with_port(selector, None, paths, api_port, runner),
    }
}

/// Resolve the active `EngineProvider` with an explicit API port for managed Lima port-forwarding.
pub fn resolve_engine_provider_with_port(
    selector: EngineSelector,
    manifest: Option<&InstallationManifest>,
    paths: &InstallationPaths,
    api_port: u16,
    runner: &dyn CommandRunner,
) -> CliResult<Arc<dyn EngineProvider>> {
    resolve_engine_provider_inner(selector, manifest, paths, Some(api_port), runner)
}

fn resolve_engine_provider_inner(
    selector: EngineSelector,
    manifest: Option<&InstallationManifest>,
    paths: &InstallationPaths,
    explicit_api_port: Option<u16>,
    runner: &dyn CommandRunner,
) -> CliResult<Arc<dyn EngineProvider>> {
    if let Some(m) = manifest {
        // Strict lock: existing installation MUST NOT silently switch engine kind.
        let locked = m.engine.kind;
        match (selector, locked) {
            (EngineSelector::Native, k) if !k.is_native() => {
                return Err(CliError::invalid_input(format!(
                    "Existing installation is locked to `{}` engine and cannot switch to `native`.",
                    locked.as_str()
                )));
            }
            (EngineSelector::External, k) if k.is_managed() || k.is_native() => {
                return Err(CliError::invalid_input(format!(
                    "Existing installation is locked to `{}` engine and cannot switch to `external`.",
                    locked.as_str()
                )));
            }
            (EngineSelector::Managed, EngineKind::External | EngineKind::Native) => {
                return Err(CliError::invalid_input(format!(
                    "Existing installation is locked to `{}` engine and cannot switch to `managed`.",
                    locked.as_str()
                )));
            }
            _ => {}
        }
        return Ok(provider_for_kind_inner(locked, paths, explicit_api_port));
    }

    match selector {
        EngineSelector::Native => Ok(Arc::new(native::NativeEngine::new(paths.clone()))),
        EngineSelector::External => Ok(Arc::new(external::ExternalEngine)),
        EngineSelector::Managed => default_managed_provider_inner(paths, explicit_api_port),
        EngineSelector::Auto => {
            let ext = external::ExternalEngine;
            if let Ok(det) = ext.detect(runner)
                && det.state == EngineState::Ready
            {
                return Ok(Arc::new(ext));
            }
            if let Ok(managed) = default_managed_provider_inner(paths, explicit_api_port) {
                return Ok(managed);
            }
            Ok(Arc::new(ext))
        }
    }
}

pub fn provider_for_kind(kind: EngineKind, paths: &InstallationPaths) -> Arc<dyn EngineProvider> {
    provider_for_kind_inner(kind, paths, None)
}

pub fn provider_for_kind_with_port(
    kind: EngineKind,
    paths: &InstallationPaths,
    api_port: u16,
) -> Arc<dyn EngineProvider> {
    provider_for_kind_inner(kind, paths, Some(api_port))
}

fn provider_for_kind_inner(
    kind: EngineKind,
    paths: &InstallationPaths,
    explicit_api_port: Option<u16>,
) -> Arc<dyn EngineProvider> {
    match kind {
        EngineKind::Native => Arc::new(native::NativeEngine::new(paths.clone())),
        EngineKind::External => Arc::new(external::ExternalEngine),
        EngineKind::ManagedLima => {
            let engine = managed::ManagedLimaEngine::new(paths.clone());
            let engine = match explicit_api_port {
                Some(port) => engine.with_explicit_api_port(port),
                None => engine,
            };
            Arc::new(engine)
        }
        EngineKind::ManagedWsl => Arc::new(managed::ManagedWslEngine::new(paths.clone())),
    }
}

pub fn default_managed_provider(paths: &InstallationPaths) -> CliResult<Arc<dyn EngineProvider>> {
    default_managed_provider_inner(paths, None)
}

pub fn default_managed_provider_with_port(
    paths: &InstallationPaths,
    api_port: u16,
) -> CliResult<Arc<dyn EngineProvider>> {
    default_managed_provider_inner(paths, Some(api_port))
}

fn default_managed_provider_inner(
    paths: &InstallationPaths,
    explicit_api_port: Option<u16>,
) -> CliResult<Arc<dyn EngineProvider>> {
    if cfg!(target_os = "macos") {
        let engine = managed::ManagedLimaEngine::new(paths.clone());
        let engine = match explicit_api_port {
            Some(port) => engine.with_explicit_api_port(port),
            None => engine,
        };
        Ok(Arc::new(engine))
    } else if cfg!(target_os = "windows") {
        Ok(Arc::new(managed::ManagedWslEngine::new(paths.clone())))
    } else {
        Err(CliError::new(
            DeployErrorCode::EngineUnavailable,
            "Managed engine is only supported on macOS (Lima) and Windows x64 (WSL2). Install Docker Engine on Linux and use `--engine external`.",
        ))
    }
}

/// Host hardware resource snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResources {
    pub memory_bytes: u64,
    pub cpu_cores: u32,
    pub free_disk_bytes: u64,
}

/// Compute default `computerMemory` (75% of engine/host memory capped at 12 GiB, min 1 GiB)
/// and `desktopMemory` (capped at 10 GiB and strictly less than `computerMemory`).
pub fn default_memory_limits(engine_memory_bytes: u64) -> (u64, u64) {
    const GIB: u64 = 1024 * 1024 * 1024;
    let max_75 = (engine_memory_bytes * 3) / 4;
    let computer = max_75.clamp(GIB, 12 * GIB);
    let desktop_cap = (computer.saturating_sub(GIB)).max(GIB);
    let desktop = if computer <= GIB {
        GIB / 2
    } else {
        desktop_cap.min(10 * GIB)
    };
    (computer, desktop)
}

/// Compute default worker concurrency `min(8, max(1, cpus))`.
pub fn default_worker_concurrency(cpus: u32) -> u32 {
    cpus.clamp(1, 8)
}

/// Detect host memory, logical CPU cores, and free disk space at `path`.
pub fn detect_host_resources(path: &Path) -> HostResources {
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4);
    let memory_bytes = detect_host_memory_bytes().unwrap_or(8 * 1024 * 1024 * 1024);
    let free_disk_bytes = detect_free_disk_bytes(path).unwrap_or(20 * 1024 * 1024 * 1024);
    HostResources {
        memory_bytes,
        cpu_cores,
        free_disk_bytes,
    }
}

#[cfg(target_os = "macos")]
fn detect_host_memory_bytes() -> Option<u64> {
    let mut mem: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    let name = c"hw.memsize";
    // SAFETY: sysctlbyname with valid C string and u64 output buffer.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut mem as *mut u64).cast::<libc::c_void>(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && mem > 0 { Some(mem) } else { None }
}

#[cfg(target_os = "linux")]
fn detect_host_memory_bytes() -> Option<u64> {
    let content = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn detect_host_memory_bytes() -> Option<u64> {
    None
}

#[cfg(unix)]
fn detect_free_disk_bytes(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let probe = if path.exists() {
        path
    } else {
        path.parent()
            .filter(|p| p.exists())
            .unwrap_or(Path::new("/"))
    };
    let cpath = CString::new(probe.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: statvfs on valid null-terminated path.
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
    if rc == 0 {
        #[allow(clippy::unnecessary_cast)]
        Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    } else {
        None
    }
}

#[cfg(not(unix))]
fn detect_free_disk_bytes(_path: &Path) -> Option<u64> {
    None
}

/// Parse Docker Compose version string (e.g. `v2.29.7`, `v5.6.1`, `2.24.0`) and verify >= v2.20.
pub fn is_compose_version_supported(raw: &str) -> bool {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let mut parts = cleaned.split('.');
    let major: u64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor: u64 = parts
        .next()
        .and_then(|p| p.split('-').next())
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    major > MIN_COMPOSE_MAJOR || (major == MIN_COMPOSE_MAJOR && minor >= MIN_COMPOSE_MINOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::MockCommandRunner;

    #[test]
    fn compose_version_check_and_engine_lock_work() {
        assert!(is_compose_version_supported("v2.20.0"));
        assert!(is_compose_version_supported("v5.6.1"));
        assert!(!is_compose_version_supported("v2.19.9"));
        assert!(!is_compose_version_supported("v1.29.2"));

        let manifest = InstallationManifest::new(
            "0.1.0",
            "jingyi0605/BotSeat",
            "https://example.com/compose.yaml",
            "botseat",
            EngineKind::External,
        );
        let runner = MockCommandRunner::new();
        let paths = InstallationPaths::new(std::env::temp_dir().join("botseat-test-engine"));
        let err =
            resolve_engine_provider(EngineSelector::Managed, Some(&manifest), &paths, &runner)
                .err()
                .expect("must refuse switching locked engine");
        assert_eq!(err.exit_code(), 2);

        // Spec 007.2: Fresh installs without local Docker container computer default to Native.
        for sp in [
            botseat_core::SandboxProviderKind::OsSandbox,
            botseat_core::SandboxProviderKind::None,
            botseat_core::SandboxProviderKind::Wuying,
            botseat_core::SandboxProviderKind::E2b,
        ] {
            let p = resolve_engine_provider_for_sandbox(
                EngineSelector::Auto,
                sp,
                None,
                &paths,
                8787,
                &runner,
            )
            .unwrap();
            assert_eq!(p.kind(), EngineKind::Native, "sandbox={}", sp.as_str());
        }

        // Fresh Docker sandbox installs remain on container engine (not Native).
        let docker_p = resolve_engine_provider_for_sandbox(
            EngineSelector::Auto,
            botseat_core::SandboxProviderKind::Docker,
            None,
            &paths,
            8787,
            &runner,
        )
        .unwrap();
        assert_ne!(docker_p.kind(), EngineKind::Native);

        // Locked native manifest refuses switching to external Docker.
        let native_manifest = InstallationManifest::new(
            "0.1.0",
            "jingyi0605/BotSeat",
            "native://local",
            "botseat",
            EngineKind::Native,
        );
        let switch_err = resolve_engine_provider_for_sandbox(
            EngineSelector::External,
            botseat_core::SandboxProviderKind::OsSandbox,
            Some(&native_manifest),
            &paths,
            8787,
            &runner,
        )
        .err()
        .expect("must refuse switching locked native install to external");
        assert_eq!(switch_err.exit_code(), 2);
    }
}

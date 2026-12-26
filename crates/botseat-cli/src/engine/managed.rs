//! Managed container engines:
//! - `ManagedLimaEngine` (macOS 13.5+ Apple Virtualization VM `botseat-lima`, self-installed under `<install_dir>/engine/`)
//! - `ManagedWslEngine` (Windows x64 private WSL2 distro `botseat-engine`, self-installed under `<install_dir>/engine/`)

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::atomic::{ensure_dir_0700, write_atomic_0600};
use crate::config::manifest::{DeployState, EngineKind};
use crate::config::paths::InstallationPaths;
use crate::engine::{
    EngineDetection, EngineProvider, EngineState, detect_host_resources,
    is_compose_version_supported,
};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::i18n::{
    Language, ManagedEngineMessage, current_managed_language, managed_engine_message,
    retry_with_original_api_port,
};
use crate::process::{CommandRunner, CommandSpec};
use crate::release::assets::{
    EngineAssetConfig, WINDOWS_ENGINE_ASSET_NAME, current_macos_engine_assets,
    download_engine_asset, sha256_file_streaming,
};

pub const DEFAULT_LIMA_INSTANCE: &str = "botseat-lima";
pub const DEFAULT_WSL_DISTRO: &str = "botseat-engine";
pub const DEFAULT_API_PORT: u16 = 8787;
pub const DEFAULT_VIEWER_PORT_START: u16 = 6200;
pub const DEFAULT_VIEWER_PORT_END: u16 = 6299;
const RUNTIME_SHA_RECORD: &str = "botseat-runtime.sha256";
const REBOOT_CLOCK_SKEW_MS: i64 = 5_000;
const WSL_UPDATE_TIMEOUT: Duration = Duration::from_secs(120);
const WSL_NETWORKING_PROBE: &str = "/usr/bin/wslinfo";
const WSL_OPTIONAL_FEATURES_QUERY: &str = "$features=@(Get-CimInstance Win32_OptionalFeature -Filter \"Name='Microsoft-Windows-Subsystem-Linux' OR Name='VirtualMachinePlatform'\"); $vm=@($features | Where-Object { $_.Name -eq 'VirtualMachinePlatform' -and $_.InstallState -eq 1 }).Count -gt 0; $wsl=@($features | Where-Object { $_.Name -eq 'Microsoft-Windows-Subsystem-Linux' -and $_.InstallState -eq 1 }).Count -gt 0; if (-not $vm) { 'disabled' } elseif ($wsl) { 'enabled' } else { 'vm-only' }";
const WSL_VIRTUALIZATION_QUERY: &str = "$hostInfo=Get-CimInstance Win32_ComputerSystem; $cpu=Get-CimInstance Win32_Processor; if ($hostInfo.HypervisorPresent -eq $false -and $cpu.VirtualizationFirmwareEnabled -contains $false) { 'disabled' }";

/// Return true if `port` is a valid BotSeat API port (1..=65535 and outside viewer ports 6200..=6299).
pub const fn is_valid_api_port(port: u16) -> bool {
    port >= 1 && (port < DEFAULT_VIEWER_PORT_START || port > DEFAULT_VIEWER_PORT_END)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LimaOwnerRecord {
    directory: String,
    #[serde(default)]
    api_port: Option<u16>,
    #[serde(default)]
    ready: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimaInstanceStatus {
    Running,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NatProbeOutcome {
    Nat,
    NonNat,
    Unavailable,
}

/// Outcome of strictly read-only `.wslconfig` `[wsl2].networkingMode` inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WslConfigNetworkOutcome {
    Nat,
    NonNat,
    Undeterminable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WslRegistration {
    Missing,
    Owned,
    Foreign,
    WrongVersion,
    Unknown,
    PowershellUnavailable,
}

fn is_real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn path_exists_no_follow(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn clean_wsl_output(raw: &str) -> String {
    raw.replace('\0', "")
        .trim_start_matches('\u{FEFF}')
        .to_owned()
}

fn has_missing_wsl_feature(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("0x8007019e")
        || lower.contains("wsl_e_wsl_optional_component_required")
        || lower.contains("wsl_e_wsl_not_installed")
}

fn is_valid_wsl_mode_token(mode: &str) -> bool {
    !mode.is_empty()
        && mode
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Decode a `.wslconfig` byte buffer supporting UTF-16LE BOM, UTF-16BE BOM, and UTF-8 (with optional BOM).
/// Returns `None` if decoding fails or the decoded text contains embedded NUL bytes.
pub fn decode_wslconfig(bytes: &[u8]) -> Option<String> {
    let text = if bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] == 0xfe {
        let rest = &bytes[2..];
        if rest.len() % 2 != 0 {
            return None;
        }
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).ok()?
    } else if bytes.len() >= 2 && bytes[0] == 0xfe && bytes[1] == 0xff {
        let rest = &bytes[2..];
        if rest.len() % 2 != 0 {
            return None;
        }
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).ok()?
    } else {
        let s = String::from_utf8(bytes.to_vec()).ok()?;
        s.strip_prefix('\u{FEFF}').unwrap_or(&s).to_owned()
    };
    if text.contains('\0') {
        None
    } else {
        Some(text)
    }
}

/// Strictly read-only inspection of `[wsl2].networkingMode` inside `.wslconfig`.
/// Never creates or modifies the file.
pub fn inspect_wslconfig_networking(config_path: Option<&Path>) -> WslConfigNetworkOutcome {
    let Some(path) = config_path else {
        return WslConfigNetworkOutcome::Undeterminable;
    };
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return WslConfigNetworkOutcome::Nat;
        }
        Err(_) => return WslConfigNetworkOutcome::Undeterminable,
        Ok(_) => {}
    }
    let Ok(raw) = std::fs::read(path) else {
        return WslConfigNetworkOutcome::Undeterminable;
    };
    let Some(text) = decode_wslconfig(&raw) else {
        return WslConfigNetworkOutcome::Undeterminable;
    };

    let mut in_wsl2 = false;
    let mut mode: Option<String> = None;
    for raw_line in text.split('\n') {
        let trimmed = raw_line.trim_end_matches('\r').trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[')
            && let Some(end_idx) = rest.find(']')
        {
            let after = rest[end_idx + 1..].trim();
            if after.is_empty() || after.starts_with('#') || after.starts_with(';') {
                let section = rest[..end_idx].trim();
                in_wsl2 = section.eq_ignore_ascii_case("wsl2");
                continue;
            }
        }
        if !in_wsl2 {
            continue;
        }
        let Some(sep) = trimmed.find('=') else {
            continue;
        };
        if sep == 0 {
            continue;
        }
        let key = trimmed[..sep].trim();
        if !key.eq_ignore_ascii_case("networkingmode") {
            continue;
        }
        let raw_val = &trimmed[sep + 1..];
        let cleaned = match raw_val.find(['#', ';']) {
            Some(idx) => &raw_val[..idx],
            None => raw_val,
        };
        mode = Some(cleaned.trim().to_ascii_lowercase());
    }

    match mode.as_deref() {
        None | Some("nat") => WslConfigNetworkOutcome::Nat,
        Some(m) if is_valid_wsl_mode_token(m) => WslConfigNetworkOutcome::NonNat,
        Some(_) => WslConfigNetworkOutcome::Undeterminable,
    }
}

fn normalize_windows_path(raw: &str) -> String {
    let stripped = raw.trim().strip_prefix(r"\\?\").unwrap_or(raw.trim());
    stripped
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn system_boot_time_ms() -> Option<i64> {
    #[cfg(target_os = "macos")]
    {
        let mut tv = libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        };
        let mut size = std::mem::size_of::<libc::timeval>();
        let name = c"kern.boottime";
        // SAFETY: sysctlbyname with valid C string and libc::timeval output buffer.
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut tv as *mut libc::timeval).cast::<libc::c_void>(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc == 0 && tv.tv_sec > 0 {
            let secs_ms = tv.tv_sec.saturating_mul(1000);
            let usecs_ms = i64::from(tv.tv_usec) / 1000;
            return Some(secs_ms.saturating_add(usecs_ms));
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        let content = std::fs::read_to_string("/proc/uptime").ok()?;
        let secs: f64 = content.split_whitespace().next()?.parse().ok()?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        Some(now_ms.saturating_sub((secs * 1000.0) as i64))
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetTickCount64() -> u64;
        }
        let uptime_ms = unsafe { GetTickCount64() } as i64;
        Some(
            chrono::Utc::now()
                .timestamp_millis()
                .saturating_sub(uptime_ms),
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

fn wsl_registration_query(distro_name: &str) -> String {
    let escaped = distro_name.replace('\'', "''");
    format!(
        "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); $ErrorActionPreference='Stop'; $key='HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Lxss'; if (Test-Path -LiteralPath $key) {{ Get-ChildItem -LiteralPath $key | Get-ItemProperty | Where-Object {{ $_.DistributionName -eq '{escaped}' }} | Select-Object BasePath,Version | ConvertTo-Json -Compress }}"
    )
}

fn blocked_detection(
    kind: EngineKind,
    state: EngineState,
    code: DeployErrorCode,
    name: Option<String>,
    detail: impl Into<String>,
) -> EngineDetection {
    EngineDetection {
        kind,
        state,
        code: Some(code),
        name,
        docker_version: None,
        compose_version: None,
        cgroup_version: None,
        memory_bytes: None,
        cpu_cores: None,
        detail: Some(detail.into()),
    }
}

/// Download and verify required managed-engine assets for `kind` into `<install_dir>/engine/assets/`.
pub async fn ensure_managed_engine_assets(
    kind: EngineKind,
    paths: &InstallationPaths,
    config: &EngineAssetConfig,
) -> CliResult<()> {
    match kind {
        EngineKind::ManagedLima => {
            let engine = ManagedLimaEngine::new(paths.clone());
            engine.ensure_assets_ready(config).await?;
            Ok(())
        }
        EngineKind::ManagedWsl => {
            let engine = ManagedWslEngine::new(paths.clone());
            engine.ensure_assets_ready(config).await?;
            Ok(())
        }
        EngineKind::External | EngineKind::Native => Ok(()),
    }
}

/// macOS managed Lima container engine (`managed-lima`).
#[derive(Debug, Clone)]
pub struct ManagedLimaEngine {
    pub instance_name: String,
    pub paths: InstallationPaths,
    pub api_port: u16,
    explicit_api_port: Option<u16>,
    language: Option<Language>,
}

impl Default for ManagedLimaEngine {
    fn default() -> Self {
        Self::new(InstallationPaths::new(std::env::temp_dir().join("botseat")))
    }
}

impl ManagedLimaEngine {
    pub fn new(paths: InstallationPaths) -> Self {
        Self {
            instance_name: DEFAULT_LIMA_INSTANCE.to_owned(),
            paths,
            api_port: DEFAULT_API_PORT,
            explicit_api_port: None,
            language: None,
        }
    }

    pub fn with_api_port(mut self, api_port: u16) -> Self {
        self.api_port = api_port;
        self
    }

    pub fn with_explicit_api_port(mut self, api_port: u16) -> Self {
        self.api_port = api_port;
        self.explicit_api_port = Some(api_port);
        self
    }

    pub fn with_language(mut self, lang: Language) -> Self {
        self.language = Some(lang);
        self
    }

    fn effective_language(&self) -> Language {
        self.language.unwrap_or_else(current_managed_language)
    }

    fn msg(&self, message: ManagedEngineMessage) -> &'static str {
        managed_engine_message(self.effective_language(), message)
    }

    /// Download and verify macOS Lima runtime archive and Ubuntu Jammy cloud image.
    pub async fn ensure_assets_ready(
        &self,
        config: &EngineAssetConfig,
    ) -> CliResult<(PathBuf, PathBuf)> {
        let assets_dir = self.paths.engine_assets_dir();
        let (runtime_name, image_name) = current_macos_engine_assets();
        let runtime_path = download_engine_asset(&assets_dir, runtime_name, config).await?;
        let image_path = download_engine_asset(&assets_dir, image_name, config).await?;
        Ok((runtime_path, image_path))
    }

    pub fn has_private_runtime(&self) -> bool {
        self.paths.lima_executable().is_file()
    }

    fn verify_runtime_integrity(&self) -> CliResult<()> {
        let exe = self.paths.lima_executable();
        let record = self.paths.lima_runtime_dir().join(RUNTIME_SHA_RECORD);
        if !exe.is_file() || !record.is_file() {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Managed Lima runtime integrity record missing under `{}`.",
                    self.paths.lima_runtime_dir().display()
                ),
            ));
        }
        let expected = std::fs::read_to_string(&record)
            .map_err(|e| {
                CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!("Failed to read Lima runtime integrity record: {e}"),
                )
            })?
            .trim()
            .to_owned();
        let actual = sha256_file_streaming(&exe)?;
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Managed Lima runtime binary failed SHA-256 integrity check.",
            ));
        }
        Ok(())
    }

    fn extract_and_verify_runtime(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        let runtime_dir = self.paths.lima_runtime_dir();
        if runtime_dir.exists() {
            return self.verify_runtime_integrity();
        }
        self.install_runtime_from_archive(runner, None)
    }

    /// Extract and verify a freshly downloaded Lima runtime archive, atomically replacing any
    /// existing `lima-runtime/` directory and preserving the previous directory inside `backup_dir`
    /// for rollback.
    pub fn extract_and_verify_runtime_replace(
        &self,
        runner: &dyn CommandRunner,
        backup_dir: &Path,
    ) -> CliResult<()> {
        self.install_runtime_from_archive(runner, Some(backup_dir))
    }

    fn install_runtime_from_archive(
        &self,
        runner: &dyn CommandRunner,
        backup_dir: Option<&Path>,
    ) -> CliResult<()> {
        let runtime_dir = self.paths.lima_runtime_dir();
        let (runtime_asset_name, _) = current_macos_engine_assets();
        let archive_path = self.paths.engine_assets_dir().join(runtime_asset_name);
        if !archive_path.is_file() {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Managed Lima runtime archive not found at `{}`. Download engine assets first.",
                    archive_path.display()
                ),
            ));
        }

        ensure_dir_0700(&self.paths.engine_dir())?;
        let staged = self.paths.engine_dir().join(format!(
            ".lima-runtime-{}",
            &uuid::Uuid::new_v4().to_string()[..8]
        ));
        ensure_dir_0700(&staged)?;

        let extract_res = (|| -> CliResult<()> {
            let tar_out = runner.run(
                &CommandSpec::new("/usr/bin/tar")
                    .args([
                        "-xzf",
                        &archive_path.display().to_string(),
                        "-C",
                        &staged.display().to_string(),
                    ])
                    .timeout(Some(Duration::from_secs(120))),
            )?;
            if !tar_out.success() {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!(
                        "Failed to extract managed Lima runtime archive: {}",
                        tar_out.stderr.trim()
                    ),
                ));
            }

            let staged_limactl = staged.join("bin").join("limactl");
            if !staged_limactl.is_file() {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    "Extracted Lima runtime archive is missing `bin/limactl`.",
                ));
            }

            if cfg!(target_os = "macos") {
                let cs_out = runner.run(
                    &CommandSpec::new("/usr/bin/codesign")
                        .args([
                            "--verify",
                            "--strict",
                            &staged_limactl.display().to_string(),
                        ])
                        .timeout(Some(Duration::from_secs(15))),
                )?;
                if !cs_out.success() {
                    return Err(CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        format!(
                            "Managed Lima binary failed macOS codesign verification: {}",
                            cs_out.stderr.trim()
                        ),
                    ));
                }
            }

            let digest = sha256_file_streaming(&staged_limactl)?;
            write_atomic_0600(&staged.join(RUNTIME_SHA_RECORD), digest.as_bytes())?;

            let prev_backup = backup_dir.map(|dir| dir.join("lima-runtime-prev"));
            if runtime_dir.exists() {
                if let Some(prev) = &prev_backup {
                    let _ = std::fs::remove_dir_all(prev);
                    std::fs::rename(&runtime_dir, prev).map_err(|e| {
                        CliError::unknown(format!(
                            "Failed to back up previous Lima runtime directory: {e}"
                        ))
                    })?;
                } else {
                    std::fs::remove_dir_all(&runtime_dir).map_err(|e| {
                        CliError::unknown(format!(
                            "Failed to replace existing Lima runtime directory: {e}"
                        ))
                    })?;
                }
            }

            if let Err(e) = std::fs::rename(&staged, &runtime_dir) {
                if let Some(prev) = &prev_backup
                    && prev.exists()
                {
                    let _ = std::fs::rename(prev, &runtime_dir);
                }
                return Err(CliError::unknown(format!(
                    "Failed to finalize managed Lima runtime dir: {e}"
                )));
            }
            Ok(())
        })();

        if extract_res.is_err() {
            let _ = std::fs::remove_dir_all(&staged);
        }
        extract_res
    }

    /// Generate and atomically write the Apple `vz` Lima VM configuration bound to the downloaded
    /// local Ubuntu cloud image, installation mounts, and configured API port.
    pub fn write_lima_vz_config(&self) -> CliResult<PathBuf> {
        let cfg_path = self.write_lima_vz_config_only(self.api_port)?;
        self.write_owner_record_for_port(self.api_port, false)?;
        Ok(cfg_path)
    }

    fn write_lima_vz_config_only(&self, api_port: u16) -> CliResult<PathBuf> {
        ensure_dir_0700(&self.paths.root)?;
        ensure_dir_0700(&self.paths.backups_dir())?;
        ensure_dir_0700(&self.paths.lima_home_dir())?;

        let (_, image_asset_name) = current_macos_engine_assets();
        let image_path = self.paths.engine_assets_dir().join(image_asset_name);
        if !image_path.is_file() {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Managed Lima VM image not found at `{}`. Download engine assets first.",
                    image_path.display()
                ),
            ));
        }

        let host = detect_host_resources(&self.paths.root);
        let config_json = build_lima_vz_config(
            &self.paths.root,
            &image_path,
            host.memory_bytes,
            host.cpu_cores,
            api_port,
        );
        let cfg_path = self.paths.lima_config_file();
        write_atomic_0600(&cfg_path, config_json.as_bytes())?;
        Ok(cfg_path)
    }

    fn safe_directories(&self) -> bool {
        let engine_dir = self.paths.engine_dir();
        let lima_home = self.paths.lima_home_dir();
        let runtime_dir = self.paths.lima_runtime_dir();
        let instance_dir = self.paths.lima_instance_dir(&self.instance_name);
        let owner_file = self.paths.lima_owner_file();

        for path in [
            &engine_dir,
            &lima_home,
            &runtime_dir,
            &instance_dir,
            &owner_file,
        ] {
            if is_symlink(path) {
                return false;
            }
        }
        for dir in [&engine_dir, &lima_home, &runtime_dir] {
            if path_exists_no_follow(dir) && !is_real_dir(dir) {
                return false;
            }
        }
        true
    }

    fn owner_record(&self) -> Option<LimaOwnerRecord> {
        let owner_path = self.paths.lima_owner_file();
        if !is_real_file(&owner_path) {
            return None;
        }
        let raw = std::fs::read_to_string(&owner_path).ok()?;
        let parsed: LimaOwnerRecord = serde_json::from_str(&raw).ok()?;
        if parsed.directory.is_empty() {
            return None;
        }
        Some(parsed)
    }

    fn owned(&self) -> bool {
        self.safe_directories()
            && is_real_dir(&self.paths.lima_instance_dir(&self.instance_name))
            && self
                .owner_record()
                .is_some_and(|r| r.directory == self.paths.root.display().to_string())
            && self.verify_runtime_integrity().is_ok()
    }

    fn is_incomplete_instance(&self) -> bool {
        self.owned()
            && !self.paths.manifest_file().is_file()
            && self.owner_record().and_then(|r| r.ready) != Some(true)
    }

    fn has_private_layout(&self, runner: &dyn CommandRunner) -> bool {
        runner.supports_detached_worker()
            || path_exists_no_follow(&self.paths.lima_instance_dir(&self.instance_name))
            || path_exists_no_follow(&self.paths.lima_executable())
            || path_exists_no_follow(&self.paths.lima_owner_file())
            || path_exists_no_follow(&self.paths.lima_runtime_dir())
    }

    fn query_instance_status(&self, runner: &dyn CommandRunner) -> Option<LimaInstanceStatus> {
        let list_spec = self
            .lima_spec(
                runner,
                vec![
                    "list".to_owned(),
                    "--json".to_owned(),
                    self.instance_name.clone(),
                ],
            )
            .timeout(Some(Duration::from_secs(10)));
        let out = runner.run(&list_spec).ok()?;
        if !out.success() {
            return None;
        }
        let trimmed = out.stdout.trim();
        if trimmed.is_empty() {
            return None;
        }
        for candidate in std::iter::once(trimmed).chain(trimmed.lines()) {
            let Ok(snapshot) = serde_json::from_str::<serde_json::Value>(candidate.trim()) else {
                continue;
            };
            if let Some(name) = snapshot.get("name").and_then(|v| v.as_str())
                && name != self.instance_name
            {
                continue;
            }
            match snapshot.get("status").and_then(|v| v.as_str()) {
                Some("Running") => return Some(LimaInstanceStatus::Running),
                Some("Stopped") => return Some(LimaInstanceStatus::Stopped),
                _ => return None,
            }
        }
        None
    }

    fn inspect_state(
        &self,
        runner: &dyn CommandRunner,
    ) -> CliResult<(EngineDetection, Option<LimaInstanceStatus>)> {
        if !self.safe_directories() {
            return Ok((
                blocked_detection(
                    EngineKind::ManagedLima,
                    EngineState::Unsupported,
                    DeployErrorCode::EngineUnavailable,
                    Some(self.instance_name.clone()),
                    self.msg(ManagedEngineMessage::CouldNotVerifyOwnership),
                ),
                None,
            ));
        }

        let instance_dir = self.paths.lima_instance_dir(&self.instance_name);
        if !path_exists_no_follow(&instance_dir) {
            return Ok((
                EngineDetection {
                    kind: EngineKind::ManagedLima,
                    state: EngineState::NeedsSetup,
                    code: None,
                    name: Some(self.instance_name.clone()),
                    docker_version: None,
                    compose_version: None,
                    cgroup_version: None,
                    memory_bytes: None,
                    cpu_cores: None,
                    detail: Some(format!(
                        "Managed Lima instance `{}` does not exist yet.",
                        self.instance_name
                    )),
                },
                None,
            ));
        }

        if !self.owned() {
            return Ok((
                blocked_detection(
                    EngineKind::ManagedLima,
                    EngineState::Unsupported,
                    DeployErrorCode::EngineUnavailable,
                    Some(self.instance_name.clone()),
                    self.msg(ManagedEngineMessage::CouldNotVerifyOwnership),
                ),
                None,
            ));
        }

        let Some(status) = self.query_instance_status(runner) else {
            if self.is_incomplete_instance() {
                return Ok((
                    EngineDetection {
                        kind: EngineKind::ManagedLima,
                        state: EngineState::NeedsSetup,
                        code: None,
                        name: Some(self.instance_name.clone()),
                        docker_version: None,
                        compose_version: None,
                        cgroup_version: None,
                        memory_bytes: None,
                        cpu_cores: None,
                        detail: None,
                    },
                    None,
                ));
            }
            return Ok((
                blocked_detection(
                    EngineKind::ManagedLima,
                    EngineState::Unsupported,
                    DeployErrorCode::EngineUnavailable,
                    Some(self.instance_name.clone()),
                    self.msg(ManagedEngineMessage::VirtualMachineCouldNotReportState),
                ),
                None,
            ));
        };

        if status == LimaInstanceStatus::Stopped {
            return Ok((
                EngineDetection {
                    kind: EngineKind::ManagedLima,
                    state: EngineState::Stopped,
                    code: None,
                    name: Some(self.instance_name.clone()),
                    docker_version: None,
                    compose_version: None,
                    cgroup_version: None,
                    memory_bytes: None,
                    cpu_cores: None,
                    detail: Some(format!(
                        "Managed Lima VM `{}` is stopped.",
                        self.instance_name
                    )),
                },
                Some(status),
            ));
        }

        let docker = probe_docker_inside_managed(self, runner, &self.instance_name)?;
        if matches!(
            docker.state,
            EngineState::Unsupported | EngineState::Stopped
        ) && self.is_incomplete_instance()
        {
            return Ok((
                EngineDetection {
                    kind: EngineKind::ManagedLima,
                    state: EngineState::NeedsSetup,
                    code: None,
                    name: Some(self.instance_name.clone()),
                    docker_version: None,
                    compose_version: None,
                    cgroup_version: None,
                    memory_bytes: None,
                    cpu_cores: None,
                    detail: docker.detail,
                },
                Some(status),
            ));
        }

        Ok((docker, Some(status)))
    }

    fn delete_owned_instance(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        if !self.owned() {
            return Err(CliError::new(
                DeployErrorCode::EngineUnavailable,
                self.msg(ManagedEngineMessage::CouldNotVerifyOwnership),
            ));
        }
        let out = runner.run(
            &self
                .lima_spec(
                    runner,
                    vec![
                        "delete".to_owned(),
                        "--force".to_owned(),
                        self.instance_name.clone(),
                    ],
                )
                .timeout(Some(Duration::from_secs(120))),
        )?;
        if !out.success() {
            return Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!(
                    "Failed to delete leftover managed Lima VM `{}`: {}",
                    self.instance_name,
                    out.stderr.trim()
                ),
            ));
        }
        let instance_dir = self.paths.lima_instance_dir(&self.instance_name);
        if self.safe_directories() && is_real_dir(&instance_dir) {
            std::fs::remove_dir_all(&instance_dir).map_err(|e| {
                CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!(
                        "Failed to remove leftover managed Lima directory `{}`: {e}",
                        instance_dir.display()
                    ),
                )
            })?;
        }
        Ok(())
    }

    fn create_instance(&self, runner: &dyn CommandRunner, port: u16) -> CliResult<()> {
        self.extract_and_verify_runtime(runner)?;
        let cfg_path = self.write_lima_vz_config_only(port)?;
        if path_exists_no_follow(&self.paths.lima_instance_dir(&self.instance_name)) {
            return Err(CliError::new(
                DeployErrorCode::EngineUnavailable,
                self.msg(ManagedEngineMessage::CouldNotVerifyOwnership),
            ));
        }
        self.write_owner_record_for_port(port, false)?;

        let create_out = runner.run(
            &self
                .lima_spec(
                    runner,
                    vec![
                        "create".to_owned(),
                        "--tty=false".to_owned(),
                        "--name".to_owned(),
                        self.instance_name.clone(),
                        cfg_path.display().to_string(),
                    ],
                )
                .timeout(Some(Duration::from_secs(300))),
        )?;
        if !create_out.success() {
            return Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!(
                    "Failed to create managed Lima VM `{}`: {}",
                    self.instance_name,
                    create_out.stderr.trim()
                ),
            ));
        }
        Ok(())
    }

    fn start_and_wait(&self, runner: &dyn CommandRunner, port: u16) -> CliResult<EngineDetection> {
        if !self.owned() {
            return Err(CliError::new(
                DeployErrorCode::EngineUnavailable,
                self.msg(ManagedEngineMessage::CouldNotVerifyOwnership),
            ));
        }
        let start_timeout = if runner.supports_detached_worker() {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(180)
        };
        let out = runner.run(
            &self
                .lima_spec(
                    runner,
                    vec![
                        "start".to_owned(),
                        "--tty=false".to_owned(),
                        self.instance_name.clone(),
                    ],
                )
                .timeout(Some(start_timeout)),
        )?;
        if !out.success() {
            return Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!(
                    "Failed to start managed Lima VM `{}`: {}",
                    self.instance_name,
                    out.stderr.trim()
                ),
            ));
        }

        let deadline = if runner.supports_detached_worker() {
            Instant::now() + Duration::from_secs(60)
        } else {
            Instant::now()
        };
        loop {
            let after = probe_docker_inside_managed(self, runner, &self.instance_name)?;
            if after.state == EngineState::Ready {
                self.write_owner_record_for_port(port, true)?;
                return Ok(after);
            }
            if after.state == EngineState::Unsupported && Instant::now() >= deadline {
                if self.is_incomplete_instance() {
                    return Err(CliError::new(
                        DeployErrorCode::EngineStartFailed,
                        format!(
                            "Managed Lima VM `{}` did not finish Docker setup ({:?}).",
                            self.instance_name, after.detail
                        ),
                    ));
                }
                return Err(CliError::new(
                    DeployErrorCode::EngineIncompatible,
                    format!(
                        "Managed Lima VM `{}` reported unsupported Docker Compose ({:?}).",
                        self.instance_name, after.compose_version
                    ),
                ));
            }
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!(
                        "Managed Lima VM `{}` did not become ready ({:?}).",
                        self.instance_name, after.detail
                    ),
                ));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn recreate_and_start(
        &self,
        runner: &dyn CommandRunner,
        port: u16,
    ) -> CliResult<EngineDetection> {
        self.delete_owned_instance(runner)?;
        self.create_instance(runner, port)?;
        self.start_and_wait(runner, port)
    }

    fn limactl_program(&self, runner: &dyn CommandRunner) -> String {
        let private = self.paths.lima_executable();
        if private.is_file() || runner.supports_detached_worker() {
            private.display().to_string()
        } else {
            "limactl".to_owned()
        }
    }

    fn limactl_program_sync(&self) -> String {
        let private = self.paths.lima_executable();
        if private.is_file() {
            private.display().to_string()
        } else {
            "limactl".to_owned()
        }
    }

    fn decorate_lima_spec(&self, mut spec: CommandSpec) -> CommandSpec {
        spec = spec
            .env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .env_remove("LIMA_INSTANCE")
            .env_remove("SSH_AUTH_SOCK");
        if self.paths.lima_executable().is_file() || self.paths.lima_home_dir().is_dir() {
            spec = spec.env(
                "LIMA_HOME",
                self.paths.lima_home_dir().display().to_string(),
            );
        }
        spec
    }

    fn lima_spec(&self, runner: &dyn CommandRunner, args: Vec<String>) -> CommandSpec {
        let mut spec = CommandSpec::new(self.limactl_program(runner)).args(args);
        if runner.supports_detached_worker() || self.paths.lima_executable().is_file() {
            spec = spec.env(
                "LIMA_HOME",
                self.paths.lima_home_dir().display().to_string(),
            );
        }
        spec.env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .env_remove("LIMA_INSTANCE")
            .env_remove("SSH_AUTH_SOCK")
    }

    fn write_owner_record_for_port(&self, api_port: u16, ready: bool) -> CliResult<()> {
        ensure_dir_0700(&self.paths.lima_home_dir())?;
        let payload = LimaOwnerRecord {
            directory: self.paths.root.display().to_string(),
            api_port: Some(api_port),
            ready: Some(ready),
        };
        write_atomic_0600(
            &self.paths.lima_owner_file(),
            &serde_json::to_vec_pretty(&payload)?,
        )
    }
}

impl EngineProvider for ManagedLimaEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::ManagedLima
    }

    fn detect(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        if self.has_private_layout(runner) {
            return Ok(self.inspect_state(runner)?.0);
        }

        let list_spec = self
            .lima_spec(
                runner,
                vec![
                    "list".to_owned(),
                    "--json".to_owned(),
                    self.instance_name.clone(),
                ],
            )
            .timeout(Some(Duration::from_secs(10)));
        let list_out = match runner.run(&list_spec) {
            Ok(out) => out,
            Err(err) if err.code == DeployErrorCode::EngineUnavailable => {
                return Ok(EngineDetection {
                    kind: EngineKind::ManagedLima,
                    state: EngineState::NeedsSetup,
                    code: None,
                    name: Some(self.instance_name.clone()),
                    docker_version: None,
                    compose_version: None,
                    cgroup_version: None,
                    memory_bytes: None,
                    cpu_cores: None,
                    detail: Some("Lima runtime (`limactl`) is not yet installed.".to_owned()),
                });
            }
            Err(err) => return Err(err),
        };

        if !list_out.success() || list_out.stdout.trim().is_empty() {
            return Ok(EngineDetection {
                kind: EngineKind::ManagedLima,
                state: EngineState::NeedsSetup,
                code: None,
                name: Some(self.instance_name.clone()),
                docker_version: None,
                compose_version: None,
                cgroup_version: None,
                memory_bytes: None,
                cpu_cores: None,
                detail: Some(format!(
                    "Managed Lima instance `{}` does not exist yet.",
                    self.instance_name
                )),
            });
        }

        let status_running = list_out.stdout.contains("\"Running\"")
            || list_out.stdout.to_ascii_lowercase().contains("running");
        if !status_running {
            return Ok(EngineDetection {
                kind: EngineKind::ManagedLima,
                state: EngineState::Stopped,
                code: None,
                name: Some(self.instance_name.clone()),
                docker_version: None,
                compose_version: None,
                cgroup_version: None,
                memory_bytes: None,
                cpu_cores: None,
                detail: Some(format!(
                    "Managed Lima VM `{}` is stopped.",
                    self.instance_name
                )),
            });
        }

        probe_docker_inside_managed(self, runner, &self.instance_name)
    }

    fn ensure_ready(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        if !is_valid_api_port(self.api_port) {
            return Err(CliError::invalid_input(
                self.msg(ManagedEngineMessage::InvalidApiPort),
            ));
        }

        if self.has_private_layout(runner) {
            let (detection, status) = self.inspect_state(runner)?;
            if detection.code.is_some() || detection.state == EngineState::Unsupported {
                let code = detection
                    .code
                    .unwrap_or(DeployErrorCode::EngineIncompatible);
                let msg = detection.detail.unwrap_or_else(|| code.as_str().to_owned());
                return Err(CliError::new(code, msg));
            }

            let instance_dir = self.paths.lima_instance_dir(&self.instance_name);
            if !path_exists_no_follow(&instance_dir) {
                self.create_instance(runner, self.api_port)?;
                return self.start_and_wait(runner, self.api_port);
            }

            if !self.owned() {
                return Err(CliError::new(
                    DeployErrorCode::EngineUnavailable,
                    self.msg(ManagedEngineMessage::CouldNotVerifyOwnership),
                ));
            }

            let incomplete = self.is_incomplete_instance();
            let installed_port = self.owner_record().and_then(|r| r.api_port);
            let recreate_port = self
                .explicit_api_port
                .or_else(|| installed_port.filter(|&p| is_valid_api_port(p)))
                .unwrap_or(self.api_port);

            let Some(status) = status else {
                if !incomplete {
                    return Err(CliError::new(
                        DeployErrorCode::EngineUnavailable,
                        self.msg(ManagedEngineMessage::VirtualMachineCouldNotReportState),
                    ));
                }
                return self.recreate_and_start(runner, recreate_port);
            };

            let mut needs_start = detection.state != EngineState::Ready;
            let mut port_updated = false;
            if let Some(requested_port) = self.explicit_api_port
                && installed_port != Some(requested_port)
            {
                if self.paths.manifest_file().is_file() {
                    return Err(CliError::new(
                        DeployErrorCode::PortInUse,
                        retry_with_original_api_port(
                            self.effective_language(),
                            installed_port.unwrap_or(DEFAULT_API_PORT),
                        ),
                    ));
                }
                let edit_res = (|| -> CliResult<()> {
                    if status != LimaInstanceStatus::Stopped {
                        let stop_out = runner.run(
                            &self
                                .lima_spec(
                                    runner,
                                    vec!["stop".to_owned(), self.instance_name.clone()],
                                )
                                .timeout(Some(Duration::from_secs(60))),
                        )?;
                        if !stop_out.success() {
                            return Err(CliError::new(
                                DeployErrorCode::EngineStartFailed,
                                format!(
                                    "Failed to stop managed Lima VM `{}` for port update: {}",
                                    self.instance_name,
                                    stop_out.stderr.trim()
                                ),
                            ));
                        }
                    }
                    let edit_out = runner.run(
                        &self
                            .lima_spec(
                                runner,
                                vec![
                                    "edit".to_owned(),
                                    "--tty=false".to_owned(),
                                    "--set".to_owned(),
                                    format!(
                                        ".portForwards[0].guestPort = {requested_port} | .portForwards[0].hostPort = {requested_port}"
                                    ),
                                    self.instance_name.clone(),
                                ],
                            )
                            .timeout(Some(Duration::from_secs(30))),
                    )?;
                    if !edit_out.success() {
                        return Err(CliError::new(
                            DeployErrorCode::EngineStartFailed,
                            format!(
                                "Failed to update port forward on managed Lima VM `{}`: {}",
                                self.instance_name,
                                edit_out.stderr.trim()
                            ),
                        ));
                    }
                    self.write_owner_record_for_port(requested_port, !incomplete)?;
                    Ok(())
                })();
                match edit_res {
                    Ok(()) => {
                        port_updated = true;
                        needs_start = true;
                    }
                    Err(err) if incomplete && err.code == DeployErrorCode::EngineStartFailed => {
                        return self.recreate_and_start(runner, requested_port);
                    }
                    Err(err) => return Err(err),
                }
            }

            if !needs_start {
                if incomplete {
                    self.write_owner_record_for_port(recreate_port, true)?;
                }
                return Ok(detection);
            }

            let effective_port = if port_updated {
                self.api_port
            } else {
                recreate_port
            };
            match self.start_and_wait(runner, effective_port) {
                Ok(det) => Ok(det),
                Err(err) if incomplete && err.code == DeployErrorCode::EngineStartFailed => {
                    self.recreate_and_start(runner, effective_port)
                }
                Err(err) => Err(err),
            }
        } else {
            let det = self.detect(runner)?;
            if det.state == EngineState::Ready {
                return Ok(det);
            }

            if det.state == EngineState::NeedsSetup {
                let tpl_path =
                    std::env::temp_dir().join(format!("{}-template.yaml", self.instance_name));
                let _ = std::fs::write(&tpl_path, default_lima_vz_template());
                let create_out = runner.run(
                    &self
                        .lima_spec(
                            runner,
                            vec![
                                "create".to_owned(),
                                "--tty=false".to_owned(),
                                "--name".to_owned(),
                                self.instance_name.clone(),
                                tpl_path.display().to_string(),
                            ],
                        )
                        .timeout(Some(Duration::from_secs(300))),
                )?;
                let _ = std::fs::remove_file(&tpl_path);
                if !create_out.success() {
                    return Err(CliError::new(
                        DeployErrorCode::EngineStartFailed,
                        format!(
                            "Failed to create managed Lima VM `{}`: {}",
                            self.instance_name,
                            create_out.stderr.trim()
                        ),
                    ));
                }
            }

            let start_spec = self
                .lima_spec(
                    runner,
                    vec![
                        "start".to_owned(),
                        "--tty=false".to_owned(),
                        self.instance_name.clone(),
                    ],
                )
                .timeout(Some(Duration::from_secs(180)));
            let out = runner.run(&start_spec)?;
            if !out.success() {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!(
                        "Failed to start managed Lima VM `{}`: {}",
                        self.instance_name,
                        out.stderr.trim()
                    ),
                ));
            }

            let after = self.detect(runner)?;
            if after.state == EngineState::Ready {
                return Ok(after);
            }
            Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!(
                    "Managed Lima VM `{}` did not become ready ({:?}).",
                    self.instance_name, after.detail
                ),
            ))
        }
    }

    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        let out = runner.run(
            &self
                .lima_spec(runner, vec!["stop".to_owned(), self.instance_name.clone()])
                .timeout(Some(Duration::from_secs(60))),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to stop managed Lima VM `{}`: {}",
                self.instance_name,
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn remove(&self, runner: &dyn CommandRunner, purge_data: bool) -> CliResult<()> {
        let mut args = vec!["delete".to_owned()];
        if purge_data {
            args.push("--force".to_owned());
        }
        args.push(self.instance_name.clone());
        let out = runner.run(&self.lima_spec(runner, args))?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to remove managed Lima VM `{}`: {}",
                self.instance_name,
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn docker_command(&self, args: &[String]) -> CommandSpec {
        let mut full = if self.paths.lima_executable().is_file() {
            vec![
                "shell".to_owned(),
                "--workdir".to_owned(),
                "/".to_owned(),
                self.instance_name.clone(),
                "--".to_owned(),
                "/usr/bin/sudo".to_owned(),
                "-n".to_owned(),
                "/usr/bin/docker".to_owned(),
                "--host=unix:///var/run/docker.sock".to_owned(),
            ]
        } else {
            vec![
                "shell".to_owned(),
                self.instance_name.clone(),
                "--".to_owned(),
                "docker".to_owned(),
            ]
        };
        full.extend(args.iter().cloned());
        self.decorate_lima_spec(CommandSpec::new(self.limactl_program_sync()).args(full))
    }

    fn compose_command(
        &self,
        paths: &InstallationPaths,
        project_name: &str,
        compose_files: &[String],
        extra_args: &[String],
    ) -> CommandSpec {
        let mut docker_args = vec![
            "compose".to_owned(),
            "--project-name".to_owned(),
            project_name.to_owned(),
        ];
        if paths.env_file().is_file() {
            docker_args.push("--env-file".to_owned());
            docker_args.push(paths.env_file().display().to_string());
        }
        for f in compose_files {
            docker_args.push("-f".to_owned());
            docker_args.push(f.clone());
        }
        docker_args.extend(extra_args.iter().cloned());

        if self.paths.lima_executable().is_file() {
            let mut full = vec![
                "shell".to_owned(),
                "--workdir".to_owned(),
                paths.root.display().to_string(),
                self.instance_name.clone(),
                "--".to_owned(),
                "/usr/bin/sudo".to_owned(),
                "-n".to_owned(),
                "/usr/bin/docker".to_owned(),
                "--host=unix:///var/run/docker.sock".to_owned(),
            ];
            full.extend(docker_args);
            self.decorate_lima_spec(CommandSpec::new(self.limactl_program_sync()).args(full))
        } else {
            self.docker_command(&docker_args).cwd(paths.root.clone())
        }
    }

    fn apply_docker_proxy_drop_in(
        &self,
        runner: &dyn CommandRunner,
        http_proxy: Option<&str>,
        https_proxy: Option<&str>,
        no_proxy: &str,
    ) -> CliResult<()> {
        let script = build_systemd_proxy_drop_in_script(http_proxy, https_proxy, no_proxy);
        let out = runner.run(
            &self
                .lima_spec(
                    runner,
                    vec![
                        "shell".to_owned(),
                        self.instance_name.clone(),
                        "--".to_owned(),
                        "sudo".to_owned(),
                        "sh".to_owned(),
                        "-c".to_owned(),
                        script,
                    ],
                )
                .timeout(Some(Duration::from_secs(30))),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to apply Docker proxy drop-in in Lima VM: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn loopback_proxy_host(&self, _runner: &dyn CommandRunner) -> String {
        "host.lima.internal".to_owned()
    }
}

type BootTimeFn = Arc<dyn Fn() -> Option<i64> + Send + Sync>;
type EventCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Windows x64 managed WSL2 container engine (`managed-wsl`, distro `botseat-engine`).
#[derive(Clone)]
pub struct ManagedWslEngine {
    pub distro_name: String,
    pub paths: InstallationPaths,
    wsl_config_path: Option<Option<PathBuf>>,
    boot_time_ms: Option<BootTimeFn>,
    on_event: Option<EventCallback>,
    language: Option<Language>,
}

impl std::fmt::Debug for ManagedWslEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedWslEngine")
            .field("distro_name", &self.distro_name)
            .field("paths", &self.paths)
            .field("wsl_config_path", &self.wsl_config_path)
            .field("has_boot_time_override", &self.boot_time_ms.is_some())
            .field("has_event_callback", &self.on_event.is_some())
            .field("language", &self.language)
            .finish()
    }
}

impl Default for ManagedWslEngine {
    fn default() -> Self {
        Self::new(InstallationPaths::new(
            std::env::var("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|_| std::env::temp_dir())
                .join("BotSeat"),
        ))
    }
}

impl ManagedWslEngine {
    pub fn new(paths: InstallationPaths) -> Self {
        Self {
            distro_name: DEFAULT_WSL_DISTRO.to_owned(),
            paths,
            wsl_config_path: None,
            boot_time_ms: None,
            on_event: None,
            language: None,
        }
    }

    /// Override `.wslconfig` path for deterministic testing (`None` simulates unavailable config path).
    pub fn with_wsl_config_path(mut self, path: Option<PathBuf>) -> Self {
        self.wsl_config_path = Some(path);
        self
    }

    /// Override host boot timestamp provider (epoch milliseconds) for deterministic reboot testing.
    pub fn with_boot_time_ms<F>(mut self, f: F) -> Self
    where
        F: Fn() -> Option<i64> + Send + Sync + 'static,
    {
        self.boot_time_ms = Some(Arc::new(f));
        self
    }

    /// Attach a progress callback invoked during long-running operations (such as `wsl --update`).
    pub fn with_event_callback<F>(mut self, f: F) -> Self
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        self.on_event = Some(Arc::new(f));
        self
    }

    pub fn with_language(mut self, lang: Language) -> Self {
        self.language = Some(lang);
        self
    }

    fn effective_language(&self) -> Language {
        self.language.unwrap_or_else(current_managed_language)
    }

    fn msg(&self, message: ManagedEngineMessage) -> &'static str {
        managed_engine_message(self.effective_language(), message)
    }

    fn emit_event(&self, message: &str) {
        if let Some(cb) = &self.on_event {
            cb(message);
        } else {
            eprintln!("{message}");
        }
    }

    /// Download and verify `botseat-engine-windows-x86_64.tar.gz` into `<install_dir>/engine/assets/`.
    pub async fn ensure_assets_ready(&self, config: &EngineAssetConfig) -> CliResult<PathBuf> {
        download_engine_asset(
            &self.paths.engine_assets_dir(),
            WINDOWS_ENGINE_ASSET_NAME,
            config,
        )
        .await
    }

    /// Resolve the WSL2 rootfs archive path to import (preferring downloaded verified `.tar.gz`).
    pub fn resolve_rootfs_archive(&self) -> PathBuf {
        let managed = self
            .paths
            .engine_assets_dir()
            .join(WINDOWS_ENGINE_ASSET_NAME);
        if managed.is_file() {
            return managed;
        }
        // Fallback for manually pre-seeded legacy path if present.
        let legacy = std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("BotSeat")
            .join("wsl-engine")
            .join("botseat-engine-rootfs.tar");
        if legacy.is_file() {
            return legacy;
        }
        managed
    }

    fn run_wsl(
        &self,
        runner: &dyn CommandRunner,
        args: &[&str],
        timeout: Duration,
    ) -> CliResult<crate::process::CommandOutput> {
        runner.run(
            &CommandSpec::new("wsl.exe")
                .env("WSL_UTF8", "1")
                .args(args.iter().copied())
                .timeout(Some(timeout)),
        )
    }

    fn run_powershell(
        &self,
        runner: &dyn CommandRunner,
        script: &str,
    ) -> CliResult<crate::process::CommandOutput> {
        runner.run(
            &CommandSpec::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .timeout(Some(Duration::from_secs(8))),
        )
    }

    fn has_packaged_wsl(&self, runner: &dyn CommandRunner) -> bool {
        match self.run_wsl(runner, &["--version"], Duration::from_secs(15)) {
            Ok(out) => out.success() && !clean_wsl_output(&out.stdout).trim().is_empty(),
            Err(_) => false,
        }
    }

    fn current_boot_time_ms(&self) -> Option<i64> {
        if let Some(f) = &self.boot_time_ms {
            f()
        } else {
            system_boot_time_ms()
        }
    }

    fn awaiting_reboot(&self) -> bool {
        let state_path = self.paths.deploy_state_file();
        let Ok(raw) = std::fs::read_to_string(&state_path) else {
            return false;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return false;
        };
        let is_reboot_pending = value
            .get("rebootRequired")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || value
                .get("phase")
                .and_then(|v| v.as_str())
                .is_some_and(|p| p == "awaiting-reboot")
            || value
                .get("awaiting")
                .and_then(|v| v.as_str())
                .is_some_and(|a| a == "reboot");
        if !is_reboot_pending {
            return false;
        }
        let recorded_ts = value
            .get("updatedAt")
            .and_then(|v| v.as_str())
            .or_else(|| value.get("startedAt").and_then(|v| v.as_str()));
        let Some(recorded_ms) = recorded_ts
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.timestamp_millis())
        else {
            return true;
        };
        let Some(boot_ms) = self.current_boot_time_ms() else {
            return true;
        };
        recorded_ms >= boot_ms.saturating_sub(REBOOT_CLOCK_SKEW_MS)
    }

    fn wsl_not_ready(&self, runner: &dyn CommandRunner) -> EngineDetection {
        if let Ok(virt) = self.run_powershell(runner, WSL_VIRTUALIZATION_QUERY)
            && virt.success()
            && clean_wsl_output(&virt.stdout).trim() == "disabled"
        {
            return blocked_detection(
                EngineKind::ManagedWsl,
                EngineState::Unsupported,
                DeployErrorCode::VirtualizationDisabled,
                Some(self.distro_name.clone()),
                self.msg(ManagedEngineMessage::EnableVirtualization),
            );
        }
        if self.awaiting_reboot() {
            return blocked_detection(
                EngineKind::ManagedWsl,
                EngineState::NeedsSetup,
                DeployErrorCode::RebootRequired,
                Some(self.distro_name.clone()),
                self.msg(ManagedEngineMessage::RebootRequired),
            );
        }
        blocked_detection(
            EngineKind::ManagedWsl,
            EngineState::NeedsSetup,
            DeployErrorCode::WslNotEnabled,
            Some(self.distro_name.clone()),
            self.msg(ManagedEngineMessage::EnableWsl),
        )
    }

    fn registration(&self, runner: &dyn CommandRunner) -> WslRegistration {
        let query = wsl_registration_query(&self.distro_name);
        let out = match self.run_powershell(runner, &query) {
            Ok(out) => out,
            Err(err) if err.code == DeployErrorCode::EngineUnavailable => {
                return WslRegistration::PowershellUnavailable;
            }
            Err(_) => return WslRegistration::Unknown,
        };
        if !out.success() {
            return WslRegistration::Unknown;
        }
        let trimmed = clean_wsl_output(&out.stdout).trim().to_owned();
        if trimmed.is_empty() {
            return WslRegistration::Missing;
        }
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&trimmed) else {
            return WslRegistration::Unknown;
        };
        let entry = if let Some(arr) = parsed.as_array() {
            if arr.len() != 1 {
                return WslRegistration::Unknown;
            }
            &arr[0]
        } else {
            &parsed
        };
        let Some(base_path) = entry.get("BasePath").and_then(|v| v.as_str()) else {
            return WslRegistration::Unknown;
        };
        let Some(version) = entry.get("Version").and_then(|v| v.as_u64()) else {
            return WslRegistration::Unknown;
        };
        let expected = normalize_windows_path(&self.paths.wsl_data_dir().display().to_string());
        if normalize_windows_path(base_path) != expected {
            return WslRegistration::Foreign;
        }
        if version != 2 {
            return WslRegistration::WrongVersion;
        }
        WslRegistration::Owned
    }

    fn resolve_wsl_config_path(&self) -> Option<PathBuf> {
        if let Some(override_path) = &self.wsl_config_path {
            return override_path.clone();
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let trimmed = profile.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed).join(".wslconfig"));
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed).join(".wslconfig"));
            }
        }
        None
    }

    fn probe_nat_network(&self, runner: &dyn CommandRunner) -> NatProbeOutcome {
        let out = match self.run_wsl(
            runner,
            &[
                "--distribution",
                &self.distro_name,
                "--user",
                "root",
                "--exec",
                WSL_NETWORKING_PROBE,
                "--networking-mode",
            ],
            Duration::from_secs(15),
        ) {
            Ok(out) => out,
            Err(_) => return NatProbeOutcome::Unavailable,
        };
        if !out.success() {
            return NatProbeOutcome::Unavailable;
        }
        let mode = clean_wsl_output(&out.stdout).trim().to_ascii_lowercase();
        if mode.is_empty() {
            return NatProbeOutcome::Unavailable;
        }
        if mode == "nat" {
            return NatProbeOutcome::Nat;
        }
        if is_valid_wsl_mode_token(&mode) {
            NatProbeOutcome::NonNat
        } else {
            NatProbeOutcome::Unavailable
        }
    }

    fn try_update_wsl(&self, runner: &dyn CommandRunner) {
        self.emit_event(self.msg(ManagedEngineMessage::UpdatingWslToCheckNetworkingMode));
        let _ = self.run_wsl(runner, &["--update"], WSL_UPDATE_TIMEOUT);
    }

    fn network_issue(&self) -> EngineDetection {
        blocked_detection(
            EngineKind::ManagedWsl,
            EngineState::Unsupported,
            DeployErrorCode::EngineIncompatible,
            Some(self.distro_name.clone()),
            self.msg(ManagedEngineMessage::WslRequiresNatNetworking),
        )
    }

    fn ensure_nat_network(
        &self,
        runner: &dyn CommandRunner,
        initial_outcome: Option<NatProbeOutcome>,
    ) -> CliResult<()> {
        let mut outcome = initial_outcome.unwrap_or_else(|| self.probe_nat_network(runner));
        match outcome {
            NatProbeOutcome::Nat => return Ok(()),
            NatProbeOutcome::NonNat => {
                return Err(CliError::new(
                    DeployErrorCode::EngineIncompatible,
                    self.msg(ManagedEngineMessage::WslRequiresNatNetworking),
                ));
            }
            NatProbeOutcome::Unavailable => {}
        }

        self.try_update_wsl(runner);
        outcome = self.probe_nat_network(runner);
        match outcome {
            NatProbeOutcome::Nat => return Ok(()),
            NatProbeOutcome::NonNat => {
                return Err(CliError::new(
                    DeployErrorCode::EngineIncompatible,
                    self.msg(ManagedEngineMessage::WslRequiresNatNetworking),
                ));
            }
            NatProbeOutcome::Unavailable => {}
        }

        match inspect_wslconfig_networking(self.resolve_wsl_config_path().as_deref()) {
            WslConfigNetworkOutcome::Nat => Ok(()),
            WslConfigNetworkOutcome::NonNat => Err(CliError::new(
                DeployErrorCode::EngineIncompatible,
                self.msg(ManagedEngineMessage::WslRequiresNatNetworking),
            )),
            WslConfigNetworkOutcome::Undeterminable => Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                self.msg(ManagedEngineMessage::CouldNotDetermineWslNetworkingMode),
            )),
        }
    }

    fn stopped_detection(&self) -> EngineDetection {
        EngineDetection {
            kind: EngineKind::ManagedWsl,
            state: EngineState::Stopped,
            code: None,
            name: Some(self.distro_name.clone()),
            docker_version: None,
            compose_version: None,
            cgroup_version: None,
            memory_bytes: None,
            cpu_cores: None,
            detail: Some(format!("WSL2 distro `{}` is stopped.", self.distro_name)),
        }
    }

    fn detect_state(
        &self,
        runner: &dyn CommandRunner,
        defer_unavailable_probe: bool,
    ) -> CliResult<(EngineDetection, bool)> {
        let status = self.run_wsl(runner, &["--status"], Duration::from_secs(15));
        let feature_state = match self.run_powershell(runner, WSL_OPTIONAL_FEATURES_QUERY) {
            Ok(out) if out.success() => clean_wsl_output(&out.stdout).trim().to_owned(),
            _ => String::new(),
        };
        if feature_state == "disabled"
            || (feature_state == "vm-only" && !self.has_packaged_wsl(runner))
        {
            return Ok((self.wsl_not_ready(runner), false));
        }

        let status_out = match status {
            Ok(out) => out,
            Err(err) if err.code == DeployErrorCode::EngineUnavailable => {
                return Ok((self.wsl_not_ready(runner), false));
            }
            Err(err) => return Err(err),
        };
        let status_output = format!(
            "{}\n{}",
            clean_wsl_output(&status_out.stderr),
            clean_wsl_output(&status_out.stdout)
        );
        if !status_out.success() {
            let blocked = self.wsl_not_ready(runner);
            if blocked.code != Some(DeployErrorCode::WslNotEnabled) {
                return Ok((blocked, false));
            }
            if has_missing_wsl_feature(&status_output) {
                return Ok((blocked, false));
            }
            return Ok((
                blocked_detection(
                    EngineKind::ManagedWsl,
                    EngineState::Unsupported,
                    DeployErrorCode::EngineUnavailable,
                    Some(self.distro_name.clone()),
                    self.msg(ManagedEngineMessage::WindowsCouldNotReportWslStatus),
                ),
                false,
            ));
        }
        if has_missing_wsl_feature(&status_output) {
            return Ok((self.wsl_not_ready(runner), false));
        }

        match self.registration(runner) {
            WslRegistration::WrongVersion => {
                return Ok((
                    blocked_detection(
                        EngineKind::ManagedWsl,
                        EngineState::Unsupported,
                        DeployErrorCode::EngineIncompatible,
                        Some(self.distro_name.clone()),
                        self.msg(ManagedEngineMessage::ManagedEngineRequiresWsl2),
                    ),
                    false,
                ));
            }
            WslRegistration::Unknown | WslRegistration::Foreign => {
                return Ok((
                    blocked_detection(
                        EngineKind::ManagedWsl,
                        EngineState::Unsupported,
                        DeployErrorCode::EngineUnavailable,
                        Some(self.distro_name.clone()),
                        self.msg(ManagedEngineMessage::CouldNotVerifyOwnership),
                    ),
                    false,
                ));
            }
            WslRegistration::Missing => {
                return Ok((
                    EngineDetection {
                        kind: EngineKind::ManagedWsl,
                        state: EngineState::NeedsSetup,
                        code: None,
                        name: Some(self.distro_name.clone()),
                        docker_version: None,
                        compose_version: None,
                        cgroup_version: None,
                        memory_bytes: None,
                        cpu_cores: None,
                        detail: Some(format!(
                            "WSL2 distro `{}` not registered yet.",
                            self.distro_name
                        )),
                    },
                    false,
                ));
            }
            WslRegistration::PowershellUnavailable => {
                let list_out =
                    self.run_wsl(runner, &["--list", "--verbose"], Duration::from_secs(10))?;
                if !list_out.success() {
                    return Ok((
                        EngineDetection {
                            kind: EngineKind::ManagedWsl,
                            state: EngineState::NeedsSetup,
                            code: None,
                            name: Some(self.distro_name.clone()),
                            docker_version: None,
                            compose_version: None,
                            cgroup_version: None,
                            memory_bytes: None,
                            cpu_cores: None,
                            detail: Some(list_out.stderr.trim().to_owned()),
                        },
                        false,
                    ));
                }
                let cleaned = clean_wsl_output(&list_out.stdout);
                let line = cleaned.lines().find(|l| {
                    let trimmed = l.trim_start_matches(|c: char| c.is_whitespace() || c == '*');
                    trimmed
                        .split_whitespace()
                        .next()
                        .is_some_and(|name| name.eq_ignore_ascii_case(&self.distro_name))
                });
                let Some(entry) = line else {
                    return Ok((
                        EngineDetection {
                            kind: EngineKind::ManagedWsl,
                            state: EngineState::NeedsSetup,
                            code: None,
                            name: Some(self.distro_name.clone()),
                            docker_version: None,
                            compose_version: None,
                            cgroup_version: None,
                            memory_bytes: None,
                            cpu_cores: None,
                            detail: Some(format!(
                                "WSL2 distro `{}` not registered yet.",
                                self.distro_name
                            )),
                        },
                        false,
                    ));
                };
                if entry.split_whitespace().last() == Some("1") {
                    return Ok((
                        blocked_detection(
                            EngineKind::ManagedWsl,
                            EngineState::Unsupported,
                            DeployErrorCode::EngineIncompatible,
                            Some(self.distro_name.clone()),
                            self.msg(ManagedEngineMessage::ManagedEngineRequiresWsl2),
                        ),
                        false,
                    ));
                }
                if !entry.to_ascii_lowercase().contains("running") {
                    return Ok((self.stopped_detection(), false));
                }
            }
            WslRegistration::Owned => {
                let running = self.run_wsl(
                    runner,
                    &["--list", "--running", "--quiet"],
                    Duration::from_secs(15),
                )?;
                let is_running = running.success()
                    && clean_wsl_output(&running.stdout)
                        .lines()
                        .any(|line| line.trim().eq_ignore_ascii_case(&self.distro_name));
                if !is_running {
                    return Ok((self.stopped_detection(), false));
                }
            }
        }

        match self.probe_nat_network(runner) {
            NatProbeOutcome::Nat => Ok((
                probe_docker_inside_managed(self, runner, &self.distro_name)?,
                false,
            )),
            NatProbeOutcome::NonNat => Ok((self.network_issue(), false)),
            NatProbeOutcome::Unavailable => {
                if defer_unavailable_probe {
                    return Ok((self.stopped_detection(), true));
                }
                match inspect_wslconfig_networking(self.resolve_wsl_config_path().as_deref()) {
                    WslConfigNetworkOutcome::Nat => Ok((
                        probe_docker_inside_managed(self, runner, &self.distro_name)?,
                        false,
                    )),
                    WslConfigNetworkOutcome::NonNat => Ok((self.network_issue(), false)),
                    WslConfigNetworkOutcome::Undeterminable => {
                        Ok((self.stopped_detection(), false))
                    }
                }
            }
        }
    }
}

/// Translate a Windows path (`C:\Users\...` or `\\?\C:\Users\...`) to a WSL `/mnt/<drive>/...` path.
pub fn to_wsl_guest_path(host_path: &str) -> String {
    let stripped = host_path.strip_prefix(r"\\?\").unwrap_or(host_path);
    let bytes = stripped.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = stripped[2..].replace('\\', "/");
        let trimmed = rest.trim_start_matches('/');
        return format!("/mnt/{drive}/{trimmed}");
    }
    stripped.replace('\\', "/")
}

impl EngineProvider for ManagedWslEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::ManagedWsl
    }

    fn detect(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        Ok(self.detect_state(runner, false)?.0)
    }

    fn ensure_ready(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let (det, nat_probe_unavailable) = self.detect_state(runner, true)?;
        if det.code.is_some() || det.state == EngineState::Unsupported {
            let code = det.code.unwrap_or(DeployErrorCode::EngineIncompatible);
            let msg = det.detail.unwrap_or_else(|| code.as_str().to_owned());
            return Err(CliError::new(code, msg));
        }
        if det.state == EngineState::Ready {
            return Ok(det);
        }

        if det.state == EngineState::NeedsSetup {
            let install_root = self.paths.wsl_data_dir();
            let rootfs_archive = self.resolve_rootfs_archive();
            if runner.supports_detached_worker() && !rootfs_archive.is_file() {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!(
                        "Managed WSL2 rootfs archive not found at `{}`. Download engine assets first.",
                        rootfs_archive.display()
                    ),
                ));
            }
            ensure_dir_0700(&install_root)?;
            let import_out = runner.run(
                &CommandSpec::new("wsl.exe")
                    .env("WSL_UTF8", "1")
                    .args([
                        "--import",
                        &self.distro_name,
                        &install_root.display().to_string(),
                        &rootfs_archive.display().to_string(),
                        "--version",
                        "2",
                    ])
                    .timeout(Some(Duration::from_secs(300))),
            )?;
            if !import_out.success() {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!(
                        "Failed to import WSL2 engine `{}`: {}",
                        self.distro_name,
                        import_out.stderr.trim()
                    ),
                ));
            }
        }

        self.ensure_nat_network(
            runner,
            if nat_probe_unavailable {
                Some(NatProbeOutcome::Unavailable)
            } else {
                None
            },
        )?;

        let start_out = runner.run(
            &CommandSpec::new("wsl.exe")
                .env("WSL_UTF8", "1")
                .args([
                    "-d",
                    &self.distro_name,
                    "-u",
                    "root",
                    "--exec",
                    "/bin/sh",
                    "-c",
                    "systemctl start docker.service || service docker start",
                ])
                .timeout(Some(Duration::from_secs(90))),
        )?;
        if !start_out.success() {
            return Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!(
                    "Failed to start WSL2 engine `{}`: {}",
                    self.distro_name,
                    start_out.stderr.trim()
                ),
            ));
        }

        let deadline = if runner.supports_detached_worker() {
            Instant::now() + Duration::from_secs(45)
        } else {
            Instant::now()
        };
        loop {
            let after = probe_docker_inside_managed(self, runner, &self.distro_name)?;
            if after.state == EngineState::Ready {
                return Ok(after);
            }
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!("WSL2 engine `{}` did not become ready.", self.distro_name),
                ));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        let out = runner.run(
            &CommandSpec::new("wsl.exe")
                .env("WSL_UTF8", "1")
                .args(["--terminate", &self.distro_name])
                .timeout(Some(Duration::from_secs(30))),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to terminate WSL2 distro `{}`: {}",
                self.distro_name,
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn remove(&self, runner: &dyn CommandRunner, purge_data: bool) -> CliResult<()> {
        let out = runner.run(
            &CommandSpec::new("wsl.exe")
                .env("WSL_UTF8", "1")
                .args(["--unregister", &self.distro_name]),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to unregister WSL2 distro `{}`: {}",
                self.distro_name,
                out.stderr.trim()
            )));
        }
        if purge_data {
            let _ = std::fs::remove_dir_all(self.paths.wsl_data_dir());
        }
        Ok(())
    }

    fn docker_command(&self, args: &[String]) -> CommandSpec {
        let mut full = vec![
            "-d".to_owned(),
            self.distro_name.clone(),
            "-u".to_owned(),
            "root".to_owned(),
            "--exec".to_owned(),
            "/usr/bin/docker".to_owned(),
            "--host=unix:///var/run/docker.sock".to_owned(),
        ];
        full.extend(args.iter().cloned());
        CommandSpec::new("wsl.exe")
            .env("WSL_UTF8", "1")
            .args(full)
            .env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .env_remove("WSLENV")
    }

    fn compose_command(
        &self,
        paths: &InstallationPaths,
        project_name: &str,
        compose_files: &[String],
        extra_args: &[String],
    ) -> CommandSpec {
        let mut args = vec![
            "compose".to_owned(),
            "--project-name".to_owned(),
            project_name.to_owned(),
        ];
        if paths.env_file().is_file() {
            args.push("--env-file".to_owned());
            args.push(to_wsl_guest_path(&paths.env_file().display().to_string()));
        }
        for f in compose_files {
            args.push("-f".to_owned());
            args.push(to_wsl_guest_path(f));
        }
        args.extend(extra_args.iter().cloned());
        self.docker_command(&args).cwd(paths.root.clone())
    }

    fn apply_docker_proxy_drop_in(
        &self,
        runner: &dyn CommandRunner,
        http_proxy: Option<&str>,
        https_proxy: Option<&str>,
        no_proxy: &str,
    ) -> CliResult<()> {
        let script = build_systemd_proxy_drop_in_script(http_proxy, https_proxy, no_proxy);
        let out = runner.run(
            &CommandSpec::new("wsl.exe")
                .env("WSL_UTF8", "1")
                .args([
                    "-d",
                    &self.distro_name,
                    "-u",
                    "root",
                    "--exec",
                    "/bin/sh",
                    "-c",
                    &script,
                ])
                .timeout(Some(Duration::from_secs(30))),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to apply Docker proxy drop-in in WSL2: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn loopback_proxy_host(&self, runner: &dyn CommandRunner) -> String {
        let spec = CommandSpec::new("wsl.exe")
            .args([
                "-d",
                &self.distro_name,
                "--",
                "sh",
                "-c",
                "ip route show default | awk '{print $3; exit}'",
            ])
            .timeout(Some(Duration::from_secs(5)));
        if let Ok(out) = runner.run(&spec)
            && out.success()
        {
            let ip = out.stdout.trim();
            if !ip.is_empty() {
                return ip.to_owned();
            }
        }
        "host.docker.internal".to_owned()
    }
}

/// Enable Windows WSL2 feature and persist `deploy-state.json` to resume after elevation/reboot.
pub fn enable_wsl_feature(
    paths: &InstallationPaths,
    runner: &dyn CommandRunner,
    yes: bool,
) -> CliResult<DeployState> {
    if !yes {
        return Err(CliError::invalid_input(
            "`botseat engine enable-wsl` requires `--yes` to confirm enabling Windows WSL2 features.",
        ));
    }
    let out = runner.run(
        &CommandSpec::new("wsl.exe")
            .args(["--install", "--no-distribution"])
            .timeout(Some(Duration::from_secs(120))),
    )?;
    let reboot_required = out.stdout.to_ascii_lowercase().contains("reboot")
        || out.stdout.to_ascii_lowercase().contains("restart")
        || out.status == 3010;
    if !out.success() && !reboot_required {
        return Err(CliError::new(
            DeployErrorCode::ElevationDenied,
            format!("Failed to enable WSL2: {}", out.stderr.trim()),
        ));
    }
    let state = DeployState {
        schema_version: 1,
        phase: if reboot_required {
            "awaiting-reboot".to_owned()
        } else {
            "wsl-enabled".to_owned()
        },
        updated_at: chrono::Utc::now().to_rfc3339(),
        target_version: None,
        api_port: None,
        reboot_required,
    };
    if reboot_required {
        state.write(&paths.deploy_state_file())?;
    } else {
        DeployState::remove_if_exists(&paths.deploy_state_file());
    }
    Ok(state)
}

fn probe_docker_inside_managed(
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
    name: &str,
) -> CliResult<EngineDetection> {
    let info_out = provider.run_docker(
        runner,
        &[
            "info".to_owned(),
            "--format".to_owned(),
            "{{.ServerVersion}}|{{.CgroupVersion}}|{{.MemTotal}}|{{.NCPU}}".to_owned(),
        ],
    )?;
    if !info_out.success() {
        return Ok(EngineDetection {
            kind: provider.kind(),
            state: EngineState::Stopped,
            code: None,
            name: Some(name.to_owned()),
            docker_version: None,
            compose_version: None,
            cgroup_version: None,
            memory_bytes: None,
            cpu_cores: None,
            detail: Some(info_out.stderr.trim().to_owned()),
        });
    }
    let parts: Vec<&str> = info_out.stdout.trim().split('|').collect();
    let docker_version = parts
        .first()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let cgroup_version = parts
        .get(1)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let memory_bytes = parts.get(2).and_then(|s| s.trim().parse::<u64>().ok());
    let cpu_cores = parts.get(3).and_then(|s| s.trim().parse::<u32>().ok());

    let compose_out = provider.run_docker(
        runner,
        &[
            "compose".to_owned(),
            "version".to_owned(),
            "--short".to_owned(),
        ],
    )?;
    let compose_version = if compose_out.success() {
        Some(compose_out.stdout.trim().to_owned())
    } else {
        None
    };

    let state = match &compose_version {
        Some(cv) if is_compose_version_supported(cv) => EngineState::Ready,
        _ => EngineState::Unsupported,
    };

    Ok(EngineDetection {
        kind: provider.kind(),
        state,
        code: None,
        name: Some(name.to_owned()),
        docker_version,
        compose_version,
        cgroup_version,
        memory_bytes,
        cpu_cores,
        detail: None,
    })
}

const LIMA_DOCKER_PROVISION_SCRIPT: &str = r#"#!/bin/sh
set -eu

DOCKER_BIN="/usr/bin/docker"
APT_PKGS="ca-certificates docker.io docker-compose-v2"

docker_is_installed() {
  [ -x "$DOCKER_BIN" ] && "$DOCKER_BIN" compose version >/dev/null 2>&1
}

if docker_is_installed; then
  systemctl enable --now docker.service
  exit 0
fi

export DEBIAN_FRONTEND=noninteractive

run_apt_install() {
  for try in 1 2 3; do
    if apt-get -qq update && apt-get -yq --no-install-recommends install $APT_PKGS; then
      return 0
    fi
    if [ "$try" -lt 3 ]; then
      sleep $((try * 2))
    fi
  done
  return 1
}

select_fastest_apt_mirror() {
  command -v curl >/dev/null 2>&1 || return 0
  if [ "$(dpkg --print-architecture)" = "arm64" ]; then
    default_host="ports.ubuntu.com"
    archive_dir="ubuntu-ports"
  else
    default_host="archive.ubuntu.com"
    archive_dir="ubuntu"
  fi
  chosen_host=""
  fastest_ms=999999
  candidate_hosts="$default_host mirrors.ustc.edu.cn mirrors.aliyun.com mirrors.tuna.tsinghua.edu.cn"
  for mirror in $candidate_hosts; do
    elapsed="$(curl -fsS -o /dev/null --connect-timeout 2 --max-time 3 -w '%{time_total}' "http://${mirror}/${archive_dir}/dists/jammy-updates/Release" 2>/dev/null || true)"
    [ -n "$elapsed" ] || continue
    ms="$(awk "BEGIN { printf \"%d\", ($elapsed * 1000) }")"
    if [ "$ms" -lt "$fastest_ms" ]; then
      fastest_ms="$ms"
      chosen_host="$mirror"
    fi
  done
  if [ -n "$chosen_host" ] && [ "$chosen_host" != "$default_host" ]; then
    sed -i "s|https\?://[^/]*/${archive_dir}|http://${chosen_host}/${archive_dir}|g" /etc/apt/sources.list
  fi
}

cp /etc/apt/sources.list /etc/apt/sources.list.orig
select_fastest_apt_mirror
if ! run_apt_install; then
  cp /etc/apt/sources.list.orig /etc/apt/sources.list
  run_apt_install
fi
systemctl enable --now docker.service
"#;

const LIMA_DOCKER_PROBE_SCRIPT: &str = r#"#!/bin/sh
set -eu
DOCKER_SOCK="unix:///var/run/docker.sock"
run_docker_check() {
  /usr/bin/sudo -n /usr/bin/docker --host="$DOCKER_SOCK" "$@" >/dev/null 2>&1
}
run_docker_check info
run_docker_check compose version
"#;

/// Build Apple Virtualization (`vz`) Lima configuration (valid YAML via JSON) bound to a verified
/// local cloud image, installation directory virtiofs mount, API/viewer port forwards, and resilient
/// Docker provisioning.
pub fn build_lima_vz_config(
    install_dir: &Path,
    image_path: &Path,
    host_memory_bytes: u64,
    host_cpu_cores: u32,
    api_port: u16,
) -> String {
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    let half_mib = host_memory_bytes / 2 / (1024 * 1024);
    let memory_mib = half_mib.clamp(4096, 8192);
    let cpus = host_cpu_cores.clamp(2, 4);

    let cfg = serde_json::json!({
        "vmType": "vz",
        "arch": arch,
        "cpus": cpus,
        "memory": format!("{memory_mib}MiB"),
        "disk": "64GiB",
        "mountType": "virtiofs",
        "images": [
            {
                "location": image_path.display().to_string(),
                "arch": arch
            }
        ],
        "mounts": [
            {
                "location": install_dir.display().to_string(),
                "mountPoint": install_dir.display().to_string(),
                "writable": false
            },
            {
                "location": install_dir.join("backups").display().to_string(),
                "mountPoint": install_dir.join("backups").display().to_string(),
                "writable": true
            }
        ],
        "containerd": {
            "system": false,
            "user": false
        },
        "provision": [
            {
                "mode": "system",
                "script": LIMA_DOCKER_PROVISION_SCRIPT
            }
        ],
        "probes": [
            {
                "description": "dockerd and docker compose to be running",
                "script": LIMA_DOCKER_PROBE_SCRIPT,
                "hint": "Inspect /var/log/cloud-init-output.log inside the managed VM if Docker failed to install."
            }
        ],
        "portForwards": [
            {
                "guestIP": "127.0.0.1",
                "guestPort": api_port,
                "hostIP": "127.0.0.1",
                "hostPort": api_port
            },
            {
                "guestIP": "127.0.0.1",
                "guestPortRange": [DEFAULT_VIEWER_PORT_START, DEFAULT_VIEWER_PORT_END],
                "hostIP": "127.0.0.1",
                "hostPortRange": [DEFAULT_VIEWER_PORT_START, DEFAULT_VIEWER_PORT_END]
            },
            {
                "guestPortRange": [1, 65535],
                "ignore": true
            }
        ]
    });
    serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| default_lima_vz_template())
}

/// Fallback Apple Virtualization (`vz`) Lima VM template for mock tests.
pub fn default_lima_vz_template() -> String {
    r#"vmType: "vz"
cpus: 4
memory: "8GiB"
disk: "64GiB"
mountType: "virtiofs"
containerd:
  system: false
  user: false
provision:
  - mode: system
    script: |
      #!/bin/sh
      set -eux
      if ! command -v docker >/dev/null 2>&1; then
        APT_PKGS="ca-certificates docker.io docker-compose-v2"
        DEBIAN_FRONTEND=noninteractive apt-get -qq update
        DEBIAN_FRONTEND=noninteractive apt-get -yq --no-install-recommends install $APT_PKGS
      fi
      systemctl enable --now docker
"#
    .to_owned()
}

fn build_systemd_proxy_drop_in_script(
    http_proxy: Option<&str>,
    https_proxy: Option<&str>,
    no_proxy: &str,
) -> String {
    if http_proxy.is_none() && https_proxy.is_none() {
        return "rm -f /etc/systemd/system/docker.service.d/botseat-proxy.conf && systemctl daemon-reload && systemctl restart docker".to_owned();
    }
    let mut lines = vec!["[Service]".to_owned()];
    if let Some(hp) = http_proxy {
        lines.push(format!("Environment=\"HTTP_PROXY={hp}\""));
    }
    if let Some(hsp) = https_proxy {
        lines.push(format!("Environment=\"HTTPS_PROXY={hsp}\""));
    }
    lines.push(format!("Environment=\"NO_PROXY={no_proxy}\""));
    let body = lines.join("\\n");
    format!(
        "mkdir -p /etc/systemd/system/docker.service.d && printf '{body}\\n' > /etc/systemd/system/docker.service.d/botseat-proxy.conf && systemctl daemon-reload && systemctl restart docker"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_lima_vz_config_with_local_image_and_port_forwards() {
        let dir = Path::new("/tmp/botseat-home");
        let img = Path::new("/tmp/botseat-home/engine/assets/botseat-engine-darwin-arm64.qcow2");
        let raw = build_lima_vz_config(dir, img, 16 * 1024 * 1024 * 1024, 8, 9787);
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["vmType"], "vz");
        assert_eq!(parsed["mountType"], "virtiofs");
        assert_eq!(parsed["memory"], "8192MiB");
        assert_eq!(parsed["cpus"], 4);
        assert_eq!(parsed["images"][0]["location"], img.display().to_string());
        assert_eq!(parsed["mounts"][0]["location"], dir.display().to_string());
        assert_eq!(parsed["portForwards"][0]["hostPort"], 9787);
        assert_eq!(parsed["portForwards"][0]["guestPort"], 9787);
    }

    #[test]
    fn translates_windows_paths_for_wsl_guest() {
        assert_eq!(
            to_wsl_guest_path(r"C:\Users\Alice\AppData\Local\BotSeat\compose.yaml"),
            "/mnt/c/Users/Alice/AppData/Local/BotSeat/compose.yaml"
        );
        assert_eq!(to_wsl_guest_path(r"D:\BotSeat\.env"), "/mnt/d/BotSeat/.env");
    }

    #[test]
    fn managed_lima_uses_private_runtime_and_lima_home_when_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let exe = paths.lima_executable();
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();

        let engine = ManagedLimaEngine::new(paths.clone());
        let cmd = engine.docker_command(&["ps".to_owned()]);
        assert_eq!(cmd.program, exe.display().to_string());
        assert_eq!(
            cmd.env.get("LIMA_HOME").map(String::as_str),
            Some(paths.lima_home_dir().display().to_string().as_str())
        );
        assert!(cmd.args.contains(&"/usr/bin/sudo".to_owned()));
        assert!(cmd.args.contains(&"/usr/bin/docker".to_owned()));
    }

    #[test]
    fn managed_wsl_resolves_downloaded_engine_asset_under_install_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let engine = ManagedWslEngine::new(paths.clone());
        assert_eq!(
            engine.resolve_rootfs_archive(),
            paths.engine_assets_dir().join(WINDOWS_ENGINE_ASSET_NAME)
        );
        let spec = engine.docker_command(&[
            "info".to_owned(),
            "--format".to_owned(),
            "{{.ServerVersion}}|{{.CgroupVersion}}|{{.MemTotal}}|{{.NCPU}}".to_owned(),
        ]);
        assert_eq!(spec.program, "wsl.exe");
        assert!(spec.args.contains(&"--exec".to_owned()));
        assert!(!spec.args.contains(&"--".to_owned()));
        assert!(spec.args.contains(&"/usr/bin/docker".to_owned()));
        assert_eq!(spec.env.get("WSL_UTF8").map(String::as_str), Some("1"));
    }

    // --- Stage 5 recovery & compatibility tests ---

    use crate::config::manifest::InstallationManifest;
    use crate::process::{CommandOutput, MockCommandRunner};
    use std::sync::Mutex;

    fn setup_lima_fixture(
        dir: &Path,
        owner: Option<serde_json::Value>,
        verified_runtime: bool,
    ) -> (InstallationPaths, PathBuf, PathBuf) {
        let paths = InstallationPaths::new(dir.to_path_buf());
        let instance = paths.lima_instance_dir(DEFAULT_LIMA_INSTANCE);
        let runtime_bin = paths.lima_executable();
        let owner_path = paths.lima_owner_file();
        let assets_dir = paths.engine_assets_dir();
        std::fs::create_dir_all(&instance).unwrap();
        std::fs::create_dir_all(runtime_bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&assets_dir).unwrap();
        std::fs::write(&runtime_bin, b"fixture").unwrap();
        let (_, img_name) = current_macos_engine_assets();
        std::fs::write(assets_dir.join(img_name), b"fake-qcow2").unwrap();
        if verified_runtime {
            let digest = sha256_file_streaming(&runtime_bin).unwrap();
            std::fs::write(paths.lima_runtime_dir().join(RUNTIME_SHA_RECORD), digest).unwrap();
        }
        if let Some(val) = owner {
            std::fs::write(&owner_path, serde_json::to_vec(&val).unwrap()).unwrap();
        }
        (paths, instance, owner_path)
    }

    #[test]
    fn lima_vz_config_contains_three_attempt_docker_install_retry_and_mirror_fallback() {
        let dir = Path::new("/tmp/botseat-home");
        let img = Path::new("/tmp/botseat-home/engine/assets/botseat-engine-darwin-arm64.qcow2");
        let raw = build_lima_vz_config(dir, img, 16 * 1024 * 1024 * 1024, 8, 8787);
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let script = parsed["provision"][0]["script"].as_str().unwrap();
        assert!(script.contains("for try in 1 2 3; do"));
        assert!(script.contains("sleep $((try * 2))"));
        assert!(script.contains("mirrors.aliyun.com"));
        assert!(script.contains("cp /etc/apt/sources.list.orig /etc/apt/sources.list"));
    }

    #[test]
    fn lima_resumes_leftover_incomplete_instance_when_start_succeeds_without_deleting() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_str = tmp.path().display().to_string();
        let (paths, _instance, owner_path) = setup_lima_fixture(
            tmp.path(),
            Some(serde_json::json!({ "directory": dir_str, "apiPort": 8787 })),
            true,
        );

        let docker_ready = Arc::new(Mutex::new(false));
        let docker_ready_c = docker_ready.clone();
        let ops = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let ops_c = ops.clone();

        let runner = MockCommandRunner::new();
        runner.set_handler(move |spec| {
            let first = spec.args.first().map(String::as_str).unwrap_or("");
            if first == "list" {
                return Ok(CommandOutput::ok(
                    r#"{"name":"botseat-lima","status":"Running"}"#,
                ));
            }
            if matches!(first, "start" | "delete" | "create") {
                ops_c.lock().unwrap().push(spec.args.clone());
                if first == "start" {
                    *docker_ready_c.lock().unwrap() = true;
                }
                return Ok(CommandOutput::ok(""));
            }
            if !*docker_ready_c.lock().unwrap() {
                return Ok(CommandOutput::fail(1, "docker not ready"));
            }
            let joined = spec.args.join(" ");
            if joined.contains("info --format") {
                return Ok(CommandOutput::ok("28.0.0|2|6442450944|4"));
            }
            if joined.contains("compose version --short") {
                return Ok(CommandOutput::ok("v2.30.0"));
            }
            Ok(CommandOutput::ok(""))
        });

        let engine = ManagedLimaEngine::new(paths).with_explicit_api_port(8787);
        let det = engine.detect(&runner).unwrap();
        assert_eq!(det.state, EngineState::NeedsSetup);
        assert!(det.code.is_none());

        let ready = engine.ensure_ready(&runner).unwrap();
        assert_eq!(ready.state, EngineState::Ready);
        assert_eq!(
            *ops.lock().unwrap(),
            vec![vec!["start", "--tty=false", DEFAULT_LIMA_INSTANCE]]
        );
        let owner_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&owner_path).unwrap()).unwrap();
        assert_eq!(owner_json["directory"], dir_str);
        assert_eq!(owner_json["apiPort"], 8787);
        assert_eq!(owner_json["ready"], true);
    }

    #[test]
    fn lima_deletes_and_recreates_leftover_incomplete_instance_when_start_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_str = tmp.path().display().to_string();
        let (paths, instance, owner_path) = setup_lima_fixture(
            tmp.path(),
            Some(serde_json::json!({ "directory": dir_str, "apiPort": 8787 })),
            true,
        );

        let ops = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let ops_c = ops.clone();
        let start_attempts = Arc::new(Mutex::new(0u32));
        let start_attempts_c = start_attempts.clone();
        let instance_c = instance.clone();

        let runner = MockCommandRunner::new();
        runner.set_handler(move |spec| {
            let first = spec.args.first().map(String::as_str).unwrap_or("");
            if first == "list" {
                return Ok(CommandOutput::ok(
                    r#"{"name":"botseat-lima","status":"Stopped"}"#,
                ));
            }
            if matches!(first, "start" | "delete" | "create") {
                ops_c.lock().unwrap().push(spec.args.clone());
                match first {
                    "start" => {
                        let mut n = start_attempts_c.lock().unwrap();
                        *n += 1;
                        if *n == 1 {
                            return Ok(CommandOutput::fail(1, "first start failed"));
                        }
                        return Ok(CommandOutput::ok(""));
                    }
                    "delete" => {
                        let _ = std::fs::remove_dir_all(&instance_c);
                        return Ok(CommandOutput::ok(""));
                    }
                    "create" => {
                        std::fs::create_dir_all(&instance_c).unwrap();
                        return Ok(CommandOutput::ok(""));
                    }
                    _ => {}
                }
            }
            let joined = spec.args.join(" ");
            if joined.contains("info --format") {
                return Ok(CommandOutput::ok("28.0.0|2|6442450944|4"));
            }
            if joined.contains("compose version --short") {
                return Ok(CommandOutput::ok("v2.30.0"));
            }
            Ok(CommandOutput::ok(""))
        });

        let cfg_str = paths.lima_config_file().display().to_string();
        let engine = ManagedLimaEngine::new(paths).with_explicit_api_port(8787);
        let ready = engine.ensure_ready(&runner).unwrap();
        assert_eq!(ready.state, EngineState::Ready);
        assert_eq!(
            *ops.lock().unwrap(),
            vec![
                vec![
                    "start".to_owned(),
                    "--tty=false".to_owned(),
                    DEFAULT_LIMA_INSTANCE.to_owned(),
                ],
                vec![
                    "delete".to_owned(),
                    "--force".to_owned(),
                    DEFAULT_LIMA_INSTANCE.to_owned(),
                ],
                vec![
                    "create".to_owned(),
                    "--tty=false".to_owned(),
                    "--name".to_owned(),
                    DEFAULT_LIMA_INSTANCE.to_owned(),
                    cfg_str,
                ],
                vec![
                    "start".to_owned(),
                    "--tty=false".to_owned(),
                    DEFAULT_LIMA_INSTANCE.to_owned(),
                ],
            ]
        );
        let owner_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&owner_path).unwrap()).unwrap();
        assert_eq!(owner_json["ready"], true);
    }

    #[test]
    fn lima_recreates_unreportable_leftover_instance_and_surfaces_retryable_engine_start_failed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_str = tmp.path().display().to_string();
        let (paths, instance, _owner_path) = setup_lima_fixture(
            tmp.path(),
            Some(serde_json::json!({ "directory": dir_str, "apiPort": 8787 })),
            true,
        );

        let ops = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let ops_c = ops.clone();
        let instance_c = instance.clone();

        let runner = MockCommandRunner::new();
        runner.set_handler(move |spec| {
            let first = spec.args.first().map(String::as_str).unwrap_or("");
            if first == "list" {
                return Ok(CommandOutput::fail(1, "corrupt instance state"));
            }
            if matches!(first, "start" | "delete" | "create") {
                ops_c.lock().unwrap().push(spec.args.clone());
                match first {
                    "delete" => {
                        let _ = std::fs::remove_dir_all(&instance_c);
                        return Ok(CommandOutput::ok(""));
                    }
                    "create" => {
                        std::fs::create_dir_all(&instance_c).unwrap();
                        return Ok(CommandOutput::ok(""));
                    }
                    "start" => return Ok(CommandOutput::fail(1, "vm failed to boot")),
                    _ => {}
                }
            }
            Ok(CommandOutput::ok(""))
        });

        let cfg_str = paths.lima_config_file().display().to_string();
        let engine = ManagedLimaEngine::new(paths).with_explicit_api_port(8787);
        let det = engine.detect(&runner).unwrap();
        assert_eq!(det.state, EngineState::NeedsSetup);
        assert!(det.code.is_none());

        let err = engine.ensure_ready(&runner).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::EngineStartFailed);
        assert!(err.retryable);
        assert_eq!(err.exit_code(), 3);
        assert_eq!(
            *ops.lock().unwrap(),
            vec![
                vec![
                    "delete".to_owned(),
                    "--force".to_owned(),
                    DEFAULT_LIMA_INSTANCE.to_owned(),
                ],
                vec![
                    "create".to_owned(),
                    "--tty=false".to_owned(),
                    "--name".to_owned(),
                    DEFAULT_LIMA_INSTANCE.to_owned(),
                    cfg_str,
                ],
                vec![
                    "start".to_owned(),
                    "--tty=false".to_owned(),
                    DEFAULT_LIMA_INSTANCE.to_owned(),
                ],
            ]
        );
    }

    #[test]
    fn lima_does_not_delete_already_installed_instance_when_start_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_str = tmp.path().display().to_string();
        let (paths, instance, _owner_path) = setup_lima_fixture(
            tmp.path(),
            Some(serde_json::json!({ "directory": dir_str, "apiPort": 8787, "ready": true })),
            true,
        );
        let manifest = InstallationManifest::new(
            "1.0.0",
            "owner/repo",
            "https://example.invalid/compose.yaml",
            "botseat",
            EngineKind::ManagedLima,
        );
        manifest.write(&paths.manifest_file()).unwrap();

        let ops = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let ops_c = ops.clone();

        let runner = MockCommandRunner::new();
        runner.set_handler(move |spec| {
            let first = spec.args.first().map(String::as_str).unwrap_or("");
            if first == "list" {
                return Ok(CommandOutput::ok(
                    r#"{"name":"botseat-lima","status":"Stopped"}"#,
                ));
            }
            if matches!(first, "start" | "delete" | "create") {
                ops_c.lock().unwrap().push(spec.args.clone());
                return Ok(CommandOutput::fail(1, "start failed"));
            }
            Ok(CommandOutput::ok(""))
        });

        let engine = ManagedLimaEngine::new(paths);
        let err = engine.ensure_ready(&runner).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::EngineStartFailed);
        assert!(err.retryable);
        assert_eq!(
            *ops.lock().unwrap(),
            vec![vec!["start", "--tty=false", DEFAULT_LIMA_INSTANCE]]
        );
        assert!(instance.is_dir());
    }

    #[test]
    fn lima_rejects_foreign_or_unowned_instances_with_engine_unavailable_and_deletes_nothing() {
        for (name, owner, verified) in [
            ("missing-owner", None, true),
            (
                "foreign-directory",
                Some(serde_json::json!({ "directory": "/somewhere/else", "apiPort": 8787 })),
                true,
            ),
            (
                "unverified-runtime",
                Some(serde_json::json!({ "directory": "__SELF__", "apiPort": 8787 })),
                false,
            ),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let dir_str = tmp.path().display().to_string();
            let resolved_owner = owner.map(|mut v| {
                if v["directory"] == "__SELF__" {
                    v["directory"] = serde_json::Value::String(dir_str.clone());
                }
                v
            });
            let (paths, instance, _) = setup_lima_fixture(tmp.path(), resolved_owner, verified);

            let ops = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
            let ops_c = ops.clone();
            let runner = MockCommandRunner::new();
            runner.set_handler(move |spec| {
                let first = spec.args.first().map(String::as_str).unwrap_or("");
                if matches!(first, "start" | "delete" | "create") {
                    ops_c.lock().unwrap().push(spec.args.clone());
                }
                Ok(CommandOutput::ok(
                    r#"{"name":"botseat-lima","status":"Stopped"}"#,
                ))
            });

            let engine = ManagedLimaEngine::new(paths);
            let det = engine.detect(&runner).unwrap();
            assert_eq!(
                det.code,
                Some(DeployErrorCode::EngineUnavailable),
                "scenario={name}"
            );
            let err = engine.ensure_ready(&runner).unwrap_err();
            assert_eq!(
                err.code,
                DeployErrorCode::EngineUnavailable,
                "scenario={name}"
            );
            assert!(ops.lock().unwrap().is_empty(), "scenario={name}");
            assert!(instance.is_dir(), "scenario={name}");
        }
    }

    #[test]
    fn lima_validates_api_port_and_protects_installed_port() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_str = tmp.path().display().to_string();
        let (paths, _instance, _owner_path) = setup_lima_fixture(
            tmp.path(),
            Some(serde_json::json!({ "directory": dir_str, "apiPort": 8787, "ready": true })),
            true,
        );
        let manifest = InstallationManifest::new(
            "1.0.0",
            "owner/repo",
            "https://example.invalid/compose.yaml",
            "botseat",
            EngineKind::ManagedLima,
        );
        manifest.write(&paths.manifest_file()).unwrap();

        let runner = MockCommandRunner::new();
        runner.set_handler(|spec| {
            if spec.args.first().map(String::as_str) == Some("list") {
                return Ok(CommandOutput::ok(
                    r#"{"name":"botseat-lima","status":"Stopped"}"#,
                ));
            }
            Ok(CommandOutput::ok(""))
        });

        let bad_port = ManagedLimaEngine::new(paths.clone())
            .with_explicit_api_port(6200)
            .with_language(Language::ZhCn);
        let err = bad_port.ensure_ready(&runner).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::InvalidInput);
        assert!(err.message.contains("屏幕查看端口段"));

        let mismatch = ManagedLimaEngine::new(paths)
            .with_explicit_api_port(9787)
            .with_language(Language::ZhCn);
        let err2 = mismatch.ensure_ready(&runner).unwrap_err();
        assert_eq!(err2.code, DeployErrorCode::PortInUse);
        assert!(err2.message.contains("8787"));
    }

    #[derive(Clone)]
    struct WslFixtureState {
        registration: &'static str, // "owned" | "foreign" | "missing"
        wsl_version: u64,
        enabled: bool,
        optional_features_state: &'static str, // "enabled" | "vm-only" | "disabled"
        packaged_wsl_version: Option<String>,
        successful_status_when_disabled: bool,
        running: bool,
        network: String,
        network_probe_status: i32,
        update_status: i32,
        update_fixes_probe: bool,
        virtualization: &'static str, // "enabled" | "disabled"
        wsl_data_dir: String,
    }

    impl WslFixtureState {
        fn new(paths: &InstallationPaths) -> Self {
            Self {
                registration: "owned",
                wsl_version: 2,
                enabled: true,
                optional_features_state: "enabled",
                packaged_wsl_version: Some(
                    "WSL version: 3.0.5.0\r\nKernel version: 6.18.58.1\r\n".to_owned(),
                ),
                successful_status_when_disabled: false,
                running: true,
                network: "nat".to_owned(),
                network_probe_status: 0,
                update_status: 0,
                update_fixes_probe: false,
                virtualization: "enabled",
                wsl_data_dir: paths.wsl_data_dir().display().to_string(),
            }
        }
    }

    fn make_wsl_runner(state: Arc<Mutex<WslFixtureState>>) -> MockCommandRunner {
        let runner = MockCommandRunner::new();
        runner.set_handler(move |spec| {
            let mut st = state.lock().unwrap();
            if spec.program.eq_ignore_ascii_case("powershell.exe") {
                let script = spec.args.last().map(String::as_str).unwrap_or("");
                if script.contains("Win32_OptionalFeature") {
                    return Ok(CommandOutput::ok(st.optional_features_state));
                }
                if script.contains("ConvertTo-Json") {
                    if st.registration == "missing" {
                        return Ok(CommandOutput::ok(""));
                    }
                    let base = if st.registration == "owned" {
                        st.wsl_data_dir.clone()
                    } else {
                        r"D:\Other\wsl".to_owned()
                    };
                    return Ok(CommandOutput::ok(
                        serde_json::json!({
                            "BasePath": base,
                            "Version": st.wsl_version,
                        })
                        .to_string(),
                    ));
                }
                return Ok(CommandOutput::ok(st.virtualization));
            }
            if spec.args.first().map(String::as_str) == Some("--status") {
                return if st.enabled {
                    Ok(CommandOutput::ok("Default Version: 2"))
                } else {
                    Ok(CommandOutput {
                        status: if st.successful_status_when_disabled {
                            0
                        } else {
                            1
                        },
                        stdout: "0x8007019e".to_owned(),
                        stderr: String::new(),
                    })
                };
            }
            if spec.args.first().map(String::as_str) == Some("--version") {
                return match &st.packaged_wsl_version {
                    Some(v) => Ok(CommandOutput::ok(v.clone())),
                    None => Ok(CommandOutput::fail(
                        1,
                        "Invalid command line option: --version",
                    )),
                };
            }
            if spec.args.first().map(String::as_str) == Some("--update") {
                if st.update_fixes_probe {
                    st.network_probe_status = 0;
                    st.network = "nat\r\n".to_owned();
                }
                return Ok(CommandOutput {
                    status: st.update_status,
                    stdout: String::new(),
                    stderr: if st.update_status == 0 {
                        String::new()
                    } else {
                        "update failed".to_owned()
                    },
                });
            }
            if spec.args.first().map(String::as_str) == Some("--list") {
                if st.registration == "missing"
                    || (spec.args.iter().any(|a| a == "--running") && !st.running)
                {
                    return Ok(CommandOutput::ok("Ubuntu\r\n"));
                }
                let utf16_like = "b\0o\0t\0s\0e\0a\0t\0-\0e\0n\0g\0i\0n\0e\0\r\nUbuntu\r\n";
                return Ok(CommandOutput::ok(utf16_like));
            }
            if spec.args.iter().any(|a| a == "--networking-mode") {
                let is_wslinfo = spec
                    .args
                    .get(spec.args.len().saturating_sub(2))
                    .map(String::as_str)
                    == Some(WSL_NETWORKING_PROBE);
                return if is_wslinfo {
                    Ok(CommandOutput {
                        status: st.network_probe_status,
                        stdout: st.network.clone(),
                        stderr: String::new(),
                    })
                } else {
                    Ok(CommandOutput::fail(1, "wslinfo missing"))
                };
            }
            let joined = spec.args.join(" ");
            if joined.contains("systemctl start docker.service") {
                st.running = true;
                return Ok(CommandOutput::ok(""));
            }
            if joined.contains("info --format") {
                return Ok(CommandOutput::ok("28.0.0|2|6442450944|4"));
            }
            if joined.contains("compose version --short") {
                return Ok(CommandOutput::ok("v2.30.0"));
            }
            Ok(CommandOutput::ok(""))
        });
        runner
    }

    #[test]
    fn wsl_vm_only_with_packaged_wsl_does_not_require_legacy_wsl_feature() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
        {
            let mut st = state.lock().unwrap();
            st.registration = "missing";
            st.optional_features_state = "vm-only";
            st.packaged_wsl_version = Some(
                "WSL version: 3.0.5.0\r\n"
                    .chars()
                    .flat_map(|c| [c, '\0'])
                    .collect(),
            );
        }
        // Even if a prior build left a stale reboot marker, detection recovers immediately.
        let stale = DeployState {
            schema_version: 1,
            phase: "awaiting-reboot".to_owned(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            target_version: None,
            api_port: None,
            reboot_required: true,
        };
        stale.write(&paths.deploy_state_file()).unwrap();

        let runner = make_wsl_runner(state);
        let engine = ManagedWslEngine::new(paths);
        let det = engine.detect(&runner).unwrap();
        assert_eq!(det.state, EngineState::NeedsSetup);
        assert!(det.code.is_none());
        assert!(
            runner
                .recorded()
                .iter()
                .any(|c| c.args.first().map(String::as_str) == Some("--version"))
        );
    }

    #[test]
    fn wsl_vm_only_with_inbox_wsl_requires_enable_and_clears_state_after_packaged_install() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
        {
            let mut st = state.lock().unwrap();
            st.registration = "missing";
            st.optional_features_state = "vm-only";
            st.packaged_wsl_version = None;
        }
        let runner = make_wsl_runner(state.clone());
        let engine = ManagedWslEngine::new(paths.clone());

        let det = engine.detect(&runner).unwrap();
        assert_eq!(det.state, EngineState::NeedsSetup);
        assert_eq!(det.code, Some(DeployErrorCode::WslNotEnabled));

        let pending = DeployState {
            schema_version: 1,
            phase: "awaiting-reboot".to_owned(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            target_version: None,
            api_port: None,
            reboot_required: true,
        };
        pending.write(&paths.deploy_state_file()).unwrap();

        // Simulate `wsl --install --no-distribution` completing without reboot & installing packaged WSL.
        let install_runner = MockCommandRunner::new();
        install_runner.push_output(CommandOutput::ok("WSL installed successfully"));
        let res = enable_wsl_feature(&paths, &install_runner, true).unwrap();
        assert!(!res.reboot_required);
        assert!(!paths.deploy_state_file().exists());

        state.lock().unwrap().packaged_wsl_version = Some("WSL version: 3.0.5.0\r\n".to_owned());
        let after = engine.detect(&runner).unwrap();
        assert_eq!(after.state, EngineState::NeedsSetup);
        assert!(after.code.is_none());
    }

    #[test]
    fn wsl_clears_stale_reboot_required_back_to_wsl_not_enabled_after_reboot() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
        {
            let mut st = state.lock().unwrap();
            st.enabled = false;
            st.optional_features_state = "disabled";
        }
        let runner = make_wsl_runner(state);

        let now_ms = chrono::Utc::now().timestamp_millis();
        let boot_ms = Arc::new(Mutex::new(now_ms - 60 * 60 * 1000));
        let boot_ms_c = boot_ms.clone();

        let pending = DeployState {
            schema_version: 1,
            phase: "awaiting-reboot".to_owned(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            target_version: None,
            api_port: None,
            reboot_required: true,
        };
        pending.write(&paths.deploy_state_file()).unwrap();

        let engine = ManagedWslEngine::new(paths)
            .with_boot_time_ms(move || Some(*boot_ms_c.lock().unwrap()));

        assert_eq!(
            engine.detect(&runner).unwrap().code,
            Some(DeployErrorCode::RebootRequired)
        );

        // Simulate the host having rebooted after deploy-state.json was recorded.
        *boot_ms.lock().unwrap() = chrono::Utc::now().timestamp_millis() + 60_000;
        assert_eq!(
            engine.detect(&runner).unwrap().code,
            Some(DeployErrorCode::WslNotEnabled)
        );
    }

    #[test]
    fn wsl_does_not_run_update_when_wslinfo_reports_nat_or_explicit_non_nat() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let wslconfig = tmp.path().join(".wslconfig");
        let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
        state.lock().unwrap().running = false;

        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let events_c = events.clone();
        let runner = make_wsl_runner(state.clone());
        let engine = ManagedWslEngine::new(paths.clone())
            .with_wsl_config_path(Some(wslconfig.clone()))
            .with_event_callback(move |msg| events_c.lock().unwrap().push(msg.to_owned()));

        engine.ensure_ready(&runner).unwrap();
        assert!(
            !runner
                .recorded()
                .iter()
                .any(|c| c.args.first().map(String::as_str) == Some("--update"))
        );
        assert!(events.lock().unwrap().is_empty());
        assert!(!wslconfig.exists());

        for mode in ["mirrored", "virtioproxy", "none"] {
            state.lock().unwrap().running = false;
            state.lock().unwrap().network = mode.to_owned();
            let mode_runner = make_wsl_runner(state.clone());
            let err = engine.ensure_ready(&mode_runner).unwrap_err();
            assert_eq!(err.code, DeployErrorCode::EngineIncompatible, "mode={mode}");
            assert!(!err.retryable, "mode={mode}");
            assert!(
                !mode_runner
                    .recorded()
                    .iter()
                    .any(|c| c.args.first().map(String::as_str) == Some("--update")),
                "mode={mode}"
            );
            assert!(!wslconfig.exists(), "mode={mode}");
        }
    }

    #[test]
    fn wsl_runs_update_once_when_wslinfo_unavailable_and_succeeds_if_retry_reports_nat() {
        for (running, probe_status, probe_out) in
            [(false, 1, "wslinfo: not found"), (true, 0, "   \r\n")]
        {
            let tmp = tempfile::tempdir().unwrap();
            let paths = InstallationPaths::new(tmp.path().to_path_buf());
            let wslconfig = tmp.path().join(".wslconfig");
            let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
            {
                let mut st = state.lock().unwrap();
                st.running = running;
                st.network_probe_status = probe_status;
                st.network = probe_out.to_owned();
                st.update_fixes_probe = true;
            }
            let events = Arc::new(Mutex::new(Vec::<String>::new()));
            let events_c = events.clone();
            let runner = make_wsl_runner(state);
            let engine = ManagedWslEngine::new(paths)
                .with_wsl_config_path(Some(wslconfig.clone()))
                .with_event_callback(move |msg| events_c.lock().unwrap().push(msg.to_owned()));

            let ready = engine.ensure_ready(&runner).unwrap();
            assert_eq!(ready.state, EngineState::Ready);

            let recorded = runner.recorded();
            let update_calls: Vec<_> = recorded
                .iter()
                .filter(|c| c.args.first().map(String::as_str) == Some("--update"))
                .collect();
            assert_eq!(update_calls.len(), 1);
            assert_eq!(update_calls[0].args, vec!["--update"]);
            assert_eq!(update_calls[0].timeout, Some(WSL_UPDATE_TIMEOUT));
            let probe_calls = recorded
                .iter()
                .filter(|c| c.args.iter().any(|a| a == "--networking-mode"))
                .count();
            assert_eq!(probe_calls, 2);
            assert_eq!(events.lock().unwrap().len(), 1);
            assert!(events.lock().unwrap()[0].contains("WSL"));
            assert!(!wslconfig.exists());
        }
    }

    #[test]
    fn wsl_falls_back_to_read_only_wslconfig_and_treats_missing_mode_as_nat() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let missing_cfg = tmp.path().join("missing.wslconfig");
        let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
        {
            let mut st = state.lock().unwrap();
            st.running = false;
            st.network_probe_status = 1;
            st.network = String::new();
            st.update_status = 1;
        }
        let runner = make_wsl_runner(state.clone());
        let engine =
            ManagedWslEngine::new(paths.clone()).with_wsl_config_path(Some(missing_cfg.clone()));

        let ready = engine.ensure_ready(&runner).unwrap();
        assert_eq!(ready.state, EngineState::Ready);
        assert_eq!(
            runner
                .recorded()
                .iter()
                .filter(|c| c.args.first().map(String::as_str) == Some("--update"))
                .count(),
            1
        );
        assert!(!missing_cfg.exists());

        let existing_cfg = tmp.path().join(".wslconfig");
        let original = "[wsl2]\nmemory=4GB\n# networkingMode=mirrored\n";
        std::fs::write(&existing_cfg, original).unwrap();
        state.lock().unwrap().running = false;
        let runner2 = make_wsl_runner(state);
        let engine2 = ManagedWslEngine::new(paths).with_wsl_config_path(Some(existing_cfg.clone()));

        engine2.ensure_ready(&runner2).unwrap();
        assert_eq!(std::fs::read_to_string(&existing_cfg).unwrap(), original);
    }

    #[test]
    fn wsl_reports_engine_incompatible_when_wslconfig_sets_mirrored() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let wslconfig = tmp.path().join(".wslconfig");
        let original = "[wsl2]\nnetworkingMode=mirrored\n";
        std::fs::write(&wslconfig, original).unwrap();

        let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
        {
            let mut st = state.lock().unwrap();
            st.running = false;
            st.network_probe_status = 1;
            st.network = String::new();
        }
        let runner = make_wsl_runner(state.clone());
        let engine = ManagedWslEngine::new(paths).with_wsl_config_path(Some(wslconfig.clone()));

        let err = engine.ensure_ready(&runner).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::EngineIncompatible);
        assert!(!err.retryable);
        assert!(err.message.contains("requires NAT networking"));
        assert_eq!(
            runner
                .recorded()
                .iter()
                .filter(|c| c.args.first().map(String::as_str) == Some("--update"))
                .count(),
            1
        );
        assert!(
            !runner
                .recorded()
                .iter()
                .any(|c| c.args.join(" ").contains("docker.service"))
        );
        assert_eq!(std::fs::read_to_string(&wslconfig).unwrap(), original);

        state.lock().unwrap().running = true;
        let det = engine.detect(&runner).unwrap();
        assert_eq!(det.code, Some(DeployErrorCode::EngineIncompatible));
        assert_eq!(std::fs::read_to_string(&wslconfig).unwrap(), original);
    }

    #[test]
    fn wsl_returns_retryable_engine_start_failed_when_networking_mode_undeterminable() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let dir_as_cfg = tmp.path().join("wslconfig-dir");
        std::fs::create_dir_all(&dir_as_cfg).unwrap();
        let invalid_cfg = tmp.path().join("invalid.wslconfig");
        let invalid_content = "[wsl2]\nnetworkingMode=\n";
        std::fs::write(&invalid_cfg, invalid_content).unwrap();

        for cfg_opt in [Some(dir_as_cfg), Some(invalid_cfg.clone()), None] {
            let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
            {
                let mut st = state.lock().unwrap();
                st.running = false;
                st.network_probe_status = 1;
                st.network = String::new();
            }
            let runner = make_wsl_runner(state.clone());
            let engine = ManagedWslEngine::new(paths.clone())
                .with_wsl_config_path(cfg_opt.clone())
                .with_language(Language::ZhCn);

            let err = engine.ensure_ready(&runner).unwrap_err();
            assert_eq!(err.code, DeployErrorCode::EngineStartFailed);
            assert!(err.retryable);
            assert_eq!(err.exit_code(), 3);
            assert_eq!(err.message, "无法确定 WSL 网络模式。");
            assert_eq!(
                runner
                    .recorded()
                    .iter()
                    .filter(|c| c.args.first().map(String::as_str) == Some("--update"))
                    .count(),
                1
            );
            assert!(
                !runner
                    .recorded()
                    .iter()
                    .any(|c| c.args.join(" ").contains("docker.service"))
            );

            state.lock().unwrap().running = true;
            let det = engine.detect(&runner).unwrap();
            assert!(det.code.is_none());
            assert_eq!(det.state, EngineState::Stopped);
        }
        assert_eq!(
            std::fs::read_to_string(&invalid_cfg).unwrap(),
            invalid_content
        );
    }

    #[test]
    fn decode_wslconfig_supports_utf16_le_be_and_utf8_bom() {
        let text = "[wsl2]\nnetworkingMode=mirrored\n";
        let mut utf16le = vec![0xffu8, 0xfe];
        for u in text.encode_utf16() {
            utf16le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_wslconfig(&utf16le).as_deref(), Some(text));

        let mut utf16be = vec![0xfeu8, 0xff];
        for u in text.encode_utf16() {
            utf16be.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(decode_wslconfig(&utf16be).as_deref(), Some(text));

        let mut utf8bom = vec![0xefu8, 0xbb, 0xbf];
        utf8bom.extend_from_slice(text.as_bytes());
        assert_eq!(decode_wslconfig(&utf8bom).as_deref(), Some(text));

        // Embedded NUL byte is rejected as undeterminable.
        assert_eq!(decode_wslconfig(b"[wsl2]\0\n"), None);
    }

    #[test]
    fn lima_first_start_incomplete_docker_unsupported_recreates_and_returns_retryable_error() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_str = tmp.path().display().to_string();
        let (paths, instance, _owner_path) = setup_lima_fixture(
            tmp.path(),
            Some(serde_json::json!({ "directory": dir_str, "apiPort": 8787 })),
            true,
        );

        let ops = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let ops_c = ops.clone();
        let instance_c = instance.clone();

        let runner = MockCommandRunner::new();
        runner.set_handler(move |spec| {
            let first = spec.args.first().map(String::as_str).unwrap_or("");
            if first == "list" {
                return Ok(CommandOutput::ok(
                    r#"{"name":"botseat-lima","status":"Stopped"}"#,
                ));
            }
            if matches!(first, "start" | "delete" | "create") {
                ops_c.lock().unwrap().push(spec.args.clone());
                if first == "delete" {
                    let _ = std::fs::remove_dir_all(&instance_c);
                } else if first == "create" {
                    std::fs::create_dir_all(&instance_c).unwrap();
                }
                return Ok(CommandOutput::ok(""));
            }
            let joined = spec.args.join(" ");
            if joined.contains("info --format") {
                return Ok(CommandOutput::ok("28.0.0|2|6442450944|4"));
            }
            if joined.contains("compose version --short") {
                // Simulate Docker Compose plugin not installed yet during failed first provisioning.
                return Ok(CommandOutput::fail(1, "compose plugin missing"));
            }
            Ok(CommandOutput::ok(""))
        });

        let engine = ManagedLimaEngine::new(paths).with_explicit_api_port(8787);
        let err = engine.ensure_ready(&runner).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::EngineStartFailed);
        assert!(err.retryable);
        assert_eq!(err.exit_code(), 3);
        let ops_vec = ops.lock().unwrap();
        assert_eq!(ops_vec.len(), 4);
        assert_eq!(ops_vec[0][0], "start");
        assert_eq!(ops_vec[1][0], "delete");
        assert_eq!(ops_vec[2][0], "create");
        assert_eq!(ops_vec[3][0], "start");
    }

    #[cfg(unix)]
    #[test]
    fn lima_rejects_symlinked_instance_directory_without_deleting() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_str = tmp.path().display().to_string();
        let (paths, instance, _) = setup_lima_fixture(
            tmp.path(),
            Some(serde_json::json!({ "directory": dir_str, "apiPort": 8787 })),
            true,
        );
        let target = tmp.path().join("external-target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::remove_dir_all(&instance).unwrap();
        std::os::unix::fs::symlink(&target, &instance).unwrap();

        let runner = MockCommandRunner::new();
        let engine = ManagedLimaEngine::new(paths);
        let det = engine.detect(&runner).unwrap();
        assert_eq!(det.code, Some(DeployErrorCode::EngineUnavailable));
        let err = engine.ensure_ready(&runner).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::EngineUnavailable);
        assert!(runner.recorded().is_empty());
        assert!(target.is_dir());
    }

    #[test]
    fn wsl_reports_virtualization_disabled_and_rejects_wsl1() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let state = Arc::new(Mutex::new(WslFixtureState::new(&paths)));
        {
            let mut st = state.lock().unwrap();
            st.enabled = false;
            st.optional_features_state = "disabled";
            st.virtualization = "disabled";
        }
        let runner = make_wsl_runner(state.clone());
        let engine = ManagedWslEngine::new(paths).with_language(Language::ZhCn);
        let det = engine.detect(&runner).unwrap();
        assert_eq!(det.state, EngineState::Unsupported);
        assert_eq!(det.code, Some(DeployErrorCode::VirtualizationDisabled));
        assert!(det.detail.as_deref().unwrap_or("").contains("虚拟化"));

        {
            let mut st = state.lock().unwrap();
            st.enabled = true;
            st.optional_features_state = "enabled";
            st.virtualization = "enabled";
            st.wsl_version = 1;
        }
        let det_v1 = engine.detect(&runner).unwrap();
        assert_eq!(det_v1.state, EngineState::Unsupported);
        assert_eq!(det_v1.code, Some(DeployErrorCode::EngineIncompatible));
        assert!(det_v1.detail.as_deref().unwrap_or("").contains("WSL 2"));

        // Foreign WSL 1 distro must be rejected as ownership-unverified (ENGINE_UNAVAILABLE), not wrong version.
        state.lock().unwrap().registration = "foreign";
        let det_foreign_v1 = engine.detect(&runner).unwrap();
        assert_eq!(det_foreign_v1.state, EngineState::Unsupported);
        assert_eq!(
            det_foreign_v1.code,
            Some(DeployErrorCode::EngineUnavailable)
        );
    }

    #[cfg(unix)]
    #[test]
    fn inspect_wslconfig_follows_valid_symlink_and_rejects_broken_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("dotfiles.wslconfig");
        std::fs::write(&target, "[wsl2]\nnetworkingMode=mirrored\n").unwrap();
        let link = tmp.path().join(".wslconfig");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(
            inspect_wslconfig_networking(Some(&link)),
            WslConfigNetworkOutcome::NonNat
        );

        let broken = tmp.path().join("broken.wslconfig");
        std::os::unix::fs::symlink(tmp.path().join("does-not-exist"), &broken).unwrap();
        assert_eq!(
            inspect_wslconfig_networking(Some(&broken)),
            WslConfigNetworkOutcome::Undeterminable
        );
    }
}

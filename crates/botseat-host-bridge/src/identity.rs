//! Cross-platform hardware identifier reading, deterministic `machineId` derivation,
//! and race-free atomic hard-link persistence (`0600`) (`FP-091`).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::Command;

use botseat_core::CoreError;
use botseat_core::host_bridge::{HostPlatform, derive_hardware_fingerprint, derive_machine_id_v5};
use uuid::Uuid;

/// Injectable OS hardware ID source (defaults to [`SystemHardwareIdProvider`]).
pub trait HardwareIdProvider: Send + Sync {
    fn platform(&self) -> HostPlatform;
    fn read_raw_hardware_id(&self) -> Result<String, CoreError>;
}

/// Real OS hardware identifier reader:
/// - macOS: `IOPlatformUUID` via `ioreg -rd1 -c IOPlatformExpertDevice`
/// - Windows: `HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid`
/// - Linux: `/etc/machine-id` (fallback `/var/lib/dbus/machine-id`)
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemHardwareIdProvider;

impl HardwareIdProvider for SystemHardwareIdProvider {
    fn platform(&self) -> HostPlatform {
        HostPlatform::current()
    }

    fn read_raw_hardware_id(&self) -> Result<String, CoreError> {
        #[cfg(target_os = "macos")]
        {
            read_macos_io_platform_uuid()
        }
        #[cfg(target_os = "windows")]
        {
            read_windows_machine_guid()
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            read_linux_machine_id()
        }
    }
}

#[cfg(target_os = "macos")]
fn read_macos_io_platform_uuid() -> Result<String, CoreError> {
    let out = Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .map_err(|e| {
            CoreError::unavailable(
                "hardware_id_unavailable",
                format!("Failed to run ioreg for IOPlatformUUID: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(CoreError::unavailable(
            "hardware_id_unavailable",
            "ioreg exited with non-zero status",
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_io_platform_uuid(&stdout).ok_or_else(|| {
        CoreError::unavailable(
            "hardware_id_unavailable",
            "IOPlatformUUID not found in ioreg output",
        )
    })
}

/// Parse `"IOPlatformUUID" = "..."` from `ioreg -rd1 -c IOPlatformExpertDevice` output.
pub fn parse_io_platform_uuid(ioreg_output: &str) -> Option<String> {
    for line in ioreg_output.lines() {
        if line.contains("IOPlatformUUID")
            && let Some((_, rhs)) = line.split_once('=')
        {
            let cleaned = rhs.trim().trim_matches('"').trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_owned());
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn read_windows_machine_guid() -> Result<String, CoreError> {
    let out = Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .output()
        .map_err(|e| {
            CoreError::unavailable(
                "hardware_id_unavailable",
                format!("Failed to query Windows MachineGuid: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(CoreError::unavailable(
            "hardware_id_unavailable",
            "reg query MachineGuid failed",
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if line.contains("MachineGuid") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if let Some(last) = parts.last()
                && !last.is_empty()
            {
                return Ok((*last).to_owned());
            }
        }
    }
    Err(CoreError::unavailable(
        "hardware_id_unavailable",
        "MachineGuid not found in registry output",
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn read_linux_machine_id() -> Result<String, CoreError> {
    for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Ok(raw) = fs::read_to_string(path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
    }
    Err(CoreError::unavailable(
        "hardware_id_unavailable",
        "Neither /etc/machine-id nor /var/lib/dbus/machine-id is readable",
    ))
}

#[derive(Debug, Clone)]
pub struct IdentityResolveOptions {
    pub app_data_path: Option<PathBuf>,
    pub user_data_path: PathBuf,
    pub explicit_user_data_dir_flag: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMachineIdentity {
    pub machine_id: Uuid,
    pub hardware_fingerprint: Option<String>,
    pub identity_path: PathBuf,
    pub is_isolated: bool,
}

/// Resolve or atomically persist the host's `machineId` (`design.md` §2.3.1).
///
/// - Standard launch (`app_data_path` present, no `--user-data-dir`, and `user_data_path` inside
///   `app_data_path`): reads `<app_data_path>/BotSeat/machine-id` or derives deterministic RFC 4122
///   v5 UUID from OS hardware fingerprint and publishes via `O_CREAT|O_EXCL` (`0600`) + `hard_link`.
/// - Isolated launch (`--user-data-dir` or custom directory outside `app_data_path`): writes a
///   local `<user_data_path>/machine-id` and returns `hardware_fingerprint: None`.
pub fn resolve_or_persist_machine_identity(
    opts: &IdentityResolveOptions,
    provider: &dyn HardwareIdProvider,
) -> Result<ResolvedMachineIdentity, CoreError> {
    let is_standard_shared = !opts.explicit_user_data_dir_flag
        && opts
            .app_data_path
            .as_ref()
            .is_some_and(|app_dir| is_within_dir(&opts.user_data_path, app_dir));

    if !is_standard_shared {
        let id_path = opts.user_data_path.join("machine-id");
        if let Some(existing) = read_existing_uuid(&id_path) {
            return Ok(ResolvedMachineIdentity {
                machine_id: existing,
                hardware_fingerprint: None,
                identity_path: id_path,
                is_isolated: true,
            });
        }
        let generated = Uuid::new_v4();
        let persisted = persist_uuid_atomically(&id_path, generated)?;
        return Ok(ResolvedMachineIdentity {
            machine_id: persisted,
            hardware_fingerprint: None,
            identity_path: id_path,
            is_isolated: true,
        });
    }

    let shared_dir = opts
        .app_data_path
        .as_ref()
        .expect("checked is_some")
        .join("BotSeat");
    let id_path = shared_dir.join("machine-id");

    let hw_fp = match provider.read_raw_hardware_id() {
        Ok(raw) => derive_hardware_fingerprint(provider.platform(), &raw).ok(),
        Err(_) => None,
    };

    if let Some(existing) = read_existing_uuid(&id_path) {
        return Ok(ResolvedMachineIdentity {
            machine_id: existing,
            hardware_fingerprint: hw_fp,
            identity_path: id_path,
            is_isolated: false,
        });
    }

    let candidate_id = match hw_fp.as_deref() {
        Some(fp) => derive_machine_id_v5(fp)?,
        None => Uuid::new_v4(),
    };
    let persisted = persist_uuid_atomically(&id_path, candidate_id)?;
    Ok(ResolvedMachineIdentity {
        machine_id: persisted,
        hardware_fingerprint: hw_fp,
        identity_path: id_path,
        is_isolated: false,
    })
}

fn is_within_dir(child: &Path, parent: &Path) -> bool {
    let c = fs::canonicalize(child).unwrap_or_else(|_| child.to_path_buf());
    let p = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    c.starts_with(&p)
}

fn read_existing_uuid(path: &Path) -> Option<Uuid> {
    let raw = fs::read_to_string(path).ok()?;
    Uuid::parse_str(raw.trim()).ok()
}

/// Write `uuid` to a private `0600` temp file with `O_CREAT | O_EXCL` and publish via atomic
/// `hard_link`. If another concurrent process wins (`AlreadyExists`), read and return the winner's
/// UUID so concurrent launches never overwrite or corrupt the identity file.
fn persist_uuid_atomically(dest: &Path, candidate: Uuid) -> Result<Uuid, CoreError> {
    let parent = dest.parent().ok_or_else(|| {
        CoreError::unavailable(
            "identity_io_error",
            "machine-id path has no parent directory",
        )
    })?;
    fs::create_dir_all(parent).map_err(|e| {
        CoreError::unavailable(
            "identity_io_error",
            format!("Failed to create identity directory: {e}"),
        )
    })?;

    let tmp_name = format!(".machine-id.{}.tmp", Uuid::new_v4());
    let tmp_path = parent.join(tmp_name);

    let mut open_opts = OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }

    let mut file = open_opts.open(&tmp_path).map_err(|e| {
        CoreError::unavailable(
            "identity_io_error",
            format!("Failed to create temp machine-id file: {e}"),
        )
    })?;
    if let Err(e) = writeln!(file, "{candidate}").and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::unavailable(
            "identity_io_error",
            format!("Failed to write temp machine-id file: {e}"),
        ));
    }
    drop(file);

    let result = match fs::hard_link(&tmp_path, dest) {
        Ok(()) => Ok(candidate),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_existing_uuid(dest)
            .ok_or_else(|| {
                CoreError::unavailable(
                    "identity_io_error",
                    "Existing machine-id file is unreadable or corrupt",
                )
            }),
        Err(e) => Err(CoreError::unavailable(
            "identity_io_error",
            format!("Failed to publish machine-id via atomic hard link: {e}"),
        )),
    };
    let _ = fs::remove_file(&tmp_path);
    result
}

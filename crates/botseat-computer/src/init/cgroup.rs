//! Linux `nsdelegate`-compatible `cgroup v2` root verification & delegated subgroup isolation
//! (`Spec 007` `FP-046` / §2.3.1 / §4.1).
//!
//! Critical invariants:
//! 1. NEVER writes container root `/sys/fs/cgroup/memory.max` or `memory.swap.max` (root ceiling
//!    is pre-set via Compose `mem_limit`/`memswap_limit` by `Spec 003` CLI).
//! 2. Verifies root `memory.max` is a finite integer >= 64 MiB (rejects `"max"` or `< 64 MiB`).
//! 3. Creates delegated `supervisor/` and `desktops/` subgroups and enables `+memory`.
//! 4. Pre-creates `desktops/<botId>`, writes its `memory.max`, opens `cgroup.procs` with `O_CLOEXEC`,
//!    and exposes an async-signal-safe `attach_current_process_fd(raw_fd)` helper for `pre_exec`.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::io::{AsRawFd, RawFd};

/// Minimum allowed container root memory ceiling (64 MiB).
pub const MIN_MEMORY_LIMIT_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum retries for `EBUSY` when migrating processes before enabling `+memory`.
const SUBTREE_CONTROL_MAX_RETRIES: usize = 100;

/// Verified root cgroup v2 setup summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CgroupSetupReport {
    pub root_memory_max_bytes: u64,
    pub supervisor_dir: PathBuf,
    pub desktops_dir: PathBuf,
    pub delegated_subgroups_ready: bool,
    pub degraded_reason: Option<String>,
}

/// Parent-prepared desktop cgroup handle whose raw FD can be used safely inside `pre_exec`.
pub struct PreparedDesktopCgroup {
    pub dir: PathBuf,
    pub memory_max_bytes: u64,
    procs_file: File,
}

impl PreparedDesktopCgroup {
    #[cfg(unix)]
    pub fn procs_raw_fd(&self) -> RawFd {
        self.procs_file.as_raw_fd()
    }
}

/// Async-signal-safe helper intended for `CommandExt::pre_exec`.
///
/// Performs ZERO heap allocation, ZERO locking, and ZERO Rust std formatting — only a single
/// direct `libc::write(fd, b"0\n")` syscall!
///
/// # Safety
/// `procs_fd` must be a valid open writable file descriptor referring to a cgroup `cgroup.procs`
/// file prepared by the parent process before `fork`/`spawn`.
#[cfg(unix)]
pub unsafe fn attach_self_to_cgroup_async_signal_safe(procs_fd: RawFd) -> std::io::Result<()> {
    const SELF_PID_LINE: &[u8] = b"0\n";
    let rc = unsafe {
        libc::write(
            procs_fd,
            SELF_PID_LINE.as_ptr().cast::<libc::c_void>(),
            SELF_PID_LINE.len(),
        )
    };
    if rc == SELF_PID_LINE.len() as isize {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Read-only verification of container root `cgroup v2` memory ceiling (compatible with `nsdelegate`).
///
/// Never modifies `/sys/fs/cgroup/memory.max` or `memory.swap.max`.
pub fn verify_root_memory_limit_readonly(
    cgroup_root: &Path,
    require_cgroup2_fs_magic: bool,
) -> Result<u64, String> {
    if require_cgroup2_fs_magic {
        verify_cgroup2_super_magic(cgroup_root)?;
    }

    let mem_max_path = cgroup_root.join("memory.max");
    let raw = fs::read_to_string(&mem_max_path).map_err(|e| {
        format!(
            "Failed to read container root cgroup memory limit '{}': {e}",
            mem_max_path.display()
        )
    })?;
    let trimmed = raw.trim();
    if trimmed == "max" {
        return Err(
            "Container root /sys/fs/cgroup/memory.max is unbounded ('max'); set Compose mem_limit/memswap_limit (<= 75% host RAM) before starting computer container"
                .to_owned(),
        );
    }
    let bytes = trimmed.parse::<u64>().map_err(|_| {
        format!(
            "Invalid root cgroup memory.max value '{trimmed}' in '{}'",
            mem_max_path.display()
        )
    })?;
    if bytes < MIN_MEMORY_LIMIT_BYTES {
        return Err(format!(
            "Container root memory.max ({bytes} bytes) is below minimum required {MIN_MEMORY_LIMIT_BYTES} bytes (64 MiB)"
        ));
    }
    Ok(bytes)
}

/// Complete `nsdelegate`-compatible cgroup v2 subgroup bootstrap:
/// 1. Read-only verify finite root `memory.max` >= 64 MiB (always Fail-Closed).
/// 2. Create `supervisor/` and migrate all PIDs listed in root `cgroup.procs` into `supervisor/cgroup.procs`.
/// 3. Enable `+memory` in root `cgroup.subtree_control` (retrying `EBUSY` up to 100 times).
/// 4. Create `desktops/` (`0755`) and enable `+memory` in `desktops/cgroup.subtree_control`.
///
/// When the host container runtime mounts `/sys/fs/cgroup` read-only (`EROFS` / `EACCES` / `EPERM`),
/// returns `Ok` with `delegated_subgroups_ready = false` and an explicit `degraded_reason` so the
/// container can still operate safely under its verified finite root `memory.max` ceiling.
pub fn bootstrap_delegated_cgroups(
    cgroup_root: &Path,
    require_cgroup2_fs_magic: bool,
) -> Result<CgroupSetupReport, String> {
    let root_memory_max_bytes =
        verify_root_memory_limit_readonly(cgroup_root, require_cgroup2_fs_magic)?;

    let supervisor_dir = cgroup_root.join("supervisor");
    let desktops_dir = cgroup_root.join("desktops");

    let is_ro_or_perm = |e: &std::io::Error| -> bool {
        matches!(
            e.kind(),
            std::io::ErrorKind::ReadOnlyFilesystem | std::io::ErrorKind::PermissionDenied
        ) || matches!(
            e.raw_os_error(),
            Some(libc::EROFS) | Some(libc::EACCES) | Some(libc::EPERM)
        )
    };

    let degraded = |reason: String| -> CgroupSetupReport {
        CgroupSetupReport {
            root_memory_max_bytes,
            supervisor_dir: supervisor_dir.clone(),
            desktops_dir: desktops_dir.clone(),
            delegated_subgroups_ready: false,
            degraded_reason: Some(reason),
        }
    };

    if let Err(e) = fs::create_dir_all(&supervisor_dir) {
        if is_ro_or_perm(&e) {
            return Ok(degraded(format!(
                "cgroup filesystem '{}' is read-only or non-delegated ({e})",
                cgroup_root.display()
            )));
        }
        return Err(format!(
            "Failed to create supervisor cgroup '{}': {e}",
            supervisor_dir.display()
        ));
    }
    if let Err(e) = fs::create_dir_all(&desktops_dir) {
        if is_ro_or_perm(&e) {
            return Ok(degraded(format!(
                "cannot create desktops cgroup '{}' ({e})",
                desktops_dir.display()
            )));
        }
        return Err(format!(
            "Failed to create desktops cgroup '{}': {e}",
            desktops_dir.display()
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&desktops_dir, fs::Permissions::from_mode(0o755));
    }

    let root_procs = cgroup_root.join("cgroup.procs");
    let sup_procs = supervisor_dir.join("cgroup.procs");
    let root_subtree = cgroup_root.join("cgroup.subtree_control");
    let desktops_subtree = desktops_dir.join("cgroup.subtree_control");

    let mut enabled_root = false;
    let mut last_err = String::new();
    for _ in 0..SUBTREE_CONTROL_MAX_RETRIES {
        migrate_all_root_pids(&root_procs, &sup_procs)?;
        match write_subtree_memory(&root_subtree) {
            Ok(()) => {
                enabled_root = true;
                break;
            }
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
                last_err = e.to_string();
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) if is_ro_or_perm(&e) => {
                return Ok(degraded(format!(
                    "cannot write '{}': {e}",
                    root_subtree.display()
                )));
            }
            Err(e) => {
                return Err(format!(
                    "Failed to enable +memory in '{}': {e}",
                    root_subtree.display()
                ));
            }
        }
    }
    if !enabled_root {
        return Err(format!(
            "Exhausted retries enabling +memory in '{}': {last_err}",
            root_subtree.display()
        ));
    }

    if let Err(e) = write_subtree_memory(&desktops_subtree) {
        if is_ro_or_perm(&e) {
            return Ok(degraded(format!(
                "cannot write '{}': {e}",
                desktops_subtree.display()
            )));
        }
        return Err(format!(
            "Failed to enable +memory in '{}': {e}",
            desktops_subtree.display()
        ));
    }

    // Best-effort enable `+cpu` alongside `+memory` when the host kernel exposes the cpu
    // controller (writing both together avoids clobbering `+memory` on regular test filesystems).
    let _ = fs::write(&root_subtree, b"+memory +cpu\n");
    let _ = fs::write(&desktops_subtree, b"+memory +cpu\n");

    Ok(CgroupSetupReport {
        root_memory_max_bytes,
        supervisor_dir,
        desktops_dir,
        delegated_subgroups_ready: true,
        degraded_reason: None,
    })
}

/// Parent-side preparation of `/sys/fs/cgroup/desktops/<botId>` BEFORE `spawn()`.
///
/// Writes `memory.max` and opens `cgroup.procs` (`O_CLOEXEC`) so child `pre_exec` performs
/// zero heap allocation or filesystem operations.
pub fn prepare_desktop_slot_cgroup(
    desktops_dir: &Path,
    bot_id: &str,
    slot_memory_max_bytes: u64,
) -> Result<PreparedDesktopCgroup, String> {
    if bot_id.is_empty() || bot_id.contains('/') || bot_id.contains("..") {
        return Err(format!("Invalid bot_id '{bot_id}' for desktop cgroup"));
    }
    let effective_limit = slot_memory_max_bytes.max(MIN_MEMORY_LIMIT_BYTES);
    let slot_dir = desktops_dir.join(bot_id);
    fs::create_dir_all(&slot_dir).map_err(|e| {
        format!(
            "Failed to create desktop cgroup '{}': {e}",
            slot_dir.display()
        )
    })?;

    fs::write(slot_dir.join("memory.max"), format!("{effective_limit}\n")).map_err(|e| {
        format!(
            "Failed to write desktop cgroup memory.max in '{}': {e}",
            slot_dir.display()
        )
    })?;

    let procs_path = slot_dir.join("cgroup.procs");
    let procs_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&procs_path)
        .map_err(|e| {
            format!(
                "Failed to open desktop cgroup.procs '{}': {e}",
                procs_path.display()
            )
        })?;

    Ok(PreparedDesktopCgroup {
        dir: slot_dir,
        memory_max_bytes: effective_limit,
        procs_file,
    })
}

/// Read container root `memory.max` in bytes (`None` when unbounded `"max"` or unavailable).
pub fn read_cgroup_memory_limit_bytes(cgroup_root: &Path) -> Option<u64> {
    let raw = fs::read_to_string(cgroup_root.join("memory.max")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "max" {
        return None;
    }
    trimmed.parse::<u64>().ok().filter(|&v| v > 0)
}

/// Read container root `cpu.max` quota in cores (`None` when unbounded `"max"` or unavailable).
pub fn read_cgroup_cpu_limit_cores(cgroup_root: &Path) -> Option<f64> {
    let raw = fs::read_to_string(cgroup_root.join("cpu.max")).ok()?;
    let mut parts = raw.split_whitespace();
    let quota_str = parts.next()?;
    if quota_str == "max" {
        return None;
    }
    let quota_us: f64 = quota_str.parse().ok()?;
    let period_us: f64 = parts
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(100_000.0);
    if quota_us <= 0.0 || period_us <= 0.0 {
        return None;
    }
    Some((quota_us / period_us * 100.0).round() / 100.0)
}

/// Write cgroup v2 `memory.max` on a delegated subgroup directory.
pub fn apply_cgroup_memory_limit(
    cgroup_dir: &Path,
    memory_limit_bytes: Option<u64>,
) -> Result<(), String> {
    let path = cgroup_dir.join("memory.max");
    let content = match memory_limit_bytes {
        Some(bytes) => format!("{}\n", bytes.max(MIN_MEMORY_LIMIT_BYTES)),
        None => "max\n".to_owned(),
    };
    fs::write(&path, content).map_err(|e| format!("Failed to write '{}': {e}", path.display()))
}

/// Write cgroup v2 `cpu.max` on a delegated subgroup directory (`100_000 us` period).
pub fn apply_cgroup_cpu_limit(
    cgroup_dir: &Path,
    cpu_limit_cores: Option<f64>,
) -> Result<(), String> {
    let path = cgroup_dir.join("cpu.max");
    let content = match cpu_limit_cores {
        Some(cores) if cores.is_finite() && cores > 0.0 => {
            let period_us: u64 = 100_000;
            let quota_us = ((cores * period_us as f64).round() as u64).max(1_000);
            format!("{quota_us} {period_us}\n")
        }
        _ => "max 100000\n".to_owned(),
    };
    fs::write(&path, content).map_err(|e| format!("Failed to write '{}': {e}", path.display()))
}

fn migrate_all_root_pids(root_procs: &Path, sup_procs: &Path) -> Result<(), String> {
    if !root_procs.exists() {
        return Ok(());
    }
    let content = fs::read_to_string(root_procs)
        .map_err(|e| format!("Failed to read '{}': {e}", root_procs.display()))?;
    for line in content.lines() {
        let pid = line.trim();
        if pid.is_empty() {
            continue;
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(sup_procs)
            .map_err(|e| format!("Failed to open '{}': {e}", sup_procs.display()))?;
        // Ignore ESRCH if transient process exited during migration.
        if let Err(e) = writeln!(f, "{pid}")
            && e.raw_os_error() != Some(libc::ESRCH)
        {
            return Err(format!(
                "Failed to migrate PID {pid} into '{}': {e}",
                sup_procs.display()
            ));
        }
    }
    Ok(())
}

fn write_subtree_memory(path: &Path) -> std::io::Result<()> {
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    f.write_all(b"+memory\n")
}

#[cfg(target_os = "linux")]
fn verify_cgroup2_super_magic(cgroup_root: &Path) -> Result<(), String> {
    use std::ffi::CString;
    const CGROUP2_SUPER_MAGIC: i64 = 0x6367_7270;
    let cpath = CString::new(cgroup_root.to_string_lossy().as_bytes())
        .map_err(|_| "Invalid cgroup path".to_owned())?;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statfs(cpath.as_ptr(), &mut st) };
    if rc != 0 {
        return Err(format!(
            "statfs('{}') failed: {}",
            cgroup_root.display(),
            std::io::Error::last_os_error()
        ));
    }
    #[allow(clippy::unnecessary_cast)]
    if st.f_type as i64 != CGROUP2_SUPER_MAGIC {
        return Err(format!(
            "'{}' is not a cgroup v2 mount (f_type=0x{:x})",
            cgroup_root.display(),
            st.f_type
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn verify_cgroup2_super_magic(_cgroup_root: &Path) -> Result<(), String> {
    Err("cgroup v2 kernel magic verification requires Linux".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unbounded_max_and_too_small_root_limits() {
        let tmp = tempfile::tempdir().unwrap();
        let cg = tmp.path();

        fs::write(cg.join("memory.max"), "max\n").unwrap();
        assert!(verify_root_memory_limit_readonly(cg, false).is_err());

        fs::write(cg.join("memory.max"), "1048576\n").unwrap();
        assert!(verify_root_memory_limit_readonly(cg, false).is_err());

        fs::write(cg.join("memory.max"), "1073741824\n").unwrap();
        assert_eq!(
            verify_root_memory_limit_readonly(cg, false).unwrap(),
            1_073_741_824
        );
    }

    #[test]
    fn bootstraps_delegated_subgroups_without_mutating_root_memory_max() {
        let tmp = tempfile::tempdir().unwrap();
        let cg = tmp.path();
        fs::write(cg.join("memory.max"), "2147483648\n").unwrap();
        fs::write(cg.join("cgroup.procs"), "1\n42\n").unwrap();

        let report = bootstrap_delegated_cgroups(cg, false).unwrap();
        assert_eq!(report.root_memory_max_bytes, 2_147_483_648);
        assert!(report.delegated_subgroups_ready);
        assert!(report.degraded_reason.is_none());
        assert_eq!(
            fs::read_to_string(cg.join("memory.max")).unwrap(),
            "2147483648\n"
        );
        assert!(
            fs::read_to_string(cg.join("cgroup.subtree_control"))
                .unwrap()
                .contains("+memory")
        );
        assert!(
            fs::read_to_string(report.desktops_dir.join("cgroup.subtree_control"))
                .unwrap()
                .contains("+memory")
        );
        assert!(
            fs::read_to_string(report.supervisor_dir.join("cgroup.procs"))
                .unwrap()
                .contains("1\n")
        );

        let slot =
            prepare_desktop_slot_cgroup(&report.desktops_dir, "bot-alpha", 512 * 1024 * 1024)
                .unwrap();
        assert_eq!(
            fs::read_to_string(slot.dir.join("memory.max"))
                .unwrap()
                .trim(),
            "536870912"
        );
    }

    #[cfg(unix)]
    #[test]
    fn degrades_gracefully_when_cgroup_root_is_read_only() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let cg = tmp.path();
        fs::write(cg.join("memory.max"), "1610612736\n").unwrap();
        // Make directory read-only so creating `supervisor/` fails with EACCES (non-root)
        fs::set_permissions(cg, fs::Permissions::from_mode(0o555)).unwrap();

        let res = bootstrap_delegated_cgroups(cg, false);
        // Restore writable perms before assertions so tempdir cleanup succeeds
        let _ = fs::set_permissions(cg, fs::Permissions::from_mode(0o755));

        let report = res.unwrap();
        assert_eq!(report.root_memory_max_bytes, 1_610_612_736);
        if unsafe { libc::geteuid() } != 0 {
            assert!(!report.delegated_subgroups_ready);
            assert!(report.degraded_reason.is_some());
        }
    }

    #[test]
    fn reads_and_writes_cgroup_v2_cpu_and_memory_limits() {
        let tmp = tempfile::tempdir().unwrap();
        let cg = tmp.path();

        assert_eq!(read_cgroup_cpu_limit_cores(cg), None);
        assert_eq!(read_cgroup_memory_limit_bytes(cg), None);

        apply_cgroup_cpu_limit(cg, Some(2.5)).unwrap();
        assert_eq!(read_cgroup_cpu_limit_cores(cg), Some(2.5));

        apply_cgroup_cpu_limit(cg, None).unwrap();
        assert_eq!(read_cgroup_cpu_limit_cores(cg), None);

        apply_cgroup_memory_limit(cg, Some(4 * 1024 * 1024 * 1024)).unwrap();
        assert_eq!(
            read_cgroup_memory_limit_bytes(cg),
            Some(4 * 1024 * 1024 * 1024)
        );

        apply_cgroup_memory_limit(cg, None).unwrap();
        assert_eq!(read_cgroup_memory_limit_bytes(cg), None);
    }
}

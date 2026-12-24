//! System resource telemetry with 2-second short cache and `cgroup v2` memory preference (`FP-047`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

const TELEMETRY_CACHE_TTL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemResources {
    pub cpu_percent: f64,
    pub memory_percent: f64,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub disk_percent: f64,
    pub disk_used_bytes: u64,
    pub disk_total_bytes: u64,
    pub sampled_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemTelemetry {
    pub os: String,
    #[serde(default)]
    pub arch: String,
    pub resources: SystemResources,
}

struct CachedSample {
    captured_at: Instant,
    telemetry: SystemTelemetry,
}

pub struct TelemetryCollector {
    workspace_root: PathBuf,
    cgroup_root: PathBuf,
    cache: Mutex<Option<CachedSample>>,
}

impl TelemetryCollector {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            cgroup_root: PathBuf::from("/sys/fs/cgroup"),
            cache: Mutex::new(None),
        }
    }

    pub fn with_cgroup_root(mut self, cgroup_root: PathBuf) -> Self {
        self.cgroup_root = cgroup_root;
        self
    }

    pub fn sample(&self) -> SystemTelemetry {
        let mut guard = self.cache.lock().expect("telemetry mutex poisoned");
        if let Some(cached) = guard.as_ref()
            && cached.captured_at.elapsed() < TELEMETRY_CACHE_TTL
        {
            return cached.telemetry.clone();
        }
        let fresh = self.collect_uncached();
        *guard = Some(CachedSample {
            captured_at: Instant::now(),
            telemetry: fresh.clone(),
        });
        fresh
    }

    fn collect_uncached(&self) -> SystemTelemetry {
        let (mem_used, mem_total) = read_memory_usage(&self.cgroup_root);
        let mem_pct = if mem_total > 0 {
            ((mem_used as f64 / mem_total as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        let (disk_used, disk_total) = read_disk_usage(&self.workspace_root);
        let disk_pct = if disk_total > 0 {
            ((disk_used as f64 / disk_total as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        let cpu_pct = read_cpu_load_percent();

        SystemTelemetry {
            os: detect_os_pretty_name(),
            arch: std::env::consts::ARCH.to_owned(),
            resources: SystemResources {
                cpu_percent: round2(cpu_pct),
                memory_percent: round2(mem_pct),
                memory_used_bytes: mem_used,
                memory_total_bytes: mem_total,
                disk_percent: round2(disk_pct),
                disk_used_bytes: disk_used,
                disk_total_bytes: disk_total,
                sampled_at: Utc::now(),
            },
        }
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn detect_os_pretty_name() -> String {
    if let Ok(raw) = fs::read_to_string("/etc/os-release") {
        let mut pretty: Option<String> = None;
        let mut name: Option<String> = None;
        let mut version: Option<String> = None;
        for line in raw.lines() {
            let trimmed = line.trim();
            if let Some(v) = trimmed.strip_prefix("PRETTY_NAME=") {
                pretty = Some(v.trim_matches('"').trim_matches('\'').to_owned());
            } else if let Some(v) = trimmed.strip_prefix("NAME=") {
                name = Some(v.trim_matches('"').trim_matches('\'').to_owned());
            } else if let Some(v) = trimmed.strip_prefix("VERSION_ID=") {
                version = Some(v.trim_matches('"').trim_matches('\'').to_owned());
            }
        }
        if let Some(p) = pretty.filter(|s| !s.is_empty()) {
            return p;
        }
        if let Some(n) = name.filter(|s| !s.is_empty()) {
            return match version.filter(|s| !s.is_empty()) {
                Some(v) => format!("{n} {v}"),
                None => n,
            };
        }
    }
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn read_memory_usage(cgroup_root: &Path) -> (u64, u64) {
    // Prefer cgroup v2 memory.max and memory.current inside Linux containers.
    let cg_max = fs::read_to_string(cgroup_root.join("memory.max"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    let cg_cur = fs::read_to_string(cgroup_root.join("memory.current"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    if let (Some(total), Some(used)) = (cg_max, cg_cur)
        && total > 0
    {
        return (used.min(total), total);
    }

    // Fallback: Linux /proc/meminfo
    if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
        let mut total_kb = 0u64;
        let mut avail_kb = 0u64;
        for line in meminfo.lines() {
            if let Some(v) = line.strip_prefix("MemTotal:") {
                total_kb = v
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
            } else if let Some(v) = line.strip_prefix("MemAvailable:") {
                avail_kb = v
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
            }
        }
        if total_kb > 0 {
            let total = total_kb * 1024;
            let used = total.saturating_sub(avail_kb * 1024);
            return (used, total);
        }
    }

    // Portable fallback for macOS / non-cgroup hosts
    (256 * 1024 * 1024, 4 * 1024 * 1024 * 1024)
}

#[cfg(unix)]
pub fn read_disk_usage(path: &Path) -> (u64, u64) {
    use std::ffi::CString;
    let target = if path.exists() { path } else { Path::new("/") };
    let Ok(cpath) = CString::new(target.to_string_lossy().as_bytes()) else {
        return (0, 0);
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut st) };
    if rc != 0 {
        return (0, 0);
    }
    #[allow(clippy::unnecessary_cast)]
    let frsize = if st.f_frsize > 0 {
        st.f_frsize as u64
    } else {
        st.f_bsize as u64
    };
    #[allow(clippy::unnecessary_cast)]
    let total = (st.f_blocks as u64).saturating_mul(frsize);
    #[allow(clippy::unnecessary_cast)]
    let avail = (st.f_bavail as u64).saturating_mul(frsize);
    let used = total.saturating_sub(avail);
    (used, total)
}

#[cfg(not(unix))]
pub fn read_disk_usage(_path: &Path) -> (u64, u64) {
    (0, 0)
}

fn read_cpu_load_percent() -> f64 {
    if let Ok(loadavg) = fs::read_to_string("/proc/loadavg")
        && let Some(one_min) = loadavg
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<f64>().ok())
    {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get() as f64)
            .unwrap_or(1.0);
        return ((one_min / cpus) * 100.0).clamp(0.0, 100.0);
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_cgroup_v2_memory_limits_when_present() {
        let tmp = tempfile::tempdir().unwrap();
        let cg = tmp.path().join("cg");
        fs::create_dir_all(&cg).unwrap();
        fs::write(cg.join("memory.max"), "1073741824\n").unwrap();
        fs::write(cg.join("memory.current"), "268435456\n").unwrap();

        let collector = TelemetryCollector::new(tmp.path().to_path_buf()).with_cgroup_root(cg);
        let sample = collector.sample();
        assert_eq!(sample.resources.memory_total_bytes, 1_073_741_824);
        assert_eq!(sample.resources.memory_used_bytes, 268_435_456);
        assert!((sample.resources.memory_percent - 25.0).abs() < 0.01);
    }
}

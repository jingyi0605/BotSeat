//! Host resource telemetry for `GET /api/v0/system/activity` (Spec 012.1 requirement 1).
//!
//! One short CPU sample (500 ms) shared by concurrent viewers for one second, with no
//! background collector. Memory on Linux uses `MemTotal - MemAvailable` so reclaimable page
//! cache is not reported as pressure; the disk gauge reports the filesystem holding the
//! server's asset root (the BotSeat data disk).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;
use sysinfo::{CpuRefreshKind, Disks, MemoryRefreshKind, RefreshKind, System};
use tokio::sync::Mutex;

const CACHE_TTL: Duration = Duration::from_secs(1);
const CPU_SAMPLE_WINDOW: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostTelemetry {
    pub sampled_at: DateTime<Utc>,
    pub cpu_percent: Option<f64>,
    pub memory_percent: Option<f64>,
    pub disk_percent: Option<f64>,
}

/// Rounds `used / total` to one decimal place in `0..=100`; `None` when not measurable.
pub fn usage_percent(used: f64, total: f64) -> Option<f64> {
    if !used.is_finite() || !total.is_finite() || total <= 0.0 {
        return None;
    }
    let pct = (used / total * 100.0).clamp(0.0, 100.0);
    Some((pct * 10.0).round() / 10.0)
}

/// Parses `/proc/meminfo` and returns `(MemTotal - MemAvailable) / MemTotal`.
pub fn linux_memory_percent(meminfo: &str) -> Option<f64> {
    let value = |key: &str| -> Option<f64> {
        meminfo.lines().find_map(|line| {
            let rest = line.strip_prefix(key)?.strip_prefix(':')?;
            rest.split_whitespace().next()?.parse::<f64>().ok()
        })
    };
    let total = value("MemTotal")?;
    let available = value("MemAvailable")?;
    usage_percent(total - available, total)
}

fn memory_percent() -> Option<f64> {
    if cfg!(target_os = "linux")
        && let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo")
        && let Some(pct) = linux_memory_percent(&meminfo)
    {
        return Some(pct);
    }
    let sys = System::new_with_specifics(
        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    usage_percent(sys.used_memory() as f64, sys.total_memory() as f64)
}

/// Picks the mounted filesystem with the longest mount point that prefixes `path`.
fn disk_percent(path: &Path) -> Option<f64> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let disks = Disks::new_with_refreshed_list();
    let disk = disks
        .list()
        .iter()
        .filter(|d| target.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())?;
    let total = disk.total_space() as f64;
    usage_percent(total - disk.available_space() as f64, total)
}

async fn sample(asset_root: PathBuf) -> HostTelemetry {
    let mut sys = System::new_with_specifics(
        RefreshKind::nothing().with_cpu(CpuRefreshKind::nothing().with_cpu_usage()),
    );
    sys.refresh_cpu_usage();
    tokio::time::sleep(CPU_SAMPLE_WINDOW.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL)).await;
    sys.refresh_cpu_usage();
    let cpu = f64::from(sys.global_cpu_usage());
    let cpu_percent = usage_percent(cpu, 100.0);
    let (memory_percent, disk_percent) =
        tokio::task::spawn_blocking(move || (memory_percent(), disk_percent(&asset_root)))
            .await
            .unwrap_or((None, None));
    HostTelemetry {
        sampled_at: Utc::now(),
        cpu_percent,
        memory_percent,
        disk_percent,
    }
}

/// Shared sampler: concurrent callers within the TTL receive the same snapshot.
#[derive(Default)]
pub struct HostTelemetryReader {
    cached: Mutex<Option<(Instant, HostTelemetry)>>,
}

impl HostTelemetryReader {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn read(&self, asset_root: &Path) -> HostTelemetry {
        // Holding the lock while sampling makes concurrent viewers wait for one sample.
        let mut guard = self.cached.lock().await;
        if let Some((at, value)) = guard.as_ref()
            && at.elapsed() < CACHE_TTL
        {
            return *value;
        }
        let value = sample(asset_root.to_path_buf()).await;
        *guard = Some((Instant::now(), value));
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_percent_rounds_and_clamps() {
        assert_eq!(usage_percent(1.0, 3.0), Some(33.3));
        assert_eq!(usage_percent(5.0, 4.0), Some(100.0));
        assert_eq!(usage_percent(-1.0, 4.0), Some(0.0));
        assert_eq!(usage_percent(1.0, 0.0), None);
        assert_eq!(usage_percent(f64::NAN, 1.0), None);
    }

    #[test]
    fn linux_memory_uses_mem_available() {
        let meminfo = "MemTotal:       16000000 kB\nMemFree:          500000 kB\nMemAvailable:    12000000 kB\nBuffers: 1 kB\n";
        assert_eq!(linux_memory_percent(meminfo), Some(25.0));
        assert_eq!(linux_memory_percent("MemTotal: 10 kB\n"), None);
    }

    #[tokio::test]
    async fn reader_returns_measurable_snapshot_and_caches() {
        let reader = HostTelemetryReader::new();
        let dir = std::env::temp_dir();
        let first = reader.read(&dir).await;
        let second = reader.read(&dir).await;
        assert_eq!(first, second, "second read within TTL reuses the sample");
        for v in [first.cpu_percent, first.memory_percent, first.disk_percent] {
            let v = v.expect("telemetry should be measurable on the test host");
            assert!((0.0..=100.0).contains(&v));
        }
    }
}

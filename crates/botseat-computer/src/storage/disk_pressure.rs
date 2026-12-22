//! Disk pressure hysteresis monitor with persistent per-episode bot reminder ledger (`FP-055`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use botseat_core::execution_env::{DiskPressureLevel, evaluate_disk_pressure};
use serde::{Deserialize, Serialize};

use crate::lifecycle::atomic_write_json;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskPressureState {
    pub level: DiskPressureLevel,
    pub episode_id: u64,
    pub reminded_bot_ids: BTreeSet<String>,
    pub last_available_bytes: u64,
    pub last_total_bytes: u64,
}

pub struct DiskPressureMonitor {
    ledger_path: PathBuf,
    state: Mutex<DiskPressureState>,
}

impl DiskPressureMonitor {
    pub fn open(state_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(state_dir).map_err(|e| e.to_string())?;
        let ledger_path = state_dir.join("disk-pressure-ledger.json");
        let initial = if ledger_path.is_file() {
            fs::read_to_string(&ledger_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            DiskPressureState::default()
        };
        Ok(Self {
            ledger_path,
            state: Mutex::new(initial),
        })
    }

    /// Observe current filesystem available/total bytes and update hysteresis level + episode ledger.
    pub fn observe(
        &self,
        available_bytes: u64,
        total_bytes: u64,
    ) -> Result<DiskPressureState, String> {
        let mut guard = self.state.lock().expect("disk pressure mutex poisoned");
        let prev = guard.level;
        let next = evaluate_disk_pressure(prev, available_bytes, total_bytes);
        guard.last_available_bytes = available_bytes;
        guard.last_total_bytes = total_bytes;

        if prev == DiskPressureLevel::Normal && next != DiskPressureLevel::Normal {
            guard.episode_id += 1;
            guard.reminded_bot_ids.clear();
        } else if next == DiskPressureLevel::Normal && prev != DiskPressureLevel::Normal {
            guard.reminded_bot_ids.clear();
        }
        guard.level = next;
        let snapshot = guard.clone();
        atomic_write_json(&self.ledger_path, &snapshot)?;
        Ok(snapshot)
    }

    /// Return a `<system_reminder>` for `bot_id` AT MOST ONCE per active low-disk episode.
    pub fn maybe_reminder_for_bot(&self, bot_id: &str) -> Result<Option<String>, String> {
        let mut guard = self.state.lock().expect("disk pressure mutex poisoned");
        if guard.level == DiskPressureLevel::Normal {
            return Ok(None);
        }
        if !guard.reminded_bot_ids.insert(bot_id.to_owned()) {
            return Ok(None);
        }
        let avail_gib = guard.last_available_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        let severity = match guard.level {
            DiskPressureLevel::Hard => "CRITICAL (hard threshold)",
            DiskPressureLevel::Soft => "LOW (soft threshold)",
            DiskPressureLevel::Normal => unreachable!(),
        };
        let reminder = format!(
            "<system_reminder>\nDisk space is {severity} ({avail_gib:.2} GiB remaining). Report the largest workspace directories to the user and ask for explicit consent before deleting any files.\n</system_reminder>"
        );
        atomic_write_json(&self.ledger_path, &*guard)?;
        Ok(Some(reminder))
    }

    pub fn snapshot(&self) -> DiskPressureState {
        self.state
            .lock()
            .expect("disk pressure mutex poisoned")
            .clone()
    }
}

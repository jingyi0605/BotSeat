//! Computer `8790` control-plane lifecycle (`active -> draining -> wiped`),
//! constant-time Bearer token authentication, and monotonic `X-BotSeat-Control-Epoch`
//! persistence (`FP-047`).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

/// Lifecycle mode of the `botseat-computer` sandbox instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerLifecycleMode {
    #[default]
    Active,
    Draining,
    Wiped,
}

impl ComputerLifecycleMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Draining => "draining",
            Self::Wiped => "wiped",
        }
    }
}

/// Snapshot returned by `GET /v1/runtime/lifecycle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleSnapshot {
    pub lifecycle_mode: ComputerLifecycleMode,
    pub current_control_epoch: u64,
    pub drained_at: Option<DateTime<Utc>>,
    pub wiped_at: Option<DateTime<Utc>>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedEpoch {
    current_control_epoch: u64,
    updated_at: DateTime<Utc>,
}

/// Errors produced by control-epoch or lifecycle gating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlGateError {
    InvalidEpoch(String),
    StaleEpoch { supplied: u64, current: u64 },
    FrozenByLifecycle { mode: ComputerLifecycleMode },
    PersistFailed(String),
}

/// Thread-safe manager for `active -> draining -> wiped` and monotonic `control-epoch.json`.
pub struct EnvironmentLifecycleManager {
    epoch_file: PathBuf,
    inner: Mutex<LifecycleSnapshot>,
}

impl EnvironmentLifecycleManager {
    pub fn open(state_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(state_dir).map_err(|e| {
            format!(
                "Failed to create computer state dir '{}': {e}",
                state_dir.display()
            )
        })?;
        let epoch_file = state_dir.join("control-epoch.json");
        let initial_epoch = if epoch_file.is_file() {
            let raw = fs::read_to_string(&epoch_file)
                .map_err(|e| format!("Failed to read '{}': {e}", epoch_file.display()))?;
            let parsed: PersistedEpoch = serde_json::from_str(&raw)
                .map_err(|e| format!("Corrupt control-epoch.json: {e}"))?;
            parsed.current_control_epoch.max(1)
        } else {
            1
        };

        Ok(Self {
            epoch_file,
            inner: Mutex::new(LifecycleSnapshot {
                lifecycle_mode: ComputerLifecycleMode::Active,
                current_control_epoch: initial_epoch,
                drained_at: None,
                wiped_at: None,
                reason: None,
            }),
        })
    }

    pub fn snapshot(&self) -> LifecycleSnapshot {
        self.inner.lock().expect("lifecycle mutex poisoned").clone()
    }

    pub fn current_epoch(&self) -> u64 {
        self.inner
            .lock()
            .expect("lifecycle mutex poisoned")
            .current_control_epoch
    }

    pub fn mode(&self) -> ComputerLifecycleMode {
        self.inner
            .lock()
            .expect("lifecycle mutex poisoned")
            .lifecycle_mode
    }

    /// Validate an optional `X-BotSeat-Control-Epoch` header string or body value.
    ///
    /// - Missing epoch is accepted for zero-friction personal mode.
    /// - Non-positive or non-integer string returns `InvalidEpoch` (`400`).
    /// - Epoch `< current` returns `StaleEpoch` (`409`).
    /// - Epoch `> current` atomically persists the new epoch to `control-epoch.json`.
    pub fn check_and_advance_epoch(&self, supplied: Option<u64>) -> Result<u64, ControlGateError> {
        let Some(epoch) = supplied else {
            return Ok(self.current_epoch());
        };
        if epoch == 0 {
            return Err(ControlGateError::InvalidEpoch(
                "controlTokenEpoch must be a positive integer >= 1".to_owned(),
            ));
        }

        let mut guard = self.inner.lock().expect("lifecycle mutex poisoned");
        if epoch < guard.current_control_epoch {
            return Err(ControlGateError::StaleEpoch {
                supplied: epoch,
                current: guard.current_control_epoch,
            });
        }
        if epoch > guard.current_control_epoch {
            atomic_write_json(
                &self.epoch_file,
                &PersistedEpoch {
                    current_control_epoch: epoch,
                    updated_at: Utc::now(),
                },
            )
            .map_err(ControlGateError::PersistFailed)?;
            guard.current_control_epoch = epoch;
        }
        Ok(guard.current_control_epoch)
    }

    /// Parse raw header string `X-BotSeat-Control-Epoch`.
    pub fn parse_epoch_header(raw: Option<&str>) -> Result<Option<u64>, ControlGateError> {
        let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let parsed = s.parse::<u64>().map_err(|_| {
            ControlGateError::InvalidEpoch(format!("Invalid X-BotSeat-Control-Epoch '{s}'"))
        })?;
        if parsed == 0 {
            return Err(ControlGateError::InvalidEpoch(
                "X-BotSeat-Control-Epoch must be >= 1".to_owned(),
            ));
        }
        Ok(Some(parsed))
    }

    /// Reject business operations once the environment enters `draining` or `wiped`.
    pub fn ensure_active(&self) -> Result<(), ControlGateError> {
        let mode = self.mode();
        if mode != ComputerLifecycleMode::Active {
            return Err(ControlGateError::FrozenByLifecycle { mode });
        }
        Ok(())
    }

    /// Idempotently transition into `draining`.
    pub fn mark_draining(&self, reason: Option<String>) -> LifecycleSnapshot {
        let mut guard = self.inner.lock().expect("lifecycle mutex poisoned");
        if guard.lifecycle_mode == ComputerLifecycleMode::Active {
            guard.lifecycle_mode = ComputerLifecycleMode::Draining;
            guard.drained_at = Some(Utc::now());
        }
        if let Some(r) = reason {
            guard.reason = Some(r);
        }
        guard.clone()
    }

    /// Transition into `wiped` after `wipe_all` completes with zero failed steps.
    pub fn mark_wiped(&self, reason: Option<String>) -> LifecycleSnapshot {
        let mut guard = self.inner.lock().expect("lifecycle mutex poisoned");
        guard.lifecycle_mode = ComputerLifecycleMode::Wiped;
        let now = Utc::now();
        if guard.drained_at.is_none() {
            guard.drained_at = Some(now);
        }
        guard.wiped_at = Some(now);
        if let Some(r) = reason {
            guard.reason = Some(r);
        }
        guard.clone()
    }
}

/// Constant-time verification of `Authorization: Bearer <token>`.
pub fn verify_bearer_token_ct(auth_header: Option<&str>, expected: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    let Some(raw) = auth_header else {
        return false;
    };
    let candidate = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .unwrap_or_default();

    if candidate.len() != expected.len() {
        return false;
    }
    candidate.as_bytes().ct_eq(expected.as_bytes()).into()
}

/// Atomically persist JSON using same-directory temp file + `fsync` + `rename` + parent dir `fsync` (`0600`).
pub fn atomic_write_json<T: Serialize>(target: &Path, value: &T) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("Target '{}' has no parent directory", target.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;

    let tmp_name = format!(
        ".{}.tmp.{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state"),
        uuid::Uuid::now_v7()
    );
    let tmp_path = parent.join(tmp_name);
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|e| format!("JSON serialization failed: {e}"))?;

    {
        let mut file = File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp file '{}': {e}", tmp_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
        }
        file.write_all(&bytes)
            .map_err(|e| format!("Failed to write '{}': {e}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|e| format!("Failed to fsync '{}': {e}", tmp_path.display()))?;
    }

    fs::rename(&tmp_path, target).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!(
            "Failed to atomically rename '{}' -> '{}': {e}",
            tmp_path.display(),
            target.display()
        )
    })?;

    if let Ok(dir_fd) = File::open(parent) {
        let _ = dir_fd.sync_all();
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_epoch_persists_and_rejects_stale_and_invalid() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = EnvironmentLifecycleManager::open(tmp.path()).unwrap();
        assert_eq!(mgr.current_epoch(), 1);
        assert_eq!(mgr.check_and_advance_epoch(None).unwrap(), 1);
        assert_eq!(mgr.check_and_advance_epoch(Some(3)).unwrap(), 3);
        assert_eq!(
            mgr.check_and_advance_epoch(Some(2)).unwrap_err(),
            ControlGateError::StaleEpoch {
                supplied: 2,
                current: 3
            }
        );
        assert!(matches!(
            mgr.check_and_advance_epoch(Some(0)).unwrap_err(),
            ControlGateError::InvalidEpoch(_)
        ));

        // Reopen from disk: epoch 3 must survive restart!
        let reopened = EnvironmentLifecycleManager::open(tmp.path()).unwrap();
        assert_eq!(reopened.current_epoch(), 3);
    }

    #[test]
    fn constant_time_bearer_check_works() {
        assert!(verify_bearer_token_ct(Some("Bearer tok-123"), "tok-123"));
        assert!(!verify_bearer_token_ct(Some("Bearer tok-124"), "tok-123"));
        assert!(!verify_bearer_token_ct(None, "tok-123"));
    }
}

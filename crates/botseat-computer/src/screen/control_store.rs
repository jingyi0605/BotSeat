//! Serialized atomic `generation` screen control lease store (`~/.botseat/computer-control.json`).
//!
//! Guarantees (`FP-051` / §2.3 / `C-2` / `C-3`):
//! - Serializes all mutations per store via a single lock.
//! - Sets `controlPending = true` and invokes the Agent-input interrupt hook BEFORE writing disk.
//! - Persists via temp file + `fsync` + atomic `rename` + parent dir `fsync` (`0600`).
//! - Supports deterministic test-only pause points (`before-persist` / `after-persist-before-ack`)
//!   for real subprocess `SIGKILL` crash-recovery verification (`C-3`).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use botseat_core::ids::validate_control_id;
use serde::{Deserialize, Serialize};

/// Legacy heartbeat takeover TTL (45 seconds).
pub const TAKEOVER_TTL_MS: u64 = 45_000;

/// Legacy heartbeat idle release threshold (5 minutes).
pub const HUMAN_IDLE_RELEASE_MS: u64 = 5 * 60_000;

/// Persisted record per `botId` in `~/.botseat/computer-control.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerControlRecord {
    pub generation: u64,
    pub owner: Option<String>,
}

/// Public control session view returned on screen & takeover APIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlSessionView {
    pub id: Option<String>,
    pub generation: u64,
    pub active: bool,
    pub control_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeoverRequest {
    #[serde(default)]
    pub cwd: Option<String>,
    pub active: bool,
    #[serde(default)]
    pub renew: bool,
    #[serde(default)]
    pub activity: bool,
    #[serde(default)]
    pub control_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeoverResult {
    pub control_session: ControlSessionView,
    pub ignored: bool,
}

/// Optional fault-injection hook for real subprocess `SIGKILL` tests (`C-3`).
pub trait ControlChaosHook: Send + Sync {
    /// Invoked after `controlPending = true` and BEFORE writing/renaming `computer-control.json`.
    fn before_persist(&self) {}
    /// Invoked AFTER atomic `rename` & `fsync` succeed, BEFORE returning the ACK to the caller.
    fn after_persist_before_ack(&self) {}
}

struct LegacyHeartbeat {
    last_renew: Instant,
    last_activity: Instant,
}

struct InnerState {
    records: BTreeMap<String, ComputerControlRecord>,
    control_pending: BTreeMap<String, bool>,
    legacy_heartbeats: BTreeMap<String, LegacyHeartbeat>,
}

/// Callback invoked to interrupt active Agent input before persisting control transfer.
pub type AgentInterruptHook = Arc<dyn Fn(&str) + Send + Sync>;

/// Durable, strictly serialized screen control lease manager.
pub struct ComputerControlStore {
    file_path: PathBuf,
    inner: Mutex<InnerState>,
    on_interrupt_agent: Option<AgentInterruptHook>,
    chaos_hook: Option<Arc<dyn ControlChaosHook>>,
}

impl ComputerControlStore {
    pub fn open(state_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(state_dir)
            .map_err(|e| format!("Failed to create '{}': {e}", state_dir.display()))?;
        let file_path = state_dir.join("computer-control.json");
        let records = if file_path.is_file() {
            let raw = fs::read_to_string(&file_path)
                .map_err(|e| format!("Failed to read '{}': {e}", file_path.display()))?;
            serde_json::from_str::<BTreeMap<String, ComputerControlRecord>>(&raw)
                .map_err(|e| format!("Corrupt computer-control.json: {e}"))?
        } else {
            BTreeMap::new()
        };

        Ok(Self {
            file_path,
            inner: Mutex::new(InnerState {
                records,
                control_pending: BTreeMap::new(),
                legacy_heartbeats: BTreeMap::new(),
            }),
            on_interrupt_agent: None,
            chaos_hook: None,
        })
    }

    pub fn with_interrupt_hook(mut self, hook: AgentInterruptHook) -> Self {
        self.on_interrupt_agent = Some(hook);
        self
    }

    pub fn with_chaos_hook(mut self, hook: Arc<dyn ControlChaosHook>) -> Self {
        self.chaos_hook = Some(hook);
        self
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Inspect current control session for `bot_id` (expiring stale legacy-only leases).
    pub fn current_session(&self, bot_id: &str) -> ControlSessionView {
        let mut guard = self.inner.lock().expect("control store mutex poisoned");
        Self::expire_legacy_if_needed(&mut guard, bot_id);
        let rec = guard.records.get(bot_id).cloned().unwrap_or_default();
        let pending = guard.control_pending.get(bot_id).copied().unwrap_or(false);
        ControlSessionView {
            active: rec.owner.is_some(),
            id: rec.owner,
            generation: rec.generation,
            control_pending: pending,
        }
    }

    /// Whether the Bot Agent is currently permitted to send graphical/CDP input.
    pub fn agent_may_input(&self, bot_id: &str) -> bool {
        let mut guard = self.inner.lock().expect("control store mutex poisoned");
        Self::expire_legacy_if_needed(&mut guard, bot_id);
        if guard.control_pending.get(bot_id).copied().unwrap_or(false) {
            return false;
        }
        guard
            .records
            .get(bot_id)
            .and_then(|r| r.owner.as_ref())
            .is_none()
    }

    /// Verify whether a human viewer holding `(control_id, generation)` is allowed to inject input.
    pub fn viewer_may_input(
        &self,
        bot_id: &str,
        control_id: Option<&str>,
        generation: Option<u64>,
    ) -> bool {
        let mut guard = self.inner.lock().expect("control store mutex poisoned");
        Self::expire_legacy_if_needed(&mut guard, bot_id);
        if guard.control_pending.get(bot_id).copied().unwrap_or(false) {
            return false;
        }
        let Some(rec) = guard.records.get(bot_id) else {
            return false;
        };
        let Some(current_owner) = rec.owner.as_deref() else {
            return false;
        };
        if let Some(cid) = control_id {
            if current_owner != cid {
                return false;
            }
            if let Some(gen_val) = generation
                && rec.generation != gen_val
            {
                return false;
            }
            return true;
        }
        // Legacy caller without controlId: only valid if current owner is "__legacy__"
        current_owner == "__legacy__" && generation.is_none_or(|g| g == rec.generation)
    }

    /// Record human activity (e.g. clipboard paste) to refresh legacy idle timer.
    pub fn touch_human_activity(&self, bot_id: &str) {
        let mut guard = self.inner.lock().expect("control store mutex poisoned");
        if let Some(hb) = guard.legacy_heartbeats.get_mut(bot_id) {
            let now = Instant::now();
            hb.last_activity = now;
            hb.last_renew = now;
        }
    }

    /// Execute takeover, preempt (`force = true`), renew, or release with atomic disk persistence.
    pub fn takeover(
        &self,
        bot_id: &str,
        req: &TakeoverRequest,
    ) -> Result<TakeoverResult, CoreError> {
        if let Some(cid) = req.control_id.as_deref() {
            validate_control_id(cid)?;
        }

        let mut guard = self.inner.lock().expect("control store mutex poisoned");
        Self::expire_legacy_if_needed(&mut guard, bot_id);

        let current = guard.records.get(bot_id).cloned().unwrap_or_default();

        // Handle legacy heartbeat mode (no control_id supplied)
        if req.control_id.is_none() {
            return self.handle_legacy_takeover(&mut guard, bot_id, &current, req);
        }

        let control_id = req.control_id.as_deref().expect("checked above");

        if !req.active {
            // Release request: stale (controlId, generation) MUST be ignored (no error, no mutation).
            let matches_owner = current.owner.as_deref() == Some(control_id);
            let matches_gen = req.generation == Some(current.generation);
            if !matches_owner || !matches_gen {
                return Ok(TakeoverResult {
                    control_session: ControlSessionView {
                        active: current.owner.is_some(),
                        id: current.owner,
                        generation: current.generation,
                        control_pending: false,
                    },
                    ignored: true,
                });
            }

            let next_rec = ComputerControlRecord {
                generation: current.generation + 1,
                owner: None,
            };
            self.commit_record(&mut guard, bot_id, next_rec.clone())?;
            guard.legacy_heartbeats.remove(bot_id);
            return Ok(TakeoverResult {
                control_session: ControlSessionView {
                    id: None,
                    generation: next_rec.generation,
                    active: false,
                    control_pending: false,
                },
                ignored: false,
            });
        }

        // Active takeover / renew / preempt
        if req.renew && !req.force {
            if current.owner.as_deref() == Some(control_id) {
                // Idempotent renew by current owner without bumping generation.
                return Ok(TakeoverResult {
                    control_session: ControlSessionView {
                        id: current.owner,
                        generation: current.generation,
                        active: true,
                        control_pending: false,
                    },
                    ignored: false,
                });
            }
            // Renew-only heartbeat MUST NEVER revive a released lease or preempt another owner!
            return Ok(TakeoverResult {
                control_session: ControlSessionView {
                    active: current.owner.is_some(),
                    id: current.owner,
                    generation: current.generation,
                    control_pending: false,
                },
                ignored: true,
            });
        }

        if let Some(existing_owner) = current.owner.as_deref()
            && existing_owner != control_id
            && !req.force
        {
            return Err(CoreError::conflict(
                "screen_control_busy",
                "Another viewer currently holds screen control; pass force=true to preempt",
            )
            .with_details(serde_json::json!({
                "currentOwner": existing_owner,
                "currentGeneration": current.generation,
            })));
        }

        let next_rec = ComputerControlRecord {
            generation: current.generation + 1,
            owner: Some(control_id.to_owned()),
        };
        self.commit_record(&mut guard, bot_id, next_rec.clone())?;
        guard.legacy_heartbeats.remove(bot_id);

        Ok(TakeoverResult {
            control_session: ControlSessionView {
                id: next_rec.owner,
                generation: next_rec.generation,
                active: true,
                control_pending: false,
            },
            ignored: false,
        })
    }

    /// Force-clear control lease on environment drain or screen destruction.
    pub fn force_clear(&self, bot_id: &str) -> Result<ControlSessionView, CoreError> {
        let mut guard = self.inner.lock().expect("control store mutex poisoned");
        let current = guard.records.get(bot_id).cloned().unwrap_or_default();
        let next_rec = ComputerControlRecord {
            generation: current.generation + 1,
            owner: None,
        };
        self.commit_record(&mut guard, bot_id, next_rec.clone())?;
        guard.legacy_heartbeats.remove(bot_id);
        Ok(ControlSessionView {
            id: None,
            generation: next_rec.generation,
            active: false,
            control_pending: false,
        })
    }

    fn handle_legacy_takeover(
        &self,
        guard: &mut InnerState,
        bot_id: &str,
        current: &ComputerControlRecord,
        req: &TakeoverRequest,
    ) -> Result<TakeoverResult, CoreError> {
        // Legacy callers can NEVER release or steal a modern `controlId` lease without force.
        if let Some(owner) = current.owner.as_deref()
            && owner != "__legacy__"
            && (!req.active || !req.force)
        {
            return Ok(TakeoverResult {
                control_session: ControlSessionView {
                    id: current.owner.clone(),
                    generation: current.generation,
                    active: true,
                    control_pending: false,
                },
                ignored: true,
            });
        }

        if !req.active {
            if current.owner.as_deref() != Some("__legacy__") {
                return Ok(TakeoverResult {
                    control_session: ControlSessionView {
                        id: current.owner.clone(),
                        generation: current.generation,
                        active: current.owner.is_some(),
                        control_pending: false,
                    },
                    ignored: true,
                });
            }
            let next_rec = ComputerControlRecord {
                generation: current.generation + 1,
                owner: None,
            };
            self.commit_record(guard, bot_id, next_rec.clone())?;
            guard.legacy_heartbeats.remove(bot_id);
            return Ok(TakeoverResult {
                control_session: ControlSessionView {
                    id: None,
                    generation: next_rec.generation,
                    active: false,
                    control_pending: false,
                },
                ignored: false,
            });
        }

        // Heartbeat-only renew MUST NOT revive an expired or already-released lease!
        if req.renew && current.owner.as_deref() != Some("__legacy__") {
            return Ok(TakeoverResult {
                control_session: ControlSessionView {
                    id: current.owner.clone(),
                    generation: current.generation,
                    active: current.owner.is_some(),
                    control_pending: false,
                },
                ignored: true,
            });
        }

        let now = Instant::now();
        if current.owner.as_deref() == Some("__legacy__") {
            if let Some(hb) = guard.legacy_heartbeats.get_mut(bot_id) {
                hb.last_renew = now;
                if req.activity {
                    hb.last_activity = now;
                }
            }
            return Ok(TakeoverResult {
                control_session: ControlSessionView {
                    id: Some("__legacy__".to_owned()),
                    generation: current.generation,
                    active: true,
                    control_pending: false,
                },
                ignored: false,
            });
        }

        let next_rec = ComputerControlRecord {
            generation: current.generation + 1,
            owner: Some("__legacy__".to_owned()),
        };
        self.commit_record(guard, bot_id, next_rec.clone())?;
        guard.legacy_heartbeats.insert(
            bot_id.to_owned(),
            LegacyHeartbeat {
                last_renew: now,
                last_activity: now,
            },
        );
        Ok(TakeoverResult {
            control_session: ControlSessionView {
                id: next_rec.owner,
                generation: next_rec.generation,
                active: true,
                control_pending: false,
            },
            ignored: false,
        })
    }

    fn expire_legacy_if_needed(guard: &mut InnerState, bot_id: &str) {
        let is_legacy =
            guard.records.get(bot_id).and_then(|r| r.owner.as_deref()) == Some("__legacy__");
        if !is_legacy {
            return;
        }
        let expired = guard.legacy_heartbeats.get(bot_id).is_none_or(|hb| {
            hb.last_renew.elapsed() >= Duration::from_millis(TAKEOVER_TTL_MS)
                || hb.last_activity.elapsed() >= Duration::from_millis(HUMAN_IDLE_RELEASE_MS)
        });
        if expired {
            if let Some(rec) = guard.records.get_mut(bot_id) {
                rec.generation += 1;
                rec.owner = None;
            }
            guard.legacy_heartbeats.remove(bot_id);
        }
    }

    fn commit_record(
        &self,
        guard: &mut InnerState,
        bot_id: &str,
        next_rec: ComputerControlRecord,
    ) -> Result<(), CoreError> {
        // 1. Mark transitioning (`controlPending = true`) and immediately interrupt Agent input!
        guard.control_pending.insert(bot_id.to_owned(), true);
        if let Some(cb) = &self.on_interrupt_agent {
            cb(bot_id);
        }

        // 2. Build candidate persisted map (memory not yet committed).
        let mut candidate = guard.records.clone();
        candidate.insert(bot_id.to_owned(), next_rec.clone());

        if let Some(hook) = &self.chaos_hook {
            hook.before_persist();
        }

        // 3. Atomic write: temp file (0600) + fsync + rename + parent dir fsync.
        if let Err(err) = atomic_persist_control_map(&self.file_path, &candidate) {
            guard.control_pending.insert(bot_id.to_owned(), false);
            return Err(CoreError::unavailable(
                "control_persist_failed",
                format!("Failed to persist screen control lease: {err}"),
            ));
        }

        if let Some(hook) = &self.chaos_hook {
            hook.after_persist_before_ack();
        }

        // 4. Commit in-memory state and clear controlPending.
        guard.records = candidate;
        guard.control_pending.insert(bot_id.to_owned(), false);
        Ok(())
    }
}

fn atomic_persist_control_map(
    target: &Path,
    map: &BTreeMap<String, ComputerControlRecord>,
) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "control store path has no parent".to_owned())?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(".computer-control.tmp.{}", uuid::Uuid::now_v7()));
    let bytes = serde_json::to_vec_pretty(map).map_err(|e| e.to_string())?;

    {
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        }
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }

    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;

    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

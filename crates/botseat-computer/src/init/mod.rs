//! Staged container network bootstrap (install + rollback on failure, publish readiness marker
//! only after all 5 stages verify cleanly) and PID 1 initialization helpers (`FP-046`, `FP-053`).

pub mod cgroup;
pub mod volumes;

use std::fs;
use std::path::Path;

/// Result of staged network namespace installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedNetworkReport {
    pub stages_completed: Vec<&'static str>,
    pub ready_marker_written: bool,
}

/// Abstract executor for the 5 staged network bootstrap phases so both real Linux kernel
/// operations and rollback unit tests exercise the exact same state machine.
pub trait NetworkStageExecutor {
    fn stage_a_load_nftables(&mut self) -> Result<(), String>;
    fn rollback_stage_a(&mut self);

    fn stage_b_setup_tun(&mut self) -> Result<(), String>;
    fn rollback_stage_b(&mut self);

    fn stage_c_setup_policy_routes(&mut self) -> Result<(), String>;
    fn rollback_stage_c(&mut self);

    fn stage_d_apply_sysctl(&mut self) -> Result<(), String>;
    fn rollback_stage_d(&mut self);

    fn stage_e_verify_all(&mut self) -> Result<(), String>;
}

/// Execute stages A -> B -> C -> D -> E with automatic reverse rollback on any failure.
///
/// Only writes `ready_marker` (e.g. `/run/botseat-network-ready`) after Stage E succeeds.
pub fn run_staged_network_bootstrap<E: NetworkStageExecutor>(
    exec: &mut E,
    ready_marker: &Path,
) -> Result<StagedNetworkReport, String> {
    let _ = fs::remove_file(ready_marker);
    let mut completed = Vec::new();

    if let Err(e) = exec.stage_a_load_nftables() {
        return Err(format!("Stage A (nftables) failed: {e}"));
    }
    completed.push("A:nftables");

    if let Err(e) = exec.stage_b_setup_tun() {
        exec.rollback_stage_a();
        return Err(format!("Stage B (botseat0 TUN) failed: {e}"));
    }
    completed.push("B:tun");

    if let Err(e) = exec.stage_c_setup_policy_routes() {
        exec.rollback_stage_b();
        exec.rollback_stage_a();
        return Err(format!("Stage C (policy routes) failed: {e}"));
    }
    completed.push("C:routes");

    if let Err(e) = exec.stage_d_apply_sysctl() {
        exec.rollback_stage_c();
        exec.rollback_stage_b();
        exec.rollback_stage_a();
        return Err(format!(
            "Stage D (sysctl rp_filter/src_valid_mark) failed: {e}"
        ));
    }
    completed.push("D:sysctl");

    if let Err(e) = exec.stage_e_verify_all() {
        exec.rollback_stage_d();
        exec.rollback_stage_c();
        exec.rollback_stage_b();
        exec.rollback_stage_a();
        return Err(format!("Stage E (verification) failed: {e}"));
    }
    completed.push("E:verify");

    if let Some(parent) = ready_marker.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
    }
    let tmp = ready_marker.with_extension("tmp");
    fs::write(&tmp, "ready\n").map_err(|e| format!("Failed to write ready marker tmp: {e}"))?;
    fs::rename(&tmp, ready_marker)
        .map_err(|e| format!("Failed to publish '{}': {e}", ready_marker.display()))?;

    Ok(StagedNetworkReport {
        stages_completed: completed,
        ready_marker_written: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockStageExec {
        fail_at: Option<&'static str>,
        rollbacks: Vec<&'static str>,
    }

    impl NetworkStageExecutor for MockStageExec {
        fn stage_a_load_nftables(&mut self) -> Result<(), String> {
            if self.fail_at == Some("A") {
                return Err("nft syntax".into());
            }
            Ok(())
        }
        fn rollback_stage_a(&mut self) {
            self.rollbacks.push("A");
        }
        fn stage_b_setup_tun(&mut self) -> Result<(), String> {
            if self.fail_at == Some("B") {
                return Err("tun error".into());
            }
            Ok(())
        }
        fn rollback_stage_b(&mut self) {
            self.rollbacks.push("B");
        }
        fn stage_c_setup_policy_routes(&mut self) -> Result<(), String> {
            if self.fail_at == Some("C") {
                return Err("route error".into());
            }
            Ok(())
        }
        fn rollback_stage_c(&mut self) {
            self.rollbacks.push("C");
        }
        fn stage_d_apply_sysctl(&mut self) -> Result<(), String> {
            if self.fail_at == Some("D") {
                return Err("sysctl error".into());
            }
            Ok(())
        }
        fn rollback_stage_d(&mut self) {
            self.rollbacks.push("D");
        }
        fn stage_e_verify_all(&mut self) -> Result<(), String> {
            if self.fail_at == Some("E") {
                return Err("verify mismatch".into());
            }
            Ok(())
        }
    }

    #[test]
    fn rolls_back_in_reverse_order_and_withholds_ready_marker_on_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("botseat-network-ready");

        let mut exec = MockStageExec {
            fail_at: Some("D"),
            rollbacks: Vec::new(),
        };
        assert!(run_staged_network_bootstrap(&mut exec, &marker).is_err());
        assert_eq!(exec.rollbacks, vec!["C", "B", "A"]);
        assert!(!marker.exists());

        let mut ok_exec = MockStageExec {
            fail_at: None,
            rollbacks: Vec::new(),
        };
        let rep = run_staged_network_bootstrap(&mut ok_exec, &marker).unwrap();
        assert!(rep.ready_marker_written);
        assert_eq!(rep.stages_completed.len(), 5);
        assert!(marker.is_file());
    }
}

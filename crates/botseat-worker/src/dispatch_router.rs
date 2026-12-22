//! Worker-side DB-backed multi-computer dispatch router enforcing Fail-Closed isolation
//! and recording `runs.pause_reason_code` on unavailability (`FP-056`).

use botseat_core::CoreError;
use botseat_core::enums::{RunStatus, SideEffectState, SpaceType};
use botseat_core::execution_env::{
    BotEnvironmentMode, ExecutionEnvironmentRouter, HostGrantCheck, RouteExecutionDecision,
    RouteExecutionRequest, validate_host_machine_grant,
};
use botseat_db::{ComputersRepo, HostMachineGrantsRepo, RuntimeRepo};
use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

pub struct DispatchRouter {
    pool: PgPool,
}

impl DispatchRouter {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Resolve execution target for a run; on Fail-Closed isolation/unavailability error,
    /// records `runs.pause_reason_code` (independent column, never stuffed into `result_summary`)
    /// and returns the error.
    #[allow(clippy::too_many_arguments)]
    pub async fn route_run(
        &self,
        run_id: Uuid,
        owner_user_id: &str,
        enterprise_id: Option<&str>,
        bot_env_mode: BotEnvironmentMode,
        bot_target_computer_id: Option<Uuid>,
        task_target_computer_id: Option<Uuid>,
        bot_required_isolation_rank: i32,
        task_required_isolation_rank: i32,
        desktop_required: bool,
        expected_policy_revision: Option<i64>,
        enterprise_hub_reachable: bool,
    ) -> Result<RouteExecutionDecision, CoreError> {
        let comp_repo = ComputersRepo::new(self.pool.clone());
        let computers = comp_repo
            .list_for_owner(owner_user_id, enterprise_id)
            .await
            .map_err(|e| e.to_core_error())?;

        let space_type = if enterprise_id.is_some() {
            SpaceType::Enterprise
        } else {
            SpaceType::Personal
        };

        let decision = ExecutionEnvironmentRouter::route(&RouteExecutionRequest {
            space_type,
            bot_environment_mode: bot_env_mode,
            bot_target_computer_id,
            task_target_computer_id,
            bot_required_isolation_rank,
            task_required_isolation_rank,
            desktop_required,
            expected_policy_revision,
            enterprise_hub_reachable,
            computers: &computers,
        });

        match decision {
            Ok(d) => Ok(d),
            Err(err) => {
                // Record pause reason cleanly in `runs.pause_reason_code`.
                let rt_repo = RuntimeRepo::new(self.pool.clone());
                let _ = rt_repo
                    .update_run_pause_state(
                        run_id,
                        RunStatus::Interrupted,
                        Some(err.code()),
                        SideEffectState::None,
                    )
                    .await;
                Err(err)
            }
        }
    }

    /// Authorize a controlled host machine operation against `host_machines` + `host_machine_grants`.
    #[allow(clippy::too_many_arguments)]
    pub async fn authorize_host_machine(
        &self,
        owner_user_id: &str,
        machine_id: Uuid,
        enterprise_host_machines_allowed: bool,
        required_isolation_rank: i32,
        scope_type: &str,
        scope_id: &str,
        capability: &str,
        wants_browser_egress: bool,
        wants_host_shell: bool,
        wants_file_transfer: bool,
    ) -> Result<(), CoreError> {
        let repo = HostMachineGrantsRepo::new(self.pool.clone());
        let machine = repo
            .get_host_machine(machine_id)
            .await
            .map_err(|e| e.to_core_error())?
            .ok_or_else(|| {
                CoreError::not_found("host_machine_not_found", "Host machine not found")
            })?;
        let grants = repo
            .list_grants_for_owner(owner_user_id)
            .await
            .map_err(|e| e.to_core_error())?;
        let check = HostGrantCheck {
            enterprise_host_machines_allowed,
            required_isolation_rank,
            scope_type,
            scope_id,
            capability,
            wants_browser_egress,
            wants_host_shell,
            wants_file_transfer,
            now: Utc::now(),
        };

        let mut last_err = CoreError::forbidden(
            "host_machine_grant_missing",
            "No matching active host machine grant found",
        );
        for grant in &grants {
            if grant.machine_id != machine.id {
                continue;
            }
            match validate_host_machine_grant(&machine, grant, &check) {
                Ok(()) => return Ok(()),
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }
}

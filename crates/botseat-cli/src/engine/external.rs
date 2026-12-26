//! External local Docker engine provider (`external`).

use std::time::Duration;

use crate::config::manifest::EngineKind;
use crate::engine::{EngineDetection, EngineProvider, EngineState, is_compose_version_supported};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandRunner, CommandSpec};

#[derive(Debug, Default, Clone)]
pub struct ExternalEngine;

impl EngineProvider for ExternalEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::External
    }

    fn detect(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let info_spec = CommandSpec::new("docker")
            .args([
                "info",
                "--format",
                "{{.ServerVersion}}|{{.CgroupVersion}}|{{.MemTotal}}|{{.NCPU}}",
            ])
            .timeout(Some(Duration::from_secs(10)));

        let info_out = match runner.run(&info_spec) {
            Ok(out) => out,
            Err(err) if err.code == DeployErrorCode::EngineUnavailable => {
                return Ok(EngineDetection {
                    kind: EngineKind::External,
                    state: EngineState::NeedsSetup,
                    code: None,
                    name: Some("docker".to_owned()),
                    docker_version: None,
                    compose_version: None,
                    cgroup_version: None,
                    memory_bytes: None,
                    cpu_cores: None,
                    detail: Some("Docker CLI not found in PATH.".to_owned()),
                });
            }
            Err(err) => return Err(err),
        };

        if !info_out.success() {
            return Ok(EngineDetection {
                kind: EngineKind::External,
                state: EngineState::Stopped,
                code: None,
                name: Some("docker".to_owned()),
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

        let compose_spec = CommandSpec::new("docker")
            .args(["compose", "version", "--short"])
            .timeout(Some(Duration::from_secs(10)));
        let compose_out = runner.run(&compose_spec)?;
        let compose_version = if compose_out.success() {
            Some(compose_out.stdout.trim().to_owned())
        } else {
            None
        };

        let state = match &compose_version {
            Some(cv) if is_compose_version_supported(cv) => EngineState::Ready,
            _ => EngineState::Unsupported,
        };
        let detail = if state == EngineState::Unsupported {
            Some(format!(
                "Docker Compose v2.20+ is required (found {:?}).",
                compose_version
            ))
        } else {
            None
        };

        Ok(EngineDetection {
            kind: EngineKind::External,
            state,
            code: None,
            name: Some("docker".to_owned()),
            docker_version,
            compose_version,
            cgroup_version,
            memory_bytes,
            cpu_cores,
            detail,
        })
    }

    fn ensure_ready(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let det = self.detect(runner)?;
        match det.state {
            EngineState::Ready => Ok(det),
            EngineState::Unsupported => Err(CliError::new(
                DeployErrorCode::EngineIncompatible,
                det.detail
                    .unwrap_or_else(|| "Docker Compose v2.20+ is required.".to_owned()),
            )),
            EngineState::Stopped | EngineState::NeedsSetup => Err(CliError::new(
                DeployErrorCode::EngineUnavailable,
                det.detail.unwrap_or_else(|| {
                    "Local Docker engine is not running or not installed.".to_owned()
                }),
            )
            .with_action(
                "install-engine",
                Some("Start Docker Engine/Desktop and retry.".to_owned()),
            )),
        }
    }

    fn stop(&self, _runner: &dyn CommandRunner) -> CliResult<()> {
        Err(CliError::invalid_input(
            "`botseat engine stop` is only supported for managed engines (Lima / WSL2).",
        ))
    }

    fn remove(&self, _runner: &dyn CommandRunner, _purge_data: bool) -> CliResult<()> {
        Err(CliError::invalid_input(
            "`botseat engine remove` is only supported for managed engines (Lima / WSL2).",
        ))
    }

    fn docker_command(&self, args: &[String]) -> CommandSpec {
        CommandSpec::new("docker").args(args.iter().cloned())
    }

    fn loopback_proxy_host(&self, _runner: &dyn CommandRunner) -> String {
        "host.docker.internal".to_owned()
    }
}

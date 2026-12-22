//! Managed container engines:
//! - `ManagedLimaEngine` (macOS 13.5+ Apple Virtualization VM `botseat-lima`)
//! - `ManagedWslEngine` (Windows x64 private WSL2 distro `botseat-engine`)

use std::time::Duration;

use crate::config::manifest::{DeployState, EngineKind};
use crate::config::paths::InstallationPaths;
use crate::engine::{EngineDetection, EngineProvider, EngineState, is_compose_version_supported};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandRunner, CommandSpec};

pub const DEFAULT_LIMA_INSTANCE: &str = "botseat-lima";
pub const DEFAULT_WSL_DISTRO: &str = "botseat-engine";

/// macOS managed Lima container engine (`managed-lima`).
#[derive(Debug, Clone)]
pub struct ManagedLimaEngine {
    pub instance_name: String,
}

impl Default for ManagedLimaEngine {
    fn default() -> Self {
        Self {
            instance_name: DEFAULT_LIMA_INSTANCE.to_owned(),
        }
    }
}

impl EngineProvider for ManagedLimaEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::ManagedLima
    }

    fn detect(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let list_spec = CommandSpec::new("limactl")
            .args(["list", "--json", &self.instance_name])
            .timeout(Some(Duration::from_secs(10)));
        let list_out = match runner.run(&list_spec) {
            Ok(out) => out,
            Err(err) if err.code == DeployErrorCode::EngineUnavailable => {
                return Ok(EngineDetection {
                    kind: EngineKind::ManagedLima,
                    state: EngineState::NeedsSetup,
                    name: Some(self.instance_name.clone()),
                    docker_version: None,
                    compose_version: None,
                    cgroup_version: None,
                    memory_bytes: None,
                    cpu_cores: None,
                    detail: Some("Lima runtime (`limactl`) is not yet installed.".to_owned()),
                });
            }
            Err(err) => return Err(err),
        };

        if !list_out.success() || list_out.stdout.trim().is_empty() {
            return Ok(EngineDetection {
                kind: EngineKind::ManagedLima,
                state: EngineState::NeedsSetup,
                name: Some(self.instance_name.clone()),
                docker_version: None,
                compose_version: None,
                cgroup_version: None,
                memory_bytes: None,
                cpu_cores: None,
                detail: Some(format!(
                    "Managed Lima instance `{}` does not exist yet.",
                    self.instance_name
                )),
            });
        }

        let status_running = list_out.stdout.contains("\"Running\"")
            || list_out.stdout.to_ascii_lowercase().contains("running");
        if !status_running {
            return Ok(EngineDetection {
                kind: EngineKind::ManagedLima,
                state: EngineState::Stopped,
                name: Some(self.instance_name.clone()),
                docker_version: None,
                compose_version: None,
                cgroup_version: None,
                memory_bytes: None,
                cpu_cores: None,
                detail: Some(format!(
                    "Managed Lima VM `{}` is stopped.",
                    self.instance_name
                )),
            });
        }

        probe_docker_inside_managed(self, runner, &self.instance_name)
    }

    fn ensure_ready(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let det = self.detect(runner)?;
        if det.state == EngineState::Ready {
            return Ok(det);
        }
        // P1-10: Create Lima VM with Apple `vz` template when not yet provisioned.
        if det.state == EngineState::NeedsSetup {
            let tpl_path =
                std::env::temp_dir().join(format!("{}-template.yaml", self.instance_name));
            let tpl = default_lima_vz_template();
            let _ = std::fs::write(&tpl_path, tpl);
            let create_out = runner.run(
                &CommandSpec::new("limactl")
                    .args([
                        "create",
                        "--tty=false",
                        "--name",
                        &self.instance_name,
                        &tpl_path.display().to_string(),
                    ])
                    .timeout(Some(Duration::from_secs(300))),
            )?;
            let _ = std::fs::remove_file(&tpl_path);
            if !create_out.success() {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!(
                        "Failed to create managed Lima VM `{}`: {}",
                        self.instance_name,
                        create_out.stderr.trim()
                    ),
                ));
            }
        }
        let start_spec = CommandSpec::new("limactl")
            .args(["start", "--tty=false", &self.instance_name])
            .timeout(Some(Duration::from_secs(180)));
        let out = runner.run(&start_spec)?;
        if !out.success() {
            return Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!(
                    "Failed to start managed Lima VM `{}`: {}",
                    self.instance_name,
                    out.stderr.trim()
                ),
            ));
        }
        let after = self.detect(runner)?;
        if after.state != EngineState::Ready {
            return Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!(
                    "Managed Lima VM `{}` did not become ready.",
                    self.instance_name
                ),
            ));
        }
        Ok(after)
    }

    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        let out = runner.run(
            &CommandSpec::new("limactl")
                .args(["stop", &self.instance_name])
                .timeout(Some(Duration::from_secs(60))),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to stop managed Lima VM `{}`: {}",
                self.instance_name,
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn remove(&self, runner: &dyn CommandRunner, purge_data: bool) -> CliResult<()> {
        let mut args = vec!["delete".to_owned()];
        if purge_data {
            args.push("--force".to_owned());
        }
        args.push(self.instance_name.clone());
        let out = runner.run(&CommandSpec::new("limactl").args(args))?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to remove managed Lima VM `{}`: {}",
                self.instance_name,
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn docker_command(&self, args: &[String]) -> CommandSpec {
        let mut full = vec![
            "shell".to_owned(),
            self.instance_name.clone(),
            "--".to_owned(),
            "docker".to_owned(),
        ];
        full.extend(args.iter().cloned());
        CommandSpec::new("limactl")
            .args(full)
            .env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
    }

    fn apply_docker_proxy_drop_in(
        &self,
        runner: &dyn CommandRunner,
        http_proxy: Option<&str>,
        https_proxy: Option<&str>,
        no_proxy: &str,
    ) -> CliResult<()> {
        let script = build_systemd_proxy_drop_in_script(http_proxy, https_proxy, no_proxy);
        let out = runner.run(
            &CommandSpec::new("limactl")
                .args([
                    "shell",
                    &self.instance_name,
                    "--",
                    "sudo",
                    "sh",
                    "-c",
                    &script,
                ])
                .timeout(Some(Duration::from_secs(30))),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to apply Docker proxy drop-in in Lima VM: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn loopback_proxy_host(&self, _runner: &dyn CommandRunner) -> String {
        "host.lima.internal".to_owned()
    }
}

/// Windows x64 managed WSL2 container engine (`managed-wsl`, distro `botseat-engine`).
#[derive(Debug, Clone)]
pub struct ManagedWslEngine {
    pub distro_name: String,
}

impl Default for ManagedWslEngine {
    fn default() -> Self {
        Self {
            distro_name: DEFAULT_WSL_DISTRO.to_owned(),
        }
    }
}

impl EngineProvider for ManagedWslEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::ManagedWsl
    }

    fn detect(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let list_spec = CommandSpec::new("wsl.exe")
            .args(["--list", "--verbose"])
            .timeout(Some(Duration::from_secs(10)));
        let list_out = match runner.run(&list_spec) {
            Ok(out) => out,
            Err(err) if err.code == DeployErrorCode::EngineUnavailable => {
                return Ok(EngineDetection {
                    kind: EngineKind::ManagedWsl,
                    state: EngineState::NeedsSetup,
                    name: Some(self.distro_name.clone()),
                    docker_version: None,
                    compose_version: None,
                    cgroup_version: None,
                    memory_bytes: None,
                    cpu_cores: None,
                    detail: Some("WSL2 (`wsl.exe`) is not available.".to_owned()),
                });
            }
            Err(err) => return Err(err),
        };

        if !list_out.success() {
            return Ok(EngineDetection {
                kind: EngineKind::ManagedWsl,
                state: EngineState::NeedsSetup,
                name: Some(self.distro_name.clone()),
                docker_version: None,
                compose_version: None,
                cgroup_version: None,
                memory_bytes: None,
                cpu_cores: None,
                detail: Some(list_out.stderr.trim().to_owned()),
            });
        }

        let cleaned = list_out.stdout.replace('\0', "");
        let line = cleaned.lines().find(|l| l.contains(&self.distro_name));
        let Some(entry) = line else {
            return Ok(EngineDetection {
                kind: EngineKind::ManagedWsl,
                state: EngineState::NeedsSetup,
                name: Some(self.distro_name.clone()),
                docker_version: None,
                compose_version: None,
                cgroup_version: None,
                memory_bytes: None,
                cpu_cores: None,
                detail: Some(format!(
                    "WSL2 distro `{}` not registered yet.",
                    self.distro_name
                )),
            });
        };

        if !entry.to_ascii_lowercase().contains("running") {
            return Ok(EngineDetection {
                kind: EngineKind::ManagedWsl,
                state: EngineState::Stopped,
                name: Some(self.distro_name.clone()),
                docker_version: None,
                compose_version: None,
                cgroup_version: None,
                memory_bytes: None,
                cpu_cores: None,
                detail: Some(format!("WSL2 distro `{}` is stopped.", self.distro_name)),
            });
        }

        probe_docker_inside_managed(self, runner, &self.distro_name)
    }

    fn ensure_ready(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let det = self.detect(runner)?;
        if det.state == EngineState::Ready {
            return Ok(det);
        }
        // P1-10: Register private WSL2 distro `botseat-engine` when not yet imported.
        if det.state == EngineState::NeedsSetup {
            let install_root = std::env::var("LOCALAPPDATA")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| std::env::temp_dir())
                .join("BotSeat")
                .join("wsl-engine");
            let rootfs_tar = install_root.join("botseat-engine-rootfs.tar");
            let import_out = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args([
                        "--import",
                        &self.distro_name,
                        &install_root.display().to_string(),
                        &rootfs_tar.display().to_string(),
                        "--version",
                        "2",
                    ])
                    .timeout(Some(Duration::from_secs(300))),
            )?;
            if !import_out.success() {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!(
                        "Failed to import WSL2 engine `{}`: {}",
                        self.distro_name,
                        import_out.stderr.trim()
                    ),
                ));
            }
        }
        let start_out = runner.run(
            &CommandSpec::new("wsl.exe")
                .args([
                    "-d",
                    &self.distro_name,
                    "-u",
                    "root",
                    "--",
                    "sh",
                    "-c",
                    "systemctl start docker || service docker start",
                ])
                .timeout(Some(Duration::from_secs(90))),
        )?;
        if !start_out.success() {
            return Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!(
                    "Failed to start WSL2 engine `{}`: {}",
                    self.distro_name,
                    start_out.stderr.trim()
                ),
            ));
        }
        let after = self.detect(runner)?;
        if after.state != EngineState::Ready {
            return Err(CliError::new(
                DeployErrorCode::EngineStartFailed,
                format!("WSL2 engine `{}` did not become ready.", self.distro_name),
            ));
        }
        Ok(after)
    }

    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        let out = runner.run(
            &CommandSpec::new("wsl.exe")
                .args(["--terminate", &self.distro_name])
                .timeout(Some(Duration::from_secs(30))),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to terminate WSL2 distro `{}`: {}",
                self.distro_name,
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn remove(&self, runner: &dyn CommandRunner, _purge_data: bool) -> CliResult<()> {
        let out =
            runner.run(&CommandSpec::new("wsl.exe").args(["--unregister", &self.distro_name]))?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to unregister WSL2 distro `{}`: {}",
                self.distro_name,
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn docker_command(&self, args: &[String]) -> CommandSpec {
        let mut full = vec![
            "-d".to_owned(),
            self.distro_name.clone(),
            "--".to_owned(),
            "docker".to_owned(),
        ];
        full.extend(args.iter().cloned());
        CommandSpec::new("wsl.exe")
            .args(full)
            .env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
    }

    fn apply_docker_proxy_drop_in(
        &self,
        runner: &dyn CommandRunner,
        http_proxy: Option<&str>,
        https_proxy: Option<&str>,
        no_proxy: &str,
    ) -> CliResult<()> {
        let script = build_systemd_proxy_drop_in_script(http_proxy, https_proxy, no_proxy);
        let out = runner.run(
            &CommandSpec::new("wsl.exe")
                .args([
                    "-d",
                    &self.distro_name,
                    "-u",
                    "root",
                    "--",
                    "sh",
                    "-c",
                    &script,
                ])
                .timeout(Some(Duration::from_secs(30))),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to apply Docker proxy drop-in in WSL2: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn loopback_proxy_host(&self, runner: &dyn CommandRunner) -> String {
        let spec = CommandSpec::new("wsl.exe")
            .args([
                "-d",
                &self.distro_name,
                "--",
                "sh",
                "-c",
                "ip route show default | awk '{print $3; exit}'",
            ])
            .timeout(Some(Duration::from_secs(5)));
        if let Ok(out) = runner.run(&spec)
            && out.success()
        {
            let ip = out.stdout.trim();
            if !ip.is_empty() {
                return ip.to_owned();
            }
        }
        "host.docker.internal".to_owned()
    }
}

/// Enable Windows WSL2 feature and persist `deploy-state.json` to resume after elevation/reboot.
pub fn enable_wsl_feature(
    paths: &InstallationPaths,
    runner: &dyn CommandRunner,
    yes: bool,
) -> CliResult<DeployState> {
    if !yes {
        return Err(CliError::invalid_input(
            "`botseat engine enable-wsl` requires `--yes` to confirm enabling Windows WSL2 features.",
        ));
    }
    let out = runner.run(
        &CommandSpec::new("wsl.exe")
            .args(["--install", "--no-distribution"])
            .timeout(Some(Duration::from_secs(120))),
    )?;
    let reboot_required = out.stdout.to_ascii_lowercase().contains("reboot")
        || out.stdout.to_ascii_lowercase().contains("restart")
        || out.status == 3010;
    if !out.success() && !reboot_required {
        return Err(CliError::new(
            DeployErrorCode::ElevationDenied,
            format!("Failed to enable WSL2: {}", out.stderr.trim()),
        ));
    }
    let state = DeployState {
        schema_version: 1,
        phase: if reboot_required {
            "awaiting-reboot".to_owned()
        } else {
            "wsl-enabled".to_owned()
        },
        updated_at: chrono::Utc::now().to_rfc3339(),
        target_version: None,
        api_port: None,
        reboot_required,
    };
    state.write(&paths.deploy_state_file())?;
    Ok(state)
}

fn probe_docker_inside_managed(
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
    name: &str,
) -> CliResult<EngineDetection> {
    let info_out = provider.run_docker(
        runner,
        &[
            "info".to_owned(),
            "--format".to_owned(),
            "{{.ServerVersion}}|{{.CgroupVersion}}|{{.MemTotal}}|{{.NCPU}}".to_owned(),
        ],
    )?;
    if !info_out.success() {
        return Ok(EngineDetection {
            kind: provider.kind(),
            state: EngineState::Stopped,
            name: Some(name.to_owned()),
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

    let compose_out = provider.run_docker(
        runner,
        &[
            "compose".to_owned(),
            "version".to_owned(),
            "--short".to_owned(),
        ],
    )?;
    let compose_version = if compose_out.success() {
        Some(compose_out.stdout.trim().to_owned())
    } else {
        None
    };

    let state = match &compose_version {
        Some(cv) if is_compose_version_supported(cv) => EngineState::Ready,
        _ => EngineState::Unsupported,
    };

    Ok(EngineDetection {
        kind: provider.kind(),
        state,
        name: Some(name.to_owned()),
        docker_version,
        compose_version,
        cgroup_version,
        memory_bytes,
        cpu_cores,
        detail: None,
    })
}

/// Default Apple Virtualization (`vz`) Lima VM template for `botseat-lima`.
pub fn default_lima_vz_template() -> String {
    r#"vmType: "vz"
cpus: 4
memory: "8GiB"
disk: "64GiB"
mountType: "virtiofs"
containerd:
  system: false
  user: false
provision:
  - mode: system
    script: |
      #!/bin/sh
      set -eux
      if ! command -v docker >/dev/null 2>&1; then
        curl -fsSL https://get.docker.com | sh
      fi
      systemctl enable --now docker
"#
    .to_owned()
}

fn build_systemd_proxy_drop_in_script(
    http_proxy: Option<&str>,
    https_proxy: Option<&str>,
    no_proxy: &str,
) -> String {
    if http_proxy.is_none() && https_proxy.is_none() {
        return "rm -f /etc/systemd/system/docker.service.d/botseat-proxy.conf && systemctl daemon-reload && systemctl restart docker".to_owned();
    }
    let mut lines = vec!["[Service]".to_owned()];
    if let Some(hp) = http_proxy {
        lines.push(format!("Environment=\"HTTP_PROXY={hp}\""));
    }
    if let Some(hsp) = https_proxy {
        lines.push(format!("Environment=\"HTTPS_PROXY={hsp}\""));
    }
    lines.push(format!("Environment=\"NO_PROXY={no_proxy}\""));
    let body = lines.join("\\n");
    format!(
        "mkdir -p /etc/systemd/system/docker.service.d && printf '{body}\\n' > /etc/systemd/system/docker.service.d/botseat-proxy.conf && systemctl daemon-reload && systemctl restart docker"
    )
}

//! Managed container engines:
//! - `ManagedLimaEngine` (macOS 13.5+ Apple Virtualization VM `botseat-lima`, self-installed under `<install_dir>/engine/`)
//! - `ManagedWslEngine` (Windows x64 private WSL2 distro `botseat-engine`, self-installed under `<install_dir>/engine/`)

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::atomic::{ensure_dir_0700, write_atomic_0600};
use crate::config::manifest::{DeployState, EngineKind};
use crate::config::paths::InstallationPaths;
use crate::engine::{
    EngineDetection, EngineProvider, EngineState, detect_host_resources,
    is_compose_version_supported,
};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandRunner, CommandSpec};
use crate::release::assets::{
    EngineAssetConfig, WINDOWS_ENGINE_ASSET_NAME, current_macos_engine_assets,
    download_engine_asset, sha256_file_streaming,
};

pub const DEFAULT_LIMA_INSTANCE: &str = "botseat-lima";
pub const DEFAULT_WSL_DISTRO: &str = "botseat-engine";
pub const DEFAULT_API_PORT: u16 = 8787;
pub const DEFAULT_VIEWER_PORT_START: u16 = 6200;
pub const DEFAULT_VIEWER_PORT_END: u16 = 6299;
const RUNTIME_SHA_RECORD: &str = "botseat-runtime.sha256";

/// Download and verify required managed-engine assets for `kind` into `<install_dir>/engine/assets/`.
pub async fn ensure_managed_engine_assets(
    kind: EngineKind,
    paths: &InstallationPaths,
    config: &EngineAssetConfig,
) -> CliResult<()> {
    match kind {
        EngineKind::ManagedLima => {
            let engine = ManagedLimaEngine::new(paths.clone());
            engine.ensure_assets_ready(config).await?;
            Ok(())
        }
        EngineKind::ManagedWsl => {
            let engine = ManagedWslEngine::new(paths.clone());
            engine.ensure_assets_ready(config).await?;
            Ok(())
        }
        EngineKind::External | EngineKind::Native => Ok(()),
    }
}

/// macOS managed Lima container engine (`managed-lima`).
#[derive(Debug, Clone)]
pub struct ManagedLimaEngine {
    pub instance_name: String,
    pub paths: InstallationPaths,
    pub api_port: u16,
}

impl Default for ManagedLimaEngine {
    fn default() -> Self {
        Self::new(InstallationPaths::new(std::env::temp_dir().join("botseat")))
    }
}

impl ManagedLimaEngine {
    pub fn new(paths: InstallationPaths) -> Self {
        Self {
            instance_name: DEFAULT_LIMA_INSTANCE.to_owned(),
            paths,
            api_port: DEFAULT_API_PORT,
        }
    }

    pub fn with_api_port(mut self, api_port: u16) -> Self {
        self.api_port = api_port;
        self
    }

    /// Download and verify macOS Lima runtime archive and Ubuntu Jammy cloud image.
    pub async fn ensure_assets_ready(
        &self,
        config: &EngineAssetConfig,
    ) -> CliResult<(PathBuf, PathBuf)> {
        let assets_dir = self.paths.engine_assets_dir();
        let (runtime_name, image_name) = current_macos_engine_assets();
        let runtime_path = download_engine_asset(&assets_dir, runtime_name, config).await?;
        let image_path = download_engine_asset(&assets_dir, image_name, config).await?;
        Ok((runtime_path, image_path))
    }

    pub fn has_private_runtime(&self) -> bool {
        self.paths.lima_executable().is_file()
    }

    fn verify_runtime_integrity(&self) -> CliResult<()> {
        let exe = self.paths.lima_executable();
        let record = self.paths.lima_runtime_dir().join(RUNTIME_SHA_RECORD);
        if !exe.is_file() || !record.is_file() {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Managed Lima runtime integrity record missing under `{}`.",
                    self.paths.lima_runtime_dir().display()
                ),
            ));
        }
        let expected = std::fs::read_to_string(&record)
            .map_err(|e| {
                CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!("Failed to read Lima runtime integrity record: {e}"),
                )
            })?
            .trim()
            .to_owned();
        let actual = sha256_file_streaming(&exe)?;
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Managed Lima runtime binary failed SHA-256 integrity check.",
            ));
        }
        Ok(())
    }

    fn extract_and_verify_runtime(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        let runtime_dir = self.paths.lima_runtime_dir();
        if runtime_dir.exists() {
            return self.verify_runtime_integrity();
        }
        self.install_runtime_from_archive(runner, None)
    }

    /// Extract and verify a freshly downloaded Lima runtime archive, atomically replacing any
    /// existing `lima-runtime/` directory and preserving the previous directory inside `backup_dir`
    /// for rollback.
    pub fn extract_and_verify_runtime_replace(
        &self,
        runner: &dyn CommandRunner,
        backup_dir: &Path,
    ) -> CliResult<()> {
        self.install_runtime_from_archive(runner, Some(backup_dir))
    }

    fn install_runtime_from_archive(
        &self,
        runner: &dyn CommandRunner,
        backup_dir: Option<&Path>,
    ) -> CliResult<()> {
        let runtime_dir = self.paths.lima_runtime_dir();
        let (runtime_asset_name, _) = current_macos_engine_assets();
        let archive_path = self.paths.engine_assets_dir().join(runtime_asset_name);
        if !archive_path.is_file() {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Managed Lima runtime archive not found at `{}`. Download engine assets first.",
                    archive_path.display()
                ),
            ));
        }

        ensure_dir_0700(&self.paths.engine_dir())?;
        let staged = self.paths.engine_dir().join(format!(
            ".lima-runtime-{}",
            &uuid::Uuid::new_v4().to_string()[..8]
        ));
        ensure_dir_0700(&staged)?;

        let extract_res = (|| -> CliResult<()> {
            let tar_out = runner.run(
                &CommandSpec::new("/usr/bin/tar")
                    .args([
                        "-xzf",
                        &archive_path.display().to_string(),
                        "-C",
                        &staged.display().to_string(),
                    ])
                    .timeout(Some(Duration::from_secs(120))),
            )?;
            if !tar_out.success() {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!(
                        "Failed to extract managed Lima runtime archive: {}",
                        tar_out.stderr.trim()
                    ),
                ));
            }

            let staged_limactl = staged.join("bin").join("limactl");
            if !staged_limactl.is_file() {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    "Extracted Lima runtime archive is missing `bin/limactl`.",
                ));
            }

            if cfg!(target_os = "macos") {
                let cs_out = runner.run(
                    &CommandSpec::new("/usr/bin/codesign")
                        .args([
                            "--verify",
                            "--strict",
                            &staged_limactl.display().to_string(),
                        ])
                        .timeout(Some(Duration::from_secs(15))),
                )?;
                if !cs_out.success() {
                    return Err(CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        format!(
                            "Managed Lima binary failed macOS codesign verification: {}",
                            cs_out.stderr.trim()
                        ),
                    ));
                }
            }

            let digest = sha256_file_streaming(&staged_limactl)?;
            write_atomic_0600(&staged.join(RUNTIME_SHA_RECORD), digest.as_bytes())?;

            let prev_backup = backup_dir.map(|dir| dir.join("lima-runtime-prev"));
            if runtime_dir.exists() {
                if let Some(prev) = &prev_backup {
                    let _ = std::fs::remove_dir_all(prev);
                    std::fs::rename(&runtime_dir, prev).map_err(|e| {
                        CliError::unknown(format!(
                            "Failed to back up previous Lima runtime directory: {e}"
                        ))
                    })?;
                } else {
                    std::fs::remove_dir_all(&runtime_dir).map_err(|e| {
                        CliError::unknown(format!(
                            "Failed to replace existing Lima runtime directory: {e}"
                        ))
                    })?;
                }
            }

            if let Err(e) = std::fs::rename(&staged, &runtime_dir) {
                if let Some(prev) = &prev_backup
                    && prev.exists()
                {
                    let _ = std::fs::rename(prev, &runtime_dir);
                }
                return Err(CliError::unknown(format!(
                    "Failed to finalize managed Lima runtime dir: {e}"
                )));
            }
            Ok(())
        })();

        if extract_res.is_err() {
            let _ = std::fs::remove_dir_all(&staged);
        }
        extract_res
    }

    /// Generate and atomically write the Apple `vz` Lima VM configuration bound to the downloaded
    /// local Ubuntu cloud image, installation mounts, and configured API port.
    pub fn write_lima_vz_config(&self) -> CliResult<PathBuf> {
        ensure_dir_0700(&self.paths.root)?;
        ensure_dir_0700(&self.paths.backups_dir())?;
        ensure_dir_0700(&self.paths.lima_home_dir())?;

        let (_, image_asset_name) = current_macos_engine_assets();
        let image_path = self.paths.engine_assets_dir().join(image_asset_name);
        if !image_path.is_file() {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Managed Lima VM image not found at `{}`. Download engine assets first.",
                    image_path.display()
                ),
            ));
        }

        let host = detect_host_resources(&self.paths.root);
        let config_json = build_lima_vz_config(
            &self.paths.root,
            &image_path,
            host.memory_bytes,
            host.cpu_cores,
            self.api_port,
        );
        let cfg_path = self.paths.lima_config_file();
        write_atomic_0600(&cfg_path, config_json.as_bytes())?;
        self.write_owner_record(false)?;
        Ok(cfg_path)
    }

    fn limactl_program(&self, runner: &dyn CommandRunner) -> String {
        let private = self.paths.lima_executable();
        if private.is_file() || runner.supports_detached_worker() {
            private.display().to_string()
        } else {
            "limactl".to_owned()
        }
    }

    fn limactl_program_sync(&self) -> String {
        let private = self.paths.lima_executable();
        if private.is_file() {
            private.display().to_string()
        } else {
            "limactl".to_owned()
        }
    }

    fn decorate_lima_spec(&self, mut spec: CommandSpec) -> CommandSpec {
        spec = spec
            .env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .env_remove("LIMA_INSTANCE")
            .env_remove("SSH_AUTH_SOCK");
        if self.paths.lima_executable().is_file() || self.paths.lima_home_dir().is_dir() {
            spec = spec.env(
                "LIMA_HOME",
                self.paths.lima_home_dir().display().to_string(),
            );
        }
        spec
    }

    fn lima_spec(&self, runner: &dyn CommandRunner, args: Vec<String>) -> CommandSpec {
        let mut spec = CommandSpec::new(self.limactl_program(runner)).args(args);
        if runner.supports_detached_worker() || self.paths.lima_executable().is_file() {
            spec = spec.env(
                "LIMA_HOME",
                self.paths.lima_home_dir().display().to_string(),
            );
        }
        spec.env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .env_remove("LIMA_INSTANCE")
            .env_remove("SSH_AUTH_SOCK")
    }

    fn write_owner_record(&self, ready: bool) -> CliResult<()> {
        ensure_dir_0700(&self.paths.lima_home_dir())?;
        let payload = serde_json::json!({
            "directory": self.paths.root.display().to_string(),
            "apiPort": self.api_port,
            "ready": ready,
        });
        write_atomic_0600(
            &self.paths.lima_owner_file(),
            &serde_json::to_vec_pretty(&payload)?,
        )
    }
}

impl EngineProvider for ManagedLimaEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::ManagedLima
    }

    fn detect(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        // On a real host, require our private self-installed Lima runtime & instance dir.
        if runner.supports_detached_worker() && !self.paths.lima_executable().is_file() {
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
                    "Managed Lima runtime is not yet installed under `{}`.",
                    self.paths.lima_runtime_dir().display()
                )),
            });
        }

        let list_spec = self
            .lima_spec(
                runner,
                vec![
                    "list".to_owned(),
                    "--json".to_owned(),
                    self.instance_name.clone(),
                ],
            )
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

        if det.state == EngineState::NeedsSetup {
            if runner.supports_detached_worker() {
                self.extract_and_verify_runtime(runner)?;
                let cfg_path = self.write_lima_vz_config()?;

                let create_out = runner.run(
                    &self
                        .lima_spec(
                            runner,
                            vec![
                                "create".to_owned(),
                                "--tty=false".to_owned(),
                                "--name".to_owned(),
                                self.instance_name.clone(),
                                cfg_path.display().to_string(),
                            ],
                        )
                        .timeout(Some(Duration::from_secs(300))),
                )?;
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
            } else {
                let tpl_path =
                    std::env::temp_dir().join(format!("{}-template.yaml", self.instance_name));
                let _ = std::fs::write(&tpl_path, default_lima_vz_template());
                let create_out = runner.run(
                    &self
                        .lima_spec(
                            runner,
                            vec![
                                "create".to_owned(),
                                "--tty=false".to_owned(),
                                "--name".to_owned(),
                                self.instance_name.clone(),
                                tpl_path.display().to_string(),
                            ],
                        )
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
        }

        let start_timeout = if runner.supports_detached_worker() {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(180)
        };
        let start_spec = self
            .lima_spec(
                runner,
                vec![
                    "start".to_owned(),
                    "--tty=false".to_owned(),
                    self.instance_name.clone(),
                ],
            )
            .timeout(Some(start_timeout));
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

        let deadline = if runner.supports_detached_worker() {
            Instant::now() + Duration::from_secs(60)
        } else {
            Instant::now()
        };
        loop {
            let after = self.detect(runner)?;
            if after.state == EngineState::Ready {
                if runner.supports_detached_worker() {
                    let _ = self.write_owner_record(true);
                }
                return Ok(after);
            }
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!(
                        "Managed Lima VM `{}` did not become ready ({:?}).",
                        self.instance_name, after.detail
                    ),
                ));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        let out = runner.run(
            &self
                .lima_spec(runner, vec!["stop".to_owned(), self.instance_name.clone()])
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
        let out = runner.run(&self.lima_spec(runner, args))?;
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
        let mut full = if self.paths.lima_executable().is_file() {
            vec![
                "shell".to_owned(),
                "--workdir".to_owned(),
                "/".to_owned(),
                self.instance_name.clone(),
                "--".to_owned(),
                "/usr/bin/sudo".to_owned(),
                "-n".to_owned(),
                "/usr/bin/docker".to_owned(),
                "--host=unix:///var/run/docker.sock".to_owned(),
            ]
        } else {
            vec![
                "shell".to_owned(),
                self.instance_name.clone(),
                "--".to_owned(),
                "docker".to_owned(),
            ]
        };
        full.extend(args.iter().cloned());
        self.decorate_lima_spec(CommandSpec::new(self.limactl_program_sync()).args(full))
    }

    fn compose_command(
        &self,
        paths: &InstallationPaths,
        project_name: &str,
        compose_files: &[String],
        extra_args: &[String],
    ) -> CommandSpec {
        let mut docker_args = vec![
            "compose".to_owned(),
            "--project-name".to_owned(),
            project_name.to_owned(),
        ];
        if paths.env_file().is_file() {
            docker_args.push("--env-file".to_owned());
            docker_args.push(paths.env_file().display().to_string());
        }
        for f in compose_files {
            docker_args.push("-f".to_owned());
            docker_args.push(f.clone());
        }
        docker_args.extend(extra_args.iter().cloned());

        if self.paths.lima_executable().is_file() {
            let mut full = vec![
                "shell".to_owned(),
                "--workdir".to_owned(),
                paths.root.display().to_string(),
                self.instance_name.clone(),
                "--".to_owned(),
                "/usr/bin/sudo".to_owned(),
                "-n".to_owned(),
                "/usr/bin/docker".to_owned(),
                "--host=unix:///var/run/docker.sock".to_owned(),
            ];
            full.extend(docker_args);
            self.decorate_lima_spec(CommandSpec::new(self.limactl_program_sync()).args(full))
        } else {
            self.docker_command(&docker_args).cwd(paths.root.clone())
        }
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
            &self
                .lima_spec(
                    runner,
                    vec![
                        "shell".to_owned(),
                        self.instance_name.clone(),
                        "--".to_owned(),
                        "sudo".to_owned(),
                        "sh".to_owned(),
                        "-c".to_owned(),
                        script,
                    ],
                )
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
    pub paths: InstallationPaths,
}

impl Default for ManagedWslEngine {
    fn default() -> Self {
        Self::new(InstallationPaths::new(
            std::env::var("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|_| std::env::temp_dir())
                .join("BotSeat"),
        ))
    }
}

impl ManagedWslEngine {
    pub fn new(paths: InstallationPaths) -> Self {
        Self {
            distro_name: DEFAULT_WSL_DISTRO.to_owned(),
            paths,
        }
    }

    /// Download and verify `botseat-engine-windows-x86_64.tar.gz` into `<install_dir>/engine/assets/`.
    pub async fn ensure_assets_ready(&self, config: &EngineAssetConfig) -> CliResult<PathBuf> {
        download_engine_asset(
            &self.paths.engine_assets_dir(),
            WINDOWS_ENGINE_ASSET_NAME,
            config,
        )
        .await
    }

    /// Resolve the WSL2 rootfs archive path to import (preferring downloaded verified `.tar.gz`).
    pub fn resolve_rootfs_archive(&self) -> PathBuf {
        let managed = self
            .paths
            .engine_assets_dir()
            .join(WINDOWS_ENGINE_ASSET_NAME);
        if managed.is_file() {
            return managed;
        }
        // Fallback for manually pre-seeded legacy path if present.
        let legacy = std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("BotSeat")
            .join("wsl-engine")
            .join("botseat-engine-rootfs.tar");
        if legacy.is_file() {
            return legacy;
        }
        managed
    }
}

/// Translate a Windows path (`C:\Users\...` or `\\?\C:\Users\...`) to a WSL `/mnt/<drive>/...` path.
pub fn to_wsl_guest_path(host_path: &str) -> String {
    let stripped = host_path.strip_prefix(r"\\?\").unwrap_or(host_path);
    let bytes = stripped.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = stripped[2..].replace('\\', "/");
        let trimmed = rest.trim_start_matches('/');
        return format!("/mnt/{drive}/{trimmed}");
    }
    stripped.replace('\\', "/")
}

impl EngineProvider for ManagedWslEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::ManagedWsl
    }

    fn detect(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let list_spec = CommandSpec::new("wsl.exe")
            .env("WSL_UTF8", "1")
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
        let line = cleaned.lines().find(|l| {
            let trimmed = l.trim_start_matches(|c: char| c.is_whitespace() || c == '*');
            trimmed
                .split_whitespace()
                .next()
                .is_some_and(|name| name == self.distro_name)
        });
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

        if det.state == EngineState::NeedsSetup {
            let install_root = self.paths.wsl_data_dir();
            let rootfs_archive = self.resolve_rootfs_archive();
            if runner.supports_detached_worker() && !rootfs_archive.is_file() {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!(
                        "Managed WSL2 rootfs archive not found at `{}`. Download engine assets first.",
                        rootfs_archive.display()
                    ),
                ));
            }
            ensure_dir_0700(&install_root)?;
            let import_out = runner.run(
                &CommandSpec::new("wsl.exe")
                    .env("WSL_UTF8", "1")
                    .args([
                        "--import",
                        &self.distro_name,
                        &install_root.display().to_string(),
                        &rootfs_archive.display().to_string(),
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
                .env("WSL_UTF8", "1")
                .args([
                    "-d",
                    &self.distro_name,
                    "-u",
                    "root",
                    "--exec",
                    "/bin/sh",
                    "-c",
                    "systemctl start docker.service || service docker start",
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

        let deadline = if runner.supports_detached_worker() {
            Instant::now() + Duration::from_secs(45)
        } else {
            Instant::now()
        };
        loop {
            let after = self.detect(runner)?;
            if after.state == EngineState::Ready {
                return Ok(after);
            }
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!("WSL2 engine `{}` did not become ready.", self.distro_name),
                ));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        let out = runner.run(
            &CommandSpec::new("wsl.exe")
                .env("WSL_UTF8", "1")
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

    fn remove(&self, runner: &dyn CommandRunner, purge_data: bool) -> CliResult<()> {
        let out = runner.run(
            &CommandSpec::new("wsl.exe")
                .env("WSL_UTF8", "1")
                .args(["--unregister", &self.distro_name]),
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to unregister WSL2 distro `{}`: {}",
                self.distro_name,
                out.stderr.trim()
            )));
        }
        if purge_data {
            let _ = std::fs::remove_dir_all(self.paths.wsl_data_dir());
        }
        Ok(())
    }

    fn docker_command(&self, args: &[String]) -> CommandSpec {
        let mut full = vec![
            "-d".to_owned(),
            self.distro_name.clone(),
            "-u".to_owned(),
            "root".to_owned(),
            "--exec".to_owned(),
            "/usr/bin/docker".to_owned(),
            "--host=unix:///var/run/docker.sock".to_owned(),
        ];
        full.extend(args.iter().cloned());
        CommandSpec::new("wsl.exe")
            .env("WSL_UTF8", "1")
            .args(full)
            .env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .env_remove("WSLENV")
    }

    fn compose_command(
        &self,
        paths: &InstallationPaths,
        project_name: &str,
        compose_files: &[String],
        extra_args: &[String],
    ) -> CommandSpec {
        let mut args = vec![
            "compose".to_owned(),
            "--project-name".to_owned(),
            project_name.to_owned(),
        ];
        if paths.env_file().is_file() {
            args.push("--env-file".to_owned());
            args.push(to_wsl_guest_path(&paths.env_file().display().to_string()));
        }
        for f in compose_files {
            args.push("-f".to_owned());
            args.push(to_wsl_guest_path(f));
        }
        args.extend(extra_args.iter().cloned());
        self.docker_command(&args).cwd(paths.root.clone())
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
                .env("WSL_UTF8", "1")
                .args([
                    "-d",
                    &self.distro_name,
                    "-u",
                    "root",
                    "--exec",
                    "/bin/sh",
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

const LIMA_DOCKER_PROVISION_SCRIPT: &str = r#"#!/bin/sh
set -eu
if [ -x /usr/bin/docker ] && /usr/bin/docker compose version >/dev/null 2>&1; then
  systemctl enable --now docker.service
  exit 0
fi
export DEBIAN_FRONTEND=noninteractive
install_docker() {
  attempt=1
  while [ "$attempt" -le 3 ]; do
    if apt-get update -qq && apt-get install -y -qq --no-install-recommends ca-certificates docker.io docker-compose-v2; then
      return 0
    fi
    if [ "$attempt" -lt 3 ]; then
      sleep $((attempt * 2))
    fi
    attempt=$((attempt + 1))
  done
  return 1
}
cp /etc/apt/sources.list /etc/apt/sources.list.orig
if command -v curl >/dev/null 2>&1; then
  arch="$(dpkg --print-architecture)"
  if [ "$arch" = "arm64" ]; then
    orig_host="ports.ubuntu.com"
    repo_path="ubuntu-ports"
  else
    orig_host="archive.ubuntu.com"
    repo_path="ubuntu"
  fi
  best_mirror=""
  best_ms=999999
  for host in "$orig_host" mirrors.aliyun.com mirrors.tuna.tsinghua.edu.cn mirrors.ustc.edu.cn; do
    t="$(curl -fsS -o /dev/null --connect-timeout 2 --max-time 3 -w '%{time_total}' "http://${host}/${repo_path}/dists/jammy-updates/Release" 2>/dev/null || true)"
    if [ -n "$t" ]; then
      ms="$(awk "BEGIN { printf \"%d\", ($t * 1000) }")"
      if [ "$ms" -lt "$best_ms" ]; then
        best_ms="$ms"
        best_mirror="$host"
      fi
    fi
  done
  if [ -n "$best_mirror" ] && [ "$best_mirror" != "$orig_host" ]; then
    sed -i "s|https\?://[^/]*/${repo_path}|http://${best_mirror}/${repo_path}|g" /etc/apt/sources.list
  fi
fi
if ! install_docker; then
  cp /etc/apt/sources.list.orig /etc/apt/sources.list
  install_docker
fi
systemctl enable --now docker.service
"#;

const LIMA_DOCKER_PROBE_SCRIPT: &str = r#"#!/bin/sh
set -eu
/usr/bin/sudo -n /usr/bin/docker --host=unix:///var/run/docker.sock info >/dev/null 2>&1
/usr/bin/sudo -n /usr/bin/docker --host=unix:///var/run/docker.sock compose version >/dev/null 2>&1
"#;

/// Build Apple Virtualization (`vz`) Lima configuration (valid YAML via JSON) bound to a verified
/// local cloud image, installation directory virtiofs mount, API/viewer port forwards, and resilient
/// Docker provisioning.
pub fn build_lima_vz_config(
    install_dir: &Path,
    image_path: &Path,
    host_memory_bytes: u64,
    host_cpu_cores: u32,
    api_port: u16,
) -> String {
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    let half_mib = host_memory_bytes / 2 / (1024 * 1024);
    let memory_mib = half_mib.clamp(4096, 8192);
    let cpus = host_cpu_cores.clamp(2, 4);

    let cfg = serde_json::json!({
        "vmType": "vz",
        "arch": arch,
        "cpus": cpus,
        "memory": format!("{memory_mib}MiB"),
        "disk": "64GiB",
        "mountType": "virtiofs",
        "images": [
            {
                "location": image_path.display().to_string(),
                "arch": arch
            }
        ],
        "mounts": [
            {
                "location": install_dir.display().to_string(),
                "mountPoint": install_dir.display().to_string(),
                "writable": false
            },
            {
                "location": install_dir.join("backups").display().to_string(),
                "mountPoint": install_dir.join("backups").display().to_string(),
                "writable": true
            }
        ],
        "containerd": {
            "system": false,
            "user": false
        },
        "provision": [
            {
                "mode": "system",
                "script": LIMA_DOCKER_PROVISION_SCRIPT
            }
        ],
        "probes": [
            {
                "description": "dockerd and docker compose to be running",
                "script": LIMA_DOCKER_PROBE_SCRIPT,
                "hint": "Inspect /var/log/cloud-init-output.log inside the managed VM if Docker failed to install."
            }
        ],
        "portForwards": [
            {
                "guestIP": "127.0.0.1",
                "guestPort": api_port,
                "hostIP": "127.0.0.1",
                "hostPort": api_port
            },
            {
                "guestIP": "127.0.0.1",
                "guestPortRange": [DEFAULT_VIEWER_PORT_START, DEFAULT_VIEWER_PORT_END],
                "hostIP": "127.0.0.1",
                "hostPortRange": [DEFAULT_VIEWER_PORT_START, DEFAULT_VIEWER_PORT_END]
            },
            {
                "guestPortRange": [1, 65535],
                "ignore": true
            }
        ]
    });
    serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| default_lima_vz_template())
}

/// Fallback Apple Virtualization (`vz`) Lima VM template for mock tests.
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
        DEBIAN_FRONTEND=noninteractive apt-get update -qq && apt-get install -y -qq --no-install-recommends ca-certificates docker.io docker-compose-v2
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_lima_vz_config_with_local_image_and_port_forwards() {
        let dir = Path::new("/tmp/botseat-home");
        let img = Path::new("/tmp/botseat-home/engine/assets/botseat-engine-darwin-arm64.qcow2");
        let raw = build_lima_vz_config(dir, img, 16 * 1024 * 1024 * 1024, 8, 9787);
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["vmType"], "vz");
        assert_eq!(parsed["mountType"], "virtiofs");
        assert_eq!(parsed["memory"], "8192MiB");
        assert_eq!(parsed["cpus"], 4);
        assert_eq!(parsed["images"][0]["location"], img.display().to_string());
        assert_eq!(parsed["mounts"][0]["location"], dir.display().to_string());
        assert_eq!(parsed["portForwards"][0]["hostPort"], 9787);
        assert_eq!(parsed["portForwards"][0]["guestPort"], 9787);
    }

    #[test]
    fn translates_windows_paths_for_wsl_guest() {
        assert_eq!(
            to_wsl_guest_path(r"C:\Users\Alice\AppData\Local\BotSeat\compose.yaml"),
            "/mnt/c/Users/Alice/AppData/Local/BotSeat/compose.yaml"
        );
        assert_eq!(to_wsl_guest_path(r"D:\BotSeat\.env"), "/mnt/d/BotSeat/.env");
    }

    #[test]
    fn managed_lima_uses_private_runtime_and_lima_home_when_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let exe = paths.lima_executable();
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();

        let engine = ManagedLimaEngine::new(paths.clone());
        let cmd = engine.docker_command(&["ps".to_owned()]);
        assert_eq!(cmd.program, exe.display().to_string());
        assert_eq!(
            cmd.env.get("LIMA_HOME").map(String::as_str),
            Some(paths.lima_home_dir().display().to_string().as_str())
        );
        assert!(cmd.args.contains(&"/usr/bin/sudo".to_owned()));
        assert!(cmd.args.contains(&"/usr/bin/docker".to_owned()));
    }

    #[test]
    fn managed_wsl_resolves_downloaded_engine_asset_under_install_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let engine = ManagedWslEngine::new(paths.clone());
        assert_eq!(
            engine.resolve_rootfs_archive(),
            paths.engine_assets_dir().join(WINDOWS_ENGINE_ASSET_NAME)
        );
        let spec = engine.docker_command(&[
            "info".to_owned(),
            "--format".to_owned(),
            "{{.ServerVersion}}|{{.CgroupVersion}}|{{.MemTotal}}|{{.NCPU}}".to_owned(),
        ]);
        assert_eq!(spec.program, "wsl.exe");
        assert!(spec.args.contains(&"--exec".to_owned()));
        assert!(!spec.args.contains(&"--".to_owned()));
        assert!(spec.args.contains(&"/usr/bin/docker".to_owned()));
        assert_eq!(spec.env.get("WSL_UTF8").map(String::as_str), Some("1"));
    }
}

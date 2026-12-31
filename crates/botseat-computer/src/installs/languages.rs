//! Cross-version Python (`pip`/`uv`) and Node (`npm -g`) rebuild detection & execution (`FP-059` §14.3).
//!
//! Aligned with OutcomeGo's `apps/computer/src/language-packages.ts`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::installs::apt::{
    CommandRunner, InstallsPaths, package_tool_environment, write_atomic_0644_json,
};

const LANGUAGE_REBUILD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRuntimeVersions {
    pub build: String,
    pub python: String,
    pub node: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageRebuildPlan {
    pub python_minor_changed: bool,
    pub node_major_changed: bool,
    pub reinstall_pip_requested: bool,
    pub reinstall_uv_tools: bool,
    pub rebuild_npm_global: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PythonRebuildOutcome {
    pub from: String,
    pub to: String,
    pub reinstalled: Vec<String>,
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRebuildOutcome {
    pub from: String,
    pub to: String,
    pub rebuilt: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageRebuildOutcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<PythonRebuildOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeRebuildOutcome>,
}

impl LanguageRebuildOutcome {
    pub fn is_empty(&self) -> bool {
        self.python.is_none() && self.node.is_none()
    }
}

/// Detect the current image's build-id, Python `major.minor`, and Node `major` versions.
pub fn detect_current_image(
    runner: &dyn CommandRunner,
    build_id_path: &Path,
    build_id_override: Option<&str>,
) -> ImageRuntimeVersions {
    let build = build_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            fs::read_to_string(build_id_path)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_owned());

    let py = runner.run(
        "/usr/bin/python3",
        &[
            "-I".to_owned(),
            "-S".to_owned(),
            "-c".to_owned(),
            "import sys; print('%d.%d' % sys.version_info[:2])".to_owned(),
        ],
        Some(VERSION_PROBE_TIMEOUT),
        None,
    );
    let python = if py.code == Some(0) {
        python_minor(&py.output)
    } else {
        String::new()
    };

    let nd = runner.run(
        "/usr/bin/node",
        &[
            "-p".to_owned(),
            "process.versions.node.split('.')[0]".to_owned(),
        ],
        Some(VERSION_PROBE_TIMEOUT),
        None,
    );
    let node = if nd.code == Some(0) {
        node_major(&nd.output)
    } else {
        String::new()
    };

    ImageRuntimeVersions {
        build,
        python,
        node,
    }
}

pub fn read_saved_image(paths: &InstallsPaths) -> Option<ImageRuntimeVersions> {
    let raw = fs::read_to_string(&paths.image).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_image(paths: &InstallsPaths, image: &ImageRuntimeVersions) -> Result<(), String> {
    write_atomic_0644_json(&paths.image, image)
}

/// Compare previous persisted `image.json` against the new image's runtime versions.
pub fn compute_language_rebuild_plan(
    previous: Option<&ImageRuntimeVersions>,
    current: &ImageRuntimeVersions,
) -> LanguageRebuildPlan {
    let Some(prev) = previous else {
        return LanguageRebuildPlan::default();
    };
    let python_changed = !prev.python.is_empty()
        && !current.python.is_empty()
        && python_minor(&prev.python) != python_minor(&current.python);
    let node_changed = !prev.node.is_empty()
        && !current.node.is_empty()
        && node_major(&prev.node) != node_major(&current.node);

    LanguageRebuildPlan {
        python_minor_changed: python_changed,
        node_major_changed: node_changed,
        reinstall_pip_requested: python_changed,
        reinstall_uv_tools: python_changed,
        rebuild_npm_global: node_changed,
    }
}

fn python_minor(ver: &str) -> String {
    let mut parts = ver.trim().split('.');
    match (parts.next(), parts.next()) {
        (Some(maj), Some(min)) => format!("{maj}.{min}"),
        _ => ver.trim().to_owned(),
    }
}

fn node_major(ver: &str) -> String {
    ver.trim()
        .trim_start_matches('v')
        .split('.')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Discover explicitly user-installed Python distributions marked by `.dist-info/REQUESTED`.
pub fn collect_requested_pip_packages(site_packages_dir: &Path) -> Vec<String> {
    let mut packages = Vec::new();
    let Ok(entries) = fs::read_dir(site_packages_dir) else {
        return packages;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.ends_with(".dist-info") {
            continue;
        }
        if path.join("REQUESTED").is_file() {
            let pkg_name = fs::read_to_string(path.join("METADATA"))
                .ok()
                .and_then(|m| {
                    m.lines()
                        .find_map(|l| l.strip_prefix("Name:").map(|v| v.trim().to_owned()))
                })
                .unwrap_or_else(|| {
                    name.trim_end_matches(".dist-info")
                        .split('-')
                        .next()
                        .unwrap_or(name)
                        .to_owned()
                });
            packages.push(pkg_name);
        }
    }
    packages.sort();
    packages.dedup();
    packages
}

/// Discover `uv` tools whose virtual environment points at `/usr/bin` Python of `prev_python`.
pub fn collect_uv_tools_on(tools_dir: &Path, prev_python: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(tools_dir) else {
        return Vec::new();
    };
    let mut tools = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let cfg_path = entry.path().join("pyvenv.cfg");
        let Ok(cfg) = fs::read_to_string(cfg_path) else {
            continue;
        };
        let home = cfg
            .lines()
            .find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == "home"))
            .map(|(_, v)| v.trim());
        let version = cfg
            .lines()
            .find_map(|l| {
                l.split_once('=')
                    .filter(|(k, _)| k.trim() == "version_info")
            })
            .map(|(_, v)| python_minor(v));
        if home == Some("/usr/bin") && version.as_deref() == Some(prev_python) {
            tools.push(name);
        }
    }
    tools.sort();
    tools
}

pub struct LanguageRebuildOptions {
    pub sys_root: PathBuf,
    pub home_dir: PathBuf,
    pub agent_uid: u32,
    pub agent_gid: u32,
}

impl Default for LanguageRebuildOptions {
    fn default() -> Self {
        let agent_uid = std::env::var("BOTSEAT_AGENT_UID")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1000);
        let agent_gid = std::env::var("BOTSEAT_AGENT_GID")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(agent_uid);
        Self {
            sys_root: PathBuf::from("/"),
            home_dir: PathBuf::from("/home/box"),
            agent_uid,
            agent_gid,
        }
    }
}

/// Reinstall or rebuild Python (`pip` / `uv`) and Node (`npm -g`) packages broken by a runtime
/// version upgrade between container images.
pub fn rebuild_language_packages(
    previous: Option<&ImageRuntimeVersions>,
    current: &ImageRuntimeVersions,
    options: &LanguageRebuildOptions,
    runner: &dyn CommandRunner,
) -> Option<LanguageRebuildOutcome> {
    let prev = previous?;
    let plan = compute_language_rebuild_plan(Some(prev), current);
    if !plan.python_minor_changed && !plan.node_major_changed {
        return None;
    }

    let mut outcome = LanguageRebuildOutcome::default();

    let mut agent_env: BTreeMap<String, String> = package_tool_environment();
    agent_env.insert("HOME".to_owned(), options.home_dir.display().to_string());
    agent_env.insert(
        "PATH".to_owned(),
        format!(
            "/usr/bin:/bin:/usr/local/bin:{}/.local/bin",
            options.home_dir.display()
        ),
    );

    let run_as_agent = |command: &str, args: &[String]| {
        let mut full_args = vec![
            format!("--reuid={}", options.agent_uid),
            format!("--regid={}", options.agent_gid),
            "--init-groups".to_owned(),
            "--".to_owned(),
            command.to_owned(),
        ];
        full_args.extend(args.iter().cloned());
        runner.run(
            "/usr/bin/setpriv",
            &full_args,
            Some(LANGUAGE_REBUILD_TIMEOUT),
            Some(&agent_env),
        )
    };

    if plan.python_minor_changed {
        let prev_py = python_minor(&prev.python);
        let curr_py = python_minor(&current.python);
        let mut reinstalled = Vec::new();
        let mut failed = Vec::new();

        let pip_base = [
            "-m",
            "pip",
            "install",
            "--break-system-packages",
            "--no-input",
            "--disable-pip-version-check",
        ];

        // 1. System-wide `/usr/local/lib/pythonX.Y/dist-packages`
        let sys_site = options
            .sys_root
            .join(format!("usr/local/lib/python{prev_py}/dist-packages"));
        let sys_pkgs = collect_requested_pip_packages(&sys_site);
        reinstall_batch_with_fallback(&sys_pkgs, &mut reinstalled, &mut failed, |names| {
            let mut args: Vec<String> = vec!["-I".to_owned()];
            args.extend(pip_base.iter().map(|s| (*s).to_owned()));
            args.push("--root-user-action=ignore".to_owned());
            args.extend(names.iter().cloned());
            runner
                .run(
                    "/usr/bin/python3",
                    &args,
                    Some(LANGUAGE_REBUILD_TIMEOUT),
                    None,
                )
                .code
                == Some(0)
        });

        // 2. User-site `/home/box/.local/lib/pythonX.Y/site-packages`
        let user_site = options
            .home_dir
            .join(format!(".local/lib/python{prev_py}/site-packages"));
        let user_pkgs = collect_requested_pip_packages(&user_site);
        reinstall_batch_with_fallback(&user_pkgs, &mut reinstalled, &mut failed, |names| {
            let mut args: Vec<String> = pip_base.iter().map(|s| (*s).to_owned()).collect();
            args.push("--user".to_owned());
            args.extend(names.iter().cloned());
            run_as_agent("/usr/bin/python3", &args).code == Some(0)
        });

        // 3. `uv` tools targeting old `/usr/bin/python3`
        let uv_tools =
            collect_uv_tools_on(&options.home_dir.join(".local/share/uv/tools"), &prev_py);
        if !uv_tools.is_empty()
            && let Some(uv_bin) = locate_uv_binary(&options.sys_root, &options.home_dir)
        {
            for tool in uv_tools {
                let args = vec![
                    "tool".to_owned(),
                    "install".to_owned(),
                    "--reinstall".to_owned(),
                    "--python".to_owned(),
                    "/usr/bin/python3".to_owned(),
                    tool.clone(),
                ];
                if run_as_agent(&uv_bin.display().to_string(), &args).code == Some(0) {
                    reinstalled.push(tool);
                } else {
                    failed.push(tool);
                }
            }
        }

        if !reinstalled.is_empty() || !failed.is_empty() {
            outcome.python = Some(PythonRebuildOutcome {
                from: prev_py,
                to: curr_py,
                reinstalled,
                failed,
            });
        }
    }

    if plan.node_major_changed {
        let node_mods = options.sys_root.join("usr/local/lib/node_modules");
        let has_globals = fs::read_dir(&node_mods)
            .ok()
            .map(|entries| {
                entries.flatten().any(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|name| !name.starts_with('.'))
                })
            })
            .unwrap_or(false);
        if has_globals {
            let rebuilt = runner
                .run(
                    "/usr/bin/npm",
                    &["rebuild".to_owned(), "--global".to_owned()],
                    Some(LANGUAGE_REBUILD_TIMEOUT),
                    None,
                )
                .code
                == Some(0);
            outcome.node = Some(NodeRebuildOutcome {
                from: node_major(&prev.node),
                to: node_major(&current.node),
                rebuilt,
            });
        }
    }

    (!outcome.is_empty()).then_some(outcome)
}

fn reinstall_batch_with_fallback(
    names: &[String],
    reinstalled: &mut Vec<String>,
    failed: &mut Vec<String>,
    mut install: impl FnMut(&[String]) -> bool,
) {
    if names.is_empty() {
        return;
    }
    if install(names) {
        reinstalled.extend(names.iter().cloned());
        return;
    }
    for name in names {
        if install(std::slice::from_ref(name)) {
            reinstalled.push(name.clone());
        } else {
            failed.push(name.clone());
        }
    }
}

fn locate_uv_binary(sys_root: &Path, home_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        sys_root.join("usr/lib/botseat/bin/uv"),
        sys_root.join("usr/bin/uv"),
        sys_root.join("usr/local/bin/uv"),
        home_dir.join(".local/bin/uv"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installs::apt::CommandResult;

    struct DummyRunner;
    impl CommandRunner for DummyRunner {
        fn run(
            &self,
            _command: &str,
            _args: &[String],
            _timeout: Option<Duration>,
            _env_override: Option<&BTreeMap<String, String>>,
        ) -> CommandResult {
            CommandResult {
                code: Some(0),
                output: String::new(),
            }
        }
    }

    #[test]
    fn detects_python_minor_and_node_major_changes_and_requested_pip_packages() {
        let prev = ImageRuntimeVersions {
            build: "b1".into(),
            python: "3.12.4".into(),
            node: "20.11.0".into(),
        };
        let curr = ImageRuntimeVersions {
            build: "b2".into(),
            python: "3.13.1".into(),
            node: "22.2.0".into(),
        };
        let plan = compute_language_rebuild_plan(Some(&prev), &curr);
        assert!(plan.python_minor_changed);
        assert!(plan.node_major_changed);
        assert!(plan.reinstall_pip_requested);
        assert!(plan.reinstall_uv_tools);
        assert!(plan.rebuild_npm_global);

        let tmp = tempfile::tempdir().unwrap();
        let req_dist = tmp.path().join("httpx-0.28.0.dist-info");
        fs::create_dir_all(&req_dist).unwrap();
        fs::write(req_dist.join("REQUESTED"), "").unwrap();
        fs::write(
            req_dist.join("METADATA"),
            "Metadata-Version: 2.1\nName: httpx\n",
        )
        .unwrap();

        let dep_dist = tmp.path().join("anyio-4.0.0.dist-info");
        fs::create_dir_all(&dep_dist).unwrap();
        fs::write(dep_dist.join("METADATA"), "Name: anyio\n").unwrap();

        assert_eq!(collect_requested_pip_packages(tmp.path()), vec!["httpx"]);

        // Exercise full rebuild orchestration on temp sys_root.
        let sys_root = tmp.path().join("sys");
        let home_dir = tmp.path().join("home");
        let old_sys_site =
            sys_root.join("usr/local/lib/python3.12/dist-packages/httpx-0.28.0.dist-info");
        fs::create_dir_all(&old_sys_site).unwrap();
        fs::write(old_sys_site.join("REQUESTED"), "").unwrap();
        fs::write(old_sys_site.join("METADATA"), "Name: httpx\n").unwrap();
        fs::create_dir_all(sys_root.join("usr/local/lib/node_modules/typescript")).unwrap();

        let opts = LanguageRebuildOptions {
            sys_root,
            home_dir,
            agent_uid: 1000,
            agent_gid: 1000,
        };
        let out = rebuild_language_packages(Some(&prev), &curr, &opts, &DummyRunner).unwrap();
        assert_eq!(out.python.unwrap().reinstalled, vec!["httpx"]);
        assert!(out.node.unwrap().rebuilt);
    }
}

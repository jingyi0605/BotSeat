//! Cross-version Python (`pip`/`uv`) and Node (`npm -g`) rebuild detection (`FP-059` §14.3).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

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
            // Read canonical `Name:` from METADATA if present, otherwise derive from dir prefix.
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

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}

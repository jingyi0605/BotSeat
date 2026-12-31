//! APT/dpkg manual package tracking, source/key persistence, local `.deb` retention,
//! 1 GiB LRU archive cache eviction, and offline-first + online multi-pass replay (`FP-059`).
//!
//! Aligned with OutcomeGo's `apps/computer/src/apt-packages.ts` and extended for corporate
//! intranet / air-gapped deployments (proxy/CA/mirror environment preservation and
//! persistent override sources).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::installs::languages::LanguageRebuildOutcome;

/// Default root directory under the persistent `/usr/local` volume.
pub const DEFAULT_INSTALLS_ROOT: &str = "/usr/local/var/lib/botseat";

/// Default 1 GiB cache eviction limit for downloaded apt `.deb` archives (`local/` is excluded).
pub const APT_CACHE_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;

/// Locations where bots or enterprise operators add APT sources, GPG keys, and pins.
pub const APT_SOURCE_LOCATIONS: &[&str] = &[
    "/etc/apt/sources.list",
    "/etc/apt/sources.list.d",
    "/etc/apt/keyrings",
    "/etc/apt/trusted.gpg",
    "/etc/apt/trusted.gpg.d",
    "/etc/apt/preferences.d",
    "/usr/share/keyrings",
];

const OFFLINE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const UPDATE_TIMEOUT: Duration = Duration::from_secs(3 * 60);
const NETWORK_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const SIMULATE_TIMEOUT: Duration = Duration::from_secs(60);
const QUICK_TIMEOUT: Duration = Duration::from_secs(30);

/// Environment variables preserved for package tools so corporate proxies, internal mirrors,
/// and custom CA bundles work during both hooks and background startup replay.
const PRESERVED_TOOL_ENV_VARS: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "PIP_CERT",
    "NODE_EXTRA_CA_CERTS",
    "PIP_INDEX_URL",
    "PIP_EXTRA_INDEX_URL",
    "PIP_TRUSTED_HOST",
    "UV_DEFAULT_INDEX",
    "UV_INDEX_URL",
    "NPM_CONFIG_REGISTRY",
    "BOTSEAT_APT_REPLAY_LISTS",
];

/// Pairs of proxy env vars mirrored between uppercase and lowercase because Debian `apt-get`
/// only honors lowercase (`http_proxy`/`https_proxy`/`no_proxy`) while Compose/other tools
/// commonly export uppercase (`HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`).
pub const PROXY_ENV_PAIRS: &[(&str, &str)] = &[
    ("HTTP_PROXY", "http_proxy"),
    ("HTTPS_PROXY", "https_proxy"),
    ("NO_PROXY", "no_proxy"),
    ("ALL_PROXY", "all_proxy"),
];

/// Ensure both uppercase and lowercase proxy variables are populated in `env` whenever either is set.
pub fn mirror_proxy_env_cases(env: &mut BTreeMap<String, String>) {
    for &(upper, lower) in PROXY_ENV_PAIRS {
        let upper_val = env.get(upper).filter(|v| !v.trim().is_empty()).cloned();
        let lower_val = env.get(lower).filter(|v| !v.trim().is_empty()).cloned();
        match (upper_val, lower_val) {
            (Some(v), None) => {
                env.insert(lower.to_owned(), v);
            }
            (None, Some(v)) => {
                env.insert(upper.to_owned(), v);
            }
            _ => {}
        }
    }
}

/// Persistent file paths under `/usr/local/var/lib/botseat/`.
#[derive(Debug, Clone)]
pub struct InstallsPaths {
    pub root: PathBuf,
    pub packages: PathBuf,
    pub snapshot: PathBuf,
    pub archives: PathBuf,
    pub lists: PathBuf,
    pub replay_lists: PathBuf,
    pub local: PathBuf,
    pub sources: PathBuf,
    pub override_sources: PathBuf,
    pub pins: PathBuf,
    pub image: PathBuf,
    pub status: PathBuf,
    pub log: PathBuf,
}

impl InstallsPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let apt = root.join("apt");
        Self {
            packages: apt.join("packages.json"),
            snapshot: apt.join("snapshot.json"),
            archives: apt.join("archives"),
            lists: apt.join("lists"),
            replay_lists: apt.join("replay-lists"),
            local: apt.join("local"),
            sources: apt.join("sources"),
            override_sources: apt.join("override-sources"),
            pins: apt.join("replay-pins"),
            image: root.join("image.json"),
            status: root.join("replay.json"),
            log: root.join("replay.log"),
            root,
        }
    }
}

/// Image baseline files written when `computer.Dockerfile` is built.
#[derive(Debug, Clone)]
pub struct ImageFiles {
    pub baseline: PathBuf,
    pub sources_baseline: PathBuf,
    pub build_id: PathBuf,
}

impl ImageFiles {
    pub fn new(sys_root: impl AsRef<Path>) -> Self {
        let root = sys_root.as_ref();
        Self {
            baseline: root.join("usr/share/botseat/apt-baseline"),
            sources_baseline: root.join("usr/share/botseat/apt-sources-baseline"),
            build_id: root.join("usr/lib/botseat/build-id"),
        }
    }
}

impl Default for ImageFiles {
    fn default() -> Self {
        Self::new("/")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AptPackageEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deb: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AptPackagesManifest {
    #[serde(default)]
    pub packages: BTreeMap<String, AptPackageEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forgotten: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageSnapshot {
    pub installed: BTreeMap<String, String>,
    pub manual: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayFailure {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveReplayStatus {
    pub id: String,
    pub state: String,
    pub build_id: String,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    pub restored: Vec<String>,
    pub failed: Vec<ReplayFailure>,
    pub pending: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<LanguageRebuildOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicySource {
    pub uri: String,
    pub suite: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyVersion {
    pub version: String,
    pub sources: Vec<PolicySource>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackagePolicy {
    pub installed: Option<String>,
    pub candidate: Option<String>,
    pub versions: Vec<PolicyVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub file: String,
    pub size: u64,
    pub downloaded_ms: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub code: Option<i32>,
    pub output: String,
}

/// Abstract command execution interface so hooks, replay, and language rebuilds
/// can be exercised end-to-end in unit tests as well as real Linux containers.
pub trait CommandRunner {
    fn run(
        &self,
        command: &str,
        args: &[String],
        timeout: Option<Duration>,
        env_override: Option<&BTreeMap<String, String>>,
    ) -> CommandResult;
}

/// Clean package-tool environment: fixed system PATH (no bot-writable `/usr/local/bin`),
/// noninteractive dpkg, plus preserved corporate proxy / CA / mirror env vars.
pub fn package_tool_environment() -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert(
        "PATH".to_owned(),
        "/usr/sbin:/usr/bin:/sbin:/bin".to_owned(),
    );
    env.insert("HOME".to_owned(), "/root".to_owned());
    env.insert("LANG".to_owned(), "C.UTF-8".to_owned());
    env.insert("DEBIAN_FRONTEND".to_owned(), "noninteractive".to_owned());
    for &key in PRESERVED_TOOL_ENV_VARS {
        if let Ok(val) = std::env::var(key)
            && !val.trim().is_empty()
        {
            env.insert(key.to_owned(), val);
        }
    }
    mirror_proxy_env_cases(&mut env);
    env
}

/// Production OS command runner with isolated process group and bounded timeout.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(
        &self,
        command: &str,
        args: &[String],
        timeout: Option<Duration>,
        env_override: Option<&BTreeMap<String, String>>,
    ) -> CommandResult {
        let env = env_override
            .cloned()
            .unwrap_or_else(package_tool_environment);

        let mut cmd = Command::new(command);
        cmd.args(args)
            .env_clear()
            .envs(&env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Own process group so timeout termination stops dpkg along with apt-get.
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                return CommandResult {
                    code: None,
                    output: e.to_string(),
                };
            }
        };

        let stdout_handle = child.stdout.take().map(|mut s| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf);
                buf
            })
        });
        let stderr_handle = child.stderr.take().map(|mut s| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf);
                buf
            })
        });

        let deadline = timeout.map(|t| Instant::now() + t);
        let mut timed_out = false;
        let exit_code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {
                    if let Some(dl) = deadline
                        && Instant::now() >= dl
                    {
                        timed_out = true;
                        terminate_process_group(child.id());
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break None,
            }
        };

        let mut combined = Vec::new();
        if let Some(h) = stdout_handle
            && let Ok(bytes) = h.join()
        {
            combined.extend_from_slice(&bytes);
        }
        if let Some(h) = stderr_handle
            && let Ok(bytes) = h.join()
        {
            combined.extend_from_slice(&bytes);
        }

        CommandResult {
            code: if timed_out { None } else { exit_code },
            output: String::from_utf8_lossy(&combined).into_owned(),
        }
    }
}

#[cfg(unix)]
fn terminate_process_group(pid: u32) {
    let pgid = -(pid as libc::pid_t);
    unsafe {
        libc::kill(pgid, libc::SIGTERM);
    }
    std::thread::sleep(Duration::from_millis(500));
    unsafe {
        libc::kill(pgid, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn terminate_process_group(_pid: u32) {}

pub struct AptContext<'a> {
    pub paths: InstallsPaths,
    pub image: ImageFiles,
    pub extended_states: PathBuf,
    pub sys_root: PathBuf,
    pub source_locations: Vec<String>,
    pub archive_cap_bytes: u64,
    pub runner: &'a dyn CommandRunner,
}

impl<'a> AptContext<'a> {
    pub fn system(root: impl Into<PathBuf>, runner: &'a dyn CommandRunner) -> Self {
        let cap_bytes = std::env::var("BOTSEAT_APT_ARCHIVE_CAP_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&mb| mb > 0)
            .map(|mb| mb.saturating_mul(1024 * 1024))
            .unwrap_or(APT_CACHE_LIMIT_BYTES);

        Self {
            paths: InstallsPaths::new(root),
            image: ImageFiles::default(),
            extended_states: PathBuf::from("/var/lib/apt/extended_states"),
            sys_root: PathBuf::from("/"),
            source_locations: APT_SOURCE_LOCATIONS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            archive_cap_bytes: cap_bytes,
            runner,
        }
    }

    /// Map an absolute container path (e.g. `/etc/apt/sources.list`) into `sys_root`.
    pub fn map_sys_path(&self, abs_path: &str) -> PathBuf {
        let stripped = abs_path.trim_start_matches('/');
        if self.sys_root == Path::new("/") {
            PathBuf::from(format!("/{stripped}"))
        } else {
            self.sys_root.join(stripped)
        }
    }
}

pub fn load_packages_manifest(path: &Path) -> Result<AptPackagesManifest, String> {
    if !path.is_file() {
        return Ok(AptPackagesManifest::default());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("Failed to parse '{}': {e}", path.display()))
}

/// Atomically write JSON with `0644` permissions so root-run hooks/replay produce files
/// readable by non-root `box` shells and `botseat-computer` (`botseat-installs status`).
pub fn write_atomic_0644_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
    }
    let body = serde_json::to_string_pretty(value)
        .map_err(|e| format!("Failed to serialize JSON for '{}': {e}", path.display()))?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&tmp, format!("{body}\n"))
        .map_err(|e| format!("Failed to write '{}': {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644));
    }
    fs::rename(&tmp, path).map_err(|e| {
        format!(
            "Failed to rename '{}' -> '{}': {e}",
            tmp.display(),
            path.display()
        )
    })
}

pub fn save_packages_manifest(path: &Path, manifest: &AptPackagesManifest) -> Result<(), String> {
    write_atomic_0644_json(path, manifest)
}

/// Re-read `packages.json` right before writing so hooks and background replay never clobber
/// each other's updates.
pub fn update_packages_manifest(
    path: &Path,
    change: impl FnOnce(&mut AptPackagesManifest),
) -> Result<AptPackagesManifest, String> {
    let mut manifest = load_packages_manifest(path).unwrap_or_default();
    let before = serde_json::to_string(&manifest).unwrap_or_default();
    change(&mut manifest);
    manifest.forgotten.sort();
    manifest.forgotten.dedup();
    let after = serde_json::to_string(&manifest).unwrap_or_default();
    if after != before {
        save_packages_manifest(path, &manifest)?;
    }
    Ok(manifest)
}

/// Parse `dpkg-query -W -f='${db:Status-Abbrev}\t${Package}\t${Version}\n'`.
/// A package counts as installed unless its second status character is `n` (not-installed)
/// or `c` (config-files only).
pub fn parse_installed(text: &str) -> BTreeMap<String, String> {
    let mut installed = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let Some(status) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(version) = parts.next() else {
            continue;
        };
        let state_char = status.chars().nth(1);
        if let Some(ch) = state_char
            && ch != 'n'
            && ch != 'c'
        {
            installed.insert(name.to_owned(), version.to_owned());
        }
    }
    installed
}

/// Parse `/var/lib/apt/extended_states` and return the set of auto-installed package names.
pub fn parse_extended_states(raw: &str) -> BTreeSet<String> {
    let mut auto_installed = BTreeSet::new();
    let mut current_pkg: Option<String> = None;
    let mut is_auto = false;

    for line in raw.lines().chain(std::iter::once("")) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if let Some(pkg) = current_pkg.take()
                && is_auto
            {
                auto_installed.insert(pkg);
            }
            is_auto = false;
            continue;
        }
        if let Some(val) = trimmed.strip_prefix("Package:") {
            current_pkg = Some(val.trim().to_owned());
        } else if let Some(val) = trimmed.strip_prefix("Auto-Installed:") {
            is_auto = val.trim() == "1";
        }
    }
    auto_installed
}

pub fn build_package_snapshot(
    installed: BTreeMap<String, String>,
    auto_installed: &BTreeSet<String>,
) -> PackageSnapshot {
    let manual = installed
        .keys()
        .filter(|name| !auto_installed.contains(name.as_str()))
        .cloned()
        .collect();
    PackageSnapshot { installed, manual }
}

/// Filter installed packages to keep only manually installed packages beyond the image baseline.
pub fn filter_manual_beyond_baseline(
    installed: &[String],
    auto_installed: &BTreeSet<String>,
    baseline: &BTreeSet<String>,
    forgotten: &[String],
) -> Vec<String> {
    let forgotten_set: BTreeSet<&str> = forgotten.iter().map(String::as_str).collect();
    installed
        .iter()
        .filter(|pkg| {
            !auto_installed.contains(pkg.as_str())
                && !baseline.contains(pkg.as_str())
                && !forgotten_set.contains(pkg.as_str())
        })
        .cloned()
        .collect()
}

/// Compute the next recorded package list after one apt/dpkg run:
/// - Every manual package not in `baseline` and not in `forgotten` is added.
/// - Only packages that were manual in `before` and are no longer manual in `after` are removed.
///   A package that failed to replay is absent from both `before` and `after`, so it stays recorded
///   until forgotten or retried on a new build.
pub fn next_recorded_list(
    recorded: &[String],
    before: Option<&PackageSnapshot>,
    after: &PackageSnapshot,
    baseline: &BTreeSet<String>,
    forgotten: &BTreeSet<String>,
) -> Vec<String> {
    let after_manual: BTreeSet<&str> = after.manual.iter().map(String::as_str).collect();
    let removed: BTreeSet<&str> = before
        .map(|b| {
            b.manual
                .iter()
                .map(String::as_str)
                .filter(|name| !after_manual.contains(name))
                .collect()
        })
        .unwrap_or_default();

    let mut next: BTreeSet<String> = recorded
        .iter()
        .filter(|name| !removed.contains(name.as_str()))
        .cloned()
        .collect();

    for name in &after.manual {
        if !baseline.contains(name) && !forgotten.contains(name) {
            next.insert(name.clone());
        }
    }
    next.into_iter().collect()
}

/// Forgotten packages that remain untracked after a transaction:
/// still installed now, and were already installed before this run (reinstalling ends forget).
pub fn still_forgotten(
    forgotten: &[String],
    before: Option<&PackageSnapshot>,
    after: &PackageSnapshot,
) -> BTreeSet<String> {
    forgotten
        .iter()
        .filter(|name| {
            after.installed.contains_key(name.as_str())
                && before
                    .map(|b| b.installed.contains_key(name.as_str()))
                    .unwrap_or(true)
        })
        .cloned()
        .collect()
}

pub fn record_manual_packages(manifest: &mut AptPackagesManifest, manual_packages: &[String]) {
    for pkg in manual_packages {
        manifest.forgotten.retain(|f| f != pkg);
        manifest.packages.entry(pkg.clone()).or_default();
    }
}

pub fn forget_package(manifest: &mut AptPackagesManifest, pkg_name: &str) -> bool {
    let existed = manifest.packages.remove(pkg_name).is_some();
    if !manifest.forgotten.iter().any(|f| f == pkg_name) {
        manifest.forgotten.push(pkg_name.to_owned());
        manifest.forgotten.sort();
    }
    existed
}

/// Parse `apt-cache policy NAME...` output.
pub fn parse_policy(text: &str) -> BTreeMap<String, PackagePolicy> {
    let mut policies = BTreeMap::new();
    let pkg_re = Regex::new(r"^(\S+):$").expect("valid regex");
    let field_re = Regex::new(r"^\s+(Installed|Candidate):\s*(\S+)").expect("valid regex");
    let ver_re = Regex::new(r"^ (?:\*\*\*|   ) (\S+) -?\d+").expect("valid regex");
    let src_re = Regex::new(r"^\s{6,}-?\d+ (\S+://\S+|file:\S+) (\S+?)(?:/\S+)? \S+ Packages$")
        .expect("valid regex");

    let mut current_name: Option<String> = None;
    for line in text.lines() {
        if let Some(caps) = pkg_re.captures(line) {
            let name = caps[1].to_owned();
            policies.insert(name.clone(), PackagePolicy::default());
            current_name = Some(name);
            continue;
        }
        let Some(name) = current_name.as_deref() else {
            continue;
        };
        let Some(policy) = policies.get_mut(name) else {
            continue;
        };
        if let Some(caps) = field_re.captures(line) {
            let val = if &caps[2] == "(none)" {
                None
            } else {
                Some(caps[2].to_owned())
            };
            if &caps[1] == "Installed" {
                policy.installed = val;
            } else {
                policy.candidate = val;
            }
            continue;
        }
        if let Some(caps) = ver_re.captures(line) {
            policy.versions.push(PolicyVersion {
                version: caps[1].to_owned(),
                sources: Vec::new(),
            });
            continue;
        }
        if let Some(caps) = src_re.captures(line)
            && let Some(ver) = policy.versions.last_mut()
        {
            ver.sources.push(PolicySource {
                uri: caps[1].trim_end_matches('/').to_owned(),
                suite: caps[2].to_owned(),
            });
        }
    }
    policies
}

fn origin_key(src: &PolicySource) -> String {
    format!("{} {}", src.uri, src.suite)
}

/// Extract `"<uri> <suite>"` pairs from deb822 `.sources` or one-line `.list` files.
pub fn parse_source_file(text: &str) -> Vec<String> {
    let mut pairs = Vec::new();
    let deb822_re = Regex::new(r"(?m)^\s*Types:").expect("valid regex");
    if deb822_re.is_match(text) {
        let stanza_re = Regex::new(r"\r?\n[ \t]*\r?\n").expect("valid regex");
        let disabled_re = Regex::new(r"(?im)^Enabled:\s*no\s*$").expect("valid regex");
        let uris_re = Regex::new(r"(?m)^URIs:(.*)$").expect("valid regex");
        let suites_re = Regex::new(r"(?m)^Suites:(.*)$").expect("valid regex");
        for stanza in stanza_re.split(text) {
            if disabled_re.is_match(stanza) {
                continue;
            }
            let uris: Vec<&str> = uris_re
                .captures(stanza)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().split_whitespace().collect())
                .unwrap_or_default();
            let suites: Vec<&str> = suites_re
                .captures(stanza)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().split_whitespace().collect())
                .unwrap_or_default();
            for uri in &uris {
                let clean = uri.trim_end_matches('/');
                for suite in &suites {
                    pairs.push(format!("{clean} {suite}"));
                }
            }
        }
    } else {
        let line_re =
            Regex::new(r"^\s*deb\s+(?:\[[^\]]*\]\s+)?(\S+)\s+(\S+)").expect("valid regex");
        for line in text.lines() {
            if let Some(caps) = line_re.captures(line) {
                pairs.push(format!("{} {}", caps[1].trim_end_matches('/'), &caps[2]));
            }
        }
    }
    pairs
}

/// Classify where an installed package version came from: image source, bot source, or local file.
pub fn classify_origin(
    policy: Option<&PackagePolicy>,
    image_sources: &BTreeSet<String>,
) -> (Option<String>, bool) {
    let Some(policy) = policy else {
        return (None, true);
    };
    let Some(installed) = policy.installed.as_deref() else {
        return (None, true);
    };
    let sources = policy
        .versions
        .iter()
        .find(|v| v.version == installed)
        .map(|v| v.sources.as_slice())
        .unwrap_or(&[]);
    if sources.is_empty() {
        return (None, true);
    }
    if sources
        .iter()
        .any(|src| image_sources.contains(&origin_key(src)))
    {
        return (None, false);
    }
    (Some(origin_key(&sources[0])), false)
}

/// Determine the apt install argument for a recorded package:
/// - for image-source packages: `name` if any candidate exists
/// - for bot-source packages: `name=version` from the recorded origin
pub fn install_target(
    name: &str,
    entry: &AptPackageEntry,
    policy: Option<&PackagePolicy>,
) -> Option<String> {
    let policy = policy?;
    let Some(origin) = entry.origin.as_deref() else {
        return policy.candidate.as_ref().map(|_| name.to_owned());
    };
    policy
        .versions
        .iter()
        .find(|v| v.sources.iter().any(|s| origin_key(s) == origin))
        .map(|v| format!("{name}={}", v.version))
}

pub fn deb_file_name(name: &str, version: &str, arch: &str) -> String {
    format!("{name}_{}_{arch}.deb", version.replace(':', "%3a"))
}

/// Determine which cached `.deb` files in `archives/` to delete:
/// 1. packages removed in this run
/// 2. older versions of the same `<name>:<arch>`
/// 3. oldest downloaded files until total size <= `cap_bytes`
pub fn archives_to_prune(
    entries: &[ArchiveEntry],
    removed: &BTreeSet<String>,
    cap_bytes: u64,
) -> Vec<String> {
    let re = Regex::new(r"^([^_]+)_([^_]+)_([^_]+)\.deb$").expect("valid regex");
    let mut doomed = BTreeSet::new();
    let mut newest: BTreeMap<String, ArchiveEntry> = BTreeMap::new();

    for entry in entries {
        let Some(caps) = re.captures(&entry.file) else {
            continue;
        };
        let pkg = &caps[1];
        let arch = &caps[3];
        if removed.contains(pkg) {
            doomed.insert(entry.file.clone());
            continue;
        }
        let key = format!("{pkg}:{arch}");
        match newest.get(&key) {
            None => {
                newest.insert(key, entry.clone());
            }
            Some(existing) => {
                if existing.downloaded_ms <= entry.downloaded_ms {
                    doomed.insert(existing.file.clone());
                    newest.insert(key, entry.clone());
                } else {
                    doomed.insert(entry.file.clone());
                }
            }
        }
    }

    let mut kept: Vec<ArchiveEntry> = newest.into_values().collect();
    kept.sort_by_key(|e| (e.downloaded_ms, e.file.clone()));
    let mut total: u64 = kept.iter().map(|e| e.size).sum();
    for entry in kept {
        if total <= cap_bytes {
            break;
        }
        doomed.insert(entry.file);
        total = total.saturating_sub(entry.size);
    }

    doomed.into_iter().collect()
}

/// Evict oldest cached `.deb` files in `archives_dir` until total size <= `max_bytes`.
///
/// Local manually installed `.deb` files live in sibling `local/` and are never evicted.
pub fn evict_apt_archives_lru(archives_dir: &Path, max_bytes: u64) -> Result<Vec<PathBuf>, String> {
    if !archives_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;

    for entry in fs::read_dir(archives_dir)
        .map_err(|e| format!("Failed to read '{}': {e}", archives_dir.display()))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("deb") {
            continue;
        }
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        let len = meta.len();
        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
        total = total.saturating_add(len);
        files.push((path, len, mtime));
    }

    if total <= max_bytes {
        return Ok(Vec::new());
    }

    files.sort_by_key(|(_, _, mtime)| *mtime);
    let mut evicted = Vec::new();
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            evicted.push(path);
        }
    }
    Ok(evicted)
}

/// Extract `.deb` arguments passed directly to `dpkg -i` that are outside `archives` and `local`.
pub fn local_deb_arguments(
    argv: &[String],
    cwd: &Path,
    archives: &Path,
    local_dir: &Path,
) -> Vec<PathBuf> {
    argv.iter()
        .skip(1)
        .filter(|arg| arg.ends_with(".deb") && !arg.starts_with('-'))
        .map(|arg| {
            let p = PathBuf::from(arg);
            if p.is_absolute() { p } else { cwd.join(p) }
        })
        .filter(|path| path.parent() != Some(archives) && path.parent() != Some(local_dir))
        .collect()
}

pub fn install_failure_reason(output: &str) -> String {
    let held_re =
        Regex::new(r"(?i)held broken packages|Held packages were changed").expect("valid regex");
    if held_re.is_match(output) {
        return "its dependencies can't be met without replacing packages the computer's image provides"
            .to_owned();
    }
    if let Some(err) = output
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("E: ") || l.starts_with("dpkg: error"))
    {
        let clean = err.strip_prefix("E: ").unwrap_or(err);
        let truncated: String = clean.chars().take(200).collect();
        return format!("apt failed: {truncated}");
    }
    "apt could not install it".to_owned()
}

pub fn is_network_unreachable(output: &str) -> bool {
    let re = Regex::new(
        r"(?i)Temporary failure resolving|Could not resolve|Failed to fetch|Unable to connect|Connection timed out|Network is unreachable|Could not connect",
    )
    .expect("valid regex");
    re.is_match(output)
}

pub fn unfetched_urls(output: &str) -> Vec<String> {
    let re = Regex::new(r"^(?:Err:\d+|W: Failed to fetch|E: Failed to fetch) (\S+)")
        .expect("valid regex");
    output
        .lines()
        .filter_map(|line| re.captures(line.trim()).map(|c| c[1].to_owned()))
        .collect()
}

pub fn image_package_pins(baseline: &[String], bot_hosts: &[String]) -> String {
    let joined = baseline.join(" ");
    bot_hosts
        .iter()
        .map(|host| {
            format!(
                "Explanation: BotSeat replay: the image's packages never come from a source a bot added.\nPackage: {joined}\nPin: origin \"{host}\"\nPin-Priority: -1\n"
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn read_lines_file(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn read_package_snapshot(ctx: &AptContext<'_>) -> Result<PackageSnapshot, String> {
    let args = vec![
        "-W".to_owned(),
        "-f=${db:Status-Abbrev}\t${Package}\t${Version}\n".to_owned(),
    ];
    let res = ctx
        .runner
        .run("dpkg-query", &args, Some(QUICK_TIMEOUT), None);
    if res.code != Some(0) {
        return Err(format!("dpkg-query failed: {}", res.output.trim()));
    }
    let ext = fs::read_to_string(&ctx.extended_states).unwrap_or_default();
    Ok(build_package_snapshot(
        parse_installed(&res.output),
        &parse_extended_states(&ext),
    ))
}

pub fn read_live_replay_status(path: &Path) -> Option<LiveReplayStatus> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn fetch_policies(
    runner: &dyn CommandRunner,
    names: &[String],
    extra: &[String],
) -> BTreeMap<String, PackagePolicy> {
    if names.is_empty() {
        return BTreeMap::new();
    }
    let mut args = extra.to_vec();
    args.push("policy".to_owned());
    args.extend(names.iter().cloned());
    let res = runner.run("apt-cache", &args, Some(QUICK_TIMEOUT), None);
    parse_policy(&res.output)
}

/// Active `"<uri> <suite>"` pairs from the image's own source files (including any
/// `BOTSEAT_APT_MIRROR` rewrite or enterprise `override-sources/` applied at startup).
pub fn read_image_sources(ctx: &AptContext<'_>) -> BTreeSet<String> {
    let src_re = Regex::new(r"/sources\.list(\.d/.+\.(list|sources))?$").expect("valid regex");
    let mut source_files: BTreeSet<String> = read_lines_file(&ctx.image.sources_baseline)
        .into_iter()
        .filter(|f| src_re.is_match(f))
        .collect();
    for file in list_saved_tree(&ctx.paths.override_sources) {
        if src_re.is_match(&file) {
            source_files.insert(file);
        }
    }

    let mut sources = BTreeSet::new();
    for file in source_files {
        if let Ok(text) = fs::read_to_string(ctx.map_sys_path(&file)) {
            for pair in parse_source_file(&text) {
                sources.insert(pair);
            }
        }
    }
    sources
}

fn collect_files_recursive(base: &Path, logical_prefix: &str, out: &mut Vec<String>) {
    let Ok(meta) = fs::metadata(base) else {
        return;
    };
    if meta.is_file() {
        out.push(logical_prefix.to_owned());
        return;
    }
    if meta.is_dir() {
        let Ok(entries) = fs::read_dir(base) else {
            return;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
            .collect();
        names.sort();
        for name in names {
            let child_path = base.join(&name);
            let child_logical = if logical_prefix == "/" {
                format!("/{name}")
            } else {
                format!("{logical_prefix}/{name}")
            };
            collect_files_recursive(&child_path, &child_logical, out);
        }
    }
}

fn list_source_files(ctx: &AptContext<'_>) -> Vec<String> {
    let mut found = Vec::new();
    for loc in &ctx.source_locations {
        collect_files_recursive(&ctx.map_sys_path(loc), loc, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn list_saved_tree(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    if dir.is_dir() {
        collect_files_recursive(dir, "/", &mut found);
    }
    found.sort();
    found.dedup();
    found
}

/// Snapshot bot-added APT sources, GPG keys, and pins to `<root>/apt/sources/`.
pub fn capture_sources(ctx: &AptContext<'_>, remove_gone: bool) -> Result<(), String> {
    let baseline: BTreeSet<String> = read_lines_file(&ctx.image.sources_baseline)
        .into_iter()
        .collect();
    let overrides: BTreeSet<String> = list_saved_tree(&ctx.paths.override_sources)
        .into_iter()
        .collect();
    let candidates: Vec<String> = list_source_files(ctx)
        .into_iter()
        .filter(|file| !baseline.contains(file) && !overrides.contains(file))
        .collect();

    let mut owned = BTreeSet::new();
    if !candidates.is_empty() {
        let mut args = vec!["-S".to_owned()];
        args.extend(candidates.iter().cloned());
        let res = ctx
            .runner
            .run("dpkg-query", &args, Some(QUICK_TIMEOUT), None);
        let owned_re = Regex::new(r"^[^:]+(?::[^:]+)?: (/.+)$").expect("valid regex");
        for line in res.output.lines() {
            if let Some(caps) = owned_re.captures(line) {
                owned.insert(caps[1].to_owned());
            }
        }
    }

    let bots: Vec<String> = candidates
        .into_iter()
        .filter(|file| !owned.contains(file))
        .collect();

    for file in &bots {
        let src_path = ctx.map_sys_path(file);
        let kept = ctx.paths.sources.join(file.trim_start_matches('/'));
        let Ok(bytes) = fs::read(&src_path) else {
            continue;
        };
        let existing = fs::read(&kept).ok();
        if existing.as_deref() != Some(bytes.as_slice()) {
            if let Some(parent) = kept.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
            }
            fs::write(&kept, &bytes)
                .map_err(|e| format!("Failed to write '{}': {e}", kept.display()))?;
            set_mode_0644(&kept);
        }
    }

    if remove_gone {
        let wanted: BTreeSet<&str> = bots.iter().map(String::as_str).collect();
        for file in list_saved_tree(&ctx.paths.sources) {
            if !wanted.contains(file.as_str()) {
                let _ = fs::remove_file(ctx.paths.sources.join(file.trim_start_matches('/')));
            }
        }
    }
    Ok(())
}

/// Sync kept APT sources with the container; avoids deleting kept sources while a startup
/// replay is still restoring them.
pub fn keep_sources(ctx: &AptContext<'_>) -> Result<(), String> {
    let running =
        read_live_replay_status(&ctx.paths.status).is_some_and(|st| st.state == "running");
    capture_sources(ctx, !running)
}

/// Restore saved bot-added APT sources (without overwriting existing image files) AND
/// apply any enterprise persistent override sources from `<root>/apt/override-sources/`
/// (which intentionally replace target files).
pub fn restore_sources(ctx: &AptContext<'_>) -> Result<Vec<String>, String> {
    let mut restored = Vec::new();

    for file in list_saved_tree(&ctx.paths.sources) {
        let target = ctx.map_sys_path(&file);
        if target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
        }
        let src = ctx.paths.sources.join(file.trim_start_matches('/'));
        fs::copy(&src, &target)
            .map_err(|e| format!("Failed to restore '{}': {e}", target.display()))?;
        set_mode_0644(&target);
        restored.push(file);
    }

    // Enterprise air-gapped override sources (always applied, replacing default debian.sources if provided).
    for file in list_saved_tree(&ctx.paths.override_sources) {
        let target = ctx.map_sys_path(&file);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
        }
        let src = ctx
            .paths
            .override_sources
            .join(file.trim_start_matches('/'));
        fs::copy(&src, &target)
            .map_err(|e| format!("Failed to apply override '{}': {e}", target.display()))?;
        set_mode_0644(&target);
        restored.push(format!("{file} (override)"));
    }

    Ok(restored)
}

/// Record pre-transaction installed/manual package snapshot (`DPkg::Pre-Invoke`).
pub fn snapshot_before_apt(ctx: &AptContext<'_>) -> Result<(), String> {
    let snap = read_package_snapshot(ctx)?;
    write_atomic_0644_json(&ctx.paths.snapshot, &snap)
}

/// `dpkg` `pre-invoke` hook: copy local `.deb` arguments into `<root>/apt/local/` and
/// take a snapshot if this is a direct `dpkg` invocation (outside `apt`).
pub fn before_dpkg(
    ctx: &AptContext<'_>,
    hook_ppid: Option<u32>,
    under_apt: Option<bool>,
) -> Result<(), String> {
    let ppid = hook_ppid.unwrap_or_else(current_ppid);
    if let Some(dpkg_pid) = parent_pid_of(ppid)
        && let Ok(cmdline_bytes) = fs::read(format!("/proc/{dpkg_pid}/cmdline"))
    {
        let argv: Vec<String> = cmdline_bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        for deb in local_deb_arguments(&argv, &cwd, &ctx.paths.archives, &ctx.paths.local) {
            let _ = keep_local_deb(ctx, &deb);
        }
    }

    let is_under_apt = under_apt.unwrap_or_else(|| {
        std::env::var("DPKG_FRONTEND_LOCKED")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    });
    if !is_under_apt {
        snapshot_before_apt(ctx)?;
    }
    Ok(())
}

fn current_ppid() -> u32 {
    #[cfg(unix)]
    {
        unsafe { libc::getppid() as u32 }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn parent_pid_of(pid: u32) -> Option<u32> {
    if pid == 0 {
        return None;
    }
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("PPid:") {
            return rest.trim().parse::<u32>().ok().filter(|&p| p > 0);
        }
    }
    None
}

fn keep_local_deb(ctx: &AptContext<'_>, deb: &Path) -> Result<(), String> {
    let args = vec![
        "-f".to_owned(),
        deb.display().to_string(),
        "Package".to_owned(),
        "Version".to_owned(),
        "Architecture".to_owned(),
    ];
    let res = ctx.runner.run("dpkg-deb", &args, Some(QUICK_TIMEOUT), None);
    if res.code != Some(0) {
        return Ok(());
    }
    let extract = |field: &str| -> Option<String> {
        let prefix = format!("{field}:");
        res.output
            .lines()
            .find_map(|l| l.strip_prefix(&prefix).map(|v| v.trim().to_owned()))
            .filter(|v| !v.is_empty())
    };
    let (Some(name), Some(version), Some(arch)) = (
        extract("Package"),
        extract("Version"),
        extract("Architecture"),
    ) else {
        return Ok(());
    };
    fs::create_dir_all(&ctx.paths.local)
        .map_err(|e| format!("Failed to create '{}': {e}", ctx.paths.local.display()))?;
    let dest = ctx.paths.local.join(deb_file_name(&name, &version, &arch));
    // Guard against self-copy truncation when `dpkg -i` is invoked directly on a kept file in `local/`.
    if same_existing_file(deb, &dest) {
        return Ok(());
    }
    let tmp = dest.with_extension(format!("deb.{}.tmp", std::process::id()));
    fs::copy(deb, &tmp)
        .map_err(|e| format!("Failed to copy local deb '{}': {e}", deb.display()))?;
    set_mode_0644(&tmp);
    fs::rename(&tmp, &dest)
        .map_err(|e| format!("Failed to place local deb '{}': {e}", dest.display()))?;
    Ok(())
}

fn same_existing_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn set_mode_0644(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// `DPkg::Post-Invoke` / `dpkg` `post-invoke` hook: update `packages.json`, preserve local
/// `.deb`s, sync APT sources, and prune cached archives under the configured size cap.
pub fn record_after_apt(ctx: &AptContext<'_>) -> Result<AptPackagesManifest, String> {
    let after = read_package_snapshot(ctx)?;
    let before: Option<PackageSnapshot> = fs::read_to_string(&ctx.paths.snapshot)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok());
    let _ = fs::remove_file(&ctx.paths.snapshot);

    let baseline: BTreeSet<String> = read_lines_file(&ctx.image.baseline).into_iter().collect();
    let existing = load_packages_manifest(&ctx.paths.packages).unwrap_or_default();
    let untracked = still_forgotten(&existing.forgotten, before.as_ref(), &after);
    let recorded_names: Vec<String> = existing.packages.keys().cloned().collect();
    let names = next_recorded_list(
        &recorded_names,
        before.as_ref(),
        &after,
        &baseline,
        &untracked,
    );

    let changed: Vec<String> = names
        .iter()
        .filter(|name| {
            let after_ver = after.installed.get(name.as_str());
            let prev_ver = existing
                .packages
                .get(name.as_str())
                .and_then(|e| e.version.as_ref());
            after_ver.is_some() && after_ver != prev_ver
        })
        .cloned()
        .collect();

    let policy_extra: Vec<String> = std::env::var("BOTSEAT_APT_REPLAY_LISTS")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && Path::new(s).is_dir())
        .map(|dir| {
            vec![
                "-o".to_owned(),
                format!("Dir::State::Lists={dir}"),
                "-o".to_owned(),
                "Dir::Cache::pkgcache=".to_owned(),
                "-o".to_owned(),
                "Dir::Cache::srcpkgcache=".to_owned(),
            ]
        })
        .unwrap_or_default();
    let policies = fetch_policies(ctx.runner, &changed, &policy_extra);
    let own_sources = read_image_sources(ctx);
    let local_files = list_dir_filenames(&ctx.paths.local);
    let archive_files = list_dir_filenames(&ctx.paths.archives);

    let mut classified: BTreeMap<String, AptPackageEntry> = BTreeMap::new();
    for name in &changed {
        let Some(version) = after.installed.get(name).cloned() else {
            continue;
        };
        let (origin, is_local) = classify_origin(policies.get(name), &own_sources);
        if !is_local {
            classified.insert(
                name.clone(),
                AptPackageEntry {
                    version: Some(version),
                    origin,
                    deb: None,
                    local: false,
                    failed_build_id: None,
                    last_error: None,
                },
            );
            continue;
        }

        let prefix = format!("{}_{}_", name, version.replace(':', "%3a"));
        let mut deb = local_files
            .iter()
            .find(|f| f.starts_with(&prefix) && f.ends_with(".deb"))
            .cloned();
        if deb.is_none()
            && let Some(cached) = archive_files
                .iter()
                .find(|f| f.starts_with(&prefix) && f.ends_with(".deb"))
        {
            let _ = fs::create_dir_all(&ctx.paths.local);
            if fs::copy(
                ctx.paths.archives.join(cached),
                ctx.paths.local.join(cached),
            )
            .is_ok()
            {
                deb = Some(cached.clone());
            }
        }
        classified.insert(
            name.clone(),
            AptPackageEntry {
                version: Some(version),
                origin: None,
                deb: deb.clone(),
                local: deb.is_none(),
                failed_build_id: None,
                last_error: None,
            },
        );
    }

    let names_set: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let next = update_packages_manifest(&ctx.paths.packages, |manifest| {
        manifest
            .packages
            .retain(|k, _| names_set.contains(k.as_str()));
        for name in &names {
            if let Some(entry) = classified.get(name) {
                manifest.packages.insert(name.clone(), entry.clone());
            } else {
                manifest.packages.entry(name.clone()).or_default();
            }
        }
        manifest
            .forgotten
            .retain(|name| untracked.contains(name.as_str()));
    })?;

    if let Err(err) = keep_sources(ctx) {
        eprintln!("[botseat-installs] WARN keeping apt sources failed: {err}");
    }

    // Remove orphaned kept local .debs no longer referenced by packages.json.
    let kept_debs: BTreeSet<&str> = next
        .packages
        .values()
        .filter_map(|e| e.deb.as_deref())
        .collect();
    for file in list_dir_filenames(&ctx.paths.local) {
        if !kept_debs.contains(file.as_str()) {
            let _ = fs::remove_file(ctx.paths.local.join(&file));
        }
    }

    // Prune removed/superseded/LRU-overflowed archive .debs.
    let removed: BTreeSet<String> = before
        .map(|b| {
            b.installed
                .keys()
                .filter(|k| !after.installed.contains_key(k.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let archive_entries = collect_archive_entries(&ctx.paths.archives);
    for file in archives_to_prune(&archive_entries, &removed, ctx.archive_cap_bytes) {
        let _ = fs::remove_file(ctx.paths.archives.join(&file));
    }

    Ok(next)
}

/// Stop tracking one or more packages across container rebuilds.
pub fn forget_packages(
    ctx: &AptContext<'_>,
    names: &[String],
) -> Result<(Vec<String>, Vec<String>), String> {
    let installed = if names.is_empty() {
        BTreeMap::new()
    } else {
        read_package_snapshot(ctx)
            .map(|s| s.installed)
            .unwrap_or_default()
    };

    let mut forgotten = Vec::new();
    let mut unknown = Vec::new();

    let next = update_packages_manifest(&ctx.paths.packages, |manifest| {
        for name in names {
            let tracked = manifest.packages.contains_key(name);
            let already_untracked = manifest.forgotten.iter().any(|f| f == name);
            if !tracked && !already_untracked {
                unknown.push(name.clone());
                continue;
            }
            manifest.packages.remove(name);
            if installed.contains_key(name) && !already_untracked {
                manifest.forgotten.push(name.clone());
            }
            forgotten.push(name.clone());
        }
    })?;

    let kept_debs: BTreeSet<&str> = next
        .packages
        .values()
        .filter_map(|e| e.deb.as_deref())
        .collect();
    for file in list_dir_filenames(&ctx.paths.local) {
        if !kept_debs.contains(file.as_str()) {
            let _ = fs::remove_file(ctx.paths.local.join(&file));
        }
    }

    Ok((forgotten, unknown))
}

fn apt_install_args(flags: &[String], targets: &[String]) -> Vec<String> {
    let mut args = vec![
        "-y".to_owned(),
        "-q".to_owned(),
        "--no-remove".to_owned(),
        "-o".to_owned(),
        "Dpkg::Options::=--force-confdef".to_owned(),
        "-o".to_owned(),
        "Dpkg::Options::=--force-confold".to_owned(),
    ];
    args.extend(flags.iter().cloned());
    args.push("install".to_owned());
    args.extend(targets.iter().cloned());
    args
}

fn pin_image_packages(ctx: &AptContext<'_>) -> Result<Vec<String>, String> {
    let extract_host = |pair: &str| -> Option<String> {
        let uri = pair.split_whitespace().next()?;
        Url::parse(uri)
            .ok()
            .and_then(|u| u.host_str().map(ToOwned::to_owned))
    };

    let own_hosts: BTreeSet<String> = read_image_sources(ctx)
        .iter()
        .filter_map(|p| extract_host(p))
        .collect();

    let mut configured_files = Vec::new();
    for loc in ["/etc/apt/sources.list", "/etc/apt/sources.list.d"] {
        collect_files_recursive(&ctx.map_sys_path(loc), loc, &mut configured_files);
    }

    let mut all_hosts = BTreeSet::new();
    for file in configured_files {
        if let Ok(text) = fs::read_to_string(ctx.map_sys_path(&file)) {
            for pair in parse_source_file(&text) {
                if let Some(h) = extract_host(&pair) {
                    all_hosts.insert(h);
                }
            }
        }
    }

    let bot_hosts: Vec<String> = all_hosts
        .into_iter()
        .filter(|h| !h.is_empty() && !own_hosts.contains(h))
        .collect();
    let baseline = read_lines_file(&ctx.image.baseline);
    if bot_hosts.is_empty() || baseline.is_empty() {
        return Ok(Vec::new());
    }

    let content = image_package_pins(&baseline, &bot_hosts);
    if let Some(parent) = ctx.paths.pins.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
    }
    fs::write(&ctx.paths.pins, content)
        .map_err(|e| format!("Failed to write '{}': {e}", ctx.paths.pins.display()))?;

    Ok(vec![
        "-o".to_owned(),
        format!("Dir::Etc::Preferences={}", ctx.paths.pins.display()),
    ])
}

/// Replay missing recorded APT packages after container creation/upgrade:
/// 1. Heal interrupted dpkg transactions (`dpkg --configure -a`)
/// 2. Restore bot-added APT sources/keys and any enterprise override sources
/// 3. Pin image baseline packages so bot sources never replace them
/// 4. Offline pass from persisted `archives/` + `local/` + copied `replay-lists/`
/// 5. Online pass(es) refreshing isolated `replay-lists/`, isolating broken packages via dry-run
/// 6. Run `after_apt` hook (Python/Node/uv cross-version rebuild) and write `replay.log` & `replay.json`
pub fn replay_recorded_packages(
    ctx: &AptContext<'_>,
    build_id_override: Option<&str>,
    after_apt: impl FnOnce(&mut LiveReplayStatus) -> Result<(), String>,
) -> Result<LiveReplayStatus, String> {
    fs::create_dir_all(ctx.paths.archives.join("partial"))
        .map_err(|e| format!("Failed to create archives dir: {e}"))?;
    fs::create_dir_all(ctx.paths.lists.join("partial"))
        .map_err(|e| format!("Failed to create lists dir: {e}"))?;
    fs::create_dir_all(&ctx.paths.local).map_err(|e| format!("Failed to create local dir: {e}"))?;
    fs::create_dir_all(&ctx.paths.sources)
        .map_err(|e| format!("Failed to create sources dir: {e}"))?;

    let build_id = build_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            fs::read_to_string(&ctx.image.build_id)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_owned());

    let started_at = Utc::now();
    let mut status = LiveReplayStatus {
        id: Uuid::new_v4().to_string(),
        state: "running".to_owned(),
        build_id: build_id.clone(),
        started_at,
        finished_at: None,
        restored: Vec::new(),
        failed: Vec::new(),
        pending: Vec::new(),
        languages: None,
    };
    write_atomic_0644_json(&ctx.paths.status, &status)?;

    let mut transcript: Vec<String> = Vec::new();

    // 1. Heal any interrupted dpkg run from an earlier crash/kill.
    let _ = run_logged_attempt(
        ctx.runner,
        &mut transcript,
        "finish an interrupted dpkg run",
        "dpkg",
        &["--configure".to_owned(), "-a".to_owned()],
        OFFLINE_TIMEOUT,
    );

    // 2. Restore bot-added APT sources & keys (+ enterprise overrides).
    let restored_sources = restore_sources(ctx)?;
    if !restored_sources.is_empty() {
        transcript.push(format!(
            "restored apt sources: {}",
            restored_sources.join(" ")
        ));
    }

    let manifest = load_packages_manifest(&ctx.paths.packages).unwrap_or_default();
    let present = read_package_snapshot(ctx)?.installed;

    let missing: Vec<String> = manifest
        .packages
        .iter()
        .filter(|(name, entry)| {
            !present.contains_key(name.as_str())
                && entry.failed_build_id.as_deref() != Some(build_id.as_str())
        })
        .map(|(name, _)| name.clone())
        .collect();

    let mut failed: BTreeMap<String, String> = BTreeMap::new();
    for name in &missing {
        if let Some(entry) = manifest.packages.get(name)
            && entry.local
            && entry.deb.is_none()
        {
            failed.insert(
                name.clone(),
                "it was installed from a .deb file that was not kept".to_owned(),
            );
        }
    }

    let mut todo: Vec<String> = missing
        .iter()
        .filter(|name| !failed.contains_key(name.as_str()))
        .cloned()
        .collect();
    let mut pending: Vec<String> = Vec::new();

    if !todo.is_empty() {
        let _ = fs::write(
            &ctx.paths.log,
            format!(
                "{} reinstalling {}\n",
                started_at.to_rfc3339(),
                todo.join(" ")
            ),
        );
        set_mode_0644(&ctx.paths.log);
        let pins = pin_image_packages(ctx).unwrap_or_default();

        // Prepare isolated replay-lists copy so bot `apt-get update` never hits a lock conflict.
        let _ = fs::remove_dir_all(&ctx.paths.replay_lists);
        let _ = fs::create_dir_all(ctx.paths.replay_lists.join("partial"));
        let _ = copy_dir_contents(&ctx.paths.lists, &ctx.paths.replay_lists);
        let _ = fs::remove_file(ctx.paths.replay_lists.join("lock"));

        let mut lists_flags = pins;
        lists_flags.extend([
            "-o".to_owned(),
            format!("Dir::State::Lists={}", ctx.paths.replay_lists.display()),
            "-o".to_owned(),
            "Dir::Cache::pkgcache=".to_owned(),
            "-o".to_owned(),
            "Dir::Cache::srcpkgcache=".to_owned(),
        ]);

        // Helper closure to compute apt targets for current `todo`.
        let resolve_targets = |todo_list: &[String],
                               failed_map: &mut BTreeMap<String, String>|
         -> BTreeMap<String, String> {
            let repo_pkgs: Vec<String> = todo_list
                .iter()
                .filter(|n| {
                    manifest
                        .packages
                        .get(n.as_str())
                        .and_then(|e| e.deb.as_ref())
                        .is_none()
                })
                .cloned()
                .collect();
            let policies = fetch_policies(ctx.runner, &repo_pkgs, &lists_flags);
            let mut targets = BTreeMap::new();
            for name in todo_list {
                let Some(entry) = manifest.packages.get(name) else {
                    continue;
                };
                if let Some(deb_name) = &entry.deb {
                    let local_deb = ctx.paths.local.join(deb_name);
                    if !local_deb.is_file() {
                        failed_map.insert(name.clone(), "its kept .deb file is gone".to_owned());
                        continue;
                    }
                    targets.insert(name.clone(), local_deb.display().to_string());
                } else if let Some(target) = install_target(name, entry, policies.get(name)) {
                    targets.insert(name.clone(), target);
                }
            }
            targets
        };

        let mut replay_env = package_tool_environment();
        replay_env.insert(
            "BOTSEAT_APT_REPLAY_LISTS".to_owned(),
            ctx.paths.replay_lists.display().to_string(),
        );

        // Pass 1: Offline install from persisted archives + local .debs.
        {
            let mut targets = resolve_targets(&todo, &mut failed);
            let mut linked_tmp: Vec<PathBuf> = Vec::new();
            for (name, target) in targets.clone() {
                if let Some(deb_name) = manifest.packages.get(&name).and_then(|e| e.deb.as_ref()) {
                    let cached = ctx.paths.archives.join(deb_name);
                    if !cached.exists() {
                        let linked = fs::hard_link(&target, &cached)
                            .or_else(|_| fs::copy(&target, &cached).map(|_| ()));
                        if linked.is_ok() {
                            linked_tmp.push(cached.clone());
                        }
                    }
                    targets.insert(name, cached.display().to_string());
                }
            }

            if !targets.is_empty() {
                let mut offline_flags = lists_flags.clone();
                offline_flags.push("--no-download".to_owned());
                let mut check_flags = offline_flags.clone();
                check_flags.push("--download-only".to_owned());

                let all_names: Vec<String> = targets.keys().cloned().collect();
                let all_targets: Vec<String> =
                    all_names.iter().map(|n| targets[n].clone()).collect();
                let batch_cached = run_logged_attempt(
                    ctx.runner,
                    &mut transcript,
                    "offline, is everything cached",
                    "apt-get",
                    &apt_install_args(&check_flags, &all_targets),
                    SIMULATE_TIMEOUT,
                )
                .code
                    == Some(0);

                let ready: Vec<String> = if batch_cached {
                    all_names
                } else {
                    all_names
                        .into_iter()
                        .filter(|name| {
                            run_logged_attempt(
                                ctx.runner,
                                &mut transcript,
                                &format!("offline, is {name} cached"),
                                "apt-get",
                                &apt_install_args(
                                    &check_flags,
                                    std::slice::from_ref(&targets[name]),
                                ),
                                SIMULATE_TIMEOUT,
                            )
                            .code
                                == Some(0)
                        })
                        .collect()
                };

                if !ready.is_empty() {
                    let ready_targets: Vec<String> =
                        ready.iter().map(|n| targets[n].clone()).collect();
                    let res = run_logged_attempt_with_env(
                        ctx.runner,
                        &mut transcript,
                        "offline",
                        "apt-get",
                        &apt_install_args(&offline_flags, &ready_targets),
                        OFFLINE_TIMEOUT,
                        Some(&replay_env),
                    );
                    if res.code != Some(0) && ready.len() > 1 {
                        for name in &ready {
                            let _ = run_logged_attempt_with_env(
                                ctx.runner,
                                &mut transcript,
                                &format!("offline, {name} alone"),
                                "apt-get",
                                &apt_install_args(
                                    &offline_flags,
                                    std::slice::from_ref(&targets[name]),
                                ),
                                OFFLINE_TIMEOUT,
                                Some(&replay_env),
                            );
                        }
                    }
                }
            }

            for file in linked_tmp {
                let _ = fs::remove_file(file);
            }
        }

        // Settle after offline pass.
        if let Ok(snap) = read_package_snapshot(ctx) {
            todo.retain(|n| !snap.installed.contains_key(n) && !failed.contains_key(n));
        }

        // Pass 2 & optional Pass 3: Online install using isolated replay-lists.
        if !todo.is_empty() {
            let mut update_args = lists_flags.clone();
            update_args.extend(["-q".to_owned(), "update".to_owned()]);
            let mut refresh = run_logged_attempt(
                ctx.runner,
                &mut transcript,
                "refresh package lists",
                "apt-get",
                &update_args,
                UPDATE_TIMEOUT,
            );
            let before_count = todo.len();

            let net_targets = resolve_targets(&todo, &mut failed);
            run_network_install_pass(
                "network",
                &lists_flags,
                &net_targets,
                &mut failed,
                ctx.runner,
                &mut transcript,
                Some(&replay_env),
            );

            if let Ok(snap) = read_package_snapshot(ctx) {
                todo.retain(|n| !snap.installed.contains_key(n) && !failed.contains_key(n));
            }

            if !todo.is_empty()
                && (todo.len() < before_count || !unfetched_urls(&refresh.output).is_empty())
            {
                refresh = run_logged_attempt(
                    ctx.runner,
                    &mut transcript,
                    "refresh package lists again",
                    "apt-get",
                    &update_args,
                    UPDATE_TIMEOUT,
                );
                let second_targets = resolve_targets(&todo, &mut failed);
                run_network_install_pass(
                    "network, second pass",
                    &lists_flags,
                    &second_targets,
                    &mut failed,
                    ctx.runner,
                    &mut transcript,
                    Some(&replay_env),
                );
                if let Ok(snap) = read_package_snapshot(ctx) {
                    todo.retain(|n| !snap.installed.contains_key(n) && !failed.contains_key(n));
                }
            }

            let own_uris: Vec<String> = read_image_sources(ctx)
                .into_iter()
                .filter_map(|pair| pair.split_whitespace().next().map(ToOwned::to_owned))
                .collect();
            let unfetched = unfetched_urls(&refresh.output);
            let online = refresh.code == Some(0)
                && !unfetched
                    .iter()
                    .any(|url| own_uris.iter().any(|uri| url.starts_with(uri)));

            for name in &todo {
                let origin = manifest
                    .packages
                    .get(name)
                    .and_then(|e| e.origin.as_deref());
                if !online {
                    pending.push(name.clone());
                } else if let Some(origin) = origin {
                    let origin_uri = origin.split_whitespace().next().unwrap_or("");
                    if !origin_uri.is_empty()
                        && unfetched.iter().any(|url| url.starts_with(origin_uri))
                    {
                        failed.insert(
                            name.clone(),
                            format!("its apt source ({origin}) could not be reached"),
                        );
                    } else {
                        failed.insert(
                            name.clone(),
                            format!("its apt source ({origin}) no longer offers it"),
                        );
                    }
                } else {
                    failed.insert(
                        name.clone(),
                        "no apt source the computer has offers it any more".to_owned(),
                    );
                }
            }
        }

        let _ = fs::remove_file(&ctx.paths.pins);
        let _ = fs::remove_dir_all(&ctx.paths.replay_lists);
    }

    let after = read_package_snapshot(ctx)
        .map(|s| s.installed)
        .unwrap_or_default();
    status.restored = missing
        .iter()
        .filter(|name| after.contains_key(name.as_str()))
        .cloned()
        .collect();
    status.failed = failed
        .into_iter()
        .filter(|(name, _)| !after.contains_key(name.as_str()))
        .map(|(name, reason)| ReplayFailure { name, reason })
        .collect();
    status.pending = pending
        .into_iter()
        .filter(|name| !after.contains_key(name.as_str()))
        .collect();

    let _ = update_packages_manifest(&ctx.paths.packages, |current| {
        for name in &status.restored {
            if let Some(entry) = current.packages.get_mut(name) {
                entry.failed_build_id = None;
                entry.last_error = None;
            }
        }
        for fail in &status.failed {
            if let Some(entry) = current.packages.get_mut(&fail.name) {
                entry.failed_build_id = Some(build_id.clone());
                entry.last_error = Some(fail.reason.clone());
            }
        }
    });

    if !missing.is_empty() {
        let restored_str = if status.restored.is_empty() {
            "none".to_owned()
        } else {
            status.restored.join(" ")
        };
        let failed_str = if status.failed.is_empty() {
            "none".to_owned()
        } else {
            status
                .failed
                .iter()
                .map(|f| format!("{} ({})", f.name, f.reason))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let pending_str = if status.pending.is_empty() {
            "none".to_owned()
        } else {
            status.pending.join(" ")
        };
        let summary = format!(
            "restored: {restored_str}; failed: {failed_str}; tried again next start: {pending_str}"
        );
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&ctx.paths.log)
        {
            let _ = writeln!(
                f,
                "{}\n{} {}",
                transcript.join("\n"),
                Utc::now().to_rfc3339(),
                summary
            );
            set_mode_0644(&ctx.paths.log);
        }
    }

    if let Err(err) = after_apt(&mut status) {
        eprintln!("[botseat-installs] WARN language rebuild step failed: {err}");
    }

    status.state = "done".to_owned();
    status.finished_at = Some(Utc::now());
    write_atomic_0644_json(&ctx.paths.status, &status)?;
    Ok(status)
}

fn run_logged_attempt(
    runner: &dyn CommandRunner,
    transcript: &mut Vec<String>,
    label: &str,
    command: &str,
    args: &[String],
    timeout: Duration,
) -> CommandResult {
    run_logged_attempt_with_env(runner, transcript, label, command, args, timeout, None)
}

fn run_logged_attempt_with_env(
    runner: &dyn CommandRunner,
    transcript: &mut Vec<String>,
    label: &str,
    command: &str,
    args: &[String],
    timeout: Duration,
    env_override: Option<&BTreeMap<String, String>>,
) -> CommandResult {
    let res = runner.run(command, args, Some(timeout), env_override);
    let code_str = res
        .code
        .map(|c| c.to_string())
        .unwrap_or_else(|| "timeout".to_owned());
    transcript.push(format!(
        "$ {} {}  # {}, exit {}\n{}",
        command,
        args.join(" "),
        label,
        code_str,
        res.output
    ));
    res
}

fn run_network_install_pass(
    label: &str,
    lists_flags: &[String],
    initial_targets: &BTreeMap<String, String>,
    failed: &mut BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    transcript: &mut Vec<String>,
    env_override: Option<&BTreeMap<String, String>>,
) {
    if initial_targets.is_empty() {
        return;
    }
    let mut targets = initial_targets.clone();
    let vals: Vec<String> = targets.values().cloned().collect();
    let result = run_logged_attempt_with_env(
        runner,
        transcript,
        label,
        "apt-get",
        &apt_install_args(lists_flags, &vals),
        NETWORK_TIMEOUT,
        env_override,
    );
    if result.code == Some(0) || is_network_unreachable(&result.output) {
        return;
    }

    // Isolate broken packages with dry runs (`-s`) so valid packages still install together.
    let mut broken = Vec::new();
    for (name, target) in &targets {
        let mut dry_args = vec!["-s".to_owned()];
        dry_args.extend(apt_install_args(lists_flags, std::slice::from_ref(target)));
        let dry = run_logged_attempt_with_env(
            runner,
            transcript,
            &format!("{label}, dry run for {name}"),
            "apt-get",
            &dry_args,
            SIMULATE_TIMEOUT,
            env_override,
        );
        if dry.code != Some(0) {
            failed.insert(name.clone(), install_failure_reason(&dry.output));
            broken.push(name.clone());
        }
    }
    for name in broken {
        targets.remove(&name);
    }
    if targets.is_empty() {
        return;
    }

    let vals: Vec<String> = targets.values().cloned().collect();
    let result = run_logged_attempt_with_env(
        runner,
        transcript,
        &format!("{label}, without the failing ones"),
        "apt-get",
        &apt_install_args(lists_flags, &vals),
        NETWORK_TIMEOUT,
        env_override,
    );
    if result.code == Some(0) || is_network_unreachable(&result.output) {
        return;
    }

    for (name, target) in &targets {
        let alone = if targets.len() == 1 {
            result.clone()
        } else {
            run_logged_attempt_with_env(
                runner,
                transcript,
                &format!("{label}, {name} alone"),
                "apt-get",
                &apt_install_args(lists_flags, std::slice::from_ref(target)),
                NETWORK_TIMEOUT,
                env_override,
            )
        };
        if alone.code != Some(0) && !is_network_unreachable(&alone.output) {
            failed.insert(name.clone(), install_failure_reason(&alone.output));
        }
    }
}

pub fn describe_entry(name: &str, entry: &AptPackageEntry, installed: bool) -> String {
    let state = if installed {
        "installed".to_owned()
    } else if let Some(reason) = &entry.last_error {
        format!("missing: {reason} (tried again when the computer's image changes)")
    } else if entry.local && entry.deb.is_none() {
        "missing: it was installed from a .deb file that was not kept".to_owned()
    } else {
        "missing (reinstalled at the next start)".to_owned()
    };

    let source = if let Some(origin) = &entry.origin {
        format!(", from {origin}")
    } else if entry.deb.is_some() {
        ", from a kept .deb file".to_owned()
    } else {
        String::new()
    };

    format!("{name:<28} {state}{source}")
}

fn list_dir_filenames(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
        .collect();
    out.sort();
    out
}

fn collect_archive_entries(archives_dir: &Path) -> Vec<ArchiveEntry> {
    let Ok(entries) = fs::read_dir(archives_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(file) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !file.ends_with(".deb") || !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let downloaded_ms = file_download_time_ms(&meta);
        out.push(ArchiveEntry {
            file: file.to_owned(),
            size: meta.len(),
            downloaded_ms,
        });
    }
    out
}

fn file_download_time_ms(meta: &fs::Metadata) -> u128 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let secs = meta.ctime();
        let nsecs = meta.ctime_nsec();
        if secs >= 0 {
            return (secs as u128) * 1000 + (nsecs.max(0) as u128) / 1_000_000;
        }
    }
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn copy_dir_contents(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|e| format!("Failed to create '{}': {e}", dst.display()))?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_contents(&from, &to)?;
        } else if from.is_file() {
            let src_mtime = fs::metadata(&from).ok().and_then(|m| m.modified().ok());
            if fs::copy(&from, &to).is_ok()
                && let Some(mtime) = src_mtime
                && let Ok(f) = fs::OpenOptions::new().write(true).open(&to)
            {
                let _ = f.set_modified(mtime);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type MockHandler = Box<dyn Fn(&str, &[String]) -> CommandResult>;

    struct MockRunner {
        handler: MockHandler,
        calls: RefCell<Vec<(String, Vec<String>)>>,
    }

    impl MockRunner {
        fn new(f: impl Fn(&str, &[String]) -> CommandResult + 'static) -> Self {
            Self {
                handler: Box::new(f),
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl CommandRunner for MockRunner {
        fn run(
            &self,
            command: &str,
            args: &[String],
            _timeout: Option<Duration>,
            _env_override: Option<&BTreeMap<String, String>>,
        ) -> CommandResult {
            self.calls
                .borrow_mut()
                .push((command.to_owned(), args.to_vec()));
            (self.handler)(command, args)
        }
    }

    #[test]
    fn parses_extended_states_filters_baseline_and_evicts_lru_archives() {
        let ext = "\
Package: libfoo
Architecture: amd64
Auto-Installed: 1

Package: ripgrep
Architecture: amd64
Auto-Installed: 0
";
        let auto = parse_extended_states(ext);
        assert!(auto.contains("libfoo"));
        assert!(!auto.contains("ripgrep"));

        let baseline: BTreeSet<String> = ["bash".to_owned(), "curl".to_owned()].into();
        let installed = vec![
            "bash".to_owned(),
            "libfoo".to_owned(),
            "ripgrep".to_owned(),
            "jq".to_owned(),
        ];
        let manual =
            filter_manual_beyond_baseline(&installed, &auto, &baseline, &["jq".to_owned()]);
        assert_eq!(manual, vec!["ripgrep"]);

        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.deb");
        let b = tmp.path().join("b.deb");
        let c = tmp.path().join("c.deb");
        fs::write(&a, vec![0u8; 60]).unwrap();
        std::thread::sleep(Duration::from_millis(15));
        fs::write(&b, vec![0u8; 60]).unwrap();
        std::thread::sleep(Duration::from_millis(15));
        fs::write(&c, vec![0u8; 60]).unwrap();

        let evicted = evict_apt_archives_lru(tmp.path(), 120).unwrap();
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0], a);
        assert!(!a.exists());
        assert!(b.exists() && c.exists());
    }

    #[test]
    fn parses_dpkg_query_policy_and_source_files() {
        let dpkg_out = "\
ii\tbash\t5.2-1
rc\toldpkg\t1.0-1
un\tgonepkg\t
hi\tthunderbird\t1:128.5.0esr-1~deb12u1
";
        let installed = parse_installed(dpkg_out);
        assert_eq!(installed.get("bash").map(String::as_str), Some("5.2-1"));
        assert_eq!(
            installed.get("thunderbird").map(String::as_str),
            Some("1:128.5.0esr-1~deb12u1")
        );
        assert!(!installed.contains_key("oldpkg"));
        assert!(!installed.contains_key("gonepkg"));

        let deb822 = "\
Types: deb
URIs: http://deb.debian.org/debian/
Suites: bookworm bookworm-updates
Components: main

Types: deb
Enabled: no
URIs: http://disabled.example/debian
Suites: bookworm
Components: main
";
        assert_eq!(
            parse_source_file(deb822),
            vec![
                "http://deb.debian.org/debian bookworm",
                "http://deb.debian.org/debian bookworm-updates"
            ]
        );

        let oneline =
            "deb [signed-by=/etc/apt/keyrings/corp.gpg] https://apt.corp.local/repo/ stable main\n";
        assert_eq!(
            parse_source_file(oneline),
            vec!["https://apt.corp.local/repo stable"]
        );

        let policy_text = "\
thunderbird:
  Installed: 1:128.5.0esr-1
  Candidate: 1:128.5.0esr-1
  Version table:
 *** 1:128.5.0esr-1 500
        500 http://deb.debian.org/debian bookworm/main amd64 Packages
        100 /var/lib/dpkg/status
custom-app:
  Installed: 2.0.0
  Candidate: 2.0.0
  Version table:
 *** 2.0.0 500
        500 https://apt.corp.local/repo stable/main amd64 Packages
";
        let policies = parse_policy(policy_text);
        let own: BTreeSet<String> = ["http://deb.debian.org/debian bookworm".to_owned()].into();
        assert_eq!(
            classify_origin(policies.get("thunderbird"), &own),
            (None, false)
        );
        assert_eq!(
            classify_origin(policies.get("custom-app"), &own),
            (Some("https://apt.corp.local/repo stable".to_owned()), false)
        );
    }

    #[test]
    fn records_and_replays_offline_and_online_packages_with_source_restoration() {
        let tmp = tempfile::tempdir().unwrap();
        let sys_root = tmp.path().join("sys");
        let installs_root = tmp.path().join("var-lib-botseat");

        // Setup image baseline files.
        fs::create_dir_all(sys_root.join("usr/share/botseat")).unwrap();
        fs::create_dir_all(sys_root.join("usr/lib/botseat")).unwrap();
        fs::create_dir_all(sys_root.join("etc/apt/sources.list.d")).unwrap();
        fs::write(
            sys_root.join("usr/share/botseat/apt-baseline"),
            "bash\ncurl\n",
        )
        .unwrap();
        fs::write(
            sys_root.join("usr/share/botseat/apt-sources-baseline"),
            "/etc/apt/sources.list.d/debian.sources\n",
        )
        .unwrap();
        fs::write(sys_root.join("usr/lib/botseat/build-id"), "build-v1\n").unwrap();
        fs::write(
            sys_root.join("etc/apt/sources.list.d/debian.sources"),
            "Types: deb\nURIs: http://deb.debian.org/debian\nSuites: bookworm\nComponents: main\n",
        )
        .unwrap();

        // Simulate bot adding a third-party repo and installing thunderbird.
        fs::write(
            sys_root.join("etc/apt/sources.list.d/corp.list"),
            "deb https://apt.corp.local/debian bookworm main\n",
        )
        .unwrap();
        let ext_states = tmp.path().join("extended_states");
        fs::write(&ext_states, "").unwrap();

        let installed_state = std::sync::Arc::new(std::sync::Mutex::new(vec![
            "ii\tbash\t5.2-1".to_owned(),
            "ii\tcurl\t7.88-1".to_owned(),
            "ii\tthunderbird\t1:128.5-1".to_owned(),
        ]));
        let installed_for_runner = installed_state.clone();
        let runner = MockRunner::new(move |cmd, args| match cmd {
            "dpkg-query" if args.first().map(String::as_str) == Some("-W") => CommandResult {
                code: Some(0),
                output: installed_for_runner.lock().unwrap().join("\n") + "\n",
            },
            "dpkg-query" if args.first().map(String::as_str) == Some("-S") => CommandResult {
                code: Some(1),
                output: String::new(),
            },
            "apt-cache" => CommandResult {
                code: Some(0),
                output: "\
thunderbird:
  Installed: 1:128.5-1
  Candidate: 1:128.5-1
  Version table:
 *** 1:128.5-1 500
        500 http://deb.debian.org/debian bookworm/main amd64 Packages
"
                .to_owned(),
            },
            "dpkg" => CommandResult {
                code: Some(0),
                output: String::new(),
            },
            "apt-get" => {
                if args.iter().any(|a| a == "--download-only") {
                    CommandResult {
                        code: Some(0),
                        output: String::new(),
                    }
                } else if args.iter().any(|a| a == "install") {
                    let mut lock = installed_for_runner.lock().unwrap();
                    if !lock.iter().any(|l| l.contains("\tthunderbird\t")) {
                        lock.push("ii\tthunderbird\t1:128.5-1".to_owned());
                    }
                    CommandResult {
                        code: Some(0),
                        output: "Setting up thunderbird...\n".to_owned(),
                    }
                } else {
                    CommandResult {
                        code: Some(0),
                        output: String::new(),
                    }
                }
            }
            _ => CommandResult {
                code: Some(0),
                output: String::new(),
            },
        });

        let ctx = AptContext {
            paths: InstallsPaths::new(&installs_root),
            image: ImageFiles::new(&sys_root),
            extended_states: ext_states,
            sys_root: sys_root.clone(),
            source_locations: vec![
                "/etc/apt/sources.list".to_owned(),
                "/etc/apt/sources.list.d".to_owned(),
            ],
            archive_cap_bytes: APT_CACHE_LIMIT_BYTES,
            runner: &runner,
        };

        let recorded = record_after_apt(&ctx).unwrap();
        assert!(recorded.packages.contains_key("thunderbird"));
        assert!(
            ctx.paths
                .sources
                .join("etc/apt/sources.list.d/corp.list")
                .is_file()
        );

        // Simulate container rebuild: thunderbird and corp.list disappear from rootfs.
        installed_state
            .lock()
            .unwrap()
            .retain(|l| !l.contains("\tthunderbird\t"));
        fs::remove_file(sys_root.join("etc/apt/sources.list.d/corp.list")).unwrap();

        let status = replay_recorded_packages(&ctx, None, |_| Ok(())).unwrap();
        assert_eq!(status.state, "done");
        assert_eq!(status.restored, vec!["thunderbird"]);
        assert!(status.failed.is_empty());
        assert!(sys_root.join("etc/apt/sources.list.d/corp.list").is_file());
        assert!(ctx.paths.log.is_file());
    }

    #[test]
    fn guards_local_deb_self_copy_preserves_mtime_mirrors_proxies_and_handles_overrides_and_crlf() {
        // 1. local_deb_arguments excludes both archives and local directories, and keep_local_deb
        //    never truncates a file when deb == dest.
        let tmp = tempfile::tempdir().unwrap();
        let archives = tmp.path().join("archives");
        let local = tmp.path().join("local");
        fs::create_dir_all(&archives).unwrap();
        fs::create_dir_all(&local).unwrap();
        let kept = local.join("foo_1.0_all.deb");
        fs::write(&kept, b"non-empty-deb-bytes").unwrap();

        let argv = vec![
            "dpkg".to_owned(),
            "-i".to_owned(),
            archives.join("a.deb").display().to_string(),
            kept.display().to_string(),
            tmp.path().join("fresh.deb").display().to_string(),
        ];
        let filtered = local_deb_arguments(&argv, tmp.path(), &archives, &local);
        assert_eq!(filtered, vec![tmp.path().join("fresh.deb")]);
        assert!(same_existing_file(&kept, &kept));

        // 2. CRLF and whitespace-only blank lines in deb822 `.sources` split stanzas properly.
        let crlf = "Types: deb\r\nEnabled: no\r\nURIs: http://disabled.local/debian\r\nSuites: bookworm\r\n  \t \r\nTypes: deb\r\nURIs: https://corp.local/debian\r\nSuites: bookworm\r\n";
        assert_eq!(
            parse_source_file(crlf),
            vec!["https://corp.local/debian bookworm"]
        );

        // 3. Proxy env case mirroring populates lowercase for apt-get and uppercase for others.
        let mut env = BTreeMap::new();
        env.insert("HTTP_PROXY".to_owned(), "http://proxy.corp:8080".to_owned());
        env.insert("no_proxy".to_owned(), "localhost,.corp".to_owned());
        mirror_proxy_env_cases(&mut env);
        assert_eq!(
            env.get("http_proxy").map(String::as_str),
            Some("http://proxy.corp:8080")
        );
        assert_eq!(
            env.get("NO_PROXY").map(String::as_str),
            Some("localhost,.corp")
        );

        // 4. copy_dir_contents preserves source mtime so apt-get update never sends false 304.
        let src_dir = tmp.path().join("lists-src");
        let dst_dir = tmp.path().join("lists-dst");
        fs::create_dir_all(&src_dir).unwrap();
        let src_file = src_dir.join("InRelease");
        fs::write(&src_file, "release").unwrap();
        let old_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::OpenOptions::new()
            .write(true)
            .open(&src_file)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        copy_dir_contents(&src_dir, &dst_dir).unwrap();
        let dst_mtime = fs::metadata(dst_dir.join("InRelease"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            dst_mtime.duration_since(UNIX_EPOCH).unwrap().as_secs(),
            1_700_000_000
        );

        // 5. Enterprise override-sources are included in image_sources (never pinned to -1)
        //    and excluded from capture_sources duplication.
        let sys_root = tmp.path().join("sys");
        let inst_root = tmp.path().join("var-lib-botseat");
        fs::create_dir_all(sys_root.join("usr/share/botseat")).unwrap();
        fs::create_dir_all(sys_root.join("etc/apt/sources.list.d")).unwrap();
        fs::write(sys_root.join("usr/share/botseat/apt-baseline"), "bash\n").unwrap();
        fs::write(sys_root.join("usr/share/botseat/apt-sources-baseline"), "").unwrap();

        let paths = InstallsPaths::new(&inst_root);
        let ov_file = paths
            .override_sources
            .join("etc/apt/sources.list.d/corp.sources");
        fs::create_dir_all(ov_file.parent().unwrap()).unwrap();
        let corp_body = "Types: deb\nURIs: https://nexus.corp.local/debian\nSuites: bookworm\nComponents: main\n";
        fs::write(&ov_file, corp_body).unwrap();
        fs::write(
            sys_root.join("etc/apt/sources.list.d/corp.sources"),
            corp_body,
        )
        .unwrap();

        let runner = MockRunner::new(|_, _| CommandResult {
            code: Some(1),
            output: String::new(),
        });
        let ctx = AptContext {
            paths,
            image: ImageFiles::new(&sys_root),
            extended_states: tmp.path().join("ext"),
            sys_root: sys_root.clone(),
            source_locations: vec!["/etc/apt/sources.list.d".to_owned()],
            archive_cap_bytes: APT_CACHE_LIMIT_BYTES,
            runner: &runner,
        };

        let own = read_image_sources(&ctx);
        assert!(own.contains("https://nexus.corp.local/debian bookworm"));
        assert!(pin_image_packages(&ctx).unwrap().is_empty());
        capture_sources(&ctx, true).unwrap();
        assert!(
            !ctx.paths
                .sources
                .join("etc/apt/sources.list.d/corp.sources")
                .exists()
        );
    }
}

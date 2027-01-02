//! Worker-host DingTalk Workspace (`dws`) runtime (`Spec 010.3`).
//!
//! Runs completely on the BotSeat Worker (`botseat-daemon` / `botseat-server`) host in pure Rust
//! with ZERO dependency on `botseat-computer`, `bash`, `curl`, `tar`, or `sha256sum`:
//! - Persists the managed `dws` binary and Linux DWS config/keychain state under the Worker's
//!   persistent `state_dir` (e.g. `/data/plugin-state/dingtalk-workspace`).
//! - On musl/Alpine Linux Worker containers (such as `alpine:3.21`), automatically bootstraps the
//!   SHA-256-verified Debian `libc6` dynamic loader (~3.5 MB) on demand inside `state_dir` and
//!   executes `dws` via `<ld-linux> --library-path <glibc_dir> <dws>`.
//! - Credentials and DWS execution stay strictly on the Worker host; only official browser
//!   authorization challenges and sanitized status/prompt snapshots cross the API.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use botseat_core::sha256_hex;
use flate2::read::GzDecoder;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tracing::warn;
use url::Url;
use uuid::Uuid;

use crate::connectors::whatsapp::release::{
    ensure_bundled_glibc_in, existing_bundled_glibc_in, needs_bundled_glibc,
};

pub const DINGTALK_CLI_ACCESS_DOC_URL: &str = "https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli#admin-enable-cli-access-for-your-organization";
pub const PINNED_DWS_VERSION: &str = "v1.0.68";
const DEFAULT_RELEASE_BASE_URL: &str =
    "https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli/releases/download";

const MAX_OUTPUT_BYTES: usize = 512 * 1024;
/// Cache healthy DWS account status for 10 minutes; explicit `?force=1` bypasses this cache.
const STATUS_CACHE_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Keep transient error/unknown status cached briefly so repeated opens do not hammer failing calls.
const ERROR_STATUS_CACHE_WINDOW: Duration = Duration::from_secs(30);
/// Cache GitHub update checks separately for 6 hours so normal status refreshes stay fast.
const UPDATE_CHECK_CACHE_WINDOW: Duration = Duration::from_secs(6 * 60 * 60);
const STATUS_CACHE_FILE_NAME: &str = "status-cache.json";
const VERSION_MARKER_FILE_NAME: &str = ".botseat-dws-version";
const DEFAULT_CMD_TIMEOUT: Duration = Duration::from_secs(60);
const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const INSTALL_OR_UPGRADE_TIMEOUT: Duration = Duration::from_secs(8 * 60);
const AUTHENTICATE_TIMEOUT: Duration = Duration::from_secs(26 * 60);

static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap());
static URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https://[^\s<>"'\x1b]+"#).unwrap());
static USER_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z0-9]{4}-[A-Z0-9]{4}$").unwrap());
static PROMPT_END_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Enter a number between \d+ and \d+:\s*$").unwrap());
static PROMPT_OPTION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(\d+)\.\s*(✓\s*)?(.+?)\s*$").unwrap());
static VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"dws version (v[^\s]+)").unwrap());
static SEMVER_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^v[0-9]+\.[0-9]+\.[0-9]+$").unwrap());
static JSON_MSG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""message"\s*:\s*("(?:[^"\\]|\\.)*")"#).unwrap());
static ANY_URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://\S+").unwrap());
static CRED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(?:access[_ -]?token|refresh[_ -]?token|bearer|app[_ -]?secret|client[_ -]?secret|device[_ -]?code)(?:"?\s*[:=]\s*"?|\s+)([^\s,"'}]+)"#,
    )
    .unwrap()
});
static CLI_DENIED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)当前组织未授权您通过 CLI 访问个人数据|暂无 CLI 数据访问权限|this organization has not enabled CLI access|organization hasn't enabled CLI access|cli_not_enabled|user_forbidden|user_not_allowed").unwrap()
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DwsPlatformAsset {
    pub platform_key: &'static str,
    pub archive_name: &'static str,
    pub pinned_sha256: &'static str,
    pub binary_name: &'static str,
}

impl DwsPlatformAsset {
    fn is_zip(self) -> bool {
        self.archive_name.ends_with(".zip")
    }
}

const DWS_DARWIN_ARM64: DwsPlatformAsset = DwsPlatformAsset {
    platform_key: "darwin-arm64",
    archive_name: "dws-darwin-arm64.tar.gz",
    pinned_sha256: "f517d980bdaf18bfc8b1ae92707419d8ddcbb876b4565bbf7ef235d7db79a0fb",
    binary_name: "dws",
};

const DWS_DARWIN_X64: DwsPlatformAsset = DwsPlatformAsset {
    platform_key: "darwin-x64",
    archive_name: "dws-darwin-amd64.tar.gz",
    pinned_sha256: "92e49a50147d2295c129962db709ed906b88294d5975b963203eb5f72fd78c75",
    binary_name: "dws",
};

const DWS_LINUX_ARM64: DwsPlatformAsset = DwsPlatformAsset {
    platform_key: "linux-arm64",
    archive_name: "dws-linux-arm64.tar.gz",
    pinned_sha256: "bdcc2eb51d7c5d29f0dd88a527eab2d54bb3c09f042c721c0adfb5dd641f7556",
    binary_name: "dws",
};

const DWS_LINUX_X64: DwsPlatformAsset = DwsPlatformAsset {
    platform_key: "linux-x64",
    archive_name: "dws-linux-amd64.tar.gz",
    pinned_sha256: "45be0f60c75a95d1287727ea0bfb8b2257a193106d9b008808813ce2ff167645",
    binary_name: "dws",
};

const DWS_WINDOWS_X64: DwsPlatformAsset = DwsPlatformAsset {
    platform_key: "windows-x64",
    archive_name: "dws-windows-amd64.zip",
    pinned_sha256: "70c1bbea9986820ae8cee492f95d5af8c3875b62efdbeb0afa92a0ca23cdafbb",
    binary_name: "dws.exe",
};

const DWS_WINDOWS_ARM64: DwsPlatformAsset = DwsPlatformAsset {
    platform_key: "windows-arm64",
    archive_name: "dws-windows-arm64.zip",
    pinned_sha256: "f3912fe2b163c88881d351ca296cece4855a145af34d46440920078887906265",
    binary_name: "dws.exe",
};

pub(crate) fn dws_platform_asset_for(os: &str, arch: &str) -> Result<DwsPlatformAsset, String> {
    match (os, arch) {
        ("macos", "aarch64") => Ok(DWS_DARWIN_ARM64),
        ("macos", "x86_64") => Ok(DWS_DARWIN_X64),
        ("linux", "aarch64") => Ok(DWS_LINUX_ARM64),
        ("linux", "x86_64") => Ok(DWS_LINUX_X64),
        ("windows", "x86_64") => Ok(DWS_WINDOWS_X64),
        ("windows", "aarch64") => Ok(DWS_WINDOWS_ARM64),
        _ => Err(format!(
            "Unsupported worker host platform ({os}/{arch}); DWS supports macOS, Linux, and Windows on arm64/x86_64."
        )),
    }
}

fn current_dws_platform_asset() -> Result<DwsPlatformAsset, String> {
    dws_platform_asset_for(std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DwsLaunchSpec {
    program: PathBuf,
    prefix_args: Vec<String>,
    binary_path: PathBuf,
}

impl DwsLaunchSpec {
    fn direct(binary_path: PathBuf) -> Self {
        Self {
            program: binary_path.clone(),
            prefix_args: Vec::new(),
            binary_path,
        }
    }

    fn via_glibc_loader(ld_linux: PathBuf, lib_dir: PathBuf, binary_path: PathBuf) -> Self {
        Self {
            program: ld_linux,
            prefix_args: vec![
                "--library-path".to_owned(),
                lib_dir.display().to_string(),
                binary_path.display().to_string(),
            ],
            binary_path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkAccount {
    pub user_name: String,
    pub corp_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkAuthorization {
    pub url: String,
    pub user_code: String,
    /// `"device"` or `"pat"`
    pub stage: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkPromptOption {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkPrompt {
    pub id: String,
    /// `"scope"` or `"domains"`
    pub kind: String,
    pub options: Vec<DingTalkPromptOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkOrganizationAccess {
    pub code: String,
    pub documentation_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkOperation {
    pub id: String,
    /// `"install"` | `"upgrade"` | `"authenticate"`
    pub kind: String,
    /// `"running"` | `"succeeded"` | `"failed"` | `"cancelled"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<DingTalkAuthorization>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<DingTalkPrompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_access: Option<DingTalkOrganizationAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkStatus {
    pub computer: String,
    pub installed: bool,
    pub version: Option<String>,
    /// `"connected"` | `"disconnected"` | `"unknown"`
    pub connection: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    /// `"current"` | `"available"` | `"unavailable"`
    pub update_check: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<DingTalkAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<DingTalkOperation>,
}

impl Default for DingTalkStatus {
    fn default() -> Self {
        Self {
            computer: "worker".to_owned(),
            installed: false,
            version: None,
            connection: "unknown".to_owned(),
            latest_version: None,
            update_available: false,
            update_check: "unavailable".to_owned(),
            account: None,
            error: None,
            update_error: None,
            operation: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkActionInput {
    pub action: String,
    #[serde(default)]
    pub operation_id: Option<String>,
    #[serde(default)]
    pub prompt_id: Option<String>,
    #[serde(default)]
    pub values: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCheckResult {
    pub latest_version: String,
    pub update_available: bool,
    pub update_check: String,
}

pub fn strip_ansi(text: &str) -> String {
    ANSI_RE.replace_all(text, "").into_owned()
}

pub fn json_output(output: &str) -> Option<serde_json::Map<String, Value>> {
    let start = output.find('{')?;
    let end = output.rfind('}')?;
    if end <= start {
        return None;
    }
    let val: Value = serde_json::from_str(&output[start..=end]).ok()?;
    val.as_object().cloned()
}

/// Extract official DingTalk device/PAT browser challenge URL and userCode.
/// Raw CLI output and credentials never leave the Worker host.
pub fn authorization_from_output(output: &str) -> Option<DingTalkAuthorization> {
    let mut result = None;
    for m in URL_RE.find_iter(output) {
        let Ok(url) = Url::parse(m.as_str()) else {
            continue;
        };
        if !url.username().is_empty() || url.port().is_some() {
            continue;
        }
        let host = url.host_str().unwrap_or_default();
        let path = url.path();
        let is_device = (host == "login.dingtalk.com" || host == "login.dingtalk.io")
            && path == "/oauth2/device/verify.htm";
        let is_pat = host == "open-dev.dingtalk.com" && path == "/fe/old";
        if !is_device && !is_pat {
            continue;
        }
        let mut code = url
            .query_pairs()
            .find(|(k, _)| k == "user_code" || k == "userCode")
            .map(|(_, v)| v.into_owned());
        if code.is_none()
            && let Some(frag) = url.fragment()
            && let Some((_, frag_q)) = frag.split_once('?')
        {
            code = url::form_urlencoded::parse(frag_q.as_bytes())
                .find(|(k, _)| k == "userCode" || k == "user_code")
                .map(|(_, v)| v.into_owned());
        }
        let Some(code_str) = code else {
            continue;
        };
        if !USER_CODE_RE.is_match(&code_str) {
            continue;
        }
        result = Some(DingTalkAuthorization {
            url: url.as_str().to_owned(),
            user_code: code_str,
            stage: if is_device {
                "device".to_owned()
            } else {
                "pat".to_owned()
            },
        });
    }
    result
}

/// Parse interactive CLI menu (`Enter a number between X and Y:`) into a UI prompt.
pub fn prompt_from_output(output: &str) -> Option<DingTalkPrompt> {
    if !PROMPT_END_RE.is_match(output) {
        return None;
    }
    let mut by_value: BTreeMap<String, DingTalkPromptOption> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for line in output.split(['\r', '\n']) {
        if let Some(caps) = PROMPT_OPTION_RE.captures(line) {
            let val = caps[1].to_owned();
            if val == "0" {
                continue;
            }
            let selected = caps.get(2).is_some();
            let label = caps[3].trim().to_owned();
            if !by_value.contains_key(&val) {
                order.push(val.clone());
            }
            by_value.insert(
                val.clone(),
                DingTalkPromptOption {
                    value: val,
                    label,
                    selected,
                },
            );
        }
    }
    if by_value.is_empty() {
        return None;
    }
    let options = order
        .into_iter()
        .filter_map(|k| by_value.remove(&k))
        .collect();
    let kind = if output.contains("Confirm selection") {
        "domains".to_owned()
    } else {
        "scope".to_owned()
    };
    Some(DingTalkPrompt {
        id: Uuid::new_v4().to_string(),
        kind,
        options,
    })
}

pub fn is_dingtalk_cli_access_denied(output: &str) -> bool {
    CLI_DENIED_RE.is_match(output)
}

pub fn update_status_from_output(output: &str) -> Option<UpdateCheckResult> {
    let obj = json_output(output)?;
    let latest_version = obj.get("latest_version")?.as_str()?.to_owned();
    let needs_upgrade = obj.get("needs_upgrade")?.as_bool()?;
    Some(UpdateCheckResult {
        latest_version,
        update_available: needs_upgrade,
        update_check: if needs_upgrade {
            "available".to_owned()
        } else {
            "current".to_owned()
        },
    })
}

pub fn failure_message(output: &str) -> String {
    let clean = strip_ansi(output);
    let raw = if is_dingtalk_cli_access_denied(&clean) {
        "Your organization has not enabled CLI access to personal data.".to_owned()
    } else if let Some(caps) = JSON_MSG_RE.captures(&clean)
        && let Ok(parsed) = serde_json::from_str::<String>(&caps[1])
    {
        parsed
    } else if let Some(line) = clean
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('{') && !l.starts_with('}'))
    {
        line.to_owned()
    } else {
        "DWS could not complete the operation. Check the organization permissions and try again."
            .to_owned()
    };
    let no_urls = ANY_URL_RE.replace_all(&raw, "[authorization page]");
    let redacted = CRED_RE.replace_all(&no_urls, "[credential]");
    redacted.chars().take(1000).collect()
}

/// Parse a GitHub release `checksums.txt` (`<sha256>  <filename>`) and return the expected
/// 64-char hex digest for `target_archive`.
pub(crate) fn parse_checksum_for_asset(
    checksums_txt: &str,
    target_archive: &str,
) -> Option<String> {
    for line in checksums_txt.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name_raw) = parts.next() else {
            continue;
        };
        let name = name_raw.trim_start_matches('*').trim_start_matches("./");
        if name == target_archive && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Verify SHA-256 of a downloaded DWS release archive (`.tar.gz` or `.zip`) and extract
/// the executable bytes in pure Rust.
pub(crate) fn extract_verified_dws_binary(
    archive_bytes: &[u8],
    expected_sha256: &str,
    asset: DwsPlatformAsset,
) -> Result<Vec<u8>, String> {
    let actual = sha256_hex(archive_bytes);
    if actual != expected_sha256.to_ascii_lowercase() {
        return Err(format!(
            "SHA-256 verification failed for {} (expected {}, got {}).",
            asset.archive_name, expected_sha256, actual
        ));
    }
    if asset.is_zip() {
        extract_dws_from_zip(archive_bytes, asset.binary_name)
    } else {
        extract_dws_from_tar_gz(archive_bytes, asset.binary_name)
    }
}

fn extract_dws_from_tar_gz(archive_bytes: &[u8], binary_name: &str) -> Result<Vec<u8>, String> {
    let gz = GzDecoder::new(archive_bytes);
    let mut tar = tar::Archive::new(gz);
    for entry_res in tar
        .entries()
        .map_err(|e| format!("Invalid DWS tar.gz archive: {e}"))?
    {
        let mut entry = entry_res.map_err(|e| format!("Invalid DWS tar entry: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| format!("Bad DWS archive entry path: {e}"))?;
        if path.file_name().and_then(|n| n.to_str()) == Some(binary_name) {
            let mut out = Vec::new();
            entry
                .read_to_end(&mut out)
                .map_err(|e| format!("Failed reading '{binary_name}' from archive: {e}"))?;
            return Ok(out);
        }
    }
    Err(format!(
        "DWS release archive did not contain a '{binary_name}' executable."
    ))
}

fn extract_dws_from_zip(archive_bytes: &[u8], binary_name: &str) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive_bytes))
        .map_err(|e| format!("Invalid DWS zip archive: {e}"))?;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("Invalid DWS zip entry: {e}"))?;
        if !entry.is_file() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|e| format!("Invalid DWS zip entry name: {e}"))?
            .replace('\\', "/");
        if name.rsplit('/').next() == Some(binary_name) {
            let mut out = Vec::new();
            entry
                .read_to_end(&mut out)
                .map_err(|e| format!("Failed reading '{binary_name}' from zip: {e}"))?;
            return Ok(out);
        }
    }
    Err(format!(
        "DWS release zip archive did not contain a '{binary_name}' executable."
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusCacheFile {
    status: DingTalkStatus,
    checked_at_epoch_secs: u64,
    #[serde(default)]
    update_checked_at_epoch_secs: Option<u64>,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn instant_from_epoch_secs(epoch_secs: u64) -> Option<Instant> {
    let age = now_epoch_secs().saturating_sub(epoch_secs);
    Instant::now().checked_sub(Duration::from_secs(age))
}

struct RuntimeInner {
    state: DingTalkStatus,
    operation: Option<DingTalkOperation>,
    cancel_tx: Option<watch::Sender<bool>>,
    stdin_tx: Option<mpsc::UnboundedSender<String>>,
    pending_values: VecDeque<String>,
    prompt_text: String,
    auth_output: String,
    checked_at: Option<Instant>,
    checked_at_epoch_secs: Option<u64>,
    update_checked_at: Option<Instant>,
    update_checked_at_epoch_secs: Option<u64>,
    has_cached_state: bool,
    background_refreshing: bool,
}

impl RuntimeInner {
    fn new() -> Self {
        Self {
            state: DingTalkStatus::default(),
            operation: None,
            cancel_tx: None,
            stdin_tx: None,
            pending_values: VecDeque::new(),
            prompt_text: String::new(),
            auth_output: String::new(),
            checked_at: None,
            checked_at_epoch_secs: None,
            update_checked_at: None,
            update_checked_at_epoch_secs: None,
            has_cached_state: false,
            background_refreshing: false,
        }
    }

    fn from_cache_file(cache: StatusCacheFile) -> Self {
        let mut inner = Self::new();
        let mut status = cache.status;
        status.computer = "worker".to_owned();
        status.operation = None;
        inner.state = status;
        inner.checked_at_epoch_secs = Some(cache.checked_at_epoch_secs);
        inner.checked_at = instant_from_epoch_secs(cache.checked_at_epoch_secs);
        inner.update_checked_at_epoch_secs = cache.update_checked_at_epoch_secs;
        inner.update_checked_at = cache
            .update_checked_at_epoch_secs
            .and_then(instant_from_epoch_secs);
        inner.has_cached_state = true;
        inner
    }

    fn is_cache_fresh(&self) -> bool {
        let Some(checked_at) = self.checked_at else {
            return false;
        };
        let ttl = if self.state.connection == "unknown" || self.state.error.is_some() {
            ERROR_STATUS_CACHE_WINDOW
        } else {
            STATUS_CACHE_WINDOW
        };
        checked_at.elapsed() < ttl
    }

    fn snapshot(&self) -> DingTalkStatus {
        let mut s = self.state.clone();
        s.operation = self.operation.clone();
        s
    }
}

/// Manages `dws` CLI installation, read-only status checks, upgrades, interactive device-flow
/// authentication, and direct `dws` command execution on the Worker host in pure Rust
/// without requiring a `computer` container or `bash`.
#[derive(Clone)]
pub struct DingTalkRuntime {
    state_dir: PathBuf,
    release_base_url: String,
    pinned_sha256_override: Option<String>,
    legacy_home_fallback: bool,
    inner: Arc<Mutex<RuntimeInner>>,
    inspect_lock: Arc<tokio::sync::Mutex<()>>,
}

impl DingTalkRuntime {
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        let state_dir = state_dir.into();
        let cache_path = state_dir.join(STATUS_CACHE_FILE_NAME);
        let initial = std::fs::read_to_string(&cache_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<StatusCacheFile>(&raw).ok())
            .map(RuntimeInner::from_cache_file)
            .unwrap_or_else(RuntimeInner::new);
        Self {
            state_dir,
            release_base_url: DEFAULT_RELEASE_BASE_URL.to_owned(),
            pinned_sha256_override: None,
            legacy_home_fallback: false,
            inner: Arc::new(Mutex::new(initial)),
            inspect_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Allow reusing an already-installed legacy binary under `$HOME/.local/share/botseat/dws/v1.0.68`
    /// when no binary exists inside `state_dir/cli/v1.0.68` yet (preserves existing local macOS/Linux
    /// installations on upgrade). Disabled by default so isolated tests never read `$HOME`.
    pub fn with_legacy_home_fallback(mut self, enabled: bool) -> Self {
        self.legacy_home_fallback = enabled;
        self
    }

    #[cfg(test)]
    fn with_test_release_source(
        mut self,
        release_base_url: impl Into<String>,
        pinned_sha256_override: impl Into<String>,
    ) -> Self {
        self.release_base_url = release_base_url.into();
        self.pinned_sha256_override = Some(pinned_sha256_override.into());
        self
    }

    /// Return the last cached DWS status snapshot without spawning any subprocesses.
    pub fn cached_status(&self) -> Option<DingTalkStatus> {
        let guard = self.inner.lock().expect("dingtalk inner");
        guard.has_cached_state.then(|| guard.snapshot())
    }

    /// Clear in-memory and on-disk status cache (for example after `dws auth logout`).
    pub fn invalidate_cache(&self) {
        {
            let mut guard = self.inner.lock().expect("dingtalk inner");
            guard.checked_at = None;
            guard.checked_at_epoch_secs = None;
            guard.has_cached_state = false;
            guard.state = DingTalkStatus::default();
        }
        let _ = std::fs::remove_file(self.state_dir.join(STATUS_CACHE_FILE_NAME));
    }

    async fn persist_cache(&self, cache: StatusCacheFile) {
        let path = self.state_dir.join(STATUS_CACHE_FILE_NAME);
        let tmp_path = self.state_dir.join(format!(
            ".{STATUS_CACHE_FILE_NAME}.{}.tmp",
            Uuid::new_v4().simple()
        ));
        let Ok(payload) = serde_json::to_vec(&cache) else {
            return;
        };
        if tokio::fs::create_dir_all(&self.state_dir).await.is_err() {
            return;
        }
        if tokio::fs::write(&tmp_path, payload).await.is_ok()
            && tokio::fs::rename(&tmp_path, &path).await.is_err()
        {
            let _ = tokio::fs::remove_file(&tmp_path).await;
        }
    }

    /// Resolve the directory holding the managed `dws` binary on the Worker host.
    /// Precedence:
    /// 1. Explicit `BOTSEAT_DWS_CLI_DIR` env var (must be absolute).
    /// 2. `<state_dir>/cli/v1.0.68` if a binary is already installed there.
    /// 3. Existing legacy `$HOME/.local/share/botseat/dws/v1.0.68` binary when `legacy_home_fallback`
    ///    is enabled (keeps pre-existing local installs working without re-downloading).
    /// 4. Default persistent Worker path `<state_dir>/cli/v1.0.68`.
    fn resolve_cli_dir(&self, binary_name: &str) -> Result<PathBuf, String> {
        if let Ok(explicit) = std::env::var("BOTSEAT_DWS_CLI_DIR") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if !path.is_absolute() {
                    return Err("BOTSEAT_DWS_CLI_DIR requires an absolute path.".to_owned());
                }
                return Ok(path);
            }
        }

        let managed = self.state_dir.join("cli").join(PINNED_DWS_VERSION);
        if managed.join(binary_name).is_file() {
            return Ok(managed);
        }

        if self.legacy_home_fallback
            && let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
        {
            let legacy = PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("botseat")
                .join("dws")
                .join(PINNED_DWS_VERSION);
            if legacy.join(binary_name).is_file() {
                return Ok(legacy);
            }
        }

        Ok(managed)
    }

    /// Resolve persistent DWS config & keychain directories for Linux Worker hosts so credentials
    /// stay on the persistent `/data` volume rather than an ephemeral container `/root`.
    fn resolve_linux_dws_env(&self) -> Vec<(&'static str, PathBuf)> {
        if !cfg!(target_os = "linux") {
            return Vec::new();
        }
        let mut envs = Vec::new();
        let has_legacy_home_cfg = self.legacy_home_fallback
            && std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .is_some_and(|h| PathBuf::from(h).join(".config").join("dws").is_dir())
            && !self.state_dir.join("config").is_dir();
        if has_legacy_home_cfg {
            return envs;
        }
        if std::env::var_os("DWS_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            let cfg_dir = self.state_dir.join("config");
            let _ = std::fs::create_dir_all(&cfg_dir);
            set_mode_0700(&cfg_dir);
            envs.push(("DWS_CONFIG_DIR", cfg_dir));
        }
        if std::env::var_os("DWS_KEYCHAIN_DIR")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            let kc_dir = self.state_dir.join("keychain");
            let _ = std::fs::create_dir_all(&kc_dir);
            set_mode_0700(&kc_dir);
            envs.push(("DWS_KEYCHAIN_DIR", kc_dir));
        }
        envs
    }

    /// Build the launch specification for executing `binary_path` on the current Worker host.
    /// On musl Linux (e.g. `alpine:3.21`), wraps glibc-linked ELF binaries (`PT_INTERP` containing
    /// `ld-linux`) through the SHA-256-verified bundled Debian `libc6` dynamic loader stored under
    /// `<state_dir>/glibc-<platform>/`. Static and musl-linked binaries execute directly.
    async fn resolve_launch_spec(
        &self,
        asset: DwsPlatformAsset,
        binary_path: PathBuf,
        cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<DwsLaunchSpec, String> {
        if !needs_bundled_glibc(asset.platform_key) || !elf_requires_glibc_loader(&binary_path) {
            return Ok(DwsLaunchSpec::direct(binary_path));
        }
        if let Some((ld_linux, lib_dir)) =
            existing_bundled_glibc_in(&self.state_dir, asset.platform_key)
        {
            return Ok(DwsLaunchSpec::via_glibc_loader(
                ld_linux,
                lib_dir,
                binary_path,
            ));
        }
        let res = match cancel_rx {
            Some(rx) => {
                if *rx.borrow() {
                    return Err("Operation cancelled.".to_owned());
                }
                let fut = ensure_bundled_glibc_in(&self.state_dir, asset.platform_key);
                tokio::pin!(fut);
                tokio::select! {
                    r = &mut fut => r,
                    _ = rx.changed() => {
                        if *rx.borrow() {
                            return Err("Operation cancelled.".to_owned());
                        }
                        fut.await
                    }
                }
            }
            None => ensure_bundled_glibc_in(&self.state_dir, asset.platform_key).await,
        };
        let (ld_linux, lib_dir) = res.map_err(|e| {
            format!(
                "Failed preparing glibc runtime for DWS on worker host: {}",
                e.message()
            )
        })?;
        Ok(DwsLaunchSpec::via_glibc_loader(
            ld_linux,
            lib_dir,
            binary_path,
        ))
    }

    /// Check whether the managed `dws` binary is installed on the Worker host.
    /// Returns `Ok(None)` when missing (clean `disconnected` state), or `Ok(Some(launch_spec))`
    /// when present and ready to invoke.
    async fn find_installed_launch_spec(
        &self,
        cancel_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<Option<(DwsPlatformAsset, DwsLaunchSpec)>, String> {
        let asset = current_dws_platform_asset()?;
        let cli_dir = self.resolve_cli_dir(asset.binary_name)?;
        let bin_path = cli_dir.join(asset.binary_name);
        if !bin_path.exists() {
            return Ok(None);
        }
        if !bin_path.is_file() {
            return Err(format!(
                "Managed DWS path exists but is not a regular file: {}",
                bin_path.display()
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(&bin_path)
                .map_err(|e| format!("Failed inspecting DWS binary: {e}"))?;
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(format!(
                    "Managed DWS binary is not executable: {}",
                    bin_path.display()
                ));
            }
        }
        let launch = self.resolve_launch_spec(asset, bin_path, cancel_rx).await?;
        Ok(Some((asset, launch)))
    }

    pub async fn status(&self, force: bool) -> DingTalkStatus {
        {
            let guard = self.inner.lock().expect("dingtalk inner");
            if !force
                && (guard
                    .operation
                    .as_ref()
                    .is_some_and(|op| op.status == "running")
                    || guard.is_cache_fresh())
            {
                return guard.snapshot();
            }
        }

        // Stale-while-revalidate: when a non-forced check has a previously cached status
        // (for example loaded from disk after restart or older than STATUS_CACHE_WINDOW),
        // return the cached snapshot immediately and refresh once in the background.
        if !force {
            let stale_snapshot = {
                let mut guard = self.inner.lock().expect("dingtalk inner");
                if guard.has_cached_state && !guard.is_cache_fresh() {
                    let should_spawn = !guard.background_refreshing;
                    if should_spawn {
                        guard.background_refreshing = true;
                    }
                    Some((guard.snapshot(), should_spawn))
                } else {
                    None
                }
            };
            if let Some((snapshot, should_spawn)) = stale_snapshot {
                if should_spawn {
                    let runtime = self.clone();
                    tokio::spawn(async move {
                        let _guard = runtime.inspect_lock.lock().await;
                        let needs_refresh = {
                            let inner = runtime.inner.lock().expect("dingtalk inner");
                            !inner.is_cache_fresh()
                                && inner
                                    .operation
                                    .as_ref()
                                    .is_none_or(|op| op.status != "running")
                        };
                        if needs_refresh {
                            let _ = runtime.inspect(false).await;
                        }
                        let mut inner = runtime.inner.lock().expect("dingtalk inner");
                        inner.background_refreshing = false;
                    });
                }
                return snapshot;
            }
        }

        let _inspect_guard = self.inspect_lock.lock().await;
        if !force {
            let guard = self.inner.lock().expect("dingtalk inner");
            if guard
                .operation
                .as_ref()
                .is_some_and(|op| op.status == "running")
                || guard.is_cache_fresh()
            {
                return guard.snapshot();
            }
        }
        self.inspect(force).await
    }

    async fn inspect(&self, force: bool) -> DingTalkStatus {
        let cached_update = if !force {
            let guard = self.inner.lock().expect("dingtalk inner");
            if guard
                .update_checked_at
                .is_some_and(|t| t.elapsed() < UPDATE_CHECK_CACHE_WINDOW)
                && guard.state.installed
            {
                Some((
                    guard.state.version.clone(),
                    guard.state.latest_version.clone(),
                    guard.state.update_available,
                    guard.state.update_check.clone(),
                    guard.state.update_error.clone(),
                ))
            } else {
                None
            }
        } else {
            None
        };

        let mut update_checked_now = false;
        let next_state = match self.find_installed_launch_spec(None).await {
            Ok(None) => DingTalkStatus {
                connection: "disconnected".to_owned(),
                ..DingTalkStatus::default()
            },
            Ok(Some((_asset, launch))) => {
                let linux_env = self.resolve_linux_dws_env();
                let need_update_check = cached_update.is_none();
                let (ver, auth, upd_opt) = if need_update_check {
                    update_checked_now = true;
                    let (ver, auth, upd) = tokio::join!(
                        run_dws(
                            &launch,
                            &["--version"],
                            &linux_env,
                            true,
                            DEFAULT_CMD_TIMEOUT,
                        ),
                        run_dws(
                            &launch,
                            &["auth", "status", "--readonly", "--format", "json"],
                            &linux_env,
                            true,
                            DEFAULT_CMD_TIMEOUT,
                        ),
                        run_dws(
                            &launch,
                            &["upgrade", "--check", "--format", "json"],
                            &linux_env,
                            false,
                            UPDATE_CHECK_TIMEOUT,
                        )
                    );
                    (ver, auth, Some(upd))
                } else {
                    let (ver, auth) = tokio::join!(
                        run_dws(
                            &launch,
                            &["--version"],
                            &linux_env,
                            true,
                            DEFAULT_CMD_TIMEOUT,
                        ),
                        run_dws(
                            &launch,
                            &["auth", "status", "--readonly", "--format", "json"],
                            &linux_env,
                            true,
                            DEFAULT_CMD_TIMEOUT,
                        )
                    );
                    (ver, auth, None)
                };

                let version_res = ver.and_then(|r| {
                    if r.code != Some(0) {
                        return Err(failure_message(&format!("{}{}", r.stdout, r.stderr)));
                    }
                    VERSION_RE
                        .captures(&r.stdout)
                        .and_then(|c| c.get(1))
                        .map(|m| m.as_str().to_owned())
                        .ok_or_else(|| {
                            "The managed DWS binary on the worker host returned an unrecognized version."
                                .to_owned()
                        })
                });

                match version_res {
                    Err(ver_err) => {
                        warn!(
                            error = %ver_err,
                            binary = %launch.binary_path.display(),
                            "Managed DWS binary verification failed on worker host"
                        );
                        DingTalkStatus {
                            connection: "unknown".to_owned(),
                            error: Some(format!(
                                "Could not verify DWS on the worker host: {ver_err}"
                            )),
                            ..DingTalkStatus::default()
                        }
                    }
                    Ok(version_str) => {
                        let (auth_code, auth_out, auth_err) = match auth {
                            Ok(r) => (r.code, r.stdout, r.stderr),
                            Err(e) => (Some(1), String::new(), e),
                        };
                        let auth_json = if auth_code == Some(0) {
                            json_output(&auth_out)
                        } else {
                            None
                        };
                        let connected = auth_json.as_ref().is_some_and(|d| {
                            d.get("authenticated").and_then(Value::as_bool) == Some(true)
                                && (d.get("token_valid").and_then(Value::as_bool) == Some(true)
                                    || d.get("refresh_token_valid").and_then(Value::as_bool)
                                        == Some(true))
                        });
                        let connection = if connected {
                            "connected".to_owned()
                        } else if auth_json
                            .as_ref()
                            .and_then(|d| d.get("authenticated"))
                            .and_then(Value::as_bool)
                            == Some(false)
                        {
                            "disconnected".to_owned()
                        } else {
                            "unknown".to_owned()
                        };
                        let account = if connected {
                            auth_json.as_ref().map(|d| DingTalkAccount {
                                user_name: d
                                    .get("user_name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                corp_name: d
                                    .get("corp_name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                            })
                        } else {
                            None
                        };

                        let version_opt = Some(version_str);
                        let (latest_version, update_available, update_check, update_error) =
                            if let Some(upd) = upd_opt {
                                let (upd_code, upd_stdout) = match upd {
                                    Ok(r) => (r.code, r.stdout),
                                    Err(_) => (Some(1), String::new()),
                                };
                                let upd_status = if upd_code == Some(0) {
                                    update_status_from_output(&upd_stdout)
                                } else {
                                    None
                                };
                                (
                                    upd_status.as_ref().map(|u| u.latest_version.clone()),
                                    upd_status.as_ref().is_some_and(|u| u.update_available),
                                    upd_status
                                        .as_ref()
                                        .map(|u| u.update_check.clone())
                                        .unwrap_or_else(|| "unavailable".to_owned()),
                                    if upd_status.is_none() && upd_code != Some(0) {
                                        Some("Could not check for a newer DWS version.".to_owned())
                                    } else {
                                        None
                                    },
                                )
                            } else if let Some((
                                prev_ver,
                                prev_latest,
                                prev_avail,
                                prev_check,
                                prev_err,
                            )) = cached_update
                                && prev_ver == version_opt
                            {
                                (prev_latest, prev_avail, prev_check, prev_err)
                            } else {
                                update_checked_now = true;
                                let upd = run_dws(
                                    &launch,
                                    &["upgrade", "--check", "--format", "json"],
                                    &linux_env,
                                    false,
                                    UPDATE_CHECK_TIMEOUT,
                                )
                                .await;
                                let (upd_code, upd_stdout) = match upd {
                                    Ok(r) => (r.code, r.stdout),
                                    Err(_) => (Some(1), String::new()),
                                };
                                let upd_status = if upd_code == Some(0) {
                                    update_status_from_output(&upd_stdout)
                                } else {
                                    None
                                };
                                (
                                    upd_status.as_ref().map(|u| u.latest_version.clone()),
                                    upd_status.as_ref().is_some_and(|u| u.update_available),
                                    upd_status
                                        .as_ref()
                                        .map(|u| u.update_check.clone())
                                        .unwrap_or_else(|| "unavailable".to_owned()),
                                    if upd_status.is_none() && upd_code != Some(0) {
                                        Some("Could not check for a newer DWS version.".to_owned())
                                    } else {
                                        None
                                    },
                                )
                            };

                        DingTalkStatus {
                            computer: "worker".to_owned(),
                            installed: true,
                            version: version_opt,
                            connection,
                            latest_version,
                            update_available,
                            update_check,
                            account,
                            error: if auth_code != Some(0) {
                                Some(failure_message(&format!("{auth_out}{auth_err}")))
                            } else {
                                None
                            },
                            update_error,
                            operation: None,
                        }
                    }
                }
            }
            Err(err) => {
                warn!(error = %err, "Failed reading DWS status on worker host");
                DingTalkStatus {
                    connection: "unknown".to_owned(),
                    error: Some(format!(
                        "Could not read DWS status on the worker host: {err}"
                    )),
                    ..DingTalkStatus::default()
                }
            }
        };

        let now_instant = Instant::now();
        let now_secs = now_epoch_secs();
        let (snapshot, cache_to_persist) = {
            let mut guard = self.inner.lock().expect("dingtalk inner");
            guard.state = next_state;
            guard.checked_at = Some(now_instant);
            guard.checked_at_epoch_secs = Some(now_secs);
            guard.has_cached_state = true;
            if update_checked_now {
                guard.update_checked_at = Some(now_instant);
                guard.update_checked_at_epoch_secs = Some(now_secs);
            }
            let persist = if guard.state.connection == "connected"
                || (guard.state.connection == "disconnected" && guard.state.error.is_none())
            {
                let mut persisted_status = guard.state.clone();
                persisted_status.operation = None;
                Some(StatusCacheFile {
                    status: persisted_status,
                    checked_at_epoch_secs: now_secs,
                    update_checked_at_epoch_secs: guard.update_checked_at_epoch_secs,
                })
            } else {
                None
            };
            (guard.snapshot(), persist)
        };
        if let Some(cache) = cache_to_persist {
            self.persist_cache(cache).await;
        }
        snapshot
    }

    pub async fn action(&self, input: DingTalkActionInput) -> Result<DingTalkStatus, String> {
        match input.action.as_str() {
            "cancel" => {
                let guard = self.inner.lock().expect("dingtalk inner");
                assert_running_operation(&guard, input.operation_id.as_deref())?;
                if let Some(ref tx) = guard.cancel_tx {
                    let _ = tx.send(true);
                }
                Ok(guard.snapshot())
            }
            "respond" => {
                let mut guard = self.inner.lock().expect("dingtalk inner");
                assert_running_operation(&guard, input.operation_id.as_deref())?;
                let prompt = guard
                    .operation
                    .as_ref()
                    .and_then(|op| op.prompt.clone())
                    .ok_or_else(|| {
                        "Choose the requested DingTalk authorization options.".to_owned()
                    })?;
                if input.prompt_id.as_deref() != Some(prompt.id.as_str()) {
                    return Err("Choose the requested DingTalk authorization options.".to_owned());
                }
                let raw_values = input.values.filter(|v| !v.is_empty()).ok_or_else(|| {
                    "Choose the requested DingTalk authorization options.".to_owned()
                })?;
                let mut dedup = Vec::new();
                let mut seen = BTreeSet::new();
                for v in raw_values {
                    if seen.insert(v.clone()) {
                        dedup.push(v);
                    }
                }
                if dedup
                    .iter()
                    .any(|v| !prompt.options.iter().any(|o| o.value == *v))
                    || (prompt.kind == "scope" && dedup.len() != 1)
                {
                    return Err("Invalid DingTalk authorization selection.".to_owned());
                }
                let mut pending = VecDeque::new();
                if prompt.kind == "scope" {
                    pending.extend(dedup);
                } else {
                    for opt in &prompt.options {
                        let desired = dedup.iter().any(|v| v == &opt.value);
                        if opt.selected != desired {
                            pending.push_back(opt.value.clone());
                        }
                    }
                    pending.push_back("0".to_owned());
                }
                guard.pending_values = pending;
                if let Some(ref mut op) = guard.operation {
                    op.prompt = None;
                }
                guard.prompt_text.clear();
                if let Some(next_val) = guard.pending_values.pop_front()
                    && let Some(ref tx) = guard.stdin_tx
                {
                    let _ = tx.send(format!("{next_val}\n"));
                }
                Ok(guard.snapshot())
            }
            "install" | "upgrade" | "authenticate" => {
                let kind = input.action.clone();
                let (op_id, cancel_rx, snapshot) = {
                    let mut guard = self.inner.lock().expect("dingtalk inner");
                    if guard
                        .operation
                        .as_ref()
                        .is_some_and(|op| op.status == "running")
                    {
                        return Ok(guard.snapshot());
                    }
                    let op_id = Uuid::new_v4().to_string();
                    let (cancel_tx, cancel_rx) = watch::channel(false);
                    guard.operation = Some(DingTalkOperation {
                        id: op_id.clone(),
                        kind: kind.clone(),
                        status: "running".to_owned(),
                        authorization: None,
                        prompt: None,
                        organization_access: None,
                        error: None,
                    });
                    guard.cancel_tx = Some(cancel_tx);
                    guard.stdin_tx = None;
                    guard.pending_values.clear();
                    guard.prompt_text.clear();
                    guard.auth_output.clear();
                    (op_id, cancel_rx, guard.snapshot())
                };

                let runtime = self.clone();
                tokio::spawn(async move {
                    runtime.run_operation(op_id, kind, cancel_rx).await;
                });
                Ok(snapshot)
            }
            _ => Err("Unknown DingTalk action.".to_owned()),
        }
    }

    async fn run_operation(
        &self,
        op_id: String,
        kind: String,
        mut cancel_rx: watch::Receiver<bool>,
    ) {
        let exec_res: Result<(), String> = async {
            if *cancel_rx.borrow() {
                return Err("Operation cancelled.".to_owned());
            }
            match kind.as_str() {
                "install" => self.install_dws(&mut cancel_rx).await?,
                "upgrade" => self.upgrade_dws(&mut cancel_rx).await?,
                "authenticate" => self.authenticate_dws(&op_id, &mut cancel_rx).await?,
                _ => return Err("Unknown DingTalk action.".to_owned()),
            }

            if *cancel_rx.borrow() {
                return Err("Operation cancelled.".to_owned());
            }

            let refreshed = self.status(true).await;
            if kind == "authenticate" && refreshed.connection != "connected" {
                return Err(
                    "DWS did not confirm a valid saved login. Please authenticate again."
                        .to_owned(),
                );
            }
            if !refreshed.installed || refreshed.version.is_none() {
                return Err(refreshed.error.unwrap_or_else(|| {
                    "DWS installation on the worker host could not be verified.".to_owned()
                }));
            }
            Ok(())
        }
        .await;

        let cancelled = *cancel_rx.borrow();
        let mut guard = self.inner.lock().expect("dingtalk inner");
        if let Some(ref mut op) = guard.operation
            && op.id == op_id
        {
            op.authorization = None;
            op.prompt = None;
            match exec_res {
                Ok(()) => {
                    op.status = "succeeded".to_owned();
                    op.error = None;
                }
                Err(err) => {
                    op.status = if cancelled {
                        "cancelled".to_owned()
                    } else {
                        "failed".to_owned()
                    };
                    op.error = Some(err);
                    guard.checked_at = None;
                }
            }
        }
        guard.cancel_tx = None;
        guard.stdin_tx = None;
        guard.pending_values.clear();
        guard.prompt_text.clear();
        guard.auth_output.clear();
    }

    async fn install_dws(&self, cancel_rx: &mut watch::Receiver<bool>) -> Result<(), String> {
        let asset = current_dws_platform_asset()?;
        let cli_dir = self.resolve_cli_dir(asset.binary_name)?;
        let bin_path = cli_dir.join(asset.binary_name);

        // If already installed and runnable, just ensure glibc loader (on musl) and return.
        if bin_path.is_file() {
            let launch = self
                .resolve_launch_spec(asset, bin_path.clone(), Some(cancel_rx))
                .await?;
            let linux_env = self.resolve_linux_dws_env();
            if let Ok(out) = run_dws(
                &launch,
                &["--version"],
                &linux_env,
                true,
                DEFAULT_CMD_TIMEOUT,
            )
            .await
                && out.code == Some(0)
                && VERSION_RE.is_match(&out.stdout)
            {
                return Ok(());
            }
        }

        let expected_sha = self
            .pinned_sha256_override
            .as_deref()
            .unwrap_or(asset.pinned_sha256);
        let url = format!(
            "{}/{}/{}",
            self.release_base_url.trim_end_matches('/'),
            PINNED_DWS_VERSION,
            asset.archive_name
        );

        let archive_bytes =
            download_bytes_cancellable(&url, INSTALL_OR_UPGRADE_TIMEOUT, cancel_rx).await?;
        let expected_sha_owned = expected_sha.to_owned();
        let exe_bytes = tokio::task::spawn_blocking(move || {
            extract_verified_dws_binary(&archive_bytes, &expected_sha_owned, asset)
        })
        .await
        .map_err(|e| format!("Failed unpacking DWS release archive: {e}"))??;

        if *cancel_rx.borrow() {
            return Err("Operation cancelled.".to_owned());
        }

        // Hold `inspect_lock` while mutating and verifying the managed binary so concurrent
        // `status(true)` checks cannot execute or lock the binary mid-install.
        let _mutation_guard = self.inspect_lock.lock().await;
        if *cancel_rx.borrow() {
            return Err("Operation cancelled.".to_owned());
        }

        write_binary_atomically(&cli_dir, &bin_path, &exe_bytes)?;

        // On musl/Alpine worker hosts, bootstrap the minimal Debian libc6 loader on demand.
        let launch = self
            .resolve_launch_spec(asset, bin_path, Some(cancel_rx))
            .await?;
        let linux_env = self.resolve_linux_dws_env();
        let ver = run_dws(
            &launch,
            &["--version"],
            &linux_env,
            true,
            DEFAULT_CMD_TIMEOUT,
        )
        .await?;
        if ver.code != Some(0) || !VERSION_RE.is_match(&ver.stdout) {
            return Err(format!(
                "Installed DWS binary failed version verification on worker host: {}",
                failure_message(&format!("{}{}", ver.stdout, ver.stderr))
            ));
        }

        write_version_marker(&cli_dir, PINNED_DWS_VERSION);
        Ok(())
    }

    async fn upgrade_dws(&self, cancel_rx: &mut watch::Receiver<bool>) -> Result<(), String> {
        let Some((asset, launch)) = self.find_installed_launch_spec(Some(cancel_rx)).await? else {
            return Err(
                "DWS is not installed on the worker host yet. Install DWS first.".to_owned(),
            );
        };
        let linux_env = self.resolve_linux_dws_env();

        let check = run_dws(
            &launch,
            &["upgrade", "--check", "--format", "json"],
            &linux_env,
            false,
            UPDATE_CHECK_TIMEOUT,
        )
        .await?;
        if check.code != Some(0) {
            return Err(failure_message(&format!(
                "{}{}",
                check.stdout, check.stderr
            )));
        }
        let Some(upd) = update_status_from_output(&check.stdout) else {
            return Err("Could not parse DWS update check output.".to_owned());
        };
        if !upd.update_available {
            return Ok(());
        }
        let target_tag = normalize_semver_tag(&upd.latest_version).ok_or_else(|| {
            format!(
                "Refusing to upgrade to invalid DWS version tag '{}'.",
                upd.latest_version
            )
        })?;

        let base = format!(
            "{}/{}",
            self.release_base_url.trim_end_matches('/'),
            target_tag
        );
        let checksums_bytes = download_bytes_cancellable(
            &format!("{base}/checksums.txt"),
            Duration::from_secs(60),
            cancel_rx,
        )
        .await?;
        let checksums_txt = String::from_utf8_lossy(&checksums_bytes);
        let expected_sha = parse_checksum_for_asset(&checksums_txt, asset.archive_name)
            .ok_or_else(|| {
                format!(
                    "Release {} checksums.txt does not contain an entry for {}.",
                    target_tag, asset.archive_name
                )
            })?;

        let archive_bytes = download_bytes_cancellable(
            &format!("{base}/{}", asset.archive_name),
            INSTALL_OR_UPGRADE_TIMEOUT,
            cancel_rx,
        )
        .await?;
        let exe_bytes = tokio::task::spawn_blocking(move || {
            extract_verified_dws_binary(&archive_bytes, &expected_sha, asset)
        })
        .await
        .map_err(|e| format!("Failed unpacking upgraded DWS archive: {e}"))??;

        if *cancel_rx.borrow() {
            return Err("Operation cancelled.".to_owned());
        }

        let cli_dir = launch
            .binary_path
            .parent()
            .ok_or_else(|| "Invalid managed DWS binary path.".to_owned())?
            .to_path_buf();
        let backup_path = cli_dir.join(format!(
            ".{}.bak.{}",
            asset.binary_name,
            Uuid::new_v4().simple()
        ));

        // Hold `inspect_lock` around backup, atomic swap, and post-upgrade verification so
        // concurrent status checks never observe or lock an unverified binary mid-upgrade.
        let _mutation_guard = self.inspect_lock.lock().await;
        if *cancel_rx.borrow() {
            return Err("Operation cancelled.".to_owned());
        }

        std::fs::copy(&launch.binary_path, &backup_path)
            .map_err(|e| format!("Failed backing up existing DWS binary before upgrade: {e}"))?;

        if let Err(err) = write_binary_atomically(&cli_dir, &launch.binary_path, &exe_bytes) {
            let _ = std::fs::remove_file(&backup_path);
            return Err(err);
        }

        // Re-resolve launch spec for the newly written binary (handles static/glibc transitions).
        let post_launch_res = self
            .resolve_launch_spec(asset, launch.binary_path.clone(), Some(cancel_rx))
            .await;
        let ver = match post_launch_res {
            Ok(post_launch) => {
                run_dws(
                    &post_launch,
                    &["--version"],
                    &linux_env,
                    true,
                    DEFAULT_CMD_TIMEOUT,
                )
                .await
            }
            Err(e) => Err(e),
        };
        let verified_ok = ver.as_ref().is_ok_and(|out| {
            out.code == Some(0)
                && VERSION_RE
                    .captures(&out.stdout)
                    .and_then(|c| c.get(1))
                    .is_some_and(|m| m.as_str() == target_tag)
        });
        if !verified_ok {
            let rollback_ok = std::fs::rename(&backup_path, &launch.binary_path).is_ok();
            let detail = match ver {
                Ok(out) => failure_message(&format!("{}{}", out.stdout, out.stderr)),
                Err(e) => e,
            };
            return Err(if rollback_ok {
                format!("Upgraded DWS binary failed verification and was rolled back: {detail}")
            } else {
                format!(
                    "Upgraded DWS binary failed verification and rollback failed (backup at {}): {detail}",
                    backup_path.display()
                )
            });
        }
        let _ = std::fs::remove_file(&backup_path);
        write_version_marker(&cli_dir, &target_tag);
        Ok(())
    }

    async fn authenticate_dws(
        &self,
        op_id: &str,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<(), String> {
        let Some((_asset, launch)) = self.find_installed_launch_spec(Some(cancel_rx)).await? else {
            return Err(
                "DWS is not installed on the worker host yet. Install DWS first.".to_owned(),
            );
        };
        let linux_env = self.resolve_linux_dws_env();

        let mut cmd = build_dws_command(
            &launch,
            &["auth", "login", "--device", "--no-browser"],
            &linux_env,
            true,
        );
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed spawning DWS process on worker host: {e}"))?;
        let child_pid = child.id();

        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        {
            let mut guard = self.inner.lock().expect("dingtalk inner");
            if guard.operation.as_ref().is_some_and(|op| op.id == op_id) {
                guard.stdin_tx = Some(stdin_tx);
            }
        }

        let stdin_task = tokio::spawn(async move {
            while let Some(line) = stdin_rx.recv().await {
                if let Some(ref mut s) = stdin {
                    if s.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = s.flush().await;
                }
            }
        });

        let (chunk_tx, mut chunk_rx) = mpsc::unbounded_channel::<(bool, String)>();
        let read_stream = |mut reader: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
                           is_err: bool,
                           tx: mpsc::UnboundedSender<(bool, String)>| {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                            if tx.send((is_err, text)).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
        };

        let _out_task = stdout.map(|s| read_stream(Box::new(s), false, chunk_tx.clone()));
        let _err_task = stderr.map(|s| read_stream(Box::new(s), true, chunk_tx.clone()));
        drop(chunk_tx);

        let mut full_out = String::new();
        let mut full_err = String::new();
        let deadline = tokio::time::sleep(AUTHENTICATE_TIMEOUT);
        tokio::pin!(deadline);

        let mut aborted_reason: Option<String> = None;
        let exit_code: Option<i32> = loop {
            tokio::select! {
                maybe_chunk = chunk_rx.recv() => {
                    match maybe_chunk {
                        Some((is_err, text)) => {
                            if is_err {
                                full_err.push_str(&text);
                            } else {
                                full_out.push_str(&text);
                            }
                            if full_out.len() + full_err.len() > MAX_OUTPUT_BYTES {
                                kill_process_group(child_pid, &mut child).await;
                                aborted_reason = Some("The DWS operation output exceeded limit.".to_owned());
                                break None;
                            }
                            self.handle_auth_chunk(op_id, &text);
                        }
                        None => {
                            let status = child.wait().await.ok();
                            break status.and_then(|s| s.code());
                        }
                    }
                }
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        kill_process_group(child_pid, &mut child).await;
                        aborted_reason = Some("Operation cancelled.".to_owned());
                        break None;
                    }
                }
                _ = &mut deadline => {
                    kill_process_group(child_pid, &mut child).await;
                    aborted_reason = Some("The DWS operation timed out.".to_owned());
                    break None;
                }
            }
        };
        stdin_task.abort();

        if let Some(reason) = aborted_reason {
            return Err(reason);
        }
        if exit_code != Some(0) {
            let combined = format!("{full_out}{full_err}");
            if is_dingtalk_cli_access_denied(&combined) {
                let mut guard = self.inner.lock().expect("dingtalk inner");
                if let Some(ref mut op) = guard.operation
                    && op.id == op_id
                {
                    op.organization_access = Some(DingTalkOrganizationAccess {
                        code: "cli_access_required".to_owned(),
                        documentation_url: DINGTALK_CLI_ACCESS_DOC_URL.to_owned(),
                    });
                }
            }
            return Err(failure_message(&combined));
        }
        Ok(())
    }

    fn handle_auth_chunk(&self, op_id: &str, text: &str) {
        let mut guard = self.inner.lock().expect("dingtalk inner");
        if guard.operation.as_ref().is_none_or(|op| op.id != op_id) {
            return;
        }
        guard.auth_output.push_str(text);
        let clean_auth = strip_ansi(&guard.auth_output);
        guard.auth_output = clean_auth;

        guard.prompt_text.push_str(text);
        let clean_prompt = strip_ansi(&guard.prompt_text);
        guard.prompt_text = clean_prompt;

        if let Some(auth) = authorization_from_output(&guard.auth_output)
            && let Some(ref mut op) = guard.operation
        {
            op.authorization = Some(auth);
        }
        if guard
            .operation
            .as_ref()
            .is_some_and(|op| op.prompt.is_some())
        {
            return;
        }
        if let Some(prompt) = prompt_from_output(&guard.prompt_text) {
            if let Some(next_val) = guard.pending_values.pop_front() {
                guard.prompt_text.clear();
                if let Some(ref tx) = guard.stdin_tx {
                    let _ = tx.send(format!("{next_val}\n"));
                }
            } else if let Some(ref mut op) = guard.operation {
                op.prompt = Some(prompt);
            }
        }
    }

    /// Execute a non-interactive `dws` command directly on the Worker host without requiring a
    /// `computer` container or `bash`.
    pub async fn exec_dws(&self, args: &[String]) -> Result<Value, String> {
        if args.is_empty() {
            return Err("Provide at least one argument for `dws` (for example: [\"todo\", \"task\", \"list\", \"--format\", \"json\"]).".to_owned());
        }
        if args.len() > 64 {
            return Err("Too many arguments for `dws`.".to_owned());
        }
        if args.len() >= 2
            && args[0].eq_ignore_ascii_case("auth")
            && args[1].eq_ignore_ascii_case("login")
        {
            return Err("Interactive `dws auth login` must be completed in Settings → Plugins → DingTalk Workspace.".to_owned());
        }

        let Some((_asset, launch)) = self.find_installed_launch_spec(None).await? else {
            return Err(
                "DWS CLI is not installed on the worker host yet. Open Settings → Plugins → DingTalk Workspace to install and connect DingTalk."
                    .to_owned(),
            );
        };
        let linux_env = self.resolve_linux_dws_env();
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run_dws(&launch, &arg_refs, &linux_env, true, DEFAULT_CMD_TIMEOUT).await?;

        let stripped_stdout = strip_ansi(&out.stdout);
        let parsed = json_output(&stripped_stdout).map(|obj| {
            let mut val = Value::Object(obj);
            redact_json_secrets(&mut val);
            val
        });
        let clean_stdout = CRED_RE
            .replace_all(&stripped_stdout, "[credential]")
            .chars()
            .take(MAX_OUTPUT_BYTES)
            .collect::<String>();
        let clean_stderr = CRED_RE
            .replace_all(&strip_ansi(&out.stderr), "[credential]")
            .chars()
            .take(32_768)
            .collect::<String>();
        let ok = out.code == Some(0);
        if args.first().is_some_and(|a| a.eq_ignore_ascii_case("auth"))
            && args
                .get(1)
                .is_some_and(|a| !a.eq_ignore_ascii_case("status"))
        {
            self.invalidate_cache();
        }

        Ok(serde_json::json!({
            "ok": ok,
            "exitCode": out.code.unwrap_or(-1),
            "data": parsed,
            "stdout": clean_stdout,
            "stderr": clean_stderr,
        }))
    }
}

fn build_dws_command(
    launch: &DwsLaunchSpec,
    args: &[&str],
    linux_env: &[(&'static str, PathBuf)],
    disable_update_check: bool,
) -> Command {
    let mut cmd = Command::new(&launch.program);
    cmd.args(&launch.prefix_args).args(args).kill_on_drop(true);
    for (k, v) in linux_env {
        cmd.env(k, v);
    }
    if disable_update_check {
        cmd.env("DWS_NO_UPDATE_CHECK", "1");
    } else {
        cmd.env_remove("DWS_NO_UPDATE_CHECK");
    }
    cmd
}

struct CmdOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

async fn run_dws(
    launch: &DwsLaunchSpec,
    args: &[&str],
    linux_env: &[(&'static str, PathBuf)],
    disable_update_check: bool,
    timeout: Duration,
) -> Result<CmdOutput, String> {
    let mut cmd = build_dws_command(launch, args, linux_env, disable_update_check);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| "The DWS operation timed out.".to_owned())?
        .map_err(|e| format!("Failed executing DWS binary on worker host: {e}"))?;
    Ok(CmdOutput {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

async fn download_bytes_cancellable(
    url: &str,
    timeout: Duration,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(45))
        .timeout(timeout)
        .build()
        .map_err(|e| format!("Failed building HTTP client for DWS download: {e}"))?;

    const ATTEMPTS: u32 = 3;
    let mut last_err = String::new();
    for attempt in 1..=ATTEMPTS {
        if *cancel_rx.borrow() {
            return Err("Operation cancelled.".to_owned());
        }
        if attempt > 1 {
            let delay = tokio::time::sleep(Duration::from_secs(2 * u64::from(attempt - 1)));
            tokio::pin!(delay);
            tokio::select! {
                _ = &mut delay => {}
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        return Err("Operation cancelled.".to_owned());
                    }
                }
            }
        }
        let req_fut = async {
            let resp = client
                .get(url)
                .send()
                .await
                .map_err(|e| format!("Failed downloading DWS asset: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "HTTP_FINAL:DWS asset download returned HTTP {}.",
                    resp.status()
                ));
            }
            resp.bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| format!("Failed reading DWS asset body: {e}"))
        };
        tokio::pin!(req_fut);
        let outcome = tokio::select! {
            res = &mut req_fut => res,
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return Err("Operation cancelled.".to_owned());
                }
                req_fut.await
            }
        };
        match outcome {
            Ok(bytes) => return Ok(bytes),
            Err(err) => {
                if let Some(final_msg) = err.strip_prefix("HTTP_FINAL:") {
                    return Err(final_msg.to_owned());
                }
                last_err = err;
            }
        }
    }
    Err(format!("{last_err} (after {ATTEMPTS} attempts)"))
}

fn normalize_semver_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let normalized = if trimmed.starts_with('v') {
        trimmed.to_owned()
    } else {
        format!("v{trimmed}")
    };
    SEMVER_TAG_RE.is_match(&normalized).then_some(normalized)
}

/// Inspect an ELF64 little-endian binary's `PT_INTERP` program header and return `true` only
/// when it dynamically links against a glibc loader (`ld-linux`). Static ELF binaries (no
/// `PT_INTERP`), musl ELF binaries (`ld-musl-*`), and shell scripts return `false`.
fn elf_requires_glibc_loader(path: &Path) -> bool {
    use std::io::{Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut ehdr = [0u8; 64];
    if file.read_exact(&mut ehdr).is_err() {
        return false;
    }
    if &ehdr[0..4] != b"\x7fELF" || ehdr[4] != 2 || ehdr[5] != 1 {
        return false;
    }
    let e_phoff = u64::from_le_bytes(ehdr[32..40].try_into().unwrap());
    let e_phentsize = u16::from_le_bytes(ehdr[54..56].try_into().unwrap()) as u64;
    let e_phnum = u16::from_le_bytes(ehdr[56..58].try_into().unwrap()) as u64;
    if e_phentsize < 56 || e_phnum == 0 || e_phnum > 128 {
        return false;
    }
    for i in 0..e_phnum {
        let Some(off) = e_phoff.checked_add(i.saturating_mul(e_phentsize)) else {
            return false;
        };
        if file.seek(SeekFrom::Start(off)).is_err() {
            return false;
        }
        let mut phdr = [0u8; 56];
        if file.read_exact(&mut phdr).is_err() {
            return false;
        }
        let p_type = u32::from_le_bytes(phdr[0..4].try_into().unwrap());
        if p_type != 3 {
            continue;
        }
        let p_offset = u64::from_le_bytes(phdr[8..16].try_into().unwrap());
        let p_filesz = u64::from_le_bytes(phdr[32..40].try_into().unwrap()).min(256) as usize;
        if p_filesz == 0 || file.seek(SeekFrom::Start(p_offset)).is_err() {
            return false;
        }
        let mut interp = vec![0u8; p_filesz];
        if file.read_exact(&mut interp).is_err() {
            return false;
        }
        let end = interp.iter().position(|&b| b == 0).unwrap_or(interp.len());
        let interp_str = std::str::from_utf8(&interp[..end]).unwrap_or("");
        return interp_str.contains("ld-linux");
    }
    false
}

fn write_binary_atomically(cli_dir: &Path, bin_path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(cli_dir)
        .map_err(|e| format!("Failed creating worker DWS directory: {e}"))?;
    set_mode_0700(cli_dir);

    let tmp_path = cli_dir.join(format!(".dws-install-{}.tmp", Uuid::new_v4().simple()));
    std::fs::write(&tmp_path, bytes)
        .map_err(|e| format!("Failed writing DWS binary to worker host: {e}"))?;
    set_mode_0755(&tmp_path)?;

    if let Err(err) = std::fs::rename(&tmp_path, bin_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed finalizing DWS binary on worker host: {err}"
        ));
    }
    Ok(())
}

fn write_version_marker(cli_dir: &Path, version: &str) {
    let marker = cli_dir.join(VERSION_MARKER_FILE_NAME);
    let tmp = cli_dir.join(format!(".ver-{}.tmp", Uuid::new_v4().simple()));
    if std::fs::write(&tmp, format!("{version}\n")).is_ok() {
        set_mode_0600(&tmp);
        if std::fs::rename(&tmp, &marker).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(unix)]
fn set_mode_0700(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_mode_0700(_path: &Path) {}

#[cfg(unix)]
fn set_mode_0600(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_mode_0600(_path: &Path) {}

#[cfg(unix)]
fn set_mode_0755(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Failed setting executable permission on DWS binary: {e}"))
}

#[cfg(not(unix))]
fn set_mode_0755(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn redact_json_secrets(val: &mut Value) {
    match val {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                let lower = k.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "access_token"
                        | "accesstoken"
                        | "refresh_token"
                        | "refreshtoken"
                        | "appsecret"
                        | "app_secret"
                        | "client_secret"
                        | "clientsecret"
                ) {
                    *v = Value::String("[credential]".to_owned());
                } else {
                    redact_json_secrets(v);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_json_secrets(item);
            }
        }
        _ => {}
    }
}

fn assert_running_operation(
    guard: &RuntimeInner,
    operation_id: Option<&str>,
) -> Result<(), String> {
    let matches = guard
        .operation
        .as_ref()
        .is_some_and(|op| op.status == "running" && Some(op.id.as_str()) == operation_id);
    if matches {
        Ok(())
    } else {
        Err("This DingTalk operation is no longer active. Refresh and try again.".to_owned())
    }
}

async fn kill_process_group(pid: Option<u32>, child: &mut tokio::process::Child) {
    #[cfg(not(unix))]
    let _ = pid;
    #[cfg(unix)]
    if let Some(p) = pid {
        unsafe {
            libc::kill(-(p as i32), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use axum::{Router, extract::State, http::StatusCode, routing::get};
    use flate2::{Compression, write::GzEncoder};

    fn build_tar_gz_archive(entry_name: &str, content: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let gz = GzEncoder::new(&mut out, Compression::fast());
            let mut tar = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, entry_name, content).unwrap();
            tar.finish().unwrap();
        }
        out
    }

    fn build_zip_archive(entry_name: &str, content: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            zip.start_file(entry_name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(content).unwrap();
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn parses_device_and_pat_authorization_urls_and_rejects_untrusted_hosts() {
        let out = "Open https://login.dingtalk.com/oauth2/device/verify.htm?user_code=ABCD-1234 to approve";
        let auth = authorization_from_output(out).unwrap();
        assert_eq!(auth.stage, "device");
        assert_eq!(auth.user_code, "ABCD-1234");

        let pat = "Visit https://open-dev.dingtalk.com/fe/old#/auth?userCode=WXYZ-9876";
        let auth2 = authorization_from_output(pat).unwrap();
        assert_eq!(auth2.stage, "pat");
        assert_eq!(auth2.user_code, "WXYZ-9876");

        let evil = "Visit https://evil.example.com/oauth2/device/verify.htm?user_code=ABCD-1234";
        assert!(authorization_from_output(evil).is_none());
    }

    #[test]
    fn parses_scope_and_domains_prompts_update_status_and_checksums() {
        let scope_txt = "\
Choose scope:
  1. Personal workspace
  2. Enterprise admin
Enter a number between 1 and 2: ";
        let p = prompt_from_output(scope_txt).unwrap();
        assert_eq!(p.kind, "scope");
        assert_eq!(p.options.len(), 2);

        let domains_txt = "\
Select domains:
  1. ✓ chat messages
  2. todo tasks
  0. Confirm selection
Enter a number between 0 and 2: ";
        let p2 = prompt_from_output(domains_txt).unwrap();
        assert_eq!(p2.kind, "domains");
        assert_eq!(p2.options.len(), 2);
        assert!(p2.options[0].selected);
        assert!(!p2.options[1].selected);

        let upd = update_status_from_output(r#"{"latest_version":"v1.1.0","needs_upgrade":true}"#)
            .unwrap();
        assert_eq!(upd.latest_version, "v1.1.0");
        assert!(upd.update_available);
        assert_eq!(upd.update_check, "available");

        let checksums = "\
f517d980bdaf18bfc8b1ae92707419d8ddcbb876b4565bbf7ef235d7db79a0fb  dws-darwin-arm64.tar.gz
bdcc2eb51d7c5d29f0dd88a527eab2d54bb3c09f042c721c0adfb5dd641f7556  ./dws-linux-arm64.tar.gz
70c1bbea9986820ae8cee492f95d5af8c3875b62efdbeb0afa92a0ca23cdafbb *dws-windows-amd64.zip
";
        assert_eq!(
            parse_checksum_for_asset(checksums, "dws-darwin-arm64.tar.gz").as_deref(),
            Some("f517d980bdaf18bfc8b1ae92707419d8ddcbb876b4565bbf7ef235d7db79a0fb")
        );
        assert_eq!(
            parse_checksum_for_asset(checksums, "dws-linux-arm64.tar.gz").as_deref(),
            Some("bdcc2eb51d7c5d29f0dd88a527eab2d54bb3c09f042c721c0adfb5dd641f7556")
        );
        assert_eq!(
            parse_checksum_for_asset(checksums, "dws-windows-amd64.zip").as_deref(),
            Some("70c1bbea9986820ae8cee492f95d5af8c3875b62efdbeb0afa92a0ca23cdafbb")
        );
        assert!(parse_checksum_for_asset(checksums, "missing.tar.gz").is_none());

        assert!(is_dingtalk_cli_access_denied(
            "当前组织未授权您通过 CLI 访问个人数据"
        ));
        let redacted = failure_message(
            r#"{"message":"failed with access_token=secret123 at https://login.dingtalk.com/x"}"#,
        );
        assert!(!redacted.contains("secret123"));
        assert!(redacted.contains("[authorization page]"));
        assert!(redacted.contains("[credential]"));

        let plain = failure_message("curl: (28) Connection timed out\n");
        assert_eq!(plain, "curl: (28) Connection timed out");
        assert_eq!(
            failure_message("   \n"),
            "DWS could not complete the operation. Check the organization permissions and try again."
        );
    }

    #[test]
    fn extracts_and_verifies_tar_gz_and_zip_archives_and_rejects_bad_sha256() {
        let tar_bytes = build_tar_gz_archive("./dws", b"fake-elf-binary");
        let tar_sha = sha256_hex(&tar_bytes);
        let extracted = extract_verified_dws_binary(&tar_bytes, &tar_sha, DWS_LINUX_ARM64).unwrap();
        assert_eq!(extracted, b"fake-elf-binary");

        let bad_err =
            extract_verified_dws_binary(&tar_bytes, &"0".repeat(64), DWS_LINUX_ARM64).unwrap_err();
        assert!(bad_err.contains("SHA-256 verification failed"));

        let zip_bytes = build_zip_archive("bin/dws.exe", b"fake-pe-binary");
        let zip_sha = sha256_hex(&zip_bytes);
        let extracted_win =
            extract_verified_dws_binary(&zip_bytes, &zip_sha, DWS_WINDOWS_X64).unwrap();
        assert_eq!(extracted_win, b"fake-pe-binary");
    }

    fn build_minimal_elf64(interp: Option<&[u8]>) -> Vec<u8> {
        let mut buf = vec![0u8; 64];
        buf[0..4].copy_from_slice(b"\x7fELF");
        buf[4] = 2; // ELFCLASS64
        buf[5] = 1; // ELFDATA2LSB
        if let Some(interp_bytes) = interp {
            buf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
            buf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
            buf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
            let mut phdr = vec![0u8; 56];
            phdr[0..4].copy_from_slice(&3u32.to_le_bytes()); // PT_INTERP
            phdr[8..16].copy_from_slice(&120u64.to_le_bytes()); // p_offset
            phdr[32..40].copy_from_slice(&(interp_bytes.len() as u64).to_le_bytes()); // p_filesz
            buf.extend_from_slice(&phdr);
            buf.extend_from_slice(interp_bytes);
        }
        buf
    }

    #[test]
    fn elf_pt_interp_distinguishes_glibc_from_musl_static_and_scripts() {
        let tmp = tempfile::tempdir().unwrap();

        let glibc_elf = tmp.path().join("dws-glibc");
        std::fs::write(
            &glibc_elf,
            build_minimal_elf64(Some(b"/lib/ld-linux-aarch64.so.1\0")),
        )
        .unwrap();
        assert!(elf_requires_glibc_loader(&glibc_elf));

        let musl_elf = tmp.path().join("dws-musl");
        std::fs::write(
            &musl_elf,
            build_minimal_elf64(Some(b"/lib/ld-musl-aarch64.so.1\0")),
        )
        .unwrap();
        assert!(!elf_requires_glibc_loader(&musl_elf));

        let static_elf = tmp.path().join("dws-static");
        std::fs::write(&static_elf, build_minimal_elf64(None)).unwrap();
        assert!(!elf_requires_glibc_loader(&static_elf));

        let script = tmp.path().join("dws-sh");
        std::fs::write(&script, b"#!/bin/sh\necho hi\n").unwrap();
        assert!(!elf_requires_glibc_loader(&script));

        assert_eq!(normalize_semver_tag("v1.0.74").as_deref(), Some("v1.0.74"));
        assert_eq!(normalize_semver_tag("1.0.74").as_deref(), Some("v1.0.74"));
        assert!(normalize_semver_tag("1.0.74; rm -rf /").is_none());

        let secret_redacted =
            failure_message(r#"{"message":"client_secret=s1 app_secret=s2 device_code=dc3"}"#);
        assert!(!secret_redacted.contains("s1"));
        assert!(!secret_redacted.contains("s2"));
        assert!(!secret_redacted.contains("dc3"));
    }

    #[cfg(unix)]
    async fn start_mock_release_server(
        routes: BTreeMap<String, Vec<u8>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let map = Arc::new(routes);
        let app =
            Router::new()
                .route(
                    "/{ver}/{file}",
                    get(
                        |State(files): State<Arc<BTreeMap<String, Vec<u8>>>>,
                         axum::extract::Path((ver, file)): axum::extract::Path<(
                            String,
                            String,
                        )>| async move {
                            let key = format!("{ver}/{file}");
                            match files.get(&key) {
                                Some(bytes) => (StatusCode::OK, bytes.clone()),
                                None => (StatusCode::NOT_FOUND, Vec::new()),
                            }
                        },
                    ),
                )
                .with_state(map);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), handle)
    }

    #[cfg(unix)]
    fn mock_dws_posix_script(
        version: &str,
        latest_version: &str,
        auth_flag: &Path,
        counter: Option<&Path>,
    ) -> Vec<u8> {
        let af = auth_flag.display();
        let count_line = counter
            .map(|c| format!("echo 1 >> \"{}\"\n", c.display()))
            .unwrap_or_default();
        let needs_upgrade = if version == latest_version {
            "false"
        } else {
            "true"
        };
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo 'dws version {version} (abc)'; exit 0; fi\n\
             if [ \"$1\" = \"upgrade\" ] && [ \"$2\" = \"--check\" ]; then\n\
               echo '{{\"latest_version\":\"{latest_version}\",\"needs_upgrade\":{needs_upgrade}}}'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = \"auth\" ] && [ \"$2\" = \"status\" ]; then\n\
               {count_line}\
               if [ -f \"{af}\" ]; then\n\
                 echo '{{\"authenticated\":true,\"token_valid\":true,\"user_name\":\"Alice\",\"corp_name\":\"Acme\"}}'\n\
               else\n\
                 echo '{{\"authenticated\":false}}'\n\
               fi\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = \"auth\" ] && [ \"$2\" = \"login\" ]; then\n\
               echo 'Open https://login.dingtalk.com/oauth2/device/verify.htm?user_code=ABCD-1234'\n\
               echo '  1. Personal workspace'\n\
               echo '  2. Full scope'\n\
               printf 'Enter a number between 1 and 2: '\n\
               read ans\n\
               if [ \"$ans\" = \"1\" ]; then touch \"{af}\"; exit 0; else exit 1; fi\n\
             fi\n\
             if [ \"$1\" = \"auth\" ] && [ \"$2\" = \"logout\" ]; then\n\
               rm -f \"{af}\"\n\
               echo '{{\"ok\":true}}'\n\
               exit 0\n\
             fi\n\
             echo '{{\"ok\":true}}'\n"
        )
        .into_bytes()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runtime_install_upgrade_authenticate_and_cache_in_pure_rust() {
        let tmp = tempfile::tempdir().unwrap();
        let auth_flag = tmp.path().join("authed.flag");
        let asset = current_dws_platform_asset().unwrap();

        let v68_bin = mock_dws_posix_script("v1.0.68", "v1.0.74", &auth_flag, None);
        let v68_archive = build_tar_gz_archive("./dws", &v68_bin);
        let v68_sha = sha256_hex(&v68_archive);

        let v74_bin = mock_dws_posix_script("v1.0.74", "v1.0.74", &auth_flag, None);
        let v74_archive = build_tar_gz_archive("dws", &v74_bin);
        let v74_sha = sha256_hex(&v74_archive);
        let checksums = format!("{v74_sha}  {}\n", asset.archive_name);

        let mut routes = BTreeMap::new();
        routes.insert(format!("v1.0.68/{}", asset.archive_name), v68_archive);
        routes.insert(format!("v1.0.74/{}", asset.archive_name), v74_archive);
        routes.insert("v1.0.74/checksums.txt".to_owned(), checksums.into_bytes());
        let (base_url, srv_handle) = start_mock_release_server(routes).await;

        let rt = DingTalkRuntime::new(tmp.path()).with_test_release_source(base_url, v68_sha);

        // 1. Initially missing -> clean disconnected on worker host (no Bot Computer error!)
        let s0 = rt.status(true).await;
        assert_eq!(s0.computer, "worker");
        assert!(!s0.installed);
        assert_eq!(s0.connection, "disconnected");
        assert!(s0.error.is_none());

        // 2. Pure-Rust install from release archive (zero bash)
        let s1 = rt
            .action(DingTalkActionInput {
                action: "install".to_owned(),
                operation_id: None,
                prompt_id: None,
                values: None,
            })
            .await
            .unwrap();
        assert_eq!(s1.operation.as_ref().unwrap().status, "running");

        let mut installed = false;
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let cur = rt.status(false).await;
            if cur
                .operation
                .as_ref()
                .is_some_and(|op| op.status == "succeeded")
            {
                installed = cur.installed && cur.update_available;
                assert_eq!(cur.computer, "worker");
                assert_eq!(cur.version.as_deref(), Some("v1.0.68"));
                assert_eq!(cur.latest_version.as_deref(), Some("v1.0.74"));
                break;
            }
        }
        assert!(installed, "pure-Rust install operation should succeed");

        // 3. Pure-Rust upgrade via checksums.txt + atomic binary replacement
        let _ = rt
            .action(DingTalkActionInput {
                action: "upgrade".to_owned(),
                operation_id: None,
                prompt_id: None,
                values: None,
            })
            .await
            .unwrap();
        let mut upgraded = false;
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let cur = rt.status(false).await;
            if cur
                .operation
                .as_ref()
                .is_some_and(|op| op.status == "succeeded")
            {
                upgraded = cur.version.as_deref() == Some("v1.0.74") && !cur.update_available;
                break;
            }
        }
        assert!(upgraded, "pure-Rust upgrade operation should succeed");

        // 4. Authenticate with interactive prompt + respond
        let s2 = rt
            .action(DingTalkActionInput {
                action: "authenticate".to_owned(),
                operation_id: None,
                prompt_id: None,
                values: None,
            })
            .await
            .unwrap();
        let op_id = s2.operation.unwrap().id;

        let mut prompt_id = None;
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let cur = rt.status(false).await;
            if let Some(op) = cur.operation {
                if let Some(auth) = op.authorization {
                    assert_eq!(auth.user_code, "ABCD-1234");
                }
                if let Some(p) = op.prompt {
                    prompt_id = Some(p.id);
                    break;
                }
            }
        }
        let pid = prompt_id.expect("should receive interactive scope prompt");

        let _ = rt
            .action(DingTalkActionInput {
                action: "respond".to_owned(),
                operation_id: Some(op_id),
                prompt_id: Some(pid),
                values: Some(vec!["1".to_owned()]),
            })
            .await
            .unwrap();

        let mut connected = false;
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let cur = rt.status(false).await;
            if cur
                .operation
                .as_ref()
                .is_some_and(|op| op.status == "succeeded")
            {
                connected = cur.connection == "connected";
                assert_eq!(cur.account.as_ref().unwrap().user_name, "Alice");
                assert_eq!(cur.account.as_ref().unwrap().corp_name, "Acme");
                break;
            }
        }
        assert!(connected, "authenticate should transition to connected");
        srv_handle.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn status_is_cached_in_memory_and_persisted_across_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let auth_flag = tmp.path().join("authed.flag");
        let counter_file = tmp.path().join("status-calls.log");
        std::fs::write(&auth_flag, "1").unwrap();

        let asset = current_dws_platform_asset().unwrap();
        let cli_dir = tmp.path().join("cli").join(PINNED_DWS_VERSION);
        let bin_path = cli_dir.join(asset.binary_name);
        let script = mock_dws_posix_script("v1.0.68", "v1.0.74", &auth_flag, Some(&counter_file));
        write_binary_atomically(&cli_dir, &bin_path, &script).unwrap();

        let rt = DingTalkRuntime::new(tmp.path());
        assert!(rt.cached_status().is_none());

        // First status call inspects binary once and populates cache + disk file.
        let s1 = rt.status(false).await;
        assert_eq!(s1.connection, "connected");
        assert_eq!(s1.account.as_ref().unwrap().user_name, "Alice");
        assert_eq!(
            std::fs::read_to_string(&counter_file)
                .unwrap()
                .lines()
                .count(),
            1
        );

        // Second non-forced call hits memory cache without re-running binary.
        let s2 = rt.status(false).await;
        assert_eq!(s2.connection, "connected");
        assert_eq!(
            std::fs::read_to_string(&counter_file)
                .unwrap()
                .lines()
                .count(),
            1
        );

        // New runtime instance loads persisted disk cache immediately without spawning subprocesses.
        let rt_restarted = DingTalkRuntime::new(tmp.path());
        let cached = rt_restarted
            .cached_status()
            .expect("disk cache should be restored on startup");
        assert_eq!(cached.connection, "connected");
        assert_eq!(cached.account.as_ref().unwrap().user_name, "Alice");

        let s3 = rt_restarted.status(false).await;
        assert_eq!(s3.connection, "connected");
        assert_eq!(
            std::fs::read_to_string(&counter_file)
                .unwrap()
                .lines()
                .count(),
            1
        );

        // Forced refresh bypasses cache and invokes binary again.
        let s4 = rt_restarted.status(true).await;
        assert_eq!(s4.connection, "connected");
        assert_eq!(
            std::fs::read_to_string(&counter_file)
                .unwrap()
                .lines()
                .count(),
            2
        );

        // Running `dws auth logout` invalidates both memory and disk cache.
        let _ = rt_restarted
            .exec_dws(&["auth".to_owned(), "logout".to_owned()])
            .await
            .unwrap();
        assert!(rt_restarted.cached_status().is_none());
        assert!(DingTalkRuntime::new(tmp.path()).cached_status().is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn corrupted_binary_reports_worker_host_error_never_bot_computer() {
        let tmp = tempfile::tempdir().unwrap();
        let asset = current_dws_platform_asset().unwrap();
        let cli_dir = tmp.path().join("cli").join(PINNED_DWS_VERSION);
        let bin_path = cli_dir.join(asset.binary_name);
        write_binary_atomically(&cli_dir, &bin_path, b"#!/bin/sh\necho bad >&2; exit 2\n").unwrap();

        let rt = DingTalkRuntime::new(tmp.path());
        let st = rt.status(true).await;
        assert_eq!(st.computer, "worker");
        assert_eq!(st.connection, "unknown");
        let err = st
            .error
            .expect("should report worker host verification error");
        assert!(err.contains("worker host"), "got: {err}");
        assert!(
            !err.contains("Bot Computer"),
            "must never mention Bot Computer: {err}"
        );
    }
}

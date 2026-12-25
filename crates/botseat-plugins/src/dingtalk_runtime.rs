//! Bot Computer side DingTalk Workspace (`dws`) runtime (`Spec 010.3`).
//! Mirrors `OutcomeGo/apps/computer/src/dingtalk.ts`: credentials and DWS execution stay
//! strictly on the Bot Computer; only official browser authorization challenges and
//! sanitized status/prompt snapshots cross the control plane.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use url::Url;
use uuid::Uuid;

pub const DINGTALK_CLI_ACCESS_DOC_URL: &str = "https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli#admin-enable-cli-access-for-your-organization";

const MAX_OUTPUT_BYTES: usize = 512 * 1024;
/// Cache healthy DWS account status for 10 minutes; explicit `?force=1` bypasses this cache.
const STATUS_CACHE_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Keep transient error/unknown status cached briefly so repeated opens do not hammer failing scripts.
const ERROR_STATUS_CACHE_WINDOW: Duration = Duration::from_secs(30);
/// Cache GitHub update checks separately for 6 hours so normal status refreshes stay fast.
const UPDATE_CHECK_CACHE_WINDOW: Duration = Duration::from_secs(6 * 60 * 60);
const STATUS_CACHE_FILE_NAME: &str = "status-cache.json";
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
static JSON_MSG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""message"\s*:\s*("(?:[^"\\]|\\.)*")"#).unwrap());
static ANY_URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://\S+").unwrap());
static CRED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(?:access[_ -]?token|refresh[_ -]?token|bearer|appsecret)(?:"?\s*[:=]\s*"?|\s+)([^\s,"'}]+)"#,
    )
    .unwrap()
});
static CLI_DENIED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)当前组织未授权您通过 CLI 访问个人数据|暂无 CLI 数据访问权限|this organization has not enabled CLI access|organization hasn't enabled CLI access|cli_not_enabled|user_forbidden|user_not_allowed").unwrap()
});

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
            computer: "bot".to_owned(),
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
/// Raw CLI output and credentials never leave the Bot Computer.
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
/// authentication, and direct `dws` command execution without requiring a `computer` container.
#[derive(Clone)]
pub struct DingTalkRuntime {
    state_dir: PathBuf,
    packages_dir: PathBuf,
    inner: Arc<Mutex<RuntimeInner>>,
    inspect_lock: Arc<tokio::sync::Mutex<()>>,
}

impl DingTalkRuntime {
    pub fn new(agent_data_root: impl Into<PathBuf>) -> Self {
        let state_dir = agent_data_root.into();
        let cache_path = state_dir.join(STATUS_CACHE_FILE_NAME);
        let initial = std::fs::read_to_string(&cache_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<StatusCacheFile>(&raw).ok())
            .map(RuntimeInner::from_cache_file)
            .unwrap_or_else(RuntimeInner::new);
        Self {
            packages_dir: state_dir.join("dingtalk-packages"),
            state_dir,
            inner: Arc::new(Mutex::new(initial)),
            inspect_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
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

    /// Materialize `packageFiles` safely into `<packages_dir>` and return the scripts directory.
    async fn materialize_scripts(
        &self,
        package_files: &BTreeMap<String, String>,
    ) -> Result<PathBuf, String> {
        if !package_files.contains_key("skills/dingtalk-setup/scripts/dws.sh") {
            return Err("The DingTalk package is unavailable.".to_owned());
        }
        tokio::fs::create_dir_all(&self.packages_dir)
            .await
            .map_err(|e| format!("Failed creating dingtalk package dir: {e}"))?;

        for (rel, content) in package_files {
            validate_rel_path(rel)?;
            let target = self.packages_dir.join(rel);
            if tokio::fs::read(&target)
                .await
                .ok()
                .is_some_and(|existing| existing == content.as_bytes())
            {
                continue;
            }
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| format!("Failed creating parent dir: {e}"))?;
            }
            tokio::fs::write(&target, content.as_bytes())
                .await
                .map_err(|e| format!("Failed writing package file '{rel}': {e}"))?;
            #[cfg(unix)]
            if rel.ends_with(".sh") {
                use std::os::unix::fs::PermissionsExt;
                let _ = tokio::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))
                    .await;
            }
        }
        Ok(self.packages_dir.join("skills/dingtalk-setup/scripts"))
    }

    pub async fn status(
        &self,
        package_files: &BTreeMap<String, String>,
        force: bool,
    ) -> DingTalkStatus {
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
                    let files = package_files.clone();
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
                            let _ = runtime.inspect(&files, false).await;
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
        self.inspect(package_files, force).await
    }

    async fn inspect(
        &self,
        package_files: &BTreeMap<String, String>,
        force: bool,
    ) -> DingTalkStatus {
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
        let next_state = match self.materialize_scripts(package_files).await {
            Ok(scripts) => {
                let binary = run_script(
                    &scripts.join("ensure-dws.sh"),
                    &["--check"],
                    &self.state_dir,
                    true,
                    DEFAULT_CMD_TIMEOUT,
                )
                .await;
                match binary {
                    Ok(bin) if bin.code != Some(0) => {
                        let missing = bin.stderr.contains("Managed DWS CLI is missing");
                        DingTalkStatus {
                            connection: if missing {
                                "disconnected".to_owned()
                            } else {
                                "unknown".to_owned()
                            },
                            error: if missing {
                                None
                            } else {
                                Some(
                                    "The managed DWS installation could not be verified."
                                        .to_owned(),
                                )
                            },
                            ..DingTalkStatus::default()
                        }
                    }
                    Ok(_) => {
                        let ver_script = scripts.join("dws.sh");
                        let auth_script = scripts.join("dws-status.sh");
                        let need_update_check = cached_update.is_none();
                        let (ver, auth, upd_opt) = if need_update_check {
                            update_checked_now = true;
                            let (ver, auth, upd) = tokio::join!(
                                run_script(
                                    &ver_script,
                                    &["--version"],
                                    &self.state_dir,
                                    true,
                                    DEFAULT_CMD_TIMEOUT,
                                ),
                                run_script(
                                    &auth_script,
                                    &[],
                                    &self.state_dir,
                                    true,
                                    DEFAULT_CMD_TIMEOUT,
                                ),
                                run_script(
                                    &ver_script,
                                    &["upgrade", "--check", "--format", "json"],
                                    &self.state_dir,
                                    false,
                                    UPDATE_CHECK_TIMEOUT,
                                )
                            );
                            (ver, auth, Some(upd))
                        } else {
                            let (ver, auth) = tokio::join!(
                                run_script(
                                    &ver_script,
                                    &["--version"],
                                    &self.state_dir,
                                    true,
                                    DEFAULT_CMD_TIMEOUT,
                                ),
                                run_script(
                                    &auth_script,
                                    &[],
                                    &self.state_dir,
                                    true,
                                    DEFAULT_CMD_TIMEOUT,
                                )
                            );
                            (ver, auth, None)
                        };

                        let version_str = ver.ok().and_then(|r| {
                            VERSION_RE
                                .captures(&r.stdout)
                                .and_then(|c| c.get(1))
                                .map(|m| m.as_str().to_owned())
                        });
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
                                && prev_ver == version_str
                            {
                                (prev_latest, prev_avail, prev_check, prev_err)
                            } else {
                                update_checked_now = true;
                                let upd = run_script(
                                    &ver_script,
                                    &["upgrade", "--check", "--format", "json"],
                                    &self.state_dir,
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
                            computer: "bot".to_owned(),
                            installed: true,
                            version: version_str,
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
                    Err(_) => DingTalkStatus {
                        connection: "unknown".to_owned(),
                        error: Some("Could not read DWS status on the Bot Computer.".to_owned()),
                        ..DingTalkStatus::default()
                    },
                }
            }
            Err(_) => DingTalkStatus {
                connection: "unknown".to_owned(),
                error: Some("Could not read DWS status on the Bot Computer.".to_owned()),
                ..DingTalkStatus::default()
            },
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

    pub async fn action(
        &self,
        input: DingTalkActionInput,
        package_files: &BTreeMap<String, String>,
    ) -> Result<DingTalkStatus, String> {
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
                let files = package_files.clone();
                tokio::spawn(async move {
                    runtime.run_operation(op_id, kind, files, cancel_rx).await;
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
        package_files: BTreeMap<String, String>,
        mut cancel_rx: watch::Receiver<bool>,
    ) {
        let exec_res: Result<(), String> = async {
            let scripts = self.materialize_scripts(&package_files).await?;
            if *cancel_rx.borrow() {
                return Err("Operation cancelled.".to_owned());
            }
            let (script_name, args, timeout): (&str, Vec<&str>, Duration) = match kind.as_str() {
                "install" => ("ensure-dws.sh", vec!["--install"], INSTALL_OR_UPGRADE_TIMEOUT),
                "upgrade" => ("dws-upgrade.sh", vec![], INSTALL_OR_UPGRADE_TIMEOUT),
                "authenticate" => (
                    "dws.sh",
                    vec!["auth", "login", "--device", "--no-browser"],
                    AUTHENTICATE_TIMEOUT,
                ),
                _ => return Err("Unknown DingTalk action.".to_owned()),
            };

            let mut cmd = Command::new("bash");
            cmd.arg(scripts.join(script_name))
                .args(&args)
                .env("DWS_NO_UPDATE_CHECK", "1")
                .env("BOTSEAT_DWS_STATE_DIR", &self.state_dir)
                .kill_on_drop(true)
                .stdin(Stdio::piped())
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
                .map_err(|e| format!("Failed spawning DWS process: {e}"))?;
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
            let deadline = tokio::time::sleep(timeout);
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
                                if kind == "authenticate" {
                                    self.handle_auth_chunk(&op_id, &text);
                                }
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

            if *cancel_rx.borrow() {
                return Err("Operation cancelled.".to_owned());
            }

            let refreshed = self.status(&package_files, true).await;
            if kind == "authenticate" && refreshed.connection != "connected" {
                return Err(
                    "DWS did not confirm a valid saved login. Please authenticate again."
                        .to_owned(),
                );
            }
            if !refreshed.installed || refreshed.version.is_none() {
                return Err("DWS installation could not be verified.".to_owned());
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

    /// Execute a non-interactive `dws` command directly on the host without requiring a `computer` container.
    pub async fn exec_dws(
        &self,
        package_files: &BTreeMap<String, String>,
        args: &[String],
    ) -> Result<Value, String> {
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

        let scripts = self.materialize_scripts(package_files).await?;
        let check = run_script(
            &scripts.join("ensure-dws.sh"),
            &["--check"],
            &self.state_dir,
            true,
            DEFAULT_CMD_TIMEOUT,
        )
        .await?;
        if check.code != Some(0) {
            return Err(
                "DWS CLI is not installed yet. Open Settings → Plugins → DingTalk Workspace to install and connect DingTalk."
                    .to_owned(),
            );
        }

        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run_script(
            &scripts.join("dws.sh"),
            &arg_refs,
            &self.state_dir,
            true,
            DEFAULT_CMD_TIMEOUT,
        )
        .await?;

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

fn validate_rel_path(rel: &str) -> Result<(), String> {
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err(format!("Unsafe absolute package path: {rel}"));
    }
    for comp in p.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(format!("Unsafe package path traversal: {rel}"));
        }
    }
    Ok(())
}

struct CmdOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

async fn run_script(
    script: &Path,
    args: &[&str],
    state_dir: &Path,
    disable_update_check: bool,
    timeout: Duration,
) -> Result<CmdOutput, String> {
    let mut cmd = Command::new("bash");
    cmd.arg(script)
        .args(args)
        .env("BOTSEAT_DWS_STATE_DIR", state_dir)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if disable_update_check {
        cmd.env("DWS_NO_UPDATE_CHECK", "1");
    } else {
        cmd.env_remove("DWS_NO_UPDATE_CHECK");
    }
    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| "The DWS operation timed out.".to_owned())?
        .map_err(|e| format!("Failed executing DWS script: {e}"))?;
    Ok(CmdOutput {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

async fn kill_process_group(pid: Option<u32>, child: &mut tokio::process::Child) {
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
    fn parses_scope_and_domains_prompts_and_update_status() {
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

    #[tokio::test]
    async fn runtime_status_install_and_interactive_auth_with_mock_scripts() {
        let tmp = tempfile::tempdir().unwrap();
        let state_file = tmp.path().join("installed.flag");
        let auth_file = tmp.path().join("authed.flag");
        let sf = state_file.display().to_string();
        let af = auth_file.display().to_string();

        let mut files = BTreeMap::new();
        files.insert(
            "skills/dingtalk-setup/scripts/ensure-dws.sh".to_owned(),
            format!(
                "#!/usr/bin/env bash\n\
                 if [[ \"$1\" == \"--install\" ]]; then touch \"{sf}\"; echo /mock/dws; exit 0; fi\n\
                 if [[ -f \"{sf}\" ]]; then echo /mock/dws; exit 0; fi\n\
                 echo 'Managed DWS CLI is missing; run setup with --install.' >&2; exit 1\n"
            ),
        );
        files.insert(
            "skills/dingtalk-setup/scripts/dws.sh".to_owned(),
            format!(
                "#!/usr/bin/env bash\n\
                 if [[ \"$1\" == \"--version\" ]]; then echo 'dws version v1.0.68 (abc)'; exit 0; fi\n\
                 if [[ \"$1\" == \"upgrade\" ]]; then echo '{{\"latest_version\":\"v1.0.69\",\"needs_upgrade\":true}}'; exit 0; fi\n\
                 if [[ \"$1\" == \"auth\" && \"$2\" == \"login\" ]]; then\n\
                   echo 'Open https://login.dingtalk.com/oauth2/device/verify.htm?user_code=ABCD-1234'\n\
                   echo '  1. Personal workspace'\n\
                   echo '  2. Full scope'\n\
                   printf 'Enter a number between 1 and 2: '\n\
                   read -r ans\n\
                   if [[ \"$ans\" == \"1\" ]]; then touch \"{af}\"; exit 0; else exit 1; fi\n\
                 fi\n"
            ),
        );
        files.insert(
            "skills/dingtalk-setup/scripts/dws-status.sh".to_owned(),
            format!(
                "#!/usr/bin/env bash\n\
                 if [[ -f \"{af}\" ]]; then\n\
                   echo '{{\"authenticated\":true,\"token_valid\":true,\"user_name\":\"Alice\",\"corp_name\":\"Acme\"}}'\n\
                 else\n\
                   echo '{{\"authenticated\":false}}'\n\
                 fi\n"
            ),
        );

        let rt = DingTalkRuntime::new(tmp.path());

        // 1. Initially missing
        let s0 = rt.status(&files, true).await;
        assert!(!s0.installed);
        assert_eq!(s0.connection, "disconnected");

        // 2. Install DWS
        let s1 = rt
            .action(
                DingTalkActionInput {
                    action: "install".to_owned(),
                    operation_id: None,
                    prompt_id: None,
                    values: None,
                },
                &files,
            )
            .await
            .unwrap();
        assert_eq!(s1.operation.as_ref().unwrap().status, "running");

        // Wait for install completion
        let mut installed = false;
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let cur = rt.status(&files, false).await;
            if cur
                .operation
                .as_ref()
                .is_some_and(|op| op.status == "succeeded")
            {
                installed = cur.installed && cur.update_available;
                assert_eq!(cur.version.as_deref(), Some("v1.0.68"));
                assert_eq!(cur.latest_version.as_deref(), Some("v1.0.69"));
                break;
            }
        }
        assert!(installed, "install operation should succeed");

        // 3. Authenticate with interactive prompt + respond
        let s2 = rt
            .action(
                DingTalkActionInput {
                    action: "authenticate".to_owned(),
                    operation_id: None,
                    prompt_id: None,
                    values: None,
                },
                &files,
            )
            .await
            .unwrap();
        let op_id = s2.operation.unwrap().id;

        let mut prompt_id = None;
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let cur = rt.status(&files, false).await;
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
            .action(
                DingTalkActionInput {
                    action: "respond".to_owned(),
                    operation_id: Some(op_id),
                    prompt_id: Some(pid),
                    values: Some(vec!["1".to_owned()]),
                },
                &files,
            )
            .await
            .unwrap();

        let mut connected = false;
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let cur = rt.status(&files, false).await;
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
    }

    #[tokio::test]
    async fn status_is_cached_in_memory_and_persisted_across_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let counter_file = tmp.path().join("status-calls.log");
        let cf = counter_file.display().to_string();

        let mut files = BTreeMap::new();
        files.insert(
            "skills/dingtalk-setup/scripts/ensure-dws.sh".to_owned(),
            "#!/usr/bin/env bash\necho /mock/dws\nexit 0\n".to_owned(),
        );
        files.insert(
            "skills/dingtalk-setup/scripts/dws.sh".to_owned(),
            "#!/usr/bin/env bash\n\
             if [[ \"$1\" == \"--version\" ]]; then echo 'dws version v1.0.68 (abc)'; exit 0; fi\n\
             if [[ \"$1\" == \"upgrade\" ]]; then echo '{\"latest_version\":\"v1.0.74\",\"needs_upgrade\":true}'; exit 0; fi\n\
             if [[ \"$1\" == \"auth\" && \"$2\" == \"logout\" ]]; then echo '{\"ok\":true}'; exit 0; fi\n\
             exit 0\n"
                .to_owned(),
        );
        files.insert(
            "skills/dingtalk-setup/scripts/dws-status.sh".to_owned(),
            format!(
                "#!/usr/bin/env bash\n\
                 echo 1 >> \"{cf}\"\n\
                 echo '{{\"authenticated\":true,\"token_valid\":true,\"user_name\":\"Zhang\",\"corp_name\":\"Acme\"}}'\n"
            ),
        );

        let rt = DingTalkRuntime::new(tmp.path());
        assert!(rt.cached_status().is_none());

        // First status call inspects scripts once and populates cache + disk file.
        let s1 = rt.status(&files, false).await;
        assert_eq!(s1.connection, "connected");
        assert_eq!(s1.account.as_ref().unwrap().user_name, "Zhang");
        assert_eq!(
            std::fs::read_to_string(&counter_file)
                .unwrap()
                .lines()
                .count(),
            1
        );

        // Second non-forced call hits memory cache without running scripts.
        let s2 = rt.status(&files, false).await;
        assert_eq!(s2.connection, "connected");
        assert_eq!(
            std::fs::read_to_string(&counter_file)
                .unwrap()
                .lines()
                .count(),
            1
        );

        // New runtime instance loads persisted disk cache immediately without running scripts.
        let rt_restarted = DingTalkRuntime::new(tmp.path());
        let cached = rt_restarted
            .cached_status()
            .expect("disk cache should be restored on startup");
        assert_eq!(cached.connection, "connected");
        assert_eq!(cached.account.as_ref().unwrap().user_name, "Zhang");

        let s3 = rt_restarted.status(&files, false).await;
        assert_eq!(s3.connection, "connected");
        assert_eq!(
            std::fs::read_to_string(&counter_file)
                .unwrap()
                .lines()
                .count(),
            1
        );

        // Forced refresh bypasses cache and runs scripts again.
        let s4 = rt_restarted.status(&files, true).await;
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
            .exec_dws(&files, &["auth".to_owned(), "logout".to_owned()])
            .await
            .unwrap();
        assert!(rt_restarted.cached_status().is_none());
        assert!(DingTalkRuntime::new(tmp.path()).cached_status().is_none());
    }
}

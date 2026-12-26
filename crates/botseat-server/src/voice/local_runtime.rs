//! Lazy on-demand `voice-local` runtime bootstrapper and loopback subprocess supervisor
//! (`Spec 009`, `FP-068`).
//!
//! Architecture & invariants:
//! - **Zero startup overhead**: Does NOT download Python/wheels or spawn any child process
//!   when `botseat-daemon` starts.
//! - **Enterprise hard boundary**: Unconditionally refuses to download or spawn in enterprise
//!   space (0 downloads, 0 processes, 0 memory).
//! - **Self-contained across container & native**: Embeds `server.py`, `runtime.py`, and
//!   `catalog.json` via `include_str!` and materializes them under `<runtime_dir>/app/`.
//! - **Cross-platform on-demand bootstrap**: Downloads & SHA-256-verifies pinned `uv 0.14.0`,
//!   installs standalone CPython 3.12 + `sherpa-onnx==1.12.40` + `numpy==2.1.3` into
//!   `<runtime_dir>/`. On musl Linux containers (`alpine:3.21`), also downloads & verifies
//!   minimal Debian Bookworm `libc6` (~2.5 MB) and executes glibc Python via `ld-linux`.
//! - **Loopback + ephemeral bearer token**: Binds strictly to `127.0.0.1:<port>` with a fresh
//!   CSPRNG bearer token per spawn, cleared child env whitelist, idle reaping when no leases
//!   or downloads are active, and clean termination on daemon shutdown.

use std::fs;
use std::io::{Cursor, Read};
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use botseat_core::voice::{
    VOICE_LOCAL_CATALOG_VERSION, VoiceLocalModelDiskStatus, VoiceLocalModelMemoryStatus,
    VoiceLocalModelView, VoiceRetentionPolicy,
};
use flate2::read::GzDecoder;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::voice::local_client::{VoiceLocalModelsResponse, is_allowed_catalog_model};

pub const DEFAULT_VOICE_LOCAL_IDLE_TIMEOUT_SECS: u64 = 300;
const HEALTH_READY_TIMEOUT: Duration = Duration::from_secs(20);
const HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(100);
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(30);
const SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_secs(3);

const UV_VERSION: &str = "0.14.0";
const PYTHON_VERSION: &str = "3.12";
const SHERPA_ONNX_VERSION: &str = "1.12.40";
const NUMPY_VERSION: &str = "2.1.3";
const RUNTIME_READY_MARKER: &str = "runtime-v2.ready";
const RUNTIME_STAMP_VERSION: &str = "v2-uv0.14.0-py3.12-sherpa1.12.40-np2.1.3-libstdcpp";

pub const EMBEDDED_SERVER_PY: &str = include_str!("../../assets/voice-local/server.py");
pub const EMBEDDED_RUNTIME_PY: &str = include_str!("../../assets/voice-local/runtime.py");
pub const EMBEDDED_CATALOG_JSON: &str = include_str!("../../assets/voice-local/catalog.json");

const SAFE_ENV_WHITELIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "TZ",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "HF_ENDPOINT",
    "VOICE_LOCAL_MIRROR_DIR",
    "VOICE_LOCAL_NUM_THREADS",
    "VOICE_LOCAL_TEST_TONE",
    "VOICE_LOCAL_BALANCED_IDLE_SECS",
    "VOICE_LOCAL_LEASE_TTL_SECS",
    "VOICE_LOCAL_STALL_TIMEOUT_SECS",
    "VOICE_LOCAL_MAX_QUEUE",
    "VOICE_LOCAL_QUEUE_TIMEOUT_SECS",
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "SYSTEMDRIVE",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
];

struct UvAssetPin {
    platform_key: &'static str,
    url: &'static str,
    sha256: &'static str,
    is_zip: bool,
    binary_name: &'static str,
    python_request: &'static str,
    pip_platform: &'static str,
}

const UV_PINS: &[UvAssetPin] = &[
    UvAssetPin {
        platform_key: "linux-x86_64",
        url: "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-x86_64-unknown-linux-musl.tar.gz",
        sha256: "faea6f7a44be208b108a0356a889cad02491e558920276c8622cf8c9d2caca08",
        is_zip: false,
        binary_name: "uv",
        python_request: "cpython-3.12-linux-x86_64-gnu",
        pip_platform: "x86_64-unknown-linux-gnu",
    },
    UvAssetPin {
        platform_key: "linux-aarch64",
        url: "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-aarch64-unknown-linux-musl.tar.gz",
        sha256: "b2e6fd5c9810c7a510850c23d53b673c46c38cbdf88c20c20a4e2f2fcc6c699c",
        is_zip: false,
        binary_name: "uv",
        python_request: "cpython-3.12-linux-aarch64-gnu",
        pip_platform: "aarch64-unknown-linux-gnu",
    },
    UvAssetPin {
        platform_key: "macos-aarch64",
        url: "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-aarch64-apple-darwin.tar.gz",
        sha256: "9f29a3f22aff771cb5695eb5e3f77e359177e6d09ea0278b0aa3928ec6b63fb1",
        is_zip: false,
        binary_name: "uv",
        python_request: "cpython-3.12",
        pip_platform: "aarch64-apple-darwin",
    },
    UvAssetPin {
        platform_key: "macos-x86_64",
        url: "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-x86_64-apple-darwin.tar.gz",
        sha256: "07fdb9ee2c47f75a690aa112499a47795d16f4d4c6003e1fb039d129a7f75f45",
        is_zip: false,
        binary_name: "uv",
        python_request: "cpython-3.12",
        pip_platform: "x86_64-apple-darwin",
    },
    UvAssetPin {
        platform_key: "windows-x86_64",
        url: "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-x86_64-pc-windows-msvc.zip",
        sha256: "4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f",
        is_zip: true,
        binary_name: "uv.exe",
        python_request: "cpython-3.12",
        pip_platform: "x86_64-pc-windows-msvc",
    },
];

struct DebianDebPackagePin {
    package_name: &'static str,
    pinned_deb_url: &'static str,
    pinned_deb_sha256: &'static str,
}

struct DebianGlibcBundlePin {
    deb_arch: &'static str,
    ld_name: &'static str,
    system_ld_paths: &'static [&'static str],
    packages: &'static [DebianDebPackagePin],
}

const DEBIAN_GLIBC_AMD64: DebianGlibcBundlePin = DebianGlibcBundlePin {
    deb_arch: "amd64",
    ld_name: "ld-linux-x86-64.so.2",
    system_ld_paths: &[
        "/lib64/ld-linux-x86-64.so.2",
        "/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
    ],
    packages: &[
        DebianDebPackagePin {
            package_name: "libc6",
            pinned_deb_url: "https://deb.debian.org/debian/pool/main/g/glibc/libc6_2.36-9+deb12u14_amd64.deb",
            pinned_deb_sha256: "ba4f88f73dbc3ae9055f3c20f4523bfdbaf1ad13ff95e258924f77d20b4fbedf",
        },
        DebianDebPackagePin {
            package_name: "libstdc++6",
            pinned_deb_url: "https://deb.debian.org/debian/pool/main/g/gcc-12/libstdc++6_12.2.0-14+deb12u1_amd64.deb",
            pinned_deb_sha256: "5cd3171216d4ab0fc911cfe9c35509bf2dd8f47761c43b7f6a4296701551a24d",
        },
        DebianDebPackagePin {
            package_name: "libgcc-s1",
            pinned_deb_url: "https://deb.debian.org/debian/pool/main/g/gcc-12/libgcc-s1_12.2.0-14+deb12u1_amd64.deb",
            pinned_deb_sha256: "3016e62cb4b7cd8038822870601f5ed131befe942774d0f745622cc77d8a88f7",
        },
    ],
};

const DEBIAN_GLIBC_ARM64: DebianGlibcBundlePin = DebianGlibcBundlePin {
    deb_arch: "arm64",
    ld_name: "ld-linux-aarch64.so.1",
    system_ld_paths: &[
        "/lib/ld-linux-aarch64.so.1",
        "/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1",
    ],
    packages: &[
        DebianDebPackagePin {
            package_name: "libc6",
            pinned_deb_url: "https://deb.debian.org/debian/pool/main/g/glibc/libc6_2.36-9+deb12u14_arm64.deb",
            pinned_deb_sha256: "01f4330719fd4f65580e16ea5a0527f372fca750e8f588d26deaf09f2d3b1cf4",
        },
        DebianDebPackagePin {
            package_name: "libstdc++6",
            pinned_deb_url: "https://deb.debian.org/debian/pool/main/g/gcc-12/libstdc++6_12.2.0-14+deb12u1_arm64.deb",
            pinned_deb_sha256: "26e138c677a985775331373828a6c286c551ff397cb735d00e2383cb273d1cb2",
        },
        DebianDebPackagePin {
            package_name: "libgcc-s1",
            pinned_deb_url: "https://deb.debian.org/debian/pool/main/g/gcc-12/libgcc-s1_12.2.0-14+deb12u1_arm64.deb",
            pinned_deb_sha256: "576926b283613db80168ddf76380a3bd877602778cf0d226caa7bfbfa71eacf3",
        },
    ],
};

fn current_platform_key() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        ("macos", "aarch64") => Some("macos-aarch64"),
        ("macos", "x86_64") => Some("macos-x86_64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        _ => None,
    }
}

fn uv_pin_for_current_platform() -> ApiResult<&'static UvAssetPin> {
    let key = current_platform_key().ok_or_else(|| {
        ApiError::unavailable(
            "voice_local_platform_unsupported",
            format!(
                "Dynamic voice-local runtime is not supported on {}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        )
    })?;
    UV_PINS
        .iter()
        .find(|p| p.platform_key == key)
        .ok_or_else(|| {
            ApiError::unavailable(
                "voice_local_platform_unsupported",
                format!("No pinned runtime asset for platform '{key}'"),
            )
        })
}

fn glibc_pin_for_platform(platform_key: &str) -> Option<&'static DebianGlibcBundlePin> {
    match platform_key {
        "linux-x86_64" => Some(&DEBIAN_GLIBC_AMD64),
        "linux-aarch64" => Some(&DEBIAN_GLIBC_ARM64),
        _ => None,
    }
}

fn host_needs_bundled_glibc(platform_key: &str) -> bool {
    let Some(pin) = glibc_pin_for_platform(platform_key) else {
        return false;
    };
    !pin.system_ld_paths.iter().any(|p| Path::new(p).exists())
}

#[derive(Debug, Clone)]
pub struct VoiceLocalEndpoint {
    pub base_url: String,
    pub token: Option<String>,
}

impl VoiceLocalEndpoint {
    pub fn v1_base_url(&self) -> String {
        format!("{}/v1", self.base_url.trim_end_matches('/'))
    }
}

#[derive(Debug, Clone)]
pub struct VoiceLocalRuntimeConfig {
    pub is_enterprise: bool,
    pub models_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub idle_timeout: Duration,
    /// Optional explicit Python interpreter override (`BOTSEAT_VOICE_LOCAL_PYTHON`) for tests
    /// or hosts with pre-installed `sherpa-onnx`.
    pub python_override: Option<PathBuf>,
    /// Optional fixed loopback port (`BOTSEAT_VOICE_LOCAL_PORT`); defaults to ephemeral `0`.
    pub fixed_port: Option<u16>,
}

impl VoiceLocalRuntimeConfig {
    pub fn from_paths(
        is_enterprise: bool,
        models_dir: PathBuf,
        runtime_dir: PathBuf,
        idle_timeout_secs: u64,
    ) -> Self {
        let python_override = std::env::var("BOTSEAT_VOICE_LOCAL_PYTHON")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let fixed_port = std::env::var("BOTSEAT_VOICE_LOCAL_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|&p| p > 0);
        Self {
            is_enterprise,
            models_dir,
            runtime_dir,
            idle_timeout: Duration::from_secs(idle_timeout_secs.max(10)),
            python_override,
            fixed_port,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeStamp {
    stamp_version: String,
    platform: String,
    uv_version: String,
    python_version: String,
    sherpa_onnx_version: String,
    numpy_version: String,
    python_bin: PathBuf,
    python_lib_dir: Option<PathBuf>,
    site_dir: PathBuf,
    glibc_ld: Option<PathBuf>,
    glibc_lib_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
enum PythonLaunchSpec {
    Override {
        python_bin: PathBuf,
    },
    Managed {
        python_bin: PathBuf,
        python_lib_dir: Option<PathBuf>,
        site_dir: PathBuf,
        glibc_ld: Option<PathBuf>,
        glibc_lib_dir: Option<PathBuf>,
    },
}

struct RunningChild {
    child: Child,
    endpoint: VoiceLocalEndpoint,
}

pub struct VoiceLocalSupervisor {
    config: VoiceLocalRuntimeConfig,
    bootstrap_lock: Mutex<()>,
    child: Mutex<Option<RunningChild>>,
    last_used: StdMutex<Instant>,
    closed: AtomicBool,
    http: reqwest::Client,
}

impl VoiceLocalSupervisor {
    pub fn new(config: VoiceLocalRuntimeConfig) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .build()
            .expect("build VoiceLocalSupervisor health client");
        Self {
            config,
            bootstrap_lock: Mutex::new(()),
            child: Mutex::new(None),
            last_used: StdMutex::new(Instant::now()),
            closed: AtomicBool::new(false),
            http,
        }
    }

    pub fn is_enterprise(&self) -> bool {
        self.config.is_enterprise
    }

    pub fn models_dir(&self) -> &Path {
        &self.config.models_dir
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.config.runtime_dir
    }

    pub fn touch(&self) {
        if let Ok(mut ts) = self.last_used.lock() {
            *ts = Instant::now();
        }
    }

    /// Non-activating check returning the live loopback endpoint only if the managed
    /// `voice-local` subprocess is currently running and healthy.
    pub async fn running_endpoint(&self) -> Option<VoiceLocalEndpoint> {
        let mut guard = self.child.lock().await;
        if let Some(running) = guard.as_mut() {
            match running.child.try_wait() {
                Ok(None) => {
                    self.touch();
                    return Some(running.endpoint.clone());
                }
                Ok(Some(_)) | Err(_) => {
                    *guard = None;
                }
            }
        }
        None
    }

    /// Build a standby `GET /v1/models` response directly from the embedded catalog and
    /// `<models_dir>` on disk WITHOUT downloading the Python runtime or spawning a subprocess.
    pub fn standby_models_response(
        &self,
        retention: VoiceRetentionPolicy,
    ) -> VoiceLocalModelsResponse {
        let parsed: Value =
            serde_json::from_str(EMBEDDED_CATALOG_JSON).unwrap_or_else(|_| json!({}));
        let catalog_version = parsed
            .get("catalogVersion")
            .and_then(Value::as_str)
            .unwrap_or(VOICE_LOCAL_CATALOG_VERSION)
            .to_owned();
        let mut models = Vec::new();
        if let Some(arr) = parsed.get("models").and_then(Value::as_array) {
            for item in arr {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let stage = item
                    .get("stage")
                    .and_then(Value::as_str)
                    .unwrap_or("stt")
                    .to_owned();
                let display_name = item
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned();
                let size_bytes = item.get("sizeBytes").and_then(Value::as_u64).unwrap_or(0);
                let required_files: Vec<&str> = item
                    .get("requiredFiles")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();

                let model_dir = self.config.models_dir.join(id);
                let mut all_present = !required_files.is_empty();
                let mut disk_bytes: u64 = 0;
                for req in &required_files {
                    let p = model_dir.join(req);
                    match fs::metadata(&p) {
                        Ok(meta) if meta.is_file() && meta.len() > 0 => {
                            disk_bytes = disk_bytes.saturating_add(meta.len());
                        }
                        _ => {
                            all_present = false;
                            break;
                        }
                    }
                }
                let (disk_status, downloaded_bytes) = if all_present {
                    (
                        VoiceLocalModelDiskStatus::Installed,
                        if size_bytes > 0 {
                            size_bytes
                        } else {
                            disk_bytes
                        },
                    )
                } else {
                    (VoiceLocalModelDiskStatus::NotInstalled, 0)
                };

                models.push(VoiceLocalModelView {
                    id: id.to_owned(),
                    stage,
                    display_name,
                    disk_status,
                    memory_status: VoiceLocalModelMemoryStatus::Unloaded,
                    size_bytes,
                    downloaded_bytes,
                    active_leases: 0,
                    error: None,
                });
            }
        }

        VoiceLocalModelsResponse {
            available: true,
            health: "ready".to_owned(),
            catalog_version,
            retention,
            error: None,
            models,
        }
    }

    /// Delete an installed model directory on disk when `voice-local` is idle (avoids
    /// bootstrapping Python just to delete files).
    pub fn delete_model_offline(&self, model_id: &str) -> ApiResult<Value> {
        if self.config.is_enterprise {
            return Err(ApiError::forbidden(
                "enterprise_voice_local_disabled",
                "Local voice runtime is disabled in enterprise space",
            ));
        }
        let trimmed = model_id.trim();
        if !is_allowed_catalog_model(trimmed) {
            return Err(ApiError::not_found(
                "voice_model_not_found",
                format!("Unknown catalog model '{model_id}'"),
            ));
        }
        let dir = self.config.models_dir.join(trimmed);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| {
                ApiError::unavailable(
                    "voice_model_delete_failed",
                    format!("Failed removing local voice model '{trimmed}': {e}"),
                )
            })?;
        }
        Ok(json!({
            "ok": true,
            "modelId": trimmed,
            "diskStatus": "not_installed",
        }))
    }

    /// Lazily bootstrap the Python + `sherpa-onnx` runtime (if needed), start `server.py` on
    /// loopback `127.0.0.1:<port>` with an ephemeral bearer token, wait for `/health`, and return
    /// the live endpoint.
    pub async fn ensure_running(&self) -> ApiResult<VoiceLocalEndpoint> {
        if self.config.is_enterprise {
            return Err(ApiError::forbidden(
                "enterprise_voice_local_disabled",
                "Local voice runtime is disabled in enterprise space",
            ));
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(ApiError::unavailable(
                "voice_local_shutting_down",
                "Local voice supervisor is shutting down",
            ));
        }

        // Fast path: already running.
        if let Some(ep) = self.running_endpoint().await {
            return Ok(ep);
        }

        // Bootstrap runtime & materialize embedded scripts before acquiring child lock.
        let launch_spec = self.ensure_runtime_installed().await?;
        let app_dir = self.materialize_app_scripts().await?;

        let mut guard = self.child.lock().await;
        if self.closed.load(Ordering::SeqCst) {
            return Err(ApiError::unavailable(
                "voice_local_shutting_down",
                "Local voice supervisor is shutting down",
            ));
        }
        if let Some(running) = guard.as_mut() {
            match running.child.try_wait() {
                Ok(None) => {
                    self.touch();
                    return Ok(running.endpoint.clone());
                }
                Ok(Some(_)) | Err(_) => {
                    *guard = None;
                }
            }
        }

        fs::create_dir_all(&self.config.models_dir).map_err(|e| {
            ApiError::unavailable(
                "voice_local_models_dir_error",
                format!(
                    "Failed creating voice models directory '{}': {e}",
                    self.config.models_dir.display()
                ),
            )
        })?;

        let port = match self.config.fixed_port {
            Some(p) => p,
            None => allocate_loopback_port()?,
        };
        let token = generate_ephemeral_token();
        let base_url = format!("http://127.0.0.1:{port}");

        let server_script = app_dir.join("server.py");
        let catalog_path = app_dir.join("catalog.json");

        let mut cmd = build_python_command(&launch_spec, &server_script);
        cmd.env("VOICE_LOCAL_HOST", "127.0.0.1")
            .env("VOICE_LOCAL_PORT", port.to_string())
            .env("VOICE_MODELS_DIR", &self.config.models_dir)
            .env("VOICE_CATALOG_PATH", &catalog_path)
            .env("BOTSEAT_VOICE_LOCAL_TOKEN", &token)
            .env("PYTHONUNBUFFERED", "1")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());

        let mut child = cmd.spawn().map_err(|e| {
            ApiError::unavailable(
                "voice_local_spawn_failed",
                format!("Failed spawning dynamic voice-local server: {e}"),
            )
        })?;

        if let Err(err) = self.wait_for_health(&mut child, &base_url).await {
            terminate_child(&mut child).await;
            return Err(err);
        }

        info!(
            pid = ?child.id(),
            port,
            models_dir = %self.config.models_dir.display(),
            "Dynamically started voice-local runtime on loopback"
        );

        let endpoint = VoiceLocalEndpoint {
            base_url,
            token: Some(token),
        };
        self.touch();
        *guard = Some(RunningChild {
            child,
            endpoint: endpoint.clone(),
        });
        Ok(endpoint)
    }

    async fn wait_for_health(&self, child: &mut Child, base_url: &str) -> ApiResult<()> {
        let deadline = Instant::now() + HEALTH_READY_TIMEOUT;
        let url = format!("{base_url}/health");
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return Err(ApiError::unavailable(
                    "voice_local_shutting_down",
                    "voice-local supervisor closed during startup",
                ));
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Err(ApiError::unavailable(
                        "voice_local_exited_early",
                        format!(
                            "voice-local exited prematurely with {status} before /health ready"
                        ),
                    ));
                }
                Ok(None) => {}
                Err(e) => {
                    return Err(ApiError::unavailable(
                        "voice_local_poll_error",
                        format!("Failed polling voice-local process: {e}"),
                    ));
                }
            }

            if let Ok(resp) = self.http.get(&url).send().await
                && resp.status().is_success()
            {
                return Ok(());
            }

            if Instant::now() >= deadline {
                return Err(ApiError::unavailable(
                    "voice_local_startup_timeout",
                    format!(
                        "Timed out after {:?} waiting for voice-local /health",
                        HEALTH_READY_TIMEOUT
                    ),
                ));
            }
            tokio::time::sleep(HEALTH_POLL_INTERVAL).await;
        }
    }

    async fn materialize_app_scripts(&self) -> ApiResult<PathBuf> {
        let app_dir = self.config.runtime_dir.join("app");
        let app_dir_clone = app_dir.clone();
        tokio::task::spawn_blocking(move || -> ApiResult<()> {
            fs::create_dir_all(&app_dir_clone).map_err(|e| {
                ApiError::unavailable(
                    "voice_local_runtime_dir_error",
                    format!("Failed creating voice-local app dir: {e}"),
                )
            })?;
            write_if_changed(&app_dir_clone.join("server.py"), EMBEDDED_SERVER_PY)?;
            write_if_changed(&app_dir_clone.join("runtime.py"), EMBEDDED_RUNTIME_PY)?;
            write_if_changed(&app_dir_clone.join("catalog.json"), EMBEDDED_CATALOG_JSON)?;
            Ok(())
        })
        .await
        .map_err(|e| ApiError::unavailable("voice_local_app_stage_failed", e.to_string()))??;
        Ok(app_dir)
    }

    async fn ensure_runtime_installed(&self) -> ApiResult<PythonLaunchSpec> {
        if let Some(override_py) = &self.config.python_override {
            return Ok(PythonLaunchSpec::Override {
                python_bin: override_py.clone(),
            });
        }

        let _bootstrap_guard = self.bootstrap_lock.lock().await;
        if self.closed.load(Ordering::SeqCst) {
            return Err(ApiError::unavailable(
                "voice_local_shutting_down",
                "Local voice supervisor is shutting down",
            ));
        }

        let stamp_path = self.config.runtime_dir.join(RUNTIME_READY_MARKER);
        if let Some(spec) = load_valid_runtime_stamp(&stamp_path) {
            return Ok(spec);
        }

        let pin = uv_pin_for_current_platform()?;
        let runtime_dir = self.config.runtime_dir.clone();
        fs::create_dir_all(&runtime_dir).map_err(|e| {
            ApiError::unavailable(
                "voice_local_runtime_dir_error",
                format!(
                    "Failed creating voice runtime directory '{}': {e}",
                    runtime_dir.display()
                ),
            )
        })?;

        info!(
            platform = pin.platform_key,
            runtime_dir = %runtime_dir.display(),
            "Bootstrapping on-demand voice-local Python + sherpa-onnx runtime"
        );

        let uv_bin = ensure_pinned_uv(&runtime_dir, pin).await?;
        if self.closed.load(Ordering::SeqCst) {
            return Err(ApiError::unavailable(
                "voice_local_shutting_down",
                "Local voice supervisor is shutting down",
            ));
        }

        let (glibc_ld, glibc_lib_dir) = if host_needs_bundled_glibc(pin.platform_key) {
            let (ld, dir) = ensure_bundled_glibc(&runtime_dir, pin.platform_key).await?;
            (Some(ld), Some(dir))
        } else {
            (None, None)
        };
        if self.closed.load(Ordering::SeqCst) {
            return Err(ApiError::unavailable(
                "voice_local_shutting_down",
                "Local voice supervisor is shutting down",
            ));
        }

        let python_dir = runtime_dir.join("python");
        let site_dir = runtime_dir.join("site");
        let site_staging = runtime_dir.join(format!(".site-{}", Uuid::new_v4().simple()));
        let cache_dir = runtime_dir.join("cache");
        fs::create_dir_all(&python_dir).map_err(|e| {
            ApiError::unavailable("voice_local_bootstrap_failed", format!("mkdir python: {e}"))
        })?;
        fs::create_dir_all(&site_staging).map_err(|e| {
            ApiError::unavailable(
                "voice_local_bootstrap_failed",
                format!("mkdir site staging: {e}"),
            )
        })?;
        fs::create_dir_all(&cache_dir).map_err(|e| {
            ApiError::unavailable("voice_local_bootstrap_failed", format!("mkdir cache: {e}"))
        })?;

        // 1. Install standalone CPython 3.12 via uv.
        let mut py_cmd = Command::new(&uv_bin);
        py_cmd
            .arg("python")
            .arg("install")
            .arg(pin.python_request)
            .env("UV_PYTHON_INSTALL_DIR", &python_dir)
            .env("UV_CACHE_DIR", &cache_dir)
            .env("UV_PYTHON_PREFERENCE", "only-managed")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let py_out = py_cmd.output().await.map_err(|e| {
            let _ = fs::remove_dir_all(&site_staging);
            ApiError::unavailable(
                "voice_local_bootstrap_failed",
                format!("Failed executing uv python install: {e}"),
            )
        })?;
        if !py_out.status.success() {
            let _ = fs::remove_dir_all(&site_staging);
            let stderr = String::from_utf8_lossy(&py_out.stderr);
            return Err(ApiError::unavailable(
                "voice_local_bootstrap_failed",
                format!(
                    "uv python install failed ({}): {}",
                    py_out.status,
                    truncate_tail(&stderr, 600)
                ),
            ));
        }
        if self.closed.load(Ordering::SeqCst) {
            let _ = fs::remove_dir_all(&site_staging);
            return Err(ApiError::unavailable(
                "voice_local_shutting_down",
                "Local voice supervisor is shutting down",
            ));
        }

        let python_bin = find_installed_python(&python_dir).ok_or_else(|| {
            let _ = fs::remove_dir_all(&site_staging);
            ApiError::unavailable(
                "voice_local_bootstrap_failed",
                format!(
                    "uv installed Python into '{}' but python3.12/python.exe was not found",
                    python_dir.display()
                ),
            )
        })?;
        let python_lib_dir = python_bin
            .parent()
            .and_then(Path::parent)
            .map(|p| p.join("lib"))
            .filter(|p| p.is_dir());

        // 2. Install pinned `sherpa-onnx` + `numpy` wheels into a clean staging directory
        //    so interrupted downloads or version upgrades never corrupt `<runtime_dir>/site`.
        let sherpa_spec = format!("sherpa-onnx=={SHERPA_ONNX_VERSION}");
        let numpy_spec = format!("numpy=={NUMPY_VERSION}");
        let mut pip_cmd = Command::new(&uv_bin);
        pip_cmd
            .arg("pip")
            .arg("install")
            .arg("--target")
            .arg(&site_staging)
            .arg("--only-binary")
            .arg(":all:");
        if glibc_ld.is_some() {
            // On musl Linux containers, target glibc manylinux wheels explicitly so uv does not
            // try to execute the glibc Python binary directly without ld-linux.
            pip_cmd
                .arg("--python-platform")
                .arg(pin.pip_platform)
                .arg("--python-version")
                .arg(PYTHON_VERSION);
        } else {
            pip_cmd.arg("--python").arg(&python_bin);
        }
        pip_cmd
            .arg(&sherpa_spec)
            .arg(&numpy_spec)
            .env("UV_PYTHON_INSTALL_DIR", &python_dir)
            .env("UV_CACHE_DIR", &cache_dir)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let pip_out = pip_cmd.output().await.map_err(|e| {
            let _ = fs::remove_dir_all(&site_staging);
            ApiError::unavailable(
                "voice_local_bootstrap_failed",
                format!("Failed executing uv pip install: {e}"),
            )
        })?;
        if !pip_out.status.success() {
            let _ = fs::remove_dir_all(&site_staging);
            let stderr = String::from_utf8_lossy(&pip_out.stderr);
            return Err(ApiError::unavailable(
                "voice_local_bootstrap_failed",
                format!(
                    "uv pip install sherpa-onnx/numpy failed ({}): {}",
                    pip_out.status,
                    truncate_tail(&stderr, 600)
                ),
            ));
        }

        // Clean uv wheel cache to keep disk usage minimal.
        let _ = fs::remove_dir_all(&cache_dir);
        if self.closed.load(Ordering::SeqCst) {
            let _ = fs::remove_dir_all(&site_staging);
            return Err(ApiError::unavailable(
                "voice_local_shutting_down",
                "Local voice supervisor is shutting down",
            ));
        }

        // 3. Verify `import numpy, sherpa_onnx` succeeds cleanly against staged site before swap.
        let staged_spec = PythonLaunchSpec::Managed {
            python_bin: python_bin.clone(),
            python_lib_dir: python_lib_dir.clone(),
            site_dir: site_staging.clone(),
            glibc_ld: glibc_ld.clone(),
            glibc_lib_dir: glibc_lib_dir.clone(),
        };
        let mut verify_cmd = build_python_eval_command(
            &staged_spec,
            "import numpy, sherpa_onnx; print(sherpa_onnx.__version__, numpy.__version__)",
        );
        verify_cmd
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let verify_out = verify_cmd.output().await.map_err(|e| {
            let _ = fs::remove_dir_all(&site_staging);
            ApiError::unavailable(
                "voice_local_verify_failed",
                format!("Failed running voice-local runtime verification: {e}"),
            )
        })?;
        if !verify_out.status.success() {
            let _ = fs::remove_dir_all(&site_staging);
            let stderr = String::from_utf8_lossy(&verify_out.stderr);
            return Err(ApiError::unavailable(
                "voice_local_verify_failed",
                format!(
                    "Bootstrapped voice-local runtime failed sherpa_onnx import check ({}): {}",
                    verify_out.status,
                    truncate_tail(&stderr, 600)
                ),
            ));
        }

        if site_dir.exists() {
            fs::remove_dir_all(&site_dir).map_err(|e| {
                let _ = fs::remove_dir_all(&site_staging);
                ApiError::unavailable(
                    "voice_local_bootstrap_failed",
                    format!("Failed clearing old site dir: {e}"),
                )
            })?;
        }
        fs::rename(&site_staging, &site_dir).map_err(|e| {
            let _ = fs::remove_dir_all(&site_staging);
            ApiError::unavailable(
                "voice_local_bootstrap_failed",
                format!("Failed finalizing site dir: {e}"),
            )
        })?;

        let launch_spec = PythonLaunchSpec::Managed {
            python_bin: python_bin.clone(),
            python_lib_dir: python_lib_dir.clone(),
            site_dir: site_dir.clone(),
            glibc_ld: glibc_ld.clone(),
            glibc_lib_dir: glibc_lib_dir.clone(),
        };

        let stamp = RuntimeStamp {
            stamp_version: RUNTIME_STAMP_VERSION.to_owned(),
            platform: pin.platform_key.to_owned(),
            uv_version: UV_VERSION.to_owned(),
            python_version: PYTHON_VERSION.to_owned(),
            sherpa_onnx_version: SHERPA_ONNX_VERSION.to_owned(),
            numpy_version: NUMPY_VERSION.to_owned(),
            python_bin,
            python_lib_dir,
            site_dir,
            glibc_ld,
            glibc_lib_dir,
        };
        let stamp_bytes = serde_json::to_vec_pretty(&stamp)
            .map_err(|e| ApiError::unavailable("voice_local_bootstrap_failed", e.to_string()))?;
        let tmp_stamp = runtime_dir.join(format!(".{RUNTIME_READY_MARKER}.tmp"));
        fs::write(&tmp_stamp, stamp_bytes).map_err(|e| {
            ApiError::unavailable("voice_local_bootstrap_failed", format!("write stamp: {e}"))
        })?;
        fs::rename(&tmp_stamp, &stamp_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_stamp);
            ApiError::unavailable("voice_local_bootstrap_failed", format!("rename stamp: {e}"))
        })?;

        info!(
            platform = pin.platform_key,
            sherpa_onnx = SHERPA_ONNX_VERSION,
            numpy = NUMPY_VERSION,
            "On-demand voice-local runtime bootstrapped and verified"
        );
        Ok(launch_spec)
    }

    /// Reap the managed `voice-local` subprocess if idle beyond `idle_timeout` and no active
    /// leases, active downloads, or `resident` retention policy require keeping it alive.
    pub async fn reap_if_idle(&self) -> bool {
        if self.config.is_enterprise {
            return false;
        }
        let elapsed = self
            .last_used
            .lock()
            .map(|ts| ts.elapsed())
            .unwrap_or_default();
        if elapsed < self.config.idle_timeout {
            return false;
        }

        let endpoint = {
            let mut guard = self.child.lock().await;
            let Some(running) = guard.as_mut() else {
                return false;
            };
            match running.child.try_wait() {
                Ok(Some(_)) | Err(_) => {
                    *guard = None;
                    return true;
                }
                Ok(None) => running.endpoint.clone(),
            }
        };

        // Check live server state before reaping: never kill mid-download, mid-lease, or resident.
        if self.is_busy_or_resident(&endpoint).await {
            self.touch();
            return false;
        }

        let mut guard = self.child.lock().await;
        let still_idle = self
            .last_used
            .lock()
            .map(|ts| ts.elapsed() >= self.config.idle_timeout)
            .unwrap_or(false);
        if !still_idle {
            return false;
        }
        if let Some(mut running) = guard.take() {
            info!(
                pid = ?running.child.id(),
                idle_secs = self.config.idle_timeout.as_secs(),
                "Reaping idle dynamic voice-local runtime process"
            );
            terminate_child(&mut running.child).await;
            return true;
        }
        false
    }

    async fn is_busy_or_resident(&self, endpoint: &VoiceLocalEndpoint) -> bool {
        let url = format!("{}/v1/models", endpoint.base_url);
        let mut req = self.http.get(&url);
        if let Some(tok) = endpoint.token.as_deref() {
            req = req.bearer_auth(tok);
        }
        let Ok(resp) = req.send().await else {
            // Child process is still alive (`try_wait == Ok(None)`), so treat transient HTTP
            // timeouts during heavy inference conservatively as busy rather than reaping.
            return true;
        };
        if !resp.status().is_success() {
            return true;
        }
        let Ok(val) = resp.json::<Value>().await else {
            return true;
        };
        if val.get("retention").and_then(Value::as_str) == Some("resident") {
            return true;
        }
        if let Some(models) = val.get("models").and_then(Value::as_array) {
            for m in models {
                if m.get("activeLeases").and_then(Value::as_u64).unwrap_or(0) > 0 {
                    return true;
                }
                if matches!(
                    m.get("diskStatus").and_then(Value::as_str),
                    Some("downloading" | "verifying")
                ) {
                    return true;
                }
            }
        }
        false
    }

    /// Spawn the background idle reaper + graceful shutdown watcher tied to `cancel`.
    /// Strictly returns `None` in enterprise space (0 background tasks).
    pub fn spawn_lifecycle_task(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> Option<JoinHandle<()>> {
        if self.config.is_enterprise {
            return None;
        }
        let sup = Arc::clone(self);
        Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(IDLE_CHECK_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        sup.shutdown().await;
                        break;
                    }
                    _ = ticker.tick() => {
                        let _ = sup.reap_if_idle().await;
                    }
                }
            }
        }))
    }

    /// Gracefully terminate any running `voice-local` subprocess (idempotent).
    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let mut guard = self.child.lock().await;
        if let Some(mut running) = guard.take() {
            info!(
                pid = ?running.child.id(),
                "Shutting down dynamic voice-local runtime process"
            );
            terminate_child(&mut running.child).await;
        }
    }
}

fn load_valid_runtime_stamp(stamp_path: &Path) -> Option<PythonLaunchSpec> {
    let raw = fs::read_to_string(stamp_path).ok()?;
    let stamp: RuntimeStamp = serde_json::from_str(&raw).ok()?;
    if stamp.stamp_version != RUNTIME_STAMP_VERSION {
        return None;
    }
    if !stamp.python_bin.is_file() || !stamp.site_dir.join("sherpa_onnx").is_dir() {
        return None;
    }
    if let Some(ld) = &stamp.glibc_ld {
        let lib_dir = stamp.glibc_lib_dir.as_ref()?;
        let ld_name = ld.file_name().and_then(|n| n.to_str())?;
        if !has_complete_glibc_bundle(lib_dir, ld_name) {
            return None;
        }
    }
    Some(PythonLaunchSpec::Managed {
        python_bin: stamp.python_bin,
        python_lib_dir: stamp.python_lib_dir,
        site_dir: stamp.site_dir,
        glibc_ld: stamp.glibc_ld,
        glibc_lib_dir: stamp.glibc_lib_dir,
    })
}

fn build_base_python_command(spec: &PythonLaunchSpec) -> Command {
    let mut cmd = match spec {
        PythonLaunchSpec::Override { python_bin } => Command::new(python_bin),
        PythonLaunchSpec::Managed {
            python_bin,
            python_lib_dir,
            glibc_ld: Some(ld),
            glibc_lib_dir: Some(glibc_dir),
            ..
        } => {
            let mut lib_path = glibc_dir.to_string_lossy().into_owned();
            if let Some(py_lib) = python_lib_dir {
                lib_path.push(':');
                lib_path.push_str(&py_lib.to_string_lossy());
            }
            let mut c = Command::new(ld);
            c.arg("--library-path").arg(lib_path).arg(python_bin);
            c
        }
        PythonLaunchSpec::Managed { python_bin, .. } => Command::new(python_bin),
    };

    cmd.env_clear();
    for key in SAFE_ENV_WHITELIST {
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            cmd.env(key, val);
        }
    }

    if let PythonLaunchSpec::Managed { site_dir, .. } = spec {
        cmd.env("PYTHONPATH", site_dir);
    }
    cmd
}

fn build_python_command(spec: &PythonLaunchSpec, script_path: &Path) -> Command {
    let mut cmd = build_base_python_command(spec);
    cmd.arg(script_path);
    cmd
}

fn build_python_eval_command(spec: &PythonLaunchSpec, code: &str) -> Command {
    let mut cmd = build_base_python_command(spec);
    cmd.arg("-c").arg(code);
    cmd
}

fn allocate_loopback_port() -> ApiResult<u16> {
    let listener = StdTcpListener::bind("127.0.0.1:0").map_err(|e| {
        ApiError::unavailable(
            "voice_local_port_bind_failed",
            format!("Failed allocating loopback port for voice-local: {e}"),
        )
    })?;
    let port = listener
        .local_addr()
        .map_err(|e| ApiError::unavailable("voice_local_port_bind_failed", e.to_string()))?
        .port();
    drop(listener);
    Ok(port)
}

fn generate_ephemeral_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn api_error_code(err: &ApiError) -> &str {
    match err {
        ApiError::Core(c) => c.code(),
        ApiError::Custom { code, .. } => code.as_str(),
        ApiError::RangeNotSatisfiable { .. } => "range_not_satisfiable",
    }
}

fn write_if_changed(path: &Path, content: &str) -> ApiResult<()> {
    if let Ok(existing) = fs::read_to_string(path)
        && existing == content
    {
        return Ok(());
    }
    let tmp = path.with_extension(format!("tmp.{}", Uuid::new_v4().simple()));
    fs::write(&tmp, content).map_err(|e| {
        ApiError::unavailable(
            "voice_local_app_stage_failed",
            format!("Failed writing '{}': {e}", path.display()),
        )
    })?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        ApiError::unavailable(
            "voice_local_app_stage_failed",
            format!("Failed replacing '{}': {e}", path.display()),
        )
    })?;
    Ok(())
}

fn find_installed_python(python_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(python_dir).ok()?;
    for entry in entries.flatten() {
        let root = entry.path();
        if !root.is_dir() {
            continue;
        }
        #[cfg(windows)]
        let candidates = [root.join("python.exe"), root.join("install/python.exe")];
        #[cfg(not(windows))]
        let candidates = [
            root.join("bin/python3.12"),
            root.join("bin/python3"),
            root.join("install/bin/python3.12"),
        ];
        for cand in candidates {
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

async fn ensure_pinned_uv(runtime_dir: &Path, pin: &UvAssetPin) -> ApiResult<PathBuf> {
    let bin_dir = runtime_dir.join("bin").join(UV_VERSION);
    let uv_path = bin_dir.join(pin.binary_name);
    if uv_path.is_file() {
        return Ok(uv_path);
    }

    fs::create_dir_all(&bin_dir).map_err(|e| {
        ApiError::unavailable(
            "voice_local_bootstrap_failed",
            format!("Failed creating uv bin dir: {e}"),
        )
    })?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| ApiError::unavailable("voice_local_download_failed", e.to_string()))?;

    let resp = client.get(pin.url).send().await.map_err(|e| {
        ApiError::unavailable(
            "voice_local_download_failed",
            format!("Failed downloading uv {}: {e}", UV_VERSION),
        )
    })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "voice_local_download_failed",
            format!("uv download returned HTTP {}", resp.status()),
        ));
    }
    let bytes = resp.bytes().await.map_err(|e| {
        ApiError::unavailable(
            "voice_local_download_failed",
            format!("Failed reading uv archive body: {e}"),
        )
    })?;

    let actual_sha = sha256_hex(&bytes);
    if !actual_sha.eq_ignore_ascii_case(pin.sha256) {
        return Err(ApiError::unavailable(
            "voice_local_integrity_failed",
            format!(
                "uv archive SHA-256 mismatch (expected {}, got {actual_sha})",
                pin.sha256
            ),
        ));
    }

    let is_zip = pin.is_zip;
    let binary_name = pin.binary_name.to_owned();
    let uv_path_clone = uv_path.clone();
    tokio::task::spawn_blocking(move || -> ApiResult<()> {
        let binary_bytes = if is_zip {
            extract_zip_binary(&bytes, &binary_name)?
        } else {
            extract_targz_binary(&bytes, &binary_name)?
        };
        let tmp = uv_path_clone.with_extension(format!("tmp.{}", Uuid::new_v4().simple()));
        fs::write(&tmp, &binary_bytes).map_err(|e| {
            ApiError::unavailable("voice_local_unpack_failed", format!("write uv: {e}"))
        })?;
        set_mode_0755(&tmp)?;
        if let Err(err) = fs::rename(&tmp, &uv_path_clone) {
            let _ = fs::remove_file(&tmp);
            if !uv_path_clone.is_file() {
                return Err(ApiError::unavailable(
                    "voice_local_unpack_failed",
                    format!("finalize uv: {err}"),
                ));
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))??;

    Ok(uv_path)
}

fn extract_targz_binary(bytes: &[u8], binary_name: &str) -> ApiResult<Vec<u8>> {
    let gz = GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(gz);
    for entry_res in archive
        .entries()
        .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))?
    {
        let mut entry = entry_res
            .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))?;
        if path.file_name().and_then(|n| n.to_str()) == Some(binary_name) {
            let mut out = Vec::new();
            entry
                .read_to_end(&mut out)
                .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))?;
            return Ok(out);
        }
    }
    Err(ApiError::unavailable(
        "voice_local_unpack_failed",
        format!("Binary '{binary_name}' not found in uv tar.gz archive"),
    ))
}

fn extract_zip_binary(bytes: &[u8], binary_name: &str) -> ApiResult<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))?;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))?;
        if file.is_dir() {
            continue;
        }
        let name = file
            .name()
            .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))?
            .replace('\\', "/");
        if name == binary_name || name.ends_with(&format!("/{binary_name}")) {
            let mut out = Vec::new();
            file.read_to_end(&mut out)
                .map_err(|e| ApiError::unavailable("voice_local_unpack_failed", e.to_string()))?;
            return Ok(out);
        }
    }
    Err(ApiError::unavailable(
        "voice_local_unpack_failed",
        format!("Binary '{binary_name}' not found in uv zip archive"),
    ))
}

async fn ensure_bundled_glibc(
    runtime_dir: &Path,
    platform_key: &str,
) -> ApiResult<(PathBuf, PathBuf)> {
    let pin = glibc_pin_for_platform(platform_key).ok_or_else(|| {
        ApiError::unavailable(
            "voice_local_platform_unsupported",
            format!("Unsupported platform '{platform_key}' for bundled glibc"),
        )
    })?;

    let lib_dir = runtime_dir.join(format!("glibc-{platform_key}-v2"));
    let ld_path = lib_dir.join(pin.ld_name);
    if has_complete_glibc_bundle(&lib_dir, pin.ld_name) {
        return Ok((ld_path, lib_dir));
    }

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| ApiError::unavailable("glibc_download_failed", e.to_string()))?;

    let mut pkg_debs: Vec<(&'static str, Vec<u8>)> = Vec::with_capacity(pin.packages.len());
    for pkg in pin.packages {
        let deb_bytes = match fetch_and_verify_deb(
            &client,
            pkg.package_name,
            pkg.pinned_deb_url,
            pkg.pinned_deb_sha256,
        )
        .await
        {
            Ok(b) => b,
            Err(err) if api_error_code(&err) == "glibc_deb_not_found" => {
                let (url, sha) =
                    resolve_latest_bookworm_pkg(&client, pin.deb_arch, pkg.package_name).await?;
                fetch_and_verify_deb(&client, pkg.package_name, &url, &sha).await?
            }
            Err(err) => return Err(err),
        };
        pkg_debs.push((pkg.package_name, deb_bytes));
    }

    let runtime_dir_clone = runtime_dir.to_path_buf();
    let ld_name = pin.ld_name.to_owned();
    let platform_owned = platform_key.to_owned();
    let lib_dir_clone = lib_dir.clone();
    tokio::task::spawn_blocking(move || -> ApiResult<()> {
        let staging = runtime_dir_clone.join(format!(
            ".glibc-{}-{}",
            platform_owned,
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&staging).map_err(|e| {
            ApiError::unavailable("glibc_unpack_failed", format!("mkdir staging: {e}"))
        })?;
        for (_pkg_name, deb_bytes) in pkg_debs {
            let (member_name, compressed) = match extract_deb_data_member(&deb_bytes) {
                Ok(v) => v,
                Err(err) => {
                    let _ = fs::remove_dir_all(&staging);
                    return Err(err);
                }
            };
            let tar_bytes =
                match decompress_data_tar(&member_name, &compressed, &runtime_dir_clone) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = fs::remove_dir_all(&staging);
                        return Err(err);
                    }
                };
            if let Err(err) = extract_glibc_shared_libs(&tar_bytes, &staging) {
                let _ = fs::remove_dir_all(&staging);
                return Err(err);
            }
        }
        if !has_complete_glibc_bundle(&staging, &ld_name) {
            let _ = fs::remove_dir_all(&staging);
            return Err(ApiError::unavailable(
                "glibc_unpack_failed",
                "Extracted Debian glibc/libstdc++/libgcc archives are missing required shared libraries",
            ));
        }

        if lib_dir_clone.exists() {
            let _ = fs::remove_dir_all(&lib_dir_clone);
        }
        if let Err(err) = fs::rename(&staging, &lib_dir_clone) {
            let _ = fs::remove_dir_all(&staging);
            if !has_complete_glibc_bundle(&lib_dir_clone, &ld_name) {
                return Err(ApiError::unavailable(
                    "glibc_unpack_failed",
                    format!("Failed finalizing glibc directory: {err}"),
                ));
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| ApiError::unavailable("glibc_unpack_failed", e.to_string()))??;

    Ok((ld_path, lib_dir))
}

fn has_complete_glibc_bundle(lib_dir: &Path, ld_name: &str) -> bool {
    lib_dir.join(ld_name).is_file()
        && lib_dir.join("libc.so.6").is_file()
        && lib_dir.join("libstdc++.so.6").is_file()
        && lib_dir.join("libgcc_s.so.1").is_file()
}

async fn fetch_and_verify_deb(
    client: &reqwest::Client,
    package_name: &str,
    url: &str,
    expected_sha256: &str,
) -> ApiResult<Vec<u8>> {
    let resp = client.get(url).send().await.map_err(|e| {
        ApiError::unavailable(
            "glibc_download_failed",
            format!("Failed downloading Debian {package_name} runtime: {e}"),
        )
    })?;
    if resp.status().as_u16() == 404 {
        return Err(ApiError::not_found(
            "glibc_deb_not_found",
            format!("Pinned Debian {package_name} archive URL returned 404"),
        ));
    }
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "glibc_download_failed",
            format!(
                "Debian {package_name} download returned HTTP {}",
                resp.status()
            ),
        ));
    }
    let bytes = resp.bytes().await.map_err(|e| {
        ApiError::unavailable(
            "glibc_download_failed",
            format!("Failed reading {package_name} body: {e}"),
        )
    })?;
    let actual_sha = sha256_hex(&bytes);
    if !actual_sha.eq_ignore_ascii_case(expected_sha256) {
        return Err(ApiError::unavailable(
            "glibc_integrity_failed",
            format!("Debian {package_name} runtime SHA-256 verification failed"),
        ));
    }
    Ok(bytes.to_vec())
}

async fn resolve_latest_bookworm_pkg(
    client: &reqwest::Client,
    deb_arch: &str,
    package_name: &str,
) -> ApiResult<(String, String)> {
    let index_url =
        format!("https://deb.debian.org/debian/dists/bookworm/main/binary-{deb_arch}/Packages.gz");
    let resp = client.get(&index_url).send().await.map_err(|e| {
        ApiError::unavailable(
            "glibc_index_failed",
            format!("Failed fetching Debian bookworm Packages.gz: {e}"),
        )
    })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "glibc_index_failed",
            format!("Debian Packages.gz returned HTTP {}", resp.status()),
        ));
    }
    let gz_bytes = resp.bytes().await.map_err(|e| {
        ApiError::unavailable("glibc_index_failed", format!("Read Packages.gz: {e}"))
    })?;
    let mut decoder = GzDecoder::new(Cursor::new(gz_bytes));
    let mut text = String::new();
    decoder.read_to_string(&mut text).map_err(|e| {
        ApiError::unavailable("glibc_index_failed", format!("Decompress Packages.gz: {e}"))
    })?;

    let mut in_pkg = false;
    let mut filename: Option<String> = None;
    let mut sha256: Option<String> = None;
    for line in text.lines() {
        if line.is_empty() {
            if in_pkg {
                break;
            }
            continue;
        }
        if let Some(pkg) = line.strip_prefix("Package:") {
            in_pkg = pkg.trim() == package_name;
            continue;
        }
        if !in_pkg {
            continue;
        }
        if let Some(val) = line.strip_prefix("Filename:") {
            filename = Some(val.trim().to_owned());
        } else if let Some(val) = line.strip_prefix("SHA256:") {
            sha256 = Some(val.trim().to_owned());
        }
    }

    let (Some(rel_path), Some(hash)) = (filename, sha256) else {
        return Err(ApiError::unavailable(
            "glibc_index_failed",
            format!("Could not resolve {package_name} package metadata from Debian bookworm index"),
        ));
    };
    Ok((
        format!(
            "https://deb.debian.org/debian/{}",
            rel_path.trim_start_matches('/')
        ),
        hash,
    ))
}

fn extract_deb_data_member(deb_bytes: &[u8]) -> ApiResult<(String, Vec<u8>)> {
    const AR_MAGIC: &[u8] = b"!<arch>\n";
    if deb_bytes.len() < AR_MAGIC.len() || &deb_bytes[..AR_MAGIC.len()] != AR_MAGIC {
        return Err(ApiError::unavailable(
            "glibc_deb_invalid",
            "Debian libc6 archive is not a valid ar archive",
        ));
    }
    let mut offset = AR_MAGIC.len();
    while offset + 60 <= deb_bytes.len() {
        let header = &deb_bytes[offset..offset + 60];
        if &header[58..60] != b"`\n" {
            return Err(ApiError::unavailable(
                "glibc_deb_invalid",
                "Corrupted ar header in Debian libc6 archive",
            ));
        }
        let name_raw = std::str::from_utf8(&header[0..16])
            .unwrap_or("")
            .trim()
            .trim_end_matches('/');
        let size_str = std::str::from_utf8(&header[48..58]).unwrap_or("").trim();
        let member_size: usize = size_str.parse().map_err(|_| {
            ApiError::unavailable("glibc_deb_invalid", "Invalid member size in libc6 archive")
        })?;
        let data_start = offset + 60;
        let data_end = data_start.saturating_add(member_size);
        if data_end > deb_bytes.len() {
            return Err(ApiError::unavailable(
                "glibc_deb_invalid",
                "Truncated member in Debian libc6 archive",
            ));
        }
        if name_raw.starts_with("data.tar") {
            return Ok((
                name_raw.to_owned(),
                deb_bytes[data_start..data_end].to_vec(),
            ));
        }
        offset = data_end + (member_size % 2);
    }
    Err(ApiError::unavailable(
        "glibc_deb_missing_data",
        "Debian libc6 package missing data.tar.* member",
    ))
}

fn decompress_data_tar(
    member_name: &str,
    compressed: &[u8],
    scratch_dir: &Path,
) -> ApiResult<Vec<u8>> {
    if member_name.ends_with(".gz") {
        let mut gz = GzDecoder::new(compressed);
        let mut out = Vec::new();
        gz.read_to_end(&mut out)
            .map_err(|e| ApiError::unavailable("glibc_unpack_failed", format!("gzip: {e}")))?;
        return Ok(out);
    }
    if member_name.ends_with(".xz") {
        let tmp_xz = scratch_dir.join(format!(".data-{}.tar.xz", Uuid::new_v4().simple()));
        fs::write(&tmp_xz, compressed)
            .map_err(|e| ApiError::unavailable("glibc_unpack_failed", format!("write xz: {e}")))?;
        let file = fs::File::open(&tmp_xz).map_err(|e| {
            let _ = fs::remove_file(&tmp_xz);
            ApiError::unavailable("glibc_unpack_failed", format!("open xz: {e}"))
        })?;
        let output = StdCommand::new("xzcat")
            .stdin(Stdio::from(file))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output();
        let _ = fs::remove_file(&tmp_xz);
        let output = output
            .map_err(|e| ApiError::unavailable("glibc_unpack_failed", format!("run xzcat: {e}")))?;
        if !output.status.success() {
            return Err(ApiError::unavailable(
                "glibc_unpack_failed",
                format!(
                    "xzcat exited with {}: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                ),
            ));
        }
        return Ok(output.stdout);
    }
    if member_name == "data.tar" {
        return Ok(compressed.to_vec());
    }
    Err(ApiError::unavailable(
        "glibc_unpack_failed",
        format!("Unsupported Debian data member compression '{member_name}'"),
    ))
}

fn is_safe_shared_lib_name(name: &str) -> bool {
    !name.is_empty()
        && name.contains(".so")
        && !name.ends_with(".py")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
}

fn extract_glibc_shared_libs(tar_bytes: &[u8], dest_dir: &Path) -> ApiResult<()> {
    let mut archive = tar::Archive::new(tar_bytes);
    let mut pending_symlinks: Vec<(String, String)> = Vec::new();
    for entry_res in archive
        .entries()
        .map_err(|e| ApiError::unavailable("glibc_unpack_failed", format!("tar: {e}")))?
    {
        let mut entry = entry_res
            .map_err(|e| ApiError::unavailable("glibc_unpack_failed", format!("entry: {e}")))?;
        let entry_type = entry.header().entry_type();
        let fname = {
            let path = entry
                .path()
                .map_err(|e| ApiError::unavailable("glibc_unpack_failed", format!("path: {e}")))?;
            let path_str = path.to_string_lossy();
            let is_gnu_lib = path_str.contains("linux-gnu/")
                && !path_str.contains("/gconv/")
                && !path_str.contains("/audit/");
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_gnu_lib || !is_safe_shared_lib_name(name) {
                continue;
            }
            name.to_owned()
        };

        if entry_type.is_symlink() {
            if let Ok(Some(link)) = entry.link_name() {
                let link_str = link.to_string_lossy();
                // Allow only same-directory relative symlinks (e.g. `libstdc++.so.6 -> libstdc++.so.6.0.30`).
                if is_safe_shared_lib_name(&link_str) {
                    pending_symlinks.push((fname, link_str.into_owned()));
                }
            }
            continue;
        }
        if !entry_type.is_file() {
            continue;
        }
        let target = dest_dir.join(&fname);
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .map_err(|e| ApiError::unavailable("glibc_unpack_failed", format!("read: {e}")))?;
        fs::write(&target, &buf)
            .map_err(|e| ApiError::unavailable("glibc_unpack_failed", format!("write: {e}")))?;
        set_mode_0755(&target)?;
    }

    for (alias_name, target_name) in pending_symlinks {
        let target_path = dest_dir.join(&target_name);
        let alias_path = dest_dir.join(&alias_name);
        if !target_path.is_file() || alias_path.exists() {
            continue;
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target_name, &alias_path).map_err(|e| {
                ApiError::unavailable("glibc_unpack_failed", format!("symlink {alias_name}: {e}"))
            })?;
        }
        #[cfg(not(unix))]
        {
            fs::copy(&target_path, &alias_path).map_err(|e| {
                ApiError::unavailable("glibc_unpack_failed", format!("copy {alias_name}: {e}"))
            })?;
        }
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn truncate_tail(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let tail: String = trimmed
        .chars()
        .rev()
        .take(max_chars)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("...{tail}")
}

fn set_mode_0755(path: &Path) -> ApiResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| {
            ApiError::unavailable(
                "voice_local_unpack_failed",
                format!(
                    "Failed setting executable permissions on '{}': {e}",
                    path.display()
                ),
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

async fn terminate_child(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // Send SIGTERM asynchronously so server.py shuts down cleanly without blocking Tokio.
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        if tokio::time::timeout(SHUTDOWN_GRACE_PERIOD, child.wait())
            .await
            .is_ok()
        {
            return;
        }
    }

    if let Err(err) = child.start_kill() {
        warn!(error = %err, "Failed sending kill to dynamic voice-local child");
    }
    let _ = tokio::time::timeout(SHUTDOWN_GRACE_PERIOD, child.wait()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn enterprise_supervisor_never_starts_or_spawns_lifecycle_task() {
        let tmp = TempDir::new().unwrap();
        let sup = Arc::new(VoiceLocalSupervisor::new(VoiceLocalRuntimeConfig {
            is_enterprise: true,
            models_dir: tmp.path().join("models"),
            runtime_dir: tmp.path().join("runtime"),
            idle_timeout: Duration::from_secs(60),
            python_override: Some(PathBuf::from("python3")),
            fixed_port: None,
        }));
        assert!(sup.is_enterprise());
        assert!(sup.spawn_lifecycle_task(CancellationToken::new()).is_none());
        let err = sup.ensure_running().await.unwrap_err();
        assert_eq!(api_error_code(&err), "enterprise_voice_local_disabled");
        assert!(sup.running_endpoint().await.is_none());
    }

    #[tokio::test]
    async fn standby_models_reflect_disk_without_spawning_process() {
        let tmp = TempDir::new().unwrap();
        let models_dir = tmp.path().join("models");
        fs::create_dir_all(models_dir.join("silero-vad-v5")).unwrap();
        fs::write(
            models_dir.join("silero-vad-v5/silero_vad.onnx"),
            b"onnx-bytes",
        )
        .unwrap();

        let sup = VoiceLocalSupervisor::new(VoiceLocalRuntimeConfig {
            is_enterprise: false,
            models_dir,
            runtime_dir: tmp.path().join("runtime"),
            idle_timeout: Duration::from_secs(60),
            python_override: Some(PathBuf::from("python3")),
            fixed_port: None,
        });

        let view = sup.standby_models_response(VoiceRetentionPolicy::Balanced);
        assert!(view.available);
        assert_eq!(view.health, "ready");
        assert_eq!(view.models.len(), 4);
        assert!(sup.running_endpoint().await.is_none());

        let silero = view
            .models
            .iter()
            .find(|m| m.id == "silero-vad-v5")
            .expect("silero model in catalog");
        assert_eq!(silero.disk_status, VoiceLocalModelDiskStatus::Installed);

        let sv = view
            .models
            .iter()
            .find(|m| m.id == "sensevoice-small-int8")
            .expect("sensevoice model in catalog");
        assert_eq!(sv.disk_status, VoiceLocalModelDiskStatus::NotInstalled);
    }

    #[tokio::test]
    async fn managed_supervisor_starts_on_demand_and_shuts_down_cleanly() {
        // Requires python3 in PATH (available on macOS/Linux/CI).
        if StdCommand::new("python3")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
        {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let sup = Arc::new(VoiceLocalSupervisor::new(VoiceLocalRuntimeConfig {
            is_enterprise: false,
            models_dir: tmp.path().join("models"),
            runtime_dir: tmp.path().join("runtime"),
            idle_timeout: Duration::from_secs(60),
            python_override: Some(PathBuf::from("python3")),
            fixed_port: None,
        }));

        // Idle at startup: 0 processes
        assert!(sup.running_endpoint().await.is_none());

        let ep = sup.ensure_running().await.expect("lazy spawn voice-local");
        assert!(ep.base_url.starts_with("http://127.0.0.1:"));
        assert!(ep.token.as_deref().is_some_and(|t| t.len() == 64));

        // Second call reuses the same running process
        let ep2 = sup
            .ensure_running()
            .await
            .expect("reuse running voice-local");
        assert_eq!(ep.base_url, ep2.base_url);
        assert_eq!(ep.token, ep2.token);

        // Verify live /v1/models responds with bearer auth
        let http = reqwest::Client::new();
        let resp = http
            .get(format!("{}/v1/models", ep.base_url))
            .bearer_auth(ep.token.as_deref().unwrap())
            .send()
            .await
            .expect("call /v1/models");
        assert!(resp.status().is_success());

        // Shutdown terminates process cleanly
        sup.shutdown().await;
        assert!(sup.running_endpoint().await.is_none());
    }

    #[test]
    fn delete_model_offline_enforces_enterprise_and_catalog_guards() {
        let tmp = TempDir::new().unwrap();
        let models_dir = tmp.path().join("models");
        fs::create_dir_all(models_dir.join("silero-vad-v5")).unwrap();
        fs::write(models_dir.join("silero-vad-v5/silero_vad.onnx"), b"onnx").unwrap();
        let outside = tmp.path().join("keep");
        fs::create_dir_all(&outside).unwrap();

        let ent_sup = VoiceLocalSupervisor::new(VoiceLocalRuntimeConfig {
            is_enterprise: true,
            models_dir: models_dir.clone(),
            runtime_dir: tmp.path().join("runtime"),
            idle_timeout: Duration::from_secs(60),
            python_override: None,
            fixed_port: None,
        });
        let err = ent_sup.delete_model_offline("silero-vad-v5").unwrap_err();
        assert_eq!(api_error_code(&err), "enterprise_voice_local_disabled");
        assert!(models_dir.join("silero-vad-v5").exists());

        let personal_sup = VoiceLocalSupervisor::new(VoiceLocalRuntimeConfig {
            is_enterprise: false,
            models_dir: models_dir.clone(),
            runtime_dir: tmp.path().join("runtime"),
            idle_timeout: Duration::from_secs(60),
            python_override: None,
            fixed_port: None,
        });
        let trav = personal_sup.delete_model_offline("../keep").unwrap_err();
        assert_eq!(api_error_code(&trav), "voice_model_not_found");
        assert!(outside.exists());

        let ok = personal_sup.delete_model_offline("silero-vad-v5").unwrap();
        assert_eq!(ok["ok"], true);
        assert!(!models_dir.join("silero-vad-v5").exists());
    }

    #[test]
    fn extract_glibc_shared_libs_materializes_safe_symlinks_and_skips_unsafe_entries() {
        let mut tar_buf = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_buf);

            // Regular shared lib
            let payload = b"ELF-libstdc++";
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(payload.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            builder
                .append_data(
                    &mut hdr,
                    "usr/lib/x86_64-linux-gnu/libstdc++.so.6.0.30",
                    &payload[..],
                )
                .unwrap();

            // GDB helper python script must be skipped
            let py_payload = b"# gdb";
            let mut py_hdr = tar::Header::new_gnu();
            py_hdr.set_size(py_payload.len() as u64);
            py_hdr.set_mode(0o644);
            py_hdr.set_cksum();
            builder
                .append_data(
                    &mut py_hdr,
                    "usr/lib/x86_64-linux-gnu/libstdc++.so.6.0.30-gdb.py",
                    &py_payload[..],
                )
                .unwrap();

            // Valid same-dir symlink `libstdc++.so.6 -> libstdc++.so.6.0.30`
            let mut sym_hdr = tar::Header::new_gnu();
            sym_hdr.set_entry_type(tar::EntryType::Symlink);
            sym_hdr.set_size(0);
            sym_hdr.set_mode(0o777);
            builder
                .append_link(
                    &mut sym_hdr,
                    "usr/lib/x86_64-linux-gnu/libstdc++.so.6",
                    "libstdc++.so.6.0.30",
                )
                .unwrap();

            // Traversal symlink must be ignored
            let mut bad_sym = tar::Header::new_gnu();
            bad_sym.set_entry_type(tar::EntryType::Symlink);
            bad_sym.set_size(0);
            bad_sym.set_mode(0o777);
            builder
                .append_link(
                    &mut bad_sym,
                    "usr/lib/x86_64-linux-gnu/libevil.so.1",
                    "../../etc/passwd",
                )
                .unwrap();

            builder.finish().unwrap();
        }

        let tmp = TempDir::new().unwrap();
        extract_glibc_shared_libs(&tar_buf, tmp.path()).unwrap();

        assert!(tmp.path().join("libstdc++.so.6.0.30").is_file());
        assert!(tmp.path().join("libstdc++.so.6").is_file());
        assert!(!tmp.path().join("libstdc++.so.6.0.30-gdb.py").exists());
        assert!(!tmp.path().join("libevil.so.1").exists());
    }
}

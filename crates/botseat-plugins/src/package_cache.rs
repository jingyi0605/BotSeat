//! Content-addressed plugin package materialization cache (`PluginPackageCache`),
//! template variable substitution (`${PLUGIN_ROOT}`, `${FIELD_NAME}`), and generic
//! cross-platform runtime prerequisite downloader/verifier (`ManagedRuntimeCache`) (`Spec 010.6`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, SystemTime};

use botseat_core::CoreError;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tar::Archive;
use url::Url;

use crate::manifest::{
    PluginConnectorDef, PluginManifest, RuntimeAssetPin, RuntimeAssetSource,
    extract_validated_package_to_dir, safe_package_path, sha256_hex_bytes, validate_zip_package,
};

const MAX_RUNTIME_ENTRIES: usize = 20_000;
const RUNTIME_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);

/// Materialized content-addressed package directory on disk (contains package files only, NEVER secrets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializedPluginPackage {
    pub root_dir: PathBuf,
    pub sha256: String,
}

/// Content-addressed on-disk cache for extracted plugin packages (`<plugin_state_root>/_packages/<sha256>/`).
#[derive(Debug, Clone)]
pub struct PluginPackageCache {
    root: PathBuf,
}

impl PluginPackageCache {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Default cache rooted under `<plugin_state_root>/_packages`.
    pub fn from_state_root(plugin_state_root: &Path) -> Self {
        Self::new(plugin_state_root.join("_packages"))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Extract a validated ZIP archive into `<root>/<sha256>/` atomically (idempotent on cache hit).
    pub fn materialize_zip(
        &self,
        zip_bytes: &[u8],
    ) -> Result<MaterializedPluginPackage, CoreError> {
        let pkg = validate_zip_package(zip_bytes, &BTreeSet::new())?;
        let digest = pkg.package_sha256.clone();
        fs::create_dir_all(&self.root).map_err(|e| {
            CoreError::unavailable(
                "plugin_cache_io",
                format!("Failed creating package cache root: {e}"),
            )
        })?;
        set_mode_0700(&self.root);

        let dest = self.root.join(&digest);
        let marker = dest.join(".package.json");
        if dest.is_dir() && marker.is_file() {
            let canonical = fs::canonicalize(&dest).unwrap_or(dest);
            return Ok(MaterializedPluginPackage {
                root_dir: canonical,
                sha256: digest,
            });
        }

        let staging = self.root.join(format!(
            ".staging-{}-{}",
            &digest[..12],
            botseat_core::new_uuid_v7().simple()
        ));
        let extract_res = (|| -> Result<PathBuf, CoreError> {
            extract_validated_package_to_dir(&pkg, &staging)?;
            let marker_bytes = serde_json::to_vec(&json!({
                "pluginKey": pkg.manifest.key,
                "version": pkg.manifest.version,
                "sha256": digest,
                "fileCount": pkg.files.len(),
            }))
            .unwrap_or_else(|_| b"{}".to_vec());
            fs::write(staging.join(".package.json"), marker_bytes).map_err(|e| {
                CoreError::unavailable(
                    "plugin_cache_io",
                    format!("Failed writing package marker: {e}"),
                )
            })?;
            if dest.exists() {
                // Another task finished first; verify marker and reuse.
                if marker.is_file() {
                    let _ = fs::remove_dir_all(&staging);
                    return Ok(fs::canonicalize(&dest).unwrap_or(dest));
                }
                let _ = fs::remove_dir_all(&dest);
            }
            fs::rename(&staging, &dest).map_err(|e| {
                CoreError::unavailable(
                    "plugin_cache_io",
                    format!("Failed committing materialized plugin package: {e}"),
                )
            })?;
            Ok(fs::canonicalize(&dest).unwrap_or(dest))
        })();

        match extract_res {
            Ok(root_dir) => Ok(MaterializedPluginPackage {
                root_dir,
                sha256: digest,
            }),
            Err(err) => {
                let _ = fs::remove_dir_all(&staging);
                Err(err)
            }
        }
    }
}

/// Replace `${VAR_NAME}` placeholders in `raw` using `vars`. Unknown placeholders remain unchanged.
pub fn substitute_template(raw: &str, vars: &BTreeMap<String, String>) -> String {
    if !raw.contains("${") || vars.is_empty() {
        return raw.to_owned();
    }
    let re = Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}").unwrap();
    re.replace_all(raw, |caps: &regex::Captures<'_>| {
        let key = &caps[1];
        vars.get(key).cloned().unwrap_or_else(|| caps[0].to_owned())
    })
    .into_owned()
}

/// Resolved launch specification for a local `stdio` MCP connector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStdioLaunch {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
}

/// Build template variables from non-secret manifest/connector field defaults, `PLUGIN_ROOT`,
/// connection `values`, and optional decrypted `secrets` (callers persisting specs to disk MUST
/// pass `&json!({})` as `secrets` so plaintext secrets are never written to disk).
pub fn build_template_vars(
    plugin_root: Option<&Path>,
    conn_config: &Value,
    secrets: &Value,
) -> BTreeMap<String, String> {
    build_template_vars_with_defaults(plugin_root, conn_config, None, None, secrets)
}

/// Build template variables including lowest-precedence non-secret field defaults from
/// `manifest.setup_fields` and `conn_def.setup.fields`.
pub fn build_template_vars_with_defaults(
    plugin_root: Option<&Path>,
    conn_config: &Value,
    conn_def: Option<&PluginConnectorDef>,
    manifest: Option<&PluginManifest>,
    secrets: &Value,
) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    // 1. Lowest precedence: non-secret default values declared on setup fields
    if let Some(m) = manifest {
        for f in &m.setup_fields {
            if !f.secret
                && let Some(ref def_val) = f.default
                && let Some(s) = scalar_to_string(def_val)
            {
                vars.insert(f.name.clone(), s);
            }
        }
    }
    if let Some(def) = conn_def
        && let Some(ref setup) = def.setup
    {
        for f in &setup.fields {
            if !f.secret
                && let Some(ref def_val) = f.default
                && let Some(s) = scalar_to_string(def_val)
            {
                vars.insert(f.name.clone(), s);
            }
        }
    }
    // 2. PLUGIN_ROOT
    if let Some(root) = plugin_root {
        vars.insert("PLUGIN_ROOT".to_owned(), root.display().to_string());
    }
    // 3. Configured non-secret values
    if let Some(vals) = conn_config.get("values").and_then(Value::as_object) {
        for (k, v) in vals {
            if let Some(s) = scalar_to_string(v) {
                vars.insert(k.clone(), s);
            }
        }
    }
    // 4. Optional decrypted secrets (in-memory only!)
    if let Some(secs) = secrets.as_object() {
        for (k, v) in secs {
            if matches!(k.as_str(), "env" | "headers" | "oauth") {
                continue;
            }
            if let Some(s) = scalar_to_string(v) {
                vars.insert(k.clone(), s);
            }
        }
    }
    vars
}

/// Resolve a `stdio` connector's command, args, cwd, and child environment with `${PLUGIN_ROOT}`,
/// setup field defaults & values, encrypted `secrets.env`, and optional `BOTSEAT_RUNTIME_*` paths.
pub fn resolve_stdio_connector_launch(
    conn_config: &Value,
    conn_def: Option<&PluginConnectorDef>,
    secrets: &Value,
    plugin_root: Option<&Path>,
    runtime_env: &BTreeMap<String, String>,
) -> Option<ResolvedStdioLaunch> {
    resolve_stdio_connector_launch_with_manifest(
        conn_config,
        conn_def,
        None,
        secrets,
        plugin_root,
        runtime_env,
    )
}

pub fn resolve_stdio_connector_launch_with_manifest(
    conn_config: &Value,
    conn_def: Option<&PluginConnectorDef>,
    manifest: Option<&PluginManifest>,
    secrets: &Value,
    plugin_root: Option<&Path>,
    runtime_env: &BTreeMap<String, String>,
) -> Option<ResolvedStdioLaunch> {
    let raw_cmd = conn_config
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            conn_def
                .and_then(|d| d.command.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })?;

    let raw_args: Vec<String> = conn_config
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .or_else(|| conn_def.map(|d| d.args.clone()))
        .unwrap_or_default();

    let vars =
        build_template_vars_with_defaults(plugin_root, conn_config, conn_def, manifest, secrets);
    let command = substitute_template(&raw_cmd, &vars);
    let args = raw_args
        .into_iter()
        .map(|a| substitute_template(&a, &vars))
        .collect();

    let raw_cwd = conn_config
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            conn_def
                .and_then(|d| d.cwd.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    let cwd = match raw_cwd {
        Some(c) => Some(PathBuf::from(substitute_template(&c, &vars))),
        None => plugin_root.map(Path::to_path_buf),
    };

    let mut env = BTreeMap::new();
    // 1. Non-secret values configured on the connection
    if let Some(vals) = conn_config.get("values").and_then(Value::as_object) {
        for (k, v) in vals {
            if let Some(s) = scalar_to_string(v) {
                env.insert(k.clone(), s);
            }
        }
    }
    // 2. Manifest-level connector env mappings (substituted with `${FIELD}` / `${PLUGIN_ROOT}`)
    if let Some(def) = conn_def {
        for (k, v) in &def.env {
            env.insert(k.clone(), substitute_template(v, &vars));
        }
    }
    // 3. Decrypted custom MCP `secrets.env` and top-level secret fields
    if let Some(em) = secrets.get("env").and_then(Value::as_object) {
        for (k, v) in em {
            if let Some(s) = v.as_str() {
                env.insert(k.clone(), substitute_template(s, &vars));
            }
        }
    }
    if let Some(secs) = secrets.as_object() {
        for (k, v) in secs {
            if matches!(k.as_str(), "env" | "headers" | "oauth") {
                continue;
            }
            if let Some(s) = scalar_to_string(v) {
                env.insert(k.clone(), s);
            }
        }
    }
    if let Some(root) = plugin_root {
        env.insert("BOTSEAT_PLUGIN_ROOT".to_owned(), root.display().to_string());
    }
    for (k, v) in runtime_env {
        env.insert(k.clone(), v.clone());
    }

    Some(ResolvedStdioLaunch {
        command,
        args,
        cwd,
        env,
    })
}

fn scalar_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(if *b { "true" } else { "false" }.to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Return the canonical `<os>-<arch>` platform key matching standard Node runtime conventions.
pub fn current_runtime_platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("windows", "x86_64") => "win32-x64",
        ("windows", "aarch64") => "win32-arm64",
        _ => "unknown",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeMarker {
    archive_sha256: String,
    entry_rel_path: String,
    entry_sha256: String,
}

#[derive(Debug, Clone)]
struct MemoizedRuntimeEntry {
    entry_abs: PathBuf,
    archive_sha256: String,
    len: u64,
    modified: Option<SystemTime>,
}

type MemoMap = StdMutex<HashMap<(PathBuf, String), MemoizedRuntimeEntry>>;
type SingleflightMap = StdMutex<HashMap<(PathBuf, String), Arc<tokio::sync::Mutex<()>>>>;

static RUNTIME_VERIFY_MEMO: OnceLock<MemoMap> = OnceLock::new();
static RUNTIME_SINGLEFLIGHT: OnceLock<SingleflightMap> = OnceLock::new();

fn runtime_memo() -> &'static MemoMap {
    RUNTIME_VERIFY_MEMO.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn singleflight_lock_for(root: &Path, key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let map = RUNTIME_SINGLEFLIGHT.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().expect("runtime singleflight map");
    Arc::clone(
        guard
            .entry((root.to_path_buf(), key.to_owned()))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

fn source_cache_key(source: &RuntimeAssetSource) -> String {
    sha256_hex_bytes(serde_json::to_string(source).unwrap_or_default().as_bytes())
}

fn runtime_asset_sources_for_pin(asset: &RuntimeAssetPin) -> Vec<RuntimeAssetSource> {
    if !asset.sources.is_empty() {
        asset.sources.values().cloned().collect()
    } else if !asset.url.is_empty() {
        vec![RuntimeAssetSource {
            url: asset.url.clone(),
            sha256: asset.sha256.clone(),
            max_bytes: asset.max_bytes,
            max_extracted_bytes: Some(asset.max_bytes.saturating_mul(4)),
            format: if asset.url.ends_with(".tar.gz") || asset.url.ends_with(".tgz") {
                "tar.gz".to_owned()
            } else {
                "file".to_owned()
            },
            path: Some(asset.name.clone()),
            executable: true,
        }]
    } else {
        Vec::new()
    }
}

/// Generic cross-platform managed runtime prerequisite cache (`<plugin_state_root>/_runtime/managed/`).
#[derive(Debug, Clone)]
pub struct ManagedRuntimeCache {
    root: PathBuf,
    allow_insecure_http_for_tests: bool,
}

impl ManagedRuntimeCache {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            allow_insecure_http_for_tests: false,
        }
    }

    pub fn from_state_root(plugin_state_root: &Path) -> Self {
        Self::new(plugin_state_root.join("_runtime").join("managed"))
    }

    /// Collect the content-addressed cache keys referenced by `assets` across all platforms.
    pub fn asset_source_keys(assets: &[RuntimeAssetPin]) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for asset in assets {
            for src in runtime_asset_sources_for_pin(asset) {
                keys.insert(source_cache_key(&src));
            }
        }
        keys
    }

    /// Remove cached runtime directories for `assets` whose keys are not in `keep_keys`,
    /// evicting their in-process memo entries as well.
    pub fn remove_assets(&self, assets: &[RuntimeAssetPin], keep_keys: &BTreeSet<String>) -> usize {
        let mut removed = 0usize;
        let keys = Self::asset_source_keys(assets);
        for key in keys {
            if keep_keys.contains(&key) {
                continue;
            }
            if let Ok(mut memo) = runtime_memo().lock() {
                memo.remove(&(self.root.clone(), key.clone()));
            }
            let dest = self.root.join(&key);
            if dest.exists() && fs::remove_dir_all(&dest).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    #[cfg(test)]
    pub(crate) fn with_allow_http_for_tests(mut self) -> Self {
        self.allow_insecure_http_for_tests = true;
        self
    }

    /// Resolve all declared `runtime_assets` for the current platform and return
    /// `BOTSEAT_RUNTIME_<UPPER_NAME> -> <verified path>` environment bindings.
    pub async fn resolve(
        &self,
        assets: &[RuntimeAssetPin],
    ) -> Result<BTreeMap<String, String>, CoreError> {
        self.resolve_for_platform(assets, current_runtime_platform_key())
            .await
    }

    pub async fn resolve_for_platform(
        &self,
        assets: &[RuntimeAssetPin],
        platform: &str,
    ) -> Result<BTreeMap<String, String>, CoreError> {
        let mut env = BTreeMap::new();
        for asset in assets {
            let source = if !asset.sources.is_empty() {
                match asset.sources.get(platform) {
                    Some(s) => s.clone(),
                    None if asset.optional => continue,
                    None => {
                        return Err(CoreError::unavailable(
                            "runtime_asset_missing",
                            format!(
                                "Plugin requires runtime asset '{}' which has no source for platform '{platform}'",
                                asset.name
                            ),
                        ));
                    }
                }
            } else {
                RuntimeAssetSource {
                    url: asset.url.clone(),
                    sha256: asset.sha256.clone(),
                    max_bytes: asset.max_bytes,
                    max_extracted_bytes: Some(asset.max_bytes.saturating_mul(4)),
                    format: if asset.url.ends_with(".tar.gz") || asset.url.ends_with(".tgz") {
                        "tar.gz".to_owned()
                    } else {
                        "file".to_owned()
                    },
                    path: Some(asset.name.clone()),
                    executable: true,
                }
            };

            let entry_path = self.ensure_source(&asset.name, &source).await?;
            let env_key = format!("BOTSEAT_RUNTIME_{}", sanitize_env_suffix(&asset.name));
            env.insert(env_key, entry_path.display().to_string());
        }
        Ok(env)
    }

    async fn ensure_source(
        &self,
        asset_name: &str,
        source: &RuntimeAssetSource,
    ) -> Result<PathBuf, CoreError> {
        fs::create_dir_all(&self.root).map_err(|e| {
            CoreError::unavailable(
                "runtime_cache_io",
                format!("Failed creating runtime cache dir: {e}"),
            )
        })?;
        set_mode_0700(&self.root);

        let key = source_cache_key(source);
        let dest = self.root.join(&key);

        // Fast path: check in-process verified memo (avoids re-hashing large binaries on every poll/invoke)
        if let Some(memo_path) = self.check_memo(&key, &dest, source) {
            return Ok(memo_path);
        }

        // Coalesce concurrent cold downloads / verifications for the same asset via singleflight lock
        let sf_lock = singleflight_lock_for(&self.root, &key);
        let _sf_guard = sf_lock.lock().await;

        if let Some(memo_path) = self.check_memo(&key, &dest, source) {
            return Ok(memo_path);
        }
        if let Some(verified) = self.verify_cached(&dest, source)? {
            self.record_memo(&key, &verified, source);
            return Ok(verified);
        }

        let bytes = self.download_verified_bytes(asset_name, source).await?;
        let staging = self.root.join(format!(
            ".staging-{}-{}",
            &key[..12],
            botseat_core::new_uuid_v7().simple()
        ));
        let install_res = (|| -> Result<PathBuf, CoreError> {
            fs::create_dir_all(&staging).map_err(|e| {
                CoreError::unavailable("runtime_cache_io", format!("Failed creating staging: {e}"))
            })?;
            set_mode_0700(&staging);

            let entry_rel = match source.path.as_deref() {
                Some(p) => safe_package_path(p)?,
                None => safe_package_path(asset_name)?,
            };

            if source.format == "tar.gz" {
                let max_extracted = source
                    .max_extracted_bytes
                    .unwrap_or_else(|| source.max_bytes.saturating_mul(6).max(64 * 1024 * 1024));
                extract_tar_gz_safely(&bytes, &staging, max_extracted)?;
            } else {
                let out_path = staging.join(&entry_rel);
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
                }
                fs::write(&out_path, &bytes)
                    .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
            }

            let canonical_staging = fs::canonicalize(&staging)
                .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
            let entry_abs = fs::canonicalize(staging.join(&entry_rel)).map_err(|_| {
                CoreError::validation(
                    "runtime_asset_entry_missing",
                    format!("Runtime asset '{asset_name}' missing entry '{entry_rel}'"),
                )
            })?;
            if !entry_abs.starts_with(&canonical_staging) || !entry_abs.is_file() {
                return Err(CoreError::validation(
                    "unsafe_package_path",
                    format!("Runtime asset '{asset_name}' entry escapes cache directory"),
                ));
            }
            if source.executable {
                set_mode_0700(&entry_abs);
            }
            let entry_sha256 = sha256_file(&entry_abs)?;
            let marker = RuntimeMarker {
                archive_sha256: source.sha256.to_ascii_lowercase(),
                entry_rel_path: entry_rel,
                entry_sha256,
            };
            fs::write(
                staging.join(".runtime.json"),
                serde_json::to_vec(&marker).unwrap_or_default(),
            )
            .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;

            if dest.exists() {
                if let Some(v) = self.verify_cached(&dest, source)? {
                    let _ = fs::remove_dir_all(&staging);
                    return Ok(v);
                }
                let _ = fs::remove_dir_all(&dest);
            }
            fs::rename(&staging, &dest)
                .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
            self.verify_cached(&dest, source)?.ok_or_else(|| {
                CoreError::unavailable(
                    "runtime_cache_corrupt",
                    format!("Failed verifying committed runtime asset '{asset_name}'"),
                )
            })
        })();

        match install_res {
            Ok(p) => {
                self.record_memo(&key, &p, source);
                Ok(p)
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&staging);
                Err(err)
            }
        }
    }

    fn check_memo(&self, key: &str, dest: &Path, source: &RuntimeAssetSource) -> Option<PathBuf> {
        let entry = {
            let guard = runtime_memo().lock().ok()?;
            guard.get(&(self.root.clone(), key.to_owned()))?.clone()
        };
        if !entry
            .archive_sha256
            .eq_ignore_ascii_case(source.sha256.trim())
            || !dest.join(".runtime.json").is_file()
        {
            return None;
        }
        let meta = fs::metadata(&entry.entry_abs).ok()?;
        if meta.is_file() && meta.len() == entry.len && meta.modified().ok() == entry.modified {
            Some(entry.entry_abs)
        } else {
            if let Ok(mut guard) = runtime_memo().lock() {
                guard.remove(&(self.root.clone(), key.to_owned()));
            }
            None
        }
    }

    fn record_memo(&self, key: &str, entry_abs: &Path, source: &RuntimeAssetSource) {
        if let Ok(meta) = fs::metadata(entry_abs)
            && let Ok(mut guard) = runtime_memo().lock()
        {
            guard.insert(
                (self.root.clone(), key.to_owned()),
                MemoizedRuntimeEntry {
                    entry_abs: entry_abs.to_path_buf(),
                    archive_sha256: source.sha256.to_ascii_lowercase(),
                    len: meta.len(),
                    modified: meta.modified().ok(),
                },
            );
        }
    }

    fn verify_cached(
        &self,
        dest: &Path,
        source: &RuntimeAssetSource,
    ) -> Result<Option<PathBuf>, CoreError> {
        let marker_path = dest.join(".runtime.json");
        if !dest.is_dir() || !marker_path.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&marker_path)
            .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
        let Ok(marker) = serde_json::from_str::<RuntimeMarker>(&raw) else {
            return Ok(None);
        };
        if !marker
            .archive_sha256
            .eq_ignore_ascii_case(source.sha256.trim())
        {
            return Ok(None);
        }
        let canonical_dest = fs::canonicalize(dest)
            .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
        let Ok(entry_abs) = fs::canonicalize(dest.join(&marker.entry_rel_path)) else {
            return Ok(None);
        };
        if !entry_abs.starts_with(&canonical_dest) || !entry_abs.is_file() {
            return Ok(None);
        }
        if sha256_file(&entry_abs)? != marker.entry_sha256 {
            return Ok(None);
        }
        Ok(Some(entry_abs))
    }

    async fn download_verified_bytes(
        &self,
        asset_name: &str,
        source: &RuntimeAssetSource,
    ) -> Result<Vec<u8>, CoreError> {
        let parsed = Url::parse(&source.url).map_err(|e| {
            CoreError::validation(
                "invalid_manifest",
                format!("Invalid runtime asset URL '{}': {e}", source.url),
            )
        })?;
        if parsed.scheme() != "https"
            && !(self.allow_insecure_http_for_tests && parsed.scheme() == "http")
        {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("Runtime asset '{asset_name}' URL must use https"),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(RUNTIME_DOWNLOAD_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|e| CoreError::unavailable("runtime_download_failed", e.to_string()))?;

        let resp = client.get(parsed).send().await.map_err(|e| {
            CoreError::unavailable(
                "runtime_download_failed",
                format!("Failed downloading runtime asset '{asset_name}': {e}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "runtime_download_failed",
                format!(
                    "Runtime asset '{asset_name}' download returned HTTP {}",
                    resp.status()
                ),
            ));
        }
        if let Some(content_len) = resp.content_length()
            && content_len > source.max_bytes
        {
            return Err(CoreError::validation(
                "runtime_asset_too_large",
                format!(
                    "Runtime asset '{asset_name}' advertised size {content_len} exceeds maxBytes {}",
                    source.max_bytes
                ),
            ));
        }

        // Stream response chunks and enforce `source.max_bytes` incrementally (no unbounded buffering)
        let mut bytes = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| {
                CoreError::unavailable(
                    "runtime_download_failed",
                    format!("Failed reading runtime asset '{asset_name}' stream: {e}"),
                )
            })?;
            if (bytes.len() as u64).saturating_add(chunk.len() as u64) > source.max_bytes {
                return Err(CoreError::validation(
                    "runtime_asset_too_large",
                    format!(
                        "Runtime asset '{asset_name}' exceeds maxBytes {}",
                        source.max_bytes
                    ),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let actual = sha256_hex_bytes(&bytes);
        if !actual.eq_ignore_ascii_case(source.sha256.trim()) {
            return Err(CoreError::validation(
                "sha256_mismatch",
                format!(
                    "Runtime asset '{asset_name}' SHA-256 mismatch: expected {}, got {actual}",
                    source.sha256
                ),
            ));
        }
        Ok(bytes)
    }
}

fn extract_tar_gz_safely(
    gz_bytes: &[u8],
    dest: &Path,
    max_extracted_bytes: u64,
) -> Result<(), CoreError> {
    let decoder = GzDecoder::new(gz_bytes);
    let mut archive = Archive::new(decoder);
    let canonical_dest = fs::canonicalize(dest)
        .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;

    let mut total_bytes = 0u64;
    let mut count = 0usize;
    let entries = archive
        .entries()
        .map_err(|e| CoreError::validation("invalid_archive", format!("Invalid tar.gz: {e}")))?;

    for entry_res in entries {
        count += 1;
        if count > MAX_RUNTIME_ENTRIES {
            return Err(CoreError::validation(
                "runtime_asset_too_large",
                "Runtime tar.gz exceeds maximum entry count",
            ));
        }
        let mut entry = entry_res.map_err(|e| {
            CoreError::validation("invalid_archive", format!("Failed reading tar entry: {e}"))
        })?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            return Err(CoreError::validation(
                "unsafe_archive_link",
                "Links inside managed runtime tar.gz are forbidden",
            ));
        }
        let raw_path = entry
            .path()
            .map_err(|e| CoreError::validation("unsafe_package_path", e.to_string()))?
            .into_owned();
        let clean_rel = clean_tar_rel_path(&raw_path)?;
        if clean_rel.as_os_str().is_empty() {
            continue;
        }
        let target = canonical_dest.join(&clean_rel);
        if entry_type.is_dir() {
            fs::create_dir_all(&target)
                .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
            continue;
        }
        if !entry_type.is_file() {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
            let canon_parent = fs::canonicalize(parent)
                .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
            if !canon_parent.starts_with(&canonical_dest) {
                return Err(CoreError::validation(
                    "unsafe_package_path",
                    "Runtime tar.gz entry escapes destination directory",
                ));
            }
        }
        let mut buf = Vec::new();
        let remaining = max_extracted_bytes.saturating_sub(total_bytes);
        (&mut entry)
            .take(remaining.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
        total_bytes = total_bytes.saturating_add(buf.len() as u64);
        if total_bytes > max_extracted_bytes {
            return Err(CoreError::validation(
                "runtime_asset_too_large",
                "Runtime tar.gz uncompressed size exceeds limit",
            ));
        }
        fs::write(&target, &buf)
            .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
    }
    Ok(())
}

fn clean_tar_rel_path(path: &Path) -> Result<PathBuf, CoreError> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.contains('\\') || s.contains(':') || s.chars().any(char::is_control) {
                    return Err(CoreError::validation(
                        "unsafe_package_path",
                        format!("Unsafe tar entry path: '{}'", path.display()),
                    ));
                }
                out.push(seg);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CoreError::validation(
                    "unsafe_package_path",
                    format!("Path traversal in tar entry: '{}'", path.display()),
                ));
            }
        }
    }
    Ok(out)
}

fn sanitize_env_suffix(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

fn sha256_file(path: &Path) -> Result<String, CoreError> {
    let mut file = fs::File::open(path)
        .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| CoreError::unavailable("runtime_cache_io", e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(unix)]
fn set_mode_0700(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_mode_0700(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{
        ComponentKind, ConnectorAuth, ConnectorTransport, PluginLocalizedText, PluginManifest,
        export_sanitized_zip,
    };
    use axum::Router;
    use axum::routing::get;

    #[test]
    fn package_cache_materializes_and_substitutes_plugin_root_and_fields() {
        let manifest = PluginManifest {
            schema_version: 1,
            key: "demo-pkg".to_owned(),
            version: "1.0.0".to_owned(),
            name: PluginLocalizedText {
                en: "Demo".to_owned(),
                zh_cn: None,
            },
            description: PluginLocalizedText {
                en: "Demo pkg".to_owned(),
                zh_cn: None,
            },
            components: vec![ComponentKind::Mcp],
            icon_data_url: None,
            personal_mode_only: false,
            author: None,
            connections: vec![PluginConnectorDef {
                id: "main".to_owned(),
                transport: ConnectorTransport::Stdio,
                auth: ConnectorAuth::None,
                oauth: None,
                endpoint: None,
                headers: Default::default(),
                command: Some("node".to_owned()),
                args: vec!["${PLUGIN_ROOT}/connector/server.mjs".to_owned()],
                cwd: Some("${PLUGIN_ROOT}".to_owned()),
                env: BTreeMap::from([("GREETING".to_owned(), "${USER_GREETING}".to_owned())]),
                persistent_state: false,
                setup: None,
                tools: Vec::new(),
                events: None,
                drafts: None,
                notifications: None,
                messaging: None,
                device_link: None,
                work_tracking: None,
                storage: None,
            }],
            skills: Vec::new(),
            setup_fields: Vec::new(),
            upstream: None,
            runtime_assets: Vec::new(),
        };
        let extra = BTreeMap::from([(
            "connector/server.mjs".to_owned(),
            b"console.error('ready');".to_vec(),
        )]);
        let zip_bytes = export_sanitized_zip(&manifest, &extra).unwrap();

        let td = tempfile::tempdir().unwrap();
        let cache = PluginPackageCache::new(td.path().to_path_buf());
        let mat1 = cache.materialize_zip(&zip_bytes).unwrap();
        let mat2 = cache.materialize_zip(&zip_bytes).unwrap();
        assert_eq!(mat1.root_dir, mat2.root_dir);
        assert!(mat1.root_dir.join("connector/server.mjs").is_file());

        let launch = resolve_stdio_connector_launch(
            &json!({ "values": { "USER_GREETING": "Hola" } }),
            Some(&manifest.connections[0]),
            &json!({ "env": { "SECRET_TOKEN": "tok-123" } }),
            Some(&mat1.root_dir),
            &BTreeMap::from([(
                "BOTSEAT_RUNTIME_HELPER".to_owned(),
                "/opt/helper".to_owned(),
            )]),
        )
        .unwrap();
        assert_eq!(launch.command, "node");
        assert_eq!(
            launch.args[0],
            format!("{}/connector/server.mjs", mat1.root_dir.display())
        );
        assert_eq!(launch.cwd, Some(mat1.root_dir));
        assert_eq!(launch.env.get("GREETING").map(String::as_str), Some("Hola"));
        assert_eq!(
            launch.env.get("SECRET_TOKEN").map(String::as_str),
            Some("tok-123")
        );
        assert_eq!(
            launch.env.get("BOTSEAT_RUNTIME_HELPER").map(String::as_str),
            Some("/opt/helper")
        );
    }

    #[tokio::test]
    async fn managed_runtime_cache_downloads_verifies_tar_gz_and_caches() {
        let mut tar_buf = Vec::new();
        {
            let enc = flate2::write::GzEncoder::new(&mut tar_buf, flate2::Compression::default());
            let mut builder = tar::Builder::new(enc);
            let data = b"#!/bin/sh\necho ok\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "bin/helper.sh", &data[..])
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let sha = sha256_hex_bytes(&tar_buf);
        let tar_bytes = bytes::Bytes::from(tar_buf.clone());

        let app = Router::new().route(
            "/helper.tar.gz",
            get(move || {
                let b = tar_bytes.clone();
                async move { b }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let pin = RuntimeAssetPin {
            name: "my-helper".to_owned(),
            version: "1.0.0".to_owned(),
            url: String::new(),
            sha256: String::new(),
            max_bytes: 0,
            optional: false,
            sources: BTreeMap::from([(
                "test-arch".to_owned(),
                RuntimeAssetSource {
                    url: format!("http://{addr}/helper.tar.gz"),
                    sha256: sha,
                    max_bytes: tar_buf.len() as u64,
                    max_extracted_bytes: Some(1024 * 1024),
                    format: "tar.gz".to_owned(),
                    path: Some("bin/helper.sh".to_owned()),
                    executable: true,
                },
            )]),
        };

        let td = tempfile::tempdir().unwrap();
        let cache = ManagedRuntimeCache::new(td.path().to_path_buf()).with_allow_http_for_tests();
        // Concurrent resolves coalesce via singleflight & subsequent call hits memo cache
        let (env1, env2) = tokio::join!(
            cache.resolve_for_platform(std::slice::from_ref(&pin), "test-arch"),
            cache.resolve_for_platform(std::slice::from_ref(&pin), "test-arch"),
        );
        let env = env1.unwrap();
        assert_eq!(env, env2.unwrap());
        let path = PathBuf::from(env.get("BOTSEAT_RUNTIME_MY_HELPER").unwrap());
        assert!(path.is_file());
        assert_eq!(fs::read_to_string(&path).unwrap(), "#!/bin/sh\necho ok\n");

        // Removing assets deletes cached directory and evicts memo
        let removed = cache.remove_assets(&[pin], &BTreeSet::new());
        assert_eq!(removed, 1);
        assert!(!path.exists());
    }

    #[test]
    fn resolve_stdio_launch_with_manifest_applies_non_secret_defaults_only() {
        use crate::manifest::{ConnectorSetupDef, PluginFieldDef};
        let manifest = PluginManifest {
            schema_version: 1,
            key: "defaults-demo".to_owned(),
            version: "1.0.0".to_owned(),
            name: PluginLocalizedText {
                en: "Defaults".to_owned(),
                zh_cn: None,
            },
            description: PluginLocalizedText {
                en: "Defaults test".to_owned(),
                zh_cn: None,
            },
            components: vec![ComponentKind::Mcp],
            icon_data_url: None,
            personal_mode_only: false,
            author: None,
            connections: vec![PluginConnectorDef {
                id: "main".to_owned(),
                transport: ConnectorTransport::Stdio,
                auth: ConnectorAuth::None,
                oauth: None,
                endpoint: None,
                headers: Default::default(),
                command: Some("node".to_owned()),
                args: vec!["${PLUGIN_ROOT}/server.mjs".to_owned()],
                cwd: Some("${PLUGIN_ROOT}".to_owned()),
                env: BTreeMap::from([
                    ("PLUGIN_GREETING".to_owned(), "${GREETING}".to_owned()),
                    ("SECRET_VAL".to_owned(), "${API_KEY}".to_owned()),
                ]),
                persistent_state: false,
                setup: Some(ConnectorSetupDef {
                    fields: vec![
                        PluginFieldDef {
                            name: "GREETING".to_owned(),
                            label: Some("Greeting".to_owned()),
                            required: false,
                            secret: false,
                            default: Some(json!("Hello")),
                            environment: None,
                            format: None,
                            description: None,
                            placeholder: None,
                            header_name: None,
                            value_template: None,
                            i18n: BTreeMap::new(),
                        },
                        PluginFieldDef {
                            name: "API_KEY".to_owned(),
                            label: Some("API Key".to_owned()),
                            required: false,
                            secret: true,
                            default: Some(json!("must-not-seed")),
                            environment: None,
                            format: None,
                            description: None,
                            placeholder: None,
                            header_name: None,
                            value_template: None,
                            i18n: BTreeMap::new(),
                        },
                    ],
                    instructions: None,
                    instructions_i18n: BTreeMap::new(),
                }),
                tools: Vec::new(),
                events: None,
                drafts: None,
                notifications: None,
                messaging: None,
                device_link: None,
                work_tracking: None,
                storage: None,
            }],
            skills: Vec::new(),
            setup_fields: Vec::new(),
            upstream: None,
            runtime_assets: Vec::new(),
        };

        let launch = resolve_stdio_connector_launch_with_manifest(
            &json!({}),
            Some(&manifest.connections[0]),
            Some(&manifest),
            &json!({}),
            Some(Path::new("/tmp/pkg")),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            launch.env.get("PLUGIN_GREETING").map(String::as_str),
            Some("Hello")
        );
        assert_eq!(
            launch.env.get("SECRET_VAL").map(String::as_str),
            Some("${API_KEY}")
        );
    }
}

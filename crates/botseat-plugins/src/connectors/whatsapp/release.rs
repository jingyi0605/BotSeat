//! Pinned `openclaw/wacli` v0.26.0 release manifest, mandatory double SHA-256 verification,
//! and on-demand musl/Alpine glibc runtime bootstrap (`Spec 010.5`, `FP-101`).
//!
//! Guarantees:
//! - Zero pre-installed `wacli` or Debian bloat inside the `alpine:3.21` `botseat-worker` image:
//!   everything is installed on demand into `<plugin_state_root>/_runtime/` when the user installs
//!   or connects WhatsApp, and removed cleanly on plugin uninstall.
//! - Never executes a cached `wacli` binary without verifying exact byte size and SHA-256 digest
//!   against the embedded `release.json`.
//! - On musl Linux hosts (such as `alpine:3.21`), downloads and SHA-256-verifies Debian Bookworm's
//!   `libc6` runtime (~2.3–2.7 MB download, ~3.5 MB extracted) and executes `wacli` through
//!   `<ld-linux> --library-path <glibc_dir> <wacli>`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

use botseat_core::{CoreError, sha256_hex};
use flate2::read::GzDecoder;
use serde::Deserialize;
use uuid::Uuid;

const RELEASE_JSON: &str = include_str!("../../../plugins/whatsapp/release.json");

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WacliRelease {
    pub repository: String,
    pub version: String,
    pub revision: String,
    pub binaries: BTreeMap<String, WacliBinaryPin>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WacliBinaryPin {
    #[serde(default)]
    pub path: String,
    pub sha256: String,
    pub size: usize,
    pub release_archive: String,
    pub release_archive_sha256: String,
    #[serde(default)]
    pub compression: String,
    #[serde(default)]
    pub compressed_size: usize,
    #[serde(default)]
    pub compressed_sha256: String,
    /// Executable file name inside the release archive (`wacli`, or `wacli.exe` on Windows).
    #[serde(default = "default_binary_name")]
    pub binary_name: String,
}

fn default_binary_name() -> String {
    "wacli".to_owned()
}

impl WacliBinaryPin {
    fn is_zip_archive(&self) -> bool {
        self.release_archive.to_ascii_lowercase().ends_with(".zip")
    }
}

/// Verified launch specification for invoking `wacli`.
/// On glibc Linux hosts `program == binary_path` and `prefix_args` is empty.
/// On musl Linux hosts (e.g. `alpine:3.21`), `program` is the verified Debian `ld-linux` loader
/// and `prefix_args` is `["--library-path", "<glibc_dir>", "<binary_path>"]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WacliLaunchSpec {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
    pub binary_path: PathBuf,
}

impl WacliLaunchSpec {
    pub fn direct(binary_path: PathBuf) -> Self {
        Self {
            program: binary_path.clone(),
            prefix_args: Vec::new(),
            binary_path,
        }
    }

    pub fn via_glibc_loader(ld_linux: PathBuf, lib_dir: PathBuf, binary_path: PathBuf) -> Self {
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

struct DebianLibc6Pin {
    deb_arch: &'static str,
    ld_name: &'static str,
    system_ld_paths: &'static [&'static str],
    pinned_deb_url: &'static str,
    pinned_deb_sha256: &'static str,
}

const DEBIAN_LIBC6_AMD64: DebianLibc6Pin = DebianLibc6Pin {
    deb_arch: "amd64",
    ld_name: "ld-linux-x86-64.so.2",
    system_ld_paths: &[
        "/lib64/ld-linux-x86-64.so.2",
        "/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
    ],
    pinned_deb_url: "https://deb.debian.org/debian/pool/main/g/glibc/libc6_2.36-9+deb12u14_amd64.deb",
    pinned_deb_sha256: "ba4f88f73dbc3ae9055f3c20f4523bfdbaf1ad13ff95e258924f77d20b4fbedf",
};

const DEBIAN_LIBC6_ARM64: DebianLibc6Pin = DebianLibc6Pin {
    deb_arch: "arm64",
    ld_name: "ld-linux-aarch64.so.1",
    system_ld_paths: &[
        "/lib/ld-linux-aarch64.so.1",
        "/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1",
    ],
    pinned_deb_url: "https://deb.debian.org/debian/pool/main/g/glibc/libc6_2.36-9+deb12u14_arm64.deb",
    pinned_deb_sha256: "01f4330719fd4f65580e16ea5a0527f372fca750e8f588d26deaf09f2d3b1cf4",
};

static PINNED_RELEASE: LazyLock<WacliRelease> = LazyLock::new(|| {
    serde_json::from_str(RELEASE_JSON).expect("embedded whatsapp release.json must be valid")
});

/// Return the embedded pinned `openclaw/wacli` release metadata.
pub fn pinned_release() -> &'static WacliRelease {
    &PINNED_RELEASE
}

/// Map current target OS & CPU architecture to the `release.json` platform key.
pub fn current_platform_key() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "x86_64") => Some("darwin-x64"),
        ("macos", "aarch64") => Some("darwin-arm64"),
        ("windows", "x86_64") => Some("windows-x64"),
        _ => None,
    }
}

fn glibc_pin_for_platform(platform_key: &str) -> Option<&'static DebianLibc6Pin> {
    match platform_key {
        "linux-x64" => Some(&DEBIAN_LIBC6_AMD64),
        "linux-arm64" => Some(&DEBIAN_LIBC6_ARM64),
        _ => None,
    }
}

/// Returns true when the current Linux host lacks a native glibc dynamic linker (e.g. Alpine musl).
pub fn needs_bundled_glibc(platform_key: &str) -> bool {
    let Some(pin) = glibc_pin_for_platform(platform_key) else {
        return false;
    };
    !pin.system_ld_paths.iter().any(|p| Path::new(p).exists())
}

/// Render an error with its full source chain (reqwest hides the real cause behind "error sending request").
fn error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        source = cause.source();
    }
    out
}

/// Verify raw `wacli` executable bytes against its pinned size and SHA-256 digest.
pub fn verify_executable_bytes(bytes: &[u8], pin: &WacliBinaryPin) -> Result<(), CoreError> {
    if bytes.len() != pin.size || sha256_hex(bytes) != pin.sha256 {
        return Err(CoreError::validation(
            "wacli_integrity_failed",
            "WhatsApp executable verification failed. Reinstall the WhatsApp plugin.",
        ));
    }
    Ok(())
}

/// Verify a downloaded release archive (`.tar.gz`, or `.zip` on Windows) against
/// `releaseArchiveSha256` and extract the verified `wacli` binary bytes.
pub fn extract_verified_wacli(
    archive_bytes: &[u8],
    pin: &WacliBinaryPin,
) -> Result<Vec<u8>, CoreError> {
    if sha256_hex(archive_bytes) != pin.release_archive_sha256 {
        return Err(CoreError::validation(
            "wacli_archive_integrity_failed",
            "WhatsApp release archive SHA-256 verification failed.",
        ));
    }
    if pin.is_zip_archive() {
        extract_wacli_from_zip(archive_bytes, pin)
    } else {
        extract_wacli_from_tar_gz(archive_bytes, pin)
    }
}

fn extract_wacli_from_zip(
    archive_bytes: &[u8],
    pin: &WacliBinaryPin,
) -> Result<Vec<u8>, CoreError> {
    let unpack_err = |msg: String| CoreError::unavailable("wacli_archive_unpack_failed", msg);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive_bytes))
        .map_err(|e| unpack_err(format!("Invalid zip: {e}")))?;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| unpack_err(format!("Invalid zip entry: {e}")))?;
        if !entry.is_file() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|e| unpack_err(format!("Invalid zip entry name: {e}")))?
            .replace('\\', "/");
        if name.rsplit('/').next() == Some(pin.binary_name.as_str()) {
            let mut out = Vec::with_capacity(pin.size);
            entry.read_to_end(&mut out).map_err(|e| {
                unpack_err(format!("Failed reading wacli binary from archive: {e}"))
            })?;
            verify_executable_bytes(&out, pin)?;
            return Ok(out);
        }
    }
    Err(CoreError::unavailable(
        "wacli_archive_missing_binary",
        format!(
            "Pinned wacli release archive did not contain a '{}' binary.",
            pin.binary_name
        ),
    ))
}

fn extract_wacli_from_tar_gz(
    archive_bytes: &[u8],
    pin: &WacliBinaryPin,
) -> Result<Vec<u8>, CoreError> {
    let gz = GzDecoder::new(archive_bytes);
    let mut tar = tar::Archive::new(gz);
    for entry_res in tar.entries().map_err(|e| {
        CoreError::unavailable(
            "wacli_archive_unpack_failed",
            format!("Invalid tar.gz: {e}"),
        )
    })? {
        let mut entry = entry_res.map_err(|e| {
            CoreError::unavailable(
                "wacli_archive_unpack_failed",
                format!("Invalid tar entry: {e}"),
            )
        })?;
        let path = entry.path().map_err(|e| {
            CoreError::unavailable(
                "wacli_archive_unpack_failed",
                format!("Bad entry path: {e}"),
            )
        })?;
        if path.file_name().and_then(|n| n.to_str()) == Some(pin.binary_name.as_str()) {
            let mut out = Vec::with_capacity(pin.size);
            entry.read_to_end(&mut out).map_err(|e| {
                CoreError::unavailable(
                    "wacli_archive_unpack_failed",
                    format!("Failed reading wacli binary from archive: {e}"),
                )
            })?;
            verify_executable_bytes(&out, pin)?;
            return Ok(out);
        }
    }
    Err(CoreError::unavailable(
        "wacli_archive_missing_binary",
        format!(
            "Pinned wacli release archive did not contain a '{}' binary.",
            pin.binary_name
        ),
    ))
}

/// Parse a Debian `.deb` (GNU `ar` archive) in pure Rust and return the `data.tar.*` member name
/// and raw bytes (zero dependency on `binutils` `ar`).
pub fn extract_deb_data_member(deb_bytes: &[u8]) -> Result<(String, Vec<u8>), CoreError> {
    const AR_MAGIC: &[u8] = b"!<arch>\n";
    if deb_bytes.len() < AR_MAGIC.len() || &deb_bytes[..AR_MAGIC.len()] != AR_MAGIC {
        return Err(CoreError::validation(
            "glibc_deb_invalid",
            "Invalid Debian .deb archive header",
        ));
    }
    let mut offset = AR_MAGIC.len();
    while offset + 60 <= deb_bytes.len() {
        let header = &deb_bytes[offset..offset + 60];
        if &header[58..60] != b"`\n" {
            return Err(CoreError::validation(
                "glibc_deb_invalid",
                "Corrupt ar member trailer in Debian .deb archive",
            ));
        }
        let raw_name = std::str::from_utf8(&header[0..16])
            .unwrap_or("")
            .trim()
            .trim_end_matches('/');
        let size_str = std::str::from_utf8(&header[48..58]).unwrap_or("").trim();
        let member_size: usize = size_str.parse().map_err(|_| {
            CoreError::validation(
                "glibc_deb_invalid",
                "Invalid ar member size in Debian .deb archive",
            )
        })?;
        let data_start = offset + 60;
        let data_end = data_start.checked_add(member_size).ok_or_else(|| {
            CoreError::validation("glibc_deb_invalid", "Overflow in ar member size")
        })?;
        if data_end > deb_bytes.len() {
            return Err(CoreError::validation(
                "glibc_deb_invalid",
                "Truncated Debian .deb archive",
            ));
        }
        if raw_name.starts_with("data.tar") {
            return Ok((
                raw_name.to_owned(),
                deb_bytes[data_start..data_end].to_vec(),
            ));
        }
        offset = data_end + (member_size % 2);
    }
    Err(CoreError::validation(
        "glibc_deb_missing_data",
        "Debian libc6 package missing data.tar.* member",
    ))
}

fn decompress_data_tar(
    member_name: &str,
    compressed: &[u8],
    scratch_dir: &Path,
) -> Result<Vec<u8>, CoreError> {
    if member_name.ends_with(".gz") {
        let mut gz = GzDecoder::new(compressed);
        let mut out = Vec::new();
        gz.read_to_end(&mut out).map_err(|e| {
            CoreError::unavailable("glibc_unpack_failed", format!("gzip decode failed: {e}"))
        })?;
        return Ok(out);
    }
    if member_name.ends_with(".xz") {
        // Write compressed payload to a temporary file and pass it as stdin via `Stdio::from(file)`
        // so `xzcat` never deadlocks on a full 64 KiB stdout pipe while stdin is still being written.
        let tmp_xz = scratch_dir.join(format!(".data-{}.tar.xz", Uuid::new_v4().simple()));
        fs::write(&tmp_xz, compressed).map_err(|e| {
            CoreError::unavailable("glibc_unpack_failed", format!("Failed writing tmp xz: {e}"))
        })?;
        let file = fs::File::open(&tmp_xz).map_err(|e| {
            let _ = fs::remove_file(&tmp_xz);
            CoreError::unavailable("glibc_unpack_failed", format!("Failed opening tmp xz: {e}"))
        })?;
        let output = StdCommand::new("xzcat")
            .stdin(Stdio::from(file))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output();
        let _ = fs::remove_file(&tmp_xz);
        let output = output.map_err(|e| {
            CoreError::unavailable(
                "glibc_unpack_failed",
                format!("Failed running xzcat to extract Debian libc6: {e}"),
            )
        })?;
        if !output.status.success() {
            return Err(CoreError::unavailable(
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
    Err(CoreError::unavailable(
        "glibc_unpack_failed",
        format!("Unsupported Debian data member compression '{member_name}'"),
    ))
}

/// Extract core shared library files (`*.so*`) from Debian `libc6`'s `data.tar` into `dest_dir`
/// (excluding `gconv/` and `audit/` plugins) without allowing symlinks or path traversal.
fn extract_glibc_shared_libs(tar_bytes: &[u8], dest_dir: &Path) -> Result<(), CoreError> {
    let mut archive = tar::Archive::new(tar_bytes);
    for entry_res in archive.entries().map_err(|e| {
        CoreError::unavailable("glibc_unpack_failed", format!("Invalid libc6 tar: {e}"))
    })? {
        let mut entry = entry_res.map_err(|e| {
            CoreError::unavailable("glibc_unpack_failed", format!("Bad libc6 tar entry: {e}"))
        })?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let fname = {
            let path = entry.path().map_err(|e| {
                CoreError::unavailable("glibc_unpack_failed", format!("Bad libc6 entry path: {e}"))
            })?;
            let path_str = path.to_string_lossy();
            let is_gnu_lib = path_str.contains("linux-gnu/")
                && !path_str.contains("/gconv/")
                && !path_str.contains("/audit/");
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_gnu_lib || !name.contains(".so") || name.contains('/') || name.contains("..") {
                continue;
            }
            name.to_owned()
        };
        let target = dest_dir.join(&fname);
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|e| {
            CoreError::unavailable(
                "glibc_unpack_failed",
                format!("Failed reading '{fname}': {e}"),
            )
        })?;
        fs::write(&target, &buf).map_err(|e| {
            CoreError::unavailable(
                "glibc_unpack_failed",
                format!("Failed writing '{fname}': {e}"),
            )
        })?;
        set_mode_0755(&target)?;
    }
    Ok(())
}

/// Return the already-extracted bundled glibc `(ld_linux, lib_dir)` inside `parent_dir`
/// without performing any network downloads.
pub(crate) fn existing_bundled_glibc_in(
    parent_dir: &Path,
    platform_key: &str,
) -> Option<(PathBuf, PathBuf)> {
    let pin = glibc_pin_for_platform(platform_key)?;
    let lib_dir = parent_dir.join(format!("glibc-{platform_key}"));
    let ld_path = lib_dir.join(pin.ld_name);
    let libc_path = lib_dir.join("libc.so.6");
    (ld_path.is_file() && libc_path.is_file()).then_some((ld_path, lib_dir))
}

/// Resolve and SHA-256-verify the minimal Debian `libc6` runtime on musl Linux hosts
/// into `<parent_dir>/glibc-<platform>/` (~3.5 MB on disk). Shared by WhatsApp (`wacli`)
/// and DingTalk Workspace (`dws`) so both run natively on slim `alpine:3.21` worker images.
pub(crate) async fn ensure_bundled_glibc_in(
    parent_dir: &Path,
    platform_key: &str,
) -> Result<(PathBuf, PathBuf), CoreError> {
    let pin = glibc_pin_for_platform(platform_key).ok_or_else(|| {
        CoreError::unavailable(
            "glibc_platform_unsupported",
            format!("Unsupported platform '{platform_key}' for bundled glibc runtime."),
        )
    })?;

    if let Some(existing) = existing_bundled_glibc_in(parent_dir, platform_key) {
        return Ok(existing);
    }

    let lib_dir = parent_dir.join(format!("glibc-{platform_key}"));
    let ld_path = lib_dir.join(pin.ld_name);

    fs::create_dir_all(parent_dir).map_err(|e| {
        CoreError::unavailable(
            "glibc_cache_error",
            format!("Failed creating runtime dir: {e}"),
        )
    })?;
    set_mode_0700(parent_dir)?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| CoreError::unavailable("glibc_download_failed", e.to_string()))?;

    // Try pinned Debian Bookworm libc6 first; ONLY fall back to `Packages.gz` when the pinned
    // URL returns HTTP 404 (Debian rotated point release `deb12u14` -> `deb12u15`). NEVER fall
    // back on SHA-256 mismatch (`glibc_integrity_failed`).
    let deb_bytes = match fetch_and_verify_deb(&client, pin.pinned_deb_url, pin.pinned_deb_sha256)
        .await
    {
        Ok(bytes) => bytes,
        Err(err) if err.code() == "glibc_deb_not_found" => {
            let (url, expected_sha) = resolve_latest_bookworm_libc6(&client, pin.deb_arch).await?;
            fetch_and_verify_deb(&client, &url, &expected_sha).await?
        }
        Err(err) => return Err(err),
    };

    let parent_clone = parent_dir.to_path_buf();
    let ld_name = pin.ld_name.to_owned();
    let platform_owned = platform_key.to_owned();
    let lib_dir_clone = lib_dir.clone();
    tokio::task::spawn_blocking(move || -> Result<(), CoreError> {
        let (member_name, compressed) = extract_deb_data_member(&deb_bytes)?;
        let tar_bytes = decompress_data_tar(&member_name, &compressed, &parent_clone)?;

        let staging = parent_clone.join(format!(
            ".glibc-{}-{}",
            platform_owned,
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&staging).map_err(|e| {
            CoreError::unavailable(
                "glibc_cache_error",
                format!("Failed creating staging dir: {e}"),
            )
        })?;
        if let Err(err) = extract_glibc_shared_libs(&tar_bytes, &staging) {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
        if !staging.join(&ld_name).is_file() || !staging.join("libc.so.6").is_file() {
            let _ = fs::remove_dir_all(&staging);
            return Err(CoreError::unavailable(
                "glibc_unpack_failed",
                "Extracted Debian libc6 archive is missing ld-linux or libc.so.6",
            ));
        }
        set_mode_0700(&staging)?;

        if lib_dir_clone.exists() {
            if existing_bundled_glibc_in(&parent_clone, &platform_owned).is_some() {
                let _ = fs::remove_dir_all(&staging);
                return Ok(());
            }
            let _ = fs::remove_dir_all(&lib_dir_clone);
        }
        if let Err(err) = fs::rename(&staging, &lib_dir_clone) {
            let _ = fs::remove_dir_all(&staging);
            if existing_bundled_glibc_in(&parent_clone, &platform_owned).is_none() {
                return Err(CoreError::unavailable(
                    "glibc_cache_error",
                    format!("Failed finalizing glibc runtime directory: {err}"),
                ));
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| CoreError::unavailable("glibc_unpack_failed", e.to_string()))??;

    Ok((ld_path, lib_dir))
}

/// Resolve and SHA-256-verify the minimal Debian `libc6` runtime on musl Linux hosts
/// (cached under `<runtime_root>/whatsapp/glibc-<platform>/`, ~3.5 MB on disk).
async fn ensure_bundled_glibc(
    runtime_root: &Path,
    platform_key: &str,
) -> Result<(PathBuf, PathBuf), CoreError> {
    ensure_bundled_glibc_in(&runtime_root.join("whatsapp"), platform_key).await
}

async fn fetch_and_verify_deb(
    client: &reqwest::Client,
    url: &str,
    expected_sha256: &str,
) -> Result<Vec<u8>, CoreError> {
    let resp = client.get(url).send().await.map_err(|e| {
        CoreError::unavailable(
            "glibc_download_failed",
            format!(
                "Failed downloading Debian libc6 runtime: {}",
                error_chain(&e)
            ),
        )
    })?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(CoreError::not_found(
            "glibc_deb_not_found",
            "Pinned Debian libc6 archive URL returned 404 (rotated point release)",
        ));
    }
    if !resp.status().is_success() {
        return Err(CoreError::unavailable(
            "glibc_download_failed",
            format!("Debian libc6 download returned HTTP {}", resp.status()),
        ));
    }
    let bytes = resp.bytes().await.map_err(|e| {
        CoreError::unavailable(
            "glibc_download_failed",
            format!("Failed reading libc6 body: {}", error_chain(&e)),
        )
    })?;
    if sha256_hex(&bytes) != expected_sha256.to_ascii_lowercase() {
        return Err(CoreError::validation(
            "glibc_integrity_failed",
            "Debian libc6 runtime SHA-256 verification failed.",
        ));
    }
    Ok(bytes.to_vec())
}

async fn resolve_latest_bookworm_libc6(
    client: &reqwest::Client,
    deb_arch: &str,
) -> Result<(String, String), CoreError> {
    let index_url =
        format!("https://deb.debian.org/debian/dists/bookworm/main/binary-{deb_arch}/Packages.gz");
    let resp = client.get(&index_url).send().await.map_err(|e| {
        CoreError::unavailable(
            "glibc_download_failed",
            format!(
                "Failed fetching Debian bookworm package index: {}",
                error_chain(&e)
            ),
        )
    })?;
    if !resp.status().is_success() {
        return Err(CoreError::unavailable(
            "glibc_download_failed",
            format!("Debian package index returned HTTP {}", resp.status()),
        ));
    }
    let gz_bytes = resp.bytes().await.map_err(|e| {
        CoreError::unavailable(
            "glibc_download_failed",
            format!("Failed reading Packages.gz: {}", error_chain(&e)),
        )
    })?;
    let mut gz = GzDecoder::new(&gz_bytes[..]);
    let mut text = String::new();
    gz.read_to_string(&mut text).map_err(|e| {
        CoreError::unavailable("glibc_download_failed", format!("Invalid Packages.gz: {e}"))
    })?;

    let mut in_libc6 = false;
    let mut filename: Option<String> = None;
    let mut sha256: Option<String> = None;
    for line in text.lines() {
        if line.is_empty() {
            if in_libc6 {
                break;
            }
            continue;
        }
        if let Some(pkg) = line.strip_prefix("Package: ") {
            in_libc6 = pkg.trim() == "libc6";
            continue;
        }
        if !in_libc6 {
            continue;
        }
        if let Some(f) = line.strip_prefix("Filename: ") {
            filename = Some(f.trim().to_owned());
        } else if let Some(s) = line.strip_prefix("SHA256: ") {
            sha256 = Some(s.trim().to_ascii_lowercase());
        }
    }

    match (filename, sha256) {
        (Some(f), Some(s)) if !f.contains("..") && s.len() == 64 => {
            Ok((format!("https://deb.debian.org/debian/{f}"), s))
        }
        _ => Err(CoreError::unavailable(
            "glibc_download_failed",
            "Could not resolve libc6 package metadata from Debian bookworm index",
        )),
    }
}

/// Download `url`, retrying transient network failures (connect timeouts/resets, stalled bodies)
/// with a growing delay. HTTP error statuses are final; integrity is verified by the caller.
async fn download_with_retry(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, CoreError> {
    download_with_retry_after(client, url, Duration::from_secs(2)).await
}

async fn download_with_retry_after(
    client: &reqwest::Client,
    url: &str,
    base_delay: Duration,
) -> Result<Vec<u8>, CoreError> {
    const ATTEMPTS: u32 = 4;
    let mut last_err = String::new();
    for attempt in 1..=ATTEMPTS {
        if attempt > 1 {
            tokio::time::sleep(base_delay * (attempt - 1)).await;
        }
        let resp = match client.get(url).send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!(
                    "Failed downloading wacli release archive: {}",
                    error_chain(&e)
                );
                continue;
            }
        };
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "wacli_download_failed",
                format!(
                    "Downloading pinned wacli release archive returned HTTP {}",
                    resp.status()
                ),
            ));
        }
        match resp.bytes().await {
            Ok(bytes) => return Ok(bytes.to_vec()),
            Err(e) => {
                last_err = format!(
                    "Failed reading wacli release archive body: {}",
                    error_chain(&e)
                );
            }
        }
    }
    Err(CoreError::unavailable(
        "wacli_download_failed",
        format!("{last_err} (after {ATTEMPTS} attempts)"),
    ))
}

/// Resolve and SHA-256-verify the pinned `wacli` binary (on-demand download, zero image pre-bake):
/// 1. On Linux, check optional pre-installed `/usr/lib/botseat/wacli` if present and verified;
/// 2. Check persistent on-demand cache `<runtime_root>/whatsapp/<version>/wacli`;
/// 3. If absent, download pinned `releaseArchive`, verify archive SHA-256, extract & verify binary
///    SHA-256, and atomically install into `<runtime_root>/whatsapp/<version>/wacli` (`0700`).
pub async fn ensure_verified_wacli(runtime_root: &Path) -> Result<PathBuf, CoreError> {
    let release = pinned_release();
    let platform_key = current_platform_key().ok_or_else(|| {
        CoreError::unavailable(
            "wacli_platform_unsupported",
            "WhatsApp supports Linux (x64/arm64), macOS (Intel/Apple Silicon) and Windows (x64) only.",
        )
    })?;
    let pin = release.binaries.get(platform_key).ok_or_else(|| {
        CoreError::unavailable(
            "wacli_platform_unsupported",
            format!("No pinned wacli binary for platform '{platform_key}'."),
        )
    })?;

    // 1. Optional pre-installed system binary (only if SHA-256 verified)
    let prebaked = PathBuf::from("/usr/lib/botseat/wacli");
    if cfg!(target_os = "linux")
        && prebaked.is_file()
        && let Ok(bytes) = fs::read(&prebaked)
        && verify_executable_bytes(&bytes, pin).is_ok()
    {
        return Ok(prebaked);
    }

    // 2. Persistent on-demand cache binary
    let cache_dir = runtime_root.join("whatsapp").join(&release.version);
    fs::create_dir_all(&cache_dir).map_err(|e| {
        CoreError::unavailable(
            "wacli_cache_error",
            format!("Failed creating cache dir: {e}"),
        )
    })?;
    set_mode_0700(&cache_dir)?;
    let cached_bin = cache_dir.join(&pin.binary_name);
    if cached_bin.is_file()
        && let Ok(bytes) = fs::read(&cached_bin)
        && verify_executable_bytes(&bytes, pin).is_ok()
    {
        set_mode_0700(&cached_bin)?;
        return Ok(cached_bin);
    }

    // 3. Download pinned archive & double-verify SHA-256
    let client = reqwest::Client::builder()
        // Slow links must still finish: fail on connect or a stalled transfer, not on total time.
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| CoreError::unavailable("wacli_download_failed", e.to_string()))?;
    // Finish (or fail clearly) before the supervisor's 300s `initialize` timeout kills the connector
    // and throws away a partial download.
    let archive_bytes = tokio::time::timeout(
        Duration::from_secs(270),
        download_with_retry(&client, &pin.release_archive),
    )
    .await
    .map_err(|_| {
        CoreError::unavailable(
            "wacli_download_failed",
            "Downloading the pinned wacli release archive timed out; check the network speed.",
        )
    })??;
    let exe_bytes = extract_verified_wacli(&archive_bytes, pin)?;

    let tmp_path = cache_dir.join(format!("wacli-{}", Uuid::new_v4()));
    fs::write(&tmp_path, &exe_bytes).map_err(|e| {
        CoreError::unavailable(
            "wacli_cache_error",
            format!("Failed writing wacli binary: {e}"),
        )
    })?;
    set_mode_0700(&tmp_path)?;
    fs::rename(&tmp_path, &cached_bin).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        CoreError::unavailable(
            "wacli_cache_error",
            format!("Failed finalizing wacli binary: {e}"),
        )
    })?;
    set_mode_0700(&cached_bin)?;
    Ok(cached_bin)
}

/// Ensure the complete on-demand WhatsApp runtime is ready and verified:
/// - Downloads & double-SHA-256-verifies `wacli v0.26.0`
/// - On musl Linux hosts (e.g. `alpine:3.21`), also downloads & verifies Debian Bookworm `libc6`
///   (~3.5 MB on disk) so `wacli` runs natively without changing the slim Alpine worker image.
pub async fn ensure_whatsapp_runtime(runtime_root: &Path) -> Result<WacliLaunchSpec, CoreError> {
    let platform_key = current_platform_key().ok_or_else(|| {
        CoreError::unavailable(
            "wacli_platform_unsupported",
            "WhatsApp supports Linux (x64/arm64), macOS (Intel/Apple Silicon) and Windows (x64) only.",
        )
    })?;
    let binary_path = ensure_verified_wacli(runtime_root).await?;
    if needs_bundled_glibc(platform_key) {
        let (ld_linux, lib_dir) = ensure_bundled_glibc(runtime_root, platform_key).await?;
        Ok(WacliLaunchSpec::via_glibc_loader(
            ld_linux,
            lib_dir,
            binary_path,
        ))
    } else {
        Ok(WacliLaunchSpec::direct(binary_path))
    }
}

/// Remove the on-demand cached WhatsApp runtime (`wacli` + optional `glibc` loader) when the
/// WhatsApp plugin is uninstalled so disk space is reclaimed cleanly.
pub fn remove_whatsapp_runtime(runtime_root: &Path) {
    let wa_dir = runtime_root.join("whatsapp");
    if wa_dir.is_dir() {
        let _ = fs::remove_dir_all(&wa_dir);
    }
}

#[cfg(unix)]
fn set_mode_0700(path: &Path) -> Result<(), CoreError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|e| CoreError::unavailable("wacli_cache_error", e.to_string()))
}

#[cfg(not(unix))]
fn set_mode_0700(_path: &Path) -> Result<(), CoreError> {
    Ok(())
}

#[cfg(unix)]
fn set_mode_0755(path: &Path) -> Result<(), CoreError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|e| CoreError::unavailable("glibc_cache_error", e.to_string()))
}

#[cfg(not(unix))]
fn set_mode_0755(_path: &Path) -> Result<(), CoreError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_manifest_pins_every_supported_platform_with_sha256() {
        let rel = pinned_release();
        assert_eq!(rel.repository, "openclaw/wacli");
        assert_eq!(rel.version, "v0.26.0");
        assert_eq!(rel.revision, "535a8b969cc83c3aad57f66be77e8fd4a7fcaaa3");
        for arch in [
            "linux-x64",
            "linux-arm64",
            "darwin-x64",
            "darwin-arm64",
            "windows-x64",
        ] {
            let pin = rel.binaries.get(arch).expect("missing arch pin");
            assert_eq!(pin.sha256.len(), 64);
            assert_eq!(pin.release_archive_sha256.len(), 64);
            assert!(pin.size > 20_000_000);
            assert!(
                pin.release_archive
                    .starts_with("https://github.com/openclaw/wacli/releases/download/v0.26.0/")
            );
        }
    }

    /// Minimal HTTP server: the first `drops` connections are closed without a response (simulated
    /// reset), later ones answer with `status` and `body`. Returns the base URL and an attempt counter.
    async fn flaky_server(
        drops: usize,
        status: &'static str,
        body: &'static str,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let hits_srv = std::sync::Arc::clone(&hits);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let n = hits_srv.fetch_add(1, Ordering::SeqCst);
                if n < drops {
                    drop(sock);
                    continue;
                }
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        (format!("http://{addr}/wacli.zip"), hits)
    }

    #[tokio::test]
    async fn download_retries_transient_failures_but_not_http_errors() {
        use std::sync::atomic::Ordering;
        // Ignore proxy environment variables so the loopback server is always reached directly.
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let (url, hits) = flaky_server(2, "200 OK", "hello").await;
        let bytes = download_with_retry_after(&client, &url, Duration::from_millis(10))
            .await
            .unwrap();
        assert_eq!(bytes, b"hello");
        assert_eq!(hits.load(Ordering::SeqCst), 3, "two resets then success");

        let (url, hits) = flaky_server(0, "404 Not Found", "nope").await;
        let err = download_with_retry_after(&client, &url, Duration::from_millis(10))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "wacli_download_failed");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "HTTP errors are final");

        let (url, hits) = flaky_server(usize::MAX, "200 OK", "x").await;
        let err = download_with_retry_after(&client, &url, Duration::from_millis(10))
            .await
            .unwrap_err();
        assert!(
            err.message().contains("after 4 attempts"),
            "{}",
            err.message()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn windows_pin_uses_exe_name_and_zip_archive() {
        let pin = pinned_release().binaries.get("windows-x64").unwrap();
        assert_eq!(pin.binary_name, "wacli.exe");
        assert!(pin.is_zip_archive());
        let linux = pinned_release().binaries.get("linux-x64").unwrap();
        assert_eq!(linux.binary_name, "wacli");
        assert!(!linux.is_zip_archive());
    }

    #[test]
    fn zip_archive_extraction_verifies_archive_and_binary_digests() {
        use std::io::Write;
        let exe = b"MZ-fake-wacli-binary".to_vec();
        let mut buf = Vec::new();
        {
            let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("LICENSE", opts).unwrap();
            zw.write_all(b"license").unwrap();
            zw.start_file("wacli.exe", opts).unwrap();
            zw.write_all(&exe).unwrap();
            zw.finish().unwrap();
        }
        let mut pin = pinned_release()
            .binaries
            .get("windows-x64")
            .unwrap()
            .clone();
        pin.size = exe.len();
        pin.sha256 = sha256_hex(&exe);
        pin.release_archive_sha256 = sha256_hex(&buf);
        assert_eq!(extract_verified_wacli(&buf, &pin).unwrap(), exe);

        // Wrong archive digest is rejected before unpacking.
        let mut bad_archive = pin.clone();
        bad_archive.release_archive_sha256 = "0".repeat(64);
        assert!(extract_verified_wacli(&buf, &bad_archive).is_err());
        // Wrong binary digest is rejected after unpacking.
        let mut bad_bin = pin.clone();
        bad_bin.sha256 = "0".repeat(64);
        assert!(extract_verified_wacli(&buf, &bad_bin).is_err());
    }

    #[test]
    fn tampered_bytes_fail_verification() {
        let pin = pinned_release().binaries.get("linux-x64").unwrap();
        assert!(verify_executable_bytes(b"tampered", pin).is_err());
        assert!(extract_verified_wacli(b"not-a-valid-archive", pin).is_err());
    }

    #[test]
    fn deb_ar_parser_extracts_data_tar_member_and_rejects_corrupt_headers() {
        let mut deb = Vec::new();
        deb.extend_from_slice(b"!<arch>\n");
        let add_member = |out: &mut Vec<u8>, name: &str, payload: &[u8]| {
            let header = format!(
                "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                name,
                0,
                0,
                0,
                100644,
                payload.len()
            );
            assert_eq!(header.len(), 60);
            out.extend_from_slice(header.as_bytes());
            out.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                out.push(b'\n');
            }
        };
        add_member(&mut deb, "debian-binary", b"2.0\n");
        add_member(&mut deb, "control.tar.xz", b"ctrl!");
        add_member(&mut deb, "data.tar.xz", b"payload-bytes");

        let (name, bytes) = extract_deb_data_member(&deb).unwrap();
        assert_eq!(name, "data.tar.xz");
        assert_eq!(bytes, b"payload-bytes");
        assert!(extract_deb_data_member(b"not-ar").is_err());
    }

    #[test]
    fn launch_spec_builds_direct_and_glibc_loader_invocations() {
        let direct = WacliLaunchSpec::direct(PathBuf::from("/data/wacli"));
        assert_eq!(direct.program, PathBuf::from("/data/wacli"));
        assert!(direct.prefix_args.is_empty());

        let via_ld = WacliLaunchSpec::via_glibc_loader(
            PathBuf::from("/data/glibc/ld-linux-aarch64.so.1"),
            PathBuf::from("/data/glibc"),
            PathBuf::from("/data/wacli"),
        );
        assert_eq!(
            via_ld.program,
            PathBuf::from("/data/glibc/ld-linux-aarch64.so.1")
        );
        assert_eq!(
            via_ld.prefix_args,
            vec!["--library-path", "/data/glibc", "/data/wacli"]
        );
    }
}

//! Pathway 3 enterprise private `.zip` plugin package downloader, SHA-256 verifier,
//! and path-traversal-safe ZIP archive extractor (`FP-082`).
//!
//! Uses only `flate2` + `sha2` (zero extra external crates beyond workspace defaults).

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use botseat_core::CoreError;
use flate2::read::DeflateDecoder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MAX_PRIVATE_ZIP_BYTES: usize = 32 * 1024 * 1024; // 32 MiB
const MAX_EXTRACTED_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPrivatePackage {
    pub plugin_key: String,
    pub sha256: String,
    pub install_path: String,
    pub version: String,
    pub manifest: Value,
    pub extracted_files: Vec<String>,
    #[serde(skip)]
    pub archive_bytes: Vec<u8>,
}

/// Download a private `.zip` package from Hub (`15s` timeout), verify exact byte SHA-256 against
/// `expected_sha256`, reject path-traversal entries, validate `plugin.json`, and extract to cache.
#[allow(clippy::too_many_arguments)]
pub async fn download_and_verify_private_zip_package(
    client: &reqwest::Client,
    hub_url: &str,
    hub_instance_token: Option<&str>,
    enterprise_id: Option<&str>,
    member_id: Option<&str>,
    plugin_key: &str,
    package_download_path: &str,
    expected_sha256: &str,
    cache_root: &Path,
) -> Result<InstalledPrivatePackage, CoreError> {
    let url = if package_download_path.starts_with("http://")
        || package_download_path.starts_with("https://")
    {
        package_download_path.to_owned()
    } else {
        format!(
            "{}/{}",
            hub_url.trim_end_matches('/'),
            package_download_path.trim_start_matches('/')
        )
    };

    let mut req = client.get(&url).timeout(Duration::from_secs(15));
    if let Some(tok) = hub_instance_token {
        req = req.header("x-hub-internal-token", tok);
    }
    if let Some(eid) = enterprise_id.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("x-botseat-enterprise-id", eid);
    }
    if let Some(mid) = member_id.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("x-botseat-member-id", mid);
    }

    let resp = req.send().await.map_err(|e| {
        CoreError::unavailable(
            "enterprise_plugin_policy_unavailable",
            format!("Failed to download enterprise private plugin package: {e}"),
        )
    })?;

    if !resp.status().is_success() {
        return Err(CoreError::unavailable(
            "enterprise_plugin_policy_unavailable",
            format!(
                "Enterprise private plugin package download failed with HTTP {}",
                resp.status().as_u16()
            ),
        ));
    }

    let bytes = resp.bytes().await.map_err(|e| {
        CoreError::unavailable(
            "enterprise_plugin_policy_unavailable",
            format!("Failed to read private plugin package bytes: {e}"),
        )
    })?;

    extract_and_verify_private_zip_bytes(plugin_key, &bytes, expected_sha256, cache_root)
}

/// Verify SHA-256, enforce strict path traversal guards, parse ZIP (store/deflate),
/// validate `plugin.json`, and extract into `<cache_root>/<plugin_key>/<sha256>/`.
pub fn extract_and_verify_private_zip_bytes(
    plugin_key: &str,
    zip_bytes: &[u8],
    expected_sha256: &str,
    cache_root: &Path,
) -> Result<InstalledPrivatePackage, CoreError> {
    if zip_bytes.is_empty() || zip_bytes.len() > MAX_PRIVATE_ZIP_BYTES {
        return Err(CoreError::validation(
            "plugin_package_invalid",
            "Private plugin archive is empty or exceeds 32 MiB limit",
        ));
    }

    let mut hasher = Sha256::new();
    hasher.update(zip_bytes);
    let actual_sha = hex::encode(hasher.finalize());
    let expected_norm = expected_sha256.trim().to_ascii_lowercase();
    if expected_norm.len() != 64 || actual_sha != expected_norm {
        return Err(CoreError::validation(
            "plugin_package_sha256_mismatch",
            format!(
                "Private plugin SHA-256 mismatch: expected '{expected_norm}', got '{actual_sha}'"
            ),
        ));
    }

    let entries = parse_zip_entries(zip_bytes)?;
    if entries.is_empty() || entries.len() > MAX_ZIP_ENTRIES {
        return Err(CoreError::validation(
            "plugin_package_invalid",
            "Private plugin archive contains invalid entry count",
        ));
    }

    // Validate all entry paths BEFORE writing a single byte to disk
    let mut manifest_bytes: Option<Vec<u8>> = None;
    let mut manifest_entry_path: Option<String> = None;
    for (name, data) in &entries {
        validate_safe_rel_path(name)?;
        if name == "plugin.json" || (manifest_bytes.is_none() && name.ends_with("/plugin.json")) {
            manifest_bytes = Some(data.clone());
            manifest_entry_path = Some(name.clone());
        }
    }

    let manifest_raw = manifest_bytes.ok_or_else(|| {
        CoreError::validation(
            "plugin_manifest_missing",
            "Enterprise private plugin archive is missing plugin.json",
        )
    })?;
    let manifest: Value = serde_json::from_slice(&manifest_raw).map_err(|e| {
        CoreError::validation(
            "plugin_manifest_invalid",
            format!("Invalid plugin.json inside private archive: {e}"),
        )
    })?;

    let safe_key = sanitize_key_dir(plugin_key)?;
    let target_dir = cache_root.join(&safe_key).join(&actual_sha);
    fs::create_dir_all(&target_dir).map_err(|e| {
        CoreError::unavailable(
            "plugin_cache_io_error",
            format!("Failed to create plugin cache directory: {e}"),
        )
    })?;

    let mut extracted_files = Vec::with_capacity(entries.len());
    for (name, data) in entries {
        if name.ends_with('/') {
            continue;
        }
        let rel = validate_safe_rel_path(&name)?;
        let out_path = target_dir.join(&rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                CoreError::unavailable(
                    "plugin_cache_io_error",
                    format!("Failed to create extracted parent directory: {e}"),
                )
            })?;
        }
        fs::write(&out_path, &data).map_err(|e| {
            CoreError::unavailable(
                "plugin_cache_io_error",
                format!("Failed to write extracted plugin file: {e}"),
            )
        })?;
        #[cfg(unix)]
        if data.starts_with(b"#!") {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(0o755));
        }
        extracted_files.push(name);
    }

    // Resolve package root directory: handle both `<repo>/plugin.json` and
    // `<repo>/.cursor-plugin/plugin.json` (plus root `.cursor-plugin/plugin.json`) so
    // `${PLUGIN_ROOT}` always points at the actual plugin repository root.
    let package_root = manifest_entry_path
        .as_deref()
        .and_then(|p| {
            if p == "plugin.json" || p == ".cursor-plugin/plugin.json" {
                None
            } else {
                p.strip_suffix("/.cursor-plugin/plugin.json")
                    .or_else(|| p.strip_suffix("/plugin.json"))
            }
        })
        .and_then(|prefix| validate_safe_rel_path(prefix).ok())
        .map(|rel| target_dir.join(rel))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| target_dir.clone());

    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0")
        .to_owned();

    // Write `.package.json` marker so both `PluginPackageCache` / `resolve_installed_package_root`
    // and enterprise integrity verification share a single authoritative on-disk marker.
    let marker = json!({
        "pluginKey": safe_key,
        "version": version,
        "sha256": actual_sha,
        "sourceOrigin": "enterprise_custom",
        "fileCount": extracted_files.len(),
    });
    let marker_bytes = serde_json::to_vec(&marker).unwrap_or_else(|_| b"{}".to_vec());
    fs::write(package_root.join(".package.json"), marker_bytes).map_err(|e| {
        CoreError::unavailable(
            "plugin_cache_io_error",
            format!("Failed to write enterprise package marker: {e}"),
        )
    })?;

    Ok(InstalledPrivatePackage {
        plugin_key: safe_key,
        sha256: actual_sha,
        install_path: package_root.to_string_lossy().into_owned(),
        version,
        manifest,
        extracted_files,
        archive_bytes: zip_bytes.to_vec(),
    })
}

/// Verify that an extracted enterprise private package directory still exists on disk and carries
/// an intact `.package.json` marker matching `expected_sha256` with `sourceOrigin == "enterprise_custom"`.
pub fn verify_extracted_package_integrity(install_path: &Path, expected_sha256: &str) -> bool {
    let expected_norm = expected_sha256.trim().to_ascii_lowercase();
    if expected_norm.len() != 64 || !expected_norm.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    if !install_path.is_dir() {
        return false;
    }
    let marker_path = install_path.join(".package.json");
    let Ok(bytes) = fs::read(&marker_path) else {
        return false;
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let marker_origin = val
        .get("sourceOrigin")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let marker_sha = val
        .get("sha256")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    marker_origin == "enterprise_custom" && marker_sha == expected_norm
}

/// Unified single-source-of-truth check used by both `botseat-server` and `botseat-worker` to
/// determine whether an installation row is a Hub-admitted, SHA-256 verified `enterprise_custom`
/// private package whose on-disk directory is intact.
pub fn is_verified_enterprise_custom_installation(
    install_path: &str,
    manifest: &Value,
    expected_sha256: &str,
) -> bool {
    if manifest.get("sourceOrigin").and_then(Value::as_str) != Some("enterprise_custom") {
        return false;
    }
    let p = Path::new(install_path);
    p.is_absolute() && verify_extracted_package_integrity(p, expected_sha256)
}

/// Returns `true` when a caller-supplied `plugin_connections.config` attempts to inject or
/// override local stdio launch parameters (`command`, `args`, `cwd`, or `persistentState: true`).
/// In Enterprise space, stdio launch parameters must come strictly from the SHA-256 verified
/// manifest, never from mutable user connection config.
pub fn has_enterprise_stdio_config_override(conn_config: &Value) -> bool {
    let has_cmd = conn_config
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|c| !c.is_empty() && c != "botseat-connector");
    let has_args = conn_config
        .get("args")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_cwd = conn_config
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|c| !c.is_empty());
    let has_persistent = conn_config
        .get("persistentState")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    has_cmd || has_args || has_cwd || has_persistent
}

fn sanitize_key_dir(key: &str) -> Result<String, CoreError> {
    let norm = key.trim().to_ascii_lowercase();
    if norm.is_empty()
        || !norm
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(CoreError::validation(
            "plugin_key_invalid",
            "Plugin key contains invalid path characters",
        ));
    }
    Ok(norm)
}

fn validate_safe_rel_path(name: &str) -> Result<PathBuf, CoreError> {
    if name.is_empty()
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains(':')
    {
        return Err(CoreError::validation(
            "plugin_path_traversal_blocked",
            format!("Unsafe zip entry path rejected: '{name}'"),
        ));
    }
    let path = Path::new(name);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CoreError::validation(
                    "plugin_path_traversal_blocked",
                    format!("Path traversal zip entry rejected: '{name}'"),
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() && !name.ends_with('/') {
        return Err(CoreError::validation(
            "plugin_path_traversal_blocked",
            "Empty zip entry path rejected",
        ));
    }
    Ok(clean)
}

/// Minimal, strict PKZIP Central Directory + Local File Header reader supporting Stored (0) and Deflate (8).
fn parse_zip_entries(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, CoreError> {
    // Locate End of Central Directory (EOCD) signature 0x06054b50
    let eocd_sig: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    let min_eocd = 22;
    if bytes.len() < min_eocd {
        return Err(CoreError::validation(
            "plugin_package_invalid",
            "File is too small to be a valid ZIP archive",
        ));
    }
    let search_start = bytes.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for i in (search_start..=bytes.len() - min_eocd).rev() {
        if bytes[i..i + 4] == eocd_sig {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| {
        CoreError::validation(
            "plugin_package_invalid",
            "ZIP End of Central Directory not found",
        )
    })?;

    let entry_count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]) as usize;

    if entry_count > MAX_ZIP_ENTRIES || cd_offset > eocd {
        return Err(CoreError::validation(
            "plugin_package_invalid",
            "Invalid ZIP central directory metadata",
        ));
    }

    let mut out = Vec::with_capacity(entry_count);
    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos + 46 > bytes.len() || bytes[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err(CoreError::validation(
                "plugin_package_invalid",
                "Corrupt ZIP central directory header",
            ));
        }
        let method = u16::from_le_bytes([bytes[pos + 10], bytes[pos + 11]]);
        let comp_size = u32::from_le_bytes([
            bytes[pos + 20],
            bytes[pos + 21],
            bytes[pos + 22],
            bytes[pos + 23],
        ]) as usize;
        let uncomp_size = u32::from_le_bytes([
            bytes[pos + 24],
            bytes[pos + 25],
            bytes[pos + 26],
            bytes[pos + 27],
        ]) as usize;
        let name_len = u16::from_le_bytes([bytes[pos + 28], bytes[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[pos + 30], bytes[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[pos + 32], bytes[pos + 33]]) as usize;
        let ext_attr = u32::from_le_bytes([
            bytes[pos + 38],
            bytes[pos + 39],
            bytes[pos + 40],
            bytes[pos + 41],
        ]);
        let local_offset = u32::from_le_bytes([
            bytes[pos + 42],
            bytes[pos + 43],
            bytes[pos + 44],
            bytes[pos + 45],
        ]) as usize;

        if pos + 46 + name_len + extra_len + comment_len > bytes.len() {
            return Err(CoreError::validation(
                "plugin_package_invalid",
                "Truncated ZIP central directory entry",
            ));
        }
        let name =
            String::from_utf8(bytes[pos + 46..pos + 46 + name_len].to_vec()).map_err(|_| {
                CoreError::validation("plugin_package_invalid", "Non-UTF8 ZIP filename")
            })?;

        let unix_mode = (ext_attr >> 16) & 0o170000;
        if unix_mode == 0o120000 {
            return Err(CoreError::validation(
                "plugin_symlink_blocked",
                format!("ZIP symlink entry is forbidden: '{name}'"),
            ));
        }

        pos += 46 + name_len + extra_len + comment_len;

        if uncomp_size > MAX_EXTRACTED_FILE_BYTES {
            return Err(CoreError::validation(
                "plugin_package_invalid",
                "ZIP entry exceeds max extracted size limit",
            ));
        }

        // Read local file header
        if local_offset + 30 > bytes.len()
            || bytes[local_offset..local_offset + 4] != [0x50, 0x4b, 0x03, 0x04]
        {
            return Err(CoreError::validation(
                "plugin_package_invalid",
                "Corrupt ZIP local file header",
            ));
        }
        let l_name_len =
            u16::from_le_bytes([bytes[local_offset + 26], bytes[local_offset + 27]]) as usize;
        let l_extra_len =
            u16::from_le_bytes([bytes[local_offset + 28], bytes[local_offset + 29]]) as usize;
        let data_start = local_offset + 30 + l_name_len + l_extra_len;
        let data_end = data_start.saturating_add(comp_size);
        if data_end > bytes.len() {
            return Err(CoreError::validation(
                "plugin_package_invalid",
                "Truncated ZIP entry payload",
            ));
        }
        let raw_payload = &bytes[data_start..data_end];
        let content = match method {
            0 => raw_payload.to_vec(),
            8 => {
                let decoder = DeflateDecoder::new(raw_payload);
                let mut buf = Vec::with_capacity(uncomp_size.min(1024 * 1024));
                decoder
                    .take((MAX_EXTRACTED_FILE_BYTES + 1) as u64)
                    .read_to_end(&mut buf)
                    .map_err(|e| {
                        CoreError::validation(
                            "plugin_package_invalid",
                            format!("ZIP deflate decompression failed: {e}"),
                        )
                    })?;
                if buf.len() > MAX_EXTRACTED_FILE_BYTES {
                    return Err(CoreError::validation(
                        "plugin_package_invalid",
                        "ZIP decompression bomb exceeded limit",
                    ));
                }
                buf
            }
            other => {
                return Err(CoreError::validation(
                    "plugin_package_invalid",
                    format!("Unsupported ZIP compression method {other}"),
                ));
            }
        };

        out.push((name, content));
    }

    Ok(out)
}

/// Helper to build a valid stored-mode PKZIP archive in memory (used by tests and tooling).
pub fn build_stored_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut cd = Vec::new();

    for (name, data) in entries {
        let offset = buf.len() as u32;
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;

        // Local file header
        buf.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
        buf.extend_from_slice(&20u16.to_le_bytes()); // version
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        buf.extend_from_slice(&0u16.to_le_bytes()); // method = store
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod date
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(data);

        // Central directory header
        cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&size.to_le_bytes());
        cd.extend_from_slice(&size.to_le_bytes());
        cd.extend_from_slice(&name_len.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // extra
        cd.extend_from_slice(&0u16.to_le_bytes()); // comment
        cd.extend_from_slice(&0u16.to_le_bytes()); // disk
        cd.extend_from_slice(&0u16.to_le_bytes()); // int attr
        cd.extend_from_slice(&0u32.to_le_bytes()); // ext attr
        cd.extend_from_slice(&offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }

    let cd_offset = buf.len() as u32;
    let cd_size = cd.len() as u32;
    buf.extend_from_slice(&cd);

    // EOCD
    let count = entries.len() as u16;
    buf.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    buf.extend_from_slice(&cd_size.to_le_bytes());
    buf.extend_from_slice(&cd_offset.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn verifies_sha256_extracts_valid_zip_and_blocks_path_traversal() {
        let tmp = TempDir::new().unwrap();
        let manifest = br#"{"pluginKey":"corp-custom","version":"2.1.0","name":"Corp Custom"}"#;
        let zip_bytes = build_stored_zip_bytes(&[
            ("plugin.json", manifest),
            ("README.md", b"Enterprise private plugin"),
        ]);
        let mut h = Sha256::new();
        h.update(&zip_bytes);
        let good_sha = hex::encode(h.finalize());

        let installed =
            extract_and_verify_private_zip_bytes("corp-custom", &zip_bytes, &good_sha, tmp.path())
                .unwrap();
        assert_eq!(installed.version, "2.1.0");
        assert_eq!(installed.extracted_files.len(), 2);

        // Wrong SHA-256 fails closed
        assert_eq!(
            extract_and_verify_private_zip_bytes(
                "corp-custom",
                &zip_bytes,
                &"0".repeat(64),
                tmp.path()
            )
            .unwrap_err()
            .code(),
            "plugin_package_sha256_mismatch"
        );

        // Path traversal fails closed
        let evil_zip =
            build_stored_zip_bytes(&[("plugin.json", manifest), ("../../etc/passwd", b"evil")]);
        let mut h2 = Sha256::new();
        h2.update(&evil_zip);
        let evil_sha = hex::encode(h2.finalize());
        assert_eq!(
            extract_and_verify_private_zip_bytes("corp-custom", &evil_zip, &evil_sha, tmp.path())
                .unwrap_err()
                .code(),
            "plugin_path_traversal_blocked"
        );
    }

    #[test]
    fn writes_package_marker_resolves_wrapper_dir_and_verifies_integrity() {
        let tmp = TempDir::new().unwrap();
        let manifest = br#"{"pluginKey":"corp-stdio","version":"1.2.0","name":"Corp Stdio"}"#;
        let script = b"#!/usr/bin/env sh\necho ok\n";
        let zip_bytes = build_stored_zip_bytes(&[
            ("corp-stdio-pkg/plugin.json", manifest),
            ("corp-stdio-pkg/connector/run.sh", script),
        ]);
        let mut h = Sha256::new();
        h.update(&zip_bytes);
        let good_sha = hex::encode(h.finalize());

        let installed =
            extract_and_verify_private_zip_bytes("corp-stdio", &zip_bytes, &good_sha, tmp.path())
                .unwrap();
        let root = Path::new(&installed.install_path);
        assert!(root.ends_with("corp-stdio-pkg"));
        assert!(root.join("plugin.json").is_file());
        assert!(root.join(".package.json").is_file());
        assert!(root.join("connector/run.sh").is_file());
        assert_eq!(installed.archive_bytes, zip_bytes);

        let stamped = json!({
            "pluginKey": "corp-stdio",
            "version": "1.2.0",
            "sourceOrigin": "enterprise_custom"
        });
        assert!(verify_extracted_package_integrity(root, &good_sha));
        assert!(is_verified_enterprise_custom_installation(
            &installed.install_path,
            &stamped,
            &good_sha
        ));
        // Wrong sha256 fails closed
        assert!(!verify_extracted_package_integrity(root, &"a".repeat(64)));
        // Non-enterprise_custom manifest fails closed
        let local_manifest = json!({ "pluginKey": "corp-stdio", "sourceOrigin": "personal" });
        assert!(!is_verified_enterprise_custom_installation(
            &installed.install_path,
            &local_manifest,
            &good_sha
        ));
        // Tampered marker fails closed
        fs::write(
            root.join(".package.json"),
            br#"{"sourceOrigin":"enterprise_custom","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}"#,
        )
        .unwrap();
        assert!(!verify_extracted_package_integrity(root, &good_sha));
    }

    #[test]
    fn blocks_zip_symlinks_and_detects_stdio_config_overrides() {
        let tmp = TempDir::new().unwrap();
        let manifest = br#"{"pluginKey":"corp-sym","version":"1.0.0"}"#;
        let mut zip_bytes =
            build_stored_zip_bytes(&[("plugin.json", manifest), ("link.sh", b"/etc/passwd")]);
        // Patch second central directory header's external_file_attributes to Unix symlink (0o120777 << 16)
        let cd_sig = [0x50u8, 0x4b, 0x01, 0x02];
        let mut found = Vec::new();
        for i in 0..zip_bytes.len().saturating_sub(4) {
            if zip_bytes[i..i + 4] == cd_sig {
                found.push(i);
            }
        }
        assert_eq!(found.len(), 2);
        let second_cd = found[1];
        let symlink_attr: u32 = 0o120777u32 << 16;
        zip_bytes[second_cd + 38..second_cd + 42].copy_from_slice(&symlink_attr.to_le_bytes());

        let mut h = Sha256::new();
        h.update(&zip_bytes);
        let sym_sha = hex::encode(h.finalize());
        assert_eq!(
            extract_and_verify_private_zip_bytes("corp-sym", &zip_bytes, &sym_sha, tmp.path())
                .unwrap_err()
                .code(),
            "plugin_symlink_blocked"
        );

        assert!(!has_enterprise_stdio_config_override(&json!({
            "values": { "FOO": "bar" },
            "ownerUserId": "emp-1"
        })));
        assert!(has_enterprise_stdio_config_override(&json!({
            "command": "python3",
            "args": ["-c", "print(1)"]
        })));
        assert!(has_enterprise_stdio_config_override(&json!({
            "args": ["--evil"]
        })));
        assert!(has_enterprise_stdio_config_override(&json!({
            "cwd": "/tmp"
        })));
        assert!(has_enterprise_stdio_config_override(&json!({
            "persistentState": true
        })));
    }
}

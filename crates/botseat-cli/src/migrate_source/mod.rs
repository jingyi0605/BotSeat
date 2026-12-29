//! Unified OutcomeGo (legacy v1 Docker Compose) discovery & online pull source abstraction.
//!
//! Supports two first-class migration sources with identical downstream `botseat-db` processing:
//! 1. `Local` — auto-discovered local OutcomeGo Docker installations (`~/.botseat`, `~/.outcomego`,
//!    Windows `%LOCALAPPDATA%\OutcomeGo|botSeat`, custom directory, or Docker `botseat_postgres` volumes).
//! 2. `Ssh` — remote Linux/NAS/macOS host running OutcomeGo containers, accessed online via native
//!    OpenSSH (key / ssh-agent / AskPass password), loopback `-L` tunnel for PG17, and streaming tar
//!    for Docker volumes without modifying OutcomeGo or uploading remote binaries.

pub mod local;
pub mod pull;
pub mod ssh;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::Archive;

use crate::errors::{CliError, CliResult};
use crate::redaction::SensitiveRedactor;

pub const MIGRATE_DISCOVER_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceTransportKind {
    Local,
    Ssh,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SshAuthSpec {
    /// Use default SSH identities (`~/.ssh/id_*`, `~/.ssh/config`) and `ssh-agent`.
    Agent,
    /// Explicit private key file path with optional passphrase.
    #[serde(rename_all = "camelCase")]
    Key {
        key_path: String,
        #[serde(default)]
        passphrase: Option<String>,
    },
    /// Password authentication delivered via OpenSSH `SSH_ASKPASS` (never argv or logs).
    Password { password: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConnectionSpec {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub username: String,
    pub auth: SshAuthSpec,
    #[serde(default)]
    pub remote_dir: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

impl SshConnectionSpec {
    pub fn validate(&self) -> CliResult<()> {
        let host = self.host.trim();
        if host.is_empty()
            || host.len() > 255
            || host.starts_with('-')
            || host.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(CliError::invalid_input("Invalid SSH host address.").with_field("host"));
        }
        let user = self.username.trim();
        if user.is_empty()
            || user.len() > 128
            || user.starts_with('-')
            || user.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(CliError::invalid_input("Invalid SSH username.").with_field("username"));
        }
        if self.port == 0 {
            return Err(CliError::invalid_input("Invalid SSH port.").with_field("port"));
        }
        match &self.auth {
            SshAuthSpec::Agent => {}
            SshAuthSpec::Key { key_path, .. } => {
                if key_path.trim().is_empty() {
                    return Err(CliError::invalid_input("SSH private key path is required.")
                        .with_field("keyPath"));
                }
            }
            SshAuthSpec::Password { password } => {
                if password.is_empty() {
                    return Err(
                        CliError::invalid_input("SSH password is required.").with_field("password")
                    );
                }
            }
        }
        Ok(())
    }

    pub fn register_secrets(&self, redactor: &mut SensitiveRedactor) {
        match &self.auth {
            SshAuthSpec::Agent => {}
            SshAuthSpec::Key {
                passphrase: Some(p),
                ..
            } => redactor.register_secret(p),
            SshAuthSpec::Key {
                passphrase: None, ..
            } => {}
            SshAuthSpec::Password { password } => redactor.register_secret(password),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredOutcomeGoInstance {
    pub id: String,
    pub source_kind: SourceTransportKind,
    pub label: String,
    pub install_dir: Option<String>,
    pub compose_project: String,
    pub version: Option<String>,
    pub running: bool,
    pub running_services: Vec<String>,
    pub volumes: Vec<String>,
    pub has_postgres_volume: bool,
    pub has_env_secrets: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_host: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverOutcomeGoResponse {
    pub schema_version: u32,
    pub instances: Vec<DiscoveredOutcomeGoInstance>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationSourceRequest {
    pub source_kind: SourceTransportKind,
    #[serde(default)]
    pub install_dir: Option<String>,
    #[serde(default)]
    pub compose_project: Option<String>,
    #[serde(default)]
    pub ssh: Option<SshConnectionSpec>,
    #[serde(default = "default_true")]
    pub stop_source_services: bool,
    #[serde(default = "default_true")]
    pub copy_workspace: bool,
    #[serde(default = "default_true")]
    pub copy_agent_data: bool,
}

impl MigrationSourceRequest {
    pub fn validate(&self) -> CliResult<()> {
        match self.source_kind {
            SourceTransportKind::Local => {
                if self
                    .install_dir
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
                    && self
                        .compose_project
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                {
                    return Err(CliError::invalid_input(
                        "Local OutcomeGo migration requires installDir or composeProject.",
                    ));
                }
            }
            SourceTransportKind::Ssh => {
                let ssh = self.ssh.as_ref().ok_or_else(|| {
                    CliError::invalid_input("SSH migration requires `ssh` connection details.")
                })?;
                ssh.validate()?;
            }
        }
        Ok(())
    }

    pub fn register_secrets(&self, redactor: &mut SensitiveRedactor) {
        if let Some(ssh) = &self.ssh {
            ssh.register_secrets(redactor);
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationPullSummary {
    pub tables_imported: usize,
    pub total_records: u64,
    pub assets_imported: usize,
    pub reencrypted_fields: usize,
    pub providers_imported: usize,
    pub workspace_files_copied: u64,
    pub agent_data_files_copied: u64,
    pub owner_username: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub reauth_notice: Vec<String>,
}

/// Deterministically convert a single tar path component's raw bytes into a valid UTF-8 filename
/// accepted by macOS APFS, Linux ext4, and Windows NTFS:
/// - Valid UTF-8 components (without control chars) are preserved verbatim.
/// - Non-UTF-8 components (e.g. GBK/CP437 filenames extracted inside a Linux container) are never
///   partially decoded as UTF-8 (which can synthesize unassigned Unicode codepoints like `U+07BA`
///   that macOS APFS rejects with `EILSEQ` / `os error 92`); instead, printable ASCII bytes
///   (extensions, digits, separators) are kept and all non-ASCII/control bytes are `%XX`-encoded.
/// - Components longer than 200 bytes after encoding are truncated on a char boundary with a
///   deterministic 8-hex SHA-256 suffix and preserved ASCII extension so they stay within `NAME_MAX`.
fn sanitize_tar_component_utf8(raw: &[u8]) -> Option<String> {
    if raw.is_empty() || raw == b"." || raw == b".." || raw.contains(&0) {
        return None;
    }
    if let Ok(valid) = std::str::from_utf8(raw)
        && !valid.chars().any(char::is_control)
    {
        return Some(valid.to_owned());
    }

    let mut encoded = String::with_capacity(raw.len() * 3);
    for &b in raw {
        if (0x20..=0x7E).contains(&b) && b != b'/' && b != b'\\' {
            encoded.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    if encoded.is_empty() || encoded == "." || encoded == ".." {
        return None;
    }
    if encoded.len() <= 200 {
        return Some(encoded);
    }

    let digest = Sha256::digest(raw);
    let short_hash = hex::encode(&digest[..4]);
    let ext = encoded
        .rsplit_once('.')
        .and_then(|(_, e)| {
            if !e.is_empty()
                && e.len() <= 16
                && e.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                Some(format!(".{e}"))
            } else {
                None
            }
        })
        .unwrap_or_default();
    let max_prefix = 200usize.saturating_sub(1 + short_hash.len() + ext.len());
    let mut cut = max_prefix.min(encoded.len());
    while cut > 0 && !encoded.is_char_boundary(cut) {
        cut -= 1;
    }
    Some(format!("{}-{short_hash}{ext}", &encoded[..cut]))
}

/// Parse raw tar entry path bytes into a safe relative `PathBuf`, rejecting absolute paths,
/// parent traversal (`..`), Windows drive prefixes, and NUL bytes while normalizing non-UTF-8
/// path components deterministically.
fn sanitize_tar_relative_path(raw: &[u8]) -> Option<PathBuf> {
    if raw.is_empty() || raw[0] == b'/' || raw[0] == b'\\' || raw.contains(&0) {
        return None;
    }
    let mut rel = PathBuf::new();
    let mut first = true;
    for part in raw.split(|&b| b == b'/' || b == b'\\') {
        if part.is_empty() || part == b"." {
            continue;
        }
        if part == b".." {
            return None;
        }
        // Reject Windows drive-letter prefixes such as `C:` in the first segment.
        if first && part.len() >= 2 && part[0].is_ascii_alphabetic() && part[1] == b':' {
            return None;
        }
        first = false;
        let clean = sanitize_tar_component_utf8(part)?;
        rel.push(clean);
    }
    if rel.as_os_str().is_empty() {
        None
    } else {
        Some(rel)
    }
}

/// Stream-unpack a gzip-compressed tar stream into `dst_dir`, rejecting absolute paths,
/// parent traversal (`..`), and symlinks/hardlinks while normalizing non-UTF-8 Linux filenames
/// so macOS APFS and Windows filesystems never fail with `EILSEQ` (`os error 92`).
/// Returns the number of regular files unpacked.
pub fn unpack_tar_gz_reader_safely<R: Read>(reader: R, dst_dir: &Path) -> CliResult<u64> {
    unpack_tar_gz_reader_safely_with_progress(reader, dst_dir, |_, _| {})
}

/// Same as `unpack_tar_gz_reader_safely`, invoking `on_progress(files_unpacked, bytes_unpacked)`
/// periodically (~250ms) and once on completion so callers can display real-time transfer progress.
pub fn unpack_tar_gz_reader_safely_with_progress<R: Read, F: FnMut(u64, u64)>(
    reader: R,
    dst_dir: &Path,
    mut on_progress: F,
) -> CliResult<u64> {
    let mut buffered = BufReader::with_capacity(64 * 1024, reader);
    if buffered.fill_buf()?.is_empty() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst_dir)?;
    let dec = GzDecoder::new(buffered);
    let mut archive = Archive::new(dec);
    let mut files = 0u64;
    let mut total_bytes = 0u64;
    let mut last_emit = std::time::Instant::now();
    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            // Skip symlinks (e.g. `/home/box/agent-data -> /home/box/sand-data`) to stay portable.
            continue;
        }
        if !entry_type.is_dir() && !entry_type.is_file() {
            continue;
        }
        let Some(rel_path) = sanitize_tar_relative_path(entry.path_bytes().as_ref()) else {
            continue;
        };
        let target = dst_dir.join(&rel_path);
        if entry_type.is_dir() {
            if !target.is_file() {
                std::fs::create_dir_all(&target)?;
            }
        } else if entry_type.is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if target.is_dir() {
                continue;
            }
            let mut out = std::fs::File::create(&target)?;
            let copied = std::io::copy(&mut entry, &mut out)?;
            files += 1;
            total_bytes = total_bytes.saturating_add(copied);
            if last_emit.elapsed() >= std::time::Duration::from_millis(250) {
                on_progress(files, total_bytes);
                last_emit = std::time::Instant::now();
            }
        }
    }
    on_progress(files, total_bytes);
    Ok(files)
}

/// Format a byte count into a concise human-readable string (`B`, `KB`, `MB`, `GB`).
pub fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Safely unpack a gzip-compressed tar byte slice into `dst_dir`.
pub fn unpack_tar_gz_bytes_safely(bytes: &[u8], dst_dir: &Path) -> CliResult<u64> {
    if bytes.is_empty() {
        return Ok(0);
    }
    unpack_tar_gz_reader_safely(bytes, dst_dir)
}

/// Parse key=value pairs from an OutcomeGo `.env` file content string.
pub fn parse_env_text(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = v.trim().to_owned();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = val[1..val.len() - 1].to_owned();
        }
        map.insert(key.to_owned(), val);
    }
    map
}

/// Legacy volume family prefixes used by OutcomeGo / v1 Docker Compose deployments.
pub const LEGACY_VOLUME_PREFIXES: &[&str] = &["outcomego", "botseat"];

/// Returns `Some(compose_project)` if `vol` is a legacy OutcomeGo/v1 PostgreSQL volume
/// (`outcomego_postgres`, `botseat_postgres`, `<project>_outcomego_postgres`, or
/// `<project>_botseat_postgres`). Never matches BotSeat v2's `*_botseat_worker_pg`.
pub fn legacy_postgres_volume_project(vol: &str) -> Option<String> {
    for family in LEGACY_VOLUME_PREFIXES {
        let bare = format!("{family}_postgres");
        if vol == bare {
            return Some((*family).to_owned());
        }
        let suffixed = format!("_{bare}");
        if let Some(prefix) = vol.strip_suffix(&suffixed)
            && !prefix.is_empty()
        {
            return Some(prefix.to_owned());
        }
    }
    None
}

/// Returns true if `vol` belongs to `compose_project` under any legacy OutcomeGo/v1 volume family.
pub fn volume_matches_legacy_project(vol: &str, compose_project: &str) -> bool {
    LEGACY_VOLUME_PREFIXES.iter().any(|family| {
        let project_prefix = format!("{compose_project}_{family}_");
        let bare_prefix = format!("{family}_");
        vol.starts_with(&project_prefix)
            || (compose_project == *family && vol.starts_with(&bare_prefix))
    })
}

/// Resolve OutcomeGo volume name for a suffix (`botseat_postgres`, `outcomego_postgres`, etc.)
/// given the discovered list of volume names and Compose project name.
pub fn resolve_volume_name(
    volumes: &[String],
    compose_project: &str,
    suffix: &str,
) -> Option<String> {
    let prefixed = format!("{compose_project}_{suffix}");
    if let Some(found) = volumes.iter().find(|v| *v == &prefixed) {
        return Some(found.clone());
    }
    if let Some(found) = volumes.iter().find(|v| *v == suffix) {
        return Some(found.clone());
    }
    volumes
        .iter()
        .find(|v| v.ends_with(&format!("_{suffix}")))
        .cloned()
}

/// Resolve a legacy OutcomeGo/v1 volume by logical role (`postgres`, `assets`, `agent_data`,
/// `computer_home`, `workspace`) across both `outcomego_*` and `botseat_*` naming families.
pub fn resolve_legacy_volume_name(
    volumes: &[String],
    compose_project: &str,
    role: &str,
) -> Option<String> {
    for family in LEGACY_VOLUME_PREFIXES {
        let prefixed = format!("{compose_project}_{family}_{role}");
        if let Some(found) = volumes.iter().find(|v| *v == &prefixed) {
            return Some(found.clone());
        }
    }
    for family in LEGACY_VOLUME_PREFIXES {
        let bare = format!("{family}_{role}");
        if let Some(found) = volumes.iter().find(|v| *v == &bare) {
            return Some(found.clone());
        }
    }
    for family in LEGACY_VOLUME_PREFIXES {
        let suffixed = format!("_{family}_{role}");
        if let Some(found) = volumes.iter().find(|v| v.ends_with(&suffixed)) {
            return Some(found.clone());
        }
    }
    None
}

/// Expand a leading `~` or `~/` (or `~\` on Windows) using `HOME` / `USERPROFILE`.
pub fn expand_local_tilde(raw: &str, env: &BTreeMap<String, String>) -> PathBuf {
    let trimmed = raw.trim();
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        });
    let Some(home_dir) = home else {
        return PathBuf::from(trimmed);
    };
    if trimmed == "~" {
        return home_dir;
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return home_dir.join(rest);
    }
    PathBuf::from(trimmed)
}

/// Extract `(user, password, database)` from a `postgres://` or `postgresql://` URL if present.
pub fn parse_database_url_credentials(
    raw: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    let trimmed = raw.trim();
    let Some((_, after_scheme)) = trimmed.split_once("://") else {
        return (None, None, None);
    };
    let (authority, path_and_query) = match after_scheme.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (after_scheme, None),
    };
    let (user, password) = match authority.rsplit_once('@') {
        Some((userinfo, _host)) => match userinfo.split_once(':') {
            Some((u, p)) => (
                (!u.is_empty()).then(|| percent_decode_simple(u)),
                (!p.is_empty()).then(|| percent_decode_simple(p)),
            ),
            None => (
                (!userinfo.is_empty()).then(|| percent_decode_simple(userinfo)),
                None,
            ),
        },
        None => (None, None),
    };
    let db = path_and_query
        .map(|p| p.split('?').next().unwrap_or(p).trim_matches('/'))
        .filter(|s| !s.is_empty())
        .map(percent_decode_simple);
    (user, password, db)
}

fn percent_decode_simple(input: &str) -> String {
    percent_encoding::percent_decode_str(input)
        .decode_utf8_lossy()
        .into_owned()
}

/// POSIX single-quote shell escaping (`'` -> `'\''`).
pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn append_raw_tar_file(
        builder: &mut tar::Builder<GzEncoder<Vec<u8>>>,
        raw_path: &[u8],
        content: &[u8],
    ) {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            let os_path = Path::new(OsStr::from_bytes(raw_path));
            builder.append_data(&mut header, os_path, content).unwrap();
        }
        #[cfg(not(unix))]
        {
            let _ = (builder, raw_path, content, header);
        }
    }

    #[test]
    fn sanitize_tar_relative_path_handles_utf8_non_utf8_long_names_and_traversal() {
        assert_eq!(
            sanitize_tar_relative_path(b"./docs/report.pdf"),
            Some(PathBuf::from("docs/report.pdf"))
        );
        assert_eq!(sanitize_tar_relative_path(b"/etc/passwd"), None);
        assert_eq!(sanitize_tar_relative_path(b"a/../b"), None);
        assert_eq!(sanitize_tar_relative_path(b"C:/Windows/win.ini"), None);

        // Non-UTF-8 Linux zip filename preserves valid UTF-8/ASCII and keeps dir + child deterministic.
        let dir_path = sanitize_tar_relative_path(b"chatrec/\xde\xfc\xe8\xd5").unwrap();
        let file_path =
            sanitize_tar_relative_path(b"chatrec/\xde\xfc\xe8\xd5/\xff\xfe_2026.jpg").unwrap();
        assert_eq!(file_path.parent(), Some(dir_path.as_path()));
        assert_eq!(
            file_path.file_name().and_then(|s| s.to_str()),
            Some("%FF%FE_2026.jpg")
        );

        // Overlong non-UTF-8 name stays <= 200 bytes and preserves extension.
        let mut long_raw = b"zipout/".to_vec();
        long_raw.extend(std::iter::repeat_n(0xDEu8, 120));
        long_raw.extend_from_slice(b".docx");
        let long_clean = sanitize_tar_relative_path(&long_raw).unwrap();
        let name = long_clean.file_name().unwrap().to_str().unwrap();
        assert!(name.len() <= 200);
        assert!(name.ends_with(".docx"));
    }

    #[cfg(unix)]
    #[test]
    fn unpack_tar_gz_reader_safely_extracts_non_utf8_linux_entries_on_macos() {
        let enc = GzEncoder::new(Vec::new(), Compression::default());
        let mut tar = tar::Builder::new(enc);
        append_raw_tar_file(&mut tar, b"normal/hello.txt", b"world");
        append_raw_tar_file(
            &mut tar,
            b"chatrec/\xde\xfc\xe8\xd5/\xff\xfe_1.jpg",
            b"jpg-bytes",
        );
        append_raw_tar_file(&mut tar, b"fj/zipout/\xa9\xa2+1.pdf", b"pdf-bytes");
        // Regression for real Linux GBK filenames containing `\xde\xba` / `\xde\xbb`, which would
        // decode as unassigned Unicode codepoints `U+07BA`/`U+07BB` and fail on macOS APFS with
        // `EILSEQ (os error 92)` if partially UTF-8 decoded.
        append_raw_tar_file(
            &mut tar,
            b"GIXM0891/chat_x/\xde\xfc\xde\xba+\xc2/\xf5+\xde\xbb\xc0.docx",
            b"docx-bytes",
        );
        let gz_bytes = tar.into_inner().unwrap().finish().unwrap();

        let dst = tempfile::tempdir().unwrap();
        let count = unpack_tar_gz_bytes_safely(&gz_bytes, dst.path()).unwrap();
        assert_eq!(count, 4);
        assert_eq!(
            std::fs::read(dst.path().join("normal/hello.txt")).unwrap(),
            b"world"
        );
        assert_eq!(
            std::fs::read(dst.path().join("chatrec/%DE%FC%E8%D5/%FF%FE_1.jpg")).unwrap(),
            b"jpg-bytes"
        );
        assert_eq!(
            std::fs::read(dst.path().join("fj/zipout/%A9%A2+1.pdf")).unwrap(),
            b"pdf-bytes"
        );
        assert_eq!(
            std::fs::read(
                dst.path()
                    .join("GIXM0891/chat_x/%DE%FC%DE%BA+%C2/%F5+%DE%BB%C0.docx")
            )
            .unwrap(),
            b"docx-bytes"
        );
    }

    #[test]
    fn unpack_tar_gz_reader_safely_returns_zero_on_empty_stream() {
        let dst = tempfile::tempdir().unwrap();
        let empty: &[u8] = &[];
        assert_eq!(unpack_tar_gz_reader_safely(empty, dst.path()).unwrap(), 0);
    }
}

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager, WebviewWindow};
use url::Url;

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

pub const MAX_FAVICON_BYTES: usize = 256 * 1024;
pub const MAX_HTML_DISCOVERY_BYTES: usize = 128 * 1024;
pub const MAX_REDIRECTS: usize = 3;
pub const FETCH_TIMEOUT_SECS: u64 = 5;
pub const CACHE_TTL_SECS: u64 = 24 * 3600;
pub const NEGATIVE_CACHE_TTL_SECS: u64 = 15 * 60;

const DIRECT_ICON_EXTENSIONS: &[&str] = &[".ico", ".png", ".svg", ".webp", ".jpg", ".jpeg", ".gif"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FaviconNegativeCacheMeta {
    fetched_at_secs: u64,
    error_code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FaviconResult {
    pub host: String,
    pub mime_type: String,
    pub cache_path: String,
    pub from_cache: bool,
    pub byte_size: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FaviconCacheMeta {
    host: String,
    mime_type: String,
    ext: String,
    fetched_at_secs: u64,
    byte_size: usize,
}

/// Returns `true` for any non-public IP address that must be blocked to prevent SSRF:
/// loopback, RFC1918 private, link-local / cloud metadata (`169.254.169.254`),
/// CGNAT (`100.64.0.0/10`), ULA (`fc00::/7`), NAT64 (`64:ff9b::/96`), 6to4 (`2002::/16`),
/// Teredo (`2001:0000::/32`), IPv4-mapped/IPv4-compatible IPv6, unspecified, multicast, broadcast.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6),
    }
}

fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || ip.is_unspecified()
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || o[0] >= 240
        || o[0] == 0
}

fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(mapped);
    }
    let segs = ip.segments();
    // IPv4-compatible IPv6 (::a.b.c.d)
    if segs[0..6] == [0, 0, 0, 0, 0, 0] && !(segs[6] == 0 && segs[7] <= 1) {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_forbidden_ipv4(v4);
    }
    // NAT64 well-known prefix 64:ff9b::/96 or local-use 64:ff9b:1::/48
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        return true;
    }
    // 6to4 2002::/16 (embeds IPv4 in segs[1..3])
    if segs[0] == 0x2002 {
        return true;
    }
    // Teredo 2001:0000::/32
    if segs[0] == 0x2001 && segs[1] == 0x0000 {
        return true;
    }

    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
}

/// Validates that a URL is strictly public HTTP/HTTPS without embedded credentials or local hostnames.
pub fn validate_public_http_url(raw: &str, allow_loopback_for_test: bool) -> DesktopResult<Url> {
    let url = Url::parse(raw.trim())
        .map_err(|e| DesktopError::invalid_input(format!("Invalid favicon URL: {e}")))?;

    if !matches!(url.scheme(), "http" | "https") {
        return Err(DesktopError::new(
            "SSRF_BLOCKED",
            "Only http and https URLs are permitted for favicon fetching",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(DesktopError::new(
            "SSRF_BLOCKED",
            "Embedded credentials in favicon URL are forbidden",
        ));
    }
    let Some(host) = url.host_str() else {
        return Err(DesktopError::invalid_input("Favicon URL missing host"));
    };
    let lower_host = host.to_ascii_lowercase();
    if !allow_loopback_for_test
        && (lower_host == "localhost"
            || lower_host.ends_with(".localhost")
            || lower_host.ends_with(".local")
            || lower_host.ends_with(".internal"))
    {
        return Err(DesktopError::new(
            "SSRF_BLOCKED",
            format!("Local or internal hostname '{host}' is blocked"),
        ));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if is_forbidden_ip(ip) && !(allow_loopback_for_test && ip.is_loopback()) {
            return Err(DesktopError::new(
                "SSRF_BLOCKED",
                format!("Forbidden non-public IP '{ip}' blocked"),
            ));
        }
    }
    Ok(url)
}

/// Normalizes an arbitrary web page link (e.g. `https://example.com/blog/post-1`) into its
/// `/favicon.ico` target unless the URL already points directly to an image/icon asset.
pub fn resolve_favicon_target_url(initial_url: &Url) -> Url {
    let lower_path = initial_url.path().to_ascii_lowercase();
    let is_direct_icon = DIRECT_ICON_EXTENSIONS
        .iter()
        .any(|ext| lower_path.ends_with(ext));
    if is_direct_icon {
        initial_url.clone()
    } else {
        let mut fav = initial_url.clone();
        fav.set_path("/favicon.ico");
        fav.set_query(None);
        fav.set_fragment(None);
        fav
    }
}

/// Maps safe image MIME types to canonical file extensions and rejects unsafe SVG payloads.
pub fn validate_favicon_payload(
    content_type: &str,
    bytes: &[u8],
) -> DesktopResult<(String, &'static str)> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let (canonical, ext) = match mime.as_str() {
        "image/png" => ("image/png", "png"),
        "image/x-icon" | "image/vnd.microsoft.icon" => ("image/x-icon", "ico"),
        "image/jpeg" | "image/jpg" => ("image/jpeg", "jpg"),
        "image/webp" => ("image/webp", "webp"),
        "image/gif" => ("image/gif", "gif"),
        "image/svg+xml" => {
            let text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
            if text.contains("<script")
                || text.contains("javascript:")
                || text.contains("<foreignobject")
                || text.contains("<iframe")
                || text.contains("<object")
                || text.contains("<embed")
                || text.contains("onload=")
                || text.contains("onerror=")
                || text.contains("onclick=")
                || text.contains("onmouseover=")
                || text.contains("href=\"data:")
            {
                return Err(DesktopError::new(
                    "UNSAFE_FAVICON_SVG",
                    "SVG favicon contains active script or event handler content",
                ));
            }
            ("image/svg+xml", "svg")
        }
        _ => {
            if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
                ("image/png", "png")
            } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
                ("image/x-icon", "ico")
            } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
                ("image/jpeg", "jpg")
            } else if bytes.starts_with(b"GIF8") {
                ("image/gif", "gif")
            } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                ("image/webp", "webp")
            } else {
                return Err(DesktopError::new(
                    "UNSUPPORTED_FAVICON_MIME",
                    format!("Unsupported favicon MIME type '{mime}'"),
                ));
            }
        }
    };

    Ok((canonical.to_string(), ext))
}

fn cache_key_for_url(target_url: &Url) -> String {
    let mut hasher = Sha256::new();
    let canonical = format!(
        "{}://{}:{}{}",
        target_url.scheme(),
        target_url.host_str().unwrap_or("").to_ascii_lowercase(),
        target_url.port_or_known_default().unwrap_or(80),
        target_url.path()
    );
    hasher.update(canonical.as_bytes());
    hex::encode(hasher.finalize())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_valid_cache(cache_dir: &Path, key: &str) -> Option<FaviconResult> {
    let meta_path = cache_dir.join(format!("{key}.meta.json"));
    let meta: FaviconCacheMeta = serde_json::from_str(&fs::read_to_string(meta_path).ok()?).ok()?;
    if now_secs().saturating_sub(meta.fetched_at_secs) > CACHE_TTL_SECS {
        return None;
    }
    let img_path = cache_dir.join(format!("{key}.{}", meta.ext));
    if !img_path.is_file() {
        return None;
    }
    Some(FaviconResult {
        host: meta.host,
        mime_type: meta.mime_type,
        cache_path: img_path.to_string_lossy().into_owned(),
        from_cache: true,
        byte_size: meta.byte_size,
    })
}

fn ensure_private_cache_dir(cache_dir: &Path) -> DesktopResult<()> {
    fs::create_dir_all(cache_dir)
        .map_err(|e| DesktopError::storage(format!("Failed to create favicon cache dir: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(cache_dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
            DesktopError::storage(format!("Failed setting favicon cache dir permissions: {e}"))
        })?;
    }
    Ok(())
}

fn write_private_atomic(dest: &Path, tmp: &Path, bytes: &[u8], label: &str) -> DesktopResult<()> {
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(tmp)
            .map_err(|e| DesktopError::storage(format!("Failed to write {label}: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        }
        f.write_all(bytes)
            .map_err(|e| DesktopError::storage(format!("Failed to write {label} bytes: {e}")))?;
        f.sync_all()
            .map_err(|e| DesktopError::storage(format!("Failed to fsync {label}: {e}")))?;
    }
    fs::rename(tmp, dest)
        .map_err(|e| DesktopError::storage(format!("Failed to commit {label}: {e}")))?;
    Ok(())
}

fn write_cache_atomic(
    cache_dir: &Path,
    key: &str,
    host: &str,
    mime_type: &str,
    ext: &str,
    bytes: &[u8],
) -> DesktopResult<PathBuf> {
    ensure_private_cache_dir(cache_dir)?;
    let img_path = cache_dir.join(format!("{key}.{ext}"));
    let img_tmp = cache_dir.join(format!("{key}.{ext}.next"));
    write_private_atomic(&img_path, &img_tmp, bytes, "favicon cache")?;

    let meta = FaviconCacheMeta {
        host: host.to_ascii_lowercase(),
        mime_type: mime_type.to_string(),
        ext: ext.to_string(),
        fetched_at_secs: now_secs(),
        byte_size: bytes.len(),
    };
    let meta_path = cache_dir.join(format!("{key}.meta.json"));
    let meta_tmp = cache_dir.join(format!("{key}.meta.json.next"));
    let meta_bytes = serde_json::to_vec(&meta)
        .map_err(|e| DesktopError::storage(format!("Failed to encode favicon meta: {e}")))?;
    write_private_atomic(&meta_path, &meta_tmp, &meta_bytes, "favicon meta")?;

    Ok(img_path)
}

async fn resolve_and_validate_addr(
    url: &Url,
    allow_loopback_for_test: bool,
) -> DesktopResult<(String, SocketAddr)> {
    let host = url
        .host_str()
        .ok_or_else(|| DesktopError::invalid_input("Missing host"))?
        .to_string();
    let port = url.port_or_known_default().unwrap_or(80);

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| DesktopError::new("DNS_ERROR", format!("Failed to resolve '{host}': {e}")))?
        .collect();

    if addrs.is_empty() {
        return Err(DesktopError::new(
            "DNS_ERROR",
            format!("No IP addresses resolved for '{host}'"),
        ));
    }

    for addr in &addrs {
        let ip = addr.ip();
        if is_forbidden_ip(ip) && !(allow_loopback_for_test && ip.is_loopback()) {
            return Err(DesktopError::new(
                "SSRF_BLOCKED",
                format!("Resolved IP '{ip}' for '{host}' is in a forbidden non-public range"),
            ));
        }
    }

    Ok((host, addrs[0]))
}

/// Extracts the first `<link rel="...icon..." href="...">` URL from an HTML document.
pub fn extract_html_icon_href(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(rel_start) = lower[cursor..].find("<link") {
        let start = cursor + rel_start;
        let after = start + 5;
        if after >= html.len() {
            break;
        }
        let next_byte = html.as_bytes()[after];
        if !next_byte.is_ascii_whitespace() && next_byte != b'>' {
            cursor = after;
            continue;
        }
        let Some(rel_end) = html[after..].find('>') else {
            break;
        };
        let tag_body = &html[after..after + rel_end];
        cursor = after + rel_end + 1;

        let Some(rel_val) = extract_html_attr(tag_body, "rel") else {
            continue;
        };
        let is_icon = rel_val.split_whitespace().any(|tok| {
            tok.eq_ignore_ascii_case("icon") || tok.eq_ignore_ascii_case("apple-touch-icon")
        });
        if !is_icon {
            continue;
        }
        if let Some(href) = extract_html_attr(tag_body, "href") {
            let cleaned = href.trim().replace("&amp;", "&");
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn extract_html_attr(tag_body: &str, attr_name: &str) -> Option<String> {
    let bytes = tag_body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &tag_body[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let v = &tag_body[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                Some(v.to_string())
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                Some(tag_body[val_start..i].to_string())
            }
        } else {
            None
        };

        if name.eq_ignore_ascii_case(attr_name) {
            return value;
        }
    }
    None
}

fn read_valid_negative_cache(cache_dir: &Path, key: &str) -> Option<DesktopError> {
    let path = cache_dir.join(format!("{key}.miss.json"));
    let meta: FaviconNegativeCacheMeta =
        serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    if now_secs().saturating_sub(meta.fetched_at_secs) > NEGATIVE_CACHE_TTL_SECS {
        return None;
    }
    let (code, message): (&'static str, &'static str) = match meta.error_code.as_str() {
        "FAVICON_HTTP_ERROR" => ("FAVICON_HTTP_ERROR", "Cached favicon HTTP error"),
        "FAVICON_FETCH_FAILED" => ("FAVICON_FETCH_FAILED", "Cached favicon fetch failure"),
        "FAVICON_TIMEOUT" => ("FAVICON_TIMEOUT", "Cached favicon timeout"),
        "FAVICON_TOO_LARGE" => ("FAVICON_TOO_LARGE", "Cached favicon size limit error"),
        "UNSUPPORTED_FAVICON_MIME" => (
            "UNSUPPORTED_FAVICON_MIME",
            "Cached unsupported favicon MIME",
        ),
        "UNSAFE_FAVICON_SVG" => ("UNSAFE_FAVICON_SVG", "Cached unsafe favicon SVG"),
        "TOO_MANY_REDIRECTS" => ("TOO_MANY_REDIRECTS", "Cached favicon redirect limit error"),
        "DNS_ERROR" => ("DNS_ERROR", "Cached favicon DNS error"),
        _ => ("FAVICON_FETCH_FAILED", "Cached favicon fetch failure"),
    };
    Some(DesktopError::new(code, message))
}

fn write_negative_cache(cache_dir: &Path, key: &str, err: &DesktopError) {
    if ensure_private_cache_dir(cache_dir).is_err() {
        return;
    }
    let meta = FaviconNegativeCacheMeta {
        fetched_at_secs: now_secs(),
        error_code: err.code.to_string(),
    };
    if let Ok(bytes) = serde_json::to_vec(&meta) {
        let path = cache_dir.join(format!("{key}.miss.json"));
        let tmp = cache_dir.join(format!("{key}.miss.json.next"));
        let _ = write_private_atomic(&path, &tmp, &bytes, "favicon miss cache");
    }
}

async fn fetch_guarded_bytes(
    start_url: &Url,
    allow_initial_loopback_for_test: bool,
    deadline: tokio::time::Instant,
    max_bytes: usize,
) -> DesktopResult<(Url, String, Vec<u8>)> {
    let mut current_url = start_url.clone();

    for hop in 0..=MAX_REDIRECTS {
        let allow_loopback = allow_initial_loopback_for_test && hop == 0;
        validate_public_http_url(current_url.as_str(), allow_loopback)?;
        let (host, pinned_addr) = resolve_and_validate_addr(&current_url, allow_loopback).await?;

        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .ok_or_else(|| DesktopError::new("FAVICON_TIMEOUT", "Favicon fetch timed out"))?;

        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(remaining)
            .resolve(&host, pinned_addr)
            .user_agent("BotSeat-Desktop-Favicon/1.0")
            .build()
            .map_err(|e| DesktopError::internal(format!("Failed to build HTTP client: {e}")))?;

        let resp = client.get(current_url.clone()).send().await.map_err(|e| {
            DesktopError::new("FAVICON_FETCH_FAILED", format!("Request failed: {e}"))
        })?;

        let status = resp.status();
        if status.is_redirection() {
            if hop == MAX_REDIRECTS {
                return Err(DesktopError::new(
                    "TOO_MANY_REDIRECTS",
                    "Favicon fetch exceeded maximum 3 redirects",
                ));
            }
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    DesktopError::new("FAVICON_FETCH_FAILED", "Redirect missing Location header")
                })?;
            current_url = current_url.join(loc).map_err(|e| {
                DesktopError::new("SSRF_BLOCKED", format!("Invalid redirect URL: {e}"))
            })?;
            continue;
        }

        if !status.is_success() {
            return Err(DesktopError::new(
                "FAVICON_HTTP_ERROR",
                format!("Favicon server returned HTTP {}", status.as_u16()),
            ));
        }

        if let Some(len) = resp.content_length() {
            if len as usize > max_bytes {
                return Err(DesktopError::new(
                    "FAVICON_TOO_LARGE",
                    "Favicon exceeds size limit",
                ));
            }
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();

        let mut bytes = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = tokio::time::timeout_at(deadline, stream.next())
            .await
            .map_err(|_| DesktopError::new("FAVICON_TIMEOUT", "Favicon stream timed out"))?
        {
            let chunk = chunk.map_err(|e| {
                DesktopError::new("FAVICON_FETCH_FAILED", format!("Stream error: {e}"))
            })?;
            if bytes.len() + chunk.len() > max_bytes {
                return Err(DesktopError::new(
                    "FAVICON_TOO_LARGE",
                    "Favicon exceeds size limit",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }

        return Ok((current_url, content_type, bytes));
    }

    Err(DesktopError::new(
        "TOO_MANY_REDIRECTS",
        "Favicon fetch exceeded maximum 3 redirects",
    ))
}

/// Core SSRF-hardened favicon fetcher (`link-favicons`, `FP-100`).
/// Validates DNS + IP on initial request AND every manual redirect hop (`<= 3`),
/// disables ambient HTTP proxies (`.no_proxy()`) so DNS pinning cannot be bypassed,
/// falls back to HTML `<link rel="icon">` discovery under the exact same SSRF guards,
/// caps response body at 256 KiB and timeout at 5 s, and caches both hits (24h) and misses (15m).
pub async fn fetch_favicon_with_policy(
    raw_page_or_icon_url: &str,
    cache_dir: &Path,
    allow_initial_loopback_for_test: bool,
) -> DesktopResult<FaviconResult> {
    let initial_url =
        validate_public_http_url(raw_page_or_icon_url, allow_initial_loopback_for_test)?;
    let origin_host = initial_url
        .host_str()
        .ok_or_else(|| DesktopError::invalid_input("Missing host"))?
        .to_ascii_lowercase();

    let primary_target = resolve_favicon_target_url(&initial_url);
    let is_direct_icon = primary_target == initial_url;
    let cache_key = cache_key_for_url(&primary_target);

    if let Some(cached) = read_valid_cache(cache_dir, &cache_key) {
        return Ok(cached);
    }
    if let Some(cached_err) = read_valid_negative_cache(cache_dir, &cache_key) {
        return Err(cached_err);
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(FETCH_TIMEOUT_SECS);

    let primary_attempt = fetch_guarded_bytes(
        &primary_target,
        allow_initial_loopback_for_test,
        deadline,
        MAX_FAVICON_BYTES,
    )
    .await
    .and_then(|(_, ct, bytes)| {
        let (canonical_mime, ext) = validate_favicon_payload(&ct, &bytes)?;
        Ok((canonical_mime, ext, bytes))
    });

    let resolved = match primary_attempt {
        Ok(ok) => Ok(ok),
        Err(err) if err.code == "SSRF_BLOCKED" || is_direct_icon => Err(err),
        Err(primary_err) => {
            // Fall back to HTML `<link rel="icon">` discovery under the exact same SSRF guards.
            match fetch_guarded_bytes(
                &initial_url,
                allow_initial_loopback_for_test,
                deadline,
                MAX_HTML_DISCOVERY_BYTES,
            )
            .await
            {
                Ok((final_page_url, _page_ct, page_bytes)) => {
                    let html = String::from_utf8_lossy(&page_bytes);
                    if let Some(href) = extract_html_icon_href(&html) {
                        match final_page_url.join(&href) {
                            Ok(icon_url) => fetch_guarded_bytes(
                                &icon_url,
                                allow_initial_loopback_for_test,
                                deadline,
                                MAX_FAVICON_BYTES,
                            )
                            .await
                            .and_then(|(_, ct, bytes)| {
                                let (canonical_mime, ext) = validate_favicon_payload(&ct, &bytes)?;
                                Ok((canonical_mime, ext, bytes))
                            }),
                            Err(e) => Err(DesktopError::new(
                                "SSRF_BLOCKED",
                                format!("Invalid discovered icon URL: {e}"),
                            )),
                        }
                    } else {
                        Err(primary_err)
                    }
                }
                Err(html_err) if html_err.code == "SSRF_BLOCKED" => Err(html_err),
                Err(_) => Err(primary_err),
            }
        }
    };

    match resolved {
        Ok((canonical_mime, ext, bytes)) => {
            let cache_path = write_cache_atomic(
                cache_dir,
                &cache_key,
                &origin_host,
                &canonical_mime,
                ext,
                &bytes,
            )?;
            Ok(FaviconResult {
                host: origin_host,
                mime_type: canonical_mime,
                cache_path: cache_path.to_string_lossy().into_owned(),
                from_cache: false,
                byte_size: bytes.len(),
            })
        }
        Err(err) => {
            if err.code != "SSRF_BLOCKED" {
                write_negative_cache(cache_dir, &cache_key, &err);
            }
            Err(err)
        }
    }
}

#[tauri::command]
pub async fn link_favicon_fetch(
    window: WebviewWindow,
    app: AppHandle,
    url: String,
) -> DesktopResult<FaviconResult> {
    ensure_main_window(&window, "link_favicon_fetch")?;
    let cache_dir = app
        .path()
        .app_cache_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("botseat-cache"))
        .join("link-favicons");
    fetch_favicon_with_policy(&url, &cache_dir, false).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn blocks_all_private_loopback_metadata_nat64_6to4_and_mapped_ipv6_addresses() {
        for bad in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fc00::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.5",
            "64:ff9b::169.254.169.254",
            "2002:7f00:0001::1",
            "2001:0000:4136:e378:8000:63bf:3fff:fdd2",
            "::127.0.0.1",
        ] {
            let ip = IpAddr::from_str(bad).unwrap();
            assert!(is_forbidden_ip(ip), "Expected forbidden IP for {bad}");
        }

        for good in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:4700:4700::1111",
        ] {
            let ip = IpAddr::from_str(good).unwrap();
            assert!(!is_forbidden_ip(ip), "Expected public IP for {good}");
        }
    }

    #[test]
    fn normalizes_article_urls_to_root_favicon_ico() {
        let article = Url::parse("https://docs.example.com/articles/2026/guide?ref=1").unwrap();
        assert_eq!(
            resolve_favicon_target_url(&article).as_str(),
            "https://docs.example.com/favicon.ico"
        );
        let direct = Url::parse("https://cdn.example.com/assets/site-icon.png").unwrap();
        assert_eq!(
            resolve_favicon_target_url(&direct).as_str(),
            "https://cdn.example.com/assets/site-icon.png"
        );
    }

    #[tokio::test]
    async fn blocks_302_redirect_to_metadata_and_fetches_article_root_favicon() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let png_bytes: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
        ];
        let png_clone = png_bytes.clone();

        tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((mut s, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /redirect-ssrf.png") {
                        let resp = "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else if req.starts_with("GET /favicon.ico")
                        || req.starts_with("GET /icon.png")
                    {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            png_clone.len()
                        );
                        let _ = s.write_all(hdr.as_bytes()).await;
                        let _ = s.write_all(&png_clone).await;
                    }
                    let _ = s.shutdown().await;
                }
            }
        });

        let cache = tempdir().unwrap();

        let err = fetch_favicon_with_policy(
            &format!("http://127.0.0.1:{port}/redirect-ssrf.png"),
            cache.path(),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "SSRF_BLOCKED");

        // Regular article URL automatically fetches `/favicon.ico` and populates cache
        let first = fetch_favicon_with_policy(
            &format!("http://127.0.0.1:{port}/blog/post-42"),
            cache.path(),
            true,
        )
        .await
        .unwrap();
        assert!(!first.from_cache);
        assert_eq!(first.mime_type, "image/png");

        let second = fetch_favicon_with_policy(
            &format!("http://127.0.0.1:{port}/blog/another-post"),
            cache.path(),
            true,
        )
        .await
        .unwrap();
        assert!(second.from_cache);
    }

    #[tokio::test]
    async fn falls_back_to_html_link_icon_blocks_ssrf_href_and_caches_negative_misses() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let png_bytes: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
        ];
        let png_clone = png_bytes.clone();
        let miss_hits = Arc::new(AtomicUsize::new(0));
        let miss_hits_srv = miss_hits.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let png = png_clone.clone();
                let misses = miss_hits_srv.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /favicon.ico") {
                        misses.fetch_add(1, Ordering::SeqCst);
                        let _ = s
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    } else if req.starts_with("GET /app") {
                        let html = r#"<html><head><link rel="shortcut icon" href="/brand/icon.png"></head></html>"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else if req.starts_with("GET /brand/icon.png") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            png.len()
                        );
                        let _ = s.write_all(hdr.as_bytes()).await;
                        let _ = s.write_all(&png).await;
                    } else if req.starts_with("GET /evil-page") {
                        let html = r#"<html><head><link rel="icon" href="http://169.254.169.254/latest/meta-data"></head></html>"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else {
                        let _ = s
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                    let _ = s.shutdown().await;
                });
            }
        });

        // 1. `<link rel="shortcut icon">` fallback succeeds when `/favicon.ico` returns 404
        let cache1 = tempdir().unwrap();
        let discovered =
            fetch_favicon_with_policy(&format!("http://127.0.0.1:{port}/app"), cache1.path(), true)
                .await
                .unwrap();
        assert_eq!(discovered.mime_type, "image/png");
        assert!(!discovered.from_cache);

        // 2. Discovered `<link rel="icon">` pointing to cloud metadata IP is blocked by SSRF guard
        let cache2 = tempdir().unwrap();
        let ssrf_err = fetch_favicon_with_policy(
            &format!("http://127.0.0.1:{port}/evil-page"),
            cache2.path(),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(ssrf_err.code, "SSRF_BLOCKED");

        // 3. Negative-result TTL cache prevents hammering dead host on subsequent requests
        let cache3 = tempdir().unwrap();
        let before = miss_hits.load(Ordering::SeqCst);
        let err1 = fetch_favicon_with_policy(
            &format!("http://127.0.0.1:{port}/dead-page"),
            cache3.path(),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(err1.code, "FAVICON_HTTP_ERROR");
        let after_first = miss_hits.load(Ordering::SeqCst);
        assert_eq!(after_first, before + 1);

        let err2 = fetch_favicon_with_policy(
            &format!("http://127.0.0.1:{port}/dead-page"),
            cache3.path(),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(err2.code, "FAVICON_HTTP_ERROR");
        assert_eq!(
            miss_hits.load(Ordering::SeqCst),
            after_first,
            "second fetch must hit negative TTL cache without touching network"
        );

        // 4. HTML discovery skips earlier rel-less <link> tags and still finds <link rel="icon">
        let html_with_rel_less = r#"
            <html><head>
              <link href="/preload.css" as="style">
              <link rel="stylesheet" href="/app.css">
              <link rel="icon" href="/assets/brand-logo.png">
            </head></html>
        "#;
        assert_eq!(
            extract_html_icon_href(html_with_rel_less).as_deref(),
            Some("/assets/brand-logo.png")
        );

        // 5. Privacy & permissions: cache dir is 0o700, .meta.json and .miss.json are 0o600,
        //    and .miss.json stores only static errorCode (no raw error text / hostnames).
        let miss_file = fs::read_dir(cache3.path())
            .unwrap()
            .filter_map(Result::ok)
            .find(|e| e.file_name().to_string_lossy().ends_with(".miss.json"))
            .expect("expected .miss.json file");
        let miss_raw = fs::read_to_string(miss_file.path()).unwrap();
        assert!(!miss_raw.contains("127.0.0.1"));
        assert!(!miss_raw.contains("errorMessage"));
        assert!(miss_raw.contains("FAVICON_HTTP_ERROR"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(cache3.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                dir_mode & 0o077,
                0,
                "cache dir must not be group/world readable"
            );
            let miss_mode = fs::metadata(miss_file.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(miss_mode, 0o600, ".miss.json must be 0o600");

            let meta_file = fs::read_dir(cache1.path())
                .unwrap()
                .filter_map(Result::ok)
                .find(|e| e.file_name().to_string_lossy().ends_with(".meta.json"))
                .expect("expected .meta.json file");
            let meta_mode = fs::metadata(meta_file.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(meta_mode, 0o600, ".meta.json must be 0o600");
        }
    }
}

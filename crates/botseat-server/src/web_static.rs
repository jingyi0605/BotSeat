//! Server-hosted static Web asset delivery (`Spec 012` Task 6.1, `FP-089`).
//!
//! Mounted BEFORE `auth_middleware` so browsers receive the hosted Web shell without
//! authentication while strictly adhering to the Spec 012 §6.1 hosting matrix:
//! - Reserved API/protocol paths (`/api`, `/health`, `/caldav`, `/calendar/feed`, `/.well-known`
//!   and their subtrees) ALWAYS pass through to downstream API handlers.
//! - Desktop-only overlay HTML files (`screenbot.html`, `botdock.html`, `screen-control-*.html`)
//!   and `manifest.json` ALWAYS return `404 Not Found` (`Cache-Control: no-store`).
//! - Path traversal, backslash/null injection, and out-of-root symlinks return `404 Not Found`.
//! - Tiered `Cache-Control` headers:
//!   - `/assets/*`: `public, max-age=31536000, immutable`
//!   - `/` and `*.html`: `no-cache`
//!   - other valid static files: `public, max-age=3600`
//! - Every static response carries `X-Content-Type-Options: nosniff`.
//! - Missing or invalid `BOTSEAT_WEB_ROOT` degrades safely to pure API mode.

use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use flate2::Compression;
use flate2::write::GzEncoder;

use crate::auth_request::strip_forged_internal_headers;
use crate::state::AppState;

const RESERVED_EXACT: &[&str] = &[
    "/api",
    "/health",
    "/caldav",
    "/calendar/feed",
    "/.well-known",
];

const RESERVED_PREFIXES: &[&str] = &["/api/", "/caldav/", "/calendar/feed/", "/.well-known/"];

const BLOCKED_FILENAMES: &[&str] = &[
    "manifest.json",
    "screenbot.html",
    "botdock.html",
    "screen-control-overlay.html",
    "screen-control-confirm.html",
];

/// Returns `true` when the request path belongs to a reserved API / protocol route
/// that must NEVER be intercepted by static Web hosting.
pub fn is_reserved_path(path: &str) -> bool {
    if RESERVED_EXACT.contains(&path) {
        return true;
    }
    RESERVED_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

/// Returns `true` if a relative path targets a desktop-only or forbidden file (case-insensitive).
pub fn is_blocked_static_file(rel_path: &str) -> bool {
    let trimmed = rel_path.trim_start_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if BLOCKED_FILENAMES.contains(&lower.as_str()) {
        return true;
    }
    if let Some(file_name) = Path::new(&lower).file_name().and_then(|s| s.to_str()) {
        if BLOCKED_FILENAMES.contains(&file_name) {
            return true;
        }
        if file_name.starts_with("screen-control-") && file_name.ends_with(".html") {
            return true;
        }
    }
    false
}

fn sanitize_relative_static_path(raw_path: &str) -> Option<PathBuf> {
    let decoded = percent_encoding::percent_decode_str(raw_path)
        .decode_utf8()
        .ok()?;

    if decoded.contains('\0') || decoded.contains('\\') {
        return None;
    }

    let mapped = if decoded == "/" || decoded.is_empty() {
        "index.html"
    } else {
        decoded.trim_start_matches('/')
    };

    if is_blocked_static_file(mapped) {
        return None;
    }

    let mut clean_rel = PathBuf::new();
    for comp in Path::new(mapped).components() {
        match comp {
            Component::Normal(part) => clean_rel.push(part),
            _ => return None,
        }
    }

    if clean_rel.as_os_str().is_empty() {
        return None;
    }
    Some(clean_rel)
}

/// Resolves a URL request path into a canonical file strictly inside `web_root`.
/// Rejects path traversal, null bytes, backslashes, blocked desktop HTML files,
/// directories (other than `/`), and symlinks escaping `web_root`.
pub fn resolve_safe_static_file(
    web_root: &Path,
    raw_path: &str,
) -> Option<(PathBuf, &'static str)> {
    let clean_rel = sanitize_relative_static_path(raw_path)?;

    let canon_root = std::fs::canonicalize(web_root).ok()?;
    let candidate = canon_root.join(&clean_rel);
    let canon_target = std::fs::canonicalize(&candidate).ok()?;

    // Enforce strict confinement inside `web_root` (blocks out-of-root symlinks)
    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return None;
    }

    let cache_control = compute_cache_control(raw_path, &clean_rel);
    Some((canon_target, cache_control))
}

async fn resolve_safe_static_file_async(
    web_root: &Path,
    raw_path: &str,
) -> Option<(PathBuf, &'static str, std::fs::Metadata)> {
    let clean_rel = sanitize_relative_static_path(raw_path)?;
    let canon_root = tokio::fs::canonicalize(web_root).await.ok()?;
    let candidate = canon_root.join(&clean_rel);
    let canon_target = tokio::fs::canonicalize(&candidate).await.ok()?;
    if !canon_target.starts_with(&canon_root) {
        return None;
    }
    let meta = tokio::fs::metadata(&canon_target).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let cache_control = compute_cache_control(raw_path, &clean_rel);
    Some((canon_target, cache_control, meta))
}

fn is_compressible_mime(mime: &str) -> bool {
    mime.starts_with("text/")
        || mime.starts_with("application/json")
        || mime.starts_with("application/wasm")
        || mime == "image/svg+xml"
}

fn client_accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',').any(|part| {
                let mut segs = part.trim().split(';');
                let enc = segs.next().map(str::trim).unwrap_or_default();
                if !enc.eq_ignore_ascii_case("gzip") {
                    return false;
                }
                !segs.any(|p| p.trim().eq_ignore_ascii_case("q=0"))
            })
        })
}

fn compute_etag(meta: &std::fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("W/\"{:x}-{:x}\"", meta.len(), mtime)
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    inm.split(',').any(|cand| {
        let trimmed = cand.trim();
        trimmed == "*"
            || trimmed == etag
            || trimmed.trim_start_matches("W/") == etag.trim_start_matches("W/")
    })
}

fn compute_cache_control(raw_path: &str, clean_rel: &Path) -> &'static str {
    if raw_path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else if raw_path == "/"
        || clean_rel
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
    {
        "no-cache"
    } else {
        "public, max-age=3600"
    }
}

fn mime_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("map") => "application/json",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn not_found_static_response() -> Response {
    let mut resp = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

/// Axum middleware mounted BEFORE `auth_middleware`:
/// 1. Unconditionally strips forged `x-botseat-server-origin` headers on EVERY request.
/// 2. If `BOTSEAT_WEB_ROOT` is configured and contains `index.html`, serves non-reserved
///    `GET`/`HEAD` requests according to Spec 012 §6.1; otherwise degrades cleanly to pure API.
pub async fn web_static_middleware(
    State(state): State<AppState>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    strip_forged_internal_headers(req.headers_mut());

    let path = req.uri().path();
    if is_reserved_path(path) {
        return next.run(req).await;
    }

    // Only intercept GET / HEAD for hosted Web static files
    let method = req.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return next.run(req).await;
    }

    let Some(web_root) = state.config.web_root.as_deref() else {
        return next.run(req).await;
    };
    let root_ok = tokio::fs::metadata(web_root)
        .await
        .is_ok_and(|m| m.is_dir())
        && tokio::fs::metadata(web_root.join("index.html"))
            .await
            .is_ok_and(|m| m.is_file());
    if !root_ok {
        return next.run(req).await;
    }

    let Some((file_path, cache_control, meta)) =
        resolve_safe_static_file_async(web_root, path).await
    else {
        return not_found_static_response();
    };

    let etag = compute_etag(&meta);
    if if_none_match_matches(req.headers(), &etag) {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        let headers = resp.headers_mut();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(cache_control),
        );
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        if let Ok(etag_val) = HeaderValue::from_str(&etag) {
            headers.insert(header::ETAG, etag_val);
        }
        return resp;
    }

    let bytes = match tokio::fs::read(&file_path).await {
        Ok(b) => b,
        Err(_) => return not_found_static_response(),
    };

    let content_type = mime_type_for_path(&file_path);
    let wants_gzip = is_compressible_mime(content_type)
        && bytes.len() >= 1024
        && client_accepts_gzip(req.headers());
    let (payload, is_gzip) = if wants_gzip {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        if encoder.write_all(&bytes).is_ok()
            && let Ok(compressed) = encoder.finish()
            && compressed.len() < bytes.len()
        {
            (compressed, true)
        } else {
            (bytes, false)
        }
    } else {
        (bytes, false)
    };

    let content_len = payload.len();
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(payload)
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if let Ok(etag_val) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, etag_val);
    }
    if is_gzip {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    if let Ok(len_val) = HeaderValue::from_str(&content_len.to_string()) {
        headers.insert(header::CONTENT_LENGTH, len_val);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn reserved_paths_always_bypass_static_hosting() {
        for reserved in [
            "/api",
            "/api/auth/config",
            "/api/v0/events",
            "/health",
            "/caldav",
            "/caldav/calendars/1",
            "/calendar/feed",
            "/calendar/feed/abc.ics",
            "/.well-known",
            "/.well-known/caldav",
        ] {
            assert!(is_reserved_path(reserved), "Must reserve {reserved}");
        }
        for static_path in ["/", "/index.html", "/assets/main.js", "/favicon.ico"] {
            assert!(!is_reserved_path(static_path), "Must serve {static_path}");
        }
    }

    #[test]
    fn enforces_cache_tiers_blocks_desktop_overlays_and_rejects_traversal_and_symlink_escape() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("web");
        let outside = dir.path().join("secret.txt");
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(&outside, b"top-secret").unwrap();

        fs::write(root.join("index.html"), b"<html>BotSeat</html>").unwrap();
        fs::write(root.join("screenbot.html"), b"<html>overlay</html>").unwrap();
        fs::write(root.join("botdock.html"), b"<html>dock</html>").unwrap();
        fs::write(root.join("manifest.json"), b"{}").unwrap();
        fs::write(root.join("screen-control-confirm.html"), b"<html>sc</html>").unwrap();
        fs::write(root.join("assets/main-abc123.js"), b"console.log(1);").unwrap();
        fs::write(root.join("favicon.ico"), b"\x00\x00\x01\x00").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("escape.txt")).unwrap();

        // 1. `/` -> index.html with `no-cache`
        let (p_root, cc_root) = resolve_safe_static_file(&root, "/").unwrap();
        assert_eq!(p_root.file_name().unwrap(), "index.html");
        assert_eq!(cc_root, "no-cache");

        // 2. `/assets/*` -> immutable 1y cache
        let (p_asset, cc_asset) =
            resolve_safe_static_file(&root, "/assets/main-abc123.js").unwrap();
        assert_eq!(
            mime_type_for_path(&p_asset),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(cc_asset, "public, max-age=31536000, immutable");

        // 3. Other valid static asset -> 1h cache
        let (_, cc_ico) = resolve_safe_static_file(&root, "/favicon.ico").unwrap();
        assert_eq!(cc_ico, "public, max-age=3600");

        // 4. Blocked desktop overlays & manifest.json (case-insensitive) -> None (404)
        for blocked in [
            "/manifest.json",
            "/MANIFEST.JSON",
            "/screenbot.html",
            "/ScreenBot.HTML",
            "/botdock.html",
            "/screen-control-overlay.html",
            "/screen-control-confirm.html",
            "/screen-control-custom.html",
        ] {
            assert!(
                resolve_safe_static_file(&root, blocked).is_none(),
                "Blocked file {blocked} must return 404"
            );
        }

        // 5. Traversal & encoded traversal & missing paths -> None (404)
        for bad in [
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/assets/../../secret.txt",
            "/does-not-exist.js",
            "/index.html%00.png",
        ] {
            assert!(
                resolve_safe_static_file(&root, bad).is_none(),
                "Unsafe or missing path {bad} must return 404"
            );
        }

        // 6. Out-of-root symlink -> None (404)
        #[cfg(unix)]
        assert!(resolve_safe_static_file(&root, "/escape.txt").is_none());
    }

    #[tokio::test]
    async fn middleware_serves_static_tiers_strips_forged_origin_and_passes_reserved_paths() {
        use axum::Router;
        use axum::http::Request as HttpRequest;
        use axum::middleware;
        use axum::routing::get;
        use tower::ServiceExt;

        let dir = tempdir().unwrap();
        let web_root = dir.path().join("web");
        fs::create_dir_all(web_root.join("assets")).unwrap();
        fs::write(web_root.join("index.html"), b"<html>BotSeat Web</html>").unwrap();
        let large_js = format!("export const data = \"{}\";", "botseat-".repeat(256));
        fs::write(web_root.join("assets/app-123.js"), large_js.as_bytes()).unwrap();
        fs::write(web_root.join("screenbot.html"), b"<html>overlay</html>").unwrap();

        let mut cfg = crate::config::ServerConfig::for_tests(dir.path().join("assets"));
        cfg.web_root = Some(web_root);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://botseat:botseat@127.0.0.1:5432/botseat")
            .unwrap();
        let state = AppState::new(
            pool,
            cfg,
            std::sync::Arc::new(crate::EventWakeupHub::new()),
            tokio_util::sync::CancellationToken::new(),
        );

        let app = Router::new()
            .route(
                "/health",
                get(|headers: axum::http::HeaderMap| async move {
                    if headers.contains_key(crate::auth_request::INTERNAL_SERVER_ORIGIN_HEADER) {
                        StatusCode::INTERNAL_SERVER_ERROR
                    } else {
                        StatusCode::OK
                    }
                }),
            )
            .layer(middleware::from_fn_with_state(state, web_static_middleware));

        // 1. Root `/` returns 200 HTML with `no-cache` + `nosniff`
        let r_root = app
            .clone()
            .oneshot(HttpRequest::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r_root.status(), StatusCode::OK);
        assert_eq!(
            r_root.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-cache"
        );
        assert_eq!(
            r_root
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );

        // 2. `/assets/*` returns 200 JS with immutable 1-year cache + gzip + ETag + `nosniff`
        let r_asset = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/assets/app-123.js")
                    .header(header::ACCEPT_ENCODING, "gzip, deflate")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_asset.status(), StatusCode::OK);
        assert_eq!(
            r_asset.headers().get(header::CACHE_CONTROL).unwrap(),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            r_asset.headers().get(header::CONTENT_ENCODING).unwrap(),
            "gzip"
        );
        let etag = r_asset
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();

        // 2b. Conditional `If-None-Match` returns 304 Not Modified
        let r_304 = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/assets/app-123.js")
                    .header(header::IF_NONE_MATCH, etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_304.status(), StatusCode::NOT_MODIFIED);

        // 3. Blocked desktop overlay HTML returns 404 with `no-store` + `nosniff`
        let r_blocked = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/screenbot.html")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_blocked.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            r_blocked.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );

        // 4. Reserved `/health` passes through AND forged `x-botseat-server-origin` is stripped
        let r_health = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/health")
                    .header(
                        crate::auth_request::INTERNAL_SERVER_ORIGIN_HEADER,
                        "https://evil.example",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_health.status(), StatusCode::OK);
    }
}

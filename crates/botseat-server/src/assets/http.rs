//! HTTP handlers for `POST /api/v0/assets` (chunked JSON Base64 + true streaming binary upload)
//! and `GET`/`HEAD /api/v0/assets/:sha256` (single-range `206`/`416` via `ReaderStream`,
//! RFC 5987 `filename*`, and strict sandbox security headers).

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::enterprise::FileTransferAction;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::Deserialize;

use crate::assets::store::MAX_JSON_BASE64_CHARS;
use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// RFC 5987 attr-char encoding set.
const RFC5987_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'!')
    .remove(b'#')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b'-')
    .remove(b'.')
    .remove(b'^')
    .remove(b'_')
    .remove(b'`')
    .remove(b'|')
    .remove(b'~');

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonAssetUpload {
    file_name: Option<String>,
    mime_type: Option<String>,
    bytes_base64: String,
    #[serde(default)]
    #[allow(dead_code)]
    alt: Option<String>,
}

/// `POST /api/v0/assets` — Mode A (JSON Base64 envelope, decoded in 64 KiB chunks to disk)
/// and Mode B (true streaming raw binary upload, hashed & written chunk-by-chunk to disk).
pub async fn upload_asset(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let client_type = if state.config.is_enterprise() {
        auth.as_ref().and_then(|e| e.0.client_type.as_deref())
    } else {
        auth.as_ref()
            .and_then(|e| e.0.client_type.as_deref())
            .or_else(|| {
                headers
                    .get(botseat_hub_protocol::headers::HEADER_CLIENT_TYPE)
                    .and_then(|v| v.to_str().ok())
            })
    };
    state.enterprise_policy.check_file_transfer(
        state.config.is_enterprise(),
        client_type,
        FileTransferAction::Upload,
        None,
        None,
    )?;

    let has_x_file_name = headers.contains_key("x-file-name");
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream");
    let is_json_mode = !has_x_file_name
        && content_type
            .to_ascii_lowercase()
            .starts_with("application/json");

    if is_json_mode {
        // Mode A: JSON Base64 envelope (max 280_000_000 base64 chars)
        let raw = to_bytes(body, MAX_JSON_BASE64_CHARS + 4096)
            .await
            .map_err(|_| {
                ApiError::payload_too_large("asset_too_large", "JSON asset payload exceeds limit")
            })?;
        if raw.is_empty() {
            return Err(ApiError::bad_request(
                "asset_body_required",
                "Asset upload body is required",
            ));
        }
        let parsed: JsonAssetUpload = serde_json::from_slice(&raw).map_err(|e| {
            ApiError::bad_request("invalid_request", format!("Invalid JSON asset upload: {e}"))
        })?;
        drop(raw);
        state.enterprise_policy.check_file_transfer(
            state.config.is_enterprise(),
            client_type,
            FileTransferAction::Upload,
            None,
            parsed.file_name.as_deref(),
        )?;
        let mime = parsed
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("application/octet-stream");
        let meta = state
            .assets
            .store_base64_chunked(
                &state.pool,
                &parsed.bytes_base64,
                mime,
                parsed.file_name.as_deref(),
            )
            .await?;
        Ok((StatusCode::CREATED, Json(meta)).into_response())
    } else {
        // Mode B: true streaming binary upload (zero full-file buffering in memory)
        let mime = content_type
            .split(';')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("application/octet-stream");

        let file_name = headers
            .get("x-file-name")
            .and_then(|v| v.to_str().ok())
            .map(|s| {
                percent_decode_str(s.trim())
                    .decode_utf8_lossy()
                    .into_owned()
            })
            .filter(|s| !s.is_empty());

        state.enterprise_policy.check_file_transfer(
            state.config.is_enterprise(),
            client_type,
            FileTransferAction::Upload,
            None,
            file_name.as_deref(),
        )?;

        let data_stream = body.into_data_stream();
        let meta = state
            .assets
            .store_stream(&state.pool, data_stream, mime, file_name.as_deref())
            .await?;
        Ok((StatusCode::CREATED, Json(meta)).into_response())
    }
}

#[derive(Debug, Deserialize)]
pub struct AssetDownloadQuery {
    pub name: Option<String>,
    pub download: Option<String>,
}

/// Parsed inclusive byte range `(start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

/// Parse a single HTTP `Range: bytes=<start>-<end>` header against `total_size`.
pub fn parse_single_range(header_val: &str, total_size: u64) -> Option<ByteRange> {
    if total_size == 0 {
        return None;
    }
    let spec = header_val.trim().strip_prefix("bytes=")?.trim();
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        // Suffix range: bytes=-<N>
        let suffix: u64 = end_s.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_size.saturating_sub(suffix);
        return Some(ByteRange {
            start,
            end: total_size - 1,
        });
    }

    let start: u64 = start_s.trim().parse().ok()?;
    if start >= total_size {
        return None;
    }
    let end = if end_s.trim().is_empty() {
        total_size - 1
    } else {
        let parsed_end: u64 = end_s.trim().parse().ok()?;
        if parsed_end < start {
            return None;
        }
        parsed_end.min(total_size - 1)
    };
    Some(ByteRange { start, end })
}

/// `GET /api/v0/assets/:sha256`
pub async fn get_asset(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Path(sha256): Path<String>,
    Query(query): Query<AssetDownloadQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    serve_asset(
        &state,
        auth.as_ref().map(|e| &e.0),
        &sha256,
        &query,
        &headers,
        false,
    )
    .await
}

/// `HEAD /api/v0/assets/:sha256`
pub async fn head_asset(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Path(sha256): Path<String>,
    Query(query): Query<AssetDownloadQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    serve_asset(
        &state,
        auth.as_ref().map(|e| &e.0),
        &sha256,
        &query,
        &headers,
        true,
    )
    .await
}

async fn serve_asset(
    state: &AppState,
    auth: Option<&AuthContext>,
    sha256: &str,
    query: &AssetDownloadQuery,
    headers: &HeaderMap,
    head_only: bool,
) -> ApiResult<Response> {
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ApiError::bad_request(
            "invalid_asset_hash",
            "Asset hash must be a 64-character lowercase hexadecimal SHA-256 digest",
        ));
    }

    let Some(meta) = state.assets.get_metadata(&state.pool, sha256).await? else {
        return Err(ApiError::not_found("asset_not_found", "Asset not found"));
    };

    let total_size = meta.byte_size.max(0) as u64;
    let client_type = if state.config.is_enterprise() {
        auth.and_then(|a| a.client_type.as_deref())
    } else {
        auth.and_then(|a| a.client_type.as_deref()).or_else(|| {
            headers
                .get(botseat_hub_protocol::headers::HEADER_CLIENT_TYPE)
                .and_then(|v| v.to_str().ok())
        })
    };
    let file_name = query.name.as_deref().or(meta.file_name.as_deref());
    state.enterprise_policy.check_file_transfer(
        state.config.is_enterprise(),
        client_type,
        FileTransferAction::Download,
        Some(total_size),
        file_name,
    )?;
    let display_name = query
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(meta.file_name.as_deref())
        .unwrap_or(sha256);
    let force_download = query
        .download
        .as_deref()
        .is_some_and(|v| matches!(v.trim(), "1" | "true"));
    let disposition = build_content_disposition(display_name, force_download);

    let (status, range_opt) =
        if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
            match parse_single_range(range_hdr, total_size) {
                Some(r) => (StatusCode::PARTIAL_CONTENT, Some(r)),
                None => {
                    return Err(ApiError::RangeNotSatisfiable { total_size });
                }
            }
        } else {
            (StatusCode::OK, None)
        };

    let (start, content_len) = match range_opt {
        Some(r) => (r.start, r.end - r.start + 1),
        None => (0, total_size),
    };

    let body = if head_only || content_len == 0 {
        Body::empty()
    } else {
        let stream = state
            .assets
            .open_range_stream(sha256, start, content_len)
            .await?;
        Body::from_stream(stream)
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, meta.mime_type.as_str())
        .header(header::CONTENT_LENGTH, content_len.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            HeaderName::from_static("cross-origin-resource-policy"),
            HeaderValue::from_static("same-origin"),
        )
        .header(
            header::CACHE_CONTROL,
            "private, max-age=31536000, immutable",
        )
        .header(header::ETAG, format!("\"{sha256}\""))
        .header(header::CONTENT_DISPOSITION, disposition);

    if let Some(r) = range_opt {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {}-{}/{}", r.start, r.end, total_size),
        );
    }

    Ok(builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}

fn build_content_disposition(raw_name: &str, force_download: bool) -> String {
    let kind = if force_download {
        "attachment"
    } else {
        "inline"
    };
    let clean: String = raw_name
        .chars()
        .filter(|&c| !c.is_control() && c != '/' && c != '\\')
        .collect();
    let fallback_ascii: String = clean
        .chars()
        .map(|c| if c.is_ascii() && c != '"' { c } else { '_' })
        .collect();
    let fallback = if fallback_ascii.is_empty() {
        "file".to_owned()
    } else {
        fallback_ascii
    };
    let encoded = utf8_percent_encode(&clean, RFC5987_ENCODE_SET).to_string();
    format!("{kind}; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_rejects_invalid_byte_ranges() {
        assert_eq!(
            parse_single_range("bytes=0-9", 100).unwrap(),
            ByteRange { start: 0, end: 9 }
        );
        assert_eq!(
            parse_single_range("bytes=50-", 100).unwrap(),
            ByteRange { start: 50, end: 99 }
        );
        assert_eq!(
            parse_single_range("bytes=-10", 100).unwrap(),
            ByteRange { start: 90, end: 99 }
        );
        assert_eq!(
            parse_single_range("bytes=90-500", 100).unwrap(),
            ByteRange { start: 90, end: 99 }
        );
        assert!(parse_single_range("bytes=100-110", 100).is_none());
        assert!(parse_single_range("bytes=20-10", 100).is_none());
        assert!(parse_single_range("bytes=0-1, 2-3", 100).is_none());
    }
}

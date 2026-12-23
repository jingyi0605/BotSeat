//! Content-addressed SHA-256 filesystem & PostgreSQL `assets` storage with true streaming
//! chunk-by-chunk hashing & temp-file writing, deduplication, MIME-based size caps,
//! streaming Range downloads via `ReaderStream`, and unreferenced asset cleanup (`FP-021`).

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::ids::new_uuid_v7;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::{Stream, StreamExt};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

use crate::error::{ApiError, ApiResult};

/// Maximum JSON Base64 string length accepted by Mode A (`280_000_000` chars).
pub const MAX_JSON_BASE64_CHARS: usize = 280_000_000;
/// Maximum raw binary size for images (50 MiB).
pub const MAX_IMAGE_BYTES: u64 = 50 * 1024 * 1024;
/// Maximum raw binary size for audio/video/documents/other attachments (200 MiB).
pub const MAX_GENERAL_ASSET_BYTES: u64 = 200 * 1024 * 1024;
/// Streaming read/write chunk size (64 KiB).
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Asset metadata returned by `POST /api/v0/assets`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetMetadataView {
    pub sha256: String,
    pub byte_size: i64,
    pub mime_type: String,
    pub file_name: Option<String>,
    pub ref_count: i32,
    pub created_at: DateTime<Utc>,
}

/// Content-addressed local storage rooted at `BOTSEAT_ASSET_DIR`.
#[derive(Debug, Clone)]
pub struct AssetStore {
    root: PathBuf,
}

impl AssetStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Determine size limit in bytes based on MIME type.
    pub fn max_bytes_for_mime(mime_type: &str) -> u64 {
        let lower = mime_type.to_ascii_lowercase();
        if lower.starts_with("image/") {
            MAX_IMAGE_BYTES
        } else {
            MAX_GENERAL_ASSET_BYTES
        }
    }

    pub fn blob_path(&self, sha256: &str) -> PathBuf {
        let prefix = &sha256[0..2];
        self.root.join(prefix).join(sha256)
    }

    fn temp_staging_path(&self) -> PathBuf {
        self.root
            .join(".tmp")
            .join(format!("upload-{}.tmp", new_uuid_v7()))
    }

    /// Stream raw bytes from any async chunk stream directly to a temporary file while
    /// incrementally computing SHA-256 and enforcing `max_bytes` WITHOUT buffering the
    /// full upload in memory. Aborts and removes the temp file immediately on oversize.
    pub async fn store_stream<S, E>(
        &self,
        pool: impl sqlx::Executor<'_, Database = sqlx::Postgres>,
        mut stream: S,
        mime_type: &str,
        original_name: Option<&str>,
    ) -> ApiResult<AssetMetadataView>
    where
        S: Stream<Item = Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        let max_bytes = Self::max_bytes_for_mime(mime_type);
        let tmp_path = self.temp_staging_path();
        if let Some(parent) = tmp_path.parent() {
            fs::create_dir_all(parent).await.map_err(|e| {
                ApiError::bad_request(
                    "storage_io_error",
                    format!("Failed to prepare asset staging dir: {e}"),
                )
            })?;
        }

        let mut file = fs::File::create(&tmp_path).await.map_err(|e| {
            ApiError::bad_request(
                "storage_io_error",
                format!("Failed to create temp asset: {e}"),
            )
        })?;

        let mut hasher = Sha256::new();
        let mut total_bytes: u64 = 0;

        while let Some(chunk_res) = stream.next().await {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path).await;
                    return Err(ApiError::bad_request(
                        "invalid_request",
                        format!("Failed reading upload stream: {e}"),
                    ));
                }
            };
            if chunk.is_empty() {
                continue;
            }
            total_bytes = total_bytes.saturating_add(chunk.len() as u64);
            if total_bytes > max_bytes {
                drop(file);
                let _ = fs::remove_file(&tmp_path).await;
                return Err(ApiError::payload_too_large(
                    "asset_too_large",
                    format!("Asset exceeds maximum allowed size of {max_bytes} bytes"),
                ));
            }
            hasher.update(&chunk);
            if let Err(e) = file.write_all(&chunk).await {
                drop(file);
                let _ = fs::remove_file(&tmp_path).await;
                return Err(ApiError::bad_request(
                    "storage_io_error",
                    format!("Failed to write asset chunk: {e}"),
                ));
            }
        }

        if total_bytes == 0 {
            drop(file);
            let _ = fs::remove_file(&tmp_path).await;
            return Err(ApiError::bad_request(
                "asset_body_required",
                "Asset upload body must not be empty",
            ));
        }

        if let Err(e) = file.sync_all().await {
            drop(file);
            let _ = fs::remove_file(&tmp_path).await;
            return Err(ApiError::bad_request(
                "storage_io_error",
                format!("Failed to sync asset: {e}"),
            ));
        }
        drop(file);

        let sha256 = hex::encode(hasher.finalize());
        self.commit_staged_file(
            pool,
            &tmp_path,
            &sha256,
            total_bytes,
            mime_type,
            original_name,
        )
        .await
    }

    /// Decode a Base64 string in bounded 64 KiB chunks directly to a staging temp file while
    /// computing SHA-256 (avoids allocating a second full decoded `Vec<u8>` in RAM).
    pub async fn store_base64_chunked(
        &self,
        pool: &PgPool,
        base64_str: &str,
        mime_type: &str,
        original_name: Option<&str>,
    ) -> ApiResult<AssetMetadataView> {
        let trimmed = base64_str.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request(
                "asset_body_required",
                "Asset upload body must not be empty",
            ));
        }
        if trimmed.len() > MAX_JSON_BASE64_CHARS {
            return Err(ApiError::payload_too_large(
                "asset_too_large",
                "bytesBase64 exceeds 280,000,000 character limit",
            ));
        }

        let max_bytes = Self::max_bytes_for_mime(mime_type);
        let tmp_path = self.temp_staging_path();
        if let Some(parent) = tmp_path.parent() {
            fs::create_dir_all(parent).await.map_err(|e| {
                ApiError::bad_request(
                    "storage_io_error",
                    format!("Failed to prepare asset staging dir: {e}"),
                )
            })?;
        }

        let mut file = fs::File::create(&tmp_path).await.map_err(|e| {
            ApiError::bad_request(
                "storage_io_error",
                format!("Failed to create temp asset: {e}"),
            )
        })?;

        let mut hasher = Sha256::new();
        let mut total_bytes: u64 = 0;
        let mut carry = Vec::<u8>::with_capacity(4);
        let mut decode_buf = Vec::<u8>::with_capacity(STREAM_CHUNK_BYTES);

        // Process base64 input in 64 KiB slices while stripping ASCII whitespace and keeping 4-byte quantum
        let raw_bytes = trimmed.as_bytes();
        let mut idx = 0usize;
        let mut clean_chunk = Vec::<u8>::with_capacity(STREAM_CHUNK_BYTES + 4);

        while idx < raw_bytes.len() {
            let end = (idx + STREAM_CHUNK_BYTES).min(raw_bytes.len());
            clean_chunk.clear();
            clean_chunk.extend_from_slice(&carry);
            carry.clear();

            for &b in &raw_bytes[idx..end] {
                if !b.is_ascii_whitespace() {
                    clean_chunk.push(b);
                }
            }
            idx = end;

            let is_last = idx >= raw_bytes.len();
            let usable_len = if is_last {
                clean_chunk.len()
            } else {
                (clean_chunk.len() / 4) * 4
            };

            if !is_last && usable_len < clean_chunk.len() {
                carry.extend_from_slice(&clean_chunk[usable_len..]);
            }

            if usable_len > 0 {
                decode_buf.clear();
                if STANDARD
                    .decode_vec(&clean_chunk[..usable_len], &mut decode_buf)
                    .is_err()
                {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path).await;
                    return Err(ApiError::bad_request(
                        "invalid_request",
                        "bytesBase64 is not valid base64",
                    ));
                }
                total_bytes = total_bytes.saturating_add(decode_buf.len() as u64);
                if total_bytes > max_bytes {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path).await;
                    return Err(ApiError::payload_too_large(
                        "asset_too_large",
                        format!("Asset exceeds maximum allowed size of {max_bytes} bytes"),
                    ));
                }
                hasher.update(&decode_buf);
                if let Err(e) = file.write_all(&decode_buf).await {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path).await;
                    return Err(ApiError::bad_request(
                        "storage_io_error",
                        format!("Failed to write decoded asset chunk: {e}"),
                    ));
                }
            }
        }

        if total_bytes == 0 {
            drop(file);
            let _ = fs::remove_file(&tmp_path).await;
            return Err(ApiError::bad_request(
                "asset_body_required",
                "Asset upload body must not be empty",
            ));
        }

        if let Err(e) = file.sync_all().await {
            drop(file);
            let _ = fs::remove_file(&tmp_path).await;
            return Err(ApiError::bad_request(
                "storage_io_error",
                format!("Failed to sync asset: {e}"),
            ));
        }
        drop(file);

        let sha256 = hex::encode(hasher.finalize());
        self.commit_staged_file(
            pool,
            &tmp_path,
            &sha256,
            total_bytes,
            mime_type,
            original_name,
        )
        .await
    }

    async fn commit_staged_file(
        &self,
        pool: impl sqlx::Executor<'_, Database = sqlx::Postgres>,
        tmp_path: &Path,
        sha256: &str,
        total_bytes: u64,
        mime_type: &str,
        original_name: Option<&str>,
    ) -> ApiResult<AssetMetadataView> {
        let dest = self.blob_path(sha256);
        if let Some(parent) = dest.parent()
            && let Err(e) = fs::create_dir_all(parent).await
        {
            let _ = fs::remove_file(tmp_path).await;
            return Err(ApiError::bad_request(
                "storage_io_error",
                format!("Failed to prepare asset dir: {e}"),
            ));
        }

        if dest.exists() {
            let _ = fs::remove_file(tmp_path).await;
        } else if let Err(e) = fs::rename(tmp_path, &dest).await {
            let _ = fs::remove_file(tmp_path).await;
            return Err(ApiError::bad_request(
                "storage_io_error",
                format!("Failed to commit asset: {e}"),
            ));
        }

        let rel_path = format!("{}/{sha256}", &sha256[0..2]);
        let row = sqlx::query(
            r#"
            INSERT INTO assets (sha256, byte_size, mime_type, original_name, storage_path, ref_count, created_at, last_accessed_at)
            VALUES ($1, $2, $3, $4, $5, 1, now(), now())
            ON CONFLICT (sha256) DO UPDATE SET
                ref_count = assets.ref_count + 1,
                last_accessed_at = now()
            RETURNING sha256, byte_size, mime_type, original_name, ref_count, created_at
            "#,
        )
        .bind(sha256)
        .bind(total_bytes as i64)
        .bind(mime_type)
        .bind(original_name)
        .bind(&rel_path)
        .fetch_one(pool)
        .await?;

        Ok(AssetMetadataView {
            sha256: row.try_get("sha256")?,
            byte_size: row.try_get("byte_size")?,
            mime_type: row.try_get("mime_type")?,
            file_name: row.try_get("original_name")?,
            ref_count: row.try_get("ref_count")?,
            created_at: row.try_get("created_at")?,
        })
    }

    /// Look up asset metadata and refresh `last_accessed_at`.
    pub async fn get_metadata(
        &self,
        pool: &PgPool,
        sha256: &str,
    ) -> ApiResult<Option<AssetMetadataView>> {
        let row = sqlx::query(
            r#"
            UPDATE assets
            SET last_accessed_at = now()
            WHERE sha256 = $1
            RETURNING sha256, byte_size, mime_type, original_name, ref_count, created_at
            "#,
        )
        .bind(sha256)
        .fetch_optional(pool)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        Ok(Some(AssetMetadataView {
            sha256: r.try_get("sha256")?,
            byte_size: r.try_get("byte_size")?,
            mime_type: r.try_get("mime_type")?,
            file_name: r.try_get("original_name")?,
            ref_count: r.try_get("ref_count")?,
            created_at: r.try_get("created_at")?,
        }))
    }

    /// Open a streaming `ReaderStream` covering exact byte range `[start, start + len)` with
    /// constant 64 KiB memory footprint (zero full-file buffering).
    pub async fn open_range_stream(
        &self,
        sha256: &str,
        start: u64,
        len: u64,
    ) -> ApiResult<ReaderStream<tokio::io::Take<fs::File>>> {
        let path = self.blob_path(sha256);
        let mut file = fs::File::open(&path)
            .await
            .map_err(|_| ApiError::not_found("asset_not_found", "Asset file not found"))?;
        if start > 0 {
            file.seek(SeekFrom::Start(start))
                .await
                .map_err(|e| ApiError::bad_request("storage_io_error", e.to_string()))?;
        }
        Ok(ReaderStream::with_capacity(
            file.take(len),
            STREAM_CHUNK_BYTES,
        ))
    }

    /// Clean up orphan assets (`ref_count <= 0`) that are not referenced by `library_entries` or `outcome_outputs`.
    pub async fn cleanup_unreferenced(&self, pool: &PgPool) -> ApiResult<u64> {
        let orphans: Vec<String> = sqlx::query_scalar(
            r#"
            DELETE FROM assets a
            WHERE a.ref_count <= 0
              AND NOT EXISTS (SELECT 1 FROM library_entries le WHERE le.asset_sha256 = a.sha256)
              AND NOT EXISTS (SELECT 1 FROM outcome_outputs oo WHERE oo.asset_sha256 = a.sha256)
            RETURNING a.sha256
            "#,
        )
        .fetch_all(pool)
        .await?;

        let count = orphans.len() as u64;
        for sha in orphans {
            let _ = fs::remove_file(self.blob_path(&sha)).await;
        }
        Ok(count)
    }
}

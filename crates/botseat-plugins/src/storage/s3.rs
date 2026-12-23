//! Universal S3-Compatible Object Storage `StorageProvider` (AWS S3, Aliyun OSS, Tencent COS,
//! Cloudflare R2, MinIO, Backblaze B2, Ceph RGW).
//! Implements pure-Rust AWS Signature Version 4 using `ring::hmac::HMAC_SHA256` and `sha2::Sha256`
//! with zero extra external crates (`cargo deny check` 100% compliant).

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    StorageAncestors, StorageBreadcrumb, StorageCapabilities, StorageEntry, StorageEntryKind,
    StorageListResult, StorageRoot, StorageSearchResult, normalize_storage_relative_path,
};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use quick_xml::Reader;
use quick_xml::events::Event;
use ring::hmac;
use sha2::{Digest, Sha256};

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageWriteParams,
};
use crate::url_guard::validate_self_hosted_endpoint;

const AWS_URI_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn aws_enc(s: &str) -> String {
    utf8_percent_encode(s, AWS_URI_ENCODE_SET).to_string()
}

fn aws_enc_path(path: &str) -> String {
    path.split('/').map(aws_enc).collect::<Vec<_>>().join("/")
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&k, data).as_ref().to_vec()
}

#[derive(Debug, Clone)]
pub struct S3ClientConfig {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub prefix: Option<String>,
}

pub struct S3StorageProvider {
    endpoint: reqwest::Url,
    region: String,
    bucket: String,
    access_key_id: String,
    secret_access_key: String,
    prefix: String,
    client: reqwest::Client,
}

impl S3StorageProvider {
    pub fn new(cfg: S3ClientConfig) -> Result<Self, CoreError> {
        let validated = validate_self_hosted_endpoint(&cfg.endpoint, true)?;
        if cfg.bucket.trim().is_empty()
            || cfg.access_key_id.trim().is_empty()
            || cfg.secret_access_key.trim().is_empty()
        {
            return Err(CoreError::validation(
                "connector_config_missing",
                "S3_BUCKET, S3_ACCESS_KEY_ID, and S3_SECRET_ACCESS_KEY are required",
            ));
        }
        let prefix = cfg
            .prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "/")
            .map(|p| {
                let trimmed = p.trim_matches('/');
                format!("{trimmed}/")
            })
            .unwrap_or_default();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("S3 HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            endpoint: validated,
            region: if cfg.region.trim().is_empty() {
                "us-east-1".to_owned()
            } else {
                cfg.region.trim().to_owned()
            },
            bucket: cfg.bucket.trim().to_owned(),
            access_key_id: cfg.access_key_id.trim().to_owned(),
            secret_access_key: cfg.secret_access_key,
            prefix,
            client,
        })
    }

    fn host_header(&self) -> String {
        let host = self.endpoint.host_str().unwrap_or("localhost");
        match self.endpoint.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_owned(),
        }
    }

    fn object_key(&self, rel_path: &str) -> Result<String, CoreError> {
        let norm = normalize_storage_relative_path(rel_path)?;
        let stripped = norm.trim_start_matches('/');
        if stripped.is_empty() {
            Ok(self.prefix.clone())
        } else {
            Ok(format!("{}{}", self.prefix, stripped))
        }
    }

    fn key_to_rel_path(&self, key: &str) -> String {
        let without_prefix = key.strip_prefix(&self.prefix).unwrap_or(key);
        let trimmed = without_prefix.trim_matches('/');
        if trimmed.is_empty() {
            "/".to_owned()
        } else {
            format!("/{trimmed}")
        }
    }

    /// Sign and send an S3 path-style HTTP request using AWS Signature Version 4.
    async fn send_signed(
        &self,
        method: reqwest::Method,
        object_key: Option<&str>,
        mut query_pairs: Vec<(String, String)>,
        extra_headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<reqwest::Response, CoreError> {
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let payload_hash = sha256_hex(&body);
        let host = self.host_header();

        let base_path = self.endpoint.path().trim_end_matches('/');
        let raw_canonical_uri = match object_key {
            Some(k) if !k.is_empty() => format!("{base_path}/{}/{}", self.bucket, k),
            _ => format!("{base_path}/{}", self.bucket),
        };
        let canonical_uri = aws_enc_path(&raw_canonical_uri);

        query_pairs.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let canonical_query = query_pairs
            .iter()
            .map(|(k, v)| format!("{}={}", aws_enc(k), aws_enc(v)))
            .collect::<Vec<_>>()
            .join("&");

        let mut hdrs: Vec<(String, String)> = vec![
            ("host".to_owned(), host),
            ("x-amz-content-sha256".to_owned(), payload_hash.clone()),
            ("x-amz-date".to_owned(), amz_date.clone()),
        ];
        for (k, v) in extra_headers {
            hdrs.push((k.to_ascii_lowercase(), v.trim().to_owned()));
        }
        hdrs.sort_by(|a, b| a.0.cmp(&b.0));

        let canonical_headers = hdrs
            .iter()
            .map(|(k, v)| format!("{k}:{v}\n"))
            .collect::<String>();
        let signed_headers = hdrs
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>()
            .join(";");

        let canonical_request = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            method.as_str(),
            canonical_uri,
            canonical_query,
            canonical_headers,
            signed_headers,
            payload_hash
        );
        let scope = format!("{date_stamp}/{}/s3/aws4_request", self.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );

        let k_date = hmac_sha256(
            format!("AWS4{}", self.secret_access_key).as_bytes(),
            date_stamp.as_bytes(),
        );
        let k_region = hmac_sha256(&k_date, self.region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"s3");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));
        let auth_header = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key_id
        );

        let origin = format!("{}://{}", self.endpoint.scheme(), self.host_header());
        let full_url = if canonical_query.is_empty() {
            format!("{origin}{canonical_uri}")
        } else {
            format!("{origin}{canonical_uri}?{canonical_query}")
        };

        let mut req = self.client.request(method, &full_url);
        for (k, v) in &hdrs {
            if k != "host" {
                req = req.header(k.as_str(), v.as_str());
            }
        }
        req = req.header(reqwest::header::AUTHORIZATION, auth_header);
        if !body.is_empty() {
            req = req.body(body);
        }

        let resp = req.send().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "S3 request failed")
        })?;
        let status = resp.status();
        if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                format!("S3 rejected credentials/signature (HTTP {status})"),
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                "S3 object or bucket not found",
            ));
        }
        if !status.is_success() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("S3 operation failed with HTTP {status}"),
            ));
        }
        Ok(resp)
    }

    fn parse_list_v2_xml(
        &self,
        xml: &str,
        parent_rel: &str,
        dir_prefix: &str,
    ) -> (Vec<StorageEntry>, Option<String>) {
        let mut reader = Reader::from_str(xml);
        let mut buf = Vec::new();
        let mut entries = Vec::new();
        let mut next_token: Option<String> = None;

        let mut in_contents = false;
        let mut in_common_prefixes = false;
        let mut cur_tag = String::new();
        let mut cur_key = String::new();
        let mut cur_size: Option<u64> = None;
        let mut cur_mtime: Option<DateTime<Utc>> = None;
        let mut cur_etag: Option<String> = None;

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => {
                    let local = e.local_name().as_ref().to_owned();
                    if local == "Contents" {
                        in_contents = true;
                        cur_key.clear();
                        cur_size = None;
                        cur_mtime = None;
                        cur_etag = None;
                    } else if local == "CommonPrefixes" {
                        in_common_prefixes = true;
                        cur_key.clear();
                    }
                    cur_tag = local;
                }
                Ok(Event::Text(t)) => {
                    let raw = t.into_inner();
                    let text = quick_xml::escape::unescape(&raw)
                        .unwrap_or(std::borrow::Cow::Borrowed(raw.as_ref()))
                        .to_string();
                    if in_contents {
                        match cur_tag.as_str() {
                            "Key" => cur_key.push_str(&text),
                            "Size" => cur_size = text.trim().parse().ok(),
                            "LastModified" => {
                                cur_mtime = DateTime::parse_from_rfc3339(text.trim())
                                    .ok()
                                    .map(|dt| dt.with_timezone(&Utc));
                            }
                            "ETag" => {
                                cur_etag = Some(text.trim().trim_matches('"').to_owned());
                            }
                            _ => {}
                        }
                    } else if in_common_prefixes && cur_tag == "Prefix" {
                        cur_key.push_str(&text);
                    } else if cur_tag == "NextContinuationToken" && !text.trim().is_empty() {
                        next_token = Some(text.trim().to_owned());
                    }
                }
                Ok(Event::End(e)) => {
                    let local = e.local_name().as_ref().to_owned();
                    if local == "Contents" {
                        in_contents = false;
                        if !cur_key.is_empty() && cur_key != dir_prefix && !cur_key.ends_with('/') {
                            let rel = self.key_to_rel_path(&cur_key);
                            let name = rel
                                .rsplit('/')
                                .next()
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&rel)
                                .to_owned();
                            entries.push(StorageEntry {
                                id: rel.clone(),
                                parent_id: Some(parent_rel.to_owned()),
                                root_id: Some(self.bucket.clone()),
                                name,
                                kind: StorageEntryKind::File,
                                path: Some(rel),
                                size_bytes: cur_size,
                                mime_type: None,
                                modified_at: cur_mtime,
                                etag: cur_etag.take(),
                                has_thumbnail: false,
                                selectable: true,
                                read_only: false,
                                export_formats: Vec::new(),
                            });
                        }
                    } else if local == "CommonPrefixes" {
                        in_common_prefixes = false;
                        if !cur_key.is_empty() && cur_key != dir_prefix {
                            let rel = self.key_to_rel_path(&cur_key);
                            let name = rel
                                .rsplit('/')
                                .next()
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&rel)
                                .to_owned();
                            entries.push(StorageEntry {
                                id: rel.clone(),
                                parent_id: Some(parent_rel.to_owned()),
                                root_id: Some(self.bucket.clone()),
                                name,
                                kind: StorageEntryKind::Folder,
                                path: Some(rel),
                                size_bytes: None,
                                mime_type: None,
                                modified_at: None,
                                etag: None,
                                has_thumbnail: false,
                                selectable: false,
                                read_only: false,
                                export_formats: Vec::new(),
                            });
                        }
                    }
                    cur_tag.clear();
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
            buf.clear();
        }

        (entries, next_token)
    }
}

#[async_trait]
impl StorageProvider for S3StorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities {
            multi_root: false,
            search: true,
            thumbnails: false,
            cursor_pagination: true,
            export_formats: false,
            writable: true,
            supports_move: true,
            supports_delete: true,
            scoped_directory_grant: true,
        }
    }

    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        let _ = self
            .send_signed(
                reqwest::Method::GET,
                None,
                vec![
                    ("list-type".to_owned(), "2".to_owned()),
                    ("max-keys".to_owned(), "1".to_owned()),
                    ("prefix".to_owned(), self.prefix.clone()),
                ],
                Vec::new(),
                Vec::new(),
            )
            .await?;
        Ok(vec![StorageRoot {
            id: self.bucket.clone(),
            name: self.bucket.clone(),
            kind: "s3_bucket".to_owned(),
            read_only: false,
            quota_bytes: None,
            used_bytes: None,
        }])
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let parent_rel = if params.parent_id.trim().is_empty() || params.parent_id == "root" {
            "/".to_owned()
        } else {
            normalize_storage_relative_path(&params.parent_id)?
        };
        let mut dir_prefix = self.object_key(&parent_rel)?;
        if !dir_prefix.is_empty() && !dir_prefix.ends_with('/') {
            dir_prefix.push('/');
        }
        let max_keys = params.limit.unwrap_or(200).clamp(1, 1000).to_string();
        let mut query = vec![
            ("list-type".to_owned(), "2".to_owned()),
            ("delimiter".to_owned(), "/".to_owned()),
            ("max-keys".to_owned(), max_keys),
        ];
        if !dir_prefix.is_empty() {
            query.push(("prefix".to_owned(), dir_prefix.clone()));
        }
        if let Some(ref tok) = params.cursor
            && !tok.is_empty()
        {
            query.push(("continuation-token".to_owned(), tok.clone()));
        }
        let resp = self
            .send_signed(reqwest::Method::GET, None, query, Vec::new(), Vec::new())
            .await?;
        let xml = resp.text().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "S3 list XML read failed")
        })?;
        let (entries, next_cursor) = self.parse_list_v2_xml(&xml, &parent_rel, &dir_prefix);
        Ok(StorageListResult {
            root_id: Some(self.bucket.clone()),
            parent_id: parent_rel,
            breadcrumbs: vec![StorageBreadcrumb {
                id: "/".to_owned(),
                name: self.bucket.clone(),
            }],
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let max_keys = params.limit.unwrap_or(200).clamp(1, 1000).to_string();
        let mut query = vec![
            ("list-type".to_owned(), "2".to_owned()),
            ("max-keys".to_owned(), max_keys),
        ];
        if !self.prefix.is_empty() {
            query.push(("prefix".to_owned(), self.prefix.clone()));
        }
        if let Some(ref tok) = params.cursor
            && !tok.is_empty()
        {
            query.push(("continuation-token".to_owned(), tok.clone()));
        }
        let resp = self
            .send_signed(reqwest::Method::GET, None, query, Vec::new(), Vec::new())
            .await?;
        let xml = resp.text().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "S3 search XML read failed")
        })?;
        let (all, next_cursor) = self.parse_list_v2_xml(&xml, "/", &self.prefix);
        let needle = params.query.to_ascii_lowercase();
        let entries = all
            .into_iter()
            .filter(|e| e.name.to_ascii_lowercase().contains(&needle))
            .collect();
        Ok(StorageSearchResult {
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn resolve_ancestors(
        &self,
        _root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        let norm = normalize_storage_relative_path(item_id)?;
        let mut ancestors = Vec::new();
        let mut cur = String::new();
        let segs: Vec<&str> = norm
            .trim_start_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        for seg in segs.iter().take(segs.len().saturating_sub(1)) {
            cur.push('/');
            cur.push_str(seg);
            ancestors.push(cur.clone());
        }
        Ok(StorageAncestors {
            root_id: self.bucket.clone(),
            path: Some(norm),
            ancestor_folder_ids: ancestors,
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let key = self.object_key(&params.item_id)?;
        let resp = self
            .send_signed(
                reqwest::Method::GET,
                Some(&key),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
            .await?;
        let content_length = resp.content_length();
        if let Some(len) = content_length
            && len > params.max_bytes
        {
            return Err(CoreError::validation(
                "asset_too_large",
                format!("Remote file size {len} exceeds limit {}", params.max_bytes),
            ));
        }
        let mime_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let file_name = params.item_id.rsplit('/').next().map(str::to_owned);
        let stream = Box::pin(resp.bytes_stream().map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "S3 download stream interrupted",
            )
        }));
        Ok(StorageFileTransferSource::ByteStream {
            stream,
            content_length,
            mime_type,
            file_name,
        })
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let parent = normalize_storage_relative_path(&params.parent_id)?;
        let safe_name = params.file_name.trim();
        if safe_name.is_empty() || safe_name.contains(['/', '\\', '\0']) {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "Invalid S3 object file name",
            ));
        }
        let rel = if parent == "/" {
            format!("/{safe_name}")
        } else {
            format!("{parent}/{safe_name}")
        };
        let key = self.object_key(&rel)?;
        let mime = params
            .mime_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let len = params.bytes.len() as u64;
        let _ = self
            .send_signed(
                reqwest::Method::PUT,
                Some(&key),
                Vec::new(),
                vec![("content-type".to_owned(), mime.clone())],
                params.bytes,
            )
            .await?;
        Ok(StorageEntry {
            id: rel.clone(),
            parent_id: Some(parent),
            root_id: Some(self.bucket.clone()),
            name: safe_name.to_owned(),
            kind: StorageEntryKind::File,
            path: Some(rel),
            size_bytes: Some(len),
            mime_type: Some(mime),
            modified_at: Some(Utc::now()),
            etag: None,
            has_thumbnail: false,
            selectable: true,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let parent = normalize_storage_relative_path(&params.parent_id)?;
        let safe_name = params.name.trim();
        let rel = if parent == "/" {
            format!("/{safe_name}")
        } else {
            format!("{parent}/{safe_name}")
        };
        let mut key = self.object_key(&rel)?;
        if !key.ends_with('/') {
            key.push('/');
        }
        let _ = self
            .send_signed(
                reqwest::Method::PUT,
                Some(&key),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
            .await?;
        Ok(StorageEntry {
            id: rel.clone(),
            parent_id: Some(parent),
            root_id: Some(self.bucket.clone()),
            name: safe_name.to_owned(),
            kind: StorageEntryKind::Folder,
            path: Some(rel),
            size_bytes: None,
            mime_type: None,
            modified_at: Some(Utc::now()),
            etag: None,
            has_thumbnail: false,
            selectable: false,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let src_rel = normalize_storage_relative_path(&params.item_id)?;
        let dst_dir = normalize_storage_relative_path(&params.target_parent_id)?;
        let name = params
            .new_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| src_rel.rsplit('/').next().unwrap_or("file"));
        let dst_rel = if dst_dir == "/" {
            format!("/{name}")
        } else {
            format!("{dst_dir}/{name}")
        };
        let src_key = self.object_key(&src_rel)?;
        let dst_key = self.object_key(&dst_rel)?;
        let copy_src = aws_enc_path(&format!("/{}/{}", self.bucket, src_key));
        let _ = self
            .send_signed(
                reqwest::Method::PUT,
                Some(&dst_key),
                Vec::new(),
                vec![("x-amz-copy-source".to_owned(), copy_src)],
                Vec::new(),
            )
            .await?;
        let _ = self
            .send_signed(
                reqwest::Method::DELETE,
                Some(&src_key),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
            .await?;
        Ok(StorageEntry {
            id: dst_rel.clone(),
            parent_id: Some(dst_dir),
            root_id: Some(self.bucket.clone()),
            name: name.to_owned(),
            kind: StorageEntryKind::File,
            path: Some(dst_rel),
            size_bytes: None,
            mime_type: None,
            modified_at: Some(Utc::now()),
            etag: None,
            has_thumbnail: false,
            selectable: true,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let key = self.object_key(&params.item_id)?;
        let _ = self
            .send_signed(
                reqwest::Method::DELETE,
                Some(&key),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use futures_util::StreamExt;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn s3_sigv4_mock_list_get_put_and_delete() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}");

        let app = Router::new()
            .route(
                "/my-bucket",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIA_TEST/"));
                    assert!(headers.get("x-amz-date").is_some());
                    (
                        StatusCode::OK,
                        r#"<?xml version="1.0" encoding="UTF-8"?>
                        <ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
                            <CommonPrefixes><Prefix>docs/</Prefix></CommonPrefixes>
                            <Contents>
                                <Key>hello.txt</Key>
                                <Size>8</Size>
                                <ETag>"abc"</ETag>
                            </Contents>
                        </ListBucketResult>"#,
                    )
                }),
            )
            .route(
                "/my-bucket/hello.txt",
                get(|| async { "S3_BYTES" })
                    .put(|| async { StatusCode::OK })
                    .delete(|| async { StatusCode::NO_CONTENT }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider = S3StorageProvider::new(S3ClientConfig {
            endpoint,
            region: "us-east-1".into(),
            bucket: "my-bucket".into(),
            access_key_id: "AKIA_TEST".into(),
            secret_access_key: "SECRET_TEST".into(),
            prefix: None,
        })
        .unwrap();

        let roots = provider.list_roots().await.unwrap();
        assert_eq!(roots[0].id, "my-bucket");

        let listed = provider
            .list_entries(StorageListParams::default())
            .await
            .unwrap();
        assert_eq!(listed.entries.len(), 2);
        assert_eq!(listed.entries[0].kind, StorageEntryKind::Folder);
        assert_eq!(listed.entries[0].name, "docs");
        assert_eq!(listed.entries[1].kind, StorageEntryKind::File);
        assert_eq!(listed.entries[1].name, "hello.txt");

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: Some("my-bucket".into()),
                item_id: "/hello.txt".into(),
                export_mime_type: None,
                max_bytes: 1024 * 1024,
            })
            .await
            .unwrap();
        match src {
            StorageFileTransferSource::ByteStream { mut stream, .. } => {
                let mut out = Vec::new();
                while let Some(c) = stream.next().await {
                    out.extend_from_slice(&c.unwrap());
                }
                assert_eq!(out, b"S3_BYTES");
            }
            _ => panic!("expected ByteStream"),
        }

        provider
            .write_file(StorageWriteParams {
                root_id: Some("my-bucket".into()),
                parent_id: "/".into(),
                file_name: "hello.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"updated".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        provider
            .delete_item(StorageDeleteParams {
                root_id: Some("my-bucket".into()),
                item_id: "/hello.txt".into(),
            })
            .await
            .unwrap();
    }
}

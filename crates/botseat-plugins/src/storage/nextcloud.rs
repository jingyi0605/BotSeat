//! Nextcloud / ownCloud dedicated `StorageProvider`.
//! Automatically derives `/remote.php/dav/files/{username}` from the instance base URL,
//! delegates WebDAV CRUD/PROPFIND to `WebDavStorageProvider`, and adds native `/core/preview`
//! thumbnail fetching.

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    StorageAncestors, StorageCapabilities, StorageEntry, StorageListResult, StorageRoot,
    StorageSearchResult, normalize_storage_relative_path,
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::connectors::WebDavClient;
use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams, WebDavStorageProvider,
};
use crate::url_guard::validate_self_hosted_endpoint;

const PATH_SEG_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub struct NextcloudStorageProvider {
    instance_base: String,
    username: String,
    password: String,
    root_path: String,
    inner: WebDavStorageProvider,
    client: reqwest::Client,
}

impl NextcloudStorageProvider {
    pub fn new(
        base_url: &str,
        username: &str,
        app_password: &str,
        root_path: Option<&str>,
    ) -> Result<Self, CoreError> {
        let validated = validate_self_hosted_endpoint(base_url, true)?;
        let instance_base = validated.as_str().trim_end_matches('/').to_owned();
        let user_trimmed = username.trim();
        if user_trimmed.is_empty() {
            return Err(CoreError::validation(
                "connector_config_missing",
                "NEXTCLOUD_USERNAME is required",
            ));
        }
        let dav_base = if instance_base.contains("/remote.php/dav/files/") {
            instance_base.clone()
        } else {
            format!(
                "{}/remote.php/dav/files/{}",
                instance_base,
                utf8_percent_encode(user_trimmed, PATH_SEG_ENCODE_SET)
            )
        };
        let norm_root = match root_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => normalize_storage_relative_path(r)?,
            None => "/".to_owned(),
        };
        let dav_client = WebDavClient::new_with_root(
            &dav_base,
            user_trimmed.to_owned(),
            app_password.to_owned(),
            if norm_root == "/" {
                None
            } else {
                Some(norm_root.as_str())
            },
        )?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Nextcloud HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            instance_base,
            username: user_trimmed.to_owned(),
            password: app_password.to_owned(),
            root_path: norm_root,
            inner: WebDavStorageProvider::new(dav_client),
            client,
        })
    }
}

#[async_trait]
impl StorageProvider for NextcloudStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        let mut caps = self.inner.capabilities();
        caps.thumbnails = true;
        caps
    }

    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        let mut roots = self.inner.list_roots().await?;
        if let Some(first) = roots.first_mut() {
            first.name = "Nextcloud".to_owned();
            first.kind = "nextcloud".to_owned();
        }
        Ok(roots)
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let mut res = self.inner.list_entries(params).await?;
        for e in &mut res.entries {
            if let Some(ref name) = Some(e.name.to_ascii_lowercase())
                && (name.ends_with(".png")
                    || name.ends_with(".jpg")
                    || name.ends_with(".jpeg")
                    || name.ends_with(".webp")
                    || name.ends_with(".pdf"))
            {
                e.has_thumbnail = true;
            }
        }
        Ok(res)
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        self.inner.search(params).await
    }

    async fn get_thumbnail(
        &self,
        _root_id: Option<&str>,
        item_id: &str,
        size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        let rel = normalize_storage_relative_path(item_id)?;
        let full = if self.root_path == "/" {
            rel
        } else {
            format!("{}{}", self.root_path.trim_end_matches('/'), rel)
        };
        let px = size.clamp(64, 512).to_string();
        let url = format!("{}/core/preview", self.instance_base);
        let resp = self
            .client
            .get(&url)
            .basic_auth(&self.username, Some(&self.password))
            .query(&[
                ("file", full.as_str()),
                ("x", px.as_str()),
                ("y", px.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Nextcloud preview request failed",
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::not_found(
                "storage_thumbnail_not_found",
                "Nextcloud preview unavailable",
            ));
        }
        let mime_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("image/png")
            .to_owned();
        let bytes = resp
            .bytes()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Nextcloud preview bytes failed",
                )
            })?
            .to_vec();
        Ok(StorageThumbnailSource::InlineBytes { bytes, mime_type })
    }

    async fn resolve_ancestors(
        &self,
        root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        self.inner.resolve_ancestors(root_id, item_id).await
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        self.inner.fetch_file(params).await
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        self.inner.write_file(params).await
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        self.inner.mkdir(params).await
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        self.inner.move_item(params).await
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        self.inner.delete_item(params).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::any;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn nextcloud_derives_dav_url_and_fetches_preview_thumbnail() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let app = Router::new()
            .route(
                "/remote.php/dav/files/alice/",
                any(|| async {
                    (
                        StatusCode::MULTI_STATUS,
                        r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">
                            <d:response><d:href>/remote.php/dav/files/alice/</d:href>
                                <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
                            </d:response>
                            <d:response><d:href>/remote.php/dav/files/alice/photo.png</d:href>
                                <d:propstat><d:prop><d:getcontentlength>42</d:getcontentlength></d:prop></d:propstat>
                            </d:response>
                        </d:multistatus>"#,
                    )
                }),
            )
            .route("/core/preview", any(|| async { (StatusCode::OK, b"PNG_DATA".as_slice()) }));

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider = NextcloudStorageProvider::new(&base, "alice", "app-pw", None).unwrap();
        let listed = provider
            .list_entries(StorageListParams::default())
            .await
            .unwrap();
        assert_eq!(listed.entries[0].name, "photo.png");
        assert!(listed.entries[0].has_thumbnail);

        let thumb = provider
            .get_thumbnail(None, "/photo.png", 128)
            .await
            .unwrap();
        match thumb {
            StorageThumbnailSource::InlineBytes { bytes, .. } => assert_eq!(bytes, b"PNG_DATA"),
            _ => panic!("expected inline thumbnail"),
        }
    }
}

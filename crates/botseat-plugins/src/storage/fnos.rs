//! fnOS (飞牛 NAS) dedicated `StorageProvider` (`Spec 017` Task 6.3).
//! Builds on fnOS's official WebDAV service (default port 5005/5006) with simplified
//! multi-share root configuration (`FNOS_SHARES` / `FNOS_ROOT_PATH`), real root probing,
//! namespace-agnostic directory listing, and full streaming read/write/mkdir/move/delete.

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, StorageAncestors, StorageCapabilities, StorageEntry,
    StorageListResult, StorageRoot, StorageSearchResult, normalize_storage_relative_path,
};

use crate::connectors::WebDavClient;
use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageWriteParams, WebDavStorageProvider,
};

pub struct FnosStorageProvider {
    inner: WebDavStorageProvider,
    shares: Vec<StorageRoot>,
}

impl FnosStorageProvider {
    pub fn new(
        base_url: &str,
        username: &str,
        password: &str,
        root_path: Option<&str>,
        shares_csv: Option<&str>,
    ) -> Result<Self, CoreError> {
        let client = WebDavClient::new_with_root(base_url, username, password, root_path)?;
        let inner = WebDavStorageProvider::new(client);

        let mut shares = Vec::new();
        if let Some(csv) = shares_csv {
            for raw in csv.split([',', '\n', ';']) {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let norm = normalize_storage_relative_path(trimmed)?;
                let name = norm
                    .trim_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or("fnOS")
                    .to_owned();
                shares.push(StorageRoot {
                    id: norm,
                    name,
                    kind: "fnos_share".to_owned(),
                    read_only: false,
                    quota_bytes: None,
                    used_bytes: None,
                });
            }
        }
        if shares.is_empty() {
            shares.push(StorageRoot {
                id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
                name: "fnOS".to_owned(),
                kind: "fnos_share".to_owned(),
                read_only: false,
                quota_bytes: None,
                used_bytes: None,
            });
        }
        Ok(Self { inner, shares })
    }

    fn resolve_path(
        root_id: Option<&str>,
        rel_or_abs: &str,
    ) -> Result<(String, String), CoreError> {
        let root = root_id
            .filter(|s| !s.is_empty() && *s != DEFAULT_STORAGE_ROOT_ID && *s != "/")
            .map(normalize_storage_relative_path)
            .transpose()?;
        let effective_root = root
            .clone()
            .unwrap_or_else(|| DEFAULT_STORAGE_ROOT_ID.to_owned());

        let trimmed = rel_or_abs.trim();
        let target = if trimmed.is_empty() || trimmed == "/" {
            root.unwrap_or_else(|| "/".to_owned())
        } else {
            let norm = normalize_storage_relative_path(trimmed)?;
            match root {
                Some(ref r) => {
                    if norm == *r || norm.starts_with(&format!("{r}/")) {
                        norm
                    } else {
                        format!("{r}{norm}")
                    }
                }
                None => norm,
            }
        };
        Ok((effective_root, target))
    }
}

#[async_trait]
impl StorageProvider for FnosStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        let mut caps = self.inner.capabilities();
        caps.multi_root = self.shares.len() > 1;
        caps
    }

    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        self.inner.probe().await?;
        Ok(self.shares.clone())
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let (root_id, parent_id) =
            Self::resolve_path(params.root_id.as_deref(), &params.parent_id)?;
        let mut res = self
            .inner
            .list_entries(StorageListParams {
                root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                parent_id,
                cursor: params.cursor,
                limit: params.limit,
                sort_by: params.sort_by,
                sort_order: params.sort_order,
            })
            .await?;
        res.root_id = Some(root_id.clone());
        for e in &mut res.entries {
            e.root_id = Some(root_id.clone());
        }
        Ok(res)
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let listed = self
            .list_entries(StorageListParams {
                root_id: params.root_id,
                parent_id: "/".to_owned(),
                cursor: params.cursor,
                limit: params.limit,
                ..Default::default()
            })
            .await?;
        let needle = params.query.to_ascii_lowercase();
        let entries = listed
            .entries
            .into_iter()
            .filter(|e| e.name.to_ascii_lowercase().contains(&needle))
            .collect();
        Ok(StorageSearchResult {
            entries,
            has_more: listed.has_more,
            next_cursor: listed.next_cursor,
        })
    }

    async fn resolve_ancestors(
        &self,
        root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        let (eff_root, target) = Self::resolve_path(root_id, item_id)?;
        let mut anc = self
            .inner
            .resolve_ancestors(Some(DEFAULT_STORAGE_ROOT_ID), &target)
            .await?;
        anc.root_id = eff_root;
        Ok(anc)
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let (_eff_root, target) = Self::resolve_path(params.root_id.as_deref(), &params.item_id)?;
        self.inner
            .fetch_file(StorageFetchParams {
                root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                item_id: target,
                export_mime_type: params.export_mime_type,
                max_bytes: params.max_bytes,
            })
            .await
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let (eff_root, parent_id) =
            Self::resolve_path(params.root_id.as_deref(), &params.parent_id)?;
        let mut entry = self
            .inner
            .write_file(StorageWriteParams {
                root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                parent_id,
                ..params
            })
            .await?;
        entry.root_id = Some(eff_root);
        Ok(entry)
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let (eff_root, parent_id) =
            Self::resolve_path(params.root_id.as_deref(), &params.parent_id)?;
        let mut entry = self
            .inner
            .mkdir(StorageMkdirParams {
                root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                parent_id,
                name: params.name,
            })
            .await?;
        entry.root_id = Some(eff_root);
        Ok(entry)
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let (_src_root, src) = Self::resolve_path(params.root_id.as_deref(), &params.item_id)?;
        let (dst_root, dst) = Self::resolve_path(
            params
                .target_root_id
                .as_deref()
                .or(params.root_id.as_deref()),
            &params.target_parent_id,
        )?;
        let mut entry = self
            .inner
            .move_item(StorageMoveParams {
                root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                item_id: src,
                target_root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                target_parent_id: dst,
                new_name: params.new_name,
            })
            .await?;
        entry.root_id = Some(dst_root);
        Ok(entry)
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let (_eff_root, target) = Self::resolve_path(params.root_id.as_deref(), &params.item_id)?;
        self.inner
            .delete_item(StorageDeleteParams {
                root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                item_id: target,
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::{Method, StatusCode, Uri};
    use axum::response::IntoResponse;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn fnos_multi_share_roots_and_list_work() {
        let app = Router::new().fallback(|method: Method, uri: Uri| async move {
            let p = uri.path().to_owned();
            if method.as_str() == "PROPFIND" {
                let xml = if p.starts_with("/media") {
                    r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>/media/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response><D:response><D:href>/media/clip.mp4</D:href><D:propstat><D:prop><D:getcontentlength>42</D:getcontentlength></D:prop></D:propstat></D:response></D:multistatus>"#
                } else {
                    r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response></D:multistatus>"#
                };
                return (StatusCode::MULTI_STATUS, xml).into_response();
            }
            (StatusCode::OK, "ok").into_response()
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider = FnosStorageProvider::new(
            &format!("http://{addr}"),
            "fnuser",
            "fnpass",
            None,
            Some("/media, /docs"),
        )
        .unwrap();
        let roots = provider.list_roots().await.unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].id, "/media");
        assert!(provider.capabilities().multi_root);

        let list = provider
            .list_entries(StorageListParams {
                root_id: Some("/media".into()),
                parent_id: "/".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(list.root_id.as_deref(), Some("/media"));
        assert_eq!(list.entries[0].name, "clip.mp4");
    }
}

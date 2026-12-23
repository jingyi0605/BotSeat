//! Reference `StorageProvider` implementation backed by RFC 4918 WebDAV (`webdav-nas`),
//! supporting Synology, fnOS, Nextcloud, Alist, Apache, and Nginx WebDAV XML dialects (`Spec 017` Task 3.1).

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, StorageAncestors, StorageBreadcrumb, StorageCapabilities,
    StorageEntry, StorageEntryKind, StorageListResult, normalize_storage_relative_path,
};
use chrono::{DateTime, Utc};
use percent_encoding::percent_decode_str;
use quick_xml::Reader;
use quick_xml::events::Event;
use url::Url;

use crate::connectors::productivity::WebDavClient;
use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageWriteParams,
};

#[derive(Debug, Clone)]
pub struct WebDavStorageProvider {
    client: WebDavClient,
}

impl WebDavStorageProvider {
    pub fn new(client: WebDavClient) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &WebDavClient {
        &self.client
    }

    pub async fn probe(&self) -> Result<(), CoreError> {
        self.client.probe_root().await
    }
}

fn join_logical_path(parent: &str, child_name: &str) -> Result<String, CoreError> {
    let norm_parent = normalize_storage_relative_path(parent)?;
    let clean_name = child_name.trim().trim_matches('/');
    if clean_name.is_empty() || clean_name.contains('/') || clean_name == ".." || clean_name == "."
    {
        return Err(CoreError::validation(
            "storage_path_invalid",
            format!("Invalid entry name '{child_name}'"),
        ));
    }
    let joined = if norm_parent == "/" {
        format!("/{clean_name}")
    } else {
        format!("{norm_parent}/{clean_name}")
    };
    normalize_storage_relative_path(&joined)
}

fn build_breadcrumbs(logical_dir: &str) -> Vec<StorageBreadcrumb> {
    let mut crumbs = vec![StorageBreadcrumb {
        id: "/".to_owned(),
        name: "Root".to_owned(),
    }];
    if logical_dir == "/" {
        return crumbs;
    }
    let mut acc = String::new();
    for seg in logical_dir.trim_start_matches('/').split('/') {
        if seg.is_empty() {
            continue;
        }
        acc.push('/');
        acc.push_str(seg);
        crumbs.push(StorageBreadcrumb {
            id: acc.clone(),
            name: seg.to_owned(),
        });
    }
    crumbs
}

fn local_xml_name_str(raw: &str) -> String {
    raw.rsplit(':').next().unwrap_or(raw).to_ascii_lowercase()
}

fn parse_http_date(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc2822(trimmed)
        .or_else(|_| DateTime::parse_from_rfc3339(trimmed))
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn strip_base_and_root_prefix(href: &str, base_url: &str, root_path: &str) -> Option<String> {
    let raw_path = if href.starts_with("http://") || href.starts_with("https://") {
        Url::parse(href).ok()?.path().to_owned()
    } else {
        href.to_owned()
    };
    let decoded = percent_decode_str(&raw_path)
        .decode_utf8_lossy()
        .into_owned();
    let decoded_norm = normalize_storage_relative_path(&decoded).ok()?;

    let base_path = Url::parse(base_url)
        .ok()
        .map(|u| {
            let p = percent_decode_str(u.path())
                .decode_utf8_lossy()
                .into_owned();
            normalize_storage_relative_path(&p).unwrap_or_else(|_| "/".to_owned())
        })
        .unwrap_or_else(|| "/".to_owned());

    let combined_prefix = if base_path == "/" && root_path == "/" {
        "/".to_owned()
    } else if base_path == "/" {
        root_path.to_owned()
    } else if root_path == "/" {
        base_path
    } else {
        format!("{base_path}{root_path}")
    };

    if combined_prefix == "/" {
        return Some(decoded_norm);
    }
    if decoded_norm == combined_prefix {
        return Some("/".to_owned());
    }
    let prefix_slash = format!("{combined_prefix}/");
    decoded_norm
        .strip_prefix(&prefix_slash)
        .map(|rest| format!("/{rest}"))
}

/// Namespace-agnostic RFC 4918 WebDAV `PROPFIND` XML parser supporting Synology, fnOS,
/// Nextcloud, Alist, Apache, and Nginx dialects.
pub fn parse_webdav_propfind_xml(
    xml: &str,
    base_url: &str,
    root_path: &str,
    requested_dir: &str,
) -> Result<Vec<StorageEntry>, CoreError> {
    let norm_dir = normalize_storage_relative_path(requested_dir)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut entries = Vec::new();
    let mut in_response = false;
    let mut current_tag: Option<String> = None;

    let mut href = String::new();
    let mut display_name: Option<String> = None;
    let mut is_collection = false;
    let mut size_bytes: Option<u64> = None;
    let mut mime_type: Option<String> = None;
    let mut modified_at: Option<DateTime<Utc>> = None;
    let mut etag: Option<String> = None;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let local = local_xml_name_str(e.local_name().as_ref());
                if local == "response" {
                    in_response = true;
                    href.clear();
                    display_name = None;
                    is_collection = false;
                    size_bytes = None;
                    mime_type = None;
                    modified_at = None;
                    etag = None;
                } else if in_response {
                    if local == "collection" {
                        is_collection = true;
                    }
                    current_tag = Some(local);
                }
            }
            Ok(Event::Empty(e)) => {
                let local = local_xml_name_str(e.local_name().as_ref());
                if in_response && local == "collection" {
                    is_collection = true;
                }
            }
            Ok(Event::Text(t)) => {
                if in_response && let Some(ref tag) = current_tag {
                    let raw_text = t.into_inner();
                    let decoded = quick_xml::escape::unescape(&raw_text)
                        .unwrap_or(std::borrow::Cow::Borrowed(raw_text.as_ref()));
                    let text = decoded.trim();
                    if text.is_empty() {
                        buf.clear();
                        continue;
                    }
                    match tag.as_str() {
                        "href" => href.push_str(text),
                        "displayname" => display_name = Some(text.to_owned()),
                        "getcontentlength" => {
                            if let Ok(n) = text.parse::<u64>() {
                                size_bytes = Some(n);
                            }
                        }
                        "getcontenttype" => mime_type = Some(text.to_owned()),
                        "getlastmodified" => modified_at = parse_http_date(text),
                        "getetag" => etag = Some(text.trim_matches('"').to_owned()),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let local = local_xml_name_str(e.local_name().as_ref());
                if local == "response" && in_response {
                    in_response = false;
                    current_tag = None;
                    if let Some(logical) = strip_base_and_root_prefix(&href, base_url, root_path)
                        && logical != norm_dir
                    {
                        let fallback_name = logical
                            .rsplit('/')
                            .next()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&logical)
                            .to_owned();
                        let name = display_name
                            .take()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(fallback_name);
                        let kind = if is_collection || href.ends_with('/') {
                            StorageEntryKind::Folder
                        } else {
                            StorageEntryKind::File
                        };
                        entries.push(StorageEntry {
                            id: logical.clone(),
                            parent_id: Some(norm_dir.clone()),
                            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                            name,
                            kind,
                            path: Some(logical),
                            size_bytes: if kind == StorageEntryKind::Folder {
                                None
                            } else {
                                size_bytes
                            },
                            mime_type: if kind == StorageEntryKind::Folder {
                                None
                            } else {
                                mime_type.take()
                            },
                            modified_at,
                            etag: etag.take(),
                            has_thumbnail: false,
                            selectable: kind == StorageEntryKind::File,
                            read_only: false,
                            export_formats: Vec::new(),
                        });
                    }
                } else {
                    current_tag = None;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(CoreError::unavailable(
                    "webdav_xml_error",
                    format!("Failed parsing WebDAV PROPFIND XML: {e}"),
                ));
            }
            _ => {}
        }
        buf.clear();
    }

    // Folders first, then alphabetical
    entries.sort_by(|a, b| {
        let ak = matches!(a.kind, StorageEntryKind::File);
        let bk = matches!(b.kind, StorageEntryKind::File);
        ak.cmp(&bk)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

#[async_trait]
impl StorageProvider for WebDavStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities {
            multi_root: false,
            search: false,
            thumbnails: false,
            cursor_pagination: false,
            export_formats: false,
            writable: true,
            supports_move: true,
            supports_delete: true,
            scoped_directory_grant: true,
        }
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let dir = normalize_storage_relative_path(if params.parent_id.trim().is_empty() {
            "/"
        } else {
            &params.parent_id
        })?;
        let xml = self.client.propfind(&dir).await?;
        let mut entries =
            parse_webdav_propfind_xml(&xml, self.client.base_url(), self.client.root_path(), &dir)?;
        if let Some(sort_by) = params.sort_by.as_deref() {
            let desc = params
                .sort_order
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("desc"));
            entries.sort_by(|a, b| {
                let ak = matches!(a.kind, StorageEntryKind::File);
                let bk = matches!(b.kind, StorageEntryKind::File);
                let folder_ord = ak.cmp(&bk);
                if folder_ord != std::cmp::Ordering::Equal {
                    return folder_ord;
                }
                let ord = match sort_by {
                    "size" => a.size_bytes.unwrap_or(0).cmp(&b.size_bytes.unwrap_or(0)),
                    "modified_at" => a.modified_at.cmp(&b.modified_at),
                    _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                };
                if desc { ord.reverse() } else { ord }
            });
        }
        if let Some(limit) = params.limit
            && entries.len() > limit
        {
            entries.truncate(limit);
        }
        Ok(StorageListResult {
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            parent_id: dir.clone(),
            breadcrumbs: build_breadcrumbs(&dir),
            entries,
            next_cursor: None,
            has_more: false,
        })
    }

    async fn resolve_ancestors(
        &self,
        _root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        let norm = normalize_storage_relative_path(item_id)?;
        Ok(StorageAncestors {
            root_id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
            path: Some(norm),
            ancestor_folder_ids: Vec::new(),
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let norm = normalize_storage_relative_path(&params.item_id)?;
        let (stream, content_length, mime_type) = self.client.get_file_stream(&norm).await?;
        let file_name = norm
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Ok(StorageFileTransferSource::ByteStream {
            stream,
            content_length,
            mime_type,
            file_name,
        })
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let target_path = join_logical_path(&params.parent_id, &params.file_name)?;
        let size = params.bytes.len() as u64;
        self.client.put_file(&target_path, params.bytes).await?;
        Ok(StorageEntry {
            id: target_path.clone(),
            parent_id: Some(normalize_storage_relative_path(&params.parent_id)?),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: params.file_name,
            kind: StorageEntryKind::File,
            path: Some(target_path),
            size_bytes: Some(size),
            mime_type: params.mime_type,
            modified_at: Some(Utc::now()),
            etag: None,
            has_thumbnail: false,
            selectable: true,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let target_path = join_logical_path(&params.parent_id, &params.name)?;
        self.client.mkcol(&target_path).await?;
        Ok(StorageEntry {
            id: target_path.clone(),
            parent_id: Some(normalize_storage_relative_path(&params.parent_id)?),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: params.name,
            kind: StorageEntryKind::Folder,
            path: Some(target_path),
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
        let src = normalize_storage_relative_path(&params.item_id)?;
        let name = params
            .new_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| src.rsplit('/').next().map(str::to_owned))
            .ok_or_else(|| {
                CoreError::validation("storage_path_invalid", "Cannot infer item name")
            })?;
        let dst = join_logical_path(&params.target_parent_id, &name)?;
        self.client.move_item(&src, &dst, true).await?;
        Ok(StorageEntry {
            id: dst.clone(),
            parent_id: Some(normalize_storage_relative_path(&params.target_parent_id)?),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name,
            kind: StorageEntryKind::File,
            path: Some(dst),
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
        let norm = normalize_storage_relative_path(&params.item_id)?;
        self.client.delete_item(&norm).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synology_fnos_nextcloud_and_default_namespace_propfind_dialects() {
        // Dialect 1: uppercase D: (Synology / Apache) with root_path and Chinese URL encoding + .env + colon
        let xml_synology = r#"<?xml version="1.0" encoding="utf-8"?>
        <D:multistatus xmlns:D="DAV:">
          <D:response>
            <D:href>/dav/team/</D:href>
            <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat>
          </D:response>
          <D:response>
            <D:href>/dav/team/%E6%96%B9%E6%A1%88%3A2026.pdf</D:href>
            <D:propstat><D:prop>
              <D:getcontentlength>4096</D:getcontentlength>
              <D:getcontenttype>application/pdf</D:getcontenttype>
              <D:getlastmodified>Wed, 23 Dec 2026 03:00:00 GMT</D:getlastmodified>
              <D:getetag>"abc-123"</D:getetag>
            </D:prop></D:propstat>
          </D:response>
          <D:response>
            <D:href>/dav/team/.env</D:href>
            <D:propstat><D:prop>
              <D:getcontentlength>42</D:getcontentlength>
              <D:getcontenttype>text/plain</D:getcontenttype>
            </D:prop></D:propstat>
          </D:response>
          <D:response>
            <D:href>/dav/team/node_modules/</D:href>
            <D:propstat><D:prop>
              <D:resourcetype><D:collection/></D:resourcetype>
            </D:prop></D:propstat>
          </D:response>
        </D:multistatus>"#;

        let items =
            parse_webdav_propfind_xml(xml_synology, "http://192.168.1.50:5005/dav", "/team", "/")
                .unwrap();
        assert_eq!(items.len(), 3);
        // Folder sorted first
        assert_eq!(items[0].name, "node_modules");
        assert_eq!(items[0].kind, StorageEntryKind::Folder);
        assert!(!items[0].selectable);
        assert_eq!(items[0].path.as_deref(), Some("/node_modules"));

        assert_eq!(items[1].name, ".env");
        assert_eq!(items[1].kind, StorageEntryKind::File);
        assert_eq!(items[1].size_bytes, Some(42));

        assert_eq!(items[2].name, "方案:2026.pdf");
        assert_eq!(items[2].size_bytes, Some(4096));
        assert_eq!(items[2].mime_type.as_deref(), Some("application/pdf"));
        assert!(items[2].modified_at.is_some());

        // Dialect 2: lowercase d: (Nextcloud / fnOS / Alist) with default namespace
        let xml_default = r#"<?xml version="1.0"?>
        <multistatus xmlns="DAV:">
          <response><href>/sub/</href><propstat><prop><resourcetype><collection/></resourcetype></prop></propstat></response>
          <response><href>/sub/notes.md</href><propstat><prop><displayname>notes.md</displayname><getcontentlength>12</getcontentlength></prop></propstat></response>
        </multistatus>"#;
        let items2 =
            parse_webdav_propfind_xml(xml_default, "https://nas.example.com", "/", "/sub").unwrap();
        assert_eq!(items2.len(), 1);
        assert_eq!(items2[0].id, "/sub/notes.md");
        assert_eq!(items2[0].name, "notes.md");
    }
}

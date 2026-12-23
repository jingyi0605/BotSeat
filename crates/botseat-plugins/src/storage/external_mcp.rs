//! Adapter bridging any third-party HTTP or Stdio MCP plugin that declares `ConnectorStorageDef`
//! onto the unified `StorageProvider` trait (`Spec 017` §3.3.1).

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::CoreError;
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, StorageAncestors, StorageCapabilities, StorageEntry,
    StorageListResult, StorageRoot, StorageSearchResult,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::manifest::ConnectorStorageDef;
use crate::mcp_client::{McpCallResult, McpTransport};
use crate::storage::{
    MAX_STORAGE_INLINE_BYTES, MAX_STORAGE_THUMBNAIL_BYTES, StorageDeleteParams, StorageFetchParams,
    StorageFileTransferSource, StorageListParams, StorageMkdirParams, StorageMoveParams,
    StorageProvider, StorageSearchParams, StorageThumbnailSource, StorageWriteParams,
};
use crate::url_guard::validate_ssrf_safe_url;

/// Wraps an `McpTransport` (HTTP or Stdio) and translates `StorageProvider` calls
/// into standardized JSON-RPC `tools/call` invocations declared in `ConnectorStorageDef`.
pub struct ExternalMcpStorageAdapter<T: McpTransport> {
    transport: Arc<T>,
    def: ConnectorStorageDef,
    allow_private_download_url: bool,
}

impl<T: McpTransport> ExternalMcpStorageAdapter<T> {
    pub fn new(
        transport: Arc<T>,
        def: ConnectorStorageDef,
        allow_private_download_url: bool,
    ) -> Self {
        Self {
            transport,
            def,
            allow_private_download_url,
        }
    }

    async fn invoke_json<R: DeserializeOwned>(
        &self,
        tool_name: &str,
        args: Value,
    ) -> Result<R, CoreError> {
        let res = self
            .transport
            .call_tool(tool_name, args)
            .await
            .map_err(|e| e.to_core_error())?;
        let payload = extract_mcp_json_payload(&res, tool_name)?;
        serde_json::from_value(payload).map_err(|e| {
            CoreError::unavailable(
                "storage_protocol_error",
                format!("Invalid storage MCP response from tool '{tool_name}': {e}"),
            )
        })
    }

    async fn invoke_raw(&self, tool_name: &str, args: Value) -> Result<Value, CoreError> {
        let res = self
            .transport
            .call_tool(tool_name, args)
            .await
            .map_err(|e| e.to_core_error())?;
        extract_mcp_json_payload(&res, tool_name)
    }
}

/// Extract structured JSON payload from `McpCallResult`:
/// 1. Check `is_error` and map known storage error codes (`storage_auth_expired`, `storage_item_not_found`, `asset_too_large`, etc.);
/// 2. Prefer `raw.structuredContent` when present;
/// 3. Otherwise parse `content[0].text` (or `content` object directly).
pub fn extract_mcp_json_payload(res: &McpCallResult, tool_name: &str) -> Result<Value, CoreError> {
    let candidate = res
        .raw
        .get("structuredContent")
        .filter(|v| v.is_object())
        .cloned()
        .or_else(|| {
            if res.content.is_object() {
                return Some(res.content.clone());
            }
            if let Some(arr) = res.content.as_array() {
                for item in arr {
                    if let Some(text) = item.get("text").and_then(Value::as_str)
                        && let Ok(parsed) = serde_json::from_str::<Value>(text.trim())
                    {
                        return Some(parsed);
                    }
                }
            }
            if let Some(text) = res.content.as_str()
                && let Ok(parsed) = serde_json::from_str::<Value>(text.trim())
            {
                return Some(parsed);
            }
            None
        });

    if res.is_error {
        let code = candidate
            .as_ref()
            .and_then(|v| v.get("code").or_else(|| v.get("errorCode")))
            .and_then(Value::as_str)
            .unwrap_or("storage_upstream_error");
        let message = candidate
            .as_ref()
            .and_then(|v| v.get("message").or_else(|| v.get("error")))
            .and_then(Value::as_str)
            .unwrap_or("External storage plugin returned an error");
        return Err(map_storage_error_code(code, message));
    }

    candidate.ok_or_else(|| {
        CoreError::unavailable(
            "storage_protocol_error",
            format!("Storage MCP tool '{tool_name}' returned non-JSON content"),
        )
    })
}

fn map_storage_error_code(code: &str, message: &str) -> CoreError {
    match code {
        "storage_item_not_found" | "not_found" => {
            CoreError::not_found("storage_item_not_found", message)
        }
        "storage_path_invalid" | "invalid_path" => {
            CoreError::validation("storage_path_invalid", message)
        }
        "storage_access_denied" | "forbidden" => {
            CoreError::forbidden("storage_access_denied", message)
        }
        "storage_conflict" | "conflict" => CoreError::conflict("storage_conflict", message),
        "asset_too_large" | "file_too_large" => CoreError::validation("asset_too_large", message),
        "storage_auth_expired" | "auth_expired" | "unauthorized" => {
            CoreError::unauthorized("storage_auth_expired", message)
        }
        _ => CoreError::unavailable("storage_upstream_error", message),
    }
}

fn parse_string_headers(val: Option<&Value>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(obj) = val.and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_owned());
            }
        }
    }
    map
}

#[async_trait]
impl<T: McpTransport + 'static> StorageProvider for ExternalMcpStorageAdapter<T> {
    fn capabilities(&self) -> StorageCapabilities {
        self.def.effective_capabilities()
    }

    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        let Some(ref tool) = self.def.list_roots_tool else {
            return Ok(vec![StorageRoot {
                id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
                name: "Root".to_owned(),
                kind: "drive".to_owned(),
                read_only: false,
                quota_bytes: None,
                used_bytes: None,
            }]);
        };
        #[derive(serde::Deserialize)]
        struct RootsEnvelope {
            roots: Vec<StorageRoot>,
        }
        let env: RootsEnvelope = self.invoke_json(tool, json!({})).await?;
        Ok(env.roots)
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let args = json!({
            "rootId": params.root_id,
            "parentId": params.parent_id,
            "cursor": params.cursor,
            "limit": params.limit,
            "sortBy": params.sort_by,
            "sortOrder": params.sort_order,
        });
        self.invoke_json(&self.def.list_entries_tool, args).await
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let Some(ref tool) = self.def.search_tool else {
            return Err(CoreError::validation(
                "storage_search_unsupported",
                "Storage plugin does not declare searchTool",
            ));
        };
        let args = json!({
            "query": params.query,
            "rootId": params.root_id,
            "cursor": params.cursor,
            "limit": params.limit,
        });
        self.invoke_json(tool, args).await
    }

    async fn get_thumbnail(
        &self,
        root_id: Option<&str>,
        item_id: &str,
        size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        let Some(ref tool) = self.def.thumbnail_tool else {
            return Err(CoreError::not_found(
                "storage_thumbnail_unsupported",
                "Storage plugin does not declare thumbnailTool",
            ));
        };
        let payload = self
            .invoke_raw(
                tool,
                json!({ "rootId": root_id, "itemId": item_id, "size": size }),
            )
            .await?;

        if let Some(url) = payload.get("downloadUrl").and_then(Value::as_str) {
            validate_ssrf_safe_url(url, self.allow_private_download_url)?;
            return Ok(StorageThumbnailSource::DownloadUrl {
                url: url.to_owned(),
                headers: parse_string_headers(payload.get("headers")),
                mime_type: payload
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }

        if let Some(b64) = payload.get("contentBase64").and_then(Value::as_str) {
            let max_b64 = (MAX_STORAGE_THUMBNAIL_BYTES * 4).div_ceil(3) + 64;
            if b64.len() > max_b64 {
                return Err(CoreError::validation(
                    "asset_too_large",
                    "Thumbnail exceeds maximum 512 KiB limit",
                ));
            }
            let bytes = STANDARD.decode(b64.trim()).map_err(|_| {
                CoreError::unavailable("storage_protocol_error", "Invalid thumbnail base64")
            })?;
            if bytes.len() > MAX_STORAGE_THUMBNAIL_BYTES {
                return Err(CoreError::validation(
                    "asset_too_large",
                    "Thumbnail exceeds maximum 512 KiB limit",
                ));
            }
            let mime = payload
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("image/png")
                .to_owned();
            return Ok(StorageThumbnailSource::InlineBytes {
                bytes,
                mime_type: mime,
            });
        }

        Err(CoreError::unavailable(
            "storage_protocol_error",
            "Thumbnail response must supply either downloadUrl or contentBase64",
        ))
    }

    async fn resolve_ancestors(
        &self,
        root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        let Some(ref tool) = self.def.resolve_ancestors_tool else {
            return Err(CoreError::validation(
                "storage_ancestors_unsupported",
                "Storage plugin does not declare resolveAncestorsTool",
            ));
        };
        self.invoke_json(tool, json!({ "rootId": root_id, "itemId": item_id }))
            .await
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let payload = self
            .invoke_raw(
                &self.def.fetch_file_tool,
                json!({
                    "rootId": params.root_id,
                    "itemId": params.item_id,
                    "exportMimeType": params.export_mime_type,
                    "maxBytes": params.max_bytes,
                }),
            )
            .await?;

        let mime_type = payload
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let file_name = payload
            .get("fileName")
            .and_then(Value::as_str)
            .map(str::to_owned);

        if let Some(url) = payload.get("downloadUrl").and_then(Value::as_str) {
            validate_ssrf_safe_url(url, self.allow_private_download_url)?;
            let content_length = payload.get("contentLength").and_then(Value::as_u64);
            if let Some(len) = content_length
                && len > params.max_bytes
            {
                return Err(CoreError::validation(
                    "asset_too_large",
                    format!(
                        "Remote file size {len} exceeds maximum allowed {}",
                        params.max_bytes
                    ),
                ));
            }
            return Ok(StorageFileTransferSource::DownloadUrl {
                url: url.to_owned(),
                headers: parse_string_headers(payload.get("headers")),
                content_length,
                mime_type,
                file_name,
            });
        }

        if let Some(b64) = payload.get("contentBase64").and_then(Value::as_str) {
            let trimmed = b64.trim();
            let max_inline = (params.max_bytes as usize).min(MAX_STORAGE_INLINE_BYTES);
            let max_b64_chars = (max_inline * 4).div_ceil(3) + 64;
            if trimmed.len() > max_b64_chars {
                return Err(CoreError::validation(
                    "asset_too_large",
                    format!(
                        "Inline Base64 storage response exceeds {} byte limit; return downloadUrl instead",
                        MAX_STORAGE_INLINE_BYTES
                    ),
                ));
            }
            let bytes = STANDARD.decode(trimmed).map_err(|_| {
                CoreError::unavailable("storage_protocol_error", "Invalid contentBase64 payload")
            })?;
            if bytes.len() > max_inline {
                return Err(CoreError::validation(
                    "asset_too_large",
                    format!("Decoded inline file exceeds {} byte limit", max_inline),
                ));
            }
            return Ok(StorageFileTransferSource::InlineBytes {
                bytes,
                mime_type,
                file_name,
            });
        }

        Err(CoreError::unavailable(
            "storage_protocol_error",
            "fetchFileTool response must return either downloadUrl or contentBase64",
        ))
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let Some(ref tool) = self.def.upload_file_tool else {
            return Err(CoreError::forbidden(
                "storage_write_unsupported",
                "Storage plugin does not declare uploadFileTool",
            ));
        };
        let mut args = json!({
            "rootId": params.root_id,
            "parentId": params.parent_id,
            "fileName": params.file_name,
            "mimeType": params.mime_type,
            "overwrite": params.overwrite,
        });
        if let Some(src_url) = params.source_url {
            args["sourceUrl"] = json!(src_url);
        } else {
            if params.bytes.len() > MAX_STORAGE_INLINE_BYTES {
                return Err(CoreError::validation(
                    "asset_too_large",
                    format!(
                        "Inline upload exceeds {} byte limit without sourceUrl",
                        MAX_STORAGE_INLINE_BYTES
                    ),
                ));
            }
            args["contentBase64"] = json!(STANDARD.encode(&params.bytes));
        }

        #[derive(serde::Deserialize)]
        struct EntryEnvelope {
            entry: StorageEntry,
        }
        let env: EntryEnvelope = self.invoke_json(tool, args).await?;
        Ok(env.entry)
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let Some(ref tool) = self.def.mkdir_tool else {
            return Err(CoreError::forbidden(
                "storage_write_unsupported",
                "Storage plugin does not declare mkdirTool",
            ));
        };
        #[derive(serde::Deserialize)]
        struct EntryEnvelope {
            entry: StorageEntry,
        }
        let env: EntryEnvelope = self
            .invoke_json(
                tool,
                json!({
                    "rootId": params.root_id,
                    "parentId": params.parent_id,
                    "name": params.name,
                }),
            )
            .await?;
        Ok(env.entry)
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let Some(ref tool) = self.def.move_tool else {
            return Err(CoreError::forbidden(
                "storage_move_unsupported",
                "Storage plugin does not declare moveTool",
            ));
        };
        #[derive(serde::Deserialize)]
        struct EntryEnvelope {
            entry: StorageEntry,
        }
        let env: EntryEnvelope = self
            .invoke_json(
                tool,
                json!({
                    "rootId": params.root_id,
                    "itemId": params.item_id,
                    "targetRootId": params.target_root_id,
                    "targetParentId": params.target_parent_id,
                    "newName": params.new_name,
                }),
            )
            .await?;
        Ok(env.entry)
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let Some(ref tool) = self.def.delete_tool else {
            return Err(CoreError::forbidden(
                "storage_delete_unsupported",
                "Storage plugin does not declare deleteTool",
            ));
        };
        let _ = self
            .invoke_raw(
                tool,
                json!({
                    "rootId": params.root_id,
                    "itemId": params.item_id,
                }),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_gate::DiscoveredMcpTool;
    use crate::mcp_client::{McpClientError, McpInitializeResult};
    use botseat_core::storage::{StorageEntryKind, StorageProviderKind};

    struct MockMcpTransport;

    #[async_trait]
    impl McpTransport for MockMcpTransport {
        async fn initialize(&self) -> Result<McpInitializeResult, McpClientError> {
            Ok(McpInitializeResult {
                protocol_version: "2025-03-26".to_owned(),
                server_name: Some("mock-drive".to_owned()),
                server_version: Some("1.0".to_owned()),
                capabilities: json!({}),
            })
        }

        async fn list_tools(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
            Ok(Vec::new())
        }

        async fn call_tool(
            &self,
            tool_name: &str,
            args: Value,
        ) -> Result<McpCallResult, McpClientError> {
            match tool_name {
                "st_roots" => Ok(McpCallResult {
                    content: json!([{"type": "text", "text": json!({
                        "roots": [{"id": "drive-1", "name": "My Drive", "kind": "drive", "readOnly": false}]
                    }).to_string()}]),
                    is_error: false,
                    raw: json!({}),
                }),
                "st_list" => Ok(McpCallResult {
                    content: json!([]),
                    is_error: false,
                    raw: json!({
                        "structuredContent": {
                            "rootId": "drive-1",
                            "parentId": "root",
                            "breadcrumbs": [{"id": "root", "name": "My Drive"}],
                            "entries": [{
                                "id": "file-1",
                                "rootId": "drive-1",
                                "name": "hello.txt",
                                "kind": "file",
                                "sizeBytes": 5,
                                "mimeType": "text/plain",
                                "hasThumbnail": false,
                                "selectable": true,
                                "readOnly": false
                            }],
                            "hasMore": false
                        }
                    }),
                }),
                "st_ancestors" => Ok(McpCallResult {
                    content: json!([]),
                    is_error: false,
                    raw: json!({
                        "structuredContent": {
                            "rootId": "drive-1",
                            "path": "/Projects/hello.txt",
                            "ancestorFolderIds": ["root", "folder-p"]
                        }
                    }),
                }),
                "st_fetch" => {
                    let id = args.get("itemId").and_then(Value::as_str).unwrap_or("");
                    if id == "inline-ok" {
                        Ok(McpCallResult {
                            content: json!([]),
                            is_error: false,
                            raw: json!({
                                "structuredContent": {
                                    "contentBase64": STANDARD.encode(b"hello"),
                                    "mimeType": "text/plain",
                                    "fileName": "hello.txt"
                                }
                            }),
                        })
                    } else if id == "ssrf-bad" {
                        Ok(McpCallResult {
                            content: json!([]),
                            is_error: false,
                            raw: json!({
                                "structuredContent": {
                                    "downloadUrl": "http://169.254.169.254/latest/meta-data"
                                }
                            }),
                        })
                    } else if id == "oversize-b64" {
                        let big = vec![b'a'; MAX_STORAGE_INLINE_BYTES + 16];
                        Ok(McpCallResult {
                            content: json!([]),
                            is_error: false,
                            raw: json!({
                                "structuredContent": {
                                    "contentBase64": STANDARD.encode(big)
                                }
                            }),
                        })
                    } else {
                        Ok(McpCallResult {
                            content: json!([{"type": "text", "text": json!({
                                "code": "storage_auth_expired",
                                "message": "Token expired"
                            }).to_string()}]),
                            is_error: true,
                            raw: json!({}),
                        })
                    }
                }
                "st_upload" => Ok(McpCallResult {
                    content: json!([]),
                    is_error: false,
                    raw: json!({
                        "structuredContent": {
                            "entry": {
                                "id": "file-new",
                                "name": args["fileName"],
                                "kind": "file",
                                "selectable": true,
                                "readOnly": false
                            }
                        }
                    }),
                }),
                "st_delete" => Ok(McpCallResult {
                    content: json!([]),
                    is_error: false,
                    raw: json!({ "structuredContent": { "deleted": true } }),
                }),
                _ => Err(McpClientError::MethodNotFound(tool_name.to_owned())),
            }
        }
    }

    fn sample_def() -> ConnectorStorageDef {
        ConnectorStorageDef {
            provider_kind: StorageProviderKind::Custom,
            list_roots_tool: Some("st_roots".to_owned()),
            list_entries_tool: "st_list".to_owned(),
            fetch_file_tool: "st_fetch".to_owned(),
            search_tool: None,
            thumbnail_tool: None,
            resolve_ancestors_tool: Some("st_ancestors".to_owned()),
            upload_file_tool: Some("st_upload".to_owned()),
            mkdir_tool: None,
            move_tool: None,
            delete_tool: Some("st_delete".to_owned()),
            capabilities: StorageCapabilities::default(),
        }
    }

    #[tokio::test]
    async fn external_mcp_adapter_supports_browse_ancestors_fetch_write_delete_and_guards() {
        let adapter =
            ExternalMcpStorageAdapter::new(Arc::new(MockMcpTransport), sample_def(), false);
        assert!(adapter.capabilities().multi_root);
        assert!(adapter.capabilities().writable);
        assert!(adapter.capabilities().supports_delete);
        assert!(adapter.capabilities().scoped_directory_grant);

        let roots = adapter.list_roots().await.unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].id, "drive-1");

        let list = adapter
            .list_entries(StorageListParams {
                root_id: Some("drive-1".to_owned()),
                parent_id: "root".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.entries[0].kind, StorageEntryKind::File);

        let anc = adapter
            .resolve_ancestors(Some("drive-1"), "file-1")
            .await
            .unwrap();
        assert_eq!(anc.ancestor_folder_ids, vec!["root", "folder-p"]);

        let inline = adapter
            .fetch_file(StorageFetchParams {
                item_id: "inline-ok".to_owned(),
                max_bytes: 1024 * 1024,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            matches!(inline, StorageFileTransferSource::InlineBytes { bytes, .. } if bytes == b"hello")
        );

        // SSRF metadata endpoint blocked
        let ssrf = adapter
            .fetch_file(StorageFetchParams {
                item_id: "ssrf-bad".to_owned(),
                max_bytes: 1024 * 1024,
                ..Default::default()
            })
            .await;
        assert!(ssrf.is_err());

        // > 4 MiB Base64 rejected
        let big = adapter
            .fetch_file(StorageFetchParams {
                item_id: "oversize-b64".to_owned(),
                max_bytes: 25 * 1024 * 1024,
                ..Default::default()
            })
            .await;
        assert!(big.is_err());

        // Error code mapped cleanly
        let auth_err = adapter
            .fetch_file(StorageFetchParams {
                item_id: "expired".to_owned(),
                max_bytes: 1024,
                ..Default::default()
            })
            .await;
        assert_eq!(auth_err.err().unwrap().code(), "storage_auth_expired");

        let uploaded = adapter
            .write_file(StorageWriteParams {
                root_id: Some("drive-1".to_owned()),
                parent_id: "root".to_owned(),
                file_name: "new.md".to_owned(),
                mime_type: Some("text/markdown".to_owned()),
                overwrite: false,
                bytes: b"# hi".to_vec(),
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(uploaded.id, "file-new");

        adapter
            .delete_item(StorageDeleteParams {
                root_id: Some("drive-1".to_owned()),
                item_id: "file-new".to_owned(),
            })
            .await
            .unwrap();
    }
}

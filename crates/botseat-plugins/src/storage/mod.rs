//! Standardized storage plugin host API (`Spec 017`):
//! - `StorageProvider` async trait implemented by both built-in Rust connectors and
//!   third-party HTTP/Stdio MCP plugins (`ExternalMcpStorageAdapter`);
//! - `StorageFileTransferSource` supporting zero-copy byte streams, SSRF-validated
//!   short-lived download URLs, and strictly bounded <= 4 MiB Base64 fallback.

pub mod alist;
pub mod aliyun_drive;
pub mod baidu_netdisk;
pub mod box_drive;
pub mod dropbox;
pub mod external_mcp;
pub mod fnos;
pub mod google_drive;
pub mod mounted;
pub mod nextcloud;
pub mod nfs;
pub mod onedrive;
pub mod s3;
pub mod smb;
pub mod synology;
pub mod webdav;

use std::collections::BTreeMap;
use std::pin::Pin;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, StorageAncestors, StorageCapabilities, StorageEntry,
    StorageListResult, StorageRoot, StorageSearchResult,
};
use bytes::Bytes;
use futures_util::Stream;
use serde::{Deserialize, Serialize};

pub use alist::AlistStorageProvider;
pub use aliyun_drive::AliyunDriveStorageProvider;
pub use baidu_netdisk::BaiduNetdiskStorageProvider;
pub use box_drive::BoxStorageProvider;
pub use dropbox::DropboxStorageProvider;
pub use external_mcp::ExternalMcpStorageAdapter;
pub use fnos::FnosStorageProvider;
pub use google_drive::GoogleDriveStorageProvider;
pub use mounted::{MountedDirStorageProvider, MountedRootSpec};
pub use nextcloud::NextcloudStorageProvider;
pub use nfs::{NfsStorageProvider, NfsV3Config};
pub use onedrive::OneDriveStorageProvider;
pub use s3::{S3ClientConfig, S3StorageProvider};
pub use smb::{Smb2ClientConfig, SmbStorageProvider};
pub use synology::SynologyStorageProvider;
pub use webdav::WebDavStorageProvider;

/// Hard raw-byte cap for inline Base64 fallback payloads over JSON-RPC (4 MiB).
pub const MAX_STORAGE_INLINE_BYTES: usize = 4 * 1024 * 1024;
/// Hard raw-byte cap for thumbnail payloads (512 KiB).
pub const MAX_STORAGE_THUMBNAIL_BYTES: usize = 512 * 1024;

/// Streaming async chunk reader returned by built-in Rust storage providers.
pub type StorageByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, CoreError>> + Send>>;

/// Carrier for fetching a file from a storage provider without buffering large files in memory.
pub enum StorageFileTransferSource {
    /// Built-in Rust providers yield a direct streaming byte source.
    ByteStream {
        stream: StorageByteStream,
        content_length: Option<u64>,
        mime_type: Option<String>,
        file_name: Option<String>,
    },
    /// External MCP providers return a short-lived download URL (validated via `url_guard`).
    /// Never logged, audited, or returned to models.
    DownloadUrl {
        url: String,
        headers: BTreeMap<String, String>,
        content_length: Option<u64>,
        mime_type: Option<String>,
        file_name: Option<String>,
    },
    /// Small-file fallback strictly capped at `MAX_STORAGE_INLINE_BYTES` (4 MiB).
    InlineBytes {
        bytes: Vec<u8>,
        mime_type: Option<String>,
        file_name: Option<String>,
    },
}

/// Thumbnail carrier returned by a storage provider.
pub enum StorageThumbnailSource {
    InlineBytes {
        bytes: Vec<u8>,
        mime_type: String,
    },
    DownloadUrl {
        url: String,
        headers: BTreeMap<String, String>,
        mime_type: Option<String>,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageListParams {
    pub root_id: Option<String>,
    pub parent_id: String,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageSearchParams {
    pub query: String,
    pub root_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageFetchParams {
    pub root_id: Option<String>,
    pub item_id: String,
    pub export_mime_type: Option<String>,
    pub max_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct StorageWriteParams {
    pub root_id: Option<String>,
    pub parent_id: String,
    pub file_name: String,
    pub mime_type: Option<String>,
    pub overwrite: bool,
    pub bytes: Vec<u8>,
    pub source_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageMkdirParams {
    pub root_id: Option<String>,
    pub parent_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageMoveParams {
    pub root_id: Option<String>,
    pub item_id: String,
    pub target_root_id: Option<String>,
    pub target_parent_id: String,
    pub new_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageDeleteParams {
    pub root_id: Option<String>,
    pub item_id: String,
}

/// Unified async storage backend implemented by all built-in NAS/cloud-drive connectors
/// and by `ExternalMcpStorageAdapter` for third-party MCP storage plugins.
#[async_trait]
pub trait StorageProvider: Send + Sync {
    fn capabilities(&self) -> StorageCapabilities;

    /// List available drives / shares / export roots. Single-root providers default to `"root"`.
    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        Ok(vec![StorageRoot {
            id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
            name: "Root".to_owned(),
            kind: "drive".to_owned(),
            read_only: false,
            quota_bytes: None,
            used_bytes: None,
        }])
    }

    async fn list_entries(&self, params: StorageListParams)
    -> Result<StorageListResult, CoreError>;

    async fn search(&self, _params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        Err(CoreError::validation(
            "storage_search_unsupported",
            "This storage provider does not support server-side search",
        ))
    }

    async fn get_thumbnail(
        &self,
        _root_id: Option<&str>,
        _item_id: &str,
        _size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        Err(CoreError::not_found(
            "storage_thumbnail_unsupported",
            "This storage provider does not support thumbnails",
        ))
    }

    /// Resolve authoritative root and ancestor folder IDs / normalized path for directory scope checks.
    /// Only invoked when a bot grant has non-empty `allowed_scopes`.
    async fn resolve_ancestors(
        &self,
        _root_id: Option<&str>,
        _item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        Err(CoreError::validation(
            "storage_ancestors_unsupported",
            "This storage provider cannot resolve item ancestors for scoped directory grants",
        ))
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError>;

    async fn write_file(&self, _params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        Err(CoreError::forbidden(
            "storage_write_unsupported",
            "This storage provider does not support uploading or writing files",
        ))
    }

    async fn mkdir(&self, _params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        Err(CoreError::forbidden(
            "storage_write_unsupported",
            "This storage provider does not support creating directories",
        ))
    }

    async fn move_item(&self, _params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        Err(CoreError::forbidden(
            "storage_move_unsupported",
            "This storage provider does not support moving items",
        ))
    }

    async fn delete_item(&self, _params: StorageDeleteParams) -> Result<(), CoreError> {
        Err(CoreError::forbidden(
            "storage_delete_unsupported",
            "This storage provider does not support deleting items",
        ))
    }
}

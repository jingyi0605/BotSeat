//! Portable Archive v1 manifest and integrity digest schemas.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::ArchiveSourceKind;

/// Per-table JSONL file integrity digest inside a Portable Archive v1 bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JsonlFileDigest {
    pub table: String,
    pub path: String,
    pub sha256: String,
    pub record_count: u64,
}

/// Content-addressed binary asset digest inside a Portable Archive v1 bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AssetDigest {
    pub sha256: String,
    pub byte_size: u64,
}

/// Companion volume entry (Layer 2 optional carry-over volumes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompanionVolume {
    pub name: String,
    pub container_path: String,
    pub layer: u8,
    pub sha256: Option<String>,
}

/// Top-level `manifest.json` describing a Portable Archive v1 snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PortableArchiveManifest {
    pub schema_version: u32,
    pub exported_at: DateTime<Utc>,
    pub source_kind: ArchiveSourceKind,
    pub snapshot_txid: String,
    pub encryption_key_fingerprint: String,
    pub jsonl_files: Vec<JsonlFileDigest>,
    pub assets: Vec<AssetDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_digest: Option<String>,
    #[serde(default)]
    pub companion_volumes: Vec<CompanionVolume>,
}

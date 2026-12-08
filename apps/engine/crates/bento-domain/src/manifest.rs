//! Port of `bento/domain/manifest.py`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

crate::str_enum! {
    pub enum ManifestEventType {
        AssetCreated = "asset_created",
        AssetUpdated = "asset_updated",
        AssetDeleted = "asset_deleted",
        FolderCreated = "folder_created",
        FolderMoved = "folder_moved",
        BlobStored = "blob_stored",
        ThumbnailCreated = "thumbnail_created",
        OcrIndexed = "ocr_indexed",
        EmbeddingIndexed = "embedding_indexed",
    }
}

crate::str_enum! {
    pub enum ManifestEntityType {
        Asset = "asset",
        Folder = "folder",
        Blob = "blob",
        Job = "job",
        Settings = "settings",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestEvent {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: ManifestEventType,
    pub entity_type: ManifestEntityType,
    pub entity_id: String,
    pub payload: Map<String, Value>,
    pub created_at: DateTime<Utc>,
}

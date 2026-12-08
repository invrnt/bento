//! Port of `bento/domain/asset_sources.py`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::media_buckets::BucketKind;

crate::str_enum! {
    pub enum AssetSourceKind {
        PhoneFolder = "phone_folder",
        FolderBackup = "folder_backup",
        Upload = "upload",
        Share = "share",
        Telegram = "telegram",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetSource {
    pub asset_id: String,
    pub device_id: String,
    pub kind: AssetSourceKind,
    pub label: Option<String>,
    pub bucket_kind: Option<BucketKind>,
    pub added_at: DateTime<Utc>,
}

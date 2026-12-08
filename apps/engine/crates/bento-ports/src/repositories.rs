//! Port of `bento/ports/repositories.py`. Owner: see docs/architecture/rust-migration.md.

use std::collections::HashSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::asset_sources::AssetSource;
use bento_domain::assets::{Asset, AssetMode};
use bento_domain::drive::{DriveItem, DriveSort, Folder, PinnedFolder, SortOrder};
use bento_domain::errors::DomainError;
use bento_domain::photos::{Album, MemoryDay, TimelineFilterSpec, TimelineGroup, TimelineMonth};

#[async_trait]
pub trait AssetRepositoryPort: Send + Sync {
    async fn next_id(&self) -> Result<String, DomainError>;

    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError>;

    async fn get_by_sha256(&self, sha256: &str) -> Result<Option<Asset>, DomainError>;

    async fn add(&self, asset: &Asset) -> Result<(), DomainError>;

    async fn save(&self, asset: &Asset) -> Result<(), DomainError>;

    /// Includes trashed assets; prefers a live one.
    async fn get_by_sha256_any(&self, sha256: &str) -> Result<Option<Asset>, DomainError>;

    async fn names_in_folder(&self, folder_id: Option<&str>) -> Result<HashSet<String>, DomainError>;

    /// Order `taken_local DESC, id DESC`; cursor `k.<b64 json [taken_local, id]>`. Returns `(groups, next_cursor)`.
    async fn list_photos_timeline(
        &self,
        filter: &TimelineFilterSpec,
        cursor: Option<&str>,
        limit: i64,
    ) -> Result<(Vec<TimelineGroup>, Option<String>), DomainError>;

    async fn photos_month_index(&self, filter: &TimelineFilterSpec) -> Result<Vec<TimelineMonth>, DomainError>;

    /// `taken_local` in `[local_from, local_to)`, newest first.
    async fn photo_ids_in_range(
        &self,
        filter: &TimelineFilterSpec,
        local_from: Option<&str>,
        local_to: Option<&str>,
        limit: i64,
    ) -> Result<Vec<String>, DomainError>;

    /// `month_day` is `MM-DD`. Python default: `limit_years = 10`.
    async fn on_this_day(
        &self,
        month_day: &str,
        before_year: i64,
        limit_years: i64,
    ) -> Result<Vec<MemoryDay>, DomainError>;
}

#[async_trait]
pub trait AssetSourceRepositoryPort: Send + Sync {
    /// Idempotent upsert on `(asset_id, device_id, kind, label)`.
    async fn add(&self, source: &AssetSource) -> Result<(), DomainError>;

    async fn for_asset(&self, asset_id: &str) -> Result<Vec<AssetSource>, DomainError>;

    /// D4: the edited version inherits every source row of the old asset.
    async fn copy(&self, from_asset_id: &str, to_asset_id: &str) -> Result<(), DomainError>;
}

/// Keyword arguments of `FolderRepositoryPort::list_items` (Python defaults: no cursor, 50, default sort/order).
#[derive(Debug, Clone, PartialEq)]
pub struct ListItemsOptions {
    pub cursor: Option<String>,
    pub limit: i64,
    pub sort: Option<DriveSort>,
    pub order: Option<SortOrder>,
}

impl Default for ListItemsOptions {
    fn default() -> Self {
        Self {
            cursor: None,
            limit: 50,
            sort: None,
            order: None,
        }
    }
}

#[async_trait]
pub trait FolderRepositoryPort: Send + Sync {
    async fn next_id(&self) -> Result<String, DomainError>;

    async fn get(&self, folder_id: &str) -> Result<Option<Folder>, DomainError>;

    async fn add(&self, folder: &Folder) -> Result<(), DomainError>;

    async fn save(&self, folder: &Folder) -> Result<(), DomainError>;

    async fn descendant_ids(&self, folder_id: &str) -> Result<HashSet<String>, DomainError>;

    /// `folder_id = None` is the Drive root. Returns `(items, next_cursor)`.
    async fn list_items(
        &self,
        folder_id: Option<&str>,
        options: ListItemsOptions,
    ) -> Result<(Vec<DriveItem>, Option<String>), DomainError>;
}

/// Folder access for pins and quick access (`application/drive_quick_access.rs`).
#[async_trait]
pub trait PinnedFolderRepositoryPort: Send + Sync {
    /// Live folders only.
    async fn get(&self, folder_id: &str) -> Result<Option<Folder>, DomainError>;

    async fn save(&self, folder: &Folder) -> Result<(), DomainError>;

    async fn max_pin_position(&self) -> Result<Option<f64>, DomainError>;

    /// Live pinned folders ordered by `pin_position`.
    async fn list_pinned(&self) -> Result<Vec<PinnedFolder>, DomainError>;
}

#[async_trait]
pub trait RecentAssetsPort: Send + Sync {
    /// Live assets of `mode`, `updated_at` descending. Python default: `favorite_only = false`.
    async fn list_recent(&self, mode: AssetMode, limit: i64, favorite_only: bool) -> Result<Vec<Asset>, DomainError>;
}

#[async_trait]
pub trait AlbumRepositoryPort: Send + Sync {
    async fn next_id(&self) -> Result<String, DomainError>;

    async fn get(&self, album_id: &str) -> Result<Option<Album>, DomainError>;

    async fn add(&self, album: &Album) -> Result<(), DomainError>;

    async fn save(&self, album: &Album) -> Result<(), DomainError>;

    /// Returns `(albums, next_cursor)`. Python defaults: `cursor = None`, `limit = 50`.
    async fn list(&self, cursor: Option<&str>, limit: i64) -> Result<(Vec<Album>, Option<String>), DomainError>;
}

pub trait ClockPort: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

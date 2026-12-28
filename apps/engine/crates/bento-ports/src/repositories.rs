use std::collections::{BTreeSet, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::asset_sources::AssetSource;
use bento_domain::assets::{Asset, AssetMode, ProcessingState};
use bento_domain::drive::{DriveItem, DriveSort, Folder, PinnedFolder, SortOrder};
use bento_domain::errors::DomainError;
use bento_domain::photos::{Album, MemoryDay, TimelineFilterSpec, TimelineGroup, TimelineMonth};
use bento_domain::spaces::SpaceScope;

/// What `AssetRepositoryPort::replace_with_edit` did.
#[derive(Debug, Clone, PartialEq)]
pub struct EditReplacement {
    /// The new asset as stored after the replacement.
    pub asset: Asset,
    /// Whether the old asset went to the trash now (it was live until then).
    pub trashed_old: bool,
}

#[async_trait]
pub trait AssetRepositoryPort: Send + Sync {
    async fn next_id(&self) -> Result<String, DomainError>;

    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError>;

    async fn get_by_sha256(&self, sha256: &str) -> Result<Option<Asset>, DomainError>;

    async fn add(&self, asset: &Asset) -> Result<(), DomainError>;

    /// Writes every field, and creates the asset when it does not exist. After slow work use the methods below: the
    /// copy read before it may be stale.
    async fn save(&self, asset: &Asset) -> Result<(), DomainError>;

    /// Atomically moves the stored asset (trashed or not) to `state` and touches `updated_at`, leaving every other
    /// field as it is. A stored state that cannot move to `state` stays: another job got further. Returns whether the
    /// asset exists; a purged one is never created again.
    async fn advance_processing_state(
        &self,
        asset_id: &str,
        state: ProcessingState,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError>;

    /// Like `advance_processing_state`, for the thumbhash.
    async fn set_thumbhash(&self, asset_id: &str, thumbhash: &str, at: DateTime<Utc>) -> Result<bool, DomainError>;

    /// D4, in one atomic step: the asset `new_id` (an edit of `old_id`) takes `filename` and, from the stored old asset,
    /// its folder, favorite, placement and capture time (`taken_at`, `taken_offset_min`, `taken_local`,
    /// `taken_source`); the old asset goes to the trash with `replaced_by = new_id`, or, already trashed, only points
    /// there. Both get `updated_at = at`; every other field stays as stored, so a job or an edit that changed either
    /// asset in the meantime is kept. Returns `None`, changing nothing, when either asset no longer exists.
    async fn replace_with_edit(
        &self,
        old_id: &str,
        new_id: &str,
        filename: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<EditReplacement>, DomainError>;

    /// The asset of `space_id` with these bytes. Includes trashed assets; prefers a live one.
    async fn get_by_sha256_any(&self, sha256: &str, space_id: &str) -> Result<Option<Asset>, DomainError>;

    /// The spaces of the live assets among `asset_ids`; missing and trashed ones count for none.
    async fn spaces_of(&self, asset_ids: &[String]) -> Result<BTreeSet<String>, DomainError> {
        let mut spaces = BTreeSet::new();
        for asset_id in asset_ids {
            if let Some(asset) = self.get(asset_id).await? {
                spaces.insert(asset.space_id);
            }
        }
        Ok(spaces)
    }

    /// `folder_id = None` is the root of `space_id`.
    async fn names_in_folder(&self, folder_id: Option<&str>, space_id: &str) -> Result<HashSet<String>, DomainError>;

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

    /// `month_day` is `MM-DD`. Default: `limit_years = 10`.
    async fn on_this_day(
        &self,
        month_day: &str,
        before_year: i64,
        limit_years: i64,
        scope: &SpaceScope,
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

/// Keyword arguments of `FolderRepositoryPort::list_items` (defaults: no cursor, 50, default sort/order).
#[derive(Debug, Clone, PartialEq)]
pub struct ListItemsOptions {
    pub cursor: Option<String>,
    pub limit: i64,
    pub sort: Option<DriveSort>,
    pub order: Option<SortOrder>,
    pub scope: SpaceScope,
}

impl Default for ListItemsOptions {
    fn default() -> Self {
        Self {
            cursor: None,
            limit: 50,
            sort: None,
            order: None,
            scope: SpaceScope::default(),
        }
    }
}

#[async_trait]
pub trait FolderRepositoryPort: Send + Sync {
    async fn next_id(&self) -> Result<String, DomainError>;

    async fn get(&self, folder_id: &str) -> Result<Option<Folder>, DomainError>;

    /// The space a folder is or was in: also of a trashed or purged one, that `get` does not find. `None` for an id
    /// this device never had.
    async fn space_of(&self, folder_id: &str) -> Result<Option<String>, DomainError>;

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

    async fn max_pin_position(&self, space_id: &str) -> Result<Option<f64>, DomainError>;

    /// Live pinned folders ordered by `pin_position`.
    async fn list_pinned(&self, scope: &SpaceScope) -> Result<Vec<PinnedFolder>, DomainError>;
}

#[async_trait]
pub trait RecentAssetsPort: Send + Sync {
    /// Live assets of `mode`, `updated_at` descending. Default: `favorite_only = false`.
    async fn list_recent(
        &self,
        mode: AssetMode,
        limit: i64,
        favorite_only: bool,
        scope: &SpaceScope,
    ) -> Result<Vec<Asset>, DomainError>;
}

#[async_trait]
pub trait AlbumRepositoryPort: Send + Sync {
    async fn next_id(&self) -> Result<String, DomainError>;

    async fn get(&self, album_id: &str) -> Result<Option<Album>, DomainError>;

    /// The space of a live album, without reading its members.
    async fn space_of(&self, album_id: &str) -> Result<Option<String>, DomainError> {
        Ok(self.get(album_id).await?.map(|album| album.space_id))
    }

    async fn add(&self, album: &Album) -> Result<(), DomainError>;

    async fn save(&self, album: &Album) -> Result<(), DomainError>;

    /// Returns `(albums, next_cursor)`. Defaults: `cursor = None`, `limit = 50`.
    async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<Album>, Option<String>), DomainError>;

    /// Adds the `asset_ids` that are not in the album yet, each with `created_at = at`, leaving the album row and its
    /// other members untouched (so only the new pairs are synced). Returns how many were added, or None when the
    /// album does not exist or is deleted. The default reads and saves the whole album.
    async fn add_assets(
        &self,
        album_id: &str,
        asset_ids: &[String],
        at: DateTime<Utc>,
    ) -> Result<Option<usize>, DomainError> {
        let Some(album) = self.get(album_id).await? else {
            return Ok(None);
        };
        let mut updated = album.clone();
        for asset_id in asset_ids {
            updated = updated.add_asset(asset_id, at)?;
        }
        let added = updated.asset_ids.len() - album.asset_ids.len();
        if added > 0 {
            self.save(&updated).await?;
        }
        Ok(Some(added))
    }
}

pub trait ClockPort: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

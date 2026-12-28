use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use bento_domain::assets::Asset;
use bento_domain::errors::DomainError;
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::photo_time::{CaptureSource, CaptureTime, format_taken_local, shift_capture_time, user_capture_time};
use bento_domain::photos::{Album, MemoryDay, TimelineFilterSpec, TimelineGroup, TimelineMonth};
use bento_domain::spaces::{SpaceScope, require_same_space};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::repositories::{AlbumRepositoryPort, AssetRepositoryPort, ClockPort};

use crate::drive::{DriveUseCases, MoveAssetCommand};
use crate::photo_placement::{PhotoPlacementService, object};
use crate::photo_selection::{PhotoSelection, PhotoSelectionStore, PhotoSelectionStoreOptions};
use crate::spaces::access::SpaceAccess;

pub const MEMORY_MIN_COUNT: i64 = 3;
pub const MEMORY_MAX_YEARS: i64 = 10;

static LOCAL_BOUND: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\d{4}(-\d{2}(-\d{2}(T\d{2}(:\d{2}(:\d{2}(\.\d{1,6})?)?)?)?)?)?$").expect("valid regex"));
/// Sorts after every character of a `taken_local` value.
const PREFIX_END: &str = "\x7f";

fn validation_failed(message: &str, extra: Value) -> DomainError {
    DomainError {
        code: "validation_failed".to_string(),
        message: message.to_string(),
        details: object(extra),
    }
}

fn asset_not_found(asset_id: &str) -> DomainError {
    DomainError {
        code: "asset_not_found".to_string(),
        message: "Asset not found".to_string(),
        details: object(json!({ "asset_id": asset_id })),
    }
}

fn album_not_found(album_id: &str) -> DomainError {
    DomainError {
        code: "album_not_found".to_string(),
        message: "Album not found".to_string(),
        details: object(json!({ "album_id": album_id })),
    }
}

/// A use case built without an optional collaborator (a wiring bug).
fn not_configured(message: &str) -> DomainError {
    DomainError {
        code: "internal_error".to_string(),
        message: message.to_string(),
        details: Map::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimelineQuery {
    pub cursor: Option<String>,
    pub limit: i64,
    pub filter: TimelineFilterSpec,
}

impl Default for TimelineQuery {
    fn default() -> Self {
        Self {
            cursor: None,
            limit: 50,
            filter: TimelineFilterSpec::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimelineResult {
    pub groups: Vec<TimelineGroup>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateAlbumCommand {
    pub title: String,
    /// Default: the personal space.
    pub space_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddAlbumAssetCommand {
    pub album_id: String,
    pub asset_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateAlbumCommand {
    pub album_id: String,
    pub title: Option<String>,
    /// Applies only when `set_cover` is true (`None` then clears the cover).
    pub cover_asset_id: Option<String>,
    pub set_cover: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
    Favorite,
    Unfavorite,
    Trash,
    AddToAlbum,
    Move,
    ShiftDate,
    SetDate,
}

impl BulkAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            BulkAction::Favorite => "favorite",
            BulkAction::Unfavorite => "unfavorite",
            BulkAction::Trash => "trash",
            BulkAction::AddToAlbum => "add_to_album",
            BulkAction::Move => "move",
            BulkAction::ShiftDate => "shift_date",
            BulkAction::SetDate => "set_date",
        }
    }
}

impl FromStr for BulkAction {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(match value {
            "favorite" => BulkAction::Favorite,
            "unfavorite" => BulkAction::Unfavorite,
            "trash" => BulkAction::Trash,
            "add_to_album" => BulkAction::AddToAlbum,
            "move" => BulkAction::Move,
            "shift_date" => BulkAction::ShiftDate,
            "set_date" => BulkAction::SetDate,
            other => return Err(validation_failed("Unknown bulk action", json!({ "action": other }))),
        })
    }
}

impl std::fmt::Display for BulkAction {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SelectPhotosCommand {
    pub filter: TimelineFilterSpec,
    /// Newest bound, inclusive: a `taken_local` value or a `YYYY`/`YYYY-MM`/`YYYY-MM-DD` prefix (all of it).
    pub from_local: Option<String>,
    /// Oldest bound, exclusive: a `taken_local` value or a prefix (all of it excluded, with everything older).
    pub to_local: Option<String>,
    /// Explicit ids, added to the range. Without bounds and ids the selection is the whole filter.
    pub asset_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoBulkCommand {
    pub action: BulkAction,
    pub selection_id: Option<String>,
    pub asset_ids: Vec<String>,
    pub album_id: Option<String>,
    pub folder_id: Option<String>,
    pub delta_minutes: Option<i64>,
    pub taken_local: Option<String>,
    pub offset_min: Option<i64>,
}

impl PhotoBulkCommand {
    pub fn new(action: BulkAction) -> Self {
        Self {
            action,
            selection_id: None,
            asset_ids: Vec::new(),
            album_id: None,
            folder_id: None,
            delta_minutes: None,
            taken_local: None,
            offset_min: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPhotoDateCommand {
    pub asset_id: String,
    pub taken_local: String,
    pub offset_min: Option<i64>,
}

/// Optional keyword arguments of `PhotosUseCases(...)`.
#[derive(Default, Clone)]
pub struct PhotosUseCasesOptions {
    pub manifest: Option<Arc<dyn ManifestJournalPort>>,
    pub drive: Option<Arc<DriveUseCases>>,
    pub placement: Option<Arc<PhotoPlacementService>>,
    pub selections: Option<Arc<PhotoSelectionStore>>,
}

pub struct PhotosUseCases {
    assets: Arc<dyn AssetRepositoryPort>,
    albums: Arc<dyn AlbumRepositoryPort>,
    clock: Arc<dyn ClockPort>,
    manifest: Option<Arc<dyn ManifestJournalPort>>,
    drive: Option<Arc<DriveUseCases>>,
    placement: Option<Arc<PhotoPlacementService>>,
    selections: Arc<PhotoSelectionStore>,
    spaces: SpaceAccess,
}

impl PhotosUseCases {
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        albums: Arc<dyn AlbumRepositoryPort>,
        clock: Arc<dyn ClockPort>,
        options: PhotosUseCasesOptions,
    ) -> Self {
        let selections = options.selections.unwrap_or_else(|| {
            Arc::new(PhotoSelectionStore::new(
                clock.clone(),
                PhotoSelectionStoreOptions::default(),
            ))
        });
        Self {
            assets,
            albums,
            clock,
            manifest: options.manifest,
            drive: options.drive,
            placement: options.placement,
            selections,
            spaces: SpaceAccess::default(),
        }
    }

    /// Default: only the personal space.
    pub fn with_spaces(mut self, spaces: SpaceAccess) -> Self {
        self.spaces = spaces;
        self
    }

    pub async fn timeline(&self, query: &TimelineQuery) -> Result<TimelineResult, DomainError> {
        let (groups, next_cursor) = self
            .assets
            .list_photos_timeline(
                &query.filter,
                query.filter.scope.open_cursor(query.cursor.as_deref())?,
                query.limit,
            )
            .await?;
        Ok(TimelineResult {
            groups,
            next_cursor: query.filter.scope.seal_cursor(next_cursor),
        })
    }

    pub async fn month_index(&self, spec: &TimelineFilterSpec) -> Result<Vec<TimelineMonth>, DomainError> {
        let mut months = self.assets.photos_month_index(spec).await?;
        for month in &mut months {
            month.first_cursor = sealed(&spec.scope, std::mem::take(&mut month.first_cursor));
        }
        Ok(months)
    }

    pub async fn create_selection(&self, command: &SelectPhotosCommand) -> Result<PhotoSelection, DomainError> {
        let explicit: Vec<String> = command
            .asset_ids
            .iter()
            .filter(|asset_id| !asset_id.trim().is_empty())
            .cloned()
            .collect();
        // One selection holds items of one space, or an action on it would have to be refused.
        let explicit_space = self.space_of(&explicit).await?;
        let mut ids: Vec<String> = Vec::new();
        if command.from_local.is_some() || command.to_local.is_some() || explicit.is_empty() {
            if let Some(space_id) = &explicit_space {
                require_same_space(command.filter.scope.id(), space_id)?;
            }
            let local_from = bound_after(command.to_local.as_deref())?;
            let local_to = bound_after(command.from_local.as_deref())?;
            ids = self
                .assets
                .photo_ids_in_range(
                    &command.filter,
                    local_from.as_deref(),
                    local_to.as_deref(),
                    self.selections.max_ids() + 1,
                )
                .await?;
        }
        ids.extend(explicit);
        self.selections.create(&ids)
    }

    /// Applies `action` to every live asset of the selection and/or `asset_ids`; returns how many changed
    /// (missing or trashed ids are skipped).
    pub async fn bulk(&self, command: &PhotoBulkCommand) -> Result<i64, DomainError> {
        let mut ids: Vec<String> = match command.selection_id.as_deref().filter(|id| !id.is_empty()) {
            Some(selection_id) => self.selections.get(selection_id)?.asset_ids,
            None => Vec::new(),
        };
        ids.extend(command.asset_ids.iter().cloned());
        let mut seen: HashSet<String> = HashSet::with_capacity(ids.len());
        ids.retain(|asset_id| seen.insert(asset_id.clone()));
        let action = command.action;
        // Checked before anything changes: a request never touches two spaces.
        let space_id = self.space_of(&ids).await?;
        if let Some(space_id) = &space_id {
            self.spaces.require_writable(space_id).await?;
        }
        if action == BulkAction::AddToAlbum {
            return self.bulk_add_to_album(command.album_id.as_deref(), &ids).await;
        }
        if action == BulkAction::ShiftDate && command.delta_minutes.is_none() {
            return Err(validation_failed("shift_date requires delta_minutes", json!({})));
        }
        let mut capture: Option<CaptureTime> = None;
        if action == BulkAction::SetDate {
            let Some(taken_local) = command.taken_local.as_deref() else {
                return Err(validation_failed("set_date requires taken_local", json!({})));
            };
            capture = Some(user_capture_time(parse_local(taken_local)?, command.offset_min)?);
        }
        if let (BulkAction::Move, Some(space_id)) = (action, &space_id) {
            self.require_drive()?
                .require_destination(space_id, command.folder_id.as_deref())
                .await?;
        }
        let mut count = 0;
        for asset_id in &ids {
            let Some(asset) = self.assets.get(asset_id).await? else {
                continue;
            };
            match action {
                BulkAction::Favorite | BulkAction::Unfavorite => {
                    if asset.favorite != (action == BulkAction::Favorite) {
                        self.toggle_favorite(asset_id).await?;
                    }
                }
                BulkAction::Trash => {
                    self.require_drive()?.delete_asset(asset_id).await?;
                }
                BulkAction::Move => {
                    self.require_drive()?
                        .move_asset(MoveAssetCommand {
                            asset_id: asset_id.clone(),
                            folder_id: command.folder_id.clone(),
                        })
                        .await?;
                }
                BulkAction::ShiftDate => {
                    let delta = Duration::minutes(command.delta_minutes.unwrap_or_default());
                    let shifted = shift_capture_time(&current_capture(&asset), delta)?;
                    self.apply_capture(asset, &shifted).await?;
                }
                BulkAction::SetDate | BulkAction::AddToAlbum => {
                    if let Some(capture) = capture.as_ref() {
                        self.apply_capture(asset, capture).await?;
                    }
                }
            }
            count += 1;
        }
        Ok(count)
    }

    pub async fn edit_date(&self, command: &EditPhotoDateCommand) -> Result<Asset, DomainError> {
        let asset = self.require_asset(&command.asset_id).await?;
        self.spaces.require_writable(&asset.space_id).await?;
        let capture = user_capture_time(parse_local(&command.taken_local)?, command.offset_min)?;
        self.apply_capture(asset, &capture).await
    }

    pub async fn rotate(&self, asset_id: &str, degrees: i64) -> Result<Asset, DomainError> {
        let asset = self.require_asset(asset_id).await?;
        self.spaces.require_writable(&asset.space_id).await?;
        let updated = asset.rotate(degrees, self.clock.now())?;
        self.assets.save(&updated).await?;
        self.require_manifest()?
            .append(
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                &updated.id,
                object(json!({ "rotation": updated.rotation })),
            )
            .await?;
        Ok(updated)
    }

    /// A copy saved from the photo editor (`docs/design/photo-editor.md`) takes the capture time of the photo it was
    /// edited from, so it sits next to it in the timeline (and, when AUTO, in the same month folder). The original is
    /// not touched. Both are read again here, after the copy's ingestion, so no field read earlier is written back.
    pub async fn adopt_edited_copy(&self, original_id: &str, copy_id: &str) -> Result<Asset, DomainError> {
        let original = self.require_asset(original_id).await?;
        let copy = self.require_asset(copy_id).await?;
        if copy.id == original.id {
            return Ok(copy);
        }
        require_same_space(&original.space_id, &copy.space_id)?;
        self.spaces.require_writable(&copy.space_id).await?;
        self.apply_capture(copy, &current_capture(&original)).await
    }

    /// Days of earlier years with the same local `MM-DD` as `today`: one per year, at least
    /// `MEMORY_MIN_COUNT` items, newest year first, at most `MEMORY_MAX_YEARS`.
    pub async fn memories(&self, today: NaiveDate, scope: &SpaceScope) -> Result<Vec<MemoryDay>, DomainError> {
        use chrono::Datelike;
        let month_day = format!("{:02}-{:02}", today.month(), today.day());
        let days = self
            .assets
            .on_this_day(&month_day, i64::from(today.year()), MEMORY_MAX_YEARS, scope)
            .await?;
        let mut by_year: BTreeMap<i64, MemoryDay> = BTreeMap::new();
        for day in days {
            if day.years_ago < 1 || day.count < MEMORY_MIN_COUNT {
                continue;
            }
            let replace = match by_year.get(&day.years_ago) {
                None => true,
                Some(kept) => day.count > kept.count,
            };
            if replace {
                by_year.insert(day.years_ago, day);
            }
        }
        Ok(by_year
            .into_values()
            .take(MEMORY_MAX_YEARS as usize)
            .map(|mut day| {
                day.cursor = sealed(scope, day.cursor);
                day
            })
            .collect())
    }

    async fn apply_capture(&self, asset: Asset, capture: &CaptureTime) -> Result<Asset, DomainError> {
        let mut updated = asset.edit_capture(capture, self.clock.now());
        self.assets.save(&updated).await?;
        let metadata = &updated.metadata;
        self.require_manifest()?
            .append(
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                &updated.id,
                object(json!({
                    "taken_at": metadata.taken_at.map(|value| isoformat(&value)),
                    "taken_offset_min": metadata.taken_offset_min,
                    "taken_local": metadata.taken_local,
                    "taken_source": metadata.taken_source.map(|source| source.as_str()),
                })),
            )
            .await?;
        if let Some(placement) = self.placement.as_ref() {
            updated = placement.replace_after_date_edit(updated).await?;
        }
        Ok(updated)
    }

    async fn bulk_add_to_album(&self, album_id: Option<&str>, ids: &[String]) -> Result<i64, DomainError> {
        let Some(album_id) = album_id.filter(|id| !id.is_empty()) else {
            return Err(validation_failed("add_to_album requires album_id", json!({})));
        };
        let mut album = self.require_album(album_id).await?;
        self.require_album_accepts(&album.space_id, ids).await?;
        let now = self.clock.now();
        let mut count = 0;
        for asset_id in ids {
            if self.assets.get(asset_id).await?.is_none() {
                continue;
            }
            album = album.add_asset(asset_id, now)?;
            count += 1;
        }
        if count > 0 {
            self.albums.save(&album).await?;
        }
        Ok(count)
    }

    async fn require_asset(&self, asset_id: &str) -> Result<Asset, DomainError> {
        self.assets
            .get(asset_id)
            .await?
            .ok_or_else(|| asset_not_found(asset_id))
    }

    fn require_drive(&self) -> Result<&DriveUseCases, DomainError> {
        self.drive
            .as_deref()
            .ok_or_else(|| not_configured("PhotosUseCases was built without drive use cases"))
    }

    fn require_manifest(&self) -> Result<&dyn ManifestJournalPort, DomainError> {
        self.manifest
            .as_deref()
            .ok_or_else(|| not_configured("PhotosUseCases was built without a manifest journal"))
    }

    pub async fn toggle_favorite(&self, asset_id: &str) -> Result<Asset, DomainError> {
        let asset = self
            .assets
            .get(asset_id)
            .await?
            .ok_or_else(|| asset_not_found(asset_id))?;
        self.spaces.require_writable(&asset.space_id).await?;
        let updated = asset.toggle_favorite(self.clock.now());
        self.assets.save(&updated).await?;
        Ok(updated)
    }

    /// Sets the mark to `favorite`; an asset that already has it is left as is (nothing written).
    pub async fn set_favorite(&self, asset_id: &str, favorite: bool) -> Result<Asset, DomainError> {
        let asset = self
            .assets
            .get(asset_id)
            .await?
            .ok_or_else(|| asset_not_found(asset_id))?;
        if asset.favorite == favorite {
            return Ok(asset);
        }
        self.spaces.require_writable(&asset.space_id).await?;
        let updated = asset.toggle_favorite(self.clock.now());
        self.assets.save(&updated).await?;
        Ok(updated)
    }

    /// Adds the assets the album does not hold yet; the album and its other members are not rewritten (an import
    /// adding thousands of files writes and syncs one row per file). Returns how many were added.
    pub async fn add_assets_to_album(&self, album_id: &str, asset_ids: &[String]) -> Result<usize, DomainError> {
        for asset_id in asset_ids {
            if asset_id.trim().is_empty() {
                return Err(DomainError::invalid("Asset id is required"));
            }
            if self.assets.get(asset_id).await?.is_none() {
                return Err(asset_not_found(asset_id));
            }
        }
        if !asset_ids.is_empty() {
            let Some(album_space) = self.albums.space_of(album_id).await? else {
                return Err(album_not_found(album_id));
            };
            self.require_album_accepts(&album_space, asset_ids).await?;
        }
        self.albums
            .add_assets(album_id, asset_ids, self.clock.now())
            .await?
            .ok_or_else(|| album_not_found(album_id))
    }

    pub async fn create_album(&self, command: &CreateAlbumCommand) -> Result<Album, DomainError> {
        let now = self.clock.now();
        let album = Album {
            id: self.albums.next_id().await?,
            title: command.title.clone(),
            asset_ids: Default::default(),
            created_at: now,
            updated_at: now,
            deleted_at: None,
            cover_asset_id: None,
            space_id: self.spaces.target(command.space_id.as_deref(), None).await?,
        };
        if album.title.trim().is_empty() {
            return Err(validation_failed("Album title is required", json!({})));
        }
        self.albums.add(&album).await?;
        Ok(album)
    }

    /// Defaults: `cursor = None`, `limit = 50`.
    pub async fn list_albums(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<Album>, Option<String>), DomainError> {
        let (albums, next) = self.albums.list(scope.open_cursor(cursor)?, limit, scope).await?;
        Ok((albums, scope.seal_cursor(next)))
    }

    pub async fn get_album(&self, album_id: &str) -> Result<Album, DomainError> {
        let album = self.require_album(album_id).await?;
        self.spaces.require_mounted(&album.space_id).await?;
        Ok(album)
    }

    pub async fn add_asset_to_album(&self, command: &AddAlbumAssetCommand) -> Result<Album, DomainError> {
        let album = self.require_album(&command.album_id).await?;
        if self.assets.get(&command.asset_id).await?.is_none() {
            return Err(asset_not_found(&command.asset_id));
        }
        self.require_album_accepts(&album.space_id, std::slice::from_ref(&command.asset_id))
            .await?;
        let updated = album.add_asset(&command.asset_id, self.clock.now())?;
        self.albums.save(&updated).await?;
        Ok(updated)
    }

    pub async fn remove_asset_from_album(&self, command: &AddAlbumAssetCommand) -> Result<Album, DomainError> {
        let album = self.require_album(&command.album_id).await?;
        self.spaces.require_writable(&album.space_id).await?;
        let updated = album.remove_asset(&command.asset_id, self.clock.now());
        self.albums.save(&updated).await?;
        Ok(updated)
    }

    /// Rename (synced through the album's `title`) and/or choose the cover (device-local).
    pub async fn update_album(&self, command: &UpdateAlbumCommand) -> Result<Album, DomainError> {
        let mut album = self.require_album(&command.album_id).await?;
        self.spaces.require_writable(&album.space_id).await?;
        if command.title.is_none() && !command.set_cover {
            return Err(validation_failed(
                "Album update requires title or cover_asset_id",
                json!({}),
            ));
        }
        let now = self.clock.now();
        if let Some(title) = command.title.as_deref() {
            album = album.rename(title.trim(), now)?;
        }
        if command.set_cover {
            album = album.with_cover(command.cover_asset_id.as_deref(), now)?;
        }
        self.albums.save(&album).await?;
        Ok(album)
    }

    /// Deletes the album only (synced through `deleted_at`); its photos stay in the library.
    pub async fn delete_album(&self, album_id: &str) -> Result<Album, DomainError> {
        let album = self.require_album(album_id).await?;
        self.spaces.require_writable(&album.space_id).await?;
        let deleted = album.mark_deleted(self.clock.now());
        self.albums.save(&deleted).await?;
        Ok(deleted)
    }

    /// The space an import into `folder_id` and `album_id` goes to; `requested` must agree with both. A folder or
    /// album that no longer exists decides nothing: each imported item reports it.
    pub async fn import_space(
        &self,
        requested: Option<&str>,
        folder_id: Option<&str>,
        album_id: Option<&str>,
    ) -> Result<String, DomainError> {
        let folder_space = match (&self.drive, folder_id) {
            (Some(drive), Some(folder_id)) => drive.space_of_folder(folder_id).await?,
            _ => None,
        };
        let album_space = match album_id {
            Some(album_id) => self.albums.space_of(album_id).await?,
            None => None,
        };
        if let (Some(folder), Some(album)) = (&folder_space, &album_space) {
            require_same_space(folder, album)?;
        }
        self.spaces
            .target(requested, folder_space.or(album_space).as_deref())
            .await
    }

    /// The one space of the live assets among `asset_ids` (`None` without any); two are a mismatch.
    async fn space_of(&self, asset_ids: &[String]) -> Result<Option<String>, DomainError> {
        let mut spaces = self.assets.spaces_of(asset_ids).await?.into_iter();
        let first = spaces.next();
        if let (Some(first), Some(second)) = (&first, spaces.next()) {
            require_same_space(first, &second)?;
        }
        Ok(first)
    }

    async fn require_album_accepts(&self, album_space: &str, asset_ids: &[String]) -> Result<(), DomainError> {
        if let Some(space_id) = self.space_of(asset_ids).await? {
            require_same_space(&space_id, album_space)?;
        }
        self.spaces.require_writable(album_space).await
    }

    async fn require_album(&self, album_id: &str) -> Result<Album, DomainError> {
        self.albums
            .get(album_id)
            .await?
            .ok_or_else(|| album_not_found(album_id))
    }
}

/// A timeline cursor of a month or a day, usable only in `scope`.
fn sealed(scope: &SpaceScope, cursor: String) -> String {
    scope.seal_cursor(Some(cursor)).unwrap_or_default()
}

/// ISO-8601 of a UTC instant (`+00:00` suffix, microseconds only when non-zero).
fn isoformat(value: &DateTime<Utc>) -> String {
    use chrono::Timelike;
    if value.nanosecond() / 1_000 == 0 {
        value.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        value.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
    }
}

/// The asset's capture time as stored; assets without one use their creation instant (UTC wall time).
pub fn current_capture(asset: &Asset) -> CaptureTime {
    let metadata = &asset.metadata;
    let instant = metadata.taken_at.unwrap_or(asset.created_at);
    let local = match metadata.taken_local.clone() {
        Some(local) => local,
        None => {
            let offset = metadata.taken_offset_min.unwrap_or(0);
            format_taken_local((instant + Duration::minutes(offset)).naive_utc())
        }
    };
    CaptureTime {
        taken_at: instant,
        offset_min: metadata.taken_offset_min,
        taken_local: local,
        source: metadata.taken_source.unwrap_or(CaptureSource::Upload),
    }
}

/// The smallest string past every `taken_local` value starting with `bound` (a full value included).
fn bound_after(bound: Option<&str>) -> Result<Option<String>, DomainError> {
    let Some(bound) = bound else {
        return Ok(None);
    };
    if !LOCAL_BOUND.is_match(bound) {
        return Err(validation_failed("Invalid local time bound", json!({ "bound": bound })));
    }
    Ok(Some(format!("{bound}{PREFIX_END}")))
}

static TZ_SUFFIX: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:Z|[+-]\d{2}(?::?\d{2}(?::?\d{2}(?:\.\d{1,6})?)?)?)$").expect("valid regex"));

/// `datetime.fromisoformat` for a local wall time: `YYYY-MM-DD[THH[:MM[:SS[.ffffff]]]]` (`T` or a space).
fn parse_naive_iso(value: &str) -> Option<NaiveDateTime> {
    if let Ok(day) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        if value.len() == 10 {
            return Some(day.and_time(NaiveTime::MIN));
        }
    }
    if value.len() < 11 {
        return None;
    }
    let (date_part, rest) = value.split_at(10);
    let separator = rest.chars().next()?;
    if separator != 'T' && separator != ' ' {
        return None;
    }
    let day = NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()?;
    let time = &rest[1..];
    let parsed = match time.len() {
        2 => NaiveTime::parse_from_str(&format!("{time}:00:00"), "%H:%M:%S").ok(),
        4 if !time.contains(':') => NaiveTime::parse_from_str(time, "%H%M").ok(),
        5 => NaiveTime::parse_from_str(time, "%H:%M").ok(),
        _ => NaiveTime::parse_from_str(time, "%H:%M:%S%.f").ok(),
    }?;
    Some(day.and_time(parsed))
}

fn parse_local(value: &str) -> Result<NaiveDateTime, DomainError> {
    let trimmed = value.trim();
    let invalid = || {
        validation_failed(
            "taken_local must be YYYY-MM-DDTHH:MM[:SS[.ffffff]]",
            json!({ "taken_local": value }),
        )
    };
    if let Some(parsed) = parse_naive_iso(trimmed) {
        return Ok(parsed);
    }
    // An offset after the time part: valid ISO, but not a wall time.
    if trimmed.len() > 10 {
        if let Some(found) = TZ_SUFFIX.find(&trimmed[10..]) {
            let naive = &trimmed[..10 + found.start()];
            if parse_naive_iso(naive).is_some() {
                return Err(validation_failed(
                    "taken_local must be a local wall time without offset",
                    json!({ "taken_local": value }),
                ));
            }
        }
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo_placement::test_fakes::*;
    use crate::spaces::access::test_support::open_spaces;

    fn use_cases(assets: Arc<Assets>) -> PhotosUseCases {
        PhotosUseCases::new(
            assets,
            Albums::with(vec![]),
            Clock::at(at(2026, 11, 29, 0, 0)),
            PhotosUseCasesOptions::default(),
        )
    }

    fn day(years_ago: i64, count: i64) -> MemoryDay {
        let year = 2026 - years_ago;
        MemoryDay {
            years_ago,
            day: format!("{year}-11-29"),
            count,
            cover_asset_id: format!("c{year}"),
            cursor: "k.x".to_string(),
        }
    }

    #[tokio::test]
    async fn memories_keep_past_years_with_three_items_newest_first_at_most_ten() {
        let mut days = vec![day(6, 4), day(1, 3), day(2, 2), day(0, 9)];
        days.extend((7..15).map(|years| day(years, 3)));
        let assets = Assets::with(vec![]);
        *assets.days.lock() = days;
        let result = use_cases(assets.clone())
            .memories(NaiveDate::from_ymd_opt(2026, 11, 29).unwrap(), &SpaceScope::default())
            .await
            .unwrap();
        let years: Vec<i64> = result.iter().map(|day| day.years_ago).collect();
        assert_eq!(years, vec![1, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
        assert_eq!(
            assets.calls.lock().clone(),
            vec![json!({"month_day": "11-29", "before_year": 2026, "limit_years": 10})]
        );
    }

    #[tokio::test]
    async fn an_edited_copy_takes_the_capture_time_of_its_original_and_leaves_it_untouched() {
        let original = photo(
            "orig",
            at(2026, 11, 29, 0, 0),
            PhotoOptions {
                taken_local: Some("2019-07-14T18:05:00.000000"),
                ..Default::default()
            },
        );
        let mut copy = photo(
            "copy",
            at(2026, 11, 29, 0, 0),
            PhotoOptions {
                filename: "IMG_1 (editada).jpg",
                taken_local: Some("2026-11-29T00:00:00.000000"),
                sha: 'b',
                ..Default::default()
            },
        );
        copy.metadata.taken_source = Some(CaptureSource::Upload);
        let assets = Assets::with(vec![original.clone(), copy]);
        let manifest = Manifest::new();
        let photos = PhotosUseCases::new(
            assets.clone(),
            Albums::with(vec![]),
            Clock::at(at(2026, 11, 29, 0, 0)),
            PhotosUseCasesOptions {
                manifest: Some(manifest.clone()),
                ..Default::default()
            },
        );

        let adopted = photos.adopt_edited_copy("orig", "copy").await.unwrap();

        assert_eq!(adopted.id, "copy");
        assert_eq!(adopted.metadata.taken_local, original.metadata.taken_local);
        assert_eq!(adopted.metadata.taken_offset_min, original.metadata.taken_offset_min);
        assert_eq!(adopted.metadata.taken_source, Some(CaptureSource::ExifOffset));
        assert_eq!(assets.get_now("orig").unwrap(), original);
        let events = manifest.events.lock().clone();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].2, "copy");
    }

    #[tokio::test]
    async fn selection_bounds_cover_whole_prefixes() {
        let assets = Assets::with(vec![]);
        *assets.range_ids.lock() = vec!["x".to_string(), "y".to_string()];
        let selection = use_cases(assets.clone())
            .create_selection(&SelectPhotosCommand {
                from_local: Some("2026-03".to_string()),
                to_local: Some("2026-02".to_string()),
                asset_ids: vec!["z".to_string()],
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(selection.asset_ids, vec!["x", "y", "z"]);
        let call = assets.calls.lock()[0].clone();
        assert_eq!(call["local_from"], json!("2026-02\x7f"));
        assert_eq!(call["local_to"], json!("2026-03\x7f"));

        let only_ids = Assets::with(vec![]);
        *only_ids.range_ids.lock() = vec!["x".to_string(), "y".to_string()];
        let explicit = use_cases(only_ids.clone())
            .create_selection(&SelectPhotosCommand {
                asset_ids: vec!["z".to_string()],
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(explicit.asset_ids, vec!["z"]);
        assert!(only_ids.calls.lock().is_empty());
    }

    #[test]
    fn local_bounds_and_wall_times_are_validated() {
        assert_eq!(bound_after(None).unwrap(), None);
        assert_eq!(
            bound_after(Some("2026-11-29T10:00")).unwrap().as_deref(),
            Some("2026-11-29T10:00\x7f")
        );
        assert_eq!(bound_after(Some("2026/11")).unwrap_err().code, "validation_failed");

        let expected = NaiveDate::from_ymd_opt(2026, 11, 29)
            .unwrap()
            .and_hms_opt(10, 30, 0)
            .unwrap();
        assert_eq!(parse_local(" 2026-11-29T10:30 ").unwrap(), expected);
        assert_eq!(parse_local("2026-11-29 10:30:00").unwrap(), expected);
        assert_eq!(
            parse_local("2026-11-29T10:30:00.250000").unwrap(),
            NaiveDate::from_ymd_opt(2026, 11, 29)
                .unwrap()
                .and_hms_micro_opt(10, 30, 0, 250_000)
                .unwrap()
        );
        assert_eq!(
            parse_local("2026-11-29").unwrap(),
            NaiveDate::from_ymd_opt(2026, 11, 29).unwrap().and_time(NaiveTime::MIN)
        );
        let offset = parse_local("2026-11-29T10:30:00+02:00").unwrap_err();
        assert_eq!(offset.message, "taken_local must be a local wall time without offset");
        assert_eq!(
            parse_local("2026-11-29T10:30:00Z").unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(
            parse_local("yesterday").unwrap_err().message,
            "taken_local must be YYYY-MM-DDTHH:MM[:SS[.ffffff]]"
        );
    }

    #[test]
    fn current_capture_falls_back_to_the_creation_instant() {
        let created = at(2026, 11, 29, 12, 0);
        let mut asset = photo(
            "a",
            created,
            PhotoOptions {
                taken_local: None,
                ..Default::default()
            },
        );
        asset.metadata.taken_at = None;
        asset.metadata.taken_offset_min = Some(-300);
        asset.metadata.taken_source = None;
        let capture = current_capture(&asset);
        assert_eq!(capture.taken_at, created);
        assert_eq!(capture.taken_local, "2026-11-29T07:00:00.000000");
        assert_eq!(capture.source, CaptureSource::Upload);
    }

    #[tokio::test]
    async fn bulk_favorites_skip_missing_ids_and_dedupe() {
        let created = at(2026, 11, 29, 12, 0);
        let assets = Assets::with(vec![
            photo("a", created, PhotoOptions::default()),
            photo("b", created, PhotoOptions::default()),
        ]);
        let photos = use_cases(assets.clone());
        let mut command = PhotoBulkCommand::new(BulkAction::Favorite);
        command.asset_ids = vec!["a".to_string(), "missing".to_string(), "a".to_string(), "b".to_string()];
        assert_eq!(photos.bulk(&command).await.unwrap(), 2);
        assert!(assets.get_now("a").unwrap().favorite && assets.get_now("b").unwrap().favorite);
        // Already favorites: counted, left unchanged.
        assert_eq!(photos.bulk(&command).await.unwrap(), 2);
        assert!(assets.get_now("a").unwrap().favorite);

        let shift = PhotoBulkCommand::new(BulkAction::ShiftDate);
        assert_eq!(photos.bulk(&shift).await.unwrap_err().code, "validation_failed");
        let set = PhotoBulkCommand::new(BulkAction::SetDate);
        assert_eq!(photos.bulk(&set).await.unwrap_err().code, "validation_failed");
    }

    #[tokio::test]
    async fn albums_add_cover_and_rename() {
        let created = at(2026, 11, 29, 12, 0);
        let assets = Assets::with(vec![photo("a", created, PhotoOptions::default())]);
        let photos = use_cases(assets);
        let album = photos
            .create_album(&CreateAlbumCommand {
                title: "Viaje".to_string(),
                space_id: None,
            })
            .await
            .unwrap();
        let added = photos
            .add_asset_to_album(&AddAlbumAssetCommand {
                album_id: album.id.clone(),
                asset_id: "a".to_string(),
            })
            .await
            .unwrap();
        assert!(added.asset_ids.contains("a"));
        let missing = photos
            .add_asset_to_album(&AddAlbumAssetCommand {
                album_id: album.id.clone(),
                asset_id: "zz".to_string(),
            })
            .await
            .unwrap_err();
        assert_eq!(missing.code, "asset_not_found");
        let updated = photos
            .update_album(&UpdateAlbumCommand {
                album_id: album.id.clone(),
                title: Some("  Playa ".to_string()),
                cover_asset_id: Some("a".to_string()),
                set_cover: true,
            })
            .await
            .unwrap();
        assert_eq!(updated.title, "Playa");
        assert_eq!(updated.cover_asset_id.as_deref(), Some("a"));
        let empty = photos
            .update_album(&UpdateAlbumCommand {
                album_id: album.id.clone(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(empty.code, "validation_failed");
        assert_eq!(photos.get_album("nope").await.unwrap_err().code, "album_not_found");
        let deleted = photos.delete_album(&album.id).await.unwrap();
        assert!(deleted.deleted_at.is_some());
    }

    #[tokio::test]
    async fn set_favorite_is_idempotent_and_albums_take_only_new_members() {
        let created = at(2026, 11, 29, 12, 0);
        let assets = Assets::with(vec![
            photo("a", created, PhotoOptions::default()),
            photo("b", created, PhotoOptions::default()),
        ]);
        let photos = use_cases(assets.clone());
        for _ in 0..2 {
            assert!(photos.set_favorite("a", true).await.unwrap().favorite);
            assert!(assets.get_now("a").unwrap().favorite);
        }
        assert!(!photos.set_favorite("a", false).await.unwrap().favorite);
        assert_eq!(
            photos.set_favorite("zz", true).await.unwrap_err().code,
            "asset_not_found"
        );

        let album = photos
            .create_album(&CreateAlbumCommand {
                title: "Viaje".to_string(),
                space_id: None,
            })
            .await
            .unwrap();
        let ids = |values: &[&str]| values.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(photos.add_assets_to_album(&album.id, &ids(&["a"])).await.unwrap(), 1);
        assert_eq!(
            photos.add_assets_to_album(&album.id, &ids(&["a", "b"])).await.unwrap(),
            1
        );
        let stored = photos.get_album(&album.id).await.unwrap();
        assert_eq!(stored.asset_ids.len(), 2);
        let missing = photos.add_assets_to_album(&album.id, &ids(&["zz"])).await.unwrap_err();
        assert_eq!(missing.code, "asset_not_found");
        let gone = photos.add_assets_to_album("nope", &ids(&["a"])).await.unwrap_err();
        assert_eq!(gone.code, "album_not_found");
    }

    #[tokio::test]
    async fn toggle_favorite_and_album_membership_round_trip() {
        let created = at(2026, 11, 29, 12, 0);
        let assets = Assets::with(vec![photo("a", created, PhotoOptions::default())]);
        let photos = use_cases(assets.clone());
        let favorite = photos.toggle_favorite("a").await.unwrap();
        assert!(favorite.favorite);
        assert!(assets.get_now("a").unwrap().favorite);
        assert!(!photos.toggle_favorite("a").await.unwrap().favorite);
        assert_eq!(photos.toggle_favorite("zz").await.unwrap_err().code, "asset_not_found");

        let album = photos
            .create_album(&CreateAlbumCommand {
                title: "Vacaciones".to_string(),
                space_id: None,
            })
            .await
            .unwrap();
        let membership = AddAlbumAssetCommand {
            album_id: album.id.clone(),
            asset_id: "a".to_string(),
        };
        assert!(
            photos
                .add_asset_to_album(&membership)
                .await
                .unwrap()
                .asset_ids
                .contains("a")
        );
        let removed = photos.remove_asset_from_album(&membership).await.unwrap();
        assert!(removed.asset_ids.is_empty());
    }

    #[tokio::test]
    async fn one_request_never_mixes_spaces() {
        let created = at(2026, 11, 29, 12, 0);
        let shared = |id: &str, space_id: &str| Asset {
            space_id: space_id.to_string(),
            ..photo(id, created, PhotoOptions::default())
        };
        let assets = Assets::with(vec![
            photo("mine", created, PhotoOptions::default()),
            shared("a1", "spc_a"),
            shared("a2", "spc_a"),
            shared("b1", "spc_b"),
            shared("locked", "spc_locked"),
        ]);
        let photos = use_cases(assets.clone()).with_spaces(open_spaces(&["spc_a", "spc_b"]));
        let ids = |values: &[&str]| values.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let album = photos
            .create_album(&CreateAlbumCommand {
                title: "Familia".to_string(),
                space_id: Some("spc_a".to_string()),
            })
            .await
            .unwrap();
        assert_eq!(album.space_id, "spc_a");

        for mixed in [ids(&["mine", "a1"]), ids(&["a1", "b1"])] {
            let mut command = PhotoBulkCommand::new(BulkAction::Favorite);
            command.asset_ids = mixed.clone();
            assert_eq!(photos.bulk(&command).await.unwrap_err().code, "space_mismatch");
            let selection = SelectPhotosCommand {
                asset_ids: mixed,
                ..Default::default()
            };
            assert_eq!(
                photos.create_selection(&selection).await.unwrap_err().code,
                "space_mismatch"
            );
        }
        // Refused as a whole: nothing changed.
        assert!(!assets.get_now("a1").unwrap().favorite && !assets.get_now("mine").unwrap().favorite);

        let error = photos
            .add_assets_to_album(&album.id, &ids(&["mine"]))
            .await
            .unwrap_err();
        assert_eq!(error.code, "space_mismatch");
        let mut into_album = PhotoBulkCommand::new(BulkAction::AddToAlbum);
        into_album.album_id = Some(album.id.clone());
        into_album.asset_ids = ids(&["b1"]);
        assert_eq!(photos.bulk(&into_album).await.unwrap_err().code, "space_mismatch");
        into_album.asset_ids = ids(&["a1", "a2"]);
        assert_eq!(photos.bulk(&into_album).await.unwrap(), 2);

        assert_eq!(
            photos.toggle_favorite("locked").await.unwrap_err().code,
            "space_not_ready"
        );
        assert_eq!(photos.rotate("locked", 90).await.unwrap_err().code, "space_not_ready");

        let family = SpaceScope::one("spc_a");
        let (listed, _) = photos.list_albums(None, 50, &family).await.unwrap();
        assert_eq!(listed.len(), 1);
        let (mine, _) = photos.list_albums(None, 50, &SpaceScope::default()).await.unwrap();
        assert!(mine.is_empty());
        let foreign = photos.list_albums(Some("50"), 50, &family).await.unwrap_err();
        assert_eq!(foreign.code, "validation_failed");
    }
}

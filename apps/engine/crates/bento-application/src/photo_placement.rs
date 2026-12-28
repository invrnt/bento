//! Photo layout placement (D1): photo-mode media lands in `Fotos/<YYYY>/<YYYY-MM mes>`.
//!
//! The three folders have deterministic ids (`domain/photo_layout.rs`), so devices creating the same month converge
//! through sync. Only `AUTO`-placed photo-mode assets are ever placed by Bento; a person's choice (`MANUAL`) wins.

use std::sync::Arc;

use chrono::NaiveDate;
use serde_json::{Map, Value, json};

use bento_domain::assets::{Asset, AssetMode};
use bento_domain::drive::Folder;
use bento_domain::errors::DomainError;
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::photo_layout::{Placement, photo_folder_ids, photo_folder_names, unique_filename};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort, FolderRepositoryPort};

pub(crate) fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

pub struct PhotoPlacementService {
    folders: Arc<dyn FolderRepositoryPort>,
    assets: Arc<dyn AssetRepositoryPort>,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
}

impl PhotoPlacementService {
    pub fn new(
        folders: Arc<dyn FolderRepositoryPort>,
        assets: Arc<dyn AssetRepositoryPort>,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            folders,
            assets,
            manifest,
            clock,
        }
    }

    /// Ensure `Fotos`, the year and the month folder of `space_id` exist; returns the month folder id. Every space
    /// has its own three folders.
    ///
    /// Existing folders are left as they are (a person may rename them). A trashed layout folder is brought back
    /// (`save` upserts) so the deterministic id stays the one every device uses.
    pub async fn folder_for(&self, space_id: &str, local_date: NaiveDate) -> Result<String, DomainError> {
        let (root_id, year_id, month_id) = photo_folder_ids(space_id, local_date);
        let (root_name, year_name, month_name) = photo_folder_names(local_date);
        let mut parent_id: Option<String> = None;
        for (folder_id, name) in [(root_id, root_name), (year_id, year_name), (month_id, month_name)] {
            if self.folders.get(&folder_id).await?.is_none() {
                let now = self.clock.now();
                let folder = Folder {
                    id: folder_id.clone(),
                    name: name.to_string(),
                    parent_id: parent_id.clone(),
                    created_at: now,
                    updated_at: now,
                    deleted_at: None,
                    space_id: space_id.to_string(),
                    pin_position: None,
                };
                self.folders.save(&folder).await?;
                self.manifest
                    .append(
                        ManifestEventType::FolderCreated,
                        ManifestEntityType::Folder,
                        &folder.id,
                        object(json!({ "name": folder.name, "parent_id": folder.parent_id })),
                    )
                    .await?;
            }
            parent_id = Some(folder_id);
        }
        // The layout always has three levels, so the month folder id is set here.
        Ok(parent_id.unwrap_or_default())
    }

    /// A new (not yet stored) AUTO photo-mode asset -> month folder + unique filename. Does not persist the
    /// asset (the caller adds it); other assets are returned unchanged.
    pub async fn place_new(&self, asset: Asset) -> Result<Asset, DomainError> {
        if !auto_photo(&asset) {
            return Ok(asset);
        }
        let folder_id = self.folder_for(&asset.space_id, local_date_of(&asset)).await?;
        self.moved(asset, &folder_id).await
    }

    /// After a capture-time edit, move an AUTO photo-mode asset to its new month (saved + manifest event).
    /// MANUAL assets, drive-mode assets and assets already in the right month are returned unchanged.
    pub async fn replace_after_date_edit(&self, asset: Asset) -> Result<Asset, DomainError> {
        if !auto_photo(&asset) {
            return Ok(asset);
        }
        let folder_id = self.folder_for(&asset.space_id, local_date_of(&asset)).await?;
        if asset.folder_id.as_deref() == Some(folder_id.as_str()) {
            return Ok(asset);
        }
        let moved = self.moved(asset, &folder_id).await?;
        self.assets.save(&moved).await?;
        self.manifest
            .append(
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                &moved.id,
                object(json!({ "folder_id": moved.folder_id, "filename": moved.filename })),
            )
            .await?;
        Ok(moved)
    }

    async fn moved(&self, asset: Asset, folder_id: &str) -> Result<Asset, DomainError> {
        if asset.folder_id.as_deref() == Some(folder_id) {
            return Ok(asset);
        }
        let taken = self.assets.names_in_folder(Some(folder_id), &asset.space_id).await?;
        let filename = unique_filename(&asset.filename, &taken);
        let moved = asset.move_to(Some(folder_id.to_string()), self.clock.now(), Placement::Auto);
        if filename == asset.filename {
            Ok(moved)
        } else {
            let at = moved.updated_at;
            moved.rename(&filename, at)
        }
    }
}

/// The capture's local date (`taken_local`), else the UTC capture date, else the creation date.
///
/// A `taken_local` whose first ten characters are not an ISO date falls through to the next source.
pub fn local_date_of(asset: &Asset) -> NaiveDate {
    let metadata = &asset.metadata;
    if let Some(local) = metadata.taken_local.as_deref().filter(|value| !value.is_empty()) {
        let day: String = local.chars().take(10).collect();
        if let Ok(parsed) = NaiveDate::parse_from_str(&day, "%Y-%m-%d") {
            return parsed;
        }
    }
    if let Some(taken_at) = metadata.taken_at {
        return taken_at.date_naive();
    }
    asset.created_at.date_naive()
}

fn auto_photo(asset: &Asset) -> bool {
    asset.mode == AssetMode::Photos && asset.placement == Placement::Auto
}

/// In-memory fakes shared by the tests of `photo_placement`, `photo_versions`, `photos` and `backup`.
#[cfg(test)]
pub(crate) mod test_fakes {
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    use async_trait::async_trait;
    use chrono::{DateTime, Duration, TimeZone, Utc};
    use parking_lot::Mutex;
    use serde_json::{Map, Value, json};

    use bento_domain::asset_sources::AssetSource;
    use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, ProcessingState};
    use bento_domain::drive::{DriveItem, Folder};
    use bento_domain::errors::DomainError;
    use bento_domain::manifest::{ManifestEntityType, ManifestEvent, ManifestEventType};
    use bento_domain::photo_layout::Placement;
    use bento_domain::photo_time::CaptureSource;
    use bento_domain::photos::{Album, MemoryDay, TimelineFilterSpec, TimelineGroup, TimelineMonth};
    use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceScope};
    use bento_ports::manifest::ManifestJournalPort;
    use bento_ports::repositories::{
        AlbumRepositoryPort, AssetRepositoryPort, AssetSourceRepositoryPort, ClockPort, EditReplacement,
        FolderRepositoryPort, ListItemsOptions,
    };

    pub fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, hour, minute, 0).unwrap()
    }

    pub struct Clock {
        pub value: Mutex<DateTime<Utc>>,
    }

    impl Clock {
        pub fn at(value: DateTime<Utc>) -> Arc<Self> {
            Arc::new(Self {
                value: Mutex::new(value),
            })
        }

        pub fn set(&self, value: DateTime<Utc>) {
            *self.value.lock() = value;
        }

        pub fn advance(&self, delta: Duration) {
            let mut value = self.value.lock();
            *value = *value + delta;
        }
    }

    impl ClockPort for Clock {
        fn now(&self) -> DateTime<Utc> {
            *self.value.lock()
        }
    }

    pub struct PhotoOptions {
        pub filename: &'static str,
        pub folder_id: Option<&'static str>,
        pub taken_local: Option<&'static str>,
        pub placement: Placement,
        pub mode: AssetMode,
        pub sha: char,
    }

    impl Default for PhotoOptions {
        fn default() -> Self {
            Self {
                filename: "IMG_1.jpg",
                folder_id: None,
                taken_local: Some("2026-11-28T23:30:00.000000"),
                placement: Placement::Auto,
                mode: AssetMode::Photos,
                sha: 'a',
            }
        }
    }

    /// An indexed JPEG captured 2026-11-29T04:30Z at UTC-5.
    pub fn photo(asset_id: &str, created_at: DateTime<Utc>, options: PhotoOptions) -> Asset {
        let metadata = AssetMetadata {
            original_filename: options.filename.to_string(),
            mime_type: "image/jpeg".to_string(),
            size_bytes: 10,
            sha256: options.sha.to_string().repeat(64),
            taken_at: Some(at(2026, 11, 29, 4, 30)),
            exif: None,
            taken_offset_min: Some(-300),
            taken_local: options.taken_local.map(str::to_string),
            taken_source: Some(CaptureSource::ExifOffset),
            width: None,
            height: None,
            duration_ms: None,
            gps_lat: None,
            gps_lon: None,
            camera_make: None,
            camera_model: None,
            media_subtype: None,
            motion_video_bytes: None,
            thumbhash: None,
        };
        Asset {
            id: asset_id.to_string(),
            kind: AssetKind::Image,
            mode: options.mode,
            folder_id: options.folder_id.map(str::to_string),
            filename: options.filename.to_string(),
            metadata,
            processing_state: ProcessingState::Indexed,
            favorite: false,
            created_at,
            updated_at: created_at,
            deleted_at: None,
            origin: Some(AssetOrigin::Device),
            placement: options.placement,
            rotation: 0,
            replaced_by: None,
            space_id: PERSONAL_SPACE_ID.to_string(),
        }
    }

    #[derive(Default)]
    pub struct Assets {
        pub by_id: Mutex<HashMap<String, Asset>>,
        pub days: Mutex<Vec<MemoryDay>>,
        pub range_ids: Mutex<Vec<String>>,
        pub calls: Mutex<Vec<Value>>,
    }

    impl Assets {
        pub fn with(assets: Vec<Asset>) -> Arc<Self> {
            let fake = Self::default();
            for asset in assets {
                fake.by_id.lock().insert(asset.id.clone(), asset);
            }
            Arc::new(fake)
        }

        pub fn get_now(&self, asset_id: &str) -> Option<Asset> {
            self.by_id.lock().get(asset_id).cloned()
        }
    }

    #[async_trait]
    impl AssetRepositoryPort for Assets {
        async fn next_id(&self) -> Result<String, DomainError> {
            Ok(format!("asset_{}", self.by_id.lock().len() + 1))
        }

        async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError> {
            Ok(self.by_id.lock().get(asset_id).cloned())
        }

        async fn get_by_sha256(&self, sha256: &str) -> Result<Option<Asset>, DomainError> {
            Ok(self
                .by_id
                .lock()
                .values()
                .find(|asset| asset.metadata.sha256 == sha256 && !asset.is_deleted())
                .cloned())
        }

        async fn add(&self, asset: &Asset) -> Result<(), DomainError> {
            self.by_id.lock().insert(asset.id.clone(), asset.clone());
            Ok(())
        }

        async fn save(&self, asset: &Asset) -> Result<(), DomainError> {
            self.by_id.lock().insert(asset.id.clone(), asset.clone());
            Ok(())
        }

        async fn advance_processing_state(
            &self,
            _asset_id: &str,
            _state: ProcessingState,
            _at: DateTime<Utc>,
        ) -> Result<bool, DomainError> {
            unimplemented!("placing photos does not process them")
        }

        async fn set_thumbhash(&self, _: &str, _: &str, _: DateTime<Utc>) -> Result<bool, DomainError> {
            unimplemented!("placing photos does not process them")
        }

        async fn replace_with_edit(
            &self,
            old_id: &str,
            new_id: &str,
            filename: &str,
            at: DateTime<Utc>,
        ) -> Result<Option<EditReplacement>, DomainError> {
            let mut by_id = self.by_id.lock();
            let (Some(old), true) = (by_id.get(old_id).cloned(), by_id.contains_key(new_id)) else {
                return Ok(None);
            };
            let new = by_id.get_mut(new_id).expect("checked above");
            new.folder_id = old.folder_id.clone();
            new.favorite = old.favorite;
            new.placement = old.placement;
            new.metadata.taken_at = old.metadata.taken_at;
            new.metadata.taken_offset_min = old.metadata.taken_offset_min;
            new.metadata.taken_local = old.metadata.taken_local.clone();
            new.metadata.taken_source = old.metadata.taken_source;
            new.filename = filename.to_string();
            new.updated_at = at;
            let asset = new.clone();
            let stored_old = by_id.get_mut(old_id).expect("checked above");
            let trashed_old = !stored_old.is_deleted();
            if trashed_old {
                stored_old.deleted_at = Some(at);
            }
            if trashed_old || stored_old.replaced_by.as_deref() != Some(new_id) {
                stored_old.replaced_by = Some(new_id.to_string());
                stored_old.updated_at = at;
            }
            Ok(Some(EditReplacement { asset, trashed_old }))
        }

        async fn get_by_sha256_any(&self, sha256: &str, space_id: &str) -> Result<Option<Asset>, DomainError> {
            let by_id = self.by_id.lock();
            let mut matches: Vec<&Asset> = by_id
                .values()
                .filter(|asset| asset.metadata.sha256 == sha256 && asset.space_id == space_id)
                .collect();
            matches.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(matches
                .iter()
                .find(|asset| !asset.is_deleted())
                .or_else(|| matches.first())
                .map(|asset| (*asset).clone()))
        }

        async fn names_in_folder(
            &self,
            folder_id: Option<&str>,
            space_id: &str,
        ) -> Result<HashSet<String>, DomainError> {
            Ok(self
                .by_id
                .lock()
                .values()
                .filter(|asset| {
                    asset.folder_id.as_deref() == folder_id && asset.space_id == space_id && !asset.is_deleted()
                })
                .map(|asset| asset.filename.clone())
                .collect())
        }

        async fn list_photos_timeline(
            &self,
            _filter: &TimelineFilterSpec,
            _cursor: Option<&str>,
            _limit: i64,
        ) -> Result<(Vec<TimelineGroup>, Option<String>), DomainError> {
            Ok((Vec::new(), None))
        }

        async fn photos_month_index(&self, _filter: &TimelineFilterSpec) -> Result<Vec<TimelineMonth>, DomainError> {
            Ok(Vec::new())
        }

        async fn photo_ids_in_range(
            &self,
            filter: &TimelineFilterSpec,
            local_from: Option<&str>,
            local_to: Option<&str>,
            limit: i64,
        ) -> Result<Vec<String>, DomainError> {
            self.calls.lock().push(json!({
                "filter": filter.wire(),
                "local_from": local_from,
                "local_to": local_to,
                "limit": limit,
            }));
            Ok(self.range_ids.lock().clone())
        }

        async fn on_this_day(
            &self,
            month_day: &str,
            before_year: i64,
            limit_years: i64,
            _scope: &SpaceScope,
        ) -> Result<Vec<MemoryDay>, DomainError> {
            self.calls.lock().push(json!({
                "month_day": month_day,
                "before_year": before_year,
                "limit_years": limit_years,
            }));
            Ok(self.days.lock().clone())
        }
    }

    #[derive(Default)]
    pub struct Folders {
        pub by_id: Mutex<HashMap<String, Folder>>,
    }

    impl Folders {
        pub fn with(folders: Vec<Folder>) -> Arc<Self> {
            let fake = Self::default();
            for folder in folders {
                fake.by_id.lock().insert(folder.id.clone(), folder);
            }
            Arc::new(fake)
        }
    }

    #[async_trait]
    impl FolderRepositoryPort for Folders {
        async fn next_id(&self) -> Result<String, DomainError> {
            Ok(format!("folder_{}", self.by_id.lock().len() + 1))
        }

        async fn get(&self, folder_id: &str) -> Result<Option<Folder>, DomainError> {
            Ok(self
                .by_id
                .lock()
                .get(folder_id)
                .filter(|folder| !folder.is_deleted())
                .cloned())
        }

        async fn space_of(&self, folder_id: &str) -> Result<Option<String>, DomainError> {
            Ok(self.by_id.lock().get(folder_id).map(|folder| folder.space_id.clone()))
        }

        async fn add(&self, folder: &Folder) -> Result<(), DomainError> {
            let mut by_id = self.by_id.lock();
            assert!(!by_id.contains_key(&folder.id));
            by_id.insert(folder.id.clone(), folder.clone());
            Ok(())
        }

        async fn save(&self, folder: &Folder) -> Result<(), DomainError> {
            self.by_id.lock().insert(folder.id.clone(), folder.clone());
            Ok(())
        }

        async fn descendant_ids(&self, _folder_id: &str) -> Result<HashSet<String>, DomainError> {
            Ok(HashSet::new())
        }

        async fn list_items(
            &self,
            _folder_id: Option<&str>,
            _options: ListItemsOptions,
        ) -> Result<(Vec<DriveItem>, Option<String>), DomainError> {
            Ok((Vec::new(), None))
        }
    }

    pub type Event = (ManifestEventType, ManifestEntityType, String, Map<String, Value>);

    #[derive(Default)]
    pub struct Manifest {
        pub events: Mutex<Vec<Event>>,
    }

    impl Manifest {
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }
    }

    #[async_trait]
    impl ManifestJournalPort for Manifest {
        async fn next_id(&self) -> Result<String, DomainError> {
            Ok(format!("evt_{}", self.events.lock().len() + 1))
        }

        async fn append(
            &self,
            type_: ManifestEventType,
            entity_type: ManifestEntityType,
            entity_id: &str,
            payload: Map<String, Value>,
        ) -> Result<ManifestEvent, DomainError> {
            let mut events = self.events.lock();
            events.push((type_, entity_type, entity_id.to_string(), payload.clone()));
            Ok(ManifestEvent {
                id: format!("evt_{}", events.len()),
                type_,
                entity_type,
                entity_id: entity_id.to_string(),
                payload,
                created_at: at(2026, 11, 29, 12, 0),
            })
        }

        async fn export_jsonl(&self) -> Result<(), DomainError> {
            Ok(())
        }
    }

    #[derive(Default)]
    pub struct Albums {
        pub by_id: Mutex<HashMap<String, Album>>,
    }

    impl Albums {
        pub fn with(albums: Vec<Album>) -> Arc<Self> {
            let fake = Self::default();
            for album in albums {
                fake.by_id.lock().insert(album.id.clone(), album);
            }
            Arc::new(fake)
        }
    }

    #[async_trait]
    impl AlbumRepositoryPort for Albums {
        async fn next_id(&self) -> Result<String, DomainError> {
            Ok(format!("album_{}", self.by_id.lock().len() + 1))
        }

        async fn get(&self, album_id: &str) -> Result<Option<Album>, DomainError> {
            Ok(self.by_id.lock().get(album_id).cloned())
        }

        async fn add(&self, album: &Album) -> Result<(), DomainError> {
            self.by_id.lock().insert(album.id.clone(), album.clone());
            Ok(())
        }

        async fn save(&self, album: &Album) -> Result<(), DomainError> {
            self.by_id.lock().insert(album.id.clone(), album.clone());
            Ok(())
        }

        async fn list(
            &self,
            _cursor: Option<&str>,
            _limit: i64,
            scope: &SpaceScope,
        ) -> Result<(Vec<Album>, Option<String>), DomainError> {
            let mut albums: Vec<Album> = self
                .by_id
                .lock()
                .values()
                .filter(|album| scope.includes(&album.space_id))
                .cloned()
                .collect();
            albums.sort_by(|a, b| a.id.cmp(&b.id));
            Ok((albums, None))
        }
    }

    #[derive(Default)]
    pub struct Sources {
        pub rows: Mutex<Vec<AssetSource>>,
        pub copies: Mutex<Vec<(String, String)>>,
    }

    impl Sources {
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }
    }

    #[async_trait]
    impl AssetSourceRepositoryPort for Sources {
        async fn add(&self, source: &AssetSource) -> Result<(), DomainError> {
            self.rows.lock().push(source.clone());
            Ok(())
        }

        async fn for_asset(&self, asset_id: &str) -> Result<Vec<AssetSource>, DomainError> {
            Ok(self
                .rows
                .lock()
                .iter()
                .filter(|row| row.asset_id == asset_id)
                .cloned()
                .collect())
        }

        async fn copy(&self, from_asset_id: &str, to_asset_id: &str) -> Result<(), DomainError> {
            self.copies
                .lock()
                .push((from_asset_id.to_string(), to_asset_id.to_string()));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_fakes::*;
    use super::*;
    use bento_domain::spaces::PERSONAL_SPACE_ID;
    use chrono::{DateTime, Utc};

    fn now() -> DateTime<Utc> {
        at(2026, 11, 29, 12, 0)
    }

    fn service(assets: Arc<Assets>, folders: Arc<Folders>, manifest: Arc<Manifest>) -> PhotoPlacementService {
        PhotoPlacementService::new(folders, assets, manifest, Clock::at(now()))
    }

    fn day(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[tokio::test]
    async fn folder_for_creates_three_folders_once_with_manifest_events() {
        let (assets, folders, manifest) = (Assets::with(vec![]), Folders::with(vec![]), Manifest::new());
        let placement = service(assets, folders.clone(), manifest.clone());
        let date = day(2026, 11, 28);

        let month = placement.folder_for(PERSONAL_SPACE_ID, date).await.unwrap();
        let again = placement.folder_for(PERSONAL_SPACE_ID, date).await.unwrap();

        let (root_id, year_id, month_id) = photo_folder_ids(PERSONAL_SPACE_ID, date);
        assert_eq!(month, month_id);
        assert_eq!(again, month_id);
        let by_id = folders.by_id.lock();
        assert_eq!(by_id[&root_id].name, "Fotos");
        assert_eq!(by_id[&root_id].parent_id, None);
        assert_eq!(by_id[&year_id].name, "2026");
        assert_eq!(by_id[&year_id].parent_id.as_deref(), Some(root_id.as_str()));
        assert_eq!(by_id[&month_id].name, "2026-11 noviembre");
        assert_eq!(by_id[&month_id].parent_id.as_deref(), Some(year_id.as_str()));
        let events = manifest.events.lock().clone();
        assert_eq!(
            events,
            vec![
                (
                    ManifestEventType::FolderCreated,
                    ManifestEntityType::Folder,
                    root_id.clone(),
                    object(json!({"name": "Fotos", "parent_id": null}))
                ),
                (
                    ManifestEventType::FolderCreated,
                    ManifestEntityType::Folder,
                    year_id.clone(),
                    object(json!({"name": "2026", "parent_id": root_id}))
                ),
                (
                    ManifestEventType::FolderCreated,
                    ManifestEntityType::Folder,
                    month_id.clone(),
                    object(json!({"name": "2026-11 noviembre", "parent_id": year_id}))
                ),
            ]
        );
    }

    #[tokio::test]
    async fn folder_for_keeps_renamed_folders_and_revives_trashed_ones() {
        let date = day(2026, 1, 5);
        let (root_id, year_id, month_id) = photo_folder_ids(PERSONAL_SPACE_ID, date);
        let folder = |id: &str, name: &str, parent: Option<&str>, deleted: bool| Folder {
            id: id.to_string(),
            name: name.to_string(),
            parent_id: parent.map(str::to_string),
            created_at: now(),
            updated_at: now(),
            deleted_at: if deleted { Some(now()) } else { None },
            space_id: PERSONAL_SPACE_ID.to_string(),
            pin_position: None,
        };
        let folders = Folders::with(vec![
            folder(&root_id, "Mis fotos", None, false),
            folder(&year_id, "2026", Some(&root_id), true),
        ]);
        let manifest = Manifest::new();
        service(Assets::with(vec![]), folders.clone(), manifest.clone())
            .folder_for(PERSONAL_SPACE_ID, date)
            .await
            .unwrap();
        assert_eq!(folders.by_id.lock()[&root_id].name, "Mis fotos");
        assert_eq!(folders.by_id.lock()[&year_id].deleted_at, None);
        let ids: Vec<String> = manifest.events.lock().iter().map(|event| event.2.clone()).collect();
        assert_eq!(ids, vec![year_id, month_id]);
    }

    #[tokio::test]
    async fn place_new_uses_local_date_and_unique_name() {
        let (_, _, month_id) = photo_folder_ids(PERSONAL_SPACE_ID, day(2026, 11, 28));
        let month: &'static str = Box::leak(month_id.clone().into_boxed_str());
        let assets = Assets::with(vec![photo(
            "x",
            now(),
            PhotoOptions {
                folder_id: Some(month),
                ..Default::default()
            },
        )]);
        let placed = service(assets.clone(), Folders::with(vec![]), Manifest::new())
            .place_new(photo("new", now(), PhotoOptions::default()))
            .await
            .unwrap();
        assert_eq!(placed.folder_id.as_deref(), Some(month_id.as_str())); // local date, not the UTC date (29th)
        assert_eq!(placed.filename, "IMG_1 (2).jpg");
        assert_eq!(placed.placement, Placement::Auto);
        assert!(assets.get_now("new").is_none()); // not persisted by place_new
    }

    #[tokio::test]
    async fn two_devices_place_photos_of_a_shared_space_in_the_same_folders() {
        let shared = |id: &str| Asset {
            space_id: "spc_a".to_string(),
            ..photo(id, now(), PhotoOptions::default())
        };
        let mut trees = Vec::new();
        for (device, at) in [("one", now()), ("two", now() + chrono::Duration::hours(3))] {
            let folders = Folders::with(vec![]);
            let assets = Assets::with(vec![]);
            let placement = PhotoPlacementService::new(folders.clone(), assets, Manifest::new(), Clock::at(at));
            let placed = placement.place_new(shared(device)).await.unwrap();
            // The same date in the personal space goes to a tree of its own.
            let mine = placement
                .place_new(photo("mine", now(), PhotoOptions::default()))
                .await
                .unwrap();
            assert_ne!(placed.folder_id, mine.folder_id);
            let mut tree: Vec<(String, String, Option<String>)> = folders
                .by_id
                .lock()
                .values()
                .filter(|folder| folder.space_id == "spc_a")
                .map(|folder| (folder.id.clone(), folder.name.clone(), folder.parent_id.clone()))
                .collect();
            tree.sort();
            assert_eq!(tree.len(), 3);
            assert_eq!(folders.by_id.lock().len(), 6);
            trees.push((placed.folder_id, tree));
        }
        assert_eq!(trees[0], trees[1]);
    }

    #[tokio::test]
    async fn place_new_leaves_manual_and_drive_assets() {
        let placement = service(Assets::with(vec![]), Folders::with(vec![]), Manifest::new());
        let manual = photo(
            "m",
            now(),
            PhotoOptions {
                placement: Placement::Manual,
                ..Default::default()
            },
        );
        let drive = photo(
            "d",
            now(),
            PhotoOptions {
                mode: AssetMode::Drive,
                ..Default::default()
            },
        );
        assert_eq!(placement.place_new(manual.clone()).await.unwrap(), manual);
        assert_eq!(placement.place_new(drive.clone()).await.unwrap(), drive);
    }

    #[test]
    fn local_date_falls_back_to_utc_then_creation() {
        assert_eq!(
            local_date_of(&photo(
                "a",
                now(),
                PhotoOptions {
                    taken_local: None,
                    ..Default::default()
                }
            )),
            day(2026, 11, 29)
        );
        let mut bare = photo(
            "b",
            now(),
            PhotoOptions {
                taken_local: None,
                ..Default::default()
            },
        );
        bare.metadata.taken_at = None;
        assert_eq!(local_date_of(&bare), now().date_naive());
    }

    #[tokio::test]
    async fn replace_after_date_edit_moves_auto_only() {
        let (_, _, old_month) = photo_folder_ids(PERSONAL_SPACE_ID, day(2026, 11, 28));
        let old_month: &'static str = Box::leak(old_month.into_boxed_str());
        let (assets, folders, manifest) = (Assets::with(vec![]), Folders::with(vec![]), Manifest::new());
        let placement = service(assets.clone(), folders, manifest.clone());
        let edited = photo(
            "a",
            now(),
            PhotoOptions {
                folder_id: Some(old_month),
                taken_local: Some("2025-03-01T10:00:00.000000"),
                ..Default::default()
            },
        );

        let moved = placement.replace_after_date_edit(edited).await.unwrap();

        let (_, _, new_month) = photo_folder_ids(PERSONAL_SPACE_ID, day(2025, 3, 1));
        assert_eq!(moved.folder_id.as_deref(), Some(new_month.as_str()));
        assert_eq!(assets.get_now("a"), Some(moved.clone()));
        assert_eq!(
            manifest.events.lock().last().cloned(),
            Some((
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                "a".to_string(),
                object(json!({"folder_id": moved.folder_id, "filename": "IMG_1.jpg"})),
            ))
        );
        let manual = photo(
            "m",
            now(),
            PhotoOptions {
                folder_id: Some("folder_mine"),
                placement: Placement::Manual,
                taken_local: Some("2020-01-01T00:00:00.000000"),
                ..Default::default()
            },
        );
        assert_eq!(placement.replace_after_date_edit(manual.clone()).await.unwrap(), manual);
    }
}

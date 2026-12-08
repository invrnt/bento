//! Port of `bento/application/drive.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Drive use cases: folders (create, rename, move, trash), listing, and renaming, moving or trashing files.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use bento_domain::assets::Asset;
use bento_domain::drive::{DriveItem, DriveSort, Folder, SortOrder};
use bento_domain::errors::DomainError;
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::photo_layout::Placement;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort, FolderRepositoryPort, ListItemsOptions};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateFolderCommand {
    pub name: String,
    pub parent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameFolderCommand {
    pub folder_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveFolderCommand {
    pub folder_id: String,
    pub parent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAssetCommand {
    pub asset_id: String,
    pub filename: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveAssetCommand {
    pub asset_id: String,
    pub folder_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListDriveItemsQuery {
    pub folder_id: Option<String>,
    pub cursor: Option<String>,
    /// Python default: `50`.
    pub limit: i64,
    pub sort: Option<DriveSort>,
    pub order: Option<SortOrder>,
}

impl Default for ListDriveItemsQuery {
    fn default() -> Self {
        Self {
            folder_id: None,
            cursor: None,
            limit: 50,
            sort: None,
            order: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListDriveItemsResult {
    pub items: Vec<DriveItem>,
    pub next_cursor: Option<String>,
}

fn payload(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

pub struct DriveUseCases {
    assets: Arc<dyn AssetRepositoryPort>,
    folders: Arc<dyn FolderRepositoryPort>,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
}

impl DriveUseCases {
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        folders: Arc<dyn FolderRepositoryPort>,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            assets,
            folders,
            manifest,
            clock,
        }
    }

    pub async fn create_folder(&self, command: CreateFolderCommand) -> Result<Folder, DomainError> {
        if let Some(parent_id) = &command.parent_id {
            if self.folders.get(parent_id).await?.is_none() {
                return Err(DomainError::folder_not_found(parent_id.clone()));
            }
        }
        let now = self.clock.now();
        let folder = Folder {
            id: self.folders.next_id().await?,
            name: command.name,
            parent_id: command.parent_id,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            space_id: PERSONAL_SPACE_ID.to_string(),
            pin_position: None,
        }
        .checked()?;
        self.folders.add(&folder).await?;
        self.manifest
            .append(
                ManifestEventType::FolderCreated,
                ManifestEntityType::Folder,
                &folder.id,
                payload(json!({"name": folder.name, "parent_id": folder.parent_id})),
            )
            .await?;
        Ok(folder)
    }

    pub async fn list_items(&self, query: ListDriveItemsQuery) -> Result<ListDriveItemsResult, DomainError> {
        if let Some(folder_id) = &query.folder_id {
            if self.folders.get(folder_id).await?.is_none() {
                return Err(DomainError::folder_not_found(folder_id.clone()));
            }
        }
        let (items, next_cursor) = self
            .folders
            .list_items(
                query.folder_id.as_deref(),
                ListItemsOptions {
                    cursor: query.cursor,
                    limit: query.limit,
                    sort: query.sort,
                    order: query.order,
                },
            )
            .await?;
        Ok(ListDriveItemsResult { items, next_cursor })
    }

    pub async fn rename_folder(&self, command: RenameFolderCommand) -> Result<Folder, DomainError> {
        let folder = self.require_folder(&command.folder_id).await?;
        let updated = folder.rename(&command.name, self.clock.now())?;
        self.folders.save(&updated).await?;
        Ok(updated)
    }

    pub async fn move_folder(&self, command: MoveFolderCommand) -> Result<Folder, DomainError> {
        let folder = self.require_folder(&command.folder_id).await?;
        if let Some(parent_id) = &command.parent_id {
            if self.folders.get(parent_id).await?.is_none() {
                return Err(DomainError::folder_not_found(parent_id.clone()));
            }
        }
        let descendants = self.folders.descendant_ids(&folder.id).await?;
        let updated = folder.move_to(command.parent_id.as_deref(), &descendants, self.clock.now())?;
        self.folders.save(&updated).await?;
        self.manifest
            .append(
                ManifestEventType::FolderMoved,
                ManifestEntityType::Folder,
                &updated.id,
                payload(json!({"parent_id": updated.parent_id})),
            )
            .await?;
        Ok(updated)
    }

    pub async fn rename_asset(&self, command: UpdateAssetCommand) -> Result<Asset, DomainError> {
        let asset = self.require_asset(&command.asset_id).await?;
        let updated = asset.rename(&command.filename, self.clock.now())?;
        self.assets.save(&updated).await?;
        self.manifest
            .append(
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                &updated.id,
                payload(json!({"filename": updated.filename})),
            )
            .await?;
        Ok(updated)
    }

    pub async fn move_asset(&self, command: MoveAssetCommand) -> Result<Asset, DomainError> {
        let asset = self.require_asset(&command.asset_id).await?;
        if let Some(folder_id) = &command.folder_id {
            if self.folders.get(folder_id).await?.is_none() {
                return Err(DomainError::folder_not_found(folder_id.clone()));
            }
        }
        let updated = asset.move_to(command.folder_id.clone(), self.clock.now(), Placement::Manual);
        self.assets.save(&updated).await?;
        self.manifest
            .append(
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                &updated.id,
                payload(json!({"folder_id": updated.folder_id})),
            )
            .await?;
        Ok(updated)
    }

    pub async fn delete_asset(&self, asset_id: &str) -> Result<Asset, DomainError> {
        let asset = self.require_asset(asset_id).await?;
        let updated = asset.mark_deleted(self.clock.now());
        self.assets.save(&updated).await?;
        self.manifest
            .append(
                ManifestEventType::AssetDeleted,
                ManifestEntityType::Asset,
                &updated.id,
                Map::new(),
            )
            .await?;
        Ok(updated)
    }

    pub async fn delete_folder(&self, folder_id: &str) -> Result<Folder, DomainError> {
        let folder = self.require_folder(folder_id).await?;
        let updated = folder.mark_deleted(self.clock.now());
        self.folders.save(&updated).await?;
        Ok(updated)
    }

    async fn require_asset(&self, asset_id: &str) -> Result<Asset, DomainError> {
        self.assets
            .get(asset_id)
            .await?
            .ok_or_else(|| DomainError::asset_not_found(asset_id))
    }

    async fn require_folder(&self, folder_id: &str) -> Result<Folder, DomainError> {
        self.folders
            .get(folder_id)
            .await?
            .ok_or_else(|| DomainError::folder_not_found(folder_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo_placement::test_fakes::{Assets, Clock, Folders, Manifest, PhotoOptions, at, photo};

    fn folder(id: &str, name: &str, parent: Option<&str>) -> Folder {
        Folder::new(
            id,
            name,
            parent.map(str::to_string),
            at(2026, 1, 1, 0, 0),
            at(2026, 1, 1, 0, 0),
        )
        .unwrap()
    }

    fn world(folders: Vec<Folder>, assets: Vec<Asset>) -> (DriveUseCases, Arc<Folders>, Arc<Assets>, Arc<Manifest>) {
        let folders = Folders::with(folders);
        let assets = Assets::with(assets);
        let manifest = Manifest::new();
        let drive = DriveUseCases::new(
            assets.clone(),
            folders.clone(),
            manifest.clone(),
            Clock::at(at(2026, 2, 1, 0, 0)),
        );
        (drive, folders, assets, manifest)
    }

    #[tokio::test]
    async fn create_folder_checks_parent_and_records_manifest() {
        let (drive, folders, _, manifest) = world(vec![folder("folder_a", "Docs", None)], vec![]);
        let created = drive
            .create_folder(CreateFolderCommand {
                name: "Nuevo".into(),
                parent_id: Some("folder_a".into()),
            })
            .await
            .unwrap();
        assert_eq!(created.parent_id.as_deref(), Some("folder_a"));
        assert!(folders.by_id.lock().contains_key(&created.id));
        let events = manifest.events.lock();
        assert_eq!(events[0].0, ManifestEventType::FolderCreated);
        assert_eq!(events[0].3["name"], json!("Nuevo"));
        drop(events);
        let missing = drive
            .create_folder(CreateFolderCommand {
                name: "x".into(),
                parent_id: Some("nope".into()),
            })
            .await
            .unwrap_err();
        assert_eq!(missing.code, "folder_not_found");
        let blank = drive
            .create_folder(CreateFolderCommand {
                name: "  ".into(),
                parent_id: None,
            })
            .await
            .unwrap_err();
        assert_eq!(blank.code, "validation_failed");
    }

    #[tokio::test]
    async fn folders_cannot_move_into_their_descendants_or_themselves() {
        let (drive, _, _, _) = world(
            vec![folder("folder_a", "A", None), folder("folder_b", "B", Some("folder_a"))],
            vec![],
        );
        let error = drive
            .move_folder(MoveFolderCommand {
                folder_id: "folder_a".into(),
                parent_id: Some("folder_a".into()),
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, "invalid_folder_move");
        let moved = drive
            .move_folder(MoveFolderCommand {
                folder_id: "folder_b".into(),
                parent_id: None,
            })
            .await
            .unwrap();
        assert_eq!(moved.parent_id, None);
    }

    #[tokio::test]
    async fn assets_are_renamed_moved_and_trashed() {
        let asset = photo("asset_1", at(2026, 1, 1, 0, 0), PhotoOptions::default());
        let (drive, _, assets, manifest) = world(vec![folder("folder_a", "Docs", None)], vec![asset]);
        let renamed = drive
            .rename_asset(UpdateAssetCommand {
                asset_id: "asset_1".into(),
                filename: "nuevo.jpg".into(),
            })
            .await
            .unwrap();
        assert_eq!(renamed.filename, "nuevo.jpg");
        let moved = drive
            .move_asset(MoveAssetCommand {
                asset_id: "asset_1".into(),
                folder_id: Some("folder_a".into()),
            })
            .await
            .unwrap();
        assert_eq!(
            (moved.folder_id.as_deref(), moved.placement),
            (Some("folder_a"), Placement::Manual)
        );
        let trashed = drive.delete_asset("asset_1").await.unwrap();
        assert!(trashed.is_deleted());
        assert!(assets.get_now("asset_1").unwrap().is_deleted());
        let kinds: Vec<ManifestEventType> = manifest.events.lock().iter().map(|event| event.0).collect();
        assert_eq!(
            kinds,
            vec![
                ManifestEventType::AssetUpdated,
                ManifestEventType::AssetUpdated,
                ManifestEventType::AssetDeleted
            ]
        );
        let missing = drive.delete_asset("nope").await.unwrap_err();
        assert_eq!(missing.code, "asset_not_found");
    }

    #[tokio::test]
    async fn delete_folder_marks_it_deleted() {
        let (drive, folders, _, _) = world(vec![folder("folder_a", "Docs", None)], vec![]);
        let deleted = drive.delete_folder("folder_a").await.unwrap();
        assert!(deleted.is_deleted());
        assert!(folders.by_id.lock()["folder_a"].is_deleted());
        assert_eq!(
            drive.delete_folder("folder_a").await.unwrap_err().code,
            "folder_not_found"
        );
    }
}

//! Copy and move between spaces (contract `api/shared-spaces-contract.md` § 7).
//!
//! One `space_transfer` job copies one file; files are read one at a time and streamed, never loaded. What each item
//! went through is written before and after every step, so a second attempt completes what the first one left:
//!
//! - The id of the copy is chosen when the transfer is created. An attempt finds the copy of the previous one by it.
//! - The bytes are looked up in the target first: a file it already has is the copy, and nothing is stored.
//! - A moved original goes to its trash only once the copy is **durable**: live in a target space that is still open
//!   here, with its original confirmed in the Telegram channel of that space. Until then the item is `stored`, and
//!   whatever goes wrong leaves the original where it was.
//!
//! `settle` closes what waited for an upload, a lost job or a stopped process; the worker calls it after every upload
//! and every so often.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Duration;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use bento_domain::assets::Asset;
use bento_domain::details;
use bento_domain::errors::{ASSET_NOT_FOUND, DomainError, FOLDER_NOT_FOUND, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::space_transfer::{
    MAX_TRANSFER_FAILURES, MAX_TRANSFER_IDS, SPACE_TRANSFER_COPY_GONE, SPACE_TRANSFER_NOT_FOUND,
    SPACE_TRANSFER_UPLOAD_FAILED, SpaceTransfer, StoredCopy, TRANSFER_RETENTION_DAYS, TransferCounts, TransferFolder,
    TransferItem, TransferItemStatus, TransferMode, TransferState,
};
use bento_domain::spaces::{SPACE_ID_PARAM, SPACE_MISMATCH, SPACE_NOT_FOUND, require_same_space};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort, NewJob};
use bento_ports::repositories::{AlbumRepositoryPort, AssetRepositoryPort, ClockPort, FolderRepositoryPort};
use bento_ports::space_transfers::SpaceTransferRepositoryPort;

use crate::content::AssetContentService;
use crate::drive::{CreateFolderCommand, DriveUseCases, MoveAssetCommand};
use crate::ingestion::assets::AssetIngestionService;
use crate::spaces::access::SpaceAccess;
use crate::storage_pipeline::{REMOTE_UPLOAD_MAX_ATTEMPTS, REMOTE_UPLOAD_PRIORITY_ORIGINAL};
use crate::trash::TrashService;
use crate::upload::{CopiedAsset, UploadAssetCommand};
use crate::work::DISK_FULL_CODE;

/// `details.reason` of a transfer that cannot start (`validation_failed`).
pub const REASON_NOTHING_SELECTED: &str = "nothing_selected";
pub const REASON_TOO_MANY_IDS: &str = "too_many_ids";
pub const REASON_SAME_SPACE: &str = "same_space";

/// Moves checked per [`SpaceTransferService::settle`].
const SETTLE_LIMIT: usize = 500;

/// Failures another attempt would only repeat.
const PERMANENT: [&str; 7] = [
    ASSET_NOT_FOUND,
    FOLDER_NOT_FOUND,
    SPACE_NOT_FOUND,
    SPACE_MISMATCH,
    DISK_FULL_CODE,
    INTEGRITY_FAILED,
    VALIDATION_FAILED,
];

const RUNNABLE: [TransferItemStatus; 3] = [
    TransferItemStatus::Pending,
    TransferItemStatus::Copying,
    TransferItemStatus::Failed,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartTransferCommand {
    pub asset_ids: Vec<String>,
    pub folder_ids: Vec<String>,
    pub target_space_id: String,
    pub target_folder_id: Option<String>,
    pub target_album_id: Option<String>,
    pub mode: TransferMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedTransfer {
    pub transfer_id: String,
    /// Files it will copy, those inside the folders included.
    pub accepted: i64,
}

/// A transfer as clients see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferView {
    pub transfer: SpaceTransfer,
    pub state: TransferState,
    pub counts: TransferCounts,
    /// At most [`MAX_TRANSFER_FAILURES`].
    pub failures: Vec<TransferItem>,
    pub undoable: bool,
}

pub struct SpaceTransferDeps {
    pub transfers: Arc<dyn SpaceTransferRepositoryPort>,
    pub assets: Arc<dyn AssetRepositoryPort>,
    pub folders: Arc<dyn FolderRepositoryPort>,
    pub albums: Arc<dyn AlbumRepositoryPort>,
    pub content: Arc<AssetContentService>,
    pub ingestion: Arc<AssetIngestionService>,
    pub drive: Arc<DriveUseCases>,
    pub trash: Arc<TrashService>,
    pub jobs: Arc<dyn JobQueuePort>,
    pub clock: Arc<dyn ClockPort>,
    pub spaces: SpaceAccess,
    /// Originals that are only in the cloud are downloaded here, and nothing else is.
    pub temp_dir: PathBuf,
    /// Free disk space, when the device knows it.
    pub free_bytes: Arc<dyn Fn() -> Option<i64> + Send + Sync>,
    pub next_id: Arc<dyn Fn() -> String + Send + Sync>,
}

pub struct SpaceTransferService {
    deps: SpaceTransferDeps,
    /// One file at a time: two copies at once would need the disk space of both.
    copying: Mutex<()>,
    /// Trashing originals and undoing look at the same items.
    settling: Mutex<()>,
    leftovers_removed: AtomicBool,
}

fn not_found(transfer_id: &str) -> DomainError {
    DomainError::new(
        SPACE_TRANSFER_NOT_FOUND,
        "Transfer not found",
        details! {"transfer_id" => transfer_id},
    )
}

fn refused(message: &str, reason: &str) -> DomainError {
    DomainError::validation_failed(message, details! {"reason" => reason})
}

fn unique(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|id| !id.trim().is_empty() && seen.insert(id.as_str()))
        .cloned()
        .collect()
}

/// What is already gone needs no trashing.
fn already_gone(result: Result<(), DomainError>) -> Result<(), DomainError> {
    match result {
        Err(error) if error.is(ASSET_NOT_FOUND) || error.is(FOLDER_NOT_FOUND) => Ok(()),
        other => other,
    }
}

fn job_for(item: &TransferItem, target_space_id: &str) -> NewJob {
    let mut payload = Map::new();
    payload.insert("transfer_id".into(), json!(item.transfer_id));
    payload.insert("idx".into(), json!(item.idx));
    payload.insert(SPACE_ID_PARAM.into(), json!(target_space_id));
    NewJob {
        r#type: JobType::SpaceTransfer,
        priority: REMOTE_UPLOAD_PRIORITY_ORIGINAL,
        payload,
        options: EnqueueOptions {
            asset_id: Some(item.source_asset_id.clone()),
            max_attempts: REMOTE_UPLOAD_MAX_ATTEMPTS,
        },
    }
}

impl SpaceTransferService {
    pub fn new(deps: SpaceTransferDeps) -> Self {
        Self {
            deps,
            copying: Mutex::new(()),
            settling: Mutex::new(()),
            leftovers_removed: AtomicBool::new(false),
        }
    }

    pub async fn start(&self, command: StartTransferCommand) -> Result<StartedTransfer, DomainError> {
        let deps = &self.deps;
        let asset_ids = unique(&command.asset_ids);
        let folder_ids = unique(&command.folder_ids);
        let named = asset_ids.len() + folder_ids.len();
        if named == 0 {
            return Err(refused("Choose what to copy or move", REASON_NOTHING_SELECTED));
        }
        if named > MAX_TRANSFER_IDS {
            return Err(refused("Too many items in one transfer", REASON_TOO_MANY_IDS));
        }

        let (files, source_space) = self.selected(&asset_ids, &folder_ids).await?;
        let target_folder = match &command.target_folder_id {
            Some(folder_id) => Some(
                deps.folders
                    .get(folder_id)
                    .await?
                    .ok_or_else(|| DomainError::folder_not_found(folder_id))?,
            ),
            None => None,
        };
        if command.target_space_id.trim().is_empty() {
            return Err(DomainError::space_not_found(&command.target_space_id));
        }
        let target_space = deps
            .spaces
            .target(
                Some(&command.target_space_id),
                target_folder.as_ref().map(|folder| folder.space_id.as_str()),
            )
            .await?;
        if let Some(album_id) = &command.target_album_id {
            let album = deps
                .albums
                .get(album_id)
                .await?
                .ok_or_else(|| DomainError::album_not_found(album_id))?;
            require_same_space(&target_space, &album.space_id)?;
        }
        if source_space == target_space {
            return Err(refused("Choose another space", REASON_SAME_SPACE));
        }
        if command.mode == TransferMode::Move {
            deps.spaces.require_writable(&source_space).await?;
        }

        let now = deps.clock.now();
        let transfer = SpaceTransfer {
            id: (deps.next_id)(),
            mode: command.mode,
            source_space_id: source_space,
            target_space_id: target_space,
            target_album_id: command.target_album_id,
            created_at: now,
            updated_at: now,
            cancelled_at: None,
            finished_at: None,
            undone_at: None,
        };
        let folders = self
            .recreate_folders(&transfer, &folder_ids, command.target_folder_id.as_deref())
            .await?;
        let items = self
            .plan(&transfer, files, &folders, command.target_folder_id.as_deref())
            .await?;
        deps.transfers.create(&transfer, &items, &folders).await?;
        // A process that stops here leaves items without a job: `settle` queues them.
        let jobs = items
            .iter()
            .map(|item| job_for(item, &transfer.target_space_id))
            .collect();
        deps.jobs.enqueue_many(jobs).await?;
        if items.is_empty() {
            let _settling = self.settling.lock().await;
            self.close(&transfer.id).await?;
        }
        Ok(StartedTransfer {
            transfer_id: transfer.id,
            accepted: items.len() as i64,
        })
    }

    /// The live files named one by one and the space everything is in.
    async fn selected(
        &self,
        asset_ids: &[String],
        folder_ids: &[String],
    ) -> Result<(Vec<String>, String), DomainError> {
        let mut spaces = BTreeSet::new();
        for asset_id in asset_ids {
            let asset = self
                .deps
                .assets
                .get(asset_id)
                .await?
                .ok_or_else(|| DomainError::asset_not_found(asset_id))?;
            spaces.insert(asset.space_id);
        }
        for folder_id in folder_ids {
            let folder = self
                .deps
                .folders
                .get(folder_id)
                .await?
                .ok_or_else(|| DomainError::folder_not_found(folder_id))?;
            spaces.insert(folder.space_id);
        }
        for space_id in &spaces {
            self.deps.spaces.require_mounted(space_id).await?;
        }
        let mut spaces = spaces.into_iter();
        let source = spaces.next().unwrap_or_default();
        if let Some(other) = spaces.next() {
            require_same_space(&source, &other)?;
        }
        Ok((asset_ids.to_vec(), source))
    }

    /// The folders of the selected trees in the target, found by name or created, each after its parent.
    async fn recreate_folders(
        &self,
        transfer: &SpaceTransfer,
        folder_ids: &[String],
        target_folder_id: Option<&str>,
    ) -> Result<Vec<TransferFolder>, DomainError> {
        let deps = &self.deps;
        // A folder inside another selected one goes with it.
        let mut inside = HashSet::new();
        for folder_id in folder_ids {
            if !inside.contains(folder_id) {
                inside.extend(deps.folders.descendant_ids(folder_id).await?);
            }
        }
        let roots: Vec<String> = folder_ids
            .iter()
            .filter(|folder_id| !inside.contains(*folder_id))
            .cloned()
            .collect();
        let mut targets: HashMap<String, String> = HashMap::new();
        let mut created_ids: HashSet<String> = HashSet::new();
        let mut folders = Vec::new();
        for folder in deps.transfers.tree(&roots).await? {
            let parent = match folder.parent_id.as_ref().and_then(|parent| targets.get(parent)) {
                Some(parent) => Some(parent.clone()),
                None => target_folder_id.map(str::to_string),
            };
            // Nothing is inside a folder that was just created.
            let existing = match &parent {
                Some(parent) if created_ids.contains(parent) => None,
                parent => {
                    deps.transfers
                        .find_child(&transfer.target_space_id, parent.as_deref(), &folder.name)
                        .await?
                }
            };
            let created = existing.is_none();
            let target_id = match existing {
                Some(existing) => existing,
                None => {
                    deps.drive
                        .create_folder(CreateFolderCommand {
                            name: folder.name.clone(),
                            parent_id: parent,
                            space_id: Some(transfer.target_space_id.clone()),
                        })
                        .await?
                        .id
                }
            };
            if created {
                created_ids.insert(target_id.clone());
            }
            targets.insert(folder.id.clone(), target_id.clone());
            folders.push(TransferFolder {
                transfer_id: transfer.id.clone(),
                idx: folders.len() as i64,
                source_folder_id: folder.id,
                target_folder_id: target_id,
                created,
                trashed: false,
            });
        }
        Ok(folders)
    }

    async fn plan(
        &self,
        transfer: &SpaceTransfer,
        files: Vec<String>,
        folders: &[TransferFolder],
        target_folder_id: Option<&str>,
    ) -> Result<Vec<TransferItem>, DomainError> {
        let targets: HashMap<&str, &str> = folders
            .iter()
            .map(|folder| (folder.source_folder_id.as_str(), folder.target_folder_id.as_str()))
            .collect();
        let sources: Vec<String> = folders.iter().map(|folder| folder.source_folder_id.clone()).collect();
        let nested = self.deps.transfers.files_in(&sources).await?;
        let in_tree: HashSet<String> = nested.iter().map(|(asset_id, _)| asset_id.clone()).collect();
        let mut wanted: Vec<(String, Option<String>)> = files
            .into_iter()
            .filter(|asset_id| !in_tree.contains(asset_id))
            .map(|asset_id| (asset_id, target_folder_id.map(str::to_string)))
            .collect();
        for (asset_id, folder_id) in nested {
            let target = targets.get(folder_id.as_str()).map(|target| target.to_string());
            wanted.push((asset_id, target));
        }
        let mut items = Vec::with_capacity(wanted.len());
        for (idx, (source_asset_id, target_folder_id)) in wanted.into_iter().enumerate() {
            items.push(TransferItem {
                transfer_id: transfer.id.clone(),
                idx: idx as i64,
                source_asset_id,
                target_folder_id,
                copy_asset_id: self.deps.assets.next_id().await?,
                created: false,
                status: TransferItemStatus::Pending,
                error: None,
            });
        }
        Ok(items)
    }

    pub async fn get(&self, transfer_id: &str) -> Result<TransferView, DomainError> {
        let transfer = self.require(transfer_id).await?;
        let counts = self.deps.transfers.counts(transfer_id).await?;
        let failures = match counts.failed {
            0 => Vec::new(),
            _ => self.deps.transfers.failed(transfer_id, MAX_TRANSFER_FAILURES).await?,
        };
        Ok(TransferView {
            state: transfer.state(&counts),
            undoable: transfer.undone_at.is_none() && counts.waiting + counts.copied() > 0,
            transfer,
            counts,
            failures,
        })
    }

    async fn require(&self, transfer_id: &str) -> Result<SpaceTransfer, DomainError> {
        self.deps
            .transfers
            .get(transfer_id)
            .await?
            .ok_or_else(|| not_found(transfer_id))
    }

    /// Stops what has not started. What was being copied finishes, and so do the moves whose copy is on its way.
    pub async fn cancel(&self, transfer_id: &str) -> Result<TransferView, DomainError> {
        self.require(transfer_id).await?;
        self.deps.transfers.cancel(transfer_id, self.deps.clock.now()).await?;
        {
            let _settling = self.settling.lock().await;
            self.close(transfer_id).await?;
        }
        self.get(transfer_id).await
    }

    /// Puts everything back: the moved originals leave the trash first, then the copies this transfer made go to it.
    /// Items the target already had stay. At any moment of the transfer, while this device remembers it.
    pub async fn undo(&self, transfer_id: &str) -> Result<TransferView, DomainError> {
        let transfer = self.require(transfer_id).await?;
        let counts = self.deps.transfers.counts(transfer_id).await?;
        if transfer.mode == TransferMode::Move && counts.done > 0 {
            self.deps.spaces.require_writable(&transfer.source_space_id).await?;
        }
        self.target_is_open(&transfer).await?;
        self.deps
            .transfers
            .begin_undo(transfer_id, self.deps.clock.now())
            .await?;
        {
            let _settling = self.settling.lock().await;
            self.put_back(transfer_id).await?;
        }
        self.get(transfer_id).await
    }

    /// `false` once the target space ended: its copies went with it.
    async fn target_is_open(&self, transfer: &SpaceTransfer) -> Result<bool, DomainError> {
        match self.deps.spaces.require_writable(&transfer.target_space_id).await {
            Ok(()) => Ok(true),
            Err(error) if error.is(SPACE_NOT_FOUND) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn put_back(&self, transfer_id: &str) -> Result<(), DomainError> {
        let deps = &self.deps;
        let transfer = self.require(transfer_id).await?;
        let items = deps.transfers.items(transfer_id).await?;
        let folders = deps.transfers.folders(transfer_id).await?;
        let target_open = self.target_is_open(&transfer).await?;
        let trashed: Vec<&TransferFolder> = folders.iter().filter(|folder| folder.trashed).collect();
        if transfer.mode == TransferMode::Move {
            let mut ids: Vec<String> = trashed.iter().map(|folder| folder.source_folder_id.clone()).collect();
            ids.extend(
                items
                    .iter()
                    .filter(|item| item.status == TransferItemStatus::Done)
                    .map(|item| item.source_asset_id.clone()),
            );
            if !ids.is_empty() {
                deps.trash.restore(&ids).await?;
            }
            for folder in trashed {
                deps.transfers
                    .set_folder_trashed(transfer_id, folder.idx, false)
                    .await?;
            }
        }
        for item in items {
            let has_copy = matches!(item.status, TransferItemStatus::Stored | TransferItemStatus::Done)
                || (item.status == TransferItemStatus::Failed && item.created);
            if !has_copy {
                continue;
            }
            let from = item.status;
            let original = deps.assets.get(&item.source_asset_id).await?;
            let back = if original.is_some() {
                if item.created && target_open {
                    already_gone(deps.drive.delete_asset(&item.copy_asset_id).await.map(|_| ()))?;
                }
                TransferItem {
                    status: TransferItemStatus::Undone,
                    error: None,
                    ..item
                }
            } else {
                // Purged from the trash meanwhile: the copy is all there is, and it stays.
                TransferItem {
                    status: TransferItemStatus::Failed,
                    created: false,
                    error: Some(ASSET_NOT_FOUND.into()),
                    ..item
                }
            };
            deps.transfers.advance(&back, &[from], deps.clock.now()).await?;
        }
        if target_open {
            for folder in folders.iter().rev().filter(|folder| folder.created) {
                if !deps.transfers.has_content(&folder.target_folder_id).await? {
                    already_gone(deps.drive.delete_folder(&folder.target_folder_id).await.map(|_| ()))?;
                }
            }
        }
        self.close(transfer_id).await
    }

    /// The `space_transfer` job: one file.
    pub async fn run_item(&self, job: &Job) -> Result<(), DomainError> {
        let transfer_id = job.payload.get("transfer_id").and_then(Value::as_str);
        let (Some(transfer_id), Some(idx)) = (transfer_id, job.payload.get("idx").and_then(Value::as_i64)) else {
            return Ok(());
        };
        let _copying = self.copying.lock().await;
        self.remove_leftovers().await;
        let transfers = &self.deps.transfers;
        let (Some(transfer), Some(mut item)) = (
            transfers.get(transfer_id).await?,
            transfers.item(transfer_id, idx).await?,
        ) else {
            return Ok(());
        };
        if item.status == TransferItemStatus::Failed && transfer.undone_at.is_some() {
            return Ok(());
        }
        item.status = TransferItemStatus::Copying;
        item.error = None;
        if !transfers.advance(&item, &RUNNABLE, self.deps.clock.now()).await? {
            return Ok(());
        }
        let copied = match transfer.undone_at {
            // It was being copied when it was undone: whatever that attempt left goes.
            Some(_) => Ok(()),
            None => self.copy(&transfer, &mut item).await,
        };
        let Err(error) = copied else {
            item.status = TransferItemStatus::Stored;
            transfers
                .advance(&item, &[TransferItemStatus::Copying], self.deps.clock.now())
                .await?;
            let _settling = self.settling.lock().await;
            return self.settle_item(&transfer.id, idx).await;
        };
        let last = job.attempts + 1 >= job.max_attempts;
        if !last && !PERMANENT.contains(&error.code.as_str()) {
            if !item.created {
                // Nothing of it exists yet: a cancel can still stop it.
                item.status = TransferItemStatus::Pending;
                transfers
                    .advance(&item, &[TransferItemStatus::Copying], self.deps.clock.now())
                    .await?;
            }
            return Err(error);
        }
        {
            let _settling = self.settling.lock().await;
            self.fail(item, TransferItemStatus::Copying, &error.code).await?;
        }
        if last {
            // The queue keeps the job as failed, and Activity offers to retry it.
            return Err(error);
        }
        self.park(&transfer, idx, job, &error).await
    }

    /// A failed job Activity can offer to retry, as for uploads, without repeating the attempts now.
    async fn park(
        &self,
        transfer: &SpaceTransfer,
        idx: i64,
        job: &Job,
        error: &DomainError,
    ) -> Result<(), DomainError> {
        let Some(item) = self.deps.transfers.item(&transfer.id, idx).await? else {
            return Ok(());
        };
        let new = job_for(&item, &transfer.target_space_id);
        let options = EnqueueOptions {
            // The row of the source may be gone.
            asset_id: job.asset_id.clone().filter(|_| !error.is(ASSET_NOT_FOUND)),
            ..new.options
        };
        let mut parked = self
            .deps
            .jobs
            .enqueue(new.r#type, new.priority, new.payload, options)
            .await?;
        parked.status = JobStatus::Failed;
        parked.error = Some(format!("{}: {}", error.code, error.message));
        parked.updated_at = self.deps.clock.now();
        self.deps.jobs.save(&parked).await
    }

    /// Leaves the item with a live copy in the target, its own or one that was there.
    async fn copy(&self, transfer: &SpaceTransfer, item: &mut TransferItem) -> Result<(), DomainError> {
        let deps = &self.deps;
        let target = &transfer.target_space_id;
        deps.spaces.require_writable(target).await?;
        let source = deps
            .assets
            .get(&item.source_asset_id)
            .await?
            .ok_or_else(|| DomainError::asset_not_found(&item.source_asset_id))?;
        deps.spaces.require_mounted(&source.space_id).await?;
        let existing = deps.assets.get_by_sha256_any(&source.metadata.sha256, target).await?;
        match existing {
            Some(existing) => self.adopt(transfer, item, source, existing).await?,
            None => {
                item.created = true;
                self.note(item).await?;
                self.store(transfer, item, source).await?;
            }
        }
        if let Some(album_id) = &transfer.target_album_id {
            // An album deleted meanwhile takes nothing; the copy stays in the space.
            deps.albums
                .add_assets(album_id, std::slice::from_ref(&item.copy_asset_id), deps.clock.now())
                .await?;
        }
        Ok(())
    }

    /// The target has these bytes: from an earlier attempt, or from before.
    async fn adopt(
        &self,
        transfer: &SpaceTransfer,
        item: &mut TransferItem,
        source: Asset,
        existing: Asset,
    ) -> Result<(), DomainError> {
        let deps = &self.deps;
        if existing.id != item.copy_asset_id {
            item.copy_asset_id = existing.id.clone();
            item.created = existing.is_deleted();
            self.note(item).await?;
        }
        if existing.is_deleted() {
            item.created = true;
            self.note(item).await?;
            deps.trash.restore(std::slice::from_ref(&existing.id)).await?;
        }
        let Some(copy) = deps.transfers.stored_copy(&item.transfer_id, item.idx).await? else {
            return Ok(());
        };
        if !copy.live {
            // Inside a folder that is in the trash.
            item.created = true;
            self.note(item).await?;
            deps.drive
                .move_asset(MoveAssetCommand {
                    asset_id: existing.id,
                    folder_id: self.live_folder(item).await?,
                })
                .await?;
        }
        if !copy.has_file && item.created {
            self.store(transfer, item, source).await?;
        }
        Ok(())
    }

    async fn note(&self, item: &TransferItem) -> Result<(), DomainError> {
        self.deps
            .transfers
            .advance(item, &[TransferItemStatus::Copying], self.deps.clock.now())
            .await?;
        Ok(())
    }

    /// The target folder, unless it went to the trash since: then the file is placed as if none had been chosen.
    async fn live_folder(&self, item: &TransferItem) -> Result<Option<String>, DomainError> {
        let Some(folder_id) = &item.target_folder_id else {
            return Ok(None);
        };
        Ok(self.deps.folders.get(folder_id).await?.map(|folder| folder.id))
    }

    async fn store(&self, transfer: &SpaceTransfer, item: &mut TransferItem, source: Asset) -> Result<(), DomainError> {
        let original = self
            .deps
            .content
            .checked_original(&source.id, &self.deps.temp_dir, (self.deps.free_bytes)())
            .await?;
        let metadata = source.metadata.clone();
        let command = UploadAssetCommand {
            folder_id: self.live_folder(item).await?,
            mode: Some(source.mode),
            space_id: Some(transfer.target_space_id.clone()),
            copy: Some(CopiedAsset {
                asset_id: item.copy_asset_id.clone(),
                metadata: source.metadata,
                rotation: source.rotation,
                origin: source.origin,
            }),
            ..UploadAssetCommand::new(
                original.path.to_string_lossy(),
                source.filename,
                metadata.mime_type,
                metadata.size_bytes,
                metadata.sha256,
            )
        };
        let stored = self.deps.ingestion.store_copy(command).await?;
        if stored.asset.id != item.copy_asset_id {
            // Somebody added the same bytes in between.
            item.copy_asset_id = stored.asset.id;
            item.created = false;
            self.note(item).await?;
        }
        Ok(())
    }

    /// What a killed process downloaded and never deleted.
    async fn remove_leftovers(&self) {
        if self.leftovers_removed.swap(true, Ordering::Relaxed) {
            return;
        }
        // Only this service writes there, one file at a time, and it has not started.
        let _ = tokio::fs::remove_dir_all(&self.deps.temp_dir).await;
    }

    /// Closes what waited: copies that reached the cloud, items whose job was lost, undos and transfers a stopped
    /// process left half way. Forgets old transfers.
    pub async fn settle(&self) -> Result<(), DomainError> {
        let deps = &self.deps;
        self.settle_stored().await?;
        let mut jobs = Vec::new();
        let mut targets: HashMap<String, String> = HashMap::new();
        for item in deps.transfers.unattended(SETTLE_LIMIT).await? {
            if !targets.contains_key(&item.transfer_id) {
                let transfer = self.require(&item.transfer_id).await?;
                targets.insert(item.transfer_id.clone(), transfer.target_space_id);
            }
            jobs.push(job_for(&item, &targets[&item.transfer_id]));
        }
        if !jobs.is_empty() {
            deps.jobs.enqueue_many(jobs).await?;
        }
        let _settling = self.settling.lock().await;
        for transfer_id in deps.transfers.undoing().await? {
            if let Err(error) = self.put_back(&transfer_id).await {
                tracing::warn!("Could not finish undoing a transfer between spaces: {}", error.code);
            }
        }
        for transfer_id in deps.transfers.unfinished().await? {
            self.close(&transfer_id).await?;
        }
        let before = deps.clock.now() - Duration::days(TRANSFER_RETENTION_DAYS);
        deps.transfers.prune(before).await?;
        Ok(())
    }

    /// Moves whose copy may have become durable. Costs one empty query when nothing is being moved.
    pub async fn settle_stored(&self) -> Result<(), DomainError> {
        let waiting = self.deps.transfers.stored(SETTLE_LIMIT).await?;
        for copy in waiting {
            let _settling = self.settling.lock().await;
            self.settle_item(&copy.item.transfer_id, copy.item.idx).await?;
        }
        Ok(())
    }

    /// Ends an item that has its copy, or leaves it waiting. The caller holds `settling`.
    async fn settle_item(&self, transfer_id: &str, idx: i64) -> Result<(), DomainError> {
        let deps = &self.deps;
        let (Some(transfer), Some(copy)) = (
            deps.transfers.get(transfer_id).await?,
            deps.transfers.stored_copy(transfer_id, idx).await?,
        ) else {
            return Ok(());
        };
        if transfer.undone_at.is_some() {
            return self.put_back(transfer_id).await;
        }
        let retried = copy.item.status == TransferItemStatus::Failed
            && copy.item.error.as_deref() == Some(SPACE_TRANSFER_UPLOAD_FAILED);
        if copy.item.status != TransferItemStatus::Stored && !retried {
            return Ok(());
        }
        let from = copy.item.status;
        match self.verdict(&transfer, &copy).await? {
            Verdict::Wait => Ok(()),
            Verdict::Fail(_) if retried => Ok(()),
            Verdict::Fail(code) => self.fail(copy.item, from, code).await,
            Verdict::Done => {
                let done = TransferItem {
                    status: TransferItemStatus::Done,
                    error: None,
                    ..copy.item
                };
                deps.transfers.advance(&done, &[from], deps.clock.now()).await?;
                self.close(transfer_id).await
            }
        }
    }

    /// Trashes the original of a move when its copy is durable, and only then.
    async fn verdict(&self, transfer: &SpaceTransfer, copy: &StoredCopy) -> Result<Verdict, DomainError> {
        if transfer.mode == TransferMode::Copy {
            return Ok(Verdict::Done);
        }
        for space_id in [&transfer.target_space_id, &transfer.source_space_id] {
            match self.deps.spaces.require_writable(space_id).await {
                Ok(()) => {}
                Err(error) if error.is(SPACE_NOT_FOUND) => return Ok(Verdict::Fail(SPACE_NOT_FOUND)),
                // Its keys are on their way.
                Err(_) => return Ok(Verdict::Wait),
            }
        }
        if !copy.live {
            return Ok(Verdict::Fail(SPACE_TRANSFER_COPY_GONE));
        }
        if copy.upload_failed {
            return Ok(Verdict::Fail(SPACE_TRANSFER_UPLOAD_FAILED));
        }
        if !copy.in_cloud {
            return Ok(Verdict::Wait);
        }
        already_gone(
            self.deps
                .drive
                .delete_asset(&copy.item.source_asset_id)
                .await
                .map(|_| ()),
        )?;
        Ok(Verdict::Done)
    }

    async fn fail(&self, item: TransferItem, from: TransferItemStatus, code: &str) -> Result<(), DomainError> {
        let transfer_id = item.transfer_id.clone();
        let failed = TransferItem {
            status: TransferItemStatus::Failed,
            error: Some(code.chars().take(64).collect()),
            ..item
        };
        self.deps
            .transfers
            .advance(&failed, &[from], self.deps.clock.now())
            .await?;
        self.close(&transfer_id).await
    }

    /// Once nothing is left to do: the source folders a move emptied go to the trash, and the transfer is finished.
    async fn close(&self, transfer_id: &str) -> Result<(), DomainError> {
        let deps = &self.deps;
        let counts = deps.transfers.counts(transfer_id).await?;
        if counts.is_open() {
            return Ok(());
        }
        let Some(transfer) = deps.transfers.get(transfer_id).await? else {
            return Ok(());
        };
        let moved = counts.done > 0 || counts.total() == 0;
        if transfer.mode == TransferMode::Move && transfer.undone_at.is_none() && moved {
            for folder in deps.transfers.folders(transfer_id).await?.iter().rev() {
                if folder.trashed || deps.transfers.has_content(&folder.source_folder_id).await? {
                    continue;
                }
                // Written first: an undo looks at it, and restoring what is not in the trash does nothing.
                deps.transfers.set_folder_trashed(transfer_id, folder.idx, true).await?;
                already_gone(deps.drive.delete_folder(&folder.source_folder_id).await.map(|_| ()))?;
            }
        }
        deps.transfers.finish(transfer_id, deps.clock.now()).await?;
        Ok(())
    }
}

enum Verdict {
    /// Not yet: the original stays and the item too.
    Wait,
    Done,
    /// It will not happen: the original stays, and the copy too.
    Fail(&'static str),
}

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
//! - When the target already had the file and it was not this person who added it, the hash it is listed with is only the
//!   word of whoever did: a move downloads that copy and compares it before the original goes anywhere.
//!
//! A copy waits, without spending an attempt, while the originals prepared on this device already fill what they may
//! take of the disk (they are uploaded meanwhile) and while the cloud is out of reach.
//!
//! A transfer of any size keeps at most [`QUEUED_COPIES`] jobs in the queue: a claim sorts everything that waits. The
//! next items are queued as those end. An undo goes in turns too, and `settle` carries on with what is left.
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
use bento_domain::errors::{
    ASSET_NOT_FOUND, DomainError, FOLDER_NOT_FOUND, INTEGRITY_FAILED, TELEGRAM_NETWORK, VALIDATION_FAILED,
};
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::space_transfer::{
    COPY_VERIFIED, MAX_LISTED_TRANSFERS, MAX_TRANSFER_FAILURES, MAX_TRANSFER_IDS, MAX_TRANSFER_SELECTION,
    SPACE_TRANSFER_COPY_GONE, SPACE_TRANSFER_COPY_UNVERIFIED, SPACE_TRANSFER_NOT_FOUND, SPACE_TRANSFER_UPLOAD_FAILED,
    SpaceTransfer, StoredCopy, TRANSFER_RETENTION_DAYS, TRASHING_ORIGINAL, TransferCounts, TransferFolder,
    TransferItem, TransferItemStatus, TransferMode, TransferState,
};
use bento_domain::spaces::{SPACE_ID_PARAM, SPACE_MISMATCH, SPACE_NOT_FOUND, require_same_space};
use bento_ports::backup::StagedUploadsPort;
use bento_ports::jobs::{EnqueueOptions, JobQueuePort, NewJob};
use bento_ports::repositories::{AlbumRepositoryPort, AssetRepositoryPort, ClockPort, FolderRepositoryPort};
use bento_ports::space_transfers::SpaceTransferRepositoryPort;

use crate::backup::STAGING_RETRY_SECONDS;
use crate::content::AssetContentService;
use crate::drive::{CreateFolderCommand, DriveUseCases, MoveAssetCommand};
use crate::ingestion::assets::AssetIngestionService;
use crate::photo_selection::PhotoSelectionStore;
use crate::spaces::access::SpaceAccess;
use crate::storage_pipeline::REMOTE_UPLOAD_MAX_ATTEMPTS;
use crate::trash::TrashService;
use crate::upload::{CopiedAsset, UploadAssetCommand};
use crate::work::DISK_FULL_CODE;

/// `details.reason` of a transfer that cannot start (`validation_failed`).
pub const REASON_NOTHING_SELECTED: &str = "nothing_selected";
pub const REASON_TOO_MANY_IDS: &str = "too_many_ids";
pub const REASON_TOO_MANY_ITEMS: &str = "too_many_items";
pub const REASON_SELECTION_AND_IDS: &str = "selection_and_ids";
pub const REASON_SAME_SPACE: &str = "same_space";

/// After the backup (5 and 6) and what the person is looking at: a big transfer never holds back new photos.
pub const SPACE_TRANSFER_PRIORITY: i64 = 8;
/// Items of one transfer looked at per [`SpaceTransferService::settle`].
const SETTLE_LIMIT: usize = 500;
/// Jobs a transfer puts in the queue at once: what one could name before selections were accepted.
const QUEUED_COPIES: usize = MAX_TRANSFER_IDS;
/// Items put back without letting other work in between.
const UNDO_BATCH: usize = 500;
/// Batches of one undo per request, and per [`SpaceTransferService::settle`].
const UNDO_BATCHES: usize = 4;
/// How soon a copy that failed because the cloud is out of reach is tried again.
const OFFLINE_RETRY_SECONDS: f64 = 30.0;

/// Failures another attempt would only repeat.
const PERMANENT: [&str; 8] = [
    ASSET_NOT_FOUND,
    FOLDER_NOT_FOUND,
    SPACE_NOT_FOUND,
    SPACE_MISMATCH,
    DISK_FULL_CODE,
    INTEGRITY_FAILED,
    VALIDATION_FAILED,
    SPACE_TRANSFER_COPY_UNVERIFIED,
];

const RUNNABLE: [TransferItemStatus; 3] = [
    TransferItemStatus::Pending,
    TransferItemStatus::Copying,
    TransferItemStatus::Failed,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartTransferCommand {
    /// A selection made here, instead of `asset_ids`: what is live of it now is what the transfer takes.
    pub selection_id: Option<String>,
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
    /// The ones `POST /photos/selection` makes.
    pub selections: Arc<PhotoSelectionStore>,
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
    /// Prepared originals that wait on this device for their upload (`None`: they stay here), and how much they may
    /// take together.
    pub staged: Option<Arc<dyn StagedUploadsPort>>,
    pub staging_budget: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Whether the cloud can be used now.
    pub remote_ready: Arc<dyn Fn() -> bool + Send + Sync>,
    pub next_id: Arc<dyn Fn() -> String + Send + Sync>,
}

pub struct SpaceTransferService {
    deps: SpaceTransferDeps,
    /// One file at a time: two copies at once would need the disk space of both.
    copying: Mutex<()>,
    /// Trashing originals and undoing look at the same items.
    settling: Mutex<()>,
    /// Choosing the items to queue and queueing them, or two would queue the same.
    queueing: Mutex<()>,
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
        priority: SPACE_TRANSFER_PRIORITY,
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
            queueing: Mutex::new(()),
            leftovers_removed: AtomicBool::new(false),
        }
    }

    pub async fn start(&self, command: StartTransferCommand) -> Result<StartedTransfer, DomainError> {
        let deps = &self.deps;
        let asset_ids = unique(&command.asset_ids);
        let folder_ids = unique(&command.folder_ids);
        let named = asset_ids.len() + folder_ids.len();
        let selection_id = command.selection_id.as_deref().filter(|id| !id.is_empty());
        if selection_id.is_some() && !asset_ids.is_empty() {
            return Err(refused(
                "Send a selection or a list of items, not both",
                REASON_SELECTION_AND_IDS,
            ));
        }
        if named == 0 && selection_id.is_none() {
            return Err(refused("Choose what to copy or move", REASON_NOTHING_SELECTED));
        }
        if named > MAX_TRANSFER_IDS {
            return Err(refused("Too many items in one transfer", REASON_TOO_MANY_IDS));
        }

        let (files, source_space) = match selection_id {
            Some(selection_id) => self.selection(selection_id, &folder_ids).await?,
            None => self.selected(&asset_ids, &folder_ids).await?,
        };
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
        {
            let _queueing = self.queueing.lock().await;
            deps.transfers.create(&transfer, &items, &folders).await?;
            // A process that stops here leaves items without a job: `settle` queues them, as it does the rest of a
            // long transfer.
            let jobs = items
                .iter()
                .take(QUEUED_COPIES)
                .map(|item| job_for(item, &transfer.target_space_id))
                .collect();
            deps.jobs.enqueue_many(jobs).await?;
        }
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
        let source = self.source_space(spaces, folder_ids).await?;
        Ok((asset_ids.to_vec(), source))
    }

    /// The live files of a selection, as `POST /photos/bulk` takes them, and the space everything is in.
    async fn selection(&self, selection_id: &str, folder_ids: &[String]) -> Result<(Vec<String>, String), DomainError> {
        let selected = self.deps.selections.get(selection_id)?.asset_ids;
        if selected.len() > MAX_TRANSFER_SELECTION {
            return Err(DomainError::validation_failed(
                "Too many items in one transfer",
                details! {
                    "reason" => REASON_TOO_MANY_ITEMS,
                    "count" => selected.len(),
                    "max" => MAX_TRANSFER_SELECTION
                },
            ));
        }
        let mut spaces = BTreeSet::new();
        let mut files = Vec::with_capacity(selected.len());
        for (asset_id, space_id) in self.deps.transfers.live_files(&selected).await? {
            spaces.insert(space_id);
            files.push(asset_id);
        }
        if files.is_empty() && folder_ids.is_empty() {
            return Err(refused("Nothing of the selection is left", REASON_NOTHING_SELECTED));
        }
        let source = self.source_space(spaces, folder_ids).await?;
        Ok((files, source))
    }

    /// The one space of the files, which are in `spaces`, and of the folders.
    async fn source_space(&self, mut spaces: BTreeSet<String>, folder_ids: &[String]) -> Result<String, DomainError> {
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
        Ok(source)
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
        self.view(transfer).await
    }

    /// The transfers a client can still follow or undo, newest first: how one that was closed meanwhile finds them.
    pub async fn list(&self) -> Result<Vec<TransferView>, DomainError> {
        let mut views = Vec::new();
        for transfer in self.deps.transfers.recent(MAX_LISTED_TRANSFERS).await? {
            let view = self.view(transfer).await?;
            if view.state == TransferState::Running || view.undoable {
                views.push(view);
            }
        }
        Ok(views)
    }

    async fn view(&self, transfer: SpaceTransfer) -> Result<TransferView, DomainError> {
        let counts = self.deps.transfers.counts(&transfer.id).await?;
        let failures = match counts.failed {
            0 => Vec::new(),
            _ => self.deps.transfers.failed(&transfer.id, MAX_TRANSFER_FAILURES).await?,
        };
        Ok(TransferView {
            state: transfer.state(&counts),
            undoable: transfer.undone_at.is_none() && counts.undoable(),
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
    /// Items the target already had stay, and so does the only copy left: when the original is in the trash because of
    /// somebody else, alone or with its folder, or is gone. At any moment of the transfer, while this device remembers it.
    /// A long one is still `running` when this returns, and [`settle`](Self::settle) goes on with it.
    pub async fn undo(&self, transfer_id: &str) -> Result<TransferView, DomainError> {
        let transfer = self.require(transfer_id).await?;
        if transfer.mode == TransferMode::Move {
            let items = self.deps.transfers.items(transfer_id).await?;
            if items.iter().any(TransferItem::may_have_trashed_original) {
                self.deps.spaces.require_writable(&transfer.source_space_id).await?;
            }
        }
        self.target_is_open(&transfer).await?;
        self.deps
            .transfers
            .begin_undo(transfer_id, self.deps.clock.now())
            .await?;
        self.put_back_in_turns(transfer_id).await?;
        self.get(transfer_id).await
    }

    /// Other transfers get their turn between two batches.
    async fn put_back_in_turns(&self, transfer_id: &str) -> Result<(), DomainError> {
        for _ in 0..UNDO_BATCHES {
            let _settling = self.settling.lock().await;
            if !self.put_back(transfer_id).await? {
                break;
            }
        }
        Ok(())
    }

    /// `false` once the target space ended: its copies went with it.
    async fn target_is_open(&self, transfer: &SpaceTransfer) -> Result<bool, DomainError> {
        match self.deps.spaces.require_writable(&transfer.target_space_id).await {
            Ok(()) => Ok(true),
            Err(error) if error.is(SPACE_NOT_FOUND) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The originals leave the trash; a source space that ended took them with it, and then their copies stay.
    async fn restore_originals(&self, ids: &[String]) -> Result<(), DomainError> {
        if ids.is_empty() {
            return Ok(());
        }
        match self.deps.trash.restore(ids).await {
            Err(error) if !error.is(SPACE_NOT_FOUND) => Err(error),
            _ => Ok(()),
        }
    }

    /// Puts back the next [`UNDO_BATCH`] items; `true` when there may be more. The caller holds `settling`.
    async fn put_back(&self, transfer_id: &str) -> Result<bool, DomainError> {
        let deps = &self.deps;
        let transfer = self.require(transfer_id).await?;
        let items = deps.transfers.to_put_back(transfer_id, UNDO_BATCH).await?;
        let more = items.len() == UNDO_BATCH;
        let folders = deps.transfers.folders(transfer_id).await?;
        let target_open = self.target_is_open(&transfer).await?;
        let trashed: Vec<&TransferFolder> = folders.iter().filter(|folder| folder.trashed).collect();
        if transfer.mode == TransferMode::Move {
            // The folders with the first batch: a file whose folder is in the trash would go to the root.
            let mut ids: Vec<String> = trashed.iter().map(|folder| folder.source_folder_id.clone()).collect();
            ids.extend(
                items
                    .iter()
                    .filter(|item| item.may_have_trashed_original())
                    .map(|item| item.source_asset_id.clone()),
            );
            self.restore_originals(&ids).await?;
            for folder in trashed {
                deps.transfers
                    .set_folder_trashed(transfer_id, folder.idx, false)
                    .await?;
            }
        }
        for item in items {
            let from = item.status;
            let original_is_back = deps.transfers.is_live(&item.source_asset_id).await? == Some(true);
            let back = if original_is_back {
                if item.created && target_open {
                    already_gone(deps.drive.delete_asset(&item.copy_asset_id).await.map(|_| ()))?;
                }
                TransferItem {
                    status: TransferItemStatus::Undone,
                    error: None,
                    ..item
                }
            } else {
                // Purged or trashed meanwhile: the copy is all there is out of the trash, and it stays.
                TransferItem {
                    status: TransferItemStatus::Failed,
                    created: false,
                    error: Some(ASSET_NOT_FOUND.into()),
                    ..item
                }
            };
            deps.transfers.advance(&back, &[from], deps.clock.now()).await?;
        }
        if more {
            return Ok(true);
        }
        if target_open {
            for folder in folders.iter().rev().filter(|folder| folder.created) {
                if !deps.transfers.has_content(&folder.target_folder_id).await? {
                    already_gone(deps.drive.delete_folder(&folder.target_folder_id).await.map(|_| ()))?;
                }
            }
        }
        self.close(transfer_id).await?;
        Ok(false)
    }

    /// The `space_transfer` job: one file. Then the next ones are queued, when few are.
    pub async fn run_item(&self, job: &Job) -> Result<(), DomainError> {
        let result = self.copy_item(job).await;
        if let Err(error) = self.queue_items(QUEUED_COPIES / 2).await {
            tracing::warn!("Could not queue more copies between spaces: {}", error.code);
        }
        result
    }

    /// Fills the queue up to [`QUEUED_COPIES`] with items that have no job, unless more than `enough` have one.
    async fn queue_items(&self, enough: usize) -> Result<(), DomainError> {
        let deps = &self.deps;
        let _queueing = self.queueing.lock().await;
        let active = deps.transfers.active_jobs().await?;
        if active > enough || active >= QUEUED_COPIES {
            return Ok(());
        }
        let mut jobs = Vec::new();
        let mut targets: HashMap<String, String> = HashMap::new();
        for item in deps.transfers.unattended(QUEUED_COPIES - active).await? {
            if !targets.contains_key(&item.transfer_id) {
                let transfer = self.require(&item.transfer_id).await?;
                targets.insert(item.transfer_id.clone(), transfer.target_space_id);
            }
            jobs.push(job_for(&item, &targets[&item.transfer_id]));
        }
        if !jobs.is_empty() {
            deps.jobs.enqueue_many(jobs).await?;
        }
        Ok(())
    }

    async fn copy_item(&self, job: &Job) -> Result<(), DomainError> {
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
        let over = item.status == TransferItemStatus::Failed && transfer.undone_at.is_some();
        if over || !RUNNABLE.contains(&item.status) {
            return Ok(());
        }
        if transfer.undone_at.is_none() && self.staging_is_full().await? {
            return self.postpone(job, STAGING_RETRY_SECONDS).await;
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
        let permanent = PERMANENT.contains(&error.code.as_str());
        let postponed = if error.is(DISK_FULL_CODE) {
            // The uploads that wait here free their space when they end. With none, it will never fit.
            (self.staged_bytes().await? > 0).then_some(STAGING_RETRY_SECONDS)
        } else {
            let offline = error.is(TELEGRAM_NETWORK) || !(self.deps.remote_ready)();
            (!permanent && offline).then_some(OFFLINE_RETRY_SECONDS)
        };
        if postponed.is_some() || (!last && !permanent) {
            self.forget_unmade_copy(&mut item).await?;
            if !item.created {
                // Nothing of it exists yet: a cancel can still stop it.
                item.status = TransferItemStatus::Pending;
            }
            transfers
                .advance(&item, &[TransferItemStatus::Copying], self.deps.clock.now())
                .await?;
            return match postponed {
                Some(seconds) => self.postpone(job, seconds).await,
                None => Err(error),
            };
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

    async fn staged_bytes(&self) -> Result<i64, DomainError> {
        match &self.deps.staged {
            Some(staged) => staged.staged_bytes().await,
            None => Ok(0),
        }
    }

    /// The same budget as the backup: one file always fits when nothing is staged.
    async fn staging_is_full(&self) -> Result<bool, DomainError> {
        let staged = self.staged_bytes().await?;
        Ok(staged > 0 && staged >= (self.deps.staging_budget)())
    }

    /// Another job for the item, later, with its attempts whole. The rest of the transfers waits too: they would find
    /// the same.
    async fn postpone(&self, job: &Job, seconds: f64) -> Result<(), DomainError> {
        let options = EnqueueOptions {
            asset_id: job.asset_id.clone(),
            max_attempts: job.max_attempts,
        };
        self.deps
            .jobs
            .enqueue(job.type_, job.priority, job.payload.clone(), options)
            .await?;
        let until = self.deps.clock.now() + Duration::milliseconds((seconds * 1000.0).round() as i64);
        self.deps.transfers.postpone(until).await
    }

    /// `created` is written before the copy is stored. An attempt that stored nothing leaves nothing to undo.
    async fn forget_unmade_copy(&self, item: &mut TransferItem) -> Result<(), DomainError> {
        if item.created && self.deps.transfers.is_live(&item.copy_asset_id).await?.is_none() {
            item.created = false;
        }
        Ok(())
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
            Some(existing) => self.adopt(transfer, item, &source, existing).await?,
            None => {
                item.created = true;
                self.note(item).await?;
                self.store(transfer, item, &source).await?;
            }
        }
        if transfer.mode == TransferMode::Move {
            self.verify(item, &source).await?;
        }
        if let Some(album_id) = &transfer.target_album_id {
            // An album deleted meanwhile takes nothing; the copy stays in the space.
            deps.albums
                .add_assets(album_id, std::slice::from_ref(&item.copy_asset_id), deps.clock.now())
                .await?;
        }
        Ok(())
    }

    /// A copy this person did not add takes the place of the original only once its bytes were read. Whoever added it
    /// may not have sent them yet: then the item waits, and comes back here when they arrive.
    async fn verify(&self, item: &mut TransferItem, source: &Asset) -> Result<(), DomainError> {
        let deps = &self.deps;
        let Some(copy) = deps.transfers.stored_copy(&item.transfer_id, item.idx).await? else {
            return Ok(());
        };
        if copy.own || item.error.as_deref() == Some(COPY_VERIFIED) || !copy.has_file {
            return Ok(());
        }
        let same = deps
            .content
            .holds_original_of(&item.copy_asset_id, source, &deps.temp_dir, (deps.free_bytes)())
            .await?;
        if !same {
            return Err(DomainError::simple(
                SPACE_TRANSFER_COPY_UNVERIFIED,
                "The copy in the target space is not the same file",
            ));
        }
        item.error = Some(COPY_VERIFIED.into());
        Ok(())
    }

    /// The target has these bytes: from an earlier attempt, or from before.
    async fn adopt(
        &self,
        transfer: &SpaceTransfer,
        item: &mut TransferItem,
        source: &Asset,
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
        // Nobody else would accept a file from here for an item somebody else added.
        if !copy.has_file && item.created && !copy.of_another_member {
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

    async fn store(
        &self,
        transfer: &SpaceTransfer,
        item: &mut TransferItem,
        source: &Asset,
    ) -> Result<(), DomainError> {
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
                metadata: source.metadata.clone(),
                rotation: source.rotation,
                origin: source.origin,
            }),
            ..UploadAssetCommand::new(
                original.path.to_string_lossy(),
                source.filename.clone(),
                metadata.mime_type,
                metadata.size_bytes,
                metadata.sha256,
            )
        };
        let stored = self.deps.ingestion.store_copy(command).await?;
        if stored.asset.id == item.copy_asset_id {
            item.error = Some(COPY_VERIFIED.into());
        } else {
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
        self.queue_items(QUEUED_COPIES).await?;
        for transfer_id in deps.transfers.undoing().await? {
            if let Err(error) = self.put_back_in_turns(&transfer_id).await {
                tracing::warn!("Could not finish undoing a transfer between spaces: {}", error.code);
            }
        }
        let _settling = self.settling.lock().await;
        for transfer_id in deps.transfers.unfinished().await? {
            self.close(&transfer_id).await?;
        }
        let before = deps.clock.now() - Duration::days(TRANSFER_RETENTION_DAYS);
        deps.transfers.prune(before).await?;
        Ok(())
    }

    /// Moves whose copy may have become durable. Costs one empty query when nothing is being moved. Each transfer gets
    /// its turn, whatever the older ones wait for.
    pub async fn settle_stored(&self) -> Result<(), DomainError> {
        for transfer in self.deps.transfers.waiting_for_copies().await? {
            let all = match self.spaces_of_move(&transfer).await {
                Ok(()) => transfer.mode == TransferMode::Copy,
                Err(error) if error.is(SPACE_NOT_FOUND) => true,
                // Its keys are on their way.
                Err(_) => continue,
            };
            for copy in self.deps.transfers.settleable(&transfer.id, all, SETTLE_LIMIT).await? {
                let _settling = self.settling.lock().await;
                if let Err(error) = self.settle_item(&transfer.id, copy.item.idx).await {
                    tracing::warn!("Could not finish an item of a transfer between spaces: {}", error.code);
                }
            }
        }
        Ok(())
    }

    /// Both spaces of a move take changes now. A copy that is made needs neither.
    async fn spaces_of_move(&self, transfer: &SpaceTransfer) -> Result<(), DomainError> {
        if transfer.mode == TransferMode::Move {
            self.deps.spaces.require_writable(&transfer.target_space_id).await?;
            self.deps.spaces.require_writable(&transfer.source_space_id).await?;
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
            return self.put_back(transfer_id).await.map(|_| ());
        }
        let retried = copy.item.status == TransferItemStatus::Failed
            && copy.item.error.as_deref() == Some(SPACE_TRANSFER_UPLOAD_FAILED);
        if copy.item.status != TransferItemStatus::Stored && !retried {
            return Ok(());
        }
        let from = copy.item.status;
        match self.verdict(&transfer, &copy).await? {
            Verdict::Wait => Ok(()),
            Verdict::Verify => {
                // Its job is the one that downloads: `settle` queues it.
                let again = TransferItem {
                    status: TransferItemStatus::Copying,
                    error: None,
                    ..copy.item
                };
                deps.transfers.advance(&again, &[from], deps.clock.now()).await?;
                Ok(())
            }
            Verdict::Fail(_) if retried => Ok(()),
            Verdict::Fail(code) => {
                if copy.item.may_have_trashed_original() {
                    // The process stopped right there last time, and now the copy is not what it was.
                    let source = std::slice::from_ref(&copy.item.source_asset_id);
                    match deps.trash.restore(source).await {
                        Err(error) if !error.is(SPACE_NOT_FOUND) => return Err(error),
                        _ => {}
                    }
                }
                self.fail(copy.item, from, code).await
            }
            Verdict::Trash => {
                let mut item = TransferItem {
                    status: TransferItemStatus::Stored,
                    error: Some(TRASHING_ORIGINAL.into()),
                    ..copy.item
                };
                if !deps.transfers.advance(&item, &[from], deps.clock.now()).await? {
                    return Ok(());
                }
                already_gone(deps.drive.delete_asset(&item.source_asset_id).await.map(|_| ()))?;
                item.status = TransferItemStatus::Done;
                item.error = None;
                deps.transfers
                    .advance(&item, &[TransferItemStatus::Stored], deps.clock.now())
                    .await?;
                self.close(transfer_id).await
            }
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

    /// The original of a move goes to the trash when its copy is durable, and only then.
    async fn verdict(&self, transfer: &SpaceTransfer, copy: &StoredCopy) -> Result<Verdict, DomainError> {
        if transfer.mode == TransferMode::Copy {
            return Ok(Verdict::Done);
        }
        match self.spaces_of_move(transfer).await {
            Ok(()) => {}
            Err(error) if error.is(SPACE_NOT_FOUND) => return Ok(Verdict::Fail(SPACE_NOT_FOUND)),
            // Its keys are on their way.
            Err(_) => return Ok(Verdict::Wait),
        }
        if !copy.live {
            return Ok(Verdict::Fail(SPACE_TRANSFER_COPY_GONE));
        }
        if !copy.is_vouched_for() {
            return Ok(if copy.has_file { Verdict::Verify } else { Verdict::Wait });
        }
        if copy.upload_failed {
            return Ok(Verdict::Fail(SPACE_TRANSFER_UPLOAD_FAILED));
        }
        if !copy.in_cloud {
            return Ok(Verdict::Wait);
        }
        Ok(Verdict::Trash)
    }

    async fn fail(&self, mut item: TransferItem, from: TransferItemStatus, code: &str) -> Result<(), DomainError> {
        self.forget_unmade_copy(&mut item).await?;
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
        // Asked after every item: counting them all each time would take longer than copying them.
        if deps.transfers.is_open(transfer_id).await? {
            return Ok(());
        }
        let Some(transfer) = deps.transfers.get(transfer_id).await? else {
            return Ok(());
        };
        let counts = deps.transfers.counts(transfer_id).await?;
        if transfer.undone_at.is_some() && counts.undoable() {
            // Not everything is back yet.
            return Ok(());
        }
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
    /// Somebody else's copy has its file now, and nobody compared it yet.
    Verify,
    Done,
    /// The copy is durable: what is left of the move is its original.
    Trash,
    /// It will not happen: the original stays, and the copy too.
    Fail(&'static str),
}

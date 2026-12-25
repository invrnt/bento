//! Trash: deleted assets and folders stay restorable until purged (manually or after retention).
//!
//! Purging deletes every remote part, the local copies, and the catalog rows (sync publishes `purge` ops).
//! Items whose remote parts cannot be deleted right now stay in the trash and are retried by a job.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceScope, require_same_space, with_space};
use bento_domain::storage::StorageBackend;
use bento_domain::trash::{SharedTrashRow, TrashItem, TrashItemType};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::repositories::ClockPort;
use bento_ports::search::SearchIndexPort;
use bento_ports::trash::{PurgeBlob, PurgeScope};

use crate::spaces::access::SpaceAccess;
use crate::spaces::keys::SPACE_PURGE_NOT_ALLOWED;
use crate::storage_pipeline::{LocalBlobFilesPort, RemoteStoreProvider};

pub const TRASH_PURGE_PRIORITY: i64 = 7;
pub const TRASH_PURGE_MAX_ATTEMPTS: i64 = 10;

/// Errors that mean "the remote store cannot delete right now" (`_REMOTE_UNAVAILABLE`).
fn remote_unavailable(error: &DomainError) -> bool {
    matches!(
        error.code.as_str(),
        // `space_not_found`: unmounted since it was checked; the next attempt keeps the item.
        "storage_unavailable"
            | "telegram_flood_wait"
            | "vault_locked"
            | "vault_not_found"
            | "space_not_found"
            | "space_not_ready"
    ) || error.is_telegram_account()
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrashEntry {
    pub item: TrashItem,
    pub has_thumbnail: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PurgeResult {
    pub purged: i64,
    pub deferred: Vec<String>,
    /// Items of shared spaces this person may not delete for good, or not from here because the space is not mounted:
    /// they stay in the trash.
    pub kept: i64,
}

/// This person's Telegram account; `None` while the vault is closed.
pub type AccountIdFn = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<i64>, DomainError>> + Send + Sync>;

#[async_trait]
pub trait TrashCatalogPort: Send + Sync {
    /// `(items, next_cursor)`. Defaults: `cursor = None`, `limit = 50`.
    async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<TrashItem>, Option<String>), DomainError>;

    /// The spaces of the trashed items among `ids`.
    async fn spaces_of(&self, ids: &[String]) -> Result<BTreeSet<String>, DomainError>;

    async fn restore(&self, ids: &[String]) -> Result<i64, DomainError>;

    /// Of every space. Default: `limit = 100`.
    async fn expired(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<TrashItem>, DomainError>;

    async fn purge(&self, ids: &[String]) -> Result<i64, DomainError>;

    /// Default: `limit = 500`.
    async fn trashed_ids(&self, limit: i64, scope: &SpaceScope) -> Result<Vec<String>, DomainError>;

    async fn expand(&self, ids: &[String]) -> Result<PurgeScope, DomainError>;

    async fn purge_blobs(&self, asset_ids: &[String]) -> Result<Vec<PurgeBlob>, DomainError>;

    async fn mark_remote_deleted(&self, blob_ids: &[String]) -> Result<(), DomainError>;

    async fn thumbnail_asset_ids(&self, asset_ids: &[String]) -> Result<HashSet<String>, DomainError>;

    /// The rows of `scope` that belong to a shared space.
    async fn shared_rows(&self, scope: &PurgeScope) -> Result<Vec<SharedTrashRow>, DomainError>;
}

#[async_trait]
pub trait TrashCachePort: Send + Sync {
    async fn remove(&self, blob_ids: &[String]) -> Result<i64, DomainError>;

    /// Default: `exclude_blob_ids = ()`.
    async fn release_local_copy(&self, path: &Path, exclude_blob_ids: &[String]) -> Result<bool, DomainError>;
}

#[derive(Clone)]
pub struct TrashService {
    catalog: Arc<dyn TrashCatalogPort>,
    cache: Arc<dyn TrashCachePort>,
    local_files: Arc<dyn LocalBlobFilesPort>,
    remote: RemoteStoreProvider,
    jobs: Arc<dyn JobQueuePort>,
    clock: Arc<dyn ClockPort>,
    search_indexes: Vec<Arc<dyn SearchIndexPort>>,
    account_id: Option<AccountIdFn>,
    shared_spaces: bool,
    spaces: SpaceAccess,
}

impl TrashService {
    /// `search_indexes`: default `()`.
    pub fn new(
        catalog: Arc<dyn TrashCatalogPort>,
        cache: Arc<dyn TrashCachePort>,
        local_files: Arc<dyn LocalBlobFilesPort>,
        remote: RemoteStoreProvider,
        jobs: Arc<dyn JobQueuePort>,
        clock: Arc<dyn ClockPort>,
        search_indexes: Vec<Arc<dyn SearchIndexPort>>,
    ) -> Self {
        Self {
            catalog,
            cache,
            local_files,
            remote,
            jobs,
            clock,
            search_indexes,
            account_id: None,
            shared_spaces: true,
            spaces: SpaceAccess::default(),
        }
    }

    /// Which spaces take changes. Default: only the personal one.
    pub fn with_spaces(mut self, spaces: SpaceAccess) -> Self {
        self.spaces = spaces;
        self
    }

    /// Without shared spaces none is mounted, whatever the catalog remembers: their items stay in the trash.
    pub fn with_shared_spaces(mut self, enabled: bool) -> Self {
        self.shared_spaces = enabled;
        self
    }

    /// Who asks, for items of shared spaces. Without it only what this person organizes can be purged there.
    pub fn with_account_id(mut self, account_id: AccountIdFn) -> Self {
        self.account_id = Some(account_id);
        self
    }

    /// Defaults: `cursor = None`, `limit = 50`.
    pub async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<TrashEntry>, Option<String>), DomainError> {
        let (items, next_cursor) = self.catalog.list(scope.open_cursor(cursor)?, limit, scope).await?;
        let asset_ids: Vec<String> = items
            .iter()
            .filter(|item| item.type_ == TrashItemType::Asset)
            .map(|item| item.id.clone())
            .collect();
        let with_thumbnails = self.catalog.thumbnail_asset_ids(&asset_ids).await?;
        let entries = items
            .into_iter()
            .map(|item| {
                let has_thumbnail = with_thumbnails.contains(&item.id);
                TrashEntry { item, has_thumbnail }
            })
            .collect();
        Ok((entries, scope.seal_cursor(next_cursor)))
    }

    /// Items of one space at a time, which must take changes.
    pub async fn restore(&self, ids: &[String]) -> Result<i64, DomainError> {
        let ids = unique(ids);
        let spaces: Vec<String> = self.catalog.spaces_of(&ids).await?.into_iter().collect();
        if let [first, second, ..] = spaces.as_slice() {
            require_same_space(first, second)?;
        }
        for space_id in &spaces {
            self.spaces.require_writable(space_id).await?;
        }
        self.catalog.restore(&ids).await
    }

    /// What a person asks for: a single item they may not purge is an error, among several it is counted as `kept`.
    pub async fn purge_requested(&self, ids: &[String]) -> Result<PurgeResult, DomainError> {
        let result = self.purge(ids, true).await?;
        if result.kept == 1 && unique(ids).len() == 1 {
            return Err(DomainError::simple(
                SPACE_PURGE_NOT_ALLOWED,
                "Only the space owner or whoever added this item can delete it forever, with the space open here",
            ));
        }
        Ok(result)
    }

    /// Whether this person may delete for good, from here, everything in `scope`. Asks nothing of Telegram.
    async fn may_purge(&self, scope: &PurgeScope) -> Result<bool, DomainError> {
        let rows = self.catalog.shared_rows(scope).await?;
        if rows.iter().all(|row| row.may_purge(None)) {
            return Ok(rows.is_empty() || self.shared_spaces);
        }
        if !self.shared_spaces || rows.iter().any(|row| !row.mounted) {
            return Ok(false);
        }
        let me = match &self.account_id {
            Some(account_id) => account_id().await?,
            None => None,
        };
        Ok(rows.iter().all(|row| row.may_purge(me)))
    }

    /// Default: `retry_later = True`. Leaves in the trash what this person may not purge.
    pub async fn purge(&self, ids: &[String], retry_later: bool) -> Result<PurgeResult, DomainError> {
        let mut purged = 0;
        let mut kept = 0;
        let mut deferred: Vec<String> = Vec::new();
        for item_id in unique(ids) {
            let single = [item_id.clone()];
            let scope = self.catalog.expand(&single).await?;
            if scope.top_level_ids.is_empty() {
                continue;
            }
            if !self.may_purge(&scope).await? {
                kept += 1;
                continue;
            }
            let blobs = self.catalog.purge_blobs(&scope.asset_ids).await?;
            if !self.delete_remote(&blobs).await? {
                deferred.push(item_id);
                continue;
            }
            purged += self.catalog.purge(&single).await?;
            self.cleanup_local(&blobs).await?;
            self.unindex(&scope.asset_ids).await;
        }
        if !deferred.is_empty() && retry_later {
            self.enqueue_retry(&deferred).await?;
        }
        Ok(PurgeResult { purged, deferred, kept })
    }

    /// [`Self::purge`] where an item that fails stays in the trash, among the deferred, and the rest still goes.
    async fn purge_each(&self, ids: &[String]) -> PurgeResult {
        let mut total = PurgeResult::default();
        for id in ids {
            match self.purge(std::slice::from_ref(id), false).await {
                Ok(result) => {
                    total.purged += result.purged;
                    total.kept += result.kept;
                    total.deferred.extend(result.deferred);
                }
                Err(error) => {
                    tracing::warn!("Could not delete {id} for good: {}", error.code);
                    total.deferred.push(id.clone());
                }
            }
        }
        total
    }

    /// Purges what this person may of the trash of `scope`; the other spaces keep theirs.
    pub async fn empty(&self, scope: &SpaceScope) -> Result<PurgeResult, DomainError> {
        let mut purged = 0;
        let mut kept = 0;
        let mut deferred: Vec<String> = Vec::new();
        let mut attempted: HashSet<String> = HashSet::new();
        loop {
            let ids: Vec<String> = self
                .catalog
                // What stays in the trash must not hide the rest.
                .trashed_ids(500 + attempted.len() as i64, scope)
                .await?
                .into_iter()
                .filter(|id| !attempted.contains(id))
                .collect();
            if ids.is_empty() {
                break;
            }
            attempted.extend(ids.iter().cloned());
            let result = self.purge_each(&ids).await;
            purged += result.purged;
            kept += result.kept;
            deferred.extend(result.deferred);
        }
        if !deferred.is_empty() {
            self.enqueue_retry(&deferred).await?;
        }
        Ok(PurgeResult { purged, deferred, kept })
    }

    /// Deletes for good up to `limit` expired items (default 100). What stays, because it is somebody else's or because
    /// it fails, is looked past, so it never holds back the rest. Once the cloud of a space turns out to be out of
    /// reach, the run tries no more of that space.
    pub async fn purge_expired(&self, limit: i64) -> Result<PurgeResult, DomainError> {
        let now = self.clock.now();
        let limit = limit.max(1);
        let mut total = PurgeResult::default();
        let mut seen: HashSet<String> = HashSet::new();
        let mut out_of_reach: HashSet<String> = HashSet::new();
        let mut window = limit;
        loop {
            let items = self.catalog.expired(now, window).await?;
            let mut all_seen = (items.len() as i64) < window;
            let mut ids = Vec::new();
            for item in items {
                if total.purged + ids.len() as i64 >= limit {
                    all_seen = false;
                    break;
                }
                if !seen.insert(item.id.clone()) || out_of_reach.contains(&item.space_id) {
                    continue;
                }
                let scope = self.catalog.expand(std::slice::from_ref(&item.id)).await?;
                if self.may_purge(&scope).await? {
                    ids.push((item.id, item.space_id));
                } else {
                    total.kept += 1;
                }
            }
            for (id, space_id) in ids {
                let result = self.purge(std::slice::from_ref(&id), false).await;
                match result {
                    Ok(result) => {
                        total.purged += result.purged;
                        total.kept += result.kept;
                        if !result.deferred.is_empty() {
                            out_of_reach.insert(space_id);
                        }
                        total.deferred.extend(result.deferred);
                    }
                    Err(error) => {
                        tracing::warn!("Could not delete {id} for good: {}", error.code);
                        total.deferred.push(id);
                    }
                }
            }
            if all_seen || total.purged >= limit {
                return Ok(total);
            }
            // What was seen and is still in the trash comes first again.
            window = (window * 2).max(limit + seen.len() as i64);
        }
    }

    /// One job per space, as unmounting a space drops its jobs.
    async fn enqueue_retry(&self, deferred: &[String]) -> Result<(), DomainError> {
        let mut by_space: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in deferred {
            let space_id = self
                .catalog
                .spaces_of(std::slice::from_ref(id))
                .await?
                .into_iter()
                .next();
            let space_id = space_id.unwrap_or_else(|| PERSONAL_SPACE_ID.to_string());
            by_space.entry(space_id).or_default().push(id.clone());
        }
        for (space_id, ids) in by_space {
            let mut payload = Map::new();
            payload.insert("ids".to_string(), Value::from(ids));
            self.jobs
                .enqueue(
                    JobType::TrashPurge,
                    TRASH_PURGE_PRIORITY,
                    with_space(&payload, &space_id),
                    EnqueueOptions {
                        asset_id: None,
                        max_attempts: TRASH_PURGE_MAX_ATTEMPTS,
                    },
                )
                .await?;
        }
        Ok(())
    }

    async fn delete_remote(&self, blobs: &[PurgeBlob]) -> Result<bool, DomainError> {
        let pending: Vec<_> = blobs
            .iter()
            .filter(|blob| {
                blob.blob_ref.backend == StorageBackend::Telegram
                    && !blob.blob_ref.parts.is_empty()
                    && !blob.remote_deleted
            })
            .map(|blob| &blob.blob_ref)
            .collect();
        if pending.is_empty() {
            return Ok(true);
        }
        let Some(store) = (self.remote)() else {
            return Ok(false);
        };
        for blob_ref in pending {
            match store.delete_ref(blob_ref).await {
                Ok(()) => {}
                Err(exc) if remote_unavailable(&exc) => {
                    tracing::info!("Remote deletion of {} postponed: {}", blob_ref.id, exc.code);
                    return Ok(false);
                }
                Err(exc) => return Err(exc),
            }
            self.catalog.mark_remote_deleted(&[blob_ref.id.clone()]).await?;
        }
        Ok(true)
    }

    async fn cleanup_local(&self, blobs: &[PurgeBlob]) -> Result<(), DomainError> {
        let blob_ids: Vec<String> = blobs.iter().map(|blob| blob.blob_ref.id.clone()).collect();
        self.cache.remove(&blob_ids).await?;
        for blob in blobs {
            if blob.blob_ref.backend != StorageBackend::Local {
                continue;
            }
            let Ok(path) = self.local_files.resolve(&blob.blob_ref) else {
                continue;
            };
            self.cache.release_local_copy(&path, &blob_ids).await?;
        }
        Ok(())
    }

    async fn unindex(&self, asset_ids: &[String]) {
        for index in &self.search_indexes {
            for asset_id in asset_ids {
                // Search indexes are rebuildable; never block a purge.
                if let Err(exc) = index.remove_asset(asset_id).await {
                    tracing::warn!("Could not remove {} from a search index: {}", asset_id, exc.code);
                }
            }
        }
    }
}

/// Order-preserving de-duplication that drops empty ids.
fn unique(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|id| !id.is_empty() && seen.insert((*id).clone()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    use parking_lot::Mutex;

    use bento_domain::assets::AssetMetadata;
    use bento_domain::security::{EncryptionMetadata, EncryptionMode};
    use bento_domain::storage::{BlobKind, BlobPart, BlobRef};
    use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort, RemoteBlobUpload, StoreOptions};

    use crate::spaces::access::test_support::open_spaces;
    use crate::vault::tests_support::{MemoryJobs, TickingClock};

    fn blob(id: &str, asset_id: &str, backend: StorageBackend, parts: usize) -> BlobRef {
        BlobRef {
            id: id.to_string(),
            asset_id: Some(asset_id.to_string()),
            backend,
            kind: BlobKind::Original,
            object_key: format!("objects/{id}"),
            size_bytes: 10,
            sha256: None,
            chat_id: None,
            message_id: None,
            file_id: None,
            file_unique_id: None,
            encryption: EncryptionMetadata::new(EncryptionMode::None),
            parts: (0..parts)
                .map(|index| BlobPart {
                    index: index as i64,
                    channel_id: "100".to_string(),
                    message_id: (index + 1).to_string(),
                    size_bytes: 10,
                })
                .collect(),
            space_id: PERSONAL_SPACE_ID.to_string(),
        }
    }

    /// Calls across every fake, in order, to pin the purge sequence.
    type CallLog = Arc<Mutex<Vec<String>>>;

    #[derive(Default)]
    struct FakeCatalog {
        /// item id -> blobs of its assets
        items: Mutex<HashMap<String, Vec<PurgeBlob>>>,
        remote_deleted: Mutex<Vec<String>>,
        /// item id -> its row in a shared space
        shared: Mutex<HashMap<String, SharedTrashRow>>,
        log: CallLog,
    }

    #[async_trait]
    impl TrashCatalogPort for FakeCatalog {
        async fn list(
            &self,
            _cursor: Option<&str>,
            _limit: i64,
            _scope: &SpaceScope,
        ) -> Result<(Vec<TrashItem>, Option<String>), DomainError> {
            Ok((Vec::new(), None))
        }
        async fn spaces_of(&self, ids: &[String]) -> Result<BTreeSet<String>, DomainError> {
            let shared = self.shared.lock();
            Ok(ids
                .iter()
                .map(|id| match shared.contains_key(id) {
                    true => "spc_a".to_string(),
                    false => PERSONAL_SPACE_ID.to_string(),
                })
                .collect())
        }
        async fn restore(&self, ids: &[String]) -> Result<i64, DomainError> {
            let mut items = self.items.lock();
            Ok(ids.iter().filter(|id| items.remove(*id).is_some()).count() as i64)
        }
        /// Everything in it is old.
        async fn expired(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<TrashItem>, DomainError> {
            let mut ids = self.trashed_ids(limit, &SpaceScope::default()).await?;
            ids.truncate(limit as usize);
            let item = |id| TrashItem {
                id,
                type_: TrashItemType::Asset,
                name: "photo.jpg".to_string(),
                size_bytes: 10,
                deleted_at: now,
                purge_at: now,
                space_id: PERSONAL_SPACE_ID.to_string(),
                added_by: None,
                deleted_by: None,
            };
            Ok(ids.into_iter().map(item).collect())
        }
        async fn purge(&self, ids: &[String]) -> Result<i64, DomainError> {
            self.log.lock().push(format!("catalog.purge {}", ids.join(",")));
            let mut items = self.items.lock();
            Ok(ids.iter().filter(|id| items.remove(*id).is_some()).count() as i64)
        }
        async fn trashed_ids(&self, _limit: i64, _scope: &SpaceScope) -> Result<Vec<String>, DomainError> {
            let mut ids: Vec<String> = self.items.lock().keys().cloned().collect();
            ids.sort();
            Ok(ids)
        }
        async fn expand(&self, ids: &[String]) -> Result<PurgeScope, DomainError> {
            self.log.lock().push(format!("catalog.expand {}", ids.join(",")));
            let items = self.items.lock();
            let top: Vec<String> = ids.iter().filter(|id| items.contains_key(*id)).cloned().collect();
            Ok(PurgeScope {
                asset_ids: top.clone(),
                top_level_ids: top,
                folder_ids: Vec::new(),
            })
        }
        async fn purge_blobs(&self, asset_ids: &[String]) -> Result<Vec<PurgeBlob>, DomainError> {
            self.log
                .lock()
                .push(format!("catalog.purge_blobs {}", asset_ids.join(",")));
            let items = self.items.lock();
            let deleted = self.remote_deleted.lock();
            Ok(asset_ids
                .iter()
                .flat_map(|id| items.get(id).cloned().unwrap_or_default())
                .map(|blob| PurgeBlob {
                    remote_deleted: deleted.contains(&blob.blob_ref.id),
                    blob_ref: blob.blob_ref,
                })
                .collect())
        }
        async fn mark_remote_deleted(&self, blob_ids: &[String]) -> Result<(), DomainError> {
            self.log
                .lock()
                .push(format!("catalog.mark_remote_deleted {}", blob_ids.join(",")));
            self.remote_deleted.lock().extend(blob_ids.iter().cloned());
            Ok(())
        }
        async fn thumbnail_asset_ids(&self, _asset_ids: &[String]) -> Result<HashSet<String>, DomainError> {
            Ok(HashSet::new())
        }
        async fn shared_rows(&self, scope: &PurgeScope) -> Result<Vec<SharedTrashRow>, DomainError> {
            let shared = self.shared.lock();
            Ok(scope
                .asset_ids
                .iter()
                .filter_map(|id| shared.get(id).copied())
                .collect())
        }
    }

    #[derive(Default)]
    struct FakeCache {
        removed: Mutex<Vec<String>>,
        released: Mutex<Vec<PathBuf>>,
        log: CallLog,
    }

    #[async_trait]
    impl TrashCachePort for FakeCache {
        async fn remove(&self, blob_ids: &[String]) -> Result<i64, DomainError> {
            self.log.lock().push(format!("cache.remove {}", blob_ids.join(",")));
            self.removed.lock().extend(blob_ids.iter().cloned());
            Ok(blob_ids.len() as i64)
        }
        async fn release_local_copy(&self, path: &Path, _exclude: &[String]) -> Result<bool, DomainError> {
            self.log
                .lock()
                .push(format!("cache.release_local_copy {}", path.display()).replace('\\', "/"));
            self.released.lock().push(path.to_path_buf());
            Ok(true)
        }
    }

    struct FakeLocalFiles;

    impl LocalBlobFilesPort for FakeLocalFiles {
        fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
            Ok(PathBuf::from("/data/uploads").join(&blob_ref.object_key))
        }
    }

    struct FakeRemote {
        fail_with: Mutex<Option<String>>,
        deleted: Mutex<Vec<String>>,
        log: CallLog,
    }

    #[async_trait]
    impl BlobStorePort for FakeRemote {
        async fn probe(&self) -> Result<bool, DomainError> {
            Ok(true)
        }
        async fn store(
            &self,
            _source_ref: &str,
            _asset_id: Option<&str>,
            _kind: BlobKind,
            _metadata: &AssetMetadata,
            _options: StoreOptions,
        ) -> Result<BlobRef, DomainError> {
            Err(DomainError::storage_unavailable("telegram"))
        }
        async fn get(&self, _blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
            Ok(None)
        }
        async fn download(&self, _blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
            Ok(destination_path.to_path_buf())
        }
        async fn delete(&self, _blob_id: &str) -> Result<(), DomainError> {
            Ok(())
        }
    }

    #[async_trait]
    impl RemoteBlobStorePort for FakeRemote {
        async fn store_many(&self, _uploads: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError> {
            Ok(Vec::new())
        }
        async fn delete_ref(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
            if let Some(code) = self.fail_with.lock().clone() {
                return Err(DomainError::simple(code, "unavailable"));
            }
            self.log.lock().push(format!("remote.delete_ref {}", blob_ref.id));
            self.deleted.lock().push(blob_ref.id.clone());
            Ok(())
        }
        async fn read_range(&self, _blob_ref: &BlobRef, _start: i64, _length: i64) -> Result<Vec<u8>, DomainError> {
            Ok(Vec::new())
        }
    }

    struct FakeIndex(CallLog);

    #[async_trait]
    impl SearchIndexPort for FakeIndex {
        async fn index_asset(&self, _asset: &bento_domain::assets::Asset) -> Result<(), DomainError> {
            Ok(())
        }
        async fn index_ocr(&self, _block: &bento_domain::indexing::OCRBlock) -> Result<(), DomainError> {
            Ok(())
        }
        async fn index_embedding(&self, _record: &bento_domain::indexing::EmbeddingRecord) -> Result<(), DomainError> {
            Ok(())
        }
        async fn remove_asset(&self, asset_id: &str) -> Result<(), DomainError> {
            self.0.lock().push(format!("index.remove_asset {asset_id}"));
            Ok(())
        }
        async fn search(
            &self,
            _query: &bento_domain::search::SearchQuery,
        ) -> Result<bento_domain::search::SearchResults, DomainError> {
            Ok(bento_domain::search::SearchResults {
                items: Vec::new(),
                facets: Vec::new(),
                next_cursor: None,
            })
        }
    }

    struct Harness {
        service: TrashService,
        catalog: Arc<FakeCatalog>,
        cache: Arc<FakeCache>,
        remote: Arc<FakeRemote>,
        jobs: Arc<MemoryJobs>,
        log: CallLog,
    }

    fn harness() -> Harness {
        let log = CallLog::default();
        let catalog = Arc::new(FakeCatalog {
            log: log.clone(),
            ..FakeCatalog::default()
        });
        let cache = Arc::new(FakeCache {
            log: log.clone(),
            ..FakeCache::default()
        });
        let remote = Arc::new(FakeRemote {
            fail_with: Mutex::new(None),
            deleted: Mutex::new(Vec::new()),
            log: log.clone(),
        });
        let jobs = Arc::new(MemoryJobs::default());
        let provider_remote = remote.clone();
        let provider: RemoteStoreProvider =
            Arc::new(move || Some(provider_remote.clone() as Arc<dyn RemoteBlobStorePort>));
        let service = TrashService::new(
            catalog.clone(),
            cache.clone(),
            Arc::new(FakeLocalFiles),
            provider,
            jobs.clone(),
            Arc::new(TickingClock::default()),
            vec![Arc::new(FakeIndex(log.clone())) as Arc<dyn SearchIndexPort>],
        );
        Harness {
            service,
            catalog,
            cache,
            remote,
            jobs,
            log,
        }
    }

    fn trash(catalog: &FakeCatalog, id: &str, blobs: Vec<BlobRef>) {
        catalog.items.lock().insert(
            id.to_string(),
            blobs
                .into_iter()
                .map(|blob_ref| PurgeBlob {
                    blob_ref,
                    remote_deleted: false,
                })
                .collect(),
        );
    }

    fn shared_row(added_by: i64) -> SharedTrashRow {
        SharedTrashRow {
            mounted: true,
            owned: false,
            added_by: Some(added_by),
            unsent: false,
        }
    }

    #[tokio::test]
    async fn what_somebody_else_added_to_a_shared_space_stays_in_the_trash() {
        let h = harness();
        for (id, added_by) in [("ast_mine", 2), ("ast_theirs", 1)] {
            trash(&h.catalog, id, vec![blob(id, id, StorageBackend::Telegram, 1)]);
            h.catalog.shared.lock().insert(id.into(), shared_row(added_by));
        }
        trash(&h.catalog, "ast_personal", vec![]);
        let theirs = ["ast_theirs".to_string()];
        // Nobody knows who asks: nothing of a shared space goes.
        assert_eq!(h.service.purge(&["ast_mine".into()], true).await.unwrap().kept, 1);

        let service = h
            .service
            .clone()
            .with_account_id(Arc::new(|| Box::pin(async { Ok(Some(2)) })));
        let error = service.purge_requested(&theirs).await.unwrap_err();
        assert_eq!(error.code, SPACE_PURGE_NOT_ALLOWED);
        assert!(h.remote.deleted.lock().is_empty(), "nothing left the cloud");
        let result = service.empty(&SpaceScope::default()).await.unwrap();
        assert_eq!((result.purged, result.kept), (2, 1));
        assert_eq!(*h.remote.deleted.lock(), ["ast_mine"]);
        assert_eq!(h.catalog.trashed_ids(10, &SpaceScope::default()).await.unwrap(), theirs);
        assert!(h.jobs.enqueued().is_empty(), "keeping it is not something to try again");
    }

    #[tokio::test]
    async fn items_of_a_space_that_is_not_mounted_stay_and_the_rest_still_goes() {
        for flag_off in [false, true] {
            for retention in [false, true] {
                let h = harness();
                for id in ["ast_a", "ast_space", "ast_z"] {
                    trash(&h.catalog, id, vec![blob(id, id, StorageBackend::Telegram, 1)]);
                }
                let row = SharedTrashRow {
                    mounted: flag_off,
                    owned: true,
                    ..shared_row(2)
                };
                h.catalog.shared.lock().insert("ast_space".into(), row);
                let service = h
                    .service
                    .clone()
                    .with_account_id(Arc::new(|| Box::pin(async { Ok(Some(2)) })))
                    .with_shared_spaces(!flag_off);

                let result = if retention {
                    service.purge_expired(100).await.unwrap()
                } else {
                    service.empty(&SpaceScope::default()).await.unwrap()
                };

                assert_eq!((result.purged, result.kept), (2, 1), "{flag_off} {retention}");
                assert!(result.deferred.is_empty() && h.jobs.enqueued().is_empty());
                let mut deleted = h.remote.deleted.lock().clone();
                deleted.sort();
                assert_eq!(deleted, ["ast_a", "ast_z"]);
                assert_eq!(
                    h.catalog.trashed_ids(10, &SpaceScope::default()).await.unwrap(),
                    ["ast_space"]
                );
            }
        }
    }

    #[tokio::test]
    async fn restoring_stays_in_one_space_that_takes_changes() {
        let h = harness();
        for id in ["ast_mine", "ast_space"] {
            trash(&h.catalog, id, vec![]);
        }
        h.catalog.shared.lock().insert("ast_space".into(), shared_row(2));
        let both = ["ast_mine".to_string(), "ast_space".to_string()];
        assert_eq!(h.service.restore(&both).await.unwrap_err().code, "space_mismatch");
        // The space is not mounted here.
        assert_eq!(h.service.restore(&both[1..]).await.unwrap_err().code, "space_not_found");
        let service = h.service.clone().with_spaces(open_spaces(&["spc_a"]));
        assert_eq!(service.restore(&both[1..]).await.unwrap(), 1);
        assert_eq!(service.restore(&both[..1]).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_space_unmounted_meanwhile_defers_only_its_item() {
        let h = harness();
        trash(
            &h.catalog,
            "ast_space",
            vec![blob("blb_s", "ast_space", StorageBackend::Telegram, 1)],
        );
        trash(&h.catalog, "ast_personal", vec![]);
        *h.remote.fail_with.lock() = Some("space_not_found".to_string());
        let result = h.service.empty(&SpaceScope::default()).await.unwrap();
        assert_eq!((result.purged, result.deferred), (1, vec!["ast_space".to_string()]));
    }

    #[tokio::test]
    async fn purge_deletes_remote_parts_and_local_copies() {
        let h = harness();
        trash(
            &h.catalog,
            "ast_remote",
            vec![blob("blb_r", "ast_remote", StorageBackend::Telegram, 2)],
        );
        trash(
            &h.catalog,
            "ast_local",
            vec![blob("blb_l", "ast_local", StorageBackend::Local, 0)],
        );

        let ids = [
            "ast_remote".to_string(),
            "ast_local".to_string(),
            "ast_remote".to_string(),
            String::new(),
        ];
        let result = h.service.purge(&ids, true).await.unwrap();

        assert_eq!(
            result,
            PurgeResult {
                purged: 2,
                deferred: Vec::new(),
                kept: 0,
            }
        );
        assert_eq!(*h.remote.deleted.lock(), vec!["blb_r".to_string()]);
        assert_eq!(*h.cache.removed.lock(), vec!["blb_r".to_string(), "blb_l".to_string()]);
        assert_eq!(
            *h.cache.released.lock(),
            vec![PathBuf::from("/data/uploads/objects/blb_l")]
        );
        assert!(h.jobs.enqueued().is_empty());
    }

    /// Same sequence as `TrashService::purge`: per item, expand -> blobs -> remote delete (each blob marked
    /// right after its delete) -> catalog rows -> local copies -> search indexes. Remote parts go before any row so a
    /// failed delete leaves the item restorable in the trash.
    #[tokio::test]
    async fn purge_runs_remote_then_catalog_then_local_then_index() {
        let h = harness();
        trash(
            &h.catalog,
            "ast_a",
            vec![
                blob("blb_r1", "ast_a", StorageBackend::Telegram, 1),
                blob("blb_r2", "ast_a", StorageBackend::Telegram, 1),
                blob("blb_l", "ast_a", StorageBackend::Local, 0),
            ],
        );
        trash(
            &h.catalog,
            "ast_b",
            vec![blob("blb_b", "ast_b", StorageBackend::Local, 0)],
        );

        h.service
            .purge(&["ast_a".to_string(), "ast_b".to_string()], true)
            .await
            .unwrap();

        let expected: Vec<String> = [
            "catalog.expand ast_a",
            "catalog.purge_blobs ast_a",
            "remote.delete_ref blb_r1",
            "catalog.mark_remote_deleted blb_r1",
            "remote.delete_ref blb_r2",
            "catalog.mark_remote_deleted blb_r2",
            "catalog.purge ast_a",
            "cache.remove blb_r1,blb_r2,blb_l",
            "cache.release_local_copy /data/uploads/objects/blb_l",
            "index.remove_asset ast_a",
            "catalog.expand ast_b",
            "catalog.purge_blobs ast_b",
            "catalog.purge ast_b",
            "cache.remove blb_b",
            "cache.release_local_copy /data/uploads/objects/blb_b",
            "index.remove_asset ast_b",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(*h.log.lock(), expected);
    }

    #[tokio::test]
    async fn unavailable_remote_defers_the_item_and_queues_a_retry() {
        let h = harness();
        trash(
            &h.catalog,
            "ast_remote",
            vec![blob("blb_r", "ast_remote", StorageBackend::Telegram, 1)],
        );
        *h.remote.fail_with.lock() = Some("telegram_flood_wait".to_string());

        let result = h.service.purge(&["ast_remote".to_string()], true).await.unwrap();

        assert_eq!(
            result,
            PurgeResult {
                purged: 0,
                deferred: vec!["ast_remote".to_string()],
                kept: 0,
            }
        );
        assert!(h.catalog.items.lock().contains_key("ast_remote"));
        let enqueued = h.jobs.enqueued();
        assert_eq!(enqueued.len(), 1);
        let (job_type, payload) = &enqueued[0];
        assert_eq!(*job_type, JobType::TrashPurge);
        assert_eq!(payload.get("ids"), Some(&Value::from(vec!["ast_remote".to_string()])));
        assert_eq!(payload.get("space_id"), Some(&Value::from(PERSONAL_SPACE_ID)));

        *h.remote.fail_with.lock() = Some("integrity_failed".to_string());
        assert_eq!(
            h.service
                .purge(&["ast_remote".to_string()], true)
                .await
                .unwrap_err()
                .code,
            "integrity_failed"
        );
    }

    #[tokio::test]
    async fn an_item_that_cannot_be_purged_does_not_hold_back_the_rest() {
        for retention in [false, true] {
            let h = harness();
            // The first in line has a remote copy whose deletion fails for good; the others need nothing remote.
            trash(
                &h.catalog,
                "ast_a",
                vec![blob("blb_a", "ast_a", StorageBackend::Telegram, 1)],
            );
            trash(&h.catalog, "ast_b", vec![]);
            *h.remote.fail_with.lock() = Some("validation_failed".to_string());

            let result = if retention {
                h.service.purge_expired(100).await.unwrap()
            } else {
                h.service.empty(&SpaceScope::default()).await.unwrap()
            };

            assert_eq!((result.purged, result.deferred), (1, vec!["ast_a".to_string()]));
            assert!(h.catalog.items.lock().contains_key("ast_a"));
        }
    }

    /// More of them than one run deletes, and first in line every time.
    #[tokio::test]
    async fn expired_items_that_always_fail_do_not_use_up_a_run() {
        let h = harness();
        for index in 0..5 {
            let (id, blob_id) = (format!("ast_a{index}"), format!("blb_{index}"));
            trash(&h.catalog, &id, vec![blob(&blob_id, &id, StorageBackend::Telegram, 1)]);
        }
        for id in ["ast_b", "ast_c", "ast_d"] {
            trash(&h.catalog, id, vec![]);
        }
        *h.remote.fail_with.lock() = Some("validation_failed".to_string());

        let result = h.service.purge_expired(2).await.unwrap();
        assert_eq!((result.purged, result.deferred.len()), (2, 5));
        assert!(
            h.catalog.items.lock().contains_key("ast_d"),
            "that is all one run deletes"
        );

        // Out of reach is another matter: nothing else of that space is tried.
        *h.remote.fail_with.lock() = Some("storage_unavailable".to_string());
        let result = h.service.purge_expired(2).await.unwrap();
        assert_eq!((result.purged, result.deferred.len()), (0, 2));
        assert!(h.catalog.items.lock().contains_key("ast_d"));
    }

    #[tokio::test]
    async fn empty_attempts_each_item_once_and_queues_one_retry() {
        let h = harness();
        trash(
            &h.catalog,
            "ast_a",
            vec![blob("blb_a", "ast_a", StorageBackend::Telegram, 1)],
        );
        trash(
            &h.catalog,
            "ast_b",
            vec![blob("blb_b", "ast_b", StorageBackend::Telegram, 1)],
        );
        *h.remote.fail_with.lock() = Some("storage_unavailable".to_string());

        let result = h.service.empty(&SpaceScope::default()).await.unwrap();

        assert_eq!(result.purged, 0);
        assert_eq!(result.deferred, vec!["ast_a".to_string(), "ast_b".to_string()]);
        assert_eq!(h.jobs.enqueued().len(), 1);

        *h.remote.fail_with.lock() = None;
        let result = h.service.empty(&SpaceScope::default()).await.unwrap();
        assert_eq!(result.purged, 2);
        assert!(h.catalog.items.lock().is_empty());
    }

    #[test]
    fn unique_keeps_order_and_drops_empty_ids() {
        let ids = ["b", "a", "", "b"].map(String::from);
        assert_eq!(unique(&ids), vec!["b".to_string(), "a".to_string()]);
    }
}

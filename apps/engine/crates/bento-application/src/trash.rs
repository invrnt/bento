//! Port of `bento/application/trash.py`.
//!
//! Trash: deleted assets and folders stay restorable until purged (manually or after retention).
//!
//! Purging deletes every remote part, the local copies, and the catalog rows (sync publishes `purge` ops).
//! Items whose remote parts cannot be deleted right now stay in the trash and are retried by a job.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::spaces::{PERSONAL_SPACE_ID, with_space};
use bento_domain::storage::StorageBackend;
use bento_domain::trash::{TrashItem, TrashItemType};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::repositories::ClockPort;
use bento_ports::search::SearchIndexPort;
use bento_ports::trash::{PurgeBlob, PurgeScope};

use crate::storage_pipeline::{LocalBlobFilesPort, RemoteStoreProvider};

pub const TRASH_PURGE_PRIORITY: i64 = 7;
pub const TRASH_PURGE_MAX_ATTEMPTS: i64 = 10;

/// Errors that mean "the remote store cannot delete right now" (`_REMOTE_UNAVAILABLE`).
fn remote_unavailable(error: &DomainError) -> bool {
    matches!(
        error.code.as_str(),
        "storage_unavailable" | "telegram_flood_wait" | "vault_locked" | "vault_not_found"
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
}

#[async_trait]
pub trait TrashCatalogPort: Send + Sync {
    /// `(items, next_cursor)`. Python defaults: `cursor = None`, `limit = 50`.
    async fn list(&self, cursor: Option<&str>, limit: i64) -> Result<(Vec<TrashItem>, Option<String>), DomainError>;

    async fn restore(&self, ids: &[String]) -> Result<i64, DomainError>;

    /// Python default: `limit = 100`.
    async fn expired(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<TrashItem>, DomainError>;

    async fn purge(&self, ids: &[String]) -> Result<i64, DomainError>;

    /// Python default: `limit = 500`.
    async fn trashed_ids(&self, limit: i64) -> Result<Vec<String>, DomainError>;

    async fn expand(&self, ids: &[String]) -> Result<PurgeScope, DomainError>;

    async fn purge_blobs(&self, asset_ids: &[String]) -> Result<Vec<PurgeBlob>, DomainError>;

    async fn mark_remote_deleted(&self, blob_ids: &[String]) -> Result<(), DomainError>;

    async fn thumbnail_asset_ids(&self, asset_ids: &[String]) -> Result<HashSet<String>, DomainError>;
}

#[async_trait]
pub trait TrashCachePort: Send + Sync {
    async fn remove(&self, blob_ids: &[String]) -> Result<i64, DomainError>;

    /// Python default: `exclude_blob_ids = ()`.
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
}

impl TrashService {
    /// `search_indexes`: Python default `()`.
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
        }
    }

    /// Python defaults: `cursor = None`, `limit = 50`.
    pub async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
    ) -> Result<(Vec<TrashEntry>, Option<String>), DomainError> {
        let (items, next_cursor) = self.catalog.list(cursor, limit).await?;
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
        Ok((entries, next_cursor))
    }

    pub async fn restore(&self, ids: &[String]) -> Result<i64, DomainError> {
        self.catalog.restore(&unique(ids)).await
    }

    /// Python default: `retry_later = True`.
    pub async fn purge(&self, ids: &[String], retry_later: bool) -> Result<PurgeResult, DomainError> {
        let mut purged = 0;
        let mut deferred: Vec<String> = Vec::new();
        for item_id in unique(ids) {
            let single = [item_id.clone()];
            let scope = self.catalog.expand(&single).await?;
            if scope.top_level_ids.is_empty() {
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
        Ok(PurgeResult { purged, deferred })
    }

    pub async fn empty(&self) -> Result<PurgeResult, DomainError> {
        let mut purged = 0;
        let mut deferred: Vec<String> = Vec::new();
        let mut attempted: HashSet<String> = HashSet::new();
        loop {
            let ids: Vec<String> = self
                .catalog
                .trashed_ids(500)
                .await?
                .into_iter()
                .filter(|id| !attempted.contains(id))
                .collect();
            if ids.is_empty() {
                break;
            }
            attempted.extend(ids.iter().cloned());
            let result = self.purge(&ids, false).await?;
            purged += result.purged;
            deferred.extend(result.deferred);
        }
        if !deferred.is_empty() {
            self.enqueue_retry(&deferred).await?;
        }
        Ok(PurgeResult { purged, deferred })
    }

    /// Python default: `limit = 100`.
    pub async fn purge_expired(&self, limit: i64) -> Result<PurgeResult, DomainError> {
        let items = self.catalog.expired(self.clock.now(), limit).await?;
        if items.is_empty() {
            return Ok(PurgeResult::default());
        }
        let ids: Vec<String> = items.into_iter().map(|item| item.id).collect();
        self.purge(&ids, false).await
    }

    async fn enqueue_retry(&self, deferred: &[String]) -> Result<(), DomainError> {
        let mut payload = Map::new();
        payload.insert("ids".to_string(), Value::from(deferred.to_vec()));
        self.jobs
            .enqueue(
                JobType::TrashPurge,
                TRASH_PURGE_PRIORITY,
                with_space(&payload, PERSONAL_SPACE_ID),
                EnqueueOptions {
                    asset_id: None,
                    max_attempts: TRASH_PURGE_MAX_ATTEMPTS,
                },
            )
            .await?;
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
        log: CallLog,
    }

    #[async_trait]
    impl TrashCatalogPort for FakeCatalog {
        async fn list(
            &self,
            _cursor: Option<&str>,
            _limit: i64,
        ) -> Result<(Vec<TrashItem>, Option<String>), DomainError> {
            Ok((Vec::new(), None))
        }
        async fn restore(&self, ids: &[String]) -> Result<i64, DomainError> {
            let mut items = self.items.lock();
            Ok(ids.iter().filter(|id| items.remove(*id).is_some()).count() as i64)
        }
        async fn expired(&self, _now: DateTime<Utc>, _limit: i64) -> Result<Vec<TrashItem>, DomainError> {
            Ok(Vec::new())
        }
        async fn purge(&self, ids: &[String]) -> Result<i64, DomainError> {
            self.log.lock().push(format!("catalog.purge {}", ids.join(",")));
            let mut items = self.items.lock();
            Ok(ids.iter().filter(|id| items.remove(*id).is_some()).count() as i64)
        }
        async fn trashed_ids(&self, _limit: i64) -> Result<Vec<String>, DomainError> {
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
                .push(format!("cache.release_local_copy {}", path.display()));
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
                deferred: Vec::new()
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

    /// Same sequence as Python's `TrashService.purge`: per item, expand -> blobs -> remote delete (each blob marked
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
                deferred: vec!["ast_remote".to_string()]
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

        let result = h.service.empty().await.unwrap();

        assert_eq!(result.purged, 0);
        assert_eq!(result.deferred, vec!["ast_a".to_string(), "ast_b".to_string()]);
        assert_eq!(h.jobs.enqueued().len(), 1);

        *h.remote.fail_with.lock() = None;
        let result = h.service.empty().await.unwrap();
        assert_eq!(result.purged, 2);
        assert!(h.catalog.items.lock().is_empty());
    }

    #[test]
    fn unique_keeps_order_and_drops_empty_ids() {
        let ids = ["b", "a", "", "b"].map(String::from);
        assert_eq!(unique(&ids), vec!["b".to_string(), "a".to_string()]);
    }
}

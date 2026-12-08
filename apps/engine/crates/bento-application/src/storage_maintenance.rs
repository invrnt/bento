//! Port of `bento/application/storage_maintenance.py`. Owner: see docs/architecture/rust-migration.md.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use bento_domain::errors::DomainError;
use bento_domain::storage::StorageBackend;
use bento_ports::blob_store::BlobStorePort;
use bento_ports::storage_maintenance::{CacheReclaimResult, CacheUsage, EphemeralCachePort, StorageInventoryPort};

/// Returns the store whose reachability decides whether cached copies may be evicted (None: not ready). Never fails.
pub type MaintenanceStoreProvider = Arc<dyn Fn() -> Option<Arc<dyn BlobStorePort>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageMaintenanceStatus {
    pub connection_state: String,
    pub can_reclaim: bool,
    pub fully_remote: bool,
    pub reclaimable_bytes: i64,
    pub reclaimable_files: i64,
    pub local_blob_count: i64,
    pub telegram_blob_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageReclaimResult {
    pub freed_bytes: i64,
    pub deleted_files: i64,
    pub retained_bytes: i64,
    pub retained_files: i64,
    pub skipped_recent_files: i64,
}

/// Local copies of uploaded originals (`cache_entries`), evictable because they can be downloaded again.
#[async_trait]
pub trait BlobCacheMaintenancePort: Send + Sync {
    async fn evictable_usage(&self) -> Result<CacheUsage, DomainError>;

    /// `max_bytes`: None evicts every evictable entry.
    async fn evict(&self, max_bytes: Option<i64>) -> Result<CacheReclaimResult, DomainError>;
}

/// "Liberar espacio": drops reproducible temp files and cached copies of originals already in the vault.
///
/// Blobs that exist only on this device are never touched, so reclaiming no longer requires every blob to be
/// remote; it requires a reachable remote store so evicted originals can be fetched again.
pub struct StorageMaintenanceService {
    storage_backend: StorageBackend,
    remote_store: MaintenanceStoreProvider,
    inventory: Arc<dyn StorageInventoryPort>,
    cache: Arc<dyn EphemeralCachePort>,
    blob_cache: Option<Arc<dyn BlobCacheMaintenancePort>>,
}

fn empty_usage() -> CacheUsage {
    CacheUsage { bytes: 0, files: 0 }
}

impl StorageMaintenanceService {
    pub fn new(
        storage_backend: StorageBackend,
        remote_store: MaintenanceStoreProvider,
        inventory: Arc<dyn StorageInventoryPort>,
        cache: Arc<dyn EphemeralCachePort>,
        blob_cache: Option<Arc<dyn BlobCacheMaintenancePort>>,
    ) -> Self {
        Self {
            storage_backend,
            remote_store,
            inventory,
            cache,
            blob_cache,
        }
    }

    pub async fn status(&self) -> Result<StorageMaintenanceStatus, DomainError> {
        let inventory = self.inventory.summarize().await?;
        let usage = self.cache.usage().await?;
        let cached = match &self.blob_cache {
            Some(blob_cache) => blob_cache.evictable_usage().await?,
            None => empty_usage(),
        };
        let connection_state = self.connection_state().await;
        Ok(StorageMaintenanceStatus {
            can_reclaim: connection_state == "connected",
            connection_state: connection_state.to_string(),
            fully_remote: inventory.local_blobs == 0 && inventory.telegram_blobs == inventory.total_blobs,
            reclaimable_bytes: usage.bytes + cached.bytes,
            reclaimable_files: usage.files + cached.files,
            local_blob_count: inventory.local_blobs,
            telegram_blob_count: inventory.telegram_blobs,
        })
    }

    pub async fn reclaim(&self) -> Result<StorageReclaimResult, DomainError> {
        if self.connection_state().await != "connected" {
            return Err(DomainError::storage_unavailable(StorageBackend::Telegram.as_str()));
        }
        let temp = self.cache.reclaim().await?;
        let cached = match &self.blob_cache {
            Some(blob_cache) => blob_cache.evict(None).await?,
            None => CacheReclaimResult {
                freed_bytes: 0,
                deleted_files: 0,
                retained: empty_usage(),
                skipped_recent_files: 0,
            },
        };
        Ok(StorageReclaimResult {
            freed_bytes: temp.freed_bytes + cached.freed_bytes,
            deleted_files: temp.deleted_files + cached.deleted_files,
            retained_bytes: temp.retained.bytes + cached.retained.bytes,
            retained_files: temp.retained.files + cached.retained.files,
            skipped_recent_files: temp.skipped_recent_files + cached.skipped_recent_files,
        })
    }

    async fn connection_state(&self) -> &'static str {
        if self.storage_backend == StorageBackend::Local {
            return "not_configured";
        }
        let Some(store) = (self.remote_store)() else {
            return "unavailable";
        };
        match store.probe().await {
            Ok(true) => "connected",
            Ok(false) | Err(_) => "unavailable",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::FakeBlobStore;
    use bento_ports::storage_maintenance::StorageInventory;
    use parking_lot::Mutex;

    struct StaticInventory(StorageInventory);

    #[async_trait]
    impl StorageInventoryPort for StaticInventory {
        async fn summarize(&self) -> Result<StorageInventory, DomainError> {
            Ok(self.0.clone())
        }
    }

    /// In-memory ephemeral cache: `bytes` reclaimable until `reclaim` runs.
    struct FakeEphemeral {
        bytes: Mutex<i64>,
    }

    #[async_trait]
    impl EphemeralCachePort for FakeEphemeral {
        async fn usage(&self) -> Result<CacheUsage, DomainError> {
            let bytes = *self.bytes.lock();
            Ok(CacheUsage {
                bytes,
                files: i64::from(bytes > 0),
            })
        }

        async fn reclaim(&self) -> Result<CacheReclaimResult, DomainError> {
            let mut bytes = self.bytes.lock();
            let freed = *bytes;
            *bytes = 0;
            Ok(CacheReclaimResult {
                freed_bytes: freed,
                deleted_files: i64::from(freed > 0),
                retained: CacheUsage { bytes: 0, files: 0 },
                skipped_recent_files: 1,
            })
        }
    }

    fn connected() -> MaintenanceStoreProvider {
        let store: Arc<dyn BlobStorePort> = Arc::new(FakeBlobStore::default());
        Arc::new(move || Some(store.clone()))
    }

    fn unreachable() -> MaintenanceStoreProvider {
        let store = FakeBlobStore::default();
        *store.probe_error.lock() = true;
        let store: Arc<dyn BlobStorePort> = Arc::new(store);
        Arc::new(move || Some(store.clone()))
    }

    fn service(
        backend: StorageBackend,
        remote: MaintenanceStoreProvider,
        inventory: StorageInventory,
        bytes: i64,
    ) -> StorageMaintenanceService {
        StorageMaintenanceService::new(
            backend,
            remote,
            Arc::new(StaticInventory(inventory)),
            Arc::new(FakeEphemeral {
                bytes: Mutex::new(bytes),
            }),
            None,
        )
    }

    #[tokio::test]
    async fn service_reclaims_when_the_remote_store_is_connected() {
        let service = service(
            StorageBackend::Telegram,
            connected(),
            StorageInventory {
                total_blobs: 4,
                telegram_blobs: 4,
                local_blobs: 0,
            },
            7,
        );
        let status = service.status().await.unwrap();
        let result = service.reclaim().await.unwrap();
        assert_eq!(status.connection_state, "connected");
        assert!(status.can_reclaim);
        assert!(status.fully_remote);
        assert_eq!(status.reclaimable_bytes, 7);
        assert_eq!(result.freed_bytes, 7);
    }

    #[tokio::test]
    async fn service_blocks_reclaim_only_when_the_remote_store_is_unreachable() {
        let none: MaintenanceStoreProvider = Arc::new(|| None);
        for remote in [unreachable(), none] {
            let unavailable = service(
                StorageBackend::Telegram,
                remote,
                StorageInventory {
                    total_blobs: 1,
                    telegram_blobs: 1,
                    local_blobs: 0,
                },
                0,
            );
            assert_eq!(unavailable.status().await.unwrap().connection_state, "unavailable");
            assert_eq!(unavailable.reclaim().await.unwrap_err().code, "storage_unavailable");
        }

        let mixed = service(
            StorageBackend::Telegram,
            connected(),
            StorageInventory {
                total_blobs: 2,
                telegram_blobs: 1,
                local_blobs: 1,
            },
            0,
        );
        let status = mixed.status().await.unwrap();
        assert!(!status.fully_remote);
        assert!(status.can_reclaim);
        assert_eq!(mixed.reclaim().await.unwrap().freed_bytes, 0);

        let local = service(
            StorageBackend::Local,
            Arc::new(|| None),
            StorageInventory {
                total_blobs: 1,
                telegram_blobs: 0,
                local_blobs: 1,
            },
            0,
        );
        assert_eq!(local.status().await.unwrap().connection_state, "not_configured");
        assert_eq!(local.reclaim().await.unwrap_err().code, "storage_unavailable");
    }
}

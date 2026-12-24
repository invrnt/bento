//! A vault remote blob store stand-in: records uploads, keeps one "part" per blob on disk and fails on demand.
//! Encryption over the fake Telegram cloud is covered by `bento-infrastructure/tests/t3_storage_pipeline`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::Notify;

use bento_application::storage_pipeline::RemoteStoreProvider;
use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::file_io::sha256_file;
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort, RemoteBlobUpload, StoreOptions};

pub struct RecordingRemote {
    dir: tempfile::TempDir,
    failures: Mutex<VecDeque<Option<DomainError>>>,
    stored: Mutex<Vec<BlobRef>>,
    downloads: Mutex<Vec<String>>,
    held: Mutex<Option<Arc<HeldStore>>>,
}

/// One `store` that waits in the middle.
#[derive(Default)]
pub struct HeldStore {
    pub started: Notify,
    pub release: Notify,
}

impl RecordingRemote {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            failures: Mutex::new(VecDeque::new()),
            stored: Mutex::new(Vec::new()),
            downloads: Mutex::new(Vec::new()),
            held: Mutex::new(None),
        }
    }

    /// The next `store` says when it started and waits to be released.
    pub fn hold_next(&self) -> Arc<HeldStore> {
        let held = Arc::new(HeldStore::default());
        *self.held.lock().unwrap() = Some(held.clone());
        held
    }

    /// Queue the outcome of the next `store` (`None` lets one call through).
    pub fn fail_next(&self, failure: Option<DomainError>) {
        self.failures.lock().unwrap().push_back(failure);
    }

    pub fn stored(&self) -> Vec<BlobRef> {
        self.stored.lock().unwrap().clone()
    }

    pub fn downloads(&self) -> Vec<String> {
        self.downloads.lock().unwrap().clone()
    }

    /// What Telegram has of that blob from now on.
    pub fn replace(&self, blob_id: &str, content: &[u8]) {
        std::fs::write(self.part_path(blob_id), content).unwrap();
    }

    fn part_path(&self, blob_id: &str) -> PathBuf {
        self.dir.path().join(blob_id)
    }
}

#[async_trait]
impl BlobStorePort for RecordingRemote {
    async fn probe(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn store(
        &self,
        source_ref: &str,
        asset_id: Option<&str>,
        kind: BlobKind,
        metadata: &AssetMetadata,
        options: StoreOptions,
    ) -> Result<BlobRef, DomainError> {
        let held = self.held.lock().unwrap().take();
        if let Some(held) = held {
            held.started.notify_one();
            held.release.notified().await;
        }
        let failure = self.failures.lock().unwrap().pop_front();
        if let Some(Some(error)) = failure {
            return Err(error);
        }
        let source = Path::new(source_ref);
        if sha256_file(source).map_err(|error| DomainError::invalid(error.to_string()))? != metadata.sha256 {
            return Err(DomainError::validation_failed("source changed", None));
        }
        let blob_id = format!("tg_{}", uuid::Uuid::new_v4().simple());
        std::fs::copy(source, self.part_path(&blob_id)).unwrap();
        let size = std::fs::metadata(source).unwrap().len() as i64;
        let mut encryption = EncryptionMetadata::new(EncryptionMode::AesGcmStream);
        encryption.key_epoch = Some(1);
        encryption.format_version = 2;
        let blob = BlobRef {
            sha256: Some(metadata.sha256.clone()),
            encryption,
            parts: vec![BlobPart::new(0, "-1001", "1", size + 52)?],
            space_id: options.space_id,
            ..BlobRef::new(
                &blob_id,
                asset_id.map(str::to_owned),
                StorageBackend::Telegram,
                kind,
                format!("vault/{blob_id}"),
                size,
            )?
        };
        self.stored.lock().unwrap().push(blob.clone());
        Ok(blob)
    }

    async fn get(&self, _blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        Ok(None)
    }

    async fn download(&self, blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
        self.downloads.lock().unwrap().push(blob_ref.id.clone());
        std::fs::copy(self.part_path(&blob_ref.id), destination_path).unwrap();
        Ok(destination_path.to_path_buf())
    }

    async fn delete(&self, _blob_id: &str) -> Result<(), DomainError> {
        Ok(())
    }
}

#[async_trait]
impl RemoteBlobStorePort for RecordingRemote {
    async fn store_many(&self, uploads: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError> {
        let mut refs = Vec::new();
        for upload in uploads {
            let options = StoreOptions {
                space_id: upload.space_id.clone(),
                ..StoreOptions::default()
            };
            refs.push(
                self.store(
                    &upload.source_ref,
                    upload.asset_id.as_deref(),
                    upload.kind,
                    &upload.metadata,
                    options,
                )
                .await?,
            );
        }
        Ok(refs)
    }

    async fn delete_ref(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        let _ = std::fs::remove_file(self.part_path(&blob_ref.id));
        Ok(())
    }

    async fn read_range(&self, blob_ref: &BlobRef, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        let data = std::fs::read(self.part_path(&blob_ref.id)).unwrap();
        let start = (start as usize).min(data.len());
        let end = (start + length as usize).min(data.len());
        Ok(data[start..end].to_vec())
    }
}

/// A provider whose vault readiness a test can flip.
#[derive(Clone)]
pub struct RemoteSwitch(Arc<Mutex<Option<Arc<RecordingRemote>>>>);

impl RemoteSwitch {
    pub fn new(store: Option<Arc<RecordingRemote>>) -> Self {
        Self(Arc::new(Mutex::new(store)))
    }

    pub fn set(&self, store: Option<Arc<RecordingRemote>>) {
        *self.0.lock().unwrap() = store;
    }

    pub fn provider(&self) -> RemoteStoreProvider {
        let slot = self.0.clone();
        Arc::new(move || {
            slot.lock()
                .unwrap()
                .clone()
                .map(|store| store as Arc<dyn RemoteBlobStorePort>)
        })
    }
}

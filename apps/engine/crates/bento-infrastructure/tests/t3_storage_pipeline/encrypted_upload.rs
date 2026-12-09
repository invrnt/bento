//! Ingestion is local first and the job uploads encrypted parts, with
//! the real `TelegramVaultBlobStore` (v2 streaming AEAD) over the fake Telegram cloud.

use std::path::Path;
use std::sync::Arc;

use bento_application::ingestion::assets::UploadedAssetFile;
use bento_application::storage_pipeline::UploadOutcome;
use bento_domain::jobs::{JobStatus, JobType};
use bento_domain::security::EncryptionMode;
use bento_domain::storage::{BlobKind, StorageBackend};
use bento_ports::blob_store::RemoteBlobStorePort;
use bento_ports::jobs::JobQueuePort;
use serde_json::json;

use crate::support::{KIB, ready_device};
use crate::{pipeline_for, run_remote_uploads};

fn files_under(root: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ingestion_is_local_first_and_the_job_uploads_encrypted_parts() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store: Arc<dyn RemoteBlobStorePort> = Arc::new(device.blob_store_sized(8 * KIB));
    let components = pipeline_for(&tmp.path().join("data"), device.db.clone(), store.clone());
    let content = b"factura confidencial ".repeat(2000);
    let source = tmp.path().join("incoming").join("factura.txt");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, &content).unwrap();

    let result = components
        .ingestion
        .upload_file(UploadedAssetFile::new(&source, "factura.txt"))
        .await
        .unwrap();

    let local = result.blob_ref.clone().expect("a local blob ref");
    assert_eq!(local.backend, StorageBackend::Local);
    let (jobs, _) = components.jobs.list(None, 100).await.unwrap();
    let queued: Vec<_> = jobs
        .iter()
        .filter(|job| job.type_ == JobType::RemoteUpload)
        .map(|job| (job.status, job.payload["blob_id"].clone(), job.priority))
        .collect();
    assert_eq!(queued, [(JobStatus::Queued, json!(local.id), 2)]);
    let local_path = components.local_resolver.resolve(&local).unwrap();
    assert!(
        device.file_documents().await.is_empty(),
        "nothing leaves the device before the job runs"
    );

    assert_eq!(run_remote_uploads(&components).await, 1);

    let remote = components
        .blob_refs
        .latest_for_asset(&result.asset.id, BlobKind::Original)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remote.backend, StorageBackend::Telegram);
    assert_eq!(remote.encryption.mode, EncryptionMode::AesGcmStream);
    assert_eq!(remote.encryption.format_version, 2);
    assert!(remote.parts.len() > 1, "{} parts", remote.parts.len());
    assert_eq!(remote.sha256.as_deref(), Some(result.asset.metadata.sha256.as_str()));
    assert_eq!(
        components.pipeline.upload(&local.id).await.unwrap().outcome,
        UploadOutcome::Missing
    );
    assert!(components.blob_refs.get(&local.id).await.unwrap().is_none());
    let cached = components.cache.lookup(&remote.id).await.unwrap().expect("cache entry");
    assert_eq!(cached, std::fs::canonicalize(&local_path).unwrap());
    assert_eq!(std::fs::read(&local_path).unwrap(), content);
    let cloud_files = files_under(&device.cloud_dir);
    assert!(!cloud_files.is_empty());
    for document in cloud_files {
        let bytes = std::fs::read(&document).unwrap();
        assert!(
            !bytes.windows(20).any(|window| window == b"factura confidencial"),
            "plaintext in {}",
            document.display()
        );
    }
    assert_eq!(
        components.content.materialize_original(&result.asset.id).await.unwrap(),
        std::fs::canonicalize(&local_path).unwrap()
    );

    // The parts decrypt back to the original bytes.
    let restored = tmp.path().join("restored.txt");
    store.download(&remote, &restored).await.unwrap();
    assert_eq!(std::fs::read(&restored).unwrap(), content);
}

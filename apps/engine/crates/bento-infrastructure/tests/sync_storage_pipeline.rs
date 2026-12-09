//! The storage pipeline's catalog writes (ingest, remote upload swap, trash, restore, purge) reach peers through
//! change capture.
//!
//! The worker's job runner drives the
//! remote-upload handler; `bento-worker` is not a dependency of this crate, so `run_remote_uploads` below runs the
//! handler's single-blob path (`StoragePipelineService::upload`, then complete) for each claimed job.

mod sync_support;

use std::collections::HashSet;
use std::sync::Arc;

use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::security::StreamingBlobCipher;
use bento_adapters::storage::telegram_vault_blob_store::{
    PartStoreCapabilities, SQLiteUploadSessionStore, TelegramVaultBlobStore, TelegramVaultBlobStoreDeps,
};
use bento_application::ingestion::assets::UploadedAssetFile;
use bento_application::spaces::SpaceSessions;
use bento_application::storage_pipeline::RemoteStoreProvider;
use bento_domain::jobs::JobType;
use bento_domain::storage::StorageBackend;
use bento_domain::sync::{SyncEntity, SyncOpKind};
use bento_infrastructure::mtproto::wiring::WiredBlobRefLookup;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{
    BuildStoragePipelineOptions, StoragePipelineComponents, build_storage_pipeline,
};
use bento_ports::blob_store::RemoteBlobStorePort;
use bento_ports::jobs::{ClaimOptions, JobQueuePort};
use bento_ports::repositories::ClockPort;
use serde_json::Value;
use sync_support::{SyncClock, SyncDevice, asset_col, create_vault, join_vault, make_cloud_device, synced_state};

/// The device's vault over the fake Telegram parts.
fn vault_remote_store(device: &SyncDevice, part_size_bytes: i64) -> Arc<dyn RemoteBlobStorePort> {
    let clock: Arc<dyn ClockPort> = device.clock.clone();
    let deps = TelegramVaultBlobStoreDeps {
        spaces: Arc::new(SpaceSessions::new(device.vault.clone())),
        parts: device.runtime.parts.clone(),
        capabilities: PartStoreCapabilities::default(),
        cipher: Arc::new(StreamingBlobCipher::default()),
        sessions: Arc::new(SQLiteUploadSessionStore::new(device.db.clone())),
        catalog: Arc::new(WiredBlobRefLookup(SQLiteBlobRefCatalog::new(
            device.db.clone(),
            clock.clone(),
        ))),
        clock,
        temp_dir: device.dir.join("cache").join("remote-blobs"),
    };
    Arc::new(TelegramVaultBlobStore::new(deps, Some(part_size_bytes), None).unwrap())
}

fn pipeline(
    device: &SyncDevice,
    tmp: &std::path::Path,
    store: Arc<dyn RemoteBlobStorePort>,
) -> Arc<StoragePipelineComponents> {
    let data_dir = tmp.join(format!("{}-data", device.name));
    std::fs::create_dir_all(data_dir.join("db")).unwrap();
    let settings = Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        storage_backend: "fake".to_owned(),
        ..Settings::default()
    };
    let remote: RemoteStoreProvider = Arc::new(move || Some(store.clone()));
    build_storage_pipeline(
        &settings,
        BuildStoragePipelineOptions {
            remote: Some(remote),
            session_factory: Some(device.db.clone()),
            ..BuildStoragePipelineOptions::default()
        },
    )
    .unwrap()
}

/// Claims and runs every queued `remote_upload` job; returns how many ran.
async fn run_remote_uploads(components: &StoragePipelineComponents) -> i64 {
    let mut ran = 0;
    loop {
        let job = components
            .jobs
            .claim_next(
                "worker-test",
                ClaimOptions {
                    types: Some(HashSet::from([JobType::RemoteUpload])),
                    deferral: None,
                },
            )
            .await
            .unwrap();
        let Some(job) = job else { break };
        let blob_id = job
            .payload
            .get("blob_id")
            .and_then(Value::as_str)
            .expect("blob_id")
            .to_owned();
        components.pipeline.upload(&blob_id).await.unwrap();
        components.jobs.complete(&job.id).await.unwrap();
        ran += 1;
    }
    ran
}

async fn outbox_ops(device: &SyncDevice) -> Vec<(String, String)> {
    device
        .adapters
        .outbox
        .page(0, 500)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| {
            (
                entry.operation.entity.as_str().to_owned(),
                entry.operation.kind.as_str().to_owned(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_upload_completion_publishes_the_blob_and_releases_held_asset_ops() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let cloud = tmp.path().join("cloud");
    let first = make_cloud_device(tmp.path(), &cloud, "laptop", &clock);
    let second = make_cloud_device(tmp.path(), &cloud, "desktop", &clock);

    create_vault(&first).await;
    join_vault(&second, &first).await;
    first.sync().await;
    second.sync().await;
    let components = pipeline(&first, tmp.path(), vault_remote_store(&first, 4096));

    let source = tmp.path().join("incoming").join("factura.txt");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"factura confidencial ".repeat(600)).unwrap();
    let uploaded = components
        .ingestion
        .upload_file(UploadedAssetFile::new(&source, "factura.txt"))
        .await
        .unwrap();
    let asset_id = uploaded.asset.id.clone();
    let local_ref = uploaded.blob_ref.clone().expect("a local blob ref");
    assert_eq!(local_ref.backend, StorageBackend::Local);

    first.push().await;
    second.pull().await;
    assert!(!synced_state(&second.db).assets.contains_key(&asset_id));
    // Held: no remote original yet.
    assert!(
        outbox_ops(&first)
            .await
            .contains(&("asset".to_owned(), "upsert".to_owned()))
    );

    assert_eq!(run_remote_uploads(&components).await, 1);
    let pending = first.adapters.outbox.page(0, 500).await.unwrap();
    let blob_ops: Vec<_> = pending
        .into_iter()
        .map(|entry| entry.operation)
        .filter(|operation| operation.entity == SyncEntity::Blob)
        .collect();
    assert_eq!(blob_ops.len(), 1);
    assert_eq!(blob_ops[0].kind, SyncOpKind::Upsert);
    assert_eq!(blob_ops[0].fields.get("asset_id"), Some(&Value::from(asset_id.clone())));
    assert_eq!(blob_ops[0].fields.get("kind"), Some(&Value::from("original")));
    assert!(blob_ops[0].fields["parts"].as_array().unwrap().len() > 1);

    first.push().await;
    assert!(first.adapters.outbox.page(0, 500).await.unwrap().is_empty());
    second.pull().await;
    let state = synced_state(&second.db);
    assert_eq!(state.assets[&asset_id][asset_col::FILENAME], Value::from("factura.txt"));
    let remote: Vec<(String, Vec<Value>)> = state
        .blobs
        .iter()
        .filter(|(_, value)| value[0] == Value::from(asset_id.clone()))
        .map(|(blob_id, value)| (blob_id.clone(), value.clone()))
        .collect();
    assert_eq!(remote.len(), 1);
    let (remote_id, blob) = &remote[0];
    assert_ne!(remote_id, &local_ref.id);
    assert!(blob[7].as_array().unwrap().len() > 1);
    assert_eq!(synced_state(&first.db), state);

    clock.tick();
    components.drive.delete_asset(&asset_id).await.unwrap();
    first.push().await;
    second.pull().await;
    assert!(!synced_state(&second.db).assets[&asset_id][asset_col::DELETED_AT].is_null());

    clock.tick();
    assert_eq!(components.trash.restore(&[asset_id.clone()]).await.unwrap(), 1);
    first.push().await;
    second.pull().await;
    assert!(synced_state(&second.db).assets[&asset_id][asset_col::DELETED_AT].is_null());

    clock.tick();
    components.drive.delete_asset(&asset_id).await.unwrap();
    components.trash.purge(&[asset_id.clone()], true).await.unwrap();
    let purged: HashSet<String> = outbox_ops(&first)
        .await
        .into_iter()
        .filter(|(_, kind)| kind == "purge")
        .map(|(entity, _)| entity)
        .collect();
    assert!(purged.contains("asset") && purged.contains("blob"), "{purged:?}");
    first.push().await;
    second.pull().await;
    let state = synced_state(&second.db);
    assert!(!state.assets.contains_key(&asset_id));
    assert!(!state.blobs.contains_key(remote_id));
    assert_eq!(state, synced_state(&first.db));
}

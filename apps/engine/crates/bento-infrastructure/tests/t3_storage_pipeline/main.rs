//! Storage pipeline and storage factory tests that need the
//! composed pipeline with the real vault blob store over the fake Telegram cloud (nothing touches the network).
//!
//! Job/retry/flood/activity/eviction behaviour through the worker dispatcher is in
//! `bento-worker/tests/t3_remote_upload_jobs`.

mod encrypted_upload;
mod storage_factory;
mod thumbnail_packs;

#[allow(dead_code)]
#[path = "../t3_telegram_vault_a/support.rs"]
mod support;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use bento_adapters::db::engine::Database;
use bento_application::storage_pipeline::RemoteStoreProvider;
use bento_domain::jobs::JobType;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{
    BuildStoragePipelineOptions, StoragePipelineComponents, build_storage_pipeline,
};
use bento_ports::blob_store::RemoteBlobStorePort;
use bento_ports::jobs::{ClaimOptions, JobQueuePort};
use serde_json::Value;

/// The pipeline of `data_dir` with a switchable remote store, on an existing catalog.
pub fn pipeline_for(
    data_dir: &Path,
    db: Database,
    store: Arc<dyn RemoteBlobStorePort>,
) -> Arc<StoragePipelineComponents> {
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
            session_factory: Some(db),
            ..BuildStoragePipelineOptions::default()
        },
    )
    .unwrap()
}

/// Claims and runs every queued `remote_upload` job through the pipeline; returns how many ran.
pub async fn run_remote_uploads(components: &StoragePipelineComponents) -> i64 {
    let mut ran = 0;
    while let Some(job) = components
        .jobs
        .claim_next(
            "worker-test",
            ClaimOptions {
                types: Some(HashSet::from([JobType::RemoteUpload])),
                deferral: None,
            },
        )
        .await
        .unwrap()
    {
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

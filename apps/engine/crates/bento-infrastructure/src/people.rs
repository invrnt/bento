//! People (`docs/design/people.md`): the service the HTTP routes and the worker share.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use bento_adapters::db::Database;
use bento_adapters::people::{FaceAddonAnalyzer, PetAddonAnalyzer, SQLitePeopleStore};
use bento_adapters::storage::cache::CachedBlobSourceMaterializer;
use bento_adapters::sync::{SQLiteHlcSource, SQLiteSyncOutbox, SQLiteSyncStateStore};
use bento_application::media::service::{BlobSourceMaterializerPort, MaterializedPath};
use bento_application::people::PeopleService;
use bento_application::sync::AssetIndexRecorder;
use bento_application::sync::ports::AssetIndexRecorderPort;
use bento_domain::errors::DomainError;
use bento_domain::storage::BlobRef;
use bento_ports::repositories::ClockPort;

use crate::settings::Settings;
use crate::storage_pipeline::StoragePipelineComponents;

/// The cache materializer as the application's port; the cache lease lives as long as the result.
struct PreviewMaterializer(Arc<CachedBlobSourceMaterializer>);

#[async_trait]
impl BlobSourceMaterializerPort for PreviewMaterializer {
    async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError> {
        let materialized = self.0.materialize(blob_ref).await?;
        Ok(MaterializedPath::with_guard(
            materialized.path.clone(),
            Box::new(materialized),
        ))
    }
}

pub fn people_service(
    settings: &Settings,
    database: &Database,
    pipeline: &StoragePipelineComponents,
    clock: Arc<dyn ClockPort>,
) -> Arc<PeopleService> {
    let recorder: Option<Arc<dyn AssetIndexRecorderPort>> = (settings.storage_backend.as_str() != "local").then(|| {
        Arc::new(AssetIndexRecorder::new(
            Arc::new(SQLiteSyncOutbox::new(database.clone())),
            Arc::new(SQLiteHlcSource::new(database.clone())),
            Arc::new(SQLiteSyncStateStore::new(database.clone())),
        )) as Arc<dyn AssetIndexRecorderPort>
    });
    let analyzes = !cfg!(any(target_os = "android", target_os = "ios"));
    let data_dir = || Some(PathBuf::from(&settings.data_dir));
    let analyzer = analyzes.then(|| Arc::new(FaceAddonAnalyzer::new(data_dir(), None)) as _);
    let pet_analyzer = analyzes.then(|| Arc::new(PetAddonAnalyzer::new(data_dir(), None)) as _);
    Arc::new(PeopleService::new(
        Arc::new(SQLitePeopleStore::new(database.clone())),
        analyzer,
        pet_analyzer,
        pipeline.blob_refs.clone(),
        Arc::new(PreviewMaterializer(pipeline.materializer.clone())),
        recorder,
        clock,
    ))
}

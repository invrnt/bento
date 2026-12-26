//! The provider and index flavour are chosen at run time; the
//! caller says which one it passes: [`EmbeddingProvider`] and [`EmbeddingIndex`].

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::assets::{Asset, AssetKind, ProcessingState};
use bento_domain::details;
use bento_domain::errors::{DomainError, STORAGE_UNAVAILABLE};
use bento_domain::indexing::{EmbeddingRecord, can_index_asset, format_asset_metadata_text, sha1_hex};
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::smart_search::{
    DEFAULT_CHUNK_TOKENS, EMBEDDING_BATCH_SIZE, EmbeddingSpace, MAX_CHUNKS_PER_ASSET, Modality, TextChunk, Vector,
    chunk_text, legacy_space_id, truncate_and_renormalize,
};
use bento_domain::storage::BlobKind;
use bento_ports::indexing::{AssetSourceKindsPort, EmbeddingMetadataContextPort};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::providers::EmbeddingProviderPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};

use crate::indexing::{Flag, flag};
use crate::media::completion::store_processing_state;
use crate::media::service::{BlobPathResolverPort, BlobRefCatalogPort, BlobSourceMaterializerPort};
use crate::sync::ports::{AssetIndexRecorderPort, EmbeddingIndexRecord};
use crate::work_budget::{check_safe_boundary, is_work_budget_exceeded};

pub use bento_ports::indexing::{
    ChunkVector, ChunkVectorIndexPort, EmbeddingTextCatalogPort, EmbeddingVectorIndexPort, EmbeddingVectorProviderPort,
};

/// The smart search slice of `ports.providers.EmbeddingProviderPort` this service uses: vectors are already
/// truncated to `space.dims` and normalised, and the provider applies the document prefix.
pub type SpaceEmbeddingProviderPort = dyn EmbeddingProviderPort;

/// Which provider flavour the service embeds with.
#[derive(Clone)]
pub enum EmbeddingProvider {
    Legacy(Arc<dyn EmbeddingVectorProviderPort>),
    Space(Arc<SpaceEmbeddingProviderPort>),
}

impl EmbeddingProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        match self {
            Self::Legacy(provider) => provider.is_enabled().await,
            Self::Space(provider) => provider.is_enabled().await,
        }
    }
}

/// The vector index; an index may offer both.
#[derive(Clone, Default)]
pub struct EmbeddingIndex {
    pub chunks: Option<Arc<dyn ChunkVectorIndexPort>>,
    pub vectors: Option<Arc<dyn EmbeddingVectorIndexPort>>,
}

/// Publishes the asset's embedding to other devices (`asset_index` op, which carries `space`, and every chunk
/// with its page when there is more than one). `application.sync.ports.AssetIndexRecorderPort`.
pub type EmbeddingIndexRecorderPort = dyn AssetIndexRecorderPort;

/// Optional collaborators and limits of `EmbeddingIndexingService`.
#[derive(Clone)]
pub struct EmbeddingIndexingOptions {
    pub text_catalog: Option<Arc<dyn EmbeddingTextCatalogPort>>,
    pub index_recorder: Option<Arc<EmbeddingIndexRecorderPort>>,
    pub chunk_tokens: i64,
    pub max_chunks: i64,
    /// Small batches keep the CPU-safe default (8 chunks per request).
    pub batch_size: i64,
    pub source_kinds: Option<Arc<dyn AssetSourceKindsPort>>,
    /// Default: `False`.
    pub allow_peer_assets: Flag,
    pub metadata_context: Option<Arc<dyn EmbeddingMetadataContextPort>>,
    /// Downloads a preview that is only in the vault into the cache before its pixels are embedded. Without it,
    /// only previews already on disk are embedded.
    pub materializer: Option<Arc<dyn BlobSourceMaterializerPort>>,
}

impl Default for EmbeddingIndexingOptions {
    fn default() -> Self {
        Self {
            text_catalog: None,
            index_recorder: None,
            chunk_tokens: DEFAULT_CHUNK_TOKENS as i64,
            max_chunks: MAX_CHUNKS_PER_ASSET as i64,
            batch_size: EMBEDDING_BATCH_SIZE as i64,
            source_kinds: None,
            allow_peer_assets: flag(false),
            metadata_context: None,
            materializer: None,
        }
    }
}

pub struct EmbeddingIndexingService {
    assets: Arc<dyn AssetRepositoryPort>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    resolver: Arc<dyn BlobPathResolverPort>,
    provider: EmbeddingProvider,
    index: EmbeddingIndex,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
    options: EmbeddingIndexingOptions,
}

struct Embedded {
    record: EmbeddingRecord,
    vector: Vector,
    chunks: Vec<ChunkVector>,
    space: Option<EmbeddingSpace>,
}

impl EmbeddingIndexingService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        resolver: Arc<dyn BlobPathResolverPort>,
        provider: EmbeddingProvider,
        index: EmbeddingIndex,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
        options: EmbeddingIndexingOptions,
    ) -> Self {
        Self {
            assets,
            blob_refs,
            resolver,
            provider,
            index,
            manifest,
            clock,
            options,
        }
    }

    pub async fn process_asset_embedding(&self, asset_id: &str) -> Result<Option<EmbeddingRecord>, DomainError> {
        let Some(asset) = self.assets.get(asset_id).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
        if !self.can_index(&asset).await? {
            return Ok(None);
        }

        let pending_asset = self.mark_embedding_pending(&asset).await?;
        let embedded = match self.embed_and_mark(&asset, &pending_asset).await {
            Ok(Some(embedded)) => embedded,
            Ok(None) => return Ok(None),
            // Requeued by the worker; the asset stays pending, not failed.
            Err(error) if is_work_budget_exceeded(&error) => return Err(error),
            Err(error) => {
                if pending_asset.origin.is_some() {
                    self.mark_partial_failure(&pending_asset).await?;
                }
                return Err(error);
            }
        };
        self.record_index(&embedded).await;
        Ok(Some(embedded.record))
    }

    /// The fallible body of `process_asset_embedding`; `None` when the provider is disabled.
    async fn embed_and_mark(&self, asset: &Asset, pending_asset: &Asset) -> Result<Option<Embedded>, DomainError> {
        if !self.provider.is_enabled().await? {
            self.mark_indexed(pending_asset).await?;
            return Ok(None);
        }

        let embedded = match &self.provider {
            EmbeddingProvider::Space(provider) => self.embed_chunks(provider.as_ref(), pending_asset).await?,
            EmbeddingProvider::Legacy(provider) => {
                let (record, vector) = if pending_asset.origin.is_none() {
                    self.embed_text(provider.as_ref(), pending_asset).await?
                } else {
                    let Some(original_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Original).await?
                    else {
                        return Err(DomainError::asset_not_found(asset.id.clone()));
                    };
                    let source_path = self.resolver.resolve(&original_ref)?;
                    self.embed_asset(provider.as_ref(), pending_asset, &source_path).await?
                };
                self.write_vector(&record, &vector).await?;
                Embedded {
                    record,
                    vector,
                    chunks: Vec::new(),
                    space: None,
                }
            }
        };
        self.mark_indexed(pending_asset).await?;
        let mut payload = details! {
            "asset_id" => asset.id,
            "embedding_id" => embedded.record.id,
            "provider" => embedded.record.provider,
            "dimensions" => embedded.record.dimensions,
        };
        if let Some(space) = &embedded.space {
            payload.insert("space_id".into(), serde_json::json!(space.id));
            payload.insert("chunks".into(), serde_json::json!(embedded.chunks.len()));
        }
        self.manifest
            .append(
                ManifestEventType::EmbeddingIndexed,
                ManifestEntityType::Asset,
                &asset.id,
                payload,
            )
            .await?;
        Ok(Some(embedded))
    }

    fn peer_indexing_enabled(&self) -> bool {
        (self.options.allow_peer_assets)()
    }

    async fn can_index(&self, asset: &Asset) -> Result<bool, DomainError> {
        if asset.origin.is_some() {
            if !asset.ai_indexing_allowed() {
                tracing::info!(
                    "Skipped embedding of asset {} (origin {:?}): only this device's own files are indexed",
                    asset.id,
                    asset.origin
                );
                return Ok(false);
            }
            return Ok(true);
        }
        let Some(source_kinds) = self
            .options
            .source_kinds
            .as_ref()
            .filter(|_| self.peer_indexing_enabled())
        else {
            tracing::info!(
                "Skipped embedding of peer asset {}: peer indexing is disabled",
                asset.id
            );
            return Ok(false);
        };
        let kinds = source_kinds.kinds_for_assets(std::slice::from_ref(&asset.id)).await?;
        let kinds = kinds.get(&asset.id).cloned().unwrap_or_default();
        if !can_index_asset(asset, &kinds, true) {
            tracing::info!(
                "Skipped embedding of peer asset {}: no eligible non-Telegram device source",
                asset.id
            );
            return Ok(false);
        }
        Ok(true)
    }

    // Smart search spaces: chunks + document prefix + batches of 8 ---------------------

    async fn embed_chunks(
        &self,
        provider: &SpaceEmbeddingProviderPort,
        asset: &Asset,
    ) -> Result<Embedded, DomainError> {
        let chunks = self.chunks_for_asset(asset).await?;
        let texts: Vec<String> = chunks.iter().map(|chunk| chunk.text.clone()).collect();
        let mut vectors: Vec<Vector> = Vec::new();
        for batch in texts.chunks(self.options.batch_size.max(1) as usize) {
            check_safe_boundary()?;
            vectors.extend(provider.embed_documents(batch, Some(&asset.filename)).await?);
        }
        if vectors.len() != chunks.len() {
            return Err(DomainError::validation_failed(
                "The embedding provider returned a wrong number of vectors",
                details! {"asset_id" => asset.id},
            ));
        }
        let space = provider.space(); // after embedding: the runtime may have just started the status's space
        let mut chunk_vectors: Vec<ChunkVector> = chunks
            .iter()
            .zip(vectors.iter())
            .map(|(chunk, vector)| ChunkVector {
                chunk_no: chunk.chunk_no,
                page: chunk.page,
                vector: vector.clone(),
            })
            .collect();
        if asset.kind == AssetKind::Image && space.supports(Modality::Image) {
            if let Some(image_vector) = self.embed_image_preview(provider, asset).await? {
                let next_chunk_no = chunk_vectors.iter().map(|c| c.chunk_no + 1).max().unwrap_or(0);
                chunk_vectors.push(ChunkVector {
                    chunk_no: next_chunk_no,
                    page: None,
                    vector: image_vector.clone(),
                });
                vectors.push(image_vector);
            }
        }
        let asset_vector = asset_vector(&vectors, space.dims as i64);
        let record = space_record(&asset.id, &space, chunk_vectors.len());
        if let Some(chunk_index) = &self.index.chunks {
            chunk_index
                .index_chunk_vectors(&space.id, &record, &chunk_vectors)
                .await?;
        } else if let Some(vector_index) = &self.index.vectors {
            vector_index.index_embedding_vector(&record, &asset_vector).await?;
        } else {
            return Err(DomainError::validation_failed("No vector index is configured", None));
        }
        Ok(Embedded {
            record,
            vector: asset_vector,
            chunks: chunk_vectors,
            space: Some(space),
        })
    }

    /// Embed the photo's preview (never the original) when the active space supports images. A preview that is
    /// only in the vault is downloaded into the cache first; a transient storage error re-raises so the job retries.
    async fn embed_image_preview(
        &self,
        provider: &SpaceEmbeddingProviderPort,
        asset: &Asset,
    ) -> Result<Option<Vector>, DomainError> {
        let preview_ref = match self.blob_refs.latest_for_asset(&asset.id, BlobKind::Preview).await? {
            Some(blob) => Some(blob),
            None => self.blob_refs.latest_for_asset(&asset.id, BlobKind::Thumbnail).await?,
        };
        let Some(blob_ref) = preview_ref else {
            return Ok(None);
        };
        // Keeps the cache lease (if any) until the pixels are embedded.
        let (path, _lease) = match &self.options.materializer {
            Some(materializer) => match materializer.materialize(&blob_ref).await {
                Ok(source) => (source.path().to_path_buf(), Some(source)),
                Err(error) if error.code == STORAGE_UNAVAILABLE || is_work_budget_exceeded(&error) => {
                    return Err(error);
                }
                Err(error) => {
                    tracing::warn!(
                        asset_id = %asset.id,
                        code = %error.code,
                        "Skipped visual embedding: the image preview could not be fetched; text chunks kept"
                    );
                    return Ok(None);
                }
            },
            None => match self.resolver.resolve(&blob_ref) {
                Ok(path) if path.is_file() => (path, None),
                _ => return Ok(None),
            },
        };
        check_safe_boundary()?;
        match provider.embed_image(&path).await {
            Ok(vector) => Ok(Some(vector)),
            Err(error) if is_work_budget_exceeded(&error) => Err(error),
            Err(error) => {
                tracing::warn!(
                    asset_id = %asset.id,
                    code = %error.code,
                    "Skipped visual embedding for image preview; text chunks kept"
                );
                Ok(None)
            }
        }
    }

    /// Images in v1: OCR text plus metadata as text (pixels are added above when the active space is multimodal).
    async fn chunks_for_asset(&self, asset: &Asset) -> Result<Vec<TextChunk>, DomainError> {
        let text = self.text_for_asset(asset).await?;
        let chunks: Vec<TextChunk> = if text.trim().is_empty() {
            Vec::new()
        } else {
            chunk_text(&text, self.options.chunk_tokens as _, self.options.max_chunks as _)
                .into_iter()
                .collect()
        };
        if chunks.is_empty() {
            return Err(DomainError::validation_failed(
                "No text is available for embedding",
                details! {"asset_id" => asset.id},
            ));
        }
        Ok(chunks)
    }

    async fn indexed_text(&self, asset: &Asset) -> Result<String, DomainError> {
        let Some(text_catalog) = &self.options.text_catalog else {
            return Ok(String::new());
        };
        Ok(text_catalog
            .text_for_asset(&asset.id)
            .await?
            .unwrap_or_default()
            .trim()
            .to_string())
    }

    async fn metadata_text(&self, asset: &Asset) -> Result<String, DomainError> {
        let context = match &self.options.metadata_context {
            Some(metadata_context) => Some(metadata_context.metadata_context_for_asset(&asset.id).await?),
            None => None,
        };
        Ok(format_asset_metadata_text(asset, context.as_ref()))
    }

    // Pre-Stage-24 providers ------------------------------------------------------------

    async fn write_vector(&self, record: &EmbeddingRecord, vector: &[f64]) -> Result<(), DomainError> {
        let Some(vector_index) = &self.index.vectors else {
            return Err(DomainError::validation_failed(
                "This vector index needs a smart search provider",
                details! {"asset_id" => record.asset_id},
            ));
        };
        vector_index.index_embedding_vector(record, vector).await
    }

    async fn embed_asset(
        &self,
        provider: &dyn EmbeddingVectorProviderPort,
        asset: &Asset,
        source_path: &Path,
    ) -> Result<(EmbeddingRecord, Vector), DomainError> {
        if asset.kind == AssetKind::Image {
            return provider.embed_image(&asset.id, source_path).await;
        }
        self.embed_text(provider, asset).await
    }

    async fn embed_text(
        &self,
        provider: &dyn EmbeddingVectorProviderPort,
        asset: &Asset,
    ) -> Result<(EmbeddingRecord, Vector), DomainError> {
        let text = self.text_for_asset(asset).await?;
        if text.trim().is_empty() {
            return Err(DomainError::validation_failed(
                "No text is available for embedding",
                details! {"asset_id" => asset.id},
            ));
        }
        provider.embed_text(&asset.id, &text).await
    }

    async fn text_for_asset(&self, asset: &Asset) -> Result<String, DomainError> {
        let indexed = self.indexed_text(asset).await?;
        if asset.kind == AssetKind::Image {
            let metadata = self.metadata_text(asset).await?;
            let parts: Vec<&str> = [indexed.as_str(), metadata.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect();
            return Ok(parts.join("\n"));
        }
        if !indexed.is_empty() {
            return Ok(indexed);
        }
        self.metadata_text(asset).await
    }

    // Shared ------------------------------------------------------------------------------

    /// Publish the embedding to other devices (`asset_index` op); sync failures never fail indexing.
    ///
    /// Pre-Stage-24 providers (`mock`) publish one vector in their legacy space (`legacy:<provider>/<dims>`).
    async fn record_index(&self, embedded: &Embedded) {
        let Some(recorder) = &self.options.index_recorder else {
            return;
        };
        let record = &embedded.record;
        let entry = match &embedded.space {
            None => EmbeddingIndexRecord {
                provider: record.provider.clone(),
                dimensions: record.dimensions,
                vector: embedded.vector.clone(),
                space: Some(legacy_space_id(&record.provider, record.dimensions)),
                chunks: None,
                pages: None,
            },
            Some(space) => {
                let mut ordered: Vec<&ChunkVector> = embedded.chunks.iter().collect();
                ordered.sort_by_key(|chunk| chunk.chunk_no);
                let chunks: Vec<Vec<f64>> = ordered.iter().map(|chunk| chunk.vector.clone()).collect();
                let pages: Vec<Option<i64>> = ordered.iter().map(|chunk| chunk.page).collect();
                EmbeddingIndexRecord {
                    provider: record.provider.clone(),
                    dimensions: record.dimensions,
                    vector: embedded.vector.clone(),
                    space: Some(space.id.clone()),
                    chunks: if chunks.is_empty() { None } else { Some(chunks) },
                    pages: if pages.is_empty() { None } else { Some(pages) },
                }
            }
        };
        if let Err(error) = recorder.record_embedding(&record.asset_id, &entry).await {
            tracing::warn!("Could not queue the embedding for sync: {}", error.code);
        }
    }

    async fn mark_embedding_pending(&self, asset: &Asset) -> Result<Asset, DomainError> {
        if matches!(
            asset.processing_state,
            ProcessingState::EmbeddingPending | ProcessingState::EmbeddingReady | ProcessingState::Indexed
        ) {
            return Ok(asset.clone());
        }
        let pending = asset.transition_to(ProcessingState::EmbeddingPending, self.clock.now())?;
        store_processing_state(self.assets.as_ref(), &pending).await?;
        Ok(pending)
    }

    async fn mark_indexed(&self, asset: &Asset) -> Result<(), DomainError> {
        if asset.processing_state == ProcessingState::Indexed {
            return Ok(());
        }
        let indexed = asset.transition_to(ProcessingState::Indexed, self.clock.now())?;
        store_processing_state(self.assets.as_ref(), &indexed).await
    }

    /// Never fails because the asset is gone: the caller reports why the job failed.
    async fn mark_partial_failure(&self, asset: &Asset) -> Result<(), DomainError> {
        if asset.processing_state == ProcessingState::FailedPartial {
            return Ok(());
        }
        let failed = asset.transition_to(ProcessingState::FailedPartial, self.clock.now())?;
        self.assets
            .advance_processing_state(&failed.id, failed.processing_state, failed.updated_at)
            .await?;
        Ok(())
    }
}

fn space_record(asset_id: &str, space: &EmbeddingSpace, chunks: usize) -> EmbeddingRecord {
    let digest = sha1_hex(format!("{}:{asset_id}", space.id).as_bytes());
    EmbeddingRecord {
        id: format!("emb_{}", &digest[..24]),
        asset_id: asset_id.to_string(),
        provider: space.model_id.clone(),
        vector_ref: format!("chunks:{chunks}"),
        dimensions: space.dims as i64,
    }
}

/// One vector per asset for sync and pre-chunk indexes: the normalised mean of its chunks.
fn asset_vector(vectors: &[Vector], dims: i64) -> Vector {
    if vectors.len() == 1 {
        return vectors[0].clone();
    }
    let width = vectors[0].len();
    let mean: Vec<f64> = (0..width)
        .map(|column| fsum(vectors.iter().map(|vector| vector[column] as f64)) / vectors.len() as f64)
        .collect();
    match truncate_and_renormalize(&mean, dims as _) {
        Ok(vector) => vector,
        Err(_) => vectors[0].clone(),
    }
}

/// `math.fsum`: exactly rounded sum (Neumaier compensation is close enough for unit vectors of ≤ 16 chunks).
fn fsum(values: impl Iterator<Item = f64>) -> f64 {
    let mut sum = 0.0_f64;
    let mut compensation = 0.0_f64;
    for value in values {
        let total = sum + value;
        if sum.abs() >= value.abs() {
            compensation += (sum - total) + value;
        } else {
            compensation += (value - total) + sum;
        }
        sum = total;
    }
    sum + compensation
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::{
        FakeAssets, FakeBlobRefs, FakeClock, FakeManifest, FakeRecorder, FakeResolver, FakeSourceKinds, Meanwhile,
        make_asset, make_peer_asset, make_ref,
    };
    use bento_domain::asset_sources::AssetSourceKind;
    use bento_domain::smart_search::{estimate_tokens, space_id_for};
    use bento_domain::storage::StorageBackend;
    use parking_lot::Mutex;
    use std::path::PathBuf;

    fn space() -> EmbeddingSpace {
        let revision = "6ea3e3a309d12a4779cfda98b8c19800d2d5da71";
        EmbeddingSpace {
            id: space_id_for("embeddinggemma-2-q8_0", revision, 4),
            model_id: "embeddinggemma-2-q8_0".into(),
            revision: revision.into(),
            dims: 4,
            modalities: Default::default(),
        }
    }

    fn unit(index: usize) -> Vector {
        let mut values = vec![0.0; 4];
        values[index % 4] = 1.0;
        values.into_iter().collect()
    }

    #[derive(Default)]
    struct SpaceProvider {
        calls: Mutex<Vec<(Vec<String>, Option<String>)>>,
        images: Mutex<Vec<PathBuf>>,
        fail: bool,
    }

    #[async_trait]
    impl EmbeddingProviderPort for SpaceProvider {
        async fn is_enabled(&self) -> Result<bool, DomainError> {
            Ok(true)
        }

        async fn embed_asset(&self, _: &str, _: &str) -> Result<EmbeddingRecord, DomainError> {
            Err(DomainError::validation_failed("not used", None))
        }

        fn space(&self) -> EmbeddingSpace {
            space()
        }

        async fn embed_query(&self, _: &str) -> Result<Vector, DomainError> {
            Err(DomainError::validation_failed("not used", None))
        }

        async fn embed_documents(&self, texts: &[String], title: Option<&str>) -> Result<Vec<Vector>, DomainError> {
            if self.fail {
                return Err(DomainError::validation_failed("server down", None));
            }
            let mut calls = self.calls.lock();
            let start: usize = calls.iter().map(|(batch, _)| batch.len()).sum();
            calls.push((texts.to_vec(), title.map(str::to_string)));
            Ok((0..texts.len()).map(|offset| unit(start + offset)).collect())
        }

        async fn embed_image(&self, path: &Path) -> Result<Vector, DomainError> {
            self.images.lock().push(path.to_path_buf());
            Err(DomainError::validation_failed(
                "pixels are not embedded in text-only spaces",
                None,
            ))
        }
    }

    #[derive(Default)]
    struct ChunkIndex {
        calls: Mutex<Vec<(String, EmbeddingRecord, Vec<ChunkVector>)>>,
    }

    #[async_trait]
    impl ChunkVectorIndexPort for ChunkIndex {
        async fn index_chunk_vectors(
            &self,
            space_id: &str,
            record: &EmbeddingRecord,
            chunks: &[ChunkVector],
        ) -> Result<(), DomainError> {
            self.calls
                .lock()
                .push((space_id.to_string(), record.clone(), chunks.to_vec()));
            Ok(())
        }
    }

    #[derive(Default)]
    struct VectorIndex {
        calls: Mutex<Vec<(EmbeddingRecord, Vec<f64>)>>,
    }

    #[async_trait]
    impl EmbeddingVectorIndexPort for VectorIndex {
        async fn index_embedding_vector(&self, record: &EmbeddingRecord, vector: &[f64]) -> Result<(), DomainError> {
            self.calls.lock().push((record.clone(), vector.to_vec()));
            Ok(())
        }
    }

    struct TextCatalog(Option<String>);

    #[async_trait]
    impl EmbeddingTextCatalogPort for TextCatalog {
        async fn text_for_asset(&self, _: &str) -> Result<Option<String>, DomainError> {
            Ok(self.0.clone())
        }
    }

    /// Pre-Stage-24 `mock`-like provider.
    #[derive(Default)]
    struct LegacyProvider {
        texts: Mutex<Vec<String>>,
        images: Mutex<Vec<PathBuf>>,
        disabled: bool,
        fail: bool,
        meanwhile: Meanwhile,
    }

    fn mock_record(asset_id: &str) -> EmbeddingRecord {
        EmbeddingRecord {
            id: format!("emb_{asset_id}"),
            asset_id: asset_id.into(),
            provider: "mock".into(),
            vector_ref: "mock".into(),
            dimensions: 4,
        }
    }

    #[async_trait]
    impl EmbeddingVectorProviderPort for LegacyProvider {
        async fn is_enabled(&self) -> Result<bool, DomainError> {
            Ok(!self.disabled)
        }

        async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
            if self.fail {
                return Err(DomainError::validation_failed("model unavailable", None));
            }
            self.texts.lock().push(text.to_string());
            Ok((mock_record(asset_id), unit(0)))
        }

        async fn embed_image(&self, asset_id: &str, path: &Path) -> Result<(EmbeddingRecord, Vector), DomainError> {
            self.meanwhile.run();
            if self.fail {
                return Err(DomainError::validation_failed("model unavailable", None));
            }
            self.images.lock().push(path.to_path_buf());
            Ok((mock_record(asset_id), unit(1)))
        }
    }

    struct Kit {
        service: EmbeddingIndexingService,
        assets: Arc<FakeAssets>,
        manifest: Arc<FakeManifest>,
        recorder: Arc<FakeRecorder>,
    }

    fn kit(
        asset: Asset,
        provider: EmbeddingProvider,
        index: EmbeddingIndex,
        text: Option<&str>,
        options: EmbeddingIndexingOptions,
    ) -> Kit {
        let assets = Arc::new(FakeAssets::with(vec![asset]));
        let manifest = Arc::new(FakeManifest::default());
        let recorder = Arc::new(FakeRecorder::default());
        let service = EmbeddingIndexingService::new(
            assets.clone(),
            Arc::new(FakeBlobRefs::with(vec![make_ref(
                "blob_1",
                Some("asset_1"),
                BlobKind::Original,
                StorageBackend::Local,
            )])),
            Arc::new(FakeResolver {
                root: PathBuf::from("/data"),
            }),
            provider,
            index,
            manifest.clone(),
            Arc::new(FakeClock::default()),
            EmbeddingIndexingOptions {
                text_catalog: Some(Arc::new(TextCatalog(text.map(str::to_string)))),
                index_recorder: Some(recorder.clone()),
                ..options
            },
        );
        Kit {
            service,
            assets,
            manifest,
            recorder,
        }
    }

    fn long_text() -> String {
        (0..900)
            .map(|n| format!("La factura número {n} de la luz vence el mes que viene y hay que pagarla."))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[tokio::test]
    async fn long_document_is_chunked_capped_and_sent_in_batches_of_eight() {
        let provider = Arc::new(SpaceProvider::default());
        let index = Arc::new(ChunkIndex::default());
        let text = long_text();
        let kit = kit(
            make_asset("asset_1", AssetKind::Document, ProcessingState::BlobStored),
            EmbeddingProvider::Space(provider.clone()),
            EmbeddingIndex {
                chunks: Some(index.clone()),
                vectors: None,
            },
            Some(&text),
            EmbeddingIndexingOptions::default(),
        );

        let record = kit.service.process_asset_embedding("asset_1").await.unwrap().unwrap();

        let calls = provider.calls.lock();
        assert_eq!(
            calls.iter().map(|(batch, _)| batch.len()).collect::<Vec<_>>(),
            vec![8, 8]
        );
        assert!(calls.iter().all(|(_, title)| title.as_deref() == Some("nota.txt")));
        assert!(
            calls
                .iter()
                .flat_map(|(batch, _)| batch.iter())
                .all(|text| estimate_tokens(text) <= DEFAULT_CHUNK_TOKENS)
        );
        let indexed = index.calls.lock();
        assert_eq!(indexed.len(), 1);
        let (space_id, indexed_record, chunks) = &indexed[0];
        assert_eq!(space_id, &space().id);
        assert_eq!(indexed_record, &record);
        assert_eq!(
            (record.dimensions, record.provider.as_str()),
            (4, space().model_id.as_str())
        );
        assert_eq!(
            chunks.iter().map(|chunk| chunk.chunk_no).collect::<Vec<_>>(),
            (0..MAX_CHUNKS_PER_ASSET as i64).collect::<Vec<_>>()
        );
        assert_eq!(chunks[0].vector, vec![1.0, 0.0, 0.0, 0.0]);
        assert_eq!(record.vector_ref, format!("chunks:{MAX_CHUNKS_PER_ASSET}"));
        assert!(record.id.starts_with("emb_") && record.id.len() == 28);
        assert_eq!(
            kit.assets.current("asset_1").unwrap().processing_state,
            ProcessingState::Indexed
        );
        assert_eq!(kit.manifest.types(), vec![ManifestEventType::EmbeddingIndexed]);
        let payload = kit.manifest.events.lock()[0].3.clone();
        assert_eq!(payload["space_id"], serde_json::json!(space().id));
        assert_eq!(payload["chunks"], serde_json::json!(16));
        let published = kit.recorder.embeddings.lock();
        assert_eq!(published.len(), 1);
        let sync = &published[0].1;
        assert_eq!(sync.space.as_deref(), Some(space().id.as_str()));
        assert_eq!(sync.dimensions, 4);
        let norm: f64 = sync.vector.iter().map(|value| value * value).sum();
        assert!((norm - 1.0).abs() < 1e-12);
        assert!(sync.vector.iter().all(|value| (value - 0.5).abs() < 1e-12));
        // Every chunk travels to peers, in order, with its page.
        let vectors: Vec<Vec<f64>> = chunks.iter().map(|chunk| chunk.vector.clone()).collect();
        let pages: Vec<Option<i64>> = chunks.iter().map(|chunk| chunk.page).collect();
        assert_eq!(sync.chunks.as_ref(), Some(&vectors));
        assert_eq!(sync.pages.as_ref(), Some(&pages));
    }

    #[tokio::test]
    async fn mock_provider_publishes_its_legacy_space_and_images_embed_pixels() {
        let provider = Arc::new(LegacyProvider::default());
        let index = Arc::new(VectorIndex::default());
        let kit = kit(
            make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady),
            EmbeddingProvider::Legacy(provider.clone()),
            EmbeddingIndex {
                chunks: None,
                vectors: Some(index.clone()),
            },
            None,
            EmbeddingIndexingOptions::default(),
        );

        kit.service.process_asset_embedding("asset_1").await.unwrap().unwrap();

        assert_eq!(provider.images.lock().len(), 1);
        let indexed = index.calls.lock();
        assert_eq!(indexed.len(), 1);
        assert_eq!(indexed[0].0, mock_record("asset_1"));
        assert_eq!(indexed[0].1.len(), 4);
        assert_eq!(
            kit.assets.current("asset_1").unwrap().processing_state,
            ProcessingState::Indexed
        );
        assert_eq!(kit.manifest.types(), vec![ManifestEventType::EmbeddingIndexed]);
        let published = kit.recorder.embeddings.lock();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].1.space.as_deref(), Some("legacy:mock/4"));
        assert!(published[0].1.chunks.is_none() && published[0].1.pages.is_none());
    }

    #[tokio::test]
    async fn document_without_indexed_text_embeds_its_metadata_and_text_wins_when_present() {
        let provider = Arc::new(LegacyProvider::default());
        let kit_meta = kit(
            make_asset("asset_1", AssetKind::Document, ProcessingState::BlobStored),
            EmbeddingProvider::Legacy(provider.clone()),
            EmbeddingIndex {
                chunks: None,
                vectors: Some(Arc::new(VectorIndex::default())),
            },
            None,
            EmbeddingIndexingOptions::default(),
        );
        kit_meta.service.process_asset_embedding("asset_1").await.unwrap();
        assert!(provider.texts.lock()[0].contains("nota.txt"));

        let with_text = Arc::new(LegacyProvider::default());
        let kit_text = kit(
            make_asset("asset_1", AssetKind::Document, ProcessingState::BlobStored),
            EmbeddingProvider::Legacy(with_text.clone()),
            EmbeddingIndex {
                chunks: None,
                vectors: Some(Arc::new(VectorIndex::default())),
            },
            Some("  factura de la luz  "),
            EmbeddingIndexingOptions::default(),
        );
        kit_text.service.process_asset_embedding("asset_1").await.unwrap();
        assert_eq!(*with_text.texts.lock(), vec!["factura de la luz".to_string()]);
    }

    #[tokio::test]
    async fn index_without_chunk_tables_gets_the_asset_vector() {
        let index = Arc::new(VectorIndex::default());
        let text = long_text();
        let kit = kit(
            make_asset("asset_1", AssetKind::Document, ProcessingState::BlobStored),
            EmbeddingProvider::Space(Arc::new(SpaceProvider::default())),
            EmbeddingIndex {
                chunks: None,
                vectors: Some(index.clone()),
            },
            Some(&text),
            EmbeddingIndexingOptions::default(),
        );
        kit.service.process_asset_embedding("asset_1").await.unwrap();
        let calls = index.calls.lock();
        let norm: f64 = calls[0].1.iter().map(|value| value * value).sum::<f64>().sqrt();
        assert!((norm - 1.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn budget_exhaustion_requeues_without_failing_the_asset() {
        let text = long_text();
        let provider = Arc::new(SpaceProvider::default());
        let index = Arc::new(ChunkIndex::default());
        let kit = kit(
            make_asset("asset_1", AssetKind::Document, ProcessingState::BlobStored),
            EmbeddingProvider::Space(provider.clone()),
            EmbeddingIndex {
                chunks: Some(index.clone()),
                vectors: None,
            },
            Some(&text),
            EmbeddingIndexingOptions::default(),
        );
        let clock: crate::work_budget::MonotonicFn = Arc::new(|| 1.0);
        let error =
            crate::work_budget::work_deadline(Some(0.0), Some(clock), kit.service.process_asset_embedding("asset_1"))
                .await
                .unwrap_err();
        assert!(is_work_budget_exceeded(&error));
        assert!(provider.calls.lock().is_empty());
        assert!(index.calls.lock().is_empty());
        assert_eq!(
            kit.assets.current("asset_1").unwrap().processing_state,
            ProcessingState::EmbeddingPending
        );
    }

    fn image_kit(works: bool) -> (Kit, Arc<LegacyProvider>) {
        let provider = Arc::new(LegacyProvider {
            fail: !works,
            ..Default::default()
        });
        let kit = kit(
            make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady),
            EmbeddingProvider::Legacy(provider.clone()),
            EmbeddingIndex {
                chunks: None,
                vectors: Some(Arc::new(VectorIndex::default())),
            },
            None,
            EmbeddingIndexingOptions::default(),
        );
        (kit, provider)
    }

    #[tokio::test]
    async fn changes_made_while_an_embedding_runs_survive_it() {
        for (works, state) in [
            (true, ProcessingState::Indexed),
            (false, ProcessingState::FailedPartial),
        ] {
            let (kit, provider) = image_kit(works);
            let assets = kit.assets.clone();
            provider.meanwhile.set(move || assets.edit_by_user("asset_1"));

            assert_eq!(kit.service.process_asset_embedding("asset_1").await.is_ok(), works);

            kit.assets.assert_edit_survived("asset_1");
            assert_eq!(kit.assets.current("asset_1").unwrap().processing_state, state);
        }
    }

    #[tokio::test]
    async fn an_asset_purged_while_an_embedding_runs_is_not_created_again() {
        for (works, code) in [(true, "asset_not_found"), (false, "validation_failed")] {
            let (kit, provider) = image_kit(works);
            let assets = kit.assets.clone();
            provider.meanwhile.set(move || assets.purge("asset_1"));

            let result = kit.service.process_asset_embedding("asset_1").await;

            assert_eq!(kit.assets.current("asset_1"), None);
            assert_eq!(result.unwrap_err().code, code);
            assert!(kit.manifest.types().is_empty(), "nothing is announced for it");
        }
    }

    #[tokio::test]
    async fn provider_failure_marks_partial_failure() {
        let kit = kit(
            make_asset("asset_1", AssetKind::Document, ProcessingState::BlobStored),
            EmbeddingProvider::Space(Arc::new(SpaceProvider {
                fail: true,
                ..Default::default()
            })),
            EmbeddingIndex {
                chunks: Some(Arc::new(ChunkIndex::default())),
                vectors: None,
            },
            Some("hola"),
            EmbeddingIndexingOptions::default(),
        );
        assert_eq!(
            kit.service
                .process_asset_embedding("asset_1")
                .await
                .unwrap_err()
                .message,
            "server down"
        );
        assert_eq!(
            kit.assets.current("asset_1").unwrap().processing_state,
            ProcessingState::FailedPartial
        );
    }

    #[tokio::test]
    async fn peer_assets_need_peer_indexing_and_a_device_source_and_never_fail_partial() {
        let blocked = kit(
            make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
            EmbeddingProvider::Space(Arc::new(SpaceProvider::default())),
            EmbeddingIndex {
                chunks: Some(Arc::new(ChunkIndex::default())),
                vectors: None,
            },
            Some("recibo"),
            EmbeddingIndexingOptions {
                allow_peer_assets: flag(false),
                ..Default::default()
            },
        );
        assert!(
            blocked
                .service
                .process_asset_embedding("asset_1")
                .await
                .unwrap()
                .is_none()
        );

        let source_kinds = FakeSourceKinds::default();
        source_kinds
            .kinds
            .lock()
            .insert("asset_1".into(), [AssetSourceKind::Telegram].into_iter().collect());
        let telegram_only = kit(
            make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
            EmbeddingProvider::Space(Arc::new(SpaceProvider::default())),
            EmbeddingIndex {
                chunks: Some(Arc::new(ChunkIndex::default())),
                vectors: None,
            },
            Some("recibo"),
            EmbeddingIndexingOptions {
                allow_peer_assets: flag(true),
                source_kinds: Some(Arc::new(source_kinds)),
                ..Default::default()
            },
        );
        assert!(
            telegram_only
                .service
                .process_asset_embedding("asset_1")
                .await
                .unwrap()
                .is_none()
        );

        let phone = FakeSourceKinds::default();
        phone
            .kinds
            .lock()
            .insert("asset_1".into(), [AssetSourceKind::PhoneFolder].into_iter().collect());
        let failing = kit(
            make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
            EmbeddingProvider::Space(Arc::new(SpaceProvider {
                fail: true,
                ..Default::default()
            })),
            EmbeddingIndex {
                chunks: Some(Arc::new(ChunkIndex::default())),
                vectors: None,
            },
            Some("recibo"),
            EmbeddingIndexingOptions {
                allow_peer_assets: flag(true),
                source_kinds: Some(Arc::new(phone)),
                ..Default::default()
            },
        );
        assert!(failing.service.process_asset_embedding("asset_1").await.is_err());
        assert!(failing.assets.saved().is_empty(), "peer assets stay indexed");
    }

    #[tokio::test]
    async fn short_text_without_chunk_tables_indexes_its_only_chunk_vector() {
        let index = Arc::new(VectorIndex::default());
        let kit = kit(
            make_asset("asset_1", AssetKind::Pdf, ProcessingState::BlobStored),
            EmbeddingProvider::Space(Arc::new(SpaceProvider::default())),
            EmbeddingIndex {
                chunks: None,
                vectors: Some(index.clone()),
            },
            Some("Texto corto."),
            EmbeddingIndexingOptions::default(),
        );

        let record = kit.service.process_asset_embedding("asset_1").await.unwrap().unwrap();

        let calls = index.calls.lock();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, record);
        assert_eq!(calls[0].1, vec![1.0, 0.0, 0.0, 0.0]);
    }

    #[tokio::test]
    async fn image_uses_ocr_text_and_metadata_not_pixels() {
        let provider = Arc::new(SpaceProvider::default());
        let mut asset = make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady);
        asset.filename = "playa.jpg".into();
        asset.metadata.original_filename = "playa.jpg".into();
        let mut exif = serde_json::Map::new();
        exif.insert("place".into(), serde_json::json!("Playa de la Concha"));
        asset.metadata.exif = Some(exif);
        let kit = kit(
            asset,
            EmbeddingProvider::Space(provider.clone()),
            EmbeddingIndex {
                chunks: Some(Arc::new(ChunkIndex::default())),
                vectors: None,
            },
            Some("FELIZ CUMPLE"),
            EmbeddingIndexingOptions::default(),
        );

        kit.service.process_asset_embedding("asset_1").await.unwrap().unwrap();

        let calls = provider.calls.lock();
        assert_eq!(calls.len(), 1);
        let (batch, title) = &calls[0];
        assert_eq!(title.as_deref(), Some("playa.jpg"));
        assert_eq!(batch.len(), 1);
        for expected in ["FELIZ CUMPLE", "Playa de la Concha", "playa.jpg"] {
            assert!(batch[0].contains(expected), "{expected} missing from {:?}", batch[0]);
        }
        assert!(provider.images.lock().is_empty());
    }

    #[tokio::test]
    async fn document_without_indexed_text_embeds_its_metadata() {
        let provider = Arc::new(SpaceProvider::default());
        let mut asset = make_asset("asset_1", AssetKind::Pdf, ProcessingState::BlobStored);
        asset.filename = "contrato_alquiler.pdf".into();
        asset.metadata.original_filename = "contrato_alquiler.pdf".into();
        let kit = kit(
            asset,
            EmbeddingProvider::Space(provider.clone()),
            EmbeddingIndex {
                chunks: Some(Arc::new(ChunkIndex::default())),
                vectors: None,
            },
            None,
            EmbeddingIndexingOptions::default(),
        );

        kit.service.process_asset_embedding("asset_1").await.unwrap().unwrap();

        let calls = provider.calls.lock();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, vec!["contrato_alquiler.pdf application/pdf".to_string()]);
    }

    #[tokio::test]
    async fn disabled_provider_completes_without_vector_or_manifest() {
        let index = Arc::new(VectorIndex::default());
        let kit = kit(
            make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady),
            EmbeddingProvider::Legacy(Arc::new(LegacyProvider {
                disabled: true,
                ..Default::default()
            })),
            EmbeddingIndex {
                chunks: None,
                vectors: Some(index.clone()),
            },
            None,
            EmbeddingIndexingOptions::default(),
        );

        assert!(kit.service.process_asset_embedding("asset_1").await.unwrap().is_none());

        assert!(index.calls.lock().is_empty());
        assert!(kit.manifest.types().is_empty());
        assert!(kit.recorder.embeddings.lock().is_empty());
        assert_eq!(
            kit.assets.current("asset_1").unwrap().processing_state,
            ProcessingState::Indexed
        );
    }

    #[tokio::test]
    async fn legacy_provider_failure_marks_partial_failure() {
        let kit = kit(
            make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady),
            EmbeddingProvider::Legacy(Arc::new(LegacyProvider {
                fail: true,
                ..Default::default()
            })),
            EmbeddingIndex {
                chunks: None,
                vectors: Some(Arc::new(VectorIndex::default())),
            },
            None,
            EmbeddingIndexingOptions::default(),
        );

        let error = kit.service.process_asset_embedding("asset_1").await.unwrap_err();

        assert_eq!(error.message, "model unavailable");
        assert_eq!(
            kit.assets.current("asset_1").unwrap().processing_state,
            ProcessingState::FailedPartial
        );
    }

    #[test]
    fn fsum_is_compensated() {
        assert_eq!(fsum([0.1, 0.2, 0.3].into_iter()), 0.6);
    }
}

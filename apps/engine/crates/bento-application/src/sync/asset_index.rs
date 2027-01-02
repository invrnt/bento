//! Explicit `asset_index` ops: OCR text and embeddings travel to peers so they never re-run OCR/embeddings.
//!
//! Size cap (architecture § Batches): an `asset_index` op whose fields exceed `MAX_INDEX_OP_BYTES` of JSON has its
//! `ocr_text` cut to `MAX_INDEX_TEXT_BYTES` and its `pdf_pages` to `MAX_INDEX_TEXT_BYTES` in total (pages kept in
//! order, the last one cut, later ones left out), measured as encoded JSON. Peers then index the first part of a
//! very long document only; the device that ran OCR keeps its full local index.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::people::{FaceLabel, FacesRecord, PetsRecord, labels_to_field, pet_labels_to_field};
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use bento_domain::sync_index::{MAX_INDEX_OP_BYTES, embedding_fields, fit_index_fields, ocr_fields};
use bento_domain::sync_state::CAPTURE;
use bento_ports::sync::{HlcSourcePort, SyncOutboxPort, SyncStateRepositoryPort};

use crate::sync::ports::{AssetIndexRecorderPort, EmbeddingIndexRecord};

/// `AssetIndexRecorderPort` over the outbox. A no-op until the vault is ready on this device.
pub struct AssetIndexRecorder {
    outbox: Arc<dyn SyncOutboxPort>,
    hlc: Arc<dyn HlcSourcePort>,
    state: Arc<dyn SyncStateRepositoryPort>,
}

impl AssetIndexRecorder {
    pub fn new(
        outbox: Arc<dyn SyncOutboxPort>,
        hlc: Arc<dyn HlcSourcePort>,
        state: Arc<dyn SyncStateRepositoryPort>,
    ) -> Self {
        Self { outbox, hlc, state }
    }

    pub async fn record_ocr(
        &self,
        asset_id: &str,
        ocr_text: &str,
        pdf_pages: &[(i64, String)],
        language: Option<&str>,
    ) -> Result<(), DomainError> {
        self.record(asset_id, ocr_fields(ocr_text, pdf_pages, language)).await
    }

    pub async fn record_embedding(&self, asset_id: &str, record: &EmbeddingIndexRecord) -> Result<(), DomainError> {
        let fields = embedding_fields(
            &record.provider,
            record.dimensions,
            &record.vector,
            record.space.as_deref(),
            record.chunks.as_deref(),
            record.pages.as_deref(),
        );
        self.record(asset_id, fields).await
    }

    async fn record(&self, asset_id: &str, fields: Map<String, Value>) -> Result<(), DomainError> {
        let Some(device_id) = self.device_id().await? else {
            return Ok(());
        };
        let fields = fit_index_fields(&fields, MAX_INDEX_OP_BYTES);
        let operation = SyncOperation {
            op_id: uuid::Uuid::new_v4().to_string(),
            hlc: self.hlc.next().await?,
            device_id,
            entity: SyncEntity::AssetIndex,
            entity_id: asset_id.to_string(),
            kind: SyncOpKind::Upsert,
            fields,
        };
        self.outbox.record(&operation).await
    }

    async fn device_id(&self) -> Result<Option<String>, DomainError> {
        let Some(raw) = self.state.get_value(CAPTURE).await? else {
            return Ok(None);
        };
        let device_id = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|value| value.get("device_id").and_then(Value::as_str).map(str::to_string));
        Ok(device_id.filter(|value| !value.is_empty()))
    }
}

#[async_trait]
impl AssetIndexRecorderPort for AssetIndexRecorder {
    async fn record_ocr(
        &self,
        asset_id: &str,
        ocr_text: &str,
        pdf_pages: &[(i64, String)],
        language: Option<&str>,
    ) -> Result<(), DomainError> {
        AssetIndexRecorder::record_ocr(self, asset_id, ocr_text, pdf_pages, language).await
    }

    async fn record_embedding(&self, asset_id: &str, record: &EmbeddingIndexRecord) -> Result<(), DomainError> {
        AssetIndexRecorder::record_embedding(self, asset_id, record).await
    }

    async fn record_faces(&self, asset_id: &str, faces: Option<&FacesRecord>) -> Result<(), DomainError> {
        let value = faces.map_or(Value::Null, FacesRecord::to_field);
        self.record(asset_id, Map::from_iter([("faces".to_string(), value)]))
            .await
    }

    async fn record_pets(&self, asset_id: &str, pets: &PetsRecord) -> Result<(), DomainError> {
        self.record(asset_id, Map::from_iter([("pets".to_string(), pets.to_field())]))
            .await
    }

    async fn clear_faces(&self, asset_id: &str) -> Result<(), DomainError> {
        let fields = Map::from_iter([
            ("faces".to_string(), Value::Null),
            ("face_labels".to_string(), Value::Array(Vec::new())),
            ("pets".to_string(), Value::Null),
            ("pet_labels".to_string(), Value::Array(Vec::new())),
        ]);
        self.record(asset_id, fields).await
    }

    async fn record_face_labels(&self, asset_id: &str, labels: &[FaceLabel]) -> Result<(), DomainError> {
        self.record(
            asset_id,
            Map::from_iter([("face_labels".to_string(), labels_to_field(labels))]),
        )
        .await
    }

    async fn record_pet_labels(&self, asset_id: &str, labels: &[FaceLabel]) -> Result<(), DomainError> {
        self.record(
            asset_id,
            Map::from_iter([("pet_labels".to_string(), pet_labels_to_field(labels))]),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::{MemoryHlc, MemoryOutbox, MemorySyncState, json_text};
    use serde_json::json;

    #[tokio::test]
    async fn index_ops_wait_for_the_vault_and_carry_the_device_id() {
        let outbox = MemoryOutbox::new_unclocked();
        let state = MemorySyncState::new();
        let recorder = AssetIndexRecorder::new(outbox.clone(), Arc::new(MemoryHlc::new("dev_a")), state.clone());
        recorder
            .record_ocr("asset_1", "Total", &[(1, "Total".to_string())], Some("es"))
            .await
            .unwrap();
        assert!(outbox.recorded().is_empty(), "no vault yet: nothing is recorded");

        state.put(
            "capture",
            &json_text(&json!({"vault_id": "vlt_1", "device_id": "dev_a"})),
        );
        recorder
            .record_ocr("asset_1", "Total", &[(1, "Total".to_string())], Some("es"))
            .await
            .unwrap();
        let recorded = outbox.recorded();
        assert_eq!(recorded.len(), 1);
        let operation = &recorded[0];
        assert_eq!(operation.entity, SyncEntity::AssetIndex);
        assert_eq!(operation.kind, SyncOpKind::Upsert);
        assert_eq!(operation.entity_id, "asset_1");
        assert_eq!(operation.device_id, "dev_a");
        assert_eq!(operation.fields.get("ocr_text"), Some(&json!("Total")));
    }
}

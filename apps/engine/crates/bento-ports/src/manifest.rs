//! Port of `bento/ports/manifest.py`. Owner: see docs/architecture/rust-migration.md.

use async_trait::async_trait;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::manifest::{ManifestEntityType, ManifestEvent, ManifestEventType};

#[async_trait]
pub trait ManifestJournalPort: Send + Sync {
    async fn next_id(&self) -> Result<String, DomainError>;

    async fn append(
        &self,
        r#type: ManifestEventType,
        entity_type: ManifestEntityType,
        entity_id: &str,
        payload: Map<String, Value>,
    ) -> Result<ManifestEvent, DomainError>;

    async fn export_jsonl(&self) -> Result<(), DomainError>;
}

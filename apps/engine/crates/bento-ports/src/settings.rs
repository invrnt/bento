//! Port of `bento/ports/settings.py`. Owner: see docs/architecture/rust-migration.md.

use std::collections::HashMap;

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::settings::{PersistedSettings, PublicSettings, SecretReferenceMutation};

#[async_trait]
pub trait SettingsRepositoryPort: Send + Sync {
    async fn load(&self) -> Result<PersistedSettings, DomainError>;

    async fn compare_and_set(
        &self,
        expected_revision: i64,
        values: &HashMap<String, String>,
        secret_references: &HashMap<String, SecretReferenceMutation>,
    ) -> Result<PersistedSettings, DomainError>;

    async fn get_public_settings(&self) -> Result<PublicSettings, DomainError>;

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError>;
}

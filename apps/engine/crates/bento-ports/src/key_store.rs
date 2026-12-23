use async_trait::async_trait;

use bento_domain::errors::DomainError;

pub const TELEGRAM_SESSION: &str = "telegram.session";
/// `{channel id: access hash}` of the shared spaces' channels this account can name (JSON).
pub const TELEGRAM_SPACE_CHANNELS: &str = "telegram.space_channels";
pub const VAULT_KEYRING: &str = "vault.keyring";
pub const DEVICE_IDENTITY: &str = "device.identity";

/// Secret material created at runtime. Values are encrypted at rest and never leave the backend.
#[async_trait]
pub trait KeyStorePort: Send + Sync {
    async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError>;

    async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError>;

    async fn delete(&self, name: &str) -> Result<(), DomainError>;
}

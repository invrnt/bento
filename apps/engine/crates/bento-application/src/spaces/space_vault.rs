//! One shared space seen as a `VaultSessionPort`, for its sync engine and loop (which take a vault session).

use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::security::{DeviceIdentity, VaultKeyring};
use bento_domain::vault::{VaultHeader, VaultLayout, VaultStatus};
use bento_ports::spaces::SpaceSessionPort;
use bento_ports::vault::{HeaderMutation, VaultContext, VaultSessionPort};

/// The context and keyring are the space's; the device and the status are the personal vault's. A shared space has
/// no vault header (its `space-header` belongs to `sync::shared`) and is mounted through `SpaceSessionPort::install`.
#[derive(Clone)]
pub struct SpaceVaultSession {
    sessions: Arc<dyn SpaceSessionPort>,
    vault: Arc<dyn VaultSessionPort>,
    space_id: String,
}

fn unsupported(what: &str) -> DomainError {
    DomainError::validation_failed(format!("A shared space cannot {what} through the vault session"), None)
}

impl SpaceVaultSession {
    pub fn new(sessions: Arc<dyn SpaceSessionPort>, vault: Arc<dyn VaultSessionPort>, space_id: String) -> Self {
        Self {
            sessions,
            vault,
            space_id,
        }
    }
}

#[async_trait]
impl VaultSessionPort for SpaceVaultSession {
    async fn status(&self) -> Result<VaultStatus, DomainError> {
        self.vault.status().await
    }

    async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        self.sessions.current(&self.space_id).await
    }

    async fn require(&self) -> Result<VaultContext, DomainError> {
        self.sessions.require(&self.space_id).await
    }

    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        self.vault.device_identity().await
    }

    async fn install(&self, _layout: &VaultLayout, _keyring: &VaultKeyring) -> Result<VaultStatus, DomainError> {
        Err(unsupported("be installed"))
    }

    async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        self.sessions.update_keyring(&self.space_id, keyring).await
    }

    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        Ok(None)
    }

    async fn update_header(&self, _mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        Err(unsupported("publish a vault header"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spaces::test_support::{SPACE_ID, grant, member_keys, shared_device, space_keyring};
    use bento_domain::errors::VALIDATION_FAILED;
    use bento_domain::spaces::{SpaceEndReason, SpaceKind};

    #[tokio::test]
    async fn the_context_is_the_shared_spaces_and_the_device_is_the_personal_vaults() {
        let shared = shared_device().await;
        let vault = SpaceVaultSession::new(
            shared.sessions.clone(),
            shared.device.vault.clone(),
            SPACE_ID.to_string(),
        );
        assert!(vault.current().await.unwrap().is_none(), "not mounted yet");

        let grant = grant(shared.user_id().await, member_keys(1, 7), space_keyring(&[1]));
        shared.sessions.install(&grant).await.unwrap();
        let context = vault.require().await.unwrap();
        assert_eq!((context.space_id.as_str(), context.kind), (SPACE_ID, SpaceKind::Shared));
        assert_eq!(
            vault.device_identity().await.unwrap().device_id,
            context.device.device_id
        );
        assert!(vault.read_header().await.unwrap().is_none());
        let refused = vault.install(&context.layout, &context.keyring).await.unwrap_err();
        assert_eq!(refused.code, VALIDATION_FAILED);

        shared.sessions.unmount(SPACE_ID, SpaceEndReason::Left).await.unwrap();
        assert!(vault.current().await.unwrap().is_none(), "its loop has nothing to do");
    }
}

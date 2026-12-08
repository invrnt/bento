//! Port of `bento/application/spaces.py`.
//!
//! `SpaceSessionPort` over the personal vault session (Stage 32: the only mounted space is `personal`).

use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::security::VaultKeyring;
use bento_domain::spaces::{PERSONAL_SPACE, PERSONAL_SPACE_ID, SpaceInfo, SpaceKind};
use bento_ports::spaces::{SpaceContext, SpaceSessionPort};
use bento_ports::vault::VaultSessionPort;

/// Mounted spaces of this device. The personal space is the vault session; shared spaces arrive in Stage 34.
#[derive(Clone)]
pub struct SpaceSessions {
    vault: Arc<dyn VaultSessionPort>,
}

impl SpaceSessions {
    pub fn new(vault: Arc<dyn VaultSessionPort>) -> Self {
        Self { vault }
    }

    pub fn vault(&self) -> &Arc<dyn VaultSessionPort> {
        &self.vault
    }

    pub async fn spaces(&self) -> Result<Vec<SpaceInfo>, DomainError> {
        Ok(vec![PERSONAL_SPACE.clone()])
    }

    pub async fn current(&self, space_id: &str) -> Result<Option<SpaceContext>, DomainError> {
        if space_id != PERSONAL_SPACE_ID {
            return Ok(None);
        }
        let context = self.vault.current().await?;
        Ok(context.map(personal))
    }

    pub async fn require(&self, space_id: &str) -> Result<SpaceContext, DomainError> {
        if space_id != PERSONAL_SPACE_ID {
            return Err(DomainError::space_not_found(space_id));
        }
        Ok(personal(self.vault.require().await?))
    }

    pub async fn update_keyring(&self, space_id: &str, keyring: &VaultKeyring) -> Result<(), DomainError> {
        if space_id != PERSONAL_SPACE_ID {
            return Err(DomainError::space_not_found(space_id));
        }
        self.vault.update_keyring(keyring).await
    }
}

#[async_trait]
impl SpaceSessionPort for SpaceSessions {
    async fn spaces(&self) -> Result<Vec<SpaceInfo>, DomainError> {
        SpaceSessions::spaces(self).await
    }

    async fn current(&self, space_id: &str) -> Result<Option<SpaceContext>, DomainError> {
        SpaceSessions::current(self, space_id).await
    }

    async fn require(&self, space_id: &str) -> Result<SpaceContext, DomainError> {
        SpaceSessions::require(self, space_id).await
    }

    async fn update_keyring(&self, space_id: &str, keyring: &VaultKeyring) -> Result<(), DomainError> {
        SpaceSessions::update_keyring(self, space_id, keyring).await
    }
}

fn personal(context: SpaceContext) -> SpaceContext {
    if context.space_id == PERSONAL_SPACE_ID && context.kind == SpaceKind::Personal {
        return context;
    }
    SpaceContext {
        space_id: PERSONAL_SPACE_ID.to_string(),
        kind: SpaceKind::Personal,
        member: None,
        ..context
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests_support::{Cloud, ready_device};

    #[tokio::test]
    async fn only_the_personal_space_is_mounted() {
        let cloud = Cloud::new();
        let device = ready_device(&cloud, "desk").await;
        let sessions = SpaceSessions::new(device.vault.clone());

        let spaces = sessions.spaces().await.unwrap();
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].space_id, PERSONAL_SPACE_ID);

        let context = sessions.require(PERSONAL_SPACE_ID).await.unwrap();
        assert_eq!(context.space_id, PERSONAL_SPACE_ID);
        assert_eq!(context.kind, SpaceKind::Personal);
        assert!(context.member.is_none());
        assert!(sessions.current(PERSONAL_SPACE_ID).await.unwrap().is_some());

        assert!(sessions.current("spc_other").await.unwrap().is_none());
        let missing = sessions.require("spc_other").await.unwrap_err();
        assert_eq!(missing.code, "space_not_found");
        let refused = sessions
            .update_keyring("spc_other", &context.keyring)
            .await
            .unwrap_err();
        assert_eq!(refused.code, "space_not_found");
    }
}

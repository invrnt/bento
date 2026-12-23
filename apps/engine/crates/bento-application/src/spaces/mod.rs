//! `SpaceSessionPort` over the personal vault session and, with [`SharedSessionDeps`], the shared spaces this person
//! mounted (architecture `shared-spaces.md` § Keys, contract § 2 and § 10).
//!
//! A shared space is mounted when its `spaces` row is `active` or `bootstrapping` and the key store holds both its
//! keyring (`space.<id>.keyring`) and this person's member keys (`space.<id>.member`), each as canonical JSON. The
//! device identity and Telegram account are the personal vault's: a shared space needs the personal vault ready.

pub mod keys;
pub mod membership;

#[cfg(test)]
pub(crate) mod test_support;

use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::security::VaultKeyring;
use bento_domain::space_membership::{
    MemberKeys, MembershipSecrets, PendingMemberKeys, keyring_from_json, keyring_store_name, keyring_to_json,
    member_store_name, merge_keyrings, merge_secrets, pending_store_name,
};
use bento_domain::spaces::{
    PERSONAL_SPACE, PERSONAL_SPACE_ID, SpaceEndReason, SpaceGrant, SpaceInfo, SpaceKind, SpaceRow, SpaceState,
    is_shared_space_id,
};
use bento_domain::vault::{VaultLayout, canonical_json};
use bento_ports::key_store::KeyStorePort;
use bento_ports::repositories::ClockPort;
use bento_ports::spaces::{LoadedSpaceMember, SpaceContext, SpaceRegistryPort, SpaceRepositoryPort, SpaceSessionPort};
use bento_ports::vault::VaultSessionPort;

/// What mounting shared spaces needs besides the personal vault session.
#[derive(Clone)]
pub struct SharedSessionDeps {
    pub key_store: Arc<dyn KeyStorePort>,
    pub spaces: Arc<dyn SpaceRepositoryPort>,
    pub registry: Arc<dyn SpaceRegistryPort>,
    /// `ended_at` of unmounted spaces.
    pub clock: Arc<dyn ClockPort>,
}

/// Mounted spaces of this device: the personal vault session plus, with [`SharedSessionDeps`], shared spaces.
#[derive(Clone)]
pub struct SpaceSessions {
    vault: Arc<dyn VaultSessionPort>,
    shared: Option<SharedSessionDeps>,
}

/// A shared space as `current`/`require` find it.
enum SharedLookup {
    Ready(Box<SpaceContext>),
    NotFound,
    NotReady,
}

fn is_mounted(state: SpaceState) -> bool {
    matches!(state, SpaceState::Active | SpaceState::Bootstrapping)
}

fn ended_state(reason: SpaceEndReason) -> SpaceState {
    match reason {
        SpaceEndReason::Left => SpaceState::Left,
        SpaceEndReason::Removed => SpaceState::Removed,
        SpaceEndReason::Closed => SpaceState::Closed,
    }
}

fn not_shared(space_id: &str) -> DomainError {
    if space_id == PERSONAL_SPACE_ID {
        DomainError::validation_failed("The personal space is not a shared space", None)
    } else {
        DomainError::space_not_found(space_id)
    }
}

fn stored_json(bytes: &[u8], what: &str) -> Result<serde_json::Value, DomainError> {
    serde_json::from_slice(bytes).map_err(|_| DomainError::integrity(what.to_string()))
}

/// Canonical JSON bytes of a keyring as the key store holds it.
pub fn keyring_bytes(keyring: &VaultKeyring) -> Vec<u8> {
    canonical_json(&keyring_to_json(keyring))
}

/// Canonical JSON bytes of member keys as the key store holds them.
pub fn member_bytes(keys: &MemberKeys) -> Vec<u8> {
    canonical_json(&keys.to_json())
}

/// Canonical JSON bytes of pending member keys as the key store holds them.
pub fn pending_bytes(pending: &PendingMemberKeys) -> Vec<u8> {
    canonical_json(&pending.to_json())
}

impl SpaceSessions {
    /// Personal space only (Stage 32 behaviour).
    pub fn new(vault: Arc<dyn VaultSessionPort>) -> Self {
        Self { vault, shared: None }
    }

    /// The personal space plus the shared spaces of the `spaces` table.
    pub fn with_shared(vault: Arc<dyn VaultSessionPort>, shared: SharedSessionDeps) -> Self {
        Self {
            vault,
            shared: Some(shared),
        }
    }

    pub fn vault(&self) -> &Arc<dyn VaultSessionPort> {
        &self.vault
    }

    fn deps(&self, space_id: &str) -> Result<&SharedSessionDeps, DomainError> {
        self.shared
            .as_ref()
            .ok_or_else(|| DomainError::space_not_found(space_id))
    }

    pub async fn spaces(&self) -> Result<Vec<SpaceInfo>, DomainError> {
        let mut out = vec![PERSONAL_SPACE.clone()];
        if let Some(deps) = &self.shared {
            out.extend(
                deps.spaces
                    .list()
                    .await?
                    .into_iter()
                    .filter(|row| row.kind == SpaceKind::Shared && is_mounted(row.state))
                    .map(|row| row.info()),
            );
        }
        Ok(out)
    }

    pub async fn current(&self, space_id: &str) -> Result<Option<SpaceContext>, DomainError> {
        if space_id == PERSONAL_SPACE_ID {
            let context = self.vault.current().await?;
            return Ok(context.map(personal));
        }
        let Some(personal_context) = self.vault.current().await? else {
            return Ok(None);
        };
        match self.shared_context(space_id, personal_context).await? {
            SharedLookup::Ready(context) => Ok(Some(*context)),
            SharedLookup::NotFound | SharedLookup::NotReady => Ok(None),
        }
    }

    pub async fn require(&self, space_id: &str) -> Result<SpaceContext, DomainError> {
        if space_id == PERSONAL_SPACE_ID {
            return Ok(personal(self.vault.require().await?));
        }
        let deps = self.deps(space_id)?;
        match deps.spaces.get(space_id).await? {
            Some(row) if row.kind == SpaceKind::Shared && is_mounted(row.state) => {}
            _ => return Err(DomainError::space_not_found(space_id)),
        }
        let personal_context = self.vault.require().await?;
        match self.shared_context(space_id, personal_context).await? {
            SharedLookup::Ready(context) => Ok(*context),
            SharedLookup::NotFound => Err(DomainError::space_not_found(space_id)),
            SharedLookup::NotReady => Err(DomainError::space_not_ready(space_id)),
        }
    }

    async fn shared_context(
        &self,
        space_id: &str,
        personal_context: SpaceContext,
    ) -> Result<SharedLookup, DomainError> {
        let Some(deps) = &self.shared else {
            return Ok(SharedLookup::NotFound);
        };
        let Some(row) = deps.spaces.get(space_id).await? else {
            return Ok(SharedLookup::NotFound);
        };
        if row.kind != SpaceKind::Shared || !is_mounted(row.state) {
            return Ok(SharedLookup::NotFound);
        }
        let (Some(files_channel_id), Some(sync_channel_id)) = (row.files_channel_id, row.sync_channel_id) else {
            return Ok(SharedLookup::NotReady);
        };
        let keyring = self.stored_keyring(deps, space_id).await?;
        let keys = self.stored_member(deps, space_id).await?;
        let (Some(keyring), Some(keys)) = (keyring, keys) else {
            return Ok(SharedLookup::NotReady);
        };
        let user_id = personal_context.account.user_id;
        Ok(SharedLookup::Ready(Box::new(SpaceContext {
            layout: VaultLayout {
                vault_id: space_id.to_string(),
                files_channel_id,
                sync_channel_id,
                inbox_channel_id: 0,
            },
            keyring,
            device: personal_context.device,
            account: personal_context.account,
            space_id: space_id.to_string(),
            kind: SpaceKind::Shared,
            member: Some(Arc::new(LoadedSpaceMember { user_id, keys })),
        })))
    }

    async fn stored_keyring(
        &self,
        deps: &SharedSessionDeps,
        space_id: &str,
    ) -> Result<Option<VaultKeyring>, DomainError> {
        let Some(bytes) = deps.key_store.get(&keyring_store_name(space_id)).await? else {
            return Ok(None);
        };
        let keyring = keyring_from_json(&stored_json(&bytes, "space_keyring")?)?;
        if keyring.vault_id != space_id {
            return Err(DomainError::integrity("space_keyring_space"));
        }
        Ok(Some(keyring))
    }

    async fn stored_member(&self, deps: &SharedSessionDeps, space_id: &str) -> Result<Option<MemberKeys>, DomainError> {
        let Some(bytes) = deps.key_store.get(&member_store_name(space_id)).await? else {
            return Ok(None);
        };
        Ok(Some(MemberKeys::from_json(&stored_json(&bytes, "space_member_keys")?)?))
    }

    async fn stored_pending(
        &self,
        deps: &SharedSessionDeps,
        space_id: &str,
    ) -> Result<Option<PendingMemberKeys>, DomainError> {
        let Some(bytes) = deps.key_store.get(&pending_store_name(space_id)).await? else {
            return Ok(None);
        };
        Ok(Some(PendingMemberKeys::from_json(&stored_json(
            &bytes,
            "space_pending_member_keys",
        )?)?))
    }

    /// Drop the stored pending member keys once member keys of `key_version` (or later) are stored.
    async fn drop_promoted_pending(
        &self,
        deps: &SharedSessionDeps,
        space_id: &str,
        key_version: i64,
    ) -> Result<(), DomainError> {
        match self.stored_pending(deps, space_id).await? {
            Some(pending) if pending.keys.key_version <= key_version => {
                deps.key_store.delete(&pending_store_name(space_id)).await
            }
            _ => Ok(()),
        }
    }

    /// This person's pending member keys in a shared space (`None` for the personal space or when there are none).
    pub async fn pending_member_keys(&self, space_id: &str) -> Result<Option<PendingMemberKeys>, DomainError> {
        let Some(deps) = self.shared.as_ref().filter(|_| is_shared_space_id(space_id)) else {
            return Ok(None);
        };
        self.stored_pending(deps, space_id).await
    }

    /// Store (`Some`) or drop (`None`) this person's pending member keys. Keys whose version the stored member keys
    /// already reach are not stored (they were promoted).
    pub async fn set_pending_member_keys(
        &self,
        space_id: &str,
        pending: Option<&PendingMemberKeys>,
    ) -> Result<(), DomainError> {
        if !is_shared_space_id(space_id) {
            return Err(not_shared(space_id));
        }
        let deps = self.deps(space_id)?;
        let Some(pending) = pending else {
            return deps.key_store.delete(&pending_store_name(space_id)).await;
        };
        let Some(stored) = self.stored_member(deps, space_id).await? else {
            return Err(DomainError::space_not_ready(space_id));
        };
        if pending.keys.key_version <= stored.key_version {
            return Ok(());
        }
        deps.key_store
            .put(&pending_store_name(space_id), &pending_bytes(pending))
            .await
    }

    pub async fn update_keyring(&self, space_id: &str, keyring: &VaultKeyring) -> Result<(), DomainError> {
        if space_id == PERSONAL_SPACE_ID {
            return self.vault.update_keyring(keyring).await;
        }
        let deps = self.deps(space_id)?;
        let Some(stored) = self.stored_keyring(deps, space_id).await? else {
            return Err(DomainError::space_not_ready(space_id));
        };
        let merged = merge_keyrings(&stored, keyring)?;
        if merged != stored {
            deps.key_store
                .put(&keyring_store_name(space_id), &keyring_bytes(&merged))
                .await?;
        }
        Ok(())
    }

    /// Store this person's new member keys; an older version than the stored one is ignored (never downgrades).
    pub async fn update_member_keys(&self, space_id: &str, keys: &MemberKeys) -> Result<(), DomainError> {
        if !is_shared_space_id(space_id) {
            return Err(not_shared(space_id));
        }
        let deps = self.deps(space_id)?;
        let Some(stored) = self.stored_member(deps, space_id).await? else {
            return Err(DomainError::space_not_ready(space_id));
        };
        if keys.key_version < stored.key_version || *keys == stored {
            return self.drop_promoted_pending(deps, space_id, stored.key_version).await;
        }
        if keys.key_version == stored.key_version {
            return Err(DomainError::integrity("space_member_keys_conflict"));
        }
        deps.key_store
            .put(&member_store_name(space_id), &member_bytes(keys))
            .await?;
        self.drop_promoted_pending(deps, space_id, keys.key_version).await
    }

    /// Mount a shared space (idempotent): keys merged with the stored ones, the `spaces` row, the owner anchor.
    pub async fn install(&self, grant: &SpaceGrant) -> Result<SpaceInfo, DomainError> {
        let space_id = grant.space_id.as_str();
        if !is_shared_space_id(space_id) {
            return Err(not_shared(space_id));
        }
        let deps = self.deps(space_id)?;
        if grant.keyring.vault_id != space_id {
            return Err(DomainError::integrity("space_keyring_space"));
        }
        let keyring = match self.stored_keyring(deps, space_id).await? {
            Some(stored) => merge_keyrings(&stored, &grant.keyring)?,
            None => grant.keyring.clone(),
        };
        let member = match self.stored_member(deps, space_id).await? {
            Some(stored) => {
                let local = MembershipSecrets {
                    member: stored,
                    keyring: keyring.clone(),
                    pending: None,
                };
                let remote = MembershipSecrets {
                    member: grant.member.clone(),
                    keyring: keyring.clone(),
                    pending: None,
                };
                merge_secrets(&local, &remote)?.member
            }
            None => grant.member.clone(),
        };
        deps.key_store
            .put(&keyring_store_name(space_id), &keyring_bytes(&keyring))
            .await?;
        deps.key_store
            .put(&member_store_name(space_id), &member_bytes(&member))
            .await?;

        let existing = deps.spaces.get(space_id).await?;
        let still_mounted = existing.as_ref().filter(|row| is_mounted(row.state));
        let row = SpaceRow {
            space_id: space_id.to_string(),
            kind: SpaceKind::Shared,
            name: grant.name.clone(),
            color: grant.color.clone(),
            role: grant.role,
            owner_user_id: Some(grant.owner.user_id),
            files_channel_id: Some(grant.files_channel_id),
            sync_channel_id: Some(grant.sync_channel_id),
            // A space still bootstrapping keeps that state until the engine finishes.
            state: still_mounted.map_or(SpaceState::Active, |row| row.state),
            created_at: grant.created_at,
            joined_at: Some(still_mounted.and_then(|row| row.joined_at).unwrap_or(grant.joined_at)),
            ended_at: None,
            notify: existing.as_ref().is_none_or(|row| row.notify),
        };
        deps.spaces.upsert(&row).await?;
        deps.registry.anchor_owner_keys(space_id, &grant.owner).await?;
        Ok(row.info())
    }

    /// Forget the space's keys and mark its row ended. Fails with `space_not_found` when there is no row.
    pub async fn unmount(&self, space_id: &str, reason: SpaceEndReason) -> Result<(), DomainError> {
        if !is_shared_space_id(space_id) {
            return Err(not_shared(space_id));
        }
        let deps = self.deps(space_id)?;
        deps.key_store.delete(&keyring_store_name(space_id)).await?;
        deps.key_store.delete(&member_store_name(space_id)).await?;
        deps.key_store.delete(&pending_store_name(space_id)).await?;
        let Some(row) = deps.spaces.get(space_id).await? else {
            return Err(DomainError::space_not_found(space_id));
        };
        if is_mounted(row.state) {
            deps.spaces
                .set_state(space_id, ended_state(reason), Some(deps.clock.now()))
                .await?;
        }
        Ok(())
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

    async fn install(&self, grant: &SpaceGrant) -> Result<SpaceInfo, DomainError> {
        SpaceSessions::install(self, grant).await
    }

    async fn update_member_keys(&self, space_id: &str, keys: &MemberKeys) -> Result<(), DomainError> {
        SpaceSessions::update_member_keys(self, space_id, keys).await
    }

    async fn pending_member_keys(&self, space_id: &str) -> Result<Option<PendingMemberKeys>, DomainError> {
        SpaceSessions::pending_member_keys(self, space_id).await
    }

    async fn set_pending_member_keys(
        &self,
        space_id: &str,
        pending: Option<&PendingMemberKeys>,
    ) -> Result<(), DomainError> {
        SpaceSessions::set_pending_member_keys(self, space_id, pending).await
    }

    async fn unmount(&self, space_id: &str, reason: SpaceEndReason) -> Result<(), DomainError> {
        SpaceSessions::unmount(self, space_id, reason).await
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
    use super::test_support::{SPACE_ID, grant, member_keys, shared_device, space_keyring};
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

    #[tokio::test]
    async fn install_mounts_a_shared_space_and_unmount_forgets_it() {
        let shared = shared_device().await;
        let sessions = &shared.sessions;
        assert!(sessions.current(SPACE_ID).await.unwrap().is_none());
        assert_eq!(sessions.require(SPACE_ID).await.unwrap_err().code, "space_not_found");

        let user_id = shared.user_id().await;
        let info = sessions
            .install(&grant(user_id, member_keys(1, 7), space_keyring(&[1])))
            .await
            .unwrap();
        assert_eq!(info.space_id, SPACE_ID);
        assert_eq!(info.kind, SpaceKind::Shared);
        assert_eq!(info.state, SpaceState::Active);
        // Idempotent.
        sessions
            .install(&grant(user_id, member_keys(1, 7), space_keyring(&[1])))
            .await
            .unwrap();

        let spaces = sessions.spaces().await.unwrap();
        assert_eq!(
            spaces.iter().map(|space| space.space_id.as_str()).collect::<Vec<_>>(),
            vec![PERSONAL_SPACE_ID, SPACE_ID]
        );
        let context = sessions.require(SPACE_ID).await.unwrap();
        assert_eq!(context.kind, SpaceKind::Shared);
        assert_eq!(context.layout.vault_id, SPACE_ID);
        assert_eq!(context.layout.inbox_channel_id, 0);
        assert_eq!(context.layout.files_channel_id, -2001);
        assert_eq!(context.keyring.current_epoch, 1);
        let member = context.member.clone().unwrap();
        assert_eq!(member.user_id(), user_id);
        assert_eq!(member.keys(), member_keys(1, 7));
        let personal = sessions.require(PERSONAL_SPACE_ID).await.unwrap();
        assert_eq!(context.device.device_id, personal.device.device_id);
        assert!(shared.registry.owner_keys(SPACE_ID).await.unwrap().is_some());

        sessions.unmount(SPACE_ID, SpaceEndReason::Removed).await.unwrap();
        assert!(sessions.current(SPACE_ID).await.unwrap().is_none());
        assert_eq!(sessions.spaces().await.unwrap().len(), 1);
        let row = shared.spaces.get(SPACE_ID).await.unwrap().unwrap();
        assert_eq!(row.state, SpaceState::Removed);
        assert!(row.ended_at.is_some());
        assert!(
            shared
                .key_store
                .get(&keyring_store_name(SPACE_ID))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            shared
                .key_store
                .get(&member_store_name(SPACE_ID))
                .await
                .unwrap()
                .is_none()
        );

        assert!(sessions.unmount(PERSONAL_SPACE_ID, SpaceEndReason::Left).await.is_err());
        let personal_grant = SpaceGrant {
            space_id: PERSONAL_SPACE_ID.into(),
            ..grant(user_id, member_keys(1, 7), space_keyring(&[1]))
        };
        assert!(sessions.install(&personal_grant).await.is_err());
    }

    #[tokio::test]
    async fn install_merges_with_the_keys_this_device_holds() {
        let shared = shared_device().await;
        let sessions = &shared.sessions;
        let user_id = shared.user_id().await;
        sessions
            .install(&grant(user_id, member_keys(2, 9), space_keyring(&[1, 2])))
            .await
            .unwrap();

        // An older grant (version 1, epoch 1 and a new epoch 3) never downgrades the member keys.
        sessions
            .install(&grant(user_id, member_keys(1, 7), space_keyring(&[1, 3])))
            .await
            .unwrap();
        let context = sessions.require(SPACE_ID).await.unwrap();
        assert_eq!(context.member.unwrap().keys(), member_keys(2, 9));
        assert_eq!(context.keyring.keys.keys().copied().collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(context.keyring.current_epoch, 3);

        // A conflicting key for a known epoch is refused.
        let mut forged = space_keyring(&[1]);
        forged.keys.insert(1, vec![0xEE; 32]);
        assert_eq!(
            sessions
                .install(&grant(user_id, member_keys(2, 9), forged))
                .await
                .unwrap_err()
                .code,
            "integrity_failed"
        );

        sessions.update_member_keys(SPACE_ID, &member_keys(1, 7)).await.unwrap();
        assert_eq!(
            sessions.require(SPACE_ID).await.unwrap().member.unwrap().keys(),
            member_keys(2, 9)
        );
        sessions
            .update_member_keys(SPACE_ID, &member_keys(3, 11))
            .await
            .unwrap();
        assert_eq!(
            sessions.require(SPACE_ID).await.unwrap().member.unwrap().keys(),
            member_keys(3, 11)
        );

        sessions.update_keyring(SPACE_ID, &space_keyring(&[4])).await.unwrap();
        let keyring = sessions.require(SPACE_ID).await.unwrap().keyring;
        assert_eq!(keyring.current_epoch, 4);
        assert_eq!(keyring.keys.len(), 4);
    }

    fn pending(epoch: i64, key_version: i64, byte: u8) -> PendingMemberKeys {
        PendingMemberKeys {
            epoch,
            keys: member_keys(key_version, byte),
        }
    }

    #[tokio::test]
    async fn pending_member_keys_are_stored_read_back_and_dropped() {
        let shared = shared_device().await;
        let sessions = &shared.sessions;
        let user_id = shared.user_id().await;
        assert_eq!(sessions.pending_member_keys(SPACE_ID).await.unwrap(), None);
        assert_eq!(
            sessions
                .set_pending_member_keys(SPACE_ID, Some(&pending(2, 2, 9)))
                .await
                .unwrap_err()
                .code,
            "space_not_ready"
        );
        sessions
            .install(&grant(user_id, member_keys(1, 7), space_keyring(&[1])))
            .await
            .unwrap();

        sessions
            .set_pending_member_keys(SPACE_ID, Some(&pending(2, 2, 9)))
            .await
            .unwrap();
        assert_eq!(
            sessions.pending_member_keys(SPACE_ID).await.unwrap(),
            Some(pending(2, 2, 9))
        );
        let stored = shared.key_store.get(&pending_store_name(SPACE_ID)).await.unwrap();
        assert_eq!(stored, Some(pending_bytes(&pending(2, 2, 9))));
        // The member keys in use do not change until the keys message is applied.
        assert_eq!(
            sessions.require(SPACE_ID).await.unwrap().member.unwrap().keys(),
            member_keys(1, 7)
        );

        sessions.set_pending_member_keys(SPACE_ID, None).await.unwrap();
        assert_eq!(sessions.pending_member_keys(SPACE_ID).await.unwrap(), None);

        // Keys the member keys already reach are not stored.
        sessions
            .set_pending_member_keys(SPACE_ID, Some(&pending(2, 1, 9)))
            .await
            .unwrap();
        assert_eq!(sessions.pending_member_keys(SPACE_ID).await.unwrap(), None);

        assert!(
            sessions
                .set_pending_member_keys(PERSONAL_SPACE_ID, Some(&pending(2, 2, 9)))
                .await
                .is_err()
        );
        assert_eq!(sessions.pending_member_keys(PERSONAL_SPACE_ID).await.unwrap(), None);
    }

    #[tokio::test]
    async fn promoted_or_unmounted_pending_member_keys_are_dropped() {
        let shared = shared_device().await;
        let sessions = &shared.sessions;
        let user_id = shared.user_id().await;
        sessions
            .install(&grant(user_id, member_keys(1, 7), space_keyring(&[1])))
            .await
            .unwrap();
        sessions
            .set_pending_member_keys(SPACE_ID, Some(&pending(3, 3, 11)))
            .await
            .unwrap();

        // Older keys than the pending ones leave them in place.
        sessions.update_member_keys(SPACE_ID, &member_keys(2, 9)).await.unwrap();
        assert_eq!(
            sessions.pending_member_keys(SPACE_ID).await.unwrap(),
            Some(pending(3, 3, 11))
        );
        // Promoting them drops the pending entry.
        sessions
            .update_member_keys(SPACE_ID, &member_keys(3, 11))
            .await
            .unwrap();
        assert_eq!(sessions.pending_member_keys(SPACE_ID).await.unwrap(), None);
        assert_eq!(
            sessions.require(SPACE_ID).await.unwrap().member.unwrap().keys(),
            member_keys(3, 11)
        );

        // A pending entry left over when the same keys are stored again is dropped too.
        shared
            .key_store
            .put(&pending_store_name(SPACE_ID), &pending_bytes(&pending(3, 3, 11)))
            .await
            .unwrap();
        sessions
            .update_member_keys(SPACE_ID, &member_keys(3, 11))
            .await
            .unwrap();
        assert_eq!(sessions.pending_member_keys(SPACE_ID).await.unwrap(), None);

        sessions
            .set_pending_member_keys(SPACE_ID, Some(&pending(4, 4, 13)))
            .await
            .unwrap();
        sessions.unmount(SPACE_ID, SpaceEndReason::Left).await.unwrap();
        assert!(
            shared
                .key_store
                .get(&pending_store_name(SPACE_ID))
                .await
                .unwrap()
                .is_none()
        );
    }
}

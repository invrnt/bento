//! Port of `bento/ports/spaces.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Space-scoped sessions (contract `api/shared-spaces-contract.md` § 10).
//!
//! `SpaceContext` replaces `VaultContext` (which stays as an alias): the unlocked state of one mounted space. Stage 32
//! mounts only the personal space; `install`, `update_member_keys` and `unmount` arrive with shared spaces.

use std::fmt::Debug;
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::account::TelegramAccount;
use bento_domain::errors::DomainError;
use bento_domain::security::{DeviceIdentity, VaultKeyring};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceInfo, SpaceKind};
use bento_domain::vault::VaultLayout;

/// The member signer and registry reader of a shared space (Stage 34). Python types it as `object`; the shared
/// spaces stages give this trait its methods.
pub trait SpaceMember: Debug + Send + Sync {}

#[derive(Debug, Clone)]
pub struct SpaceContext {
    pub layout: VaultLayout,
    pub keyring: VaultKeyring,
    pub device: DeviceIdentity,
    pub account: TelegramAccount,
    /// Python default: `PERSONAL_SPACE_ID`.
    pub space_id: String,
    /// Python default: `SpaceKind.PERSONAL`.
    pub kind: SpaceKind,
    /// The member signer and registry reader of a shared space (Stage 34); `None` for the personal space.
    pub member: Option<Arc<dyn SpaceMember>>,
}

impl SpaceContext {
    /// The personal-space context (Python defaults for `space_id`, `kind` and `member`).
    pub fn personal(
        layout: VaultLayout,
        keyring: VaultKeyring,
        device: DeviceIdentity,
        account: TelegramAccount,
    ) -> Self {
        Self {
            layout,
            keyring,
            device,
            account,
            space_id: PERSONAL_SPACE_ID.to_string(),
            kind: SpaceKind::Personal,
            member: None,
        }
    }
}

/// Mounted spaces of this device. The personal space is `VaultSessionPort` seen through this port.
#[async_trait]
pub trait SpaceSessionPort: Send + Sync {
    /// Mounted spaces, personal first.
    async fn spaces(&self) -> Result<Vec<SpaceInfo>, DomainError>;

    /// `None` when that space is not mounted or not unlocked (for `personal`: local-only, signed out, locked).
    async fn current(&self, space_id: &str) -> Result<Option<SpaceContext>, DomainError>;

    /// Fails with `SpaceNotFoundError` for an unknown space; the personal space fails as `VaultSessionPort`
    /// does (`VaultLockedError`, `VaultNotFoundError`, `TelegramAccountError`).
    async fn require(&self, space_id: &str) -> Result<SpaceContext, DomainError>;

    async fn update_keyring(&self, space_id: &str, keyring: &VaultKeyring) -> Result<(), DomainError>;
}

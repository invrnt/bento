//! Port of `bento/ports/vault.py`. Owner: see docs/architecture/rust-migration.md.

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::security::{DeviceIdentity, RecoveryWrap, VaultKeyring};
use bento_domain::vault::{VaultHeader, VaultLayout, VaultStatus};

use crate::spaces::SpaceContext;

/// The personal space's context; kept so callers migrate to `SpaceContext` one at a time.
pub type VaultContext = SpaceContext;

/// A pure header transformation for `VaultSessionPort::update_header` (Python `Callable[[VaultHeader],
/// VaultHeader]`, typically `lambda header: replace(header, ...)`). May be called more than once.
pub type HeaderMutation<'a> = &'a (dyn Fn(VaultHeader) -> VaultHeader + Send + Sync);

/// Unlocked vault state of this device, shared by sync, pairing, storage, and inbox services.
#[async_trait]
pub trait VaultSessionPort: Send + Sync {
    async fn status(&self) -> Result<VaultStatus, DomainError>;

    /// `None` when local-only, signed out, without vault, or locked.
    async fn current(&self) -> Result<Option<VaultContext>, DomainError>;

    /// Fails with `VaultLockedError`, `VaultNotFoundError`, or `TelegramAccountError('telegram_not_authorized')`.
    async fn require(&self) -> Result<VaultContext, DomainError>;

    /// This device's identity; created and persisted in the key store on first use.
    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError>;

    /// Persist a granted keyring and layout (pairing guest, recovery), register this device, start bootstrap.
    async fn install(&self, layout: &VaultLayout, keyring: &VaultKeyring) -> Result<VaultStatus, DomainError>;

    /// Persist a rotated or received keyring. Must contain every older epoch.
    async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError>;

    /// Latest pinned header; MAC-verified when a keyring is available (invalid MAC → `None`).
    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError>;

    /// Read the latest header, apply `mutate`, MAC with the current keyring, publish, and return it.
    ///
    /// Nothing is published when the header does not change. After publishing, older header messages are deleted
    /// (best effort): they carry the keyring wrapped by superseded recovery codes.
    async fn update_header(&self, mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError>;

    /// The optional [`RecoveryKitRecorderPort`] capability (Python `isinstance(session, RecoveryKitRecorderPort)`).
    /// Sessions that implement it override this to return `Some(self)`.
    fn as_recovery_kit_recorder(&self) -> Option<&dyn RecoveryKitRecorderPort> {
        None
    }
}

/// Optional capability of a vault session: remember a recovery code generated outside it (key rotation), so
/// `confirm_recovery_kit(last_group)` accepts that kit.
#[async_trait]
pub trait RecoveryKitRecorderPort: Send + Sync {
    async fn remember_recovery_kit(&self, recovery_code: &str, wrap: &RecoveryWrap) -> Result<(), DomainError>;
}

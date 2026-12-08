//! Port of `bento/ports/pairing.py`. Owner: see docs/architecture/rust-migration.md.

use async_trait::async_trait;

use bento_domain::devices::Device;
use bento_domain::errors::DomainError;
use bento_domain::pairing::{PairingRole, RoomMode};

/// An open relay room. Binary frames are opaque to the relay.
#[async_trait]
pub trait PairingChannelPort: Send + Sync {
    async fn wait_for_peer(&self, timeout_seconds: f64) -> Result<bool, DomainError>;

    async fn send(&self, frame: &[u8]) -> Result<(), DomainError>;

    /// Fails with `PairingError` codes `pairing_peer_left` | `pairing_timeout` | `pairing_expired`.
    async fn receive(&self, timeout_seconds: f64) -> Result<Vec<u8>, DomainError>;

    async fn close(&self) -> Result<(), DomainError>;
}

#[async_trait]
pub trait PairingRelayPort: Send + Sync {
    async fn available(&self) -> Result<bool, DomainError>;

    /// Connect as `role`; `mode = None` is the relay default for the role (host opens, guest joins).
    ///
    /// Fails with `PairingError` codes `pairing_nameplate_taken` | `pairing_room_not_found` |
    /// `pairing_relay_unavailable`.
    async fn open_room(
        &self,
        nameplate: &str,
        role: PairingRole,
        mode: Option<RoomMode>,
    ) -> Result<Box<dyn PairingChannelPort>, DomainError>;
}

#[async_trait]
pub trait DeviceRepositoryPort: Send + Sync {
    /// Python default: `include_removed = False`.
    async fn list(&self, include_removed: bool) -> Result<Vec<Device>, DomainError>;

    async fn get(&self, device_id: &str) -> Result<Option<Device>, DomainError>;

    /// Persists the synced device entity; change capture emits the `device` op.
    async fn save(&self, device: &Device) -> Result<(), DomainError>;
}

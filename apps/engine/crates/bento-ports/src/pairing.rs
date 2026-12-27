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
    /// Default: `include_removed = False`.
    async fn list(&self, include_removed: bool) -> Result<Vec<Device>, DomainError>;

    async fn get(&self, device_id: &str) -> Result<Option<Device>, DomainError>;

    /// Persists the synced device entity; change capture emits the `device` op.
    async fn save(&self, device: &Device) -> Result<(), DomainError>;
}

/// Where the relay sends wake-up pushes for a phone-mailbox registration.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PushTarget {
    /// Firebase Cloud Messaging registration token.
    Fcm { token: String },
    /// Web Push subscription (UnifiedPush): endpoint plus the RFC 8291 user-agent key and auth secret, base64url.
    Webpush {
        endpoint: String,
        p256dh: String,
        auth: String,
    },
}

/// A sealed request found in a phone mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxItem {
    pub id: String,
    pub sealed: String,
}

/// The relay's phone mailboxes (`docs/api/pairing-relay-contract.md` § Phone mailboxes).
///
/// Fails with `pairing_relay_unavailable` (relay disabled or unreachable) or `rate_limited`.
#[async_trait]
pub trait PhoneMailboxPort: Send + Sync {
    async fn register(
        &self,
        bucket: &str,
        device: &str,
        secret: &str,
        push: Option<&PushTarget>,
    ) -> Result<(), DomainError>;

    async fn unregister(&self, bucket: &str, device: &str, secret: &str) -> Result<(), DomainError>;

    async fn post(&self, bucket: &str, sealed: &str) -> Result<(), DomainError>;

    async fn list(&self, bucket: &str) -> Result<Vec<MailboxItem>, DomainError>;
}

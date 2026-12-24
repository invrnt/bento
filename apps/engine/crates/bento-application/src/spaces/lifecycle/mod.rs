//! The life of shared spaces on this device (architecture `shared-spaces.md` § Invitations, § Leaving, removal,
//! deletion): create, invite, admit, join, remove, leave, delete, repair, re-key and unmount.
//!
//! What a person asks for is written down first ([`steps`], the `space_invites` and `space_joins` rows) and tried at
//! once; whatever cannot finish now (the space's sync loop has to post or pull something, the other person has to
//! answer, there is no network) is carried on by [`SharedSpaces::reconcile`]. Every effect may be repeated.
//!
//! - `create.rs`: `create`, `update`.
//! - `members.rs`: `members`, `safety_emojis`, `member_photo`, `remove_member`, `repair_access`, `request_rekey`,
//!   `device_removed`, and their steps.
//! - `invites.rs` (owner) and `joins.rs` (invitee).
//! - `ended.rs`: `leave`, `delete`, `dismiss`, lost access, `purge_ended`, `forget_all`.
//! - `reconcile.rs`: `reconcile`, `overview`, `sync_statuses`.
//! - `notices.rs`: `notices` (Activity).
//! - `news.rs`: `events`, `mark_events` (what others did).
//! - `locks.rs`: what may happen at the same time.

pub mod create;
pub mod ended;
pub mod invites;
pub mod joins;
mod locks;
pub mod members;
pub mod news;
pub mod notices;
pub mod reconcile;
pub mod steps;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use bento_domain::errors::{DomainError, VAULT_NOT_READY};
use bento_domain::space_membership::InviteFields;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceRole, SpaceRow, is_shared_space_id};
use bento_domain::sync::SyncState;
use bento_domain::sync_state::{CAPTURE, DEVICE_REMOVED, LOOP, SPACE_SYNC_REQUESTED_AT};
use bento_domain::vault::isoformat;
use bento_ports::device::TimeZonePort;
use bento_ports::key_store::KeyStorePort;
use bento_ports::repositories::ClockPort;
use bento_ports::security::{SpaceCryptoPort, VaultCryptoPort};
use bento_ports::spaces::{
    SpaceCleanupPort, SpaceContext, SpaceInviteRepositoryPort, SpaceNewsPort, SpaceRegistryPort, SpaceRepositoryPort,
    SpaceSessionPort, SpaceTransportPort,
};
use bento_ports::sync::{SyncOutboxStorePort, SyncStateStorePort};
use bento_ports::telegram::VaultTransportPort;

use self::locks::Locks;
use self::notices::NoteStore;
use self::steps::StepStore;
use super::is_mounted;
use super::keys::{SPACE_OWNER_REQUIRED, SpaceWriter};
use crate::sync::shared::{MissingKey, channel_position, own_batches_unconfirmed, pending_registry_ops};
use crate::sync::state::SyncStateValues;

/// What one shared space writes with: its own outbox, sync state and [`SpaceWriter`].
#[derive(Clone)]
pub struct SpaceParts {
    pub writer: SpaceWriter,
    pub state: Arc<dyn SyncStateStorePort>,
    pub outbox: Arc<dyn SyncOutboxStorePort>,
}

/// Builds the [`SpaceParts`] of any shared space (also one that is not mounted yet).
pub trait SpacePartsPort: Send + Sync {
    fn parts(&self, space_id: &str) -> Result<SpaceParts, DomainError>;
}

/// Records this person's personal entities (`MembershipEntities`).
#[async_trait]
pub trait MembershipPublisherPort: Send + Sync {
    async fn publish_membership(&self, space_id: &str) -> Result<(), DomainError>;

    /// The invitation's secret must be in the key store already; a finished one is dropped from it.
    async fn publish_invite(&self, invite_id: &str, fields: &InviteFields) -> Result<(), DomainError>;

    /// Publish the tombstone of a space that ended here unless it is published already (a crash may have come between
    /// both). A space this person never published needs none.
    async fn ensure_tombstone(&self, space_id: &str) -> Result<(), DomainError>;

    /// Publish every entity again when a device that may have missed them appeared (S35-R5). Cheap when nothing
    /// changed.
    async fn republish_if_needed(&self) -> Result<(), DomainError>;
}

#[derive(Clone)]
pub struct SharedSpacesDeps {
    pub sessions: Arc<dyn SpaceSessionPort>,
    pub spaces: Arc<dyn SpaceRepositoryPort>,
    pub registry: Arc<dyn SpaceRegistryPort>,
    pub invites: Arc<dyn SpaceInviteRepositoryPort>,
    pub cleanup: Arc<dyn SpaceCleanupPort>,
    pub news: Arc<dyn SpaceNewsPort>,
    /// Channels, members and links.
    pub telegram: Arc<dyn SpaceTransportPort>,
    /// The spaces' Sync channels (invitation documents).
    pub transport: Arc<dyn VaultTransportPort>,
    pub crypto: Arc<dyn SpaceCryptoPort>,
    pub vault_crypto: Arc<dyn VaultCryptoPort>,
    pub key_store: Arc<dyn KeyStorePort>,
    pub membership: Arc<dyn MembershipPublisherPort>,
    pub parts: Arc<dyn SpacePartsPort>,
    /// The personal space's sync state (`SPACE_STEPS`).
    pub state: Arc<dyn SyncStateStorePort>,
    pub clock: Arc<dyn ClockPort>,
    /// The days of the news are those of this device.
    pub time_zone: Arc<dyn TimeZonePort>,
    /// `public_site_url`; empty when there is none (links then have no web form).
    pub site_url: String,
}

/// What a [`SharedSpaces::reconcile`] pass left behind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Something is still under way: look again soon.
    pub pending: bool,
    /// `(space, invitation or join id, error code)` of what failed; the rest went on.
    pub failures: Vec<(String, String)>,
}

impl ReconcileReport {
    /// Note a failure of `scope` without stopping the pass; it is tried again on the next one.
    pub(super) fn failed(&mut self, scope: &str, error: &DomainError) {
        self.pending = true;
        self.failures.push((scope.to_string(), error.code.clone()));
    }
}

/// The application service of shared spaces. One per process: its locks are what keeps two operations of this device
/// from interleaving (`locks.rs`). Public methods that change a space take its lock; everything `pub(super)` or private
/// expects it held. Methods that only read take none. Clones are the same service.
#[derive(Clone)]
pub struct SharedSpaces {
    deps: SharedSpacesDeps,
    steps: StepStore,
    notes: NoteStore,
    locks: Arc<Locks>,
    /// Held while the marks of the news are read and written.
    marking: Arc<tokio::sync::Mutex<()>>,
    /// How long a reconciler pass waits for the slowest space.
    patience: Duration,
}

/// Longer than Telegram takes to answer, unless something is wrong.
const PASS_PATIENCE: Duration = Duration::from_secs(20);

pub fn vault_not_ready() -> DomainError {
    DomainError::simple(VAULT_NOT_READY, "The personal vault is not ready on this device")
}

impl SharedSpaces {
    pub fn new(deps: SharedSpacesDeps) -> Self {
        Self {
            steps: StepStore::new(deps.state.clone()),
            notes: NoteStore::new(deps.state.clone()),
            deps,
            locks: Arc::new(Locks::default()),
            marking: Arc::new(tokio::sync::Mutex::new(())),
            patience: PASS_PATIENCE,
        }
    }

    /// How long [`SharedSpaces::reconcile`] waits for the spaces that take longest before it leaves them going on by
    /// themselves.
    pub fn with_patience(mut self, patience: Duration) -> Self {
        self.patience = patience;
        self
    }

    pub fn deps(&self) -> &SharedSpacesDeps {
        &self.deps
    }

    /// The personal context (device and account); fails with `vault_not_ready`.
    pub(super) async fn personal(&self) -> Result<SpaceContext, DomainError> {
        self.ready_personal().await?.ok_or_else(vault_not_ready)
    }

    /// The personal context once shared spaces can be changed from here. An open vault is not enough: until its sync
    /// loop attaches this device to it, moments later, no op can be dated and what this person joins or creates could
    /// not be written down.
    pub(super) async fn ready_personal(&self) -> Result<Option<SpaceContext>, DomainError> {
        let Some(context) = self.deps.sessions.current(PERSONAL_SPACE_ID).await? else {
            return Ok(None);
        };
        // Put out of the vault, whose own keys go a moment after those of the spaces.
        if self.deps.state.get_value(DEVICE_REMOVED).await?.is_some() {
            return Ok(None);
        }
        let marker = SyncStateValues::new(self.deps.state.clone()).get_json(CAPTURE).await?;
        let attached = marker.is_some_and(|marker| {
            marker["vault_id"] == context.layout.vault_id.as_str()
                && marker["device_id"] == context.device.device_id.as_str()
        });
        Ok(attached.then_some(context))
    }

    /// The row of a shared space this device knows, mounted or not.
    pub(super) async fn row(&self, space_id: &str) -> Result<SpaceRow, DomainError> {
        if !is_shared_space_id(space_id) {
            return Err(DomainError::space_not_found(space_id));
        }
        self.deps
            .spaces
            .get(space_id)
            .await?
            .ok_or_else(|| DomainError::space_not_found(space_id))
    }

    /// The context of a mounted space this person owns; fails with `space_owner_required` for a member.
    pub(super) async fn owned(&self, space_id: &str) -> Result<SpaceContext, DomainError> {
        let context = self.deps.sessions.require(space_id).await?;
        if self.row(space_id).await?.role != SpaceRole::Owner {
            return Err(DomainError::simple(
                SPACE_OWNER_REQUIRED,
                "Only the space owner can do this",
            ));
        }
        self.personal().await?;
        Ok(context)
    }

    pub(super) fn parts(&self, space_id: &str) -> Result<SpaceParts, DomainError> {
        self.deps.parts.parts(space_id)
    }

    /// The channel's epoch on this device and the key it lacks, if any.
    pub(super) async fn position(&self, parts: &SpaceParts) -> Result<(i64, Option<MissingKey>), DomainError> {
        channel_position(parts.state.as_ref()).await
    }

    /// Whether every `member` and `space` op of this device is posted and was met again in its own pull.
    pub(super) async fn registry_settled(&self, parts: &SpaceParts) -> Result<bool, DomainError> {
        Ok(pending_registry_ops(parts.outbox.as_ref()).await?.is_empty()
            && !own_batches_unconfirmed(parts.state.as_ref()).await?)
    }

    /// Whether nothing at all waits in the space's outbox.
    pub(super) async fn flushed(&self, parts: &SpaceParts) -> Result<bool, DomainError> {
        Ok(parts.outbox.page(0, 1).await?.is_empty())
    }

    /// The code of the error the space's sync loop is stopped or retrying at, if any.
    pub(super) async fn loop_error(&self, parts: &SpaceParts) -> Result<Option<String>, DomainError> {
        Ok(self.loop_report(parts).await?.1)
    }

    /// What the space's sync loop last reported: its state and the code of its error. It reports no error while it
    /// tries again.
    pub(super) async fn loop_report(
        &self,
        parts: &SpaceParts,
    ) -> Result<(Option<SyncState>, Option<String>), DomainError> {
        let Some(text) = parts.state.get_value(LOOP).await? else {
            return Ok((None, None));
        };
        let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let state = value
            .get("state")
            .and_then(|state| state.as_str())
            .and_then(|state| state.parse().ok());
        let code = value
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(|code| code.as_str())
            .map(str::to_string);
        Ok((state, code))
    }

    /// Ask the space's sync loop for a cycle now.
    pub(super) async fn request_sync(&self, parts: &SpaceParts) -> Result<(), DomainError> {
        parts
            .state
            .set_value(SPACE_SYNC_REQUESTED_AT, &isoformat(&self.deps.clock.now()))
            .await
    }
}

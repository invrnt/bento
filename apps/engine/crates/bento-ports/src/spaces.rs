//! Space-scoped sessions (contract `api/shared-spaces-contract.md` § 10).
//!
//! `SpaceContext` replaces `VaultContext` (which stays as an alias): the unlocked state of one mounted space. The
//! personal space comes with the vault; `install`, `update_member_keys` and `unmount` are for shared spaces.

use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::account::TelegramAccount;
use bento_domain::errors::DomainError;
use bento_domain::security::{DeviceIdentity, VaultKeyring};
use bento_domain::space_invites::{InviteRequestRow, InviteRow, JoinRow};
use bento_domain::space_membership::{MemberKeys, OwnerKeys, PendingMemberKeys};
use bento_domain::space_news::{SpaceAction, SpaceEventKind};
use bento_domain::space_rules::{KeysEffect, MemberRecord, Registry};
use bento_domain::spaces::{
    PERSONAL_SPACE_ID, SpaceEndReason, SpaceGrant, SpaceInfo, SpaceKind, SpacePerson, SpaceRow, SpaceState,
};
use bento_domain::sync::SyncOperation;
use chrono::{DateTime, Utc};

use crate::sync::EntityState;
use bento_domain::vault::{VaultLayout, VaultUsage};

/// This person's signer in a shared space: their Telegram user id and current member keys.
pub trait SpaceMember: Debug + Send + Sync {
    fn user_id(&self) -> i64;

    /// The current private member keys (from the key store `space.<id>.member`).
    fn keys(&self) -> MemberKeys;
}

/// A [`SpaceMember`] over keys already loaded from the key store.
#[derive(Debug, Clone)]
pub struct LoadedSpaceMember {
    pub user_id: i64,
    pub keys: MemberKeys,
}

impl SpaceMember for LoadedSpaceMember {
    fn user_id(&self) -> i64 {
        self.user_id
    }

    fn keys(&self) -> MemberKeys {
        self.keys.clone()
    }
}

#[derive(Debug, Clone)]
pub struct SpaceContext {
    pub layout: VaultLayout,
    pub keyring: VaultKeyring,
    pub device: DeviceIdentity,
    pub account: TelegramAccount,
    /// Default: `PERSONAL_SPACE_ID`.
    pub space_id: String,
    /// Default: `SpaceKind.PERSONAL`.
    pub kind: SpaceKind,
    /// The member signer and registry reader of a shared space (Stage 34); `None` for the personal space.
    pub member: Option<Arc<dyn SpaceMember>>,
}

impl SpaceContext {
    /// The personal-space context (defaults for `space_id`, `kind` and `member`).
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

    /// Mount a shared space: keys into the key store, the `spaces` row, the owner key anchor. Idempotent; merges
    /// keys with what this device already holds (`space_membership::merge_secrets`).
    async fn install(&self, _grant: &SpaceGrant) -> Result<SpaceInfo, DomainError> {
        Err(DomainError::space_not_found("install"))
    }

    /// Store new member keys of this person in `space_id` (after a re-key).
    async fn update_member_keys(&self, space_id: &str, _keys: &MemberKeys) -> Result<(), DomainError> {
        Err(DomainError::space_not_found(space_id))
    }

    /// The pending member keys of this person in `space_id`: every re-key posted (or about to be) by any of their
    /// devices and not yet decided, in `space_membership::merge_pending` order.
    async fn pending_member_keys(&self, _space_id: &str) -> Result<Vec<PendingMemberKeys>, DomainError> {
        Ok(Vec::new())
    }

    /// Add pending member keys of this person in `space_id`. Never replaces or drops the ones already held: a keys
    /// message whose post seemed to fail may have been accepted.
    async fn add_pending_member_keys(&self, space_id: &str, _pending: &[PendingMemberKeys]) -> Result<(), DomainError> {
        Err(DomainError::space_not_found(space_id))
    }

    /// Drop the pending member keys for epochs up to `through_epoch`, once a keys message took it.
    async fn drop_pending_member_keys(&self, space_id: &str, _through_epoch: i64) -> Result<(), DomainError> {
        Err(DomainError::space_not_found(space_id))
    }

    /// Forget the space's keys and mark its row ended (`left`, `removed`, `closed`). The
    /// catalog is `SpaceCleanupPort`'s.
    async fn unmount(&self, space_id: &str, _reason: SpaceEndReason) -> Result<(), DomainError> {
        Err(DomainError::space_not_found(space_id))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceItemKind {
    Asset,
    Folder,
    Album,
}

/// Who added the items of shared spaces.
#[async_trait]
pub trait SpaceAttributionPort: Send + Sync {
    /// By item id. An item this device added and has not sent yet has no author, and neither has a personal one.
    async fn added_by(&self, kind: SpaceItemKind, ids: &[String]) -> Result<HashMap<String, SpacePerson>, DomainError>;
}

/// What the other members of a shared space did with its content, derived from the items.
#[async_trait]
pub trait SpaceNewsPort: Send + Sync {
    /// Every item somebody else than `me` added (and that is still there) or sent to the trash (and is still in it)
    /// since then, in no order. Items in a trashed folder count as sent there by whoever trashed the folder.
    async fn others_did(
        &self,
        space_id: &str,
        me: i64,
        kind: SpaceEventKind,
        since: DateTime<Utc>,
    ) -> Result<Vec<SpaceAction>, DomainError>;
}

/// The `spaces` table.
#[async_trait]
pub trait SpaceRepositoryPort: Send + Sync {
    async fn get(&self, space_id: &str) -> Result<Option<SpaceRow>, DomainError>;

    /// Every row, personal first, then by `joined_at`.
    async fn list(&self) -> Result<Vec<SpaceRow>, DomainError>;

    /// Insert or replace every column but `notify` (kept when the row exists).
    async fn upsert(&self, row: &SpaceRow) -> Result<(), DomainError>;

    async fn set_state(
        &self,
        space_id: &str,
        state: SpaceState,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError>;

    /// Whether this device tells about what others do in the space. Fails with `space_not_found`.
    async fn set_notify(&self, space_id: &str, notify: bool) -> Result<(), DomainError>;

    /// Files of `space_id` that are not in the trash, and their original bytes.
    async fn usage(&self, space_id: &str) -> Result<VaultUsage, DomainError>;

    /// Forget an ended space's row (with its members and invitations). Does nothing when there is none; refuses the
    /// personal space.
    async fn delete(&self, space_id: &str) -> Result<(), DomainError>;
}

/// A channel could not be located: this process does not know how to name it to Telegram, and the account's chat list
/// (which can be incomplete) does not show it. Says nothing about whether the channel exists or this account is in it.
pub const CHANNEL_NOT_LISTED: &str = "channel_not_listed";

pub fn channel_not_listed() -> DomainError {
    DomainError::simple(
        CHANNEL_NOT_LISTED,
        "Telegram does not list this channel for the account",
    )
}

/// This account's rights in a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRole {
    Creator,
    /// An administrator who can post.
    Admin,
    Subscriber,
    /// Not in the channel, banned from it, or the channel was deleted, in Telegram's own words.
    None,
}

/// What Telegram tells about an invitation link before joining.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinLinkInfo {
    pub already_member: bool,
    /// Known only once this account is in the channel.
    pub channel_id: Option<i64>,
    pub title: String,
    pub broadcast: bool,
    /// Joining needs the approval of an administrator (always reported `true` when `already_member`).
    pub request_needed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinRequestResult {
    /// The request waits for approval (also when it was sent before).
    Requested,
    AlreadyMember,
}

/// Someone waiting for approval through an invitation link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinRequester {
    pub user_id: i64,
    pub name: String,
    pub username: Option<String>,
    pub is_contact: bool,
    pub requested_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelParticipant {
    pub user_id: i64,
    pub role: ChannelRole,
}

/// The two channels of a shared space in Telegram: creation, membership and invitation links.
///
/// Every call may be repeated: a call whose reply was lost is made again by whoever resumes the operation, so an
/// effect that is in place already is a success. Failures carry the codes of the other Telegram ports.
///
/// A channel is "gone" only when Telegram refuses a request about that very channel (it was deleted, or this account is
/// not in it). `my_role`, `revoke_join_link`, `remove_member`, `put_out_member`, `tidy_channel`, `leave_channel` and
/// `delete_channel` fail with `CHANNEL_NOT_LISTED` for one that could not be located: never take that for gone.
#[async_trait]
pub trait SpaceTransportPort: Send + Sync {
    /// Find (by the marker in their description) or create the Files and Sync channels of `space_id`, muted, archived
    /// and in the `Bento` folder. `inbox_channel_id` is 0.
    async fn create_space_channels(&self, space_id: &str) -> Result<VaultLayout, DomainError>;

    /// A new invitation link that needs approval and expires at `expires_at`. Returns the whole link.
    async fn export_join_link(
        &self,
        channel_id: i64,
        title: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<String, DomainError>;

    /// Also succeeds for a link that expired, was revoked, or whose channel is gone. Fails with `CHANNEL_NOT_LISTED`
    /// when the channel could not be located.
    async fn revoke_join_link(&self, channel_id: i64, link: &str) -> Result<(), DomainError>;

    /// `hash` is the last part of a link. Fails with `space_invite_revoked` for one that is expired or revoked.
    async fn check_join_link(&self, hash: &str) -> Result<JoinLinkInfo, DomainError>;

    /// Ask to join. Fails with `space_invite_revoked` as `check_join_link`.
    async fn request_join(&self, hash: &str) -> Result<JoinRequestResult, DomainError>;

    /// Who waits for approval through `link`, oldest first. Empty for a link that is gone.
    async fn list_join_requests(&self, channel_id: i64, link: &str) -> Result<Vec<JoinRequester>, DomainError>;

    /// `false` when that person has no request waiting (approved or dismissed already, or withdrawn).
    async fn decide_join_request(&self, channel_id: i64, user_id: i64, approve: bool) -> Result<bool, DomainError>;

    /// Make a subscriber an administrator who can only post. `false`, and nothing is done, for someone who is not in the
    /// channel now (never was, left, or was banned): Telegram itself may add the person it is asked to promote, so every
    /// adapter looks first.
    async fn promote_member(&self, channel_id: i64, user_id: i64) -> Result<bool, DomainError>;

    /// Take away every right and ban the person from the channel for good. Also succeeds for someone who is no longer
    /// in it; a channel that is gone is an error. Fails with `CHANNEL_NOT_LISTED` when it could not be located.
    async fn remove_member(&self, channel_id: i64, user_id: i64) -> Result<(), DomainError>;

    /// As [`Self::remove_member`], but they may come back with a new invitation: Telegram bans them only until `until`
    /// (more than half a minute and less than a year ahead: it takes anything else for ever), and the ban is lifted at
    /// once when that can be done.
    async fn put_out_member(&self, channel_id: i64, user_id: i64, until: DateTime<Utc>) -> Result<(), DomainError>;

    /// `ChannelRole::None` only after Telegram refused this account for that channel (or answered that it left or is
    /// banned). Fails with `CHANNEL_NOT_LISTED` when the channel could not be located.
    async fn my_role(&self, channel_id: i64) -> Result<ChannelRole, DomainError>;

    async fn participants(&self, channel_id: i64) -> Result<Vec<ChannelParticipant>, DomainError>;

    /// Mute, archive and file under `Bento` a channel this account joined (best effort: never fails for a cosmetic
    /// step Telegram refuses, also because the channel is gone). Fails with `CHANNEL_NOT_LISTED` when the channel could
    /// not be located.
    async fn tidy_channel(&self, channel_id: i64) -> Result<(), DomainError>;

    /// Also succeeds when Telegram answers that this account is not in the channel or the channel is gone. Fails with
    /// `CHANNEL_NOT_LISTED` when it could not be located.
    async fn leave_channel(&self, channel_id: i64) -> Result<(), DomainError>;

    /// Also succeeds when Telegram answers that the channel is gone. Fails with `CHANNEL_NOT_LISTED` when it could not
    /// be located.
    async fn delete_channel(&self, channel_id: i64) -> Result<(), DomainError>;

    /// The small JPEG profile photo of someone this account has met, if they show one.
    async fn profile_photo(&self, user_id: i64) -> Result<Option<Vec<u8>>, DomainError>;
}

/// The invitations of this person's spaces and the spaces they are joining (`space_invites`, `space_invite_requests`,
/// `space_joins`). Holds no link and no secret.
#[async_trait]
pub trait SpaceInviteRepositoryPort: Send + Sync {
    /// Newest first; of every space with `None`.
    async fn invites(&self, space_id: Option<&str>) -> Result<Vec<InviteRow>, DomainError>;

    async fn invite(&self, invite_id: &str) -> Result<Option<InviteRow>, DomainError>;

    /// Insert or replace. Its space must have a `spaces` row.
    async fn save_invite(&self, invite: &InviteRow) -> Result<(), DomainError>;

    /// Oldest first.
    async fn requests(&self, invite_id: &str) -> Result<Vec<InviteRequestRow>, DomainError>;

    /// Insert or replace.
    async fn save_request(&self, request: &InviteRequestRow) -> Result<(), DomainError>;

    /// Newest first.
    async fn joins(&self) -> Result<Vec<JoinRow>, DomainError>;

    async fn join(&self, join_id: &str) -> Result<Option<JoinRow>, DomainError>;

    /// Insert or replace.
    async fn save_join(&self, join: &JoinRow) -> Result<(), DomainError>;

    async fn delete_join(&self, join_id: &str) -> Result<(), DomainError>;
}

/// Deletes what an ended shared space left on this device: catalog rows, search entries, sync state, cached files.
#[async_trait]
pub trait SpaceCleanupPort: Send + Sync {
    /// Whether anything of `space_id` but its `spaces` row and its joins is still here.
    async fn needs_cleanup(&self, space_id: &str) -> Result<bool, DomainError>;

    /// The items of `space_id` (not in the trash) whose original is on this device and in no Telegram channel yet.
    async fn pending_uploads(&self, space_id: &str) -> Result<i64, DomainError>;

    /// Delete it all. May be repeated after a crash at any point (the space's sync state goes last). Refuses the
    /// personal space and a space that is still mounted.
    async fn purge(&self, space_id: &str) -> Result<(), DomainError>;
}

/// A `sync_state` key of a space and its new value (`None` deletes it).
pub type StateWrite = (&'static str, Option<String>);

/// The member registry of shared spaces (`space_members`, `spaces.owner_user_id` and the owner key anchor
/// `space_sync_state[OWNER_KEYS_STATE]`).
#[async_trait]
pub trait SpaceRegistryPort: Send + Sync {
    /// The registry as it stands now (the caller evaluates one Sync message against it).
    async fn registry(&self, space_id: &str) -> Result<Registry, DomainError>;

    async fn member(&self, space_id: &str, user_id: i64) -> Result<Option<MemberRecord>, DomainError>;

    /// Owner first, then by `added_at`; former members (removed, left) only with `include_former`.
    async fn members(&self, space_id: &str, include_former: bool) -> Result<Vec<MemberRecord>, DomainError>;

    /// Fails with `space_member_not_found` before the genesis batch is applied.
    async fn owner(&self, space_id: &str) -> Result<MemberRecord, DomainError>;

    /// Record (`Some`) or clear the fingerprint of the key this person verified for a member. Local: never synced.
    /// Fails with `space_member_not_found`.
    async fn set_verified(&self, space_id: &str, user_id: i64, fingerprint: Option<&str>) -> Result<(), DomainError>;

    /// Persist an accepted keys message: the sender's new keys (and, for the owner, the new anchored key),
    /// `removed_at = at` for each removed member, and `state` (the space's sync state: the epoch floor and the marker
    /// that goes with it), all or nothing. Half of it would make the retry refuse the message (`epoch`, `sender`).
    async fn apply_keys_effect(
        &self,
        space_id: &str,
        effect: &KeysEffect,
        at: DateTime<Utc>,
        state: &[StateWrite],
    ) -> Result<(), DomainError>;

    /// The owner key anchor this person trusts (`None` before anything was anchored).
    async fn owner_keys(&self, space_id: &str) -> Result<Option<OwnerKeys>, DomainError>;

    /// Merge `owner` into the anchor (`OwnerKeys::merge`; a conflicting key fails with `IntegrityError`) and set
    /// `spaces.owner_user_id`.
    async fn anchor_owner_keys(&self, space_id: &str, owner: &OwnerKeys) -> Result<OwnerKeys, DomainError>;
}

/// The personal entities with secret fields (`space_membership`, `space_invite`), for the personal space's sync
/// engine. Secrets live in the key store; SQLite only holds `space_membership::secret_ref` placeholders.
#[async_trait]
pub trait SecretEntitiesPort: Send + Sync {
    /// An outgoing op with every `{"$secret": name}` field replaced by the key store value. `None` when the secret
    /// is gone (the op is dropped: a later op or the tombstone supersedes it).
    async fn resolve(&self, operation: &SyncOperation) -> Result<Option<SyncOperation>, DomainError>;

    /// Apply received ops of these entities (field LWW by HLC, `keys`/`owner` merged, tombstones win). Mounts,
    /// re-keys or unmounts shared spaces through `SpaceSessionPort`. Returns the number of ops that changed
    /// something.
    async fn apply(&self, operations: &[SyncOperation]) -> Result<i64, DomainError>;

    /// Snapshot states of these entities with secrets resolved.
    async fn states(&self) -> Result<Vec<EntityState>, DomainError>;

    /// Apply snapshot states of these entities (as `apply`).
    async fn apply_states(&self, states: &[EntityState]) -> Result<i64, DomainError>;
}

/// Entities `SecretEntitiesPort` handles instead of the SQLite applier.
pub fn is_secret_entity(entity: bento_domain::sync::SyncEntity) -> bool {
    matches!(
        entity,
        bento_domain::sync::SyncEntity::SpaceMembership | bento_domain::sync::SyncEntity::SpaceInvite
    )
}

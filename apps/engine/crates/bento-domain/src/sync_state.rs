//! `sync_state` keys owned by the sync engine.

/// Last hybrid logical clock issued or observed by this device (`Hlc::format()`).
pub const LAST_HLC: &str = "last_hlc";
/// `{"vault_id", "device_id"}` once the vault is ready on this device; change capture is off without it.
pub const CAPTURE: &str = "capture";
/// Vault id whose full-state publish already ran on this device.
pub const INITIAL_PUBLISH: &str = "initial_publish";
/// Highest Sync channel message id processed (applied, skipped, or rejected).
pub const CURSOR: &str = "last_applied_message_id";
/// `{"epoch", "message_id"}`: envelopes sealed below `epoch` and posted after `message_id` are rejected.
pub const EPOCH_FLOOR: &str = "epoch_floor";
/// Sorted device ids listed as removed by an accepted keys message; their grants are rejected from then on.
pub const REMOVED_DEVICES: &str = "removed_device_ids";
pub const LAST_PUSH_AT: &str = "last_push_at";
pub const LAST_PULL_AT: &str = "last_pull_at";
pub const OPS_SINCE_SNAPSHOT: &str = "ops_since_snapshot";
pub const LAST_SNAPSHOT_AT: &str = "last_snapshot_at";
/// `{"done", "total"}` while this device bootstraps; removed once it reaches the tip.
pub const BOOTSTRAP: &str = "bootstrap";
/// `{"state", "waiting_until", "error", "updated_at"}` written by the worker's sync loop.
pub const LOOP: &str = "loop";
/// Cross-process "sync now" marker written by the API and consumed by the worker loop.
pub const SYNC_REQUESTED_AT: &str = "sync_requested_at";
/// Marker from the `sync_snapshot` job: create a snapshot on the next caught-up cycle.
pub const SNAPSHOT_REQUESTED_AT: &str = "snapshot_requested_at";
/// Latest local merge notice (folder moved to the root after a cycle or a purged parent).
pub const LAST_NOTICE: &str = "last_notice";
/// Search index writes accepted by an applied batch and not yet written (crash recovery).
pub const PENDING_INDEX_PREFIX: &str = "pending_index:";
// `telegram_copy:<sha256>` keys (device-local) say where Telegram holds a sent file's plaintext copy: see
// `crate::telegram::FILE_COPY_KEY_PREFIX`.

/// Count of Sync messages passed over as permanently invalid (too large, malformed, unauthenticated, below floor).
pub const SKIPPED_MESSAGES: &str = "skipped_messages";
/// `{"message_id", "kind", "reason", "at"}` of the latest skipped Sync message.
pub const LAST_SKIPPED: &str = "last_skipped";
/// Count of remote ops dropped because their clock ran ahead of the message date or the local clock.
pub const SKIPPED_OPS: &str = "skipped_ops";
/// `{"device_id", "epoch", "message_id", "by", "at"}` once an authenticated keys message rotated the vault keys
/// without this device (or listed it as removed). The vault reports `locked` (`reason: device_removed`), sync is
/// paused, and re-joining installs a fresh device identity.
pub const DEVICE_REMOVED: &str = "device_removed";
/// Message ids of batches this device posted and has not pulled yet (re-published if they land below the floor).
pub const OWN_BATCHES: &str = "own_batch_message_ids";
/// `{"skew_ms", "message_id", "at"}` while this device's wall clock is more than 5 minutes ahead of Telegram's
/// (`skew_ms > 0`, peers drop its ops) or behind it (`skew_ms < 0`, it drops peers' ops).
pub const CLOCK_SKEW: &str = "clock_skew";

/// The channels of this device's vault (`bento_application::vault`): `{"vault_id", "files", "sync", "inbox", ...}`.
pub const VAULT_LAYOUT: &str = "vault.layout";

/// Keys reset when this device is attached to a different vault.
pub const VAULT_SCOPED_KEYS: &[&str] = &[
    INITIAL_PUBLISH,
    CURSOR,
    EPOCH_FLOOR,
    REMOVED_DEVICES,
    LAST_PUSH_AT,
    LAST_PULL_AT,
    OPS_SINCE_SNAPSHOT,
    LAST_SNAPSHOT_AT,
    BOOTSTRAP,
    SNAPSHOT_REQUESTED_AT,
    SKIPPED_MESSAGES,
    LAST_SKIPPED,
    SKIPPED_OPS,
    OWN_BATCHES,
];

/// Keys stored per space in `space_sync_state` (migration 0015): the vault-scoped engine keys and the loop state
/// (one sync loop per mounted space).
pub const SPACE_SCOPED_KEYS: &[&str] = &[
    INITIAL_PUBLISH,
    CURSOR,
    EPOCH_FLOOR,
    REMOVED_DEVICES,
    LAST_PUSH_AT,
    LAST_PULL_AT,
    OPS_SINCE_SNAPSHOT,
    LAST_SNAPSHOT_AT,
    BOOTSTRAP,
    SNAPSHOT_REQUESTED_AT,
    SKIPPED_MESSAGES,
    LAST_SKIPPED,
    SKIPPED_OPS,
    OWN_BATCHES,
    LOOP,
];

/// Vault session keys (`vault.layout`, `vault.created_at`, `vault.keyring_revision`, the recovery kit marks,
/// `vault.header_cleanup_after.<vault_id>`, ...) and the per-vault Inbox cursors belong to the personal space.
pub const SPACE_SCOPED_PREFIXES: &[&str] = &["vault.", "inbox.cursor.", "owner.", "space."];

/// Shared spaces: set (JSON `{user_id, epoch, message_id, by, at}`) once an accepted owner keys message removed this
/// person; sync of that space stops (the worker unmounts it).
pub const SPACE_REMOVED: &str = "space.removed";
/// Shared spaces: set (JSON `{epoch, message_id, commitment, sender?}`) while this device could not take the key of an
/// accepted keys message from its grant. The message's registry effect and floor are applied; the pull stops before
/// it until a later grant (another device of this person, or the owner's "Reparar acceso") delivers that key.
pub const SPACE_KEYS_MISSING: &str = "space.keys_missing";
/// Personal space: prefix of the stored non-secret state of `space_membership` / `space_invite` entities
/// (`space.entity.<entity>:<id>` → `{"fields": {...}, "clocks": {...}}`).
pub const SPACE_ENTITY_PREFIX: &str = "space.entity.";

/// Personal space: device ids already covered by the last full publish of the personal space entities (JSON array).
pub const SPACE_ENTITY_DEVICES: &str = "space.entity.devices";
/// Personal space: `LAST_SNAPSHOT_AT` of the last snapshot whose content is known to carry the space entities.
pub const SPACE_ENTITY_SNAPSHOT_AT: &str = "space.entity.snapshot_at";
/// Personal space: `{"through", "floor": {"epoch", "message_id"} | null}`, the Sync message up to which an engine that takes
/// the space entities read the channel. Behind `CURSOR` when shared spaces were turned off meanwhile: what lies between
/// is read again for these entities alone.
pub const SPACE_ENTITIES_READ: &str = "space.entity.read";
/// Personal space: the same for the fields of the search index added later (`LATER_INDEX_FIELDS`), behind `CURSOR` after
/// an update from a release that drops them.
pub const LATER_FIELDS_READ: &str = "later_fields.read";
/// Personal space: the multi-step space operations under way on this device (`application/spaces/lifecycle/steps.rs`).
pub const SPACE_STEPS: &str = "space.steps";
/// Personal space: `{creation id: {space_id, at}}`, the spaces created here lately by clients that named the creation, so
/// that asking again finds the same one (`application/spaces/lifecycle/steps.rs`).
pub const SPACE_CREATIONS: &str = "space.creations";
/// Personal space: what the notices about shared spaces need later (`application/spaces/lifecycle/notices.rs`).
pub const SPACE_NOTICES: &str = "space.notices";
/// Personal space: this device was removed from the vault and some key of a shared space may still be on it.
pub const SPACE_FORGET_PENDING: &str = "space.forget_pending";
/// Shared spaces: every `.bsoc` document (likes and comments) through this Sync message was applied. Missing on a
/// device that never read them (a new one, or the first run of a version that knows them): the pull then reads them from
/// the first message of the channel.
pub const SPACE_SOCIAL_CURSOR: &str = "space.social_cursor";
/// Shared spaces: `{user_id: {key_version: {sign_pub, until_epoch}}}`, member signing keys that keys messages replaced,
/// kept to check `.bsoc` documents read out of order (`bento_domain::space_social::RetiredKeys`).
pub const SPACE_RETIRED_MEMBER_KEYS: &str = "space.retired_member_keys";
/// Shared spaces: `{"day": "YYYY-MM-DD", "people": {user_id: [comments, likes]}}`, what each person posted that day
/// (UTC, by the message date), against the daily limits of likes and comments.
pub const SPACE_SOCIAL_QUOTA: &str = "space.social_quota";
/// Shared spaces: `{"day": "YYYY-MM-DD", "comments": n, "likes": n}`, what this device recorded that UTC day, so that it
/// stops at the daily limits the other members apply.
pub const SPACE_SOCIAL_SENT: &str = "space.social_sent";
/// Shared spaces: the members known to read likes and comments (they posted a `.bsoc` document, every device does once),
/// as a JSON array of user ids. Whoever is not in it may still run a version without them.
pub const SPACE_SOCIAL_READERS: &str = "space.social_readers";
/// Shared spaces: set once this device posted a `.bsoc` document to the space, so the others know this person reads them.
pub const SPACE_SOCIAL_ANNOUNCED: &str = "space.social_announced";
/// Shared spaces: what this device told of what others did (`domain/space_news.rs`, `NewsMarks`).
pub const SPACE_NEWS: &str = "space.news";
/// Shared spaces: per-space "sync now" marker (the device-wide `SYNC_REQUESTED_AT` belongs to the personal loop).
pub const SPACE_SYNC_REQUESTED_AT: &str = "space.sync_requested_at";
/// Shared spaces: the synced `space.deleted_at`; the space is closed for everyone.
pub const SPACE_DELETED_AT: &str = "space.deleted_at";
/// Shared spaces: `[{message_id, epoch, by, owner}]`, accepted-looking keys messages above the next epoch: a keys
/// message before them is gone from the channel. Cleared by a bootstrap from the owner's snapshot.
pub const SPACE_EPOCH_GAP: &str = "space.epoch_gap";
/// Shared spaces: `[{epoch, commitment, message_id, sender?, scanned, key_version?, deferred?}]`, epochs this device
/// moved past without their key; a share of it was looked for through message `scanned`. `deferred` is the first share
/// sealed to member keys above `key_version`, this person's version then: it is looked at again once they have those.
pub const SPACE_LOST_EPOCHS: &str = "space.lost_epochs";
/// Shared spaces: `[{epoch, message_id}]`, keys this device holds and the owner's repair (that message) lacked: to be
/// shared with the others.
pub const SPACE_SHARE_EPOCHS: &str = "space.share_epochs";
/// Shared spaces: `{user_id: epoch}`, the last accepted keys message that removed each person.
pub const SPACE_REMOVED_USERS: &str = "space.removed_users";
/// Shared spaces: `{count, first_at, last_at}`, consecutive checks in which Telegram refused both channels.
pub const SPACE_ACCESS_FAILURES: &str = "space.access_failures";
/// Shared spaces: this device asked Telegram about both channels while it was in them, so it can name them later.
pub const SPACE_CHANNELS_MET: &str = "space.channels_met";
/// Shared spaces, owner devices: the channel epoch a snapshot was last asked for (every new epoch gets one, S35-R1).
pub const SPACE_SNAPSHOT_EPOCH: &str = "space.snapshot_epoch";
/// Shared spaces: `{epoch, message_id}` of the last keys message this device posted. Until the channel is read past it,
/// nobody knows whether it took its epoch, and another one would only compete with it.
pub const SPACE_POSTED_KEYS: &str = "space.posted_keys";
/// Shared spaces: `{"<entity>:<id>": user_id}`, who created what a batch below the epoch floor introduces, until its
/// author sends it again (S35-R9).
pub const SPACE_RESERVED_CREATORS: &str = "space.reserved_creators";
/// Shared spaces: `{message_id: digest}` of the documents behind [`OWN_BATCHES`], so that only what this device really
/// posted is ever signed and sent again.
pub const SPACE_OWN_DIGESTS: &str = "space.own_digests";
/// Shared spaces, owner devices: `{user_id: {message_id, key_version}}`, the last batch each member signed. Whoever
/// still signs has not lost their keys.
pub const SPACE_MEMBER_ACTIVITY: &str = "space.member_activity";
/// Shared spaces, owner devices: prefix of what this device read about each invitation (the hellos and the grant found
/// up to a message).
pub const SPACE_HELLO_PREFIX: &str = "space.hello.";
/// Shared spaces, owner devices: `{invite_id: InviteOutcome}`, how the invitations this device ended lately did
/// (`domain/space_invites.rs`).
pub const SPACE_INVITE_OUTCOMES: &str = "space.invite_outcomes";
/// Shared spaces: prefix of `{folder_id, hlc}` per `<entity>:<id>`, the dated folder an item goes in once somebody creates
/// it again after its purge (`adapters/sync/placements.rs`).
pub const SPACE_PLACEMENT_PREFIX: &str = "space.placement.";
/// Shared spaces: `{"<version>": message_id}`, the accepted keys message with which the owner retired each of their keys.
pub const SPACE_OWNER_RETIRED: &str = "owner.retired";

/// Whether `key` lives in `space_sync_state` (per space) rather than in the device-wide `sync_state`.
///
/// Device-wide keys stay in `sync_state`: the device HLC, `capture` (the personal space's attach marker), the
/// removed-device mark, clock skew, merge notices, the "sync now" marker, pending index journals, and the backup,
/// flood wait, worker failure and activity keys of other modules.
pub fn is_space_scoped(key: &str) -> bool {
    SPACE_SCOPED_KEYS.contains(&key) || SPACE_SCOPED_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_scoped_keys_are_the_vault_keys_the_loop_and_vault_prefixes() {
        assert!(VAULT_SCOPED_KEYS.iter().all(|key| SPACE_SCOPED_KEYS.contains(key)));
        assert_eq!(SPACE_SCOPED_KEYS.len(), VAULT_SCOPED_KEYS.len() + 1);
        assert!(is_space_scoped(LOOP) && is_space_scoped(CURSOR));
        assert!(is_space_scoped("vault.layout") && is_space_scoped("inbox.cursor.vlt_a"));
        assert!(!is_space_scoped(LAST_HLC) && !is_space_scoped(CAPTURE) && !is_space_scoped(CLOCK_SKEW));
    }
}

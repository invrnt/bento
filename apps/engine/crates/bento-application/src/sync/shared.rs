//! Shared-space sync (architecture `shared-spaces.md` § Signed payloads, § Space header, § Who may write what,
//! § Snapshots, § Keys messages, § Sync engine): what `SyncEngine` does differently for a `SpaceKind::Shared`
//! context. One engine runs per mounted space; the personal space never reaches this module.
//!
//! - Batches and snapshots are signed (`BSGN`) by this person's member keys before sealing. A received batch is
//!   checked against the member registry as it stands at that message (`space_rules::check_signed`), then each op
//!   by the applier (`apply_signed_batch`).
//! - Keys messages are `space-keys` documents; the epoch they must advance is the one the channel reached (the epoch
//!   floor, `1` before any keys message), so a replay from the first message walks every epoch in order even though
//!   the keyring this person holds already has them all.
//! - The pinned `space-header` (owner-signed) only points at the owner's latest snapshot; it never raises the floor.
//!   Only owner devices create snapshots and publish the header.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::SecondsFormat;
use serde_json::{Value, json};

use bento_domain::errors::{DomainError, ErrorDetails, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{
    SIG_FIELD, document_signing_message, keys_grant_aad, payload_signing_message, verify_document,
};
use bento_domain::space_membership::keyring_from_json;
use bento_domain::space_rules::{
    KeysEffect, Registry, SpaceHeader, SpaceKeysMessage, SpaceSnapshotPointer, accept_space_header, check_signed,
    committed_key, validate_keys_message,
};
use bento_domain::spaces::{SpaceEndReason, SpaceKind};
use bento_domain::sync::{SyncBatch, SyncMessageKind, SyncMessageRef};
use bento_domain::sync_codec::{b64url_decode, b64url_encode};
use bento_domain::sync_state::{
    BOOTSTRAP, CURSOR, EPOCH_FLOOR, LAST_SNAPSHOT_AT, OPS_SINCE_SNAPSHOT, SNAPSHOT_REQUESTED_AT, SPACE_KEYS_MISSING,
    SPACE_REMOVED,
};
use bento_domain::vault::canonical_json;
use bento_ports::repositories::ClockPort as _;
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::{LoadedSpaceMember, SpaceMember, SpaceRegistryPort, SpaceRepositoryPort, SpaceSessionPort};
use bento_ports::sync::{
    EntityState, SnapshotSourcePort as _, SyncApplierPort as _, SyncOutboxPort as _, SyncStateRepositoryPort,
};
use bento_ports::telegram::VaultTransportPort as _;
use bento_ports::vault::VaultContext;
use futures::TryStreamExt;

use crate::sync::engine::{
    EpochFloor, ProcessError, Processed, SyncEngine, aad, constant_time_eq, digest, is_below_floor, reason,
};
use crate::sync::snapshot::{SnapshotPayloadInput, parse_snapshot, snapshot_payload};
use crate::sync::state::format_timestamp;

/// Error code of a keys message whose grant for this person is for newer member keys than this device holds:
/// another device of this person re-keyed and personal sync has not delivered the keys yet. The pull stops before
/// that message (the cursor does not move) and retries on the next cycle.
pub const SPACE_KEYS_UNREADABLE: &str = "space_keys_unreadable";

/// Signed snapshot payload key (shared spaces): the channel's epoch at `covers_through_message_id`.
pub const CHANNEL_EPOCH_FIELD: &str = "channel_epoch";

pub fn space_keys_unreadable(space_id: &str, key_version: i64, grant_version: i64) -> DomainError {
    let mut details = ErrorDetails::new();
    details.insert("space_id".into(), Value::from(space_id));
    details.insert("key_version".into(), Value::from(key_version));
    details.insert("grant_key_version".into(), Value::from(grant_version));
    DomainError::new(
        SPACE_KEYS_UNREADABLE,
        "The space keys were granted to newer member keys than this device holds yet",
        details,
    )
}

/// Publishes this person's personal `space_membership` after a keys message changed something of theirs.
#[async_trait]
pub trait MembershipChangedPort: Send + Sync {
    async fn membership_changed(&self, space_id: &str) -> Result<(), DomainError>;
}

/// What a shared-space engine needs besides `SyncEngineDeps` (`SyncEngineOptions::shared`).
#[derive(Clone)]
pub struct SharedSpaceSync {
    pub sessions: Arc<dyn SpaceSessionPort>,
    pub crypto: Arc<dyn SpaceCryptoPort>,
    pub registry: Arc<dyn SpaceRegistryPort>,
    pub spaces: Arc<dyn SpaceRepositoryPort>,
    /// Publishes this person's `space_membership` when a keys message changed it (optional hook).
    pub on_membership_changed: Option<Arc<dyn MembershipChangedPort>>,
}

fn not_configured(space_id: &str) -> DomainError {
    let mut details = ErrorDetails::new();
    details.insert("space_id".into(), Value::from(space_id));
    DomainError::validation_failed(
        "A shared space syncs only with SharedSpaceSync options and the member signer in its context",
        Some(details),
    )
}

fn member_of(context: &VaultContext) -> Result<Arc<dyn SpaceMember>, DomainError> {
    context.member.clone().ok_or_else(|| not_configured(&context.space_id))
}

fn layout_pair(context: &VaultContext) -> (i64, i64) {
    (context.layout.files_channel_id, context.layout.sync_channel_id)
}

/// Damaged or invalid content is passed over; anything else (network, storage) stops the pull.
fn skip_or_fail(error: DomainError) -> ProcessError {
    if error.code == INTEGRITY_FAILED || error.code == VALIDATION_FAILED {
        ProcessError::Skip(reason(&error))
    } else {
        ProcessError::Fail(error)
    }
}

fn skip(why: &str) -> ProcessError {
    ProcessError::Skip(why.to_string())
}

/// The epoch the Sync channel reached: the floor's, `1` before any keys message (genesis keyring).
fn channel_epoch(floor: Option<EpochFloor>) -> i64 {
    floor.map_or(1, |floor| floor.epoch)
}

impl SyncEngine {
    /// `Some` for a shared-space context (which then must have `options.shared` and a member signer), `None` for
    /// the personal space.
    pub(super) fn shared_for(&self, context: &VaultContext) -> Result<Option<&SharedSpaceSync>, DomainError> {
        if context.kind != SpaceKind::Shared {
            return Ok(None);
        }
        match &self.shared {
            Some(shared) if context.member.is_some() => Ok(Some(shared)),
            _ => Err(not_configured(&context.space_id)),
        }
    }

    /// An accepted owner keys message removed this person from the space (`SPACE_REMOVED`): its sync stays off.
    pub async fn space_removed(&self) -> Result<bool, DomainError> {
        Ok(self.state.get_value(SPACE_REMOVED).await?.is_some())
    }

    /// The keys message this device stopped at because its grant did not deliver the committed key, if any.
    pub async fn keys_missing(&self) -> Result<Option<MissingKey>, DomainError> {
        Ok(channel_position(self.state.as_ref()).await?.1)
    }

    /// The context with the space session's newer keyring and member keys, if it has them: a re-key by another
    /// device of this person (delivered by personal sync) must not be signed or sealed over with old keys.
    pub(super) async fn latest_shared_context(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
    ) -> Result<VaultContext, DomainError> {
        let Some(current) = shared.sessions.current(&context.space_id).await? else {
            return Ok(context.clone());
        };
        let mut context = context.clone();
        if current.keyring.current_epoch > context.keyring.current_epoch {
            context.keyring = current.keyring;
        }
        let version = |member: &Option<Arc<dyn SpaceMember>>| member.as_ref().map(|member| member.keys().key_version);
        if version(&current.member) > version(&context.member) {
            context.member = current.member;
        }
        Ok(context)
    }

    /// Sign with this person's member keys, frame as `BSGN`, seal under the space keyring.
    pub(super) fn seal_signed(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        purpose: SealPurpose,
        payload: &Value,
    ) -> Result<Vec<u8>, DomainError> {
        let member = member_of(context)?;
        shared.crypto.seal_signed_json(
            &context.keyring,
            purpose,
            payload,
            aad(context),
            &context.space_id,
            member.user_id(),
            &member.keys(),
        )
    }

    pub(super) async fn is_space_owner(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
    ) -> Result<bool, DomainError> {
        let member = member_of(context)?;
        let registry = shared.registry.registry(&context.space_id).await?;
        Ok(member.user_id() == registry.owner_user_id)
    }

    async fn membership_changed(&self, shared: &SharedSpaceSync, space_id: &str) {
        let Some(hook) = &shared.on_membership_changed else {
            return;
        };
        // Best effort: the keys message is applied already, and the next change publishes the entity again.
        if let Err(error) = hook.membership_changed(space_id).await {
            tracing::warn!(
                "Could not publish the membership of shared space {} ({})",
                space_id,
                error.code
            );
        }
    }

    // Batches

    pub(super) async fn apply_shared_batch(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
        own: bool,
    ) -> Result<Option<i64>, ProcessError> {
        let envelope = self
            .download(context, message, self.policy.max_batch_document_bytes)
            .await?;
        let below_floor = is_below_floor(&envelope, message.message_id, floor);
        if below_floor && !own {
            // Decided from the public prefix: a removed member's old keys never get to cost a decryption.
            return Err(skip("below_epoch_floor"));
        }
        if own && !below_floor {
            return Ok(None);
        }
        let opened = shared
            .crypto
            .open_signed_json(
                &context.keyring,
                SealPurpose::Sync,
                &envelope,
                aad(context),
                Some(self.policy.max_batch_json_bytes),
            )
            .map_err(skip_or_fail)?;
        let batch = SyncBatch::from_dict(&opened.payload).map_err(skip_or_fail)?;
        let member = member_of(context)?;
        // Both must match: another member could name this device in a batch of theirs, and the below-floor path
        // would then re-publish their ops under this person's signature.
        let is_own = batch.device_id == context.device.device_id && opened.user_id == member.user_id();
        if below_floor {
            if !is_own {
                return Err(skip("below_epoch_floor"));
            }
            tracing::warn!(
                "Sync batch {} of this device landed below the key epoch floor; publishing it again",
                message.message_id
            );
            for operation in &batch.ops {
                self.outbox.record(operation).await?;
            }
            return Ok(None);
        }
        if is_own {
            return Ok(None);
        }
        let registry = shared.registry.registry(&context.space_id).await?;
        let signed = payload_signing_message(&context.space_id, SealPurpose::Sync, opened.epoch, &opened.compressed);
        check_signed(
            &registry,
            opened.user_id,
            opened.key_version,
            &signed,
            &opened.signature,
            shared.crypto.verifier(),
        )
        .map_err(|refusal| skip(refusal.as_str()))?;
        if self.state.is_batch_applied(&batch.batch_id).await? {
            return Ok(None);
        }
        let operations = self.trusted_batch_ops(batch.ops, message).await?;
        let result = self
            .applier
            .apply_signed_batch(
                &batch.batch_id,
                message.message_id,
                &operations,
                opened.user_id,
                &registry,
            )
            .await?;
        if !result.refused.is_empty() {
            tracing::warn!(
                "Refused {} ops of Sync batch {} that its signer may not write",
                result.refused.len(),
                message.message_id
            );
            self.add_skipped_ops(result.refused.len() as i64).await?;
        }
        self.count_ops_since_snapshot(operations.len() as i64).await?;
        Ok(Some(result.applied))
    }

    // Keys messages

    pub(super) async fn apply_shared_keys(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
    ) -> Result<Processed, ProcessError> {
        let document = self
            .download(context, message, self.policy.max_keys_document_bytes)
            .await?;
        let keys_message = SpaceKeysMessage::parse(&document).map_err(|_| skip("invalid_keys"))?;
        let space_id = context.space_id.as_str();
        let registry = shared.registry.registry(space_id).await?;
        let effect = validate_keys_message(
            &keys_message,
            &registry,
            channel_epoch(floor),
            message.edited,
            shared.crypto.verifier(),
        )
        .map_err(|refusal| skip(refusal.as_str()))?;
        let me = member_of(context)?.user_id();
        // A removal older than keys this person holds was undone by a later grant (re-invited): history only.
        if effect.removed_user_ids.contains(&me) && !context.keyring.keys.contains_key(&effect.epoch) {
            self.mark_space_removed(shared, context, &effect, message, me).await?;
            return Ok(Processed {
                removed: true,
                ..Processed::new(context.clone(), floor)
            });
        }
        let context = self.promote_pending_keys(shared, context, &effect, me).await?;
        // Fails (nothing applied, the cursor stays) while the grant is for member keys this device does not hold yet.
        let grant = self.granted_key(shared, &context, &keys_message, &effect, me).await?;
        // Accepted: the registry and the floor follow the message on every device, whatever this device's grant held,
        // so a forged grant can never make one person's registry diverge from everyone else's.
        shared
            .registry
            .apply_keys_effect(space_id, &effect, message.created_at)
            .await?;
        let floor = self.raise_floor(floor, effect.epoch, message.message_id).await?;
        self.drop_superseded_pending(shared, space_id, effect.epoch).await?;
        tracing::info!("Applied shared space key epoch {}", effect.epoch);
        let (mut context, merged) = match grant {
            Recovery::Key(context, merged) => (context, merged),
            Recovery::Abandoned(_) | Recovery::Missing => {
                let missing = MissingKey {
                    epoch: effect.epoch,
                    message_id: message.message_id,
                    commitment: keys_message.commitment.clone(),
                };
                tracing::warn!(
                    "Could not take the key of shared space epoch {} from this person's grant; waiting for a repair",
                    effect.epoch
                );
                self.values.set_json(SPACE_KEYS_MISSING, &missing.to_json()).await?;
                return self.resolve_missing_key(shared, &context, &missing, floor, me).await;
            }
        };
        let keyring_changed = merged.is_some();
        if let Some(merged) = merged {
            shared.sessions.update_keyring(space_id, &merged).await?;
            context.keyring = merged;
        }
        // `space_membership` carries this person's keyring and the owner key anchor: publish it when either moved
        // (an own re-key reaches it through the member keys another device of this person stored).
        let sender_mine_or_owner = effect.sender_user_id == me || registry.is_owner(effect.sender_user_id);
        if keyring_changed || (effect.rekey.is_some() && sender_mine_or_owner) {
            self.membership_changed(shared, space_id).await;
        }
        Ok(Processed::new(context, floor))
    }

    /// The keys message this device stopped at (`SPACE_KEYS_MISSING`), met again: its registry effect and floor
    /// were applied the first time; only the key is still to be found.
    pub(super) async fn retry_missing_key(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        missing: &MissingKey,
        floor: Option<EpochFloor>,
    ) -> Result<Processed, ProcessError> {
        let me = member_of(context)?.user_id();
        self.resolve_missing_key(shared, context, missing, floor, me).await
    }

    /// Look for the missing key; with it (or once the owner moved past that epoch without it) clear
    /// `SPACE_KEYS_MISSING` and let the pull go on, else stop the pull before the keys message.
    async fn resolve_missing_key(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        missing: &MissingKey,
        floor: Option<EpochFloor>,
        me: i64,
    ) -> Result<Processed, ProcessError> {
        let space_id = context.space_id.as_str();
        let mut context = match self.recover_missing_key(shared, context, missing, me).await? {
            Recovery::Key(context, merged) => {
                let mut context = context;
                if let Some(merged) = merged {
                    shared.sessions.update_keyring(space_id, &merged).await?;
                    context.keyring = merged;
                    self.membership_changed(shared, space_id).await;
                }
                tracing::info!("Recovered the key of shared space epoch {}", missing.epoch);
                context
            }
            Recovery::Abandoned(context) => {
                tracing::warn!(
                    "The owner moved past shared space epoch {} without its key; what was sealed with it is lost",
                    missing.epoch
                );
                context
            }
            Recovery::Missing => {
                return Err(ProcessError::Fail(space_keys_missing(space_id, missing.epoch)));
            }
        };
        self.values.delete(SPACE_KEYS_MISSING).await?;
        context = self.latest_shared_context(shared, &context).await?;
        Ok(Processed::new(context, floor))
    }

    /// The missing key from what this device holds now (personal sync), or from this person's grant in a later keys
    /// message (the owner's "Reparar acceso", another member's re-key): any grant will do, the key is checked
    /// against the commitment of the message that introduced it. `Abandoned` when the owner's next epoch does not
    /// carry it either: the owner's devices lack that key too.
    async fn recover_missing_key(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        missing: &MissingKey,
        me: i64,
    ) -> Result<Recovery, ProcessError> {
        let space_id = context.space_id.as_str();
        let context = self.latest_shared_context(shared, context).await?;
        if missing.committed(space_id, &context.keyring.keys).is_some() {
            return Ok(Recovery::Key(context, None));
        }
        let registry = shared.registry.registry(space_id).await?;
        let page = self.policy.list_page_size;
        let mut after = missing.message_id;
        loop {
            let refs = self.transport.list_sync_messages(&context.layout, after, page).await?;
            let page_len = refs.len() as i64;
            for later in refs {
                if later.message_id <= after {
                    continue;
                }
                after = later.message_id;
                if later.kind != SyncMessageKind::Keys || later.edited {
                    continue;
                }
                let document = match self
                    .download(&context, &later, self.policy.max_keys_document_bytes)
                    .await
                {
                    Ok(document) => document,
                    Err(ProcessError::Skip(_)) => continue,
                    Err(error) => return Err(error),
                };
                let Ok(later_message) = SpaceKeysMessage::parse(&document) else {
                    continue;
                };
                if later_message.space_id != space_id || later_message.epoch <= missing.epoch {
                    continue;
                }
                let Some(granted) = self.open_own_grant(shared, &context, &later_message, me) else {
                    continue;
                };
                if let Some(key) = missing.committed(space_id, &granted.keys) {
                    // A different key held at that epoch cannot be replaced here: still missing.
                    return Ok(match with_key(&context.keyring, missing.epoch, key) {
                        Some(merged) => Recovery::Key(context, Some(merged)),
                        None => Recovery::Missing,
                    });
                }
                let owners_next = later_message.epoch == missing.epoch + 1
                    && signed_by_owner(&registry, &later_message, shared.crypto.as_ref())
                    && committed_key(space_id, later_message.epoch, &later_message.commitment, &granted.keys).is_some();
                if owners_next {
                    return Ok(Recovery::Abandoned(context));
                }
            }
            if page_len < page {
                break;
            }
        }
        Ok(Recovery::Missing)
    }

    /// An accepted re-key of this person's own (another of its devices, or this one, posted it): the pending member
    /// keys whose public keys it carries become the current ones.
    async fn promote_pending_keys(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        effect: &KeysEffect,
        me: i64,
    ) -> Result<VaultContext, ProcessError> {
        let (Some(rekey), true) = (&effect.rekey, effect.sender_user_id == me) else {
            return Ok(context.clone());
        };
        let space_id = context.space_id.as_str();
        let Some(pending) = shared.sessions.pending_member_keys(space_id).await? else {
            return Ok(context.clone());
        };
        let matches = pending.keys.key_version == rekey.key_version
            && shared.crypto.sign_public_key(&pending.keys)? == rekey.sign_pub
            && shared.crypto.box_public_key(&pending.keys)? == rekey.box_pub;
        if !matches {
            return Ok(context.clone());
        }
        shared.sessions.update_member_keys(space_id, &pending.keys).await?;
        shared.sessions.set_pending_member_keys(space_id, None).await?;
        let mut context = context.clone();
        context.member = Some(Arc::new(LoadedSpaceMember {
            user_id: me,
            keys: pending.keys,
        }));
        Ok(context)
    }

    /// Pending member keys for an epoch another keys message has taken: that re-key lost and is never accepted.
    async fn drop_superseded_pending(
        &self,
        shared: &SharedSpaceSync,
        space_id: &str,
        epoch: i64,
    ) -> Result<(), DomainError> {
        if let Some(pending) = shared.sessions.pending_member_keys(space_id).await? {
            if pending.epoch <= epoch {
                shared.sessions.set_pending_member_keys(space_id, None).await?;
            }
        }
        Ok(())
    }

    /// The key of an accepted keys message for this person: `Key(context, Some(keyring))` when the grant added it,
    /// `Key(context, None)` when this device holds it already (a replay, or personal sync delivered it first),
    /// `Missing` when the grant did not open to the committed key (or there is none and the key is not held). The
    /// context comes back refreshed when the grant needed member keys another device of this person created.
    async fn granted_key(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        keys_message: &SpaceKeysMessage,
        effect: &KeysEffect,
        me: i64,
    ) -> Result<Recovery, ProcessError> {
        let space_id = context.space_id.as_str();
        let held = |context: &VaultContext| {
            committed_key(space_id, effect.epoch, &keys_message.commitment, &context.keyring.keys).is_some()
        };
        let mut context = context.clone();
        if held(&context) {
            return Ok(Recovery::Key(context, None));
        }
        let Some(grant_version) = effect.grantees.get(&me).copied() else {
            // Not granted (this person joined later): the keyring from the invitation must hold the epoch.
            return Ok(Recovery::Missing);
        };
        let mut keys = member_of(&context)?.keys();
        if keys.key_version < grant_version {
            context = self.latest_shared_context(shared, &context).await?;
            keys = member_of(&context)?.keys();
            if keys.key_version < grant_version {
                return Err(ProcessError::Fail(space_keys_unreadable(
                    space_id,
                    keys.key_version,
                    grant_version,
                )));
            }
            if held(&context) {
                return Ok(Recovery::Key(context, None));
            }
        }
        let Some(granted) = self.open_own_grant(shared, &context, keys_message, me) else {
            return Ok(Recovery::Missing);
        };
        let Some(key) = committed_key(space_id, effect.epoch, &keys_message.commitment, &granted.keys) else {
            return Ok(Recovery::Missing);
        };
        match with_key(&context.keyring, effect.epoch, key) {
            Some(merged) => Ok(Recovery::Key(context, Some(merged))),
            None => Ok(Recovery::Missing),
        }
    }

    /// This person's grant in `keys_message`, opened with the member keys of `context` (`None` when there is none
    /// for those keys or it does not open to a keyring of this space at that epoch).
    fn open_own_grant(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        keys_message: &SpaceKeysMessage,
        me: i64,
    ) -> Option<VaultKeyring> {
        let keys = member_of(context).ok()?.keys();
        let grant = keys_message
            .grants
            .get(&me)
            .filter(|grant| grant.key_version == keys.key_version)?;
        let aad = keys_grant_aad(&context.space_id, keys_message.epoch);
        let plaintext = shared.crypto.open_for_member(&keys, &grant.sealed, &aad).ok()?;
        let value: Value = serde_json::from_slice(&plaintext).ok()?;
        let keyring = keyring_from_json(&value).ok()?;
        (keyring.vault_id == context.space_id && keyring.current_epoch == keys_message.epoch).then_some(keyring)
    }

    /// The owner removed this person: record it, stop this space's sync and unmount it.
    async fn mark_space_removed(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        effect: &KeysEffect,
        message: &SyncMessageRef,
        me: i64,
    ) -> Result<(), DomainError> {
        let space_id = context.space_id.as_str();
        tracing::warn!(
            "This person was removed from shared space {} (keys epoch {}); its sync stops here",
            space_id,
            effect.epoch
        );
        shared
            .registry
            .apply_keys_effect(space_id, effect, message.created_at)
            .await?;
        self.values
            .set_json(
                SPACE_REMOVED,
                &json!({
                    "user_id": me,
                    "epoch": effect.epoch,
                    "message_id": message.message_id,
                    "by": effect.sender_user_id,
                    "at": format_timestamp(self.clock.now()),
                }),
            )
            .await?;
        shared.sessions.unmount(space_id, SpaceEndReason::Removed).await?;
        self.membership_changed(shared, space_id).await;
        Ok(())
    }

    // Header

    /// The pinned header when this person accepts it: unedited, this space and layout, signed by the owner key
    /// version the registry trusts.
    async fn accepted_header(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        text: &str,
        edited: bool,
    ) -> Result<Option<SpaceHeader>, DomainError> {
        let Ok(header) = SpaceHeader::parse(text) else {
            return Ok(None);
        };
        let registry = shared.registry.registry(&context.space_id).await?;
        let accepted = accept_space_header(
            &header,
            &registry,
            layout_pair(context),
            edited,
            shared.crypto.verifier(),
        );
        Ok(accepted.then_some(header))
    }

    /// A header met while pulling only moves the snapshot bookkeeping (epochs come from keys messages).
    pub(super) async fn observe_space_header(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        message: &SyncMessageRef,
    ) -> Result<(), DomainError> {
        let Some(text) = &message.text else {
            return Ok(());
        };
        let Some(header) = self.accepted_header(shared, context, text, message.edited).await? else {
            return Ok(());
        };
        if let Some(snapshot) = header
            .snapshot
            .filter(|snapshot| self.not_in_future(&snapshot.created_at))
        {
            let last = self.values.get_datetime(LAST_SNAPSHOT_AT).await?;
            if last.is_none_or(|last| snapshot.created_at > last) {
                self.values.set_datetime(LAST_SNAPSHOT_AT, snapshot.created_at).await?;
                self.values.set_int(OPS_SINCE_SNAPSHOT, 0).await?;
            }
        }
        Ok(())
    }

    // Bootstrap

    /// Apply the owner's snapshot the accepted header points to, or (without one) replay from the first message
    /// with the floor at `(1, 0)` (no stored floor).
    pub(super) async fn bootstrap_shared(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
    ) -> Result<(), DomainError> {
        self.values.set_json(BOOTSTRAP, &json!({"done": 0, "total": 0})).await?;
        // Before anything is applied the registry is only the owner key anchor from `space_membership`.
        let header = match self.transport.read_header_text(&context.layout).await? {
            Some(text) => self.accepted_header(shared, context, &text, false).await?,
            None => None,
        };
        let mut covers = 0;
        let pointed = header.and_then(|header| header.snapshot.clone().map(|pointer| (header, pointer)));
        if let Some((header, pointer)) = pointed {
            match self.apply_shared_snapshot(shared, context, &header, &pointer).await {
                Err(error) if error.code == INTEGRITY_FAILED || error.code == VALIDATION_FAILED => {
                    let why = reason(&error);
                    tracing::warn!(
                        "Integrity: skipped the shared space snapshot ({}); replaying the Sync channel",
                        why
                    );
                    self.count_skip(pointer.message_id, SyncMessageKind::Snapshot, &why)
                        .await?;
                }
                Err(error) => return Err(error),
                Ok((covered, channel)) => {
                    covers = covered;
                    self.values.set_datetime(LAST_SNAPSHOT_AT, pointer.created_at).await?;
                    let floor = self.floor().await?;
                    self.raise_floor(floor, channel, covers).await?;
                }
            }
        }
        self.values.set_int(OPS_SINCE_SNAPSHOT, 0).await?;
        self.values.set_int(CURSOR, covers).await
    }

    /// Returns `(covers_through_message_id, the channel's epoch at that message)`.
    async fn apply_shared_snapshot(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        header: &SpaceHeader,
        pointer: &SpaceSnapshotPointer,
    ) -> Result<(i64, i64), DomainError> {
        let envelope = self
            .transport
            .download_sync_document(
                &context.layout,
                pointer.message_id,
                Some(self.policy.max_snapshot_document_bytes),
            )
            .await?;
        // Checked before decrypting: an edited or swapped document never gets to cost a decryption.
        if !constant_time_eq(digest(&envelope).as_bytes(), pointer.sha256.as_bytes()) {
            return Err(DomainError::integrity("snapshot_sha256"));
        }
        let opened =
            shared
                .crypto
                .open_signed_json(&context.keyring, SealPurpose::Snapshot, &envelope, aad(context), None)?;
        let registry = shared.registry.registry(&context.space_id).await?;
        if opened.epoch != pointer.epoch
            || !snapshot_signed_by_owner(&registry, header, &opened, &context.space_id, shared.crypto.as_ref())
        {
            return Err(DomainError::integrity("snapshot_signature"));
        }
        // Signed with the rest: the epoch the owner's channel reached at the snapshot's cursor (never above the
        // sealing epoch). A floor raised to the sealing epoch instead could skip a re-key after the cursor.
        let channel = opened
            .payload
            .get(CHANNEL_EPOCH_FIELD)
            .and_then(Value::as_i64)
            .filter(|epoch| (1..=opened.epoch).contains(epoch))
            .ok_or_else(|| DomainError::integrity("snapshot_channel_epoch"))?;
        let snapshot = parse_snapshot(&opened.payload)?;
        if snapshot.vault_id != context.space_id {
            return Err(DomainError::integrity("snapshot"));
        }
        let (states, purged) = self
            .trusted_snapshot(snapshot.states, snapshot.purged, pointer.created_at)
            .await?;
        // No `device` entity in a shared space: the snapshot introduces no device rows.
        self.apply_snapshot_states(states, &purged, None).await?;
        self.applier.apply_attribution(&snapshot.attribution).await?;
        Ok((
            pointer
                .covers_through_message_id
                .min(snapshot.covers_through_message_id),
            channel,
        ))
    }

    // Snapshots (owner devices only)

    /// `false` when postponed (this device is not at the channel's latest key epoch).
    pub(super) async fn create_shared_snapshot(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
    ) -> Result<bool, DomainError> {
        let context = self.latest_shared_context(shared, context).await?;
        // The snapshot says which epoch the channel reached at its cursor (bootstrap raises the floor to it), so it is
        // only taken when that is the keyring's epoch and no key is missing: never ahead of, or behind, a re-key.
        let channel = channel_epoch(self.floor().await?);
        if channel != context.keyring.current_epoch || self.keys_missing().await?.is_some() {
            tracing::info!("Shared space snapshot postponed until this device reaches the latest key epoch");
            return Ok(false);
        }
        let now = self.clock.now();
        let cursor = self.values.get_int(CURSOR, 0).await?;
        let states: Vec<EntityState> = self.snapshots.iter_states().try_collect().await?;
        let purged = self.snapshots.purged().await?;
        let attribution = self.snapshots.attribution().await?;
        let snapshot_id = uuid::Uuid::new_v4().to_string();
        let payload = snapshot_payload(&SnapshotPayloadInput {
            snapshot_id: &snapshot_id,
            device_id: &context.device.device_id,
            vault_id: &context.space_id,
            covers_through_message_id: cursor,
            created_at: now,
            states: &states,
            purged: &purged,
            attribution: &attribution,
        });
        let mut payload = payload;
        payload[CHANNEL_EPOCH_FIELD] = Value::from(channel);
        let envelope = self.seal_signed(shared, &context, SealPurpose::Snapshot, &payload)?;
        self.pace().await;
        let sent_at = self.clock.now();
        let message = self
            .transport
            .post_sync_document(&context.layout, SyncMessageKind::Snapshot, &envelope)
            .await?;
        self.runtime.lock().last_post_at = (self.monotonic)();
        let pointer = SpaceSnapshotPointer {
            message_id: message.message_id,
            covers_through_message_id: cursor,
            created_at: now,
            sha256: digest(&envelope),
            epoch: context.keyring.current_epoch,
        };
        self.pace().await;
        self.publish_space_header(shared, &context, &pointer).await?;
        {
            let mut runtime = self.runtime.lock();
            runtime.last_post_at = (self.monotonic)();
            runtime.caught_up = false;
        }
        self.values.set_datetime(LAST_SNAPSHOT_AT, now).await?;
        self.values.set_int(OPS_SINCE_SNAPSHOT, 0).await?;
        self.values.delete(SNAPSHOT_REQUESTED_AT).await?;
        self.measure_clock(sent_at, &message).await?;
        tracing::info!("Published a shared space snapshot with {} entities", states.len());
        Ok(true)
    }

    /// Sign and pin the space header (owner devices only: only the owner can pin).
    async fn publish_space_header(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        pointer: &SpaceSnapshotPointer,
    ) -> Result<(), DomainError> {
        let space_id = context.space_id.as_str();
        let row = shared
            .spaces
            .get(space_id)
            .await?
            .ok_or_else(|| DomainError::space_not_found(space_id))?;
        let member = member_of(context)?;
        let keys = member.keys();
        let created_at = row.created_at.to_rfc3339_opts(SecondsFormat::Micros, true);
        let mut document = SpaceHeader::unsigned_document(
            space_id,
            &created_at,
            layout_pair(context),
            (member.user_id(), keys.key_version),
            Some(pointer),
        );
        let signature = shared.crypto.sign(&keys, &document_signing_message(&document))?;
        document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
        let text = String::from_utf8(canonical_json(&Value::Object(document)))
            .map_err(|_| DomainError::integrity("space_header"))?;
        self.transport.publish_header_text(&context.layout, &text).await?;
        Ok(())
    }
}

/// A snapshot must be signed by the owner with the key version of the accepted header. Before the snapshot is
/// applied the registry has no owner row, so the key comes from the owner key anchor (`trusted_owner_key`).
fn snapshot_signed_by_owner(
    registry: &Registry,
    header: &SpaceHeader,
    opened: &bento_ports::security::OpenedSigned,
    space_id: &str,
    crypto: &dyn SpaceCryptoPort,
) -> bool {
    if opened.user_id != registry.owner_user_id || opened.key_version != header.owner_key_version {
        return false;
    }
    let Some((version, key)) = registry.trusted_owner_key() else {
        return false;
    };
    if version != opened.key_version {
        return false;
    }
    let message = payload_signing_message(space_id, SealPurpose::Snapshot, opened.epoch, &opened.compressed);
    crypto.verify(key, &message, &opened.signature)
}

/// Error code of a keys message this device accepted (its registry effect and floor are applied) but whose key it
/// could not take from its grant: forged, or sealed to another key. The pull stops before that message (the cursor
/// does not move) until a later grant or personal sync delivers the key (`SPACE_KEYS_MISSING`).
pub const SPACE_KEYS_MISSING_CODE: &str = "space_keys_missing";

pub fn space_keys_missing(space_id: &str, epoch: i64) -> DomainError {
    let mut details = ErrorDetails::new();
    details.insert("space_id".into(), Value::from(space_id));
    details.insert("epoch".into(), Value::from(epoch));
    DomainError::new(
        SPACE_KEYS_MISSING_CODE,
        "This person's grant for a new space key could not be opened; the space owner must repair access",
        details,
    )
}

/// `SPACE_KEYS_MISSING`: the keys message this device stopped at and the key it committed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingKey {
    pub epoch: i64,
    pub message_id: i64,
    pub commitment: Vec<u8>,
}

impl MissingKey {
    fn to_json(&self) -> Value {
        json!({"epoch": self.epoch, "message_id": self.message_id, "commitment": b64url_encode(&self.commitment)})
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            epoch: value.get("epoch")?.as_i64()?,
            message_id: value.get("message_id")?.as_i64()?,
            commitment: b64url_decode(value.get("commitment")?.as_str()?).ok()?,
        })
    }

    fn committed<'a>(&self, space_id: &str, keys: &'a BTreeMap<i64, Vec<u8>>) -> Option<&'a [u8]> {
        committed_key(space_id, self.epoch, &self.commitment, keys)
    }
}

/// Where this device stands in a shared space's Sync channel: the epoch it reached and the keys message it stopped
/// at, if any. Keys messages are only written from a device that is caught up (`SpaceWriter`).
pub async fn channel_position(state: &dyn SyncStateRepositoryPort) -> Result<(i64, Option<MissingKey>), DomainError> {
    let json_of = |text: Option<String>| text.and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let floor_epoch = json_of(state.get_value(EPOCH_FLOOR).await?)
        .and_then(|value| value.get("epoch").and_then(Value::as_i64))
        .unwrap_or(1);
    let missing = json_of(state.get_value(SPACE_KEYS_MISSING).await?).and_then(|value| MissingKey::from_json(&value));
    Ok((floor_epoch, missing))
}

/// What became of this device's key for a keys message's epoch.
enum Recovery {
    /// Found: the keyring with it added (`None` when held already), and the (possibly refreshed) context.
    Key(VaultContext, Option<VaultKeyring>),
    /// Not found, but the owner's next epoch shows the owner's devices lack it too: move on without it.
    Abandoned(VaultContext),
    Missing,
}

/// `keyring` plus `key` at `epoch` (`None` when it holds another key there).
fn with_key(keyring: &VaultKeyring, epoch: i64, key: &[u8]) -> Option<VaultKeyring> {
    let mut keys = keyring.keys.clone();
    match keys.get(&epoch) {
        Some(existing) if existing.as_slice() != key => return None,
        Some(_) => {}
        None => {
            keys.insert(epoch, key.to_vec());
        }
    }
    VaultKeyring::new(keyring.vault_id.clone(), keyring.current_epoch.max(epoch), keys).ok()
}

/// A keys message signed by the owner with the owner's registered key.
fn signed_by_owner(registry: &Registry, message: &SpaceKeysMessage, crypto: &dyn SpaceCryptoPort) -> bool {
    let Some(owner) = registry.member(registry.owner_user_id) else {
        return false;
    };
    message.sender_user_id == registry.owner_user_id
        && message.sender_key_version == owner.key_version
        && verify_document(crypto.verifier(), &owner.sign_pub, &message.document)
}

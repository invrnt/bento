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

use std::sync::Arc;

use async_trait::async_trait;
use chrono::SecondsFormat;
use serde_json::{Value, json};

use bento_domain::errors::{DomainError, ErrorDetails, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{SIG_FIELD, document_signing_message, keys_grant_aad, payload_signing_message};
use bento_domain::space_membership::{MemberKeys, keyring_from_json, merge_keyrings};
use bento_domain::space_rules::{
    KeysEffect, Registry, SpaceHeader, SpaceKeysMessage, SpaceSnapshotPointer, accept_space_header, check_signed,
    validate_keys_message,
};
use bento_domain::spaces::{SpaceEndReason, SpaceKind};
use bento_domain::sync::{SyncBatch, SyncMessageKind, SyncMessageRef};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{
    BOOTSTRAP, CURSOR, LAST_SNAPSHOT_AT, OPS_SINCE_SNAPSHOT, SNAPSHOT_REQUESTED_AT, SPACE_REMOVED,
};
use bento_domain::vault::canonical_json;
use bento_ports::repositories::ClockPort as _;
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::{SpaceMember, SpaceRegistryPort, SpaceRepositoryPort, SpaceSessionPort};
use bento_ports::sync::{
    EntityState, SnapshotSourcePort as _, SyncApplierPort as _, SyncOutboxPort as _, SyncStateRepositoryPort as _,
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
        let (context, merged) = self
            .granted_keyring(shared, context, &keys_message, &effect, me)
            .await?;
        let mut context = context;
        let keyring_changed = merged.is_some();
        if let Some(merged) = merged {
            shared.sessions.update_keyring(space_id, &merged).await?;
            context.keyring = merged;
        }
        shared
            .registry
            .apply_keys_effect(space_id, &effect, message.created_at)
            .await?;
        let floor = self.raise_floor(floor, effect.epoch, message.message_id).await?;
        tracing::info!("Applied shared space key epoch {}", effect.epoch);
        // `space_membership` carries this person's keyring and the owner key anchor: publish it when either moved
        // (an own re-key reaches it through the member keys another device of this person stored).
        let sender_mine_or_owner = effect.sender_user_id == me || registry.is_owner(effect.sender_user_id);
        if keyring_changed || (effect.rekey.is_some() && sender_mine_or_owner) {
            self.membership_changed(shared, space_id).await;
        }
        Ok(Processed::new(context, floor))
    }

    /// This person's keyring after an accepted keys message: `Some(merged)` when the grant added an epoch, `None`
    /// when the keyring already holds it (a replay, or personal sync delivered it first). Also returns the context,
    /// refreshed when the grant needed member keys another device of this person created.
    async fn granted_keyring(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        keys_message: &SpaceKeysMessage,
        effect: &KeysEffect,
        me: i64,
    ) -> Result<(VaultContext, Option<VaultKeyring>), ProcessError> {
        let mut context = context.clone();
        let Some(grant_version) = effect.grantees.get(&me).copied() else {
            // Not granted (this person joined later): the keyring from the invitation must already hold the epoch.
            if context.keyring.keys.contains_key(&effect.epoch) {
                return Ok((context, None));
            }
            return Err(skip("grant"));
        };
        let mut keys = member_of(&context)?.keys();
        if keys.key_version < grant_version {
            context = self.latest_shared_context(shared, &context).await?;
            keys = member_of(&context)?.keys();
            if keys.key_version < grant_version {
                return Err(ProcessError::Fail(space_keys_unreadable(
                    &context.space_id,
                    keys.key_version,
                    grant_version,
                )));
            }
        }
        if keys.key_version > grant_version {
            // Granted to member keys this person has replaced since (a replay): only the keyring held can tell.
            if context.keyring.keys.contains_key(&effect.epoch) {
                return Ok((context, None));
            }
            return Err(skip("grant"));
        }
        let granted = self.open_grant(shared, &context, keys_message, me, &keys)?;
        let merged = merge_keyrings(&context.keyring, &granted).map_err(|_| skip("grant"))?;
        if merged == context.keyring {
            return Ok((context, None));
        }
        Ok((context, Some(merged)))
    }

    fn open_grant(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        keys_message: &SpaceKeysMessage,
        me: i64,
        keys: &MemberKeys,
    ) -> Result<VaultKeyring, ProcessError> {
        let grant = keys_message.grants.get(&me).ok_or_else(|| skip("grant"))?;
        let aad = keys_grant_aad(&context.space_id, keys_message.epoch);
        let plaintext = shared
            .crypto
            .open_for_member(keys, &grant.sealed, &aad)
            .map_err(|_| skip("grant"))?;
        let value: Value = serde_json::from_slice(&plaintext).map_err(|_| skip("grant"))?;
        let keyring = keyring_from_json(&value).map_err(|_| skip("grant"))?;
        if keyring.vault_id != context.space_id || keyring.current_epoch != keys_message.epoch {
            return Err(skip("grant"));
        }
        Ok(keyring)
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
                Ok((covered, snapshot_epoch)) => {
                    covers = covered;
                    self.values.set_datetime(LAST_SNAPSHOT_AT, pointer.created_at).await?;
                    let floor = self.floor().await?;
                    self.raise_floor(floor, snapshot_epoch, covers).await?;
                }
            }
        }
        self.values.set_int(OPS_SINCE_SNAPSHOT, 0).await?;
        self.values.set_int(CURSOR, covers).await
    }

    /// Returns `(covers_through_message_id, sealed epoch)`.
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
            opened.epoch,
        ))
    }

    // Snapshots (owner devices only)

    pub(super) async fn create_shared_snapshot(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
    ) -> Result<(), DomainError> {
        let context = self.latest_shared_context(shared, context).await?;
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
        Ok(())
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

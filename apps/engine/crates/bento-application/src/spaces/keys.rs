//! The writer side of a shared space (architecture `shared-spaces.md` § Membership, § Keys messages): the genesis
//! batch, `member` ops, and keys messages that rotate the space keyring (removals, re-keys, "Reparar acceso").
//!
//! Ops are applied locally first through the signed applier (the device never applies its own posted batch), then
//! recorded in the space's outbox; the engine's normal flush signs and posts them. Keys messages are posted directly
//! and are not applied locally: the engine applies them when it pulls them, like any other device.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_domain::security::VaultKeyring;
use bento_domain::space_crypto::{SIG_FIELD, document_signing_message, keys_grant_aad, rekey_proof_message};
use bento_domain::space_membership::{MemberKeys, keyring_to_json};
use bento_domain::space_rules::{
    KeysGrant, OpRefusal, OpTarget, Registry, Rekey, SpaceKeysMessage, authorize_op, validate_keys_message,
};
use bento_domain::spaces::{SpaceKind, SpaceRole};
use bento_domain::sync::{SyncEntity, SyncMessageKind, SyncOpKind, SyncOperation};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::vault::{canonical_json, isoformat};
use bento_ports::repositories::ClockPort;
use bento_ports::security::{SpaceCryptoPort, VaultCryptoPort};
use bento_ports::spaces::{SpaceContext, SpaceRegistryPort, SpaceSessionPort};
use bento_ports::sync::{HlcSourcePort, SignedApply, SyncApplierPort, SyncOutboxStorePort};
use bento_ports::telegram::VaultTransportPort;

/// Whether this person may emit a purge of an entity created by `creator` (trash expiry, "Vaciar papelera").
pub use bento_domain::space_rules::may_purge as may_emit_purge;

pub const SPACE_OWNER_REQUIRED: &str = "space_owner_required";
pub const SPACE_OWNER_CANNOT_LEAVE: &str = "space_owner_cannot_leave";
pub const SPACE_OWNER_CANNOT_BE_REMOVED: &str = "space_owner_cannot_be_removed";
pub const SPACE_PURGE_NOT_ALLOWED: &str = "space_purge_not_allowed";
pub const SPACE_MEMBER_NOT_FOUND: &str = "space_member_not_found";

fn owner_required() -> DomainError {
    DomainError::simple(SPACE_OWNER_REQUIRED, "Only the space owner can do this")
}

fn refusal_error(op_id: &str, reason: OpRefusal) -> DomainError {
    match reason {
        OpRefusal::OwnerRequired => owner_required(),
        OpRefusal::CreatorRequired => DomainError::simple(
            SPACE_PURGE_NOT_ALLOWED,
            "Only the owner or whoever added it can purge this",
        ),
        other => {
            let mut details = Map::new();
            details.insert("op_id".into(), Value::from(op_id));
            details.insert("reason".into(), Value::from(other.as_str()));
            DomainError::validation_failed("The space refused this change", Some(details))
        }
    }
}

/// The ten safety emojis two members compare (same on both screens).
pub fn safety_emojis(
    crypto: &dyn SpaceCryptoPort,
    space_id: &str,
    my_sign_pub: &[u8],
    other_sign_pub: &[u8],
) -> Result<Vec<String>, DomainError> {
    crypto.safety_emojis(space_id, my_sign_pub, other_sign_pub)
}

/// Dependencies of a [`SpaceWriter`]; `outbox` and `applier` are the space's own.
#[derive(Clone)]
pub struct SpaceWriterDeps {
    pub crypto: Arc<dyn SpaceCryptoPort>,
    /// Keyring rotation (`rotate_keyring`).
    pub vault_crypto: Arc<dyn VaultCryptoPort>,
    pub transport: Arc<dyn VaultTransportPort>,
    pub registry: Arc<dyn SpaceRegistryPort>,
    pub applier: Arc<dyn SyncApplierPort>,
    pub outbox: Arc<dyn SyncOutboxStorePort>,
    pub hlc: Arc<dyn HlcSourcePort>,
    pub clock: Arc<dyn ClockPort>,
    /// Stores this person's new member keys after a re-key.
    pub sessions: Arc<dyn SpaceSessionPort>,
}

/// A keys message this device posted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedKeys {
    /// The rotated keyring (epoch = previous + 1); every member receives it when the engine applies the message.
    pub keyring: VaultKeyring,
    pub message_id: i64,
}

/// Writes genesis/member ops and keys messages of one shared space.
#[derive(Clone)]
pub struct SpaceWriter {
    deps: SpaceWriterDeps,
}

/// This person in a shared space context: `(user_id, member keys)`.
fn signer(context: &SpaceContext) -> Result<(i64, MemberKeys), DomainError> {
    match (&context.member, context.kind) {
        (Some(member), SpaceKind::Shared) => Ok((member.user_id(), member.keys())),
        _ => Err(DomainError::space_not_ready(&context.space_id)),
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

impl SpaceWriter {
    pub fn new(deps: SpaceWriterDeps) -> Self {
        Self { deps }
    }

    pub fn deps(&self) -> &SpaceWriterDeps {
        &self.deps
    }

    async fn op(
        &self,
        context: &SpaceContext,
        entity: SyncEntity,
        entity_id: &str,
        fields: Map<String, Value>,
    ) -> Result<SyncOperation, DomainError> {
        SyncOperation::new(
            uuid::Uuid::new_v4().to_string(),
            self.deps.hlc.next().await?,
            context.device.device_id.clone(),
            entity,
            entity_id,
            SyncOpKind::Upsert,
            fields,
        )
    }

    /// Apply `ops` locally as a batch signed by this person, then queue them in the space's outbox. Fails before
    /// anything is applied when the rules refuse a `member` or `space` op, and fails (after the accepted ops were
    /// applied, recording nothing) when the applier refuses any op.
    pub async fn record_ops(&self, context: &SpaceContext, ops: &[SyncOperation]) -> Result<SignedApply, DomainError> {
        let (user_id, _) = signer(context)?;
        let registry = self.deps.registry.registry(&context.space_id).await?;
        precheck(ops, user_id, &registry)?;
        let batch_id = uuid::Uuid::new_v4().to_string();
        let result = self
            .deps
            .applier
            .apply_signed_batch(&batch_id, 0, ops, user_id, &registry)
            .await?;
        if let Some((op_id, reason)) = result.refused.first() {
            return Err(refusal_error(op_id, *reason));
        }
        for op in ops {
            self.deps.outbox.record(op).await?;
        }
        Ok(result)
    }

    /// The genesis ops of a space this person just created: the `space` row and the owner's `member` row.
    pub async fn genesis_ops(
        &self,
        context: &SpaceContext,
        name: &str,
        color: &str,
        created_at: DateTime<Utc>,
        owner_name: &str,
        owner_username: Option<&str>,
    ) -> Result<Vec<SyncOperation>, DomainError> {
        let (user_id, keys) = signer(context)?;
        let space = self
            .op(
                context,
                SyncEntity::Space,
                &context.space_id,
                object(json!({"name": name, "color": color, "created_at": isoformat(&created_at)})),
            )
            .await?;
        let sign_pub = self.deps.crypto.sign_public_key(&keys)?;
        let box_pub = self.deps.crypto.box_public_key(&keys)?;
        let owner = self
            .op(
                context,
                SyncEntity::Member,
                &user_id.to_string(),
                object(json!({
                    "name": owner_name,
                    "username": owner_username,
                    "role": SpaceRole::Owner.as_str(),
                    "sign_pub": b64url_encode(&sign_pub),
                    "box_pub": b64url_encode(&box_pub),
                    "key_version": keys.key_version,
                    "added_at": isoformat(&created_at),
                })),
            )
            .await?;
        Ok(vec![space, owner])
    }

    /// The owner adds a member (the row that creates them, with their public keys at `key_version`).
    #[allow(clippy::too_many_arguments)]
    pub async fn add_member_op(
        &self,
        context: &SpaceContext,
        user_id: i64,
        name: &str,
        username: Option<&str>,
        sign_pub: &[u8],
        box_pub: &[u8],
        key_version: i64,
        added_at: DateTime<Utc>,
    ) -> Result<SyncOperation, DomainError> {
        let (me, _) = signer(context)?;
        let registry = self.deps.registry.registry(&context.space_id).await?;
        if !registry.is_owner(me) {
            return Err(owner_required());
        }
        self.op(
            context,
            SyncEntity::Member,
            &user_id.to_string(),
            object(json!({
                "name": name,
                "username": username,
                "role": SpaceRole::Member.as_str(),
                "sign_pub": b64url_encode(sign_pub),
                "box_pub": b64url_encode(box_pub),
                "key_version": key_version,
                "added_at": isoformat(&added_at),
            })),
        )
        .await
    }

    /// The owner removes a member (`removed_at`); the keys message with `removed_user_ids` follows.
    pub async fn remove_member_op(
        &self,
        context: &SpaceContext,
        user_id: i64,
        removed_at: DateTime<Utc>,
    ) -> Result<SyncOperation, DomainError> {
        let (me, _) = signer(context)?;
        let registry = self.deps.registry.registry(&context.space_id).await?;
        if !registry.is_owner(me) {
            return Err(owner_required());
        }
        if registry.is_owner(user_id) {
            return Err(DomainError::simple(
                SPACE_OWNER_CANNOT_BE_REMOVED,
                "The space owner cannot be removed",
            ));
        }
        if registry.member(user_id).is_none() {
            return Err(DomainError::simple(SPACE_MEMBER_NOT_FOUND, "Member not found"));
        }
        self.op(
            context,
            SyncEntity::Member,
            &user_id.to_string(),
            object(json!({"removed_at": isoformat(&removed_at)})),
        )
        .await
    }

    /// This person leaves (`left_at` on their own row). The owner cannot leave without deleting the space.
    pub async fn left_op(&self, context: &SpaceContext, left_at: DateTime<Utc>) -> Result<SyncOperation, DomainError> {
        let (me, _) = signer(context)?;
        let registry = self.deps.registry.registry(&context.space_id).await?;
        if registry.is_owner(me) {
            return Err(DomainError::simple(
                SPACE_OWNER_CANNOT_LEAVE,
                "The space owner cannot leave without deleting it",
            ));
        }
        self.op(
            context,
            SyncEntity::Member,
            &me.to_string(),
            object(json!({"left_at": isoformat(&left_at)})),
        )
        .await
    }

    /// Rotate the space keyring and post the signed keys message (removals, optional re-key of this person to
    /// `rekey`). Self-checked with `validate_keys_message` against the current registry before posting. Not applied
    /// locally. When re-keying, the caller must store `rekey` (`SpaceSessionPort::update_member_keys`) before the
    /// next pull: the engine opens this person's grant with their current member keys. [`SpaceWriter::rekey`] does.
    pub async fn write_keys_message(
        &self,
        context: &SpaceContext,
        removed_user_ids: &[i64],
        rekey: Option<&MemberKeys>,
    ) -> Result<PostedKeys, DomainError> {
        let (me, keys) = signer(context)?;
        let space_id = context.space_id.as_str();
        let registry = self.deps.registry.registry(space_id).await?;
        let current_epoch = context.keyring.current_epoch;
        let keyring = self.deps.vault_crypto.rotate_keyring(&context.keyring)?;
        if keyring.current_epoch != current_epoch + 1 || keyring.vault_id != space_id {
            return Err(DomainError::integrity("space_keyring_rotation"));
        }
        let epoch = keyring.current_epoch;

        let rekey = match rekey {
            Some(new_keys) => {
                let sign_pub = self.deps.crypto.sign_public_key(new_keys)?;
                let box_pub = self.deps.crypto.box_public_key(new_keys)?;
                let proof_message = rekey_proof_message(space_id, me, new_keys.key_version, &sign_pub, &box_pub);
                Some(Rekey {
                    key_version: new_keys.key_version,
                    proof: self.deps.crypto.sign(new_keys, &proof_message)?,
                    sign_pub,
                    box_pub,
                })
            }
            None => None,
        };

        let removed: BTreeSet<i64> = removed_user_ids.iter().copied().collect();
        let removed: Vec<i64> = removed.into_iter().collect();
        let plaintext = canonical_json(&keyring_to_json(&keyring));
        let aad = keys_grant_aad(space_id, epoch);
        let mut grants = BTreeMap::new();
        for member in registry
            .active_members()
            .filter(|member| !removed.contains(&member.user_id))
        {
            let (key_version, box_pub) = match (&rekey, member.user_id == me) {
                (Some(rekey), true) => (rekey.key_version, rekey.box_pub.as_slice()),
                _ => (member.key_version, member.box_pub.as_slice()),
            };
            let sealed = self.deps.crypto.seal_for_member(box_pub, &plaintext, &aad)?;
            grants.insert(member.user_id, KeysGrant { key_version, sealed });
        }

        let mut document = SpaceKeysMessage::unsigned_document(
            space_id,
            epoch,
            (me, keys.key_version),
            rekey.as_ref(),
            &removed,
            &grants,
        );
        let signature = self.deps.crypto.sign(&keys, &document_signing_message(&document))?;
        document.insert(SIG_FIELD.into(), Value::from(b64url_encode(&signature)));
        let bytes = canonical_json(&Value::Object(document));

        let message = SpaceKeysMessage::parse(&bytes)?;
        if let Err(reason) =
            validate_keys_message(&message, &registry, current_epoch, false, self.deps.crypto.verifier())
        {
            let mut details = Map::new();
            details.insert("reason".into(), Value::from(reason.as_str()));
            return Err(DomainError::validation_failed(
                "This keys message would be refused",
                Some(details),
            ));
        }
        let posted = self
            .deps
            .transport
            .post_sync_document(&context.layout, SyncMessageKind::Keys, &bytes)
            .await?;
        Ok(PostedKeys {
            keyring,
            message_id: posted.message_id,
        })
    }

    /// Re-key this person (new member keys at the next version) with a new epoch, then store the new keys.
    pub async fn rekey(
        &self,
        context: &SpaceContext,
        removed_user_ids: &[i64],
    ) -> Result<(PostedKeys, MemberKeys), DomainError> {
        let (_, keys) = signer(context)?;
        let new_keys = self.deps.crypto.generate_member_keys(keys.key_version + 1);
        let posted = self
            .write_keys_message(context, removed_user_ids, Some(&new_keys))
            .await?;
        self.deps
            .sessions
            .update_member_keys(&context.space_id, &new_keys)
            .await?;
        Ok((posted, new_keys))
    }
}

/// The authorization table for the `member` and `space` ops of a batch this person is about to sign, so a refused
/// op fails before anything is applied. Rows created earlier in the batch count as existing.
fn precheck(ops: &[SyncOperation], signer: i64, registry: &Registry) -> Result<(), DomainError> {
    let mut created: BTreeSet<i64> = BTreeSet::new();
    for op in ops {
        if op.entity != SyncEntity::Member && op.entity != SyncEntity::Space {
            continue;
        }
        let subject = op.entity_id.parse::<i64>().ok();
        let exists = match (op.entity, subject) {
            (SyncEntity::Member, Some(user_id)) => registry.member(user_id).is_some() || created.contains(&user_id),
            // Whether the `space` row exists does not change who may write it.
            _ => true,
        };
        authorize_op(op, signer, registry, &OpTarget { exists, creator: None })
            .map_err(|reason| refusal_error(&op.op_id, reason))?;
        if let (SyncEntity::Member, Some(user_id)) = (op.entity, subject) {
            created.insert(user_id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use bento_domain::space_membership::keyring_from_json;
    use bento_domain::space_rules::SpaceKeysMessage;
    use bento_domain::sync::SyncMessageKind;

    use super::super::test_support::{
        FakeSpaceCrypto, OWNER_ID, SPACE_ID, grant, member_keys, shared_device, space_keyring,
    };
    use super::*;
    use crate::spaces::test_support::SharedDevice;
    use crate::sync::test_support::{MemoryHlc, MemoryOutbox, MemorySyncTransport, MutableClock, start};

    struct Writer {
        shared: SharedDevice,
        writer: SpaceWriter,
        transport: Arc<MemorySyncTransport>,
        outbox: Arc<MemoryOutbox>,
    }

    async fn writer() -> Writer {
        let shared = shared_device().await;
        let clock = MutableClock::new(start());
        let transport = MemorySyncTransport::new(clock.clone());
        let outbox = MemoryOutbox::new_unclocked();
        let writer = SpaceWriter::new(SpaceWriterDeps {
            crypto: Arc::new(FakeSpaceCrypto),
            vault_crypto: Arc::new(crate::sync::test_support::FakeCrypto::new()),
            transport: transport.clone(),
            registry: shared.registry.clone(),
            applier: shared.registry.clone(),
            outbox: outbox.clone(),
            hlc: Arc::new(MemoryHlc::new("dev_me")),
            clock,
            sessions: shared.sessions.clone(),
        });
        Writer {
            shared,
            writer,
            transport,
            outbox,
        }
    }

    /// A context for `user_id` with `keys` in the shared space (keyring at epoch 1).
    async fn context_for(shared: &SharedDevice, user_id: i64, keys: MemberKeys) -> SpaceContext {
        let mut context = shared
            .sessions
            .require(bento_domain::spaces::PERSONAL_SPACE_ID)
            .await
            .unwrap();
        context.space_id = SPACE_ID.into();
        context.kind = SpaceKind::Shared;
        context.layout.vault_id = SPACE_ID.into();
        context.keyring = space_keyring(&[1]);
        context.member = Some(Arc::new(bento_ports::spaces::LoadedSpaceMember { user_id, keys }));
        context
    }

    async fn owner_with_members(writer: &Writer) -> (SpaceContext, MemberKeys, MemberKeys) {
        let owner_keys = member_keys(1, 0x42);
        let member = member_keys(1, 0x10);
        writer
            .shared
            .registry
            .anchor_owner_keys(SPACE_ID, &super::super::test_support::owner_anchor())
            .await
            .unwrap();
        let context = context_for(&writer.shared, OWNER_ID, owner_keys.clone()).await;
        let mut ops = writer
            .writer
            .genesis_ops(&context, "Familia", "green", start(), "Ana", Some("ana"))
            .await
            .unwrap();
        let crypto = FakeSpaceCrypto;
        ops.push(
            writer
                .writer
                .add_member_op(
                    &context,
                    7,
                    "Carlos",
                    None,
                    &crypto.sign_public_key(&member).unwrap(),
                    &crypto.box_public_key(&member).unwrap(),
                    1,
                    start(),
                )
                .await
                .unwrap(),
        );
        writer.writer.record_ops(&context, &ops).await.unwrap();
        (context, owner_keys, member)
    }

    #[tokio::test]
    async fn genesis_is_applied_locally_then_queued() {
        let writer = writer().await;
        let (_, _, _) = owner_with_members(&writer).await;
        let registry = writer.shared.registry.registry(SPACE_ID).await.unwrap();
        assert_eq!(registry.members.len(), 2);
        assert_eq!(registry.member(OWNER_ID).unwrap().role, SpaceRole::Owner);
        assert_eq!(writer.outbox.recorded().len(), 3);
        assert_eq!(writer.shared.registry.signed_batches.lock().len(), 1);
        let space = writer.outbox.recorded()[0].clone();
        assert_eq!(space.entity, SyncEntity::Space);
        assert_eq!(space.fields["created_at"], json!("2026-03-01T12:00:00+00:00"));
    }

    #[tokio::test]
    async fn members_cannot_write_owner_ops() {
        let writer = writer().await;
        owner_with_members(&writer).await;
        let member = context_for(&writer.shared, 7, member_keys(1, 0x10)).await;
        let refused = writer
            .writer
            .remove_member_op(&member, OWNER_ID, start())
            .await
            .unwrap_err();
        assert_eq!(refused.code, SPACE_OWNER_REQUIRED);
        let owner = context_for(&writer.shared, OWNER_ID, member_keys(1, 0x42)).await;
        assert_eq!(
            writer.writer.left_op(&owner, start()).await.unwrap_err().code,
            SPACE_OWNER_CANNOT_LEAVE
        );

        // A forged op (a member renaming the space) fails before anything is applied or queued.
        let rename = writer
            .writer
            .op(&member, SyncEntity::Space, SPACE_ID, object(json!({"name": "Mine"})))
            .await
            .unwrap();
        let before = writer.outbox.recorded().len();
        assert_eq!(
            writer.writer.record_ops(&member, &[rename]).await.unwrap_err().code,
            SPACE_OWNER_REQUIRED
        );
        assert_eq!(writer.outbox.recorded().len(), before);

        let left = writer.writer.left_op(&member, start()).await.unwrap();
        writer.writer.record_ops(&member, &[left]).await.unwrap();
        assert!(
            writer
                .shared
                .registry
                .member(SPACE_ID, 7)
                .await
                .unwrap()
                .unwrap()
                .left_at
                .is_some()
        );
    }

    #[tokio::test]
    async fn keys_messages_validate_and_open_for_each_member() {
        let writer = writer().await;
        let (context, owner_keys, member) = owner_with_members(&writer).await;
        let crypto = FakeSpaceCrypto;
        let registry = writer.shared.registry.registry(SPACE_ID).await.unwrap();

        let posted = writer.writer.write_keys_message(&context, &[], None).await.unwrap();
        assert_eq!(posted.keyring.current_epoch, 2);
        let (kind, bytes) = writer.transport.posted().last().cloned().unwrap();
        assert_eq!(kind, SyncMessageKind::Keys);
        let message = SpaceKeysMessage::parse(&bytes).unwrap();
        validate_keys_message(&message, &registry, 1, false, &crypto).unwrap();
        for (user_id, keys) in [(OWNER_ID, &owner_keys), (7, &member)] {
            let grant = &message.grants[&user_id];
            let opened = crypto
                .open_for_member(keys, &grant.sealed, &keys_grant_aad(SPACE_ID, 2))
                .unwrap();
            let keyring = keyring_from_json(&serde_json::from_slice(&opened).unwrap()).unwrap();
            assert_eq!(keyring, posted.keyring);
        }

        // Removing the member: no grant for them.
        let removal = writer.writer.write_keys_message(&context, &[7, 7], None).await.unwrap();
        let (_, bytes) = writer.transport.posted().last().cloned().unwrap();
        let message = SpaceKeysMessage::parse(&bytes).unwrap();
        assert_eq!(message.removed_user_ids, vec![7]);
        assert_eq!(message.grants.keys().copied().collect::<Vec<_>>(), vec![OWNER_ID]);
        validate_keys_message(&message, &registry, 1, false, &crypto).unwrap();
        assert_eq!(removal.keyring.current_epoch, 2);

        // A member cannot remove anyone: the self-check refuses before posting.
        let member_context = context_for(&writer.shared, 7, member.clone()).await;
        let posts = writer.transport.posted().len();
        let refused = writer
            .writer
            .write_keys_message(&member_context, &[OWNER_ID], Some(&member_keys(2, 0x20)))
            .await
            .unwrap_err();
        assert_eq!(refused.details["reason"], json!("removal"));
        assert_eq!(writer.transport.posted().len(), posts);
    }

    #[tokio::test]
    async fn rekey_seals_the_own_grant_to_the_new_keys() {
        let writer = writer().await;
        let (_, _, member) = owner_with_members(&writer).await;
        let crypto = FakeSpaceCrypto;
        let user_id = writer.shared.user_id().await;
        // Mount the space as member 7 so the new keys can be stored (the fake account's user id stands for 7).
        writer
            .shared
            .sessions
            .install(&grant(user_id, member.clone(), space_keyring(&[1])))
            .await
            .unwrap();
        let context = context_for(&writer.shared, 7, member.clone()).await;
        let registry = writer.shared.registry.registry(SPACE_ID).await.unwrap();

        let (posted, new_keys) = writer.writer.rekey(&context, &[]).await.unwrap();
        assert_eq!(new_keys.key_version, 2);
        let (_, bytes) = writer.transport.posted().last().cloned().unwrap();
        let message = SpaceKeysMessage::parse(&bytes).unwrap();
        let effect = validate_keys_message(&message, &registry, 1, false, &crypto).unwrap();
        assert_eq!(effect.grantees[&7], 2);
        let own = &message.grants[&7];
        assert!(
            crypto
                .open_for_member(&member, &own.sealed, &keys_grant_aad(SPACE_ID, 2))
                .is_err()
        );
        let opened = crypto
            .open_for_member(&new_keys, &own.sealed, &keys_grant_aad(SPACE_ID, 2))
            .unwrap();
        assert_eq!(
            keyring_from_json(&serde_json::from_slice(&opened).unwrap()).unwrap(),
            posted.keyring
        );
        let stored = writer.shared.sessions.require(SPACE_ID).await.unwrap();
        assert_eq!(stored.member.unwrap().keys(), new_keys);
    }

    #[test]
    fn safety_emojis_are_symmetric_and_purges_follow_the_rules() {
        let crypto = FakeSpaceCrypto;
        let a = safety_emojis(&crypto, SPACE_ID, &[1; 32], &[2; 32]).unwrap();
        let b = safety_emojis(&crypto, SPACE_ID, &[2; 32], &[1; 32]).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 10);
        let registry = Registry {
            space_id: SPACE_ID.into(),
            owner_user_id: OWNER_ID,
            ..Registry::default()
        };
        assert!(may_emit_purge(&registry, OWNER_ID, Some(7)));
        assert!(may_emit_purge(&registry, 7, Some(7)));
        assert!(!may_emit_purge(&registry, 7, Some(8)));
        assert!(!may_emit_purge(&registry, 7, None));
    }
}

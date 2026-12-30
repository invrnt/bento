//! Who may write what in a shared space (architecture `shared-spaces.md` § Who may write what, § Keys messages,
//! § Space header, § Snapshots). Pure functions over the member registry as it stands at one Sync message.
//!
//! The Sync channel's message order is the order of authority: callers evaluate each message against the registry
//! left by every message before it, then apply its effects before evaluating the next one.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

use crate::errors::DomainError;
use crate::space_crypto::{
    BOX_PUBLIC_KEY_BYTES, KEY_COMMITMENT_BYTES, SIGN_PUBLIC_KEY_BYTES, SignatureVerifier, key_commitment,
    rekey_proof_message, verify_document,
};
use crate::spaces::SpaceRole;
use crate::str_enum;
use crate::sync::{SyncEntity, SyncOpKind, SyncOperation};
use crate::sync_codec::{b64url_decode, b64url_encode};

pub const KEYS_DOCUMENT_KIND: &str = "space-keys";
pub const HEADER_DOCUMENT_KIND: &str = "space-header";
pub const DOCUMENT_VERSION: i64 = 1;

/// Attribution columns of `folders`, `assets` and `albums` (local; never taken from op fields).
pub const ADDED_BY_COLUMN: &str = "added_by_user_id";
pub const DELETED_BY_COLUMN: &str = "deleted_by_user_id";

// Registry ---------------------------------------------------------------------------------------------------

/// A `space_members` row (the synced `member` entity plus local columns).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberRecord {
    pub space_id: String,
    pub user_id: i64,
    pub name: String,
    pub username: Option<String>,
    pub role: SpaceRole,
    pub sign_pub: Vec<u8>,
    pub box_pub: Vec<u8>,
    pub key_version: i64,
    pub added_at: DateTime<Utc>,
    pub removed_at: Option<DateTime<Utc>>,
    pub left_at: Option<DateTime<Utc>>,
    /// Local: the safety-emoji fingerprint this device verified, if any.
    pub verified_fingerprint: Option<String>,
}

impl MemberRecord {
    pub fn entry(&self) -> MemberEntry {
        MemberEntry {
            user_id: self.user_id,
            role: self.role,
            sign_pub: self.sign_pub.clone(),
            box_pub: self.box_pub.clone(),
            key_version: self.key_version,
            removed: self.removed_at.is_some(),
            left: self.left_at.is_some(),
        }
    }
}

/// One `member` row as the authorization rules see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberEntry {
    pub user_id: i64,
    pub role: SpaceRole,
    pub sign_pub: Vec<u8>,
    pub box_pub: Vec<u8>,
    pub key_version: i64,
    pub removed: bool,
    pub left: bool,
}

impl MemberEntry {
    /// Neither removed nor left.
    pub fn is_active(&self) -> bool {
        !self.removed && !self.left
    }
}

/// The member registry of one space at one Sync message, plus the owner keys this person trusts
/// (`space_membership.owner.keys`): the anchor that lets a replay check the genesis batch and owner re-keys.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Registry {
    pub space_id: String,
    pub owner_user_id: i64,
    pub members: BTreeMap<i64, MemberEntry>,
    /// Owner signing keys by key version.
    pub owner_keys: BTreeMap<i64, Vec<u8>>,
}

impl Registry {
    pub fn member(&self, user_id: i64) -> Option<&MemberEntry> {
        self.members.get(&user_id)
    }

    pub fn is_owner(&self, user_id: i64) -> bool {
        user_id == self.owner_user_id
    }

    pub fn active_members(&self) -> impl Iterator<Item = &MemberEntry> {
        self.members.values().filter(|member| member.is_active())
    }

    /// The owner key version a reader trusts: the owner's row once it exists, else the highest anchored one.
    pub fn trusted_owner_key(&self) -> Option<(i64, &[u8])> {
        if let Some(owner) = self.member(self.owner_user_id) {
            return Some((owner.key_version, owner.sign_pub.as_slice()));
        }
        self.owner_keys
            .iter()
            .next_back()
            .map(|(version, key)| (*version, key.as_slice()))
    }
}

str_enum! {
    /// Why a whole signed batch (or snapshot) is skipped (`skipped_messages` reasons).
    pub enum BatchRefusal {
        Signature = "signature",
        MemberUnknown = "member_unknown",
        MemberRemoved = "member_removed",
        KeyVersion = "key_version",
    }
}

/// The signing key a batch signed by `(user_id, key_version)` must verify with.
///
/// Before the genesis batch created the owner's row, only the owner signs, at key version 1, with the anchored key.
pub fn signer_key(registry: &Registry, user_id: i64, key_version: i64) -> Result<Vec<u8>, BatchRefusal> {
    match registry.member(user_id) {
        Some(member) => {
            if !member.is_active() {
                return Err(BatchRefusal::MemberRemoved);
            }
            if member.key_version != key_version {
                return Err(BatchRefusal::KeyVersion);
            }
            Ok(member.sign_pub.clone())
        }
        None if registry.is_owner(user_id) => {
            if key_version != 1 {
                return Err(BatchRefusal::KeyVersion);
            }
            registry.owner_keys.get(&1).cloned().ok_or(BatchRefusal::MemberUnknown)
        }
        None => Err(BatchRefusal::MemberUnknown),
    }
}

/// `signer_key`, then the signature over `message`.
pub fn check_signed(
    registry: &Registry,
    user_id: i64,
    key_version: i64,
    message: &[u8],
    signature: &[u8],
    verifier: &dyn SignatureVerifier,
) -> Result<(), BatchRefusal> {
    let key = signer_key(registry, user_id, key_version)?;
    if verifier.verify(&key, message, signature) {
        Ok(())
    } else {
        Err(BatchRefusal::Signature)
    }
}

/// Owner key chain during a replay: a re-key must lead to a version already anchored with the same key, or to the
/// next version after the highest anchored one.
pub fn accept_owner_key(anchored: &BTreeMap<i64, Vec<u8>>, key_version: i64, sign_pub: &[u8]) -> bool {
    if let Some(known) = anchored.get(&key_version) {
        return known.as_slice() == sign_pub;
    }
    let highest = anchored.keys().next_back().copied().unwrap_or(0);
    key_version == highest + 1
}

// Ops --------------------------------------------------------------------------------------------------------

str_enum! {
    /// Why one op of an accepted batch is skipped (`skipped_ops`).
    pub enum OpRefusal {
        OwnerRequired = "owner_required",
        SelfRequired = "self_required",
        CreatorRequired = "creator_required",
        Immutable = "immutable",
        OwnerProtected = "owner_protected",
        WrongSpace = "wrong_space",
        Invalid = "invalid",
    }
}

/// What the receiver knows about an op's target when it checks it (read inside the apply transaction, so earlier
/// ops of the same batch count).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpTarget {
    /// For `member` and `space` ops: the row already exists locally.
    pub exists: bool,
    /// For purges: whoever created the entity, or the asset/album it belongs to; `None` when unknown.
    pub creator: Option<i64>,
    /// For upserts that would rewrite what an existing asset is: whoever created that asset (`Some(None)` when
    /// unknown). `None` when the op rewrites nothing. Set for a `blob` or `thumbnail` op on an existing row (its
    /// parts, hash and key epoch are where the content is, and its `asset_id` decides who may purge it), for a new
    /// `original` blob of an asset (readers take the newest one), and for an `asset` op that changes one of
    /// [`ASSET_CONTENT_FIELDS`]. A row that moves from the asset of one person to that of another, or to one the
    /// receiver does not have, has no single creator: only the owner may do it.
    pub rewrites_content_of: Option<Option<i64>>,
}

/// `asset` fields that say what its content is, fixed by whoever added it. Every other field (name, folder, trash,
/// favorite, dates, rotation, versions...) may be edited by any member.
pub const ASSET_CONTENT_FIELDS: [&str; 6] = [
    "sha256",
    "size_bytes",
    "mime_type",
    "kind",
    "original_filename",
    "motion_video_bytes",
];

const MEMBER_KEY_FIELDS: [&str; 3] = ["sign_pub", "box_pub", "key_version"];

fn field_str<'a>(op: &'a SyncOperation, field: &str) -> Option<&'a str> {
    op.fields.get(field).and_then(Value::as_str)
}

fn sets_non_null(op: &SyncOperation, field: &str) -> bool {
    op.fields.get(field).is_some_and(|value| !value.is_null())
}

fn member_op(op: &SyncOperation, signer: i64, registry: &Registry, target: &OpTarget) -> Result<(), OpRefusal> {
    let Ok(subject) = op.entity_id.parse::<i64>() else {
        return Err(OpRefusal::Invalid);
    };
    // `+7` and `007` are the row of 7 under other clocks.
    if op.entity_id != subject.to_string() {
        return Err(OpRefusal::Invalid);
    }
    if op.kind == SyncOpKind::Purge {
        // Member rows are never purged: a removal is `removed_at` plus a keys message.
        return Err(OpRefusal::Immutable);
    }
    let owner = registry.owner_user_id;
    let is_owner = signer == owner;
    if !target.exists {
        if !is_owner {
            return Err(OpRefusal::OwnerRequired);
        }
        let expected_role = if subject == owner {
            SpaceRole::Owner
        } else {
            SpaceRole::Member
        };
        if field_str(op, "role") != Some(expected_role.as_str()) {
            return Err(OpRefusal::Invalid);
        }
        if MEMBER_KEY_FIELDS.iter().any(|field| !op.fields.contains_key(*field)) {
            return Err(OpRefusal::Invalid);
        }
        if sets_non_null(op, "left_at") || (subject == owner && sets_non_null(op, "removed_at")) {
            return Err(OpRefusal::OwnerProtected);
        }
        return Ok(());
    }
    for field in op.fields.keys() {
        match field.as_str() {
            "sign_pub" | "box_pub" | "key_version" => return Err(OpRefusal::Immutable),
            "role" => {
                if !is_owner {
                    return Err(OpRefusal::OwnerRequired);
                }
                let expected = if subject == owner {
                    SpaceRole::Owner
                } else {
                    SpaceRole::Member
                };
                if field_str(op, "role") != Some(expected.as_str()) {
                    return Err(OpRefusal::OwnerProtected);
                }
            }
            "removed_at" | "added_at" => {
                if !is_owner {
                    return Err(OpRefusal::OwnerRequired);
                }
                if subject == owner && field == "removed_at" && sets_non_null(op, field) {
                    return Err(OpRefusal::OwnerProtected);
                }
            }
            "name" | "username" => {
                if signer != subject && !is_owner {
                    return Err(OpRefusal::SelfRequired);
                }
            }
            "left_at" => {
                if signer != subject {
                    return Err(OpRefusal::SelfRequired);
                }
                if subject == owner {
                    // The owner cannot leave without deleting the space.
                    return Err(OpRefusal::OwnerProtected);
                }
            }
            // Fields this release does not know were already dropped by the decoder.
            _ => {}
        }
    }
    Ok(())
}

/// The authorization table for one op of a batch accepted from `signer` (an active member).
pub fn authorize_op(op: &SyncOperation, signer: i64, registry: &Registry, target: &OpTarget) -> Result<(), OpRefusal> {
    let is_owner = registry.is_owner(signer);
    match op.entity {
        SyncEntity::Device | SyncEntity::SpaceMembership | SyncEntity::SpaceInvite | SyncEntity::Person => {
            Err(OpRefusal::WrongSpace)
        }
        SyncEntity::Member => member_op(op, signer, registry, target),
        SyncEntity::Space => {
            if op.entity_id != registry.space_id {
                return Err(OpRefusal::WrongSpace);
            }
            if op.kind == SyncOpKind::Purge {
                return Err(OpRefusal::Immutable);
            }
            if is_owner {
                Ok(())
            } else {
                Err(OpRefusal::OwnerRequired)
            }
        }
        // Thumbnail packs are derived data any member's device builds and compacts.
        SyncEntity::ThumbnailPack => Ok(()),
        SyncEntity::Folder
        | SyncEntity::Asset
        | SyncEntity::Album
        | SyncEntity::AlbumItem
        | SyncEntity::AssetSource
        | SyncEntity::Blob
        | SyncEntity::Thumbnail
        | SyncEntity::AssetIndex => {
            if let Some(content_creator) = target.rewrites_content_of
                && op.kind == SyncOpKind::Upsert
                && !is_owner
                && content_creator != Some(signer)
            {
                return Err(OpRefusal::Immutable);
            }
            if op.kind == SyncOpKind::Upsert || is_owner || target.creator == Some(signer) {
                Ok(())
            } else {
                Err(OpRefusal::CreatorRequired)
            }
        }
    }
}

/// Whether this person may purge an entity whose creator (or its asset's/album's creator) is `creator`: the same
/// line devices follow before they emit a purge (trash expiry, "Vaciar papelera").
pub fn may_purge(registry: &Registry, user_id: i64, creator: Option<i64>) -> bool {
    registry.is_owner(user_id) || creator == Some(user_id)
}

/// Entities that carry attribution columns.
pub fn is_attributed(entity: SyncEntity) -> bool {
    matches!(entity, SyncEntity::Folder | SyncEntity::Asset | SyncEntity::Album)
}

/// Attribution an applied upsert leaves (derived, never read from op fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Attribution {
    /// Set when the upsert created the row.
    pub added_by: Option<i64>,
    /// `Some(Some(signer))` when the op set `deleted_at`, `Some(None)` when it restored (cleared it).
    pub deleted_by: Option<Option<i64>>,
}

/// `created`: the op created the row; `deleted_at_applied`: its `deleted_at` won LWW and was written.
pub fn attribution(op: &SyncOperation, signer: i64, created: bool, deleted_at_applied: bool) -> Attribution {
    if !is_attributed(op.entity) || op.kind != SyncOpKind::Upsert {
        return Attribution::default();
    }
    let deleted_by = if deleted_at_applied && op.fields.contains_key("deleted_at") {
        Some(sets_non_null(op, "deleted_at").then_some(signer))
    } else {
        None
    };
    Attribution {
        added_by: created.then_some(signer),
        deleted_by,
    }
}

// Keys messages ----------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rekey {
    pub key_version: i64,
    pub sign_pub: Vec<u8>,
    pub box_pub: Vec<u8>,
    pub proof: Vec<u8>,
}

/// The owner gives an active member who lost their member keys the ones that person's device introduced again. Only an
/// owner-signed keys message can carry it, so nobody else replaces anyone's keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readmission {
    pub user_id: i64,
    /// The version these keys get: the member's current one plus one.
    pub key_version: i64,
    pub sign_pub: Vec<u8>,
    pub box_pub: Vec<u8>,
}

/// The field of a keys message with its [`Readmission`]; absent in every other keys message.
pub const READMIT_FIELD: &str = "readmit";

impl Readmission {
    pub fn to_json(&self) -> Value {
        json!({
            "user_id": self.user_id,
            "key_version": self.key_version,
            "sign_pub": b64url_encode(&self.sign_pub),
            "box_pub": b64url_encode(&self.box_pub),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeysGrant {
    pub key_version: i64,
    /// `seal_for_device(box_pub, keyring_json, keys_grant_aad(space_id, epoch))`.
    pub sealed: Vec<u8>,
}

/// A `space-keys` document (`.bkeys` in a shared space's Sync channel).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceKeysMessage {
    pub space_id: String,
    pub epoch: i64,
    pub sender_user_id: i64,
    pub sender_key_version: i64,
    pub rekey: Option<Rekey>,
    pub readmission: Option<Readmission>,
    pub removed_user_ids: Vec<i64>,
    pub grants: BTreeMap<i64, KeysGrant>,
    /// `key_commitment(space_id, epoch, key)` of the key this message introduces (every grant must open to it).
    pub commitment: Vec<u8>,
    /// The whole document as received (its `sig` covers everything else).
    pub document: Map<String, Value>,
}

fn keys_invalid() -> DomainError {
    DomainError::validation_failed("Invalid space keys message", None)
}

fn int_of(value: Option<&Value>) -> Result<i64, DomainError> {
    value.and_then(Value::as_i64).ok_or_else(keys_invalid)
}

fn bytes_of(value: Option<&Value>) -> Result<Vec<u8>, DomainError> {
    value
        .and_then(Value::as_str)
        .ok_or_else(keys_invalid)
        .and_then(|text| b64url_decode(text).map_err(|_| keys_invalid()))
}

impl SpaceKeysMessage {
    /// Parse a `.bkeys` document of a shared space. Fails with `ValidationFailedError` when it is not one.
    pub fn parse(document: &[u8]) -> Result<Self, DomainError> {
        let value: Value = serde_json::from_slice(document).map_err(|_| keys_invalid())?;
        let document = value.as_object().cloned().ok_or_else(keys_invalid)?;
        if document.get("bento").and_then(Value::as_str) != Some(KEYS_DOCUMENT_KIND)
            || document.get("v").and_then(Value::as_i64) != Some(DOCUMENT_VERSION)
        {
            return Err(keys_invalid());
        }
        let space_id = document
            .get("space_id")
            .and_then(Value::as_str)
            .ok_or_else(keys_invalid)?
            .to_string();
        let epoch = int_of(document.get("epoch"))?;
        let sender = document
            .get("sender")
            .and_then(Value::as_object)
            .ok_or_else(keys_invalid)?;
        let sender_user_id = int_of(sender.get("user_id"))?;
        let sender_key_version = int_of(sender.get("key_version"))?;
        let rekey = match document.get("rekey") {
            None | Some(Value::Null) => None,
            Some(Value::Object(rekey)) => Some(Rekey {
                key_version: int_of(rekey.get("key_version"))?,
                sign_pub: bytes_of(rekey.get("sign_pub"))?,
                box_pub: bytes_of(rekey.get("box_pub"))?,
                proof: bytes_of(rekey.get("proof"))?,
            }),
            Some(_) => return Err(keys_invalid()),
        };
        let readmission = match document.get(READMIT_FIELD) {
            None | Some(Value::Null) => None,
            Some(Value::Object(readmit)) => Some(Readmission {
                user_id: int_of(readmit.get("user_id"))?,
                key_version: int_of(readmit.get("key_version"))?,
                sign_pub: bytes_of(readmit.get("sign_pub"))?,
                box_pub: bytes_of(readmit.get("box_pub"))?,
            }),
            Some(_) => return Err(keys_invalid()),
        };
        let removed_user_ids = match document.get("removed_user_ids") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_i64().ok_or_else(keys_invalid))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(keys_invalid()),
        };
        let grants_value = document
            .get("grants")
            .and_then(Value::as_object)
            .ok_or_else(keys_invalid)?;
        let mut grants = BTreeMap::new();
        for (user_id, grant) in grants_value {
            let user_id: i64 = user_id.parse().map_err(|_| keys_invalid())?;
            let grant = grant.as_object().ok_or_else(keys_invalid)?;
            grants.insert(
                user_id,
                KeysGrant {
                    key_version: int_of(grant.get("key_version"))?,
                    sealed: bytes_of(grant.get("sealed"))?,
                },
            );
        }
        let commitment = bytes_of(document.get("commitment"))?;
        if epoch < 1 || sender_user_id <= 0 || sender_key_version < 1 || commitment.len() != KEY_COMMITMENT_BYTES {
            return Err(keys_invalid());
        }
        Ok(Self {
            space_id,
            epoch,
            sender_user_id,
            sender_key_version,
            rekey,
            readmission,
            removed_user_ids,
            grants,
            commitment,
            document,
        })
    }

    /// The unsigned document a writer signs (then adds `sig`). `commitment` is `key_commitment` of the new key. A
    /// [`Readmission`] goes in [`READMIT_FIELD`] before signing.
    pub fn unsigned_document(
        space_id: &str,
        epoch: i64,
        sender: (i64, i64),
        rekey: Option<&Rekey>,
        removed_user_ids: &[i64],
        grants: &BTreeMap<i64, KeysGrant>,
        commitment: &[u8],
    ) -> Map<String, Value> {
        let rekey = rekey.map_or(Value::Null, |rekey| {
            json!({
                "key_version": rekey.key_version,
                "sign_pub": b64url_encode(&rekey.sign_pub),
                "box_pub": b64url_encode(&rekey.box_pub),
                "proof": b64url_encode(&rekey.proof),
            })
        });
        let grants: Map<String, Value> = grants
            .iter()
            .map(|(user_id, grant)| {
                (
                    user_id.to_string(),
                    json!({"key_version": grant.key_version, "sealed": b64url_encode(&grant.sealed)}),
                )
            })
            .collect();
        json!({
            "bento": KEYS_DOCUMENT_KIND,
            "v": DOCUMENT_VERSION,
            "space_id": space_id,
            "epoch": epoch,
            "sender": {"user_id": sender.0, "key_version": sender.1},
            "rekey": rekey,
            "removed_user_ids": removed_user_ids,
            "grants": grants,
            "commitment": b64url_encode(commitment),
        })
        .as_object()
        .cloned()
        .expect("object")
    }
}

str_enum! {
    /// Why a keys message is skipped.
    pub enum KeysRefusal {
        Edited = "edited",
        Space = "space",
        Epoch = "epoch",
        Sender = "sender",
        Signature = "signature",
        Removal = "removal",
        Rekey = "rekey",
        Readmission = "readmission",
        Grants = "grants",
    }
}

/// What applying an accepted keys message changes in the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeysEffect {
    pub epoch: i64,
    pub sender_user_id: i64,
    /// The sender's new keys.
    pub rekey: Option<Rekey>,
    /// Another member's new keys (owner only).
    pub readmission: Option<Readmission>,
    pub removed_user_ids: Vec<i64>,
    /// Members active after the removals, with the key version their grant is for.
    pub grantees: BTreeMap<i64, i64>,
}

/// The validity rules of a keys message against the registry before it, at `current_epoch`.
pub fn validate_keys_message(
    message: &SpaceKeysMessage,
    registry: &Registry,
    current_epoch: i64,
    edited: bool,
    verifier: &dyn SignatureVerifier,
) -> Result<KeysEffect, KeysRefusal> {
    if edited {
        return Err(KeysRefusal::Edited);
    }
    if message.space_id != registry.space_id {
        return Err(KeysRefusal::Space);
    }
    if message.epoch != current_epoch + 1 {
        return Err(KeysRefusal::Epoch);
    }
    let sender = message.sender_user_id;
    let Some(member) = registry.member(sender).filter(|member| member.is_active()) else {
        return Err(KeysRefusal::Sender);
    };
    if member.key_version != message.sender_key_version {
        return Err(KeysRefusal::Sender);
    }
    if !verify_document(verifier, &member.sign_pub, &message.document) {
        return Err(KeysRefusal::Signature);
    }
    let is_owner = registry.is_owner(sender);
    let removed: BTreeSet<i64> = message.removed_user_ids.iter().copied().collect();
    if removed.len() != message.removed_user_ids.len() {
        return Err(KeysRefusal::Removal);
    }
    if !removed.is_empty() {
        if !is_owner || removed.contains(&registry.owner_user_id) {
            return Err(KeysRefusal::Removal);
        }
        if removed.iter().any(|user_id| registry.member(*user_id).is_none()) {
            return Err(KeysRefusal::Removal);
        }
    }
    match &message.rekey {
        None if !is_owner => return Err(KeysRefusal::Rekey),
        None => {}
        Some(rekey) => {
            if rekey.key_version != member.key_version + 1
                || rekey.sign_pub.len() != SIGN_PUBLIC_KEY_BYTES
                || rekey.box_pub.len() != BOX_PUBLIC_KEY_BYTES
            {
                return Err(KeysRefusal::Rekey);
            }
            let proof = rekey_proof_message(
                &registry.space_id,
                sender,
                rekey.key_version,
                &rekey.sign_pub,
                &rekey.box_pub,
            );
            if !verifier.verify(&rekey.sign_pub, &proof, &rekey.proof) {
                return Err(KeysRefusal::Rekey);
            }
            if is_owner && !accept_owner_key(&registry.owner_keys, rekey.key_version, &rekey.sign_pub) {
                return Err(KeysRefusal::Rekey);
            }
        }
    }
    if let Some(readmission) = &message.readmission {
        // Someone who left or was removed does not come back this way: they are not active.
        let valid = is_owner
            && readmission.user_id != registry.owner_user_id
            && !removed.contains(&readmission.user_id)
            && registry
                .member(readmission.user_id)
                .is_some_and(|member| member.is_active() && readmission.key_version == member.key_version + 1)
            && readmission.sign_pub.len() == SIGN_PUBLIC_KEY_BYTES
            && readmission.box_pub.len() == BOX_PUBLIC_KEY_BYTES;
        if !valid {
            return Err(KeysRefusal::Readmission);
        }
    }
    let grantees: BTreeMap<i64, i64> = registry
        .active_members()
        .filter(|entry| !removed.contains(&entry.user_id))
        .map(|entry| {
            let version = match (&message.rekey, &message.readmission) {
                (Some(rekey), _) if entry.user_id == sender => rekey.key_version,
                (_, Some(readmission)) if entry.user_id == readmission.user_id => readmission.key_version,
                _ => entry.key_version,
            };
            (entry.user_id, version)
        })
        .collect();
    let granted: BTreeMap<i64, i64> = message
        .grants
        .iter()
        .map(|(user_id, grant)| (*user_id, grant.key_version))
        .collect();
    // The owner may grant more people than this registry knows: a member admitted by a batch that peers have not
    // applied (it fell below the floor and is sent again after the owner's repair). Never someone removed here.
    let covered = if is_owner {
        grantees
            .iter()
            .all(|(user_id, version)| granted.get(user_id) == Some(version))
            && removed.iter().all(|user_id| !granted.contains_key(user_id))
    } else {
        granted == grantees
    };
    if !covered || message.grants.values().any(|grant| grant.sealed.is_empty()) {
        return Err(KeysRefusal::Grants);
    }
    Ok(KeysEffect {
        epoch: message.epoch,
        sender_user_id: sender,
        rekey: message.rekey.clone(),
        readmission: message.readmission.clone(),
        removed_user_ids: message.removed_user_ids.clone(),
        grantees,
    })
}

/// The key for `epoch` in `keys` when it is the one a keys message committed to (`commitment`), else `None`. Only
/// this key is taken from a grant: the other epochs of a granted keyring are vouched for by nobody.
pub fn committed_key<'a>(
    space_id: &str,
    epoch: i64,
    commitment: &[u8],
    keys: &'a BTreeMap<i64, Vec<u8>>,
) -> Option<&'a [u8]> {
    let key = keys.get(&epoch)?;
    (key_commitment(space_id, epoch, key) == commitment).then_some(key.as_slice())
}

/// The registry after an accepted keys message (the sender's new keys, a readmitted member's, the removals).
pub fn apply_keys_effect(registry: &mut Registry, effect: &KeysEffect) {
    if let Some(rekey) = &effect.rekey {
        if let Some(member) = registry.members.get_mut(&effect.sender_user_id) {
            member.key_version = rekey.key_version;
            member.sign_pub = rekey.sign_pub.clone();
            member.box_pub = rekey.box_pub.clone();
        }
        if effect.sender_user_id == registry.owner_user_id {
            registry.owner_keys.insert(rekey.key_version, rekey.sign_pub.clone());
        }
    }
    if let Some(readmission) = &effect.readmission
        && let Some(member) = registry.members.get_mut(&readmission.user_id)
    {
        member.key_version = readmission.key_version;
        member.sign_pub = readmission.sign_pub.clone();
        member.box_pub = readmission.box_pub.clone();
    }
    for user_id in &effect.removed_user_ids {
        if let Some(member) = registry.members.get_mut(user_id) {
            member.removed = true;
        }
    }
}

// Space header -----------------------------------------------------------------------------------------------

/// Where the owner's latest snapshot is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceSnapshotPointer {
    pub message_id: i64,
    pub covers_through_message_id: i64,
    pub created_at: DateTime<Utc>,
    pub sha256: String,
    pub epoch: i64,
}

/// The pinned `space-header` of a shared space's Sync channel. Signed by the owner; holds no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceHeader {
    pub space_id: String,
    pub created_at: String,
    pub files_channel_id: i64,
    pub sync_channel_id: i64,
    pub owner_user_id: i64,
    pub owner_key_version: i64,
    pub snapshot: Option<SpaceSnapshotPointer>,
    pub document: Map<String, Value>,
}

fn header_invalid() -> DomainError {
    DomainError::validation_failed("Invalid space header", None)
}

impl SpaceHeader {
    pub fn parse(text: &str) -> Result<Self, DomainError> {
        let value: Value = serde_json::from_str(text).map_err(|_| header_invalid())?;
        let document = value.as_object().cloned().ok_or_else(header_invalid)?;
        if document.get("bento").and_then(Value::as_str) != Some(HEADER_DOCUMENT_KIND)
            || document.get("v").and_then(Value::as_i64) != Some(DOCUMENT_VERSION)
        {
            return Err(header_invalid());
        }
        let text_of = |key: &str| {
            document
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(header_invalid)
        };
        let layout = document
            .get("layout")
            .and_then(Value::as_object)
            .ok_or_else(header_invalid)?;
        let owner = document
            .get("owner")
            .and_then(Value::as_object)
            .ok_or_else(header_invalid)?;
        let int = |map: &Map<String, Value>, key: &str| map.get(key).and_then(Value::as_i64).ok_or_else(header_invalid);
        let snapshot = match document.get("snapshot") {
            None | Some(Value::Null) => None,
            Some(Value::Object(pointer)) => Some(SpaceSnapshotPointer {
                message_id: int(pointer, "message_id")?,
                covers_through_message_id: int(pointer, "covers_through_message_id")?,
                created_at: pointer
                    .get("created_at")
                    .and_then(Value::as_str)
                    .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
                    .map(|value| value.with_timezone(&Utc))
                    .ok_or_else(header_invalid)?,
                sha256: pointer
                    .get("sha256")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(header_invalid)?,
                epoch: int(pointer, "epoch")?,
            }),
            Some(_) => return Err(header_invalid()),
        };
        Ok(Self {
            space_id: text_of("space_id")?,
            created_at: text_of("created_at")?,
            files_channel_id: int(layout, "files")?,
            sync_channel_id: int(layout, "sync")?,
            owner_user_id: int(owner, "user_id")?,
            owner_key_version: int(owner, "key_version")?,
            snapshot,
            document,
        })
    }

    /// The unsigned document an owner device signs (then adds `sig`).
    pub fn unsigned_document(
        space_id: &str,
        created_at: &str,
        layout: (i64, i64),
        owner: (i64, i64),
        snapshot: Option<&SpaceSnapshotPointer>,
    ) -> Map<String, Value> {
        let snapshot = snapshot.map_or(Value::Null, |pointer| {
            json!({
                "message_id": pointer.message_id,
                "covers_through_message_id": pointer.covers_through_message_id,
                "created_at": pointer.created_at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
                "sha256": pointer.sha256,
                "epoch": pointer.epoch,
            })
        });
        json!({
            "bento": HEADER_DOCUMENT_KIND,
            "v": DOCUMENT_VERSION,
            "space_id": space_id,
            "created_at": created_at,
            "layout": {"files": layout.0, "sync": layout.1},
            "owner": {"user_id": owner.0, "key_version": owner.1},
            "snapshot": snapshot,
        })
        .as_object()
        .cloned()
        .expect("object")
    }
}

/// A reader accepts a header only when it is not edited, names the mounted space and layout, is signed by the
/// owner key version the reader trusts, and that signature verifies. Anything else counts as "no header".
pub fn accept_space_header(
    header: &SpaceHeader,
    registry: &Registry,
    layout: (i64, i64),
    edited: bool,
    verifier: &dyn SignatureVerifier,
) -> bool {
    if edited
        || header.space_id != registry.space_id
        || (header.files_channel_id, header.sync_channel_id) != layout
        || header.owner_user_id != registry.owner_user_id
    {
        return false;
    }
    match registry.trusted_owner_key() {
        Some((version, key)) if version == header.owner_key_version => verify_document(verifier, key, &header.document),
        _ => false,
    }
}

#[cfg(test)]
#[path = "space_rules_tests.rs"]
mod tests;

//! The two personal entities of shared spaces (architecture `shared-spaces.md` § Personal entities): this person's
//! `space_membership` of each shared space and the `space_invite`s their owner devices opened.
//!
//! Their secret fields (`keys`, `secret`) are never written to SQLite. The outbox and the snapshot source hold a
//! [`secret_ref`] in their place; the sync engine swaps in the value from the key store when it seals the batch or
//! snapshot, and applying a received one writes the key store.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::errors::DomainError;
use crate::security::VaultKeyring;
use crate::sync_codec::{b64url_decode, b64url_encode};

/// Key of the placeholder object that stands for a secret field in the outbox and snapshot source.
pub const SECRET_REF_KEY: &str = "$secret";
/// The secret field of `space_membership`.
pub const MEMBERSHIP_KEYS_FIELD: &str = "keys";
/// The secret field of `space_invite`.
pub const INVITE_SECRET_FIELD: &str = "secret";

/// An id as it appears in key store names, which allow only `[a-z0-9._-]`: `-` becomes `--` and a capital `X`
/// becomes `-x` (reversible, so two ids never share a name, also on case-insensitive filesystems).
pub fn key_store_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len() * 2);
    for character in id.chars() {
        match character {
            '-' => out.push_str("--"),
            upper if upper.is_ascii_uppercase() => {
                out.push('-');
                out.push(upper.to_ascii_lowercase());
            }
            other => out.push(other),
        }
    }
    out
}

/// Key store name of a shared space's keyring.
pub fn keyring_store_name(space_id: &str) -> String {
    format!("space.{}.keyring", key_store_id(space_id))
}

/// Key store name of this person's member keys in a shared space.
pub fn member_store_name(space_id: &str) -> String {
    format!("space.{}.member", key_store_id(space_id))
}

/// Key store name of this person's pending member keys in a shared space (a re-key not yet applied).
pub fn pending_store_name(space_id: &str) -> String {
    format!("space.{}.pending", key_store_id(space_id))
}

/// Key store name of an open invitation's link secret.
pub fn invite_store_name(invite_id: &str) -> String {
    format!("space.invite.{}", key_store_id(invite_id))
}

/// Key store name of an unfinished join's link secret and new member keys.
pub fn join_store_name(join_id: &str) -> String {
    format!("space.join.{}", key_store_id(join_id))
}

/// `{"$secret": name}`: what the outbox and snapshot source carry instead of a secret field.
pub fn secret_ref(store_name: &str) -> Value {
    json!({ SECRET_REF_KEY: store_name })
}

/// The key store name a field value refers to, when it is a [`secret_ref`].
pub fn secret_ref_name(value: &Value) -> Option<&str> {
    let object = value.as_object()?;
    if object.len() != 1 {
        return None;
    }
    object.get(SECRET_REF_KEY)?.as_str()
}

fn invalid(what: &str) -> DomainError {
    DomainError::validation_failed(format!("Invalid {what}"), None)
}

// Keyrings as JSON ------------------------------------------------------------------------------------------

/// `{"vault_id", "current_epoch", "keys": {"<epoch>": b64url}}`.
pub fn keyring_to_json(keyring: &VaultKeyring) -> Value {
    let keys: Map<String, Value> = keyring
        .keys
        .iter()
        .map(|(epoch, key)| (epoch.to_string(), Value::from(b64url_encode(key))))
        .collect();
    json!({"vault_id": keyring.vault_id, "current_epoch": keyring.current_epoch, "keys": keys})
}

pub fn keyring_from_json(value: &Value) -> Result<VaultKeyring, DomainError> {
    let object = value.as_object().ok_or_else(|| invalid("keyring"))?;
    let vault_id = object
        .get("vault_id")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("keyring"))?;
    let current_epoch = object
        .get("current_epoch")
        .and_then(Value::as_i64)
        .ok_or_else(|| invalid("keyring"))?;
    let mut keys = BTreeMap::new();
    for (epoch, key) in object
        .get("keys")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("keyring"))?
    {
        let epoch: i64 = epoch.parse().map_err(|_| invalid("keyring"))?;
        let key = key
            .as_str()
            .ok_or_else(|| invalid("keyring"))
            .and_then(|text| b64url_decode(text).map_err(|_| invalid("keyring")))?;
        keys.insert(epoch, key);
    }
    VaultKeyring::new(vault_id, current_epoch, keys)
}

/// Unite two keyrings of one space: every epoch of both, the highest current epoch. A key both hold must agree
/// (otherwise one of them is not this space's: integrity error).
pub fn merge_keyrings(local: &VaultKeyring, remote: &VaultKeyring) -> Result<VaultKeyring, DomainError> {
    if local.vault_id != remote.vault_id {
        return Err(DomainError::integrity("space_keyring_space"));
    }
    let mut keys = local.keys.clone();
    for (epoch, key) in &remote.keys {
        match keys.get(epoch) {
            Some(existing) if existing != key => return Err(DomainError::integrity("space_keyring_conflict")),
            Some(_) => {}
            None => {
                keys.insert(*epoch, key.clone());
            }
        }
    }
    VaultKeyring::new(
        local.vault_id.clone(),
        local.current_epoch.max(remote.current_epoch),
        keys,
    )
}

// Member keys -----------------------------------------------------------------------------------------------

/// This person's private member keys in one space (`space.<id>.member`), never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct MemberKeys {
    pub key_version: i64,
    /// Ed25519 seed (32 bytes).
    pub sign_priv: Vec<u8>,
    /// X25519 private key (32 bytes).
    pub box_priv: Vec<u8>,
}

impl std::fmt::Debug for MemberKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemberKeys")
            .field("key_version", &self.key_version)
            .finish_non_exhaustive()
    }
}

impl MemberKeys {
    pub fn to_json(&self) -> Value {
        json!({
            "key_version": self.key_version,
            "sign_priv": b64url_encode(&self.sign_priv),
            "box_priv": b64url_encode(&self.box_priv),
        })
    }

    pub fn from_json(value: &Value) -> Result<Self, DomainError> {
        let object = value.as_object().ok_or_else(|| invalid("member keys"))?;
        let bytes = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("member keys"))
                .and_then(|text| b64url_decode(text).map_err(|_| invalid("member keys")))
        };
        let keys = Self {
            key_version: object
                .get("key_version")
                .and_then(Value::as_i64)
                .ok_or_else(|| invalid("member keys"))?,
            sign_priv: bytes("sign_priv")?,
            box_priv: bytes("box_priv")?,
        };
        if keys.key_version < 1 || keys.sign_priv.len() != 32 || keys.box_priv.len() != 32 {
            return Err(invalid("member keys"));
        }
        Ok(keys)
    }
}

/// Member keys generated for a re-key whose keys message is posted (or about to be) but not yet applied.
/// `epoch` is that keys message's epoch. Never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingMemberKeys {
    pub epoch: i64,
    pub keys: MemberKeys,
}

impl std::fmt::Debug for PendingMemberKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingMemberKeys")
            .field("epoch", &self.epoch)
            .field("key_version", &self.keys.key_version)
            .finish_non_exhaustive()
    }
}

impl PendingMemberKeys {
    /// `{"epoch", "key_version", "sign_priv", "box_priv"}`.
    pub fn to_json(&self) -> Value {
        let mut value = self.keys.to_json();
        value
            .as_object_mut()
            .expect("object")
            .insert("epoch".into(), Value::from(self.epoch));
        value
    }

    pub fn from_json(value: &Value) -> Result<Self, DomainError> {
        let epoch = value
            .get("epoch")
            .and_then(Value::as_i64)
            .filter(|epoch| *epoch >= 1)
            .ok_or_else(|| invalid("pending member keys"))?;
        Ok(Self {
            epoch,
            keys: MemberKeys::from_json(value)?,
        })
    }
}

/// A list of pending member keys, as `space_membership.keys.pending` and the key store hold it.
pub fn pending_to_json(pending: &[PendingMemberKeys]) -> Value {
    Value::Array(pending.iter().map(PendingMemberKeys::to_json).collect())
}

pub fn pending_from_json(value: &Value) -> Result<Vec<PendingMemberKeys>, DomainError> {
    value
        .as_array()
        .ok_or_else(|| invalid("pending member keys"))?
        .iter()
        .map(PendingMemberKeys::from_json)
        .collect()
}

/// The secret `keys` field of `space_membership`: `{key_version, sign_priv, box_priv, keyring, pending?}`, with
/// `pending` a list of [`PendingMemberKeys`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembershipSecrets {
    pub member: MemberKeys,
    pub keyring: VaultKeyring,
    /// Member keys of re-keys not yet applied, so this person's other devices can recover them. Two devices may be
    /// re-keying at once: every candidate is kept until one of them is accepted.
    pub pending: Vec<PendingMemberKeys>,
}

impl MembershipSecrets {
    pub fn to_json(&self) -> Value {
        let mut value = self.member.to_json();
        let object = value.as_object_mut().expect("object");
        object.insert("keyring".into(), keyring_to_json(&self.keyring));
        if !self.pending.is_empty() {
            object.insert("pending".into(), pending_to_json(&self.pending));
        }
        value
    }

    pub fn from_json(value: &Value) -> Result<Self, DomainError> {
        let pending = match value.get("pending") {
            None | Some(Value::Null) => Vec::new(),
            Some(pending) => pending_from_json(pending)?,
        };
        Ok(Self {
            member: MemberKeys::from_json(value)?,
            keyring: keyring_from_json(value.get("keyring").ok_or_else(|| invalid("membership keys"))?)?,
            pending,
        })
    }
}

/// Merge two copies of a person's keys in one space: keyring epochs are united (a key both hold must agree) and
/// the member keys with the highest `key_version` win (equal versions must be the same keys). The pending keys of both
/// are united, without those whose version the merged member keys already reach.
pub fn merge_secrets(local: &MembershipSecrets, remote: &MembershipSecrets) -> Result<MembershipSecrets, DomainError> {
    let keyring = merge_keyrings(&local.keyring, &remote.keyring)?;
    let member = match local.member.key_version.cmp(&remote.member.key_version) {
        std::cmp::Ordering::Less => remote.member.clone(),
        std::cmp::Ordering::Greater => local.member.clone(),
        std::cmp::Ordering::Equal if local.member == remote.member => local.member.clone(),
        std::cmp::Ordering::Equal => return Err(DomainError::integrity("space_member_keys_conflict")),
    };
    let pending = merge_pending(&local.pending, &remote.pending, &member);
    Ok(MembershipSecrets {
        member,
        keyring,
        pending,
    })
}

/// Every distinct pending member keys of both copies, in one order on every device. Two candidates for the same
/// version are both kept: Telegram may have accepted either device's keys message, and only the holder of its private
/// keys can open the grants in it. Those `member` already reaches are dropped: a re-key to that version was accepted,
/// so no other one can be.
pub fn merge_pending(
    local: &[PendingMemberKeys],
    remote: &[PendingMemberKeys],
    member: &MemberKeys,
) -> Vec<PendingMemberKeys> {
    let mut merged: Vec<PendingMemberKeys> = Vec::new();
    for pending in local.iter().chain(remote) {
        if pending.keys.key_version > member.key_version && !merged.contains(pending) {
            merged.push(pending.clone());
        }
    }
    merged.sort_by(|left, right| {
        let rank = |pending: &PendingMemberKeys| (pending.epoch, pending.keys.key_version);
        rank(left)
            .cmp(&rank(right))
            .then_with(|| left.keys.sign_priv.cmp(&right.keys.sign_priv))
            .then_with(|| left.keys.box_priv.cmp(&right.keys.box_priv))
    });
    merged
}

// Owner keys -------------------------------------------------------------------------------------------------

/// `space_membership.owner`: every owner signing key this person's devices have seen (the space's trust anchor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerKeys {
    pub user_id: i64,
    pub key_version: i64,
    pub keys: BTreeMap<i64, Vec<u8>>,
}

impl OwnerKeys {
    pub fn to_json(&self) -> Value {
        let keys: Map<String, Value> = self
            .keys
            .iter()
            .map(|(version, key)| (version.to_string(), Value::from(b64url_encode(key))))
            .collect();
        json!({"user_id": self.user_id, "key_version": self.key_version, "keys": keys})
    }

    pub fn from_json(value: &Value) -> Result<Self, DomainError> {
        let object = value.as_object().ok_or_else(|| invalid("owner keys"))?;
        let int = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_i64)
                .ok_or_else(|| invalid("owner keys"))
        };
        let mut keys = BTreeMap::new();
        for (version, key) in object
            .get("keys")
            .and_then(Value::as_object)
            .ok_or_else(|| invalid("owner keys"))?
        {
            let version: i64 = version.parse().map_err(|_| invalid("owner keys"))?;
            let key = key
                .as_str()
                .ok_or_else(|| invalid("owner keys"))
                .and_then(|text| b64url_decode(text).map_err(|_| invalid("owner keys")))?;
            if key.len() != 32 || version < 1 {
                return Err(invalid("owner keys"));
            }
            keys.insert(version, key);
        }
        let owner = Self {
            user_id: int("user_id")?,
            key_version: int("key_version")?,
            keys,
        };
        if !owner.keys.contains_key(&owner.key_version) {
            return Err(invalid("owner keys"));
        }
        Ok(owner)
    }

    /// Union of both (versions are never removed); a version both hold with different keys is a conflict.
    pub fn merge(&self, other: &OwnerKeys) -> Result<OwnerKeys, DomainError> {
        if self.user_id != other.user_id {
            return Err(DomainError::integrity("space_owner_conflict"));
        }
        let mut keys = self.keys.clone();
        for (version, key) in &other.keys {
            match keys.get(version) {
                Some(existing) if existing != key => return Err(DomainError::integrity("space_owner_key_conflict")),
                Some(_) => {}
                None => {
                    keys.insert(*version, key.clone());
                }
            }
        }
        Ok(OwnerKeys {
            user_id: self.user_id,
            key_version: self.key_version.max(other.key_version),
            keys,
        })
    }
}

// The entity -------------------------------------------------------------------------------------------------

/// Why this person's membership ended.
pub const LEFT_REASONS: [&str; 3] = ["left", "removed", "closed"];

/// The non-secret fields of a `space_membership` (the `space_id` is the entity id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembershipFields {
    pub files_channel_id: i64,
    pub sync_channel_id: i64,
    pub owner: OwnerKeys,
    pub name: Option<String>,
    pub color: Option<String>,
    pub role: String,
    pub joined_at: Option<String>,
    pub left_at: Option<String>,
    pub left_reason: Option<String>,
}

impl MembershipFields {
    /// Op fields without `keys` (the caller adds the secret or its reference).
    pub fn to_fields(&self) -> Map<String, Value> {
        json!({
            "layout": {"files": self.files_channel_id, "sync": self.sync_channel_id},
            "owner": self.owner.to_json(),
            "name": self.name,
            "color": self.color,
            "role": self.role,
            "joined_at": self.joined_at,
            "left_at": self.left_at,
            "left_reason": self.left_reason,
        })
        .as_object()
        .cloned()
        .expect("object")
    }

    pub fn from_fields(fields: &Map<String, Value>) -> Result<Self, DomainError> {
        let layout = fields
            .get("layout")
            .and_then(Value::as_object)
            .ok_or_else(|| invalid("space membership"))?;
        let channel = |key: &str| {
            layout
                .get(key)
                .and_then(Value::as_i64)
                .ok_or_else(|| invalid("space membership"))
        };
        let text = |key: &str| fields.get(key).and_then(Value::as_str).map(str::to_string);
        let role = text("role").ok_or_else(|| invalid("space membership"))?;
        if role != "owner" && role != "member" {
            return Err(invalid("space membership"));
        }
        let left_reason = text("left_reason");
        if left_reason
            .as_deref()
            .is_some_and(|reason| !LEFT_REASONS.contains(&reason))
        {
            return Err(invalid("space membership"));
        }
        Ok(Self {
            files_channel_id: channel("files")?,
            sync_channel_id: channel("sync")?,
            owner: OwnerKeys::from_json(fields.get("owner").ok_or_else(|| invalid("space membership"))?)?,
            name: text("name"),
            color: text("color"),
            role,
            joined_at: text("joined_at"),
            left_at: text("left_at"),
            left_reason,
        })
    }

    /// `left_at` is a tombstone: every device of this person unmounts the space and drops its keys.
    pub fn has_ended(&self) -> bool {
        self.left_at.is_some()
    }
}

/// Merge a received `space_membership` into what this device holds.
///
/// Plain fields follow the received op when `remote_wins` (its clock is newer); `owner` and `keys` always merge.
/// A tombstone (`left_at`) on either side wins and clears the keys. Returns the merged entity and whether this
/// device holds more than the received one (it then publishes the entity again).
pub fn merge_membership(
    local: Option<(&MembershipFields, Option<&MembershipSecrets>)>,
    remote: (&MembershipFields, Option<&MembershipSecrets>),
    remote_wins: bool,
) -> Result<(MembershipFields, Option<MembershipSecrets>, bool), DomainError> {
    let Some((local_fields, local_secrets)) = local else {
        let secrets = if remote.0.has_ended() { None } else { remote.1.cloned() };
        return Ok((remote.0.clone(), secrets, false));
    };
    let (remote_fields, remote_secrets) = remote;
    let mut fields = if remote_wins {
        remote_fields.clone()
    } else {
        local_fields.clone()
    };
    fields.owner = local_fields.owner.merge(&remote_fields.owner)?;
    if fields.left_at.is_none() {
        // A tombstone is never undone by an older or newer live copy.
        let ended = if local_fields.has_ended() {
            local_fields
        } else {
            remote_fields
        };
        fields.left_at = ended.left_at.clone();
        fields.left_reason = ended.left_reason.clone();
    }
    if fields.has_ended() {
        let republish = !remote_fields.has_ended();
        return Ok((fields, None, republish));
    }
    let secrets = match (local_secrets, remote_secrets) {
        (Some(local), Some(remote)) => Some(merge_secrets(local, remote)?),
        (Some(local), None) => Some(local.clone()),
        (None, Some(remote)) => Some(remote.clone()),
        (None, None) => None,
    };
    let republish = fields.owner != remote_fields.owner
        || secrets.as_ref() != remote_secrets
        || (!remote_wins && fields != *remote_fields);
    Ok((fields, secrets, republish))
}

/// The non-secret fields of a `space_invite` (the invite id is the entity id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteFields {
    pub space_id: String,
    pub created_at: String,
    pub expires_at: String,
    pub sync_link: Option<String>,
    pub files_link: Option<String>,
    pub state: String,
    pub approved_user_id: Option<i64>,
}

pub const INVITE_STATES: [&str; 5] = ["open", "approved", "completed", "revoked", "expired"];

impl InviteFields {
    pub fn to_fields(&self) -> Map<String, Value> {
        json!({
            "space_id": self.space_id,
            "created_at": self.created_at,
            "expires_at": self.expires_at,
            "sync_link": self.sync_link,
            "files_link": self.files_link,
            "state": self.state,
            "approved_user_id": self.approved_user_id,
        })
        .as_object()
        .cloned()
        .expect("object")
    }

    pub fn from_fields(fields: &Map<String, Value>) -> Result<Self, DomainError> {
        let text = |key: &str| fields.get(key).and_then(Value::as_str).map(str::to_string);
        let required = |key: &str| text(key).ok_or_else(|| invalid("space invite"));
        let state = required("state")?;
        if !INVITE_STATES.contains(&state.as_str()) {
            return Err(invalid("space invite"));
        }
        Ok(Self {
            space_id: required("space_id")?,
            created_at: required("created_at")?,
            expires_at: required("expires_at")?,
            sync_link: text("sync_link"),
            files_link: text("files_link"),
            state,
            approved_user_id: fields.get("approved_user_id").and_then(Value::as_i64),
        })
    }

    /// A finished invite keeps no secret.
    pub fn is_finished(&self) -> bool {
        matches!(self.state.as_str(), "completed" | "revoked" | "expired")
    }
}

#[cfg(test)]
#[path = "space_membership_tests.rs"]
mod tests;

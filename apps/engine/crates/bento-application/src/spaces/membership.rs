//! The personal entities with secret fields (architecture `shared-spaces.md` § Personal entities): this person's
//! `space_membership` of each shared space and the `space_invite`s their owner devices opened.
//!
//! Secrets never reach SQLite. Outgoing ops carry a [`secret_ref`] that [`MembershipEntities::resolve`] swaps for
//! the key store value when the batch is sealed:
//!
//! - `space_membership.keys` → `{"$secret": "space.<space_id>.member"}`, meaning "this person's member keys
//!   (`space.<id>.member`) plus the space keyring (`space.<id>.keyring`)", resolved to `MembershipSecrets` JSON.
//! - `space_invite.secret` → `{"$secret": "space.invite.<invite_id>"}`, resolved to b64url of the stored bytes.
//!
//! The non-secret state of each entity is kept in the personal space's sync state under
//! `SPACE_ENTITY_PREFIX + "<entity>:<id>"` as `{"fields": {...}, "clocks": {field: hlc}}`, plus an index of those
//! keys under `SPACE_ENTITY_PREFIX + "index"` (the state store cannot list keys).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_domain::space_invites::{InviteRow, InviteState};
use bento_domain::space_membership::{
    INVITE_SECRET_FIELD, InviteFields, MEMBERSHIP_KEYS_FIELD, MemberKeys, MembershipFields, MembershipSecrets,
    invite_store_name, keyring_from_json, keyring_store_name, member_store_name, merge_membership, merge_pending,
    pending_from_json, pending_store_name, secret_ref, secret_ref_name,
};
use bento_domain::spaces::{
    PERSONAL_SPACE_ID, SPACE_NOT_FOUND, SpaceEndReason, SpaceGrant, SpaceKind, SpaceRole, SpaceState,
    is_shared_space_id,
};
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use bento_domain::sync_codec::{b64url_decode, b64url_encode};
use bento_domain::sync_state::{LAST_SNAPSHOT_AT, SPACE_ENTITY_DEVICES, SPACE_ENTITY_PREFIX, SPACE_ENTITY_SNAPSHOT_AT};
use bento_domain::vault::{isoformat, parse_aware_isoformat};
use bento_ports::key_store::KeyStorePort;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use bento_ports::spaces::{
    SecretEntitiesPort, SpaceInviteRepositoryPort, SpaceRegistryPort, SpaceRepositoryPort, SpaceSessionPort,
    is_secret_entity,
};
use bento_ports::sync::{EntityState, HlcSourcePort, SyncOutboxStorePort, SyncStateStorePort};

use super::lifecycle::{MembershipPublisherPort, vault_not_ready};
use crate::sync::shared::MembershipChangedPort;

/// Dependencies of [`MembershipEntities`]; `state` and `outbox` are the personal space's.
#[derive(Clone)]
pub struct MembershipDeps {
    pub key_store: Arc<dyn KeyStorePort>,
    pub sessions: Arc<dyn SpaceSessionPort>,
    pub spaces: Arc<dyn SpaceRepositoryPort>,
    /// The owner key anchor of each shared space (`owner_keys`).
    pub registry: Arc<dyn SpaceRegistryPort>,
    pub state: Arc<dyn SyncStateStorePort>,
    pub outbox: Arc<dyn SyncOutboxStorePort>,
    pub hlc: Arc<dyn HlcSourcePort>,
    pub clock: Arc<dyn ClockPort>,
    /// The local view of invitations (`space_invites`), kept in step with the received `space_invite` entities.
    pub invites: Option<Arc<dyn SpaceInviteRepositoryPort>>,
    /// This device (the `device_id` of the ops it records).
    pub device_id: String,
    /// This person's Telegram user id (the member of every mounted space).
    pub user_id: i64,
}

/// `SecretEntitiesPort` of the personal space.
#[derive(Clone)]
pub struct MembershipEntities {
    deps: MembershipDeps,
}

/// The stored non-secret state of one entity.
#[derive(Debug, Clone, Default, PartialEq)]
struct Stored {
    fields: Map<String, Value>,
    clocks: BTreeMap<String, String>,
}

impl Stored {
    fn to_json(&self) -> Value {
        json!({"fields": self.fields, "clocks": self.clocks})
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            fields: value.get("fields")?.as_object()?.clone(),
            clocks: value
                .get("clocks")?
                .as_object()?
                .iter()
                .filter_map(|(field, hlc)| Some((field.clone(), hlc.as_str()?.to_string())))
                .collect(),
        })
    }
}

fn entity_key(entity: SyncEntity, entity_id: &str) -> String {
    format!("{SPACE_ENTITY_PREFIX}{}:{entity_id}", entity.as_str())
}

fn index_key() -> String {
    format!("{SPACE_ENTITY_PREFIX}index")
}

/// Whether a field with `incoming` clock beats the stored one (lexicographic on the fixed-width HLC format).
fn wins(stored: Option<&String>, incoming: &str) -> bool {
    stored.is_none_or(|stored| stored.as_str() < incoming)
}

fn is_set(fields: &Map<String, Value>, key: &str) -> bool {
    fields.get(key).is_some_and(|value| !value.is_null())
}

fn invite_finished(fields: &Map<String, Value>) -> bool {
    matches!(
        fields.get("state").and_then(Value::as_str),
        Some("completed" | "revoked" | "expired")
    )
}

fn is_mounted(state: SpaceState) -> bool {
    matches!(state, SpaceState::Active | SpaceState::Bootstrapping)
}

fn without(fields: &Map<String, Value>, key: &str) -> Map<String, Value> {
    let mut out = fields.clone();
    out.remove(key);
    out
}

/// The secrets without pending member keys the member keys already reach (they were promoted).
fn without_promoted(mut secrets: MembershipSecrets) -> MembershipSecrets {
    secrets.pending = merge_pending(&secrets.pending, &[], &secrets.member);
    secrets
}

fn max_clock<'a>(clocks: impl Iterator<Item = &'a String>) -> Option<String> {
    clocks.max().cloned()
}

impl MembershipEntities {
    pub fn new(deps: MembershipDeps) -> Self {
        Self { deps }
    }

    async fn load(&self, entity: SyncEntity, entity_id: &str) -> Result<Option<Stored>, DomainError> {
        let Some(raw) = self.deps.state.get_value(&entity_key(entity, entity_id)).await? else {
            return Ok(None);
        };
        let value: Value = serde_json::from_str(&raw).map_err(|_| DomainError::integrity("space_entity_state"))?;
        Ok(Stored::from_json(&value))
    }

    async fn index(&self) -> Result<BTreeSet<String>, DomainError> {
        let Some(raw) = self.deps.state.get_value(&index_key()).await? else {
            return Ok(BTreeSet::new());
        };
        let value: Value = serde_json::from_str(&raw).map_err(|_| DomainError::integrity("space_entity_index"))?;
        Ok(value
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default())
    }

    async fn save(&self, entity: SyncEntity, entity_id: &str, stored: &Stored) -> Result<(), DomainError> {
        self.deps
            .state
            .set_value(&entity_key(entity, entity_id), &stored.to_json().to_string())
            .await?;
        let mut index = self.index().await?;
        if index.insert(format!("{}:{entity_id}", entity.as_str())) {
            let items: Vec<Value> = index.into_iter().map(Value::from).collect();
            self.deps
                .state
                .set_value(&index_key(), &Value::Array(items).to_string())
                .await?;
        }
        Ok(())
    }

    /// This person's keys of `space_id` from the key store (both the member keys and the keyring, or nothing),
    /// with the pending member keys of a re-key not yet applied.
    async fn stored_secrets(&self, space_id: &str) -> Result<Option<MembershipSecrets>, DomainError> {
        let member = self.deps.key_store.get(&member_store_name(space_id)).await?;
        let keyring = self.deps.key_store.get(&keyring_store_name(space_id)).await?;
        let (Some(member), Some(keyring)) = (member, keyring) else {
            return Ok(None);
        };
        let parse = |bytes: &[u8]| -> Result<Value, DomainError> {
            serde_json::from_slice(bytes).map_err(|_| DomainError::integrity("space_keys"))
        };
        let pending = match self.deps.key_store.get(&pending_store_name(space_id)).await? {
            Some(bytes) => pending_from_json(&parse(&bytes)?)?,
            None => Vec::new(),
        };
        Ok(Some(without_promoted(MembershipSecrets {
            member: MemberKeys::from_json(&parse(&member)?)?,
            keyring: keyring_from_json(&parse(&keyring)?)?,
            pending,
        })))
    }

    async fn record(
        &self,
        entity: SyncEntity,
        entity_id: &str,
        stored_fields: Map<String, Value>,
        op_fields: Map<String, Value>,
    ) -> Result<SyncOperation, DomainError> {
        let hlc = self.deps.hlc.next().await?;
        let op = SyncOperation::new(
            uuid::Uuid::new_v4().to_string(),
            hlc.clone(),
            self.deps.device_id.clone(),
            entity,
            entity_id,
            SyncOpKind::Upsert,
            op_fields,
        )?;
        self.deps.outbox.record(&op).await?;
        let clocks = op.fields.keys().map(|field| (field.clone(), hlc.clone())).collect();
        self.save(
            entity,
            entity_id,
            &Stored {
                fields: stored_fields,
                clocks,
            },
        )
        .await?;
        Ok(op)
    }

    /// Record this person's `space_membership` of `space_id` (full state, `keys` as a secret reference; `null`
    /// once ended) from the `spaces` row, the owner anchor and what was stored before.
    pub async fn publish_membership(&self, space_id: &str) -> Result<SyncOperation, DomainError> {
        let stored = self.load(SyncEntity::SpaceMembership, space_id).await?;
        let stored_fields = stored
            .as_ref()
            .and_then(|stored| MembershipFields::from_fields(&stored.fields).ok());
        let row = self
            .deps
            .spaces
            .get(space_id)
            .await?
            .filter(|row| row.kind == SpaceKind::Shared);
        let anchor = self.deps.registry.owner_keys(space_id).await?;
        let owner = match (stored_fields.as_ref().map(|fields| &fields.owner), anchor.as_ref()) {
            (Some(stored), Some(anchor)) => stored.merge(anchor)?,
            (Some(stored), None) => stored.clone(),
            (None, Some(anchor)) => anchor.clone(),
            (None, None) => return Err(DomainError::space_not_found(space_id)),
        };
        let mut fields = match (&row, stored_fields) {
            (Some(row), stored) => {
                let (Some(files_channel_id), Some(sync_channel_id)) = (row.files_channel_id, row.sync_channel_id)
                else {
                    return Err(DomainError::space_not_ready(space_id));
                };
                MembershipFields {
                    files_channel_id,
                    sync_channel_id,
                    owner,
                    name: row.name.clone(),
                    color: row.color.clone(),
                    role: row.role.as_str().to_string(),
                    joined_at: row
                        .joined_at
                        .map(|at| isoformat(&at))
                        .or_else(|| stored.as_ref().and_then(|fields| fields.joined_at.clone())),
                    left_at: stored.as_ref().and_then(|fields| fields.left_at.clone()),
                    left_reason: stored.as_ref().and_then(|fields| fields.left_reason.clone()),
                }
            }
            (None, Some(stored)) => MembershipFields { owner, ..stored },
            (None, None) => return Err(DomainError::space_not_found(space_id)),
        };
        if let Some(row) = &row {
            if !is_mounted(row.state) && fields.left_at.is_none() {
                fields.left_at = Some(isoformat(&row.ended_at.unwrap_or_else(|| self.deps.clock.now())));
                fields.left_reason = Some(row.state.as_str().to_string());
            }
        }
        let stored_fields = fields.to_fields();
        let mut op_fields = stored_fields.clone();
        let keys = if fields.has_ended() {
            Value::Null
        } else {
            secret_ref(&member_store_name(space_id))
        };
        op_fields.insert(MEMBERSHIP_KEYS_FIELD.into(), keys);
        self.record(SyncEntity::SpaceMembership, space_id, stored_fields, op_fields)
            .await
    }

    /// Record a `space_invite` (the caller stored its link secret as `space.invite.<id>` first). A finished invite
    /// keeps no secret: it is dropped from the key store.
    pub async fn publish_invite(&self, invite_id: &str, fields: &InviteFields) -> Result<SyncOperation, DomainError> {
        let stored_fields = fields.to_fields();
        let mut op_fields = stored_fields.clone();
        let store_name = invite_store_name(invite_id);
        let secret = if fields.is_finished() {
            Value::Null
        } else {
            secret_ref(&store_name)
        };
        op_fields.insert(INVITE_SECRET_FIELD.into(), secret);
        let operation = self
            .record(SyncEntity::SpaceInvite, invite_id, stored_fields, op_fields)
            .await?;
        if fields.is_finished() {
            // Last: a finished invitation whose secret is still here is one to close again.
            self.deps.key_store.delete(&store_name).await?;
        }
        Ok(operation)
    }

    async fn apply_fields(
        &self,
        entity: SyncEntity,
        entity_id: &str,
        fields: &Map<String, Value>,
        clocks: &BTreeMap<String, String>,
    ) -> Result<bool, DomainError> {
        match entity {
            SyncEntity::SpaceMembership => self.apply_membership(entity_id, fields, clocks).await,
            SyncEntity::SpaceInvite => self.apply_invite(entity_id, fields, clocks).await,
            _ => Ok(false),
        }
    }

    async fn apply_membership(
        &self,
        space_id: &str,
        fields: &Map<String, Value>,
        clocks: &BTreeMap<String, String>,
    ) -> Result<bool, DomainError> {
        if !is_shared_space_id(space_id) {
            tracing::warn!(
                entity = "space_membership",
                "Skipping a membership with an invalid space id"
            );
            return Ok(false);
        }
        let stored = self
            .load(SyncEntity::SpaceMembership, space_id)
            .await?
            .unwrap_or_default();
        let received = without(fields, MEMBERSHIP_KEYS_FIELD);
        let winning: Map<String, Value> = received
            .iter()
            .filter(|(field, _)| wins(stored.clocks.get(*field), clocks.get(*field).map_or("", String::as_str)))
            .map(|(field, value)| (field.clone(), value.clone()))
            .collect();
        let mut merged_map = stored.fields.clone();
        merged_map.extend(winning.clone());
        let Ok(candidate) = MembershipFields::from_fields(&merged_map) else {
            tracing::warn!(
                entity = "space_membership",
                "Skipping an incomplete or invalid membership"
            );
            return Ok(false);
        };
        let local_fields = if stored.fields.is_empty() {
            None
        } else {
            MembershipFields::from_fields(&stored.fields).ok()
        };
        let remote_secrets = match fields.get(MEMBERSHIP_KEYS_FIELD) {
            Some(value @ Value::Object(_)) if secret_ref_name(value).is_none() => {
                match MembershipSecrets::from_json(value) {
                    Ok(secrets) if secrets.keyring.vault_id == space_id => Some(without_promoted(secrets)),
                    _ => {
                        tracing::warn!(entity = "space_membership", "Ignoring unreadable membership keys");
                        None
                    }
                }
            }
            _ => None,
        };
        let local_secrets = self.stored_secrets(space_id).await?;
        let merged = merge_membership(
            local_fields.as_ref().map(|fields| (fields, local_secrets.as_ref())),
            (&candidate, remote_secrets.as_ref()),
            true,
        );
        let (merged, secrets, _) = match merged {
            Ok((merged, secrets, republish)) => (merged, secrets.map(without_promoted), republish),
            Err(error) => {
                tracing::warn!(entity = "space_membership", code = %error.code, "Membership keys conflict");
                return Ok(false);
            }
        };
        let changed = local_fields.as_ref() != Some(&merged) || secrets != local_secrets;
        let received_fields = MembershipFields::from_fields(&received).ok();
        let republish = received_fields.as_ref() != Some(&merged)
            || (secrets.is_some() && secrets.as_ref() != remote_secrets.as_ref());

        let mut new_clocks = stored.clocks.clone();
        for field in winning.keys() {
            if let Some(hlc) = clocks.get(field) {
                new_clocks.insert(field.clone(), hlc.clone());
            }
        }
        if let Some(hlc) = clocks.get(MEMBERSHIP_KEYS_FIELD) {
            if wins(new_clocks.get(MEMBERSHIP_KEYS_FIELD), hlc) {
                new_clocks.insert(MEMBERSHIP_KEYS_FIELD.into(), hlc.clone());
            }
        }
        self.save(
            SyncEntity::SpaceMembership,
            space_id,
            &Stored {
                fields: merged.to_fields(),
                clocks: new_clocks,
            },
        )
        .await?;

        let row = self.deps.spaces.get(space_id).await?;
        if merged.has_ended() {
            let was_ended = local_fields.as_ref().is_some_and(MembershipFields::has_ended);
            let row_mounted = row.as_ref().is_some_and(|row| is_mounted(row.state));
            if !was_ended || local_secrets.is_some() || row_mounted {
                let reason = merged
                    .left_reason
                    .as_deref()
                    .and_then(|reason| reason.parse().ok())
                    .unwrap_or(SpaceEndReason::Left);
                match self.deps.sessions.unmount(space_id, reason).await {
                    Ok(()) => {}
                    Err(error) if error.code == SPACE_NOT_FOUND => {}
                    Err(error) => return Err(error),
                }
            }
        } else if let Some(secrets) = &secrets {
            let row_mounted = row.as_ref().is_some_and(|row| is_mounted(row.state));
            if changed || !row_mounted {
                let joined_at = merged
                    .joined_at
                    .as_deref()
                    .and_then(parse_aware_isoformat)
                    .unwrap_or_else(|| self.deps.clock.now());
                self.deps
                    .sessions
                    .install(&SpaceGrant {
                        space_id: space_id.to_string(),
                        files_channel_id: merged.files_channel_id,
                        sync_channel_id: merged.sync_channel_id,
                        keyring: secrets.keyring.clone(),
                        user_id: self.deps.user_id,
                        member: secrets.member.clone(),
                        role: merged.role.parse().unwrap_or(SpaceRole::Member),
                        name: merged.name.clone(),
                        color: merged.color.clone(),
                        created_at: row.as_ref().map_or(joined_at, |row| row.created_at),
                        joined_at,
                        owner: merged.owner.clone(),
                    })
                    .await?;
            }
            if !secrets.pending.is_empty() {
                self.deps
                    .sessions
                    .add_pending_member_keys(space_id, &secrets.pending)
                    .await?;
            }
            if !row_mounted {
                // Its invitations may have arrived before it.
                self.mirror_invites_of(space_id).await?;
            }
        }
        if republish {
            self.publish_membership(space_id).await?;
        }
        Ok(changed)
    }

    async fn apply_invite(
        &self,
        invite_id: &str,
        fields: &Map<String, Value>,
        clocks: &BTreeMap<String, String>,
    ) -> Result<bool, DomainError> {
        let stored = self.load(SyncEntity::SpaceInvite, invite_id).await?.unwrap_or_default();
        let received = without(fields, INVITE_SECRET_FIELD);
        let winning: Map<String, Value> = received
            .iter()
            .filter(|(field, _)| wins(stored.clocks.get(*field), clocks.get(*field).map_or("", String::as_str)))
            .map(|(field, value)| (field.clone(), value.clone()))
            .collect();
        let mut merged_map = stored.fields.clone();
        merged_map.extend(winning.clone());
        let Ok(invite) = InviteFields::from_fields(&merged_map) else {
            tracing::warn!(entity = "space_invite", "Skipping an incomplete or invalid invite");
            return Ok(false);
        };
        let mut changed = merged_map != stored.fields;
        let name = invite_store_name(invite_id);
        let held = self.deps.key_store.get(&name).await?;
        if invite.is_finished() {
            if held.is_some() {
                self.deps.key_store.delete(&name).await?;
                changed = true;
            }
        } else if held.is_none() {
            let secret = fields
                .get(INVITE_SECRET_FIELD)
                .and_then(Value::as_str)
                .and_then(|text| b64url_decode(text).ok());
            if let Some(secret) = secret {
                self.deps.key_store.put(&name, &secret).await?;
                changed = true;
            }
        }
        let mut new_clocks = stored.clocks.clone();
        for field in winning.keys() {
            if let Some(hlc) = clocks.get(field) {
                new_clocks.insert(field.clone(), hlc.clone());
            }
        }
        self.save(
            SyncEntity::SpaceInvite,
            invite_id,
            &Stored {
                fields: merged_map,
                clocks: new_clocks,
            },
        )
        .await?;
        self.mirror_invite(invite_id, &invite).await?;
        Ok(changed)
    }

    /// Write a received invitation to the local view, once its space is mounted here.
    async fn mirror_invite(&self, invite_id: &str, invite: &InviteFields) -> Result<(), DomainError> {
        let Some(invites) = &self.deps.invites else {
            return Ok(());
        };
        let space = self.deps.spaces.get(&invite.space_id).await?;
        if !space.is_some_and(|row| row.kind == SpaceKind::Shared && is_mounted(row.state)) {
            return Ok(());
        }
        let (Some(created_at), Some(expires_at), Ok(state)) = (
            parse_aware_isoformat(&invite.created_at),
            parse_aware_isoformat(&invite.expires_at),
            invite.state.parse::<InviteState>(),
        ) else {
            tracing::warn!(entity = "space_invite", "Skipping an invite with invalid dates");
            return Ok(());
        };
        let held = invites.invite(invite_id).await?;
        let completed_at = match (state, held.as_ref().and_then(|row| row.completed_at)) {
            (InviteState::Completed, None) => Some(self.deps.clock.now()),
            (_, held) => held,
        };
        let row = InviteRow {
            id: invite_id.to_string(),
            space_id: invite.space_id.clone(),
            created_at,
            expires_at,
            state,
            approved_user_id: invite.approved_user_id,
            completed_at,
        };
        if held.as_ref() == Some(&row) {
            return Ok(());
        }
        invites.save_invite(&row).await
    }

    /// The stored entities of one kind, by id.
    async fn stored_ids(&self, entity: SyncEntity) -> Result<Vec<String>, DomainError> {
        let prefix = format!("{}:", entity.as_str());
        let index = self.index().await?;
        Ok(index
            .iter()
            .filter_map(|key| key.strip_prefix(prefix.as_str()))
            .map(str::to_string)
            .collect())
    }

    async fn stored_invite(&self, invite_id: &str) -> Result<Option<InviteFields>, DomainError> {
        let stored = self.load(SyncEntity::SpaceInvite, invite_id).await?;
        Ok(stored.and_then(|stored| InviteFields::from_fields(&stored.fields).ok()))
    }

    async fn mirror_invites_of(&self, space_id: &str) -> Result<(), DomainError> {
        if self.deps.invites.is_none() {
            return Ok(());
        }
        for invite_id in self.stored_ids(SyncEntity::SpaceInvite).await? {
            if let Some(invite) = self.stored_invite(&invite_id).await?
                && invite.space_id == space_id
            {
                self.mirror_invite(&invite_id, &invite).await?;
            }
        }
        Ok(())
    }

    /// Publish the tombstone of an ended space unless the stored entity carries it already.
    pub async fn ensure_tombstone(&self, space_id: &str) -> Result<(), DomainError> {
        let ended = self
            .load(SyncEntity::SpaceMembership, space_id)
            .await?
            .and_then(|stored| MembershipFields::from_fields(&stored.fields).ok())
            .is_some_and(|fields| fields.has_ended());
        if ended {
            return Ok(());
        }
        match self.publish_membership(space_id).await {
            Err(error) if error.code != SPACE_NOT_FOUND => Err(error),
            _ => Ok(()),
        }
    }

    /// Publish every membership and unfinished invitation again after a device joined the vault or another device made
    /// a snapshot (S35-R5): a device with an older release makes snapshots without them, and whoever bootstraps from
    /// one would never learn of this person's spaces. Without entities nothing is read or written but the index.
    pub async fn republish_if_needed(&self, devices: &dyn DeviceRepositoryPort) -> Result<(), DomainError> {
        if self.index().await?.is_empty() {
            return Ok(());
        }
        let current: BTreeSet<String> = devices.list(false).await?.into_iter().map(|device| device.id).collect();
        let known: Option<BTreeSet<String>> = self
            .deps
            .state
            .get_value(SPACE_ENTITY_DEVICES)
            .await?
            .and_then(|text| serde_json::from_str(&text).ok());
        let snapshot_at = self.deps.state.get_value(LAST_SNAPSHOT_AT).await?;
        let known_snapshot_at = self.deps.state.get_value(SPACE_ENTITY_SNAPSHOT_AT).await?;
        // The first look only takes note: what was published until now is in the channel after that snapshot.
        let appeared = known.as_ref().is_some_and(|known| {
            current
                .iter()
                .any(|id| *id != self.deps.device_id && !known.contains(id))
        });
        let newer_snapshot = known_snapshot_at.is_some() && snapshot_at != known_snapshot_at;
        if appeared || newer_snapshot {
            for space_id in self.stored_ids(SyncEntity::SpaceMembership).await? {
                match self.publish_membership(&space_id).await {
                    Err(error) if error.code != SPACE_NOT_FOUND => return Err(error),
                    _ => {}
                }
            }
            for invite_id in self.stored_ids(SyncEntity::SpaceInvite).await? {
                if let Some(invite) = self
                    .stored_invite(&invite_id)
                    .await?
                    .filter(|invite| !invite.is_finished())
                {
                    self.publish_invite(&invite_id, &invite).await?;
                }
            }
        }
        if known.as_ref() != Some(&current) {
            let text = Value::from(current.into_iter().collect::<Vec<String>>()).to_string();
            self.deps.state.set_value(SPACE_ENTITY_DEVICES, &text).await?;
        }
        if let Some(snapshot_at) = snapshot_at.filter(|at| Some(at) != known_snapshot_at.as_ref()) {
            self.deps
                .state
                .set_value(SPACE_ENTITY_SNAPSHOT_AT, &snapshot_at)
                .await?;
        }
        Ok(())
    }

    async fn resolve_membership(&self, op: &SyncOperation) -> Result<Option<SyncOperation>, DomainError> {
        let Some(name) = op.fields.get(MEMBERSHIP_KEYS_FIELD).and_then(secret_ref_name) else {
            return Ok(Some(op.clone()));
        };
        if name != member_store_name(&op.entity_id) {
            return Err(DomainError::integrity("space_secret_ref"));
        }
        let mut out = op.clone();
        let value = match self.stored_secrets(&op.entity_id).await? {
            Some(secrets) => secrets.to_json(),
            None if is_set(&op.fields, "left_at") => Value::Null,
            None => return Ok(None),
        };
        out.fields.insert(MEMBERSHIP_KEYS_FIELD.into(), value);
        Ok(Some(out))
    }

    async fn resolve_invite(&self, op: &SyncOperation) -> Result<Option<SyncOperation>, DomainError> {
        let Some(name) = op.fields.get(INVITE_SECRET_FIELD).and_then(secret_ref_name) else {
            return Ok(Some(op.clone()));
        };
        if name != invite_store_name(&op.entity_id) {
            return Err(DomainError::integrity("space_secret_ref"));
        }
        let mut out = op.clone();
        let value = match self.deps.key_store.get(name).await? {
            Some(secret) => Value::from(b64url_encode(&secret)),
            None if invite_finished(&op.fields) => Value::Null,
            None => return Ok(None),
        };
        out.fields.insert(INVITE_SECRET_FIELD.into(), value);
        Ok(Some(out))
    }

    async fn state_of(&self, entity: SyncEntity, entity_id: &str) -> Result<Option<EntityState>, DomainError> {
        let Some(stored) = self.load(entity, entity_id).await? else {
            return Ok(None);
        };
        let mut fields = stored.fields.clone();
        let mut clocks = stored.clocks.clone();
        let (secret_field, value) = match entity {
            SyncEntity::SpaceMembership => {
                let value = if is_set(&fields, "left_at") {
                    Some(Value::Null)
                } else {
                    self.stored_secrets(entity_id).await?.map(|secrets| secrets.to_json())
                };
                (MEMBERSHIP_KEYS_FIELD, value)
            }
            SyncEntity::SpaceInvite => {
                let value = if invite_finished(&fields) {
                    Some(Value::Null)
                } else {
                    self.deps
                        .key_store
                        .get(&invite_store_name(entity_id))
                        .await?
                        .map(|secret| Value::from(b64url_encode(&secret)))
                };
                (INVITE_SECRET_FIELD, value)
            }
            _ => return Ok(None),
        };
        if let Some(value) = value {
            fields.insert(secret_field.into(), value);
            if !clocks.contains_key(secret_field) {
                if let Some(hlc) = max_clock(stored.clocks.values()) {
                    clocks.insert(secret_field.into(), hlc);
                }
            }
        }
        Ok(Some(EntityState {
            entity,
            entity_id: entity_id.to_string(),
            fields,
            clocks,
        }))
    }
}

#[async_trait]
impl SecretEntitiesPort for MembershipEntities {
    async fn resolve(&self, operation: &SyncOperation) -> Result<Option<SyncOperation>, DomainError> {
        match operation.entity {
            SyncEntity::SpaceMembership => self.resolve_membership(operation).await,
            SyncEntity::SpaceInvite => self.resolve_invite(operation).await,
            _ => Ok(Some(operation.clone())),
        }
    }

    async fn apply(&self, operations: &[SyncOperation]) -> Result<i64, DomainError> {
        let mut changed = 0;
        for op in operations {
            if !is_secret_entity(op.entity) || op.kind != SyncOpKind::Upsert {
                continue;
            }
            let clocks = op.fields.keys().map(|field| (field.clone(), op.hlc.clone())).collect();
            if self.apply_fields(op.entity, &op.entity_id, &op.fields, &clocks).await? {
                changed += 1;
            }
        }
        Ok(changed)
    }

    async fn states(&self) -> Result<Vec<EntityState>, DomainError> {
        let mut out = Vec::new();
        for key in self.index().await? {
            let Some((entity, entity_id)) = key.split_once(':') else {
                continue;
            };
            let Ok(entity) = entity.parse::<SyncEntity>() else {
                continue;
            };
            if let Some(state) = self.state_of(entity, entity_id).await? {
                out.push(state);
            }
        }
        Ok(out)
    }

    async fn apply_states(&self, states: &[EntityState]) -> Result<i64, DomainError> {
        let mut changed = 0;
        for state in states {
            if !is_secret_entity(state.entity) {
                continue;
            }
            let fallback = max_clock(state.clocks.values()).unwrap_or_default();
            let clocks = state
                .fields
                .keys()
                .map(|field| {
                    (
                        field.clone(),
                        state.clocks.get(field).cloned().unwrap_or_else(|| fallback.clone()),
                    )
                })
                .collect();
            if self
                .apply_fields(state.entity, &state.entity_id, &state.fields, &clocks)
                .await?
            {
                changed += 1;
            }
        }
        Ok(changed)
    }
}

/// Dependencies of [`SpaceMembership`]; `state` and `outbox` are the personal space's.
#[derive(Clone)]
pub struct SpaceMembershipDeps {
    pub key_store: Arc<dyn KeyStorePort>,
    pub sessions: Arc<dyn SpaceSessionPort>,
    pub spaces: Arc<dyn SpaceRepositoryPort>,
    pub registry: Arc<dyn SpaceRegistryPort>,
    pub invites: Arc<dyn SpaceInviteRepositoryPort>,
    pub devices: Arc<dyn DeviceRepositoryPort>,
    pub state: Arc<dyn SyncStateStorePort>,
    pub outbox: Arc<dyn SyncOutboxStorePort>,
    pub hlc: Arc<dyn HlcSourcePort>,
    pub clock: Arc<dyn ClockPort>,
}

/// [`MembershipEntities`] for a process: the device and the account are the open personal vault's at each call, so it
/// can be built before anyone signs in. Fails with `vault_not_ready` while the vault is not open.
pub struct SpaceMembership {
    deps: SpaceMembershipDeps,
    /// Entities are read, merged and written back: the engines and the lifecycle service take turns.
    writes: tokio::sync::Mutex<()>,
}

impl SpaceMembership {
    pub fn new(deps: SpaceMembershipDeps) -> Self {
        Self {
            deps,
            writes: tokio::sync::Mutex::new(()),
        }
    }

    async fn entities(&self) -> Result<MembershipEntities, DomainError> {
        let context = self
            .deps
            .sessions
            .current(PERSONAL_SPACE_ID)
            .await?
            .ok_or_else(vault_not_ready)?;
        let deps = self.deps.clone();
        Ok(MembershipEntities::new(MembershipDeps {
            key_store: deps.key_store,
            sessions: deps.sessions,
            spaces: deps.spaces,
            registry: deps.registry,
            state: deps.state,
            outbox: deps.outbox,
            hlc: deps.hlc,
            clock: deps.clock,
            invites: Some(deps.invites),
            device_id: context.device.device_id,
            user_id: context.account.user_id,
        }))
    }
}

#[async_trait]
impl SecretEntitiesPort for SpaceMembership {
    async fn resolve(&self, operation: &SyncOperation) -> Result<Option<SyncOperation>, DomainError> {
        if !is_secret_entity(operation.entity) {
            return Ok(Some(operation.clone()));
        }
        self.entities().await?.resolve(operation).await
    }

    async fn apply(&self, operations: &[SyncOperation]) -> Result<i64, DomainError> {
        let _guard = self.writes.lock().await;
        self.entities().await?.apply(operations).await
    }

    async fn states(&self) -> Result<Vec<EntityState>, DomainError> {
        self.entities().await?.states().await
    }

    async fn apply_states(&self, states: &[EntityState]) -> Result<i64, DomainError> {
        let _guard = self.writes.lock().await;
        self.entities().await?.apply_states(states).await
    }
}

#[async_trait]
impl MembershipChangedPort for SpaceMembership {
    async fn membership_changed(&self, space_id: &str) -> Result<(), DomainError> {
        MembershipPublisherPort::publish_membership(self, space_id).await
    }
}

#[async_trait]
impl MembershipPublisherPort for SpaceMembership {
    async fn publish_membership(&self, space_id: &str) -> Result<(), DomainError> {
        let _guard = self.writes.lock().await;
        self.entities().await?.publish_membership(space_id).await?;
        Ok(())
    }

    async fn publish_invite(&self, invite_id: &str, fields: &InviteFields) -> Result<(), DomainError> {
        let _guard = self.writes.lock().await;
        self.entities().await?.publish_invite(invite_id, fields).await?;
        Ok(())
    }

    async fn ensure_tombstone(&self, space_id: &str) -> Result<(), DomainError> {
        let _guard = self.writes.lock().await;
        self.entities().await?.ensure_tombstone(space_id).await
    }

    async fn republish_if_needed(&self) -> Result<(), DomainError> {
        let _guard = self.writes.lock().await;
        self.entities()
            .await?
            .republish_if_needed(self.deps.devices.as_ref())
            .await
    }
}

#[cfg(test)]
mod tests {
    use bento_domain::devices::{Device, DevicePlatform};
    use bento_domain::space_membership::PendingMemberKeys;
    use bento_domain::spaces::SpaceState;
    use bento_domain::sync_codec::b64url_encode;

    use super::super::test_support::{
        FILES_CHANNEL, SPACE_ID, SYNC_CHANNEL, SharedDevice, member_keys, owner_anchor, shared_device, space_keyring,
    };
    use super::*;
    use crate::sync::test_support::{
        FixedClock, MemoryDeviceRegistry, MemoryHlc, MemoryOutbox, MemorySyncState, hlc_at, start,
    };

    struct Fixture {
        shared: SharedDevice,
        entities: MembershipEntities,
        outbox: Arc<MemoryOutbox>,
        state: Arc<MemorySyncState>,
    }

    async fn fixture() -> Fixture {
        let shared = shared_device().await;
        let user_id = shared.user_id().await;
        let state = MemorySyncState::new();
        let outbox = MemoryOutbox::new_unclocked();
        let entities = MembershipEntities::new(MembershipDeps {
            key_store: shared.key_store.clone(),
            sessions: shared.sessions.clone(),
            spaces: shared.spaces.clone(),
            registry: shared.registry.clone(),
            state: state.clone(),
            outbox: outbox.clone(),
            hlc: Arc::new(MemoryHlc::new("dev_me")),
            clock: Arc::new(FixedClock(start())),
            invites: None,
            device_id: "dev_me".into(),
            user_id,
        });
        Fixture {
            shared,
            entities,
            outbox,
            state,
        }
    }

    fn fields(left_at: Option<&str>) -> MembershipFields {
        MembershipFields {
            files_channel_id: FILES_CHANNEL,
            sync_channel_id: SYNC_CHANNEL,
            owner: owner_anchor(),
            name: Some("Familia".into()),
            color: Some("green".into()),
            role: "member".into(),
            joined_at: Some("2026-03-01T12:00:00+00:00".into()),
            left_at: left_at.map(str::to_string),
            left_reason: left_at.map(|_| "removed".to_string()),
        }
    }

    fn membership_op(counter: i64, fields: &MembershipFields, keys: Option<&MembershipSecrets>) -> SyncOperation {
        let mut map = fields.to_fields();
        map.insert(
            MEMBERSHIP_KEYS_FIELD.into(),
            keys.map_or(Value::Null, MembershipSecrets::to_json),
        );
        SyncOperation::new(
            format!("op_{counter}"),
            hlc_at(1_000, counter, "dev_peer"),
            "dev_peer",
            SyncEntity::SpaceMembership,
            SPACE_ID,
            SyncOpKind::Upsert,
            map,
        )
        .unwrap()
    }

    fn secrets(version: i64, byte: u8, epochs: &[i64]) -> MembershipSecrets {
        MembershipSecrets {
            member: member_keys(version, byte),
            keyring: space_keyring(epochs),
            pending: Vec::new(),
        }
    }

    fn with_pending(epoch: i64, version: i64, byte: u8, mut secrets: MembershipSecrets) -> MembershipSecrets {
        secrets.pending = vec![PendingMemberKeys {
            epoch,
            keys: member_keys(version, byte),
        }];
        secrets
    }

    #[tokio::test]
    async fn a_resolved_membership_carries_the_pending_keys() {
        let fixture = fixture().await;
        fixture
            .entities
            .apply(&[membership_op(1, &fields(None), Some(&secrets(1, 7, &[1])))])
            .await
            .unwrap();
        let pending = PendingMemberKeys {
            epoch: 2,
            keys: member_keys(2, 9),
        };
        fixture
            .shared
            .sessions
            .add_pending_member_keys(SPACE_ID, std::slice::from_ref(&pending))
            .await
            .unwrap();
        let mut live = membership_op(2, &fields(None), None);
        live.fields
            .insert(MEMBERSHIP_KEYS_FIELD.into(), secret_ref(&member_store_name(SPACE_ID)));
        let resolved = fixture.entities.resolve(&live).await.unwrap().unwrap();
        let sent = MembershipSecrets::from_json(&resolved.fields[MEMBERSHIP_KEYS_FIELD]).unwrap();
        assert_eq!(sent, with_pending(2, 2, 9, secrets(1, 7, &[1])));

        let states = fixture.entities.states().await.unwrap();
        let carried = MembershipSecrets::from_json(&states[0].fields[MEMBERSHIP_KEYS_FIELD]).unwrap();
        assert_eq!(carried.pending, vec![pending]);
    }

    #[tokio::test]
    async fn a_received_membership_with_pending_keys_stores_them_on_this_device() {
        let fixture = fixture().await;
        let keys = with_pending(2, 2, 9, secrets(1, 7, &[1]));
        assert_eq!(
            fixture
                .entities
                .apply(&[membership_op(1, &fields(None), Some(&keys))])
                .await
                .unwrap(),
            1
        );
        let sessions = &fixture.shared.sessions;
        assert_eq!(sessions.pending_member_keys(SPACE_ID).await.unwrap(), keys.pending);
        // The member keys in use stay the current ones.
        assert_eq!(
            sessions.require(SPACE_ID).await.unwrap().member.unwrap().keys(),
            member_keys(1, 7)
        );
        assert!(fixture.outbox.recorded().is_empty());

        // Another device re-keyed at once, for the same epoch and version: both candidates are held from now on.
        let other = with_pending(2, 2, 11, secrets(1, 7, &[1]));
        for (counter, copy) in [(2, &other), (3, &keys)] {
            fixture
                .entities
                .apply(&[membership_op(counter, &fields(None), Some(copy))])
                .await
                .unwrap();
            assert_eq!(
                sessions.pending_member_keys(SPACE_ID).await.unwrap(),
                [keys.pending.clone(), other.pending.clone()].concat()
            );
        }
        // This device holds more than those copies: it publishes again.
        assert_eq!(fixture.outbox.recorded().len(), 2);
    }

    #[tokio::test]
    async fn promoted_pending_keys_are_not_stored() {
        let first = fixture().await;
        let stale = with_pending(2, 2, 9, secrets(2, 9, &[1, 2]));
        first
            .entities
            .apply(&[membership_op(1, &fields(None), Some(&stale))])
            .await
            .unwrap();
        let sessions = &first.shared.sessions;
        assert!(sessions.pending_member_keys(SPACE_ID).await.unwrap().is_empty());
        assert_eq!(
            sessions.require(SPACE_ID).await.unwrap().member.unwrap().keys(),
            member_keys(2, 9)
        );

        // Pending keys held here are dropped once a copy with them promoted arrives.
        let other = fixture().await;
        other
            .entities
            .apply(&[membership_op(
                1,
                &fields(None),
                Some(&with_pending(2, 2, 9, secrets(1, 7, &[1]))),
            )])
            .await
            .unwrap();
        assert!(other.shared.sessions.pending_member_keys(SPACE_ID).await.unwrap().len() == 1);
        other
            .entities
            .apply(&[membership_op(2, &fields(None), Some(&secrets(2, 9, &[1, 2])))])
            .await
            .unwrap();
        assert!(
            other
                .shared
                .sessions
                .pending_member_keys(SPACE_ID)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            other
                .shared
                .sessions
                .require(SPACE_ID)
                .await
                .unwrap()
                .member
                .unwrap()
                .keys(),
            member_keys(2, 9)
        );
    }

    #[tokio::test]
    async fn a_received_membership_mounts_the_space_and_a_tombstone_unmounts_it() {
        let fixture = fixture().await;
        let keys = secrets(1, 7, &[1]);
        let changed = fixture
            .entities
            .apply(&[membership_op(1, &fields(None), Some(&keys))])
            .await
            .unwrap();
        assert_eq!(changed, 1);
        let context = fixture.shared.sessions.require(SPACE_ID).await.unwrap();
        assert_eq!(context.member.unwrap().keys(), keys.member);
        assert_eq!(context.layout.sync_channel_id, SYNC_CHANNEL);
        // Nothing to add: no republish.
        assert!(fixture.outbox.recorded().is_empty());
        // The stored state holds no secret.
        let stored = fixture
            .state
            .value(&entity_key(SyncEntity::SpaceMembership, SPACE_ID))
            .unwrap();
        assert!(!stored.contains("sign_priv"));
        // The same op again changes nothing.
        let again = fixture
            .entities
            .apply(&[membership_op(1, &fields(None), Some(&keys))])
            .await
            .unwrap();
        assert_eq!(again, 0);

        let tombstone = membership_op(2, &fields(Some("2026-03-02T12:00:00+00:00")), None);
        assert_eq!(fixture.entities.apply(&[tombstone]).await.unwrap(), 1);
        assert!(fixture.shared.sessions.current(SPACE_ID).await.unwrap().is_none());
        let row = fixture.shared.spaces.get(SPACE_ID).await.unwrap().unwrap();
        assert_eq!(row.state, SpaceState::Removed);
        assert!(
            fixture
                .shared
                .key_store
                .get(&member_store_name(SPACE_ID))
                .await
                .unwrap()
                .is_none()
        );

        // An older live copy never undoes the tombstone.
        fixture
            .entities
            .apply(&[membership_op(3, &fields(None), Some(&keys))])
            .await
            .unwrap();
        assert!(fixture.shared.sessions.current(SPACE_ID).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_device_holding_newer_keys_publishes_the_membership_again() {
        let fixture = fixture().await;
        fixture
            .entities
            .apply(&[membership_op(1, &fields(None), Some(&secrets(2, 9, &[1, 2])))])
            .await
            .unwrap();
        assert!(fixture.outbox.recorded().is_empty());
        fixture
            .entities
            .apply(&[membership_op(2, &fields(None), Some(&secrets(1, 7, &[1])))])
            .await
            .unwrap();
        let recorded = fixture.outbox.recorded();
        assert_eq!(recorded.len(), 1);
        let op = &recorded[0];
        assert_eq!(
            secret_ref_name(&op.fields[MEMBERSHIP_KEYS_FIELD]),
            Some(member_store_name(SPACE_ID).as_str())
        );
        let resolved = fixture.entities.resolve(op).await.unwrap().unwrap();
        let sent = MembershipSecrets::from_json(&resolved.fields[MEMBERSHIP_KEYS_FIELD]).unwrap();
        assert_eq!(sent, secrets(2, 9, &[1, 2]));
    }

    #[tokio::test]
    async fn resolve_drops_live_ops_without_secrets_and_clears_ended_ones() {
        let fixture = fixture().await;
        let mut live = membership_op(1, &fields(None), None);
        live.fields
            .insert(MEMBERSHIP_KEYS_FIELD.into(), secret_ref(&member_store_name(SPACE_ID)));
        assert!(fixture.entities.resolve(&live).await.unwrap().is_none());

        let mut ended = membership_op(2, &fields(Some("2026-03-02T12:00:00+00:00")), None);
        ended
            .fields
            .insert(MEMBERSHIP_KEYS_FIELD.into(), secret_ref(&member_store_name(SPACE_ID)));
        let resolved = fixture.entities.resolve(&ended).await.unwrap().unwrap();
        assert_eq!(resolved.fields[MEMBERSHIP_KEYS_FIELD], Value::Null);

        let mut forged = live.clone();
        forged
            .fields
            .insert(MEMBERSHIP_KEYS_FIELD.into(), secret_ref("vault.keyring"));
        assert!(fixture.entities.resolve(&forged).await.is_err());

        // Once mounted, the reference resolves to the stored keys.
        fixture
            .entities
            .apply(&[membership_op(3, &fields(None), Some(&secrets(1, 7, &[1])))])
            .await
            .unwrap();
        let resolved = fixture.entities.resolve(&live).await.unwrap().unwrap();
        assert_eq!(
            MembershipSecrets::from_json(&resolved.fields[MEMBERSHIP_KEYS_FIELD]).unwrap(),
            secrets(1, 7, &[1])
        );
    }

    #[tokio::test]
    async fn an_ended_space_publishes_one_tombstone() {
        let fixture = fixture().await;
        // Never published by this person: nothing to tell.
        fixture.entities.ensure_tombstone(SPACE_ID).await.unwrap();
        assert!(fixture.outbox.recorded().is_empty());
        fixture
            .entities
            .apply(&[membership_op(1, &fields(None), Some(&secrets(1, 7, &[1])))])
            .await
            .unwrap();
        fixture
            .shared
            .sessions
            .unmount(SPACE_ID, SpaceEndReason::Closed)
            .await
            .unwrap();
        fixture.entities.ensure_tombstone(SPACE_ID).await.unwrap();
        fixture.entities.ensure_tombstone(SPACE_ID).await.unwrap();
        let recorded = fixture.outbox.recorded();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].fields["left_reason"], json!("closed"));
        assert_eq!(recorded[0].fields[MEMBERSHIP_KEYS_FIELD], Value::Null);
    }

    #[tokio::test]
    async fn a_new_device_or_snapshot_gets_the_memberships_again() {
        let fixture = fixture().await;
        let devices = MemoryDeviceRegistry::new();
        let device = |id: &str| Device {
            id: id.into(),
            name: id.into(),
            platform: DevicePlatform::Linux,
            public_key: String::new(),
            added_at: start(),
            telegram_auth_hash: None,
            last_seen_at: None,
            removed_at: None,
            current: false,
            introduced_by: None,
            first_seen_at: None,
            reviewed_at: None,
        };
        devices.put(device("dev_me"));
        fixture
            .entities
            .apply(&[membership_op(1, &fields(None), Some(&secrets(1, 7, &[1])))])
            .await
            .unwrap();
        let published = async |expected: usize| {
            fixture.entities.republish_if_needed(devices.as_ref()).await.unwrap();
            assert_eq!(fixture.outbox.recorded().len(), expected);
        };
        // The first look, and any without news, only takes note.
        fixture.state.put(LAST_SNAPSHOT_AT, "2026-03-01T12:00:00Z");
        published(0).await;
        published(0).await;
        devices.put(device("dev_new"));
        published(1).await;
        published(1).await;
        fixture.state.put(LAST_SNAPSHOT_AT, "2026-03-02T12:00:00Z");
        published(2).await;
        published(2).await;
    }

    #[tokio::test]
    async fn invites_keep_their_secret_until_finished() {
        let fixture = fixture().await;
        let mut invite = InviteFields {
            space_id: SPACE_ID.into(),
            created_at: "2026-03-01T12:00:00+00:00".into(),
            expires_at: "2026-03-08T12:00:00+00:00".into(),
            sync_link: Some("sync".into()),
            files_link: Some("files".into()),
            state: "open".into(),
            approved_user_id: None,
        };
        let mut map = invite.to_fields();
        map.insert(INVITE_SECRET_FIELD.into(), Value::from(b64url_encode(&[5; 32])));
        let op = SyncOperation::new(
            "op_1",
            hlc_at(1_000, 1, "dev_peer"),
            "dev_peer",
            SyncEntity::SpaceInvite,
            "inv_1",
            SyncOpKind::Upsert,
            map,
        )
        .unwrap();
        assert_eq!(fixture.entities.apply(&[op]).await.unwrap(), 1);
        let name = invite_store_name("inv_1");
        assert_eq!(fixture.shared.key_store.get(&name).await.unwrap(), Some(vec![5; 32]));

        let published = fixture.entities.publish_invite("inv_1", &invite).await.unwrap();
        let resolved = fixture.entities.resolve(&published).await.unwrap().unwrap();
        assert_eq!(resolved.fields[INVITE_SECRET_FIELD], json!(b64url_encode(&[5; 32])));

        invite.state = "completed".into();
        let finished = fixture.entities.publish_invite("inv_1", &invite).await.unwrap();
        assert!(fixture.shared.key_store.get(&name).await.unwrap().is_none());
        let resolved = fixture.entities.resolve(&finished).await.unwrap().unwrap();
        assert_eq!(resolved.fields[INVITE_SECRET_FIELD], Value::Null);
    }

    #[tokio::test]
    async fn snapshot_states_carry_secrets_and_mount_on_another_device() {
        let source = fixture().await;
        source
            .entities
            .apply(&[membership_op(1, &fields(None), Some(&secrets(1, 7, &[1])))])
            .await
            .unwrap();
        let states = source.entities.states().await.unwrap();
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].entity, SyncEntity::SpaceMembership);
        assert!(states[0].clocks.contains_key(MEMBERSHIP_KEYS_FIELD));
        let carried = MembershipSecrets::from_json(&states[0].fields[MEMBERSHIP_KEYS_FIELD]).unwrap();
        assert_eq!(carried, secrets(1, 7, &[1]));

        let target = fixture().await;
        assert_eq!(target.entities.apply_states(&states).await.unwrap(), 1);
        let context = target.shared.sessions.require(SPACE_ID).await.unwrap();
        assert_eq!(context.keyring, space_keyring(&[1]));
    }
}

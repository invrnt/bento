//! Creating a shared space, and changing its name and color.

use std::collections::{BTreeMap, BTreeSet};

use bento_domain::errors::DomainError;
use bento_domain::security::VaultKeyring;
use bento_domain::space_invites::{
    SPACE_LIMIT_REACHED, invite_error, valid_creation_id, valid_space_color, valid_space_name,
};
use bento_domain::space_membership::{MemberKeys, OwnerKeys, keyring_from_json, keyring_store_name, member_store_name};
use bento_domain::spaces::{MAX_SHARED_SPACES, SHARED_SPACE_PREFIX, SpaceGrant, SpaceInfo, SpaceKind, SpaceRole};
use bento_domain::sync_codec::b64url_encode;

use super::steps::CreateStep;
use super::{SharedSpaces, is_mounted};
use crate::spaces::directory::SpaceChanges;
use crate::spaces::{keyring_bytes, member_bytes, stored_json};

/// `spc_` + 22 base64url characters.
const SPACE_ID_BYTES: usize = 16;

/// What asking for a creation found.
enum Creation {
    /// Finished, or its space is being deleted already.
    Known(String),
    /// Written down, now or earlier: it goes on.
    Started(String),
}

impl SharedSpaces {
    /// Create a space this person organizes: its two channels, keys and first batch. A creation that failed halfway
    /// is resumed (not repeated) by asking for the same name and color, and by the reconciler.
    ///
    /// `creation_id` is the client's own name for this creation: asking again with it answers with the same space,
    /// under way or finished, whatever the name and color now. Two creations with different ids are two spaces.
    pub async fn create(&self, name: &str, color: &str, creation_id: Option<&str>) -> Result<SpaceInfo, DomainError> {
        let name = valid_space_name(name)?;
        let color = valid_space_color(color)?;
        let creation_id = creation_id.map(valid_creation_id).transpose()?;
        self.personal().await?;
        let space_id = match self.start_creation(name, color, creation_id.clone()).await? {
            Creation::Known(space_id) => return Ok(self.row(&space_id).await?.info()),
            Creation::Started(space_id) => space_id,
        };
        let _guard = self.locks.space(&space_id).await;
        // The reconciler may have finished it, or somebody deleted the space, while this waited for it.
        self.personal().await?;
        let steps = self.steps.get(&space_id).await?;
        if let Some(step) = steps.create.filter(|_| steps.delete.is_none()) {
            self.step_create(&space_id, &step).await?;
        } else if let Some(id) = &creation_id
            && self.steps.created(id).await?.is_none()
        {
            // It got its id too late for the reconciler to see it.
            self.steps
                .remember_creation(id, &space_id, self.deps.clock.now())
                .await?;
        }
        Ok(self.row(&space_id).await?.info())
    }

    /// Finds the creation somebody asks for again, or writes down a new one if there is a place for it.
    async fn start_creation(
        &self,
        name: String,
        color: String,
        creation_id: Option<String>,
    ) -> Result<Creation, DomainError> {
        let _guard = self.locks.shared().await;
        let _ledger = self.locks.ledger.lock().await;
        // Before the finished ones: a creation leaves the steps only once it is among them.
        let all = self.steps.all().await?;
        if let Some(id) = &creation_id
            && let Some(space_id) = self.steps.created(id).await?
        {
            return Ok(Creation::Known(space_id));
        }
        let named = all.iter().find(|(_, steps)| {
            let step = steps.create.as_ref();
            creation_id.is_some() && step.is_some_and(|step| step.creation_id == creation_id)
        });
        if let Some((space_id, _)) = named.filter(|(_, steps)| steps.delete.is_some()) {
            return Ok(Creation::Known(space_id.clone()));
        }
        let same = || {
            all.iter().find(|(_, steps)| {
                steps.delete.is_none()
                    && steps.create.as_ref().is_some_and(|step| {
                        (creation_id.is_none() || step.creation_id.is_none())
                            && step.name == name
                            && step.color == color
                    })
            })
        };
        let started = named
            .or_else(same)
            .and_then(|(space_id, steps)| Some((space_id.clone(), steps.create.clone()?)));
        let space_id = match started {
            Some((space_id, step)) => {
                if creation_id.is_some() && step.creation_id.is_none() {
                    // From an earlier request that did not name it.
                    self.steps
                        .update(&space_id, move |steps| {
                            if let Some(step) = &mut steps.create {
                                step.creation_id = creation_id;
                            }
                        })
                        .await?;
                }
                space_id
            }
            None => {
                if self.free_slots().await? <= 0 {
                    return Err(invite_error(SPACE_LIMIT_REACHED));
                }
                let random = self.deps.crypto.random_secret();
                let space_id = format!("{SHARED_SPACE_PREFIX}{}", b64url_encode(&random[..SPACE_ID_BYTES]));
                let step = CreateStep {
                    name,
                    color,
                    created_at: self.deps.clock.now(),
                    creation_id,
                };
                self.steps
                    .update(&space_id, move |steps| steps.create = Some(step))
                    .await?;
                space_id
            }
        };
        Ok(Creation::Started(space_id))
    }

    /// Rename or recolor a space this person organizes.
    pub async fn update(
        &self,
        space_id: &str,
        name: Option<&str>,
        color: Option<&str>,
    ) -> Result<SpaceInfo, DomainError> {
        let name = name.map(valid_space_name).transpose()?;
        let color = color.map(valid_space_color).transpose()?;
        let _guard = self.locks.space(space_id).await;
        let context = self.owned(space_id).await?;
        let row = self.row(space_id).await?;
        let name = name.filter(|name| row.name.as_ref() != Some(name));
        let color = color.filter(|color| row.color.as_ref() != Some(color));
        if name.is_none() && color.is_none() {
            return Ok(row.info());
        }
        let parts = self.parts(space_id)?;
        let op = parts
            .writer
            .update_space_op(&context, name.as_deref(), color.as_deref())
            .await?;
        parts.writer.record_ops(&context, &[op]).await?;
        self.deps.membership.publish_membership(space_id).await?;
        self.request_sync(&parts).await?;
        Ok(self.row(space_id).await?.info())
    }

    /// Whether this device tells what the others do in a space. Any member decides it for themselves.
    pub async fn set_notify(&self, space_id: &str, notify: bool) -> Result<(), DomainError> {
        if self.row(space_id).await?.notify == notify {
            return Ok(());
        }
        self.deps.spaces.set_notify(space_id, notify).await
    }

    /// Apply what a client asked to change; a member may only change `notify`.
    pub async fn change(&self, space_id: &str, changes: &SpaceChanges) -> Result<(), DomainError> {
        if changes.name.is_some() || changes.color.is_some() {
            self.update(space_id, changes.name.as_deref(), changes.color.as_deref())
                .await?;
        }
        if let Some(notify) = changes.notify {
            self.set_notify(space_id, notify).await?;
        }
        Ok(())
    }

    /// Whether [`Self::create`] would go ahead from here now.
    pub async fn can_create(&self) -> Result<bool, DomainError> {
        Ok(self.ready_personal().await?.is_some() && self.free_slots().await? > 0)
    }

    /// How many more shared spaces this person may create or join from here. A creation or a join becomes a mounted
    /// space at any moment: read in this order, it is counted before or after that, and never missed.
    pub(super) async fn free_slots(&self) -> Result<i64, DomainError> {
        let steps = self.steps.all().await?;
        let creating = steps.into_iter().filter(|(_, steps)| steps.create.is_some());
        let mut taken: BTreeSet<String> = creating.map(|(space_id, _)| space_id).collect();
        taken.extend(self.joining().await?);
        let rows = self.deps.spaces.list().await?.into_iter();
        let mounted = rows.filter(|row| row.kind == SpaceKind::Shared && is_mounted(row.state));
        taken.extend(mounted.map(|row| row.space_id));
        Ok(MAX_SHARED_SPACES - taken.len() as i64)
    }

    /// Carry a creation on from wherever it stopped. Keys first: a space whose channels exist always has the keys its
    /// first batch is signed with.
    pub(super) async fn step_create(&self, space_id: &str, step: &CreateStep) -> Result<(), DomainError> {
        let personal = self.personal().await?;
        let me = personal.account.user_id;
        let member = self.own_member_keys(space_id).await?;
        let keyring = self.genesis_keyring(space_id).await?;
        let layout = self.deps.telegram.create_space_channels(space_id).await?;
        let owner = OwnerKeys {
            user_id: me,
            key_version: member.key_version,
            keys: BTreeMap::from([(member.key_version, self.deps.crypto.sign_public_key(&member)?)]),
        };
        self.deps
            .sessions
            .install(&SpaceGrant {
                space_id: space_id.to_string(),
                files_channel_id: layout.files_channel_id,
                sync_channel_id: layout.sync_channel_id,
                keyring,
                user_id: me,
                member,
                role: SpaceRole::Owner,
                name: Some(step.name.clone()),
                color: Some(step.color.clone()),
                created_at: step.created_at,
                joined_at: step.created_at,
                owner,
            })
            .await?;
        let context = self.deps.sessions.require(space_id).await?;
        let parts = self.parts(space_id)?;
        if self.deps.registry.member(space_id, me).await?.is_none() {
            let ops = parts
                .writer
                .genesis_ops(
                    &context,
                    &step.name,
                    &step.color,
                    step.created_at,
                    &personal.account.display_name,
                    personal.account.username.as_deref(),
                )
                .await?;
            parts.writer.record_ops(&context, &ops).await?;
        }
        self.deps.membership.publish_membership(space_id).await?;
        self.request_sync(&parts).await?;
        if let Some(creation_id) = &step.creation_id {
            self.steps
                .remember_creation(creation_id, space_id, self.deps.clock.now())
                .await?;
        }
        self.steps.update(space_id, |steps| steps.create = None).await
    }

    async fn own_member_keys(&self, space_id: &str) -> Result<MemberKeys, DomainError> {
        let name = member_store_name(space_id);
        if let Some(bytes) = self.deps.key_store.get(&name).await? {
            return MemberKeys::from_json(&stored_json(&bytes, "space_member_keys")?);
        }
        let keys = self.deps.crypto.generate_member_keys(1);
        self.deps.key_store.put(&name, &member_bytes(&keys)).await?;
        Ok(keys)
    }

    async fn genesis_keyring(&self, space_id: &str) -> Result<VaultKeyring, DomainError> {
        let name = keyring_store_name(space_id);
        if let Some(bytes) = self.deps.key_store.get(&name).await? {
            return keyring_from_json(&stored_json(&bytes, "space_keyring")?);
        }
        let keyring = self.deps.vault_crypto.generate_keyring(space_id)?;
        self.deps.key_store.put(&name, &keyring_bytes(&keyring)).await?;
        Ok(keyring)
    }
}

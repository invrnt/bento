//! Creating a shared space, and changing its name and color.

use std::collections::BTreeMap;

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
        let _guard = self.locked().await;
        self.personal().await?;
        if let Some(id) = &creation_id
            && let Some(space_id) = self.steps.created(id).await?
        {
            return Ok(self.row(&space_id).await?.info());
        }
        let all = self.steps.all().await?;
        let named = all.iter().find(|(_, steps)| {
            let step = steps.create.as_ref();
            creation_id.is_some() && step.is_some_and(|step| step.creation_id == creation_id)
        });
        if let Some((space_id, _)) = named.filter(|(_, steps)| steps.delete.is_some()) {
            return Ok(self.row(space_id).await?.info());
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
        let (space_id, step) = match started {
            Some((space_id, mut step)) if creation_id.is_some() && step.creation_id.is_none() => {
                // From an earlier request that did not name it.
                step.creation_id = creation_id;
                let saved = step.clone();
                self.steps
                    .update(&space_id, move |steps| steps.create = Some(saved))
                    .await?;
                (space_id, step)
            }
            Some(started) => started,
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
                let saved = step.clone();
                self.steps
                    .update(&space_id, move |steps| steps.create = Some(saved))
                    .await?;
                (space_id, step)
            }
        };
        self.step_create(&space_id, &step).await?;
        Ok(self.row(&space_id).await?.info())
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
        let _guard = self.locked().await;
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
        let _guard = self.locked().await;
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

    /// How many more shared spaces this person may create or join from here.
    pub(super) async fn free_slots(&self) -> Result<i64, DomainError> {
        let mounted: Vec<String> = self
            .deps
            .spaces
            .list()
            .await?
            .into_iter()
            .filter(|row| row.kind == SpaceKind::Shared && is_mounted(row.state))
            .map(|row| row.space_id)
            .collect();
        let creating = self
            .steps
            .all()
            .await?
            .iter()
            .filter(|(space_id, steps)| steps.create.is_some() && !mounted.contains(space_id))
            .count();
        let joining = self.active_joins().await?;
        Ok(MAX_SHARED_SPACES - mounted.len() as i64 - creating as i64 - joining)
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

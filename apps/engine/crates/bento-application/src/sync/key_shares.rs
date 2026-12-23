//! Keys of a shared-space epoch the owner does not hold (S35-R2).
//!
//! A bad member keys message can hand the key of its epoch to some people and not to the owner. The owner's repair then
//! leaves that epoch out, and whoever lacks the key moves on without it. Whoever holds it posts it once, sealed to each
//! active member (`space-key-share`, a `.binv` document): `SPACE_SHARE_EPOCHS`. Whoever moved on remembers the epoch and
//! the commitment of its keys message (`SPACE_LOST_EPOCHS`), looks for such a document, and pulls again from that
//! message with the key.
//!
//! A share is not signed: its key is only taken when it is the one the (signed) keys message committed to.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use bento_domain::errors::DomainError;
use bento_domain::space_invites::{SpaceKeyShare, key_share_aad};
use bento_domain::sync::SyncMessageKind;
use bento_domain::sync_state::{CURSOR, SPACE_LOST_EPOCHS, SPACE_SHARE_EPOCHS};
use bento_ports::security::SpaceCryptoPort as _;
use bento_ports::spaces::{SpaceRegistryPort as _, SpaceSessionPort as _};
use bento_ports::telegram::VaultTransportPort as _;
use bento_ports::vault::VaultContext;

use crate::sync::engine::{ProcessError, SyncEngine};
use crate::sync::shared::{MissingKey, SharedSpaceSync, member_of, with_key};

/// An epoch this device moved past without its key.
struct LostEpoch {
    missing: MissingKey,
    /// Every message through this one was looked at for a share.
    scanned: i64,
}

impl LostEpoch {
    fn to_json(&self) -> Value {
        let mut value = self.missing.to_json();
        value["scanned"] = Value::from(self.scanned);
        value
    }

    fn from_json(value: &Value) -> Option<Self> {
        let missing = MissingKey::from_json(value)?;
        let scanned = value.get("scanned").and_then(Value::as_i64);
        Some(Self {
            scanned: scanned.unwrap_or(missing.message_id),
            missing,
        })
    }
}

/// `(epoch, message id of the repair that lacked it)`.
fn share_epoch_from(value: &Value) -> Option<(i64, i64)> {
    match value.as_i64() {
        Some(epoch) => Some((epoch, 0)),
        None => Some((value.get("epoch")?.as_i64()?, value.get("message_id")?.as_i64()?)),
    }
}

impl SyncEngine {
    async fn lost_epochs(&self) -> Result<Vec<LostEpoch>, DomainError> {
        Ok(match self.values.get_json(SPACE_LOST_EPOCHS).await? {
            Some(Value::Array(items)) => items.iter().filter_map(LostEpoch::from_json).collect(),
            _ => Vec::new(),
        })
    }

    async fn store_lost_epochs(&self, lost: &[LostEpoch]) -> Result<(), DomainError> {
        if lost.is_empty() {
            return self.values.delete(SPACE_LOST_EPOCHS).await;
        }
        let items: Vec<Value> = lost.iter().map(LostEpoch::to_json).collect();
        self.values.set_json(SPACE_LOST_EPOCHS, &Value::Array(items)).await
    }

    /// The owner moved past `missing` without its key: from now on a share of it is looked for.
    pub(super) async fn remember_lost_epoch(&self, missing: &MissingKey) -> Result<(), DomainError> {
        let mut lost = self.lost_epochs().await?;
        if lost.iter().any(|lost| lost.missing.message_id == missing.message_id) {
            return Ok(());
        }
        lost.push(LostEpoch {
            missing: missing.clone(),
            scanned: missing.message_id,
        });
        self.store_lost_epochs(&lost).await
    }

    /// `SPACE_SHARE_EPOCHS` with `epochs` added; the repair that lacks them is `message_id`.
    pub(super) async fn share_epochs_with(&self, epochs: &[i64], message_id: i64) -> Result<Value, DomainError> {
        let mut pending = self.share_epochs().await?;
        for epoch in epochs {
            pending.entry(*epoch).or_insert(message_id);
        }
        Ok(share_epochs_json(&pending))
    }

    async fn share_epochs(&self) -> Result<BTreeMap<i64, i64>, DomainError> {
        Ok(match self.values.get_json(SPACE_SHARE_EPOCHS).await? {
            Some(Value::Array(items)) => items.iter().filter_map(share_epoch_from).collect(),
            _ => BTreeMap::new(),
        })
    }

    /// The `.binv` documents after `after`, and the id of the last message listed.
    async fn invite_documents(
        &self,
        context: &VaultContext,
        after: i64,
    ) -> Result<(Vec<(i64, Vec<u8>)>, i64), DomainError> {
        let page = self.policy.list_page_size;
        let mut found = Vec::new();
        let mut last = after;
        loop {
            let refs = self.transport.list_sync_messages(&context.layout, last, page).await?;
            let page_len = refs.len() as i64;
            for message in refs {
                if message.message_id <= last {
                    continue;
                }
                last = message.message_id;
                if message.kind != SyncMessageKind::Invite || message.edited {
                    continue;
                }
                match self
                    .download(context, &message, self.policy.max_keys_document_bytes)
                    .await
                {
                    Ok(document) => found.push((message.message_id, document)),
                    Err(ProcessError::Skip(_)) => {}
                    Err(ProcessError::Fail(error)) => return Err(error),
                }
            }
            if page_len < page {
                return Ok((found, last));
            }
        }
    }

    /// Look for the keys this device moved on without (`SPACE_LOST_EPOCHS`; nothing is read from the channel when there
    /// are none). With one, the cursor goes back to its keys message, so that what was sealed with it is applied now:
    /// returns that message id.
    pub(super) async fn take_shared_keys(&self, context: &mut VaultContext) -> Result<Option<i64>, DomainError> {
        let Some(shared) = self.shared_for(context)? else {
            return Ok(None);
        };
        let mut lost = self.lost_epochs().await?;
        let Some(start) = lost.iter().map(|lost| lost.scanned).min() else {
            return Ok(None);
        };
        let space_id = context.space_id.clone();
        let mut latest = self.latest_shared_context(shared, context).await?;
        let me = member_of(&latest)?;
        let (me, member_keys) = (me.user_id(), me.keys());
        let (documents, mut through) = self.invite_documents(&latest, start).await?;
        let mut shared_keys: BTreeMap<i64, Vec<Vec<u8>>> = BTreeMap::new();
        for (message_id, document) in documents {
            let Some(share) = SpaceKeyShare::parse(&document).filter(|share| share.space_id == space_id) else {
                continue;
            };
            let Some((key_version, sealed)) = share.shares.get(&me) else {
                continue;
            };
            if *key_version > member_keys.key_version && lost.iter().any(|lost| lost.missing.epoch == share.epoch) {
                // For member keys that personal sync has not delivered here yet: look at it again then.
                through = message_id - 1;
                break;
            }
            let aad = key_share_aad(&space_id, share.epoch);
            if let Ok(key) = shared.crypto.open_for_member(&member_keys, sealed, &aad) {
                shared_keys.entry(share.epoch).or_default().push(key);
            }
        }

        let mut keyring = latest.keyring.clone();
        let mut back_to: Option<i64> = None;
        lost.retain(|lost| {
            let missing = &lost.missing;
            let held = missing.committed(&space_id, &keyring.keys).is_some();
            if !held {
                let committed = shared_keys.get(&missing.epoch).and_then(|keys| {
                    keys.iter().find(|key| {
                        let candidate = BTreeMap::from([(missing.epoch, key.to_vec())]);
                        missing.committed(&space_id, &candidate).is_some()
                    })
                });
                let Some(key) = committed else {
                    return true;
                };
                let Some(merged) = with_key(&keyring, missing.epoch, key) else {
                    return true;
                };
                keyring = merged;
            }
            tracing::info!("Recovered the lost key of shared space epoch {}", missing.epoch);
            back_to = Some(back_to.map_or(missing.message_id, |id| id.min(missing.message_id)));
            false
        });
        if keyring != latest.keyring {
            shared.sessions.update_keyring(&space_id, &keyring).await?;
            latest.keyring = keyring;
            self.membership_changed(shared, &space_id).await;
        }
        if let Some(message_id) = back_to
            && self.values.get_int(CURSOR, 0).await? > message_id
        {
            self.values.set_int(CURSOR, message_id).await?;
        }
        let moved = lost.iter().any(|lost| lost.scanned < through);
        for lost in &mut lost {
            lost.scanned = lost.scanned.max(through);
        }
        // Last: a crash before this finds the key held already and goes back again.
        if moved || back_to.is_some() {
            self.store_lost_epochs(&lost).await?;
        }
        *context = latest;
        Ok(back_to)
    }

    /// Post the keys the owner's repair lacked (`SPACE_SHARE_EPOCHS`), unless somebody did already.
    pub(super) async fn post_key_shares(&self, context: &VaultContext) -> Result<(), DomainError> {
        let Some(shared) = self.shared_for(context)? else {
            return Ok(());
        };
        let mut pending = self.share_epochs().await?;
        if pending.is_empty() {
            return Ok(());
        }
        let context = self.latest_shared_context(shared, context).await?;
        for (epoch, repair_id) in pending.clone() {
            if let Some(key) = context.keyring.keys.get(&epoch) {
                self.post_key_share(shared, &context, epoch, key, repair_id).await?;
            }
            pending.remove(&epoch);
            if pending.is_empty() {
                self.values.delete(SPACE_SHARE_EPOCHS).await?;
            } else {
                self.values
                    .set_json(SPACE_SHARE_EPOCHS, &share_epochs_json(&pending))
                    .await?;
            }
        }
        Ok(())
    }

    async fn post_key_share(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        epoch: i64,
        key: &[u8],
        repair_id: i64,
    ) -> Result<(), DomainError> {
        let space_id = context.space_id.as_str();
        let member = member_of(context)?;
        let (me, member_keys) = (member.user_id(), member.keys());
        let registry = shared.registry.registry(space_id).await?;
        if !registry.member(me).is_some_and(|member| member.is_active()) {
            return Ok(());
        }
        let aad = key_share_aad(space_id, epoch);
        let (documents, _) = self.invite_documents(context, repair_id).await?;
        let posted = documents
            .iter()
            .filter_map(|(_, document)| SpaceKeyShare::parse(document))
            .filter(|share| share.space_id == space_id && share.epoch == epoch)
            .filter_map(|share| share.shares.get(&me).map(|(_, sealed)| sealed.clone()))
            .any(|sealed| {
                shared
                    .crypto
                    .open_for_member(&member_keys, &sealed, &aad)
                    .is_ok_and(|shared_key| shared_key == key)
            });
        if posted {
            return Ok(());
        }
        let mut shares = BTreeMap::new();
        for member in registry.active_members() {
            let sealed = shared.crypto.seal_for_member(&member.box_pub, key, &aad)?;
            shares.insert(member.user_id, (member.key_version, sealed));
        }
        let document = SpaceKeyShare {
            space_id: space_id.to_string(),
            epoch,
            sender_user_id: me,
            shares,
        };
        self.pace().await;
        self.transport
            .post_sync_document(&context.layout, SyncMessageKind::Invite, &document.to_bytes())
            .await?;
        self.runtime.lock().last_post_at = (self.monotonic)();
        tracing::info!("Shared the key of shared space epoch {} that the owner lacked", epoch);
        Ok(())
    }
}

fn share_epochs_json(pending: &BTreeMap<i64, i64>) -> Value {
    pending
        .iter()
        .map(|(epoch, message_id)| json!({"epoch": epoch, "message_id": message_id}))
        .collect()
}

//! Likes and comments of a shared space: `.bsoc` documents of its Sync channel (design
//! `space-reactions-comments.md`).
//!
//! The pull applies them in channel order like batches, and keeps `SPACE_SOCIAL_CURSOR` beside its own cursor. A device
//! that has no social cursor yet (a new one, or the first run of a version that knows these documents) reads them from
//! the first message of the channel before it pulls, so an update brings what was said meanwhile. Releases that do not
//! know the suffix never list these documents at all.

use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_domain::security::SealPurpose;
use bento_domain::space_crypto::payload_signing_message;
use bento_domain::space_rules::BatchRefusal;
use bento_domain::space_social::{
    MAX_SOCIAL_DOCUMENT_BYTES, MAX_SOCIAL_OPS, SocialDocument, SocialOp, removed_epochs_from_json,
    retired_keys_from_json, social_signer_key,
};
use bento_domain::sync::{SyncMessageKind, SyncMessageRef};
use bento_domain::sync_state::{
    SPACE_REMOVED_USERS, SPACE_RETIRED_MEMBER_KEYS, SPACE_SOCIAL_ANNOUNCED, SPACE_SOCIAL_CURSOR, SPACE_SOCIAL_QUOTA,
    SPACE_SOCIAL_READERS,
};
use bento_domain::vault::canonical_json;
use bento_ports::space_social::{SocialSigner, SpaceSocialPort};
use bento_ports::spaces::SpaceRegistryPort as _;
use bento_ports::telegram::VaultTransportPort as _;
use bento_ports::vault::VaultContext;

use crate::sync::EpochFloor;
use crate::sync::engine::{ProcessError, SyncEngine, aad, is_below_floor};
use crate::sync::shared::{SharedSpaceSync, member_of};

/// The key of likes and comments in the owner's snapshot (ignored by releases that do not know it).
pub const SOCIAL_FIELD: &str = "social";
/// Inside it: the members known to read them.
const READERS_FIELD: &str = "readers";
/// Comments one person may add to one space in a day (UTC, by the message date); the rest are dropped and counted.
pub const MAX_COMMENTS_PER_DAY: i64 = 300;
/// Likes and unlikes one person may post to one space in a day.
pub const MAX_LIKES_PER_DAY: i64 = 2_000;

fn skip(why: &str) -> ProcessError {
    ProcessError::Skip(why.to_string())
}

impl SyncEngine {
    fn social_of(shared: &SharedSpaceSync) -> Option<&dyn SpaceSocialPort> {
        shared.social.as_deref()
    }

    /// Apply one `.bsoc` document. Its signer must be an active member at their current key version, as for a batch;
    /// each op is then checked on its own (`bento_domain::space_social`).
    pub(super) async fn apply_social_message(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
    ) -> Result<(), ProcessError> {
        let Some(social) = Self::social_of(shared) else {
            return Ok(());
        };
        let envelope = self.download(context, message, MAX_SOCIAL_DOCUMENT_BYTES).await?;
        let opened = shared
            .crypto
            .open_signed_json(
                &context.keyring,
                SealPurpose::Social,
                &envelope,
                aad(context),
                Some(MAX_SOCIAL_DOCUMENT_BYTES),
            )
            .map_err(|_| skip("envelope"))?;
        let parsed = SocialDocument::parse(&opened.payload).ok_or_else(|| skip("validation_failed"))?;
        if parsed.document.space_id != context.space_id {
            return Err(skip("validation_failed"));
        }
        let registry = shared.registry.registry(&context.space_id).await?;
        let retired = match self.values.get_json(SPACE_RETIRED_MEMBER_KEYS).await? {
            Some(value) => retired_keys_from_json(&value),
            None => Default::default(),
        };
        let removed = match self.values.get_json(SPACE_REMOVED_USERS).await? {
            Some(value) => removed_epochs_from_json(&value),
            None => Default::default(),
        };
        let key = social_signer_key(
            &registry,
            opened.user_id,
            opened.key_version,
            opened.epoch,
            &retired,
            &removed,
        )
        .map_err(|refusal| skip(refusal.as_str()))?;
        let signed = payload_signing_message(&context.space_id, SealPurpose::Social, opened.epoch, &opened.compressed);
        if !shared.crypto.verify(&key, &signed, &opened.signature) {
            return Err(skip(BatchRefusal::Signature.as_str()));
        }
        let signer = SocialSigner {
            user_id: opened.user_id,
            owner_user_id: registry.owner_user_id,
        };
        let me = member_of(context)?;
        let is_own = opened.user_id == me.user_id() && parsed.document.device_id == context.device.device_id;
        if is_below_floor(&envelope, message.message_id, floor) {
            if !is_own {
                return Err(skip("below_epoch_floor"));
            }
            // Nobody else applies it: its ops go out again under the current epoch.
            tracing::warn!(
                "Social document {} of this device landed below the key epoch floor; publishing it again",
                message.message_id
            );
            for op in &parsed.document.ops {
                social.record_local(&context.space_id, signer, op).await?;
            }
            return Ok(());
        }
        self.add_readers(&[opened.user_id]).await?;
        let (ops, over) = self.within_quota(message, opened.user_id, parsed.document.ops).await?;
        let result = social
            .apply(&context.space_id, signer, message.message_id, &ops)
            .await?;
        let refused = result.refused + parsed.dropped + over;
        if refused > 0 {
            tracing::warn!(
                "Refused {} social ops of Sync message {} that its signer may not write or that do not read",
                refused,
                message.message_id
            );
            self.add_skipped_ops(refused as i64).await?;
        }
        Ok(())
    }

    /// Before a pull from `cursor`: read the `.bsoc` documents this device has not applied yet up to there (all of them
    /// the first time), then mark them read.
    pub(super) async fn catch_up_social(&self, context: &VaultContext, cursor: i64) -> Result<(), DomainError> {
        let Some(shared) = self.shared_for(context)? else {
            return Ok(());
        };
        if Self::social_of(shared).is_none() {
            return Ok(());
        }
        let mut after = self.values.get_int(SPACE_SOCIAL_CURSOR, 0).await?;
        if after >= cursor {
            return Ok(());
        }
        if after == 0 {
            after = self.social_from_owner_snapshot(shared, context).await?.min(cursor);
        }
        let floor = self.floor().await?;
        let page = self.policy.list_page_size;
        'pages: loop {
            let refs = self.transport.list_sync_messages(&context.layout, after, page).await?;
            let page_len = refs.len() as i64;
            for message in refs {
                if message.message_id <= after {
                    continue;
                }
                if message.message_id > cursor {
                    break 'pages;
                }
                after = message.message_id;
                if message.kind != SyncMessageKind::Social {
                    continue;
                }
                let applied = if message.edited {
                    Err(skip(crate::sync::engine::EDITED))
                } else {
                    self.apply_social_message(shared, context, &message, floor).await
                };
                match applied {
                    Ok(()) => {}
                    Err(ProcessError::Skip(why)) => {
                        tracing::warn!("Integrity: skipped Sync social {} ({})", message.message_id, why);
                        self.count_skip(message.message_id, message.kind, &why).await?;
                    }
                    Err(ProcessError::Fail(error)) => return Err(error),
                }
            }
            if page_len < page {
                break;
            }
        }
        self.mark_social_read(cursor).await
    }

    /// Every `.bsoc` document through `cursor` was applied.
    pub(super) async fn mark_social_read(&self, cursor: i64) -> Result<(), DomainError> {
        if self.values.get_int(SPACE_SOCIAL_CURSOR, 0).await? < cursor {
            self.values.set_int(SPACE_SOCIAL_CURSOR, cursor).await?;
        }
        Ok(())
    }

    /// The members known to read likes and comments (`SPACE_SOCIAL_READERS`).
    pub async fn social_readers(&self) -> Result<Vec<i64>, DomainError> {
        Ok(match self.values.get_json(SPACE_SOCIAL_READERS).await? {
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_i64).collect(),
            _ => Vec::new(),
        })
    }

    async fn add_readers(&self, user_ids: &[i64]) -> Result<(), DomainError> {
        let mut readers = self.social_readers().await?;
        let before = readers.len();
        for user_id in user_ids {
            if !readers.contains(user_id) {
                readers.push(*user_id);
            }
        }
        if readers.len() != before {
            readers.sort_unstable();
            self.values.set_json(SPACE_SOCIAL_READERS, &json!(readers)).await?;
        }
        Ok(())
    }

    /// The ops of a document that fit in its signer's daily limits, and how many did not. Ops that only confirm what
    /// this device has (its own, read back) count too: everyone else counts them.
    async fn within_quota(
        &self,
        message: &SyncMessageRef,
        user_id: i64,
        ops: Vec<SocialOp>,
    ) -> Result<(Vec<SocialOp>, usize), DomainError> {
        let day = message.created_at.format("%Y-%m-%d").to_string();
        let stored = self.values.get_json(SPACE_SOCIAL_QUOTA).await?;
        let stored_day = stored
            .as_ref()
            .and_then(|value| value.get("day"))
            .and_then(Value::as_str);
        // Only the latest day is kept; a message of an earlier one (a catch-up) is counted against its day alone.
        let keep = stored_day.is_none_or(|stored| stored <= day.as_str());
        let mut people = match &stored {
            Some(value) if stored_day == Some(day.as_str()) => value
                .get("people")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            _ => Map::new(),
        };
        let key = user_id.to_string();
        let counts = people.get(&key).and_then(Value::as_array);
        let at = |index: usize| {
            counts
                .and_then(|counts| counts.get(index))
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        let (mut comments, mut likes) = (at(0), at(1));
        let mut kept = Vec::with_capacity(ops.len());
        let mut over = 0;
        for op in ops {
            let (count, limit) = match op {
                SocialOp::Comment { .. } => (&mut comments, MAX_COMMENTS_PER_DAY),
                SocialOp::Like { .. } => (&mut likes, MAX_LIKES_PER_DAY),
                SocialOp::CommentEdit { .. } | SocialOp::CommentDelete { .. } => {
                    kept.push(op);
                    continue;
                }
            };
            if *count >= limit {
                over += 1;
                continue;
            }
            *count += 1;
            kept.push(op);
        }
        if keep {
            people.insert(key, json!([comments, likes]));
            let value = json!({"day": day, "people": Value::Object(people)});
            self.values.set_json(SPACE_SOCIAL_QUOTA, &value).await?;
        }
        Ok((kept, over))
    }

    /// What the owner's snapshot carries of likes and comments: only once this device read every `.bsoc` document
    /// through the snapshot's cursor.
    pub(super) async fn social_for_snapshot(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
        cursor: i64,
    ) -> Result<Option<Value>, DomainError> {
        let Some(social) = Self::social_of(shared) else {
            return Ok(None);
        };
        if self.values.get_int(SPACE_SOCIAL_CURSOR, 0).await? < cursor {
            return Ok(None);
        }
        let mut summary = social.export(&context.space_id).await?;
        summary[READERS_FIELD] = json!(self.social_readers().await?);
        Ok(Some(summary))
    }

    /// A device with no social cursor starts from the owner's latest snapshot when it carries likes and comments:
    /// what it says needs no member key that may be gone by now. Returns the message it covers through, `0` without.
    async fn social_from_owner_snapshot(
        &self,
        shared: &SharedSpaceSync,
        context: &VaultContext,
    ) -> Result<i64, DomainError> {
        let Some(social) = Self::social_of(shared) else {
            return Ok(0);
        };
        let Some(text) = self.transport.read_header_text(&context.layout).await? else {
            return Ok(0);
        };
        let Some(header) = self.accepted_header(shared, context, &text, false).await? else {
            return Ok(0);
        };
        let Some(pointer) = header.snapshot.clone() else {
            return Ok(0);
        };
        let opened = async {
            let envelope = self.shared_snapshot_document(context, &pointer).await?;
            self.open_shared_snapshot(shared, context, &header, &pointer, &envelope)
                .await
        }
        .await;
        let opened = match opened {
            Ok(opened) => opened,
            // Unusable here: the documents themselves are read instead.
            Err(error) => {
                tracing::warn!(
                    "Could not read likes and comments from the space snapshot ({})",
                    error.code
                );
                return Ok(0);
            }
        };
        let Some(summary) = opened.social.as_ref() else {
            return Ok(0);
        };
        let taken = social.import(&context.space_id, summary).await?;
        let readers: Vec<i64> = summary
            .get(READERS_FIELD)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        self.add_readers(&readers).await?;
        tracing::info!("Took {} likes and comments from the space snapshot", taken);
        Ok(pointer.covers_through_message_id)
    }

    /// Post this device's likes and comments that wait in the outbox, at most [`MAX_SOCIAL_OPS`] per document.
    /// Returns the ops posted.
    pub(super) async fn post_social(&self, context: &VaultContext) -> Result<i64, DomainError> {
        let Some(shared) = self.shared_for(context)? else {
            return Ok(0);
        };
        let Some(social) = Self::social_of(shared) else {
            return Ok(0);
        };
        let mut posted = 0;
        let mut announce = self.state.get_value(SPACE_SOCIAL_ANNOUNCED).await?.is_none();
        loop {
            let pending = social.pending(&context.space_id, MAX_SOCIAL_OPS).await?;
            if pending.is_empty() && !announce {
                return Ok(posted);
            }
            announce = false;
            let context = self.latest_shared_context(shared, context).await?;
            let mut take = pending.len();
            let envelope = loop {
                let document = SocialDocument {
                    space_id: context.space_id.clone(),
                    device_id: context.device.device_id.clone(),
                    ops: pending[..take].iter().map(|(_, op)| op.clone()).collect(),
                };
                let payload = document.to_json();
                let envelope = self.seal_signed(shared, &context, SealPurpose::Social, &payload)?;
                if (canonical_json(&payload).len() as i64) <= MAX_SOCIAL_DOCUMENT_BYTES
                    && (envelope.len() as i64) <= MAX_SOCIAL_DOCUMENT_BYTES
                {
                    break Some(envelope);
                }
                if take == 1 {
                    break None;
                }
                take /= 2;
            };
            let seqs: Vec<i64> = pending[..take].iter().map(|(seq, _)| *seq).collect();
            let Some(envelope) = envelope else {
                // Comments are far below the limit; this only guards against an op no receiver would accept.
                tracing::warn!("Dropped a social op that no receiver would accept");
                social.remove_pending(&seqs).await?;
                continue;
            };
            self.pace().await;
            self.transport
                .post_sync_document(&context.layout, SyncMessageKind::Social, &envelope)
                .await?;
            self.runtime.lock().last_post_at = self.now_monotonic();
            // Only after Telegram confirmed it; a crash before this posts the same ops again, which changes nothing.
            social.remove_pending(&seqs).await?;
            self.values.set_int(SPACE_SOCIAL_ANNOUNCED, 1).await?;
            posted += seqs.len() as i64;
        }
    }
}

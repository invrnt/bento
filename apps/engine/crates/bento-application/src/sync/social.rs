//! Likes and comments of a shared space: `.bsoc` documents of its Sync channel (design
//! `space-reactions-comments.md`).
//!
//! The pull applies them in channel order like batches, and keeps `SPACE_SOCIAL_CURSOR` beside its own cursor. A device
//! that has no social cursor yet (a new one, or the first run of a version that knows these documents) reads them from
//! the first message of the channel before it pulls, so an update brings what was said meanwhile. Releases that do not
//! know the suffix never list these documents at all.

use bento_domain::errors::DomainError;
use bento_domain::security::SealPurpose;
use bento_domain::space_crypto::payload_signing_message;
use bento_domain::space_rules::check_signed;
use bento_domain::space_social::{MAX_SOCIAL_DOCUMENT_BYTES, MAX_SOCIAL_OPS, SocialDocument};
use bento_domain::sync::{SyncMessageKind, SyncMessageRef};
use bento_domain::sync_state::SPACE_SOCIAL_CURSOR;
use bento_domain::vault::canonical_json;
use bento_ports::space_social::{SocialSigner, SpaceSocialPort};
use bento_ports::spaces::SpaceRegistryPort as _;
use bento_ports::telegram::VaultTransportPort as _;
use bento_ports::vault::VaultContext;

use crate::sync::EpochFloor;
use crate::sync::engine::{ProcessError, SyncEngine, aad, is_below_floor};
use crate::sync::shared::{SharedSpaceSync, member_of};

fn skip(why: &str) -> ProcessError {
    ProcessError::Skip(why.to_string())
}

impl SyncEngine {
    fn social_of<'a>(shared: &'a SharedSpaceSync) -> Option<&'a dyn SpaceSocialPort> {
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
        let signed = payload_signing_message(&context.space_id, SealPurpose::Social, opened.epoch, &opened.compressed);
        check_signed(
            &registry,
            opened.user_id,
            opened.key_version,
            &signed,
            &opened.signature,
            shared.crypto.verifier(),
        )
        .map_err(|refusal| skip(refusal.as_str()))?;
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
        let result = social
            .apply(&context.space_id, signer, message.message_id, &parsed.document.ops)
            .await?;
        let refused = result.refused + parsed.dropped;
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
        loop {
            let pending = social.pending(&context.space_id, MAX_SOCIAL_OPS).await?;
            if pending.is_empty() {
                return Ok(posted);
            }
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
            posted += seqs.len() as i64;
        }
    }
}

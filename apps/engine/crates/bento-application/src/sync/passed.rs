//! Reading again what this device passed over in the channel of the personal space because it did not know it then:
//!
//! - the entities with secrets (`space_membership`, `space_invite`) while shared spaces were turned off (architecture
//!   `shared-spaces.md` § Personal entities). Without [`SyncEngineOptions::secrets`](super::engine::SyncEngineOptions)
//!   the pull moves its cursor past them;
//! - the fields of the search index added later (`LATER_INDEX_FIELDS`: pets), which an older release drops.
//!
//! No device publishes them again only because this one starts to understand them. So an engine that does writes down
//! how far it read (`SPACE_ENTITIES_READ`, `LATER_FIELDS_READ`); whatever lies between that and the cursor is read once
//! more, for these alone: nothing else of the library is applied, counted or downloaded again.
//!
//! Everybody who updates goes through this once, mostly to find nothing. So it never holds the library back: each pull
//! gives it a few seconds, and a failure leaves it for later.

use bento_domain::errors::{DomainError, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::security::SealPurpose;
use bento_domain::spaces::SpaceKind;
use bento_domain::sync::{
    LATER_INDEX_FIELDS, SyncBatch, SyncEntity, SyncMessageKind, SyncMessageRef, SyncOpKind, SyncOperation,
};
use bento_domain::sync_state::{LATER_FIELDS_READ, SPACE_ENTITIES_READ};
use bento_domain::vault::VaultHeader;
use bento_ports::spaces::is_secret_entity;
use bento_ports::vault::VaultContext;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::engine::{EpochFloor, ProcessError, SyncEngine, aad, is_below_floor};
use super::keys::parse_keys_message;
use super::status::json_int;

/// What is read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Passed {
    Entities,
    Fields,
}

impl Passed {
    pub(super) const ALL: [Self; 2] = [Self::Entities, Self::Fields];

    fn key(self) -> &'static str {
        match self {
            Self::Entities => SPACE_ENTITIES_READ,
            Self::Fields => LATER_FIELDS_READ,
        }
    }

    fn what(self) -> &'static str {
        match self {
            Self::Entities => "what other devices said about shared spaces",
            Self::Fields => "the pets other devices found",
        }
    }

    /// The part of an operation it is about.
    fn part_of(self, mut operation: SyncOperation) -> Option<SyncOperation> {
        match self {
            Self::Entities => is_secret_entity(operation.entity).then_some(operation),
            Self::Fields => {
                if operation.entity != SyncEntity::AssetIndex || operation.kind != SyncOpKind::Upsert {
                    return None;
                }
                operation
                    .fields
                    .retain(|field, _| LATER_INDEX_FIELDS.contains(&field.as_str()));
                (!operation.fields.is_empty()).then_some(operation)
            }
        }
    }
}

/// How far they were read, and the epoch floor there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PassedRead {
    through: i64,
    floor: Option<EpochFloor>,
}

impl PassedRead {
    fn from_json(value: &Value) -> Self {
        Self {
            through: value.get("through").and_then(json_int).unwrap_or(0),
            floor: value.get("floor").and_then(EpochFloor::from_json),
        }
    }

    fn to_json(self) -> Value {
        json!({"through": self.through, "floor": self.floor.map(EpochFloor::to_json)})
    }
}

impl SyncEngine {
    fn reads_passed(&self, context: &VaultContext, passed: Passed) -> bool {
        context.kind == SpaceKind::Personal && (passed == Passed::Fields || self.secrets.is_some())
    }

    async fn passed_read(&self, passed: Passed) -> Result<PassedRead, DomainError> {
        let stored = self.values.get_json(passed.key()).await?;
        Ok(stored.as_ref().map(PassedRead::from_json).unwrap_or_default())
    }

    /// Everything up to `through` was read by an engine that takes these. No effect on one that does not.
    pub(super) async fn note_read(
        &self,
        context: &VaultContext,
        passed: Passed,
        through: i64,
        floor: Option<EpochFloor>,
    ) -> Result<(), DomainError> {
        let read = PassedRead { through, floor };
        if !self.reads_passed(context, passed) || self.passed_read(passed).await? == read {
            return Ok(());
        }
        self.values.set_json(passed.key(), &read.to_json()).await
    }

    /// Whether nothing up to `cursor` is left to read again.
    pub(super) async fn has_read(
        &self,
        context: &VaultContext,
        passed: Passed,
        cursor: i64,
    ) -> Result<bool, DomainError> {
        Ok(!self.reads_passed(context, passed) || self.passed_read(passed).await?.through >= cursor)
    }

    /// Read what was passed over up to `cursor`; `true` once nothing is left. Otherwise (no time left, or a failure)
    /// the next pulls go on where it stopped, and must not note anything as read meanwhile: what they apply is met again
    /// here, which changes nothing, as each field keeps its newest value.
    pub(super) async fn read_passed(
        &self,
        context: &VaultContext,
        passed: Passed,
        cursor: i64,
    ) -> Result<bool, DomainError> {
        if self.has_read(context, passed, cursor).await? {
            return Ok(true);
        }
        if self.now_monotonic() < self.runtime.lock().passed_retry_at[passed as usize] {
            return Ok(false);
        }
        let read = self.passed_read(passed).await?;
        match self.read_passed_until(context, passed, read, cursor).await {
            Ok(done) => Ok(done),
            Err(error) => {
                tracing::warn!("Reading {} will be tried again ({})", passed.what(), error.code);
                let retry_at = self.now_monotonic() + self.policy.passed_retry_seconds;
                self.runtime.lock().passed_retry_at[passed as usize] = retry_at;
                Ok(false)
            }
        }
    }

    /// `false` when the time of this pull ended first.
    async fn read_passed_until(
        &self,
        context: &VaultContext,
        passed: Passed,
        read: PassedRead,
        cursor: i64,
    ) -> Result<bool, DomainError> {
        let PassedRead { mut through, mut floor } = read;
        let deadline = self.now_monotonic() + self.policy.passed_budget_seconds;
        tracing::debug!("Reading {} before this one knew of it", passed.what());
        while through < cursor {
            let refs = self
                .transport
                .list_sync_messages(&context.layout, through, self.policy.list_page_size)
                .await?;
            let full = refs.len() as i64 >= self.policy.list_page_size;
            let messages: Vec<SyncMessageRef> = refs
                .into_iter()
                .filter(|message| message.message_id > through && message.message_id <= cursor)
                .collect();
            for message in &messages {
                match self.passed_batch(context, passed, message, &mut floor).await {
                    Ok(Some(batch)) => self.apply_passed(passed, message, batch).await?,
                    // Nothing for us, or a message that was counted as skipped the first time.
                    Ok(None) | Err(ProcessError::Skip(_)) => {}
                    Err(ProcessError::Fail(error)) => return Err(error),
                }
                if self.now_monotonic() >= deadline && message.message_id < cursor {
                    self.note_read(context, passed, message.message_id, floor).await?;
                    return Ok(false);
                }
            }
            through = match messages.last() {
                Some(last) if full => last.message_id,
                _ => cursor,
            };
            self.note_read(context, passed, through, floor).await?;
            if self.now_monotonic() >= deadline && through < cursor {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn apply_passed(
        &self,
        passed: Passed,
        message: &SyncMessageRef,
        batch: SyncBatch,
    ) -> Result<(), DomainError> {
        match (passed, &self.secrets) {
            (Passed::Entities, Some(secrets)) => {
                secrets.apply(&batch.ops).await?;
            }
            (Passed::Entities, None) => {}
            (Passed::Fields, _) => {
                // The batch itself counts as applied: its later fields go under an id of their own.
                let batch_id = format!("{}+fields", batch.batch_id);
                self.applier
                    .apply_batch_from(&batch_id, message.message_id, &batch.ops, None, None)
                    .await?;
            }
        }
        Ok(())
    }

    /// The batch of a message the pull went past, with only the ops to read again. The epoch floor is raised along the
    /// way as it was then: what the pull refused is refused again.
    async fn passed_batch(
        &self,
        context: &VaultContext,
        passed: Passed,
        message: &SyncMessageRef,
        floor: &mut Option<EpochFloor>,
    ) -> Result<Option<SyncBatch>, ProcessError> {
        if message.edited {
            return Ok(None);
        }
        let epoch = match message.kind {
            SyncMessageKind::Batch => return self.open_passed_batch(context, passed, message, *floor).await,
            SyncMessageKind::Keys => {
                let document = self
                    .download(context, message, self.policy.max_keys_document_bytes)
                    .await?;
                parse_keys_message(&document)
                    .ok()
                    .filter(|keys| keys.vault_id == context.layout.vault_id)
                    .map(|keys| keys.epoch)
            }
            SyncMessageKind::Header => message
                .text
                .as_deref()
                .and_then(|text| VaultHeader::from_json(text).ok())
                .filter(|header| header.vault_id == context.layout.vault_id)
                .filter(|header| self.header_valid(&context.keyring, header))
                .map(|header| header.current_epoch),
            _ => None,
        };
        if let Some(epoch) = epoch
            && context.keyring.keys.contains_key(&epoch)
            && floor.is_none_or(|floor| epoch > floor.epoch)
        {
            *floor = Some(EpochFloor {
                epoch,
                message_id: message.message_id,
            });
        }
        Ok(None)
    }

    async fn open_passed_batch(
        &self,
        context: &VaultContext,
        passed: Passed,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
    ) -> Result<Option<SyncBatch>, ProcessError> {
        if message.created_at < self.published_since(passed) {
            return Ok(None);
        }
        let envelope = self
            .download(context, message, self.policy.max_batch_document_bytes)
            .await?;
        if is_below_floor(&envelope, message.message_id, floor) {
            return Ok(None);
        }
        let opened = self
            .crypto
            .open_json(
                &context.keyring,
                SealPurpose::Sync,
                &envelope,
                aad(context),
                Some(self.policy.max_batch_json_bytes),
            )
            .and_then(|payload| SyncBatch::from_dict(&payload));
        let batch = match opened {
            Ok(batch) => batch,
            Err(error) if error.code == INTEGRITY_FAILED || error.code == VALIDATION_FAILED => return Ok(None),
            Err(error) => return Err(ProcessError::Fail(error)),
        };
        if batch.device_id == context.device.device_id {
            return Ok(None);
        }
        let (operations, _) = self.trusted_ops(batch.ops, message.created_at);
        let ops: Vec<SyncOperation> = operations
            .into_iter()
            .filter_map(|operation| passed.part_of(operation))
            .collect();
        Ok((!ops.is_empty()).then_some(SyncBatch { ops, ..batch }))
    }

    /// Older batches hold none of it: no release published it yet.
    fn published_since(&self, passed: Passed) -> DateTime<Utc> {
        match passed {
            Passed::Entities => self.policy.secret_entities_since,
            Passed::Fields => self.policy.later_fields_since,
        }
    }
}

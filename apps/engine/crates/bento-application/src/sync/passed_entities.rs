//! Reading again the personal entities with secrets (`space_membership`, `space_invite`) that this device passed over
//! while shared spaces were turned off (architecture `shared-spaces.md` § Personal entities).
//!
//! Without [`SyncEngineOptions::secrets`](super::engine::SyncEngineOptions) the pull moves its cursor past them, and no
//! device publishes them again only because this one starts to understand them. So an engine that does writes down how
//! far such an engine read (`SPACE_ENTITIES_READ`); whatever lies between that and the cursor is read once more, for
//! these entities only: nothing of the library is applied, counted or downloaded again.
//!
//! Everybody who updates from a release without shared spaces goes through this once, mostly to find nothing. So it
//! never holds the library back: each pull gives it a few seconds, and a failure leaves it for later.

use bento_domain::errors::{DomainError, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::security::SealPurpose;
use bento_domain::spaces::SpaceKind;
use bento_domain::sync::{SyncBatch, SyncMessageKind, SyncMessageRef, SyncOperation};
use bento_domain::sync_state::SPACE_ENTITIES_READ;
use bento_domain::vault::VaultHeader;
use bento_ports::spaces::{SecretEntitiesPort, is_secret_entity};
use bento_ports::vault::VaultContext;
use serde_json::{Value, json};

use super::engine::{EpochFloor, ProcessError, SyncEngine, aad, is_below_floor};
use super::keys::parse_keys_message;
use super::status::json_int;

/// How far the entities were read, and the epoch floor there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct EntitiesRead {
    through: i64,
    floor: Option<EpochFloor>,
}

impl EntitiesRead {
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
    fn reads_entities(&self, context: &VaultContext) -> bool {
        self.secrets.is_some() && context.kind == SpaceKind::Personal
    }

    async fn entities_read(&self) -> Result<EntitiesRead, DomainError> {
        let stored = self.values.get_json(SPACE_ENTITIES_READ).await?;
        Ok(stored.as_ref().map(EntitiesRead::from_json).unwrap_or_default())
    }

    /// Everything up to `through` was read by an engine that takes these entities. No effect on one that does not.
    pub(super) async fn note_entities_read(
        &self,
        context: &VaultContext,
        through: i64,
        floor: Option<EpochFloor>,
    ) -> Result<(), DomainError> {
        let read = EntitiesRead { through, floor };
        if !self.reads_entities(context) || self.entities_read().await? == read {
            return Ok(());
        }
        self.values.set_json(SPACE_ENTITIES_READ, &read.to_json()).await
    }

    /// Read what was passed over up to `cursor`; `true` once nothing is left. Otherwise (no time left, or a failure)
    /// the next pulls go on where it stopped, and must not note anything as read meanwhile: what they apply is met again
    /// here, which changes nothing, as each field keeps its newest value.
    pub(super) async fn read_passed_entities(&self, context: &VaultContext, cursor: i64) -> Result<bool, DomainError> {
        let Some(secrets) = self.secrets.as_ref().filter(|_| self.reads_entities(context)) else {
            return Ok(true);
        };
        let read = self.entities_read().await?;
        if read.through >= cursor {
            return Ok(true);
        }
        if self.now_monotonic() < self.runtime.lock().passed_entities_retry_at {
            return Ok(false);
        }
        match self.read_passed_until(context, secrets.as_ref(), read, cursor).await {
            Ok(done) => Ok(done),
            Err(error) => {
                tracing::warn!(
                    "Reading what other devices said about shared spaces will be tried again ({})",
                    error.code
                );
                let retry_at = self.now_monotonic() + self.policy.passed_entities_retry_seconds;
                self.runtime.lock().passed_entities_retry_at = retry_at;
                Ok(false)
            }
        }
    }

    /// `false` when the time of this pull ended first.
    async fn read_passed_until(
        &self,
        context: &VaultContext,
        secrets: &dyn SecretEntitiesPort,
        read: EntitiesRead,
        cursor: i64,
    ) -> Result<bool, DomainError> {
        let EntitiesRead { mut through, mut floor } = read;
        let deadline = self.now_monotonic() + self.policy.passed_entities_budget_seconds;
        tracing::debug!("Reading what other devices said about shared spaces before this one knew of them");
        while through < cursor {
            let refs = self
                .transport
                .list_sync_messages(&context.layout, through, self.policy.list_page_size)
                .await?;
            let full = refs.len() as i64 >= self.policy.list_page_size;
            let passed: Vec<SyncMessageRef> = refs
                .into_iter()
                .filter(|message| message.message_id > through && message.message_id <= cursor)
                .collect();
            for message in &passed {
                let operations = match self.passed_operations(context, message, &mut floor).await {
                    Ok(operations) => operations,
                    // The first time it was counted.
                    Err(ProcessError::Skip(_)) => Vec::new(),
                    Err(ProcessError::Fail(error)) => return Err(error),
                };
                if !operations.is_empty() {
                    secrets.apply(&operations).await?;
                }
                if self.now_monotonic() >= deadline && message.message_id < cursor {
                    self.note_entities_read(context, message.message_id, floor).await?;
                    return Ok(false);
                }
            }
            through = match passed.last() {
                Some(last) if full => last.message_id,
                _ => cursor,
            };
            self.note_entities_read(context, through, floor).await?;
            if self.now_monotonic() >= deadline && through < cursor {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The ops of these entities in a message the pull went past. The epoch floor is raised along the way as it was
    /// then: what the pull refused is refused again.
    async fn passed_operations(
        &self,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: &mut Option<EpochFloor>,
    ) -> Result<Vec<SyncOperation>, ProcessError> {
        if message.edited {
            return Ok(Vec::new());
        }
        let epoch = match message.kind {
            SyncMessageKind::Batch => return self.passed_batch(context, message, *floor).await,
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
        Ok(Vec::new())
    }

    async fn passed_batch(
        &self,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
    ) -> Result<Vec<SyncOperation>, ProcessError> {
        if message.created_at < self.policy.secret_entities_since {
            return Ok(Vec::new());
        }
        let envelope = self
            .download(context, message, self.policy.max_batch_document_bytes)
            .await?;
        if is_below_floor(&envelope, message.message_id, floor) {
            return Ok(Vec::new());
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
            Err(error) if error.code == INTEGRITY_FAILED || error.code == VALIDATION_FAILED => return Ok(Vec::new()),
            Err(error) => return Err(ProcessError::Fail(error)),
        };
        if batch.device_id == context.device.device_id {
            return Ok(Vec::new());
        }
        let (mut operations, _) = self.trusted_ops(batch.ops, message.created_at);
        operations.retain(|operation| is_secret_entity(operation.entity));
        Ok(operations)
    }
}

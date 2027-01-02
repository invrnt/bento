//! `SyncApplyPort`: remote ops and snapshot states applied to local tables with field-level LWW.
//!
//! Every batch is applied in one `sync_apply` transaction (raw SQL on a connection without session hooks, so it is
//! never captured). Foreign keys are off for that connection so ops referencing entities this device does not have
//! yet are applied as-is (readers treat unknown parents as root); purges therefore mirror the schema's `ON DELETE`
//! actions explicitly. Search index writes for `asset_index` ops run after the commit and are journaled in
//! `sync_state` for crash recovery.
//!
//! Remote clocks are bounded (architecture § Operations): ops and snapshot clocks that are malformed or ahead of the
//! local clock by more than the allowed skew are skipped (the engine applies the stricter Sync message date bound
//! first), and stored clocks beyond that bound are treated as absent and overwritten.
//!
//! The device registry is the trust anchor of key grants (architecture § Devices): a registered `public_key` never
//! changes, this device's own row only takes `removed_at` from peers, devices are never purged remotely, a device
//! removed by an accepted keys message is never re-activated, and rows first seen through sync are flagged for
//! review (`introduced_by`, `first_seen_at`, `reviewed_at` are device-local).
//!
//! An applier works for one space (`space_id`): its applied batches, field clocks, purge tombstones and space-scoped
//! state are that space's, rows it creates belong to it, and `device` ops apply only in the personal space (the
//! device registry is the personal vault's). An op that would change a local row of another space (or attach data to
//! another space's asset or album) is a cross-space reference and is skipped without recording clocks.
//!
//! Shared spaces (`shared-spaces.md` § Who may write what): signed batches go through `apply_signed_batch`, which
//! checks every op with `space_rules::authorize_op` inside the transaction and derives the attribution columns; the
//! `space` and `member` entities are written by `space_apply`. `space_membership` / `space_invite` are never applied
//! here (the engine keeps them with their secrets).
//!
//! Purges are final, except those of the dated folders of a shared space, whose ids every device derives from the date:
//! a creation newer than the purge brings one back. Their tombstone stays and only its clock counts: the folder is
//! purged while the clock of its `created_at` is not above it, and nothing at or below it (ops, snapshot fields, items
//! placed in the folder) applies any more. What was placed in it later waits at the root for the folder
//! (`placements.rs`). So the outcome is the same in any order of arrival. Once a dated folder was purged, only the owner
//! purges it again: who made it since depends on what each device saw first.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_domain::ids::{is_entity_id, is_remote_blob_id};
use bento_domain::photo_layout::is_photo_folder_id;
use bento_domain::space_rules::{self, OpTarget, Registry, is_attributed};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use bento_domain::sync_merge::{DEFAULT_CYCLE_LIMIT, cycle_breaker, find_folder_cycle};
use bento_domain::sync_state::{BOOTSTRAP, LAST_NOTICE, PENDING_INDEX_PREFIX, REMOVED_DEVICES};
use bento_domain::telegram::is_same_channel;
use bento_ports::indexing::SyncIndexTriggerPort;
use bento_ports::sync::{
    AttributionRow, EntityState, EntityStateStream, PurgedEntry, SignedApply, SyncApplyPort, SyncOutboxPort,
};

use crate::db::engine::Database;
use crate::db::exif_repair::repair_asset;
use crate::db::models::{JsonDumpStyle, dump_json};
use crate::repositories::space_filter::release_foreign_children;
use crate::spaces::trash_seen;

use super::files_channel::files_channel_id;
use super::index_data::AssetIndexData;
use super::mapping::BlobPartRow;
use super::mapping::{
    ALBUM_ITEM, ASSET, ASSET_IDS_FIELD, ASSET_SOURCE, BLOB, PARTS_FIELD, REMOTE_OBJECT_KEY_PREFIX, REMOVED_FIELD, Row,
    TELEGRAM_BACKEND, TrackedModel, asset_ids_from_wire, by_entity, col, col_text, fetch_by_columns, fetch_row,
    format_datetime, from_wire, parse_db_datetime, parts_from_wire, query_rows, split_album_item_key,
    split_composite_key, to_db_datetime,
};
use super::placements::{self, Placement, parent_field};
use super::records::{
    HlcCursor, Now, NowMs, get_state, internal_error, load_capture_config, load_field_clocks, put_state, run_blocking,
    session_scope, sql_error, system_now_fn, system_now_ms_fn, trusted_clock, validation_failed,
};
use super::space_apply;
use super::store::record_op;

const LOGGER: &str = "bento.sync.apply";

pub const UNNAMED: &str = "Sin nombre";
/// `introduced_by` of device rows created from data whose sending device is unknown.
pub const UNKNOWN_SOURCE: &str = "sync";
const SNAPSHOT_CHUNK: usize = 500;
const ASSET_SCOPED: [SyncEntity; 4] = [
    SyncEntity::AssetIndex,
    SyncEntity::Thumbnail,
    SyncEntity::AlbumItem,
    SyncEntity::AssetSource,
];
/// `json.dumps(value, sort_keys=True)`.
const SORTED_JSON: JsonDumpStyle = JsonDumpStyle {
    sort_keys: true,
    ..JsonDumpStyle::DEFAULT
};

/// Internal code of a recorded signed batch that a refused op rolled back (never leaves this module).
const ROLLED_BACK: &str = "signed_batch_rolled_back";

/// Non-nullable columns: a null wire value is ignored instead of breaking the transaction.
fn required(entity: &SyncEntity) -> &'static [&'static str] {
    match entity {
        SyncEntity::Folder => &["name", "created_at"],
        SyncEntity::Asset => &[
            "kind",
            "mode",
            "filename",
            "original_filename",
            "mime_type",
            "size_bytes",
            "sha256",
            "favorite",
            "created_at",
            "placement",
            "rotation",
        ],
        SyncEntity::Album => &["title", "created_at"],
        SyncEntity::Blob => &["kind", "size_bytes", "encryption_mode", "format_version"],
        SyncEntity::Thumbnail => &["asset_id"],
        SyncEntity::ThumbnailPack => &["entry_count", "created_at"],
        SyncEntity::Device => &["name", "platform", "public_key", "added_at"],
        SyncEntity::AssetSource => &["asset_id", "device_id", "kind", "label", "added_at"],
        SyncEntity::Person => &["hidden", "created_at"],
        _ => &[],
    }
}

/// What one apply transaction leaves for after its commit (index writes, indexing triggers).
#[derive(Debug, Default)]
struct ApplyOutcome {
    applied: i64,
    touched_assets: HashSet<String>,
    preview_assets: HashSet<String>,
    text_updated_assets: HashSet<String>,
    embedded_assets: HashSet<String>,
    index_work: BTreeMap<String, Map<String, Value>>,
    purged_assets: Vec<String>,
}

impl ApplyOutcome {
    fn anything_touched(&self) -> bool {
        !(self.touched_assets.is_empty()
            && self.preview_assets.is_empty()
            && self.text_updated_assets.is_empty()
            && self.embedded_assets.is_empty())
    }
}

#[derive(Clone)]
pub struct SQLiteSyncApplier {
    db: Database,
    space_id: String,
    index: Option<Arc<AssetIndexData>>,
    on_applied: Option<Arc<dyn SyncIndexTriggerPort>>,
    now_ms: NowMs,
    now: Now,
}

impl SQLiteSyncApplier {
    /// Defaults: `space_id = PERSONAL_SPACE_ID`, `index = None`, `on_applied = None`, system clocks.
    pub fn new(
        db: Database,
        space_id: &str,
        index: Option<Arc<AssetIndexData>>,
        on_applied: Option<Arc<dyn SyncIndexTriggerPort>>,
    ) -> Self {
        Self::with_clock(db, space_id, index, on_applied, system_now_ms_fn(), system_now_fn())
    }

    pub fn with_clock(
        db: Database,
        space_id: &str,
        index: Option<Arc<AssetIndexData>>,
        on_applied: Option<Arc<dyn SyncIndexTriggerPort>>,
        now_ms: NowMs,
        now: Now,
    ) -> Self {
        Self {
            db,
            space_id: space_id.to_owned(),
            index,
            on_applied,
            now_ms,
            now,
        }
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    /// Index journal key (device-wide `sync_state`); other spaces get their own names so concurrent loops never
    /// overwrite each other's journals.
    fn journal_key(&self, name: &str) -> String {
        if self.space_id == PERSONAL_SPACE_ID {
            format!("{PENDING_INDEX_PREFIX}{name}")
        } else {
            format!("{PENDING_INDEX_PREFIX}{}/{name}", self.space_id)
        }
    }

    /// `apply_batch(batch_id, message_id, operations)` without the keyword-only `sender`/`sent_at`.
    pub async fn apply_batch(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
    ) -> Result<i64, DomainError> {
        self.apply_batch_from(batch_id, message_id, operations, None, None)
            .await
    }

    /// `apply_batch(..., sender=..., sent_at=...)`: `sender` is the batch's device (its `last_seen_at` moves to
    /// `sent_at`, else now) and the `introduced_by` of device rows the batch creates.
    pub async fn apply_batch_from(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
        sender: Option<&str>,
        sent_at: Option<DateTime<Utc>>,
    ) -> Result<i64, DomainError> {
        self.recover_pending_index().await?;
        let journal = self.journal_key(batch_id);
        let mut sorted: Vec<SyncOperation> = operations.to_vec();
        sorted.sort_by(|left, right| left.hlc.cmp(&right.hlc));
        let (space, batch_id_owned, sender) = (self.space_id.clone(), batch_id.to_owned(), sender.map(str::to_owned));
        let (now_ms, now, journal_owned) = (self.now_ms.clone(), self.now.clone(), journal.clone());
        let outcome = run_blocking(&self.db, move |db| {
            apply_session(db, |conn| {
                let applied_before = conn
                    .query_row(
                        "SELECT 1 FROM sync_applied_batches WHERE space_id = ? AND batch_id = ?",
                        [&space, &batch_id_owned],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(sql_error)?;
                if applied_before.is_some() {
                    return Ok(None);
                }
                let mut context = ApplyContext::new(conn, &space, now_ms, now.clone(), sender.clone(), false)?;
                let mut applied = 0;
                for operation in &sorted {
                    applied += context.apply_op(operation)?;
                }
                if let Some(sender) = &sender {
                    let at = sent_at.unwrap_or(context.now);
                    context.mark_seen(sender, at)?;
                }
                context.finish(&journal_owned)?;
                conn.execute(
                    "INSERT INTO sync_applied_batches (space_id, batch_id, message_id, applied_at) VALUES (?, ?, ?, ?)",
                    rusqlite::params![space, batch_id_owned, message_id, to_db_datetime(&now())],
                )
                .map_err(sql_error)?;
                Ok(Some(context.into_outcome(applied)))
            })
        })
        .await?;
        let Some(outcome) = outcome else {
            return Ok(0);
        };
        self.after_batch(batch_id, &journal, &outcome).await?;
        Ok(outcome.applied)
    }

    /// Shared spaces: a batch whose signature the engine verified, from `signer` (an active member of `registry`).
    ///
    /// Same transaction, ordering and dedupe as `apply_batch_from`. Each op is first checked with
    /// `space_rules::authorize_op` against what this transaction sees (earlier ops of the batch included); a refused
    /// op leaves nothing behind (no clocks, no tombstone, no index work). Accepted upserts of folders, assets and
    /// albums then get their attribution (`space_rules::attribution`).
    pub async fn apply_signed_batch(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
        signer: i64,
        registry: &Registry,
    ) -> Result<SignedApply, DomainError> {
        self.signed_batch(batch_id, message_id, operations, signer, registry, false)
            .await
    }

    /// Shared spaces, this person's own writes: `apply_signed_batch` and queue the ops in this space's outbox in the
    /// same transaction. When any op is refused, nothing is applied or queued (the refusals are returned).
    pub async fn apply_and_record_signed_batch(
        &self,
        batch_id: &str,
        operations: &[SyncOperation],
        signer: i64,
        registry: &Registry,
    ) -> Result<SignedApply, DomainError> {
        self.signed_batch(batch_id, 0, operations, signer, registry, true).await
    }

    async fn signed_batch(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
        signer: i64,
        registry: &Registry,
        record: bool,
    ) -> Result<SignedApply, DomainError> {
        if self.space_id == PERSONAL_SPACE_ID {
            return Err(validation_failed("Signed batches belong to shared spaces"));
        }
        self.recover_pending_index().await?;
        let journal = self.journal_key(batch_id);
        let rolled_back: Arc<std::sync::Mutex<Vec<(String, space_rules::OpRefusal)>>> = Arc::default();
        let refusals = rolled_back.clone();
        let queued = operations.to_vec();
        let mut sorted: Vec<SyncOperation> = operations.to_vec();
        sorted.sort_by(|left, right| left.hlc.cmp(&right.hlc));
        let (space, batch_id_owned, registry) = (self.space_id.clone(), batch_id.to_owned(), registry.clone());
        let (now_ms, now, journal_owned) = (self.now_ms.clone(), self.now.clone(), journal.clone());
        let (now_ms_record, now_record) = (self.now_ms.clone(), self.now.clone());
        let result = run_blocking(&self.db, move |db| {
            apply_session(db, |conn| {
                let applied_before = conn
                    .query_row(
                        "SELECT 1 FROM sync_applied_batches WHERE space_id = ? AND batch_id = ?",
                        [&space, &batch_id_owned],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(sql_error)?;
                if applied_before.is_some() {
                    return Ok(None);
                }
                let mut context = ApplyContext::new(conn, &space, now_ms, now.clone(), None, false)?;
                let mut applied = 0;
                let mut refused = Vec::new();
                for operation in &sorted {
                    let target = context.op_target(operation)?;
                    if let Err(reason) = space_rules::authorize_op(operation, signer, &registry, &target) {
                        refused.push((operation.op_id.clone(), reason));
                        continue;
                    }
                    applied += context.apply_signed_op(operation, signer)?;
                }
                if record {
                    if !refused.is_empty() {
                        *refusals.lock().expect("refusals") = refused;
                        return Err(DomainError::simple(ROLLED_BACK, "A refused op rolled the batch back"));
                    }
                    for operation in &queued {
                        record_op(conn, &space, operation, now_ms_record.clone(), now_record.clone())?;
                    }
                }
                context.finish(&journal_owned)?;
                conn.execute(
                    "INSERT INTO sync_applied_batches (space_id, batch_id, message_id, applied_at) VALUES (?, ?, ?, ?)",
                    rusqlite::params![space, batch_id_owned, message_id, to_db_datetime(&now())],
                )
                .map_err(sql_error)?;
                Ok(Some((context.into_outcome(applied), refused)))
            })
        })
        .await;
        let result = match result {
            Err(error) if error.code == ROLLED_BACK => {
                let refused = std::mem::take(&mut *rolled_back.lock().expect("refusals"));
                return Ok(SignedApply { applied: 0, refused });
            }
            other => other?,
        };
        let Some((outcome, refused)) = result else {
            return Ok(SignedApply::default());
        };
        self.after_batch(batch_id, &journal, &outcome).await?;
        Ok(SignedApply {
            applied: outcome.applied,
            refused,
        })
    }

    /// Shared spaces: the attribution columns of an owner-signed snapshot, for the rows that exist in this space.
    pub async fn apply_attribution(&self, rows: &[AttributionRow]) -> Result<(), DomainError> {
        if self.space_id == PERSONAL_SPACE_ID || rows.is_empty() {
            return Ok(());
        }
        let (space, rows) = (self.space_id.clone(), rows.to_vec());
        run_blocking(&self.db, move |db| {
            apply_session(db, |conn| {
                for row in &rows {
                    space_apply::set_attribution(conn, &space, row)?;
                }
                Ok(())
            })
        })
        .await
    }

    /// Captured rows carry no author: name this person in those the creations of a batch of theirs introduce, unless
    /// somebody else's batch named its signer first, and in those they trash.
    pub async fn record_own_creations(&self, operations: &[SyncOperation], user_id: i64) -> Result<(), DomainError> {
        let created: Vec<(SyncEntity, String, String)> = operations
            .iter()
            .filter(|op| is_creation(op))
            .map(|op| (op.entity, op.entity_id.clone(), op.hlc.clone()))
            .collect();
        let trashed: Vec<SyncOperation> = operations
            .iter()
            .filter(|op| {
                is_attributed(op.entity) && op.kind == SyncOpKind::Upsert && op.fields.contains_key("deleted_at")
            })
            .cloned()
            .collect();
        if self.space_id == PERSONAL_SPACE_ID || (created.is_empty() && trashed.is_empty()) {
            return Ok(());
        }
        let space = self.space_id.clone();
        let (now_ms, now) = (self.now_ms.clone(), self.now.clone());
        run_blocking(&self.db, move |db| {
            apply_session(db, |conn| {
                let mut context = ApplyContext::new(conn, &space, now_ms, now, None, true)?;
                for (entity, entity_id, hlc) in &created {
                    let purge = context.last_dated_purge(entity, entity_id)?;
                    // Purged since: it did not create the folder that is here now.
                    if purge.as_ref().is_some_and(|purge| hlc <= purge) {
                        continue;
                    }
                    space_apply::claim_unattributed(conn, &space, entity, entity_id, user_id)?;
                    context.put_back(entity, entity_id)?;
                }
                context.repair_folders()?;
                for operation in &trashed {
                    space_apply::claim_deletion(conn, &space, operation, user_id)?;
                }
                Ok(())
            })
        })
        .await
    }

    /// After a batch committed: its journaled index writes, then the post-sync indexing trigger.
    async fn after_batch(&self, batch_id: &str, journal: &str, outcome: &ApplyOutcome) -> Result<(), DomainError> {
        self.write_index(journal, &outcome.index_work, &outcome.purged_assets)
            .await?;
        if let Some(trigger) = &self.on_applied {
            if outcome.anything_touched() {
                let result = trigger
                    .on_batch_applied(
                        &outcome.touched_assets,
                        &outcome.preview_assets,
                        &outcome.text_updated_assets,
                        &outcome.embedded_assets,
                    )
                    .await;
                // The post-sync indexing trigger must not fail an applied batch.
                if let Err(err) = result {
                    tracing::warn!(
                        target: LOGGER,
                        "Post-sync indexing trigger failed for batch {batch_id}: {}",
                        err.message
                    );
                }
            }
        }
        Ok(())
    }

    /// `source` is the snapshot's creator; device rows it introduces count as already reviewed.
    pub async fn apply_snapshot(
        &self,
        mut states: EntityStateStream<'_>,
        purged: &[PurgedEntry],
        source: Option<&str>,
    ) -> Result<i64, DomainError> {
        self.recover_pending_index().await?;
        let journal = self.journal_key("snapshot-purged");
        let (space, purged_owned, source_owned) = (self.space_id.clone(), purged.to_vec(), source.map(str::to_owned));
        let (now_ms, now, journal_owned) = (self.now_ms.clone(), self.now.clone(), journal.clone());
        let outcome = run_blocking(&self.db, move |db| {
            apply_session(db, |conn| {
                let mut context = ApplyContext::new(conn, &space, now_ms, now, source_owned, true)?;
                for (entity, entity_id, hlc) in &purged_owned {
                    // A newer release's entity: nothing of it is stored here.
                    let Ok(entity) = SyncEntity::from_str(entity) else {
                        tracing::info!(target: LOGGER, "Skipped a snapshot tombstone of an unknown entity");
                        continue;
                    };
                    context.apply_tombstone(entity, entity_id, hlc)?;
                }
                context.finish(&journal_owned)?;
                Ok(context.into_outcome(0))
            })
        })
        .await?;
        self.write_index(&journal, &outcome.index_work, &outcome.purged_assets)
            .await?;

        let mut applied = 0;
        let mut chunk: Vec<EntityState> = Vec::new();
        while let Some(state) = states.next().await {
            chunk.push(state?);
            if chunk.len() >= SNAPSHOT_CHUNK {
                applied += self.apply_states(std::mem::take(&mut chunk), source).await?;
            }
        }
        if !chunk.is_empty() {
            applied += self.apply_states(chunk, source).await?;
        }
        if let Some(trigger) = &self.on_applied {
            // The post-sync indexing trigger must not fail an applied snapshot.
            if let Err(err) = trigger.on_snapshot_applied().await {
                tracing::warn!(target: LOGGER, "Post-sync indexing trigger failed after snapshot: {}", err.message);
            }
        }
        Ok(applied)
    }

    async fn apply_states(&self, states: Vec<EntityState>, source: Option<&str>) -> Result<i64, DomainError> {
        let journal = self.journal_key("snapshot");
        let (space, source_owned) = (self.space_id.clone(), source.map(str::to_owned));
        let (now_ms, now, journal_owned) = (self.now_ms.clone(), self.now.clone(), journal.clone());
        let outcome = run_blocking(&self.db, move |db| {
            apply_session(db, |conn| {
                let mut context = ApplyContext::new(conn, &space, now_ms, now, source_owned, true)?;
                let mut applied = 0;
                for state in &states {
                    applied += context.apply_state(state)?;
                }
                context.finish(&journal_owned)?;
                Ok(context.into_outcome(applied))
            })
        })
        .await?;
        self.write_index(&journal, &outcome.index_work, &outcome.purged_assets)
            .await?;
        Ok(outcome.applied)
    }

    /// Finish search index writes journaled by a batch whose process stopped right after committing.
    ///
    /// Journals of every space are recovered: index writes are device-wide and idempotent.
    pub async fn recover_pending_index(&self) -> Result<(), DomainError> {
        let journals: Vec<(String, String)> = run_blocking(&self.db, |db| {
            session_scope(db, |conn| {
                let mut statement = conn
                    .prepare("SELECT key, value FROM sync_state WHERE substr(key, 1, ?) = ? ORDER BY key")
                    .map_err(sql_error)?;
                let rows = statement
                    .query_map(
                        rusqlite::params![PENDING_INDEX_PREFIX.chars().count() as i64, PENDING_INDEX_PREFIX],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .map_err(sql_error)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(sql_error)
            })
        })
        .await?;
        for (key, value) in journals {
            let (work, purged) = parse_journal(&value).unwrap_or_default();
            self.write_index(&key, &work, &purged).await?;
        }
        Ok(())
    }

    async fn write_index(
        &self,
        journal_key: &str,
        work: &BTreeMap<String, Map<String, Value>>,
        purged: &[String],
    ) -> Result<(), DomainError> {
        if let Some(index) = &self.index {
            for (asset_id, fields) in work {
                index.write(asset_id, fields).await?;
            }
            for asset_id in purged {
                index.remove(asset_id).await?;
            }
        }
        let key = journal_key.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                conn.execute("DELETE FROM sync_state WHERE key = ?", [&key])
                    .map(|_| ())
                    .map_err(sql_error)
            })
        })
        .await
    }
}

#[async_trait]
impl SyncApplyPort for SQLiteSyncApplier {
    async fn apply_batch(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
    ) -> Result<i64, DomainError> {
        SQLiteSyncApplier::apply_batch(self, batch_id, message_id, operations).await
    }

    async fn apply_snapshot(
        &self,
        states: EntityStateStream<'_>,
        purged: &[PurgedEntry],
        source: Option<&str>,
    ) -> Result<i64, DomainError> {
        SQLiteSyncApplier::apply_snapshot(self, states, purged, source).await
    }
}

/// `{"index": {asset_id: fields}, "purged": [asset_id]}`; `None` when the journal is malformed.
#[allow(clippy::type_complexity)]
/// Asset fields from a peer that still runs the engine that stored EXIF text tags as lists: the EXIF is
/// normalized and the derived fields the op carries are recomputed from it, like the catalog repair does
/// (`db::exif_repair`). `None` when there is nothing to repair. Only fields already in the op are written, so the
/// field clocks stay those of the op.
fn repair_asset_fields(fields: &Map<String, Value>) -> Option<Map<String, Value>> {
    let Some(Value::Object(exif)) = fields.get("exif") else {
        return None;
    };
    let taken_source = fields.get("taken_source").and_then(Value::as_str);
    let created_at = fields
        .get("created_at")
        .and_then(|value| super::mapping::parse_datetime(value).ok().flatten());
    let repaired = repair_asset(exif, taken_source, created_at)?;
    let mut out = fields.clone();
    out.insert("exif".to_owned(), Value::Object(repaired.exif));
    if let Some((lat, lon)) = repaired.gps {
        for (name, value) in [("gps_lat", lat), ("gps_lon", lon)] {
            if out.contains_key(name) {
                out.insert(name.to_owned(), json!(value));
            }
        }
    }
    if let Some(capture) = repaired.capture {
        let all_present = ["taken_at", "taken_offset_min", "taken_local", "taken_source"]
            .iter()
            .all(|name| out.contains_key(*name));
        if all_present {
            out.insert("taken_at".to_owned(), json!(format_datetime(&capture.taken_at)));
            out.insert("taken_offset_min".to_owned(), json!(capture.offset_min));
            out.insert("taken_local".to_owned(), json!(capture.taken_local));
            out.insert("taken_source".to_owned(), json!(capture.source.as_str()));
        }
    }
    Some(out)
}

fn parse_journal(value: &str) -> Option<(BTreeMap<String, Map<String, Value>>, Vec<String>)> {
    let data: Value = serde_json::from_str(value).ok()?;
    let object = data.as_object()?;
    let mut work = BTreeMap::new();
    match object.get("index") {
        None => {}
        Some(Value::Object(index)) => {
            for (asset_id, fields) in index {
                work.insert(asset_id.clone(), fields.as_object()?.clone());
            }
        }
        Some(_) => return None,
    }
    let mut purged = Vec::new();
    match object.get("purged") {
        None => {}
        Some(Value::Array(items)) => {
            for item in items {
                purged.push(bento_domain::sync_codec::display_str(item));
            }
        }
        Some(_) => return None,
    }
    Some((work, purged))
}

/// One apply transaction: `PRAGMA foreign_keys=OFF` on a pooled connection, an IMMEDIATE transaction committed when
/// `f` succeeds (rolled back otherwise), and foreign keys back on before the connection returns to the pool.
fn apply_session<T>(db: &Database, f: impl FnOnce(&Connection) -> Result<T, DomainError>) -> Result<T, DomainError> {
    let mut connection = db.acquire().map_err(DomainError::from)?;
    connection.execute_batch("PRAGMA foreign_keys=OFF").map_err(sql_error)?;
    let result = (|| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let value = f(&transaction)?;
        transaction.commit().map_err(sql_error)?;
        Ok(value)
    })();
    if let Err(err) = connection.execute_batch("PRAGMA foreign_keys=ON") {
        tracing::warn!(target: LOGGER, "Could not turn foreign keys back on after a sync apply: {err}");
        return Err(sql_error(err));
    }
    result
}

type EntityKey = (String, String);

/// State of one apply transaction.
struct ApplyContext<'c> {
    conn: &'c Connection,
    space_id: String,
    personal: bool,
    now: DateTime<Utc>,
    now_text: String,
    at_ms: i64,
    device_id: Option<String>,
    hlc: Option<HlcCursor<'c>>,
    source: Option<String>,
    /// Who signed the op being applied (shared spaces, ops only).
    signer: Option<i64>,
    /// The Files channel of the space, once read.
    files_channel: Option<Option<i64>>,
    reviewed: bool,
    removed_devices: Option<HashSet<String>>,
    clocks: HashMap<EntityKey, BTreeMap<String, String>>,
    purged: HashMap<EntityKey, bool>,
    /// Folder id → clock of its last purge, for the dated folders of a shared space (`None`: any other, or never).
    dated_purges: HashMap<String, Option<String>>,
    max_hlc: String,
    touched_folders: BTreeSet<String>,
    outcome: ApplyOutcome,
    notices: Vec<Value>,
}

impl<'c> ApplyContext<'c> {
    fn new(
        conn: &'c Connection,
        space_id: &str,
        now_ms: NowMs,
        now: Now,
        source: Option<String>,
        reviewed: bool,
    ) -> Result<Self, DomainError> {
        let current = now();
        let at_ms = now_ms();
        let config = load_capture_config(conn)?;
        let device_id = config.as_ref().map(|config| config.device_id.clone());
        let hlc = config
            .as_ref()
            .map(|config| HlcCursor::new(conn, &config.device_id, now_ms.clone(), now.clone()));
        // Devices first seen in a snapshot or while bootstrapping predate this device: nothing to review.
        let reviewed = reviewed || get_state(conn, BOOTSTRAP, space_id)?.is_some();
        Ok(Self {
            conn,
            space_id: space_id.to_owned(),
            personal: space_id == PERSONAL_SPACE_ID,
            now_text: to_db_datetime(&current),
            now: current,
            at_ms,
            device_id,
            hlc,
            source,
            signer: None,
            files_channel: None,
            reviewed,
            removed_devices: None,
            clocks: HashMap::new(),
            purged: HashMap::new(),
            dated_purges: HashMap::new(),
            max_hlc: String::new(),
            touched_folders: BTreeSet::new(),
            outcome: ApplyOutcome::default(),
            notices: Vec::new(),
        })
    }

    fn into_outcome(self, applied: i64) -> ApplyOutcome {
        ApplyOutcome {
            applied,
            ..self.outcome
        }
    }

    // Ops

    fn apply_op(&mut self, operation: &SyncOperation) -> Result<i64, DomainError> {
        Ok(self.apply_op_fields(operation)?.0)
    }

    /// `apply_op`, plus the fields that won LWW and were written (empty for purges).
    fn apply_op_fields(&mut self, operation: &SyncOperation) -> Result<(i64, BTreeSet<String>), DomainError> {
        if !self.in_scope(&operation.entity) {
            return Ok((0, BTreeSet::new()));
        }
        if !self.trusted(&operation.hlc) {
            tracing::warn!(
                target: LOGGER,
                "Integrity: skipped a {} op whose clock runs ahead of this device",
                operation.entity.as_str()
            );
            return Ok((0, BTreeSet::new()));
        }
        if !is_valid_key(&operation.entity, &operation.entity_id) {
            tracing::warn!(target: LOGGER, "Integrity: skipped a {} op with a malformed id", operation.entity.as_str());
            return Ok((0, BTreeSet::new()));
        }
        self.observe(&operation.hlc);
        let goes_on = match self.last_dated_purge(&operation.entity, &operation.entity_id)? {
            // It may be the newer one.
            Some(_) if operation.kind == SyncOpKind::Purge => true,
            Some(purge) if operation.hlc <= purge => false,
            Some(_) if is_creation(operation) && creates_folder(operation.fields.get("created_at")) => true,
            _ => !self.is_purged(&operation.entity, &operation.entity_id)?,
        };
        if !goes_on {
            return Ok((0, BTreeSet::new()));
        }
        if operation.kind == SyncOpKind::Purge {
            if operation.entity == SyncEntity::Device {
                tracing::warn!(target: LOGGER, "Integrity: ignored a remote purge of a registered device");
                return Ok((0, BTreeSet::new()));
            }
            if space_apply::is_space_entity(&operation.entity) {
                tracing::warn!(target: LOGGER, "Integrity: ignored a remote purge of a {}", operation.entity.as_str());
                return Ok((0, BTreeSet::new()));
            }
            let purged = self.purge(&operation.entity, &operation.entity_id, &operation.hlc)?;
            return Ok((purged, BTreeSet::new()));
        }
        let clocks = self.clock_rows(&operation.entity, &operation.entity_id)?;
        let mut accepted: Map<String, Value> = operation
            .fields
            .iter()
            .filter(|(name, _)| self.local_clock(&clocks, name).as_str() < operation.hlc.as_str())
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        if accepted.is_empty() {
            return Ok((0, BTreeSet::new()));
        }
        self.leave_purged_parent(&operation.entity, &operation.entity_id, &mut accepted, &operation.hlc)?;
        let written = self.write(&operation.entity, &operation.entity_id, &accepted)?;
        for name in &written {
            self.set_clock(&operation.entity, &operation.entity_id, name, &operation.hlc)?;
        }
        self.put_back(&operation.entity, &operation.entity_id)?;
        Ok((written.len() as i64, written))
    }

    /// An op of a signed batch that `authorize_op` accepted, with its attribution.
    ///
    /// `created`: the row was absent before the op and present after it. `deleted_at` counts as applied when the
    /// write reports it: only fields that won LWW (op HLC above the stored field clock), converted cleanly and landed
    /// on a row of this space are reported, so a stale trash or restore never moves `deleted_by_user_id`.
    ///
    /// A creation that meets a row without an author names its signer, whatever its fields did: this device made the
    /// same item (a dated folder) and has not posted it, or its own batch comes later in the channel. The first
    /// creation in the channel decides on every device.
    fn apply_signed_op(&mut self, operation: &SyncOperation, signer: i64) -> Result<i64, DomainError> {
        let attributed = is_attributed(operation.entity) && operation.kind == SyncOpKind::Upsert;
        let existed = attributed && self.exists(&operation.entity, &operation.entity_id)?;
        self.signer = Some(signer);
        let result = self.apply_op_fields(operation);
        self.signer = None;
        let (applied, written) = result?;
        if attributed && !written.is_empty() {
            let created = !existed && self.exists(&operation.entity, &operation.entity_id)?;
            let attribution = space_rules::attribution(operation, signer, created, written.contains("deleted_at"));
            space_apply::write_attribution(
                self.conn,
                &self.space_id,
                &operation.entity,
                &operation.entity_id,
                &attribution,
            )?;
        }
        let purged_since = self
            .last_dated_purge(&operation.entity, &operation.entity_id)?
            .is_some_and(|purge| operation.hlc <= purge);
        if existed && is_creation(operation) && self.trusted(&operation.hlc) && !purged_since {
            space_apply::claim_unattributed(
                self.conn,
                &self.space_id,
                &operation.entity,
                &operation.entity_id,
                signer,
            )?;
        }
        Ok(applied)
    }

    /// What `authorize_op` needs to know about an op's target, read in this transaction.
    fn op_target(&mut self, operation: &SyncOperation) -> Result<OpTarget, DomainError> {
        let exists = match operation.entity {
            SyncEntity::Member => space_apply::member_exists(self.conn, &self.space_id, &operation.entity_id)?,
            SyncEntity::Space => space_apply::space_exists(self.conn, &self.space_id)?,
            _ => false,
        };
        let purged_before = self
            .last_dated_purge(&operation.entity, &operation.entity_id)?
            .is_some();
        let creator = if operation.kind == SyncOpKind::Purge && !purged_before {
            self.creator_of(&operation.entity, &operation.entity_id)?
        } else {
            None
        };
        let rewrites_content_of = if operation.kind == SyncOpKind::Upsert {
            self.rewrites_content_of(operation)?
        } else {
            None
        };
        Ok(OpTarget {
            exists,
            creator,
            rewrites_content_of,
        })
    }

    /// The creator of the asset whose content an upsert would rewrite (`OpTarget::rewrites_content_of`). A row that
    /// moves to another asset rewrites both; an asset that is not here has no known creator. Assets are posted before
    /// their originals, so the order of the channel gives every device the same answer.
    fn rewrites_content_of(&self, operation: &SyncOperation) -> Result<Option<Option<i64>>, DomainError> {
        let entity_id = &operation.entity_id;
        let creator = |asset_id: &str| space_apply::added_by(self.conn, &self.space_id, &SyncEntity::Asset, asset_id);
        match operation.entity {
            SyncEntity::Blob | SyncEntity::Thumbnail => {
                let tracked = by_entity(&operation.entity).expect("a tracked entity");
                let named = match operation
                    .fields
                    .get("asset_id")
                    .map(|id| from_wire(tracked, "asset_id", id))
                {
                    Some(Ok(SqlValue::Text(asset_id))) if !asset_id.is_empty() => Some(asset_id),
                    _ => None,
                };
                if let Some(row) = fetch_row(self.conn, tracked, entity_id)? {
                    let current = col_text(&row, "asset_id").filter(|id| !id.is_empty());
                    let author = match &current {
                        Some(asset_id) => creator(asset_id)?,
                        None => None,
                    };
                    return Ok(Some(
                        match named.filter(|asset_id| current.as_ref() != Some(asset_id)) {
                            Some(asset_id) if creator(&asset_id)? != author => None,
                            _ => author,
                        },
                    ));
                }
                // A new row without a readable `kind` becomes an original (`creator`).
                let kind = operation
                    .fields
                    .get("kind")
                    .map(|value| from_wire(&BLOB, "kind", value));
                let new_original = operation.entity == SyncEntity::Blob
                    && !matches!(kind, Some(Ok(SqlValue::Text(kind))) if kind != "original");
                match named.filter(|_| new_original) {
                    Some(asset_id) => Ok(Some(creator(&asset_id)?)),
                    None => Ok(None),
                }
            }
            SyncEntity::Asset => {
                let sent = || {
                    space_rules::ASSET_CONTENT_FIELDS
                        .into_iter()
                        .filter_map(|field| Some((field, operation.fields.get(field)?)))
                };
                if sent().next().is_none() {
                    return Ok(None);
                }
                let Some(row) = fetch_row(self.conn, &ASSET, entity_id)? else {
                    return Ok(None);
                };
                let changed =
                    sent().any(|(field, value)| from_wire(&ASSET, field, value).ok().as_ref() != row.get(field));
                Ok(if changed { Some(creator(entity_id)?) } else { None })
            }
            _ => Ok(None),
        }
    }

    /// Whoever created the entity, or the asset/album it belongs to (`None` when unknown).
    fn creator_of(&self, entity: &SyncEntity, entity_id: &str) -> Result<Option<i64>, DomainError> {
        let asset_creator = |asset_id: Option<String>| match asset_id.filter(|id| !id.is_empty()) {
            Some(asset_id) => space_apply::added_by(self.conn, &self.space_id, &SyncEntity::Asset, &asset_id),
            None => Ok(None),
        };
        let column_of = |sql: &str| -> Result<Option<String>, DomainError> {
            self.conn
                .query_row(sql, [entity_id], |row| row.get::<_, Option<String>>(0))
                .optional()
                .map(Option::flatten)
                .map_err(sql_error)
        };
        match entity {
            SyncEntity::Folder | SyncEntity::Asset | SyncEntity::Album => {
                space_apply::added_by(self.conn, &self.space_id, entity, entity_id)
            }
            SyncEntity::AlbumItem => match split_album_item_key(entity_id) {
                Ok((album_id, _)) => space_apply::added_by(self.conn, &self.space_id, &SyncEntity::Album, &album_id),
                Err(_) => Ok(None),
            },
            SyncEntity::AssetSource => match split_composite_key(&ASSET_SOURCE, entity_id) {
                Ok(parts) => asset_creator(parts.into_iter().next()),
                Err(_) => Ok(None),
            },
            SyncEntity::AssetIndex => asset_creator(Some(entity_id.to_owned())),
            SyncEntity::Thumbnail => asset_creator(column_of("SELECT asset_id FROM thumbnails WHERE id = ?")?),
            SyncEntity::Blob => asset_creator(column_of("SELECT asset_id FROM blob_refs WHERE id = ?")?),
            SyncEntity::ThumbnailPack
            | SyncEntity::Device
            | SyncEntity::Person
            | SyncEntity::Space
            | SyncEntity::Member
            | SyncEntity::SpaceMembership
            | SyncEntity::SpaceInvite => Ok(None),
        }
    }

    fn apply_state(&mut self, state: &EntityState) -> Result<i64, DomainError> {
        if !self.in_scope(&state.entity) {
            return Ok(0);
        }
        if !is_valid_key(&state.entity, &state.entity_id) {
            tracing::warn!(target: LOGGER, "Integrity: skipped a snapshot {} with a malformed id", state.entity.as_str());
            return Ok(0);
        }
        let snapshot_clocks: BTreeMap<String, String> = state
            .clocks
            .iter()
            .filter(|(_, clock)| self.trusted(clock))
            .map(|(name, clock)| (name.clone(), clock.clone()))
            .collect();
        if snapshot_clocks.len() != state.clocks.len() {
            tracing::warn!(
                target: LOGGER,
                "Integrity: skipped snapshot fields of a {} with untrusted clocks",
                state.entity.as_str()
            );
        }
        for clock in snapshot_clocks.values() {
            self.observe(clock);
        }
        let last_purge = self.last_dated_purge(&state.entity, &state.entity_id)?;
        let since_purge = |clock: &String| last_purge.as_ref().is_none_or(|purge| clock > purge);
        let brought_back = last_purge.is_some()
            && snapshot_clocks.get("created_at").is_some_and(since_purge)
            && creates_folder(state.fields.get("created_at"));
        if !brought_back && self.is_purged(&state.entity, &state.entity_id)? {
            return Ok(0);
        }
        let clocks = self.clock_rows(&state.entity, &state.entity_id)?;
        let fresh = clocks.is_empty() && !self.exists(&state.entity, &state.entity_id)?;
        let mut accepted = Map::new();
        for (name, value) in &state.fields {
            if state.clocks.contains_key(name) && !snapshot_clocks.contains_key(name) {
                continue;
            }
            let take = match snapshot_clocks.get(name) {
                Some(snapshot_clock) => {
                    since_purge(snapshot_clock) && snapshot_clock.as_str() > self.local_clock(&clocks, name).as_str()
                }
                None => fresh,
            };
            if take {
                accepted.insert(name.clone(), value.clone());
            }
        }
        if accepted.is_empty() {
            return Ok(0);
        }
        if let Some(clock) = parent_field(&state.entity).and_then(|(_, field)| snapshot_clocks.get(field)) {
            self.leave_purged_parent(&state.entity, &state.entity_id, &mut accepted, clock)?;
        }
        let written = self.write(&state.entity, &state.entity_id, &accepted)?;
        for name in &written {
            if let Some(clock) = snapshot_clocks.get(name) {
                self.set_clock(&state.entity, &state.entity_id, name, clock)?;
            }
        }
        self.put_back(&state.entity, &state.entity_id)?;
        Ok(written.len() as i64)
    }

    /// A snapshot's purge record: same rules as a remote purge op.
    fn apply_tombstone(&mut self, entity: SyncEntity, entity_id: &str, hlc: &str) -> Result<i64, DomainError> {
        if !self.trusted(hlc) {
            tracing::warn!(target: LOGGER, "Integrity: skipped a snapshot tombstone with an untrusted clock");
            return Ok(0);
        }
        if entity == SyncEntity::Device {
            if self.personal {
                tracing::warn!(target: LOGGER, "Integrity: ignored a snapshot tombstone of a registered device");
            }
            return Ok(0);
        }
        if !self.in_scope(&entity) || space_apply::is_space_entity(&entity) || !is_valid_key(&entity, entity_id) {
            return Ok(0);
        }
        self.purge(&entity, entity_id, hlc)
    }

    /// Device registry ops belong to the personal space, `space` and `member` to shared spaces; `space_membership`
    /// and `space_invite` never reach this applier (the engine keeps them with their secrets) and are ignored.
    fn in_scope(&self, entity: &SyncEntity) -> bool {
        match entity {
            SyncEntity::Device | SyncEntity::Person => self.personal,
            SyncEntity::Space | SyncEntity::Member => !self.personal,
            SyncEntity::SpaceMembership | SyncEntity::SpaceInvite => false,
            _ => true,
        }
    }

    /// `last_seen_at` is device-local: only the time this device last received a batch from that peer.
    fn mark_seen(&mut self, device_id: &str, at: DateTime<Utc>) -> Result<(), DomainError> {
        let row: Option<Option<String>> = self
            .conn
            .query_row("SELECT last_seen_at FROM devices WHERE id = ?", [device_id], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sql_error)?;
        let Some(current) = row else {
            return Ok(());
        };
        let current = current.as_deref().and_then(parse_db_datetime);
        if current.is_none_or(|current| at > current) {
            self.conn
                .execute(
                    "UPDATE devices SET last_seen_at = ? WHERE id = ?",
                    [to_db_datetime(&at).as_str(), device_id],
                )
                .map_err(sql_error)?;
        }
        Ok(())
    }

    fn finish(&mut self, journal_key: &str) -> Result<(), DomainError> {
        self.repair_folders()?;
        if !self.max_hlc.is_empty() {
            if let Some(hlc) = self.hlc.as_mut() {
                hlc.observe(&self.max_hlc)?;
            }
        }
        if let Some(notice) = self.notices.last() {
            put_state(
                self.conn,
                LAST_NOTICE,
                &dump_json(notice, SORTED_JSON),
                &self.now,
                PERSONAL_SPACE_ID,
            )?;
        }
        if !self.outcome.index_work.is_empty() || !self.outcome.purged_assets.is_empty() {
            let index: Map<String, Value> = self
                .outcome
                .index_work
                .iter()
                .map(|(asset_id, fields)| (asset_id.clone(), Value::Object(fields.clone())))
                .collect();
            let journal = json!({"index": index, "purged": self.outcome.purged_assets});
            put_state(
                self.conn,
                journal_key,
                &dump_json(&journal, SORTED_JSON),
                &self.now,
                PERSONAL_SPACE_ID,
            )?;
        }
        Ok(())
    }

    // Purges

    /// Whether nothing of this entity applies any more. A dated folder of a shared space is back once it was created
    /// after its purge, here or by somebody else.
    fn is_purged(&mut self, entity: &SyncEntity, entity_id: &str) -> Result<bool, DomainError> {
        if let Some(purge) = self.last_dated_purge(entity, entity_id)? {
            return Ok(self.creation_clock(entity, entity_id)? <= purge);
        }
        let key: EntityKey = (entity.as_str().to_owned(), entity_id.to_owned());
        if !self.purged.contains_key(&key) {
            let found = self
                .conn
                .query_row(
                    "SELECT 1 FROM sync_purged WHERE space_id = ? AND entity = ? AND entity_id = ?",
                    [self.space_id.as_str(), key.0.as_str(), key.1.as_str()],
                    |_| Ok(()),
                )
                .optional()
                .map_err(sql_error)?
                .is_some();
            self.purged.insert(key.clone(), found);
        }
        if self.purged[&key] {
            return Ok(true);
        }
        if *entity == SyncEntity::AssetIndex {
            return self.is_purged(&SyncEntity::Asset, entity_id);
        }
        Ok(false)
    }

    /// The clock of the last purge of a dated folder of a shared space; `None` for anything else.
    fn last_dated_purge(&mut self, entity: &SyncEntity, entity_id: &str) -> Result<Option<String>, DomainError> {
        if *entity != SyncEntity::Folder || self.personal {
            return Ok(None);
        }
        if let Some(known) = self.dated_purges.get(entity_id) {
            return Ok(known.clone());
        }
        let found = last_dated_purge(self.conn, &self.space_id, entity, entity_id)?;
        self.dated_purges.insert(entity_id.to_owned(), found.clone());
        Ok(found)
    }

    fn creation_clock(&mut self, entity: &SyncEntity, entity_id: &str) -> Result<String, DomainError> {
        let clocks = self.clock_rows(entity, entity_id)?;
        Ok(self.local_clock(&clocks, "created_at"))
    }

    /// Purge a dated folder of a shared space. One older than its creation leaves the folder, but not what it held
    /// then: other devices purged it first, and there those items are at the root.
    fn purge_dated_folder(&mut self, folder_id: &str, hlc: &str) -> Result<i64, DomainError> {
        let entity = SyncEntity::Folder;
        self.observe(hlc);
        let before = self.last_dated_purge(&entity, folder_id)?;
        if before.as_deref().is_some_and(|before| hlc <= before) {
            return Ok(0);
        }
        let created = self.creation_clock(&entity, folder_id)?;
        let space = self.space_id.clone();
        self.exec(
            "INSERT INTO sync_purged (space_id, entity, entity_id, hlc, purged_at) VALUES (?1, 'folder', ?2, ?3, ?4) \
             ON CONFLICT (space_id, entity, entity_id) DO UPDATE SET hlc = excluded.hlc, purged_at = excluded.purged_at",
            &[space.as_str(), folder_id, hlc, self.now_text.as_str()],
        )?;
        self.dated_purges.insert(folder_id.to_owned(), Some(hlc.to_owned()));
        if created.as_str() > hlc {
            for (table, entity, field) in [("assets", "asset", "folder_id"), ("folders", "folder", "parent_id")] {
                self.exec(
                    &format!(
                        "UPDATE {table} SET {field} = NULL WHERE {field} = ?1 AND space_id = ?2 AND COALESCE(\
                         (SELECT hlc FROM sync_field_clocks WHERE space_id = ?2 AND entity = '{entity}' \
                         AND entity_id = {table}.id AND field = '{field}'), '') <= ?3"
                    ),
                    &[folder_id, space.as_str(), hlc],
                )?;
            }
            trash_seen::forget_put_at_root(self.conn, &space).map_err(sql_error)?;
            // Whoever made the folder that was purged did not make this one.
            self.exec(
                "UPDATE folders SET added_by_user_id = NULL WHERE id = ?1 AND space_id = ?2",
                &[folder_id, space.as_str()],
            )?;
            return Ok(0);
        }
        self.exec(
            "DELETE FROM sync_field_clocks WHERE space_id = ?1 AND entity = 'folder' AND entity_id = ?2",
            &[space.as_str(), folder_id],
        )?;
        self.clocks.remove(&(entity.as_str().to_owned(), folder_id.to_owned()));
        placements::keep_newer(self.conn, &space, folder_id, hlc, &self.now)?;
        self.purge_folder(folder_id)?;
        // A folder that was purged already and did not come back: only the clock moved.
        Ok(i64::from(before.is_none_or(|before| created > before)))
    }

    /// An item put in a dated folder before that was purged stays out of the one created since. One put in it later
    /// waits at the root until somebody creates it again.
    fn leave_purged_parent(
        &mut self,
        entity: &SyncEntity,
        entity_id: &str,
        fields: &mut Map<String, Value>,
        clock: &str,
    ) -> Result<(), DomainError> {
        let Some((_, field)) = parent_field(entity) else {
            return Ok(());
        };
        let Some(parent_id) = fields.get(field).and_then(Value::as_str).map(str::to_owned) else {
            return Ok(());
        };
        let Some(purge) = self.last_dated_purge(&SyncEntity::Folder, &parent_id)? else {
            return Ok(());
        };
        if clock > purge.as_str() {
            if !self.is_purged(&SyncEntity::Folder, &parent_id)? {
                return Ok(());
            }
            let placement = Placement {
                entity: *entity,
                entity_id: entity_id.to_owned(),
                folder_id: parent_id,
                hlc: clock.to_owned(),
            };
            placement.keep(self.conn, &self.space_id, &self.now)?;
        }
        fields.insert(field.to_owned(), Value::Null);
        Ok(())
    }

    /// If this is a dated folder that came back, what waited for it goes in.
    fn put_back(&mut self, entity: &SyncEntity, entity_id: &str) -> Result<(), DomainError> {
        if self.last_dated_purge(entity, entity_id)?.is_some() && !self.is_purged(entity, entity_id)? {
            for placed in placements::put_back(self.conn, &self.space_id, entity_id)? {
                self.stamp_put_back(&placed)?;
                if placed.entity == SyncEntity::Folder {
                    self.touched_folders.insert(placed.entity_id);
                }
            }
        }
        Ok(())
    }

    /// The folder may have gone to the trash here before this went in it: it counts from now, like anything put in a
    /// trashed folder ([`Self::stamp_trash`]). What is in the trash by itself keeps its date.
    fn stamp_put_back(&self, placed: &Placement) -> Result<(), DomainError> {
        let Some((table, _)) = parent_field(&placed.entity) else {
            return Ok(());
        };
        let trashed: bool = self
            .conn
            .query_row(
                &format!("SELECT deleted_at IS NOT NULL FROM {table} WHERE id = ?"),
                [placed.entity_id.as_str()],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if trashed {
            return Ok(());
        }
        let entity = placed.entity.as_str();
        if !trash_seen::is_in_trash(self.conn, &self.space_id, &placed.folder_id).map_err(sql_error)? {
            return trash_seen::remove(self.conn, entity, &placed.entity_id).map_err(sql_error);
        }
        let stamp = trash_seen::Stamp {
            entity,
            entity_id: &placed.entity_id,
            space_id: &self.space_id,
            deleted_at: None,
            seen_at: &self.now_text,
            by_user_id: self.signer,
        };
        trash_seen::put(self.conn, &stamp).map_err(sql_error)
    }

    fn purge(&mut self, entity: &SyncEntity, entity_id: &str, hlc: &str) -> Result<i64, DomainError> {
        if !self.in_scope(entity) || space_apply::is_space_entity(entity) {
            // Members and the space row are never purged (removal and deletion are fields).
            return Ok(0);
        }
        let key: EntityKey = (entity.as_str().to_owned(), entity_id.to_owned());
        if self.last_dated_purge(entity, entity_id)?.is_none()
            && self.is_purged(entity, entity_id)?
            && self.purged.get(&key) == Some(&true)
        {
            return Ok(0);
        }
        if self.foreign_target(entity, entity_id)? {
            tracing::warn!(target: LOGGER, "Integrity: ignored a {} purge that targets another space", entity.as_str());
            return Ok(0);
        }
        if *entity == SyncEntity::Folder && !self.personal && is_photo_folder_id(&self.space_id, entity_id) {
            return self.purge_dated_folder(entity_id, hlc);
        }
        self.observe(hlc);
        self.conn
            .execute(
                "INSERT INTO sync_purged (space_id, entity, entity_id, hlc, purged_at) VALUES (?, ?, ?, ?, ?)",
                [
                    self.space_id.as_str(),
                    key.0.as_str(),
                    entity_id,
                    hlc,
                    self.now_text.as_str(),
                ],
            )
            .map_err(sql_error)?;
        self.purged.insert(key.clone(), true);
        self.conn
            .execute(
                "DELETE FROM sync_field_clocks WHERE space_id = ? AND entity = ? AND entity_id = ?",
                [self.space_id.as_str(), key.0.as_str(), entity_id],
            )
            .map_err(sql_error)?;
        self.clocks.remove(&key);
        match entity {
            SyncEntity::Folder => self.purge_folder(entity_id)?,
            SyncEntity::Asset => self.purge_asset(entity_id)?,
            SyncEntity::Album => self.purge_album(entity_id)?,
            SyncEntity::AlbumItem => self.purge_album_item(entity_id)?,
            SyncEntity::Blob => self.purge_blob(entity_id)?,
            SyncEntity::Thumbnail => self.exec("DELETE FROM thumbnails WHERE id = ?", &[entity_id])?,
            SyncEntity::ThumbnailPack => self.purge_thumbnail_pack(entity_id)?,
            SyncEntity::AssetIndex => {
                self.outcome.index_work.remove(entity_id);
                self.outcome.purged_assets.push(entity_id.to_owned());
            }
            SyncEntity::Device => self.exec("DELETE FROM devices WHERE id = ?", &[entity_id])?,
            SyncEntity::Person => self.exec("DELETE FROM people WHERE id = ?", &[entity_id])?,
            SyncEntity::AssetSource => self.purge_asset_source(entity_id)?,
            SyncEntity::Space | SyncEntity::Member | SyncEntity::SpaceMembership | SyncEntity::SpaceInvite => {}
        }
        Ok(1)
    }

    fn exec(&self, sql: &str, params: &[&str]) -> Result<(), DomainError> {
        self.conn
            .execute(sql, rusqlite::params_from_iter(params.iter()))
            .map(|_| ())
            .map_err(sql_error)
    }

    fn purge_folder(&self, folder_id: &str) -> Result<(), DomainError> {
        let space = self.space_id.as_str();
        self.exec(
            "UPDATE folders SET parent_id = NULL WHERE parent_id = ? AND space_id = ?",
            &[folder_id, space],
        )?;
        self.exec(
            "UPDATE assets SET folder_id = NULL WHERE folder_id = ? AND space_id = ?",
            &[folder_id, space],
        )?;
        self.exec("DELETE FROM folders WHERE id = ? AND space_id = ?", &[folder_id, space])?;
        trash_seen::remove(self.conn, "folder", folder_id).map_err(sql_error)?;
        trash_seen::forget_put_at_root(self.conn, space).map_err(sql_error)
    }

    fn purge_asset(&mut self, asset_id: &str) -> Result<(), DomainError> {
        // Chunk vectors go explicitly, in every space: the FK cascade only runs with `PRAGMA foreign_keys` on.
        // The `vec0` search rows follow after commit (`AssetIndexData::remove` through `purged_assets`).
        for table in [
            "thumbnails",
            "album_assets",
            "asset_sources",
            "asset_text",
            "asset_ocr_checks",
            "playback_copies",
            "asset_dhashes",
            "asset_faces",
            "asset_pets",
            "face_labels",
            "face_groups",
            "ocr_blocks",
            "pdf_pages",
            "asset_embedding_chunks",
            "asset_embeddings",
        ] {
            self.exec(&format!("DELETE FROM {table} WHERE asset_id = ?"), &[asset_id])?;
        }
        let space = self.space_id.clone();
        self.exec(
            "UPDATE blob_refs SET asset_id = NULL WHERE asset_id = ? AND space_id = ?",
            &[asset_id, &space],
        )?;
        self.exec("UPDATE jobs SET asset_id = NULL WHERE asset_id = ?", &[asset_id])?;
        for table in ["space_likes", "space_comments"] {
            self.exec(
                &format!("DELETE FROM {table} WHERE asset_id = ? AND space_id = ?"),
                &[asset_id, &space],
            )?;
        }
        self.exec("DELETE FROM assets WHERE id = ? AND space_id = ?", &[asset_id, &space])?;
        trash_seen::remove(self.conn, "asset", asset_id).map_err(sql_error)?;
        self.outcome.purged_assets.push(asset_id.to_owned());
        self.outcome.index_work.remove(asset_id);
        self.outcome.touched_assets.remove(asset_id);
        self.outcome.preview_assets.remove(asset_id);
        self.outcome.text_updated_assets.remove(asset_id);
        self.outcome.embedded_assets.remove(asset_id);
        Ok(())
    }

    fn purge_album(&self, album_id: &str) -> Result<(), DomainError> {
        self.exec("DELETE FROM album_assets WHERE album_id = ?", &[album_id])?;
        self.exec(
            "DELETE FROM albums WHERE id = ? AND space_id = ?",
            &[album_id, &self.space_id],
        )
    }

    fn purge_album_item(&self, key: &str) -> Result<(), DomainError> {
        let Ok((album_id, asset_id)) = split_album_item_key(key) else {
            return Ok(());
        };
        self.exec(
            "DELETE FROM album_assets WHERE album_id = ? AND asset_id = ?",
            &[&album_id, &asset_id],
        )
    }

    fn purge_asset_source(&self, key: &str) -> Result<(), DomainError> {
        let Ok(parts) = split_composite_key(&ASSET_SOURCE, key) else {
            return Ok(());
        };
        self.exec(
            "DELETE FROM asset_sources WHERE asset_id = ? AND device_id = ? AND kind = ? AND label = ?",
            &[&parts[0], &parts[1], &parts[2], &parts[3]],
        )
    }

    fn purge_blob(&self, blob_id: &str) -> Result<(), DomainError> {
        self.exec("DELETE FROM blob_parts WHERE blob_ref_id = ?", &[blob_id])?;
        self.exec(
            "UPDATE thumbnails SET blob_ref_id = NULL WHERE blob_ref_id = ?",
            &[blob_id],
        )?;
        self.exec(
            "DELETE FROM blob_refs WHERE id = ? AND space_id = ?",
            &[blob_id, &self.space_id],
        )
    }

    fn purge_thumbnail_pack(&self, pack_id: &str) -> Result<(), DomainError> {
        self.exec("DELETE FROM thumbnail_pack_entries WHERE pack_id = ?", &[pack_id])?;
        self.exec(
            "DELETE FROM thumbnail_packs WHERE id = ? AND space_id = ?",
            &[pack_id, &self.space_id],
        )
    }

    // Field writes

    fn write(
        &mut self,
        entity: &SyncEntity,
        entity_id: &str,
        fields: &Map<String, Value>,
    ) -> Result<BTreeSet<String>, DomainError> {
        match entity {
            SyncEntity::Member => {
                return space_apply::write_member(self.conn, &self.space_id, entity_id, fields, &self.now);
            }
            SyncEntity::Space => {
                return space_apply::write_space(self.conn, &self.space_id, entity_id, fields, &self.now);
            }
            SyncEntity::SpaceMembership | SyncEntity::SpaceInvite => return Ok(BTreeSet::new()),
            _ => {}
        }
        if *entity == SyncEntity::AssetIndex {
            if self.foreign_asset(entity_id)? {
                tracing::warn!(target: LOGGER, "Integrity: ignored an asset_index op for an asset of another space");
                return Ok(BTreeSet::new());
            }
            self.outcome
                .index_work
                .entry(entity_id.to_owned())
                .or_default()
                .extend(fields.clone());
            if fields.contains_key("ocr_text") || fields.contains_key("pdf_pages") {
                self.outcome.text_updated_assets.insert(entity_id.to_owned());
            }
            if fields.contains_key("embedding") {
                self.outcome.embedded_assets.insert(entity_id.to_owned());
            }
            return Ok(fields.keys().cloned().collect());
        }
        if *entity == SyncEntity::AlbumItem {
            return self.write_album_item(entity_id, fields);
        }
        let repaired_fields = if *entity == SyncEntity::Asset {
            repair_asset_fields(fields)
        } else {
            None
        };
        let fields = repaired_fields.as_ref().unwrap_or(fields);
        let Some(tracked) = by_entity(entity) else {
            return Ok(BTreeSet::new());
        };
        let mut key_values: Vec<(&'static str, String)> = Vec::new();
        if !tracked.key_fields.is_empty() {
            match split_composite_key(tracked, entity_id) {
                Ok(parts) => key_values = tracked.key_fields.iter().copied().zip(parts).collect(),
                Err(_) => {
                    tracing::warn!(target: LOGGER, "Skipped a {} op with a malformed key", entity.as_str());
                    return Ok(BTreeSet::new());
                }
            }
        }
        let key_value = |name: &str| {
            key_values
                .iter()
                .find(|(field, _)| *field == name)
                .map(|(_, value)| value.clone())
        };
        let mut values: BTreeMap<String, SqlValue> = BTreeMap::new();
        for (name, value) in fields {
            if name == PARTS_FIELD || tracked.column(name).is_none() {
                // `asset_ids` (thumbnail packs) is handled below; unknown names have no column to write.
                continue;
            }
            let converted = match from_wire(tracked, name, value) {
                Ok(converted) => converted,
                Err(_) => {
                    tracing::warn!(target: LOGGER, "Skipped a malformed {}.{} value", entity.as_str(), name);
                    continue;
                }
            };
            if converted == SqlValue::Null && required(entity).contains(&name.as_str()) {
                continue;
            }
            if let Some(expected) = key_value(name) {
                if converted != SqlValue::Text(expected) {
                    tracing::warn!(
                        target: LOGGER,
                        "Skipped a {}.{} value that disagrees with its key",
                        entity.as_str(),
                        name
                    );
                    continue;
                }
            }
            values.insert(name.clone(), converted);
        }
        let mut parts: Option<Vec<BlobPartRow>> = None;
        if *entity == SyncEntity::Blob {
            if let Some(value) = fields.get(PARTS_FIELD) {
                match parts_from_wire(entity_id, value) {
                    Ok(parsed) if self.in_files_channel(&parsed)? => parts = Some(parsed),
                    Ok(_) => tracing::warn!(
                        target: LOGGER,
                        "Integrity: skipped blob parts outside the Files channel of the space"
                    ),
                    Err(_) => tracing::warn!(target: LOGGER, "Skipped malformed blob parts"),
                }
            }
        }
        let mut pack_entries: Option<Vec<String>> = None;
        if *entity == SyncEntity::ThumbnailPack {
            if let Some(value) = fields.get(ASSET_IDS_FIELD) {
                match asset_ids_from_wire(entity_id, value) {
                    Ok(parsed) => pack_entries = Some(parsed),
                    Err(_) => tracing::warn!(target: LOGGER, "Skipped malformed thumbnail_pack asset_ids"),
                }
            }
        }
        if *entity == SyncEntity::Device {
            values = self.device_values(entity_id, values)?;
        }
        if values.is_empty() && parts.is_none() && pack_entries.is_none() {
            return Ok(BTreeSet::new());
        }
        let scoped_asset: Option<String> =
            key_value("asset_id")
                .filter(|value| !value.is_empty())
                .or_else(|| match values.get("asset_id") {
                    Some(SqlValue::Text(text)) if !text.is_empty() => Some(text.clone()),
                    _ => None,
                });
        if let Some(asset_id) = &scoped_asset {
            if self.foreign_asset(asset_id)? {
                tracing::warn!(
                    target: LOGGER,
                    "Integrity: ignored a {} op that references an asset of another space",
                    entity.as_str()
                );
                return Ok(BTreeSet::new());
            }
        }
        if ASSET_SCOPED.contains(entity) && self.is_purged(&SyncEntity::Asset, scoped_asset.as_deref().unwrap_or(""))? {
            return Ok(values.keys().cloned().collect());
        }
        let parent_field = parent_field(entity).map_or("", |(_, field)| field);
        if let Some(SqlValue::Text(parent_id)) = values.get(parent_field).cloned()
            && self.unusable_parent(entity, &parent_id)?
        {
            values.insert(parent_field.to_owned(), SqlValue::Null);
        }
        let key_columns = tracked.key_columns();
        let key_params: Vec<SqlValue> = if tracked.key_fields.is_empty() {
            vec![SqlValue::Text(entity_id.to_owned())]
        } else {
            key_values
                .iter()
                .map(|(_, value)| SqlValue::Text(value.clone()))
                .collect()
        };
        let row = fetch_by_columns(self.conn, tracked.table, &key_columns, &key_params)?;
        if let Some(existing) = &row {
            if self.foreign_row(existing)? {
                tracing::warn!(target: LOGGER, "Integrity: ignored a {} op for a row of another space", entity.as_str());
                return Ok(BTreeSet::new());
            }
        }
        let mut assignments: Vec<(String, SqlValue)> = values
            .iter()
            .filter(|(name, _)| key_value(name).is_none())
            .filter_map(|(name, value)| tracked.column(name).map(|column| (column.to_owned(), value.clone())))
            .collect();
        if tracked.updated_at {
            assignments.push(("updated_at".to_owned(), SqlValue::Text(self.now_text.clone())));
        }
        match &row {
            None => {
                let mut columns = self.creator(tracked, entity_id, &key_values);
                for (column, value) in assignments {
                    set_column(&mut columns, &column, value);
                }
                insert_row(self.conn, tracked.table, &columns)?;
                if *entity == SyncEntity::Folder {
                    release_foreign_children(self.conn, entity_id, &self.space_id).map_err(sql_error)?;
                }
            }
            Some(_) => {
                if !assignments.is_empty() {
                    let set_sql: Vec<String> = assignments.iter().map(|(column, _)| format!("{column} = ?")).collect();
                    let where_sql: Vec<String> = key_columns.iter().map(|column| format!("{column} = ?")).collect();
                    let mut params: Vec<SqlValue> = assignments.into_iter().map(|(_, value)| value).collect();
                    params.extend(key_params.iter().cloned());
                    self.conn
                        .execute(
                            &format!(
                                "UPDATE {} SET {} WHERE {}",
                                tracked.table,
                                set_sql.join(", "),
                                where_sql.join(" AND ")
                            ),
                            rusqlite::params_from_iter(params.iter()),
                        )
                        .map_err(sql_error)?;
                }
            }
        }
        if !parent_field.is_empty() {
            self.stamp_trash(entity, entity_id, parent_field, row.as_ref(), &values)?;
        }
        if let Some(parts) = &parts {
            self.replace_parts(entity_id, parts)?;
        }
        if let Some(entries) = &pack_entries {
            self.replace_pack_entries(entity_id, entries)?;
        }
        match entity {
            SyncEntity::Folder if values.contains_key("parent_id") => {
                self.touched_folders.insert(entity_id.to_owned());
            }
            SyncEntity::Asset => {
                self.outcome.touched_assets.insert(entity_id.to_owned());
            }
            SyncEntity::AssetSource => {
                if let Some(asset_id) = &scoped_asset {
                    self.outcome.touched_assets.insert(asset_id.clone());
                }
            }
            SyncEntity::Blob => {
                let current = fetch_row(self.conn, tracked, entity_id)?;
                if let Some(current) = current {
                    if col_text(&current, "kind").as_deref() == Some("preview") {
                        if let Some(asset_id) = col_text(&current, "asset_id").filter(|value| !value.is_empty()) {
                            self.outcome.preview_assets.insert(asset_id);
                        }
                    }
                }
            }
            _ => {}
        }
        let mut written: BTreeSet<String> = values.keys().cloned().collect();
        if parts.is_some() {
            written.insert(PARTS_FIELD.to_owned());
        }
        if pack_entries.is_some() {
            written.insert(ASSET_IDS_FIELD.to_owned());
        }
        Ok(written)
    }

    /// Whether every part is in the Files channel of this space. A device that does not know the channel cannot tell;
    /// the blob store checks again before it reads or deletes anything.
    fn in_files_channel(&mut self, parts: &[BlobPartRow]) -> Result<bool, DomainError> {
        let channel = match self.files_channel {
            Some(known) => known,
            None => {
                let read = files_channel_id(self.conn, &self.space_id)?;
                self.files_channel = Some(read);
                read
            }
        };
        let Some(channel) = channel else {
            return Ok(true);
        };
        Ok(parts
            .iter()
            .all(|part| stored_id(&part.channel_id).is_some_and(|part_channel| is_same_channel(part_channel, channel))))
    }

    /// Shared spaces: note when this device first saw a folder or asset in the trash, whatever date the op claims
    /// (`spaces::trash_seen`). `before` is the row this write changed (`None` when it created it).
    fn stamp_trash(
        &self,
        entity: &SyncEntity,
        entity_id: &str,
        parent_field: &str,
        before: Option<&Row>,
        values: &BTreeMap<String, SqlValue>,
    ) -> Result<(), DomainError> {
        let moved = match (before, values.get(parent_field)) {
            (_, None) => false,
            (Some(before), Some(parent)) => col(before, parent_field) != parent,
            (None, Some(_)) => true,
        };
        if self.personal || (before.is_some() && !moved && !values.contains_key("deleted_at")) {
            return Ok(());
        }
        let was = before.and_then(|row| col_text(row, "deleted_at"));
        let is = match values.get("deleted_at") {
            Some(SqlValue::Text(at)) => Some(at.clone()),
            Some(_) => None,
            None => was.clone(),
        };
        let entity = entity.as_str();
        let seen_at = match (&was, &is) {
            (Some(was), Some(is)) if was == is => return Ok(()),
            // Another date for something already in the trash moves nothing.
            (Some(was), Some(_)) => trash_seen::start_of(self.conn, entity, entity_id, was)
                .map_err(sql_error)?
                .min(self.now_text.clone()),
            (None, Some(_)) => self.now_text.clone(),
            (_, None) => {
                if before.is_some() && was.is_none() && !moved {
                    return Ok(());
                }
                // Not in the trash itself, but what is in a trashed folder goes with it.
                let parent = match values.get(parent_field) {
                    Some(SqlValue::Text(parent)) => Some(parent.clone()),
                    Some(_) => None,
                    None => before.and_then(|row| col_text(row, parent_field)),
                };
                let in_trash = match parent.filter(|parent| !parent.is_empty()) {
                    Some(parent) => trash_seen::is_in_trash(self.conn, &self.space_id, &parent).map_err(sql_error)?,
                    None => false,
                };
                if !in_trash {
                    return trash_seen::remove(self.conn, entity, entity_id).map_err(sql_error);
                }
                self.now_text.clone()
            }
        };
        let stamp = trash_seen::Stamp {
            entity,
            entity_id,
            space_id: &self.space_id,
            deleted_at: is.as_deref(),
            seen_at: &seen_at,
            by_user_id: self.signer,
        };
        trash_seen::put(self.conn, &stamp).map_err(sql_error)
    }

    /// Column values of a row first created by a remote op (`_CREATORS`), before the op's own values.
    fn creator(
        &self,
        tracked: &TrackedModel,
        entity_id: &str,
        key_values: &[(&'static str, String)],
    ) -> Vec<(String, SqlValue)> {
        let text = |value: &str| SqlValue::Text(value.to_owned());
        let now = text(&self.now_text);
        let mut columns: Vec<(&str, SqlValue)> = match tracked.entity {
            SyncEntity::Folder => vec![
                ("id", text(entity_id)),
                ("name", text(UNNAMED)),
                ("parent_id", SqlValue::Null),
                ("created_at", now.clone()),
                ("updated_at", now.clone()),
            ],
            SyncEntity::Asset => vec![
                ("id", text(entity_id)),
                ("kind", text("other")),
                ("mode", text("drive")),
                ("folder_id", SqlValue::Null),
                ("filename", text(UNNAMED)),
                ("original_filename", text(UNNAMED)),
                ("mime_type", text("application/octet-stream")),
                ("size_bytes", SqlValue::Integer(0)),
                ("sha256", text(&"0".repeat(64))),
                ("processing_state", text("indexed")),
                ("favorite", SqlValue::Integer(0)),
                ("created_at", now.clone()),
                ("updated_at", now.clone()),
            ],
            SyncEntity::Album => vec![
                ("id", text(entity_id)),
                ("title", text(UNNAMED)),
                ("created_at", now.clone()),
                ("updated_at", now.clone()),
            ],
            SyncEntity::Blob => vec![
                ("id", text(entity_id)),
                ("asset_id", SqlValue::Null),
                ("backend", text(TELEGRAM_BACKEND)),
                ("kind", text("original")),
                ("object_key", text(&format!("{REMOTE_OBJECT_KEY_PREFIX}{entity_id}"))),
                ("size_bytes", SqlValue::Integer(0)),
                ("encryption_mode", text("none")),
                ("format_version", SqlValue::Integer(1)),
                ("created_at", now.clone()),
            ],
            SyncEntity::Thumbnail => vec![
                ("id", text(entity_id)),
                ("asset_id", text("")),
                ("blob_ref_id", SqlValue::Null),
                ("created_at", now.clone()),
            ],
            SyncEntity::ThumbnailPack => vec![
                ("id", text(entity_id)),
                ("blob_ref_id", SqlValue::Null),
                ("entry_count", SqlValue::Integer(0)),
                ("created_at", now.clone()),
            ],
            SyncEntity::AssetSource => {
                let mut columns: Vec<(&str, SqlValue)> =
                    key_values.iter().map(|(field, value)| (*field, text(value))).collect();
                columns.push(("bucket_kind", SqlValue::Null));
                columns.push(("added_at", now.clone()));
                columns
            }
            SyncEntity::Device => vec![
                ("id", text(entity_id)),
                ("name", text(UNNAMED)),
                ("platform", text("other")),
                ("public_key", text("")),
                ("added_at", now.clone()),
                ("is_current", SqlValue::Integer(0)),
                ("introduced_by", text(self.source.as_deref().unwrap_or(UNKNOWN_SOURCE))),
                ("first_seen_at", now.clone()),
                ("reviewed_at", if self.reviewed { now.clone() } else { SqlValue::Null }),
            ],
            SyncEntity::Person => vec![
                ("id", text(entity_id)),
                ("hidden", SqlValue::Integer(0)),
                ("created_at", now.clone()),
                ("updated_at", now.clone()),
            ],
            SyncEntity::AlbumItem
            | SyncEntity::AssetIndex
            | SyncEntity::Space
            | SyncEntity::Member
            | SyncEntity::SpaceMembership
            | SyncEntity::SpaceInvite => Vec::new(),
        };
        if tracked.own_space {
            columns.push(("space_id", text(&self.space_id)));
        }
        columns
            .into_iter()
            .map(|(column, value)| (column.to_owned(), value))
            .collect()
    }

    fn replace_parts(&self, blob_id: &str, parts: &[BlobPartRow]) -> Result<(), DomainError> {
        // Indexes are contiguous from 0 (`parts_from_wire`).
        self.conn
            .execute(
                "DELETE FROM blob_parts WHERE blob_ref_id = ? AND part_index >= ?",
                rusqlite::params![blob_id, parts.len() as i64],
            )
            .map_err(sql_error)?;
        let mut sorted: Vec<&BlobPartRow> = parts.iter().collect();
        sorted.sort_by_key(|part| part.part_index);
        for part in sorted {
            self.conn
                .execute(
                    "INSERT INTO blob_parts (blob_ref_id, part_index, channel_id, message_id, size_bytes) \
                     VALUES (?, ?, ?, ?, ?) ON CONFLICT (blob_ref_id, part_index) DO UPDATE SET \
                     channel_id = excluded.channel_id, message_id = excluded.message_id, size_bytes = excluded.size_bytes",
                    rusqlite::params![blob_id, part.part_index, part.channel_id, part.message_id, part.size_bytes],
                )
                .map_err(sql_error)?;
        }
        Ok(())
    }

    fn replace_pack_entries(&self, pack_id: &str, asset_ids: &[String]) -> Result<(), DomainError> {
        let marks = vec!["?"; asset_ids.len()].join(", ");
        let mut params = vec![SqlValue::Text(pack_id.to_owned())];
        params.extend(asset_ids.iter().map(|asset_id| SqlValue::Text(asset_id.clone())));
        let sql = if asset_ids.is_empty() {
            "DELETE FROM thumbnail_pack_entries WHERE pack_id = ?".to_owned()
        } else {
            format!("DELETE FROM thumbnail_pack_entries WHERE pack_id = ? AND asset_id NOT IN ({marks})")
        };
        self.conn
            .execute(&sql, rusqlite::params_from_iter(params.iter()))
            .map_err(sql_error)?;
        let mut sorted: Vec<&String> = asset_ids.iter().collect();
        sorted.sort();
        for asset_id in sorted {
            self.exec(
                "INSERT OR IGNORE INTO thumbnail_pack_entries (pack_id, asset_id) VALUES (?, ?)",
                &[pack_id, asset_id],
            )?;
        }
        Ok(())
    }

    fn write_album_item(&mut self, key: &str, fields: &Map<String, Value>) -> Result<BTreeSet<String>, DomainError> {
        let Ok((album_id, asset_id)) = split_album_item_key(key) else {
            return Ok(BTreeSet::new());
        };
        let mut written: BTreeSet<String> = fields
            .keys()
            .filter(|name| matches!(name.as_str(), "album_id" | "asset_id"))
            .cloned()
            .collect();
        let mut removed: Option<bool> = match fields.get(REMOVED_FIELD) {
            Some(Value::Bool(flag)) => Some(*flag),
            _ => None,
        };
        let mut created_at: Option<SqlValue> = None;
        if let Some(value) = fields.get("created_at") {
            if let Ok(converted) = from_wire(&ALBUM_ITEM, "created_at", value) {
                written.insert("created_at".to_owned());
                created_at = (converted != SqlValue::Null).then_some(converted);
            }
        }
        if self.foreign_album_item(&album_id, &asset_id)? {
            tracing::warn!(target: LOGGER, "Integrity: ignored an album_item op that references another space");
            return Ok(BTreeSet::new());
        }
        let exists = self
            .conn
            .query_row(
                "SELECT 1 FROM album_assets WHERE album_id = ? AND asset_id = ?",
                [&album_id, &asset_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(sql_error)?
            .is_some();
        match removed {
            None => {
                removed = Some(
                    !exists
                        && self
                            .clock_rows(&SyncEntity::AlbumItem, key)?
                            .contains_key(REMOVED_FIELD),
                );
            }
            Some(_) => {
                written.insert(REMOVED_FIELD.to_owned());
            }
        }
        if removed == Some(true)
            || self.is_purged(&SyncEntity::Asset, &asset_id)?
            || self.is_purged(&SyncEntity::Album, &album_id)?
        {
            if exists {
                self.exec(
                    "DELETE FROM album_assets WHERE album_id = ? AND asset_id = ?",
                    &[&album_id, &asset_id],
                )?;
            }
            return Ok(written);
        }
        if !exists {
            let at = created_at.unwrap_or_else(|| SqlValue::Text(self.now_text.clone()));
            self.conn
                .execute(
                    "INSERT INTO album_assets (album_id, asset_id, created_at) VALUES (?, ?, ?)",
                    rusqlite::params![album_id, asset_id, at],
                )
                .map_err(sql_error)?;
        } else if let Some(at) = created_at {
            self.conn
                .execute(
                    "UPDATE album_assets SET created_at = ? WHERE album_id = ? AND asset_id = ?",
                    rusqlite::params![at, album_id, asset_id],
                )
                .map_err(sql_error)?;
        }
        Ok(written)
    }

    /// Registry rules for remote device data; dropped fields keep their local clocks.
    fn device_values(
        &mut self,
        device_id: &str,
        values: BTreeMap<String, SqlValue>,
    ) -> Result<BTreeMap<String, SqlValue>, DomainError> {
        let row = query_rows(
            self.conn,
            "SELECT public_key, is_current FROM devices WHERE id = ?",
            &[SqlValue::Text(device_id.to_owned())],
        )?
        .into_iter()
        .next();
        let is_current = row
            .as_ref()
            .is_some_and(|row| matches!(col(row, "is_current"), SqlValue::Integer(value) if *value != 0));
        if self.device_id.as_deref() == Some(device_id) || is_current {
            // Peers may tell this device it was removed; nothing else about it is theirs to change.
            let allowed: BTreeMap<String, SqlValue> = if row.is_some() {
                values
                    .iter()
                    .filter(|(name, _)| *name == "removed_at")
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            } else {
                BTreeMap::new()
            };
            if values.keys().any(|name| !allowed.contains_key(name)) {
                tracing::warn!(target: LOGGER, "Integrity: ignored remote changes to this device's own registry row");
            }
            return Ok(allowed);
        }
        let mut kept = values;
        if let Some(row) = &row {
            if let Some(public_key) = col_text(row, "public_key").filter(|key| !key.is_empty()) {
                if kept
                    .get("public_key")
                    .is_some_and(|value| *value != SqlValue::Text(public_key.clone()))
                {
                    tracing::warn!(target: LOGGER, "Integrity: ignored a remote change of a registered device public key");
                    kept.remove("public_key");
                }
            }
        }
        if kept.get("removed_at") == Some(&SqlValue::Null) && self.removed_device_ids()?.contains(device_id) {
            tracing::warn!(target: LOGGER, "Integrity: ignored a remote re-activation of a removed device");
            kept.remove("removed_at");
        }
        Ok(kept)
    }

    fn removed_device_ids(&mut self) -> Result<&HashSet<String>, DomainError> {
        if self.removed_devices.is_none() {
            let value = get_state(self.conn, REMOVED_DEVICES, &self.space_id)?;
            let stored: Value = value
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Value::Array(Vec::new()));
            let ids: HashSet<String> = match stored {
                Value::Array(items) => items
                    .into_iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect(),
                _ => HashSet::new(),
            };
            self.removed_devices = Some(ids);
        }
        Ok(self.removed_devices.get_or_insert_with(HashSet::new))
    }

    // Cross-space references

    /// The asset exists here and belongs to another space (an unknown asset is not foreign).
    fn foreign_asset(&self, asset_id: &str) -> Result<bool, DomainError> {
        let space: Option<Option<String>> = self
            .conn
            .query_row("SELECT space_id FROM assets WHERE id = ?", [asset_id], |row| row.get(0))
            .optional()
            .map_err(sql_error)?;
        Ok(match space {
            None => false,
            Some(space) => space.as_deref() != Some(self.space_id.as_str()),
        })
    }

    /// Whether an item cannot go into this folder, so it goes to the root: a folder of another space (its owner would
    /// see a stranger's item counted there), or one that is purged here (nothing brings it back, or not yet, so the item
    /// would show nowhere; `repair_folders` does the same for folders). A folder nobody has sent yet is neither: the item
    /// keeps the id and appears in it when it arrives.
    fn unusable_parent(&mut self, entity: &SyncEntity, parent_id: &str) -> Result<bool, DomainError> {
        if let Some((_, space)) = self.folder(parent_id)? {
            let foreign = space.as_deref() != Some(self.space_id.as_str());
            if foreign {
                tracing::warn!(
                    target: LOGGER,
                    "Integrity: moved a synced {} to the root, its folder is in another space",
                    entity.as_str()
                );
            }
            return Ok(foreign);
        }
        Ok(*entity == SyncEntity::Asset && self.is_purged(&SyncEntity::Folder, parent_id)?)
    }

    /// A loaded row of another space: by its own `space_id`, else (thumbnails, asset sources) by its asset's.
    fn foreign_row(&self, row: &Row) -> Result<bool, DomainError> {
        if let Some(SqlValue::Text(space_id)) = row.get("space_id") {
            return Ok(space_id != &self.space_id);
        }
        match row.get("asset_id") {
            Some(SqlValue::Text(asset_id)) if !asset_id.is_empty() => self.foreign_asset(asset_id),
            _ => Ok(false),
        }
    }

    fn foreign_album_item(&self, album_id: &str, asset_id: &str) -> Result<bool, DomainError> {
        let album: Option<Option<String>> = self
            .conn
            .query_row("SELECT space_id FROM albums WHERE id = ?", [album_id], |row| row.get(0))
            .optional()
            .map_err(sql_error)?;
        if let Some(space) = album {
            if space.as_deref() != Some(self.space_id.as_str()) {
                return Ok(true);
            }
        }
        self.foreign_asset(asset_id)
    }

    /// Whether a purge of this entity would remove rows of another space.
    fn foreign_target(&self, entity: &SyncEntity, entity_id: &str) -> Result<bool, DomainError> {
        match entity {
            SyncEntity::AssetIndex => self.foreign_asset(entity_id),
            SyncEntity::Device | SyncEntity::Person => Ok(false),
            SyncEntity::AlbumItem => match split_album_item_key(entity_id) {
                Ok((album_id, asset_id)) => self.foreign_album_item(&album_id, &asset_id),
                Err(_) => Ok(false),
            },
            _ => {
                let Some(tracked) = by_entity(entity) else {
                    return Ok(false);
                };
                match fetch_row(self.conn, tracked, entity_id)? {
                    Some(row) => self.foreign_row(&row),
                    None => Ok(false),
                }
            }
        }
    }

    fn exists(&self, entity: &SyncEntity, entity_id: &str) -> Result<bool, DomainError> {
        match entity {
            SyncEntity::AssetIndex | SyncEntity::SpaceMembership | SyncEntity::SpaceInvite => Ok(false),
            SyncEntity::Member => space_apply::member_exists(self.conn, &self.space_id, entity_id),
            SyncEntity::Space => {
                Ok(entity_id == self.space_id && space_apply::space_exists(self.conn, &self.space_id)?)
            }
            SyncEntity::AlbumItem => match split_album_item_key(entity_id) {
                Ok((album_id, asset_id)) => Ok(self
                    .conn
                    .query_row(
                        "SELECT 1 FROM album_assets WHERE album_id = ? AND asset_id = ?",
                        [&album_id, &asset_id],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(sql_error)?
                    .is_some()),
                Err(_) => Ok(false),
            },
            _ => match by_entity(entity) {
                // `fetch_row` finds nothing for a malformed composite key.
                Some(tracked) => Ok(fetch_row(self.conn, tracked, entity_id)?.is_some()),
                None => Ok(false),
            },
        }
    }

    // Clocks and HLC

    /// Field → stored clock of one entity in this space (cached for the transaction).
    fn clock_rows(&mut self, entity: &SyncEntity, entity_id: &str) -> Result<BTreeMap<String, String>, DomainError> {
        let key: EntityKey = (entity.as_str().to_owned(), entity_id.to_owned());
        if let Some(cached) = self.clocks.get(&key) {
            return Ok(cached.clone());
        }
        let loaded = load_field_clocks(self.conn, &self.space_id, entity.as_str(), entity_id)?;
        self.clocks.insert(key, loaded.clone());
        Ok(loaded)
    }

    fn set_clock(&mut self, entity: &SyncEntity, entity_id: &str, name: &str, hlc: &str) -> Result<(), DomainError> {
        let clocks = self.clock_rows(entity, entity_id)?;
        let key: EntityKey = (entity.as_str().to_owned(), entity_id.to_owned());
        match clocks.get(name) {
            None => {
                self.conn
                    .execute(
                        "INSERT INTO sync_field_clocks (space_id, entity, entity_id, field, hlc) VALUES (?, ?, ?, ?, ?)",
                        [self.space_id.as_str(), entity.as_str(), entity_id, name, hlc],
                    )
                    .map_err(sql_error)?;
            }
            Some(stored) if stored.as_str() < hlc || !self.trusted(stored) => {
                self.conn
                    .execute(
                        "UPDATE sync_field_clocks SET hlc = ? WHERE space_id = ? AND entity = ? AND entity_id = ? \
                         AND field = ?",
                        [hlc, self.space_id.as_str(), entity.as_str(), entity_id, name],
                    )
                    .map_err(sql_error)?;
            }
            Some(_) => return Ok(()),
        }
        self.clocks
            .entry(key)
            .or_default()
            .insert(name.to_owned(), hlc.to_owned());
        Ok(())
    }

    /// The stored clock of a field; an untrusted (poisoned) one counts as absent so newer ops repair it.
    fn local_clock(&self, clocks: &BTreeMap<String, String>, name: &str) -> String {
        match clocks.get(name) {
            Some(stored) if self.trusted(stored) => stored.clone(),
            _ => String::new(),
        }
    }

    fn trusted(&self, hlc: &str) -> bool {
        trusted_clock(hlc, self.at_ms)
    }

    fn observe(&mut self, hlc: &str) {
        if hlc > self.max_hlc.as_str() && self.trusted(hlc) {
            self.max_hlc = hlc.to_owned();
        }
    }

    // Folder cycles

    fn folder(&self, folder_id: &str) -> Result<Option<(Option<String>, Option<String>)>, DomainError> {
        self.conn
            .query_row(
                "SELECT parent_id, space_id FROM folders WHERE id = ?",
                [folder_id],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()
            .map_err(sql_error)
    }

    fn repair_folders(&mut self) -> Result<(), DomainError> {
        if self.touched_folders.is_empty() {
            return Ok(());
        }
        let touched: Vec<String> = self.touched_folders.iter().cloned().collect();
        for folder_id in touched {
            let Some((Some(parent_id), space)) = self.folder(&folder_id)? else {
                continue;
            };
            if space.as_deref() != Some(self.space_id.as_str()) {
                continue;
            }
            if self.is_purged(&SyncEntity::Folder, &parent_id)? {
                self.move_to_root(&folder_id, "purged_parent")?;
                continue;
            }
            loop {
                let mut failure: Option<DomainError> = None;
                let cycle = {
                    let this = &*self;
                    find_folder_cycle(
                        &folder_id,
                        |id| match this.folder(id) {
                            Ok(Some((parent, space))) if space.as_deref() == Some(this.space_id.as_str()) => parent,
                            Ok(_) => None,
                            Err(err) => {
                                failure.get_or_insert(err);
                                None
                            }
                        },
                        DEFAULT_CYCLE_LIMIT,
                    )
                };
                if let Some(err) = failure {
                    return Err(err);
                }
                let Some(cycle) = cycle else {
                    break;
                };
                let mut clocks: HashMap<String, String> = HashMap::new();
                for member in &cycle {
                    let clock = self
                        .clock_rows(&SyncEntity::Folder, member)?
                        .get("parent_id")
                        .cloned()
                        .unwrap_or_default();
                    clocks.insert(member.clone(), clock);
                }
                let Some(breaker) = cycle_breaker(&cycle, &clocks).map(str::to_owned) else {
                    break;
                };
                if self.folder(&breaker)?.is_none() {
                    break;
                }
                self.move_to_root(&breaker, "cycle")?;
            }
        }
        Ok(())
    }

    fn move_to_root(&mut self, folder_id: &str, reason: &str) -> Result<(), DomainError> {
        self.conn
            .execute(
                "UPDATE folders SET parent_id = NULL, updated_at = ? WHERE id = ?",
                [self.now_text.as_str(), folder_id],
            )
            .map_err(sql_error)?;
        self.notices.push(json!({
            "kind": "folder_moved_to_root",
            "folder_id": folder_id,
            "reason": reason,
            "at": format_datetime(&self.now),
        }));
        tracing::info!(target: LOGGER, "Moved a synced folder to the root ({reason})");
        Ok(())
    }
}

/// Whether an id has the shape of the ids of its entity (`bento_domain::ids`): caches and exports make paths of them.
/// Devices, members and spaces have their own rules.
fn is_valid_key(entity: &SyncEntity, entity_id: &str) -> bool {
    match entity {
        SyncEntity::Folder
        | SyncEntity::Asset
        | SyncEntity::Album
        | SyncEntity::Thumbnail
        | SyncEntity::ThumbnailPack
        | SyncEntity::AssetIndex
        | SyncEntity::Person => is_entity_id(entity_id),
        SyncEntity::Blob => is_remote_blob_id(entity_id),
        SyncEntity::AlbumItem => split_album_item_key(entity_id)
            .is_ok_and(|(album_id, asset_id)| is_entity_id(&album_id) && is_entity_id(&asset_id)),
        SyncEntity::AssetSource => {
            split_composite_key(&ASSET_SOURCE, entity_id).is_ok_and(|parts| is_entity_id(&parts[0]))
        }
        SyncEntity::Device
        | SyncEntity::Space
        | SyncEntity::Member
        | SyncEntity::SpaceMembership
        | SyncEntity::SpaceInvite => true,
    }
}

/// The op that creates a folder, asset or album: `created_at` never changes, so no other op carries it.
fn is_creation(operation: &SyncOperation) -> bool {
    is_attributed(operation.entity)
        && operation.kind == SyncOpKind::Upsert
        && operation.fields.contains_key("created_at")
}

/// An id column stored as text.
fn stored_id(value: &SqlValue) -> Option<i64> {
    match value {
        SqlValue::Integer(id) => Some(*id),
        SqlValue::Text(text) => text.parse().ok(),
        _ => None,
    }
}

/// Whether this `created_at` is one a folder can be written with.
fn creates_folder(created_at: Option<&Value>) -> bool {
    created_at.is_some_and(|value| {
        from_wire(&super::mapping::FOLDER, "created_at", value).is_ok_and(|value| value != SqlValue::Null)
    })
}

/// [`ApplyContext::last_dated_purge`], read from the catalog.
fn last_dated_purge(
    conn: &Connection,
    space_id: &str,
    entity: &SyncEntity,
    entity_id: &str,
) -> Result<Option<String>, DomainError> {
    if *entity != SyncEntity::Folder || space_id == PERSONAL_SPACE_ID {
        return Ok(None);
    }
    let purge: Option<String> = conn
        .query_row(
            "SELECT hlc FROM sync_purged WHERE space_id = ? AND entity = 'folder' AND entity_id = ?",
            [space_id, entity_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    // Last: telling a dated folder costs more than looking for its purge, and few were purged.
    Ok(purge.filter(|_| is_photo_folder_id(space_id, entity_id)))
}

fn set_column(columns: &mut Vec<(String, SqlValue)>, column: &str, value: SqlValue) {
    match columns.iter_mut().find(|(name, _)| name == column) {
        Some(slot) => slot.1 = value,
        None => columns.push((column.to_owned(), value)),
    }
}

fn insert_row(conn: &Connection, table: &str, columns: &[(String, SqlValue)]) -> Result<(), DomainError> {
    if columns.is_empty() {
        return Err(internal_error(format!("Nothing to insert into {table}")));
    }
    let names: Vec<&str> = columns.iter().map(|(name, _)| name.as_str()).collect();
    let marks = vec!["?"; columns.len()].join(", ");
    let params: Vec<&SqlValue> = columns.iter().map(|(_, value)| value).collect();
    conn.execute(
        &format!("INSERT INTO {table} ({}) VALUES ({marks})", names.join(", ")),
        rusqlite::params_from_iter(params),
    )
    .map(|_| ())
    .map_err(sql_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::*;
    use bento_domain::sync::Hlc;
    use futures::stream;

    const LOCAL: &str = "dev_local";
    const PEER: &str = "dev_peer";

    fn iso() -> String {
        format_datetime(&NOW)
    }

    fn hlc(ms: i64, counter: i64, device: &str) -> String {
        format!("{ms:016}-{counter:06}-{device}")
    }

    fn peer(ms: i64) -> String {
        hlc(ms, 0, PEER)
    }

    fn op(entity: SyncEntity, entity_id: &str, at: &str, fields: Value) -> SyncOperation {
        SyncOperation {
            op_id: format!("op-{entity_id}-{at}"),
            hlc: at.to_owned(),
            device_id: Hlc::parse(at)
                .map(|parsed| parsed.device_id)
                .unwrap_or_else(|_| PEER.to_owned()),
            entity,
            entity_id: entity_id.to_owned(),
            kind: SyncOpKind::Upsert,
            fields: fields.as_object().cloned().unwrap_or_default(),
        }
    }

    fn purge(entity: SyncEntity, entity_id: &str, at: &str) -> SyncOperation {
        SyncOperation {
            kind: SyncOpKind::Purge,
            ..op(entity, entity_id, at, json!({}))
        }
    }

    fn folder_fields() -> Value {
        json!({"name": "Docs", "parent_id": null, "created_at": iso(), "deleted_at": null})
    }

    fn asset_fields() -> Value {
        json!({
            "kind": "image",
            "mode": "photos",
            "folder_id": null,
            "filename": "a.jpg",
            "original_filename": "a.jpg",
            "mime_type": "image/jpeg",
            "size_bytes": 10,
            "sha256": "a".repeat(64),
            "taken_at": null,
            "exif": {"camera": "x"},
            "favorite": false,
            "created_at": iso(),
            "deleted_at": null,
        })
    }

    fn with(base: Value, extra: Value) -> Value {
        let mut merged = base.as_object().cloned().unwrap();
        merged.extend(extra.as_object().cloned().unwrap());
        Value::Object(merged)
    }

    fn setup() -> TestDb {
        let test = TestDb::new();
        install_capture(&test);
        set_capture(&test.db, LOCAL);
        test
    }

    fn install_capture(test: &TestDb) {
        super::super::capture::install_change_capture_with(&test.db, fixed_ms(1_000), fixed_now());
    }

    fn applier(test: &TestDb, space: &str) -> SQLiteSyncApplier {
        SQLiteSyncApplier::with_clock(test.db.clone(), space, None, None, fixed_ms(1_000), fixed_now())
    }

    async fn apply(test: &TestDb, operations: &[SyncOperation]) -> i64 {
        apply_as(test, &format!("batch-{}", operations[0].hlc), operations).await
    }

    async fn apply_as(test: &TestDb, batch: &str, operations: &[SyncOperation]) -> i64 {
        applier(test, PERSONAL_SPACE_ID)
            .apply_batch(batch, 1, operations)
            .await
            .unwrap()
    }

    fn text(test: &TestDb, sql: &str) -> Option<String> {
        test.strings(sql).into_iter().next()
    }

    #[tokio::test]
    async fn concurrent_edits_keep_the_newest_value_per_field_regardless_of_arrival_order() {
        let test = setup();
        apply(&test, &[op(SyncEntity::Asset, "asset_1", &peer(10), asset_fields())]).await;
        let newer = op(
            SyncEntity::Asset,
            "asset_1",
            &hlc(30, 0, "dev_b"),
            json!({"filename": "b.jpg"}),
        );
        let older = op(
            SyncEntity::Asset,
            "asset_1",
            &hlc(20, 0, "dev_c"),
            json!({"filename": "c.jpg", "favorite": true}),
        );
        assert_eq!(apply(&test, &[newer]).await, 1);
        assert_eq!(apply(&test, &[older]).await, 1); // only `favorite` is newer than its clock
        assert_eq!(
            text(&test, "SELECT filename FROM assets WHERE id = 'asset_1'").as_deref(),
            Some("b.jpg")
        );
        assert_eq!(test.count("SELECT favorite FROM assets WHERE id = 'asset_1'"), 1);
        assert_eq!(
            text(&test, "SELECT exif FROM assets").as_deref(),
            Some("{\"camera\": \"x\"}")
        );
    }

    #[tokio::test]
    async fn equal_clocks_break_ties_by_device_id() {
        let test = setup();
        apply(&test, &[op(SyncEntity::Folder, "folder_1", &peer(10), folder_fields())]).await;
        apply(
            &test,
            &[
                op(
                    SyncEntity::Folder,
                    "folder_1",
                    &hlc(20, 0, "dev_b"),
                    json!({"name": "B"}),
                ),
                op(
                    SyncEntity::Folder,
                    "folder_1",
                    &hlc(20, 0, "dev_a"),
                    json!({"name": "A"}),
                ),
            ],
        )
        .await;
        assert_eq!(text(&test, "SELECT name FROM folders").as_deref(), Some("B"));
    }

    #[tokio::test]
    async fn trash_and_rename_both_apply_and_restore_with_newer_clock_wins() {
        let test = setup();
        apply(&test, &[op(SyncEntity::Asset, "asset_1", &peer(10), asset_fields())]).await;
        apply(
            &test,
            &[op(
                SyncEntity::Asset,
                "asset_1",
                &hlc(20, 0, "dev_a"),
                json!({"deleted_at": iso()}),
            )],
        )
        .await;
        apply(
            &test,
            &[op(
                SyncEntity::Asset,
                "asset_1",
                &hlc(19, 0, "dev_b"),
                json!({"filename": "renamed.jpg"}),
            )],
        )
        .await;
        assert_eq!(
            test.count("SELECT count(*) FROM assets WHERE deleted_at IS NOT NULL AND filename = 'renamed.jpg'"),
            1
        );
        apply(
            &test,
            &[op(
                SyncEntity::Asset,
                "asset_1",
                &hlc(15, 0, "dev_b"),
                json!({"deleted_at": null}),
            )],
        )
        .await;
        assert_eq!(
            test.count("SELECT count(*) FROM assets WHERE deleted_at IS NOT NULL"),
            1
        ); // older restore loses
        apply(
            &test,
            &[op(
                SyncEntity::Asset,
                "asset_1",
                &hlc(25, 0, "dev_b"),
                json!({"deleted_at": null}),
            )],
        )
        .await;
        assert_eq!(test.count("SELECT count(*) FROM assets WHERE deleted_at IS NULL"), 1);
    }

    #[tokio::test]
    async fn purge_is_terminal_and_cascades_like_the_schema() {
        let test = setup();
        apply(
            &test,
            &[
                op(SyncEntity::Asset, "asset_1", &peer(10), asset_fields()),
                op(
                    SyncEntity::Blob,
                    "blob_1",
                    &peer(11),
                    json!({
                        "asset_id": "asset_1",
                        "kind": "original",
                        "size_bytes": 5,
                        "sha256": null,
                        "encryption_mode": "aes_gcm_stream",
                        "key_epoch": 1,
                        "format_version": 2,
                        "parts": [{"index": 0, "channel_id": -100, "message_id": 4, "size_bytes": 5}],
                    }),
                ),
                op(
                    SyncEntity::Thumbnail,
                    "thumb_1",
                    &peer(12),
                    json!({"asset_id": "asset_1", "blob_id": "blob_t", "width": 1, "height": 1}),
                ),
                op(
                    SyncEntity::AlbumItem,
                    "album_1:asset_1",
                    &peer(13),
                    json!({"album_id": "album_1", "asset_id": "asset_1", "created_at": iso(), "removed": false}),
                ),
            ],
        )
        .await;
        assert_eq!(test.count("SELECT count(*) FROM album_assets"), 1);
        assert_eq!(
            text(&test, "SELECT channel_id FROM blob_parts").as_deref(),
            Some("-100")
        );
        assert_eq!(apply(&test, &[purge(SyncEntity::Asset, "asset_1", &peer(50))]).await, 1);
        assert_eq!(
            apply(
                &test,
                &[op(
                    SyncEntity::Asset,
                    "asset_1",
                    &peer(90),
                    json!({"filename": "zombie.jpg"})
                )]
            )
            .await,
            0
        );
        assert_eq!(apply(&test, &[purge(SyncEntity::Asset, "asset_1", &peer(91))]).await, 0);
        assert_eq!(
            apply(
                &test,
                &[op(
                    SyncEntity::AssetIndex,
                    "asset_1",
                    &peer(92),
                    json!({"ocr_text": "x"})
                )]
            )
            .await,
            0
        );
        assert_eq!(test.count("SELECT count(*) FROM assets"), 0);
        assert_eq!(test.count("SELECT count(*) FROM thumbnails"), 0);
        assert_eq!(test.count("SELECT count(*) FROM album_assets"), 0);
        assert_eq!(
            test.count("SELECT count(*) FROM blob_refs WHERE id = 'blob_1' AND asset_id IS NULL"),
            1
        );
        assert_eq!(test.count("SELECT count(*) FROM blob_parts"), 1);
        assert_eq!(
            text(
                &test,
                "SELECT hlc FROM sync_purged WHERE space_id = 'personal' AND entity = 'asset'"
            ),
            Some(peer(50))
        );
    }

    #[tokio::test]
    async fn playback_blobs_sync_like_previews_and_a_purge_clears_the_local_copy_state() {
        let test = setup();
        let video = with(asset_fields(), json!({"kind": "video", "mime_type": "video/mp4"}));
        apply(
            &test,
            &[
                op(SyncEntity::Asset, "asset_1", &peer(10), video),
                op(
                    SyncEntity::Blob,
                    "blob_p",
                    &peer(11),
                    json!({
                        "asset_id": "asset_1",
                        "kind": "playback",
                        "size_bytes": 5,
                        "sha256": null,
                        "encryption_mode": "aes_gcm_stream",
                        "key_epoch": 1,
                        "format_version": 2,
                        "parts": [{"index": 0, "channel_id": -100, "message_id": 4, "size_bytes": 5}],
                    }),
                ),
            ],
        )
        .await;
        assert_eq!(
            text(&test, "SELECT kind FROM blob_refs WHERE id = 'blob_p'").as_deref(),
            Some("playback")
        );
        assert_eq!(
            test.count("SELECT count(*) FROM blob_parts WHERE blob_ref_id = 'blob_p'"),
            1
        );
        assert!(test.outbox().is_empty());
        test.exec(&format!(
            "INSERT INTO playback_copies (asset_id, state, attempts, updated_at) VALUES ('asset_1', 'ready', 0, '{}')",
            iso()
        ));

        assert_eq!(apply(&test, &[purge(SyncEntity::Asset, "asset_1", &peer(50))]).await, 1);

        assert_eq!(test.count("SELECT count(*) FROM playback_copies"), 0);
        assert_eq!(
            test.count("SELECT count(*) FROM blob_refs WHERE id = 'blob_p' AND asset_id IS NULL"),
            1
        );
    }

    #[tokio::test]
    async fn applied_ops_are_never_captured_but_advance_the_local_hlc() {
        let test = setup();
        apply(
            &test,
            &[op(SyncEntity::Folder, "folder_1", &peer(5_000), folder_fields())],
        )
        .await;
        assert!(test.outbox().is_empty());
        let last = text(&test, "SELECT value FROM sync_state WHERE key = 'last_hlc'").unwrap();
        assert!(last > peer(5_000) && last.ends_with(LOCAL));
        let source = super::super::store::SQLiteHlcSource::with_clock(test.db.clone(), fixed_ms(1_000), fixed_now());
        assert!(source.next().await.unwrap() > peer(5_000));
    }

    #[tokio::test]
    async fn reapplying_a_batch_or_its_ops_changes_nothing() {
        let test = setup();
        let operations = [
            op(SyncEntity::Folder, "folder_1", &peer(10), folder_fields()),
            op(SyncEntity::Folder, "folder_1", &peer(11), json!({"name": "B"})),
        ];
        assert_eq!(apply_as(&test, "batch-1", &operations).await, 5);
        assert_eq!(apply_as(&test, "batch-1", &operations).await, 0);
        assert_eq!(apply_as(&test, "batch-resent", &operations).await, 0);
    }

    #[tokio::test]
    async fn folder_cycles_move_the_latest_mover_to_the_root_in_any_order() {
        let mut results = Vec::new();
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            let test = TestDb::new();
            set_capture(&test.db, LOCAL);
            apply(
                &test,
                &[
                    op(
                        SyncEntity::Folder,
                        "folder_a",
                        &peer(1),
                        with(folder_fields(), json!({"name": "A"})),
                    ),
                    op(
                        SyncEntity::Folder,
                        "folder_b",
                        &peer(2),
                        with(folder_fields(), json!({"name": "B"})),
                    ),
                    op(
                        SyncEntity::Folder,
                        "folder_c",
                        &peer(3),
                        with(folder_fields(), json!({"name": "C"})),
                    ),
                ],
            )
            .await;
            let moves = [
                op(
                    SyncEntity::Folder,
                    "folder_a",
                    &hlc(10, 0, "dev_a"),
                    json!({"parent_id": "folder_b"}),
                ),
                op(
                    SyncEntity::Folder,
                    "folder_b",
                    &hlc(11, 0, "dev_b"),
                    json!({"parent_id": "folder_c"}),
                ),
                op(
                    SyncEntity::Folder,
                    "folder_c",
                    &hlc(12, 0, "dev_c"),
                    json!({"parent_id": "folder_a"}),
                ),
            ];
            for index in order {
                apply(&test, &[moves[index].clone()]).await;
            }
            let parents: BTreeMap<String, Option<String>> = test.conn(|conn| {
                let rows = query_rows(conn, "SELECT id, parent_id FROM folders", &[]).unwrap();
                rows.iter()
                    .map(|row| (col_text(row, "id").unwrap(), col_text(row, "parent_id")))
                    .collect()
            });
            results.push(parents);
        }
        let expected: BTreeMap<String, Option<String>> = [
            ("folder_a".to_owned(), Some("folder_b".to_owned())),
            ("folder_b".to_owned(), Some("folder_c".to_owned())),
            ("folder_c".to_owned(), None),
        ]
        .into_iter()
        .collect();
        assert!(results.iter().all(|result| *result == expected), "{results:?}");
    }

    #[tokio::test]
    async fn parent_pointing_to_a_purged_folder_moves_to_the_root_with_a_notice() {
        let test = setup();
        apply(
            &test,
            &[
                op(SyncEntity::Folder, "folder_p", &peer(1), folder_fields()),
                op(SyncEntity::Folder, "folder_c", &peer(2), folder_fields()),
            ],
        )
        .await;
        apply(&test, &[purge(SyncEntity::Folder, "folder_p", &peer(5))]).await;
        apply(
            &test,
            &[op(
                SyncEntity::Folder,
                "folder_c",
                &hlc(4, 0, "dev_late"),
                json!({"parent_id": "folder_p"}),
            )],
        )
        .await;
        assert_eq!(
            test.count("SELECT count(*) FROM folders WHERE id = 'folder_c' AND parent_id IS NULL"),
            1
        );
        let notice = text(&test, "SELECT value FROM sync_state WHERE key = 'last_notice'").unwrap();
        let parsed: Value = serde_json::from_str(&notice).unwrap();
        assert_eq!(parsed["reason"], "purged_parent");
        assert!(notice.starts_with("{\"at\": "), "{notice}");
    }

    #[tokio::test]
    async fn unknown_references_are_applied_as_is() {
        let test = setup();
        apply(
            &test,
            &[
                op(
                    SyncEntity::Asset,
                    "asset_1",
                    &peer(10),
                    with(asset_fields(), json!({"folder_id": "folder_not_yet_here"})),
                ),
                op(
                    SyncEntity::Thumbnail,
                    "thumb_1",
                    &peer(11),
                    json!({"asset_id": "asset_unknown", "blob_id": "blob_unknown", "width": 2, "height": 2}),
                ),
            ],
        )
        .await;
        assert_eq!(
            text(&test, "SELECT folder_id FROM assets").as_deref(),
            Some("folder_not_yet_here")
        );
        assert_eq!(
            text(&test, "SELECT blob_ref_id FROM thumbnails").as_deref(),
            Some("blob_unknown")
        );
        assert_eq!(test.count("PRAGMA foreign_keys"), 1);
    }

    #[tokio::test]
    async fn album_item_removal_beats_older_adds_and_snapshots_honour_tombstones() {
        let test = setup();
        let key = "album_1:asset_1";
        let item = json!({"album_id": "album_1", "asset_id": "asset_1", "created_at": iso(), "removed": false});
        apply(&test, &[op(SyncEntity::AlbumItem, key, &peer(10), item.clone())]).await;
        apply(
            &test,
            &[op(
                SyncEntity::AlbumItem,
                key,
                &peer(20),
                json!({"removed": true, "album_id": "album_1", "asset_id": "asset_1"}),
            )],
        )
        .await;
        apply(
            &test,
            &[op(SyncEntity::AlbumItem, key, &hlc(15, 0, "dev_stale"), item.clone())],
        )
        .await;
        assert_eq!(test.count("SELECT count(*) FROM album_assets"), 0);

        let state = EntityState {
            entity: SyncEntity::AlbumItem,
            entity_id: key.to_owned(),
            fields: item.as_object().cloned().unwrap(),
            clocks: item
                .as_object()
                .unwrap()
                .keys()
                .map(|name| (name.clone(), peer(12)))
                .collect(),
        };
        let states = stream::iter(vec![Ok(state)]).boxed();
        applier(&test, PERSONAL_SPACE_ID)
            .apply_snapshot(states, &[], None)
            .await
            .unwrap();
        assert_eq!(test.count("SELECT count(*) FROM album_assets"), 0);
    }

    #[tokio::test]
    async fn asset_sources_apply_by_composite_key_and_go_with_their_asset() {
        let test = setup();
        let key = "asset_1:dev_phone:phone_folder:WhatsApp: Images";
        let fields = json!({
            "asset_id": "asset_1",
            "device_id": "dev_phone",
            "kind": "phone_folder",
            "label": "WhatsApp: Images",
            "bucket_kind": null,
            "added_at": iso(),
        });
        apply(
            &test,
            &[
                op(
                    SyncEntity::Asset,
                    "asset_1",
                    &peer(10),
                    with(asset_fields(), json!({"placement": null, "rotation": 90})),
                ),
                op(SyncEntity::AssetSource, key, &peer(11), fields.clone()),
                op(
                    SyncEntity::AssetSource,
                    "asset_1:dev_phone:upload:",
                    &peer(12),
                    with(fields.clone(), json!({"kind": "upload", "label": ""})),
                ),
                op(
                    SyncEntity::AssetSource,
                    "asset_1:dev_x:upload:",
                    &peer(13),
                    with(fields.clone(), json!({"device_id": "dev_other"})),
                ),
            ],
        )
        .await;
        apply(
            &test,
            &[op(
                SyncEntity::AssetSource,
                key,
                &peer(14),
                json!({"bucket_kind": "camera"}),
            )],
        )
        .await;
        assert_eq!(
            text(&test, "SELECT placement || ':' || rotation FROM assets").as_deref(),
            Some("auto:90")
        );
        let rows = test.strings(
            "SELECT device_id || '|' || kind || '|' || label || '|' || coalesce(bucket_kind, '-') FROM asset_sources \
             ORDER BY device_id, kind, label",
        );
        assert_eq!(
            rows,
            vec![
                "dev_phone|phone_folder|WhatsApp: Images|camera",
                "dev_phone|upload||-",
                "dev_x|upload||-"
            ]
        );
        assert!(test.outbox().is_empty());

        apply(
            &test,
            &[purge(SyncEntity::AssetSource, "asset_1:dev_x:upload:", &peer(20))],
        )
        .await;
        assert_eq!(test.count("SELECT count(*) FROM asset_sources"), 2);
        apply(&test, &[purge(SyncEntity::Asset, "asset_1", &peer(30))]).await;
        let late = op(
            SyncEntity::AssetSource,
            "asset_1:dev_y:share:",
            &peer(40),
            with(fields, json!({"device_id": "dev_y", "kind": "share", "label": ""})),
        );
        assert!(apply(&test, &[late]).await > 0);
        assert_eq!(test.count("SELECT count(*) FROM asset_sources"), 0);
    }

    #[tokio::test]
    async fn a_space_op_never_changes_a_row_of_another_space_and_rows_it_creates_are_its_own() {
        let test = setup();
        apply(&test, &[op(SyncEntity::Asset, "asset_1", &peer(10), asset_fields())]).await;
        let family = applier(&test, "spc_family");
        let changed = family
            .apply_batch(
                "b-f1",
                1,
                &[op(
                    SyncEntity::Asset,
                    "asset_1",
                    &peer(20),
                    json!({"filename": "x.jpg"}),
                )],
            )
            .await
            .unwrap();
        assert_eq!(changed, 0);
        assert_eq!(
            text(&test, "SELECT filename FROM assets WHERE id = 'asset_1'").as_deref(),
            Some("a.jpg")
        );
        assert_eq!(
            family
                .apply_batch("b-f2", 2, &[purge(SyncEntity::Asset, "asset_1", &peer(21))])
                .await
                .unwrap(),
            0
        );
        assert_eq!(test.count("SELECT count(*) FROM assets"), 1);

        family
            .apply_batch(
                "b-f3",
                3,
                &[op(SyncEntity::Asset, "asset_2", &peer(22), asset_fields())],
            )
            .await
            .unwrap();
        assert_eq!(
            text(&test, "SELECT space_id FROM assets WHERE id = 'asset_2'").as_deref(),
            Some("spc_family")
        );
        assert!(
            test.count(
                "SELECT count(*) FROM sync_field_clocks WHERE space_id = 'spc_family' AND entity_id = 'asset_2'"
            ) > 0
        );
        assert_eq!(
            family
                .apply_batch(
                    "b-f4",
                    4,
                    &[op(SyncEntity::Device, "dev_x", &peer(23), json!({"name": "X"}))]
                )
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            test.count("SELECT count(*) FROM sync_applied_batches WHERE space_id = 'spc_family'"),
            4
        );
        assert_eq!(family.apply_batch("b-f1", 1, &[]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn device_registry_rules_hold_for_remote_ops() {
        let test = setup();
        test.exec(
            "INSERT INTO devices (id, name, platform, public_key, added_at, is_current) VALUES \
             ('dev_local', 'Laptop', 'linux', 'pk_local', '2026-01-01 12:00:00.000000', 1), \
             ('dev_known', 'Phone', 'android', 'pk_known', '2026-01-01 12:00:00.000000', 0)",
        );
        test.exec(
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) VALUES \
             ('personal', 'removed_device_ids', '[\"dev_known\"]', '2026-01-01 12:00:00.000000')",
        );
        let applied = applier(&test, PERSONAL_SPACE_ID)
            .apply_batch_from(
                "b-dev",
                1,
                &[
                    op(
                        SyncEntity::Device,
                        "dev_local",
                        &peer(10),
                        json!({"name": "Hacked", "removed_at": iso()}),
                    ),
                    op(
                        SyncEntity::Device,
                        "dev_known",
                        &peer(11),
                        json!({"public_key": "pk_evil", "removed_at": null}),
                    ),
                    op(
                        SyncEntity::Device,
                        "dev_new",
                        &peer(12),
                        json!({"name": "Tablet", "platform": "android", "public_key": "pk_new", "added_at": iso()}),
                    ),
                    purge(SyncEntity::Device, "dev_known", &peer(13)),
                ],
                Some("dev_known"),
                None,
            )
            .await
            .unwrap();
        assert_eq!(applied, 5); // removed_at of this device + the four fields of the new one
        assert_eq!(
            text(&test, "SELECT name FROM devices WHERE id = 'dev_local'").as_deref(),
            Some("Laptop")
        );
        assert_eq!(
            test.count("SELECT count(*) FROM devices WHERE id = 'dev_local' AND removed_at IS NOT NULL"),
            1
        );
        assert_eq!(
            text(&test, "SELECT public_key FROM devices WHERE id = 'dev_known'").as_deref(),
            Some("pk_known")
        );
        assert_eq!(
            text(
                &test,
                "SELECT introduced_by || ':' || coalesce(reviewed_at, '-') FROM devices WHERE id = 'dev_new'"
            )
            .as_deref(),
            Some("dev_known:-")
        );
        assert_eq!(
            test.count("SELECT count(*) FROM devices WHERE id = 'dev_known' AND last_seen_at IS NOT NULL"),
            1
        );
    }

    #[tokio::test]
    async fn untrusted_clocks_are_skipped() {
        let test = setup();
        let ahead = hlc(1_000 + 10 * 60 * 1000, 0, PEER);
        assert_eq!(
            apply(&test, &[op(SyncEntity::Folder, "folder_1", &ahead, folder_fields())]).await,
            0
        );
        assert_eq!(test.count("SELECT count(*) FROM folders"), 0);
    }

    #[tokio::test]
    async fn asset_index_ops_are_journaled_until_written_and_recovered() {
        let test = setup();
        apply(&test, &[op(SyncEntity::Asset, "asset_1", &peer(10), asset_fields())]).await;
        apply(
            &test,
            &[op(
                SyncEntity::AssetIndex,
                "asset_1",
                &peer(11),
                json!({"ocr_text": "hola"}),
            )],
        )
        .await;
        // Without an index the journal is still cleared after the commit.
        assert_eq!(
            test.count("SELECT count(*) FROM sync_state WHERE key LIKE 'pending_index:%'"),
            0
        );
        test.exec(
            "INSERT INTO sync_state (key, value, updated_at) VALUES \
             ('pending_index:spc_family/batch-x', '{\"index\": {}, \"purged\": [\"asset_9\"]}', '2026-01-01 12:00:00.000000'), \
             ('pending_index:broken', 'not json', '2026-01-01 12:00:00.000000')",
        );
        applier(&test, PERSONAL_SPACE_ID).recover_pending_index().await.unwrap();
        assert_eq!(
            test.count("SELECT count(*) FROM sync_state WHERE key LIKE 'pending_index:%'"),
            0
        );
        assert_eq!(
            parse_journal("{\"index\": {\"a\": {\"ocr_text\": \"x\"}}, \"purged\": [\"b\"]}")
                .map(|(work, purged)| (work.keys().cloned().collect::<Vec<_>>(), purged)),
            Some((vec!["a".to_owned()], vec!["b".to_owned()]))
        );
        assert_eq!(parse_journal("[]"), None);
    }

    #[test]
    fn asset_ops_with_listed_exif_text_are_repaired_on_apply() {
        let fields = json!({
            "exif": {
                "DateTimeOriginal": "2024:03:05 10:00:00",
                "GPSDateStamp": ["2024:03:05"],
                "GPSTimeStamp": [13.0, 0.0, 0.0],
                "GPSLatitude": [33.0, 52.0, 4.2],
                "GPSLatitudeRef": ["S"],
                "GPSLongitude": [70.0, 40.0, 0.0],
                "GPSLongitudeRef": ["W"],
            },
            "gps_lat": 33.867833,
            "gps_lon": 70.666667,
            "created_at": "2026-01-01T12:00:00+00:00",
            "taken_at": "2024-03-05T10:00:00+00:00",
            "taken_offset_min": null,
            "taken_local": "2024-03-05T10:00:00.000000",
            "taken_source": "exif_zone",
        });
        let repaired = repair_asset_fields(fields.as_object().unwrap()).unwrap();
        assert_eq!(repaired["exif"]["GPSLatitudeRef"], json!("S"));
        assert_eq!(repaired["exif"]["GPSDateStamp"], json!("2024:03:05"));
        assert_eq!(repaired["gps_lat"], json!(-33.867833));
        assert_eq!(repaired["gps_lon"], json!(-70.666667));
        assert_eq!(repaired["taken_source"], json!("exif_gps"));
        assert_eq!(repaired["taken_at"], json!("2024-03-05T13:00:00+00:00"));
        assert_eq!(repaired["taken_offset_min"], json!(-180));
        assert_eq!(repaired["taken_local"], json!("2024-03-05T10:00:00.000000"));

        // An exif-only op gains no derived fields (their clocks would not match); a sound op is untouched.
        let exif_only = json!({"exif": fields["exif"].clone()});
        let repaired = repair_asset_fields(exif_only.as_object().unwrap()).unwrap();
        assert_eq!(repaired.keys().collect::<Vec<_>>(), vec!["exif"]);
        let sound = json!({"exif": {"GPSLatitudeRef": "S"}, "gps_lat": -1.0});
        assert_eq!(repair_asset_fields(sound.as_object().unwrap()), None);
    }
}

#[async_trait]
impl bento_ports::sync::SyncApplierPort for SQLiteSyncApplier {
    async fn apply_batch_from(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
        sender: Option<&str>,
        sent_at: Option<DateTime<Utc>>,
    ) -> Result<i64, DomainError> {
        SQLiteSyncApplier::apply_batch_from(self, batch_id, message_id, operations, sender, sent_at).await
    }

    async fn apply_signed_batch(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
        signer: i64,
        registry: &Registry,
    ) -> Result<SignedApply, DomainError> {
        SQLiteSyncApplier::apply_signed_batch(self, batch_id, message_id, operations, signer, registry).await
    }

    async fn apply_attribution(&self, rows: &[AttributionRow]) -> Result<(), DomainError> {
        SQLiteSyncApplier::apply_attribution(self, rows).await
    }

    async fn record_own_creations(&self, operations: &[SyncOperation], user_id: i64) -> Result<(), DomainError> {
        SQLiteSyncApplier::record_own_creations(self, operations, user_id).await
    }

    async fn apply_and_record_signed_batch(
        &self,
        batch_id: &str,
        operations: &[SyncOperation],
        signer: i64,
        registry: &Registry,
        _outbox: &dyn SyncOutboxPort,
    ) -> Result<SignedApply, DomainError> {
        SQLiteSyncApplier::apply_and_record_signed_batch(self, batch_id, operations, signer, registry).await
    }
}

//! Outbox flush planning: the hold rule and batch size limits.
//!
//! Hold rule (architecture § Sync capture details): `asset`, `thumbnail`, `album_item`, `asset_source`, and
//! `asset_index` upserts wait in the outbox until their asset has a remote original, and are released right after
//! that asset's `blob` op, so peers never see assets they cannot download. Purges are never held.
//!
//! Shared spaces: whoever creates the `asset` row is its creator (who may purge it), and a batch boundary may separate
//! two ops, so an op that names an asset never leaves before the asset's own op: another member could take the id.
//! The `asset` op goes right before its original `blob` (in the same batch), and other blobs of the asset (previews,
//! playback) are held like its thumbnails.
//!
//! Size rule (architecture § Batches): a batch holds at most `MAX_BATCH_BYTES` of op JSON, or one larger op. An
//! `asset_index` op over `MAX_INDEX_OP_BYTES` is cut down first; any op still over `MAX_OP_BYTES` could never be
//! delivered (receivers skip a batch over their limits whole) and is dropped. So every batch stays far below the
//! receivers' 16 MiB inflate limit and 8 MiB document limit.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use bento_domain::storage::BlobKind;
use bento_domain::sync::{NEW_IN_0_9, SyncEntity, SyncOpKind, SyncOperation};
use bento_domain::sync_index::{MAX_INDEX_OP_BYTES, fit_index_fields};
use bento_domain::vault::canonical_json;
use bento_ports::sync::{AssetHoldState, OutboxEntry};

pub const MAX_BATCH_OPS: i64 = 256;
pub const MAX_BATCH_BYTES: i64 = 512 * 1024;
/// Largest op JSON the flush publishes: a batch holding only it stays below half the receivers' document limit.
pub const MAX_OP_BYTES: i64 = 4 * 1024 * 1024;

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// The asset an op must wait for, or `None` when the op is never held. `shared`: in a shared space.
pub fn held_asset_id(op: &SyncOperation, shared: bool) -> Option<String> {
    if op.kind == SyncOpKind::Purge {
        return None;
    }
    match op.entity {
        SyncEntity::Asset | SyncEntity::AssetIndex => Some(op.entity_id.clone()),
        SyncEntity::Thumbnail => non_empty_str(op.fields.get("asset_id")),
        SyncEntity::AlbumItem => non_empty_str(op.fields.get("asset_id")).or_else(|| {
            // `album_id:asset_id`: the part after the first colon.
            let (_, asset_id) = op.entity_id.split_once(':')?;
            Some(asset_id.to_string()).filter(|asset_id| !asset_id.is_empty())
        }),
        SyncEntity::AssetSource => non_empty_str(op.fields.get("asset_id")).or_else(|| {
            // `asset_id:device_id:kind:label`: the part before the first colon.
            let asset_id = op.entity_id.split(':').next().unwrap_or_default();
            Some(asset_id.to_string()).filter(|asset_id| !asset_id.is_empty())
        }),
        SyncEntity::Blob if shared && released_asset_id(op).is_none() => non_empty_str(op.fields.get("asset_id")),
        _ => None,
    }
}

/// The asset whose held ops follow this op: a remote original `blob` upsert.
pub fn released_asset_id(op: &SyncOperation) -> Option<String> {
    if op.entity != SyncEntity::Blob || op.kind != SyncOpKind::Upsert {
        return None;
    }
    if op.fields.get("kind").and_then(Value::as_str) != Some(BlobKind::Original.as_str()) {
        return None;
    }
    non_empty_str(op.fields.get("asset_id"))
}

pub fn assets_to_check<'a>(entries: impl IntoIterator<Item = &'a OutboxEntry>, shared: bool) -> HashSet<String> {
    entries
        .into_iter()
        .filter_map(|entry| held_asset_id(&entry.operation, shared))
        .collect()
}

/// Encoded size of an op as it travels (canonical JSON of `to_dict()`).
pub fn op_size(operation: &SyncOperation) -> i64 {
    canonical_json(&Value::Object(operation.to_dict())).len() as i64
}

/// The entry as it is published: an oversized `asset_index` op is cut down (rows recorded before the cap existed),
/// and anything still over `max_op_bytes` is `None`.
pub fn deliverable(entry: &OutboxEntry, max_op_bytes: i64) -> Option<OutboxEntry> {
    let operation = &entry.operation;
    if entry.size_bytes > MAX_INDEX_OP_BYTES as i64
        && operation.entity == SyncEntity::AssetIndex
        && operation.kind == SyncOpKind::Upsert
    {
        let mut fitted = operation.clone();
        fitted.fields = fit_index_fields(&operation.fields, MAX_INDEX_OP_BYTES);
        let size_bytes = op_size(&fitted);
        let cut = OutboxEntry {
            seq: entry.seq,
            operation: fitted,
            size_bytes,
        };
        return (cut.size_bytes <= max_op_bytes).then_some(cut);
    }
    (entry.size_bytes <= max_op_bytes).then(|| entry.clone())
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlushPlan {
    pub batches: Vec<Vec<OutboxEntry>>,
    /// Seqs removed from the outbox unpublished: held ops whose asset no longer exists (the asset's purge op makes
    /// them moot) and `oversized` ops.
    pub dropped: Vec<i64>,
    /// Seqs that stay in the outbox until their asset has a remote original.
    pub held: Vec<i64>,
    /// Seqs of ops over the op size cap, which no receiver would accept.
    pub oversized: Vec<i64>,
}

impl FlushPlan {
    pub fn op_count(&self) -> i64 {
        self.batches.iter().map(|batch| batch.len() as i64).sum()
    }
}

/// Keyword arguments of [`plan_flush`] (defaults: the module limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanFlushOptions {
    pub max_ops: i64,
    pub max_bytes: i64,
    pub max_op_bytes: i64,
    /// Order for a shared space (see the module docs).
    pub shared: bool,
}

impl Default for PlanFlushOptions {
    fn default() -> Self {
        Self {
            max_ops: MAX_BATCH_OPS,
            max_bytes: MAX_BATCH_BYTES,
            max_op_bytes: MAX_OP_BYTES,
            shared: false,
        }
    }
}

fn is_local_thumbnail(operation: &SyncOperation) -> bool {
    matches!(operation.entity, SyncEntity::Thumbnail | SyncEntity::ThumbnailPack)
        && operation.kind == SyncOpKind::Upsert
        && operation
            .fields
            .get("blob_id")
            .and_then(Value::as_str)
            .is_some_and(|blob_id| blob_id.starts_with("local_"))
}

/// Order publishable entries (held ops right after their releasing blob op) and split them into batches.
pub fn plan_flush(
    entries: &[OutboxEntry],
    asset_states: &HashMap<String, AssetHoldState>,
    options: PlanFlushOptions,
) -> FlushPlan {
    let mut fitted: Vec<OutboxEntry> = Vec::with_capacity(entries.len());
    let mut oversized: Vec<i64> = Vec::new();
    for entry in entries {
        match deliverable(entry, options.max_op_bytes) {
            Some(published) => fitted.push(published),
            None => {
                tracing::warn!(
                    "Dropped a {} op of {} bytes: it exceeds the sync op size cap",
                    entry.operation.entity.as_str(),
                    entry.size_bytes
                );
                oversized.push(entry.seq);
            }
        }
    }

    let mut releasing_seq: HashMap<String, i64> = HashMap::new();
    for entry in &fitted {
        if let Some(asset_id) = released_asset_id(&entry.operation) {
            releasing_seq.entry(asset_id).or_insert(entry.seq);
        }
    }

    let mut ordered: Vec<OutboxEntry> = Vec::with_capacity(fitted.len());
    // Insertion-ordered, so the defensive drain below is deterministic.
    let mut deferred: Vec<(String, Vec<OutboxEntry>)> = Vec::new();
    let mut dropped: Vec<i64> = Vec::new();
    let mut held: Vec<i64> = Vec::new();
    for entry in fitted {
        if is_local_thumbnail(&entry.operation) {
            dropped.push(entry.seq);
            continue;
        }
        if let Some(asset_id) = held_asset_id(&entry.operation, options.shared) {
            let state = asset_states.get(&asset_id).copied().unwrap_or(AssetHoldState::Missing);
            if state == AssetHoldState::Missing {
                dropped.push(entry.seq);
                continue;
            }
            if state == AssetHoldState::Local {
                held.push(entry.seq);
                continue;
            }
            if releasing_seq.get(&asset_id).is_some_and(|release| *release > entry.seq) {
                match deferred.iter_mut().find(|(id, _)| *id == asset_id) {
                    Some((_, list)) => list.push(entry),
                    None => deferred.push((asset_id, vec![entry])),
                }
                continue;
            }
        }
        let released = released_asset_id(&entry.operation);
        ordered.push(entry);
        if let Some(released) = released {
            if let Some(index) = deferred.iter().position(|(id, _)| *id == released) {
                let (_, list) = deferred.remove(index);
                ordered.extend(list);
            }
        }
    }
    for (_, remaining) in deferred {
        // The releasing blob op is in this plan, so `ordered` always drains `deferred`; keep it defensive.
        ordered.extend(remaining);
    }

    let batches = if options.shared {
        split_groups(assets_first(ordered), options.max_ops, options.max_bytes)
    } else {
        // Releases before 0.9 reject a whole batch that holds an entity they do not know: those ops go last, in
        // batches of their own.
        let (newer, known): (Vec<OutboxEntry>, Vec<OutboxEntry>) = ordered
            .into_iter()
            .partition(|entry| NEW_IN_0_9.contains(&entry.operation.entity));
        let mut batches = split_batches(&known, options.max_ops, options.max_bytes);
        batches.extend(split_batches(&newer, options.max_ops, options.max_bytes));
        batches
    };

    let mut all_dropped: Vec<i64> = dropped.into_iter().chain(oversized.iter().copied()).collect();
    all_dropped.sort_unstable();
    FlushPlan {
        batches,
        dropped: all_dropped,
        held,
        oversized,
    }
}

/// The asset an upsert creates or changes, or belongs to.
fn named_asset(operation: &SyncOperation) -> Option<String> {
    released_asset_id(operation).or_else(|| held_asset_id(operation, true))
}

/// `entries` in the same order, but an asset's first own op moved before anything else that names the asset. Each
/// group of the result must travel in one batch: an `asset` op moved this way and the op it had to precede.
fn assets_first(entries: Vec<OutboxEntry>) -> Vec<Vec<OutboxEntry>> {
    let is_asset =
        |entry: &OutboxEntry| entry.operation.entity == SyncEntity::Asset && entry.operation.kind == SyncOpKind::Upsert;
    let mut first_op: HashMap<String, OutboxEntry> = HashMap::new();
    for entry in entries.iter().filter(|entry| is_asset(entry)) {
        first_op
            .entry(entry.operation.entity_id.clone())
            .or_insert_with(|| entry.clone());
    }
    let mut moved: HashSet<i64> = HashSet::new();
    let mut groups = Vec::with_capacity(entries.len());
    for entry in entries {
        if moved.contains(&entry.seq) {
            continue;
        }
        let first = named_asset(&entry.operation).and_then(|asset_id| first_op.remove(&asset_id));
        match first.filter(|first| first.seq != entry.seq) {
            Some(first) => {
                moved.insert(first.seq);
                groups.push(vec![first, entry]);
            }
            None => groups.push(vec![entry]),
        }
    }
    groups
}

/// [`split_batches`] without separating a group.
fn split_groups(groups: Vec<Vec<OutboxEntry>>, max_ops: i64, max_bytes: i64) -> Vec<Vec<OutboxEntry>> {
    let mut batches: Vec<Vec<OutboxEntry>> = Vec::new();
    let mut current: Vec<OutboxEntry> = Vec::new();
    let mut size: i64 = 0;
    for group in groups {
        let group_size: i64 = group.iter().map(|entry| entry.size_bytes).sum();
        let full = (current.len() + group.len()) as i64 > max_ops || size + group_size > max_bytes;
        if !current.is_empty() && full {
            batches.push(std::mem::take(&mut current));
            size = 0;
        }
        size += group_size;
        current.extend(group);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// Defaults: `max_ops = MAX_BATCH_OPS`, `max_bytes = MAX_BATCH_BYTES`.
pub fn split_batches(entries: &[OutboxEntry], max_ops: i64, max_bytes: i64) -> Vec<Vec<OutboxEntry>> {
    let mut batches: Vec<Vec<OutboxEntry>> = Vec::new();
    let mut current: Vec<OutboxEntry> = Vec::new();
    let mut size: i64 = 0;
    for entry in entries {
        if !current.is_empty() && (current.len() as i64 >= max_ops || size + entry.size_bytes > max_bytes) {
            batches.push(std::mem::take(&mut current));
            size = 0;
        }
        size += entry.size_bytes;
        current.push(entry.clone());
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::sync_index::{MAX_INDEX_TEXT_BYTES, ocr_fields};
    use serde_json::{Map, json};

    fn fields(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn operation(seq: i64, entity: SyncEntity, entity_id: &str, values: Value, purge: bool) -> SyncOperation {
        SyncOperation {
            op_id: format!("op{seq}"),
            hlc: format!("{seq:016}-000000-dev_a"),
            device_id: "dev_a".into(),
            entity,
            entity_id: entity_id.into(),
            kind: if purge { SyncOpKind::Purge } else { SyncOpKind::Upsert },
            fields: if purge { Map::new() } else { fields(values) },
        }
    }

    fn entry(seq: i64, entity: SyncEntity, entity_id: &str, values: Value) -> OutboxEntry {
        OutboxEntry {
            seq,
            operation: operation(seq, entity, entity_id, values, false),
            size_bytes: 100,
        }
    }

    fn purge(seq: i64, entity: SyncEntity, entity_id: &str) -> OutboxEntry {
        OutboxEntry {
            seq,
            operation: operation(seq, entity, entity_id, json!({}), true),
            size_bytes: 100,
        }
    }

    fn sized(seq: i64, entity: SyncEntity, entity_id: &str, size: i64) -> OutboxEntry {
        OutboxEntry {
            size_bytes: size,
            ..entry(seq, entity, entity_id, json!({}))
        }
    }

    /// An entry whose size is its real encoded size.
    fn encoded_entry(seq: i64, entity: SyncEntity, entity_id: &str, values: Value) -> OutboxEntry {
        let operation = operation(seq, entity, entity_id, values, false);
        let size_bytes = op_size(&operation);
        OutboxEntry {
            seq,
            operation,
            size_bytes,
        }
    }

    fn seqs(batches: &[Vec<OutboxEntry>]) -> Vec<Vec<i64>> {
        batches
            .iter()
            .map(|batch| batch.iter().map(|item| item.seq).collect())
            .collect()
    }

    fn states(items: &[(&str, AssetHoldState)]) -> HashMap<String, AssetHoldState> {
        items.iter().map(|(id, state)| (id.to_string(), *state)).collect()
    }

    fn encoded(value: &Value) -> i64 {
        canonical_json(value).len() as i64
    }

    #[test]
    fn hold_rule_withholds_asset_scoped_ops_until_the_remote_original_and_orders_them_after_it() {
        let entries = vec![
            entry(1, SyncEntity::Folder, "folder_1", json!({"name": "A"})),
            entry(2, SyncEntity::Asset, "asset_1", json!({"filename": "a.jpg"})),
            entry(3, SyncEntity::Thumbnail, "thumb_1", json!({"asset_id": "asset_1"})),
            entry(4, SyncEntity::AlbumItem, "album_1:asset_1", json!({"removed": false})),
            entry(5, SyncEntity::AssetIndex, "asset_1", json!({"ocr_text": "x"})),
            entry(6, SyncEntity::Asset, "asset_2", json!({"filename": "b.jpg"})),
            entry(
                7,
                SyncEntity::Blob,
                "blob_1",
                json!({"asset_id": "asset_1", "kind": "original"}),
            ),
            entry(8, SyncEntity::Asset, "asset_gone", json!({"filename": "x"})),
            purge(9, SyncEntity::Asset, "asset_gone"),
            entry(
                10,
                SyncEntity::Blob,
                "blob_thumb",
                json!({"asset_id": "asset_2", "kind": "thumbnail"}),
            ),
        ];
        let holds = states(&[
            ("asset_1", AssetHoldState::Remote),
            ("asset_2", AssetHoldState::Local),
            ("asset_gone", AssetHoldState::Missing),
        ]);
        let plan = plan_flush(&entries, &holds, PlanFlushOptions::default());
        assert_eq!(seqs(&plan.batches), vec![vec![1, 7, 2, 3, 4, 5, 9, 10]]);
        assert_eq!(plan.held, vec![6]);
        assert_eq!(plan.dropped, vec![8]);
    }

    #[test]
    fn person_ops_travel_in_batches_of_their_own() {
        let entries = vec![
            entry(1, SyncEntity::Person, "per_1", json!({"name": "Ana"})),
            entry(2, SyncEntity::Folder, "folder_1", json!({"name": "A"})),
            entry(3, SyncEntity::Person, "per_2", json!({"name": "Luis"})),
        ];
        let plan = plan_flush(&entries, &HashMap::new(), PlanFlushOptions::default());
        assert_eq!(seqs(&plan.batches), vec![vec![2], vec![1, 3]]);
    }

    #[test]
    fn asset_sources_are_held_for_their_asset() {
        let source = entry(
            1,
            SyncEntity::AssetSource,
            "asset_1:dev_a:upload:",
            json!({"asset_id": "asset_1"}),
        );
        let keyed = entry(2, SyncEntity::AssetSource, "asset_2:dev_a:phone_folder:a:b", json!({}));
        let purged = purge(3, SyncEntity::AssetSource, "asset_1:dev_a:upload:");
        assert_eq!(
            (
                held_asset_id(&source.operation, false),
                held_asset_id(&keyed.operation, false),
                held_asset_id(&purged.operation, false)
            ),
            (Some("asset_1".to_string()), Some("asset_2".to_string()), None)
        );
        let plan = plan_flush(
            &[
                entry(
                    4,
                    SyncEntity::AssetSource,
                    "asset_1:dev_a:upload:",
                    json!({"asset_id": "asset_1"}),
                ),
                entry(5, SyncEntity::Asset, "asset_1", json!({})),
            ],
            &states(&[("asset_1", AssetHoldState::Local)]),
            PlanFlushOptions::default(),
        );
        assert_eq!(plan.held, vec![4, 5]);
        assert!(plan.batches.is_empty());
    }

    #[test]
    fn local_thumbnail_ops_are_dropped_before_publish() {
        let plan = plan_flush(
            &[
                entry(
                    1,
                    SyncEntity::Thumbnail,
                    "thumb_local",
                    json!({"asset_id": "asset_1", "blob_id": "local_thumbnail_abc"}),
                ),
                entry(
                    2,
                    SyncEntity::Thumbnail,
                    "thumb_remote",
                    json!({"asset_id": "asset_1", "blob_id": "blob_remote_abc"}),
                ),
            ],
            &states(&[("asset_1", AssetHoldState::Remote)]),
            PlanFlushOptions::default(),
        );
        assert_eq!(seqs(&plan.batches), vec![vec![2]]);
        assert_eq!(plan.dropped, vec![1]);
    }

    #[test]
    fn assets_already_released_publish_in_place() {
        let plan = plan_flush(
            &[entry(1, SyncEntity::Asset, "asset_1", json!({"favorite": true}))],
            &states(&[("asset_1", AssetHoldState::Remote)]),
            PlanFlushOptions::default(),
        );
        assert_eq!(seqs(&plan.batches), vec![vec![1]]);
        assert!(plan.held.is_empty() && plan.dropped.is_empty());
    }

    #[test]
    fn batches_split_by_op_count_and_json_size() {
        let many: Vec<OutboxEntry> = (1..=600)
            .map(|index| entry(index, SyncEntity::Folder, &format!("folder_{index}"), json!({})))
            .collect();
        let sizes: Vec<usize> = split_batches(&many, MAX_BATCH_OPS, MAX_BATCH_BYTES)
            .iter()
            .map(Vec::len)
            .collect();
        assert_eq!(sizes, vec![256, 256, 88]);
        let big = vec![
            sized(1, SyncEntity::Folder, "a", 300_000),
            sized(2, SyncEntity::Folder, "b", 300_000),
            sized(3, SyncEntity::Folder, "c", 600_000),
        ];
        assert_eq!(
            seqs(&split_batches(&big, MAX_BATCH_OPS, MAX_BATCH_BYTES)),
            vec![vec![1], vec![2], vec![3]]
        );
    }

    // Size caps

    #[test]
    fn small_index_fields_are_kept_as_they_are() {
        let value = ocr_fields(
            "Total factura",
            &[(1, "Total".to_string()), (2, "factura".to_string())],
            Some("es"),
        );
        assert_eq!(
            Value::Object(value),
            json!({
                "ocr_text": "Total factura",
                "pdf_pages": [{"page": 1, "text": "Total"}, {"page": 2, "text": "factura"}],
                "language": "es",
            })
        );
    }

    #[test]
    fn huge_ocr_text_is_cut_to_the_text_budget_keeping_page_order() {
        // JSON escaping makes it bigger than its characters.
        let page = "línea con \"comillas\" y saltos\n".repeat(12_000);
        let pages: Vec<(i64, String)> = (1..=8).map(|number| (number, format!("p{number} {page}"))).collect();
        let text = pages
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let value = ocr_fields(&text, &pages, None);

        assert!(encoded(&value["ocr_text"]) <= MAX_INDEX_TEXT_BYTES as i64);
        assert!(value["ocr_text"].as_str().unwrap().starts_with("p1 línea"));
        assert!(encoded(&value["pdf_pages"]) <= MAX_INDEX_TEXT_BYTES as i64);
        let kept = value["pdf_pages"].as_array().unwrap();
        let numbers: Vec<i64> = kept.iter().map(|item| item["page"].as_i64().unwrap()).collect();
        assert_eq!(numbers, (1..=kept.len() as i64).collect::<Vec<_>>());
        assert!(1 < kept.len() && kept.len() < pages.len());
        assert_eq!(
            kept[0]["text"].as_str().unwrap(),
            pages[0].1,
            "pages that fit are kept whole"
        );
        let last = &pages[kept.len() - 1].1;
        let cut = kept[kept.len() - 1]["text"].as_str().unwrap();
        assert!(
            last.starts_with(cut) && cut.len() < last.len(),
            "the page at the budget is cut"
        );
        assert!(encoded(&Value::Object(value.clone())) <= MAX_INDEX_OP_BYTES as i64 + 1024);
        let text = String::from_utf8(canonical_json(&Value::Object(value))).unwrap();
        serde_json::from_str::<Value>(&text).unwrap(); // still valid JSON after cutting inside escapes
    }

    #[test]
    fn fields_without_text_keep_their_embedding() {
        let value =
            fields(json!({"embedding": {"provider": "mock", "dimensions": 2, "vector_b64_f32": "AAAAAAAAgD8"}}));
        assert_eq!(fit_index_fields(&value, MAX_INDEX_OP_BYTES), value);
    }

    #[test]
    fn oversized_index_ops_recorded_earlier_are_cut_down_at_flush() {
        let raw = encoded_entry(
            1,
            SyncEntity::AssetIndex,
            "asset_1",
            json!({"ocr_text": "x".repeat(3 * MAX_INDEX_OP_BYTES as usize), "pdf_pages": []}),
        );
        let published = deliverable(&raw, MAX_OP_BYTES).unwrap();
        assert_eq!(published.seq, 1);
        assert!(published.size_bytes <= MAX_INDEX_OP_BYTES as i64);
        assert_eq!(published.size_bytes, op_size(&published.operation));
    }

    #[test]
    fn ops_no_receiver_accepts_are_dropped_and_the_rest_split_by_size() {
        let huge = encoded_entry(
            1,
            SyncEntity::Folder,
            "folder_huge",
            json!({"name": "x".repeat(MAX_OP_BYTES as usize + 1)}),
        );
        let medium: Vec<OutboxEntry> = (2..8)
            .map(|seq| {
                encoded_entry(
                    seq,
                    SyncEntity::Folder,
                    &format!("folder_{seq}"),
                    json!({"name": "y".repeat(200_000)}),
                )
            })
            .collect();
        let index = encoded_entry(
            8,
            SyncEntity::AssetIndex,
            "asset_1",
            json!({"ocr_text": "z".repeat(2 * MAX_INDEX_OP_BYTES as usize)}),
        );
        let mut entries = vec![huge];
        entries.extend(medium);
        entries.push(index);

        let plan = plan_flush(
            &entries,
            &states(&[("asset_1", AssetHoldState::Remote)]),
            PlanFlushOptions::default(),
        );

        assert_eq!(plan.oversized, vec![1]);
        assert!(plan.dropped.contains(&1));
        let published: Vec<i64> = plan.batches.iter().flatten().map(|item| item.seq).collect();
        assert_eq!(published, vec![2, 3, 4, 5, 6, 7, 8]);
        for batch in &plan.batches {
            let total: i64 = batch.iter().map(|item| item.size_bytes).sum();
            assert!(total <= MAX_BATCH_BYTES || batch.len() == 1);
            assert!(total <= MAX_OP_BYTES);
        }
    }

    fn shared(max_ops: i64) -> PlanFlushOptions {
        PlanFlushOptions {
            max_ops,
            shared: true,
            ..PlanFlushOptions::default()
        }
    }

    #[test]
    fn a_shared_space_sends_an_asset_before_everything_that_names_it() {
        let of = |kind: &str| json!({"asset_id": "asset_1", "kind": kind});
        let entries = vec![
            entry(1, SyncEntity::Folder, "folder_1", json!({"name": "A"})),
            entry(2, SyncEntity::Asset, "asset_1", json!({"filename": "a.jpg"})),
            entry(3, SyncEntity::Blob, "blob_p", of("preview")),
            entry(4, SyncEntity::Thumbnail, "thumb_1", json!({"asset_id": "asset_1"})),
            entry(5, SyncEntity::Blob, "blob_o", of("original")),
            entry(6, SyncEntity::Asset, "asset_1", json!({"favorite": true})),
        ];
        let remote = states(&[("asset_1", AssetHoldState::Remote)]);
        // No boundary separates the asset from its original, wherever it falls.
        assert_eq!(
            seqs(&plan_flush(&entries, &remote, shared(2)).batches),
            vec![vec![1], vec![2, 5], vec![3, 4], vec![6]]
        );
        assert_eq!(
            seqs(&plan_flush(&entries, &remote, shared(3)).batches),
            vec![vec![1, 2, 5], vec![3, 4, 6]]
        );
        // The original is not remote yet: its preview would give the asset's id away.
        let local = states(&[("asset_1", AssetHoldState::Local)]);
        let held = plan_flush(&entries[..4], &local, shared(256));
        assert_eq!((seqs(&held.batches), held.held), (vec![vec![1]], vec![2, 3, 4]));

        // Ops queued again after a key epoch change may come back in any order.
        let requeued = vec![
            entry(7, SyncEntity::Blob, "blob_o", of("original")),
            entry(8, SyncEntity::AlbumItem, "album_1:asset_1", json!({"removed": false})),
            entry(9, SyncEntity::Asset, "asset_1", json!({"filename": "a.jpg"})),
        ];
        assert_eq!(
            seqs(&plan_flush(&requeued, &remote, shared(2)).batches),
            vec![vec![9, 7], vec![8]]
        );

        // The personal space keeps its order: the blob first, previews at once.
        let personal = PlanFlushOptions {
            shared: false,
            ..shared(2)
        };
        assert_eq!(
            seqs(&plan_flush(&entries, &remote, personal).batches),
            vec![vec![1, 3], vec![5, 2], vec![4, 6]]
        );
        assert_eq!(
            seqs(&plan_flush(&entries[..4], &local, personal).batches),
            vec![vec![1, 3]]
        );
    }
}

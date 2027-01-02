//! `asset_index` entity data: read back from the local search tables, written through the search adapters.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use futures::future::BoxFuture;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, OCRBlock};
use bento_domain::people::{
    FaceLabel, FacesRecord, PET_INDEX_BASE, PetsRecord, is_pet_index, labels_from_field, labels_to_field,
    pet_labels_from_field, pet_labels_to_field,
};
use bento_domain::smart_search::{PeerVectorDecision, legacy_space_id, parse_space_id, peer_vector_decision};
use bento_domain::sync_codec::{b64url_encode, coerce_int, decode_vector, display_str};
use bento_domain::sync_index::ocr_fields;
use bento_ports::repositories::ClockPort;

use crate::db::engine::Database;
use crate::ocr::SQLitePDFPageTextCatalog;
use crate::search::sqlite_fts::{DOCUMENT_TEXT_SOURCE, OCR_TEXT_SOURCE, SQLiteFTSSearchIndex};
use crate::search::sqlite_vec::{
    CHUNKS_TABLE, SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions, StoredEmbedding, Vector, active_space_id,
    is_unknown_peer_space, stored_embeddings, unknown_peer_space_id,
};

use super::records::{run_blocking, session_scope, sql_error};

/// `Callable[[], Awaitable[str | None]]`: the space this device embeds into when no managed space is active.
pub type ActiveSpaceResolver = Arc<dyn Fn() -> BoxFuture<'static, Option<String>> + Send + Sync>;

const LOGGER: &str = "bento.sync.index";
const CHUNK: usize = 500;

#[derive(Debug, Clone, PartialEq)]
struct SyncedEmbedding {
    provider: String,
    dimensions: i64,
    space_id: Option<String>,
    vectors: Vec<Vector>,
    pages: Vec<Option<i64>>,
}

/// Synced embeddings carry their `space`: they are indexed only when it equals this device's active space
/// (`peer_vector_decision`), and stored otherwise, so a later switch to that space can index them. Peers that send
/// no `space` are an unknown space: stored under `legacy:unknown.<provider>/<dims>`, never searched.
///
/// The local active space is the active `embedding_spaces` row, else `active_space()` when given, else the legacy
/// space of `legacy_provider` at `vector_dimensions` (mock and custom providers that predate managed spaces).
pub struct AssetIndexData {
    db: Database,
    fts: SQLiteFTSSearchIndex,
    pages: SQLitePDFPageTextCatalog,
    vectors: SQLiteVecSearchIndex,
    vector_dimensions: Option<i64>,
    legacy_provider: Option<String>,
    active_space: Option<ActiveSpaceResolver>,
}

impl AssetIndexData {
    /// Defaults: `vector_dimensions=None`, `legacy_provider=None`, `active_space=None`.
    ///
    /// A non-positive `vector_dimensions` is ignored.
    pub fn new(
        db: Database,
        clock: Arc<dyn ClockPort>,
        vector_dimensions: Option<i64>,
        legacy_provider: Option<String>,
        active_space: Option<ActiveSpaceResolver>,
    ) -> Self {
        let vector_dimensions = vector_dimensions.filter(|dims| *dims > 0);
        let vectors = SQLiteVecSearchIndex::new(
            db.clone(),
            clock.clone(),
            SQLiteVecSearchIndexOptions {
                dimensions: vector_dimensions,
                ..Default::default()
            },
        )
        .expect("vector index options are valid: positive dimensions and no default space");
        Self {
            fts: SQLiteFTSSearchIndex::new(db.clone(), clock.clone()),
            pages: SQLitePDFPageTextCatalog::new(db.clone(), clock),
            vectors,
            vector_dimensions,
            legacy_provider: legacy_provider.filter(|provider| !provider.is_empty() && provider != "disabled"),
            active_space,
            db,
        }
    }

    pub async fn local_active_space_id(&self) -> Result<Option<String>, DomainError> {
        if let Some(active) = self.vectors.active_space_id().await? {
            return Ok(Some(active));
        }
        if let Some(resolver) = &self.active_space {
            if let Some(resolved) = resolver().await {
                return Ok(Some(resolved));
            }
        }
        if let (Some(provider), Some(dims)) = (&self.legacy_provider, self.vector_dimensions) {
            return Ok(Some(legacy_space_id(provider, dims)));
        }
        Ok(None)
    }

    // Read-back (initial publish, snapshots)

    pub fn indexed_asset_ids(&self, conn: &Connection) -> Result<Vec<String>, DomainError> {
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for sql in [
            "SELECT DISTINCT asset_id FROM ocr_blocks".to_owned(),
            "SELECT DISTINCT asset_id FROM asset_text WHERE source = ?".to_owned(),
            "SELECT DISTINCT asset_id FROM pdf_pages".to_owned(),
            format!("SELECT DISTINCT asset_id FROM {CHUNKS_TABLE}"),
            "SELECT asset_id FROM asset_faces".to_owned(),
            "SELECT asset_id FROM asset_pets".to_owned(),
            "SELECT DISTINCT asset_id FROM face_labels".to_owned(),
        ] {
            let params: Vec<SqlValue> = if sql.contains('?') {
                vec![SqlValue::Text(DOCUMENT_TEXT_SOURCE.to_owned())]
            } else {
                Vec::new()
            };
            let mut statement = conn.prepare(&sql).map_err(sql_error)?;
            let rows = statement
                .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    row.get::<_, SqlValue>(0)
                })
                .map_err(sql_error)?;
            for row in rows {
                match row.map_err(sql_error)? {
                    SqlValue::Null => {}
                    SqlValue::Text(text) => {
                        ids.insert(text);
                    }
                    SqlValue::Integer(value) => {
                        ids.insert(value.to_string());
                    }
                    other => {
                        ids.insert(super::mapping::value_text(&other));
                    }
                }
            }
        }
        Ok(ids.into_iter().collect())
    }

    pub fn read(
        &self,
        conn: &Connection,
        asset_ids: &[String],
    ) -> Result<BTreeMap<String, Map<String, Value>>, DomainError> {
        let wanted: Vec<String> = asset_ids.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
        let mut data: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
        for chunk in wanted.chunks(CHUNK) {
            data.extend(read_text(conn, chunk)?);
            for (asset_id, embedding) in read_embeddings(conn, chunk)? {
                data.entry(asset_id).or_default().extend(embedding);
            }
            for (asset_id, faces) in read_faces(conn, chunk)? {
                data.entry(asset_id).or_default().extend(faces);
            }
        }
        Ok(data)
    }

    // Writes from applied ops (after the apply transaction committed)

    /// An asset this device does not have is left out: its rows have no asset to hang from, and an error here would be
    /// retried before every later batch.
    pub async fn write(&self, asset_id: &str, fields: &Map<String, Value>) -> Result<(), DomainError> {
        if !self.asset_exists(asset_id).await? {
            tracing::info!(target: LOGGER, "Skipped the synced index of an unknown asset");
            return Ok(());
        }
        if fields.contains_key("ocr_text") || fields.contains_key("pdf_pages") {
            self.write_text(asset_id, fields).await?;
        }
        if let Some(embedding) = fields.get("embedding") {
            self.write_embedding(asset_id, embedding).await?;
        }
        if ["faces", "face_labels", "pets", "pet_labels"]
            .iter()
            .any(|field| fields.contains_key(*field))
        {
            let (owned, fields) = (asset_id.to_owned(), fields.clone());
            run_blocking(&self.db, move |db| {
                session_scope(db, |conn| write_faces(conn, &owned, &fields))
            })
            .await?;
        }
        Ok(())
    }

    pub async fn remove(&self, asset_id: &str) -> Result<(), DomainError> {
        self.fts.remove_asset(asset_id).await?;
        let owned = asset_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                conn.execute("DELETE FROM pdf_pages WHERE asset_id = ?", [&owned])
                    .map_err(sql_error)?;
                conn.execute("DELETE FROM asset_faces WHERE asset_id = ?", [&owned])
                    .map_err(sql_error)?;
                conn.execute("DELETE FROM asset_pets WHERE asset_id = ?", [&owned])
                    .map_err(sql_error)?;
                conn.execute("DELETE FROM face_labels WHERE asset_id = ?", [&owned])
                    .map(|_| ())
                    .map_err(sql_error)
            })
        })
        .await?;
        self.vectors.remove_asset(asset_id, None).await
    }

    async fn asset_exists(&self, asset_id: &str) -> Result<bool, DomainError> {
        let owned = asset_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                conn.query_row("SELECT 1 FROM assets WHERE id = ?", [&owned], |_| Ok(()))
                    .optional()
                    .map(|found| found.is_some())
                    .map_err(sql_error)
            })
        })
        .await
    }

    async fn write_text(&self, asset_id: &str, fields: &Map<String, Value>) -> Result<(), DomainError> {
        let pages = pages(fields.get("pdf_pages"));
        let replace_pages = fields.contains_key("pdf_pages");
        let owned = asset_id.to_owned();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                conn.execute("DELETE FROM ocr_blocks WHERE asset_id = ?", [&owned])
                    .map_err(sql_error)?;
                conn.execute(
                    "DELETE FROM asset_text WHERE asset_id = ? AND source = ?",
                    [owned.as_str(), OCR_TEXT_SOURCE],
                )
                .map_err(sql_error)?;
                if replace_pages {
                    conn.execute("DELETE FROM pdf_pages WHERE asset_id = ?", [&owned])
                        .map_err(sql_error)?;
                }
                Ok(())
            })
        })
        .await?;
        if !pages.is_empty() {
            for (page_number, page_text) in &pages {
                self.pages.save_page_text(asset_id, *page_number, page_text).await?;
                if !page_text.trim().is_empty() {
                    self.fts
                        .index_ocr(&OCRBlock {
                            id: block_id(asset_id, Some(*page_number)),
                            asset_id: asset_id.to_owned(),
                            text: page_text.clone(),
                            page_number: Some(*page_number),
                            confidence: None,
                        })
                        .await?;
                }
            }
        } else if let Some(Value::String(ocr_text)) = fields.get("ocr_text") {
            if !ocr_text.trim().is_empty() {
                self.fts
                    .index_ocr(&OCRBlock {
                        id: block_id(asset_id, None),
                        asset_id: asset_id.to_owned(),
                        text: ocr_text.clone(),
                        page_number: None,
                        confidence: None,
                    })
                    .await?;
            }
        }
        Ok(())
    }

    async fn write_embedding(&self, asset_id: &str, value: &Value) -> Result<(), DomainError> {
        if value.is_null() {
            return self.vectors.remove_asset(asset_id, None).await;
        }
        let synced = match parse_embedding(value) {
            Ok(synced) => synced,
            Err(kind) => {
                tracing::info!(target: LOGGER, "Skipped a synced embedding for an asset: {kind}");
                return Ok(());
            }
        };
        let active = self.local_active_space_id().await?;
        let decision = peer_vector_decision(active.as_deref(), synced.space_id.as_deref(), synced.dimensions);
        let space_id = synced
            .space_id
            .clone()
            .unwrap_or_else(|| unknown_peer_space_id(&synced.provider, synced.dimensions));
        let record = EmbeddingRecord {
            id: truncate(&format!("embsync_{asset_id}"), 64),
            asset_id: asset_id.to_owned(),
            provider: synced.provider.clone(),
            vector_ref: truncate(&format!("sync:{}", synced.provider), 256),
            dimensions: synced.dimensions,
        };
        let result = self
            .vectors
            .index_chunks(
                &record,
                &synced.vectors,
                Some(&space_id),
                Some(&synced.pages),
                decision == PeerVectorDecision::Index,
            )
            .await;
        match result {
            Ok(()) => Ok(()),
            // `ValueError`, `InvalidEmbeddingSpaceError` and `IntegrityError` were skipped, not raised.
            Err(err) if matches!(err.code.as_str(), "validation_failed" | "invalid_embedding_space") => {
                tracing::info!(target: LOGGER, "Skipped a synced embedding for an asset: {}", err.code);
                Ok(())
            }
            Err(err) if err.message.contains("constraint") => {
                tracing::info!(target: LOGGER, "Skipped a synced embedding for an asset: IntegrityError");
                Ok(())
            }
            Err(err) => Err(err),
        }
    }
}

/// Stores the synced `faces`, `face_labels`, `pets` and `pet_labels` fields of one asset (`null` removes them). A
/// malformed `faces` or `pets` value is skipped, the stored one kept.
pub(crate) fn write_faces(conn: &Connection, asset_id: &str, fields: &Map<String, Value>) -> Result<(), DomainError> {
    match fields.get("faces") {
        None => {}
        Some(Value::Null) => {
            conn.execute("DELETE FROM asset_faces WHERE asset_id = ?", [asset_id])
                .map_err(sql_error)?;
        }
        Some(value) => match FacesRecord::from_field(value) {
            Ok(record) => store_faces(conn, asset_id, &record)?,
            Err(err) => tracing::info!(target: LOGGER, "Skipped synced faces for an asset: {}", err.message),
        },
    }
    if let Some(value) = fields.get("face_labels") {
        store_labels(conn, asset_id, LabelsOf::Faces, &labels_from_field(asset_id, value))?;
    }
    match fields.get("pets") {
        None => {}
        Some(Value::Null) => {
            conn.execute("DELETE FROM asset_pets WHERE asset_id = ?", [asset_id])
                .map_err(sql_error)?;
        }
        Some(value) => match PetsRecord::from_field(value) {
            Ok(record) => store_pets(conn, asset_id, &record)?,
            Err(err) => tracing::info!(target: LOGGER, "Skipped synced pets for an asset: {}", err.message),
        },
    }
    if let Some(value) = fields.get("pet_labels") {
        store_labels(conn, asset_id, LabelsOf::Pets, &pet_labels_from_field(asset_id, value))?;
    }
    Ok(())
}

/// Which corrections of a photo to replace: they share a table and travel in two fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LabelsOf {
    Faces,
    Pets,
}

/// The pets of one asset as analysis (here or on a peer) left them.
pub(crate) fn store_pets(conn: &Connection, asset_id: &str, record: &PetsRecord) -> Result<(), DomainError> {
    let now = crate::db::models::format_datetime(&chrono::Utc::now());
    conn.execute(
        "INSERT INTO asset_pets (asset_id, model, record, pet_count, updated_at) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (asset_id) DO UPDATE SET model = excluded.model, record = excluded.record, \
         pet_count = excluded.pet_count, updated_at = excluded.updated_at",
        rusqlite::params![
            asset_id,
            record.model,
            record.to_field().to_string(),
            record.items.len() as i64,
            now
        ],
    )
    .map(|_| ())
    .map_err(sql_error)
}

/// The faces of one asset as analysis (here or on a peer) left them.
pub(crate) fn store_faces(conn: &Connection, asset_id: &str, record: &FacesRecord) -> Result<(), DomainError> {
    let now = crate::db::models::format_datetime(&chrono::Utc::now());
    conn.execute(
        "INSERT INTO asset_faces (asset_id, model, record, face_count, updated_at) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (asset_id) DO UPDATE SET model = excluded.model, record = excluded.record, \
         face_count = excluded.face_count, updated_at = excluded.updated_at",
        rusqlite::params![
            asset_id,
            record.model,
            record.to_field().to_string(),
            record.items.len() as i64,
            now
        ],
    )
    .map(|_| ())
    .map_err(sql_error)
}

/// Replaces the corrections of one asset's faces or pets.
pub(crate) fn store_labels(
    conn: &Connection,
    asset_id: &str,
    which: LabelsOf,
    labels: &[FaceLabel],
) -> Result<(), DomainError> {
    let sql = match which {
        LabelsOf::Faces => "DELETE FROM face_labels WHERE asset_id = ? AND idx < ?",
        LabelsOf::Pets => "DELETE FROM face_labels WHERE asset_id = ? AND idx >= ?",
    };
    conn.execute(sql, rusqlite::params![asset_id, PET_INDEX_BASE])
        .map_err(sql_error)?;
    for label in labels
        .iter()
        .filter(|label| is_pet_index(label.idx) == (which == LabelsOf::Pets))
    {
        conn.execute(
            "INSERT OR REPLACE INTO face_labels (asset_id, idx, person_id, verdict) VALUES (?, ?, ?, ?)",
            rusqlite::params![asset_id, label.idx, label.person_id, label.verdict.as_str()],
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

/// The corrections of one asset's faces and pets, as stored.
pub(crate) fn read_labels(conn: &Connection, asset_id: &str) -> Result<Vec<FaceLabel>, DomainError> {
    let mut statement = conn
        .prepare("SELECT idx, person_id, verdict FROM face_labels WHERE asset_id = ? ORDER BY idx, person_id")
        .map_err(sql_error)?;
    let rows = statement
        .query_map([asset_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(sql_error)?;
    let mut labels = Vec::new();
    for row in rows {
        let (idx, person_id, verdict) = row.map_err(sql_error)?;
        if let (Ok(idx), Ok(verdict)) = (u32::try_from(idx), verdict.parse()) {
            labels.push(FaceLabel {
                asset_id: asset_id.to_owned(),
                idx,
                person_id,
                verdict,
            });
        }
    }
    Ok(labels)
}

fn read_faces(conn: &Connection, asset_ids: &[String]) -> Result<BTreeMap<String, Map<String, Value>>, DomainError> {
    let marks = vec!["?"; asset_ids.len()].join(", ");
    let ids: Vec<SqlValue> = asset_ids.iter().map(|id| SqlValue::Text(id.clone())).collect();
    let mut data: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for (table, field) in [("asset_faces", "faces"), ("asset_pets", "pets")] {
        let mut statement = conn
            .prepare(&format!(
                "SELECT asset_id, record FROM {table} WHERE asset_id IN ({marks})"
            ))
            .map_err(sql_error)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql_error)?;
        for row in rows {
            let (asset_id, record) = row.map_err(sql_error)?;
            if let Ok(value) = serde_json::from_str::<Value>(&record) {
                data.entry(asset_id).or_default().insert(field.into(), value);
            }
        }
    }
    let mut statement = conn
        .prepare(&format!(
            "SELECT DISTINCT asset_id FROM face_labels WHERE asset_id IN ({marks}) ORDER BY asset_id"
        ))
        .map_err(sql_error)?;
    let labelled: Vec<String> = statement
        .query_map(rusqlite::params_from_iter(ids.iter()), |row| row.get::<_, String>(0))
        .map_err(sql_error)?
        .collect::<Result<_, _>>()
        .map_err(sql_error)?;
    for asset_id in labelled {
        let (pets, faces): (Vec<FaceLabel>, Vec<FaceLabel>) = read_labels(conn, &asset_id)?
            .into_iter()
            .partition(|label| is_pet_index(label.idx));
        let fields = data.entry(asset_id).or_default();
        if !faces.is_empty() {
            fields.insert("face_labels".into(), labels_to_field(&faces));
        }
        if !pets.is_empty() {
            fields.insert("pet_labels".into(), pet_labels_to_field(&pets));
        }
    }
    Ok(data)
}

fn read_text(conn: &Connection, asset_ids: &[String]) -> Result<BTreeMap<String, Map<String, Value>>, DomainError> {
    let marks = vec!["?"; asset_ids.len()].join(", ");
    let ids: Vec<SqlValue> = asset_ids.iter().map(|id| SqlValue::Text(id.clone())).collect();
    let mut blocks: HashMap<String, Vec<String>> = HashMap::new();
    let mut documents: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut statement = conn
            .prepare(&format!(
                "SELECT asset_id, text FROM ocr_blocks WHERE asset_id IN ({marks}) \
                 ORDER BY asset_id, page_number IS NOT NULL, page_number, id"
            ))
            .map_err(sql_error)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })
            .map_err(sql_error)?;
        for row in rows {
            let (asset_id, text) = row.map_err(sql_error)?;
            if !text.trim().is_empty() {
                blocks.entry(asset_id).or_default().push(text);
            }
        }
    }
    // Text read from the file itself (`text_extract`) replaces OCR text, as in local search.
    {
        let mut params = ids.clone();
        params.push(SqlValue::Text(DOCUMENT_TEXT_SOURCE.to_owned()));
        let mut statement = conn
            .prepare(&format!(
                "SELECT asset_id, text FROM asset_text WHERE asset_id IN ({marks}) AND source = ? ORDER BY asset_id, id"
            ))
            .map_err(sql_error)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })
            .map_err(sql_error)?;
        for row in rows {
            let (asset_id, text) = row.map_err(sql_error)?;
            if !text.trim().is_empty() {
                documents.entry(asset_id).or_default().push(text);
            }
        }
    }
    blocks.extend(documents);
    let mut pages: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    {
        let mut statement = conn
            .prepare(&format!(
                "SELECT asset_id, page_number, text FROM pdf_pages WHERE asset_id IN ({marks}) \
                 ORDER BY asset_id, page_number"
            ))
            .map_err(sql_error)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(sql_error)?;
        for row in rows {
            let (asset_id, page_number, text) = row.map_err(sql_error)?;
            pages
                .entry(asset_id)
                .or_default()
                .push((page_number, text.unwrap_or_default()));
        }
    }
    let ids: BTreeSet<&String> = blocks.keys().chain(pages.keys()).collect();
    let mut result = BTreeMap::new();
    for asset_id in ids {
        let text = blocks.get(asset_id).map(|parts| parts.join("\n")).unwrap_or_default();
        let asset_pages = pages.get(asset_id).cloned().unwrap_or_default();
        result.insert(asset_id.clone(), ocr_fields(&text, &asset_pages, None));
    }
    Ok(result)
}

/// One embedding per asset: the one in the active space, else the newest stored one.
fn read_embeddings(
    conn: &Connection,
    asset_ids: &[String],
) -> Result<BTreeMap<String, Map<String, Value>>, DomainError> {
    let active = active_space_id(conn)?;
    let mut result = BTreeMap::new();
    for (asset_id, stored) in stored_embeddings(conn, asset_ids)? {
        let Some(chosen) = stored
            .iter()
            .find(|item| Some(&item.space_id) == active.as_ref())
            .or_else(|| stored.first())
        else {
            continue;
        };
        if chosen.chunks.is_empty() {
            continue;
        }
        let mut fields = Map::new();
        fields.insert("embedding".to_owned(), embedding_value(chosen));
        result.insert(asset_id, fields);
    }
    Ok(result)
}

/// Why a synced embedding was skipped (an error class name, logged only).
fn parse_embedding(value: &Value) -> Result<SyncedEmbedding, &'static str> {
    let object = value.as_object().ok_or("TypeError")?;
    let provider = display_str(object.get("provider").ok_or("KeyError")?);
    let dimensions = coerce_int(object.get("dimensions").ok_or("KeyError")?).map_err(|err| err.type_name())?;
    let space_id = valid_space(object.get("space"), dimensions);
    let mut vectors = Vec::new();
    let mut pages = Vec::new();
    match object.get("chunks") {
        Some(Value::Array(chunks)) if !chunks.is_empty() => {
            let mut sorted: Vec<(i64, &Value)> = Vec::with_capacity(chunks.len());
            for chunk in chunks {
                let chunk_no = chunk.get("chunk_no").ok_or("KeyError")?;
                sorted.push((coerce_int(chunk_no).map_err(|err| err.type_name())?, chunk));
            }
            sorted.sort_by_key(|(chunk_no, _)| *chunk_no);
            for (_, chunk) in sorted {
                let encoded = display_str(chunk.get("vector_b64_f32").ok_or("KeyError")?);
                vectors.push(decode_vector(&encoded, dimensions).map_err(|_| "ValidationFailedError")?);
                // An int page (booleans count as ints).
                pages.push(match chunk.get("page") {
                    Some(Value::Number(number)) => number.as_i64(),
                    Some(Value::Bool(flag)) => Some(i64::from(*flag)),
                    _ => None,
                });
            }
        }
        _ => {
            let encoded = display_str(object.get("vector_b64_f32").ok_or("KeyError")?);
            vectors.push(decode_vector(&encoded, dimensions).map_err(|_| "ValidationFailedError")?);
            pages.push(None);
        }
    }
    Ok(SyncedEmbedding {
        provider,
        dimensions,
        space_id,
        vectors,
        pages,
    })
}

/// The peer's space id, or `None` (unknown space) when missing, malformed or not matching the vector.
fn valid_space(value: Option<&Value>, dimensions: i64) -> Option<String> {
    let space = value?.as_str()?;
    if space.is_empty() || is_unknown_peer_space(space) {
        return None;
    }
    let (_, _, dims) = parse_space_id(space).ok()?;
    (dims == dimensions).then(|| space.to_owned())
}

fn embedding_value(stored: &StoredEmbedding) -> Value {
    let mut value = Map::new();
    value.insert("provider".to_owned(), Value::String(stored.provider.clone()));
    value.insert("dimensions".to_owned(), Value::from(stored.dimensions));
    value.insert(
        "vector_b64_f32".to_owned(),
        Value::String(b64url_encode(&stored.chunks[0].vector)),
    );
    if !is_unknown_peer_space(&stored.space_id) {
        value.insert("space".to_owned(), Value::String(stored.space_id.clone()));
    }
    if stored.chunks.len() > 1 {
        let chunks: Vec<Value> = stored
            .chunks
            .iter()
            .map(|chunk| {
                json!({
                    "chunk_no": chunk.chunk_no,
                    "page": chunk.page,
                    "vector_b64_f32": b64url_encode(&chunk.vector),
                })
            })
            .collect();
        value.insert("chunks".to_owned(), Value::Array(chunks));
    }
    Value::Object(value)
}

/// Valid `pdf_pages` items as `(page, text)`, sorted.
fn pages(value: Option<&Value>) -> Vec<(i64, String)> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut pages: Vec<(i64, String)> = items
        .iter()
        .filter_map(|item| {
            let object = item.as_object()?;
            let page = match object.get("page")? {
                Value::Number(number) => number.as_i64()?,
                Value::Bool(flag) => i64::from(*flag),
                _ => return None,
            };
            let text = object.get("text")?.as_str()?;
            Some((page, text.to_owned()))
        })
        .collect();
    pages.sort();
    pages
}

fn block_id(asset_id: &str, page_number: Option<i64>) -> String {
    // No id has a `:`, so the page of one asset is never the id of another one's text.
    let suffix = page_number.map(|page| format!(":p{page}")).unwrap_or_default();
    truncate(&format!("ocrsync_{asset_id}{suffix}"), 58)
}

/// `text[:limit]` (by code point).
fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

#[cfg(test)]
#[path = "index_data_spaces_tests.rs"]
mod spaces_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::sync_codec::encode_vector;

    #[test]
    fn block_ids_are_capped() {
        assert_eq!(block_id("asset_1", Some(3)), "ocrsync_asset_1:p3");
        assert_eq!(block_id("asset_1", None), "ocrsync_asset_1");
        assert_eq!(block_id(&"x".repeat(80), Some(1)).chars().count(), 58);
    }

    #[test]
    fn pages_keep_valid_items_sorted() {
        let value = json!([
            {"page": 2, "text": "dos"},
            {"page": "3", "text": "bad"},
            {"page": 1, "text": "uno"},
            {"page": 4},
            "nope",
        ]);
        assert_eq!(pages(Some(&value)), vec![(1, "uno".to_owned()), (2, "dos".to_owned())]);
        assert!(pages(Some(&json!({"page": 1}))).is_empty());
        assert!(pages(None).is_empty());
    }

    #[test]
    fn embeddings_parse_single_and_chunked_vectors() {
        let single = json!({"provider": "mock", "dimensions": 2, "vector_b64_f32": encode_vector(&[1.0, 0.0])});
        let parsed = parse_embedding(&single).unwrap();
        assert_eq!(parsed.space_id, None);
        assert_eq!(parsed.vectors, vec![vec![1.0, 0.0]]);
        assert_eq!(parsed.pages, vec![None]);

        let chunked = json!({
            "provider": "managed",
            "dimensions": 2,
            "space": "legacy:mock/2",
            "vector_b64_f32": encode_vector(&[1.0, 0.0]),
            "chunks": [
                {"chunk_no": 1, "page": 2, "vector_b64_f32": encode_vector(&[0.0, 1.0])},
                {"chunk_no": 0, "page": null, "vector_b64_f32": encode_vector(&[1.0, 0.0])},
            ],
        });
        let parsed = parse_embedding(&chunked).unwrap();
        assert_eq!(parsed.space_id.as_deref(), Some("legacy:mock/2"));
        assert_eq!(parsed.vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
        assert_eq!(parsed.pages, vec![None, Some(2)]);
        assert!(parse_embedding(&json!({"dimensions": 2})).is_err());
        assert!(parse_embedding(&json!({"provider": "x", "dimensions": 3, "vector_b64_f32": "AAAA"})).is_err());
    }

    #[test]
    fn peer_spaces_must_be_well_formed_and_match_the_vector() {
        assert_eq!(
            valid_space(Some(&json!("legacy:mock/2")), 2).as_deref(),
            Some("legacy:mock/2")
        );
        assert_eq!(valid_space(Some(&json!("legacy:mock/3")), 2), None);
        assert_eq!(valid_space(Some(&json!("garbage")), 2), None);
        assert_eq!(valid_space(Some(&json!(unknown_peer_space_id("mock", 2))), 2), None);
        assert_eq!(valid_space(Some(&json!(7)), 2), None);
        assert_eq!(valid_space(None, 2), None);
    }

    #[test]
    fn embedding_values_omit_unknown_spaces_and_single_chunks() {
        let chunk = crate::search::sqlite_vec::StoredChunk {
            chunk_no: 0,
            page: None,
            vector: vec![0, 0, 128, 63],
        };
        let stored = StoredEmbedding {
            space_id: unknown_peer_space_id("mock", 1),
            asset_id: "a".into(),
            provider: "mock".into(),
            dimensions: 1,
            chunks: vec![chunk.clone()],
        };
        assert_eq!(
            embedding_value(&stored),
            json!({"provider": "mock", "dimensions": 1, "vector_b64_f32": "AACAPw"})
        );
        let stored = StoredEmbedding {
            space_id: "legacy:mock/1".into(),
            chunks: vec![
                chunk.clone(),
                crate::search::sqlite_vec::StoredChunk {
                    chunk_no: 1,
                    page: Some(3),
                    ..chunk
                },
            ],
            ..stored
        };
        let value = embedding_value(&stored);
        assert_eq!(value["space"], "legacy:mock/1");
        assert_eq!(
            value["chunks"][1],
            json!({"chunk_no": 1, "page": 3, "vector_b64_f32": "AACAPw"})
        );
    }
}

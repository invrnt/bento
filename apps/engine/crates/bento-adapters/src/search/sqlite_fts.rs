//! Full-text index over `asset_text` and the FTS5 table `asset_fts(asset_id UNINDEXED, title, text, metadata)`.

use std::sync::Arc;

use async_trait::async_trait;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use bento_domain::assets::{Asset, AssetKind, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, ExtractedPage, OCRBlock};
use bento_domain::search::{SearchFacet, SearchHit, SearchQuery, SearchResultType, SearchResults};
use bento_domain::search_terms::lexical_query;
use bento_domain::smart_search::legacy_space_id;
use bento_ports::repositories::ClockPort;
use bento_ports::search::SearchIndexPort;

use super::{dump_json, format_isoformat_space, format_timestamp, session, sql_err};
use crate::db::engine::Database;
use crate::repositories::ids::new_id;
use crate::repositories::pagination::decode_offset_cursor;
use crate::repositories::space_filter::in_scope;

/// `asset_text.source` of text read from the file itself (`text_extract`); preferred over `ocr` when both exist.
pub const DOCUMENT_TEXT_SOURCE: &str = "document";
pub const OCR_TEXT_SOURCE: &str = "ocr";
const METADATA_TEXT_SOURCE: &str = "metadata";

#[derive(Clone)]
pub struct SQLiteFTSSearchIndex {
    db: Database,
    clock: Arc<dyn ClockPort>,
}

impl SQLiteFTSSearchIndex {
    pub fn new(db: Database, clock: Arc<dyn ClockPort>) -> Self {
        Self { db, clock }
    }

    pub async fn index_asset(&self, asset: &Asset) -> Result<(), DomainError> {
        self.index_metadata_text(&asset.id, &asset_metadata_text(asset))
    }

    /// The `metadata` text row of an asset, then its FTS row rebuilt (`index_asset` without the domain object).
    pub(crate) fn index_metadata_text(&self, asset_id: &str, metadata_text: &str) -> Result<(), DomainError> {
        let now = format_timestamp(&self.clock.now());
        session(&self.db, |conn| {
            conn.execute(
                "DELETE FROM asset_text WHERE asset_id = ?1 AND source = ?2",
                params![asset_id, METADATA_TEXT_SOURCE],
            )
            .map_err(sql_err)?;
            if !metadata_text.is_empty() {
                insert_asset_text(
                    conn,
                    &new_id("text"),
                    asset_id,
                    METADATA_TEXT_SOURCE,
                    metadata_text,
                    &now,
                )?;
            }
            rebuild_asset_fts(conn, asset_id)
        })
    }

    pub async fn index_ocr(&self, block: &OCRBlock) -> Result<(), DomainError> {
        let now = format_timestamp(&self.clock.now());
        session(&self.db, |conn| {
            conn.execute(
                "INSERT INTO ocr_blocks (id, asset_id, page_number, text, confidence, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                     asset_id = excluded.asset_id,
                     page_number = excluded.page_number,
                     text = excluded.text,
                     confidence = excluded.confidence,
                     created_at = excluded.created_at",
                params![
                    block.id,
                    block.asset_id,
                    block.page_number,
                    block.text,
                    block.confidence,
                    now
                ],
            )
            .map_err(sql_err)?;
            let text_id = format!("text_{}", block.id);
            conn.execute(
                "DELETE FROM asset_text WHERE id = ?1 AND source = ?2",
                params![text_id, OCR_TEXT_SOURCE],
            )
            .map_err(sql_err)?;
            insert_asset_text(conn, &text_id, &block.asset_id, OCR_TEXT_SOURCE, &block.text, &now)?;
            rebuild_asset_fts(conn, &block.asset_id)
        })
    }

    pub async fn replace_document_text(&self, asset_id: &str, pages: &[ExtractedPage]) -> Result<(), DomainError> {
        let now = format_timestamp(&self.clock.now());
        session(&self.db, |conn| {
            conn.execute(
                "DELETE FROM asset_text WHERE asset_id = ?1 AND source = ?2",
                params![asset_id, DOCUMENT_TEXT_SOURCE],
            )
            .map_err(sql_err)?;
            for (position, page) in pages.iter().enumerate() {
                if page.text.trim().is_empty() {
                    continue;
                }
                // The page number, else the position (a page number of 0 also falls back to the position).
                let number = match page.page_number {
                    Some(value) if value != 0 => value,
                    _ => position as i64,
                };
                insert_asset_text(
                    conn,
                    &document_text_id(asset_id, number),
                    asset_id,
                    DOCUMENT_TEXT_SOURCE,
                    &page.text,
                    &now,
                )?;
            }
            rebuild_asset_fts(conn, asset_id)
        })
    }

    pub async fn has_document_text(&self, asset_id: &str) -> Result<bool, DomainError> {
        session(&self.db, |conn| {
            let found: Option<String> = conn
                .query_row(
                    "SELECT id FROM asset_text WHERE asset_id = ?1 AND source = ?2 LIMIT 1",
                    params![asset_id, DOCUMENT_TEXT_SOURCE],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            Ok(found.is_some())
        })
    }

    pub async fn index_embedding(&self, record: &EmbeddingRecord) -> Result<(), DomainError> {
        let now = format_timestamp(&self.clock.now());
        // `session.merge(AssetEmbeddingModel(...))`: every mapped column but `space_id` is written; a new row
        // gets the model default `legacy:<provider>/<dims>`.
        let default_space = legacy_space_id(&record.provider, record.dimensions);
        session(&self.db, |conn| {
            conn.execute(
                "INSERT INTO asset_embeddings (id, asset_id, provider, vector_ref, dimensions, created_at, space_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                     asset_id = excluded.asset_id,
                     provider = excluded.provider,
                     vector_ref = excluded.vector_ref,
                     dimensions = excluded.dimensions,
                     created_at = excluded.created_at",
                params![
                    record.id,
                    record.asset_id,
                    record.provider,
                    record.vector_ref,
                    record.dimensions,
                    now,
                    default_space
                ],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }

    pub async fn remove_asset(&self, asset_id: &str) -> Result<(), DomainError> {
        session(&self.db, |conn| {
            for statement in [
                "DELETE FROM asset_fts WHERE asset_id = ?1",
                "DELETE FROM asset_text WHERE asset_id = ?1",
                "DELETE FROM ocr_blocks WHERE asset_id = ?1",
                "DELETE FROM asset_embeddings WHERE asset_id = ?1",
            ] {
                conn.execute(statement, params![asset_id]).map_err(sql_err)?;
            }
            Ok(())
        })
    }

    pub async fn search(&self, query: &SearchQuery) -> Result<SearchResults, DomainError> {
        let fts = fts_query(&query.text);
        let fts = match fts {
            Some(value)
                if !matches!(
                    query.result_type,
                    Some(SearchResultType::Folder) | Some(SearchResultType::Album)
                ) =>
            {
                value
            }
            _ => {
                return Ok(SearchResults {
                    items: Vec::new(),
                    facets: Vec::new(),
                    next_cursor: None,
                });
            }
        };

        let offset = decode_offset_cursor(query.cursor.as_deref());
        let limit = query.limit.clamp(1, 100);
        let in_space = in_scope("assets", "a", &query.scope);
        let mut filters: Vec<&str> = vec!["asset_fts MATCH ?", "a.deleted_at IS NULL", in_space.as_str()];
        let mut values: Vec<SqlValue> = vec![SqlValue::Text(fts)];
        if let Some(kind) = kind_filter(query.result_type.as_ref()) {
            filters.push("a.kind = ?");
            values.push(SqlValue::Text(kind.as_str().to_string()));
        }
        if let Some(folder_id) = &query.folder_id {
            filters.push("a.folder_id = ?");
            values.push(SqlValue::Text(folder_id.clone()));
        }
        if let Some(date_from) = &query.date_from {
            filters.push("COALESCE(a.taken_at, a.created_at) >= ?");
            values.push(SqlValue::Text(format_isoformat_space(date_from)));
        }
        if let Some(date_to) = &query.date_to {
            filters.push("COALESCE(a.taken_at, a.created_at) <= ?");
            values.push(SqlValue::Text(format_isoformat_space(date_to)));
        }
        values.push(SqlValue::Integer(limit + 1));
        values.push(SqlValue::Integer(offset));

        let statement = page_sql(&filters);

        let rows: Vec<FtsRow> = session(&self.db, |conn| {
            let mut prepared = conn.prepare(&statement).map_err(sql_err)?;
            let mapped = prepared
                .query_map(params_from_iter(values.iter()), |row| {
                    Ok(FtsRow {
                        asset_id: row.get(0)?,
                        kind: row.get(1)?,
                        filename: row.get(2)?,
                        mime_type: row.get(3)?,
                        processing_state: row.get(4)?,
                        rank: row.get(5)?,
                        snippet_text: row.get(6)?,
                        space_id: row.get(7)?,
                    })
                })
                .map_err(sql_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(sql_err)
        })?;

        let has_more = rows.len() as i64 > limit;
        let hits: Vec<SearchHit> = rows
            .iter()
            .take(limit as usize)
            .map(|row| hit_from_row(row, query.result_type.as_ref()))
            .collect();
        let facets = count_facets(hits.iter().map(|hit| hit.type_.clone()));
        let next_cursor = if has_more {
            Some((offset + limit).to_string())
        } else {
            None
        };
        Ok(SearchResults {
            items: hits,
            facets,
            next_cursor,
        })
    }
}

/// One page of matches, best first. The last two parameters are the limit and the offset.
fn page_sql(filters: &[&str]) -> String {
    format!(
        "SELECT
            a.id AS asset_id,
            a.kind AS kind,
            a.filename AS filename,
            a.mime_type AS mime_type,
            a.processing_state AS processing_state,
            bm25(asset_fts) AS rank,
            snippet(asset_fts, 2, '', '', '...', 16) AS snippet_text,
            a.space_id AS space_id
        FROM asset_fts
        JOIN assets AS a ON a.id = asset_fts.asset_id
        WHERE {}
        ORDER BY rank ASC, a.updated_at DESC, a.id ASC
        LIMIT ? OFFSET ?",
        filters.join(" AND ")
    )
}

#[async_trait]
impl SearchIndexPort for SQLiteFTSSearchIndex {
    async fn index_asset(&self, asset: &Asset) -> Result<(), DomainError> {
        SQLiteFTSSearchIndex::index_asset(self, asset).await
    }

    async fn index_ocr(&self, block: &OCRBlock) -> Result<(), DomainError> {
        SQLiteFTSSearchIndex::index_ocr(self, block).await
    }

    async fn index_embedding(&self, record: &EmbeddingRecord) -> Result<(), DomainError> {
        SQLiteFTSSearchIndex::index_embedding(self, record).await
    }

    async fn remove_asset(&self, asset_id: &str) -> Result<(), DomainError> {
        SQLiteFTSSearchIndex::remove_asset(self, asset_id).await
    }

    async fn search(&self, query: &SearchQuery) -> Result<SearchResults, DomainError> {
        SQLiteFTSSearchIndex::search(self, query).await
    }
}

struct FtsRow {
    asset_id: String,
    kind: String,
    filename: String,
    mime_type: String,
    processing_state: String,
    rank: Option<f64>,
    snippet_text: Option<String>,
    space_id: String,
}

/// `Counter(hit.type for hit in hits).items()`: one facet per type, in first-seen order.
pub(crate) fn count_facets(types: impl Iterator<Item = SearchResultType>) -> Vec<SearchFacet> {
    let mut counts: Vec<(SearchResultType, i64)> = Vec::new();
    for result_type in types {
        match counts.iter_mut().find(|(seen, _)| *seen == result_type) {
            Some((_, count)) => *count += 1,
            None => counts.push((result_type, 1)),
        }
    }
    counts
        .into_iter()
        .map(|(type_, count)| SearchFacet { type_, count })
        .collect()
}

fn insert_asset_text(
    conn: &Connection,
    id: &str,
    asset_id: &str,
    source: &str,
    text: &str,
    now: &str,
) -> Result<(), DomainError> {
    conn.execute(
        "INSERT INTO asset_text (id, asset_id, source, text, language, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5)",
        params![id, asset_id, source, text, now],
    )
    .map_err(sql_err)?;
    Ok(())
}

/// An asset's `(source, text)` rows in `source, id` order.
pub(crate) fn asset_text_rows(conn: &Connection, asset_id: &str) -> Result<Vec<(String, String)>, DomainError> {
    let mut statement = conn
        .prepare("SELECT source, text FROM asset_text WHERE asset_id = ?1 ORDER BY source ASC, id ASC")
        .map_err(sql_err)?;
    let rows = statement
        .query_map(params![asset_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sql_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
}

fn rebuild_asset_fts(conn: &Connection, asset_id: &str) -> Result<(), DomainError> {
    conn.execute("DELETE FROM asset_fts WHERE asset_id = ?1", params![asset_id])
        .map_err(sql_err)?;
    let asset: Option<(String, String, String, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT filename, original_filename, mime_type, exif, deleted_at FROM assets WHERE id = ?1",
            params![asset_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()
        .map_err(sql_err)?;
    let Some((filename, original_filename, mime_type, exif, deleted_at)) = asset else {
        return Ok(());
    };
    if deleted_at.is_some() {
        return Ok(());
    }
    let rows = asset_text_rows(conn, asset_id)?;
    let texts: Vec<String> = preferred_text_rows(&rows).into_iter().map(|(_, text)| text).collect();
    let exif = exif.as_deref().and_then(parse_json_column);
    let metadata = model_metadata_text(&original_filename, &mime_type, exif.as_ref());
    conn.execute(
        "INSERT INTO asset_fts(asset_id, title, text, metadata) VALUES (?1, ?2, ?3, ?4)",
        params![asset_id, filename, texts.join("\n"), metadata],
    )
    .map_err(sql_err)?;
    Ok(())
}

/// A JSON column as a value; SQL `NULL` and JSON `null` are both `None`.
pub(crate) fn parse_json_column(raw: &str) -> Option<serde_json::Value> {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Null) | Err(_) => None,
        Ok(value) => Some(value),
    }
}

/// Truthiness of a JSON value (null, false, zero and empty values are false).
pub(crate) fn json_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(items) => !items.is_empty(),
        serde_json::Value::Object(map) => !map.is_empty(),
    }
}

/// Stable, page-ordered ids, so reading rows by id keeps the document's page order.
pub fn document_text_id(asset_id: &str, page: i64) -> String {
    let digest = hex::encode(sha1(asset_id.as_bytes()));
    format!("doc_{}_{:05}", &digest[..24], page.max(0))
}

/// An asset's `(source, text)` rows without its OCR text when it has document text (the text layer wins).
pub fn preferred_text_rows(rows: &[(String, String)]) -> Vec<(String, String)> {
    if rows.iter().any(|(source, _)| source == DOCUMENT_TEXT_SOURCE) {
        return rows
            .iter()
            .filter(|(source, _)| source != OCR_TEXT_SOURCE)
            .cloned()
            .collect();
    }
    rows.to_vec()
}

fn asset_metadata_text(asset: &Asset) -> String {
    let mut parts: Vec<String> = vec![
        asset.metadata.original_filename.clone(),
        asset.metadata.mime_type.clone(),
    ];
    if let Some(exif) = &asset.metadata.exif {
        if !exif.is_empty() {
            parts.push(dump_json(&serde_json::Value::Object(exif.clone())));
        }
    }
    join_non_empty(&parts)
}

fn model_metadata_text(original_filename: &str, mime_type: &str, exif: Option<&serde_json::Value>) -> String {
    let mut parts: Vec<String> = vec![original_filename.to_string(), mime_type.to_string()];
    if let Some(exif) = exif.filter(|value| json_truthy(value)) {
        parts.push(dump_json(exif));
    }
    join_non_empty(&parts)
}

pub(crate) fn join_non_empty(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

/// FTS5 query: every content word (stop words dropped, `bento_domain::search_terms`) and every quoted phrase,
/// ANDed. Words are letters and digits only, so they need no escaping inside the double quotes.
fn fts_query(raw: &str) -> Option<String> {
    let phrases = lexical_query(raw).fts_words();
    if phrases.is_empty() {
        return None;
    }
    Some(
        phrases
            .iter()
            .take(16)
            .map(|words| format!("\"{}\"", words.join(" ")))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn kind_filter(result_type: Option<&SearchResultType>) -> Option<AssetKind> {
    match result_type {
        Some(SearchResultType::Photo) => Some(AssetKind::Image),
        Some(SearchResultType::Video) => Some(AssetKind::Video),
        Some(SearchResultType::Document) => Some(AssetKind::Document),
        Some(SearchResultType::PdfPage) => Some(AssetKind::Pdf),
        _ => None,
    }
}

fn hit_from_row(row: &FtsRow, requested_type: Option<&SearchResultType>) -> SearchHit {
    let result_type = requested_type
        .cloned()
        .unwrap_or_else(|| result_type_for_kind(&row.kind));
    let snippet = row.snippet_text.as_deref().unwrap_or("").trim().to_string();
    SearchHit {
        id: row.asset_id.clone(),
        space_id: row.space_id.clone(),
        type_: result_type,
        title: row.filename.clone(),
        score: row.rank.unwrap_or(0.0) * -1.0,
        reason: if snippet.is_empty() {
            "filename or indexed text match".to_string()
        } else {
            snippet
        },
        asset_id: Some(row.asset_id.clone()),
        subtitle: Some(row.mime_type.clone()),
        thumbnail_url: None,
        processing_state: row.processing_state.parse::<ProcessingState>().ok(),
        match_reasons: Vec::new(),
        snippet: None,
        folder_id: None,
        folder_name: None,
        mime_type: None,
        origin: None,
        size_bytes: None,
        updated_at: None,
    }
}

fn result_type_for_kind(kind: &str) -> SearchResultType {
    if kind == AssetKind::Image.as_str() {
        SearchResultType::Photo
    } else if kind == AssetKind::Video.as_str() {
        SearchResultType::Video
    } else if kind == AssetKind::Document.as_str() {
        SearchResultType::Document
    } else if kind == AssetKind::Pdf.as_str() {
        SearchResultType::PdfPage
    } else {
        SearchResultType::Asset
    }
}

/// SHA-1 (`hashlib.sha1(..., usedforsecurity=False)`): only for the stable `document_text_id`, never security.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for (index, word) in block.chunks(4).enumerate() {
            w[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..80 {
            w[index] = (w[index - 3] ^ w[index - 8] ^ w[index - 14] ^ w[index - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (index, word) in w.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (index, value) in h.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&value.to_be_bytes());
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::db::test_support::query_plan;
    use bento_domain::spaces::SpaceScope;
    use chrono::{DateTime, TimeZone, Utc};

    pub(crate) struct FixedClock(pub DateTime<Utc>);

    impl ClockPort for FixedClock {
        fn now(&self) -> DateTime<Utc> {
            self.0
        }
    }

    pub(crate) fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    }

    pub(crate) fn clock() -> Arc<dyn ClockPort> {
        Arc::new(FixedClock(now()))
    }

    /// A migrated database in a temporary directory (schema at the Alembic head).
    pub(crate) fn test_db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("bento.db")).unwrap();
        (dir, db)
    }

    #[derive(Clone)]
    pub(crate) struct TestAsset {
        pub id: String,
        pub kind: &'static str,
        pub filename: String,
        pub mime_type: String,
        pub folder_id: Option<String>,
        pub taken_at: Option<DateTime<Utc>>,
        pub created_at: DateTime<Utc>,
        pub updated_at: DateTime<Utc>,
        pub origin: Option<&'static str>,
    }

    pub(crate) fn test_asset(id: &str, filename: &str) -> TestAsset {
        let kind = if filename.ends_with(".jpg") || filename.ends_with(".png") {
            "image"
        } else if filename.ends_with(".pdf") {
            "pdf"
        } else {
            "document"
        };
        let mime_type = match kind {
            "image" => "image/jpeg",
            "pdf" => "application/pdf",
            _ => "text/plain",
        };
        TestAsset {
            id: id.to_string(),
            kind,
            filename: filename.to_string(),
            mime_type: mime_type.to_string(),
            folder_id: None,
            taken_at: None,
            created_at: now(),
            updated_at: now(),
            origin: Some("device"),
        }
    }

    /// `SQLiteAssetRepository.add` for the columns search reads.
    pub(crate) fn add_asset(db: &Database, asset: &TestAsset) {
        session(db, |conn| {
            conn.execute(
                "INSERT INTO assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes,
                    sha256, taken_at, exif, processing_state, favorite, created_at, updated_at, origin)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, 128, ?7, ?8, NULL, 'created', 0, ?9, ?10, ?11)",
                params![
                    asset.id,
                    asset.kind,
                    if asset.kind == "image" { "photos" } else { "drive" },
                    asset.folder_id,
                    asset.filename,
                    asset.mime_type,
                    hex::encode(sha1(asset.id.as_bytes())),
                    asset.taken_at.as_ref().map(format_timestamp),
                    format_timestamp(&asset.created_at),
                    format_timestamp(&asset.updated_at),
                    asset.origin,
                ],
            )
            .map_err(sql_err)?;
            Ok(())
        })
        .unwrap();
    }

    pub(crate) fn add_assets(db: &Database, ids: &[&str]) {
        for id in ids {
            add_asset(db, &test_asset(id, &format!("{id}.pdf")));
        }
    }

    pub(crate) fn metadata_text_of(asset: &TestAsset) -> String {
        join_non_empty(&[asset.filename.clone(), asset.mime_type.clone()])
    }

    pub(crate) fn query(text: &str) -> SearchQuery {
        SearchQuery {
            text: text.to_string(),
            result_type: None,
            folder_id: None,
            date_from: None,
            date_to: None,
            limit: 50,
            cursor: None,
            origin: None,
            device_id: None,
            scope: SpaceScope::default(),
        }
    }

    fn ocr_block(id: &str, asset_id: &str, text: &str, page_number: Option<i64>) -> OCRBlock {
        OCRBlock {
            id: id.to_string(),
            asset_id: asset_id.to_string(),
            text: text.to_string(),
            page_number,
            confidence: None,
        }
    }

    fn page(text: &str, page_number: i64) -> ExtractedPage {
        ExtractedPage {
            text: text.to_string(),
            page_number: Some(page_number),
        }
    }

    async fn hits(fts: &SQLiteFTSSearchIndex, text: &str) -> Vec<String> {
        fts.search(&query(text))
            .await
            .unwrap()
            .items
            .into_iter()
            .map(|hit| hit.asset_id.unwrap_or_default())
            .collect()
    }

    fn document_texts(db: &Database, asset_id: &str) -> Vec<String> {
        session(db, |conn| asset_text_rows(conn, asset_id))
            .unwrap()
            .into_iter()
            .filter(|(source, _)| source == DOCUMENT_TEXT_SOURCE)
            .map(|(_, text)| text)
            .collect()
    }

    #[test]
    fn sha1_matches_known_vectors() {
        assert_eq!(hex::encode(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex::encode(sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn document_text_ids_are_stable_and_page_ordered() {
        let id = document_text_id("asset_1", 7);
        assert!(id.starts_with("doc_") && id.ends_with("_00007"));
        assert_eq!(id.len(), "doc_".len() + 24 + "_00007".len());
        assert!(document_text_id("asset_1", 2) < document_text_id("asset_1", 10));
        assert!(document_text_id("asset_1", -3).ends_with("_00000"));
    }

    #[test]
    fn preferred_rows_drop_ocr_when_document_text_exists() {
        let rows = vec![
            (DOCUMENT_TEXT_SOURCE.to_string(), "doc".to_string()),
            (METADATA_TEXT_SOURCE.to_string(), "meta".to_string()),
            (OCR_TEXT_SOURCE.to_string(), "ocr".to_string()),
        ];
        let kept: Vec<String> = preferred_text_rows(&rows).into_iter().map(|(_, text)| text).collect();
        assert_eq!(kept, vec!["doc", "meta"]);
        let without_document = &rows[1..];
        assert_eq!(preferred_text_rows(without_document).len(), 2);
    }

    #[test]
    fn fts_query_quotes_every_content_word() {
        assert_eq!(fts_query(""), None);
        let built = fts_query("factura de la luz").unwrap();
        assert!(built.contains("\"factura\"") && built.contains("\"luz\""));
        assert!(!built.contains("\"de\""));
    }

    #[tokio::test]
    async fn document_text_is_searchable_ordered_by_page_and_replaces_ocr() {
        let (_dir, db) = test_db();
        let fts = SQLiteFTSSearchIndex::new(db.clone(), clock());
        let catalog = crate::embeddings::SQLiteEmbeddingTextCatalog::new(db.clone());
        add_assets(&db, &["asset_1"]);
        fts.index_ocr(&ocr_block("ocr_1", "asset_1", "ocr garabato", Some(1)))
            .await
            .unwrap();
        assert_eq!(hits(&fts, "garabato").await, vec!["asset_1"]);
        assert_eq!(
            catalog.text_for_asset("asset_1").await.unwrap().as_deref(),
            Some("ocr garabato")
        );

        let pages: Vec<ExtractedPage> = [10, 2, 1]
            .iter()
            .map(|number| page(&format!("página {number} alquiler"), *number))
            .collect();
        fts.replace_document_text("asset_1", &pages).await.unwrap();

        assert!(fts.has_document_text("asset_1").await.unwrap());
        assert_eq!(hits(&fts, "alquiler").await, vec!["asset_1"]);
        assert!(hits(&fts, "garabato").await.is_empty()); // the text layer wins over OCR
        assert_eq!(
            document_texts(&db, "asset_1"),
            vec!["página 1 alquiler", "página 2 alquiler", "página 10 alquiler"]
        );
        assert_eq!(
            catalog.text_for_asset("asset_1").await.unwrap().as_deref(),
            Some("página 1 alquiler\npágina 2 alquiler\npágina 10 alquiler")
        );

        // Replacing with nothing removes it, and the OCR text is used again.
        fts.replace_document_text("asset_1", &[]).await.unwrap();
        assert!(!fts.has_document_text("asset_1").await.unwrap());
        assert_eq!(hits(&fts, "garabato").await, vec!["asset_1"]);
        assert!(hits(&fts, "alquiler").await.is_empty());
    }

    #[tokio::test]
    async fn metadata_search_pages_and_removal() {
        let (_dir, db) = test_db();
        let fts = SQLiteFTSSearchIndex::new(db.clone(), clock());
        for index in 0..3 {
            let asset = test_asset(&format!("asset_{index}"), &format!("recibo-{index}.pdf"));
            add_asset(&db, &asset);
            fts.index_metadata_text(&asset.id, &metadata_text_of(&asset)).unwrap();
        }
        let mut first = query("recibo");
        first.limit = 2;
        let page_one = fts.search(&first).await.unwrap();
        assert_eq!(page_one.items.len(), 2);
        assert_eq!(page_one.next_cursor.as_deref(), Some("2"));
        assert_eq!(page_one.facets.len(), 1);
        assert_eq!(page_one.facets[0].count, 2);
        assert!(page_one.items.iter().all(|hit| hit.type_ == SearchResultType::PdfPage));

        let mut second = first.clone();
        second.cursor = page_one.next_cursor.clone();
        let page_two = fts.search(&second).await.unwrap();
        assert_eq!(page_two.items.len(), 1);
        assert_eq!(page_two.next_cursor, None);

        let mut folders = query("recibo");
        folders.result_type = Some(SearchResultType::Folder);
        assert!(fts.search(&folders).await.unwrap().items.is_empty());

        fts.remove_asset("asset_0").await.unwrap();
        let remaining = hits(&fts, "recibo").await;
        assert_eq!(remaining.len(), 2);
        assert!(!remaining.contains(&"asset_0".to_string()));
    }

    #[test]
    fn a_search_starts_at_the_text_match_in_every_space() {
        let (_dir, db) = test_db();
        for scope in [SpaceScope::default(), SpaceScope::one("spc_a")] {
            let in_space = in_scope("assets", "a", &scope);
            let sql = page_sql(&["asset_fts MATCH ?", "a.deleted_at IS NULL", in_space.as_str()]);
            let params = [
                SqlValue::Text("recibo".into()),
                SqlValue::Integer(21),
                SqlValue::Integer(0),
            ];
            let plan = query_plan(&db, &sql, &params);
            assert!(plan.starts_with("SCAN asset_fts VIRTUAL TABLE INDEX"), "{plan}");
            assert!(
                plan.contains("SEARCH a USING INDEX sqlite_autoindex_assets_1 (id=?)"),
                "{plan}"
            );
            assert!(!plan.contains("SCAN a\n") && !plan.contains("SCAN shared"), "{plan}");
        }
    }
}

#[async_trait]
impl bento_ports::indexing::DocumentTextStorePort for SQLiteFTSSearchIndex {
    async fn replace_document_text(&self, asset_id: &str, pages: &[ExtractedPage]) -> Result<(), DomainError> {
        SQLiteFTSSearchIndex::replace_document_text(self, asset_id, pages).await
    }
}

#[async_trait]
impl bento_ports::indexing::DocumentTextPresencePort for SQLiteFTSSearchIndex {
    async fn has_document_text(&self, asset_id: &str) -> Result<bool, DomainError> {
        SQLiteFTSSearchIndex::has_document_text(self, asset_id).await
    }
}

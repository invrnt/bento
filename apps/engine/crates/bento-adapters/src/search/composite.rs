//! Hybrid search: FTS, names and metadata, OCR blocks, folders and albums, plus vector hits when smart search is
//! on, fused per query intent (`product/search.md` §Scoring).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use bento_domain::assets::{Asset, AssetKind, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, OCRBlock};
use bento_domain::search::{
    MATCH_REASON_ORDER, MatchReason, SearchHit, SearchOrigin, SearchQuery, SearchResultType, SearchResults,
    SearchSnippet, build_snippet,
};
use bento_domain::search_parser::{ParsedSearchQuery, QueryIntent, parse_search_query};
use bento_domain::search_scoring::{
    ScoreParts, collection_score, fuse_scores, hybrid_text_score, recency_score, weights_for_intent,
};
use bento_domain::search_terms::{LexicalQuery, lexical_query, match_score, sql_needles};
use bento_domain::smart_search::{
    EmbeddingSpace, ModelSpec, legacy_space_id, parse_space_id, relevant_semantic_scores, semantic_strength,
    similarity_rule, truncate_and_renormalize,
};
use bento_domain::spaces::SpaceScope;
use bento_ports::repositories::ClockPort;
use bento_ports::search::SearchIndexPort;

use super::sqlite_fts::{
    DOCUMENT_TEXT_SOURCE, OCR_TEXT_SOURCE, SQLiteFTSSearchIndex, asset_text_rows, count_facets, join_non_empty,
    json_truthy, parse_json_column, preferred_text_rows,
};
use super::sqlite_vec::{SQLiteVecSearchIndex, Vector};
use super::{dump_json, format_timestamp, like_contains_escape, session, sql_err, timestamp_or_epoch};
use crate::db::engine::Database;
use crate::repositories::pagination::decode_offset_cursor;
use crate::repositories::space_filter::in_scope;

/// The query side of `EmbeddingProviderPort`: the query prefix is applied by the provider.
#[async_trait]
pub trait QueryEmbeddingProviderPort: Send + Sync {
    async fn is_enabled(&self) -> Result<bool, DomainError>;

    fn space(&self) -> EmbeddingSpace;

    async fn embed_query(&self, text: &str) -> Result<Vector, DomainError>;

    /// The managed model's spec, for its calibrated similarity floor.
    fn spec(&self) -> Option<ModelSpec> {
        None
    }
}

/// Providers from before embedding spaces (one `embed_text` for queries and documents).
#[async_trait]
pub trait LegacyQueryEmbeddingProviderPort: Send + Sync {
    async fn is_enabled(&self) -> Result<bool, DomainError>;

    async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError>;
}

/// `QueryEmbeddingProviderPort | LegacyQueryEmbeddingProviderPort`.
#[derive(Clone)]
pub enum QueryEmbeddingProvider {
    Current(Arc<dyn QueryEmbeddingProviderPort>),
    Legacy(Arc<dyn LegacyQueryEmbeddingProviderPort>),
}

impl QueryEmbeddingProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        match self {
            Self::Current(provider) => provider.is_enabled().await,
            Self::Legacy(provider) => provider.is_enabled().await,
        }
    }

    fn spec(&self) -> Option<ModelSpec> {
        match self {
            Self::Current(provider) => provider.spec(),
            Self::Legacy(_) => None,
        }
    }
}

type CandidateKey = (&'static str, String);

#[derive(Debug, Clone)]
struct Candidate {
    id: String,
    type_: SearchResultType,
    title: String,
    updated_at: DateTime<Utc>,
    space_id: String,
    asset_id: Option<String>,
    subtitle: Option<String>,
    thumbnail_url: Option<String>,
    processing_state: Option<ProcessingState>,
    /// Text-only search's text evidence: FTS score or name share, whichever is higher, normalised at the end.
    text_score: f64,
    /// FTS (bm25) or OCR-block evidence; `name_score` is the share of the query found in a name.
    fts_score: f64,
    name_score: f64,
    /// The query was found in the file's own text (document text, OCR), not just a name.
    body_matched: bool,
    vector_score: f64,
    metadata_score: f64,
    /// `metadata_score` without the file's own name, which counts once, as text, with smart search on.
    hybrid_metadata_score: f64,
    recency_score: f64,
    final_score: f64,
    reasons: BTreeSet<&'static str>,
    folder_id: Option<String>,
    mime_type: Option<String>,
    origin: Option<String>,
    size_bytes: Option<i64>,
    has_taken_at: bool,
    /// Matched text per internal reason (`ocr`, `filename`, `folder`, `album`), for the snippet.
    texts: HashMap<&'static str, String>,
}

impl Candidate {
    fn new(id: String, type_: SearchResultType, title: String, updated_at: DateTime<Utc>, space_id: String) -> Self {
        Self {
            id,
            type_,
            title,
            updated_at,
            space_id,
            asset_id: None,
            subtitle: None,
            thumbnail_url: None,
            processing_state: None,
            text_score: 0.0,
            fts_score: 0.0,
            name_score: 0.0,
            body_matched: false,
            vector_score: 0.0,
            metadata_score: 0.0,
            hybrid_metadata_score: 0.0,
            recency_score: 0.0,
            final_score: 0.0,
            reasons: BTreeSet::new(),
            folder_id: None,
            mime_type: None,
            origin: None,
            size_bytes: None,
            has_taken_at: false,
            texts: HashMap::new(),
        }
    }

    fn key(&self) -> CandidateKey {
        (self.type_.as_str(), self.id.clone())
    }
}

/// The candidates of one search, in insertion order (keyed by `(type, id)`).
#[derive(Default)]
struct Candidates {
    items: Vec<Candidate>,
    index: HashMap<CandidateKey, usize>,
}

/// One `assets` row, as the ORM model fields search reads.
#[derive(Debug, Clone)]
struct AssetRow {
    id: String,
    kind: String,
    filename: String,
    original_filename: String,
    mime_type: String,
    exif: Option<serde_json::Value>,
    processing_state: String,
    folder_id: Option<String>,
    taken_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    deleted_at: Option<String>,
    origin: Option<String>,
    size_bytes: Option<i64>,
    space_id: String,
}

const ASSET_COLUMNS: &str = "assets.id, assets.kind, assets.filename, assets.original_filename, assets.mime_type, \
    assets.exif, assets.processing_state, assets.folder_id, assets.taken_at, assets.created_at, assets.updated_at, \
    assets.deleted_at, assets.origin, assets.size_bytes, assets.space_id";

fn asset_from_row(row: &Row<'_>, start: usize) -> rusqlite::Result<AssetRow> {
    let exif: Option<String> = row.get(start + 5)?;
    let taken_at: Option<String> = row.get(start + 8)?;
    let created_at: Option<String> = row.get(start + 9)?;
    let updated_at: Option<String> = row.get(start + 10)?;
    Ok(AssetRow {
        id: row.get(start)?,
        kind: row.get(start + 1)?,
        filename: row.get(start + 2)?,
        original_filename: row.get(start + 3)?,
        mime_type: row.get(start + 4)?,
        exif: exif.as_deref().and_then(parse_json_column),
        processing_state: row.get(start + 6)?,
        folder_id: row.get(start + 7)?,
        taken_at: taken_at.as_deref().and_then(super::parse_timestamp),
        created_at: timestamp_or_epoch(created_at.as_deref()),
        updated_at: timestamp_or_epoch(updated_at.as_deref()),
        deleted_at: row.get(start + 11)?,
        origin: row.get(start + 12)?,
        size_bytes: row.get(start + 13)?,
        space_id: row.get(start + 14)?,
    })
}

pub struct CompositeSearchIndex {
    db: Database,
    clock: Arc<dyn ClockPort>,
    text_index: Arc<SQLiteFTSSearchIndex>,
    vector_index: Option<Arc<SQLiteVecSearchIndex>>,
    query_embedding_provider: Option<QueryEmbeddingProvider>,
}

impl CompositeSearchIndex {
    pub fn new(
        db: Database,
        clock: Arc<dyn ClockPort>,
        text_index: Arc<SQLiteFTSSearchIndex>,
        vector_index: Option<Arc<SQLiteVecSearchIndex>>,
        query_embedding_provider: Option<QueryEmbeddingProvider>,
    ) -> Self {
        Self {
            db,
            clock,
            text_index,
            vector_index,
            query_embedding_provider,
        }
    }

    pub async fn index_asset(&self, asset: &Asset) -> Result<(), DomainError> {
        self.text_index.index_asset(asset).await
    }

    pub async fn index_ocr(&self, block: &OCRBlock) -> Result<(), DomainError> {
        self.text_index.index_ocr(block).await
    }

    pub async fn index_embedding(&self, record: &EmbeddingRecord) -> Result<(), DomainError> {
        match &self.vector_index {
            Some(vector_index) => vector_index.index_embedding(record, None).await,
            None => self.text_index.index_embedding(record).await,
        }
    }

    pub async fn remove_asset(&self, asset_id: &str) -> Result<(), DomainError> {
        self.text_index.remove_asset(asset_id).await?;
        if let Some(vector_index) = &self.vector_index {
            vector_index.remove_asset(asset_id, None).await?;
        }
        Ok(())
    }

    pub async fn search(&self, query: &SearchQuery) -> Result<SearchResults, DomainError> {
        let parsed = parse_search_query(&query.text);
        let lexical = lexical_query(&query.text);
        let effective = effective_query(query, &parsed);
        let limit = effective.limit.clamp(1, 100);
        let offset = decode_offset_cursor(effective.cursor.as_deref());
        let candidate_limit = (limit + offset + 25).max(limit * 3).min(200);
        let mut candidates = Candidates::default();

        if effective.result_type != Some(SearchResultType::OcrBlock) {
            self.add_text_hits(&mut candidates, &effective, &lexical, candidate_limit)
                .await?;
            self.add_metadata_hits(&mut candidates, &effective, &parsed, &lexical, candidate_limit)?;
            self.add_recent_asset_hits(&mut candidates, &effective, &parsed, candidate_limit)?;
        }
        self.add_ocr_block_hits(&mut candidates, &effective, &lexical, candidate_limit)?;
        if effective.origin.is_none() && effective.device_id.is_none() {
            // Folders and albums have neither.
            self.add_collection_hits(&mut candidates, &effective, &lexical, candidate_limit)?;
        }
        self.add_container_hits(&mut candidates, &effective, &lexical, candidate_limit)?;

        let vector_available = self
            .add_vector_hits(&mut candidates, &effective, candidate_limit)
            .await?;
        self.finalize_scores(&mut candidates.items, &parsed, !lexical.is_empty(), vector_available);

        let mut sorted_candidates = candidates.items;
        sorted_candidates.sort_by(|left, right| {
            right
                .final_score
                .total_cmp(&left.final_score)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
                .then_with(|| left.id.cmp(&right.id))
        });
        let total = sorted_candidates.len() as i64;
        let page: Vec<&Candidate> = sorted_candidates
            .iter()
            .skip(offset.max(0) as usize)
            .take(limit as usize)
            .collect();
        let facets = count_facets(sorted_candidates.iter().map(|candidate| candidate.type_.clone()));
        let next_cursor = if total > offset + limit {
            Some((offset + limit).to_string())
        } else {
            None
        };
        let folder_ids: HashSet<String> = page
            .iter()
            .filter_map(|candidate| candidate.folder_id.clone())
            .collect();
        let folder_names = self.folder_names(&folder_ids)?;
        Ok(SearchResults {
            items: page
                .into_iter()
                .map(|candidate| hit(candidate, &lexical.needles, &folder_names))
                .collect(),
            facets,
            next_cursor,
        })
    }

    fn folder_names(&self, folder_ids: &HashSet<String>) -> Result<HashMap<String, String>, DomainError> {
        if folder_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let values: Vec<SqlValue> = folder_ids.iter().map(|id| SqlValue::Text(id.clone())).collect();
        session(&self.db, |conn| {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT id, name FROM folders WHERE id IN ({})",
                    placeholders(values.len())
                ))
                .map_err(sql_err)?;
            let rows = statement
                .query_map(params_from_iter(values.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(sql_err)?;
            rows.collect::<Result<HashMap<_, _>, _>>().map_err(sql_err)
        })
    }

    /// Files inside a folder, or photos in an album, whose name matches: `folder_name` / `album` reasons.
    fn add_container_hits(
        &self,
        candidates: &mut Candidates,
        query: &SearchQuery,
        lexical: &LexicalQuery,
        limit: i64,
    ) -> Result<(), DomainError> {
        if lexical.is_empty()
            || matches!(
                query.result_type,
                Some(SearchResultType::Folder) | Some(SearchResultType::Album) | Some(SearchResultType::OcrBlock)
            )
        {
            return Ok(());
        }
        session(&self.db, |conn| {
            let folders: Vec<(String, String, f64)> = named_rows(conn, "folders", "name", &query.scope)?
                .into_iter()
                .filter_map(|(id, name)| {
                    let score = name_match_score(&name, lexical);
                    (score > 0.0).then_some((id, name, score))
                })
                .collect();
            let albums: Vec<(String, String, f64)> = named_rows(conn, "albums", "title", &query.scope)?
                .into_iter()
                .filter_map(|(id, title)| {
                    let score = name_match_score(&title, lexical);
                    (score > 0.0).then_some((id, title, score))
                })
                .collect();
            for (folder_id, name, score) in folders.into_iter().take(limit as usize) {
                let models = asset_select(
                    conn,
                    query,
                    "",
                    &[("assets.folder_id = ?", vec![SqlValue::Text(folder_id)])],
                    Some(limit),
                )?;
                for model in models {
                    add_member(conn, candidates, &model, query, score, "folder", &name)?;
                }
            }
            for (album_id, title, score) in albums.into_iter().take(limit as usize) {
                let models = asset_select(
                    conn,
                    query,
                    "JOIN album_assets ON album_assets.asset_id = assets.id",
                    &[("album_assets.album_id = ?", vec![SqlValue::Text(album_id)])],
                    Some(limit),
                )?;
                for model in models {
                    add_member(conn, candidates, &model, query, score, "album", &title)?;
                }
            }
            Ok(())
        })
    }

    async fn add_text_hits(
        &self,
        candidates: &mut Candidates,
        query: &SearchQuery,
        lexical: &LexicalQuery,
        limit: i64,
    ) -> Result<(), DomainError> {
        if query.text.trim().is_empty()
            || matches!(
                query.result_type,
                Some(SearchResultType::Folder) | Some(SearchResultType::Album)
            )
        {
            return Ok(());
        }
        let results = self
            .text_index
            .search(&SearchQuery {
                text: query.text.clone(),
                result_type: query.result_type.clone(),
                folder_id: query.folder_id.clone(),
                date_from: query.date_from,
                date_to: query.date_to,
                limit,
                cursor: None,
                origin: None,
                device_id: None,
                scope: query.scope.clone(),
            })
            .await?;
        session(&self.db, |conn| {
            for text_hit in &results.items {
                let Some(asset_id) = &text_hit.asset_id else {
                    continue;
                };
                let Some(model) = get_asset(conn, asset_id)? else {
                    continue;
                };
                if model.deleted_at.is_some() || !origin_matches(model.origin.as_deref(), query.origin.as_ref()) {
                    continue;
                }
                if let Some(device_id) = &query.device_id {
                    if !from_device(conn, &model.id, device_id)? {
                        continue;
                    }
                }
                let mut candidate =
                    asset_candidate(conn, &model, asset_result_type(&model, query.result_type.as_ref()))?;
                candidate.text_score = candidate.text_score.max(text_hit.score);
                candidate.fts_score = candidate.fts_score.max(text_hit.score);
                let (reasons, body_matched) = matched_sources(conn, &model, lexical, Some(&mut candidate.texts))?;
                candidate.body_matched = body_matched;
                candidate.reasons.extend(reasons);
                merge_candidate(candidates, candidate);
            }
            Ok(())
        })
    }

    fn add_metadata_hits(
        &self,
        candidates: &mut Candidates,
        query: &SearchQuery,
        parsed: &ParsedSearchQuery,
        lexical: &LexicalQuery,
        limit: i64,
    ) -> Result<(), DomainError> {
        if matches!(
            query.result_type,
            Some(SearchResultType::Folder) | Some(SearchResultType::Album) | Some(SearchResultType::OcrBlock)
        ) {
            return Ok(());
        }
        if lexical.is_empty() {
            return Ok(());
        }
        session(&self.db, |conn| {
            // Assets with no FTS row (images, videos with OCR off) are only found here, so the limit must apply to
            // matching rows, not to the newest assets. SQLite's lower() folds ASCII only, so the newest window is
            // still scanned in Rust for names such as «AÑO».
            let (condition, values) = metadata_conditions(&sql_needles(lexical));
            let mut models = if condition.is_empty() {
                Vec::new()
            } else {
                asset_select(conn, query, "", &[(condition.as_str(), values)], Some(limit))?
            };
            models.extend(asset_select(conn, query, "", &[], Some(limit))?);
            let mut seen: HashSet<String> = HashSet::new();
            for model in models {
                if !seen.insert(model.id.clone()) {
                    continue;
                }
                let (score, name_score, other_score, reasons) = metadata_match(&model, parsed, lexical);
                if score <= 0.0 {
                    continue;
                }
                let mut candidate =
                    asset_candidate(conn, &model, asset_result_type(&model, query.result_type.as_ref()))?;
                candidate.metadata_score = candidate.metadata_score.max(score);
                candidate.hybrid_metadata_score = candidate.hybrid_metadata_score.max(other_score);
                if reasons.contains("filename") {
                    candidate.text_score = candidate.text_score.max(score);
                    candidate.name_score = candidate.name_score.max(name_score);
                }
                candidate.reasons.extend(reasons);
                merge_candidate(candidates, candidate);
            }
            Ok(())
        })
    }

    fn add_recent_asset_hits(
        &self,
        candidates: &mut Candidates,
        query: &SearchQuery,
        parsed: &ParsedSearchQuery,
        limit: i64,
    ) -> Result<(), DomainError> {
        if matches!(
            query.result_type,
            Some(SearchResultType::Folder) | Some(SearchResultType::Album) | Some(SearchResultType::OcrBlock)
        ) {
            return Ok(());
        }
        let is_date = parsed.intent == QueryIntent::Date;
        if !parsed.tokens.is_empty() && !is_date {
            return Ok(());
        }
        session(&self.db, |conn| {
            for model in asset_select(conn, query, "", &[], Some(limit))? {
                let mut candidate =
                    asset_candidate(conn, &model, asset_result_type(&model, query.result_type.as_ref()))?;
                candidate.metadata_score =
                    candidate
                        .metadata_score
                        .max(if parsed.tokens.is_empty() { 0.05 } else { 0.15 });
                candidate.hybrid_metadata_score = candidate.hybrid_metadata_score.max(candidate.metadata_score);
                candidate.reasons.insert(if is_date { "date" } else { "recent" });
                merge_candidate(candidates, candidate);
            }
            Ok(())
        })
    }

    fn add_ocr_block_hits(
        &self,
        candidates: &mut Candidates,
        query: &SearchQuery,
        lexical: &LexicalQuery,
        limit: i64,
    ) -> Result<(), DomainError> {
        if !matches!(query.result_type, None | Some(SearchResultType::OcrBlock)) || lexical.is_empty() {
            return Ok(());
        }
        let needles = sql_needles(lexical);
        if needles.is_empty() {
            return Ok(());
        }
        session(&self.db, |conn| {
            let mut values: Vec<SqlValue> = Vec::new();
            let mut filters: Vec<String> = Vec::new();
            for needle in &needles {
                filters.push("ocr_blocks.text LIKE '%' || ? || '%' ESCAPE '/'".to_string());
                values.push(SqlValue::Text(like_contains_escape(needle)));
            }
            let (conditions, condition_values) = asset_conditions(query);
            values.extend(condition_values);
            values.push(SqlValue::Integer(limit));
            let sql = format!(
                "SELECT ocr_blocks.id, ocr_blocks.page_number, ocr_blocks.text, {ASSET_COLUMNS}
                 FROM ocr_blocks
                 JOIN assets ON assets.id = ocr_blocks.asset_id
                 WHERE ({}) AND {}
                 ORDER BY ocr_blocks.created_at DESC, ocr_blocks.id DESC
                 LIMIT ?",
                filters.join(" OR "),
                conditions.join(" AND ")
            );
            let rows: Vec<(String, Option<i64>, String, AssetRow)> = {
                let mut statement = conn.prepare(&sql).map_err(sql_err)?;
                let mapped = statement
                    .query_map(params_from_iter(values.iter()), |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, asset_from_row(row, 3)?))
                    })
                    .map_err(sql_err)?;
                mapped.collect::<Result<Vec<_>, _>>().map_err(sql_err)?
            };
            for (block_id, page_number, text, asset) in rows {
                if match_score(lexical, &text) <= 0.0 {
                    continue; // the SQL filter is a substring prefilter
                }
                let mut candidate = Candidate::new(
                    block_id,
                    SearchResultType::OcrBlock,
                    asset.filename.clone(),
                    asset.updated_at,
                    asset.space_id.clone(),
                );
                candidate.asset_id = Some(asset.id.clone());
                candidate.subtitle = Some(page_subtitle(page_number));
                candidate.thumbnail_url = thumbnail_url(conn, &asset.id)?;
                candidate.processing_state = asset.processing_state.parse::<ProcessingState>().ok();
                candidate.text_score = 1.0;
                candidate.fts_score = 1.0;
                candidate.body_matched = true;
                candidate.metadata_score = 0.2;
                candidate.hybrid_metadata_score = 0.2;
                candidate.reasons.insert("ocr");
                candidate.folder_id = asset.folder_id.clone();
                candidate.mime_type = Some(asset.mime_type.clone());
                candidate.origin = asset.origin.clone();
                candidate.size_bytes = asset.size_bytes;
                candidate.has_taken_at = asset.taken_at.is_some();
                candidate.texts.insert("ocr", text);
                merge_candidate(candidates, candidate);
            }
            Ok(())
        })
    }

    fn add_collection_hits(
        &self,
        candidates: &mut Candidates,
        query: &SearchQuery,
        lexical: &LexicalQuery,
        limit: i64,
    ) -> Result<(), DomainError> {
        if !matches!(
            query.result_type,
            None | Some(SearchResultType::Folder) | Some(SearchResultType::Album)
        ) {
            return Ok(());
        }
        if lexical.is_empty() && query.result_type.is_none() {
            return Ok(());
        }
        session(&self.db, |conn| {
            if matches!(query.result_type, None | Some(SearchResultType::Folder)) {
                let mut sql = format!(
                    "SELECT id, name, parent_id, updated_at, space_id FROM folders WHERE deleted_at IS NULL AND {}",
                    in_scope("folders", "folders", &query.scope)
                );
                let mut values: Vec<SqlValue> = Vec::new();
                if let Some(folder_id) = &query.folder_id {
                    sql.push_str(" AND parent_id = ?");
                    values.push(SqlValue::Text(folder_id.clone()));
                }
                sql.push_str(" ORDER BY updated_at DESC, id DESC");
                let folders: Vec<(String, String, Option<String>, Option<String>, String)> = {
                    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
                    let rows = statement
                        .query_map(params_from_iter(values.iter()), |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
                        })
                        .map_err(sql_err)?;
                    rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)?
                };
                for (score, (id, name, parent_id, updated_at, space_id)) in
                    best_named(folders, lexical, limit, |row| &row.1)
                {
                    let mut candidate = Candidate::new(
                        id,
                        SearchResultType::Folder,
                        name.clone(),
                        timestamp_or_epoch(updated_at.as_deref()),
                        space_id,
                    );
                    candidate.subtitle = Some("Carpeta".to_string());
                    candidate.text_score = score;
                    candidate.name_score = score;
                    candidate.metadata_score = score.max(0.1);
                    candidate.hybrid_metadata_score = 0.1;
                    candidate.reasons.insert("folder");
                    candidate.folder_id = parent_id;
                    candidate.texts.insert("folder", name);
                    merge_candidate(candidates, candidate);
                }
            }
            if matches!(query.result_type, None | Some(SearchResultType::Album)) && query.folder_id.is_none() {
                let albums: Vec<(String, String, Option<String>, String)> = {
                    let mut statement = conn
                        .prepare(&format!(
                            "SELECT id, title, updated_at, space_id FROM albums WHERE deleted_at IS NULL AND {}
                             ORDER BY updated_at DESC, id DESC",
                            in_scope("albums", "albums", &query.scope)
                        ))
                        .map_err(sql_err)?;
                    let rows = statement
                        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
                        .map_err(sql_err)?;
                    rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)?
                };
                for (score, (id, title, updated_at, space_id)) in best_named(albums, lexical, limit, |row| &row.1) {
                    let mut candidate = Candidate::new(
                        id,
                        SearchResultType::Album,
                        title.clone(),
                        timestamp_or_epoch(updated_at.as_deref()),
                        space_id,
                    );
                    candidate.subtitle = Some("Album".to_string());
                    candidate.text_score = score;
                    candidate.name_score = score;
                    candidate.metadata_score = score.max(0.1);
                    candidate.hybrid_metadata_score = 0.1;
                    candidate.reasons.insert("album");
                    candidate.texts.insert("album", title);
                    merge_candidate(candidates, candidate);
                }
            }
            Ok(())
        })
    }

    async fn add_vector_hits(
        &self,
        candidates: &mut Candidates,
        query: &SearchQuery,
        limit: i64,
    ) -> Result<bool, DomainError> {
        let Some(vector_index) = &self.vector_index else {
            return Ok(false);
        };
        if self.query_embedding_provider.is_none()
            || query.text.trim().is_empty()
            || matches!(
                query.result_type,
                Some(SearchResultType::Folder) | Some(SearchResultType::Album) | Some(SearchResultType::OcrBlock)
            )
        {
            return Ok(false);
        }
        // The embedding runtime is missing, unhealthy or stopped: search keeps working on text alone.
        let (space_id, vector) = match self.query_vector(&query.text).await {
            Ok(Some(target)) => target,
            Ok(None) | Err(_) => return Ok(false),
        };
        let vector_hits = match vector_index
            .search_vectors_in(&vector, limit, None, Some(&space_id), Some(&query.scope))
            .await
        {
            Ok(hits) => hits,
            Err(_) => return Ok(false),
        };

        let by_asset: HashMap<String, f64> = vector_hits
            .iter()
            .map(|hit| (hit.asset_id.clone(), hit.score))
            .collect();
        if by_asset.is_empty() {
            return Ok(true);
        }
        let spec = self.provider_spec();
        let (floor, margin) = similarity_rule(spec.as_ref(), &space_id);
        session(&self.db, |conn| {
            let ids: Vec<SqlValue> = by_asset.keys().map(|id| SqlValue::Text(id.clone())).collect();
            let condition = format!("assets.id IN ({})", placeholders(ids.len()));
            let models = asset_select(conn, query, "", &[(condition.as_str(), ids)], None)?;
            // Below the space's floor (or far below the best hit) a vector hit is noise, not a match: it is dropped
            // here, before fusion, so it neither ranks nor shows `semantic`.
            let scores: HashMap<String, f64> = models
                .iter()
                .map(|model| (model.id.clone(), by_asset[&model.id]))
                .collect();
            let kept = relevant_semantic_scores(&scores, floor, margin);
            let top = kept.values().copied().fold(None, |best: Option<f64>, score| {
                Some(best.map_or(score, |best| best.max(score)))
            });
            let top = top.unwrap_or(floor);
            for model in &models {
                let Some(score) = kept.get(&model.id) else {
                    continue;
                };
                let mut candidate = asset_candidate(conn, model, asset_result_type(model, query.result_type.as_ref()))?;
                candidate.vector_score = semantic_strength(*score, top, floor);
                candidate.reasons.insert("vector");
                merge_candidate(candidates, candidate);
            }
            Ok(())
        })?;
        Ok(true)
    }

    fn provider_spec(&self) -> Option<ModelSpec> {
        self.query_embedding_provider
            .as_ref()
            .and_then(QueryEmbeddingProvider::spec)
    }

    /// The query vector in the space search must use: the active space, else the provider's own space.
    ///
    /// Search keeps the active space while a new one is being built (blue/green). A provider serving a newer
    /// space of the same model and revision can still answer it by Matryoshka truncation; any other mismatch
    /// means vector search is unavailable for now.
    async fn query_vector(&self, text: &str) -> Result<Option<(String, Vector)>, DomainError> {
        let (Some(provider), Some(vector_index)) = (&self.query_embedding_provider, &self.vector_index) else {
            return Ok(None);
        };
        if !provider.is_enabled().await? {
            return Ok(None);
        }
        let (provider_space, vector) = match provider {
            QueryEmbeddingProvider::Current(provider) => {
                let space = provider.space().id;
                (space, provider.embed_query(text).await?)
            }
            QueryEmbeddingProvider::Legacy(provider) => {
                let (record, vector) = provider.embed_text("query", text).await?;
                (legacy_space_id(&record.provider, vector.len() as i64), vector)
            }
        };
        let active = vector_index.active_space_id().await?;
        let target = active.unwrap_or_else(|| provider_space.clone());
        let projected = project_query_vector(&vector, &provider_space, &target)?;
        Ok(projected.map(|vector| (target, vector)))
    }

    fn finalize_scores(
        &self,
        candidates: &mut [Candidate],
        parsed: &ParsedSearchQuery,
        has_text: bool,
        vector_available: bool,
    ) {
        if vector_available {
            let best_fts = candidates
                .iter()
                .map(|candidate| candidate.fts_score)
                .fold(0.0_f64, f64::max);
            for candidate in candidates.iter_mut() {
                let fts = if best_fts > 0.0 {
                    candidate.fts_score / best_fts
                } else {
                    0.0
                };
                candidate.text_score = hybrid_text_score(fts.min(1.0), candidate.name_score, candidate.body_matched);
                candidate.metadata_score = candidate.hybrid_metadata_score;
            }
        } else {
            normalize_text_scores(candidates);
        }
        let weights = weights_for_intent(parsed.intent, vector_available);
        let now = self.clock.now();
        for candidate in candidates.iter_mut() {
            candidate.recency_score = recency_score(now, Some(candidate.updated_at));
            candidate.final_score = fuse_scores(
                ScoreParts {
                    text: candidate.text_score,
                    vector: candidate.vector_score,
                    metadata: candidate.metadata_score,
                    recency: candidate.recency_score,
                },
                weights,
            );
            if has_text && is_collection(&candidate.type_) && candidate.name_score > 0.0 {
                // A folder or album has only its name: fused like a file, smart search would bury it under the
                // files that mention the query (their text and meaning both count).
                candidate.final_score = candidate
                    .final_score
                    .max(collection_score(candidate.name_score, candidate.recency_score));
            }
            if candidate.final_score == 0.0 && !candidate.reasons.is_empty() {
                candidate.final_score = 0.01;
            }
        }
    }
}

#[async_trait]
impl SearchIndexPort for CompositeSearchIndex {
    async fn index_asset(&self, asset: &Asset) -> Result<(), DomainError> {
        CompositeSearchIndex::index_asset(self, asset).await
    }

    async fn index_ocr(&self, block: &OCRBlock) -> Result<(), DomainError> {
        CompositeSearchIndex::index_ocr(self, block).await
    }

    async fn index_embedding(&self, record: &EmbeddingRecord) -> Result<(), DomainError> {
        CompositeSearchIndex::index_embedding(self, record).await
    }

    async fn remove_asset(&self, asset_id: &str) -> Result<(), DomainError> {
        CompositeSearchIndex::remove_asset(self, asset_id).await
    }

    async fn search(&self, query: &SearchQuery) -> Result<SearchResults, DomainError> {
        CompositeSearchIndex::search(self, query).await
    }
}

fn project_query_vector(
    vector: &[f64],
    provider_space: &str,
    target_space: &str,
) -> Result<Option<Vector>, DomainError> {
    if provider_space == target_space {
        return Ok(Some(vector.to_vec()));
    }
    let (Ok((model_id, revision, dims)), Ok((target_model, target_revision, target_dims))) =
        (parse_space_id(provider_space), parse_space_id(target_space))
    else {
        return Ok(None);
    };
    if revision.is_empty() || (model_id, revision) != (target_model, target_revision) || target_dims > dims {
        return Ok(None);
    }
    truncate_and_renormalize(vector, target_dims).map(Some)
}

fn effective_query(query: &SearchQuery, parsed: &ParsedSearchQuery) -> SearchQuery {
    SearchQuery {
        text: query.text.clone(),
        result_type: query.result_type.clone(),
        folder_id: query.folder_id.clone(),
        date_from: query.date_from.or(parsed.date_from),
        date_to: query.date_to.or(parsed.date_to),
        limit: query.limit,
        cursor: query.cursor.clone(),
        origin: query.origin.clone(),
        device_id: query.device_id.clone(),
        scope: query.scope.clone(),
    }
}

/// `_asset_conditions(query)`: SQL conditions on `assets` and their bound values, in placeholder order.
fn asset_conditions(query: &SearchQuery) -> (Vec<String>, Vec<SqlValue>) {
    let mut conditions: Vec<String> = vec![
        "assets.deleted_at IS NULL".to_string(),
        in_scope("assets", "assets", &query.scope),
    ];
    let mut values: Vec<SqlValue> = Vec::new();
    let kinds = kind_filter(query.result_type.as_ref());
    if !kinds.is_empty() {
        conditions.push(format!("assets.kind IN ({})", placeholders(kinds.len())));
        values.extend(kinds.iter().map(|kind| SqlValue::Text(kind.as_str().to_string())));
    }
    if let Some(folder_id) = &query.folder_id {
        conditions.push("assets.folder_id = ?".to_string());
        values.push(SqlValue::Text(folder_id.clone()));
    }
    if let Some(date_from) = &query.date_from {
        conditions.push("coalesce(assets.taken_at, assets.created_at) >= ?".to_string());
        values.push(SqlValue::Text(format_timestamp(date_from)));
    }
    if let Some(date_to) = &query.date_to {
        conditions.push("coalesce(assets.taken_at, assets.created_at) <= ?".to_string());
        values.push(SqlValue::Text(format_timestamp(date_to)));
    }
    if let Some(origin) = &query.origin {
        let (condition, origin_values) = origin_condition(origin);
        conditions.push(condition);
        values.extend(origin_values);
    }
    if let Some(device_id) = &query.device_id {
        conditions.push(
            "assets.id IN (SELECT asset_sources.asset_id FROM asset_sources WHERE asset_sources.device_id = ?)"
                .to_string(),
        );
        values.push(SqlValue::Text(device_id.clone()));
    }
    (conditions, values)
}

/// `_asset_select(query)` plus extra joins/conditions, newest first (`coalesce(taken_at, updated_at, created_at)`).
fn asset_select(
    conn: &Connection,
    query: &SearchQuery,
    join: &str,
    extra: &[(&str, Vec<SqlValue>)],
    limit: Option<i64>,
) -> Result<Vec<AssetRow>, DomainError> {
    let (mut conditions, mut values) = asset_conditions(query);
    for (condition, condition_values) in extra {
        conditions.push((*condition).to_string());
        values.extend(condition_values.iter().cloned());
    }
    let mut sql = format!(
        "SELECT {ASSET_COLUMNS} FROM assets {join} WHERE {} \
         ORDER BY coalesce(assets.taken_at, assets.updated_at, assets.created_at) DESC, assets.id DESC",
        conditions.join(" AND ")
    );
    if let Some(limit) = limit {
        sql.push_str(" LIMIT ?");
        values.push(SqlValue::Integer(limit));
    }
    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
    let rows = statement
        .query_map(params_from_iter(values.iter()), |row| asset_from_row(row, 0))
        .map_err(sql_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
}

fn get_asset(conn: &Connection, asset_id: &str) -> Result<Option<AssetRow>, DomainError> {
    conn.query_row(
        &format!("SELECT {ASSET_COLUMNS} FROM assets WHERE assets.id = ?1"),
        params![asset_id],
        |row| asset_from_row(row, 0),
    )
    .optional()
    .map_err(sql_err)
}

fn from_device(conn: &Connection, asset_id: &str, device_id: &str) -> Result<bool, DomainError> {
    let found: Option<String> = conn
        .query_row(
            "SELECT asset_id FROM asset_sources WHERE asset_id = ?1 AND device_id = ?2 LIMIT 1",
            params![asset_id, device_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    Ok(found.is_some())
}

fn named_rows(
    conn: &Connection,
    table: &str,
    name: &str,
    scope: &SpaceScope,
) -> Result<Vec<(String, String)>, DomainError> {
    let condition = in_scope(table, table, scope);
    let mut statement = conn
        .prepare(&format!(
            "SELECT id, {name} FROM {table} WHERE deleted_at IS NULL AND {condition}"
        ))
        .map_err(sql_err)?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(sql_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
}

const TELEGRAM_ORIGINS: [&str; 2] = ["telegram_inbox", "telegram_import"];

fn origin_condition(origin: &SearchOrigin) -> (String, Vec<SqlValue>) {
    match origin {
        SearchOrigin::Peer => ("assets.origin IS NULL".to_string(), Vec::new()),
        SearchOrigin::Telegram => (
            "assets.origin IN (?, ?)".to_string(),
            TELEGRAM_ORIGINS
                .iter()
                .map(|value| SqlValue::Text(value.to_string()))
                .collect(),
        ),
        other => (
            "assets.origin = ?".to_string(),
            vec![SqlValue::Text(other.as_str().to_string())],
        ),
    }
}

fn origin_matches(value: Option<&str>, origin: Option<&SearchOrigin>) -> bool {
    match origin {
        None => true,
        Some(SearchOrigin::Peer) => value.is_none(),
        Some(SearchOrigin::Telegram) => value.is_some_and(|value| TELEGRAM_ORIGINS.contains(&value)),
        Some(other) => value == Some(other.as_str()),
    }
}

fn kind_filter(result_type: Option<&SearchResultType>) -> Vec<AssetKind> {
    match result_type {
        Some(SearchResultType::Photo) => vec![AssetKind::Image],
        Some(SearchResultType::Video) => vec![AssetKind::Video],
        Some(SearchResultType::Document) => vec![AssetKind::Document, AssetKind::Pdf],
        Some(SearchResultType::PdfPage) => vec![AssetKind::Pdf],
        _ => Vec::new(),
    }
}

fn asset_candidate(
    conn: &Connection,
    model: &AssetRow,
    result_type: SearchResultType,
) -> Result<Candidate, DomainError> {
    let mut candidate = Candidate::new(
        model.id.clone(),
        result_type,
        model.filename.clone(),
        model.updated_at,
        model.space_id.clone(),
    );
    candidate.asset_id = Some(model.id.clone());
    candidate.subtitle = Some(asset_subtitle(model));
    candidate.thumbnail_url = thumbnail_url(conn, &model.id)?;
    candidate.processing_state = model.processing_state.parse::<ProcessingState>().ok();
    candidate.folder_id = model.folder_id.clone();
    candidate.mime_type = Some(model.mime_type.clone());
    candidate.origin = model.origin.clone();
    candidate.size_bytes = model.size_bytes;
    candidate.has_taken_at = model.taken_at.is_some();
    candidate.texts.insert("filename", model.filename.clone());
    Ok(candidate)
}

fn asset_result_type(model: &AssetRow, requested_type: Option<&SearchResultType>) -> SearchResultType {
    if let Some(requested) = requested_type {
        if matches!(
            requested,
            SearchResultType::Photo | SearchResultType::Video | SearchResultType::PdfPage | SearchResultType::Asset
        ) {
            return requested.clone();
        }
        if *requested == SearchResultType::Document && model.kind != AssetKind::Pdf.as_str() {
            return SearchResultType::Document;
        }
    }
    if model.kind == AssetKind::Image.as_str() {
        SearchResultType::Photo
    } else if model.kind == AssetKind::Video.as_str() {
        SearchResultType::Video
    } else if model.kind == AssetKind::Pdf.as_str() {
        SearchResultType::PdfPage
    } else if model.kind == AssetKind::Document.as_str() {
        SearchResultType::Document
    } else {
        SearchResultType::Asset
    }
}

fn add_member(
    conn: &Connection,
    candidates: &mut Candidates,
    model: &AssetRow,
    query: &SearchQuery,
    score: f64,
    reason: &'static str,
    text: &str,
) -> Result<(), DomainError> {
    let mut candidate = asset_candidate(conn, model, asset_result_type(model, query.result_type.as_ref()))?;
    candidate.metadata_score = candidate.metadata_score.max(score * 0.6);
    candidate.hybrid_metadata_score = candidate.hybrid_metadata_score.max(score * 0.6);
    candidate.name_score = candidate.name_score.max(score * 0.6);
    candidate.reasons.insert(reason);
    candidate.texts.insert(reason, text.to_string());
    merge_candidate(candidates, candidate);
    Ok(())
}

/// `(metadata score, file-name share, metadata score without the names, reasons)` under the lexical rules
/// (`domain/search_terms.rs`).
fn metadata_match(
    model: &AssetRow,
    parsed: &ParsedSearchQuery,
    lexical: &LexicalQuery,
) -> (f64, f64, f64, BTreeSet<&'static str>) {
    let mut reasons: BTreeSet<&'static str> = BTreeSet::new();
    if lexical.is_empty() {
        return (0.0, 0.0, 0.0, reasons);
    }
    let filename_score = match_score(lexical, &model.filename);
    let metadata_score = match_score(lexical, &metadata_text(model, true));
    let mut other_score = match_score(lexical, &metadata_text(model, false));
    let mut score = filename_score.max(metadata_score);
    if filename_score > 0.0 {
        reasons.insert("filename");
    }
    if metadata_score > 0.0 {
        reasons.insert("metadata");
    }
    if parsed.intent == QueryIntent::Document
        && (model.kind == AssetKind::Document.as_str() || model.kind == AssetKind::Pdf.as_str())
        && score > 0.0
    {
        score = (score + 0.25).min(1.0);
        other_score = (other_score + 0.25).min(1.0);
        reasons.insert("document");
    }
    (score, filename_score, other_score, reasons)
}

/// The reasons of an FTS hit, and whether the query was found in the file's own text (not only its name).
fn matched_sources(
    conn: &Connection,
    model: &AssetRow,
    lexical: &LexicalQuery,
    mut texts: Option<&mut HashMap<&'static str, String>>,
) -> Result<(BTreeSet<&'static str>, bool), DomainError> {
    let mut reasons: BTreeSet<&'static str> = BTreeSet::new();
    if lexical.is_empty() {
        return Ok((reasons, false));
    }
    if match_score(lexical, &model.filename) > 0.0 {
        reasons.insert("filename");
    }
    let rows = asset_text_rows(conn, &model.id)?;
    for (source, text) in preferred_text_rows(&rows) {
        if match_score(lexical, &text) > 0.0 {
            let reason = text_source_reason(&source);
            reasons.insert(reason);
            if matches!(reason, "ocr" | "text") {
                if let Some(texts) = texts.as_deref_mut() {
                    texts.entry(reason).or_insert(text);
                }
            }
        }
    }
    let body = reasons.iter().any(|reason| BODY_REASONS.contains(reason));
    if reasons.is_empty() {
        reasons.insert("text");
    }
    Ok((reasons, body))
}

fn metadata_text(model: &AssetRow, names: bool) -> String {
    let mut parts: Vec<String> = if names {
        vec![
            model.filename.clone(),
            model.original_filename.clone(),
            model.mime_type.clone(),
        ]
    } else {
        vec![model.mime_type.clone()]
    };
    if let Some(exif) = model.exif.as_ref().filter(|value| json_truthy(value)) {
        parts.push(dump_json(exif));
    }
    join_non_empty(&parts)
}

/// SQL prefilter for `metadata_match`: any needle inside a field of `metadata_text`.
fn metadata_conditions(tokens: &[String]) -> (String, Vec<SqlValue>) {
    const COLUMNS: [&str; 4] = [
        "assets.filename",
        "assets.original_filename",
        "assets.mime_type",
        "coalesce(CAST(assets.exif AS VARCHAR), '')",
    ];
    let mut parts: Vec<String> = Vec::new();
    let mut values: Vec<SqlValue> = Vec::new();
    for token in tokens {
        for column in COLUMNS {
            parts.push(format!("lower({column}) LIKE '%' || ? || '%' ESCAPE '/'"));
            values.push(SqlValue::Text(like_contains_escape(token)));
        }
    }
    if parts.is_empty() {
        return (String::new(), values);
    }
    (format!("({})", parts.join(" OR ")), values)
}

fn is_collection(result_type: &SearchResultType) -> bool {
    matches!(result_type, SearchResultType::Folder | SearchResultType::Album)
}

/// The rows whose name matches the query, with their score: the best `limit` of all of them (the newest `limit`
/// when there is no query text). Matching happens here, not in SQL, so an old folder is found like a new one.
fn best_named<T>(rows: Vec<T>, lexical: &LexicalQuery, limit: i64, name: impl Fn(&T) -> &String) -> Vec<(f64, T)> {
    let mut scored: Vec<(f64, T)> = rows
        .into_iter()
        .filter_map(|row| {
            let score = name_match_score(name(&row), lexical);
            (score > 0.0).then_some((score, row))
        })
        .collect();
    // Stable: equal scores keep the newest-first order of `rows`.
    scored.sort_by(|left, right| right.0.total_cmp(&left.0));
    scored.truncate(limit.max(0) as usize);
    scored
}

fn name_match_score(name: &str, lexical: &LexicalQuery) -> f64 {
    if lexical.is_empty() {
        return 0.1;
    }
    match_score(lexical, name)
}

fn asset_subtitle(model: &AssetRow) -> String {
    model.taken_at.unwrap_or(model.created_at).format("%b %Y").to_string()
}

fn page_subtitle(page_number: Option<i64>) -> String {
    match page_number {
        None => "OCR".to_string(),
        Some(page) => format!("Pagina {page}"),
    }
}

fn thumbnail_url(conn: &Connection, asset_id: &str) -> Result<Option<String>, DomainError> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT id FROM thumbnails WHERE asset_id = ?1 LIMIT 1",
            params![asset_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    Ok(exists.map(|_| format!("/api/assets/{asset_id}/thumbnail")))
}

fn merge_candidate(candidates: &mut Candidates, incoming: Candidate) {
    let key = incoming.key();
    let Some(&position) = candidates.index.get(&key) else {
        candidates.index.insert(key, candidates.items.len());
        candidates.items.push(incoming);
        return;
    };
    let existing = &mut candidates.items[position];
    existing.text_score = existing.text_score.max(incoming.text_score);
    existing.fts_score = existing.fts_score.max(incoming.fts_score);
    existing.name_score = existing.name_score.max(incoming.name_score);
    existing.body_matched = existing.body_matched || incoming.body_matched;
    existing.vector_score = existing.vector_score.max(incoming.vector_score);
    existing.metadata_score = existing.metadata_score.max(incoming.metadata_score);
    existing.reasons.extend(incoming.reasons);
    for (reason, text) in incoming.texts {
        existing.texts.entry(reason).or_insert(text);
    }
}

fn normalize_text_scores(candidates: &mut [Candidate]) {
    let highest = candidates
        .iter()
        .map(|candidate| candidate.text_score)
        .fold(0.0_f64, f64::max);
    if highest <= 0.0 {
        return;
    }
    for candidate in candidates.iter_mut() {
        candidate.text_score = (candidate.text_score / highest).min(1.0);
    }
}

fn reason_code(reason: &str) -> Option<MatchReason> {
    Some(match reason {
        "ocr" => MatchReason::OcrText,
        "vector" => MatchReason::Semantic,
        "filename" => MatchReason::Filename,
        "metadata" => MatchReason::Metadata,
        "document" => MatchReason::DocumentType,
        "folder" => MatchReason::FolderName,
        "album" => MatchReason::Album,
        "recent" => MatchReason::Recent,
        "text" => MatchReason::IndexedText,
        _ => return None,
    })
}

const SNIPPET_SOURCES: [&str; 5] = ["ocr", "text", "filename", "folder", "album"];
/// The candidate reasons of text read from the file itself (`asset_text.source` `ocr` and `document`).
const BODY_REASONS: [&str; 2] = ["ocr", "text"];

/// `asset_text.source` -> candidate reason: text read from the file itself is "indexed text", not OCR.
fn text_source_reason(source: &str) -> &'static str {
    if source == OCR_TEXT_SOURCE {
        "ocr"
    } else if source == DOCUMENT_TEXT_SOURCE {
        "text"
    } else {
        "metadata"
    }
}

fn match_reasons(candidate: &Candidate) -> Vec<MatchReason> {
    let mut codes: Vec<MatchReason> = candidate
        .reasons
        .iter()
        .filter_map(|reason| reason_code(reason))
        .collect();
    if candidate.reasons.contains("date") {
        codes.push(if candidate.has_taken_at {
            MatchReason::ExifDate
        } else {
            MatchReason::Date
        });
    }
    MATCH_REASON_ORDER
        .iter()
        .filter(|code| codes.contains(code))
        .cloned()
        .collect()
}

fn snippet(candidate: &Candidate, tokens: &[String]) -> Option<SearchSnippet> {
    for reason in SNIPPET_SOURCES {
        let Some(text) = candidate.texts.get(reason) else {
            continue;
        };
        if candidate.reasons.contains(reason) && !text.is_empty() {
            let source = reason_code(reason)?;
            if let Some(snippet) = build_snippet(text, tokens, source) {
                return Some(snippet);
            }
        }
    }
    None
}

fn origin(value: Option<&str>, candidate: &Candidate) -> Option<SearchOrigin> {
    candidate.asset_id.as_ref()?;
    match value {
        None => Some(SearchOrigin::Peer),
        Some(value) => value.parse::<SearchOrigin>().ok(),
    }
}

/// Rounding half to even at 6 decimals: the exact decimal rounding of the binary value.
fn round6(value: f64) -> f64 {
    format!("{value:.6}").parse::<f64>().unwrap_or(value)
}

fn hit(candidate: &Candidate, tokens: &[String], folder_names: &HashMap<String, String>) -> SearchHit {
    SearchHit {
        id: candidate.id.clone(),
        space_id: candidate.space_id.clone(),
        type_: candidate.type_.clone(),
        asset_id: candidate.asset_id.clone(),
        title: candidate.title.clone(),
        subtitle: candidate.subtitle.clone(),
        thumbnail_url: candidate.thumbnail_url.clone(),
        score: round6(candidate.final_score),
        reason: reason(&candidate.reasons),
        processing_state: candidate.processing_state.clone(),
        match_reasons: match_reasons(candidate),
        snippet: snippet(candidate, tokens),
        folder_id: candidate.folder_id.clone(),
        folder_name: candidate
            .folder_id
            .as_ref()
            .and_then(|folder_id| folder_names.get(folder_id).cloned()),
        mime_type: candidate.mime_type.clone(),
        origin: origin(candidate.origin.as_deref(), candidate),
        size_bytes: candidate.size_bytes,
        updated_at: Some(candidate.updated_at),
    }
}

fn reason(reasons: &BTreeSet<&'static str>) -> String {
    const LABELS: [(&str, &str); 10] = [
        ("ocr", "OCR"),
        ("vector", "busqueda semantica"),
        ("filename", "nombre de archivo"),
        ("metadata", "metadata"),
        ("document", "tipo de documento"),
        ("date", "fecha"),
        ("folder", "nombre de carpeta"),
        ("album", "album"),
        ("recent", "actividad reciente"),
        ("text", "texto indexado"),
    ];
    let selected: Vec<&str> = LABELS
        .iter()
        .filter(|(key, _)| reasons.contains(key))
        .map(|(_, label)| *label)
        .collect();
    if selected.is_empty() {
        return "Coincidio con la busqueda".to_string();
    }
    format!(
        "Coincidio por {}",
        selected.iter().take(3).copied().collect::<Vec<_>>().join(" y ")
    )
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

#[cfg(test)]
#[path = "composite_spaces_tests.rs"]
mod spaces_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::sqlite_fts::tests::{
        TestAsset, add_asset, clock, metadata_text_of, now, query, test_asset, test_db,
    };
    use crate::search::sqlite_vec::SQLiteVecSearchIndexOptions;
    use crate::search::sqlite_vec::tests::seeded_unit;
    use chrono::TimeZone;

    struct Fixture {
        _dir: tempfile::TempDir,
        db: Database,
        fts: Arc<SQLiteFTSSearchIndex>,
        search: CompositeSearchIndex,
    }

    fn fixture() -> Fixture {
        let (dir, db) = test_db();
        let fts = Arc::new(SQLiteFTSSearchIndex::new(db.clone(), clock()));
        let search = CompositeSearchIndex::new(db.clone(), clock(), fts.clone(), None, None);
        Fixture {
            _dir: dir,
            db,
            fts,
            search,
        }
    }

    fn add_and_index(fixture: &Fixture, asset: &TestAsset) {
        add_asset(&fixture.db, asset);
        fixture
            .fts
            .index_metadata_text(&asset.id, &metadata_text_of(asset))
            .unwrap();
    }

    fn add_folder(db: &Database, id: &str, name: &str) {
        let stamp = format_timestamp(&Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap());
        session(db, |conn| {
            conn.execute(
                "INSERT INTO folders (id, name, parent_id, created_at, updated_at) VALUES (?1, ?2, NULL, ?3, ?3)",
                params![id, name, stamp],
            )
            .map_err(sql_err)?;
            Ok(())
        })
        .unwrap();
    }

    fn add_album(db: &Database, id: &str, title: &str, asset_ids: &[&str]) {
        let stamp = format_timestamp(&Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap());
        session(db, |conn| {
            conn.execute(
                "INSERT INTO albums (id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
                params![id, title, stamp],
            )
            .map_err(sql_err)?;
            for asset_id in asset_ids {
                conn.execute(
                    "INSERT INTO album_assets (album_id, asset_id, created_at) VALUES (?1, ?2, ?3)",
                    params![id, asset_id, stamp],
                )
                .map_err(sql_err)?;
            }
            Ok(())
        })
        .unwrap();
    }

    fn ocr(id: &str, asset_id: &str, text: &str) -> OCRBlock {
        OCRBlock {
            id: id.to_string(),
            asset_id: asset_id.to_string(),
            text: text.to_string(),
            page_number: None,
            confidence: None,
        }
    }

    #[tokio::test]
    async fn filename_only_search_works_with_embeddings_disabled() {
        let fixture = fixture();
        let asset = test_asset("asset_receipt", "receipt-2026.pdf");
        add_and_index(&fixture, &asset);

        let results = fixture.search.search(&query("receipt")).await.unwrap();

        assert_eq!(
            results
                .items
                .iter()
                .map(|item| item.asset_id.clone())
                .collect::<Vec<_>>(),
            vec![Some(asset.id)]
        );
        assert!(!results.items[0].reason.is_empty());
        assert!(results.items[0].processing_state.is_some());
    }

    #[tokio::test]
    async fn ocr_search_returns_explanation() {
        let fixture = fixture();
        let asset = test_asset("asset_ocr", "scan.pdf");
        add_and_index(&fixture, &asset);
        fixture
            .search
            .index_ocr(&ocr("ocr_1", &asset.id, "Total cafe con leche"))
            .await
            .unwrap();

        let results = fixture.search.search(&query("cafe")).await.unwrap();

        assert!(!results.items.is_empty());
        assert_eq!(results.items[0].asset_id.as_deref(), Some(asset.id.as_str()));
        assert!(results.items[0].reason.contains("OCR"));
    }

    struct LegacyQueryProvider {
        dimensions: i64,
    }

    #[async_trait]
    impl LegacyQueryEmbeddingProviderPort for LegacyQueryProvider {
        async fn is_enabled(&self) -> Result<bool, DomainError> {
            Ok(true)
        }

        async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
            let record = EmbeddingRecord {
                id: format!("emb_{asset_id}"),
                asset_id: asset_id.to_string(),
                provider: "mock".to_string(),
                vector_ref: "mock:text".to_string(),
                dimensions: self.dimensions,
            };
            Ok((record, seeded_unit(text, self.dimensions as usize)))
        }
    }

    #[tokio::test]
    async fn vector_search_uses_a_legacy_provider_when_available() {
        let (_dir, db) = test_db();
        let provider = Arc::new(LegacyQueryProvider { dimensions: 3 });
        let vector = Arc::new(
            SQLiteVecSearchIndex::new(
                db.clone(),
                clock(),
                SQLiteVecSearchIndexOptions {
                    dimensions: Some(3),
                    prefer_sqlite_vec: false,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let search = CompositeSearchIndex::new(
            db.clone(),
            clock(),
            Arc::new(SQLiteFTSSearchIndex::new(db.clone(), clock())),
            Some(vector.clone()),
            Some(QueryEmbeddingProvider::Legacy(provider.clone())),
        );
        let asset = test_asset("asset_scene", "vacation.jpg");
        let (_, query_vector) = provider.embed_text("query", "playa atardecer").await.unwrap();
        let record = EmbeddingRecord {
            id: "emb_scene".to_string(),
            asset_id: asset.id.clone(),
            provider: "mock".to_string(),
            vector_ref: "mock:scene".to_string(),
            dimensions: 3,
        };

        add_asset(&db, &asset);
        search.index_embedding(&record).await.unwrap();
        // No space named: the record's legacy space (`legacy:mock/3`), which is also the query's.
        vector
            .index_embedding_vector(&record, &query_vector, None)
            .await
            .unwrap();

        let results = search.search(&query("playa atardecer")).await.unwrap();

        assert_eq!(
            results
                .items
                .iter()
                .map(|item| item.asset_id.clone())
                .collect::<Vec<_>>(),
            vec![Some(asset.id)]
        );
        assert!(results.items[0].reason.contains("busqueda semantica"));
    }

    #[tokio::test]
    async fn date_type_folder_filters_and_facets() {
        let fixture = fixture();
        add_folder(&fixture.db, "folder_docs", "Documentos");
        let march = Utc.with_ymd_and_hms(2026, 3, 15, 0, 0, 0).unwrap();
        let mut matching = test_asset("asset_photo", "playa.jpg");
        let mut filtered_out = test_asset("asset_pdf", "playa.pdf");
        for asset in [&mut matching, &mut filtered_out] {
            asset.folder_id = Some("folder_docs".to_string());
            asset.taken_at = Some(march);
            asset.created_at = march;
            asset.updated_at = march;
        }
        add_and_index(&fixture, &matching);
        add_and_index(&fixture, &filtered_out);

        let mut photo_query = query("playa marzo 2026");
        photo_query.result_type = Some(SearchResultType::Photo);
        photo_query.folder_id = Some("folder_docs".to_string());
        let results = fixture.search.search(&photo_query).await.unwrap();

        assert_eq!(
            results
                .items
                .iter()
                .map(|item| item.asset_id.clone())
                .collect::<Vec<_>>(),
            vec![Some(matching.id)]
        );
        assert_eq!(results.facets.len(), 1);
        assert_eq!(results.facets[0].type_, SearchResultType::Photo);
        assert_eq!(results.facets[0].count, 1);
    }

    #[tokio::test]
    async fn folder_results_are_first_class() {
        let fixture = fixture();
        add_folder(&fixture.db, "folder_work", "Trabajo");

        let mut folder_query = query("Trabajo");
        folder_query.result_type = Some(SearchResultType::Folder);
        let results = fixture.search.search(&folder_query).await.unwrap();

        assert_eq!(results.items[0].id, "folder_work");
        assert_eq!(results.items[0].type_, SearchResultType::Folder);
        assert!(!results.items[0].reason.is_empty());
    }

    /// A folder older than the candidate window is still found by its name, and it tops the files inside it.
    #[tokio::test]
    async fn folder_named_like_the_query_is_found_among_many_and_ranks_first() {
        let fixture = fixture();
        add_folder(&fixture.db, "folder_course", "Introducción a la contabilidad");
        let later = format_timestamp(&Utc.with_ymd_and_hms(2026, 2, 1, 0, 0, 0).unwrap());
        session(&fixture.db, |conn| {
            for index in 0..260 {
                conn.execute(
                    "INSERT INTO folders (id, name, parent_id, created_at, updated_at) VALUES (?1, ?2, NULL, ?3, ?3)",
                    params![format!("folder_other_{index:03}"), format!("Apuntes {index}"), later],
                )
                .map_err(sql_err)?;
            }
            Ok(())
        })
        .unwrap();
        for index in 0..3 {
            let mut lesson = test_asset(&format!("asset_tema_{index}"), &format!("tema{index}.pdf"));
            lesson.folder_id = Some("folder_course".to_string());
            add_and_index(&fixture, &lesson);
            fixture
                .search
                .index_ocr(&ocr(
                    &format!("ocr_tema_{index}"),
                    &lesson.id,
                    "Introducción a la contabilidad: el patrimonio y las cuentas",
                ))
                .await
                .unwrap();
        }

        let results = fixture
            .search
            .search(&query("introducción a la contabilidad"))
            .await
            .unwrap();
        assert_eq!(results.items[0].id, "folder_course");
        assert_eq!(results.items[0].type_, SearchResultType::Folder);
        assert!(results.items[0].updated_at.is_some());
        assert_eq!(results.items[0].size_bytes, None);
        let lesson = results
            .items
            .iter()
            .find(|item| item.asset_id.as_deref() == Some("asset_tema_0") && item.type_ == SearchResultType::PdfPage)
            .unwrap();
        assert!(lesson.size_bytes.is_some());
        assert!(lesson.updated_at.is_some());
        assert!(results.items[0].score > lesson.score);
    }

    #[tokio::test]
    async fn hits_carry_reason_codes_snippet_folder_mime_and_origin() {
        let fixture = fixture();
        add_folder(&fixture.db, "folder_tax", "Impuestos");
        let mut scan = test_asset("asset_scan", "scan.pdf");
        scan.folder_id = Some("folder_tax".to_string());
        let mut inbox = test_asset("asset_inbox", "otro.pdf");
        inbox.origin = Some("telegram_inbox");
        let mut photo = test_asset("asset_beach", "IMG_1.jpg");
        photo.origin = None;
        for asset in [&scan, &inbox, &photo] {
            add_and_index(&fixture, asset);
        }
        fixture
            .search
            .index_ocr(&ocr(
                "ocr_1",
                &scan.id,
                "Factura número 42. Total a pagar: 99 € por el café de la mañana",
            ))
            .await
            .unwrap();
        fixture
            .search
            .index_ocr(&ocr("ocr_2", &inbox.id, "Otro café"))
            .await
            .unwrap();
        add_album(&fixture.db, "album_sea", "Playa", &[&photo.id]);

        let results = fixture.search.search(&query("café")).await.unwrap();
        let scan_hit = results
            .items
            .iter()
            .find(|item| item.asset_id.as_deref() == Some(scan.id.as_str()) && item.type_ != SearchResultType::OcrBlock)
            .unwrap();
        assert_eq!(scan_hit.match_reasons[0], MatchReason::OcrText);
        let snippet = scan_hit.snippet.as_ref().unwrap();
        assert_eq!(snippet.source, MatchReason::OcrText);
        let (start, end) = snippet.highlights[0];
        let utf16: Vec<u16> = snippet.text.encode_utf16().collect();
        let highlighted = String::from_utf16(&utf16[start as usize..end as usize]).unwrap();
        assert_eq!(highlighted.to_lowercase(), "café");
        assert_eq!(scan_hit.folder_id.as_deref(), Some("folder_tax"));
        assert_eq!(scan_hit.folder_name.as_deref(), Some("Impuestos"));
        assert_eq!(scan_hit.mime_type.as_deref(), Some("application/pdf"));
        assert_eq!(scan_hit.origin, Some(SearchOrigin::Device));

        let mut device_query = query("café");
        device_query.origin = Some(SearchOrigin::Device);
        let only_device = fixture.search.search(&device_query).await.unwrap();
        let ids: HashSet<String> = only_device
            .items
            .iter()
            .filter_map(|item| item.asset_id.clone())
            .collect();
        assert_eq!(ids, HashSet::from([scan.id.clone()]));
        let mut telegram_query = query("café");
        telegram_query.origin = Some(SearchOrigin::Telegram);
        let only_telegram = fixture.search.search(&telegram_query).await.unwrap();
        let ids: HashSet<String> = only_telegram
            .items
            .iter()
            .filter_map(|item| item.asset_id.clone())
            .collect();
        assert_eq!(ids, HashSet::from([inbox.id.clone()]));

        let in_folder = fixture.search.search(&query("impuestos")).await.unwrap();
        let folder_hit = in_folder
            .items
            .iter()
            .find(|item| item.type_ == SearchResultType::Folder)
            .unwrap();
        assert_eq!(folder_hit.match_reasons, vec![MatchReason::FolderName]);
        assert_eq!(folder_hit.origin, None);
        let member = in_folder
            .items
            .iter()
            .find(|item| item.asset_id.as_deref() == Some(scan.id.as_str()))
            .unwrap();
        assert!(member.match_reasons.contains(&MatchReason::FolderName));
        let member_snippet = member.snippet.as_ref().unwrap();
        assert_eq!(member_snippet.text, "Impuestos");
        assert_eq!(member_snippet.highlights.len(), 1);
        assert_eq!((member_snippet.highlights[0].0, member_snippet.highlights[0].1), (0, 9));

        let in_album = fixture.search.search(&query("playa")).await.unwrap();
        let beach = in_album
            .items
            .iter()
            .find(|item| item.asset_id.as_deref() == Some(photo.id.as_str()))
            .unwrap();
        assert!(beach.match_reasons.contains(&MatchReason::Album));
        assert_eq!(beach.origin, Some(SearchOrigin::Peer));
        let mut peer_query = query("playa");
        peer_query.origin = Some(SearchOrigin::Peer);
        let peers = fixture.search.search(&peer_query).await.unwrap();
        // The album itself is left out.
        assert_eq!(
            peers.items.iter().map(|item| item.asset_id.clone()).collect::<Vec<_>>(),
            vec![Some(photo.id)]
        );
    }

    #[tokio::test]
    async fn filename_match_finds_an_asset_older_than_the_candidate_window() {
        // An image with no indexed text (OCR off) is found by name even when many newer assets exist.
        let fixture = fixture();
        let mut old = test_asset("asset_old", "endesa-recibo-abril.png");
        let past = Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).unwrap();
        old.created_at = past;
        old.updated_at = past;
        add_asset(&fixture.db, &old);
        for index in 0..60 {
            add_asset(
                &fixture.db,
                &test_asset(&format!("asset_new_{index:02}"), &format!("photo-{index:02}.jpg")),
            );
        }

        let mut limited = query("endesa");
        limited.limit = 6;
        let results = fixture.search.search(&limited).await.unwrap();

        assert_eq!(
            results
                .items
                .iter()
                .map(|item| item.asset_id.clone())
                .collect::<Vec<_>>(),
            vec![Some(old.id)]
        );
        assert!(results.items[0].match_reasons.contains(&MatchReason::Filename));
    }

    #[tokio::test]
    async fn recent_assets_fill_an_empty_query_and_paginate() {
        let fixture = fixture();
        for index in 0..3 {
            add_asset(
                &fixture.db,
                &test_asset(&format!("asset_{index}"), &format!("nota-{index}.txt")),
            );
        }
        let mut first = query("");
        first.limit = 2;
        let page_one = fixture.search.search(&first).await.unwrap();
        assert_eq!(page_one.items.len(), 2);
        assert_eq!(page_one.next_cursor.as_deref(), Some("2"));
        assert!(
            page_one
                .items
                .iter()
                .all(|item| item.match_reasons == vec![MatchReason::Recent])
        );
        assert!(
            page_one
                .items
                .iter()
                .all(|item| item.reason == "Coincidio por actividad reciente")
        );
        assert_eq!(
            page_one.items[0].subtitle.as_deref(),
            Some(now().format("%b %Y").to_string().as_str())
        );
        let mut second = first.clone();
        second.cursor = page_one.next_cursor.clone();
        let page_two = fixture.search.search(&second).await.unwrap();
        assert_eq!(page_two.items.len(), 1);
        assert_eq!(page_two.next_cursor, None);
    }

    #[tokio::test]
    async fn every_kind_of_hit_stays_in_its_space() {
        let fixture = fixture();
        for space in ["personal", "spc_a", "spc_b"] {
            let id = |name: &str| format!("{name}_{space}");
            add_folder(&fixture.db, &id("folder"), "Playa carpeta");
            add_and_index(&fixture, &test_asset(&id("name"), "playa.pdf"));
            let mut inside = test_asset(&id("inside"), "sin-nombre.pdf");
            inside.folder_id = Some(id("folder"));
            add_and_index(&fixture, &inside);
            add_and_index(&fixture, &test_asset(&id("scan"), "escaneo.jpg"));
            fixture
                .search
                .index_ocr(&ocr(&id("block"), &id("scan"), "vista de la playa"))
                .await
                .unwrap();
            add_album(&fixture.db, &id("album"), "Playa album", &[&id("scan")]);
            fixture
                .db
                .with_conn(|conn| {
                    for table in ["folders", "assets", "albums"] {
                        conn.execute(
                            &format!("UPDATE {table} SET space_id = ?1 WHERE id LIKE '%\\_' || ?1 ESCAPE '\\'"),
                            [space],
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
        }
        let found = |scope: SpaceScope, text: &'static str| {
            let search = &fixture.search;
            async move {
                let query = SearchQuery {
                    scope,
                    ..SearchQuery::new(text)
                };
                let hits = search.search(&query).await.unwrap().items;
                let mut ids: Vec<(String, String)> = hits.into_iter().map(|hit| (hit.id, hit.space_id)).collect();
                ids.sort();
                ids
            }
        };
        let of = |space: &str| -> Vec<(String, String)> {
            ["album", "block", "folder", "inside", "name", "scan"]
                .iter()
                .map(|name| (format!("{name}_{space}"), space.to_string()))
                .collect()
        };
        for space in ["personal", "spc_a", "spc_b"] {
            assert_eq!(found(SpaceScope::one(space), "playa").await, of(space));
            // No text: the newest files.
            assert_eq!(found(SpaceScope::one(space), "").await.len(), 3);
        }
        let all = SpaceScope::all(["spc_a".to_string(), "spc_b".to_string()]);
        let mut expected: Vec<_> = ["personal", "spc_a", "spc_b"]
            .iter()
            .flat_map(|space| of(space))
            .collect();
        expected.sort();
        assert_eq!(found(all, "playa").await, expected);
    }

    #[test]
    fn helpers_follow_their_rules() {
        assert_eq!(round6(0.1234565), 0.123456);
        assert_eq!(round6(1.0), 1.0);
        let mut reasons = BTreeSet::new();
        assert_eq!(reason(&reasons), "Coincidio con la busqueda");
        reasons.extend(["text", "ocr", "filename", "folder"]);
        assert_eq!(
            reason(&reasons),
            "Coincidio por OCR y nombre de archivo y nombre de carpeta"
        );
        assert_eq!(page_subtitle(Some(3)), "Pagina 3");
        assert_eq!(page_subtitle(None), "OCR");
        let (condition, values) = metadata_conditions(&["a_b".to_string()]);
        assert_eq!(values.len(), 4);
        assert!(condition.starts_with("(lower(assets.filename) LIKE"));
        assert!(origin_matches(Some("telegram_import"), Some(&SearchOrigin::Telegram)));
        assert!(!origin_matches(Some("device"), Some(&SearchOrigin::Peer)));
        assert!(origin_matches(None, Some(&SearchOrigin::Peer)));
    }

    #[test]
    fn query_vectors_project_only_within_the_same_model_revision() {
        let revision = "b".repeat(40);
        let wide = format!("model-a@{revision}/4");
        let narrow = format!("model-a@{revision}/2");
        let other = format!("model-b@{revision}/2");
        let vector = vec![3.0, 4.0, 0.0, 0.0];
        assert_eq!(
            project_query_vector(&vector, &wide, &wide).unwrap(),
            Some(vector.clone())
        );
        let projected = project_query_vector(&vector, &wide, &narrow).unwrap().unwrap();
        assert!((projected[0] - 0.6).abs() < 1e-12 && (projected[1] - 0.8).abs() < 1e-12);
        assert_eq!(project_query_vector(&vector, &wide, &other).unwrap(), None);
        assert_eq!(project_query_vector(&vector, &narrow, &wide).unwrap(), None);
        assert_eq!(
            project_query_vector(&vector, "legacy:mock/4", "legacy:mock/2").unwrap(),
            None
        );
    }
}

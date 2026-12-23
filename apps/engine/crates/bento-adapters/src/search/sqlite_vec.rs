//! Vector index over embedding spaces (`docs/api/smart-search-contract.md` §Embedding spaces).
//!
//! Storage:
//! - `asset_embedding_chunks(space_id, asset_id, chunk_no, page, vector, created_at)` holds every vector (float32,
//!   little endian). It is the source of truth in both modes.
//! - `asset_embeddings` keeps one metadata row per (space, asset).
//! - With the sqlite-vec extension, each searchable space also has a `vec0` table `asset_embedding_vec_<hash8>`
//!   (created here, at runtime, because the dimension is part of the DDL). `asset_embedding_vec_rows` maps its
//!   rowids to chunks; `AUTOINCREMENT` keeps rowids from ever being reused. The table mirrors the chunks of its
//!   space and is rebuilt from them whenever the two disagree.
//! - `embedding_spaces` registers managed spaces (`building | active | retired`); at most one is active.
//!
//! Search always runs inside exactly one space, and an asset's score is the best score among its chunks. Without the
//! extension (a failed registration, `prefer_sqlite_vec = false`) the same top-k comes from an exact scan of the
//! chunk rows.
//!
//! The extension is the `sqlite-vec` crate, statically linked against rusqlite's bundled SQLite (`SQLITE_CORE`) and
//! registered by `db::engine::register_sqlite_vec` before connections open.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use parking_lot::Mutex;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::Value;
use sha2::{Digest, Sha256};

use bento_domain::errors::DomainError;
use bento_domain::indexing::EmbeddingRecord;
use bento_domain::smart_search::{
    EmbeddingSpace, EmbeddingSpaceState, LEGACY_SPACE_PREFIX, MAX_CHUNKS_PER_ASSET, best_chunk_scores, legacy_space_id,
    parse_space_id,
};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceScope};
use bento_ports::repositories::ClockPort;

use super::{dump_json, format_timestamp, session, sql_err, value_error};
use crate::db::engine::Database;
use crate::repositories::space_filter::in_scope;

const LOGGER: &str = "bento.search.vectors";

/// `Vector = tuple[float, ...]` (the domain alias, `Vec<f64>`).
pub use bento_domain::smart_search::Vector;

pub const CHUNKS_TABLE: &str = "asset_embedding_chunks";
pub const ROWS_TABLE: &str = "asset_embedding_vec_rows";
pub const SPACES_TABLE: &str = "embedding_spaces";
pub const VEC_TABLE_PREFIX: &str = "asset_embedding_vec_";
pub const UNKNOWN_PEER_PROVIDER_PREFIX: &str = "unknown.";
pub const MAX_SEARCH_LIMIT: i64 = 100;
/// sqlite-vec's default upper bound for `k`.
const KNN_MAX: i64 = 4096;
const LEGACY_FALLBACK_TABLE: &str = "asset_embedding_vectors_fallback";
const LEGACY_MAP_TABLE: &str = "asset_embedding_vector_map";
const LEGACY_VEC_TABLE: &str = "asset_embedding_vec";

/// `application.indexing.embedding.ChunkVector`, structurally (adapters do not import application DTOs).
pub trait ChunkVectorLike {
    fn chunk_no(&self) -> i64;
    fn page(&self) -> Option<i64>;
    fn vector(&self) -> &[f64];
}

#[derive(Debug, Clone, PartialEq)]
pub struct VectorSearchHit {
    pub asset_id: String,
    pub embedding_id: String,
    pub provider: String,
    pub distance: f64,
    pub score: f64,
    pub space_id: String,
    pub chunk_no: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StoredChunk {
    pub chunk_no: i64,
    pub page: Option<i64>,
    pub vector: Vec<u8>,
}

/// One asset's vectors in one space, as stored (raw float32 blobs).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StoredEmbedding {
    pub space_id: String,
    pub asset_id: String,
    pub provider: String,
    pub dimensions: i64,
    pub chunks: Vec<StoredChunk>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpaceRecord {
    pub id: String,
    pub state: EmbeddingSpaceState,
    pub dims: i64,
}

pub fn vec_table_name(space_id: &str) -> String {
    let digest = hex::encode(Sha256::digest(space_id.as_bytes()).as_slice());
    format!("{VEC_TABLE_PREFIX}{}", &digest[..8])
}

/// Where vectors from peers that send no (or a malformed) `space` are kept: never searched.
pub fn unknown_peer_space_id(provider: &str, dims: i64) -> String {
    let provider = if provider.is_empty() { "unknown" } else { provider };
    legacy_space_id(&format!("{UNKNOWN_PEER_PROVIDER_PREFIX}{provider}"), dims)
}

pub fn is_unknown_peer_space(space_id: &str) -> bool {
    space_id.starts_with(&format!("{LEGACY_SPACE_PREFIX}{UNKNOWN_PEER_PROVIDER_PREFIX}"))
}

pub fn space_dims(space_id: &str) -> Result<i64, DomainError> {
    Ok(parse_space_id(space_id)?.2)
}

/// Keyword arguments of `SQLiteVecSearchIndex(...)`.
#[derive(Debug, Clone, PartialEq)]
pub struct SQLiteVecSearchIndexOptions {
    /// Kept for older callers only.
    pub dimensions: Option<i64>,
    /// The default space for writes and searches that name none.
    pub space_id: Option<String>,
    pub allow_fallback: bool,
    pub prefer_sqlite_vec: bool,
}

impl Default for SQLiteVecSearchIndexOptions {
    fn default() -> Self {
        Self {
            dimensions: None,
            space_id: None,
            allow_fallback: true,
            prefer_sqlite_vec: true,
        }
    }
}

#[derive(Debug, Default)]
struct VecState {
    initialized: bool,
    using_sqlite_vec: bool,
    verified_spaces: HashSet<String>,
}

/// Space-aware vector index. Also the `embedding_spaces` registry, so the blue/green flip is one transaction.
///
/// `space_id` is the default space for writes and searches that name none; without it, writes go to the
/// record's legacy space (`legacy:<provider>/<dims>`). `dimensions` is kept for older callers only.
pub struct SQLiteVecSearchIndex {
    db: Database,
    clock: Arc<dyn ClockPort>,
    dimensions: Option<i64>,
    space_id: Option<String>,
    allow_fallback: bool,
    prefer_sqlite_vec: bool,
    state: Mutex<VecState>,
}

impl SQLiteVecSearchIndex {
    pub fn new(
        db: Database,
        clock: Arc<dyn ClockPort>,
        options: SQLiteVecSearchIndexOptions,
    ) -> Result<Self, DomainError> {
        if options.dimensions.is_some_and(|dims| dims < 1) {
            return Err(value_error("dimensions must be positive"));
        }
        if let Some(space_id) = &options.space_id {
            parse_space_id(space_id)?;
        }
        Ok(Self {
            db,
            clock,
            dimensions: options.dimensions,
            space_id: options.space_id,
            allow_fallback: options.allow_fallback,
            prefer_sqlite_vec: options.prefer_sqlite_vec,
            state: Mutex::new(VecState::default()),
        })
    }

    pub fn using_sqlite_vec(&self) -> bool {
        self.state.lock().using_sqlite_vec
    }

    pub async fn initialize(&self) -> Result<(), DomainError> {
        self.initialize_sync()
    }

    fn initialize_sync(&self) -> Result<(), DomainError> {
        let mut state = self.state.lock();
        if state.initialized {
            return Ok(());
        }
        let prefer = self.prefer_sqlite_vec;
        let allow_fallback = self.allow_fallback;
        let using = session(&self.db, |conn| {
            let using = prefer && load_sqlite_vec(conn);
            if !using && !allow_fallback {
                return Err(DomainError {
                    code: "internal_error".to_string(),
                    message: "sqlite-vec extension is unavailable".to_string(),
                    details: Default::default(),
                });
            }
            create_rows_table(conn)?;
            import_legacy_vectors(conn)?;
            Ok(using)
        })?;
        state.using_sqlite_vec = using;
        drop_legacy_vec_table(&self.db);
        state.initialized = true;
        Ok(())
    }

    // Writes

    /// Metadata only (no vector): the asset has an embedding row in the space.
    pub async fn index_embedding(&self, record: &EmbeddingRecord, space_id: Option<&str>) -> Result<(), DomainError> {
        self.initialize_sync()?;
        let space = self.write_space(record, space_id)?;
        let now = format_timestamp(&self.clock.now());
        session(&self.db, |conn| persist_metadata(conn, &space, record, &now))
    }

    /// One vector for the asset (a single chunk), replacing its earlier vectors in that space.
    pub async fn index_embedding_vector(
        &self,
        record: &EmbeddingRecord,
        vector: &[f64],
        space_id: Option<&str>,
    ) -> Result<(), DomainError> {
        self.index_chunks(record, &[vector.to_vec()], space_id, None, true)
            .await
    }

    /// Replace the asset's chunk vectors in a space (at most `MAX_CHUNKS_PER_ASSET`, first chunks first).
    ///
    /// `searchable = false` stores the vectors without building a search table for the space (peer vectors from
    /// another space); an existing table still mirrors them so it never goes stale.
    pub async fn index_chunks(
        &self,
        record: &EmbeddingRecord,
        vectors: &[Vector],
        space_id: Option<&str>,
        pages: Option<&[Option<i64>]>,
        searchable: bool,
    ) -> Result<(), DomainError> {
        let space = self.write_space(record, space_id)?;
        let dims = space_dims(&space)?;
        if record.dimensions != dims {
            return Err(value_error("record dimensions do not match the embedding space"));
        }
        let kept: Vec<&Vector> = vectors.iter().take(MAX_CHUNKS_PER_ASSET as usize).collect();
        for vector in &kept {
            validate_vector(vector, dims)?;
        }
        let chunk_pages: Vec<Option<i64>> = pages
            .map(|pages| pages.iter().take(kept.len()).copied().collect())
            .unwrap_or_default();
        self.initialize_sync()?;
        let now = format_timestamp(&self.clock.now());
        let mut state = self.state.lock();
        let using = state.using_sqlite_vec;
        session(&self.db, |conn| {
            let vec_ready = vec_table_for_write(conn, &space, searchable, using, &mut state.verified_spaces)?;
            persist_metadata(conn, &space, record, &now)?;
            delete_asset_chunks(conn, &space, &record.asset_id, vec_ready)?;
            if kept.is_empty() {
                return Ok(());
            }
            let mut rows: Vec<(i64, Vec<u8>)> = Vec::with_capacity(kept.len());
            for (chunk_no, vector) in kept.iter().enumerate() {
                let packed = pack_vector(vector);
                let page = chunk_pages.get(chunk_no).copied().flatten();
                conn.execute(
                    &format!(
                        "INSERT INTO {CHUNKS_TABLE} (space_id, asset_id, chunk_no, page, vector, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
                    ),
                    params![space, record.asset_id, chunk_no as i64, page, packed, now],
                )
                .map_err(sql_err)?;
                rows.push((chunk_no as i64, packed));
            }
            if vec_ready {
                insert_vec_rows(conn, &space, &record.asset_id, &rows)?;
            }
            Ok(())
        })
    }

    /// `ChunkVectorIndexPort`: the asset's chunks in `space_id`, in
    /// `chunk_no` order, replacing its earlier ones there. Chunk numbers are stored densely from 0.
    pub async fn index_chunk_vectors<C: ChunkVectorLike + Sync>(
        &self,
        space_id: &str,
        record: &EmbeddingRecord,
        chunks: &[C],
    ) -> Result<(), DomainError> {
        let mut ordered: Vec<&C> = chunks.iter().collect();
        ordered.sort_by_key(|chunk| chunk.chunk_no());
        let vectors: Vec<Vector> = ordered.iter().map(|chunk| chunk.vector().to_vec()).collect();
        let pages: Vec<Option<i64>> = ordered.iter().map(|chunk| chunk.page()).collect();
        self.index_chunks(record, &vectors, Some(space_id), Some(&pages[..]), true)
            .await
    }

    /// Remove the asset's vectors from one space, or from every space.
    pub async fn remove_asset(&self, asset_id: &str, space_id: Option<&str>) -> Result<(), DomainError> {
        self.initialize_sync()?;
        session(&self.db, |conn| {
            let spaces = match space_id {
                Some(space) => vec![space.to_string()],
                None => asset_spaces(conn, asset_id)?,
            };
            for space in &spaces {
                let vec_ready = vec_table_exists(conn, space)? && load_sqlite_vec(conn);
                delete_asset_chunks(conn, space, asset_id, vec_ready)?;
                conn.execute(
                    "DELETE FROM asset_embeddings WHERE space_id = ?1 AND asset_id = ?2",
                    params![space, asset_id],
                )
                .map_err(sql_err)?;
            }
            if space_id.is_none() {
                conn.execute("DELETE FROM asset_embeddings WHERE asset_id = ?1", params![asset_id])
                    .map_err(sql_err)?;
                conn.execute(
                    &format!("DELETE FROM {ROWS_TABLE} WHERE asset_id = ?1"),
                    params![asset_id],
                )
                .map_err(sql_err)?;
            }
            Ok(())
        })
    }

    /// Delete every vector, metadata row and the search table of a space.
    pub async fn drop_space(&self, space_id: &str) -> Result<(), DomainError> {
        self.initialize_sync()?;
        session(&self.db, |conn| drop_space_rows(conn, space_id))?;
        self.state.lock().verified_spaces.remove(space_id);
        Ok(())
    }

    /// Smart search was removed or cancelled: drop the space's vectors and search table and mark it
    /// `retired`, so search falls back to text and a later activation starts it again as `building`.
    pub async fn retire_space(&self, space_id: &str) -> Result<(), DomainError> {
        self.initialize_sync()?;
        session(&self.db, |conn| {
            drop_space_rows(conn, space_id)?;
            conn.execute(
                &format!("UPDATE {SPACES_TABLE} SET state = ?1 WHERE id = ?2"),
                params![EmbeddingSpaceState::Retired.as_str(), space_id],
            )
            .map_err(sql_err)?;
            Ok(())
        })?;
        self.state.lock().verified_spaces.remove(space_id);
        Ok(())
    }

    /// The managed spaces in `embedding_spaces` (`building` and `active`, plus `retired` when asked).
    pub async fn registered_space_ids(&self, include_retired: bool) -> Result<Vec<String>, DomainError> {
        let rows: Vec<(String, String)> = session(&self.db, |conn| {
            let mut statement = conn
                .prepare(&format!("SELECT id, state FROM {SPACES_TABLE} ORDER BY created_at, id"))
                .map_err(sql_err)?;
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(sql_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
        })?;
        Ok(rows
            .into_iter()
            .filter(|(_, state)| include_retired || state != EmbeddingSpaceState::Retired.as_str())
            .map(|(id, _)| id)
            .collect())
    }

    /// Build (or repair) the space's `vec0` table from its chunks. False when sqlite-vec is not in use.
    pub async fn rebuild_space_index(&self, space_id: &str) -> Result<bool, DomainError> {
        self.initialize_sync()?;
        let mut state = self.state.lock();
        if !state.using_sqlite_vec {
            return Ok(false);
        }
        session(&self.db, |conn| {
            ensure_vec_table(conn, space_id, &mut state.verified_spaces)
        })
    }

    // Reads

    /// Top `limit` assets of one space by their best chunk (L2 on unit vectors ranks like the dot product).
    pub async fn search_vectors(
        &self,
        vector: &[f64],
        limit: i64,
        provider: Option<&str>,
        space_id: Option<&str>,
    ) -> Result<Vec<VectorSearchHit>, DomainError> {
        self.search_vectors_in(vector, limit, provider, space_id, None).await
    }

    /// `search_vectors` over the assets of `scope` only: the nearest `limit` of them, however many nearer ones other
    /// library spaces have. (`space_id` is the embedding space, a different thing.)
    pub async fn search_vectors_in(
        &self,
        vector: &[f64],
        limit: i64,
        provider: Option<&str>,
        space_id: Option<&str>,
        scope: Option<&SpaceScope>,
    ) -> Result<Vec<VectorSearchHit>, DomainError> {
        self.initialize_sync()?;
        let limit = limit.clamp(1, MAX_SEARCH_LIMIT);
        let mut state = self.state.lock();
        let using = state.using_sqlite_vec;
        session(&self.db, |conn| {
            let Some(space) = self.search_space(conn, vector.len() as i64, provider, space_id)? else {
                return Ok(Vec::new());
            };
            validate_vector(vector, space_dims(&space)?)?;
            let assets = match scope {
                Some(scope) => scoped_assets(conn, scope)?,
                None => None,
            };
            let assets = assets.as_deref();
            let distances =
                if using && has_vectors(conn, &space)? && ensure_vec_table(conn, &space, &mut state.verified_spaces)? {
                    sqlite_vec_distances(conn, &space, vector, limit, assets)?
                } else {
                    fallback_distances(conn, &space, vector, assets)?
                };
            top_hits(conn, &space, &distances, limit)
        })
    }

    pub async fn assets_with_vectors(
        &self,
        space_id: &str,
        asset_ids: &[String],
    ) -> Result<HashSet<String>, DomainError> {
        if asset_ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.initialize_sync()?;
        session(&self.db, |conn| {
            let sql = format!(
                "SELECT DISTINCT asset_id FROM {CHUNKS_TABLE} WHERE space_id = ? AND asset_id IN ({})",
                placeholders(asset_ids.len())
            );
            let mut values: Vec<SqlValue> = vec![SqlValue::Text(space_id.to_string())];
            values.extend(asset_ids.iter().map(|id| SqlValue::Text(id.clone())));
            let mut statement = conn.prepare(&sql).map_err(sql_err)?;
            let rows = statement
                .query_map(params_from_iter(values.iter()), |row| row.get::<_, String>(0))
                .map_err(sql_err)?;
            rows.collect::<Result<HashSet<_>, _>>().map_err(sql_err)
        })
    }

    pub async fn count_assets(&self, space_id: &str) -> Result<i64, DomainError> {
        self.initialize_sync()?;
        session(&self.db, |conn| {
            let value: Option<i64> = conn
                .query_row(
                    &format!("SELECT COUNT(DISTINCT asset_id) FROM {CHUNKS_TABLE} WHERE space_id = ?1"),
                    params![space_id],
                    |row| row.get(0),
                )
                .map_err(sql_err)?;
            Ok(value.unwrap_or(0))
        })
    }

    // Space registry

    pub async fn active_space_id(&self) -> Result<Option<String>, DomainError> {
        session(&self.db, active_space_id)
    }

    pub async fn get_space(&self, space_id: &str) -> Result<Option<SpaceRecord>, DomainError> {
        let row: Option<(String, String, i64)> = session(&self.db, |conn| {
            conn.query_row(
                &format!("SELECT id, state, dims FROM {SPACES_TABLE} WHERE id = ?1"),
                params![space_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(sql_err)
        })?;
        let Some((id, state, dims)) = row else {
            return Ok(None);
        };
        let state = state
            .parse::<EmbeddingSpaceState>()
            .map_err(|_| value_error(format!("'{state}' is not a valid EmbeddingSpaceState")))?;
        Ok(Some(SpaceRecord { id, state, dims }))
    }

    pub async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError> {
        Ok(self.get_space(space_id).await?.map(|record| record.state))
    }

    /// Add the space if it is new. A retired space comes back as `building`; an active one stays active.
    /// The default `state` is `EmbeddingSpaceState.BUILDING`.
    pub async fn register_space(&self, space: &EmbeddingSpace, state: EmbeddingSpaceState) -> Result<(), DomainError> {
        if state == EmbeddingSpaceState::Active {
            return Err(value_error("Spaces become active only through activate_space()"));
        }
        let now = format_timestamp(&self.clock.now());
        let mut modalities: Vec<String> = space
            .modalities
            .iter()
            .map(|modality| modality.as_str().to_string())
            .collect();
        modalities.sort();
        let modalities_json = dump_json(&Value::Array(
            modalities.into_iter().map(Value::String).collect::<Vec<_>>(),
        ));
        session(&self.db, |conn| {
            let existing: Option<String> = conn
                .query_row(
                    &format!("SELECT state FROM {SPACES_TABLE} WHERE id = ?1"),
                    params![space.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            match existing {
                None => {
                    conn.execute(
                        &format!(
                            "INSERT INTO {SPACES_TABLE} (id, model_id, revision, dims, modalities, state, created_at, activated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)"
                        ),
                        params![space.id, space.model_id, space.revision, space.dims, modalities_json, state.as_str(), now],
                    )
                    .map_err(sql_err)?;
                }
                Some(existing) if existing == EmbeddingSpaceState::Retired.as_str() => {
                    conn.execute(
                        &format!("UPDATE {SPACES_TABLE} SET state = ?1 WHERE id = ?2"),
                        params![state.as_str(), space.id],
                    )
                    .map_err(sql_err)?;
                }
                Some(_) => {}
            }
            Ok(())
        })
    }

    /// The blue/green flip, in one transaction: the space becomes the only active one, the previous active
    /// space is retired and its vectors, metadata and search table are dropped. Activating a managed space
    /// also drops the legacy (pre-Stage-24) vectors. Returns the dropped space ids.
    pub async fn activate_space(&self, space_id: &str) -> Result<Vec<String>, DomainError> {
        self.initialize_sync()?;
        let now = format_timestamp(&self.clock.now());
        let active = EmbeddingSpaceState::Active.as_str();
        let retired = EmbeddingSpaceState::Retired.as_str();
        let dropped = session(&self.db, |conn| {
            let state: Option<String> = conn
                .query_row(
                    &format!("SELECT state FROM {SPACES_TABLE} WHERE id = ?1"),
                    params![space_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            let Some(state) = state else {
                let mut details = serde_json::Map::new();
                details.insert("space_id".to_string(), Value::String(space_id.to_string()));
                return Err(DomainError {
                    code: "invalid_embedding_space".to_string(),
                    message: "Unknown embedding space".to_string(),
                    details,
                });
            };
            if state == active {
                return Ok(Vec::new());
            }
            let previous: Vec<String> = {
                let mut statement = conn
                    .prepare(&format!("SELECT id FROM {SPACES_TABLE} WHERE state = ?1 AND id != ?2"))
                    .map_err(sql_err)?;
                let rows = statement
                    .query_map(params![active, space_id], |row| row.get(0))
                    .map_err(sql_err)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)?
            };
            conn.execute(
                &format!("UPDATE {SPACES_TABLE} SET state = ?1 WHERE state = ?2 AND id != ?3"),
                params![retired, active, space_id],
            )
            .map_err(sql_err)?;
            conn.execute(
                &format!("UPDATE {SPACES_TABLE} SET state = ?1, activated_at = ?2 WHERE id = ?3"),
                params![active, now, space_id],
            )
            .map_err(sql_err)?;
            let mut dropped = previous;
            if !space_id.starts_with(LEGACY_SPACE_PREFIX) {
                dropped.extend(
                    stored_spaces(conn)?
                        .into_iter()
                        .filter(|space| space.starts_with(LEGACY_SPACE_PREFIX)),
                );
            }
            let dropped = unique_in_order(dropped);
            for space in &dropped {
                drop_space_rows(conn, space)?;
            }
            Ok(dropped)
        })?;
        let mut state = self.state.lock();
        for space in &dropped {
            state.verified_spaces.remove(space);
        }
        Ok(dropped)
    }

    // Internals

    fn write_space(&self, record: &EmbeddingRecord, space_id: Option<&str>) -> Result<String, DomainError> {
        let space = match space_id.filter(|value| !value.is_empty()) {
            Some(space) => space.to_string(),
            None => match self.space_id.as_deref().filter(|value| !value.is_empty()) {
                Some(space) => space.to_string(),
                None => legacy_space_id(&record.provider, record.dimensions),
            },
        };
        parse_space_id(&space)?;
        Ok(space)
    }

    fn search_space(
        &self,
        conn: &Connection,
        vector_len: i64,
        provider: Option<&str>,
        space_id: Option<&str>,
    ) -> Result<Option<String>, DomainError> {
        if let Some(space) = space_id {
            return Ok(Some(space.to_string()));
        }
        if let Some(provider) = provider {
            return Ok(Some(legacy_space_id(provider, vector_len)));
        }
        if let Some(space) = &self.space_id {
            return Ok(Some(space.clone()));
        }
        if let Some(active) = active_space_id(conn)? {
            if space_dims(&active)? == vector_len {
                return Ok(Some(active));
            }
        }
        // Callers from before embedding spaces: the space this device wrote last with these dimensions.
        latest_local_space(conn, vector_len)
    }
}

/// Whether the write must also update the space's `vec0` table (creating it when `create`).
fn vec_table_for_write(
    conn: &Connection,
    space_id: &str,
    create: bool,
    using_sqlite_vec: bool,
    verified: &mut HashSet<String>,
) -> Result<bool, DomainError> {
    if !using_sqlite_vec {
        // Keep a table written by a process that has the extension in step, when this connection can load it.
        return Ok(vec_table_exists(conn, space_id)? && load_sqlite_vec(conn));
    }
    if create {
        return ensure_vec_table(conn, space_id, verified);
    }
    Ok(vec_table_exists(conn, space_id)? && ensure_vec_table(conn, space_id, verified)?)
}

/// Create the space's `vec0` table, or rebuild it when it disagrees with the chunk rows.
fn ensure_vec_table(conn: &Connection, space_id: &str, verified: &mut HashSet<String>) -> Result<bool, DomainError> {
    if !load_sqlite_vec(conn) {
        return Ok(false);
    }
    let name = vec_table_name(space_id);
    let dims = space_dims(space_id)?;
    if !vec_table_exists(conn, space_id)? {
        conn.execute(
            &format!("DELETE FROM {ROWS_TABLE} WHERE space_id = ?1"),
            params![space_id],
        )
        .map_err(sql_err)?;
        conn.execute(
            &format!("CREATE VIRTUAL TABLE IF NOT EXISTS {name} USING vec0(embedding float[{dims}])"),
            [],
        )
        .map_err(sql_err)?;
        fill_vec_table(conn, space_id, dims)?;
        verified.insert(space_id.to_string());
        return Ok(true);
    }
    if verified.contains(space_id) {
        return Ok(true);
    }
    if !vec_table_consistent(conn, space_id)? {
        tracing::info!(target: LOGGER, "Rebuilding a vector search table from its stored chunks");
        conn.execute(&format!("DROP TABLE {name}"), []).map_err(sql_err)?;
        conn.execute(
            &format!("DELETE FROM {ROWS_TABLE} WHERE space_id = ?1"),
            params![space_id],
        )
        .map_err(sql_err)?;
        conn.execute(
            &format!("CREATE VIRTUAL TABLE {name} USING vec0(embedding float[{dims}])"),
            [],
        )
        .map_err(sql_err)?;
        fill_vec_table(conn, space_id, dims)?;
    }
    verified.insert(space_id.to_string());
    Ok(true)
}

// Registry helpers (also used by the sync read-back, which runs inside the caller's transaction)

pub fn active_space_id(conn: &Connection) -> Result<Option<String>, DomainError> {
    conn.query_row(
        &format!("SELECT id FROM {SPACES_TABLE} WHERE state = ?1 ORDER BY activated_at DESC, id LIMIT 1"),
        params![EmbeddingSpaceState::Active.as_str()],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(sql_err)
}

/// Each asset's stored vectors per space (newest metadata first), keyed by asset id in ascending order.
pub fn stored_embeddings(
    conn: &Connection,
    asset_ids: &[String],
) -> Result<BTreeMap<String, Vec<StoredEmbedding>>, DomainError> {
    if asset_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let ids: Vec<SqlValue> = asset_ids.iter().map(|id| SqlValue::Text(id.clone())).collect();
    let marks = placeholders(asset_ids.len());

    let metadata: Vec<(String, String, String, i64)> = {
        let mut statement = conn
            .prepare(&format!(
                "SELECT space_id, asset_id, provider, dimensions
                 FROM asset_embeddings
                 WHERE asset_id IN ({marks})
                 ORDER BY asset_id, created_at DESC, id DESC"
            ))
            .map_err(sql_err)?;
        let rows = statement
            .query_map(params_from_iter(ids.iter()), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)?
    };
    let mut rows: HashMap<(String, String), (String, i64)> = HashMap::new();
    let mut order: Vec<(String, Vec<String>)> = Vec::new();
    for (space_id, asset_id, provider, dimensions) in metadata {
        let key = (space_id.clone(), asset_id.clone());
        if rows.contains_key(&key) {
            continue;
        }
        rows.insert(key, (provider, dimensions));
        match order.iter_mut().find(|(asset, _)| *asset == asset_id) {
            Some((_, spaces)) => spaces.push(space_id),
            None => order.push((asset_id, vec![space_id])),
        }
    }

    let mut chunks: HashMap<(String, String), Vec<StoredChunk>> = HashMap::new();
    {
        let mut statement = conn
            .prepare(&format!(
                "SELECT space_id, asset_id, chunk_no, page, vector
                 FROM {CHUNKS_TABLE}
                 WHERE asset_id IN ({marks})
                 ORDER BY asset_id, space_id, chunk_no"
            ))
            .map_err(sql_err)?;
        let mapped = statement
            .query_map(params_from_iter(ids.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Vec<u8>>(4)?,
                ))
            })
            .map_err(sql_err)?;
        for row in mapped {
            let (space_id, asset_id, chunk_no, page, vector) = row.map_err(sql_err)?;
            chunks
                .entry((space_id, asset_id))
                .or_default()
                .push(StoredChunk { chunk_no, page, vector });
        }
    }

    let mut result: BTreeMap<String, Vec<StoredEmbedding>> = BTreeMap::new();
    for (asset_id, spaces) in order {
        for space in spaces {
            let key = (space.clone(), asset_id.clone());
            let Some(stored) = chunks.get(&key).filter(|stored| !stored.is_empty()) else {
                continue;
            };
            let (provider, dims) = rows[&key].clone();
            let valid: Vec<StoredChunk> = stored
                .iter()
                .filter(|chunk| chunk.vector.len() as i64 == dims * 4)
                .cloned()
                .collect();
            if valid.is_empty() {
                continue;
            }
            result.entry(asset_id.clone()).or_default().push(StoredEmbedding {
                space_id: space,
                asset_id: asset_id.clone(),
                provider,
                dimensions: dims,
                chunks: valid,
            });
        }
    }
    Ok(result)
}

// Extension loading

/// Whether sqlite-vec is usable on this connection. `Database::open` registers the statically linked extension as
/// an auto-extension (`db::engine::register_sqlite_vec`), so every pooled connection has it unless that failed.
pub fn load_sqlite_vec(conn: &Connection) -> bool {
    conn.query_row("SELECT vec_version()", [], |row| row.get::<_, String>(0))
        .is_ok()
}

// Tables

fn table_exists(conn: &Connection, name: &str) -> Result<bool, DomainError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    Ok(found.is_some())
}

fn vec_table_exists(conn: &Connection, space_id: &str) -> Result<bool, DomainError> {
    table_exists(conn, &vec_table_name(space_id))
}

/// Whether the space has chunks (an empty or retired space gets no search table).
fn has_vectors(conn: &Connection, space_id: &str) -> Result<bool, DomainError> {
    let found: Option<i64> = conn
        .query_row(
            &format!("SELECT 1 FROM {CHUNKS_TABLE} WHERE space_id = ?1 LIMIT 1"),
            params![space_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    Ok(found.is_some())
}

fn create_rows_table(conn: &Connection) -> Result<(), DomainError> {
    conn.execute(
        &format!(
            "CREATE TABLE IF NOT EXISTS {ROWS_TABLE} (
                rowid INTEGER PRIMARY KEY AUTOINCREMENT,
                space_id TEXT NOT NULL,
                asset_id TEXT NOT NULL,
                chunk_no INTEGER NOT NULL,
                UNIQUE (space_id, asset_id, chunk_no)
            )"
        ),
        [],
    )
    .map_err(sql_err)?;
    conn.execute(
        &format!("CREATE INDEX IF NOT EXISTS ix_{ROWS_TABLE}_asset ON {ROWS_TABLE}(asset_id)"),
        [],
    )
    .map_err(sql_err)?;
    Ok(())
}

/// Move pre-Stage-24 vectors (`asset_embedding_vectors_fallback`) into chunk 0 of their legacy space.
fn import_legacy_vectors(conn: &Connection) -> Result<(), DomainError> {
    if !table_exists(conn, LEGACY_FALLBACK_TABLE)? {
        return Ok(());
    }
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO {CHUNKS_TABLE} (space_id, asset_id, chunk_no, page, vector, created_at)
             SELECT e.space_id, e.asset_id, 0, NULL, f.vector, e.created_at
             FROM {LEGACY_FALLBACK_TABLE} AS f
             JOIN asset_embeddings AS e ON e.id = f.embedding_id
             WHERE length(f.vector) = e.dimensions * 4"
        ),
        [],
    )
    .map_err(sql_err)?;
    conn.execute(&format!("DROP TABLE {LEGACY_FALLBACK_TABLE}"), [])
        .map_err(sql_err)?;
    conn.execute(&format!("DROP TABLE IF EXISTS {LEGACY_MAP_TABLE}"), [])
        .map_err(sql_err)?;
    tracing::info!(target: LOGGER, "Moved legacy embedding vectors into their legacy embedding space");
    Ok(())
}

/// The pre-Stage-24 `vec0` table was never filled (the extension never loaded); drop it when possible.
fn drop_legacy_vec_table(db: &Database) {
    let outcome = session(db, |conn| {
        if table_exists(conn, LEGACY_VEC_TABLE)? && load_sqlite_vec(conn) {
            conn.execute(&format!("DROP TABLE {LEGACY_VEC_TABLE}"), [])
                .map_err(sql_err)?;
            conn.execute(&format!("DROP TABLE IF EXISTS {LEGACY_MAP_TABLE}"), [])
                .map_err(sql_err)?;
        }
        Ok(())
    });
    if let Err(error) = outcome {
        // Leftover tables are harmless.
        tracing::info!(target: LOGGER, "Kept the legacy vector table: {}", error.code);
    }
}

fn fill_vec_table(conn: &Connection, space_id: &str, dims: i64) -> Result<(), DomainError> {
    conn.execute(
        &format!(
            "INSERT INTO {ROWS_TABLE} (space_id, asset_id, chunk_no)
             SELECT space_id, asset_id, chunk_no FROM {CHUNKS_TABLE}
             WHERE space_id = ?1 AND length(vector) = ?2
             ORDER BY asset_id, chunk_no"
        ),
        params![space_id, dims * 4],
    )
    .map_err(sql_err)?;
    conn.execute(
        &format!(
            "INSERT INTO {} (rowid, embedding)
             SELECT r.rowid, c.vector
             FROM {ROWS_TABLE} AS r
             JOIN {CHUNKS_TABLE} AS c
               ON c.space_id = r.space_id AND c.asset_id = r.asset_id AND c.chunk_no = r.chunk_no
             WHERE r.space_id = ?1",
            vec_table_name(space_id)
        ),
        params![space_id],
    )
    .map_err(sql_err)?;
    Ok(())
}

fn count(conn: &Connection, sql: &str, values: &[SqlValue]) -> Result<i64, DomainError> {
    let value: Option<i64> = conn
        .query_row(sql, params_from_iter(values.iter()), |row| row.get(0))
        .map_err(sql_err)?;
    Ok(value.unwrap_or(0))
}

fn vec_table_consistent(conn: &Connection, space_id: &str) -> Result<bool, DomainError> {
    let space = SqlValue::Text(space_id.to_string());
    let chunks = count(
        conn,
        &format!("SELECT COUNT(*) FROM {CHUNKS_TABLE} WHERE space_id = ? AND length(vector) = ?"),
        &[space.clone(), SqlValue::Integer(space_dims(space_id)? * 4)],
    )?;
    let mapped = count(
        conn,
        &format!(
            "SELECT COUNT(*) FROM {ROWS_TABLE} AS r
             JOIN {CHUNKS_TABLE} AS c
               ON c.space_id = r.space_id AND c.asset_id = r.asset_id AND c.chunk_no = r.chunk_no
             WHERE r.space_id = ?"
        ),
        std::slice::from_ref(&space),
    )?;
    let rows = count(
        conn,
        &format!("SELECT COUNT(*) FROM {ROWS_TABLE} WHERE space_id = ?"),
        &[space],
    )?;
    let vectors = count(conn, &format!("SELECT COUNT(*) FROM {}", vec_table_name(space_id)), &[])?;
    Ok(chunks == mapped && mapped == rows && rows == vectors)
}

fn insert_vec_rows(
    conn: &Connection,
    space_id: &str,
    asset_id: &str,
    chunks: &[(i64, Vec<u8>)],
) -> Result<(), DomainError> {
    let table = vec_table_name(space_id);
    for (chunk_no, vector) in chunks {
        conn.execute(
            &format!("INSERT INTO {ROWS_TABLE} (space_id, asset_id, chunk_no) VALUES (?1, ?2, ?3)"),
            params![space_id, asset_id, chunk_no],
        )
        .map_err(sql_err)?;
        let rowid: i64 = conn
            .query_row(
                &format!("SELECT rowid FROM {ROWS_TABLE} WHERE space_id = ?1 AND asset_id = ?2 AND chunk_no = ?3"),
                params![space_id, asset_id, chunk_no],
                |row| row.get(0),
            )
            .map_err(sql_err)?;
        conn.execute(
            &format!("INSERT INTO {table} (rowid, embedding) VALUES (?1, ?2)"),
            params![rowid, vector],
        )
        .map_err(sql_err)?;
    }
    Ok(())
}

fn delete_asset_chunks(conn: &Connection, space_id: &str, asset_id: &str, vec_ready: bool) -> Result<(), DomainError> {
    if vec_ready {
        let table = vec_table_name(space_id);
        let rowids: Vec<i64> = {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT rowid FROM {ROWS_TABLE} WHERE space_id = ?1 AND asset_id = ?2"
                ))
                .map_err(sql_err)?;
            let rows = statement
                .query_map(params![space_id, asset_id], |row| row.get(0))
                .map_err(sql_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)?
        };
        for rowid in rowids {
            conn.execute(&format!("DELETE FROM {table} WHERE rowid = ?1"), params![rowid])
                .map_err(sql_err)?;
        }
    }
    // Without the extension the table (if any) goes stale; it is rebuilt from the chunks on its next use.
    conn.execute(
        &format!("DELETE FROM {ROWS_TABLE} WHERE space_id = ?1 AND asset_id = ?2"),
        params![space_id, asset_id],
    )
    .map_err(sql_err)?;
    conn.execute(
        &format!("DELETE FROM {CHUNKS_TABLE} WHERE space_id = ?1 AND asset_id = ?2"),
        params![space_id, asset_id],
    )
    .map_err(sql_err)?;
    Ok(())
}

fn drop_space_rows(conn: &Connection, space_id: &str) -> Result<(), DomainError> {
    conn.execute(
        &format!("DELETE FROM {CHUNKS_TABLE} WHERE space_id = ?1"),
        params![space_id],
    )
    .map_err(sql_err)?;
    conn.execute("DELETE FROM asset_embeddings WHERE space_id = ?1", params![space_id])
        .map_err(sql_err)?;
    conn.execute(
        &format!("DELETE FROM {ROWS_TABLE} WHERE space_id = ?1"),
        params![space_id],
    )
    .map_err(sql_err)?;
    if vec_table_exists(conn, space_id)? {
        if load_sqlite_vec(conn) {
            conn.execute(&format!("DROP TABLE {}", vec_table_name(space_id)), [])
                .map_err(sql_err)?;
        } else {
            // Rowids are never reused, so the orphaned table can never alias new rows; it is rebuilt if reused.
            tracing::info!(target: LOGGER, "Left a vector search table in place: sqlite-vec is not loadable here");
        }
    }
    Ok(())
}

fn distinct_strings(conn: &Connection, sql: &str, values: &[SqlValue]) -> Result<Vec<String>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_err)?;
    let rows = statement
        .query_map(params_from_iter(values.iter()), |row| row.get::<_, String>(0))
        .map_err(sql_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
}

fn asset_spaces(conn: &Connection, asset_id: &str) -> Result<Vec<String>, DomainError> {
    let mut spaces: HashSet<String> = HashSet::new();
    let asset = [SqlValue::Text(asset_id.to_string())];
    for statement in [
        format!("SELECT DISTINCT space_id FROM {CHUNKS_TABLE} WHERE asset_id = ?"),
        "SELECT DISTINCT space_id FROM asset_embeddings WHERE asset_id = ?".to_string(),
        format!("SELECT DISTINCT space_id FROM {ROWS_TABLE} WHERE asset_id = ?"),
    ] {
        spaces.extend(distinct_strings(conn, &statement, &asset)?);
    }
    let mut sorted: Vec<String> = spaces.into_iter().collect();
    sorted.sort();
    Ok(sorted)
}

fn stored_spaces(conn: &Connection) -> Result<Vec<String>, DomainError> {
    let mut spaces: HashSet<String> = HashSet::new();
    for statement in [
        format!("SELECT DISTINCT space_id FROM {CHUNKS_TABLE}"),
        "SELECT DISTINCT space_id FROM asset_embeddings".to_string(),
    ] {
        spaces.extend(distinct_strings(conn, &statement, &[])?);
    }
    let mut sorted: Vec<String> = spaces.into_iter().collect();
    sorted.sort();
    Ok(sorted)
}

fn latest_local_space(conn: &Connection, dims: i64) -> Result<Option<String>, DomainError> {
    let spaces = distinct_strings(
        conn,
        "SELECT space_id FROM asset_embeddings WHERE dimensions = ? ORDER BY created_at DESC, id DESC",
        &[SqlValue::Integer(dims)],
    )?;
    Ok(spaces.into_iter().find(|space| !is_unknown_peer_space(space)))
}

fn persist_metadata(conn: &Connection, space_id: &str, record: &EmbeddingRecord, now: &str) -> Result<(), DomainError> {
    let row_id = embedding_row_id(space_id, &record.asset_id);
    conn.execute(
        "INSERT INTO asset_embeddings (id, asset_id, provider, vector_ref, dimensions, created_at, space_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(id) DO UPDATE SET
             provider = excluded.provider,
             vector_ref = excluded.vector_ref,
             dimensions = excluded.dimensions,
             created_at = excluded.created_at",
        params![
            row_id,
            record.asset_id,
            truncate_chars(&record.provider, 128),
            truncate_chars(&record.vector_ref, 256),
            record.dimensions,
            now,
            space_id
        ],
    )
    .map_err(sql_err)?;
    conn.execute(
        "DELETE FROM asset_embeddings WHERE space_id = ?1 AND asset_id = ?2 AND id != ?3",
        params![space_id, record.asset_id, row_id],
    )
    .map_err(sql_err)?;
    Ok(())
}

/// `asset_embeddings.id`: one metadata row per (space, asset).
pub fn embedding_row_id(space_id: &str, asset_id: &str) -> String {
    let digest = hex::encode(Sha256::digest(format!("{space_id}\n{asset_id}").as_bytes()).as_slice());
    format!("emb_{}", &digest[..40])
}

// Search

/// The ids of the assets of `scope` as a subquery; `None` when every asset is in it, so that a library without
/// shared content keeps the plain query.
fn scoped_assets(conn: &Connection, scope: &SpaceScope) -> Result<Option<String>, DomainError> {
    if scope.is_personal() {
        let sql = "SELECT EXISTS (SELECT 1 FROM assets WHERE space_id > ?1)";
        let any_shared: bool = conn
            .query_row(sql, params![PERSONAL_SPACE_ID], |row| row.get(0))
            .map_err(sql_err)?;
        if !any_shared {
            return Ok(None);
        }
    }
    let condition = in_scope("assets", "a", scope);
    Ok(Some(format!("SELECT a.id FROM assets AS a WHERE {condition}")))
}

fn sqlite_vec_distances(
    conn: &Connection,
    space_id: &str,
    vector: &[f64],
    limit: i64,
    assets: Option<&str>,
) -> Result<Vec<(String, i64, f64)>, DomainError> {
    // Each asset has at most MAX_CHUNKS_PER_ASSET chunks, so the best chunk of every top-`limit` asset is among
    // the nearest `limit * MAX_CHUNKS_PER_ASSET` chunks: the result equals the exact scan.
    let k = (limit * MAX_CHUNKS_PER_ASSET as i64).min(KNN_MAX);
    // Filtered inside the KNN: afterwards, the nearest `k` could all belong to other library spaces.
    let filter = assets
        .map(|assets| {
            format!(
                " AND rowid IN (SELECT scoped.rowid FROM {ROWS_TABLE} AS scoped \
                 WHERE scoped.space_id = ?3 AND scoped.asset_id IN ({assets}))"
            )
        })
        .unwrap_or_default();
    let sql = format!(
        "WITH knn AS (
             SELECT rowid, distance FROM {}
             WHERE embedding MATCH ?1 AND k = ?2{filter}
         )
         SELECT r.asset_id, r.chunk_no, knn.distance
         FROM knn
         JOIN {ROWS_TABLE} AS r ON r.rowid = knn.rowid
         WHERE r.space_id = ?3",
        vec_table_name(space_id)
    );
    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
    let rows = statement
        .query_map(params![pack_vector(vector), k, space_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, f64>(2)?))
        })
        .map_err(sql_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
}

fn fallback_distances(
    conn: &Connection,
    space_id: &str,
    vector: &[f64],
    assets: Option<&str>,
) -> Result<Vec<(String, i64, f64)>, DomainError> {
    let filter = assets
        .map(|assets| format!(" AND asset_id IN ({assets})"))
        .unwrap_or_default();
    let query = unpack_vector(&pack_vector(vector))?; // compare at float32 precision, like sqlite-vec
    let size = vector.len() * 4;
    let mut statement = conn
        .prepare(&format!(
            "SELECT asset_id, chunk_no, vector FROM {CHUNKS_TABLE} WHERE space_id = ?1{filter}"
        ))
        .map_err(sql_err)?;
    let rows = statement
        .query_map(params![space_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })
        .map_err(sql_err)?;
    let mut distances = Vec::new();
    for row in rows {
        let (asset_id, chunk_no, data) = row.map_err(sql_err)?;
        if data.len() != size {
            continue;
        }
        distances.push((asset_id, chunk_no, l2_distance(&query, &unpack_vector(&data)?)));
    }
    Ok(distances)
}

fn top_hits(
    conn: &Connection,
    space_id: &str,
    distances: &[(String, i64, f64)],
    limit: i64,
) -> Result<Vec<VectorSearchHit>, DomainError> {
    let best: HashMap<String, f64> = best_chunk_scores(
        distances
            .iter()
            .map(|(asset_id, _, distance)| (asset_id.clone(), -distance))
            .collect::<Vec<_>>(),
    );
    let mut best_chunk: HashMap<String, i64> = HashMap::new();
    for (asset_id, chunk_no, distance) in distances {
        if best.get(asset_id).is_some_and(|score| -distance == *score) && !best_chunk.contains_key(asset_id) {
            best_chunk.insert(asset_id.clone(), *chunk_no);
        }
    }
    let mut ranked: Vec<(String, f64)> = best.into_iter().collect();
    ranked.sort_by(|left, right| right.1.total_cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    ranked.truncate(limit.max(0) as usize);
    if ranked.is_empty() {
        return Ok(Vec::new());
    }
    let mut values: Vec<SqlValue> = vec![SqlValue::Text(space_id.to_string())];
    values.extend(ranked.iter().map(|(asset_id, _)| SqlValue::Text(asset_id.clone())));
    let metadata: HashMap<String, (String, String)> = {
        let mut statement = conn
            .prepare(&format!(
                "SELECT asset_id, id, provider FROM asset_embeddings WHERE space_id = ? AND asset_id IN ({})",
                placeholders(ranked.len())
            ))
            .map_err(sql_err)?;
        let rows = statement
            .query_map(params_from_iter(values.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    (row.get::<_, String>(1)?, row.get::<_, String>(2)?),
                ))
            })
            .map_err(sql_err)?;
        rows.collect::<Result<HashMap<_, _>, _>>().map_err(sql_err)?
    };
    Ok(ranked
        .into_iter()
        .map(|(asset_id, negative_distance)| {
            let distance = -negative_distance;
            let (embedding_id, provider) = metadata.get(&asset_id).cloned().unwrap_or_default();
            VectorSearchHit {
                chunk_no: best_chunk.get(&asset_id).copied().unwrap_or(0),
                asset_id,
                embedding_id,
                provider,
                distance,
                score: similarity_from_distance(distance),
                space_id: space_id.to_string(),
            }
        })
        .collect())
}

// Vectors

fn validate_vector(vector: &[f64], dimensions: i64) -> Result<(), DomainError> {
    if vector.len() as i64 != dimensions {
        return Err(value_error(format!(
            "expected {dimensions} dimensions, got {}",
            vector.len()
        )));
    }
    if !vector.iter().all(|value| value.is_finite()) {
        return Err(value_error("vector contains non-finite values"));
    }
    Ok(())
}

/// Little-endian float32 (`struct.pack("<{n}f", ...)`).
pub fn pack_vector(vector: &[f64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vector.len() * 4);
    for value in vector {
        out.extend_from_slice(&(*value as f32).to_le_bytes());
    }
    out
}

pub fn unpack_vector(raw: &[u8]) -> Result<Vector, DomainError> {
    if raw.len() % 4 != 0 {
        return Err(value_error("stored vector blob has an invalid length"));
    }
    Ok(raw
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64)
        .collect())
}

fn l2_distance(left: &[f64], right: &[f64]) -> f64 {
    if left.len() != right.len() {
        return f64::INFINITY;
    }
    fsum(left.iter().zip(right).map(|(a, b)| (a - b) * (a - b))).sqrt()
}

/// The dot product of two unit vectors from their L2 distance (`1 - d²/2`), clamped to [0, 1].
pub fn similarity_from_distance(distance: f64) -> f64 {
    (1.0 - (distance * distance) / 2.0).clamp(0.0, 1.0)
}

/// `math.fsum`: the correctly rounded sum (Shewchuk's exact partials).
fn fsum(values: impl Iterator<Item = f64>) -> f64 {
    let mut partials: Vec<f64> = Vec::new();
    for mut x in values {
        let mut kept = 0;
        for index in 0..partials.len() {
            let mut y = partials[index];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let high = x + y;
            let low = y - (high - x);
            if low != 0.0 {
                partials[kept] = low;
                kept += 1;
            }
            x = high;
        }
        partials.truncate(kept);
        partials.push(x);
    }
    let mut total = 0.0;
    while let Some(last) = partials.pop() {
        let previous = total;
        total = previous + last;
        let error = last - (total - previous);
        if error != 0.0 {
            // Round-half-even correction with the remaining partials (`math.fsum`).
            if let Some(next) = partials.last() {
                if (error < 0.0 && *next < 0.0) || (error > 0.0 && *next > 0.0) {
                    let doubled = error * 2.0;
                    let candidate = total + doubled;
                    if doubled == candidate - total {
                        total = candidate;
                    }
                }
            }
            break;
        }
    }
    total
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn unique_in_order(values: Vec<String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    values.into_iter().filter(|value| seen.insert(value.clone())).collect()
}

#[cfg(test)]
#[path = "sqlite_vec_contract_tests.rs"]
mod contract_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::search::sqlite_fts::tests::{add_assets, clock, test_db};
    use bento_domain::smart_search::{Modality, space_id_for};

    pub(crate) fn space(model_id: &str, dims: i64) -> EmbeddingSpace {
        let revision = "a".repeat(40);
        EmbeddingSpace {
            id: space_id_for(model_id, &revision, dims),
            model_id: model_id.to_string(),
            revision,
            dims,
            modalities: [Modality::Text].into_iter().collect(),
        }
    }

    pub(crate) fn unit(values: &[f64]) -> Vector {
        let norm = values.iter().map(|value| value * value).sum::<f64>().sqrt();
        values.iter().map(|value| value / norm).collect()
    }

    pub(crate) fn seeded_unit(seed: &str, dims: usize) -> Vector {
        let mut values: Vec<f64> = Vec::new();
        let mut counter = 0;
        while values.len() < dims {
            let digest = Sha256::digest(format!("{seed}:{counter}").as_bytes());
            for bytes in digest.as_slice().chunks(4) {
                let number = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                values.push(number as f64 / 0xFFFF_FFFFu32 as f64 * 2.0 - 1.0);
                if values.len() == dims {
                    break;
                }
            }
            counter += 1;
        }
        unit(&values)
    }

    pub(crate) fn record(asset_id: &str, dims: i64, provider: &str) -> EmbeddingRecord {
        EmbeddingRecord {
            id: format!("emb_{asset_id}"),
            asset_id: asset_id.to_string(),
            provider: provider.to_string(),
            vector_ref: format!("{provider}:{asset_id}"),
            dimensions: dims,
        }
    }

    #[tokio::test]
    async fn nearer_vectors_of_other_library_spaces_do_not_hide_the_ones_asked_for() {
        for sqlite_vec in [true, false] {
            let (_dir, db) = test_db();
            let index = index(&db, sqlite_vec);
            let query = unit(&[1.0, 0.0, 0.0]);
            let shared: Vec<String> = (0..40).map(|n| format!("shared_{n:02}")).collect();
            let mut names: Vec<&str> = shared.iter().map(String::as_str).collect();
            names.push("mine");
            add_assets(&db, &names);
            for (position, name) in names.iter().enumerate() {
                let vector = match *name {
                    "mine" => unit(&[0.5, 0.5, 0.0]),
                    _ => unit(&[1.0, position as f64 / 1000.0, 0.0]),
                };
                index
                    .index_embedding_vector(&record(name, 3, "managed"), &vector, None)
                    .await
                    .unwrap();
            }
            let personal = SpaceScope::default();
            let nearest = |scope: SpaceScope| {
                let (index, query) = (&index, &query);
                async move {
                    let found = index
                        .search_vectors_in(query, 1, None, None, Some(&scope))
                        .await
                        .unwrap();
                    found.into_iter().map(|hit| hit.asset_id).collect::<Vec<_>>()
                }
            };
            assert_eq!(nearest(personal.clone()).await, ["shared_00"], "all personal so far");
            db.with_conn(|conn| {
                conn.execute("UPDATE assets SET space_id = 'spc_a' WHERE id != 'mine'", [])?;
                Ok(())
            })
            .unwrap();
            assert_eq!(nearest(personal).await, ["mine"], "sqlite_vec: {sqlite_vec}");
            assert_eq!(nearest(SpaceScope::one("spc_a")).await, ["shared_00"]);
            assert!(nearest(SpaceScope::one("spc_b")).await.is_empty());
            assert_eq!(nearest(SpaceScope::all(["spc_a".to_string()])).await, ["shared_00"]);
        }
    }

    fn index(db: &Database, sqlite_vec: bool) -> SQLiteVecSearchIndex {
        SQLiteVecSearchIndex::new(
            db.clone(),
            clock(),
            SQLiteVecSearchIndexOptions {
                prefer_sqlite_vec: sqlite_vec,
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn table_present(db: &Database, name: &str) -> bool {
        session(db, |conn| {
            let found: Option<i64> = conn
                .query_row("SELECT 1 FROM sqlite_master WHERE name = ?1", params![name], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(sql_err)?;
            Ok(found.is_some())
        })
        .unwrap()
    }

    fn count_rows(db: &Database, sql: &str, values: &[&str]) -> i64 {
        let values: Vec<SqlValue> = values.iter().map(|value| SqlValue::Text(value.to_string())).collect();
        session(db, |conn| count(conn, sql, &values)).unwrap()
    }

    fn ids(hits: &[VectorSearchHit]) -> Vec<&str> {
        hits.iter().map(|hit| hit.asset_id.as_str()).collect()
    }

    const MODES: [bool; 2] = [false, true];

    #[test]
    fn the_extension_registers_on_a_connection() {
        let (_dir, db) = test_db();
        let index = index(&db, true);
        index.initialize_sync().unwrap();
        assert!(index.using_sqlite_vec());
    }

    #[test]
    fn packing_and_similarity() {
        let packed = pack_vector(&[1.0, -0.5]);
        assert_eq!(packed.len(), 8);
        assert_eq!(unpack_vector(&packed).unwrap(), vec![1.0, -0.5]);
        assert!(unpack_vector(&[0, 1, 2]).is_err());
        assert_eq!(similarity_from_distance(0.0), 1.0);
        assert_eq!(similarity_from_distance(2.0), 0.0);
        assert_eq!(fsum([1e100, 1.0, -1e100].into_iter()), 1.0);
        assert_eq!(fsum([0.1; 10].into_iter()), 1.0);
        assert_eq!(vec_table_name("x").len(), VEC_TABLE_PREFIX.len() + 8);
        assert!(embedding_row_id("s", "a").starts_with("emb_"));
        assert_eq!(embedding_row_id("s", "a").len(), 44);
        assert!(is_unknown_peer_space(&unknown_peer_space_id("", 3)));
        assert_eq!(unknown_peer_space_id("", 3), "legacy:unknown.unknown/3");
    }

    #[tokio::test]
    async fn vectors_of_space_a_are_never_returned_for_space_b() {
        for mode in MODES {
            let (_dir, db) = test_db();
            let index = index(&db, mode);
            let (space_a, space_b) = (space("model-a", 3), space("model-b", 3));
            add_assets(&db, &["asset_a", "asset_b"]);
            index
                .register_space(&space_a, EmbeddingSpaceState::Building)
                .await
                .unwrap();
            index
                .register_space(&space_b, EmbeddingSpaceState::Building)
                .await
                .unwrap();
            let same = unit(&[1.0, 0.0, 0.0]);
            index
                .index_embedding_vector(&record("asset_a", 3, "managed"), &same, Some(space_a.id.as_str()))
                .await
                .unwrap();
            index
                .index_embedding_vector(&record("asset_b", 3, "managed"), &same, Some(space_b.id.as_str()))
                .await
                .unwrap();

            let in_a = index
                .search_vectors(&same, 10, None, Some(space_a.id.as_str()))
                .await
                .unwrap();
            let in_b = index
                .search_vectors(&same, 10, None, Some(space_b.id.as_str()))
                .await
                .unwrap();
            assert_eq!(ids(&in_a), vec!["asset_a"]);
            assert_eq!(ids(&in_b), vec!["asset_b"]);
            assert_eq!(in_a[0].space_id, space_a.id);
            assert!((in_a[0].score - 1.0).abs() < 1e-6);

            // The active space is the default for callers that name none.
            index.activate_space(&space_b.id).await.unwrap();
            assert_eq!(
                ids(&index.search_vectors(&same, 10, None, None).await.unwrap()),
                vec!["asset_b"]
            );
        }
    }

    #[tokio::test]
    async fn an_assets_score_is_its_best_chunk() {
        for mode in MODES {
            let (_dir, db) = test_db();
            let index = index(&db, mode);
            let space_a = space("model-a", 3);
            add_assets(&db, &["asset_long", "asset_short"]);
            index
                .register_space(&space_a, EmbeddingSpaceState::Building)
                .await
                .unwrap();
            let query = unit(&[1.0, 0.0, 0.0]);
            let pages = [Some(1), Some(2), Some(3)];
            index
                .index_chunks(
                    &record("asset_long", 3, "managed"),
                    &[unit(&[0.0, 1.0, 0.0]), unit(&[0.0, 0.0, 1.0]), unit(&[0.95, 0.05, 0.0])],
                    Some(space_a.id.as_str()),
                    Some(&pages[..]),
                    true,
                )
                .await
                .unwrap();
            index
                .index_chunks(
                    &record("asset_short", 3, "managed"),
                    &[unit(&[0.7, 0.7, 0.0])],
                    Some(space_a.id.as_str()),
                    None,
                    true,
                )
                .await
                .unwrap();

            let hits = index
                .search_vectors(&query, 10, None, Some(space_a.id.as_str()))
                .await
                .unwrap();
            assert_eq!(ids(&hits), vec!["asset_long", "asset_short"]);
            assert_eq!(hits[0].chunk_no, 2);
            assert!((hits[0].score - unit(&[0.95, 0.05, 0.0])[0]).abs() < 1e-5);
            assert!((hits[0].score - similarity_from_distance(hits[0].distance)).abs() < 1e-12);
            assert_eq!(hits[0].embedding_id, embedding_row_id(&space_a.id, "asset_long"));
            assert_eq!(hits[0].provider, "managed");

            // Re-indexing replaces the chunks of that space.
            index
                .index_chunks(
                    &record("asset_long", 3, "managed"),
                    &[unit(&[0.0, 1.0, 0.0])],
                    Some(space_a.id.as_str()),
                    None,
                    true,
                )
                .await
                .unwrap();
            let hits = index
                .search_vectors(&query, 10, None, Some(space_a.id.as_str()))
                .await
                .unwrap();
            assert_eq!(ids(&hits), vec!["asset_short", "asset_long"]);
            assert_eq!(
                count_rows(
                    &db,
                    &format!("SELECT COUNT(*) FROM {CHUNKS_TABLE} WHERE asset_id = 'asset_long'"),
                    &[]
                ),
                1
            );
        }
    }

    #[tokio::test]
    async fn sqlite_vec_and_the_fallback_return_the_same_top_k() {
        let (_dir, db) = test_db();
        let native = index(&db, true);
        let fallback = index(&db, false);
        let target = space("model-a", 16);
        let asset_ids: Vec<String> = (0..40).map(|number| format!("asset_{number:02}")).collect();
        let refs: Vec<&str> = asset_ids.iter().map(String::as_str).collect();
        add_assets(&db, &refs);
        native
            .register_space(&target, EmbeddingSpaceState::Building)
            .await
            .unwrap();
        for (number, asset_id) in asset_ids.iter().enumerate() {
            let chunks: Vec<Vector> = (0..1 + number % 4)
                .map(|chunk| seeded_unit(&format!("{asset_id}:{chunk}"), 16))
                .collect();
            native
                .index_chunks(
                    &record(asset_id, 16, "managed"),
                    &chunks,
                    Some(target.id.as_str()),
                    None,
                    true,
                )
                .await
                .unwrap();
        }
        assert!(native.using_sqlite_vec());

        for seed in ["q1", "q2", "q3", "q4"] {
            let query = seeded_unit(seed, 16);
            let fast = native
                .search_vectors(&query, 10, None, Some(target.id.as_str()))
                .await
                .unwrap();
            let exact = fallback
                .search_vectors(&query, 10, None, Some(target.id.as_str()))
                .await
                .unwrap();
            assert_eq!(ids(&fast), ids(&exact));
            assert_eq!(
                fast.iter().map(|hit| hit.chunk_no).collect::<Vec<_>>(),
                exact.iter().map(|hit| hit.chunk_no).collect::<Vec<_>>()
            );
            for (left, right) in fast.iter().zip(&exact) {
                assert!((left.score - right.score).abs() < 1e-4);
            }
        }
        assert!(table_present(&db, &vec_table_name(&target.id)));
    }

    #[tokio::test]
    async fn a_stale_vec_table_is_rebuilt_from_the_chunks() {
        let (_dir, db) = test_db();
        let native = index(&db, true);
        let fallback = index(&db, false);
        let space_a = space("model-a", 3);
        add_assets(&db, &["asset_1", "asset_2"]);
        native
            .register_space(&space_a, EmbeddingSpaceState::Building)
            .await
            .unwrap();
        native
            .index_embedding_vector(
                &record("asset_1", 3, "managed"),
                &unit(&[0.0, 1.0, 0.0]),
                Some(space_a.id.as_str()),
            )
            .await
            .unwrap();
        // A write that bypassed the search table (another process, an older build): only the chunk rows changed.
        session(&db, |conn| {
            conn.execute(&format!("DELETE FROM {CHUNKS_TABLE} WHERE asset_id = 'asset_1'"), [])
                .map_err(sql_err)?;
            Ok(())
        })
        .unwrap();
        fallback
            .index_embedding_vector(
                &record("asset_2", 3, "managed"),
                &unit(&[1.0, 0.0, 0.0]),
                Some(space_a.id.as_str()),
            )
            .await
            .unwrap();

        let restarted = index(&db, true);
        let hits = restarted
            .search_vectors(&unit(&[1.0, 0.0, 0.0]), 10, None, Some(space_a.id.as_str()))
            .await
            .unwrap();
        assert_eq!(ids(&hits), vec!["asset_2"]);
    }

    #[tokio::test]
    async fn the_flip_retires_the_old_space_and_drops_its_rows() {
        for mode in MODES {
            let (_dir, db) = test_db();
            let index = index(&db, mode);
            let (space_a, space_b) = (space("model-a", 3), space("model-b", 3));
            add_assets(&db, &["asset_1"]);
            index
                .register_space(&space_a, EmbeddingSpaceState::Building)
                .await
                .unwrap();
            assert!(index.activate_space(&space_a.id).await.unwrap().is_empty());
            index
                .index_embedding_vector(
                    &record("asset_1", 3, "managed"),
                    &unit(&[1.0, 0.0, 0.0]),
                    Some(space_a.id.as_str()),
                )
                .await
                .unwrap();
            index
                .search_vectors(&unit(&[1.0, 0.0, 0.0]), 1, None, Some(space_a.id.as_str()))
                .await
                .unwrap();
            index
                .register_space(&space_b, EmbeddingSpaceState::Building)
                .await
                .unwrap();
            index
                .index_embedding_vector(
                    &record("asset_1", 3, "managed"),
                    &unit(&[0.0, 1.0, 0.0]),
                    Some(space_b.id.as_str()),
                )
                .await
                .unwrap();
            assert_eq!(index.active_space_id().await.unwrap(), Some(space_a.id.clone()));

            let dropped = index.activate_space(&space_b.id).await.unwrap();

            assert_eq!(dropped, vec![space_a.id.clone()]);
            assert_eq!(index.active_space_id().await.unwrap(), Some(space_b.id.clone()));
            assert_eq!(
                index.space_state(&space_a.id).await.unwrap(),
                Some(EmbeddingSpaceState::Retired)
            );
            assert!(
                index
                    .search_vectors(&unit(&[1.0, 0.0, 0.0]), 5, None, Some(space_a.id.as_str()))
                    .await
                    .unwrap()
                    .is_empty()
            );
            let chunks_sql = format!("SELECT COUNT(*) FROM {CHUNKS_TABLE} WHERE space_id = ?");
            assert_eq!(count_rows(&db, &chunks_sql, &[space_a.id.as_str()]), 0);
            assert_eq!(
                count_rows(
                    &db,
                    "SELECT COUNT(*) FROM asset_embeddings WHERE space_id = ?",
                    &[space_a.id.as_str()]
                ),
                0
            );
            assert_eq!(
                count_rows(&db, "SELECT COUNT(*) FROM embedding_spaces WHERE state = 'active'", &[]),
                1
            );
            assert!(!table_present(&db, &vec_table_name(&space_a.id)));
            assert_eq!(
                ids(&index
                    .search_vectors(&unit(&[0.0, 1.0, 0.0]), 5, None, None)
                    .await
                    .unwrap()),
                vec!["asset_1"]
            );
            // Re-registering a retired space starts a new build; activating the active space is a no-op.
            index
                .register_space(&space_a, EmbeddingSpaceState::Building)
                .await
                .unwrap();
            assert_eq!(
                index.space_state(&space_a.id).await.unwrap(),
                Some(EmbeddingSpaceState::Building)
            );
            assert!(index.activate_space(&space_b.id).await.unwrap().is_empty());
            assert_eq!(index.registered_space_ids(false).await.unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn activating_a_managed_space_drops_legacy_vectors() {
        let (_dir, db) = test_db();
        let index = SQLiteVecSearchIndex::new(
            db.clone(),
            clock(),
            SQLiteVecSearchIndexOptions {
                dimensions: Some(3),
                prefer_sqlite_vec: false,
                ..Default::default()
            },
        )
        .unwrap();
        add_assets(&db, &["asset_1"]);
        index
            .index_embedding_vector(&record("asset_1", 3, "mock"), &unit(&[1.0, 0.0, 0.0]), None)
            .await
            .unwrap();
        let hits = index
            .search_vectors(&unit(&[1.0, 0.0, 0.0]), 1, Some("mock"), None)
            .await
            .unwrap();
        assert_eq!(ids(&hits), vec!["asset_1"]);
        let space_a = space("model-a", 3);
        index
            .register_space(&space_a, EmbeddingSpaceState::Building)
            .await
            .unwrap();

        let dropped = index.activate_space(&space_a.id).await.unwrap();

        assert_eq!(dropped, vec!["legacy:mock/3".to_string()]);
        assert!(
            index
                .search_vectors(&unit(&[1.0, 0.0, 0.0]), 1, Some("mock"), None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn legacy_vectors_move_into_their_legacy_space() {
        let (_dir, db) = test_db();
        add_assets(&db, &["asset_old"]);
        let legacy = unit(&[0.0, 0.0, 1.0]);
        session(&db, |conn| {
            conn.execute(
                "CREATE TABLE asset_embedding_vectors_fallback (embedding_id TEXT PRIMARY KEY, vector BLOB NOT NULL)",
                [],
            )
            .map_err(sql_err)?;
            conn.execute(
                "INSERT INTO asset_embeddings (id, asset_id, provider, vector_ref, dimensions, created_at, space_id)
                 VALUES ('emb_old', 'asset_old', 'mock', 'mock:old', 3, '2026-01-01 12:00:00+00:00', 'legacy:mock/3')",
                [],
            )
            .map_err(sql_err)?;
            conn.execute(
                "INSERT INTO asset_embedding_vectors_fallback (embedding_id, vector) VALUES ('emb_old', ?1)",
                params![pack_vector(&legacy)],
            )
            .map_err(sql_err)?;
            Ok(())
        })
        .unwrap();

        let index = SQLiteVecSearchIndex::new(
            db.clone(),
            clock(),
            SQLiteVecSearchIndexOptions {
                dimensions: Some(3),
                prefer_sqlite_vec: false,
                ..Default::default()
            },
        )
        .unwrap();
        let hits = index.search_vectors(&legacy, 5, Some("mock"), None).await.unwrap();

        assert_eq!(ids(&hits), vec!["asset_old"]);
        assert_eq!(hits[0].space_id, "legacy:mock/3");
        assert!(!table_present(&db, "asset_embedding_vectors_fallback"));
    }

    #[tokio::test]
    async fn remove_asset_clears_every_space() {
        for mode in MODES {
            let (_dir, db) = test_db();
            let index = index(&db, mode);
            let (space_a, space_b) = (space("model-a", 3), space("model-b", 3));
            add_assets(&db, &["asset_1", "asset_2"]);
            for target in [&space_a, &space_b] {
                index
                    .register_space(target, EmbeddingSpaceState::Building)
                    .await
                    .unwrap();
                index
                    .index_embedding_vector(
                        &record("asset_1", 3, "managed"),
                        &unit(&[1.0, 0.0, 0.0]),
                        Some(target.id.as_str()),
                    )
                    .await
                    .unwrap();
                index
                    .index_embedding_vector(
                        &record("asset_2", 3, "managed"),
                        &unit(&[0.0, 1.0, 0.0]),
                        Some(target.id.as_str()),
                    )
                    .await
                    .unwrap();
            }

            index.remove_asset("asset_1", Some(space_b.id.as_str())).await.unwrap();
            let hits = index
                .search_vectors(&unit(&[1.0, 0.0, 0.0]), 5, None, Some(space_b.id.as_str()))
                .await
                .unwrap();
            assert_eq!(ids(&hits), vec!["asset_2"]);
            let both: HashSet<String> = ["asset_1", "asset_2"].iter().map(|id| id.to_string()).collect();
            let asked: Vec<String> = both.iter().cloned().collect();
            assert_eq!(index.assets_with_vectors(&space_a.id, &asked).await.unwrap(), both);

            index.remove_asset("asset_1", None).await.unwrap();

            let only_two: HashSet<String> = ["asset_2".to_string()].into_iter().collect();
            assert_eq!(index.assets_with_vectors(&space_a.id, &asked).await.unwrap(), only_two);
            assert_eq!(index.count_assets(&space_a.id).await.unwrap(), 1);
            assert_eq!(
                count_rows(
                    &db,
                    "SELECT COUNT(*) FROM asset_embeddings WHERE asset_id = 'asset_1'",
                    &[]
                ),
                0
            );
            index.drop_space(&space_a.id).await.unwrap();
            assert_eq!(index.count_assets(&space_a.id).await.unwrap(), 0);
            assert!(!table_present(&db, &vec_table_name(&space_a.id)));
        }
    }

    #[tokio::test]
    async fn vectors_must_match_the_space_dimensions() {
        let (_dir, db) = test_db();
        let index = index(&db, false);
        let space_a = space("model-a", 3);
        add_assets(&db, &["asset_1"]);
        let error = index
            .index_embedding_vector(
                &record("asset_1", 3, "managed"),
                &unit(&[1.0, 0.0]),
                Some(space_a.id.as_str()),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("dimensions"));
        let error = index
            .index_embedding_vector(
                &record("asset_1", 4, "managed"),
                &unit(&[1.0, 0.0, 0.0, 0.0]),
                Some(space_a.id.as_str()),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("record dimensions do not match"));
        let error = index
            .search_vectors(&unit(&[1.0, 0.0]), 1, None, Some(space_a.id.as_str()))
            .await
            .unwrap_err();
        assert!(error.message.contains("dimensions"));
    }

    #[tokio::test]
    async fn fallback_inserts_metadata_and_searches_nearest_vector() {
        let (_dir, db) = test_db();
        add_assets(&db, &["asset_1", "asset_2"]);
        let index = SQLiteVecSearchIndex::new(
            db.clone(),
            clock(),
            SQLiteVecSearchIndexOptions {
                dimensions: Some(3),
                prefer_sqlite_vec: false,
                ..Default::default()
            },
        )
        .unwrap();
        let mut first = record("asset_1", 3, "mock");
        first.id = "emb_1".to_string();
        let mut second = record("asset_2", 3, "mock");
        second.id = "emb_2".to_string();
        index
            .index_embedding_vector(&first, &[1.0, 0.0, 0.0], None)
            .await
            .unwrap();
        index
            .index_embedding_vector(&second, &[0.0, 1.0, 0.0], None)
            .await
            .unwrap();
        let hits = index
            .search_vectors(&[0.9, 0.1, 0.0], 2, Some("mock"), None)
            .await
            .unwrap();

        assert_eq!(ids(&hits), vec!["asset_1", "asset_2"]);
        assert!(hits[0].score > hits[1].score);
        assert_eq!(count_rows(&db, "SELECT COUNT(*) FROM asset_embeddings", &[]), 2);

        index.remove_asset("asset_1", None).await.unwrap();
        assert_eq!(
            ids(&index.search_vectors(&[1.0, 0.0, 0.0], 2, None, None).await.unwrap()),
            vec!["asset_2"]
        );
    }

    #[tokio::test]
    async fn stored_embeddings_returns_valid_chunks_per_space() {
        let (_dir, db) = test_db();
        let index = index(&db, false);
        let space_a = space("model-a", 3);
        add_assets(&db, &["asset_1"]);
        let pages = [Some(4), None];
        index
            .index_chunks(
                &record("asset_1", 3, "managed"),
                &[unit(&[1.0, 0.0, 0.0]), unit(&[0.0, 1.0, 0.0])],
                Some(space_a.id.as_str()),
                Some(&pages[..]),
                false,
            )
            .await
            .unwrap();
        let stored = session(&db, |conn| {
            stored_embeddings(conn, &["asset_1".to_string(), "missing".to_string()])
        })
        .unwrap();
        let embeddings = &stored["asset_1"];
        assert_eq!(embeddings.len(), 1);
        assert_eq!(embeddings[0].space_id, space_a.id);
        assert_eq!(embeddings[0].chunks.len(), 2);
        assert_eq!(embeddings[0].chunks[0].page, Some(4));
        assert_eq!(embeddings[0].chunks[1].page, None);
        assert!(!stored.contains_key("missing"));
    }
}

impl ChunkVectorLike for bento_ports::indexing::ChunkVector {
    fn chunk_no(&self) -> i64 {
        self.chunk_no
    }

    fn page(&self) -> Option<i64> {
        self.page
    }

    fn vector(&self) -> &[f64] {
        &self.vector
    }
}

#[async_trait::async_trait]
impl bento_ports::indexing::EmbeddingVectorIndexPort for SQLiteVecSearchIndex {
    async fn index_embedding_vector(&self, record: &EmbeddingRecord, vector: &[f64]) -> Result<(), DomainError> {
        SQLiteVecSearchIndex::index_embedding_vector(self, record, vector, None).await
    }
}

#[async_trait::async_trait]
impl bento_ports::indexing::ChunkVectorIndexPort for SQLiteVecSearchIndex {
    async fn index_chunk_vectors(
        &self,
        space_id: &str,
        record: &EmbeddingRecord,
        chunks: &[bento_ports::indexing::ChunkVector],
    ) -> Result<(), DomainError> {
        SQLiteVecSearchIndex::index_chunk_vectors(self, space_id, record, chunks).await
    }
}

#[async_trait::async_trait]
impl bento_ports::indexing::ActiveSpacePort for SQLiteVecSearchIndex {
    async fn active_space_id(&self) -> Result<Option<String>, DomainError> {
        SQLiteVecSearchIndex::active_space_id(self).await
    }
}

#[async_trait::async_trait]
impl bento_ports::indexing::SpaceVectorsPort for SQLiteVecSearchIndex {
    async fn assets_with_vectors(&self, space_id: &str, asset_ids: &[String]) -> Result<HashSet<String>, DomainError> {
        SQLiteVecSearchIndex::assets_with_vectors(self, space_id, asset_ids).await
    }
}

#[async_trait::async_trait]
impl bento_ports::models::EmbeddingSpacesPort for SQLiteVecSearchIndex {
    async fn active_space_id(&self) -> Result<Option<String>, DomainError> {
        SQLiteVecSearchIndex::active_space_id(self).await
    }

    async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError> {
        SQLiteVecSearchIndex::space_state(self, space_id).await
    }

    async fn activate_space(&self, space_id: &str) -> Result<Vec<String>, DomainError> {
        SQLiteVecSearchIndex::activate_space(self, space_id).await
    }
}

#[async_trait::async_trait]
impl bento_ports::models::EmbeddingSpaceRegistryPort for SQLiteVecSearchIndex {
    async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError> {
        SQLiteVecSearchIndex::space_state(self, space_id).await
    }

    /// Default `state = EmbeddingSpaceState.BUILDING`.
    async fn register_space(&self, space: &EmbeddingSpace) -> Result<(), DomainError> {
        SQLiteVecSearchIndex::register_space(self, space, EmbeddingSpaceState::Building).await
    }
}

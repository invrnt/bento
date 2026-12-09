//! Chunk vector contract (the adapter half: chunk order and pages,
//! retiring a space) and `vec_tables_are_named_per_space` of the synced embedding space.
//! The indexing-service half lives in `bento-infrastructure/tests/search_chunk_vectors.rs`.

use super::tests::{record, space, unit};
use super::*;
use crate::search::sqlite_fts::tests::{add_assets, clock, test_db};
use bento_domain::smart_search::space_id_for;
use bento_ports::indexing::ChunkVector;

fn fallback_index(db: &Database) -> SQLiteVecSearchIndex {
    SQLiteVecSearchIndex::new(
        db.clone(),
        clock(),
        SQLiteVecSearchIndexOptions {
            prefer_sqlite_vec: false,
            ..Default::default()
        },
    )
    .unwrap()
}

/// `(asset_id, chunk_no, page)` of a space, ordered by asset and chunk.
fn chunk_rows(db: &Database, space_id: &str) -> Vec<(String, i64, Option<i64>)> {
    session(db, |conn| {
        let mut statement = conn
            .prepare(&format!(
                "SELECT asset_id, chunk_no, page FROM {CHUNKS_TABLE} WHERE space_id = ?1 ORDER BY asset_id, chunk_no"
            ))
            .map_err(sql_err)?;
        let rows = statement
            .query_map(params![space_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })
            .map_err(sql_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err)
    })
    .unwrap()
}

#[tokio::test]
async fn chunk_vectors_keep_their_pages_and_are_stored_in_chunk_order() {
    let (_dir, db) = test_db();
    let index = fallback_index(&db);
    let target = space("model-a", 3);
    add_assets(&db, &["asset_pages"]);
    let chunks = vec![
        ChunkVector {
            chunk_no: 1,
            page: Some(2),
            vector: unit(&[0.0, 1.0, 0.0]),
        },
        ChunkVector {
            chunk_no: 0,
            page: Some(1),
            vector: unit(&[1.0, 0.0, 0.0]),
        },
    ];

    index
        .index_chunk_vectors(&target.id, &record("asset_pages", 3, "managed"), &chunks)
        .await
        .unwrap();

    assert_eq!(
        chunk_rows(&db, &target.id),
        vec![
            ("asset_pages".to_string(), 0, Some(1)),
            ("asset_pages".to_string(), 1, Some(2))
        ]
    );
    let best = index
        .search_vectors(&unit(&[0.0, 1.0, 0.0]), 1, None, Some(target.id.as_str()))
        .await
        .unwrap();
    assert_eq!(best[0].chunk_no, 1);
}

#[tokio::test]
async fn retire_space_drops_its_vectors_and_keeps_other_spaces() {
    let (_dir, db) = test_db();
    let index = fallback_index(&db);
    let (target, other) = (space("model-a", 3), space("model-b", 3));
    add_assets(&db, &["asset_1"]);
    index
        .register_space(&target, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    index
        .register_space(&other, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    index.activate_space(&target.id).await.unwrap();
    let vector = unit(&[1.0, 0.0, 0.0]);
    for space_id in [&target.id, &other.id] {
        index
            .index_embedding_vector(&record("asset_1", 3, "managed"), &vector, Some(space_id.as_str()))
            .await
            .unwrap();
    }
    assert_eq!(
        index.registered_space_ids(false).await.unwrap(),
        vec![target.id.clone(), other.id.clone()]
    );

    index.retire_space(&target.id).await.unwrap();

    assert!(chunk_rows(&db, &target.id).is_empty());
    assert_eq!(chunk_rows(&db, &other.id), vec![("asset_1".to_string(), 0, None)]);
    assert_eq!(
        index.space_state(&target.id).await.unwrap(),
        Some(EmbeddingSpaceState::Retired)
    );
    assert_eq!(index.active_space_id().await.unwrap(), None);
    assert_eq!(index.registered_space_ids(false).await.unwrap(), vec![other.id.clone()]);
    assert_eq!(
        index.registered_space_ids(true).await.unwrap(),
        vec![target.id.clone(), other.id.clone()]
    );
    // A later activation brings it back as `building`.
    index
        .register_space(&target, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    assert_eq!(
        index.space_state(&target.id).await.unwrap(),
        Some(EmbeddingSpaceState::Building)
    );
}

#[test]
fn vec_tables_are_named_per_space() {
    let revision = "6ea3e3a309d12a4779cfda98b8c19800d2d5da71";
    let four = space_id_for("embeddinggemma-2-q8_0", revision, 4);
    let eight = space_id_for("embeddinggemma-2-q8_0", revision, 8);

    assert!(vec_table_name(&four).starts_with("asset_embedding_vec_"));
    assert_eq!(vec_table_name(&four).len(), "asset_embedding_vec_".len() + 8);
    assert_ne!(vec_table_name(&four), vec_table_name(&eight));
    assert_eq!(vec_table_name(&four), vec_table_name(&four));
}

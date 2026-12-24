//! Peer vector spaces (synced vectors and embedding spaces over a real
//! catalog) and the adapter half of the synced embedding space.

use super::*;
use crate::search::sqlite_fts::tests::{add_assets, clock, test_db};
use crate::search::sqlite_vec::tests::{space, unit};
use crate::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions, vec_table_name};
use bento_domain::smart_search::{EmbeddingSpaceState, space_id_for};
use bento_domain::sync_codec::encode_vector;
use bento_domain::sync_index::embedding_fields;

fn vector_index(db: &Database, sqlite_vec: bool) -> SQLiteVecSearchIndex {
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

fn chunk_spaces(db: &Database, asset_id: &str) -> Vec<String> {
    let mut spaces: Vec<String> = db
        .with_conn(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT DISTINCT space_id FROM {CHUNKS_TABLE} WHERE asset_id = ?1"
            ))?;
            let rows = statement.query_map([asset_id], |row| row.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap();
    spaces.sort();
    spaces
}

fn table_exists(db: &Database, name: &str) -> bool {
    db.with_conn(|conn| {
        let mut statement = conn.prepare("SELECT 1 FROM sqlite_master WHERE name = ?1")?;
        Ok(statement.exists([name])?)
    })
    .unwrap()
}

fn hit_ids(hits: &[crate::search::sqlite_vec::VectorSearchHit]) -> Vec<&str> {
    hits.iter().map(|hit| hit.asset_id.as_str()).collect()
}

fn read_embedding(db: &Database, data: &AssetIndexData, asset_id: &str) -> Value {
    let read = db
        .with_conn(|conn| Ok(data.read(conn, &[asset_id.to_string()])))
        .unwrap()
        .unwrap();
    read[asset_id]["embedding"].clone()
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

#[tokio::test]
async fn peer_vectors_of_the_active_space_are_indexed_and_others_only_stored() {
    for use_sqlite_vec in [false, true] {
        let (_dir, db) = test_db();
        let vectors = vector_index(&db, use_sqlite_vec);
        let data = AssetIndexData::new(db.clone(), clock(), Some(3), None, None);
        let (active, foreign) = (space("model-a", 3), space("model-b", 3));
        let query = unit(&[1.0, 0.0, 0.0]);
        add_assets(&db, &["asset_same", "asset_foreign"]);
        vectors
            .register_space(&active, EmbeddingSpaceState::Building)
            .await
            .unwrap();
        vectors.activate_space(&active.id).await.unwrap();

        data.write(
            "asset_same",
            &embedding_fields("managed", 3, &query, Some(active.id.as_str()), None, None),
        )
        .await
        .unwrap();
        data.write(
            "asset_foreign",
            &embedding_fields("managed", 3, &query, Some(foreign.id.as_str()), None, None),
        )
        .await
        .unwrap();

        let hits = vectors.search_vectors(&query, 10, None, None).await.unwrap();
        assert_eq!(hit_ids(&hits), vec!["asset_same"]);
        assert_eq!(chunk_spaces(&db, "asset_foreign"), vec![foreign.id.clone()]); // stored, not searched
        if use_sqlite_vec {
            assert!(table_exists(&db, &vec_table_name(&active.id)));
            assert!(!table_exists(&db, &vec_table_name(&foreign.id)));
        }

        // Switching to the peer's space later makes its stored vectors searchable.
        vectors
            .register_space(&foreign, EmbeddingSpaceState::Building)
            .await
            .unwrap();
        vectors.activate_space(&foreign.id).await.unwrap();
        let hits = vectors.search_vectors(&query, 10, None, None).await.unwrap();
        assert_eq!(hit_ids(&hits), vec!["asset_foreign"]);
    }
}

#[tokio::test]
async fn old_peers_without_space_are_stored_as_an_unknown_space() {
    let (_dir, db) = test_db();
    let vectors = vector_index(&db, false);
    let data = AssetIndexData::new(db.clone(), clock(), Some(3), Some("mock".to_string()), None);
    let query = unit(&[1.0, 0.0, 0.0]);
    add_assets(&db, &["asset_old_peer"]);
    let old_op = object(json!({
        "embedding": {"provider": "mock", "dimensions": 3, "vector_b64_f32": encode_vector(&query)}
    }));

    data.write("asset_old_peer", &old_op).await.unwrap();

    assert_eq!(
        chunk_spaces(&db, "asset_old_peer"),
        vec![unknown_peer_space_id("mock", 3)]
    );
    assert!(
        vectors
            .search_vectors(&query, 10, Some("mock"), None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(vectors.search_vectors(&query, 10, None, None).await.unwrap().is_empty());
    // The read-back does not invent a space for it.
    let embedding = read_embedding(&db, &data, "asset_old_peer");
    assert!(embedding.get("space").is_none());
}

#[tokio::test]
async fn without_a_managed_space_the_legacy_provider_space_is_the_active_one() {
    let (_dir, db) = test_db();
    let vectors = vector_index(&db, false);
    let data = AssetIndexData::new(db.clone(), clock(), Some(3), Some("mock".to_string()), None);
    let query = unit(&[0.0, 1.0, 0.0]);
    add_assets(&db, &["asset_mock", "asset_other"]);
    assert_eq!(
        data.local_active_space_id().await.unwrap().as_deref(),
        Some("legacy:mock/3")
    );

    data.write("asset_mock", &embedding_fields("mock", 3, &query, None, None, None))
        .await
        .unwrap();
    data.write("asset_other", &embedding_fields("other", 3, &query, None, None, None))
        .await
        .unwrap();

    let hits = vectors.search_vectors(&query, 10, Some("mock"), None).await.unwrap();
    assert_eq!(hit_ids(&hits), vec!["asset_mock"]);
    assert_eq!(chunk_spaces(&db, "asset_other"), vec!["legacy:other/3".to_string()]);

    // No legacy provider and no managed space: nothing is the active space, everything is stored only.
    let bare = AssetIndexData::new(db.clone(), clock(), None, None, None);
    assert_eq!(bare.local_active_space_id().await.unwrap(), None);
}

#[tokio::test]
async fn read_back_publishes_the_active_space_with_every_chunk() {
    let (_dir, db) = test_db();
    let vectors = vector_index(&db, false);
    let data = AssetIndexData::new(db.clone(), clock(), Some(3), None, None);
    let (active, foreign) = (space("model-a", 3), space("model-b", 3));
    let chunks = vec![unit(&[1.0, 0.0, 0.0]), unit(&[0.0, 1.0, 0.0])];
    add_assets(&db, &["asset_1"]);
    vectors
        .register_space(&active, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    vectors.activate_space(&active.id).await.unwrap();
    data.write(
        "asset_1",
        &embedding_fields("managed", 3, &chunks[0], Some(foreign.id.as_str()), None, None),
    )
    .await
    .unwrap();
    let pages = [Some(1), Some(2)];
    let fields = embedding_fields(
        "managed",
        3,
        &chunks[0],
        Some(active.id.as_str()),
        Some(&chunks),
        Some(&pages),
    );
    data.write("asset_1", &fields).await.unwrap();

    let indexed = db.with_conn(|conn| Ok(data.indexed_asset_ids(conn))).unwrap().unwrap();
    assert_eq!(indexed, vec!["asset_1".to_string()]);
    let embedding = read_embedding(&db, &data, "asset_1");

    assert_eq!(embedding["space"], json!(active.id));
    assert_eq!(embedding["vector_b64_f32"], json!(encode_vector(&chunks[0])));
    let items: Vec<(i64, Option<i64>, String)> = embedding["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["chunk_no"].as_i64().unwrap(),
                item["page"].as_i64(),
                item["vector_b64_f32"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        items,
        vec![
            (0, Some(1), encode_vector(&chunks[0])),
            (1, Some(2), encode_vector(&chunks[1])),
        ]
    );

    // A cleared embedding removes the asset's vectors from every space.
    data.write("asset_1", &object(json!({"embedding": null})))
        .await
        .unwrap();
    assert!(chunk_spaces(&db, "asset_1").is_empty());
}

#[tokio::test]
async fn malformed_synced_vectors_are_skipped() {
    let (_dir, db) = test_db();
    let data = AssetIndexData::new(db.clone(), clock(), Some(3), None, None);
    add_assets(&db, &["asset_1"]);
    data.write(
        "asset_1",
        &object(json!({"embedding": {"provider": "mock", "dimensions": 3, "vector_b64_f32": "AAAA"}})),
    )
    .await
    .unwrap();
    data.write("asset_1", &object(json!({"embedding": {"provider": "mock"}})))
        .await
        .unwrap();
    assert!(chunk_spaces(&db, "asset_1").is_empty());
}

// Synced embedding space (the domain half is in `bento_domain::sync_index` tests).

fn managed_space(dims: i64) -> String {
    space_id_for(
        "embeddinggemma-2-q8_0",
        "6ea3e3a309d12a4779cfda98b8c19800d2d5da71",
        dims,
    )
}

#[test]
fn every_chunk_travels_with_its_page_and_parses_back() {
    let chunks = vec![
        vec![1.0, 0.0, 0.0, 0.0],
        vec![0.0, 1.0, 0.0, 0.0],
        vec![0.0, 0.0, 1.0, 0.0],
    ];
    let pages = [Some(1), Some(1), Some(2)];
    let space = managed_space(4);
    let fields = embedding_fields(
        "managed",
        4,
        &chunks[0],
        Some(space.as_str()),
        Some(&chunks),
        Some(&pages),
    );

    let parsed = parse_embedding(&fields["embedding"]).unwrap();

    assert_eq!(parsed.space_id, Some(managed_space(4)));
    assert_eq!(parsed.vectors, chunks);
    assert_eq!(parsed.pages, pages.to_vec());
}

#[test]
fn old_peers_without_space_are_an_unknown_space() {
    let old = json!({
        "provider": "mock",
        "dimensions": 2,
        "vector_b64_f32": encode_vector(&[1.0, 0.0]),
    });

    let parsed = parse_embedding(&old).unwrap();

    assert_eq!(parsed.space_id, None);
    assert_eq!(
        peer_vector_decision(Some("legacy:mock/2"), parsed.space_id.as_deref(), parsed.dimensions),
        PeerVectorDecision::StoreOnly
    );
    let unknown = unknown_peer_space_id("mock", 2);
    assert!(is_unknown_peer_space(&unknown) && unknown != "legacy:mock/2");
    assert_eq!(parse_space_id(&unknown).unwrap().2, 2);
}

#[test]
fn malformed_or_mismatched_spaces_are_unknown() {
    let four = managed_space(4);
    let value = json!(four.clone());
    assert_eq!(valid_space(Some(&value), 4), Some(four));
    assert_eq!(valid_space(Some(&value), 8), None); // the id says 4 dims
    assert_eq!(valid_space(Some(&json!("not-a-space")), 4), None);
    assert_eq!(valid_space(None, 4), None);
    assert_eq!(valid_space(Some(&Value::Null), 4), None);
    assert_eq!(valid_space(Some(&json!(unknown_peer_space_id("mock", 4))), 4), None);
}

#[tokio::test]
async fn the_index_of_an_unknown_asset_is_left_out() {
    let (_dir, db) = test_db();
    let data = AssetIndexData::new(db.clone(), clock(), Some(3), None, None);
    let mut fields = embedding_fields("managed", 3, &unit(&[1.0, 0.0, 0.0]), None, None, None);
    fields.insert("ocr_text".to_string(), json!("texto"));
    fields.insert("pdf_pages".to_string(), json!([{"page": 1, "text": "texto"}]));

    data.write("asset_nobody_sent", &fields).await.unwrap();
    assert!(chunk_spaces(&db, "asset_nobody_sent").is_empty());

    add_assets(&db, &["asset_nobody_sent"]);
    data.write("asset_nobody_sent", &fields).await.unwrap();
    assert_eq!(chunk_spaces(&db, "asset_nobody_sent").len(), 1);
}

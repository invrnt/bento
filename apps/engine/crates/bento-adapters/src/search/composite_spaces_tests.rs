//! Composite vector space (which space answers a query vector) and
//! relevance ranking (semantic floor and hybrid ranking with controlled cosines, no model).

use std::collections::BTreeSet;

use parking_lot::Mutex;
use serde_json::{Map, Value};

use super::*;
use crate::search::sqlite_fts::tests::{TestAsset, add_asset, clock, metadata_text_of, test_asset, test_db};
use crate::search::sqlite_vec::SQLiteVecSearchIndexOptions;
use crate::search::sqlite_vec::tests::{record, unit};
use bento_domain::indexing::ExtractedPage;
use bento_domain::smart_search::{EmbeddingSpaceState, Modality, parse_manifest, space_id_for};

fn space_with(model_id: &str, dims: i64, revision: &str) -> EmbeddingSpace {
    EmbeddingSpace {
        id: space_id_for(model_id, revision, dims),
        model_id: model_id.to_string(),
        revision: revision.to_string(),
        dims,
        modalities: [Modality::Text].into_iter().collect(),
    }
}

fn fallback_vectors(db: &Database) -> Arc<SQLiteVecSearchIndex> {
    Arc::new(
        SQLiteVecSearchIndex::new(
            db.clone(),
            clock(),
            SQLiteVecSearchIndexOptions {
                prefer_sqlite_vec: false,
                ..Default::default()
            },
        )
        .unwrap(),
    )
}

fn asset_ids(results: &SearchResults) -> Vec<String> {
    results
        .items
        .iter()
        .map(|item| item.asset_id.clone().unwrap_or_default())
        .collect()
}

// Composite vector space

/// The query side of `EmbeddingProviderPort`, serving one space; `failure` simulates a missing runtime.
struct QueryProvider {
    space: EmbeddingSpace,
    vector: Vector,
    enabled: Mutex<bool>,
    failure: Mutex<Option<String>>,
    queries: Mutex<Vec<String>>,
}

impl QueryProvider {
    fn new(space: EmbeddingSpace, vector: Vector) -> Arc<Self> {
        Arc::new(Self {
            space,
            vector,
            enabled: Mutex::new(true),
            failure: Mutex::new(None),
            queries: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl QueryEmbeddingProviderPort for QueryProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(*self.enabled.lock())
    }

    fn space(&self) -> EmbeddingSpace {
        self.space.clone()
    }

    async fn embed_query(&self, text: &str) -> Result<Vector, DomainError> {
        self.queries.lock().push(text.to_string());
        if let Some(message) = self.failure.lock().clone() {
            return Err(DomainError {
                code: "internal_error".to_string(),
                message,
                details: Default::default(),
            });
        }
        Ok(self.vector.clone())
    }
}

struct VectorLibrary {
    _dir: tempfile::TempDir,
    search: CompositeSearchIndex,
    vectors: Arc<SQLiteVecSearchIndex>,
}

/// `playa-atardecer.jpg` (`asset_beach`) and `recibo-cafe.pdf` (`asset_receipt`), indexed by name.
fn vector_library(provider: Arc<QueryProvider>) -> VectorLibrary {
    let (dir, db) = test_db();
    let fts = Arc::new(SQLiteFTSSearchIndex::new(db.clone(), clock()));
    let vectors = fallback_vectors(&db);
    let search = CompositeSearchIndex::new(
        db.clone(),
        clock(),
        fts.clone(),
        Some(vectors.clone()),
        Some(QueryEmbeddingProvider::Current(provider)),
    );
    for asset in [
        test_asset("asset_beach", "playa-atardecer.jpg"),
        test_asset("asset_receipt", "recibo-cafe.pdf"),
    ] {
        add_asset(&db, &asset);
        fts.index_metadata_text(&asset.id, &metadata_text_of(&asset)).unwrap();
    }
    VectorLibrary {
        _dir: dir,
        search,
        vectors,
    }
}

fn query_vector() -> Vector {
    unit(&[1.0, 0.0, 0.0, 0.0])
}

#[tokio::test]
async fn vector_hits_come_from_the_active_space_through_embed_query() {
    let active = space_with("model-a", 4, &"a".repeat(40));
    let provider = QueryProvider::new(active.clone(), query_vector());
    let library = vector_library(provider.clone());
    let vectors = &library.vectors;
    vectors
        .register_space(&active, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    vectors.activate_space(&active.id).await.unwrap();
    vectors
        .index_embedding_vector(
            &record("asset_beach", 4, "managed"),
            &query_vector(),
            Some(active.id.as_str()),
        )
        .await
        .unwrap();

    let results = library.search.search(&SearchQuery::new("olas oceano")).await.unwrap();

    assert_eq!(*provider.queries.lock(), vec!["olas oceano".to_string()]);
    assert_eq!(asset_ids(&results).first().map(String::as_str), Some("asset_beach"));
    assert!(results.items[0].match_reasons.contains(&MatchReason::Semantic));
}

#[tokio::test]
async fn search_falls_back_to_text_when_the_runtime_is_missing() {
    let active = space_with("model-a", 4, &"a".repeat(40));
    let provider = QueryProvider::new(active.clone(), query_vector());
    *provider.failure.lock() = Some("embedder.json missing".to_string());
    let library = vector_library(provider.clone());
    let vectors = &library.vectors;
    vectors
        .register_space(&active, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    vectors.activate_space(&active.id).await.unwrap();
    vectors
        .index_embedding_vector(
            &record("asset_beach", 4, "managed"),
            &query_vector(),
            Some(active.id.as_str()),
        )
        .await
        .unwrap();

    let results = library.search.search(&SearchQuery::new("recibo")).await.unwrap();

    assert_eq!(asset_ids(&results), vec!["asset_receipt"]);
    assert!(
        results
            .items
            .iter()
            .all(|item| !item.match_reasons.contains(&MatchReason::Semantic))
    );

    *provider.failure.lock() = None;
    *provider.enabled.lock() = false;
    let disabled = library.search.search(&SearchQuery::new("recibo")).await.unwrap();
    assert_eq!(asset_ids(&disabled), vec!["asset_receipt"]);
}

#[tokio::test]
async fn a_provider_serving_another_model_does_not_query_the_active_space() {
    let active = space_with("model-a", 4, &"a".repeat(40));
    let building = space_with("model-b", 4, &"b".repeat(40));
    let provider = QueryProvider::new(building.clone(), query_vector());
    let library = vector_library(provider);
    let vectors = &library.vectors;
    vectors
        .register_space(&active, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    vectors.activate_space(&active.id).await.unwrap();
    vectors
        .register_space(&building, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    vectors
        .index_embedding_vector(
            &record("asset_beach", 4, "managed"),
            &query_vector(),
            Some(active.id.as_str()),
        )
        .await
        .unwrap();
    vectors
        .index_embedding_vector(
            &record("asset_receipt", 4, "managed"),
            &query_vector(),
            Some(building.id.as_str()),
        )
        .await
        .unwrap();

    let results = library.search.search(&SearchQuery::new("olas oceano")).await.unwrap();

    // Neither the old space (other model) nor the space still being built answers: text search only.
    assert!(
        results
            .items
            .iter()
            .all(|item| !item.match_reasons.contains(&MatchReason::Semantic))
    );
}

#[tokio::test]
async fn a_larger_space_of_the_same_model_answers_the_active_space_by_truncation() {
    let active = space_with("model-a", 2, &"a".repeat(40));
    let building = space_with("model-a", 4, &"a".repeat(40));
    let provider = QueryProvider::new(building.clone(), unit(&[0.6, 0.0, 0.8, 0.0]));
    let library = vector_library(provider.clone());
    let vectors = &library.vectors;
    vectors
        .register_space(&active, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    vectors.activate_space(&active.id).await.unwrap();
    vectors
        .register_space(&building, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    let truncated = truncate_and_renormalize(&provider.vector, 2).unwrap();
    assert_eq!(truncated, vec![1.0, 0.0]);
    vectors
        .index_embedding_vector(
            &record("asset_beach", 2, "managed"),
            &truncated,
            Some(active.id.as_str()),
        )
        .await
        .unwrap();

    let results = library.search.search(&SearchQuery::new("olas oceano")).await.unwrap();

    assert_eq!(asset_ids(&results).first().map(String::as_str), Some("asset_beach"));
    assert!(results.items[0].match_reasons.contains(&MatchReason::Semantic));
}

// Relevance ranking: each file's vector sits at a chosen cosine from the query vector.

const DIMS: usize = 768;
const BUNDLED_MANIFEST: &str = include_str!("../../../bento-infrastructure/src/models/manifest.json");

/// The default managed model, with the floor and margin the tests are written against.
fn ranking_spec() -> ModelSpec {
    let data: Map<String, Value> = serde_json::from_str(BUNDLED_MANIFEST).unwrap();
    let (specs, default_id) = parse_manifest(&data).unwrap();
    let mut spec = specs.into_iter().find(|spec| spec.model_id == default_id).unwrap();
    spec.min_similarity = vec![(DIMS as i64, 0.60)];
    spec.similarity_margin = Some(0.15);
    spec
}

/// A unit vector whose dot product with the query vector (axis 0) is `cosine`.
fn at_cosine(cosine: f64, axis: usize) -> Vector {
    let mut vector = vec![0.0; DIMS];
    vector[0] = cosine;
    vector[axis] = (1.0 - cosine * cosine).max(0.0).sqrt();
    vector
}

/// The query side of the managed provider: a spec, its space and one query vector for every query.
struct RankingProvider {
    spec: ModelSpec,
    space: EmbeddingSpace,
}

#[async_trait]
impl QueryEmbeddingProviderPort for RankingProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    fn space(&self) -> EmbeddingSpace {
        self.space.clone()
    }

    async fn embed_query(&self, _text: &str) -> Result<Vector, DomainError> {
        Ok(at_cosine(1.0, 1))
    }

    fn spec(&self) -> Option<ModelSpec> {
        Some(self.spec.clone())
    }
}

struct File {
    name: &'static str,
    text: &'static str,
    /// `None`: no vector.
    cosine: Option<f64>,
}

fn file(name: &'static str, text: &'static str, cosine: f64) -> File {
    File {
        name,
        text,
        cosine: Some(cosine),
    }
}

fn text_file(name: &'static str, text: &'static str) -> File {
    File {
        name,
        text,
        cosine: None,
    }
}

type Hits = Vec<(String, BTreeSet<MatchReason>)>;

/// A fresh library of `files` (OCR off: images have no text row), searched once for `text`.
async fn search_library(files: &[File], text: &str, smart: bool) -> Hits {
    search_library_in(None, files, text, smart).await
}

/// `search_library` with every file inside a folder named `folder`.
async fn search_library_in(folder: Option<&str>, files: &[File], text: &str, smart: bool) -> Hits {
    let (_dir, db) = test_db();
    if let Some(name) = folder {
        session(&db, |conn| {
            conn.execute(
                "INSERT INTO folders (id, name, parent_id, created_at, updated_at)
                 VALUES ('folder_00', ?1, NULL, '2020-01-01T00:00:00+00:00', '2020-01-01T00:00:00+00:00')",
                params![name],
            )
            .map_err(sql_err)?;
            Ok(())
        })
        .unwrap();
    }
    let fts = Arc::new(SQLiteFTSSearchIndex::new(db.clone(), clock()));
    let vectors = fallback_vectors(&db);
    let spec = ranking_spec();
    let space = spec.space(Some(DIMS as i64), false).unwrap();
    vectors
        .register_space(&space, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    vectors.activate_space(&space.id).await.unwrap();
    for (index, file) in files.iter().enumerate() {
        let mut asset: TestAsset = test_asset(&format!("asset_{index:02}"), file.name);
        asset.mime_type = match file.name.rsplit('.').next().unwrap() {
            "pdf" => "application/pdf",
            "png" => "image/png",
            "txt" => "text/plain",
            other => panic!("unexpected extension {other}"),
        }
        .to_string();
        asset.folder_id = folder.map(|_| "folder_00".to_string());
        add_asset(&db, &asset);
        if asset.kind != "image" && !file.text.is_empty() {
            let page = ExtractedPage {
                text: file.text.to_string(),
                page_number: None,
            };
            fts.replace_document_text(&asset.id, &[page]).await.unwrap();
        }
        if let Some(cosine) = file.cosine {
            vectors
                .index_embedding_vector(
                    &record(&asset.id, DIMS as i64, "managed"),
                    &at_cosine(cosine, index + 2),
                    Some(space.id.as_str()),
                )
                .await
                .unwrap();
        }
    }
    let provider = smart.then(|| {
        QueryEmbeddingProvider::Current(Arc::new(RankingProvider {
            spec: spec.clone(),
            space: space.clone(),
        }))
    });
    let search = CompositeSearchIndex::new(db.clone(), clock(), fts, Some(vectors), provider);
    let mut query = SearchQuery::new(text);
    query.limit = 10;
    search
        .search(&query)
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|item| (item.title, item.match_reasons.into_iter().collect()))
        .collect()
}

fn titles(hits: &Hits) -> Vec<&str> {
    hits.iter().map(|(title, _)| title.as_str()).collect()
}

fn semantic(hits: &Hits) -> Vec<&str> {
    hits.iter()
        .filter(|(_, reasons)| reasons.contains(&MatchReason::Semantic))
        .map(|(title, _)| title.as_str())
        .collect()
}

#[tokio::test]
async fn vector_hits_below_the_floor_are_not_matches() {
    let files = [
        file("beach-vacation.txt", "Sun and sand.", 0.78),
        file("hotel-mallorca.txt", "Room with a sea view.", 0.70),
        file("phone-bill.txt", "Fibre and mobile.", 0.58), // below 0.60
        file("inventory.txt", "Boxes in the storage room.", 0.45),
    ];
    let hits = search_library(&files, "holiday by the sea", true).await;
    assert_eq!(titles(&hits), vec!["beach-vacation.txt", "hotel-mallorca.txt"]);
    assert_eq!(semantic(&hits), vec!["beach-vacation.txt", "hotel-mallorca.txt"]);
}

#[tokio::test]
async fn hits_far_below_the_best_one_are_dropped() {
    let files = [
        file("beach-vacation.txt", "Sun and sand.", 0.84),
        file("weak.txt", "Something else.", 0.66), // above the floor, 0.18 below the best
    ];
    let hits = search_library(&files, "holiday by the sea", true).await;
    assert_eq!(semantic(&hits), vec!["beach-vacation.txt"]);
}

#[tokio::test]
async fn a_nonsense_query_returns_no_semantic_hit() {
    let names = [
        "note-0.txt",
        "note-1.txt",
        "note-2.txt",
        "note-3.txt",
        "note-4.txt",
        "note-5.txt",
    ];
    let files: Vec<File> = names
        .iter()
        .enumerate()
        .map(|(n, name)| file(name, "Shopping list.", 0.40 + n as f64 * 0.03)) // 0.40 .. 0.55
        .collect();
    assert!(
        search_library(&files, "zzzz quantum chromodynamics", true)
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn stop_words_do_not_outrank_a_strong_semantic_hit() {
    let files = [
        file("ideas-regalos-navidad.txt", "Un libro y una bufanda.", 0.58), // «de» in i-de-as
        File {
            name: "endesa-recibo-abril.png", // «de» in en-de-sa
            text: "",
            cosine: Some(0.55),
        },
        file(
            "doc-2026-0601.pdf",
            "Denuncia por exceso de velocidad: 100 euros.",
            0.75,
        ),
    ];
    let hits = search_library(&files, "multa de velocidad", true).await;
    let found = titles(&hits);
    assert_eq!(found[0], "doc-2026-0601.pdf");
    assert!(!found.contains(&"ideas-regalos-navidad.txt") && !found.contains(&"endesa-recibo-abril.png"));
}

#[tokio::test]
async fn a_short_prefix_does_not_outrank_a_strong_semantic_hit() {
    let files = [
        file("receta-pasta-carbonara.pdf", "Guanciale, yemas y pecorino.", 0.52),
        file("nota-taller.txt", "Cambio de pastillas de freno.", 0.66),
    ];
    let hits = search_library(&files, "car brakes repair", true).await;
    assert_eq!(titles(&hits), vec!["nota-taller.txt"]);
}

#[tokio::test]
async fn a_file_name_only_match_ranks_below_a_strong_semantic_hit() {
    let files = [
        file("ticket-supermercado.png", "", 0.59),
        file("doc-2026-0601.pdf", "Denuncia por exceso de velocidad.", 0.68),
    ];
    let hits = search_library(&files, "speeding ticket", true).await;
    assert_eq!(titles(&hits), vec!["doc-2026-0601.pdf", "ticket-supermercado.png"]);
    // Still found by its name, not by meaning.
    assert_eq!(
        hits[1].1,
        BTreeSet::from([MatchReason::Filename, MatchReason::Metadata])
    );
}

#[tokio::test]
async fn body_text_beats_the_same_words_in_a_name() {
    let files = [
        file("presupuesto-reunion.txt", "Lista de la compra.", 0.62),
        file(
            "acta.txt",
            "Acta de la reunión de presupuesto del tercer trimestre.",
            0.62,
        ),
    ];
    let hits = search_library(&files, "reunión de presupuesto", true).await;
    assert_eq!(titles(&hits)[0], "acta.txt");
}

#[tokio::test]
async fn an_exact_file_name_is_still_found_first_with_smart_search_on() {
    let files = [
        file("endesa-recibo-abril.png", "", 0.50), // its name embeds far from the query
        file("factura-luz-enero.pdf", "Factura de electricidad.", 0.66),
        file("factura-luz-febrero.pdf", "Factura de electricidad.", 0.65),
    ];
    let hits = search_library(&files, "endesa", true).await;
    assert_eq!(titles(&hits)[0], "endesa-recibo-abril.png");
    let hits = search_library(&files, "endesa-recibo-abril.png", true).await;
    assert_eq!(titles(&hits)[0], "endesa-recibo-abril.png");
}

/// The reported case: the folder is named exactly like the query, and its files match by text, meaning and folder.
#[tokio::test]
async fn a_folder_named_like_the_query_ranks_above_its_files() {
    let files = [
        file("tema1.pdf", "Introducción a la contabilidad: el patrimonio.", 0.86),
        file("tema3.pdf", "Introducción a la contabilidad: las cuentas.", 0.84),
        file(
            "ensayo.pdf",
            "Origen, evolución e importancia de la contabilidad.",
            0.80,
        ),
    ];
    for smart in [true, false] {
        let hits = search_library_in(
            Some("Introducción a la contabilidad"),
            &files,
            "introducción a la contabilidad",
            smart,
        )
        .await;
        assert_eq!(
            titles(&hits)[0],
            "Introducción a la contabilidad",
            "smart search: {smart}"
        );
        assert_eq!(hits[0].1, BTreeSet::from([MatchReason::FolderName]));
        assert_eq!(hits.len(), 4);
    }
}

#[tokio::test]
async fn text_only_search_ignores_stop_words_and_short_prefixes() {
    let files = [
        text_file("ideas-regalos-navidad.txt", "Un libro y una bufanda."),
        text_file("receta-pasta-carbonara.pdf", "Guanciale, yemas y pecorino."),
        text_file("factura-luz-enero.pdf", "Compañía Eléctrica. Factura de electricidad."),
        text_file("apuntes.txt", "La contraseña wifi es Gaviota."),
    ];
    let hits = search_library(&files, "facturas de luz", false).await;
    assert_eq!(titles(&hits), vec!["factura-luz-enero.pdf"]);
    assert!(search_library(&files, "car", false).await.is_empty());
    let hits = search_library(&files, "carbo", false).await;
    assert_eq!(titles(&hits), vec!["receta-pasta-carbonara.pdf"]);
    // «del» is not in the text: FTS no longer requires it.
    let hits = search_library(&files, "contraseña del wifi", false).await;
    assert_eq!(titles(&hits), vec!["apuntes.txt"]);
    assert!(hits[0].1.contains(&MatchReason::IndexedText));
    // Inside quotes the stop words count again, in order.
    assert!(
        search_library(&files, "\"contraseña del wifi\"", false)
            .await
            .is_empty()
    );
    let hits = search_library(&files, "\"contraseña wifi\"", false).await;
    assert_eq!(titles(&hits), vec!["apuntes.txt"]);
    // A query made only of stop words still searches for them.
    let hits = search_library(&files, "de", false).await;
    assert!(titles(&hits).contains(&"factura-luz-enero.pdf"));
}

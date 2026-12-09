//! The provider against the in-process fake
//! llama-server (`runtime::llama_server_process::fake_llama_server`).

use super::*;
use crate::runtime::llama_server_process::fake_llama_server::{FakeConfig, FakeLlamaServer, fake_vector};
use bento_domain::smart_search::{UNSUPPORTED_MODALITY, parse_manifest};

const MANIFEST: &str = include_str!("../../../bento-infrastructure/src/models/manifest.json");
const KEY: &str = "unit-test-key";
const STARTED: &str = "2026-11-26T00:00:00+00:00";

/// `(EmbeddingGemma 2, Qwen3)` from the packaged manifest.
fn specs() -> (ModelSpec, ModelSpec) {
    let map = match serde_json::from_str::<Value>(MANIFEST).expect("json") {
        Value::Object(map) => map,
        _ => panic!("object"),
    };
    let mut specs = parse_manifest(&map).expect("manifest").0.into_iter();
    (specs.next().expect("eg2"), specs.next().expect("qwen"))
}

fn space(spec: &ModelSpec, dims: Option<i64>) -> EmbeddingSpace {
    spec.space(dims, false).expect("space")
}

fn fake(dims: usize) -> FakeLlamaServer {
    FakeLlamaServer::start(FakeConfig {
        api_key: Some(KEY.to_string()),
        dims,
        ..Default::default()
    })
}

fn key_file(dir: &Path) -> PathBuf {
    let path = dir.join("embedder.key");
    std::fs::write(&path, KEY).expect("key");
    path
}

fn endpoint(base_url: &str, space_id: &str, key: &Path) -> EndpointInfo {
    EndpointInfo {
        space_id: space_id.to_string(),
        base_url: base_url.to_string(),
        api_key_file: key.to_path_buf(),
        pid: None,
        started_at: STARTED.to_string(),
    }
}

fn nowhere() -> EndpointSource {
    Arc::new(|| None)
}

fn fixed(info: EndpointInfo) -> EndpointSource {
    Arc::new(move || Some(info.clone()))
}

fn provider_for(spec: &ModelSpec, fake: &FakeLlamaServer, dir: &Path, dims: Option<i64>) -> LlamaCppEmbeddingProvider {
    let space = space(spec, dims);
    let info = endpoint(fake.base_url(), &space.id, &key_file(dir));
    LlamaCppEmbeddingProvider::new(spec.clone(), space, fixed(info), Default::default()).expect("provider")
}

fn strings(inputs: Vec<Vec<Value>>) -> Vec<Vec<String>> {
    inputs
        .into_iter()
        .map(|batch| {
            batch
                .into_iter()
                .map(|item| item.as_str().expect("text input").to_string())
                .collect()
        })
        .collect()
}

/// JSON floats are parsed without `float_roundtrip`, so allow one ulp or so.
fn assert_close(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len());
    for (left, right) in actual.iter().zip(expected) {
        assert!((left - right).abs() < 1e-12, "{left} != {right}");
    }
}

#[tokio::test]
async fn query_prefix_key_and_model_on_the_wire() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    let provider = provider_for(&eg2, &fake, dir.path(), Some(512)); // a truncated space

    let vector = provider.embed_query("  fotos de la playa  ").await.expect("query");

    let sent = "task: search result | query: fotos de la playa";
    assert_eq!(strings(fake.state.embedding_inputs()), vec![vec![sent.to_string()]]);
    let request = &fake.state.embedding_requests()[0];
    assert_eq!(request.authorization.as_deref(), Some(format!("Bearer {KEY}").as_str()));
    assert_eq!(request.body["model"], Value::from(eg2.model_id.clone()));
    let expected = truncate_and_renormalize(&fake_vector(sent, 768), 512).expect("expected");
    assert_close(&vector, &expected);
}

#[tokio::test]
async fn document_prefix_uses_title_or_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    let provider = provider_for(&eg2, &fake, dir.path(), None);

    provider
        .embed_documents(&["Factura de la luz de marzo".to_string()], Some("luz_marzo.pdf"))
        .await
        .expect("titled");
    provider
        .embed_documents(&["Sin título".to_string()], None)
        .await
        .expect("untitled");

    assert_eq!(
        strings(fake.state.embedding_inputs()),
        vec![
            vec!["title: luz_marzo.pdf | text: Factura de la luz de marzo".to_string()],
            vec!["title: none | text: Sin título".to_string()],
        ]
    );
}

#[tokio::test]
async fn qwen_prefixes_and_no_client_eos() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_, qwen) = specs();
    let fake = fake(1024);
    let provider = provider_for(&qwen, &fake, dir.path(), None);

    provider.embed_query("recibo del agua").await.expect("query");
    provider
        .embed_documents(&["Canal de aguas municipal".to_string()], Some("agua.pdf"))
        .await
        .expect("documents");

    let inputs = strings(fake.state.embedding_inputs());
    assert_eq!(
        inputs,
        vec![
            vec!["Instruct: Given a search query, retrieve relevant files\nQuery:recibo del agua".to_string()],
            vec!["Canal de aguas municipal".to_string()],
        ]
    );
    assert!(inputs.iter().flatten().all(|text| !text.contains("<|endoftext|>")));
}

#[tokio::test]
async fn documents_are_sent_in_batches_of_eight_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    let provider = provider_for(&eg2, &fake, dir.path(), Some(512));
    let texts: Vec<String> = (0..19).map(|index| format!("fragmento {index}")).collect();

    let vectors = provider
        .embed_documents(&texts, Some("doc.txt"))
        .await
        .expect("documents");

    let sizes: Vec<usize> = fake.state.embedding_inputs().iter().map(Vec::len).collect();
    assert_eq!(sizes, vec![8, 8, 3]);
    assert_eq!(vectors.len(), 19);
    for (text, vector) in texts.iter().zip(&vectors) {
        let expected = fake_vector(&format!("title: doc.txt | text: {text}"), 768);
        assert_close(vector, &truncate_and_renormalize(&expected, 512).expect("expected"));
    }
}

#[tokio::test]
async fn matryoshka_truncation_renormalises() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    for dims in [768_i64, 256, 128] {
        let provider = provider_for(&eg2, &fake, dir.path(), Some(dims));
        let vectors = provider
            .embed_documents(&["hola".to_string()], None)
            .await
            .expect("documents");
        assert_eq!(vectors.len(), 1);
        assert_eq!(vectors[0].len(), dims as usize);
        let norm: f64 = vectors[0].iter().map(|value| value * value).sum();
        assert!((norm - 1.0).abs() < 1e-9);
    }
}

#[tokio::test]
async fn server_vector_shorter_than_space_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(64);
    let provider = provider_for(&eg2, &fake, dir.path(), None);

    let error = provider.embed_query("hola").await.expect_err("short vector");

    assert_eq!(error.code, EMBEDDING_SERVER_ERROR);
    assert!(error.message.contains("unusable vector"), "{}", error.message);
}

#[tokio::test]
async fn inputs_over_ubatch_are_rejected_before_sending() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    let provider = provider_for(&eg2, &fake, dir.path(), None);
    let too_long = "palabra ".repeat(800);
    assert!(estimate_tokens(&eg2.format_document(&too_long, None)) as i64 >= eg2.ubatch_tokens);

    let error = provider
        .embed_documents(&["corto".to_string(), too_long], None)
        .await
        .expect_err("too long");

    assert_eq!(error.code, EMBEDDING_INPUT_TOO_LONG);
    assert!(fake.state.embedding_requests().is_empty());
}

#[tokio::test]
async fn long_query_is_cut_to_fit_the_batch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    let provider = provider_for(&eg2, &fake, dir.path(), None);

    provider.embed_query(&"palabra ".repeat(2000)).await.expect("query");

    let inputs = strings(fake.state.embedding_inputs());
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].len(), 1);
    let sent = &inputs[0][0];
    assert!(sent.starts_with("task: search result | query: palabra"));
    assert!((estimate_tokens(sent) as i64) < eg2.ubatch_tokens);
}

#[tokio::test]
async fn wrong_key_is_a_server_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = FakeLlamaServer::start(FakeConfig {
        api_key: Some("the-real-key".to_string()),
        dims: 768,
        ..Default::default()
    });
    let provider = provider_for(&eg2, &fake, dir.path(), None);

    let error = provider.embed_query("hola").await.expect_err("401");

    assert_eq!(error.code, EMBEDDING_SERVER_ERROR);
    assert!(error.message.contains("401"), "{}", error.message);
}

#[tokio::test]
async fn server_error_carries_status_and_short_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = FakeLlamaServer::start(FakeConfig {
        api_key: Some(KEY.to_string()),
        dims: 768,
        embedding_status: 500,
        ..Default::default()
    });
    let provider = provider_for(&eg2, &fake, dir.path(), None);

    let error = provider
        .embed_documents(&["texto privado".to_string()], None)
        .await
        .expect_err("500");

    assert_eq!(error.code, EMBEDDING_SERVER_ERROR);
    assert!(error.message.contains("500: Injected failure"), "{}", error.message);
}

#[cfg(unix)]
#[tokio::test]
async fn unix_socket_endpoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Unix socket paths must stay short.
    let short = tempfile::Builder::new()
        .prefix("bento-t-")
        .tempdir_in("/tmp")
        .expect("short dir");
    let (eg2, _) = specs();
    let fake = FakeLlamaServer::start_unix(
        FakeConfig {
            api_key: Some(KEY.to_string()),
            dims: 768,
            ..Default::default()
        },
        &short.path().join("embedder.sock"),
    );
    assert!(fake.base_url().starts_with("http+unix://"));
    let provider = provider_for(&eg2, &fake, dir.path(), None);

    let vector = provider.embed_query("factura").await.expect("query");

    assert_eq!(vector.len(), 768); // the default space keeps EG2's native dims
    assert_eq!(
        fake.state.embedding_requests()[0].authorization.as_deref(),
        Some(format!("Bearer {KEY}").as_str())
    );
}

#[tokio::test]
async fn text_only_space_rejects_images() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    let provider = provider_for(&eg2, &fake, dir.path(), None);
    let image = dir.path().join("foto.jpg");
    std::fs::write(&image, b"\xff\xd8\xff").expect("image");

    let error = provider.embed_image(&image).await.expect_err("text only");

    assert_eq!(error.code, UNSUPPORTED_MODALITY);
    assert!(fake.state.requests().is_empty());
}

#[tokio::test]
async fn multimodal_space_sends_image_content_parts_without_prefix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let mut multimodal = eg2.clone();
    multimodal.modalities = [Modality::Text, Modality::Image].into_iter().collect();
    let fake = fake(768);
    let space = multimodal.space(None, true).expect("multimodal space");
    let info = endpoint(fake.base_url(), &space.id, &key_file(dir.path()));
    let provider =
        LlamaCppEmbeddingProvider::new(multimodal, space, fixed(info), Default::default()).expect("provider");
    let image = dir.path().join("preview.jpg");
    std::fs::write(&image, b"\xff\xd8\xffpreview").expect("image");

    let vector = provider.embed_image(&image).await.expect("image vector");

    assert_eq!(vector.len(), 768);
    let encoded = base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8\xffpreview");
    assert_eq!(
        fake.state.embedding_inputs(),
        vec![vec![json!({"content": [
            {"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{encoded}")}}
        ]})]]
    );
}

#[tokio::test]
async fn no_endpoint_means_unavailable() {
    let (eg2, _) = specs();
    let provider = LlamaCppEmbeddingProvider::new(eg2.clone(), space(&eg2, None), nowhere(), Default::default())
        .expect("provider");

    assert!(!provider.is_enabled().await.expect("enabled"));
    let error = provider.embed_query("hola").await.expect_err("unavailable");
    assert_eq!(error.code, EMBEDDING_MODEL_UNAVAILABLE);
}

#[tokio::test]
async fn endpoint_of_another_model_is_not_used() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, qwen) = specs();
    let info = endpoint("http://127.0.0.1:9", &space(&qwen, None).id, &key_file(dir.path()));
    let provider = LlamaCppEmbeddingProvider::new(eg2.clone(), space(&eg2, None), fixed(info), Default::default())
        .expect("provider");

    assert!(!provider.is_enabled().await.expect("enabled"));
}

#[tokio::test]
async fn endpoint_serving_other_dims_of_the_same_model_is_used() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    let info = endpoint(fake.base_url(), &space(&eg2, Some(768)).id, &key_file(dir.path()));
    let provider = LlamaCppEmbeddingProvider::new(eg2.clone(), space(&eg2, Some(256)), fixed(info), Default::default())
        .expect("provider");

    assert!(provider.is_enabled().await.expect("enabled"));
    assert_eq!(provider.embed_query("hola").await.expect("query").len(), 256);
}

#[tokio::test]
async fn connection_failure_asks_the_runtime_to_ensure_and_retries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let key = key_file(dir.path());
    let eg2_space = space(&eg2, None);
    // A socket path nobody listens on: connections fail, deterministically.
    let dead_url = format!("http+unix://{}", dir.path().join("dead.sock").display());
    let current = Arc::new(Mutex::new(endpoint(&dead_url, &eg2_space.id, &key)));
    let calls: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let live = fake(768);
    let ensure: EnsureEndpoint = {
        let (current, calls) = (current.clone(), calls.clone());
        let (live_url, space_id, key) = (live.base_url().to_string(), eg2_space.id.clone(), key.clone());
        Arc::new(move || {
            calls.lock().push("ensure");
            let info = endpoint(&live_url, &space_id, &key);
            *current.lock() = info.clone();
            Box::pin(async move { Ok::<_, DomainError>(info) }) as BoxFuture<'static, Result<EndpointInfo, DomainError>>
        })
    };
    let source: EndpointSource = {
        let current = current.clone();
        Arc::new(move || Some(current.lock().clone()))
    };
    let provider = LlamaCppEmbeddingProvider::new(
        eg2.clone(),
        eg2_space.clone(),
        source,
        LlamaCppEmbeddingProviderOptions {
            ensure: Some(ensure),
            ..Default::default()
        },
    )
    .expect("provider");

    let vectors = provider
        .embed_documents(&["uno".to_string(), "dos".to_string()], None)
        .await
        .expect("documents");

    assert_eq!(*calls.lock(), vec!["ensure"]);
    assert_eq!(vectors.len(), 2);
    let sizes: Vec<usize> = live.state.embedding_inputs().iter().map(Vec::len).collect();
    assert_eq!(sizes, vec![2]);
}

#[tokio::test]
async fn empty_documents_send_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, _) = specs();
    let fake = fake(768);
    let provider = provider_for(&eg2, &fake, dir.path(), None);

    assert!(provider.embed_documents(&[], None).await.expect("documents").is_empty());
    assert!(fake.state.requests().is_empty());
}

#[test]
fn space_must_belong_to_the_spec() {
    let (eg2, qwen) = specs();
    let error = LlamaCppEmbeddingProvider::new(eg2.clone(), space(&qwen, None), nowhere(), Default::default())
        .err()
        .expect("foreign space");
    assert!(error.message.contains("does not belong"), "{}", error.message);
    let error = LlamaCppEmbeddingProvider::new(
        eg2.clone(),
        space(&eg2, None),
        nowhere(),
        LlamaCppEmbeddingProviderOptions {
            batch_size: 9,
            ..Default::default()
        },
    )
    .err()
    .expect("batch size");
    assert!(error.message.contains("batch_size"), "{}", error.message);
}

#[tokio::test]
async fn model_served_by_the_runtime_wins_over_the_configured_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (eg2, qwen) = specs();
    let fake = fake(1024);
    let qwen_768 = space(&qwen, Some(768));
    let info = endpoint(fake.base_url(), &qwen_768.id, &key_file(dir.path()));
    let served: Arc<Mutex<Option<(ModelSpec, EmbeddingSpace)>>> = Arc::new(Mutex::new(None));
    let ensure: EnsureEndpoint = {
        let (served, info, qwen, qwen_768) = (served.clone(), info.clone(), qwen.clone(), qwen_768.clone());
        Arc::new(move || {
            // The status activated Qwen at 768 dims.
            *served.lock() = Some((qwen.clone(), qwen_768.clone()));
            let info = info.clone();
            Box::pin(async move { Ok::<_, DomainError>(info) }) as BoxFuture<'static, Result<EndpointInfo, DomainError>>
        })
    };
    let source: EndpointSource = {
        let (served, info) = (served.clone(), info.clone());
        Arc::new(move || served.lock().as_ref().map(|_| info.clone()))
    };
    let model_source: ModelSource = {
        let served = served.clone();
        Arc::new(move || served.lock().clone())
    };
    let provider = LlamaCppEmbeddingProvider::new(
        eg2.clone(),
        space(&eg2, None),
        source,
        LlamaCppEmbeddingProviderOptions {
            ensure: Some(ensure),
            model_source: Some(model_source),
            ..Default::default()
        },
    )
    .expect("provider");
    assert_eq!(provider.space(), space(&eg2, None));

    let vector = provider.embed_query("factura").await.expect("query");

    assert_eq!(
        strings(fake.state.embedding_inputs()),
        vec![vec![
            "Instruct: Given a search query, retrieve relevant files\nQuery:factura".to_string()
        ]]
    );
    assert_eq!(vector.len(), 768);
    assert_eq!(provider.space(), qwen_768);
    assert_eq!(provider.spec(), qwen);
}

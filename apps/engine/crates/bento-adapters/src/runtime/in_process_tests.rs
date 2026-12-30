//! The in-process runtime with a fake model loader, and the provider talking to it.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::embeddings::llama_cpp::{LlamaCppEmbeddingProvider, LlamaCppEmbeddingProviderOptions};
use bento_domain::smart_search::parse_manifest;
use bento_ports::providers::EmbeddingProviderPort;

const MANIFEST: &str = include_str!("../../../bento-infrastructure/src/models/manifest.json");

fn eg2() -> ModelSpec {
    let Value::Object(map) = serde_json::from_str::<Value>(MANIFEST).expect("json") else {
        panic!("object");
    };
    parse_manifest(&map).expect("manifest").0.remove(0)
}

/// Counts loads and live models; vectors are the text's bytes, padded to 768.
#[derive(Default)]
struct FakeLoader {
    loads: AtomicUsize,
    fail: bool,
}

struct FakeModel;

impl TextEmbedder for FakeModel {
    fn embed(&mut self, text: &str) -> Result<Vec<f32>, String> {
        let mut vector: Vec<f32> = text.bytes().take(768).map(f32::from).collect();
        vector.resize(768, 1.0);
        Ok(vector)
    }
}

impl TextEmbedderLoader for FakeLoader {
    fn load(&self, _weights: &Path, _threads: i32) -> Result<Box<dyn TextEmbedder>, String> {
        if self.fail {
            return Err("unsupported".to_string());
        }
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeModel))
    }
}

fn runtime(name: &str, loader: Arc<FakeLoader>, idle_seconds: u64) -> InProcessEmbeddingRuntime {
    InProcessEmbeddingRuntime::new(InProcessRuntimeOptions {
        name: name.to_string(),
        threads: 2,
        idle_seconds,
        loader,
    })
}

fn weights(dir: &Path) -> PathBuf {
    let path = dir.join("model.gguf");
    std::fs::write(&path, b"gguf").expect("weights");
    path
}

#[tokio::test]
async fn ensure_publishes_an_in_process_endpoint_and_the_provider_embeds_through_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let loader = Arc::new(FakeLoader::default());
    let runtime = runtime("test-provider", loader.clone(), 60);
    let spec = eg2();
    let space = spec.space(None, false).expect("space");
    let info = runtime
        .ensure(&spec, &space, &weights(dir.path()))
        .await
        .expect("ensure");
    assert_eq!(info.base_url, "bento-inproc://test-provider");
    assert_eq!(info.space_id, space.id);
    assert!(info.api_key_file.as_os_str().is_empty());
    assert!(EmbeddingRuntimePort::health(&runtime).await.expect("health"));
    // ensure again: same endpoint, no second load
    runtime
        .ensure(&spec, &space, &weights(dir.path()))
        .await
        .expect("again");
    assert_eq!(loader.loads.load(Ordering::SeqCst), 1);

    let source_info = info.clone();
    let provider = LlamaCppEmbeddingProvider::new(
        spec.clone(),
        space.clone(),
        Arc::new(move || Some(source_info.clone())),
        LlamaCppEmbeddingProviderOptions::default(),
    )
    .expect("provider");
    let vector = provider.embed_query("playa al atardecer").await.expect("query");
    assert_eq!(vector.len(), 768);
    let norm: f64 = vector.iter().map(|value| value * value).sum::<f64>().sqrt();
    assert!((norm - 1.0).abs() < 1e-9);
    // The query prefix reached the model: the first byte is 't' of "task: ...".
    assert!(vector[0] > vector[767]);

    runtime.stop().await;
    assert!(!EmbeddingRuntimePort::health(&runtime).await.expect("health"));
    assert!(provider.embed_query("playa").await.is_err());
}

#[tokio::test]
async fn a_model_that_cannot_load_fails_ensure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let loader = Arc::new(FakeLoader {
        fail: true,
        ..FakeLoader::default()
    });
    let runtime = runtime("test-fail", loader, 60);
    let spec = eg2();
    let space = spec.space(None, false).expect("space");
    let error = runtime.ensure(&spec, &space, &weights(dir.path())).await.unwrap_err();
    assert!(error.to_string().contains("could not start"), "{error}");
    assert!(runtime.endpoint().is_none());
    let missing = runtime
        .ensure(&spec, &space, &dir.path().join("none.gguf"))
        .await
        .unwrap_err();
    assert!(missing.to_string().contains("missing"), "{missing}");
}

#[tokio::test]
async fn the_model_is_released_when_idle_and_loaded_again_on_the_next_query() {
    let dir = tempfile::tempdir().expect("tempdir");
    let loader = Arc::new(FakeLoader::default());
    let runtime = runtime("test-idle", loader.clone(), 1);
    let spec = eg2();
    let space = spec.space(None, false).expect("space");
    let info = runtime
        .ensure(&spec, &space, &weights(dir.path()))
        .await
        .expect("ensure");
    assert!(runtime.model_loaded());
    tokio::time::sleep(Duration::from_millis(1700)).await;
    assert!(!runtime.model_loaded(), "released after the idle time");
    assert!(
        EmbeddingRuntimePort::health(&runtime).await.expect("health"),
        "still serving"
    );

    let (status, body) = post(&info.base_url, "/v1/embeddings", &json!({"input": ["a", "b"]}))
        .await
        .expect("registered");
    assert_eq!(status, 200);
    assert_eq!(body["data"].as_array().map(Vec::len), Some(2));
    assert_eq!(body["data"][1]["index"], 1);
    assert!(runtime.model_loaded());
    assert_eq!(loader.loads.load(Ordering::SeqCst), 2);
    runtime.stop().await;
}

#[tokio::test]
async fn requests_are_checked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let runtime = runtime("test-checks", Arc::new(FakeLoader::default()), 60);
    let spec = eg2();
    let space = spec.space(None, false).expect("space");
    let info = runtime
        .ensure(&spec, &space, &weights(dir.path()))
        .await
        .expect("ensure");
    let image = json!({"input": [{"type": "image_url", "image_url": {"url": "data:"}}]});
    assert_eq!(
        post(&info.base_url, "/v1/embeddings", &image).await.expect("answer").0,
        400
    );
    assert_eq!(
        post(&info.base_url, "/v1/embeddings", &json!({}))
            .await
            .expect("answer")
            .0,
        400
    );
    let many = json!({"input": vec!["x"; 17]});
    assert_eq!(
        post(&info.base_url, "/v1/embeddings", &many).await.expect("answer").0,
        400
    );
    assert_eq!(
        post(&info.base_url, "/tokenize", &json!({})).await.expect("answer").0,
        404
    );
    assert!(
        post("bento-inproc://nobody", "/v1/embeddings", &json!({"input": "x"}))
            .await
            .is_none()
    );
    assert!(
        post("http://127.0.0.1:1", "/v1/embeddings", &json!({"input": "x"}))
            .await
            .is_none()
    );
    runtime.stop().await;
}

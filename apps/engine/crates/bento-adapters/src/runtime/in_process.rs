//! In-process embedding runtime (Android): llama.cpp linked into the engine (`bento-llama`) instead of a
//! `llama-server` child. Contract: `docs/design/smart-search.md` §Android.
//!
//! It keeps the runtime contract of `LlamaServerProcess` so the activation flow, the endpoint file and
//! `LlamaCppEmbeddingProvider` stay the same: the published endpoint is `bento-inproc://<name>`, and the provider's
//! request goes to [`post`] instead of HTTP. The phone only embeds search queries (the documents' vectors come from
//! the desktop), so requests are a handful of short texts.
//!
//! Memory: the model loads on `ensure` (so a model that cannot run on this phone fails `starting` with a clear
//! error), and again on the first query after it was released. It is released after `idle_seconds` without a query:
//! with the weights memory-mapped and not repacked, a loaded model costs about 150 MB of private memory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::smart_search::{EmbeddingSpace, ModelSpec};
use bento_ports::models::{EmbeddingRuntimePort, EndpointInfo};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::runtime::llama_server_process::LlamaServerError;

pub const IN_PROCESS_SCHEME: &str = "bento-inproc://";
pub const DEFAULT_ENDPOINT_NAME: &str = "embedder";
/// Release the model after this long without a query.
pub const IDLE_RELEASE_SECONDS: u64 = 60;
/// Queries are short; longer texts keep their first tokens (llama-server answers them whole on desktop).
pub const QUERY_CONTEXT_TOKENS: u32 = 512;
/// The most inputs one request may carry (the provider sends at most 8).
const MAX_INPUTS: usize = 16;

/// Embeds texts for the endpoint registered under a name.
#[async_trait]
pub trait InProcessEmbedder: Send + Sync {
    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, String>;
}

static REGISTRY: Lazy<Mutex<HashMap<String, Arc<dyn InProcessEmbedder>>>> = Lazy::new(|| Mutex::new(HashMap::new()));

pub fn register(name: &str, embedder: Arc<dyn InProcessEmbedder>) {
    REGISTRY.lock().insert(name.to_string(), embedder);
}

pub fn unregister(name: &str) {
    REGISTRY.lock().remove(name);
}

fn lookup(name: &str) -> Option<Arc<dyn InProcessEmbedder>> {
    REGISTRY.lock().get(name).cloned()
}

/// `bento-inproc://<name>` for a registered name.
pub fn base_url(name: &str) -> String {
    format!("{IN_PROCESS_SCHEME}{name}")
}

/// One request to an in-process endpoint, answered like llama-server: `(status, JSON body)`. `None` when nothing is
/// registered under that name (the caller treats it as "unreachable").
pub async fn post(base_url: &str, path: &str, body: &Value) -> Option<(u16, Value)> {
    let name = base_url.strip_prefix(IN_PROCESS_SCHEME)?;
    let embedder = lookup(name)?;
    if path != "/v1/embeddings" {
        return Some((404, error_body("Not found")));
    }
    let texts = match inputs(body) {
        Ok(texts) => texts,
        Err(message) => return Some((400, error_body(message))),
    };
    let count = texts.len();
    match embedder.embed(texts).await {
        Ok(vectors) if vectors.len() == count => {
            let data: Vec<Value> = vectors
                .into_iter()
                .enumerate()
                .map(|(index, vector)| json!({"object": "embedding", "index": index, "embedding": vector}))
                .collect();
            Some((200, json!({"object": "list", "data": data})))
        }
        Ok(_) => Some((500, error_body("The model returned an unexpected number of vectors"))),
        Err(message) => Some((500, error_body(&message))),
    }
}

fn error_body(message: &str) -> Value {
    json!({"error": {"message": message}})
}

/// `input` as one string or a list of strings. Images (content parts) are not served on the phone.
fn inputs(body: &Value) -> Result<Vec<String>, &'static str> {
    let texts = match body.get("input") {
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .ok_or("Only text inputs are supported on this device")?,
        _ => return Err("Missing input"),
    };
    if texts.is_empty() || texts.len() > MAX_INPUTS {
        return Err("Expected between 1 and 16 inputs");
    }
    Ok(texts)
}

// ------------------------------------------------------------------------------------------------------------------
// The model holder

/// Loads a model and embeds one text; `bento_llama::Embedder` in production, a fake in tests.
pub trait TextEmbedderLoader: Send + Sync {
    fn load(&self, weights: &Path, threads: i32) -> Result<Box<dyn TextEmbedder>, String>;
}

pub trait TextEmbedder: Send {
    fn embed(&mut self, text: &str) -> Result<Vec<f32>, String>;
}

/// `bento_llama` (static llama.cpp). Not repacked, so the weights stay file-backed.
pub struct LlamaLoader;

impl TextEmbedderLoader for LlamaLoader {
    fn load(&self, weights: &Path, threads: i32) -> Result<Box<dyn TextEmbedder>, String> {
        let options = bento_llama::LoadOptions {
            threads,
            context: QUERY_CONTEXT_TOKENS,
            repack: false,
        };
        bento_llama::Embedder::load(weights, options)
            .map(|embedder| Box::new(LlamaText(embedder)) as Box<dyn TextEmbedder>)
            .map_err(|error| error.to_string())
    }
}

struct LlamaText(bento_llama::Embedder);

impl TextEmbedder for LlamaText {
    fn embed(&mut self, text: &str) -> Result<Vec<f32>, String> {
        self.0.embed(text).map_err(|error| error.to_string())
    }
}

/// Whether this build and CPU can run the in-process model at all.
pub fn in_process_supported() -> bool {
    bento_llama::is_linked() && bento_llama::cpu_supported()
}

struct Loaded {
    weights: PathBuf,
    embedder: Option<Box<dyn TextEmbedder>>,
    last_used: Instant,
}

/// The served model: loads on demand, releases when idle.
struct ModelHolder {
    loader: Arc<dyn TextEmbedderLoader>,
    threads: i32,
    state: std::sync::Mutex<Option<Loaded>>,
}

impl ModelHolder {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Loaded>> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Serve `weights`, loading it now. Blocking.
    fn serve(&self, weights: &Path) -> Result<(), String> {
        let mut state = self.lock();
        if let Some(loaded) = state.as_mut()
            && loaded.weights == weights
        {
            if loaded.embedder.is_none() {
                loaded.embedder = Some(self.loader.load(weights, self.threads)?);
            }
            loaded.last_used = Instant::now();
            return Ok(());
        }
        *state = None;
        let embedder = self.loader.load(weights, self.threads)?;
        *state = Some(Loaded {
            weights: weights.to_path_buf(),
            embedder: Some(embedder),
            last_used: Instant::now(),
        });
        Ok(())
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut state = self.lock();
        let Some(loaded) = state.as_mut() else {
            return Err("The embedding model is not running".to_string());
        };
        if loaded.embedder.is_none() {
            loaded.embedder = Some(self.loader.load(&loaded.weights, self.threads)?);
        }
        let embedder = loaded.embedder.as_mut().expect("loaded above");
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            out.push(embedder.embed(text)?);
        }
        loaded.last_used = Instant::now();
        Ok(out)
    }

    /// Release the model when idle; true when it was released now.
    fn release_if_idle(&self, idle: Duration) -> bool {
        let mut state = self.lock();
        match state.as_mut() {
            Some(loaded) if loaded.embedder.is_some() && loaded.last_used.elapsed() >= idle => {
                loaded.embedder = None;
                true
            }
            _ => false,
        }
    }

    fn loaded(&self) -> bool {
        self.lock().as_ref().is_some_and(|loaded| loaded.embedder.is_some())
    }

    fn stop(&self) {
        *self.lock() = None;
    }
}

struct HolderEmbedder(Arc<ModelHolder>);

#[async_trait]
impl InProcessEmbedder for HolderEmbedder {
    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
        let holder = self.0.clone();
        tokio::task::spawn_blocking(move || holder.embed(&texts))
            .await
            .map_err(|_| "The embedding task stopped".to_string())?
    }
}

/// Options of [`InProcessEmbeddingRuntime::new`].
#[derive(Clone)]
pub struct InProcessRuntimeOptions {
    pub name: String,
    pub threads: i64,
    pub idle_seconds: u64,
    pub loader: Arc<dyn TextEmbedderLoader>,
}

impl Default for InProcessRuntimeOptions {
    fn default() -> Self {
        Self {
            name: DEFAULT_ENDPOINT_NAME.to_string(),
            threads: 4,
            idle_seconds: IDLE_RELEASE_SECONDS,
            loader: Arc::new(LlamaLoader),
        }
    }
}

/// `EmbeddingRuntimePort` that serves the model inside this process.
pub struct InProcessEmbeddingRuntime {
    name: String,
    idle: Duration,
    holder: Arc<ModelHolder>,
    current: Mutex<Option<EndpointInfo>>,
    reaper: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl InProcessEmbeddingRuntime {
    pub fn new(options: InProcessRuntimeOptions) -> Self {
        Self {
            name: options.name,
            idle: Duration::from_secs(options.idle_seconds.max(1)),
            holder: Arc::new(ModelHolder {
                loader: options.loader,
                threads: i32::try_from(options.threads.clamp(1, 8)).unwrap_or(4),
                state: std::sync::Mutex::new(None),
            }),
            current: Mutex::new(None),
            reaper: Mutex::new(None),
        }
    }

    /// Whether the model is in memory now (it is released when idle, and loaded again on the next query).
    pub fn model_loaded(&self) -> bool {
        self.holder.loaded()
    }

    pub async fn ensure(
        &self,
        _spec: &ModelSpec,
        space: &EmbeddingSpace,
        weights: &Path,
    ) -> Result<EndpointInfo, LlamaServerError> {
        if !weights.is_file() {
            return Err(LlamaServerError::Start("the model file is missing".to_string()));
        }
        if let Some(current) = self.current.lock().clone()
            && current.space_id == space.id
            && self
                .holder
                .lock()
                .as_ref()
                .is_some_and(|loaded| loaded.weights == weights)
        {
            return Ok(current);
        }
        let holder = self.holder.clone();
        let path = weights.to_path_buf();
        tokio::task::spawn_blocking(move || holder.serve(&path))
            .await
            .map_err(|_| LlamaServerError::Start("the model loader stopped".to_string()))?
            .map_err(|message| LlamaServerError::Start(format!("the embedding model could not start ({message})")))?;
        register(&self.name, Arc::new(HolderEmbedder(self.holder.clone())));
        let info = EndpointInfo {
            space_id: space.id.clone(),
            base_url: base_url(&self.name),
            api_key_file: PathBuf::new(),
            pid: Some(i64::from(std::process::id())),
            started_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
        };
        *self.current.lock() = Some(info.clone());
        self.start_reaper();
        tracing::info!(target: "bento.embeddings.in_process", "Embedding model ready in process for {}", space.id);
        Ok(info)
    }

    fn start_reaper(&self) {
        let mut reaper = self.reaper.lock();
        if reaper.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let holder = Arc::downgrade(&self.holder);
        let idle = self.idle;
        let tick = (idle / 4).max(Duration::from_millis(250));
        *reaper = Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(tick).await;
                let Some(holder) = holder.upgrade() else { return };
                let released = tokio::task::spawn_blocking(move || holder.release_if_idle(idle))
                    .await
                    .unwrap_or(false);
                if released {
                    tracing::debug!(target: "bento.embeddings.in_process", "Released the idle embedding model");
                }
            }
        }));
    }

    pub async fn stop(&self) {
        unregister(&self.name);
        *self.current.lock() = None;
        if let Some(task) = self.reaper.lock().take() {
            task.abort();
        }
        let holder = self.holder.clone();
        let _ = tokio::task::spawn_blocking(move || holder.stop()).await;
    }

    pub fn endpoint(&self) -> Option<EndpointInfo> {
        self.current.lock().clone()
    }

    fn healthy(&self) -> bool {
        self.endpoint().is_some() && lookup(&self.name).is_some()
    }
}

impl Drop for InProcessEmbeddingRuntime {
    fn drop(&mut self) {
        if let Some(task) = self.reaper.lock().take() {
            task.abort();
        }
    }
}

#[async_trait]
impl EmbeddingRuntimePort for InProcessEmbeddingRuntime {
    async fn ensure(
        &self,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        weights: &Path,
    ) -> Result<EndpointInfo, DomainError> {
        InProcessEmbeddingRuntime::ensure(self, spec, space, weights)
            .await
            .map_err(DomainError::from)
    }

    async fn stop(&self) -> Result<(), DomainError> {
        InProcessEmbeddingRuntime::stop(self).await;
        Ok(())
    }

    async fn health(&self) -> Result<bool, DomainError> {
        Ok(self.healthy())
    }

    fn endpoint(&self) -> Option<EndpointInfo> {
        InProcessEmbeddingRuntime::endpoint(self)
    }
}

#[cfg(test)]
#[path = "in_process_tests.rs"]
mod in_process_tests;

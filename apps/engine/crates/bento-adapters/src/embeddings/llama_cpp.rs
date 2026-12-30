//! Generic OpenAI-shape embedding client for llama-server
//! (`EmbeddingProviderPort`).
//!
//! - Applies the model's asymmetric prefixes: `ModelSpec::format_query` for queries and
//!   `ModelSpec::format_document` (title = file name or `none`) for chunks. Images take no prefix.
//! - Sends at most 8 inputs per request, each estimated below the model's `n_ubatch`.
//! - Truncates every vector to the space's Matryoshka dims and re-normalises it (`truncate_and_renormalize`).
//! - Reaches the server over a Unix socket or loopback with the per-launch key from the endpoint's key file.
//! - Never logs request bodies; errors carry only the HTTP status and the server's short message.
//!
//! The HTTP exchange follows `crate::runtime::local_http` (`Connection: close`, JSON body, bearer key,
//! 64 MiB response cap, `{"error": {"message": ...}}` messages), done with reqwest.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, sha1_hex};
use bento_domain::smart_search::{
    EMBEDDING_BATCH_SIZE, EmbeddingSpace, Modality, ModelSpec, Vector, batched, chunk_text, estimate_tokens,
    parse_space_id, truncate_and_renormalize,
};
use bento_ports::models::EndpointInfo;
use bento_ports::providers::EmbeddingProviderPort;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::{Value, json};

/// `() -> EndpointInfo | None`: the endpoint the runtime published (`<data_dir>/run/embedder.json`).
pub type EndpointSource = Arc<dyn Fn() -> Option<EndpointInfo> + Send + Sync>;
/// `async () -> EndpointInfo`: start (or restart) the server and return its endpoint.
pub type EnsureEndpoint = Arc<dyn Fn() -> BoxFuture<'static, Result<EndpointInfo, DomainError>> + Send + Sync>;
/// `async () -> bool` (errors propagate to `is_enabled`).
pub type AvailabilityCheck = Arc<dyn Fn() -> BoxFuture<'static, Result<bool, DomainError>> + Send + Sync>;
/// `() -> (ModelSpec, EmbeddingSpace) | None`: the model the runtime serves now.
pub type ModelSource = Arc<dyn Fn() -> Option<(ModelSpec, EmbeddingSpace)> + Send + Sync>;

pub const EMBEDDINGS_PATH: &str = "/v1/embeddings";
pub const DOCUMENT_TIMEOUT_SECONDS: f64 = 300.0;
pub const QUERY_TIMEOUT_SECONDS: f64 = 30.0;
pub const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

const UNIX_SCHEME: &str = "http+unix://";
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ERROR_MESSAGE: usize = 200;

pub const EMBEDDING_MODEL_UNAVAILABLE: &str = "embedding_model_unavailable";
pub const EMBEDDING_SERVER_ERROR: &str = "embedding_server_error";
pub const EMBEDDING_INPUT_TOO_LONG: &str = "embedding_input_too_long";

/// Model unavailable, server error, and the server error
/// for an input that is too long. They surface as `DomainError`s with the codes above.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LlamaCppError {
    /// No usable embedding server for this space (not installed, not started, or stopped).
    #[error("{0}")]
    EmbeddingModelUnavailable(String),
    /// The server answered with an error or an unusable body.
    #[error("{0}")]
    EmbeddingServer(String),
    /// An input would not fit the model's physical batch (`n_ubatch`); the chunker should prevent it.
    #[error("{0}")]
    EmbeddingInputTooLong(String),
}

impl LlamaCppError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EmbeddingModelUnavailable(_) => EMBEDDING_MODEL_UNAVAILABLE,
            Self::EmbeddingServer(_) => EMBEDDING_SERVER_ERROR,
            Self::EmbeddingInputTooLong(_) => EMBEDDING_INPUT_TOO_LONG,
        }
    }
}

impl From<LlamaCppError> for DomainError {
    fn from(error: LlamaCppError) -> Self {
        DomainError {
            code: error.code().to_string(),
            message: error.to_string(),
            details: Default::default(),
        }
    }
}

fn unavailable() -> DomainError {
    LlamaCppError::EmbeddingModelUnavailable("The embedding server is not available".into()).into()
}

fn server_error(message: impl Into<String>) -> DomainError {
    LlamaCppError::EmbeddingServer(message.into()).into()
}

/// Constructor options after `spec`, `space` and `endpoint`.
#[derive(Clone)]
pub struct LlamaCppEmbeddingProviderOptions {
    pub ensure: Option<EnsureEndpoint>,
    pub available: Option<AvailabilityCheck>,
    pub model_source: Option<ModelSource>,
    pub batch_size: i64,
    pub document_timeout_seconds: f64,
    pub query_timeout_seconds: f64,
}

impl Default for LlamaCppEmbeddingProviderOptions {
    fn default() -> Self {
        Self {
            ensure: None,
            available: None,
            model_source: None,
            batch_size: EMBEDDING_BATCH_SIZE as i64,
            document_timeout_seconds: DOCUMENT_TIMEOUT_SECONDS,
            query_timeout_seconds: QUERY_TIMEOUT_SECONDS,
        }
    }
}

/// `spec`/`space` are the configured model. With `model_source` (the worker's runtime), the model the runtime
/// serves now wins: the activation status may pick another model or Matryoshka dims than the settings.
pub struct LlamaCppEmbeddingProvider {
    spec: ModelSpec,
    space: EmbeddingSpace,
    endpoint: EndpointSource,
    ensure: Option<EnsureEndpoint>,
    available: Option<AvailabilityCheck>,
    model_source: Option<ModelSource>,
    batch_size: usize,
    document_timeout: f64,
    query_timeout: f64,
    keys: Mutex<HashMap<PathBuf, String>>,
}

impl LlamaCppEmbeddingProvider {
    pub fn new(
        spec: ModelSpec,
        space: EmbeddingSpace,
        endpoint: EndpointSource,
        options: LlamaCppEmbeddingProviderOptions,
    ) -> Result<Self, DomainError> {
        check_pair(&spec, &space)?;
        let max_batch = EMBEDDING_BATCH_SIZE as i64;
        if !(0 < options.batch_size && options.batch_size <= max_batch) {
            return Err(DomainError::validation_failed(
                format!("batch_size must be in 1..{max_batch}"),
                None,
            ));
        }
        Ok(Self {
            spec,
            space,
            endpoint,
            ensure: options.ensure,
            available: options.available,
            model_source: options.model_source,
            batch_size: options.batch_size as usize,
            document_timeout: options.document_timeout_seconds,
            query_timeout: options.query_timeout_seconds,
            keys: Mutex::new(HashMap::new()),
        })
    }

    /// The model spec.
    pub fn spec(&self) -> ModelSpec {
        self.model().0
    }

    /// Tokens per chunk.
    pub fn chunk_tokens(&self) -> i64 {
        self.model().0.chunk_tokens
    }

    fn model(&self) -> (ModelSpec, EmbeddingSpace) {
        if let Some(source) = &self.model_source {
            if let Some(current) = source() {
                return current;
            }
        }
        (self.spec.clone(), self.space.clone())
    }

    /// The endpoint serves the current model (any Matryoshka dims of it).
    fn usable(&self, info: Option<EndpointInfo>) -> Option<EndpointInfo> {
        let info = info?;
        let (model_id, revision, _) = parse_space_id(&info.space_id).ok()?;
        let (spec, _) = self.model();
        (model_id == spec.model_id && revision == spec.revision).then_some(info)
    }

    async fn resolve(&self, refresh: bool) -> Result<EndpointInfo, DomainError> {
        let mut info = self.usable((self.endpoint)());
        if info.is_some() && !refresh {
            return info.ok_or_else(unavailable);
        }
        if let Some(ensure) = &self.ensure {
            match ensure().await {
                Ok(ensured) => info = self.usable(Some(ensured)),
                Err(_) => return Err(unavailable()),
            }
        }
        info.ok_or_else(unavailable)
    }

    async fn embed_inputs(
        &self,
        mut info: EndpointInfo,
        inputs: Vec<Value>,
        dims: i64,
        timeout: f64,
    ) -> Result<Vec<Vector>, DomainError> {
        let expected = inputs.len();
        let body = json!({"input": inputs, "model": self.model().0.model_id, "encoding_format": "float"});
        for attempt in 0..2 {
            let last = attempt == 1;
            let exchange = match self.api_key(&info) {
                Ok(api_key) => request(&info.base_url, EMBEDDINGS_PATH, &body, api_key.as_deref(), timeout).await,
                Err(error) => Err(LocalHttpError {
                    message: error.to_string(),
                    status: None,
                }),
            };
            let response = match exchange {
                Ok(response) => response,
                Err(_) => {
                    if last {
                        return Err(server_error("The embedding server is unavailable"));
                    }
                    info = self.resolve(true).await?;
                    continue;
                }
            };
            if response.status == 401 && !last {
                // The server restarted with a new key.
                self.keys.lock().remove(&info.api_key_file);
                info = self.resolve(true).await?;
                continue;
            }
            if !response.ok() {
                let message = response.error_message();
                let suffix = if message.is_empty() {
                    String::new()
                } else {
                    format!(": {message}")
                };
                return Err(server_error(format!(
                    "The embedding server returned {}{suffix}",
                    response.status
                )));
            }
            let payload = response.json().map_err(|error| server_error(error.message))?;
            return vectors(&payload, expected, dims);
        }
        Err(server_error("The embedding server is unavailable"))
    }

    fn api_key(&self, info: &EndpointInfo) -> std::io::Result<Option<String>> {
        let path = &info.api_key_file;
        let text = path.as_os_str().to_string_lossy();
        if text.is_empty() || text == "." {
            return Ok(None); // an external server configured by the person: no key
        }
        let mut keys = self.keys.lock();
        if let Some(key) = keys.get(path) {
            return Ok(Some(key.clone()));
        }
        let key = std::fs::read_to_string(path)?.trim().to_string();
        keys.clear(); // only the current launch's key is kept
        keys.insert(path.clone(), key.clone());
        Ok(Some(key))
    }
}

fn check_pair(spec: &ModelSpec, space: &EmbeddingSpace) -> Result<(), DomainError> {
    if space.model_id != spec.model_id || space.revision != spec.revision {
        return Err(DomainError::validation_failed(
            "The embedding space does not belong to this model",
            None,
        ));
    }
    Ok(())
}

/// Resize image previews to at most this many pixels on the longest side before sending them to
/// `llama-server --mmproj`. Measured on EmbeddingGemma 2 (b12777): keeps retrieval quality while
/// cutting per-photo CPU time ~13x (~1.6 s vs ~21 s) and peak RAM ~600 MiB (1.1 GiB vs 1.7 GiB).
pub const MAX_EMBED_IMAGE_SIDE: u32 = 512;
const EMBED_IMAGE_JPEG_QUALITY: u8 = 85;

fn read_image(path: &Path) -> Result<Vec<u8>, DomainError> {
    let io = |error: std::io::Error| crate::media::runtime_error(error.to_string());
    let size = std::fs::metadata(path).map_err(io)?.len();
    if size > MAX_IMAGE_BYTES {
        return Err(DomainError::validation_failed(
            "Image previews for embedding must be at most 16 MiB",
            None,
        ));
    }
    std::fs::read(path).map_err(io)
}

/// Read an image and downscale it in memory to [`MAX_EMBED_IMAGE_SIDE`] when larger.
/// Falls back to the raw bytes + guessed MIME when the input is not a decodable image (e.g. fake test blobs).
fn prepare_image_for_embedding(path: &Path) -> Result<(String, Vec<u8>), DomainError> {
    let raw = read_image(path)?;
    if let Ok(img) = image::load_from_memory(&raw) {
        let (width, height) = (img.width(), img.height());
        if width > MAX_EMBED_IMAGE_SIDE || height > MAX_EMBED_IMAGE_SIDE {
            let resized = img.thumbnail(MAX_EMBED_IMAGE_SIDE, MAX_EMBED_IMAGE_SIDE).to_rgb8();
            let mut out = Vec::new();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, EMBED_IMAGE_JPEG_QUALITY);
            if encoder.encode_image(&resized).is_ok() && !out.is_empty() {
                return Ok(("image/jpeg".to_string(), out));
            }
        }
    }
    let mime_type = mime_guess::from_path(path)
        .first_raw()
        .unwrap_or("image/jpeg")
        .to_string();
    Ok((mime_type, raw))
}

/// Vectors of an OpenAI-shape `{"data": [{"index": i, "embedding": [...]}, ...]}` body, in index order.
fn vectors(payload: &Value, expected: usize, dims: i64) -> Result<Vec<Vector>, DomainError> {
    let data = match payload.get("data") {
        Some(Value::Array(data)) if data.len() == expected => data,
        _ => {
            return Err(server_error(
                "The embedding server returned an unexpected number of vectors",
            ));
        }
    };
    let mut rows: Vec<(i64, Option<&Value>)> = Vec::with_capacity(data.len());
    for (position, row) in data.iter().enumerate() {
        let Some(row) = row.as_object() else {
            return Err(server_error("The embedding server returned a malformed vector"));
        };
        let index = match row.get("index") {
            Some(Value::Number(number)) if number.is_i64() => number.as_i64().unwrap_or(position as i64),
            _ => position as i64,
        };
        rows.push((index, row.get("embedding")));
    }
    rows.sort_by_key(|(index, _)| *index); // stable sort
    let mut out = Vec::with_capacity(rows.len());
    for (_, embedding) in rows {
        let Some(Value::Array(values)) = embedding else {
            return Err(server_error("The embedding server returned a malformed vector"));
        };
        let mut numbers = Vec::with_capacity(values.len());
        for value in values {
            match value {
                Value::Number(number) => numbers.push(number.as_f64().unwrap_or(f64::NAN)),
                _ => return Err(server_error("The embedding server returned a malformed vector")),
            }
        }
        let vector = truncate_and_renormalize(&numbers, dims)
            .map_err(|_| server_error("The embedding server returned an unusable vector"))?;
        out.push(vector);
    }
    Ok(out)
}

#[async_trait]
impl EmbeddingProviderPort for LlamaCppEmbeddingProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        if let Some(available) = &self.available {
            return available().await;
        }
        Ok(self.usable((self.endpoint)()).is_some())
    }

    /// Pre-Stage-24 entry point: embeds `source_ref` as one document text.
    async fn embed_asset(&self, asset_id: &str, source_ref: &str) -> Result<EmbeddingRecord, DomainError> {
        self.embed_documents(&[source_ref.to_string()], None).await?;
        let (spec, space) = self.model();
        let digest = sha1_hex(format!("{}:{asset_id}:{source_ref}", space.id).as_bytes());
        Ok(EmbeddingRecord {
            id: format!("emb_{}", &digest[..24]),
            asset_id: asset_id.to_string(),
            provider: spec.model_id.clone(),
            vector_ref: format!("llama.cpp:{}", &digest[..32]),
            dimensions: space.dims,
        })
    }

    fn space(&self) -> EmbeddingSpace {
        self.model().1
    }

    async fn embed_query(&self, text: &str) -> Result<Vector, DomainError> {
        let mut query = text.trim().to_string();
        if query.is_empty() {
            return Err(DomainError::validation_failed("The query is empty", None));
        }
        let info = self.resolve(false).await?;
        let (spec, space) = self.model();
        if estimate_tokens(&spec.format_query(&query)) as i64 >= spec.ubatch_tokens {
            if let Some(first) = chunk_text(&query, spec.chunk_tokens.max(0) as usize, 1)
                .into_iter()
                .next()
            {
                query = first.text;
            }
        }
        let inputs = vec![Value::String(spec.format_query(&query))];
        let mut vectors = self.embed_inputs(info, inputs, space.dims, self.query_timeout).await?;
        vectors
            .pop()
            .ok_or_else(|| server_error("The embedding server returned an unexpected number of vectors"))
    }

    async fn embed_documents(&self, texts: &[String], title: Option<&str>) -> Result<Vec<Vector>, DomainError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let (spec, _) = self.model();
        for text in texts {
            // Fail before starting anything when the chunker was bypassed.
            if estimate_tokens(&spec.format_document(text, title)) as i64 >= spec.ubatch_tokens {
                return Err(LlamaCppError::EmbeddingInputTooLong(
                    "A text chunk does not fit the model's batch size".into(),
                )
                .into());
            }
        }
        let info = self.resolve(false).await?;
        let (spec, space) = self.model();
        let formatted: Vec<String> = texts.iter().map(|text| spec.format_document(text, title)).collect();
        let mut vectors = Vec::with_capacity(formatted.len());
        let batches = batched(&formatted, self.batch_size).map_err(|error| server_error(error.0))?;
        for batch in batches {
            let inputs = batch.into_iter().map(Value::String).collect();
            vectors.extend(
                self.embed_inputs(info.clone(), inputs, space.dims, self.document_timeout)
                    .await?,
            );
        }
        Ok(vectors)
    }

    async fn embed_image(&self, path: &Path) -> Result<Vector, DomainError> {
        let space = self.space();
        if !space.supports(Modality::Image) {
            return Err(DomainError::unsupported_modality(
                space.id.clone(),
                Modality::Image.as_str(),
            ));
        }
        let owned = path.to_path_buf();
        let (mime_type, content) = tokio::task::spawn_blocking(move || prepare_image_for_embedding(&owned))
            .await
            .map_err(|error| crate::media::runtime_error(error.to_string()))??;
        let data_url = format!(
            "data:{mime_type};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(content)
        );
        let part = json!({"type": "image_url", "image_url": {"url": data_url}});
        let info = self.resolve(false).await?;
        let inputs = vec![json!({"content": [part]})];
        let mut vectors = self
            .embed_inputs(info, inputs, self.space().dims, self.document_timeout)
            .await?;
        vectors
            .pop()
            .ok_or_else(|| server_error("The embedding server returned an unexpected number of vectors"))
    }
}

// ------------------------------------------------------------------------------------------------------------------
// HTTP exchange (`local_http.request`)

/// The server could not be reached (`status` is `None`) or answered with an unusable body.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalHttpError {
    message: String,
    status: Option<u16>,
}

#[derive(Debug, Clone)]
struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

impl HttpResponse {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn json(&self) -> Result<Value, LocalHttpError> {
        let text = std::str::from_utf8(&self.body).map_err(|_| self.invalid_json())?;
        serde_json::from_str(text).map_err(|_| self.invalid_json())
    }

    fn invalid_json(&self) -> LocalHttpError {
        LocalHttpError {
            message: "The server answered with invalid JSON".into(),
            status: Some(self.status),
        }
    }

    /// The server's own short error message (llama-server: `{"error": {"message": ...}}`).
    fn error_message(&self) -> String {
        let Ok(payload) = self.json() else {
            return String::new();
        };
        let error = payload.get("error");
        let message = match error {
            Some(Value::Object(map)) => map.get("message").cloned(),
            other => other.cloned(),
        };
        let text = match message {
            None | Some(Value::Null) => return String::new(),
            Some(Value::String(text)) => text,
            Some(Value::Bool(false)) => return String::new(),
            Some(other) => other.to_string(),
        };
        text.chars().take(MAX_ERROR_MESSAGE).collect()
    }
}

/// Send one POST; returns any HTTP status. Fails only when the server is unreachable or the body is too large.
async fn request(
    base_url: &str,
    path: &str,
    body: &Value,
    api_key: Option<&str>,
    timeout: f64,
) -> Result<HttpResponse, LocalHttpError> {
    let unreachable = |error: &dyn std::fmt::Display| LocalHttpError {
        message: format!("The embedding server is unreachable ({error})"),
        status: None,
    };
    if base_url.starts_with(crate::runtime::in_process::IN_PROCESS_SCHEME) {
        return match crate::runtime::in_process::post(base_url, path, body).await {
            Some((status, payload)) => Ok(HttpResponse {
                status,
                body: serde_json::to_vec(&payload).map_err(|error| unreachable(&error))?,
            }),
            None => Err(unreachable(&"the in-process model is not running")),
        };
    }
    let mut builder = crate::http_client::client_builder()
        .no_proxy()
        .timeout(Duration::from_secs_f64(timeout));
    let url = if let Some(socket) = base_url.strip_prefix(UNIX_SCHEME) {
        let socket_path = percent_encoding::percent_decode_str(socket)
            .decode_utf8_lossy()
            .into_owned();
        if socket_path.is_empty() {
            return Err(LocalHttpError {
                message: "Malformed unix socket URL".into(),
                status: None,
            });
        }
        #[cfg(unix)]
        {
            builder = builder.unix_socket(PathBuf::from(socket_path));
        }
        #[cfg(not(unix))]
        {
            let _ = socket_path;
            return Err(LocalHttpError {
                message: "Unix sockets are not supported here".into(),
                status: None,
            });
        }
        format!("http://localhost{path}")
    } else {
        let parsed = url::Url::parse(base_url).map_err(|_| LocalHttpError {
            message: "Unsupported embedding server URL".into(),
            status: None,
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none_or(str::is_empty) {
            return Err(LocalHttpError {
                message: "Unsupported embedding server URL".into(),
                status: None,
            });
        }
        let host = parsed.host_str().unwrap_or_default();
        let port = parsed.port().map(|port| format!(":{port}")).unwrap_or_default();
        let prefix = parsed.path().trim_end_matches('/');
        format!("{}://{host}{port}{prefix}{path}", parsed.scheme())
    };
    let client = builder.build().map_err(|error| unreachable(&error))?;
    let payload = serde_json::to_vec(body).map_err(|error| unreachable(&error))?;
    let mut request = client
        .post(url)
        .header("Accept", "application/json")
        .header("Connection", "close")
        .header("Content-Type", "application/json")
        .body(payload);
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        request = request.bearer_auth(key);
    }
    let mut response = request
        .send()
        .await
        .map_err(|error| unreachable(&error.without_url()))?;
    let status = response.status().as_u16();
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| unreachable(&error.without_url()))?
    {
        data.extend_from_slice(&chunk);
        if data.len() > MAX_RESPONSE_BYTES {
            return Err(LocalHttpError {
                message: "The embedding server response is too large".into(),
                status: Some(status),
            });
        }
    }
    Ok(HttpResponse { status, body: data })
}

#[cfg(test)]
#[path = "llama_cpp_tests.rs"]
mod llama_cpp_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_are_ordered_by_index_and_checked() {
        let payload = json!({"data": [
            {"index": 1, "embedding": [0.0, 2.0]},
            {"index": 0, "embedding": [3.0, 0.0]},
        ]});
        let out = vectors(&payload, 2, 2).unwrap();
        assert_eq!(out.len(), 2);
        assert!((out[0][0] - 1.0).abs() < 1e-12 && (out[1][1] - 1.0).abs() < 1e-12);

        let error = vectors(&json!({"data": []}), 1, 2).unwrap_err();
        assert_eq!(error.code, EMBEDDING_SERVER_ERROR);
        assert!(error.message.contains("unexpected number"));
        let error = vectors(&json!({"data": [{"embedding": ["x"]}]}), 1, 2).unwrap_err();
        assert!(error.message.contains("malformed"));
        let error = vectors(&json!({"data": [{"embedding": [true]}]}), 1, 2).unwrap_err();
        assert!(error.message.contains("malformed"));
    }

    #[test]
    fn error_message_reads_llama_server_errors() {
        let response = HttpResponse {
            status: 500,
            body: br#"{"error": {"message": "Injected failure"}}"#.to_vec(),
        };
        assert_eq!(response.error_message(), "Injected failure");
        let response = HttpResponse {
            status: 500,
            body: b"not json".to_vec(),
        };
        assert_eq!(response.error_message(), "");
        let response = HttpResponse {
            status: 401,
            body: br#"{"error": "denied"}"#.to_vec(),
        };
        assert_eq!(response.error_message(), "denied");
        assert!(!response.ok());
    }

    #[tokio::test]
    async fn unreachable_server_is_an_error_without_status() {
        let error = request("http://127.0.0.1:9", EMBEDDINGS_PATH, &json!({}), None, 2.0)
            .await
            .unwrap_err();
        assert_eq!(error.status, None);
        let error = request("ftp://example", EMBEDDINGS_PATH, &json!({}), None, 2.0)
            .await
            .unwrap_err();
        assert_eq!(error.message, "Unsupported embedding server URL");
        let error = request("http+unix://", EMBEDDINGS_PATH, &json!({}), None, 2.0)
            .await
            .unwrap_err();
        assert_eq!(error.message, "Malformed unix socket URL");
    }

    #[test]
    fn llama_errors_map_to_domain_codes() {
        let error: DomainError = LlamaCppError::EmbeddingInputTooLong("x".into()).into();
        assert_eq!(error.code, EMBEDDING_INPUT_TOO_LONG);
        assert_eq!(unavailable().code, EMBEDDING_MODEL_UNAVAILABLE);
    }

    #[test]
    fn prepare_image_downscales_large_previews_to_max_embed_side() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("preview.jpg");
        let big = image::RgbImage::from_pixel(1200, 800, image::Rgb([120, 180, 90]));
        big.save(&path).expect("save jpeg");

        let (mime, bytes) = prepare_image_for_embedding(&path).expect("prepare");
        assert_eq!(mime, "image/jpeg");
        let decoded = image::load_from_memory(&bytes).expect("decode");
        assert!(decoded.width() <= MAX_EMBED_IMAGE_SIDE);
        assert!(decoded.height() <= MAX_EMBED_IMAGE_SIDE);
        assert_eq!(decoded.width(), MAX_EMBED_IMAGE_SIDE);
    }
}

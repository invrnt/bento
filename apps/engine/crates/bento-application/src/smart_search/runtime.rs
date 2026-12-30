//! Smart search runtime: one embedding server for the active space, owned by the worker.
//!
//! The worker calls `SmartSearchRuntimeService::run()` next to its job loop. Each tick asks the target source what
//! should be served (`RuntimeTarget`, or `None` when smart search is off or the model is not installed), starts or
//! restarts the server through `EmbeddingRuntimePort`, and stops it when the target goes away. How to reach the
//! running server is published in `<data_dir>/run/embedder.json` (mode 0600) as
//! `{space_id, base_url, api_key_file, pid, started_at}`; the API process reads it with `EndpointFileReader` and
//! treats "missing or unusable" as "vector search unavailable". The key itself never appears in the file.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use bento_domain::errors::DomainError;
use bento_domain::smart_search::{
    DEFAULT_CHUNK_TOKENS, EmbeddingSpace, Modality, ModelFile, ModelFileRole, ModelSpec, Pooling, SmartSearchState,
    SmartSearchStatus, parse_space_id,
};
use bento_ports::models::{EmbeddingRuntimePort, EndpointInfo, ModelCatalogPort, ModelStorePort};

use crate::smart_search::activation::SmartSearchHooksPort;
use crate::work_budget::seconds_to_duration;

const LOG_TARGET: &str = "bento.smart_search.runtime";

pub const RUN_DIR_NAME: &str = "run";
pub const ENDPOINT_FILE_NAME: &str = "embedder.json";
pub const SUPERVISE_INTERVAL_SECONDS: f64 = 5.0;
pub const CUSTOM_MODEL_ID: &str = "custom";
const CUSTOM_PLACEHOLDER_URL: &str = "https://custom-model.invalid/";
/// `bento-inproc://` is the Android in-process model (`bento_adapters::runtime::in_process`).
const URL_PREFIXES: [&str; 4] = ["http://", "https://", "http+unix://", "bento-inproc://"];

pub const EMBEDDING_RUNTIME_UNAVAILABLE: &str = "embedding_runtime_unavailable";
pub const EMBEDDING_RUNTIME_FAILED: &str = "embedding_runtime_failed";

/// Smart search is off, or its model is not installed: there is nothing to serve.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EmbeddingRuntimeUnavailableError(pub String);

/// The server could not be started after the restart budget (`error(runtime)`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EmbeddingRuntimeFailedError(pub String);

impl From<EmbeddingRuntimeUnavailableError> for DomainError {
    fn from(error: EmbeddingRuntimeUnavailableError) -> Self {
        DomainError::simple(EMBEDDING_RUNTIME_UNAVAILABLE, error.0)
    }
}

impl From<EmbeddingRuntimeFailedError> for DomainError {
    fn from(error: EmbeddingRuntimeFailedError) -> Self {
        DomainError::simple(EMBEDDING_RUNTIME_FAILED, error.0)
    }
}

/// What the supervisor's public methods fail with.
#[derive(Debug, Clone, thiserror::Error)]
pub enum SmartSearchRuntimeError {
    #[error(transparent)]
    Unavailable(#[from] EmbeddingRuntimeUnavailableError),
    #[error(transparent)]
    Failed(#[from] EmbeddingRuntimeFailedError),
    #[error(transparent)]
    Domain(#[from] DomainError),
}

impl From<SmartSearchRuntimeError> for DomainError {
    fn from(error: SmartSearchRuntimeError) -> Self {
        match error {
            SmartSearchRuntimeError::Unavailable(inner) => inner.into(),
            SmartSearchRuntimeError::Failed(inner) => inner.into(),
            SmartSearchRuntimeError::Domain(inner) => inner,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeTarget {
    pub spec: ModelSpec,
    pub space: EmbeddingSpace,
    pub weights: PathBuf,
}

#[async_trait]
pub trait RuntimeTargetSourcePort: Send + Sync {
    /// What the server should serve now; `None` stops it. Cheap: called every few seconds.
    async fn target(&self) -> Result<Option<RuntimeTarget>, DomainError>;
}

/// Feeds `runtime_ready` / `fail(runtime)` into the smart search state machine
/// (`SmartSearchActivationService::runtime_ready` / `runtime_failed`; results are ignored), and says when the
/// server stopped because nothing should be served (off, removed, downloading again).
#[async_trait]
pub trait RuntimeStatusSinkPort: Send + Sync {
    async fn runtime_ready(&self, space_id: &str) -> Result<(), DomainError>;

    async fn runtime_failed(&self, space_id: &str) -> Result<(), DomainError>;

    async fn runtime_stopped(&self, space_id: &str) -> Result<(), DomainError>;
}

pub fn is_serving_state(state: SmartSearchState) -> bool {
    matches!(
        state,
        SmartSearchState::Starting | SmartSearchState::Indexing | SmartSearchState::Ready
    )
}

pub type LoadStatusFn = Arc<dyn Fn() -> BoxFuture<'static, Result<SmartSearchStatus, DomainError>> + Send + Sync>;

/// Managed mode: serve the space the persisted smart search status names, once its weights are installed.
///
/// `starting`, `indexing` and `ready` serve; every other state (off, downloading, error, ...) stops the server.
/// After `error(runtime)` → `retry` the status is `starting` again, so the next check starts it.
pub struct StatusRuntimeTargets {
    catalog: Arc<dyn ModelCatalogPort>,
    store: Arc<dyn ModelStorePort>,
    load_status: LoadStatusFn,
}

impl StatusRuntimeTargets {
    pub fn new(catalog: Arc<dyn ModelCatalogPort>, store: Arc<dyn ModelStorePort>, load_status: LoadStatusFn) -> Self {
        Self {
            catalog,
            store,
            load_status,
        }
    }
}

#[async_trait]
impl RuntimeTargetSourcePort for StatusRuntimeTargets {
    async fn target(&self) -> Result<Option<RuntimeTarget>, DomainError> {
        // An unreadable status (a busy catalog: "database is locked") says nothing about what to serve. It is an
        // error, so the supervisor keeps the server as it is and checks again; `None` here would stop a healthy
        // server as if smart search had been turned off.
        let status = (self.load_status)().await.inspect_err(|error| {
            tracing::debug!(target: LOG_TARGET, code = %error.code, "Smart search status unavailable");
        })?;
        if !is_serving_state(status.state) {
            return Ok(None);
        }
        let Some(space_id) = status.space_id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let Ok((model_id, revision, dims)) = parse_space_id(&space_id) else {
            return Ok(None);
        };
        if revision.is_empty() {
            return Ok(None);
        }
        let Some(spec) = self.catalog.get(&model_id, Some(&revision)) else {
            return Ok(None);
        };
        let weights = self.store.path_for(&spec, &spec.weights());
        if !weights_installed(&weights, &spec) {
            return Ok(None);
        }
        let with_images = spec
            .mmproj()
            .is_some_and(|mmproj| file_installed(&self.store.path_for(&spec, mmproj), mmproj));
        let Ok(space) = spec.space(Some(dims), with_images) else {
            return Ok(None);
        };
        Ok(Some(RuntimeTarget { spec, space, weights }))
    }
}

/// The verified file is in place (the store renames `.part` only after the sha256 matched).
pub fn weights_installed(weights: &Path, spec: &ModelSpec) -> bool {
    file_installed(weights, spec.weights())
}

pub fn file_installed(path: &Path, file: &ModelFile) -> bool {
    match fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && metadata.len() as i64 == file.size_bytes,
        Err(_) => false,
    }
}

// --------------------------------------------------------------------------------------
// `<data_dir>/run/embedder.json`

pub fn run_dir_path(data_dir: &Path) -> PathBuf {
    data_dir.join(RUN_DIR_NAME)
}

pub fn endpoint_file_path(data_dir: &Path) -> PathBuf {
    run_dir_path(data_dir).join(ENDPOINT_FILE_NAME)
}

fn key_file_text(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    if text.is_empty() || text == "." {
        String::new()
    } else {
        text
    }
}

/// Atomically write the endpoint file with mode 0600.
pub fn write_endpoint_file(path: &Path, info: &EndpointInfo) -> std::io::Result<()> {
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    fs::create_dir_all(&parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&parent, fs::Permissions::from_mode(0o700));
    }
    // Insertion key order and `", "`/`": "` separators, the format earlier Bento versions wrote.
    let payload = format!(
        "{{\"space_id\": {}, \"base_url\": {}, \"api_key_file\": {}, \"pid\": {}, \"started_at\": {}}}",
        Value::from(info.space_id.clone()),
        Value::from(info.base_url.clone()),
        Value::from(key_file_text(&info.api_key_file)),
        info.pid.map(Value::from).unwrap_or(Value::Null),
        Value::from(info.started_at.clone()),
    );
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    {
        let mut handle = options.open(&temporary)?;
        handle.write_all(payload.as_bytes())?;
        handle.flush()?;
        handle.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&temporary, path)
}

pub fn read_endpoint_file(path: &Path) -> Option<EndpointInfo> {
    let text = fs::read_to_string(path).ok()?;
    let payload: Value = serde_json::from_str(&text).ok()?;
    let object = payload.as_object()?;
    let space_id = object.get("space_id")?.as_str()?;
    if space_id.is_empty() {
        return None;
    }
    let base_url = object.get("base_url")?.as_str()?;
    if !URL_PREFIXES.iter().any(|prefix| base_url.starts_with(prefix)) {
        return None;
    }
    let key_file = match object.get("api_key_file") {
        None => "",
        Some(value) => value.as_str()?,
    };
    let started_at = match object.get("started_at") {
        None => "",
        Some(value) => value.as_str()?,
    };
    let pid = match object.get("pid") {
        None | Some(Value::Null) => None,
        // Integers only (booleans and floats are rejected).
        Some(Value::Number(number)) => Some(number.as_i64()?),
        Some(_) => return None,
    };
    Some(EndpointInfo {
        space_id: space_id.to_string(),
        base_url: base_url.to_string(),
        api_key_file: PathBuf::from(key_file),
        pid,
        started_at: started_at.to_string(),
    })
}

pub fn remove_endpoint_file(path: &Path) {
    let _ = fs::remove_file(path);
}

fn file_stamp(path: &Path) -> Option<(i128, u64)> {
    let metadata = fs::metadata(path).ok()?;
    let mtime_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_nanos() as i128)
        .unwrap_or_default();
    Some((mtime_ns, metadata.len()))
}

#[derive(Default)]
struct ReaderCache {
    stamp: Option<(i128, u64)>,
    info: Option<EndpointInfo>,
}

/// Read side for the API process; re-reads the file only when it changes.
pub struct EndpointFileReader {
    path: PathBuf,
    cache: Mutex<ReaderCache>,
}

impl EndpointFileReader {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            cache: Mutex::new(ReaderCache::default()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs the check.
    pub fn call(&self) -> Option<EndpointInfo> {
        let mut cache = self.cache.lock();
        let Some(stamp) = file_stamp(&self.path) else {
            *cache = ReaderCache::default();
            return None;
        };
        if cache.stamp != Some(stamp) {
            cache.stamp = Some(stamp);
            cache.info = read_endpoint_file(&self.path);
        }
        cache.info.clone()
    }
}

/// `EmbeddingRuntimePort` for processes that never run the server (the API): only `endpoint()` works.
pub struct EndpointFileRuntime {
    reader: EndpointFileReader,
}

impl EndpointFileRuntime {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            reader: EndpointFileReader::new(path),
        }
    }
}

#[async_trait]
impl EmbeddingRuntimePort for EndpointFileRuntime {
    async fn ensure(
        &self,
        _spec: &ModelSpec,
        space: &EmbeddingSpace,
        _weights: &Path,
    ) -> Result<EndpointInfo, DomainError> {
        self.reader.call().ok_or_else(|| {
            EmbeddingRuntimeUnavailableError(format!("No embedding server is running for {}", space.id)).into()
        })
    }

    async fn stop(&self) -> Result<(), DomainError> {
        Ok(())
    }

    async fn health(&self) -> Result<bool, DomainError> {
        Ok(self.reader.call().is_some())
    }

    fn endpoint(&self) -> Option<EndpointInfo> {
        self.reader.call()
    }
}

// --------------------------------------------------------------------------------------
// Custom models (Advanced: the person's own GGUF)

/// Arguments of `custom_model_spec` (the first five are required).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomModelSpecOptions {
    pub file_name: String,
    pub identity: String,
    pub size_bytes: i64,
    pub mtime_ns: i64,
    pub dims: i64,
    pub pooling: Option<String>,
    pub query_prefix: Option<String>,
    pub document_prefix: Option<String>,
    pub context_tokens: i64,
    pub ubatch_tokens: i64,
    pub chunk_tokens: i64,
}

impl Default for CustomModelSpecOptions {
    fn default() -> Self {
        Self {
            file_name: String::new(),
            identity: String::new(),
            size_bytes: 0,
            mtime_ns: 0,
            dims: 0,
            pooling: None,
            query_prefix: None,
            document_prefix: None,
            context_tokens: 2048,
            ubatch_tokens: 2048,
            chunk_tokens: DEFAULT_CHUNK_TOKENS as i64,
        }
    }
}

/// A synthetic, never-downloaded spec for `custom` mode. The revision changes with the file, so a new file is a
/// new space. Prefixes may be plain prefixes or templates containing `{q}` / `{text}`.
pub fn custom_model_spec(options: CustomModelSpecOptions) -> ModelSpec {
    let file_name = options.file_name.as_str();
    let mut name = if !file_name.is_empty() && !file_name.starts_with('.') && !file_name.contains('/') {
        file_name.to_string()
    } else {
        "model.gguf".to_string()
    };
    if name.contains('\\') {
        name = "model.gguf".to_string();
    }
    let identity = format!("{}\0{}\0{}", options.identity, options.size_bytes, options.mtime_ns);
    let digest = hex::encode(Sha256::digest(identity.as_bytes()));
    let revision = digest[..12].to_string();
    let chosen_pooling = options
        .pooling
        .as_deref()
        .unwrap_or(Pooling::Mean.as_str())
        .trim()
        .to_lowercase()
        .parse::<Pooling>()
        .unwrap_or(Pooling::Mean);
    let query = options.query_prefix.unwrap_or_default();
    let document = options.document_prefix.unwrap_or_default();
    let dims = options.dims;
    ModelSpec {
        model_id: CUSTOM_MODEL_ID.to_string(),
        revision,
        display_name: "Custom model".to_string(),
        license_spdx: "NOASSERTION".to_string(),
        source_url: CUSTOM_PLACEHOLDER_URL.to_string(),
        files: vec![ModelFile {
            name,
            role: ModelFileRole::Weights,
            urls: vec![CUSTOM_PLACEHOLDER_URL.to_string()],
            size_bytes: options.size_bytes.max(1),
            sha256: "0".repeat(64),
        }],
        native_dims: dims,
        matryoshka_dims: vec![dims],
        default_dims: dims,
        pooling: chosen_pooling,
        context_tokens: options.context_tokens,
        ubatch_tokens: options.ubatch_tokens,
        query_template: if query.contains("{q}") {
            query
        } else {
            format!("{query}{{q}}")
        },
        document_template: if document.contains("{text}") {
            document
        } else {
            format!("{document}{{text}}")
        },
        modalities: [Modality::Text].into_iter().collect(),
        chunk_tokens: options.chunk_tokens,
        min_similarity: Vec::new(),
        similarity_margin: None,
    }
}

// --------------------------------------------------------------------------------------
// The worker-side supervisor

pub type StaleCleanupFn = Arc<dyn Fn(&EndpointInfo) -> anyhow::Result<()> + Send + Sync>;

/// Keyword arguments of `SmartSearchRuntimeService(...)` that have defaults.
#[derive(Clone)]
pub struct SmartSearchRuntimeServiceOptions {
    pub status: Option<Arc<dyn RuntimeStatusSinkPort>>,
    pub stale_cleanup: Option<StaleCleanupFn>,
    pub interval_seconds: f64,
}

impl Default for SmartSearchRuntimeServiceOptions {
    fn default() -> Self {
        Self {
            status: None,
            stale_cleanup: None,
            interval_seconds: SUPERVISE_INTERVAL_SECONDS,
        }
    }
}

#[derive(Default)]
struct SupervisorState {
    serving: Option<EndpointInfo>,
    model: Option<(ModelSpec, EmbeddingSpace)>,
    failed_space: Option<String>,
    checked_stale: bool,
}

pub struct SmartSearchRuntimeService {
    runtime: Arc<dyn EmbeddingRuntimePort>,
    targets: Arc<dyn RuntimeTargetSourcePort>,
    endpoint_file: PathBuf,
    status: Mutex<Option<Arc<dyn RuntimeStatusSinkPort>>>,
    stale_cleanup: Option<StaleCleanupFn>,
    interval: f64,
    guard: tokio::sync::Mutex<()>,
    state: Mutex<SupervisorState>,
}

impl SmartSearchRuntimeService {
    pub fn new(
        runtime: Arc<dyn EmbeddingRuntimePort>,
        targets: Arc<dyn RuntimeTargetSourcePort>,
        endpoint_file: impl Into<PathBuf>,
        options: SmartSearchRuntimeServiceOptions,
    ) -> Self {
        Self {
            runtime,
            targets,
            endpoint_file: endpoint_file.into(),
            status: Mutex::new(options.status),
            stale_cleanup: options.stale_cleanup,
            interval: options.interval_seconds,
            guard: tokio::sync::Mutex::new(()),
            state: Mutex::new(SupervisorState::default()),
        }
    }

    pub fn endpoint_file(&self) -> &Path {
        &self.endpoint_file
    }

    pub fn failed_space(&self) -> Option<String> {
        self.state.lock().failed_space.clone()
    }

    pub fn current_endpoint(&self) -> Option<EndpointInfo> {
        self.state.lock().serving.clone()
    }

    /// The model and space being served (the status may pick another model or dims than the settings).
    pub fn current_model(&self) -> Option<(ModelSpec, EmbeddingSpace)> {
        self.state.lock().model.clone()
    }

    /// Late binding: the activation service is built after the runtime (it takes our hooks).
    pub fn attach_status(&self, status: Option<Arc<dyn RuntimeStatusSinkPort>>) {
        *self.status.lock() = status;
    }

    pub async fn available(&self) -> Result<bool, SmartSearchRuntimeError> {
        let target = self.targets.target().await?;
        let failed = self.failed_space();
        Ok(target.is_some_and(|target| Some(&target.space.id) != failed.as_ref()))
    }

    /// `starting` hook: start (or restart) the server for `target` right away.
    pub async fn start_now(&self, target: &RuntimeTarget) -> Result<(), SmartSearchRuntimeError> {
        let _guard = self.guard.lock().await;
        self.clean_stale_once();
        if self.failed_space().is_some() {
            self.runtime.stop().await?; // a retry gets a fresh restart budget
            self.state.lock().failed_space = None;
        }
        match self.ensure(target).await {
            Ok(_) | Err(SmartSearchRuntimeError::Failed(_)) => Ok(()), // already reported as `fail(runtime)`
            Err(error) => Err(error),
        }
    }

    /// Used by the worker's provider before embedding: start the server now if needed.
    pub async fn ensure_running(&self) -> Result<EndpointInfo, SmartSearchRuntimeError> {
        let Some(target) = self.targets.target().await? else {
            return Err(
                EmbeddingRuntimeUnavailableError("Smart search has no installed model to serve".to_string()).into(),
            );
        };
        let _guard = self.guard.lock().await;
        self.clean_stale_once();
        if self.failed_space().as_deref() == Some(target.space.id.as_str()) {
            return Err(EmbeddingRuntimeFailedError("The embedding server could not be started".to_string()).into());
        }
        if let Some(serving) = self
            .current_endpoint()
            .filter(|serving| serving.space_id == target.space.id)
            && self
                .current_model()
                .is_some_and(|(_, space)| space.modalities == target.space.modalities)
        {
            if self.runtime.health().await? {
                return Ok(serving);
            }
            remove_endpoint_file(&self.endpoint_file);
            self.state.lock().serving = None;
        }
        self.ensure(&target).await
    }

    /// One supervision step: start, restart (with the runtime's backoff) or stop.
    pub async fn tick(&self) -> Result<(), SmartSearchRuntimeError> {
        let target = self.targets.target().await?;
        let _guard = self.guard.lock().await;
        self.clean_stale_once();
        let Some(target) = target else {
            let stopped_space = self.current_endpoint().map(|serving| serving.space_id);
            if stopped_space.is_some() {
                tracing::info!(
                    target: LOG_TARGET,
                    "Smart search is off or its model was removed; stopping the embedding server"
                );
            }
            self.stop_locked().await?;
            if let Some(space_id) = stopped_space {
                self.notify_stopped(&space_id).await;
            }
            self.state.lock().failed_space = None;
            return Ok(());
        };
        if self.failed_space().as_deref() == Some(target.space.id.as_str()) {
            return Ok(());
        }
        if self
            .current_endpoint()
            .is_some_and(|serving| serving.space_id == target.space.id)
            && self
                .current_model()
                .is_some_and(|(_, space)| space.modalities == target.space.modalities)
        {
            if self.runtime.health().await? {
                return Ok(());
            }
            remove_endpoint_file(&self.endpoint_file); // the API falls back to FTS meanwhile
            self.state.lock().serving = None;
        }
        match self.ensure(&target).await {
            Ok(_) | Err(SmartSearchRuntimeError::Failed(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// After `error(runtime)` → `retry`: forget the give-up and reset the restart budget.
    pub async fn retry(&self) -> Result<(), SmartSearchRuntimeError> {
        let _guard = self.guard.lock().await;
        self.state.lock().failed_space = None;
        self.stop_locked().await
    }

    pub async fn stop(&self) -> Result<(), SmartSearchRuntimeError> {
        let _guard = self.guard.lock().await;
        self.stop_locked().await
    }

    /// Supervise until `stop_event` is cancelled, then stop the server.
    pub async fn run(&self, stop_event: CancellationToken) -> Result<(), SmartSearchRuntimeError> {
        while !stop_event.is_cancelled() {
            // The loop must survive one bad check.
            if let Err(error) = self.tick().await {
                tracing::warn!(target: LOG_TARGET, "Smart search runtime check failed: {}", error_kind(&error));
            }
            tokio::select! {
                _ = stop_event.cancelled() => {}
                _ = tokio::time::sleep(seconds_to_duration(self.interval)) => {}
            }
        }
        self.stop().await
    }

    // ----------------------------------------------------------------------------------

    fn clean_stale_once(&self) {
        {
            let mut state = self.state.lock();
            if state.checked_stale {
                return;
            }
            state.checked_stale = true;
        }
        let Some(stale) = read_endpoint_file(&self.endpoint_file) else {
            remove_endpoint_file(&self.endpoint_file);
            return;
        };
        if let Some(cleanup) = &self.stale_cleanup {
            // Best effort.
            if cleanup(&stale).is_err() {
                tracing::debug!(target: LOG_TARGET, "Leftover embedding server cleanup skipped");
            }
        }
        remove_endpoint_file(&self.endpoint_file);
    }

    async fn ensure(&self, target: &RuntimeTarget) -> Result<EndpointInfo, SmartSearchRuntimeError> {
        let info = match self.runtime.ensure(&target.spec, &target.space, &target.weights).await {
            Ok(info) => info,
            Err(error) => {
                tracing::warn!(
                    target: LOG_TARGET,
                    "The embedding server for {} could not start: {}",
                    target.space.id,
                    error.code
                );
                {
                    let mut state = self.state.lock();
                    state.failed_space = Some(target.space.id.clone());
                    state.serving = None;
                }
                remove_endpoint_file(&self.endpoint_file);
                self.notify(true, &target.space.id).await;
                return Err(
                    EmbeddingRuntimeFailedError("The embedding server could not be started".to_string()).into(),
                );
            }
        };
        let changed = {
            let mut state = self.state.lock();
            state.model = Some((target.spec.clone(), target.space.clone()));
            state.serving.as_ref() != Some(&info)
        };
        if changed {
            if let Err(error) = write_endpoint_file(&self.endpoint_file, &info) {
                return Err(DomainError::simple(
                    "internal_error",
                    format!("Could not write the endpoint file: {}", error.kind()),
                )
                .into());
            }
            self.state.lock().serving = Some(info.clone());
            self.notify(false, &target.space.id).await;
        }
        Ok(info)
    }

    async fn stop_locked(&self) -> Result<(), SmartSearchRuntimeError> {
        self.runtime.stop().await?;
        {
            let mut state = self.state.lock();
            state.serving = None;
            state.model = None;
        }
        remove_endpoint_file(&self.endpoint_file);
        Ok(())
    }

    async fn notify(&self, failed: bool, space_id: &str) {
        let Some(status) = self.status.lock().clone() else {
            return;
        };
        let result = if failed {
            status.runtime_failed(space_id).await
        } else {
            status.runtime_ready(space_id).await
        };
        // Status bookkeeping never breaks the runtime.
        if let Err(error) = result {
            tracing::warn!(target: LOG_TARGET, "Could not record the smart search runtime state: {}", error.code);
        }
    }

    async fn notify_stopped(&self, space_id: &str) {
        let Some(status) = self.status.lock().clone() else {
            return;
        };
        if let Err(error) = status.runtime_stopped(space_id).await {
            tracing::warn!(target: LOG_TARGET, "Could not record the smart search runtime stop: {}", error.code);
        }
    }
}

fn error_kind(error: &SmartSearchRuntimeError) -> &str {
    match error {
        SmartSearchRuntimeError::Unavailable(_) => "EmbeddingRuntimeUnavailableError",
        SmartSearchRuntimeError::Failed(_) => "EmbeddingRuntimeFailedError",
        SmartSearchRuntimeError::Domain(inner) => inner.code.as_str(),
    }
}

/// `SmartSearchHooksPort` of the activation service, in the worker: the runtime side of `starting` (after
/// verification or a runtime retry) and of cancel/remove.
pub struct SmartSearchRuntimeHooks {
    service: Arc<SmartSearchRuntimeService>,
}

impl SmartSearchRuntimeHooks {
    pub fn new(service: Arc<SmartSearchRuntimeService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl SmartSearchHooksPort for SmartSearchRuntimeHooks {
    async fn starting(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError> {
        let target = RuntimeTarget {
            spec: spec.clone(),
            space: space.clone(),
            weights: weights.to_path_buf(),
        };
        Ok(self.service.start_now(&target).await?)
    }

    async fn update_ready(&self, spec: &ModelSpec, space: &EmbeddingSpace, _weights: &Path) -> Result<(), DomainError> {
        // The active space keeps serving until the blue/green flip (`reembed`); the supervisor then follows the
        // status to the new space.
        tracing::info!(
            target: LOG_TARGET,
            "Smart search model {}@{} is ready for {}",
            spec.model_id,
            spec.revision,
            space.id
        );
        Ok(())
    }

    async fn stopped(&self, _space_id: Option<&str>) -> Result<(), DomainError> {
        Ok(self.service.stop().await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::smart_search::{SmartSearchErrorCode, space_id_for};
    use bento_ports::models::InstalledModel;

    fn eg2() -> ModelSpec {
        ModelSpec {
            model_id: "embeddinggemma-2-q8_0".to_string(),
            revision: "6ea3e3a309d12a4779cfda98b8c19800d2d5da71".to_string(),
            display_name: "EmbeddingGemma 2".to_string(),
            license_spdx: "Apache-2.0".to_string(),
            source_url: "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF".to_string(),
            files: vec![ModelFile {
                name: "embeddinggemma-2-Q8_0.gguf".to_string(),
                role: ModelFileRole::Weights,
                urls: vec!["https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/x/e.gguf".to_string()],
                size_bytes: 309_855_456,
                sha256: "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135".to_string(),
            }],
            native_dims: 768,
            matryoshka_dims: vec![768, 512, 256, 128],
            default_dims: 768,
            pooling: Pooling::Mean,
            context_tokens: 2048,
            ubatch_tokens: 2048,
            query_template: "task: search result | query: {q}".to_string(),
            document_template: "title: {title} | text: {text}".to_string(),
            modalities: [Modality::Text].into_iter().collect(),
            chunk_tokens: 512,
            min_similarity: Vec::new(),
            similarity_margin: None,
        }
    }

    fn qwen() -> ModelSpec {
        ModelSpec {
            model_id: "qwen3-embedding-0.6b-q8_0".to_string(),
            revision: "370f27d7550e0def9b39c1f16d3fbaa13aa67728".to_string(),
            files: vec![ModelFile {
                name: "Qwen3-Embedding-0.6B-Q8_0.gguf".to_string(),
                role: ModelFileRole::Weights,
                urls: vec!["https://huggingface.co/Qwen/q.gguf".to_string()],
                size_bytes: 639_150_592,
                sha256: "06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439".to_string(),
            }],
            native_dims: 1024,
            matryoshka_dims: vec![1024, 768, 512, 256],
            default_dims: 1024,
            pooling: Pooling::Last,
            ..eg2()
        }
    }

    fn space(spec: &ModelSpec, dims: Option<i64>) -> EmbeddingSpace {
        spec.space(dims, false).unwrap()
    }

    #[derive(Default)]
    struct FakeRuntime {
        healthy: Mutex<bool>,
        fail: Mutex<bool>,
        ensure_calls: Mutex<Vec<String>>,
        stops: Mutex<i64>,
        launches: Mutex<i64>,
    }

    fn fake_runtime(fail: bool) -> Arc<FakeRuntime> {
        let runtime = FakeRuntime::default();
        *runtime.healthy.lock() = true;
        *runtime.fail.lock() = fail;
        Arc::new(runtime)
    }

    #[async_trait]
    impl EmbeddingRuntimePort for FakeRuntime {
        async fn ensure(
            &self,
            _spec: &ModelSpec,
            space: &EmbeddingSpace,
            weights: &Path,
        ) -> Result<EndpointInfo, DomainError> {
            self.ensure_calls.lock().push(space.id.clone());
            if *self.fail.lock() {
                return Err(DomainError::simple("no_start", "no start"));
            }
            let launches = {
                let mut launches = self.launches.lock();
                *launches += 1;
                *launches
            };
            Ok(EndpointInfo {
                space_id: space.id.clone(),
                base_url: format!("http+unix:///run/embedder-{launches}.sock"),
                api_key_file: weights
                    .parent()
                    .unwrap_or(Path::new(""))
                    .join(format!("embedder-{launches}.key")),
                pid: Some(1000 + launches),
                started_at: "2026-11-26T00:00:00+00:00".to_string(),
            })
        }

        async fn stop(&self) -> Result<(), DomainError> {
            *self.stops.lock() += 1;
            Ok(())
        }

        async fn health(&self) -> Result<bool, DomainError> {
            Ok(*self.healthy.lock())
        }

        fn endpoint(&self) -> Option<EndpointInfo> {
            None
        }
    }

    struct FakeTargets(Mutex<Option<RuntimeTarget>>);

    #[async_trait]
    impl RuntimeTargetSourcePort for FakeTargets {
        async fn target(&self) -> Result<Option<RuntimeTarget>, DomainError> {
            Ok(self.0.lock().clone())
        }
    }

    #[derive(Default)]
    struct FakeStatus {
        events: Mutex<Vec<(String, String)>>,
        stopped: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl RuntimeStatusSinkPort for FakeStatus {
        async fn runtime_ready(&self, space_id: &str) -> Result<(), DomainError> {
            self.events.lock().push(("ready".to_string(), space_id.to_string()));
            Ok(())
        }

        async fn runtime_failed(&self, space_id: &str) -> Result<(), DomainError> {
            self.events.lock().push(("failed".to_string(), space_id.to_string()));
            Ok(())
        }

        async fn runtime_stopped(&self, space_id: &str) -> Result<(), DomainError> {
            self.stopped.lock().push(space_id.to_string());
            Ok(())
        }
    }

    fn target_for(dir: &Path, spec: ModelSpec) -> RuntimeTarget {
        RuntimeTarget {
            space: space(&spec, None),
            weights: dir.join(&spec.weights().name),
            spec,
        }
    }

    fn service_for(
        dir: &Path,
        runtime: Arc<FakeRuntime>,
        targets: Arc<FakeTargets>,
        status: Option<Arc<FakeStatus>>,
    ) -> SmartSearchRuntimeService {
        SmartSearchRuntimeService::new(
            runtime,
            targets,
            endpoint_file_path(&dir.join("data")),
            SmartSearchRuntimeServiceOptions {
                status: status.map(|status| status as Arc<dyn RuntimeStatusSinkPort>),
                ..SmartSearchRuntimeServiceOptions::default()
            },
        )
    }

    fn targets(target: Option<RuntimeTarget>) -> Arc<FakeTargets> {
        Arc::new(FakeTargets(Mutex::new(target)))
    }

    #[tokio::test]
    async fn tick_starts_the_server_and_publishes_embedder_json() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, status) = (fake_runtime(false), Arc::new(FakeStatus::default()));
        let service = service_for(
            dir.path(),
            runtime,
            targets(Some(target_for(dir.path(), eg2()))),
            Some(status.clone()),
        );

        service.tick().await.unwrap();

        let path = dir.path().join("data").join("run").join("embedder.json");
        let payload: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            payload,
            serde_json::json!({
                "space_id": space(&eg2(), None).id,
                "base_url": "http+unix:///run/embedder-1.sock",
                "api_key_file": dir.path().join("embedder-1.key").to_string_lossy(),
                "pid": 1001,
                "started_at": "2026-11-26T00:00:00+00:00",
            })
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(
            *status.events.lock(),
            vec![("ready".to_string(), space(&eg2(), None).id)]
        );
        assert_eq!(service.current_endpoint(), read_endpoint_file(&path));
    }

    #[tokio::test]
    async fn healthy_server_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = fake_runtime(false);
        let service = service_for(
            dir.path(),
            runtime.clone(),
            targets(Some(target_for(dir.path(), eg2()))),
            None,
        );

        service.tick().await.unwrap();
        service.tick().await.unwrap();

        assert_eq!(*runtime.ensure_calls.lock(), vec![space(&eg2(), None).id]);
    }

    #[tokio::test]
    async fn unhealthy_server_is_restarted_and_the_file_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, status) = (fake_runtime(false), Arc::new(FakeStatus::default()));
        let service = service_for(
            dir.path(),
            runtime.clone(),
            targets(Some(target_for(dir.path(), eg2()))),
            Some(status.clone()),
        );
        service.tick().await.unwrap();

        *runtime.healthy.lock() = false;
        service.tick().await.unwrap();

        let id = space(&eg2(), None).id;
        assert_eq!(*runtime.ensure_calls.lock(), vec![id.clone(), id.clone()]);
        assert_eq!(read_endpoint_file(service.endpoint_file()).unwrap().pid, Some(1002));
        assert_eq!(
            *status.events.lock(),
            vec![("ready".to_string(), id.clone()), ("ready".to_string(), id)]
        );
    }

    #[tokio::test]
    async fn server_stops_when_smart_search_is_off_or_the_model_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = fake_runtime(false);
        let source = targets(Some(target_for(dir.path(), eg2())));
        let service = service_for(dir.path(), runtime.clone(), source.clone(), None);
        service.tick().await.unwrap();
        assert!(service.endpoint_file().exists());

        *source.0.lock() = None;
        service.tick().await.unwrap();

        assert_eq!(*runtime.stops.lock(), 1);
        assert!(!service.endpoint_file().exists());
        assert!(service.current_endpoint().is_none());
    }

    #[tokio::test]
    async fn space_change_starts_the_new_space() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = fake_runtime(false);
        let source = targets(Some(target_for(dir.path(), eg2())));
        let service = service_for(dir.path(), runtime.clone(), source.clone(), None);
        service.tick().await.unwrap();

        *source.0.lock() = Some(target_for(dir.path(), qwen()));
        service.tick().await.unwrap();

        assert_eq!(
            *runtime.ensure_calls.lock(),
            vec![space(&eg2(), None).id, space(&qwen(), None).id]
        );
        assert_eq!(
            read_endpoint_file(service.endpoint_file()).unwrap().space_id,
            space(&qwen(), None).id
        );
    }

    #[tokio::test]
    async fn start_failure_is_error_runtime_until_retry() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, status) = (fake_runtime(true), Arc::new(FakeStatus::default()));
        let service = service_for(
            dir.path(),
            runtime.clone(),
            targets(Some(target_for(dir.path(), eg2()))),
            Some(status.clone()),
        );
        let id = space(&eg2(), None).id;

        service.tick().await.unwrap();
        service.tick().await.unwrap(); // gave up: no new attempt

        assert_eq!(*runtime.ensure_calls.lock(), vec![id.clone()]);
        assert_eq!(service.failed_space(), Some(id.clone()));
        assert_eq!(*status.events.lock(), vec![("failed".to_string(), id.clone())]);
        assert!(!service.endpoint_file().exists());
        assert!(!service.available().await.unwrap());
        assert!(matches!(
            service.ensure_running().await,
            Err(SmartSearchRuntimeError::Failed(_))
        ));

        *runtime.fail.lock() = false;
        service.retry().await.unwrap();
        service.tick().await.unwrap();

        assert_eq!(*runtime.ensure_calls.lock(), vec![id.clone(), id]);
        assert!(service.failed_space().is_none());
        assert!(service.endpoint_file().exists());
    }

    #[tokio::test]
    async fn ensure_running_needs_a_target_and_reuses_a_healthy_server() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = fake_runtime(false);
        let source = targets(None);
        let service = service_for(dir.path(), runtime.clone(), source.clone(), None);
        assert!(matches!(
            service.ensure_running().await,
            Err(SmartSearchRuntimeError::Unavailable(_))
        ));

        *source.0.lock() = Some(target_for(dir.path(), eg2()));
        let first = service.ensure_running().await.unwrap();
        let second = service.ensure_running().await.unwrap();

        assert_eq!(first, second);
        assert_eq!(*runtime.ensure_calls.lock(), vec![space(&eg2(), None).id]);
    }

    #[tokio::test]
    async fn run_stops_the_server_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = fake_runtime(false);
        let service = Arc::new(SmartSearchRuntimeService::new(
            runtime.clone(),
            targets(Some(target_for(dir.path(), eg2()))),
            endpoint_file_path(&dir.path().join("data")),
            SmartSearchRuntimeServiceOptions {
                interval_seconds: 0.01,
                ..SmartSearchRuntimeServiceOptions::default()
            },
        ));
        let stop = CancellationToken::new();
        let task = {
            let (service, stop) = (service.clone(), stop.clone());
            tokio::spawn(async move { service.run(stop).await })
        };
        for _ in 0..200 {
            if service.current_endpoint().is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        stop.cancel();
        task.await.unwrap().unwrap();

        assert_eq!(*runtime.ensure_calls.lock(), vec![space(&eg2(), None).id]);
        assert_eq!(*runtime.stops.lock(), 1);
        assert!(!service.endpoint_file().exists());
    }

    #[tokio::test]
    async fn leftover_endpoint_file_is_cleaned_up_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = endpoint_file_path(&dir.path().join("data"));
        let stale = EndpointInfo {
            space_id: space(&eg2(), None).id,
            base_url: "http+unix:///old.sock".to_string(),
            api_key_file: dir.path().join("old.key"),
            pid: Some(4242),
            started_at: "2026-11-25T00:00:00+00:00".to_string(),
        };
        write_endpoint_file(&path, &stale).unwrap();
        let seen: Arc<Mutex<Vec<EndpointInfo>>> = Arc::default();
        let cleanup: StaleCleanupFn = {
            let seen = seen.clone();
            Arc::new(move |info: &EndpointInfo| {
                seen.lock().push(info.clone());
                Ok(())
            })
        };
        let service = SmartSearchRuntimeService::new(
            fake_runtime(false),
            targets(None),
            path.clone(),
            SmartSearchRuntimeServiceOptions {
                stale_cleanup: Some(cleanup),
                ..SmartSearchRuntimeServiceOptions::default()
            },
        );

        service.tick().await.unwrap();
        service.tick().await.unwrap();

        assert_eq!(*seen.lock(), vec![stale]);
        assert!(!path.exists());
    }

    #[test]
    fn endpoint_file_round_trip_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run").join("embedder.json");
        let info = EndpointInfo {
            space_id: space(&eg2(), None).id,
            base_url: "http://127.0.0.1:50123".to_string(),
            api_key_file: dir.path().join("k.key"),
            pid: Some(77),
            started_at: "2026-11-26T10:00:00+00:00".to_string(),
        };
        write_endpoint_file(&path, &info).unwrap();
        assert_eq!(read_endpoint_file(&path), Some(info));

        let external = EndpointInfo {
            space_id: space(&eg2(), None).id,
            base_url: "http://llama:8080".to_string(),
            api_key_file: PathBuf::new(),
            pid: None,
            started_at: "t".to_string(),
        };
        write_endpoint_file(&path, &external).unwrap();
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["api_key_file"], "");
        assert_eq!(read_endpoint_file(&path), Some(external));

        for bad in [
            "{",
            "[]",
            r#"{"space_id": "", "base_url": "http://x"}"#,
            r#"{"space_id": "s", "base_url": "ftp://x"}"#,
            r#"{"space_id": "s", "base_url": "http://x", "pid": true}"#,
        ] {
            fs::write(&path, bad).unwrap();
            assert_eq!(read_endpoint_file(&path), None, "{bad}");
        }
        assert_eq!(read_endpoint_file(&dir.path().join("missing.json")), None);
    }

    #[tokio::test]
    async fn endpoint_file_reader_follows_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = endpoint_file_path(dir.path());
        let reader = EndpointFileReader::new(path.clone());
        let runtime_view = EndpointFileRuntime::new(path.clone());
        assert!(reader.call().is_none());
        assert!(!runtime_view.health().await.unwrap());
        let unavailable = runtime_view
            .ensure(&eg2(), &space(&eg2(), None), &dir.path().join("w.gguf"))
            .await;
        assert_eq!(unavailable.unwrap_err().code, EMBEDDING_RUNTIME_UNAVAILABLE);

        let id = space(&eg2(), None).id;
        let first = EndpointInfo {
            space_id: id.clone(),
            base_url: "http://127.0.0.1:1".to_string(),
            api_key_file: dir.path().join("a.key"),
            pid: Some(1),
            started_at: "t1".to_string(),
        };
        write_endpoint_file(&path, &first).unwrap();
        assert_eq!(reader.call(), Some(first));
        let second = EndpointInfo {
            space_id: id,
            base_url: "http://127.0.0.1:22".to_string(),
            api_key_file: dir.path().join("bb.key"),
            pid: Some(22),
            started_at: "t22".to_string(),
        };
        write_endpoint_file(&path, &second).unwrap();
        assert_eq!(reader.call(), Some(second.clone()));
        assert_eq!(runtime_view.endpoint(), Some(second));
        fs::remove_file(&path).unwrap();
        assert!(reader.call().is_none());
    }

    #[test]
    fn custom_model_spec_prefixes_pooling_and_revision() {
        let spec = custom_model_spec(CustomModelSpecOptions {
            file_name: "mi-modelo.gguf".to_string(),
            identity: "/models/mi-modelo.gguf".to_string(),
            size_bytes: 1234,
            mtime_ns: 1,
            dims: 384,
            pooling: Some("CLS".to_string()),
            query_prefix: Some("query: ".to_string()),
            document_prefix: Some("passage: ".to_string()),
            ..CustomModelSpecOptions::default()
        });
        assert_eq!(spec.model_id, CUSTOM_MODEL_ID);
        assert_eq!(spec.pooling, Pooling::Cls);
        assert_eq!(spec.format_query(" playa "), "query: playa");
        assert_eq!(spec.format_document("arena", Some("x.txt")), "passage: arena");
        assert_eq!(space(&spec, None).id, format!("custom@{}/384", spec.revision));

        let templated = custom_model_spec(CustomModelSpecOptions {
            file_name: "m.gguf".to_string(),
            identity: "/m.gguf".to_string(),
            size_bytes: 1,
            mtime_ns: 1,
            dims: 8,
            pooling: Some("rank".to_string()),
            query_prefix: Some("Q[{q}]".to_string()),
            document_prefix: Some("{title}: {text}".to_string()),
            ..CustomModelSpecOptions::default()
        });
        assert_eq!(templated.pooling, Pooling::Mean);
        assert_eq!(templated.format_query("a"), "Q[a]");
        assert_eq!(templated.format_document("b", None), "none: b");

        let plain = custom_model_spec(CustomModelSpecOptions {
            file_name: ".hidden".to_string(),
            identity: "/h".to_string(),
            dims: 8,
            ..CustomModelSpecOptions::default()
        });
        assert_eq!(plain.weights().name, "model.gguf");
        assert_eq!(plain.format_query("a"), "a");
        assert_eq!(plain.format_document("b", None), "b");

        let base = CustomModelSpecOptions {
            file_name: "m.gguf".to_string(),
            identity: "/m.gguf".to_string(),
            size_bytes: 1,
            dims: 8,
            ..CustomModelSpecOptions::default()
        };
        let changed = custom_model_spec(CustomModelSpecOptions {
            mtime_ns: 2,
            ..base.clone()
        });
        let same = custom_model_spec(CustomModelSpecOptions { mtime_ns: 1, ..base });
        assert_ne!(changed.revision, same.revision);
    }

    // Status-driven targets (managed mode in the worker) -------------------------------------

    fn small_eg2() -> ModelSpec {
        let mut spec = eg2();
        spec.files[0].size_bytes = 4;
        spec
    }

    struct OneModelCatalog;

    impl ModelCatalogPort for OneModelCatalog {
        fn default(&self) -> ModelSpec {
            small_eg2()
        }

        fn get(&self, model_id: &str, revision: Option<&str>) -> Option<ModelSpec> {
            let spec = small_eg2();
            (model_id == spec.model_id && revision.is_none_or(|rev| rev == spec.revision)).then_some(spec)
        }

        fn all(&self) -> Vec<ModelSpec> {
            vec![small_eg2()]
        }
    }

    struct LayoutStore {
        root: PathBuf,
    }

    impl ModelStorePort for LayoutStore {
        fn installed(&self) -> Result<Vec<InstalledModel>, DomainError> {
            Ok(Vec::new())
        }

        fn path_for(&self, spec: &ModelSpec, file: &ModelFile) -> PathBuf {
            self.root.join(&spec.model_id).join(&spec.revision).join(&file.name)
        }

        fn part_path_for(&self, spec: &ModelSpec, file: &ModelFile) -> PathBuf {
            self.path_for(spec, file).with_extension("part")
        }

        fn free_bytes(&self) -> Result<i64, DomainError> {
            Ok(0)
        }

        fn remove(&self, _spec: &ModelSpec) -> Result<i64, DomainError> {
            Ok(0)
        }

        fn verify(&self, _spec: &ModelSpec) -> Result<bool, DomainError> {
            Ok(true)
        }
    }

    fn status_targets(dir: &Path, status: SmartSearchStatus) -> (StatusRuntimeTargets, Arc<LayoutStore>) {
        let store = Arc::new(LayoutStore {
            root: dir.join("models"),
        });
        let load: LoadStatusFn = Arc::new(move || {
            let status = status.clone();
            Box::pin(async move { Ok(status) })
        });
        (
            StatusRuntimeTargets::new(Arc::new(OneModelCatalog), store.clone(), load),
            store,
        )
    }

    fn with_space(state: SmartSearchState, space_id: &str) -> SmartSearchStatus {
        SmartSearchStatus {
            state,
            space_id: Some(space_id.to_string()),
            ..SmartSearchStatus::default()
        }
    }

    fn install_weights(store: &LayoutStore) -> PathBuf {
        let spec = small_eg2();
        let weights = store.path_for(&spec, &spec.weights());
        fs::create_dir_all(weights.parent().unwrap()).unwrap();
        fs::write(&weights, b"gguf").unwrap();
        weights
    }

    #[tokio::test]
    async fn status_names_the_space_once_the_weights_are_installed() {
        let dir = tempfile::tempdir().unwrap();
        let space_id = space(&small_eg2(), Some(256)).id;
        let (source, store) = status_targets(dir.path(), with_space(SmartSearchState::Starting, &space_id));
        assert!(source.target().await.unwrap().is_none());

        let weights = install_weights(&store);
        let target = source.target().await.unwrap().unwrap();

        assert_eq!(target.space.id, space_id);
        assert_eq!(target.space.dims, 256);
        assert_eq!(target.weights, weights);
    }

    #[tokio::test]
    async fn an_unreadable_status_is_an_error_not_an_off_switch() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(LayoutStore {
            root: dir.path().join("models"),
        });
        let load: LoadStatusFn =
            Arc::new(|| Box::pin(async { Err(DomainError::simple("internal_error", "database is locked")) }));
        let source = StatusRuntimeTargets::new(Arc::new(OneModelCatalog), store, load);
        assert_eq!(source.target().await.unwrap_err().code, "internal_error");
    }

    #[tokio::test]
    async fn only_serving_states_have_a_target() {
        let dir = tempfile::tempdir().unwrap();
        let space_id = space(&small_eg2(), None).id;
        for state in [
            SmartSearchState::Starting,
            SmartSearchState::Indexing,
            SmartSearchState::Ready,
        ] {
            let (source, store) = status_targets(dir.path(), with_space(state, &space_id));
            install_weights(&store);
            assert!(source.target().await.unwrap().is_some(), "{state:?}");
        }
        let others = vec![
            SmartSearchStatus::default(),
            with_space(SmartSearchState::Downloading, &space_id),
            with_space(SmartSearchState::Verifying, &space_id),
            SmartSearchStatus {
                error_code: Some(SmartSearchErrorCode::Runtime),
                failed_step: Some(SmartSearchState::Starting),
                ..with_space(SmartSearchState::Error, &space_id)
            },
            with_space(SmartSearchState::Ready, "legacy:jina/768"),
            with_space(
                SmartSearchState::Ready,
                &space_id_for(&qwen().model_id, &qwen().revision, 1024),
            ),
        ];
        for status in others {
            let (source, _) = status_targets(dir.path(), status.clone());
            assert!(source.target().await.unwrap().is_none(), "{status:?}");
        }
    }

    #[tokio::test]
    async fn hooks_start_on_starting_and_stop_on_removal() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, status) = (fake_runtime(false), Arc::new(FakeStatus::default()));
        let service = Arc::new(service_for(dir.path(), runtime.clone(), targets(None), None));
        service.attach_status(Some(status.clone()));
        let hooks = SmartSearchRuntimeHooks::new(service.clone());
        let small = space(&eg2(), Some(256));

        hooks
            .starting(&eg2(), &small, &dir.path().join("w.gguf"))
            .await
            .unwrap();

        assert_eq!(*runtime.ensure_calls.lock(), vec![small.id.clone()]);
        assert_eq!(*status.events.lock(), vec![("ready".to_string(), small.id.clone())]);
        assert_eq!(service.current_model(), Some((eg2(), small.clone())));
        assert!(service.endpoint_file().exists());

        hooks
            .update_ready(&qwen(), &space(&qwen(), None), &dir.path().join("q.gguf"))
            .await
            .unwrap();
        assert_eq!(runtime.ensure_calls.lock().len(), 1);

        hooks.stopped(Some(&small.id)).await.unwrap();
        assert_eq!(*runtime.stops.lock(), 1);
        assert!(service.current_model().is_none());
        assert!(!service.endpoint_file().exists());
    }

    #[tokio::test]
    async fn starting_hook_clears_a_previous_give_up() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = fake_runtime(true);
        let target = target_for(dir.path(), eg2());
        let service = Arc::new(service_for(
            dir.path(),
            runtime.clone(),
            targets(Some(target.clone())),
            None,
        ));
        service.tick().await.unwrap();
        assert_eq!(service.failed_space(), Some(target.space.id.clone()));

        *runtime.fail.lock() = false;
        SmartSearchRuntimeHooks::new(service.clone())
            .starting(&target.spec, &target.space, &target.weights)
            .await
            .unwrap();

        assert!(service.failed_space().is_none());
        assert!(service.current_endpoint().is_some());
    }

    #[tokio::test]
    async fn stopping_because_nothing_should_be_served_tells_the_status_sink() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, status) = (fake_runtime(false), Arc::new(FakeStatus::default()));
        let source = targets(Some(target_for(dir.path(), eg2())));
        let service = service_for(dir.path(), runtime, source.clone(), Some(status.clone()));

        service.tick().await.unwrap();
        *source.0.lock() = None; // removed, turned off, or downloading again
        service.tick().await.unwrap();
        service.tick().await.unwrap(); // already stopped: no second notice

        let id = space(&eg2(), None).id;
        assert_eq!(*status.stopped.lock(), vec![id.clone()]);
        assert_eq!(*status.events.lock(), vec![("ready".to_string(), id)]);
    }
}

//! Smart search wiring from settings, shared by the worker (owns the server) and the API (reads embedder.json).
//!
//! Providers (`embeddings_provider`):
//! - `disabled`: no vectors. `mock`: deterministic hash vectors (tests, development).
//! - `managed`: the manifest model the person activated, served by a Bento-supervised llama-server.
//! - `custom`: the person's own GGUF (`custom_model_path`, Advanced), served the same way.
//!
//! With `embedding_server_url` set, Bento spawns no server and talks to that one instead.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use bento_adapters::embeddings::disabled::DisabledEmbeddingProvider;
use bento_adapters::embeddings::llama_cpp::{
    AvailabilityCheck, EndpointSource, EnsureEndpoint, LlamaCppEmbeddingProvider, LlamaCppEmbeddingProviderOptions,
    ModelSource,
};
use bento_adapters::embeddings::mock::MockEmbeddingProvider;
use bento_adapters::runtime::addon_manager::{RuntimeAddonManager, RuntimeAddonManagerOptions};
use bento_adapters::runtime::in_process::{InProcessEmbeddingRuntime, InProcessRuntimeOptions};
use bento_adapters::runtime::llama_server_process::{
    EnsureBinary, ExternalEmbeddingServer, LlamaServerProcess, LlamaServerProcessOptions, ResolveLlamaServerOptions,
    normalize_server_url, resolve_llama_server_binary,
};
use bento_application::smart_search::runtime::{
    CustomModelSpecOptions, EndpointFileReader, LoadStatusFn, RuntimeStatusSinkPort, RuntimeTarget,
    RuntimeTargetSourcePort, SmartSearchRuntimeHooks, SmartSearchRuntimeService, SmartSearchRuntimeServiceOptions,
    StaleCleanupFn, StatusRuntimeTargets, custom_model_spec, endpoint_file_path, run_dir_path, weights_installed,
};
use bento_domain::errors::DomainError;
use bento_domain::smart_search::{
    DEFAULT_CHUNK_TOKENS, EmbeddingSpace, ModelSpec, default_embedding_threads, parse_space_id,
};
use bento_ports::models::{EmbeddingRuntimePort, EndpointInfo, ModelCatalogPort, ModelStorePort};
use futures::future::BoxFuture;

use crate::settings::Settings;

const LOGGER: &str = "bento.embeddings.setup";

pub const SMART_PROVIDERS: [&str; 2] = ["managed", "custom"];
/// The pre-Stage-24 default pointed at a hand-started server; it no longer means "external server".
pub const LEGACY_DEFAULT_SERVER_URL: &str = "http://127.0.0.1:8080/v1/embeddings";

/// The provider flavours `get_embedding_provider` may return.
#[derive(Clone)]
pub enum EmbeddingProvider {
    Disabled(Arc<DisabledEmbeddingProvider>),
    Mock(Arc<MockEmbeddingProvider>),
    LlamaCpp(Arc<LlamaCppEmbeddingProvider>),
}

impl EmbeddingProvider {
    pub fn is_disabled(&self) -> bool {
        matches!(self, Self::Disabled(_))
    }
}

/// `LlamaServerProcess | ExternalEmbeddingServer | InProcessEmbeddingRuntime` (Android: llama.cpp linked into the
/// engine, query embeddings only).
#[derive(Clone)]
pub enum EmbeddingRuntime {
    Process(Arc<LlamaServerProcess>),
    External(Arc<ExternalEmbeddingServer>),
    InProcess(Arc<InProcessEmbeddingRuntime>),
}

impl EmbeddingRuntime {
    pub fn as_port(&self) -> Arc<dyn EmbeddingRuntimePort> {
        match self {
            Self::Process(process) => process.clone(),
            Self::External(server) => server.clone(),
            Self::InProcess(runtime) => runtime.clone(),
        }
    }
}

#[derive(Clone)]
pub struct WorkerEmbedding {
    pub provider: EmbeddingProvider,
    pub runtime: Option<Arc<SmartSearchRuntimeService>>,
    pub dimensions: i64,
    pub chunk_tokens: i64,
}

impl WorkerEmbedding {
    /// For the activation service (`SmartSearchHooksPort`): start on `starting`, stop on cancel/remove.
    pub fn hooks(&self) -> Option<SmartSearchRuntimeHooks> {
        self.runtime
            .as_ref()
            .map(|runtime| SmartSearchRuntimeHooks::new(runtime.clone()))
    }
}

pub fn data_dir_of(settings: &Settings) -> PathBuf {
    let raw = expand_user(&settings.data_dir);
    let absolute = if raw.is_absolute() {
        raw
    } else {
        std::env::current_dir().map(|cwd| cwd.join(&raw)).unwrap_or(raw)
    };
    resolve_lenient(&absolute)
}

fn expand_user(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    PathBuf::from(raw)
}

/// `Path.resolve(strict=False)`: canonicalize the longest existing prefix.
fn resolve_lenient(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            let mut out = canonical;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

pub fn configured_server_url(settings: &Settings) -> Option<String> {
    configured_server_url_from(&settings.embedding_server_url)
}

fn configured_server_url_from(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw == LEGACY_DEFAULT_SERVER_URL {
        return None;
    }
    normalize_server_url(Some(raw))
}

pub fn embedding_threads(settings: &Settings, cpu_count: Option<i64>) -> i64 {
    embedding_threads_from(Some(settings.embedding_threads), cpu_count)
}

fn embedding_threads_from(value: Option<i64>, cpu_count: Option<i64>) -> i64 {
    if let Some(value) = value.filter(|v| *v > 0) {
        return value;
    }
    let cores = cpu_count.filter(|c| *c > 0).unwrap_or_else(host_cpu_count);
    default_embedding_threads(cores)
}

/// `os.cpu_count()`: logical CPUs.
pub fn host_cpu_count() -> i64 {
    std::thread::available_parallelism()
        .map(|n| n.get() as i64)
        .unwrap_or(1)
}

/// The models-download adapters: the packaged manifest catalog and the `<data_dir>/models` store.
pub fn default_model_ports(
    settings: &Settings,
) -> (Option<Arc<dyn ModelCatalogPort>>, Option<Arc<dyn ModelStorePort>>) {
    match crate::models::packaged_model_catalog() {
        Ok(catalog) => {
            let store = crate::models::model_store(data_dir_of(settings));
            (Some(Arc::new(catalog)), Some(Arc::new(store)))
        }
        Err(err) => {
            // Managed mode then reports "not installed".
            tracing::warn!(target: LOGGER, "Managed smart search models are unavailable: {}", err.code);
            (None, None)
        }
    }
}

/// `RuntimeTargetSourcePort` from settings: which model and space to serve, and whether it is installed.
///
/// In `managed` mode with `load_status` (the worker), the persisted smart search status decides the space and
/// when to serve (`StatusRuntimeTargets`); without it the settings name the model and dims.
pub struct SettingsRuntimeTargets {
    settings: Settings,
    provider: Option<String>,
    catalog: Option<Arc<dyn ModelCatalogPort>>,
    store: Option<Arc<dyn ModelStorePort>>,
    status_targets: Option<StatusRuntimeTargets>,
}

impl SettingsRuntimeTargets {
    pub fn new(
        settings: &Settings,
        catalog: Option<Arc<dyn ModelCatalogPort>>,
        store: Option<Arc<dyn ModelStorePort>>,
        load_status: Option<LoadStatusFn>,
        provider: Option<String>,
    ) -> Self {
        let status_targets = match (&catalog, &store, load_status) {
            (Some(catalog), Some(store), Some(load_status)) => {
                Some(StatusRuntimeTargets::new(catalog.clone(), store.clone(), load_status))
            }
            _ => None,
        };
        Self {
            settings: settings.clone(),
            provider,
            catalog,
            store,
            status_targets,
        }
    }

    pub fn provider(&self) -> String {
        self.provider
            .clone()
            .unwrap_or_else(|| self.settings.embeddings_provider.clone())
    }

    /// The configured spec and space, whether or not its file is installed yet.
    pub fn model(&self) -> Option<(ModelSpec, EmbeddingSpace)> {
        match self.provider().as_str() {
            "managed" => {
                let spec = self.managed_spec()?;
                let space = spec.space(Some(self.managed_dims(&spec)), false).ok()?;
                Some((spec, space))
            }
            "custom" => {
                let (spec, _) = self.custom()?;
                let space = spec.space(None, false).ok()?;
                Some((spec, space))
            }
            _ => None,
        }
    }

    pub async fn target(&self) -> Option<RuntimeTarget> {
        match self.provider().as_str() {
            "managed" => {
                if let Some(status_targets) = &self.status_targets {
                    return status_targets.target().await.ok().flatten();
                }
                let spec = self.managed_spec()?;
                let store = self.store.as_ref()?;
                let weights = store.path_for(&spec, spec.weights());
                if !weights_installed(&weights, &spec) {
                    return None;
                }
                let space = spec.space(Some(self.managed_dims(&spec)), false).ok()?;
                Some(RuntimeTarget { spec, space, weights })
            }
            "custom" => {
                let (spec, path) = self.custom()?;
                let space = spec.space(None, false).ok()?;
                Some(RuntimeTarget {
                    spec,
                    space,
                    weights: path,
                })
            }
            _ => None,
        }
    }

    fn managed_spec(&self) -> Option<ModelSpec> {
        let catalog = self.catalog.as_ref()?;
        let model_id = self.settings.smart_search_model.trim();
        let found = if model_id.is_empty() {
            None
        } else {
            catalog.get(model_id, None)
        };
        Some(found.unwrap_or_else(|| catalog.default()))
    }

    fn managed_dims(&self, spec: &ModelSpec) -> i64 {
        let dims = self.settings.embedding_dimensions;
        if spec.matryoshka_dims.contains(&dims) {
            dims
        } else {
            spec.default_dims
        }
    }

    fn custom(&self) -> Option<(ModelSpec, PathBuf)> {
        let configured = self.settings.custom_model_path.trim();
        if configured.is_empty() {
            return None;
        }
        let mut path = expand_user(configured);
        if !path.is_absolute() {
            let base = data_dir_of(&self.settings);
            let parent = base.parent().map(Path::to_path_buf).unwrap_or(base);
            path = resolve_lenient(&parent.join(&path));
        }
        let metadata = std::fs::metadata(&path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let mtime_ns = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_nanos()).ok())
            .unwrap_or(0);
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let spec = custom_model_spec(CustomModelSpecOptions {
            file_name,
            identity: path.to_string_lossy().into_owned(),
            size_bytes: metadata.len() as i64,
            mtime_ns,
            dims: self.settings.embedding_dimensions,
            pooling: Some(self.settings.custom_pooling.clone()),
            query_prefix: Some(self.settings.custom_query_prefix.clone()),
            document_prefix: Some(self.settings.custom_document_prefix.clone()),
            ..Default::default()
        });
        Some((spec, path))
    }
}

#[async_trait]
impl RuntimeTargetSourcePort for SettingsRuntimeTargets {
    async fn target(&self) -> Result<Option<RuntimeTarget>, DomainError> {
        // A status that cannot be read now is an error for the supervisor (it keeps the server running), not
        // "nothing to serve" (which would stop it).
        if self.provider() == "managed"
            && let Some(status_targets) = &self.status_targets
        {
            return status_targets.target().await;
        }
        Ok(SettingsRuntimeTargets::target(self).await)
    }
}

/// Threads for the in-process query model on Android.
const ANDROID_QUERY_THREADS: i64 = 4;

pub fn build_runtime(settings: &Settings, environ: Option<&HashMap<String, String>>) -> EmbeddingRuntime {
    if let Some(url) = configured_server_url(settings) {
        return EmbeddingRuntime::External(Arc::new(ExternalEmbeddingServer::new(url)));
    }
    if bento_domain::settings_registry::is_phone(&settings.platform) {
        // No child processes on a phone: the model runs inside the engine. A phone only embeds short queries, so a
        // few threads are enough and leave the big cores to the UI.
        return EmbeddingRuntime::InProcess(Arc::new(InProcessEmbeddingRuntime::new(InProcessRuntimeOptions {
            threads: embedding_threads(settings, None).clamp(1, ANDROID_QUERY_THREADS),
            ..Default::default()
        })));
    }
    let data_dir = data_dir_of(settings);
    let setting_path = Some(settings.llama_server_path.trim().to_string()).filter(|p| !p.is_empty());
    let resolve = {
        let environ = environ.cloned();
        let data_dir = data_dir.clone();
        let setting_path = setting_path.clone();
        move || {
            resolve_llama_server_binary(
                setting_path.as_deref(),
                ResolveLlamaServerOptions {
                    environ: environ.as_ref(),
                    data_dir: Some(data_dir.clone()),
                    ..Default::default()
                },
            )
        }
    };
    let binary = resolve();
    let app_version = settings.app_version.clone();
    let ensure_data_dir = data_dir.clone();
    let ensure_binary: EnsureBinary = Arc::new(move || {
        let resolve = resolve.clone();
        let data_dir = ensure_data_dir.clone();
        let app_version = app_version.clone();
        Box::pin(async move {
            if let Some(found) = resolve() {
                return Some(found);
            }
            let manager = RuntimeAddonManager::new(
                &data_dir,
                RuntimeAddonManagerOptions {
                    app_version: Some(app_version),
                    ..Default::default()
                },
            );
            let status = manager.install("llama-server", None).await.ok()?;
            if status.installed {
                status.executable.map(PathBuf::from)
            } else {
                None
            }
        }) as BoxFuture<'static, Option<PathBuf>>
    });
    let options = LlamaServerProcessOptions {
        environ: environ.cloned(),
        ensure_binary: Some(ensure_binary),
        ..Default::default()
    };
    let threads = embedding_threads(settings, None);
    match LlamaServerProcess::new(&run_dir_path(&data_dir), binary.clone(), threads.max(1), options) {
        Ok(process) => EmbeddingRuntime::Process(Arc::new(process)),
        // `threads.max(1)` makes this unreachable; keep a working runtime regardless.
        Err(_) => EmbeddingRuntime::External(Arc::new(ExternalEmbeddingServer::new(String::new()))),
    }
}

#[derive(Clone, Default)]
pub struct BuildWorkerEmbeddingOptions {
    pub catalog: Option<Arc<dyn ModelCatalogPort>>,
    pub store: Option<Arc<dyn ModelStorePort>>,
    pub status: Option<Arc<dyn RuntimeStatusSinkPort>>,
    pub load_status: Option<LoadStatusFn>,
    pub environ: Option<HashMap<String, String>>,
    pub provider: Option<String>,
}

/// `provider` overrides `settings.embeddings_provider`: the worker passes `managed` when it follows the
/// persisted smart search status, so the runtime exists before activation and idles while the status is off.
pub fn build_worker_embedding(settings: &Settings, options: BuildWorkerEmbeddingOptions) -> WorkerEmbedding {
    let provider = options
        .provider
        .clone()
        .unwrap_or_else(|| settings.embeddings_provider.clone());
    let dimensions = settings.embedding_dimensions;
    let off = |dimensions: i64| WorkerEmbedding {
        provider: EmbeddingProvider::Disabled(Arc::new(DisabledEmbeddingProvider)),
        runtime: None,
        dimensions,
        chunk_tokens: DEFAULT_CHUNK_TOKENS as i64,
    };
    if provider == "mock" {
        return match MockEmbeddingProvider::new(dimensions, "mock") {
            Ok(mock) => WorkerEmbedding {
                provider: EmbeddingProvider::Mock(Arc::new(mock)),
                runtime: None,
                dimensions,
                chunk_tokens: DEFAULT_CHUNK_TOKENS as i64,
            },
            Err(_) => off(dimensions),
        };
    }
    if !SMART_PROVIDERS.contains(&provider.as_str()) {
        return off(dimensions);
    }
    let targets = SettingsRuntimeTargets::new(
        settings,
        options.catalog.clone(),
        options.store.clone(),
        options.load_status.clone(),
        Some(provider.clone()),
    );
    let Some((spec, space)) = targets.model() else {
        tracing::warn!(target: LOGGER, "Smart search is on ({}) but no model is configured; embeddings stay off", provider);
        return off(dimensions);
    };
    let runtime = build_runtime(settings, options.environ.as_ref());
    let stale_cleanup: Option<StaleCleanupFn> = match &runtime {
        EmbeddingRuntime::Process(process) => {
            process.reap_orphans();
            let process = process.clone();
            Some(Arc::new(move |info: &EndpointInfo| {
                process.terminate_stale(info);
                Ok(())
            }))
        }
        EmbeddingRuntime::External(_) | EmbeddingRuntime::InProcess(_) => None,
    };
    let service = Arc::new(SmartSearchRuntimeService::new(
        runtime.as_port(),
        Arc::new(targets),
        endpoint_file_path(&data_dir_of(settings)),
        SmartSearchRuntimeServiceOptions {
            status: options.status.clone(),
            stale_cleanup,
            ..Default::default()
        },
    ));
    let endpoint: EndpointSource = {
        let service = service.clone();
        Arc::new(move || service.current_endpoint())
    };
    let ensure: EnsureEndpoint = {
        let service = service.clone();
        Arc::new(move || {
            let service = service.clone();
            Box::pin(async move { Ok(service.ensure_running().await?) })
        })
    };
    let available: AvailabilityCheck = {
        let service = service.clone();
        Arc::new(move || {
            let service = service.clone();
            Box::pin(async move { Ok(service.available().await?) })
        })
    };
    let model_source: ModelSource = {
        let service = service.clone();
        Arc::new(move || service.current_model())
    };
    let llama = LlamaCppEmbeddingProvider::new(
        spec.clone(),
        space.clone(),
        endpoint,
        LlamaCppEmbeddingProviderOptions {
            ensure: Some(ensure),
            available: Some(available),
            model_source: Some(model_source),
            ..Default::default()
        },
    );
    match llama {
        Ok(llama) => WorkerEmbedding {
            provider: EmbeddingProvider::LlamaCpp(Arc::new(llama)),
            runtime: Some(service),
            dimensions: space.dims,
            chunk_tokens: spec.chunk_tokens,
        },
        Err(err) => {
            tracing::warn!(target: LOGGER, "Smart search provider could not be built: {}", err.code);
            off(dimensions)
        }
    }
}

/// For the API process: embeds queries through the worker's server (`embedder.json`); never spawns one.
/// `provider` overrides `settings.embeddings_provider` (the value in effect now, see `routes_search`).
pub fn build_query_provider(
    settings: &Settings,
    catalog: Option<Arc<dyn ModelCatalogPort>>,
    provider: Option<String>,
) -> EmbeddingProvider {
    let disabled = || EmbeddingProvider::Disabled(Arc::new(DisabledEmbeddingProvider));
    let provider = provider.unwrap_or_else(|| settings.embeddings_provider.clone());
    if provider == "mock" {
        return match MockEmbeddingProvider::new(settings.embedding_dimensions, "mock") {
            Ok(mock) => EmbeddingProvider::Mock(Arc::new(mock)),
            Err(_) => disabled(),
        };
    }
    if !SMART_PROVIDERS.contains(&provider.as_str()) {
        return disabled();
    }
    let targets = SettingsRuntimeTargets::new(settings, catalog.clone(), None, None, Some(provider.clone()));
    let Some((spec, space)) = targets.model() else {
        return disabled();
    };
    let reader = Arc::new(EndpointFileReader::new(endpoint_file_path(&data_dir_of(settings))));
    let endpoint: EndpointSource = {
        let reader = reader.clone();
        Arc::new(move || reader.call())
    };
    let model_source = match (&catalog, provider.as_str()) {
        (Some(catalog), "managed") => Some(served_model(endpoint.clone(), catalog.clone())),
        _ => None,
    };
    match LlamaCppEmbeddingProvider::new(
        spec,
        space,
        endpoint,
        LlamaCppEmbeddingProviderOptions {
            model_source,
            ..Default::default()
        },
    ) {
        Ok(llama) => EmbeddingProvider::LlamaCpp(Arc::new(llama)),
        Err(_) => disabled(),
    }
}

/// Managed mode: the model and dims the worker serves now (the activation status may have picked other
/// dims or a model than the settings name), so queries land in the same space as the documents.
fn served_model(endpoint: EndpointSource, catalog: Arc<dyn ModelCatalogPort>) -> ModelSource {
    Arc::new(move || {
        let info = endpoint()?;
        let (model_id, revision, dims) = parse_space_id(&info.space_id).ok()?;
        if revision.is_empty() {
            return None;
        }
        let spec = catalog.get(&model_id, Some(&revision))?;
        let space = spec.space(Some(dims), false).ok()?;
        Some((spec, space))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_url_and_threads() {
        assert_eq!(configured_server_url_from(LEGACY_DEFAULT_SERVER_URL), None);
        assert_eq!(configured_server_url_from("  "), None);
        assert_eq!(
            configured_server_url_from("http://llama:8080/v1/embeddings").as_deref(),
            Some("http://llama:8080")
        );
        assert_eq!(
            configured_server_url_from("http://127.0.0.1:9000/").as_deref(),
            Some("http://127.0.0.1:9000")
        );
        assert_eq!(embedding_threads_from(Some(3), None), 3);
        assert_eq!(embedding_threads_from(Some(0), Some(16)), 4);
        assert_eq!(embedding_threads_from(None, Some(2)), 1);
    }

    fn settings(data_dir: &Path) -> Settings {
        Settings {
            data_dir: data_dir.display().to_string(),
            embeddings_provider: "managed".to_string(),
            embedding_dimensions: 512,
            embedding_server_url: String::new(),
            smart_search_model: String::new(),
            llama_server_path: String::new(),
            embedding_threads: 0,
            custom_model_path: String::new(),
            custom_pooling: "mean".to_string(),
            ..Settings::default()
        }
    }

    #[test]
    fn build_runtime_picks_external_or_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut external = settings(&dir.path().join("data"));
        external.embedding_server_url = "http://llama:8080".to_string();
        assert!(matches!(build_runtime(&external, None), EmbeddingRuntime::External(_)));
        let environ = HashMap::from([("PATH".to_string(), String::new())]);
        assert!(matches!(
            build_runtime(&settings(&dir.path().join("data")), Some(&environ)),
            EmbeddingRuntime::Process(_)
        ));
    }

    #[test]
    fn mock_and_disabled_need_no_runtime() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut values = settings(&dir.path().join("data"));
        values.embeddings_provider = "mock".to_string();
        values.embedding_dimensions = 8;
        let mock = build_worker_embedding(&values, BuildWorkerEmbeddingOptions::default());
        assert!(matches!(mock.provider, EmbeddingProvider::Mock(_)) && mock.runtime.is_none() && mock.dimensions == 8);
        values.embeddings_provider = "disabled".to_string();
        let disabled = build_worker_embedding(&values, BuildWorkerEmbeddingOptions::default());
        assert!(disabled.provider.is_disabled() && disabled.runtime.is_none());
    }

    #[test]
    fn managed_without_catalog_stays_off() {
        let dir = tempfile::tempdir().expect("tempdir");
        let setup = build_worker_embedding(
            &settings(&dir.path().join("data")),
            BuildWorkerEmbeddingOptions::default(),
        );
        assert!(setup.provider.is_disabled());
        assert!(setup.runtime.is_none());
    }

    #[tokio::test]
    async fn managed_target_requires_the_installed_weights_and_follows_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let catalog: Arc<dyn ModelCatalogPort> = Arc::new(crate::models::packaged_model_catalog().expect("catalog"));
        let store: Arc<dyn ModelStorePort> = Arc::new(crate::models::model_store(dir.path().join("data")));
        let values = settings(&dir.path().join("data"));
        let targets = SettingsRuntimeTargets::new(&values, Some(catalog.clone()), Some(store.clone()), None, None);
        assert!(targets.target().await.is_none());
        let (spec, space) = targets.model().expect("model");
        assert_eq!(space.id, spec.space(Some(512), false).expect("space").id);

        let mut invalid = values.clone();
        invalid.embedding_dimensions = 300;
        let fallback = SettingsRuntimeTargets::new(&invalid, Some(catalog.clone()), Some(store.clone()), None, None);
        assert_eq!(fallback.model().expect("model").1.dims, spec.default_dims);

        let weights = store.path_for(&spec, spec.weights());
        std::fs::create_dir_all(weights.parent().expect("parent")).expect("mkdir");
        std::fs::write(&weights, b"ggg").expect("write");
        assert!(targets.target().await.is_none()); // a partial or wrong file never runs
    }

    // Fakes: the packaged specs, EG2 with a 4-byte weights file so
    // "installed" needs no 300 MB fixture.

    fn packaged_specs() -> (ModelSpec, ModelSpec) {
        let catalog = crate::models::packaged_model_catalog().expect("catalog");
        let mut specs = catalog.all().into_iter();
        let mut eg2 = specs.next().expect("eg2");
        for file in eg2.files.iter_mut() {
            if file.role == bento_domain::smart_search::ModelFileRole::Weights {
                file.size_bytes = 4;
            }
        }
        (eg2, specs.next().expect("qwen"))
    }

    struct FakeCatalog {
        eg2: ModelSpec,
        qwen: ModelSpec,
    }

    impl FakeCatalog {
        fn new() -> Self {
            let (eg2, qwen) = packaged_specs();
            Self { eg2, qwen }
        }
    }

    impl ModelCatalogPort for FakeCatalog {
        fn default(&self) -> ModelSpec {
            self.eg2.clone()
        }

        fn get(&self, model_id: &str, _revision: Option<&str>) -> Option<ModelSpec> {
            [&self.eg2, &self.qwen]
                .into_iter()
                .find(|spec| spec.model_id == model_id)
                .cloned()
        }

        fn all(&self) -> Vec<ModelSpec> {
            vec![self.eg2.clone(), self.qwen.clone()]
        }
    }

    struct FakeStore {
        root: PathBuf,
    }

    impl ModelStorePort for FakeStore {
        fn installed(&self) -> Result<Vec<bento_ports::models::InstalledModel>, DomainError> {
            Ok(Vec::new())
        }

        fn path_for(&self, spec: &ModelSpec, file: &bento_domain::smart_search::ModelFile) -> PathBuf {
            self.root.join(&spec.model_id).join(&spec.revision).join(&file.name)
        }

        fn part_path_for(&self, spec: &ModelSpec, file: &bento_domain::smart_search::ModelFile) -> PathBuf {
            self.path_for(spec, file).with_file_name(format!("{}.part", file.name))
        }

        fn free_bytes(&self) -> Result<i64, DomainError> {
            Ok(1_000_000_000_000)
        }

        fn remove(&self, _spec: &ModelSpec) -> Result<i64, DomainError> {
            Ok(0)
        }

        fn verify(&self, _spec: &ModelSpec) -> Result<bool, DomainError> {
            Ok(true)
        }
    }

    fn install(store: &FakeStore, spec: &ModelSpec, size: usize) -> PathBuf {
        let path = store.path_for(spec, spec.weights());
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, vec![b'g'; size]).expect("write");
        path
    }

    fn fake_ports(root: &Path) -> (Arc<FakeCatalog>, Arc<FakeStore>) {
        (
            Arc::new(FakeCatalog::new()),
            Arc::new(FakeStore {
                root: root.join("models"),
            }),
        )
    }

    #[tokio::test]
    async fn managed_target_requires_the_installed_weights() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (catalog, store) = fake_ports(dir.path());
        let eg2 = catalog.eg2.clone();
        let targets = SettingsRuntimeTargets::new(
            &settings(&dir.path().join("data")),
            Some(catalog.clone()),
            Some(store.clone()),
            None,
            None,
        );
        assert!(targets.target().await.is_none()); // not downloaded yet
        let (_, space) = targets.model().expect("model");
        assert_eq!(space.id, eg2.space(Some(512), false).expect("space").id);

        install(&store, &eg2, 3);
        assert!(targets.target().await.is_none()); // a partial or wrong file never runs

        let weights = install(&store, &eg2, 4);
        let target = targets.target().await.expect("target");
        assert_eq!(target.weights, weights);
        assert_eq!(target.space.dims, 512);
        assert_eq!(target.spec, eg2);
    }

    #[test]
    fn managed_dims_and_model_come_from_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (catalog, store) = fake_ports(dir.path());
        let model = |values: &Settings| {
            SettingsRuntimeTargets::new(values, Some(catalog.clone()), Some(store.clone()), None, None)
                .model()
                .expect("model")
        };
        let mut values = settings(&dir.path().join("data"));
        values.embedding_dimensions = 256;
        assert_eq!(model(&values).1.dims, 256);
        values.embedding_dimensions = 300;
        assert_eq!(model(&values).1.dims, catalog.eg2.default_dims);
        values.smart_search_model = catalog.qwen.model_id.clone();
        values.embedding_dimensions = 1024;
        assert_eq!(
            model(&values).1.id,
            catalog.qwen.space(Some(1024), false).expect("space").id
        );
    }

    #[tokio::test]
    async fn worker_embedding_for_managed_wires_provider_and_runtime() {
        use bento_ports::providers::EmbeddingProviderPort;
        let dir = tempfile::tempdir().expect("tempdir");
        let (catalog, store) = fake_ports(dir.path());
        install(&store, &catalog.eg2, 4);
        let values = settings(&dir.path().join("data"));

        let setup = build_worker_embedding(
            &values,
            BuildWorkerEmbeddingOptions {
                catalog: Some(catalog.clone()),
                store: Some(store.clone()),
                environ: Some(HashMap::from([("PATH".to_string(), String::new())])),
                ..Default::default()
            },
        );

        let EmbeddingProvider::LlamaCpp(provider) = &setup.provider else {
            panic!("a llama.cpp provider");
        };
        assert_eq!(provider.space(), catalog.eg2.space(Some(512), false).expect("space"));
        assert_eq!((setup.dimensions, setup.chunk_tokens), (512, 512));
        let runtime = setup.runtime.as_ref().expect("runtime");
        assert_eq!(
            runtime.endpoint_file(),
            data_dir_of(&values).join("run").join("embedder.json").as_path()
        );
        assert!(provider.is_enabled().await.expect("enabled"));
    }

    fn endpoint_at(space_id: &str, dir: &Path) -> EndpointInfo {
        EndpointInfo {
            space_id: space_id.to_string(),
            base_url: "http://127.0.0.1:1".to_string(),
            api_key_file: dir.join("k.key"),
            pid: Some(1),
            started_at: "t".to_string(),
        }
    }

    #[tokio::test]
    async fn query_provider_reads_the_workers_endpoint_file() {
        use bento_application::smart_search::runtime::write_endpoint_file;
        use bento_ports::providers::EmbeddingProviderPort;
        let dir = tempfile::tempdir().expect("tempdir");
        let (catalog, _) = fake_ports(dir.path());
        let values = settings(&dir.path().join("data"));
        let catalog_port: Arc<dyn ModelCatalogPort> = catalog.clone();

        let EmbeddingProvider::LlamaCpp(provider) = build_query_provider(&values, Some(catalog_port), None) else {
            panic!("a llama.cpp provider");
        };
        assert!(!provider.is_enabled().await.expect("enabled"));

        let space = catalog.eg2.space(Some(512), false).expect("space");
        write_endpoint_file(
            &endpoint_file_path(&data_dir_of(&values)),
            &endpoint_at(&space.id, dir.path()),
        )
        .expect("endpoint file");
        assert!(provider.is_enabled().await.expect("enabled"));

        let mut disabled = values.clone();
        disabled.embeddings_provider = "disabled".to_string();
        assert!(build_query_provider(&disabled, Some(catalog.clone()), None).is_disabled());
        // No catalog: nothing to query.
        assert!(build_query_provider(&values, None, None).is_disabled());
    }

    #[tokio::test]
    async fn managed_query_provider_follows_the_space_the_worker_serves() {
        use bento_application::smart_search::runtime::write_endpoint_file;
        use bento_ports::providers::EmbeddingProviderPort;
        let dir = tempfile::tempdir().expect("tempdir");
        let (catalog, _) = fake_ports(dir.path());
        let values = settings(&dir.path().join("data"));

        let EmbeddingProvider::LlamaCpp(provider) = build_query_provider(&values, Some(catalog.clone()), None) else {
            panic!("a llama.cpp provider");
        };
        // Nothing served yet: the settings decide.
        assert_eq!(
            provider.space().id,
            catalog.eg2.space(Some(512), false).expect("512").id
        );

        // The activation status picked 256 dims; the worker serves that space, so queries must use it too.
        let served = catalog.eg2.space(Some(256), false).expect("256");
        write_endpoint_file(
            &endpoint_file_path(&data_dir_of(&values)),
            &endpoint_at(&served.id, dir.path()),
        )
        .expect("endpoint file");
        assert_eq!(provider.space().id, served.id);
        assert!(provider.is_enabled().await.expect("enabled"));
    }

    #[tokio::test]
    async fn custom_model_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let model = dir.path().join("models").join("mine.gguf");
        std::fs::create_dir_all(model.parent().expect("parent")).expect("mkdir");
        std::fs::write(&model, b"gguf").expect("write");
        let mut values = settings(&dir.path().join("data"));
        values.embeddings_provider = "custom".to_string();
        values.custom_model_path = model.display().to_string();
        values.embedding_dimensions = 384;
        values.custom_pooling = "cls".to_string();
        values.custom_query_prefix = "query: ".to_string();
        values.custom_document_prefix = "passage: ".to_string();
        let target = SettingsRuntimeTargets::new(&values, None, None, None, None)
            .target()
            .await
            .expect("target");
        assert_eq!(target.weights, model);
        assert_eq!(target.spec.model_id, "custom");
        assert_eq!(target.space.dims, 384);
        assert_eq!(target.spec.format_query("playa"), "query: playa");
        values.custom_model_path = String::new();
        assert!(
            SettingsRuntimeTargets::new(&values, None, None, None, None)
                .target()
                .await
                .is_none()
        );
    }
}

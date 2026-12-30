//! Smart search activation: activate, pause, resume, retry, cancel, remove, status, update, and the model
//! download job that the worker runs.
//!
//! Every state change goes through `domain::smart_search::transition()`. The API process and the worker share
//! the persisted status row; the repository writes state changes compare-and-set, so a pause from the API is
//! never overwritten by the worker's progress. The download job polls the row between 4 MiB blocks and stops
//! when the state leaves `downloading`. Contract: `docs/api/smart-search-contract.md`.
//!
//! After `starting`, the runtime owner (`application/smart_search/runtime.rs`) takes over: it reaches this
//! service through `advance()` / `runtime_ready()` / `index_progress()` / `indexed()` / `runtime_failed()`.
//!
//! Model updates are blue/green (`reembed.rs`): a verified newer revision registers its space as `building` and
//! queues `reembed`, while the status keeps serving the installed space. When the new space becomes active (100 %,
//! or "Usar ya" through `use_now()`), `space_activated()` moves the status to it and deletes the old files.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use async_trait::async_trait;
use serde_json::{Map, Value, json};

use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobPriority, JobType};
use bento_domain::smart_search::{
    EmbeddingSpace, EmbeddingSpaceState, ModelFile, ModelSpec, SmartSearchErrorCode, SmartSearchEvent,
    SmartSearchEventKind, SmartSearchState, SmartSearchStatus, embeds_documents, parse_space_id,
    suggest_in_onboarding as domain_suggest_in_onboarding, transition,
};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort, JobWakePort};
use bento_ports::models::{
    DownloadOutcome, DownloadResult, InstallState, ModelCatalogPort, ModelDownloaderPort, ModelInstallRecord,
    ModelStorePort, ProgressCallback, StopCheck,
};

use crate::work_budget::{
    Deadline, SleepFn, check_safe_boundary, current_deadline, default_sleep, seconds_to_duration,
    spawn_blocking_with_deadline,
};

pub use bento_ports::models::{EmbeddingSpaceRegistryPort, SmartSearchStatusRepositoryPort};

const LOG_TARGET: &str = "bento.smart_search.activation";

pub const PROVIDER_SETTING: &str = "embeddings_provider";
/// The free-space precheck needs the file size plus 10 %.
pub const SPACE_HEADROOM: f64 = 0.10;
/// About 72 min of continuous outage, as before the 2 min queue cap (`RETRY_DELAY_CAPS`): each attempt spends
/// about 63 s in `NETWORK_RETRY_DELAYS`, and the queue waits 30 s, 60 s, then 2 min between attempts.
pub const MODEL_DOWNLOAD_MAX_ATTEMPTS: i64 = 25;
/// In-job waits while the network is down; after them the job is retried later by the queue's backoff. The
/// waits start over whenever an attempt received bytes, so only an outage with no progress uses them up.
pub const NETWORK_RETRY_DELAYS: [f64; 6] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
pub const STATUS_POLL_SECONDS: f64 = 0.25;
pub const LICENSE_URL: &str = "/api/smart-search/license";
pub const USE_NOW_EVENT: &str = "use_now";
pub const ANDROID_PLATFORM: &str = "android";
const CAS_ATTEMPTS: usize = 5;

// Domain error codes this module matches on (`bento_domain::smart_search`).
const ILLEGAL_SMART_SEARCH_TRANSITION: &str = "illegal_smart_search_transition";
const INVALID_EMBEDDING_SPACE: &str = "invalid_embedding_space";
const INVALID_MODEL_SPEC: &str = "invalid_model_spec";

/// States whose space may follow a blue/green flip: the model is installed and the runtime owns the space.
fn follows_flip(state: SmartSearchState) -> bool {
    matches!(
        state,
        SmartSearchState::Starting | SmartSearchState::Indexing | SmartSearchState::Ready | SmartSearchState::Error
    )
}

// --------------------------------------------------------------------------------------
// Errors (public codes, `api/error-model.md`)

pub const SMART_SEARCH_STATE_CONFLICT: &str = "smart_search_state_conflict";
pub const SMART_SEARCH_NO_SPACE: &str = "smart_search_no_space";
/// This device cannot run search by meaning (a phone without enough RAM or with an older CPU).
pub const SMART_SEARCH_DEVICE_UNSUPPORTED: &str = "smart_search_device_unsupported";

fn device_unsupported() -> DomainError {
    DomainError::simple(
        SMART_SEARCH_DEVICE_UNSUPPORTED,
        "This device cannot run search by meaning",
    )
}

/// `SmartSearchStateConflictError(state, event)`: builds the `DomainError`.
pub struct SmartSearchStateConflictError;

impl SmartSearchStateConflictError {
    pub const CODE: &'static str = SMART_SEARCH_STATE_CONFLICT;

    #[allow(clippy::new_ret_no_self)]
    pub fn new(state: &str, event: &str) -> DomainError {
        DomainError::new(
            SMART_SEARCH_STATE_CONFLICT,
            "This smart search action is not allowed in the current state",
            details! {"state" => state, "event" => event},
        )
    }
}

/// `SmartSearchNoSpaceError(required_bytes, free_bytes)`: builds the `DomainError`.
pub struct SmartSearchNoSpaceError;

impl SmartSearchNoSpaceError {
    pub const CODE: &'static str = SMART_SEARCH_NO_SPACE;

    #[allow(clippy::new_ret_no_self)]
    pub fn new(required_bytes: i64, free_bytes: i64) -> DomainError {
        DomainError::new(
            SMART_SEARCH_NO_SPACE,
            "Not enough free disk space for the smart search model",
            details! {"required_bytes" => required_bytes, "free_bytes" => free_bytes},
        )
    }
}

/// The network stayed down through the in-job waits; the queue retries the job with backoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, thiserror::Error)]
#[error("Model download is waiting for the network")]
pub struct ModelDownloadRetryLater;

/// What `run_download_job` can fail with. A passed work budget travels as `Domain` with the code
/// `work_budget_exceeded` (`work_budget::is_work_budget_exceeded`).
#[derive(Debug, thiserror::Error)]
pub enum ModelDownloadJobError {
    #[error(transparent)]
    RetryLater(#[from] ModelDownloadRetryLater),
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// A runtime failure (no downloader, malformed payload).
    #[error("{0}")]
    Runtime(String),
}

impl From<crate::work_budget::WorkBudgetExceeded> for ModelDownloadJobError {
    fn from(value: crate::work_budget::WorkBudgetExceeded) -> Self {
        Self::Domain(value.into())
    }
}

// --------------------------------------------------------------------------------------
// Records and ports

/// `model_installs.state` as the update progress shows it.
fn update_progress_state(state: InstallState) -> &'static str {
    match state {
        InstallState::Downloading => "downloading",
        InstallState::Paused => "downloading",
        InstallState::UpdateDownloading => "downloading",
        InstallState::Verifying => "verifying",
        InstallState::Installed => "installed",
        InstallState::Error => "error",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DownloadPurpose {
    Activate,
    Update,
    Images,
}

impl DownloadPurpose {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Activate => "activate",
            Self::Update => "update",
            Self::Images => "images",
        }
    }
}

impl fmt::Display for DownloadPurpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DownloadPurpose {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "activate" => Ok(Self::Activate),
            "update" => Ok(Self::Update),
            "images" => Ok(Self::Images),
            other => Err(format!("unknown DownloadPurpose: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DownloadJobResult {
    /// The status moved on (paused, cancelled, another space) before or while running.
    Skipped,
    /// Paused or cancelled mid-download.
    Stopped,
    /// Verified; the runtime owner takes over.
    Starting,
    /// An update revision is verified; re-embedding can start.
    UpdateReady,
    /// The optional image projector (`mmproj`) is verified; image re-indexing has been queued.
    ImagesReady,
    /// The status is now `error`.
    Failed,
}

impl DownloadJobResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Skipped => "skipped",
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::UpdateReady => "update_ready",
            Self::ImagesReady => "images_ready",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for DownloadJobResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The `embeddings_provider` setting as the activation flow sees it (the settings form never writes `managed`
/// itself).
#[async_trait]
pub trait SmartSearchProviderSwitchPort: Send + Sync {
    /// True when the environment or a policy controls `embeddings_provider`.
    async fn locked(&self) -> Result<bool, DomainError>;

    /// Set `embeddings_provider = managed`.
    async fn enable(&self) -> Result<(), DomainError>;

    /// Set `embeddings_provider = disabled` if it is `managed`.
    async fn disable(&self) -> Result<(), DomainError>;
}

/// Where the other Stage 24 parts plug in (runtime owner, re-embedding, vector tables).
#[async_trait]
pub trait SmartSearchHooksPort: Send + Sync {
    /// The status just entered `starting` (after verification, or a runtime retry).
    async fn starting(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError>;

    /// A newer revision is downloaded and verified; build its space blue/green.
    async fn update_ready(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError>;

    /// Cancel/remove: stop the runtime and drop the space's vectors.
    async fn stopped(&self, space_id: Option<&str>) -> Result<(), DomainError>;
}

/// The blue/green re-embedding owner (`ReembedService`).
#[async_trait]
pub trait ReembedControlPort: Send + Sync {
    /// Queue `reembed` for a registered space.
    async fn start(&self, space_id: &str) -> Result<(), DomainError>;

    /// Flip search to the space before it reaches 100 %; returns the space ids whose vectors were dropped.
    async fn use_now(&self, space_id: &str) -> Result<Vec<String>, DomainError>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NoopSmartSearchHooks;

#[async_trait]
impl SmartSearchHooksPort for NoopSmartSearchHooks {
    async fn starting(&self, _spec: &ModelSpec, _space: &EmbeddingSpace, _weights: &Path) -> Result<(), DomainError> {
        Ok(())
    }

    async fn update_ready(
        &self,
        _spec: &ModelSpec,
        _space: &EmbeddingSpace,
        _weights: &Path,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn stopped(&self, _space_id: Option<&str>) -> Result<(), DomainError> {
        Ok(())
    }
}

/// The newer revision's `model_installs` row. The status stays `ready` while an update downloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateProgress {
    pub bytes_done: i64,
    pub bytes_total: i64,
    /// `downloading | verifying | installed | error`.
    pub state: String,
}

/// Status of the optional visual search add-on (`mmproj`) for the active/default model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartSearchImagesStatus {
    /// `off | downloading | verifying | ready | error`.
    pub state: String,
    pub bytes_done: i64,
    pub bytes_total: i64,
    pub size_bytes: i64,
    pub error_code: Option<String>,
    pub download_host: String,
}

/// Everything `GET /api/smart-search` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartSearchStatusView {
    pub status: SmartSearchStatus,
    pub spec: ModelSpec,
    pub dims: i64,
    pub free_bytes: i64,
    pub update: Option<ModelSpec>,
    pub locked: bool,
    pub update_progress: Option<UpdateProgress>,
    /// A re-embed into a newer space is pending and the person may switch search to it now ("Usar ya").
    pub can_use_now: bool,
    pub suggest_in_onboarding: bool,
    /// This device can run search by meaning (always on desktops; see `device_supports_smart_search`).
    pub device_supported: bool,
    /// The status's weights file is installed and verified (`model_available` of `GET /api/settings`).
    pub model_installed: bool,
    /// Optional visual search (`mmproj`) add-on status; `None` when the model has no `mmproj`.
    pub images: Option<SmartSearchImagesStatus>,
}

impl SmartSearchStatusView {
    pub fn download_host(&self) -> String {
        self.spec
            .weights()
            .urls
            .first()
            .and_then(|raw| url::Url::parse(raw).ok())
            .and_then(|parsed| {
                parsed
                    .host_str()
                    .map(|host| host.trim_matches(|c| c == '[' || c == ']').to_lowercase())
            })
            .unwrap_or_default()
    }

    pub fn body(&self) -> Value {
        let status = &self.status;
        let update_available = match &self.update {
            Some(update) => json!({
                "revision": update.revision,
                "size_bytes": update.text_bytes(),
                "progress": self.update_progress.as_ref().map(|progress| json!({
                    "bytes_done": progress.bytes_done,
                    "bytes_total": progress.bytes_total,
                    "state": progress.state,
                })),
            }),
            None => Value::Null,
        };
        json!({
            "state": status.state.as_str(),
            "waiting_network": status.waiting_network,
            "error_code": status.error_code.map(|code| code.as_str()),
            "failed_step": status.failed_step.map(|step| step.as_str()),
            "space_id": status.space_id,
            "download": {"bytes_done": status.bytes_done, "bytes_total": status.bytes_total},
            "indexing": {"done": status.indexed_done, "total": status.indexed_total},
            "model": {
                "model_id": self.spec.model_id,
                "display_name": self.spec.display_name,
                "license_spdx": self.spec.license_spdx,
                "license_url": LICENSE_URL,
                "size_bytes": self.spec.text_bytes(),
                "download_host": self.download_host(),
                "dims": self.dims,
            },
            "free_bytes": self.free_bytes,
            "update_available": update_available,
            "locked": self.locked,
            "search_available": status.search_available(),
            "can_use_now": self.can_use_now,
            "suggest_in_onboarding": self.suggest_in_onboarding,
            "device_supported": self.device_supported,
            "images": self.images.as_ref().map(|images| json!({
                "state": images.state,
                "bytes_done": images.bytes_done,
                "bytes_total": images.bytes_total,
                "size_bytes": images.size_bytes,
                "error_code": images.error_code,
                "download_host": images.download_host,
            })),
        })
    }
}

/// Shared between the downloader (writes, possibly from a blocking thread) and the status watcher (reads).
struct LiveProgress {
    bytes_done: AtomicI64,
    stop: AtomicBool,
    budget_exceeded: AtomicBool,
    deadline: Option<Deadline>,
}

impl LiveProgress {
    fn new(bytes_done: i64) -> Self {
        Self {
            bytes_done: AtomicI64::new(bytes_done),
            stop: AtomicBool::new(false),
            budget_exceeded: AtomicBool::new(false),
            // Captured here: the downloader may poll `should_stop` outside this task.
            deadline: current_deadline(),
        }
    }

    fn update(&self, done: i64, _total: i64) {
        self.bytes_done.store(done, Ordering::SeqCst);
    }

    fn should_stop(&self) -> bool {
        // Bounded worker runs (Android budgets) stop between blocks.
        if self.deadline.as_ref().is_some_and(Deadline::passed) {
            self.budget_exceeded.store(true, Ordering::SeqCst);
            return true;
        }
        self.stop.load(Ordering::SeqCst)
    }
}

/// `(cpu_cores, ram_bytes)` of this machine; an error never suggests.
pub type HostResourcesFn = Arc<dyn Fn() -> Result<(i64, i64), DomainError> + Send + Sync>;
/// Whether this device can run search by meaning (`device_supports_smart_search`).
pub type DeviceSupportFn = Arc<dyn Fn() -> bool + Send + Sync>;
/// Writes the model's LICENSE next to its file; failures are logged only.
pub type WriteLicenseFn = Arc<dyn Fn(&ModelSpec) -> Result<(), DomainError> + Send + Sync>;

// --------------------------------------------------------------------------------------
// Service

pub struct SmartSearchActivationService {
    pub catalog: Arc<dyn ModelCatalogPort>,
    pub store: Arc<dyn ModelStorePort>,
    pub repository: Arc<dyn SmartSearchStatusRepositoryPort>,
    pub jobs: Arc<dyn JobQueuePort>,
    pub provider_switch: Arc<dyn SmartSearchProviderSwitchPort>,
    pub hooks: Arc<dyn SmartSearchHooksPort>,
    pub downloader: Option<Arc<dyn ModelDownloaderPort>>,
    pub write_license: Option<WriteLicenseFn>,
    pub sleep: SleepFn,
    pub poll_interval_seconds: f64,
    pub network_retry_delays: Vec<f64>,
    /// With `reembed`, enables blue/green updates and "Usar ya"; without them an update only downloads.
    pub spaces: Option<Arc<dyn EmbeddingSpaceRegistryPort>>,
    pub reembed: Option<Arc<dyn ReembedControlPort>>,
    pub platform: String,
    /// `(cpu_cores, ram_bytes)` of this machine, for the onboarding suggestion (D8). None never suggests.
    pub host_resources: Option<HostResourcesFn>,
    /// Lets `retry` run a download that is waiting for the network now ("Reintentar ahora").
    pub wake: Option<Arc<dyn JobWakePort>>,
    /// None: supported (desktops). Android installs the in-process model and RAM check.
    pub device_supported: Option<DeviceSupportFn>,
}

impl SmartSearchActivationService {
    /// The required ports; every other field takes the default (set the public fields to change them).
    pub fn new(
        catalog: Arc<dyn ModelCatalogPort>,
        store: Arc<dyn ModelStorePort>,
        repository: Arc<dyn SmartSearchStatusRepositoryPort>,
        jobs: Arc<dyn JobQueuePort>,
        provider_switch: Arc<dyn SmartSearchProviderSwitchPort>,
    ) -> Self {
        Self {
            catalog,
            store,
            repository,
            jobs,
            provider_switch,
            hooks: Arc::new(NoopSmartSearchHooks),
            downloader: None,
            write_license: None,
            sleep: default_sleep(),
            poll_interval_seconds: STATUS_POLL_SECONDS,
            network_retry_delays: NETWORK_RETRY_DELAYS.to_vec(),
            spaces: None,
            reembed: None,
            platform: "auto".to_string(),
            host_resources: None,
            wake: None,
            device_supported: None,
        }
    }

    // -- read ------------------------------------------------------------------------------

    pub async fn status(&self) -> Result<SmartSearchStatusView, DomainError> {
        let status = self.repository.load().await?;
        let (spec, dims) = self.spec_for(&status);
        let update = self.update_for(&status);
        let installs = self.repository.installs().await?;
        let locked = self.provider_switch.locked().await?;
        let free_bytes = self.store.free_bytes()?;
        let update_progress = update_progress(&installs, update.as_ref());
        let can_use_now = self.pending_reembed_space(&status, &installs).await?.is_some();
        let suggest_in_onboarding = self.suggest_in_onboarding(&status, locked);
        let model_installed = status.state != SmartSearchState::Off && self.installed(&spec);
        let images = self.images_status(&status, &spec, &installs);
        let device_supported = self.device_supported();
        Ok(SmartSearchStatusView {
            status,
            spec,
            dims,
            free_bytes,
            update,
            locked,
            update_progress,
            can_use_now,
            suggest_in_onboarding,
            device_supported,
            model_installed,
            images,
        })
    }

    // -- person actions --------------------------------------------------------------------

    pub async fn activate(
        &self,
        model_id: Option<&str>,
        dims: Option<i64>,
    ) -> Result<SmartSearchStatusView, DomainError> {
        if self.provider_switch.locked().await? {
            return Err(DomainError::settings_source_locked([PROVIDER_SETTING]));
        }
        if !self.device_supported() {
            return Err(device_unsupported());
        }
        let spec = match model_id {
            Some(id) if !id.is_empty() => self.catalog.get(id, None),
            _ => Some(self.catalog.default()),
        };
        let Some(spec) = spec else {
            return Err(DomainError::new(
                INVALID_MODEL_SPEC,
                "Unknown smart search model",
                details! {"model_id" => model_id},
            ));
        };
        let space = spec.space(dims, false)?;
        let current = self.repository.load().await?;
        if current.state != SmartSearchState::Off {
            return Err(SmartSearchStateConflictError::new(
                current.state.as_str(),
                SmartSearchEventKind::Activate.as_str(),
            ));
        }
        self.check_space(&spec, 0)?;
        let mut activate = event(SmartSearchEventKind::Activate);
        activate.space_id = Some(space.id.clone());
        activate.bytes_total = spec.weights().size_bytes;
        self.provider_switch.enable().await?;
        self.apply(&activate).await?;
        self.repository
            .save_install(&record(&spec, InstallState::Downloading, 0, None))
            .await?;
        self.enqueue(&spec, &space, DownloadPurpose::Activate).await?;
        self.status().await
    }

    pub async fn pause(&self) -> Result<SmartSearchStatusView, DomainError> {
        let new = self.apply(&event(SmartSearchEventKind::Pause)).await?;
        self.mark_install(&new, InstallState::Paused).await?;
        self.status().await
    }

    pub async fn resume(&self) -> Result<SmartSearchStatusView, DomainError> {
        let new = self.apply(&event(SmartSearchEventKind::Resume)).await?;
        let (spec, space) = self.spec_and_space(&new);
        self.mark_install(&new, InstallState::Downloading).await?;
        if let (Some(spec), Some(space)) = (spec, space) {
            self.enqueue(&spec, &space, DownloadPurpose::Activate).await?;
        }
        self.status().await
    }

    /// After an error: go back to the failed step. While a download waits for the network: try now.
    pub async fn retry(&self) -> Result<SmartSearchStatusView, DomainError> {
        let current = self.repository.load().await?;
        if current.state == SmartSearchState::Downloading && current.waiting_network {
            if let Some(wake) = &self.wake {
                // No transition: the waiting job runs at once and spends no attempt; the status updates from it.
                wake.wake(JobType::ModelDownload).await?;
                return self.status().await;
            }
        }
        let new = self.apply(&event(SmartSearchEventKind::Retry)).await?;
        let (spec, space) = self.spec_and_space(&new);
        if let (Some(spec), Some(space)) = (spec, space) {
            if new.state == SmartSearchState::Downloading {
                self.repository
                    .save_install(&record(&spec, InstallState::Downloading, new.bytes_done, None))
                    .await?;
                self.enqueue(&spec, &space, DownloadPurpose::Activate).await?;
            } else if new.state == SmartSearchState::Starting {
                let weights = self.store.path_for(&spec, &spec.weights());
                self.hooks.starting(&spec, &space, &weights).await?;
            }
        }
        self.status().await
    }

    pub async fn cancel(&self) -> Result<SmartSearchStatusView, DomainError> {
        let (previous, _) = self.apply_with_previous(&event(SmartSearchEventKind::Cancel)).await?;
        self.clean_up(&previous).await?;
        self.status().await
    }

    /// Returns the new status and the bytes freed on disk.
    pub async fn remove(&self) -> Result<(SmartSearchStatusView, i64), DomainError> {
        let (previous, _) = self.apply_with_previous(&event(SmartSearchEventKind::Remove)).await?;
        let freed = self.clean_up(&previous).await?;
        Ok((self.status().await?, freed))
    }

    /// Turn on optional visual search ("Buscar fotos por lo que muestran") by downloading the active model's
    /// `mmproj` file. Requires text smart search to be active (`starting | indexing | ready`).
    pub async fn activate_images(&self) -> Result<SmartSearchStatusView, DomainError> {
        if self.provider_switch.locked().await? {
            return Err(DomainError::settings_source_locked([PROVIDER_SETTING]));
        }
        if !embeds_documents(&self.platform) {
            // A phone searches the photos a desktop described; it never embeds images itself.
            return Err(device_unsupported());
        }
        let status = self.repository.load().await?;
        if !matches!(
            status.state,
            SmartSearchState::Starting | SmartSearchState::Indexing | SmartSearchState::Ready
        ) {
            return Err(SmartSearchStateConflictError::new(
                status.state.as_str(),
                "activate_images",
            ));
        }
        let (spec, dims) = self.spec_for(&status);
        let Some(mmproj) = spec.mmproj().cloned() else {
            return Err(SmartSearchStateConflictError::new(
                status.state.as_str(),
                "activate_images",
            ));
        };
        let space = spec.space(Some(dims), true)?;
        let installs = self.repository.installs().await?;
        let existing = installs
            .iter()
            .find(|item| item.model_id == spec.model_id && item.revision == spec.revision && item.file == mmproj.name);
        if existing.is_some_and(|item| matches!(item.state, InstallState::Downloading | InstallState::Verifying)) {
            return self.status().await;
        }
        if self.store_verify_file(&spec, &mmproj).await? {
            self.repository
                .save_install(&file_record(
                    &spec,
                    &mmproj,
                    InstallState::Installed,
                    mmproj.size_bytes,
                    None,
                ))
                .await?;
            self.enqueue_image_reindex(&space.id).await?;
            return self.status().await;
        }
        let already = existing.map_or(0, |item| item.bytes_done);
        self.check_file_space(&mmproj, already)?;
        self.repository
            .save_install(&file_record(&spec, &mmproj, InstallState::Downloading, already, None))
            .await?;
        self.enqueue(&spec, &space, DownloadPurpose::Images).await?;
        self.status().await
    }

    /// Turn off and delete the optional `mmproj` visual search add-on (or cancel an in-flight download).
    pub async fn remove_images(&self) -> Result<(SmartSearchStatusView, i64), DomainError> {
        if self.provider_switch.locked().await? {
            return Err(DomainError::settings_source_locked([PROVIDER_SETTING]));
        }
        let status = self.repository.load().await?;
        let (spec, _) = self.spec_for(&status);
        let freed = if let Some(mmproj) = spec.mmproj().cloned() {
            self.repository
                .delete_install_file(&spec.model_id, &spec.revision, &mmproj.name)
                .await?;
            self.store_remove_file(&spec, &mmproj).await?
        } else {
            0
        };
        Ok((self.status().await?, freed))
    }

    pub async fn update(&self) -> Result<SmartSearchStatusView, DomainError> {
        let current = self.repository.load().await?;
        let newer = self.update_for(&current);
        let newer = match newer {
            Some(newer) if current.state == SmartSearchState::Ready => newer,
            _ => return Err(SmartSearchStateConflictError::new(current.state.as_str(), "update")),
        };
        for item in self.repository.installs().await? {
            if item.model_id == newer.model_id
                && item.revision == newer.revision
                && matches!(item.state, InstallState::UpdateDownloading | InstallState::Installed)
            {
                return self.status().await;
            }
        }
        let space = newer.space(Some(dims_or_default(current.space_id.as_deref(), &newer)), false)?;
        self.check_space(&newer, 0)?;
        self.repository
            .save_install(&record(&newer, InstallState::UpdateDownloading, 0, None))
            .await?;
        self.enqueue(&newer, &space, DownloadPurpose::Update).await?;
        self.status().await
    }

    /// "Usar ya": switch search to the pending re-embed space before it reaches 100 %.
    pub async fn use_now(&self) -> Result<SmartSearchStatusView, DomainError> {
        let current = self.repository.load().await?;
        let installs = self.repository.installs().await?;
        let space_id = self.pending_reembed_space(&current, &installs).await?;
        let (Some(space_id), Some(reembed)) = (space_id, self.reembed.as_ref()) else {
            return Err(SmartSearchStateConflictError::new(
                current.state.as_str(),
                USE_NOW_EVENT,
            ));
        };
        let dropped = match reembed.use_now(&space_id).await {
            Ok(dropped) => dropped,
            // Retired or dropped by a concurrent flip.
            Err(error) if error.code == INVALID_EMBEDDING_SPACE => {
                return Err(SmartSearchStateConflictError::new(
                    current.state.as_str(),
                    USE_NOW_EVENT,
                ));
            }
            Err(error) => return Err(error),
        };
        self.space_activated(&space_id, &dropped).await?;
        self.status().await
    }

    // -- runtime owner API (Stage 24 embeddings-runtime / reembed) ---------------------------

    /// The blue/green flip committed: the status follows to `space_id` (the runtime supervisor then serves it)
    /// and the files of models no longer used are deleted. Idempotent; `ReembedObserverPort.activated`.
    ///
    /// The state does not change, so this is not a state machine event: only the space (and the size of its
    /// verified weights) moves.
    pub async fn space_activated(
        &self,
        space_id: &str,
        dropped_space_ids: &[String],
    ) -> Result<Option<SmartSearchStatus>, DomainError> {
        let Ok((model_id, revision, dims)) = parse_space_id(space_id) else {
            return Ok(None);
        };
        let spec = match self.catalog.get(&model_id, Some(&revision)) {
            Some(spec) if spec.matryoshka_dims.contains(&dims) => spec,
            _ => return Ok(None),
        };
        let mut previous: Option<SmartSearchStatus> = None;
        let mut current = self.repository.load().await?;
        for _ in 0..CAS_ATTEMPTS {
            if !follows_flip(current.state) || current.space_id.as_deref() == Some(space_id) {
                break;
            }
            let size = spec.weights().size_bytes;
            let moved = SmartSearchStatus {
                space_id: Some(space_id.to_string()),
                bytes_done: size,
                bytes_total: size,
                ..current.clone()
            };
            if self.repository.replace(&current, &moved).await? {
                previous = Some(std::mem::replace(&mut current, moved));
                break;
            }
            current = self.repository.load().await?;
        }
        let mut old_spaces: Vec<String> = dropped_space_ids.to_vec();
        if let Some(previous_space) = previous.and_then(|status| status.space_id).filter(|id| !id.is_empty()) {
            old_spaces.push(previous_space);
        }
        self.remove_old_models(&spec, &old_spaces).await?;
        Ok(Some(current))
    }

    /// `ReembedObserverPort.progress`: only shown while the status is `indexing` in that space.
    pub async fn reembed_progress(&self, space_id: &str, done: i64, total: i64) -> Result<(), DomainError> {
        self.repository.set_index_progress(space_id, done, total).await?;
        Ok(())
    }

    /// Apply a system event to `space_id`'s status. None when the status moved on (another space, or the event
    /// is no longer legal), which callers treat as "someone else decided".
    pub async fn advance(
        &self,
        space_id: &str,
        event: &SmartSearchEvent,
    ) -> Result<Option<SmartSearchStatus>, DomainError> {
        for _ in 0..CAS_ATTEMPTS {
            let current = self.repository.load().await?;
            if current.space_id.as_deref() != Some(space_id) {
                return Ok(None);
            }
            let new = match transition(&current, event.clone()) {
                Ok(new) => new,
                Err(error) if error.code == ILLEGAL_SMART_SEARCH_TRANSITION => return Ok(None),
                Err(error) => return Err(error),
            };
            if new == current {
                return Ok(Some(current));
            }
            if self.repository.replace(&current, &new).await? {
                return Ok(Some(new));
            }
        }
        Ok(None)
    }

    pub async fn runtime_ready(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
        self.advance(space_id, &event(SmartSearchEventKind::RuntimeReady)).await
    }

    pub async fn runtime_failed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
        self.advance(space_id, &fail_event(SmartSearchErrorCode::Runtime)).await
    }

    pub async fn index_progress(&self, space_id: &str, done: i64, total: i64) -> Result<bool, DomainError> {
        self.repository.set_index_progress(space_id, done, total).await
    }

    pub async fn indexed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
        self.advance(space_id, &event(SmartSearchEventKind::Indexed)).await
    }

    pub async fn backlog(&self, space_id: &str, count: i64) -> Result<Option<SmartSearchStatus>, DomainError> {
        let mut backlog = event(SmartSearchEventKind::Backlog);
        backlog.backlog = count;
        self.advance(space_id, &backlog).await
    }

    // -- the MODEL_DOWNLOAD job ---------------------------------------------------------------

    /// Run one `model_download` job. Fails with `ModelDownloadRetryLater` when the network stays down and
    /// attempts remain; on the final attempt the status becomes `error(download)` instead.
    pub async fn run_download_job(
        &self,
        payload: &Map<String, Value>,
        final_attempt: bool,
    ) -> Result<DownloadJobResult, ModelDownloadJobError> {
        if self.downloader.is_none() {
            return Err(ModelDownloadJobError::Runtime(
                "No model downloader configured".to_string(),
            ));
        }
        let (model_id, revision, space_id, purpose) = parse_payload(payload)?;
        let Some(spec) = self.catalog.get(&model_id, Some(&revision)) else {
            tracing::warn!(target: LOG_TARGET, "Model download job names a model that is not in the manifest");
            if purpose == DownloadPurpose::Activate {
                self.fail(&space_id, SmartSearchErrorCode::Download).await?;
                return Ok(DownloadJobResult::Failed);
            }
            return Ok(DownloadJobResult::Skipped);
        };
        let space = spec.space(
            Some(dims_or_default(Some(&space_id), &spec)),
            purpose == DownloadPurpose::Images,
        )?;
        if purpose == DownloadPurpose::Activate && !self.still_downloading(&space_id).await? {
            return Ok(DownloadJobResult::Skipped);
        }
        if purpose == DownloadPurpose::Images && !self.still_downloading_images(&spec).await? {
            return Ok(DownloadJobResult::Skipped);
        }

        let target_file = match self.target_file(&spec, purpose) {
            Some(file) => file,
            None => return Ok(DownloadJobResult::Skipped),
        };
        let already_installed = self.store_verify_file(&spec, &target_file).await?;
        if !already_installed {
            let Some(result) = self.download_with_retries(&spec, &space_id, purpose).await? else {
                return Ok(DownloadJobResult::Skipped);
            };
            if let Some(handled) = self
                .handle_download_result(&spec, &space_id, purpose, &result, final_attempt)
                .await?
            {
                return Ok(handled);
            }
        }
        Ok(self.verify_and_start(&spec, &space, purpose).await?)
    }

    async fn download_with_retries(
        &self,
        spec: &ModelSpec,
        space_id: &str,
        purpose: DownloadPurpose,
    ) -> Result<Option<DownloadOutcome>, ModelDownloadJobError> {
        let Some(file) = self.target_file(spec, purpose) else {
            return Ok(None);
        };
        let size = file.size_bytes;
        let mut start = self.bytes_done(spec, space_id, purpose).await?;
        let free = self.store.free_bytes()?;
        if free < (size - start).max(0) {
            return Ok(Some(DownloadOutcome {
                result: DownloadResult::NoSpace,
                bytes_done: start,
                url_used: None,
            }));
        }
        let delays = self.network_retry_delays.clone();
        let mut attempt = 0usize;
        loop {
            let outcome = self.download_once(spec, space_id, purpose, start).await?;
            if outcome.result != DownloadResult::Network {
                return Ok(Some(outcome));
            }
            if outcome.bytes_done > start {
                // Bytes arrived since the last drop: this is a new drop, not the same outage, so the waits start
                // over. Otherwise a long download over a flaky link spends the budget while it progresses.
                attempt = 0;
            }
            if attempt == delays.len() {
                return Ok(Some(outcome));
            }
            start = start.max(outcome.bytes_done);
            if purpose == DownloadPurpose::Activate {
                self.advance(space_id, &event(SmartSearchEventKind::NetworkLost))
                    .await?;
            }
            (self.sleep)(delays[attempt]).await;
            attempt += 1;
            check_safe_boundary()?;
            if purpose == DownloadPurpose::Activate && !self.still_downloading(space_id).await? {
                return Ok(None);
            }
            if purpose == DownloadPurpose::Images && !self.still_downloading_images(spec).await? {
                return Ok(None);
            }
        }
    }

    async fn download_once(
        &self,
        spec: &ModelSpec,
        space_id: &str,
        purpose: DownloadPurpose,
        start: i64,
    ) -> Result<DownloadOutcome, ModelDownloadJobError> {
        let Some(downloader) = self.downloader.clone() else {
            return Err(ModelDownloadJobError::Runtime(
                "No model downloader configured".to_string(),
            ));
        };
        let Some(file) = self.target_file(spec, purpose) else {
            return Err(ModelDownloadJobError::Runtime(
                "Model download job references a missing file role".to_string(),
            ));
        };
        let part = self.store.part_path_for(spec, &file);
        let progress = Arc::new(LiveProgress::new(start));
        let on_progress: ProgressCallback = {
            let progress = Arc::clone(&progress);
            Arc::new(move |done: i64, total: i64| progress.update(done, total))
        };
        let should_stop: StopCheck = {
            let progress = Arc::clone(&progress);
            Arc::new(move || progress.should_stop())
        };
        // The watcher runs in this task next to the download (task-locals such as the work deadline follow).
        let download = downloader.download(&file, &part, on_progress, should_stop);
        let watcher = self.watch(&progress, spec, space_id, purpose, start);
        tokio::pin!(download);
        tokio::pin!(watcher);
        let mut watching = true;
        let outcome = loop {
            tokio::select! {
                biased;
                outcome = &mut download => break outcome,
                _ = &mut watcher, if watching => { watching = false; }
            }
        };
        if progress.budget_exceeded.load(Ordering::SeqCst) {
            check_safe_boundary()?;
        }
        let outcome = outcome?;
        self.persist_progress(spec, space_id, purpose, outcome.bytes_done)
            .await?;
        Ok(outcome)
    }

    async fn watch(
        &self,
        progress: &LiveProgress,
        spec: &ModelSpec,
        space_id: &str,
        purpose: DownloadPurpose,
        start: i64,
    ) {
        let mut persisted = start;
        let mut restored = false;
        loop {
            if progress.deadline.as_ref().is_some_and(Deadline::passed) {
                progress.budget_exceeded.store(true, Ordering::SeqCst);
                progress.stop.store(true, Ordering::SeqCst);
                return;
            }
            let step: Result<bool, DomainError> = async {
                let done = progress.bytes_done.load(Ordering::SeqCst);
                if done != persisted {
                    self.persist_progress(spec, space_id, purpose, done).await?;
                    persisted = done;
                }
                let status = self.repository.load().await?;
                if purpose == DownloadPurpose::Activate {
                    if status.state != SmartSearchState::Downloading || status.space_id.as_deref() != Some(space_id) {
                        return Ok(true);
                    }
                    if status.waiting_network && done > start && !restored {
                        restored = true;
                        self.advance(space_id, &event(SmartSearchEventKind::NetworkRestored))
                            .await?;
                    }
                } else if purpose == DownloadPurpose::Images {
                    if status.state == SmartSearchState::Off || !self.still_downloading_images(spec).await? {
                        return Ok(true);
                    }
                } else if status.state == SmartSearchState::Off {
                    return Ok(true);
                }
                Ok(false)
            }
            .await;
            match step {
                Ok(true) => {
                    progress.stop.store(true, Ordering::SeqCst);
                    return;
                }
                Ok(false) => {}
                // A status read failing must not kill the download.
                Err(error) => {
                    tracing::debug!(target: LOG_TARGET, code = %error.code, "Smart search status poll failed");
                }
            }
            tokio::time::sleep(seconds_to_duration(self.poll_interval_seconds)).await;
        }
    }

    /// None means "the file is complete, go on to verification".
    async fn handle_download_result(
        &self,
        spec: &ModelSpec,
        space_id: &str,
        purpose: DownloadPurpose,
        outcome: &DownloadOutcome,
        final_attempt: bool,
    ) -> Result<Option<DownloadJobResult>, ModelDownloadJobError> {
        let result = outcome.result;
        if result == DownloadResult::Completed {
            return Ok(None);
        }
        if result == DownloadResult::Stopped {
            self.after_stop(spec, space_id, purpose).await?;
            return Ok(Some(DownloadJobResult::Stopped));
        }
        if result == DownloadResult::Network && !final_attempt {
            if purpose == DownloadPurpose::Activate {
                self.advance(space_id, &event(SmartSearchEventKind::NetworkLost))
                    .await?;
            }
            return Err(ModelDownloadRetryLater.into());
        }
        let code = match result {
            DownloadResult::Checksum => SmartSearchErrorCode::Checksum,
            DownloadResult::NoSpace => SmartSearchErrorCode::Space,
            _ => SmartSearchErrorCode::Download,
        };
        if purpose == DownloadPurpose::Images {
            if let Some(mmproj) = spec.mmproj() {
                let failed_img = file_record(
                    spec,
                    mmproj,
                    InstallState::Error,
                    outcome.bytes_done,
                    Some(code.as_str().to_string()),
                );
                self.repository.save_install(&failed_img).await?;
            }
            return Ok(Some(DownloadJobResult::Failed));
        }
        let failed = record(
            spec,
            InstallState::Error,
            outcome.bytes_done,
            Some(code.as_str().to_string()),
        );
        if purpose == DownloadPurpose::Update {
            self.repository.save_install(&failed).await?;
            return Ok(Some(DownloadJobResult::Failed));
        }
        if code == SmartSearchErrorCode::Checksum {
            // The downloader deleted the part file; the state machine records checksum errors from `verifying`.
            self.advance(space_id, &event(SmartSearchEventKind::Downloaded)).await?;
        }
        self.fail(space_id, code).await?;
        self.repository.save_install(&failed).await?;
        Ok(Some(DownloadJobResult::Failed))
    }

    async fn verify_and_start(
        &self,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        purpose: DownloadPurpose,
    ) -> Result<DownloadJobResult, DomainError> {
        let weights = self.store.path_for(spec, &spec.weights());
        let size = spec.weights().size_bytes;
        let checksum_error = || {
            record(
                spec,
                InstallState::Error,
                0,
                Some(SmartSearchErrorCode::Checksum.as_str().to_string()),
            )
        };
        if purpose == DownloadPurpose::Images {
            let Some(mmproj) = spec.mmproj().cloned() else {
                return Ok(DownloadJobResult::Skipped);
            };
            self.repository
                .save_install(&file_record(
                    spec,
                    &mmproj,
                    InstallState::Verifying,
                    mmproj.size_bytes,
                    None,
                ))
                .await?;
            if !self.store_verify_file(spec, &mmproj).await? {
                self.store_remove_file(spec, &mmproj).await?;
                self.repository
                    .save_install(&file_record(
                        spec,
                        &mmproj,
                        InstallState::Error,
                        0,
                        Some(SmartSearchErrorCode::Checksum.as_str().to_string()),
                    ))
                    .await?;
                return Ok(DownloadJobResult::Failed);
            }
            self.repository
                .save_install(&file_record(
                    spec,
                    &mmproj,
                    InstallState::Installed,
                    mmproj.size_bytes,
                    None,
                ))
                .await?;
            self.enqueue_image_reindex(&space.id).await?;
            return Ok(DownloadJobResult::ImagesReady);
        }
        if purpose == DownloadPurpose::Update {
            if !self.store_verify(spec).await? {
                self.store_remove(spec).await?;
                self.repository.save_install(&checksum_error()).await?;
                return Ok(DownloadJobResult::Failed);
            }
            self.license(spec);
            self.repository
                .save_install(&record(spec, InstallState::Installed, size, None))
                .await?;
            self.hooks.update_ready(spec, space, &weights).await?;
            self.build_space(space).await?;
            return Ok(DownloadJobResult::UpdateReady);
        }

        if self
            .advance(&space.id, &event(SmartSearchEventKind::Downloaded))
            .await?
            .is_none()
        {
            return Ok(DownloadJobResult::Skipped);
        }
        self.repository
            .save_install(&record(spec, InstallState::Verifying, size, None))
            .await?;
        if !self.store_verify(spec).await? {
            self.store_remove(spec).await?;
            self.fail(&space.id, SmartSearchErrorCode::Checksum).await?;
            self.repository.save_install(&checksum_error()).await?;
            return Ok(DownloadJobResult::Failed);
        }
        self.license(spec);
        if self
            .advance(&space.id, &event(SmartSearchEventKind::Verified))
            .await?
            .is_none()
        {
            return Ok(DownloadJobResult::Skipped);
        }
        self.repository
            .save_install(&record(spec, InstallState::Installed, size, None))
            .await?;
        self.hooks.starting(spec, space, &weights).await?;
        Ok(DownloadJobResult::Starting)
    }

    /// A stop because of a cancel/remove leaves nothing behind, even bytes written after the API's delete.
    async fn after_stop(&self, spec: &ModelSpec, space_id: &str, purpose: DownloadPurpose) -> Result<(), DomainError> {
        let status = self.repository.load().await?;
        if purpose == DownloadPurpose::Images {
            if let Some(mmproj) = spec.mmproj().cloned()
                && (status.state == SmartSearchState::Off || !self.still_downloading_images(spec).await?)
            {
                self.store_remove_file(spec, &mmproj).await?;
            }
            return Ok(());
        }
        if purpose == DownloadPurpose::Update {
            if status.state == SmartSearchState::Off {
                self.store_remove(spec).await?;
            }
            return Ok(());
        }
        if status.space_id.as_deref() != Some(space_id) && !uses_model(&status, spec) {
            self.store_remove(spec).await?;
        }
        Ok(())
    }

    // -- helpers ------------------------------------------------------------------------------

    /// Register a verified update's space as `building` and queue its re-embedding (idempotent: a retried job
    /// registers the same space again and `reembed` skips assets that already have vectors).
    async fn build_space(&self, space: &EmbeddingSpace) -> Result<(), DomainError> {
        let (Some(spaces), Some(reembed)) = (&self.spaces, &self.reembed) else {
            return Ok(());
        };
        if spaces.space_state(&space.id).await? == Some(EmbeddingSpaceState::Active) {
            return Ok(());
        }
        spaces.register_space(space).await?;
        reembed.start(&space.id).await
    }

    /// The `building` space that "Usar ya" would switch to, if any: a verified update's space, or the status's
    /// own space while an older one still serves search.
    async fn pending_reembed_space(
        &self,
        status: &SmartSearchStatus,
        installs: &[ModelInstallRecord],
    ) -> Result<Option<String>, DomainError> {
        let (Some(spaces), Some(_)) = (&self.spaces, &self.reembed) else {
            return Ok(None);
        };
        if !status.search_available() {
            return Ok(None);
        }
        let mut candidates: Vec<String> = Vec::new();
        if let Some(newer) = self.update_for(status) {
            let installed = installs.iter().any(|item| {
                item.model_id == newer.model_id
                    && item.revision == newer.revision
                    && item.state == InstallState::Installed
            });
            if installed {
                candidates.push(
                    newer
                        .space(Some(dims_or_default(status.space_id.as_deref(), &newer)), false)?
                        .id,
                );
            }
        }
        if let Some(space_id) = status.space_id.as_ref().filter(|id| !id.is_empty()) {
            candidates.push(space_id.clone());
        }
        for space_id in candidates {
            if spaces.space_state(&space_id).await? == Some(EmbeddingSpaceState::Building) {
                return Ok(Some(space_id));
            }
        }
        Ok(None)
    }

    fn device_supported(&self) -> bool {
        self.device_supported.as_ref().is_none_or(|check| check())
    }

    fn suggest_in_onboarding(&self, status: &SmartSearchStatus, locked: bool) -> bool {
        if status.state != SmartSearchState::Off || locked || self.platform == ANDROID_PLATFORM {
            return false;
        }
        let Some(host_resources) = &self.host_resources else {
            return false;
        };
        match host_resources() {
            Ok((cores, ram_bytes)) => domain_suggest_in_onboarding(cores, ram_bytes),
            Err(_) => false,
        }
    }

    fn installed(&self, spec: &ModelSpec) -> bool {
        match self.store.installed() {
            Ok(installed) => installed
                .iter()
                .any(|item| item.model_id == spec.model_id && item.revision == spec.revision),
            Err(_) => false,
        }
    }

    /// Delete the files and install rows of models the active space no longer uses (after the flip).
    async fn remove_old_models(&self, active: &ModelSpec, space_ids: &[String]) -> Result<(), DomainError> {
        let mut seen: HashSet<(String, String)> = HashSet::new();
        seen.insert((active.model_id.clone(), active.revision.clone()));
        for space_id in space_ids {
            let Ok((model_id, revision, _)) = parse_space_id(space_id) else {
                continue;
            };
            // Legacy spaces have no managed files; a dims change keeps the same model.
            if revision.is_empty() || seen.contains(&(model_id.clone(), revision.clone())) {
                continue;
            }
            seen.insert((model_id.clone(), revision.clone()));
            let old = self
                .catalog
                .get(&model_id, Some(&revision))
                .or_else(|| spec_at(self.catalog.get(&model_id, None), &revision));
            let Some(old) = old else {
                continue;
            };
            let freed = match self.store_remove(&old).await {
                Ok(freed) => freed,
                // Leftover files never undo the flip; the next remove retries.
                Err(error) => {
                    tracing::warn!(target: LOG_TARGET, code = %error.code, "Could not delete an old model's files");
                    continue;
                }
            };
            self.repository
                .delete_installs(&old.model_id, Some(&old.revision))
                .await?;
            tracing::info!(target: LOG_TARGET, "Deleted an old smart search model's files ({freed} bytes)");
        }
        Ok(())
    }

    async fn apply(&self, event: &SmartSearchEvent) -> Result<SmartSearchStatus, DomainError> {
        let (_, new) = self.apply_with_previous(event).await?;
        Ok(new)
    }

    /// A person's action: illegal transitions become `smart_search_state_conflict`.
    async fn apply_with_previous(
        &self,
        event: &SmartSearchEvent,
    ) -> Result<(SmartSearchStatus, SmartSearchStatus), DomainError> {
        let mut current = self.repository.load().await?;
        for _ in 0..CAS_ATTEMPTS {
            let new = match transition(&current, event.clone()) {
                Ok(new) => new,
                Err(error) if error.code == ILLEGAL_SMART_SEARCH_TRANSITION => {
                    return Err(SmartSearchStateConflictError::new(
                        current.state.as_str(),
                        event.kind.as_str(),
                    ));
                }
                Err(error) => return Err(error),
            };
            if self.repository.replace(&current, &new).await? {
                return Ok((current, new));
            }
            current = self.repository.load().await?;
        }
        Err(SmartSearchStateConflictError::new(
            current.state.as_str(),
            event.kind.as_str(),
        ))
    }

    async fn fail(&self, space_id: &str, code: SmartSearchErrorCode) -> Result<(), DomainError> {
        self.advance(space_id, &fail_event(code)).await?;
        Ok(())
    }

    /// After cancel/remove: delete every model file this device holds (including a pending update), tell the
    /// runtime and vector owners, and turn the provider setting off.
    async fn clean_up(&self, previous: &SmartSearchStatus) -> Result<i64, DomainError> {
        let mut freed = 0i64;
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut specs: Vec<ModelSpec> = Vec::new();
        let (spec, _) = self.spec_and_space(previous);
        if let Some(spec) = spec {
            specs.push(spec);
        }
        for item in self.repository.installs().await? {
            if specs
                .iter()
                .any(|known| known.model_id == item.model_id && known.revision == item.revision)
            {
                continue;
            }
            let known = self
                .catalog
                .get(&item.model_id, Some(&item.revision))
                .or_else(|| spec_at(self.catalog.get(&item.model_id, None), &item.revision));
            if let Some(known) = known {
                specs.push(known);
            }
        }
        for item in &specs {
            if !seen.insert((item.model_id.clone(), item.revision.clone())) {
                continue;
            }
            freed += self.store_remove(item).await?;
            self.repository
                .delete_installs(&item.model_id, Some(&item.revision))
                .await?;
        }
        self.hooks.stopped(previous.space_id.as_deref()).await?;
        self.provider_switch.disable().await?;
        Ok(freed)
    }

    async fn enqueue(
        &self,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        purpose: DownloadPurpose,
    ) -> Result<(), DomainError> {
        let payload = details! {
            "model_id" => spec.model_id,
            "revision" => spec.revision,
            "space_id" => space.id,
            "purpose" => purpose.as_str(),
        };
        self.jobs
            .enqueue(
                JobType::ModelDownload,
                JobPriority::Embedding as i64,
                payload,
                EnqueueOptions {
                    asset_id: None,
                    max_attempts: MODEL_DOWNLOAD_MAX_ATTEMPTS,
                },
            )
            .await?;
        Ok(())
    }

    async fn mark_install(&self, status: &SmartSearchStatus, state: InstallState) -> Result<(), DomainError> {
        let (spec, _) = self.spec_and_space(status);
        if let Some(spec) = spec {
            self.repository
                .save_install(&record(&spec, state, status.bytes_done, None))
                .await?;
        }
        Ok(())
    }

    async fn still_downloading(&self, space_id: &str) -> Result<bool, DomainError> {
        let status = self.repository.load().await?;
        Ok(status.state == SmartSearchState::Downloading && status.space_id.as_deref() == Some(space_id))
    }

    async fn still_downloading_images(&self, spec: &ModelSpec) -> Result<bool, DomainError> {
        let Some(mmproj) = spec.mmproj() else {
            return Ok(false);
        };
        let status = self.repository.load().await?;
        if status.state == SmartSearchState::Off {
            return Ok(false);
        }
        let installs = self.repository.installs().await?;
        Ok(installs.iter().any(|item| {
            item.model_id == spec.model_id
                && item.revision == spec.revision
                && item.file == mmproj.name
                && item.state == InstallState::Downloading
        }))
    }

    fn target_file(&self, spec: &ModelSpec, purpose: DownloadPurpose) -> Option<ModelFile> {
        match purpose {
            DownloadPurpose::Images => spec.mmproj().cloned(),
            DownloadPurpose::Activate | DownloadPurpose::Update => Some(spec.weights().clone()),
        }
    }

    fn images_status(
        &self,
        status: &SmartSearchStatus,
        spec: &ModelSpec,
        installs: &[ModelInstallRecord],
    ) -> Option<SmartSearchImagesStatus> {
        if !embeds_documents(&self.platform) {
            return None;
        }
        let mmproj = spec.mmproj()?;
        let download_host = file_download_host(mmproj);
        if status.state == SmartSearchState::Off {
            return Some(SmartSearchImagesStatus {
                state: "off".to_string(),
                bytes_done: 0,
                bytes_total: mmproj.size_bytes,
                size_bytes: mmproj.size_bytes,
                error_code: None,
                download_host,
            });
        }
        let row = installs
            .iter()
            .find(|item| item.model_id == spec.model_id && item.revision == spec.revision && item.file == mmproj.name);
        let on_disk = self.store.verify_file(spec, mmproj).unwrap_or(false);
        let (state, bytes_done, error_code) = match row {
            Some(item) if item.state == InstallState::Downloading => ("downloading".to_string(), item.bytes_done, None),
            Some(item) if item.state == InstallState::Verifying => ("verifying".to_string(), item.bytes_total, None),
            Some(item) if item.state == InstallState::Error => {
                ("error".to_string(), item.bytes_done, item.error_code.clone())
            }
            Some(item) if item.state == InstallState::Installed && on_disk => {
                ("ready".to_string(), mmproj.size_bytes, None)
            }
            _ if on_disk => ("ready".to_string(), mmproj.size_bytes, None),
            _ => ("off".to_string(), 0, None),
        };
        Some(SmartSearchImagesStatus {
            state,
            bytes_done,
            bytes_total: mmproj.size_bytes,
            size_bytes: mmproj.size_bytes,
            error_code,
            download_host,
        })
    }

    async fn enqueue_image_reindex(&self, space_id: &str) -> Result<(), DomainError> {
        self.jobs
            .enqueue(
                JobType::Reindex,
                JobPriority::Embedding as i64 + 1,
                details! {
                    "images_only" => true,
                    "space_id" => space_id,
                },
                EnqueueOptions::default(),
            )
            .await?;
        Ok(())
    }

    async fn bytes_done(&self, spec: &ModelSpec, space_id: &str, purpose: DownloadPurpose) -> Result<i64, DomainError> {
        if purpose == DownloadPurpose::Activate {
            let status = self.repository.load().await?;
            return Ok(if status.space_id.as_deref() == Some(space_id) {
                status.bytes_done
            } else {
                0
            });
        }
        let Some(file) = self.target_file(spec, purpose) else {
            return Ok(0);
        };
        for item in self.repository.installs().await? {
            if item.model_id == spec.model_id && item.revision == spec.revision && item.file == file.name {
                return Ok(item.bytes_done);
            }
        }
        Ok(0)
    }

    async fn persist_progress(
        &self,
        spec: &ModelSpec,
        space_id: &str,
        purpose: DownloadPurpose,
        done: i64,
    ) -> Result<(), DomainError> {
        if purpose == DownloadPurpose::Activate {
            self.repository.set_download_progress(space_id, done).await?;
        } else if purpose == DownloadPurpose::Images {
            if let Some(mmproj) = spec.mmproj() {
                self.repository
                    .save_install(&file_record(spec, mmproj, InstallState::Downloading, done, None))
                    .await?;
            }
        } else {
            self.repository
                .save_install(&record(spec, InstallState::UpdateDownloading, done, None))
                .await?;
        }
        Ok(())
    }

    fn check_space(&self, spec: &ModelSpec, already: i64) -> Result<(), DomainError> {
        self.check_file_space(spec.weights(), already)
    }

    fn check_file_space(&self, file: &ModelFile, already: i64) -> Result<(), DomainError> {
        let size = file.size_bytes;
        let required = size + (size as f64 * SPACE_HEADROOM).ceil() as i64 - already.max(0);
        let free = self.store.free_bytes()?;
        if free < required {
            return Err(SmartSearchNoSpaceError::new(required, free));
        }
        Ok(())
    }

    fn license(&self, spec: &ModelSpec) {
        let Some(write_license) = &self.write_license else {
            return;
        };
        if let Err(error) = write_license(spec) {
            tracing::warn!(
                target: LOG_TARGET,
                code = %error.code,
                "Could not write the model license next to the file"
            );
        }
    }

    fn spec_for(&self, status: &SmartSearchStatus) -> (ModelSpec, i64) {
        let default = self.catalog.default();
        let Some(space_id) = status.space_id.as_ref().filter(|id| !id.is_empty()) else {
            let dims = default.default_dims;
            return (default, dims);
        };
        let Ok((model_id, revision, dims)) = parse_space_id(space_id) else {
            let dims = default.default_dims;
            return (default, dims);
        };
        let spec = self
            .catalog
            .get(&model_id, Some(&revision))
            .or_else(|| spec_at(self.catalog.get(&model_id, None), &revision))
            .unwrap_or(default);
        let dims = if spec.matryoshka_dims.contains(&dims) {
            dims
        } else {
            spec.default_dims
        };
        (spec, dims)
    }

    fn spec_and_space(&self, status: &SmartSearchStatus) -> (Option<ModelSpec>, Option<EmbeddingSpace>) {
        let Some(space_id) = status.space_id.as_ref().filter(|id| !id.is_empty()) else {
            return (None, None);
        };
        let Ok((model_id, revision, dims)) = parse_space_id(space_id) else {
            return (None, None);
        };
        let spec = self
            .catalog
            .get(&model_id, Some(&revision))
            .or_else(|| spec_at(self.catalog.get(&model_id, None), &revision));
        match spec {
            Some(spec) if spec.matryoshka_dims.contains(&dims) => {
                let space = spec.space(Some(dims), false).ok();
                (Some(spec), space)
            }
            other => (other, None),
        }
    }

    fn update_for(&self, status: &SmartSearchStatus) -> Option<ModelSpec> {
        if status.state == SmartSearchState::Off {
            return None;
        }
        let space_id = status.space_id.as_ref().filter(|id| !id.is_empty())?;
        let (model_id, revision, _) = parse_space_id(space_id).ok()?;
        let current = self.catalog.get(&model_id, None)?;
        if current.revision == revision {
            return None;
        }
        Some(current)
    }

    /// `asyncio.to_thread(self.store.verify, spec)`.
    async fn store_verify(&self, spec: &ModelSpec) -> Result<bool, DomainError> {
        let store = Arc::clone(&self.store);
        let spec = spec.clone();
        spawn_blocking_with_deadline(move || store.verify(&spec))
            .await
            .map_err(join_error)?
    }

    async fn store_verify_file(&self, spec: &ModelSpec, file: &ModelFile) -> Result<bool, DomainError> {
        let store = Arc::clone(&self.store);
        let spec = spec.clone();
        let file = file.clone();
        spawn_blocking_with_deadline(move || store.verify_file(&spec, &file))
            .await
            .map_err(join_error)?
    }

    /// `asyncio.to_thread(self.store.remove, spec)`.
    async fn store_remove(&self, spec: &ModelSpec) -> Result<i64, DomainError> {
        let store = Arc::clone(&self.store);
        let spec = spec.clone();
        spawn_blocking_with_deadline(move || store.remove(&spec))
            .await
            .map_err(join_error)?
    }

    async fn store_remove_file(&self, spec: &ModelSpec, file: &ModelFile) -> Result<i64, DomainError> {
        let store = Arc::clone(&self.store);
        let spec = spec.clone();
        let file = file.clone();
        spawn_blocking_with_deadline(move || store.remove_file(&spec, &file))
            .await
            .map_err(join_error)?
    }
}

fn join_error(error: tokio::task::JoinError) -> DomainError {
    DomainError::simple("internal_error", format!("A blocking model store task failed: {error}"))
}

fn event(kind: SmartSearchEventKind) -> SmartSearchEvent {
    SmartSearchEvent {
        kind,
        error_code: None,
        backlog: 0,
        bytes_total: 0,
        space_id: None,
    }
}

fn fail_event(code: SmartSearchErrorCode) -> SmartSearchEvent {
    SmartSearchEvent {
        error_code: Some(code),
        ..event(SmartSearchEventKind::Fail)
    }
}

fn update_progress(installs: &[ModelInstallRecord], update: Option<&ModelSpec>) -> Option<UpdateProgress> {
    let update = update?;
    let weights_name = update.weights().name.clone();
    installs
        .iter()
        .find(|item| item.model_id == update.model_id && item.revision == update.revision && item.file == weights_name)
        .map(|item| UpdateProgress {
            bytes_done: item.bytes_done,
            bytes_total: item.bytes_total,
            state: update_progress_state(item.state).to_string(),
        })
}

fn record(spec: &ModelSpec, state: InstallState, bytes_done: i64, error_code: Option<String>) -> ModelInstallRecord {
    file_record(spec, spec.weights(), state, bytes_done, error_code)
}

fn file_record(
    spec: &ModelSpec,
    file: &ModelFile,
    state: InstallState,
    bytes_done: i64,
    error_code: Option<String>,
) -> ModelInstallRecord {
    ModelInstallRecord {
        model_id: spec.model_id.clone(),
        revision: spec.revision.clone(),
        file: file.name.clone(),
        bytes_total: file.size_bytes,
        bytes_done: bytes_done.min(file.size_bytes).max(0),
        sha256: file.sha256.clone(),
        state,
        error_code,
    }
}

fn file_download_host(file: &ModelFile) -> String {
    file.urls
        .first()
        .and_then(|raw| url::Url::parse(raw).ok())
        .and_then(|parsed| {
            parsed
                .host_str()
                .map(|host| host.trim_matches(|c| c == '[' || c == ']').to_lowercase())
        })
        .unwrap_or_default()
}

/// `ModelSpec` accepts only hex commit ids as revisions.
fn is_revision(revision: &str) -> bool {
    (7..=40).contains(&revision.len())
        && revision
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The same model at an older revision the manifest no longer lists (only used to find its files: the store
/// keeps one directory per revision).
fn spec_at(spec: Option<ModelSpec>, revision: &str) -> Option<ModelSpec> {
    let mut spec = spec?;
    if !is_revision(revision) {
        return None;
    }
    spec.revision = revision.to_string();
    Some(spec)
}

fn uses_model(status: &SmartSearchStatus, spec: &ModelSpec) -> bool {
    let Some(space_id) = status.space_id.as_ref().filter(|id| !id.is_empty()) else {
        return false;
    };
    if status.state == SmartSearchState::Off {
        return false;
    }
    match parse_space_id(space_id) {
        Ok((model_id, revision, _)) => model_id == spec.model_id && revision == spec.revision,
        Err(_) => false,
    }
}

fn dims_or_default(space_id: Option<&str>, spec: &ModelSpec) -> i64 {
    if let Some(space_id) = space_id.filter(|id| !id.is_empty()) {
        match parse_space_id(space_id) {
            Ok((_, _, dims)) if spec.matryoshka_dims.contains(&dims) => return dims,
            Ok(_) => {}
            Err(_) => return spec.default_dims,
        }
    }
    spec.default_dims
}

/// Display text of the payload fields.
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn parse_payload(
    payload: &Map<String, Value>,
) -> Result<(String, String, String, DownloadPurpose), ModelDownloadJobError> {
    let malformed = || ModelDownloadJobError::Runtime("model_download job has a malformed payload".to_string());
    let model_id = payload.get("model_id").map(value_text).ok_or_else(malformed)?;
    let revision = payload.get("revision").map(value_text).ok_or_else(malformed)?;
    let space_id = payload.get("space_id").map(value_text).ok_or_else(malformed)?;
    let purpose_text = match payload.get("purpose") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => DownloadPurpose::Activate.as_str().to_string(),
        Some(Value::String(text)) if text.is_empty() => DownloadPurpose::Activate.as_str().to_string(),
        Some(value) => value_text(value),
    };
    let purpose = DownloadPurpose::from_str(&purpose_text).map_err(|_| malformed())?;
    if model_id.is_empty() || revision.is_empty() || space_id.is_empty() {
        return Err(malformed());
    }
    Ok((model_id, revision, space_id, purpose))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    use bento_domain::jobs::{Job, JobStatus};
    use bento_domain::smart_search::{Modality, ModelFile, ModelFileRole, Pooling, space_id_for};
    use bento_ports::jobs::ClaimOptions;
    use bento_ports::models::InstalledModel;
    use chrono::{TimeZone, Utc};
    use parking_lot::Mutex;

    const MODEL_ID: &str = "embeddinggemma-2-q8_0";
    const REVISION: &str = "6ea3e3a309d12a4779cfda98b8c19800d2d5da71";
    const BLOB_SIZE: i64 = 3 * 1024 * 1024;

    fn spec_with(revision: &str, size: i64) -> ModelSpec {
        ModelSpec {
            model_id: MODEL_ID.to_string(),
            revision: revision.to_string(),
            display_name: "EmbeddingGemma 2".to_string(),
            license_spdx: "Apache-2.0".to_string(),
            source_url: "https://primary.bento.example/tree".to_string(),
            files: vec![ModelFile {
                name: "tiny-model.gguf".to_string(),
                role: ModelFileRole::Weights,
                urls: vec![
                    "https://primary.bento.example/tiny-model.gguf".to_string(),
                    "https://mirror.bento.example/tiny-model.gguf".to_string(),
                ],
                size_bytes: size,
                sha256: "a".repeat(64),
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

    struct Catalog {
        specs: Vec<ModelSpec>,
    }

    impl ModelCatalogPort for Catalog {
        fn default(&self) -> ModelSpec {
            self.specs[0].clone()
        }

        fn get(&self, model_id: &str, revision: Option<&str>) -> Option<ModelSpec> {
            self.specs
                .iter()
                .find(|spec| spec.model_id == model_id && revision.is_none_or(|rev| rev == spec.revision))
                .cloned()
        }

        fn all(&self) -> Vec<ModelSpec> {
            self.specs.clone()
        }
    }

    /// In-memory model store: files as `(model, revision) -> (part bytes, final bytes)`.
    #[derive(Default)]
    struct MemoryStore {
        free: Mutex<i64>,
        parts: Mutex<HashMap<(String, String), i64>>,
        finals: Mutex<HashMap<(String, String), i64>>,
        corrupt: Mutex<bool>,
    }

    impl MemoryStore {
        fn used(&self) -> i64 {
            self.parts.lock().values().sum::<i64>() + self.finals.lock().values().sum::<i64>()
        }
    }

    impl ModelStorePort for MemoryStore {
        fn installed(&self) -> Result<Vec<InstalledModel>, DomainError> {
            Ok(self
                .finals
                .lock()
                .iter()
                .map(|((model_id, revision), size)| InstalledModel {
                    model_id: model_id.clone(),
                    revision: revision.clone(),
                    path: PathBuf::from("/models").join(model_id).join(revision),
                    size_bytes: *size,
                })
                .collect())
        }

        fn path_for(&self, spec: &ModelSpec, file: &ModelFile) -> PathBuf {
            PathBuf::from("/models")
                .join(&spec.model_id)
                .join(&spec.revision)
                .join(&file.name)
        }

        fn part_path_for(&self, spec: &ModelSpec, file: &ModelFile) -> PathBuf {
            self.path_for(spec, file).with_extension("gguf.part")
        }

        fn free_bytes(&self) -> Result<i64, DomainError> {
            Ok(*self.free.lock())
        }

        fn remove(&self, spec: &ModelSpec) -> Result<i64, DomainError> {
            let key = (spec.model_id.clone(), spec.revision.clone());
            let part = self.parts.lock().remove(&key).unwrap_or(0);
            let done = self.finals.lock().remove(&key).unwrap_or(0);
            Ok(part + done)
        }

        fn verify(&self, spec: &ModelSpec) -> Result<bool, DomainError> {
            let key = (spec.model_id.clone(), spec.revision.clone());
            Ok(!*self.corrupt.lock() && self.finals.lock().get(&key) == Some(&spec.weights().size_bytes))
        }
    }

    /// Scripted downloader: each call pops a step; `Complete` writes the file, `Drop(n)` stops at byte n.
    #[derive(Debug, Clone, Copy)]
    enum Step {
        Complete,
        Drop(i64),
        Checksum,
        Hang,
    }

    struct ScriptedDownloader {
        store: Arc<MemoryStore>,
        spec_key: (String, String),
        steps: Mutex<Vec<Step>>,
        starts: Mutex<Vec<i64>>,
    }

    #[async_trait]
    impl ModelDownloaderPort for ScriptedDownloader {
        async fn download(
            &self,
            file: &ModelFile,
            _dest_part: &Path,
            on_progress: ProgressCallback,
            should_stop: StopCheck,
        ) -> Result<DownloadOutcome, DomainError> {
            let start = self.store.parts.lock().get(&self.spec_key).copied().unwrap_or(0);
            self.starts.lock().push(start);
            let step = {
                let mut steps = self.steps.lock();
                if steps.is_empty() {
                    Step::Complete
                } else {
                    steps.remove(0)
                }
            };
            let outcome = |result, bytes_done| DownloadOutcome {
                result,
                bytes_done,
                url_used: None,
            };
            match step {
                Step::Complete => {
                    self.store.parts.lock().remove(&self.spec_key);
                    self.store.finals.lock().insert(self.spec_key.clone(), file.size_bytes);
                    on_progress(file.size_bytes, file.size_bytes);
                    Ok(outcome(DownloadResult::Completed, file.size_bytes))
                }
                Step::Drop(at) => {
                    self.store.parts.lock().insert(self.spec_key.clone(), at);
                    on_progress(at, file.size_bytes);
                    Ok(outcome(DownloadResult::Network, at))
                }
                Step::Checksum => {
                    self.store.parts.lock().remove(&self.spec_key);
                    Ok(outcome(DownloadResult::Checksum, file.size_bytes))
                }
                Step::Hang => {
                    let mut done = start;
                    loop {
                        if should_stop() {
                            self.store.parts.lock().insert(self.spec_key.clone(), done);
                            return Ok(outcome(DownloadResult::Stopped, done));
                        }
                        done = (done + 1024).min(file.size_bytes - 1);
                        on_progress(done, file.size_bytes);
                        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    }
                }
            }
        }
    }

    #[derive(Default)]
    struct MemoryStatusRepository {
        status: Mutex<SmartSearchStatus>,
        records: Mutex<Vec<ModelInstallRecord>>,
    }

    #[async_trait]
    impl SmartSearchStatusRepositoryPort for MemoryStatusRepository {
        async fn load(&self) -> Result<SmartSearchStatus, DomainError> {
            Ok(self.status.lock().clone())
        }

        async fn replace(&self, expected: &SmartSearchStatus, new: &SmartSearchStatus) -> Result<bool, DomainError> {
            let mut current = self.status.lock();
            if (
                current.state,
                &current.space_id,
                current.error_code,
                current.waiting_network,
            ) != (
                expected.state,
                &expected.space_id,
                expected.error_code,
                expected.waiting_network,
            ) {
                return Ok(false);
            }
            *current = new.clone();
            Ok(true)
        }

        async fn set_download_progress(&self, space_id: &str, bytes_done: i64) -> Result<bool, DomainError> {
            let mut current = self.status.lock();
            if current.space_id.as_deref() != Some(space_id)
                || !matches!(current.state, SmartSearchState::Downloading | SmartSearchState::Paused)
            {
                return Ok(false);
            }
            current.bytes_done = bytes_done.max(0);
            Ok(true)
        }

        async fn set_index_progress(&self, space_id: &str, done: i64, total: i64) -> Result<bool, DomainError> {
            let mut current = self.status.lock();
            if current.space_id.as_deref() != Some(space_id) || current.state != SmartSearchState::Indexing {
                return Ok(false);
            }
            let total = total.max(0);
            current.indexed_done = done.min(total).max(0);
            current.indexed_total = total;
            Ok(true)
        }

        async fn save_install(&self, record: &ModelInstallRecord) -> Result<(), DomainError> {
            let mut records = self.records.lock();
            records.retain(|item| {
                (&item.model_id, &item.revision, &item.file) != (&record.model_id, &record.revision, &record.file)
            });
            records.push(record.clone());
            Ok(())
        }

        async fn installs(&self) -> Result<Vec<ModelInstallRecord>, DomainError> {
            Ok(self.records.lock().clone())
        }

        async fn delete_installs(&self, model_id: &str, revision: Option<&str>) -> Result<(), DomainError> {
            self.records
                .lock()
                .retain(|item| !(item.model_id == model_id && revision.is_none_or(|rev| rev == item.revision)));
            Ok(())
        }

        async fn delete_install_file(&self, model_id: &str, revision: &str, file: &str) -> Result<(), DomainError> {
            self.records
                .lock()
                .retain(|item| !(item.model_id == model_id && item.revision == revision && item.file == file));
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingJobQueue {
        jobs: Mutex<Vec<Job>>,
    }

    impl RecordingJobQueue {
        fn last_payload(&self) -> Map<String, Value> {
            self.jobs.lock().last().expect("no job was enqueued").payload.clone()
        }
    }

    #[async_trait]
    impl JobQueuePort for RecordingJobQueue {
        async fn enqueue(
            &self,
            r#type: JobType,
            priority: i64,
            payload: Map<String, Value>,
            options: EnqueueOptions,
        ) -> Result<Job, DomainError> {
            let now = Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap();
            let mut jobs = self.jobs.lock();
            let job = Job {
                id: format!("job_{}", jobs.len() + 1),
                type_: r#type,
                status: JobStatus::Queued,
                priority,
                payload,
                attempts: 0,
                max_attempts: options.max_attempts,
                created_at: now,
                updated_at: now,
                asset_id: options.asset_id,
                locked_by: None,
                locked_at: None,
                run_after: None,
                error: None,
                abandoned: 0,
            };
            jobs.push(job.clone());
            Ok(job)
        }

        async fn get(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
            Ok(self.jobs.lock().iter().find(|job| job.id == job_id).cloned())
        }

        async fn save(&self, _job: &Job) -> Result<(), DomainError> {
            Ok(())
        }

        async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
            Ok((self.jobs.lock().clone(), None))
        }

        async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
            Ok(None)
        }

        async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
            Ok(Vec::new())
        }
    }

    #[derive(Default)]
    struct FakeProviderSwitch {
        is_locked: Mutex<bool>,
        value: Mutex<String>,
        changes: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl SmartSearchProviderSwitchPort for FakeProviderSwitch {
        async fn locked(&self) -> Result<bool, DomainError> {
            Ok(*self.is_locked.lock())
        }

        async fn enable(&self) -> Result<(), DomainError> {
            *self.value.lock() = "managed".to_string();
            self.changes.lock().push("managed".to_string());
            Ok(())
        }

        async fn disable(&self) -> Result<(), DomainError> {
            let mut value = self.value.lock();
            if *value == "managed" {
                *value = "disabled".to_string();
                self.changes.lock().push("disabled".to_string());
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingHooks {
        started: Mutex<Vec<(String, PathBuf)>>,
        updates: Mutex<Vec<String>>,
        stopped_spaces: Mutex<Vec<Option<String>>>,
    }

    #[async_trait]
    impl SmartSearchHooksPort for RecordingHooks {
        async fn starting(&self, _spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError> {
            self.started.lock().push((space.id.clone(), weights.to_path_buf()));
            Ok(())
        }

        async fn update_ready(
            &self,
            _spec: &ModelSpec,
            space: &EmbeddingSpace,
            _weights: &Path,
        ) -> Result<(), DomainError> {
            self.updates.lock().push(space.id.clone());
            Ok(())
        }

        async fn stopped(&self, space_id: Option<&str>) -> Result<(), DomainError> {
            self.stopped_spaces.lock().push(space_id.map(str::to_string));
            Ok(())
        }
    }

    struct RecordingWake {
        woken: Mutex<Vec<JobType>>,
    }

    #[async_trait]
    impl JobWakePort for RecordingWake {
        async fn wake(&self, r#type: JobType) -> Result<i64, DomainError> {
            self.woken.lock().push(r#type);
            Ok(1)
        }
    }

    struct Kit {
        service: SmartSearchActivationService,
        repository: Arc<MemoryStatusRepository>,
        jobs: Arc<RecordingJobQueue>,
        switch: Arc<FakeProviderSwitch>,
        hooks: Arc<RecordingHooks>,
        store: Arc<MemoryStore>,
        downloader: Arc<ScriptedDownloader>,
        spec: ModelSpec,
    }

    impl Kit {
        async fn run_last_job(&self, final_attempt: bool) -> Result<DownloadJobResult, ModelDownloadJobError> {
            self.service
                .run_download_job(&self.jobs.last_payload(), final_attempt)
                .await
        }
    }

    fn make_kit(specs: Vec<ModelSpec>, free: i64, retry_delays: Vec<f64>) -> Kit {
        let spec = specs[0].clone();
        let store = Arc::new(MemoryStore::default());
        *store.free.lock() = free;
        let repository = Arc::new(MemoryStatusRepository::default());
        let jobs = Arc::new(RecordingJobQueue::default());
        let switch = Arc::new(FakeProviderSwitch::default());
        *switch.value.lock() = "disabled".to_string();
        let hooks = Arc::new(RecordingHooks::default());
        let downloader = Arc::new(ScriptedDownloader {
            store: Arc::clone(&store),
            spec_key: (spec.model_id.clone(), spec.revision.clone()),
            steps: Mutex::new(Vec::new()),
            starts: Mutex::new(Vec::new()),
        });
        let mut service = SmartSearchActivationService::new(
            Arc::new(Catalog { specs }),
            store.clone(),
            repository.clone(),
            jobs.clone(),
            switch.clone(),
        );
        service.hooks = hooks.clone();
        service.downloader = Some(downloader.clone());
        service.sleep =
            Arc::new(|_seconds: f64| -> futures::future::BoxFuture<'static, ()> { Box::pin(tokio::task::yield_now()) });
        service.poll_interval_seconds = 0.001;
        service.network_retry_delays = retry_delays;
        Kit {
            service,
            repository,
            jobs,
            switch,
            hooks,
            store,
            downloader,
            spec,
        }
    }

    fn kit() -> Kit {
        make_kit(vec![spec_with(REVISION, BLOB_SIZE)], 10 * BLOB_SIZE, vec![0.0])
    }

    fn status(state: SmartSearchState, space_id: &str) -> SmartSearchStatus {
        SmartSearchStatus {
            state,
            space_id: Some(space_id.to_string()),
            ..SmartSearchStatus::default()
        }
    }

    #[tokio::test]
    async fn activate_downloads_verifies_and_hands_over_at_starting() {
        let kit = kit();
        let space_id = kit.spec.space(None, false).unwrap().id;
        let view = kit.service.activate(None, None).await.unwrap();
        assert_eq!(view.status.state, SmartSearchState::Downloading);
        assert_eq!(view.status.space_id.as_deref(), Some(space_id.as_str()));
        assert_eq!(view.status.bytes_total, BLOB_SIZE);
        assert_eq!(view.dims, 768);
        assert_eq!(view.body()["model"]["download_host"], "primary.bento.example");
        assert_eq!(*kit.switch.value.lock(), "managed");
        {
            let jobs = kit.jobs.jobs.lock();
            let job = jobs.last().unwrap();
            assert_eq!(job.type_, JobType::ModelDownload);
            assert_eq!(job.max_attempts, MODEL_DOWNLOAD_MAX_ATTEMPTS);
            assert_eq!(
                Value::Object(job.payload.clone()),
                json!({"model_id": MODEL_ID, "revision": REVISION, "space_id": space_id, "purpose": "activate"})
            );
        }

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Starting);

        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.state, SmartSearchState::Starting);
        assert_eq!(current.bytes_done, BLOB_SIZE);
        let weights = kit.store.path_for(&kit.spec, &kit.spec.weights());
        assert_eq!(*kit.hooks.started.lock(), vec![(space_id, weights)]);
        let records = kit.repository.installs().await.unwrap();
        assert_eq!(records[0].state, InstallState::Installed);
        assert_eq!(records[0].bytes_done, BLOB_SIZE);
    }

    #[tokio::test]
    async fn activate_validates_model_dims_lock_and_state() {
        let kit = kit();
        let unknown = kit.service.activate(Some("no-such-model"), None).await.unwrap_err();
        assert_eq!(unknown.code, INVALID_MODEL_SPEC);
        let dims = kit.service.activate(None, Some(300)).await.unwrap_err();
        assert_eq!(dims.code, INVALID_MODEL_SPEC);

        *kit.switch.is_locked.lock() = true;
        let locked = kit.service.activate(None, None).await.unwrap_err();
        assert_eq!(locked.code, "settings_source_locked");
        *kit.switch.is_locked.lock() = false;

        let view = kit.service.activate(Some(MODEL_ID), Some(256)).await.unwrap();
        assert_eq!(view.status.space_id, Some(space_id_for(MODEL_ID, REVISION, 256)));
        let conflict = kit.service.activate(None, None).await.unwrap_err();
        assert_eq!(conflict.code, SMART_SEARCH_STATE_CONFLICT);
        assert_eq!(
            Value::Object(conflict.details),
            json!({"state": "downloading", "event": "activate"})
        );
    }

    #[tokio::test]
    async fn a_device_that_cannot_run_the_model_is_refused_and_says_so() {
        let mut kit = kit();
        assert!(kit.service.status().await.unwrap().device_supported);
        kit.service.device_supported = Some(Arc::new(|| false));
        let view = kit.service.status().await.unwrap();
        assert!(!view.device_supported);
        assert_eq!(view.body()["device_supported"], json!(false));
        let error = kit.service.activate(None, None).await.unwrap_err();
        assert_eq!(error.code, SMART_SEARCH_DEVICE_UNSUPPORTED);
        assert_eq!(kit.repository.load().await.unwrap().state, SmartSearchState::Off);
        assert!(kit.jobs.jobs.lock().is_empty());
    }

    #[tokio::test]
    async fn a_phone_never_offers_visual_search() {
        let mut kit = kit();
        kit.service.platform = ANDROID_PLATFORM.to_string();
        assert!(kit.service.status().await.unwrap().images.is_none());
        let error = kit.service.activate_images().await.unwrap_err();
        assert_eq!(error.code, SMART_SEARCH_DEVICE_UNSUPPORTED);
    }

    #[tokio::test]
    async fn free_space_precheck_refuses_without_changing_anything() {
        let required = BLOB_SIZE + (BLOB_SIZE as f64 * 0.10).ceil() as i64;
        let kit = make_kit(vec![spec_with(REVISION, BLOB_SIZE)], required - 1, vec![0.0]);
        let error = kit.service.activate(None, None).await.unwrap_err();
        assert_eq!(error.code, SMART_SEARCH_NO_SPACE);
        assert_eq!(
            Value::Object(error.details),
            json!({"required_bytes": required, "free_bytes": required - 1})
        );
        assert_eq!(kit.repository.load().await.unwrap().state, SmartSearchState::Off);
        assert!(kit.jobs.jobs.lock().is_empty());
        assert!(kit.switch.changes.lock().is_empty());

        *kit.store.free.lock() = required;
        assert_eq!(
            kit.service.activate(None, None).await.unwrap().status.state,
            SmartSearchState::Downloading
        );
    }

    #[tokio::test]
    async fn disk_filling_before_the_job_runs_is_an_error_space() {
        let kit = kit();
        kit.service.activate(None, None).await.unwrap();
        *kit.store.free.lock() = 1024;

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Failed);
        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.state, SmartSearchState::Error);
        assert_eq!(current.error_code, Some(SmartSearchErrorCode::Space));
        assert_eq!(current.failed_step, Some(SmartSearchState::Downloading));
    }

    #[tokio::test]
    async fn pause_mid_download_then_resume_continues_from_the_part_file() {
        let kit = Arc::new(kit());
        kit.downloader.steps.lock().push(Step::Hang);
        kit.service.activate(None, None).await.unwrap();
        let runner = Arc::clone(&kit);
        let job = tokio::spawn(async move { runner.run_last_job(false).await.unwrap() });
        while kit.repository.load().await.unwrap().bytes_done < 1 {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }

        let paused = kit.service.pause().await.unwrap();
        assert_eq!(paused.status.state, SmartSearchState::Paused);
        assert_eq!(job.await.unwrap(), DownloadJobResult::Stopped);

        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.state, SmartSearchState::Paused);
        assert!(0 < current.bytes_done && current.bytes_done < BLOB_SIZE);
        assert_eq!(kit.repository.installs().await.unwrap()[0].state, InstallState::Paused);

        let resumed = kit.service.resume().await.unwrap();
        assert_eq!(resumed.status.state, SmartSearchState::Downloading);
        assert_eq!(resumed.status.bytes_done, current.bytes_done);
        assert_eq!(kit.jobs.jobs.lock().len(), 2);

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Starting);
        assert!(*kit.downloader.starts.lock().last().unwrap() > 0);
        assert_eq!(kit.repository.load().await.unwrap().state, SmartSearchState::Starting);
    }

    #[tokio::test]
    async fn a_job_queued_before_a_pause_does_nothing() {
        let kit = kit();
        kit.service.activate(None, None).await.unwrap();
        kit.service.pause().await.unwrap();

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Skipped);
        assert!(kit.downloader.starts.lock().is_empty());
    }

    #[tokio::test]
    async fn an_outage_without_progress_ends_the_in_job_waits_and_asks_for_a_later_retry() {
        let kit = make_kit(vec![spec_with(REVISION, BLOB_SIZE)], 10 * BLOB_SIZE, vec![0.0, 0.0]);
        kit.downloader
            .steps
            .lock()
            .extend([Step::Drop(512 * 1024), Step::Drop(512 * 1024), Step::Drop(512 * 1024)]);
        kit.service.activate(None, None).await.unwrap();

        let error = kit.run_last_job(false).await.unwrap_err();
        assert!(matches!(error, ModelDownloadJobError::RetryLater(_)));
        // One request per wait plus the first: the waits are not reset when no byte arrives.
        assert_eq!(kit.downloader.starts.lock().len(), 3);
        let current = kit.repository.load().await.unwrap();
        assert!(current.waiting_network);
        assert_eq!(current.bytes_done, 512 * 1024);
    }

    #[tokio::test]
    async fn resume_after_a_kill_picks_up_the_partial_file() {
        let kit = make_kit(vec![spec_with(REVISION, BLOB_SIZE)], 10 * BLOB_SIZE, Vec::new());
        kit.downloader.steps.lock().push(Step::Drop(1024 * 1024));
        kit.service.activate(None, None).await.unwrap();
        let error = kit.run_last_job(false).await.unwrap_err();
        assert!(matches!(error, ModelDownloadJobError::RetryLater(_)));
        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.state, SmartSearchState::Downloading);
        assert!(current.waiting_network);
        assert_eq!(current.bytes_done, 1024 * 1024);

        // The worker process dies; a new service over the same disk and database retries the job.
        let mut reborn = SmartSearchActivationService::new(
            Arc::new(Catalog {
                specs: vec![kit.spec.clone()],
            }),
            kit.store.clone(),
            kit.repository.clone(),
            kit.jobs.clone(),
            kit.switch.clone(),
        );
        reborn.hooks = kit.hooks.clone();
        reborn.downloader = Some(kit.downloader.clone());
        reborn.sleep =
            Arc::new(|_seconds: f64| -> futures::future::BoxFuture<'static, ()> { Box::pin(tokio::task::yield_now()) });
        let result = reborn.run_download_job(&kit.jobs.last_payload(), false).await.unwrap();
        assert_eq!(result, DownloadJobResult::Starting);
        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.state, SmartSearchState::Starting);
        assert!(!current.waiting_network);
        assert_eq!(*kit.downloader.starts.lock(), vec![0, 1024 * 1024]);
    }

    #[tokio::test]
    async fn a_drop_inside_the_job_is_retried_and_clears_waiting_network() {
        let kit = make_kit(vec![spec_with(REVISION, BLOB_SIZE)], 10 * BLOB_SIZE, vec![0.0, 0.0]);
        kit.downloader
            .steps
            .lock()
            .extend([Step::Drop(512 * 1024), Step::Complete]);
        kit.service.activate(None, None).await.unwrap();

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Starting);
        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.state, SmartSearchState::Starting);
        assert!(!current.waiting_network);
        assert_eq!(*kit.downloader.starts.lock(), vec![0, 512 * 1024]);
    }

    #[tokio::test]
    async fn drops_with_progress_in_between_do_not_use_up_the_in_job_waits() {
        let kit = make_kit(vec![spec_with(REVISION, BLOB_SIZE)], 10 * BLOB_SIZE, vec![0.0]);
        kit.downloader.steps.lock().extend([
            Step::Drop(512 * 1024),
            Step::Drop(1024 * 1024),
            Step::Drop(1536 * 1024),
            Step::Drop(2048 * 1024),
            Step::Complete,
        ]);
        kit.service.activate(None, None).await.unwrap();

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Starting);
        let starts = kit.downloader.starts.lock().clone();
        assert_eq!(starts, vec![0, 512 * 1024, 1024 * 1024, 1536 * 1024, 2048 * 1024]);
        assert!(!kit.repository.load().await.unwrap().waiting_network);
    }

    #[tokio::test]
    async fn retry_while_waiting_for_the_network_wakes_the_waiting_job_without_a_transition() {
        let mut kit = make_kit(vec![spec_with(REVISION, BLOB_SIZE)], 10 * BLOB_SIZE, vec![0.0]);
        kit.downloader
            .steps
            .lock()
            .extend([Step::Drop(512 * 1024), Step::Drop(512 * 1024)]);
        let wake = Arc::new(RecordingWake {
            woken: Mutex::new(Vec::new()),
        });
        kit.service.wake = Some(wake.clone());
        kit.service.activate(None, None).await.unwrap();
        assert!(matches!(
            kit.run_last_job(false).await,
            Err(ModelDownloadJobError::RetryLater(_))
        ));

        let view = kit.service.retry().await.unwrap();

        assert_eq!(*wake.woken.lock(), vec![JobType::ModelDownload]);
        assert_eq!(view.status.state, SmartSearchState::Downloading);
        assert!(view.status.waiting_network);
        assert_eq!(view.status.bytes_done, 512 * 1024);
        assert_eq!(kit.jobs.jobs.lock().len(), 1);
    }

    #[tokio::test]
    async fn the_last_attempt_without_network_is_error_download() {
        let kit = make_kit(vec![spec_with(REVISION, BLOB_SIZE)], 10 * BLOB_SIZE, Vec::new());
        kit.downloader.steps.lock().push(Step::Drop(0));
        kit.service.activate(None, None).await.unwrap();

        assert_eq!(kit.run_last_job(true).await.unwrap(), DownloadJobResult::Failed);
        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.state, SmartSearchState::Error);
        assert_eq!(current.error_code, Some(SmartSearchErrorCode::Download));
        assert_eq!(current.failed_step, Some(SmartSearchState::Downloading));

        let retried = kit.service.retry().await.unwrap();
        assert_eq!(retried.status.state, SmartSearchState::Downloading);
        assert_eq!(kit.jobs.jobs.lock().len(), 2);
    }

    #[tokio::test]
    async fn checksum_mismatch_deletes_the_part_and_retry_restarts_from_zero() {
        let kit = kit();
        kit.downloader.steps.lock().push(Step::Checksum);
        kit.service.activate(None, None).await.unwrap();

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Failed);
        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.state, SmartSearchState::Error);
        assert_eq!(current.error_code, Some(SmartSearchErrorCode::Checksum));
        assert_eq!(current.failed_step, Some(SmartSearchState::Verifying));
        assert_eq!(kit.store.used(), 0);

        let retried = kit.service.retry().await.unwrap();
        assert_eq!(retried.status.state, SmartSearchState::Downloading);
        assert_eq!(retried.status.bytes_done, 0);
        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Starting);
    }

    #[tokio::test]
    async fn a_corrupt_file_after_download_is_error_checksum() {
        let kit = kit();
        *kit.store.corrupt.lock() = true;
        kit.service.activate(None, None).await.unwrap();

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::Failed);
        let current = kit.repository.load().await.unwrap();
        assert_eq!(current.error_code, Some(SmartSearchErrorCode::Checksum));
        assert_eq!(kit.store.used(), 0);
    }

    #[tokio::test]
    async fn cancel_mid_download_leaves_nothing_behind() {
        let kit = Arc::new(kit());
        kit.downloader.steps.lock().push(Step::Hang);
        kit.service.activate(None, None).await.unwrap();
        let space_id = kit.spec.space(None, false).unwrap().id;
        let runner = Arc::clone(&kit);
        let job = tokio::spawn(async move { runner.run_last_job(false).await.unwrap() });
        while kit.repository.load().await.unwrap().bytes_done < 1 {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }

        let cancelled = kit.service.cancel().await.unwrap();
        assert_eq!(cancelled.status, SmartSearchStatus::default());
        assert_eq!(job.await.unwrap(), DownloadJobResult::Stopped);

        assert_eq!(kit.store.used(), 0);
        assert!(kit.repository.installs().await.unwrap().is_empty());
        assert_eq!(*kit.switch.value.lock(), "disabled");
        assert_eq!(*kit.hooks.stopped_spaces.lock(), vec![Some(space_id)]);
    }

    #[tokio::test]
    async fn cancel_and_remove_are_state_checked() {
        let kit = kit();
        let errors = [
            kit.service.cancel().await.unwrap_err(),
            kit.service.remove().await.unwrap_err(),
            kit.service.pause().await.unwrap_err(),
            kit.service.resume().await.unwrap_err(),
            kit.service.retry().await.unwrap_err(),
        ];
        for error in errors {
            assert_eq!(error.code, SMART_SEARCH_STATE_CONFLICT);
            assert_eq!(error.details["state"], "off");
        }
    }

    #[tokio::test]
    async fn remove_frees_the_model_bytes() {
        let kit = kit();
        kit.service.activate(None, None).await.unwrap();
        kit.run_last_job(false).await.unwrap();
        let used = kit.store.used();
        assert!(used >= BLOB_SIZE);

        let (view, freed) = kit.service.remove().await.unwrap();

        assert_eq!(view.status.state, SmartSearchState::Off);
        assert_eq!(freed, used);
        assert_eq!(kit.store.used(), 0);
        assert_eq!(*kit.switch.value.lock(), "disabled");
    }

    #[tokio::test]
    async fn runtime_owner_drives_starting_to_ready_and_runtime_errors_retry_at_starting() {
        let kit = kit();
        kit.service.activate(None, None).await.unwrap();
        kit.run_last_job(false).await.unwrap();
        let space_id = kit.spec.space(None, false).unwrap().id;

        let ready = kit.service.runtime_ready(&space_id).await.unwrap().unwrap();
        assert_eq!(ready.state, SmartSearchState::Indexing);
        assert!(kit.service.index_progress(&space_id, 5, 20).await.unwrap());
        let view = kit.service.status().await.unwrap();
        assert_eq!(view.body()["indexing"], json!({"done": 5, "total": 20}));
        assert!(view.status.search_available());
        assert_eq!(
            kit.service.indexed(&space_id).await.unwrap().unwrap().state,
            SmartSearchState::Ready
        );
        assert!(kit.service.runtime_ready("other@abc1234/512").await.unwrap().is_none());

        let failed = kit.service.runtime_failed(&space_id).await.unwrap().unwrap();
        assert_eq!(failed.failed_step, Some(SmartSearchState::Starting));
        let retried = kit.service.retry().await.unwrap();
        assert_eq!(retried.status.state, SmartSearchState::Starting);
        assert_eq!(kit.hooks.started.lock().len(), 2);
    }

    #[tokio::test]
    async fn update_downloads_the_new_revision_without_leaving_ready() {
        let kit = make_kit(vec![spec_with("bbbbbbb2", BLOB_SIZE)], 10 * BLOB_SIZE, vec![0.0]);
        let old_space = space_id_for(MODEL_ID, "aaaaaaa1", 512);
        let new_space = space_id_for(MODEL_ID, "bbbbbbb2", 512);
        *kit.repository.status.lock() = status(SmartSearchState::Ready, &old_space);

        let view = kit.service.status().await.unwrap();
        assert_eq!(
            view.body()["update_available"],
            json!({"revision": "bbbbbbb2", "size_bytes": BLOB_SIZE, "progress": null})
        );

        kit.service.update().await.unwrap();
        assert_eq!(kit.jobs.last_payload()["purpose"], "update");
        assert_eq!(kit.jobs.last_payload()["space_id"], new_space.as_str());
        kit.service.update().await.unwrap(); // idempotent while it downloads
        assert_eq!(kit.jobs.jobs.lock().len(), 1);

        assert_eq!(kit.run_last_job(false).await.unwrap(), DownloadJobResult::UpdateReady);
        assert_eq!(kit.repository.load().await.unwrap().state, SmartSearchState::Ready);
        assert_eq!(*kit.hooks.updates.lock(), vec![new_space]);
        let records = kit.repository.installs().await.unwrap();
        assert_eq!(
            (records[0].revision.as_str(), records[0].state),
            ("bbbbbbb2", InstallState::Installed)
        );

        let (_, freed) = kit.service.remove().await.unwrap();
        assert!(freed >= BLOB_SIZE);
        assert_eq!(kit.store.used(), 0);
    }

    #[tokio::test]
    async fn update_is_refused_when_nothing_newer_or_not_ready() {
        let kit = kit();
        let error = kit.service.update().await.unwrap_err();
        assert_eq!(Value::Object(error.details), json!({"state": "off", "event": "update"}));

        let space_id = kit.spec.space(None, false).unwrap().id;
        *kit.repository.status.lock() = status(SmartSearchState::Ready, &space_id);
        assert!(kit.service.status().await.unwrap().update.is_none());
        assert_eq!(
            kit.service.update().await.unwrap_err().code,
            SMART_SEARCH_STATE_CONFLICT
        );
    }

    #[tokio::test]
    async fn an_existing_512_install_keeps_its_space_while_new_activations_use_768() {
        let kit = kit();
        let old_space = kit.spec.space(Some(512), false).unwrap().id;
        *kit.repository.status.lock() = status(SmartSearchState::Ready, &old_space);

        let view = kit.service.status().await.unwrap();
        assert_eq!(view.dims, 512);
        assert_eq!(view.status.space_id.as_deref(), Some(old_space.as_str()));
        assert!(kit.jobs.jobs.lock().is_empty());

        kit.service.remove().await.unwrap();
        let fresh = kit.service.activate(None, None).await.unwrap();
        assert_eq!(fresh.dims, 768);
        assert_ne!(fresh.status.space_id.as_deref(), Some(old_space.as_str()));
    }

    #[tokio::test]
    async fn space_activated_follows_the_flip_and_deletes_the_old_revision() {
        let kit = make_kit(vec![spec_with("bbbbbbb2", BLOB_SIZE)], 10 * BLOB_SIZE, vec![0.0]);
        let old_space = space_id_for(MODEL_ID, "aaaaaaa1", 768);
        let new_space = space_id_for(MODEL_ID, "bbbbbbb2", 768);
        *kit.repository.status.lock() = status(SmartSearchState::Ready, &old_space);
        kit.store
            .finals
            .lock()
            .insert((MODEL_ID.to_string(), "aaaaaaa1".to_string()), BLOB_SIZE);

        let moved = kit.service.space_activated(&new_space, &[]).await.unwrap().unwrap();

        assert_eq!(moved.space_id.as_deref(), Some(new_space.as_str()));
        assert_eq!(moved.state, SmartSearchState::Ready);
        assert_eq!((moved.bytes_done, moved.bytes_total), (BLOB_SIZE, BLOB_SIZE));
        assert_eq!(kit.store.used(), 0);
        assert!(kit.service.space_activated("not a space", &[]).await.unwrap().is_none());
    }

    #[test]
    fn payload_parsing_rejects_malformed_jobs() {
        let good = details! {"model_id" => "m", "revision" => "abc1234", "space_id" => "m@abc1234/8"};
        let (_, _, _, purpose) = parse_payload(&good).unwrap();
        assert_eq!(purpose, DownloadPurpose::Activate);
        let bad = details! {"model_id" => "m", "revision" => "abc1234"};
        assert!(matches!(parse_payload(&bad), Err(ModelDownloadJobError::Runtime(_))));
        let unknown = details! {"model_id" => "m", "revision" => "r", "space_id" => "s", "purpose" => "other"};
        assert!(parse_payload(&unknown).is_err());
    }

    #[tokio::test]
    async fn activate_and_remove_images_lifecycle() {
        let mut mm_spec = spec_with(REVISION, BLOB_SIZE);
        mm_spec.modalities.insert(bento_domain::smart_search::Modality::Image);
        mm_spec.files.push(ModelFile {
            name: "mmproj.gguf".to_string(),
            role: bento_domain::smart_search::ModelFileRole::Mmproj,
            urls: vec![format!(
                "https://huggingface.co/ggml-org/eg2/resolve/{REVISION}/mmproj.gguf"
            )],
            size_bytes: BLOB_SIZE,
            sha256: "b".repeat(64),
        });
        let kit = make_kit(vec![mm_spec.clone()], 10 * BLOB_SIZE, vec![0.0]);

        let err = kit.service.activate_images().await.unwrap_err();
        assert_eq!(err.code, SMART_SEARCH_STATE_CONFLICT);

        let space_id = mm_spec.space(None, false).unwrap().id;
        *kit.repository.status.lock() = status(SmartSearchState::Ready, &space_id);
        let view = kit.service.activate_images().await.unwrap();
        assert_eq!(view.images.as_ref().unwrap().state, "downloading");
        let payload = kit.jobs.last_payload();
        assert_eq!(payload.get("purpose").and_then(Value::as_str), Some("images"));

        let (removed, _) = kit.service.remove_images().await.unwrap();
        assert_eq!(removed.images.as_ref().unwrap().state, "off");
    }
}

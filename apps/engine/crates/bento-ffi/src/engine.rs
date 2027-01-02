//! Embedded engine entrypoints called from Kotlin through uniffi (`api/android-endpoints.md` §1).
//!
//! Plain functions with typed records instead of JSON-serializable dicts. The API (axum) and the worker run as tasks
//! of one small tokio runtime owned by this module. Secrets arrive in memory ([`configure`], [`start_api`]), never
//! through the environment or files, and `.env` is never read. Every exported function blocks and must be called from a
//! Kotlin thread, never from inside the engine runtime.

pub mod bridges;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use once_cell::sync::{Lazy, OnceCell};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::runtime::Runtime;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use bento_adapters::android::host::AndroidHost;
use bento_adapters::device::RateLimitedNotifier;
use bento_adapters::process_secrets;
use bento_adapters::security::key_store::WRAPPING_KEY_ENV;
use bento_adapters::security::primitives::{b64url_decode, b64url_encode};
use bento_domain::errors::DomainError;
use bento_http::main_module::{CreateAppOptions, create_app};
use bento_http::request_guard::{API_TOKEN_ENV, MIN_TOKEN_LENGTH};
use bento_infrastructure::db::migrate::{MigrationLayoutError, create_private_dir, run_migrations};
use bento_infrastructure::loopback::bind_loopback_listener;
use bento_infrastructure::mtproto::wiring;
use bento_infrastructure::services::{self, Services};
use bento_infrastructure::settings::{Settings, SettingsError, install_settings, load_effective_settings_with};
use bento_worker::runtime::{WorkerRuntime, WorkerRuntimeOptions};

use crate::redaction;
use crate::server_proof::{MIN_KEY_LENGTH, ServerProofMiddleware};

pub use bridges::{
    ContentImports, DeviceConditions, HostBridgeError, HostBridges, MediaStoreSource, MediaTools, Notifier, Ocr,
};

const LOG_TARGET: &str = "bento.android.engine";

pub const WRAPPING_KEY_BYTES: usize = 32;
pub const API_START_TIMEOUT_SECONDS: f64 = 30.0;
/// Loopback server limits (SEC-12): any app on the phone can connect, so cap concurrent requests.
pub const API_LIMIT_CONCURRENCY: usize = 64;
pub const API_BACKLOG: u32 = 64;
pub const API_TIMEOUT_KEEP_ALIVE_SECONDS: u64 = 5;
pub const API_STOP_TIMEOUT_SECONDS: f64 = 10.0;
pub const WORKER_RESTART_BACKOFF_SECONDS: [f64; 3] = [1.0, 5.0, 30.0];
/// Crashes older than this no longer count toward the backoff step.
const WORKER_FAILURE_WINDOW_SECONDS: f64 = 300.0;
/// Runtime worker threads: the engine is IO bound and the phone is RAM bound.
const RUNTIME_WORKER_THREADS: usize = 2;
pub const EVENT_KINDS: [&str; 4] = ["media_changed", "conditions", "access_changed", "low_memory"];
/// Debug-only `config.settings` overrides (environment aliases of non-secret settings).
pub const ALLOWED_OVERRIDES: [&str; 5] = [
    "BENTO_TELEGRAM_PART_SIZE_MB",
    "BENTO_FAKE_TELEGRAM_MANUAL_LOGIN",
    "OCR_PROVIDER",
    "EMBEDDINGS_PROVIDER",
    SPACES_OVERRIDE,
];
/// Turns shared spaces, on by default, off in a debug build; a production engine refuses it.
const SPACES_OVERRIDE: &str = "BENTO_SPACES_ENABLED";
/// Overrides that are not settings but process environment the backend reads directly (the fake Telegram options).
const PROCESS_ENV_OVERRIDES: [&str; 1] = ["BENTO_FAKE_TELEGRAM_MANUAL_LOGIN"];
/// How often held-back progress notifications are delivered while the worker runs (the
/// rate-limited notifier holds them until flushed).
pub const NOTIFIER_FLUSH_SECONDS: f64 = 1.0;

// errors ---------------------------------------------------------------------------------------------------

/// Errors raised to Kotlin. `Config` is a configuration error (invalid input, or a configuration different
/// from the active one); `State` is a state error (an entrypoint called out of order); `Runtime` is any other
/// failure surfaced by the backend (domain error code, never secrets).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum EngineError {
    #[error("{reason}")]
    Config { reason: String },
    #[error("{reason}")]
    State { reason: String },
    #[error("{reason}")]
    Runtime { reason: String },
}

impl EngineError {
    fn config(reason: impl Into<String>) -> Self {
        Self::Config { reason: reason.into() }
    }

    fn state(reason: impl Into<String>) -> Self {
        Self::State { reason: reason.into() }
    }

    fn runtime(reason: impl Into<String>) -> Self {
        Self::Runtime { reason: reason.into() }
    }
}

// records --------------------------------------------------------------------------------------------------

/// The non-secret configuration (`EngineConfigWire.s` + `settings`): every known key except
/// `wrapping_key` and `bridges`, which travel as their own arguments.
#[derive(Debug, Clone, PartialEq, Default, Serialize, uniffi::Record)]
pub struct EngineConfig {
    pub data_dir: String,
    pub platform: String,
    #[uniffi(default = None)]
    pub no_backup_dir: Option<String>,
    #[uniffi(default = None)]
    pub cache_dir: Option<String>,
    #[uniffi(default = None)]
    pub environment: Option<String>,
    #[uniffi(default = None)]
    pub storage_backend: Option<String>,
    #[uniffi(default = None)]
    pub telegram_api_id: Option<String>,
    #[uniffi(default = None)]
    pub telegram_api_hash: Option<String>,
    #[uniffi(default = None)]
    pub relay_url: Option<String>,
    #[uniffi(default = None)]
    pub site_url: Option<String>,
    #[uniffi(default = None)]
    pub app_version: Option<String>,
    #[uniffi(default = None)]
    pub device_name_default: Option<String>,
    #[uniffi(default = None)]
    pub fake_telegram_dir: Option<String>,
    #[uniffi(default = None)]
    pub fake_telegram_url: Option<String>,
    /// Debug-only overrides, restricted to [`ALLOWED_OVERRIDES`].
    #[uniffi(default)]
    pub settings: HashMap<String, String>,
    /// Serve `/openapi.json`; `None` = only outside production.
    #[uniffi(default = None)]
    pub openapi: Option<bool>,
}

/// `configure` result: `{platform, environment, storage_backend, bridges}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct ConfiguredSummary {
    pub platform: String,
    pub environment: String,
    pub storage_backend: String,
    pub bridges: Vec<String>,
}

/// `migrate` result: `{from, to, ran, ms}`.
#[derive(Debug, Clone, PartialEq, Serialize, uniffi::Record)]
pub struct MigrationReport {
    pub from_revision: Option<String>,
    pub to_revision: String,
    pub ran: bool,
    pub ms: f64,
}

/// Worker modes: `full` = job loop, Inbox and sync loops (app visible); `drain` = jobs only inside
/// [`run_worker_until`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum WorkerMode {
    Full,
    Drain,
}

impl WorkerMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Drain => "drain",
        }
    }
}

impl std::str::FromStr for WorkerMode {
    type Err = EngineError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "full" => Ok(Self::Full),
            "drain" => Ok(Self::Drain),
            _ => Err(EngineError::config("mode must be 'full' or 'drain'")),
        }
    }
}

/// `start_worker` result: `{worker, started}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct WorkerStartReport {
    pub worker: String,
    pub started: bool,
}

/// `run_worker_until` result: `{ran, remaining, next_eligible_at, stopped_reason, waiting}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct WorkerRunReport {
    pub ran: i64,
    pub remaining: Option<i64>,
    /// Epoch milliseconds, or `None`.
    pub next_eligible_at: Option<i64>,
    /// `idle`, `deadline`, `conditions` or `error`.
    pub stopped_reason: String,
    pub waiting: HashMap<String, i64>,
}

impl WorkerRunReport {
    fn error() -> Self {
        Self {
            ran: 0,
            remaining: None,
            next_eligible_at: None,
            stopped_reason: "error".to_owned(),
            waiting: HashMap::new(),
        }
    }

    /// From `RunResult.as_dict()`.
    fn from_dict(dict: &Map<String, Value>) -> Self {
        let waiting = dict
            .get("waiting")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_i64()?)))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            ran: dict.get("ran").and_then(Value::as_i64).unwrap_or(0),
            remaining: dict.get("remaining").and_then(Value::as_i64),
            next_eligible_at: dict.get("next_eligible_at").and_then(Value::as_i64),
            stopped_reason: dict
                .get("stopped_reason")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_owned(),
            waiting,
        }
    }
}

/// `stop` result: `{api_stopped, worker_stopped}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct StopReport {
    pub api_stopped: bool,
    pub worker_stopped: bool,
}

/// `status` result: `{api_port, worker, telegram, last_error}`; never contains secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct EngineStatus {
    pub api_port: Option<i32>,
    /// `full`, `drain` or `stopped`.
    pub worker: String,
    /// `signed_out`, `connected` or `disconnected`.
    pub telegram: String,
    pub last_error: Option<String>,
}

// state ----------------------------------------------------------------------------------------------------

struct ApiServer {
    port: u16,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
    generation: u64,
}

impl ApiServer {
    fn alive(&self) -> bool {
        !self.task.is_finished()
    }
}

struct WorkerSlot {
    runtime: Arc<WorkerRuntime>,
    stop: CancellationToken,
    task: JoinHandle<()>,
    mode: WorkerMode,
    generation: u64,
}

impl WorkerSlot {
    fn alive(&self) -> bool {
        !self.task.is_finished()
    }
}

#[derive(Default)]
struct Engine {
    fingerprint: Option<String>,
    settings: Option<Arc<Settings>>,
    host: Option<Arc<AndroidHost>>,
    bridge_keys: Vec<String>,
    openapi: bool,
    api: Option<ApiServer>,
    api_credentials: Option<String>,
    api_secrets: Vec<String>,
    worker: Option<WorkerSlot>,
    stopping: bool,
    last_error: Option<String>,
    events: Option<mpsc::Sender<(String, String)>>,
    warm_up_report: Option<String>,
    generation: u64,
}

impl Engine {
    fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    fn api_alive(&self) -> bool {
        self.api.as_ref().is_some_and(ApiServer::alive)
    }

    fn worker_alive(&self) -> bool {
        self.worker.as_ref().is_some_and(WorkerSlot::alive)
    }

    fn require_settings(&self) -> Result<Arc<Settings>, EngineError> {
        self.settings
            .clone()
            .ok_or_else(|| EngineError::state("configure() must be called first"))
    }
}

static ENGINE: Lazy<Mutex<Engine>> = Lazy::new(|| Mutex::new(Engine::default()));
static RUNTIME: OnceCell<Runtime> = OnceCell::new();

fn runtime() -> Result<&'static Runtime, EngineError> {
    RUNTIME.get_or_try_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(RUNTIME_WORKER_THREADS)
            .thread_name("bento-engine")
            .enable_all()
            .build()
            .map_err(|_| EngineError::runtime("The engine runtime could not start"))
    })
}

fn record_error(component: &str, kind: &str) {
    ENGINE.lock().last_error = Some(format!("{component}:{kind}"));
}

/// `compare_digest` for the hex digests kept here (constant time for equal lengths).
fn compare_digest(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    left.len() == right.len() && left.iter().zip(right).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn epoch_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0)
}

// warm-up --------------------------------------------------------------------------------------------------

/// Prepare the engine before `configure` (Kotlin calls it right after loading the library).
///
/// Idempotent; a failing stage is reported (-1) instead of raised, so warm-up never crashes the app. Returns JSON
/// `{stages_ms, engine, version, real_engine}` for the startup trace. The
/// engine compiles the redaction patterns and starts the tokio runtime.
#[uniffi::export]
pub fn warm_up() -> String {
    redaction::install_early(); // before any warm-up warning can reach stderr (logcat)
    let mut engine = ENGINE.lock();
    if let Some(report) = &engine.warm_up_report {
        return report.clone();
    }
    let mut stages = Map::new();
    let started = Instant::now();
    redaction::warm_patterns();
    stages.insert("redaction".to_owned(), Value::from(elapsed_ms(started)));
    let started = Instant::now();
    let value = match runtime() {
        Ok(_) => Value::from(elapsed_ms(started)),
        Err(_) => {
            tracing::warn!(target: LOG_TARGET, "Warm-up stage runtime failed");
            Value::from(-1.0)
        }
    };
    stages.insert("runtime".to_owned(), value);
    let report = serde_json::json!({
        "stages_ms": stages,
        "engine": "rust",
        "version": bento_domain::APP_VERSION,
        "real_engine": true,
    })
    .to_string();
    engine.warm_up_report = Some(report.clone());
    report
}

fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

// configure ------------------------------------------------------------------------------------------------

/// Build `Settings` from `config` (no environment, no `.env`), hold secrets in memory, install the bridges.
///
/// Idempotent for an identical configuration (same values, same key and the same set of bridges); a different one
/// fails with `Config` (stop the engine and restart the process to change it). The API token is not part of the
/// configuration: [`start_api`] receives a fresh one on every start. `wrapping_key` is the raw 32-byte device
/// wrapping key (Kotlin `ByteArray`).
#[uniffi::export]
pub fn configure(
    config: EngineConfig,
    wrapping_key: Vec<u8>,
    bridges: HostBridges,
) -> Result<ConfiguredSummary, EngineError> {
    let missing: Vec<&str> = [("data_dir", &config.data_dir), ("platform", &config.platform)]
        .into_iter()
        .filter(|(_, value)| value.trim().is_empty())
        .map(|(key, _)| key)
        .chain(wrapping_key.is_empty().then_some("wrapping_key"))
        .collect();
    if !missing.is_empty() {
        return Err(EngineError::config(format!("Missing config keys: {missing:?}")));
    }
    if !matches!(config.platform.as_str(), "android" | "ios") {
        return Err(EngineError::config("platform must be 'android' or 'ios'"));
    }
    let wrapping_key = checked_wrapping_key(wrapping_key)?;
    let fingerprint = fingerprint(&config, &wrapping_key, &bridges);

    let mut engine = ENGINE.lock();
    if let Some(active) = &engine.fingerprint {
        if compare_digest(active, &fingerprint) {
            return configured_summary(&engine);
        }
        return Err(EngineError::config(
            "The engine is already configured differently; restart the process to change it",
        ));
    }

    let environ = settings_environ(&config)?;
    let data_dir = expand_user(&config.data_dir);
    create_private_dir(&data_dir).map_err(|_| EngineError::config("Invalid settings: data_dir"))?;
    let base = Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        ..Settings::default()
    };
    // No process environment: everything comes from the host.
    let environ: HashMap<String, String> = environ.into_iter().collect();
    let settings = load_effective_settings_with(Some(base), Some(&environ), None, &HashMap::new())
        .map_err(|error| EngineError::config(format!("Invalid settings: {}", settings_error_kind(&error))))?;
    let settings = Arc::new(settings);

    let host = Arc::new(AndroidHost::from_bridges(bridges.to_android_bridges()));

    if let Some(cache_dir) = config.cache_dir.as_deref().filter(|value| !value.is_empty()) {
        // Android has no /tmp; every temporary file (uploads, staging) goes under the app cache.
        let temporary = Path::new(cache_dir).join("tmp");
        std::fs::create_dir_all(&temporary).map_err(|_| EngineError::config("Invalid settings: cache_dir"))?;
        if tempfile::env::override_temp_dir(&temporary).is_err() {
            tracing::debug!(target: LOG_TARGET, "Temporary directory already set for this process");
        }
        // `std::env::temp_dir()` (album staging of Telegram uploads, among others) reads TMPDIR; Android's default
        // `/data/local/tmp` is not writable by apps.
        set_process_env("TMPDIR", temporary.as_os_str());
    }
    for name in PROCESS_ENV_OVERRIDES {
        if let Some(value) = config.settings.get(name).filter(|value| !value.is_empty()) {
            set_process_env(name, OsStr::new(value));
        }
    }
    let encoded_key = b64url_encode(&wrapping_key);
    if let Some(no_backup_dir) = config.no_backup_dir.as_deref().filter(|value| !value.is_empty()) {
        redaction::install(
            &Path::new(no_backup_dir).join("logs"),
            settings.environment.as_str() != "production",
            std::slice::from_ref(&encoded_key),
        )
        .map_err(|_| EngineError::config("Invalid settings: no_backup_dir"))?;
    } else {
        redaction::register([encoded_key.as_str()]);
    }

    process_secrets::put(WRAPPING_KEY_ENV, &encoded_key);
    services::reset_services();
    install_settings(Some((*settings).clone()));
    services::install_android_host(Some(Arc::clone(&host)));
    engine.openapi = config.openapi.unwrap_or(settings.environment.as_str() != "production");
    engine.settings = Some(settings);
    engine.host = Some(host);
    engine.bridge_keys = bridges.present().into_iter().map(str::to_owned).collect();
    engine.fingerprint = Some(fingerprint);
    engine.stopping = false;
    configured_summary(&engine)
}

/// Process environment variables `configure` changed, with the value each had before (restored by
/// [`reset_for_tests`]).
static PROCESS_ENV: Lazy<Mutex<Vec<(String, Option<OsString>)>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// Set a (non-secret) process environment variable for the parts of the backend that read it directly.
fn set_process_env(name: &str, value: &OsStr) {
    if std::env::var_os(name).as_deref() == Some(value) {
        return;
    }
    let mut changed = PROCESS_ENV.lock();
    if !changed.iter().any(|(known, _)| known == name) {
        changed.push((name.to_owned(), std::env::var_os(name)));
    }
    // SAFETY: called from `configure`, before the API or the worker start; the engine reads these variables only
    // through `std::env`, which serializes access.
    unsafe { std::env::set_var(name, value) };
}

fn restore_process_env() {
    let changed: Vec<(String, Option<OsString>)> = PROCESS_ENV.lock().drain(..).collect();
    for (name, previous) in changed {
        // SAFETY: tests only, under the engine test lock (see `set_process_env`).
        unsafe {
            match previous {
                Some(value) => std::env::set_var(&name, value),
                None => std::env::remove_var(&name),
            }
        }
    }
}

/// The error class name, never its message (which may echo values).
fn settings_error_kind(error: &SettingsError) -> &'static str {
    match error {
        SettingsError::Validation { .. } => "ValidationError",
        SettingsError::Invalid(_) => "ValueError",
        SettingsError::UnknownSetting(_) => "UnknownSetting",
    }
}

/// Environment-style aliases for `load_effective_settings`: fixed by the host, so locked (headless rules).
pub fn settings_environ(config: &EngineConfig) -> Result<BTreeMap<String, String>, EngineError> {
    let environment = config
        .environment
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "production".into());
    let storage_backend = config
        .storage_backend
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "telegram".into());
    let mut values: Vec<(&str, Option<String>)> = vec![
        ("BENTO_PLATFORM", Some(config.platform.clone())),
        ("BENTO_RUNTIME_MODE", Some("headless".into())),
        ("HOST", Some("127.0.0.1".into())),
        ("DATA_DIR", Some(config.data_dir.clone())),
        ("ENVIRONMENT", Some(environment)),
        ("STORAGE_BACKEND", Some(storage_backend)),
        ("BENTO_TELEGRAM_API_ID", config.telegram_api_id.clone()),
        ("BENTO_TELEGRAM_API_HASH", config.telegram_api_hash.clone()),
        ("BENTO_RELAY_URL", config.relay_url.clone()),
        ("BENTO_PUBLIC_SITE_URL", config.site_url.clone()),
        ("APP_VERSION", config.app_version.clone()),
        ("BENTO_DEVICE_NAME", config.device_name_default.clone()),
        ("BENTO_FAKE_TELEGRAM_DIR", config.fake_telegram_dir.clone()),
        ("BENTO_FAKE_TELEGRAM_URL", config.fake_telegram_url.clone()),
    ];
    let mut overrides: Vec<(&String, &String)> = config.settings.iter().collect();
    overrides.sort();
    for (key, value) in overrides {
        if !ALLOWED_OVERRIDES.contains(&key.as_str()) {
            return Err(EngineError::config(format!("Setting {key} cannot be overridden")));
        }
        values.retain(|(name, _)| *name != key.as_str());
        let name = ALLOWED_OVERRIDES
            .iter()
            .find(|allowed| **allowed == key.as_str())
            .copied()
            .unwrap_or_default();
        values.push((name, Some(value.clone())));
    }
    let environ: BTreeMap<String, String> = values
        .into_iter()
        .filter_map(|(key, value)| {
            value
                .filter(|value| !value.is_empty())
                .map(|value| (key.to_owned(), value))
        })
        .collect();
    let production = environ.get("ENVIRONMENT").map(String::as_str) == Some("production");
    if production
        && (environ.get("STORAGE_BACKEND").map(String::as_str) == Some("fake")
            || environ.contains_key("BENTO_FAKE_TELEGRAM_URL"))
    {
        return Err(EngineError::config(
            "The fake Telegram backend cannot be used in production",
        ));
    }
    if production && environ.contains_key(SPACES_OVERRIDE) {
        return Err(EngineError::config("Shared spaces cannot be overridden in production"));
    }
    Ok(environ)
}

/// The device wrapping key: exactly 32 bytes.
pub fn checked_wrapping_key(value: Vec<u8>) -> Result<Vec<u8>, EngineError> {
    if value.len() != WRAPPING_KEY_BYTES {
        return Err(EngineError::config(
            "wrapping_key must be 32 bytes (or their base64url)",
        ));
    }
    Ok(value)
}

/// The device wrapping key given as base64url text (both forms are accepted).
pub fn wrapping_key_from_text(value: &str) -> Result<Vec<u8>, EngineError> {
    // Never echo key material: every failure has the same message.
    let key = b64url_decode(value.trim())
        .map_err(|_| EngineError::config("wrapping_key must be 32 bytes (or their base64url)"))?;
    checked_wrapping_key(key)
}

fn fingerprint(config: &EngineConfig, wrapping_key: &[u8], bridges: &HostBridges) -> String {
    // serde_json maps are sorted, like `json.dumps(..., sort_keys=True)`.
    let plain = serde_json::to_value(config).unwrap_or(Value::Null);
    let mut digest = Sha256::new();
    digest.update(plain.to_string().as_bytes());
    digest.update(Sha256::digest(wrapping_key));
    // Which bridges are present, not their identities: uniffi hands Rust a new handle every time Kotlin passes the
    // same bridge object, so identities would make every repeated `configure` look like a different configuration.
    digest.update(serde_json::to_string(&bridges.present()).unwrap_or_default().as_bytes());
    hex(&digest.finalize())
}

fn configured_summary(engine: &Engine) -> Result<ConfiguredSummary, EngineError> {
    let settings = engine.require_settings()?;
    let mut bridges = engine.bridge_keys.clone();
    bridges.sort();
    Ok(ConfiguredSummary {
        platform: settings.platform.as_str().to_owned(),
        environment: settings.environment.as_str().to_owned(),
        storage_backend: settings.storage_backend.as_str().to_owned(),
        bridges,
    })
}

fn expand_user(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(rest.trim_start_matches('/')))
            .unwrap_or_else(|| PathBuf::from(path)),
        _ => PathBuf::from(path),
    }
}

// migrate --------------------------------------------------------------------------------------------------

/// Upgrade the catalog to head: `{from, to, ran, ms}`; a fast no-op when already at head.
#[uniffi::export]
pub fn migrate() -> Result<MigrationReport, EngineError> {
    let settings = ENGINE.lock().require_settings()?;
    let result = run_migrations(&settings)
        .map_err(|error| EngineError::runtime(format!("migration_failed:{}", migration_error_code(&error))))?;
    let dict = result.as_dict();
    Ok(MigrationReport {
        from_revision: dict.get("from").and_then(Value::as_str).map(str::to_owned),
        to_revision: dict.get("to").and_then(Value::as_str).unwrap_or_default().to_owned(),
        ran: dict.get("ran").and_then(Value::as_bool).unwrap_or(false),
        ms: dict.get("ms").and_then(Value::as_f64).unwrap_or(0.0),
    })
}

/// A stable, secret-free code for a failed upgrade.
fn migration_error_code(error: &MigrationLayoutError) -> &'static str {
    match error {
        MigrationLayoutError::Stopped { .. } => "stopped",
        MigrationLayoutError::Database(_) => "database",
        MigrationLayoutError::Sqlite(_) => "sqlite",
        MigrationLayoutError::Io(_) => "io",
    }
}

/// The error code of a worker failure: the `DomainError` code when there is one, else `internal`.
fn worker_error_code(error: &anyhow::Error) -> String {
    error
        .downcast_ref::<DomainError>()
        .map(|error| error.code.clone())
        .unwrap_or_else(|| "internal".to_owned())
}

// API ------------------------------------------------------------------------------------------------------

/// Serve the HTTP API on an ephemeral `127.0.0.1` port; returns it once accepting.
///
/// Every start takes fresh credentials (SEC-01, `architecture/android-runtime.md` §2.1): `api_token` is the bearer
/// token this server instance accepts, and `server_key` signs `X-Bento-Proof` so the client can tell this server from
/// another app that binds a port Bento freed. Calling it again with the same credentials while the API runs returns
/// the same port; different credentials replace the running server (a new port).
#[uniffi::export]
pub fn start_api(api_token: String, server_key: String) -> Result<i32, EngineError> {
    if api_token.chars().count() < MIN_TOKEN_LENGTH {
        return Err(EngineError::config(format!(
            "api_token must contain at least {MIN_TOKEN_LENGTH} characters"
        )));
    }
    if server_key.chars().count() < MIN_KEY_LENGTH || compare_digest(&server_key, &api_token) {
        return Err(EngineError::config(format!(
            "server_key must be a separate secret of at least {MIN_KEY_LENGTH} characters"
        )));
    }
    let credentials = credentials_digest(&api_token, &server_key);
    {
        let engine = ENGINE.lock();
        engine.require_settings()?;
        if let (Some(api), Some(active)) = (&engine.api, &engine.api_credentials)
            && api.alive()
            && compare_digest(active, &credentials)
        {
            return Ok(i32::from(api.port));
        }
    }
    if ENGINE.lock().api_alive() {
        stop_api(Duration::from_secs_f64(API_STOP_TIMEOUT_SECONDS));
    }
    let runtime = runtime()?;
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let port = {
        let mut engine = ENGINE.lock();
        if engine.api_alive() {
            return Err(EngineError::state("The previous API did not stop"));
        }
        let settings = engine.require_settings()?;
        engine.stopping = false;
        let dead = std::mem::take(&mut engine.api_secrets);
        redaction::unregister(&dead);
        redaction::register([api_token.as_str(), server_key.as_str()]);
        engine.api_secrets = vec![api_token.clone(), server_key.clone()];
        engine.api_credentials = Some(credentials);
        process_secrets::put(API_TOKEN_ENV, &api_token);

        let listener: StdTcpListener =
            bind_loopback_listener("127.0.0.1").map_err(|_| api_start_failed(&mut engine))?;
        let port = listener.local_addr().map_err(|_| api_start_failed(&mut engine))?.port();
        listener
            .set_nonblocking(true)
            .map_err(|_| api_start_failed(&mut engine))?;
        let app = create_app(
            Some(settings),
            CreateAppOptions {
                services: None,
                guard_environ: Some(HashMap::new()),
                desktop: None,
                desktop_router: None,
                openapi: engine.openapi,
            },
        )
        .map_err(|_| api_start_failed(&mut engine))?;
        let app = limit_concurrency(app, API_LIMIT_CONCURRENCY);
        let app = ServerProofMiddleware::new(&server_key, port)
            .map_err(|error| EngineError::config(error.to_string()))?
            .wrap(app);
        let shutdown = CancellationToken::new();
        let generation = engine.next_generation();
        let task = runtime.spawn(serve_api(listener, app, shutdown.clone(), generation, ready_tx));
        engine.api = Some(ApiServer {
            port,
            shutdown,
            task,
            generation,
        });
        port
    };
    match ready_rx.recv_timeout(Duration::from_secs_f64(API_START_TIMEOUT_SECONDS)) {
        Ok(Ok(())) => Ok(i32::from(port)),
        _ => {
            let mut engine = ENGINE.lock();
            if let Some(api) = engine.api.take() {
                api.shutdown.cancel();
                api.task.abort();
            }
            engine.last_error.get_or_insert_with(|| "api_start_failed".to_owned());
            Err(EngineError::state("The API did not start"))
        }
    }
}

fn api_start_failed(engine: &mut Engine) -> EngineError {
    engine.last_error.get_or_insert_with(|| "api_start_failed".to_owned());
    EngineError::state("The API did not start")
}

fn credentials_digest(token: &str, key: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(Sha256::digest(token.as_bytes()));
    digest.update(Sha256::digest(key.as_bytes()));
    hex(&digest.finalize())
}

/// uvicorn's `limit_concurrency`: requests beyond the cap get `503` instead of queueing.
fn limit_concurrency(app: Router, limit: usize) -> Router {
    app.layer(axum::middleware::from_fn_with_state(
        Arc::new(Semaphore::new(limit)),
        concurrency_gate,
    ))
}

async fn concurrency_gate(State(permits): State<Arc<Semaphore>>, request: Request, next: Next) -> Response {
    match permits.try_acquire_owned() {
        Ok(permit) => {
            let response = next.run(request).await;
            drop(permit);
            response
        }
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable").into_response(),
    }
}

async fn serve_api(
    listener: StdTcpListener,
    app: Router,
    shutdown: CancellationToken,
    generation: u64,
    ready: mpsc::Sender<Result<(), String>>,
) {
    let listener = match tokio::net::TcpListener::from_std(listener) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(target: LOG_TARGET, "API server could not listen ({:?})", error.kind());
            record_error("api", "listen");
            let _ = ready.send(Err("listen".to_owned()));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.clone().cancelled_owned())
        .await;
    if let Err(error) = result {
        tracing::error!(target: LOG_TARGET, "API server crashed ({:?})", error.kind());
        record_error("api", "io");
    }
    // The finished task is how `status`/`start_api` see that this server is gone.
    let engine = ENGINE.lock();
    if !engine.stopping
        && engine.api.as_ref().is_some_and(|api| api.generation == generation)
        && !shutdown.is_cancelled()
    {
        tracing::warn!(target: LOG_TARGET, "API server exited unexpectedly");
    }
}

/// Ask the server to exit and wait up to `timeout`; returns whether it stopped in time.
fn stop_api(timeout: Duration) -> bool {
    let api = ENGINE.lock().api.take();
    let Some(mut api) = api else {
        return true;
    };
    api.shutdown.cancel();
    let stopped = wait_task(&mut api.task, timeout);
    if !stopped {
        api.task.abort();
    }
    let mut engine = ENGINE.lock();
    engine.api_credentials = None;
    stopped
}

/// Block the calling (Kotlin) thread until `task` finishes or `timeout` elapses.
fn wait_task(task: &mut JoinHandle<()>, timeout: Duration) -> bool {
    if task.is_finished() {
        return true;
    }
    let Some(runtime) = RUNTIME.get() else {
        return task.is_finished();
    };
    runtime.block_on(async { tokio::time::timeout(timeout, task).await.is_ok() })
}

// worker ---------------------------------------------------------------------------------------------------

/// Start the worker in `mode`. Switching modes restarts the worker at a job boundary.
#[uniffi::export]
pub fn start_worker(mode: WorkerMode) -> Result<WorkerStartReport, EngineError> {
    let current = {
        let engine = ENGINE.lock();
        engine.require_settings()?;
        engine
            .worker
            .as_ref()
            .filter(|worker| worker.alive())
            .map(|worker| worker.mode)
    };
    if let Some(current) = current {
        if current == mode {
            return Ok(WorkerStartReport {
                worker: mode.as_str().to_owned(),
                started: false,
            });
        }
        stop_worker(Duration::from_secs(30));
    }
    let runtime = runtime()?;
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    {
        let mut engine = ENGINE.lock();
        let settings = engine.require_settings()?;
        engine.stopping = false;
        let worker_mode = mode
            .as_str()
            .parse()
            .map_err(|_| EngineError::config("mode must be 'full' or 'drain'"))?;
        let services = Services::shared((*settings).clone())
            .map_err(|error| EngineError::runtime(format!("worker:{}", error.code)))?;
        let worker_runtime = WorkerRuntime::new(services, worker_mode, WorkerRuntimeOptions::default())
            .map_err(|error| EngineError::runtime(format!("worker:{}", error.code)))?;
        let worker_runtime = Arc::new(worker_runtime);
        // Before `worker_main` runs it: a bounded run that starts right away waits for the pipeline's first tick.
        worker_runtime.expect_pipeline();
        let stop = CancellationToken::new();
        let generation = engine.next_generation();
        let notifier = engine.host.as_ref().and_then(|host| host.notifier.clone());
        let task = runtime.spawn(worker_main(
            Arc::clone(&worker_runtime),
            mode == WorkerMode::Full,
            notifier,
            stop.clone(),
            generation,
            ready_tx,
        ));
        engine.worker = Some(WorkerSlot {
            runtime: worker_runtime,
            stop,
            task,
            mode,
            generation,
        });
    }
    let _ = ready_rx.recv_timeout(Duration::from_secs_f64(API_START_TIMEOUT_SECONDS));
    Ok(WorkerStartReport {
        worker: mode.as_str().to_owned(),
        started: true,
    })
}

/// The worker task: restarts a crashed loop with backoff (1, 5, 30 s) until `stop`.
async fn worker_main(
    runtime: Arc<WorkerRuntime>,
    full: bool,
    notifier: Option<Arc<RateLimitedNotifier>>,
    stop: CancellationToken,
    generation: u64,
    ready: mpsc::Sender<()>,
) {
    let mut failures: Vec<Instant> = Vec::new();
    // Ends with this task, also when it is aborted.
    let flush_stop = CancellationToken::new();
    let _flush_guard = flush_stop.clone().drop_guard();
    if let Some(notifier) = notifier {
        tokio::spawn(flush_notifications(
            notifier,
            Duration::from_secs_f64(NOTIFIER_FLUSH_SECONDS),
            flush_stop,
        ));
    }
    let _ = ready.send(());
    loop {
        let loop_runtime = Arc::clone(&runtime);
        let loop_stop = stop.clone();
        // `full` (the app is on screen) also supervises the smart search runtime (the in-process query model); a
        // background drain never loads it.
        let outcome = tokio::spawn(async move {
            let embedding_stop = loop_stop.child_token();
            let embedding = full.then(|| {
                let settings = Arc::clone(&loop_runtime.settings);
                let stop = embedding_stop.clone();
                tokio::spawn(async move { bento_worker::main_module::run_embedding_runtime(&settings, stop).await })
            });
            let result = loop_runtime.run(loop_stop).await;
            embedding_stop.cancel();
            if let Some(task) = embedding {
                let _ = task.await;
            }
            result
        })
        .await;
        let crashed = match outcome {
            Ok(Ok(())) => false,
            Ok(Err(error)) => {
                let code = worker_error_code(&error);
                tracing::error!(target: LOG_TARGET, "Worker loop crashed ({code})");
                record_error("worker", &code);
                true
            }
            Err(join_error) => {
                let kind = if join_error.is_panic() { "panic" } else { "cancelled" };
                tracing::error!(target: LOG_TARGET, "Worker loop crashed ({kind})");
                record_error("worker", kind);
                true
            }
        };
        {
            let engine = ENGINE.lock();
            let current = engine
                .worker
                .as_ref()
                .is_some_and(|worker| worker.generation == generation);
            if engine.stopping || !crashed || !current || stop.is_cancelled() {
                return;
            }
        }
        let now = Instant::now();
        failures.retain(|moment| now.duration_since(*moment).as_secs_f64() < WORKER_FAILURE_WINDOW_SECONDS);
        failures.push(now);
        let step = failures.len().min(WORKER_RESTART_BACKOFF_SECONDS.len()) - 1;
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs_f64(WORKER_RESTART_BACKOFF_SECONDS[step])) => {}
            () = stop.cancelled() => return,
        }
    }
}

/// Deliver the progress the 1 Hz limiter holds back once its window closes, while the worker runs.
///
/// The worker runtime has no access to the
/// rate-limited Android notifier (`NotifierPort` has no `flush`), so the engine runs the flush beside it. Without it
/// the last progress of a burst would stay hidden until the next event of that kind.
async fn flush_notifications(notifier: Arc<RateLimitedNotifier>, interval: Duration, stop: CancellationToken) {
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            () = tokio::time::sleep(interval) => {}
        }
        notifier.flush();
    }
    notifier.flush();
}

/// Run eligible jobs until `deadline_epoch_ms` (wall clock) or none is eligible; blocks the calling thread.
///
/// Returns `{ran, remaining, next_eligible_at, stopped_reason: idle|deadline|conditions|error, waiting}`;
/// `next_eligible_at` is epoch ms or `None`. Starts the worker in `drain` mode when it is not running.
#[uniffi::export]
pub fn run_worker_until(deadline_epoch_ms: i64, kinds: Option<Vec<String>>) -> Result<WorkerRunReport, EngineError> {
    if !ENGINE.lock().worker_alive() {
        start_worker(WorkerMode::Drain)?;
    }
    let worker_runtime = {
        let engine = ENGINE.lock();
        engine
            .worker
            .as_ref()
            .filter(|worker| worker.alive())
            .map(|worker| Arc::clone(&worker.runtime))
    };
    let Some(worker_runtime) = worker_runtime else {
        return Err(EngineError::state("The worker is not running"));
    };
    let runtime = runtime()?;
    let budget = (deadline_epoch_ms as f64 / 1000.0 - epoch_seconds()).max(0.0);
    let mut task = runtime.spawn(async move { worker_runtime.run_until(deadline_epoch_ms, kinds.as_deref()).await });
    let outcome =
        runtime.block_on(async { tokio::time::timeout(Duration::from_secs_f64(budget + 60.0), &mut task).await });
    match outcome {
        Err(_) => {
            task.abort();
            Ok(WorkerRunReport::error())
        }
        Ok(Err(_join_error)) => {
            record_error("worker", "run_until");
            Ok(WorkerRunReport::error())
        }
        Ok(Ok(Err(error))) => Err(EngineError::runtime(format!("worker:{}", worker_error_code(&error)))),
        Ok(Ok(Ok(result))) => match result.as_dict() {
            Value::Object(dict) => Ok(WorkerRunReport::from_dict(&dict)),
            _ => Ok(WorkerRunReport::error()),
        },
    }
}

// stop / events / status -----------------------------------------------------------------------------------

/// Stop the API and the worker (the current job step finishes); Telegram clients close with their tasks.
#[uniffi::export]
pub fn stop(timeout_ms: i64) -> StopReport {
    let timeout = Duration::from_secs_f64((timeout_ms as f64 / 1000.0).max(0.1));
    ENGINE.lock().stopping = true;
    let api_stopped = stop_api(timeout);
    let worker_stopped = stop_worker(timeout);
    // The stopped server's token never authorizes a later one: `start_api` always installs a new token.
    let mut engine = ENGINE.lock();
    engine.api = None;
    engine.api_credentials = None;
    StopReport {
        api_stopped,
        worker_stopped,
    }
}

fn stop_worker(timeout: Duration) -> bool {
    let worker = ENGINE.lock().worker.take();
    let Some(mut worker) = worker else {
        return true;
    };
    worker.stop.cancel();
    let stopped = wait_task(&mut worker.task, timeout);
    if !stopped {
        // A tokio task can be cancelled at its next await point.
        worker.task.abort();
    }
    stopped
}

/// Thread-safe, non-blocking hand-off from Kotlin (`media_changed`, `conditions`, `access_changed`, `low_memory`).
/// Returns `false` for an unknown kind or before `configure`.
#[uniffi::export]
pub fn on_event(kind: String, payload_json: String) -> bool {
    if !EVENT_KINDS.contains(&kind.as_str()) {
        return false;
    }
    let sender = {
        let mut engine = ENGINE.lock();
        if engine.settings.is_none() {
            return false;
        }
        match &engine.events {
            Some(sender) => sender.clone(),
            None => match spawn_event_thread() {
                Some(sender) => {
                    engine.events = Some(sender.clone());
                    sender
                }
                None => return false,
            },
        }
    };
    if sender.send((kind.clone(), payload_json.clone())).is_ok() {
        return true;
    }
    // The event thread died: start a new one once.
    let Some(sender) = spawn_event_thread() else {
        return false;
    };
    ENGINE.lock().events = Some(sender.clone());
    sender.send((kind, payload_json)).is_ok()
}

/// One thread handles events in order.
fn spawn_event_thread() -> Option<mpsc::Sender<(String, String)>> {
    let (sender, receiver) = mpsc::channel::<(String, String)>();
    thread::Builder::new()
        .name("bento-events".to_owned())
        .spawn(move || {
            while let Ok((kind, payload)) = receiver.recv() {
                handle_event(&kind, &payload);
            }
        })
        .ok()?;
    Some(sender)
}

fn handle_event(kind: &str, payload_json: &str) {
    let host = ENGINE.lock().host.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match (kind, host.as_ref()) {
            ("conditions", Some(host)) => {
                if let Some(conditions) = host.conditions.as_ref() {
                    // An empty payload forces a fresh bridge read.
                    conditions.update((!payload_json.is_empty()).then_some(payload_json));
                }
            }
            ("media_changed", Some(host)) => {
                host.watcher.notify(bucket_ids(payload_json).as_ref());
            }
            ("access_changed", Some(host)) => {
                host.watcher.notify(None);
            }
            // Memory is freed eagerly, so there is nothing to collect.
            _ => {}
        }
        wake_worker();
    }));
    if outcome.is_err() {
        tracing::warn!(target: LOG_TARGET, "Engine event {kind} failed");
    }
}

/// `{"bucket_ids": [...]}` → the ids, or `None` (= every bucket) when absent, empty or malformed.
pub fn bucket_ids(payload_json: &str) -> Option<HashSet<String>> {
    if payload_json.is_empty() {
        return None;
    }
    let payload: Value = serde_json::from_str(payload_json).ok()?;
    let ids = payload.as_object()?.get("bucket_ids")?.as_array()?;
    if ids.is_empty() {
        return None;
    }
    Some(
        ids.iter()
            .map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect(),
    )
}

fn wake_worker() {
    let runtime = {
        let engine = ENGINE.lock();
        engine
            .worker
            .as_ref()
            .filter(|worker| worker.alive())
            .map(|worker| Arc::clone(&worker.runtime))
    };
    if let Some(runtime) = runtime {
        runtime.wake();
    }
}

/// `{api_port, worker, telegram, last_error}`; never contains secrets.
#[uniffi::export]
pub fn status() -> EngineStatus {
    let (settings, api_port, worker, last_error) = {
        let engine = ENGINE.lock();
        let api_port = engine
            .api
            .as_ref()
            .filter(|api| api.alive())
            .map(|api| i32::from(api.port));
        let worker = engine
            .worker
            .as_ref()
            .filter(|worker| worker.alive())
            .map(|worker| worker.mode.as_str())
            .unwrap_or("stopped");
        (
            engine.settings.clone(),
            api_port,
            worker.to_owned(),
            engine.last_error.clone(),
        )
    };
    let telegram = telegram_state(settings.as_deref(), &worker).to_owned();
    EngineStatus {
        api_port,
        worker,
        telegram,
        last_error,
    }
}

fn telegram_state(settings: Option<&Settings>, worker: &str) -> &'static str {
    let Some(settings) = settings else {
        return "signed_out";
    };
    if !settings.telegram_configured() {
        return "signed_out";
    }
    // `vault_installed` cannot fail: an unreadable catalog reads as not installed (`signed_out`).
    if !wiring::vault_installed(settings) {
        return "signed_out";
    }
    if worker != "stopped" {
        "connected"
    } else {
        "disconnected"
    }
}

// helpers --------------------------------------------------------------------------------------------------

/// Stop everything and forget the configuration (tests only; a real process configures once).
pub fn reset_for_tests() {
    stop(5_000);
    {
        let mut engine = ENGINE.lock();
        let warm_up_report = engine.warm_up_report.take();
        *engine = Engine {
            warm_up_report,
            ..Engine::default()
        };
    }
    redaction::uninstall();
    restore_process_env();
    services::install_android_host(None);
    install_settings(None);
    services::reset_services();
    process_secrets::clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_proof::server_proof;

    static ENGINE_TEST_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

    fn config() -> EngineConfig {
        EngineConfig {
            data_dir: "/x".into(),
            platform: "android".into(),
            environment: Some("production".into()),
            ..EngineConfig::default()
        }
    }

    #[test]
    fn warm_up_is_idempotent_and_reports_stages() {
        let _guard = crate::redaction::TEST_LOCK.lock();
        let first: Value = serde_json::from_str(&warm_up()).unwrap();
        assert_eq!(first["real_engine"], Value::Bool(true));
        assert_eq!(first["engine"], "rust");
        let stages = first["stages_ms"].as_object().unwrap();
        assert_eq!(
            stages.keys().cloned().collect::<Vec<_>>(),
            vec!["redaction".to_owned(), "runtime".to_owned()]
        );
        assert!(stages.values().all(|value| value.as_f64().unwrap() >= 0.0));
        let second: Value = serde_json::from_str(&warm_up()).unwrap();
        assert_eq!(first, second);
        crate::redaction::uninstall();
    }

    #[test]
    fn sec12_loopback_server_limits_connections() {
        assert!(API_LIMIT_CONCURRENCY > 0 && API_LIMIT_CONCURRENCY <= 128);
        assert!(API_BACKLOG > 0 && API_BACKLOG <= 128);
        assert!(API_TIMEOUT_KEEP_ALIVE_SECONDS > 0 && API_TIMEOUT_KEEP_ALIVE_SECONDS <= 10);
    }

    #[test]
    fn ios_is_a_phone_platform_like_android() {
        let ios = EngineConfig {
            platform: "ios".into(),
            ..config()
        };
        let environ = settings_environ(&ios).expect("ios environ");
        assert_eq!(environ.get("BENTO_PLATFORM").map(String::as_str), Some("ios"));
        assert_eq!(
            settings_environ(&config())
                .expect("android environ")
                .get("BENTO_PLATFORM")
                .map(String::as_str),
            Some("android")
        );
    }

    #[test]
    fn guard_release_engine_refuses_the_fake_backend() {
        let fake = EngineConfig {
            storage_backend: Some("fake".into()),
            ..config()
        };
        assert!(matches!(settings_environ(&fake), Err(EngineError::Config { .. })));
        let fake_url = EngineConfig {
            fake_telegram_url: Some("http://10.0.2.2:8790".into()),
            ..config()
        };
        assert!(matches!(settings_environ(&fake_url), Err(EngineError::Config { .. })));
        let local = EngineConfig {
            environment: Some("local".into()),
            storage_backend: Some("fake".into()),
            ..config()
        };
        assert!(settings_environ(&local).is_ok());
    }

    #[test]
    fn guard_engine_settings_overrides_are_allow_listed() {
        let mut settings = HashMap::new();
        settings.insert("HOST".to_owned(), "0.0.0.0".to_owned());
        let hostile = EngineConfig { settings, ..config() };
        assert!(matches!(settings_environ(&hostile), Err(EngineError::Config { .. })));

        let mut settings = HashMap::new();
        settings.insert("BENTO_TELEGRAM_PART_SIZE_MB".to_owned(), "1".to_owned());
        let allowed = EngineConfig { settings, ..config() };
        let environ = settings_environ(&allowed).unwrap();
        assert_eq!(
            environ.get("BENTO_TELEGRAM_PART_SIZE_MB").map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn guard_shared_spaces_cannot_be_overridden_in_production() {
        let with_spaces = |environment: Option<&str>| EngineConfig {
            environment: environment.map(str::to_owned),
            settings: HashMap::from([("BENTO_SPACES_ENABLED".to_owned(), "false".to_owned())]),
            ..config()
        };
        // Without an environment the engine is a production one.
        for environment in [Some("production"), Some(""), None] {
            assert!(matches!(
                settings_environ(&with_spaces(environment)),
                Err(EngineError::Config { .. })
            ));
        }
        let debug = settings_environ(&with_spaces(Some("debug"))).unwrap();
        assert_eq!(debug["BENTO_SPACES_ENABLED"], "false");
        assert!(
            !settings_environ(&config())
                .unwrap()
                .contains_key("BENTO_SPACES_ENABLED")
        );
    }

    #[test]
    fn settings_environ_locks_the_headless_loopback_rules_and_drops_blanks() {
        let config = EngineConfig {
            relay_url: Some(String::new()),
            app_version: Some("0.2.0".into()),
            ..config()
        };
        let environ = settings_environ(&config).unwrap();
        assert_eq!(environ["BENTO_PLATFORM"], "android");
        assert_eq!(environ["BENTO_RUNTIME_MODE"], "headless");
        assert_eq!(environ["HOST"], "127.0.0.1");
        assert_eq!(environ["STORAGE_BACKEND"], "telegram");
        assert_eq!(environ["APP_VERSION"], "0.2.0");
        assert!(!environ.contains_key("BENTO_RELAY_URL"));
        let defaults = settings_environ(&EngineConfig {
            environment: None,
            ..config
        })
        .unwrap();
        assert_eq!(defaults["ENVIRONMENT"], "production");
    }

    #[test]
    fn wrapping_key_must_be_32_bytes() {
        assert!(checked_wrapping_key(vec![7; 32]).is_ok());
        assert!(matches!(
            checked_wrapping_key(b"too-short".to_vec()),
            Err(EngineError::Config { .. })
        ));
        let error = wrapping_key_from_text("not base64 !!").unwrap_err();
        assert_eq!(error.to_string(), "wrapping_key must be 32 bytes (or their base64url)");
        let text = b64url_encode(&[1u8; 32]);
        assert_eq!(wrapping_key_from_text(&format!("  {text}\n")).unwrap(), vec![1u8; 32]);
    }

    #[test]
    fn fingerprint_depends_on_values_key_and_bridge_presence_not_instances() {
        let bridges = HostBridges::default();
        let base = fingerprint(&config(), &[1; 32], &bridges);
        assert_eq!(base, fingerprint(&config(), &[1; 32], &bridges));
        assert_ne!(base, fingerprint(&config(), &[2; 32], &bridges));
        let other = EngineConfig {
            app_version: Some("x".into()),
            ..config()
        };
        assert_ne!(base, fingerprint(&other, &[1; 32], &bridges));
        assert_eq!(base.len(), 64);
        // uniffi wraps the same Kotlin object in a new handle on every call: only presence counts.
        let first = fake_bridges(
            Arc::new(FakeConditions::new(42)),
            Arc::new(RecordingNotifier::default()),
        );
        let again = fake_bridges(
            Arc::new(FakeConditions::new(42)),
            Arc::new(RecordingNotifier::default()),
        );
        assert_eq!(
            fingerprint(&config(), &[1; 32], &first),
            fingerprint(&config(), &[1; 32], &again)
        );
        let fewer = HostBridges { ocr: None, ..again };
        assert_ne!(
            fingerprint(&config(), &[1; 32], &first),
            fingerprint(&config(), &[1; 32], &fewer)
        );
    }

    #[test]
    fn credentials_digest_is_stable_and_order_sensitive() {
        let a = credentials_digest("token-a", "key-b");
        assert_eq!(a, credentials_digest("token-a", "key-b"));
        assert_ne!(a, credentials_digest("key-b", "token-a"));
        assert!(compare_digest(&a, &a.clone()));
        assert!(!compare_digest(&a, &a[..10]));
    }

    #[test]
    fn bucket_ids_parses_the_media_changed_payload() {
        let ids = bucket_ids(r#"{"bucket_ids": ["1", 2]}"#).unwrap();
        assert_eq!(ids, HashSet::from(["1".to_owned(), "2".to_owned()]));
        assert_eq!(bucket_ids(""), None);
        assert_eq!(bucket_ids("{not json"), None);
        assert_eq!(bucket_ids(r#"{"bucket_ids": []}"#), None);
        assert_eq!(bucket_ids(r#"["1"]"#), None);
    }

    #[test]
    fn worker_mode_round_trips_the_wire_names() {
        assert_eq!("full".parse::<WorkerMode>().unwrap(), WorkerMode::Full);
        assert_eq!("drain".parse::<WorkerMode>().unwrap().as_str(), "drain");
        assert!(matches!("eager".parse::<WorkerMode>(), Err(EngineError::Config { .. })));
    }

    #[test]
    fn run_report_reads_run_result_dicts() {
        let dict = serde_json::json!({
            "ran": 3, "remaining": 2, "next_eligible_at": 1_700_000_000_000_i64,
            "stopped_reason": "deadline", "waiting": {"conditions": 1}
        });
        let report = WorkerRunReport::from_dict(dict.as_object().unwrap());
        assert_eq!(report.ran, 3);
        assert_eq!(report.remaining, Some(2));
        assert_eq!(report.next_eligible_at, Some(1_700_000_000_000));
        assert_eq!(report.stopped_reason, "deadline");
        assert_eq!(report.waiting.get("conditions"), Some(&1));
        assert_eq!(WorkerRunReport::error().stopped_reason, "error");
    }

    #[test]
    fn entrypoints_refuse_to_run_before_configure() {
        let _guard = ENGINE_TEST_LOCK.lock();
        assert!(matches!(migrate(), Err(EngineError::State { .. })));
        assert!(!on_event("conditions".into(), String::new()));
        assert!(!on_event("surprise".into(), String::new()));
        let status = status();
        assert_eq!(status.api_port, None);
        assert_eq!(status.worker, "stopped");
        assert_eq!(status.telegram, "signed_out");
        assert!(matches!(start_worker(WorkerMode::Full), Err(EngineError::State { .. })));
    }

    #[test]
    fn start_api_validates_credentials_before_anything_else() {
        let _guard = ENGINE_TEST_LOCK.lock();
        let token = "t".repeat(43);
        let key = "k".repeat(43);
        assert!(matches!(
            start_api("short".into(), key.clone()),
            Err(EngineError::Config { .. })
        ));
        // The proof key must be a separate secret.
        assert!(matches!(
            start_api(token.clone(), token.clone()),
            Err(EngineError::Config { .. })
        ));
        assert!(matches!(
            start_api(token, "short".into()),
            Err(EngineError::Config { .. })
        ));
    }

    #[test]
    fn configure_rejects_bad_input_without_touching_state() {
        let _guard = ENGINE_TEST_LOCK.lock();
        let linux = EngineConfig {
            platform: "linux".into(),
            ..config()
        };
        assert!(matches!(
            configure(linux, vec![0; 32], HostBridges::default()),
            Err(EngineError::Config { .. })
        ));
        assert!(matches!(
            configure(config(), b"too-short".to_vec(), HostBridges::default()),
            Err(EngineError::Config { .. })
        ));
        let missing = EngineConfig {
            data_dir: String::new(),
            ..config()
        };
        let error = configure(missing, vec![0; 32], HostBridges::default()).unwrap_err();
        assert!(error.to_string().contains("data_dir"));
        let production_fake = EngineConfig {
            storage_backend: Some("fake".into()),
            ..config()
        };
        assert!(matches!(
            configure(production_fake, vec![0; 32], HostBridges::default()),
            Err(EngineError::Config { .. })
        ));
        assert!(ENGINE.lock().settings.is_none());
    }

    // fake host bridges -------------------------------------------------------------------------------------

    fn failed(code: &str) -> HostBridgeError {
        HostBridgeError::Failed {
            code: code.into(),
            reason: "/data/user/0/dev.bento/cache/private.jpg".into(),
        }
    }

    struct FakeMediaTools;
    impl MediaTools for FakeMediaTools {
        fn thumbnail(&self, _: String, _: String, _: i32, _: i32, _: String) -> Result<String, HostBridgeError> {
            Err(failed("unsupported"))
        }
        fn video_frame(&self, _: String, _: String, _: i32, _: i32, _: i64) -> Result<String, HostBridgeError> {
            Err(failed("unsupported"))
        }
        fn pdf_page(&self, _: String, _: String, _: i32, _: i32) -> Result<String, HostBridgeError> {
            Err(failed("unsupported"))
        }
        fn metadata(&self, _: String, _: String) -> Result<String, HostBridgeError> {
            Err(failed("unsupported"))
        }
        fn transcode_video(&self, _: String, _: String, _: String, _: i64) -> Result<String, HostBridgeError> {
            Err(failed("transcode_unsupported"))
        }
    }

    struct FakeOcr;
    impl Ocr for FakeOcr {
        fn available(&self) -> Result<bool, HostBridgeError> {
            Ok(true)
        }
        fn recognize(&self, _: String, _: i32) -> Result<String, HostBridgeError> {
            Ok(r#"{"text":"","language":"und","lines":[]}"#.into())
        }
    }

    struct FakeMediaStore;
    impl MediaStoreSource for FakeMediaStore {
        fn access(&self) -> Result<String, HostBridgeError> {
            Ok(r#"{"full":true,"partial":false,"location":false}"#.into())
        }
        fn buckets(&self) -> Result<String, HostBridgeError> {
            Ok("[]".into())
        }
        fn scan(&self, _: String, _: i64, _: i32) -> Result<String, HostBridgeError> {
            Ok(r#"{"items":[],"next_after":null}"#.into())
        }
        fn changes(&self, _: i64, _: i32) -> Result<String, HostBridgeError> {
            Ok(r#"{"items":[],"max_generation":0}"#.into())
        }
        fn media_changes(&self, _: i64) -> Result<String, HostBridgeError> {
            Ok(r#"{"generation":0,"volume_version":"v1","items":[],"deleted_ids":[]}"#.into())
        }
        fn exists(&self, _: String) -> Result<String, HostBridgeError> {
            Ok("[]".into())
        }
        fn open_fd(&self, _: String, _: bool) -> Result<i32, HostBridgeError> {
            Err(failed("not_found"))
        }
    }

    struct FakeConditions {
        battery: std::sync::atomic::AtomicI64,
    }
    impl FakeConditions {
        fn new(battery: i64) -> Self {
            Self {
                battery: std::sync::atomic::AtomicI64::new(battery),
            }
        }
    }
    fn conditions_json(battery: i64) -> String {
        serde_json::json!({
            "online": true, "metered": false, "unmetered": true, "charging": false, "battery_pct": battery,
            "power_save": false, "data_saver": false, "storage_free_bytes": 1_000_000_000_i64, "thermal": "none"
        })
        .to_string()
    }
    impl DeviceConditions for FakeConditions {
        fn snapshot(&self) -> Result<String, HostBridgeError> {
            Ok(conditions_json(self.battery.load(std::sync::atomic::Ordering::SeqCst)))
        }
        fn time_zone_id(&self) -> Result<String, HostBridgeError> {
            Ok("America/Bogota".into())
        }
    }

    #[derive(Default)]
    struct RecordingNotifier {
        events: Mutex<Vec<(String, String)>>,
    }
    impl Notifier for RecordingNotifier {
        fn emit(&self, event: String, payload_json: String) -> Result<(), HostBridgeError> {
            self.events.lock().push((event, payload_json));
            Ok(())
        }
    }

    struct FakeContentImports;
    impl ContentImports for FakeContentImports {
        fn describe(&self, handle: i64) -> Result<String, HostBridgeError> {
            if handle == 7 {
                Ok(r#"{"display_name":"notes.txt","mime_type":"text/plain","size_bytes":3}"#.into())
            } else {
                Err(failed("not_found"))
            }
        }
        fn adopt(&self, _: i64) -> Result<i32, HostBridgeError> {
            Err(failed("not_found"))
        }
        fn open_document(&self, _: String) -> Result<i32, HostBridgeError> {
            Err(failed("permission_denied"))
        }
    }

    fn fake_bridges(conditions: Arc<FakeConditions>, notifier: Arc<RecordingNotifier>) -> HostBridges {
        HostBridges {
            media_tools: Some(Arc::new(FakeMediaTools)),
            ocr: Some(Arc::new(FakeOcr)),
            media_store: Some(Arc::new(FakeMediaStore)),
            conditions: Some(conditions),
            notifier: Some(notifier),
            content_imports: Some(Arc::new(FakeContentImports)),
        }
    }

    /// Forgets the configuration even when an assertion fails half way.
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            reset_for_tests();
        }
    }

    fn now_ms() -> i64 {
        (epoch_seconds() * 1000.0) as i64
    }

    /// `GET /api/health` over a raw socket; returns the response head (lowercased).
    fn raw_get(port: u16, token: &str, nonce: &str) -> String {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(
            stream,
            "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
             X-Bento-Nonce: {nonce}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        let text = String::from_utf8_lossy(&response).into_owned();
        text.split("\r\n\r\n").next().unwrap_or_default().to_owned()
    }

    #[test]
    fn engine_runs_end_to_end_on_fake_bridges() {
        use bento_ports::backup::MediaLibraryPort;
        use bento_ports::device::{
            ContentImportsPort, DeviceConditionsPort, NotifierEvent, NotifierPort, TimeZonePort,
        };
        use bento_ports::providers::OCRProviderPort;

        let _guard = ENGINE_TEST_LOCK.lock();
        let _redaction = crate::redaction::TEST_LOCK.lock();
        let _reset = Reset;
        let data = tempfile::tempdir().unwrap();
        // The cache dir outlives the test: `tempfile`'s temp-dir override is once per process.
        let cache = tempfile::tempdir().unwrap().keep();
        let conditions = Arc::new(FakeConditions::new(42));
        let notifier = Arc::new(RecordingNotifier::default());
        let mut overrides = HashMap::new();
        overrides.insert("BENTO_FAKE_TELEGRAM_MANUAL_LOGIN".to_owned(), "1".to_owned());
        let engine_config = EngineConfig {
            data_dir: data.path().to_string_lossy().into_owned(),
            platform: "android".into(),
            cache_dir: Some(cache.to_string_lossy().into_owned()),
            environment: Some("local".into()),
            storage_backend: Some("local".into()),
            settings: overrides,
            ..EngineConfig::default()
        };

        let summary = configure(
            engine_config.clone(),
            vec![9; 32],
            fake_bridges(conditions.clone(), notifier.clone()),
        )
        .unwrap();
        assert_eq!(
            summary.bridges,
            vec![
                "conditions",
                "content_imports",
                "media_store",
                "media_tools",
                "notifier",
                "ocr"
            ]
        );
        assert_eq!(summary.platform, "android");
        // Kotlin passes the same bridges again (new uniffi handles): still the same configuration.
        let again = configure(
            engine_config.clone(),
            vec![9; 32],
            fake_bridges(
                Arc::new(FakeConditions::new(42)),
                Arc::new(RecordingNotifier::default()),
            ),
        )
        .unwrap();
        assert_eq!(again, summary);
        // A different configuration is refused.
        let other = EngineConfig {
            app_version: Some("9.9.9".into()),
            ..engine_config.clone()
        };
        assert!(matches!(
            configure(other, vec![9; 32], HostBridges::default()),
            Err(EngineError::Config { .. })
        ));
        // Process environment the backend reads directly.
        #[cfg(unix)]
        assert_eq!(std::env::temp_dir(), cache.join("tmp"));
        assert_eq!(
            std::env::var("BENTO_FAKE_TELEGRAM_MANUAL_LOGIN").ok().as_deref(),
            Some("1")
        );

        // Every bridge reaches its adapter.
        let settings = ENGINE.lock().settings.clone().unwrap();
        assert_eq!(settings.ocr_provider.as_str(), "mlkit");
        assert_eq!(
            services::get_time_zone(&settings).current_zone().as_deref(),
            Some("America/Bogota")
        );
        assert_eq!(services::get_device_conditions(&settings).snapshot().battery_pct, 42);
        assert!(services::get_media_library(&settings).unwrap().access().is_ok());
        let description = services::get_content_imports(&settings).describe(7).unwrap();
        assert_eq!(description.display_name, "notes.txt");
        let unknown = services::get_content_imports(&settings).describe(8).unwrap_err();
        assert!(!format!("{unknown:?} {unknown}").contains("private.jpg"));
        services::get_notifier(&settings).emit(NotifierEvent::new("attention", Map::new()));
        assert_eq!(
            notifier.events.lock().last().map(|(name, _)| name.as_str()),
            Some("attention")
        );
        let ocr_enabled = runtime()
            .unwrap()
            .block_on(async { services::get_ocr_provider(&settings).is_enabled().await })
            .unwrap();
        assert!(ocr_enabled, "ML Kit OCR adapter over the ocr bridge");

        let report = migrate().unwrap();
        assert!(!report.to_revision.is_empty());

        // API: bearer token + server proof on the answer.
        let token = "t0ken-".repeat(8);
        let key = "s3rver-key-".repeat(4);
        let port = start_api(token.clone(), key.clone()).unwrap();
        assert_eq!(start_api(token.clone(), key.clone()).unwrap(), port);
        let nonce = "n0nce-0123456789abcdef";
        let head = raw_get(port as u16, &token, nonce);
        let proof = server_proof(&key, port as u16, nonce).to_lowercase();
        assert!(
            head.to_lowercase().contains(&format!("x-bento-proof: {proof}")),
            "{head}"
        );

        // Worker: a bounded drain run (only the catalog's housekeeping jobs are queued) drains and ends idle.
        let started = start_worker(WorkerMode::Drain).unwrap();
        assert!(started.started);
        let run = run_worker_until(now_ms() + 20_000, None).unwrap();
        assert_eq!(run.stopped_reason, "idle", "{run:?}");
        // Whatever is left is scheduled for later (a slow runner can see a housekeeping retry), never runnable now.
        if run.remaining != Some(0) {
            assert!(run.next_eligible_at.is_some_and(|at| at > now_ms() - 1_000), "{run:?}");
        }
        let current = status();
        assert_eq!(current.worker, "drain");
        assert_eq!(current.api_port, Some(port));
        assert_eq!(current.telegram, "signed_out");
        assert!(current.last_error.is_none());

        // Events: a pushed conditions snapshot reaches the adapter.
        assert!(on_event("conditions".into(), conditions_json(77)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while services::get_device_conditions(&settings).snapshot().battery_pct != 77 {
            assert!(Instant::now() < deadline, "conditions event not applied");
            thread::sleep(Duration::from_millis(20));
        }
        assert!(on_event("media_changed".into(), r#"{"bucket_ids":["1"]}"#.into()));
        assert!(on_event("low_memory".into(), String::new()));

        let stopped = stop(5_000);
        assert!(stopped.api_stopped && stopped.worker_stopped);
        assert_eq!(status().worker, "stopped");
        assert_eq!(status().api_port, None);
        drop(_reset);
        assert_ne!(
            std::env::var("BENTO_FAKE_TELEGRAM_MANUAL_LOGIN").ok().as_deref(),
            Some("1")
        );
    }

    /// `GET path` over a raw socket with optional bearer token and nonce: (status, lowercased head).
    fn raw_request(port: i32, path: &str, token: Option<&str>, nonce: Option<&str>) -> std::io::Result<(u16, String)> {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port as u16))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
        if let Some(token) = token {
            request.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        if let Some(nonce) = nonce {
            request.push_str(&format!("X-Bento-Nonce: {nonce}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes())?;
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        let text = String::from_utf8_lossy(&response).into_owned();
        let head = text.split("\r\n\r\n").next().unwrap_or_default().to_lowercase();
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| std::io::Error::other("no response"))?;
        Ok((status, head))
    }

    fn proof_header(head: &str) -> Option<String> {
        head.lines()
            .find_map(|line| line.strip_prefix("x-bento-proof:").map(|value| value.trim().to_owned()))
    }

    fn secret(tag: &str) -> String {
        format!("{tag}-0123456789abcdef-").repeat(3)
    }

    /// SEC-01: every API start has its own token and server key; a dead server's token never works again.
    #[test]
    fn start_api_rotates_credentials_and_proves_the_server() {
        let _guard = ENGINE_TEST_LOCK.lock();
        let _redaction = crate::redaction::TEST_LOCK.lock();
        let _reset = Reset;
        let data = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap().keep();
        let engine_config = EngineConfig {
            data_dir: data.path().to_string_lossy().into_owned(),
            platform: "android".into(),
            cache_dir: Some(cache.to_string_lossy().into_owned()),
            environment: Some("local".into()),
            storage_backend: Some("local".into()),
            ..EngineConfig::default()
        };
        configure(engine_config, vec![7; 32], HostBridges::default()).unwrap();
        migrate().unwrap();

        let (first_token, first_key) = (secret("first-token"), secret("first-key"));
        let first = start_api(first_token.clone(), first_key.clone()).unwrap();
        assert_eq!(start_api(first_token.clone(), first_key.clone()).unwrap(), first);
        assert_eq!(
            process_secrets::get(API_TOKEN_ENV).as_deref(),
            Some(first_token.as_str())
        );
        let nonce = "n0nce-0123456789abcdef";
        let expected = server_proof(&first_key, first as u16, nonce).to_lowercase();
        let (status, head) = raw_request(first, "/api/health", Some(&first_token), Some(nonce)).unwrap();
        assert_eq!(status, 200);
        assert_eq!(proof_header(&head), Some(expected.clone()));
        // Rejections are signed too (the proof says who answered); no nonce, no proof.
        let (status, head) = raw_request(first, "/api/health", None, Some(nonce)).unwrap();
        assert_eq!(status, 401);
        assert_eq!(proof_header(&head), Some(expected));
        let (status, head) = raw_request(first, "/api/health", Some(&first_token), None).unwrap();
        assert_eq!(status, 200);
        assert_eq!(proof_header(&head), None);
        let state = serde_json::to_string(&super::status()).unwrap();
        assert!(!state.contains(&first_token) && !state.contains(&first_key));
        assert!(!state.contains("token"));

        // New credentials replace the running server.
        let (second_token, second_key) = (secret("second-token"), secret("second-key"));
        let second = start_api(second_token.clone(), second_key).unwrap();
        assert_ne!(second, first);
        assert_eq!(
            raw_request(second, "/api/health", Some(&first_token), None).unwrap().0,
            401
        );
        assert_eq!(
            raw_request(second, "/api/health", Some(&second_token), None).unwrap().0,
            200
        );
        assert!(
            raw_request(first, "/api/health", Some(&first_token), None).is_err(),
            "the replaced server is gone"
        );

        stop(10_000);
        let third_token = secret("third-token");
        let third = start_api(third_token.clone(), secret("third-key")).unwrap();
        assert_eq!(
            raw_request(third, "/api/health", Some(&second_token), None).unwrap().0,
            401
        );
        assert_eq!(
            raw_request(third, "/api/health", Some(&third_token), None).unwrap().0,
            200
        );
        stop(10_000);
    }

    #[test]
    fn held_back_progress_is_flushed_while_the_worker_runs() {
        use bento_adapters::android::notifier::BridgeNotifier;
        use bento_ports::device::{NotifierPort, TransferProgressOptions, transfer_progress};

        let recording = Arc::new(RecordingNotifier::default());
        let bridges = HostBridges {
            notifier: Some(recording.clone()),
            ..HostBridges::default()
        };
        let bridge = bridges.to_android_bridges().notifier.unwrap();
        let now = Arc::new(Mutex::new(0.0_f64));
        let clock = {
            let now = now.clone();
            Arc::new(move || *now.lock())
        };
        let limited = Arc::new(RateLimitedNotifier::with_clock(
            Arc::new(BridgeNotifier::new(bridge)),
            1.0,
            clock,
        ));
        limited.emit(transfer_progress("backup", 1, 10, TransferProgressOptions::default()));
        *now.lock() = 0.5;
        limited.emit(transfer_progress("backup", 2, 10, TransferProgressOptions::default()));
        assert_eq!(
            recording.events.lock().len(),
            1,
            "second progress held back inside the window"
        );
        *now.lock() = 2.0;
        let stop = CancellationToken::new();
        let runtime = runtime().unwrap();
        let task = runtime.spawn(flush_notifications(
            limited.clone(),
            Duration::from_millis(10),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        while recording.events.lock().len() < 2 {
            assert!(Instant::now() < deadline, "held-back progress never flushed");
            thread::sleep(Duration::from_millis(5));
        }
        stop.cancel();
        runtime.block_on(task).unwrap();
        let events = recording.events.lock();
        let last: Value = serde_json::from_str(&events[1].1).unwrap();
        assert_eq!(last["done"], Value::from(2));
    }

    #[test]
    fn runtime_errors_carry_codes_only() {
        let error = anyhow::Error::new(DomainError {
            code: "vault_locked".into(),
            message: "token=abc /data/user/0/private".into(),
            details: Map::new(),
        });
        assert_eq!(worker_error_code(&error), "vault_locked");
        assert_eq!(worker_error_code(&anyhow::anyhow!("/secret/path")), "internal");
    }

    #[test]
    fn errors_never_echo_key_material() {
        let key = "secret-material-0123456789";
        let error = wrapping_key_from_text(key).unwrap_err();
        assert!(!error.to_string().contains(key));
    }
}

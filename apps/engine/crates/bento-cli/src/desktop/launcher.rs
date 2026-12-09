//! `bento-sidecar` (and `bento _sidecar`): the process the desktop host and the CLI daemon run.
//!
//! Same command-line surface as the Python launcher (`api [--ephemeral] [--migrate]`, `worker`, `migrate`,
//! `probe KIND`, `fake-telegram-serve`) so Electron swaps binaries without changes. Rust engine difference: `api`
//! hosts the worker loops as tokio tasks of the same process. Exactly one worker runs per data directory: the
//! in-process worker and a separate `worker` sidecar share an exclusive `worker.lock`, and whichever starts second
//! idles until it is stopped.
//!
//! This module is also the single seam between `bento-cli` and the engine crates (`bento-http`, `bento-worker`,
//! `bento-infrastructure`); `daemon.rs` uses the helpers below.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use bento_adapters::process_secrets;
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::Settings;
use bento_ports::blob_store::BlobStorePort;

use crate::desktop::security::{CLI_TOKEN_ENV, DesktopSecurityConfig, DesktopSecurityMiddleware, TOKEN_ENV};

/// Desktop main reads the API port only from this single stdout line (`BENTO_API_READY {"port":N}`),
/// written once the server accepts connections on the loopback socket it bound itself.
pub const READY_PREFIX: &str = "BENTO_API_READY ";
pub const FAKE_TELEGRAM_READY_PREFIX: &str = "BENTO_FAKE_TELEGRAM_READY ";
pub const DATA_DIR_LAYOUT: &[&str] = crate::profiles::DATA_DIR_LAYOUT;
pub const API_TOKEN_ENV: &str = "BENTO_API_TOKEN";
/// `bento.adapters.security.key_store.WRAPPING_KEY_ENV`.
pub const WRAPPING_KEY_ENV: &str = "BENTO_DEVICE_WRAPPING_KEY";
pub const LOOPBACK_HOSTS: &[&str] = &["127.0.0.1", "::1"];
pub const WORKER_LOCK_FILE: &str = "worker.lock";
const GRACEFUL_STOP: Duration = Duration::from_secs(10);

// Command line ----------------------------------------------------------------------------------

#[derive(Debug, Parser)]
#[command(name = "bento-sidecar", disable_version_flag = true)]
pub struct SidecarArgs {
    #[command(subcommand)]
    pub command: SidecarCommand,
}

#[derive(Debug, Subcommand)]
pub enum SidecarCommand {
    /// run the local Bento API
    Api {
        #[arg(long, hide = true)]
        host: Option<String>,
        /// headless only; the desktop API always binds an OS-assigned port
        #[arg(long)]
        port: Option<i64>,
        /// headless only: bind an OS-assigned loopback port and print BENTO_API_READY {"port":N}
        #[arg(long)]
        ephemeral: bool,
        /// run schema migrations in-process before starting the API (avoids a separate cold start)
        #[arg(long)]
        migrate: bool,
    },
    /// run the Bento background worker
    Worker,
    /// upgrade the local database schema
    Migrate,
    /// run one bounded, secret-free capability probe
    Probe {
        kind: ProbeKind,
        #[arg(long)]
        path: Option<String>,
    },
    /// development only: serve a fake Telegram cloud directory over HTTP
    #[command(name = "fake-telegram-serve")]
    FakeTelegramServe {
        /// fake cloud directory (shared with local processes)
        #[arg(long, required = true)]
        dir: String,
        /// TCP port (0: OS-assigned, printed on stdout)
        #[arg(long, default_value_t = 0)]
        port: i64,
        /// bind address (an emulator reaches the host as 10.0.2.2)
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProbeKind {
    Runtime,
    #[value(name = "writable-directory")]
    WritableDirectory,
    #[value(name = "model-file")]
    ModelFile,
    Ffmpeg,
    Ocr,
    Telegram,
}

impl ProbeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::WritableDirectory => "writable-directory",
            Self::ModelFile => "model-file",
            Self::Ffmpeg => "ffmpeg",
            Self::Ocr => "ocr",
            Self::Telegram => "telegram",
        }
    }
}

/// A launcher failure: Python `raise SystemExit("message")` (stderr, exit 1) or an explicit exit code.
#[derive(Debug)]
pub struct Exit {
    pub code: i32,
    pub message: Option<String>,
}

impl Exit {
    pub fn message(text: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: Some(text.into()),
        }
    }

    pub fn code(code: i32) -> Self {
        Self { code, message: None }
    }
}

/// Entry point. Synchronous on purpose: secrets leave the process environment before any thread exists.
pub fn main(argv: Vec<String>) -> i32 {
    // Before anything else runs: per-launch secrets must not stay where child processes inherit them.
    process_secrets::adopt_environment_secrets([TOKEN_ENV, CLI_TOKEN_ENV, API_TOKEN_ENV, WRAPPING_KEY_ENV], None);
    let mut full = vec!["bento-sidecar".to_string()];
    full.extend(argv);
    let arguments = match SidecarArgs::try_parse_from(full) {
        Ok(arguments) => arguments,
        Err(error) => {
            let _ = error.print();
            return error.exit_code();
        }
    };
    if matches!(arguments.command, SidecarCommand::Api { .. } | SidecarCommand::Worker) {
        init_logging(std::io::stderr);
    }
    let runtime = match build_runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("bento-sidecar: could not start the async runtime: {error}");
            return 1;
        }
    };
    let result = runtime.block_on(run(arguments));
    runtime.shutdown_timeout(Duration::from_secs(5));
    match result {
        Ok(code) => code,
        Err(exit) => {
            if let Some(message) = exit.message {
                eprintln!("{message}");
            }
            exit.code
        }
    }
}

/// Python's worker `logging.basicConfig(level=INFO, format="%(levelname)s %(name)s %(message)s")` on stderr, which
/// the desktop host and the CLI daemon keep in their logs. `RUST_LOG` overrides the level. The engine's messages
/// follow the AGENTS.md rule (no secrets), as the Python ones do.
/// INFO for Bento; the MTProto stack only at WARN (its INFO lines are per-connection noise: salts, reconnects),
/// like the Python sidecar's Telethon loggers.
/// Shared by the sidecar (`api`, `worker`) and `bento daemon run`.
pub const DEFAULT_LOG_FILTER: &str =
    "info,grammers_mtsender=warn,grammers_mtproto=warn,grammers_client=warn,grammers_session=warn";

/// Installs the process-wide `tracing` subscriber (first call wins) writing to `writer`: stderr for the sidecar, the
/// daemon log file for `bento daemon run`.
pub fn init_logging<W>(writer: W)
where
    W: for<'writer> tracing_subscriber::fmt::MakeWriter<'writer> + Send + Sync + 'static,
{
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(DEFAULT_LOG_FILTER));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .without_time()
        .with_target(true)
        .try_init();
}

/// Tokio worker threads for the engine processes (`bento`, `bento-sidecar`). The work is IO-bound and blocking work
/// goes to the blocking pool, so two workers keep the thread count and RSS low on small machines.
pub const DEFAULT_WORKER_THREADS: usize = 2;
/// Overrides [`DEFAULT_WORKER_THREADS`] (tokio's own variable; `Builder::worker_threads` would otherwise ignore it).
pub const WORKER_THREADS_ENV: &str = "TOKIO_WORKER_THREADS";

/// `TOKIO_WORKER_THREADS` when it is a positive integer, else [`DEFAULT_WORKER_THREADS`].
pub fn worker_threads(value: Option<&str>) -> usize {
    value
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|threads| *threads > 0)
        .unwrap_or(DEFAULT_WORKER_THREADS)
}

/// The multi-thread runtime every engine entry point uses.
pub fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    let threads = worker_threads(std::env::var(WORKER_THREADS_ENV).ok().as_deref());
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()
}

pub async fn run(arguments: SidecarArgs) -> Result<i32, Exit> {
    let environ: HashMap<String, String> = std::env::vars().collect();
    let stop = CancellationToken::new();
    if matches!(arguments.command, SidecarCommand::Api { .. } | SidecarCommand::Worker) {
        // Long-running sidecars must not outlive the desktop host (crash, kill, lost session).
        let hook_stop = stop.clone();
        bento_infrastructure::parent_watch::set_graceful_stop_hook(Some(Arc::new(move || hook_stop.cancel())));
        bento_infrastructure::parent_watch::start_parent_watch(&environ);
        crate::daemon::spawn_signal_listener(stop.clone());
    }
    match arguments.command {
        SidecarCommand::Api {
            host,
            port,
            ephemeral,
            migrate,
        } => run_api(host, port, ephemeral, migrate, &environ, stop).await,
        SidecarCommand::Worker => run_worker_sidecar(stop).await,
        SidecarCommand::Migrate => run_migrations_command().await,
        SidecarCommand::Probe { kind, path } => Ok(run_probe(kind, path).await),
        SidecarCommand::FakeTelegramServe { dir, port, host } => {
            run_fake_telegram_serve(&dir, port, &host, &environ).await
        }
    }
}

// Engine seams --------------------------------------------------------------------------------

pub fn load_settings() -> Result<Arc<Settings>, String> {
    bento_infrastructure::settings::get_settings().map_err(|error| error.to_string())
}

/// Settings from an explicit environment (the daemon's), installed as the process settings so every
/// `get_settings()` in the engine sees the same values.
pub fn settings_from_environ(environ: &HashMap<String, String>) -> Result<Arc<Settings>, String> {
    let settings =
        bento_infrastructure::settings::build_settings(environ, &HashMap::new()).map_err(|error| error.to_string())?;
    bento_infrastructure::settings::install_settings(Some(settings.clone()));
    Ok(Arc::new(settings))
}

/// Outcome of `run_migrations` (Python `MigrationResult.ran` / `.ms`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MigrationSummary {
    pub ran: bool,
    pub ms: f64,
}

/// Upgrade the catalog of `settings` to head (blocking).
pub fn migrate(settings: &Settings) -> Result<MigrationSummary, String> {
    let started = Instant::now();
    let result = bento_infrastructure::db::migrate::run_migrations(settings).map_err(|error| error.to_string())?;
    let ms = (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0;
    Ok(MigrationSummary { ran: result.ran, ms })
}

pub fn build_services(settings: &Arc<Settings>) -> Result<Arc<Services>, String> {
    Services::new(settings.as_ref().clone())
        .map(Arc::new)
        .map_err(|error| error.to_string())
}

/// The headless application (request guard from `guard_environ`, which carries the per-run API token).
pub fn build_headless_app(
    settings: Arc<Settings>,
    services: Arc<Services>,
    guard_environ: HashMap<String, String>,
) -> Result<axum::Router, String> {
    let options = bento_http::main_module::CreateAppOptions {
        services: Some(services),
        guard_environ: Some(guard_environ),
        desktop: None,
        desktop_router: Some(crate::desktop::routes::router()),
        openapi: true,
    };
    bento_http::main_module::create_app(Some(settings), options).map_err(|error| error.to_string())
}

/// The desktop application: the renderer origin + token (and optional CLI token) gate every request.
pub fn build_desktop_app(
    settings: Arc<Settings>,
    services: Arc<Services>,
    environ: &HashMap<String, String>,
) -> Result<axum::Router, String> {
    let config = DesktopSecurityConfig::from_environ(environ)?;
    let origin = config.origin.clone();
    let gate: Arc<dyn bento_http::request_guard::RequestGate> = Arc::new(DesktopSecurityMiddleware::new(&config));
    let options = bento_http::main_module::CreateAppOptions {
        services: Some(services),
        guard_environ: None,
        desktop: Some(bento_http::main_module::DesktopIntegration { gate, origin }),
        desktop_router: Some(crate::desktop::routes::router()),
        openapi: true,
    };
    bento_http::main_module::create_app(Some(settings), options).map_err(|error| error.to_string())
}

/// A listening socket on an OS-assigned port of a loopback `host`.
pub fn bind_loopback(host: &str) -> std::io::Result<tokio::net::TcpListener> {
    let listener = bento_infrastructure::loopback::bind_loopback_listener(host)?;
    listener.set_nonblocking(true)?;
    tokio::net::TcpListener::from_std(listener)
}

pub async fn serve_on(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    stop: CancellationToken,
) -> Result<(), String> {
    let graceful_stop = stop.clone();
    let server =
        axum::serve(listener, app).with_graceful_shutdown(async move { graceful_stop.cancelled_owned().await });
    // Graceful shutdown waits for open connections, and the renderer's `/events` stream never ends on its own: give
    // in-flight requests a short grace, then drop the rest so the process exits inside the desktop's stop window.
    tokio::select! {
        result = server => result.map_err(|error| error.to_string()),
        () = async {
            stop.cancelled().await;
            tokio::time::sleep(SERVE_DRAIN_GRACE).await;
        } => Ok(()),
    }
}

/// How long open HTTP connections may drain after a stop before they are dropped.
const SERVE_DRAIN_GRACE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Exclusive lock so one data directory has one worker (in-process or `worker` sidecar).
pub struct WorkerLock {
    _handle: fs::File,
}

impl WorkerLock {
    pub fn try_acquire(data_dir: &Path) -> Option<Self> {
        let _ = fs::create_dir_all(data_dir);
        let handle = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(data_dir.join(WORKER_LOCK_FILE))
            .ok()?;
        handle.try_lock().ok()?;
        Some(Self { _handle: handle })
    }
}

/// The worker loops until `stop`. When another process already runs this data directory's worker, it idles.
pub async fn run_worker_locked(services: Arc<Services>, stop: CancellationToken) -> Result<(), String> {
    let data_dir = services.data_dir.clone();
    let Some(_lock) = WorkerLock::try_acquire(&data_dir) else {
        tracing::info!("worker already running for this data directory; this process does not start another one");
        stop.cancelled().await;
        return Ok(());
    };
    bento_worker::main_module::run_worker(services, stop)
        .await
        .map_err(|error| error.to_string())
}

// Commands ------------------------------------------------------------------------------------

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

async fn run_api(
    host: Option<String>,
    port: Option<i64>,
    ephemeral: bool,
    run_migrate: bool,
    environ: &HashMap<String, String>,
    stop: CancellationToken,
) -> Result<i32, Exit> {
    let settings = load_settings().map_err(Exit::message)?;
    let host = host.unwrap_or_else(|| settings.host.clone());
    let desktop = settings.runtime_mode.as_str() == "desktop";
    if desktop {
        if !LOOPBACK_HOSTS.contains(&host.as_str()) {
            return Err(Exit::message("desktop API must bind to an explicit loopback address"));
        }
        if port.is_some() {
            return Err(Exit::message(
                "desktop API binds an ephemeral port chosen by the operating system",
            ));
        }
    } else if ephemeral {
        if port.is_some() {
            return Err(Exit::message(
                "--ephemeral binds a port chosen by the operating system; do not pass --port",
            ));
        }
        if !LOOPBACK_HOSTS.contains(&host.as_str()) {
            return Err(Exit::message(
                "--ephemeral API must bind to an explicit loopback address",
            ));
        }
    }
    let fixed_port = if desktop || ephemeral {
        None
    } else {
        let port = port.unwrap_or(settings.api_port);
        if !(1..=65535).contains(&port) {
            return Err(Exit::message("API port must be between 1 and 65535"));
        }
        Some(port as u16)
    };
    if run_migrate {
        let for_migration = settings.clone();
        let summary = blocking(move || migrate(&for_migration)).await.map_err(Exit::message)?;
        if desktop || ephemeral {
            note_migrations(summary);
        }
    }
    let for_services = settings.clone();
    let services = blocking(move || build_services(&for_services))
        .await
        .map_err(Exit::message)?;
    let app = if desktop {
        // The desktop gate reads the per-launch tokens from the process-private holder (adopted at start).
        build_desktop_app(settings.clone(), services.clone(), environ)
    } else {
        build_headless_app(settings.clone(), services.clone(), guard_environ(environ))
    }
    .map_err(Exit::message)?;
    let worker_stop = stop.child_token();
    let worker_services = services.clone();
    let worker = tokio::spawn(async move { run_worker_locked(worker_services, worker_stop).await });

    let served = match fixed_port {
        None => {
            // Serve on a socket this process bound itself, so no other process can take the port between
            // allocation and listening; announce the port once the socket listens.
            let listener = bind_loopback(&host).map_err(|error| Exit::message(error.to_string()))?;
            let bound = listener
                .local_addr()
                .map_err(|error| Exit::message(error.to_string()))?
                .port();
            announce_ready(bound, None);
            serve_on(listener, app, stop.clone()).await
        }
        Some(port) => {
            let address = format!("{}:{port}", host.trim_matches(|c| c == '[' || c == ']'));
            let address = if host.contains(':') {
                format!("[{}]:{port}", host.trim_matches(|c| c == '[' || c == ']'))
            } else {
                address
            };
            match tokio::net::TcpListener::bind(&address).await {
                Ok(listener) => serve_on(listener, app, stop.clone()).await,
                Err(error) => Err(error.to_string()),
            }
        }
    };
    stop.cancel();
    if tokio::time::timeout(GRACEFUL_STOP, worker).await.is_err() {
        tracing::warn!("worker did not stop within the grace period");
    }
    match served {
        Ok(()) => Ok(0),
        Err(message) => {
            eprintln!("bento-sidecar: {message}");
            // Same contract as a failed uvicorn startup: a failed server is a failed process.
            Err(Exit::code(3))
        }
    }
}

/// The headless guard configuration: the process environment plus the adopted API token.
fn guard_environ(environ: &HashMap<String, String>) -> HashMap<String, String> {
    let mut guard = environ.clone();
    if let Some(token) = process_secrets::get(API_TOKEN_ENV) {
        guard.insert(API_TOKEN_ENV.into(), token);
    }
    guard
}

/// Note how long migrations took on stderr, which the desktop host keeps in its log: a slow first start then
/// shows whether the time went to migrations or to the API itself.
pub fn note_migrations(summary: MigrationSummary) {
    let outcome = if summary.ran { "applied" } else { "already current" };
    let mut stderr = std::io::stderr();
    let _ = writeln!(
        stderr,
        "bento-sidecar: database migrations {outcome} in {:.0} ms",
        summary.ms
    );
    let _ = stderr.flush();
}

pub fn announce_ready(port: u16, stream: Option<&mut dyn Write>) {
    let line = format!("{READY_PREFIX}{}\n", json!({"port": port}));
    match stream {
        Some(target) => {
            let _ = target.write_all(line.as_bytes());
            let _ = target.flush();
        }
        None => {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(line.as_bytes());
            let _ = stdout.flush();
        }
    }
}

async fn run_worker_sidecar(stop: CancellationToken) -> Result<i32, Exit> {
    let settings = load_settings().map_err(Exit::message)?;
    let services = blocking(move || build_services(&settings))
        .await
        .map_err(Exit::message)?;
    run_worker_locked(services, stop).await.map_err(Exit::message)?;
    Ok(0)
}

async fn run_migrations_command() -> Result<i32, Exit> {
    let settings = load_settings().map_err(Exit::message)?;
    blocking(move || migrate(&settings)).await.map_err(Exit::message)?;
    Ok(0)
}

async fn run_fake_telegram_serve(
    dir: &str,
    port: i64,
    host: &str,
    environ: &HashMap<String, String>,
) -> Result<i32, Exit> {
    if environ.get("ENVIRONMENT").map(String::as_str).unwrap_or("local") == "production" {
        return Err(Exit::message("fake-telegram-serve is not available in production"));
    }
    if !(0..=65535).contains(&port) {
        return Err(Exit::message("port must be between 0 and 65535"));
    }
    let directory = crate::profiles::expand_user(dir);
    let ready = |bound: u16| {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{FAKE_TELEGRAM_READY_PREFIX}{}", json!({"port": bound}));
        let _ = stdout.flush();
    };
    bento_adapters::fake_telegram::remote::serve(&directory, host, port as u16, Some(Box::new(ready)))
        .await
        .map_err(|error| Exit::message(error.to_string()))?;
    Ok(0)
}

// Probes --------------------------------------------------------------------------------------

fn failed(probe: &str, code: &str) -> Value {
    json!({"probe": probe, "status": "failed", "code": code})
}

fn ok(probe: &str) -> Value {
    json!({"probe": probe, "status": "ok"})
}

/// Sorted keys, compact separators (`json.dumps(sort_keys=True, separators=(",", ":"))`).
pub fn probe_line(result: &Value) -> String {
    // serde_json maps are sorted (BTreeMap) without the `preserve_order` feature; keep it explicit anyway.
    match result {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{}:{}", Value::String(key.clone()), map[key]))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => other.to_string(),
    }
}

pub async fn run_probe(kind: ProbeKind, path: Option<String>) -> i32 {
    let result = probe(kind, path).await;
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{}", probe_line(&result));
    let _ = stdout.flush();
    if result.get("status").and_then(Value::as_str) == Some("ok") {
        0
    } else {
        1
    }
}

pub async fn probe(kind: ProbeKind, path: Option<String>) -> Value {
    let settings = match load_settings() {
        Ok(settings) => settings,
        Err(_) => return failed(kind.as_str(), "settings_invalid"),
    };
    match kind {
        ProbeKind::Runtime => json!({"probe": "runtime", "status": "ok", "version": settings.app_version}),
        ProbeKind::WritableDirectory => {
            let target = path
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(&settings.data_dir));
            probe_writable_directory(&target)
        }
        ProbeKind::ModelFile => {
            let configured = path.unwrap_or_else(|| settings.custom_model_path.trim().to_string());
            if configured.is_empty() {
                failed("model-file", "not_readable")
            } else {
                probe_model_file(Path::new(&configured))
            }
        }
        ProbeKind::Ffmpeg => probe_ffmpeg(),
        ProbeKind::Ocr => probe_ocr(Path::new(&settings.data_dir)),
        ProbeKind::Telegram => probe_telegram(&settings).await,
    }
}

pub fn probe_writable_directory(path: &Path) -> Value {
    let resolved = crate::profiles::expand_user(&path.display().to_string());
    let resolved = fs::canonicalize(&resolved).unwrap_or(resolved);
    if resolved.parent().is_none() {
        return failed("writable-directory", "unsafe_path");
    }
    let attempt = || -> std::io::Result<()> {
        crate::profiles::make_private_dir(&resolved)?;
        let probe_file = resolved.join(format!(".bento-write-probe-{}", uuid::Uuid::new_v4().simple()));
        fs::OpenOptions::new().write(true).create_new(true).open(&probe_file)?;
        fs::remove_file(&probe_file)
    };
    match attempt() {
        Ok(()) => ok("writable-directory"),
        Err(_) => failed("writable-directory", "not_writable"),
    }
}

pub fn probe_model_file(path: &Path) -> Value {
    let resolved = crate::profiles::expand_user(&path.display().to_string());
    let available =
        fs::canonicalize(&resolved).map(|p| p.is_file()).unwrap_or(false) && fs::File::open(&resolved).is_ok();
    if available {
        ok("model-file")
    } else {
        failed("model-file", "not_readable")
    }
}

pub fn probe_ffmpeg() -> Value {
    let found = |name: &str| bento_adapters::child_processes::resolve_executable(name, None, None).is_some();
    if found("ffmpeg") && found("ffprobe") {
        ok("ffmpeg")
    } else {
        failed("ffmpeg", "not_available")
    }
}

pub fn probe_ocr(data_dir: &Path) -> Value {
    match bento_adapters::runtime::addon_manager::resolve_ocr_binary(Some(data_dir), None) {
        Some(_) => ok("ocr"),
        None => failed("ocr", "not_available"),
    }
}

pub async fn probe_telegram(settings: &Settings) -> Value {
    if !settings.telegram_configured() {
        return failed("telegram", "not_configured");
    }
    // External failures are intentionally reduced to a fixed, non-sensitive code.
    let connected = match bento_infrastructure::services::get_remote_blob_store(settings) {
        Some(store) => matches!(store.probe().await, Ok(true)),
        None => false,
    };
    if connected {
        ok("telegram")
    } else {
        failed("telegram", "connection_failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_worker_threads_unless_tokio_worker_threads_says_otherwise() {
        assert_eq!(worker_threads(None), 2);
        assert_eq!(worker_threads(Some("4")), 4);
        assert_eq!(worker_threads(Some(" 1 ")), 1);
        for invalid in ["0", "-3", "many", ""] {
            assert_eq!(worker_threads(Some(invalid)), DEFAULT_WORKER_THREADS);
        }
    }

    #[test]
    fn sidecar_surface_matches_the_python_launcher() {
        let parse = |args: &[&str]| {
            let mut full = vec!["bento-sidecar"];
            full.extend(args);
            SidecarArgs::try_parse_from(full)
        };
        assert!(matches!(
            parse(&["api", "--ephemeral", "--migrate"]).unwrap().command,
            SidecarCommand::Api {
                ephemeral: true,
                migrate: true,
                port: None,
                ..
            }
        ));
        assert!(matches!(parse(&["worker"]).unwrap().command, SidecarCommand::Worker));
        assert!(matches!(parse(&["migrate"]).unwrap().command, SidecarCommand::Migrate));
        assert!(matches!(
            parse(&["probe", "writable-directory", "--path", "/tmp"])
                .unwrap()
                .command,
            SidecarCommand::Probe {
                kind: ProbeKind::WritableDirectory,
                ..
            }
        ));
        assert!(parse(&["probe", "bogus"]).is_err());
        assert!(matches!(
            parse(&["fake-telegram-serve", "--dir", "/tmp/x"]).unwrap().command,
            SidecarCommand::FakeTelegramServe { port: 0, .. }
        ));
        assert!(parse(&["fake-telegram-serve"]).is_err());
        assert!(parse(&[]).is_err());
    }

    #[test]
    fn ready_line_is_compact() {
        let mut buffer: Vec<u8> = Vec::new();
        announce_ready(4321, Some(&mut buffer));
        assert_eq!(String::from_utf8(buffer).unwrap(), "BENTO_API_READY {\"port\":4321}\n");
    }

    #[test]
    fn probe_lines_are_sorted_and_compact() {
        assert_eq!(
            probe_line(&json!({"status": "failed", "probe": "ocr", "code": "not_available"})),
            r#"{"code":"not_available","probe":"ocr","status":"failed"}"#
        );
    }

    #[test]
    fn writable_directory_probe() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(probe_writable_directory(&tmp.path().join("new"))["status"], "ok");
        assert_eq!(probe_writable_directory(Path::new("/"))["code"], "unsafe_path");
        let file = tmp.path().join("file");
        fs::write(&file, b"x").unwrap();
        assert_eq!(probe_writable_directory(&file)["code"], "not_writable");
        assert_eq!(probe_model_file(&file)["status"], "ok");
        assert_eq!(probe_model_file(&tmp.path().join("missing"))["code"], "not_readable");
    }

    #[test]
    fn one_worker_per_data_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let first = WorkerLock::try_acquire(tmp.path());
        assert!(first.is_some());
        assert!(WorkerLock::try_acquire(tmp.path()).is_none());
        drop(first);
        assert!(WorkerLock::try_acquire(tmp.path()).is_some());
    }
}

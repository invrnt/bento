//! Profile daemon for headless machines (`architecture/cli-runtime.md` § Daemon).
//!
//! Rust engine: `run` hosts the HTTP API and the worker loops as tokio tasks of ONE process (no sidecar
//! children). It restarts a task that ends unexpectedly with backoff, writes `endpoint.json` + `daemon.pid`,
//! and stops in order on SIGTERM/SIGINT/SIGHUP (Windows: Ctrl-C/Ctrl-Break) or a `stop.request` file.
//! `start` spawns `daemon run` detached and waits for `endpoint.json` plus a healthy `/api/health`. The per-run
//! API token lives only in this process and in `endpoint.json` (0600); it is never logged.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use chrono::{SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use bento_adapters::security::key_passphrase::KEY_PASSPHRASE_ENV;
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::Settings;

use crate::app::cli_version;
use crate::desktop::launcher;
use crate::errors::{CliError, EXIT_CONFLICT, EXIT_UNREACHABLE};
use crate::profiles::{Endpoint, Profile, desktop_user_data, pid_alive, read_json, write_private_json};
use crate::target::{HealthCheck, default_check, health_ok, live_endpoint};

pub const READY_PREFIX: &str = launcher::READY_PREFIX;
pub const API_TOKEN_ENV: &str = "BENTO_API_TOKEN";
pub const STOP_FILE: &str = "stop.request";
pub const BUILD_CONFIG_FILE: &str = "build-config.json";
pub const BUILD_CONFIG_KEYS: &[&str] = &[
    "BENTO_TELEGRAM_API_ID",
    "BENTO_TELEGRAM_API_HASH",
    "BENTO_RELAY_URL",
    "BENTO_PUBLIC_SITE_URL",
];
/// Never inherited by the daemon: per-launch secrets of other processes and CLI targeting.
pub const STRIPPED_ENV: &[&str] = &[
    API_TOKEN_ENV,
    "BENTO_API_URL",
    "BENTO_DESKTOP_API_TOKEN",
    "BENTO_DESKTOP_CLI_TOKEN",
    "BENTO_DEVICE_WRAPPING_KEY",
];
pub const GRACEFUL_STOP_SECONDS: f64 = 10.0;
pub const BACKOFF_START: f64 = 1.0;
pub const BACKOFF_MAX: f64 = 30.0;
pub const STABLE_AFTER_SECONDS: f64 = 60.0;
const SUPERVISE_TICK: Duration = Duration::from_millis(500);

fn details(pairs: Value) -> Map<String, Value> {
    match pairs {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

// Commands ------------------------------------------------------------------------------------

/// This executable (the `bento` binary).
pub fn current_executable() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| fs::canonicalize(&path).ok().or(Some(path)))
        .unwrap_or_else(|| PathBuf::from("bento"))
}

/// How to run this same CLI again.
pub fn cli_argv(args: &[&str]) -> Vec<String> {
    let mut argv = vec![current_executable().display().to_string()];
    argv.extend(args.iter().map(|arg| arg.to_string()));
    argv
}

pub fn service_exec_argv(profile: &Profile) -> Vec<String> {
    cli_argv(&["daemon", "run", "--profile", &profile.name])
}

// Environment ---------------------------------------------------------------------------------

/// Telegram build credentials and service URLs bundled next to the binary.
pub fn build_config(executable: Option<&Path>) -> HashMap<String, String> {
    let executable = executable.map(Path::to_path_buf).unwrap_or_else(current_executable);
    let Some(directory) = executable.parent() else {
        return HashMap::new();
    };
    let Some(Value::Object(data)) = read_json(&directory.join(BUILD_CONFIG_FILE)) else {
        return HashMap::new();
    };
    data.into_iter()
        .filter(|(key, _)| BUILD_CONFIG_KEYS.contains(&key.as_str()))
        .filter_map(|(key, value)| match value {
            Value::String(text) if !text.is_empty() => Some((key, text)),
            _ => None,
        })
        .collect()
}

pub fn daemon_environment(profile: &Profile, base: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = base
        .iter()
        .filter(|(key, _)| !STRIPPED_ENV.contains(&key.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    env.insert("DATA_DIR".into(), profile.data_dir().display().to_string());
    env.insert("BENTO_RUNTIME_MODE".into(), "headless".into());
    env.insert("HOST".into(), "127.0.0.1".into());
    env.entry("STORAGE_BACKEND".into()).or_insert_with(|| "telegram".into());
    for (key, value) in build_config(None) {
        env.entry(key).or_insert(value);
    }
    env
}

pub fn child_environment(base: &HashMap<String, String>) -> HashMap<String, String> {
    base.iter()
        .filter(|(key, _)| !STRIPPED_ENV.contains(&key.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub fn is_desktop_data_dir(data_dir: &Path, environ: &HashMap<String, String>) -> bool {
    if data_dir.join("bootstrap.json").exists() {
        return true;
    }
    if data_dir.file_name().is_some_and(|name| name == "bento-data") {
        if let Some(parent) = data_dir.parent() {
            if parent.join("bento-desktop").join("bootstrap.json").exists() {
                return true;
            }
        }
    }
    let desktop_default = desktop_user_data(environ).join("bento-data");
    match (fs::canonicalize(data_dir), fs::canonicalize(&desktop_default)) {
        (Ok(left), Ok(right)) => left == right,
        _ => data_dir == desktop_default,
    }
}

/// `secrets.token_urlsafe(32)`: 32 random bytes, URL-safe base64 without padding.
pub fn new_token() -> String {
    let bytes: [u8; 32] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

// Profile lock ---------------------------------------------------------------------------------

/// Exclusive, non-blocking lock so a profile has at most one supervisor.
pub struct ProfileLock {
    path: PathBuf,
    handle: Option<fs::File>,
}

impl ProfileLock {
    pub fn new(path: PathBuf) -> Self {
        Self { path, handle: None }
    }

    pub fn acquire(&mut self) -> bool {
        let Ok(handle) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&self.path)
        else {
            return false;
        };
        match handle.try_lock() {
            Ok(()) => {
                self.handle = Some(handle);
                true
            }
            Err(_) => false,
        }
    }

    pub fn release(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.unlock();
        }
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        self.release();
    }
}

// Supervised tasks ------------------------------------------------------------------------------

struct Task {
    name: &'static str,
    handle: Option<JoinHandle<Result<(), String>>>,
    started_at: Instant,
    backoff: f64,
    restart_at: Option<Instant>,
}

impl Task {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            handle: None,
            started_at: Instant::now(),
            backoff: BACKOFF_START,
            restart_at: None,
        }
    }

    fn running(&self) -> bool {
        self.handle.as_ref().is_some_and(|handle| !handle.is_finished())
    }
}

pub struct Supervisor {
    pub profile: Profile,
    pub env: HashMap<String, String>,
    pub ready_timeout: f64,
    token: String,
    log_path: PathBuf,
    shutdown: CancellationToken,
    /// Cancelled to stop only the API task (restart); a child of `shutdown`.
    api_stop: CancellationToken,
    api: Task,
    worker: Task,
    port: Option<u16>,
    settings: Option<Arc<Settings>>,
    services: Option<Arc<Services>>,
}

impl Supervisor {
    pub fn new(profile: &Profile, environ: &HashMap<String, String>, ready_timeout: f64) -> Self {
        let shutdown = CancellationToken::new();
        Self {
            profile: profile.clone(),
            env: daemon_environment(profile, environ),
            ready_timeout,
            token: new_token(),
            log_path: profile.log_file("daemon"),
            api_stop: shutdown.child_token(),
            shutdown,
            api: Task::new("api"),
            worker: Task::new("worker"),
            port: None,
            settings: None,
            services: None,
        }
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    pub fn log(&self, message: &str) {
        let stamp = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        if let Ok(mut handle) = fs::OpenOptions::new().create(true).append(true).open(&self.log_path) {
            let _ = writeln!(handle, "{stamp} {message}");
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port.unwrap_or(0))
    }

    fn start_failed(&self, message: &str, reason: &str) -> CliError {
        self.log(&format!("{message}: {reason}"));
        CliError::new(
            "daemon_start_failed",
            message,
            details(json!({"exit_code": 1, "next": "bento daemon logs"})),
            Some(EXIT_UNREACHABLE),
        )
    }

    /// Settings from the daemon environment, migrations, then the composition root shared by API and worker.
    pub async fn prepare(&mut self) -> Result<(), CliError> {
        let settings = launcher::settings_from_environ(&self.env)
            .map_err(|reason| self.start_failed("The Bento settings are invalid", &reason))?;
        let for_migration = settings.clone();
        let migrated = tokio::task::spawn_blocking(move || launcher::migrate(&for_migration))
            .await
            .unwrap_or_else(|join| Err(join.to_string()));
        migrated.map_err(|reason| self.start_failed("Database migrations failed", &reason))?;
        let for_services = settings.clone();
        let services = tokio::task::spawn_blocking(move || launcher::build_services(&for_services))
            .await
            .unwrap_or_else(|join| Err(join.to_string()))
            .map_err(|reason| self.start_failed("The Bento services could not start", &reason))?;
        self.settings = Some(settings);
        self.services = Some(services);
        Ok(())
    }

    pub async fn start_api(&mut self) -> Result<(), CliError> {
        let (Some(settings), Some(services)) = (self.settings.clone(), self.services.clone()) else {
            return Err(self.start_failed("The Bento API process exited during startup", "not prepared"));
        };
        self.api_stop = self.shutdown.child_token();
        let mut guard_environ = self.env.clone();
        guard_environ.insert(API_TOKEN_ENV.into(), self.token.clone());
        let app = launcher::build_headless_app(settings, services, guard_environ)
            .map_err(|reason| self.start_failed("The Bento API process exited during startup", &reason))?;
        let listener = launcher::bind_loopback("127.0.0.1")
            .map_err(|error| self.start_failed("The Bento API could not bind a loopback port", &error.to_string()))?;
        self.port = listener.local_addr().ok().map(|address| address.port());
        let stop = self.api_stop.clone();
        self.api.handle = Some(tokio::spawn(
            async move { launcher::serve_on(listener, app, stop).await },
        ));
        self.api.started_at = Instant::now();
        self.wait_ready().await
    }

    async fn wait_ready(&mut self) -> Result<(), CliError> {
        let deadline = Instant::now() + Duration::from_secs_f64(self.ready_timeout.max(1.0));
        let url = self.url();
        while Instant::now() < deadline {
            if !self.api.running() {
                let reason = match self.api.handle.take() {
                    Some(handle) => match handle.await {
                        Ok(Err(message)) => message,
                        Ok(Ok(())) => "stopped".to_string(),
                        Err(_) => "panicked".to_string(),
                    },
                    None => "not started".to_string(),
                };
                return Err(self.start_failed("The Bento API process exited during startup", &reason));
            }
            if health_ok(&url, Some(&self.token), 2.0).await {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.api_stop.cancel();
        Err(CliError::new(
            "daemon_start_failed",
            "The Bento API did not become ready in time",
            details(json!({"timeout_seconds": self.ready_timeout, "next": "bento daemon logs"})),
            Some(EXIT_UNREACHABLE),
        ))
    }

    pub fn start_worker(&mut self) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let stop = self.shutdown.child_token();
        self.worker.handle = Some(tokio::spawn(async move {
            launcher::run_worker_locked(services, stop).await
        }));
        self.worker.started_at = Instant::now();
    }

    pub fn write_endpoint(&self) -> std::io::Result<()> {
        let pid = std::process::id();
        write_private_json(
            &self.profile.endpoint_file(),
            &json!({
                "version": 1,
                "kind": "daemon",
                "url": self.url(),
                "token": self.token,
                "pid": pid,
                "app_version": cli_version(),
                "started_at": Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false),
                "profile": self.profile.name,
            }),
        )?;
        fs::write(self.profile.pid_file(), pid.to_string())
    }

    pub fn cleanup_files(&self) {
        for path in [
            self.profile.endpoint_file(),
            self.profile.pid_file(),
            self.profile.root.join(STOP_FILE),
        ] {
            let _ = fs::remove_file(path);
        }
    }

    fn stop_requested(&self) -> bool {
        if self.profile.root.join(STOP_FILE).exists() {
            self.shutdown.cancel();
        }
        self.shutdown.is_cancelled()
    }

    async fn supervise_once(&mut self) {
        let now = Instant::now();
        for is_api in [true, false] {
            let task = if is_api { &mut self.api } else { &mut self.worker };
            if task.running() {
                if now.duration_since(task.started_at).as_secs_f64() > STABLE_AFTER_SECONDS {
                    task.backoff = BACKOFF_START;
                }
                continue;
            }
            if task.restart_at.is_none() {
                let outcome = match task.handle.take() {
                    Some(handle) => match handle.await {
                        Ok(Ok(())) => "ended".to_string(),
                        Ok(Err(message)) => format!("failed: {message}"),
                        Err(_) => "panicked".to_string(),
                    },
                    None => "missing".to_string(),
                };
                let (name, backoff) = (task.name, task.backoff);
                task.restart_at = Some(now + Duration::from_secs_f64(backoff));
                task.backoff = (backoff * 2.0).min(BACKOFF_MAX);
                self.log(&format!("{name} exited ({outcome}); restarting in {backoff:.0}s"));
                continue;
            }
            if task.restart_at.is_some_and(|at| now >= at) {
                task.restart_at = None;
                let name = task.name;
                let result = if is_api {
                    match self.start_api().await {
                        Ok(()) => self.write_endpoint().map_err(|error| error.to_string()),
                        Err(error) => Err(error.code),
                    }
                } else {
                    self.start_worker();
                    Ok(())
                };
                match result {
                    Ok(()) => self.log(&format!("{name} restarted")),
                    Err(code) => self.log(&format!("{name} restart failed: {code}")),
                }
            }
        }
    }

    async fn stop_tasks(&mut self) {
        self.shutdown.cancel();
        let deadline = Duration::from_secs_f64(GRACEFUL_STOP_SECONDS);
        for task in [&mut self.api, &mut self.worker] {
            if let Some(mut handle) = task.handle.take() {
                if tokio::time::timeout(deadline, &mut handle).await.is_err() {
                    handle.abort();
                    let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
                }
            }
        }
    }

    pub async fn run(&mut self) -> Result<i32, CliError> {
        spawn_signal_listener(self.shutdown.clone());
        self.log(&format!(
            "starting profile {} (version {})",
            self.profile.name,
            cli_version()
        ));
        let started: Result<(), CliError> = async {
            self.prepare().await?;
            self.start_api().await?;
            self.start_worker();
            self.write_endpoint().map_err(|error| {
                CliError::new(
                    "daemon_start_failed",
                    "Could not write the endpoint file",
                    details(json!({"reason": error.kind().to_string()})),
                    Some(EXIT_UNREACHABLE),
                )
            })?;
            Ok(())
        }
        .await;
        if started.is_ok() {
            self.log(&format!("ready on {}", self.url()));
            while !self.stop_requested() {
                self.supervise_once().await;
                tokio::select! {
                    _ = self.shutdown.cancelled() => {}
                    _ = tokio::time::sleep(SUPERVISE_TICK) => {}
                }
            }
        }
        self.log("stopping");
        self.stop_tasks().await;
        self.cleanup_files();
        self.log("stopped");
        started.map(|()| 0)
    }
}

/// SIGTERM/SIGINT/SIGHUP (POSIX) or Ctrl-C/Ctrl-Break (Windows) request an orderly stop.
pub fn spawn_signal_listener(stop: CancellationToken) {
    tokio::spawn(async move {
        wait_for_stop_signal().await;
        stop.cancel();
    });
}

#[cfg(unix)]
pub async fn wait_for_stop_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let streams = [SignalKind::terminate(), SignalKind::interrupt(), SignalKind::hangup()].map(signal);
    let mut active = Vec::new();
    for stream in streams.into_iter().flatten() {
        active.push(stream);
    }
    if active.is_empty() {
        std::future::pending::<()>().await;
    }
    let waits = active
        .iter_mut()
        .map(|stream| Box::pin(async move { stream.recv().await }));
    futures::future::select_all(waits).await;
}

#[cfg(windows)]
pub async fn wait_for_stop_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    match tokio::signal::windows::ctrl_break() {
        Ok(mut ctrl_break) => {
            tokio::select! {
                _ = ctrl_c => {}
                _ = ctrl_break.recv() => {}
            }
        }
        Err(_) => {
            let _ = ctrl_c.await;
        }
    }
}

pub async fn run_daemon(
    profile: &Profile,
    environ: &HashMap<String, String>,
    ready_timeout: f64,
) -> Result<i32, CliError> {
    profile.ensure().map_err(|error| {
        CliError::new(
            "daemon_start_failed",
            "The profile folder could not be created",
            details(json!({"profile": profile.name, "reason": error.kind().to_string()})),
            Some(EXIT_UNREACHABLE),
        )
    })?;
    if is_desktop_data_dir(&profile.data_dir(), environ) {
        return Err(CliError::new(
            "daemon_data_dir_conflict",
            "This data directory belongs to the Bento desktop app; a daemon cannot share it",
            details(json!({"profile": profile.name})),
            Some(2),
        ));
    }
    let mut lock = ProfileLock::new(profile.lock_file());
    if !lock.acquire() {
        return Err(CliError::new(
            "daemon_already_running",
            "A Bento daemon is already running for this profile",
            details(json!({"profile": profile.name})),
            Some(EXIT_CONFLICT),
        ));
    }
    let _ = fs::remove_file(profile.root.join(STOP_FILE));
    init_daemon_logging(profile);
    let result = Supervisor::new(profile, environ, ready_timeout).run().await;
    lock.release();
    result
}

/// The engine's `tracing` output goes to the daemon log, next to the supervisor's own lines
/// with the sidecar's filter. Stderr if the file cannot open.
fn init_daemon_logging(profile: &Profile) {
    match fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(profile.log_file("daemon"))
    {
        Ok(file) => launcher::init_logging(std::sync::Mutex::new(file)),
        Err(_) => launcher::init_logging(std::io::stderr),
    }
}

// Control -------------------------------------------------------------------------------------

pub fn daemon_pid(profile: &Profile) -> Option<i64> {
    let text = fs::read_to_string(profile.pid_file()).ok()?;
    text.trim().parse::<i64>().ok().filter(|pid| *pid > 0)
}

fn spawn_detached(profile: &Profile, environ: &HashMap<String, String>) -> std::io::Result<Child> {
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(profile.log_file("daemon"))?;
    let log_err = log.try_clone()?;
    let argv = cli_argv(&["daemon", "run", "--profile", &profile.name]);
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .env_clear()
        .envs(child_environment(environ))
        .current_dir(&profile.root);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group: a Ctrl-C in the calling terminal does not reach the daemon.
        command.process_group(0);
    }
    #[cfg(windows)]
    keep_std_handles_from_children();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command.spawn()
}

/// Windows spawns with handle inheritance on, so the detached daemon would inherit this process's own stdout/stderr
/// (often a pipe a script or agent reads to EOF) and keep it open for its whole life. Children that need a std handle
/// get a fresh inheritable duplicate from `Command`, so clearing the flag on ours only stops the leak.
#[cfg(windows)]
#[allow(unsafe_code)]
fn keep_std_handles_from_children() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain Win32 calls on this process's own std handles; failures (no console, null handle) are ignored.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

pub async fn start_daemon(
    profile: &Profile,
    timeout: f64,
    environ: &HashMap<String, String>,
) -> Result<Endpoint, CliError> {
    start_daemon_with(profile, timeout, environ, default_check()).await
}

pub async fn start_daemon_with(
    profile: &Profile,
    timeout: f64,
    environ: &HashMap<String, String>,
    check: HealthCheck,
) -> Result<Endpoint, CliError> {
    if let Some(existing) = live_endpoint(&profile.endpoint_file(), &check).await {
        return Ok(existing);
    }
    let failed = |reason: String| {
        CliError::new(
            "daemon_start_failed",
            "Bento could not start for this profile",
            details(json!({"profile": profile.name, "reason": reason, "next": "bento daemon logs"})),
            Some(EXIT_UNREACHABLE),
        )
    };
    profile.ensure().map_err(|error| failed(error.kind().to_string()))?;
    // A passphrase-protected device key: asked here, handed to the daemon, which moves it out of its environment.
    let t = crate::i18n::Translator::new(crate::i18n::detect_lang(None, environ, Some(&profile.config_file())));
    let mut environ = environ.clone();
    if let Some(passphrase) = crate::commands::key::passphrase_for_start(&profile.data_dir(), &environ, &t)? {
        environ.insert(KEY_PASSPHRASE_ENV.to_owned(), passphrase.to_string());
    }
    let mut child = spawn_detached(profile, &environ).map_err(|error| failed(error.kind().to_string()))?;
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(1.0));
    let mut exited: Option<i32> = None;
    while Instant::now() < deadline {
        if let Some(endpoint) = live_endpoint(&profile.endpoint_file(), &check).await {
            return Ok(endpoint);
        }
        if exited.is_none() {
            if let Ok(Some(status)) = child.try_wait() {
                let code = status.code().unwrap_or(-1);
                if code != EXIT_CONFLICT {
                    return Err(CliError::new(
                        "daemon_start_failed",
                        "Bento could not start for this profile",
                        details(json!({"profile": profile.name, "exit_code": code, "next": "bento daemon logs"})),
                        Some(EXIT_UNREACHABLE),
                    ));
                }
                // Another `start` won the race; wait for its endpoint instead.
                exited = Some(code);
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(CliError::new(
        "daemon_start_failed",
        "Bento did not become ready in time",
        details(json!({"profile": profile.name, "timeout_seconds": timeout, "next": "bento daemon logs"})),
        Some(EXIT_UNREACHABLE),
    ))
}

fn signal_pid(pid: i64, kill: bool) -> bool {
    let target = sysinfo::Pid::from_u32(pid as u32);
    let Ok(mut system) = sysinfo::System::new() else {
        return false;
    };
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[target]),
        true,
        sysinfo::ProcessRefreshKind::nothing(),
    );
    let Some(process) = system.process(target) else {
        return false;
    };
    if kill {
        return process.kill();
    }
    process
        .kill_with(sysinfo::Signal::Term)
        .unwrap_or_else(|| process.kill())
}

pub async fn stop_daemon(profile: &Profile, timeout: f64) -> bool {
    let cleanup = || {
        for path in [
            profile.endpoint_file(),
            profile.pid_file(),
            profile.root.join(STOP_FILE),
        ] {
            let _ = fs::remove_file(path);
        }
    };
    let pid = daemon_pid(profile);
    if !pid_alive(pid) {
        cleanup();
        return false;
    }
    let pid = pid.unwrap_or_default();
    let _ = fs::write(profile.root.join(STOP_FILE), "stop");
    if cfg!(unix) {
        signal_pid(pid, false);
    }
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.5));
    while Instant::now() < deadline && pid_alive(Some(pid)) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    if pid_alive(Some(pid)) {
        signal_pid(pid, true);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    cleanup();
    true
}

pub async fn daemon_status(profile: &Profile) -> Value {
    daemon_status_with(profile, default_check()).await
}

pub async fn daemon_status_with(profile: &Profile, check: HealthCheck) -> Value {
    let pid = daemon_pid(profile);
    let alive = pid_alive(pid);
    let endpoint = if alive {
        live_endpoint(&profile.endpoint_file(), &check).await
    } else {
        None
    };
    json!({
        "profile": profile.name,
        "running": alive,
        "healthy": endpoint.is_some(),
        "pid": if alive { pid } else { None },
        "url": endpoint.as_ref().map(|e| e.url.clone()),
        "app_version": endpoint.as_ref().and_then(|e| e.app_version.clone()),
        "started_at": endpoint.as_ref().and_then(|e| e.started_at.clone()),
        "data_dir": profile.data_dir().display().to_string(),
        "logs_dir": profile.logs_dir().display().to_string(),
    })
}

// Services ------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceFile {
    /// systemd | launchd
    pub kind: String,
    pub path: PathBuf,
    pub content: String,
    pub commands: Vec<String>,
    pub uninstall_commands: Vec<String>,
}

pub fn service_file(profile: &Profile, environ: &HashMap<String, String>) -> Result<ServiceFile, CliError> {
    let platform = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "freebsd") {
        "freebsd"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "win32"
    } else {
        std::env::consts::OS
    };
    service_file_for(profile, environ, platform, &service_exec_argv(profile))
}

pub fn service_file_for(
    profile: &Profile,
    environ: &HashMap<String, String>,
    platform: &str,
    argv: &[String],
) -> Result<ServiceFile, CliError> {
    let linux = platform.starts_with("linux") || platform.starts_with("freebsd");
    if !linux && platform != "darwin" {
        return Err(CliError::new(
            "service_not_supported",
            "Background services are not supported on this OS; use `bento daemon start`",
            details(json!({"platform": platform})),
            Some(1),
        ));
    }
    let home_override = environ
        .get("BENTO_HOME")
        .map(|v| v.trim().to_string())
        .unwrap_or_default();
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if linux {
        let unit = if profile.name == "default" {
            "bento.service".to_string()
        } else {
            format!("bento@{}.service", profile.name)
        };
        let config_home = environ
            .get("XDG_CONFIG_HOME")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let log = profile.log_file("daemon").display().to_string();
        let mut lines = vec![
            "[Unit]".to_string(),
            format!("Description=Bento private cloud (profile {})", profile.name),
            "After=network-online.target".into(),
            "Wants=network-online.target".into(),
            String::new(),
            "[Service]".into(),
            "Type=simple".into(),
            format!(
                "ExecStart={}",
                argv.iter()
                    .map(|part| systemd_quote(part))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            // The engine runs API and worker in this one process; systemd restarts it if it fails.
            "Restart=on-failure".into(),
            "RestartSec=5".into(),
            "TimeoutStopSec=30".into(),
            "KillMode=mixed".into(),
            format!("StandardOutput=append:{log}"),
            format!("StandardError=append:{log}"),
        ];
        if !home_override.is_empty() {
            lines.push(format!(
                "Environment={}",
                systemd_quote(&format!("BENTO_HOME={home_override}"))
            ));
        }
        lines.extend([
            "".to_string(),
            "[Install]".into(),
            "WantedBy=default.target".into(),
            String::new(),
        ]);
        return Ok(ServiceFile {
            kind: "systemd".into(),
            path: config_home.join("systemd").join("user").join(&unit),
            content: lines.join("\n"),
            commands: vec![
                "systemctl --user daemon-reload".into(),
                format!("systemctl --user enable --now {unit}"),
                "loginctl enable-linger $USER".into(),
            ],
            uninstall_commands: vec![
                format!("systemctl --user disable --now {unit}"),
                "systemctl --user daemon-reload".into(),
            ],
        });
    }
    let label = format!("app.bento.cli.{}", profile.name);
    let path = home.join("Library").join("LaunchAgents").join(format!("{label}.plist"));
    let args_xml = argv
        .iter()
        .map(|part| format!("    <string>{}</string>", xml(part)))
        .collect::<Vec<_>>()
        .join("\n");
    let env_xml = if home_override.is_empty() {
        String::new()
    } else {
        format!(
            "  <key>EnvironmentVariables</key>\n  <dict>\n    <key>BENTO_HOME</key>\n    <string>{}</string>\n  </dict>\n",
            xml(&home_override)
        )
    };
    let log = xml(&profile.log_file("daemon").display().to_string());
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n\
  <key>Label</key>\n  <string>{label}</string>\n\
  <key>ProgramArguments</key>\n  <array>\n{args_xml}\n  </array>\n\
{env_xml}\
  <key>RunAtLoad</key>\n  <true/>\n\
  <key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>\n\
  <key>StandardOutPath</key>\n  <string>{log}</string>\n\
  <key>StandardErrorPath</key>\n  <string>{log}</string>\n\
</dict>\n</plist>\n"
    );
    let quoted = shell_quote(&path.display().to_string());
    Ok(ServiceFile {
        kind: "launchd".into(),
        path,
        content,
        commands: vec![format!("launchctl bootstrap gui/$(id -u) {quoted}")],
        uninstall_commands: vec![format!("launchctl bootout gui/$(id -u)/{label}")],
    })
}

pub fn systemd_quote(value: &str) -> String {
    if !value.is_empty() && value.chars().all(|c| c.is_alphanumeric() || "/._-=:@+,".contains(c)) {
        return value.to_string();
    }
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `shlex.quote`.
pub fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c))
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn daemon_refuses_the_desktop_data_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let desktop = tmp.path().join("desktop");
        let env = env_with(&[("BENTO_DESKTOP_USER_DATA", &desktop.display().to_string())]);
        let data = desktop.join("bento-data");
        fs::create_dir_all(&data).unwrap();
        assert!(is_desktop_data_dir(&data, &env));
        let other = tmp.path().join("other");
        fs::create_dir_all(&other).unwrap();
        assert!(!is_desktop_data_dir(&other, &env));
        fs::write(other.join("bootstrap.json"), "{}").unwrap();
        assert!(is_desktop_data_dir(&other, &env));
    }

    #[tokio::test]
    async fn run_daemon_refuses_desktop_data_dir_with_exit_2() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::load("default", &tmp.path().join("home")).unwrap();
        profile.ensure().unwrap();
        fs::write(profile.data_dir().join("bootstrap.json"), "{}").unwrap();
        let error = run_daemon(&profile, &HashMap::new(), 5.0).await.unwrap_err();
        assert_eq!((error.code.as_str(), error.exit_code), ("daemon_data_dir_conflict", 2));
    }

    #[test]
    fn daemon_environment_is_headless_and_strips_foreign_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::load("work", tmp.path()).unwrap();
        let base = env_with(&[
            ("BENTO_API_TOKEN", "leak"),
            ("BENTO_DESKTOP_API_TOKEN", "leak"),
            ("BENTO_DESKTOP_CLI_TOKEN", "leak"),
            ("BENTO_DEVICE_WRAPPING_KEY", "leak"),
            ("BENTO_API_URL", "http://127.0.0.1:1"),
            ("STORAGE_BACKEND", "fake"),
            ("PATH", "/usr/bin"),
        ]);
        let env = daemon_environment(&profile, &base);
        for key in STRIPPED_ENV {
            assert!(!env.contains_key(*key), "{key}");
        }
        assert_eq!(env["DATA_DIR"], profile.data_dir().display().to_string());
        assert_eq!(env["BENTO_RUNTIME_MODE"], "headless");
        assert_eq!(env["HOST"], "127.0.0.1");
        assert_eq!(env["STORAGE_BACKEND"], "fake");
        assert_eq!(env["PATH"], "/usr/bin");
        let defaulted = daemon_environment(&profile, &HashMap::new());
        assert_eq!(defaulted["STORAGE_BACKEND"], "telegram");
    }

    #[test]
    fn profile_lock_is_exclusive() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("daemon.lock");
        let mut first = ProfileLock::new(path.clone());
        assert!(first.acquire());
        let mut second = ProfileLock::new(path.clone());
        assert!(!second.acquire());
        first.release();
        assert!(second.acquire());
    }

    #[test]
    fn tokens_are_urlsafe_and_long() {
        let token = new_token();
        assert_eq!(token.len(), 43);
        assert!(token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(token, new_token());
    }

    #[test]
    fn systemd_user_unit() {
        let tmp = tempfile::tempdir().unwrap();
        let env = env_with(&[
            ("XDG_CONFIG_HOME", &tmp.path().join("cfg").display().to_string()),
            ("BENTO_HOME", "/srv/bento home"),
        ]);
        let profile = Profile::load("work", tmp.path()).unwrap();
        let argv = vec![
            "/opt/bento/bento".to_string(),
            "daemon".into(),
            "run".into(),
            "--profile".into(),
            "work".into(),
        ];
        let service = service_file_for(&profile, &env, "linux", &argv).unwrap();
        assert_eq!(service.kind, "systemd");
        assert_eq!(
            service.path,
            tmp.path()
                .join("cfg")
                .join("systemd")
                .join("user")
                .join("bento@work.service")
        );
        assert!(
            service
                .content
                .contains("ExecStart=/opt/bento/bento daemon run --profile work")
        );
        assert!(service.content.contains("Restart=on-failure"));
        assert!(service.content.contains("Environment=\"BENTO_HOME=/srv/bento home\""));
        assert!(
            service
                .commands
                .iter()
                .any(|c| c == "systemctl --user enable --now bento@work.service")
        );
        assert_eq!(
            service.uninstall_commands[0],
            "systemctl --user disable --now bento@work.service"
        );
        let default = Profile::load("default", tmp.path()).unwrap();
        let unit = service_file_for(&default, &env, "linux", &argv).unwrap();
        assert!(unit.path.ends_with("bento.service"));
    }

    #[test]
    fn launchd_plist_and_unsupported_platforms() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::load("default", tmp.path()).unwrap();
        let argv = vec!["/Applications/Bento/bento".to_string(), "daemon".into(), "run".into()];
        let plist = service_file_for(&profile, &HashMap::new(), "darwin", &argv).unwrap();
        assert_eq!(plist.kind, "launchd");
        assert!(plist.content.contains("<string>app.bento.cli.default</string>"));
        assert!(plist.commands[0].starts_with("launchctl bootstrap gui/$(id -u) "));
        let error = service_file_for(&profile, &HashMap::new(), "win32", &argv).unwrap_err();
        assert_eq!(error.code, "service_not_supported");
    }

    #[test]
    fn quoting_helpers() {
        assert_eq!(systemd_quote("/usr/bin/bento"), "/usr/bin/bento");
        assert_eq!(systemd_quote("a b"), "\"a b\"");
        assert_eq!(xml("a&<b>\""), "a&amp;&lt;b&gt;&quot;");
        assert_eq!(shell_quote("/a b"), "'/a b'");
        assert_eq!(shell_quote("/ab"), "/ab");
    }

    #[tokio::test]
    async fn status_and_stop_when_not_running() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::load("default", tmp.path()).unwrap();
        profile.ensure().unwrap();
        fs::write(profile.pid_file(), ((1 << 22) + 12345).to_string()).unwrap();
        let status = daemon_status(&profile).await;
        assert_eq!(status["running"], false);
        assert_eq!(status["pid"], Value::Null);
        assert!(!stop_daemon(&profile, 1.0).await);
        assert!(!profile.pid_file().exists());
    }
}

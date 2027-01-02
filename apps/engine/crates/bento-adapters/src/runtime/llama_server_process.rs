//! llama-server as Bento's local embedding runtime (`EmbeddingRuntimePort`).
//!
//! The worker owns one server for the active space:
//! - Linux/macOS: a Unix socket in `<data_dir>/run` (or a short private temp dir when that path is too long);
//!   Windows: `127.0.0.1` on a random free port.
//! - A per-launch API key in a 0600 `--api-key-file`; the key never appears in argv, files Bento writes or logs.
//! - `--embeddings --offline --no-ui -np 1` plus pooling, `-c`/`-ub`/`-b` from the manifest and `-t`/`-tb` threads.
//! - An allowlisted environment (`child_environment()`), no stdin, output discarded: request bodies are never logged.
//! - Crash/restart backoff of 1 s → 60 s over 5 tries; then `LlamaServerError::Start` (the caller's `error(runtime)`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine;
use bento_domain::errors::DomainError;
use bento_domain::smart_search::{EmbeddingSpace, Modality, ModelSpec};
use bento_ports::models::{EmbeddingRuntimePort, EndpointInfo};
use futures::future::BoxFuture;
use serde_json::Map;

use crate::child_processes::{child_environment, resolve_executable};
use crate::runtime::local_http::{request, unix_base_url};

const LOGGER: &str = "bento.embeddings.runtime";

pub const PACKAGED_BINARY_ENV: &str = "BENTO_LLAMA_SERVER_PATH";
pub const BINARY_NAME: &str = "llama-server";
pub const BACKOFF_SECONDS: [f64; 5] = [1.0, 3.0, 8.0, 22.0, 60.0];
pub const STABLE_SECONDS: f64 = 120.0;
pub const STARTUP_TIMEOUT_SECONDS: f64 = 180.0;
/// `sun_path` is 104 bytes on macOS, 108 on Linux.
const MAX_UNIX_SOCKET_PATH: usize = 100;
const LEGACY_ENDPOINT_SUFFIXES: [&str; 3] = ["/v1/embeddings", "/embeddings", "/v1"];

pub const LLAMA_SERVER_UNAVAILABLE: &str = "llama_server_unavailable";
pub const LLAMA_SERVER_START_FAILED: &str = "llama_server_start_failed";

/// Errors of the llama-server process.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LlamaServerError {
    /// `LlamaServerUnavailableError`: nothing to retry, the binary or the weights are missing.
    #[error("{0}")]
    Unavailable(String),
    /// `LlamaServerStartError`: the server did not start, or kept crashing after the restart budget.
    #[error("{0}")]
    Start(String),
    #[error("{0}")]
    InvalidArgument(String),
}

impl From<LlamaServerError> for DomainError {
    fn from(err: LlamaServerError) -> Self {
        let code = match &err {
            LlamaServerError::Unavailable(_) => LLAMA_SERVER_UNAVAILABLE,
            LlamaServerError::Start(_) | LlamaServerError::InvalidArgument(_) => LLAMA_SERVER_START_FAILED,
        };
        DomainError {
            code: code.to_string(),
            message: err.to_string(),
            details: Map::new(),
        }
    }
}

// --------------------------------------------------------------------------------------
// Binary resolution

#[derive(Debug, Clone, Default)]
pub struct ResolveLlamaServerOptions<'a> {
    pub environ: Option<&'a HashMap<String, String>>,
    pub windows: Option<bool>,
    /// The bundled copy's root (`<root>/llama-server/llama-server[.exe]`). `None`: the directory of this
    /// executable (the frozen sidecar); an empty path: no bundled copy.
    pub frozen_root: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
}

/// Where `llama-server` is, first match wins:
///
/// 1. the `llama_server_path` setting (Advanced: an explicit override by the person);
/// 2. `BENTO_LLAMA_SERVER_PATH` (set by the desktop host for its bundled binary);
/// 3. the sidecar's own copy, `<exe dir>/llama-server/llama-server[.exe]`;
/// 4. the on-demand downloaded runtime addon, `<data_dir>/runtimes/llama-server/llama-server[.exe]`;
/// 5. `PATH`.
pub fn resolve_llama_server_binary(
    setting_path: Option<&str>,
    options: ResolveLlamaServerOptions<'_>,
) -> Option<PathBuf> {
    let is_windows = options.windows.unwrap_or(cfg!(windows));
    let env_value = match options.environ {
        Some(map) => map.get(PACKAGED_BINARY_ENV).cloned(),
        None => std::env::var(PACKAGED_BINARY_ENV).ok(),
    };
    let root = match options.frozen_root {
        Some(root) => Some(root),
        None => std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
    };
    let bundled = bundled_binary(root.as_deref(), is_windows);
    let downloaded = downloaded_binary(options.data_dir.as_deref(), is_windows);
    let candidates = [setting_path.map(str::to_string), env_value, bundled, downloaded];
    for candidate in candidates.iter() {
        if let Some(found) = executable(candidate.as_deref()) {
            return Some(found);
        }
    }
    resolve_executable(BINARY_NAME, options.environ, options.windows).map(PathBuf::from)
}

fn bundled_binary(root: Option<&Path>, windows: bool) -> Option<String> {
    let root = root.filter(|r| !r.as_os_str().is_empty())?;
    let name = if windows {
        format!("{BINARY_NAME}.exe")
    } else {
        BINARY_NAME.to_string()
    };
    Some(root.join(BINARY_NAME).join(name).to_string_lossy().into_owned())
}

fn downloaded_binary(data_dir: Option<&Path>, windows: bool) -> Option<String> {
    let data_dir = data_dir.filter(|d| !d.as_os_str().is_empty())?;
    let name = if windows {
        format!("{BINARY_NAME}.exe")
    } else {
        BINARY_NAME.to_string()
    };
    let base = crate::models::filesystem_store::resolve_lenient(&expand_user(data_dir));
    Some(
        base.join("runtimes")
            .join(BINARY_NAME)
            .join(name)
            .to_string_lossy()
            .into_owned(),
    )
}

fn expand_user(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    path.to_path_buf()
}

fn executable(value: Option<&str>) -> Option<PathBuf> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    let path = expand_user(Path::new(value));
    if !path.is_absolute() || !path.is_file() || !is_executable(&path) {
        return None;
    }
    Some(path)
}

pub(crate) fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// `embedding_server_url` → base URL (`http://host:port[/prefix]`), accepting the old `/v1/embeddings` form.
pub fn normalize_server_url(value: Option<&str>) -> Option<String> {
    let mut text = value.unwrap_or("").trim().trim_end_matches('/').to_string();
    if text.is_empty() {
        return None;
    }
    for suffix in LEGACY_ENDPOINT_SUFFIXES {
        if let Some(stripped) = text.strip_suffix(suffix) {
            text = stripped.trim_end_matches('/').to_string();
            break;
        }
    }
    if text.is_empty() { None } else { Some(text) }
}

/// The exact llama-server command line (flags measured at b12777; `--no-ui` replaces `--no-webui`).
#[allow(clippy::too_many_arguments)]
pub fn build_argv(
    binary: &Path,
    spec: &ModelSpec,
    weights: &Path,
    mmproj: Option<&Path>,
    threads: i64,
    host: &str,
    port: Option<u16>,
    key_file: &Path,
    command_prefix: &[String],
) -> Vec<String> {
    let mut argv: Vec<String> = command_prefix.to_vec();
    argv.extend([
        binary.to_string_lossy().into_owned(),
        "-m".to_string(),
        weights.to_string_lossy().into_owned(),
    ]);
    if let Some(mmproj) = mmproj {
        argv.extend(["--mmproj".to_string(), mmproj.to_string_lossy().into_owned()]);
    }
    argv.extend([
        "--embeddings".to_string(),
        "--pooling".to_string(),
        spec.pooling.as_str().to_string(),
        "-c".to_string(),
        spec.context_tokens.to_string(),
        "-ub".to_string(),
        spec.ubatch_tokens.to_string(),
        "-b".to_string(),
        spec.ubatch_tokens.to_string(),
        "-np".to_string(),
        "1".to_string(),
        "-t".to_string(),
        threads.to_string(),
        "-tb".to_string(),
        threads.to_string(),
        "--host".to_string(),
        host.to_string(),
    ]);
    if let Some(port) = port {
        argv.extend(["--port".to_string(), port.to_string()]);
    }
    argv.extend([
        "--api-key-file".to_string(),
        key_file.to_string_lossy().into_owned(),
        "--no-ui".to_string(),
        "--offline".to_string(),
    ]);
    argv
}

// --------------------------------------------------------------------------------------
// The supervised child

pub type BackoffSleep = Arc<dyn Fn(f64) -> BoxFuture<'static, ()> + Send + Sync>;
pub type Monotonic = Arc<dyn Fn() -> f64 + Send + Sync>;
pub type EnsureBinary = Arc<dyn Fn() -> BoxFuture<'static, Option<PathBuf>> + Send + Sync>;

#[derive(Clone)]
pub struct LlamaServerProcessOptions {
    /// `None`: a Unix socket everywhere but Windows.
    pub use_unix_socket: Option<bool>,
    pub command_prefix: Vec<String>,
    pub backoff_seconds: Vec<f64>,
    pub backoff_sleep: BackoffSleep,
    pub startup_timeout_seconds: f64,
    pub poll_interval_seconds: f64,
    pub stop_timeout_seconds: f64,
    pub stable_seconds: f64,
    pub monotonic: Monotonic,
    pub environ: Option<HashMap<String, String>>,
    pub ensure_binary: Option<EnsureBinary>,
}

impl Default for LlamaServerProcessOptions {
    fn default() -> Self {
        let started = Instant::now();
        Self {
            use_unix_socket: None,
            command_prefix: Vec::new(),
            backoff_seconds: BACKOFF_SECONDS.to_vec(),
            backoff_sleep: Arc::new(|seconds: f64| {
                Box::pin(tokio::time::sleep(Duration::from_secs_f64(seconds.max(0.0)))) as BoxFuture<'static, ()>
            }),
            startup_timeout_seconds: STARTUP_TIMEOUT_SECONDS,
            poll_interval_seconds: 0.1,
            stop_timeout_seconds: 10.0,
            stable_seconds: STABLE_SECONDS,
            monotonic: Arc::new(move || started.elapsed().as_secs_f64()),
            environ: None,
            ensure_binary: None,
        }
    }
}

#[derive(Default)]
struct ProcessState {
    child: Option<tokio::process::Child>,
    binary: Option<PathBuf>,
    launched_for: Option<(String, String, PathBuf, Option<PathBuf>)>,
    key_file: Option<PathBuf>,
    /// `embedder-<tag>.pid`: the server and engine pids, so the next start can stop a server this engine left.
    pid_file: Option<PathBuf>,
    socket_path: Option<PathBuf>,
    socket_dir: Option<PathBuf>,
    started_at: f64,
}

/// Spawns, health-checks, restarts and stops one llama-server child.
pub struct LlamaServerProcess {
    run_dir: PathBuf,
    threads: i64,
    unix: bool,
    prefix: Vec<String>,
    backoff: Vec<f64>,
    backoff_sleep: BackoffSleep,
    startup_timeout: f64,
    poll_interval: f64,
    stop_timeout: f64,
    stable_seconds: f64,
    monotonic: Monotonic,
    environ: Option<HashMap<String, String>>,
    ensure_binary: Option<EnsureBinary>,
    /// The lock plus the child state it protects.
    state: tokio::sync::Mutex<ProcessState>,
    /// Read without the guard (`endpoint()`, `pid`).
    current: parking_lot::Mutex<Option<EndpointInfo>>,
    pid: parking_lot::Mutex<Option<i64>>,
    failures: AtomicI64,
}

impl LlamaServerProcess {
    pub fn new(
        run_dir: &Path,
        binary: Option<PathBuf>,
        threads: i64,
        options: LlamaServerProcessOptions,
    ) -> Result<Self, LlamaServerError> {
        if threads < 1 {
            return Err(LlamaServerError::InvalidArgument(
                "threads must be positive".to_string(),
            ));
        }
        Ok(Self {
            run_dir: crate::models::filesystem_store::resolve_lenient(&expand_user(run_dir)),
            threads,
            unix: options.use_unix_socket.unwrap_or(!cfg!(windows)),
            prefix: options.command_prefix,
            backoff: options.backoff_seconds,
            backoff_sleep: options.backoff_sleep,
            startup_timeout: options.startup_timeout_seconds,
            poll_interval: options.poll_interval_seconds,
            stop_timeout: options.stop_timeout_seconds,
            stable_seconds: options.stable_seconds,
            monotonic: options.monotonic,
            environ: options.environ,
            ensure_binary: options.ensure_binary,
            state: tokio::sync::Mutex::new(ProcessState {
                binary,
                ..ProcessState::default()
            }),
            current: parking_lot::Mutex::new(None),
            pid: parking_lot::Mutex::new(None),
            failures: AtomicI64::new(0),
        })
    }

    /// Consecutive failed starts or crashes since the last stable run (or `stop()`).
    pub fn failures(&self) -> i64 {
        self.failures.load(Ordering::SeqCst)
    }

    pub fn pid(&self) -> Option<i64> {
        *self.pid.lock()
    }

    pub fn endpoint(&self) -> Option<EndpointInfo> {
        self.current.lock().clone()
    }

    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    pub async fn ensure(
        &self,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        weights: &Path,
    ) -> Result<EndpointInfo, LlamaServerError> {
        let mut state = self.state.lock().await;
        let current = self.endpoint();
        let mmproj = resolve_mmproj_path(spec, space, weights);
        let wanted = (
            spec.model_id.clone(),
            spec.revision.clone(),
            weights.to_path_buf(),
            mmproj.clone(),
        );
        if let Some(current) = current
            && state.launched_for.as_ref() == Some(&wanted)
        {
            if alive(&mut state) {
                if probe(&current.base_url).await {
                    if current.space_id != space.id {
                        // another Matryoshka dims of the same model
                        let updated = EndpointInfo {
                            space_id: space.id.clone(),
                            ..current
                        };
                        *self.current.lock() = Some(updated.clone());
                        return Ok(updated);
                    }
                    return Ok(current);
                }
                tracing::warn!(target: LOGGER, "The embedding server stopped answering; restarting it");
            } else {
                tracing::warn!(target: LOGGER, "The embedding server exited unexpectedly; restarting it");
            }
            self.failures.fetch_add(1, Ordering::SeqCst);
        }
        self.terminate(&mut state).await;
        self.start_with_backoff(&mut state, spec, space, weights).await
    }

    pub async fn health(&self) -> bool {
        let mut state = self.state.lock().await;
        let Some(current) = self.endpoint() else { return false };
        let Some(child) = state.child.as_mut() else {
            return false;
        };
        if let Ok(Some(status)) = child.try_wait() {
            tracing::warn!(target: LOGGER, "The embedding server exited unexpectedly (code {:?})", status.code());
            self.failures.fetch_add(1, Ordering::SeqCst);
            self.terminate(&mut state).await;
            return false;
        }
        drop(state);
        if !probe(&current.base_url).await {
            return false;
        }
        let started_at = self.state.lock().await.started_at;
        if self.failures() > 0 && (self.monotonic)() - started_at >= self.stable_seconds {
            self.failures.store(0, Ordering::SeqCst);
        }
        true
    }

    pub async fn stop(&self) {
        let mut state = self.state.lock().await;
        self.terminate(&mut state).await;
        self.failures.store(0, Ordering::SeqCst);
    }

    /// Stop a server left behind by a killed worker (only if its command line names that key file).
    pub fn terminate_stale(&self, info: &EndpointInfo) {
        let Some(pid) = info.pid else { return };
        if pid == i64::from(std::process::id()) || Some(pid) == self.pid() || pid <= 0 {
            return;
        }
        if runs_with_key_file(pid, &info.api_key_file) && send_terminate(pid) {
            tracing::info!(target: LOGGER, "Stopped a leftover embedding server (pid {})", pid);
        }
        if info.api_key_file.parent() == Some(self.run_dir.as_path()) {
            let _ = std::fs::remove_file(&info.api_key_file);
        }
    }

    /// Stop the servers an engine that is gone left in this run dir, ready or still loading, and remove their files.
    /// Each launch records `embedder-<tag>.pid` ("<server pid> <engine pid>"); a server is stopped only while its
    /// engine is not running and its command line still names `embedder-<tag>.key`, so a reused pid is left alone.
    /// Linux and Windows already stop the server with the engine (`tied_child`); this covers macOS.
    pub fn reap_orphans(&self) {
        let Ok(entries) = std::fs::read_dir(&self.run_dir) else {
            return;
        };
        let own = self.pid();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(tag) = name
                .strip_prefix("embedder-")
                .and_then(|rest| rest.strip_suffix(".pid"))
            else {
                continue;
            };
            let recorded = std::fs::read_to_string(entry.path()).unwrap_or_default();
            let mut fields = recorded.split_whitespace().map(str::parse::<i64>);
            let (Some(Ok(server)), Some(Ok(engine))) = (fields.next(), fields.next()) else {
                let _ = std::fs::remove_file(entry.path());
                continue;
            };
            if engine == i64::from(std::process::id()) || Some(server) == own || process_exists(engine) {
                continue;
            }
            let key_file = self.run_dir.join(format!("embedder-{tag}.key"));
            if runs_with_key_file(server, &key_file) && send_terminate(server) {
                tracing::info!(target: LOGGER, "Stopped an embedding server left by a stopped engine (pid {})", server);
            }
            for file in [
                entry.path(),
                key_file,
                self.run_dir.join(format!("embedder-{tag}.sock")),
            ] {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    // ----------------------------------------------------------------------------------

    async fn start_with_backoff(
        &self,
        state: &mut ProcessState,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        weights: &Path,
    ) -> Result<EndpointInfo, LlamaServerError> {
        let usable = state.binary.as_ref().is_some_and(|b| b.is_file());
        if !usable
            && let Some(ensure_binary) = &self.ensure_binary
            && let Some(resolved) = ensure_binary().await
        {
            state.binary = Some(resolved);
        }
        let Some(binary) = state.binary.clone() else {
            return Err(LlamaServerError::Unavailable("llama-server was not found".to_string()));
        };
        if !weights.is_file() {
            return Err(LlamaServerError::Unavailable(
                "The embedding model file is missing".to_string(),
            ));
        }
        loop {
            let failures = self.failures();
            if failures > 0 {
                if failures as usize > self.backoff.len() {
                    return Err(LlamaServerError::Start(
                        "The embedding server could not be started".to_string(),
                    ));
                }
                let delay = self.backoff[failures as usize - 1];
                tracing::warn!(
                    target: LOGGER,
                    "Starting the embedding server again in {:.0} s (try {} of {})",
                    delay,
                    failures,
                    self.backoff.len()
                );
                (self.backoff_sleep)(delay).await;
            }
            match self.launch(state, &binary, spec, space, weights).await {
                Ok(info) => return Ok(info),
                Err(LlamaServerError::Start(message)) => {
                    self.failures.fetch_add(1, Ordering::SeqCst);
                    tracing::warn!(target: LOGGER, "The embedding server did not start: {}", message);
                }
                Err(other) => return Err(other),
            }
        }
    }

    async fn launch(
        &self,
        state: &mut ProcessState,
        binary: &Path,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        weights: &Path,
    ) -> Result<EndpointInfo, LlamaServerError> {
        std::fs::create_dir_all(&self.run_dir)
            .map_err(|err| LlamaServerError::Start(format!("could not create the run dir ({:?})", err.kind())))?;
        restrict(&self.run_dir, 0o700);
        let tag = token_hex(4);
        let key_file = self.run_dir.join(format!("embedder-{tag}.key"));
        write_secret(&key_file, &token_urlsafe(32))
            .map_err(|err| LlamaServerError::Start(format!("could not write the key file ({:?})", err.kind())))?;
        state.key_file = Some(key_file.clone());
        let (host, port, base_url) = if self.unix {
            let socket_path = match self.new_socket_path(state, &tag) {
                Ok(path) => path,
                Err(err) => {
                    cleanup_files(state);
                    return Err(LlamaServerError::Start(format!(
                        "could not prepare the socket ({:?})",
                        err.kind()
                    )));
                }
            };
            state.socket_path = Some(socket_path.clone());
            let text = socket_path.to_string_lossy().into_owned();
            (text.clone(), None, unix_base_url(&text))
        } else {
            let port = match free_loopback_port() {
                Ok(port) => port,
                Err(err) => {
                    cleanup_files(state);
                    return Err(LlamaServerError::Start(format!("no free port ({:?})", err.kind())));
                }
            };
            ("127.0.0.1".to_string(), Some(port), format!("http://127.0.0.1:{port}"))
        };
        let mmproj = resolve_mmproj_path(spec, space, weights);
        let argv = build_argv(
            binary,
            spec,
            weights,
            mmproj.as_deref(),
            self.threads,
            &host,
            port,
            &key_file,
            &self.prefix,
        );
        let mut command = tokio::process::Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_clear()
            .envs(child_environment(self.environ.as_ref(), None))
            .current_dir(&self.run_dir)
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let child = match super::tied_child::spawn_tied(command).await {
            Ok(child) => child,
            Err(err) => {
                cleanup_files(state);
                return Err(LlamaServerError::Start(format!(
                    "could not run llama-server ({:?})",
                    err.kind()
                )));
            }
        };
        let pid = child.id().map(i64::from);
        state.child = Some(child);
        *self.pid.lock() = pid;
        if let Some(pid) = pid {
            let pid_file = self.run_dir.join(format!("embedder-{tag}.pid"));
            match write_secret(&pid_file, &format!("{pid} {}", std::process::id())) {
                Ok(()) => state.pid_file = Some(pid_file),
                Err(err) => tracing::warn!(target: LOGGER, "Could not record the embedding server ({:?})", err.kind()),
            }
        }
        self.wait_ready(state, &base_url).await?;
        state.started_at = (self.monotonic)();
        state.launched_for = Some((
            spec.model_id.clone(),
            spec.revision.clone(),
            weights.to_path_buf(),
            mmproj,
        ));
        let info = EndpointInfo {
            space_id: space.id.clone(),
            base_url,
            api_key_file: key_file,
            pid,
            started_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
        };
        *self.current.lock() = Some(info.clone());
        tracing::info!(
            target: LOGGER,
            "Embedding server ready for {} (pid {:?}, {} threads)",
            space.id,
            pid,
            self.threads
        );
        Ok(info)
    }

    async fn wait_ready(&self, state: &mut ProcessState, base_url: &str) -> Result<(), LlamaServerError> {
        let deadline = (self.monotonic)() + self.startup_timeout;
        loop {
            let exited = match state.child.as_mut() {
                Some(child) => child.try_wait().ok().flatten(),
                None => None,
            };
            if let Some(status) = exited {
                self.terminate(state).await;
                let code = status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "None".to_string());
                return Err(LlamaServerError::Start(format!("llama-server exited with code {code}")));
            }
            if probe(base_url).await {
                return Ok(());
            }
            if (self.monotonic)() >= deadline {
                self.terminate(state).await;
                return Err(LlamaServerError::Start(
                    "llama-server did not become ready in time".to_string(),
                ));
            }
            tokio::time::sleep(Duration::from_secs_f64(self.poll_interval.max(0.001))).await;
        }
    }

    async fn terminate(&self, state: &mut ProcessState) {
        let child = state.child.take();
        *self.current.lock() = None;
        *self.pid.lock() = None;
        state.launched_for = None;
        if let Some(mut child) = child
            && matches!(child.try_wait(), Ok(None))
        {
            let terminated = child.id().map(|pid| send_terminate(i64::from(pid))).unwrap_or(false);
            if !terminated {
                let _ = child.start_kill();
            }
            let stop = Duration::from_secs_f64(self.stop_timeout.max(0.0));
            if tokio::time::timeout(stop, child.wait()).await.is_err() {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            }
        }
        cleanup_files(state);
    }

    fn new_socket_path(&self, state: &mut ProcessState, tag: &str) -> std::io::Result<PathBuf> {
        let candidate = self.run_dir.join(format!("embedder-{tag}.sock"));
        if candidate.as_os_str().len() <= MAX_UNIX_SOCKET_PATH {
            return Ok(candidate);
        }
        let short_dir = std::env::temp_dir().join(format!("bento-emb-{}", token_hex(6)));
        create_private_dir(&short_dir)?;
        state.socket_dir = Some(short_dir.clone());
        Ok(short_dir.join("embedder.sock"))
    }
}

#[async_trait]
impl EmbeddingRuntimePort for LlamaServerProcess {
    async fn ensure(
        &self,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        weights: &Path,
    ) -> Result<EndpointInfo, DomainError> {
        LlamaServerProcess::ensure(self, spec, space, weights)
            .await
            .map_err(DomainError::from)
    }

    async fn stop(&self) -> Result<(), DomainError> {
        LlamaServerProcess::stop(self).await;
        Ok(())
    }

    async fn health(&self) -> Result<bool, DomainError> {
        Ok(LlamaServerProcess::health(self).await)
    }

    fn endpoint(&self) -> Option<EndpointInfo> {
        LlamaServerProcess::endpoint(self)
    }
}

// --------------------------------------------------------------------------------------

/// `embedding_server_url` is set: Bento spawns nothing and sends no key.
pub struct ExternalEmbeddingServer {
    base_url: String,
    timeout: f64,
    current: parking_lot::Mutex<Option<EndpointInfo>>,
}

impl ExternalEmbeddingServer {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self::with_timeout(base_url, 5.0)
    }

    pub fn with_timeout(base_url: impl Into<String>, timeout_seconds: f64) -> Self {
        Self {
            base_url: base_url.into(),
            timeout: timeout_seconds,
            current: parking_lot::Mutex::new(None),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn ensure(
        &self,
        _spec: &ModelSpec,
        space: &EmbeddingSpace,
        _weights: &Path,
    ) -> Result<EndpointInfo, LlamaServerError> {
        if !self.health_of(&self.base_url).await {
            return Err(LlamaServerError::Start(
                "The configured embedding server is not reachable".to_string(),
            ));
        }
        let mut current = self.current.lock();
        let stale = current.as_ref().is_none_or(|info| info.space_id != space.id);
        if stale {
            *current = Some(EndpointInfo {
                space_id: space.id.clone(),
                base_url: self.base_url.clone(),
                api_key_file: PathBuf::new(),
                pid: None,
                started_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
            });
        }
        current
            .clone()
            .ok_or_else(|| LlamaServerError::Start("The configured embedding server is not reachable".into()))
    }

    pub async fn stop(&self) {
        *self.current.lock() = None;
    }

    pub async fn health(&self) -> bool {
        self.current.lock().is_some() && self.health_of(&self.base_url).await
    }

    pub fn endpoint(&self) -> Option<EndpointInfo> {
        self.current.lock().clone()
    }

    pub async fn health_of(&self, base_url: &str) -> bool {
        let base_url = base_url.to_string();
        let timeout = self.timeout;
        let response =
            tokio::task::spawn_blocking(move || request(&base_url, "GET", "/health", None, None, timeout)).await;
        // Other OpenAI-shape servers may lack `/health`; reachable is enough unless it says it is loading.
        matches!(response, Ok(Ok(answer)) if answer.status < 500)
    }
}

#[async_trait]
impl EmbeddingRuntimePort for ExternalEmbeddingServer {
    async fn ensure(
        &self,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        weights: &Path,
    ) -> Result<EndpointInfo, DomainError> {
        ExternalEmbeddingServer::ensure(self, spec, space, weights)
            .await
            .map_err(DomainError::from)
    }

    async fn stop(&self) -> Result<(), DomainError> {
        ExternalEmbeddingServer::stop(self).await;
        Ok(())
    }

    async fn health(&self) -> Result<bool, DomainError> {
        Ok(ExternalEmbeddingServer::health(self).await)
    }

    fn endpoint(&self) -> Option<EndpointInfo> {
        ExternalEmbeddingServer::endpoint(self)
    }
}

// --------------------------------------------------------------------------------------

fn alive(state: &mut ProcessState) -> bool {
    match state.child.as_mut() {
        Some(child) => matches!(child.try_wait(), Ok(None)),
        None => false,
    }
}

/// `GET /health` answers 200 once the model is loaded (503 while it loads).
async fn probe(base_url: &str) -> bool {
    let base_url = base_url.to_string();
    let response = tokio::task::spawn_blocking(move || request(&base_url, "GET", "/health", None, None, 5.0)).await;
    matches!(response, Ok(Ok(answer)) if answer.status == 200)
}

fn cleanup_files(state: &mut ProcessState) {
    if let Some(key_file) = state.key_file.take() {
        let _ = std::fs::remove_file(key_file);
    }
    if let Some(pid_file) = state.pid_file.take() {
        let _ = std::fs::remove_file(pid_file);
    }
    if let Some(socket_path) = state.socket_path.take() {
        let _ = std::fs::remove_file(socket_path);
    }
    if let Some(socket_dir) = state.socket_dir.take() {
        let _ = std::fs::remove_dir_all(socket_dir);
    }
}

/// SIGTERM on Unix (TerminateProcess on Windows) through sysinfo; `false` when the process is gone.
fn send_terminate(pid: i64) -> bool {
    let Ok(pid) = u32::try_from(pid) else { return false };
    let Ok(mut system) = sysinfo::System::new() else {
        return false;
    };
    let target = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[target]), true);
    match system.process(target) {
        Some(process) => process
            .kill_with(sysinfo::Signal::Term)
            .unwrap_or_else(|| process.kill_with(sysinfo::Signal::Kill).unwrap_or(false)),
        None => false,
    }
}

fn process_exists(pid: i64) -> bool {
    let Ok(pid) = u32::try_from(pid) else { return false };
    let Ok(mut system) = sysinfo::System::new() else {
        return false;
    };
    let target = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[target]), true);
    system.process(target).is_some_and(|process| {
        !matches!(
            process.status(),
            sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
        )
    })
}

/// Whether process `pid` has `key_file` as one of its arguments: the check that it is the server Bento started.
fn runs_with_key_file(pid: i64, key_file: &Path) -> bool {
    let Ok(pid) = u32::try_from(pid) else { return false };
    if key_file.as_os_str().is_empty() {
        return false;
    }
    let Ok(mut system) = sysinfo::System::new() else {
        return false;
    };
    let target = sysinfo::Pid::from_u32(pid);
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[target]),
        true,
        sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always),
    );
    system
        .process(target)
        .is_some_and(|process| process.cmd().iter().any(|part| part == key_file.as_os_str()))
}

fn token_bytes(count: usize) -> Vec<u8> {
    let mut bytes = vec![0_u8; count];
    rand::fill(&mut bytes[..]);
    bytes
}

/// `secrets.token_hex(n)`.
pub(crate) fn token_hex(count: usize) -> String {
    hex::encode(token_bytes(count))
}

/// `secrets.token_urlsafe(n)`.
pub(crate) fn token_urlsafe(count: usize) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(token_bytes(count))
}

fn write_secret(path: &Path, value: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut handle = options.open(path)?;
    handle.write_all(value.as_bytes())?;
    handle.flush()
}

fn restrict(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn free_loopback_port() -> std::io::Result<u16> {
    let probe = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(probe.local_addr()?.port())
}

/// Resolve the optional `mmproj` file next to `weights` when `space` has `Modality::Image`.
fn resolve_mmproj_path(spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Option<PathBuf> {
    if !space.supports(Modality::Image) {
        return None;
    }
    let mmproj = spec.mmproj()?;
    let path = weights.parent()?.join(&mmproj.name);
    path.is_file().then_some(path)
}

#[cfg(test)]
#[path = "fake_llama_server.rs"]
pub(crate) mod fake_llama_server;

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::smart_search::parse_manifest;
    use serde_json::Value;

    const MANIFEST: &str = include_str!("../../../bento-infrastructure/src/models/manifest.json");

    fn eg2() -> ModelSpec {
        let map = match serde_json::from_str::<Value>(MANIFEST).expect("json") {
            Value::Object(map) => map,
            _ => panic!("object"),
        };
        parse_manifest(&map)
            .expect("manifest")
            .0
            .into_iter()
            .next()
            .expect("spec")
    }

    fn flag<'a>(argv: &'a [String], name: &str) -> &'a str {
        let index = argv.iter().position(|a| a == name).expect("flag");
        &argv[index + 1]
    }

    #[test]
    fn argv_has_the_measured_flags() {
        let spec = eg2();
        let argv = build_argv(
            Path::new("/opt/llama-server"),
            &spec,
            Path::new("/models/eg2.gguf"),
            None,
            2,
            "/run/embedder-x.sock",
            None,
            Path::new("/run/embedder-x.key"),
            &[],
        );
        assert_eq!(flag(&argv, "-m"), "/models/eg2.gguf");
        assert!(!argv.iter().any(|a| a == "--mmproj"));
        assert!(argv.iter().any(|a| a == "--embeddings") && argv.iter().any(|a| a == "--offline"));
        assert!(argv.iter().any(|a| a == "--no-ui") && !argv.iter().any(|a| a == "--no-webui"));
        assert_eq!(flag(&argv, "--pooling"), "mean");
        assert_eq!(
            (flag(&argv, "-c"), flag(&argv, "-ub"), flag(&argv, "-b")),
            ("2048", "2048", "2048")
        );
        assert_eq!(flag(&argv, "-np"), "1");
        assert_eq!((flag(&argv, "-t"), flag(&argv, "-tb")), ("2", "2"));
        assert!(!argv.iter().any(|a| a == "--port"));
        let tcp = build_argv(
            Path::new("/opt/llama-server"),
            &spec,
            Path::new("/m.gguf"),
            Some(Path::new("/mmproj.gguf")),
            1,
            "127.0.0.1",
            Some(4321),
            Path::new("/k"),
            &["launcher".to_string()],
        );
        assert_eq!(tcp[0], "launcher");
        assert_eq!(flag(&tcp, "--port"), "4321");
        assert_eq!(flag(&tcp, "--mmproj"), "/mmproj.gguf");
    }

    #[test]
    fn normalize_server_url_cases() {
        assert_eq!(normalize_server_url(Some("")), None);
        assert_eq!(
            normalize_server_url(Some("http://127.0.0.1:8080/v1/embeddings")).as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            normalize_server_url(Some("http://127.0.0.1:8080/v1/")).as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            normalize_server_url(Some("http://llama:8080/proxy")).as_deref(),
            Some("http://llama:8080/proxy")
        );
    }

    #[cfg(unix)]
    #[test]
    fn binary_resolution_order() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let tmp = dir.path();
        let executable = |path: PathBuf| -> PathBuf {
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, "#!/bin/sh\n").expect("write");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            path
        };
        let packaged = executable(tmp.join("packaged").join("llama-server"));
        let configured = executable(tmp.join("configured").join("llama-server"));
        let on_path = executable(tmp.join("bin").join("llama-server"));
        let not_executable = tmp.join("plain").join("llama-server");
        std::fs::create_dir_all(not_executable.parent().expect("parent")).expect("mkdir");
        std::fs::write(&not_executable, "").expect("write");
        let frozen = tmp.join("meipass");
        let bundled = executable(frozen.join("llama-server").join("llama-server"));
        let empty_root = tmp.join("no-bundle");
        let path_dir = on_path.parent().expect("parent").display().to_string();
        let env = HashMap::from([
            (PACKAGED_BINARY_ENV.to_string(), packaged.display().to_string()),
            ("PATH".to_string(), path_dir.clone()),
        ]);
        let path_only = HashMap::from([("PATH".to_string(), path_dir)]);
        let resolve = |setting: Option<&str>, environ: &HashMap<String, String>, root: &Path| {
            resolve_llama_server_binary(
                setting,
                ResolveLlamaServerOptions {
                    environ: Some(environ),
                    windows: Some(false),
                    frozen_root: Some(root.to_path_buf()),
                    data_dir: None,
                },
            )
        };
        let configured_text = configured.display().to_string();
        assert_eq!(resolve(Some(&configured_text), &env, &frozen), Some(configured.clone()));
        assert_eq!(resolve(None, &env, &frozen), Some(packaged.clone()));
        assert_eq!(resolve(None, &path_only, &frozen), Some(bundled));
        assert_eq!(resolve(None, &path_only, &empty_root), Some(on_path.clone()));
        assert_eq!(
            resolve(Some("relative/llama-server"), &path_only, &empty_root),
            Some(on_path)
        );
        let plain = not_executable.display().to_string();
        let neither = HashMap::from([
            (PACKAGED_BINARY_ENV.to_string(), plain),
            ("PATH".to_string(), String::new()),
        ]);
        assert_eq!(
            resolve(Some(&not_executable.display().to_string()), &neither, &empty_root),
            None
        );
    }

    #[test]
    fn frozen_binary_uses_the_exe_name_on_windows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("meipass").join("llama-server").join("llama-server.exe");
        std::fs::create_dir_all(exe.parent().expect("parent")).expect("mkdir");
        std::fs::write(&exe, b"MZ").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let environ = HashMap::from([("PATH".to_string(), String::new())]);
        let found = resolve_llama_server_binary(
            None,
            ResolveLlamaServerOptions {
                environ: Some(&environ),
                windows: Some(true),
                frozen_root: Some(dir.path().join("meipass")),
                data_dir: None,
            },
        );
        assert_eq!(found, Some(exe));
    }

    fn recording_sleep() -> (BackoffSleep, Arc<parking_lot::Mutex<Vec<f64>>>) {
        let delays = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let sink = delays.clone();
        let sleep: BackoffSleep = Arc::new(move |delay: f64| {
            sink.lock().push(delay);
            Box::pin(async {}) as BoxFuture<'static, ()>
        });
        (sleep, delays)
    }

    #[tokio::test]
    async fn missing_binary_or_weights_is_not_retried() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = eg2();
        let space = spec.space(None, false).expect("space");
        let weights = dir.path().join("eg2.gguf");
        std::fs::write(&weights, b"GGUF").expect("write");
        let (sleep, delays) = recording_sleep();
        let options = LlamaServerProcessOptions {
            backoff_sleep: sleep,
            ..Default::default()
        };
        let no_binary = LlamaServerProcess::new(&dir.path().join("run"), None, 2, options.clone()).expect("process");
        assert!(matches!(
            no_binary.ensure(&spec, &space, &weights).await,
            Err(LlamaServerError::Unavailable(_))
        ));
        let binary = dir.path().join("llama-server");
        std::fs::write(&binary, b"").expect("write");
        let missing = LlamaServerProcess::new(&dir.path().join("run"), Some(binary), 2, options).expect("process");
        let result = missing.ensure(&spec, &space, &dir.path().join("missing.gguf")).await;
        assert!(matches!(result, Err(LlamaServerError::Unavailable(_))));
        assert!(delays.lock().is_empty());
        assert!(LlamaServerProcess::new(dir.path(), None, 0, LlamaServerProcessOptions::default()).is_err());
    }

    fn weights_with(dir: &Path, control: Value) -> PathBuf {
        let weights = dir.join("embeddinggemma-2-Q8_0.gguf");
        std::fs::write(&weights, b"GGUF").expect("write");
        let mut control = control;
        if control.get("dims").is_none() {
            control["dims"] = Value::from(768);
        }
        std::fs::write(format!("{}.fake.json", weights.display()), control.to_string()).expect("control");
        weights
    }

    fn launches(weights: &Path) -> Vec<Value> {
        std::fs::read_to_string(format!("{}.launches.jsonl", weights.display()))
            .map(|text| text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default()
    }

    fn launch_argv(launch: &Value) -> Vec<String> {
        launch["argv"]
            .as_array()
            .expect("argv")
            .iter()
            .filter_map(|a| a.as_str().map(str::to_string))
            .collect()
    }

    /// Short, so the Unix socket lives in the run dir like in a real profile.
    fn short_run_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("bento-run-")
            .tempdir_in("/tmp")
            .expect("run dir")
    }

    /// A real child process: this test binary serving as llama-server (`fake_llama_server`).
    fn fake_process(
        dir: &Path,
        run_dir: &Path,
        sleep: BackoffSleep,
        use_unix_socket: Option<bool>,
    ) -> LlamaServerProcess {
        let (binary, prefix) = super::fake_llama_server::launcher(dir);
        let environ = HashMap::from([
            ("PATH".to_string(), std::env::var("PATH").unwrap_or_default()),
            ("BENTO_SECRET_SENTINEL".to_string(), "must-not-leak".to_string()),
        ]);
        LlamaServerProcess::new(
            run_dir,
            Some(binary),
            2,
            LlamaServerProcessOptions {
                use_unix_socket,
                command_prefix: prefix,
                backoff_sleep: sleep,
                startup_timeout_seconds: 20.0,
                poll_interval_seconds: 0.02,
                stop_timeout_seconds: 5.0,
                environ: Some(environ),
                ..Default::default()
            },
        )
        .expect("process")
    }

    fn provider_over(
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        endpoint: crate::embeddings::llama_cpp::EndpointSource,
    ) -> crate::embeddings::llama_cpp::LlamaCppEmbeddingProvider {
        crate::embeddings::llama_cpp::LlamaCppEmbeddingProvider::new(
            spec.clone(),
            space.clone(),
            endpoint,
            Default::default(),
        )
        .expect("provider")
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn argv_flags_key_file_and_environment() {
        use bento_ports::providers::EmbeddingProviderPort;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({}));
        let (sleep, _) = recording_sleep();
        let runtime = Arc::new(fake_process(dir.path(), run_dir.path(), sleep, None));
        let spec = eg2();
        let space = spec.space(None, false).expect("space");

        let info = runtime.ensure(&spec, &space, &weights).await.expect("ensure");

        let all = launches(&weights);
        assert_eq!(all.len(), 1);
        let argv = launch_argv(&all[0]);
        assert_eq!(flag(&argv, "-m"), weights.display().to_string());
        assert!(argv.iter().any(|a| a == "--embeddings") && argv.iter().any(|a| a == "--offline"));
        assert!(argv.iter().any(|a| a == "--no-ui") && !argv.iter().any(|a| a == "--no-webui"));
        assert_eq!(flag(&argv, "--pooling"), "mean");
        assert_eq!(
            (flag(&argv, "-c"), flag(&argv, "-ub"), flag(&argv, "-b")),
            ("2048", "2048", "2048")
        );
        assert_eq!(flag(&argv, "-np"), "1");
        assert_eq!((flag(&argv, "-t"), flag(&argv, "-tb")), ("2", "2"));
        let key_file = PathBuf::from(flag(&argv, "--api-key-file"));
        assert_eq!(key_file.parent(), Some(runtime.run_dir()));
        assert_eq!(info.api_key_file, key_file);
        let key = std::fs::read_to_string(&key_file).expect("key").trim().to_string();
        assert!(!key.is_empty() && argv.iter().all(|part| !part.contains(&key)));
        assert_eq!(all[0]["key_file_mode"], Value::from(0o600));
        let mode = std::fs::metadata(&key_file).expect("key meta").permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600);
        let host = flag(&argv, "--host").to_string();
        assert!(host.ends_with(".sock"));
        assert_eq!(Path::new(&host).parent(), Some(runtime.run_dir()));
        assert!(!argv.iter().any(|a| a == "--port"));
        assert_eq!(info.base_url, format!("http+unix://{host}"));
        let env_keys: Vec<&str> = all[0]["env_keys"]
            .as_array()
            .expect("env")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!env_keys.contains(&"BENTO_SECRET_SENTINEL"));
        assert_eq!(info.space_id, space.id);
        assert_eq!(info.pid, runtime.pid());

        let serving = runtime.clone();
        let provider = provider_over(&spec, &space, Arc::new(move || serving.endpoint()));
        assert_eq!(
            provider.embed_query("factura de la luz").await.expect("query").len(),
            768
        );
        assert!(runtime.health().await);

        runtime.stop().await;
        assert!(runtime.endpoint().is_none());
        assert!(!key_file.exists());
        assert!(!Path::new(&host).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn loopback_with_a_random_port() {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({}));
        let (sleep, _) = recording_sleep();
        let runtime = fake_process(dir.path(), run_dir.path(), sleep, Some(false));
        let spec = eg2();

        let info = runtime
            .ensure(&spec, &spec.space(None, false).expect("space"), &weights)
            .await
            .expect("ensure");

        let argv = launch_argv(&launches(&weights)[0]);
        assert_eq!(flag(&argv, "--host"), "127.0.0.1");
        let port: u16 = flag(&argv, "--port").parse().expect("port");
        assert_eq!(info.base_url, format!("http://127.0.0.1:{port}"));
        assert!(runtime.health().await);
        runtime.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn readiness_waits_for_the_model_to_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({"loading_health_responses": 5}));
        let (sleep, _) = recording_sleep();
        let runtime = fake_process(dir.path(), run_dir.path(), sleep, None);
        let spec = eg2();

        runtime
            .ensure(&spec, &spec.space(None, false).expect("space"), &weights)
            .await
            .expect("ensure");

        assert!(runtime.health().await);
        assert_eq!(launches(&weights).len(), 1);
        runtime.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_starts_back_off_then_succeed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({"fail_launches": 2}));
        let (sleep, delays) = recording_sleep();
        let runtime = fake_process(dir.path(), run_dir.path(), sleep, None);
        let spec = eg2();

        runtime
            .ensure(&spec, &spec.space(None, false).expect("space"), &weights)
            .await
            .expect("ensure");

        assert_eq!(*delays.lock(), vec![1.0, 3.0]);
        assert_eq!(launches(&weights).len(), 3);
        assert_eq!(runtime.failures(), 2);
        runtime.stop().await;
        assert_eq!(runtime.failures(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gives_up_after_five_restarts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({"fail_launches": 100}));
        let (sleep, delays) = recording_sleep();
        let runtime = fake_process(dir.path(), run_dir.path(), sleep, None);
        let spec = eg2();

        let result = runtime
            .ensure(&spec, &spec.space(None, false).expect("space"), &weights)
            .await;

        assert!(matches!(result, Err(LlamaServerError::Start(_))));
        assert_eq!(*delays.lock(), BACKOFF_SECONDS.to_vec());
        assert_eq!(BACKOFF_SECONDS, [1.0, 3.0, 8.0, 22.0, 60.0]);
        assert_eq!(launches(&weights).len(), 6);
        let leftovers = std::fs::read_dir(run_dir.path())
            .expect("dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("embedder-"))
            .count();
        assert_eq!(leftovers, 0, "no key files or sockets left behind");
        runtime.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn crash_is_detected_and_restarted_with_backoff() {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({"crash_after_seconds": 0.5}));
        let (sleep, delays) = recording_sleep();
        let runtime = fake_process(dir.path(), run_dir.path(), sleep, None);
        let spec = eg2();
        let space = spec.space(None, false).expect("space");

        let first = runtime.ensure(&spec, &space, &weights).await.expect("first");
        for _ in 0..200 {
            // until health() sees the exit (a dying server may refuse first)
            runtime.health().await;
            if runtime.endpoint().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(runtime.failures(), 1);
        assert!(runtime.endpoint().is_none());

        let second = runtime.ensure(&spec, &space, &weights).await.expect("second");

        assert_eq!(*delays.lock(), vec![1.0]);
        assert_ne!(second.pid, first.pid);
        assert_ne!(second.api_key_file, first.api_key_file);
        assert_eq!(launches(&weights).len(), 2);
        runtime.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn same_model_other_dims_reuses_the_server() {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({}));
        let (sleep, _) = recording_sleep();
        let runtime = fake_process(dir.path(), run_dir.path(), sleep, None);
        let spec = eg2();

        let first = runtime
            .ensure(&spec, &spec.space(Some(512), false).expect("512"), &weights)
            .await
            .expect("first");
        let wide = spec.space(Some(768), false).expect("768");
        let second = runtime.ensure(&spec, &wide, &weights).await.expect("second");

        assert_eq!(second.pid, first.pid);
        assert_eq!(second.space_id, wide.id);
        assert_eq!(launches(&weights).len(), 1);
        runtime.stop().await;
    }

    #[tokio::test]
    async fn external_server_is_used_without_spawning() {
        use super::fake_llama_server::{FakeConfig, FakeLlamaServer};
        use bento_ports::providers::EmbeddingProviderPort;
        let spec = eg2();
        let space = spec.space(None, false).expect("space");
        let fake = FakeLlamaServer::start(FakeConfig {
            dims: 768,
            ..Default::default()
        });
        let runtime = Arc::new(ExternalEmbeddingServer::new(fake.base_url()));

        let info = runtime
            .ensure(&spec, &space, Path::new("/unused.gguf"))
            .await
            .expect("ensure");

        assert_eq!(info.base_url, fake.base_url());
        assert!(info.pid.is_none() && info.api_key_file.as_os_str().is_empty());
        assert!(runtime.health().await);
        let serving = runtime.clone();
        let provider = provider_over(&spec, &space, Arc::new(move || serving.endpoint()));
        provider.embed_query("hola").await.expect("query");
        assert_eq!(fake.state.embedding_requests()[0].authorization, None);
        let dead_url = fake.base_url().to_string();
        drop(fake);

        let result = ExternalEmbeddingServer::with_timeout(dead_url, 1.0)
            .ensure(&spec, &space, Path::new("/x"))
            .await;
        assert!(matches!(result, Err(LlamaServerError::Start(_))));
    }

    /// Where the victim test writes the server's pid; set only in the child engine of the orphan tests.
    const VICTIM_DIR_ENV: &str = "BENTO_TEST_ORPHAN_VICTIM_DIR";

    /// Not a real test: the stand-in for an engine that starts llama-server and then aborts (`panic = "abort"`). It
    /// returns at once unless the orphan tests below run this binary with [`VICTIM_DIR_ENV`].
    #[test]
    fn orphan_victim_entry() {
        let Ok(dir) = std::env::var(VICTIM_DIR_ENV) else { return };
        let dir = PathBuf::from(dir);
        let loading = std::env::var("BENTO_TEST_ORPHAN_LOADING").is_ok();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async move {
            let run_dir = dir.join("run");
            let control = if loading {
                serde_json::json!({"loading_health_responses": 1_000_000})
            } else {
                serde_json::json!({})
            };
            let weights = weights_with(&dir, control);
            let (sleep, _) = recording_sleep();
            let process = Arc::new(fake_process(&dir, &run_dir, sleep, None));
            let spec = eg2();
            let space = spec.space(None, false).expect("space");
            let ensuring = process.clone();
            let task = tokio::spawn(async move { ensuring.ensure(&spec, &space, &weights).await });
            if loading {
                while process.pid().is_none() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } else {
                task.await.expect("join").expect("ensure");
            }
            let pid = process.pid().expect("pid");
            std::fs::write(dir.join("server.pid"), pid.to_string()).expect("pid file");
            std::process::abort();
        });
    }

    /// Runs [`orphan_victim_entry`] as a child engine and returns the pid of the llama-server it left.
    fn run_victim(dir: &Path, loading: bool) -> i64 {
        let name = format!(
            "{}::orphan_victim_entry",
            module_path!().split_once("::").map_or("", |(_, rest)| rest)
        );
        let mut command = std::process::Command::new(std::env::current_exe().expect("test binary"));
        command
            .args(["--exact", &name, "--nocapture", "--test-threads=1"])
            .env(VICTIM_DIR_ENV, dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if loading {
            command.env("BENTO_TEST_ORPHAN_LOADING", "1");
        }
        let status = command.status().expect("victim");
        assert!(!status.success(), "the victim engine must abort");
        std::fs::read_to_string(dir.join("server.pid"))
            .expect("the victim wrote the server pid")
            .trim()
            .parse()
            .expect("pid")
    }

    fn assert_no_orphan(pid: i64) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while process_exists(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let alive = process_exists(pid);
        if alive {
            send_terminate(pid);
        }
        assert!(!alive, "llama-server {pid} outlived its aborted engine");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_ready_server_dies_with_its_aborted_engine() {
        let dir = short_run_dir();
        assert_no_orphan(run_victim(dir.path(), false));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_loading_server_dies_with_its_aborted_engine() {
        let dir = short_run_dir();
        assert_no_orphan(run_victim(dir.path(), true));
    }

    /// macOS has no death signal: the next start stops what the pid file names, once its engine is gone.
    #[cfg(unix)]
    #[test]
    fn reap_orphans_stops_a_server_whose_engine_is_gone() {
        let run_dir = short_run_dir();
        let runtime =
            LlamaServerProcess::new(run_dir.path(), None, 1, LlamaServerProcessOptions::default()).expect("process");
        let gone = {
            let mut engine = std::process::Command::new("true").spawn().expect("engine");
            let pid = engine.id();
            engine.wait().expect("wait");
            pid
        };
        let spawn_server = |tag: &str| {
            let key = run_dir.path().join(format!("embedder-{tag}.key"));
            std::fs::write(&key, "k").expect("key");
            std::process::Command::new("sh")
                .args(["-c", "sleep 30", "sh"])
                .arg(&key)
                .spawn()
                .expect("server")
        };
        let mut orphan = spawn_server("aaaa");
        std::fs::write(
            run_dir.path().join("embedder-aaaa.pid"),
            format!("{} {gone}", orphan.id()),
        )
        .expect("pid");
        // A server whose engine still runs (this test) is left alone, and so is a reused pid without the key file.
        let mut owned = spawn_server("bbbb");
        let live = std::process::id();
        std::fs::write(
            run_dir.path().join("embedder-bbbb.pid"),
            format!("{} {}", owned.id(), live),
        )
        .expect("pid");
        let mut stranger = std::process::Command::new("sleep").arg("30").spawn().expect("stranger");
        std::fs::write(
            run_dir.path().join("embedder-cccc.pid"),
            format!("{} {gone}", stranger.id()),
        )
        .expect("pid");

        runtime.reap_orphans();

        assert!(
            orphan.wait().expect("orphan").code().is_none(),
            "the orphan was signalled"
        );
        assert!(!run_dir.path().join("embedder-aaaa.pid").exists());
        assert!(!run_dir.path().join("embedder-aaaa.key").exists());
        assert!(matches!(owned.try_wait(), Ok(None)));
        assert!(run_dir.path().join("embedder-bbbb.pid").exists());
        assert!(matches!(stranger.try_wait(), Ok(None)));
        assert!(!run_dir.path().join("embedder-cccc.pid").exists());
        for mut child in [owned, stranger] {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_launch_records_the_server_and_stop_forgets_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({}));
        let (sleep, _) = recording_sleep();
        let runtime = fake_process(dir.path(), run_dir.path(), sleep, None);
        let spec = eg2();
        runtime
            .ensure(&spec, &spec.space(None, false).expect("space"), &weights)
            .await
            .expect("ensure");
        let pid_files: Vec<PathBuf> = std::fs::read_dir(run_dir.path())
            .expect("run dir")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "pid"))
            .collect();
        assert_eq!(pid_files.len(), 1);
        let recorded = std::fs::read_to_string(&pid_files[0]).expect("pid file");
        assert_eq!(
            recorded,
            format!("{} {}", runtime.pid().expect("pid"), std::process::id())
        );
        runtime.reap_orphans();
        assert!(runtime.health().await, "its own server is never reaped");
        runtime.stop().await;
        assert!(!pid_files[0].exists());
    }

    /// The death signal follows the thread that forked: a server started from a thread that then exits must live on.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_outlives_the_thread_that_asked_for_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_dir = short_run_dir();
        let weights = weights_with(dir.path(), serde_json::json!({}));
        let (sleep, _) = recording_sleep();
        let runtime = Arc::new(fake_process(dir.path(), run_dir.path(), sleep, None));
        let spec = eg2();
        let space = spec.space(None, false).expect("space");
        let handle = tokio::runtime::Handle::current();
        let starting = runtime.clone();
        std::thread::spawn(move || handle.block_on(starting.ensure(&spec, &space, &weights)))
            .join()
            .expect("thread")
            .expect("ensure");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(runtime.health().await);
        runtime.stop().await;
    }
}

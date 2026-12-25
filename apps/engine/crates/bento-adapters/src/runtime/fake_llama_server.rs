//! A fake of llama-server's embedding API for tests: no model, loopback or a Unix socket only. Also
//! serves the fake `llama-server` binary used by process tests.
//!
//! - In process: [`FakeLlamaServer::start`] (loopback) or [`FakeLlamaServer::start_unix`].
//! - As a child process for `LlamaServerProcess`: [`launcher`] gives the `(binary, command_prefix)` pair. The test
//!   binary runs itself with `--exact <this module>::fake_llama_server_entry -- <binary> <llama-server flags>`, and
//!   that test serves like the real binary. Behaviour comes from `<model>.fake.json` (`dims`,
//!   `loading_health_responses`, `fail_launches`, `crash_after_seconds`); each launch appends
//!   `{"argv", "env_keys", "key_file_mode"}` to `<model>.launches.jsonl`.
//!
//! Self-contained (std, serde_json, sha2) so integration tests can include it with `#[path]`.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Deterministic unit vector from a hash of the exact input text (prefixes included).
pub fn fake_vector(text: &str, dims: usize) -> Vec<f64> {
    let mut values: Vec<f64> = Vec::with_capacity(dims);
    let mut counter = 0_u64;
    while values.len() < dims {
        let block = Sha256::digest(format!("{text}:{counter}").as_bytes());
        for word in block.chunks_exact(4) {
            let raw = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
            values.push((f64::from(raw) / f64::from(u32::MAX)) * 2.0 - 1.0);
            if values.len() == dims {
                break;
            }
        }
        counter += 1;
    }
    let norm = values.iter().map(|value| value * value).sum::<f64>().sqrt();
    let norm = if norm == 0.0 { 1.0 } else { norm };
    values.into_iter().map(|value| value / norm).collect()
}

/// One fake token per whitespace-separated word.
pub fn fake_token_count(text: &str) -> usize {
    text.split_whitespace().count().max(1)
}

#[derive(Debug, Clone)]
pub struct FakeConfig {
    pub api_key: Option<String>,
    pub dims: usize,
    pub n_ubatch: usize,
    /// `/health` answers 503 ("loading") that many times first.
    pub loading_health_responses: usize,
    /// Anything but 200 makes `/v1/embeddings` fail with `{"error": {"message": "Injected failure"}}`.
    pub embedding_status: u16,
}

impl Default for FakeConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            dims: 8,
            n_ubatch: 2048,
            loading_health_responses: 0,
            embedding_status: 200,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub body: Value,
    pub authorization: Option<String>,
}

pub struct FakeState {
    config: Mutex<FakeConfig>,
    requests: Mutex<Vec<RecordedRequest>>,
}

impl FakeState {
    pub fn new(config: FakeConfig) -> Arc<Self> {
        Arc::new(Self {
            config: Mutex::new(config),
            requests: Mutex::new(Vec::new()),
        })
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn embedding_requests(&self) -> Vec<RecordedRequest> {
        self.requests()
            .into_iter()
            .filter(|request| request.path == "/v1/embeddings")
            .collect()
    }

    /// The `input` list of every embeddings request, in order.
    pub fn embedding_inputs(&self) -> Vec<Vec<Value>> {
        self.embedding_requests()
            .into_iter()
            .map(|request| match request.body.get("input") {
                Some(Value::Array(items)) => items.clone(),
                Some(other) => vec![other.clone()],
                None => vec![Value::Null],
            })
            .collect()
    }

    fn config(&self) -> FakeConfig {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn record(&self, method: &str, path: &str, body: Value, authorization: Option<String>) {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(RecordedRequest {
                method: method.to_string(),
                path: path.to_string(),
                body,
                authorization,
            });
    }

    fn take_loading(&self) -> bool {
        let mut config = self.config.lock().unwrap_or_else(|e| e.into_inner());
        if config.loading_health_responses > 0 {
            config.loading_health_responses -= 1;
            return true;
        }
        false
    }
}

fn error_body(code: u16, message: &str, kind: &str) -> Value {
    json!({"error": {"code": code, "message": message, "type": kind}})
}

fn input_text(item: &Value) -> Option<String> {
    match item {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) => {
            let Some(Value::Array(parts)) = map.get("content") else {
                return None;
            };
            let mut pieces = String::new();
            for part in parts {
                let part = part.as_object()?;
                match (
                    part.get("type").and_then(Value::as_str),
                    part.get("text"),
                    part.get("image_url"),
                ) {
                    (Some("text"), Some(Value::String(text)), _) => pieces.push_str(text),
                    (Some("image_url"), _, Some(Value::Object(image))) => {
                        let url = match image.get("url") {
                            Some(Value::String(url)) => url.clone(),
                            Some(other) => other.to_string(),
                            None => "None".to_string(),
                        };
                        let digest = Sha256::digest(url.as_bytes());
                        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
                        pieces.push_str(&format!("<image:{hex}>"));
                    }
                    _ => return None,
                }
            }
            Some(pieces)
        }
        _ => None,
    }
}

fn embeddings(config: &FakeConfig, body: &Value) -> (u16, Value) {
    if config.embedding_status != 200 {
        let status = config.embedding_status;
        return (
            status,
            json!({"error": {"code": status, "message": "Injected failure"}}),
        );
    }
    let raw = body.get("input").cloned().unwrap_or(Value::Null);
    let items = match raw {
        Value::Array(items) => items,
        other => vec![other],
    };
    let mut texts = Vec::with_capacity(items.len());
    for item in &items {
        let Some(text) = input_text(item) else {
            return (400, error_body(400, "Invalid input", "invalid_request_error"));
        };
        if fake_token_count(&text) > config.n_ubatch {
            return (
                500,
                json!({"error": {
                    "code": 500,
                    "message": "input is too large to process. increase the physical batch size",
                }}),
            );
        }
        texts.push(text);
    }
    let data: Vec<Value> = texts
        .iter()
        .enumerate()
        .map(
            |(index, text)| json!({"object": "embedding", "index": index, "embedding": fake_vector(text, config.dims)}),
        )
        .collect();
    let tokens: usize = texts.iter().map(|text| fake_token_count(text)).sum();
    (
        200,
        json!({
            "object": "list",
            "model": body.get("model").cloned().unwrap_or_else(|| Value::from("fake")),
            "data": data,
            "usage": {"prompt_tokens": tokens, "total_tokens": tokens},
        }),
    )
}

fn respond(state: &FakeState, method: &str, path: &str, raw: &[u8], authorization: Option<String>) -> (u16, Value) {
    if method == "GET" {
        state.record(method, path, json!({}), authorization);
        if path == "/health" {
            if state.take_loading() {
                return (503, error_body(503, "Loading model", "unavailable_error"));
            }
            return (200, json!({"status": "ok"}));
        }
        return (404, error_body(404, "File Not Found", "not_found_error"));
    }
    let body: Value = if raw.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(raw) {
            Ok(body) => body,
            Err(_) => {
                state.record(method, path, json!({}), authorization);
                return (400, error_body(400, "Invalid JSON", "invalid_request_error"));
            }
        }
    };
    state.record(method, path, body.clone(), authorization.clone());
    let config = state.config();
    if let Some(key) = config.api_key.as_deref().filter(|key| !key.is_empty())
        && authorization.as_deref() != Some(format!("Bearer {key}").as_str())
    {
        return (401, error_body(401, "Invalid API Key", "authentication_error"));
    }
    match path {
        "/v1/embeddings" => embeddings(&config, &body),
        "/tokenize" => {
            let content = match body.get("content") {
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            let tokens: Vec<usize> = (0..fake_token_count(&content)).collect();
            (200, json!({"tokens": tokens}))
        }
        _ => (404, error_body(404, "File Not Found", "not_found_error")),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// One HTTP/1.1 exchange per connection (`Connection: close`, like the clients Bento uses).
fn handle<S: Read + Write>(stream: S, state: &FakeState) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut length = 0_usize;
    let mut authorization = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            break;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap_or(0),
                "authorization" => authorization = Some(value.to_string()),
                _ => {}
            }
        }
    }
    let mut raw = vec![0_u8; length];
    if length > 0 && reader.read_exact(&mut raw).is_err() {
        return;
    }
    let (status, payload) = respond(state, &method, &path, &raw, authorization);
    let body = payload.to_string();
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    );
    let mut stream = reader.into_inner();
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixListener),
}

/// A loopback server, or a Unix socket server when `host` ends with `.sock` (like llama-server).
#[cfg(unix)]
fn bind(host: &str, port: u16) -> std::io::Result<Listener> {
    if host.ends_with(".sock") {
        return Ok(Listener::Unix(std::os::unix::net::UnixListener::bind(host)?));
    }
    Ok(Listener::Tcp(TcpListener::bind((host, port))?))
}

#[cfg(not(unix))]
fn bind(host: &str, port: u16) -> std::io::Result<Listener> {
    Ok(Listener::Tcp(TcpListener::bind((host, port))?))
}

fn serve(listener: Listener, state: Arc<FakeState>, stop: Arc<AtomicBool>) {
    match listener {
        Listener::Tcp(listener) => {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = stream {
                    let state = state.clone();
                    std::thread::spawn(move || handle(stream, &state));
                }
            }
        }
        #[cfg(unix)]
        Listener::Unix(listener) => {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = stream {
                    let state = state.clone();
                    std::thread::spawn(move || handle(stream, &state));
                }
            }
        }
    }
}

enum Wake {
    Tcp(SocketAddr),
    #[cfg(unix)]
    Unix(PathBuf),
}

/// In-process fake: `let fake = FakeLlamaServer::start(FakeConfig {..}); fake.base_url()`. Stops on drop.
pub struct FakeLlamaServer {
    pub state: Arc<FakeState>,
    base_url: String,
    wake: Wake,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeLlamaServer {
    pub fn start(config: FakeConfig) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the fake llama-server");
        let address = listener.local_addr().expect("fake llama-server address");
        Self::spawn(
            config,
            Listener::Tcp(listener),
            format!("http://127.0.0.1:{}", address.port()),
            Wake::Tcp(address),
        )
    }

    #[cfg(unix)]
    pub fn start_unix(config: FakeConfig, socket_path: &Path) -> Self {
        let listener = std::os::unix::net::UnixListener::bind(socket_path).expect("bind the fake llama-server");
        Self::spawn(
            config,
            Listener::Unix(listener),
            format!("http+unix://{}", socket_path.display()),
            Wake::Unix(socket_path.to_path_buf()),
        )
    }

    fn spawn(config: FakeConfig, listener: Listener, base_url: String, wake: Wake) -> Self {
        let state = FakeState::new(config);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let state = state.clone();
            let stop = stop.clone();
            std::thread::spawn(move || serve(listener, state, stop))
        };
        Self {
            state,
            base_url,
            wake,
            stop,
            thread: Some(thread),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

impl Drop for FakeLlamaServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        match &self.wake {
            Wake::Tcp(address) => {
                let _ = TcpStream::connect_timeout(address, Duration::from_secs(2));
            }
            #[cfg(unix)]
            Wake::Unix(path) => {
                let _ = std::os::unix::net::UnixStream::connect(path);
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        match &self.wake {
            Wake::Tcp(_) => {}
            #[cfg(unix)]
            Wake::Unix(path) => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------------------------
// The fake as a child process

/// The libtest name of [`fake_llama_server_entry`] in the test binary that includes this module.
pub fn entry_test_name() -> String {
    match module_path!().split_once("::") {
        Some((_, rest)) => format!("{rest}::fake_llama_server_entry"),
        None => "fake_llama_server_entry".to_string(),
    }
}

/// `(binary, command_prefix)` for `LlamaServerProcess`: a placeholder `llama-server` file in `dir` and this test
/// binary, filtered down to [`fake_llama_server_entry`]. The child gets an allowlisted environment, so where the shared
/// libraries of this test binary are found through a variable (a bundled libheif), `env` sets it again.
pub fn launcher(dir: &Path) -> (PathBuf, Vec<String>) {
    let binary = dir.join("llama-server");
    std::fs::write(&binary, b"fake").expect("write the placeholder binary");
    let exe = std::env::current_exe().expect("test binary path");
    let mut prefix = library_path_prefix();
    prefix.extend([
        exe.to_string_lossy().into_owned(),
        "--exact".to_string(),
        entry_test_name(),
        "--nocapture".to_string(),
        "--test-threads=1".to_string(),
        "--".to_string(),
    ]);
    (binary, prefix)
}

/// `env NAME=value …` with the loader paths of this process; empty when it has none.
fn library_path_prefix() -> Vec<String> {
    if !cfg!(unix) {
        return Vec::new();
    }
    let paths: Vec<String> = ["LD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH", "DYLD_LIBRARY_PATH"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok().map(|value| format!("{name}={value}")))
        .collect();
    if paths.is_empty() {
        return Vec::new();
    }
    std::iter::once("/usr/bin/env".to_string()).chain(paths).collect()
}

/// A no-op in normal test runs; serves forever when [`launcher`] started this binary as llama-server.
#[test]
fn fake_llama_server_entry() {
    let args: Vec<String> = std::env::args().collect();
    let Some(split) = args.iter().position(|arg| arg == "--") else {
        return;
    };
    let raw: Vec<String> = args.iter().skip(split + 2).cloned().collect();
    if !raw.iter().any(|arg| arg == "-m") || !raw.iter().any(|arg| arg == "--host") {
        return;
    }
    std::process::exit(run_child(&raw));
}

fn flag_value(raw: &[String], name: &str) -> Option<String> {
    let index = raw.iter().position(|arg| arg == name)?;
    raw.get(index + 1).cloned()
}

fn file_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .ok()
            .map(|meta| meta.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn run_child(raw: &[String]) -> i32 {
    let Some(model) = flag_value(raw, "-m") else {
        return 2;
    };
    let host = flag_value(raw, "--host").unwrap_or_else(|| "127.0.0.1".to_string());
    let port: u16 = flag_value(raw, "--port")
        .and_then(|port| port.parse().ok())
        .unwrap_or(8080);
    let ubatch: usize = flag_value(raw, "-ub")
        .and_then(|value| value.parse().ok())
        .unwrap_or(512);
    let control: Value = std::fs::read_to_string(format!("{model}.fake.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let launches_path = format!("{model}.launches.jsonl");
    let previous = std::fs::read_to_string(&launches_path)
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
        .unwrap_or(0);
    let (key, key_mode) = match flag_value(raw, "--api-key-file") {
        Some(path) => {
            let key = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.lines().next().map(|line| line.trim().to_string()))
                .filter(|key| !key.is_empty());
            (key, file_mode(Path::new(&path)))
        }
        None => (None, None),
    };
    let mut env_keys: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    env_keys.sort();
    let line = json!({"argv": raw, "env_keys": env_keys, "key_file_mode": key_mode});
    let appended = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&launches_path)
        .and_then(|mut handle| writeln!(handle, "{line}"));
    if appended.is_err() {
        return 4;
    }

    let number = |name: &str| control.get(name).and_then(Value::as_u64).unwrap_or(0) as usize;
    if previous < number("fail_launches") {
        return 3;
    }
    let state = FakeState::new(FakeConfig {
        api_key: key,
        dims: control.get("dims").and_then(Value::as_u64).unwrap_or(8) as usize,
        n_ubatch: ubatch,
        loading_health_responses: number("loading_health_responses"),
        embedding_status: 200,
    });
    let Ok(listener) = bind(&host, port) else {
        return 5;
    };
    if let Some(seconds) = control.get("crash_after_seconds").and_then(Value::as_f64) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs_f64(seconds.max(0.0)));
            std::process::exit(9);
        });
    }
    serve(listener, state, Arc::new(AtomicBool::new(false)));
    0
}

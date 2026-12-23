//! Real multi-process Bento devices against one fake Telegram cloud (and optionally a relay double).
//!
//! Each [`Device`] runs the production entry
//! points (`bento-sidecar migrate`, then `bento-sidecar api`, which hosts the worker loops in-process) with its own
//! `DATA_DIR` and API port. Only `BENTO_FAKE_TELEGRAM_DIR` (and `BENTO_RELAY_URL`) are shared;
//! `BENTO_FAKE_TELEGRAM_ACCOUNT` picks the account a device signs in to. Everything is driven over HTTP on
//! 127.0.0.1; nothing touches the network or real Telegram.
#![allow(dead_code)]

pub mod relay;
pub mod spaces;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use bento_adapters::fake_telegram::FakeTelegramCloud;
use bento_domain::vault::{VaultChannelRole, parse_channel_marker};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde_json::Value;

pub const SIDECAR: &str = env!("CARGO_BIN_EXE_bento-sidecar");
/// Variables the dynamic loader reads; kept through `env_clear` so a libheif outside the system paths still loads.
const LOADER_ENV: &[&str] = &[
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "SYSTEMROOT",
];

pub const TERMINAL_PAIRING_STATES: &[&str] = &["completed", "rejected", "failed", "expired", "cancelled"];

/// Large enough for several Range slices, recognizable if it ever leaks to the cloud in plaintext.
pub fn document_bytes() -> Vec<u8> {
    (0..200)
        .flat_map(|index| format!("factura e2e linea {index:05} total 123.45 COP\n").into_bytes())
        .collect()
}

pub fn photo_bytes() -> Vec<u8> {
    let mut bytes = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x01\x00H\x00H\x00\x00\xff\xdb\x00C\x00".to_vec();
    bytes.extend([0x08u8; 64]);
    bytes.extend_from_slice(b"\xff\xc0\x00\x11\x08\x00\x01\x00\x01\x03\x01\x11\x00\x02\x11\x01\x03\x11\x01");
    bytes
        .extend_from_slice(b"\xff\xc4\x00\x14\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08");
    bytes
        .extend_from_slice(b"\xff\xc4\x00\x14\x10\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    bytes.extend_from_slice(b"\xff\xda\x00\x0c\x03\x01\x00\x02\x11\x03\x11\x00?\x00\xbf\xff\xd9");
    bytes
}

/// `label` plus a repeated digest of it, `size` bytes long.
pub fn unique_bytes(label: &str) -> Vec<u8> {
    let size = 4096;
    // Deterministic per-label filler (FNV-1a stream), so two labels never share content.
    let mut state: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in label.as_bytes() {
        state = (state ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    }
    let seed: Vec<u8> = (0..32u64)
        .map(|index| {
            state = (state ^ index).wrapping_mul(0x0100_0000_01b3);
            (state >> 24) as u8
        })
        .collect();
    let mut out = label.as_bytes().to_vec();
    out.push(b'\n');
    while out.len() < size {
        out.extend_from_slice(&seed);
    }
    out.truncate(size);
    out
}

pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|window| window == needle)
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Poll `probe` until it returns `Some`; panic with `message` on timeout.
pub async fn wait_until<T>(
    mut probe: impl AsyncFnMut() -> Option<T>,
    timeout: f64,
    interval: f64,
    message: impl Fn() -> String,
) -> T {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    loop {
        if let Some(value) = probe().await {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("Timed out after {timeout:.0}s waiting for {}", message());
        }
        tokio::time::sleep(Duration::from_secs_f64(interval)).await;
    }
}

pub fn s(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_else(|| panic!("expected a string, got {value}"))
        .to_string()
}

/// A JSON id (string or number) as text, for query strings and paths.
pub fn id_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub fn items(value: &Value) -> Vec<Value> {
    value["items"].as_array().cloned().unwrap_or_default()
}

/// A file copied with its original timestamp (older than the backup settle window).
pub fn write_settled(path: &Path, content: &[u8]) {
    fs::write(path, content).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
}

// Responses -------------------------------------------------------------------------------------

pub struct Resp {
    pub status: StatusCode,
    pub headers: reqwest::header::HeaderMap,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("not JSON ({error}): {}", String::from_utf8_lossy(&self.body)))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> String {
        self.headers
            .get(name)
            .map(|value| value.to_str().unwrap().to_string())
            .unwrap_or_default()
    }
}

// Devices ---------------------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct DeviceOptions {
    pub manual_login: bool,
    /// Fake account this device's QR signs in to (`ana`, `carlos`, ...); empty: the default account.
    pub account: String,
    /// `fake` unless set (the local release smoke uses `local`).
    pub storage_backend: String,
    pub relay: bool,
    pub root: Option<PathBuf>,
}

/// One Bento installation: the API process (with its in-process worker) over a private data directory.
pub struct Device {
    pub name: String,
    pub root: PathBuf,
    pub cloud_dir: PathBuf,
    pub relay_url: String,
    pub port: u16,
    pub options: DeviceOptions,
    pub extra_env: BTreeMap<String, String>,
    api: Mutex<Option<Child>>,
    /// Held while the in-process worker must stay idle.
    worker_lock: Option<fs::File>,
    http: reqwest::Client,
}

impl Device {
    pub fn new(name: &str, root: PathBuf, cloud_dir: PathBuf, relay_url: String, options: DeviceOptions) -> Self {
        let mut headers = reqwest::header::HeaderMap::new();
        // Headless request guard: loopback Host plus the web client header on state-changing requests.
        headers.insert("x-bento-client", "web".parse().unwrap());
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(30))
            .no_proxy()
            .build()
            .unwrap();
        Self {
            name: name.to_string(),
            root,
            cloud_dir,
            relay_url,
            port: free_port(),
            options,
            extra_env: BTreeMap::new(),
            api: Mutex::new(None),
            worker_lock: None,
            http,
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/api", self.port)
    }

    fn environ(&self) -> BTreeMap<String, String> {
        let storage = if self.options.storage_backend.is_empty() {
            "fake"
        } else {
            self.options.storage_backend.as_str()
        };
        let mut values: BTreeMap<String, String> = [
            ("PATH", std::env::var("PATH").unwrap_or_default()),
            ("HOME", self.root.display().to_string()),
            ("STORAGE_BACKEND", storage.to_string()),
            ("ENVIRONMENT", "local".to_string()),
            ("DATA_DIR", self.data_dir().display().to_string()),
            ("API_PORT", self.port.to_string()),
            ("WEB_PORT", "5173".to_string()),
            ("BENTO_FAKE_TELEGRAM_DIR", self.cloud_dir.display().to_string()),
            ("BENTO_RELAY_URL", self.relay_url.clone()),
            ("OCR_PROVIDER", "disabled".to_string()),
            ("EMBEDDINGS_PROVIDER", "disabled".to_string()),
            ("TOKIO_WORKER_THREADS", "2".to_string()),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        if self.options.manual_login {
            values.insert("BENTO_FAKE_TELEGRAM_MANUAL_LOGIN".into(), "1".into());
        }
        if !self.options.account.is_empty() {
            values.insert("BENTO_FAKE_TELEGRAM_ACCOUNT".into(), self.options.account.clone());
        }
        // The dynamic loader needs these to find a libheif built outside the system paths (CI, dev prefixes).
        for key in LOADER_ENV {
            if let Ok(value) = std::env::var(key) {
                values.insert((*key).to_string(), value);
            }
        }
        values.extend(self.extra_env.clone());
        values
    }

    fn command(&self, argument: &str) -> Command {
        let mut command = Command::new(SIDECAR);
        command
            .arg(argument)
            .current_dir(&self.root)
            .env_clear()
            .envs(self.environ())
            .stdin(Stdio::null());
        command
    }

    // Processes ---------------------------------------------------------------------------

    pub async fn start(&mut self, worker: bool) {
        fs::create_dir_all(self.data_dir()).unwrap();
        fs::create_dir_all(self.logs_dir()).unwrap();
        self.migrate();
        if !worker && self.worker_lock.is_none() {
            // The API's in-process worker idles while another holder has this lock.
            let lock = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .read(true)
                .open(self.data_dir().join("worker.lock"))
                .unwrap();
            lock.try_lock().unwrap();
            self.worker_lock = Some(lock);
        }
        self.start_api().await;
    }

    pub fn migrate(&self) {
        let output = self.command("migrate").output().unwrap();
        assert!(
            output.status.success(),
            "{}: migrate failed\n{}",
            self.name,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    async fn start_api(&self) {
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(self.logs_dir().join("api.log"))
            .unwrap();
        let child = self
            .command("api")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        *self.api.lock().unwrap() = Some(child);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.assert_running();
            let ready = self
                .http
                .get(format!("{}/health", self.base_url()))
                .timeout(Duration::from_secs(1))
                .send()
                .await
                .is_ok_and(|response| response.status() == StatusCode::OK);
            if ready {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{} API on {} never became ready",
                self.name,
                self.port
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub fn stop(&mut self) {
        terminate(self.api.lock().unwrap().take());
        self.worker_lock = None;
    }

    pub async fn restart(&mut self) {
        self.stop();
        self.start(true).await;
    }

    pub fn assert_running(&self) {
        let mut guard = self.api.lock().unwrap();
        if let Some(child) = guard.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            panic!("{} api exited with {status}\n{}", self.name, self.log_tail(60));
        }
    }

    pub fn log_tail(&self, lines: usize) -> String {
        let text = fs::read_to_string(self.logs_dir().join("api.log")).unwrap_or_default();
        let all: Vec<&str> = text.lines().collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }

    // HTTP --------------------------------------------------------------------------------

    pub fn rb(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, format!("{}{path}", self.base_url()))
    }

    pub async fn send(&self, label: &str, builder: RequestBuilder, expect: &[u16]) -> Resp {
        let response = builder
            .send()
            .await
            .unwrap_or_else(|error| panic!("{} {label}: {error}\n{}", self.name, self.log_tail(40)));
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.bytes().await.unwrap().to_vec();
        if !expect.contains(&status.as_u16()) {
            self.assert_running();
            panic!(
                "{} {label} -> {status}: {}",
                self.name,
                String::from_utf8_lossy(&body[..body.len().min(2000)])
            );
        }
        Resp { status, headers, body }
    }

    /// `method path` with an optional JSON body; panics unless the status is in `expect`.
    pub async fn request(&self, method: Method, path: &str, body: Option<Value>, expect: &[u16]) -> Resp {
        let label = format!("{method} {path}");
        let mut builder = self.rb(method, path);
        if let Some(body) = body {
            builder = builder.json(&body);
        }
        self.send(&label, builder, expect).await
    }

    pub async fn get(&self, path: &str) -> Value {
        self.request(Method::GET, path, None, &[200]).await.json()
    }

    pub async fn get_query(&self, path: &str, query: &[(&str, &str)]) -> Value {
        let url = url::Url::parse_with_params(&format!("{}{path}", self.base_url()), query).unwrap();
        let builder = self.http.get(url);
        self.send(&format!("GET {path}"), builder, &[200]).await.json()
    }

    /// `POST`; `Value::Null` sends no body.
    pub async fn post(&self, path: &str, body: Value) -> Value {
        let body = (!body.is_null()).then_some(body);
        self.request(Method::POST, path, body, &[200]).await.json()
    }

    pub async fn patch(&self, path: &str, body: Value) -> Value {
        self.request(Method::PATCH, path, Some(body), &[200]).await.json()
    }

    pub async fn delete(&self, path: &str) -> Value {
        self.request(Method::DELETE, path, None, &[200]).await.json()
    }

    pub async fn download(&self, asset_id: &str) -> Vec<u8> {
        self.request(Method::GET, &format!("/assets/{asset_id}/download"), None, &[200])
            .await
            .body
    }

    // Journeys ----------------------------------------------------------------------------

    /// `POST /account/login/qr`, then poll `GET /account` (the fake approves the QR after ~2 s).
    pub async fn sign_in_with_qr(&self) -> Value {
        let started = self.post("/account/login/qr", Value::Null).await;
        if started["step"] == "authorized" {
            return started;
        }
        assert_eq!(started["step"], "qr_pending", "{started}");
        assert!(
            started["qr_url"].as_str().is_some_and(|url| !url.is_empty())
                && started["qr"]["rows"].as_array().is_some_and(|rows| !rows.is_empty()),
            "{started}"
        );
        let manual = self.options.manual_login;
        let last = Mutex::new(Value::Null);
        wait_until(
            async || {
                if manual {
                    self.post("/dev/fake-telegram/approve-login", Value::Null).await;
                }
                let status = self.get("/account").await;
                *last.lock().unwrap() = status.clone();
                (status["step"] == "authorized").then_some(status)
            },
            30.0,
            0.3,
            || {
                let cloud = fs::read_to_string(self.cloud_dir.join("cloud.json")).unwrap_or_default();
                let cloud: Value = serde_json::from_str(&cloud).unwrap_or(Value::Null);
                format!(
                    "{} QR sign-in; last status {}; login_tokens {}; now {:?}",
                    self.name,
                    last.lock().unwrap(),
                    cloud["login_tokens"],
                    SystemTime::now(),
                )
            },
        )
        .await
    }

    pub async fn upload(&self, filename: &str, content: &[u8], mime: &str, mode: &str) -> Value {
        let part = reqwest::multipart::Part::bytes(content.to_vec())
            .file_name(filename.to_string())
            .mime_str(mime)
            .unwrap();
        let form = reqwest::multipart::Form::new()
            .text("mode", mode.to_string())
            .part("file", part);
        let builder = self.rb(Method::POST, "/assets/upload").multipart(form);
        self.send("POST /assets/upload", builder, &[200]).await.json()
    }

    pub async fn jobs(&self) -> Vec<Value> {
        items(&self.get_query("/jobs", &[("limit", "100")]).await)
    }

    pub async fn drive_items(&self, folder_id: Option<&str>) -> Vec<Value> {
        match folder_id {
            Some(folder) => items(&self.get_query("/drive/items", &[("folder_id", folder)]).await),
            None => items(&self.get("/drive/items").await),
        }
    }

    pub async fn drive_assets(&self) -> BTreeSet<String> {
        self.drive_items(None)
            .await
            .iter()
            .filter(|item| item["type"] == "asset")
            .map(|item| s(&item["asset"]["id"]))
            .collect()
    }

    pub async fn drive_folders(&self) -> BTreeSet<String> {
        self.drive_items(None)
            .await
            .iter()
            .filter(|item| item["type"] == "folder")
            .map(|item| s(&item["folder"]["id"]))
            .collect()
    }

    pub async fn timeline_ids(&self) -> BTreeSet<String> {
        let timeline = self.get("/photos/timeline").await;
        timeline["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|group| group["assets"].as_array().unwrap().iter().map(|asset| s(&asset["id"])))
            .collect()
    }

    pub async fn asset(&self, asset_id: &str) -> Option<Value> {
        let response = self
            .rb(Method::GET, &format!("/assets/{asset_id}"))
            .send()
            .await
            .unwrap();
        if response.status() == StatusCode::OK {
            Some(response.json().await.unwrap())
        } else {
            None
        }
    }

    pub async fn sync_now(&self) {
        self.post("/sync/now", Value::Null).await;
    }

    pub async fn sync_state(&self, state: &str) -> Option<Value> {
        let status = self.get("/sync/status").await;
        (status["state"] == state).then_some(status)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("----- {} api -----\n{}", self.name, self.log_tail(40));
        }
        terminate(self.api.lock().map(|mut guard| guard.take()).unwrap_or(None));
    }
}

/// SIGTERM (graceful stop), then SIGKILL after 15 s.
fn terminate(child: Option<Child>) {
    let Some(mut child) = child else { return };
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

// World -----------------------------------------------------------------------------------------

/// One fake Telegram cloud with several accounts (seeded: ana, carlos, beto, dani) and an optional relay.
pub struct World {
    pub root: PathBuf,
    pub relay_url: String,
}

impl World {
    pub fn new(root: &Path, relay_url: &str) -> Self {
        Self {
            root: root.to_path_buf(),
            relay_url: relay_url.to_string(),
        }
    }

    pub fn cloud_dir(&self) -> PathBuf {
        self.root.join("fake-telegram")
    }

    pub fn cloud(&self) -> FakeTelegramCloud {
        FakeTelegramCloud::new(self.cloud_dir())
    }

    /// A device of the default account (Ana) unless `options.account` says otherwise; not started.
    pub fn new_device(&self, name: &str, options: DeviceOptions) -> Device {
        let root = options.root.clone().unwrap_or_else(|| self.root.join(name));
        let relay = if options.relay {
            self.relay_url.clone()
        } else {
            String::new()
        };
        Device::new(name, root, self.cloud_dir(), relay, options)
    }

    /// A started device (API + in-process worker) that uses the world's relay.
    pub async fn device(&self, name: &str, options: DeviceOptions) -> Device {
        let mut device = self.new_device(name, DeviceOptions { relay: true, ..options });
        device.start(true).await;
        device
    }

    /// `<person>-<device>`, with its data under `<root>/<person>/<device>`, signing in to the person's account.
    pub fn person_device(&self, person: &str, device: &str) -> Device {
        self.new_device(
            &format!("{person}-{device}"),
            DeviceOptions {
                account: person.to_string(),
                relay: true,
                root: Some(self.root.join(person).join(device)),
                ..DeviceOptions::default()
            },
        )
    }

    // Fake cloud inspection ---------------------------------------------------------------

    pub fn vault_channels(&self) -> BTreeMap<String, bento_adapters::fake_telegram::model::FakeChat> {
        let mut channels = BTreeMap::new();
        for chat in self.cloud().dialogs(None).unwrap() {
            if let Some((role, _)) = parse_channel_marker(&chat.about) {
                channels.insert(role.as_str().to_string(), chat);
            }
        }
        channels
    }

    pub fn channel_id(&self, role: VaultChannelRole) -> i64 {
        self.vault_channels()[role.as_str()].id
    }

    /// Message id -> stored document bytes of every part in the Files channel.
    pub fn files_channel_parts(&self) -> BTreeMap<i64, Vec<u8>> {
        let chat_id = self.channel_id(VaultChannelRole::Files);
        let cloud = self.cloud();
        let (_, messages) = cloud.read_chat(chat_id, None).unwrap();
        let mut parts = BTreeMap::new();
        for message in messages {
            if message.media.is_none() {
                continue;
            }
            if let Ok(path) = cloud.document_path(chat_id, message.id, None)
                && path.is_file()
            {
                parts.insert(message.id, fs::read(path).unwrap());
            }
        }
        parts
    }

    /// The plaintext vault header pinned in the Sync channel.
    pub fn vault_header(&self) -> Value {
        let sync_id = self.channel_id(VaultChannelRole::Sync);
        let cloud = self.cloud();
        let (chat, _) = cloud.read_chat(sync_id, None).unwrap();
        let pinned = chat.pinned_message_id.expect("pinned vault header");
        let message = cloud.message(sync_id, pinned, None).unwrap().expect("pinned message");
        serde_json::from_str(message.text.as_deref().expect("header text")).unwrap()
    }
}

// Jobs and uploads ------------------------------------------------------------------------------

pub async fn asset_jobs(device: &Device, asset_id: &str, job_type: &str) -> Vec<Value> {
    device
        .jobs()
        .await
        .into_iter()
        .filter(|job| job["asset_id"] == asset_id && job["type"] == job_type)
        .collect()
}

/// Every `remote_upload` job of the asset (at least the original's) has succeeded.
pub async fn wait_for_remote_upload(device: &Device, asset_id: &str, timeout: f64) -> Vec<Value> {
    wait_until(
        async || {
            let jobs = asset_jobs(device, asset_id, "remote_upload").await;
            let failed: Vec<&Value> = jobs.iter().filter(|job| job["status"] == "failed").collect();
            assert!(
                failed.is_empty(),
                "{}: remote_upload failed for {asset_id}: {failed:?}",
                device.name
            );
            (!jobs.is_empty() && jobs.iter().all(|job| job["status"] == "succeeded")).then_some(jobs)
        },
        timeout,
        0.2,
        || format!("{} remote_upload of {asset_id}", device.name),
    )
    .await
}

pub async fn assert_ranged_content(device: &Device, asset_id: &str, content: &[u8], start: usize, end: usize) {
    let builder = device
        .rb(Method::GET, &format!("/assets/{asset_id}/content"))
        .header("Range", format!("bytes={start}-{end}"));
    let response = device.send("GET content (range)", builder, &[206]).await;
    assert_eq!(response.body, content[start..=end]);
    assert_eq!(
        response.header("content-range"),
        format!("bytes {start}-{end}/{}", content.len())
    );
    assert_eq!(response.header("accept-ranges"), "bytes");
    assert!(response.header("content-disposition").starts_with("inline"));
}

// Vault and pairing -----------------------------------------------------------------------------

pub async fn wait_for_vault_ready(device: &Device, timeout: f64) -> Value {
    wait_until(
        async || {
            let status = device.get("/vault").await;
            (status["state"] == "ready").then_some(status)
        },
        timeout,
        0.2,
        || format!("{} vault ready", device.name),
    )
    .await
}

pub async fn wait_for_pairing(device: &Device, pairing_id: &str, states: &[&str], timeout: f64) -> Value {
    wait_until(
        async || {
            let pairing = device.get(&format!("/pairing/{pairing_id}")).await;
            let state = pairing["state"].as_str().unwrap_or_default().to_string();
            if states.contains(&state.as_str()) {
                return Some(pairing);
            }
            assert!(
                !TERMINAL_PAIRING_STATES.contains(&state.as_str()),
                "{} pairing {pairing_id} ended as {state}: {}",
                device.name,
                pairing["error"]
            );
            None
        },
        timeout,
        0.2,
        || format!("{} pairing in {states:?}", device.name),
    )
    .await
}

pub const PLATFORMS: &[&str] = &["linux", "macos", "windows", "other"];

/// Host shows a code; the guest types it; both see the same emojis; the host approves; both complete.
pub async fn pair_over_relay(host: &Device, guest: &Device) -> (Value, Value) {
    let hosted = host.post("/pairing/host", Value::Null).await;
    assert!(
        hosted["role"] == "host" && hosted["transport"] == "relay" && hosted["state"] == "waiting",
        "{hosted}"
    );
    assert!(hosted["code"].as_str().is_some_and(|code| !code.is_empty()));
    assert!(s(&hosted["link"]).starts_with("bento://join?v=1&c="));
    assert!(hosted["qr"]["rows"].as_array().is_some_and(|rows| !rows.is_empty()));

    let joined = guest
        .post("/pairing/join", serde_json::json!({"code": hosted["code"]}))
        .await;
    assert!(joined["role"] == "guest" && joined["code"].is_null(), "{joined}");

    let host_id = s(&hosted["id"]);
    let guest_id = s(&joined["id"]);
    let host_view = wait_for_pairing(host, &host_id, &["awaiting_approval"], 30.0).await;
    let guest_view = wait_for_pairing(guest, &guest_id, &["awaiting_approval"], 30.0).await;
    assert_eq!(host_view["sas"].as_array().map(Vec::len), Some(4));
    assert_eq!(host_view["sas"], guest_view["sas"]);
    assert!(PLATFORMS.contains(&host_view["peer"]["platform"].as_str().unwrap_or_default()));

    host.post(&format!("/pairing/{host_id}/approve"), Value::Null).await;
    let done_host = wait_for_pairing(host, &host_id, &["completed"], 40.0).await;
    let done_guest = wait_for_pairing(guest, &guest_id, &["completed"], 40.0).await;
    (done_host, done_guest)
}

// Library convergence ---------------------------------------------------------------------------

/// What the user sees: folders (name), assets (name, folder, favorite), albums, and the trash.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub folders: BTreeMap<String, String>,
    pub assets: BTreeMap<String, (String, Option<String>, bool)>,
    pub albums: BTreeMap<String, (String, Vec<String>)>,
    pub trash: BTreeMap<String, String>,
}

fn asset_row(asset: &Value) -> (String, Option<String>, bool) {
    (
        s(&asset["filename"]),
        asset["folder_id"].as_str().map(str::to_string),
        asset["favorite"].as_bool().unwrap_or(false),
    )
}

pub async fn library_snapshot(device: &Device) -> Snapshot {
    let mut shot = Snapshot::default();
    let mut pending: Vec<Option<String>> = vec![None];
    while let Some(folder_id) = pending.pop() {
        for item in device.drive_items(folder_id.as_deref()).await {
            if item["type"] == "folder" {
                let id = s(&item["folder"]["id"]);
                shot.folders.insert(id.clone(), s(&item["folder"]["name"]));
                pending.push(Some(id));
            } else {
                shot.assets.insert(s(&item["asset"]["id"]), asset_row(&item["asset"]));
            }
        }
    }
    let timeline = device.get("/photos/timeline").await;
    for group in timeline["groups"].as_array().unwrap() {
        for asset in group["assets"].as_array().unwrap() {
            shot.assets.insert(s(&asset["id"]), asset_row(asset));
        }
    }
    for album in items(&device.get("/photos/albums").await) {
        let mut ids: Vec<String> = album["asset_ids"].as_array().unwrap().iter().map(s).collect();
        ids.sort();
        shot.albums.insert(s(&album["id"]), (s(&album["title"]), ids));
    }
    for item in items(&device.get("/trash").await) {
        shot.trash.insert(s(&item["id"]), s(&item["name"]));
    }
    shot
}

/// Both devices show the same library (and `condition(snapshot)` holds); returns the snapshot.
pub async fn wait_for_convergence(
    first: &Device,
    second: &Device,
    condition: impl Fn(&Snapshot) -> bool,
    timeout: f64,
) -> Snapshot {
    let shots: RefCell<(Snapshot, Snapshot)> = RefCell::default();
    wait_until(
        async || {
            let one = library_snapshot(first).await;
            let two = library_snapshot(second).await;
            *shots.borrow_mut() = (one.clone(), two.clone());
            (one == two && condition(&one)).then_some(one)
        },
        timeout,
        0.5,
        || {
            let shots = shots.borrow();
            format!(
                "{}/{} convergence: {:?} vs {:?}",
                first.name, second.name, shots.0, shots.1
            )
        },
    )
    .await
}

pub async fn library_names(device: &Device) -> Vec<String> {
    library_snapshot(device)
        .await
        .assets
        .into_values()
        .map(|(name, _, _)| name)
        .collect()
}

pub async fn named_asset(device: &Device, filename: &str) -> Option<String> {
    library_snapshot(device)
        .await
        .assets
        .into_iter()
        .find(|(_, (name, _, _))| name == filename)
        .map(|(id, _)| id)
}

pub async fn wait_for_named_asset(device: &Device, filename: &str, timeout: f64) -> String {
    wait_until(
        async || named_asset(device, filename).await,
        timeout,
        0.2,
        || format!("{filename} on {}", device.name),
    )
    .await
}

pub async fn assert_absent_for(device: &Device, filename: &str, seconds: f64) {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < deadline {
        assert!(
            named_asset(device, filename).await.is_none(),
            "{filename} unexpectedly reached {}",
            device.name
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

pub async fn attention_kinds(device: &Device) -> BTreeSet<String> {
    device.get("/activity").await["attention"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| s(&item["kind"]))
        .collect()
}

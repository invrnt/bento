//! Shared harness of the HTTP API integration tests.
//!
//! Each test builds one or more in-process apps (`create_app`) over its own temporary data directory and, for the
//! Telegram backends, a fake Telegram cloud directory, and sends requests with `tower::ServiceExt::oneshot`.
//!
//! Tests of one binary run one at a time ([`serial`]): the engine keeps process-wide caches (Telegram runtimes,
//! storage pipelines, the sync change-capture switch) as a real process does.
#![allow(dead_code)]

pub mod journeys;
pub mod people;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

use bento_adapters::fake_telegram::FAKE_LOGIN_CODE;
use bento_adapters::fake_telegram::cloud::FakeTelegramCloud;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_http::main_module::{
    AppState, CreateAppOptions, DesktopIntegration, build_state, create_app, create_app_with_state,
};
use bento_http::request_guard::{GateRequest, RequestGate};
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{StoragePipelineComponents, get_storage_pipeline};

pub const PHONE: &str = "+57 300 000 0001";
/// The `Host` every request carries unless the test sets another one.
pub const DEFAULT_HOST: &str = "127.0.0.1:8000";

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the binary-wide test lock and starts from fresh process caches.
/// Keep the guard alive for the whole test: `let _serial = common::serial();`.
pub fn serial() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    fresh_runtime();
    guard
}

/// `reset_telegram_runtime()` + `reset_services()`.
pub fn fresh_runtime() {
    bento_infrastructure::runtime::reset_telegram_runtime();
    bento_infrastructure::services::reset_services();
}

// Settings -------------------------------------------------------------------------------------------------------

/// Local storage over `data_dir`, not migrated (some tests check the unmigrated catalog).
pub fn local_settings(data_dir: &Path) -> Settings {
    Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        storage_backend: "local".to_string(),
        ..Settings::default()
    }
}

/// The fake Telegram backend over `data_dir` and the shared `cloud` directory, not migrated.
pub fn fake_settings(data_dir: &Path, cloud: &Path) -> Settings {
    Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        storage_backend: "fake".to_string(),
        fake_telegram_dir: cloud.to_string_lossy().into_owned(),
        ..Settings::default()
    }
}

/// Runs the catalog migrations of `settings.data_dir` (the API never creates the catalog itself).
pub fn migrate(settings: &Settings) {
    std::fs::create_dir_all(&settings.data_dir).expect("data dir");
    bento_infrastructure::db::migrate::run_migrations(settings).expect("migrations");
}

/// `real_settings`: a migrated `data_dir` on the fake backend over `cloud`.
pub fn real_settings(data_dir: &Path, cloud: &Path) -> Settings {
    let settings = fake_settings(data_dir, cloud);
    migrate(&settings);
    settings
}

/// A migrated local-storage data directory.
pub fn migrated_local_settings(data_dir: &Path) -> Settings {
    let settings = local_settings(data_dir);
    migrate(&settings);
    settings
}

// Apps -----------------------------------------------------------------------------------------------------------

/// One in-process app and the settings it was built with.
#[derive(Clone)]
pub struct App {
    pub router: Router,
    pub settings: Settings,
    /// Headers sent with every request (`X-Bento-Client: web` by default).
    pub default_headers: Vec<(String, String)>,
}

impl App {
    /// `create_app(settings)` with an empty guard environment (no API token, loopback hosts only).
    pub fn new(settings: Settings) -> Self {
        Self::with_environ(settings, HashMap::new())
    }

    /// `create_app(settings)` whose headless guard reads `environ` instead of the process environment.
    pub fn with_environ(settings: Settings, environ: HashMap<String, String>) -> Self {
        let options = CreateAppOptions {
            guard_environ: Some(environ),
            ..Default::default()
        };
        Self::with_options(settings, options)
    }

    pub fn with_options(settings: Settings, options: CreateAppOptions) -> Self {
        let router = create_app(Some(Arc::new(settings.clone())), options).expect("create_app");
        Self::from_router(router, settings)
    }

    /// Builds the state, lets `configure` set overrides on it (e.g.
    /// `state.cache.storage_pipeline`), then the router.
    pub fn with_state(settings: Settings, configure: impl FnOnce(&AppState)) -> Self {
        let services = Arc::new(Services::new(settings.clone()).expect("services"));
        let (state, origins) =
            build_state(services, Arc::new(settings.clone()), Some(HashMap::new()), None).expect("state");
        configure(&state);
        Self::from_router(create_app_with_state(state, origins, None, true), settings)
    }

    /// A desktop-mode app whose gate lets every request through (for tests of the routes, not the gate).
    pub fn desktop_open(settings: Settings) -> Self {
        let settings = Settings {
            runtime_mode: "desktop".to_string(),
            ..settings
        };
        let options = CreateAppOptions {
            desktop: Some(DesktopIntegration {
                gate: Arc::new(OpenGate),
                origin: "bento://app".to_string(),
            }),
            ..Default::default()
        };
        Self::with_options(settings, options)
    }

    pub fn from_router(router: Router, settings: Settings) -> Self {
        Self {
            router,
            settings,
            default_headers: vec![("x-bento-client".to_string(), "web".to_string())],
        }
    }

    /// The same app without the default `X-Bento-Client` header.
    pub fn without_default_headers(mut self) -> Self {
        self.default_headers.clear();
        self
    }

    pub fn data_dir(&self) -> PathBuf {
        PathBuf::from(&self.settings.data_dir)
    }

    /// Starts a request; finish it with [`Call::send`].
    pub fn call(&self, method: &str, path: &str) -> Call<'_> {
        Call {
            app: self,
            method: Method::from_bytes(method.as_bytes()).expect("method"),
            path: path.to_string(),
            headers: Vec::new(),
            body: Body::empty(),
            content_type: None,
        }
    }

    pub async fn get(&self, path: &str) -> Resp {
        self.call("GET", path).send().await
    }

    pub async fn head(&self, path: &str) -> Resp {
        self.call("HEAD", path).send().await
    }

    pub async fn delete(&self, path: &str) -> Resp {
        self.call("DELETE", path).send().await
    }

    /// POST without a body.
    pub async fn post(&self, path: &str) -> Resp {
        self.call("POST", path).send().await
    }

    pub async fn post_json(&self, path: &str, body: Value) -> Resp {
        self.call("POST", path).json(body).send().await
    }

    pub async fn put_json(&self, path: &str, body: Value) -> Resp {
        self.call("PUT", path).json(body).send().await
    }

    pub async fn patch_json(&self, path: &str, body: Value) -> Resp {
        self.call("PATCH", path).json(body).send().await
    }

    /// `client.request(method, path, json=body)`.
    pub async fn request(&self, method: &str, path: &str, body: Option<Value>) -> Resp {
        let call = self.call(method, path);
        match body {
            Some(body) => call.json(body).send().await,
            None => call.send().await,
        }
    }

    /// `POST /api/assets/upload` with one `file` part; asserts 200 and returns the asset JSON.
    pub async fn upload(&self, name: &str, content: &[u8], mime: &str) -> Value {
        let response = self
            .call("POST", "/api/assets/upload")
            .multipart(&[Part::file("file", name, mime, content)])
            .send()
            .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        response.json()
    }
}

/// A request gate that accepts everything.
pub struct OpenGate;

impl RequestGate for OpenGate {
    fn check(&self, _request: &GateRequest<'_>) -> Option<axum::response::Response> {
        None
    }
}

/// A request being built.
pub struct Call<'a> {
    app: &'a App,
    method: Method,
    path: String,
    headers: Vec<(String, String)>,
    body: Body,
    content_type: Option<String>,
}

impl Call<'_> {
    /// Adds a header (replacing a default header of the same name, e.g. `host` or `x-bento-client`).
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_ascii_lowercase(), value.to_string()));
        self
    }

    /// Query parameters, percent-encoded and appended to the path.
    pub fn query(mut self, params: &[(&str, &str)]) -> Self {
        let encoded: Vec<String> = params
            .iter()
            .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
            .collect();
        if !encoded.is_empty() {
            let separator = if self.path.contains('?') { '&' } else { '?' };
            self.path = format!("{}{}{}", self.path, separator, encoded.join("&"));
        }
        self
    }

    pub fn json(mut self, body: Value) -> Self {
        self.body = Body::from(body.to_string());
        self.content_type = Some("application/json".to_string());
        self
    }

    /// A raw body with its content type.
    pub fn body(mut self, content_type: &str, body: impl Into<Bytes>) -> Self {
        self.body = Body::from(body.into());
        self.content_type = Some(content_type.to_string());
        self
    }

    /// A `multipart/form-data` body.
    pub fn multipart(self, parts: &[Part]) -> Self {
        let (content_type, body) = multipart_body(parts);
        self.body(&content_type, body)
    }

    pub async fn send(self) -> Resp {
        let mut headers: Vec<(String, String)> = vec![("host".to_string(), DEFAULT_HOST.to_string())];
        headers.extend(self.app.default_headers.iter().cloned());
        if let Some(content_type) = self.content_type {
            headers.push(("content-type".to_string(), content_type));
        }
        for (name, value) in self.headers {
            headers.retain(|(existing, _)| *existing != name);
            headers.push((name, value));
        }
        let mut builder = Request::builder().method(self.method).uri(&self.path);
        for (name, value) in &headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let request = builder.body(self.body).expect("request");
        let response = self.app.router.clone().oneshot(request).await.expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        Resp { status, headers, body }
    }
}

/// One multipart part.
pub struct Part {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub content: Vec<u8>,
}

impl Part {
    pub fn file(name: &str, filename: &str, content_type: &str, content: &[u8]) -> Self {
        Self {
            name: name.to_string(),
            filename: Some(filename.to_string()),
            content_type: Some(content_type.to_string()),
            content: content.to_vec(),
        }
    }

    pub fn text(name: &str, value: &str) -> Self {
        Self {
            name: name.to_string(),
            filename: None,
            content_type: None,
            content: value.as_bytes().to_vec(),
        }
    }
}

pub fn multipart_body(parts: &[Part]) -> (String, Vec<u8>) {
    let boundary = "bento-test-boundary-7f3a9c";
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        let mut disposition = format!("Content-Disposition: form-data; name=\"{}\"", part.name);
        if let Some(filename) = &part.filename {
            disposition.push_str(&format!("; filename=\"{filename}\""));
        }
        body.extend_from_slice(disposition.as_bytes());
        body.extend_from_slice(b"\r\n");
        if let Some(content_type) = &part.content_type {
            body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
        }
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(&part.content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// A finished response.
#[derive(Debug, Clone)]
pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Resp {
    pub fn code(&self) -> u16 {
        self.status.as_u16()
    }

    /// The JSON body; panics with the text when it is not JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("not JSON ({}): {}", self.status, self.text()))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// A header value as text, `None` when absent.
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .map(|value| value.to_str().expect("header text").to_string())
    }

    /// `body["error"]["code"]`.
    pub fn error_code(&self) -> String {
        self.json()["error"]["code"].as_str().unwrap_or_default().to_string()
    }

    /// Asserts the status (showing the body on failure) and returns the JSON body.
    pub fn expect(&self, status: u16) -> Value {
        assert_eq!(self.code(), status, "{}", self.text());
        if self.body.is_empty() { Value::Null } else { self.json() }
    }

    /// Asserts the status and the error code.
    pub fn expect_error(&self, status: u16, code: &str) -> Value {
        let body = self.expect(status);
        assert_eq!(body["error"]["code"], code, "{}", self.text());
        body
    }
}

// Account and vault ----------------------------------------------------------------------------------------------

/// Phone-code sign-in on the fake cloud over HTTP.
pub async fn sign_in(app: &App) {
    let phone = app
        .post_json("/api/account/login/phone", serde_json::json!({"phone": PHONE}))
        .await;
    assert_eq!(phone.code(), 200, "{}", phone.text());
    assert_eq!(phone.json()["step"], "code_required", "{}", phone.text());
    let code = app
        .post_json("/api/account/login/code", serde_json::json!({"code": FAKE_LOGIN_CODE}))
        .await;
    assert_eq!(code.code(), 200, "{}", code.text());
    assert_eq!(code.json()["step"], "authorized", "{}", code.text());
}

/// `POST /api/vault`; asserts a ready vault and returns the body.
pub async fn create_vault(app: &App) -> Value {
    let created = app.post("/api/vault").await;
    assert_eq!(created.code(), 200, "{}", created.text());
    let body = created.json();
    assert_eq!(body["vault"]["state"], "ready", "{body}");
    body
}

/// A migrated fake-backend app over `<root>/data` and `<root>/cloud`, signed in with a vault of its own.
pub async fn vault_app(root: &Path) -> App {
    let app = App::new(real_settings(&root.join("data"), &root.join("cloud")));
    sign_in(&app).await;
    create_vault(&app).await;
    app
}

// Storage pipeline state -----------------------------------------------------------------------------------------

/// The app's own storage pipeline components (the cached instance the routes use).
pub fn pipeline(settings: &Settings) -> Arc<StoragePipelineComponents> {
    get_storage_pipeline(settings).expect("storage pipeline")
}

pub async fn original_ref(settings: &Settings, asset_id: &str) -> Option<BlobRef> {
    pipeline(settings)
        .blob_refs
        .latest_for_asset(asset_id, BlobKind::Original)
        .await
        .expect("blob ref")
}

/// Every original is in the vault (its latest ref is a Telegram one).
pub async fn uploaded(settings: &Settings, asset_ids: &[&str]) -> bool {
    for asset_id in asset_ids {
        match original_ref(settings, asset_id).await {
            Some(reference) if reference.backend == StorageBackend::Telegram => {}
            _ => return false,
        }
    }
    true
}

/// Uploads the originals of `asset_ids` to the vault now (what the worker's `remote_upload` jobs do) and asserts
/// they are uploaded.
pub async fn upload_originals(settings: &Settings, asset_ids: &[&str]) {
    let components = pipeline(settings);
    for asset_id in asset_ids {
        let reference = original_ref(settings, asset_id).await.expect("original ref");
        if reference.backend != StorageBackend::Telegram {
            components.pipeline.upload(&reference.id).await.expect("upload");
        }
    }
    assert!(uploaded(settings, asset_ids).await, "the originals were not uploaded");
}

/// Drops the cached copy of an uploaded original, so only the vault holds it; returns its ref.
pub async fn make_remote_only(settings: &Settings, asset_id: &str) -> BlobRef {
    let components = pipeline(settings);
    let reference = original_ref(settings, asset_id).await.expect("original ref");
    assert_eq!(reference.backend, StorageBackend::Telegram);
    components
        .cache
        .remove(std::slice::from_ref(&reference.id))
        .await
        .expect("cache remove");
    assert!(components.cache.lookup(&reference.id).await.expect("lookup").is_none());
    reference
}

/// The cache path of `blob_id`, `None` when it is not cached.
pub async fn cached_path(settings: &Settings, blob_id: &str) -> Option<PathBuf> {
    pipeline(settings).cache.lookup(blob_id).await.expect("cache lookup")
}

/// Whether each ciphertext part of `reference` is still a message of the fake cloud.
pub fn remote_parts_exist(cloud: &Path, reference: &BlobRef) -> Vec<bool> {
    let fake = FakeTelegramCloud::new(cloud);
    reference
        .parts
        .iter()
        .map(|part| {
            let remote = part.remote().expect("remote part");
            fake.message(remote.channel_id, remote.message_id, None)
                .expect("fake message")
                .is_some()
        })
        .collect()
}

/// Every Telegram call of every app on `cloud` fails like an unreachable Telegram until [`restore_network`].
pub fn cut_network(cloud: &Path) {
    FakeTelegramCloud::new(cloud)
        .inject_fault("network", 120.0)
        .expect("inject fault");
}

pub fn restore_network(cloud: &Path) {
    FakeTelegramCloud::new(cloud).clear_fault().expect("clear fault");
}

// Database -------------------------------------------------------------------------------------------------------

/// A new connection pool on the catalog of `data_dir`, read and written like any other process would.
pub fn catalog(data_dir: &Path) -> bento_adapters::db::Database {
    let path = data_dir.join("db").join("bento.sqlite3");
    bento_adapters::db::engine::create_session_factory(&bento_adapters::db::engine::sqlite_url(path)).expect("catalog")
}

/// Runs raw SQL statements on the catalog of `data_dir`.
pub fn exec_sql(data_dir: &Path, sql: &str) {
    catalog(data_dir)
        .with_conn(|connection| {
            connection.execute_batch(sql)?;
            Ok(())
        })
        .expect("sql");
}

// JSON -----------------------------------------------------------------------------------------------------------

/// The `items` array of a listing body.
pub fn items(body: &Value) -> Vec<Value> {
    body["items"].as_array().cloned().unwrap_or_default()
}

/// The sorted object keys of `value`.
pub fn keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    keys
}

/// Polls `check` (async) every 50 ms until it returns `Some`, or panics after `timeout`.
pub async fn wait_until<T, F, Fut>(timeout: std::time::Duration, message: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {message}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

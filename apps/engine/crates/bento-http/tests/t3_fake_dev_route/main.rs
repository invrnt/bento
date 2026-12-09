//! The process-wide Telegram
//! runtime cache and the development route that approves pending fake QR logins.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use bento_domain::account::LoginStep;
use bento_domain::errors::DomainError;
use bento_http::main_module::{CreateAppOptions, create_app};
use bento_http::request_guard::CLIENT_HEADER;
use bento_infrastructure::runtime::{get_telegram_runtime, reset_telegram_runtime};
use bento_infrastructure::settings::Settings;
use bento_ports::key_store::KeyStorePort;
use serde_json::{Value, json};
use tower::ServiceExt;

/// The runtime cache is process-wide: tests touching it run one at a time and start from an empty cache.
static RUNTIME_CACHE: Mutex<()> = Mutex::new(());

fn fresh_runtime_cache() -> MutexGuard<'static, ()> {
    let guard = RUNTIME_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    reset_telegram_runtime();
    guard
}

#[derive(Default)]
struct MemoryKeyStore {
    values: Mutex<HashMap<String, Vec<u8>>>,
}

#[async_trait]
impl KeyStorePort for MemoryKeyStore {
    async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
        Ok(self.values.lock().unwrap().get(name).cloned())
    }
    async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
        self.values.lock().unwrap().insert(name.to_owned(), value.to_vec());
        Ok(())
    }
    async fn delete(&self, name: &str) -> Result<(), DomainError> {
        self.values.lock().unwrap().remove(name);
        Ok(())
    }
}

fn key_store() -> Arc<dyn KeyStorePort> {
    Arc::new(MemoryKeyStore::default())
}

fn settings(data_dir: &Path, storage_backend: &str) -> Settings {
    Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        storage_backend: storage_backend.to_owned(),
        ..Settings::default()
    }
}

fn app(settings: Settings) -> Router {
    // The API never creates the catalog, so migrate it first.
    bento_infrastructure::db::migrate::run_migrations(&settings).expect("migrations");
    let options = CreateAppOptions {
        guard_environ: Some(HashMap::new()),
        openapi: true,
        ..Default::default()
    };
    create_app(Some(Arc::new(settings)), options).expect("app")
}

async fn call(app: &Router, method: &str, uri: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:8000")
        .header(CLIENT_HEADER, "web")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn parse(body: &str) -> Value {
    serde_json::from_str(body).unwrap()
}

#[test]
fn local_storage_has_no_telegram_runtime() {
    let _cache = fresh_runtime_cache();
    let directory = tempfile::tempdir().unwrap();
    assert!(
        get_telegram_runtime(&settings(directory.path(), "local"), key_store())
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn fake_runtime_is_cached_per_process_until_reset() {
    let _cache = fresh_runtime_cache();
    let directory = tempfile::tempdir().unwrap();
    let fake = settings(directory.path(), "fake");

    let first = get_telegram_runtime(&fake, key_store()).unwrap().unwrap();

    let again = get_telegram_runtime(&fake, key_store()).unwrap().unwrap();
    assert!(Arc::ptr_eq(&again.account, &first.account));
    first.account.start_qr_login().await.unwrap();
    assert!(directory.path().join("fake-telegram").join("cloud.json").is_file());
    let elsewhere = Settings {
        fake_telegram_dir: directory.path().join("elsewhere").to_string_lossy().into_owned(),
        ..fake.clone()
    };
    let other = get_telegram_runtime(&elsewhere, key_store()).unwrap().unwrap();
    assert!(!Arc::ptr_eq(&other.account, &first.account));
    reset_telegram_runtime();
    let fresh = get_telegram_runtime(&fake, key_store()).unwrap().unwrap();
    assert!(!Arc::ptr_eq(&fresh.account, &first.account));
    reset_telegram_runtime();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dev_route_approves_pending_fake_logins() {
    let _cache = fresh_runtime_cache();
    let directory = tempfile::tempdir().unwrap();
    let fake = settings(directory.path(), "fake");
    let runtime = get_telegram_runtime(&fake, key_store()).unwrap().unwrap();
    let client = app(fake);

    let (status, body) = call(&client, "POST", "/api/dev/fake-telegram/approve-login").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse(&body), json!({"approved": 0}));

    // Auto-approval needs 2 s of waiting, so a fresh token is still pending until the route approves it.
    runtime.account.start_qr_login().await.unwrap();
    assert_eq!(runtime.account.status().await.unwrap().step, LoginStep::QrPending);
    let (status, body) = call(&client, "POST", "/api/dev/fake-telegram/approve-login").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse(&body), json!({"approved": 1}));
    assert!(runtime.account.status().await.unwrap().authorized());
    reset_telegram_runtime();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dev_route_is_hidden_unless_fake_outside_production() {
    let _cache = fresh_runtime_cache();
    for (backend, environment) in [
        ("local", None),
        ("telegram", None),
        ("local", Some("production")),
        ("fake", Some("production")),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut configured = settings(directory.path(), backend);
        if let Some(environment) = environment {
            configured.environment = environment.to_owned();
        }
        let client = app(configured);

        let (status, body) = call(&client, "POST", "/api/dev/fake-telegram/approve-login").await;

        assert_eq!(status, StatusCode::NOT_FOUND, "{backend} {environment:?}");
        assert_eq!(parse(&body), json!({"detail": "Not Found"}));
        let (status, schema) = call(&client, "GET", "/openapi.json").await;
        assert_eq!(status, StatusCode::OK);
        assert!(!schema.contains("/api/dev/fake-telegram/approve-login"));
        reset_telegram_runtime();
    }
}

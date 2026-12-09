//! The desktop security gate (and the request guard's desktop mode keeping its own
//! protection): the desktop app built by `build_desktop_app`, served on loopback,
//! gated by the renderer origin + token and the optional CLI token. The gate's decisions and the websocket handshake
//! are unit-tested in `desktop/security.rs`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use bento_adapters::process_secrets;
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::Settings;

use crate::desktop::launcher::{bind_loopback, build_desktop_app, build_headless_app, serve_on};

const TOKEN: &str = "desktop-test-token-with-more-than-32-characters";
const ORIGIN: &str = "bento://app";
const CLI_TOKEN: &str = "desktop-cli-token-with-more-than-32-characters";

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    let guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    process_secrets::clear();
    guard
}

fn environ(cli_token: Option<&str>) -> HashMap<String, String> {
    let mut environ = HashMap::from([
        ("BENTO_DESKTOP_API_TOKEN".to_string(), TOKEN.to_string()),
        ("BENTO_DESKTOP_ORIGIN".to_string(), ORIGIN.to_string()),
    ]);
    if let Some(token) = cli_token {
        environ.insert("BENTO_DESKTOP_CLI_TOKEN".to_string(), token.to_string());
    }
    environ
}

fn settings(data_dir: &Path, runtime_mode: &str, migrated: bool) -> Settings {
    let settings = Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        storage_backend: "local".to_string(),
        runtime_mode: runtime_mode.to_string(),
        ..Settings::default()
    };
    if migrated {
        std::fs::create_dir_all(data_dir).unwrap();
        bento_infrastructure::db::migrate::run_migrations(&settings).expect("migrations");
    }
    settings
}

fn desktop_app(settings: Settings, environ: &HashMap<String, String>) -> Result<axum::Router, String> {
    let services = Arc::new(Services::new(settings.clone()).expect("services"));
    build_desktop_app(Arc::new(settings), services, environ)
}

/// A running server and a client for it.
struct Served {
    base: String,
    client: reqwest::Client,
    stop: CancellationToken,
}

impl Served {
    async fn start(app: axum::Router) -> Self {
        let listener = bind_loopback("127.0.0.1").expect("bind");
        let port = listener.local_addr().unwrap().port();
        let stop = CancellationToken::new();
        tokio::spawn(serve_on(listener, app, stop.clone()));
        Self {
            base: format!("http://127.0.0.1:{port}"),
            client: reqwest::Client::new(),
            stop,
        }
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (u16, HashMap<String, String>, String) {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut request = self.client.request(method, format!("{}{path}", self.base));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.expect("response");
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    value.to_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        (status, headers, response.text().await.unwrap_or_default())
    }

    async fn status(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> u16 {
        self.send(method, path, headers, None).await.0
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

#[test]
fn desktop_mode_refuses_to_start_without_per_launch_credentials() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let error = desktop_app(settings(dir.path(), "desktop", false), &HashMap::new()).unwrap_err();
    assert!(error.contains("BENTO_DESKTOP_API_TOKEN"), "{error}");
}

#[tokio::test]
async fn desktop_mode_keeps_its_own_protection() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let served = Served::start(desktop_app(settings(dir.path(), "desktop", true), &environ(None)).unwrap()).await;
    let auth = bearer(TOKEN);
    for extra in [None, Some(("x-bento-client", "web"))] {
        let mut headers = vec![("origin", ORIGIN), ("authorization", auth.as_str())];
        headers.extend(extra);
        assert_eq!(
            served.status("POST", "/api/pairing/host", &headers).await,
            503,
            "{extra:?}"
        );
    }
    assert_eq!(
        served
            .status("POST", "/api/pairing/host", &[("x-bento-client", "web")])
            .await,
        403
    );
}

#[tokio::test]
async fn desktop_api_requires_exact_origin_and_bearer_on_every_route() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let served = Served::start(desktop_app(settings(dir.path(), "desktop", true), &environ(None)).unwrap()).await;
    let auth = bearer(TOKEN);
    assert_eq!(served.status("GET", "/api/health", &[]).await, 403);
    assert_eq!(served.status("GET", "/api/health", &[("origin", ORIGIN)]).await, 401);
    let hostile = [("origin", "bento://hostile"), ("authorization", auth.as_str())];
    assert_eq!(served.status("GET", "/api/health", &hostile).await, 403);
    let incorrect = [("origin", ORIGIN), ("authorization", "Bearer incorrect")];
    assert_eq!(served.status("GET", "/api/health", &incorrect).await, 401);
    let good = [("origin", ORIGIN), ("authorization", auth.as_str())];
    assert_eq!(served.status("GET", "/api/health", &good).await, 200);
}

#[tokio::test]
async fn desktop_preflight_accepts_only_the_configured_origin() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let served = Served::start(desktop_app(settings(dir.path(), "desktop", true), &environ(None)).unwrap()).await;
    let headers = [
        ("origin", ORIGIN),
        ("access-control-request-method", "GET"),
        ("access-control-request-headers", "authorization"),
    ];
    let (status, response_headers, _) = served.send("OPTIONS", "/api/health", &headers, None).await;
    assert_eq!(status, 200);
    assert_eq!(response_headers["access-control-allow-origin"], ORIGIN);
    let hostile = [
        ("origin", "bento://hostile"),
        ("access-control-request-method", "GET"),
        ("access-control-request-headers", "authorization"),
    ];
    assert_eq!(served.status("OPTIONS", "/api/health", &hostile).await, 400);
}

#[tokio::test]
async fn authenticated_readiness_reports_only_fixed_runtime_metadata() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(&dir.path().join("data"), "desktop", true);
    let version = settings.app_version.clone();
    let served = Served::start(desktop_app(settings, &environ(None)).unwrap()).await;
    let auth = bearer(TOKEN);
    let (status, _, text) = served
        .send(
            "GET",
            "/api/desktop/readiness",
            &[("origin", ORIGIN), ("authorization", auth.as_str())],
            None,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"status": "ready", "version": version})
    );
    assert!(!text.contains(&dir.path().to_string_lossy().into_owned()));
    assert!(!text.contains(TOKEN));
}

#[tokio::test]
async fn readiness_stays_unavailable_until_database_is_migrated() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let served =
        Served::start(desktop_app(settings(&dir.path().join("data"), "desktop", false), &environ(None)).unwrap()).await;
    let auth = bearer(TOKEN);
    let (status, _, text) = served
        .send(
            "GET",
            "/api/desktop/readiness",
            &[("origin", ORIGIN), ("authorization", auth.as_str())],
            None,
        )
        .await;
    assert_eq!(status, 503);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"status": "starting", "code": "database_not_migrated"})
    );
}

#[tokio::test]
async fn headless_mode_keeps_existing_unauthenticated_contract() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path(), "headless", false);
    let services = Arc::new(Services::new(settings.clone()).expect("services"));
    let app = build_headless_app(Arc::new(settings), services, HashMap::new()).unwrap();
    let served = Served::start(app).await;
    assert_eq!(served.status("GET", "/api/health", &[]).await, 200);
}

#[tokio::test]
async fn desktop_token_is_read_from_the_process_private_holder() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let mut env = environ(None);
    process_secrets::adopt_environment_secrets(["BENTO_DESKTOP_API_TOKEN"], Some(&mut env));
    let app = desktop_app(settings(dir.path(), "desktop", true), &env);
    process_secrets::clear();
    let served = Served::start(app.unwrap()).await;
    let auth = bearer(TOKEN);
    assert_eq!(served.status("GET", "/api/health", &[("origin", ORIGIN)]).await, 401);
    assert_eq!(
        served
            .status(
                "GET",
                "/api/health",
                &[("origin", ORIGIN), ("authorization", auth.as_str())]
            )
            .await,
        200
    );
}

#[tokio::test]
async fn cli_token_is_accepted_only_without_an_origin() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let served =
        Served::start(desktop_app(settings(dir.path(), "desktop", true), &environ(Some(CLI_TOKEN))).unwrap()).await;
    let cli = bearer(CLI_TOKEN);
    let renderer = bearer(TOKEN);
    assert_eq!(
        served
            .status("GET", "/api/health", &[("authorization", cli.as_str())])
            .await,
        200
    );
    let (status, _, text) = served
        .send(
            "POST",
            "/api/drive/folders/ensure",
            &[("authorization", cli.as_str())],
            Some(json!({"path": "/CLI"})),
        )
        .await;
    assert_eq!(status, 200, "{text}");
    for origin in [ORIGIN, "bento://hostile", "null"] {
        let (status, _, text) = served
            .send(
                "GET",
                "/api/health",
                &[("authorization", cli.as_str()), ("origin", origin)],
                None,
            )
            .await;
        assert_eq!(status, 403, "{origin}");
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap()["detail"]["code"],
            "desktop_origin_rejected"
        );
    }
    let (status, headers, _) = served.send("GET", "/api/health", &[], None).await;
    assert_eq!(status, 401);
    assert_eq!(headers["www-authenticate"], "Bearer");
    assert_eq!(
        served
            .status("GET", "/api/health", &[("authorization", "Bearer incorrect")])
            .await,
        401
    );
    // The renderer token is not valid without its exact origin.
    assert_eq!(
        served
            .status("GET", "/api/health", &[("authorization", renderer.as_str())])
            .await,
        401
    );
    // The renderer path is unchanged.
    let good = [("origin", ORIGIN), ("authorization", renderer.as_str())];
    assert_eq!(served.status("GET", "/api/health", &good).await, 200);
    assert_eq!(served.status("GET", "/api/health", &[("origin", ORIGIN)]).await, 401);
}

#[tokio::test]
async fn without_cli_token_requests_without_origin_stay_rejected() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let served = Served::start(desktop_app(settings(dir.path(), "desktop", true), &environ(None)).unwrap()).await;
    let cli = bearer(CLI_TOKEN);
    let renderer = bearer(TOKEN);
    assert_eq!(
        served
            .status("GET", "/api/health", &[("authorization", cli.as_str())])
            .await,
        403
    );
    assert_eq!(
        served
            .status("GET", "/api/health", &[("authorization", renderer.as_str())])
            .await,
        403
    );
}

#[test]
fn short_cli_token_refuses_to_start() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let error = desktop_app(settings(dir.path(), "desktop", false), &environ(Some("short"))).unwrap_err();
    assert!(error.contains("BENTO_DESKTOP_CLI_TOKEN"), "{error}");
}

#[tokio::test]
async fn cli_token_is_read_from_the_process_private_holder() {
    let _lock = lock();
    let dir = tempfile::tempdir().unwrap();
    let mut env = HashMap::from([("BENTO_DESKTOP_CLI_TOKEN".to_string(), CLI_TOKEN.to_string())]);
    process_secrets::adopt_environment_secrets(["BENTO_DESKTOP_CLI_TOKEN"], Some(&mut env));
    let app = desktop_app(settings(dir.path(), "desktop", true), &environ(None));
    process_secrets::clear();
    let served = Served::start(app.unwrap()).await;
    let cli = bearer(CLI_TOKEN);
    assert_eq!(
        served
            .status("GET", "/api/health", &[("authorization", cli.as_str())])
            .await,
        200
    );
}

//! The headless guard on the real app (loopback `Host` only, the
//! `X-Bento-Client: web` header on unsafe methods, the optional API token). The guard's units and its websocket
//! handling are covered by `request_guard.rs` tests (`host_parsing`, `api_token_on_websockets`, ...).

mod common;

use std::collections::HashMap;

use bento_adapters::process_secrets;
use bento_http::main_module::{CreateAppError, CreateAppOptions, create_app};
use common::{App, local_settings, serial};
use std::sync::Arc;

const WEB_ORIGIN: &str = "http://127.0.0.1:5173";
/// Local mode answers 503 `telegram_not_configured` once past the guard.
const POST_PATH: &str = "/api/pairing/host";
const API_TOKEN: &str = "headless-api-token-with-more-than-32-chars";

fn environ(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// The app without the default client header.
fn bare(dir: &std::path::Path, env: HashMap<String, String>) -> App {
    App::with_environ(local_settings(dir), env).without_default_headers()
}

#[tokio::test]
async fn unsafe_methods_need_the_web_client_header() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = bare(dir.path(), HashMap::new());
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let response = app.call(method, POST_PATH).send().await;
        assert_eq!(response.code(), 403, "{method}");
        let error = &response.json()["error"];
        assert_eq!(error["code"], "csrf_header_missing", "{method}");
        assert!(error["request_id"].as_str().is_some_and(|id| !id.is_empty()));
    }
    let other = app
        .call("POST", POST_PATH)
        .header("x-bento-client", "other")
        .send()
        .await;
    assert_eq!(other.code(), 403);
    let allowed = app.call("POST", POST_PATH).header("x-bento-client", "web").send().await;
    allowed.expect_error(503, "telegram_not_configured");
    assert_eq!(app.get("/api/health").await.code(), 200);
    assert!([200, 405].contains(&app.head("/api/health").await.code()));
}

#[tokio::test]
async fn loopback_hosts_are_allowed() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(local_settings(dir.path()));
    for host in [
        "127.0.0.1:8000",
        "localhost:5173",
        "LOCALHOST",
        "[::1]:8000",
        "[::1]",
        "127.0.0.1",
    ] {
        assert_eq!(
            app.call("GET", "/api/health").header("host", host).send().await.code(),
            200,
            "{host}"
        );
        assert_eq!(
            app.call("POST", POST_PATH).header("host", host).send().await.code(),
            503,
            "{host}"
        );
    }
}

#[tokio::test]
async fn other_hosts_are_rejected_even_for_reads() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(local_settings(dir.path()));
    for host in [
        "evil.example",
        "evil.example:8000",
        "127.0.0.1.evil.example",
        "localhost.",
        "0.0.0.0:8000",
    ] {
        for (method, path) in [("GET", "/api/health"), ("POST", POST_PATH)] {
            let response = app.call(method, path).header("host", host).send().await;
            assert_eq!(response.code(), 400, "{method} {host}");
            assert_eq!(response.error_code(), "host_not_allowed", "{method} {host}");
        }
    }
}

#[tokio::test]
async fn extra_hosts_come_from_the_environment() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::with_environ(
        local_settings(dir.path()),
        environ(&[("BENTO_ALLOWED_HOSTS", " nas.local , Bento.Home:8000,,")]),
    );
    for host in ["nas.local", "nas.local:8000", "bento.home:9000"] {
        assert_eq!(
            app.call("GET", "/api/health").header("host", host).send().await.code(),
            200,
            "{host}"
        );
    }
    let other = app
        .call("GET", "/api/health")
        .header("host", "other.local")
        .send()
        .await;
    assert_eq!(other.code(), 400);
}

#[tokio::test]
async fn rejections_keep_cors_headers_for_the_web_origin() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = bare(dir.path(), HashMap::new());
    let preflight = app
        .call("OPTIONS", POST_PATH)
        .header("origin", WEB_ORIGIN)
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", "content-type,x-bento-client")
        .send()
        .await;
    assert_eq!(preflight.code(), 200);
    assert!(
        preflight
            .header("access-control-allow-headers")
            .unwrap()
            .to_lowercase()
            .contains("x-bento-client")
    );
    let rejected = app.call("POST", POST_PATH).header("origin", WEB_ORIGIN).send().await;
    assert_eq!(rejected.code(), 403);
    assert_eq!(
        rejected.header("access-control-allow-origin").as_deref(),
        Some(WEB_ORIGIN)
    );
    let foreign = app
        .call("OPTIONS", POST_PATH)
        .header("origin", "https://evil.example")
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", "x-bento-client")
        .send()
        .await;
    assert!(foreign.header("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn desktop_mode_without_its_gate_refuses_to_start() {
    // Desktop mode never falls back to the headless guard.
    // The desktop gate itself is exercised in bento-cli (`cli_tests::cli_desktop_security`).
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let settings = bento_infrastructure::settings::Settings {
        runtime_mode: "desktop".to_string(),
        ..local_settings(dir.path())
    };
    let result = create_app(
        Some(Arc::new(settings)),
        CreateAppOptions {
            guard_environ: Some(HashMap::new()),
            ..Default::default()
        },
    );
    assert!(matches!(result, Err(CreateAppError::DesktopIntegrationMissing)));
}

#[tokio::test]
async fn api_token_is_required_on_every_request_when_set() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::with_environ(local_settings(dir.path()), environ(&[("BENTO_API_TOKEN", API_TOKEN)]));
    let wrong_basic = format!("Basic {API_TOKEN}");
    let longer = format!("Bearer {API_TOKEN}x");
    for (method, path) in [("GET", "/api/health"), ("POST", POST_PATH)] {
        for authorization in [
            None,
            Some("Bearer wrong"),
            Some(wrong_basic.as_str()),
            Some(longer.as_str()),
            Some("Bearer"),
        ] {
            let mut call = app.call(method, path);
            if let Some(value) = authorization {
                call = call.header("authorization", value);
            }
            let response = call.send().await;
            assert_eq!(response.code(), 401, "{method} {authorization:?}");
            assert_eq!(response.header("www-authenticate").as_deref(), Some("Bearer"));
            let error = &response.json()["error"];
            assert_eq!(error["code"], "api_token_required");
            assert!(error["request_id"].as_str().is_some_and(|id| !id.is_empty()));
        }
    }
    let ok = app
        .call("GET", "/api/health")
        .header("authorization", &format!("Bearer {API_TOKEN}"))
        .send()
        .await;
    assert_eq!(ok.code(), 200);
}

#[tokio::test]
async fn valid_api_token_replaces_the_csrf_header() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::with_environ(local_settings(dir.path()), environ(&[("BENTO_API_TOKEN", API_TOKEN)]))
        .without_default_headers();
    let response = app
        .call("POST", POST_PATH)
        .header("authorization", &format!("Bearer {API_TOKEN}"))
        .send()
        .await;
    response.expect_error(503, "telegram_not_configured");
    let lower = app
        .call("POST", POST_PATH)
        .header("authorization", &format!("bearer {API_TOKEN}"))
        .send()
        .await;
    assert_eq!(lower.code(), 503);
}

#[tokio::test]
async fn api_token_does_not_bypass_the_host_check() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::with_environ(local_settings(dir.path()), environ(&[("BENTO_API_TOKEN", API_TOKEN)]));
    let response = app
        .call("GET", "/api/health")
        .header("authorization", &format!("Bearer {API_TOKEN}"))
        .header("host", "evil.example")
        .send()
        .await;
    response.expect_error(400, "host_not_allowed");
}

#[tokio::test]
async fn api_token_short_values_fail_closed_and_blank_means_unset() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let result = create_app(
        Some(Arc::new(local_settings(dir.path()))),
        CreateAppOptions {
            guard_environ: Some(environ(&[("BENTO_API_TOKEN", "too-short")])),
            ..Default::default()
        },
    );
    match result {
        Err(CreateAppError::Guard(error)) => assert!(error.to_string().contains("BENTO_API_TOKEN")),
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("a short token must fail closed"),
    }
    let blank = App::with_environ(local_settings(dir.path()), environ(&[("BENTO_API_TOKEN", "   ")]));
    assert_eq!(blank.get("/api/health").await.code(), 200);
}

#[tokio::test]
async fn api_token_from_the_process_private_holder() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    process_secrets::clear();
    let mut env = environ(&[("BENTO_API_TOKEN", API_TOKEN)]);
    process_secrets::adopt_environment_secrets(["BENTO_API_TOKEN"], Some(&mut env));
    assert!(env.is_empty(), "the token moved out of the environment");
    let app = App::with_environ(local_settings(dir.path()), env);
    process_secrets::clear();
    assert_eq!(app.get("/api/health").await.code(), 401);
    let ok = app
        .call("GET", "/api/health")
        .header("authorization", &format!("Bearer {API_TOKEN}"))
        .send()
        .await;
    assert_eq!(ok.code(), 200);
}

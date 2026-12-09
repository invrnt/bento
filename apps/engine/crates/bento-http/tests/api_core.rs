mod common;

use std::collections::HashSet;

use bento_adapters::db::engine::{create_session_factory, sqlite_url};
use bento_adapters::repositories::change_signatures::SQLiteChangeSignatures;
use bento_domain::events::ChangeTopic;
use bento_infrastructure::settings::Settings;
use common::{App, Part, local_settings, migrated_local_settings, serial};
use serde_json::{Value, json};

#[tokio::test]
async fn health_route_reports_local_mode() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(local_settings(dir.path()));
    let response = app.get("/api/health").await;
    assert_eq!(response.code(), 200);
    assert_eq!(
        response.json(),
        json!({"status": "ok", "storage_backend": "local", "telegram_configured": false})
    );
}

#[tokio::test]
async fn cors_allows_the_configured_web_port() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(Settings {
        web_port: 5174,
        ..local_settings(dir.path())
    });
    let allowed = app
        .call("OPTIONS", "/api/health")
        .header("origin", "http://127.0.0.1:5174")
        .header("access-control-request-method", "GET")
        .send()
        .await;
    let blocked = app
        .call("OPTIONS", "/api/health")
        .header("origin", "http://127.0.0.1:5173")
        .header("access-control-request-method", "GET")
        .send()
        .await;
    assert_eq!(
        allowed.header("access-control-allow-origin").as_deref(),
        Some("http://127.0.0.1:5174")
    );
    assert!(blocked.header("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn events_stream_is_sse_and_validates_topics() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(migrated_local_settings(dir.path()));
    let response = app
        .call("GET", "/api/events")
        .query(&[("topics", "library,jobs"), ("max_seconds", "1")])
        .send()
        .await;
    assert_eq!(response.code(), 200);
    assert!(
        response
            .header("content-type")
            .unwrap()
            .starts_with("text/event-stream")
    );
    assert_eq!(response.header("cache-control").as_deref(), Some("no-store"));
    let body = response.text();
    assert!(body.starts_with("retry: 3000\n\n"), "{body}");
    let blocks: Vec<&str> = body.split("\n\n").filter(|block| block.starts_with("event:")).collect();
    let (event, data) = blocks[0].split_once('\n').unwrap();
    assert_eq!(event, "event: ready");
    let data: Value = serde_json::from_str(data.strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!(data, json!({"topics": ["jobs", "library"]}));

    let bad = app
        .call("GET", "/api/events")
        .query(&[("topics", "weather")])
        .send()
        .await;
    bad.expect_error(400, "validation_failed");
}

#[tokio::test]
async fn signatures_move_when_the_library_and_jobs_change() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let settings = migrated_local_settings(dir.path());
    let app = App::new(settings);
    app.get("/api/drive/items").await;
    // The app's library database, read from its file like any other process would.
    let database = create_session_factory(&sqlite_url(dir.path().join("db").join("bento.sqlite3"))).unwrap();
    let signatures = SQLiteChangeSignatures::new(database);
    let topics: HashSet<ChangeTopic> = [
        ChangeTopic::Library,
        ChangeTopic::Jobs,
        ChangeTopic::Imports,
        ChangeTopic::Sync,
    ]
    .into_iter()
    .collect();
    let before = signatures.signatures(&topics).await.unwrap();
    app.call("POST", "/api/assets/upload")
        .multipart(&[Part::file("file", "a.txt", "text/plain", b"hello")])
        .send()
        .await
        .expect(200);
    let after = signatures.signatures(&topics).await.unwrap();
    assert_ne!(after[&ChangeTopic::Library], before[&ChangeTopic::Library]);
    assert_eq!(after[&ChangeTopic::Imports], before[&ChangeTopic::Imports]);
    app.post_json("/api/drive/folders", json!({"name": "Docs"}))
        .await
        .expect(200);
    let last = signatures.signatures(&topics).await.unwrap();
    assert_ne!(last[&ChangeTopic::Library], after[&ChangeTopic::Library]);
}

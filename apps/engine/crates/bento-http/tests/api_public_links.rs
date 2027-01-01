//! Public links over HTTP (`docs/api/public-links-contract.md`): the engine seals the photo, a stand-in share
//! service on loopback stores the envelope, and the list and delete routes follow.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{delete, post};
use serde_json::{Value, json};

use bento_infrastructure::settings::Settings;
use common::{App, Part, fake_settings, serial};

const LINK_ID: &str = "AbCdEfGhIjKlMnOp";
const DELETE_TOKEN: &str = "dddddddddddddddddddddddddddddddddddddddddd0";

#[derive(Default)]
struct Seen {
    envelope: Option<Vec<u8>>,
    ttl_days: Option<String>,
    deleted_with: Option<String>,
}

type Shared = Arc<Mutex<Seen>>;

async fn create(
    State(seen): State<Shared>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> impl IntoResponse {
    let mut seen = seen.lock().unwrap();
    seen.envelope = Some(body.to_vec());
    seen.ttl_days = query.get("ttl_days").cloned();
    (
        StatusCode::CREATED,
        axum::Json(json!({
            "id": LINK_ID,
            "delete_token": DELETE_TOKEN,
            "expires_at": "2099-01-08T10:00:00.000Z",
            "size": body.len(),
        })),
    )
}

async fn remove(State(seen): State<Shared>, UrlPath(id): UrlPath<String>, headers: HeaderMap) -> StatusCode {
    assert_eq!(id, LINK_ID);
    seen.lock().unwrap().deleted_with = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    StatusCode::NO_CONTENT
}

/// A loopback stand-in for the site's share API; returns its origin.
async fn share_service(seen: Shared) -> String {
    let router = Router::new()
        .route("/api/share/v1/links", post(create))
        .route("/api/share/v1/links/{id}", delete(remove))
        .with_state(seen);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    origin
}

fn settings(root: &Path, site: &str) -> Settings {
    let settings = Settings {
        public_site_url: site.to_string(),
        ..fake_settings(&root.join("data"), &root.join("cloud"))
    };
    common::migrate(&settings);
    settings
}

async fn upload_photo(app: &App) -> String {
    let jpeg = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/blue-4x4.jpg")).unwrap();
    let asset: Value = app
        .call("POST", "/api/assets/upload")
        .multipart(&[
            Part::file("file", "playa.jpg", "image/jpeg", &jpeg),
            Part::text("mode", "photos"),
        ])
        .send()
        .await
        .expect(200);
    asset["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn links_are_hidden_without_a_share_service() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(settings(dir.path(), ""));

    let listed: Value = app.call("GET", "/api/public-links").send().await.expect(200);
    assert_eq!(listed, json!({ "available": false, "items": [] }));
}

#[tokio::test]
async fn creates_lists_and_deletes_a_sealed_link() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let seen = Shared::default();
    let site = share_service(seen.clone()).await;
    let app = App::new(settings(dir.path(), &site));
    let asset_id = upload_photo(&app).await;

    let created: Value = app
        .call("POST", &format!("/api/assets/{asset_id}/public-links"))
        .json(json!({ "quality": "original", "ttl_days": 1, "lang": "en" }))
        .send()
        .await
        .expect(201);

    assert_eq!(created["id"], LINK_ID);
    assert_eq!(created["asset_id"], asset_id);
    assert_eq!(created["quality"], "original");
    assert!(
        created.get("delete_token").is_none(),
        "the delete token stays in the engine"
    );
    let url = created["url"].as_str().unwrap();
    let key = url
        .strip_prefix(&format!("{site}/en/s/{LINK_ID}#"))
        .expect("link on the English page");
    assert_eq!(key.len(), 43);

    let (envelope, ttl) = {
        let seen = seen.lock().unwrap();
        (seen.envelope.clone().unwrap(), seen.ttl_days.clone())
    };
    assert_eq!(ttl.as_deref(), Some("1"));
    assert_eq!(envelope[0], 1, "envelope version");
    let jpeg = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/blue-4x4.jpg")).unwrap();
    assert!(
        !envelope
            .windows(jpeg.len().min(32))
            .any(|window| window == &jpeg[..jpeg.len().min(32)]),
        "the service only ever sees ciphertext"
    );

    let listed: Value = app
        .call("GET", "/api/public-links")
        .query(&[("asset_id", &asset_id)])
        .send()
        .await
        .expect(200);
    assert_eq!(listed["available"], true);
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["url"], url);

    let deleted = app.delete(&format!("/api/public-links/{LINK_ID}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(
        seen.lock().unwrap().deleted_with.as_deref(),
        Some(format!("Bearer {DELETE_TOKEN}").as_str())
    );
    let listed: Value = app.call("GET", "/api/public-links").send().await.expect(200);
    assert_eq!(listed["items"], json!([]));
}

#[tokio::test]
async fn rejects_files_that_are_not_photos() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let site = share_service(Shared::default()).await;
    let app = App::new(settings(dir.path(), &site));
    let document: Value = app
        .call("POST", "/api/assets/upload")
        .multipart(&[Part::file("file", "notes.txt", "text/plain", b"hello")])
        .send()
        .await
        .expect(200);
    let id = document["id"].as_str().unwrap();

    let response = app
        .call("POST", &format!("/api/assets/{id}/public-links"))
        .json(json!({ "quality": "standard", "ttl_days": 7, "lang": "es" }))
        .send()
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{}", response.text());
    assert_eq!(response.json()["error"]["code"], "public_link_photos_only");
}

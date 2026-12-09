//! The local-storage release smoke journey against the real `bento-sidecar` (migrate + API, worker held off).
//!
//! Settings, upload, drive, search, download, folders,
//! photos timeline and favorite, jobs, reindex and the manifest journal.

mod e2e_support;

use e2e_support::*;
use reqwest::Method;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_release_critical_journey() {
    let root = tempfile::tempdir().unwrap();
    let mut device = Device::new(
        "smoke",
        root.path().join("device"),
        root.path().join("unused-fake-telegram"),
        String::new(),
        DeviceOptions {
            storage_backend: "local".into(),
            ..DeviceOptions::default()
        },
    );
    device.start(false).await;

    let settings = device.get("/settings").await;
    assert_eq!(settings["storage_backend"], "local");
    assert_eq!(settings["telegram_enabled"], false);
    assert_eq!(settings["worker_concurrency"], 1);

    let document = device
        .upload("factura-smoke.txt", b"factura smoke local", "text/plain", "drive")
        .await;
    let document_id = s(&document["id"]);

    let has_asset = |items: &[Value], id: &str| {
        items
            .iter()
            .any(|item| item["type"] == "asset" && item["asset"]["id"] == id)
    };
    assert!(has_asset(&device.drive_items(None).await, &document_id));

    let search = device
        .get_query("/search", &[("q", "factura-smoke"), ("limit", "10")])
        .await;
    assert!(
        items(&search)
            .iter()
            .any(|item| item["asset_id"] == document_id.as_str()),
        "{search}"
    );

    assert_eq!(device.download(&document_id).await, b"factura smoke local");

    let folder = device.post("/drive/folders", json!({"name": "Smoke Folder"})).await;
    let folder_id = s(&folder["id"]);
    device
        .patch(
            &format!("/drive/folders/{folder_id}"),
            json!({"name": "Smoke Folder Renamed"}),
        )
        .await;
    device
        .post(
            &format!("/drive/items/{document_id}/move"),
            json!({"folder_id": folder_id}),
        )
        .await;
    assert!(has_asset(&device.drive_items(Some(&folder_id)).await, &document_id));

    let photo = device
        .upload("foto-smoke.jpg", &photo_bytes(), "image/jpeg", "photos")
        .await;
    let photo_id = s(&photo["id"]);
    assert!(device.timeline_ids().await.contains(&photo_id));
    let favorite = device
        .post(&format!("/photos/{photo_id}/favorite"), json!({"favorite": true}))
        .await;
    assert_eq!(favorite["favorite"], true);

    let jobs = items(&device.get("/jobs").await);
    assert!(
        jobs.iter()
            .any(|job| job["asset_id"] == photo_id.as_str() && job["type"] == "thumbnail")
    );
    let reindex = device
        .request(Method::POST, "/admin/reindex", None, &[200])
        .await
        .json();
    assert_eq!(reindex["enqueued"], 1, "{reindex}");

    let manifest = device.data_dir().join("journal").join("manifest-events.jsonl");
    let events: Vec<Value> = std::fs::read_to_string(&manifest)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "asset_created" && event["entity_id"] == document_id.as_str())
    );
    assert!(events.iter().any(|event| event["type"] == "blob_stored"));
}

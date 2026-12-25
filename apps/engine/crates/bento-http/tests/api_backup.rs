//! The backup API (all but the suggestions test, which sets `HOME` for the whole
//! process and so has its own binary, `api_backup_suggestions.rs`).

mod common;

use std::path::Path;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use bento_application::backup::BACKUP_UPLOAD_BATCH;
use common::{App, migrated_local_settings, serial};

/// A migrated local-storage app over `<root>/data`.
fn client(root: &Path) -> App {
    App::new(migrated_local_settings(&root.join("data")))
}

fn ids(body: &Value) -> Vec<Value> {
    common::items(body).iter().map(|item| item["id"].clone()).collect()
}

#[tokio::test]
async fn backup_sources_crud_and_validation() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let client = client(root);
    let folder = root.join("Imágenes");
    std::fs::create_dir(&folder).unwrap();

    let body = client
        .post_json("/api/backup/sources", json!({"path": folder}))
        .await
        .expect(200);
    assert_eq!(
        common::keys(&body),
        [
            "bucket_id",
            "bucket_kind",
            "bytes_pending",
            "enabled",
            "error",
            "files_done",
            "files_pending",
            "files_total",
            "id",
            "kind",
            "label",
            "last_scan_at",
            "one_shot",
            "path",
            "since_ms",
            "space_ended_files",
            "space_id",
            "state",
        ]
    );
    assert_eq!(body["space_id"], "personal");
    assert_eq!(body["space_ended_files"], 0);
    assert_eq!(body["kind"], "folder");
    assert!(body["bucket_id"].is_null());
    assert_eq!(body["one_shot"], false);
    assert_eq!(body["label"], "Imágenes");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["state"], "scanning");

    let data_dir = client.data_dir();
    let filesystem_root = data_dir.ancestors().last().unwrap().to_string_lossy().into_owned();
    for (path, reason) in [
        (folder.to_string_lossy().into_owned(), "duplicate"),
        (root.to_string_lossy().into_owned(), "overlap"),
        (root.join("nope").to_string_lossy().into_owned(), "not_found"),
        (data_dir.to_string_lossy().into_owned(), "inside_data_dir"),
        ("relative/dir".to_string(), "not_absolute"),
        (filesystem_root, "filesystem_root"),
    ] {
        let rejected = client.post_json("/api/backup/sources", json!({"path": path})).await;
        let error = rejected.expect_error(400, "backup_source_invalid");
        assert_eq!(error["error"]["details"], json!({"reason": reason}), "{path}");
    }

    let id = body["id"].as_str().unwrap();
    let source = format!("/api/backup/sources/{id}");
    let patched = client
        .patch_json(&source, json!({"enabled": false, "label": "Fotos"}))
        .await
        .expect(200);
    assert_eq!(patched["enabled"], false);
    assert_eq!(patched["label"], "Fotos");
    assert_eq!(patched["state"], "paused");
    let since = client
        .patch_json(&source, json!({"since_ms": 1_700_000_000_000_i64}))
        .await
        .expect(200);
    assert_eq!(since["since_ms"], 1_700_000_000_000_i64);
    assert_eq!(since["label"], "Fotos");
    let cleared = client.patch_json(&source, json!({"since_ms": null})).await.expect(200);
    assert!(cleared["since_ms"].is_null());
    assert_eq!(client.patch_json(&source, json!({"since_ms": -1})).await.code(), 422);
    assert_eq!(
        client.post(&format!("{source}/scan")).await.expect(200)["id"],
        json!(id)
    );
    assert_eq!(ids(&client.get("/api/backup/sources").await.expect(200)), [json!(id)]);
    assert_eq!(client.delete(&source).await.expect(200), json!({"removed": true}));
    assert_eq!(
        client.get("/api/backup/sources").await.expect(200),
        json!({"items": []})
    );
    client
        .delete("/api/backup/sources/bsrc_missing")
        .await
        .expect_error(404, "backup_source_not_found");
}

#[tokio::test]
async fn backup_policy_and_power() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let client = client(dir.path());

    assert_eq!(
        client.get("/api/backup/policy").await.expect(200),
        json!({
            "paused": false,
            "pause_on_battery": true,
            "bandwidth_limit_kbps": 0,
            "on_battery": false,
            "effective_paused": false,
            "camera_auto": true,
            "include_videos": true,
        })
    );
    let on_battery = client
        .post_json("/api/backup/power", json!({"on_battery": true}))
        .await
        .expect(200);
    assert_eq!(on_battery["on_battery"], true);
    assert_eq!(on_battery["effective_paused"], true);
    let patched = client
        .patch_json(
            "/api/backup/policy",
            json!({"pause_on_battery": false, "bandwidth_limit_kbps": 2048}),
        )
        .await
        .expect(200);
    assert_eq!(patched["effective_paused"], false);
    assert_eq!(patched["bandwidth_limit_kbps"], 2048);
    let paused = client
        .patch_json("/api/backup/policy", json!({"paused": true}))
        .await
        .expect(200);
    assert_eq!(paused["effective_paused"], true);
    assert_eq!(
        client
            .patch_json("/api/backup/policy", json!({"bandwidth_limit_kbps": -1}))
            .await
            .code(),
        422
    );
    let flags = client
        .patch_json(
            "/api/backup/policy",
            json!({"camera_auto": false, "include_videos": false}),
        )
        .await
        .expect(200);
    assert_eq!(
        (flags["camera_auto"].clone(), flags["include_videos"].clone()),
        (json!(false), json!(false))
    );
    assert_eq!(
        client.get("/api/backup/policy").await.expect(200)["include_videos"],
        false
    );
    let values = client.get("/api/settings/values").await.expect(200)["values"].clone();
    assert_eq!(values["backup_bandwidth_limit_kbps"]["value"], 2048);
    assert_eq!(values["backup_pause_on_battery"]["value"], false);
}

#[tokio::test]
async fn import_once_scans_uploads_and_removes_the_source() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let client = client(dir.path());
    let folder = dir.path().join("USB");
    std::fs::create_dir_all(folder.join("viaje")).unwrap();
    let note = folder.join("viaje").join("nota.txt");
    std::fs::write(&note, "hola").unwrap();
    // The service's settle window is fixed, so the file is aged instead.
    let aged = SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&note)
        .unwrap()
        .set_modified(aged)
        .unwrap();

    let source = client
        .post_json("/api/backup/import-once", json!({"path": folder}))
        .await
        .expect(200);
    assert_eq!(source["one_shot"], true);
    assert_eq!(source["label"], "USB");
    let backup = common::pipeline(&client.settings).backup.clone();
    let scanned = backup
        .scan_source(source["id"].as_str().unwrap(), None, false, false)
        .await
        .unwrap();
    assert_eq!(scanned.queued, 1);
    assert_eq!(backup.upload_pending(BACKUP_UPLOAD_BATCH).await.unwrap(), 1);
    // The files stay, the source goes.
    assert_eq!(
        client.get("/api/backup/sources").await.expect(200),
        json!({"items": []})
    );
}

#[tokio::test]
async fn every_backup_route_declares_a_response_model() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let client = client(dir.path());
    let schema = client.get("/openapi.json").await.expect(200);
    let paths = schema["paths"].as_object().unwrap();
    let ok = |operation: &Value| -> Value {
        let responses = &operation["responses"];
        if responses.get("200").is_some() {
            responses["200"].clone()
        } else {
            responses["202"].clone()
        }
    };
    for ((path, method), name) in [
        (("/api/backup/sources", "get"), "BackupSourcesResponse"),
        (("/api/backup/sources", "post"), "BackupSourceResponse"),
        (("/api/backup/import-once", "post"), "BackupSourceResponse"),
        (("/api/backup/suggestions", "get"), "BackupSuggestionsResponse"),
        (("/api/backup/policy", "get"), "BackupPolicyResponse"),
        (("/api/backup/status", "get"), "BackupStatusResponse"),
        (
            ("/api/backup/free-up-space/preview", "get"),
            "FreeUpSpacePreviewResponse",
        ),
    ] {
        let reference = ok(&paths[path][method])["content"]["application/json"]["schema"]["$ref"].clone();
        assert!(
            reference
                .as_str()
                .is_some_and(|value| value.ends_with(&format!("/{name}"))),
            "{path} {method}: {reference}"
        );
    }
    for (path, operations) in paths {
        if path.starts_with("/api/backup/") {
            for (method, operation) in operations.as_object().unwrap() {
                let schema = &ok(operation)["content"]["application/json"]["schema"];
                assert!(schema.get("$ref").is_some(), "{path} {method}");
            }
        }
    }
}

//! Android HTTP additions (imports by fd handle, thumbnail sizes,
//! timeline paging and remote states, offline pins, local storage, job wait reasons) and
//! the exported OpenAPI contract (it covers the Android routes).
//!
//! The Android host is process-wide (`install_android_host`), so the tests of this binary run one at a time and
//! uninstall it when they end. The pairing link form test lives in `api_pairing.rs`.

// Android hands files over as descriptors, which Windows does not have.
#![cfg(unix)]

mod common;

use std::collections::HashMap;
use std::os::fd::IntoRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use serde_json::{Map, Value, json};

use bento_adapters::android::bridge::{BridgeException, TimeZoneBridge};
use bento_adapters::android::conditions::DeviceConditionsBridge;
use bento_adapters::android::content_imports::ContentImportsBridge;
use bento_adapters::android::host::{AndroidBridges, AndroidHost};
use bento_adapters::android::media_tools::MediaToolsBridge;
use bento_adapters::android::notifier::NotifierBridge;
use bento_adapters::db::clock::SystemClock;
use bento_adapters::db::models::format_datetime;
use bento_adapters::media::{SQLiteBlobRefCatalog, SQLiteThumbnailCatalog};
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::storage::cache::CachedBlobSourceMaterializer;
use bento_application::media::MediaProcessingService;
use bento_application::media::service::{BlobSourceMaterializerPort, MaterializedPath};
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::photo_time::format_taken_local;
use bento_domain::storage::BlobRef;
use bento_http::export_openapi::{openapi_schema, render};
use bento_http::routes_content::CONTENT_SECURITY_POLICY;
use bento_infrastructure::services::{get_job_eligibility, get_media_generator, install_android_host};
use bento_infrastructure::settings::Settings;
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use common::{App, Part, exec_sql, local_settings, serial};

// Bridge fakes ------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct FakeContentImports {
    registered: Mutex<HashMap<i64, (PathBuf, String, String)>>,
    next: Mutex<i64>,
}

impl FakeContentImports {
    fn register(&self, path: &Path, display_name: &str, mime_type: &str) -> i64 {
        let mut next = self.next.lock().unwrap();
        *next += 1;
        self.registered.lock().unwrap().insert(
            *next,
            (path.to_path_buf(), display_name.to_string(), mime_type.to_string()),
        );
        *next
    }
}

impl ContentImportsBridge for FakeContentImports {
    fn describe(&self, handle: i64) -> Result<String, BridgeException> {
        let registered = self.registered.lock().unwrap();
        let (path, name, mime) = registered
            .get(&handle)
            .ok_or_else(|| BridgeException::new("not_found", ""))?;
        let size = std::fs::metadata(path).unwrap().len();
        Ok(json!({"display_name": name, "mime_type": mime, "size_bytes": size}).to_string())
    }

    fn adopt(&self, handle: i64) -> Result<i64, BridgeException> {
        let (path, _, _) = self
            .registered
            .lock()
            .unwrap()
            .remove(&handle)
            .ok_or_else(|| BridgeException::new("not_found", ""))?;
        Ok(i64::from(std::fs::File::open(path).unwrap().into_raw_fd()))
    }

    /// `content://fake<absolute path>` stands for a document the app holds a persisted grant for.
    fn open_document(&self, uri: String) -> Result<i64, BridgeException> {
        let path = uri
            .strip_prefix("content://fake")
            .ok_or_else(|| BridgeException::new("permission_denied", ""))?;
        let file = std::fs::File::open(path).map_err(|_| BridgeException::new("not_found", ""))?;
        Ok(i64::from(file.into_raw_fd()))
    }
}

#[derive(Default)]
struct FakeNotifier {
    events: Mutex<Vec<(String, Value)>>,
}

impl NotifierBridge for FakeNotifier {
    fn emit(&self, event: String, payload_json: String) -> Result<(), BridgeException> {
        let payload = serde_json::from_str(&payload_json).unwrap();
        self.events.lock().unwrap().push((event, payload));
        Ok(())
    }
}

#[derive(Default)]
struct FakeMediaTools;

impl FakeMediaTools {
    /// Unique per output (real thumbnails differ per photo; blobs are content-addressed).
    fn write(output: &str, max_side: i64) {
        let mut bytes = b"\xff\xd8fake-jpeg-".to_vec();
        bytes.extend(format!("{max_side}:{output}").as_bytes());
        bytes.extend(b"\xff\xd9");
        std::fs::write(output, bytes).unwrap();
    }
}

impl MediaToolsBridge for FakeMediaTools {
    fn thumbnail(
        &self,
        _: String,
        output: String,
        max_side: i64,
        _: i64,
        _: String,
    ) -> Result<String, BridgeException> {
        Self::write(&output, max_side);
        Ok(json!({"width": max_side, "height": max_side * 3 / 4}).to_string())
    }

    fn video_frame(&self, _: String, output: String, max_side: i64, _: i64, _: i64) -> Result<String, BridgeException> {
        Self::write(&output, max_side);
        Ok(json!({"width": max_side, "height": max_side * 9 / 16, "duration_ms": 12_000}).to_string())
    }

    fn pdf_page(&self, _: String, output: String, _: i64, max_side: i64) -> Result<String, BridgeException> {
        Self::write(&output, max_side);
        Ok(json!({"width": max_side, "height": max_side, "page_count": 3}).to_string())
    }

    fn metadata(&self, _: String, _: String) -> Result<String, BridgeException> {
        Ok(json!({
            "width": 4000, "height": 3000, "duration_ms": null, "taken_at": "2024-03-05T10:11:12Z", "orientation": 1,
            "exif": {"make": "Google", "model": "Pixel 7a", "gps": {"lat": 6.2, "lon": -75.5}}
        })
        .to_string())
    }

    fn transcode_video(&self, _: String, _: String, _: String, _: i64) -> Result<String, BridgeException> {
        Err(BridgeException::new("transcode_unsupported", ""))
    }
}

struct FakeDeviceConditions(Value);

impl TimeZoneBridge for FakeDeviceConditions {
    fn time_zone_id(&self) -> Result<String, BridgeException> {
        Ok("UTC".into())
    }
}

impl DeviceConditionsBridge for FakeDeviceConditions {
    fn snapshot(&self) -> Result<String, BridgeException> {
        Ok(self.0.to_string())
    }
}

/// Uninstalls the Android host when the test ends, pass or fail.
struct HostGuard;

impl Drop for HostGuard {
    fn drop(&mut self) {
        install_android_host(None);
    }
}

struct Android {
    app: App,
    imports: Arc<FakeContentImports>,
    notifier: Arc<FakeNotifier>,
    _host: HostGuard,
}

/// The `android` fixture: content imports, notifier and media tools bridges, and a migrated local-storage app on
/// the Android platform.
fn android(root: &Path) -> Android {
    let imports = Arc::new(FakeContentImports::default());
    let notifier = Arc::new(FakeNotifier::default());
    install_android_host(Some(Arc::new(AndroidHost::from_bridges(AndroidBridges {
        content_imports: Some(imports.clone()),
        notifier: Some(notifier.clone()),
        media_tools: Some(Arc::new(FakeMediaTools)),
        ..AndroidBridges::default()
    }))));
    let settings = android_settings(root);
    Android {
        app: App::new(settings),
        imports,
        notifier,
        _host: HostGuard,
    }
}

fn android_settings(root: &Path) -> Settings {
    let settings = Settings {
        platform: "android".to_string(),
        ..local_settings(&root.join("data"))
    };
    common::migrate(&settings);
    settings
}

fn jpeg(index: usize) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/red-80x60-{index}.jpg"));
    std::fs::read(path).unwrap()
}

async fn wait_import(app: &App, import_id: &str) -> Value {
    common::wait_until(
        Duration::from_secs(10),
        &format!("import {import_id} to finish"),
        move || async move {
            let body = app.get(&format!("/api/android/imports/{import_id}")).await.json();
            (body["done"] == true).then_some(body)
        },
    )
    .await
}

fn query_string(data_dir: &Path, sql: &str) -> String {
    common::catalog(data_dir)
        .with_conn(|connection| Ok(connection.query_row(sql, [], |row| row.get::<_, String>(0))?))
        .expect("query")
}

fn ids_of(page: &Value) -> Vec<String> {
    page["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["assets"].as_array().unwrap().iter())
        .map(|asset| asset["id"].as_str().unwrap().to_string())
        .collect()
}

/// The worker's thumbnail jobs, run inline (`_create_dispatcher(...).process_one(types={THUMBNAIL})`): the media
/// service on the app's own pipeline with the MediaTools bridge generator.
struct Materializer(Arc<CachedBlobSourceMaterializer>);

#[async_trait::async_trait]
impl BlobSourceMaterializerPort for Materializer {
    async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError> {
        let materialized = self.0.materialize(blob_ref).await?;
        Ok(MaterializedPath::with_guard(
            materialized.path.clone(),
            Box::new(materialized),
        ))
    }
}

async fn make_thumbnails(settings: &Settings, asset_ids: &[String]) {
    let pipeline = common::pipeline(settings);
    let clock: Arc<SystemClock> = Arc::new(SystemClock::default());
    let database = pipeline.session_factory.clone();
    let blob_refs = SQLiteBlobRefCatalog::new(database.clone(), clock.clone());
    let media = MediaProcessingService::new(
        Arc::new(SQLiteAssetRepository::new(database.clone())),
        Arc::new(blob_refs.clone()),
        Arc::new(SQLiteThumbnailCatalog::new(database, clock.clone(), blob_refs)),
        pipeline.local_store.clone(),
        Arc::new(Materializer(pipeline.materializer.clone())),
        get_media_generator(settings, &pipeline.data_dir.join("cache").join("media")),
        pipeline.manifest.clone(),
        clock,
        Some(pipeline.pipeline.clone()),
    );
    for asset_id in asset_ids {
        media.process_asset_media(asset_id).await.unwrap();
    }
}

// Tests ----------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn imports_adopt_fd_handles_sanitize_names_and_dedupe() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let android = android(dir.path());
    let shared = dir.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(shared.join("a.pdf"), b"%PDF-1.4 big shared document").unwrap();
    std::fs::write(shared.join("b.jpg"), jpeg(0)).unwrap();
    let imports = &android.imports;
    let first = imports.register(&shared.join("a.pdf"), "../../etc/passwd\x07.pdf", "application/pdf");
    let second = imports.register(&shared.join("b.jpg"), "foto.jpg", "image/jpeg");
    let again = imports.register(&shared.join("a.pdf"), "copy.pdf", "application/pdf");
    let started = android
        .app
        .post_json(
            "/api/android/imports",
            json!({"items": [
                {"fd_handle": first},
                {"fd_handle": second, "display_name": "foto.jpg", "mime_type": "image/jpeg"},
                {"fd_handle": again},
                {"fd_handle": 999},
            ]}),
        )
        .await
        .expect(202);
    let body = wait_import(&android.app, started["import_id"].as_str().unwrap()).await;
    let statuses: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["done", "done", "duplicate", "failed"], "{body}");
    assert_eq!(body["items"][0]["asset_id"], body["items"][2]["asset_id"]);
    let asset = android
        .app
        .get(&format!(
            "/api/assets/{}",
            body["items"][0]["asset_id"].as_str().unwrap()
        ))
        .await
        .expect(200);
    let filename = asset["filename"].as_str().unwrap();
    assert!(
        !filename.contains('/') && !filename.contains('\x07') && filename.ends_with(".pdf"),
        "{filename}"
    );
    assert!(
        imports.registered.lock().unwrap().is_empty(),
        "every handle adopted exactly once"
    );
    let events = android.notifier.events.lock().unwrap().clone();
    assert_eq!(
        events.last().unwrap(),
        &(
            "transfer_finished".to_string(),
            json!({"kind": "import", "count": 3, "failed": 1})
        )
    );
    assert_eq!(android.app.get("/api/android/imports/imp_missing").await.code(), 404);
    assert_eq!(
        android
            .app
            .post_json("/api/android/imports", json!({"items": []}))
            .await
            .code(),
        422
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn imports_survive_a_restart_as_interrupted_failures_shown_in_activity() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let android = android(dir.path());
    let at = format_datetime(&Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap());
    // Left behind by a process that died mid-import.
    exec_sql(
        &android.app.data_dir(),
        &format!(
            "INSERT INTO content_imports (id, owner, created_at) VALUES ('imp_old', 'dead-process', '{at}');
             INSERT INTO content_import_items (import_id, client_index, status, asset_id) VALUES
                 ('imp_old', 0, 'done', 'asset_x'), ('imp_old', 1, 'importing', NULL), ('imp_old', 2, 'pending', NULL);"
        ),
    );

    let activity = android.app.get("/api/activity").await.expect(200);
    let item = activity["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "import_failed")
        .cloned()
        .expect("an import_failed attention item");
    assert_eq!(item["id"], "import_failed:imp_old");
    assert_eq!(item["action"], "dismiss");
    assert_eq!(
        item["params"],
        json!({"import_id": "imp_old", "count": 2, "code": "import_interrupted"})
    );

    let body = android.app.get("/api/android/imports/imp_old").await.expect(200);
    assert_eq!(body["done"], true);
    let entries: Vec<(Value, Value)> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["status"].clone(), entry["error"].clone()))
        .collect();
    assert_eq!(
        entries,
        [
            (json!("done"), Value::Null),
            (json!("failed"), json!("import_interrupted")),
            (json!("failed"), json!("import_interrupted")),
        ]
    );
    assert_eq!(body["counts"], json!({"done": 1, "failed": 2}));

    assert_eq!(
        android.app.post("/api/android/imports/imp_old/dismiss").await.code(),
        204
    );
    let attention = android.app.get("/api/activity").await.expect(200)["attention"].clone();
    assert!(
        attention
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["kind"] != "import_failed")
    );
    assert_eq!(
        android.app.get("/api/android/imports/imp_old").await.code(),
        200,
        "still readable"
    );
    assert_eq!(
        android
            .app
            .post("/api/android/imports/imp_missing/dismiss")
            .await
            .code(),
        404
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thumbnail_sizes_etag_timeline_paging_index_and_item_fields() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let android = android(dir.path());
    let app = &android.app;
    let mut ids = Vec::new();
    for index in 0..5 {
        let uploaded = app
            .call("POST", "/api/assets/upload")
            .multipart(&[Part::file("file", &format!("p{index}.jpg"), "image/jpeg", &jpeg(index))])
            .send()
            .await
            .expect(200);
        ids.push(uploaded["id"].as_str().unwrap().to_string());
    }
    make_thumbnails(&app.settings, &ids).await;
    // Spread capture dates over two months: Mar 20, 14, 8, 2, Feb 25.
    let base = Utc.with_ymd_and_hms(2024, 3, 20, 12, 0, 0).unwrap();
    let mut sql = String::new();
    for (offset, asset_id) in ids.iter().enumerate() {
        let moment = base - chrono::Duration::days(offset as i64 * 6);
        sql.push_str(&format!(
            "UPDATE assets SET taken_at = '{}', taken_offset_min = 0, taken_local = '{}' WHERE id = '{asset_id}';",
            format_datetime(&moment),
            format_taken_local(moment.naive_utc()),
        ));
    }
    exec_sql(&app.data_dir(), &sql);

    let mut page = app
        .call("GET", "/api/photos/timeline")
        .query(&[("limit", "2")])
        .send()
        .await
        .expect(200);
    let mut seen = ids_of(&page);
    assert_eq!(seen, ids[..2]);
    let second_page_cursor = page["next_cursor"].as_str().unwrap().to_string();
    assert!(second_page_cursor.starts_with("k."), "{second_page_cursor}");
    let item = &page["groups"][0]["assets"][0];
    assert_eq!(item["width"], 80);
    assert_eq!(item["remote_state"], "local_only");
    assert!(
        item["thumbnail_etag"].as_str().is_some_and(|etag| !etag.is_empty()),
        "{item}"
    );
    while let Some(cursor) = page["next_cursor"].as_str().map(str::to_string) {
        page = app
            .call("GET", "/api/photos/timeline")
            .query(&[("limit", "2"), ("cursor", &cursor)])
            .send()
            .await
            .expect(200);
        seen.extend(ids_of(&page));
    }
    assert_eq!(seen, ids, "keyset paging: no duplicates or gaps");
    let rest = app
        .call("GET", "/api/photos/timeline")
        .query(&[("cursor", &second_page_cursor)])
        .send()
        .await
        .expect(200);
    assert_eq!(ids_of(&rest), ids[2..]);

    let index = app.get("/api/photos/timeline/index").await.expect(200)["months"].clone();
    let months: Vec<(Value, Value)> = index
        .as_array()
        .unwrap()
        .iter()
        .map(|month| (month["month"].clone(), month["count"].clone()))
        .collect();
    assert_eq!(months, [(json!("2024-03"), json!(4)), (json!("2024-02"), json!(1))]);
    let february = app
        .call("GET", "/api/photos/timeline")
        .query(&[("cursor", index[1]["first_cursor"].as_str().unwrap())])
        .send()
        .await
        .expect(200);
    assert_eq!(ids_of(&february), [ids[4].clone()]);

    let thumbnail = |size: &'static str| {
        let path = format!("/api/assets/{}/thumbnail", ids[0]);
        async move { app.call("GET", &path).query(&[("size", size)]).send().await }
    };
    let small = thumbnail("256").await;
    assert_eq!(small.code(), 200, "{}", small.text());
    assert_eq!(
        small.header("cache-control").as_deref(),
        Some("private, max-age=31536000, immutable")
    );
    let medium = thumbnail("512").await;
    let large = thumbnail("1024").await;
    assert_eq!(
        medium.header("etag"),
        small.header("etag"),
        "only the 256 micro-thumb is stored"
    );
    assert_eq!(large.header("etag"), small.header("etag"));
    for response in [&small, &medium] {
        assert_eq!(response.header("x-content-type-options").as_deref(), Some("nosniff"));
        assert_eq!(
            response.header("content-security-policy").as_deref(),
            Some(CONTENT_SECURITY_POLICY)
        );
    }
    let cached = app
        .call("GET", &format!("/api/assets/{}/thumbnail", ids[0]))
        .query(&[("size", "256")])
        .header("if-none-match", &small.header("etag").unwrap())
        .send()
        .await;
    assert_eq!(cached.code(), 304);
    assert_eq!(thumbnail("300").await.code(), 400);
    let default = app.get(&format!("/api/assets/{}/thumbnail", ids[0])).await;
    assert_eq!(default.code(), 200, "{}", default.text());
    assert_eq!(default.header("etag"), small.header("etag"));
    assert_eq!(
        default.header("cache-control").as_deref(),
        Some("private, max-age=31536000, immutable")
    );

    let at = format_datetime(&base);
    exec_sql(
        &app.data_dir(),
        &format!(
            "UPDATE jobs SET status = 'failed' WHERE asset_id = '{one}';
             INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, asset_id, created_at,
                               updated_at)
                 VALUES ('job_up', 'remote_upload', 'queued', 1, '{{\"kind\": \"original\"}}', 0, 3, '{one}', '{at}',
                         '{at}');
             UPDATE blob_refs SET backend = 'telegram' WHERE asset_id = '{two}' AND kind = 'original';",
            one = ids[1],
            two = ids[2],
        ),
    );
    let timeline = app.get("/api/photos/timeline").await.expect(200);
    let states: HashMap<String, Value> = timeline["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["assets"].as_array().unwrap().iter())
        .map(|asset| (asset["id"].as_str().unwrap().to_string(), asset["remote_state"].clone()))
        .collect();
    assert_eq!(states[&ids[1]], "uploading");
    assert_eq!(states[&ids[2]], "remote");
    assert_eq!(states[&ids[3]], "local_only");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_pins_and_local_storage() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let android = android(dir.path());
    let app = &android.app;
    let asset = app.upload("doc.pdf", b"%PDF-1.4 pin me", "application/pdf").await;
    let asset_id = asset["id"].as_str().unwrap().to_string();
    let offline = format!("/api/assets/{asset_id}/offline");
    let local_pin = app.request("PUT", &offline, None).await;
    assert_eq!(
        local_pin.expect(202),
        json!({"asset_id": asset_id, "pinned": true, "downloading": false})
    );

    // An uploaded original cached locally: pinning marks the cache entry and eviction skips it.
    let data_dir = app.data_dir();
    exec_sql(
        &data_dir,
        &format!("UPDATE blob_refs SET backend = 'telegram' WHERE asset_id = '{asset_id}';"),
    );
    let blob_id = query_string(
        &data_dir,
        &format!("SELECT id FROM blob_refs WHERE asset_id = '{asset_id}' AND kind = 'original'"),
    );
    let pipeline = common::pipeline(&app.settings);
    let path = pipeline.cache.path_for(&blob_id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"%PDF-1.4 pin me").unwrap();
    let long_ago = format_datetime(&Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).unwrap());
    exec_sql(
        &data_dir,
        &format!(
            "INSERT INTO cache_entries (blob_ref_id, path, size_bytes, last_accessed_at, pinned)
                 VALUES ('{blob_id}', '{}', 15, '{long_ago}', 0);",
            path.display()
        ),
    );
    let flags = |detail: &Value| (detail["offline_pinned"].clone(), detail["locally_available"].clone());
    let detail_path = format!("/api/assets/{asset_id}");
    assert_eq!(
        flags(&app.get(&detail_path).await.expect(200)),
        (json!(false), json!(true)),
        "cached, evictable"
    );
    assert_eq!(app.request("PUT", &offline, None).await.json()["pinned"], true);
    assert_eq!(
        flags(&app.get(&detail_path).await.expect(200)),
        (json!(true), json!(true))
    );
    let storage = app.get("/api/storage/local").await.expect(200);
    assert_eq!(storage["pinned_bytes"], 15);
    assert_eq!(storage["pinned_count"], 1);
    assert_eq!(storage["cache_limit_bytes"], json!(pipeline.cache_max_bytes));
    assert_eq!(
        common::keys(&storage),
        [
            "cache_bytes",
            "cache_files",
            "cache_limit_bytes",
            "pinned_bytes",
            "pinned_count",
            "thumbs_bytes"
        ]
    );

    // No processing pending for the asset.
    exec_sql(
        &data_dir,
        "UPDATE jobs SET status = 'succeeded'; UPDATE assets SET processing_state = 'indexed';",
    );
    let result = pipeline.cache.evict(Some(0)).await.unwrap();
    assert_eq!(result.deleted_files, 0);
    assert!(path.exists());
    assert_eq!(app.delete(&offline).await.json()["pinned"], false);
    assert_eq!(pipeline.cache.evict(Some(0)).await.unwrap().deleted_files, 1);
    assert_eq!(
        flags(&app.get(&detail_path).await.expect(200)),
        (json!(false), json!(false)),
        "remote only now"
    );
    assert_eq!(
        app.request("PUT", "/api/assets/asset_missing/offline", None)
            .await
            .code(),
        404
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jobs_and_status_show_why_work_waits() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let conditions = FakeDeviceConditions(json!({
        "online": true, "metered": true, "unmetered": false, "charging": false, "battery_pct": 60,
        "power_save": false, "data_saver": false, "storage_free_bytes": 10_000_000_000_i64,
        "storage_total_bytes": 64_000_000_000_i64, "thermal": "none"
    }));
    install_android_host(Some(Arc::new(AndroidHost::from_bridges(AndroidBridges {
        conditions: Some(Arc::new(conditions)),
        ..AndroidBridges::default()
    }))));
    let _host = HostGuard;
    let settings = android_settings(dir.path());
    let app = App::new(settings.clone());
    let jobs = common::pipeline(&settings).jobs.clone();
    let payload = |kind: Option<&str>| {
        let mut payload = Map::new();
        if let Some(kind) = kind {
            payload.insert("kind".to_string(), json!(kind));
        }
        payload
    };
    let upload = jobs
        .enqueue(
            JobType::RemoteUpload,
            10,
            payload(Some("original")),
            EnqueueOptions::default(),
        )
        .await
        .unwrap();
    let thumb = jobs
        .enqueue(
            JobType::RemoteUpload,
            11,
            payload(Some("thumbnail")),
            EnqueueOptions::default(),
        )
        .await
        .unwrap();
    let ocr = jobs
        .enqueue(JobType::Ocr, 3, payload(None), EnqueueOptions::default())
        .await
        .unwrap();

    let reasons = |body: Value| -> HashMap<String, Value> {
        common::items(&body)
            .iter()
            .map(|job| (job["id"].as_str().unwrap().to_string(), job["wait_reason"].clone()))
            .collect()
    };
    let waiting = reasons(app.get("/api/jobs").await.expect(200));
    assert_eq!(
        waiting,
        HashMap::from([
            (upload.id.clone(), json!("wifi")),
            (thumb.id.clone(), Value::Null),
            (ocr.id.clone(), json!("charging")),
        ])
    );
    assert_eq!(
        app.get("/api/sync/status").await.expect(200)["waiting"],
        json!({"wifi": 1, "charging": 1})
    );
    assert_eq!(app.get("/api/backup/status").await.expect(200)["waiting"]["wifi"], 1);

    assert_eq!(
        app.post("/api/backup/run-now").await.code(),
        202,
        "lifts the Wi-Fi rule for this backlog"
    );
    get_job_eligibility(&settings).unwrap(); // cached per database; the run-now timestamp is read live
    let waiting = reasons(app.get("/api/jobs").await.expect(200));
    assert_eq!(waiting[&upload.id], Value::Null);
    assert_eq!(waiting[&ocr.id], "charging");
}

// Export openapi ------------------------------------------------------------------------------------------------------

#[test]
fn export_is_deterministic_and_covers_the_android_contract() {
    let first = render(&openapi_schema());
    assert_eq!(first, render(&openapi_schema()));
    let schema: Value = serde_json::from_str(&first).unwrap();
    let paths = &schema["paths"];
    for path in [
        "/api/android/imports",
        "/api/android/imports/{import_id}",
        "/api/backup/run-now",
        "/api/backup/status",
        "/api/backup/free-up-space/preview",
        "/api/backup/free-up-space/confirm",
        "/api/photos/timeline/index",
        "/api/assets/{asset_id}/offline",
        "/api/storage/local",
        "/api/events",
        "/api/android/imports/{import_id}/dismiss",
        "/api/photos/albums/{album_id}",
    ] {
        assert!(paths.get(path).is_some(), "{path}");
    }
    let parameter_names = |path: &str| -> Vec<String> {
        paths[path]["get"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|parameter| parameter["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(parameter_names("/api/assets/{asset_id}/thumbnail").contains(&"size".to_string()));
    let album = paths["/api/photos/albums/{album_id}"].as_object().unwrap();
    assert!(
        ["patch", "delete", "get"]
            .iter()
            .all(|method| album.contains_key(*method))
    );
    let drive = parameter_names("/api/drive/items");
    assert!(drive.contains(&"sort".to_string()) && drive.contains(&"order".to_string()));
    assert!(parameter_names("/api/search").contains(&"origin".to_string()));
    let asset = schema["components"]["schemas"]["AssetResponse"]["properties"]
        .as_object()
        .unwrap();
    assert!(
        ["offline_pinned", "locally_available", "exif"]
            .iter()
            .all(|key| asset.contains_key(*key))
    );
    assert_eq!(schema["info"]["version"], "0.0.0");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn takeout_zips_picked_as_documents_import_through_the_bridge() {
    use std::io::Write;

    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let android = android(dir.path());
    let app = &android.app;
    let zip_path = dir.path().join("takeout-001.zip");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    let year = "Takeout/Google Fotos/Photos from 2019";
    for (name, bytes) in [
        (format!("{year}/IMG_0001.jpg"), jpeg(0)),
        (
            format!("{year}/IMG_0001.jpg.supplemental-metadata.json"),
            json!({"title": "IMG_0001.jpg", "photoTakenTime": {"timestamp": "1562235072"}, "favorited": true})
                .to_string()
                .into_bytes(),
        ),
        (format!("{year}/IMG_0002.jpg"), jpeg(1)),
    ] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
    let uri = format!("content://fake{}", zip_path.display());

    let preview = app
        .post_json("/api/imports/takeout/preview", json!({"paths": [uri]}))
        .await
        .expect(200);
    assert_eq!(preview["photos"], 2);
    assert_eq!(preview["favorites"], 1);
    assert_eq!(preview["sources"][0]["path"], uri.as_str());
    let denied = app
        .post_json(
            "/api/imports/takeout/preview",
            json!({"paths": ["content://other/document/1"]}),
        )
        .await;
    assert_eq!(
        denied.expect_error(422, "validation_failed")["error"]["details"]["reason"],
        "not_found"
    );

    let started = app
        .post_json("/api/imports/takeout", json!({"paths": [uri]}))
        .await
        .expect(202);
    let id = started["id"].as_str().unwrap().to_string();
    assert_eq!(started["sources"][0]["available"], true);
    let takeout = common::pipeline(&app.settings).takeout.clone();
    assert_eq!(started["status"], "planning");
    while takeout.run_job().await.unwrap() {}
    let done = app.get(&format!("/api/imports/takeout/{id}")).await.expect(200);
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["imported"], 2);
    assert_eq!(done["failed"], 0);
}

//! Editable settings, storage maintenance, sync and
//! activity APIs.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use serde_json::{Value, json};

use bento_adapters::db::engine::{create_session_factory, sqlite_url};
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_application::storage_maintenance::StorageMaintenanceService;
use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{BuildStoragePipelineOptions, build_storage_pipeline};
use bento_ports::blob_store::{BlobStorePort, StoreOptions};
use bento_ports::storage_maintenance::{
    CacheReclaimResult, CacheUsage, EphemeralCachePort, StorageInventory, StorageInventoryPort,
};
use common::{App, local_settings, migrated_local_settings, serial};

// Editable settings API -----------------------------------------------------------------------------------------------

fn desktop_settings_app(root: &Path) -> App {
    let settings = migrated_local_settings(&root.join("data"));
    App::desktop_open(settings)
}

#[tokio::test]
async fn settings_contract_supports_schema_validation_apply_and_conflict() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = desktop_settings_app(dir.path());

    let schema = app.get("/api/settings/schema").await.expect(200);
    assert!(
        schema["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["key"] == "worker_concurrency")
    );

    let values = app.get("/api/settings/values").await.expect(200);
    assert_eq!(values["revision"], 0);
    assert_eq!(
        values["values"]["telegram_api_hash"],
        json!({"source": "default", "locked": true, "apply_mode": "restart_services", "configured": false})
    );

    let validation = app
        .post_json(
            "/api/settings/validate",
            json!({"values": {"worker_concurrency": 2}, "run_probes": false}),
        )
        .await
        .expect(200);
    assert_eq!(validation["valid"], true);
    assert_eq!(validation["restart_plan"]["mode"], "restart_worker");

    let applied = app
        .patch_json(
            "/api/settings/values",
            json!({"revision": 0, "values": {"worker_concurrency": 2}}),
        )
        .await
        .expect(200);
    assert_eq!(applied["revision"], 1);
    assert_eq!(applied["values"]["worker_concurrency"]["value"], 2);

    let conflict = app
        .patch_json(
            "/api/settings/values",
            json!({"revision": 0, "values": {"worker_concurrency": 3}}),
        )
        .await;
    conflict.expect_error(409, "settings_revision_conflict");
}

#[tokio::test]
async fn settings_import_and_export_never_echo_secrets() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = desktop_settings_app(dir.path());
    let secret = "this-value-must-never-be-returned";
    let preview = app
        .post_json(
            "/api/settings/import/preview",
            json!({"content": format!("BENTO_TELEGRAM_API_HASH={secret}\nWORKER_CONCURRENCY=2")}),
        )
        .await;
    let body = preview.expect(200);
    assert!(!preview.text().contains(secret));
    let secret_item = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["secret"] == true)
        .expect("a secret item");
    assert_eq!(secret_item["configured"], true);

    let exported = app.get("/api/settings/export").await;
    let body = exported.expect(200);
    assert!(!exported.text().contains(secret));
    assert!(body["values"].get("telegram_api_hash").is_none());
}

// Storage maintenance API ---------------------------------------------------------------------------------------------

struct FakeInventory;

#[async_trait]
impl StorageInventoryPort for FakeInventory {
    async fn summarize(&self) -> Result<StorageInventory, DomainError> {
        Ok(StorageInventory {
            total_blobs: 7,
            telegram_blobs: 7,
            local_blobs: 0,
        })
    }
}

#[derive(Default)]
struct FakeCache {
    reclaim_calls: AtomicUsize,
}

#[async_trait]
impl EphemeralCachePort for FakeCache {
    async fn usage(&self) -> Result<CacheUsage, DomainError> {
        Ok(CacheUsage { bytes: 2048, files: 3 })
    }

    async fn reclaim(&self) -> Result<CacheReclaimResult, DomainError> {
        self.reclaim_calls.fetch_add(1, Ordering::SeqCst);
        Ok(CacheReclaimResult {
            freed_bytes: 2048,
            deleted_files: 3,
            retained: CacheUsage { bytes: 128, files: 1 },
            skipped_recent_files: 1,
        })
    }
}

/// A connected remote store: only `probe` is used by the maintenance service.
struct ConnectedStore;

#[async_trait]
impl BlobStorePort for ConnectedStore {
    async fn probe(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn store(
        &self,
        _source_ref: &str,
        _asset_id: Option<&str>,
        _kind: BlobKind,
        _metadata: &AssetMetadata,
        _options: StoreOptions,
    ) -> Result<BlobRef, DomainError> {
        unreachable!("not used by storage maintenance")
    }

    async fn get(&self, _blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        unreachable!("not used by storage maintenance")
    }

    async fn download(&self, _blob_ref: &BlobRef, _destination: &Path) -> Result<std::path::PathBuf, DomainError> {
        unreachable!("not used by storage maintenance")
    }

    async fn delete(&self, _blob_id: &str) -> Result<(), DomainError> {
        unreachable!("not used by storage maintenance")
    }
}

/// The app with its storage pipeline's maintenance service replaced by the fakes.
fn maintenance_app(data_dir: &Path, cache: Arc<FakeCache>) -> App {
    let settings = migrated_local_settings(data_dir);
    let built = build_storage_pipeline(&settings, BuildStoragePipelineOptions::default()).expect("pipeline");
    let mut components = Arc::try_unwrap(built).unwrap_or_else(|_| panic!("the pipeline is shared"));
    let store: Arc<dyn BlobStorePort> = Arc::new(ConnectedStore);
    components.maintenance = Arc::new(StorageMaintenanceService::new(
        StorageBackend::Telegram,
        Arc::new(move || Some(store.clone())),
        Arc::new(FakeInventory),
        cache,
        None,
    ));
    let components = Arc::new(components);
    App::with_state(settings, move |state| {
        assert!(state.cache.storage_pipeline.set(components).is_ok());
    })
}

#[tokio::test]
async fn settings_reports_storage_safety_status() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = maintenance_app(dir.path(), Arc::new(FakeCache::default()));
    let body = app.get("/api/settings").await.expect(200);
    assert_eq!(
        body["storage_maintenance"],
        json!({
            "connection_state": "connected",
            "can_reclaim": true,
            "fully_remote": true,
            "reclaimable_bytes": 2048,
            "reclaimable_files": 3,
            "local_blob_count": 0,
            "telegram_blob_count": 7,
        })
    );
}

#[tokio::test]
async fn reclaim_endpoint_returns_freed_cache_summary() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let cache = Arc::new(FakeCache::default());
    let app = maintenance_app(dir.path(), cache.clone());
    let body = app.post("/api/admin/storage/reclaim").await.expect(200);
    assert_eq!(
        body,
        json!({
            "freed_bytes": 2048,
            "deleted_files": 3,
            "retained_bytes": 128,
            "retained_files": 1,
            "skipped_recent_files": 1,
        })
    );
    assert_eq!(cache.reclaim_calls.load(Ordering::SeqCst), 1);
}

// Sync API ------------------------------------------------------------------------------------------------------------
// `test_sync_is_disabled_for_local_storage` is covered by `routes_sync::tests::sync_is_disabled_for_local_storage`.

fn sync_store(data_dir: &Path) -> SQLiteSyncStateStore {
    let database = create_session_factory(&sqlite_url(data_dir.join("db").join("bento.sqlite3"))).unwrap();
    SQLiteSyncStateStore::new(database)
}

/// A migrated data directory on the fake backend.
fn fake_backend_settings(data_dir: &Path) -> Settings {
    let settings = Settings {
        storage_backend: "fake".to_string(),
        fake_telegram_dir: data_dir.join("cloud").to_string_lossy().into_owned(),
        ..local_settings(data_dir)
    };
    common::migrate(&settings);
    settings
}

#[tokio::test]
async fn status_reflects_the_worker_loop_state_and_pending_ops() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(fake_backend_settings(dir.path()));
    let state = sync_store(dir.path());
    state
        .set_value(
            "capture",
            &json!({"vault_id": "vlt_api", "device_id": "dev_api"}).to_string(),
        )
        .await
        .unwrap();
    state
        .set_value("bootstrap", &json!({"done": 120, "total": 480}).to_string())
        .await
        .unwrap();
    state
        .set_value(
            "loop",
            &json!({"state": "syncing", "waiting_until": null, "error": null}).to_string(),
        )
        .await
        .unwrap();
    state
        .set_value("last_push_at", "2026-04-01T10:00:00+00:00")
        .await
        .unwrap();
    // The API's own writes are captured too (capture is on for non-local storage).
    app.post_json("/api/drive/folders", json!({"name": "Desde la API"}))
        .await
        .expect(200);

    let body = app.get("/api/sync/status").await.expect(200);
    assert_eq!(body["state"], "bootstrapping");
    assert_eq!(body["bootstrap"], json!({"done": 120, "total": 480}));
    assert_eq!(body["pending_ops"], 1);
    assert_eq!(body["last_push_at"], "2026-04-01T10:00:00+00:00");

    state
        .set_value(
            "loop",
            &json!({
                "state": "waiting",
                "waiting_until": "2026-04-01T10:05:00+00:00",
                "error": {"code": "telegram_flood_wait", "message": "x"},
            })
            .to_string(),
        )
        .await
        .unwrap();
    let body = app.get("/api/sync/status").await.expect(200);
    assert_eq!(body["state"], "waiting");
    assert_eq!(body["waiting_until"], "2026-04-01T10:05:00+00:00");
    assert_eq!(
        body["error"],
        json!({"code": "telegram_flood_wait", "message": "Telegram asked to wait before retrying", "details": {}})
    );

    // A clock more than 5 minutes ahead of Telegram's: reported while the loop itself is healthy.
    state
        .set_value(
            "clock_skew",
            &json!({"skew_ms": 754_321, "message_id": 7, "at": "2026-04-01T10:00:00+00:00"}).to_string(),
        )
        .await
        .unwrap();
    state
        .set_value(
            "loop",
            &json!({"state": "idle", "waiting_until": null, "error": null}).to_string(),
        )
        .await
        .unwrap();
    let body = app.get("/api/sync/status").await.expect(200);
    assert_eq!(body["state"], "bootstrapping");
    assert_eq!(body["error"]["code"], "clock_skew");
    assert!(body["error"]["message"].as_str().unwrap().contains("clock"));
    assert_eq!(
        body["error"]["details"],
        json!({"direction": "ahead", "skew_seconds": 754})
    );
    let activity = app.get("/api/activity").await.expect(200);
    let skew: Vec<&Value> = activity["attention"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == "clock_skew")
        .collect();
    assert_eq!(skew.len(), 1);
    assert_eq!(
        *skew[0],
        json!({
            "id": "clock_skew",
            "kind": "clock_skew",
            "title_key": "activity.attention.clock_skew",
            "params": {"direction": "ahead", "skew_seconds": 754, "skew_minutes": 13},
            "action": "none",
        })
    );

    state
        .set_value(
            "device_removed",
            &json!({"device_id": "dev_api", "epoch": 2}).to_string(),
        )
        .await
        .unwrap();
    let body = app.get("/api/sync/status").await.expect(200);
    assert_eq!(body["state"], "paused");
    assert_eq!(body["bootstrap"], Value::Null);
    assert_eq!(body["error"]["code"], "device_removed");
    assert!(body["error"]["message"].as_str().unwrap().contains("removed"));
}

#[tokio::test]
async fn sync_now_leaves_a_marker_for_the_worker() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(fake_backend_settings(dir.path()));
    let response = app.post("/api/sync/now").await;
    assert_eq!(response.expect(200), json!({"accepted": true}));
    let marker = sync_store(dir.path()).get_value("sync_requested_at").await.unwrap();
    assert!(marker.is_some());
}

// Activity API --------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn activity_snapshot_for_an_idle_and_a_busy_library() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let settings = migrated_local_settings(&dir.path().join("data"));
    let app = App::new(settings.clone());

    let idle = json!({
        "active": 0,
        "queued": 0,
        "bytes_total": 0,
        "bytes_done": 0,
        "eta_seconds": null,
        "files_done": 0,
        "files_total": 0,
        "bytes_per_second": null,
        "seconds_since_progress": null,
        "current_bytes_done": null,
        "current_bytes_total": null,
        "wait_seconds": null,
    });
    assert_eq!(
        app.get("/api/activity").await.expect(200),
        json!({
            "summary": "up_to_date",
            "uploads": idle,
            "downloads": idle,
            "attention": [],
            "paused_on_battery": false,
            "telegram_sends": [],
        })
    );

    let folder = dir.path().join("Docs");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "abc").unwrap();
    app.post_json("/api/backup/sources", json!({"path": folder.to_string_lossy()}))
        .await
        .expect(200);
    let sources = app.get("/api/backup/sources").await.expect(200);
    let source_id = sources["items"][0]["id"].as_str().unwrap().to_string();
    common::pipeline(&settings)
        .backup
        .scan_source(&source_id, None, false, false)
        .await
        .unwrap();
    let busy = app.get("/api/activity").await.expect(200);
    assert_eq!(busy["summary"], "uploading");
    assert_eq!(busy["uploads"]["queued"], 1);
    assert_eq!(busy["uploads"]["bytes_total"], 3);
    assert_eq!(
        (
            busy["uploads"]["files_done"].clone(),
            busy["uploads"]["files_total"].clone()
        ),
        (json!(0), json!(1))
    );

    app.patch_json("/api/backup/policy", json!({"paused": true}))
        .await
        .expect(200);
    let paused = app.get("/api/activity").await.expect(200);
    assert_eq!(paused["summary"], "paused");
    assert_eq!(
        paused["paused_on_battery"], false,
        "paused by the person, not by the battery rule"
    );
}

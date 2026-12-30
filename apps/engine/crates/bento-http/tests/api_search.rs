//! The search API, and the smart search API and
//! glue tests that run on the app's own wiring. The tests that inject a fake
//! activation service (`ServiceKit` over a fake model host) have no HTTP seam in the Rust app; the service behaviour
//! they drive is covered by `bento-application` `smart_search::activation` tests and
//! `bento-infrastructure/tests/models_activation_journey.rs`. Document text search and
//! activation without restart need the worker dispatcher and are covered by `bento-worker` tests.

mod common;

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use serde_json::{Value, json};

use bento_adapters::db::clock::SystemClock;
use bento_adapters::repositories::assets::SQLiteAssetRepository;
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::settings_registry::SMART_SEARCH_MODEL_IDS;
use bento_domain::smart_search::EMBEDDINGS_PROVIDER_CHOICES;
use bento_infrastructure::settings::{Settings, load_effective_settings_with};
use bento_ports::repositories::AssetRepositoryPort;
use common::{App, migrated_local_settings, serial};

// Search API ----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn search_api_contract_shape() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let settings = migrated_local_settings(&data_dir);
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let metadata = AssetMetadata::new("factura-api.pdf", "application/pdf", 128, "a".repeat(64)).unwrap();
    let asset = Asset::new(
        "asset_api",
        AssetKind::Pdf,
        AssetMode::Drive,
        None,
        "factura-api.pdf",
        metadata,
        ProcessingState::Indexed,
        false,
        now,
        now,
    )
    .unwrap();
    let catalog = common::catalog(&data_dir);
    SQLiteAssetRepository::new(catalog.clone()).add(&asset).await.unwrap();
    SQLiteFTSSearchIndex::new(catalog, Arc::new(SystemClock))
        .index_asset(&asset)
        .await
        .unwrap();

    let app = App::new(settings);
    let body = app
        .call("GET", "/api/search")
        .query(&[("q", "factura"), ("limit", "10")])
        .send()
        .await
        .expect(200);
    let first = &body["items"][0];
    assert_eq!(first["asset_id"], "asset_api");
    assert_eq!(first["title"], "factura-api.pdf");
    assert!(first["reason"].as_str().is_some_and(|reason| !reason.is_empty()));
    assert_eq!(first["processing_state"], "indexed");
    assert_eq!(body["facets"], json!([{"type": "pdf_page", "count": 1}]));
    assert_eq!(body["next_cursor"], Value::Null);
}

// Smart search API ----------------------------------------------------------------------------------------------------

const STATUS_KEYS: [&str; 16] = [
    "state",
    "images",
    "waiting_network",
    "error_code",
    "failed_step",
    "space_id",
    "download",
    "indexing",
    "model",
    "free_bytes",
    "update_available",
    "locked",
    "search_available",
    "can_use_now",
    "suggest_in_onboarding",
    "device_supported",
];

/// The app's own activation service (packaged manifest, the database): for tests that never download.
fn default_app(root: &Path) -> App {
    App::new(migrated_local_settings(&root.join("data")))
}

#[tokio::test]
async fn actions_in_the_wrong_state_are_409() {
    let _serial = serial();
    let cases = [
        ("POST", "/api/smart-search/pause", "pause"),
        ("POST", "/api/smart-search/resume", "resume"),
        ("POST", "/api/smart-search/retry", "retry"),
        ("POST", "/api/smart-search/cancel", "cancel"),
        ("POST", "/api/smart-search/update", "update"),
        ("POST", "/api/smart-search/use-now", "use_now"),
        ("DELETE", "/api/smart-search/model", "remove"),
    ];
    for (method, path, event) in cases {
        let dir = tempfile::tempdir().unwrap();
        let app = default_app(dir.path());
        let response = app.call(method, path).send().await;
        let body = response.expect_error(409, "smart_search_state_conflict");
        assert_eq!(
            body["error"]["details"],
            json!({"state": "off", "event": event}),
            "{path}"
        );
        assert!(body["error"]["request_id"].as_str().is_some_and(|id| !id.is_empty()));
    }
}

#[tokio::test]
async fn activate_twice_is_409() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = default_app(dir.path());
    assert_eq!(app.post("/api/smart-search/activate").await.code(), 200);
    let again = app.post_json("/api/smart-search/activate", json!({})).await;
    assert_eq!(again.code(), 409);
    assert_eq!(
        again.json()["error"]["details"],
        json!({"state": "downloading", "event": "activate"})
    );
}

#[tokio::test]
async fn activate_validates_the_model_and_dims() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = default_app(dir.path());
    let activate = |body: Value| app.post_json("/api/smart-search/activate", body);

    let bad_dims = activate(json!({"dims": 300})).await;
    let body = bad_dims.expect_error(400, "invalid_model_spec");
    assert_eq!(body["error"]["details"]["allowed"], json!([768, 512, 256, 128]));
    activate(json!({"model_id": "unknown-model"}))
        .await
        .expect_error(400, "invalid_model_spec");
    assert_eq!(activate(json!({"model_id": "Not An Id"})).await.code(), 422);
    assert_eq!(activate(json!({"dims": 0})).await.code(), 422);
    assert_eq!(app.get("/api/smart-search").await.expect(200)["state"], "off");

    let chosen = activate(json!({"model_id": "embeddinggemma-2-q8_0", "dims": 256}))
        .await
        .expect(200);
    assert!(chosen["space_id"].as_str().unwrap().ends_with("/256"));
    assert_eq!(chosen["model"]["dims"], 256);
}

#[tokio::test]
async fn license_is_served_as_plain_text() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = default_app(dir.path());
    let response = app.get("/api/smart-search/license").await;
    assert_eq!(response.code(), 200);
    assert!(response.header("content-type").unwrap().starts_with("text/plain"));
    assert!(response.text().contains("Apache License"));
    assert!(response.text().contains("Version 2.0, January 2004"));
}

#[tokio::test]
async fn default_wiring_reads_the_packaged_manifest_and_the_database() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = default_app(dir.path());
    let body = app.get("/api/smart-search").await.expect(200);
    let keys: BTreeSet<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, STATUS_KEYS.into_iter().collect());
    assert_eq!(body["state"], "off");
    assert_eq!(body["space_id"], Value::Null);
    assert_eq!(body["search_available"], false);
    assert_eq!(body["update_available"], Value::Null);
    assert_eq!(body["locked"], false);
    assert_eq!(body["model"]["model_id"], "embeddinggemma-2-q8_0");
    assert_eq!(body["model"]["display_name"], "EmbeddingGemma 2");
    assert_eq!(body["model"]["license_spdx"], "Apache-2.0");
    assert_eq!(body["model"]["license_url"], "/api/smart-search/license");
    assert_eq!(body["model"]["size_bytes"], 309_855_456);
    assert_eq!(body["model"]["download_host"], "huggingface.co");
    assert_eq!(body["model"]["dims"], 768); // D9
    assert!(body["free_bytes"].as_i64().unwrap() > 0);
}

#[tokio::test]
async fn openapi_lists_every_smart_search_endpoint() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = default_app(dir.path());
    let schema = app.get("/openapi.json").await.expect(200);
    let paths = &schema["paths"];
    assert!(paths["/api/smart-search"].get("get").is_some());
    for action in ["activate", "pause", "resume", "retry", "cancel", "update", "use-now"] {
        assert!(
            paths[format!("/api/smart-search/{action}")].get("post").is_some(),
            "{action}"
        );
    }
    assert!(paths["/api/smart-search/model"].get("delete").is_some());
    assert!(paths["/api/smart-search/license"].get("get").is_some());
}

// Smart search glue API -----------------------------------------------------------------------------------------------

/// `settings_client`: the settings service sees `environ` (the engine reads it through the effective snapshot).
fn settings_app(root: &Path, environ: &[(&str, &str)]) -> App {
    let base = migrated_local_settings(&root.join("data"));
    let environ: HashMap<String, String> = environ
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    let loaded = load_effective_settings_with(Some(base.clone()), Some(&environ), None, &environ).expect("settings");
    // The snapshot only resolves the editable fields from `environ`; keep this test's data directory and backend.
    App::new(Settings {
        data_dir: base.data_dir,
        storage_backend: base.storage_backend,
        ..loaded
    })
}

async fn schema_fields(app: &App) -> (Value, HashMap<String, Value>) {
    let body = app.get("/api/settings/schema").await.expect(200);
    let fields = body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| (item["key"].as_str().unwrap().to_string(), item.clone()))
        .collect();
    (body, fields)
}

#[tokio::test]
async fn schema_flags_advanced_fields_and_offers_every_provider_on_desktop() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (body, fields) = schema_fields(&settings_app(dir.path(), &[])).await;
    assert_eq!(body["platform"], "auto");
    for item in body["fields"].as_array().unwrap() {
        assert!(item["advanced"].is_boolean() && item["hidden"].is_boolean(), "{item}");
    }
    for key in [
        "custom_model_path",
        "custom_pooling",
        "embedding_dimensions",
        "llama_server_path",
        "embedding_server_url",
    ] {
        assert_eq!(fields[key]["advanced"], true, "{key}");
        assert_eq!(fields[key]["group"], "ai", "{key}");
    }
    for key in [
        "embeddings_provider",
        "smart_search_model",
        "ocr_provider",
        "worker_concurrency",
    ] {
        assert_eq!(fields[key]["advanced"], false, "{key}");
    }
    assert_eq!(
        fields["embeddings_provider"]["constraints"]["choices"],
        json!(EMBEDDINGS_PROVIDER_CHOICES)
    );
    assert_eq!(
        fields["smart_search_model"]["constraints"]["choices"],
        json!(SMART_SEARCH_MODEL_IDS)
    );
    assert_eq!(
        fields["smart_search_model"]["hidden"],
        json!(SMART_SEARCH_MODEL_IDS.len() <= 1)
    );
    assert_eq!(
        fields["ocr_provider"]["constraints"]["choices"],
        json!(["disabled", "mock", "rapidocr", "mlkit"])
    );
    for (key, item) in &fields {
        if key != "smart_search_model" {
            assert_eq!(item["hidden"], false, "{key}");
        }
    }
}

#[tokio::test]
async fn schema_on_android_offers_managed_search_with_the_default_model_only() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let (body, fields) = schema_fields(&settings_app(dir.path(), &[("BENTO_PLATFORM", "android")])).await;
    assert_eq!(body["platform"], "android");
    assert_eq!(
        fields["embeddings_provider"]["constraints"]["choices"],
        json!(["disabled", "managed", "custom", "mock"])
    );
    assert_eq!(
        fields["smart_search_model"]["constraints"]["choices"],
        json!(["embeddinggemma-2-q8_0"])
    );
    assert_eq!(fields["smart_search_model"]["hidden"], true);
    assert_eq!(fields["embeddings_provider"]["default"], "disabled");
}

#[tokio::test]
async fn default_settings_service_validates_against_the_packaged_manifest() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = default_app(dir.path());
    let result = app
        .post_json(
            "/api/settings/validate",
            json!({"values": {"embeddings_provider": "managed", "embedding_dimensions": 300}}),
        )
        .await
        .expect(200);
    assert_eq!(result["valid"], false);
    let issues: Vec<(Value, Value)> = result["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| (issue["key"].clone(), issue["code"].clone()))
        .collect();
    assert!(
        issues.contains(&(json!("embedding_dimensions"), json!("invalid_model_spec"))),
        "{issues:?}"
    );
    let ok = app
        .post_json(
            "/api/settings/validate",
            json!({"values": {"embeddings_provider": "managed", "embedding_dimensions": 256}}),
        )
        .await
        .expect(200);
    assert_eq!(ok["valid"], true);
}

#[tokio::test]
async fn public_settings_check_the_custom_model_path() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("own-model.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let data_dir = dir.path().join("data");
    let app_with = |provider: &str, path: &Path| {
        App::new(Settings {
            embeddings_provider: provider.to_string(),
            custom_model_path: path.to_string_lossy().into_owned(),
            ..migrated_local_settings(&data_dir)
        })
    };

    let present = app_with("custom", &model).get("/api/settings").await.expect(200);
    assert_eq!(
        (present["embeddings_state"].clone(), present["model_available"].clone()),
        (json!("ready"), json!(true))
    );

    let missing = app_with("custom", &dir.path().join("missing.gguf"))
        .get("/api/settings")
        .await
        .expect(200);
    assert_eq!(
        (missing["embeddings_state"].clone(), missing["model_available"].clone()),
        (json!("pending"), json!(false))
    );

    let disabled = App::new(migrated_local_settings(&data_dir))
        .get("/api/settings")
        .await
        .expect(200);
    assert_eq!(disabled["embeddings_state"], "disabled");
    assert_eq!(disabled["model_available"], false);
    assert_eq!(disabled["embeddings_enabled"], false);
}

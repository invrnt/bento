//! Live `embeddings_provider` wiring:
//! the value read by the API and the upload policy follows smart search activation and removal without a restart.
//! The worker wiring cases are in `bento-worker/tests/embeddings_worker_wiring.rs`.

use std::collections::HashMap;
use std::path::Path;

use bento_domain::smart_search::EMBEDDINGS_PROVIDER_CHOICES;
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::settings::{
    Settings, live_embeddings_provider, load_effective_settings_with, serialize_setting_value, settings_database_path,
};
use serde_json::Value;

fn settings(dir: &Path, provider: &str) -> Settings {
    Settings {
        data_dir: dir.join("data").display().to_string(),
        storage_backend: "local".to_string(),
        embeddings_provider: provider.to_string(),
        ..Settings::default()
    }
}

fn save_raw(settings: &Settings, raw: &str) {
    let connection = rusqlite::Connection::open(settings_database_path(settings)).unwrap();
    connection
        .execute(
            "INSERT INTO settings (key, value, updated_at) VALUES ('embeddings_provider', ?1, CURRENT_TIMESTAMP) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [raw],
        )
        .unwrap();
}

/// What activation (`managed`) and removal (`disabled`) write.
fn save_provider(settings: &Settings, value: &str) {
    save_raw(
        settings,
        &serialize_setting_value("embeddings_provider", &Value::from(value)).unwrap(),
    );
}

#[test]
fn the_live_provider_reads_the_saved_value_each_call() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path(), "disabled");
    let read = live_embeddings_provider(&settings);
    assert_eq!(read(), "disabled"); // no database yet: the startup value

    run_migrations(&settings).unwrap();
    assert_eq!(read(), "disabled"); // no row yet
    save_provider(&settings, "managed");
    assert_eq!(read(), "managed");
    save_provider(&settings, "disabled");
    assert_eq!(read(), "disabled");
}

#[test]
fn the_live_provider_ignores_unknown_values_and_pinned_providers() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path(), "disabled");
    run_migrations(&settings).unwrap();
    save_raw(&settings, "\"jina\"");
    assert!(!EMBEDDINGS_PROVIDER_CHOICES.contains(&"jina"));
    assert_eq!(live_embeddings_provider(&settings)(), "disabled");

    let custom = Settings {
        embeddings_provider: "custom".to_string(),
        ..settings.clone()
    };
    assert_eq!(live_embeddings_provider(&custom)(), "custom"); // `custom` keeps its startup wiring
}

#[test]
fn an_environment_lock_on_managed_is_never_overridden_by_a_saved_row() {
    let dir = tempfile::tempdir().unwrap();
    let base = Settings {
        data_dir: dir.path().join("data").display().to_string(),
        ..Settings::default()
    };
    run_migrations(&base).unwrap();
    save_provider(&base, "disabled");
    let environ = HashMap::from([
        ("EMBEDDINGS_PROVIDER".to_string(), "managed".to_string()),
        ("DATA_DIR".to_string(), base.data_dir.clone()),
    ]);

    let settings = load_effective_settings_with(Some(base), Some(&environ), None, &HashMap::new()).unwrap();

    assert_eq!(settings.embeddings_provider, "managed");
    assert_eq!(live_embeddings_provider(&settings)(), "managed");
}

#[test]
fn an_environment_lock_on_disabled_reads_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data").display().to_string();
    let environ = HashMap::from([
        ("EMBEDDINGS_PROVIDER".to_string(), "disabled".to_string()),
        ("DATA_DIR".to_string(), data_dir.clone()),
    ]);
    let base = Settings {
        data_dir,
        ..Settings::default()
    };

    let settings = load_effective_settings_with(Some(base), Some(&environ), None, &HashMap::new()).unwrap();

    assert_eq!(live_embeddings_provider(&settings)(), "disabled");
}

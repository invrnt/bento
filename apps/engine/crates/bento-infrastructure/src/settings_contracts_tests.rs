//! Settings contracts: registry entries, aliases, fake backend directory.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use bento_domain::settings::{SettingApplyMode, SettingValueType};
use bento_domain::settings_registry::{SETTINGS_BY_ALIAS, SETTINGS_BY_KEY};

use super::{Settings, fake_telegram_directory};

fn resolve(environ: &[(&str, &str)]) -> Result<Settings, super::SettingsError> {
    let environ: HashMap<String, String> = environ
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    Settings::from_sources(&Map::new(), &environ)
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64()
}

#[test]
fn new_registry_entries_match_settings_model() {
    use SettingValueType::*;
    let cases: [(&str, &str, SettingValueType, Value, Option<f64>, Option<f64>); 10] = [
        (
            "telegram_parallel_transfers",
            "performance",
            Integer,
            json!(1),
            Some(1.0),
            Some(4.0),
        ),
        (
            "telegram_part_size_mb",
            "advanced",
            Integer,
            json!(512),
            Some(64.0),
            Some(1950.0),
        ),
        ("relay_url", "advanced", String, json!(""), None, None),
        ("public_site_url", "advanced", String, json!(""), None, None),
        (
            "inbox_keep_hours",
            "telegram",
            Integer,
            json!(24),
            Some(0.0),
            Some(720.0),
        ),
        (
            "trash_retention_days",
            "storage",
            Integer,
            json!(30),
            Some(1.0),
            Some(365.0),
        ),
        ("cache_max_gb", "storage", Number, json!(10), Some(1.0), Some(2048.0)),
        ("backup_pause_on_battery", "backup", Boolean, json!(true), None, None),
        (
            "backup_bandwidth_limit_kbps",
            "backup",
            Integer,
            json!(0),
            Some(0.0),
            Some(1_000_000.0),
        ),
        ("fake_telegram_dir", "advanced", Path, json!(""), None, None),
    ];
    let dump = Settings::default().model_dump();
    for (key, group, value_type, default, minimum, maximum) in cases {
        let definition = SETTINGS_BY_KEY[key];
        assert_eq!(definition.group, group, "{key}");
        assert_eq!(definition.value_type, value_type, "{key}");
        if default.is_number() {
            assert_eq!(number(&definition.default), number(&default), "{key}");
            assert_eq!(number(&dump[key]), number(&default), "{key}");
        } else {
            assert_eq!(definition.default, default, "{key}");
            assert_eq!(dump[key], default, "{key}");
        }
        assert_eq!((definition.minimum, definition.maximum), (minimum, maximum), "{key}");
        assert_eq!(definition.label_key, format!("settings.{key}.label"));
        assert_eq!(definition.help_key, format!("settings.{key}.help"));
        assert!(!definition.secret && definition.editable, "{key}");
    }
}

#[test]
fn documented_environment_aliases() {
    for (alias, key) in [
        ("BENTO_RELAY_URL", "relay_url"),
        ("BENTO_PUBLIC_SITE_URL", "public_site_url"),
        ("BENTO_FAKE_TELEGRAM_DIR", "fake_telegram_dir"),
        ("STORAGE_BACKEND", "storage_backend"),
    ] {
        assert_eq!(SETTINGS_BY_ALIAS[alias].key, key);
    }

    let settings = resolve(&[
        ("BENTO_RELAY_URL", "wss://relay.example"),
        ("BENTO_TELEGRAM_PART_SIZE_MB", "1024"),
        ("BENTO_CACHE_MAX_GB", "2.5"),
        ("BENTO_BACKUP_PAUSE_ON_BATTERY", "false"),
        ("BENTO_FAKE_TELEGRAM_DIR", "/tmp/fake-cloud"),
    ])
    .unwrap();

    assert_eq!(settings.relay_url, "wss://relay.example");
    assert_eq!(settings.telegram_part_size_mb, 1024);
    assert_eq!(settings.cache_max_gb, 2.5);
    assert!(!settings.backup_pause_on_battery);
    assert_eq!(fake_telegram_directory(&settings), PathBuf::from("/tmp/fake-cloud"));
}

#[test]
fn storage_backend_accepts_fake_outside_production_only() {
    assert_eq!(
        SETTINGS_BY_KEY["storage_backend"].choices,
        ["local", "telegram", "fake"]
    );
    assert_eq!(resolve(&[("STORAGE_BACKEND", "fake")]).unwrap().storage_backend, "fake");
    let error = resolve(&[("STORAGE_BACKEND", "fake"), ("ENVIRONMENT", "production")]).unwrap_err();
    assert!(error.to_string().contains("fake Telegram backend"), "{error}");
    assert_eq!(
        resolve(&[("STORAGE_BACKEND", "telegram"), ("ENVIRONMENT", "production")])
            .unwrap()
            .storage_backend,
        "telegram"
    );
}

#[test]
fn fake_directory_defaults_inside_data_dir() {
    let settings = Settings::from_sources(
        &json!({"data_dir": "/data/bento"}).as_object().cloned().unwrap(),
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(
        fake_telegram_directory(&settings),
        PathBuf::from("/data/bento/fake-telegram")
    );
}

#[test]
fn backup_policy_settings_apply_live() {
    assert_eq!(
        SETTINGS_BY_KEY["backup_pause_on_battery"].apply_mode,
        SettingApplyMode::Live
    );
    assert_eq!(
        SETTINGS_BY_KEY["backup_bandwidth_limit_kbps"].apply_mode,
        SettingApplyMode::Live
    );
    assert_eq!(
        SETTINGS_BY_KEY["fake_telegram_dir"].apply_mode,
        SettingApplyMode::RestartServices
    );
}

/// Peer indexing settings: registry, platform defaults, live reader.
#[test]
fn index_peer_assets_registry_platform_defaults_and_live_reader() {
    use bento_domain::settings_registry::{PLATFORM_DEFAULTS, is_hidden, platform_default};

    let definition = SETTINGS_BY_KEY["index_peer_assets"];
    assert_eq!(definition.value_type, SettingValueType::Boolean);
    assert_eq!(definition.default, json!(true));
    assert_eq!(definition.group, "ai");
    assert_eq!(definition.apply_mode, SettingApplyMode::Live);
    assert_eq!(definition.env_aliases, vec!["BENTO_INDEX_PEER_ASSETS".to_string()]);
    assert_eq!(SETTINGS_BY_ALIAS["BENTO_INDEX_PEER_ASSETS"].key, "index_peer_assets");
    assert!(definition.editable && !definition.secret && !definition.advanced);

    assert_eq!(platform_default("index_peer_assets", "auto"), &json!(true));
    assert_eq!(platform_default("index_peer_assets", "android"), &json!(false));
    assert_eq!(PLATFORM_DEFAULTS["android"]["index_peer_assets"], json!(false));
    assert!(is_hidden("index_peer_assets", "android"));
    assert!(!is_hidden("index_peer_assets", "auto"));

    assert!(Settings::default().index_peer_assets);
    let android = Settings {
        platform: "android".to_owned(),
        index_peer_assets: true,
        ..Settings::default()
    };
    assert!(!super::live_index_peer_assets(&android)());

    // Locked by the environment: the live reader returns the startup value without reading SQLite.
    let directory = tempfile::tempdir().unwrap();
    let base = Settings {
        data_dir: directory.path().to_string_lossy().into_owned(),
        ..Settings::default()
    };
    let environ = HashMap::from([("BENTO_INDEX_PEER_ASSETS".to_string(), "false".to_string())]);
    let locked =
        super::load_effective_settings_with(Some(base), Some(&environ), Some(Default::default()), &HashMap::new())
            .unwrap();
    assert!(!locked.index_peer_assets);
    assert!(!super::live_index_peer_assets(&locked)());
}

// Smart search settings: aliases, registry entries, the `Settings` model and environment loading.

fn init(values: Value) -> Map<String, Value> {
    values.as_object().cloned().unwrap()
}

#[test]
fn smart_search_registry_entries_aliases_and_advanced_keys() {
    use bento_domain::settings_registry::{ADVANCED_SETTINGS, is_advanced};
    use bento_domain::smart_search::default_embedding_threads;

    let cpus = std::thread::available_parallelism().map_or(1, |count| count.get() as i64);
    let threads = default_embedding_threads(cpus);
    let cases: [(&str, SettingValueType, Value); 10] = [
        (
            "smart_search_model",
            SettingValueType::Choice,
            json!("embeddinggemma-2-q8_0"),
        ),
        ("custom_model_path", SettingValueType::Path, json!("")),
        ("custom_mmproj_path", SettingValueType::Path, json!("")),
        ("custom_query_prefix", SettingValueType::String, json!("")),
        ("custom_document_prefix", SettingValueType::String, json!("")),
        ("custom_pooling", SettingValueType::Choice, json!("auto")),
        ("embedding_dimensions", SettingValueType::Integer, json!(768)),
        ("llama_server_path", SettingValueType::Path, json!("")),
        ("embedding_server_url", SettingValueType::String, json!("")),
        ("embedding_threads", SettingValueType::Integer, json!(threads)),
    ];
    let dump = Settings::default().model_dump();
    for (key, value_type, default) in cases {
        let definition = SETTINGS_BY_KEY[key];
        assert_eq!(
            (definition.group.as_str(), definition.value_type, &definition.default),
            ("ai", value_type, &default),
            "{key}"
        );
        assert_eq!(definition.apply_mode, SettingApplyMode::RestartServices, "{key}");
        assert_eq!(definition.label_key, format!("settings.{key}.label"));
        assert!(!definition.secret && definition.editable, "{key}");
        assert_eq!(dump[key], default, "{key}");
    }
    assert!((1..=4).contains(&threads));
    assert_eq!(threads, 4.min(1.max(cpus / 2)));

    for alias in [
        "BENTO_CUSTOM_MODEL_PATH",
        "JINA_MODEL_PATH",
        "BENTO_EMBEDDING_MODEL_PATH",
    ] {
        assert_eq!(SETTINGS_BY_ALIAS[alias].key, "custom_model_path", "{alias}");
    }
    for (alias, key) in [
        ("BENTO_SMART_SEARCH_MODEL", "smart_search_model"),
        ("BENTO_CUSTOM_MMPROJ_PATH", "custom_mmproj_path"),
        ("BENTO_CUSTOM_QUERY_PREFIX", "custom_query_prefix"),
        ("BENTO_CUSTOM_DOCUMENT_PREFIX", "custom_document_prefix"),
        ("BENTO_CUSTOM_POOLING", "custom_pooling"),
        ("BENTO_EMBEDDING_DIMENSIONS", "embedding_dimensions"),
        ("BENTO_LLAMA_SERVER_BINARY", "llama_server_path"),
        ("BENTO_EMBEDDING_SERVER_URL", "embedding_server_url"),
        ("BENTO_EMBEDDING_THREADS", "embedding_threads"),
    ] {
        assert_eq!(SETTINGS_BY_ALIAS[alias].key, key, "{alias}");
    }

    let advanced = [
        "custom_model_path",
        "custom_mmproj_path",
        "custom_query_prefix",
        "custom_document_prefix",
        "custom_pooling",
        "embedding_dimensions",
        "llama_server_path",
        "embedding_server_url",
        "embedding_threads",
    ];
    assert_eq!(
        ADVANCED_SETTINGS
            .iter()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>(),
        advanced.into_iter().collect()
    );
    assert!(advanced.iter().all(|key| is_advanced(key)));
    assert_eq!(Settings::default().embeddings_provider, "disabled");
    assert_eq!(Settings::default().smart_search_model, "embeddinggemma-2-q8_0");
}

#[test]
fn settings_model_maps_jina_and_the_old_field_name() {
    let directory = tempfile::tempdir().unwrap();
    let model = directory.path().join("own.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let data_dir = directory.path().join("data").to_string_lossy().into_owned();
    let model_path = model.to_string_lossy().into_owned();
    let empty = HashMap::new();

    let old_name = Settings::from_sources(&init(json!({"jina_model_path": "/m.gguf"})), &empty).unwrap();
    assert_eq!(old_name.custom_model_path, "/m.gguf");
    let new_name = Settings::from_sources(&init(json!({"custom_model_path": "/m.gguf"})), &empty).unwrap();
    assert_eq!(new_name.jina_model_path(), "/m.gguf");

    let without_model = Settings::from_sources(
        &init(json!({"embeddings_provider": "jina", "data_dir": data_dir})),
        &empty,
    )
    .unwrap();
    assert_eq!(without_model.embeddings_provider, "disabled");
    let with_model = Settings::from_sources(
        &init(json!({"embeddings_provider": "jina", "custom_model_path": model_path})),
        &empty,
    )
    .unwrap();
    assert_eq!(with_model.embeddings_provider, "custom");
    let gone = Settings::from_sources(&init(json!({"smart_search_model": "gone-model"})), &empty).unwrap();
    assert_eq!(gone.smart_search_model, "embeddinggemma-2-q8_0");
}

#[test]
fn environment_aliases_reach_custom_model_path_and_jina_does_not_break_loading() {
    let directory = tempfile::tempdir().unwrap();
    let model = directory.path().join("own.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let model_path = model.to_string_lossy().into_owned();
    let base = || Settings {
        data_dir: directory.path().join("data").to_string_lossy().into_owned(),
        ..Settings::default()
    };
    let load = |environ: &[(&str, &str)]| {
        let environ: HashMap<String, String> = environ
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        super::load_effective_settings_with(Some(base()), Some(&environ), Some(Default::default()), &HashMap::new())
            .unwrap()
    };

    for alias in [
        "JINA_MODEL_PATH",
        "BENTO_EMBEDDING_MODEL_PATH",
        "BENTO_CUSTOM_MODEL_PATH",
    ] {
        let settings = load(&[(alias, "/models/own.gguf")]);
        assert_eq!(settings.custom_model_path, "/models/own.gguf", "{alias}");
        assert_eq!(settings.jina_model_path(), "/models/own.gguf", "{alias}");
    }

    let missing = load(&[("EMBEDDINGS_PROVIDER", "jina")]);
    assert_eq!(missing.embeddings_provider, "disabled");
    let present = load(&[
        ("EMBEDDINGS_PROVIDER", "jina"),
        ("JINA_MODEL_PATH", model_path.as_str()),
    ]);
    assert_eq!(present.embeddings_provider, "custom");
    assert_eq!(present.custom_model_path, model_path);
}

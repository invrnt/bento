//! Smart search settings: validation, legacy `jina` values, aliases, import preview.
//! The registry checks live in `bento-domain/src/settings_registry.rs` (`smart_search_choices_and_defaults`,
//! `model_ids_mirror_the_canonical_manifest`, `advanced_and_hidden_flags`) and
//! `bento-infrastructure/src/settings_contracts_tests.rs` (aliases, the `Settings` model, environment loading).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_domain::settings::{
    PersistedSettings, PublicSettings, SecretReferenceMutation, SettingApplyMode, SettingSource,
    SettingsValidationResult,
};
use bento_domain::settings_registry::{
    DEFAULT_SMART_SEARCH_MODEL_ID, LEGACY_CUSTOM_MODEL_PATH, SETTINGS_BY_KEY, SMART_SEARCH_MODEL_IDS,
};
use bento_domain::smart_search::{ModelSpec, parse_manifest};
use bento_ports::models::ModelCatalogPort;
use bento_ports::settings::SettingsRepositoryPort;

use super::{EditableSettingsService, EditableSettingsServiceOptions, resolve_effective_settings};

/// The shipped manifest (the canonical `manifest_v1.json`).
const MANIFEST: &str = include_str!("../../bento-infrastructure/src/models/manifest.json");

struct Saved(PersistedSettings);

#[async_trait]
impl SettingsRepositoryPort for Saved {
    async fn load(&self) -> Result<PersistedSettings, DomainError> {
        Ok(self.0.clone())
    }

    async fn compare_and_set(
        &self,
        _expected_revision: i64,
        _values: &HashMap<String, String>,
        _secret_references: &HashMap<String, SecretReferenceMutation>,
    ) -> Result<PersistedSettings, DomainError> {
        unreachable!("these tests never write")
    }

    async fn get_public_settings(&self) -> Result<PublicSettings, DomainError> {
        unreachable!("these tests never read public settings")
    }

    async fn set_value(&self, _key: &str, _value: &str) -> Result<(), DomainError> {
        unreachable!("these tests never write")
    }
}

struct ManifestCatalog(Vec<ModelSpec>);

impl ModelCatalogPort for ManifestCatalog {
    fn default(&self) -> ModelSpec {
        self.0[0].clone()
    }

    fn get(&self, model_id: &str, _revision: Option<&str>) -> Option<ModelSpec> {
        self.0.iter().find(|spec| spec.model_id == model_id).cloned()
    }

    fn all(&self) -> Vec<ModelSpec> {
        self.0.clone()
    }
}

fn specs() -> Vec<ModelSpec> {
    let data: Value = serde_json::from_str(MANIFEST).unwrap();
    parse_manifest(data.as_object().unwrap()).unwrap().0
}

fn saved(values: Value) -> PersistedSettings {
    PersistedSettings {
        values: values
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.to_string()))
            .collect(),
        ..PersistedSettings::default()
    }
}

fn service(platform: Option<&str>, catalog: Option<Vec<ModelSpec>>) -> EditableSettingsService {
    let mut policy_values = Map::new();
    if let Some(platform) = platform {
        policy_values.insert("platform".to_string(), json!(platform));
    }
    EditableSettingsService::new(
        Arc::new(Saved(PersistedSettings::default())),
        EditableSettingsServiceOptions {
            environ: Some(HashMap::new()),
            runtime_mode: "desktop".to_string(),
            policy_values,
            model_catalog: catalog.map(|specs| Arc::new(ManifestCatalog(specs)) as Arc<dyn ModelCatalogPort>),
            ..Default::default()
        },
    )
}

async fn validate_with(
    values: Value,
    platform: Option<&str>,
    catalog: Option<Vec<ModelSpec>>,
    probes: bool,
) -> SettingsValidationResult {
    let values = values.as_object().cloned().unwrap();
    service(platform, catalog)
        .validate(&values, None, probes)
        .await
        .unwrap()
}

async fn validate(values: Value) -> SettingsValidationResult {
    validate_with(values, None, None, false).await
}

fn codes(result: &SettingsValidationResult) -> Vec<(String, String)> {
    result
        .errors
        .iter()
        .map(|issue| (issue.key.clone(), issue.code.clone()))
        .collect()
}

fn pair(key: &str, code: &str) -> Vec<(String, String)> {
    vec![(key.to_string(), code.to_string())]
}

fn environ(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn value_of(snapshot: &bento_domain::settings::EffectiveSettingsSnapshot, key: &str) -> Option<Value> {
    snapshot.values[key].value.clone()
}

// Environment aliases ------------------------------------------------------------------------------------------

#[test]
fn headless_aliases_set_custom_model_path_and_the_new_one_wins() {
    for alias in [
        "JINA_MODEL_PATH",
        "BENTO_EMBEDDING_MODEL_PATH",
        "BENTO_CUSTOM_MODEL_PATH",
    ] {
        let snapshot = resolve_effective_settings(
            &PersistedSettings::default(),
            &environ(&[(alias, "/models/own.gguf")]),
            "headless",
            None,
        );
        let item = &snapshot.values["custom_model_path"];
        assert_eq!(item.value, Some(json!("/models/own.gguf")), "{alias}");
        assert_eq!(item.source, SettingSource::Environment, "{alias}");
        assert!(item.locked, "{alias}");
    }
    let snapshot = resolve_effective_settings(
        &PersistedSettings::default(),
        &environ(&[
            ("JINA_MODEL_PATH", "/old.gguf"),
            ("BENTO_CUSTOM_MODEL_PATH", "/new.gguf"),
        ]),
        "headless",
        None,
    );
    assert_eq!(value_of(&snapshot, "custom_model_path"), Some(json!("/new.gguf")));
}

#[tokio::test]
async fn import_preview_maps_legacy_aliases_to_new_keys() {
    let preview = service(None, None)
        .import_preview("JINA_MODEL_PATH=/models/own.gguf\nBENTO_EMBEDDING_THREADS=2\nEMBEDDINGS_PROVIDER=jina")
        .await
        .unwrap();
    let items: HashMap<String, Value> = preview["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| (item["env_key"].as_str().unwrap().to_string(), item.clone()))
        .collect();
    assert_eq!(items["JINA_MODEL_PATH"]["key"], json!("custom_model_path"));
    assert_eq!(items["JINA_MODEL_PATH"]["value"], json!("/models/own.gguf"));
    assert_eq!(items["BENTO_EMBEDDING_THREADS"]["value"], json!(2));
    assert_eq!(items["EMBEDDINGS_PROVIDER"]["key"], json!("embeddings_provider"));
}

// Leftover `jina` values follow the 0009 rule ------------------------------------------------------------------

#[test]
fn saved_jina_becomes_custom_with_a_model_and_disabled_without_one() {
    let directory = tempfile::tempdir().unwrap();
    let model = directory.path().join("own.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let data_dir = directory.path().join("data").to_string_lossy().into_owned();
    let resolve = |values: Value| resolve_effective_settings(&saved(values), &HashMap::new(), "desktop", None);

    let present = resolve(json!({
        "embeddings_provider": "jina",
        "custom_model_path": model.to_string_lossy(),
        "data_dir": data_dir,
    }));
    assert_eq!(value_of(&present, "embeddings_provider"), Some(json!("custom")));
    assert_eq!(
        value_of(&present, "custom_model_path"),
        Some(json!(model.to_string_lossy()))
    );

    let missing = resolve(json!({
        "embeddings_provider": "jina",
        "custom_model_path": directory.path().join("missing.gguf").to_string_lossy(),
        "data_dir": data_dir,
    }));
    assert_eq!(value_of(&missing, "embeddings_provider"), Some(json!("disabled")));
}

#[test]
fn saved_jina_at_the_old_default_path_becomes_custom_with_that_path() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path().join("data");
    let legacy = directory.path().join(LEGACY_CUSTOM_MODEL_PATH);
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, b"GGUF").unwrap();
    let snapshot = resolve_effective_settings(
        &saved(json!({"embeddings_provider": "jina", "data_dir": data_dir.to_string_lossy()})),
        &HashMap::new(),
        "desktop",
        None,
    );
    assert_eq!(value_of(&snapshot, "embeddings_provider"), Some(json!("custom")));
    assert_eq!(
        value_of(&snapshot, "custom_model_path"),
        Some(json!(LEGACY_CUSTOM_MODEL_PATH))
    );
}

#[test]
fn unknown_saved_provider_and_model_fall_back_safely() {
    let snapshot = resolve_effective_settings(
        &saved(json!({
            "embeddings_provider": "weird",
            "smart_search_model": "gone-model",
            "data_dir": "/nonexistent-bento/data",
        })),
        &HashMap::new(),
        "desktop",
        None,
    );
    assert_eq!(value_of(&snapshot, "embeddings_provider"), Some(json!("disabled")));
    assert_eq!(
        value_of(&snapshot, "smart_search_model"),
        Some(json!(DEFAULT_SMART_SEARCH_MODEL_ID))
    );
}

// Validation ---------------------------------------------------------------------------------------------------

#[tokio::test]
async fn jina_is_rejected_as_new_input() {
    let result = validate(json!({"embeddings_provider": "jina"})).await;
    assert_eq!(codes(&result), pair("embeddings_provider", "invalid_value"));
}

#[tokio::test]
async fn custom_requires_a_model_path_unless_an_external_server_is_set() {
    let result = validate(json!({"embeddings_provider": "custom"})).await;
    assert_eq!(codes(&result), pair("custom_model_path", "model_path_required"));
    let with_path = validate(json!({"embeddings_provider": "custom", "custom_model_path": "/models/own.gguf"})).await;
    assert!(with_path.valid, "{:?}", with_path.errors);
    let with_server =
        validate(json!({"embeddings_provider": "custom", "embedding_server_url": "http://127.0.0.1:9000"})).await;
    assert!(with_server.valid, "{:?}", with_server.errors);
}

#[tokio::test]
async fn managed_is_offered_on_android() {
    let result = validate_with(json!({"embeddings_provider": "managed"}), Some("android"), None, false).await;
    assert!(result.valid, "{:?}", result.errors);
    let unknown = validate_with(json!({"embeddings_provider": "jina"}), Some("android"), None, false).await;
    assert_eq!(codes(&unknown), pair("embeddings_provider", "invalid_value"));
    let mock = validate_with(json!({"embeddings_provider": "mock"}), Some("android"), None, false).await;
    assert!(mock.valid, "{:?}", mock.errors);
}

#[tokio::test]
async fn managed_dimensions_follow_the_model_matryoshka_list() {
    let cases = [
        ("embeddinggemma-2-q8_0", 512, true),
        ("embeddinggemma-2-q8_0", 128, true),
        ("embeddinggemma-2-q8_0", 300, false),
        ("embeddinggemma-2-q8_0", 1024, false),
        ("qwen3-embedding-0.6b-q8_0", 1024, true),
        ("qwen3-embedding-0.6b-q8_0", 128, false),
    ];
    for with_catalog in [false, true] {
        for (model_id, dims, valid) in cases {
            let catalog = with_catalog.then(specs);
            let values =
                json!({"embeddings_provider": "managed", "smart_search_model": model_id, "embedding_dimensions": dims});
            let result = validate_with(values, None, catalog, false).await;
            assert_eq!(
                result.valid, valid,
                "{model_id} {dims} catalog={with_catalog}: {:?}",
                result.errors
            );
            if !valid {
                assert_eq!(codes(&result), pair("embedding_dimensions", "invalid_model_spec"));
            }
        }
    }
}

#[tokio::test]
async fn default_dimensions_are_valid_for_every_managed_model_and_free_outside_managed_mode() {
    for model_id in SMART_SEARCH_MODEL_IDS {
        let result = validate(json!({"embeddings_provider": "managed", "smart_search_model": model_id})).await;
        assert!(result.valid, "{model_id}: {:?}", result.errors);
    }
    let mock = validate(json!({"embeddings_provider": "mock", "embedding_dimensions": 300})).await;
    assert!(mock.valid, "{:?}", mock.errors);
}

#[tokio::test]
async fn managed_model_missing_from_the_catalog_is_rejected() {
    let only_default: Vec<ModelSpec> = specs()
        .into_iter()
        .filter(|spec| spec.model_id == DEFAULT_SMART_SEARCH_MODEL_ID)
        .collect();
    let values = json!({"embeddings_provider": "managed", "smart_search_model": "qwen3-embedding-0.6b-q8_0"});
    let result = validate_with(values, None, Some(only_default), false).await;
    assert_eq!(codes(&result), pair("smart_search_model", "invalid_model_spec"));
}

#[tokio::test]
async fn constraint_errors() {
    let cases = [
        (json!({"smart_search_model": "unknown-model"}), "smart_search_model"),
        (json!({"custom_pooling": "max"}), "custom_pooling"),
        (json!({"embedding_threads": 0}), "embedding_threads"),
        (json!({"embedding_threads": 65}), "embedding_threads"),
        (json!({"embedding_dimensions": 0}), "embedding_dimensions"),
    ];
    for (values, key) in cases {
        let result = validate(values.clone()).await;
        assert_eq!(codes(&result), pair(key, "invalid_value"), "{values}");
    }
}

#[tokio::test]
async fn embedding_server_url_must_be_http_and_warns_off_device() {
    let ftp = validate(json!({"embedding_server_url": "ftp://127.0.0.1/x"})).await;
    assert_eq!(codes(&ftp), pair("embedding_server_url", "invalid_url"));
    for local in [
        "http://127.0.0.1:8080/v1/embeddings",
        "http://localhost:8080",
        "http://[::1]:8080",
    ] {
        let result = validate(json!({"embedding_server_url": local})).await;
        assert!(result.valid, "{local}: {:?}", result.errors);
        assert!(
            !result.warnings.iter().any(|issue| issue.key == "embedding_server_url"),
            "{local}"
        );
    }
    let remote = validate(json!({"embedding_server_url": "http://192.168.1.5:8080"})).await;
    assert!(remote.valid);
    assert!(
        remote
            .warnings
            .iter()
            .any(|issue| issue.key == "embedding_server_url" && issue.code == "embedding_server_not_local")
    );
}

#[tokio::test]
async fn custom_model_probes() {
    let directory = tempfile::tempdir().unwrap();
    let model = directory.path().join("own.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let data_dir = directory.path().join("data").to_string_lossy().into_owned();
    let model_path = model.to_string_lossy().into_owned();

    let passed = validate_with(
        json!({"embeddings_provider": "custom", "data_dir": data_dir, "custom_model_path": model_path}),
        None,
        None,
        true,
    )
    .await;
    assert!(passed.valid, "{:?}", passed.errors);
    let probes: Vec<(&str, &str)> = passed
        .probes
        .iter()
        .map(|probe| (probe.key.as_str(), probe.status.as_str()))
        .collect();
    assert_eq!(probes, vec![("data_dir", "passed"), ("custom_model_path", "passed")]);

    let missing_mmproj = directory.path().join("missing.gguf").to_string_lossy().into_owned();
    let failed = validate_with(
        json!({
            "embeddings_provider": "custom",
            "data_dir": data_dir,
            "custom_model_path": model_path,
            "custom_mmproj_path": missing_mmproj,
        }),
        None,
        None,
        true,
    )
    .await;
    assert_eq!(codes(&failed), pair("custom_mmproj_path", "settings_probe_failed"));

    // Relative paths resolve against the data directory's parent, like the runtime.
    let relative = validate_with(
        json!({"embeddings_provider": "custom", "data_dir": data_dir, "custom_model_path": "own.gguf"}),
        None,
        None,
        true,
    )
    .await;
    assert!(relative.valid, "{:?}", relative.errors);
}

#[cfg(unix)]
#[tokio::test]
async fn llama_server_path_probe_requires_an_executable() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let program = directory.path().join("llama-server");
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
    let values = json!({"llama_server_path": program.to_string_lossy()});
    let result = validate_with(values.clone(), None, None, true).await;
    assert_eq!(codes(&result), pair("llama_server_path", "settings_probe_failed"));
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let result = validate_with(values, None, None, true).await;
    assert!(result.valid, "{:?}", result.errors);
}

#[tokio::test]
async fn runtime_settings_restart_services() {
    let threads = if SETTINGS_BY_KEY["embedding_threads"].default == json!(1) {
        2
    } else {
        1
    };
    let result = validate(json!({"embedding_threads": threads})).await;
    assert_eq!(result.restart_plan.mode, SettingApplyMode::RestartServices);
    assert_eq!(
        result.restart_plan.services,
        vec!["api".to_string(), "worker".to_string()]
    );
}

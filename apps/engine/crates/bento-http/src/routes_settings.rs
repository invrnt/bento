//! Port of `bento/interfaces/http/routes_settings.py`: the editable settings (schema, values, validate, patch,
//! import preview, export).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use bento_adapters::db::clock::SystemClock;
use bento_adapters::db::engine::{create_session_factory, sqlite_url};
use bento_adapters::jobs::sqlite_queue::SQLiteJobQueue;
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_adapters::settings::SQLiteSettingsRepository;
use bento_application::settings::{EditableSettingsService, EditableSettingsServiceOptions};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobPriority, JobType};
use bento_domain::settings::{
    EffectiveSettingsSnapshot, RestartPlan, SecretReferenceMutation, SettingSource, SettingsValidationResult,
};
use bento_domain::settings_registry::{SETTINGS_BY_KEY, SETTINGS_REGISTRY, choices_for, is_advanced, is_hidden};
use bento_domain::smart_search::LEGACY_SPACE_PREFIX;
use bento_infrastructure::models::packaged_model_catalog;
use bento_ports::jobs::{ClaimOptions, EnqueueOptions, JobQueuePort, SelectiveJobQueuePort};
use bento_ports::models::ModelCatalogPort;
use bento_ports::repositories::ClockPort;

use crate::main_module::AppState;
use crate::routes_common::{_settings, internal_server_error};
use crate::routes_system::support::{check_max_length, check_range, error_body, parse_body, try_app_cached};

const LOGGER: &str = "bento.http.settings";

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SecretReferenceRequest {
    #[serde(default)]
    pub reference: Option<String>,
    pub configured: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct SettingsDraftRequest {
    #[serde(default)]
    pub values: Map<String, Value>,
    #[serde(default)]
    pub secret_references: HashMap<String, SecretReferenceRequest>,
    #[serde(default)]
    pub run_probes: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SettingsPatchRequest {
    #[serde(default)]
    pub values: Map<String, Value>,
    #[serde(default)]
    pub secret_references: HashMap<String, SecretReferenceRequest>,
    #[serde(default)]
    pub run_probes: bool,
    pub revision: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SettingsImportPreviewRequest {
    pub content: String,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/settings/schema", get(settings_schema))
        .route("/settings/values", get(settings_values).patch(patch_settings))
        .route("/settings/validate", post(validate_settings))
        .route("/settings/import/preview", post(import_settings_preview))
        .route("/settings/export", get(export_settings))
}

/// `str(value or default)` of a snapshot entry, like the Python routes read `platform` and the providers.
fn _text(snapshot: &EffectiveSettingsSnapshot, key: &str, default: &str) -> String {
    match snapshot.values.get(key).and_then(|item| item.value.as_ref()) {
        None | Some(Value::Null) => default.to_owned(),
        Some(Value::String(text)) if text.is_empty() => default.to_owned(),
        Some(Value::Bool(false)) => default.to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => default.to_owned(),
        Some(other) => other.to_string(),
    }
}

/// `bool(value)` of a snapshot entry.
fn _truthy(snapshot: &EffectiveSettingsSnapshot, key: &str) -> bool {
    match snapshot.values.get(key).and_then(|item| item.value.as_ref()) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(items)) => !items.is_empty(),
    }
}

async fn settings_schema(State(state): State<AppState>) -> Response {
    let snapshot = match async { _service(&state)?.snapshot().await }.await {
        Ok(snapshot) => snapshot,
        Err(error) => return internal_server_error(&error),
    };
    let platform = _text(&snapshot, "platform", "auto");
    let fields: Vec<Value> = SETTINGS_REGISTRY
        .iter()
        .map(|definition| {
            let item = snapshot.values.get(definition.key.as_str());
            json!({
                "key": definition.key,
                "group": definition.group,
                "label_key": definition.label_key,
                "help_key": definition.help_key,
                "type": definition.value_type.as_str(),
                "default": if definition.secret { Value::Null } else { definition.default.clone() },
                "constraints": {
                    "choices": choices_for(&definition.key, &platform)
                        .iter()
                        .map(|choice| choice.to_string())
                        .collect::<Vec<String>>(),
                    "minimum": definition.minimum,
                    "maximum": definition.maximum,
                },
                "secret": definition.secret,
                "editable": definition.editable,
                "availability": definition.availability.as_str(),
                "apply_mode": definition.apply_mode.as_str(),
                "env_aliases": definition.env_aliases.iter().map(|alias| alias.to_string()).collect::<Vec<String>>(),
                "probe": definition.probe,
                "source": item.map(|item| item.source.as_str()),
                "locked": item.map(|item| item.locked).unwrap_or(false),
                "advanced": is_advanced(&definition.key),
                "hidden": is_hidden(&definition.key, &platform),
            })
        })
        .collect();
    Json(json!({"revision": snapshot.revision, "platform": platform, "fields": fields})).into_response()
}

async fn settings_values(State(state): State<AppState>) -> Response {
    match async { _service(&state)?.snapshot().await }.await {
        Ok(snapshot) => Json(_snapshot_response(&snapshot)).into_response(),
        Err(error) => internal_server_error(&error),
    }
}

async fn validate_settings(State(state): State<AppState>, body: Bytes) -> Response {
    let body: SettingsDraftRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) = _check_references(&body.secret_references) {
        return response;
    }
    let references = _secret_references(&body.secret_references);
    let result = async {
        _service(&state)?
            .validate(&body.values, Some(&references), body.run_probes)
            .await
    }
    .await;
    match result {
        Ok(result) => Json(_validation_response(&result)).into_response(),
        Err(error) => internal_server_error(&error),
    }
}

async fn patch_settings(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: SettingsPatchRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let checks = _check_references(&body.secret_references)
        .and_then(|_| check_range(&["body", "revision"], body.revision, Some(0), None));
    if let Err(response) = checks {
        return response;
    }
    let result = async {
        let service = _service(&state)?;
        let before = service.snapshot().await?;
        let references = _secret_references(&body.secret_references);
        let (snapshot, restart_plan) = service.apply(body.revision, &body.values, Some(&references)).await?;
        if _should_trigger_peer_backfill(&before, &snapshot) {
            // Backfill queueing must never fail saving settings.
            if let Err(error) = _trigger_peer_backfill(&state, &snapshot).await {
                tracing::warn!(target: LOGGER, "Could not enqueue peer indexing backfill: {}", error.code);
            }
        }
        let mut response = _snapshot_response(&snapshot);
        if let Value::Object(map) = &mut response {
            map.insert("restart_plan".to_owned(), _restart_plan_response(&restart_plan));
        }
        Ok::<_, DomainError>(response)
    }
    .await;
    match result {
        Ok(body) => Json(body).into_response(),
        Err(error) => _error_response(&headers, &error),
    }
}

async fn import_settings_preview(State(state): State<AppState>, body: Bytes) -> Response {
    let body: SettingsImportPreviewRequest = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) = check_max_length(&["body", "content"], Some(&body.content), 1024 * 1024) {
        return response;
    }
    match async { _service(&state)?.import_preview(&body.content).await }.await {
        Ok(preview) => Json(preview).into_response(),
        Err(error) => internal_server_error(&error),
    }
}

async fn export_settings(State(state): State<AppState>) -> Response {
    match async { _service(&state)?.export().await }.await {
        Ok(exported) => Json(exported).into_response(),
        Err(error) => internal_server_error(&error),
    }
}

fn _check_references(references: &HashMap<String, SecretReferenceRequest>) -> Result<(), Response> {
    for (key, value) in references {
        check_max_length(
            &["body", "secret_references", key.as_str(), "reference"],
            value.reference.as_deref(),
            256,
        )?;
    }
    Ok(())
}

/// The editable settings service, built once per app from the startup snapshot (environment and policy values
/// stay locked as they were at startup).
pub fn _service(state: &AppState) -> Result<Arc<EditableSettingsService>, DomainError> {
    try_app_cached(state, || {
        let settings = _settings(state);
        let repository = SQLiteSettingsRepository::new(
            create_session_factory(&sqlite_url(&state.settings_database_path))?,
            Arc::new(SystemClock),
            None,
        );
        let mut environment: HashMap<String, String> = HashMap::new();
        let mut policy_values: Map<String, Value> = Map::new();
        if let Some(effective) = settings.effective_snapshot() {
            for (key, item) in effective.values.iter() {
                let Some(definition) = SETTINGS_BY_KEY.get(key.as_str()) else {
                    continue;
                };
                if item.source == SettingSource::Environment {
                    let Some(alias) = definition.env_aliases.first() else {
                        continue;
                    };
                    let value = if definition.secret {
                        "configured".to_owned()
                    } else {
                        _python_str(item.value.as_ref())
                    };
                    environment.insert(alias.to_string(), value);
                } else if item.source == SettingSource::Policy && !definition.secret {
                    policy_values.insert(key.clone(), item.value.clone().unwrap_or(Value::Null));
                }
            }
        }
        let runtime_mode = settings.runtime_mode.to_string();
        let mut bootstrap_values = Map::new();
        if runtime_mode == "desktop" {
            bootstrap_values.insert("data_dir".to_owned(), Value::String(settings.data_dir.to_string()));
        }
        Ok(EditableSettingsService::new(
            Arc::new(repository),
            EditableSettingsServiceOptions {
                environ: Some(environment),
                runtime_mode,
                policy_values,
                bootstrap_values,
                model_catalog: _model_catalog(),
            },
        ))
    })
}

/// Python's `str(value)` for an environment-sourced value (`None` → `"None"`, booleans → `"True"`/`"False"`).
fn _python_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(other) => other.to_string(),
    }
}

/// The packaged manifest, so `smart_search_model`/`embedding_dimensions` validate against it. A broken manifest
/// falls back to the registry mirror.
fn _model_catalog() -> Option<Arc<dyn ModelCatalogPort>> {
    match packaged_model_catalog() {
        Ok(catalog) => Some(Arc::new(catalog)),
        Err(error) => {
            tracing::warn!(target: LOGGER, "Could not read the packaged model manifest: {}", error.code);
            None
        }
    }
}

pub fn _should_trigger_peer_backfill(before: &EffectiveSettingsSnapshot, after: &EffectiveSettingsSnapshot) -> bool {
    if _text(after, "platform", "auto") == "android" {
        return false;
    }
    let peer_before = _truthy(before, "index_peer_assets");
    let peer_after = _truthy(after, "index_peer_assets");
    let ocr_before = _text(before, "ocr_provider", "disabled");
    let ocr_after = _text(after, "ocr_provider", "disabled");
    let embeddings_after = _text(after, "embeddings_provider", "disabled");

    let peer_just_enabled = !peer_before && peer_after;
    let ocr_just_enabled_with_peer = ocr_before == "disabled" && ocr_after != "disabled" && peer_after;
    if !(peer_just_enabled || ocr_just_enabled_with_peer) {
        return false;
    }
    ocr_after != "disabled" || embeddings_after != "disabled"
}

async fn _trigger_peer_backfill(state: &AppState, snapshot: &EffectiveSettingsSnapshot) -> Result<(), DomainError> {
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock);
    let session_factory = create_session_factory(&sqlite_url(&state.settings_database_path))?;
    let jobs = SQLiteJobQueue::new(session_factory.clone(), clock.clone());
    let priority = JobPriority::Embedding as i64 + 1;

    let reindex_backlog = jobs
        .backlog(ClaimOptions {
            types: Some(HashSet::from([JobType::Reindex])),
            deferral: None,
        })
        .await?;
    if reindex_backlog.remaining() == 0 {
        let mut payload = Map::new();
        payload.insert("missing_only".to_owned(), Value::Bool(true));
        jobs.enqueue(JobType::Reindex, priority, payload, EnqueueOptions::default())
            .await?;
    }

    if _text(snapshot, "embeddings_provider", "disabled") == "managed" {
        let active_space = SQLiteVecSearchIndex::new(session_factory, clock, SQLiteVecSearchIndexOptions::default())?
            .active_space_id()
            .await?;
        if let Some(active_space) = active_space.filter(|space| !space.starts_with(LEGACY_SPACE_PREFIX)) {
            let reembed_backlog = jobs
                .backlog(ClaimOptions {
                    types: Some(HashSet::from([JobType::Reembed])),
                    deferral: None,
                })
                .await?;
            if reembed_backlog.remaining() == 0 {
                let mut payload = Map::new();
                payload.insert("space_id".to_owned(), Value::String(active_space));
                payload.insert("phase".to_owned(), Value::String("queue".to_owned()));
                jobs.enqueue(JobType::Reembed, priority, payload, EnqueueOptions::default())
                    .await?;
            }
        }
    }
    Ok(())
}

fn _secret_references(values: &HashMap<String, SecretReferenceRequest>) -> HashMap<String, SecretReferenceMutation> {
    values
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                SecretReferenceMutation {
                    reference: value.reference.clone(),
                    configured: value.configured,
                },
            )
        })
        .collect()
}

pub fn _snapshot_response(snapshot: &EffectiveSettingsSnapshot) -> Value {
    let mut values = Map::new();
    for (key, item) in snapshot.values.iter() {
        let Some(definition) = SETTINGS_BY_KEY.get(key.as_str()) else {
            continue;
        };
        let mut entry = Map::new();
        entry.insert("source".to_owned(), json!(item.source.as_str()));
        entry.insert("locked".to_owned(), json!(item.locked));
        entry.insert("apply_mode".to_owned(), json!(definition.apply_mode.as_str()));
        if definition.secret {
            entry.insert("configured".to_owned(), json!(item.configured.unwrap_or(false)));
        } else {
            entry.insert("value".to_owned(), item.value.clone().unwrap_or(Value::Null));
        }
        values.insert(key.clone(), Value::Object(entry));
    }
    json!({"revision": snapshot.revision, "values": values})
}

pub fn _validation_response(result: &SettingsValidationResult) -> Value {
    json!({
        "valid": result.valid,
        "errors": result
            .errors
            .iter()
            .map(|issue| json!({"key": issue.key, "code": issue.code, "message": issue.message}))
            .collect::<Vec<Value>>(),
        "warnings": result
            .warnings
            .iter()
            .map(|issue| json!({"key": issue.key, "code": issue.code, "message": issue.message}))
            .collect::<Vec<Value>>(),
        "probes": result
            .probes
            .iter()
            .map(|probe| json!({"key": probe.key, "status": probe.status, "message": probe.message}))
            .collect::<Vec<Value>>(),
        "restart_plan": _restart_plan_response(&result.restart_plan),
    })
}

pub fn _restart_plan_response(plan: &RestartPlan) -> Value {
    json!({
        "mode": plan.mode.as_str(),
        "affected_keys": plan.affected_keys.iter().cloned().collect::<Vec<String>>(),
        "services": plan.services.iter().cloned().collect::<Vec<String>>(),
    })
}

/// `409` for a revision conflict, else `400`. The request id is a fresh UUID (Python read
/// `request.state.request_id`, which nothing sets).
pub fn _error_response(_headers: &HeaderMap, error: &DomainError) -> Response {
    let status = if error.code == "settings_revision_conflict" {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    };
    error_body(status, error, uuid::Uuid::new_v4().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::settings::EffectiveSetting;

    fn snapshot(values: &[(&str, Value)]) -> EffectiveSettingsSnapshot {
        EffectiveSettingsSnapshot {
            revision: 1,
            values: values
                .iter()
                .map(|(key, value)| {
                    (
                        key.to_string(),
                        EffectiveSetting {
                            key: key.to_string(),
                            value: Some(value.clone()),
                            source: SettingSource::Default,
                            locked: false,
                            configured: None,
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn peer_backfill_triggers_when_peer_indexing_turns_on_with_a_provider() {
        let before = snapshot(&[
            ("platform", json!("auto")),
            ("index_peer_assets", json!(false)),
            ("ocr_provider", json!("rapidocr")),
            ("embeddings_provider", json!("disabled")),
        ]);
        let after = snapshot(&[
            ("platform", json!("auto")),
            ("index_peer_assets", json!(true)),
            ("ocr_provider", json!("rapidocr")),
            ("embeddings_provider", json!("disabled")),
        ]);
        assert!(_should_trigger_peer_backfill(&before, &after));
    }

    #[test]
    fn peer_backfill_skips_android_and_disabled_providers() {
        let before = snapshot(&[
            ("platform", json!("android")),
            ("index_peer_assets", json!(false)),
            ("ocr_provider", json!("rapidocr")),
            ("embeddings_provider", json!("disabled")),
        ]);
        let mut after = before.clone();
        after.values.get_mut("index_peer_assets").unwrap().value = Some(json!(true));
        assert!(!_should_trigger_peer_backfill(&before, &after));

        let before = snapshot(&[
            ("platform", json!("auto")),
            ("index_peer_assets", json!(false)),
            ("ocr_provider", json!("disabled")),
            ("embeddings_provider", json!("disabled")),
        ]);
        let mut after = before.clone();
        after.values.get_mut("index_peer_assets").unwrap().value = Some(json!(true));
        assert!(!_should_trigger_peer_backfill(&before, &after));
    }

    #[test]
    fn ocr_turning_on_with_peer_indexing_triggers() {
        let before = snapshot(&[
            ("platform", json!("auto")),
            ("index_peer_assets", json!(true)),
            ("ocr_provider", json!("disabled")),
            ("embeddings_provider", json!("disabled")),
        ]);
        let mut after = before.clone();
        after.values.get_mut("ocr_provider").unwrap().value = Some(json!("rapidocr"));
        assert!(_should_trigger_peer_backfill(&before, &after));
    }

    #[test]
    fn revision_conflicts_are_409() {
        let headers = HeaderMap::new();
        let conflict = DomainError {
            code: "settings_revision_conflict".to_owned(),
            message: "Settings were changed by another client".to_owned(),
            details: Map::new(),
        };
        assert_eq!(_error_response(&headers, &conflict).status(), StatusCode::CONFLICT);
        let other = DomainError::validation_failed("bad", None);
        assert_eq!(_error_response(&headers, &other).status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn python_str_matches_environment_rendering() {
        assert_eq!(_python_str(Some(&json!(true))), "True");
        assert_eq!(_python_str(Some(&json!(2))), "2");
        assert_eq!(_python_str(Some(&json!("x"))), "x");
    }
}

//! Port of `bento/interfaces/http/routes_system.py`: health, version, the settings summary and storage reclaim.
//!
//! `support` holds the request plumbing every A23 router shares (FastAPI-compatible 422 bodies, query/body
//! parsing, per-app caches, Python `isoformat`). It mirrors what FastAPI/Pydantic did implicitly; it can move to
//! `routes_common` once both halves of `bento-http` compile.

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use bento_application::settings::resolve_model_path;
use bento_application::storage_maintenance::StorageMaintenanceService;
use bento_domain::errors::DomainError;
use bento_infrastructure::settings::Settings;

use crate::main_module::AppState;
use crate::routes_common::{_data_dir, _domain_error_response, _settings};
use crate::routes_content::pipeline as storage_pipeline;
use crate::routes_smart_search::{activation_service as smart_search_activation, live_embeddings_provider};

use self::support::app_cached;

const LOGGER: &str = "bento.http";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub storage_backend: String,
    pub telegram_configured: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionResponse {
    pub name: String,
    pub version: String,
    pub environment: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageMaintenanceStatusResponse {
    pub connection_state: String,
    pub can_reclaim: bool,
    pub fully_remote: bool,
    pub reclaimable_bytes: i64,
    pub reclaimable_files: i64,
    pub local_blob_count: i64,
    pub telegram_blob_count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsResponse {
    pub storage_backend: String,
    pub worker_concurrency: i64,
    pub telegram_configured: bool,
    pub telegram_enabled: bool,
    pub ocr_enabled: bool,
    pub ocr_state: String,
    pub embeddings_enabled: bool,
    pub embeddings_state: String,
    pub model_available: bool,
    pub worker_status: String,
    /// Ordered like the Python dict (`cache`, `config`, `db`, `journal`, `models`, `uploads`).
    pub data_paths: serde_json::Map<String, serde_json::Value>,
    pub storage_maintenance: StorageMaintenanceStatusResponse,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageReclaimResponse {
    pub freed_bytes: i64,
    pub deleted_files: i64,
    pub retained_bytes: i64,
    pub retained_files: i64,
    pub skipped_recent_files: i64,
}

/// Route dependency of `/admin/storage/reclaim` and the settings summary (tests may inject their own).
#[derive(Clone)]
pub struct StorageMaintenanceDependencies {
    pub service: Arc<StorageMaintenanceService>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/version", get(version))
        .route("/settings", get(public_settings))
        .route("/admin/storage/reclaim", post(reclaim_storage))
}

async fn health(State(state): State<AppState>) -> Response {
    let settings = _settings(&state);
    Json(HealthResponse {
        status: "ok".to_owned(),
        storage_backend: settings.storage_backend.to_string(),
        telegram_configured: settings.telegram_configured(),
    })
    .into_response()
}

async fn version(State(state): State<AppState>) -> Response {
    let settings = _settings(&state);
    Json(VersionResponse {
        name: settings.app_name.to_string(),
        version: settings.app_version.to_string(),
        environment: settings.environment.to_string(),
    })
    .into_response()
}

async fn public_settings(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let settings = _settings(&state);
    let data_dir = _data_dir(&settings);
    let ocr_enabled = settings.ocr_provider.to_string() != "disabled";
    let embeddings_provider = live_embeddings_provider(&state);
    let embeddings_enabled = embeddings_provider != "disabled";
    let (embeddings_state, model_available) = _embeddings_status(&state, &settings, &embeddings_provider).await;
    // Python lets a failure here surface as a 500; the error model is the closest equivalent.
    let maintenance = match _storage_maintenance_dependencies(&state).service.status().await {
        Ok(status) => status,
        Err(error) => return _domain_error_response(&headers, &error),
    };
    let storage_backend = settings.storage_backend.to_string();
    let telegram_configured = settings.telegram_configured();
    let mut data_paths = serde_json::Map::new();
    for name in ["cache", "config", "db", "journal", "models", "uploads"] {
        data_paths.insert(
            name.to_owned(),
            serde_json::Value::String(data_dir.join(name).to_string_lossy().into_owned()),
        );
    }
    let worker_concurrency = settings.worker_concurrency as i64;
    Json(SettingsResponse {
        telegram_enabled: storage_backend == "telegram" && telegram_configured,
        storage_backend,
        worker_concurrency,
        telegram_configured,
        ocr_enabled,
        ocr_state: if ocr_enabled { "ready" } else { "disabled" }.to_owned(),
        embeddings_enabled,
        embeddings_state,
        model_available,
        worker_status: if worker_concurrency > 0 { "running" } else { "stopped" }.to_owned(),
        data_paths,
        storage_maintenance: _storage_maintenance_status_response(&maintenance),
    })
    .into_response()
}

async fn reclaim_storage(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match _storage_maintenance_dependencies(&state).service.reclaim().await {
        Ok(result) => Json(StorageReclaimResponse {
            freed_bytes: result.freed_bytes as i64,
            deleted_files: result.deleted_files as i64,
            retained_bytes: result.retained_bytes as i64,
            retained_files: result.retained_files as i64,
            skipped_recent_files: result.skipped_recent_files as i64,
        })
        .into_response(),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

pub fn _storage_maintenance_dependencies(state: &AppState) -> Arc<StorageMaintenanceDependencies> {
    app_cached(state, || StorageMaintenanceDependencies { service: storage_pipeline(state).maintenance.clone() })
}

/// `(embeddings_state, model_available)` for old clients (`api/smart-search-contract.md`), for `provider` as in
/// effect now.
///
/// `managed` folds the smart search status (`legacy_embeddings_state()`) and its verified install; `custom`
/// looks for the person's own model file (`custom_model_path`).
pub async fn _embeddings_status(state: &AppState, settings: &Settings, provider: &str) -> (String, bool) {
    if provider == "managed" {
        let view = match async { smart_search_activation(state)?.status().await }.await {
            Ok(view) => view,
            Err(error) => {
                tracing::warn!(target: LOGGER, "Could not read the smart search status: {}", error.code);
                return ("pending".to_owned(), false);
            }
        };
        return (view.status.legacy_embeddings_state().as_str().to_owned(), view.model_installed);
    }
    let model_path = settings.custom_model_path.as_deref().map(str::trim).unwrap_or_default().to_owned();
    let model_available = !model_path.is_empty() && resolve_model_path(&model_path, &_data_dir(settings)).is_file();
    match provider {
        "disabled" => ("disabled".to_owned(), model_available),
        "mock" => ("ready".to_owned(), model_available),
        _ => (if model_available { "ready" } else { "pending" }.to_owned(), model_available),
    }
}

fn _storage_maintenance_status_response(
    status: &bento_application::storage_maintenance::StorageMaintenanceStatus,
) -> StorageMaintenanceStatusResponse {
    StorageMaintenanceStatusResponse {
        connection_state: status.connection_state.to_string(),
        can_reclaim: status.can_reclaim,
        fully_remote: status.fully_remote,
        reclaimable_bytes: status.reclaimable_bytes as i64,
        reclaimable_files: status.reclaimable_files as i64,
        local_blob_count: status.local_blob_count as i64,
        telegram_blob_count: status.telegram_blob_count as i64,
    }
}

/// Request plumbing shared by the A23 routers: what FastAPI and Pydantic did for the Python routes.
pub(crate) mod support {
    use std::any::{Any, TypeId};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock, Weak};

    use axum::body::Bytes;
    use axum::extract::Query;
    use axum::http::{StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    use axum::Json;
    use chrono::{DateTime, NaiveDate, Timelike, Utc};
    use serde::de::DeserializeOwned;
    use serde::{Deserialize, Deserializer, Serialize};
    use serde_json::{json, Value};

    use bento_domain::errors::DomainError;

    use crate::main_module::AppState;

    /// One entry of FastAPI's `{"detail": [...]}` validation body.
    pub(crate) fn issue(kind: &str, loc: &[&str], msg: &str, input: Value) -> Value {
        json!({"type": kind, "loc": loc, "msg": msg, "input": input})
    }

    /// `422` with FastAPI's request validation body.
    pub(crate) fn validation_error(issues: Vec<Value>) -> Response {
        (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "detail": issues }))).into_response()
    }

    pub(crate) fn invalid(kind: &str, loc: &[&str], msg: &str, input: Value) -> Response {
        validation_error(vec![issue(kind, loc, msg, input)])
    }

    /// Query parameters into `T`; a type error is a `422` like FastAPI's.
    pub(crate) fn parse_query<T: DeserializeOwned>(uri: &Uri) -> Result<T, Response> {
        Query::<T>::try_from_uri(uri)
            .map(|Query(value)| value)
            .map_err(|rejection| invalid("query_parsing", &["query"], &rejection.body_text(), Value::Null))
    }

    /// A required JSON body into `T`; empty or malformed is a `422` like FastAPI's.
    pub(crate) fn parse_body<T: DeserializeOwned>(body: &Bytes) -> Result<T, Response> {
        if body.iter().all(u8::is_ascii_whitespace) {
            return Err(invalid("missing", &["body"], "Field required", Value::Null));
        }
        serde_json::from_slice::<T>(body).map_err(|error| {
            let kind = if error.is_syntax() || error.is_eof() { "json_invalid" } else { "model_attributes_type" };
            invalid(kind, &["body"], &error.to_string(), Value::Null)
        })
    }

    /// An optional JSON body (`body: Model | None = None`): empty is `None`.
    pub(crate) fn parse_optional_body<T: DeserializeOwned>(body: &Bytes) -> Result<Option<T>, Response> {
        if body.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        serde_json::from_slice::<Option<T>>(body)
            .map_err(|error| invalid("model_attributes_type", &["body"], &error.to_string(), Value::Null))
    }

    /// `Field(max_length=n)` on a string (characters, like Pydantic).
    pub(crate) fn check_max_length(loc: &[&str], value: Option<&str>, max: usize) -> Result<(), Response> {
        match value {
            Some(text) if text.chars().count() > max => Err(validation_error(vec![json!({
                "type": "string_too_long",
                "loc": loc,
                "msg": format!("String should have at most {max} characters"),
                "input": text,
                "ctx": {"max_length": max},
            })])),
            _ => Ok(()),
        }
    }

    /// `Field(min_length=n)` on a string.
    pub(crate) fn check_min_length(loc: &[&str], value: &str, min: usize) -> Result<(), Response> {
        if value.chars().count() < min {
            return Err(validation_error(vec![json!({
                "type": "string_too_short",
                "loc": loc,
                "msg": format!("String should have at least {min} character{}", if min == 1 { "" } else { "s" }),
                "input": value,
                "ctx": {"min_length": min},
            })]));
        }
        Ok(())
    }

    /// `Field(max_length=n)` on a list.
    pub(crate) fn check_max_items<T>(loc: &[&str], value: &[T], max: usize) -> Result<(), Response> {
        if value.len() > max {
            return Err(validation_error(vec![json!({
                "type": "too_long",
                "loc": loc,
                "msg": format!("List should have at most {max} items after validation, not {}", value.len()),
                "input": Value::Null,
                "ctx": {"field_type": "List", "max_length": max, "actual_length": value.len()},
            })]));
        }
        Ok(())
    }

    /// `Field(ge=..)` / `Field(le=..)` on an integer.
    pub(crate) fn check_range(loc: &[&str], value: i64, ge: Option<i64>, le: Option<i64>) -> Result<(), Response> {
        if let Some(minimum) = ge {
            if value < minimum {
                return Err(validation_error(vec![json!({
                    "type": "greater_than_equal",
                    "loc": loc,
                    "msg": format!("Input should be greater than or equal to {minimum}"),
                    "input": value.to_string(),
                    "ctx": {"ge": minimum},
                })]));
            }
        }
        if let Some(maximum) = le {
            if value > maximum {
                return Err(validation_error(vec![json!({
                    "type": "less_than_equal",
                    "loc": loc,
                    "msg": format!("Input should be less than or equal to {maximum}"),
                    "input": value.to_string(),
                    "ctx": {"le": maximum},
                })]));
            }
        }
        Ok(())
    }

    /// A `date` query parameter (`YYYY-MM-DD`).
    pub(crate) fn parse_date(loc: &[&str], value: Option<&str>) -> Result<Option<NaiveDate>, Response> {
        let Some(raw) = value else { return Ok(None) };
        NaiveDate::parse_from_str(raw, "%Y-%m-%d").map(Some).map_err(|_| {
            invalid(
                "date_from_datetime_parsing",
                loc,
                "Input should be a valid date or datetime, invalid character in year",
                Value::String(raw.to_owned()),
            )
        })
    }

    /// A string query parameter that must be one of an enum's values (`FromStr`).
    pub(crate) fn parse_enum<E: std::str::FromStr>(
        loc: &[&str],
        value: Option<&str>,
        allowed: &[&str],
    ) -> Result<Option<E>, Response> {
        let Some(raw) = value else { return Ok(None) };
        raw.parse::<E>().map(Some).map_err(|_| {
            let expected = allowed.iter().map(|item| format!("'{item}'")).collect::<Vec<_>>();
            let expected = match expected.split_last() {
                Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
                Some((last, _)) => last.clone(),
                None => String::new(),
            };
            validation_error(vec![json!({
                "type": "enum",
                "loc": loc,
                "msg": format!("Input should be {expected}"),
                "input": raw,
                "ctx": {"expected": expected},
            })])
        })
    }

    /// Distinguishes an absent field (`None`) from an explicit `null` (`Some(None)`): Pydantic's
    /// `model_fields_set`. Use with `#[serde(default, deserialize_with = "present")]` on `Option<Option<T>>`.
    pub(crate) fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        T::deserialize(deserializer).map(Some)
    }

    /// Python `datetime.isoformat()` for an aware UTC instant: microseconds only when non-zero, `+00:00`.
    pub(crate) fn isoformat(value: &DateTime<Utc>) -> String {
        if value.nanosecond() / 1_000 == 0 {
            value.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
        } else {
            value.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
        }
    }

    pub(crate) fn iso_opt(value: Option<&DateTime<Utc>>) -> Option<String> {
        value.map(isoformat)
    }

    /// `x-request-id` when the client sent one, else a fresh hex id (the error model's `request_id`).
    pub(crate) fn request_id(headers: &axum::http::HeaderMap) -> String {
        headers
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string())
    }

    /// The error model body (`docs/api/error-model.md`) with an explicit status.
    pub(crate) fn error_body(status: StatusCode, error: &DomainError, request_id: String) -> Response {
        (
            status,
            Json(json!({
                "error": {
                    "code": error.code,
                    "message": error.message,
                    "details": error.details,
                    "request_id": request_id,
                }
            })),
        )
            .into_response()
    }

    /// JSON `200` for `Ok`, the module's error mapping for `Err`.
    pub(crate) fn respond<T: Serialize>(
        result: Result<T, DomainError>,
        on_error: impl FnOnce(&DomainError) -> Response,
    ) -> Response {
        match result {
            Ok(body) => Json(body).into_response(),
            Err(error) => on_error(&error),
        }
    }

    /// `500 Internal Server Error` for what Python let escape the route (an unhandled exception).
    pub(crate) fn internal_error(error: &dyn std::fmt::Display) -> Response {
        tracing::error!(target: "bento.http", "Unhandled route error: {error}");
        (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
    }

    type CacheKey = (TypeId, usize);
    type CacheEntry = (Weak<dyn Any + Send + Sync>, Arc<dyn Any + Send + Sync>);

    fn cache() -> &'static Mutex<HashMap<CacheKey, CacheEntry>> {
        static CACHE: OnceLock<Mutex<HashMap<CacheKey, CacheEntry>>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn owner(state: &AppState) -> (usize, Weak<dyn Any + Send + Sync>) {
        let services: Arc<dyn Any + Send + Sync> = state.services.clone();
        let key = Arc::as_ptr(&state.services) as *const () as usize;
        (key, Arc::downgrade(&services))
    }

    fn lookup<T: Send + Sync + 'static>(key: CacheKey) -> Option<Arc<T>> {
        let guard = cache().lock().ok()?;
        let (owner, value) = guard.get(&key)?;
        owner.upgrade()?;
        value.clone().downcast::<T>().ok()
    }

    /// What Python cached on `request.app.state`: built once per app (keyed by its `Services`), then shared.
    pub(crate) fn app_cached<T: Send + Sync + 'static>(state: &AppState, build: impl FnOnce() -> T) -> Arc<T> {
        let (pointer, weak) = owner(state);
        let key = (TypeId::of::<T>(), pointer);
        if let Some(found) = lookup::<T>(key) {
            return found;
        }
        let value = Arc::new(build());
        store(key, weak, value.clone());
        value
    }

    /// Like `app_cached` for a fallible build: a failure is not cached (Python retried on the next request).
    pub(crate) fn try_app_cached<T: Send + Sync + 'static, E>(
        state: &AppState,
        build: impl FnOnce() -> Result<T, E>,
    ) -> Result<Arc<T>, E> {
        let (pointer, weak) = owner(state);
        let key = (TypeId::of::<T>(), pointer);
        if let Some(found) = lookup::<T>(key) {
            return Ok(found);
        }
        let value = Arc::new(build()?);
        store(key, weak, value.clone());
        Ok(value)
    }

    /// Replaces the cached value of `T` for this app (Python reassigned `request.app.state.<name>`).
    pub(crate) fn app_cache_put<T: Send + Sync + 'static>(state: &AppState, value: Arc<T>) {
        let (pointer, weak) = owner(state);
        store((TypeId::of::<T>(), pointer), weak, value);
    }

    pub(crate) fn app_cache_get<T: Send + Sync + 'static>(state: &AppState) -> Option<Arc<T>> {
        let (pointer, _) = owner(state);
        lookup::<T>((TypeId::of::<T>(), pointer))
    }

    fn store<T: Send + Sync + 'static>(key: CacheKey, owner: Weak<dyn Any + Send + Sync>, value: Arc<T>) {
        if let Ok(mut guard) = cache().lock() {
            guard.retain(|_, (alive, _)| alive.strong_count() > 0);
            guard.insert(key, (owner, value));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use chrono::TimeZone;

        #[test]
        fn isoformat_matches_python() {
            let whole = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
            assert_eq!(isoformat(&whole), "2026-01-02T03:04:05+00:00");
            let micros = whole + chrono::Duration::microseconds(1_500);
            assert_eq!(isoformat(&micros), "2026-01-02T03:04:05.001500+00:00");
        }

        #[test]
        fn body_parsing_rejects_empty_and_malformed() {
            #[derive(Deserialize)]
            struct Body {
                #[allow(dead_code)]
                name: String,
            }
            assert!(parse_body::<Body>(&Bytes::from_static(b"")).is_err());
            assert!(parse_body::<Body>(&Bytes::from_static(b"{")).is_err());
            assert!(parse_body::<Body>(&Bytes::from_static(br#"{"name":"x"}"#)).is_ok());
            assert!(parse_optional_body::<Body>(&Bytes::from_static(b"")).unwrap().is_none());
        }

        #[test]
        fn absent_and_null_fields_differ() {
            #[derive(Deserialize)]
            struct Patch {
                #[serde(default, deserialize_with = "present")]
                parent_id: Option<Option<String>>,
            }
            let absent: Patch = serde_json::from_str("{}").unwrap();
            let null: Patch = serde_json::from_str(r#"{"parent_id": null}"#).unwrap();
            assert_eq!(absent.parent_id, None);
            assert_eq!(null.parent_id, Some(None));
        }

        #[test]
        fn range_checks_follow_pydantic() {
            assert!(check_range(&["query", "max_seconds"], 0, Some(1), Some(3600)).is_err());
            assert!(check_range(&["query", "max_seconds"], 3601, Some(1), Some(3600)).is_err());
            assert!(check_range(&["query", "max_seconds"], 30, Some(1), Some(3600)).is_ok());
            assert!(check_max_length(&["query", "topics"], Some(&"x".repeat(201)), 200).is_err());
        }
    }
}

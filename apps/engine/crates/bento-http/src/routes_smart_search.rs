//! Smart search (search by meaning) endpoints,
//! `docs/api/smart-search-contract.md` §Endpoints.
//!
//! Every endpoint that changes state answers with the `SmartSearchStatus` body. Business rules live in
//! `application/smart_search/activation`; this module only validates input, maps errors and wires adapters.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_adapters::db::clock::SystemClock;
use bento_adapters::db::engine::{create_session_factory, sqlite_url};
use bento_adapters::jobs::sqlite_queue::SQLiteJobQueue;
use bento_adapters::models::sqlite_status::SQLiteSmartSearchStatusRepository;
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::runtime::in_process::in_process_supported;
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_application::settings::EditableSettingsService;
use bento_application::smart_search::activation::{
    DeviceSupportFn, HostResourcesFn, NoopSmartSearchHooks, PROVIDER_SETTING, SmartSearchActivationService,
    SmartSearchHooksPort, SmartSearchProviderSwitchPort, SmartSearchStatusView,
};
use bento_application::smart_search::reembed::{ReembedService, ReembedServiceOptions};
use bento_domain::errors::DomainError;
use bento_domain::smart_search::SmartSearchState;
use bento_domain::smart_search::device_supports_smart_search;
use bento_infrastructure::models::{license_text, model_store, packaged_model_catalog};
use bento_infrastructure::settings::live_embeddings_provider as build_reader;
use bento_ports::repositories::ClockPort;

use crate::host_resources::host_resources;
use crate::main_module::AppState;
use crate::routes_common::{_settings, internal_server_error};
use crate::routes_content::error_response;
use crate::routes_settings::_service as settings_service;
use crate::routes_system::support::{
    app_cache_get, app_cache_put, app_cached, check_max_length, check_min_length, check_range, invalid,
    parse_optional_body, try_app_cached,
};

const LOGGER: &str = "bento.http.smart_search";

fn _status_code(code: &str) -> Option<StatusCode> {
    match code {
        "smart_search_state_conflict"
        | "smart_search_no_space"
        | "smart_search_device_unsupported"
        | "settings_source_locked" => Some(StatusCode::CONFLICT),
        "invalid_model_spec" | "invalid_embedding_space" | "validation_failed" => Some(StatusCode::BAD_REQUEST),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct SmartSearchActivateRequest {
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub dims: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartSearchDownloadResponse {
    pub bytes_done: i64,
    pub bytes_total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartSearchIndexingResponse {
    pub done: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartSearchModelResponse {
    pub model_id: String,
    pub display_name: String,
    pub license_spdx: String,
    pub license_url: String,
    pub size_bytes: i64,
    pub download_host: String,
    pub dims: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartSearchUpdateProgressResponse {
    pub bytes_done: i64,
    pub bytes_total: i64,
    /// `downloading | verifying | installed | error` (the status itself stays `ready` during an update).
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartSearchUpdateResponse {
    pub revision: String,
    pub size_bytes: i64,
    /// `null` until the update action started downloading the newer revision.
    pub progress: Option<SmartSearchUpdateProgressResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartSearchImagesResponse {
    /// `off | downloading | verifying | ready | error`.
    pub state: String,
    pub bytes_done: i64,
    pub bytes_total: i64,
    pub size_bytes: i64,
    pub error_code: Option<String>,
    pub download_host: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartSearchStatusResponse {
    /// `off | downloading | paused | verifying | starting | indexing | ready | error`.
    pub state: String,
    pub waiting_network: bool,
    /// `download | checksum | space | runtime`, set exactly when `state` is `error`.
    pub error_code: Option<String>,
    pub failed_step: Option<String>,
    pub space_id: Option<String>,
    pub download: SmartSearchDownloadResponse,
    pub indexing: SmartSearchIndexingResponse,
    pub model: SmartSearchModelResponse,
    pub free_bytes: i64,
    pub update_available: Option<SmartSearchUpdateResponse>,
    pub locked: bool,
    pub search_available: bool,
    /// A re-embed into a newer space is pending; `POST /api/smart-search/use-now` switches search to it.
    pub can_use_now: bool,
    /// D8: `off`, not Android, and this machine has at least 4 cores and 8 GiB of RAM.
    pub suggest_in_onboarding: bool,
    /// This device can run search by meaning: always on desktops; a phone needs the in-process model for its CPU
    /// and at least 5 GiB of RAM. Activation answers `409 smart_search_device_unsupported` otherwise.
    pub device_supported: bool,
    /// Optional visual search (`mmproj`) add-on status, or `null` when the model has no `mmproj`.
    pub images: Option<SmartSearchImagesResponse>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/smart-search", get(smart_search_status))
        .route("/smart-search/activate", post(activate_smart_search))
        .route("/smart-search/pause", post(pause_smart_search))
        .route("/smart-search/resume", post(resume_smart_search))
        .route("/smart-search/retry", post(retry_smart_search))
        .route("/smart-search/cancel", post(cancel_smart_search))
        .route("/smart-search/update", post(update_smart_search_model))
        .route("/smart-search/use-now", post(use_smart_search_space_now))
        .route("/smart-search/model", delete(remove_smart_search_model))
        .route("/smart-search/images/activate", post(activate_smart_search_images))
        .route("/smart-search/images", delete(remove_smart_search_images))
        .route("/smart-search/license", get(smart_search_license))
}

async fn smart_search_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.status().await }.await;
    _reply(&headers, result)
}

async fn activate_smart_search(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let request_body = match _activate_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let result = async {
        activation_service(&state)?
            .activate(request_body.model_id.as_deref(), request_body.dims)
            .await
    }
    .await;
    _reply(&headers, result)
}

async fn pause_smart_search(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.pause().await }.await;
    _reply(&headers, result)
}

async fn resume_smart_search(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.resume().await }.await;
    _reply(&headers, result)
}

async fn retry_smart_search(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.retry().await }.await;
    _reply(&headers, result)
}

async fn cancel_smart_search(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.cancel().await }.await;
    _reply(&headers, result)
}

async fn update_smart_search_model(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.update().await }.await;
    _reply(&headers, result)
}

/// "Usar ya": search switches to the space being re-embedded before it reaches 100 %.
async fn use_smart_search_space_now(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.use_now().await }.await;
    _reply(&headers, result)
}

async fn remove_smart_search_model(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.remove().await.map(|(view, _)| view) }.await;
    _reply(&headers, result)
}

async fn activate_smart_search_images(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.activate_images().await }.await;
    _reply(&headers, result)
}

async fn remove_smart_search_images(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { activation_service(&state)?.remove_images().await.map(|(view, _)| view) }.await;
    _reply(&headers, result)
}

async fn smart_search_license(State(state): State<AppState>) -> Response {
    // A status failure is a 500; only a missing license file is a 404.
    let view = match async { activation_service(&state)?.status().await }.await {
        Ok(view) => view,
        Err(error) => return internal_server_error(&error),
    };
    match license_text(&view.spec.license_spdx) {
        Ok(text) => {
            let mut response = text.into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            response
        }
        Err(_) => {
            let mut response = (StatusCode::NOT_FOUND, "License text not available").into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            response
        }
    }
}

// ------------------------------------------------------------------------------------------

/// The optional body with Pydantic's constraints: `model_id` 1-64 chars of `^[a-z0-9][a-z0-9._-]*$`, `dims`
/// 1-65536.
fn _activate_body(body: &Bytes) -> Result<SmartSearchActivateRequest, Response> {
    let request = parse_optional_body::<SmartSearchActivateRequest>(body)?.unwrap_or_default();
    if let Some(model_id) = &request.model_id {
        check_min_length(&["body", "model_id"], model_id, 1)?;
        check_max_length(&["body", "model_id"], Some(model_id), 64)?;
        if !_valid_model_id(model_id) {
            return Err(invalid(
                "string_pattern_mismatch",
                &["body", "model_id"],
                "String should match pattern '^[a-z0-9][a-z0-9._-]*$'",
                Value::String(model_id.clone()),
            ));
        }
    }
    if let Some(dims) = request.dims {
        check_range(&["body", "dims"], dims, Some(1), Some(65536))?;
    }
    Ok(request)
}

fn _valid_model_id(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else { return false };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn _reply(headers: &HeaderMap, result: Result<SmartSearchStatusView, DomainError>) -> Response {
    match result {
        Ok(view) => match _response(&view) {
            Ok(body) => Json(body).into_response(),
            Err(error) => internal_server_error(&error),
        },
        Err(error) => _error(headers, &error),
    }
}

pub fn _response(view: &SmartSearchStatusView) -> Result<SmartSearchStatusResponse, serde_json::Error> {
    serde_json::from_value(serde_json::to_value(view.body())?)
}

pub fn _error(headers: &HeaderMap, error: &DomainError) -> Response {
    let mut response = error_response(headers, error);
    if let Some(status) = _status_code(&error.code) {
        *response.status_mut() = status;
    }
    response
}

/// Overrides the activation hooks (an embedding host such as Android installs its own).
/// Install before the first smart search request.
pub struct SmartSearchHooksOverride(pub Arc<dyn SmartSearchHooksPort>);

pub fn install_smart_search_hooks(state: &AppState, hooks: Arc<dyn SmartSearchHooksPort>) {
    app_cache_put(state, Arc::new(SmartSearchHooksOverride(hooks)));
}

/// The activation service, built once per app.
pub fn activation_service(state: &AppState) -> Result<Arc<SmartSearchActivationService>, DomainError> {
    try_app_cached(state, || {
        let settings = _settings(state);
        let clock: Arc<dyn ClockPort> = Arc::new(SystemClock);
        let session_factory = create_session_factory(&sqlite_url(&state.settings_database_path))?;
        let jobs = Arc::new(SQLiteJobQueue::new(session_factory.clone(), clock.clone()));
        let vectors = Arc::new(SQLiteVecSearchIndex::new(
            session_factory.clone(),
            clock.clone(),
            SQLiteVecSearchIndexOptions::default(),
        )?);
        // The API only flips spaces ("Usar ya"); the worker runs the `reembed` jobs. The activation service
        // moves the status and deletes old model files itself, so this needs no observer, catalog or store.
        let reembed = Arc::new(ReembedService::new(
            Arc::new(SQLiteAssetRepository::new(session_factory.clone())),
            vectors.clone(),
            vectors.clone(),
            jobs.clone(),
            jobs.clone(),
            clock.clone(),
            ReembedServiceOptions::default(),
        ));
        let hooks: Arc<dyn SmartSearchHooksPort> = match app_cache_get::<SmartSearchHooksOverride>(state) {
            Some(installed) => installed.0.clone(),
            None => Arc::new(NoopSmartSearchHooks),
        };
        let host: HostResourcesFn = Arc::new(|| {
            let resources = host_resources();
            Ok((resources.cpu_cores as i64, resources.ram_bytes as i64))
        });
        let mut service = SmartSearchActivationService::new(
            Arc::new(packaged_model_catalog()?),
            Arc::new(model_store(&settings.data_dir)),
            Arc::new(SQLiteSmartSearchStatusRepository::new(session_factory, clock)),
            jobs.clone(),
            Arc::new(SettingsProviderSwitch::new(settings_service(state)?)),
        );
        service.hooks = hooks;
        service.spaces = Some(vectors);
        service.reembed = Some(reembed);
        service.platform = settings.platform.to_string();
        service.host_resources = Some(host);
        service.wake = Some(jobs);
        let platform = settings.platform.to_string();
        let device: DeviceSupportFn = Arc::new(move || {
            device_supports_smart_search(&platform, in_process_supported(), host_resources().ram_bytes)
        });
        service.device_supported = Some(device);
        Ok::<_, DomainError>(service)
    })
}

struct LiveEmbeddingsProvider(Arc<dyn Fn() -> String + Send + Sync>);

/// `embeddings_provider` as in effect now (activation and removal change it while the API runs).
pub fn live_embeddings_provider(state: &AppState) -> String {
    let reader = app_cached(state, || LiveEmbeddingsProvider(build_reader(&_settings(state))));
    (reader.0)()
}

/// `(embeddings_provider, smart search space_id)` now; the search dependencies are rebuilt when it changes.
/// The space is None unless the provider is `managed` and the status is not `off`.
pub async fn live_embedding_key(state: &AppState) -> (String, Option<String>) {
    let provider = live_embeddings_provider(state);
    if provider != "managed" {
        return (provider, None);
    }
    let status = async { activation_service(state)?.repository.load().await }.await;
    match status {
        Ok(status) => {
            let space = if status.state != SmartSearchState::Off {
                status.space_id.clone()
            } else {
                None
            };
            (provider, space)
        }
        Err(error) => {
            // Search never fails on smart search bookkeeping.
            tracing::debug!(target: LOGGER, "Smart search status unavailable: {}", error.code);
            (provider, None)
        }
    }
}

/// `embeddings_provider` through the editable settings service (the env/policy lock comes from there).
pub struct SettingsProviderSwitch {
    service: Arc<EditableSettingsService>,
}

impl SettingsProviderSwitch {
    pub fn new(service: Arc<EditableSettingsService>) -> Self {
        Self { service }
    }

    async fn _set(&self, value: &str, only_from: Option<&str>) -> Result<(), DomainError> {
        for _ in 0..2 {
            let snapshot = self.service.snapshot().await?;
            let item = snapshot.values.get(PROVIDER_SETTING);
            let current: Option<Value> = item.and_then(|item| item.value.clone());
            let current_text = current.as_ref().and_then(Value::as_str);
            if current_text == Some(value) || only_from.is_some_and(|from| current_text != Some(from)) {
                return Ok(());
            }
            if item.is_some_and(|item| item.locked) && only_from.is_some() {
                return Ok(()); // turning off never fights an environment lock
            }
            let mut values = Map::new();
            values.insert(PROVIDER_SETTING.to_owned(), Value::String(value.to_owned()));
            match self.service.apply(snapshot.revision, &values, None).await {
                Ok(_) => return Ok(()),
                Err(error) if error.code == "settings_revision_conflict" => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

#[async_trait]
impl SmartSearchProviderSwitchPort for SettingsProviderSwitch {
    async fn locked(&self) -> Result<bool, DomainError> {
        let snapshot = self.service.snapshot().await?;
        Ok(snapshot.values.get(PROVIDER_SETTING).is_some_and(|item| item.locked))
    }

    async fn enable(&self) -> Result<(), DomainError> {
        self._set("managed", None).await
    }

    async fn disable(&self) -> Result<(), DomainError> {
        self._set("disabled", Some("managed")).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_follow_the_pattern() {
        assert!(_valid_model_id("multilingual-e5-small"));
        assert!(_valid_model_id("m2.v1_x"));
        assert!(!_valid_model_id("-bad"));
        assert!(!_valid_model_id("Upper"));
        assert!(!_valid_model_id(""));
    }

    #[test]
    fn activate_body_is_optional_and_bounded() {
        assert_eq!(
            _activate_body(&Bytes::new()).unwrap(),
            SmartSearchActivateRequest::default()
        );
        assert!(_activate_body(&Bytes::from_static(br#"{"dims":0}"#)).is_err());
        assert!(_activate_body(&Bytes::from_static(br#"{"dims":65537}"#)).is_err());
        assert!(_activate_body(&Bytes::from_static(br#"{"model_id":"Bad!"}"#)).is_err());
        let ok = _activate_body(&Bytes::from_static(br#"{"model_id":"e5-small","dims":384}"#)).unwrap();
        assert_eq!(ok.dims, Some(384));
    }

    #[test]
    fn status_codes_override_the_content_mapping() {
        assert_eq!(_status_code("smart_search_state_conflict"), Some(StatusCode::CONFLICT));
        assert_eq!(_status_code("smart_search_no_space"), Some(StatusCode::CONFLICT));
        assert_eq!(_status_code("settings_source_locked"), Some(StatusCode::CONFLICT));
        assert_eq!(_status_code("invalid_model_spec"), Some(StatusCode::BAD_REQUEST));
        assert_eq!(_status_code("storage_unavailable"), None);
    }
}

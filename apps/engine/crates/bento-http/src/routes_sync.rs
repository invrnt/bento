//! `/sync/status` and `/sync/now` (contract:
//! `docs/api/telegram-first-endpoints.md` § Sync).

use std::collections::BTreeMap;

use axum::Router;
use axum::extract::State;
use axum::response::Response;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{BootstrapProgress, SyncStatus};
use bento_infrastructure::services::{get_job_eligibility, get_sync_status_provider};
use bento_ports::jobs::{ClaimOptions, SelectiveJobQueuePort};

use crate::main_module::AppState;
use crate::routes_common::{internal_server_error, isoformat, ok_json};
use crate::routes_content::pipeline;

/// Public messages of the sync error codes.
pub fn _error_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "telegram_flood_wait" => "Telegram asked to wait before retrying",
        "telegram_network" => "Telegram is unreachable",
        "telegram_not_authorized" => "This device is not signed in to Telegram",
        "vault_locked" => "This device has not been granted access to the vault",
        "vault_not_found" => "No Bento vault exists in this Telegram account",
        "storage_unavailable" => "Telegram is unreachable",
        "device_removed" => "Another device removed this one from the vault; join again to sync",
        "space_keys_missing" => "The keys of this space could not be opened; its owner has to repair access",
        "space_keys_unreadable" => "Waiting for this person's other device to share the keys of this space",
        "clock_skew" => "This device's clock is more than 5 minutes off; fix it so devices keep each other's changes",
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SyncBootstrapResponse {
    pub done: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SyncErrorResponse {
    pub code: String,
    pub message: String,
    pub details: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SyncSpaceStatusResponse {
    pub space_id: String,
    pub state: String,
    pub pending_ops: i64,
    pub last_pull_at: Option<String>,
    pub bootstrap: Option<SyncBootstrapResponse>,
    pub error: Option<SyncErrorResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SyncStatusResponse {
    pub state: String,
    pub pending_ops: i64,
    pub last_push_at: Option<String>,
    pub last_pull_at: Option<String>,
    pub bootstrap: Option<SyncBootstrapResponse>,
    pub waiting_until: Option<String>,
    pub error: Option<SyncErrorResponse>,
    /// Jobs held back by device conditions, by reason (`offline|thermal|battery|charging|wifi`); empty off Android.
    pub waiting: BTreeMap<String, i64>,
    /// Per mounted space; the top-level fields keep describing the personal space.
    pub spaces: Vec<SyncSpaceStatusResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SyncNowResponse {
    pub accepted: bool,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/sync/status", get(sync_status))
        .route("/sync/now", post(sync_now))
}

pub async fn sync_status(State(state): State<AppState>) -> Response {
    let result = async {
        let status = get_sync_status_provider(&state.settings)?.status().await?;
        let mut response = _status_response(&status);
        response.waiting = _waiting(&state).await?;
        match state.services.shared_spaces() {
            Ok(Some(runtime)) => {
                let shared = runtime.spaces.sync_statuses().await?;
                let shared = shared.iter().map(|(space_id, status)| _space_status(space_id, status));
                response.spaces.extend(shared);
            }
            Ok(None) => {}
            // The personal space is still worth telling about.
            Err(error) => tracing::warn!("The sync state of the shared spaces is unavailable: {}", error.code),
        }
        Ok::<_, DomainError>(response)
    }
    .await;
    match result {
        Ok(response) => ok_json(&response),
        // These surface as internal errors.
        Err(error) => internal_server_error(&error),
    }
}

async fn _waiting(state: &AppState) -> Result<BTreeMap<String, i64>, DomainError> {
    let deferral = get_job_eligibility(&state.settings)?.current();
    if deferral.empty() {
        return Ok(BTreeMap::new());
    }
    let backlog = pipeline(state)?
        .jobs
        .backlog(ClaimOptions {
            types: None,
            deferral: Some(deferral),
        })
        .await?;
    Ok(backlog
        .deferred
        .iter()
        .map(|(reason, count)| (reason.as_str().to_string(), *count))
        .collect())
}

pub async fn sync_now(State(state): State<AppState>) -> Response {
    if state.settings.storage_backend.as_str() == "local" {
        return ok_json(&SyncNowResponse { accepted: false });
    }
    match async { get_sync_status_provider(&state.settings)?.request_sync().await }.await {
        Ok(()) => ok_json(&SyncNowResponse { accepted: true }),
        Err(error) => internal_server_error(&error),
    }
}

pub fn _bootstrap(progress: Option<&BootstrapProgress>) -> Option<SyncBootstrapResponse> {
    progress.map(|progress| SyncBootstrapResponse {
        done: progress.done,
        total: progress.total,
    })
}

pub fn _error(code: &str, details: Map<String, Value>) -> SyncErrorResponse {
    SyncErrorResponse {
        code: code.to_string(),
        message: _error_message(code).unwrap_or("Sync failed; it will retry").to_string(),
        details,
    }
}

pub fn _space_status(space_id: &str, status: &SyncStatus) -> SyncSpaceStatusResponse {
    SyncSpaceStatusResponse {
        space_id: space_id.to_string(),
        state: status.state.as_str().to_string(),
        pending_ops: status.pending_ops,
        last_pull_at: _iso(status.last_pull_at.as_ref()),
        bootstrap: _bootstrap(status.bootstrap.as_ref()),
        error: status
            .error_code
            .as_ref()
            .map(|code| _error(code, _error_details(status))),
    }
}

pub fn _status_response(status: &SyncStatus) -> SyncStatusResponse {
    let personal = _space_status(PERSONAL_SPACE_ID, status);
    SyncStatusResponse {
        state: status.state.as_str().to_string(),
        pending_ops: status.pending_ops,
        last_push_at: _iso(status.last_push_at.as_ref()),
        last_pull_at: _iso(status.last_pull_at.as_ref()),
        bootstrap: personal.bootstrap.clone(),
        waiting_until: _iso(status.waiting_until.as_ref()),
        error: personal.error.clone(),
        waiting: BTreeMap::new(),
        spaces: vec![personal],
    }
}

pub fn _error_details(status: &SyncStatus) -> Map<String, Value> {
    let mut details = Map::new();
    let (Some("clock_skew"), Some(skew_ms)) = (status.error_code.as_deref(), status.clock_skew_ms) else {
        return details;
    };
    details.insert(
        "direction".into(),
        Value::from(if skew_ms > 0 { "ahead" } else { "behind" }),
    );
    details.insert("skew_seconds".into(), Value::from(skew_ms.abs() / 1000));
    details
}

fn _iso(value: Option<&DateTime<Utc>>) -> Option<String> {
    value.map(isoformat)
}

/// A full app over a fresh data dir for router tests of this file and the other Telegram-first route modules.
#[cfg(test)]
pub(crate) mod test_app {
    use std::collections::HashMap;
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::Value;
    use tower::ServiceExt;

    use bento_infrastructure::settings::Settings;

    use crate::main_module::{CreateAppOptions, create_app};

    pub(crate) fn app(data_dir: &std::path::Path, storage_backend: &str) -> Router {
        let settings = Settings {
            data_dir: data_dir.to_string_lossy().into_owned(),
            storage_backend: storage_backend.to_string(),
            ..Settings::default()
        };
        // The API never creates the catalog, so migrate it first.
        bento_infrastructure::db::migrate::run_migrations(&settings).expect("migrations");
        let options = CreateAppOptions {
            guard_environ: Some(HashMap::new()),
            openapi: false,
            ..Default::default()
        };
        create_app(Some(Arc::new(settings)), options).expect("app")
    }

    pub(crate) async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        // Web client headers: the request guard requires it on unsafe methods.
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "127.0.0.1:8000")
            .header(crate::request_guard::CLIENT_HEADER, "web");
        let body = match body {
            Some(json) => {
                builder = builder.header("content-type", "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        let response = app
            .clone()
            .oneshot(builder.body(body).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::sync::SyncState;
    use chrono::TimeZone;
    use serde_json::json;

    fn status(state: SyncState) -> SyncStatus {
        SyncStatus::new(state)
    }

    #[test]
    fn disabled_status_shape() {
        let body = serde_json::to_value(_status_response(&status(SyncState::Disabled))).unwrap();
        assert_eq!(
            body,
            json!({
                "state": "disabled",
                "pending_ops": 0,
                "last_push_at": null,
                "last_pull_at": null,
                "bootstrap": null,
                "waiting_until": null,
                "error": null,
                "waiting": {},
                "spaces": [{
                    "space_id": "personal",
                    "state": "disabled",
                    "pending_ops": 0,
                    "last_pull_at": null,
                    "bootstrap": null,
                    "error": null,
                }],
            })
        );
    }

    #[test]
    fn bootstrap_waiting_and_known_errors() {
        let mut current = status(SyncState::Waiting);
        current.bootstrap = Some(BootstrapProgress { done: 120, total: 480 });
        current.last_push_at = Some(Utc.with_ymd_and_hms(2026, 4, 1, 10, 0, 0).unwrap());
        current.waiting_until = Some(Utc.with_ymd_and_hms(2026, 4, 1, 10, 5, 0).unwrap());
        current.error_code = Some("telegram_flood_wait".into());
        let body = serde_json::to_value(_status_response(&current)).unwrap();
        assert_eq!(body["state"], "waiting");
        assert_eq!(body["bootstrap"], json!({"done": 120, "total": 480}));
        assert_eq!(body["last_push_at"], "2026-04-01T10:00:00+00:00");
        assert_eq!(body["waiting_until"], "2026-04-01T10:05:00+00:00");
        assert_eq!(
            body["error"],
            json!({"code": "telegram_flood_wait", "message": "Telegram asked to wait before retrying", "details": {}})
        );
        assert_eq!(body["spaces"][0]["error"], body["error"]);
    }

    #[test]
    fn unknown_errors_get_the_generic_message() {
        let mut current = status(SyncState::Error);
        current.error_code = Some("something_else".into());
        assert_eq!(
            _status_response(&current).error.unwrap().message,
            "Sync failed; it will retry"
        );
    }

    #[test]
    fn clock_skew_reports_direction_and_seconds() {
        let mut current = status(SyncState::Idle);
        current.error_code = Some("clock_skew".into());
        current.clock_skew_ms = Some(754_321);
        let error = _status_response(&current).error.unwrap();
        assert!(error.message.contains("clock"));
        assert_eq!(
            Value::Object(error.details),
            json!({"direction": "ahead", "skew_seconds": 754})
        );
        current.clock_skew_ms = Some(-1_500);
        assert_eq!(
            Value::Object(_error_details(&current)),
            json!({"direction": "behind", "skew_seconds": 1})
        );
        current.error_code = Some("device_removed".into());
        assert!(_error_details(&current).is_empty());
    }

    #[tokio::test]
    async fn sync_is_disabled_for_local_storage() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::test_app::app(dir.path(), "local");
        let (status, body) = super::test_app::call(&app, "GET", "/api/sync/status", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["state"], "disabled");
        assert_eq!(body["waiting"], json!({})); // nothing is held back by device conditions off Android
        assert_eq!(body["spaces"][0]["space_id"], "personal");
        let (_, now) = super::test_app::call(&app, "POST", "/api/sync/now", None).await;
        assert_eq!(now, json!({"accepted": false}));
    }
}

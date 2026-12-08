//! `/api/desktop/readiness`: the desktop host polls it until the catalog is migrated (not in the OpenAPI schema).

use std::path::Path;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};

use bento_http::main_module::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/readiness", get(readiness))
}

pub async fn readiness(State(state): State<AppState>) -> Response {
    let database_path = state.settings_database_path.clone();
    let version = state.settings.app_version.clone();
    let migrated = tokio::task::spawn_blocking(move || database_is_migrated(&database_path))
        .await
        .unwrap_or(false);
    let (status, body) = readiness_body(migrated, &version);
    (status, Json(body)).into_response()
}

pub fn readiness_body(migrated: bool, version: &str) -> (StatusCode, Value) {
    if !migrated {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"status": "starting", "code": "database_not_migrated"}),
        );
    }
    (StatusCode::OK, json!({"status": "ready", "version": version}))
}

pub fn database_is_migrated(database_path: &Path) -> bool {
    if !database_path.is_file() {
        return false;
    }
    bento_infrastructure::db::migrate::current_revision(database_path).is_some_and(|revision| !revision.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_shapes() {
        assert_eq!(
            readiness_body(false, "1.0"),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"status": "starting", "code": "database_not_migrated"})
            )
        );
        assert_eq!(
            readiness_body(true, "1.0"),
            (StatusCode::OK, json!({"status": "ready", "version": "1.0"}))
        );
        assert!(!database_is_migrated(Path::new("/nonexistent/bento.sqlite3")));
    }
}

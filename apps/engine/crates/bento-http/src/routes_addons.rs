//! Port of `bento/interfaces/http/routes_addons.py`.
//!
//! Optional runtime addon endpoints (`/api/addons`): status, 1-click install, and remove.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use bento_adapters::runtime::addon_manager::{
    AddonError, AddonStatus, RuntimeAddonManager, RuntimeAddonManagerOptions, VALID_ADDONS,
};

use crate::main_module::AppState;
use crate::routes_common::{internal_server_error, json_response, ok_json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddonStatusResponse {
    pub id: String,
    pub installed: bool,
    pub state: String,
    pub source: String,
    pub bytes_done: i64,
    pub bytes_total: i64,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddonListResponse {
    pub items: Vec<AddonStatusResponse>,
}

impl AddonStatusResponse {
    /// `AddonStatusResponse(**status.as_dict())`.
    pub fn from_status(status: &AddonStatus) -> Self {
        let dict = Value::Object(status.as_dict());
        serde_json::from_value(dict).unwrap_or_else(|error| {
            tracing::error!("addon status does not match the response model: {error}");
            AddonStatusResponse {
                id: String::new(),
                installed: false,
                state: "error".into(),
                source: "none".into(),
                bytes_done: 0,
                bytes_total: 0,
                error: Some("invalid_status".into()),
            }
        })
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/addons", get(list_addons))
        .route("/addons/{addon_id}/install", post(install_addon))
        .route("/addons/{addon_id}", delete(remove_addon))
}

pub fn addon_manager(state: &AppState) -> Arc<RuntimeAddonManager> {
    state
        .cache
        .addon_manager
        .get_or_init(|| {
            let settings = &state.settings;
            Arc::new(RuntimeAddonManager::new(
                &PathBuf::from(&settings.data_dir),
                RuntimeAddonManagerOptions {
                    app_version: Some(settings.app_version.to_string()),
                    ..Default::default()
                },
            ))
        })
        .clone()
}

pub async fn list_addons(State(state): State<AppState>) -> Response {
    let items = addon_manager(&state)
        .list_statuses()
        .iter()
        .map(AddonStatusResponse::from_status)
        .collect();
    ok_json(&AddonListResponse { items })
}

fn addon_not_found(addon_id: &str) -> Response {
    json_response(
        StatusCode::NOT_FOUND,
        &json!({"error": {"code": "addon_not_found", "message": format!("Unknown addon: {addon_id}")}}),
    )
}

fn status_response(addon_id: &str, result: Result<AddonStatus, AddonError>) -> Response {
    match result {
        Ok(status) => ok_json(&AddonStatusResponse::from_status(&status)),
        Err(AddonError::UnknownAddon(_)) => addon_not_found(addon_id),
        Err(error) => internal_server_error(&error),
    }
}

pub async fn install_addon(Path(addon_id): Path<String>, State(state): State<AppState>) -> Response {
    if !VALID_ADDONS.contains(&addon_id.as_str()) {
        return addon_not_found(&addon_id);
    }
    status_response(&addon_id, addon_manager(&state).start_install(&addon_id, None))
}

pub async fn remove_addon(Path(addon_id): Path<String>, State(state): State<AppState>) -> Response {
    if !VALID_ADDONS.contains(&addon_id.as_str()) {
        return addon_not_found(&addon_id);
    }
    status_response(&addon_id, addon_manager(&state).remove(&addon_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unknown_addons_are_404_without_request_id() {
        let response = addon_not_found("nope");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            json!({"error": {"code": "addon_not_found", "message": "Unknown addon: nope"}})
        );
    }

    #[test]
    fn response_keeps_the_python_field_order() {
        let response = AddonStatusResponse {
            id: "ocr".into(),
            installed: false,
            state: "not_installed".into(),
            source: "none".into(),
            bytes_done: 0,
            bytes_total: 0,
            error: None,
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"id":"ocr","installed":false,"state":"not_installed","source":"none","bytes_done":0,"bytes_total":0,"error":null}"#
        );
    }
}

//! Port of `bento/interfaces/http/routes_dev.py`.
//!
//! Development-only helpers for the fake Telegram cloud. The router is always included, but every route answers a
//! plain 404 unless the fake backend is configured outside production, so it behaves as if it were not registered.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::json;

use bento_infrastructure::runtime::approve_fake_telegram_logins;
use bento_infrastructure::settings::Settings;

use crate::main_module::AppState;
use crate::routes_common::{json_response, ok_json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApproveLoginResponse {
    pub approved: i64,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/dev/fake-telegram/approve-login", post(approve_login))
}

pub fn _fake_cloud_enabled(settings: &Settings) -> bool {
    settings.storage_backend.as_str() == "fake" && settings.environment.as_str() != "production"
}

/// Approve every pending QR login, as if the phone had scanned it. The instance claims it on its next poll.
pub async fn approve_login(State(state): State<AppState>) -> Response {
    if !_fake_cloud_enabled(&state.settings) {
        return json_response(StatusCode::NOT_FOUND, &json!({"detail": "Not Found"}));
    }
    let settings = state.settings.clone();
    match tokio::task::spawn_blocking(move || approve_fake_telegram_logins(&settings)).await {
        Ok(approved) => ok_json(&ApproveLoginResponse { approved: approved as i64 }),
        Err(error) => {
            tracing::error!("fake login approval failed: {error}");
            json_response(StatusCode::INTERNAL_SERVER_ERROR, &json!({"detail": "Internal Server Error"}))
        }
    }
}

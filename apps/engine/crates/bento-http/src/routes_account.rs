//! Port of `bento/interfaces/http/routes_account.py`.
//!
//! Telegram sign-in (`/account`). Sessions, login tokens, codes, and passwords never appear in responses.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_application::account::AccountService;
use bento_domain::account::{AccountStatus, TelegramAccount};
use bento_domain::errors::DomainError;

use crate::main_module::AppState;
use crate::qr::{QrMatrix, qr_matrix};
use crate::routes_common::{ValidJson, Validate, error_body, isoformat, json_response, ok_json, request_id};

/// Public messages of the sign-in error codes.
pub fn error_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "telegram_not_available" => "This build has no Telegram application credentials",
        "telegram_login_expired" => "The login expired; start again",
        "telegram_code_invalid" => "The login code is not valid",
        "telegram_password_invalid" => "The password is not valid",
        "telegram_phone_invalid" => "The phone number is not valid",
        "telegram_flood_wait" => "Telegram asked to wait before retrying",
        "telegram_network" => "Telegram could not be reached",
        "telegram_not_authorized" => "This device is not signed in to Telegram",
        _ => return None,
    })
}

/// `_STATUS_CODES` of the Telegram-first routes (account, vault, telegram); anything else is 400.
pub fn _status_code(code: &str) -> StatusCode {
    match code {
        "telegram_not_available" | "telegram_network" | "storage_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        "telegram_flood_wait" => StatusCode::TOO_MANY_REQUESTS,
        "telegram_login_expired"
        | "telegram_not_authorized"
        | "telegram_session_too_new"
        | "vault_locked"
        | "vault_already_exists"
        | "vault_creation_in_progress"
        | "integrity_failed" => StatusCode::CONFLICT,
        "vault_not_found" | "asset_not_found" | "avatar_not_found" | "space_not_found" => StatusCode::NOT_FOUND,
        _ => StatusCode::BAD_REQUEST,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub details: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelegramAccountResponse {
    pub user_id: i64,
    pub display_name: String,
    pub username: Option<String>,
    pub phone_masked: Option<String>,
    pub premium: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountStatusResponse {
    pub step: String,
    pub account: Option<TelegramAccountResponse>,
    pub qr_url: Option<String>,
    pub qr: Option<QrMatrix>,
    pub qr_expires_at: Option<String>,
    pub password_hint: Option<String>,
    pub error: Option<ErrorBody>,
    /// `code_required`: digits of the code Telegram sent, when known (size the input from it).
    pub code_length: Option<i64>,
    /// `code_required`: `app`, `sms`, `call`, `flash_call`, `missed_call`, `email`, `fragment_sms`,
    /// `firebase_sms`, or `null`.
    pub code_delivery: Option<String>,
}

// Length limits are checked in code: schema errors (422) would echo the submitted secret back.
#[derive(Debug, Clone, Deserialize)]
pub struct PhoneRequest {
    pub phone: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CodeRequest {
    pub code: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PasswordRequest {
    pub password: String,
}

impl Validate for PhoneRequest {}
impl Validate for CodeRequest {}
impl Validate for PasswordRequest {}

impl std::fmt::Display for PasswordRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PasswordRequest(<redacted>)")
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/account", get(account_status))
        .route("/account/login/qr", post(start_qr_login))
        .route("/account/login/phone", post(start_phone_login))
        .route("/account/login/code", post(submit_code))
        .route("/account/login/password", post(submit_password))
        .route("/account/logout", post(log_out))
        .route("/account/avatar", get(avatar))
}

pub async fn account_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let service = account_service(&state);
    _respond(&headers, service.status().await)
}

pub async fn start_qr_login(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let service = account_service(&state);
    _respond(&headers, service.start_qr_login().await)
}

pub async fn start_phone_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<PhoneRequest>,
) -> Response {
    let service = account_service(&state);
    let result = match _bounded(&body.phone, 32, "phone") {
        Ok(phone) => service.start_phone_login(phone).await,
        Err(error) => Err(error),
    };
    _respond(&headers, result)
}

pub async fn submit_code(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<CodeRequest>,
) -> Response {
    let service = account_service(&state);
    let result = match _bounded(&body.code, 16, "code") {
        Ok(code) => service.submit_code(code).await,
        Err(error) => Err(error),
    };
    _respond(&headers, result)
}

pub async fn submit_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<PasswordRequest>,
) -> Response {
    let service = account_service(&state);
    let result = match _bounded(&body.password, 256, "password") {
        Ok(password) => service.submit_password(password).await,
        Err(error) => Err(error),
    };
    _respond(&headers, result)
}

pub async fn log_out(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let service = account_service(&state);
    _respond(&headers, service.log_out().await)
}

pub async fn avatar(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let jpeg = match account_service(&state).avatar_jpeg().await {
        Ok(jpeg) => jpeg,
        Err(error) => return domain_error_response(&headers, &error),
    };
    let Some(jpeg) = jpeg.filter(|bytes| !bytes.is_empty()) else {
        let error = DomainError::new("avatar_not_found", "This account has no profile photo", Map::new());
        return domain_error_response(&headers, &error);
    };
    let mut response = Response::new(Body::from(jpeg));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=300"));
    response
}

pub fn account_service(state: &AppState) -> Arc<AccountService> {
    state
        .cache
        .account_service
        .get_or_init(|| bento_infrastructure::mtproto::wiring::account_service(&state.settings))
        .clone()
}

/// The public view of a login state; `qr_token` (pairing only) is never serialized.
pub fn account_status_response(status: &AccountStatus) -> AccountStatusResponse {
    let error = status.error_code.as_ref().map(|code| {
        let mut details = Map::new();
        if let Some(retry_after) = status.retry_after_seconds {
            details.insert("retry_after_seconds".into(), Value::from(retry_after));
        }
        ErrorBody {
            code: code.clone(),
            message: error_message(code).unwrap_or("Telegram sign-in failed").to_string(),
            details,
        }
    });
    let qr_url = status.qr_url.clone().filter(|url| !url.is_empty());
    AccountStatusResponse {
        step: status.step.as_str().to_string(),
        account: _account_response(status.account.as_ref()),
        qr: qr_url.as_deref().map(|url| qr_matrix(url, true)),
        qr_url: status.qr_url.clone(),
        qr_expires_at: status.qr_expires_at.as_ref().map(isoformat),
        password_hint: status.password_hint.clone(),
        error,
        code_length: status.code_length,
        code_delivery: status.code_delivery.clone(),
    }
}

/// The API error model for the Telegram-first routes (account, vault, telegram).
pub fn domain_error_response(headers: &HeaderMap, error: &DomainError) -> Response {
    let body = error_body(&error.code, &error.message, &error.details, &request_id(headers));
    let mut response = json_response(_status_code(&error.code), &body);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if error.code == "telegram_flood_wait"
        && let Some(retry_after) = error.details.get("retry_after_seconds").and_then(Value::as_i64)
        && let Ok(value) = HeaderValue::from_str(&retry_after.to_string())
    {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

fn _respond(headers: &HeaderMap, result: Result<AccountStatus, DomainError>) -> Response {
    match result {
        Ok(status) => ok_json(&account_status_response(&status)),
        Err(error) => domain_error_response(headers, &error),
    }
}

pub fn _bounded<'a>(value: &'a str, limit: usize, field: &str) -> Result<&'a str, DomainError> {
    if value.trim().is_empty() || value.chars().count() > limit {
        let mut details = Map::new();
        details.insert("field".into(), Value::from(field));
        return Err(DomainError::validation_failed("Invalid value", details));
    }
    Ok(value)
}

pub fn _account_response(account: Option<&TelegramAccount>) -> Option<TelegramAccountResponse> {
    let account = account?;
    Some(TelegramAccountResponse {
        user_id: account.user_id,
        display_name: account.display_name.clone(),
        username: account.username.clone(),
        phone_masked: account.phone_masked.clone(),
        premium: account.premium,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes_of_the_telegram_first_routes() {
        assert_eq!(_status_code("telegram_flood_wait"), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(_status_code("telegram_not_available"), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(_status_code("vault_locked"), StatusCode::CONFLICT);
        assert_eq!(_status_code("avatar_not_found"), StatusCode::NOT_FOUND);
        assert_eq!(_status_code("telegram_code_invalid"), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn bounded_rejects_blank_and_long_values_without_echoing_them() {
        assert_eq!(_bounded("+5730012345", 32, "phone").unwrap(), "+5730012345");
        for value in ["   ", &"9".repeat(17)] {
            let error = _bounded(value, 16, "code").unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.message, "Invalid value");
            assert_eq!(
                Value::Object(error.details.clone()),
                serde_json::json!({"field": "code"})
            );
        }
    }

    #[tokio::test]
    async fn flood_wait_errors_carry_retry_after() {
        let mut details = Map::new();
        details.insert("retry_after_seconds".into(), Value::from(42));
        let error = DomainError::new("telegram_flood_wait", "Telegram asked to wait before retrying", details);
        let response = domain_error_response(&HeaderMap::new(), &error);
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()["retry-after"], "42");
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["details"]["retry_after_seconds"], 42);
    }

    #[test]
    fn known_codes_have_public_messages() {
        assert_eq!(error_message("telegram_network"), Some("Telegram could not be reached"));
        assert_eq!(error_message("other"), None);
    }
}

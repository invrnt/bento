//! Device routes (`docs/api/telegram-first-endpoints.md` § Devices).
//!
//! `DELETE /devices/{id}` is the only response that carries a secret: the freshly generated recovery code of the
//! rotated vault (and its kit QR), returned exactly once. `GET /devices/{id}/removal-preview` lists who would
//! receive the new keys, and the optional `exclude_device_ids` body of the removal leaves unknown devices out of
//! them (they are removed as well).
//!
//! The removal runs on its own task, so a client that gives up waiting (or leaves the screen) never cuts a key
//! rotation in half; `GET /devices/removal` reports its current step meanwhile (never the recovery code).

use axum::Router;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, patch, post};
use serde::{Deserialize, Serialize};

use bento_domain::devices::{Device, DeviceRemovalProgress, DeviceRemovalStep};
use bento_domain::errors::DomainError;

use crate::main_module::AppState;
use crate::qr::{QrMatrix, recovery_qr_matrix};
use crate::routes_common::{
    OptionalValidJson, QueryParams, ValidJson, Validate, ValidationIssue, check_list_len, check_str_len, isoformat,
    ok_json, request_validation_response,
};
use crate::routes_pairing::{domain_error_response, get_device_service};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceResponse {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub added_at: String,
    pub last_seen_at: Option<String>,
    pub current: bool,
    pub removed_at: Option<String>,
    /// Device whose sync data first introduced this one here; null when it was added on this device.
    pub introduced_by: Option<String>,
    pub first_seen_at: Option<String>,
    pub needs_review: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DevicesResponse {
    pub items: Vec<DeviceResponse>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceRenameRequest {
    pub name: String,
}

impl Validate for DeviceRenameRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_str_len(issues, "name", &self.name, Some(1), Some(256));
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeviceRemovalRequest {
    #[serde(default)]
    pub exclude_device_ids: Vec<String>,
}

impl Validate for DeviceRemovalRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_list_len(
            issues,
            "exclude_device_ids",
            self.exclude_device_ids.len(),
            None,
            Some(256),
            || serde_json::json!(self.exclude_device_ids),
        );
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceRemovalPreviewResponse {
    pub recipients: Vec<DeviceResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceRemovalResponse {
    pub device: DeviceResponse,
    pub telegram_session_closed: bool,
    pub recovery_code: String,
    pub recovery_qr: QrMatrix,
    /// The removed device and every excluded one.
    pub removed_device_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceRemovalProgressResponse {
    pub device_id: String,
    /// `running`, `done` or `failed`.
    pub state: String,
    /// The step running now (or where it stopped): `keys`, `grants` or `recovery_kit`.
    pub step: String,
    /// Every step, in order.
    pub steps: Vec<String>,
    pub started_at: String,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceRemovalStatusResponse {
    /// The last removal of this engine process; null when none ran.
    pub removal: Option<DeviceRemovalProgressResponse>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/devices", get(list_devices))
        .route("/devices/removal", get(device_removal_status))
        .route("/devices/{device_id}", patch(rename_device).delete(remove_device))
        .route("/devices/{device_id}/removal-preview", get(preview_device_removal))
        .route("/devices/{device_id}/acknowledge", post(acknowledge_device))
}

pub async fn list_devices(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let include_removed = match query.boolean("include_removed", false) {
        Ok(value) => value,
        Err(issue) => return request_validation_response(&[issue]),
    };
    match async { get_device_service(&state)?.list(include_removed).await }.await {
        Ok(devices) => ok_json(&DevicesResponse {
            items: devices.iter().map(device_response).collect(),
        }),
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub async fn rename_device(
    Path(device_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<DeviceRenameRequest>,
) -> Response {
    match async { get_device_service(&state)?.rename(&device_id, &body.name).await }.await {
        Ok(device) => ok_json(&device_response(&device)),
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub async fn preview_device_removal(
    Path(device_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    match async { get_device_service(&state)?.removal_preview(&device_id).await }.await {
        Ok(recipients) => ok_json(&DeviceRemovalPreviewResponse {
            recipients: recipients.iter().map(device_response).collect(),
        }),
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub async fn acknowledge_device(
    Path(device_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    match async { get_device_service(&state)?.acknowledge(&device_id).await }.await {
        Ok(device) => ok_json(&device_response(&device)),
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub async fn remove_device(
    Path(device_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    OptionalValidJson(body): OptionalValidJson<DeviceRemovalRequest>,
) -> Response {
    let exclude = body.map(|body| body.exclude_device_ids).unwrap_or_default();
    let outcome = async {
        let service = get_device_service(&state)?;
        tokio::spawn(async move { service.remove(&device_id, &exclude).await })
            .await
            .map_err(|error| DomainError::simple("internal_error", format!("device removal task: {error}")))?
    }
    .await;
    match outcome {
        Ok(removal) => {
            let mut removed_device_ids = vec![removal.device.id.clone()];
            removed_device_ids.extend(removal.excluded.iter().map(|device| device.id.clone()));
            ok_json(&DeviceRemovalResponse {
                device: device_response(&removal.device),
                telegram_session_closed: removal.telegram_session_closed,
                recovery_qr: recovery_qr_matrix(&removal.recovery_code),
                recovery_code: removal.recovery_code.clone(),
                removed_device_ids,
            })
        }
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub async fn device_removal_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match get_device_service(&state) {
        Ok(service) => ok_json(&DeviceRemovalStatusResponse {
            removal: service.removal_progress().as_ref().map(removal_progress_response),
        }),
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub fn removal_progress_response(progress: &DeviceRemovalProgress) -> DeviceRemovalProgressResponse {
    DeviceRemovalProgressResponse {
        device_id: progress.device_id.clone(),
        state: progress.state.as_str().to_string(),
        step: progress.step.as_str().to_string(),
        steps: DeviceRemovalStep::ALL
            .iter()
            .map(|step| step.as_str().to_string())
            .collect(),
        started_at: isoformat(&progress.started_at),
        error_code: progress.error_code.clone(),
    }
}

pub fn device_response(device: &Device) -> DeviceResponse {
    DeviceResponse {
        id: device.id.clone(),
        name: device.name.clone(),
        platform: device.platform.as_str().to_string(),
        added_at: isoformat(&device.added_at),
        last_seen_at: device.last_seen_at.as_ref().map(isoformat),
        current: device.current,
        removed_at: device.removed_at.as_ref().map(isoformat),
        introduced_by: device.introduced_by.clone(),
        first_seen_at: device.first_seen_at.as_ref().map(isoformat),
        needs_review: device.needs_review(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_requires_one_to_256_characters() {
        let mut issues = Vec::new();
        DeviceRenameRequest { name: String::new() }.validate(&mut issues);
        assert_eq!(issues[0].type_, "string_too_short");
        issues.clear();
        DeviceRenameRequest { name: "x".repeat(257) }.validate(&mut issues);
        assert_eq!(issues[0].type_, "string_too_long");
        issues.clear();
        DeviceRenameRequest {
            name: "Portátil".into(),
        }
        .validate(&mut issues);
        assert!(issues.is_empty());
    }

    #[test]
    fn removal_excludes_at_most_256_devices() {
        let mut issues = Vec::new();
        DeviceRemovalRequest {
            exclude_device_ids: vec!["d".into(); 257],
        }
        .validate(&mut issues);
        assert_eq!(issues[0].type_, "too_long");
    }
}

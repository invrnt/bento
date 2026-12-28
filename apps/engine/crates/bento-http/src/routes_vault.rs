//! Vault and recovery kit (`/vault`). A recovery code is returned once, only in the response that created it.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use bento_application::vault::VaultService;
use bento_domain::errors::DomainError;
use bento_domain::vault::VaultStatus;

use crate::main_module::AppState;
use crate::qr::{QrMatrix, recovery_qr_matrix};
use crate::routes_account::domain_error_response;
use crate::routes_common::{ValidJson, Validate, isoformat, ok_json};

/// `AppCache` key of a test/embedder override of the vault service.
pub const VAULT_SERVICE_CACHE_KEY: &str = "routes_vault.vault_service";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VaultUsageResponse {
    pub files: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VaultCreationStepResponse {
    /// `files`, `sync`, `inbox` (the three compartments), `header`, `device`.
    pub step: String,
    /// `pending`, `running`, `done`, `failed`.
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VaultCreationResponse {
    /// `running`, `done`, `failed`.
    pub state: String,
    pub steps: Vec<VaultCreationStepResponse>,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VaultStatusResponse {
    pub state: String,
    pub vault_id: Option<String>,
    pub created_at: Option<String>,
    pub recovery_kit_saved: bool,
    pub devices_count: i64,
    pub usage: VaultUsageResponse,
    pub other_vaults: i64,
    pub recovery_kit_stale: bool,
    pub reason: Option<String>,
    /// The last `POST /vault` of this process; poll `GET /vault` while it runs (state stays `no_vault`).
    pub creation: Option<VaultCreationResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CreatedVaultResponse {
    pub vault: VaultStatusResponse,
    pub recovery_code: String,
    pub recovery_qr: QrMatrix,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecoveryCodeResponse {
    pub recovery_code: String,
    pub recovery_qr: QrMatrix,
}

/// Checked in code (`_bounded`): schema errors (422) would echo the code back.
#[derive(Clone, Deserialize)]
pub struct RecoveryCodeRequest {
    pub recovery_code: String,
}

impl Validate for RecoveryCodeRequest {}

impl std::fmt::Debug for RecoveryCodeRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("RecoveryCodeRequest").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct LastGroupRequest {
    pub last_group: String,
}

impl Validate for LastGroupRequest {}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VerifyResponse {
    pub valid: bool,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/vault", get(vault_status).post(create_vault))
        .route("/vault/unlock", post(unlock_vault))
        .route("/vault/recovery-code", post(rotate_recovery_code))
        .route("/vault/recovery-code/confirm", post(confirm_recovery_kit))
        .route("/vault/recovery-code/verify", post(verify_recovery_code))
}

pub async fn vault_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = vault_service(&state).status().await;
    _respond(&headers, result.map(|status| vault_status_response(&status)))
}

pub async fn create_vault(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        let created = vault_service(&state).create().await?;
        Ok::<_, DomainError>(CreatedVaultResponse {
            vault: vault_status_response(&created.status),
            recovery_qr: recovery_qr_matrix(&created.recovery_code),
            recovery_code: created.recovery_code.clone(),
        })
    }
    .await;
    _no_store(_respond(&headers, result))
}

pub async fn unlock_vault(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<RecoveryCodeRequest>,
) -> Response {
    let result = async { vault_service(&state).unlock(_bounded(&body.recovery_code, 128)?).await }.await;
    _respond(&headers, result.map(|status| vault_status_response(&status)))
}

pub async fn rotate_recovery_code(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        // A new kit also rotates the vault keys (#153), as removing a device does. Without Telegram there are no
        // other devices nor shared spaces to update, so a new code over the same keys is all there is to do.
        let code = match crate::routes_pairing::get_device_service(&state) {
            Ok(devices) => devices.rotate_for_new_kit().await?,
            Err(error) if error.code == bento_domain::errors::TELEGRAM_NOT_CONFIGURED => {
                vault_service(&state).rotate_recovery_code().await?
            }
            Err(error) => return Err(error),
        };
        Ok::<_, DomainError>(RecoveryCodeResponse {
            recovery_qr: recovery_qr_matrix(&code),
            recovery_code: code,
        })
    }
    .await;
    _no_store(_respond(&headers, result))
}

pub async fn confirm_recovery_kit(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<LastGroupRequest>,
) -> Response {
    let result = async {
        vault_service(&state)
            .confirm_recovery_kit(_bounded(&body.last_group, 128)?)
            .await
    }
    .await;
    _respond(&headers, result.map(|status| vault_status_response(&status)))
}

pub async fn verify_recovery_code(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<RecoveryCodeRequest>,
) -> Response {
    let result = async {
        vault_service(&state)
            .verify_recovery_code(_bounded(&body.recovery_code, 128)?)
            .await
    }
    .await;
    _respond(&headers, result.map(|valid| VerifyResponse { valid }))
}

/// The process vault session (the same instance the worker and the other routes use), unless a test or an
/// embedder installed one under [`VAULT_SERVICE_CACHE_KEY`].
pub fn vault_service(state: &AppState) -> Arc<VaultService> {
    state
        .cache
        .get::<VaultService>(VAULT_SERVICE_CACHE_KEY)
        .unwrap_or_else(|| state.services.vault_session.clone())
}

pub fn vault_status_response(status: &VaultStatus) -> VaultStatusResponse {
    VaultStatusResponse {
        state: status.state.as_str().to_string(),
        vault_id: status.vault_id.clone(),
        created_at: status.created_at.as_ref().map(isoformat),
        recovery_kit_saved: status.recovery_kit_saved,
        devices_count: status.devices_count,
        usage: VaultUsageResponse {
            files: status.usage.files,
            bytes: status.usage.bytes,
        },
        other_vaults: status.other_vaults,
        recovery_kit_stale: status.recovery_kit_stale,
        reason: status.reason.clone(),
        creation: status.creation.as_ref().map(|creation| VaultCreationResponse {
            state: creation.state.as_str().to_string(),
            steps: creation
                .steps
                .iter()
                .map(|(step, state)| VaultCreationStepResponse {
                    step: step.as_str().to_string(),
                    state: state.as_str().to_string(),
                })
                .collect(),
            error_code: creation.error_code.clone(),
        }),
    }
}

fn _respond<T: Serialize>(headers: &HeaderMap, result: Result<T, DomainError>) -> Response {
    match result {
        Ok(value) => ok_json(&value),
        Err(error) => domain_error_response(headers, &error),
    }
}

/// Responses that may carry a recovery code are never cached.
fn _no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Blank or over-long recovery input is rejected without echoing it back.
pub fn _bounded(value: &str, limit: usize) -> Result<&str, DomainError> {
    if value.trim().is_empty() || value.chars().count() > limit {
        return Err(DomainError::validation_failed("Invalid recovery code", None));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::vault::{VaultCreationProgress, VaultCreationState, VaultCreationStep, VaultState, VaultUsage};
    use chrono::{TimeZone, Utc};
    use serde_json::{Value, json};

    fn status() -> VaultStatus {
        VaultStatus {
            state: VaultState::Ready,
            vault_id: Some("vlt_1".into()),
            created_at: Some(Utc.with_ymd_and_hms(2026, 4, 1, 10, 0, 0).unwrap()),
            recovery_kit_saved: false,
            devices_count: 1,
            usage: VaultUsage { files: 3, bytes: 1024 },
            other_vaults: 0,
            recovery_kit_stale: false,
            reason: None,
            creation: None,
        }
    }

    #[test]
    fn status_response_shape() {
        assert_eq!(
            serde_json::to_value(vault_status_response(&status())).unwrap(),
            json!({
                "state": "ready",
                "vault_id": "vlt_1",
                "created_at": "2026-04-01T10:00:00+00:00",
                "recovery_kit_saved": false,
                "devices_count": 1,
                "usage": {"files": 3, "bytes": 1024},
                "other_vaults": 0,
                "recovery_kit_stale": false,
                "reason": null,
                "creation": null,
            })
        );
    }

    #[test]
    fn creation_progress_lists_every_step() {
        let mut current = status();
        current.creation =
            Some(VaultCreationProgress::started().mark(VaultCreationStep::ALL[0], VaultCreationState::Done));
        let body = serde_json::to_value(vault_status_response(&current)).unwrap();
        assert_eq!(body["creation"]["state"], "running");
        assert_eq!(body["creation"]["error_code"], Value::Null);
        let steps = body["creation"]["steps"].as_array().unwrap();
        assert_eq!(steps.len(), VaultCreationStep::ALL.len());
        assert_eq!(steps[0]["state"], "done");
        assert_eq!(steps[1]["state"], "pending");
    }

    #[test]
    fn bounded_rejects_blank_and_long_codes_without_echoing_them() {
        assert_eq!(_bounded("ABCD-EFGH", 128).unwrap(), "ABCD-EFGH");
        for value in ["   ".to_string(), "x".repeat(129)] {
            let error = _bounded(&value, 128).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.message, "Invalid recovery code");
            assert!(error.details.is_empty());
        }
    }

    #[tokio::test]
    async fn vault_errors_use_the_telegram_first_status_codes() {
        let response = _respond::<VerifyResponse>(
            &HeaderMap::new(),
            Err(DomainError::simple("vault_already_exists", "A vault already exists")),
        );
        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let response = _no_store(_respond(&HeaderMap::new(), Ok(VerifyResponse { valid: true })));
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
}

//! Google Takeout (Google Photos) import routes (`docs/api/takeout-import-contract.md`). The rules live in
//! `bento_application::takeout_import`; these handlers only map requests and answers.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use bento_application::takeout_import::{TakeoutImportView, TakeoutPreviewResult};
use bento_domain::errors::{DomainError, VALIDATION_FAILED};
use bento_domain::takeout::TakeoutAlbumCount;
use bento_domain::takeout_import::{CONFLICT, NOT_FOUND, TAKEOUT_MAX_PATHS, TakeoutItemError};

use crate::main_module::AppState;
use crate::routes_common::{
    ValidJson, Validate, ValidationIssue, check_list_len, check_str_len, error_json, json_response, ok_json,
    pydantic_datetime,
};
use crate::routes_content::{error_response, pipeline};

#[derive(Debug, Clone, Deserialize)]
pub struct TakeoutPathsRequest {
    pub paths: Vec<String>,
}

impl Validate for TakeoutPathsRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_list_len(
            issues,
            "paths",
            self.paths.len(),
            Some(1),
            Some(TAKEOUT_MAX_PATHS),
            || Value::from(self.paths.clone()),
        );
        for path in &self.paths {
            check_str_len(issues, "paths", path, Some(1), Some(4096));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TakeoutPreviewSourceResponse {
    pub path: String,
    pub kind: String,
    pub entries: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TakeoutPreviewResponse {
    pub sources: Vec<TakeoutPreviewSourceResponse>,
    pub photos: u64,
    pub videos: u64,
    pub total_bytes: u64,
    pub albums: Vec<TakeoutAlbumCount>,
    pub favorites: u64,
    pub with_location: u64,
    pub without_sidecar: u64,
    pub edited_copies: u64,
    pub skipped_trash: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TakeoutImportSourceResponse {
    pub path: String,
    pub kind: String,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TakeoutImportResponse {
    pub id: String,
    pub status: String,
    pub sources: Vec<TakeoutImportSourceResponse>,
    pub total: u64,
    pub imported: u64,
    pub duplicates: u64,
    pub failed: u64,
    pub skipped: u64,
    pub albums: u64,
    pub current: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
    /// Why the engine stopped it: `paused` (`storage_full`, `storage_unavailable`) or `failed` planning
    /// (`not_a_takeout`, `unreadable_zip`, ...). Null otherwise.
    pub reason: Option<String>,
    pub errors: Vec<TakeoutItemError>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TakeoutImportsResponse {
    pub imports: Vec<TakeoutImportResponse>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/imports/takeout/preview", post(preview_takeout))
        .route("/imports/takeout", get(list_takeout_imports).post(start_takeout_import))
        .route("/imports/takeout/{import_id}", get(get_takeout_import))
        .route("/imports/takeout/{import_id}/pause", post(pause_takeout_import))
        .route("/imports/takeout/{import_id}/resume", post(resume_takeout_import))
        .route(
            "/imports/takeout/{import_id}/retry-failed",
            post(retry_failed_takeout_import),
        )
        .route("/imports/takeout/{import_id}/cancel", post(cancel_takeout_import))
}

/// The contract's statuses: `422` for source problems (`details.reason`), `409 conflict`, `404 not_found`; the rest
/// follows the shared content error model.
fn error(headers: &HeaderMap, error: &DomainError) -> Response {
    let status = match error.code.as_str() {
        VALIDATION_FAILED => StatusCode::UNPROCESSABLE_ENTITY,
        CONFLICT => StatusCode::CONFLICT,
        NOT_FOUND => StatusCode::NOT_FOUND,
        _ => return error_response(headers, error),
    };
    error_json(status, headers, error)
}

fn reply<T: Serialize>(headers: &HeaderMap, status: StatusCode, result: Result<T, DomainError>) -> Response {
    match result {
        Ok(value) if status == StatusCode::OK => ok_json(&value),
        Ok(value) => json_response(status, &value),
        Err(failure) => error(headers, &failure),
    }
}

fn preview_response(result: TakeoutPreviewResult) -> TakeoutPreviewResponse {
    let preview = result.preview;
    TakeoutPreviewResponse {
        sources: result
            .sources
            .into_iter()
            .map(|source| TakeoutPreviewSourceResponse {
                path: source.path,
                kind: source.kind,
                entries: source.entries,
            })
            .collect(),
        photos: preview.photos,
        videos: preview.videos,
        total_bytes: preview.total_bytes,
        albums: preview.albums,
        favorites: preview.favorites,
        with_location: preview.with_location,
        without_sidecar: preview.without_sidecar,
        edited_copies: preview.edited_copies,
        skipped_trash: preview.skipped_trash,
    }
}

pub fn import_response(view: TakeoutImportView) -> TakeoutImportResponse {
    let import = view.import;
    TakeoutImportResponse {
        sources: import
            .sources
            .iter()
            .enumerate()
            .map(|(index, source)| TakeoutImportSourceResponse {
                path: source.path.clone(),
                kind: source.kind.clone(),
                available: view.available.get(index).copied().unwrap_or(false),
            })
            .collect(),
        id: import.id,
        status: import.status.as_str().to_string(),
        total: import.total,
        imported: import.counters.imported,
        duplicates: import.counters.duplicates,
        failed: import.counters.failed,
        skipped: import.counters.skipped,
        albums: import.albums.len() as u64,
        current: import.current,
        created_at: pydantic_datetime(&import.created_at),
        updated_at: pydantic_datetime(&import.updated_at),
        finished_at: import.finished_at.as_ref().map(pydantic_datetime),
        reason: import.reason,
        errors: view.errors,
    }
}

pub async fn preview_takeout(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<TakeoutPathsRequest>,
) -> Response {
    let result = async { pipeline(&state)?.takeout.preview(&body.paths).await }.await;
    reply(&headers, StatusCode::OK, result.map(preview_response))
}

pub async fn start_takeout_import(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<TakeoutPathsRequest>,
) -> Response {
    let result = async { pipeline(&state)?.takeout.start(&body.paths).await }.await;
    reply(&headers, StatusCode::ACCEPTED, result.map(import_response))
}

pub async fn list_takeout_imports(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { pipeline(&state)?.takeout.list().await }.await;
    reply(
        &headers,
        StatusCode::OK,
        result.map(|views| TakeoutImportsResponse {
            imports: views.into_iter().map(import_response).collect(),
        }),
    )
}

pub async fn get_takeout_import(
    Path(import_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async { pipeline(&state)?.takeout.get(&import_id).await }.await;
    reply(&headers, StatusCode::OK, result.map(import_response))
}

pub async fn pause_takeout_import(
    Path(import_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async { pipeline(&state)?.takeout.pause(&import_id).await }.await;
    reply(&headers, StatusCode::OK, result.map(import_response))
}

pub async fn resume_takeout_import(
    Path(import_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async { pipeline(&state)?.takeout.resume(&import_id).await }.await;
    reply(&headers, StatusCode::OK, result.map(import_response))
}

pub async fn retry_failed_takeout_import(
    Path(import_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async { pipeline(&state)?.takeout.retry_failed(&import_id).await }.await;
    reply(&headers, StatusCode::OK, result.map(import_response))
}

pub async fn cancel_takeout_import(
    Path(import_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async { pipeline(&state)?.takeout.cancel(&import_id).await }.await;
    reply(&headers, StatusCode::OK, result.map(import_response))
}

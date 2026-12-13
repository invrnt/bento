//! Android-only HTTP surface: imports of content handed over as file descriptors (`api/android-endpoints.md` §4).

use std::io::Read;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use futures::FutureExt;
use futures::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use bento_adapters::backup::media::LocalMediaStaging;
use bento_adapters::db::clock::SystemClock;
use bento_adapters::repositories::content_imports::SQLiteContentImportStore;
use bento_application::content_imports::{ContentImportItem, ContentImportService};
use bento_application::photos::AddAlbumAssetCommand;
use bento_domain::errors::DomainError;
use bento_domain::imports::ContentImport;
use bento_domain::spaces::resolve_space;
use bento_infrastructure::services;

use crate::main_module::AppState;
use crate::routes_common::{
    _check_parent_space, _product_dependencies, ValidJson, Validate, ValidationIssue, check_int_range, check_list_len,
    check_opt_str_len, json_response,
};
use crate::routes_content::{error_response, pipeline};

#[derive(Debug, Clone, Deserialize)]
pub struct ImportItemRequest {
    pub fd_handle: i64,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<i64>,
    /// MediaStore `DATE_TAKEN` (epoch ms) of a gallery item: the capture time when the file carries no EXIF date.
    #[serde(default)]
    pub date_taken_ms: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImportRequest {
    pub items: Vec<ImportItemRequest>,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub album_id: Option<String>,
    /// Defaults to the space of `folder_id`/`album_id` (else `personal`); a different one is `space_mismatch`.
    #[serde(default)]
    pub space_id: Option<String>,
}

impl Validate for ImportRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_list_len(issues, "items", self.items.len(), Some(1), Some(500), || Value::Null);
        for (index, item) in self.items.iter().enumerate() {
            let mut item_issues = Vec::new();
            check_int_range(&mut item_issues, "fd_handle", item.fd_handle, Some(0), None);
            check_opt_str_len(
                &mut item_issues,
                "display_name",
                item.display_name.as_deref(),
                None,
                Some(1024),
            );
            check_opt_str_len(
                &mut item_issues,
                "mime_type",
                item.mime_type.as_deref(),
                None,
                Some(255),
            );
            if let Some(size) = item.size_bytes {
                check_int_range(&mut item_issues, "size_bytes", size, Some(0), None);
            }
            if let Some(taken) = item.date_taken_ms {
                check_int_range(&mut item_issues, "date_taken_ms", taken, Some(0), None);
            }
            for mut issue in item_issues {
                // ["body", field] → ["body", "items", index, field]
                let field = issue.loc.pop().unwrap_or(Value::Null);
                issue.loc = vec![Value::from("body"), Value::from("items"), Value::from(index), field];
                issues.push(issue);
            }
        }
        check_opt_str_len(issues, "folder_id", self.folder_id.as_deref(), None, Some(64));
        check_opt_str_len(issues, "album_id", self.album_id.as_deref(), None, Some(64));
        check_opt_str_len(issues, "space_id", self.space_id.as_deref(), None, Some(64));
    }
}

/// `ImportNotFoundError`.
pub fn import_not_found(import_id: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("import_id".into(), Value::from(import_id));
    DomainError::new("import_not_found", "Import not found", details)
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/android/imports", post(start_import))
        .route("/android/imports/{import_id}", get(get_import))
        .route("/android/imports/{import_id}/dismiss", post(dismiss_import))
}

pub async fn start_import(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<ImportRequest>,
) -> Response {
    let result = async {
        let space_id = resolve_space(body.space_id.as_deref(), false)?;
        if body.space_id.is_some() && (body.folder_id.is_some() || body.album_id.is_some()) {
            _check_parent_space(
                &_product_dependencies(&state),
                &space_id,
                body.folder_id.as_deref(),
                body.album_id.as_deref(),
            )
            .await?;
        }
        let items: Vec<ContentImportItem> = body
            .items
            .iter()
            .map(|item| ContentImportItem {
                fd_handle: item.fd_handle,
                display_name: item.display_name.clone(),
                mime_type: item.mime_type.clone(),
                size_bytes: item.size_bytes,
                date_taken_ms: item.date_taken_ms,
            })
            .collect();
        _service(&state)?
            .start(items, body.folder_id.clone(), body.album_id.clone())
            .await
    }
    .await;
    match result {
        Ok(job) => json_response(StatusCode::ACCEPTED, &_import(&job)),
        Err(error) => error_response(&headers, &error),
    }
}

pub async fn get_import(Path(import_id): Path<String>, State(state): State<AppState>, headers: HeaderMap) -> Response {
    match async { _service(&state)?.get(&import_id).await }.await {
        Ok(Some(job)) => json_response(StatusCode::OK, &_import(&job)),
        Ok(None) => error_response(&headers, &import_not_found(&import_id)),
        Err(error) => error_response(&headers, &error),
    }
}

/// Hides the `import_failed` Activity item of a finished import (404 while unknown or still running).
pub async fn dismiss_import(
    Path(import_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    match async { _service(&state)?.dismiss(&import_id).await }.await {
        Ok(true) => {
            let mut response = Response::new(axum::body::Body::empty());
            *response.status_mut() = StatusCode::NO_CONTENT;
            response
        }
        Ok(false) => error_response(&headers, &import_not_found(&import_id)),
        Err(error) => error_response(&headers, &error),
    }
}

/// `items[].error`: `import_interrupted` (the app restarted mid-import: share the file again),
/// `content_unreadable`, `album_unavailable`, or an upload error code.
pub fn _import(job: &ContentImport) -> Value {
    json!({
        "import_id": job.id,
        "done": job.done,
        "counts": job.counts(),
        "items": job.items.iter().map(|item| json!({
            "client_index": item.client_index,
            "asset_id": item.asset_id,
            "status": item.status,
            "error": item.error,
        })).collect::<Vec<_>>(),
    })
}

pub fn _service(state: &AppState) -> Result<Arc<ContentImportService>, DomainError> {
    if let Some(service) = state.cache.content_imports.get() {
        return Ok(service.clone());
    }
    let service = Arc::new(build_service(state)?);
    Ok(state.cache.content_imports.get_or_init(|| service).clone())
}

fn build_service(state: &AppState) -> Result<ContentImportService, DomainError> {
    let settings = &state.settings;
    let components = pipeline(state)?;
    let album_state = state.clone();
    let add_to_album: Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<(), DomainError>> + Send + Sync> =
        Arc::new(move |album_id: String, asset_id: String| {
            let state = album_state.clone();
            async move {
                _product_dependencies(&state)
                    .photos
                    .add_asset_to_album(&AddAlbumAssetCommand { album_id, asset_id })
                    .await
                    .map(|_| ())
            }
            .boxed()
        });
    let staging = LocalMediaStaging::new(components.data_dir.join("uploads").join("imports"));
    Ok(ContentImportService::new(
        services::get_content_imports(settings),
        components.ingestion.clone(),
        Arc::new(move |stream: &mut dyn Read, filename: &str| staging.stage(stream, filename)),
        services::get_notifier(settings),
        Arc::new(SQLiteContentImportStore::new(components.session_factory.clone())),
        Arc::new(SystemClock::default()),
        Some(add_to_album),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(items: usize) -> ImportRequest {
        ImportRequest {
            items: (0..items)
                .map(|index| ImportItemRequest {
                    fd_handle: index as i64,
                    display_name: None,
                    mime_type: None,
                    size_bytes: None,
                    date_taken_ms: None,
                })
                .collect(),
            folder_id: None,
            album_id: None,
            space_id: None,
        }
    }

    #[test]
    fn imports_need_between_1_and_500_items() {
        let mut issues = Vec::new();
        request(0).validate(&mut issues);
        assert_eq!(issues[0].type_, "too_short");
        issues.clear();
        request(501).validate(&mut issues);
        assert_eq!(issues[0].type_, "too_long");
        issues.clear();
        request(2).validate(&mut issues);
        assert!(issues.is_empty());
    }

    #[test]
    fn item_issues_point_at_the_item() {
        let mut body = request(1);
        body.items[0].fd_handle = -1;
        let mut issues = Vec::new();
        body.validate(&mut issues);
        assert_eq!(issues[0].type_, "greater_than_equal");
        assert_eq!(
            issues[0].loc,
            vec![json!("body"), json!("items"), json!(0), json!("fd_handle")]
        );
    }

    #[test]
    fn unknown_imports_are_404() {
        let error = import_not_found("imp_x");
        assert_eq!(crate::routes_content::_status_code(&error), StatusCode::NOT_FOUND);
        assert_eq!(error.details["import_id"], "imp_x");
    }
}

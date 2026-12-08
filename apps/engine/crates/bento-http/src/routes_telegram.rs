//! Port of `bento/interfaces/http/routes_telegram.py`.
//!
//! Telegram sharing and import (`/telegram/*`, `/assets/{id}/share/telegram`).

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use bento_application::sharing::{ContentResolver, SharingService};
use bento_application::telegram_import::{ChatsResolver, TelegramImportService};
use bento_domain::spaces::resolve_space;
use bento_infrastructure::mtproto::wiring;
use bento_ports::content::AssetContentPort;
use bento_ports::jobs::JobQueuePort;
use bento_ports::repositories::AssetRepositoryPort;
use bento_ports::telegram::TelegramChatsPort;

use crate::main_module::AppState;
use crate::routes_account::domain_error_response;
use crate::routes_common::{
    QueryParams, ValidJson, Validate, ValidationIssue, check_list_len, check_opt_str_len, isoformat, ok_json,
    request_validation_response,
};

/// `AppCache` key of the route dependencies (tests install their own under it, as Python tests set
/// `app.state.telegram_route_dependencies`).
pub const TELEGRAM_ROUTE_DEPENDENCIES_KEY: &str = "routes_telegram.dependencies";

#[derive(Clone)]
pub struct TelegramRouteDependencies {
    pub sharing: Arc<SharingService>,
    pub imports: Arc<TelegramImportService>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TelegramChatResponse {
    pub id: i64,
    pub title: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TelegramChatsResponse {
    pub items: Vec<TelegramChatResponse>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ShareRequest {
    pub chat_id: i64,
    #[serde(default)]
    pub caption: Option<String>,
}

impl Validate for ShareRequest {}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShareResponse {
    pub sent: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TelegramMediaResponse {
    pub message_id: i64,
    pub kind: String,
    pub filename: String,
    pub size_bytes: Option<i64>,
    pub date: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TelegramMediaPageResponse {
    pub items: Vec<TelegramMediaResponse>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImportRequest {
    pub chat_id: i64,
    #[serde(default)]
    pub message_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub space_id: Option<String>,
}

impl Validate for ImportRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        if let Some(ids) = &self.message_ids {
            check_list_len(issues, "message_ids", ids.len(), None, Some(1000), || {
                serde_json::json!(ids)
            });
        }
        check_opt_str_len(issues, "space_id", self.space_id.as_deref(), None, Some(64));
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImportResponse {
    pub job_id: String,
    pub queued: i64,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/telegram/chats", get(list_chats))
        .route("/assets/{asset_id}/share/telegram", post(share_asset))
        .route("/telegram/import/media", get(list_import_media))
        .route("/telegram/import", post(import_media))
}

pub async fn list_chats(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let limit = match query.integer("limit") {
        Ok(limit) => limit.unwrap_or(30),
        Err(issue) => return request_validation_response(&[issue]),
    };
    let search = query.string("query");
    match _dependencies(&state).imports.list_chats(search.as_deref(), limit).await {
        Ok(chats) => ok_json(&TelegramChatsResponse {
            items: chats
                .iter()
                .map(|chat| TelegramChatResponse {
                    id: chat.id,
                    title: chat.title.clone(),
                    kind: chat.kind.as_str().to_string(),
                })
                .collect(),
        }),
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub async fn share_asset(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<ShareRequest>,
) -> Response {
    match _dependencies(&state)
        .sharing
        .share(&asset_id, body.chat_id, body.caption.as_deref())
        .await
    {
        Ok(()) => ok_json(&ShareResponse { sent: true }),
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub async fn list_import_media(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let mut issues = Vec::new();
    let chat_id = match query.integer("chat_id") {
        Ok(Some(chat_id)) => Some(chat_id),
        Ok(None) => {
            issues.push(ValidationIssue::missing(vec![
                Value::from("query"),
                Value::from("chat_id"),
            ]));
            None
        }
        Err(issue) => {
            issues.push(issue);
            None
        }
    };
    let Some(chat_id) = chat_id.filter(|_| issues.is_empty()) else {
        return request_validation_response(&issues);
    };
    let cursor = query.string("cursor");
    let kind = query.string("kind").unwrap_or_else(|| "all".to_string());
    match _dependencies(&state)
        .imports
        .list_media(chat_id, cursor.as_deref(), &kind)
        .await
    {
        Ok(page) => ok_json(&TelegramMediaPageResponse {
            items: page
                .items
                .iter()
                .map(|item| TelegramMediaResponse {
                    message_id: item.message_id,
                    kind: item.kind.as_str().to_string(),
                    filename: item.filename.clone(),
                    size_bytes: item.size_bytes,
                    date: isoformat(&item.date),
                })
                .collect(),
            next_cursor: page.next_cursor,
        }),
        Err(error) => domain_error_response(&headers, &error),
    }
}

pub async fn import_media(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<ImportRequest>,
) -> Response {
    let result = async {
        resolve_space(body.space_id.as_deref(), false)?;
        let message_ids = body.message_ids.clone().unwrap_or_default();
        _dependencies(&state)
            .imports
            .enqueue(body.chat_id, &message_ids, body.all)
            .await
    }
    .await;
    match result {
        Ok(queued) => ok_json(&ImportResponse {
            job_id: queued.job_id,
            queued: queued.queued,
        }),
        Err(error) => domain_error_response(&headers, &error),
    }
}

/// Built once per app: the API process only lists, enqueues and shares (the worker runs the imports).
pub fn _dependencies(state: &AppState) -> Arc<TelegramRouteDependencies> {
    state
        .cache
        .get_or_init(TELEGRAM_ROUTE_DEPENDENCIES_KEY, || Arc::new(_build_dependencies(state)))
}

fn _build_dependencies(state: &AppState) -> TelegramRouteDependencies {
    let settings = state.settings.clone();
    let chats: ChatsResolver = Arc::new(move || -> Option<Arc<dyn TelegramChatsPort>> {
        match wiring::telegram_runtime(&settings) {
            Ok(runtime) => runtime.map(|runtime| runtime.chats.clone()),
            Err(error) => {
                // The resolver cannot carry the error; the services report `storage_unavailable` for `None`.
                tracing::warn!(target: "bento.http", "Telegram runtime unavailable: {}", error.code);
                None
            }
        }
    });
    let fallback_content = state.services.asset_content.clone();
    // Weak: the dependencies live in the app cache, which must not keep itself alive.
    let cache = Arc::downgrade(&state.cache);
    let content: ContentResolver = Arc::new(move || -> Arc<dyn AssetContentPort> {
        // A test/embedder storage pipeline override wins over the process pipeline (`get_asset_content`).
        cache
            .upgrade()
            .and_then(|cache| {
                cache
                    .storage_pipeline
                    .get()
                    .map(|components| components.content.clone() as Arc<dyn AssetContentPort>)
            })
            .unwrap_or_else(|| fallback_content.clone())
    });
    let assets: Arc<dyn AssetRepositoryPort> = state.services.assets.clone();
    let jobs: Arc<dyn JobQueuePort> = state.services.jobs_queue.clone();
    TelegramRouteDependencies {
        sharing: Arc::new(SharingService::new(assets, content, chats.clone())),
        imports: Arc::new(TelegramImportService::new(chats, jobs, None, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use bento_domain::errors::DomainError;

    #[test]
    fn import_request_limits() {
        let mut issues: Vec<ValidationIssue> = Vec::new();
        ImportRequest {
            chat_id: 1,
            message_ids: Some(vec![1; 1001]),
            all: false,
            space_id: None,
        }
        .validate(&mut issues);
        assert_eq!(issues[0].type_, "too_long");
        issues.clear();
        ImportRequest {
            chat_id: 1,
            message_ids: None,
            all: true,
            space_id: Some("s".repeat(65)),
        }
        .validate(&mut issues);
        assert_eq!(issues[0].type_, "string_too_long");
        issues.clear();
        ImportRequest {
            chat_id: 1,
            message_ids: Some(vec![1, 2]),
            all: false,
            space_id: Some("personal".into()),
        }
        .validate(&mut issues);
        assert!(issues.is_empty());
    }

    #[test]
    fn import_request_defaults() {
        let body: ImportRequest = serde_json::from_str(r#"{"chat_id": 42}"#).unwrap();
        assert_eq!(body.chat_id, 42);
        assert!(body.message_ids.is_none() && !body.all && body.space_id.is_none());
    }

    #[test]
    fn telegram_errors_use_the_telegram_first_status_codes() {
        let headers = HeaderMap::new();
        let unavailable = domain_error_response(&headers, &DomainError::storage_unavailable("telegram"));
        assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
        let missing = domain_error_response(&headers, &DomainError::asset_not_found("asset_missing"));
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let space = domain_error_response(&headers, &DomainError::space_not_found("family"));
        assert_eq!(space.status(), StatusCode::NOT_FOUND);
        let invalid = domain_error_response(&headers, &DomainError::validation_failed("Choose what to import", None));
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    }
}
